//! `move-this-file`, `copy-this-file` and `delete-this-file` (`SPC f R`, `SPC f C`,
//! `SPC f D`) against the in-memory file system, and once against a temporary directory.

use edom_example_config as example_config;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use edom_core::evil::EVIL_LEADER_LAYER;
use edom_core::{
    Editor, Effect, KeyChord, KeyOutcome, KeySeq, MemFs, SavedContent, Value, FILE_ERROR, NO_FILE,
};

fn type_str(ed: &mut Editor, text: &str) {
    for c in text.chars() {
        ed.handle_key(KeyChord::char(c));
    }
}

fn keys(ed: &mut Editor, seq: &str) -> KeyOutcome {
    let seq: KeySeq = seq.parse().unwrap();
    let mut last = KeyOutcome::Pending;
    for chord in seq.chords() {
        last = ed.handle_key(*chord);
    }
    last
}

fn ran(command: &str) -> KeyOutcome {
    KeyOutcome::Ran {
        command: command.to_owned(),
    }
}

fn failure(outcome: &KeyOutcome) -> (&str, &str) {
    match outcome {
        KeyOutcome::Failed { error, .. } => (&error.kind, &error.message),
        other => panic!("expected a failure, got {other:?}"),
    }
}

fn run(ed: &mut Editor, command: &str, arg: &str) -> KeyOutcome {
    ed.run_command_with_args(command, None, vec![Value::Str(arg.to_owned())])
}

fn prompt(ed: &Editor) -> String {
    ed.minibuffer()
        .expect("a prompt is open")
        .prompt()
        .to_owned()
}

fn input(ed: &Editor) -> String {
    let minibuffer = ed.minibuffer().expect("a prompt is open");
    ed.buffer(minibuffer.buffer()).unwrap().text()
}

fn answer(ed: &mut Editor, text: &str) -> KeyOutcome {
    type_str(ed, text);
    keys(ed, "RET")
}

/// Home is `/home/me`, the working directory `/home/me/proj`.
fn editor() -> (Editor, Arc<MemFs>) {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me/proj");
    fs.add_file("/home/me/proj/notes.txt", "alpha\nbeta\n");
    fs.add_file("/home/me/proj/Makefile", "all:\n");
    fs.add_dir("/home/me/proj/docs");
    let mut ed = example_config::editor();
    ed.set_file_system(fs.clone());
    (ed, fs)
}

fn file(ed: &Editor) -> Option<PathBuf> {
    ed.buffer_file(ed.current_buffer()).map(Path::to_owned)
}

// spec: core/files#R29, core/files#R30, core/files#R31
#[test]
fn moving_into_a_directory_keeps_the_name_and_the_buffer_follows_with_its_changes() {
    let (mut ed, fs) = editor();
    let notes = ed.open_file("notes.txt").unwrap();
    type_str(&mut ed, "x");
    assert_eq!(
        run(&mut ed, "move-this-file", "docs"),
        ran("move-this-file")
    );

    let moved = Path::new("/home/me/proj/docs/notes.txt");
    assert!(fs.file("/home/me/proj/notes.txt").is_none());
    // The file was moved as it was on disk; the edit is still only in the buffer.
    assert_eq!(fs.file(moved).unwrap(), b"alpha\nbeta\n");
    assert_eq!(ed.current_buffer(), notes);
    assert_eq!(file(&ed).as_deref(), Some(moved));
    assert_eq!(ed.text(), "xalpha\nbeta\n");
    assert!(ed.buffer_modified(notes));
    assert_eq!(
        ed.message(),
        Some("File moved to \"~/proj/docs/notes.txt\"")
    );
    // The recent files and the session follow.
    assert_eq!(ed.recent_files(), [moved.to_owned()]);
    let session = ed.session();
    assert_eq!(session.recent_files, ["/home/me/proj/docs/notes.txt"]);
    assert!(session.workspaces[0]
        .buffers
        .iter()
        .any(|b| b.content == SavedContent::File("/home/me/proj/docs/notes.txt".into())));

    // A name that ends in a slash is a directory, made if it is not there.
    run(&mut ed, "move-this-file", "archive/");
    assert!(fs.file("/home/me/proj/docs/archive/notes.txt").is_some());
    // Saving writes the edit to where the file is now.
    keys(&mut ed, "C-x C-s");
    assert_eq!(
        fs.file("/home/me/proj/docs/archive/notes.txt").unwrap(),
        b"xalpha\nbeta\n"
    );
    assert!(fs.file("/home/me/proj/docs/notes.txt").is_none());
}

