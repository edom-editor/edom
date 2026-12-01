//! Keeping the owner's state through crashes and bugs (FILES-0017, FILES-0018, SHELL-0002,
//! SHELL-0003): a session that fails to load is not saved over, one whose buffers cannot
//! all be restored keeps them, saving pauses after an internal error, the quit warns about
//! text a session cannot keep, and buffers with unsaved changes are auto-saved and
//! recovered.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_core::fs::{backup_path, DirEntry, FileSystem, Metadata};
use edom_core::{
    auto_save_name, Editor, FsError, KeyChord, KeySeq, MemFs, Op, TxnSource, SESSION_TEXT_LIMIT,
};

const SESSION: &str = "/home/me/Library/Application Support/edom/session.sexp";
const DATA: &str = "/home/me/Library/Application Support/edom";

fn type_str(ed: &mut Editor, text: &str) {
    for c in text.chars() {
        ed.handle_key(KeyChord::char(c));
    }
}

fn keys(ed: &mut Editor, seq: &str) {
    let seq: KeySeq = seq.parse().unwrap();
    for chord in seq.chords() {
        ed.handle_key(*chord);
    }
}

fn run(ed: &mut Editor, command: &str) {
    keys(ed, "M-x");
    type_str(ed, command);
    keys(ed, "RET");
}

fn files() -> Arc<MemFs> {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me/proj");
    fs.add_file("/home/me/proj/notes.txt", "alpha\n");
    fs.add_file("/home/me/proj/main.rs", "fn main() {}\n");
    fs.add_dir("/Volumes");
    fs
}

fn editor(fs: Arc<dyn FileSystem>) -> Editor {
    let mut ed = Editor::new();
    ed.set_file_system(fs);
    ed
}

/// A file system that panics reading one file: a bug in restoring it, injected.
struct PanicsOn {
    inner: Arc<MemFs>,
    path: PathBuf,
}

impl FileSystem for PanicsOn {
    fn metadata(&self, path: &Path) -> Result<Metadata, FsError> {
        self.inner.metadata(path)
    }
    fn read(&self, path: &Path, max_len: u64) -> Result<Vec<u8>, FsError> {
        assert!(
            path != self.path,
            "injected: a bug reading {}",
            path.display()
        );
        self.inner.read(path, max_len)
    }
    fn read_dir(&self, path: &Path, max_entries: usize) -> Result<Vec<DirEntry>, FsError> {
        self.inner.read_dir(path, max_entries)
    }
    fn canonicalize(&self, path: &Path) -> Result<PathBuf, FsError> {
        self.inner.canonicalize(path)
    }
    fn create_new(&self, path: &Path, bytes: &[u8], mode: Option<u32>) -> Result<(), FsError> {
        self.inner.create_new(path, bytes, mode)
    }
    fn rename(&self, from: &Path, to: &Path) -> Result<(), FsError> {
        self.inner.rename(from, to)
    }
    fn remove_file(&self, path: &Path) -> Result<(), FsError> {
        self.inner.remove_file(path)
    }
    fn sync_dir(&self, path: &Path) -> Result<(), FsError> {
        self.inner.sync_dir(path)
    }
    fn home_dir(&self) -> Option<PathBuf> {
        self.inner.home_dir()
    }
    fn current_dir(&self) -> Option<PathBuf> {
        self.inner.current_dir()
    }
    fn create_dir_all(&self, path: &Path) -> Result<(), FsError> {
        self.inner.create_dir_all(path)
    }
    fn now_ns(&self) -> i64 {
        self.inner.now_ns()
    }
}

fn saved_names(ed: &Editor) -> Vec<String> {
    ed.session()
        .workspaces
        .iter()
        .flat_map(|w| w.buffers.iter().map(|b| b.name.clone()))
        .collect()
}

