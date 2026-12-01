//! Process-output buffers (spec/packages/model.md#R45 to R48, decision 0179): Emacs's
//! `compilation-start` and `async-shell-command` for packages. A program runs as a job;
//! what it prints is kept, its last part only, and shown in a read-only buffer of its name
//! while that buffer exists; only the last run of a name writes there.
//!
//! - [`Streams::Merged`] reads standard output and error as they come, from pipes (a
//!   server, a build that interleaves them); a program that cannot start fails at once.
//! - [`Streams::OutputThenError`] streams standard output and then adds the start of
//!   standard error when the program ends, and waits for the project's environment first
//!   ([`ProcessAccess::spawn_as`]); a program that cannot start ends the run with
//!   [`CompileEnd::failed`].
//! - Text is decoded as UTF-8 with a character split between reads kept back; `\r\n` is
//!   `\n`; at most [`Compile::cap`] characters are kept, the last.
//! - A new run of a name stops the one before; nothing of the old run reaches the buffer
//!   after, and its `then` does not run.

use std::collections::HashMap;
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

use edom_protocol::{BufferId, WireError};

use crate::editor::Editor;
use crate::jobs::{Job, JobCtx, JobId};
use crate::process::{
    read_bounded, Principal, ProcessAccess, ProcessCommand, ProcessError, ProcessHandle, Run,
    Watchdog,
};

/// What a process buffer keeps unless its run says otherwise: 4 Mi characters, the last.
pub const DEFAULT_COMPILE_CAP: usize = 4 * 1024 * 1024;

/// Which of a program's streams a run reads, and how.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Streams {
    /// Standard output and error, as they come.
    Merged,
    /// Standard output as it comes, then the start of standard error at the end.
    OutputThenError,
}

/// A run whose output goes to a buffer.
#[derive(Debug, Clone)]
pub struct Compile {
    /// The buffer's name, and the run's: a new run of the name replaces the one before.
    pub name: String,
    pub command: ProcessCommand,
    pub principal: Principal,
    pub streams: Streams,
    /// The most characters of output kept, the last.
    pub cap: usize,
    /// How long it may run; killed after. `None` for as long as it likes.
    pub deadline: Option<Duration>,
    /// Shown as a progress reporter saying this while it runs.
    pub progress: Option<String>,
    /// Make the buffer now, in the current workspace; else the output is kept and shown
    /// only once [`Editor::compilation_show`] makes the buffer.
    pub show: bool,
}

impl Compile {
    /// `command` for `principal` into the buffer `name`: merged streams, 4 MiB of
    /// characters kept, no deadline, no progress, the buffer made now.
    pub fn new(name: impl Into<String>, command: ProcessCommand, principal: Principal) -> Compile {
        Compile {
            name: name.into(),
            command,
            principal,
            streams: Streams::Merged,
            cap: DEFAULT_COMPILE_CAP,
            deadline: None,
            progress: None,
            show: true,
        }
    }
}

/// How a run ended.
#[derive(Debug, Clone, Default)]
pub struct CompileEnd {
    /// Its exit status; `None` for a signal (a kill included).
    pub code: Option<i32>,
    pub timed_out: bool,
    pub cancelled: bool,
    /// It could not be started ([`Streams::OutputThenError`] only).
    pub failed: Option<ProcessError>,
}

#[derive(Default)]
struct Log {
    text: String,
    buffer: Option<BufferId>,
    /// The run that writes here now.
    serial: u64,
    job: Option<JobId>,
}

/// The process buffers' logs, by name.
#[derive(Default)]
pub(crate) struct Compilations {
    logs: HashMap<String, Log>,
    next: u64,
}

/// Decodes a stream's bytes as UTF-8, keeping back a character split between reads.
#[derive(Default)]
struct Decoder {
    held: Vec<u8>,
}

impl Decoder {
    fn push(&mut self, bytes: &[u8]) -> String {
        self.held.extend_from_slice(bytes);
        let valid = match std::str::from_utf8(&self.held) {
            Ok(_) => self.held.len(),
            Err(e) if e.error_len().is_none() => e.valid_up_to(),
            Err(_) => self.held.len(),
        };
        let text = String::from_utf8_lossy(&self.held[..valid]).into_owned();
        self.held.drain(..valid);
        text
    }

    fn finish(&mut self) -> String {
        let text = String::from_utf8_lossy(&self.held).into_owned();
        self.held.clear();
        text
    }
}

