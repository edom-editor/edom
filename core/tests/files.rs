//! Files and buffer removal, driven through `Editor::handle_key` against the in-memory file
//! system, and a few checks against the real one in a temporary directory.

use edom_example_config as example_config;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use edom_core::evil::EVIL_LEADER_LAYER;
use edom_core::fs::MemOp;
use edom_core::{
    buffer_layer, BufferId, Editor, Effect, FsErrorKind, KeyChord, KeyOutcome, KeySeq, LineEnding,
    MemFs, Op, Requests, Tree, TxnKind, TxnSource, Value, CANNOT_REMOVE, FILE_ERROR, GLOBAL_LAYER,
    MINIBUFFER_ACTIVE, NO_FILE, UNKNOWN_NODE,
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

fn failed_kind(outcome: &KeyOutcome) -> &str {
    match outcome {
        KeyOutcome::Failed { error, .. } => &error.kind,
        other => panic!("expected a failure, got {other:?}"),
    }
}

/// An editor over an in-memory file system. Home is `/home/me`, the working directory is
/// `/home/me/proj`.
fn editor() -> (Editor, Arc<MemFs>) {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me/proj");
    fs.add_file("/home/me/proj/notes.txt", "alpha\nbeta\n");
    fs.add_file("/home/me/proj/Makefile", "all:\n");
    fs.add_file("/home/me/proj/.hidden", "h");
    fs.add_file("/home/me/proj/src/main.rs", "fn main() {}\n");
    fs.add_file("/home/me/proj/src/lib.rs", "");
    fs.add_file("/home/me/proj/docs/readme.md", "# Read me\n");
    fs.add_file("/etc/hosts", "localhost\n");
    let mut ed = example_config::editor();
    ed.set_file_system(fs.clone());
    (ed, fs)
}

/// `C-x C-f`, type `name` after the directory the prompt starts with, `RET`.
fn find(ed: &mut Editor, name: &str) -> KeyOutcome {
    assert_eq!(keys(ed, "C-x C-f"), ran("find-file"));
    type_str(ed, name);
    keys(ed, "RET")
}

fn input(ed: &Editor) -> String {
    let minibuffer = ed.minibuffer().expect("a prompt is active");
    ed.buffer(minibuffer.buffer()).unwrap().text()
}

fn matches(ed: &Editor) -> Vec<String> {
    let minibuffer = ed.minibuffer().expect("a prompt is active");
    (0..minibuffer.matches().len())
        .map(|i| minibuffer.matched(i).unwrap().text.clone())
        .collect()
}

fn selected(ed: &Editor) -> Option<String> {
    ed.minibuffer()
        .expect("a prompt is active")
        .selected_candidate()
        .map(|c| c.text.clone())
}

fn name(ed: &Editor, id: BufferId) -> &str {
    ed.buffer_name(id).expect("the buffer exists")
}

fn file_text(fs: &MemFs, path: &str) -> String {
    String::from_utf8(fs.file(path).expect("the file exists")).unwrap()
}

// ----- find-file -------------------------------------------------------------------------------

/// A directory of 30,000 files: entering it lists at most `SYNC_DIR_ENTRIES` entries on the
/// editor's thread (counted, not timed); the rest come from a thread, and the prompt then
/// offers them, matched against what was typed meanwhile (decision 0116).
#[test]
fn a_large_directory_is_listed_off_the_editors_thread() {
    let (mut ed, fs) = editor();
    for i in 0..30_000 {
        fs.add_file(format!("/home/me/proj/many/f{i:05}.txt"), "");
    }
    keys(&mut ed, "C-x C-f");
    edom_core::take_work();
    // Its preview, before it is entered, lists no more than it takes to see that it is large.
    type_str(&mut ed, "many");
    let listed = edom_core::take_work().dir_entries_listed;
    assert!(listed <= 4 * 501, "{listed} entries listed for the preview");
    type_str(&mut ed, "/");
    let listed = edom_core::take_work().dir_entries_listed;
    assert!(
        listed <= edom_core::SYNC_DIR_ENTRIES as u64,
        "{listed} entries listed on the editor's thread"
    );
    assert_eq!(matches(&ed).len(), edom_core::SYNC_DIR_ENTRIES);
    type_str(&mut ed, "f2999");
    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while ed.dir_listing_running() || ed.minibuffer().unwrap().candidates().len() != 10_000 {
        assert!(std::time::Instant::now() < until, "the listing never came");
        ed.poll_background();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    // The prompt offers up to 10,000 entries, the first ten thousand by name here.
    assert_eq!(edom_core::take_work().dir_entries_listed, 0);
    assert_eq!(selected(&ed).as_deref(), Some("f02999.txt"));
    keys(&mut ed, "C-g");
}

// spec: core/files#R6
#[test]
fn find_file_reads_an_existing_file_into_a_new_buffer() {
    let (mut ed, _fs) = editor();
    let nodes = ed.tree().len();
    assert_eq!(keys(&mut ed, "C-x C-f"), ran("find-file"));
    let prompt = ed.minibuffer().expect("the prompt is open");
    assert_eq!(prompt.prompt(), "Find file: ");
    assert_eq!(input(&ed), "~/proj/", "the working directory, abbreviated");

    type_str(&mut ed, "notes");
    assert_eq!(selected(&ed).as_deref(), Some("notes.txt"));
    assert_eq!(keys(&mut ed, "RET"), ran("find-file"));

    let id = ed.current_buffer();
    assert_ne!(id, 1);
    assert_eq!(name(&ed, id), "notes.txt");
    assert_eq!(ed.text(), "alpha\nbeta\n");
    assert_eq!(ed.point(), 0);
    assert_eq!(
        ed.buffer_file(id),
        Some(Path::new("/home/me/proj/notes.txt"))
    );
    assert_eq!(ed.buffer_line_ending(id), Some(LineEnding::Lf));
    assert!(!ed.buffer_modified(id));
    assert!(ed.has_layer(&buffer_layer(id)));
    // The buffer and the minibuffer, each a document element and its text leaf.
    assert_eq!(ed.tree().len(), nodes + 4);
    // The buffer is in the current workspace.
    assert_eq!(
        ed.tree()
            .node(ed.buffer_document(id).unwrap())
            .unwrap()
            .parent(),
        Some(ed.current_workspace())
    );

    // Loading is not a transaction: nothing was logged for the buffer and undo does not
    // empty it.
    assert!(ed.log().iter().all(|txn| txn.buffer != id));
    assert!(!ed.undo());
    assert_eq!(ed.text(), "alpha\nbeta\n");
}

// spec: core/files#R3
#[test]
fn find_file_on_a_missing_file_makes_an_empty_buffer_that_save_creates() {
    let (mut ed, fs) = editor();
    assert_eq!(find(&mut ed, "new.txt"), ran("find-file"));
    let id = ed.current_buffer();
    assert_eq!(ed.message(), Some("(New file)"));
    assert_eq!(name(&ed, id), "new.txt");
    assert_eq!(ed.text(), "");
    assert!(!ed.buffer_modified(id));
    assert!(fs.file("/home/me/proj/new.txt").is_none(), "not yet");

    // Saving creates the file even though nothing was typed.
    assert_eq!(keys(&mut ed, "C-x C-s"), ran("save-buffer"));
    assert_eq!(ed.message(), Some("Wrote ~/proj/new.txt: 0 lines, 0 bytes"));
    assert_eq!(file_text(&fs, "/home/me/proj/new.txt"), "");
    assert_eq!(fs.mode("/home/me/proj/new.txt"), Some(0o644));

    type_str(&mut ed, "hi");
    keys(&mut ed, "C-x C-s");
    assert_eq!(ed.message(), Some("Wrote ~/proj/new.txt: 1 lines, 2 bytes"));
    assert_eq!(file_text(&fs, "/home/me/proj/new.txt"), "hi");
    keys(&mut ed, "C-x C-s");
    assert_eq!(ed.message(), Some("(No changes need to be saved)"));
}

// spec: core/files#R2
#[test]
fn a_file_that_is_already_visited_is_switched_to_not_read_again() {
    let (mut ed, fs) = editor();
    find(&mut ed, "notes.txt");
    let id = ed.current_buffer();
    type_str(&mut ed, "X");
    ed.switch_to_buffer(1).unwrap();
    let nodes = ed.tree().len();

    // The file changed on disk meanwhile; the buffer is what counts.
    fs.add_file("/home/me/proj/notes.txt", "changed\n");
    assert_eq!(find(&mut ed, "src/../notes.txt"), ran("find-file"));
    assert_eq!(ed.current_buffer(), id);
    assert_eq!(ed.text(), "Xalpha\nbeta\n");
    assert_eq!(ed.tree().len(), nodes);

    assert_eq!(ed.visit_file("notes.txt").unwrap(), id);
    assert_eq!(ed.find_file_buffer("/home/me/proj/./notes.txt"), Some(id));
    assert_eq!(ed.find_file_buffer("/home/me/proj/Makefile"), None);
}

// spec: core/files#R4
#[test]
fn a_read_that_fails_is_reported() {
    let (mut ed, fs) = editor();
    fs.fail(MemOp::Read, FsErrorKind::Other);
    let outcome = find(&mut ed, "notes.txt");
    assert_eq!(failed_kind(&outcome), FILE_ERROR);
    assert_eq!(
        ed.message(),
        Some("file-error: I/O error: /home/me/proj/notes.txt")
    );
    assert_eq!(ed.current_buffer(), 1);
}

// ----- saving ----------------------------------------------------------------------------------

// spec: core/files#R13, core/files#R17, core/files#R18
#[test]
fn save_buffer_replaces_the_file_and_keeps_its_permissions() {
    let (mut ed, fs) = editor();
    fs.set_mode("/home/me/proj/notes.txt", 0o600);
    let files = fs.files();
    find(&mut ed, "notes.txt");
    let id = ed.current_buffer();

    keys(&mut ed, "C-x C-s");
    assert_eq!(ed.message(), Some("(No changes need to be saved)"));

    type_str(&mut ed, "zero");
    keys(&mut ed, "RET");
    assert!(ed.buffer_modified(id));
    assert_eq!(keys(&mut ed, "C-x C-s"), ran("save-buffer"));
    assert_eq!(
        ed.message(),
        Some("Wrote ~/proj/notes.txt: 3 lines, 16 bytes")
    );
    assert_eq!(
        file_text(&fs, "/home/me/proj/notes.txt"),
        "zero\nalpha\nbeta\n"
    );
    assert_eq!(fs.mode("/home/me/proj/notes.txt"), Some(0o600));
    assert!(!ed.buffer_modified(id));
    assert_eq!(fs.files(), files, "no temporary file is left");

    let d = ed.describe_key(&"C-x C-s".parse().unwrap()).unwrap();
    assert_eq!(
        (d.command.as_str(), d.layer.as_str()),
        ("save-buffer", GLOBAL_LAYER)
    );
    let spec = d.spec.unwrap();
    assert_eq!(spec.effect, Effect::External);
    assert!(spec.source.file.ends_with("files.rs"));
}

// spec: core/files#R13
#[test]
fn a_failed_save_leaves_the_file_the_buffer_and_no_temporary_file() {
    let (mut ed, fs) = editor();
    let files = fs.files();
    find(&mut ed, "notes.txt");
    let id = ed.current_buffer();
    type_str(&mut ed, "X");

    fs.fail(MemOp::Rename, FsErrorKind::PermissionDenied);
    let outcome = keys(&mut ed, "C-x C-s");
    assert_eq!(failed_kind(&outcome), FILE_ERROR);
    assert_eq!(
        ed.message(),
        Some("file-error: Permission denied: /home/me/proj/notes.txt")
    );
    assert!(ed.buffer_modified(id), "still unsaved");
    assert_eq!(file_text(&fs, "/home/me/proj/notes.txt"), "alpha\nbeta\n");
    assert_eq!(fs.files(), files);
    fs.clear_failures();

    fs.fail_after_partial_write();
    assert_eq!(failed_kind(&keys(&mut ed, "C-x C-s")), FILE_ERROR);
    assert_eq!(file_text(&fs, "/home/me/proj/notes.txt"), "alpha\nbeta\n");
    assert_eq!(fs.files(), files);
    fs.clear_failures();

    // A directory that takes no new files.
    fs.set_mode("/home/me/proj", 0o555);
    assert_eq!(failed_kind(&keys(&mut ed, "C-x C-s")), FILE_ERROR);
    assert_eq!(fs.files(), files);
    fs.set_mode("/home/me/proj", 0o755);

    // A write-protected file is not replaced behind its protection.
    fs.set_mode("/home/me/proj/notes.txt", 0o444);
    assert_eq!(failed_kind(&keys(&mut ed, "C-x C-s")), FILE_ERROR);
    assert_eq!(
        ed.message(),
        Some("file-error: ~/proj/notes.txt is write-protected")
    );
    assert_eq!(file_text(&fs, "/home/me/proj/notes.txt"), "alpha\nbeta\n");

    fs.set_mode("/home/me/proj/notes.txt", 0o644);
    assert_eq!(keys(&mut ed, "C-x C-s"), ran("save-buffer"));
    assert_eq!(file_text(&fs, "/home/me/proj/notes.txt"), "Xalpha\nbeta\n");
    assert!(!ed.buffer_modified(id));
}

// spec: core/files#R18
#[test]
fn a_new_file_in_a_missing_directory_fails_to_save() {
    let (mut ed, fs) = editor();
    assert_eq!(find(&mut ed, "nowhere/new.txt"), ran("find-file"));
    assert_eq!(ed.message(), Some("(New file)"));
    type_str(&mut ed, "x");
    assert_eq!(failed_kind(&keys(&mut ed, "C-x C-s")), FILE_ERROR);
    assert!(ed.buffer_modified(ed.current_buffer()));
    fs.add_dir("/home/me/proj/nowhere");
    assert_eq!(keys(&mut ed, "C-x C-s"), ran("save-buffer"));
    assert_eq!(file_text(&fs, "/home/me/proj/nowhere/new.txt"), "x");
}

// spec: core/files#R15
#[test]
fn the_modified_flag_follows_edits_undo_redo_and_saves() {
    let (mut ed, fs) = editor();
    find(&mut ed, "notes.txt");
    let id = ed.current_buffer();
    let modified = |ed: &Editor| ed.buffer(id).unwrap().is_modified();
    assert!(!modified(&ed));

    type_str(&mut ed, "a");
    type_str(&mut ed, "b");
    assert!(modified(&ed));
    keys(&mut ed, "C-/");
    assert!(modified(&ed));
    keys(&mut ed, "C-/");
    assert!(!modified(&ed), "undone back to what was loaded");
    keys(&mut ed, "C-?");
    assert!(modified(&ed));

    // Moving point is not a modification.
    keys(&mut ed, "C-/");
    keys(&mut ed, "C-e");
    assert!(!modified(&ed));
    keys(&mut ed, "C-a C-?");

    keys(&mut ed, "C-x C-s");
    assert_eq!(file_text(&fs, "/home/me/proj/notes.txt"), "aalpha\nbeta\n");
    assert!(!modified(&ed));
    keys(&mut ed, "C-/");
    assert!(modified(&ed), "older than the file now");
    keys(&mut ed, "C-?");
    assert!(!modified(&ed), "redone to the saved state");
    keys(&mut ed, "C-? C-?");
    assert_eq!(ed.text(), "abalpha\nbeta\n");
    assert!(modified(&ed));

    // A new branch that happens to hold the saved text is still modified: states are
    // compared, not text.
    keys(&mut ed, "C-/");
    keys(&mut ed, "C-d");
    type_str(&mut ed, "a");
    assert_eq!(ed.text(), "aalpha\nbeta\n");
    assert!(modified(&ed));

    // A Lisp edit and its undo count like any other.
    keys(&mut ed, "C-x C-s");
    ed.apply_ops(
        id,
        &[Op::Insert {
            pos: 0,
            text: ";".into(),
        }],
        TxnSource::Lisp,
        Some(3),
    )
    .unwrap();
    assert!(modified(&ed));
    assert!(ed.undo());
    assert!(!modified(&ed));

    // A buffer with no file is modified once it differs from how it was created.
    assert!(!ed.buffer_modified(1));
    ed.switch_to_buffer(1).unwrap();
    type_str(&mut ed, "s");
    assert!(ed.buffer_modified(1));
    assert_eq!(ed.modified_file_buffers(), [] as [BufferId; 0]);
    assert!(!ed.buffer_modified(99));
}

// spec: core/files#R5
#[test]
fn line_endings_and_the_final_newline_are_kept_as_found() {
    let (mut ed, fs) = editor();
    fs.add_file("/home/me/proj/dos.txt", "one\r\ntwo\r\n");
    fs.add_file("/home/me/proj/open.txt", "no newline");
    fs.add_file("/home/me/proj/mixed.txt", "a\r\nb\nc\r");
    fs.add_file("/home/me/proj/bom.txt", "\u{feff}x\n");

    find(&mut ed, "dos.txt");
    let dos = ed.current_buffer();
    assert_eq!(ed.text(), "one\ntwo\n", "no carriage returns in the buffer");
    assert_eq!(ed.buffer_line_ending(dos), Some(LineEnding::Crlf));
    keys(&mut ed, "M->");
    type_str(&mut ed, "three");
    keys(&mut ed, "RET C-x C-s");
    assert_eq!(
        file_text(&fs, "/home/me/proj/dos.txt"),
        "one\r\ntwo\r\nthree\r\n"
    );
    assert_eq!(
        ed.message(),
        Some("Wrote ~/proj/dos.txt: 3 lines, 17 bytes")
    );

    find(&mut ed, "open.txt");
    type_str(&mut ed, "still ");
    keys(&mut ed, "C-x C-s");
    assert_eq!(file_text(&fs, "/home/me/proj/open.txt"), "still no newline");

    find(&mut ed, "mixed.txt");
    let mixed = ed.current_buffer();
    assert_eq!(ed.text(), "a\r\nb\nc\r", "mixed endings stay in the text");
    assert_eq!(ed.buffer_line_ending(mixed), Some(LineEnding::Lf));
    type_str(&mut ed, "_");
    keys(&mut ed, "C-x C-s");
    assert_eq!(file_text(&fs, "/home/me/proj/mixed.txt"), "_a\r\nb\nc\r");

    // A byte order mark is a character of the text and is written back.
    find(&mut ed, "bom.txt");
    assert_eq!(ed.text(), "\u{feff}x\n");
    keys(&mut ed, "M->");
    type_str(&mut ed, "y");
    keys(&mut ed, "C-x C-s");
    assert_eq!(file_text(&fs, "/home/me/proj/bom.txt"), "\u{feff}x\ny");
}

// spec: core/files#R14, core/files#R21
#[test]
fn save_buffer_without_a_file_asks_for_one_and_write_file_reassociates() {
    let (mut ed, fs) = editor();
    type_str(&mut ed, "scratch text");
    assert_eq!(ed.save_buffer(1).unwrap_err().kind, NO_FILE);

    assert_eq!(keys(&mut ed, "C-x C-s"), ran("save-buffer"));
    assert_eq!(ed.minibuffer().unwrap().prompt(), "Write file: ");
    assert_eq!(input(&ed), "~/proj/");
    type_str(&mut ed, "out.txt");
    assert_eq!(keys(&mut ed, "RET"), ran("write-file"));
    assert_eq!(
        ed.message(),
        Some("Wrote ~/proj/out.txt: 1 lines, 12 bytes")
    );
    assert_eq!(file_text(&fs, "/home/me/proj/out.txt"), "scratch text");
    assert_eq!(ed.current_buffer(), 1);
    assert_eq!(name(&ed, 1), "out.txt", "named after its file now");
    assert_eq!(ed.buffer_file(1), Some(Path::new("/home/me/proj/out.txt")));
    assert!(!ed.buffer_modified(1));

    // From now on save-buffer writes there.
    type_str(&mut ed, "!");
    assert_eq!(keys(&mut ed, "C-x C-s"), ran("save-buffer"));
    assert_eq!(file_text(&fs, "/home/me/proj/out.txt"), "scratch text!");

    // C-x C-w to another name: the old file stays, the buffer moves.
    assert_eq!(keys(&mut ed, "C-x C-w"), ran("write-file"));
    type_str(&mut ed, "docs/copy.txt");
    assert_eq!(keys(&mut ed, "RET"), ran("write-file"));
    assert_eq!(
        file_text(&fs, "/home/me/proj/docs/copy.txt"),
        "scratch text!"
    );
    assert_eq!(file_text(&fs, "/home/me/proj/out.txt"), "scratch text!");
    assert_eq!(name(&ed, 1), "copy.txt");
    assert_eq!(ed.find_file_buffer("/home/me/proj/out.txt"), None);
    // The prompt now starts in the new file's directory.
    keys(&mut ed, "C-x C-w");
    assert_eq!(input(&ed), "~/proj/docs/");
    keys(&mut ed, "C-g");
}

// spec: core/files#R21
#[test]
fn write_file_asks_before_replacing_a_file_and_refuses_a_visited_one() {
    let (mut ed, fs) = editor();
    type_str(&mut ed, "mine");

    keys(&mut ed, "C-x C-w");
    type_str(&mut ed, "Makefile");
    assert_eq!(keys(&mut ed, "RET"), ran("write-file"));
    let prompt = ed.minibuffer().expect("a question");
    assert_eq!(
        prompt.prompt(),
        "File ~/proj/Makefile exists; overwrite? (yes or no) "
    );
    assert_eq!(selected(&ed).as_deref(), Some("no"), "RET alone says no");
    keys(&mut ed, "RET");
    assert_eq!(ed.message(), Some("Cancelled"));
    assert_eq!(file_text(&fs, "/home/me/proj/Makefile"), "all:\n");
    assert_eq!(ed.buffer_file(1), None);

    keys(&mut ed, "C-x C-w");
    type_str(&mut ed, "Makefile");
    keys(&mut ed, "RET");
    type_str(&mut ed, "y");
    keys(&mut ed, "RET");
    assert_eq!(file_text(&fs, "/home/me/proj/Makefile"), "mine");
    assert_eq!(name(&ed, 1), "Makefile");

    // Another buffer's file is not taken over.
    let notes = ed.visit_file("notes.txt").unwrap();
    let error = ed.write_file(1, "/home/me/proj/notes.txt").unwrap_err();
    assert_eq!(error.kind, FILE_ERROR);
    assert_eq!(
        error.message,
        "Buffer notes.txt is visiting ~/proj/notes.txt"
    );
    assert_eq!(ed.buffer_file(1), Some(Path::new("/home/me/proj/Makefile")));
    assert_eq!(
        ed.write_file(notes, "/home/me/proj").unwrap_err().kind,
        FILE_ERROR
    );
    assert_eq!(ed.write_file(77, "/x").unwrap_err().kind, "unknown-buffer");
}

// ----- names -----------------------------------------------------------------------------------

// spec: core/files#R8
#[test]
fn buffers_visiting_files_with_one_name_are_told_apart_by_directory() {
    let (mut ed, fs) = editor();
    fs.add_file("/w/a/x/mod.rs", "1");
    fs.add_file("/w/a/y/mod.rs", "2");
    fs.add_file("/w/b/x/mod.rs", "3");

    let ax = ed.open_file("/w/a/x/mod.rs").unwrap();
    assert_eq!(name(&ed, ax), "mod.rs");
    let ay = ed.open_file("/w/a/y/mod.rs").unwrap();
    assert_eq!((name(&ed, ax), name(&ed, ay)), ("mod.rs<x>", "mod.rs<y>"));
    let bx = ed.open_file("/w/b/x/mod.rs").unwrap();
    assert_eq!(
        (name(&ed, ax), name(&ed, ay), name(&ed, bx)),
        ("mod.rs<a/x>", "mod.rs<a/y>", "mod.rs<b/x>")
    );
    assert_eq!(ed.find_buffer("mod.rs<a/y>"), Some(ay));
    assert_eq!(ed.find_buffer("mod.rs"), None);

    // Names shrink again as buffers go.
    ed.remove_buffer(bx).unwrap();
    assert_eq!((name(&ed, ax), name(&ed, ay)), ("mod.rs<x>", "mod.rs<y>"));
    ed.remove_buffer(ax).unwrap();
    assert_eq!(name(&ed, ay), "mod.rs");

    // A buffer without a file that has the name keeps it.
    let plain = ed.create_buffer("lib.rs");
    let lib = ed.open_file("/home/me/proj/src/lib.rs").unwrap();
    assert_eq!(
        (name(&ed, plain), name(&ed, lib)),
        ("lib.rs", "lib.rs<src>")
    );

    // write-file renames, and can cause a clash of its own.
    ed.write_file(1, "/w/a/x/mod.rs").unwrap();
    assert_eq!((name(&ed, 1), name(&ed, ay)), ("mod.rs<x>", "mod.rs<y>"));
}

// ----- kill-buffer -----------------------------------------------------------------------------

// spec: core/files#R26, core/tree#R39, input/keymaps#R13
#[test]
fn killing_an_unmodified_buffer_removes_its_node_and_layer() {
    let (mut ed, _fs) = editor();
    find(&mut ed, "notes.txt");
    let notes = ed.current_buffer();
    find(&mut ed, "Makefile");
    let makefile = ed.current_buffer();
    type_str(&mut ed, "x");
    keys(&mut ed, "C-/");
    ed.bind_key_str(&buffer_layer(makefile), "C-c m", "undo")
        .unwrap();
    let nodes = ed.tree().len();
    let logged: Vec<_> = ed.log().to_vec();

    assert_eq!(keys(&mut ed, "C-x k"), ran("kill-buffer"));
    assert_eq!(ed.minibuffer().unwrap().prompt(), "Kill buffer: ");
    assert_eq!(
        selected(&ed).as_deref(),
        Some("Makefile"),
        "the current one"
    );
    assert_eq!(matches(&ed), ["Makefile", "notes.txt", "*scratch*"]);
    assert_eq!(keys(&mut ed, "RET"), ran("kill-buffer"));

    assert!(ed.minibuffer().is_none(), "unmodified: no question");
    assert_eq!(
        ed.current_buffer(),
        notes,
        "the most recently used other buffer"
    );
    assert!(ed.buffer(makefile).is_none());
    assert!(ed.tree().node(makefile).is_none());
    assert_eq!(ed.tree().len(), nodes - 2);
    assert!(!ed.tree().root().children().contains(&makefile));
    assert_eq!(ed.buffer_name(makefile), None);
    assert_eq!(ed.buffer_file(makefile), None);
    assert_eq!(ed.find_file_buffer("/home/me/proj/Makefile"), None);
    assert!(!ed.buffers().contains(&makefile));
    assert!(!ed.recent_buffers().contains(&makefile));

    // Its keymap layer is gone, and no layer lists it.
    assert!(!ed.has_layer(&buffer_layer(makefile)));
    assert!(ed.layers().iter().all(|l| !l.buffers.contains(&makefile)));
    assert!(ed
        .where_is("undo")
        .iter()
        .all(|(layer, _)| layer != &buffer_layer(makefile)));

    // The log is history: its entries stay, naming an id that is not used again; the
    // removed buffer's lose their text, which nothing undoes again (decision 0155).
    let kept: Vec<_> = ed.log()[..logged.len()]
        .iter()
        .map(|t| (t.id, t.buffer, t.kind))
        .collect();
    let was: Vec<_> = logged.iter().map(|t| (t.id, t.buffer, t.kind)).collect();
    assert_eq!(kept, was);
    assert!(ed
        .log()
        .iter()
        .filter(|t| t.buffer == makefile)
        .all(|t| t.changes.is_empty()));
    assert!(ed.log().iter().any(|txn| txn.buffer == makefile));
    assert_eq!(
        ed.switch_to_buffer(makefile).unwrap_err().kind,
        "unknown-buffer"
    );
    assert!(ed.create_buffer("next") > makefile);

    // Visiting the file again reads it into a new buffer.
    find(&mut ed, "Makefile");
    assert_ne!(ed.current_buffer(), makefile);
    assert_eq!(ed.text(), "all:\n");
}

// spec: core/files#R27
#[test]
fn killing_a_modified_file_buffer_asks_first() {
    let (mut ed, fs) = editor();
    find(&mut ed, "notes.txt");
    let notes = ed.current_buffer();
    type_str(&mut ed, "unsaved ");

    assert_eq!(keys(&mut ed, "C-x k RET"), ran("kill-buffer"));
    let prompt = ed.minibuffer().expect("a question");
    assert_eq!(
        prompt.prompt(),
        "Buffer notes.txt modified; kill anyway? (yes or no) "
    );
    assert!(prompt.require_match());
    assert_eq!(prompt.origin(), notes);
    // RET alone, "no" and C-g all keep the buffer.
    keys(&mut ed, "RET");
    assert_eq!(ed.message(), Some("Cancelled"));
    assert_eq!(ed.current_buffer(), notes);
    keys(&mut ed, "C-x k RET");
    type_str(&mut ed, "no");
    keys(&mut ed, "RET");
    assert_eq!(ed.text(), "unsaved alpha\nbeta\n");
    keys(&mut ed, "C-x k RET C-g");
    assert!(ed.buffer(notes).is_some());
    // Something that is not an answer is not accepted.
    keys(&mut ed, "C-x k RET");
    type_str(&mut ed, "maybe");
    keys(&mut ed, "RET");
    assert_eq!(ed.message(), Some("No match"));
    assert!(ed.minibuffer().is_some());
    keys(&mut ed, "C-g");

    // "yes" runs the command that discards, by name.
    keys(&mut ed, "C-x k RET");
    type_str(&mut ed, "yes");
    assert_eq!(keys(&mut ed, "RET"), ran("kill-buffer-discard-changes"));
    assert!(ed.buffer(notes).is_none());
    assert_eq!(ed.current_buffer(), 1);
    assert_eq!(file_text(&fs, "/home/me/proj/notes.txt"), "alpha\nbeta\n");

    // Asking is local; discarding is not something to do unasked.
    assert_eq!(ed.command("kill-buffer").unwrap().effect, Effect::Local);
    assert_eq!(
        ed.command("kill-current-buffer").unwrap().effect,
        Effect::Local
    );
    assert_eq!(
        ed.command("kill-buffer-discard-changes").unwrap().effect,
        Effect::External
    );

    // A saved buffer and a modified buffer with no file go without a question.
    find(&mut ed, "notes.txt");
    type_str(&mut ed, "kept ");
    keys(&mut ed, "C-x C-s");
    assert_eq!(keys(&mut ed, "C-x k RET"), ran("kill-buffer"));
    assert!(ed.minibuffer().is_none());
    let plain = ed.create_buffer("plain");
    ed.switch_to_buffer(plain).unwrap();
    type_str(&mut ed, "text");
    assert_eq!(
        ed.run_command("kill-current-buffer", None),
        ran("kill-current-buffer")
    );
    assert!(ed.buffer(plain).is_none());
}

// spec: core/files#R27
#[test]
fn kill_buffer_takes_a_name_and_leaves_the_current_buffer_alone() {
    let (mut ed, _fs) = editor();
    find(&mut ed, "notes.txt");
    let notes = ed.current_buffer();
    find(&mut ed, "Makefile");
    let makefile = ed.current_buffer();

    keys(&mut ed, "C-x k");
    type_str(&mut ed, "notes");
    assert_eq!(keys(&mut ed, "RET"), ran("kill-buffer"));
    assert!(ed.buffer(notes).is_none());
    assert_eq!(ed.current_buffer(), makefile);

    let outcome = ed.run_command_with_args("kill-buffer", None, vec![Value::Str("nope".into())]);
    assert_eq!(failed_kind(&outcome), "bad-input");
    let outcome = ed.run_command_with_args("kill-buffer", None, vec![Value::Int(3)]);
    assert_eq!(failed_kind(&outcome), "bad-input");
    let outcome =
        ed.run_command_with_args("kill-buffer-discard-changes", None, vec![Value::Int(-4)]);
    assert_eq!(failed_kind(&outcome), "unknown-buffer");
}

#[test]
fn killing_the_last_buffer_leaves_a_fresh_scratch() {
    let (mut ed, _fs) = editor();
    type_str(&mut ed, "old scratch");
    assert_eq!(keys(&mut ed, "C-x k RET"), ran("kill-buffer"));
    let scratch = ed.current_buffer();
    assert_ne!(scratch, 1, "a new node");
    assert_eq!(name(&ed, scratch), "*scratch*");
    assert_eq!(ed.text(), "");
    assert!(ed.buffer(1).is_none());
    let others: Vec<BufferId> = ed.recent_buffers();
    assert_eq!(others, [scratch]);
    // It is a working buffer.
    type_str(&mut ed, "new");
    assert_eq!(ed.text(), "new");
    assert!(ed.has_layer(&buffer_layer(scratch)));

    // The same when the last buffer is a file.
    find(&mut ed, "notes.txt");
    let notes = ed.current_buffer();
    ed.remove_buffer(scratch).unwrap();
    assert_eq!(ed.current_buffer(), notes);
    ed.remove_buffer(notes).unwrap();
    assert_eq!(name(&ed, ed.current_buffer()), "*scratch*");
    assert_eq!(ed.buffer_file(ed.current_buffer()), None);
}

#[test]
fn undo_passes_over_the_steps_of_a_removed_buffer() {
    let mut ed = example_config::editor();
    let b = ed.create_buffer("b");
    type_str(&mut ed, "1");
    ed.switch_to_buffer(b).unwrap();
    type_str(&mut ed, "xy");
    ed.switch_to_buffer(1).unwrap();
    type_str(&mut ed, "2");
    // One step that edits both buffers.
    for buffer in [1, b] {
        ed.apply_ops(
            buffer,
            &[Op::Insert {
                pos: 0,
                text: "both ".into(),
            }],
            TxnSource::Lisp,
            Some(9),
        )
        .unwrap();
    }
    assert_eq!(ed.text(), "both 12");
    let (steps, logged) = (ed.undo_tree().len(), ed.log().len());

    ed.remove_buffer(b).unwrap();
    assert_eq!(ed.current_buffer(), 1);
    assert_eq!(ed.undo_tree().len(), steps, "the undo tree keeps its steps");

    // The shared step undoes what is left of it.
    assert!(ed.undo());
    assert_eq!(ed.text(), "12");
    assert!(ed.undo());
    assert_eq!(ed.text(), "1");
    // The two steps that typed into `b` are passed over in one go.
    assert!(ed.undo());
    assert_eq!(ed.text(), "");
    assert!(!ed.undo());

    // Only the edits to the live buffer were replayed and logged.
    let replayed = &ed.log()[logged..];
    assert_eq!(replayed.len(), 3);
    assert!(replayed
        .iter()
        .all(|txn| txn.buffer == 1 && matches!(txn.kind, TxnKind::Undo { .. })));

    // Redo passes over them the same way.
    assert!(ed.redo());
    assert_eq!(ed.text(), "1");
    assert!(ed.redo());
    assert_eq!(ed.text(), "12");
    assert!(ed.redo());
    assert_eq!(ed.text(), "both 12");
    assert!(!ed.redo());

    // Travelling through the tree crosses the dead steps too.
    assert!(ed.undo_goto(edom_core::UndoTree::ROOT));
    assert_eq!(ed.text(), "");
    assert!(ed.undo_goto(steps - 1));
    assert_eq!(ed.text(), "both 12");
    ed.buffer(1).unwrap().check_invariants().unwrap();
}

// spec: core/tree#R39
#[test]
fn undo_with_nothing_but_removed_buffers_reports_nothing_to_undo() {
    let mut ed = example_config::editor();
    let b = ed.create_buffer("b");
    ed.switch_to_buffer(b).unwrap();
    type_str(&mut ed, "gone");
    ed.remove_buffer(b).unwrap();
    assert_eq!(ed.current_buffer(), 1);
    assert_eq!(keys(&mut ed, "C-/"), ran("undo"));
    assert_eq!(ed.message(), Some("No further undo information"));
    assert_eq!(ed.text(), "");
    type_str(&mut ed, "a");
    assert!(ed.undo());
    assert_eq!(ed.text(), "");
}

// spec: core/tree#R39
#[test]
fn removing_the_buffer_a_prompt_came_from_gives_the_prompt_another_home() {
    let (mut ed, _fs) = editor();
    find(&mut ed, "notes.txt");
    let notes = ed.current_buffer();
    keys(&mut ed, "M-x");
    let minibuffer = ed.minibuffer_buffer().unwrap();
    assert_eq!(ed.minibuffer().unwrap().origin(), notes);

    // The minibuffer itself stays.
    assert_eq!(
        ed.remove_buffer(minibuffer).unwrap_err().kind,
        CANNOT_REMOVE
    );

    ed.remove_buffer(notes).unwrap();
    assert!(ed.minibuffer().is_some(), "the prompt is still open");
    assert_eq!(ed.current_buffer(), minibuffer);
    assert_eq!(ed.minibuffer().unwrap().origin(), 1);
    assert_eq!(ed.main_buffer(), 1);
    type_str(&mut ed, "forward-char");
    assert_eq!(keys(&mut ed, "RET"), ran("forward-char"));
    assert_eq!(ed.current_buffer(), 1);

    // With no other buffer the prompt returns to a new scratch.
    keys(&mut ed, "M-x");
    ed.remove_buffer(1).unwrap();
    let scratch = ed.minibuffer().unwrap().origin();
    assert_eq!(name(&ed, scratch), "*scratch*");
    keys(&mut ed, "C-g");
    assert_eq!(ed.current_buffer(), scratch);

    // A question about a buffer that goes away meanwhile fails cleanly.
    find(&mut ed, "notes.txt");
    let notes = ed.current_buffer();
    type_str(&mut ed, "x");
    keys(&mut ed, "C-x k RET");
    ed.remove_buffer(notes).unwrap();
    type_str(&mut ed, "yes");
    let outcome = keys(&mut ed, "RET");
    assert_eq!(failed_kind(&outcome), "unknown-buffer");
    assert!(
        ed.buffer(scratch).is_none(),
        "opening notes replaced the starter"
    );
    assert_eq!(name(&ed, ed.current_buffer()), "*scratch*");
}

// spec: core/tree#R1, core/tree#R39
#[test]
fn nodes_are_removed_with_everything_below_them() {
    let mut ed = example_config::editor();
    let group = ed.create_container(Tree::ROOT, "group").unwrap();
    let a = ed.create_buffer_in(group, "a").unwrap();
    let b = ed.create_buffer_in(group, "b").unwrap();
    ed.switch_to_buffer(a).unwrap();
    type_str(&mut ed, "in a");

    assert_eq!(ed.remove_node(99).unwrap_err().kind, UNKNOWN_NODE);
    assert_eq!(ed.remove_node(Tree::ROOT).unwrap_err().kind, CANNOT_REMOVE);
    assert_eq!(ed.remove_buffer(group).unwrap_err().kind, "unknown-buffer");

    ed.remove_node(group).unwrap();
    assert!(ed.tree().node(group).is_none());
    assert!(ed.buffer(a).is_none() && ed.buffer(b).is_none());
    assert!(!ed.has_layer(&buffer_layer(a)) && !ed.has_layer(&buffer_layer(b)));
    assert_eq!(ed.current_buffer(), 1);
    assert_eq!(ed.buffers(), [1]);
    assert_eq!(ed.remove_node(group).unwrap_err().kind, UNKNOWN_NODE);
    assert!(!ed.undo(), "the removed buffer's step is all there was");
}

#[test]
fn switching_buffers_is_refused_while_a_prompt_is_open_but_removal_is_not() {
    let (mut ed, _fs) = editor();
    let other = ed.create_buffer("other");
    keys(&mut ed, "M-x");
    assert_eq!(
        ed.switch_to_buffer(other).unwrap_err().kind,
        MINIBUFFER_ACTIVE
    );
    ed.remove_buffer(other).unwrap();
    assert_eq!(ed.minibuffer().unwrap().origin(), 1);
}

// ----- revert-buffer ---------------------------------------------------------------------------

// spec: core/files#R23
#[test]
fn revert_buffer_reloads_the_file_as_one_undo_step() {
    let (mut ed, fs) = editor();
    find(&mut ed, "notes.txt");
    let id = ed.current_buffer();
    keys(&mut ed, "C-n");
    type_str(&mut ed, "my ");
    assert_eq!(ed.text(), "alpha\nmy beta\n");
    fs.add_file("/home/me/proj/notes.txt", "alpha\nbeta\ngamma\r\n");
    let steps = ed.undo_tree().len();

    assert_eq!(ed.run_command("revert-buffer", None), ran("revert-buffer"));
    assert_eq!(ed.message(), Some("Reverted buffer from ~/proj/notes.txt"));
    assert_eq!(ed.text(), "alpha\nbeta\ngamma\r\n");
    assert!(!ed.buffer_modified(id));
    assert_eq!(ed.undo_tree().len(), steps + 1);
    let txn = ed.log().last().unwrap();
    assert_eq!((txn.buffer, txn.source), (id, TxnSource::Disk));
    assert_eq!(
        ed.point(),
        9,
        "point keeps its line and column inside the part that changed"
    );

    // Undo brings back what was discarded; the buffer is modified again.
    assert!(ed.undo());
    assert_eq!(ed.text(), "alpha\nmy beta\n");
    assert!(ed.buffer_modified(id));
    assert!(ed.redo());
    assert_eq!(ed.text(), "alpha\nbeta\ngamma\r\n");
    assert!(!ed.buffer_modified(id));

    // Reverting an unchanged buffer changes nothing and adds no step.
    let steps = ed.undo_tree().len();
    ed.revert_buffer(id).unwrap();
    assert_eq!(ed.undo_tree().len(), steps);

    // The line endings are read again.
    fs.add_file("/home/me/proj/notes.txt", "a\r\nb\r\n");
    ed.revert_buffer(id).unwrap();
    assert_eq!(ed.text(), "a\nb\n");
    assert_eq!(ed.buffer_line_ending(id), Some(LineEnding::Crlf));
}

// spec: core/files#R23
#[test]
fn revert_buffer_fails_without_a_file_and_keeps_the_text_when_the_file_is_bad() {
    let (mut ed, fs) = editor();
    let outcome = ed.run_command("revert-buffer", None);
    assert_eq!(failed_kind(&outcome), NO_FILE);
    assert_eq!(
        ed.message(),
        Some("no-file: Buffer *scratch* is not visiting a file")
    );

    find(&mut ed, "notes.txt");
    let id = ed.current_buffer();
    type_str(&mut ed, "mine ");
    for bytes in [&b"\xff"[..], b"this file is too long now"] {
        fs.add_file("/home/me/proj/notes.txt", bytes);
        ed.set_max_file_size(20);
        assert_eq!(ed.revert_buffer(id).unwrap_err().kind, FILE_ERROR);
        assert_eq!(ed.text(), "mine alpha\nbeta\n");
        assert!(ed.buffer_modified(id));
    }
    fs.remove("/home/me/proj/notes.txt");
    assert_eq!(ed.revert_buffer(id).unwrap_err().kind, FILE_ERROR);
    assert_eq!(ed.text(), "mine alpha\nbeta\n");
    assert_eq!(ed.revert_buffer(42).unwrap_err().kind, "unknown-buffer");
}

// spec: core/files#R23
#[test]
fn revert_replaces_only_what_differs() {
    let (mut ed, fs) = editor();
    for (before, after) in [
        ("abcdef", "abXdef"),
        ("abcdef", "abcdefgh"),
        ("abcdef", "cdef"),
        ("aaaa", "aa"),
        ("aa", "aaaa"),
        ("abc", ""),
        ("", "abc"),
        ("λx→y", "λz→y"),
        ("same", "same"),
    ] {
        fs.add_file("/t/f", before);
        let id = ed.open_file("/t/f").unwrap();
        fs.add_file("/t/f", after);
        let logged = ed.log().len();
        ed.revert_buffer(id).unwrap();
        assert_eq!(ed.text(), after, "{before:?} -> {after:?}");
        ed.buffer(id).unwrap().check_invariants().unwrap();
        let changed: usize = ed.log()[logged..]
            .iter()
            .flat_map(|txn| &txn.changes)
            .map(|change| match change {
                edom_core::Change::Insert { text, .. } | edom_core::Change::Delete { text, .. } => {
                    text.chars().count()
                }
                _ => 0,
            })
            .sum();
        let (b, a) = (before.chars().count(), after.chars().count());
        assert!(
            changed <= b.max(a),
            "{before:?} -> {after:?} touched {changed}"
        );
        if before != after {
            assert!(ed.undo());
            assert_eq!(ed.text(), before);
        }
        ed.remove_buffer(id).unwrap();
    }
}

// ----- path completion -------------------------------------------------------------------------

#[test]
fn path_completion_lists_the_directory_with_hidden_files_last() {
    let (mut ed, _fs) = editor();
    keys(&mut ed, "C-x C-f");
    assert_eq!(ed.minibuffer().unwrap().base(), "~/proj/");
    assert_eq!(
        matches(&ed),
        ["Makefile", "docs/", "notes.txt", "src/", ".hidden"]
    );
    assert_eq!(
        selected(&ed),
        None,
        "the directory itself until something is typed"
    );

    type_str(&mut ed, "s");
    assert_eq!(matches(&ed), ["src/", "docs/", "notes.txt"]);
    assert_eq!(selected(&ed).as_deref(), Some("src/"));

    // TAB completes into the directory and lists it.
    assert_eq!(keys(&mut ed, "TAB"), ran("minibuffer-complete"));
    assert_eq!(input(&ed), "~/proj/src/");
    assert_eq!(matches(&ed), ["lib.rs", "main.rs"]);
    assert_eq!(selected(&ed), None);

    // DEL after a directory goes up to its parent, as vertico-directory does (keys.md).
    assert_eq!(
        keys(&mut ed, "DEL"),
        ran("minibuffer-delete-char-or-directory")
    );
    assert_eq!(input(&ed), "~/proj/");
    type_str(&mut ed, "sr");
    assert_eq!(selected(&ed).as_deref(), Some("src/"));
    // RET on a directory enters it and keeps the prompt open.
    assert_eq!(keys(&mut ed, "RET"), ran("exit-minibuffer"));
    assert_eq!(input(&ed), "~/proj/src/");
    type_str(&mut ed, "ma");
    assert_eq!(keys(&mut ed, "RET"), ran("find-file"));
    assert_eq!(
        ed.buffer_file(ed.current_buffer()),
        Some(Path::new("/home/me/proj/src/main.rs"))
    );

    // The prompt now starts in the file's directory; a dot finds hidden files.
    keys(&mut ed, "C-x C-f");
    assert_eq!(input(&ed), "~/proj/src/");
    type_str(&mut ed, "../.");
    assert_eq!(ed.minibuffer().unwrap().base(), "~/proj/src/../");
    assert_eq!(selected(&ed).as_deref(), Some(".hidden"));
    assert_eq!(keys(&mut ed, "RET"), ran("find-file"));
    assert_eq!(ed.text(), "h");
    assert_eq!(
        ed.buffer_file(ed.current_buffer()),
        Some(Path::new("/home/me/proj/.hidden"))
    );
}

// spec: core/files#R1
#[test]
fn paths_expand_tilde_restart_at_a_double_slash_and_resolve_relative_names() {
    let (mut ed, _fs) = editor();
    // `//` starts again at the root, as in Emacs.
    keys(&mut ed, "C-x C-f");
    type_str(&mut ed, "/etc/");
    assert_eq!(input(&ed), "~/proj//etc/");
    assert_eq!(matches(&ed), ["hosts"]);
    type_str(&mut ed, "h");
    assert_eq!(keys(&mut ed, "RET"), ran("find-file"));
    let hosts = ed.current_buffer();
    assert_eq!(ed.buffer_file(hosts), Some(Path::new("/etc/hosts")));
    assert_eq!(ed.text(), "localhost\n");

    // From /etc, `~/` goes home.
    keys(&mut ed, "C-x C-f");
    assert_eq!(
        input(&ed),
        "/etc/",
        "outside home the path is not abbreviated"
    );
    type_str(&mut ed, "~/");
    assert_eq!(matches(&ed), ["proj/"]);
    type_str(&mut ed, "proj/Make");
    assert_eq!(keys(&mut ed, "RET"), ran("find-file"));
    assert_eq!(ed.text(), "all:\n");

    // A relative name typed into an emptied prompt is relative to the buffer's directory.
    ed.switch_to_buffer(hosts).unwrap();
    keys(&mut ed, "C-x C-f C-a C-k");
    assert_eq!(input(&ed), "");
    assert_eq!(matches(&ed), ["hosts"]);
    type_str(&mut ed, "motd");
    assert_eq!(keys(&mut ed, "RET"), ran("find-file"));
    assert_eq!(
        ed.buffer_file(ed.current_buffer()),
        Some(Path::new("/etc/motd"))
    );
    assert_eq!(ed.message(), Some("(New file)"));

    // M-RET takes the input as typed although a candidate matches.
    ed.switch_to_buffer(1).unwrap();
    keys(&mut ed, "C-x C-f");
    type_str(&mut ed, "note");
    assert_eq!(selected(&ed).as_deref(), Some("notes.txt"));
    assert_eq!(keys(&mut ed, "M-RET"), ran("find-file"));
    assert_eq!(
        ed.buffer_file(ed.current_buffer()),
        Some(Path::new("/home/me/proj/note"))
    );

    // An empty answer is refused.
    keys(&mut ed, "C-x C-f C-a C-k");
    assert_eq!(failed_kind(&keys(&mut ed, "RET")), "bad-input");
}

#[test]
fn a_directory_that_cannot_be_listed_offers_nothing() {
    let (mut ed, fs) = editor();
    fs.set_mode("/home/me/proj/docs", 0o000);
    keys(&mut ed, "C-x C-f");
    type_str(&mut ed, "docs/");
    assert!(matches(&ed).is_empty());
    type_str(&mut ed, "x/y/");
    assert!(matches(&ed).is_empty());
    keys(&mut ed, "C-g");
    assert_eq!(ed.current_buffer(), 1);
}

#[test]
fn find_file_takes_a_path_argument_without_prompting() {
    let (mut ed, _fs) = editor();
    let outcome = ed.run_command_with_args(
        "find-file",
        None,
        vec![Value::Str("~/proj/Makefile".into())],
    );
    assert_eq!(outcome, ran("find-file"));
    assert!(ed.minibuffer().is_none());
    assert_eq!(ed.text(), "all:\n");
    let outcome = ed.run_command_with_args("find-file", None, vec![Value::Int(1)]);
    assert_eq!(failed_kind(&outcome), "bad-input");
    assert_eq!(ed.command("find-file").unwrap().effect, Effect::External);
    assert_eq!(ed.command("write-file").unwrap().effect, Effect::External);
    assert_eq!(
        ed.command("revert-buffer").unwrap().effect,
        Effect::External
    );
}

// ----- buffer order ----------------------------------------------------------------------------

#[test]
fn buffers_are_offered_most_recently_used_first() {
    let (mut ed, _fs) = editor();
    let a = ed.create_buffer("a");
    let b = ed.create_buffer("b");
    let c = ed.create_buffer("c");
    assert_eq!(
        ed.recent_buffers(),
        [1, a, b, c],
        "unused ones in creation order"
    );
    assert_eq!(ed.last_buffer(), Some(a));

    ed.switch_to_buffer(c).unwrap();
    ed.switch_to_buffer(a).unwrap();
    assert_eq!(ed.recent_buffers(), [a, c, 1, b]);
    assert_eq!(ed.last_buffer(), Some(c));

    // switch-to-buffer offers the last buffer first and the current one last.
    keys(&mut ed, "C-x b");
    assert_eq!(matches(&ed), ["c", "*scratch*", "b", "a"]);
    assert_eq!(keys(&mut ed, "RET"), ran("exit-minibuffer"));
    assert_eq!(ed.current_buffer(), c);
    assert_eq!(ed.recent_buffers(), [c, a, 1, b]);

    // A prompt does not disturb the order, and the minibuffer is never in it.
    keys(&mut ed, "M-x");
    assert_eq!(ed.recent_buffers(), [c, a, 1, b]);
    assert_eq!(ed.last_buffer(), Some(a));
    keys(&mut ed, "C-g");

    // Killing the current buffer goes to the last one.
    ed.remove_buffer(c).unwrap();
    assert_eq!(ed.current_buffer(), a);
    assert_eq!(ed.recent_buffers(), [a, 1, b]);
    ed.remove_buffer(1).unwrap();
    ed.remove_buffer(b).unwrap();
    assert_eq!(ed.last_buffer(), None);
}

// ----- evil leader -----------------------------------------------------------------------------

#[test]
fn the_leader_keys_open_kill_revert_and_go_back() {
    let (mut ed, fs) = editor();
    ed.set_evil(true);
    for (key, command) in [
        ("SPC .", "find-file"),
        ("SPC b d", "kill-current-buffer"),
        ("SPC b k", "kill-current-buffer"),
        ("SPC b r", "revert-buffer"),
        ("SPC b l", "evil-switch-to-windows-last-buffer"),
        ("SPC f y", "copy-buffer-file-path"),
        ("SPC f Y", "copy-file-to-clipboard"),
    ] {
        let d = ed.describe_key(&key.parse().unwrap()).expect(key);
        assert_eq!(
            (d.command.as_str(), d.layer.as_str()),
            (command, EVIL_LEADER_LAYER)
        );
        assert!(d.spec.is_some(), "{command} is defined");
    }

    assert_eq!(keys(&mut ed, "SPC ."), ran("find-file"));
    type_str(&mut ed, "notes.txt");
    assert_eq!(keys(&mut ed, "RET"), ran("find-file"));
    let notes = ed.current_buffer();
    assert_eq!(ed.evil_state(), Some(edom_core::EvilState::Normal));

    // SPC b l goes back and forth.
    assert_eq!(
        keys(&mut ed, "SPC b l"),
        ran("evil-switch-to-windows-last-buffer")
    );
    assert_eq!(ed.current_buffer(), 1);
    assert_eq!(ed.message(), Some("*scratch*"));
    keys(&mut ed, "SPC b l");
    assert_eq!(ed.current_buffer(), notes);

    // SPC f y copies the path; in a buffer with no file, its directory.
    assert_eq!(keys(&mut ed, "SPC f y"), ran("copy-buffer-file-path"));
    assert_eq!(ed.kill_ring().last().unwrap(), "/home/me/proj/notes.txt");
    assert_eq!(ed.message(), Some("Copied: /home/me/proj/notes.txt"));
    keys(&mut ed, "SPC b l SPC f y");
    assert_eq!(ed.kill_ring().last().unwrap(), "/home/me/proj");
    keys(&mut ed, "SPC b l");

    // SPC b r reverts without asking; u brings the text back.
    keys(&mut ed, "x");
    assert_eq!(ed.text(), "lpha\nbeta\n");
    fs.add_file("/home/me/proj/notes.txt", "alpha\nbeta\ndelta\n");
    assert_eq!(keys(&mut ed, "SPC b r"), ran("revert-buffer"));
    assert_eq!(ed.text(), "alpha\nbeta\ndelta\n");
    keys(&mut ed, "u");
    assert_eq!(ed.text(), "lpha\nbeta\n");

    // SPC b d asks, because the buffer is modified, and the answer is typed in insert state.
    assert_eq!(keys(&mut ed, "SPC b d"), ran("kill-current-buffer"));
    assert!(ed.minibuffer().is_some());
    type_str(&mut ed, "yes");
    assert_eq!(keys(&mut ed, "RET"), ran("kill-buffer-discard-changes"));
    assert!(ed.buffer(notes).is_none());
    assert_eq!(ed.current_buffer(), 1);
    assert_eq!(ed.evil_state(), Some(edom_core::EvilState::Normal));
    assert_eq!(
        keys(&mut ed, "SPC b l"),
        ran("evil-switch-to-windows-last-buffer")
    );
    assert_eq!(ed.message(), Some("No other buffer"));

    // SPC b k on the last buffer leaves a scratch buffer.
    assert_eq!(keys(&mut ed, "SPC b k"), ran("kill-current-buffer"));
    assert_eq!(name(&ed, ed.current_buffer()), "*scratch*");
}

#[test]
fn killing_a_buffer_in_visual_state_returns_to_normal_state() {
    let (mut ed, _fs) = editor();
    ed.set_evil(true);
    keys(&mut ed, "SPC .");
    type_str(&mut ed, "notes.txt");
    keys(&mut ed, "RET");
    keys(&mut ed, "v l");
    assert!(ed.selection().is_some());
    assert_eq!(keys(&mut ed, "SPC b d"), ran("kill-current-buffer"));
    assert_eq!(ed.current_buffer(), 1);
    assert_eq!(ed.evil_state(), Some(edom_core::EvilState::Normal));
    assert!(ed.selection().is_none());
}

#[test]
fn dot_does_not_repeat_an_external_command() {
    let (mut ed, fs) = editor();
    ed.set_evil(true);
    ed.open_file("notes.txt").unwrap();
    keys(&mut ed, "x");
    fs.add_file("/home/me/proj/notes.txt", "12345\n");
    // The revert edits the buffer, but it is not the change `.` repeats.
    assert_eq!(keys(&mut ed, "SPC b r"), ran("revert-buffer"));
    assert_eq!(ed.text(), "12345\n");
    fs.add_file("/home/me/proj/notes.txt", "on disk\n");
    keys(&mut ed, ".");
    assert_eq!(ed.text(), "2345\n", "the x before it was repeated");
}

// spec: core/files#R28, shell/app#R46
#[test]
fn quitting_asks_when_a_file_buffer_is_unsaved() {
    let (mut ed, _fs) = editor();
    ed.set_evil(true);
    keys(&mut ed, "SPC .");
    type_str(&mut ed, "notes.txt");
    keys(&mut ed, "RET");
    keys(&mut ed, "x");
    assert_eq!(keys(&mut ed, "SPC q q"), ran("save-buffers-kill-terminal"));
    assert_eq!(
        ed.minibuffer().unwrap().prompt(),
        "1 buffer has unsaved changes; quit anyway? (yes or no) "
    );
    keys(&mut ed, "RET");
    assert!(!ed.take_requests().quit);
    keys(&mut ed, "SPC q q");
    type_str(&mut ed, "yes");
    keys(&mut ed, "RET");
    assert!(ed.take_requests().quit);

    // Nothing unsaved: no question.
    keys(&mut ed, "C-x C-s SPC q q");
    assert!(ed.minibuffer().is_none());
    assert!(ed.take_requests().quit);
}

// spec: core/files#R28, shell/app#R47
#[test]
fn restarting_asks_as_quitting_does_and_asks_for_a_restart() {
    let (mut ed, _fs) = editor();
    ed.set_evil(true);
    keys(&mut ed, "SPC .");
    type_str(&mut ed, "notes.txt");
    keys(&mut ed, "RET");
    keys(&mut ed, "x");
    ed.run_command("restart-edom", None);
    assert_eq!(
        ed.minibuffer().unwrap().prompt(),
        "1 buffer has unsaved changes; restart anyway? (yes or no) "
    );
    keys(&mut ed, "RET");
    assert_eq!(ed.take_requests(), Requests::default());
    ed.run_command("restart-edom", None);
    type_str(&mut ed, "yes");
    keys(&mut ed, "RET");
    let requests = ed.take_requests();
    assert!(requests.quit && requests.restart);
    // A plain quit is not a restart.
    keys(&mut ed, "C-x C-s SPC q q");
    let requests = ed.take_requests();
    assert!(requests.quit && !requests.restart);
}

// ----- the real file system --------------------------------------------------------------------

/// A directory under the system's temporary directory that is removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> TempDir {
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("edom-core-test-{}-{n}-{tag}", std::process::id()));
        std::fs::create_dir(&path).expect("a fresh temporary directory");
        // The system's temporary directory is reached through a link on macOS.
        TempDir(path.canonicalize().expect("the directory exists"))
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[cfg(unix)]
fn chmod(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

// spec: core/files#R13
#[cfg(unix)]
#[test]
fn real_fs_saves_by_rename_and_keeps_permissions() {
    let dir = TempDir::new("save");
    let file = dir.path("a.txt");
    std::fs::write(&file, "one\r\ntwo\r\n").unwrap();
    chmod(&file, 0o600);

    let mut ed = example_config::editor();
    let id = ed.open_file(&file).unwrap();
    assert_eq!(ed.text(), "one\ntwo\n");
    type_str(&mut ed, "zero");
    keys(&mut ed, "RET");
    ed.save_buffer(id).unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), b"zero\r\none\r\ntwo\r\n");
    assert_eq!(mode(&file), 0o600);
    assert_eq!(dir.names(), ["a.txt"], "no temporary file is left");
    assert!(!ed.buffer_modified(id));

    // A new file is created with ordinary permissions.
    let new = dir.path("new.txt");
    let id = ed.open_file(&new).unwrap();
    type_str(&mut ed, "made");
    ed.save_buffer(id).unwrap();
    assert_eq!(std::fs::read_to_string(&new).unwrap(), "made");
    assert_eq!(mode(&new) & 0o600, 0o600);
    assert_eq!(dir.names(), ["a.txt", "new.txt"]);
}

