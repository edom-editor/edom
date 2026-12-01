//! Bounded runs (spec/packages/model.md#R32 to R35): a program run to its end on a worker
//! thread, held to a limit on what it prints, a deadline and a cancel token, with one
//! watchdog thread that kills it when the deadline passes.
//!
//! - [`ProcessAccess::run_bounded`] keeps what it prints, up to [`Run::limit`] bytes: at the
//!   first byte past that the program is killed and the output is marked truncated.
//! - [`ProcessAccess::run_streamed`] hands what it prints to a function as it comes and
//!   keeps none of it (a build's log shown as it runs).
//! - [`read_bounded`] is the same for a child already started.
//! - [`Watchdog`] alone kills a child at a deadline, or when a check says so, for a run
//!   read some other way.
//!
//! A program stopped at its limit, deadline, check or cancel is ended as a terminal ends
//! it ([`ProcessHandle::end`]: `SIGTERM`, then `SIGKILL` after a grace), so that a git cut
//! off mid-write removes its `index.lock` (R86); a run returns once it has ended.
//!
//! None of these turn the outcome into an error: [`RunOutput`] says how the run ended
//! (status, truncated, timed out, cancelled) and each caller says it in its own words.

use std::io::Read;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::{Child, Principal, ProcessAccess, ProcessCommand, ProcessError, ProcessHandle};
use crate::progress::CancelToken;

/// What a bounded run keeps of standard output unless [`Run::limit`] says otherwise: 16 MiB.
pub const DEFAULT_RUN_LIMIT: usize = 16 * 1024 * 1024;

/// A program to run to its end, and its bounds.
#[derive(Debug, Clone)]
pub struct Run {
    pub command: ProcessCommand,
    /// The most bytes of standard output kept; one more and the program is killed.
    pub limit: usize,
    /// How long it may run; past this it is killed. `None` for no deadline.
    pub deadline: Option<Duration>,
    /// Cancelled, the program is killed.
    pub token: Option<CancelToken>,
}

impl Run {
    /// Run `command` with [`DEFAULT_RUN_LIMIT`], no deadline and no token.
    pub fn new(command: ProcessCommand) -> Run {
        Run {
            command,
            limit: DEFAULT_RUN_LIMIT,
            deadline: None,
            token: None,
        }
    }

    /// Keep at most `bytes` of standard output.
    pub fn limit(mut self, bytes: usize) -> Run {
        self.limit = bytes;
        self
    }

    /// Kill the program once it has run `deadline`.
    pub fn deadline(mut self, deadline: Duration) -> Run {
        self.deadline = Some(deadline);
        self
    }

    /// As [`Run::deadline`], when there may be none.
    pub fn deadline_opt(mut self, deadline: Option<Duration>) -> Run {
        self.deadline = deadline;
        self
    }

    /// Kill the program when `token` is cancelled.
    pub fn token(mut self, token: CancelToken) -> Run {
        self.token = Some(token);
        self
    }
}

/// How a bounded run ended.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunOutput {
    /// The exit status; `None` when a signal ended it (a kill included).
    pub code: Option<i32>,
    /// What it printed, at most [`Run::limit`] bytes; empty for [`ProcessAccess::run_streamed`].
    pub stdout: Vec<u8>,
    /// The start of what it wrote to standard error.
    pub stderr: String,
    /// It printed more than the limit and was killed.
    pub truncated: bool,
    /// Its deadline passed and it was killed.
    pub timed_out: bool,
    /// Its token was cancelled.
    pub cancelled: bool,
    /// Reading what it printed failed, and why.
    pub read_error: Option<String>,
}

impl RunOutput {
    /// It ended by itself with status 0, within its bounds, and all it printed was read.
    pub fn ok(&self) -> bool {
        self.code == Some(0)
            && !self.truncated
            && !self.timed_out
            && !self.cancelled
            && self.read_error.is_none()
    }

    /// What it printed, as text (invalid UTF-8 replaced).
    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }
}

impl ProcessAccess {
    /// Start `run.command` for `principal` and read it to its end within its bounds
    /// (spec/packages/model.md#R32). Blocks: call it from a job, never on the editor's
    /// thread. Fails only when the program cannot be started.
    pub fn run_bounded(&self, run: &Run, principal: &Principal) -> Result<RunOutput, ProcessError> {
        let child = self.spawn_as(&run.command, principal)?;
        Ok(read_bounded(child, run, None))
    }