/// Read `stream` to its end, posting what it says.
fn pump(mut stream: Box<dyn Read + Send>, post: &(dyn Fn(String) + Sync)) {
    let mut decoder = Decoder::default();
    let mut chunk = [0u8; 8192];
    loop {
        let n = match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        let text = decoder.push(&chunk[..n]);
        if !text.is_empty() {
            post(text);
        }
    }
    let rest = decoder.finish();
    if !rest.is_empty() {
        post(rest);
    }
}

impl Editor {
    /// Run `compile` as a job (R45), what it prints going to its log and buffer, then `after`
    /// with how it ended on the job's thread (a log to read, a result to parse), then `then`
    /// with both on the editor's thread, unless a later run of the name replaced it.
    /// Returns the job. Fails when a merged run cannot start its program.
    pub fn compilation_start<T: Send + 'static>(
        &mut self,
        compile: Compile,
        after: impl FnOnce(&CompileEnd) -> T + Send + 'static,
        then: impl FnOnce(&mut Editor, CompileEnd, T) + Send + 'static,
    ) -> Result<JobId, WireError> {
        let name = compile.name.clone();
        // The run before of this name stops, and writes nothing more (R47).
        self.compilation_kill(&name);
        let piped = match compile.streams {
            Streams::Merged => {
                let child = self
                    .broker()
                    .processes()
                    .spawn_piped(&compile.command, &compile.principal)
                    .map_err(|e| WireError::new("process-failed", e.message))?;
                Some(child)
            }
            Streams::OutputThenError => None,
        };
        self.compilations.next += 1;
        let serial = self.compilations.next;
        let log = self.compilations.logs.entry(name.clone()).or_default();
        log.serial = serial;
        log.text.clear();
        if compile.show {
            self.compilation_show(&name)?;
        } else if let Some(buffer) = self.compilation_buffer(&name) {
            self.replace_buffer_text(buffer, "", 0);
        }
        let mut job = Job::new(format!("compile {name}"));
        if let Some(message) = &compile.progress {
            job = job.progress(message.clone());
        }
        let access = self.broker().processes().clone();
        let (for_work, for_then) = (name.clone(), name.clone());
        let started = self.spawn_job(
            job,
            move |ctx| {
                let end = run_compile(&compile, piped, &access, ctx, &for_work, serial);
                let made = after(&end);
                (end, made)
            },
            move |ed, (end, made)| {
                let current = ed
                    .compilations
                    .logs
                    .get(&for_then)
                    .is_some_and(|l| l.serial == serial);
                if !current {
                    return;
                }
                if let Some(log) = ed.compilations.logs.get_mut(&for_then) {
                    log.job = None;
                }
                then(ed, end, made);
            },
        )?;
        if let Some(log) = self.compilations.logs.get_mut(&name) {
            log.job = Some(started);
        }
        Ok(started)
    }

    /// Stop the run of `name`, if one runs: its job is cancelled and its program killed.
    /// Returns whether one ran.
    pub fn compilation_kill(&mut self, name: &str) -> bool {
        let job = self.compilations.logs.get(name).and_then(|l| l.job);
        match job {
            Some(job) => self.cancel_job(job),
            None => false,
        }
    }

    /// Whether `name` has been a run's name this session.
    pub(crate) fn compilation_known(&self, name: &str) -> bool {
        self.compilations.logs.contains_key(name)
    }

    /// Whether a run of `name` runs.
    pub fn compilation_running(&self, name: &str) -> bool {
        self.compilations
            .logs
            .get(name)
            .and_then(|l| l.job)
            .is_some_and(|job| self.job_running(job))
    }

    /// What the last run of `name` printed, as kept.
    pub fn compilation_output(&self, name: &str) -> Option<&str> {
        self.compilations.logs.get(name).map(|l| l.text.as_str())
    }

    /// The buffer of `name`, if it is there.
    pub fn compilation_buffer(&self, name: &str) -> Option<BufferId> {
        self.compilations
            .logs
            .get(name)
            .and_then(|l| l.buffer)
            .filter(|b| self.tree.buffer(*b).is_some())
    }

    /// The buffer of `name`, made (read-only, in the current workspace) if it is not
    /// there, with what the last run printed (R48).
    pub fn compilation_show(&mut self, name: &str) -> Result<BufferId, WireError> {
        let buffer = match self.compilation_buffer(name) {
            Some(buffer) => buffer,
            None => {
                let workspace = self.current_workspace();
                let buffer = self
                    .create_text_node(workspace, name, "")
                    .unwrap_or_else(|_| self.create_buffer(name));
                self.set_buffer_read_only(buffer, true)?;
                self.compilations
                    .logs
                    .entry(name.to_owned())
                    .or_default()
                    .buffer = Some(buffer);
                buffer
            }
        };
        let text = self.compilation_output(name).unwrap_or("").to_owned();
        let end = text.chars().count();
        self.replace_buffer_text(buffer, &text, end);
        Ok(buffer)
    }

    /// Run `serial` of `name` printed `text`: kept, its last `cap` characters, and added
    /// to the buffer while it is there.
    fn compilation_append(&mut self, name: &str, serial: u64, text: &str, cap: usize) {
        let text = text.replace("\r\n", "\n");
        let Some(log) = self.compilations.logs.get_mut(name) else {
            return;
        };
        if log.serial != serial {
            return;
        }
        log.text.push_str(&text);
        let chars = log.text.chars().count();
        if chars > cap {
            let cut = log
                .text
                .char_indices()
                .nth(chars - cap)
                .map_or(log.text.len(), |(i, _)| i);
            log.text.drain(..cut);
        }
        let Some(buffer) = self.compilation_buffer(name) else {
            return;
        };
        let changed = self.buffer_raw_mut(buffer).is_some_and(|leaf| {
            let end = leaf.len_chars();
            leaf.splice_raw(end, end, &text);
            let len = leaf.len_chars();
            if len > cap {
                leaf.splice_raw(0, len - cap, "");
            }
            true
        });
        if changed {
            self.note_buffer_text(buffer);
            self.forget_buffer_undo(buffer);
        }
    }
}

