//! Line numbers (EN-0018): the column left of the text, what each kind shows, and that
//! everything that maps between the screen and the text counts the column.

use edom_core::wrap::LineRows;
use edom_core::LineNumberType;

use super::*;

const WORDS: &str = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu \
                     xi omicron pi rho sigma tau upsilon phi chi psi omega";

/// An evil editor on `text` with line numbers of `kind`, a frame drawn and the window's
/// size told.
fn numbered(text: &str, kind: LineNumberType, width: u32, height: u32) -> (View, Editor) {
    let mut view = View::new(1.0);
    let mut editor = evil_editor_with(text);
    let buffer = editor.current_buffer();
    editor.set_display_line_numbers_mode(buffer, true).unwrap();
    editor.set_display_line_numbers_type(kind);
    sized(&mut view, &mut editor, width, height);
    build(&mut view, &editor, width, height);
    (view, editor)
}

fn lines(n: usize) -> String {
    (1..=n)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The numbers drawn, top to bottom, and the one in the current line's face.
fn shown(view: &View) -> (Vec<usize>, Vec<usize>) {
    let drawn = view.line_numbers_drawn();
    (
        drawn.iter().map(|n| n.number).collect(),
        drawn
            .iter()
            .filter(|n| n.current)
            .map(|n| n.number)
            .collect(),
    )
}

fn gutter(editor: &Editor) -> usize {
    let window = editor.window_view(editor.selected_window()).unwrap();
    window.line_numbers.expect("numbers").gutter()
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() <= 1.5
}

fn offset(view: &mut View, editor: &Editor, x: f32, y: f32) -> usize {
    match view.hit(editor, x, y) {
        Some(Hit::Text { offset, .. }) => offset,
        other => panic!("{other:?}"),
    }
}

fn long_line(columns: usize) -> String {
    let mut line = String::new();
    while line.chars().count() < columns * 2 + columns / 2 {
        line.push_str(WORDS);
        line.push(' ');
    }
    line.trim_end().to_owned()
}

// spec: engine/rendering#R47
#[test]
fn the_column_is_as_wide_as_the_digits_and_the_text_starts_after_it() {
    let (mut view, editor) = numbered(&lines(12), LineNumberType::Absolute, 400, 300);
    let m = view.metrics();
    let pad = view.pad();
    // Twelve lines: two digits and a blank on each side.
    assert_eq!(gutter(&editor), 4);
    let text_left = pad + 4.0 * m.cell_w;
    let cursor = view.cursor_rect().unwrap();
    assert!(near(cursor.x as f32, text_left), "{cursor:?}");
    let drawn = view.line_numbers_drawn().to_vec();
    assert!(drawn.len() >= 12, "{drawn:?}");
    assert!(drawn.iter().all(|n| near(n.x, pad)), "at the window's edge");
    assert!(near(drawn[1].y, pad + m.line_h));
    let (numbers, current) = shown(&view);
    assert_eq!(&numbers[..12], &(1..=12).collect::<Vec<_>>()[..]);
    assert_eq!(current, [1]);
    // Turned off, the text is at the edge again and nothing is numbered.
    let mut editor = editor;
    let buffer = editor.current_buffer();
    editor.set_display_line_numbers_mode(buffer, false).unwrap();
    build(&mut view, &editor, 400, 300);
    assert!(near(view.cursor_rect().unwrap().x as f32, pad));
    assert!(view.line_numbers_drawn().is_empty());
}

// spec: engine/rendering#R47
#[test]
fn relative_numbers_count_from_the_current_line_which_shows_its_own() {
    let (mut view, mut editor) = numbered(&lines(12), LineNumberType::Relative, 400, 300);
    keys(&mut editor, "4 j");
    build(&mut view, &editor, 400, 300);
    let (numbers, current) = shown(&view);
    assert_eq!(&numbers[..8], &[4, 3, 2, 1, 5, 1, 2, 3]);
    assert_eq!(current, [5]);
    editor.set_display_line_numbers_current_absolute(false);
    build(&mut view, &editor, 400, 300);
    let (numbers, current) = shown(&view);
    assert_eq!(&numbers[..6], &[4, 3, 2, 1, 0, 1]);
    assert_eq!(current, [0]);
}

// spec: engine/rendering#R47
#[test]
fn wrapped_lines_are_numbered_on_their_first_row_and_visual_numbers_every_row() {
    let mut view = View::new(1.0);
    let mut probe = evil_editor_with("x");
    let buffer = probe.current_buffer();
    probe.set_visual_line_mode(buffer, true).unwrap();
    probe.set_display_line_numbers_mode(buffer, true).unwrap();
    sized(&mut view, &mut probe, 400, 300);
    let columns = probe.window_wrap(probe.selected_window()).unwrap();
    let line = long_line(columns);
    let rows = LineRows::of(&line, columns).count();
    assert!(rows >= 3);

    let text = format!("{line}\nshort\n{line}");
    let (mut view, mut editor) = numbered(&text, LineNumberType::Absolute, 400, 300);
    let buffer = editor.current_buffer();
    editor.set_visual_line_mode(buffer, true).unwrap();
    build(&mut view, &editor, 400, 300);
    let window = editor.selected_window();
    assert_eq!(editor.window_wrap(window), Some(columns));
    let m = view.metrics();
    let pad = view.pad();
    let drawn = view.line_numbers_drawn().to_vec();
    assert_eq!(
        drawn.iter().map(|n| n.number).collect::<Vec<_>>(),
        [1, 2, 3]
    );
    assert!(near(drawn[1].y, pad + rows as f32 * m.line_h), "{drawn:?}");
    assert!(near(drawn[2].y, pad + (rows + 1) as f32 * m.line_h));

    // Relative: the first rows only, from the current line.
    editor.set_display_line_numbers_type(LineNumberType::Relative);
    // The cursor on line 1's second row: line 1 is current.
    keys(&mut editor, "j");
    build(&mut view, &editor, 400, 300);
    assert_eq!(shown(&view), (vec![1, 1, 2], vec![1]));
    // Visual: every row, counted from the cursor's row, which shows its line's number.
    editor.set_display_line_numbers_type(LineNumberType::Visual);
    build(&mut view, &editor, 400, 300);
    let (numbers, current) = shown(&view);
    let expected: Vec<usize> = (0..2 * rows + 1)
        .map(|d| if d == 1 { 1 } else { d.abs_diff(1) })
        .collect();
    assert_eq!(numbers, expected);
    assert_eq!(current, [1]);
}

#[test]
fn clicks_selections_and_blocks_count_the_column() {
    let (mut view, mut editor) = numbered(&lines(12), LineNumberType::Absolute, 400, 300);
    let m = view.metrics();
    let pad = view.pad();
    let left = pad + gutter(&editor) as f32 * m.cell_w;
    // A click on the text, and on a line's number: its start.
    assert_eq!(
        offset(
            &mut view,
            &editor,
            left + 2.5 * m.cell_w,
            pad + 1.5 * m.line_h
        ),
        "line 1\n".len() + 2
    );
    assert_eq!(
        offset(&mut view, &editor, pad + 1.0, pad + 2.5 * m.line_h),
        "line 1\nline 2\n".len()
    );
    // Linewise: from the text's left edge, not the column's.
    keys(&mut editor, "V j");
    build(&mut view, &editor, 400, 300);
    let rects = view.selection_rects().to_vec();
    assert_eq!(rects.len(), 2);
    assert!(rects.iter().all(|r| near(r.x as f32, left)), "{rects:?}");
    // A block of two columns on two lines.
    keys(&mut editor, "ESC g g l C-v l j");
    build(&mut view, &editor, 400, 300);
    let rects = view.selection_rects().to_vec();
    assert_eq!(rects.len(), 2, "{rects:?}");
    assert!(
        rects.iter().all(|r| near(r.x as f32, left + m.cell_w)),
        "{rects:?}"
    );
    assert!(near(rects[0].width as f32, 2.0 * m.cell_w), "{rects:?}");
    // Popups find the character where it is drawn.
    let rect = view.text_rect(&editor, editor.current_buffer(), 3).unwrap();
    assert!(near(rect.x as f32, left + 3.0 * m.cell_w), "{rect:?}");
}

// spec: engine/rendering#R48
#[test]
fn a_long_line_scrolls_sideways_under_the_numbers_not_over_them() {
    let (mut view, mut editor) = numbered(&"x".repeat(300), LineNumberType::Absolute, 200, 100);
    keys(&mut editor, "$");
    build(&mut view, &editor, 200, 100);
    let m = view.metrics();
    let pad = view.pad();
    assert!(view.scroll_x() > 0.0);
    let cursor = view.cursor_rect().unwrap();
    let area = view.main_area().unwrap();
    assert!(
        cursor.x + cursor.width <= area.x + area.width + 1,
        "{cursor:?}"
    );
    assert!(near(view.line_numbers_drawn()[0].x, pad));
    // A click on the number: the first character shown on the row.
    let first_shown = offset(&mut view, &editor, pad + 1.0, pad + 0.5 * m.line_h);
    let at_left = offset(
        &mut view,
        &editor,
        pad + gutter(&editor) as f32 * m.cell_w + 0.2,
        pad + 0.5 * m.line_h,
    );
    assert_eq!(first_shown, at_left);
    assert!(first_shown > 0);
}

// spec: engine/rendering#R47
#[test]
fn with_visual_fill_column_the_numbers_sit_just_left_of_the_text_column() {
    let line = long_line(20);
    let (mut view, mut editor) = numbered(&line, LineNumberType::Absolute, 800, 300);
    let buffer = editor.current_buffer();
    editor.set_visual_line_mode(buffer, true).unwrap();
    editor.set_visual_fill_column_mode(buffer, true).unwrap();
    editor.set_visual_fill_column_width(buffer, Some(20));
    build(&mut view, &editor, 800, 300);
    let window = editor.selected_window();
    let columns = editor.window_size(window).unwrap().1;
    let gutter = gutter(&editor);
    assert_eq!(gutter, 3);
    let margin = editor.window_margin(window).unwrap();
    assert_eq!(margin, (columns - gutter - 20) / 2);
    let m = view.metrics();
    let pad = view.pad();
    let column = pad + margin as f32 * m.cell_w;
    let left = column + gutter as f32 * m.cell_w;
    assert!(near(view.line_numbers_drawn()[0].x, column));
    assert!(near(view.cursor_rect().unwrap().x as f32, left));
    // A click in the margin or on the number: the row's start.
    let rows = LineRows::of(&line, 20);
    assert_eq!(
        offset(&mut view, &editor, pad + 1.0, pad + 1.5 * m.line_h),
        rows.breaks[0]
    );
    assert_eq!(
        offset(
            &mut view,
            &editor,
            left + 3.5 * m.cell_w,
            pad + 1.5 * m.line_h
        ),
        rows.breaks[0] + 3
    );
}

// spec: engine/rendering#R8
#[test]
fn typing_and_moving_shape_only_what_changed() {
    let text: String = (0..30).map(|i| format!("line number {i}\n")).collect();
    let (mut view, mut editor) = numbered(&text, LineNumberType::Absolute, 400, 800);
    build(&mut view, &editor, 400, 800);
    view.take_shaped();
    // A character typed: its line, and no number again.
    keys(&mut editor, "i !");
    build(&mut view, &editor, 400, 800);
    assert_eq!(view.take_shaped(), 1);
    keys(&mut editor, "ESC");
    // Relative numbers: a move changes every number, which were all shaped before but
    // the current line's own.
    editor.set_display_line_numbers_type(LineNumberType::Relative);
    build(&mut view, &editor, 400, 800);
    view.take_shaped();
    keys(&mut editor, "j");
    build(&mut view, &editor, 400, 800);
    assert!(view.take_shaped() <= 1);
    keys(&mut editor, "k");
    build(&mut view, &editor, 400, 800);
    assert_eq!(view.take_shaped(), 0);
}
