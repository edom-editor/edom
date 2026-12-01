//! Workspaces end to end with the real Racket runtime: Lisp commands edit the buffer of the
//! workspace they were run in, and undo in a buffer takes back only that buffer's steps,
//! whoever made them (docs/design/decisions/undo-tree.md, UT-0003).

use edom_core::{BufferId, TxnSource};
use edom_integration::{lisp_session, press, press_lisp, type_text, undo};
use edom_lisp_host::Session;

/// The place of the current workspace in the row, from 0.
fn place(session: &Session) -> usize {
    let editor = &session.editor;
    editor
        .workspace_index(editor.current_workspace())
        .expect("the current workspace is in the row")
}

fn text_of(session: &Session, buffer: BufferId) -> String {
    session.editor.buffer(buffer).expect("the buffer").text()
}

#[test]
fn lisp_edits_and_undo_stay_in_their_workspace() {
    let mut session = lisp_session();
    let home = session.editor.current_buffer();
    type_text(&mut session, "hello world");
    press_lisp(&mut session, "C-c u");
    assert_eq!(session.editor.text(), "hello WORLD");

    // A new workspace to the right, with its own buffer. The Lisp command run there gets
    // that buffer's id and edits it, and the first workspace's buffer is as it was.
    press(&mut session, "s-L");
    assert_eq!(place(&session), 1);
    let right = session.editor.current_buffer();
    assert_ne!(right, home);
    assert_eq!(session.editor.text(), "");
    type_text(&mut session, "right side");
    press_lisp(&mut session, "C-c u");
    assert_eq!(session.editor.text(), "right SIDE");
    assert_eq!(text_of(&session, home), "hello WORLD");
    let lisp_buffers: Vec<BufferId> = session
        .editor
        .log()
        .iter()
        .filter(|txn| txn.source == TxnSource::Lisp)
        .map(|txn| txn.buffer)
        .collect();
    assert!(lisp_buffers.contains(&home) && lisp_buffers.contains(&right));

    // Back home the buffer and point are where they were left.
    press(&mut session, "s-h");
    assert_eq!(place(&session), 0);
    assert_eq!(session.editor.current_buffer(), home);
    assert_eq!(session.editor.text(), "hello WORLD");
    assert_eq!(session.editor.point(), 11);

    // Undo here takes back home's Lisp step, although the other workspace's edits are
    // newer, and leaves the other workspace alone.
    undo(&mut session, 1);
    assert_eq!(session.editor.text(), "hello world");
    assert_eq!(text_of(&session, right), "right SIDE");
    undo(&mut session, 1);
    assert_eq!(session.editor.text(), "hello worl");
    assert_eq!(text_of(&session, right), "right SIDE");

    // And the other way round.
    press(&mut session, "s-l");
    assert_eq!(session.editor.text(), "right SIDE");
    undo(&mut session, 1);
    assert_eq!(session.editor.text(), "right side");
    assert_eq!(text_of(&session, home), "hello worl");
    undo(&mut session, 1);
    assert_eq!(session.editor.text(), "right sid");
    assert_eq!(text_of(&session, home), "hello worl");

    // Redo is per workspace too.
    press(&mut session, "C-? C-?");
    assert_eq!(session.editor.text(), "right SIDE");
    assert_eq!(text_of(&session, home), "hello worl");
    press(&mut session, "s-h C-? C-?");
    assert_eq!(session.editor.text(), "hello WORLD");
    assert_eq!(text_of(&session, right), "right SIDE");

    // A Lisp command still works after all the moving about.
    press(&mut session, "C-a");
    press_lisp(&mut session, "C-c u");
    assert_eq!(session.editor.text(), "HELLO WORLD");
    assert_eq!(text_of(&session, right), "right SIDE");
}

/// Each buffer has its own undo history over the one log (docs/design/decisions/undo-tree.md,
/// UT-0003): within one workspace, undo in a buffer takes back that buffer's steps, Lisp's
/// and the user's, however much newer the other buffer's are.
// spec: core/transactions#R14
#[test]
fn lisp_edits_and_undo_stay_in_their_buffer() {
    let mut session = lisp_session();
    let first = session.editor.current_buffer();
    type_text(&mut session, "one two");
    press_lisp(&mut session, "C-c u");
    assert_eq!(session.editor.text(), "one TWO");

    let second = session.editor.create_buffer("second");
    session.editor.switch_to_buffer(second).unwrap();
    assert_eq!(
        session.editor.buffer_workspace(second),
        session.editor.buffer_workspace(first),
        "both buffers are in one workspace"
    );
    type_text(&mut session, "three four");
    press_lisp(&mut session, "C-c u");
    assert_eq!(session.editor.text(), "three FOUR");

    // Back in the first buffer the second's steps are newer, and undo passes them by.
    session.editor.switch_to_buffer(first).unwrap();
    undo(&mut session, 1);
    assert_eq!(session.editor.text(), "one two");
    assert_eq!(text_of(&session, second), "three FOUR");
    undo(&mut session, 1);
    assert_eq!(session.editor.text(), "one tw");
    assert_eq!(text_of(&session, second), "three FOUR");

    // The second buffer's history is as it was left.
    session.editor.switch_to_buffer(second).unwrap();
    undo(&mut session, 1);
    assert_eq!(session.editor.text(), "three four");
    assert_eq!(text_of(&session, first), "one tw");
    press(&mut session, "C-?");
    assert_eq!(session.editor.text(), "three FOUR");

    // Redo in the first takes back only its own.
    session.editor.switch_to_buffer(first).unwrap();
    press(&mut session, "C-? C-?");
    assert_eq!(session.editor.text(), "one TWO");
    assert_eq!(text_of(&session, second), "three FOUR");
}