/// The run on its job's thread.
fn run_compile(
    compile: &Compile,
    piped: Option<crate::process::PipedChild>,
    access: &ProcessAccess,
    ctx: &JobCtx,
    name: &str,
    serial: u64,
) -> CompileEnd {
    let cap = compile.cap;
    let poster = ctx.poster();
    let name_owned = name.to_owned();
    let post = move |text: String| {
        let name = name_owned.clone();
        poster.post(move |ed| ed.compilation_append(&name, serial, &text, cap));
    };
    match piped {
        Some(child) => {
            // Nothing is written to it.
            drop(child.stdin);
            let handle: Arc<dyn ProcessHandle> = child.handle.clone();
            let stop = {
                let handle = handle.clone();
                ctx.token().on_cancel(move || handle.kill())
            };
            let watchdog = compile
                .deadline
                .map(|deadline| Watchdog::start(handle.clone(), deadline));
            let errors = {
                let post = post.clone();
                let stderr = child.stderr;
                std::thread::Builder::new()
                    .name("edom-compile-stderr".to_owned())
                    .spawn(move || pump(stderr, &post))
            };
            pump(child.stdout, &post);
            if let Ok(errors) = errors {
                let _ = errors.join();
            }
            let exit = handle.wait();
            let timed_out = watchdog.is_some_and(|w| w.finish().timed_out);
            drop(stop);
            CompileEnd {
                code: exit.code,
                timed_out,
                cancelled: ctx.is_cancelled(),
                failed: None,
            }
        }
        None => {
            let run = Run::new(compile.command.clone())
                .deadline_opt(compile.deadline)
                .token(ctx.token().clone());
            let child = match access.spawn_as(&run.command, &compile.principal) {
                Ok(child) => child,
                Err(error) => {
                    return CompileEnd {
                        failed: Some(error),
                        ..CompileEnd::default()
                    }
                }
            };
            let mut decoder = Decoder::default();
            let mut each = |bytes: &[u8]| {
                let text = decoder.push(bytes);
                if !text.is_empty() {
                    post(text);
                }
            };
            let out = read_bounded(child, &run, Some(&mut each));
            let rest = decoder.finish();
            if !rest.is_empty() {
                post(rest);
            }
            if !out.stderr.is_empty() {
                post(out.stderr.clone());
            }
            CompileEnd {
                code: out.code,
                timed_out: out.timed_out,
                cancelled: out.cancelled,
                failed: None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Decoder;

    // spec: packages/model#R46
    #[test]
    fn a_character_split_between_reads_is_kept_back() {
        let mut decoder = Decoder::default();
        let bytes = "aé".as_bytes();
        assert_eq!(decoder.push(&bytes[..2]), "a");
        assert_eq!(decoder.push(&bytes[2..]), "é");
        // A byte that is no UTF-8 at all is not held for ever.
        assert_eq!(decoder.push(&[0xff, b'b']), "\u{fffd}b");
        assert_eq!(decoder.push(&[0xc3]), "");
        assert_eq!(decoder.finish(), "\u{fffd}");
    }
}
