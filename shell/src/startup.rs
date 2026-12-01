//! Starts that do not finish, and safe mode (SHELL-0003).
//!
//! A start writes a marker, `starting`, beside the session file before it does anything
//! that could fail on what the last run left (the init files, the session), says in it how
//! far it got, and removes it once the first frame is on the screen. A marker found at
//! launch means the last start never got there: it crashed, hung, or drew nothing until it
//! was quit. That start, an Option key held at launch and `--safe` start in safe mode: the
//! session is not restored (`M-x session-restore` brings it back, or one workspace at a
//! time with `session-restore-workspace`), and it is not saved over until it is. The init
//! files and the packages they enable still load, unless the last start stopped while
//! loading them; then they are left out too.

use std::path::{Path, PathBuf};

/// The marker's name, beside the session file.
pub const MARKER: &str = "starting";

/// How far a start got, as the marker says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Starting the Lisp runtime and loading the init files (and the packages they enable).
    Init,
    /// Restoring the session.
    Restore,
    /// Drawing the first frame.
    Drawing,
    /// Running, in the first [`RUNNING_GRACE`] after the first frame: a session that brings
    /// edom down a moment after it is drawn is a start that did not finish
    /// (spec/shell/app#R104).
    Running,
}

/// How long after its first frame a run's marker stays: a run that ends without its
/// after-loop steps before then counts as a start that did not finish.
pub const RUNNING_GRACE: std::time::Duration = std::time::Duration::from_secs(30);

impl Phase {
    pub fn name(self) -> &'static str {
        match self {
            Phase::Init => "init",
            Phase::Restore => "restore",
            Phase::Drawing => "drawing",
            Phase::Running => "running",
        }
    }

    /// What it was doing, for a sentence.
    pub fn doing(self) -> &'static str {
        match self {
            Phase::Init => "loading the init files",
            Phase::Restore => "restoring the session",
            Phase::Drawing => "drawing its first frame",
            Phase::Running => "running, just after its first frame",
        }
    }

    fn named(name: &str) -> Option<Phase> {
        [Phase::Init, Phase::Restore, Phase::Drawing, Phase::Running]
            .into_iter()
            .find(|p| p.name() == name)
    }
}

/// What the marker of a start that did not finish said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LastStart {
    /// Where it stopped.
    pub phase: Phase,
    /// How many starts in a row did not finish, that one included.
    pub unfinished: u32,
}

impl LastStart {
    /// The marker's text, as [`LastStart::parse`] reads it.
    fn text(self) -> String {
        format!("{} {}\n", self.phase.name(), self.unfinished)
    }

    fn parse(text: &str) -> Option<LastStart> {
        let mut words = text.split_whitespace();
        let phase = Phase::named(words.next()?)?;
        let unfinished = words.next().and_then(|n| n.parse().ok()).unwrap_or(1);
        Some(LastStart { phase, unfinished })
    }
}

/// This start's marker.
#[derive(Debug, Clone)]
pub struct Marker {
    path: PathBuf,
    unfinished: u32,
}

/// The most of a marker that is read.
const MARKER_LIMIT: u64 = 4096;

impl Marker {
    /// Read what the last start left in `dir` and write this start's marker, at
    /// [`Phase::Init`]. A marker that cannot be read as one counts as a start that did not
    /// finish, stopped at the init files.
    pub fn begin(dir: &Path) -> (Marker, Option<LastStart>) {
        let path = dir.join(MARKER);
        // Bounded and without waiting: a FIFO, a device or a large file at its name is a
        // start that did not finish, never a hang (spec/core/session.md#R43).
        let read = petra::edom_core::fs::FileAccess::system().read(&path, MARKER_LIMIT);
        let last = match read.map(String::from_utf8) {
            Ok(Ok(text)) => Some(LastStart::parse(&text).unwrap_or(LastStart {
                phase: Phase::Init,
                unfinished: 1,
            })),
            Err(error) if error.kind == petra::edom_core::FsErrorKind::NotFound => None,
            _ => Some(LastStart {
                phase: Phase::Init,
                unfinished: 1,
            }),
        };
        let marker = Marker {
            path,
            unfinished: last.map_or(1, |last| last.unfinished.saturating_add(1)),
        };
        marker.reached(Phase::Init);
        (marker, last)
    }

    /// This start got to `phase`.
    pub fn reached(&self, phase: Phase) {
        let text = LastStart {
            phase,
            unfinished: self.unfinished,
        }
        .text();
        if let Err(error) = crate::session::write_atomic(&self.path, &text) {
            crate::say!("edom-shell: {}: {error}", self.path.display());
        }
    }

