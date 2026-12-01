//! `display-line-numbers-mode` (EN-0018): the per-buffer and global modes, the buffers the
//! global mode leaves out, what a window shows, the narrower text it wraps, the session.

use std::sync::Arc;

use edom_core::{
    Editor, FakeTerminal, KeyOutcome, LineNumberType, LineNumbers, MemFs, MemNet, MemProcesses, Op,
    SavedSession, TxnSource, Value,
};

fn editor(text: &str, columns: usize) -> Editor {
    let mut ed = Editor::new();
    let insert = Op::Insert {
        pos: 0,
        text: text.to_owned(),
    };
    ed.apply_ops(1, &[insert], TxnSource::Native, None).unwrap();
    ed.set_point(1, 0).unwrap();
    let window = ed.selected_window();
    ed.set_window_size(window, 10, columns).unwrap();
    ed
}

fn numbers(ed: &Editor) -> Option<LineNumbers> {
    ed.window_view(ed.selected_window()).unwrap().line_numbers
}

fn ran(outcome: KeyOutcome) {
    assert!(matches!(outcome, KeyOutcome::Ran { .. }), "{outcome:?}");
}

#[test]
fn the_mode_is_off_until_turned_on_and_toggles_per_buffer() {
    let mut ed = editor("one\ntwo\nthree\n", 80);
    let other = ed.create_buffer("other");
    assert!(!ed.display_line_numbers_mode(1));
    assert_eq!(numbers(&ed), None);

    ran(ed.run_command("display-line-numbers-mode", None));
    assert!(ed.display_line_numbers_mode(1));
    assert!(!ed.display_line_numbers_mode(other));
    assert_eq!(
        ed.message(),
        Some("Display-Line-Numbers mode enabled in current buffer")
    );
    // Four lines (the one after the last line break too): one digit, a blank each side.
    let shown = numbers(&ed).expect("numbers");
    assert_eq!(shown.kind, LineNumberType::Absolute);
    assert_eq!((shown.digits, shown.gutter()), (1, 3));
    assert_eq!(shown.label(4), " 4 ");

    // A prefix argument or a Lisp argument says on or off.
    ran(ed.run_command("display-line-numbers-mode", Some(1)));
    assert!(ed.display_line_numbers_mode(1));
    ran(ed.run_command_with_args("display-line-numbers-mode", None, vec![Value::Int(0)]));
    assert!(!ed.display_line_numbers_mode(1));
    ran(ed.run_command_with_args("display-line-numbers-mode", None, vec![Value::Bool(true)]));
    assert!(ed.display_line_numbers_mode(1));
    ran(ed.run_command("display-line-numbers-mode", None));
    assert!(!ed.display_line_numbers_mode(1));
}

#[test]
fn the_global_mode_covers_every_buffer_of_text_and_new_ones() {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me");
    fs.add_file("/home/me/main.rs", "fn main() {}\n");
    let mut ed = editor("text", 80);
    ed.set_file_system(fs);
    let other = ed.create_buffer("other");

    // From an init file: (run-command "global-display-line-numbers-mode" 1).
    ran(ed.run_command_with_args(
        "global-display-line-numbers-mode",
        None,
        vec![Value::Int(1)],
    ));
    assert!(ed.global_display_line_numbers_mode());
    assert_eq!(
        ed.message(),
        Some("Global Display-Line-Numbers mode enabled")
    );
    assert!(ed.display_line_numbers_mode(1) && ed.display_line_numbers_mode(other));
    let made = ed.create_buffer("made");
    let visited = ed.open_file("/home/me/main.rs").unwrap();
    assert!(ed.display_line_numbers_mode(made) && ed.display_line_numbers_mode(visited));

    // A buffer's own toggle is its own; the global mode set again sets every buffer.
    ed.set_display_line_numbers_mode(other, false).unwrap();
    assert!(!ed.display_line_numbers_mode(other));
    assert!(ed.display_line_numbers_mode(made));
    ed.set_global_display_line_numbers_mode(false);
    assert!(!ed.display_line_numbers_mode(1) && !ed.display_line_numbers_mode(made));
    ed.set_display_line_numbers_mode(made, true).unwrap();
    ed.set_global_display_line_numbers_mode(true);
    assert!(
        ed.display_line_numbers_mode(other),
        "set again: on everywhere"
    );
    ed.set_global_display_line_numbers_mode(false);
    assert!(!ed.display_line_numbers_mode(made), "off everywhere");
}

