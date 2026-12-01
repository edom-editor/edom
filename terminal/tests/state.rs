//! The terminal-state library, fed bytes and read back: the first stage of
//! docs/design/decisions/terminal.md.

use edom_terminal::{
    Attention, Color, Cursor, Point, PromptEvent, RowPrompt, Screen, Semantic, Space, Terminal,
    Underline, Width,
};

fn terminal() -> Terminal {
    Terminal::new(80, 24).expect("an 80x24 terminal")
}

fn text(terminal: &Terminal, y: u32) -> String {
    terminal.row_text(Space::Active, y)
}

#[test]
fn the_linked_library_is_the_release_the_declarations_were_written_for() {
    let version = edom_terminal::library_version();
    assert!(version.starts_with("1."), "libghostty-vt {version}");
}

/// The hand-written `repr(C)` types have the sizes the library reports for its own.
#[test]
fn declared_struct_sizes_match_the_librarys_description_of_its_types() {
    let json = edom_terminal::type_layouts_json();
    for (name, size) in edom_terminal::declared_sizes()
        .into_iter()
        .chain(edom_terminal::declared_session_sizes())
    {
        let key = format!("\"{name}\"");
        let at = json
            .find(&key)
            .unwrap_or_else(|| panic!("{name} is not in the type description"));
        let rest = &json[at..];
        let size_at = rest.find("\"size\"").expect("a size");
        let digits: String = rest[size_at + 6..]
            .chars()
            .skip_while(|c| !c.is_ascii_digit())
            .take_while(char::is_ascii_digit)
            .collect();
        assert_eq!(digits.parse::<usize>().ok(), Some(size), "size of {name}");
    }
}

#[test]
fn a_new_terminal_is_blank_with_the_cursor_at_home() {
    let term = terminal();
    assert_eq!(term.size(), (80, 24));
    assert_eq!(
        term.cursor(),
        Cursor {
            x: 0,
            y: 0,
            visible: true,
            pending_wrap: false
        }
    );
    assert_eq!(term.screen(), Screen::Primary);
    assert_eq!(text(&term, 0), "");
    assert_eq!(term.cell(Point::active(0, 0)).expect("a cell").text, "");
    assert!(term.cell(Point::active(80, 0)).is_none());
    assert!(term.cell(Point::active(0, 24)).is_none());
    assert_eq!(
        Terminal::new(0, 24).err(),
        Some(edom_terminal::Error::InvalidValue)
    );
}

#[test]
fn sgr_colours_and_attributes_are_read_back_per_cell() {
    let mut term = terminal();
    term.feed(b"plain \x1b[1;31mbold\x1b[0m \x1b[3;38;2;10;20;30;48;5;200mrgb\x1b[0m");
    term.feed(b" \x1b[4:3;58;2;1;2;3mcurly\x1b[0m \x1b[7;9;2mx\x1b[0m");
    assert_eq!(text(&term, 0), "plain bold rgb curly x");

    let plain = term.cell(Point::active(0, 0)).expect("a cell");
    assert_eq!(plain.text, "p");
    assert_eq!(plain.style, Default::default());

    let bold = term.cell(Point::active(6, 0)).expect("a cell");
    assert_eq!(bold.text, "b");
    assert!(bold.style.bold);
    assert_eq!(bold.style.fg, Color::Palette(1));
    assert_eq!(bold.style.bg, Color::Default);

    let rgb = term.cell(Point::active(11, 0)).expect("a cell");
    assert_eq!(rgb.text, "r");
    assert!(rgb.style.italic && !rgb.style.bold);
    assert_eq!(rgb.style.fg, Color::Rgb(10, 20, 30));
    assert_eq!(rgb.style.bg, Color::Palette(200));

    let curly = term.cell(Point::active(15, 0)).expect("a cell");
    assert_eq!(curly.style.underline, Underline::Curly);
    assert_eq!(curly.style.underline_color, Color::Rgb(1, 2, 3));

    let x = term.cell(Point::active(21, 0)).expect("a cell");
    assert!(x.style.inverse && x.style.strikethrough && x.style.faint);

    // The reset took: the space between styled runs is unstyled.
    assert_eq!(
        term.cell(Point::active(10, 0)).expect("a cell").style,
        Default::default()
    );
}

