//! CPU-side tests of the popup of candidates at point: where it goes, what it shows, how it
//! scrolls, and that it costs the rest of the frame nothing.

use std::time::Instant;

use edom_core::{Op, Popup, PopupKind, PopupRow, TxnSource};

use super::*;

fn rows(n: usize) -> Vec<PopupRow> {
    (0..n)
        .map(|i| {
            PopupRow::new(format!("candidate_{i}"))
                .kind(Some(PopupKind::Function))
                .annotation(format!("fn() -> u{i}"))
        })
        .collect()
}

/// An editor whose buffer has `lines` lines of text, point at the start of `line`.
fn editor_at(lines: usize, line: usize) -> Editor {
    let mut editor = Editor::new();
    let text: String = (0..lines)
        .map(|i| format!("let value{i} = {i};\n"))
        .collect();
    let buffer = editor.current_buffer();
    editor
        .apply_ops(
            buffer,
            &[Op::Insert { pos: 0, text }],
            TxnSource::Native,
            None,
        )
        .unwrap();
    let point = editor.buffer(buffer).unwrap().line_start(line);
    editor.set_point(buffer, point).unwrap();
    editor
}

/// Anchor a popup of `n` rows at the fifth character of point's line.
fn show(editor: &mut Editor, n: usize, selected: Option<usize>) -> usize {
    let buffer = editor.current_buffer();
    let anchor = editor.buffer(buffer).unwrap().point() + 4;
    editor.set_popup(
        "test",
        Some(Popup::new(buffer, anchor, rows(n)).with_selected(selected)),
    );
    anchor
}

// spec: engine/rendering#R50
#[test]
fn the_popup_is_below_the_anchor_with_its_text_under_it() {
    let mut view = View::new(1.0);
    let (cell_w, line_h) = cell(&view);
    let mut editor = editor_at(100, 3);
    sized(&mut view, &mut editor, 1000, 600);
    assert!(view.popup_rects().is_none());
    let anchor = show(&mut editor, 4, Some(1));
    build(&mut view, &editor, 1000, 600);
    let rects = view.popup_rects().expect("the popup is drawn").clone();
    let buffer = editor.current_buffer();
    let at = view.text_rect(&editor, buffer, anchor).unwrap();
    assert!(!rects.above);
    // Under the anchor's line, one line per candidate.
    assert_eq!(rects.rows.len(), 4);
    assert_eq!(
        rects.rows[0].y,
        at.y + at.height + 1,
        "below a one-pixel border"
    );
    assert!(rects.rows.iter().all(|row| row.height == line_h));
    assert_eq!((rects.first, rects.selected), (0, Some(1)));
    // The candidates' column starts under the anchor: a border, half a cell of padding
    // and two cells of kind letter to its left.
    let text_x = rects.rect.x + 1 + cell_w / 2 + 2 * cell_w;
    assert!(text_x.abs_diff(at.x) <= 1, "{text_x} vs {}", at.x);
    // Wide enough for the longest candidate and its annotation.
    assert!(rects.rect.width >= cell_w * ("candidate_3".len() + "fn() -> u3".len()) as u32);

    // The popup of another buffer is not drawn, nor one that was taken away.
    editor.set_popup("test", None);
    build(&mut view, &editor, 1000, 600);
    assert!(view.popup_rects().is_none());
}

