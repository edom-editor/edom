//! The editor's end of an exec channel (spec/platform/remote-files.md §4.5): a program on
//! a host as readers of its output, a writer to its input, and a control to signal, resize,
//! kill and wait for it.
//!
//! A program can be handed out before its channel is open ([`pending`]): its streams fill
//! once a [`Starter`] has opened the channel and the agent said `Started`, and if it never
//! starts, its standard error says why and it ends with no code. That is how a program is
//! started from the editor's thread without waiting on the host (R91).
//!
//! What the agent sends is untrusted: each frame is checked as the wire says (R34), a
//! frame out of turn ends the channel (R120), what waits to be read is bounded (the mux's
//! window then holds the host back), and a standard error kept rather than read is kept to
//! its limit and the rest dropped (R90, R121). When the channel ends without `Exit` (the
//! link dropped) the program is reported ended with no code and the note `the connection
//! to HOST was lost` (R25).

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use super::exec::{ExecSignal, ExitStatus, FromAgent, Spawn, ToAgent, EXEC_CHUNK};
use super::files::{read_frame, write_frame, FailKind};

/// How long the agent may take to say `Started` or `Fail`.
pub const START_TIMEOUT: Duration = Duration::from_secs(60);
/// The most bytes of one stream held for a reader that has not taken them.
pub const HELD_MAX: usize = 1 << 20;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Why a program did not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecError {
    /// What the agent said (`NotFound` for a program or directory not there), or `None`
    /// when the channel ended first.
    pub kind: Option<FailKind>,
    pub message: String,
}

/// What becomes of a program's standard error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stderr {
    /// Read by the caller, as a pipe.
    Pipe,
    /// Kept to this many bytes for [`ExecEnd::stderr`], the rest dropped: what a program
    /// whose output only is read has (R90).
    Keep(usize),
}

/// How a program on a host ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecEnd {
    pub status: ExitStatus,
    /// The start of its standard error, when it was kept ([`Stderr::Keep`]).
    pub stderr: Vec<u8>,
    /// Why it ended without an `Exit`: the link dropped, it never started.
    pub note: Option<String>,
    /// It was killed from here.
    pub killed: bool,
}

#[derive(Default)]
struct State {
    out: VecDeque<u8>,
    err: VecDeque<u8>,
    /// Whether anybody still reads each stream: what nobody reads is dropped.
    out_read: bool,
    err_read: bool,
    keep: Option<usize>,
    kept: Vec<u8>,
    /// What was written before the channel opened, and whether input was closed then.
    early: Vec<u8>,
    early_closed: bool,
    /// The agent said the program's input takes no more (R191): writes fail.
    stdin_stopped: bool,
    started: bool,
    pid: Option<u32>,
    killed: bool,
    end: Option<ExecEnd>,
}

/// What ends a program's channel.
pub type Closer = Box<dyn Fn() + Send + Sync>;

struct Shared {
    state: Mutex<State>,
    cond: Condvar,
    writer: Mutex<Option<Box<dyn Write + Send>>>,
    close: Mutex<Option<Closer>>,
    host: String,
}

impl Shared {
    fn send(&self, message: &ToAgent) -> io::Result<()> {
        let mut writer = lock(&self.writer);
        let Some(writer) = writer.as_mut() else {
            return Err(io::ErrorKind::NotConnected.into());
        };
        write_frame(writer, &message.encode())
    }

    fn close(&self) {
        if let Some(close) = lock(&self.close).take() {
            close();
        }
        *lock(&self.writer) = None;
    }

    /// The program ended: say how, once; readers see the end of what is held.
    fn finish(&self, end: ExecEnd) {
        let mut state = lock(&self.state);
        if state.end.is_none() {
            let mut end = end;
            end.killed |= state.killed;
            if end.stderr.is_empty() {
                end.stderr = std::mem::take(&mut state.kept);
            }
            state.end = Some(end);
        }
        drop(state);
        self.cond.notify_all();
    }

