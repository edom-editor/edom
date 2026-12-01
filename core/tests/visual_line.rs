//! `visual-line-mode`: motions and scrolling by screen rows in a window of a fixed width
//! (EN-0007, EV-0021).

use edom_example_config as example_config;

use std::sync::Arc;

use edom_core::{Editor, EvilState, KeyChord, KeySeq, MemFs, Op, SavedSession, TxnSource};

/// Twenty columns: `PROSE`'s first line is three rows.
const COLUMNS: usize = 20;

/// Line 0: "the quick brown fox " "jumps over the lazy " "dog" (rows start at 0, 20, 40).
/// Line 1: "short". Line 2: empty. Line 3: one word of 45 letters, broken anywhere.
const PROSE: &str = "the quick brown fox jumps over the lazy dog\nshort\n\n\
                     aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn editor(text: &str, lines: usize, evil: bool) -> Editor {
    let mut ed = example_config::editor();
    let insert = Op::Insert {
        pos: 0,
        text: text.to_owned(),
    };
    ed.apply_ops(1, &[insert], TxnSource::Native, None).unwrap();
    ed.set_point(1, 0).unwrap();
    let window = ed.selected_window();
    ed.set_window_size(window, lines, COLUMNS).unwrap();
    ed.set_evil(evil);
    ed.set_visual_line_mode(1, true).unwrap();
    ed
}

fn chords(keys: &str) -> Vec<KeyChord> {
    let mut out = Vec::new();
    let mut rest = keys;
    while let Some(c) = rest.chars().next() {
        if c == '<' {
            if let Some(close) = rest.find('>') {
                if let Ok(chord) = rest[1..close].parse::<KeyChord>() {
                    out.push(chord);
                    rest = &rest[close + 1..];
                    continue;
                }
            }
        }
        out.push(KeyChord::char(c));
        rest = &rest[c.len_utf8()..];
    }
    out
}

fn feed(ed: &mut Editor, keys: &str) {
    for chord in chords(keys) {
        ed.handle_key(chord);
    }
}

fn point(ed: &Editor) -> usize {
    ed.buffer(1).unwrap().point()
}

#[test]
fn j_and_k_move_by_screen_rows_keeping_the_screen_column() {
    let mut ed = editor(PROSE, 10, true);
    feed(&mut ed, "4l");
    assert_eq!(point(&ed), 4);
    feed(&mut ed, "j");
    assert_eq!(point(&ed), 24, "the second row of the same line, column 4");
    feed(&mut ed, "j");
    assert_eq!(
        point(&ed),
        42,
        "the third row is `dog`: its end, on the last character"
    );
    feed(&mut ed, "j");
    assert_eq!(point(&ed), 48, "`short`, still aiming for column 4");
    feed(&mut ed, "kk");
    assert_eq!(point(&ed), 24, "back up through the rows, column 4 again");
    feed(&mut ed, "3j");
    assert_eq!(point(&ed), 50, "three rows down: the empty line");
}

#[test]
fn gj_and_gk_move_by_lines_in_visual_line_mode_and_by_rows_elsewhere() {
    let mut ed = editor(PROSE, 10, true);
    feed(&mut ed, "4lgj");
    assert_eq!(point(&ed), 48, "a whole line down");
    feed(&mut ed, "gk");
    assert_eq!(point(&ed), 4);
    ed.set_visual_line_mode(1, false).unwrap();
    feed(&mut ed, "gj");
    assert_eq!(point(&ed), 48, "not wrapped, a row is a line");
    feed(&mut ed, "k");
    assert_eq!(point(&ed), 4);
}

#[test]
fn g0_and_g_dollar_go_to_the_ends_of_the_screen_row_and_0_and_dollar_of_the_line() {
    let mut ed = editor(PROSE, 10, true);
    feed(&mut ed, "j3l");
    assert_eq!(point(&ed), 23);
    feed(&mut ed, "g0");
    assert_eq!(point(&ed), 20);
    feed(&mut ed, "g$");
    assert_eq!(point(&ed), 39, "the blank that ends the row");
    feed(&mut ed, "0");
    assert_eq!(point(&ed), 0, "0 is the line's start");
    feed(&mut ed, "$");
    assert_eq!(point(&ed), 42, "$ is the line's end");
}

