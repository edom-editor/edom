//! The undo tree shown (the visualizer, `C-x u`) and kept (a file's history saved when the
//! file is saved and read back when it is visited). See docs/design/decisions/undo-tree.md.

use edom_example_config as example_config;

use std::path::Path;
use std::sync::Arc;

use edom_core::{
    Editor, KeyChord, KeyOutcome, KeySeq, MemFs, TxnKind, UndoTree, UNDO_TREE_BUFFER,
    UNDO_TREE_NORMAL_LAYER,
};

/// Feed keys: a space-separated key sequence in protocol syntax.
fn keys(ed: &mut Editor, seq: &str) -> KeyOutcome {
    let seq: KeySeq = seq.parse().unwrap();
    let mut last = KeyOutcome::Pending;
    for chord in seq.chords() {
        last = ed.handle_key(*chord);
    }
    last
}

/// Type text, character by character.
fn type_str(ed: &mut Editor, text: &str) {
    for c in text.chars() {
        ed.handle_key(KeyChord::char(c));
    }
}

/// In evil's normal state: append `text` at the end of the line and go back to normal state:
/// one undo step.
fn append(ed: &mut Editor, text: &str) {
    keys(ed, "A");
    type_str(ed, text);
    keys(ed, "ESC");
}

fn ran(command: &str) -> KeyOutcome {
    KeyOutcome::Ran {
        command: command.to_owned(),
    }
}

fn clock() -> u64 {
    1_000_000
}

fn later() -> u64 {
    1_000_000 + 150
}

fn text_of(ed: &Editor, id: u64) -> String {
    ed.buffer(id).unwrap().text()
}

// ----- the visualizer --------------------------------------------------------------------------

/// `*scratch*` (buffer 1) with the history root, "hello", " world" undone, "!": two branches
/// below "hello".
fn branched() -> Editor {
    let mut ed = example_config::editor();
    ed.set_clock(clock);
    ed.set_evil(true);
    append(&mut ed, "hello");
    append(&mut ed, " world");
    keys(&mut ed, "u");
    append(&mut ed, "!");
    assert_eq!(ed.text(), "hello!");
    ed
}

// spec: core/transactions#R27, core/transactions#R28
#[test]
fn c_x_u_draws_the_tree_below_the_buffer() {
    let mut ed = branched();
    let windows = ed.window_count();
    assert_eq!(keys(&mut ed, "C-x u"), ran("undo-tree-visualize"));
    assert_eq!(ed.window_count(), windows + 1);
    let viz = ed.current_buffer();
    assert_eq!(ed.buffer_name(viz), Some(UNDO_TREE_BUFFER));
    assert_eq!(ed.undo_visualizer(), Some(viz));
    let text = text_of(&ed, viz);
    let tree: Vec<&str> = text.lines().take(5).collect();
    assert_eq!(
        tree,
        ["    o", "    |", "    o -0s", " /__ __\\", "o -0s   x -0s",],
        "{text}"
    );
    assert!(
        text.contains("Step 2 of the 3 in this buffer's history; 0 branches below"),
        "{text}"
    );
    assert!(
        text.contains("*scratch* +5: \"!\""),
        "the step's changes: {text}"
    );
    // Point is on the current step.
    let leaf = ed.buffer(viz).unwrap();
    assert_eq!(leaf.line_of(leaf.point()), 4);
    // The drawing is not a transaction, and the visualizer cannot be typed into.
    assert!(ed.log().iter().all(|txn| txn.buffer != viz));
    let found = ed.describe_key(&"j".parse().unwrap()).unwrap();
    assert_eq!(
        (found.command.as_str(), found.layer.as_str()),
        ("undo-tree-visualize-redo", UNDO_TREE_NORMAL_LAYER)
    );

    // `t` and `d` turn the timestamps and the changes off.
    keys(&mut ed, "t");
    keys(&mut ed, "d");
    let text = text_of(&ed, viz);
    assert_eq!(
        text.lines().take(5).collect::<Vec<_>>(),
        ["  o", "  |", "  o", " / \\", "o   x"],
        "{text}"
    );
    assert!(!text.contains("+5"), "{text}");
}

