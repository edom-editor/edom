//! The session file: what the application restores at start and saves while it runs.
//!
//! The core knows what a session is and how to write and read one
//! (`Editor::session`, `Editor::load_session`; docs/design/decisions/workspaces.md, WS-0013). The
//! shell knows where the file is and when to save (WS-0014):
//!
//! - **Where.** `~/Library/Application Support/edom/session.sexp` ([`default_path`]). The
//!   path is always an argument here, so a test names a file in a temporary directory.
//! - **Start.** [`load`] restores the file into the editor. A run that must not depend on
//!   what the last one left (`--no-session`, a bench, a scripted or timed run) does not
//!   call it and has no [`SessionSaver`].
//! - **Saving.** [`SessionSaver::tick`] saves when the session has changed and no input
//!   has arrived for [`IDLE`]; [`SessionSaver::finish`] saves when the application quits,
//!   whatever has changed, so that points and scroll positions are current. If the file
//!   was written by a newer version, nothing is ever saved over it.
//! - **Safety** (FILES-0017, SHELL-0002, SHELL-0003). A file that could not be read or
//!   understood was moved aside by the load (`session.sexp.broken-<time>`), so saving over
//!   its name loses nothing. Before the file is written over, it is kept as
//!   `session.sexp.bak.1` (the older backups moving to `.bak.2` and `.bak.3`): at the first
//!   save of a run, once an hour, and whenever the new session is less than half the old.
//!   While saving is paused (after a caught panic, or in safe mode before the session is
//!   restored: [`Editor::session_saving_allowed`]) nothing is saved while idle, and the
//!   quit writes the session beside the file, as `session.sexp.unsaved-<time>`, instead
//!   of over it.
//!
//! A save has three parts. Taking the session ([`Editor::session`]) reads the editor, so
//! it happens on the editor's thread; it copies names, numbers and the text of buffers
//! that have no file. Turning it into text and writing the file, which ends with a flush
//! to disk, take milliseconds, so the session is handed to a writer thread and the
//! editor's thread goes on. Sessions that arrive while a write is under way replace one
//! another: only the newest is written. The numbers are in
//! docs/design/decisions/workspaces.md, WS-0017.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use petra::edom_core::{SavedSession, SessionLoad};
use petra::Editor;

/// How long the editor must have been left alone before a changed session is saved.
pub const IDLE: Duration = Duration::from_secs(1);

/// Where the session is kept and whether it may be written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionOptions {
    pub path: PathBuf,
    /// False when the file is from a newer version: it is left as it is.
    pub save: bool,
}

/// The session file of the application under the user's home directory `home`.
pub fn path_under(home: &Path) -> PathBuf {
    home.join("Library/Application Support/edom/session.sexp")
}

/// The session file of the application, if the user has a home directory.
pub fn default_path() -> Option<PathBuf> {
    crate::home_dir().map(|home| path_under(&home))
}

/// Restore the session at `path` into `editor` and say how to go on with the file. Call
/// it once the editor has its file system, fetcher and page parser, and before files
/// named on the command line are opened. What could not be restored is in the editor's
/// echo area and in the returned load.
pub fn load(editor: &mut Editor, path: &Path) -> (SessionOptions, SessionLoad) {
    let load = editor.load_session(path);
    let options = SessionOptions {
        path: path.to_owned(),
        save: !load.newer_version && !load.keep_file,
    };
    (options, load)
}

/// The session of a run that does not restore it (safe mode, SHELL-0003): it is saved at
/// `path` once it has been restored, and the file is left as it is until then. The file is
/// looked at as a load would (`Editor::check_session_file`): one from a newer version is
/// never saved over, one that cannot be read is kept, and one that cannot be understood is
/// moved aside before anything is saved at its name (spec/shell/app.md#R100).
pub fn options_without_loading(editor: &mut Editor, path: &Path) -> SessionOptions {
    let checked = editor.check_session_file(path);
    SessionOptions {
        path: path.to_owned(),
        save: !checked.newer_version && !checked.keep_file,
    }
}

