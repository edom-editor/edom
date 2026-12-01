//! What `visual-line-mode` costs in a large file (EN-0007), measured through the engine
//! with no window: a 50,000-line text file of prose (lines of 0 to 400 characters) is
//! opened, wrapped and typed into, once wrapped and once not.
//!
//! usage: cargo run --release -p petra --example wrap_bench [lines]
//!
//! Per case: the first frame (which counts the rows of every line once), a change of the
//! window's width (counted again), typing in the middle of a long line, typing line breaks
//! near the top (every row sum after them is summed again), `j` by rows, and `G`; wrapped,
//! a border dragged across the file between two windows (EN-0008).

use std::time::{Duration, Instant};

use petra::{Engine, Frame, KeyChord, NamedKey, Session};

fn percentile(sorted: &[Duration], p: f64) -> Duration {
    let i = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[i.min(sorted.len() - 1)]
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

fn line(what: &str, mut samples: Vec<Duration>) {
    samples.sort_unstable();
    println!(
        "  {what:<34} p50 {:>7.3} ms  p99 {:>7.3} ms  max {:>7.3} ms",
        ms(percentile(&samples, 0.5)),
        ms(percentile(&samples, 0.99)),
        ms(*samples.last().unwrap()),
    );
}

/// Prose: words of 1 to 10 letters, lines of 0 to 400 characters, a third of them empty.
fn prose(lines: usize) -> String {
    let mut seed: u64 = 0x2545_F491_4F6C_DD1D;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut text = String::new();
    for _ in 0..lines {
        if next() % 3 != 0 {
            let len = (next() % 400) as usize;
            let start = text.len();
            while text.len() - start < len {
                let word = 1 + (next() % 10) as usize;
                for _ in 0..word {
                    text.push(char::from(b'a' + (next() % 26) as u8));
                }
                text.push(' ');
            }
        }
        text.push('\n');
    }
    text
}

/// Each key with a frame after it: (key, scene, key + scene + submit + GPU).
fn keys(
    engine: &mut Engine,
    frame: &mut Frame,
    chords: &[KeyChord],
) -> Result<[Vec<Duration>; 3], Box<dyn std::error::Error>> {
    let (mut key, mut scene, mut total) = (Vec::new(), Vec::new(), Vec::new());
    for chord in chords {
        let start = Instant::now();
        engine.key(*chord);
        let keyed = start.elapsed();
        let r = engine.render_to_frame(frame)?.render;
        key.push(keyed);
        scene.push(r.scene);
        total.push(keyed + r.scene + r.submit + r.gpu);
    }
    Ok([key, scene, total])
}

fn report(what: &str, [key, scene, total]: [Vec<Duration>; 3]) {
    println!(" {what}, {} keys", key.len());
    line("key", key);
    line("scene (CPU)", scene);
    line("total without readback", total);
}

fn run(path: &std::path::Path, wrap: bool) -> Result<(), Box<dyn std::error::Error>> {
    let mut engine = Engine::new(Session::headless(edom_dist::editor()))?;
    let scale = 2.0;
    engine.resize((1200.0 * scale) as u32, (900.0 * scale) as u32, scale);
    let editor = engine.editor_mut();
    editor.set_evil(true);
    let id = editor.open_file(path)?;
    editor.set_visual_line_mode(id, wrap)?;
    // The window's own width, not visual-fill-column's 90 a .txt file starts with.
    editor.set_visual_fill_column_mode(id, false)?;
    let lines = editor.buffer(id).unwrap().len_lines();
    let mut frame = Frame::new(0, 0);
    let start = Instant::now();
    engine.render_to_frame(&mut frame)?;
    engine.render_to_frame(&mut frame)?;
    let first = start.elapsed();
    let window = engine.editor().selected_window();
    let (shown, columns) = engine.editor().window_size(window).unwrap();
    let rows = engine.editor().window_scroll_rows(window).unwrap();
    println!(
        "{} ({lines} lines, {rows} rows at {columns} columns, {shown} shown):",
        if wrap { "wrapped" } else { "not wrapped" }
    );
    println!("  first two frames                   {:>7.3} ms", ms(first));
    // Another width: every line is counted again, once.
    let start = Instant::now();
    let editor = engine.editor_mut();
    editor.set_window_size(window, shown, columns - 7)?;
    let again = editor.window_scroll_rows(window).unwrap();
    println!(
        "  width {} to {} ({again} rows)            {:>7.3} ms",
        columns,
        columns - 7,
        ms(start.elapsed())
    );
    editor.set_window_size(window, shown, columns)?;
    engine.render_to_frame(&mut frame)?;

    // Typing in the middle of the longest line near the middle of the file.
    let editor = engine.editor_mut();
    let buffer = editor.buffer(id).unwrap();
    let middle = (lines / 2..lines)
        .find(|n| buffer.line_end(*n) - buffer.line_start(*n) > 300)
        .unwrap_or(lines / 2);
    let at = buffer.line_start(middle) + 150;
    editor.set_point(id, at)?;
    engine.key(KeyChord::char('i'));
    engine.render_to_frame(&mut frame)?;
    let text: Vec<KeyChord> = "the quick brown fox jumps over the lazy dog "
        .chars()
        .cycle()
        .take(600)
        .map(KeyChord::char)
        .collect();
    report("typing mid-line", keys(&mut engine, &mut frame, &text)?);
    // Line breaks near the top: the rows of everything after them move.
    engine.key(KeyChord::named(NamedKey::Escape));
    let editor = engine.editor_mut();
    let top = editor.buffer(id).unwrap().line_start(100);
    editor.set_point(id, top)?;
    engine.key(KeyChord::char('i'));
    let breaks: Vec<KeyChord> = "ab\n"
        .chars()
        .cycle()
        .take(300)
        .map(|c| match c {
            '\n' => KeyChord::named(NamedKey::Return),
            c => KeyChord::char(c),
        })
        .collect();
    report(
        "typing lines near the top",
        keys(&mut engine, &mut frame, &breaks)?,
    );
    engine.key(KeyChord::named(NamedKey::Escape));
    let editor = engine.editor_mut();
    editor.set_point(id, at)?;
    let down: Vec<KeyChord> = std::iter::repeat_n(KeyChord::char('j'), 300).collect();
    report("j", keys(&mut engine, &mut frame, &down)?);
    let jumps: Vec<KeyChord> = [
        KeyChord::char('G'),
        KeyChord::char('g'),
        KeyChord::char('g'),
    ]
    .into_iter()
    .cycle()
    .take(60)
    .collect();
    report("G and gg", keys(&mut engine, &mut frame, &jumps)?);
    if wrap {
        drag(&mut engine, &mut frame, id)?;
    }
    Ok(())
}

/// A border dragged across the file: the window split side by side, both showing the
/// middle of the file, and the border between them moved 6 pixels a frame (about a column
/// at scale 2) 80 times, as the pointer of a drag moves it. Per frame: moving the border
/// and drawing (CPU, the GPU's wait and the readback left out), and the lines of the file
/// whose rows were counted.
fn drag(
    engine: &mut Engine,
    frame: &mut Frame,
    id: petra::BufferId,
) -> Result<(), Box<dyn std::error::Error>> {
    let editor = engine.editor_mut();
    let lines = editor.buffer(id).unwrap().len_lines();
    let middle = editor.buffer(id).unwrap().line_start(lines / 2);
    editor.set_point(id, middle)?;
    let left = editor.selected_window();
    editor.split_window(left, petra::edom_core::Direction::Right, None)?;
    engine.render_to_frame(frame)?;
    engine.render_to_frame(frame)?;
    let rect = engine
        .renderer()
        .window_frames()
        .iter()
        .find(|f| f.window == left)
        .map(|f| f.rect)
        .unwrap();
    let (x, y) = (
        (rect.x + rect.width) as f32,
        (rect.y + rect.height / 2) as f32,
    );
    assert!(
        engine.border_press(x, y, Instant::now()),
        "a border at {x}, {y}"
    );
    let (mut cpu, mut counted) = (Vec::new(), Vec::new());
    for step in 1..=80 {
        let before = petra::edom_core::wrap::lines_counted();
        let start = Instant::now();
        engine.pointer_at(x - 6.0 * step as f32, y, Instant::now());
        let r = engine.render_to_frame(frame)?.render;
        cpu.push(start.elapsed().saturating_sub(r.gpu + r.readback));
        counted.push(petra::edom_core::wrap::lines_counted() - before);
    }
    engine.border_release();
    counted.sort_unstable();
    println!(" a border dragged, 80 frames");
    line("move and draw (CPU)", cpu);
    println!(
        "  lines counted a frame              p50 {} max {}",
        counted[counted.len() / 2],
        counted.last().unwrap()
    );
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let lines: usize = std::env::args().nth(1).map_or(Ok(50_000), |n| n.parse())?;
    let text = prose(lines);
    let path = std::env::temp_dir().join("edom-wrap-bench.txt");
    std::fs::write(&path, &text)?;
    println!(
        "{lines} lines, {:.1} MB; frame 1200x900 at scale 2",
        text.len() as f64 / 1e6
    );
    run(&path, true)?;
    run(&path, false)?;
    let _ = std::fs::remove_file(&path);
    Ok(())
}
