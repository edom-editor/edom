//! The shell: the winit front end to `petra`.
//!
//! [`app::run`] opens a window and runs the event loop the `edom-shell` binary uses. [`keys`]
//! turns winit key events into key chords, and [`stats`] summarises frame timings for the
//! binary's bench output. Everything the window shows is drawn by the engine, and every key
//! goes to it: there is no drawing or editing code here.

/// Say a line on standard error, as `eprintln!` does, through the process's log
/// (`edom_protocol::log`): the line is queued and written by a thread of its own, so it
/// never blocks the editor's thread on a full pipe (R109), and it is dropped when standard
/// error is closed or broken (a pipe whose reader has gone, a closed terminal), where
/// `eprintln!` panics and a panic outside a guarded site would end the run without its
/// saves (spec/shell/app#R90). Every message of the shell goes through this.
#[macro_export]
macro_rules! say {
    ($($arg:tt)*) => {
        $crate::log_line(::std::format!($($arg)*))
    };
}

/// What the shell says only because a trace or a measurement asked for it: standard error
/// alone, never the log, which it would fill with pages' text (spec/shell/app.md#R123).
#[macro_export]
macro_rules! trace {
    ($($arg:tt)*) => {
        $crate::trace_line(::std::format!($($arg)*))
    };
}

/// [`trace!`]'s line: said on standard error, not kept in the log.
pub fn trace_line(line: String) {
    petra::edom_protocol::log::line(line);
}

/// A failure that loses or stops keeping the owner's state: `line` is said on standard
/// error, and `shown`, the first of its `kind` this run, in edom's echo area and
/// `*Messages*` once a frame is up (`Editor::show_lost_state`): an app started from the
/// Finder has no standard error (spec/shell/app#R115).
pub fn lost_state(kind: &'static str, line: String, shown: String) {
    // The log keeps it through the record `keep_lost_state_in_log` set, as it keeps the
    // core's own (spec/shell/app.md#R120).
    keep_lost_state_in_log();
    petra::edom_protocol::log::lost(kind, line, shown);
}

/// Every lost-state failure, the core's included (an undo history, the picks, a history
/// not written), is kept in the shell's log too (spec/shell/app.md D44).
pub fn keep_lost_state_in_log() {
    petra::edom_protocol::log::set_lost_record(panics::log_said);
}

/// What [`say!`] does with its line: said on standard error, and appended to the shell's
/// log with its time, addresses left out (spec/shell/app.md#R120): an app started from the
/// Dock has no standard error.
pub fn log_line(line: String) {
    panics::log_said(&line);
    petra::edom_protocol::log::line(line);
}

/// How long the process waits at its end for its last messages to be written.
const LOG_FLUSH: std::time::Duration = std::time::Duration::from_secs(2);

/// Write out the messages still queued, waiting at most [`LOG_FLUSH`]: before the process
/// exits.
pub fn flush_log() {
    petra::edom_protocol::log::flush(LOG_FLUSH);
}

pub mod app;
pub mod appearance;
#[cfg(target_os = "macos")]
pub mod cookies;
pub mod held;
pub mod instance;
pub mod keys;
pub mod panics;
mod run;
pub mod runner;
pub use run::run;
pub mod film;
pub mod script;
#[cfg(target_os = "macos")]
pub mod secrets;
pub mod session;
pub mod share;
#[cfg(target_os = "macos")]
pub mod spell;
pub mod startup;
pub mod stats;
pub mod system_open;
#[cfg(target_os = "macos")]
pub mod web;
#[cfg(not(target_os = "macos"))]
#[path = "web_none.rs"]
pub mod web;

static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

/// Milliseconds since the first call, for lining up traces.
pub fn clock_ms() -> u128 {
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis()
}

/// With `EDOM_TRACE_STARTUP` set, say on standard error that startup reached `phase`, in
/// milliseconds since the first mark (the start of `main`). docs/performance.md.
pub fn startup_mark(phase: &str) {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ON.get_or_init(|| std::env::var_os("EDOM_TRACE_STARTUP").is_some()) {
        let at = START.get_or_init(std::time::Instant::now).elapsed();
        crate::trace!("startup: {phase} at {:.1} ms", at.as_secs_f64() * 1e3);
    }
}

// See spec/shell/app#R69.
/// The user's home directory, if `HOME` names an absolute one: every default path the
/// shell derives from it (init files, downloads, applications, the data directory) is
/// none without it, never one relative to the working directory.
pub fn home_dir() -> Option<std::path::PathBuf> {
    home_dir_from(std::env::var_os("HOME").as_deref())
}

/// [`home_dir`] for this value of `HOME`.
pub fn home_dir_from(home: Option<&std::ffi::OsStr>) -> Option<std::path::PathBuf> {
    home.map(std::path::PathBuf::from)
        .filter(|home| home.is_absolute())
}

/// Where panics are written: `~/Library/Logs/edom/edom-shell.log` ([`panics::log_path`]),
/// if anywhere.
pub fn panic_log_path() -> Option<std::path::PathBuf> {
    panics::log_path()
}

/// [`panic_log_path`] as the user is told it.
pub fn panic_log_shown() -> String {
    panic_log_path().map_or_else(
        || "nowhere (panics are not logged this run)".to_owned(),
        |path| path.display().to_string(),
    )
}

/// Log every panic ([`panics::install`], SHELL-0001, SHELL-0002).
pub fn install_panic_log() {
    panics::install();
    keep_lost_state_in_log();
}

#[cfg(test)]
mod tests {
    use std::process::{Command, Stdio};