// spec: core/files#R13
#[cfg(unix)]
#[test]
fn real_fs_failed_save_leaves_the_file_and_no_temporary_file() {
    let dir = TempDir::new("fail");
    let file = dir.path("a.txt");
    std::fs::write(&file, "old").unwrap();
    let mut ed = example_config::editor();
    let id = ed.open_file(&file).unwrap();
    type_str(&mut ed, "new ");

    // The directory takes no new files, so the temporary file cannot be made.
    chmod(&dir.0, 0o555);
    let result = ed.save_buffer(id);
    chmod(&dir.0, 0o755);
    // Root is not stopped by permissions; there is nothing to check then.
    if let Err(error) = result {
        assert_eq!(error.kind, FILE_ERROR);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "old");
        assert!(ed.buffer_modified(id));
    }
    assert_eq!(dir.names(), ["a.txt"]);

    // The target turned into a directory: the rename fails and the temporary file goes.
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    assert_eq!(ed.save_buffer(id).unwrap_err().kind, FILE_ERROR);
    assert_eq!(dir.names(), ["a.txt"]);
    assert!(std::fs::read_dir(&file).unwrap().next().is_none());
}

// spec: core/files#R2
#[cfg(unix)]
#[test]
fn real_fs_follows_a_link_and_recognises_the_file_behind_it() {
    let dir = TempDir::new("link");
    let (file, link) = (dir.path("real.txt"), dir.path("link.txt"));
    std::fs::write(&file, "text\n").unwrap();
    std::os::unix::fs::symlink(&file, &link).unwrap();

    let mut ed = example_config::editor();
    let id = ed.open_file(&link).unwrap();
    assert_eq!(ed.buffer_name(id), Some("link.txt"));
    assert_eq!(ed.open_file(&file).unwrap(), id, "one buffer per file");
    type_str(&mut ed, "more ");
    ed.save_buffer(id).unwrap();
    assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "more text\n");
    assert_eq!(dir.names(), ["link.txt", "real.txt"]);
}