#[test]
fn dd_and_yy_stay_on_buffer_lines() {
    let mut ed = editor(PROSE, 10, true);
    feed(&mut ed, "jdd");
    assert_eq!(
        ed.buffer(1).unwrap().text(),
        PROSE.split_once('\n').unwrap().1
    );
    feed(&mut ed, "u");
    assert_eq!(ed.buffer(1).unwrap().text(), PROSE);
}

#[test]
fn describe_key_says_what_j_does_in_a_wrapped_buffer() {
    let mut ed = editor(PROSE, 10, true);
    let j: KeySeq = "j".parse().unwrap();
    let gj: KeySeq = "g j".parse().unwrap();
    assert_eq!(
        ed.describe_key(&j).unwrap().command,
        "evil-next-visual-line"
    );
    assert_eq!(ed.describe_key(&gj).unwrap().command, "evil-next-line");
    ed.set_visual_line_mode(1, false).unwrap();
    assert_eq!(ed.describe_key(&j).unwrap().command, "evil-next-line");
    assert_eq!(
        ed.describe_key(&gj).unwrap().command,
        "evil-next-visual-line"
    );
    // In insert state j is a letter.
    ed.set_visual_line_mode(1, true).unwrap();
    feed(&mut ed, "ij<ESC>");
    assert!(ed.buffer(1).unwrap().text().starts_with("jthe"));
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
}

#[test]
fn the_window_shows_rows_and_keeps_point_among_them() {
    // Three rows: line 0 fills them.
    let mut ed = editor(PROSE, 3, true);
    let window = ed.selected_window();
    assert_eq!(ed.window_scroll_rows(window), Some(3 + 1 + 1 + 3));
    feed(&mut ed, "jj");
    assert_eq!(ed.window_scroll_row(window), Some(0));
    feed(&mut ed, "j");
    // Point is on `short`, the fourth row: the window starts a row down, inside line 0.
    assert_eq!(ed.window_scroll_row(window), Some(1));
    let view = ed.window_view(window).unwrap();
    assert_eq!((view.top_line, view.top_row, view.start), (0, 1, 20));
    assert_eq!(view.wrap, Some(COLUMNS));
    feed(&mut ed, "k");
    assert_eq!(ed.window_scroll_row(window), Some(1), "the view stays put");
    feed(&mut ed, "gg");
    assert_eq!(ed.window_scroll_row(window), Some(0));
}

#[test]
fn scrolling_moves_by_rows() {
    let mut ed = editor(PROSE, 3, true);
    let window = ed.selected_window();
    // The wheel: the view moves a row and point stays where it is shown, in its column.
    feed(&mut ed, "2l");
    assert!(ed.scroll_window_lines(window, 1));
    assert_eq!(ed.window_scroll_row(window), Some(1));
    assert_eq!(point(&ed), 22, "dragged to the first row shown, column 2");
    assert!(ed.scroll_window_lines(window, 2));
    assert_eq!(ed.window_scroll_row(window), Some(3));
    assert_eq!(point(&ed), 46, "`short`, column 2");
    // C-d: half the window's rows, point with it.
    feed(&mut ed, "gg");
    feed(&mut ed, "<C-d>");
    assert_eq!(point(&ed), 20, "one row down (half of three)");
    assert_eq!(ed.window_scroll_row(window), Some(1));
}

#[test]
fn emacs_line_motions_move_by_rows_too() {
    let mut ed = editor(PROSE, 10, false);
    feed(&mut ed, "<C-f><C-f><C-n>");
    assert_eq!(point(&ed), 22);
    feed(&mut ed, "<C-p>");
    assert_eq!(point(&ed), 2);
}

