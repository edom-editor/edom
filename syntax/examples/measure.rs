//! What highlighting costs per keystroke on a large file.
//!
//! `cargo run --release -p edom-syntax --example measure [file.rs ...]`
//!
//! The language is the first file's. Without arguments the text is two of edom's own sources, `core/src/editor.rs` and
//! `engine/src/view.rs`, one after the other (about 5,000 lines). Prints the first parse,
//! the query's compilation, and per keystroke (typing in the middle of the file, then
//! deleting what was typed) the edit with its incremental reparse and the highlights of 60
//! visible lines around the edit, as p50, p99 and max.

use std::time::{Duration, Instant};

use edom_syntax::{Language, Syntax, Update};
use ropey::Rope;

const VISIBLE: usize = 60;

fn percentile(sorted: &[Duration], p: f64) -> Duration {
    let i = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[i.min(sorted.len() - 1)]
}

fn report(what: &str, mut samples: Vec<Duration>) {
    samples.sort_unstable();
    let us = |d: Duration| d.as_secs_f64() * 1e6;
    println!(
        "{what:<44} n={:<5} p50 {:>8.1} us  p99 {:>8.1} us  max {:>8.1} us",
        samples.len(),
        us(percentile(&samples, 0.5)),
        us(percentile(&samples, 0.99)),
        us(*samples.last().unwrap()),
    );
}

fn main() {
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
    let text: String = files
        .iter()
        .map(|f| std::fs::read_to_string(f).unwrap_or_else(|e| panic!("{f}: {e}")))
        .collect::<Vec<_>>()
        .join("\n");
    let mut rope = Rope::from_str(&text);
    println!(
        "text: {} lines, {} bytes, from {}",
        rope.len_lines(),
        rope.len_bytes(),
        files.join(" + ")
    );

    // The first parse, on a thread of its own as the editor does it; it also compiles the
    // query.
    let language = Language::for_path(std::path::Path::new(&files[0])).expect("a known language");
    let mut syntax = Syntax::new(language);
    let start = Instant::now();
    assert_eq!(
        syntax.update(&rope, Duration::from_millis(2), None),
        Update::Background
    );
    syntax.finish_now(&rope);
    println!(
        "first parse with query compile (thread)     {:>8.1} ms",
        start.elapsed().as_secs_f64() * 1e3
    );
    let mut fulls = Vec::new();
    for _ in 0..5 {
        let mut fresh = Syntax::new(language);
        let start = Instant::now();
        fresh.finish_now(&rope);
        fulls.push(start.elapsed());
    }
    report("full parse, query compiled", fulls);

    // Typing in the middle of a function body, a character at a time.
    let line = rope.len_lines() / 2;
    let typed = "let total = items.iter().map(|x| x.len() * 2).sum::<usize>(); // sum\n";
    let typed = typed.repeat(8);
    let at = rope.line_to_char(line);
    let (mut edits, mut highlights, mut over) = (Vec::new(), Vec::new(), 0);
    let highlight = |syntax: &Syntax, rope: &Rope, line: usize| {
        let first = line.saturating_sub(VISIBLE / 2);
        let start = Instant::now();
        let spans = syntax.highlight_lines(rope, first..first + VISIBLE);
        let took = start.elapsed();
        assert!(spans.iter().any(|s| !s.is_empty()));
        took
    };
    for (i, c) in typed.chars().enumerate() {
        let start = Instant::now();
        let mut buf = [0; 4];
        rope.insert(at + i, c.encode_utf8(&mut buf));
        syntax.inserted(&rope, at + i, 1);
        if syntax.update(&rope, Duration::from_millis(2), None) != Update::Parsed {
            over += 1;
            syntax.finish_now(&rope);
        }
        edits.push(start.elapsed());
        highlights.push(highlight(&syntax, &rope, rope.char_to_line(at + i)));
    }
    let typed_chars = typed.chars().count();
    for i in (0..typed_chars).rev() {
        let start = Instant::now();
        syntax.will_delete(&rope, at + i, at + i + 1);
        rope.remove(at + i..at + i + 1);
        if syntax.update(&rope, Duration::from_millis(2), None) != Update::Parsed {
            over += 1;
            syntax.finish_now(&rope);
        }
        edits.push(start.elapsed());
        highlights.push(highlight(&syntax, &rope, rope.char_to_line(at + i)));
    }
    assert_eq!(rope.to_string(), text);
    report("keystroke: edit + incremental reparse", edits);
    report(
        &format!("keystroke: highlights of {VISIBLE} lines"),
        highlights,
    );
    println!("reparses over the 2 ms budget (sent to a thread): {over}");

    // The worst kind of keystroke: opening a block comment at the top, which changes the
    // whole tree, and closing it again.
    let mut worst = Vec::new();
    for _ in 0..5 {
        for (pos, edit) in [(0, Some("/*")), (0, None)] {
            let start = Instant::now();
            match edit {
                Some(text) => {
                    rope.insert(pos, text);
                    syntax.inserted(&rope, pos, 2);
                }
                None => {
                    syntax.will_delete(&rope, pos, pos + 2);
                    rope.remove(pos..pos + 2);
                }
            }
            syntax.finish_now(&rope);
            worst.push(start.elapsed());
        }
    }
    report("`/*` at the top and back, unbudgeted", worst);
}
