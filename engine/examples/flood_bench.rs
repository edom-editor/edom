//! What a terminal flood costs the editor's thread: `yes` and `cat` of a 50 MiB file run
//! in a real terminal session (a pty, the session's reader and writer threads), and the
//! editor takes their output as the app does, once a frame: `poll_background` (the
//! session's update and the buffer's mirror) and the engine's copy into a
//! `GridSnapshot`. Prints, for each, the editor thread's milliseconds per second of
//! output and the output's bytes per second, with the mirror's and session's counts.
//! No window, and no GPU unless `--renderer` (which also hands each snapshot to an
//! offscreen renderer, the copy `Engine` makes per frame).
//!
//! usage: cargo run --release -p petra --example flood_bench -- [yes|cat|both] [--mib N]
//!        [--size COLSxROWS] [--renderer] [--view]
//!
//! `--view` takes what a window shows in normal state (`terminal_view_rows`, the buffer
//! with point) instead of the live screen.

use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use petra::edom_terminal::{GridSnapshot, Rgb};
use petra::{BufferId, Editor, Renderer};

/// The app takes the terminals' updates once a frame at most.
const FRAME: Duration = Duration::from_micros(8_333);
const MARKER: &str = "edom-flood-done";
/// After the marker: long enough for the resync after the flood (RESYNC_QUIET) to land.
const SETTLE: Duration = Duration::from_millis(400);

struct Options {
    cases: Vec<&'static str>,
    mib: usize,
    cols: u16,
    rows: u16,
    renderer: bool,
    view: bool,
}

