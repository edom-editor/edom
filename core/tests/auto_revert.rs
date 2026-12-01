//! Files that change on disk (FILES-0016): auto-revert, the question before editing a buffer
//! whose file changed, the question before saving over it, deleted files. Driven through
//! `Editor::handle_key` against the in-memory file system, whose clock is the test's: the
//! checks run with `Editor::auto_revert_check_now`, so nothing waits for the watcher's
//! interval.

use edom_example_config as example_config;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_core::{
    BufferId, DiskState, Editor, Effect, KeyChord, KeyOutcome, KeySeq, MemFs, TxnSource, Value,
    AUTO_REVERT_INTERVAL, GLOBAL_AUTO_REVERT_MODE, SUPERSESSION_QUESTION,
};

const NOTES: &str = "/home/me/proj/notes.txt";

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

/// An editor over an in-memory file system with `notes.txt` open ("alpha\nbeta\n").
fn editor() -> (Editor, Arc<MemFs>, BufferId) {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me/proj");
    fs.add_file(NOTES, "alpha\nbeta\n");
    let mut ed = example_config::editor();
    ed.set_file_system(fs.clone());
    let id = ed.open_file(NOTES).unwrap();
    (ed, fs, id)
}

fn disk(fs: &MemFs) -> String {
    String::from_utf8(fs.file(NOTES).unwrap()).unwrap()
}

fn segments(ed: &Editor, id: BufferId) -> Vec<String> {
    ed.mode_line_segments(id)
        .into_iter()
        .map(|s| s.text.text)
        .collect()
}

// spec: core/files#R36, core/transactions#R7
#[test]
fn an_unmodified_buffer_is_reverted_as_one_step_undo_takes_back() {
    let (mut ed, fs, id) = editor();
    assert!(ed.global_auto_revert_mode(), "on by default");
    assert!(ed.auto_reverts(id));
    assert!(!ed.auto_revert_check_now(), "nothing changed yet");

    fs.add_file(NOTES, "alpha\nbeta\ngamma\n");
    let steps = ed.undo_tree().len();
    assert!(ed.auto_revert_check_now());
    assert_eq!(ed.text(), "alpha\nbeta\ngamma\n");
    assert_eq!(ed.message(), Some("Reverted buffer notes.txt"));
    assert!(!ed.buffer_modified(id));
    assert_eq!(ed.buffer_disk_state(id), DiskState::InStep);
    assert_eq!(ed.undo_tree().len(), steps + 1);
    let txn = ed.log().last().unwrap();
    assert_eq!((txn.buffer, txn.source), (id, TxnSource::Disk));

    // Undo goes back to the text before the revert; the buffer is modified then, and the
    // watcher leaves it so: the file has not changed again.
    assert!(ed.undo());
    assert_eq!(ed.text(), "alpha\nbeta\n");
    assert!(ed.buffer_modified(id));
    assert!(!ed.auto_revert_check_now());
    assert_eq!(ed.text(), "alpha\nbeta\n");
}

/// An auto-revert keeps the buffer's ranges (diagnostics, the Lisp's overlays): one in the
/// part that did not change stays on its text, one in the part replaced keeps its lines
/// and columns, as point does.
// spec: core/text#R7a
#[test]
fn an_auto_revert_keeps_diagnostics_and_overlays() {
    let fs = Arc::new(MemFs::new());
    fs.add_file("/p/a.txt", "one\ntwo\nthree\n");
    let mut ed = example_config::editor();
    ed.set_file_system(fs.clone());
    let id = ed.open_file("/p/a.txt").unwrap();
    // "three", kept; "two", in the part that changes.
    let kept = ed
        .add_range(id, 8, 13, "lsp", Some("error"), Value::nil())
        .unwrap();
    let inside = ed
        .add_range(id, 4, 7, "lisp-overlay", None, Value::nil())
        .unwrap();
    fs.add_file("/p/a.txt", "one\nTWO\nthree\n");
    ed.auto_revert_check_now();
    assert_eq!(ed.text(), "one\nTWO\nthree\n");
    let at = |ed: &Editor, range| {
        ed.ranges(id)
            .iter()
            .find(|r| r.id == range)
            .map(|r| (r.start, r.end))
    };
    let (start, end) = at(&ed, kept).expect("the diagnostic is kept");
    assert_eq!(&ed.text()[start..end], "three");
    let (start, end) = at(&ed, inside).expect("the overlay is kept");
    assert_eq!(&ed.text()[start..end], "TWO", "its line and columns");
}