/// Not a correctness check: how long a load of the largest file allowed holds up the
/// caller. `cargo test -p edom-core --release --test all -- --ignored --nocapture files::`.
#[test]
#[ignore = "timing, not a correctness check"]
fn load_time_by_file_size() {
    let dir = TempDir::new("timing");
    let line = "the quick brown fox jumps over the lazy dog, 0123456789\n";
    for mib in [1usize, 4, 8, 16, 32, 64] {
        let file = dir.path(&format!("{mib}.txt"));
        std::fs::write(&file, line.repeat(mib * 1024 * 1024 / line.len())).unwrap();
        let mut ed = example_config::editor();
        ed.set_max_file_size(u64::MAX);
        let mut times = Vec::new();
        for _ in 0..5 {
            let start = std::time::Instant::now();
            let id = ed.open_file(&file).unwrap();
            times.push(start.elapsed());
            ed.remove_buffer(id).unwrap();
        }
        times.sort();
        let id = ed.open_file(&file).unwrap();
        type_str(&mut ed, "x");
        let start = std::time::Instant::now();
        ed.save_buffer(id).unwrap();
        eprintln!(
            "{mib:>3} MiB: open median {:?} (min {:?}), save {:?}",
            times[2],
            times[0],
            start.elapsed()
        );
    }
}

