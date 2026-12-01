//! `visual-fill-column-mode`, the global wrapping modes and `C-a`/`C-e` by screen rows
//! (EN-0008).

use std::sync::Arc;

use edom_core::{Editor, KeyChord, KeySeq, MemFs, Op, SavedSession, TxnSource};

/// Line 0 wraps at 20 columns as "the quick brown fox " "jumps over the lazy " "dog".
const PROSE: &str = "the quick brown fox jumps over the lazy dog\nshort\n";

fn editor(text: &str, columns: usize, evil: bool) -> Editor {
    let mut ed = Editor::new();
    let insert = Op::Insert {
        pos: 0,
        text: text.to_owned(),
    };
    ed.apply_ops(1, &[insert], TxnSource::Native, None).unwrap();
    ed.set_point(1, 0).unwrap();
    let window = ed.selected_window();
    ed.set_window_size(window, 10, columns).unwrap();
    ed.set_evil(evil);
    ed.set_visual_line_mode(1, true).unwrap();
    ed
}

fn keys(ed: &mut Editor, seq: &str) {
    let seq: KeySeq = seq.parse().unwrap();
    for chord in seq.chords() {
        ed.handle_key(*chord);
    }
}

fn point(ed: &Editor) -> usize {
    ed.buffer(1).unwrap().point()
}

#[test]
fn the_column_is_the_fill_width_centred_in_a_wider_window() {
    let mut ed = editor(PROSE, 120, false);
    let window = ed.selected_window();
    assert_eq!(ed.window_wrap(window), Some(120));
    assert_eq!(ed.window_margin(window), Some(0));

    ed.set_visual_fill_column_mode(1, true).unwrap();
    assert_eq!(ed.visual_fill_column_width(1), 90);
    assert!(ed.visual_fill_column_center_text(1));
    assert_eq!(ed.window_wrap(window), Some(90));
    assert_eq!(ed.window_margin(window), Some(15));
    let view = ed.window_view(window).unwrap();
    assert_eq!((view.wrap, view.margin, view.columns), (Some(90), 15, 120));

    // An odd blank: the extra column is on the right.
    ed.set_window_size(window, 10, 121).unwrap();
    assert_eq!(ed.window_margin(window), Some(15));
    // Not centred: at the left edge.
    ed.set_visual_fill_column_center_text(1, Some(false));
    assert_eq!(ed.window_margin(window), Some(0));
    assert_eq!(ed.window_wrap(window), Some(90));
    ed.set_visual_fill_column_center_text(1, None);

    // A narrower window wraps at its own width, with no margin.
    ed.set_window_size(window, 10, 60).unwrap();
    assert_eq!(ed.window_wrap(window), Some(60));
    assert_eq!(ed.window_margin(window), Some(0));

    // Another width: the rows follow it.
    ed.set_window_size(window, 10, 120).unwrap();
    ed.set_visual_fill_column_width(1, Some(20));
    assert_eq!(ed.window_wrap(window), Some(20));
    assert_eq!(ed.window_margin(window), Some(50));
    assert_eq!(ed.window_scroll_rows(window), Some(3 + 1 + 1));

    // Without visual-line-mode the mode shows nothing.
    ed.set_visual_line_mode(1, false).unwrap();
    assert_eq!(ed.window_wrap(window), None);
    assert_eq!(ed.window_margin(window), Some(0));

    // The command toggles it, with a message.
    ed.set_visual_line_mode(1, true).unwrap();
    ed.run_command("visual-fill-column-mode", None);
    assert!(!ed.visual_fill_column_mode(1));
    assert_eq!(
        ed.message(),
        Some("Visual-Fill-Column mode disabled in current buffer")
    );
    assert_eq!(ed.window_wrap(window), Some(120));
    ed.run_command_with_args("set-visual-fill-column-width", Some(70), Vec::new());
    assert_eq!(ed.visual_fill_column_width(1), 70);
    ed.run_command("visual-fill-column-toggle-center-text", None);
    assert!(!ed.visual_fill_column_center_text(1));
}

#[test]
fn j_and_k_move_by_rows_of_the_narrower_column() {
    let mut ed = editor(PROSE, 120, true);
    ed.set_visual_fill_column_mode(1, true).unwrap();
    ed.set_visual_fill_column_width(1, Some(20));
    keys(&mut ed, "j");
    assert_eq!(point(&ed), 20, "the second row of the first line");
    keys(&mut ed, "j j");
    assert_eq!(point(&ed), 44, "the next line");
}

