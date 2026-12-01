//! The windows' text drawn from the glyph atlas (EN-0021) against the same frames drawn by
//! vello, the way it was drawn before: the two must look the same. Not pixel for pixel: the
//! atlas puts a glyph at one of sixteen positions within a pixel where vello puts it at its
//! exact position, and the edges of a glyph's ink differ with that. Per cell of the text's
//! grid: the same ink, in the same place, about as much of it. Skipped, visibly, on a
//! machine with no usable GPU.

use std::sync::Arc;

use petra::edom_core::{Direction, MemFs};
use petra::edom_protocol::Op;
use petra::{Editor, Frame, Renderer};

fn renderer(name: &str) -> Option<Renderer> {
    match Renderer::try_new() {
        Ok(renderer) => Some(renderer),
        Err(error) => {
            edom_test_support::skip("gpu", &format!("{name}: {error}"));
            None
        }
    }
}

/// Text with what a buffer's lines have in them: code, tabs, accents, a wide character,
/// an emoji (a colour font: vello draws it either way), a line wider than the window.
const CODE: &str = "// A comment, in italic where the font has one.\n\
fn main() {\n\
\tlet naïve = \"résumé, 日本語\";\n\
    let x: Vec<u32> = (0..10).map(|i| i * 2).collect(); // ✓ 🎉\n\
    if x.len() > 3 { println!(\"{x:?} and a line that goes on past the edge of the window, well past it\"); }\n\
}\n\
\n\
struct Point { x: f64, y: f64 }\n\
impl Point { fn norm(&self) -> f64 { (self.x * self.x + self.y * self.y).sqrt() } }\n";

/// An editor on a Rust file in memory (highlighted, with italic comments), with line
/// numbers, the window split in two, a selection in the left one and the cursor in it.
fn fixture() -> Editor {
    let mut editor = edom_dist::editor();
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me");
    fs.add_file("/home/me/main.rs", CODE);
    editor.set_file_system(fs);
    editor.open_file("/home/me/main.rs").unwrap();
    let buffer = editor.current_buffer();
    editor.set_display_line_numbers_mode(buffer, true).unwrap();
    let left = editor.selected_window();
    editor.split_window(left, Direction::Right, None).unwrap();
    editor.select_window(left).unwrap();
    editor.set_point(buffer, 60).unwrap();
    editor.push_mark(buffer, 40, true);
    editor.set_point(buffer, 75).unwrap();
    editor
}

/// Text in faces by the `face` property, with an emoji (a colour font, which vello draws),
/// one window.
fn plain() -> Editor {
    let mut editor = Editor::new();
    let buffer = editor.current_buffer();
    editor
        .apply_ops(
            buffer,
            &[Op::Insert {
                pos: 0,
                text: "The quick brown fox 🦊 jumps over the lazy dog.\n\
                       Ünïcödé àccénts, ß, Œ, ﬁ ligatures; Ελληνικά; кириллица.\n\
                       \tTabbed\ttext\tin\tcolumns\n\
                       0123456789 !@#$%^&*()_+-=[]{}|;':\",./<>?\n"
                    .to_owned(),
            }],
            petra::edom_core::TxnSource::Lisp,
            None,
        )
        .unwrap();
    // Faces by the `face` property: colours, and italic and bold shaped in those faces.
    let face = |start: u64, end: u64, name: &str| Op::SetProp {
        start,
        end,
        name: "face".to_owned(),
        value: petra::edom_protocol::Value::Str(name.to_owned()),
    };
    editor
        .apply_ops(
            buffer,
            &[
                face(4, 9, "keyword"),
                face(10, 15, "string"),
                face(47, 70, "comment"),
                face(120, 135, "diff-added"),
            ],
            petra::edom_core::TxnSource::Lisp,
            None,
        )
        .unwrap();
    editor.set_point(buffer, 4).unwrap();
    editor
}

fn draw(renderer: &mut Renderer, editor: &mut Editor, width: u32, height: u32) -> Frame {
    let mut frame = Frame::new(width, height);
    // Twice: the first frame tells the editor its windows' sizes.
    for _ in 0..2 {
        renderer.render(editor, &mut frame);
        renderer.after_frame(editor);
    }
    if let Ok(dir) = std::env::var("EDOM_GLYPH_FRAMES") {
        static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let _ = std::fs::write(format!("{dir}/frame-{n:03}.bmp"), frame.to_bmp());
    }
    frame
}

