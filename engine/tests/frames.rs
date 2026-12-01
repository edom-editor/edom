//! Frames (WIN-0018): one engine draws each of the editor's frames, a frame that does not
//! have the keyboard included, with its own workspace at its own size. Skipped, visibly,
//! on a machine with no usable GPU.

use petra::edom_protocol::Op;
use petra::{Engine, Frame, Session};

fn engine(name: &str) -> Option<Engine> {
    match Engine::new(Session::headless(edom_dist::editor())) {
        Ok(engine) => Some(engine),
        Err(error) => {
            edom_test_support::skip("gpu", &format!("{name}: {error}"));
            None
        }
    }
}

// spec: engine/rendering#R36, engine/rendering#R41
#[test]
fn a_frame_without_the_keyboard_draws_its_own_workspace_at_its_own_size() {
    let Some(mut engine) = engine("a_frame_without_the_keyboard_draws_its_own_workspace") else {
        return;
    };
    let editor = engine.editor_mut();
    let first_buffer = editor.current_buffer();
    let other = editor.create_buffer("other");
    editor
        .apply_ops(
            other,
            &[Op::Insert {
                pos: 0,
                text: "in the other frame".to_owned(),
            }],
            petra::edom_core::TxnSource::Lisp,
            None,
        )
        .unwrap();
    editor.switch_to_buffer(other).unwrap();
    editor.make_frame().unwrap();
    let second = editor.focused_frame();
    assert_ne!(second, 1);
    // The first frame has the keyboard again and still shows `other` too (WIN-0020); it
    // goes back to its first buffer, and the second keeps showing `other`.
    editor.focus_frame(1).unwrap();
    assert_eq!(editor.current_buffer(), other);
    editor.switch_to_buffer(first_buffer).unwrap();
    assert_eq!(editor.focused_frame(), 1);

    assert_eq!(engine.frame(), 1);
    engine.resize(400, 240, 1.0);
    let mut frame = Frame::new(0, 0);
    engine.render_to_frame(&mut frame).unwrap();
    assert_eq!((frame.width, frame.height), (400, 240));
    let windows = engine.renderer().window_frames().to_vec();
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].buffer, first_buffer);
    assert!(windows[0].selected, "the focused frame has the live cursor");
    let first_pixels = frame.clone();

    // The second frame, offscreen, at its own size.
    assert!(engine.frames_to_redraw().contains(&second));
    engine.use_frame(second);
    assert_eq!(engine.frame(), second);
    assert_eq!(
        engine.size(),
        (0, 0),
        "a frame has no size until it is given one"
    );
    engine.resize(300, 160, 1.0);
    let mut other_frame = Frame::new(0, 0);
    engine.render_to_frame(&mut other_frame).unwrap();
    assert_eq!((other_frame.width, other_frame.height), (300, 160));
    let windows = engine.renderer().window_frames().to_vec();
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].buffer, other, "its own workspace's window");
    assert!(!windows[0].selected, "no live cursor without the keyboard");
    assert!(windows[0].rect.width <= 300 && windows[0].rect.height <= 160);
    // The window was sized by its own frame.
    let (lines, _) = engine.editor().window_size(windows[0].window).unwrap();
    assert!(lines < 12, "{lines} lines in 160 pixels");
    assert!(!engine.frames_to_redraw().contains(&second));

    // The first frame kept its own size and drawing.
    engine.use_frame(1);
    assert_eq!(engine.size(), (400, 240));
    assert!(!engine.needs_redraw());
    engine.render_to_frame(&mut frame).unwrap();
    assert_eq!(frame, first_pixels);
    assert_eq!(engine.renderer().window_frames()[0].buffer, first_buffer);

    // An edit in the second frame's buffer makes that frame due. (The first may be too:
    // the fingerprint counts edits of the whole tree, for pages.)
    engine
        .editor_mut()
        .apply_ops(
            other,
            &[Op::Insert {
                pos: 0,
                text: "more ".to_owned(),
            }],
            petra::edom_core::TxnSource::Lisp,
            None,
        )
        .unwrap();
    assert!(engine.frames_to_redraw().contains(&second));
    engine.use_frame(second);
    engine.render_to_frame(&mut other_frame).unwrap();
    engine.use_frame(1);
    engine.render_to_frame(&mut frame).unwrap();
    assert!(engine.frames_to_redraw().is_empty());

    // Focusing the second frame gives it the cursor and takes it from the first.
    engine.editor_mut().focus_frame(second).unwrap();
    let mut due = engine.frames_to_redraw();
    due.sort_unstable();
    assert_eq!(due, vec![1, second]);
    engine.use_frame(second);
    engine.render_to_frame(&mut other_frame).unwrap();
    assert!(engine.renderer().window_frames()[0].selected);
    engine.use_frame(1);
    engine.render_to_frame(&mut frame).unwrap();
    assert!(!engine.renderer().window_frames()[0].selected);
}
