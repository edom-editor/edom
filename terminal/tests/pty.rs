//! A program on a pty, its output in the terminal state: the second stage of
//! docs/design/decisions/terminal.md. No window, no keyboard: the programs are `/bin/sh` one-liners.
#![cfg(unix)]

use std::io::Read;
use std::process::Command;
use std::time::Duration;

use edom_terminal::{Color, Point, Pty, PtySize, Space, Terminal};

/// Run `script` under `/bin/sh` on a pty of 80x24 and feed everything it prints to a
/// terminal, writing the terminal's replies back, until the program closes the pty.
fn run(script: &str) -> (Terminal, Pty) {
    let mut term = Terminal::new(80, 24).expect("a terminal");
    let mut command = Command::new("/bin/sh");
    command.arg("-c").arg(script).env("TERM", "xterm-256color");
    let mut pty = Pty::spawn(command, PtySize::cells(80, 24)).expect("a program on a pty");

    let mut reader = pty.reader().expect("a reader");
    let mut buf = [0u8; 4096];
    loop {
        match reader.read(&mut buf) {
            // End of file, or EIO: the program and its children closed the terminal.
            Ok(0) | Err(_) => break,
            Ok(n) => {
                term.feed(&buf[..n]);
                let replies = term.take_replies();
                if !replies.is_empty() {
                    pty.write_all(&replies).expect("a reply written");
                }
            }
        }
    }
    (term, pty)
}

fn rows(term: &Terminal) -> Vec<String> {
    (0..24).map(|y| term.row_text(Space::Active, y)).collect()
}

// spec: platform/processes#R7
#[test]
fn a_programs_output_reaches_the_terminal_state() {
    let (term, mut pty) = run(r"printf 'hello \033[32mgreen\033[0m\n'; printf 'second\n'");
    assert!(pty.wait().expect("an exit status").success());

    assert_eq!(term.row_text(Space::Active, 0), "hello green");
    // The pty's line discipline turned the newline into CR LF.
    assert_eq!(term.row_text(Space::Active, 1), "second");
    let green = term.cell(Point::active(6, 0)).expect("a cell");
    assert_eq!(green.style.fg, Color::Palette(2));
    assert_eq!(term.cursor().y, 2);
}

// spec: platform/processes#R7
#[test]
fn the_program_sees_a_terminal_of_the_given_size_as_its_controlling_terminal() {
    // `stty size` asks the kernel for the window size of standard input; opening /dev/tty
    // works only with a controlling terminal.
    let (term, mut pty) =
        run("stty size; if : </dev/tty; then echo ctty-yes; else echo ctty-no; fi");
    assert!(pty.wait().expect("an exit status").success());
    let rows = rows(&term);
    assert_eq!(rows[0], "24 80", "{rows:?}");
    assert_eq!(rows[1], "ctty-yes", "{rows:?}");
}

// spec: platform/terminals#R2, platform/terminals#R11
#[test]
fn the_terminals_replies_reach_the_program() {
    // The program asks where the cursor is (DSR 6) and reads the answer from its input,
    // which the terminal produced and the test's loop wrote to the pty.
    // The reply to "where is the cursor" after "ab" is ESC [ 1 ; 3 R: six bytes.
    let script = r#"stty raw -echo; printf 'ab\033[6n'; answer=$(dd bs=1 count=6 2>/dev/null); printf '\r\n'; printf '%s' "$answer" | od -An -c"#;
    let (term, mut pty) = run(script);
    pty.wait().expect("an exit status");
    let rows = rows(&term);
    let dump: String = rows[1].split_whitespace().collect();
    assert_eq!(rows[0], "ab", "{rows:?}");
    assert_eq!(dump, "033[1;3R", "{rows:?}");
}

// spec: platform/processes#R11, platform/terminals#R33
#[test]
fn a_resize_reaches_the_program() {
    let mut term = Terminal::new(80, 24).expect("a terminal");
    let mut command = Command::new("/bin/sh");
    // Say when ready, then wait for the size to change and print it.
    command
        .arg("-c")
        .arg("trap 'stty size; exit 0' WINCH; echo ready; while :; do sleep 0.05; done");
    let mut pty = Pty::spawn(command, PtySize::cells(80, 24)).expect("a program on a pty");
    let mut reader = pty.reader().expect("a reader");
    let mut buf = [0u8; 4096];
    let mut resized = false;
    loop {
        match reader.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => term.feed(&buf[..n]),
        }
        if !resized && term.row_text(Space::Active, 0) == "ready" {
            // The trap is installed before `echo ready` runs.
            std::thread::sleep(Duration::from_millis(50));
            pty.resize(PtySize::cells(100, 30)).expect("a resize");
            term.resize(100, 30, 0, 0).expect("a resize");
            resized = true;
        }
    }
    assert!(pty.wait().expect("an exit status").success());
    assert_eq!(term.row_text(Space::Active, 1), "30 100");
}