// spec: core/files#R24
#[test]
fn point_keeps_its_text_or_its_line_and_column() {
    let fs = Arc::new(MemFs::new());
    fs.add_file("/p/a.txt", "one\ntwo\nthree\n");
    let mut ed = example_config::editor();
    ed.set_file_system(fs.clone());
    let id = ed.open_file("/p/a.txt").unwrap();

    // In the part that did not change, point stays at its text: a line added above moves it.
    ed.set_point(id, 9).unwrap(); // the "h" of "three"
    fs.add_file("/p/a.txt", "zero\none\ntwo\nthree\n");
    ed.auto_revert_check_now();
    assert_eq!(ed.point(), 14);
    assert_eq!(ed.text().chars().nth(14), Some('h'));

    // In the part that changed, point keeps its line and column, as near as the line allows.
    ed.set_point(id, 6).unwrap(); // line 1, column 1
    fs.add_file("/p/a.txt", "a much longer first line\nX\nY\nZ\n");
    ed.auto_revert_check_now();
    assert_eq!(ed.text(), "a much longer first line\nX\nY\nZ\n");
    assert_eq!(ed.point(), 26, "line 1, column 1");
}

// spec: core/files#R24
#[test]
fn another_windows_first_line_stays_on_its_text() {
    let fs = Arc::new(MemFs::new());
    fs.add_file("/p/a.txt", "one\ntwo\nthree\nfour\n");
    let mut ed = example_config::editor();
    ed.set_file_system(fs.clone());
    let id = ed.open_file("/p/a.txt").unwrap();
    ed.run_command("split-window-below", None);
    let selected = ed.selected_window();
    let other = *ed.windows().iter().find(|w| **w != selected).unwrap();
    // The other window shows two lines from "three", point in them.
    ed.set_window_size(other, 2, 80).unwrap();
    ed.set_window_point(other, 9).unwrap();
    ed.set_window_start(other, 8).unwrap(); // "three"
    assert_eq!(ed.window_start(other), Some(8));
    fs.add_file("/p/a.txt", "zero\none\ntwo\nthree\nfour\n");
    ed.auto_revert_check_now();
    assert_eq!(ed.text(), "zero\none\ntwo\nthree\nfour\n");
    assert_eq!(ed.window_start(other), Some(13), "still on three");
    assert_eq!(ed.window_point(other), Some(14));
    assert!(!ed.buffer_modified(id));
}

// spec: core/files#R36, core/files#R37, engine/faces-themes#R55
#[test]
fn a_modified_buffer_is_kept_and_its_first_edit_asks() {
    let (mut ed, fs, id) = editor();
    type_str(&mut ed, "x");
    fs.add_file(NOTES, "alpha\nbeta\ngamma\n");
    assert!(ed.auto_revert_check_now());
    assert_eq!(ed.text(), "xalpha\nbeta\n", "unsaved changes are kept");
    assert_eq!(ed.buffer_disk_state(id), DiskState::Changed);
    assert!(segments(&ed, id).contains(&"changed on disk".to_owned()));

    // Moving does not ask; the first edit does, and n leaves the buffer as it is.
    assert_eq!(keys(&mut ed, "C-f"), ran("forward-char"));
    assert_eq!(
        ed.handle_key(KeyChord::char('z')),
        ran(SUPERSESSION_QUESTION)
    );
    assert_eq!(
        ed.message(),
        Some("notes.txt changed on disk; really edit the buffer? (y, n, r) ")
    );
    assert_eq!(ed.text(), "xalpha\nbeta\n");
    assert_eq!(
        ed.handle_key(KeyChord::char('n')),
        ran(SUPERSESSION_QUESTION)
    );
    assert_eq!(ed.message(), Some("File changed on disk"));
    assert_eq!(ed.text(), "xalpha\nbeta\n");

    // Asked again; another key asks again; y runs the edit held back.
    ed.handle_key(KeyChord::char('z'));
    ed.handle_key(KeyChord::char('q'));
    assert!(ed.message().unwrap().starts_with("Please type y, n or r."));
    assert_eq!(ed.text(), "xalpha\nbeta\n");
    assert_eq!(
        ed.handle_key(KeyChord::char('y')),
        ran("self-insert-command")
    );
    assert_eq!(ed.text(), "xazlpha\nbeta\n");
    // Not asked again about the same change.
    type_str(&mut ed, "w");
    assert_eq!(ed.text(), "xazwlpha\nbeta\n");
}