// spec: core/transactions#R29
#[test]
fn moving_in_the_visualizer_is_undo_and_redo() {
    let mut ed = branched();
    keys(&mut ed, "C-x u");
    let viz = ed.current_buffer();
    assert_eq!(keys(&mut ed, "k"), ran("undo-tree-visualize-undo"));
    assert_eq!(text_of(&ed, 1), "hello");
    assert!(text_of(&ed, viz).starts_with("    o\n    |\n    x"));
    // `h` chooses the older branch; `j` redoes along it.
    assert_eq!(
        keys(&mut ed, "h"),
        ran("undo-tree-visualize-switch-branch-left")
    );
    keys(&mut ed, "j");
    assert_eq!(text_of(&ed, 1), "hello world");
    keys(&mut ed, "k l j");
    assert_eq!(text_of(&ed, 1), "hello!");
    keys(&mut ed, "k k");
    assert_eq!(text_of(&ed, 1), "");
    assert_eq!(ed.undo_tree().current(), UndoTree::ROOT);
    keys(&mut ed, "k");
    assert_eq!(ed.message(), Some("No further undo information"));

    // RET goes to the step drawn at point.
    keys(&mut ed, "G");
    let leaf = ed.buffer(viz).unwrap();
    assert_eq!(leaf.line_of(leaf.point()), leaf.len_lines() - 1);
    keys(&mut ed, "g g 4 j 0");
    keys(&mut ed, "RET");
    assert_eq!(text_of(&ed, 1), "hello world");

    // An edit made elsewhere is drawn when the visualizer is next looked at.
    assert_eq!(keys(&mut ed, "q"), ran("undo-tree-visualizer-quit"));
    assert_eq!(ed.undo_visualizer(), None);
    assert!(
        ed.find_buffer(UNDO_TREE_BUFFER).is_none(),
        "its buffer goes"
    );
    assert_eq!(ed.window_count(), 1);
    assert_eq!(ed.current_buffer(), 1);
    assert_eq!(ed.text(), "hello world", "q keeps the state");
}

// spec: core/transactions#R30
#[test]
fn c_q_goes_back_to_where_the_visualizer_opened() {
    let mut ed = branched();
    keys(&mut ed, "C-x u");
    keys(&mut ed, "k k");
    assert_eq!(text_of(&ed, 1), "");
    assert_eq!(keys(&mut ed, "C-q"), ran("undo-tree-visualizer-abort"));
    assert_eq!(ed.current_buffer(), 1);
    assert_eq!(ed.text(), "hello!");
    // The undo and redo it took are in the one log, like any undo.
    assert!(ed
        .log()
        .iter()
        .any(|txn| matches!(txn.kind, TxnKind::Undo { .. })));
}

// spec: core/transactions#R29
#[test]
fn the_visualizer_follows_edits_made_while_it_is_open() {
    let mut ed = branched();
    keys(&mut ed, "C-x u");
    let viz = ed.current_buffer();
    // Back to the buffer's window, edit, and the drawing has a new step.
    keys(&mut ed, "M-k");
    assert_eq!(ed.current_buffer(), 1);
    append(&mut ed, "?");
    let text = text_of(&ed, viz);
    assert!(text.contains("Step 3 of the 4"), "{text}");
    // Timestamps are relative to now.
    ed.set_clock(later);
    keys(&mut ed, "M-j");
    keys(&mut ed, "t t");
    assert!(text_of(&ed, viz).contains("-2m"));
    // Commands of the visualizer refuse other buffers.
    keys(&mut ed, "M-k");
    let outcome = ed.run_command("undo-tree-visualize-undo", None);
    assert!(matches!(outcome, KeyOutcome::Failed { .. }), "{outcome:?}");
}

// ----- histories kept on disk -------------------------------------------------------------------

const DIR: &str = "/home/me/Library/Application Support/edom/undo-history";

fn editor(fs: &Arc<MemFs>) -> Editor {
    let mut ed = example_config::editor();
    ed.set_clock(clock);
    ed.set_file_system(fs.clone());
    ed.set_evil(true);
    ed.set_undo_history_dir(Some(DIR.into()));
    ed
}

fn files() -> Arc<MemFs> {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me/proj");
    fs.add_file("/home/me/proj/notes.txt", "alpha\n");
    fs.add_file("/home/me/proj/other.txt", "other\n");
    fs
}

fn history_files(fs: &MemFs) -> Vec<String> {
    fs.files()
        .into_iter()
        .filter(|p| p.starts_with(DIR))
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect()
}

