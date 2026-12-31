//! Dragging the borders between windows and the title-bar inset (decision 0023), through
//! the engine's public API as a front end drives it: presses, pointer movements and
//! releases at the coordinates of the last frame. The tests are skipped, visibly, on a
//! machine with no usable GPU.

use std::time::{Duration, Instant};

use petra::edom_core::Axis;
use petra::{Engine, Frame, KeyChord, KeySeq, Pointer, Session, WindowFrame, DOUBLE_CLICK};

fn engine(name: &str, scale: f32) -> Option<Engine> {
    let mut session = Session::headless(edom_dist::editor());
    session.editor.set_evil(true);
    match Engine::new(session) {
        Ok(mut engine) => {
            let (w, h) = ((900.0 * scale) as u32, (600.0 * scale) as u32);
            engine.resize(w, h, scale);
            Some(engine)
        }
        Err(error) => {
            edom_test_support::skip("gpu", &format!("{name}: {error}"));
            None
        }
    }
}

fn keys_at(engine: &mut Engine, keys: &str, at: Instant) {
    let keys: KeySeq = keys.parse().expect("key syntax");
    for chord in keys.chords().to_vec() {
        let chord: KeyChord = chord;
        engine.key_at(chord, at);
    }
}

fn settle(engine: &mut Engine) {
    let mut frame = Frame::new(0, 0);
    let mut frames = 0;
    while frames == 0 || engine.needs_redraw() {
        engine.render_to_frame(&mut frame).expect("a frame");
        frames += 1;
        assert!(frames < 20, "the frames do not settle");
    }
}

fn frame_of(engine: &Engine, window: u64) -> WindowFrame {
    *engine
        .renderer()
        .window_frames()
        .iter()
        .find(|frame| frame.window == window)
        .expect("the window was drawn")
}

/// `[left | [top / bottom]]`, the bottom one selected, every frame drawn.
fn three(engine: &mut Engine, at: Instant) -> (u64, u64, u64) {
    keys_at(engine, "i o n e RET t w o RET t h r e e ESC", at);
    keys_at(engine, "C-w v C-w s", at);
    settle(engine);
    let windows = engine.editor().windows();
    (windows[0], windows[1], windows[2])
}

fn right(frame: &WindowFrame) -> f32 {
    (frame.rect.x + frame.rect.width) as f32
}

fn bottom(frame: &WindowFrame) -> f32 {
    (frame.rect.y + frame.rect.height) as f32
}

/// Press at (`x`, `y`), move through `path`, release; a frame after every movement.
fn drag(engine: &mut Engine, from: (f32, f32), path: &[(f32, f32)], at: Instant) {
    assert!(
        engine.border_press(from.0, from.1, at),
        "a border at {from:?}"
    );
    assert!(engine.dragging_border());
    for (x, y) in path {
        engine.pointer_at(*x, *y, at);
        settle(engine);
    }
    assert!(engine.border_release());
    assert!(!engine.dragging_border());
}