#[test]
fn cursor_movement_places_text_and_reports_the_cursor() {
    let mut term = terminal();
    term.feed(b"\x1b[5;10HX");
    assert_eq!(term.cell(Point::active(9, 4)).expect("a cell").text, "X");
    let cursor = term.cursor();
    assert_eq!((cursor.x, cursor.y), (10, 4));

    term.feed(b"\x1b[2A\x1b[3D\x1b[?25l");
    let cursor = term.cursor();
    assert_eq!((cursor.x, cursor.y, cursor.visible), (7, 2, false));

    term.feed(b"\r\nnext");
    assert_eq!(text(&term, 3), "next");
}

#[test]
fn a_long_line_wraps_and_the_rows_say_so() {
    let mut term = terminal();
    let line: String = (0..100)
        .map(|i| char::from(b'a' + (i % 26) as u8))
        .collect();
    term.feed(line.as_bytes());

    assert_eq!(text(&term, 0), &line[..80]);
    assert_eq!(text(&term, 1), &line[80..]);
    let first = term.row(Space::Active, 0).expect("a row");
    let second = term.row(Space::Active, 1).expect("a row");
    assert!(first.wrap && !first.wrap_continuation);
    assert!(second.wrap_continuation && !second.wrap);
    let cursor = term.cursor();
    assert_eq!((cursor.x, cursor.y, cursor.pending_wrap), (20, 1, false));

    // Exactly filling a row leaves the cursor on it, waiting to wrap.
    let mut term = terminal();
    term.feed(&[b'z'; 80]);
    let cursor = term.cursor();
    assert_eq!((cursor.x, cursor.y, cursor.pending_wrap), (79, 0, true));
    assert!(!term.row(Space::Active, 0).expect("a row").wrap);
}

#[test]
fn the_alternate_screen_hides_the_primary_one_and_gives_it_back() {
    let mut term = terminal();
    term.feed(b"primary\r\nsecond");
    term.feed(b"\x1b[?1049h");
    assert_eq!(term.screen(), Screen::Alternate);
    assert_eq!(text(&term, 0), "");

    term.feed(b"\x1b[HALT");
    assert_eq!(text(&term, 0), "ALT");

    term.feed(b"\x1b[?1049l");
    assert_eq!(term.screen(), Screen::Primary);
    assert_eq!(text(&term, 0), "primary");
    assert_eq!(text(&term, 1), "second");
    let cursor = term.cursor();
    assert_eq!((cursor.x, cursor.y), (6, 1));
}

// spec: platform/terminals#R7
#[test]
fn a_bell_and_desktop_notifications_ask_for_attention() {
    let mut term = terminal();
    assert!(term.take_attention().is_empty());
    term.feed(b"done\x07");
    // OSC 9 (iTerm2's form) has a body only; OSC 777 (rxvt's) a title and a body.
    term.feed(b"\x1b]9;Claude is waiting for your input\x07");
    term.feed(b"\x1b]777;notify;opencode;Ready\x1b\\");
    assert_eq!(
        term.take_attention(),
        vec![
            Attention::Bell,
            Attention::Notification {
                title: String::new(),
                body: "Claude is waiting for your input".to_owned(),
            },
            Attention::Notification {
                title: "opencode".to_owned(),
                body: "Ready".to_owned(),
            },
        ]
    );
    assert!(term.take_attention().is_empty());
    assert_eq!(text(&term, 0), "done", "BEL draws nothing");
    // A program that rings in a loop leaves the last sixteen.
    term.feed(&[0x07; 100]);
    assert_eq!(term.take_attention().len(), 16);
}

// spec: platform/terminals#R6
#[test]
fn osc_133_marks_prompts_input_and_output() {
    let mut term = terminal();
    term.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07ls -l\x1b]133;C\x07\r\n");
    term.feed(b"total 0\r\n\x1b]133;D;3\x07");
    term.feed(b"\x1b]133;A\x1b\\$ ");

    assert_eq!(
        term.take_prompt_events(),
        vec![
            PromptEvent::PromptStart,
            PromptEvent::InputStart,
            PromptEvent::OutputStart { command: None },
            PromptEvent::CommandEnd { exit_code: Some(3) },
            PromptEvent::PromptStart,
        ]
    );
    assert!(term.take_prompt_events().is_empty());

    // The rows a prompt jump lands on.
    let prompts: Vec<u32> = (0..24)
        .filter(|&y| term.row(Space::Active, y).expect("a row").prompt == RowPrompt::Prompt)
        .collect();
    assert_eq!(prompts, vec![0, 2]);

    // And what each cell is.
    let kind = |x| term.cell(Point::active(x, 0)).expect("a cell").semantic;
    assert_eq!(kind(0), Semantic::Prompt);
    assert_eq!(kind(2), Semantic::Input);
    assert_eq!(
        term.cell(Point::active(0, 1)).expect("a cell").semantic,
        Semantic::Output
    );
}

