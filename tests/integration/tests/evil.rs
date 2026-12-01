//! Evil (vim-style modal editing) end to end: keystrokes through the core and, where a Lisp
//! command is involved, the Lisp host and the real Racket runtime. No window.

use edom_core::evil::{EVIL_LEADER_LAYER, EVIL_OPERATOR_LAYER};
use edom_core::{EvilState, KeyOutcome, TxnSource, GLOBAL_LAYER};
use edom_integration::{lisp_session, press, press_lisp, type_text};
use edom_lisp_host::{Session, SessionOutcome};

/// Undo in normal state reverts a Lisp command's edit and a visit to insert state in order,
/// each as one step.
// spec: input/evil#R7
#[test]
fn undo_reverts_a_lisp_command_and_then_the_insert_visit() {
    let mut session = lisp_session();
    session.editor.set_evil(true);
    assert_eq!(session.editor.evil_state(), Some(EvilState::Normal));

    press(&mut session, "i");
    type_text(&mut session, "hello world");
    press(&mut session, "ESC");
    assert_eq!(session.editor.evil_state(), Some(EvilState::Normal));
    assert_eq!(session.editor.text(), "hello world");
    // Normal state keeps point on a character: the last one.
    assert_eq!(session.editor.point(), 10);
    let steps = session.editor.undo_tree().len();
    let logged = session.editor.log().len();

    // The Lisp-bound key works in normal state and edits through the transaction log.
    press_lisp(&mut session, "C-c u");
    assert_eq!(session.editor.text(), "hello WORLD");
    assert_eq!(session.editor.evil_state(), Some(EvilState::Normal));
    assert_eq!(session.editor.undo_tree().len(), steps + 1);
    assert!(session.editor.log()[logged..]
        .iter()
        .all(|txn| txn.source == TxnSource::Lisp));

    // First u: the Lisp command. Second u: everything typed in insert state.
    press(&mut session, "u");
    assert_eq!(session.editor.text(), "hello world", "the Lisp command");
    press(&mut session, "u");
    assert_eq!(session.editor.text(), "", "the visit to insert state");
    press(&mut session, "u");
    assert_eq!(
        session.editor.message(),
        Some("No further undo information")
    );

    // Redo replays both, the Lisp edit included.
    press(&mut session, "C-r");
    assert_eq!(session.editor.text(), "hello world");
    press(&mut session, "C-r");
    assert_eq!(session.editor.text(), "hello WORLD");
}

/// `.` repeats a change that ran a control-Lisp command: its keys are played as a keyboard
/// macro, the session runs the Lisp command again, and a count given to `.` is its prefix
/// argument (EV-0035).
// spec: input/evil#R133
#[test]
fn dot_repeats_a_change_that_ran_a_lisp_command() {
    let mut session = lisp_session();
    session.editor.set_evil(true);
    press(&mut session, "i");
    type_text(&mut session, "one two three four five");
    press(&mut session, "ESC");
    press(&mut session, "0");
    press_lisp(&mut session, "C-c u");
    assert_eq!(session.editor.text(), "ONE two three four five");
    press(&mut session, "w");
    press(&mut session, ".");
    assert_eq!(session.editor.text(), "ONE TWO three four five");
    press(&mut session, "w");
    press(&mut session, "2 .");
    assert_eq!(session.editor.text(), "ONE TWO THREE FOUR five");
    assert_eq!(session.editor.evil_state(), Some(EvilState::Normal));
    // The repeat's Lisp edit is one undo step.
    press(&mut session, "u");
    assert_eq!(session.editor.text(), "ONE TWO three four five");
}

/// A count typed in normal state before a Lisp-bound key is the command's prefix argument, for
/// control-Lisp and elisp-lite commands alike, and the command is one undo step.
// spec: input/evil#R10, input/evil#R12
#[test]
fn a_count_in_normal_state_reaches_lisp_commands() {
    let mut session = lisp_session();
    session.editor.set_evil(true);
    press(&mut session, "i");
    type_text(&mut session, "one two three four");
    press(&mut session, "ESC");
    press(&mut session, "0");
    assert_eq!(session.editor.point(), 0);
    let steps = session.editor.undo_tree().len();

    press_lisp(&mut session, "3 C-c u");
    assert_eq!(session.editor.text(), "ONE TWO THREE four");
    assert_eq!(session.editor.evil_state(), Some(EvilState::Normal));
    assert_eq!(session.editor.undo_tree().len(), steps + 1);
    // The count was used up.
    assert_eq!(session.editor.prefix_arg(), None);

    press(&mut session, "u");
    assert_eq!(session.editor.text(), "one two three four");
    press(&mut session, "u");
    assert_eq!(session.editor.text(), "", "the visit to insert state");

    // Through elisp-lite's (interactive "p"), and a two-digit count clamped by the text.
    press(&mut session, "i");
    type_text(&mut session, "fooBar bazQux lastOne");
    press(&mut session, "ESC");
    press(&mut session, "0");
    let steps = session.editor.undo_tree().len();
    press_lisp(&mut session, "2 C-c s");
    assert_eq!(session.editor.text(), "foo_bar baz_qux lastOne");
    press_lisp(&mut session, "1 0 C-c s");
    assert_eq!(session.editor.text(), "foo_bar baz_qux last_one");
    assert_eq!(session.editor.undo_tree().len(), steps + 2);
    press(&mut session, "u");
    assert_eq!(session.editor.text(), "foo_bar baz_qux lastOne");
    press(&mut session, "u");
    assert_eq!(session.editor.text(), "fooBar bazQux lastOne");
}