/// No undo history is kept for a secret (P-10): an `.env`, a key, anything in `~/.ssh`.
/// One kept before is removed when the file is saved again, and `undo-history-purge`
/// removes one file's or all.
// spec: core/transactions#R34, core/transactions#R45
#[test]
fn secrets_keep_no_history_and_histories_can_be_purged() {
    let fs = files();
    fs.add_file("/home/me/proj/.env", "TOKEN=1\n");
    fs.add_file("/home/me/proj/tls.pem", "pem\n");
    fs.add_file("/home/me/.ssh/config", "Host x\n");
    let mut ed = editor(&fs);
    for path in [
        "/home/me/proj/.env",
        "/home/me/proj/tls.pem",
        "/home/me/.ssh/config",
    ] {
        // A history from before the deny list is removed by the next save.
        let old = ed.undo_history_file(Path::new(path)).unwrap();
        fs.add_file(&old, "(edom-undo-history)");
        ed.open_file(path).unwrap();
        append(&mut ed, " secret");
        keys(&mut ed, "C-x C-s");
        assert!(fs.file(&old).is_none(), "{path} has a history");
    }
    assert!(history_files(&fs).is_empty(), "{:?}", history_files(&fs));

    for path in ["/home/me/proj/notes.txt", "/home/me/proj/other.txt"] {
        ed.open_file(path).unwrap();
        append(&mut ed, "!");
        keys(&mut ed, "C-x C-s");
    }
    assert_eq!(history_files(&fs).len(), 2);
    ed.open_file("/home/me/proj/notes.txt").unwrap();
    ed.run_command("undo-history-purge", None);
    assert_eq!(
        ed.minibuffer().unwrap().prompt(),
        "Purge the saved undo history of file (or all): "
    );
    keys(&mut ed, "RET");
    assert_eq!(
        ed.message(),
        Some("Removed the saved undo history of ~/proj/notes.txt")
    );
    assert_eq!(history_files(&fs).len(), 1);
    let scratch = ed.find_buffer("*scratch*").unwrap();
    ed.switch_to_buffer(scratch).unwrap();
    ed.run_command("undo-history-purge", None);
    type_str(&mut ed, "all");
    keys(&mut ed, "RET");
    type_str(&mut ed, "yes");
    keys(&mut ed, "RET");
    assert_eq!(ed.message(), Some("Removed 1 saved undo histories"));
    assert!(history_files(&fs).is_empty());
}

// spec: core/transactions#R10, core/transactions#R33, core/transactions#R36, core/transactions#R39
// spec: core/transactions#R42, core/transactions#R43
#[test]
fn saving_a_file_keeps_its_history_and_visiting_it_brings_it_back() {
    let fs = files();
    let mut ed = editor(&fs);
    let notes = ed.open_file("/home/me/proj/notes.txt").unwrap();
    append(&mut ed, " one");
    append(&mut ed, " two");
    keys(&mut ed, "u");
    append(&mut ed, " three");
    // An edit of another file in the same workspace is not part of this file's history.
    ed.open_file("/home/me/proj/other.txt").unwrap();
    append(&mut ed, "!");
    ed.switch_to_buffer(notes).unwrap();
    keys(&mut ed, "C-x C-s");
    assert_eq!(
        fs.file("/home/me/proj/notes.txt").unwrap(),
        b"alpha one three\n"
    );
    let saved = history_files(&fs);
    assert_eq!(saved.len(), 1, "{saved:?}");
    assert!(saved[0].ends_with("-notes.txt.sexp"), "{saved:?}");
    let path = ed
        .undo_history_file(Path::new("/home/me/proj/notes.txt"))
        .unwrap();
    // It holds deleted text: only its owner may read it (security review F-08).
    assert_eq!(fs.mode(&path), Some(0o600));
    let text = String::from_utf8(fs.file(&path).unwrap()).unwrap();
    assert!(
        text.starts_with("(edom-undo-history\n (version 1)\n"),
        "{text}"
    );
    assert!(text.contains("(insert 5 \" \")"), "{text}");
    assert!(!text.contains("\"!\""), "the other file's edit: {text}");

    // A new run: the file opens with its history below whatever the workspace had.
    let mut ed = editor(&fs);
    let notes = ed.open_file("/home/me/proj/notes.txt").unwrap();
    assert_eq!(ed.message(), Some("Restored undo history"));
    assert_eq!(ed.text(), "alpha one three\n");
    assert!(!ed.buffer_modified(notes));
    assert!(ed
        .log()
        .iter()
        .any(|txn| txn.kind == TxnKind::Restored && txn.buffer == notes));
    keys(&mut ed, "u");
    assert_eq!(ed.text(), "alpha one\n");
    assert!(ed.buffer_modified(notes), "undone past what is saved");
    keys(&mut ed, "C-r");
    assert!(!ed.buffer_modified(notes), "back where it was saved");
    keys(&mut ed, "u u");
    assert_eq!(ed.text(), "alpha\n");
    keys(&mut ed, "u");
    assert_eq!(ed.text(), "alpha\n");
    assert_eq!(ed.message(), Some("No further undo information"));
    // The branch that was undone is still there.
    keys(&mut ed, "C-r");
    assert_eq!(ed.redo_branches().len(), 2);
    let older = ed.redo_branches()[0];
    assert!(ed.select_redo_branch(older));
    keys(&mut ed, "C-r");
    assert_eq!(ed.text(), "alpha one two\n");

    // Editing on and saving again writes the history with the new step; reading it back
    // a third time has all of it.
    append(&mut ed, " four");
    keys(&mut ed, "C-x C-s");
    let mut ed = editor(&fs);
    ed.open_file("/home/me/proj/notes.txt").unwrap();
    assert_eq!(ed.text(), "alpha one two four\n");
    keys(&mut ed, "u u u");
    assert_eq!(ed.text(), "alpha\n");
    keys(&mut ed, "C-r C-r");
    assert_eq!(
        ed.text(),
        "alpha one two\n",
        "redo follows the branch last taken"
    );
}