// spec: engine/rendering#R50
#[test]
fn the_popup_goes_above_when_there_is_no_room_below_and_stays_in_the_window() {
    let mut view = View::new(1.0);
    // Point on the last line in view (22 lines fit).
    let mut editor = editor_at(30, 21);
    sized(&mut view, &mut editor, 1000, 400);
    sized(&mut view, &mut editor, 1000, 400);
    assert_eq!(view.visible_rows(), 22);
    let buffer = editor.current_buffer();
    let top = editor.window_top_line(editor.selected_window()).unwrap();
    let point = editor.buffer(buffer).unwrap().line_start(top + 21);
    editor.set_point(buffer, point).unwrap();
    sized(&mut view, &mut editor, 1000, 400);
    let anchor = show(&mut editor, 6, Some(0));
    build(&mut view, &editor, 1000, 400);
    let rects = view.popup_rects().unwrap().clone();
    let at = view.text_rect(&editor, buffer, anchor).unwrap();
    let text = view.window_frames()[0].text.unwrap();
    assert!(
        at.y + 2 * at.height > text.y + text.height,
        "point is on the last line: {at:?} {text:?} {}",
        editor.window_top_line(editor.selected_window()).unwrap()
    );
    assert!(rects.above);
    assert_eq!(rects.rect.y + rects.rect.height, at.y);
    assert_eq!(rects.rows.len(), 6);

    // At the right edge of a narrow window it is pushed left to stay inside.
    let mut view = View::new(1.0);
    let mut editor = Editor::new();
    let line = "x".repeat(30);
    type_text(&mut editor, &line);
    sized(&mut view, &mut editor, 300, 300);
    let buffer = editor.current_buffer();
    editor.set_popup(
        "test",
        Some(Popup::new(buffer, 28, rows(3)).with_selected(Some(0))),
    );
    build(&mut view, &editor, 300, 300);
    let rects = view.popup_rects().unwrap();
    assert!(rects.rect.x + rects.rect.width <= 300);
}

#[test]
fn at_most_ten_rows_are_shown_scrolled_to_keep_the_selection_in_view() {
    let mut view = View::new(1.0);
    let mut editor = editor_at(100, 2);
    editor.set_popup_rows(edom_core::RowLimit::Rows(10));
    sized(&mut view, &mut editor, 1000, 800);
    show(&mut editor, 30, Some(0));
    build(&mut view, &editor, 1000, 800);
    let rects = view.popup_rects().unwrap();
    assert_eq!(rects.rows.len(), 10);
    assert_eq!(rects.first, 0);
    // Down to the twelfth: the window moves just enough.
    for selected in 1..=11 {
        editor.select_popup_row("test", Some(selected));
        build(&mut view, &editor, 1000, 800);
    }
    let rects = view.popup_rects().unwrap();
    assert_eq!((rects.first, rects.selected), (2, Some(9)));
    // Back up by one: the selection moves inside the window, which stays.
    editor.select_popup_row("test", Some(10));
    build(&mut view, &editor, 1000, 800);
    assert_eq!(view.popup_rects().unwrap().first, 2);
    // Round to the first: the window follows.
    editor.select_popup_row("test", Some(0));
    build(&mut view, &editor, 1000, 800);
    assert_eq!(view.popup_rects().unwrap().first, 0);
    // A new popup starts at the top.
    editor.select_popup_row("test", Some(29));
    build(&mut view, &editor, 1000, 800);
    assert_eq!(view.popup_rects().unwrap().first, 20);
    let buffer = editor.current_buffer();
    let point = editor.buffer(buffer).unwrap().point();
    editor.set_popup("test", Some(Popup::new(buffer, point, rows(30))));
    build(&mut view, &editor, 1000, 800);
    assert_eq!(view.popup_rects().unwrap().first, 0);
}

// spec: engine/rendering#R51
#[test]
fn showing_and_moving_through_the_popup_restyles_and_lays_out_nothing() {
    let mut view = View::new(1.0);
    let mut editor = editor_at(10_000, 40);
    sized(&mut view, &mut editor, 1000, 600);
    sized(&mut view, &mut editor, 1000, 600);
    let cursor = view.cursor_rect();
    let rows = view.visible_rows();
    view.take_stats();

    show(&mut editor, 12, Some(0));
    build(&mut view, &editor, 1000, 600);
    let stats = view.take_stats();
    assert_eq!(stats.restyled, 0);
    assert_eq!(
        stats.layout,
        LayoutStats::default(),
        "no box built, no layout"
    );
    // The candidates and annotations in view and the kind letter are shaped once.
    assert!(stats.lines_shaped <= 2 * 12 + 1, "{}", stats.lines_shaped);
    assert_eq!(view.cursor_rect(), cursor);
    assert_eq!(view.visible_rows(), rows);

    // Moving the selection shapes nothing new.
    editor.select_popup_row("test", Some(1));
    build(&mut view, &editor, 1000, 600);
    let stats = view.take_stats();
    assert_eq!(stats, FrameStats::default());
}

