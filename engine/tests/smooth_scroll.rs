//! Scrolling by pixels through the engine's public API (docs/design/decisions/engine.md, EN-0006):
//! the trackpad moves a text buffer's view by its pixels, the editor's first line follows
//! as lines are crossed, the frame shows the content moved by exactly those pixels, and a
//! scrolling key glides there in frames the engine asks for. Time is given, never waited
//! for. Skipped, visibly, on a machine with no usable GPU.

use std::time::{Duration, Instant};

use petra::edom_protocol::Op;
use petra::{Engine, Frame, KeySeq, Session, WheelDelta};

fn engine(name: &str) -> Option<Engine> {
    let mut session = Session::headless(edom_dist::editor());
    session.editor.set_evil(true);
    let buffer = session.editor.main_buffer();
    let text: String = (0..300)
        .map(|i| format!("line {i} {}\n", "ab ".repeat(i % 17)))
        .collect();
    session
        .editor
        .apply_ops(
            buffer,
            &[Op::Insert { pos: 0, text }, Op::SetPoint { pos: 0 }],
            petra::edom_core::TxnSource::Native,
            None,
        )
        .expect("the text");
    match Engine::new(session) {
        Ok(mut engine) => {
            engine.resize(900, 600, 1.0);
            Some(engine)
        }
        Err(error) => {
            edom_test_support::skip("gpu", &format!("{name}: {error}"));
            None
        }
    }
}

fn frame(engine: &mut Engine) -> Frame {
    let mut frame = Frame::new(0, 0);
    engine.render_to_frame(&mut frame).expect("a frame");
    frame
}

/// The middle of the selected window's text box, and the box.
fn text_box(engine: &Engine) -> (f32, f32, petra::Rect) {
    let r = engine.renderer().window_frames()[0]
        .text
        .expect("a text box");
    ((r.x + r.width / 2) as f32, (r.y + r.height / 2) as f32, r)
}

fn row(frame: &Frame, y: u32, x0: u32, x1: u32) -> &[u32] {
    let start = (y * frame.width) as usize;
    &frame.pixels[start + x0 as usize..start + x1 as usize]
}

// spec: engine/rendering#R17
#[test]
fn the_trackpad_moves_the_text_by_its_pixels() {
    let Some(mut engine) = engine("the_trackpad_moves_the_text_by_its_pixels") else {
        return;
    };
    // Start a few lines in, with point out of the way, so nothing but scrolling moves.
    frame(&mut engine);
    let window = engine.editor().selected_window();
    assert!(engine.editor_mut().scroll_window_lines(window, 3));
    frame(&mut engine);
    engine.tick(Instant::now() + Duration::from_secs(1));
    frame(&mut engine);
    let before = frame(&mut engine);
    let (x, y, area) = text_box(&engine);
    let line_h = engine.renderer().cell_size().1;
    let y0 = engine.scroll_position(window).expect("a position");
    assert_eq!(y0, 3.0 * line_h as f32);

    // Seven pixels towards the end (macOS: negative moves the content up).
    let n = 7;
    assert!(engine.wheel_at(x, y, WheelDelta::Pixels(-(n as f32))));
    let after = frame(&mut engine);
    assert_eq!(engine.scroll_position(window), Some(y0 + n as f32));
    assert_eq!(
        engine.editor().window_top_line(window),
        Some(3),
        "no line crossed"
    );
    // Every row of the box is the row n pixels below it before, but for the cursor's
    // rows (point was dragged with the view) and the bottom n, which is new.
    let cursor = engine.renderer().cursor_rect();
    let mut differ = 0;
    for yy in area.y..area.y + area.height - n - line_h {
        let near_cursor = cursor.is_some_and(|c| yy + line_h >= c.y && yy <= c.y + c.height);
        if near_cursor {
            continue;
        }
        let (x0, x1) = (area.x, area.x + area.width);
        if row(&after, yy, x0, x1) != row(&before, yy + n, x0, x1) {
            differ += 1;
        }
    }
    assert_eq!(differ, 0, "rows not moved by exactly {n} px");
    // And it did move: the frames differ.
    assert_ne!(before.pixels, after.pixels);
}

