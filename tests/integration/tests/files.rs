//! Files end to end: a file on the real file system is opened through the minibuffer, edited
//! by a Lisp command in the real Racket runtime, saved and read back. No window. Everything
//! written is inside a temporary directory.

use edom_core::{EvilState, KeyOutcome, TxnSource};
use edom_integration::{lisp_session, press, press_lisp, type_text, undo, TempDir};
use edom_lisp_host::SessionOutcome;

fn ran(command: &str) -> SessionOutcome {
    SessionOutcome::Core(KeyOutcome::Ran {
        command: command.to_owned(),
    })
}

/// `C-x C-f`, the path typed into the prompt, `RET`. The prompt starts with the working
/// directory; a path typed after it starts again at the root (`//`).
fn find_file(session: &mut edom_lisp_host::Session, path: &std::path::Path) -> SessionOutcome {
    assert_eq!(press(session, "C-x C-f"), ran("find-file"));
    type_text(session, path.to_str().expect("a UTF-8 path"));
    press(session, "RET")
}

#[test]
fn a_file_is_opened_edited_by_lisp_saved_and_killed() {
    let dir = TempDir::new("files");
    let file = dir.path().join("greeting.txt");
    std::fs::write(&file, "hello world\nsecond line\n").unwrap();
    let mut session = lisp_session();

    // Open it with C-x C-f, typing the path into the minibuffer.
    assert_eq!(press(&mut session, "C-x C-f"), ran("find-file"));
    assert!(session.editor.minibuffer().is_some());
    type_text(&mut session, dir.path().to_str().unwrap());
    type_text(&mut session, "/gree");
    let prompt = session.editor.minibuffer().expect("the prompt is open");
    assert_eq!(
        prompt.selected_candidate().map(|c| c.text.as_str()),
        Some("greeting.txt"),
        "the directory's entries are the candidates"
    );
    assert_eq!(press(&mut session, "RET"), ran("find-file"));
    let id = session.editor.current_buffer();
    assert_eq!(session.editor.buffer_name(id), Some("greeting.txt"));
    assert_eq!(session.editor.buffer_file(id), Some(file.as_path()));
    assert_eq!(session.editor.text(), "hello world\nsecond line\n");
    assert!(!session.editor.buffer_modified(id));

    // Edit it with the control-Lisp command on C-c u.
    let logged = session.editor.log().len();
    press_lisp(&mut session, "C-c u");
    assert_eq!(session.editor.text(), "HELLO world\nsecond line\n");
    assert!(session.editor.log()[logged..]
        .iter()
        .all(|txn| txn.buffer == id && txn.source == TxnSource::Lisp));
    assert!(session.editor.buffer_modified(id));
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "hello world\nsecond line\n",
        "nothing is written before the save"
    );

    // Save and read the file back from disk.
    assert_eq!(press(&mut session, "C-x C-s"), ran("save-buffer"));
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "HELLO world\nsecond line\n"
    );
    assert!(!session.editor.buffer_modified(id));
    assert_eq!(dir.names(), ["greeting.txt"], "no temporary file is left");
    let message = session.editor.message().expect("a report");
    assert!(
        message.ends_with("greeting.txt: 2 lines, 24 bytes"),
        "{message}"
    );

    // Undoing the Lisp edit makes the buffer differ from the file again; redo clears that.
    undo(&mut session, 1);
    assert_eq!(session.editor.text(), "hello world\nsecond line\n");
    assert!(session.editor.buffer_modified(id));
    press(&mut session, "C-?");
    assert!(!session.editor.buffer_modified(id));

    // Kill the buffer: unmodified, so no question.
    assert_eq!(press(&mut session, "C-x k"), ran("kill-buffer"));
    assert_eq!(press(&mut session, "RET"), ran("kill-buffer"));
    assert!(session.editor.minibuffer().is_none());
    assert!(session.editor.buffer(id).is_none());
    assert_eq!(session.editor.current_buffer(), 1);
    assert_eq!(session.editor.find_file_buffer(&file), None);

    // The runtime is told nothing about the removal; a Lisp command still works in the
    // buffer that is current now.
    type_text(&mut session, "after");
    press_lisp(&mut session, "C-c u");
    assert_eq!(session.editor.text(), "AFTER");
}

#[test]
fn a_new_file_is_created_on_save_and_a_modified_buffer_is_killed_only_after_yes() {
    let dir = TempDir::new("new");
    let file = dir.path().join("fresh.txt");
    let mut session = lisp_session();
    session.editor.set_evil(true);

    // SPC . in normal state; the prompt is typed in insert state.
    assert_eq!(press(&mut session, "SPC ."), ran("find-file"));
    type_text(&mut session, file.to_str().unwrap());
    assert_eq!(press(&mut session, "RET"), ran("find-file"));
    let id = session.editor.current_buffer();
    assert_eq!(session.editor.message(), Some("(New file)"));
    assert_eq!(session.editor.evil_state(), Some(EvilState::Normal));
    assert!(!file.exists());

    press(&mut session, "i");
    type_text(&mut session, "some words");
    press(&mut session, "ESC");
    press_lisp(&mut session, "C-c u");
    assert_eq!(session.editor.text(), "some WORDS");
    assert_eq!(press(&mut session, "C-x C-s"), ran("save-buffer"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "some WORDS");

    // Change it again and kill it from the leader: the question, then yes.
    press(&mut session, "x");
    assert!(session.editor.buffer_modified(id));
    assert_eq!(press(&mut session, "SPC b d"), ran("kill-current-buffer"));
    assert!(session.editor.buffer(id).is_some(), "not before the answer");
    type_text(&mut session, "yes");
    assert_eq!(
        press(&mut session, "RET"),
        ran("kill-buffer-discard-changes")
    );
    assert!(session.editor.buffer(id).is_none());
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "some WORDS",
        "the discarded change never reached the file"
    );
    assert_eq!(dir.names(), ["fresh.txt"]);

    // The file opens again by the same path, through the same commands.
    assert_eq!(find_file(&mut session, &file), ran("find-file"));
    assert_eq!(session.editor.text(), "some WORDS");
}
