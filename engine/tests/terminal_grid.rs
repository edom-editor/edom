//! The terminal grid pass, offscreen: snapshots in, pixels out, through the public API
//! (docs/design/decisions/terminal.md, TERM-0015 to TERM-0019). The tests are skipped, visibly, on
//! a machine with no usable GPU.

use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Mutex, OnceLock};

use petra::edom_core::Direction;
use petra::edom_terminal::snapshot::{Cursor, CursorShape, UnderlineStyle};
use petra::edom_terminal::{GridSnapshot, Palette, Rgb, Terminal};
use petra::{BufferId, Editor, Frame, Rect, Renderer, TerminalPane, Theme};

type Job = Box<dyn FnOnce(&mut Renderer) + Send>;
type Request = (Job, Sender<std::thread::Result<()>>);

/// Run `test` with a renderer of its own, made for it: for a test about what a renderer
/// keeps between frames (atlases, views), which the shared one would bring from the tests
/// before.
fn with_fresh_renderer(name: &str, test: impl FnOnce(&mut Renderer)) {
    match Renderer::try_new() {
        Ok(mut renderer) => test(&mut renderer),
        Err(error) => edom_test_support::skip("gpu", &format!("{name}: {error}")),
    }
}

/// One renderer for every test here, on a thread of its own (a renderer is not `Send`):
/// making a device and compiling the shaders per test would dominate the run.
fn worker() -> Option<&'static Mutex<Sender<Request>>> {
    static WORKER: OnceLock<Option<Mutex<Sender<Request>>>> = OnceLock::new();
    WORKER
        .get_or_init(|| {
            let (jobs, queue) = channel::<Request>();
            let (ready, is_ready) = channel();
            std::thread::spawn(move || {
                let mut renderer = match Renderer::try_new() {
                    Ok(renderer) => renderer,
                    Err(error) => {
                        eprintln!("terminal grid tests will be skipped: {error}");
                        let _ = ready.send(false);
                        return;
                    }
                };
                let _ = ready.send(true);
                for (job, reply) in queue {
                    // Each test starts where a fresh renderer would: frame 1 only.
                    renderer.use_frame(1);
                    for frame in renderer.frames() {
                        renderer.forget_frame(frame);
                    }
                    renderer.set_scale_factor(1.0);
                    renderer.set_theme(Theme::default());
                    renderer.reset_scroll();
                    renderer.clear_terminal_grids();
                    let result = catch_unwind(AssertUnwindSafe(|| job(&mut renderer)));
                    let _ = reply.send(result);
                }
            });
            is_ready.recv().unwrap_or(false).then(|| Mutex::new(jobs))
        })
        .as_ref()
}

fn with_renderer(name: &str, test: impl FnOnce(&mut Renderer) + Send + 'static) {
    let Some(worker) = worker() else {
        edom_test_support::skip("gpu", &format!("{name}: no usable GPU adapter"));
        return;
    };
    let (reply, result) = channel();
    worker
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .send((Box::new(test), reply))
        .expect("the renderer thread is running");
    if let Err(panic) = result.recv().expect("the renderer thread answers") {
        resume_unwind(panic);
    }
}

const FG: Rgb = Rgb::new(0xE0, 0xE0, 0xE0);
const BG: Rgb = Rgb::new(0x10, 0x10, 0x30);
const RED: Rgb = Rgb::new(0xD0, 0x20, 0x20);
const GREEN: Rgb = Rgb::new(0x20, 0xC0, 0x40);

fn buffer_of(editor: &Editor) -> BufferId {
    editor
        .window_buffer(editor.selected_window())
        .expect("a buffer")
}

fn draw(renderer: &mut Renderer, editor: &Editor, width: u32, height: u32) -> Frame {
    let mut frame = Frame::new(width, height);
    renderer.render(editor, &mut frame);
    // To look at the frames: EDOM_TERMINAL_FRAMES=/some/dir cargo test -p petra --test all -- terminal_grid::
    if let Ok(dir) = std::env::var("EDOM_TERMINAL_FRAMES") {
        static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let _ = std::fs::write(format!("{dir}/frame-{n:03}.bmp"), frame.to_bmp());
    }
    frame
}

fn pane(renderer: &Renderer) -> TerminalPane {
    *renderer
        .terminal_panes()
        .first()
        .expect("a window showed the terminal")
}

/// The rectangle of cell (`col`, `row`) of the pane's grid.
fn cell_rect(renderer: &Renderer, pane: &TerminalPane, col: u32, row: u32) -> Rect {
    let (cw, ch) = renderer.terminal_cell_size();
    Rect {
        x: pane.grid.x + col * cw,
        y: pane.grid.y + row * ch,
        width: cw,
        height: ch,
    }
}

