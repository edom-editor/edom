//! Drawing a buffer in `visual-line-mode` (EN-0007): lines take several rows, and the
//! cursor, the selections, the scroll position and the mode line count rows.

use edom_core::wrap::LineRows;

use super::*;

const WORDS: &str = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu \
                     xi omicron pi rho sigma tau upsilon phi chi psi omega";

/// An evil editor on `text` in visual-line-mode, with a frame drawn and the window's size
/// told, so that the core wraps at the width the frame has. Returns the view, the editor
/// and the columns.
fn wrapped(text: &str, width: u32, height: u32) -> (View, Editor, usize) {
    let mut view = View::new(1.0);
    let mut editor = evil_editor_with(text);
    let buffer = editor.current_buffer();
    editor.set_visual_line_mode(buffer, true).unwrap();
    sized(&mut view, &mut editor, width, height);
    build(&mut view, &editor, width, height);
    let window = editor.selected_window();
    let columns = editor.window_wrap(window).expect("wrapped");
    (view, editor, columns)
}

fn long_line(columns: usize) -> String {
    let mut line = String::new();
    while line.chars().count() < columns * 2 + columns / 2 {
        line.push_str(WORDS);
        line.push(' ');
    }
    line.trim_end().to_owned()
}

/// A count as keys: `12 l` is `1 2 l`.
fn counted(n: usize, key: &str) -> String {
    let digits: Vec<String> = n.to_string().chars().map(String::from).collect();
    format!("{} {key}", digits.join(" "))
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() <= 1.5
}

// spec: engine/rendering#R39
#[test]
fn a_long_line_takes_rows_and_the_cursor_follows_them() {
    let probe = wrapped("x", 400, 300).2;
    let line = long_line(probe);
    let rows = LineRows::of(&line, probe);
    assert!(rows.count() >= 3, "{rows:?}");
    let (mut view, mut editor, columns) = wrapped(&format!("{line}\nnext"), 400, 300);
    assert_eq!(columns, probe);
    let m = view.metrics();
    let pad = view.pad();
    // Point at the start of the second row: the left edge, one row down.
    let second = rows.breaks[0];
    keys(&mut editor, &counted(second, "l"));
    build(&mut view, &editor, 400, 300);
    let cursor = view.cursor_rect().unwrap();
    assert!(near(cursor.x as f32, pad), "{cursor:?}");
    assert!(near(cursor.y as f32, pad + m.line_h), "{cursor:?}");
    // `j` goes a row down, `next` is below the last row.
    keys(&mut editor, "j");
    build(&mut view, &editor, 400, 300);
    assert!(near(
        view.cursor_rect().unwrap().y as f32,
        pad + 2.0 * m.line_h
    ));
    keys(&mut editor, "g j");
    build(&mut view, &editor, 400, 300);
    let cursor = view.cursor_rect().unwrap();
    assert!(
        near(cursor.y as f32, pad + rows.count() as f32 * m.line_h),
        "{cursor:?}"
    );
    // Every row fits the box: nothing is scrolled sideways.
    let area = view.main_area().unwrap();
    assert!(cursor.x + cursor.width <= area.x + area.width);
}

// spec: engine/rendering#R38
#[test]
fn selections_are_drawn_on_every_row_they_cover() {
    let probe = wrapped("x", 400, 300).2;
    let line = long_line(probe);
    let rows = LineRows::of(&line, probe);
    let (mut view, mut editor, _) = wrapped(&line, 400, 300);
    let m = view.metrics();
    let pad = view.pad();
    // Linewise: one rectangle a row, each from the left edge.
    keys(&mut editor, "V");
    build(&mut view, &editor, 400, 300);
    let rects = view.selection_rects().to_vec();
    assert_eq!(rects.len(), rows.count(), "{rects:?}");
    for (i, rect) in rects.iter().enumerate() {
        assert!(near(rect.x as f32, pad), "{rects:?}");
        assert!(near(rect.y as f32, pad + i as f32 * m.line_h), "{rects:?}");
    }
    // Characterwise from column 2 of the first row to column 3 of the second.
    keys(&mut editor, "ESC 0 2 l v");
    let to = rows.breaks[0] + 3;
    keys(&mut editor, &counted(to - 2, "l"));
    build(&mut view, &editor, 400, 300);
    let rects = view.selection_rects().to_vec();
    assert_eq!(rects.len(), 2, "{rects:?}");
    assert!(near(rects[0].x as f32, pad + 2.0 * m.cell_w), "{rects:?}");
    assert!(near(rects[1].x as f32, pad), "{rects:?}");
    assert!(
        near(rects[1].width as f32, 4.0 * m.cell_w),
        "the character under point is in: {rects:?}"
    );
}

