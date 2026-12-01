//! Trackpad scrolling, frame by frame: a two-finger fling fed through `Engine::wheel_at` as
//! macOS sends it (an event every 8.3 ms, 120 Hz: the finger's movement, then the system's
//! momentum, 2 to 60 frame pixels an event), a frame drawn offscreen after each event that
//! moved anything, in a text buffer of Rust source and in a terminal's scrollback. Prints,
//! per case, the CPU and GPU time of those frames and how the view moved: how many events
//! moved it, how far it was from where the fingers put it, and its largest step
//! (docs/design/measurements.md, "Trackpad scrolling").
//!
//! usage: cargo run --release -p petra --example scroll_bench -- [repeats]
//!
//! CPU is what the thread that handles input pays per event: `wheel_at` plus building the
//! scene, the grid's CPU work and submitting it (`Engine::submit_offscreen`). GPU is the
//! wait for the GPU after that. Nothing is read back. The frame is 3440x2112 at scale 2.

use std::time::{Duration, Instant};

use petra::edom_core::{KeyChord, NamedKey};
use petra::{Engine, Session, WheelDelta};

const SIZE: (u32, u32) = (3440, 2112);

/// One fling, in frame pixels per event, positive towards the end of the buffer: the finger
/// speeding up over 12 events, moving for 12, then 100 events of momentum decaying by 4% an
/// event, as AppKit's momentum phase does, down to a pixel.
fn fling() -> Vec<f32> {
    let mut deltas = Vec::new();
    for i in 0..12 {
        deltas.push(4.0 + 4.0 * i as f32);
    }
    deltas.extend(std::iter::repeat_n(50.0, 12));
    let mut v = 50.0f32;
    for _ in 0..100 {
        v *= 0.96;
        deltas.push(v.max(1.0).round());
    }
    deltas
}

#[derive(Default)]
struct Samples {
    cpu: Vec<u64>,
    gpu: Vec<u64>,
    /// Events whose frame showed the view somewhere else.
    moved: usize,
    events: usize,
    /// |where the view is - where the fingers put it|, after each event.
    error: Vec<f32>,
    largest_step: f32,
}

fn percentile(sorted: &[u64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = ((p * sorted.len() as f64).ceil() as usize).clamp(1, sorted.len());
    sorted[rank - 1] as f64 / 1e6
}

fn report(case: &str, mut s: Samples) {
    s.cpu.sort_unstable();
    s.gpu.sort_unstable();
    let mean_error = s.error.iter().sum::<f32>() / s.error.len().max(1) as f32;
    let max_error = s.error.iter().copied().fold(0.0, f32::max);
    println!(
        "| {case} | {} | {} | {:.3} | {:.3} | {:.3} | {:.3} | {:.1} | {:.1} | {:.0} |",
        s.events,
        s.moved,
        percentile(&s.cpu, 0.5),
        percentile(&s.cpu, 0.99),
        percentile(&s.gpu, 0.5),
        percentile(&s.gpu, 0.99),
        mean_error,
        max_error,
        s.largest_step,
    );
}

/// Fling `repeats` times each way over the window at (`x`, `y`), the first way given by
/// `first` (1: towards the end), the view kept between 0 and `max` pixels.
fn run(engine: &mut Engine, repeats: usize, first: f32, max: f32, samples: &mut Samples) {
    let window = engine.editor().selected_window();
    let r = engine.renderer().window_frames()[0]
        .text
        .expect("a text box");
    let (x, y) = ((r.x + r.width / 2) as f32, (r.y + r.height / 2) as f32);
    for _ in 0..repeats {
        for sign in [first, -first] {
            let mut shown = engine.scroll_position(window).unwrap_or(0.0);
            let mut intended = shown;
            for delta in fling() {
                let delta = sign * delta;
                intended = (intended + delta).clamp(0.0, max);
                let began = Instant::now();
                // macOS: positive moves the content down, towards the start.
                let moved = engine.wheel_at(x, y, WheelDelta::Pixels(-delta));
                let mut before = began.elapsed();
                if moved || engine.needs_redraw() {
                    let drawn = engine.submit_offscreen().expect("a frame");
                    before += drawn.render.cpu();
                    let gpu = Instant::now();
                    engine.wait_for_gpu().expect("the GPU");
                    samples.gpu.push(gpu.elapsed().as_nanos() as u64);
                    samples.cpu.push(before.as_nanos() as u64);
                }
                let now = engine.scroll_position(window).unwrap_or(shown);
                if now != shown {
                    samples.moved += 1;
                    samples.largest_step = samples.largest_step.max((now - shown).abs());
                }
                shown = now;
                samples.events += 1;
                samples.error.push((shown - intended).abs());
            }
        }
    }
}

fn engine(session: Session) -> Engine {
    let mut engine = match Engine::new(session) {
        Ok(engine) => engine,
        Err(error) => {
            eprintln!("no GPU: {error}");
            std::process::exit(0);
        }
    };
    engine.resize(SIZE.0, SIZE.1, 2.0);
    engine
}

fn text(repeats: usize) -> Samples {
    let mut session = Session::headless(edom_dist::editor());
    session.editor.set_evil(true);
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    session
        .editor
        .open_file(root.join("src/view.rs"))
        .expect("the file");
    let mut engine = engine(session);
    for _ in 0..3 {
        engine.submit_offscreen().expect("a frame");
        engine.wait_for_gpu().expect("the GPU");
    }
    let mut samples = Samples::default();
    run(&mut engine, repeats, 1.0, f32::MAX, &mut samples);
    samples
}

fn terminal(repeats: usize) -> Samples {
    let mut session = Session::headless(edom_dist::editor());
    session.editor.set_evil(true);
    session.editor.set_terminal_shell("/bin/sh");
    let mut engine = engine(session);
    engine.session_mut().run_command("terminal", None);
    let term = engine.editor().current_buffer();
    engine.submit_offscreen().expect("a frame");
    for c in "seq 1 6000".chars() {
        engine.key(KeyChord::char(c));
    }
    engine.key(KeyChord::named(NamedKey::Return));
    let started = Instant::now();
    loop {
        engine.pump();
        if engine.needs_redraw() {
            engine.submit_offscreen().expect("a frame");
            engine.wait_for_gpu().expect("the GPU");
        }
        let done = engine
            .editor()
            .buffer(term)
            .is_some_and(|b| b.text().lines().any(|l| l.trim_end() == "6000"));
        if done || started.elapsed() > Duration::from_secs(20) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    for _ in 0..3 {
        engine.submit_offscreen().expect("a frame");
        engine.wait_for_gpu().expect("the GPU");
    }
    // Up into the scrollback first: the fling goes towards the start.
    let window = engine.editor().selected_window();
    let live = engine.scroll_position(window).expect("a position");
    let mut samples = Samples::default();
    run(&mut engine, repeats, -1.0, live, &mut samples);
    samples
}

fn main() {
    let repeats = std::env::args()
        .nth(1)
        .and_then(|n| n.parse().ok())
        .unwrap_or(3);
    println!(
        "| case | events | events that moved the view | CPU p50 ms | CPU p99 ms | GPU p50 ms \
         | GPU p99 ms | mean distance from the fingers px | max distance px | largest step px |"
    );
    println!("|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|");
    report("text buffer (view.rs)", text(repeats));
    report("terminal scrollback", terminal(repeats));
}