fn pixel(frame: &Frame, x: u32, y: u32) -> u32 {
    frame.pixels[(y * frame.width + x) as usize]
}

fn close(a: u32, b: u32) -> bool {
    [16, 8, 0]
        .iter()
        .all(|shift| ((a >> shift) & 0xFF).abs_diff((b >> shift) & 0xFF) <= 2)
}

fn count_in(frame: &Frame, rect: Rect, color: u32) -> usize {
    let mut n = 0;
    for y in rect.y..rect.y + rect.height {
        for x in rect.x..rect.x + rect.width {
            n += usize::from(close(pixel(frame, x, y), color));
        }
    }
    n
}

fn area(rect: Rect) -> usize {
    (rect.width * rect.height) as usize
}

fn pixels_of(frame: &Frame, rect: Rect) -> Vec<u32> {
    let mut out = Vec::new();
    for y in rect.y..rect.y + rect.height {
        for x in rect.x..rect.x + rect.width {
            out.push(pixel(frame, x, y));
        }
    }
    out
}

fn grid(cols: u16, rows: u16) -> GridSnapshot {
    GridSnapshot::new(cols, rows, FG, BG)
}

#[test]
fn a_coloured_cell_has_its_colour_at_its_pixels() {
    with_renderer("a_coloured_cell_has_its_colour_at_its_pixels", |renderer| {
        let editor = Editor::new();
        let mut snapshot = grid(20, 5);
        snapshot.write(3, 2, " ", FG, RED);
        renderer.set_terminal_grid(buffer_of(&editor), &snapshot);
        let frame = draw(renderer, &editor, 400, 200);
        let pane = pane(renderer);
        assert_eq!(pane.grid.x, pane.rect.x);
        let red = cell_rect(renderer, &pane, 3, 2);
        assert_eq!(count_in(&frame, red, RED.to_u32()), area(red), "{red:?}");
        // Its neighbours have the default background.
        let next = cell_rect(renderer, &pane, 4, 2);
        assert_eq!(count_in(&frame, next, BG.to_u32()), area(next));
        let above = cell_rect(renderer, &pane, 3, 1);
        assert_eq!(count_in(&frame, above, BG.to_u32()), area(above));
        // No pixel was left transparent (read back as black): vello cleared exactly the
        // grid's rectangle and the pass drew all of it.
        assert!(frame.pixels.iter().all(|p| *p != 0));
    });
}

#[test]
fn glyphs_are_drawn_in_their_colour_and_bold_differs() {
    with_renderer(
        "glyphs_are_drawn_in_their_colour_and_bold_differs",
        |renderer| {
            let editor = Editor::new();
            let mut snapshot = grid(20, 3);
            snapshot.write(0, 0, "M", GREEN, BG);
            snapshot.write(1, 0, "M", GREEN, BG);
            snapshot.cell_mut(1, 0).unwrap().bold = true;
            renderer.set_terminal_grid(buffer_of(&editor), &snapshot);
            let frame = draw(renderer, &editor, 400, 200);
            let pane = pane(renderer);
            let plain = cell_rect(renderer, &pane, 0, 0);
            let bold = cell_rect(renderer, &pane, 1, 0);
            // Ink of the glyph's colour: green over the dark background, whatever the coverage.
            let mut green = 0;
            for y in plain.y..plain.y + plain.height {
                for x in plain.x..plain.x + plain.width {
                    let p = pixel(&frame, x, y);
                    let (r, g, b) = ((p >> 16) & 0xFF, (p >> 8) & 0xFF, p & 0xFF);
                    green += usize::from(g > 0x60 && g > r + 0x40 && g > b + 0x20);
                }
            }
            assert!(green > 5, "{green} pixels of the glyph's colour");
            assert_ne!(pixels_of(&frame, plain), pixels_of(&frame, bold));
            let ink = |rect| area(rect) - count_in(&frame, rect, BG.to_u32());
            assert!(ink(bold) > ink(plain), "bold has more ink");
        },
    );
}

#[test]
fn a_wide_character_covers_two_cells() {
    with_renderer("a_wide_character_covers_two_cells", |renderer| {
        let editor = Editor::new();
        let mut snapshot = grid(20, 3);
        snapshot.write(2, 1, "日", FG, BG);
        assert!(snapshot.cell(2, 1).unwrap().wide);
        renderer.set_terminal_grid(buffer_of(&editor), &snapshot);
        let frame = draw(renderer, &editor, 400, 200);
        let pane = pane(renderer);
        let ink = |col| {
            let rect = cell_rect(renderer, &pane, col, 1);
            area(rect) - count_in(&frame, rect, BG.to_u32())
        };
        assert!(ink(2) > 10, "left half: {}", ink(2));
        assert!(ink(3) > 10, "right half: {}", ink(3));
        assert_eq!(ink(1), 0);
        assert_eq!(ink(4), 0);
    });
}