#[test]
// spec: core/files#R50
fn a_command_lisp_runs_is_not_held_by_the_question() {
    let (mut ed, fs, id) = editor();
    type_str(&mut ed, "x");
    fs.add_file(NOTES, "alpha\nbeta\ngamma\n");
    assert!(ed.auto_revert_check_now());
    assert_eq!(ed.buffer_disk_state(id), DiskState::Changed);
    // A Lisp command's `run-command` of an editing command runs it, without the question.
    let outcome = ed.run_command_for_invoke(
        7,
        ("my-lisp-edit", Effect::Reversible),
        id,
        "delete-char",
        None,
        Vec::new(),
    );
    assert!(matches!(outcome, Ok(None)));
    assert_eq!(ed.text(), "xlpha\nbeta\n");
    assert_ne!(
        ed.message(),
        Some("notes.txt changed on disk; really edit the buffer? (y, n, r) ")
    );
    // The owner's own edit is still asked about.
    assert_eq!(
        ed.handle_key(KeyChord::char('z')),
        ran(SUPERSESSION_QUESTION)
    );
}

#[test]
// spec: core/files#R36, core/files#R52
fn a_file_grown_past_the_size_limit_is_said_to_be_too_large() {
    let (mut ed, fs, id) = editor();
    ed.set_max_file_size(1024 * 1024);
    fs.add_file(NOTES, "x".repeat(2 * 1024 * 1024));
    assert!(ed.auto_revert_check_now());
    assert_eq!(ed.text(), "alpha\nbeta\n", "the buffer is left as it was");
    assert_eq!(
        ed.message(),
        Some(
            "notes.txt changed on disk and was not read again: it is 2.0 MiB and exceeds the \
             limit of 1.0 MiB for opening a file"
        )
    );
    assert_eq!(ed.buffer_disk_state(id), DiskState::Changed);
}

// spec: core/files#R37
#[test]
fn r_reverts_from_the_file_and_undo_brings_the_changes_back() {
    let (mut ed, fs, id) = editor();
    type_str(&mut ed, "x");
    fs.add_file(NOTES, "theirs\n");
    ed.auto_revert_check_now();
    ed.handle_key(KeyChord::char('y'));
    assert_eq!(ed.handle_key(KeyChord::char('r')), ran("revert-buffer"));
    assert_eq!(ed.text(), "theirs\n");
    assert!(!ed.buffer_modified(id));
    assert_eq!(ed.buffer_disk_state(id), DiskState::InStep);
    assert!(ed.undo());
    assert_eq!(ed.text(), "xalpha\nbeta\n");
}

// spec: core/files#R38
#[test]
fn a_buffer_whose_changes_are_undone_is_reverted_at_the_next_check() {
    let (mut ed, fs, id) = editor();
    type_str(&mut ed, "x");
    fs.add_file(NOTES, "theirs\n");
    ed.auto_revert_check_now();
    assert_eq!(ed.buffer_disk_state(id), DiskState::Changed);
    assert!(ed.undo());
    assert!(!ed.buffer_modified(id));
    assert!(ed.auto_revert_check_now());
    assert_eq!(ed.text(), "theirs\n");
    assert_eq!(ed.buffer_disk_state(id), DiskState::InStep);
}