#[test]
fn the_toggle_says_what_it_did() {
    let mut ed = editor(PROSE, 10, true);
    ed.run_command("visual-line-mode", None);
    assert!(!ed.visual_line_mode(1));
    assert_eq!(
        ed.message(),
        Some("Visual-Line mode disabled in current buffer")
    );
    feed(&mut ed, "<SPC>ctv");
    assert!(ed.visual_line_mode(1));
    assert_eq!(
        ed.message(),
        Some("Visual-Line mode enabled in current buffer")
    );
    // A prefix argument says which way.
    ed.run_command("visual-line-mode", Some(1));
    assert!(ed.visual_line_mode(1));
    ed.run_command("visual-line-mode", Some(0));
    assert!(!ed.visual_line_mode(1));
}

#[test]
fn rows_follow_edits() {
    let mut ed = editor("aaaa bbbb\ncccc", 10, false);
    let window = ed.selected_window();
    ed.set_window_size(window, 10, 5).unwrap();
    assert_eq!(ed.window_scroll_rows(window), Some(3));
    let insert = Op::Insert {
        pos: 14,
        text: " dddd eeee".to_owned(),
    };
    ed.apply_ops(1, &[insert], TxnSource::Native, None).unwrap();
    assert_eq!(ed.window_scroll_rows(window), Some(5));
    ed.run_command("undo", None);
    assert_eq!(ed.window_scroll_rows(window), Some(3));
    // Another width is wrapped at that width.
    ed.set_window_size(window, 10, 100).unwrap();
    assert_eq!(ed.window_scroll_rows(window), Some(2));
}

#[test]
fn prose_files_start_wrapped_and_filled_and_code_neither() {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me");
    fs.add_file("/home/me/notes.md", "# Notes\n");
    fs.add_file("/home/me/entry.hel", "= Entry\n");
    fs.add_file("/home/me/todo.txt", "todo\n");
    fs.add_file("/home/me/main.rs", "fn main() {}\n");
    let mut ed = example_config::editor();
    ed.set_file_system(fs.clone());
    let md = ed.open_file("/home/me/notes.md").unwrap();
    let hel = ed.open_file("/home/me/entry.hel").unwrap();
    let txt = ed.open_file("/home/me/todo.txt").unwrap();
    let rs = ed.open_file("/home/me/main.rs").unwrap();
    assert!(ed.visual_line_mode(md) && ed.auto_fill(md));
    // auto-fill in all prose, not only Markdown (decision 0045).
    assert!(ed.visual_line_mode(hel) && ed.auto_fill(hel));
    assert!(ed.visual_line_mode(txt) && ed.auto_fill(txt));
    assert!(!ed.visual_line_mode(rs) && !ed.auto_fill(rs));

    // The session keeps what differs from that.
    ed.set_visual_line_mode(md, false).unwrap();
    ed.set_auto_fill(hel, false);
    ed.set_auto_fill(rs, true);
    ed.set_fill_column(rs, Some(100));
    let text = ed.session().to_text();
    let saved = SavedSession::from_text(&text).unwrap();
    let mut back = example_config::editor();
    back.set_file_system(fs);
    back.restore_session(&saved);
    let md = back.find_file_buffer("/home/me/notes.md").unwrap();
    let rs = back.find_file_buffer("/home/me/main.rs").unwrap();
    let hel = back.find_file_buffer("/home/me/entry.hel").unwrap();
    assert!(!back.visual_line_mode(md) && back.auto_fill(md));
    assert!(back.visual_line_mode(hel));
    // Turned off in a prose buffer, it stays off.
    assert!(!back.auto_fill(hel));
    assert!(back.auto_fill(rs));
    assert_eq!(back.fill_column(rs), 100);
    assert!(!back.visual_line_mode(rs));
}

/// `A` and `$` stay on the buffer line: appending puts text before the line's newline,
/// in a short line and in a wrapped one.
#[test]
fn append_and_dollar_stay_before_the_newline() {
    let mut ed = editor("Aone\nnext\n", 10, true);
    feed(&mut ed, "AB<ESC>");
    assert_eq!(ed.text(), "AoneB\nnext\n");
    let mut ed = editor(PROSE, 10, true);
    feed(&mut ed, "AZ<ESC>");
    assert!(ed
        .text()
        .starts_with("the quick brown fox jumps over the lazy dogZ\nshort"));
    let mut ed = editor("Aone\nnext\n", 10, true);
    feed(&mut ed, "$");
    assert_eq!(point(&ed), 3, "on the last character");
}
