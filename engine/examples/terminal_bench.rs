//! Frame cost of a 200x60 terminal grid at scale 2: the terminal grid pass against the
//! vello text path, offscreen, four cases (nothing changed, one row, every row, a scroll by
//! one line). Prints a table of CPU and GPU time per frame at the median and the 99th
//! percentile (docs/design/measurements.md, "Terminal grid pass").
//!
//! usage: cargo run --release -p petra --example terminal_bench -- [frames]
//!
//! Timing is the bench harness's (`bench/src/render_stage.rs`): CPU is what the thread that
//! handles input pays, `RenderTimings::scene + submit` (scene build, the grid's CPU work,
//! vello's resolve and the submission of both passes), plus, for the terminal, handing the
//! snapshot to the renderer; GPU is the wait for the GPU after submission
//! (`Renderer::wait_for_gpu`). Nothing is read back.

use std::time::{Duration, Instant};

use petra::edom_core::{Op, TxnSource};
use petra::edom_terminal::{GridSnapshot, Palette, Rgb};
use petra::{BufferId, Editor, Renderer};

const COLS: u16 = 200;
const ROWS: u16 = 60;

#[derive(Clone, Copy)]
enum Case {
    Unchanged,
    OneRow,
    EveryRow,
    Scroll,
}

impl Case {
    fn name(self) -> &'static str {
        match self {
            Case::Unchanged => "nothing changed",
            Case::OneRow => "one row changed (typing)",
            Case::EveryRow => "every row changed (full redraw)",
            Case::Scroll => "scroll by one line",
        }
    }
}

const CASES: [Case; 4] = [Case::Unchanged, Case::OneRow, Case::EveryRow, Case::Scroll];

/// A line of dense text: printable ASCII from `seed`, 200 columns.
fn line(seed: usize) -> String {
    // The seed in digits first, so that every seed gives another line.
    let mut line = format!("{seed:>10} ");
    line.extend(
        (line.len()..usize::from(COLS))
            .map(|i| char::from(b'!' + ((seed * 7 + i * 13) % 94) as u8)),
    );
    line
}

/// Write line `seed` into row `row` with a colour change every few cells.
fn styled_row(grid: &mut GridSnapshot, row: u16, seed: usize, palette: &Palette) {
    let text = line(seed);
    for (col, ch) in text.chars().enumerate() {
        let cell = grid.cell_mut(col as u16, row).expect("in the grid");
        cell.ch = ch;
        cell.extra = None;
        cell.fg = palette.colors[1 + (col / 3 + seed) % 14];
        cell.bg = if (col / 7 + seed).is_multiple_of(5) {
            palette.colors[236]
        } else {
            palette.background
        };
        cell.bold = (col + seed).is_multiple_of(11);
        cell.underline = Default::default();
    }
    grid.mark_dirty(row);
}

/// The seed of row `row` in frame `i` of the full-redraw case: no line repeats, so no
/// row's content can be found elsewhere on screen or in a cache.
fn fresh(row: u16, i: usize) -> usize {
    usize::from(row) * 97 + (i + 1) * 7919
}

struct Samples {
    cpu: Vec<u64>,
    gpu: Vec<u64>,
    uploaded: u64,
}