/// How many sessions written beside the file at quits that could not save over it are
/// kept: the oldest go.
const UNSAVED_KEPT: usize = 3;

/// Where a session that may not be saved over `path` is written at quit:
/// `<path>.unsaved-<seconds since the epoch>`.
/// A second quit in the same second gets `-2`, `-3`, ... (spec/core/session.md#R41).
pub fn unsaved_path(path: &Path) -> PathBuf {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    petra::edom_core::fs::free_name(
        &petra::edom_core::RealFs,
        path,
        &format!(".unsaved-{seconds}"),
    )
}

/// Remove all but the newest [`UNSAVED_KEPT`] of the sessions written beside `path`,
/// never `written`, the one this quit wrote. They are ordered by their modification
/// times, then their stamps: wall time alone never chooses which goes
/// (spec/core/session.md#R62).
fn prune_unsaved(path: &Path, written: &Path) {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        return;
    };
    let prefix = format!("{}.unsaved-", name.to_string_lossy());
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    // `SECONDS` or `SECONDS-N` (R41), oldest first.
    // Ordered by modification time, then seconds and N.
    type Order = (Option<std::time::SystemTime>, u64, u32);
    let mut found: Vec<(Order, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let stamp = name.strip_prefix(&prefix)?;
            let (seconds, n) = match stamp.split_once('-') {
                Some((seconds, n)) => (seconds, n.parse::<u32>().ok()?),
                None => (stamp, 1),
            };
            let modified = entry.metadata().ok().and_then(|m| m.modified().ok());
            Some(((modified, seconds.parse::<u64>().ok()?, n), entry.path()))
        })
        .filter(|(_, found)| found != written)
        .collect();
    found.sort();
    // The one just written counts among those kept.
    let extra = (found.len() + 1).saturating_sub(UNSAVED_KEPT);
    for (_, old) in found.into_iter().take(extra) {
        let _ = std::fs::remove_file(old);
    }
}

/// Write `text` to `path` so that a reader sees the old file or the new one: a temporary
/// file beside it, flushed to disk, then renamed over it. The directory is created. Only
/// the owner may read the file (mode 0600): it keeps scratch text and page URLs (security
/// review F-07). It is the core's writer (SEC-0065): the temporary file is new
/// (`O_EXCL`, so a link or file put where it goes is never followed or truncated), and the
/// file and its directory are flushed.
pub fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        // Only the owner's, not by the umask (spec/core/session.md#R53).
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    petra::edom_core::fs::FileAccess::system()
        .write_private_here(path, text.as_bytes())
        .map_err(|error| std::io::Error::other(error.to_string()))
}

/// The thread that writes the file.
struct Writer {
    sessions: Sender<SavedSession>,
    thread: JoinHandle<()>,
}

impl Writer {
    fn start(path: PathBuf) -> Writer {
        let (sessions, queue) = channel::<SavedSession>();
        let thread = std::thread::spawn(move || {
            while let Ok(mut session) = queue.recv() {
                // Only the newest of what has piled up is worth writing.
                while let Ok(newer) = queue.try_recv() {
                    session = newer;
                }
                // A panic here is a bug; it costs this save, not the writer
                // (spec/core/session.md#R52).
                let wrote = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let text = session.to_text();
                    // A page's password kept before R65 leaves the file and its backups.
                    petra::edom_core::scrub_kept_sessions(
                        &path,
                        |file| {
                            petra::edom_core::FileSystem::read(
                                &petra::edom_core::RealFs,
                                file,
                                petra::edom_core::fs::SESSION_SCRUB_LIMIT,
                            )
                            .ok()
                        },
                        |file, bytes| {
                            let _ = petra::edom_core::FileSystem::write_in_place(
                                &petra::edom_core::RealFs,
                                file,
                                bytes,
                            );
                        },
                    );
                    // What it replaces is kept first, when a backup is due (FILES-0017).
                    petra::edom_core::fs::keep_backups(
                        &petra::edom_core::RealFs,
                        &path,
                        text.len() as u64,
                        0,
                    );
                    write_atomic(&path, &text)
                }));
                match wrote {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => crate::lost_state(
                        "session",
                        format!("edom-shell: cannot save the session to {path:?}: {error}"),
                        format!(
                            "The session is not being saved: cannot write {}: {error}",
                            path.display()
                        ),
                    ),
                    Err(_) => crate::lost_state(
                        "session",
                        format!("edom-shell: saving the session to {path:?} panicked"),
                        format!(
                            "The session is not being saved: writing {} panicked",
                            path.display()
                        ),
                    ),
                }
            }
        });
        Writer { sessions, thread }
    }
}