#[test]
fn the_cursor_is_where_the_snapshot_says_in_each_shape() {
    with_renderer(
        "the_cursor_is_where_the_snapshot_says_in_each_shape",
        |renderer| {
            let theme = Theme::default();
            let editor = Editor::new();
            let buffer = buffer_of(&editor);
            let mut snapshot = grid(20, 4);
            let mut seen = Vec::new();
            for shape in [
                CursorShape::Block,
                CursorShape::Bar,
                CursorShape::Underline,
                CursorShape::HollowBlock,
            ] {
                snapshot.next_generation();
                snapshot.cursor = Some(Cursor {
                    col: 5,
                    row: 2,
                    shape,
                    visible: true,
                    blink: false,
                });
                renderer.set_terminal_grid(buffer, &snapshot);
                let frame = draw(renderer, &editor, 400, 200);
                let pane = pane(renderer);
                let cell = cell_rect(renderer, &pane, 5, 2);
                assert_eq!(pane.cursor, Some(cell), "{shape:?}");
                let blue = count_in(&frame, cell, theme.cursor);
                match shape {
                    CursorShape::Block => assert_eq!(blue, area(cell)),
                    _ => assert!(blue > 0 && blue < area(cell) / 2, "{shape:?}: {blue}"),
                }
                // Nothing of the cursor's colour elsewhere in the grid.
                assert_eq!(count_in(&frame, pane.grid, theme.cursor), blue, "{shape:?}");
                // Bar on the left, underline at the bottom, hollow on every edge.
                let left = Rect { width: 1, ..cell };
                let bottom = Rect {
                    y: cell.y + cell.height - 1,
                    height: 1,
                    ..cell
                };
                let right = Rect {
                    x: cell.x + cell.width - 1,
                    width: 1,
                    ..cell
                };
                let on = |rect| count_in(&frame, rect, theme.cursor) == area(rect);
                match shape {
                    CursorShape::Bar => assert!(on(left) && !on(bottom) && !on(right)),
                    CursorShape::Underline => assert!(on(bottom) && !on(left)),
                    CursorShape::HollowBlock => assert!(on(left) && on(bottom) && on(right)),
                    CursorShape::Block => {}
                }
                seen.push(pixels_of(&frame, cell));
            }
            seen.dedup();
            assert_eq!(seen.len(), 4, "four different cursors");

            // No cursor: no cursor colour.
            snapshot.next_generation();
            snapshot.cursor = None;
            renderer.set_terminal_grid(buffer, &snapshot);
            let frame = draw(renderer, &editor, 400, 200);
            assert_eq!(count_in(&frame, pane(renderer).grid, theme.cursor), 0);
        },
    );
}

#[test]
fn inverse_swaps_the_colours_and_selection_has_the_themes() {
    with_renderer(
        "inverse_swaps_the_colours_and_selection_has_the_themes",
        |renderer| {
            let theme = Theme::default();
            let editor = Editor::new();
            let mut snapshot = grid(20, 3);
            snapshot.write(0, 0, "  ", RED, BG);
            snapshot.cell_mut(0, 0).unwrap().inverse = true;
            snapshot.cell_mut(1, 0).unwrap().selected = true;
            renderer.set_terminal_grid(buffer_of(&editor), &snapshot);
            let frame = draw(renderer, &editor, 400, 200);
            let pane = pane(renderer);
            let inverse = cell_rect(renderer, &pane, 0, 0);
            let selected = cell_rect(renderer, &pane, 1, 0);
            assert_eq!(count_in(&frame, inverse, RED.to_u32()), area(inverse));
            assert_eq!(count_in(&frame, selected, theme.selection), area(selected));
        },
    );
}