// spec: platform/terminals#R2, platform/terminals#R11
#[test]
fn queries_are_answered_through_the_reply_queue() {
    let mut term = terminal();
    term.feed(b"\x1b[3;7H\x1b[6n");
    assert_eq!(term.take_replies(), b"\x1b[3;7R");
    assert!(term.take_replies().is_empty());
}

/// OSC 52 is ignored (SEC-0114, spec/platform/terminals.md#R8): a program's clipboard
/// write reaches nothing and leaves nothing on the screen, and a clipboard read is not
/// answered. If a libghostty update starts answering it, this fails.
#[test]
// spec: platform/terminals#R8
// spec: platform/terminals#R150
fn clipboard_requests_of_a_program_are_ignored() {
    let mut term = terminal();
    // Write "secret" (base64), then ask for the clipboard, in both terminators.
    term.feed(b"\x1b]52;c;c2VjcmV0\x07\x1b]52;c;?\x07\x1b]52;p;?\x1b\\ok");
    assert!(
        term.take_replies().is_empty(),
        "no clipboard read is answered"
    );
    assert_eq!(text(&term, 0).trim_end(), "ok");
}

#[test]
fn wide_characters_take_two_cells_and_clusters_stay_together() {
    let mut term = terminal();
    term.feed("世界e\u{301}".as_bytes());
    let first = term.cell(Point::active(0, 0)).expect("a cell");
    assert_eq!((first.text.as_str(), first.width), ("世", Width::Wide));
    let tail = term.cell(Point::active(1, 0)).expect("a cell");
    assert_eq!((tail.text.as_str(), tail.width), ("", Width::SpacerTail));
    assert_eq!(term.cell(Point::active(2, 0)).expect("a cell").text, "界");
    assert_eq!(text(&term, 0), "世界e\u{301}");
    assert_eq!(term.cursor().x, 5);
}

// spec: platform/terminals#R1, platform/terminals#R4, platform/terminals#R5
#[test]
fn title_directory_and_hyperlinks_are_kept() {
    let mut term = terminal();
    term.feed(b"\x1b]0;a title\x07\x1b]7;file://host/tmp/dir\x07");
    term.feed(b"see \x1b]8;;https://example.com/x\x07here\x1b]8;;\x07.");
    assert_eq!(term.title(), "a title");
    assert_eq!(term.pwd(), "file://host/tmp/dir");

    assert!(!term.cell(Point::active(0, 0)).expect("a cell").hyperlink);
    assert!(term.cell(Point::active(4, 0)).expect("a cell").hyperlink);
    assert_eq!(
        term.hyperlink(Point::active(5, 0)).as_deref(),
        Some("https://example.com/x")
    );
    assert_eq!(term.hyperlink(Point::active(0, 0)), None);
}

// spec: platform/terminals#R30
#[test]
fn output_that_scrolls_off_is_kept_as_scrollback() {
    let mut term = terminal();
    for i in 0..30 {
        term.feed(format!("line {i}\r\n").as_bytes());
    }
    assert_eq!(term.scrollback_rows(), 7);
    assert_eq!(term.row_text(Space::Screen, 0), "line 0");
    assert_eq!(term.row_text(Space::History, 6), "line 6");
    assert_eq!(text(&term, 0), "line 7");
    assert_eq!(text(&term, 22), "line 29");
    assert_eq!(term.cell(Point::screen(5, 29)).expect("a cell").text, "2");
}

#[test]
fn only_changed_rows_are_reported_dirty() {
    let mut term = terminal();
    term.feed(b"one\r\ntwo\r\nthree");
    let first = term.take_dirty();
    assert!(first.rows.contains(&0) && first.rows.contains(&2));

    let nothing = term.take_dirty();
    assert!(!nothing.full);
    assert_eq!(nothing.rows, Vec::<u16>::new());

    // The row written to, and the row the cursor left.
    term.feed(b"\x1b[2;1Hchanged");
    let one = term.take_dirty();
    assert!(!one.full);
    assert_eq!(one.rows, vec![1, 2]);

    // Typing on the cursor's row dirties that row alone.
    term.feed(b"!");
    assert_eq!(term.take_dirty().rows, vec![1]);

    // Moving the cursor without writing: the row left and the row arrived at.
    term.feed(b"\x1b[11;1H");
    assert_eq!(term.take_dirty().rows, vec![1, 10]);
}