#[test]
fn dragging_the_divider_and_the_mode_line_resizes_the_windows_beside_them() {
    let Some(mut engine) = engine("dragging_the_divider", 1.0) else {
        return;
    };
    let t0 = Instant::now();
    let (left, top, low) = three(&mut engine, t0);
    let (cell_w, line_h) = engine.renderer().cell_size();
    let (l, t, b) = (
        frame_of(&engine, left),
        frame_of(&engine, top),
        frame_of(&engine, low),
    );
    let divider = (right(&l) + t.rect.x as f32) / 2.0;
    // A quarter of the way down: away from the border between the two on the right.
    let middle = l.rect.height as f32 / 4.0;

    // The pointer shows what a press there would take.
    assert_eq!(engine.pointer_at(divider, middle, t0), Pointer::ColResize);
    assert_eq!(
        engine.pointer_at(divider + 2.0, middle, t0),
        Pointer::ColResize
    );
    assert_eq!(
        engine.pointer_at(divider + 6.0, middle, t0),
        Pointer::Default
    );
    let mode_bottom = bottom(&t);
    let x_right = t.rect.x as f32 + 50.0;
    assert_eq!(
        engine.pointer_at(x_right, mode_bottom - 1.0, t0),
        Pointer::RowResize
    );
    assert_eq!(
        engine.pointer_at(x_right, mode_bottom + 1.0, t0),
        Pointer::RowResize
    );
    // Higher up, inside the mode line: a part a click runs a command for (decision 0022),
    // the workspace's box after the state's edge.
    let x_workspace = t.rect.x as f32 + 22.0;
    assert_eq!(
        engine.pointer_at(x_workspace, mode_bottom - 8.0, t0),
        Pointer::Hand
    );
    let border = engine.border_at(divider, middle).expect("the divider");
    assert_eq!((border.window, border.axis), (left, Axis::Columns));
    let border = engine
        .border_at(x_right, mode_bottom)
        .expect("the mode line's border");
    assert_eq!((border.window, border.axis), (top, Axis::Rows));

    // Drag the divider 200 pixels to the left, in steps: the left window narrows, the
    // two on the right widen together, and the pointer stays a resize pointer.
    let path: Vec<(f32, f32)> = (1..=10)
        .map(|i| (divider - 20.0 * i as f32, middle + i as f32))
        .collect();
    assert!(engine.border_press(divider, middle, t0));
    for (x, y) in &path {
        assert_eq!(engine.pointer_at(*x, *y, t0), Pointer::ColResize);
        settle(&mut engine);
    }
    assert!(engine.border_release());
    let l2 = frame_of(&engine, left);
    let t2 = frame_of(&engine, top);
    let b2 = frame_of(&engine, low);
    let moved = right(&l) - right(&l2);
    assert!(
        (moved - 200.0).abs() <= cell_w as f32,
        "the divider moved {moved}, not 200"
    );
    assert_eq!(t2.rect.x, b2.rect.x);
    assert_eq!(t2.rect.width, b2.rect.width);
    assert_eq!(
        l2.rect.height, l.rect.height,
        "a column drag leaves the heights"
    );
    assert!(l2.columns < frame_of(&engine, top).columns);
    // The editor knows the new sizes: it was a window command.
    assert_eq!(
        engine.editor().window_size(left),
        Some((l2.lines, l2.columns))
    );
    assert_eq!(
        engine.editor().selected_window(),
        low,
        "a drag selects nothing"
    );
    assert!(engine
        .editor()
        .message()
        .is_none_or(|m| !m.contains("rror")));

    // Drag the upper right window's mode line 5 lines up: whole lines.
    let mode_bottom = bottom(&t2);
    drag(
        &mut engine,
        (x_right, mode_bottom),
        &[
            (x_right, mode_bottom - 2.0 * line_h as f32),
            (x_right, mode_bottom - 5.0 * line_h as f32),
        ],
        t0 + Duration::from_secs(1),
    );
    let t3 = frame_of(&engine, top);
    let b3 = frame_of(&engine, low);
    // Five lines of pixels up, snapped so that the text has whole lines: the slack of the
    // first layout goes too, so four or five lines fewer.
    assert_eq!(t3.text.unwrap().height % line_h, 0, "{t3:?}");
    assert!((4..=5).contains(&(t2.lines - t3.lines)), "{t2:?} {t3:?}");
    assert_eq!(b3.rect.y as f32, bottom(&t3));
    assert_eq!(frame_of(&engine, left).rect, l2.rect);
    let _ = b;

    // As far up as it goes: the upper window keeps its minimum lines and its mode line.
    let mode_bottom = bottom(&t3);
    drag(
        &mut engine,
        (x_right, mode_bottom),
        &[(x_right, 0.0)],
        t0 + Duration::from_secs(2),
    );
    let t4 = frame_of(&engine, top);
    assert_eq!(t4.lines, petra::MIN_LINES, "{t4:?}");
    assert!(t4.mode_line.is_some());
    // And as far down: the lower one keeps its own.
    let mode_bottom = bottom(&t4);
    drag(
        &mut engine,
        (x_right, mode_bottom),
        &[(x_right, 10_000.0)],
        t0 + Duration::from_secs(3),
    );
    let b5 = frame_of(&engine, low);
    assert!(
        b5.lines >= petra::MIN_LINES && b5.lines <= petra::MIN_LINES + 1,
        "{b5:?}"
    );
    // The divider as far left as it goes: the left window keeps its minimum columns.
    let l5 = frame_of(&engine, left);
    let divider = right(&l5) + 0.5;
    drag(
        &mut engine,
        (divider, middle),
        &[(-100.0, middle)],
        t0 + Duration::from_secs(4),
    );
    let l6 = frame_of(&engine, left);
    assert!(
        l6.columns >= petra::MIN_COLUMNS && l6.columns <= petra::MIN_COLUMNS + 1,
        "{l6:?}"
    );
}

