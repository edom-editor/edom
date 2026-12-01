//! Terminals whose programs live in the daemon of terminal sessions (TERM-0026 to
//! TERM-0031): the daemon runs on threads of the test, in a temporary directory, never the
//! owner's; the editors are ordinary `Editor`s told where it is. One test kills a second
//! process, an editor of its own, and attaches again from here. Every test stops its
//! daemon and checks that no program it started is left.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_core::{
    BufferId, Editor, EvilState, KeyChord, KeySeq, NamedKey, PtydConfig, SavedSession,
    TerminalClose,
};
use edom_terminal::ptyd::{Client, Server, ServerOptions};

const WAIT: Duration = Duration::from_secs(10);

/// A daemon of the test's own, stopped (and checked) on drop.
struct Daemon {
    dir: PathBuf,
    server: Option<Server>,
}

impl Daemon {
    fn start(name: &str) -> Daemon {
        let dir = std::env::temp_dir().join(format!("ptyd-core-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut options = ServerOptions::new(&dir);
        options.idle_exit = None;
        let server = Server::start(options).expect("a daemon");
        Daemon {
            dir,
            server: Some(server),
        }
    }

    fn config(&self) -> PtydConfig {
        PtydConfig {
            dir: self.dir.clone(),
            // Never started: the daemon runs already.
            daemon: PathBuf::from("/nonexistent/edom-ptyd"),
        }
    }

    fn client(&self) -> Client {
        Client::connect(&self.dir).expect("connected")
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if let Some(server) = self.server.take() {
            let pids = server.pids();
            server.stop();
            drop(server);
            let deadline = Instant::now() + Duration::from_secs(5);
            while pids.iter().any(|pid| alive(*pid)) {
                assert!(Instant::now() < deadline, "left running: {pids:?}");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn alive(pid: u32) -> bool {
    edom_terminal::ptyd::process_exists(pid)
}

/// An editor with evil on whose terminals run `/bin/sh` in the daemon at `dir`.
fn editor(config: &PtydConfig) -> (Editor, Receiver<()>) {
    let mut ed = Editor::new();
    ed.set_evil(true);
    ed.set_terminal_shell("/bin/sh");
    ed.set_ptyd(Some(config.clone()));
    let (wake, woken) = channel();
    ed.set_background_waker(Arc::new(move || {
        let _ = wake.send(());
    }));
    (ed, woken)
}

fn until(ed: &mut Editor, woken: &Receiver<()>, done: impl Fn(&Editor) -> bool) -> bool {
    let started = Instant::now();
    loop {
        ed.poll_background();
        if done(ed) {
            return true;
        }
        if started.elapsed() > WAIT {
            return false;
        }
        let _ = woken.recv_timeout(Duration::from_millis(20));
    }
}

fn text_of(ed: &Editor, buffer: BufferId) -> String {
    ed.buffer(buffer).map(|b| b.text()).unwrap_or_default()
}

fn has_line(ed: &Editor, buffer: BufferId, line: &str) -> bool {
    text_of(ed, buffer).lines().any(|l| l.trim_end() == line)
}

fn type_line(ed: &mut Editor, line: &str) {
    for c in line.chars() {
        ed.handle_key(KeyChord::char(c));
    }
    ed.handle_key(KeyChord::named(NamedKey::Return));
}

fn keys(ed: &mut Editor, keys: &str) {
    for chord in keys.parse::<KeySeq>().unwrap().chords() {
        ed.handle_key(*chord);
    }
}

/// Answer the open prompt.
fn answer(ed: &mut Editor, text: &str) {
    assert!(ed.minibuffer().is_some(), "no prompt: {:?}", ed.message());
    for c in text.chars() {
        ed.handle_key(KeyChord::char(c));
    }
    ed.handle_key(KeyChord::named(NamedKey::Return));
}

/// Open a terminal and wait for its shell to read.
fn terminal(ed: &mut Editor, woken: &Receiver<()>) -> BufferId {
    ed.run_command("terminal-new", None);
    let term = ed.current_buffer();
    assert!(ed.is_terminal(term), "{:?}", ed.message());
    type_line(ed, "echo rea\"\"dy");
    assert!(
        until(ed, woken, |ed| has_line(ed, term, "ready")),
        "{}",
        text_of(ed, term)
    );
    term
}

fn session_running(daemon: &Daemon, id: &str) -> Option<bool> {
    daemon
        .client()
        .list()
        .unwrap()
        .into_iter()
        .find(|s| s.id == id)
        .map(|s| s.exited.is_none())
}

// spec: platform/terminals#R60, platform/terminals#R107
#[test]
fn a_terminal_in_the_daemon_works_as_a_local_one() {
    let daemon = Daemon::start("works");
    let (mut ed, woken) = editor(&daemon.config());
    let term = terminal(&mut ed, &woken);
    let id = ed
        .terminal_session_id(term)
        .expect("in the daemon")
        .to_owned();
    let info = daemon.client().list().unwrap();
    assert_eq!(info.len(), 1);
    assert!(info[0].attached);
    assert!(info[0].meta.contains("base *terminal*"), "{}", info[0].meta);
    // Its environment is the terminal's.
    type_line(&mut ed, "echo \"term=$TERM serial=$EDOM_TERMINAL\"");
    assert!(until(&mut ed, &woken, |ed| has_line(
        ed,
        term,
        "term=xterm-256color serial=1"
    )));
    // The foreground program comes from the daemon (ESC in insert state, TERM-0022).
    let names = ed.terminal_foreground(term);
    assert!(names.iter().any(|n| n == "sh" || n == "bash"), "{names:?}");
    // Normal state works on the scrollback as text.
    keys(&mut ed, "C-c C-n");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    keys(&mut ed, "i");
    // A resize reaches the program.
    ed.set_terminal_size(term, 70, 20);
    type_line(&mut ed, "stty size");
    assert!(until(&mut ed, &woken, |ed| has_line(ed, term, "20 70")));
    // Exiting takes the buffer and the session with it.
    type_line(&mut ed, "exit 4");
    assert!(until(&mut ed, &woken, |ed| !ed.is_terminal(term)));
    let deadline = Instant::now() + WAIT;
    while session_running(&daemon, &id).is_some() {
        assert!(Instant::now() < deadline, "the session stays");
        std::thread::sleep(Duration::from_millis(10));
    }
}

// spec: platform/terminals#R60
#[test]
fn without_the_daemon_terminals_stay_in_edom() {
    let daemon = Daemon::start("local");
    let (mut ed, woken) = editor(&daemon.config());
    ed.set_ptyd(None);
    let term = terminal(&mut ed, &woken);
    assert_eq!(ed.terminal_session_id(term), None);
    assert!(daemon.client().list().unwrap().is_empty());
    assert!(ed.detach_terminal(term).is_err());
    ed.run_command("terminal-kill", None);
    assert!(!ed.is_terminal(term));
}

// spec: platform/terminals#R52
#[test]
fn closing_asks_and_detach_keeps_the_program() {
    let daemon = Daemon::start("close");
    let (mut ed, woken) = editor(&daemon.config());
    ed.set_terminal_close_asks(true);
    ed.set_terminal_close_default(TerminalClose::Detach);
    let term = terminal(&mut ed, &woken);
    let id = ed.terminal_session_id(term).unwrap().to_owned();
    type_line(&mut ed, "echo kep\"\"t");
    assert!(until(&mut ed, &woken, |ed| has_line(ed, term, "kept")));
    ed.run_command("kill-current-buffer", None);
    let prompt = ed.minibuffer().expect("a question").prompt().to_owned();
    assert_eq!(
        prompt,
        "Terminal *terminal*: detach (keep it running) or kill? "
    );
    // RET takes the default, first.
    keys(&mut ed, "RET");
    assert!(!ed.is_terminal(term));
    assert_eq!(session_running(&daemon, &id), Some(true));
    let detached = ed.detached_terminal_sessions();
    assert_eq!(detached.len(), 1);
    assert!(!detached[0].attached);

    // terminal-sessions attaches it again, with what it showed.
    ed.run_command("terminal-sessions", None);
    answer(&mut ed, &id);
    answer(&mut ed, "attach");
    let again = ed.current_buffer();
    assert!(ed.is_terminal(again), "{:?}", ed.message());
    assert_eq!(ed.terminal_session_id(again), Some(id.as_str()));
    assert!(until(&mut ed, &woken, |ed| has_line(ed, again, "kept")));
    assert_eq!(ed.buffer_name(again), Some("*terminal*"));
    type_line(&mut ed, "echo st\"\"ill");
    assert!(until(&mut ed, &woken, |ed| has_line(ed, again, "still")));

    // Killing it this time.
    ed.run_command("kill-current-buffer", None);
    answer(&mut ed, "kill");
    assert!(!ed.is_terminal(again));
    let deadline = Instant::now() + WAIT;
    while session_running(&daemon, &id).is_some() {
        assert!(Instant::now() < deadline, "killed, yet kept");
        std::thread::sleep(Duration::from_millis(10));
    }
}

// spec: platform/terminals#R29, platform/terminals#R45, platform/terminals#R110
#[test]
fn a_notification_while_detached_waits_for_the_owner_and_the_list_says_so() {
    let daemon = Daemon::start("notice");
    let (mut ed, woken) = editor(&daemon.config());
    let term = terminal(&mut ed, &woken);
    let id = ed.terminal_session_id(term).unwrap().to_owned();
    type_line(&mut ed, "sleep 1; printf '\\033]9;build done\\007'");
    ed.run_command("terminal-detach", None);
    let deadline = Instant::now() + WAIT;
    while daemon
        .client()
        .list()
        .unwrap()
        .iter()
        .all(|info| info.notice_at == 0)
    {
        assert!(Instant::now() < deadline, "no notification kept");
        std::thread::sleep(Duration::from_millis(20));
    }
    ed.run_command("terminal-sessions", None);
    let row = ed
        .minibuffer()
        .and_then(|p| p.candidates().iter().find(|c| c.text == id).cloned())
        .expect("listed");
    let annotation = row.annotation.unwrap_or_default();
    assert!(annotation.contains("waiting: build done"), "{annotation}");
    assert!(annotation.contains("active"), "{annotation}");
    ed.abort_prompt();
    let back = ed.attach_terminal_session(&id).unwrap();
    assert!(ed.terminal_waiting(back).is_some());
}

// spec: platform/terminals#R50, platform/terminals#R51
#[test]
fn terminal_kill_and_terminal_detach_do_not_ask() {
    let daemon = Daemon::start("nokask");
    let (mut ed, woken) = editor(&daemon.config());
    ed.set_terminal_close_asks(true);
    let first = terminal(&mut ed, &woken);
    let first_id = ed.terminal_session_id(first).unwrap().to_owned();
    ed.run_command("terminal-detach", None);
    assert!(ed.minibuffer().is_none());
    assert!(!ed.is_terminal(first));
    assert_eq!(session_running(&daemon, &first_id), Some(true));
    let second = terminal(&mut ed, &woken);
    let second_id = ed.terminal_session_id(second).unwrap().to_owned();
    ed.run_command("terminal-kill", None);
    assert!(ed.minibuffer().is_none());
    let deadline = Instant::now() + WAIT;
    while session_running(&daemon, &second_id).is_some() {
        assert!(Instant::now() < deadline, "killed, yet kept");
        std::thread::sleep(Duration::from_millis(10));
    }
    // Without the question, closing does the default: kill unless set.
    ed.set_terminal_close_asks(false);
    let third = terminal(&mut ed, &woken);
    let third_id = ed.terminal_session_id(third).unwrap().to_owned();
    ed.remove_buffer(third).unwrap();
    let deadline = Instant::now() + WAIT;
    while session_running(&daemon, &third_id).is_some() {
        assert!(Instant::now() < deadline, "killed, yet kept");
        std::thread::sleep(Duration::from_millis(10));
    }
    // And terminal-sessions kills what no buffer shows.
    ed.run_command("terminal-sessions", None);
    answer(&mut ed, &first_id);
    answer(&mut ed, "kill");
    let deadline = Instant::now() + WAIT;
    while session_running(&daemon, &first_id).is_some() {
        assert!(Instant::now() < deadline, "killed, yet kept");
        std::thread::sleep(Duration::from_millis(10));
    }
}

// spec: platform/terminals#R114, platform/terminals#R115
#[test]
fn a_restarted_editor_attaches_its_saved_terminals_again() {
    let daemon = Daemon::start("restart");
    let (mut ed, woken) = editor(&daemon.config());
    let term = terminal(&mut ed, &woken);
    let id = ed.terminal_session_id(term).unwrap().to_owned();
    // The directory as a shell reports it (OSC 7); the daemon's terminal keeps it.
    type_line(
        &mut ed,
        "cd /tmp && printf '\\033]7;file://localhost/tmp\\007' && echo \"serial=$EDOM_TERMINAL\"",
    );
    assert!(until(&mut ed, &woken, |ed| has_line(ed, term, "serial=1")));
    // Output that comes while no editor is attached.
    type_line(&mut ed, "sleep 0.5; echo awa\"\"y");
    let saved = ed.session().to_text();
    assert!(saved.contains(&format!("(ptyd \"{id}\")")), "{saved}");
    // Quitting: the editor goes, and with it the connection.
    drop(ed);
    std::thread::sleep(Duration::from_millis(900));
    assert_eq!(session_running(&daemon, &id), Some(true));

    let (mut again, woken) = editor(&daemon.config());
    let notes = again.restore_session(&SavedSession::from_text(&saved).unwrap());
    assert!(notes.is_empty(), "{notes:?}");
    let terms = again.terminals();
    assert_eq!(terms.len(), 1);
    let term = terms[0];
    assert_eq!(again.terminal_session_id(term), Some(id.as_str()));
    assert!(
        until(&mut again, &woken, |ed| has_line(ed, term, "serial=1")
            && has_line(ed, term, "away")),
        "{}",
        text_of(&again, term)
    );
    assert_eq!(
        again.terminal_directory(term).as_deref(),
        Some(Path::new("/tmp"))
    );
    // A new terminal gets a serial of its own.
    let other = terminal(&mut again, &woken);
    type_line(&mut again, "echo \"serial=$EDOM_TERMINAL\"");
    assert!(
        until(&mut again, &woken, |ed| has_line(ed, other, "serial=2")),
        "{}",
        text_of(&again, other)
    );
    // A saved session whose daemon session is gone gets a new shell instead.
    again.run_command("terminal-kill", None);
    drop(again);
    let (mut third, _woken) = editor(&daemon.config());
    daemon.client().kill(&id).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    let notes = third.restore_session(&SavedSession::from_text(&saved).unwrap());
    assert!(notes.is_empty(), "{notes:?}");
    let term = third.terminals()[0];
    assert_ne!(third.terminal_session_id(term), Some(id.as_str()));
    assert!(third.terminal_session_id(term).is_some());
}

// spec: platform/terminals#R112
#[test]
fn sessions_without_a_buffer_are_mentioned_after_a_restore() {
    let daemon = Daemon::start("mention");
    let (mut ed, woken) = editor(&daemon.config());
    let _term = terminal(&mut ed, &woken);
    let saved = ed.session().to_text();
    ed.run_command("terminal-detach", None);
    // A second terminal, not in the saved session.
    let _other = terminal(&mut ed, &woken);
    ed.run_command("terminal-detach", None);
    drop(ed);
    let (mut again, _woken) = editor(&daemon.config());
    let notes = again.restore_session(&SavedSession::from_text(&saved).unwrap());
    assert_eq!(
        notes,
        vec!["1 terminal session runs without a buffer: terminal-sessions (SPC t a) lists them"]
    );
}

// spec: platform/terminals#R86, platform/terminals#R109
// spec: platform/terminals#R163
#[test]
fn a_session_taken_by_another_client_is_let_go_and_kept() {
    let daemon = Daemon::start("taken");
    let (mut ed, woken) = editor(&daemon.config());
    let term = terminal(&mut ed, &woken);
    let id = ed.terminal_session_id(term).unwrap().to_owned();
    let client = daemon.client();
    let attachment = client.attach(&id, 80, 24).unwrap();
    assert!(until(&mut ed, &woken, |ed| text_of(ed, term)
        .contains("[Attached by another client]")));
    assert!(ed.is_terminal(term), "the buffer stays");
    assert_eq!(ed.terminal_session_id(term), None);
    // Closing the buffer now leaves the program to the other client.
    ed.remove_buffer(term).unwrap();
    assert_eq!(session_running(&daemon, &id), Some(true));
    attachment.link.detach();
}

/// The second process of the crash test: an editor with a terminal in the daemon at
/// `EDOM_TEST_PTYD_DIR`, which writes its saved session to `EDOM_TEST_PTYD_OUT` and then
/// waits to be killed. Does nothing when run any other way.
#[test]
#[ignore = "run by an_editor_that_crashes_leaves_its_programs_running"]
fn crash_child() {
    let (Some(dir), Some(out)) = (
        std::env::var_os("EDOM_TEST_PTYD_DIR"),
        std::env::var_os("EDOM_TEST_PTYD_OUT"),
    ) else {
        return;
    };
    let config = PtydConfig {
        dir: dir.into(),
        daemon: PathBuf::from("/nonexistent/edom-ptyd"),
    };
    let (mut ed, woken) = editor(&config);
    let term = terminal(&mut ed, &woken);
    type_line(
        &mut ed,
        "echo befo\"\"re; sleep 1; echo writ\"\"ten while away",
    );
    assert!(until(&mut ed, &woken, |ed| has_line(ed, term, "before")));
    let tmp = PathBuf::from(&out).with_extension("tmp");
    std::fs::write(&tmp, ed.session().to_text()).unwrap();
    std::fs::rename(&tmp, &out).unwrap();
    loop {
        ed.poll_background();
        std::thread::sleep(Duration::from_millis(20));
    }
}

// spec: platform/terminals#R54
#[test]
fn an_editor_that_crashes_leaves_its_programs_running() {
    let daemon = Daemon::start("crash");
    let out = daemon.dir.with_extension("session");
    let _ = std::fs::remove_file(&out);
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            &edom_test_support::test_name(module_path!(), "crash_child"),
        ])
        .args(["--ignored", "--test-threads=1"])
        .env("EDOM_TEST_PTYD_DIR", &daemon.dir)
        .env("EDOM_TEST_PTYD_OUT", &out)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while !out.exists() {
        if Instant::now() > deadline || child.try_wait().unwrap().is_some() {
            let _ = child.kill();
            let _ = child.wait();
            panic!("the other editor never got ready");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    // The crash: no chance to say goodbye.
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(!alive(child.id()));
    let saved = std::fs::read_to_string(&out).unwrap();
    let _ = std::fs::remove_file(&out);

    let (mut ed, woken) = editor(&daemon.config());
    let notes = ed.restore_session(&SavedSession::from_text(&saved).unwrap());
    assert!(notes.is_empty(), "{notes:?}");
    let term = ed.terminals()[0];
    assert!(ed.terminal_session_id(term).is_some());
    assert!(
        until(&mut ed, &woken, |ed| has_line(ed, term, "before")
            && has_line(ed, term, "written while away")),
        "{}",
        text_of(&ed, term)
    );
    // It still takes keys.
    type_line(&mut ed, "echo af\"\"ter");
    assert!(until(&mut ed, &woken, |ed| has_line(ed, term, "after")));
}