#[test]
fn resizing_reflows_wrapped_lines() {
    let mut term = terminal();
    let line = "x".repeat(100);
    term.feed(line.as_bytes());
    term.resize(120, 24, 8, 16).expect("a resize");
    assert_eq!(term.size(), (120, 24));
    assert_eq!(text(&term, 0), line);
    assert_eq!(text(&term, 1), "");
    assert!(term.take_dirty().full);
}

#[test]
fn a_terminal_can_be_moved_to_another_thread() {
    let mut term = terminal();
    term.feed(b"here");
    let term = std::thread::spawn(move || {
        term.feed(b" and there");
        term
    })
    .join()
    .expect("the thread");
    assert_eq!(text(&term, 0), "here and there");
}

/// The editor's theme given to the library: the default colours a frame reports, palette
/// entries resolved through it, and the answers to programs that ask.
// spec: platform/terminals#R2, platform/terminals#R11
#[test]
fn the_theme_sets_the_default_colours_the_palette_and_the_answers_to_queries() {
    use edom_terminal::{Colors, GridRgb};
    let mut ansi = [GridRgb(0, 0, 0); 16];
    ansi[1] = GridRgb(0xB3, 0x26, 0x1E);
    let colors = Colors {
        foreground: GridRgb(0x20, 0x20, 0x20),
        background: GridRgb(0xFF, 0xFF, 0xFF),
        cursor: GridRgb(0x2F, 0x6F, 0xDE),
        ansi,
    };
    assert!(!colors.dark());
    let mut term = terminal();
    // Before: the library's own defaults.
    let before = term.frame(true);
    assert_ne!(before.background, colors.background);
    term.set_colors(&colors).expect("colours set");
    term.feed(b"\x1b[31mred\x1b[0m");
    let frame = term.frame(true);
    assert_eq!(frame.foreground, colors.foreground);
    assert_eq!(frame.background, colors.background);
    let row = frame.rows[0].row.as_ref().expect("row 0");
    assert_eq!(row.cells[0].fg, Some(ansi[1]));
    assert_eq!(row.cells[0].bg, None);

    term.feed(b"\x1b]11;?\x07");
    let reply = String::from_utf8_lossy(&term.take_replies()).into_owned();
    assert!(reply.contains("rgb:ffff/ffff/ffff"), "{reply:?}");
    term.feed(b"\x1b]10;?\x07");
    let reply = String::from_utf8_lossy(&term.take_replies()).into_owned();
    assert!(reply.contains("rgb:2020/2020/2020"), "{reply:?}");
    term.feed(b"\x1b[?996n");
    assert_eq!(term.take_replies(), b"\x1b[?997;2n", "light");
    let dark = Colors {
        background: GridRgb(0x10, 0x10, 0x10),
        foreground: GridRgb(0xEE, 0xEE, 0xEE),
        ..colors
    };
    assert!(dark.dark());
    term.set_colors(&dark).expect("colours set");
    term.feed(b"\x1b[?996n");
    assert_eq!(term.take_replies(), b"\x1b[?997;1n", "dark");
}

#[cfg(target_os = "macos")]
#[test]
fn the_login_shell_is_read_from_the_user_database() {
    let shell = edom_terminal::login_shell().expect("the account has a shell");
    assert!(shell.starts_with('/'), "{shell}");
}

#[cfg(target_os = "macos")]
#[test]
fn users_groups_and_local_times_for_listings() {
    // uid 0 and gid 0 are root and wheel on every Mac.
    assert_eq!(edom_terminal::user_name(0).as_deref(), Some("root"));
    assert_eq!(edom_terminal::group_name(0).as_deref(), Some("wheel"));
    assert_eq!(edom_terminal::user_name(4_000_000_000), None);
    let time = edom_terminal::local_time(1_700_000_000).expect("a time");
    // 2023-11-14 22:13:20 UTC: the 14th or the 15th in any time zone.
    assert_eq!((time.year, time.month), (2023, 11));
    assert!((14..=15).contains(&time.day), "{time:?}");
    assert!(time.hour < 24 && time.minute < 60);
}