// spec: engine/rendering#R38
#[test]
fn a_block_covers_buffer_columns_wherever_they_are_shown() {
    let probe = wrapped("x", 400, 300).2;
    let line = long_line(probe);
    let rows = LineRows::of(&line, probe);
    let text = format!("{line}\n{line}");
    let (mut view, mut editor, _) = wrapped(&text, 400, 300);
    let m = view.metrics();
    let pad = view.pad();
    // Two columns of the buffer's lines that are on their second rows.
    let column = rows.breaks[0] + 1;
    keys(&mut editor, &counted(column, "l"));
    keys(&mut editor, "C-v l g j");
    build(&mut view, &editor, 400, 300);
    let rects = view.selection_rects().to_vec();
    assert_eq!(rects.len(), 2, "{rects:?}");
    let x = pad + (column - rows.breaks[0]) as f32 * m.cell_w;
    assert!(near(rects[0].x as f32, x), "{rects:?}");
    assert!(near(rects[1].x as f32, x), "{rects:?}");
    assert!(near(rects[0].y as f32, pad + m.line_h), "{rects:?}");
    let second_line_row = rows.count() as f32 + 1.0;
    assert!(
        near(rects[1].y as f32, pad + second_line_row * m.line_h),
        "{rects:?}"
    );
    assert!(near(rects[0].width as f32, 2.0 * m.cell_w), "{rects:?}");
}

#[test]
fn the_scroll_position_counts_rows() {
    let probe = wrapped("x", 400, 200).2;
    let line = long_line(probe);
    let rows = LineRows::of(&line, probe);
    let text = format!("{line}\n{line}\n{line}\n{line}\n{line}\n{line}\nlast");
    let (mut view, mut editor, _) = wrapped(&text, 400, 200);
    let window = editor.selected_window();
    let m = view.metrics();
    let shown = editor.window_size(window).unwrap().0;
    assert!(shown < 6 * rows.count(), "the box is shorter than the text");
    keys(&mut editor, "G");
    build(&mut view, &editor, 400, 200);
    let total = editor.window_scroll_rows(window).unwrap();
    assert_eq!(total, 6 * rows.count() + 1);
    let top = editor.window_scroll_row(window).unwrap();
    assert_eq!(top, total - shown, "the last row is at the bottom");
    assert_eq!(view.scroll_y(window), Some(top as f32 * m.line_h));
    let cursor = view.cursor_rect().unwrap();
    let area = view.main_area().unwrap();
    assert!(
        cursor.y + cursor.height <= area.y + area.height,
        "{cursor:?}"
    );
    let position = mode_line_text(&editor).position;
    assert!(position.contains("Bot"), "{position}");
    // A wheel's rows: the view moves up two rows and point is kept among the rows shown.
    let before = view.scroll_y(window).unwrap();
    assert!(editor.scroll_window_lines(window, -2));
    build(&mut view, &editor, 400, 200);
    assert_eq!(view.scroll_y(window), Some(before - 2.0 * m.line_h));
}

#[test]
fn a_click_on_a_row_finds_the_character_there() {
    let probe = wrapped("x", 400, 300).2;
    let line = long_line(probe);
    let rows = LineRows::of(&line, probe);
    let (mut view, editor, _) = wrapped(&line, 400, 300);
    let m = view.metrics();
    let pad = view.pad();
    let hit = view.hit(&editor, pad + 3.5 * m.cell_w, pad + 1.5 * m.line_h);
    match hit {
        Some(Hit::Text { offset, .. }) => assert_eq!(offset, rows.breaks[0] + 3),
        other => panic!("{other:?}"),
    }
    let rect = view
        .text_rect(&editor, editor.current_buffer(), rows.breaks[0] + 3)
        .unwrap();
    assert!(near(rect.x as f32, pad + 3.0 * m.cell_w), "{rect:?}");
    assert!(near(rect.y as f32, pad + m.line_h), "{rect:?}");
}