#[test]
fn underline_styles_differ() {
    with_renderer("underline_styles_differ", |renderer| {
        let editor = Editor::new();
        let mut snapshot = grid(20, 3);
        let styles = [
            UnderlineStyle::None,
            UnderlineStyle::Single,
            UnderlineStyle::Double,
            UnderlineStyle::Curly,
            UnderlineStyle::Dotted,
            UnderlineStyle::Dashed,
        ];
        // Each style on three blank cells, so that dotted and dashed show their pattern.
        for (i, style) in styles.iter().enumerate() {
            for col in 0..3 {
                snapshot
                    .cell_mut((i * 3 + col) as u16, 1)
                    .unwrap()
                    .underline = *style;
            }
        }
        snapshot.cell_mut(0, 2).unwrap().strikethrough = true;
        snapshot.cell_mut(0, 2).unwrap().ch = 'x';
        snapshot.cell_mut(1, 2).unwrap().ch = 'x';
        renderer.set_terminal_grid(buffer_of(&editor), &snapshot);
        let frame = draw(renderer, &editor, 400, 200);
        let pane = pane(renderer);
        let (cw, ch) = renderer.terminal_cell_size();
        let run = |i: u32| Rect {
            x: pane.grid.x + i * 3 * cw,
            y: pane.grid.y + ch,
            width: 3 * cw,
            height: ch,
        };
        let patterns: Vec<Vec<u32>> = (0..6).map(|i| pixels_of(&frame, run(i))).collect();
        assert_eq!(count_in(&frame, run(0), BG.to_u32()), area(run(0)), "none");
        for i in 0..6 {
            for j in i + 1..6 {
                assert_ne!(patterns[i], patterns[j], "{:?} {:?}", styles[i], styles[j]);
            }
        }
        // Underlines are drawn in the foreground colour.
        assert!(count_in(&frame, run(1), FG.to_u32()) >= (3 * cw) as usize);
        // Strikethrough adds ink to the same glyph.
        let struck = cell_rect(renderer, &pane, 0, 2);
        let plain = cell_rect(renderer, &pane, 1, 2);
        assert!(count_in(&frame, struck, FG.to_u32()) > count_in(&frame, plain, FG.to_u32()));
    });
}

#[test]
fn box_drawing_joins_across_cells() {
    with_renderer("box_drawing_joins_across_cells", |renderer| {
        for scale in [1.0, 2.0] {
            renderer.set_scale_factor(scale);
            let editor = Editor::new();
            let mut snapshot = grid(20, 6);
            snapshot.write(0, 0, "┌────┐", FG, BG);
            snapshot.write(0, 1, "│    │", FG, BG);
            snapshot.write(0, 2, "│    │", FG, BG);
            snapshot.write(0, 3, "└────┘", FG, BG);
            snapshot.write(0, 4, "━━━━", FG, BG);
            snapshot.write(0, 5, "████", FG, BG);
            renderer.set_terminal_grid(buffer_of(&editor), &snapshot);
            let frame = draw(renderer, &editor, 800, 400);
            let pane = pane(renderer);
            let (cw, ch) = renderer.terminal_cell_size();
            let fg = FG.to_u32();
            // The top line: a pixel row inked from the corner's middle to the other corner.
            let top = cell_rect(renderer, &pane, 2, 0);
            let row = (top.y..top.y + ch)
                .find(|&y| close(pixel(&frame, top.x, y), fg))
                .expect("a line in ─");
            let (from, to) = (pane.grid.x + cw, pane.grid.x + 5 * cw);
            for x in from..to {
                assert!(
                    close(pixel(&frame, x, row), fg),
                    "gap at x {x}, scale {scale}"
                );
            }
            // The left side: a pixel column inked from the top row to the bottom row.
            let side = cell_rect(renderer, &pane, 0, 1);
            let column = (side.x..side.x + cw)
                .find(|&x| close(pixel(&frame, x, side.y), fg))
                .expect("a line in │");
            for y in pane.grid.y + ch..pane.grid.y + 3 * ch {
                assert!(
                    close(pixel(&frame, column, y), fg),
                    "gap at y {y}, scale {scale}"
                );
            }
            // The corners meet their lines.
            assert!(
                close(pixel(&frame, column, row), fg),
                "corner, scale {scale}"
            );
            // The full blocks fill their cells, seams included.
            let blocks = Rect {
                x: pane.grid.x,
                y: pane.grid.y + 5 * ch,
                width: 4 * cw,
                height: ch,
            };
            assert_eq!(count_in(&frame, blocks, fg), area(blocks), "scale {scale}");
            renderer.remove_terminal_grid(buffer_of(&editor));
        }
    });
}