    /// The first frame is on the screen: the start finished.
    pub fn finished(self) {
        if let Err(error) = std::fs::remove_file(&self.path) {
            if error.kind() != std::io::ErrorKind::NotFound {
                crate::say!("edom-shell: {}: {error}", self.path.display());
            }
        }
    }
}

/// Whether and how this start is in safe mode.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SafeMode {
    /// Why, said in the echo area; `None` for a plain start.
    pub why: Option<String>,
    /// Leave the init files (and the packages they enable) out as well.
    pub skip_init: bool,
}

/// Decide safe mode from what the last start left, `--safe`, and whether Option was held.
pub fn choose(last: Option<LastStart>, flag: bool, option_held: bool) -> SafeMode {
    if let Some(last) = last {
        let starts = match last.unfinished {
            1 => "The last start".to_owned(),
            n => format!("The last {n} starts"),
        };
        let why = if last.phase == Phase::Running {
            format!(
                "{starts} ended within {} s of the first frame",
                RUNNING_GRACE.as_secs()
            )
        } else {
            format!(
                "{starts} did not reach the first frame (stopped while {})",
                last.phase.doing()
            )
        };
        return SafeMode {
            why: Some(why),
            skip_init: last.phase == Phase::Init,
        };
    }
    let why = if flag {
        Some("--safe was given".to_owned())
    } else if option_held {
        Some("Option was held at launch".to_owned())
    } else {
        None
    };
    SafeMode {
        why,
        skip_init: false,
    }
}

/// What the echo area says at a start in safe mode.
pub fn message(safe: &SafeMode) -> Option<String> {
    let why = safe.why.as_ref()?;
    let init = if safe.skip_init {
        "; the init files were not loaded either"
    } else {
        ""
    };
    Some(format!(
        "Safe mode: {why}. The session was not restored{init}: M-x session-restore brings it \
         back (session-restore-workspace, one workspace at a time)"
    ))
}

/// How the app edits, before the init files run (which may change it): evil on unless
/// `--emacs` (decision 0143), and outside evil up to 20 typed characters to an undo step,
/// as Emacs's `amalgamating-undo-limit` (spec/core/transactions.md#R20b). Evil's insert
/// state groups its own typing (R20a).
pub fn editing_defaults(editor: &mut petra::edom_core::Editor, evil: bool) {
    editor.set_amalgamate_inserts(true);
    editor.set_evil(evil);
}

