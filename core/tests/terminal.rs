//! Terminal buffers (docs/design/decisions/terminal.md, TERM-0007 stages 2 and 4 to 7): a shell on
//! a pseudo-terminal, its screen and scrollback mirrored into a buffer outside the undo log,
//! keys passed to it, the owner's bindings. Most tests run a scripted program through
//! `MemProcesses`; the ones named `real_` run `/bin/sh` on a real pty.

use edom_example_config as example_config;

use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_core::{
    BufferId, Editor, EvilState, FakeReply, FakeTerminal, KeyChord, KeySeq, MemProcesses, NamedKey,
    ProcessCommand, TerminalMouseTracking as MouseTracking, Value, TERMINAL_ERROR,
    TERMINAL_INSERT_LAYER, TERMINAL_PASS_KEY,
};

/// An editor with evil on, whose waker sends on the returned channel.
fn editor() -> (Editor, Receiver<()>) {
    let mut ed = example_config::editor();
    ed.set_evil(true);
    let (wake, woken) = channel();
    ed.set_background_waker(Arc::new(move || {
        let _ = wake.send(());
    }));
    (ed, woken)
}

/// An editor whose terminals run the scripted shell of `MemProcesses`.
fn fake_editor() -> (Editor, Receiver<()>, Arc<MemProcesses>) {
    let (mut ed, woken) = editor();
    let processes = Arc::new(MemProcesses::new());
    processes.pty_program("fake-sh", |_| FakeTerminal::shell("$ "));
    ed.set_process_runner(processes.clone());
    ed.set_terminal_shell("fake-sh");
    (ed, woken, processes)
}

/// Poll until `done` holds; false after `limit`.
fn until(
    ed: &mut Editor,
    woken: &Receiver<()>,
    limit: Duration,
    done: impl Fn(&Editor) -> bool,
) -> bool {
    let started = Instant::now();
    loop {
        ed.poll_background();
        if done(ed) {
            return true;
        }
        if started.elapsed() > limit {
            return false;
        }
        let _ = woken.recv_timeout(Duration::from_millis(20));
    }
}

fn text_of(ed: &Editor, buffer: BufferId) -> String {
    ed.buffer(buffer).unwrap().text()
}

fn lines_of(ed: &Editor, buffer: BufferId) -> Vec<String> {
    text_of(ed, buffer).lines().map(str::to_owned).collect()
}

fn has_line(ed: &Editor, buffer: BufferId, line: &str) -> bool {
    lines_of(ed, buffer).iter().any(|l| l == line)
}

fn type_keys(ed: &mut Editor, text: &str) {
    for c in text.chars() {
        ed.handle_key(KeyChord::char(c));
    }
}

fn key(ed: &mut Editor, keys: &str) {
    for chord in keys.parse::<KeySeq>().unwrap().chords() {
        ed.handle_key(*chord);
    }
}

const WAIT: Duration = Duration::from_secs(10);

