//! Windows end to end with the real Racket runtime: edits made in one window, by keys and
//! by Lisp, move the points of the other windows on the buffer; the Control keys select
//! windows; the Command keys cycle buffers; and a session written to a file comes back in
//! a new editor with its windows. No window system. Everything written is inside a
//! temporary directory.

use std::sync::Arc;

use edom_core::{Direction, MemNet, WebEvent, WebPhase, WindowId};
use edom_integration::{lisp_session, press, press_lisp, type_text, undo, TempDir};
use edom_lisp_host::Session;

fn point_of(session: &Session, window: WindowId) -> usize {
    session.editor.window_point(window).expect("the window")
}

/// The two windows of a workspace split once: first and second in the layout's order.
fn pair(session: &Session) -> [WindowId; 2] {
    let windows = session.editor.windows();
    assert_eq!(windows.len(), 2, "{windows:?}");
    [windows[0], windows[1]]
}

#[test]
fn edits_in_one_window_move_the_point_of_the_other() {
    let mut session = lisp_session();
    type_text(&mut session, "hello world");
    // `C-x 3`: a second window on the buffer, to the right. The first stays selected.
    press(&mut session, "C-x 3");
    let [left, right] = pair(&session);
    assert_eq!(session.editor.selected_window(), left);
    assert_eq!(
        (point_of(&session, left), point_of(&session, right)),
        (11, 11)
    );
    let buffer = session.editor.current_buffer();
    assert_eq!(session.editor.window_buffer(right), Some(buffer));

    // Typing at the start of the buffer in the left window: the right window's point is
    // after the insertion and moves along with its text.
    press(&mut session, "C-a");
    type_text(&mut session, "oh ");
    assert_eq!(session.editor.text(), "oh hello world");
    assert_eq!(
        (point_of(&session, left), point_of(&session, right)),
        (3, 14)
    );

    // The other window, with `C-x o`: its point is the buffer's point now, and typing
    // there leaves the left window's point where it was.
    press(&mut session, "C-x o");
    assert_eq!(session.editor.selected_window(), right);
    assert_eq!(session.editor.point(), 14);
    type_text(&mut session, "!");
    assert_eq!(session.editor.text(), "oh hello world!");
    assert_eq!(
        (point_of(&session, left), point_of(&session, right)),
        (3, 15)
    );

    // A Lisp command run in the right window edits around that window's point, and the
    // left window's point, before the edit, stays.
    press(&mut session, "C-b");
    press_lisp(&mut session, "C-c u");
    assert_eq!(session.editor.text(), "oh hello WORLD!");
    assert_eq!(point_of(&session, left), 3);

    // A deletion that swallows the other window's point leaves it at the deletion.
    press(&mut session, "C-x o");
    assert_eq!(session.editor.selected_window(), left);
    press(&mut session, "C-e");
    assert_eq!(session.editor.point(), 15);
    press(&mut session, "C-x o C-a C-k");
    assert_eq!(session.editor.text(), "");
    assert_eq!(
        (point_of(&session, left), point_of(&session, right)),
        (0, 0)
    );

    // Undo brings the text back, in one log for both windows, and every point is valid.
    undo(&mut session, 1);
    assert_eq!(session.editor.text(), "oh hello WORLD!");
    for window in [left, right] {
        assert!(point_of(&session, window) <= 15);
    }
    session.editor.check_window_invariants().unwrap();
}

#[test]
fn meta_h_j_k_l_select_the_window_in_that_direction() {
    let mut session = lisp_session();
    session.editor.set_evil(true);
    press(&mut session, "i t e x t ESC");
    // Left | right, then the right one split into top and bottom.
    press(&mut session, "C-w v");
    press(&mut session, "C-w s");
    let editor = &session.editor;
    assert_eq!(editor.window_count(), 3);
    let at = |x: f64, y: f64| {
        editor
            .windows()
            .into_iter()
            .find(|window| {
                let rect = editor.window_rect(*window).unwrap();
                (rect.x - x).abs() < 0.01 && (rect.y - y).abs() < 0.01
            })
            .expect("a window there")
    };
    let (left, top, bottom) = (at(0.0, 0.0), at(0.5, 0.0), at(0.5, 0.5));
    assert_eq!(
        editor.selected_window(),
        bottom,
        "the new window is selected"
    );

    let steps = [
        ("M-k", "evil-window-up", top),
        ("M-j", "evil-window-down", bottom),
        ("M-h", "evil-window-left", left),
        ("M-l", "evil-window-right", top),
        ("M-j", "evil-window-down", bottom),
    ];
    for (key, command, expected) in steps {
        let described = session.editor.describe_key(&key.parse().unwrap());
        assert_eq!(described.map(|d| d.command), Some(command.to_owned()));
        press(&mut session, key);
        assert_eq!(session.editor.selected_window(), expected, "after {key}");
    }
    // At the edge the key says so and nothing is selected.
    press(&mut session, "M-l");
    assert_eq!(session.editor.selected_window(), bottom);
    assert!(session
        .editor
        .message()
        .is_some_and(|message| message.contains("No window right")));

    // In insert state `C-k` still kills the line (it was a window key until 2026-11-16).
    press(&mut session, "i");
    press(&mut session, "C-a C-k");
    assert_eq!(session.editor.text(), "");
    assert_eq!(session.editor.selected_window(), bottom);
}

