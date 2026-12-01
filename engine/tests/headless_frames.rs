//! A front end in memory: scripted keys in, CPU frames out, through the engine's public API
//! only. This is the canvas host's loop (see `examples/headless_frames.rs`) with assertions in
//! place of image files. The tests are skipped, visibly, on a machine with no usable GPU.

use std::sync::mpsc;
use std::time::Duration;

use petra::edom_lisp_host::testing::spawn_peer;
use petra::edom_protocol::Op;
use petra::{Editor, Engine, Frame, KeySeq, LispHost, Requests, Session, Theme};

fn engine(name: &str, session: Session) -> Option<Engine> {
    match Engine::new(session) {
        Ok(engine) => Some(engine),
        Err(error) => {
            edom_test_support::skip("gpu", &format!("{name}: {error}"));
            None
        }
    }
}

fn keys(engine: &mut Engine, keys: &str) {
    let keys: KeySeq = keys.parse().expect("key syntax");
    for chord in keys.chords() {
        engine.key(*chord);
    }
}

// spec: engine/rendering#R1, engine/rendering#R2, engine/rendering#R4
#[test]
fn scripted_keys_come_out_as_frames() {
    let Some(mut engine) = engine(
        "scripted_keys_come_out_as_frames",
        Session::headless(edom_dist::editor()),
    ) else {
        return;
    };
    engine.editor_mut().set_evil(true);
    engine.resize(320, 120, 1.0);
    assert_eq!(engine.size(), (320, 120));

    // Nothing has been drawn yet. The frame takes the engine's size.
    assert!(engine.needs_redraw());
    let mut frame = Frame::new(0, 0);
    let first = engine.render_to_frame(&mut frame).expect("render");
    assert_eq!((frame.width, frame.height), (320, 120));
    assert_eq!(frame.pixels.len(), 320 * 120);
    assert_eq!(first.timing.input_at, None);
    assert!(!engine.needs_redraw());
    let empty = frame.clone();

    // A script of keys, a frame after each: every one answers its key and differs from the
    // one before.
    let script: KeySeq = "i h i RET ESC".parse().unwrap();
    let mut previous = empty.clone();
    for chord in script.chords() {
        engine.key(*chord);
        assert!(engine.needs_redraw(), "after {chord}");
        let drawn = engine.render_to_frame(&mut frame).expect("render");
        assert!(drawn.timing.input_at.is_some(), "after {chord}");
        assert!(drawn.timing.input_to_present().is_some());
        assert_eq!(drawn.render, engine.renderer().last_timings());
        assert!(!engine.needs_redraw());
        assert_ne!(frame, previous, "after {chord}");
        previous = frame.clone();
    }
    assert_eq!(engine.editor().text(), "hi\n");
    assert_eq!(engine.take_requests(), Requests::default());

    // The cursor is where the renderer says it is, in the cursor colour.
    let cursor = engine.renderer().cursor_rect().expect("cursor visible");
    let pixel = frame.pixels[((cursor.y + 1) * frame.width + cursor.x + 1) as usize];
    assert_eq!(pixel, Theme::default().cursor);

    // A new size or scale needs a frame; the same ones again do not.
    engine.resize(200, 80, 1.0);
    assert!(engine.needs_redraw());
    engine.render_to_frame(&mut frame).expect("render");
    assert_eq!((frame.width, frame.height), (200, 80));
    engine.resize(200, 80, 1.0);
    assert!(!engine.needs_redraw());
    engine.resize(200, 80, 2.0);
    assert!(engine.needs_redraw());
    assert_eq!(engine.scale_factor(), 2.0);
    engine.render_to_frame(&mut frame).expect("render");

    // A change made behind the engine's back is noticed too.
    engine.editor_mut().set_message("hello");
    assert!(engine.needs_redraw());
    engine.render_to_frame(&mut frame).expect("render");

    // Quitting is the front end's business and is reported once.
    keys(&mut engine, "SPC q q");
    assert!(engine.take_requests().quit);
    assert!(!engine.take_requests().quit);
}