// spec: core/session#R8
#[test]
fn a_buffer_whose_restore_panics_is_skipped_said_and_kept_in_the_session() {
    let fs = files();
    let mut ed = editor(fs.clone());
    ed.open_file("notes.txt").unwrap();
    ed.open_file("main.rs").unwrap();
    ed.save_session(SESSION).unwrap();

    let mut back = editor(Arc::new(PanicsOn {
        inner: fs.clone(),
        path: PathBuf::from("/home/me/proj/notes.txt"),
    }));
    let load = back.load_session(SESSION);
    assert!(load.restored);
    assert!(
        load.notes.iter().any(
            |n| n.starts_with("notes.txt was not restored: an internal error")
                && n.ends_with("it stays in the session")
        ),
        "{:?}",
        load.notes
    );
    // main.rs came back; notes.txt did not, and the next save still has it.
    assert!(back.find_file_buffer("/home/me/proj/main.rs").is_some());
    assert_eq!(back.find_file_buffer("/home/me/proj/notes.txt"), None);
    assert_eq!(back.session_kept_count(), 1);
    assert!(saved_names(&back).contains(&"notes.txt".to_owned()));
    back.check_window_invariants().unwrap();
}

// spec: core/session#R8
#[test]
fn a_file_on_a_volume_not_mounted_stays_in_the_session_and_a_deleted_one_goes() {
    let fs = files();
    fs.add_file("/Volumes/Work/plan.txt", "plan\n");
    let mut ed = editor(fs.clone());
    ed.open_file("/Volumes/Work/plan.txt").unwrap();
    ed.open_file("notes.txt").unwrap();
    ed.save_session(SESSION).unwrap();
    // The volume is gone, and notes.txt was deleted from a directory that is still there.
    fs.remove("/Volumes/Work/plan.txt");
    fs.remove("/Volumes/Work");
    fs.remove("/home/me/proj/notes.txt");

    let mut back = editor(fs.clone());
    let load = back.load_session(SESSION);
    assert!(load.restored);
    assert!(load
        .notes
        .iter()
        .any(|n| n.starts_with("plan.txt was not restored") && n.contains("stays")));
    assert!(load
        .notes
        .iter()
        .any(|n| n.starts_with("notes.txt was not restored") && !n.contains("stays")));
    let names = saved_names(&back);
    assert!(names.contains(&"plan.txt".to_owned()), "{names:?}");
    assert!(!names.contains(&"notes.txt".to_owned()), "{names:?}");
    // session-forget-unrestored lets it go.
    run(&mut back, "session-forget-unrestored");
    assert_eq!(back.session_kept_count(), 0);
    assert!(!saved_names(&back).contains(&"plan.txt".to_owned()));
}

// spec: core/session#R11, core/session#R12, core/session#R13, core/session#R14, core/session#R15
#[test]
fn a_session_that_cannot_be_understood_is_moved_aside() {
    let fs = files();
    fs.add_file(SESSION, "(edom-session (version 1) (workspace (buffers");
    let mut ed = editor(fs.clone());
    let load = ed.load_session(SESSION);
    assert!(!load.restored && !load.keep_file);
    let aside = load.moved_aside.expect("moved aside");
    assert_eq!(
        fs.file(&aside).unwrap(),
        b"(edom-session (version 1) (workspace (buffers"
    );
    assert!(fs.file(SESSION).is_none());
    // One that cannot be read at all is left where it is, and not to be saved over.
    let load = ed.load_session("/home/me/proj");
    assert!(load.keep_file && load.moved_aside.is_none());
    assert!(fs.metadata(Path::new("/home/me/proj")).is_ok());
}

// spec: core/session#R18
#[test]
fn the_session_bookmarks_and_grants_are_kept_as_backups() {
    let fs = files();
    let mut ed = editor(fs.clone());
    ed.save_session(SESSION).unwrap();
    let first = fs.file(SESSION).unwrap();
    type_str(&mut ed, "more text");
    let files = ed.broker().files().clone();
    files
        .write_private_kept(Path::new(SESSION), ed.session().to_text().as_bytes())
        .unwrap();
    assert_eq!(fs.file(backup_path(Path::new(SESSION), 1)).unwrap(), first);
}

#[test]
// spec: core/session#R17, core/session#R31
fn the_cores_own_session_save_keeps_backups_too() {
    let fs = files();
    let mut ed = editor(fs.clone());
    ed.save_session(SESSION).unwrap();
    let first = fs.file(SESSION).unwrap();
    type_str(&mut ed, "more text");
    ed.save_session(SESSION).unwrap();
    assert_eq!(fs.file(backup_path(Path::new(SESSION), 1)).unwrap(), first);
    assert_ne!(fs.file(SESSION).unwrap(), first);
}