fn channels(pixel: u32) -> [i32; 3] {
    [16, 8, 0].map(|shift| ((pixel >> shift) & 0xFF) as i32)
}

/// How the atlas's frame differs from vello's, per cell of `cell` pixels: the cells whose
/// ink (pixels unlike the cell's commonest colour) is not in about the same place and
/// amount, and the largest difference of a channel anywhere.
fn compare(old: &Frame, new: &Frame, cell: (u32, u32)) -> (Vec<String>, i32, f64) {
    assert_eq!((old.width, old.height), (new.width, new.height));
    let (cw, ch) = cell;
    let mut bad = Vec::new();
    let mut largest = 0;
    let mut same = 0usize;
    for (a, b) in old.pixels.iter().zip(&new.pixels) {
        let d = channels(*a)
            .iter()
            .zip(channels(*b))
            .map(|(x, y)| (x - y).abs())
            .max()
            .unwrap_or(0);
        largest = largest.max(d);
        same += usize::from(d <= 2);
    }
    for row in 0..old.height / ch {
        for col in 0..old.width / cw {
            let pixels = |frame: &Frame| -> Vec<u32> {
                let mut out = Vec::with_capacity((cw * ch) as usize);
                for y in row * ch..(row + 1) * ch {
                    for x in col * cw..(col + 1) * cw {
                        out.push(frame.pixels[(y * frame.width + x) as usize]);
                    }
                }
                out
            };
            let (a, b) = (pixels(old), pixels(new));
            let mut counts = std::collections::HashMap::new();
            for p in &a {
                *counts.entry(*p).or_insert(0usize) += 1;
            }
            let ground = *counts.iter().max_by_key(|(_, n)| **n).unwrap().0;
            // Ink: how far each pixel is from the ground; and in total.
            let ink = |p: u32| -> i32 {
                channels(p)
                    .iter()
                    .zip(channels(ground))
                    .map(|(x, y)| (x - y).abs())
                    .sum()
            };
            let (mut sa, mut sb) = (0i64, 0i64);
            for (p, q) in a.iter().zip(&b) {
                let (da, db) = (ink(*p), ink(*q));
                sa += i64::from(da);
                sb += i64::from(db);
                // In the same place: no pixel clearly inked in one and clearly not in the
                // other (a faint edge pixel may be either).
                if (da > 192 && db < 64) || (db > 192 && da < 64) {
                    bad.push(format!("cell {col},{row}: ink {db} where vello's is {da}"));
                }
            }
            let at = format!("cell {col},{row}");
            // About as much ink: within a tenth, or a little for a cell with almost none.
            if (sa - sb).abs() * 10 > sa.max(600) {
                bad.push(format!("{at}: ink {sb}, vello's {sa}"));
            }
        }
    }
    (bad, largest, same as f64 / old.pixels.len() as f64)
}

fn the_atlas_draws_what_vello_draws(name: &str, mut editor: Editor, scale: f32, size: (u32, u32)) {
    let Some(mut renderer) = renderer(name) else {
        return;
    };
    renderer.set_scale_factor(scale);
    renderer.set_glyph_atlas(false);
    let old = draw(&mut renderer, &mut editor, size.0, size.1);
    let before = renderer.take_stats().glyphs;
    assert_eq!(before.glyphs, 0, "vello drew it all");
    renderer.set_glyph_atlas(true);
    let new = draw(&mut renderer, &mut editor, size.0, size.1);
    let stats = renderer.take_stats().glyphs;
    assert!(stats.glyphs > 100, "the atlas drew the text: {stats:?}");
    assert!(stats.rects > 0, "and the cursor: {stats:?}");
    let (bad, largest, same) = compare(&old, &new, renderer.cell_size());
    eprintln!(
        "{name}: {:.2}% of pixels within 2 of vello's, largest difference {largest}, {} cells off; {stats:?}",
        same * 100.0,
        bad.len()
    );
    assert!(bad.is_empty(), "{name}: {}", bad.join("\n"));
    assert!(
        same > 0.97,
        "{name}: only {:.2}% of pixels alike",
        same * 100.0
    );
    // A sixteenth of a pixel moves an edge's coverage by at most about a sixteenth.
    assert!(largest <= 24, "{name}: a channel differs by {largest}");
    // A frame drawn again from the atlas draws no glyph into it.
    let again = draw(&mut renderer, &mut editor, size.0, size.1);
    assert_eq!(again.pixels, new.pixels);
    assert_eq!(renderer.take_stats().glyphs.rasterised, 0);
}