#[test]
fn command_j_and_k_cycle_the_buffers_of_the_workspace_in_the_selected_window() {
    let mut session = lisp_session();
    let scratch = session.editor.current_buffer();
    let one = session.editor.create_buffer("one");
    let two = session.editor.create_buffer("two");
    press(&mut session, "C-x 3");
    let [left, right] = pair(&session);
    assert_eq!(session.editor.selected_window(), left);

    // Forward through the buffers this window has not shown, then back round what it
    // showed, passing over *scratch*, which the other window shows (WIN-0023).
    let mut seen = Vec::new();
    for _ in 0..3 {
        press(&mut session, "s-j");
        seen.push(session.editor.current_buffer());
        assert_eq!(session.editor.window_buffer(left), seen.last().copied());
        assert_eq!(
            session.editor.window_buffer(right),
            Some(scratch),
            "the other window keeps its buffer"
        );
    }
    assert_eq!(seen, [one, two, one]);
    // And back.
    press(&mut session, "s-k");
    assert_eq!(session.editor.current_buffer(), two);
    // A Lisp command edits the buffer the selected window now shows.
    type_text(&mut session, "in two");
    press_lisp(&mut session, "C-c u");
    assert_eq!(session.editor.buffer(two).unwrap().text(), "in TWO");
    assert_eq!(session.editor.buffer(scratch).unwrap().text(), "");

    // In the other window the same keys cycle that window.
    press(&mut session, "C-x o s-j");
    assert_eq!(session.editor.selected_window(), right);
    assert_eq!(session.editor.window_buffer(right), Some(one));
    assert_eq!(session.editor.window_buffer(left), Some(two));
}

#[test]
fn a_session_is_saved_and_comes_back_after_a_restart() {
    let dir = TempDir::new("session");
    let file = dir.path().join("notes.txt");
    std::fs::write(&file, "first line\nsecond line\nthird line\n").unwrap();
    let path = dir.path().join("state").join("session.sexp");

    let saved = {
        let mut session = lisp_session();
        assert!(session.editor.session_is_dirty(), "never saved");
        // Workspace 1: the file in two windows at two places, the right one wider.
        session.editor.open_file(file.to_str().unwrap()).unwrap();
        press(&mut session, "C-x 3 C-x o");
        press(&mut session, "C-n C-n C-e");
        let [left, right] = pair(&session);
        session
            .editor
            .resize_window(right, edom_core::Axis::Columns, 0.2)
            .unwrap();
        assert_eq!(
            (point_of(&session, left), point_of(&session, right)),
            (0, 33)
        );
        // Workspace 2, named, with scratch text edited by Lisp.
        press(&mut session, "s-L");
        let second = session.editor.current_workspace();
        session.editor.rename_workspace(second, "drafts").unwrap();
        type_text(&mut session, "an idea");
        press_lisp(&mut session, "C-c u");
        assert_eq!(session.editor.text(), "an IDEA");
        press(&mut session, "s-h");

        session.editor.save_session(&path).unwrap();
        assert!(!session.editor.session_is_dirty());
        assert!(path.is_file(), "the directory was created");
        // The file is the only thing written, beside the notes.
        assert_eq!(dir.names(), ["notes.txt", "state"]);
        session.editor.session()
    };

    // A new process: a new runtime and a new editor.
    let mut session = lisp_session();
    let load = session.editor.load_session(&path);
    assert!(load.restored && !load.newer_version, "{load:?}");
    assert_eq!(load.notes, Vec::<String>::new());
    assert!(!session.editor.session_is_dirty());
    assert_eq!(session.editor.session(), saved);

    let editor = &session.editor;
    assert_eq!(editor.workspace_count(), 2);
    assert_eq!(editor.workspace_index(editor.current_workspace()), Some(0));
    let [left, right] = pair(&session);
    assert_eq!(editor.selected_window(), right);
    let buffer = editor.current_buffer();
    assert_eq!(editor.buffer_name(buffer), Some("notes.txt"));
    assert_eq!(editor.buffer_file(buffer), Some(file.as_path()));
    assert_eq!(editor.text(), "first line\nsecond line\nthird line\n");
    assert_eq!(
        (point_of(&session, left), point_of(&session, right)),
        (0, 33)
    );
    let (narrow, wide) = (
        editor.window_rect(left).unwrap(),
        editor.window_rect(right).unwrap(),
    );
    assert!((narrow.width - 0.3).abs() < 1e-4, "{narrow:?}");
    assert!((wide.width - 0.7).abs() < 1e-4, "{wide:?}");

    // The restored editor works: a Lisp command edits the file's buffer in the selected
    // window, and the other workspace has its name and its text.
    press(&mut session, "C-a");
    press_lisp(&mut session, "C-c u");
    assert_eq!(
        session.editor.text(),
        "first line\nsecond line\nTHIRD line\n"
    );
    assert!(session.editor.session_is_dirty());
    press(&mut session, "s-l");
    let second = session.editor.current_workspace();
    assert_eq!(session.editor.workspace_name(second), Some("drafts"));
    assert_eq!(session.editor.text(), "an IDEA");

    // A session from a newer version is not read, and says that it must not be written
    // over.
    std::fs::write(&path, "(edom-session (version 9999))").unwrap();
    let mut fresh = lisp_session();
    let load = fresh.editor.load_session(&path);
    assert!(load.newer_version && !load.restored, "{load:?}");
    assert_eq!(fresh.editor.workspace_count(), 1);
}

