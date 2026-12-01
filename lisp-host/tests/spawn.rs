//! The child-process path: `LispHost::spawn` against `edom-fake-runtime` (this crate's
//! stand-in for Racket), plus one ignored test against the real runtime.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use edom_core::{Editor, KeyChord, KeySeq, Op, TxnSource};
use edom_lisp_host::testing::{self, WakeSignal};
use edom_lisp_host::{
    HostConfig, HostError, InvokeOutcome, LispHost, Session, SessionOutcome, LISP_DEAD,
};

const LONG: Duration = Duration::from_secs(20);

/// A scratch directory used as the repository root; removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        let dir = std::env::temp_dir().join(format!("edom-e-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Scratch(dir.canonicalize().unwrap())
    }

    fn pidfile(&self) -> PathBuf {
        self.0.join("pid")
    }

    /// A config that starts the fake runtime with the given `--init` directives.
    fn config(&self, directives: &[&str]) -> HostConfig {
        let mut config = HostConfig::new(&self.0);
        config.racket = edom_test_support::bin!("edom-fake-runtime");
        config.init_files = vec![PathBuf::from(format!(
            "pidfile:{}",
            self.pidfile().display()
        ))];
        config
            .init_files
            .extend(directives.iter().map(PathBuf::from));
        config.startup_timeout = LONG;
        config.invoke_budget = LONG;
        config
    }

    fn child_pid(&self) -> u32 {
        fs::read_to_string(self.pidfile())
            .expect("the fake runtime wrote its pid")
            .trim()
            .parse()
            .unwrap()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Whether a process with this id exists. A zombie counts as existing, so `false` also means
/// the child was reaped.
fn process_exists(pid: u32) -> bool {
    Command::new("/bin/sh")
        .arg("-c")
        .arg(format!("kill -0 {pid} 2>/dev/null"))
        .status()
        .unwrap()
        .success()
}

fn press(session: &mut Session, keys: &str) -> SessionOutcome {
    let seq: KeySeq = keys.parse().unwrap();
    let mut last = None;
    for chord in seq.chords() {
        last = Some(session.key(*chord));
    }
    last.unwrap()
}

fn type_text(session: &mut Session, text: &str) {
    for c in text.chars() {
        session.key(KeyChord::char(c));
    }
}

fn goto(session: &mut Session, pos: u64) {
    session
        .editor
        .apply_ops(1, &[Op::SetPoint { pos }], TxnSource::User, None)
        .unwrap();
}

fn lisp_outcome(outcome: SessionOutcome) -> InvokeOutcome {
    match outcome {
        SessionOutcome::Lisp { outcome, .. } => outcome,
        other @ SessionOutcome::Core(_) => panic!("expected a Lisp dispatch, got {other:?}"),
    }
}

fn expect_handshake_error(result: Result<LispHost, HostError>, expected: &str) {
    match result {
        Err(HostError::Handshake(why)) => assert!(why.contains(expected), "{why}"),
        other => panic!("expected a handshake error, got {other:?}"),
    }
}

// spec: lisp/runtime#R1, lisp/runtime#R5
#[test]
fn spawn_runs_the_runtime_with_the_documented_command_line_and_reaps_it_on_drop() {
    let scratch = Scratch::new("serve");
    let config = scratch.config(&[]);
    let mut session = Session::with_lisp(&config, edom_core::Editor::new()).unwrap();
    let pid = session.host().unwrap().child_pid().unwrap();
    assert_eq!(pid, scratch.child_pid());
    assert!(process_exists(pid));

    // The fake runtime reports how it was started in a command's doc string.
    let info = session
        .editor
        .command("fake-runtime-info")
        .expect("registered before ready")
        .doc
        .clone();
    let root = scratch.0.display().to_string();
    let line = |prefix: &str| {
        info.lines()
            .find_map(|l| l.strip_prefix(prefix))
            .unwrap_or_else(|| panic!("no {prefix} in {info}"))
            .to_owned()
    };
    assert_eq!(line("EDOM_ROOT="), root);
    // Racket's variables are not passed on; edom's collections are given with -S, and
    // -U leaves the user's out (SEC-0085).
    assert_eq!(line("PLTCOLLECTS="), "");
    let args = line("args=");
    let words: Vec<&str> = args.split(' ').collect();
    assert_eq!(words[..2], ["-U", "-S"]);
    assert_eq!(words[2], format!("{root}/lisp"));
    assert_eq!(words[3], format!("{root}/lisp/runtime/main.rkt"));
    assert_eq!(words[4], "--socket");
    assert_eq!(words[6], "--init");
    assert!(words[7].starts_with("pidfile:"));
    let socket = Path::new(words[5]);
    assert!(socket.as_os_str().len() < 104, "{socket:?}");
    assert!(
        !socket.exists() && !socket.parent().unwrap().exists(),
        "the socket and its directory are removed once the runtime has connected"
    );

    // A Lisp command edits the buffer across the process boundary.
    type_text(&mut session, "hello world");
    goto(&mut session, 0);
    assert_eq!(
        lisp_outcome(press(&mut session, "C-c u")),
        InvokeOutcome::Done
    );
    assert_eq!(session.editor.text(), "HELLO world");
    assert!(session.editor.undo());
    assert_eq!(session.editor.text(), "hello world");

    // A Lisp command that runs Lisp commands through `run-command`: the nested invokes
    // cross the process boundary too, and all of it is one undo step.
    assert_eq!(
        lisp_outcome(press(&mut session, testing::UPCASE_TWO_KEY)),
        InvokeOutcome::Done
    );
    assert_eq!(session.editor.text(), "HELLO WORLD");
    assert!(session.editor.undo());
    assert_eq!(session.editor.text(), "hello world");

    drop(session);
    assert!(!process_exists(pid), "the child outlived its host");
}

/// The runtime's socket from the fake runtime's report of its command line.
fn socket_of(session: &Session) -> PathBuf {
    let info = &session
        .editor
        .command("fake-runtime-info")
        .expect("registered before ready")
        .doc;
    let args = info
        .lines()
        .find_map(|l| l.strip_prefix("args="))
        .expect("the command line");
    // After `-U -S <root>/lisp <main.rkt> --socket` (SEC-0085).
    PathBuf::from(args.split(' ').nth(5).expect("the socket"))
}

/// EN-0010: the runtime is spawned, other work is done while it starts, and the session
/// made afterwards is the one `with_lisp` makes.
// spec: lisp/runtime#R16
#[test]
fn a_runtime_started_early_and_finished_later_serves_as_one_spawned_at_once() {
    let scratch = Scratch::new("early");
    let config = scratch.config(&[]);
    let starting = Session::start_lisp(&config).unwrap();
    // The caller's own startup, while the runtime starts.
    std::thread::sleep(Duration::from_millis(50));
    let mut session = starting.finish(edom_core::Editor::new()).unwrap();
    let pid = session.host().unwrap().child_pid().unwrap();
    assert_eq!(pid, scratch.child_pid());
    let socket = socket_of(&session);
    assert!(
        !socket.exists() && !socket.parent().unwrap().exists(),
        "the socket and its directory are removed once the runtime has connected"
    );
    type_text(&mut session, "hello world");
    goto(&mut session, 0);
    assert_eq!(
        lisp_outcome(press(&mut session, "C-c u")),
        InvokeOutcome::Done
    );
    assert_eq!(session.editor.text(), "HELLO world");
    drop(session);
    assert!(!process_exists(pid), "the child outlived its host");
}

/// A runtime started and never finished (the renderer could not be made) is killed when it
/// is dropped.
// spec: lisp/runtime#R5
#[test]
fn a_runtime_started_and_dropped_before_it_is_finished_is_killed() {
    let scratch = Scratch::new("dropped");
    let config = scratch.config(&[]);
    let starting = Session::start_lisp(&config).unwrap();
    let started = Instant::now();
    while !scratch.pidfile().exists() && started.elapsed() < LONG {
        std::thread::sleep(Duration::from_millis(5));
    }
    let pid = scratch.child_pid();
    assert!(process_exists(pid));
    drop(starting);
    assert!(!process_exists(pid), "the child outlived its start");
}

// spec: lisp/runtime#R4
#[test]
fn a_runtime_that_exits_at_once_fails_fast() {
    let scratch = Scratch::new("exit");
    let config = scratch.config(&["mode:exit"]);
    let mut editor = Editor::new();
    let start = Instant::now();
    let result = LispHost::spawn(&config, &mut editor);
    assert!(
        start.elapsed() < LONG / 2,
        "waited for the startup timeout instead of noticing the exit"
    );
    match result {
        Err(HostError::Exited(status)) => assert_eq!(status.code(), Some(3)),
        other => panic!("expected an exit error, got {other:?}"),
    }
    assert!(!process_exists(scratch.child_pid()));
}

// spec: lisp/runtime#R4
#[test]
fn a_runtime_that_never_connects_times_out_and_is_killed() {
    let scratch = Scratch::new("stall");
    let mut config = scratch.config(&["mode:stall"]);
    config.startup_timeout = Duration::from_secs(1);
    let mut editor = Editor::new();
    let start = Instant::now();
    expect_handshake_error(LispHost::spawn(&config, &mut editor), "did not connect");
    assert!(start.elapsed() < Duration::from_secs(10));
    assert!(!process_exists(scratch.child_pid()));
}

// spec: lisp/runtime#R16
#[test]
fn a_runtime_that_connects_and_says_nothing_times_out_and_is_killed() {
    let scratch = Scratch::new("mute");
    let mut config = scratch.config(&["mode:mute"]);
    config.startup_timeout = Duration::from_secs(1);
    let mut editor = Editor::new();
    expect_handshake_error(
        LispHost::spawn(&config, &mut editor),
        "timed out waiting for hello",
    );
    assert!(!process_exists(scratch.child_pid()));
}

// spec: lisp/runtime#R11
#[test]
fn a_runtime_with_the_wrong_protocol_version_is_rejected_and_killed() {
    let scratch = Scratch::new("version");
    let config = scratch.config(&["mode:bad-version"]);
    let mut editor = Editor::new();
    expect_handshake_error(LispHost::spawn(&config, &mut editor), "protocol 999");
    assert!(!process_exists(scratch.child_pid()));
}

// spec: lisp/runtime#R4
#[test]
fn a_missing_executable_is_a_spawn_error() {
    let scratch = Scratch::new("missing");
    let mut config = scratch.config(&[]);
    config.racket = scratch.0.join("no-such-racket");
    let mut editor = Editor::new();
    assert!(matches!(
        LispHost::spawn(&config, &mut editor),
        Err(HostError::Spawn(_))
    ));
}

/// Pump on each wake-up until the host has noticed that the connection ended.
fn pump_until_dead(session: &mut Session, wake: &WakeSignal) {
    let deadline = Instant::now() + LONG;
    loop {
        session.pump();
        if session.host().unwrap().death_reason().is_some() {
            return;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(wake.wait(remaining), "the host never noticed the close");
    }
}

// spec: lisp/runtime#R5, lisp/runtime#R47, lisp/runtime#R51
#[test]
fn a_killed_runtime_is_noticed_reaped_and_can_be_restarted() {
    let scratch = Scratch::new("restart");
    let config = scratch.config(&[]);
    let mut session = Session::with_lisp(&config, edom_core::Editor::new()).unwrap();
    let (waker, wake) = testing::wake_channel();
    session.host().unwrap().set_waker(waker);
    let old_pid = session.host().unwrap().child_pid().unwrap();
    type_text(&mut session, "hello");

    let killed = Command::new("/bin/sh")
        .arg("-c")
        .arg(format!("kill -9 {old_pid}"))
        .status()
        .unwrap();
    assert!(killed.success());
    pump_until_dead(&mut session, &wake);
    assert!(!session.lisp_alive());
    assert!(!process_exists(old_pid), "the dead child was not reaped");
    let outcome = lisp_outcome(press(&mut session, "C-c u"));
    assert!(matches!(&outcome, InvokeOutcome::Failed(e) if e.kind == LISP_DEAD));
    assert!(session.editor.message().is_some());

    session.restart_lisp(&config).unwrap();
    assert!(session.lisp_alive());
    let new_pid = session.host().unwrap().child_pid().unwrap();
    assert_ne!(new_pid, old_pid);
    // The buffer survived; the new runtime's commands work on it.
    goto(&mut session, 0);
    assert_eq!(
        lisp_outcome(press(&mut session, "C-c u")),
        InvokeOutcome::Done
    );
    assert_eq!(session.editor.text(), "HELLO");

    drop(session);
    assert!(!process_exists(new_pid));
}

/// MTS criterion 2 through the real runtime, the default init and the examples (`C-c u`
/// bound to `upcase-word-at-point`). Needs `racket` on `PATH` (the Nix dev shell provides it).
#[test]
fn real_racket_runtime_upcases_a_word_on_c_c_u() {
    let root = edom_test_support::repo_root!();
    let mut config = HostConfig::new(&root);
    // edom's init and the examples, which bind `C-c u` (decision 0129).
    config.init_files = vec![
        root.join(edom_lisp_host::DEFAULT_INIT),
        root.join(edom_lisp_host::EXAMPLE_INIT),
    ];
    // A wide budget so the result does not depend on Racket's speed; the latency bench
    // measures that separately.
    config.invoke_budget = Duration::from_secs(10);
    let mut session = Session::with_lisp(&config, edom_core::Editor::new())
        .expect("the runtime starts and says ready");
    let (waker, wake) = testing::wake_channel();
    session.host().unwrap().set_waker(waker);

    let description = session
        .editor
        .describe_key(&"C-c u".parse().unwrap())
        .expect("the examples bind C-c u");
    let spec = description.spec.expect("the command is defined");
    assert!(spec.source.file.starts_with("lisp/"), "{}", spec.source);

    type_text(&mut session, "hello world");
    goto(&mut session, 0);
    match lisp_outcome(press(&mut session, "C-c u")) {
        InvokeOutcome::Done => {}
        InvokeOutcome::Background(id) => {
            let completed = testing::pump_until_completed(&mut session, &wake, 1, LONG);
            assert_eq!(completed, vec![(id, Ok(()))]);
        }
        InvokeOutcome::Failed(error) => panic!("C-c u failed: {error}"),
        InvokeOutcome::Prompting(_) => panic!("C-c u does not prompt"),
    }
    let text = session.editor.text();
    assert!(text.starts_with("HELLO"), "{text}");
    assert_eq!(text.to_lowercase(), "hello world");
    assert!(session.editor.undo());
    assert_eq!(session.editor.text(), "hello world");
}

/// The runtime runs in a process group of its own, so that a Control-C in the terminal
/// edom was started from does not reach it (spec/shell/app.md#R111).
// spec: shell/app#R111
#[test]
fn the_runtime_runs_in_a_process_group_of_its_own() {
    let scratch = Scratch::new("group");
    let config = scratch.config(&[]);
    let mut session = Session::with_lisp(&config, edom_core::Editor::new()).unwrap();
    let pid = session.host().unwrap().child_pid().unwrap();
    let group_of = |pid: u32| {
        let out = Command::new("/bin/ps")
            .args(["-o", "pgid=", "-p", &pid.to_string()])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };
    assert_eq!(group_of(pid), pid.to_string());
    assert_ne!(group_of(std::process::id()), pid.to_string());
}

/// A host started over a real runtime says which packages are the owner's before the
/// handshake, through `StartingHost::finish`: the default init's, and no other, not
/// remote control's (spec/security/principals.md D28: R39 checked through the host).
// spec: security/principals#R39, security/principals#R2
#[test]
fn a_started_host_makes_only_its_init_files_the_owners() {
    let scratch = Scratch::new("owners");
    let config = scratch.config(&[]);
    let session = Session::with_lisp(&config, Editor::new()).unwrap();
    assert!(session
        .editor
        .is_owner_package(edom_lisp_host::DEFAULT_INIT));
    for name in [
        "pkg/guarded.rkt",
        "remote-control",
        "(unknown)",
        "fake-peer/init.rkt",
    ] {
        assert!(!session.editor.is_owner_package(name), "{name}");
    }
}

/// The owner's runtime is given no guarded package: a host asked to start one with a
/// `--package` file and no sandbox refuses before spawning anything, and a session with
/// such a file and no sandbox loads it nowhere (spec/security/principals.md#R70).
// spec: security/principals#R70, lisp/runtime#R106
#[test]
fn the_owners_runtime_is_given_no_package() {
    let scratch = Scratch::new("no-package");
    let file = scratch.0.join("pkg.rkt");
    fs::write(
        &file,
        "#lang control\n(define-command pkg-cmd #:effect pure \"Nothing.\" (void))\n",
    )
    .unwrap();
    let mut config = scratch.config(&[]);
    config.packages = vec![file];
    let error = LispHost::start(&config).err().expect("refused");
    assert!(
        error.to_string().contains("loads no guarded package"),
        "{error}"
    );
    let session = Session::with_lisp(&config, Editor::new()).unwrap();
    assert!(session.editor.command("pkg-cmd").is_none());
    assert!(session
        .editor
        .message_log()
        .contains("Guarded packages do not run: this run has no sandbox"));
}