// spec: core/files#R29, core/files#R30, core/files#R31
#[test]
fn moving_to_a_new_nested_path_creates_its_parents() {
    let (mut ed, fs) = editor();
    ed.open_file("notes.txt").unwrap();
    run(&mut ed, "move-this-file", "a/b/c/renamed.txt");
    assert_eq!(
        fs.file("/home/me/proj/a/b/c/renamed.txt").unwrap(),
        b"alpha\nbeta\n"
    );
    assert_eq!(ed.buffer_name(ed.current_buffer()), Some("renamed.txt"));
    // An absolute path and `~` work as at any file prompt.
    run(&mut ed, "move-this-file", "~/elsewhere/n.txt");
    assert!(fs.file("/home/me/elsewhere/n.txt").is_some());
    assert_eq!(ed.message(), Some("File moved to \"~/elsewhere/n.txt\""));
}

// spec: core/files#R29, core/files#R30, core/files#R31
#[test]
fn an_existing_destination_is_replaced_only_after_a_yes() {
    let (mut ed, fs) = editor();
    let notes = ed.open_file("notes.txt").unwrap();
    run(&mut ed, "move-this-file", "Makefile");
    assert_eq!(
        prompt(&ed),
        "File ~/proj/Makefile already exists; rename to it anyway? (yes or no) "
    );
    answer(&mut ed, "no");
    assert_eq!(ed.message(), Some("Cancelled"));
    assert_eq!(fs.file("/home/me/proj/Makefile").unwrap(), b"all:\n");
    assert!(fs.file("/home/me/proj/notes.txt").is_some());

    run(&mut ed, "move-this-file", "Makefile");
    answer(&mut ed, "yes");
    assert_eq!(fs.file("/home/me/proj/Makefile").unwrap(), b"alpha\nbeta\n");
    assert!(fs.file("/home/me/proj/notes.txt").is_none());
    assert_eq!(
        ed.buffer_file(notes),
        Some(Path::new("/home/me/proj/Makefile"))
    );

    // Copying asks the same way.
    fs.add_file("/home/me/proj/other.txt", "other\n");
    run(&mut ed, "copy-this-file", "other.txt");
    assert_eq!(
        prompt(&ed),
        "File ~/proj/other.txt already exists; copy to it anyway? (yes or no) "
    );
    answer(&mut ed, "yes");
    assert_eq!(
        fs.file("/home/me/proj/other.txt").unwrap(),
        b"alpha\nbeta\n"
    );
    assert_eq!(
        file(&ed).as_deref(),
        Some(Path::new("/home/me/proj/other.txt"))
    );

    // A file another buffer visits is not replaced at all, nor is the file itself.
    ed.switch_to_buffer(notes).unwrap();
    let outcome = run(&mut ed, "move-this-file", "other.txt");
    assert_eq!(
        failure(&outcome),
        (FILE_ERROR, "Buffer other.txt is visiting ~/proj/other.txt")
    );
    let outcome = run(&mut ed, "copy-this-file", "Makefile");
    assert_eq!(
        failure(&outcome),
        (FILE_ERROR, "~/proj/Makefile is the file itself")
    );
    assert!(ed.minibuffer().is_none());
}

// spec: core/files#R29, core/files#R30, core/files#R31
#[test]
fn copying_opens_the_copy_of_the_file_on_disk() {
    let (mut ed, fs) = editor();
    let notes = ed.open_file("notes.txt").unwrap();
    type_str(&mut ed, "x");
    assert_eq!(
        run(&mut ed, "copy-this-file", "docs/"),
        ran("copy-this-file")
    );
    let copy = ed.current_buffer();
    assert_ne!(copy, notes);
    assert_eq!(
        file(&ed).as_deref(),
        Some(Path::new("/home/me/proj/docs/notes.txt"))
    );
    assert_eq!(ed.text(), "alpha\nbeta\n");
    assert!(!ed.buffer_modified(copy));
    assert_eq!(
        ed.message(),
        Some("File copied to \"~/proj/docs/notes.txt\"")
    );
    // The original stays, and keeps its unsaved edit.
    assert_eq!(
        fs.file("/home/me/proj/notes.txt").unwrap(),
        b"alpha\nbeta\n"
    );
    assert_eq!(ed.buffer(notes).unwrap().text(), "xalpha\nbeta\n");
    assert_eq!(
        ed.recent_files()[0],
        Path::new("/home/me/proj/docs/notes.txt")
    );

    ed.switch_to_buffer(notes).unwrap();
    run(&mut ed, "copy-this-file", "new/dir/copy.txt");
    assert!(fs.file("/home/me/proj/new/dir/copy.txt").is_some());
}