#[test]
fn terminals_pages_and_the_minibuffer_show_no_numbers() {
    let mut ed = editor("text", 80);
    let processes = Arc::new(MemProcesses::new());
    processes.pty_program("fake-sh", |_| FakeTerminal::shell("$ "));
    ed.set_process_runner(processes);
    ed.set_terminal_shell("fake-sh");
    ed.set_fetcher(Arc::new(MemNet::new()));
    ed.set_web_host(true);
    ed.set_global_display_line_numbers_mode(true);

    ed.run_command("terminal", None);
    let terminal = ed.current_buffer();
    assert!(ed.is_terminal(terminal), "{:?}", ed.message());
    assert!(!ed.display_line_numbers_mode(terminal));
    assert_eq!(numbers(&ed), None);
    assert!(ed.set_display_line_numbers_mode(terminal, true).is_err());

    let page = ed.browse("https://example.org/").expect("the page opens");
    assert!(ed.is_web_page(page));
    assert!(!ed.display_line_numbers_mode(page));
    assert!(ed.set_display_line_numbers_mode(page, true).is_err());

    ed.run_command("execute-extended-command", None);
    let input = ed.minibuffer_buffer().expect("a prompt");
    assert!(!ed.display_line_numbers_mode(input));

    // Turning a refused mode off is fine.
    assert!(ed.set_display_line_numbers_mode(terminal, false).is_ok());
}

#[test]
fn the_width_follows_the_line_count_or_the_lines_shown() {
    let text: String = (1..=120).map(|n| format!("line {n}\n")).collect();
    let mut ed = editor(&text, 80);
    ed.set_display_line_numbers_mode(1, true).unwrap();
    // 121 lines: three digits from the start, at the top of the buffer too.
    assert_eq!(numbers(&ed).unwrap().digits, 3);
    // Sized from what is shown, as Emacs's default: ten lines from the top need two.
    ran(ed.run_command_with_args(
        "set-display-line-numbers-width-start",
        None,
        vec![Value::Bool(false)],
    ));
    assert_eq!(ed.display_line_numbers_width_start(), None);
    assert_eq!(numbers(&ed).unwrap().digits, 2);
    let end = ed.buffer(1).unwrap().len_chars();
    ed.set_point(1, end).unwrap();
    assert_eq!(numbers(&ed).unwrap().digits, 3);
    // A number is lines added to the count.
    ran(ed.run_command_with_args(
        "set-display-line-numbers-width-start",
        None,
        vec![Value::Int(900)],
    ));
    assert_eq!(numbers(&ed).unwrap().digits, 4);
    ran(ed.run_command("set-display-line-numbers-width-start", None));
    assert_eq!(ed.display_line_numbers_width_start(), None);
    // Relative and visual numbers count to the window's rows, past a short buffer's lines.
    let mut short = editor("a\nb\n", 80);
    short.set_display_line_numbers_mode(1, true).unwrap();
    short.set_display_line_numbers_type(LineNumberType::Visual);
    let window = short.selected_window();
    short.set_window_size(window, 30, 80).unwrap();
    assert_eq!(numbers(&short).unwrap().digits, 2);
    short.set_display_line_numbers_type(LineNumberType::Absolute);
    assert_eq!(numbers(&short).unwrap().digits, 1);
    ran(ed.run_command("set-display-line-numbers-width-start", None));
    assert_eq!(ed.display_line_numbers_width_start(), Some(0));
}

#[test]
fn the_type_and_the_current_line_are_settings() {
    let mut ed = editor("a\nb\nc\n", 80);
    ed.set_display_line_numbers_mode(1, true).unwrap();
    for (text, kind) in [
        ("relative", LineNumberType::Relative),
        ("visual", LineNumberType::Visual),
        ("t", LineNumberType::Absolute),
        ("absolute", LineNumberType::Absolute),
    ] {
        ran(ed.run_command_with_args(
            "set-display-line-numbers-type",
            None,
            vec![Value::Str(text.into())],
        ));
        assert_eq!(ed.display_line_numbers_type(), kind);
        assert_eq!(numbers(&ed).unwrap().kind, kind);
    }
    let bad = ed.run_command_with_args(
        "set-display-line-numbers-type",
        None,
        vec![Value::Str("sideways".into())],
    );
    assert!(matches!(bad, KeyOutcome::Failed { .. }), "{bad:?}");
    assert!(ed.display_line_numbers_current_absolute());
    ran(ed.run_command_with_args(
        "set-display-line-numbers-current-absolute",
        None,
        vec![Value::Str("no".into())],
    ));
    assert!(!numbers(&ed).unwrap().current_absolute);
}