/// Decides when the session is saved, and saves it.
pub struct SessionSaver {
    options: SessionOptions,
    /// [`Editor::session_generation`] of the session last handed to the writer.
    saved: Option<u64>,
    /// When input last arrived.
    active: Option<Instant>,
    writer: Option<Writer>,
    /// How many times the session was handed to the writer.
    saves: u64,
}

impl SessionSaver {
    /// A saver for the session of `editor`, which has just been loaded from the file or,
    /// when there was none, is new.
    pub fn new(options: SessionOptions, editor: &Editor) -> SessionSaver {
        SessionSaver {
            // A session that was just restored is what the file holds.
            saved: (!editor.session_is_dirty()).then(|| editor.session_generation()),
            options,
            active: None,
            writer: None,
            saves: 0,
        }
    }

    pub fn options(&self) -> &SessionOptions {
        &self.options
    }

    /// How many times the session has been saved.
    pub fn saves(&self) -> u64 {
        self.saves
    }

    fn dirty(&self, editor: &Editor) -> bool {
        self.options.save
            && editor.session_saving_allowed()
            && self.saved != Some(editor.session_generation())
    }

    /// Input arrived at `now`: a key, a click, a message from the Lisp runtime.
    pub fn activity(&mut self, now: Instant) {
        self.active = Some(now);
    }

    /// When [`SessionSaver::tick`] has something to do, if it will: the session has
    /// changed, and this is the instant it will have been left alone for [`IDLE`].
    pub fn deadline(&self, editor: &Editor) -> Option<Instant> {
        self.dirty(editor)
            .then(|| self.active.map(|at| at + IDLE))
            .flatten()
    }

    /// It is `now`: save the session if it has changed and the editor has been idle.
    /// Returns whether it was saved. The file is written by another thread.
    pub fn tick(&mut self, editor: &Editor, now: Instant) -> bool {
        match self.deadline(editor) {
            Some(deadline) if now >= deadline => {
                self.save(editor);
                true
            }
            // A changed session that no input has touched yet (a first start): the clock
            // starts now.
            None if self.dirty(editor) && self.active.is_none() => {
                self.active = Some(now);
                false
            }
            _ => false,
        }
    }

    /// Hand the session as it is now to the writer.
    fn save(&mut self, editor: &Editor) {
        let session = editor.session();
        self.saved = Some(editor.session_generation());
        self.saves += 1;
        let path = &self.options.path;
        let writer = self
            .writer
            .get_or_insert_with(|| Writer::start(path.clone()));
        // See spec/shell/app#R81.
        // A writer that stopped (it panicked) is replaced, and the session handed to the
        // new one: it is never left silently unsaved.
        if let Err(std::sync::mpsc::SendError(session)) = writer.sessions.send(session) {
            crate::say!("edom-shell: the session writer had stopped; a new one is started");
            let writer = Writer::start(path.clone());
            if writer.sessions.send(session).is_err() {
                crate::lost_state(
                    "session-writer",
                    "edom-shell: the session writer has stopped; the session is not saved"
                        .to_owned(),
                    "The session is not being saved: its writer has stopped".to_owned(),
                );
            }
            if let Some(old) = self.writer.replace(writer) {
                let _ = old.thread.join();
            }
        }
    }

