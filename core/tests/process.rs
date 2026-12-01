//! Long-running child processes: started through the choke point under its capability
//! check, written to, read as they print through the background waker, killed, and
//! reported when they end. With scripted programs and with real ones (`/bin/cat`, `/bin/sh`).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use edom_core::{
    error_kind, Editor, FakePipeReply, FakePiped, MemProcesses, Principal, ProcessCommand,
    ProcessError, ProcessErrorKind, ProcessEvent, ProcessId, ProcessStream, RealProcesses,
};

const TEST_PACKAGE: &str = "tests/process.rkt";
const PROGRAMS: &[&str] = &[
    "cat",
    "/bin/cat",
    "/bin/sh",
    "server",
    "shout",
    "half",
    "nothing",
    "edom-no-such-program",
];

fn lisp() -> Principal {
    Principal::lisp(TEST_PACKAGE, Some("test".to_owned()))
}

/// The test package may run every program these tests start (P-16: a Lisp package runs
/// only what it was granted).
fn grant_test_programs(ed: &mut Editor) {
    for program in PROGRAMS {
        ed.grant(
            edom_core::Grant::new(TEST_PACKAGE, edom_core::GrantKind::Process, *program),
            false,
        );
        // Granted for good, without a file: kept in memory.
        ed.grant(
            edom_core::Grant::new(TEST_PACKAGE, edom_core::GrantKind::Process, *program),
            true,
        );
    }
}

/// An editor whose background waker counts its calls.
fn editor() -> (Editor, Arc<AtomicUsize>) {
    let mut ed = Editor::new();
    // The tests' Lisp packages are the owner's, as a fake peer's are.
    ed.set_every_package_owner_for_tests();
    grant_test_programs(&mut ed);
    let wakes = Arc::new(AtomicUsize::new(0));
    let counter = wakes.clone();
    ed.set_background_waker(Arc::new(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    }));
    (ed, wakes)
}

/// Take events until `done` says enough or ten seconds pass.
fn collect(ed: &mut Editor, mut done: impl FnMut(&[ProcessEvent]) -> bool) -> Vec<ProcessEvent> {
    let mut all = Vec::new();
    let start = Instant::now();
    while !done(&all) {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "timed out with {all:?}"
        );
        all.extend(ed.take_process_events());
        std::thread::sleep(Duration::from_millis(2));
    }
    all
}