#[test]
fn two_panes_clip_to_their_rectangles() {
    with_renderer("two_panes_clip_to_their_rectangles", |renderer| {
        let mut editor = Editor::new();
        let left = editor.selected_window();
        let right = editor
            .split_window(left, Direction::Right, None)
            .expect("split");
        let other = editor.create_buffer("other");
        editor.set_window_buffer(right, other).expect("show");
        // Grids much larger than either window.
        let mut red = grid(200, 60);
        let mut green = grid(200, 60);
        for row in 0..60 {
            red.write(0, row, &" ".repeat(200), FG, RED);
            green.write(0, row, &" ".repeat(200), FG, GREEN);
        }
        renderer.set_terminal_grid(buffer_of(&editor), &red);
        renderer.set_terminal_grid(other, &green);
        let frame = draw(renderer, &editor, 640, 240);
        let panes = renderer.terminal_panes().to_vec();
        assert_eq!(panes.len(), 2);
        let of = |window| *panes.iter().find(|p| p.window == window).expect("drawn");
        let (l, r) = (of(left), of(right));
        assert!(l.grid.x + l.grid.width <= r.grid.x, "{l:?} {r:?}");
        let everything = Rect {
            x: 0,
            y: 0,
            width: 640,
            height: 240,
        };
        let reds = count_in(&frame, everything, RED.to_u32());
        let greens = count_in(&frame, everything, GREEN.to_u32());
        assert_eq!(reds, area(l.grid), "red only in the left pane");
        assert_eq!(greens, area(r.grid), "green only in the right pane");
        assert_eq!(count_in(&frame, l.grid, RED.to_u32()), area(l.grid));
        assert_eq!(count_in(&frame, r.grid, GREEN.to_u32()), area(r.grid));
        assert!(
            frame.pixels.iter().all(|p| *p != 0),
            "nothing left transparent"
        );
        // The cells that fit are what the pane reports for sizing the pty.
        let (cw, ch) = renderer.terminal_cell_size();
        assert_eq!(u32::from(l.cols), l.rect.width / cw);
        assert_eq!(u32::from(l.rows), l.rect.height / ch);
        // The mode lines are still drawn: not overwritten by the grid.
        let mode_line = renderer.mode_line().expect("mode line").rect;
        assert_eq!(count_in(&frame, mode_line, RED.to_u32()), 0);
    });
}

#[test]
fn one_dirty_row_uploads_one_row_and_a_second_identical_frame_nothing() {
    with_renderer(
        "one_dirty_row_uploads_one_row_and_a_second_identical_frame_nothing",
        |renderer| {
            let editor = Editor::new();
            let buffer = buffer_of(&editor);
            let mut snapshot = grid(40, 10);
            for row in 0..10 {
                snapshot.write(0, row, &format!("line {row} of the grid"), FG, BG);
            }
            renderer.set_terminal_grid(buffer, &snapshot);
            renderer.take_stats();
            draw(renderer, &editor, 600, 300);
            let first = renderer.take_stats().terminal;
            assert_eq!(first.rows_built, 10);
            assert_eq!(first.rows_uploaded, 10);
            // (How many glyphs were rasterised depends on what earlier tests left in the
            // shared renderer's atlas.)
            let atlas = renderer.terminal_atlas();

            // The same frame again: nothing built, uploaded, shaped or rasterised.
            let frame = draw(renderer, &editor, 600, 300);
            let again = renderer.take_stats().terminal;
            assert_eq!(
                (again.rows_built, again.rows_uploaded, again.glyphs_shaped),
                (0, 0, 0)
            );
            assert_eq!(again.glyphs_rasterised, 0);
            assert_eq!(renderer.terminal_atlas(), atlas, "the atlas did not grow");
            assert_eq!(again.panes, 1);
            // Nothing of the interface is over the pane: the grid is drawn over vello's
            // frame, which left the grid's place alone.
            assert_eq!(again.overlaid, 0);

            // Typing: one row changes.
            snapshot.next_generation();
            snapshot.write(20, 4, "x", FG, BG);
            renderer.set_terminal_grid(buffer, &snapshot);
            let typed = draw(renderer, &editor, 600, 300);
            let stats = renderer.take_stats().terminal;
            assert_eq!((stats.rows_built, stats.rows_uploaded), (1, 1));
            assert_ne!(frame, typed);

            // A snapshot that skipped a generation is taken whole, but only changed rows
            // go to the GPU.
            snapshot.next_generation();
            snapshot.next_generation();
            snapshot.write(21, 4, "y", FG, BG);
            renderer.set_terminal_grid(buffer, &snapshot);
            draw(renderer, &editor, 600, 300);
            let stats = renderer.take_stats().terminal;
            assert_eq!((stats.rows_built, stats.rows_uploaded), (10, 1));
        },
    );
}