    /// The lines `EDOM_WEB_TRACE` and `EDOM_TRACE_STARTUP` turn on are traces: said on
    /// standard error, never kept in the log, where a private page's PDF name would stay
    /// (spec/shell/app.md D48). Every one goes through `trace!`.
    // spec: shell/app#R123
    #[test]
    fn traces_never_reach_the_log() {
        for (file, text) in [
            ("web.rs", include_str!("web.rs")),
            ("lib.rs", include_str!("lib.rs")),
        ] {
            for line in text.lines() {
                let said = line.contains("say!(\"web ") || line.contains("say!(\"startup:");
                assert!(!said, "{file}: a trace said into the log: {line}");
            }
        }
    }

    // spec: shell/app#R90
    #[test]
    fn a_message_to_a_broken_standard_error_is_dropped() {
        const CHILD: &str = "EDOM_TEST_SAY_TO_A_BROKEN_PIPE";
        if std::env::var_os(CHILD).is_some() {
            // More than a pipe holds: the writes go on after the reader has gone.
            for n in 0..20_000 {
                crate::say!("line {n} that nobody reads");
            }
            return;
        }
        let mut child = Command::new(std::env::current_exe().expect("the test binary"))
            .args([
                "--exact",
                "tests::a_message_to_a_broken_standard_error_is_dropped",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD, "1")
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the test binary runs");
        // The reader goes at once: every later write to standard error is EPIPE.
        drop(child.stderr.take());
        let status = child.wait().expect("the child ends");
        assert!(
            status.success(),
            "writing to a broken stderr ended the run: {status}"
        );
    }

    /// A panic's record keeps a short first line of its message with what it quoted
    /// hidden, the place and the backtrace: the hook the app installs, writing the log under
    /// a temporary HOME (spec/shell/app.md#R124).
    // spec: shell/app#R124
    #[test]
    fn a_panic_record_holds_no_text_the_panic_quoted() {
        const CHILD: &str = "EDOM_TEST_PANIC_RECORD_HOME";
        if let Some(home) = std::env::var_os(CHILD) {
            // The path the app's `install` takes from HOME.
            crate::panics::install_at(crate::panics::log_path_from(Some(home.as_os_str()), None));
            let line = String::from("hunter2é secret");
            let cut = 8;
            let _ = crate::panics::catch(crate::panics::Site::Key, || line[..cut].len());
            let buffer_line = String::from("my password is swordfish");
            let _ = crate::panics::catch(crate::panics::Site::Redraw, || {
                assert_eq!(buffer_line.as_str(), "x");
            });
            let _ = crate::panics::catch(crate::panics::Site::Tick, || {
                std::hint::black_box(Err::<(), _>("token=abcdef")).unwrap();
            });
            let long = "y".repeat(400);
            let _ = crate::panics::catch(crate::panics::Site::Wake, || {
                if !long.is_empty() {
                    panic!("{long}");
                }
            });
            // Written by the writer thread: wait for it.
            std::thread::sleep(std::time::Duration::from_millis(800));
            return;
        }
        let home = std::env::temp_dir().join(format!("edom-shell-record-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let status = Command::new(std::env::current_exe().expect("the test binary"))
            .args([
                "--exact",
                "tests::a_panic_record_holds_no_text_the_panic_quoted",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD, &home)
            .env("RUST_BACKTRACE", "0")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("the test binary runs");
        assert!(status.success(), "{status}");
        let log = std::fs::read_to_string(home.join("Library/Logs/edom/edom-shell.log"))
            .expect("the log was written under HOME");
        for secret in ["hunter2", "swordfish", "abcdef"] {
            assert!(!log.contains(secret), "{secret} is in the log:\n{log}");
        }
        assert_eq!(log.matches("--- panic at unix time").count(), 4, "{log}");
        assert!(log.contains("in key at shell/src/lib.rs:"), "{log}");
        assert!(log.contains("is not a char boundary"), "{log}");
        assert!(log.contains("assertion `left == right` failed"), "{log}");
        assert!(log.contains(&format!("{}...", "y".repeat(197))), "{log}");
        assert!(!log.contains(&"y".repeat(201)), "{log}");
        // The backtrace of each first panic of a place.
        assert!(log.contains("0: "), "{log}");
        let _ = std::fs::remove_dir_all(&home);
    }

    /// With standard error going nowhere (an app started from the Dock), what the shell
    /// says and the site data's records still reach the log: with their time, addresses
    /// left out, the file the owner's alone (spec/shell/app.md#R120).
    // spec: shell/app#R120
    #[test]
    fn what_the_shell_says_is_in_its_log_without_addresses() {
        const CHILD: &str = "EDOM_TEST_SAY_INTO_THE_LOG";
        if let Some(path) = std::env::var_os(CHILD) {
            crate::panics::install_at(Some(std::path::PathBuf::from(path)));
            crate::say!("edom-shell: PDF https://arcade.example/room in /tmp/a.pdf");
            assert!(crate::panics::log_now(
                "Site data of the default profile sealed"
            ));
            // The said line goes through the writer thread: wait for it.
            std::thread::sleep(std::time::Duration::from_millis(500));
            return;
        }
        let dir = std::env::temp_dir().join(format!("edom-shell-said-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("logs/edom-shell.log");
        let status = Command::new(std::env::current_exe().expect("the test binary"))
            .args([
                "--exact",
                "tests::what_the_shell_says_is_in_its_log_without_addresses",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD, &path)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("the test binary runs");
        assert!(status.success(), "{status}");
        let log = std::fs::read_to_string(&path).expect("the log was written");
        assert!(log.contains("PDF <url> in /tmp/a.pdf"), "{log}");
        assert!(!log.contains("arcade"), "{log}");
        assert!(
            log.contains("Site data of the default profile sealed"),
            "{log}"
        );
        // Each line begins with its time in UTC.
        assert!(
            log.lines()
                .all(|line| line.len() > 21 && line.as_bytes()[19] == b'Z'),
            "{log}"
        );
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
