//! Terminals on another machine (TERM-0035 to TERM-0041), with a stand-in for ssh: a
//! shell script set as the editor's ssh, which takes ssh's options and host as ssh would,
//! refuses every host while a "down" file exists (as an unreachable host is refused),
//! writes its process id to a log, and runs the remote command in `sh` as sshd would.
//! The remote command runs this test program as the relay (`relay_child`), carrying the
//! channels to a daemon on threads of the test, in a temporary directory, never the
//! owner's. No real host is reached. Every test stops its daemon and checks that no
//! program or ssh it started is left.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_core::{
    BufferId, Editor, KeyChord, LinkState, NamedKey, SavedSession, TerminalClose, Value,
};
use edom_terminal::ptyd::{Client, Server, ServerOptions};

const WAIT: Duration = Duration::from_secs(15);

/// The far machine: a daemon of the test's own, the ssh stand-in and the relay script.
struct Far {
    dir: PathBuf,
    bin: PathBuf,
    server: Option<Server>,
}

impl Far {
    fn start(name: &str) -> Far {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("ptyr-core-{}-{name}", std::process::id()));
        let bin = dir.with_extension("bin");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&bin);
        let mut options = ServerOptions::new(&dir);
        options.idle_exit = None;
        options.shell = Some("/bin/sh".to_owned());
        let server = Server::start(options).expect("a daemon");
        std::fs::create_dir_all(&bin).unwrap();
        let ssh = format!(
            r#"#!/bin/sh
# Not ssh: what edom's tests run in its place (core/tests/terminal_remote.rs).
# `ssh -G`: the user and port, as ssh prints its configuration (remote-files R9).
if [ "$1" = -G ]; then
  user=$(id -un)
  while [ $# -gt 0 ]; do
    case "$1" in
      -l) user=$2; shift 2 ;;
      *) shift ;;
    esac
  done
  echo "user $user"
  echo "port 22"
  exit 0
fi
while [ $# -gt 0 ]; do
  case "$1" in
    -o|-p|-l|-F|-i|-J|-e) shift 2 ;;
    --) shift; break ;;
    -*) shift ;;
    *) break ;;
  esac
done
host=$1; shift
if [ -e '{down}' ] || [ "${{host#down}}" != "$host" ]; then
  echo "ssh: connect to host $host port 22: Connection refused" >&2
  exit 255