// spec: core/files#R29, core/files#R30, core/files#R31
#[test]
fn deleting_asks_and_removes_the_buffers_of_the_file() {
    let (mut ed, fs) = editor();
    let notes = ed.open_file("notes.txt").unwrap();
    assert_eq!(
        run(&mut ed, "delete-this-file", ""),
        ran("delete-this-file")
    );
    assert_eq!(
        prompt(&ed),
        "Really delete \"~/proj/notes.txt\"? (yes or no) "
    );
    answer(&mut ed, "no");
    assert!(fs.file("/home/me/proj/notes.txt").is_some());
    assert!(ed.buffer(notes).is_some());

    // Unsaved changes are mentioned, since they go with the buffer.
    type_str(&mut ed, "x");
    ed.run_command("delete-this-file", None);
    assert_eq!(
        prompt(&ed),
        "Really delete \"~/proj/notes.txt\" and discard its unsaved changes? (yes or no) "
    );
    answer(&mut ed, "yes");
    assert!(fs.file("/home/me/proj/notes.txt").is_none());
    assert!(ed.buffer(notes).is_none());
    assert!(ed.find_file_buffer("/home/me/proj/notes.txt").is_none());
    assert_eq!(ed.message(), Some("Deleted \"~/proj/notes.txt\""));
    assert!(ed.recent_files().is_empty());
    assert!(ed.minibuffer().is_none());

    // A path that is not there.
    let outcome = run(&mut ed, "delete-this-file", "gone.txt");
    assert_eq!(
        failure(&outcome),
        (FILE_ERROR, "File doesn't exist: /home/me/proj/gone.txt")
    );
}

// spec: core/files#R29, core/files#R30, core/files#R31
#[test]
fn a_buffer_with_no_file_is_refused() {
    let (mut ed, _fs) = editor();
    for command in ["move-this-file", "copy-this-file", "delete-this-file"] {
        let outcome = ed.run_command(command, None);
        assert_eq!(
            failure(&outcome),
            (NO_FILE, "Buffer is not visiting any file"),
            "{command}"
        );
        assert!(ed.minibuffer().is_none(), "{command} asked nothing");
    }
    // A buffer whose file has not been written yet has nothing to move or copy.
    ed.open_file("new.txt").unwrap();
    for command in ["move-this-file", "copy-this-file"] {
        let outcome = run(&mut ed, command, "elsewhere.txt");
        assert_eq!(
            failure(&outcome),
            (NO_FILE, "Buffer is not visiting any file"),
            "{command}"
        );
    }
    let outcome = ed.run_command("delete-this-file", None);
    assert_eq!(
        failure(&outcome),
        (FILE_ERROR, "File doesn't exist: /home/me/proj/new.txt")
    );
}

const HISTORY: &str = "/home/me/Library/Application Support/edom/undo-history";