// spec: core/session#R19, core/session#R21, core/session#R22, engine/faces-themes#R55
// spec: shell/app#R31, shell/app#R37
#[test]
fn saving_is_paused_until_the_owner_says_to_go_on() {
    let fs = files();
    let mut ed = editor(fs.clone());
    assert!(ed.session_saving_allowed());
    ed.pause_saving("an internal error in a key was caught");
    assert!(!ed.session_saving_allowed());
    assert_eq!(
        ed.saving_paused(),
        Some("an internal error in a key was caught")
    );
    let buffer = ed.current_buffer();
    assert!(ed
        .mode_line_segments(buffer)
        .iter()
        .any(|s| s.text.text == "saving paused"));
    run(&mut ed, "resume-automatic-saving");
    assert!(ed.session_saving_allowed(), "{:?}", ed.message());

    // Safe mode: not saved until the session is back.
    ed.set_safe_mode(Some("--safe was given".to_owned()));
    assert!(!ed.session_saving_allowed());
    assert!(ed
        .mode_line_segments(buffer)
        .iter()
        .any(|s| s.text.text == "safe mode"));
}

// spec: core/session#R19, core/session#R21, core/session#R22, core/transactions#R35, shell/app#R39
#[test]
fn undo_histories_are_not_written_while_saving_is_paused() {
    let fs = files();
    let mut ed = editor(fs.clone());
    ed.set_undo_history_dir(Some(PathBuf::from("/home/me/undo")));
    let notes = ed.open_file("notes.txt").unwrap();
    ed.pause_saving("injected");
    ed.apply_ops(
        notes,
        &[Op::Insert {
            pos: 0,
            text: "x".to_owned(),
        }],
        TxnSource::Native,
        None,
    )
    .unwrap();
    ed.save_buffer(notes).unwrap();
    let history = ed
        .undo_history_file(Path::new("/home/me/proj/notes.txt"))
        .unwrap();
    assert!(fs.file(&history).is_none());
    ed.resume_saving();
    ed.apply_ops(
        notes,
        &[Op::Insert {
            pos: 0,
            text: "y".to_owned(),
        }],
        TxnSource::Native,
        None,
    )
    .unwrap();
    ed.save_buffer(notes).unwrap();
    assert!(fs.file(&history).is_some());
}

// spec: core/files#R28, shell/app#R46
#[test]
fn the_quit_says_when_text_without_a_file_is_too_large_to_keep() {
    let fs = files();
    let mut ed = editor(fs);
    let buffer = ed.current_buffer();
    ed.apply_ops(
        buffer,
        &[Op::Insert {
            pos: 0,
            text: "x".repeat(SESSION_TEXT_LIMIT + 1),
        }],
        TxnSource::Native,
        None,
    )
    .unwrap();
    assert_eq!(ed.session_texts_too_large(), vec!["*scratch*".to_owned()]);
    ed.run_command("save-buffers-kill-terminal", None);
    let prompt = ed
        .minibuffer()
        .map(|m| m.prompt().to_owned())
        .unwrap_or_default();
    assert!(
        prompt.contains("*scratch* is over 256 KiB and comes back empty; quit anyway?"),
        "{prompt:?}"
    );
    assert!(!ed.take_requests().quit);
}

// spec: core/files#R22, shell/app#R48
#[test]
fn save_buffers_restart_edom_saves_every_buffer_and_restarts() {
    let fs = files();
    let mut ed = editor(fs.clone());
    for name in ["notes.txt", "main.rs"] {
        let id = ed.open_file(name).unwrap();
        ed.apply_ops(
            id,
            &[Op::Insert {
                pos: 0,
                text: "// ".to_owned(),
            }],
            TxnSource::Native,
            None,
        )
        .unwrap();
    }
    ed.run_command("save-buffers-restart-edom", None);
    let requests = ed.take_requests();
    assert!(requests.quit && requests.restart);
    assert_eq!(fs.file("/home/me/proj/notes.txt").unwrap(), b"// alpha\n");
    assert_eq!(
        fs.file("/home/me/proj/main.rs").unwrap(),
        b"// fn main() {}\n"
    );
}