#[test]
fn the_mode_line_says_wrap_and_fill() {
    let (_, mut editor, _) = wrapped("text", 400, 300);
    let buffer = editor.current_buffer();
    // All of it, before it is fitted to the window.
    let right = |editor: &Editor| {
        let window = editor.window_view(editor.selected_window()).unwrap();
        window_mode_line_text_in(editor, &window, 0).right_text()
    };
    assert!(right(&editor).contains("Wrap"), "{}", right(&editor));
    editor.set_auto_fill(buffer, true);
    assert!(right(&editor).contains("Wrap  Fill"), "{}", right(&editor));
    editor.set_visual_line_mode(buffer, false).unwrap();
    assert!(!right(&editor).contains("Wrap"), "{}", right(&editor));
}

#[test]
fn turning_wrapping_off_brings_back_one_row_a_line() {
    let probe = wrapped("x", 400, 300).2;
    let line = long_line(probe);
    let (mut view, mut editor, _) = wrapped(&format!("{line}\nnext"), 400, 300);
    let pad = view.pad();
    let m = view.metrics();
    keys(&mut editor, "g j");
    let buffer = editor.current_buffer();
    editor.set_visual_line_mode(buffer, false).unwrap();
    build(&mut view, &editor, 400, 300);
    assert!(near(view.cursor_rect().unwrap().y as f32, pad + m.line_h));
}

/// A wide window over `text` in visual-line-mode and visual-fill-column-mode at `width`
/// columns, centred: the view, the editor, the window's columns and the margin in cells.
fn centred(text: &str, width: usize) -> (View, Editor, usize, usize) {
    let (mut view, mut editor, columns) = wrapped(text, 800, 300);
    let buffer = editor.current_buffer();
    editor.set_visual_fill_column_mode(buffer, true).unwrap();
    editor.set_visual_fill_column_width(buffer, Some(width));
    build(&mut view, &editor, 800, 300);
    let window = editor.selected_window();
    assert_eq!(editor.window_wrap(window), Some(width));
    let margin = editor.window_margin(window).unwrap();
    assert_eq!(margin, (columns - width) / 2);
    (view, editor, columns, margin)
}

// spec: engine/rendering#R49
#[test]
fn a_centred_column_shifts_the_text_the_cursor_and_the_selections() {
    let line = long_line(20);
    let rows = LineRows::of(&line, 20);
    let (mut view, mut editor, columns, margin) = centred(&format!("{line}\n{line}"), 20);
    assert!(columns > 40 && margin > 0, "{columns} {margin}");
    let m = view.metrics();
    let pad = view.pad();
    let left = pad + margin as f32 * m.cell_w;
    // The cursor at the start of the text, and at the start of the second row.
    assert!(near(view.cursor_rect().unwrap().x as f32, left));
    keys(&mut editor, &counted(rows.breaks[0], "l"));
    build(&mut view, &editor, 800, 300);
    let cursor = view.cursor_rect().unwrap();
    assert!(near(cursor.x as f32, left), "{cursor:?}");
    assert!(near(cursor.y as f32, pad + m.line_h), "{cursor:?}");
    // On the blank a row breaks after, at the column's right edge, not past it.
    keys(&mut editor, "0");
    keys(&mut editor, &counted(rows.breaks[0] - 1, "l"));
    build(&mut view, &editor, 800, 300);
    let cursor = view.cursor_rect().unwrap();
    let right = left + 20.0 * m.cell_w;
    assert!(
        (cursor.x + cursor.width) as f32 <= right + 1.5,
        "{cursor:?}"
    );

    // Linewise: a rectangle a row, each from the column's left edge.
    keys(&mut editor, "0 V");
    build(&mut view, &editor, 800, 300);
    let rects = view.selection_rects().to_vec();
    assert_eq!(rects.len(), rows.count(), "{rects:?}");
    assert!(rects.iter().all(|r| near(r.x as f32, left)), "{rects:?}");
    // A block of two buffer columns on both lines' second rows.
    let column = rows.breaks[0] + 1;
    keys(&mut editor, "ESC 0");
    keys(&mut editor, &counted(column, "l"));
    keys(&mut editor, "C-v l g j");
    build(&mut view, &editor, 800, 300);
    let rects = view.selection_rects().to_vec();
    assert_eq!(rects.len(), 2, "{rects:?}");
    let x = left + (column - rows.breaks[0]) as f32 * m.cell_w;
    assert!(rects.iter().all(|r| near(r.x as f32, x)), "{rects:?}");
}