// spec: core/files#R16
#[test]
fn saving_over_a_file_changed_on_disk_asks() {
    let (mut ed, fs, id) = editor();
    type_str(&mut ed, "x");
    // No check has seen it: the save looks for itself.
    fs.add_file(NOTES, "theirs\n");
    assert_eq!(keys(&mut ed, "C-x C-s"), ran("save-buffer"));
    assert!(ed.minibuffer().is_some());
    let prompt = ed.minibuffer().unwrap().prompt().to_owned();
    assert_eq!(
        prompt,
        "notes.txt has changed since visited or saved. Save anyway? (yes or no) "
    );
    type_str(&mut ed, "no");
    keys(&mut ed, "RET");
    assert_eq!(disk(&fs), "theirs\n");
    assert!(ed.buffer_modified(id));

    keys(&mut ed, "C-x C-s");
    type_str(&mut ed, "yes");
    keys(&mut ed, "RET");
    assert_eq!(disk(&fs), "xalpha\nbeta\n");
    assert!(!ed.buffer_modified(id));

    // A file nobody else wrote is saved without a question.
    type_str(&mut ed, "y");
    keys(&mut ed, "C-x C-s");
    assert!(ed.minibuffer().is_none());
    assert_eq!(disk(&fs), "xyalpha\nbeta\n");
}

/// The restart's save-all asks nothing, so it leaves a file another program changed as it
/// is and says so: the restart then does not happen and the owner decides.
// spec: core/files#R22, shell/app#R99
#[test]
fn saving_every_buffer_without_questions_does_not_write_over_a_changed_file() {
    let (mut ed, fs, id) = editor();
    let other = "/home/me/proj/other.txt";
    fs.add_file(other, "one\n");
    let other_id = ed.open_file(other).unwrap();
    ed.switch_to_buffer(other_id).unwrap();
    type_str(&mut ed, "x");
    ed.switch_to_buffer(id).unwrap();
    type_str(&mut ed, "x");
    fs.add_file(NOTES, "theirs\n");
    let failed = ed.save_all_file_buffers();
    assert_eq!(
        failed,
        ["notes.txt: changed on disk since visited; not written over"]
    );
    assert_eq!(disk(&fs), "theirs\n");
    assert!(ed.buffer_modified(id));
    // The other buffer was saved all the same.
    assert_eq!(
        String::from_utf8(fs.file(other).unwrap()).unwrap(),
        "xone\n"
    );
    assert!(!ed.buffer_modified(other_id));
}

// spec: core/files#R34, core/files#R35
#[test]
fn edoms_own_save_is_not_a_change_even_in_the_same_tick() {
    let (mut ed, fs, id) = editor();
    // Every write has the same modification time, as on a file system of whole seconds.
    fs.freeze_clock(true);
    type_str(&mut ed, "x");
    keys(&mut ed, "C-x C-s");
    let steps = ed.undo_tree().len();
    let said = ed.message().map(str::to_owned);
    assert!(!ed.auto_revert_check_now());
    assert_eq!(ed.undo_tree().len(), steps);
    assert_eq!(ed.message().map(str::to_owned), said);
    assert_eq!(ed.buffer_disk_state(id), DiskState::InStep);

    // Someone else's write of as many bytes in the same tick: the stat is the same, the
    // content is not.
    fs.add_file(NOTES, "yalpha\nbeta\n");
    assert!(ed.auto_revert_check_now());
    assert_eq!(ed.text(), "yalpha\nbeta\n");
}

// spec: core/files#R34, core/files#R35
#[test]
fn a_file_touched_but_not_changed_is_no_change() {
    let (mut ed, fs, id) = editor();
    type_str(&mut ed, "x");
    fs.advance(Duration::from_secs(60));
    assert!(fs.set_modified_ns(NOTES, fs.now_ns()));
    ed.auto_revert_check_now();
    assert_eq!(ed.buffer_disk_state(id), DiskState::InStep);
    type_str(&mut ed, "y");
    assert_eq!(ed.text(), "xyalpha\nbeta\n", "no question");
    keys(&mut ed, "C-x C-s");
    assert!(ed.minibuffer().is_none(), "no question");
}