fn output_of(events: &[ProcessEvent], process: ProcessId, stream: ProcessStream) -> String {
    events
        .iter()
        .filter_map(|event| match event {
            ProcessEvent::Output {
                process: p,
                stream: s,
                text,
            } if *p == process && *s == stream => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn exit_of(events: &[ProcessEvent], process: ProcessId) -> Option<Option<i32>> {
    events.iter().find_map(|event| match event {
        ProcessEvent::Exit { process: p, code } if *p == process => Some(*code),
        _ => None,
    })
}

// spec: platform/processes#R19, platform/processes#R20, platform/processes#R22
// spec: platform/processes#R23, platform/processes#R24, platform/processes#R25
// spec: platform/processes#R26
#[test]
fn a_scripted_program_is_written_to_and_answers_on_both_streams() {
    let (mut ed, wakes) = editor();
    let processes = Arc::new(MemProcesses::new());
    processes.piped_program("shout", |command| {
        let suffix = command.args.join(" ");
        FakePiped::new(move |input| FakePipeReply {
            stdout: [input.to_ascii_uppercase(), suffix.clone().into_bytes()].concat(),
            stderr: b"heard\n".to_vec(),
            exit: None,
        })
    });
    ed.set_process_runner(processes.clone());
    let command = ProcessCommand::new("shout")
        .arg("!")
        .dir("/work")
        .env("MODE", "loud");
    let id = ed.start_process(&command, &lisp()).unwrap();
    assert!(ed.process_live(id));
    assert_eq!(processes.spawned(), vec![command]);

    ed.process_send(id, b"hello ").unwrap();
    ed.process_send(id, "wörld".as_bytes()).unwrap();
    ed.process_close_input(id).unwrap();
    let events = collect(&mut ed, |events| exit_of(events, id).is_some());
    assert_eq!(
        output_of(&events, id, ProcessStream::Stdout),
        "HELLO !WöRLD!"
    );
    assert_eq!(
        output_of(&events, id, ProcessStream::Stderr),
        "heard\nheard\n"
    );
    // The exit comes last, after all the output.
    assert!(matches!(
        events.last(),
        Some(ProcessEvent::Exit { code: Some(0), .. })
    ));
    assert!(processes.pipe_input_closed(0));
    assert_eq!(processes.pipe_input(0), "hello wörld".as_bytes());
    assert!(wakes.load(Ordering::SeqCst) > 0);
    // Once its end is taken the process is forgotten.
    assert!(!ed.process_live(id));
    assert_eq!(
        ed.process_send(id, b"more").unwrap_err().kind,
        error_kind::UNKNOWN_PROCESS
    );
}

// spec: platform/processes#R27, platform/processes#R33
// spec: platform/processes#R63
#[test]
fn killing_ends_a_process_with_no_status_and_missing_programs_are_reported() {
    let (mut ed, _) = editor();
    let processes = Arc::new(MemProcesses::new());
    processes.piped_program("server", |_| FakePiped {
        start: b"ready\n".to_vec(),
        exit_on_eof: None,
        ..FakePiped::cat()
    });
    ed.set_process_runner(processes.clone());
    let id = ed
        .start_process(&ProcessCommand::new("server"), &lisp())
        .unwrap();
    let events = collect(&mut ed, |events| {
        output_of(events, id, ProcessStream::Stdout) == "ready\n"
    });
    assert_eq!(events.len(), 1);
    // It does not end by itself.
    std::thread::sleep(Duration::from_millis(20));
    assert!(ed.take_process_events().is_empty());
    assert_eq!(processes.running(), 1);
    ed.process_kill(id).unwrap();
    let events = collect(&mut ed, |events| exit_of(events, id).is_some());
    assert_eq!(exit_of(&events, id), Some(None));
    assert_eq!((processes.kills(), processes.running()), (1, 0));

    let missing = ed
        .start_process(&ProcessCommand::new("nothing"), &lisp())
        .unwrap_err();
    assert_eq!(missing.kind, ProcessErrorKind::NotFound);
    assert_eq!(
        edom_core::process_error(&missing).kind,
        error_kind::NO_PROGRAM
    );
}

// spec: platform/processes#R2
// spec: platform/processes#R66
#[test]
fn the_capability_check_sees_every_start_and_can_refuse() {
    let (mut ed, _) = editor();
    let processes = Arc::new(MemProcesses::new());
    processes.piped_program("cat", |_| FakePiped::cat());
    ed.set_process_runner(processes.clone());
    let asked: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = asked.clone();
    ed.set_process_policy(Some(Arc::new(
        move |request: &edom_core::ProcessRequest<'_>| {
            assert_eq!(request.effect, edom_core::Effect::External);
            log.lock()
                .unwrap()
                .push(format!("{} {}", request.principal, request.command.program));
            if matches!(request.principal, Principal::Lisp { .. }) {
                Err(ProcessError::new(ProcessErrorKind::Denied, "no grant"))
            } else {
                Ok(())
            }
        },
    )));
    let refused = ed
        .start_process(&ProcessCommand::new("cat"), &lisp())
        .unwrap_err();
    assert_eq!(refused.kind, ProcessErrorKind::Denied);
    assert_eq!(processes.pipe_count(), 0);
    ed.grants().allow_core("lsp", "cat");
    ed.start_process(&ProcessCommand::new("cat"), &Principal::Core("lsp"))
        .unwrap();
    // A runner set later keeps the check.
    ed.set_process_runner(processes.clone());
    assert!(ed
        .start_process(&ProcessCommand::new("cat"), &lisp())
        .is_err());
    assert_eq!(
        *asked.lock().unwrap(),
        [
            "Lisp command test of package tests/process.rkt cat",
            "the core (lsp) cat",
            "Lisp command test of package tests/process.rkt cat"
        ]
    );
}

// spec: platform/processes#R5, platform/processes#R19
#[test]
fn real_cat_echoes_what_it_is_sent_and_exits_when_its_input_closes() {
    let (mut ed, wakes) = editor();
    ed.set_process_runner(Arc::new(RealProcesses));
    let id = ed
        .start_process(&ProcessCommand::new("/bin/cat"), &lisp())
        .unwrap();
    ed.process_send(id, b"one\n").unwrap();
    let events = collect(&mut ed, |events| {
        output_of(events, id, ProcessStream::Stdout) == "one\n"
    });
    assert!(exit_of(&events, id).is_none());
    // A big write does not hold the editor's thread, though cat cannot take it at once.
    let big = "x".repeat(4 * 1024 * 1024);
    let started = Instant::now();
    ed.process_send(id, big.as_bytes()).unwrap();
    edom_test_support::timing_assert!(
        started.elapsed() < Duration::from_millis(500),
        "the write took {:?}",
        started.elapsed()
    );
    ed.process_close_input(id).unwrap();
    let mut length = 0;
    let events = collect(&mut ed, |events| {
        length = output_of(events, id, ProcessStream::Stdout).len();
        exit_of(events, id).is_some()
    });
    assert_eq!(length, big.len());
    assert_eq!(exit_of(&events, id), Some(Some(0)));
    assert!(wakes.load(Ordering::SeqCst) > 0);
}

// spec: platform/processes#R1, platform/processes#R15
#[test]
// spec: platform/processes#R14
fn real_programs_get_their_directory_environment_and_status() {
    let (mut ed, _) = editor();
    ed.set_process_runner(Arc::new(RealProcesses));
    let command = ProcessCommand::new("/bin/sh")
        .args(["-c", "pwd; echo \"$EDOM_TEST\"; echo oops >&2; exit 7"])
        .dir("/")
        .env("EDOM_TEST", "set");
    let id = ed.start_process(&command, &lisp()).unwrap();
    let events = collect(&mut ed, |events| exit_of(events, id).is_some());
    assert_eq!(output_of(&events, id, ProcessStream::Stdout), "/\nset\n");
    assert_eq!(output_of(&events, id, ProcessStream::Stderr), "oops\n");
    assert_eq!(exit_of(&events, id), Some(Some(7)));

    // Killed: no status, and quickly.
    let id = ed
        .start_process(
            &ProcessCommand::new("/bin/sh").args(["-c", "exec sleep 60"]),
            &lisp(),
        )
        .unwrap();
    let started = Instant::now();
    ed.process_kill(id).unwrap();
    let events = collect(&mut ed, |events| exit_of(events, id).is_some());
    assert_eq!(exit_of(&events, id), Some(None));
    assert!(started.elapsed() < Duration::from_secs(5));

    // Killed, with a program of its own holding its output open: the whole process group
    // goes, so the end still comes at once (spec/platform/processes.md D1).
    let id = ed
        .start_process(
            &ProcessCommand::new("/bin/sh").args(["-c", "sleep 60; echo late"]),
            &lisp(),
        )
        .unwrap();
    std::thread::sleep(Duration::from_millis(100));
    let started = Instant::now();
    ed.process_kill(id).unwrap();
    let events = collect(&mut ed, |events| exit_of(events, id).is_some());
    assert_eq!(exit_of(&events, id), Some(None));
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );

    let missing = ed
        .start_process(&ProcessCommand::new("edom-no-such-program"), &lisp())
        .unwrap_err();
    assert_eq!(missing.kind, ProcessErrorKind::NotFound);
}

// spec: platform/processes#R21
#[test]
fn a_process_that_prints_more_than_is_taken_is_held_back() {
    let (mut ed, _) = editor();
    ed.set_process_runner(Arc::new(RealProcesses));
    // Prints about 8 MiB as fast as it can.
    let id = ed
        .start_process(
            &ProcessCommand::new("/bin/sh").args([
                "-c",
                "i=0; while [ $i -lt 128 ]; do head -c 65536 /dev/zero | tr '\\0' a; i=$((i+1)); done",
            ]),
            &lisp(),
        )
        .unwrap();
    std::thread::sleep(Duration::from_millis(300));
    // Nothing has been taken: the readers stopped near the limit.
    let first = ed.take_process_events();
    let held = output_of(&first, id, ProcessStream::Stdout).len();
    assert!(held <= edom_core::PROCESS_OUTPUT_HELD + 64 * 1024, "{held}");
    let events = collect(&mut ed, |events| exit_of(events, id).is_some());
    let total = held + output_of(&events, id, ProcessStream::Stdout).len();
    assert_eq!(total, 128 * 65536);
}

// spec: platform/processes#R20, platform/processes#R23
#[test]
fn the_last_piece_of_a_stream_wakes_the_editor_and_a_cut_character_is_replaced() {
    let (mut ed, wakes) = editor();
    let processes = Arc::new(MemProcesses::new());
    // Prints the first byte of a two-byte character, and nothing else.
    processes.piped_program("half", |_| FakePiped {
        start: vec![0xC3],
        ..FakePiped::cat()
    });
    ed.set_process_runner(processes.clone());
    let id = ed
        .start_process(&ProcessCommand::new("half"), &lisp())
        .unwrap();
    ed.process_close_input(id).unwrap();
    let events = collect(&mut ed, |events| exit_of(events, id).is_some());
    assert_eq!(output_of(&events, id, ProcessStream::Stdout), "\u{FFFD}");
    // One wake for the piece kept back until the stream ended, one for the exit.
    assert!(wakes.load(Ordering::SeqCst) >= 2, "{wakes:?}");
}

// spec: platform/processes#R25, platform/processes#R26
#[test]
fn sends_fail_once_the_input_is_closed_or_the_program_stopped_reading() {
    let (mut ed, _) = editor();
    ed.set_process_runner(Arc::new(RealProcesses));
    let id = ed
        .start_process(&ProcessCommand::new("/bin/cat"), &lisp())
        .unwrap();
    ed.process_close_input(id).unwrap();
    // Closing again succeeds and does nothing.
    ed.process_close_input(id).unwrap();
    let closed = ed.process_send(id, b"late").unwrap_err();
    assert_eq!(closed.kind, error_kind::PROCESS_FAILED);
    assert_eq!(
        closed.message,
        format!("The input of process {id} is closed")
    );
    collect(&mut ed, |events| exit_of(events, id).is_some());

    // A program that closes its standard input: the send whose write fails is accepted and
    // dropped, and every send after the writer stopped fails.
    let id = ed
        .start_process(
            &ProcessCommand::new("/bin/sh").args(["-c", "exec 0<&-; exec sleep 30"]),
            &lisp(),
        )
        .unwrap();
    let started = Instant::now();
    let refused = loop {
        match ed.process_send(id, b"x\n") {
            Ok(()) => {}
            Err(error) => break error,
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "every send was accepted"
        );
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(refused.kind, error_kind::PROCESS_FAILED);
    assert_eq!(
        refused.message,
        format!("Process {id} does not read its input any more")
    );
    ed.process_kill(id).unwrap();
    let events = collect(&mut ed, |events| exit_of(events, id).is_some());
    assert_eq!(exit_of(&events, id), Some(None));
}

// spec: platform/processes#R17
#[test]
fn process_ids_start_at_one_and_are_never_reused() {
    let (mut ed, _) = editor();
    let processes = Arc::new(MemProcesses::new());
    processes.piped_program("cat", |_| FakePiped::cat());
    ed.set_process_runner(processes.clone());
    let start = |ed: &mut Editor| ed.start_process(&ProcessCommand::new("cat"), &lisp());
    let first = start(&mut ed).unwrap();
    assert_eq!(first, 1);
    // A refused start takes no id.
    assert!(ed
        .start_process(&ProcessCommand::new("nothing"), &lisp())
        .is_err());
    let second = start(&mut ed).unwrap();
    assert_eq!(second, 2);
    ed.process_close_input(first).unwrap();
    collect(&mut ed, |events| exit_of(events, first).is_some());
    assert!(!ed.process_live(first));
    // The first is forgotten; its id is not given again.
    assert_eq!(start(&mut ed).unwrap(), 3);
}

// spec: platform/processes#R52
#[test]
fn the_input_waiting_for_a_process_is_bounded() {
    let (mut ed, _) = editor();
    let processes = Arc::new(MemProcesses::new());
    processes.piped_program("shout", |_| {
        FakePiped::new(move |_| FakePipeReply {
            stdout: Vec::new(),
            stderr: Vec::new(),
            exit: None,
        })
    });
    ed.set_process_runner(processes.clone());
    let id = ed
        .start_process(&ProcessCommand::new("shout"), &lisp())
        .unwrap();
    let too_much = vec![b'x'; 16 * 1024 * 1024 + 1];
    let error = ed.process_send(id, &too_much).unwrap_err();
    assert_eq!(error.kind, error_kind::PROCESS_FAILED);
    assert!(
        error.message.contains("16 MiB of input waiting"),
        "{error:?}"
    );
    // Nothing of it was queued: a small send goes through.
    ed.process_send(id, b"small").unwrap();
    ed.process_kill(id).unwrap();
}

/// A principal other than the owner holds at most 64 live programs; the 65th is refused
/// before anything is asked, and one that ends makes room.
// spec: platform/processes#R53
#[test]
fn a_guarded_package_holds_at_most_64_programs() {
    const GUARDED: &str = "pkg/many.rkt";
    let mut ed = Editor::new();
    ed.set_owner_packages(Vec::<String>::new());
    ed.grant(
        edom_core::Grant::new(GUARDED, edom_core::GrantKind::Process, "cat"),
        true,
    );
    let processes = Arc::new(MemProcesses::new());
    processes.piped_program("cat", |_| FakePiped::cat());
    ed.set_process_runner(processes.clone());
    let who = Principal::lisp(GUARDED, None);
    let ids: Vec<ProcessId> = (0..64)
        .map(|_| ed.start_process(&ProcessCommand::new("cat"), &who).unwrap())
        .collect();
    let refused = ed
        .start_process(&ProcessCommand::new("cat"), &who)
        .unwrap_err();
    assert_eq!(refused.kind, ProcessErrorKind::Failed);
    assert_eq!(refused.message, "pkg/many.rkt already runs 64 programs");
    assert_eq!(
        processes.spawned().len(),
        64,
        "nothing started for the 65th"
    );
    assert!(!ed.grant_question_pending(), "nothing asked");
    // One ends: another may start.
    ed.process_close_input(ids[0]).unwrap();
    let _ = collect(&mut ed, |events| exit_of(events, ids[0]).is_some());
    ed.start_process(&ProcessCommand::new("cat"), &who).unwrap();
}

/// A program on a host whose input the agent stopped taking (its writer fails with what
/// the exec client says, spec/platform/remote-files.md#R191), and whose output ends when
/// it is killed.
struct StoppedInput;

struct StoppedWriter {
    taken: usize,
}

impl std::io::Write for StoppedWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if self.taken > 0 {
            return Err(std::io::Error::other("on devbox stopped taking its input"));
        }
        self.taken += bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct Waits(Arc<(Mutex<bool>, std::sync::Condvar)>);

impl std::io::Read for Waits {
    fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
        let (killed, cond) = &*self.0;
        let mut killed = killed.lock().unwrap();
        while !*killed {
            killed = cond.wait(killed).unwrap();
        }
        Ok(0)
    }
}

struct Killable(Arc<(Mutex<bool>, std::sync::Condvar)>);

impl edom_core::ProcessHandle for Killable {
    fn kill(&self) {
        *self.0 .0.lock().unwrap() = true;
        self.0 .1.notify_all();
    }

    fn wait(&self) -> edom_core::Exit {
        edom_core::Exit {
            code: None,
            stderr: String::new(),
        }
    }
}

impl edom_core::ProcessRunner for StoppedInput {
    fn spawn(&self, command: &ProcessCommand) -> Result<edom_core::Child, ProcessError> {
        Err(ProcessError::new(
            ProcessErrorKind::Failed,
            format!("{} has pipes only here", command.program),
        ))
    }

    fn spawn_piped(&self, _: &ProcessCommand) -> Result<edom_core::PipedChild, ProcessError> {
        let killed = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        Ok(edom_core::PipedChild {
            stdin: Box::new(StoppedWriter { taken: 0 }),
            stdout: Box::new(Waits(killed.clone())),
            stderr: Box::new(Waits(killed.clone())),
            handle: Arc::new(Killable(killed)),
        })
    }
}

/// A program on a host that stopped taking its input: `process-send` says so, naming the
/// program and the host, then and every time after, never succeeding quietly.
// spec: platform/remote-files#R191
#[test]
fn a_send_to_a_program_that_stopped_taking_its_input_fails_and_says_so() {
    let (mut ed, _) = editor();
    ed.set_process_runner(Arc::new(StoppedInput));
    let id = ed
        .start_process(&ProcessCommand::new("server"), &lisp())
        .unwrap();
    ed.process_send(id, b"taken").unwrap();
    // The writer's thread meets the stop; the next send fails, naming it.
    let deadline = Instant::now() + Duration::from_secs(10);
    let error = loop {
        assert!(Instant::now() < deadline, "the stop was never said");
        match ed.process_send(id, b"more") {
            Ok(()) => std::thread::sleep(Duration::from_millis(5)),
            Err(error) => break error,
        }
    };
    assert_eq!(error.kind, error_kind::PROCESS_FAILED);
    assert_eq!(error.message, "server on devbox stopped taking its input");
    let again = ed.process_send(id, b"again").unwrap_err();
    assert_eq!(again.message, error.message);
    ed.process_kill(id).unwrap();
}