#[test]
fn prose_starts_with_the_column_and_the_session_keeps_what_differs() {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me");
    fs.add_file("/home/me/notes.md", "# Notes\n");
    fs.add_file("/home/me/entry.org", "* Entry\n");
    fs.add_file("/home/me/main.rs", "fn main() {}\n");
    let mut ed = Editor::new();
    ed.set_file_system(fs.clone());
    let md = ed.open_file("/home/me/notes.md").unwrap();
    let org = ed.open_file("/home/me/entry.org").unwrap();
    let rs = ed.open_file("/home/me/main.rs").unwrap();
    assert!(ed.visual_line_mode(md) && ed.visual_fill_column_mode(md));
    assert!(ed.visual_fill_column_mode(org));
    assert!(!ed.visual_fill_column_mode(rs));

    ed.set_visual_fill_column_width(md, Some(72));
    ed.set_visual_fill_column_center_text(org, Some(false));
    ed.set_visual_fill_column_mode(rs, true).unwrap();
    let text = ed.session().to_text();
    let saved = SavedSession::from_text(&text).unwrap();
    let mut back = Editor::new();
    back.set_file_system(fs);
    back.restore_session(&saved);
    let md = back.find_file_buffer("/home/me/notes.md").unwrap();
    let org = back.find_file_buffer("/home/me/entry.org").unwrap();
    let rs = back.find_file_buffer("/home/me/main.rs").unwrap();
    assert_eq!(back.visual_fill_column_width(md), 72);
    assert!(!back.visual_fill_column_center_text(org));
    assert!(back.visual_fill_column_mode(rs));
}

#[test]
fn the_global_modes_turn_the_mode_on_everywhere_and_in_new_buffers() {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me");
    fs.add_file("/home/me/main.rs", "fn main() {}\n");
    let mut ed = Editor::new();
    ed.set_file_system(fs);
    let other = ed.create_buffer("other");
    assert!(!ed.visual_line_mode(1) && !ed.visual_line_mode(other));

    ed.run_command("global-visual-line-mode", None);
    assert!(ed.global_visual_line_mode());
    assert_eq!(ed.message(), Some("Global Visual-Line mode enabled"));
    assert!(ed.visual_line_mode(1) && ed.visual_line_mode(other));
    // Buffers made or visited while it is on.
    let new = ed.create_buffer("new");
    assert!(ed.visual_line_mode(new));
    let rs = ed.open_file("/home/me/main.rs").unwrap();
    assert!(ed.visual_line_mode(rs));
    // The minibuffer's input stays one line.
    ed.run_command("execute-extended-command", None);
    let input = ed.minibuffer().unwrap().buffer();
    assert!(!ed.visual_line_mode(input));
    ed.abort_prompt();

    ed.run_command("global-visual-fill-column-mode", None);
    assert!(ed.global_visual_fill_column_mode());
    assert!(ed.visual_fill_column_mode(rs) && ed.visual_fill_column_mode(other));

    // Off: off in every buffer.
    ed.run_command("global-visual-line-mode", None);
    assert!(!ed.global_visual_line_mode());
    assert!(!ed.visual_line_mode(1) && !ed.visual_line_mode(rs));
    ed.run_command_with_args("global-visual-fill-column-mode", Some(0), Vec::new());
    assert!(!ed.visual_fill_column_mode(rs));
    let later = ed.create_buffer("later");
    assert!(!ed.visual_line_mode(later));
}

#[test]
fn c_a_and_c_e_go_to_the_ends_of_rows_with_evil_off() {
    let mut ed = editor(PROSE, 20, false);
    let describe = |ed: &Editor, keys: &str| {
        ed.describe_key(&keys.parse().unwrap())
            .map(|d| d.command)
            .unwrap_or_default()
    };
    assert_eq!(describe(&ed, "C-a"), "beginning-of-visual-line");
    assert_eq!(describe(&ed, "C-e"), "end-of-visual-line");
    assert_eq!(describe(&ed, "<home>"), "beginning-of-visual-line");
    assert_eq!(describe(&ed, "<end>"), "end-of-visual-line");
    // Row 2 of line 0 is "jumps over the lazy " (20 to 40).
    ed.set_point(1, 25).unwrap();
    ed.handle_key(KeyChord::ctrl('a'));
    assert_eq!(point(&ed), 20);
    ed.handle_key(KeyChord::ctrl('e'));
    assert_eq!(point(&ed), 39, "on the blank the row breaks after");
    // On the line's last row, the line's end.
    ed.set_point(1, 41).unwrap();
    ed.handle_key(KeyChord::ctrl('e'));
    assert_eq!(point(&ed), 43);
    // A count: rows down first.
    ed.set_point(1, 2).unwrap();
    ed.run_command_with_args("end-of-visual-line", Some(2), Vec::new());
    assert_eq!(point(&ed), 39);
    // C-n and C-p go by rows too, as before.
    ed.set_point(1, 2).unwrap();
    ed.handle_key(KeyChord::ctrl('n'));
    assert_eq!(point(&ed), 22);

    // Out of the mode the keys are the line's again.
    ed.set_visual_line_mode(1, false).unwrap();
    assert_eq!(describe(&ed, "C-a"), "move-beginning-of-line");
    ed.set_point(1, 25).unwrap();
    ed.handle_key(KeyChord::ctrl('a'));
    assert_eq!(point(&ed), 0);

    // Evil's states keep theirs.
    let ed = editor(PROSE, 20, true);
    assert_ne!(describe(&ed, "C-a"), "beginning-of-visual-line");
}