// spec: engine/rendering#R3
#[test]
fn scroll_requests_are_served_by_the_engine() {
    let name = "scroll_requests_are_served_by_the_engine";
    let Some(mut engine) = engine(name, Session::headless(edom_dist::editor())) else {
        return;
    };
    engine.resize(320, 200, 1.0);
    for _ in 0..60 {
        keys(&mut engine, "x RET");
    }
    engine.editor_mut().set_evil(true);
    keys(&mut engine, "g g");
    let mut frame = Frame::new(0, 0);
    engine.render_to_frame(&mut frame).expect("render");
    let rows = engine.renderer().visible_rows();
    assert!(rows > 2 && rows < 60, "{rows} rows");
    // The engine told the editor how many rows fit, for commands that scroll by pages.
    let window = engine.editor().selected_window();
    assert_eq!(engine.editor().window_size(window).map(|s| s.0), Some(rows));
    let top = engine.renderer().cursor_rect().expect("cursor visible");
    let (_, line_height) = engine.renderer().cell_size();

    // Scrolling down a line keeps point at the same place on screen: the view moved with it.
    keys(&mut engine, "<next>");
    assert_eq!(engine.take_requests(), Requests::default());
    // The view glides to its new first line (EN-0006); a second later it is there.
    engine.render_to_frame(&mut frame).expect("render");
    assert!(engine.next_deadline().is_some(), "a glide asks for frames");
    engine.tick(std::time::Instant::now() + Duration::from_secs(1));
    engine.render_to_frame(&mut frame).expect("render");
    assert!(engine.next_deadline().is_none(), "the glide is over");
    assert_eq!(engine.renderer().cursor_rect(), Some(top));

    // Plain motion moves the cursor down the screen instead.
    keys(&mut engine, "j");
    engine.render_to_frame(&mut frame).expect("render");
    let moved = engine.renderer().cursor_rect().expect("cursor visible");
    assert_eq!(moved.y, top.y + line_height);
}

// spec: engine/rendering#R3
#[test]
fn lisp_messages_wake_the_front_end_and_pump_redraws() {
    let name = "lisp_messages_wake_the_front_end_and_pump_redraws";
    let mut editor = Editor::new();
    let buffer = editor.main_buffer();
    let (go, wait_for_go) = mpsc::channel::<()>();
    // A Lisp runtime that, when told to, inserts text on its own initiative.
    let (stream, peer) = spawn_peer(move |mut peer| {
        peer.handshake().expect("handshake");
        peer.ready().expect("ready");
        if wait_for_go.recv().is_err() {
            return;
        }
        let insert = Op::Insert {
            pos: 0,
            text: "from lisp".to_owned(),
        };
        peer.ops(None, buffer, vec![insert])
            .expect("ops")
            .expect("accepted");
        peer.wait_closed();
    });
    let host = LispHost::from_stream(stream, &mut editor, Duration::from_secs(10)).expect("host");
    let session = Session::with_host(editor, host, Duration::from_millis(4));
    let Some(mut engine) = engine(name, session) else {
        return;
    };

    let (wake, woken) = mpsc::channel();
    engine.set_waker(move || {
        let _ = wake.send(());
    });
    engine.resize(320, 120, 1.0);
    let mut frame = Frame::new(0, 0);
    engine.render_to_frame(&mut frame).expect("render");
    let before = frame.clone();
    // Nothing to pump, nothing to draw.
    assert!(!engine.pump());

    go.send(()).expect("peer is waiting");
    let mut redraw = false;
    while engine.editor().text() != "from lisp" {
        woken
            .recv_timeout(Duration::from_secs(10))
            .expect("the waker fires when Lisp sends something");
        redraw |= engine.pump();
    }
    assert!(redraw);
    assert!(engine.needs_redraw());
    let drawn = engine.render_to_frame(&mut frame).expect("render");
    // No key caused this frame.
    assert_eq!(drawn.timing.input_at, None);
    assert_ne!(frame, before);
    assert!(!engine.needs_redraw());

    drop(engine);
    peer.join().expect("peer script");
}