fn options() -> Result<Options, String> {
    let mut options = Options {
        cases: vec!["yes", "cat"],
        mib: 50,
        cols: 200,
        rows: 60,
        renderer: false,
        view: false,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "yes" => options.cases = vec!["yes"],
            "cat" => options.cases = vec!["cat"],
            "both" => options.cases = vec!["yes", "cat"],
            "--renderer" => options.renderer = true,
            "--view" => options.view = true,
            "--mib" => {
                options.mib = args
                    .next()
                    .and_then(|n| n.parse().ok())
                    .ok_or("--mib takes a number")?;
            }
            "--size" => {
                let size = args.next().ok_or("--size takes COLSxROWS")?;
                let (cols, rows) = size.split_once('x').ok_or("--size takes COLSxROWS")?;
                options.cols = cols.parse().map_err(|_| "bad columns")?;
                options.rows = rows.parse().map_err(|_| "bad rows")?;
            }
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(options)
}

/// A file of `mib` MiB of numbered lines of varied text and length, as a log or source
/// tree prints.
fn big_file(dir: &std::path::Path, mib: usize) -> std::io::Result<std::path::PathBuf> {
    use std::io::Write;
    let path = dir.join("flood.txt");
    let mut out = std::io::BufWriter::new(std::fs::File::create(&path)?);
    let words = [
        "terminal",
        "flood",
        "row",
        "scrollback",
        "grid",
        "edom",
        "petra",
        "session",
        "a",
        "of",
        "the",
        "copy",
        "line",
        "shared",
        "renderer",
        "core",
    ];
    let mut written = 0usize;
    let mut n = 0usize;
    while written < mib * 1024 * 1024 {
        let mut line = format!("{n:>9} ");
        for i in 0..(n * 7 % 23) {
            line.push_str(words[(n + i * 5) % words.len()]);
            line.push(' ');
        }
        line.push('\n');
        out.write_all(line.as_bytes())?;
        written += line.len();
        n += 1;
    }
    out.flush()?;
    Ok(path)
}

/// An executable script that the terminal runs as its shell (it is given `-l`, which it
/// ignores): a pause for the size to settle, the flood, the marker, then it waits.
fn script(dir: &std::path::Path, name: &str, flood: &str) -> std::io::Result<String> {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    std::fs::write(
        &path,
        format!("#!/bin/sh\nsleep 0.5\n{flood}\necho {MARKER}\nexec sleep 600\n"),
    )?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
    Ok(path.display().to_string())
}

fn percentile(sorted: &[Duration], p: f64) -> Duration {
    if sorted.is_empty() {
        return Duration::ZERO;
    }
    let rank = ((p * sorted.len() as f64).ceil() as usize).clamp(1, sorted.len());
    sorted[rank - 1]
}

/// What the engine does for a terminal each frame (`Engine::sync_terminals`): the grid,
/// or the normal-state view, into the snapshot, and the snapshot to the renderer.
struct Shown {
    snapshot: GridSnapshot,
    seen: u64,
}

fn show(
    editor: &Editor,
    buffer: BufferId,
    shown: &mut Shown,
    view: bool,
    renderer: Option<&mut Renderer>,
) {
    if view {
        let Some(view) = editor.terminal_view_rows(buffer, None, 1) else {
            return;
        };
        shown.snapshot.update_from_grid(&view.grid, 0);
    } else {
        let Some(grid) = editor.terminal_grid(buffer) else {
            return;
        };
        if grid.generation == shown.seen {
            return;
        }
        shown.snapshot.update_from_grid(grid, shown.seen);
        shown.seen = grid.generation;
    }
    if let Some(renderer) = renderer {
        renderer.set_terminal_grid(buffer, &shown.snapshot);
    }
}

fn screen_has(editor: &Editor, buffer: BufferId, text: &str) -> bool {
    editor
        .terminal_grid(buffer)
        .is_some_and(|grid| grid.rows.iter().any(|row| row.line().contains(text)))
}

fn run(
    case: &str,
    shell: &str,
    options: &Options,
    renderer: &mut Option<Renderer>,
) -> Result<(), String> {
    let mut editor = Editor::new();
    let (wake, woken): (_, Receiver<()>) = channel();
    editor.set_background_waker(Arc::new(move || {
        let _ = wake.send(());
    }));
    editor.set_terminal_shell(shell);
    let buffer = editor
        .open_terminal(None, Some(case))
        .map_err(|e| format!("{e:?}"))?;
    editor.set_terminal_size(buffer, options.cols, options.rows);
    let mut shown = Shown {
        snapshot: GridSnapshot::new(0, 0, Rgb::default(), Rgb::default()),
        seen: 0,
    };
    let mut polls: Vec<Duration> = Vec::new();
    let mut busy = Duration::ZERO;
    let mut first_byte: Option<Instant> = None;
    let mut marker: Option<Instant> = None;
    let started = Instant::now();
    let mut last_poll = Instant::now();
    loop {
        let _ = woken.recv_timeout(FRAME);
        // At most once a frame, as the app does.
        let since = last_poll.elapsed();
        if since < FRAME {
            std::thread::sleep(FRAME - since);
        }
        last_poll = Instant::now();
        let one = Instant::now();
        editor.poll_background();
        show(&editor, buffer, &mut shown, options.view, renderer.as_mut());
        let took = one.elapsed();
        if first_byte.is_some() {
            polls.push(took);
            busy += took;
        }
        // Outside the time taken: what the bench itself looks at.
        if first_byte.is_none()
            && editor
                .terminal_session_stats(buffer)
                .is_some_and(|stats| stats.bytes > 0)
        {
            first_byte = Some(Instant::now());
        }
        if marker.is_none() && screen_has(&editor, buffer, MARKER) {
            marker = Some(Instant::now());
        }
        if marker.is_some_and(|at| at.elapsed() >= SETTLE) {
            break;
        }
        if started.elapsed() > Duration::from_secs(600) {
            return Err(format!("{case}: no marker after 10 minutes"));
        }
    }
    let (Some(first), Some(end)) = (first_byte, marker) else {
        return Err(format!("{case}: no output"));
    };
    let output = end.duration_since(first).as_secs_f64().max(1e-6);
    let session = editor
        .terminal_session_stats(buffer)
        .ok_or("no session stats")?;
    let mirror = editor.terminal_stats(buffer).ok_or("no mirror stats")?;
    polls.sort();
    let ms = busy.as_secs_f64() * 1e3;
    println!(
        "{case:>4}: {:.1} MiB in {output:.2} s ({:.1} MiB/s); editor thread {ms:.1} ms, \
         {:.2} ms per second of output; per frame p50 {:.3} ms p99 {:.3} ms max {:.3} ms \
         ({} frames)",
        session.bytes as f64 / (1024.0 * 1024.0),
        session.bytes as f64 / (1024.0 * 1024.0) / output,
        ms / output,
        percentile(&polls, 0.5).as_secs_f64() * 1e3,
        percentile(&polls, 0.99).as_secs_f64() * 1e3,
        polls.last().copied().unwrap_or_default().as_secs_f64() * 1e3,
        polls.len(),
    );
    println!(
        "      mirror: {} updates, {} rows, {} history lines, {} resyncs taken, apply {:.1} ms \
         (max {:.3} ms); session: {} looks, {} resyncs (longest {:?}), longest chunk under \
         the lock {:?}; buffer {} lines",
        mirror.updates,
        mirror.rows_mirrored,
        mirror.history_lines,
        mirror.history_resets,
        mirror.total_apply.as_secs_f64() * 1e3,
        mirror.max_apply.as_secs_f64() * 1e3,
        session.publishes,
        session.resyncs,
        session.max_resync,
        session.max_chunk_hold,
        editor.buffer(buffer).map_or(0, |b| b.len_lines()),
    );
    let _ = editor.remove_buffer(buffer);
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let options = options()?;
    let dir = std::env::temp_dir().join(format!("edom-flood-bench-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let mut renderer = if options.renderer {
        Some(Renderer::try_new()?)
    } else {
        None
    };
    println!(
        "flood bench: {}x{}, {} MiB, {}{}",
        options.cols,
        options.rows,
        options.mib,
        if options.view {
            "normal-state view"
        } else {
            "live screen"
        },
        if options.renderer {
            ", snapshots to an offscreen renderer"
        } else {
            ""
        },
    );
    for case in options.cases.clone() {
        let shell = match case {
            "yes" => script(
                &dir,
                "yes.sh",
                &format!("yes | head -c {}", options.mib * 1024 * 1024),
            )?,
            _ => {
                let file = big_file(&dir, options.mib)?;
                script(&dir, "cat.sh", &format!("cat '{}'", file.display()))?
            }
        };
        run(case, &shell, &options, &mut renderer)?;
    }
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}