/// UT-0003: a reopened file's history goes into the buffer's own tree, from its root, and
/// files opened one after another in a workspace no longer stack their histories.
// spec: core/transactions#R42, core/transactions#R43
#[test]
fn reopened_files_each_get_their_history_back_in_their_own_tree() {
    let fs = files();
    let mut ed = editor(&fs);
    ed.open_file("/home/me/proj/notes.txt").unwrap();
    append(&mut ed, " one");
    keys(&mut ed, "C-x C-s");
    ed.open_file("/home/me/proj/other.txt").unwrap();
    append(&mut ed, " two");
    append(&mut ed, " three");
    keys(&mut ed, "C-x C-s");

    let mut ed = editor(&fs);
    let notes_again = ed.open_file("/home/me/proj/notes.txt").unwrap();
    let other_again = ed.open_file("/home/me/proj/other.txt").unwrap();
    assert_eq!(ed.current_buffer(), other_again);
    // The current buffer is the second file: its tree holds its two steps and nothing of
    // the first file's.
    assert_eq!(ed.undo_tree().len(), 3);
    assert_eq!(ed.undo_tree().depth(ed.undo_tree().current()), 2);
    keys(&mut ed, "C-x u");
    let viz = ed.current_buffer();
    assert!(
        text_of(&ed, viz).contains("Step 2 of the 2 in this buffer's history"),
        "{}",
        text_of(&ed, viz)
    );
    keys(&mut ed, "k");
    assert_eq!(text_of(&ed, other_again), "other two\n");
    keys(&mut ed, "q");
    keys(&mut ed, "u");
    assert_eq!(ed.text(), "other\n");
    keys(&mut ed, "u");
    assert_eq!(ed.message(), Some("No further undo information"));
    assert_eq!(text_of(&ed, notes_again), "alpha one\n", "untouched");

    ed.switch_to_buffer(notes_again).unwrap();
    assert_eq!(ed.undo_tree().len(), 2);
    keys(&mut ed, "u");
    assert_eq!(ed.text(), "alpha\n");
    keys(&mut ed, "u");
    assert_eq!(ed.message(), Some("No further undo information"));
}