#[test]
fn numbers_say_what_each_kind_counts() {
    let numbers = |kind, current_absolute| LineNumbers {
        kind,
        digits: 2,
        current_absolute,
    };
    let absolute = numbers(LineNumberType::Absolute, true);
    assert_eq!(absolute.number(4, 0, 9, 3), Some(5));
    assert_eq!(
        absolute.number(4, 1, 9, 3),
        None,
        "a wrapped line's second row"
    );
    assert!(absolute.is_current(9, 0, 9, 0) && !absolute.is_current(9, 1, 9, 0));
    let relative = numbers(LineNumberType::Relative, true);
    assert_eq!(relative.number(4, 0, 9, 7), Some(5));
    assert_eq!(relative.number(12, 0, 9, 7), Some(3));
    assert_eq!(relative.number(9, 0, 9, 0), Some(10), "its own number");
    assert_eq!(relative.number(9, 2, 9, 0), None);
    assert_eq!(
        numbers(LineNumberType::Relative, false).number(9, 0, 9, 0),
        Some(0)
    );
    let visual = numbers(LineNumberType::Visual, true);
    assert_eq!(visual.number(9, 2, 9, 2), Some(2), "rows, not lines");
    assert_eq!(visual.number(9, 1, 9, 0), Some(10), "the cursor's row");
    assert!(visual.is_current(9, 1, 9, 0) && !visual.is_current(9, 0, 9, 1));
    assert_eq!(absolute.label(7), "  7 ");
    assert_eq!(edom_core::line_numbers::digits(0), 1);
    assert_eq!(edom_core::line_numbers::digits(100), 3);
}

#[test]
fn wrapped_text_is_narrower_by_the_numbers_column() {
    let mut ed = editor("the quick brown fox jumps over the lazy dog\n", 40);
    let window = ed.selected_window();
    ed.set_visual_line_mode(1, true).unwrap();
    assert_eq!(ed.window_wrap(window), Some(40));
    ed.set_display_line_numbers_mode(1, true).unwrap();
    // Two lines: " 1 " is three cells.
    assert_eq!(ed.window_wrap(window), Some(37));
    let view = ed.window_view(window).unwrap();
    assert_eq!((view.wrap, view.margin, view.columns), (Some(37), 0, 40));

    // visual-fill-column centres its column in what the numbers leave: the margin is
    // left of the numbers.
    ed.set_window_size(window, 10, 120).unwrap();
    ed.set_visual_fill_column_mode(1, true).unwrap();
    ed.set_visual_fill_column_width(1, Some(90));
    assert_eq!(ed.window_wrap(window), Some(90));
    assert_eq!(ed.window_margin(window), Some((120 - 3 - 90) / 2));
    ed.set_display_line_numbers_mode(1, false).unwrap();
    assert_eq!(ed.window_margin(window), Some(15));
}

#[test]
fn the_session_keeps_what_a_buffer_sets_against_the_global_mode() {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me");
    fs.add_file("/home/me/a.rs", "fn a() {}\n");
    fs.add_file("/home/me/b.rs", "fn b() {}\n");
    fs.add_file("/home/me/c.rs", "fn c() {}\n");
    let mut ed = Editor::new();
    ed.set_file_system(fs.clone());
    ed.set_global_display_line_numbers_mode(true);
    let a = ed.open_file("/home/me/a.rs").unwrap();
    let b = ed.open_file("/home/me/b.rs").unwrap();
    let c = ed.open_file("/home/me/c.rs").unwrap();
    ed.set_display_line_numbers_mode(a, false).unwrap();
    // Set to what the global mode gives: nothing to keep.
    ed.set_display_line_numbers_mode(c, true).unwrap();
    let text = ed.session().to_text();
    assert_eq!(text.matches("line-numbers").count(), 1, "{text}");
    let saved = SavedSession::from_text(&text).unwrap();

    // The owner's init turns the global mode on before the session comes back.
    let mut back = Editor::new();
    back.set_file_system(fs);
    back.set_global_display_line_numbers_mode(true);
    back.restore_session(&saved);
    let a = back.find_file_buffer("/home/me/a.rs").unwrap();
    let b2 = back.find_file_buffer("/home/me/b.rs").unwrap();
    assert!(!back.display_line_numbers_mode(a));
    assert!(back.display_line_numbers_mode(b2));
    let _ = b;
}