    /// Hold `bytes` for the reader of one stream, waiting while it holds too much.
    fn hold(&self, bytes: Vec<u8>, stderr: bool) {
        let mut state = lock(&self.state);
        if stderr {
            if let Some(limit) = state.keep {
                let room = limit.saturating_sub(state.kept.len());
                state
                    .kept
                    .extend_from_slice(&bytes[..bytes.len().min(room)]);
                return;
            }
        }
        loop {
            let (read, held) = if stderr {
                (state.err_read, state.err.len())
            } else {
                (state.out_read, state.out.len())
            };
            if !read || state.killed {
                return;
            }
            if held < HELD_MAX {
                break;
            }
            state = self
                .cond
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        if stderr {
            state.err.extend(bytes);
        } else {
            state.out.extend(bytes);
        }
        drop(state);
        self.cond.notify_all();
    }

    /// Read what the agent says after `Started` until `Exit` or the channel's end.
    fn pump(&self, mut reader: Box<dyn Read + Send>) {
        let end = loop {
            let body = match read_frame(&mut reader) {
                Ok(Some(body)) => body,
                Ok(None) | Err(_) => {
                    break ExecEnd {
                        status: ExitStatus::NoCode,
                        stderr: Vec::new(),
                        note: Some(format!("the connection to {} was lost", self.host)),
                        killed: false,
                    }
                }
            };
            match FromAgent::decode(&body) {
                Ok(FromAgent::Stdout(bytes)) => self.hold(bytes, false),
                Ok(FromAgent::Stderr(bytes)) => self.hold(bytes, true),
                Ok(FromAgent::StdinStopped) => {
                    lock(&self.state).stdin_stopped = true;
                    self.cond.notify_all();
                }
                Ok(FromAgent::Exit(status)) => {
                    break ExecEnd {
                        status,
                        stderr: Vec::new(),
                        note: None,
                        killed: false,
                    }
                }
                // A second start, a failure after the start, a broken frame (R34, R120).
                Ok(_) | Err(_) => {
                    break ExecEnd {
                        status: ExitStatus::NoCode,
                        stderr: Vec::new(),
                        note: Some(format!("the agent on {} answered out of turn", self.host)),
                        killed: false,
                    }
                }
            }
        };
        // After `Exit` the channel closes (R50); after anything else it is over too.
        self.close();
        self.finish(end);
    }
}

/// One stream of a program's output.
pub struct ExecReader {
    shared: Arc<Shared>,
    stderr: bool,
}

impl Read for ExecReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        let shared = &self.shared;
        let mut state = lock(&shared.state);
        loop {
            if state.killed {
                return Ok(0);
            }
            let held = if self.stderr {
                &mut state.err
            } else {
                &mut state.out
            };
            if !held.is_empty() {
                let n = out.len().min(held.len());
                for (slot, byte) in out.iter_mut().zip(held.drain(..n)) {
                    *slot = byte;
                }
                drop(state);
                shared.cond.notify_all();
                return Ok(n);
            }
            if state.end.is_some() {
                return Ok(0);
            }
            state = shared
                .cond
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

impl Drop for ExecReader {
    fn drop(&mut self) {
        let mut state = lock(&self.shared.state);
        if self.stderr {
            state.err_read = false;
            state.err.clear();
        } else {
            state.out_read = false;
            state.out.clear();
        }
        drop(state);
        self.shared.cond.notify_all();
    }
}

/// A program's standard input. Dropping it closes it.
pub struct ExecWriter {
    shared: Arc<Shared>,
    open: bool,
}

impl Write for ExecWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if !self.open {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        let bytes = &bytes[..bytes.len().min(EXEC_CHUNK)];
        let shared = &self.shared;
        let mut state = lock(&shared.state);
        loop {
            if state.stdin_stopped {
                // The caller names the program (R191).
                return Err(io::Error::other(format!(
                    "on {} stopped taking its input",
                    shared.host
                )));
            }
            if state.end.is_some() || state.killed {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            if state.started {
                break;
            }
            if state.early.len() < HELD_MAX {
                state.early.extend_from_slice(bytes);
                return Ok(bytes.len());
            }
            state = shared
                .cond
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        drop(state);
        shared
            .send(&ToAgent::Stdin(bytes.to_vec()))
            .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for ExecWriter {
    fn drop(&mut self) {
        if !self.open {
            return;
        }
        let mut state = lock(&self.shared.state);
        if !state.started {
            state.early_closed = true;
            return;
        }
        drop(state);
        let _ = self.shared.send(&ToAgent::CloseStdin);
    }
}

/// The side of a program on a host that is shared: signals, size, kill, wait. Dropped,
/// it closes the channel, and the agent ends the program (R51).
pub struct ExecControl {
    shared: Arc<Shared>,
}

impl ExecControl {
    /// The program's id on the host, once it started.
    pub fn pid(&self) -> Option<u32> {
        lock(&self.shared.state).pid
    }

    /// Whether it has ended (or never started).
    pub fn ended(&self) -> bool {
        lock(&self.shared.state).end.is_some()
    }

    /// Stop it: a kill to its process group, and the channel closed, which ends it whatever
    /// the kill did (R51). Its output ends at once. Returns at once.
    pub fn kill(&self) {
        {
            let mut state = lock(&self.shared.state);
            if state.end.is_some() {
                return;
            }
            state.killed = true;
        }
        self.shared.cond.notify_all();
        // The kill goes only if no write holds the channel; closing it is what counts.
        if let Ok(mut writer) = self.shared.writer.try_lock() {
            if let Some(writer) = writer.as_mut() {
                let _ = write_frame(writer, &ToAgent::Signal(ExecSignal::Kill).encode());
            }
        }
        self.shared.close();
        self.shared.finish(ExecEnd {
            status: ExitStatus::NoCode,
            stderr: Vec::new(),
            note: None,
            killed: true,
        });
    }

    pub fn signal(&self, signal: ExecSignal) -> io::Result<()> {
        self.shared.send(&ToAgent::Signal(signal))
    }

    pub fn resize(&self, cols: u16, rows: u16) -> io::Result<()> {
        self.shared.send(&ToAgent::Resize { cols, rows })
    }

    /// Wait until it has ended. Blocks.
    pub fn wait(&self) -> ExecEnd {
        let mut state = lock(&self.shared.state);
        loop {
            if let Some(end) = &state.end {
                return end.clone();
            }
            state = self
                .shared
                .cond
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

impl Drop for ExecControl {
    fn drop(&mut self) {
        if !self.ended() {
            self.shared.close();
        }
    }
}

/// A program on a host: its streams and its control.
pub struct ExecChild {
    pub stdout: ExecReader,
    /// Empty when standard error is kept ([`Stderr::Keep`]).
    pub stderr: ExecReader,
    pub stdin: ExecWriter,
    pub control: Arc<ExecControl>,
}

/// Opens the channel of a program handed out by [`pending`].
pub struct Starter {
    shared: Arc<Shared>,
    done: bool,
}

impl Starter {
    /// Say `spawn` on the channel whose two directions are `reader` and `writer` (`close`
    /// ends it), and wait at most [`START_TIMEOUT`] for the agent's answer. On `Ok` the
    /// program's streams fill from now on; on `Err` it has ended, its standard error saying
    /// why.
    pub fn start(
        self,
        reader: Box<dyn Read + Send>,
        writer: Box<dyn Write + Send>,
        close: Closer,
        spawn: &Spawn,
    ) -> Result<u32, ExecError> {
        self.start_explained(reader, writer, close, spawn, ExecError::clone)
    }

    /// [`Starter::start`], with what a failure to start is said as (`rg is not installed
    /// on devbox` for the agent's `not found: rg`): the program's standard error and the
    /// answer both say `explain`'s.
    pub fn start_explained(
        mut self,
        reader: Box<dyn Read + Send>,
        writer: Box<dyn Write + Send>,
        close: Closer,
        spawn: &Spawn,
        explain: impl FnOnce(&ExecError) -> ExecError,
    ) -> Result<u32, ExecError> {
        self.done = true;
        let shared = self.shared.clone();
        *lock(&shared.close) = Some(close);
        if lock(&shared.state).killed {
            shared.close();
            return Err(ExecError {
                kind: Some(FailKind::Cancelled),
                message: "killed before it started".to_owned(),
            });
        }
        *lock(&shared.writer) = Some(writer);
        let lost = |why: String| ExecError {
            kind: None,
            message: why,
        };
        if let Err(error) = shared.send(&ToAgent::Spawn(spawn.clone())) {
            let error = lost(format!(
                "{}: the connection was lost ({error})",
                shared.host
            ));
            return Err(self.failed(explain(&error)));
        }
        // The first answer is read on the thread that then reads the rest, so that waiting
        // for it is bounded.
        let (said, first) = channel::<Result<u32, ExecError>>();
        let pumping = shared.clone();
        let host = shared.host.clone();
        let started = std::thread::Builder::new()
            .name("edom-exec-read".into())
            .stack_size(128 * 1024)
            .spawn(move || {
                let mut reader = reader;
                let answer = match read_frame(&mut reader) {
                    Ok(Some(body)) => match FromAgent::decode(&body) {
                        Ok(FromAgent::Started { pid }) => Ok(pid),
                        Ok(FromAgent::Fail { kind, message }) => Err(ExecError {
                            kind: Some(kind),
                            message,
                        }),
                        _ => Err(ExecError {
                            kind: None,
                            message: format!("the agent on {host} answered out of turn"),
                        }),
                    },
                    Ok(None) => Err(ExecError {
                        kind: None,
                        message: format!("the connection to {host} was lost"),
                    }),
                    // The relay closed the channel saying why (an older one: `unknown
                    // service exec`).
                    Err(error) => Err(ExecError {
                        kind: None,
                        message: format!("{host}: {error}"),
                    }),
                };
                let go = answer.is_ok();
                let _ = said.send(answer);
                if go {
                    pumping.pump(reader);
                }
            });
        if let Err(error) = started {
            return Err(self.failed(explain(&lost(format!("no thread: {error}")))));
        }
        let answer = match first.recv_timeout(START_TIMEOUT) {
            Ok(answer) => answer,
            Err(RecvTimeoutError::Timeout) => Err(lost(format!(
                "{} did not start the program in {} s",
                shared.host,
                START_TIMEOUT.as_secs()
            ))),
            Err(RecvTimeoutError::Disconnected) => {
                Err(lost(format!("the connection to {} was lost", shared.host)))
            }
        };
        let pid = match answer {
            Ok(pid) => pid,
            Err(error) => return Err(self.failed(explain(&error))),
        };
        // What was written before goes first, in order, then a close that came early.
        let (early, closed) = {
            let mut state = lock(&shared.state);
            state.started = true;
            state.pid = Some(pid);
            (std::mem::take(&mut state.early), state.early_closed)
        };
        shared.cond.notify_all();
        for chunk in early.chunks(EXEC_CHUNK) {
            let _ = shared.send(&ToAgent::Stdin(chunk.to_vec()));
        }
        if closed {
            let _ = shared.send(&ToAgent::CloseStdin);
        }
        Ok(pid)
    }

    /// It will not start: why, on its standard error, and it ends with no code.
    pub fn fail(mut self, error: ExecError) {
        self.done = true;
        self.failed(error);
    }

    fn failed(&self, error: ExecError) -> ExecError {
        let shared = &self.shared;
        shared.close();
        {
            let mut state = lock(&shared.state);
            let message = format!("{}\n", error.message);
            if state.keep.is_some() {
                state.kept = message.into_bytes();
            } else if state.err_read {
                state.err.extend(message.into_bytes());
            }
        }
        shared.finish(ExecEnd {
            status: ExitStatus::NoCode,
            stderr: Vec::new(),
            note: Some(error.message.clone()),
            killed: false,
        });
        error
    }
}

impl Drop for Starter {
    fn drop(&mut self) {
        if !self.done {
            self.failed(ExecError {
                kind: None,
                message: "the program was not started".to_owned(),
            });
        }
    }
}

/// A program on `host` that is not started yet, and what starts it. `stdin` says whether
/// its input is a pipe (a closed one otherwise).
pub fn pending(host: &str, stdin: bool, stderr: Stderr) -> (ExecChild, Starter) {
    let shared = Arc::new(Shared {
        state: Mutex::new(State {
            out_read: true,
            err_read: matches!(stderr, Stderr::Pipe),
            keep: match stderr {
                Stderr::Keep(limit) => Some(limit),
                Stderr::Pipe => None,
            },
            ..State::default()
        }),
        cond: Condvar::new(),
        writer: Mutex::new(None),
        close: Mutex::new(None),
        host: host.to_owned(),
    });
    let child = ExecChild {
        stdout: ExecReader {
            shared: shared.clone(),
            stderr: false,
        },
        stderr: ExecReader {
            shared: shared.clone(),
            stderr: true,
        },
        stdin: ExecWriter {
            shared: shared.clone(),
            open: stdin,
        },
        control: Arc::new(ExecControl {
            shared: shared.clone(),
        }),
    };
    (
        child,
        Starter {
            shared,
            done: false,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ptyd::agent::AgentOptions;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixStream;
    use std::path::PathBuf;

    struct Host {
        root: PathBuf,
    }

    impl Host {
        fn new(name: &str) -> Host {
            let root = std::env::temp_dir().join(format!("edom-ec-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(root.join("home/me")).unwrap();
            std::fs::create_dir_all(root.join("bin")).unwrap();
            Host {
                root: std::fs::canonicalize(&root).unwrap(),
            }
        }

        fn program(&self, name: &str, body: &str) {
            let path = self.root.join("bin").join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        /// A program started on a channel to the agent, and the channel's far end (to
        /// drop it as a network does).
        fn start(
            &self,
            program: &str,
            stdin: bool,
            stderr: Stderr,
        ) -> (Result<ExecChild, ExecError>, UnixStream) {
            let (near, far) = UnixStream::pair().unwrap();
            let options = AgentOptions {
                root: Some(self.root.clone()),
                home: Some(PathBuf::from("/home/me")),
                poll: Duration::from_millis(100),
                env: Some(vec![("PATH".to_owned(), "/bin:/usr/bin".to_owned())]),
            };
            let (agent_in, agent_out) = (far.try_clone().unwrap(), far.try_clone().unwrap());
            std::thread::spawn(move || {
                super::super::exec::serve(Box::new(agent_in), Box::new(agent_out), options)
            });
            let (child, starter) = pending("devbox", stdin, stderr);
            let closer = near.try_clone().unwrap();
            let spawn = Spawn {
                program: program.as_bytes().to_vec(),
                args: Vec::new(),
                dir: b"/home/me".to_vec(),
                set: Vec::new(),
                unset: Vec::new(),
                pty: None,
                stdin,
            };
            let started = starter.start(
                Box::new(near.try_clone().unwrap()),
                Box::new(near),
                Box::new(move || {
                    let _ = closer.shutdown(std::net::Shutdown::Both);
                }),
                &spawn,
            );
            (started.map(|_| child), far)
        }
    }

    impl Drop for Host {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    // spec: platform/remote-files#R90, platform/remote-files#R121
    #[test]
    fn a_kept_standard_error_is_kept_to_its_limit_and_output_is_read_in_order() {
        let host = Host::new("bounds");
        // 200 KiB of standard error, then numbered lines on standard output.
        host.program(
            "loud",
            "head -c 204800 /dev/zero | tr '\\0' e >&2; i=0; while [ $i -lt 2000 ]; do \
             echo $i; i=$((i+1)); done",
        );
        let (child, _far) = host.start("loud", false, Stderr::Keep(64 * 1024));
        let mut child = child.unwrap();
        let mut out = String::new();
        child.stdout.read_to_string(&mut out).unwrap();
        let numbers: Vec<usize> = out.lines().map(|l| l.parse().unwrap()).collect();
        assert_eq!(numbers, (0..2000).collect::<Vec<_>>());
        let end = child.control.wait();
        assert_eq!(end.status, ExitStatus::Code(0));
        assert_eq!(
            end.stderr.len(),
            64 * 1024,
            "kept to its limit, the rest dropped"
        );
    }

    // spec: platform/remote-files#R25, platform/remote-files#R51
    #[test]
    fn a_dropped_link_ends_the_program_with_no_code_and_says_why() {
        let host = Host::new("lost");
        host.program("slow", "echo started; sleep 30");
        let (child, far) = host.start("slow", false, Stderr::Keep(1024));
        let mut child = child.unwrap();
        let mut first = [0u8; 8];
        let n = child.stdout.read(&mut first).unwrap();
        assert_eq!(&first[..n], b"started\n");
        far.shutdown(std::net::Shutdown::Both).unwrap();
        let end = child.control.wait();
        assert_eq!(end.status, ExitStatus::NoCode);
        assert_eq!(
            end.note.as_deref(),
            Some("the connection to devbox was lost")
        );
        assert_eq!(
            child.stdout.read(&mut first).unwrap(),
            0,
            "its output ended"
        );
    }

    // spec: platform/remote-files#R47, platform/remote-files#R51
    #[test]
    fn a_kill_from_here_ends_it_at_once() {
        let host = Host::new("kill");
        host.program("forever", "echo $$ > \"$PWD/pid\"; sleep 30");
        let (child, _far) = host.start("forever", false, Stderr::Keep(1024));
        let mut child = child.unwrap();
        let pid_file = host.root.join("home/me/pid");
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !std::fs::read_to_string(&pid_file).is_ok_and(|p| !p.trim().is_empty()) {
            assert!(std::time::Instant::now() < deadline, "it never started");
            std::thread::sleep(Duration::from_millis(10));
        }
        let started = std::time::Instant::now();
        child.control.kill();
        let end = child.control.wait();
        assert!(end.killed);
        assert_eq!(end.status, ExitStatus::NoCode);
        assert!(started.elapsed() < Duration::from_secs(1));
        let mut rest = Vec::new();
        assert_eq!(child.stdout.read_to_end(&mut rest).unwrap(), 0);
        // On the host it is gone too.
        let pid: i32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let group = rustix::process::Pid::from_raw(pid).unwrap();
        while rustix::process::test_kill_process_group(group).is_ok() {
            assert!(
                std::time::Instant::now() < deadline,
                "it still runs on the host"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Input past the agent's bound: the writer is told the program stopped taking its
    /// input, and what the agent accepted reached the program (R191, D69).
    // spec: platform/remote-files#R191
    #[test]
    fn a_program_that_stopped_taking_its_input_fails_the_next_write() {
        let host = Host::new("stopped");
        host.program("slow", "sleep 2; wc -c");
        let (child, _far) = host.start("slow", true, Stderr::Pipe);
        let mut child = child.unwrap();
        let chunk = vec![b'x'; EXEC_CHUNK];
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        let mut sent = 0usize;
        let error = loop {
            assert!(
                std::time::Instant::now() < deadline,
                "never told ({sent} sent)"
            );
            match child.stdin.write_all(&chunk) {
                Ok(()) => sent += chunk.len(),
                Err(error) => break error,
            }
            if sent > 16 << 20 {
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        assert_eq!(error.to_string(), "on devbox stopped taking its input");
        // Every later write fails too.
        assert!(child.stdin.write_all(b"more").is_err());
        let mut out = String::new();
        child.stdout.read_to_string(&mut out).unwrap();
        let read: usize = out.trim().parse().unwrap();
        assert!(read >= 16 << 20 && read <= sent, "{read} of {sent}");
    }

    // spec: platform/remote-files#R91
    #[test]
    fn input_written_before_the_start_arrives_after_it_and_a_failed_start_says_why() {
        let host = Host::new("early");
        host.program("echoes", "cat");
        let (mut child, starter) = pending("devbox", true, Stderr::Pipe);
        child.stdin.write_all(b"early\n").unwrap();
        drop(std::mem::replace(
            &mut child.stdin,
            ExecWriter {
                shared: child.control.shared.clone(),
                open: false,
            },
        ));
        let (near, far) = UnixStream::pair().unwrap();
        let options = AgentOptions {
            root: Some(host.root.clone()),
            home: Some(PathBuf::from("/home/me")),
            poll: Duration::from_millis(100),
            env: Some(vec![("PATH".to_owned(), "/bin:/usr/bin".to_owned())]),
        };
        let agent_in = far.try_clone().unwrap();
        std::thread::spawn(move || {
            super::super::exec::serve(Box::new(agent_in), Box::new(far), options)
        });
        let closer = near.try_clone().unwrap();
        starter
            .start(
                Box::new(near.try_clone().unwrap()),
                Box::new(near),
                Box::new(move || {
                    let _ = closer.shutdown(std::net::Shutdown::Both);
                }),
                &Spawn {
                    program: b"echoes".to_vec(),
                    args: Vec::new(),
                    dir: b"/home/me".to_vec(),
                    set: Vec::new(),
                    unset: Vec::new(),
                    pty: None,
                    stdin: true,
                },
            )
            .unwrap();
        let mut out = String::new();
        child.stdout.read_to_string(&mut out).unwrap();
        assert_eq!(out, "early\n");

        // One that cannot start: its standard error says why, and it ends with no code.
        let (mut child, starter) = pending("devbox", false, Stderr::Pipe);
        starter.fail(ExecError {
            kind: Some(FailKind::NotFound),
            message: "rg is not installed on devbox".to_owned(),
        });
        let mut err = String::new();
        child.stderr.read_to_string(&mut err).unwrap();
        assert_eq!(err, "rg is not installed on devbox\n");
        assert_eq!(child.control.wait().status, ExitStatus::NoCode);
    }
}