#[test]
fn a_double_click_on_a_border_balances_its_split_and_a_click_inside_still_selects() {
    let Some(mut engine) = engine("a_double_click_on_a_border", 1.0) else {
        return;
    };
    let t0 = Instant::now();
    let (left, top, low) = three(&mut engine, t0);
    let l = frame_of(&engine, left);
    let divider = right(&l) + 0.5;
    // A quarter of the way down: away from the border between the two on the right.
    let middle = l.rect.height as f32 / 4.0;
    drag(
        &mut engine,
        (divider, middle),
        &[(divider - 150.0, middle)],
        t0,
    );
    let narrow = frame_of(&engine, left).rect.width;
    assert!(narrow + 100 < l.rect.width);

    // Two presses close together: balanced, no drag.
    let divider = right(&frame_of(&engine, left)) + 0.5;
    let later = t0 + Duration::from_secs(5);
    assert!(engine.border_press(divider, middle, later));
    assert!(engine.border_release());
    assert!(engine.border_press(divider, middle, later + DOUBLE_CLICK / 2));
    assert!(!engine.dragging_border());
    assert!(!engine.border_release());
    settle(&mut engine);
    let width = frame_of(&engine, left).rect.width as i64;
    let other = frame_of(&engine, top).rect.width as i64;
    assert!((width - other).abs() <= 2, "{width} {other}");

    // A press inside a window is not a border's: the front end clicks, which selects the
    // window and puts point there.
    let text = frame_of(&engine, left).text.unwrap();
    let (x, y) = (text.x as f32 + 2.0, text.y as f32 + 2.0);
    assert_eq!(engine.border_at(x, y), None);
    assert_eq!(engine.pointer_at(x, y, later), Pointer::Default);
    assert!(!engine.border_press(x, y, later));
    engine.click_at(x, y, later);
    assert_eq!(engine.editor().selected_window(), left);
    assert_ne!(low, left);

    // While a prompt is open borders take nothing.
    keys_at(&mut engine, "SPC :", later);
    settle(&mut engine);
    let divider = right(&frame_of(&engine, left)) + 0.5;
    assert!(!engine.border_press(divider, middle, later + Duration::from_secs(2)));
    assert_eq!(engine.pointer_at(divider, middle, later), Pointer::Default);
}

#[test]
fn the_title_bar_inset_moves_only_the_top_left_windows_text_down() {
    for scale in [1.0, 2.0] {
        let Some(mut engine) = engine("the_title_bar_inset", scale) else {
            return;
        };
        let t0 = Instant::now();
        let (left, top, low) = three(&mut engine, t0);
        let before = [left, top, low].map(|w| frame_of(&engine, w));
        let pad = (4.0 * scale).round() as u32;
        assert_eq!(before[0].text.unwrap().y, pad);
        assert!(!engine.title_strip_at(5.0, 5.0));

        // What the shell sets for a hidden title bar: 28 points.
        let inset = (28.0 * scale) as u32;
        engine.set_title_bar_inset(inset);
        assert!(engine.needs_redraw());
        settle(&mut engine);
        let after = [left, top, low].map(|w| frame_of(&engine, w));
        assert_eq!(after[0].text.unwrap().y, inset, "scale {scale}");
        assert_eq!(after[0].rect, before[0].rect, "the window keeps its place");
        assert_eq!(
            after[1].text, before[1].text,
            "the other windows reach the top"
        );
        assert_eq!(after[2].text, before[2].text);
        let line_h = engine.renderer().cell_size().1;
        assert!(after[0].lines < before[0].lines);
        assert!(after[0].lines + (inset / line_h) as usize + 1 >= before[0].lines);
        // The strip above it moves the host's window; nothing else does.
        assert!(engine.title_strip_at(10.0 * scale, 5.0 * scale));
        assert!(engine.title_strip_at(right(&after[0]) - 10.0, inset as f32 - 1.0));
        assert!(!engine.title_strip_at(10.0, inset as f32 + 1.0));
        assert!(!engine.title_strip_at(after[1].rect.x as f32 + 10.0, 5.0));

        // Full screen, or the title bar back: no inset.
        engine.set_title_bar_inset(0);
        settle(&mut engine);
        assert_eq!(frame_of(&engine, left).text, before[0].text);
        assert!(!engine.title_strip_at(10.0, 5.0));
    }
}