/// The Lisp-bound keys also work from insert state, and a Lisp command there keeps its own
/// undo step between the typing before and after it.
#[test]
fn lisp_commands_run_from_insert_state() {
    let mut session = lisp_session();
    session.editor.set_evil(true);
    press(&mut session, "i");
    type_text(&mut session, "let someLongName");
    press_lisp(&mut session, "C-c s");
    assert_eq!(session.editor.text(), "let some_long_name");
    assert_eq!(session.editor.evil_state(), Some(EvilState::Insert));
    type_text(&mut session, "!");
    press(&mut session, "ESC");
    assert_eq!(session.editor.text(), "let some_long_name!");

    press(&mut session, "u");
    assert_eq!(session.editor.text(), "let some_long_name");
    press(&mut session, "u");
    assert_eq!(session.editor.text(), "let someLongName");
    press(&mut session, "u");
    assert_eq!(session.editor.text(), "");
}

/// describe-key explains evil keys, leader keys and Lisp keys from normal state.
#[test]
fn describe_key_explains_evil_and_lisp_keys_in_normal_state() {
    let mut session = lisp_session();
    session.editor.set_evil(true);
    press(&mut session, "i");
    type_text(&mut session, "word");
    press(&mut session, "ESC");

    let describe = |session: &Session, keys: &str| {
        session
            .editor
            .describe_key(&keys.parse().unwrap())
            .unwrap_or_else(|| panic!("{keys}"))
    };
    let dd = describe(&session, "d d");
    assert_eq!(
        (dd.command.as_str(), dd.layer.as_str()),
        ("evil-delete", EVIL_OPERATOR_LAYER)
    );
    assert!(dd.spec.unwrap().source.file.starts_with("core/src/evil/"));
    let leader = describe(&session, "SPC h k");
    assert_eq!(
        (leader.command.as_str(), leader.layer.as_str()),
        ("describe-key", EVIL_LEADER_LAYER)
    );
    let lisp = describe(&session, "C-c u");
    assert_eq!(
        (lisp.command.as_str(), lisp.layer.as_str()),
        ("upcase-word-at-point", GLOBAL_LAYER)
    );
    assert_eq!(lisp.spec.unwrap().source.file, "lisp/examples/commands.rkt");

    // Interactively, through the leader: the described key does not run.
    press(&mut session, "SPC h k");
    assert_eq!(
        press(&mut session, "C-c u"),
        SessionOutcome::Core(KeyOutcome::Ran {
            command: "describe-key".to_owned()
        })
    );
    assert_eq!(session.editor.text(), "word");
    let message = session.editor.help_text().expect("a description in *Help*");
    assert!(
        message.contains("upcase-word-at-point") && message.contains("lisp/examples/commands.rkt:"),
        "{message}"
    );
}

/// Without a window nobody takes the quit request, and nothing else happens.
// spec: input/evil#R72
#[test]
fn a_headless_session_ignores_the_quit_request() {
    let mut session = Session::headless(edom_dist::editor());
    session.editor.set_evil(true);
    press(&mut session, "i");
    type_text(&mut session, "text");
    press(&mut session, "ESC");
    for _ in 0..3 {
        press(&mut session, "SPC q q");
    }
    assert_eq!(session.editor.text(), "text");
    press(&mut session, "x");
    assert_eq!(session.editor.text(), "tex");
    assert!(session.editor.take_requests().quit);
}

/// The evil state is the buffer's: a buffer left in insert state is in it on return, a Lisp
/// command run in another buffer in between sees that buffer in its own normal state, and
/// undo takes the three pieces apart in order.
#[test]
fn insert_state_stays_with_its_buffer_across_a_lisp_command_elsewhere() {
    let mut session = lisp_session();
    session.editor.set_evil(true);
    let first = session.editor.current_buffer();
    let second = session.editor.create_buffer("second");
    let insert = edom_core::Op::Insert {
        pos: 0,
        text: "hello world".to_owned(),
    };
    session
        .editor
        .apply_ops(second, &[insert], TxnSource::Native, None)
        .unwrap();
    session.editor.set_point(second, 0).unwrap();

    press(&mut session, "i");
    type_text(&mut session, "one two");
    press(&mut session, "s-j");
    assert_eq!(session.editor.current_buffer(), second);
    assert_eq!(session.editor.evil_state(), Some(EvilState::Normal));
    assert_eq!(session.editor.evil_state_of(first), Some(EvilState::Insert));
    // Normal state here: `x` is a command, and the Lisp key acts on this buffer.
    press_lisp(&mut session, "C-c u");
    assert_eq!(session.editor.text(), "HELLO world");

    press(&mut session, "s-k");
    assert_eq!(session.editor.current_buffer(), first);
    assert_eq!(session.editor.evil_state(), Some(EvilState::Insert));
    type_text(&mut session, "!");
    press(&mut session, "ESC");
    assert_eq!(session.editor.text(), "one two!");

    let text = |session: &Session, buffer| session.editor.buffer(buffer).unwrap().text();
    press(&mut session, "u");
    assert_eq!(
        text(&session, first),
        "one two",
        "what was typed after the return"
    );
    // The Lisp command is in the other buffer's history (UT-0003): undo here passes it by.
    press(&mut session, "u");
    assert_eq!(text(&session, first), "", "what was typed before leaving");
    assert_eq!(text(&session, second), "HELLO world");
    press(&mut session, "s-j u");
    assert_eq!(text(&session, second), "hello world", "the Lisp command");
    assert_eq!(text(&session, first), "");
}