// spec: core/transactions#R32, core/transactions#R41
#[test]
fn a_history_that_does_not_fit_the_file_is_passed_over() {
    let fs = files();
    let mut ed = editor(&fs);
    ed.open_file("/home/me/proj/notes.txt").unwrap();
    append(&mut ed, " one");
    keys(&mut ed, "C-x C-s");
    let path = ed
        .undo_history_file(Path::new("/home/me/proj/notes.txt"))
        .unwrap();
    let good = fs.file(&path).unwrap();

    // The file was changed by something else.
    fs.add_file("/home/me/proj/notes.txt", "alpha one, edited elsewhere\n");
    let mut ed = editor(&fs);
    ed.open_file("/home/me/proj/notes.txt").unwrap();
    assert_ne!(ed.message(), Some("Restored undo history"));
    keys(&mut ed, "u");
    assert_eq!(ed.text(), "alpha one, edited elsewhere\n");

    // A history whose changes do not apply, though the hash matches (written by hand).
    fs.add_file("/home/me/proj/notes.txt", "alpha one\n");
    let text = String::from_utf8(good.clone())
        .unwrap()
        .replace("(insert 6 \"o\")", "(insert 6 \"w\")");
    assert_ne!(text.as_bytes(), good.as_slice());
    fs.add_file(&path, text);
    let mut ed = editor(&fs);
    ed.open_file("/home/me/proj/notes.txt").unwrap();
    assert_ne!(ed.message(), Some("Restored undo history"));
    // Garbage, and a newer version, are passed over too.
    for text in ["(not a history", "(edom-undo-history (version 99))"] {
        fs.add_file(&path, text);
        let mut ed = editor(&fs);
        ed.open_file("/home/me/proj/notes.txt").unwrap();
        assert_ne!(ed.message(), Some("Restored undo history"));
    }
    // The good one is read.
    fs.add_file(&path, good);
    let mut ed = editor(&fs);
    ed.open_file("/home/me/proj/notes.txt").unwrap();
    assert_eq!(ed.message(), Some("Restored undo history"));
    keys(&mut ed, "u");
    assert_eq!(ed.text(), "alpha\n");

    // Without a history directory nothing is read or written.
    let mut ed = editor(&fs);
    ed.set_undo_history_dir(None);
    ed.open_file("/home/me/proj/notes.txt").unwrap();
    keys(&mut ed, "u");
    assert_eq!(ed.text(), "alpha one\n");
    append(&mut ed, "x");
    let before = history_files(&fs);
    keys(&mut ed, "C-x C-s");
    assert_eq!(history_files(&fs), before);
}

// spec: core/session#R7, core/transactions#R41
#[test]
fn a_session_restores_files_with_their_histories() {
    let fs = files();
    let mut ed = editor(&fs);
    ed.open_file("/home/me/proj/notes.txt").unwrap();
    append(&mut ed, " one");
    keys(&mut ed, "C-x C-s");
    let session = ed.session();

    let mut ed = editor(&fs);
    let notes = ed.restore_session(&session);
    assert!(notes.is_empty(), "{notes:?}");
    assert_eq!(ed.text(), "alpha one\n");
    keys(&mut ed, "u");
    assert_eq!(ed.text(), "alpha\n");
}

// spec: core/transactions#R44
#[test]
fn write_file_keeps_the_history_under_the_new_name() {
    let fs = files();
    let mut ed = editor(&fs);
    ed.open_file("/home/me/proj/notes.txt").unwrap();
    append(&mut ed, " one");
    keys(&mut ed, "C-x C-w");
    type_str(&mut ed, "copy.txt");
    keys(&mut ed, "RET");
    assert_eq!(fs.file("/home/me/proj/copy.txt").unwrap(), b"alpha one\n");
    let mut ed = editor(&fs);
    ed.open_file("/home/me/proj/copy.txt").unwrap();
    assert_eq!(ed.message(), Some("Restored undo history"));
    keys(&mut ed, "u");
    assert_eq!(ed.text(), "alpha\n");
}

/// A branch undone from is held to the limit too: once the tree is past the strong limit
/// its oldest steps go, whichever branch they are on, and the tree stays small.
#[test]
// spec: core/transactions#R46
fn branches_undone_from_count_toward_the_limit() {
    let mut ed = Editor::new();
    let id = ed.current_buffer();
    ed.set_setting("undo-limit", edom_core::Value::Int(4000))
        .unwrap();
    ed.set_setting("undo-strong-limit", edom_core::Value::Int(6000))
        .unwrap();
    let insert = |ed: &mut Editor, text: &str| {
        ed.apply_ops(
            id,
            &[edom_core::Op::Insert {
                pos: 0,
                text: text.to_owned(),
            }],
            edom_core::TxnSource::Native,
            None,
        )
        .unwrap();
    };
    // About 5,700 bytes of steps, all undone: a branch off the way to the current step.
    let chunk = "x".repeat(100);
    for _ in 0..25 {
        insert(&mut ed, &chunk);
    }
    while ed.undo() {}
    assert_eq!(ed.text(), "");
    assert_eq!(ed.undo_tree().len(), 26);
    // Small edits on a new branch pass the strong limit: the old branch's steps go.
    for _ in 0..10 {
        insert(&mut ed, "y");
    }
    assert_eq!(ed.text(), "y".repeat(10));
    let tree = ed.undo_tree();
    assert_eq!(
        tree.depth(tree.current()),
        10,
        "the way to the present is whole"
    );
    let off_the_way = tree.len() - 1 - 10;
    assert!(off_the_way < 25, "{off_the_way} steps kept off the way");
    let mut undone = 0;
    while ed.undo() {
        undone += 1;
    }
    assert_eq!(undone, 10);
    assert_eq!(ed.text(), "");
}