    /// [`ProcessAccess::run_bounded`], handing each piece of standard output to `each` as
    /// it is read and keeping none of it; the limit does not apply.
    pub fn run_streamed(
        &self,
        run: &Run,
        principal: &Principal,
        each: &mut dyn FnMut(&[u8]),
    ) -> Result<RunOutput, ProcessError> {
        let child = self.spawn_as(&run.command, principal)?;
        Ok(read_bounded(child, run, Some(each)))
    }
}

/// What a streamed run hands each piece of output to.
pub type Each<'a> = &'a mut dyn FnMut(&[u8]);

/// Read `child` to its end within `run`'s bounds and wait for it: kept up to the limit, or
/// handed to `each`. The run's command is not looked at.
pub fn read_bounded(child: Child, run: &Run, each: Option<Each<'_>>) -> RunOutput {
    let handle = child.handle.clone();
    let stop = run.token.as_ref().map(|token| {
        let handle = handle.clone();
        token.on_cancel(move || handle.end())
    });
    let watchdog = run
        .deadline
        .map(|deadline| Watchdog::start(handle.clone(), deadline));
    let mut out = RunOutput::default();
    let mut output = child.output;
    let read = match each {
        None => {
            let room = u64::try_from(run.limit)
                .unwrap_or(u64::MAX)
                .saturating_add(1);
            let read = output.by_ref().take(room).read_to_end(&mut out.stdout);
            // At the first byte past the limit the program is stopped (R33).
            if out.stdout.len() > run.limit {
                out.truncated = true;
                out.stdout.truncate(run.limit);
                handle.end();
            }
            read.map(|_| ())
        }
        Some(each) => {
            let mut chunk = [0u8; 8192];
            loop {
                match output.read(&mut chunk) {
                    Ok(0) => break Ok(()),
                    Ok(n) => each(&chunk[..n]),
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(e) => break Err(e),
                }
            }
        }
    };
    drop(output);
    let exit = handle.wait();
    out.timed_out = watchdog.is_some_and(|w| w.finish().timed_out);
    drop(stop);
    out.code = exit.code;
    out.stderr = exit.stderr;
    out.cancelled = run.token.as_ref().is_some_and(CancelToken::is_cancelled);
    out.read_error = read.err().map(|e| e.to_string());
    out
}

/// Why a [`Watchdog`] killed its child.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Fired {
    /// The deadline passed.
    pub timed_out: bool,
    /// The check said to stop.
    pub checked: bool,
}

const QUIET: u8 = 0;
const DEADLINE: u8 = 1;
const CHECK: u8 = 2;

/// One thread that kills a child at a deadline, or earlier when a check run at an interval
/// says to (spec/packages/model.md#R34). It ends when [`Watchdog::finish`] is called or it
/// is dropped; it never outlives the run by more than one interval. Without a thread to
/// watch with, the child runs unwatched rather than not at all.
pub struct Watchdog {
    done: Option<Sender<()>>,
    fired: Arc<AtomicU8>,
}

impl Watchdog {
    /// Kill `handle`'s child once `deadline` has passed.
    pub fn start(handle: Arc<dyn ProcessHandle>, deadline: Duration) -> Watchdog {
        Watchdog::spawn(handle, deadline, None)
    }

    /// [`Watchdog::start`], and kill it too as soon as `check`, run every `every`, says so.
    pub fn start_checking(
        handle: Arc<dyn ProcessHandle>,
        deadline: Duration,
        every: Duration,
        check: impl FnMut() -> bool + Send + 'static,
    ) -> Watchdog {
        Watchdog::spawn(handle, deadline, Some((every, Box::new(check))))
    }

    #[allow(clippy::type_complexity)]
    fn spawn(
        handle: Arc<dyn ProcessHandle>,
        deadline: Duration,
        mut check: Option<(Duration, Box<dyn FnMut() -> bool + Send>)>,
    ) -> Watchdog {
        let (done, wait) = channel::<()>();
        let fired = Arc::new(AtomicU8::new(QUIET));
        let said = fired.clone();
        let _ = std::thread::Builder::new()
            .name("edom-watchdog".to_owned())
            .spawn(move || {
                let start = Instant::now();
                loop {
                    let left = deadline.saturating_sub(start.elapsed());
                    if left.is_zero() {
                        said.store(DEADLINE, Ordering::SeqCst);
                        handle.end();
                        return;
                    }
                    let step = check.as_ref().map_or(left, |(every, _)| left.min(*every));
                    match wait.recv_timeout(step) {
                        Err(RecvTimeoutError::Timeout) => {
                            if let Some((_, check)) = check.as_mut() {
                                if check() {
                                    said.store(CHECK, Ordering::SeqCst);
                                    handle.end();
                                    return;
                                }
                            }
                        }
                        // Finished, or the watchdog was dropped.
                        _ => return,
                    }
                }
            });
        Watchdog {
            done: Some(done),
            fired,
        }
    }