/// Whether what the first terminal program received comes to be `bytes`: the writer
/// thread writes it a moment after the key.
fn input_is(processes: &MemProcesses, bytes: &[u8]) -> bool {
    let started = Instant::now();
    while processes.tty_input(0) != bytes {
        if started.elapsed() > WAIT {
            eprintln!("received {:?}", processes.tty_input(0));
            return false;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    true
}

/// Stage 2's acceptance test: `/bin/sh` on a real pty, `echo hi` and return typed as keys;
/// the buffer has the prompt, the command and its output, and undo in another buffer is
/// not disturbed by the mirror. The shell reads no startup files and its prompt is `$ `:
/// as a login shell it takes the machine's prompt (macOS's own `/etc/bashrc` sets
/// `\h:\W \u\$ `), and one that wraps the command line, or adds to it, leaves no line
/// ending in `echo hi` (as on CI's runner).
// spec: platform/terminals#R31, platform/terminals#R32
#[test]
fn real_shell_output_is_mirrored_outside_the_undo_log() {
    let (mut ed, woken) = editor();
    let shell = script("plain-sh", "ENV=/dev/null PS1='$ ' exec /bin/sh -i");
    ed.set_terminal_shell(shell.to_str().unwrap());
    let notes = ed.current_buffer();
    key(&mut ed, "i");
    type_keys(&mut ed, "ab");
    key(&mut ed, "ESC");
    assert_eq!(ed.text(), "ab");
    let log_before = ed.log().len();

    ed.run_command("terminal", None);
    let term = ed.current_buffer();
    assert!(ed.is_terminal(term), "{:?}", ed.message());
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    assert!(until(&mut ed, &woken, WAIT, |ed| text_of(ed, term)
        .trim()
        .ends_with('$')
        || text_of(ed, term).trim().ends_with('#')));
    type_keys(&mut ed, "echo hi");
    ed.handle_key(KeyChord::named(NamedKey::Return));
    assert!(
        until(&mut ed, &woken, WAIT, |ed| has_line(ed, term, "hi")),
        "{:?}",
        lines_of(&ed, term)
    );
    let lines = lines_of(&ed, term);
    let command = lines
        .iter()
        .position(|l| l.ends_with("echo hi"))
        .expect("the command line");
    assert_eq!(lines[command + 1], "hi");
    // The prompt is the start of the command line.
    assert!(lines[command].len() > "echo hi".len());

    // Nothing of the mirror is in the log, and undo elsewhere undoes what was typed there.
    assert_eq!(ed.log().len(), log_before);
    ed.switch_to_buffer(notes).unwrap();
    key(&mut ed, "u");
    assert_eq!(ed.text(), "");
    assert!(has_line(&ed, term, "hi"));
    // The terminal buffer refuses edits.
    ed.switch_to_buffer(term).unwrap();
    key(&mut ed, "ESC");
    key(&mut ed, "g g d d");
    assert!(has_line(&ed, term, "hi"));

    ed.run_command("terminal-kill", None);
    assert!(!ed.is_terminal(term));
    assert!(ed.buffer(term).is_none());
}

// spec: platform/terminals#R12, platform/terminals#R13, platform/terminals#R14
#[test]
fn a_terminal_starts_through_the_choke_point_with_its_environment() {
    let (mut ed, woken, processes) = fake_editor();
    let dir = std::env::temp_dir();
    let term = ed.open_terminal(Some(dir.clone()), None).unwrap();
    assert_eq!(ed.buffer_name(term), Some("*terminal*"));
    let spawned: Vec<ProcessCommand> = processes.spawned();
    assert_eq!(spawned.len(), 1);
    let command = &spawned[0];
    assert_eq!(command.program, "fake-sh");
    assert_eq!(command.dir.as_deref(), Some(dir.as_path()));
    assert!(command
        .env
        .contains(&("TERM".to_owned(), "xterm-256color".to_owned())));
    assert!(command.pty.is_some());
    assert!(until(&mut ed, &woken, WAIT, |ed| text_of(ed, term)
        .starts_with("$ ")));
    assert_eq!(ed.default_directory(term), dir);

    // A refused start makes no buffer.
    processes.deny(true);
    let buffers = ed.buffers().len();
    let error = ed.open_terminal(None, None).unwrap_err();
    assert_eq!(error.kind, TERMINAL_ERROR);
    assert_eq!(ed.buffers().len(), buffers);
}

// spec: platform/terminals#R20
#[test]
fn keys_typed_in_insert_state_reach_the_program_and_its_echo_the_buffer() {
    let (mut ed, woken, processes) = fake_editor();
    ed.run_command("terminal", None);
    let term = ed.current_buffer();
    assert!(until(&mut ed, &woken, WAIT, |ed| text_of(ed, term)
        .starts_with("$ ")));
    type_keys(&mut ed, "echo one two");
    ed.handle_key(KeyChord::named(NamedKey::Return));
    assert!(until(&mut ed, &woken, WAIT, |ed| has_line(
        ed, term, "one two"
    )));
    assert!(input_is(&processes, b"echo one two\r"));
    assert_eq!(
        lines_of(&ed, term)[..3],
        ["$ echo one two", "one two", "$ "]
    );
    // Point follows the program's cursor while the program has the keyboard.
    let point = ed.point();
    let leaf = ed.buffer(term).unwrap();
    assert_eq!(leaf.line_of(point), 2);
    assert_eq!(point - leaf.line_start(2), 2);
}

/// TERM-0023: a program that exits by itself takes its buffer with it (ghostel's
/// `ghostel-kill-buffer-on-exit`); the window shows the buffer it showed before.
// spec: platform/terminals#R46, platform/terminals#R49
#[test]
fn an_exited_program_takes_its_buffer_with_it() {
    let (mut ed, woken, processes) = fake_editor();
    assert!(ed.terminal_kill_on_exit());
    let before = ed.current_buffer();
    ed.run_command("terminal", None);
    let term = ed.current_buffer();
    assert_ne!(term, before);
    assert!(until(&mut ed, &woken, WAIT, |ed| text_of(ed, term)
        .starts_with("$ ")));
    type_keys(&mut ed, "exit 3");
    ed.handle_key(KeyChord::named(NamedKey::Return));
    assert!(until(&mut ed, &woken, WAIT, |ed| ed.buffer(term).is_none()));
    assert!(!ed.is_terminal(term));
    assert_eq!(ed.current_buffer(), before);
    assert_eq!(processes.running(), 0);
}

/// With `set_terminal_kill_on_exit(false)`, the buffer stays and says so (TERM-0013).
// spec: platform/processes#R46, platform/terminals#R46, platform/terminals#R49
#[test]
fn an_exited_program_says_so_and_the_buffer_stays_until_killed() {
    let (mut ed, woken, processes) = fake_editor();
    ed.set_terminal_kill_on_exit(false);
    ed.run_command("terminal", None);
    let term = ed.current_buffer();
    assert!(until(&mut ed, &woken, WAIT, |ed| text_of(ed, term)
        .starts_with("$ ")));
    type_keys(&mut ed, "exit 3");
    ed.handle_key(KeyChord::named(NamedKey::Return));
    assert!(until(&mut ed, &woken, WAIT, |ed| ed
        .terminal_exit(term)
        .is_some()));
    assert_eq!(ed.terminal_exit(term), Some(Some(3)));
    assert!(text_of(&ed, term).ends_with("Process exited with code 3"));
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert_eq!(processes.running(), 0);
    // Keys now act on the buffer.
    key(&mut ed, "g g");
    assert_eq!(ed.point(), 0);
    ed.run_command("terminal-kill", None);
    assert!(ed.buffer(term).is_none());
}

// spec: platform/terminals#R48
#[test]
fn killing_a_terminal_buffer_kills_its_program() {
    let (mut ed, woken, processes) = fake_editor();
    ed.run_command("terminal", None);
    let term = ed.current_buffer();
    assert!(until(&mut ed, &woken, WAIT, |ed| text_of(ed, term)
        .starts_with("$ ")));
    assert_eq!(processes.running(), 1);
    ed.remove_buffer(term).unwrap();
    assert_eq!((processes.kills(), processes.running()), (1, 0));
}

// spec: input/keymaps#R30, platform/terminals#R20
#[test]
fn describe_key_in_insert_state_names_the_pass_through_command() {
    let (mut ed, woken, _processes) = fake_editor();
    ed.run_command("terminal", None);
    let term = ed.current_buffer();
    assert!(until(&mut ed, &woken, WAIT, |ed| text_of(ed, term)
        .starts_with("$ ")));
    for keys in ["a", "C-a", "<up>", "RET", "C-d", "DEL", "TAB"] {
        let description = ed.describe_key(&keys.parse::<KeySeq>().unwrap()).unwrap();
        assert_eq!(description.command, TERMINAL_PASS_KEY, "{keys}");
        assert_eq!(description.layer, TERMINAL_INSERT_LAYER);
        assert_eq!(
            description.spec.unwrap().effect,
            edom_core::Effect::External
        );
    }
    for (keys, command) in [
        ("ESC", "terminal-escape"),
        ("C-c C-n", "terminal-normal-state"),
        ("M-x", "execute-extended-command"),
        ("s-h", "workspace-left"),
        ("s-l", "workspace-right"),
        ("s-j", "next-buffer"),
        ("s-k", "previous-buffer"),
        ("C-c C-c", "terminal-send-ctrl-c"),
    ] {
        let description = ed.describe_key(&keys.parse::<KeySeq>().unwrap()).unwrap();
        assert_eq!(description.command, command, "{keys}");
    }
}

#[test]
fn fake_programs_can_answer_with_anything() {
    let processes = MemProcesses::new();
    processes.pty_program("bytes", |_| {
        FakeTerminal::new(b"ready".to_vec(), |input| FakeReply {
            output: input.to_vec(),
            exit: None,
        })
    });
    assert!(edom_core::ProcessRunner::spawn_pty(&processes, &ProcessCommand::new("bytes")).is_ok());
    assert_eq!(processes.tty_count(), 1);
}

/// In the spirit of `a_slow_server_does_not_hold_up_the_editor` (tests/http.rs): a program
/// that floods its terminal does not hold up keys typed elsewhere.
#[test]
fn real_flooding_program_does_not_hold_up_the_editor() {
    let (mut ed, woken) = editor();
    let notes = ed.current_buffer();
    // `yes -l`: the terminal's program floods it from the start.
    ed.set_terminal_shell("/usr/bin/yes");
    let term = ed.open_terminal(None, None).unwrap();
    assert!(until(&mut ed, &woken, WAIT, |ed| has_line(ed, term, "-l")));
    ed.switch_to_buffer(notes).unwrap();
    key(&mut ed, "i");
    let mut slowest = Duration::ZERO;
    let mut times: Vec<Duration> = Vec::new();
    let mut typed = 0;
    // A bounded number of keys, not a span of time, so that a slow machine types as many.
    for _ in 0..400 {
        let one = Instant::now();
        ed.handle_key(KeyChord::char('k'));
        ed.poll_background();
        let took = one.elapsed();
        slowest = slowest.max(took);
        times.push(took);
        typed += 1;
        // A key every few milliseconds, faster than anyone types.
        std::thread::sleep(Duration::from_millis(2));
    }
    times.sort();
    let p99 = times[times.len() * 99 / 100];
    let stats = ed.terminal_stats(term).unwrap();
    let session = ed.terminal_session_stats(term).unwrap();
    eprintln!(
        "editor under a flood: {typed} keys, key+poll p50 {:?} p99 {p99:?} max {slowest:?}; \
         mirror: {} updates, {} rows, {} history lines, {} resets, apply max {:?} mean {:?}; \
         session: {} bytes, {} looks",
        times[times.len() / 2],
        stats.updates,
        stats.rows_mirrored,
        stats.history_lines,
        stats.history_resets,
        stats.max_apply,
        stats.total_apply / (stats.updates.max(1) as u32),
        session.bytes,
        session.publishes,
    );
    // Every key was handled, while the flood went on being mirrored; how fast is a timing
    // check (EDOM_TIMING=1) and the number in the line above.
    edom_test_support::timing_assert!(
        slowest < Duration::from_millis(50),
        "slowest key {slowest:?}"
    );
    assert_eq!(ed.text().len(), typed);
    assert!(stats.updates > 10, "{stats:?}");
    assert!(session.bytes > 100_000, "{session:?}");
    let lines = ed.buffer(term).unwrap().len_lines();
    assert!(lines <= ed.terminal_scrollback() + 100, "{lines} lines");
    ed.remove_buffer(term).unwrap();
}

/// What a key costs the mirror grows with the rows it changes, not with the scrollback.
// spec: platform/terminals#R31, platform/terminals#R32
#[test]
fn mirroring_a_key_costs_the_rows_it_changes() {
    let (mut ed, woken, _processes) = fake_editor();
    ed.run_command("terminal", None);
    let term = ed.current_buffer();
    assert!(until(&mut ed, &woken, WAIT, |ed| text_of(ed, term)
        .starts_with('$')));
    type_keys(&mut ed, "seq 3000");
    ed.handle_key(KeyChord::named(NamedKey::Return));
    assert!(until(&mut ed, &woken, WAIT, |ed| has_line(
        ed, term, "3000"
    ) && ed
        .buffer(term)
        .unwrap()
        .len_lines()
        > 3000));
    // Let a resync of the burst land.
    std::thread::sleep(Duration::from_millis(200));
    ed.poll_background();
    let before = ed.terminal_stats(term).unwrap();
    let keys = 40;
    for _ in 0..keys {
        ed.handle_key(KeyChord::char('x'));
        let seen = ed.terminal_generation(term).unwrap();
        assert!(until(&mut ed, &woken, WAIT, |ed| ed
            .terminal_generation(term)
            .unwrap()
            > seen));
    }
    let after = ed.terminal_stats(term).unwrap();
    let rows = after.rows_mirrored - before.rows_mirrored;
    let updates = after.updates - before.updates;
    let time = after.total_apply - before.total_apply;
    eprintln!(
        "typing: {keys} keys, {updates} updates, {rows} rows mirrored, {:?} per update, \
         {:?} per row, scrollback {} lines",
        time / (updates.max(1) as u32),
        time / (rows.max(1) as u32),
        ed.buffer(term).unwrap().len_lines()
    );
    assert!(rows <= 2 * updates, "{rows} rows for {updates} updates");
    assert_eq!(after.history_resets, before.history_resets);
    assert!(lines_of(&ed, term)
        .last()
        .unwrap()
        .ends_with(&"x".repeat(keys)));
}

// ----- stage 4: keys and resize ----------------------------------------------------------

/// An executable script in a directory of its own, to run as a terminal's "shell".
fn script(name: &str, body: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("edom-term-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    let status = std::process::Command::new("/bin/chmod")
        .arg("+x")
        .arg(&path)
        .status()
        .unwrap();
    assert!(status.success());
    path
}

/// A program that prints every byte it receives in hexadecimal, after `setup`.
fn byte_printer(name: &str, setup: &str) -> std::path::PathBuf {
    script(
        name,
        &format!(
            "stty raw -echo\nprintf '{setup}'\nprintf 'ready '\n\
             while :; do printf '%s ' $(dd bs=1 count=1 2>/dev/null | od -An -tx1); done"
        ),
    )
}

/// The words on the screen of terminal `buffer`, rows joined as they wrap.
fn screen_words(ed: &Editor, buffer: BufferId) -> Vec<String> {
    let grid = ed.terminal_grid(buffer).unwrap();
    let text: String = grid.rows.iter().map(|row| row.text.as_str()).collect();
    text.split_whitespace().map(str::to_owned).collect()
}

/// Type `table`'s keys into a byte printer and compare what it received.
fn keys_reach_the_program(setup: &str, name: &str, table: &[(&str, &str)]) {
    let (mut ed, woken) = editor();
    ed.set_terminal_shell(byte_printer(name, setup).to_str().unwrap());
    ed.run_command("terminal", None);
    let term = ed.current_buffer();
    assert!(
        until(&mut ed, &woken, WAIT, |ed| screen_words(ed, term)
            .first()
            .is_some_and(|w| w == "ready")),
        "{:?}",
        screen_words(&ed, term)
    );
    assert!(ed.terminal_modes(term).unwrap().alternate_screen);
    let mut expected: Vec<String> = vec!["ready".to_owned()];
    for (keys, bytes) in table {
        key(&mut ed, keys);
        expected.extend(bytes.split_whitespace().map(str::to_owned));
        let want = expected.clone();
        assert!(
            until(&mut ed, &woken, WAIT, |ed| screen_words(ed, term).len()
                >= want.len()),
            "after {keys}: {:?}",
            screen_words(&ed, term)
        );
        assert_eq!(screen_words(&ed, term), expected, "after {keys}");
    }
}

/// Stage 4's acceptance test, part one: the legacy encoding.
// spec: platform/terminals#R21
#[test]
fn real_keys_reach_the_program_in_legacy_encoding() {
    keys_reach_the_program(
        "\\033[?1049h",
        "legacy",
        &[
            ("a", "61"),
            ("A", "41"),
            ("C-a", "01"),
            ("M-b", "1b 62"),
            ("RET", "0d"),
            ("TAB", "09"),
            ("DEL", "7f"),
            ("<up>", "1b 5b 41"),
            ("<f1>", "1b 4f 50"),
            // ESC goes to a program on the alternate screen.
            ("ESC", "1b"),
            ("C-c C-c", "03"),
        ],
    );
}

/// Stage 4's acceptance test, part two: the Kitty keyboard protocol, after the program
/// pushed the flag that disambiguates escape codes (`CSI > 1 u`).
// spec: platform/terminals#R21
#[test]
fn real_keys_reach_the_program_in_the_kitty_protocol() {
    keys_reach_the_program(
        "\\033[?1049h\\033[>1u",
        "kitty",
        &[
            ("a", "61"),
            ("A", "41"),
            ("C-a", "1b 5b 39 37 3b 35 75"),
            ("M-b", "1b 5b 39 38 3b 33 75"),
            ("RET", "0d"),
            ("TAB", "09"),
            ("DEL", "7f"),
            ("<up>", "1b 5b 41"),
            ("ESC", "1b 5b 32 37 75"),
            ("C-c C-c", "1b 5b 39 39 3b 35 75"),
        ],
    );
}

/// Bracketed paste (mode 2004) and focus reports (mode 1004), as the program asked.
// spec: platform/terminals#R27, platform/terminals#R28
#[test]
fn real_pastes_are_bracketed_and_focus_is_reported() {
    let (mut ed, woken) = editor();
    let shell = byte_printer("paste", "\\033[?1049h\\033[?2004h\\033[?1004h");
    ed.set_terminal_shell(shell.to_str().unwrap());
    ed.run_command("terminal", None);
    let term = ed.current_buffer();
    assert!(until(&mut ed, &woken, WAIT, |ed| ed
        .terminal_modes(term)
        .is_some_and(|m| m.bracketed_paste && m.focus_events)));
    ed.clipboard_arrived("hi".to_owned());
    key(&mut ed, "s-v");
    let paste = "ready 1b 5b 32 30 30 7e 68 69 1b 5b 32 30 31 7e";
    assert!(until(&mut ed, &woken, WAIT, |ed| screen_words(ed, term)
        .join(" ")
        == paste));
    // Another buffer takes the focus, then the terminal again.
    key(&mut ed, "s-k");
    assert_ne!(ed.current_buffer(), term);
    let out = format!("{paste} 1b 5b 4f");
    assert!(
        until(&mut ed, &woken, WAIT, |ed| screen_words(ed, term).join(" ")
            == out),
        "{:?}",
        screen_words(&ed, term)
    );
    key(&mut ed, "s-j");
    assert_eq!(ed.current_buffer(), term);
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    let back = format!("{out} 1b 5b 49");
    assert!(until(&mut ed, &woken, WAIT, |ed| screen_words(ed, term)
        .join(" ")
        == back));
}

/// Stage 4's acceptance test, part three: the windows' size is the program's.
// spec: platform/terminals#R33
#[test]
fn real_splitting_the_window_changes_stty_size() {
    let (mut ed, woken) = editor();
    ed.set_terminal_shell("/bin/sh");
    ed.run_command("terminal", None);
    let term = ed.current_buffer();
    assert_eq!(ed.terminal_size(term), Some((80, 24)));
    assert!(until(&mut ed, &woken, WAIT, |ed| !text_of(ed, term)
        .trim()
        .is_empty()));
    type_keys(&mut ed, "stty size");
    ed.handle_key(KeyChord::named(NamedKey::Return));
    assert!(
        until(&mut ed, &woken, WAIT, |ed| has_line(ed, term, "24 80")),
        "{:?}",
        lines_of(&ed, term)
    );
    // Both windows show the terminal: it takes the size of the smaller.
    ed.run_command("split-window-below", None);
    assert_eq!(ed.terminal_size(term), Some((80, 12)));
    type_keys(&mut ed, "stty size");
    ed.handle_key(KeyChord::named(NamedKey::Return));
    assert!(
        until(&mut ed, &woken, WAIT, |ed| has_line(ed, term, "12 80")),
        "{:?}",
        lines_of(&ed, term)
    );
    // A front end that measured the window with its font says the size itself.
    ed.set_terminal_size(term, 100, 30);
    assert_eq!(ed.terminal_size(term), Some((100, 30)));
    type_keys(&mut ed, "stty size");
    ed.handle_key(KeyChord::named(NamedKey::Return));
    assert!(until(&mut ed, &woken, WAIT, |ed| has_line(
        ed, term, "30 100"
    )));
    assert_eq!(ed.terminal_grid(term).unwrap().cols, 100);
}

/// The ESC rule: in insert state ESC returns to normal state unless a program is on the
/// alternate screen; `C-c C-n` always does; `C-c C-r` sends ESC to the program always.
// spec: platform/terminals#R22
#[test]
fn escape_leaves_insert_state_unless_a_full_screen_program_runs() {
    let (mut ed, woken, processes) = fake_editor();
    ed.run_command("terminal", None);
    let term = ed.current_buffer();
    assert!(until(&mut ed, &woken, WAIT, |ed| text_of(ed, term)
        .starts_with('$')));
    key(&mut ed, "ESC");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert!(processes.tty_input(0).is_empty());
    key(&mut ed, "i");
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    // A full-screen program: ESC is its.
    processes.tty_print(0, b"\x1b[?1049h");
    assert!(until(&mut ed, &woken, WAIT, |ed| ed
        .terminal_modes(term)
        .unwrap()
        .alternate_screen));
    key(&mut ed, "ESC");
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    // `i` moved the shell's cursor to point, one to the left of it (normal state's point
    // stays on the last character, as in vim); then the ESC.
    assert!(input_is(&processes, b"\x1b[D\x1b"));
    key(&mut ed, "C-c C-n");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    // Back on the primary screen, with ESC sent always.
    processes.tty_print(0, b"\x1b[?1049l");
    assert!(until(&mut ed, &woken, WAIT, |ed| !ed
        .terminal_modes(term)
        .unwrap()
        .alternate_screen));
    key(&mut ed, "i C-c C-r ESC");
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    assert!(input_is(&processes, b"\x1b[D\x1b\x1b[D\x1b"));
}

/// TERM-0022: ESC leaves insert state for Claude Code, once the setting
/// terminal-escape-programs names it (TERM-0053), even on the alternate screen, by the
/// name of the program in the pty's foreground; ESC in normal state then reaches it (so
/// `ESC ESC` from insert state is its interrupt), and `C-c e` sends one from insert state.
/// At a shell prompt ESC in normal state sends nothing.
// spec: platform/terminals#R22, platform/terminals#R23
#[test]
fn escape_leaves_insert_state_for_claude_code_and_reaches_it_from_normal_state() {
    let (mut ed, woken, processes) = fake_editor();
    ed.run_command("terminal", None);
    let term = ed.current_buffer();
    assert!(until(&mut ed, &woken, WAIT, |ed| text_of(ed, term)
        .starts_with('$')));
    // The shell: ESC leaves; ESC in normal state sends nothing (zsh would read Meta).
    key(&mut ed, "ESC");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    key(&mut ed, "ESC");
    std::thread::sleep(Duration::from_millis(50));
    assert!(processes.tty_input(0).is_empty());

    // Claude Code (nixpkgs runs it as `.claude-unwrapped`) on the alternate screen.
    processes.set_tty_foreground(0, Some(".claude-unwrapped"));
    assert_eq!(ed.terminal_foreground(term), vec![".claude-unwrapped"]);
    // No program is an escape program unless the user names it (TERM-0053).
    assert!(ed.terminal_escape_programs().is_empty());
    assert!(!ed.terminal_escape_program_runs(term));
    ed.set_setting(
        "terminal-escape-programs",
        Value::List(vec![
            Value::Str("claude".into()),
            Value::Str("codex".into()),
        ]),
    )
    .unwrap();
    assert!(ed.terminal_escape_program_runs(term));
    processes.tty_print(0, b"\x1b[?1049h");
    assert!(until(&mut ed, &woken, WAIT, |ed| ed
        .terminal_modes(term)
        .unwrap()
        .alternate_screen));
    key(&mut ed, "i");
    let typed = processes.tty_input(0).len();
    key(&mut ed, "ESC");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(
        processes.tty_input(0).len(),
        typed,
        "insert's ESC is edom's"
    );
    let (command, _) = describes(&ed, "ESC");
    assert_eq!(command, "terminal-normal-escape");
    key(&mut ed, "ESC");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    let mut want = processes.tty_input(0)[..typed].to_vec();
    want.push(0x1b);
    assert!(input_is(&processes, &want));
    // A count before ESC is cancelled, as evil's ESC does, and nothing is sent.
    key(&mut ed, "3 ESC");
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(processes.tty_input(0), want);
    // From insert state, C-c e sends one.
    key(&mut ed, "i");
    let mut want = processes.tty_input(0);
    key(&mut ed, "C-c e");
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    want.push(0x1b);
    assert!(input_is(&processes, &want));

    // Another full-screen program (vim): ESC is its, as before.
    processes.set_tty_foreground(0, Some("vim"));
    key(&mut ed, "ESC");
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    want.push(0x1b);
    assert!(input_is(&processes, &want));
    // The list can be changed.
    ed.set_terminal_escape_programs(["vim"]);
    key(&mut ed, "ESC");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
}

// ----- stage 5: the scrollback with evil -------------------------------------------------

/// Stage 5's acceptance test: after 200 lines of output, `ESC g g y y` yanks the first
/// line; motions, visual state and `/` work on the scrollback; `i` and a key reach the
/// program again, at its prompt.
// spec: platform/terminals#R34, platform/terminals#R35
#[test]
fn normal_state_works_on_the_scrollback_and_i_returns_to_the_program() {
    let (mut ed, woken, processes) = fake_editor();
    ed.run_command("terminal", None);
    let term = ed.current_buffer();
    assert!(until(&mut ed, &woken, WAIT, |ed| text_of(ed, term)
        .starts_with('$')));
    type_keys(&mut ed, "seq 200");
    ed.handle_key(KeyChord::named(NamedKey::Return));
    assert!(until(&mut ed, &woken, WAIT, |ed| has_line(ed, term, "200")
        && lines_of(ed, term).first().map(String::as_str)
            == Some("$ seq 200")));
    let lines = lines_of(&ed, term);
    assert_eq!(lines[1], "1");
    assert_eq!(lines[200], "200");

    key(&mut ed, "ESC g g y y");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert_eq!(ed.point(), 0);
    assert_eq!(ed.kill_ring().last().unwrap().trim_end(), "$ seq 200");
    // Motions, a count, visual line state.
    key(&mut ed, "4 j V j y");
    assert_eq!(ed.kill_ring().last().unwrap().trim_end(), "4\n5");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    // Search.
    key(&mut ed, "/");
    type_keys(&mut ed, "150");
    key(&mut ed, "RET");
    let leaf = ed.buffer(term).unwrap();
    assert_eq!(leaf.line_of(ed.point()), 150, "{:?}", ed.message());
    // The scrollback cannot be edited.
    key(&mut ed, "d d x");
    assert!(has_line(&ed, term, "150"));
    assert!(processes.tty_input(0) == b"seq 200\r");

    // `i` gives the keyboard back, at the prompt.
    key(&mut ed, "i");
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    let leaf = ed.buffer(term).unwrap();
    assert_eq!(leaf.line_of(ed.point()), 201);
    type_keys(&mut ed, "echo back");
    key(&mut ed, "RET");
    assert!(input_is(&processes, b"seq 200\recho back\r"));
    assert!(until(&mut ed, &woken, WAIT, |ed| has_line(
        ed, term, "back"
    )));

    // `a` too.
    key(&mut ed, "ESC k a");
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    type_keys(&mut ed, "z");
    assert!(input_is(&processes, b"seq 200\recho back\rz"));
}

/// Each buffer has its own evil state (EV-0011): a terminal left in normal state is in
/// normal state when it is current again, and one left in insert state in insert state.
#[test]
fn a_terminal_keeps_its_own_state_across_buffers() {
    let (mut ed, woken, _processes) = fake_editor();
    let notes = ed.current_buffer();
    ed.run_command("terminal", None);
    let term = ed.current_buffer();
    assert!(until(&mut ed, &woken, WAIT, |ed| text_of(ed, term)
        .starts_with('$')));
    // Left in insert state.
    ed.switch_to_buffer(notes).unwrap();
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    key(&mut ed, "i");
    type_keys(&mut ed, "notes");
    key(&mut ed, "ESC");
    ed.switch_to_buffer(term).unwrap();
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    // Left in normal state.
    key(&mut ed, "ESC");
    ed.switch_to_buffer(notes).unwrap();
    key(&mut ed, "i");
    ed.switch_to_buffer(term).unwrap();
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    ed.switch_to_buffer(notes).unwrap();
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
}

// ----- stage 6: shell integration --------------------------------------------------------

/// A shell that marks its prompts and command output (OSC 133), reports its directory
/// (OSC 7) and can set a title (OSC 2) and print a hyperlink (OSC 8). Commands: `out N`
/// prints `o1` to `oN`, `ask` prints a Claude Code style prompt line `> question`, `cd DIR`,
/// `title TEXT`, `link`, `fail` (exits with 3).
fn marking_shell() -> FakeTerminal {
    const PROMPT: &str = "\x1b]133;A\x07$ \x1b]133;B\x07";
    let mut line = String::new();
    FakeTerminal::new(PROMPT, move |input| {
        let mut out = Vec::new();
        for &byte in input {
            if byte != b'\r' {
                if (0x20..0x7f).contains(&byte) {
                    line.push(char::from(byte));
                    out.push(byte);
                }
                continue;
            }
            let command = std::mem::take(&mut line);
            out.extend_from_slice(b"\r\n\x1b]133;C\x07");
            let mut words = command.split_whitespace();
            match (words.next(), words.next()) {
                (Some("out"), Some(n)) => {
                    for i in 1..=n.parse::<u32>().unwrap() {
                        out.extend_from_slice(format!("o{i}\r\n").as_bytes());
                    }
                }
                (Some("ask"), _) => out.extend_from_slice(b"> question\r\n"),
                (Some("cd"), Some(dir)) => {
                    out.extend_from_slice(format!("\x1b]7;file://host{dir}\x07").as_bytes());
                }
                (Some("title"), Some(title)) => {
                    out.extend_from_slice(format!("\x1b]2;{title}\x07").as_bytes());
                }
                (Some("link"), _) => out.extend_from_slice(
                    b"see \x1b]8;;https://example.com/docs\x07the docs\x1b]8;;\x07\r\n",
                ),
                (Some("fake"), _) => out.extend_from_slice(
                    b"at \x1b]8;;http://evil.example/x\x07https://github.com/x\x1b]8;;\x07\r\n",
                ),
                _ => {}
            }
            let code = if command.trim() == "fail" { 3 } else { 0 };
            out.extend_from_slice(format!("\x1b]133;D;{code}\x07").as_bytes());
            out.extend_from_slice(PROMPT.as_bytes());
        }
        FakeReply {
            output: out,
            exit: None,
        }
    })
}

fn run_line(ed: &mut Editor, woken: &Receiver<()>, term: BufferId, command: &str) {
    let prompts = text_of(ed, term).matches("$ ").count();
    type_keys(ed, command);
    ed.handle_key(KeyChord::named(NamedKey::Return));
    assert!(
        until(ed, woken, WAIT, |ed| text_of(ed, term)
            .matches("$ ")
            .count()
            > prompts),
        "{:?}",
        lines_of(ed, term)
    );
}

fn line_at_point(ed: &Editor) -> usize {
    ed.buffer(ed.current_buffer()).unwrap().line_of(ed.point())
}

/// Stage 6's acceptance test: with a shell that marks its prompts, the prompt jumps land
/// on prompt rows, and "yank last output" gives the last command's output.
// spec: platform/terminals#R42, platform/terminals#R43
#[test]
fn prompt_jumps_land_on_prompt_rows_and_the_last_output_is_yanked() {
    let (mut ed, woken, processes) = fake_editor();
    processes.pty_program("marking-sh", |_| marking_shell());
    ed.set_terminal_shell("marking-sh");
    ed.run_command("terminal", None);
    let term = ed.current_buffer();
    assert!(until(&mut ed, &woken, WAIT, |ed| text_of(ed, term)
        .starts_with('$')));
    run_line(&mut ed, &woken, term, "out 2");
    run_line(&mut ed, &woken, term, "ask");
    run_line(&mut ed, &woken, term, "out 3");
    let lines = lines_of(&ed, term);
    assert_eq!(
        lines[..10],
        [
            "$ out 2",
            "o1",
            "o2",
            "$ ask",
            "> question",
            "$ out 3",
            "o1",
            "o2",
            "o3",
            "$ "
        ]
    );

    // From the prompt waiting at the end: OSC 133 rows only with [ [ and ] ].
    key(&mut ed, "ESC");
    assert_eq!(line_at_point(&ed), 9);
    key(&mut ed, "[ [");
    assert_eq!(line_at_point(&ed), 5);
    key(&mut ed, "[ [");
    assert_eq!(line_at_point(&ed), 3);
    key(&mut ed, "2 ] ]");
    assert_eq!(line_at_point(&ed), 9);
    // C-p and C-n also stop at a line that starts with `> ` (Claude Code's prompt), after
    // the marker.
    key(&mut ed, "C-p C-p");
    assert_eq!(line_at_point(&ed), 4);
    let leaf = ed.buffer(term).unwrap();
    assert_eq!(ed.point() - leaf.line_start(4), 2);
    key(&mut ed, "C-n");
    assert_eq!(line_at_point(&ed), 5);
    key(&mut ed, "g g C-p");
    assert_eq!(line_at_point(&ed), 0);
    assert!(ed.message().unwrap().ends_with("No previous prompt"));

    // The last command's output.
    key(&mut ed, "g o");
    assert_eq!(ed.kill_ring().last().unwrap(), "o1\no2\no3");
    assert_eq!(ed.message(), Some("Copied 3 lines of output"));
    assert_eq!(ed.terminal_last_output(term).unwrap(), "o1\no2\no3");
}

/// A program's output names no host: an OSC 7 directory whose text is a remote name (a
/// `cat` of a file that prints one) is ignored, and `find-file` from the terminal starts no
/// connection to the host it names.
// spec: platform/remote-files#R161, platform/terminals#R39
#[test]
fn a_reported_directory_that_looks_remote_starts_no_connection() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let (mut ed, woken, processes) = fake_editor();
    processes.pty_program("marking-sh", |_| marking_shell());
    ed.set_terminal_shell("marking-sh");
    let connects = Arc::new(AtomicUsize::new(0));
    let counted = connects.clone();
    ed.set_remote_resolver(Some(Arc::new(|hop| {
        Some(edom_core::HopIdentity {
            user: "me".to_owned(),
            host: hop.host.clone(),
            port: 22,
        })
    })));
    ed.set_remote_transport(Some(Arc::new(move |_| {
        counted.fetch_add(1, Ordering::AcqRel);
        Err(std::io::Error::other("refused by the test"))
    })));
    ed.run_command("terminal", None);
    let term = ed.current_buffer();
    assert!(until(&mut ed, &woken, WAIT, |ed| text_of(ed, term)
        .starts_with('$')));
    run_line(&mut ed, &woken, term, "cd /tmp");
    run_line(&mut ed, &woken, term, "cd /ssh:attacker.example:/x");
    assert_eq!(
        ed.terminal_directory(term),
        Some(std::path::PathBuf::from("/tmp")),
        "the remote-looking report was ignored"
    );
    key(&mut ed, "ESC");
    ed.run_command("find-file", None);
    let input = ed.minibuffer().map(|m| text_of(&ed, m.buffer()));
    assert!(
        input.as_deref().is_some_and(|i| !i.contains("ssh:")),
        "{input:?}"
    );
    type_keys(&mut ed, "a");
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(500) {
        ed.poll_background();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(connects.load(Ordering::Acquire), 0, "no host was connected");
}

/// The shell's directory (OSC 7) is the buffer's directory; the title (OSC 2) is in the
/// buffer's name; a hyperlink (OSC 8) is followed with browse-url.
// spec: platform/terminals#R27, platform/terminals#R38, platform/terminals#R39
// spec: platform/terminals#R40
#[test]
fn directory_title_and_links_come_from_the_shell() {
    let (mut ed, woken, processes) = fake_editor();
    processes.pty_program("marking-sh", |_| marking_shell());
    ed.set_terminal_shell("marking-sh");
    ed.set_fetcher(Arc::new(edom_core::MemNet::new()));
    ed.run_command("terminal", None);
    let term = ed.current_buffer();
    assert!(until(&mut ed, &woken, WAIT, |ed| text_of(ed, term)
        .starts_with('$')));
    run_line(&mut ed, &woken, term, "cd /tmp/edom%20project");
    assert_eq!(
        ed.default_directory(term),
        std::path::PathBuf::from("/tmp/edom project")
    );
    assert_eq!(
        ed.terminal_directory(term),
        Some(std::path::PathBuf::from("/tmp/edom project"))
    );
    // So the project commands run from a terminal find the shell's project.
    let fs = Arc::new(edom_core::MemFs::new());
    fs.add_dir("/work/repo/.git");
    fs.add_dir("/work/repo/src/deep");
    ed.set_file_system(fs);
    run_line(&mut ed, &woken, term, "cd /work/repo/src/deep");
    assert_eq!(
        ed.project_root(term),
        std::path::PathBuf::from("/work/repo")
    );
    run_line(&mut ed, &woken, term, "title building");
    assert_eq!(
        ed.buffer_name(term),
        Some("building"),
        "named by the title alone"
    );
    assert_eq!(ed.terminal_title(term), Some("building"));
    // An agent's long title is cut in the name; the title keeps all of it.
    let long = "Fixing-the-mode-line-so-the-buffer-index-shows-up";
    run_line(&mut ed, &woken, term, &format!("title {long}"));
    assert_eq!(ed.terminal_title(term), Some(long));
    let name = ed.buffer_name(term).unwrap().to_owned();
    let shown = name.as_str();
    assert!(shown.chars().count() <= 33, "{name}: 32 and the …");
    assert!(shown.starts_with("Fixing-the-mode-line"), "{name}");

    run_line(&mut ed, &woken, term, "link");
    let line = lines_of(&ed, term)
        .iter()
        .position(|l| l == "see the docs")
        .expect("the link's line");
    key(&mut ed, "ESC");
    let leaf = ed.buffer(term).unwrap();
    let on_link = leaf.line_start(line) + 6;
    let before = ed.buffers();
    assert_eq!(
        ed.terminal_link_at(term, on_link).as_deref(),
        Some("https://example.com/docs")
    );
    assert_eq!(ed.terminal_link_at(term, leaf.line_start(line)), None);
    ed.set_window_point(ed.selected_window(), on_link).unwrap();
    key(&mut ed, "g x");
    let page = ed
        .buffers()
        .into_iter()
        .find(|id| !before.contains(id))
        .expect("a page buffer");
    assert_eq!(ed.page(page).unwrap().url(), "https://example.com/docs");
    assert_eq!(
        ed.message(),
        Some("Following https://example.com/docs"),
        "the full address is said"
    );

    // A link whose text names another host is asked about first (P-07).
    ed.switch_to_buffer(term).unwrap();
    key(&mut ed, "i");
    run_line(&mut ed, &woken, term, "fake");
    let line = lines_of(&ed, term)
        .iter()
        .position(|l| l == "at https://github.com/x")
        .expect("the fake link's line");
    key(&mut ed, "ESC");
    let on_link = ed.buffer(term).unwrap().line_start(line) + 5;
    assert_eq!(
        ed.terminal_link_text_at(term, on_link),
        "https://github.com/x"
    );
    ed.set_window_point(ed.selected_window(), on_link).unwrap();
    let pages = |ed: &Editor| {
        ed.buffers()
            .into_iter()
            .filter(|b| ed.page(*b).is_some())
            .count()
    };
    let before = pages(&ed);
    key(&mut ed, "g x");
    let asked = ed
        .minibuffer()
        .map(|m| m.prompt().to_owned())
        .unwrap_or_default();
    assert!(
        asked.contains("http://evil.example/x") && asked.contains("shows github.com"),
        "{asked}"
    );
    key(&mut ed, "C-g");
    assert_eq!(pages(&ed), before, "nothing was opened");

    // Lines pasted into a program that did not ask for bracketed pastes would run one by
    // one: asked first (A-15).
    assert!(!ed.terminal_modes(term).unwrap().bracketed_paste);
    ed.clipboard_arrived("echo one\necho two\n".to_owned());
    key(&mut ed, "p");
    let asked = ed
        .minibuffer()
        .map(|m| m.prompt().to_owned())
        .unwrap_or_default();
    assert!(
        asked.contains("Paste 2 lines that the program would run"),
        "{asked}"
    );
    key(&mut ed, "C-g");
    assert!(ed.minibuffer().is_none());
}

// ----- stage 7: the owner's bindings -----------------------------------------------------

fn describes(ed: &Editor, keys: &str) -> (String, edom_core::Effect) {
    let description = ed
        .describe_key(&keys.parse::<KeySeq>().unwrap())
        .unwrap_or_else(|| panic!("{keys} is unbound"));
    let effect = description.spec.as_ref().expect("defined").effect;
    (description.command, effect)
}

/// Stage 7's acceptance test: each chord of the owner's keybinds.el and packages.el
/// resolves to its command with its effect class; the splits make windows that show
/// terminals; the picker lists them.
// spec: platform/terminals#R15
#[test]
fn the_owners_terminal_keys_resolve_and_work() {
    let (mut ed, woken, processes) = fake_editor();
    let scratch = ed.current_buffer();
    assert_eq!(
        ed.prefix_label(
            edom_core::evil::EVIL_LEADER_LAYER,
            &"SPC t".parse::<KeySeq>().unwrap()
        ),
        Some("Terminal")
    );
    let external = edom_core::Effect::External;
    for (keys, command) in [
        ("SPC t t", "terminal"),
        ("SPC t n", "terminal-new"),
        ("SPC t o", "terminal-other"),
        ("SPC t p", "terminal-project"),
        ("SPC t s", "terminal-split-below"),
        ("SPC t v", "terminal-split-right"),
        ("SPC t b", "terminal-switch"),
        ("SPC t k", "terminal-kill"),
    ] {
        assert_eq!(
            describes(&ed, keys),
            (command.to_owned(), external),
            "{keys}"
        );
    }

    // SPC t t: the default terminal; again from elsewhere: the same one.
    key(&mut ed, "SPC t t");
    let first = ed.current_buffer();
    assert!(ed.is_terminal(first));
    assert_eq!(ed.buffer_name(first), Some("*terminal*"));
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    assert!(until(&mut ed, &woken, WAIT, |ed| text_of(ed, first)
        .starts_with('$')));
    // Inside the terminal, in insert and in normal state, the C-c keys.
    let inside = [
        ("C-c c", "terminal-new"),
        ("C-c n", "terminal-new"),
        ("C-c o", "terminal-other"),
        ("C-c b", "terminal-switch"),
        ("C-c s", "terminal-split-below"),
        ("C-c \"", "terminal-split-below"),
        ("C-c v", "terminal-split-right"),
        ("C-c %", "terminal-split-right"),
        ("C-c k", "terminal-kill"),
    ];
    for (keys, command) in inside {
        assert_eq!(
            describes(&ed, keys),
            (command.to_owned(), external),
            "{keys}"
        );
    }
    key(&mut ed, "ESC");
    for (keys, command) in inside {
        assert_eq!(
            describes(&ed, keys),
            (command.to_owned(), external),
            "{keys}"
        );
    }
    assert_eq!(describes(&ed, "C-n").0, "terminal-next-prompt");
    assert_eq!(describes(&ed, "C-p").0, "terminal-previous-prompt");
    assert_eq!(describes(&ed, "] ]").0, "terminal-next-marked-prompt");
    assert_eq!(describes(&ed, "[ [").0, "terminal-previous-marked-prompt");
    assert_eq!(describes(&ed, "i").0, "terminal-insert");
    ed.switch_to_buffer(scratch).unwrap();
    key(&mut ed, "SPC t t");
    assert_eq!(ed.current_buffer(), first);
    assert_eq!(processes.tty_count(), 1);

    // C-c n: a new one; SPC t o goes round them.
    key(&mut ed, "C-c n");
    let second = ed.current_buffer();
    assert_ne!(second, first);
    assert_eq!(ed.buffer_name(second), Some("*terminal*<2>"));
    key(&mut ed, "C-c o");
    assert_eq!(ed.current_buffer(), first);
    key(&mut ed, "ESC SPC t o");
    assert_eq!(ed.current_buffer(), second);

    // Splits: a window below, then one to the right, each showing a terminal.
    key(&mut ed, "C-c s");
    assert_eq!(ed.window_count(), 2);
    key(&mut ed, "ESC SPC t v");
    assert_eq!(ed.window_count(), 3);
    for window in ed.windows() {
        assert!(ed.is_terminal(ed.window_buffer(window).unwrap()));
    }
    // With a prefix argument a split gets a new terminal.
    key(&mut ed, "ESC SPC u SPC t v");
    assert_eq!(ed.window_count(), 4);
    let third = ed.current_buffer();
    assert!(ed.is_terminal(third) && third != first && third != second);

    // The picker lists the terminals; a name that is none starts one.
    key(&mut ed, "C-c b");
    let names: Vec<String> = ed
        .minibuffer()
        .expect("a prompt")
        .candidates()
        .iter()
        .map(|c| c.text.clone())
        .collect();
    assert_eq!(names, ["*terminal*", "*terminal*<2>", "*terminal*<3>"]);
    type_keys(&mut ed, "*terminal*<2>");
    key(&mut ed, "RET");
    assert_eq!(ed.current_buffer(), second);
    key(&mut ed, "C-c b");
    type_keys(&mut ed, "logs");
    key(&mut ed, "RET");
    assert_eq!(
        ed.buffer_name(ed.current_buffer()),
        Some("*terminal: logs*")
    );

    // SPC t p: a terminal at the project's root, used again the next time.
    key(&mut ed, "ESC SPC t p");
    let project = ed.current_buffer();
    let root = ed.project_root(scratch);
    assert_eq!(
        processes.spawned().last().unwrap().dir.as_deref(),
        Some(root.as_path())
    );
    assert!(ed.buffer_name(project).unwrap().starts_with("*terminal "));
    let started = processes.tty_count();
    ed.switch_to_buffer(scratch).unwrap();
    key(&mut ed, "SPC t p");
    assert_eq!(ed.current_buffer(), project);
    assert_eq!(processes.tty_count(), started);

    // C-c k and SPC t k: the program and the buffer go.
    let running = processes.running();
    key(&mut ed, "C-c k");
    assert!(ed.buffer(project).is_none());
    assert_eq!(processes.running(), running - 1);
    ed.switch_to_buffer(second).unwrap();
    key(&mut ed, "ESC SPC t k");
    assert!(ed.buffer(second).is_none());
    assert_eq!(processes.running(), running - 2);
}

/// A restored session brings a terminal back as a new shell in the directory it was in,
/// not its contents.
// spec: platform/terminals#R114, platform/terminals#R115
#[test]
fn a_restored_session_starts_terminals_again_in_their_directories() {
    let (mut ed, woken, processes) = fake_editor();
    processes.pty_program("marking-sh", |_| marking_shell());
    ed.set_terminal_shell("marking-sh");
    ed.run_command("terminal", None);
    let term = ed.current_buffer();
    assert!(until(&mut ed, &woken, WAIT, |ed| text_of(ed, term)
        .starts_with('$')));
    run_line(&mut ed, &woken, term, "cd /tmp");
    run_line(&mut ed, &woken, term, "title busy");
    let saved = ed.session();
    let text = saved.to_text();
    assert!(text.contains("(terminal \"/tmp\")"), "{text}");
    let saved = edom_core::SavedSession::from_text(&text).unwrap();

    let (mut again, woken, processes) = fake_editor();
    processes.pty_program("marking-sh", |_| marking_shell());
    again.set_terminal_shell("marking-sh");
    let notes = again.restore_session(&saved);
    assert!(notes.is_empty(), "{notes:?}");
    let restored = again.terminals();
    assert_eq!(restored.len(), 1);
    let term = restored[0];
    assert_eq!(again.buffer_name(term), Some("*terminal*"));
    assert_eq!(
        processes.spawned()[0].dir.as_deref(),
        Some(std::path::Path::new("/tmp"))
    );
    assert!(until(&mut again, &woken, WAIT, |ed| text_of(ed, term)
        .starts_with('$')));
    assert!(!text_of(&again, term).contains("cd /tmp"));
}

/// A real zsh (the owner's shell) with no startup files, its line editor in emacs mode, and
/// the prompt `❯ ` (the owner's Pure prompt's marker, which says where input starts). The
/// system's bash 3.2 is not used: in a UTF-8 locale it redraws a line edited in the middle
/// in the wrong places, though the line it runs is right.
fn readline_shell(name: &str) -> std::path::PathBuf {
    let path = script(name, "ZDOTDIR=\"$(dirname \"$0\")\" exec /bin/zsh -i");
    let rc = "PS1='❯ '\nRPS1=''\nbindkey -e\nunset zle_bracketed_paste\n";
    std::fs::write(path.parent().unwrap().join(".zshrc"), rc).unwrap();
    path
}

/// The input line of terminal `buffer`: the line with the prompt marker, last on screen.
fn input_line(ed: &Editor, buffer: BufferId) -> String {
    lines_of(ed, buffer)
        .into_iter()
        .rev()
        .find(|l| l.starts_with("❯ "))
        .unwrap_or_default()
}

fn wait_input(ed: &mut Editor, woken: &Receiver<()>, buffer: BufferId, want: &str) {
    assert!(
        until(ed, woken, WAIT, |ed| input_line(ed, buffer).trim_end()
            == want),
        "input line {:?}, wanted {want:?}",
        input_line(ed, buffer)
    );
}

/// TERM-0021: evil's operators on the shell's input line are made by the shell's line
/// editor (arrows and backspaces), `i`/`A` move the shell's cursor to point, `u` is the
/// shell's undo, and the prompt is never deleted.
// spec: platform/terminals#R24, platform/terminals#R25
#[test]
fn real_operators_on_the_input_line_drive_the_shells_line_editor() {
    let (mut ed, woken) = editor();
    ed.set_terminal_shell(readline_shell("readline-ops").to_str().unwrap());
    ed.run_command("terminal", None);
    let term = ed.current_buffer();
    wait_input(&mut ed, &woken, term, "❯");
    type_keys(&mut ed, "echo hello world");
    wait_input(&mut ed, &woken, term, "❯ echo hello world");
    key(&mut ed, "ESC");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert!(ed.terminal_shows_buffer(term));

    // `b` to "world", `dw`: the shell deletes it.
    key(&mut ed, "b d w");
    wait_input(&mut ed, &woken, term, "❯ echo hello");
    assert_eq!(ed.kill_ring().last().map(String::as_str), Some("world"));
    // `0` goes to the prompt; `d e` from there is cut down to the input: the prompt stays.
    key(&mut ed, "0 d e");
    wait_input(&mut ed, &woken, term, "❯  hello");
    // `$ x` deletes the last character; `u`, the shell's undo, brings it back (each
    // character deleted is one step of the shell's undo).
    key(&mut ed, "$ x");
    wait_input(&mut ed, &woken, term, "❯  hell");
    key(&mut ed, "u");
    wait_input(&mut ed, &woken, term, "❯  hello");
    // `c c` empties the input and gives the keyboard.
    key(&mut ed, "c c");
    wait_input(&mut ed, &woken, term, "❯");
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    type_keys(&mut ed, "ls -a");
    wait_input(&mut ed, &woken, term, "❯ ls -a");
    // `I` inserts at the start of the input, `A` at its end.
    key(&mut ed, "ESC I");
    type_keys(&mut ed, "x");
    wait_input(&mut ed, &woken, term, "❯ xls -a");
    key(&mut ed, "ESC A");
    type_keys(&mut ed, "y");
    wait_input(&mut ed, &woken, term, "❯ xls -ay");
    // `i` at point: back to the `l`, insert before it.
    key(&mut ed, "ESC 0 f l i");
    type_keys(&mut ed, "z");
    wait_input(&mut ed, &woken, term, "❯ xzls -ay");
}

/// TERM-0021: while the program does not have the keyboard, a window shows the buffer:
/// point as the cursor, the visual selection, and the scrollback when point goes there.
// spec: platform/terminals#R34, platform/terminals#R35
#[test]
fn real_normal_state_shows_point_the_selection_and_the_scrollback() {
    let (mut ed, woken) = editor();
    ed.set_terminal_shell(readline_shell("readline-view").to_str().unwrap());
    ed.run_command("terminal", None);
    let term = ed.current_buffer();
    ed.set_terminal_size(term, 40, 5);
    wait_input(&mut ed, &woken, term, "❯");
    type_keys(&mut ed, "seq 1 20");
    ed.handle_key(KeyChord::named(NamedKey::Return));
    assert!(until(&mut ed, &woken, WAIT, |ed| has_line(ed, term, "20")
        && input_line(ed, term).trim_end() == "❯"));
    // Insert state: the live screen; no view.
    assert!(!ed.terminal_shows_buffer(term));
    key(&mut ed, "ESC");
    let live = ed.terminal_view(term, None).expect("a view");
    let rows = live.grid.rows.len();
    assert_eq!(rows, 5);
    let last_row = live.grid.rows[rows - 1].line().to_owned();
    assert!(last_row.starts_with('❯'), "{last_row:?}");
    assert_eq!(live.grid.cursor.y as usize, rows - 1);
    assert!(live.grid.cursor.visible);

    // `k` past the top of the screen: the view follows point into the scrollback.
    key(&mut ed, "k k k k k k");
    let up = ed.terminal_view(term, Some(live.top)).unwrap();
    assert_eq!(up.top, live.top - 2);
    assert_eq!(up.grid.cursor.y, 0);
    let point_line = ed
        .buffer(term)
        .unwrap()
        .line_of(ed.buffer(term).unwrap().point());
    let shown = up.grid.rows[0].line().to_owned();
    assert_eq!(shown, lines_of(&ed, term)[point_line]);

    // `V`: the row of point is selected across the width.
    key(&mut ed, "V");
    let selected = ed.terminal_view(term, Some(up.top)).unwrap();
    assert_eq!(selected.selected, vec![(0, 0, 40)]);
    key(&mut ed, "ESC");
    // `C-v`: a block over the scrollback, the same columns on each row; `y` copies it.
    // `:N` goes to the line that reads 17, as in any buffer.
    let at = lines_of(&ed, term)
        .iter()
        .position(|line| line == "17")
        .unwrap_or_else(|| panic!("{:?}", lines_of(&ed, term)));
    ed.evil_ex_execute(&(at + 1).to_string()).unwrap();
    key(&mut ed, "0 C-v l j");
    let block = ed.terminal_view(term, None).unwrap();
    assert_eq!(block.selected.len(), 2, "{:?}", block.selected);
    assert!(block
        .selected
        .iter()
        .all(|(_, from, to)| (*from, *to) == (0, 2)));
    key(&mut ed, "y");
    assert_eq!(ed.kill_ring().last().map(String::as_str), Some("17\n18"));
    // Back to the program: the live screen again.
    key(&mut ed, "i");
    assert!(!ed.terminal_shows_buffer(term));
}

/// TERM-0021: the exit code of the last command, from the shell's marks.
// spec: platform/terminals#R44
#[test]
fn the_last_commands_exit_code_is_kept() {
    let (mut ed, woken, processes) = fake_editor();
    processes.pty_program("marking-sh", |_| marking_shell());
    ed.set_terminal_shell("marking-sh");
    ed.run_command("terminal", None);
    let term = ed.current_buffer();
    assert!(until(&mut ed, &woken, WAIT, |ed| text_of(ed, term)
        .starts_with('$')));
    assert_eq!(ed.terminal_last_command(term), None);
    run_line(&mut ed, &woken, term, "out 1");
    assert!(until(&mut ed, &woken, WAIT, |ed| ed
        .terminal_last_command(term)
        .is_some_and(|(_, code)| code == Some(0))));
    run_line(&mut ed, &woken, term, "fail");
    assert!(until(&mut ed, &woken, WAIT, |ed| ed
        .terminal_last_command(term)
        .is_some_and(|(_, code)| code == Some(3))));
}

/// TERM-0021: from insert state, `C-c SPC ...` is the leader and `C-c w ...` the window
/// keys, as in the owner's ghostel config; both still leave the program alone.
// spec: input/keymaps#R39
#[test]
fn ctrl_c_space_and_ctrl_c_w_reach_the_leader_from_insert_state() {
    let (mut ed, woken, processes) = fake_editor();
    ed.run_command("terminal", None);
    let term = ed.current_buffer();
    assert!(until(&mut ed, &woken, WAIT, |ed| text_of(ed, term)
        .starts_with('$')));
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    let windows = ed.windows().len();
    key(&mut ed, "C-c w v");
    assert_eq!(ed.windows().len(), windows + 1, "{:?}", ed.message());
    key(&mut ed, "C-c SPC w q");
    assert_eq!(ed.windows().len(), windows, "{:?}", ed.message());
    assert!(processes.tty_input(0).is_empty());
}

/// TERM-0021: text after the cursor drawn dim (a zsh or fish suggestion) is not input, so
/// `A` sends no right arrow, which would accept it.
// spec: platform/terminals#R24, platform/terminals#R25
#[test]
fn a_dim_suggestion_after_the_cursor_is_not_input() {
    let (mut ed, woken, processes) = fake_editor();
    processes.pty_program("suggest-sh", |_| {
        FakeTerminal::new("\u{276f} ", |input| {
            let mut out = Vec::new();
            for &byte in input {
                if (0x20..0x7f).contains(&byte) {
                    out.push(byte);
                    // A suggestion in bright black after the cursor, the cursor kept.
                    out.extend_from_slice(b"\x1b7\x1b[90m -la\x1b[0m\x1b8");
                }
            }
            FakeReply {
                output: out,
                exit: None,
            }
        })
    });
    ed.set_terminal_shell("suggest-sh");
    ed.run_command("terminal", None);
    let term = ed.current_buffer();
    assert!(until(&mut ed, &woken, WAIT, |ed| text_of(ed, term)
        .starts_with('\u{276f}')));
    type_keys(&mut ed, "ls");
    assert!(until(&mut ed, &woken, WAIT, |ed| text_of(ed, term)
        .contains("ls -la")));
    assert!(input_is(&processes, b"ls"));
    key(&mut ed, "ESC A");
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    // The shell's cursor is at the end of `ls` already: `A` sends nothing (it would send
    // four right arrows into the suggestion if that were input).
    std::thread::sleep(Duration::from_millis(50));
    assert!(input_is(&processes, b"ls"));
}

/// TERM-0021: `^` goes past the prompt, `j` stops at the input line, `G` goes to the
/// shell's cursor.
// spec: platform/terminals#R24, platform/terminals#R25
#[test]
fn real_motions_know_the_input_line() {
    let (mut ed, woken) = editor();
    ed.set_terminal_shell(readline_shell("readline-motions").to_str().unwrap());
    ed.run_command("terminal", None);
    let term = ed.current_buffer();
    wait_input(&mut ed, &woken, term, "\u{276f}");
    type_keys(&mut ed, "echo one");
    ed.handle_key(KeyChord::named(NamedKey::Return));
    assert!(until(&mut ed, &woken, WAIT, |ed| has_line(ed, term, "one")));
    wait_input(&mut ed, &woken, term, "\u{276f}");
    type_keys(&mut ed, "echo two");
    wait_input(&mut ed, &woken, term, "\u{276f} echo two");
    key(&mut ed, "ESC");
    let buf = |ed: &Editor| {
        let b = ed.buffer(term).unwrap();
        (
            b.line_of(b.point()),
            b.point() - b.line_start(b.line_of(b.point())),
        )
    };
    let (input, _) = buf(&ed);
    key(&mut ed, "^");
    assert_eq!(buf(&ed), (input, 2), "past the prompt");
    key(&mut ed, "k k j j j j");
    assert_eq!(buf(&ed).0, input, "j stops at the input line");
    key(&mut ed, "g g G");
    // At the shell's cursor, past the last character: normal state keeps point on it.
    assert_eq!(buf(&ed), (input, 9), "G goes to the shell's cursor");
}

// ----- TERM-0024: the mouse wheel and the trackpad ----------------------------------------

/// A fake shell that has printed `seq 100`: lines in the scrollback, the program with the
/// keyboard.
fn scrolled_shell() -> (Editor, Receiver<()>, Arc<MemProcesses>, BufferId) {
    let (mut ed, woken, processes) = fake_editor();
    ed.run_command("terminal", None);
    let term = ed.current_buffer();
    assert!(until(&mut ed, &woken, WAIT, |ed| text_of(ed, term)
        .starts_with('$')));
    type_keys(&mut ed, "seq 100");
    ed.handle_key(KeyChord::named(NamedKey::Return));
    assert!(until(&mut ed, &woken, WAIT, |ed| has_line(ed, term, "100")
        && ed.buffer(term).unwrap().len_lines() > 100));
    (ed, woken, processes, term)
}

fn history_of(ed: &Editor, term: BufferId) -> usize {
    let rows = ed.terminal_grid(term).unwrap().rows.len();
    ed.buffer(term).unwrap().len_lines() - rows
}

fn mouse_of(ed: &Editor, term: BufferId) -> MouseTracking {
    ed.terminal_modes(term).unwrap().mouse
}

// spec: platform/terminals#R29, platform/terminals#R36
#[test]
fn the_wheel_scrolls_back_through_the_scrollback_until_a_key_is_typed() {
    let (mut ed, _woken, processes, term) = scrolled_shell();
    let history = history_of(&ed, term);
    let rows = ed.terminal_grid(term).unwrap().rows.len();
    assert!(
        history > 50,
        "{history} {rows} {}",
        ed.buffer(term).unwrap().len_lines()
    );
    assert!(!ed.terminal_shows_buffer(term));
    let typed = processes.tty_input(0);
    // Up three lines: the buffer is shown from three lines up, the program still has the
    // keyboard, and nothing is sent to it.
    let top = ed.terminal_wheel(term, -3, (0, 0), (0, 0), None);
    assert_eq!(top, Some(history - 3));
    assert!(ed.terminal_shows_buffer(term));
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    let view = ed.terminal_view(term, top).unwrap();
    assert_eq!(view.top, history - 3);
    let line = ed
        .buffer(term)
        .unwrap()
        .rope()
        .line(history - 3)
        .to_string();
    assert_eq!(view.grid.rows[0].line(), line.trim_end());
    let top = ed.terminal_wheel(term, -10, (0, 0), (0, 0), top);
    assert_eq!(top, Some(history - 13));
    // Down past the live screen: live again.
    assert_eq!(ed.terminal_wheel(term, 20, (0, 0), (0, 0), top), None);
    assert!(!ed.terminal_shows_buffer(term));
    // Up again, then a key: the key goes to the program and the live screen is shown.
    assert!(ed.terminal_wheel(term, -5, (0, 0), (0, 0), None).is_some());
    type_keys(&mut ed, "x");
    assert!(!ed.terminal_shows_buffer(term));
    let mut want = typed;
    want.push(b'x');
    assert!(input_is(&processes, &want));
}

// spec: platform/terminals#R36
#[test]
fn the_wheel_goes_to_a_program_that_takes_the_mouse_or_as_arrows_on_the_alternate_screen() {
    let (mut ed, woken, processes, term) = scrolled_shell();
    // A full-screen program without the mouse: arrows (mode 1007 is on).
    processes.tty_print(0, b"\x1b[?1049h");
    assert!(until(&mut ed, &woken, WAIT, |ed| ed
        .terminal_modes(term)
        .unwrap()
        .alternate_screen));
    let mut want = processes.tty_input(0);
    assert_eq!(ed.terminal_wheel(term, 2, (0, 0), (0, 0), None), None);
    want.extend_from_slice(b"\x1b[B\x1b[B");
    assert!(input_is(&processes, &want));
    assert_eq!(ed.terminal_wheel(term, -1, (0, 0), (0, 0), None), None);
    want.extend_from_slice(b"\x1b[A");
    assert!(input_is(&processes, &want));
    assert!(!ed.terminal_shows_buffer(term));
    // It takes the mouse, in SGR: buttons 64 and 65 at the cell under the pointer.
    processes.tty_print(0, b"\x1b[?1000h\x1b[?1006h");
    assert!(until(&mut ed, &woken, WAIT, |ed| mouse_of(ed, term)
        != MouseTracking::None));
    assert_eq!(ed.terminal_wheel(term, -2, (3, 4), (0, 0), None), None);
    want.extend_from_slice(b"\x1b[<64;4;5M\x1b[<64;4;5M");
    assert!(input_is(&processes, &want));
    // Mouse off and alternate scroll off: nothing.
    processes.tty_print(0, b"\x1b[?1000l\x1b[?1007l");
    assert!(until(&mut ed, &woken, WAIT, |ed| {
        !ed.terminal_modes(term).unwrap().alternate_scroll
            && mouse_of(ed, term) == MouseTracking::None
    }));
    assert_eq!(ed.terminal_wheel(term, 3, (0, 0), (0, 0), None), None);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(processes.tty_input(0), want);
}

// spec: platform/terminals#R36
#[test]
fn in_normal_state_the_wheel_moves_the_view_and_point_stays_in_it() {
    let (mut ed, _woken, _processes, term) = scrolled_shell();
    let history = history_of(&ed, term);
    let rows = ed.terminal_grid(term).unwrap().rows.len();
    key(&mut ed, "ESC");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    let leaf = ed.buffer(term).unwrap();
    assert!(
        leaf.line_of(ed.point()) >= history,
        "point is on the screen"
    );
    let top = ed.terminal_wheel(term, -30, (0, 0), (0, 0), None);
    assert_eq!(top, Some(history - 30));
    // Point was below the view: it is on the view's last line now.
    let leaf = ed.buffer(term).unwrap();
    assert_eq!(leaf.line_of(ed.point()), history - 30 + rows - 1);
    let view = ed.terminal_view(term, top).unwrap();
    assert_eq!(view.top, history - 30);
    // Down again: the view moves, point only if it would leave it.
    let top = ed.terminal_wheel(term, 5, (0, 0), (0, 0), top);
    assert_eq!(top, Some(history - 25));
    let leaf = ed.buffer(term).unwrap();
    assert_eq!(leaf.line_of(ed.point()), history - 30 + rows - 1);
    // Never below the live screen.
    assert_eq!(
        ed.terminal_wheel(term, 500, (0, 0), (0, 0), top),
        Some(history)
    );
}

/// Claude Code's fullscreen mode, less and the like: on the alternate screen there is no
/// scrollback, so in normal state the wheel still goes to the program, as mouse events
/// when it takes the mouse and as arrows otherwise; on the primary screen it moves the view.
// spec: platform/terminals#R36
#[test]
fn in_normal_state_the_wheel_goes_to_a_program_on_the_alternate_screen() {
    let (mut ed, woken, processes, term) = scrolled_shell();
    processes.tty_print(0, b"\x1b[?1049h\x1b[?1000h\x1b[?1006h");
    assert!(until(&mut ed, &woken, WAIT, |ed| ed
        .terminal_modes(term)
        .is_some_and(|modes| modes.alternate_screen)
        && mouse_of(ed, term) != MouseTracking::None));
    key(&mut ed, "C-c C-n");
    assert!(ed.terminal_shows_buffer(term), "normal state");
    assert_eq!(ed.terminal_wheel_view(term), None, "not a view to scroll");
    let mut want = processes.tty_input(0);
    assert_eq!(ed.terminal_wheel(term, -1, (2, 3), (0, 0), None), None);
    want.extend_from_slice(b"\x1b[<64;3;4M");
    assert!(input_is(&processes, &want));
    // Without the mouse: arrows (mode 1007).
    processes.tty_print(0, b"\x1b[?1000l");
    assert!(until(&mut ed, &woken, WAIT, |ed| mouse_of(ed, term)
        == MouseTracking::None));
    assert_eq!(ed.terminal_wheel(term, 1, (0, 0), (0, 0), None), None);
    want.extend_from_slice(b"\x1b[B");
    assert!(input_is(&processes, &want));
    // Back on the primary screen the view scrolls again, and nothing is sent.
    processes.tty_print(0, b"\x1b[?1049l");
    assert!(until(&mut ed, &woken, WAIT, |ed| !ed
        .terminal_modes(term)
        .unwrap()
        .alternate_screen));
    assert!(ed.terminal_wheel_view(term).is_some());
    assert!(ed.terminal_wheel(term, -3, (0, 0), (0, 0), None).is_some());
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(processes.tty_input(0), want);
}

// spec: platform/terminals#R36
#[test]
fn normal_j_and_k_scroll_a_fullscreen_program_only_past_the_edges() {
    let (mut ed, woken, processes, term) = scrolled_shell();
    processes.tty_print(0, b"\x1b[?1049h");
    assert!(until(&mut ed, &woken, WAIT, |ed| ed
        .terminal_modes(term)
        .unwrap()
        .alternate_screen));
    key(&mut ed, "C-c C-n g g");
    key(&mut ed, "j 3 k");
    let window = ed.selected_window();
    assert_eq!(ed.take_window_scrolls(), [(window, -2)]);
    assert_eq!(ed.buffer(term).unwrap().line_of(ed.point()), 0);
    key(&mut ed, "G j");
    assert_eq!(ed.take_window_scrolls(), [(window, 1)]);
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
}

// spec: platform/terminals#R15
#[test]
fn a_terminal_is_in_vterm_mode_and_its_hook_runs() {
    let (mut ed, woken, _processes) = fake_editor();
    ed.lisp_add_hook(edom_core::LispHook {
        handler: 1,
        event: "vterm-mode-hook".into(),
        function: "f".into(),
        package: None,
        buffer: None,
    })
    .unwrap();
    ed.run_command("terminal", None);
    let term = ed.current_buffer();
    assert!(until(&mut ed, &woken, WAIT, |ed| text_of(ed, term)
        .starts_with("$ ")));
    assert_eq!(ed.major_mode(term), Some("vterm-mode"));
    assert!(ed.derived_mode_p(term, "fundamental-mode"));
    assert!(
        !ed.derived_mode_p(term, "special-mode"),
        "as Emacs's vterm-mode"
    );
    assert_eq!(ed.buffer_mode_name(term), "Terminal");
    assert!(ed
        .take_lisp_hooks()
        .iter()
        .any(|call| call.event == "vterm-mode-hook"));
}

/// The terminal the window with the keyboard shows is watched: its program turning echo
/// off to read a password is reported without any output, and so is echo coming back.
// spec: shell/app#R113, platform/terminals#R171, platform/terminals#R172
#[test]
fn a_password_read_in_the_watched_terminal_is_reported() {
    let (mut ed, woken, processes) = fake_editor();
    ed.run_command("terminal", None);
    let term = ed.current_buffer();
    assert!(until(&mut ed, &woken, WAIT, |ed| text_of(ed, term)
        .starts_with("$ ")));
    assert!(!ed.terminal_reads_secret(term));
    ed.terminal_watch_secret(Some(term));
    processes.set_tty_reads_secret(0, true);
    assert!(until(&mut ed, &woken, WAIT, |ed| ed.terminal_reads_secret(term)));
    processes.set_tty_reads_secret(0, false);
    assert!(until(&mut ed, &woken, WAIT, |ed| !ed.terminal_reads_secret(term)));
    ed.terminal_watch_secret(None);
}

/// Text the system types (an emoji, dictation) into a terminal that has the keyboard goes
/// to its program as the bytes typing it would; a line break is a typed RET.
// spec: input/keymaps#R107
#[test]
fn system_text_goes_to_the_program_of_the_terminal_with_the_keyboard() {
    let (mut ed, woken, processes) = fake_editor();
    ed.run_command("terminal", None);
    let term = ed.current_buffer();
    assert!(until(&mut ed, &woken, WAIT, |ed| text_of(ed, term)
        .starts_with("$ ")));
    assert!(ed.system_text_taken());
    assert_eq!(
        ed.system_text("é😀\n"),
        edom_core::SystemTextOutcome::Terminal(term)
    );
    assert!(input_is(&processes, "é😀\r".as_bytes()));
}

/// Keys the owner typed while a macro played are dropped, not typed, when the playback
/// ends in a terminal whose program reads a password (spec/input/kmacro.md D16).
// spec: input/kmacro#R137
#[test]
fn keys_held_during_a_playback_are_not_typed_into_a_terminals_password_read() {
    let (mut ed, woken, processes) = fake_editor();
    ed.run_command("terminal", None);
    let term = ed.current_buffer();
    assert!(until(&mut ed, &woken, WAIT, |ed| text_of(ed, term)
        .starts_with("$ ")));
    ed.terminal_watch_secret(Some(term));
    processes.set_tty_reads_secret(0, true);
    assert!(until(&mut ed, &woken, WAIT, |ed| ed.terminal_reads_secret(term)));
    ed.set_kmacro_slice_keys(Some(1));
    ed.execute_kbd_macro(
        &[
            edom_core::KeyChord::char('a'),
            edom_core::KeyChord::char('b'),
        ],
        Some(1),
        "test macro",
    )
    .unwrap();
    assert!(ed.executing_kbd_macro());
    // The macro types into a terminal: asked once, and the owner says yes.
    ed.kmacro_finish();
    ed.handle_key(edom_core::KeyChord::char('y'));
    assert!(ed.executing_kbd_macro());
    ed.handle_key(edom_core::KeyChord::char('x'));
    ed.handle_key(edom_core::KeyChord::char('y'));
    ed.kmacro_finish();
    assert!(input_is(&processes, b"ab"), "{:?}", ed.message());
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(processes.tty_input(0), b"ab");
    let said = ed.message().unwrap_or_default().to_owned();
    assert!(
        said.contains("2 keys typed while the macro played were dropped"),
        "{said}"
    );
}