#[test]
fn crossing_a_line_moves_the_editors_first_line_and_drags_point() {
    let Some(mut engine) = engine("crossing_a_line_moves_the_editors_first_line") else {
        return;
    };
    frame(&mut engine);
    let window = engine.editor().selected_window();
    let (x, y, _) = text_box(&engine);
    let line_h = engine.renderer().cell_size().1 as f32;
    // Less than a line: the editor's first line stays; point (on line 0) stays.
    assert!(engine.wheel_at(x, y, WheelDelta::Pixels(-(line_h - 1.0))));
    assert_eq!(engine.editor().window_top_line(window), Some(0));
    assert_eq!(engine.editor().window_point(window), Some(0));
    // Two more pixels: line 1 is at the top, and point came along onto it.
    assert!(engine.wheel_at(x, y, WheelDelta::Pixels(-2.0)));
    assert_eq!(engine.editor().window_top_line(window), Some(1));
    let buffer = engine.editor().window_buffer(window).unwrap();
    let point = engine.editor().window_point(window).unwrap();
    assert_eq!(engine.editor().buffer(buffer).unwrap().line_of(point), 1);
    frame(&mut engine);
    assert_eq!(engine.scroll_position(window), Some(line_h + 1.0));
    // Back above the start: it stops at 0.
    assert!(engine.wheel_at(x, y, WheelDelta::Pixels(10.0 * line_h)));
    assert_eq!(engine.editor().window_top_line(window), Some(0));
    frame(&mut engine);
    assert_eq!(engine.scroll_position(window), Some(0.0));
    assert!(
        !engine.wheel_at(x, y, WheelDelta::Pixels(5.0)),
        "nothing to move"
    );
}

// spec: engine/rendering#R5, engine/rendering#R55
#[test]
fn a_scrolling_key_glides_in_frames_the_engine_asks_for() {
    let Some(mut engine) = engine("a_scrolling_key_glides") else {
        return;
    };
    let t0 = Instant::now();
    frame(&mut engine);
    let window = engine.editor().selected_window();
    let line_h = engine.renderer().cell_size().1 as f32;
    let keys: KeySeq = "<next>".parse().expect("keys");
    for chord in keys.chords() {
        engine.key_at(*chord, t0);
    }
    assert_eq!(engine.editor().window_top_line(window), Some(1));
    // The first frame is a frame into the glide: moved, not there.
    frame(&mut engine);
    let first = engine.scroll_position(window).unwrap();
    assert!(first > 0.0 && first < line_h, "{first}");
    let mut last = first;
    let mut frames = 1;
    while let Some(due) = engine.next_deadline() {
        assert!(engine.tick(due), "a glide frame is due at its deadline");
        frame(&mut engine);
        let now = engine.scroll_position(window).unwrap();
        assert!(now >= last, "{now} after {last}");
        last = now;
        frames += 1;
        assert!(frames < 40, "the glide does not end");
    }
    assert_eq!(last, line_h);
    // At 120 Hz over 60 to 75 ms.
    assert!((7..=10).contains(&frames), "{frames} frames");
    assert!(engine.next_deadline().is_none());
}

#[test]
fn a_mouse_wheel_notch_scrolls_three_lines_and_glides() {
    let Some(mut engine) = engine("a_mouse_wheel_notch_scrolls_three_lines") else {
        return;
    };
    frame(&mut engine);
    let window = engine.editor().selected_window();
    let (x, y, _) = text_box(&engine);
    let line_h = engine.renderer().cell_size().1 as f32;
    assert!(engine.wheel_at(x, y, WheelDelta::Lines(-1.0)));
    assert_eq!(engine.editor().window_top_line(window), Some(3));
    frame(&mut engine);
    assert!(engine.scroll_position(window).unwrap() < 3.0 * line_h);
    engine.tick(Instant::now() + Duration::from_secs(1));
    frame(&mut engine);
    assert_eq!(engine.scroll_position(window), Some(3.0 * line_h));
}

// spec: engine/rendering#R55
#[test]
fn line_motion_draws_the_cursor_row_immediately_at_both_edges() {
    let Some(mut engine) = engine("line_motion_at_edges") else {
        return;
    };
    frame(&mut engine);
    let window = engine.editor().selected_window();
    let view = engine.editor().window_view(window).unwrap();
    let last = engine
        .editor()
        .buffer(view.buffer)
        .unwrap()
        .line_start(view.lines - 1);
    engine.editor_mut().set_window_point(window, last).unwrap();
    engine.key(petra::edom_core::KeyChord::char('j'));
    frame(&mut engine);
    assert_eq!(
        engine.scroll_position(window),
        Some(engine.renderer().cell_size().1 as f32)
    );
    let first = engine.editor().window_start(window).unwrap();
    engine.editor_mut().set_window_point(window, first).unwrap();
    engine.key(petra::edom_core::KeyChord::char('k'));
    frame(&mut engine);
    assert_eq!(engine.scroll_position(window), Some(0.0));
}
