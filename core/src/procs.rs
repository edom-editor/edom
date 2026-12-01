//! Long-running child processes the editor holds: written to, read from as they print,
//! killed, and reported when they end. What Lisp packages run (protocol version 4,
//! `process-start` and the rest) is one of these.
//!
//! Each is started through the choke point ([`crate::process`], `spawn_piped`, under its
//! capability check) and gets three threads of its own: one writes what the editor sends to
//! its standard input, so a child that does not read never holds the editor; two read its
//! standard output and error, decode them as UTF-8 (a character split between two reads is
//! kept for the next), and leave the text in an inbox, then call the background waker. The
//! last of the two readers to finish waits for the child and reports how it ended, so the
//! exit comes after all output.
//!
//! The editor's thread does no reading or waiting: [`Editor::take_process_events`] empties
//! the inbox, joining pieces of the same stream that arrived one after the other. A reader
//! stops reading while [`PROCESS_OUTPUT_HELD`] bytes of its process wait in the inbox, which
//! pushes back on a child that prints faster than its output is taken.
//!
//! A core feature that parses what its child prints (Agda's front end) starts it with
//! [`Editor::start_process_to`] instead: the events go to a channel of its own, read by a
//! thread of its own, and never reach the inbox, so the Lisp host does not see them.
//!
//! See docs/design/decisions/process.md.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use edom_protocol::{error_kind, WireError};

use crate::browse::BackgroundWaker;
use crate::editor::Editor;
use crate::process::{
    PipedChild, Principal, ProcessCommand, ProcessError, ProcessErrorKind, ProcessHandle,
};

/// Names a process the editor holds (never reused), and its output streams.
pub use edom_protocol::{ProcessId, ProcessStream};

/// This many bytes of one process's output may wait to be taken before its readers stop.
pub const PROCESS_OUTPUT_HELD: usize = 1024 * 1024;

/// What a process did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessEvent {
    /// It printed `text` on `stream`.
    Output {
        process: ProcessId,
        stream: ProcessStream,
        text: String,
    },
    /// It ended, with this status, or `None` when a signal ended it. Nothing follows.
    Exit {
        process: ProcessId,
        code: Option<i32>,
    },
}

enum Input {
    Data(Vec<u8>),
    Close,
}

struct Live {
    /// The non-owner Lisp principal it was started for, counted against R53's bound.
    guarded: Option<String>,
    /// `None` once the input is closed.
    input: Option<Sender<Input>>,
    /// Bytes sent and not yet written by the writer (R52).
    pending: Arc<AtomicUsize>,
    /// Why the writer stopped, when the program's runner said (a program on a host whose
    /// input took no more, spec/platform/remote-files.md#R191): every later send fails so.
    stopped: Arc<std::sync::Mutex<Option<String>>>,
    handle: Arc<dyn ProcessHandle>,
}

/// The most live processes one non-owner Lisp principal holds at once (R53).
pub const PROCESSES_PER_PRINCIPAL: usize = 64;

/// The most bytes of input that wait for one held process's writer (R52).
pub const PROCESS_INPUT_HELD: usize = 16 * 1024 * 1024;

#[derive(Default)]
struct InboxState {
    events: Vec<ProcessEvent>,
    /// Bytes of output waiting, per process.
    held: HashMap<ProcessId, usize>,
}

#[derive(Default)]
struct Inbox {
    state: Mutex<InboxState>,
    taken: Condvar,
}

