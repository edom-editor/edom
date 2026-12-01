//! MTS criterion 6, native part: synthetic keystrokes through the core, no window, no Lisp.

use edom_integration::{press, type_text};
use edom_lisp_host::Session;

#[test]
fn typing_and_undo_without_lisp() {
    let mut session = Session::headless(edom_dist::editor());
    type_text(&mut session, "one\ntwo");
    assert_eq!(session.editor.text(), "one\ntwo");
    press(&mut session, "DEL");
    assert_eq!(session.editor.text(), "one\ntw");
    press(&mut session, "C-/");
    assert_eq!(session.editor.text(), "one\ntwo");
}
