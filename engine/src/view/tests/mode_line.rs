//! What a mode line says in the doom-modeline layout (decision 0021): the buffer's place
//! in the workspace, the search's matches, the diagnostics, the breadcrumbs, a terminal's
//! command and remote host, and that nothing runs for the mode line in an untrusted
//! directory.

use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_core::{FakeReply, FakeTerminal, MemFs, MemProcesses};

use super::*;

/// Poll the editor's background work until `done` holds, for up to five seconds.
fn wait(editor: &mut Editor, what: &str, done: impl Fn(&Editor) -> bool) {
    let started = Instant::now();
    loop {
        editor.poll_background();
        editor.update_syntax(edom_core::SYNTAX_BUDGET);
        if done(editor) {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// An editor with evil on, on a file system with a project `/home/me/proj` (a git
/// repository on branch `main`) holding `src/main.rs`.
fn project_editor() -> (Editor, Arc<MemProcesses>) {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me/proj");
    fs.add_dir("/home/me/proj/.git");
    fs.add_file("/home/me/proj/.git/HEAD", "ref: refs/heads/main\n");
    fs.add_file(
        "/home/me/proj/src/main.rs",
        "struct Editor;\nimpl Editor {\n    fn terminal_wheel(&self) {\n        let x = 1;\n    }\n}\n",
    );
    let mut editor = edom_example_config::editor();
    editor.set_file_system(fs);
    let processes = Arc::new(MemProcesses::new());
    editor.set_process_runner(processes.clone());
    editor.set_evil(true);
    (editor, processes)
}

#[test]
fn the_place_in_the_workspace_follows_next_buffer() {
    let mut editor = evil_editor_with("");
    editor.create_buffer("two");
    editor.create_buffer("three");
    let place = |editor: &Editor| editor.buffer_place_in_workspace(editor.current_buffer());
    assert_eq!(mode_line_text(&editor).workspace, "1");
    assert_eq!(place(&editor), Some((1, 3)));
    keys(&mut editor, "s-j");
    assert_eq!(place(&editor), Some((2, 3)));
    keys(&mut editor, "s-j s-j");
    assert_eq!(place(&editor), Some((1, 3)), "it wraps");
    keys(&mut editor, "s-k");
    assert_eq!(place(&editor), Some((3, 3)));
    // Another workspace has buffers of its own, and its own name.
    keys(&mut editor, "s-L");
    assert_eq!(mode_line_text(&editor).workspace, "2");
    assert_eq!(place(&editor), Some((1, 1)));
}

/// A frame counts the buffers of the workspace it shows, though another workspace is
/// current: a second frame's row of buffers says its own place.
// spec: engine/faces-themes#R88
#[test]
fn the_place_is_counted_in_the_windows_own_workspace() {
    let mut editor = evil_editor_with("");
    editor.create_buffer("two");
    let first = editor.current_workspace();
    let buffer = editor.current_buffer();
    assert_eq!(editor.buffer_place_in(first, buffer), Some((1, 2)));
    keys(&mut editor, "s-L");
    assert_ne!(editor.current_workspace(), first);
    assert_eq!(editor.buffer_place_in_workspace(buffer), None);
    assert_eq!(editor.buffer_place_in(first, buffer), Some((1, 2)));
}

#[test]
fn a_search_shows_which_match_point_is_on_until_point_moves() {
    let mut editor = evil_editor_with("ab cd ab ef ab\n");
    keys(&mut editor, "g g /");
    type_text(&mut editor, "ab");
    keys(&mut editor, "RET");
    assert_eq!(mode_line_text(&editor).matches.as_deref(), Some("/ab 2/3"));
    keys(&mut editor, "n");
    assert_eq!(mode_line_text(&editor).matches.as_deref(), Some("/ab 3/3"));
    keys(&mut editor, "l");
    assert_eq!(mode_line_text(&editor).matches, None, "point moved off");
}

#[test]
fn breadcrumbs_name_the_definitions_around_point_in_rust() {
    let (mut editor, _) = project_editor();
    editor.open_file("src/main.rs").unwrap();
    // Wide enough for all of them (fit.rs gives them what the rest leaves).
    let window = editor.selected_window();
    editor.set_window_size(window, 40, 160).unwrap();
    keys(&mut editor, "4 G");
    wait(&mut editor, "the syntax tree", |editor| {
        !mode_line_text(editor).crumbs.is_empty()
    });
    let text = mode_line_text(&editor);
    assert_eq!(text.crumbs, ["impl Editor", "fn terminal_wheel"]);
    assert_eq!(text.dir, "src", "relative to the project");
    keys(&mut editor, "g g");
    assert_eq!(mode_line_text(&editor).crumbs, ["struct Editor"]);
}

// spec: engine/faces-themes#R55
#[test]
fn a_terminal_shows_its_running_command_its_remote_host_and_its_last_failure() {
    let mut editor = edom_example_config::editor();
    let processes = Arc::new(MemProcesses::new());
    // A shell on another machine (after ssh), already running `cargo build`; return ends
    // it with status 2.
    let start = "\x1b]7;file://buildbox/srv/app\x07\x1b]133;A\x07$ \x1b]133;B\x07\
                 cargo build\r\n\x1b]133;C;cmdline_url=cargo%20build\x07";
    processes.pty_program("remote-sh", move |_| {
        FakeTerminal::new(start, |input: &[u8]| FakeReply {
            output: match input.contains(&b'\r') {
                true => b"\x1b]133;D;2\x07\x1b]133;A\x07$ \x1b]133;B\x07".to_vec(),
                false => Vec::new(),
            },
            exit: None,
        })
    });
    editor.set_process_runner(processes);
    editor.set_terminal_shell("remote-sh");
    editor.run_command("terminal", None);
    let term = editor.current_buffer();
    wait(&mut editor, "the command", |editor| {
        mode_line_text(editor).running.is_some()
    });
    let text = mode_line_text(&editor);
    assert_eq!(text.host.as_deref(), Some("buildbox"));
    assert_eq!(text.dir, "/srv/app", "a remote directory keeps its form");
    assert_eq!(text.running.as_ref().unwrap().name, "cargo");
    assert_eq!(text.mode, "Terminal");
    assert_eq!(text.icon.unwrap().shape, "terminal");
    // Its time ticks: the next frame is due within a second, and only while it runs.
    let mut view = View::new(1.0);
    let now = Instant::now();
    view.set_clock(now);
    build(&mut view, &editor, 600, 200);
    let due = view.mode_line_due().expect("the time ticks");
    assert!(due > now && due <= now + Duration::from_secs(1), "{due:?}");

    editor.terminal_send(term, b"\r").unwrap();
    wait(&mut editor, "the end of the command", |editor| {
        mode_line_text(editor).running.is_none()
    });
    assert!(
        mode_line_text(&editor).right_text().contains("exit 2"),
        "{:?}",
        mode_line_text(&editor).right()
    );
    build(&mut view, &editor, 600, 200);
    assert_eq!(view.mode_line_due(), None);
}

/// A running command's time and a job's shimmer ask for frames; nothing else does.
// spec: engine/rendering#R5
#[test]
fn only_a_clock_driven_part_asks_for_a_frame() {
    let mut view = View::new(1.0);
    let editor = evil_editor_with("abc");
    view.set_clock(Instant::now());
    build(&mut view, &editor, 400, 200);
    assert_eq!(view.mode_line_due(), None);
}

/// Crumbs that do not fit are dropped whole from the left, behind one `…`; the innermost
/// stays even when it alone is too wide.
// spec: engine/faces-themes#R57
#[test]
fn crumbs_that_do_not_fit_are_dropped_whole_from_the_left() {
    let crumbs = |list: &[&str]| list.iter().map(|c| (*c).to_owned()).collect::<Vec<_>>();
    let all = crumbs(&["impl Editor", "fn terminal_wheel", "if let Some(peek)"]);
    assert_eq!(super::super::fit_crumbs(all.clone(), 100), all);
    assert_eq!(
        super::super::fit_crumbs(all.clone(), 45),
        crumbs(&["\u{2026}", "fn terminal_wheel", "if let Some(peek)"])
    );
    assert_eq!(
        super::super::fit_crumbs(all, 5),
        crumbs(&["\u{2026}", "if let Some(peek)"])
    );
}

/// A frame as many columns wide as `columns` for one window, and the window's mode line
/// parts in it.
fn at_columns(
    view: &mut View,
    editor: &mut Editor,
    columns: usize,
) -> (Rect, Vec<(crate::ModeLinePart, Rect)>) {
    let m = view.metrics();
    let width = (columns as f32 * m.cell_w + 2.0 * view.pad()).ceil() as u32 + 1;
    sized(view, editor, width, 300);
    sized(view, editor, width, 300);
    let window = editor.selected_window();
    let frame = view
        .window_frames()
        .iter()
        .find(|frame| frame.window == window)
        .copied()
        .unwrap();
    assert!(
        frame.columns.abs_diff(columns) <= 1,
        "{frame:?} for {columns}"
    );
    (frame.mode_line.unwrap(), view.mode_line_parts(window))
}

/// The rectangle of the mode's text: the last of the mode's.
fn mode_text(parts: &[(crate::ModeLinePart, Rect)]) -> Rect {
    parts
        .iter()
        .filter(|(part, _)| *part == crate::ModeLinePart::Mode)
        .map(|(_, rect)| *rect)
        .max_by_key(|rect| rect.x)
        .expect("the mode is drawn")
}

/// In a narrow window the parts give way in order and the right end stays in view: the
/// crumbs, the directory, version control, the project and the rest of the right end go
/// first; the name is cut last.
// spec: engine/faces-themes#R57
#[test]
fn a_narrow_mode_line_drops_parts_in_order_and_keeps_its_right_end() {
    use crate::ModeLinePart as Part;
    let (mut editor, _) = project_editor();
    editor.open_file("src/main.rs").unwrap();
    keys(&mut editor, "4 G");
    let window = editor.selected_window();
    editor.set_window_size(window, 40, 160).unwrap();
    wait(&mut editor, "the syntax tree", |editor| {
        !mode_line_text(editor).crumbs.is_empty()
    });
    let mut view = View::new(1.0);
    let mut shown = Vec::new();
    for columns in [120, 80, 60, 40, 24] {
        let (line, parts) = at_columns(&mut view, &mut editor, columns);
        let has = |part: Part| parts.iter().any(|(p, _)| *p == part);
        // Everything drawn is inside the line, the mode last of all at its right end.
        for (part, rect) in &parts {
            assert!(
                rect.x >= line.x && rect.x + rect.width <= line.x + line.width,
                "{columns} columns: {part:?} at {rect:?} out of {line:?}"
            );
        }
        // The mode's text, after its icon.
        let mode = mode_text(&parts);
        let rightmost = parts.iter().map(|(_, r)| r.x + r.width).max().unwrap();
        assert_eq!(
            mode.x + mode.width,
            rightmost,
            "{columns}: the mode is last"
        );
        assert!(has(Part::Name) && has(Part::State), "{columns}: {parts:?}");
        let text = mode_line_text(&editor);
        shown.push((
            columns,
            !text.crumbs.is_empty(),
            !text.dir.is_empty(),
            text.segment("project").is_some(),
            text.workspace.is_empty(),
        ));
        if columns == 24 {
            assert!(
                text.name.ends_with('\u{2026}') || text.name == "main.rs" || text.name.is_empty()
            );
        } else {
            assert_eq!(text.name, "main.rs", "{columns}: the name is cut last");
        }
    }
    // Wide: all of it. 60 columns: the crumbs went first. 40: the directory and the
    // project too. 24: the workspace's box (every window of the workspace names it).
    assert_eq!(shown[0], (120, true, true, true, false));
    assert!(!shown[2].1, "no crumbs at 60 columns: {shown:?}");
    assert_eq!(shown[3], (40, false, false, false, false), "{shown:?}");
    assert_eq!(shown[4], (24, false, false, false, true), "{shown:?}");

    // Two windows side by side, 40 columns each: each keeps its mode in view.
    keys(&mut editor, "C-w v");
    let m = view.metrics();
    let width = (81.0 * m.cell_w + 4.0 * view.pad()).ceil() as u32 + 2;
    sized(&mut view, &mut editor, width, 300);
    sized(&mut view, &mut editor, width, 300);
    for frame in view.window_frames().to_vec() {
        let line = frame.mode_line.unwrap();
        let parts = view.mode_line_parts(frame.window);
        let mode = mode_text(&parts);
        assert!(mode.x + mode.width <= line.x + line.width, "{frame:?}");
        assert!(mode.x >= line.x + line.width / 2, "at the right end");
    }
}

/// The input method on in the buffer is on the right, by its title, as doom-modeline's
/// `input-method` segment shows it.
// spec: engine/faces-themes#R55
#[test]
fn the_input_method_is_on_the_mode_line_by_its_title() {
    let mut editor = edom_example_config::editor();
    // The Agda method is the edom-agda package's (decision 0152), checked by its title in a
    // distribution (decision 0182).
    let buffer = editor.current_buffer();
    let method = |editor: &Editor| {
        mode_line_text(editor)
            .segment("input-method")
            .map(str::to_owned)
    };
    assert_eq!(method(&editor), None);
    editor
        .activate_input_method(buffer, edom_core::InputMethod::TEX)
        .unwrap();
    assert_eq!(method(&editor).as_deref(), Some("\\"));
    // What a click on it runs (`engine/src/engine/clicks.rs`).
    editor.run_command("toggle-input-method", None);
    assert_eq!(method(&editor), None);
}

/// The estimate in cells drops what it must and cuts the name only when nothing else is
/// left to drop.
// spec: engine/faces-themes#R57
#[test]
fn the_name_is_cut_last() {
    let mut text = ModeLineText {
        state: Some(StateBlock::Normal),
        workspace: "notes".to_owned(),
        name: "a-rather-long-file-name.rs".to_owned(),
        dir: "src/deep/down".to_owned(),
        position: "120:4  42%".to_owned(),
        segments: vec![
            Segment {
                name: "lsp",
                index: 0,
                left: false,
                priority: 40,
                text: "rust-analyzer".to_owned(),
                color: None,
                background: None,
                italic: false,
                bold: false,
                icon: None,
            },
            Segment {
                name: "project",
                index: 0,
                left: false,
                priority: 30,
                text: "edom".to_owned(),
                color: None,
                background: None,
                italic: false,
                bold: false,
                icon: None,
            },
        ],
        mode: "Rust".to_owned(),
        ..ModeLineText::default()
    };
    let crumbs = vec!["impl Editor".to_owned(), "fn wheel".to_owned()];
    let mut wide = text.clone();
    super::super::fit::fit_mode_line(&mut wide, 200, crumbs.clone());
    assert_eq!(wide.crumbs, crumbs);
    assert_eq!(wide.segments.len(), 2);
    super::super::fit::fit_mode_line(&mut text, 30, crumbs);
    assert!(text.crumbs.is_empty() && text.dir.is_empty() && text.segments.is_empty());
    assert!(text.workspace.is_empty());
    assert_eq!(text.position, "120:4");
    assert!(text.name.ends_with('\u{2026}'), "{}", text.name);
    assert!(text.name.starts_with("a-r"), "{}", text.name);
    assert_eq!(text.mode, "Rust", "the mode stays");
}

/// Pressed for room, the directory is shortened as doom-modeline's truncate-upto-project
/// does before it goes, and a segment (the branch) is shortened before it goes.
// spec: engine/faces-themes#R57
#[test]
fn the_directory_and_the_branch_are_shortened_before_they_go() {
    use super::super::fit::{fit_mode_line, shorten_path, shorten_segment};
    assert_eq!(shorten_path("engine/src/view"), "e/s/view");
    assert_eq!(shorten_path("~/edom/core"), "~/e/core");
    assert_eq!(shorten_path("~/.config/edom"), "~/.c/edom");
    assert_eq!(shorten_path("view"), "view");
    assert_eq!(shorten_segment("main"), "main");
    assert_eq!(shorten_segment("feature/mode-line"), "f/mode-line");
    assert_eq!(
        shorten_segment("feature/mode-line-shortening"),
        "f/mode-line\u{2026}"
    );
    let branch = |text: &str| Segment {
        name: "vc",
        index: 0,
        left: true,
        priority: 20,
        text: text.to_owned(),
        color: None,
        background: None,
        italic: false,
        bold: false,
        icon: None,
    };
    let text = ModeLineText {
        state: Some(StateBlock::Normal),
        name: "fit.rs".to_owned(),
        dir: "engine/src/view".to_owned(),
        segments: vec![branch("feature/mode-line-shortening")],
        mode: "Rust".to_owned(),
        ..ModeLineText::default()
    };
    let fitted = |columns| {
        let mut text = text.clone();
        fit_mode_line(&mut text, columns, Vec::new());
        (
            text.dir.clone(),
            text.segments.first().map(|s| s.text.clone()),
        )
    };
    let full = fitted(200);
    assert_eq!(full.0, "engine/src/view");
    let widths: Vec<_> = (20..80).rev().map(fitted).collect();
    // Narrower and narrower: the directory shortened, then gone; the branch shortened,
    // then gone; never the other way round.
    let short_dir = widths
        .iter()
        .position(|(dir, _)| dir == "e/s/view")
        .expect("{widths:?}");
    let no_dir = widths
        .iter()
        .position(|(dir, _)| dir.is_empty())
        .expect("{widths:?}");
    let short_branch = widths
        .iter()
        .position(|(_, b)| b.as_deref() == Some("f/mode-line\u{2026}"))
        .expect("{widths:?}");
    let no_branch = widths
        .iter()
        .position(|(_, b)| b.is_none())
        .expect("{widths:?}");
    assert!(short_dir < no_dir && no_dir <= short_branch && short_branch < no_branch);
}

/// A terminal waits for the owner after a bell while claude (or opencode) is in its
/// foreground, or after a desktop notification from anything; a key typed in it ends that.
/// The buffer switcher and the row of workspaces say so too.
#[test]
fn a_terminal_waits_for_the_owner_after_a_bell_or_a_notification_until_a_key() {
    let mut editor = edom_example_config::editor();
    editor.set_evil(true);
    let processes = Arc::new(MemProcesses::new());
    // Each letter is answered with BEL and the letter in capitals; `n` with OSC 9.
    processes.pty_program("sh", |_| {
        FakeTerminal::new("$ ", |input: &[u8]| FakeReply {
            output: match input.first() {
                Some(b'n') => b"\x1b]9;Claude is waiting for your input\x07N".to_vec(),
                Some(c) if c.is_ascii_lowercase() => vec![0x07, c.to_ascii_uppercase()],
                _ => Vec::new(),
            },
            exit: None,
        })
    });
    editor.set_process_runner(processes.clone());
    editor.set_terminal_shell("sh");
    editor.run_command("terminal", None);
    let term = editor.current_buffer();
    let answered = |editor: &mut Editor, letter: &str| {
        let shown = letter.to_uppercase();
        wait(editor, "the answer", |editor| {
            editor.buffer(term).unwrap().text().contains(&shown)
        });
    };

    // A bell from the shell (a completion that found nothing) is not for the owner.
    editor.terminal_send(term, b"b").unwrap();
    answered(&mut editor, "b");
    assert_eq!(editor.terminal_waiting(term), None);
    assert!(!mode_line_text(&editor).waiting);

    // With claude, an escape program, in the foreground it is.
    editor.set_terminal_escape_programs(["claude"]);
    processes.set_tty_foreground(0, Some("claude"));
    editor.terminal_send(term, b"c").unwrap();
    answered(&mut editor, "c");
    assert!(editor.terminal_waiting(term).is_some());
    let text = mode_line_text(&editor);
    assert!(text.waiting);
    let row = workspace_row(&editor);
    assert!(row[0].waiting && row[0].current);
    // The buffer switcher's annotation says so too: edom-marginalia's, checked in a
    // distribution (decision 0182).
    editor.run_command("scratch-buffer", None);
    // The mode line shows it while the terminal is in a window that is not selected.
    keys(&mut editor, "C-w v");
    editor.switch_to_buffer(term).unwrap();
    let [left, right] = [editor.windows()[0], editor.windows()[1]];
    editor.select_window(left).unwrap();
    assert_ne!(editor.current_buffer(), term);
    let mut view = View::new(1.0);
    build(&mut view, &editor, 800, 300);
    let waiting = view
        .mode_line_parts(right)
        .into_iter()
        .any(|(part, _)| part == crate::ModeLinePart::Waiting);
    assert!(waiting, "{:?}", view.mode_line_parts(right));

    // A key typed in it: the owner is there.
    editor.select_window(right).unwrap();
    assert_eq!(editor.current_buffer(), term);
    assert!(
        editor.terminal_waiting(term).is_some(),
        "selecting is not typing"
    );
    processes.set_tty_foreground(0, None);
    keys(&mut editor, "k");
    assert_eq!(editor.terminal_waiting(term), None);
    assert!(!mode_line_text(&editor).waiting);

    // A desktop notification (OSC 9) counts from any program.
    editor.terminal_send(term, b"n").unwrap();
    answered(&mut editor, "n");
    assert!(editor.terminal_waiting(term).is_some());
    // Input sent to the program ends it as well.
    editor.terminal_send(term, b"\r").unwrap();
    assert_eq!(editor.terminal_waiting(term), None);
}

/// caffeinate's `awake 1:30` is on every window's mode line before the mode while it
/// runs, asks for a frame once a minute and no more often, and goes when it is stopped.
#[test]
fn caffeinate_shows_the_time_left_in_every_window_once_a_minute() {
    let mut editor = evil_editor_with("abc");
    let processes = Arc::new(MemProcesses::new());
    processes.program(edom_core::CAFFEINATE_PROGRAM, |_| {
        edom_core::FakeRun::default().held()
    });
    editor.set_process_runner(processes.clone());
    editor.run_command("split-window-right", None);
    editor.run_command_with_args(
        "caffeinate",
        None,
        vec![edom_core::Value::Str("1h30m".to_owned())],
    );
    let until = editor.caffeinated().unwrap().until.unwrap();
    let mut view = View::new(1.0);
    // Ten seconds in: 1:30 is shown until 89 minutes are left.
    let now = until - Duration::from_secs(5390);
    view.set_clock(now);
    build(&mut view, &editor, 2400, 200);
    assert_eq!(
        view.mode_line_due(),
        Some(until - Duration::from_secs(89 * 60)),
        "the next minute, not the next second"
    );
    let windows = editor.windows();
    assert_eq!(windows.len(), 2);
    for window in &windows {
        let view_of = editor.window_view(*window).unwrap();
        let text = window_mode_line_text_in(&editor, &view_of, 0);
        let (label, _) = crate::modeline::awake_text(text.awake.as_ref().unwrap(), now);
        assert_eq!(label, "awake 1:30");
        let parts = view.mode_line_parts(*window);
        let awake = parts
            .iter()
            .find(|(part, _)| *part == crate::ModeLinePart::Awake)
            .map(|(_, rect)| *rect)
            .expect("the part is drawn");
        assert!(awake.x < mode_text(&parts).x, "before the mode");
    }
    // A minute later it says 1:29.
    let later = until - Duration::from_secs(89 * 60);
    let (label, next) = crate::modeline::awake_text(&editor.caffeinated().unwrap(), later);
    assert_eq!(label, "awake 1:29");
    assert_eq!(next, Some(until - Duration::from_secs(88 * 60)));

    editor.run_command("caffeinate-stop", None);
    assert!(mode_line_text(&editor).awake.is_none());
    view.set_clock(later);
    build(&mut view, &editor, 2400, 200);
    assert_eq!(view.mode_line_due(), None);
    assert!(view
        .mode_line_parts(editor.selected_window())
        .iter()
        .all(|(part, _)| *part != crate::ModeLinePart::Awake));
}

/// Until stopped it says `awake` and asks for no frames; when caffeinate ends by itself
/// the part goes.
#[test]
fn caffeinate_until_stopped_says_awake_and_asks_for_no_frames() {
    let mut editor = evil_editor_with("abc");
    let processes = Arc::new(MemProcesses::new());
    processes.program(edom_core::CAFFEINATE_PROGRAM, |_| {
        edom_core::FakeRun::default().held()
    });
    editor.set_process_runner(processes.clone());
    editor.run_command_with_args(
        "caffeinate",
        None,
        vec![edom_core::Value::Str("until stopped".to_owned())],
    );
    let text = mode_line_text(&editor);
    assert!(
        text.right_text()
            .ends_with(&format!("awake  {}", text.mode)),
        "{:?}",
        text.right_text()
    );
    let mut view = View::new(1.0);
    view.set_clock(Instant::now());
    build(&mut view, &editor, 400, 200);
    assert_eq!(view.mode_line_due(), None);
    processes.release();
    wait(&mut editor, "the end", |editor| {
        editor.caffeinated().is_none()
    });
    assert_eq!(editor.message(), Some("The Mac may sleep again"));
    assert!(mode_line_text(&editor).awake.is_none());
}