#[test]
fn a_click_in_a_centred_column_finds_the_character_and_the_margin_its_row() {
    let line = long_line(20);
    let rows = LineRows::of(&line, 20);
    let (mut view, editor, _, margin) = centred(&line, 20);
    let m = view.metrics();
    let pad = view.pad();
    let left = pad + margin as f32 * m.cell_w;
    let offset = |view: &mut View, x: f32, y: f32| match view.hit(&editor, x, y) {
        Some(Hit::Text { offset, .. }) => offset,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        offset(&mut view, left + 3.5 * m.cell_w, pad + 1.5 * m.line_h),
        rows.breaks[0] + 3
    );
    // In the left margin: the row's first character; in the right one, its last.
    assert_eq!(
        offset(&mut view, pad + 1.0, pad + 1.5 * m.line_h),
        rows.breaks[0]
    );
    assert_eq!(
        offset(&mut view, left + 30.0 * m.cell_w, pad + 0.5 * m.line_h),
        rows.breaks[0] - 1
    );
    // Popups and the like find the character where it is drawn.
    let rect = view
        .text_rect(&editor, editor.current_buffer(), rows.breaks[0] + 3)
        .unwrap();
    assert!(near(rect.x as f32, left + 3.0 * m.cell_w), "{rect:?}");
}

#[test]
fn the_mode_line_is_not_shifted_by_the_column() {
    let line = long_line(20);
    let (mut view, mut editor, _) = wrapped(&line, 800, 300);
    let before = view.mode_line().unwrap().rect;
    let parts = view.mode_line_parts(editor.selected_window());
    let buffer = editor.current_buffer();
    editor.set_visual_fill_column_mode(buffer, true).unwrap();
    editor.set_visual_fill_column_width(buffer, Some(20));
    build(&mut view, &editor, 800, 300);
    assert_eq!(view.mode_line().unwrap().rect, before);
    assert_eq!(view.mode_line_parts(editor.selected_window()), parts);
    // And the window's text box is the whole window still: the margin is inside it.
    let frame = view.window_frames()[0];
    assert!(frame.text.is_some());
    assert_eq!(
        editor.window_size(editor.selected_window()).unwrap().1,
        frame.columns
    );
}

#[test]
fn a_border_dragged_across_a_long_file_counts_only_the_rows_drawn() {
    let line = long_line(40);
    let text = vec![line.as_str(); 3000].join("\n");
    let mut editor = Editor::new();
    let insert = edom_core::Op::Insert { pos: 0, text };
    let buffer = editor.current_buffer();
    editor
        .apply_ops(buffer, &[insert], edom_core::TxnSource::Native, None)
        .unwrap();
    editor.set_evil(true);
    editor.set_visual_line_mode(buffer, true).unwrap();
    let middle = editor.buffer(buffer).unwrap().line_start(1500);
    editor.set_point(buffer, middle).unwrap();
    let mut view = View::new(1.0);
    sized(&mut view, &mut editor, 400, 300);
    build(&mut view, &editor, 400, 300);
    let window = editor.selected_window();
    let shown = editor.window_size(window).unwrap().0;
    // Each new width: the rows of the lines drawn, and those of the line the view starts
    // on, are counted; not the 3000 lines of the file.
    for width in (300..400).rev().step_by(9) {
        let before = edom_core::wrap::lines_counted();
        sized(&mut view, &mut editor, width, 300);
        build(&mut view, &editor, width, 300);
        let counted = edom_core::wrap::lines_counted() - before;
        assert!(
            counted <= 4 * shown as u64,
            "{counted} lines counted at {width}"
        );
        // Point is still shown, on its line.
        let cursor = view.cursor_rect().expect("the cursor is drawn");
        let area = view.main_area().unwrap();
        assert!(cursor.y >= area.y && cursor.y + cursor.height <= area.y + area.height);
        let leaf = editor.buffer(buffer).unwrap();
        assert_eq!(leaf.line_of(leaf.point()), 1500);
    }
    let columns = editor.window_wrap(window).unwrap();
    assert!(editor.buffer(buffer).unwrap().wrap_uncounted(columns) > 2900);
    // `j` moves a row at a time through lines whose rows were estimated.
    let rows = LineRows::of(&line, columns).count();
    let top = editor.window_scroll_row(window).unwrap();
    for _ in 0..rows {
        keys(&mut editor, "j");
    }
    let leaf = editor.buffer(buffer).unwrap();
    assert_eq!(leaf.line_of(leaf.point()), 1501);
    build(&mut view, &editor, 300, 300);
    assert!(editor.window_scroll_row(window).unwrap() >= top);
}
