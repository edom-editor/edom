//! The blinking cursor through the engine's public API, as a front end drives it: keys
//! with the time they arrived, the deadline the host is asked to come back at, ticks and
//! frames. Time is given, never waited for. Skipped, visibly, with no usable GPU.

use std::time::{Duration, Instant};

use petra::edom_core::Value;
use petra::{Engine, Frame, KeySeq, Session};

fn engine(name: &str) -> Option<Engine> {
    let mut session = Session::headless(edom_dist::editor());
    session.editor.set_evil(true);
    match Engine::new(session) {
        Ok(mut engine) => {
            engine.resize(600, 400, 1.0);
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
    for chord in keys.chords() {
        engine.key_at(*chord, at);
    }
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

/// Draw a frame and say how many pixels inside the cursor's place have the cursor's
/// colour, and the cursor's place.
fn cursor_pixels(engine: &mut Engine) -> (usize, petra::Rect) {
    let mut frame = Frame::new(0, 0);
    engine.render_to_frame(&mut frame).expect("a frame");
    let rect = engine.renderer().cursor_rect().expect("the cursor's place");
    let cursor = engine.renderer().theme().cursor;
    let mut count = 0;
    for y in rect.y..rect.y + rect.height {
        for x in rect.x..rect.x + rect.width {
            if frame.pixels[(y * frame.width + x) as usize] == cursor {
                count += 1;
            }
        }
    }
    (count, rect)
}

// spec: engine/rendering#R90
#[test]
fn the_cursor_blinks_after_a_pause_and_then_stays_lit() {
    let Some(mut engine) = engine("the_cursor_blinks_after_a_pause") else {
        return;
    };
    let editor = engine.editor_mut();
    editor
        .set_setting("blink-cursor-blinks", Value::Int(2))
        .unwrap();
    let t0 = Instant::now();
    keys_at(&mut engine, "i h i ESC", t0);
    // A headless host does not have the keyboard: nothing blinks, nothing is due.
    assert_eq!(engine.next_deadline(), None);

    engine.set_has_keyboard(true, t0 + ms(1000));
    let (lit, place) = cursor_pixels(&mut engine);
    assert!(lit > 0, "the cursor is drawn");
    assert_eq!(engine.next_deadline(), Some(t0 + ms(1500)));
    // Early: nothing changes.
    assert!(!engine.tick(t0 + ms(1499)));
    assert!(engine.cursor_lit());

    // The first dark spell: a frame is due, the cursor is not drawn, its place is kept.
    assert!(engine.tick(t0 + ms(1500)));
    assert!(!engine.cursor_lit());
    let (dark, dark_place) = cursor_pixels(&mut engine);
    assert_eq!(dark, 0, "no cursor in a dark spell");
    assert_eq!(dark_place, place);
    assert_eq!(engine.next_deadline(), Some(t0 + ms(2000)));

    // Lit again, dark again, and after two blinks lit for good: nothing more is due.
    assert!(engine.tick(t0 + ms(2000)));
    assert!(engine.cursor_lit());
    assert!(engine.tick(t0 + ms(2500)));
    assert!(!engine.cursor_lit());
    let _ = cursor_pixels(&mut engine);
    assert!(engine.tick(t0 + ms(3000)));
    assert!(engine.cursor_lit());
    let _ = cursor_pixels(&mut engine);
    assert_eq!(engine.next_deadline(), None);
    assert!(!engine.tick(t0 + ms(9000)));
    assert_eq!(cursor_pixels(&mut engine).0, lit);
}

// spec: engine/rendering#R90
#[test]
fn a_key_lights_the_cursor_and_starts_the_pause_again() {
    let Some(mut engine) = engine("a_key_lights_the_cursor") else {
        return;
    };
    let t0 = Instant::now();
    engine.set_has_keyboard(true, t0);
    assert!(engine.tick(t0 + ms(500)));
    assert!(!engine.cursor_lit());
    let _ = cursor_pixels(&mut engine);

    // A key in a dark spell: lit at once, and the pause runs from the key.
    keys_at(&mut engine, "l", t0 + ms(700));
    assert!(engine.cursor_lit());
    assert!(engine.needs_redraw());
    assert!(cursor_pixels(&mut engine).0 > 0);
    assert_eq!(engine.next_deadline(), Some(t0 + ms(1200)));

    // Losing the keyboard lights the cursor and asks for nothing more.
    assert!(engine.tick(t0 + ms(1200)));
    assert!(!engine.cursor_lit());
    engine.set_has_keyboard(false, t0 + ms(1300));
    assert!(engine.cursor_lit());
    assert_eq!(engine.next_deadline(), None);
}

// spec: engine/rendering#R90
#[test]
fn blink_cursor_mode_off_keeps_the_cursor_lit() {
    let Some(mut engine) = engine("blink_cursor_mode_off") else {
        return;
    };
    let t0 = Instant::now();
    engine.set_has_keyboard(true, t0);
    assert!(engine.tick(t0 + ms(500)));
    assert!(!engine.cursor_lit());
    let _ = cursor_pixels(&mut engine);
    // Turned off in a dark spell, from outside a key (a Lisp timer, say): the next tick
    // lights the cursor, and nothing more is due.
    let buffer = engine.editor().current_buffer();
    engine
        .editor_mut()
        .set_mode("blink-cursor-mode", buffer, false)
        .unwrap();
    assert_eq!(engine.editor().blink_cursor(), None);
    assert!(engine.tick(t0 + ms(600)));
    assert!(engine.cursor_lit());
    assert!(cursor_pixels(&mut engine).0 > 0);
    assert_eq!(engine.next_deadline(), None);
    assert!(!engine.tick(t0 + ms(5000)));
    assert!(engine.cursor_lit());
}