/// An application opened from the Finder starts in `/`: a buffer with no file then starts
/// its prompts at home, not there.
// spec: core/files#R9
#[test]
fn started_in_the_root_the_default_directory_is_home() {
    let (mut ed, fs) = editor();
    fs.set_current_dir("/");
    let scratch = ed.current_buffer();
    assert_eq!(
        ed.default_directory(scratch),
        std::path::PathBuf::from("/home/me")
    );
    assert_eq!(keys(&mut ed, "C-x C-f"), ran("find-file"));
    assert_eq!(input(&ed), "~/");
}

/// `SPC b y` puts the whole buffer on the kill ring (and so the system clipboard).
#[test]
fn copy_whole_buffer_puts_all_the_text_on_the_kill_ring() {
    let (mut ed, _fs) = editor();
    ed.set_evil(true);
    let buffer = ed.current_buffer();
    ed.apply_ops(
        buffer,
        &[edom_core::Op::Insert {
            pos: 0,
            text: "one\ntwo\n".to_owned(),
        }],
        edom_core::TxnSource::Native,
        None,
    )
    .unwrap();
    for chord in "SPC b y".parse::<edom_core::KeySeq>().unwrap().chords() {
        ed.handle_key(*chord);
    }
    assert_eq!(
        ed.kill_ring().last().map(String::as_str),
        Some("one\ntwo\n")
    );
    assert_eq!(ed.message(), Some("Buffer copied to clipboard (2 lines)"));
}

