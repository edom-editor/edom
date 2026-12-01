//! The minibuffer end to end: a Lisp command chosen with `M-x` is dispatched to the real
//! Racket runtime exactly like a key-bound one. No window.

use edom_core::EvilState;
use edom_integration::{lisp_session, press, press_lisp, type_text};

/// The same through the evil leader, accepted from the minibuffer's normal state.
#[test]
fn the_leader_m_x_runs_a_lisp_command_from_normal_state() {
    let mut session = lisp_session();
    session.editor.set_evil(true);
    press(&mut session, "i");
    type_text(&mut session, "hello world");
    press(&mut session, "ESC");

    press(&mut session, "SPC :");
    assert_eq!(session.editor.evil_state(), Some(EvilState::Insert));
    type_text(&mut session, "up wo at");
    press(&mut session, "ESC");
    press_lisp(&mut session, "RET");
    assert_eq!(session.editor.text(), "hello WORLD");
    assert_eq!(session.editor.evil_state(), Some(EvilState::Normal));

    // One u for the command, one for the visit to insert state; none for the prompt.
    press(&mut session, "u");
    assert_eq!(session.editor.text(), "hello world");
    press(&mut session, "u");
    assert_eq!(session.editor.text(), "");

    // describe-command reports where the Lisp side defined it.
    press(&mut session, "SPC h f");
    type_text(&mut session, "upcase-word-at-point");
    press(&mut session, "RET");
    let message = session.editor.help_text().expect("a description in *Help*");
    assert!(
        message.starts_with("upcase-word-at-point is a Lisp command (effect: reversible)")
            && message.contains("lisp/examples/commands.rkt:")
            && message.contains("C-c u (global-map)"),
        "{message}"
    );
}
