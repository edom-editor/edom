//! What syntax highlighting adds to a keystroke's frame, measured through the engine with
//! no window: a large Rust file is typed into in the middle, a frame is drawn after every
//! key, once with the buffer highlighted and once without.
//!
//! usage: cargo run --release -p petra --example syntax_keys [file.rs ...]
//!
//! Without arguments the text is `core/src/editor.rs` and `engine/src/view.rs` one after
//! the other (about 5,000 lines). Per key: the key itself, the reparse (`update_syntax`),
//! the scene (layout, highlights, encoding) and the GPU work up to a finished frame; the
//! readback that a window does not do is left out.

use std::time::{Duration, Instant};

use petra::edom_core::edom_syntax::Language;
use petra::{Engine, Frame, KeyChord, NamedKey, Session};

const KEYS: usize = 600;

fn percentile(sorted: &[Duration], p: f64) -> Duration {
    let i = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[i.min(sorted.len() - 1)]
}

fn line(what: &str, mut samples: Vec<Duration>) {
    samples.sort_unstable();
    let ms = |d: Duration| d.as_secs_f64() * 1e3;
    println!(
        "  {what:<28} p50 {:>6.3} ms  p99 {:>6.3} ms  max {:>6.3} ms",
        ms(percentile(&samples, 0.5)),
        ms(percentile(&samples, 0.99)),
        ms(*samples.last().unwrap()),
    );
}

fn run(
    path: &std::path::Path,
    language: Option<Language>,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut engine = Engine::new(Session::headless(edom_dist::editor()))?;
    let scale = 2.0;
    engine.resize((1200.0 * scale) as u32, (900.0 * scale) as u32, scale);
    let editor = engine.editor_mut();
    let id = editor.open_file(path)?;
    editor.set_buffer_language(id, language)?;
    editor.finish_syntax();
    let middle = {
        let buffer = editor.buffer(id).unwrap();
        buffer.line_start(buffer.len_lines() / 2)
    };
    editor.set_point(id, middle)?;
    let mut frame = Frame::new(0, 0);
    engine.render_to_frame(&mut frame)?;
    let text = "let total = items.iter().map(|x| x.len() * 2).sum::<usize>(); // sum\n";
    let chords: Vec<KeyChord> = text
        .chars()
        .cycle()
        .take(KEYS)
        .map(|c| match c {
            '\n' => KeyChord::named(NamedKey::Return),
            c => KeyChord::char(c),
        })
        .collect();
    let (mut keys, mut syntax, mut scene, mut gpu, mut total) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for chord in chords {
        let start = Instant::now();
        engine.key(chord);
        let keyed = start.elapsed();
        let parse = Instant::now();
        engine
            .editor_mut()
            .update_syntax(petra::edom_core::SYNTAX_BUDGET);
        let parsed = parse.elapsed();
        let drawn = engine.render_to_frame(&mut frame)?;
        // A parse sent to a thread would arrive through the waker and a pump.
        engine.pump();
        let r = drawn.render;
        keys.push(keyed);
        syntax.push(parsed);
        scene.push(r.scene);
        gpu.push(r.submit + r.gpu);
        total.push(keyed + parsed + r.scene + r.submit + r.gpu);
    }
    let name = language.map_or("not highlighted".to_owned(), |l| {
        format!("highlighted as {l}")
    });
    println!(
        "{name}, {KEYS} keys, {}x{} at scale {scale}",
        frame.width, frame.height
    );
    line("key", keys);
    line("reparse (update_syntax)", syntax);
    line("scene (CPU)", scene);
    line("submit + GPU", gpu);
    line("total without readback", total);
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/..");
    let files = if args.is_empty() {
        vec![
            format!("{root}/core/src/editor.rs"),
            format!("{root}/engine/src/view.rs"),
        ]
    } else {
        args
    };
    let mut text = String::new();
    for f in &files {
        text.push_str(&std::fs::read_to_string(f)?);
        text.push('\n');
    }
    let path = std::env::temp_dir().join("edom-syntax-keys.rs");
    std::fs::write(&path, &text)?;
    println!("{} lines from {}", text.lines().count(), files.join(" + "));
    run(&path, Some(Language::Rust))?;
    run(&path, None)?;
    let _ = std::fs::remove_file(&path);
    Ok(())
}