/// A buffer a package names unsaved work is asked about as a file's buffer is, once it is
/// modified: by `kill-buffer` and before quitting.
// spec: core/files#R83
#[test]
fn a_buffer_named_unsaved_work_is_asked_about() {
    let (mut ed, _fs) = editor();
    let workspace = ed.current_workspace();
    let note = ed.create_text_node(workspace, "*note*", "").unwrap();
    ed.set_buffer_unsaved_work(note, true).unwrap();
    ed.switch_to_buffer(note).unwrap();
    // Unchanged, it is no loss.
    assert!(!ed.holds_unsaved_work(note));
    type_str(&mut ed, "words");
    assert!(ed.holds_unsaved_work(note));
    assert_eq!(keys(&mut ed, "C-x k RET"), ran("kill-buffer"));
    assert_eq!(
        ed.minibuffer().expect("a question").prompt(),
        "Buffer *note* modified; kill anyway? (yes or no) "
    );
    keys(&mut ed, "C-g");
    assert!(ed.buffer(note).is_some());
    ed.run_command("save-buffers-kill-terminal", None);
    assert_eq!(
        ed.minibuffer().expect("a question").prompt(),
        "1 buffer has unsaved changes; quit anyway? (yes or no) "
    );
    keys(&mut ed, "C-g");
    // Not named: it goes at once, as any buffer without a file.
    ed.set_buffer_unsaved_work(note, false).unwrap();
    assert_eq!(keys(&mut ed, "C-x k RET"), ran("kill-buffer"));
    assert!(ed.buffer(note).is_none());
}