// spec: core/files#R29, core/files#R30, core/files#R31
#[test]
fn the_saved_undo_history_follows_a_move_and_goes_with_a_delete() {
    let (mut ed, fs) = editor();
    ed.set_undo_history_dir(Some(HISTORY.into()));
    let history = |ed: &Editor, path: &str| ed.undo_history_file(Path::new(path)).unwrap();

    let notes = ed.open_file("notes.txt").unwrap();
    type_str(&mut ed, "!");
    keys(&mut ed, "C-x C-s");
    let old = history(&ed, "/home/me/proj/notes.txt");
    assert!(fs.file(&old).is_some());

    run(&mut ed, "move-this-file", "moved.txt");
    let new = history(&ed, "/home/me/proj/moved.txt");
    assert!(fs.file(&old).is_none());
    assert!(fs.file(&new).is_some());

    // Visited again, the file has its history back.
    ed.remove_buffer(notes).unwrap();
    ed.open_file("moved.txt").unwrap();
    assert_eq!(ed.message(), Some("Restored undo history"));
    assert_eq!(ed.text(), "!alpha\nbeta\n");
    assert!(ed.undo());
    assert_eq!(ed.text(), "alpha\nbeta\n");
    assert!(ed.redo());

    // A move with unsaved changes moves the history that was saved.
    type_str(&mut ed, "?");
    run(&mut ed, "move-this-file", "again.txt");
    let again = history(&ed, "/home/me/proj/again.txt");
    assert!(fs.file(&new).is_none());
    assert!(fs.file(&again).is_some());
    keys(&mut ed, "C-x C-s");

    // The deny list still holds: a secret keeps none.
    run(&mut ed, "move-this-file", "server.pem");
    assert!(fs.file(&again).is_none());
    assert!(fs.file(history(&ed, "/home/me/proj/server.pem")).is_none());
    run(&mut ed, "move-this-file", "plain.txt");
    keys(&mut ed, "x C-x C-s");
    let plain = history(&ed, "/home/me/proj/plain.txt");
    assert!(fs.file(&plain).is_some());

    // Deleting the file deletes its history.
    ed.run_command("delete-this-file", None);
    answer(&mut ed, "yes");
    assert!(fs.file("/home/me/proj/plain.txt").is_none());
    assert!(fs.file(&plain).is_none());
}

#[test]
fn the_leader_keys_prompt_for_a_path() {
    let (mut ed, fs) = editor();
    ed.set_evil(true);
    for (key, command) in [
        ("SPC f R", "move-this-file"),
        ("SPC f D", "delete-this-file"),
        ("SPC f C", "copy-this-file"),
        ("SPC f s", "save-buffer"),
        ("SPC f S", "write-file"),
    ] {
        let d = ed.describe_key(&key.parse().unwrap()).expect(key);
        assert_eq!(
            (d.command.as_str(), d.layer.as_str()),
            (command, EVIL_LEADER_LAYER)
        );
        assert_eq!(d.spec.expect(command).effect, Effect::External, "{command}");
    }
    let notes = ed.open_file("notes.txt").unwrap();

    assert_eq!(keys(&mut ed, "SPC f R"), ran("move-this-file"));
    assert_eq!(prompt(&ed), "Move file to: ");
    assert_eq!(input(&ed), "~/proj/");
    assert_eq!(answer(&mut ed, "n2.txt"), ran("move-this-file"));
    assert_eq!(
        ed.buffer_file(notes),
        Some(Path::new("/home/me/proj/n2.txt"))
    );

    assert_eq!(keys(&mut ed, "SPC f C"), ran("copy-this-file"));
    assert_eq!(prompt(&ed), "Copy file to: ");
    answer(&mut ed, "n3.txt");
    assert_eq!(
        file(&ed).as_deref(),
        Some(Path::new("/home/me/proj/n3.txt"))
    );

    // SPC f s saves, SPC f S saves as.
    keys(&mut ed, "x");
    assert_eq!(keys(&mut ed, "SPC f s"), ran("save-buffer"));
    assert_eq!(fs.file("/home/me/proj/n3.txt").unwrap(), b"lpha\nbeta\n");
    assert_eq!(keys(&mut ed, "SPC f S"), ran("write-file"));
    assert_eq!(prompt(&ed), "Write file: ");
    answer(&mut ed, "n4.txt");
    assert_eq!(
        file(&ed).as_deref(),
        Some(Path::new("/home/me/proj/n4.txt"))
    );

    assert_eq!(keys(&mut ed, "SPC f D"), ran("delete-this-file"));
    assert_eq!(prompt(&ed), "Really delete \"~/proj/n4.txt\"? (yes or no) ");
    answer(&mut ed, "yes");
    assert!(fs.file("/home/me/proj/n4.txt").is_none());
    assert!(fs.file("/home/me/proj/n3.txt").is_some());
}