// spec: core/files#R15, core/files#R41
#[test]
fn a_deleted_file_keeps_its_buffer_and_the_save_writes_it_again() {
    let (mut ed, fs, id) = editor();
    fs.remove(NOTES);
    assert!(ed.auto_revert_check_now());
    assert_eq!(ed.text(), "alpha\nbeta\n");
    assert_eq!(ed.buffer_disk_state(id), DiskState::Deleted);
    assert!(segments(&ed, id).contains(&"deleted".to_owned()));
    // Typing asks nothing.
    type_str(&mut ed, "x");
    assert_eq!(ed.text(), "xalpha\nbeta\n");
    assert!(ed.undo());
    assert!(!ed.buffer_modified(id));

    // The buffer is unmodified, and saving it writes the file again.
    assert_eq!(keys(&mut ed, "C-x C-s"), ran("save-buffer"));
    assert_eq!(disk(&fs), "alpha\nbeta\n");
    assert_eq!(ed.buffer_disk_state(id), DiskState::InStep);
    assert!(!segments(&ed, id).contains(&"deleted".to_owned()));

    // A file that comes back is a file that changed.
    fs.remove(NOTES);
    ed.auto_revert_check_now();
    fs.add_file(NOTES, "back\n");
    assert!(ed.auto_revert_check_now());
    assert_eq!(ed.text(), "back\n");
    assert_eq!(ed.buffer_disk_state(id), DiskState::InStep);

    // One put back as it was is the buffer's text: nothing is reverted.
    fs.remove(NOTES);
    ed.auto_revert_check_now();
    fs.add_file(NOTES, "back\n");
    let steps = ed.undo_tree().len();
    ed.auto_revert_check_now();
    assert_eq!(ed.undo_tree().len(), steps);
    assert_eq!(ed.buffer_disk_state(id), DiskState::InStep);
}

// spec: core/files#R33
#[test]
fn the_modes_turn_it_off_and_on() {
    let (mut ed, fs, id) = editor();
    assert_eq!(
        ed.setting_value(GLOBAL_AUTO_REVERT_MODE),
        Some(Value::Bool(true))
    );
    // (global-auto-revert-mode -1)
    ed.run_command(GLOBAL_AUTO_REVERT_MODE, Some(-1));
    assert!(!ed.global_auto_revert_mode());
    assert!(!ed.auto_reverts(id));
    fs.add_file(NOTES, "theirs\n");
    assert!(!ed.auto_revert_check_now());
    assert_eq!(ed.text(), "alpha\nbeta\n");

    // auto-revert-mode in the buffer.
    assert_eq!(
        ed.run_command("auto-revert-mode", Some(1)),
        ran("auto-revert-mode")
    );
    assert!(ed.auto_revert_mode(id));
    assert!(ed.auto_revert_check_now());
    assert_eq!(ed.text(), "theirs\n");

    // The setting is the mode.
    ed.run_command("auto-revert-mode", Some(-1));
    ed.set_setting(GLOBAL_AUTO_REVERT_MODE, Value::Bool(true))
        .unwrap();
    assert!(ed.global_auto_revert_mode());
    fs.add_file(NOTES, "again\n");
    assert!(ed.auto_revert_check_now());
    assert_eq!(ed.text(), "again\n");
}

#[test]
fn the_interval_is_a_number_of_seconds() {
    let (mut ed, _fs, _id) = editor();
    assert_eq!(ed.auto_revert_interval(), Duration::from_secs(1));
    ed.set_setting(AUTO_REVERT_INTERVAL, Value::Str("0.5".into()))
        .unwrap();
    assert_eq!(ed.auto_revert_interval(), Duration::from_millis(500));
    assert!(ed.set_setting(AUTO_REVERT_INTERVAL, Value::Int(0)).is_err());
    assert_eq!(ed.auto_revert_interval(), Duration::from_millis(500));
}