/// What a start says in the echo area, in the order said, each also in `*Messages*`: the
/// init files' message, then why it runs without Lisp, then safe mode, so that safe mode is
/// said last and is what the echo area shows (SHELL-0003).
pub fn start_messages(
    init: Option<String>,
    lisp_failure: Option<&str>,
    safe: &SafeMode,
) -> Vec<String> {
    let lisp =
        lisp_failure.map(|why| format!("Running without Lisp (no init, no Lisp commands): {why}"));
    init.into_iter().chain(lisp).chain(message(safe)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Outside evil, the app's typing is undone 20 characters at a time, as Emacs's.
    // spec: core/transactions#R20b
    #[test]
    fn the_app_groups_twenty_typed_characters_to_an_undo_step_outside_evil() {
        use petra::edom_core::{Editor, KeyChord};
        let mut editor = Editor::new();
        editing_defaults(&mut editor, false);
        for c in "abcdefghijklmnopqrstuvwxy".chars() {
            editor.handle_key(KeyChord::char(c));
        }
        assert!(editor.undo());
        assert_eq!(editor.text(), "abcdefghijklmnopqrst");
        assert!(editor.undo());
        assert_eq!(editor.text(), "");
        // With evil, insert state makes its own step.
        let mut editor = Editor::new();
        editing_defaults(&mut editor, true);
        assert!(editor.amalgamate_inserts());
    }

    // spec: shell/app#R78
    #[test]
    fn a_marker_longer_than_four_kib_is_unparsable_and_the_count_saturates() {
        let dir = std::env::temp_dir().join(format!("edom-marker-long-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut long = "restore 7".to_owned();
        long.push_str(&" ".repeat(5000));
        std::fs::write(dir.join(MARKER), &long).unwrap();
        let (_marker, last) = Marker::begin(&dir);
        assert_eq!(
            last,
            Some(LastStart {
                phase: Phase::Init,
                unfinished: 1
            })
        );
        std::fs::write(dir.join(MARKER), "drawing 4294967295\n").unwrap();
        let (marker, _) = Marker::begin(&dir);
        assert_eq!(marker.unfinished, u32::MAX);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A FIFO at the marker's name does not hold the start: it counts as a start that did
    /// not finish.
    // spec: core/session#R43
    #[test]
    fn a_fifo_at_the_marker_does_not_hang_the_start() {
        let dir = std::env::temp_dir().join(format!("edom-marker-fifo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let made = std::process::Command::new("mkfifo")
            .arg(dir.join(MARKER))
            .status()
            .unwrap();
        assert!(made.success());
        let (_marker, last) = Marker::begin(&dir);
        assert_eq!(last.map(|l| l.unfinished), Some(1));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // spec: shell/app#R17, shell/app#R32, shell/app#R65
    // spec: shell/app#R29, shell/app#R30
    #[test]
    fn safe_mode_is_said_last_even_without_lisp() {
        let safe = choose(None, true, false);
        let said = start_messages(
            Some("Init: ~/.edom/init.rkt".into()),
            Some("no racket"),
            &safe,
        );
        assert_eq!(said.len(), 3);
        assert_eq!(said[0], "Init: ~/.edom/init.rkt");
        assert_eq!(
            said[1],
            "Running without Lisp (no init, no Lisp commands): no racket"
        );
        assert!(
            said[2].starts_with("Safe mode: --safe was given."),
            "{}",
            said[2]
        );
        let plain = choose(None, false, false);
        assert_eq!(
            start_messages(None, Some("no racket"), &plain),
            ["Running without Lisp (no init, no Lisp commands): no racket"]
        );
        assert!(start_messages(None, None, &plain).is_empty());
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("edom-shell-startup-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    // spec: core/session#R23, shell/app#R27, shell/app#R28
    #[test]
    fn a_start_that_finishes_leaves_no_marker() {
        let dir = temp_dir("finished");
        let (marker, last) = Marker::begin(&dir);
        assert_eq!(last, None);
        assert!(dir.join(MARKER).exists());
        marker.reached(Phase::Restore);
        marker.finished();
        assert!(!dir.join(MARKER).exists());
        let (_, last) = Marker::begin(&dir);
        assert_eq!(last, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A run brought down just after its first frame left its marker at `running`: the
    /// next start is in safe mode and says so (the session not restored, the init files
    /// loaded).
    // spec: shell/app#R104
    #[test]
    fn a_run_that_ends_just_after_its_first_frame_leads_to_safe_mode() {
        let dir = temp_dir("running");
        let (marker, _) = Marker::begin(&dir);
        marker.reached(Phase::Running);
        drop(marker);
        let (next, last) = Marker::begin(&dir);
        let last = last.expect("the marker was left");
        assert_eq!(last.phase, Phase::Running);
        let safe = choose(Some(last), false, false);
        assert_eq!(
            safe.why.as_deref(),
            Some("The last start ended within 30 s of the first frame")
        );
        assert!(!safe.skip_init);
        next.finished();
        let _ = std::fs::remove_dir_all(&dir);
    }

    // spec: core/session#R23, shell/app#R27, shell/app#R28
    // spec: shell/app#R78
    #[test]
    fn starts_that_do_not_finish_are_counted_and_say_where_they_stopped() {
        let dir = temp_dir("unfinished");
        let (marker, _) = Marker::begin(&dir);
        marker.reached(Phase::Restore);
        drop(marker);
        let (marker, last) = Marker::begin(&dir);
        assert_eq!(
            last,
            Some(LastStart {
                phase: Phase::Restore,
                unfinished: 1
            })
        );
        drop(marker);
        let (marker, last) = Marker::begin(&dir);
        assert_eq!(
            last,
            Some(LastStart {
                phase: Phase::Init,
                unfinished: 2
            })
        );
        marker.finished();
        let _ = std::fs::remove_dir_all(&dir);
    }

    // spec: core/session#R24, shell/app#R29, shell/app#R30, shell/app#R32
    #[test]
    fn safe_mode_comes_from_the_last_start_the_flag_or_option() {
        assert_eq!(choose(None, false, false), SafeMode::default());
        let restore = choose(
            Some(LastStart {
                phase: Phase::Restore,
                unfinished: 2,
            }),
            false,
            false,
        );
        assert!(!restore.skip_init);
        assert!(restore
            .why
            .as_deref()
            .unwrap()
            .starts_with("The last 2 starts"));
        let init = choose(
            Some(LastStart {
                phase: Phase::Init,
                unfinished: 1,
            }),
            false,
            false,
        );
        assert!(init.skip_init);
        assert!(message(&init)
            .unwrap()
            .contains("init files were not loaded"));
        assert_eq!(
            choose(None, true, false).why.as_deref(),
            Some("--safe was given")
        );
        assert!(choose(None, false, true).why.is_some());
        assert_eq!(message(&SafeMode::default()), None);
    }
}