// ----- the real file system --------------------------------------------------------------------

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> TempDir {
        let path =
            std::env::temp_dir().join(format!("edom-this-file-test-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir(&path).expect("a fresh temporary directory");
        TempDir(path.canonicalize().expect("the directory exists"))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// spec: core/files#R29, core/files#R30, core/files#R31
#[test]
fn on_the_real_file_system_a_file_moves_copies_and_goes() {
    let dir = TempDir::new("real");
    let a = dir.0.join("a.txt");
    std::fs::write(&a, "text\n").unwrap();
    let mut ed = example_config::editor();
    let buffer = ed.open_file(&a).unwrap();

    let b = dir.0.join("sub/deeper/b.txt");
    run(&mut ed, "move-this-file", b.to_str().unwrap());
    assert!(!a.exists());
    assert_eq!(std::fs::read_to_string(&b).unwrap(), "text\n");
    assert_eq!(ed.buffer_file(buffer), Some(b.as_path()));

    // Into the directory, by its name without a slash.
    run(&mut ed, "copy-this-file", dir.0.to_str().unwrap());
    let c = dir.0.join("b.txt");
    assert_eq!(std::fs::read_to_string(&c).unwrap(), "text\n");
    assert_eq!(file(&ed).as_deref(), Some(c.as_path()));

    ed.run_command("delete-this-file", None);
    answer(&mut ed, "yes");
    assert!(!c.exists());
    assert!(b.exists());
}

/// A save handed to the save writer just before a move or a delete lands first: it never
/// writes the old path afterwards, bringing a deleted file back.
// spec: core/files#R73
#[test]
fn a_save_in_flight_lands_before_a_move_or_a_delete() {
    let (mut ed, fs) = editor();
    ed.set_save_writer(true);
    let notes = ed.open_file("notes.txt").unwrap();
    type_str(&mut ed, "x");
    ed.save_buffer_in_background(notes).unwrap();
    run(&mut ed, "move-this-file", "docs");
    ed.saves_wait().unwrap();
    assert!(fs.file("/home/me/proj/notes.txt").is_none());
    assert_eq!(
        fs.file("/home/me/proj/docs/notes.txt").unwrap(),
        b"xalpha\nbeta\n"
    );

    type_str(&mut ed, "y");
    ed.save_buffer_in_background(notes).unwrap();
    run(&mut ed, "delete-this-file", "");
    answer(&mut ed, "yes");
    ed.saves_wait().unwrap();
    assert!(fs.file("/home/me/proj/docs/notes.txt").is_none());
    assert!(ed.buffer(notes).is_none());
}

// spec: input/emacs-editing#R98
#[test]
fn the_file_itself_is_copied_to_the_clipboard() {
    let (mut ed, _) = editor();
    ed.set_evil(true);
    // A buffer that visits no file has none to copy.
    let outcome = keys(&mut ed, "SPC f Y");
    assert_eq!(failure(&outcome).0, NO_FILE);
    assert_eq!(ed.clipboard_files_write(), None);

    let notes = PathBuf::from("/home/me/proj/notes.txt");
    ed.open_file(&notes).unwrap();
    let kills = ed.kill_ring().to_vec();
    assert_eq!(keys(&mut ed, "SPC f Y"), ran("copy-file-to-clipboard"));
    assert_eq!(ed.message(), Some("Copied to clipboard: notes.txt"));
    assert_eq!(ed.clipboard_files_write(), Some(vec![notes.clone()]));
    assert_eq!(ed.clipboard_files_write(), None, "told once");
    assert_eq!(ed.kill_ring(), kills, "the kill ring is as it was");

    keys(&mut ed, "x");
    keys(&mut ed, "SPC f Y");
    assert_eq!(
        ed.message(),
        Some("Copied to clipboard: notes.txt (without the buffer's unsaved changes)")
    );
    ed.clipboard_files_write();

    // All or nothing: a missing file, one on a host, or none.
    for (paths, kind) in [
        (vec![notes.clone(), "/home/me/gone".into()], FILE_ERROR),
        (vec!["/ssh:me@devbox:/home/me/x".into()], FILE_ERROR),
        (vec![], "bad-input"),
    ] {
        assert_eq!(ed.copy_files_to_clipboard(&paths).unwrap_err().kind, kind);
        assert_eq!(ed.clipboard_files_write(), None);
    }
}