// spec: core/files#R33
#[test]
fn buffers_without_a_file_are_not_watched() {
    let (mut ed, _fs, id) = editor();
    let other = ed.create_buffer("other");
    assert!(!ed.auto_reverts(other));
    keys(&mut ed, "C-h m");
    for buffer in ed.buffers() {
        let visits = ed.buffer_file(buffer).is_some();
        assert_eq!(
            ed.auto_reverts(buffer),
            visits,
            "{:?}",
            ed.buffer_name(buffer)
        );
    }
    assert!(ed.auto_reverts(id));
}

// spec: core/transactions#R35
#[test]
fn the_undo_history_kept_follows_the_revert() {
    let (mut ed, fs, id) = editor();
    ed.set_undo_history_dir(Some(PathBuf::from("/home/me/.undo")));
    type_str(&mut ed, "x");
    keys(&mut ed, "C-x C-s");
    fs.add_file(NOTES, "theirs\n");
    assert!(ed.auto_revert_check_now());
    assert_eq!(ed.text(), "theirs\n");

    // Visited again, the file gets its history back, the revert in it.
    ed.remove_buffer(id).unwrap();
    let id = ed.open_file(NOTES).unwrap();
    assert_eq!(ed.message(), Some("Restored undo history"));
    assert_eq!(ed.text(), "theirs\n");
    assert!(ed.undo());
    assert_eq!(ed.text(), "xalpha\nbeta\n");
    assert!(ed.buffer_modified(id));
}

// spec: core/files#R34
#[test]
fn the_watcher_thread_wakes_the_editor_when_a_file_changes() {
    let (mut ed, fs, _id) = editor();
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    ed.set_background_waker(Arc::new(move || {
        let _ = tx.send(());
    }));
    ed.set_setting(AUTO_REVERT_INTERVAL, Value::Str("0.1".into()))
        .unwrap();
    // The first poll hands the watcher its list and starts it.
    ed.poll_background();
    fs.add_file(NOTES, "theirs\n");
    let started = Instant::now();
    while ed.text() != "theirs\n" && started.elapsed() < Duration::from_secs(20) {
        let _ = rx.recv_timeout(Duration::from_millis(200));
        ed.poll_background();
    }
    assert_eq!(ed.text(), "theirs\n");
    assert_eq!(ed.message(), Some("Reverted buffer notes.txt"));
}