const URL: &str = "https://example.test/guide";
const PAGE: &str =
    r#"(snap "1000-1" 0 (o 1 "body") (o 2 "h1") "Guide" c (o 3 "p") "Some text." c c)"#;

/// From a web page shown by the host's web view, in normal state, the window keys are
/// the editor's: `C-l` selects the window to the right.
#[test]
fn meta_l_from_a_web_page_selects_the_window_to_the_right() {
    let mut session = lisp_session();
    let editor = &mut session.editor;
    editor.set_evil(true);
    editor.set_fetcher(Arc::new(MemNet::new()));
    editor.set_web_host(true);
    let scratch = editor.current_buffer();
    let page = editor.browse(URL).expect("the page opens");
    for (phase, loading) in [(WebPhase::Committed, true), (WebPhase::Finished, false)] {
        editor.web_event(
            page,
            WebEvent::State {
                phase,
                url: Some(URL.to_owned()),
                title: Some("Guide".to_owned()),
                loading,
                history: vec![URL.to_owned()],
                index: 0,
            },
        );
    }
    editor.web_event(page, WebEvent::Message(PAGE.to_owned()));
    // The page on the left, the scratch buffer on the right.
    let left = editor.selected_window();
    let right = editor.split_window(left, Direction::Right, None).unwrap();
    editor.set_window_buffer(right, scratch).unwrap();
    assert_eq!(editor.current_buffer(), page);
    assert!(editor.is_web_page(page));

    // Normal state on the page: no key goes to the page, and `M-l` is the window command.
    for key in ["M-h", "M-j", "M-k", "M-l", "s-h", "s-l", "s-j", "s-k"] {
        assert_eq!(
            session.editor.web_key_goes_to_page(key.parse().unwrap()),
            None,
            "{key}"
        );
    }
    let described = session.editor.describe_key(&"M-l".parse().unwrap());
    assert_eq!(
        described.map(|d| d.command),
        Some("evil-window-right".to_owned())
    );
    press(&mut session, "M-l");
    assert_eq!(session.editor.selected_window(), right);
    assert_eq!(session.editor.current_buffer(), scratch);
    assert_eq!(session.editor.web_keys_owner(), None);
    // And `M-h` goes back to the page.
    press(&mut session, "M-h");
    assert_eq!(session.editor.selected_window(), left);
    assert_eq!(session.editor.current_buffer(), page);

    // In insert state the page has the keyboard: `C-l` is the page's, and the Command
    // keys and the window keys are still the editor's.
    press(&mut session, "i");
    assert_eq!(session.editor.web_keys_owner(), Some(page));
    assert_eq!(
        session.editor.web_key_goes_to_page("C-l".parse().unwrap()),
        Some(page)
    );
    for key in ["s-h", "s-l", "s-j", "s-k", "M-h", "M-l", "ESC"] {
        assert_eq!(
            session.editor.web_key_goes_to_page(key.parse().unwrap()),
            None,
            "{key}"
        );
    }
    // The window keys work from insert state on the page, without leaving it.
    press(&mut session, "M-l");
    assert_eq!(session.editor.selected_window(), right);
}
