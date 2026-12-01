//! vello draws again only what changed of a frame (EN-0022): frames drawn that way after
//! edits, moves, a selection, a split, a scroll and the mode line's changes are the frames
//! drawn whole. Skipped, visibly, on a machine with no usable GPU.

use std::sync::Arc;

use petra::edom_core::{Direction, MemFs};
use petra::{Editor, Frame, KeyChord, NamedKey, Renderer};

fn renderer(name: &str) -> Option<Renderer> {
    match Renderer::try_new() {
        Ok(renderer) => Some(renderer),
        Err(error) => {
            edom_test_support::skip("gpu", &format!("{name}: {error}"));
            None
        }
    }
}

const TEXT: &str = "fn main() {\n    let words = [\"alpha\", \"beta\", \"gamma\"];\n    for w in words {\n        println!(\"{w}\");\n    }\n}\n";

fn editor() -> Editor {
    let mut editor = edom_dist::editor();
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me");
    let mut text = String::new();
    for _ in 0..30 {
        text.push_str(TEXT);
    }
    fs.add_file("/home/me/main.txt", &text);
    editor.set_file_system(fs);
    editor.open_file("/home/me/main.txt").unwrap();
    let buffer = editor.current_buffer();
    editor.set_display_line_numbers_mode(buffer, true).unwrap();
    editor
}

fn keys(editor: &mut Editor, keys: &str) {
    for c in keys.chars() {
        editor.handle_key(KeyChord::char(c));
    }
}

fn frame(renderer: &mut Renderer, editor: &Editor) -> Frame {
    let mut frame = Frame::new(900, 600);
    renderer.render(editor, &mut frame);
    frame
}

/// Pixels that differ by more than 4 of 255 in a channel. vello draws a part of the scene
/// moved to a texture's corner, and its arithmetic in moved coordinates rounds a glyph's
/// edge a level or three differently.
fn alike(a: &Frame, b: &Frame) -> usize {
    a.pixels
        .iter()
        .zip(&b.pixels)
        .filter(|(p, q)| {
            [16, 8, 0]
                .iter()
                .any(|s| ((*p >> s) & 0xFF).abs_diff((*q >> s) & 0xFF) > 4)
        })
        .count()
}

// spec: engine/rendering#R26, engine/rendering#R29
#[test]
fn frames_drawn_in_parts_are_the_frames_drawn_whole() {
    let name = "frames_drawn_in_parts_are_the_frames_drawn_whole";
    // One renderer, drawing each frame in parts and then whole: two renderers can pick
    // different faces of a font installed twice, which shows as a pixel here and there.
    let Some(mut renderer) = renderer(name) else {
        return;
    };
    let mut editor = editor();
    let _ = frame(&mut renderer, &editor);
    renderer.after_frame(&mut editor);
    let mut partial = 0;
    type Step = Box<dyn Fn(&mut Editor)>;
    let steps: Vec<(&str, Step)> = vec![
        ("nothing", Box::new(|_| {})),
        ("type a word", Box::new(|e| keys(e, "hello"))),
        (
            "a newline",
            Box::new(|e| {
                e.handle_key(KeyChord::named(NamedKey::Return));
            }),
        ),
        (
            "move down",
            Box::new(|e| {
                e.handle_key(KeyChord::named(NamedKey::Down));
                e.handle_key(KeyChord::named(NamedKey::Down));
            }),
        ),
        (
            "select",
            Box::new(|e| {
                let b = e.current_buffer();
                let p = e.point();
                e.push_mark(b, p.saturating_sub(12), true);
            }),
        ),
        (
            "a message",
            Box::new(|e| e.set_message("a message in the echo area")),
        ),
        (
            "scroll a page",
            Box::new(|e| {
                e.handle_key(KeyChord::named(NamedKey::PageDown));
            }),
        ),
        (
            "split",
            Box::new(|e| {
                let w = e.selected_window();
                e.split_window(w, Direction::Right, None).unwrap();
            }),
        ),
        ("type in one of two", Box::new(|e| keys(e, "xyz"))),
        (
            "delete",
            Box::new(|e| {
                e.handle_key(KeyChord::named(NamedKey::Backspace));
            }),
        ),
    ];
    for (what, step) in &steps {
        step(&mut editor);
        // Twice: the first frame may tell the editor sizes, the second is a settled one.
        for _ in 0..2 {
            renderer.set_damage(true);
            let a = frame(&mut renderer, &editor);
            let damage = renderer.last_damage();
            renderer.set_damage(false);
            let b = frame(&mut renderer, &editor);
            // What the frames found out (window sizes), told once both are drawn.
            renderer.after_frame(&mut editor);
            let off = alike(&a, &b);
            if off > 0 {
                let at: Vec<(usize, usize, u32, u32)> = a
                    .pixels
                    .iter()
                    .zip(&b.pixels)
                    .enumerate()
                    .filter(|(_, (p, q))| {
                        [16, 8, 0]
                            .iter()
                            .any(|s| ((**p >> s) & 0xFF).abs_diff((**q >> s) & 0xFF) > 4)
                    })
                    .take(12)
                    .map(|(i, (p, q))| (i % 900, i / 900, *p, *q))
                    .collect();
                eprintln!("{what}: damage {damage:?}, differing {at:x?}");
                if let Ok(dir) = std::env::var("EDOM_DAMAGE_FRAMES") {
                    let _ = std::fs::write(format!("{dir}/parts.bmp"), a.to_bmp());
                    let _ = std::fs::write(format!("{dir}/whole.bmp"), b.to_bmp());
                }
            }
            assert_eq!(
                off, 0,
                "{what}: {off} pixels differ from the frame drawn whole"
            );
            if let Some((_, _, w, h)) = damage {
                if (w, h) != (900, 600) {
                    partial += 1;
                }
            }
        }
    }
    assert!(partial >= 4, "most steps drew a part: {partial}");
    // A frame with nothing changed draws nothing.
    renderer.set_damage(true);
    let _ = frame(&mut renderer, &editor);
    assert_eq!(renderer.last_damage(), None);
}
