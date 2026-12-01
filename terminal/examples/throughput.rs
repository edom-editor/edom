//! Parse throughput of the terminal-state library, in MB/s.
//!
//! `cargo run --release -p edom-terminal --example throughput [-- <megabytes>]`
//!
//! Feeds generated output to an 80x24 and a 200x60 terminal in 64 KiB pieces, the size a
//! pty read loop would use, and times `Terminal::feed` alone: no pty, no drawing. Three
//! kinds of output: plain ASCII lines, lines where every word changes colour (SGR-heavy,
//! like a compiler's or `ls --color`'s output), and UTF-8 text with wide characters.
//! Also times `take_dirty` after each piece, which is what a frame would add.
//! Results go in docs/design/measurements.md with the machine's load.

use std::time::Instant;

use edom_terminal::Terminal;

const CHUNK: usize = 64 * 1024;

/// A cheap deterministic generator, so runs are comparable.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as u32
    }
}

const WORDS: &[&str] = &[
    "the",
    "terminal",
    "reads",
    "bytes",
    "and",
    "keeps",
    "a",
    "grid",
    "of",
    "cells",
    "error",
    "warning",
    "src/main.rs",
    "compiling",
    "finished",
    "0.42s",
    "->",
    "fn",
    "let",
    "mut",
];

fn plain(bytes: usize) -> Vec<u8> {
    let mut rng = Lcg(1);
    let mut out = Vec::with_capacity(bytes + 128);
    while out.len() < bytes {
        let words = 4 + rng.next() % 12;
        for _ in 0..words {
            out.extend_from_slice(WORDS[rng.next() as usize % WORDS.len()].as_bytes());
            out.push(b' ');
        }
        out.extend_from_slice(b"\r\n");
    }
    out
}

fn sgr_heavy(bytes: usize) -> Vec<u8> {
    let mut rng = Lcg(2);
    let mut out = Vec::with_capacity(bytes + 128);
    while out.len() < bytes {
        let words = 4 + rng.next() % 12;
        for _ in 0..words {
            match rng.next() % 4 {
                0 => out.extend_from_slice(format!("\x1b[{}m", 30 + rng.next() % 8).as_bytes()),
                1 => out.extend_from_slice(
                    format!(
                        "\x1b[1;38;5;{};48;5;{}m",
                        rng.next() % 256,
                        rng.next() % 256
                    )
                    .as_bytes(),
                ),
                2 => out.extend_from_slice(
                    format!(
                        "\x1b[38;2;{};{};{}m",
                        rng.next() % 256,
                        rng.next() % 256,
                        rng.next() % 256
                    )
                    .as_bytes(),
                ),
                _ => out.extend_from_slice(b"\x1b[0;4m"),
            }
            out.extend_from_slice(WORDS[rng.next() as usize % WORDS.len()].as_bytes());
            out.extend_from_slice(b"\x1b[0m ");
        }
        out.extend_from_slice(b"\r\n");
    }
    out
}

fn unicode(bytes: usize) -> Vec<u8> {
    const PIECES: &[&str] = &[
        "端末",
        "naïve",
        "łódź",
        "テキスト",
        "│",
        "─",
        "→",
        "ok",
        "über",
    ];
    let mut rng = Lcg(3);
    let mut out = Vec::with_capacity(bytes + 128);
    while out.len() < bytes {
        let words = 4 + rng.next() % 10;
        for _ in 0..words {
            out.extend_from_slice(PIECES[rng.next() as usize % PIECES.len()].as_bytes());
            out.push(b' ');
        }
        out.extend_from_slice(b"\r\n");
    }
    out
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

/// MB/s of `feed` alone and of `feed` with a `take_dirty` after every piece; the median of
/// `runs` runs, each on a fresh terminal.
fn measure(cols: u16, rows: u16, data: &[u8], runs: usize) -> (f64, f64) {
    let megabytes = data.len() as f64 / (1024.0 * 1024.0);
    let mut feed_only = Vec::new();
    let mut with_dirty = Vec::new();
    for _ in 0..runs {
        let mut term = Terminal::new(cols, rows).expect("a terminal");
        let start = Instant::now();
        for chunk in data.chunks(CHUNK) {
            term.feed(chunk);
        }
        feed_only.push(megabytes / start.elapsed().as_secs_f64());
        // Keep the terminal's work from being optimised into nothing.
        assert!(term.cursor().y < rows);

        let mut term = Terminal::new(cols, rows).expect("a terminal");
        let mut dirty_rows = 0usize;
        let start = Instant::now();
        for chunk in data.chunks(CHUNK) {
            term.feed(chunk);
            dirty_rows += term.take_dirty().rows.len();
        }
        with_dirty.push(megabytes / start.elapsed().as_secs_f64());
        assert!(dirty_rows > 0);
    }
    (median(feed_only), median(with_dirty))
}

fn main() {
    let megabytes: usize = std::env::args()
        .nth(1)
        .and_then(|arg| arg.parse().ok())
        .unwrap_or(64);
    let bytes = megabytes * 1024 * 1024;
    let runs = 5;
    println!(
        "libghostty-vt {}, {megabytes} MiB per run in 64 KiB pieces, median of {runs} runs{}",
        edom_terminal::library_version(),
        if cfg!(debug_assertions) {
            " (DEBUG BUILD of the harness)"
        } else {
            ""
        }
    );
    println!("| Output | Grid | feed MB/s | feed + take_dirty per piece MB/s |");
    println!("|---|---|---:|---:|");
    type Generator = fn(usize) -> Vec<u8>;
    let kinds: [(&str, Generator); 3] = [
        ("plain ASCII lines", plain),
        ("SGR-heavy (a colour change per word)", sgr_heavy),
        ("UTF-8 with wide characters", unicode),
    ];
    for (name, generate) in kinds {
        let data = generate(bytes);
        for (cols, rows) in [(80u16, 24u16), (200, 60)] {
            let (feed, with_dirty) = measure(cols, rows, &data, runs);
            println!("| {name} | {cols}x{rows} | {feed:.0} | {with_dirty:.0} |");
        }
    }
}