fi
echo $$ >> '{log}'
exec /bin/sh -c "$*"
"#,
            down = bin.join("down").display(),
            log = bin.join("ssh.log").display(),
        );
        let relay = format!(
            "#!/bin/sh\nEDOM_TEST_REMOTE_DIR='{}' exec '{}' --exact {} --ignored \
             --test-threads=1 --nocapture\n",
            dir.display(),
            std::env::current_exe().unwrap().display(),
            edom_test_support::test_name(module_path!(), "relay_child")
        );
        for (name, text) in [("ssh", ssh), ("relay", relay)] {
            let path = bin.join(name);
            std::fs::write(&path, text).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        Far {
            dir,
            bin,
            server: Some(server),
        }
    }

    /// An editor whose terminal-remote reaches this machine.
    fn editor(&self) -> (Editor, Receiver<()>) {
        let mut ed = Editor::new();
        ed.set_evil(true);
        ed.set_terminal_remote_ssh(self.bin.join("ssh"));
        ed.set_terminal_remote_command(self.bin.join("relay").display().to_string());
        let (wake, woken) = channel();
        ed.set_background_waker(Arc::new(move || {
            let _ = wake.send(());
        }));
        (ed, woken)
    }

    fn client(&self) -> Client {
        Client::connect(&self.dir).expect("connected")
    }

    fn down(&self, down: bool) {
        let flag = self.bin.join("down");
        if down {
            std::fs::write(flag, "").unwrap();
        } else {
            let _ = std::fs::remove_file(flag);
        }
    }

    /// The process ids of the ssh stand-ins started, in order.
    fn ssh_pids(&self) -> Vec<u32> {
        std::fs::read_to_string(self.bin.join("ssh.log"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| line.trim().parse().ok())
            .collect()
    }

    /// Kill the latest ssh, as a dropped network ends it.
    fn drop_connection(&self) {
        let pid = *self.ssh_pids().last().expect("an ssh ran");
        let _ = std::process::Command::new("/bin/kill")
            .args(["-9", &pid.to_string()])
            .status();
        let deadline = Instant::now() + Duration::from_secs(5);
        while alive(pid) {
            assert!(Instant::now() < deadline, "ssh {pid} did not go");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Far {
    fn drop(&mut self) {
        let mut pids = self.ssh_pids();
        if let Some(server) = self.server.take() {
            pids.extend(server.pids());
            server.stop();
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while pids.iter().any(|pid| alive(*pid)) {
            if Instant::now() > deadline {
                for pid in pids.iter().filter(|pid| alive(**pid)) {
                    let _ = std::process::Command::new("/bin/kill")
                        .args(["-9", &pid.to_string()])
                        .status();
                }
                panic!("left running: {pids:?}");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = std::fs::remove_dir_all(&self.dir);
        let _ = std::fs::remove_dir_all(&self.bin);
    }
}

fn alive(pid: u32) -> bool {
    edom_terminal::ptyd::process_exists(pid)
}

/// The relay on the far machine, run by the ssh stand-in through the relay script.
#[test]
#[ignore = "run by the stand-in for ssh, not by itself"]
fn relay_child() {
    let Ok(dir) = std::env::var("EDOM_TEST_REMOTE_DIR") else {
        return;
    };
    let _ = edom_terminal::ptyd::mux::relay(
        Path::new(&dir),
        Path::new("/nonexistent/edom-ptyd"),
        None,
        edom_terminal::ptyd::mux::MUX_VERSION,
        Box::new(std::io::stdin()),
        Box::new(std::io::stdout()),
    );
    std::process::exit(0);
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

fn connected(ed: &Editor, buffer: BufferId) -> bool {
    ed.terminal_link_state(buffer) == Some(&LinkState::Connected)
}

/// `terminal-remote HOST`, and wait for its shell.
fn remote_terminal(ed: &mut Editor, woken: &Receiver<()>, host: &str) -> BufferId {
    ed.run_command_with_args("terminal-remote", None, vec![Value::Str(host.into())]);
    let term = ed.current_buffer();
    assert!(ed.is_terminal(term), "{:?}", ed.message());
    assert!(
        until(ed, woken, |ed| connected(ed, term)),
        "{:?}: {}",
        ed.terminal_link_state(term),
        text_of(ed, term)
    );
    type_line(ed, "echo rea\"\"dy");
    assert!(
        until(ed, woken, |ed| has_line(ed, term, "ready")),
        "{}",
        text_of(ed, term)
    );
    term
}

// spec: platform/terminals#R97, platform/terminals#R99
#[test]
fn a_shell_on_another_machine_and_a_second_over_the_same_ssh() {
    let far = Far::start("two");
    let (mut ed, woken) = far.editor();
    let first = remote_terminal(&mut ed, &woken, "devbox");
    assert_eq!(ed.buffer_name(first), Some("*terminal devbox*"));
    assert_eq!(ed.terminal_remote_host(first), Some("devbox"));
    assert_eq!(ed.terminal_remote_history(), ["devbox"]);
    let second = remote_terminal(&mut ed, &woken, "devbox");
    assert_ne!(first, second);
    assert_eq!(far.ssh_pids().len(), 1, "one ssh for the host");
    // Both run in the far daemon.
    let listed = far.client().list().unwrap();
    assert_eq!(listed.len(), 2);
    assert!(listed.iter().all(|info| info.attached));
    // Killing one buffer kills its program there; the other goes on.
    ed.run_command("terminal-kill", None);
    let deadline = Instant::now() + WAIT;
    while far.client().list().unwrap().len() != 1 {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(ed.is_terminal(first));
    drop(ed);
    // The ssh goes with the editor, the program stays.
    let deadline = Instant::now() + WAIT;
    while far.ssh_pids().iter().any(|pid| alive(*pid)) {
        assert!(Instant::now() < deadline, "ssh left running");
        std::thread::sleep(Duration::from_millis(20));
    }
    let left = far.client().list().unwrap();
    assert_eq!(left.len(), 1);
    assert!(!left[0].attached);
}

// spec: platform/terminals#R102, platform/terminals#R103
#[test]
fn a_dropped_connection_shows_disconnected_and_comes_back() {
    let far = Far::start("drop");
    let (mut ed, woken) = far.editor();
    let term = remote_terminal(&mut ed, &woken, "devbox");
    type_line(&mut ed, "sleep 1; echo writ\"\"ten while away");
    far.drop_connection();
    // The mode line says `disconnected` until it is back; reconnecting may be quick.
    assert!(
        until(&mut ed, &woken, |ed| !connected(ed, term)),
        "never noticed"
    );
    assert!(
        matches!(
            ed.terminal_link_state(term),
            Some(LinkState::Disconnected(_))
        ),
        "{:?}",
        ed.terminal_link_state(term)
    );
    assert!(ed.is_terminal(term), "the buffer stays");
    assert!(ed.terminal_exit(term).is_none());
    assert!(
        until(&mut ed, &woken, |ed| connected(ed, term)
            && has_line(ed, term, "written while away")),
        "{:?}: {}",
        ed.terminal_link_state(term),
        text_of(&ed, term)
    );
    assert_eq!(far.ssh_pids().len(), 2);
    type_line(&mut ed, "echo af\"\"ter");
    assert!(until(&mut ed, &woken, |ed| has_line(ed, term, "after")));
}

// spec: platform/terminals#R102, platform/terminals#R103
#[test]
fn an_unreachable_host_says_so_in_its_buffer() {
    let far = Far::start("down");
    let (mut ed, woken) = far.editor();
    ed.run_command_with_args(
        "terminal-remote",
        None,
        vec![Value::Str("down.example".into())],
    );
    let term = ed.current_buffer();
    assert!(ed.is_terminal(term));
    assert!(
        until(&mut ed, &woken, |ed| matches!(
            ed.terminal_link_state(term),
            Some(LinkState::Disconnected(_))
        )),
        "{}",
        text_of(&ed, term)
    );
    let Some(LinkState::Disconnected(why)) = ed.terminal_link_state(term) else {
        unreachable!()
    };
    assert!(why.contains("Connection refused"), "{why}");
    assert!(text_of(&ed, term).contains("Connection refused"));
    assert!(far.ssh_pids().is_empty());
    // A host that is an option is not run at all.
    ed.run_command_with_args("terminal-remote", None, vec![Value::Str("-oX=y".into())]);
    assert!(ed.message().unwrap_or("").contains("Not a host"));
}

// spec: platform/terminals#R104, platform/terminals#R114, platform/terminals#R115
#[test]
fn a_saved_session_reattaches_a_remote_terminal_or_keeps_a_placeholder() {
    let far = Far::start("restore");
    let saved = {
        let (mut ed, woken) = far.editor();
        let term = remote_terminal(&mut ed, &woken, "devbox");
        type_line(&mut ed, "echo befo\"\"re");
        assert!(until(&mut ed, &woken, |ed| has_line(ed, term, "before")));
        ed.session().to_text()
    };
    assert!(saved.contains("(host \"devbox\")"), "{saved}");
    assert!(saved.contains("remote-hosts"), "{saved}");
    let saved = SavedSession::from_text(&saved).unwrap();

    // The host answers: the terminal is attached again with what it showed.
    {
        let (mut ed, woken) = far.editor();
        let notes = ed.restore_session(&saved);
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(ed.terminal_remote_history(), ["devbox"]);
        let term = ed.terminals()[0];
        assert!(
            until(&mut ed, &woken, |ed| connected(ed, term)
                && has_line(ed, term, "before")),
            "{}",
            text_of(&ed, term)
        );
    }

    // It does not: a placeholder says so, and terminal-reconnect brings it back later.
    far.down(true);
    let (mut ed, woken) = far.editor();
    let notes = ed.restore_session(&saved);
    assert!(notes.is_empty(), "{notes:?}");
    let term = ed.terminals()[0];
    assert!(
        until(&mut ed, &woken, |ed| matches!(
            ed.terminal_link_state(term),
            Some(LinkState::Disconnected(_))
        )),
        "{}",
        text_of(&ed, term)
    );
    assert!(text_of(&ed, term).contains("terminal-reconnect"));
    // Still saved as it was, while it is not attached.
    assert!(ed.session().to_text().contains("(host \"devbox\")"));
    far.down(false);
    ed.switch_to_buffer(term).unwrap();
    ed.run_command("terminal-reconnect", None);
    assert!(
        until(&mut ed, &woken, |ed| connected(ed, term)
            && has_line(ed, term, "before")),
        "{:?}: {}",
        ed.terminal_link_state(term),
        text_of(&ed, term)
    );
}

// spec: platform/terminals#R110, platform/terminals#R113
#[test]
fn terminal_sessions_lists_remote_sessions_per_host() {
    let far = Far::start("list");
    let (mut ed, woken) = far.editor();
    let term = remote_terminal(&mut ed, &woken, "devbox");
    let id = ed.terminal_session_id(term).unwrap().to_owned();
    ed.run_command_with_args("terminal-rename", None, vec![Value::Str("work".into())]);
    assert_eq!(ed.buffer_name(term), Some("*work*"));
    ed.set_terminal_close_default(TerminalClose::Detach);
    ed.run_command("terminal-detach", None);
    assert!(!ed.is_terminal(term));
    // An unreachable host in the history says so.
    ed.set_terminal_remote_history(vec!["devbox".into(), "down.example".into()]);
    ed.run_command("terminal-sessions", None);
    let wanted = format!("{id}@devbox");
    assert!(
        until(&mut ed, &woken, |ed| {
            let Some(prompt) = ed.minibuffer() else {
                return false;
            };
            let found = |text: &str| prompt.candidates().iter().find(|c| c.text == text);
            found(&wanted).is_some()
                && found("@down.example")
                    .and_then(|c| c.annotation.as_deref())
                    .is_some_and(|a| a.contains("unreachable"))
        }),
        "{:?}",
        ed.minibuffer().map(|p| p.candidates().to_vec())
    );
    let prompt = ed.minibuffer().unwrap();
    let row = prompt
        .candidates()
        .iter()
        .find(|c| c.text == wanted)
        .unwrap();
    let annotation = row.annotation.as_deref().unwrap();
    assert!(annotation.contains("*work*"), "{annotation}");
    assert!(annotation.contains("active"), "{annotation}");
    // Attach it from the list.
    for c in wanted.chars() {
        ed.handle_key(KeyChord::char(c));
    }
    ed.handle_key(KeyChord::named(NamedKey::Return));
    for c in "attach".chars() {
        ed.handle_key(KeyChord::char(c));
    }
    ed.handle_key(KeyChord::named(NamedKey::Return));
    let back = ed.current_buffer();
    assert!(ed.is_terminal(back), "{:?}", ed.message());
    assert!(
        until(&mut ed, &woken, |ed| connected(ed, back)
            && has_line(ed, back, "ready")),
        "{}",
        text_of(&ed, back)
    );
    assert_eq!(ed.terminal_session_id(back), Some(id.as_str()));
    assert!(ed.buffer_name(back).unwrap().starts_with("*work"));
}

// spec: platform/terminals#R111
#[test]
fn a_notification_while_detached_waits_for_the_owner_on_reattach() {
    let far = Far::start("bell");
    let (mut ed, woken) = far.editor();
    let term = remote_terminal(&mut ed, &woken, "devbox");
    let id = ed.terminal_session_id(term).unwrap().to_owned();
    type_line(
        &mut ed,
        "sleep 1; printf '\\033]777;notify;Claude;needs you\\007'",
    );
    // Detached at once: the keys typed just before still reach the shell, through the
    // relay, before the detach and the end of the ssh that carried them.
    ed.set_terminal_close_default(TerminalClose::Detach);
    ed.run_command("terminal-detach", None);
    let deadline = Instant::now() + WAIT;
    while far
        .client()
        .list()
        .unwrap()
        .iter()
        .all(|info| info.notice_at == 0)
    {
        assert!(
            Instant::now() < deadline,
            "no notification kept: {:?}\n{:?}",
            far.client().list(),
            far.client()
                .attach(&id, 80, 24)
                .map(|a| a.terminal.plain_text())
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let back = ed.attach_remote_terminal_session("devbox", &id).unwrap();
    assert!(
        until(&mut ed, &woken, |ed| connected(ed, back)),
        "{}",
        text_of(&ed, back)
    );
    assert!(ed.terminal_waiting(back).is_some(), "not waiting");
}

/// A host edom can no longer reach is taken out of the list: from its own line in
/// terminal-sessions (`forget`), or by terminal-forget-host (TERM-0048).
// spec: platform/terminals#R106
#[test]
fn an_unreachable_host_is_forgotten_from_the_sessions_list() {
    let far = Far::start("forget");
    let (mut ed, woken) = far.editor();
    ed.set_terminal_remote_history(vec!["down.example".into(), "gone.example".into()]);
    ed.run_command("terminal-sessions", None);
    assert!(
        until(&mut ed, &woken, |ed| ed.minibuffer().is_some_and(|p| p
            .candidates()
            .iter()
            .any(|c| c.text == "@down.example"
                && c.annotation
                    .as_deref()
                    .is_some_and(|a| a.contains("unreachable"))))),
        "{:?}",
        ed.minibuffer().map(|p| p.candidates().to_vec())
    );
    for c in "@down.example".chars() {
        ed.handle_key(KeyChord::char(c));
    }
    ed.handle_key(KeyChord::named(edom_core::NamedKey::Return));
    for c in "forget".chars() {
        ed.handle_key(KeyChord::char(c));
    }
    ed.handle_key(KeyChord::named(edom_core::NamedKey::Return));
    assert_eq!(ed.terminal_remote_history(), ["gone.example".to_owned()]);
    assert_eq!(ed.message(), Some("Forgot down.example"));
    assert!(!ed.session().to_text().contains("down.example"));

    ed.run_command_with_args(
        "terminal-forget-host",
        None,
        vec![Value::Str("gone.example".into())],
    );
    assert!(ed.terminal_remote_history().is_empty());
}

// spec: platform/terminals#R123
#[test]
fn a_remote_terminal_killed_before_its_shell_came_leaves_no_shell_there() {
    let far = Far::start("early");
    let (mut ed, woken) = far.editor();
    ed.run_command_with_args("terminal-remote", None, vec![Value::Str("devbox".into())]);
    let early = ed.current_buffer();
    assert!(ed.is_terminal(early), "{:?}", ed.message());
    // Killed while it connects: the buffer goes at once.
    ed.run_command("terminal-kill", None);
    assert!(!ed.is_terminal(early));
    // A second shell over the same ssh is created after the first one's create.
    let second = remote_terminal(&mut ed, &woken, "devbox");
    // The first one's shell, which nobody saw, is killed there; the second goes on.
    let deadline = Instant::now() + WAIT;
    loop {
        ed.poll_background();
        let listed = far.client().list().unwrap();
        if listed.len() == 1 && listed[0].attached {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "{} sessions left in the far daemon",
            listed.len()
        );
        let _ = woken.recv_timeout(Duration::from_millis(20));
    }
    assert!(ed.is_terminal(second));
}

// spec: platform/remote-files#R177, platform/terminals#R170
#[test]
fn a_remote_terminals_directory_stays_on_its_host() {
    use edom_core::FileName;
    let far = Far::start("osc7");
    let (mut ed, woken) = far.editor();
    let term = remote_terminal(&mut ed, &woken, "devbox");
    // Before any report: the host's home, a remote name, never `~` here.
    let FileName::Remote(home) = ed.default_directory_name(term) else {
        panic!("{:?}", ed.default_directory_name(term));
    };
    assert_eq!(home.host(), "devbox");
    // The shell reports its directory: a path on the host.
    type_line(
        &mut ed,
        "printf '\\033]7;file://devbox/srv/app\\007'; echo on\"\"e",
    );
    assert!(until(&mut ed, &woken, |ed| has_line(ed, term, "one")));
    let dir = ed.default_directory_name(term);
    let FileName::Remote(name) = &dir else {
        panic!("a local directory: {dir:?}");
    };
    assert_eq!(name.host(), "devbox");
    assert_eq!(name.absolute(), Some(Path::new("/srv/app")));
    // A report naming another host is not taken.
    type_line(
        &mut ed,
        "printf '\\033]7;file://other.example/etc\\007'; echo tw\"\"o",
    );
    assert!(until(&mut ed, &woken, |ed| has_line(ed, term, "two")));
    assert_eq!(ed.default_directory_name(term), dir);
    // An empty host or `localhost` is the host's own.
    type_line(
        &mut ed,
        "printf '\\033]7;file:///var/tmp\\007'; echo thr\"\"ee",
    );
    assert!(until(&mut ed, &woken, |ed| has_line(ed, term, "three")));
    let FileName::Remote(name) = ed.default_directory_name(term) else {
        panic!("local");
    };
    assert_eq!(name.absolute(), Some(Path::new("/var/tmp")));
    // What runs from it runs there (R96).
    let run_in = ed.process_directory(term);
    assert!(
        run_in.to_str().unwrap().ends_with("devbox:/var/tmp"),
        "{run_in:?}"
    );
}