/// What a look at 100 visited files costs on the real file system, files old enough to be
/// settled (one `stat` each, nothing read). Recorded in docs/design/measurements.md.
#[test]
#[ignore = "a measurement: cargo test -p edom-core --test auto_revert -- --ignored --nocapture"]
fn measure_a_look_at_a_hundred_files() {
    let dir = std::env::temp_dir().join(format!("edom-auto-revert-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut ed = Editor::new();
    let an_hour_ago = std::time::SystemTime::now() - Duration::from_secs(3600);
    for n in 0..100 {
        let path = dir.join(format!("f{n}.txt"));
        std::fs::write(&path, format!("file {n}\n").repeat(100)).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(an_hour_ago)
            .unwrap();
        ed.visit_file(&path).unwrap();
    }
    ed.auto_revert_check_now();
    let mut times: Vec<Duration> = (0..50)
        .map(|_| {
            let started = Instant::now();
            assert!(!ed.auto_revert_check_now());
            started.elapsed()
        })
        .collect();
    times.sort();
    println!(
        "a look at 100 files: median {:?}, max {:?}",
        times[times.len() / 2],
        times[times.len() - 1]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ----- saves written off the editor's thread (FILES-0020) -------------------------------------

// spec: core/files#R19, core/files#R20
#[test]
fn a_save_in_the_background_is_saved_when_written_and_not_taken_for_a_change() {
    let (mut ed, fs, id) = editor();
    ed.set_save_writer(true);
    type_str(&mut ed, "x");
    assert_eq!(keys(&mut ed, "C-x C-s"), ran("save-buffer"));
    // Handed over: modified until the write is reported.
    assert!(ed.save_writing(id));
    assert!(ed.buffer_modified(id));
    // Typed while it is written: the save is of the text before.
    type_str(&mut ed, "y");
    // Whether or not the file is written yet, the watcher sees no one else's change.
    ed.auto_revert_check_now();
    assert_eq!(ed.buffer_disk_state(id), DiskState::InStep);
    assert!(ed.minibuffer().is_none());
    ed.saves_wait().unwrap();
    assert!(!ed.save_writing(id));
    assert_eq!(disk(&fs), "xalpha\nbeta\n");
    assert!(
        ed.buffer_modified(id),
        "edited after the text was handed over"
    );
    assert!(ed.message().unwrap_or("").starts_with("Wrote "));
    // What is on disk is the buffer's own save.
    assert!(!ed.auto_revert_check_now());
    assert_eq!(ed.buffer_disk_state(id), DiskState::InStep);
    assert_eq!(ed.text(), "xyalpha\nbeta\n");

    // Two saves in a row: the second does not ask about the first's write.
    assert_eq!(keys(&mut ed, "C-x C-s"), ran("save-buffer"));
    type_str(&mut ed, "z");
    assert_eq!(keys(&mut ed, "C-x C-s"), ran("save-buffer"));
    assert!(ed.minibuffer().is_none(), "no question about its own save");
    ed.saves_wait().unwrap();
    assert_eq!(disk(&fs), "xyzalpha\nbeta\n");
    assert!(!ed.buffer_modified(id));

    // Someone else's change is still asked about.
    fs.add_file(NOTES, "theirs\n");
    type_str(&mut ed, "w");
    assert_eq!(keys(&mut ed, "C-x C-s"), ran("save-buffer"));
    assert!(ed.minibuffer().is_some(), "their write is asked about");
}

// spec: core/files#R19, core/files#R20
#[test]
fn a_save_in_the_background_that_fails_leaves_the_buffer_modified() {
    let (mut ed, fs, id) = editor();
    ed.set_save_writer(true);
    type_str(&mut ed, "x");
    fs.fail(
        edom_core::fs::MemOp::Rename,
        edom_core::FsErrorKind::PermissionDenied,
    );
    assert_eq!(keys(&mut ed, "C-x C-s"), ran("save-buffer"));
    ed.saves_wait().unwrap();
    assert!(ed.buffer_modified(id));
    assert_eq!(disk(&fs), "alpha\nbeta\n");
    assert!(ed.message().unwrap_or("").contains("failed"));
}

// spec: core/files#R19, core/files#R20, shell/app#R46
#[test]
fn a_quit_waits_for_the_saves_being_written() {
    let (mut ed, fs, id) = editor();
    ed.set_save_writer(true);
    type_str(&mut ed, "x");
    keys(&mut ed, "C-x C-s");
    // save-buffers-kill-terminal finds nothing unsaved once the save is written.
    assert_eq!(keys(&mut ed, "C-x C-c"), ran("save-buffers-kill-terminal"));
    assert!(ed.minibuffer().is_none());
    assert!(ed.take_requests().quit);
    assert!(!ed.buffer_modified(id));
    assert_eq!(disk(&fs), "xalpha\nbeta\n");
}

/// What a `:w` costs the editor's thread, a buffer of 5,000 undo steps saved with its
/// undo history, on the real file system: written there (the old way) and handed to the
/// save writer. Recorded in docs/design/measurements.md.
#[test]
#[ignore = "a measurement: cargo test -p edom-core --test all --release -- --ignored --nocapture measure_editor_thread"]
fn measure_editor_thread_time_per_save() {
    let dir = std::env::temp_dir().join(format!("edom-saves-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("history")).unwrap();
    for background in [false, true] {
        let mut ed = Editor::new();
        ed.set_undo_history_dir(Some(dir.join("history")));
        let path = dir.join(format!("file-{background}.txt"));
        std::fs::write(&path, "line of text\n".repeat(20_000)).unwrap();
        let id = ed.open_file(&path).unwrap();
        for i in 0..5_000 {
            ed.apply_ops(
                id,
                &[edom_core::Op::Insert {
                    pos: (i * 7) as u64,
                    text: "x".into(),
                }],
                TxnSource::Native,
                None,
            )
            .unwrap();
        }
        // As in the owner's run: undo histories by their thread (FILES-0019).
        ed.set_undo_history_writer(true);
        ed.set_save_writer(background);
        let mut times = Vec::new();
        for i in 0..20 {
            ed.apply_ops(
                id,
                &[edom_core::Op::Insert {
                    pos: i,
                    text: "y".into(),
                }],
                TxnSource::Native,
                None,
            )
            .unwrap();
            let started = Instant::now();
            ed.save_buffer_in_background(id).unwrap();
            times.push(started.elapsed());
            // The next save starts with nothing in flight.
            ed.saves_wait().unwrap();
        }
        ed.undo_history_flush();
        times.sort();
        println!(
            "a save of 260 KB with 5,000 undo steps, {}: median {:?}, max {:?}",
            if background {
                "handed to the save writer"
            } else {
                "written on the editor's thread"
            },
            times[times.len() / 2],
            times[times.len() - 1]
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// What the keeper package of the next test heard: each change handed to it.
static HEARD: std::sync::Mutex<Vec<(BufferId, Option<String>)>> = std::sync::Mutex::new(Vec::new());
/// Whether the keeper keeps the buffers it is asked about in step itself.
static KEEPS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// A file a package keeps in step itself is watched for it whatever the modes, and what
/// changes on disk is handed to it, never reverted or asked about (decision 0196).
// spec: core/files#R43, core/files#R98
#[test]
fn a_file_a_package_keeps_in_step_is_watched_for_it_and_its_changes_handed_over() {
    use edom_core::package::{event, service, Manifest, NativePackage, Power};
    use std::sync::atomic::Ordering;
    let (mut ed, fs, id) = editor();
    ed.register_package(NativePackage {
        manifest: || {
            Manifest::new("keeper", "1", "Keeps files in step itself")
                .power(Power::service("watches-file"))
        },
        enable: Arc::new(|ed: &mut Editor| {
            ed.provide::<service::WatchesFile>(Arc::new(|_: &Editor, _| {
                KEEPS.load(Ordering::SeqCst)
            }))?;
            ed.add_hook::<event::FileChangedOnDisk>(Arc::new(
                |_: &mut Editor, buffer, text: Option<&str>| {
                    HEARD
                        .lock()
                        .unwrap()
                        .push((buffer, text.map(str::to_owned)));
                },
            ))
        }),
        disable: None,
        on_set: None,
    });
    assert!(ed.package_enabled("keeper"));
    // Whatever the modes.
    ed.set_global_auto_revert_mode(false);
    assert!(!ed.auto_reverts(id));

    fs.add_file(NOTES, "alpha\nbeta\nfrom the phone\n");
    ed.auto_revert_check_now();
    assert_eq!(
        *HEARD.lock().unwrap(),
        [(id, Some("alpha\nbeta\nfrom the phone\n".to_owned()))]
    );
    // Not reverted, and not a change to ask about: the package brings it in.
    assert_eq!(ed.text(), "alpha\nbeta\n");
    assert_eq!(ed.buffer_disk_state(id), DiskState::InStep);
    assert_eq!(keys(&mut ed, "x"), ran("self-insert-command"));
    // The same change is handed over once.
    ed.auto_revert_check_now();
    assert_eq!(HEARD.lock().unwrap().len(), 1);
    // Gone: said with nothing.
    assert!(fs.remove(NOTES));
    ed.auto_revert_check_now();
    assert_eq!(HEARD.lock().unwrap()[1], (id, None));
    // Let go of, a buffer is auto-revert's again: with the modes off, not watched.
    KEEPS.store(false, Ordering::SeqCst);
    fs.add_file(NOTES, "back\n");
    ed.auto_revert_check_now();
    assert_eq!(HEARD.lock().unwrap().len(), 2);
}