/// Past undo-strong-limit the oldest steps go, down to undo-limit, and undo stops where
/// they went (decision 0155).
// spec: core/transactions#R21, core/transactions#R23
#[test]
// spec: core/transactions#R46
fn the_oldest_undo_steps_go_past_the_strong_limit() {
    let mut ed = Editor::new();
    let id = ed.current_buffer();
    ed.set_setting("undo-limit", edom_core::Value::Int(4000))
        .unwrap();
    ed.set_setting("undo-strong-limit", edom_core::Value::Int(6000))
        .unwrap();
    let chunk = "x".repeat(100);
    for _ in 0..200 {
        ed.apply_ops(
            id,
            &[edom_core::Op::Insert {
                pos: 0,
                text: chunk.clone(),
            }],
            edom_core::TxnSource::Native,
            None,
        )
        .unwrap();
    }
    let mut undone = 0;
    while ed.undo() {
        undone += 1;
    }
    assert!((10..60).contains(&undone), "{undone} steps undone");
    assert_eq!(
        ed.text().len(),
        (200 - undone) * 100,
        "undo stops where steps went"
    );
    while ed.redo() {}
    assert_eq!(ed.text().len(), 200 * 100);
}

// spec: core/transactions#R53
#[test]
fn a_restored_history_counts_toward_the_limits() {
    let fs = files();
    let mut ed = editor(&fs);
    ed.open_file("/home/me/proj/notes.txt").unwrap();
    let chunk = "y".repeat(100);
    for _ in 0..60 {
        append(&mut ed, &chunk);
    }
    keys(&mut ed, "C-x C-s");
    // Each step is a hundred typed characters, about 13 kB as counted.
    // A new run whose limits the restored history passes: it is trimmed at the graft.
    let mut ed = editor(&fs);
    ed.set_setting("undo-limit", edom_core::Value::Int(40_000))
        .unwrap();
    ed.set_setting("undo-strong-limit", edom_core::Value::Int(60_000))
        .unwrap();
    ed.open_file("/home/me/proj/notes.txt").unwrap();
    let mut undone = 0;
    while ed.undo() {
        undone += 1;
    }
    assert!(
        undone < 60,
        "{undone} steps undone: the history was not counted"
    );
    assert!(undone > 0);
}

// spec: core/transactions#R54
#[test]
fn a_transaction_larger_than_the_limit_is_discarded_with_a_message() {
    let mut ed = Editor::new();
    let id = ed.current_buffer();
    ed.set_setting("undo-limit", edom_core::Value::Int(1000))
        .unwrap();
    ed.set_setting("undo-strong-limit", edom_core::Value::Int(1500))
        .unwrap();
    ed.apply_ops(
        id,
        &[edom_core::Op::Insert {
            pos: 0,
            text: "z".repeat(5000),
        }],
        edom_core::TxnSource::Native,
        None,
    )
    .unwrap();
    // Kept until the next trim, which the next transaction starts.
    ed.apply_ops(
        id,
        &[edom_core::Op::Insert {
            pos: 0,
            text: "a".into(),
        }],
        edom_core::TxnSource::Native,
        None,
    )
    .unwrap();
    let said = ed.message().unwrap_or("").to_owned();
    assert!(
        said.starts_with("Undo information for *scratch* discarded: it took "),
        "{said:?}"
    );
}

/// With the history writer on (the owner's run), a purge right after a save is not undone
/// by the save's history being written afterwards.
// spec: core/transactions#R68
#[test]
fn a_purge_after_a_save_is_not_undone_by_the_writer() {
    let fs = files();
    let mut ed = editor(&fs);
    ed.set_undo_history_writer(true);
    let id = ed.open_file("notes.txt").unwrap();
    for _ in 0..50 {
        ed.apply_ops(
            id,
            &[edom_core::Op::Insert {
                pos: 0,
                text: "secret ".into(),
            }],
            edom_core::TxnSource::Native,
            None,
        )
        .unwrap();
        ed.save_buffer(id).unwrap();
        assert!(ed
            .undo_history_purge(Path::new("/home/me/proj/notes.txt"))
            .is_ok());
        ed.undo_history_flush();
        assert!(history_files(&fs).is_empty(), "{:?}", history_files(&fs));
        ed.set_undo_history_writer(true);
    }
}