// spec: engine/rendering#R20, engine/rendering#R21, engine/rendering#R61, engine/syntax#R29
#[test]
fn highlighted_code_in_two_windows_at_scale_two_looks_as_vello_draws_it() {
    the_atlas_draws_what_vello_draws(
        "highlighted_code_in_two_windows_at_scale_two",
        fixture(),
        2.0,
        (1600, 700),
    );
}

// spec: engine/rendering#R20, engine/rendering#R21, engine/rendering#R61
#[test]
fn text_in_faces_at_scale_one_looks_as_vello_draws_it() {
    the_atlas_draws_what_vello_draws("text_in_faces_at_scale_one", plain(), 1.0, (700, 200));
}

/// An emoji (a colour font, in the atlas in its own colours) under a selection is still
/// seen: drawn by vello under the pass's rectangles, it was hidden by them.
// spec: engine/rendering#R24
// spec: engine/faces-themes#R78
#[test]
fn a_colour_glyph_shows_over_a_selection() {
    let Some(mut renderer) = renderer("a_colour_glyph_shows_over_a_selection") else {
        return;
    };
    let mut editor = Editor::new();
    let buffer = editor.current_buffer();
    editor
        .apply_ops(
            buffer,
            &[Op::Insert {
                pos: 0,
                text: "a 🦊 fox and a 🍎 apple\n".to_owned(),
            }],
            petra::edom_core::TxnSource::Lisp,
            None,
        )
        .unwrap();
    editor.set_point(buffer, 0).unwrap();
    editor.push_mark(buffer, 0, true);
    editor.set_point(buffer, 20).unwrap();
    let frame = draw(&mut renderer, &mut editor, 600, 120);
    let stats = renderer.take_stats().glyphs;
    assert!(stats.glyphs > 10 && stats.fallback == 0, "{stats:?}");
    let selection = renderer.selection_rects().to_vec();
    assert!(!selection.is_empty());
    // Colourful pixels (the fox's orange, the apple's red) inside the selection.
    let mut colourful = 0;
    for r in &selection {
        for y in r.y..r.y + r.height {
            for x in r.x..r.x + r.width {
                let [red, green, blue] = channels(frame.pixels[(y * frame.width + x) as usize]);
                if red.max(green).max(blue) - red.min(green).min(blue) > 80 {
                    colourful += 1;
                }
            }
        }
    }
    assert!(
        colourful > 30,
        "{colourful} colourful pixels under the selection"
    );
}

/// A face's background over colour glyphs: the background is drawn, and the glyphs over
/// it, never hidden under it.
// spec: engine/faces-themes#R78
#[test]
fn a_colour_glyph_shows_over_a_faces_background() {
    let Some(mut renderer) = renderer("a_colour_glyph_shows_over_a_faces_background") else {
        return;
    };
    let mut editor = Editor::new();
    // A face with a background: `match`, as query-replace's question shows it.
    let gray = editor
        .face_table()
        .get("match")
        .and_then(|face| face.background)
        .expect("match has a background");
    let buffer = editor.current_buffer();
    editor
        .apply_ops(
            buffer,
            &[
                Op::Insert {
                    pos: 0,
                    text: "a 🦊 fox and a 🍎 apple\n".to_owned(),
                },
                Op::SetProp {
                    start: 0,
                    end: 20,
                    name: "face".to_owned(),
                    value: petra::edom_protocol::Value::Str("match".to_owned()),
                },
            ],
            petra::edom_core::TxnSource::Lisp,
            None,
        )
        .unwrap();
    editor.set_point(buffer, 22).unwrap();
    let frame = draw(&mut renderer, &mut editor, 600, 120);
    let (mut grey, mut colourful) = (0, 0);
    for pixel in &frame.pixels {
        let [red, green, blue] = channels(*pixel);
        if (*pixel & 0xFF_FFFF) == gray {
            grey += 1;
        }
        if red.max(green).max(blue) - red.min(green).min(blue) > 80 {
            colourful += 1;
        }
    }
    assert!(grey > 200, "{grey} pixels of the background");
    assert!(colourful > 30, "{colourful} colourful pixels over it");
}