impl Inbox {
    fn lock(&self) -> std::sync::MutexGuard<'_, InboxState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The editor's processes.
#[derive(Default)]
pub(crate) struct Procs {
    next: ProcessId,
    live: HashMap<ProcessId, Live>,
    inbox: Arc<Inbox>,
}

impl Drop for Procs {
    fn drop(&mut self) {
        // Nobody can stop them after this.
        for live in self.live.values() {
            live.handle.kill();
        }
    }
}

fn unknown(process: ProcessId) -> WireError {
    WireError::new(
        error_kind::UNKNOWN_PROCESS,
        format!("No process {process} is running"),
    )
}

/// The protocol's error for a program that could not be run.
pub fn process_error(error: &ProcessError) -> WireError {
    let kind = match error.kind {
        ProcessErrorKind::NotFound => error_kind::NO_PROGRAM,
        ProcessErrorKind::Denied | ProcessErrorKind::NotGranted => error_kind::PROCESS_DENIED,
        ProcessErrorKind::Failed => error_kind::PROCESS_FAILED,
    };
    WireError::new(kind, error.message.clone())
}

/// Where the bytes of `carry` stop being whole characters: a character cut off at the end
/// is kept back for the next read, unless the stream has ended.
fn whole_prefix(carry: &[u8]) -> usize {
    let len = carry.len();
    for back in 1..=len.min(3) {
        let byte = carry[len - back];
        if byte & 0xC0 == 0x80 {
            continue;
        }
        let need = match byte {
            0xF0.. => 4,
            0xE0.. => 3,
            0xC0.. => 2,
            _ => 1,
        };
        return if need > back { len - back } else { len };
    }
    len
}

/// Where a process's events go.
#[derive(Clone)]
enum Delivery {
    /// The editor's inbox, emptied by [`Editor::take_process_events`].
    Inbox(Arc<Inbox>),
    /// A channel whose reader parses them ([`Editor::start_process_to`]).
    Sink(Sender<ProcessEvent>),
}

impl Delivery {
    fn exit(&self, process: ProcessId, code: Option<i32>, waker: Option<&BackgroundWaker>) {
        match self {
            Delivery::Inbox(inbox) => {
                inbox
                    .lock()
                    .events
                    .push(ProcessEvent::Exit { process, code });
                if let Some(wake) = waker {
                    wake();
                }
            }
            Delivery::Sink(sink) => {
                let _ = sink.send(ProcessEvent::Exit { process, code });
            }
        }
    }
}

fn reader(
    process: ProcessId,
    stream: ProcessStream,
    from: Box<dyn Read + Send>,
    delivery: &Delivery,
    waker: Option<&BackgroundWaker>,
) {
    match delivery {
        Delivery::Inbox(inbox) => read_to_inbox(process, stream, from, inbox, waker),
        Delivery::Sink(sink) => read_to_sink(process, stream, from, sink),
    }
}

/// Read `from` as text and send each piece to `sink`, until the stream ends or nobody
/// listens. The channel's reader keeps up, so nothing is held back here.
fn read_to_sink(
    process: ProcessId,
    stream: ProcessStream,
    mut from: Box<dyn Read + Send>,
    sink: &Sender<ProcessEvent>,
) {
    let mut chunk = vec![0; 16 * 1024];
    let mut carry: Vec<u8> = Vec::new();
    loop {
        let n = from.read(&mut chunk).unwrap_or(0);
        if n == 0 {
            break;
        }
        carry.extend_from_slice(&chunk[..n]);
        let cut = whole_prefix(&carry);
        if cut == 0 {
            continue;
        }
        let text = String::from_utf8_lossy(&carry[..cut]).into_owned();
        carry.drain(..cut);
        let event = ProcessEvent::Output {
            process,
            stream,
            text,
        };
        if sink.send(event).is_err() {
            return;
        }
    }
    if !carry.is_empty() {
        let text = String::from_utf8_lossy(&carry).into_owned();
        let _ = sink.send(ProcessEvent::Output {
            process,
            stream,
            text,
        });
    }
}

fn read_to_inbox(
    process: ProcessId,
    stream: ProcessStream,
    mut from: Box<dyn Read + Send>,
    inbox: &Inbox,
    waker: Option<&BackgroundWaker>,
) {
    let mut chunk = vec![0; 16 * 1024];
    let mut carry: Vec<u8> = Vec::new();
    loop {
        let n = from.read(&mut chunk).unwrap_or(0);
        if n == 0 {
            break;
        }
        carry.extend_from_slice(&chunk[..n]);
        let cut = whole_prefix(&carry);
        if cut == 0 {
            continue;
        }
        let text = String::from_utf8_lossy(&carry[..cut]).into_owned();
        carry.drain(..cut);
        let mut state = inbox.lock();
        *state.held.entry(process).or_default() += text.len();
        state.events.push(ProcessEvent::Output {
            process,
            stream,
            text,
        });
        // Wait until the editor has taken enough of what this process printed.
        while state.held.get(&process).copied().unwrap_or(0) > PROCESS_OUTPUT_HELD {
            state = inbox
                .taken
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        drop(state);
        if let Some(wake) = waker {
            wake();
        }
    }
    if !carry.is_empty() {
        let text = String::from_utf8_lossy(&carry).into_owned();
        let mut state = inbox.lock();
        *state.held.entry(process).or_default() += text.len();
        state.events.push(ProcessEvent::Output {
            process,
            stream,
            text,
        });
        drop(state);
        if let Some(wake) = waker {
            wake();
        }
    }
}

impl Editor {
    /// Start `command` for `principal` with its standard streams as pipes, and return its
    /// id. Its output and its end arrive through [`Editor::take_process_events`]. Fails as
    /// the capability check or the system says.
    pub fn start_process(
        &mut self,
        command: &ProcessCommand,
        principal: &Principal,
    ) -> Result<ProcessId, ProcessError> {
        let delivery = Delivery::Inbox(self.procs.inbox.clone());
        self.start_process_with(command, principal, delivery)
    }

    /// [`Editor::start_process`] for a core feature that reads the events itself: what the
    /// process prints and how it ends are sent to `sink`, in order, from the process's
    /// reader threads, and never appear in [`Editor::take_process_events`]. The background
    /// waker is not called: the feature's own reader of `sink` calls it. The feature calls
    /// [`Editor::process_forget`] once it has seen the exit.
    pub fn start_process_to(
        &mut self,
        command: &ProcessCommand,
        principal: &Principal,
        sink: Sender<ProcessEvent>,
    ) -> Result<ProcessId, ProcessError> {
        self.start_process_with(command, principal, Delivery::Sink(sink))
    }

    fn start_process_with(
        &mut self,
        command: &ProcessCommand,
        principal: &Principal,
        delivery: Delivery,
    ) -> Result<ProcessId, ProcessError> {
        // A guarded package's program gets the owner's environment: the grant names only
        // the program, so a `PATH` or `DYLD_INSERT_LIBRARIES` of the package's would run
        // its own code with the owner's rights (SEC-0110).
        let mut guarded = None;
        if let Principal::Lisp { package, .. } = principal {
            if !self.is_owner_package(package) {
                crate::process::guarded_environment(command, principal)?;
                crate::process::guarded_program(command, principal)?;
                // A guarded package's program on a host would need its remote file grant as
                // well as its process grant (R115): until both are asked for, none runs.
                if crate::remote::exec::is_remote(command) {
                    return Err(ProcessError::new(
                        ProcessErrorKind::Denied,
                        format!(
                            "{principal} may not run {} on another machine: a package's \
                             programs run on this machine only",
                            command.program
                        ),
                    ));
                }
                // Each process takes three threads and descriptors: a principal other than
                // the owner holds a bounded number, refused before the choke point (R53).
                let live = self
                    .procs
                    .live
                    .values()
                    .filter(|l| l.guarded.as_deref() == Some(package.as_str()))
                    .count();
                if live >= PROCESSES_PER_PRINCIPAL {
                    return Err(ProcessError::new(
                        ProcessErrorKind::Failed,
                        format!(
                            "{} already runs {PROCESSES_PER_PRINCIPAL} programs",
                            crate::unicode::shown_name(package, 200)
                        ),
                    ));
                }
                guarded = Some(package.clone());
            }
        }
        // Room is left for saves, auto-saves and the session: a program is not started with
        // fewer than 64 descriptors to spare (spec/platform/processes.md#R79).
        if !edom_terminal::descriptors_to_spare() {
            return Err(ProcessError::new(
                ProcessErrorKind::Failed,
                edom_terminal::too_many_open_files(&command.program),
            ));
        }
        let started = self.broker.processes().spawn_piped(command, principal);
        // Out of descriptors while starting it: said as R79 says (R80).
        let started = started.map_err(|mut error| {
            if error.message.contains("Too many open files")
                || error.message.contains("os error 24")
                || error.message.contains("os error 23")
            {
                error.message = edom_terminal::too_many_open_files(&command.program);
            }
            error
        });
        let PipedChild {
            stdin,
            stdout,
            stderr,
            handle,
        } = match started {
            Ok(child) => child,
            Err(error) => {
                // A Lisp package without the grant: the owner is asked, between commands,
                // and the package may try again (P-16, SEC-0069).
                if error.kind == ProcessErrorKind::NotGranted {
                    if let Principal::Lisp { package, .. } = principal {
                        self.ask_for_grant(
                            crate::grants::Grant::new(
                                package.clone(),
                                crate::grants::GrantKind::Process,
                                command.program.clone(),
                            ),
                            principal.to_string(),
                        );
                    }
                }
                return Err(error);
            }
        };
        let process = self.procs.next + 1;
        // The readers deliver nothing until every thread runs and the id is taken; a
        // thread that cannot start leaves them to end silently (R58).
        let gate: Arc<(std::sync::Mutex<Option<bool>>, std::sync::Condvar)> =
            Arc::new((std::sync::Mutex::new(None), std::sync::Condvar::new()));
        let open_gate = |gate: &Arc<(std::sync::Mutex<Option<bool>>, std::sync::Condvar)>,
                         go: bool| {
            let (lock, ready) = &**gate;
            *lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(go);
            ready.notify_all();
        };
        let failed = |error: std::io::Error| {
            ProcessError::new(
                ProcessErrorKind::Failed,
                format!("Cannot start a thread for {}: {error}", command.program),
            )
        };

        let (input, inputs) = channel::<Input>();
        let pending = Arc::new(AtomicUsize::new(0));
        let written = pending.clone();
        let stopped = Arc::new(std::sync::Mutex::new(None));
        let stop = stopped.clone();
        let program = command.program.clone();
        std::thread::Builder::new()
            .name("edom-process-in".to_owned())
            .stack_size(64 * 1024)
            .spawn(move || {
                let mut stdin = stdin;
                for input in inputs {
                    match input {
                        Input::Data(bytes) => {
                            let wrote = stdin.write_all(&bytes).and_then(|()| stdin.flush());
                            written.fetch_sub(bytes.len(), Ordering::AcqRel);
                            if let Err(error) = wrote {
                                // A runner that says why (a host's agent, R191): the sends
                                // after this fail saying so.
                                if error.kind() == std::io::ErrorKind::Other {
                                    *stop
                                        .lock()
                                        .unwrap_or_else(std::sync::PoisonError::into_inner) =
                                        Some(format!("{program} {error}"));
                                }
                                // The child has closed its input; what follows is dropped.
                                break;
                            }
                        }
                        Input::Close => break,
                    }
                }
            })
            .map_err(|error| {
                handle.kill();
                failed(error)
            })?;

        let readers = Arc::new(AtomicUsize::new(2));
        for (stream, from) in [
            (ProcessStream::Stdout, stdout),
            (ProcessStream::Stderr, stderr),
        ] {
            let delivery = delivery.clone();
            let waker = self.broker.waker();
            let readers = readers.clone();
            let child = handle.clone();
            let wait = gate.clone();
            let spawned = std::thread::Builder::new()
                .name("edom-process-out".to_owned())
                .stack_size(128 * 1024)
                .spawn(move || {
                    let go = {
                        let (lock, ready) = &*wait;
                        let mut state = lock
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        while state.is_none() {
                            state = ready
                                .wait(state)
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                        }
                        *state == Some(true)
                    };
                    if !go {
                        return;
                    }
                    reader(process, stream, from, &delivery, waker.as_ref());
                    if readers.fetch_sub(1, Ordering::AcqRel) == 1 {
                        let code = child.wait().code;
                        delivery.exit(process, code, waker.as_ref());
                    }
                })
                .map_err(|error| {
                    handle.kill();
                    failed(error)
                });
            if let Err(error) = spawned {
                open_gate(&gate, false);
                return Err(error);
            }
        }
        self.procs.next = process;
        open_gate(&gate, true);
        self.procs.live.insert(
            process,
            Live {
                guarded,
                input: Some(input),
                pending,
                stopped,
                handle,
            },
        );
        Ok(process)
    }

    /// Write `bytes` to the standard input of `process`. Returns at once; the bytes are
    /// written by a thread of the process's own, in order.
    pub fn process_send(&mut self, process: ProcessId, bytes: &[u8]) -> Result<(), WireError> {
        let live = self
            .procs
            .live
            .get(&process)
            .ok_or_else(|| unknown(process))?;
        let stopped = live
            .stopped
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(why) = stopped {
            return Err(WireError::new(error_kind::PROCESS_FAILED, why));
        }
        let input = live.input.as_ref().ok_or_else(|| {
            WireError::new(
                error_kind::PROCESS_FAILED,
                format!("The input of process {process} is closed"),
            )
        })?;
        // See spec/platform/processes#R52.
        // A child that does not read cannot make edom hold its input without bound.
        if live.pending.load(Ordering::Acquire) + bytes.len() > PROCESS_INPUT_HELD {
            return Err(WireError::new(
                error_kind::PROCESS_FAILED,
                format!("Process {process} has 16 MiB of input waiting"),
            ));
        }
        live.pending.fetch_add(bytes.len(), Ordering::AcqRel);
        input.send(Input::Data(bytes.to_vec())).map_err(|_| {
            live.pending.fetch_sub(bytes.len(), Ordering::AcqRel);
            WireError::new(
                error_kind::PROCESS_FAILED,
                format!("Process {process} does not read its input any more"),
            )
        })
    }

    /// Close the standard input of `process` once what was sent before has been written.
    pub fn process_close_input(&mut self, process: ProcessId) -> Result<(), WireError> {
        let live = self
            .procs
            .live
            .get_mut(&process)
            .ok_or_else(|| unknown(process))?;
        if let Some(input) = live.input.take() {
            let _ = input.send(Input::Close);
        }
        Ok(())
    }

    /// Stop `process`. Its end is reported like any other, with no status.
    pub fn process_kill(&mut self, process: ProcessId) -> Result<(), WireError> {
        let live = self
            .procs
            .live
            .get(&process)
            .ok_or_else(|| unknown(process))?;
        live.handle.kill();
        Ok(())
    }

    /// Forget `process`, which was started with [`Editor::start_process_to`] and whose exit
    /// its reader has seen; one still running is killed first.
    pub fn process_forget(&mut self, process: ProcessId) {
        if let Some(live) = self.procs.live.remove(&process) {
            live.handle.kill();
        }
    }

    /// Whether `process` has been started and its end not yet taken.
    pub fn process_live(&self, process: ProcessId) -> bool {
        self.procs.live.contains_key(&process)
    }

    /// The processes started and not yet reported ended, in no order.
    pub fn processes(&self) -> Vec<ProcessId> {
        self.procs.live.keys().copied().collect()
    }

    /// Whether [`Editor::take_process_events`] has anything.
    pub fn process_events_waiting(&self) -> bool {
        !self.procs.inbox.lock().events.is_empty()
    }

    /// What the processes printed and which ended, in the order it happened, since the last
    /// call. Pieces of one stream that arrived one after another are joined. A process whose
    /// end is in the list is forgotten.
    pub fn take_process_events(&mut self) -> Vec<ProcessEvent> {
        let events = {
            let mut state = self.procs.inbox.lock();
            state.held.clear();
            std::mem::take(&mut state.events)
        };
        self.procs.inbox.taken.notify_all();
        let mut joined: Vec<ProcessEvent> = Vec::with_capacity(events.len());
        for event in events {
            if let ProcessEvent::Exit { process, .. } = &event {
                self.procs.live.remove(process);
            }
            if let (
                Some(ProcessEvent::Output {
                    process: last,
                    stream: last_stream,
                    text: last_text,
                }),
                ProcessEvent::Output {
                    process,
                    stream,
                    text,
                },
            ) = (joined.last_mut(), &event)
            {
                if last == process && last_stream == stream {
                    last_text.push_str(text);
                    continue;
                }
            }
            joined.push(event);
        }
        joined
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: platform/processes#R20
    #[test]
    fn characters_cut_off_at_the_end_are_kept_back() {
        assert_eq!(whole_prefix(b"abc"), 3);
        let e_acute = "é".as_bytes();
        assert_eq!(whole_prefix(&[b'a', e_acute[0]]), 1);
        assert_eq!(whole_prefix(&[b'a', e_acute[0], e_acute[1]]), 3);
        let emoji = "🦀".as_bytes();
        assert_eq!(whole_prefix(&emoji[..3]), 0);
        assert_eq!(whole_prefix(emoji), 4);
        // A stray continuation byte is not a character in waiting.
        assert_eq!(whole_prefix(&[b'a', 0x80, 0x80, 0x80]), 4);
    }
}