/// A secret file (`.env`, `.envrc`, a key) is never auto-saved, as its undo history is
/// never kept: its text is kept nowhere but in its own file (SEC-0115).
// spec: core/files#R44, core/files#R46, core/files#R47, core/files#R48
#[test]
// spec: core/files#R45
fn a_secret_file_is_not_auto_saved() {
    let fs = files();
    fs.add_file("/home/me/proj/.env", "TOKEN=1\n");
    fs.add_file("/home/me/proj/.envrc", "export TOKEN=1\n");
    fs.add_file("/home/me/proj/server.key", "KEY\n");
    let mut ed = editor(fs.clone());
    ed.set_user_data_dir(Some(PathBuf::from(DATA)));
    for name in [".env", ".envrc", "server.key"] {
        let id = ed.open_file(name).unwrap();
        ed.apply_ops(
            id,
            &[Op::Insert {
                pos: 0,
                text: "x".to_owned(),
            }],
            TxnSource::Native,
            None,
        )
        .unwrap();
        assert!(ed.undo_history_denied(&PathBuf::from("/home/me/proj").join(name)));
    }
    assert_eq!(ed.do_auto_save(), 0, "nothing handed to the writer");
    // An ordinary file still is.
    let notes = ed.open_file("notes.txt").unwrap();
    ed.apply_ops(
        notes,
        &[Op::Insert {
            pos: 0,
            text: "x".to_owned(),
        }],
        TxnSource::Native,
        None,
    )
    .unwrap();
    assert_eq!(ed.do_auto_save(), 1);
}