// spec: engine/rendering#R1
#[test]
fn the_popup_changes_the_editors_fingerprint() {
    let mut editor = editor_at(10, 1);
    let hash = |editor: &Editor| {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        hash_windows(editor, &mut hasher);
        hasher.finish()
    };
    let before = hash(&editor);
    show(&mut editor, 3, Some(0));
    let shown = hash(&editor);
    assert_ne!(before, shown);
    editor.select_popup_row("test", Some(2));
    assert_ne!(hash(&editor), shown);
}

/// What drawing the popup costs a frame: `cargo test -p petra measure_the_popup --
/// --ignored --nocapture` (release: add `--release`).
#[test]
#[ignore]
fn measure_the_popup() {
    let mut view = View::new(2.0);
    let mut editor = editor_at(10_000, 40);
    sized(&mut view, &mut editor, 2000, 1200);
    sized(&mut view, &mut editor, 2000, 1200);
    let mut frame = |editor: &mut Editor, popup: bool, step: usize| {
        if popup {
            editor.select_popup_row("test", Some(step % 30));
        }
        let started = Instant::now();
        build(&mut view, editor, 2000, 1200);
        started.elapsed().as_nanos() as u64
    };
    let quantiles = |mut samples: Vec<u64>| {
        samples.sort_unstable();
        let at = |q: f64| samples[((samples.len() - 1) as f64 * q) as usize] as f64 / 1000.0;
        (at(0.5), at(0.99), at(1.0))
    };
    let n = 2000;
    let without: Vec<u64> = (0..n).map(|i| frame(&mut editor, false, i)).collect();
    show(&mut editor, 30, Some(0));
    let with: Vec<u64> = (0..n).map(|i| frame(&mut editor, true, i)).collect();
    let (a50, a99, amax) = quantiles(without);
    let (b50, b99, bmax) = quantiles(with);
    eprintln!(
        "scene build, 2000x1200 at scale 2, {n} frames each:\n  \
         without the popup: p50 {a50:.1} us, p99 {a99:.1} us, max {amax:.1} us\n  \
         with 10 of 30 rows, selection moving every frame: p50 {b50:.1} us, p99 {b99:.1} us, \
         max {bmax:.1} us"
    );
}

/// An input method's keys typed at a prompt: the popup is at them in the prompt's line,
/// above it (there is no room below), over the windows.
// spec: engine/rendering#R50
#[test]
fn the_input_methods_popup_is_at_the_keys_in_a_prompt() {
    let mut view = View::new(1.0);
    let (cell_w, _) = cell(&view);
    let mut editor = Editor::new();
    editor.set_input_table_of(
        edom_core::InputMethod::TEX,
        edom_core::InputTable::from_pairs([("\\r", vec!["→", "⇒", "⇛"])]),
    );
    let buffer = editor.current_buffer();
    editor
        .activate_input_method(buffer, edom_core::InputMethod::TEX)
        .unwrap();
    editor
        .prompt(edom_core::Prompt::call("Name: ", |_, _| {
            Ok(edom_core::AfterPrompt::Done)
        }))
        .unwrap();
    type_text(&mut editor, "ab\\r");
    let popup = editor.popup().expect("pending at the prompt").clone();
    assert_eq!(popup.anchor, 2);
    build(&mut view, &editor, 600, 400);
    let rects = view.popup_rects().expect("drawn at the prompt").clone();
    let cursor = view.cursor_rect().expect("the prompt's cursor");
    assert!(rects.above);
    assert_eq!(rects.rect.y + rects.rect.height, cursor.y);
    assert_eq!(rects.rows.len(), 3);
    // The candidates' column is under `\`, two cells left of the cursor.
    let text_x = rects.rect.x + 1 + cell_w / 2;
    let keys_x = cursor.x - 2 * cell_w;
    assert!(text_x.abs_diff(keys_x) <= 1, "{text_x} vs {keys_x}");
}