/// Wait up to two seconds for the terminal's foreground program to be called `name`.
fn foreground_becomes(pty: &Pty, name: &str) -> Option<edom_terminal::Foreground> {
    for _ in 0..200 {
        if let Some(found) = pty.foreground().filter(|found| found.is(name)) {
            return Some(found);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    pty.foreground()
}

/// Start `command` on a pty whose output a thread reads and drops: a session leader that
/// exits waits for what it printed to be read.
fn start(command: Command) -> Pty {
    let pty = Pty::spawn(command, PtySize::cells(80, 24)).expect("a program on a pty");
    let mut reader = pty.reader().expect("a reader");
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        while matches!(reader.read(&mut buf), Ok(n) if n > 0) {}
    });
    pty
}

// spec: platform/processes#R13, platform/terminals#R26
#[test]
fn the_foreground_program_is_named_by_the_kernel() {
    // The program that leads the session is the foreground.
    let mut command = Command::new("/bin/sleep");
    command.arg("5");
    let mut pty = start(command);
    let found = foreground_becomes(&pty, "sleep").expect("a foreground program");
    assert_eq!(found.pid, pty.id());
    assert_eq!(found.name, "sleep");
    assert_eq!(found.file.as_deref(), Some("sleep"));
    pty.kill().expect("a kill");
    let _ = pty.wait();

    // A shell with job control puts a job in the foreground. A program whose file is
    // called `claude` is `claude`: a copy of this test program (signed again so that it
    // may run), which runs `foreground_sleeper`. Not a copy of /bin/sleep: a system
    // program signed again need not run (on CI's macOS 15 it did not, and the shell went on
    // to the second `cat`), where one built here does. `/bin/cat` by its path: the `cat` found on PATH may be a multi-call program
    // (Nix's coreutils, as in the dev shell), whose file and kernel name are `coreutils`.
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("foreground");
    std::fs::create_dir_all(&dir).expect("a directory");
    let link = dir.join("claude");
    let _ = std::fs::remove_file(&link);
    std::fs::copy(std::env::current_exe().expect("this program"), &link).expect("a copy");
    let signed = Command::new("/usr/bin/codesign")
        .args(["-f", "-s", "-"])
        .arg(&link)
        .output()
        .expect("codesign");
    assert!(signed.status.success(), "{signed:?}");
    let mut command = Command::new("/bin/sh");
    command
        .arg("-c")
        .arg(r#"set -m; /bin/cat; "$0" "$@"; /bin/cat"#)
        .arg(&link)
        .arg("--exact")
        .arg(edom_test_support::test_name(
            module_path!(),
            "foreground_sleeper",
        ))
        .args(["--ignored", "--test-threads=1"])
        .env("EDOM_TEST_FOREGROUND_SLEEP", "5");
    let mut pty = start(command);
    let found = foreground_becomes(&pty, "cat").expect("cat in the foreground");
    assert_ne!(found.pid, pty.id(), "cat is a job of its own");
    // End the first cat (C-d): the link's program runs.
    pty.write_all(b"\x04").expect("C-d");
    let found = foreground_becomes(&pty, "claude").expect("a foreground program");
    assert!(found.is("claude"), "{found:?}");
    assert_eq!(found.name, "claude");
    assert_eq!(found.file.as_deref(), Some("claude"));
    pty.kill().expect("a kill");
    let _ = pty.wait();

    // A link is not enough, nor is `exec -a`, which changes only the program's argv[0]
    // (what `ps -c` shows): the kernel keeps the file's name.
    let _ = std::fs::remove_file(&link);
    std::os::unix::fs::symlink("/bin/sleep", &link).expect("a link");
    let mut command = Command::new(&link);
    command.arg("5");
    let mut pty = start(command);
    let found = foreground_becomes(&pty, "sleep").expect("a foreground program");
    assert!(!found.is("claude"), "{found:?}");
    pty.kill().expect("a kill");
    let _ = pty.wait();
    let mut command = Command::new("/bin/sh");
    command.arg("-c").arg("exec -a claude /bin/sleep 5");
    let mut pty = start(command);
    let found = foreground_becomes(&pty, "sleep").expect("a foreground program");
    assert!(!found.is("claude"), "{found:?}");
    pty.kill().expect("a kill");
    let _ = pty.wait();
}

/// The program `the_foreground_program_is_named_by_the_kernel` runs as `claude`: it sleeps
/// for `EDOM_TEST_FOREGROUND_SLEEP` seconds. Does nothing when run any other way.
#[test]
#[ignore = "run by the_foreground_program_is_named_by_the_kernel"]
fn foreground_sleeper() {
    if let Some(secs) = std::env::var("EDOM_TEST_FOREGROUND_SLEEP")
        .ok()
        .and_then(|s| s.parse().ok())
    {
        std::thread::sleep(Duration::from_secs(secs));
    }
}