// spec: core/files#R44, core/files#R45, core/files#R46, core/files#R47, core/files#R48
#[test]
fn modified_file_buffers_are_auto_saved_removed_on_save_and_recovered() {
    let fs = files();
    let mut ed = editor(fs.clone());
    ed.set_user_data_dir(Some(PathBuf::from(DATA)));
    let notes = ed.open_file("notes.txt").unwrap();
    let saved = auto_save_name(
        &Path::new(DATA).join("auto-save"),
        Path::new("/home/me/proj/notes.txt"),
    );
    // Nothing due without input.
    let t0 = Instant::now();
    assert_eq!(ed.auto_save_deadline(), None);
    ed.apply_ops(
        notes,
        &[Op::Insert {
            pos: 0,
            text: "unsaved ".to_owned(),
        }],
        TxnSource::Native,
        None,
    )
    .unwrap();
    ed.auto_save_note_input(t0);
    assert_eq!(ed.auto_save_deadline(), Some(t0 + Duration::from_secs(30)));
    assert_eq!(ed.auto_save_tick(t0 + Duration::from_secs(29)), 0);
    assert_eq!(ed.auto_save_tick(t0 + Duration::from_secs(30)), 1);
    // The writer is a thread of its own.
    let wait = |what: &dyn Fn() -> bool| {
        for _ in 0..200 {
            if what() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    };
    assert!(wait(
        &|| fs.file(&saved).as_deref() == Some(b"unsaved alpha\n".as_slice())
    ));
    assert_eq!(fs.mode(&saved), Some(0o600));
    // Unchanged since: not again.
    ed.auto_save_note_input(t0);
    assert_eq!(ed.auto_save_tick(t0 + Duration::from_secs(60)), 0);

    // A crash: the next start finds it newer than the file, and recovers it.
    fs.advance(Duration::from_secs(1));
    let mut next = editor(fs.clone());
    next.set_user_data_dir(Some(PathBuf::from(DATA)));
    let found = next.auto_save_check();
    assert_eq!(found, vec![PathBuf::from("/home/me/proj/notes.txt")]);
    assert!(next.message().unwrap().contains("recover-session"));
    let back = next
        .recover_file(Path::new("/home/me/proj/notes.txt"))
        .unwrap();
    assert_eq!(next.buffer(back).unwrap().text(), "unsaved alpha\n");
    assert!(next.buffer(back).unwrap().is_modified());
    // Undo takes it back to the file's text.
    keys(&mut next, "C-/");
    assert_eq!(next.buffer(back).unwrap().text(), "alpha\n");
    keys(&mut next, "C-?");

    // Saving removes the auto-save file.
    next.save_buffer(back).unwrap();
    assert!(wait(&|| fs.file(&saved).is_none()));
    assert!(next.auto_save_check().is_empty());

    // Off with auto-save-default nil.
    let mut off = editor(fs.clone());
    off.set_user_data_dir(Some(PathBuf::from(DATA)));
    off.set_setting("auto-save-default", edom_core::Value::Bool(false))
        .unwrap();
    let id = off.open_file("main.rs").unwrap();
    off.apply_ops(
        id,
        &[Op::Insert {
            pos: 0,
            text: "x".to_owned(),
        }],
        TxnSource::Native,
        None,
    )
    .unwrap();
    off.auto_save_note_input(t0);
    assert_eq!(off.auto_save_deadline(), None);
}

#[test]
// spec: core/files#R44, core/files#R51
fn the_auto_save_timeout_takes_decimals_and_the_interval_whole_keys() {
    use edom_core::{Value, AUTO_SAVE_INTERVAL, AUTO_SAVE_TIMEOUT};
    let fs = files();
    let mut ed = editor(fs);
    ed.set_user_data_dir(Some(PathBuf::from(DATA)));
    let t0 = Instant::now();
    ed.set_setting(AUTO_SAVE_TIMEOUT, Value::Str("0.5".into()))
        .unwrap();
    ed.auto_save_note_input(t0);
    assert_eq!(
        ed.auto_save_deadline(),
        Some(t0 + Duration::from_millis(500))
    );
    // 0 turns the idle auto-save off; a count of keys still makes one due.
    ed.set_setting(AUTO_SAVE_TIMEOUT, Value::Int(0)).unwrap();
    assert_eq!(ed.auto_save_deadline(), None);
    // The interval counts keys: a decimal is refused, not read as the default.
    assert!(ed
        .set_setting(AUTO_SAVE_INTERVAL, Value::Str("2.5".into()))
        .is_err());
    ed.set_setting(AUTO_SAVE_INTERVAL, Value::Int(2)).unwrap();
    assert_eq!(ed.auto_save_deadline(), None);
    ed.auto_save_note_input(t0);
    assert_eq!(ed.auto_save_deadline(), Some(t0));
}

/// Wait for the auto-save writer's thread, up to two seconds.
fn wait_for(what: &dyn Fn() -> bool) -> bool {
    for _ in 0..200 {
        if what() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

/// `ed` with `path` visited and changed, auto-saved now.
fn auto_saved(ed: &mut Editor, path: &str) -> u64 {
    let id = ed.open_file(path).unwrap();
    ed.apply_ops(
        id,
        &[Op::Insert {
            pos: 0,
            text: "unsaved ".to_owned(),
        }],
        TxnSource::Native,
        None,
    )
    .unwrap();
    assert_eq!(ed.do_auto_save(), 1);
    id
}

// spec: core/files#R57
#[test]
fn a_path_too_long_for_a_name_is_auto_saved_under_its_hash_and_recovered() {
    let fs = files();
    let long = format!("/home/me/proj/{}/notes.txt", "d".repeat(300));
    fs.add_dir(&long[..long.len() - "/notes.txt".len()]);
    fs.add_file(&long, "alpha\n");
    let mut ed = editor(fs.clone());
    ed.set_user_data_dir(Some(PathBuf::from(DATA)));
    auto_saved(&mut ed, &long);
    let saved = auto_save_name(&Path::new(DATA).join("auto-save"), Path::new(&long));
    let name = saved.file_name().unwrap().to_str().unwrap().to_owned();
    assert_eq!(name.len(), 18, "{name}");
    assert!(wait_for(&|| fs.file(&saved).is_some()));
    let bytes = fs.file(&saved).unwrap();
    let text = String::from_utf8(bytes).unwrap();
    assert!(text.ends_with("\nunsaved alpha\n"), "{text:?}");
    // The next start finds it by its first line and recovers the text without it.
    fs.advance(Duration::from_secs(1));
    let mut next = editor(fs.clone());
    next.set_user_data_dir(Some(PathBuf::from(DATA)));
    assert_eq!(next.auto_save_check(), vec![PathBuf::from(&long)]);
    let back = next.recover_file(Path::new(&long)).unwrap();
    assert_eq!(next.buffer(back).unwrap().text(), "unsaved alpha\n");
}

// spec: core/files#R58
#[test]
fn two_paths_never_share_an_auto_save_file() {
    let dir = Path::new("/d");
    let names: Vec<PathBuf> = ["/a!/b", "/a/!b", "/a%21/b", "/a/b", "/a!!b", "/a\n/b"]
        .iter()
        .map(|p| auto_save_name(dir, Path::new(p)))
        .collect();
    for (i, a) in names.iter().enumerate() {
        for b in &names[i + 1..] {
            assert_ne!(a, b);
        }
    }
    // Each reads back as its path.
    for path in ["/a!/b", "/a/!b", "/a%21/b", "/x y/é.txt"] {
        let name = auto_save_name(dir, Path::new(path));
        let name = name.file_name().unwrap().to_str().unwrap();
        assert_eq!(
            edom_core::auto_saved_file(name),
            Some(PathBuf::from(path)),
            "{name}"
        );
    }
}

// spec: core/files#R59
#[test]
fn a_failed_auto_save_is_said_once_and_tried_again() {
    let fs = files();
    let mut ed = editor(fs.clone());
    ed.set_user_data_dir(Some(PathBuf::from(DATA)));
    fs.fail(
        edom_core::fs::MemOp::CreateNew,
        edom_core::FsErrorKind::PermissionDenied,
    );
    let id = auto_saved(&mut ed, "notes.txt");
    let mut said = false;
    for _ in 0..200 {
        ed.auto_save_poll();
        if ed
            .message()
            .is_some_and(|m| m.starts_with("Auto-saving notes.txt...error:"))
        {
            said = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(said, "{:?}", ed.message());
    // Tried again by the next auto-save; said no more for the same failure.
    ed.set_message("other");
    assert_eq!(ed.do_auto_save(), 1);
    std::thread::sleep(Duration::from_millis(100));
    ed.auto_save_poll();
    assert_eq!(ed.message(), Some("other"));
    // Once it can be written, it is.
    fs.clear_failures();
    assert_eq!(ed.do_auto_save(), 1);
    let saved = auto_save_name(
        &Path::new(DATA).join("auto-save"),
        Path::new("/home/me/proj/notes.txt"),
    );
    assert!(wait_for(&|| fs.file(&saved).is_some()));
    let _ = id;
}

/// A moved file's auto-save under its old path goes and the next one is under the new;
/// a deleted file's auto-save goes with it.
// spec: core/files#R77
#[test]
fn a_moved_or_deleted_files_auto_save_goes_with_it() {
    let fs = files();
    fs.add_dir("/home/me/proj/docs");
    let mut ed = editor(fs.clone());
    ed.set_user_data_dir(Some(PathBuf::from(DATA)));
    let id = auto_saved(&mut ed, "notes.txt");
    let dir = Path::new(DATA).join("auto-save");
    let old = auto_save_name(&dir, Path::new("/home/me/proj/notes.txt"));
    assert!(wait_for(&|| fs.file(&old).is_some()));
    ed.switch_to_buffer(id).unwrap();
    ed.run_command_with_args(
        "move-this-file",
        None,
        vec![edom_core::Value::Str("docs".to_owned())],
    );
    assert!(wait_for(&|| fs.file(&old).is_none()), "{:?}", ed.message());
    ed.apply_ops(
        id,
        &[Op::Insert {
            pos: 0,
            text: "more ".to_owned(),
        }],
        TxnSource::Native,
        None,
    )
    .unwrap();
    assert_eq!(ed.do_auto_save(), 1);
    let new = auto_save_name(&dir, Path::new("/home/me/proj/docs/notes.txt"));
    assert!(wait_for(&|| fs.file(&new).is_some()));
    ed.run_command_with_args("delete-this-file", None, vec![]);
    type_str(&mut ed, "yes");
    keys(&mut ed, "RET");
    assert!(ed.buffer(id).is_none(), "{:?}", ed.message());
    assert!(wait_for(&|| fs.file(&new).is_none()));
}

/// Recovering into a buffer with unsaved changes asks first, and no keeps them.
// spec: core/files#R78
#[test]
fn recovering_over_unsaved_changes_asks_first() {
    let fs = files();
    let mut ed = editor(fs.clone());
    ed.set_user_data_dir(Some(PathBuf::from(DATA)));
    let id = auto_saved(&mut ed, "notes.txt");
    let saved = auto_save_name(
        &Path::new(DATA).join("auto-save"),
        Path::new("/home/me/proj/notes.txt"),
    );
    assert!(wait_for(&|| fs.file(&saved).is_some()));
    ed.apply_ops(
        id,
        &[Op::Insert {
            pos: 0,
            text: "newer ".to_owned(),
        }],
        TxnSource::Native,
        None,
    )
    .unwrap();
    ed.run_command_with_args(
        "recover-file",
        None,
        vec![edom_core::Value::Str("/home/me/proj/notes.txt".to_owned())],
    );
    assert_eq!(
        ed.minibuffer().expect("a question").prompt(),
        "notes.txt has unsaved changes; replace them with the auto-save data? (yes or no) "
    );
    keys(&mut ed, "C-g");
    assert_eq!(ed.buffer(id).unwrap().text(), "newer unsaved alpha\n");
}

/// A quit macOS asks for (a log out) auto-saves first and then asks; a no leaves edom
/// running. A signal's quit auto-saves and asks nothing (spec/shell/app.md#R106, R107).
// spec: shell/app#R106, shell/app#R107
#[test]
fn a_quit_from_outside_auto_saves_before_it_asks_or_goes() {
    let fs = files();
    let mut ed = editor(fs.clone());
    ed.set_user_data_dir(Some(PathBuf::from(DATA)));
    let notes = ed.open_file("notes.txt").unwrap();
    ed.apply_ops(
        notes,
        &[Op::Insert {
            pos: 0,
            text: "typed ".to_owned(),
        }],
        TxnSource::Native,
        None,
    )
    .unwrap();
    let saved = auto_save_name(
        &Path::new(DATA).join("auto-save"),
        Path::new("/home/me/proj/notes.txt"),
    );
    // A prompt the owner had open gives way to the question.
    keys(&mut ed, "C-x C-f");
    assert!(ed.minibuffer().is_some());
    assert_eq!(ed.begin_system_quit(true), edom_core::SystemQuit::Asking);
    let prompt = ed.minibuffer().expect("the question").prompt().to_owned();
    assert!(prompt.contains("unsaved changes; quit anyway?"), "{prompt}");
    // Auto-saved before the answer: a log out that times the question out loses nothing.
    assert!(ed.auto_save_finish(Duration::from_secs(10)));
    assert_eq!(
        fs.file(&saved).as_deref(),
        Some(b"typed alpha\n".as_slice())
    );
    type_str(&mut ed, "no");
    keys(&mut ed, "RET");
    assert!(ed.minibuffer().is_none());
    assert!(!ed.quit_requested());

    // A signal: no question, the quit at once, auto-saved first.
    ed.apply_ops(
        notes,
        &[Op::Insert {
            pos: 0,
            text: "more ".to_owned(),
        }],
        TxnSource::Native,
        None,
    )
    .unwrap();
    assert_eq!(ed.begin_system_quit(false), edom_core::SystemQuit::Now);
    assert!(ed.minibuffer().is_none());
    assert!(ed.take_requests().quit);
    assert!(ed.auto_save_finish(Duration::from_secs(10)));
    assert_eq!(
        fs.file(&saved).as_deref(),
        Some(b"more typed alpha\n".as_slice())
    );

    // Nothing unsaved: macOS's quit goes without a question.
    let mut clean = editor(fs.clone());
    clean.set_user_data_dir(Some(PathBuf::from(DATA)));
    clean.open_file("main.rs").unwrap();
    assert_eq!(clean.begin_system_quit(true), edom_core::SystemQuit::Now);
    assert!(clean.quit_requested());
}

/// A file stamped later than the clock (a clock that was ahead and was put right) is not
/// taken as newer than its auto-save data: the data is offered.
// spec: core/files#R90
#[test]
fn recovery_offers_auto_save_data_of_a_file_stamped_in_the_future() {
    let fs = files();
    let mut ed = editor(fs.clone());
    ed.set_user_data_dir(Some(PathBuf::from(DATA)));
    let notes = ed.open_file("notes.txt").unwrap();
    ed.apply_ops(
        notes,
        &[Op::Insert {
            pos: 0,
            text: "typed ".to_owned(),
        }],
        TxnSource::Native,
        None,
    )
    .unwrap();
    assert_eq!(ed.do_auto_save(), 1);
    assert!(ed.auto_save_finish(Duration::from_secs(10)));
    // The file says it was changed a day from now.
    let day = 86_400 * 1_000_000_000i64;
    assert!(fs.set_modified_ns("/home/me/proj/notes.txt", fs.now_ns() + day));
    let mut next = editor(fs.clone());
    next.set_user_data_dir(Some(PathBuf::from(DATA)));
    assert_eq!(
        next.auto_save_check(),
        vec![PathBuf::from("/home/me/proj/notes.txt")]
    );
}

/// A file system whose calls below `/Volumes/stuck` take two seconds once `stuck` is set:
/// a network volume that stopped answering.
struct StuckVolume {
    inner: Arc<MemFs>,
    stuck: Arc<std::sync::atomic::AtomicBool>,
}

impl StuckVolume {
    fn hold(&self, path: &Path) {
        if path.starts_with("/Volumes/stuck")
            && self.stuck.load(std::sync::atomic::Ordering::SeqCst)
        {
            std::thread::sleep(Duration::from_secs(2));
        }
    }
}

impl FileSystem for StuckVolume {
    fn metadata(&self, path: &Path) -> Result<Metadata, FsError> {
        self.hold(path);
        self.inner.metadata(path)
    }
    fn read(&self, path: &Path, max_len: u64) -> Result<Vec<u8>, FsError> {
        self.hold(path);
        self.inner.read(path, max_len)
    }
    fn read_dir(&self, path: &Path, max_entries: usize) -> Result<Vec<DirEntry>, FsError> {
        self.hold(path);
        self.inner.read_dir(path, max_entries)
    }
    fn canonicalize(&self, path: &Path) -> Result<PathBuf, FsError> {
        self.hold(path);
        self.inner.canonicalize(path)
    }
    fn create_new(&self, path: &Path, bytes: &[u8], mode: Option<u32>) -> Result<(), FsError> {
        self.inner.create_new(path, bytes, mode)
    }
    fn rename(&self, from: &Path, to: &Path) -> Result<(), FsError> {
        self.inner.rename(from, to)
    }
    fn remove_file(&self, path: &Path) -> Result<(), FsError> {
        self.inner.remove_file(path)
    }
    fn sync_dir(&self, path: &Path) -> Result<(), FsError> {
        self.inner.sync_dir(path)
    }
    fn home_dir(&self) -> Option<PathBuf> {
        self.inner.home_dir()
    }
    fn current_dir(&self) -> Option<PathBuf> {
        self.inner.current_dir()
    }
    fn create_dir_all(&self, path: &Path) -> Result<(), FsError> {
        self.inner.create_dir_all(path)
    }
    fn now_ns(&self) -> i64 {
        self.inner.now_ns()
    }
}

/// An auto-save of a buffer whose file is on a volume that stopped answering does not
/// touch that volume on the editor's thread (spec/core/files.md#R94).
// spec: core/files#R94
#[test]
fn an_auto_save_does_not_wait_for_a_stuck_volume() {
    let fs = files();
    fs.add_dir("/Volumes/stuck");
    fs.add_file("/Volumes/stuck/notes.txt", "alpha\n");
    let stuck = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut ed = editor(Arc::new(StuckVolume {
        inner: fs.clone(),
        stuck: stuck.clone(),
    }));
    ed.set_user_data_dir(Some(PathBuf::from(DATA)));
    let id = ed.open_file("/Volumes/stuck/notes.txt").unwrap();
    ed.apply_ops(
        id,
        &[Op::Insert {
            pos: 0,
            text: "unsaved ".to_owned(),
        }],
        TxnSource::Native,
        None,
    )
    .unwrap();
    stuck.store(true, std::sync::atomic::Ordering::SeqCst);
    let started = std::time::Instant::now();
    assert_eq!(ed.do_auto_save(), 1);
    let held = started.elapsed();
    stuck.store(false, std::sync::atomic::Ordering::SeqCst);
    assert!(held < Duration::from_millis(500), "held {held:?}");
}

/// A quit's flush of a writer whose file is on a volume that stopped answering ends at its
/// bound, so that the quit's steps end under launchd's timeout (spec/shell/app.md#R112).
// spec: shell/app#R112
#[test]
fn a_writers_flush_at_quit_ends_at_its_bound() {
    let fs = files();
    fs.add_dir("/Volumes/stuck");
    let stuck = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut ed = editor(Arc::new(StuckVolume {
        inner: fs.clone(),
        stuck: stuck.clone(),
    }));
    ed.set_history_file(Some(PathBuf::from("/Volumes/stuck/history")))
        .unwrap();
    stuck.store(true, std::sync::atomic::Ordering::SeqCst);
    ed.history_record("https://a.test/", None);
    let started = std::time::Instant::now();
    let written = ed.history_flush_within(Duration::from_millis(200));
    let held = started.elapsed();
    stuck.store(false, std::sync::atomic::Ordering::SeqCst);
    assert!(!written);
    assert!(held < Duration::from_millis(1000), "held {held:?}");
}