    /// Whether it has killed the child, and why, so far.
    pub fn fired(&self) -> Fired {
        match self.fired.load(Ordering::SeqCst) {
            DEADLINE => Fired {
                timed_out: true,
                checked: false,
            },
            CHECK => Fired {
                timed_out: false,
                checked: true,
            },
            _ => Fired::default(),
        }
    }

    /// Stop watching, and say whether it had killed the child, and why.
    pub fn finish(mut self) -> Fired {
        if let Some(done) = self.done.take() {
            let _ = done.send(());
        }
        self.fired()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::{FakeRun, MemProcesses};

    const WHO: Principal = Principal::Core("test");

    /// An access over `processes` whose principal `test` may run `programs`.
    fn access(processes: &Arc<MemProcesses>, programs: &[&str]) -> ProcessAccess {
        let access = ProcessAccess::new(processes.clone());
        for program in programs {
            access.grants().allow_core("test", program);
        }
        access
    }

    fn run(program: &str) -> Run {
        Run::new(ProcessCommand::new(program))
    }

    // spec: packages/model#R32
    #[test]
    fn a_bounded_run_keeps_what_it_printed_and_how_it_ended() {
        let processes = Arc::new(MemProcesses::new());
        processes.program("ok", |_| FakeRun::prints("hello\n"));
        processes.program("bad", |_| FakeRun::fails(3, "no such thing"));
        let access = access(&processes, &["ok", "bad", "none"]);
        let out = access.run_bounded(&run("ok"), &WHO).expect("runs");
        assert!(out.ok(), "{out:?}");
        assert_eq!(out.stdout_text(), "hello\n");
        let out = access.run_bounded(&run("bad"), &WHO).expect("runs");
        assert!(!out.ok());
        assert_eq!((out.code, out.stderr.as_str()), (Some(3), "no such thing"));
        assert!(!out.truncated && !out.timed_out && !out.cancelled);
        assert!(access.run_bounded(&run("none"), &WHO).is_err());
    }

    // spec: packages/model#R33
    #[test]
    fn a_run_past_its_limit_is_killed_and_truncated() {
        let processes = Arc::new(MemProcesses::new());
        processes.program("loud", |_| FakeRun::prints(vec![b'x'; 100]).held());
        processes.program("ten", |_| FakeRun::prints(vec![b'x'; 10]));
        let access = access(&processes, &["loud", "ten"]);
        let out = access
            .run_bounded(&run("loud").limit(10), &WHO)
            .expect("runs");
        assert!(out.truncated && !out.ok(), "{out:?}");
        assert_eq!(out.stdout.len(), 10);
        assert_eq!(processes.kills(), 1);
        // Exactly the limit is not past it.
        let out = access
            .run_bounded(&run("ten").limit(10), &WHO)
            .expect("runs");
        assert!(out.ok() && !out.truncated, "{out:?}");
    }

    // spec: packages/model#R34
    #[test]
    fn a_run_past_its_deadline_or_cancelled_is_killed() {
        let processes = Arc::new(MemProcesses::new());
        processes.program("hang", |_| FakeRun::prints("x").held());
        let access = access(&processes, &["hang"]);
        let started = Instant::now();
        let out = access
            .run_bounded(&run("hang").deadline(Duration::from_millis(50)), &WHO)
            .expect("runs");
        assert!(out.timed_out && !out.cancelled && !out.ok(), "{out:?}");
        assert!(started.elapsed() < Duration::from_secs(10));
        let token = CancelToken::new();
        let cancel = token.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            cancel.cancel();
        });
        let out = access
            .run_bounded(&run("hang").token(token), &WHO)
            .expect("runs");
        assert!(out.cancelled && !out.timed_out && !out.ok(), "{out:?}");
        assert_eq!(processes.kills(), 2);
    }

    // spec: packages/model#R35
    #[test]
    fn a_streamed_run_hands_its_output_in_order_and_keeps_none() {
        let processes = Arc::new(MemProcesses::new());
        processes.program("log", |_| FakeRun::prints("a\nb\nc\n").in_chunks_of(1));
        let access = access(&processes, &["log"]);
        let mut seen = Vec::new();
        let out = access
            .run_streamed(&run("log").limit(1), &WHO, &mut |bytes| {
                seen.extend_from_slice(bytes)
            })
            .expect("runs");
        assert!(out.ok() && out.stdout.is_empty(), "{out:?}");
        assert_eq!(seen, b"a\nb\nc\n");
    }

    // spec: packages/model#R34
    #[test]
    fn a_watchdog_check_stops_the_child_before_its_deadline() {
        let processes = Arc::new(MemProcesses::new());
        processes.program("hang", |_| FakeRun::prints("x").held());
        let access = access(&processes, &["hang"]);
        let child = access
            .spawn_as(&ProcessCommand::new("hang"), &WHO)
            .expect("starts");
        let mut ticks = 0;
        let watchdog = Watchdog::start_checking(
            child.handle.clone(),
            Duration::from_secs(60),
            Duration::from_millis(5),
            move || {
                ticks += 1;
                ticks > 2
            },
        );
        let mut out = Vec::new();
        let _ = child.output.take(1 << 20).read_to_end(&mut out);
        child.handle.wait();
        let fired = watchdog.finish();
        assert!(fired.checked && !fired.timed_out, "{fired:?}");
    }

    /// A real git cut off while it holds the index's lock: `git commit -a` waits in its
    /// pre-commit hook, the lock taken, and is cancelled. It is asked to end, removes its
    /// lock, and has ended by the time the run returns (R86).
    // spec: packages/model#R86
    #[test]
    fn a_cancelled_git_ends_and_leaves_no_index_lock() {
        use crate::process::{ProcessRunner, RealProcesses};
        let has_git = std::process::Command::new("git")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success());
        if !has_git {
            eprintln!("skipped: there is no git on PATH");
            return;
        }
        let dir = std::env::temp_dir().join(format!("edom-cut-git-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(&dir)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
        };
        git(&["init", "-q"]);
        std::fs::write(dir.join("a.txt"), "a\n").unwrap();
        git(&["add", "a.txt"]);
        let waiting = dir.join("waiting");
        let hook = dir.join(".git/hooks/pre-commit");
        std::fs::write(
            &hook,
            format!(
                "#!/bin/sh\n: > '{}'\nwhile :; do sleep 0.05; done\n",
                waiting.display()
            ),
        )
        .unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let command = ProcessCommand::new("git")
            .dir(&dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .args(["commit", "-a", "-q", "-m", "Never"]);
        let token = CancelToken::new();
        let cancel = token.clone();
        let (lock, seen) = (dir.join(".git/index.lock"), waiting.clone());
        let held = std::thread::spawn(move || {
            let started = Instant::now();
            while !seen.exists() && started.elapsed() < Duration::from_secs(20) {
                std::thread::sleep(Duration::from_millis(5));
            }
            let held = lock.exists();
            cancel.cancel();
            held
        });
        let child = RealProcesses.spawn(&command).expect("git starts");
        let started = Instant::now();
        let out = read_bounded(child, &Run::new(command).token(token), None);
        assert!(
            held.join().unwrap(),
            "git held the index's lock in its hook"
        );
        assert!(out.cancelled && !out.ok(), "{out:?}");
        assert!(
            !dir.join(".git/index.lock").exists(),
            "the cut-off git left .git/index.lock"
        );
        assert!(started.elapsed() < Duration::from_secs(20));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A program past its deadline is asked to end and may clean up; one that ignores the
    /// request is killed at the grace's end (R86).
    // spec: packages/model#R86
    #[test]
    fn a_run_past_its_deadline_is_asked_to_end_then_killed() {
        use crate::process::{ProcessRunner, RealProcesses};
        let dir = std::env::temp_dir().join(format!("edom-run-end-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cleaned = dir.join("cleaned");
        let script = format!(
            "trap 'echo done > {}; exit 0' TERM; while :; do sleep 0.05; done",
            cleaned.display()
        );
        let command = ProcessCommand::new("/bin/sh").args(["-c", script.as_str()]);
        let child = RealProcesses.spawn(&command).unwrap();
        let run = Run::new(command).deadline(Duration::from_millis(200));
        let out = read_bounded(child, &run, None);
        assert!(out.timed_out, "{out:?}");
        assert!(cleaned.exists(), "it was killed before it could clean up");
        // One that ignores the request ends at the grace's end, not never.
        let command = ProcessCommand::new("/bin/sh")
            .args(["-c", "trap '' TERM; while :; do sleep 0.05; done"]);
        let child = RealProcesses.spawn(&command).unwrap();
        let started = Instant::now();
        let out = read_bounded(
            child,
            &Run::new(command).deadline(Duration::from_millis(200)),
            None,
        );
        assert!(out.timed_out && out.code.is_none(), "{out:?}");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