#[test]
fn a_scroll_by_one_line_uploads_one_row_and_draws_the_same_as_a_fresh_grid() {
    with_renderer(
        "a_scroll_by_one_line_uploads_one_row_and_draws_the_same_as_a_fresh_grid",
        |renderer| {
            let editor = Editor::new();
            let buffer = buffer_of(&editor);
            let lines: Vec<String> = (0..30).map(|i| format!("y {i} ║ █ ─")).collect();
            let fill = |snapshot: &mut GridSnapshot, first: usize| {
                for row in 0..12u16 {
                    snapshot.write(
                        0,
                        row,
                        &format!("{:<30}", lines[first + row as usize]),
                        FG,
                        BG,
                    );
                }
            };
            let mut snapshot = grid(30, 12);
            fill(&mut snapshot, 0);
            renderer.set_terminal_grid(buffer, &snapshot);
            draw(renderer, &editor, 600, 300);
            renderer.take_stats();
            for first in 1..4 {
                snapshot.next_generation();
                fill(&mut snapshot, first);
                renderer.set_terminal_grid(buffer, &snapshot);
                let scrolled = draw(renderer, &editor, 600, 300);
                let stats = renderer.take_stats().terminal;
                assert_eq!(stats.scrolls, 1, "after {first}");
                assert_eq!(stats.rows_uploaded, 1, "after {first}");
                // The same pixels as the same grid drawn from nothing.
                renderer.remove_terminal_grid(buffer);
                let mut fresh = grid(30, 12);
                fill(&mut fresh, first);
                renderer.set_terminal_grid(buffer, &fresh);
                let drawn = draw(renderer, &editor, 600, 300);
                assert!(scrolled == drawn, "after {first}");
                renderer.remove_terminal_grid(buffer);
                renderer.set_terminal_grid(buffer, &snapshot);
                draw(renderer, &editor, 600, 300);
                renderer.take_stats();
            }
        },
    );
}

#[test]
fn a_terminal_fed_recorded_output_is_drawn_from_its_snapshot() {
    with_renderer(
        "a_terminal_fed_recorded_output_is_drawn_from_its_snapshot",
        |renderer| {
            let editor = Editor::new();
            let buffer = buffer_of(&editor);
            let mut term = Terminal::new(40, 8).expect("terminal");
            let palette = Palette::xterm(FG, BG);
            // What `ls --color` writes: a directory in bold blue, an executable in green.
            term.feed(b"\x1b[0m\x1b[01;34mbench\x1b[0m  \x1b[01;32mrun.sh\x1b[0m  notes.txt\r\n");
            let mut snapshot = GridSnapshot::new(1, 1, FG, BG);
            let dirty = term.take_dirty();
            snapshot.update_from(&term, &dirty, &palette);
            renderer.set_terminal_grid(buffer, &snapshot);
            let frame = draw(renderer, &editor, 600, 300);
            let pane = pane(renderer);
            let blue = palette.colors[4].to_u32();
            let green = palette.colors[2].to_u32();
            let bench = Rect {
                width: 5 * renderer.terminal_cell_size().0,
                ..cell_rect(renderer, &pane, 0, 0)
            };
            assert!(count_in(&frame, bench, blue) > 10);
            assert_eq!(count_in(&frame, bench, green), 0);
            // The cursor is at the start of the next line.
            assert_eq!(pane.cursor, Some(cell_rect(renderer, &pane, 0, 1)));
        },
    );
}

#[test]
fn a_frame_without_terminals_is_untouched_by_the_pass() {
    with_renderer(
        "a_frame_without_terminals_is_untouched_by_the_pass",
        |renderer| {
            let editor = Editor::new();
            let before = draw(renderer, &editor, 300, 120);
            renderer.take_stats();
            renderer.set_terminal_grid(buffer_of(&editor), &grid(10, 3));
            draw(renderer, &editor, 300, 120);
            renderer.remove_terminal_grid(buffer_of(&editor));
            renderer.take_stats();
            let after = draw(renderer, &editor, 300, 120);
            assert_eq!(before, after);
            assert_eq!(renderer.take_stats().terminal, Default::default());
            assert!(renderer.terminal_panes().is_empty());
        },
    );
}

/// `yes` in a real terminal: every line it writes scrolls the screen by one. The library
/// reports every row dirty; the pass finds the scroll and uploads only what is new.
#[test]
fn a_terminal_scrolled_by_output_uploads_only_the_new_rows() {
    with_renderer(
        "a_terminal_scrolled_by_output_uploads_only_the_new_rows",
        |renderer| {
            let editor = Editor::new();
            let buffer = buffer_of(&editor);
            let mut term = Terminal::new(40, 12).expect("terminal");
            let palette = Palette::xterm(FG, BG);
            let mut snapshot = GridSnapshot::new(1, 1, FG, BG);
            let step = |term: &mut Terminal, bytes: &[u8], snapshot: &mut GridSnapshot| {
                term.feed(bytes);
                let dirty = term.take_dirty();
                snapshot.update_from(term, &dirty, &palette);
            };
            // Fill the screen first, numbered so that no two lines are the same.
            for i in 0..12 {
                step(&mut term, format!("line {i}\r\n").as_bytes(), &mut snapshot);
            }
            renderer.set_terminal_grid(buffer, &snapshot);
            draw(renderer, &editor, 600, 300);
            renderer.take_stats();
            for i in 12..20 {
                step(&mut term, format!("line {i}\r\n").as_bytes(), &mut snapshot);
                renderer.set_terminal_grid(buffer, &snapshot);
                draw(renderer, &editor, 600, 300);
                let stats = renderer.take_stats().terminal;
                assert_eq!(stats.scrolls, 1, "line {i}");
                // The line written (now one up from the bottom) and the empty line with
                // the cursor at the bottom.
                assert!(stats.rows_uploaded <= 2, "line {i}: {stats:?}");
            }
        },
    );
}

