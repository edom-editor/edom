//! A terminal buffer of the editor, with a real shell on a pty, drawn by the engine's grid
//! pass: the join of the core's terminals (TERM-0008 to TERM-0013) and the renderer's
//! (TERM-0014 to TERM-0019). Skipped, visibly, on a machine with no usable GPU.

use std::time::{Duration, Instant};

use petra::edom_core::{KeyChord, NamedKey};
use petra::{Engine, Frame, Session};

const WAIT: Duration = Duration::from_secs(15);

fn engine(name: &str) -> Option<Engine> {
    let mut session = Session::headless(edom_dist::editor());
    session.editor.set_evil(true);
    session.editor.set_terminal_shell("/bin/sh");
    match Engine::new(session) {
        Ok(mut engine) => {
            engine.resize(1200, 800, 2.0);
            Some(engine)
        }
        Err(error) => {
            edom_test_support::skip("gpu", &format!("{name}: {error}"));
            None
        }
    }
}

fn frame(engine: &mut Engine) -> Frame {
    let mut frame = Frame::new(0, 0);
    engine.render_to_frame(&mut frame).expect("a frame");
    frame
}

/// Pump and draw until `done` holds; false after `WAIT`.
fn until(engine: &mut Engine, done: impl Fn(&Engine) -> bool) -> bool {
    let started = Instant::now();
    while started.elapsed() < WAIT {
        engine.pump();
        if engine.needs_redraw() {
            frame(engine);
        }
        if done(engine) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

fn type_line(engine: &mut Engine, text: &str) {
    for c in text.chars() {
        engine.key(KeyChord::char(c));
    }
    engine.key(KeyChord::named(NamedKey::Return));
}

fn has_line(engine: &Engine, buffer: u64, line: &str) -> bool {
    engine
        .editor()
        .buffer(buffer)
        .is_some_and(|b| b.text().lines().any(|l| l.trim_end() == line))
}

#[test]
fn a_shell_in_a_terminal_buffer_is_drawn_by_the_grid_pass_and_fills_its_window() {
    let Some(mut engine) = engine("a_shell_in_a_terminal_buffer_is_drawn_by_the_grid_pass") else {
        return;
    };
    engine.session_mut().run_command("terminal", None);
    let term = engine.editor().current_buffer();
    assert!(
        engine.editor().is_terminal(term),
        "{:?}",
        engine.editor().message()
    );

    // The first frame puts the terminal in a pane and tells its pty the pane's size.
    frame(&mut engine);
    let panes = engine.terminal_panes().to_vec();
    assert_eq!(panes.len(), 1, "{panes:?}");
    let pane = panes[0];
    assert_eq!(pane.buffer, term);
    assert!(pane.cols > 20 && pane.rows > 5, "{pane:?}");
    let (cell_w, cell_h) = engine.terminal_cell_size();
    assert!(u32::from(pane.cols) * cell_w <= pane.rect.width + cell_w);
    assert!(u32::from(pane.rows) * cell_h <= pane.rect.height + cell_h);
    assert_eq!(
        engine.editor().terminal_size(term),
        Some((pane.cols, pane.rows))
    );

    // The program sees that size, and its output reaches the buffer and the drawn grid.
    assert!(until(&mut engine, |e| !e
        .editor()
        .buffer(term)
        .map(|b| b.text())
        .unwrap_or_default()
        .trim()
        .is_empty()));
    type_line(&mut engine, "stty size");
    let expected = format!("{} {}", pane.rows, pane.cols);
    assert!(
        until(&mut engine, |e| has_line(e, term, &expected)),
        "{:?}",
        engine.editor().buffer(term).map(|b| b.text())
    );
    type_line(&mut engine, "printf '\\033[41m RED \\033[0m\\n'");
    assert!(until(&mut engine, |e| has_line(e, term, " RED")));
    let drawn = frame(&mut engine);
    // A red background is on screen: the program's colour came through the grid pass (the
    // buffer's mirrored text has no colours, so the text path could not draw it).
    let red = drawn
        .pixels
        .iter()
        .filter(|&&p| {
            let (r, g, b) = ((p >> 16) & 0xFF, (p >> 8) & 0xFF, p & 0xFF);
            r > 150 && r > g + 60 && r > b + 60
        })
        .count();
    if let Ok(dir) = std::env::var("EDOM_TEST_FRAMES") {
        let _ = std::fs::write(format!("{dir}/terminal_live.bmp"), drawn.to_bmp());
    }
    assert!(red > 50, "{red} red pixels");

    // The theme's colours: the terminal's default background is the editor's white.
    let corner = drawn.pixels[(pane.rect.y + pane.rect.height - 2) as usize * drawn.width as usize
        + (pane.rect.x + pane.rect.width - 2) as usize];
    assert_eq!(corner & 0xFF_FFFF, 0xFF_FFFF, "{corner:#x}");

    // The cursor follows evil's state: a bar in insert state, a block at point in normal
    // state, which moves into the lines above with `k`. Counted in the theme's cursor
    // colour inside the cell the pane says the cursor is in.
    let cursor = |e: &Engine| e.terminal_panes()[0].cursor.expect("a cursor");
    let blue = |frame: &Frame, r: petra::Rect| {
        let mut n = 0;
        for y in r.y..r.y + r.height {
            for x in r.x..r.x + r.width {
                let p = frame.pixels[(y * frame.width + x) as usize] & 0xFF_FFFF;
                n += usize::from(p == 0x2F_6FDE);
            }
        }
        n
    };
    let cell = |r: petra::Rect| (r.width * r.height) as usize;
    let drawn = frame(&mut engine);
    let bar = cursor(&engine);
    let bar_blue = blue(&drawn, bar);
    assert!(
        bar_blue > 0 && bar_blue < cell(bar) / 3,
        "{bar_blue} of {}",
        cell(bar)
    );
    engine.key(KeyChord::named(NamedKey::Escape));
    let drawn = frame(&mut engine);
    let block = cursor(&engine);
    assert!(
        blue(&drawn, block) > cell(block) / 2,
        "{} of {}",
        blue(&drawn, block),
        cell(block)
    );
    assert_eq!(block.y, bar.y);
    engine.key(KeyChord::char('k'));
    engine.key(KeyChord::char('k'));
    let drawn = frame(&mut engine);
    let up = cursor(&engine);
    assert_eq!(up.y + 2 * cell_h, block.y, "{up:?} {block:?}");
    assert!(blue(&drawn, up) > cell(up) / 3);
    engine.key(KeyChord::char('i'));
    let drawn = frame(&mut engine);
    let back = cursor(&engine);
    assert!(blue(&drawn, back) < cell(back) / 3);

    // Splitting the window halves the rows the terminal gets.
    engine.session_mut().run_command("split-window-below", None);
    frame(&mut engine);
    frame(&mut engine);
    let rows = engine.editor().terminal_size(term).map(|(_, rows)| rows);
    assert!(rows.is_some_and(|rows| rows < pane.rows), "{rows:?}");

    // Killing the buffer takes its grid away from the renderer.
    let name = engine.editor().buffer_name(term).unwrap().to_owned();
    engine.editor_mut().run_command_with_args(
        "kill-buffer",
        None,
        vec![petra::edom_core::Value::Str(name)],
    );
    assert!(!engine.editor().is_terminal(term));
    frame(&mut engine);
    frame(&mut engine);
    assert!(engine.terminal_panes().iter().all(|p| p.buffer != term));
}

/// The trackpad scrolls a terminal by its pixels (EN-0006): a part of a line moves the view
/// back into the scrollback by that much while the shell keeps the keyboard, the grid is
/// drawn that far down, and back down at the live screen the view is live again.
#[test]
fn the_trackpad_scrolls_a_terminal_by_pixels() {
    let Some(mut engine) = engine("the_trackpad_scrolls_a_terminal_by_pixels") else {
        return;
    };
    engine.session_mut().run_command("terminal", None);
    let term = engine.editor().current_buffer();
    frame(&mut engine);
    type_line(
        &mut engine,
        "i=0; while [ $i -lt 200 ]; do i=$((i+1)); echo row$i; done",
    );
    assert!(until(&mut engine, |e| has_line(e, term, "row200")));
    frame(&mut engine);
    let window = engine.editor().selected_window();
    let live = engine.scroll_position(window).expect("a position");
    let pane = engine.terminal_panes()[0];
    let (x, y) = (
        (pane.grid.x + pane.grid.width / 2) as f32,
        (pane.grid.y + pane.grid.height / 2) as f32,
    );
    let cell_h = engine.terminal_cell_size().1 as f32;
    let part = (cell_h * 0.6).round();
    // Part of a line: the view is that far up, the shell still has the keys.
    assert!(engine.wheel_at(x, y, petra::WheelDelta::Pixels(part)));
    assert!(engine.editor().terminal_shows_buffer(term));
    assert!(engine.editor().terminal_keys_owner() == Some(term));
    frame(&mut engine);
    assert_eq!(engine.scroll_position(window), Some(live - part));
    // The grid starts above the box by what is left of its first row.
    let pane = engine.terminal_panes()[0];
    assert_eq!(pane.grid.y, pane.rect.y, "cut at the box's top");
    // More: past a line.
    assert!(engine.wheel_at(x, y, petra::WheelDelta::Pixels(part)));
    frame(&mut engine);
    assert_eq!(engine.scroll_position(window), Some(live - 2.0 * part));
    // Down past the live screen.
    assert!(engine.wheel_at(x, y, petra::WheelDelta::Pixels(-cell_h * 5.0)));
    assert!(!engine.editor().terminal_shows_buffer(term));
    frame(&mut engine);
    assert_eq!(engine.scroll_position(window), Some(live));
}

/// In normal state `C-u` and `C-d` (and `<prior>`, `<next>`) scroll the terminal's view
/// with point, as in a buffer of text.
#[test]
fn normal_state_scroll_keys_move_a_terminals_view() {
    let Some(mut engine) = engine("normal_state_scroll_keys_move_a_terminals_view") else {
        return;
    };
    engine.session_mut().run_command("terminal", None);
    let term = engine.editor().current_buffer();
    frame(&mut engine);
    type_line(
        &mut engine,
        "i=0; while [ $i -lt 200 ]; do i=$((i+1)); echo row$i; done",
    );
    assert!(until(&mut engine, |e| has_line(e, term, "row200")));
    frame(&mut engine);
    engine.key(KeyChord::named(NamedKey::Escape));
    frame(&mut engine);
    assert!(engine.editor().terminal_shows_buffer(term));
    let window = engine.editor().selected_window();
    let live = engine.scroll_position(window).expect("a position");
    let cell_h = engine.terminal_cell_size().1 as f32;
    engine.key(KeyChord::ctrl('u'));
    frame(&mut engine);
    let up = engine.scroll_position(window).expect("a position");
    assert!(up < live - cell_h * 3.0, "C-u scrolled: {live} -> {up}");
    engine.key(KeyChord::ctrl('u'));
    frame(&mut engine);
    let further = engine.scroll_position(window).expect("a position");
    assert!(further < up, "C-u again: {up} -> {further}");
    engine.key(KeyChord::ctrl('d'));
    frame(&mut engine);
    assert_eq!(engine.scroll_position(window), Some(up), "C-d back");
    engine.key(KeyChord::named(NamedKey::PageUp));
    frame(&mut engine);
    assert_eq!(
        engine.scroll_position(window),
        Some(up - cell_h),
        "<prior> one line"
    );
}

// spec: platform/terminals#R177
#[test]
fn a_full_screen_program_that_asks_for_no_shape_gets_the_insert_state_bar() {
    let Some(mut engine) = engine("a_full_screen_program_gets_the_bar") else {
        return;
    };
    engine.session_mut().run_command("terminal", None);
    let term = engine.editor().current_buffer();
    frame(&mut engine);
    assert!(until(&mut engine, |e| !e
        .editor()
        .buffer(term)
        .map(|b| b.text())
        .unwrap_or_default()
        .trim()
        .is_empty()));
    // The cursor's pixels in the theme's cursor colour, inside the cell the pane says it
    // is in: a bar covers under a third of the cell, a block over half.
    let lit = |engine: &mut Engine| {
        let drawn = frame(engine);
        let cursor = engine.renderer().theme().cursor & 0xFF_FFFF;
        let r = engine.terminal_panes()[0].cursor.expect("a cursor");
        let mut n = 0;
        for y in r.y..r.y + r.height {
            for x in r.x..r.x + r.width {
                n +=
                    usize::from(drawn.pixels[(y * drawn.width + x) as usize] & 0xFF_FFFF == cursor);
            }
        }
        (n, (r.width * r.height) as usize)
    };
    // The alternate screen, and no shape asked for, as Claude Code runs.
    type_line(&mut engine, "printf '\\033[?1049h'; echo FULL");
    assert!(until(&mut engine, |e| has_line(e, term, "FULL")));
    assert!(until(&mut engine, |e| e
        .editor()
        .terminal_grid(term)
        .is_some_and(|grid| grid.alternate_screen)));
    let (n, cell) = lit(&mut engine);
    assert!(n > 0 && n < cell / 3, "a bar: {n} of {cell}");
    // A shape the program asks for is kept, as vim's.
    type_line(&mut engine, "printf '\\033[2 q'; echo BLOCK");
    assert!(until(&mut engine, |e| has_line(e, term, "BLOCK")));
    let (n, cell) = lit(&mut engine);
    assert!(n > cell / 2, "a block: {n} of {cell}");
    // The default asked for again: the bar.
    type_line(&mut engine, "printf '\\033[0 q'; echo DEFAULT");
    assert!(until(&mut engine, |e| has_line(e, term, "DEFAULT")));
    let (n, cell) = lit(&mut engine);
    assert!(n > 0 && n < cell / 3, "a bar again: {n} of {cell}");
}

/// An engine whose terminal's program prints `output`, and nothing else, on a first key.
fn printing(name: &str, output: &'static str) -> Option<(Engine, u64)> {
    use petra::edom_core::{FakeReply, FakeTerminal, MemNet, MemProcesses};
    let mut engine = engine(name)?;
    let processes = MemProcesses::new();
    processes.pty_program("prints", move |_| {
        let mut left = Some(output);
        FakeTerminal::new("", move |_| FakeReply {
            output: left.take().unwrap_or_default().into(),
            exit: None,
        })
    });
    let editor = engine.editor_mut();
    editor.set_fetcher(std::sync::Arc::new(MemNet::new()));
    editor.set_process_runner(std::sync::Arc::new(processes));
    editor.set_terminal_shell("prints");
    engine.session_mut().run_command("terminal", None);
    let term = engine.editor().current_buffer();
    frame(&mut engine);
    engine.key(KeyChord::char('x'));
    assert!(until(&mut engine, |e| {
        let text = e.editor().buffer(term).map(|b| b.text());
        text.is_some_and(|text| text.contains("END"))
    }));
    frame(&mut engine);
    Some((engine, term))
}

/// The middle of cell (`column`, `row`) of the terminal shown.
fn cell(engine: &Engine, column: u32, row: u32) -> (f32, f32) {
    let pane = engine.terminal_panes()[0];
    let (w, h) = engine.terminal_cell_size();
    (
        (pane.grid.x + column * w + w / 2) as f32,
        (pane.grid.y + row * h + h / 2) as f32,
    )
}

fn pages(engine: &Engine) -> Vec<String> {
    let editor = engine.editor();
    editor
        .buffers()
        .into_iter()
        .filter_map(|b| editor.page(b).map(|page| page.url().to_owned()))
        .collect()
}

/// A click on a URL in a terminal opens it when the button comes up, while the program has
/// the keyboard and in normal state, whether or not the program takes the mouse; the
/// pointer is a hand over it.
// spec: platform/terminals#R180
#[test]
fn a_click_on_a_url_in_a_terminal_opens_it() {
    const PLAIN: &str = "\x1b[?1049hfirst\r\n  see https://example.com/docs.\r\nEND";
    const MOUSE: &str =
        "\x1b[?1049h\x1b[?1003h\x1b[?1006hfirst\r\n  see https://example.com/docs.\r\nEND";
    for output in [PLAIN, MOUSE] {
        for normal in [false, true] {
            let Some((mut engine, term)) = printing("a_click_on_a_url_opens_it", output) else {
                return;
            };
            let modes = engine.editor().terminal_modes(term).unwrap();
            assert_eq!(
                modes.mouse != petra::edom_core::TerminalMouseTracking::None,
                output == MOUSE
            );
            if normal {
                engine
                    .editor_mut()
                    .run_command("terminal-normal-state", None);
                frame(&mut engine);
            }
            let now = Instant::now();
            // Off the URL: its full stop, the blanks before it, the empty rest of the row.
            for column in [30, 3, 60] {
                let (x, y) = cell(&engine, column, 1);
                assert_eq!(engine.pointer_at(x, y, now), petra::Pointer::Default);
                engine.click_at(x, y, now);
                assert!(engine.text_drag_release().is_none());
                assert_eq!(pages(&engine), [""; 0], "column {column}");
            }
            let (x, y) = cell(&engine, 29, 1);
            assert_eq!(engine.pointer_at(x, y, now), petra::Pointer::Hand);
            engine.click_at(x, y, now);
            assert_eq!(pages(&engine), [""; 0], "not before the button is up");
            assert!(engine.text_drag_release().is_some());
            assert_eq!(pages(&engine), ["https://example.com/docs"]);
            assert_eq!(
                engine.editor().message(),
                Some("Following https://example.com/docs")
            );
        }
    }
}

/// A press on a URL that is dragged selects, as anywhere in a terminal, even when the
/// pointer comes back to where it was.
// spec: platform/terminals#R180
#[test]
fn a_drag_from_a_url_in_a_terminal_selects_and_opens_nothing() {
    let Some((mut engine, _)) = printing(
        "a_drag_from_a_url_selects",
        "first\r\n  see https://example.com/docs\r\nEND",
    ) else {
        return;
    };
    engine
        .editor_mut()
        .run_command("terminal-normal-state", None);
    frame(&mut engine);
    let now = Instant::now();
    let (x, y) = cell(&engine, 6, 1);
    engine.click_at(x, y, now);
    let (x2, y2) = cell(&engine, 10, 1);
    assert!(engine.text_drag_to(x2, y2, now));
    assert!(engine.text_drag_release().is_none());
    engine.key(KeyChord::char('y'));
    assert_eq!(
        engine.editor().kill_ring().last().map(String::as_str),
        Some("https")
    );
    engine.click_at(x, y, now);
    engine.text_drag_to(x2, y2, now);
    engine.text_drag_to(x, y, now);
    assert!(engine.text_drag_release().is_none());
    assert_eq!(pages(&engine), [""; 0]);
}

/// A click in a terminal's view of its scrollback is on the line and the column seen there.
// spec: platform/terminals#R180
#[test]
fn a_click_in_a_terminals_scrollback_is_on_what_is_seen_there() {
    let Some(mut engine) = engine("a_click_in_a_terminals_scrollback") else {
        return;
    };
    engine.session_mut().run_command("terminal", None);
    let term = engine.editor().current_buffer();
    frame(&mut engine);
    type_line(
        &mut engine,
        "i=0; while [ $i -lt 200 ]; do i=$((i+1)); echo row$i; done",
    );
    // All of it: a burst's scrollback is taken a little after its last lines.
    assert!(until(&mut engine, |e| (1..=200).all(|i| has_line(
        e,
        term,
        &format!("row{i}")
    ))));
    engine.key(KeyChord::named(NamedKey::Escape));
    frame(&mut engine);
    engine.key(KeyChord::ctrl('u'));
    frame(&mut engine);
    let (x, y) = cell(&engine, 3, 2);
    engine.click_at(x, y, Instant::now());
    engine.text_drag_release();
    let top = engine.editor().terminal_view(term, None).map(|v| v.top);
    let leaf = engine.editor().buffer(term).unwrap();
    let line = leaf.line_of(leaf.point());
    let shown = leaf.text().lines().nth(line).unwrap_or("").to_owned();
    assert!(shown.starts_with("row"), "{shown:?} (live from {top:?})");
    assert_eq!(leaf.point() - leaf.line_start(line), 3, "{shown:?}");
    let position = engine
        .scroll_position(engine.editor().selected_window())
        .expect("a position");
    let first = (position / engine.terminal_cell_size().1 as f32).round() as usize;
    assert_eq!(line, first + 2, "the third row of the view");
}