/// Keys composed for a terminal are not in its buffer: the popup carries them and is drawn
/// at the terminal's cursor, and the grid is drawn under the scene there.
// spec: engine/rendering#R50
#[test]
fn a_terminals_popup_is_at_its_cursor_with_the_keys_over_the_grid() {
    let mut view = View::new(1.0);
    let mut editor = Editor::new();
    let buffer = editor.current_buffer();
    let info = crate::termgrid::GridInfo {
        cols: 60,
        rows: 20,
        default_bg: edom_terminal::snapshot::Rgb::new(0, 0, 0),
        cursor: Some((4, 3, 1, edom_terminal::snapshot::CursorShape::Block)),
    };
    view.set_terminal(buffer, Some(info));
    sized(&mut view, &mut editor, 800, 600);
    editor.set_popup(
        "input-method",
        Some(Popup::new(buffer, 0, rows(2)).with_preedit("\\to")),
    );
    build(&mut view, &editor, 800, 600);
    let rects = view
        .popup_rects()
        .expect("drawn at the terminal's cursor")
        .clone();
    let pane = view.terminal_panes()[0];
    let cursor = pane.cursor.expect("the grid's cursor");
    assert!(!rects.above);
    assert_eq!(rects.rect.y, cursor.y + cursor.height);
    assert!(view.terminal_draws.iter().all(|draw| draw.under));
    // Without the popup the grid is drawn over the scene again.
    editor.set_popup("input-method", None);
    build(&mut view, &editor, 800, 600);
    assert!(view.popup_rects().is_none());
    assert!(view.terminal_draws.iter().all(|draw| !draw.under));
}

#[test]
fn the_popup_shows_a_share_of_its_window_or_a_number_of_rows() {
    // 40% of the window by default: more rows in a taller window, never fewer than four.
    let shown = |height: u32, limit: Option<edom_core::RowLimit>| {
        let mut view = View::new(1.0);
        let mut editor = editor_at(200, 2);
        if let Some(limit) = limit {
            editor.set_popup_rows(limit);
        }
        sized(&mut view, &mut editor, 1000, height);
        show(&mut editor, 100, Some(0));
        build(&mut view, &editor, 1000, height);
        let (_, line_h) = cell(&view);
        (view.popup_rects().unwrap().rows.len(), line_h)
    };
    let (tall, line_h) = shown(1200, None);
    let (short, _) = shown(600, None);
    assert!(
        tall > short && short >= edom_core::MIN_LIST_ROWS,
        "{tall} {short}"
    );
    // About 40% of the window's rows (the window is the frame less its mode and echo lines).
    let window_rows = 1200 / line_h as usize;
    assert!(
        tall <= window_rows * 40 / 100 && tall + 3 >= window_rows * 40 / 100,
        "{tall}"
    );
    let (fixed, _) = shown(1200, Some(edom_core::RowLimit::Rows(7)));
    assert_eq!(fixed, 7);
    let (tiny, _) = shown(160, None);
    assert!(tiny >= 1, "a tiny window still shows rows");
}

#[test]
fn the_popup_is_as_tall_as_its_rows_up_to_the_limit() {
    let mut view = View::new(1.0);
    let mut editor = editor_at(200, 2);
    sized(&mut view, &mut editor, 1000, 1200);
    let (_, line_h) = cell(&view);
    // The limit, as a long list shows it.
    show(&mut editor, 500, Some(0));
    build(&mut view, &editor, 1000, 1200);
    let cap = view.popup_rects().unwrap().rows.len();
    assert!(cap > 4 && cap < 100, "{cap}");
    // No rows: nothing is drawn.
    show(&mut editor, 0, None);
    build(&mut view, &editor, 1000, 1200);
    assert!(view.popup_rects().is_none());
    // Two rows: two, and the box fits them.
    show(&mut editor, 2, Some(0));
    build(&mut view, &editor, 1000, 1200);
    let rects = view.popup_rects().unwrap().clone();
    assert_eq!(rects.rows.len(), 2);
    assert!(rects.rect.height < 3 * line_h, "{:?}", rects.rect);
    // More rows than the limit: the limit.
    show(&mut editor, cap * 3, Some(0));
    build(&mut view, &editor, 1000, 1200);
    assert_eq!(view.popup_rects().unwrap().rows.len(), cap);
}