#[test]
fn colour_emoji_keep_their_colours() {
    with_renderer("colour_emoji_keep_their_colours", |renderer| {
        let editor = Editor::new();
        let mut snapshot = grid(20, 3);
        snapshot.write(0, 0, "🙂", FG, BG);
        renderer.set_terminal_grid(buffer_of(&editor), &snapshot);
        let frame = draw(renderer, &editor, 400, 200);
        let pane = pane(renderer);
        let (cw, ch) = renderer.terminal_cell_size();
        let face = Rect {
            width: 2 * cw,
            height: ch,
            ..cell_rect(renderer, &pane, 0, 0)
        };
        // Yellow: red and green well above blue. The foreground is a grey and the
        // background a dark blue, so a tinted glyph has none.
        let mut yellow = 0;
        for y in face.y..face.y + face.height {
            for x in face.x..face.x + face.width {
                let p = pixel(&frame, x, y);
                let (r, g, b) = ((p >> 16) & 0xFF, (p >> 8) & 0xFF, p & 0xFF);
                yellow += usize::from(r > 0xA0 && g > 0x80 && b + 0x60 < g);
            }
        }
        assert!(yellow > 10, "{yellow} yellow pixels");
    });
}

/// A view scrolled by pixels (EN-0006): the grid is drawn `n` pixels up and cut at the box,
/// with nothing built or uploaded; only the pass's uniform changed.
#[test]
fn an_offset_moves_the_grid_up_by_its_pixels_and_uploads_nothing() {
    with_renderer(
        "an_offset_moves_the_grid_up_by_its_pixels_and_uploads_nothing",
        |renderer| {
            let editor = Editor::new();
            let buffer = buffer_of(&editor);
            // A row more than fits whole, as a scrolled view has.
            let mut snapshot = grid(40, 11);
            for row in 0..11 {
                let bg = if row % 2 == 0 { RED } else { GREEN };
                snapshot.write(0, row, &format!("row {row} of the grid"), FG, bg);
            }
            renderer.set_terminal_grid(buffer, &snapshot);
            let before = draw(renderer, &editor, 600, 300);
            let shown = pane(renderer);
            renderer.take_stats();
            let n = 7;
            renderer.set_terminal_offset(buffer, n as f32);
            let after = draw(renderer, &editor, 600, 300);
            let stats = renderer.take_stats().terminal;
            assert_eq!((stats.rows_built, stats.rows_uploaded), (0, 0));
            let moved = pane(renderer);
            assert_eq!(moved.grid.y, shown.grid.y, "cut at the box's top");
            assert_eq!(moved.rows, shown.rows, "the pty's size does not change");
            // Every pixel of the box is the one n pixels below it before.
            let rect = moved.rect;
            let (x0, x1) = (rect.x, rect.x + rect.width.min(shown.grid.width));
            for y in rect.y..rect.y + rect.height - n {
                for x in x0..x1 {
                    assert_eq!(pixel(&after, x, y), pixel(&before, x, y + n), "({x}, {y})");
                }
            }
        },
    );
}