/// A save that may not ask fails where `save-buffer` would ask, and writes nothing.
// spec: core/files#R82
#[test]
fn a_save_that_may_not_ask_fails_over_a_file_changed_on_disk() {
    let (mut ed, fs) = editor();
    find(&mut ed, "notes.txt");
    let notes = ed.current_buffer();
    type_str(&mut ed, "mine ");
    fs.advance(std::time::Duration::from_secs(2));
    fs.add_file("/home/me/proj/notes.txt", "theirs\n");
    let error = ed.save_buffer_unasked(notes).unwrap_err();
    assert_eq!(
        error.message,
        "notes.txt has changed since visited or saved"
    );
    assert!(ed.minibuffer().is_none());
    assert_eq!(
        fs.file("/home/me/proj/notes.txt").unwrap(),
        b"theirs\n".to_vec()
    );
    assert!(ed.buffer(notes).unwrap().is_modified());
}

/// A file's name becomes its buffer's cleaned: a right-to-left override or a line feed in a
/// repository's file name cannot make the mode line or buffer list say something else.
// spec: core/files#R67
#[test]
fn buffer_names_from_file_names_are_cleaned() {
    let (mut ed, fs) = editor();
    fs.add_file("/home/me/invoice\u{202E}fdp.exe", "x");
    fs.add_file("/home/me/two\nlines.txt", "y");
    let a = ed.visit_file("/home/me/invoice\u{202E}fdp.exe").unwrap();
    let b = ed.visit_file("/home/me/two\nlines.txt").unwrap();
    assert_eq!(name(&ed, a), "invoicefdp.exe");
    assert_eq!(name(&ed, b), "two lines.txt");
    // The visit keeps the real name.
    assert_eq!(
        ed.buffer_file(a),
        Some(Path::new("/home/me/invoice\u{202E}fdp.exe"))
    );
}