    /// The application is quitting: save the session whether or not it is marked as
    /// changed (points and scroll positions are not), and wait until the file is written.
    pub fn finish(mut self, editor: &Editor) {
        if self.options.save && editor.session_saving_allowed() {
            self.save(editor);
        } else if self.options.save {
            self.save_beside(editor);
        }
        if let Some(writer) = self.writer.take() {
            drop(writer.sessions);
            let _ = writer.thread.join();
        }
    }

    /// Quitting while saving over the file is not allowed: write the session beside it
    /// ([`unsaved_path`]), so that what this run had can still be brought back by hand.
    /// Taking the session may itself panic in an editor left half changed: then nothing
    /// is written.
    fn save_beside(&self, editor: &Editor) {
        let taken =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| editor.session().to_text()));
        let Ok(text) = taken else {
            crate::say!("edom-shell: the session could not be taken; nothing was saved");
            return;
        };
        let beside = unsaved_path(&self.options.path);
        match write_atomic(&beside, &text) {
            Ok(()) => {
                crate::say!(
                    "edom-shell: saving was paused ({}); this run's session is in {}",
                    editor
                        .saving_paused()
                        .or(editor.safe_mode())
                        .unwrap_or("safe mode"),
                    beside.display()
                );
                prune_unsaved(&self.options.path, &beside);
            }
            Err(error) => crate::say!("edom-shell: cannot write {}: {error}", beside.display()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use petra::KeyChord;

    /// A directory of its own under the system's temporary directory, removed when dropped.
    /// No test here touches the real session file: every path is inside one of these.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> TempDir {
            use std::sync::atomic::{AtomicU32, Ordering};
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "edom-shell-session-{}-{n}-{tag}",
                std::process::id()
            ));
            std::fs::create_dir(&path).expect("a fresh temporary directory");
            TempDir(path)
        }

        fn session(&self) -> PathBuf {
            self.0.join("Application Support").join("session.sexp")
        }
    }

    #[test]
    // spec: core/session#R16
    // spec: shell/app#R79
    fn the_session_file_is_the_owner_s_alone() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new("mode");
        let path = dir.session();
        write_atomic(&path, "(edom-session)").unwrap();
        // An existing file with looser bits is tightened when written again.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        write_atomic(&path, "(edom-session again)").unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    /// A link put where the old writer's fixed temporary file went is not followed, and
    /// nothing is left beside the file (spec/core/session.md D2, SEC-0065).
    #[test]
    // spec: core/session#R16
    // spec: shell/app#R79
    fn the_session_is_written_through_no_link_put_beside_it() {
        let dir = TempDir::new("link");
        let path = dir.session();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let elsewhere = dir.0.join("elsewhere");
        std::fs::write(&elsewhere, "untouched").unwrap();
        let fixed = path.with_file_name(format!("session.sexp.tmp-{}", std::process::id()));
        std::os::unix::fs::symlink(&elsewhere, &fixed).unwrap();
        write_atomic(&path, "(edom-session)").unwrap();
        assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), "untouched");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "(edom-session)");
        let left: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains(".tmp"))
            .collect();
        assert_eq!(
            left,
            vec![format!("session.sexp.tmp-{}", std::process::id())]
        );
    }

    // spec: core/session#R53
    #[test]
    fn a_missing_data_directory_is_made_the_owners_alone() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new("mode");
        let path = dir.session();
        write_atomic(&path, "(edom-session)").unwrap();
        let mode = std::fs::metadata(path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    // spec: core/session#R41
    #[test]
    fn two_quits_in_one_second_keep_both_unsaved_sessions() {
        let dir = TempDir::new("unsaved");
        let path = dir.session();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let first = unsaved_path(&path);
        std::fs::write(&first, "one").unwrap();
        let second = unsaved_path(&path);
        // The same second, or the next: never the first's name.
        assert_ne!(first, second);
        std::fs::write(&second, "two").unwrap();
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "one");
    }

    // spec: core/session#R62
    #[test]
    fn pruning_never_removes_the_session_this_quit_wrote() {
        let dir = TempDir::new("prune");
        let path = dir.session();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        // Three written while the clock was far ahead.
        for stamp in ["99999999990", "99999999991", "99999999992"] {
            std::fs::write(
                path.with_file_name(format!("{name}.unsaved-{stamp}")),
                "ahead",
            )
            .unwrap();
        }
        // This quit's, with the clock put right: the smallest stamp of all.
        let now = path.with_file_name(format!("{name}.unsaved-0"));
        std::fs::write(&now, "this quit's").unwrap();
        prune_unsaved(&path, &now);
        assert_eq!(std::fs::read_to_string(&now).unwrap(), "this quit's");
        let left = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".unsaved-"))
            .count();
        assert_eq!(left, UNSAVED_KEPT);
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn type_text(editor: &mut Editor, text: &str) {
        for c in text.chars() {
            editor.handle_key(KeyChord::char(c));
        }
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn the_default_path_is_under_application_support() {
        assert_eq!(
            path_under(Path::new("/Users/me")),
            Path::new("/Users/me/Library/Application Support/edom/session.sexp")
        );
    }

    // spec: core/session#R5, core/session#R16, shell/app#R50
    #[test]
    fn the_session_is_saved_when_idle_and_on_quit_and_restored_at_the_next_start() {
        let dir = TempDir::new("idle");
        let path = dir.session();
        let t0 = Instant::now();

        // A first start: nothing to load, and nothing is said.
        let mut editor = Editor::new();
        let (options, loaded) = load(&mut editor, &path);
        assert!(!loaded.restored && loaded.notes.is_empty());
        assert!(options.save);
        let mut saver = SessionSaver::new(options, &editor);
        // A new session has never been written, so it is due once the editor has been
        // left alone for a moment. The clock starts with the first look at it.
        assert_eq!(saver.deadline(&editor), None);
        assert!(!saver.tick(&editor, t0));
        assert_eq!(saver.deadline(&editor), Some(t0 + IDLE));

        // Typing: every key pushes the save back.
        type_text(&mut editor, "notes to self");
        saver.activity(t0 + ms(400));
        assert_eq!(saver.deadline(&editor), Some(t0 + ms(400) + IDLE));
        assert!(!saver.tick(&editor, t0 + IDLE));
        type_text(&mut editor, "!");
        saver.activity(t0 + ms(900));
        assert!(!saver.tick(&editor, t0 + ms(1899)));
        assert_eq!(saver.saves(), 0);
        assert!(!path.exists(), "nothing is written while typing");
        // Idle for long enough: saved, once.
        assert!(saver.tick(&editor, t0 + ms(1900)));
        assert_eq!(saver.saves(), 1);
        assert_eq!(saver.deadline(&editor), None);
        assert!(!saver.tick(&editor, t0 + ms(60_000)));
        assert_eq!(saver.saves(), 1);

        // Moving point alone does not make the session due.
        editor.handle_key(KeyChord::ctrl('a'));
        saver.activity(t0 + ms(61_000));
        assert_eq!(saver.deadline(&editor), None);
        // A second window does.
        editor.handle_key("C-x".parse().unwrap());
        editor.handle_key(KeyChord::char('3'));
        saver.activity(t0 + ms(62_000));
        assert_eq!(saver.deadline(&editor), Some(t0 + ms(63_000)));

        // Quitting saves whatever the clock says, with point where it is now, and waits
        // for the file.
        let expected = editor.session();
        saver.finish(&editor);
        let written = std::fs::read_to_string(&path).expect("the session file");
        assert_eq!(written, expected.to_text());
        let leftovers: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            // The backup of the first save over the file is meant (FILES-0017).
            .filter(|name| name != "session.sexp.bak.1")
            .collect();
        assert_eq!(leftovers, ["session.sexp"], "no temporary file is left");

        // The next start restores it.
        let mut editor = Editor::new();
        let (options, loaded) = load(&mut editor, &path);
        assert!(loaded.restored && loaded.notes.is_empty(), "{loaded:?}");
        assert_eq!(editor.session(), expected);
        assert_eq!(editor.text(), "notes to self!");
        assert_eq!(editor.window_count(), 2);
        // What was just restored is what the file holds: nothing is due.
        let mut saver = SessionSaver::new(options, &editor);
        saver.activity(t0);
        assert_eq!(saver.deadline(&editor), None);
        assert!(!saver.tick(&editor, t0 + ms(5000)));
        assert_eq!(saver.saves(), 0);
    }

    // spec: core/session#R11, core/session#R12, core/session#R13, core/session#R14
    // spec: core/session#R15
    // spec: shell/app#R80
    #[test]
    fn a_session_from_a_newer_version_is_never_written_over() {
        let dir = TempDir::new("newer");
        let path = dir.session();
        let newer = "(edom-session (version 9999) (from-the-future))";
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, newer).unwrap();

        let mut editor = Editor::new();
        let (options, loaded) = load(&mut editor, &path);
        assert!(loaded.newer_version && !loaded.restored);
        assert!(!options.save);
        assert!(editor.message().is_some(), "the echo area says why");
        let t0 = Instant::now();
        let mut saver = SessionSaver::new(options, &editor);
        type_text(&mut editor, "work in this run");
        saver.activity(t0);
        assert_eq!(saver.deadline(&editor), None);
        assert!(!saver.tick(&editor, t0 + ms(10_000)));
        saver.finish(&editor);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);
    }

    /// Safe mode does not restore its session, but it looks at the file before it may save
    /// over it: a newer version's is never written over, one that cannot be understood is
    /// moved aside first, and a good one is left for `session-restore`.
    // spec: shell/app#R100
    #[test]
    fn safe_mode_looks_at_the_session_file_before_it_may_save_over_it() {
        let dir = TempDir::new("safe");
        let path = dir.session();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let newer = "(edom-session (version 9999) (from-the-future))";
        std::fs::write(&path, newer).unwrap();
        let mut editor = Editor::new();
        assert!(!options_without_loading(&mut editor, &path).save);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);

        std::fs::write(&path, "(edom-session (version").unwrap();
        let mut editor = Editor::new();
        let options = options_without_loading(&mut editor, &path);
        assert!(options.save);
        assert!(
            !path.exists(),
            "the broken file was moved aside before any save"
        );

        let good = Editor::new().session().to_text();
        std::fs::write(&path, &good).unwrap();
        let mut editor = Editor::new();
        assert!(options_without_loading(&mut editor, &path).save);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), good);
        assert_eq!(editor.session_file(), Some(path.as_path()));
    }

    // spec: core/session#R16
    // spec: shell/app#R80
    #[test]
    fn saves_that_pile_up_are_written_once_and_the_last_one_wins() {
        let dir = TempDir::new("pile");
        let path = dir.session();
        let mut editor = Editor::new();
        let (options, _) = load(&mut editor, &path);
        let mut saver = SessionSaver::new(options, &editor);
        let t0 = Instant::now();
        for round in 0..20u64 {
            type_text(&mut editor, "x");
            saver.activity(t0 + ms(round * 2000));
            assert!(saver.tick(&editor, t0 + ms(round * 2000 + 1000)));
        }
        assert_eq!(saver.saves(), 20);
        let expected = editor.session().to_text();
        saver.finish(&editor);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
    }

    // spec: shell/app#R81
    #[test]
    fn a_writer_that_stopped_is_replaced_and_the_session_still_saved() {
        let dir = TempDir::new("dead-writer");
        let path = dir.session();
        let mut editor = Editor::new();
        let (options, _) = load(&mut editor, &path);
        let mut saver = SessionSaver::new(options, &editor);
        // A writer whose thread has gone, as one that panicked has.
        let (sessions, queue) = channel::<SavedSession>();
        drop(queue);
        saver.writer = Some(Writer {
            sessions,
            thread: std::thread::spawn(|| {}),
        });
        type_text(&mut editor, "kept");
        let t0 = Instant::now();
        saver.activity(t0);
        assert!(saver.tick(&editor, t0 + ms(2000)));
        let expected = editor.session().to_text();
        saver.finish(&editor);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
    }

    // spec: core/session#R11, core/session#R12, core/session#R13, core/session#R14
    // spec: core/session#R15
    // spec: shell/app#R80
    #[test]
    fn an_unreadable_session_is_moved_aside_and_not_saved_over() {
        let dir = TempDir::new("broken");
        let path = dir.session();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "(edom-session (version 1) (workspace").unwrap();
        let mut editor = Editor::new();
        let (options, loaded) = load(&mut editor, &path);
        assert!(!loaded.restored && options.save);
        let aside = loaded.moved_aside.clone().expect("moved aside");
        assert_eq!(
            std::fs::read_to_string(&aside).unwrap(),
            "(edom-session (version 1) (workspace"
        );
        assert!(
            editor.message().unwrap().contains("moved to"),
            "{:?}",
            editor.message()
        );
        // This run's session is saved under the name, and the broken one stays aside.
        let saver = SessionSaver::new(options, &editor);
        saver.finish(&editor);
        assert!(path.exists() && aside.exists());
    }

    // spec: core/session#R18
    // spec: shell/app#R80
    #[test]
    fn the_file_saved_over_is_backed_up() {
        let dir = TempDir::new("backup");
        let path = dir.session();
        let mut editor = Editor::new();
        let (options, _) = load(&mut editor, &path);
        let saver = SessionSaver::new(options, &editor);
        saver.finish(&editor);
        let first = std::fs::read_to_string(&path).unwrap();
        // The next run's first save keeps the last one's.
        let mut editor = Editor::new();
        let (options, _) = load(&mut editor, &path);
        type_text(&mut editor, "more");
        let saver = SessionSaver::new(options, &editor);
        saver.finish(&editor);
        let backup = petra::edom_core::fs::backup_path(&path, 1);
        assert_eq!(std::fs::read_to_string(backup).unwrap(), first);
        assert_ne!(std::fs::read_to_string(&path).unwrap(), first);
    }

    /// After a caught panic (injected here) the editor may be half changed: nothing is
    /// saved while idle, and the quit writes the session beside the file.
    // spec: core/session#R19, core/session#R21, core/session#R22, shell/app#R39
    #[test]
    fn after_a_caught_panic_the_session_is_not_saved_over() {
        let dir = TempDir::new("taint");
        let path = dir.session();
        let mut editor = Editor::new();
        type_text(&mut editor, "before");
        let (options, _) = load(&mut editor, &path);
        let mut saver = SessionSaver::new(options, &editor);
        let t0 = Instant::now();
        saver.activity(t0);
        assert!(saver.tick(&editor, t0 + IDLE));
        saver.finish(&editor);
        let good = std::fs::read_to_string(&path).unwrap();

        let mut editor = Editor::new();
        let (options, _) = load(&mut editor, &path);
        let mut saver = SessionSaver::new(options, &editor);
        let caught = crate::panics::catch(crate::panics::Site::Key, || {
            type_text(&mut editor, "half");
            panic!("injected");
        });
        assert!(caught.is_none());
        editor.pause_saving("an internal error was caught");
        saver.activity(t0);
        assert_eq!(saver.deadline(&editor), None);
        assert!(!saver.tick(&editor, t0 + ms(60_000)));
        saver.finish(&editor);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            good,
            "not saved over"
        );
        let beside: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter(|name| name.starts_with("session.sexp.unsaved-"))
            .collect();
        assert_eq!(beside.len(), 1, "{beside:?}");

        // Once the owner says to go on, saving goes on.
        let mut editor = Editor::new();
        let (options, _) = load(&mut editor, &path);
        let mut saver = SessionSaver::new(options, &editor);
        editor.pause_saving("again");
        type_text(&mut editor, "x");
        editor.handle_key("M-x".parse().unwrap());
        type_text(&mut editor, "resume-automatic-saving");
        editor.handle_key("RET".parse().unwrap());
        assert_eq!(editor.saving_paused(), None, "{:?}", editor.message());
        saver.activity(t0);
        assert!(saver.tick(&editor, t0 + IDLE));
    }

    /// Safe mode: the session is not read, and the file is left alone until the session
    /// is restored.
    // spec: core/session#R22, core/session#R24, shell/app#R31
    #[test]
    fn safe_mode_leaves_the_session_file_until_it_is_restored() {
        let dir = TempDir::new("safe");
        let path = dir.session();
        let mut editor = Editor::new();
        type_text(&mut editor, "kept");
        let (options, _) = load(&mut editor, &path);
        SessionSaver::new(options, &editor).finish(&editor);
        let good = std::fs::read_to_string(&path).unwrap();

        let mut editor = Editor::new();
        editor.set_safe_mode(Some("the last start did not finish".to_owned()));
        let options = options_without_loading(&mut editor, &path);
        let mut saver = SessionSaver::new(options, &editor);
        type_text(&mut editor, "safe");
        let t0 = Instant::now();
        saver.activity(t0);
        assert!(!saver.tick(&editor, t0 + ms(5000)));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), good);
        // session-restore brings it back, and saving goes on.
        editor.handle_key("M-x".parse().unwrap());
        type_text(&mut editor, "session-restore");
        editor.handle_key("RET".parse().unwrap());
        assert_eq!(editor.text(), "kept", "{:?}", editor.message());
        assert!(editor.session_saving_allowed());
        type_text(&mut editor, "!");
        saver.activity(t0 + ms(6000));
        assert!(saver.tick(&editor, t0 + ms(7000)));
    }

    /// What a save costs, in its parts. Run with
    /// `cargo test -p edom-shell --lib -- --ignored --nocapture what_a_save_costs`.
    #[test]
    #[ignore = "timing, not a correctness check"]
    fn what_a_save_costs() {
        let dir = TempDir::new("cost");
        let path = dir.session();
        let median = |mut times: Vec<Duration>| {
            times.sort();
            (times[times.len() / 2], times[times.len() - 1])
        };
        for (name, workspaces, text) in [
            ("one workspace, empty scratch", 1, 0),
            ("five workspaces, 2 KB of scratch each", 5, 2_000),
            ("five workspaces, 200 KB of scratch each", 5, 200_000),
        ] {
            let mut editor = Editor::new();
            for index in 0..workspaces {
                if index > 0 {
                    editor.handle_key("s-L".parse().unwrap());
                }
                let buffer = editor.current_buffer();
                let op = petra::edom_protocol::Op::Insert {
                    pos: 0,
                    text: "some words on a line\n".repeat(text / 21),
                };
                editor
                    .apply_ops(buffer, &[op], petra::edom_core::TxnSource::Native, None)
                    .unwrap();
                editor.handle_key("C-x".parse().unwrap());
                editor.handle_key(KeyChord::char('3'));
            }
            let (mut take, mut write, mut whole) = (Vec::new(), Vec::new(), Vec::new());
            let mut print = Vec::new();
            let mut bytes = 0;
            for _ in 0..30 {
                let start = Instant::now();
                let session = editor.session();
                take.push(start.elapsed());
                let start = Instant::now();
                let text = session.to_text();
                print.push(start.elapsed());
                bytes = text.len();
                let start = Instant::now();
                write_atomic(&path, &text).unwrap();
                write.push(start.elapsed());
                let start = Instant::now();
                editor.save_session(&path).unwrap();
                whole.push(start.elapsed());
            }
            let ((take, take_max), (write, write_max), (whole, whole_max)) =
                (median(take), median(write), median(whole));
            let (print, print_max) = median(print);
            crate::say!(
                "{name} ({bytes} bytes): on the editor's thread, taking the session {take:?} \
                 (max {take_max:?}); on the writer thread, as text {print:?} (max \
                 {print_max:?}), write and flush {write:?} (max {write_max:?}); \
                 Editor::save_session, all on one thread, {whole:?} (max {whole_max:?})"
            );
        }
    }
}
