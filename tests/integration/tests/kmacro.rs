//! Keyboard macros through a session with the Lisp runtime (docs/spec/input/kmacro.md): the
//! session types a macro's keys, and a key bound to a Lisp command runs it in the runtime.

use edom_integration::{lisp_session, press, type_text};

// spec: input/kmacro#R20
#[test]
fn a_macro_runs_lisp_commands_through_the_runtime() {
    let mut session = lisp_session();
    session.editor.set_evil(false);
    let id = session.editor.create_buffer("*kmacro*");
    session.editor.switch_to_buffer(id).unwrap();
    type_text(&mut session, "one two\nthree four\nfive six\n");
    press(&mut session, "M-<");
    // C-c u is upcase-word-at-point, a control Lisp command of the example init files.
    press(&mut session, "C-x (");
    press(&mut session, "C-c u");
    press(&mut session, "C-n");
    press(&mut session, "C-a");
    press(&mut session, "C-x )");
    assert_eq!(session.editor.text(), "ONE two\nthree four\nfive six\n");
    press(&mut session, "C-x e");
    assert_eq!(session.editor.text(), "ONE two\nTHREE four\nfive six\n");
    press(&mut session, "e");
    assert_eq!(session.editor.text(), "ONE two\nTHREE four\nFIVE six\n");
    // A command over its budget (a busy machine) ends in the background, and the macro then.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while session.editor.executing_kbd_macro() {
        assert!(
            std::time::Instant::now() < deadline,
            "the macro never ended"
        );
        session.pump();
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}