fn percentile(sorted: &[u64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = ((p * sorted.len() as f64).ceil() as usize).clamp(1, sorted.len());
    sorted[rank - 1] as f64 / 1e6
}

fn report(path: &str, case: Case, mut s: Samples, frames: usize) {
    s.cpu.sort_unstable();
    s.gpu.sort_unstable();
    println!(
        "| {path} | {} | {:.3} | {:.3} | {:.3} | {:.3} | {:.1} |",
        case.name(),
        percentile(&s.cpu, 0.5),
        percentile(&s.cpu, 0.99),
        percentile(&s.gpu, 0.5),
        percentile(&s.gpu, 0.99),
        s.uploaded as f64 / frames as f64,
    );
}

fn frame(
    renderer: &mut Renderer,
    editor: &Editor,
    size: (u32, u32),
    before: Duration,
    samples: &mut Samples,
) {
    let timings = renderer
        .submit_offscreen(editor, size.0, size.1)
        .expect("submit");
    let start = Instant::now();
    renderer.wait_for_gpu().expect("gpu");
    let gpu = start.elapsed();
    samples
        .cpu
        .push((before + timings.scene + timings.submit).as_nanos() as u64);
    samples.gpu.push(gpu.as_nanos() as u64);
    samples.uploaded += renderer.take_stats().terminal.rows_uploaded;
}

fn terminal(renderer: &mut Renderer, case: Case, frames: usize, size: (u32, u32)) -> Samples {
    let editor = Editor::new();
    let buffer: BufferId = editor.window_buffer(editor.selected_window()).unwrap();
    let palette = Palette::xterm(Rgb::new(0xE0, 0xE0, 0xE0), Rgb::new(0x10, 0x10, 0x18));
    let mut grid = GridSnapshot::new(COLS, ROWS, palette.foreground, palette.background);
    for row in 0..ROWS {
        styled_row(&mut grid, row, usize::from(row), &palette);
    }
    renderer.set_terminal_grid(buffer, &grid);
    let mut samples = Samples {
        cpu: Vec::new(),
        gpu: Vec::new(),
        uploaded: 0,
    };
    let mut warm = Samples {
        cpu: Vec::new(),
        gpu: Vec::new(),
        uploaded: 0,
    };
    for i in 0..frames + 20 {
        let start = Instant::now();
        match case {
            Case::Unchanged => {}
            Case::OneRow => {
                grid.next_generation();
                let col = (i % usize::from(COLS)) as u16;
                let cell = grid.cell_mut(col, 30).unwrap();
                cell.ch = char::from(b'a' + (i % 26) as u8);
                grid.mark_dirty(30);
                renderer.set_terminal_grid(buffer, &grid);
            }
            Case::EveryRow => {
                grid.next_generation();
                for row in 0..ROWS {
                    styled_row(&mut grid, row, fresh(row, i), &palette);
                }
                renderer.set_terminal_grid(buffer, &grid);
            }
            Case::Scroll => {
                grid.next_generation();
                for row in 0..ROWS {
                    styled_row(&mut grid, row, usize::from(row) + i + 1, &palette);
                }
                renderer.set_terminal_grid(buffer, &grid);
            }
        }
        let before = start.elapsed();
        // The first frames fill the atlas and make the buffers; they are not counted.
        let into = if i < 20 { &mut warm } else { &mut samples };
        frame(renderer, &editor, size, before, into);
    }
    renderer.remove_terminal_grid(buffer);
    samples
}

fn text_path(renderer: &mut Renderer, case: Case, frames: usize, size: (u32, u32)) -> Samples {
    let mut editor = Editor::new();
    let buffer = editor.window_buffer(editor.selected_window()).unwrap();
    let text = |first: usize| -> String {
        (first..first + usize::from(ROWS))
            .map(line)
            .collect::<Vec<_>>()
            .join("\n")
    };
    let apply = |editor: &mut Editor, ops: &[Op]| {
        editor
            .apply_ops(buffer, ops, TxnSource::Native, None)
            .expect("edit");
    };
    apply(
        &mut editor,
        &[Op::Insert {
            pos: 0,
            text: text(0),
        }],
    );
    apply(&mut editor, &[Op::SetPoint { pos: 0 }]);
    let line_len = u64::from(COLS) + 1;
    let total = line_len * u64::from(ROWS) - 1;
    let mut samples = Samples {
        cpu: Vec::new(),
        gpu: Vec::new(),
        uploaded: 0,
    };
    let mut warm = Samples {
        cpu: Vec::new(),
        gpu: Vec::new(),
        uploaded: 0,
    };
    for i in 0..frames + 20 {
        let start = Instant::now();
        match case {
            Case::Unchanged => {}
            Case::OneRow => {
                let at = line_len * 30 + (i % usize::from(COLS)) as u64;
                let c = char::from(b'a' + (i % 26) as u8).to_string();
                apply(
                    &mut editor,
                    &[
                        Op::Delete {
                            start: at,
                            end: at + 1,
                        },
                        Op::Insert { pos: at, text: c },
                    ],
                );
            }
            Case::EveryRow => {
                apply(
                    &mut editor,
                    &[
                        Op::Delete {
                            start: 0,
                            end: total,
                        },
                        Op::Insert {
                            pos: 0,
                            text: (0..ROWS)
                                .map(|row| line(fresh(row, i)))
                                .collect::<Vec<_>>()
                                .join("\n"),
                        },
                        Op::SetPoint { pos: 0 },
                    ],
                );
            }
            Case::Scroll => {
                // The first line goes, a new one comes at the end: the other lines move up
                // one and keep their text.
                apply(
                    &mut editor,
                    &[
                        Op::Delete {
                            start: 0,
                            end: line_len,
                        },
                        Op::Insert {
                            pos: total - line_len,
                            text: format!("\n{}", line(usize::from(ROWS) + i)),
                        },
                        Op::SetPoint { pos: 0 },
                    ],
                );
            }
        }
        let before = start.elapsed();
        let into = if i < 20 { &mut warm } else { &mut samples };
        frame(renderer, &editor, size, before, into);
    }
    samples
}

fn main() {
    let frames: usize = std::env::args()
        .nth(1)
        .and_then(|n| n.parse().ok())
        .unwrap_or(300);
    let mut renderer = Renderer::try_new().expect("a GPU");
    renderer.set_scale_factor(2.0);
    let (cw, ch) = renderer.terminal_cell_size();
    // Room for 200x60 cells plus the window's padding, mode line and echo line.
    let size = (u32::from(COLS) * cw + 40, u32::from(ROWS) * ch + 4 * ch);
    println!(
        "{} | cell {cw}x{ch} px | frame {}x{} px | {frames} frames per case",
        renderer.adapter_name(),
        size.0,
        size.1
    );
    // Check that the grid fits.
    let editor = Editor::new();
    let buffer = editor.window_buffer(editor.selected_window()).unwrap();
    renderer.set_terminal_grid(
        buffer,
        &GridSnapshot::new(COLS, ROWS, Rgb::default(), Rgb::default()),
    );
    renderer.build_scene(&editor, size.0, size.1);
    let pane = renderer.terminal_panes()[0];
    assert!(pane.cols >= COLS && pane.rows >= ROWS, "{pane:?}");
    renderer.remove_terminal_grid(buffer);

    println!(
        "| path | case | CPU p50 ms | CPU p99 ms | GPU p50 ms | GPU p99 ms | rows uploaded per frame |"
    );
    println!("|---|---|---|---|---|---|---|");
    for case in CASES {
        let samples = terminal(&mut renderer, case, frames, size);
        report("grid pass", case, samples, frames);
    }
    for case in CASES {
        let samples = text_path(&mut renderer, case, frames, size);
        report("vello text", case, samples, frames);
    }
    // The same window with an empty buffer: what vello costs for the rest of the frame,
    // to subtract.
    let editor = Editor::new();
    let mut samples = Samples {
        cpu: Vec::new(),
        gpu: Vec::new(),
        uploaded: 0,
    };
    for i in 0..frames + 20 {
        let mut warm = Samples {
            cpu: Vec::new(),
            gpu: Vec::new(),
            uploaded: 0,
        };
        let into = if i < 20 { &mut warm } else { &mut samples };
        frame(&mut renderer, &editor, size, Duration::ZERO, into);
    }
    report("empty buffer", Case::Unchanged, samples, frames);
}