// spec: engine/rendering#R41
#[test]
fn frames_on_displays_of_different_scales_each_draw_the_terminal_crisply() {
    with_fresh_renderer(
        "frames_on_displays_of_different_scales_each_draw_the_terminal_crisply",
        |renderer| {
            let mut editor = Editor::new();
            let term = buffer_of(&editor);
            let mut snapshot = grid(20, 3);
            snapshot.write(0, 0, "Mg", GREEN, BG);
            snapshot.write(2, 0, "日", FG, BG);
            snapshot.write(0, 1, "edom", FG, BG);
            renderer.set_terminal_grid(term, &snapshot);
            // What one frame alone draws at each scale: the first two rows of cells.
            let rows = |renderer: &Renderer, frame: &Frame| {
                let pane = pane(renderer);
                let (cw, ch) = renderer.terminal_cell_size();
                let rect = Rect {
                    x: pane.grid.x,
                    y: pane.grid.y,
                    width: 6 * cw,
                    height: 2 * ch,
                };
                (pixels_of(frame, rect), cw, ch)
            };
            renderer.set_scale_factor(2.0);
            let alone_2x = draw(renderer, &editor, 400, 200);
            let alone_2x = rows(renderer, &alone_2x);
            renderer.set_scale_factor(1.0);
            let alone_1x = draw(renderer, &editor, 400, 200);
            let alone_1x = rows(renderer, &alone_1x);
            assert_ne!(alone_1x.0.len(), alone_2x.0.len());

            // A second frame shows the terminal too (WIN-0020), on a 2x display; the first
            // stays on a 1x one.
            let second = editor.make_frame().unwrap();
            editor.focus_frame(1).unwrap();
            renderer.use_frame(second);
            renderer.set_scale_factor(2.0);
            renderer.use_frame(1);
            renderer.set_scale_factor(1.0);
            // Each frame draws the cells at its own scale as a frame alone at that scale
            // does. Not pixel for pixel: two atlases pack their glyphs in another order, and
            // the anti-aliased edges differ with it. Per cell: the same size, ink in the
            // same cells, about as much of it, and in the same place.
            let like = |got: &(Vec<u32>, u32, u32), want: &(Vec<u32>, u32, u32), what: &str| {
                let ((got, gw, gh), (want, ww, wh)) = (got, want);
                assert_eq!((gw, gh), (ww, wh), "{what}: drawn at another scale");
                assert_eq!(got.len(), want.len(), "{what}: drawn at another scale");
                let (cw, ch) = (*ww as usize, *wh as usize);
                let width = 6 * cw;
                // The ink of one cell: how many pixels, and their bounding box.
                let cell = |px: &[u32], col: usize, row: usize| {
                    let mut count: usize = 0;
                    let mut bbox: Option<(usize, usize, usize, usize)> = None;
                    for y in row * ch..(row + 1) * ch {
                        for x in col * cw..(col + 1) * cw {
                            if px[y * width + x] != BG.to_u32() {
                                count += 1;
                                bbox = Some(match bbox {
                                    None => (x, y, x, y),
                                    Some((x0, y0, x1, y1)) => {
                                        (x0.min(x), y0.min(y), x1.max(x), y1.max(y))
                                    }
                                });
                            }
                        }
                    }
                    (count, bbox)
                };
                for row in 0..2 {
                    for col in 0..6 {
                        let (gc, gb) = cell(got, col, row);
                        let (wc, wb) = cell(want, col, row);
                        let at = format!("{what}, cell {col},{row}");
                        assert_eq!(gb.is_some(), wb.is_some(), "{at}: ink {gc} vs {wc}");
                        let near = |a: usize, b: usize| a.abs_diff(b) <= 2;
                        if let (Some(g), Some(w)) = (gb, wb) {
                            assert!(
                                near(g.0, w.0)
                                    && near(g.1, w.1)
                                    && near(g.2, w.2)
                                    && near(g.3, w.3),
                                "{at}: ink at {g:?}, want {w:?}"
                            );
                        }
                        assert!(
                            gc.abs_diff(wc) * 4 <= wc.max(8),
                            "{at}: {gc} inked pixels, want about {wc}"
                        );
                    }
                }
            };
            for _ in 0..2 {
                renderer.use_frame(1);
                let one = draw(renderer, &editor, 400, 200);
                like(&rows(renderer, &one), &alone_1x, "the 1x frame");
                renderer.use_frame(second);
                let two = draw(renderer, &editor, 400, 200);
                like(&rows(renderer, &two), &alone_2x, "the 2x frame");
            }
            let mut scales = renderer.terminal_atlas_scales();
            scales.sort_by(f32::total_cmp);
            assert_eq!(scales, vec![1.0, 2.0], "an atlas per scale");
            // Drawn again, neither frame empties the other's atlas or draws a glyph again.
            renderer.take_stats();
            for frame in [1, second, 1, second] {
                renderer.use_frame(frame);
                draw(renderer, &editor, 400, 200);
            }
            let stats = renderer.take_stats().terminal;
            assert_eq!(stats.glyphs_rasterised, 0, "{stats:?}");
            assert_eq!(stats.atlas_resets, 0, "{stats:?}");
            assert!(renderer.terminal_atlas().glyphs > 0);
            // The 2x frame gone, its atlas goes with it.
            renderer.use_frame(1);
            renderer.forget_frame(second);
            assert_eq!(renderer.terminal_atlas_scales(), vec![1.0]);
        },
    );
}
