//! What every windowed test shares: its shells run invisibly (WV-0058) and are watched
//! while they run. The window is made and drawn to but never shown, the application never
//! becomes active and has no Dock icon, so nothing appears on the screen of whoever works
//! on the Mac and window managers do not rearrange their windows.
//!
//! The watch asks the window server for the shell's windows (`CGWindowListCopyWindowInfo`)
//! and the workspace for its application (`NSRunningApplication`) every few milliseconds.
//! A window on the screen, the application active, or an activation policy other than
//! prohibited once a window exists ends the shell at once and fails the test.

#![allow(dead_code)]

use std::process::{Child, Command, Output};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// How often the watch looks.
const EVERY: Duration = Duration::from_millis(10);

/// The variable that makes a shell invisible (`EDOM_TEST_INVISIBLE=1`).
pub fn invisible(command: &mut Command) -> &mut Command {
    command.env("EDOM_TEST_INVISIBLE", "1")
}

/// What the watch saw of one shell.
#[derive(Default)]
struct Seen {
    /// The most windows the shell had at once (none on the screen, or `broken` says so).
    windows: usize,
    /// The first thing that made the run visible.
    broken: Option<String>,
}

/// A shell being watched; [`Watch::check`] stops the watch and fails if it saw anything.
pub struct Watch {
    pid: u32,
    stop: Arc<AtomicBool>,
    seen: Arc<Mutex<Seen>>,
    thread: Option<JoinHandle<()>>,
}

impl Watch {
    /// Watch the shell `child` from now until [`Watch::check`].
    pub fn start(child: &Child) -> Watch {
        let pid = child.id();
        let stop = Arc::new(AtomicBool::new(false));
        let seen = Arc::new(Mutex::new(Seen::default()));
        let thread = {
            let (stop, seen) = (stop.clone(), seen.clone());
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    if let Some(broken) = look(pid as i32, &seen) {
                        // Out of sight at once, then the test fails.
                        let _ = Command::new("/bin/kill")
                            .args(["-9", &pid.to_string()])
                            .status();
                        seen.lock().unwrap().broken.get_or_insert(broken);
                        return;
                    }
                    std::thread::sleep(EVERY);
                }
            })
        };
        Watch {
            pid,
            stop,
            seen,
            thread: Some(thread),
        }
    }

    /// Stop watching (call it once the shell has ended) and panic if the shell was seen:
    /// a window on the screen or the application active.
    pub fn check(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let seen = self.seen.lock().unwrap();
        if let Some(broken) = &seen.broken {
            panic!(
                "the shell (pid {}) was visible and was killed: {broken}",
                self.pid
            );
        }
        eprintln!(
            "invisible: the shell (pid {}) had up to {} window(s), none on the screen, \
             and was never active",
            self.pid, seen.windows
        );
    }
}

/// One look at process `pid`: what makes it visible, if anything.
fn look(pid: i32, seen: &Mutex<Seen>) -> Option<String> {
    let windows = edom_webview::windows_of_process(pid);
    {
        let mut seen = seen.lock().unwrap();
        seen.windows = seen.windows.max(windows.len());
    }
    if let Some(window) = windows.iter().find(|window| window.onscreen) {
        return Some(format!("window on the screen: {window:?}"));
    }
    let state = edom_webview::application_state(pid)?;
    if state.active {
        return Some(format!("the application is active: {state:?}"));
    }
    // Before winit sets it, a process that has just made its NSApplication is regular for
    // a moment; once it has a window it must be prohibited.
    if !windows.is_empty() && state.policy != 2 {
        return Some(format!(
            "the application has a window and the activation policy {} (2 is prohibited)",
            state.policy
        ));
    }
    None
}

/// Run `command` invisibly, watched, to the end, as [`Command::output`] does.
pub fn output(command: &mut Command) -> Output {
    invisible(command);
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let child = command.spawn().expect("the shell starts");
    let watch = Watch::start(&child);
    let output = child.wait_with_output().expect("the shell's output");
    watch.check();
    output
}
