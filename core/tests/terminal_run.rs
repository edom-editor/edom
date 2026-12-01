//! `terminal-run`: a command line run with the shell on a terminal in a trusted directory,
//! so a password prompt (`sudo`) is answered there; an init file defines its own commands
//! with it (`(run-command "terminal-run" "make install" "~/src/thing" "*install*")`).
//! Nothing real is run: the shell is a scripted program of `MemProcesses`, and the home
//! directory is in a `MemFs`.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use edom_core::{
    Editor, FakeReply, FakeTerminal, KeyChord, KeySeq, MemFs, MemProcesses, ProcessCommand,
    ProcessError, ProcessErrorKind, ProcessRequest, Value, NOT_TRUSTED, TERMINAL_ERROR,
};

const HOME: &str = "/home/me";
const PROJECT: &str = "/home/me/src/thing";
const COMMAND: &str = "sudo make install";
const BUFFER: &str = "*install*";

struct Setup {
    ed: Editor,
    woken: Receiver<()>,
    processes: Arc<MemProcesses>,
    started: Arc<Mutex<Vec<ProcessCommand>>>,
}

/// An editor with evil on, a home directory with a project in it, and a shell that asks
/// for a password when it runs a command and exits when it has one.
fn setup() -> Setup {
    let fs = MemFs::new();
    fs.set_home_dir(HOME);
    fs.add_file(format!("{PROJECT}/Makefile"), "install:\n");
    let mut ed = edom_dist::editor();
    ed.set_file_system(Arc::new(fs));
    ed.set_evil(true);
    let (wake, woken) = channel();
    ed.set_background_waker(Arc::new(move || {
        let _ = wake.send(());
    }));
    let processes = Arc::new(MemProcesses::new());
    let started: Arc<Mutex<Vec<ProcessCommand>>> = Arc::default();
    let seen = started.clone();
    processes.pty_program("fake-sh", move |command| {
        seen.lock().unwrap().push(command.clone());
        let mut typed = Vec::new();
        FakeTerminal::new("Password:", move |input| {
            typed.extend_from_slice(input);
            if typed.contains(&b'\r') {
                FakeReply {
                    output: b"\r\nbuilding the system configuration...\r\n".to_vec(),
                    exit: Some(0),
                }
            } else {
                FakeReply::default()
            }
        })
    });
    ed.set_process_runner(processes.clone());
    ed.set_terminal_shell("fake-sh");
    Setup {
        ed,
        woken,
        processes,
        started,
    }
}

fn keys(ed: &mut Editor, seq: &str) {
    for chord in seq.parse::<KeySeq>().unwrap().chords() {
        ed.handle_key(*chord);
    }
}

fn until(setup: &mut Setup, done: impl Fn(&Editor) -> bool) -> bool {
    let started = Instant::now();
    loop {
        setup.ed.poll_background();
        if done(&setup.ed) {
            return true;
        }
        if started.elapsed() > Duration::from_secs(5) {
            return false;
        }
        let _ = setup.woken.recv_timeout(Duration::from_millis(20));
    }
}

fn text(ed: &Editor) -> String {
    ed.buffer(ed.current_buffer()).unwrap().text()
}

/// Run `terminal-run` as an init file's command does, with its three arguments.
fn run(ed: &mut Editor) {
    let args = [COMMAND, "~/src/thing", BUFFER].map(|a| Value::Str(a.to_owned()));
    ed.run_command_with_args("terminal-run", None, args.to_vec());
}

// spec: platform/processes#R43, security/grants-trust#R28
#[test]
fn an_untrusted_directory_runs_nothing_and_the_user_is_asked() {
    let mut s = setup();
    let error = s.ed.terminal_run(COMMAND, Some(PROJECT), None).unwrap_err();
    assert_eq!(error.kind, NOT_TRUSTED);
    assert_eq!(s.processes.tty_count(), 0);
    assert!(s.ed.trust_question_pending());
}

// spec: platform/processes#R40
#[test]
fn without_arguments_it_reads_the_command_line() {
    let mut s = setup();
    s.ed.run_command("terminal-run", None);
    let minibuffer = s.ed.minibuffer().expect("a prompt");
    assert_eq!(minibuffer.prompt(), "Run in terminal: ");
    assert_eq!(s.processes.tty_count(), 0);
}

// spec: platform/processes#R42, platform/processes#R43, platform/processes#R44
// spec: platform/processes#R45, platform/processes#R46, platform/terminals#R46
// spec: platform/terminals#R49
#[test]
fn the_command_runs_on_a_terminal_in_the_directory_and_takes_the_password_there() {
    let mut s = setup();
    s.ed.trust_directory(Path::new(PROJECT), false).unwrap();
    run(&mut s.ed);
    assert_eq!(s.processes.tty_count(), 1, "{:?}", s.ed.message());
    let command = s.started.lock().unwrap()[0].clone();
    assert_eq!(command.program, "fake-sh");
    assert_eq!(command.args, ["-l", "-c", COMMAND]);
    assert_eq!(command.dir.as_deref(), Some(Path::new(PROJECT)));
    assert_eq!(command.code_from, Some(PathBuf::from(PROJECT)));

    let buffer = s.ed.current_buffer();
    assert!(s.ed.is_terminal(buffer));
    assert_eq!(s.ed.buffer_name(buffer), Some(BUFFER));
    assert!(until(&mut s, |ed| text(ed).contains("Password:")));

    // While it runs, running it again shows it rather than starting a second one.
    s.ed.switch_to_buffer(s.ed.buffers()[0]).unwrap();
    run(&mut s.ed);
    assert_eq!(s.ed.current_buffer(), buffer);
    assert_eq!(s.processes.tty_count(), 1);

    // The password goes to the program, which then finishes; its output stays.
    for c in "hunter2".chars() {
        s.ed.handle_key(KeyChord::char(c));
    }
    keys(&mut s.ed, "RET");
    // The writer thread delivers the keys a moment later.
    let started = std::time::Instant::now();
    while s.processes.tty_input(0) != b"hunter2\r"
        && started.elapsed() < std::time::Duration::from_secs(10)
    {
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(s.processes.tty_input(0), b"hunter2\r");
    assert!(until(&mut s, |ed| ed.terminal_exit(buffer).is_some()));
    assert!(text(&s.ed).contains("building the system configuration..."));

    // Once it has finished, running it again starts it again.
    run(&mut s.ed);
    assert_eq!(s.processes.tty_count(), 2, "{:?}", s.ed.message());
}

// spec: platform/processes#R41, platform/processes#R47
#[test]
fn an_empty_command_line_and_a_refused_start_are_terminal_errors() {
    let mut s = setup();
    s.ed.trust_directory(Path::new(PROJECT), false).unwrap();
    let empty = s.ed.terminal_run("  ", Some(PROJECT), None).unwrap_err();
    assert_eq!(empty.kind, TERMINAL_ERROR);
    assert_eq!(empty.message, "terminal-run needs a command line");
    s.ed.set_process_policy(Some(Arc::new(
        |_: &ProcessRequest<'_>| -> Result<(), ProcessError> {
            Err(ProcessError::new(ProcessErrorKind::Denied, "not this one"))
        },
    )));
    let refused = s.ed.terminal_run(COMMAND, Some(PROJECT), None).unwrap_err();
    assert_eq!(refused.kind, TERMINAL_ERROR);
    assert_eq!(refused.message, "not this one");
    assert_eq!(s.processes.tty_count(), 0);
}