/// Visiting through a link whose target lies outside the directory says where saving goes.
// spec: core/files#R68
#[cfg(unix)]
#[test]
fn a_visit_through_a_link_out_of_its_directory_says_so() {
    let dir = std::env::temp_dir().join(format!("edom-files-link-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("repo/sub")).unwrap();
    std::fs::write(dir.join("rc"), "secret\n").unwrap();
    std::fs::write(dir.join("repo/sub/inner.txt"), "inner\n").unwrap();
    std::os::unix::fs::symlink(dir.join("rc"), dir.join("repo/notes.txt")).unwrap();
    std::os::unix::fs::symlink(dir.join("repo/sub/inner.txt"), dir.join("repo/near.txt")).unwrap();
    let mut ed = example_config::editor();
    ed.set_message("");
    ed.open_file(dir.join("repo/near.txt")).unwrap();
    assert!(
        !ed.message().unwrap_or("").contains("is a link"),
        "a link within the directory is not news: {:?}",
        ed.message()
    );
    ed.open_file(dir.join("repo/notes.txt")).unwrap();
    let said = ed.message().unwrap_or("").to_owned();
    assert!(said.contains("notes.txt is a link to"), "{said}");
    assert!(said.ends_with("/rc"), "{said}");
    let _ = std::fs::remove_dir_all(&dir);
}
