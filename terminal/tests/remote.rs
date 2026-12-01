//! Daemons on another machine (TERM-0035 to TERM-0038), with a stand-in for ssh: a shell
//! script that takes ssh's options and host as ssh would, refuses hosts named `down*` as
//! an unreachable host is refused, and runs the remote command here, in `sh`, as sshd
//! runs it in the remote user's shell. The remote command is the real `edom-ptyd --mux`
//! on a daemon of the test's own. No real host is reached. Every test checks that no
//! process it started is left.
#![cfg(unix)]

use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use edom_terminal::ptyd::remote::{ssh_args, valid_host};
use edom_terminal::ptyd::wire::{read_msg_in, write_msg_in, Msg, SessionInfo, FRAME_LIMIT};
use edom_terminal::ptyd::{self, Client, Pipe, Spec, Transport};
use edom_terminal::{Color, Grid, HistoryLine, Point, Session, SessionOptions, Terminal, Update};

const DAEMON: &str = env!("CARGO_BIN_EXE_edom-ptyd");

fn temp_dir(name: &str) -> PathBuf {
    let base = std::env::temp_dir().join(format!("ptyr-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    base
}

fn alive(pid: u32) -> bool {
    ptyd::process_exists(pid)
}

fn assert_gone(pids: &[u32]) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while pids.iter().any(|pid| alive(*pid)) {
        assert!(
            Instant::now() < deadline,
            "left running: {:?}",
            pids.iter().filter(|pid| alive(**pid)).collect::<Vec<_>>()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The stand-in for ssh.
const FAKE_SSH: &str = r#"#!/bin/sh
# Not ssh: what edom's tests run in its place (terminal/tests/remote.rs).
while [ $# -gt 0 ]; do
  case "$1" in
    -o|-p|-l|-F|-i|-J|-e) shift 2 ;;
    --) shift; break ;;
    -*) shift ;;
    *) break ;;
  esac
done
host=$1; shift
case "$host" in
  down*) echo "ssh: connect to host $host port 22: Connection refused" >&2; exit 255 ;;
esac
exec /bin/sh -c "$*"
"#;

fn write_fake_ssh(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join("ssh");
    std::fs::write(&path, FAKE_SSH).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    path
}

/// A machine to reach: a daemon in a directory of its own, and the ssh processes started
/// to reach it.
struct Remote {
    dir: PathBuf,
    ssh: PathBuf,
    daemon: Client,
    pids: Vec<u32>,
    children: Arc<Mutex<Vec<Arc<Mutex<Child>>>>>,
    starts: Arc<AtomicUsize>,
}

impl Remote {
    fn start(name: &str) -> Remote {
        let dir = temp_dir(name);
        let ssh = write_fake_ssh(&dir.with_extension("bin"));
        let daemon = Client::connect_or_start(&dir, Path::new(DAEMON), None).expect("a daemon");
        let pids = vec![daemon.daemon_pid()];
        Remote {
            dir,
            ssh,
            daemon,
            pids,
            children: Arc::default(),
            starts: Arc::default(),
        }
    }

    /// What edom does: `ssh ARGS` with piped streams, killed when done with.
    fn transport(&self, host: &str) -> Transport {
        self.transport_running(host, &format!("{DAEMON} --dir {}", self.dir.display()))
    }

    /// The same with another remote command.
    fn transport_running(&self, host: &str, command: &str) -> Transport {
        let ssh = self.ssh.clone();
        let args = ssh_args(host, command);
        let children = self.children.clone();
        let starts = self.starts.clone();
        Arc::new(move || {
            starts.fetch_add(1, Ordering::SeqCst);
            let mut child = Command::new(&ssh)
                .args(&args)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()?;
            let stdin = child.stdin.take().expect("piped");
            let stdout = child.stdout.take().expect("piped");
            let stderr = child.stderr.take().expect("piped");
            let child = Arc::new(Mutex::new(child));
            children.lock().unwrap().push(child.clone());
            Ok(Pipe::from_child(
                Box::new(stdout),
                Box::new(stdin),
                Box::new(stderr),
                Box::new(move || {
                    // As edom does: its input ended; it exits, or is killed after a while.
                    let mut child = child.lock().unwrap();
                    let deadline = Instant::now() + Duration::from_secs(2);
                    while child.try_wait().ok().flatten().is_none() {
                        if Instant::now() > deadline {
                            let _ = child.kill();
                            let _ = child.wait();
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                }),
            ))
        })
    }

    fn client(&self, host: &str) -> Client {
        Client::remote(self.transport(host))
    }

    /// Kill the latest ssh, as a dropped network would end it.
    fn drop_connection(&self) {
        let child = self
            .children
            .lock()
            .unwrap()
            .last()
            .cloned()
            .expect("one ran");
        let mut child = child.lock().unwrap();
        let _ = child.kill();
        let _ = child.wait();
    }

    fn ssh_pids(&self) -> Vec<u32> {
        self.children
            .lock()
            .unwrap()
            .iter()
            .map(|child| child.lock().unwrap().id())
            .collect()
    }

    fn create(&mut self, client: &Client, script: &str) -> String {
        let id = client.create(&spec(script)).expect("created");
        let info = self.info(&id).expect("listed");
        self.pids.push(info.pid);
        id
    }

    fn info(&self, id: &str) -> Option<SessionInfo> {
        self.daemon
            .list()
            .expect("a list")
            .into_iter()
            .find(|s| s.id == id)
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        let mut pids = self.ssh_pids();
        for child in self.children.lock().unwrap().iter() {
            let mut child = child.lock().unwrap();
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = self.daemon.shutdown();
        pids.extend(&self.pids);
        assert_gone(&pids);
        let _ = std::fs::remove_dir_all(&self.dir);
        let _ = std::fs::remove_dir_all(self.dir.with_extension("bin"));
    }
}

fn spec(script: &str) -> Spec {
    Spec {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), script.into()],
        dir: Some("/".into()),
        env: vec![
            ("TERM".into(), "xterm-256color".into()),
            ("PATH".into(), "/usr/bin:/bin".into()),
        ],
        cols: 80,
        rows: 24,
        scrollback_lines: 1000,
        terminfo: "xterm-256color".into(),
        colors: None,
        meta: "test".into(),
    }
}

/// An attached session and what the editor would mirror of it.
struct Attached {
    session: Session,
    grid: Grid,
    history: Vec<HistoryLine>,
    exited: Option<Option<i32>>,
    lost: bool,
    info: SessionInfo,
}

impl Attached {
    fn new(client: &Client, id: &str, cols: u16, rows: u16) -> Attached {
        let attachment = client.attach(id, cols, rows).expect("attached");
        let session = Session::start_restored(
            attachment.terminal,
            attachment.io,
            SessionOptions {
                answer: false,
                ..SessionOptions::default()
            },
            None,
        )
        .expect("a session");
        Attached {
            session,
            grid: Grid::default(),
            history: Vec::new(),
            exited: None,
            lost: false,
            info: attachment.info,
        }
    }

    fn apply(&mut self, update: Update) {
        if update.history_reset {
            self.history.clear();
        }
        // A resync that kept the lines it began with (TERM-0049).
        let len = self.history.len();
        self.history
            .truncate(len.saturating_sub(update.history_retract));
        if let Some(keep) = update.history_keep {
            let excess = self.history.len().saturating_sub(keep);
            self.history.drain(..excess);
        }
        self.history.extend(update.history);
        if update.exited.is_some() {
            self.exited = update.exited;
            self.lost = update.lost;
        }
    }

    fn text(&self) -> String {
        self.history
            .iter()
            .map(|line| line.text.clone())
            .chain(self.grid.rows.iter().map(|row| row.line().to_owned()))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn until(&mut self, what: &str, done: impl Fn(&Attached) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            while let Some(update) = self.session.take_update(&mut self.grid) {
                self.apply(update);
            }
            if done(self) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "waited for {what}; the terminal shows:\n{}",
                self.text()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

fn has_line(a: &Attached, line: &str) -> bool {
    a.text().lines().any(|l| l.trim_end() == line)
}

// spec: platform/terminals#R91, platform/terminals#R94
#[test]
fn two_sessions_on_one_host_share_one_ssh() {
    let mut remote = Remote::start("two");
    let client = remote.client("devbox");
    assert!(client.list().unwrap().is_empty());
    let echo = "while read line; do echo \"got $line\"; done";
    let a = remote.create(&client, echo);
    let b = remote.create(&client, echo);
    let mut first = Attached::new(&client, &a, 80, 24);
    let mut second = Attached::new(&client, &b, 80, 24);
    first.session.write(b"one\r".to_vec());
    second.session.write(b"two\r".to_vec());
    first.until("one", |a| has_line(a, "got one"));
    second.until("two", |a| has_line(a, "got two"));
    assert!(!first.text().contains("got two"));
    assert_eq!(remote.starts.load(Ordering::SeqCst), 1, "one ssh for all");
    assert!(client.is_remote() && client.connected());
    assert_eq!(client.version(), ptyd::PROTOCOL_VERSION);
    // Detaching one leaves the other, and the program.
    drop(first);
    second.session.write(b"three\r".to_vec());
    second.until("three", |a| has_line(a, "got three"));
    let info = remote.info(&a).unwrap();
    assert!(!info.attached && info.exited.is_none());
    drop(second);
    drop(client);
    // The ssh went with the client.
    assert_gone(&remote.ssh_pids());
}

// spec: platform/terminals#R53
#[test]
fn a_dropped_connection_is_opened_again_and_nothing_written_meanwhile_is_lost() {
    let mut remote = Remote::start("drop");
    let client = remote.client("devbox");
    let id = remote.create(
        &client,
        "echo started; while read line; do sleep 0.3; echo \"later $line\"; done",
    );
    let mut attached = Attached::new(&client, &id, 80, 24);
    attached.until("the start", |a| has_line(a, "started"));
    attached.session.write(b"x\r".to_vec());
    // The program has it (the terminal echoed it); its answer is written while the
    // connection is down.
    attached.until("the echo", |a| has_line(a, "x"));
    remote.drop_connection();
    attached.until("the loss", |a| a.exited.is_some());
    assert!(attached.lost, "the connection went, not the program");
    assert!(!client.connected());
    assert!(remote.info(&id).unwrap().exited.is_none());
    std::thread::sleep(Duration::from_millis(500));
    let mut again = Attached::new(&client, &id, 80, 24);
    again.until("what came while away", |a| has_line(a, "later x"));
    assert_eq!(remote.starts.load(Ordering::SeqCst), 2);
}

// spec: platform/terminals#R97
#[test]
fn an_unreachable_host_says_why_and_is_not_retried_at_once() {
    let remote = Remote::start("down");
    let client = remote.client("down.example");
    let error = client.list().unwrap_err();
    assert!(error.to_string().contains("Connection refused"), "{error}");
    // Asked again at once: the same answer, without another ssh.
    assert!(client.list().is_err());
    assert_eq!(remote.starts.load(Ordering::SeqCst), 1);
    std::thread::sleep(ptyd::client::RETRY_FLOOR);
    assert!(client.list().is_err());
    assert_eq!(remote.starts.load(Ordering::SeqCst), 2);
}

// spec: platform/terminals#R96
#[test]
fn hosts_that_look_like_options_are_refused() {
    assert!(!valid_host("-oProxyCommand=sh"));
    assert!(valid_host("me@devbox"));
}

// spec: platform/terminals#R82
#[test]
fn an_empty_program_is_the_login_shell_at_home() {
    let mut remote = Remote::start("login");
    let client = remote.client("devbox");
    let spec = Spec {
        program: String::new(),
        args: vec!["-c".into(), "pwd; echo \"[$TERM]\"; read x".into()],
        dir: None,
        env: vec![("TERM".into(), "xterm-256color".into())],
        ..spec("")
    };
    let id = client.create(&spec).unwrap();
    let info = remote.info(&id).unwrap();
    remote.pids.push(info.pid);
    assert!(info.program.starts_with('/'), "{}", info.program);
    let home = std::env::var("HOME").unwrap();
    let mut attached = Attached::new(&client, &id, 80, 24);
    attached.until("home", |a| has_line(a, &home));
    attached.until("the terminal", |a| has_line(a, "[xterm-256color]"));
}

// spec: platform/terminals#R85
#[test]
fn a_bell_and_a_notification_while_detached_are_kept_for_the_next_attach() {
    let mut remote = Remote::start("bell");
    let client = remote.client("devbox");
    let id = remote.create(
        &client,
        "read x; printf 'rang\\007\\n'; printf '\\033]777;notify;Claude;needs you\\007'; read y",
    );
    {
        let mut attached = Attached::new(&client, &id, 80, 24);
        std::thread::sleep(Duration::from_millis(100));
        attached.session.write(b"\r".to_vec());
        // Rung while attached: the editor saw it, the daemon keeps nothing.
        attached.until("the bell", |a| has_line(a, "rang"));
    }
    let info = remote.info(&id).unwrap();
    assert_eq!((info.bell_at, info.notice_at), (0, 0));
    let id2 = remote.create(
        &client,
        "sleep 0.2; printf 'rang\\007\\n'; printf '\\033]777;notify;Claude;needs you\\007'; read y",
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    let info = loop {
        let info = remote.info(&id2).unwrap();
        if info.notice_at > 0 || Instant::now() > deadline {
            break info;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(info.bell_at > 0, "{info:?}");
    assert!(info.notice_at > 0, "{info:?}");
    assert_eq!(info.notice, "Claude: needs you");
    assert!(info.active >= info.started);
    // The next attach is told, and then it is not kept any more.
    let attached = Attached::new(&client, &id2, 80, 24);
    assert!(attached.info.bell_at > 0 && attached.info.notice_at > 0);
    let info = remote.info(&id2).unwrap();
    assert_eq!((info.bell_at, info.notice_at), (0, 0));
}

// spec: platform/terminals#R10
#[test]
fn scrollback_keeps_its_colours_through_a_snapshot_and_an_attach() {
    let mut remote = Remote::start("colours");
    let client = remote.client("devbox");
    let id = remote.create(
        &client,
        "printf '\\033[31mred\\033[0m \\033[48;2;1;2;3mtrue\\033[0m\\n'; \
         i=0; while [ $i -lt 60 ]; do echo line $i; i=$((i+1)); done; read x",
    );
    // The lines are written at once; give them time to be read.
    std::thread::sleep(Duration::from_millis(300));
    let attachment = client.attach(&id, 80, 24).unwrap();
    let terminal: &Terminal = &attachment.terminal;
    assert!(terminal.scrollback_rows() > 0);
    // The red line has scrolled off the screen: it is in the scrollback, with its colours.
    let first = terminal.row_text(edom_terminal::Space::History, 0);
    assert!(first.starts_with("red true"), "{first:?}");
    let red = terminal.cell(Point::screen(0, 0)).unwrap();
    assert_eq!(red.style.fg, Color::Palette(1));
    let true_bg = terminal.cell(Point::screen(4, 0)).unwrap();
    assert_eq!(true_bg.style.bg, Color::Rgb(1, 2, 3));
    drop(attachment);
}

/// A daemon of the test's own, speaking the protocol by hand: it holds back the
/// acknowledgement of a resize until told to.
// spec: platform/terminals#R88
#[test]
fn the_client_takes_its_size_from_the_daemons_acknowledgement() {
    let dir = temp_dir("authority");
    ptyd::private_dir(&dir).unwrap();
    let listener = UnixListener::bind(dir.join(ptyd::SOCKET_NAME)).unwrap();
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let fake = std::thread::spawn(move || {
        // A daemon of version 2: a newer hello is refused for its version, and the
        // client says hello again in 2, without a token.
        let accept_greeted = || loop {
            let (stream, _) = listener.accept().unwrap();
            let (mut reader, mut writer) = (&stream, &stream);
            match read_msg_in(&mut reader, FRAME_LIMIT, 2).unwrap() {
                Some(Msg::Hello { version: 2, .. }) => {
                    write_msg_in(&mut writer, &Msg::Welcome { version: 2, pid: 1 }, 2).unwrap();
                    return stream;
                }
                Some(Msg::Hello { .. }) => {
                    let refused = Msg::Refused {
                        message: "edom-ptyd speaks versions 1 to 2 of its protocol".into(),
                    };
                    write_msg_in(&mut writer, &refused, 2).unwrap();
                }
                other => panic!("{other:?}"),
            }
        };
        // The request connection, then the attached one.
        let _control = accept_greeted();
        let stream = accept_greeted();
        let (mut reader, mut writer) = (&stream, &stream);
        let Some(Msg::Attach {
            cols: 80, rows: 24, ..
        }) = read_msg_in(&mut reader, FRAME_LIMIT, 2).unwrap()
        else {
            panic!("no attach");
        };
        let mut terminal = Terminal::new(80, 24).unwrap();
        let send = |writer: &mut &UnixStream, msg: Msg| write_msg_in(writer, &msg, 2).unwrap();
        send(
            &mut writer,
            Msg::Snapshot {
                info: Box::default(),
                bytes: terminal.snapshot().unwrap(),
            },
        );
        match read_msg_in(&mut reader, FRAME_LIMIT, 2).unwrap() {
            Some(Msg::Resize {
                cols: 100,
                rows: 30,
            }) => {}
            other => panic!("{other:?}"),
        }
        // Written before the daemon resized: 90 columns wrap at 80.
        send(
            &mut writer,
            Msg::Output([b"x".repeat(90), b"\r\n".to_vec()].concat()),
        );
        wait.recv().unwrap();
        send(
            &mut writer,
            Msg::Resized {
                cols: 100,
                rows: 30,
            },
        );
        send(
            &mut writer,
            Msg::Output([b"y".repeat(90), b"\r\n".to_vec()].concat()),
        );
        // Until the client goes.
        let _ = read_msg_in(&mut reader, FRAME_LIMIT, 2);
    });
    let client = Client::connect(&dir).unwrap();
    let mut attached = Attached::new(&client, "s", 80, 24);
    attached.session.resize(100, 30);
    attached.until("the x line", |a| a.text().contains("xxxxx"));
    // Not resized yet: the line wrapped at 80, as the daemon's terminal wrapped it.
    std::thread::sleep(Duration::from_millis(100));
    while let Some(update) = attached.session.take_update(&mut attached.grid) {
        attached.apply(update);
    }
    assert_eq!(attached.grid.cols, 80);
    assert_eq!(attached.grid.rows[0].line().trim_end(), "x".repeat(80));
    go.send(()).unwrap();
    attached.until("the y line", |a| a.text().contains("yyyyy"));
    attached.until("the new size", |a| {
        a.grid.cols == 100 && a.grid.rows.len() == 30
    });
    let y = attached
        .text()
        .lines()
        .find(|l| l.starts_with('y'))
        .unwrap()
        .trim_end()
        .to_owned();
    assert_eq!(y, "y".repeat(90), "written at 100 columns: one row");
    drop(attached);
    drop(client);
    fake.join().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A client older than the token (SEC-0083) cannot show it, and is refused.
// spec: platform/terminals#R66, platform/terminals#R68
#[test]
fn a_client_of_version_1_is_refused() {
    let mut remote = Remote::start("v1");
    let client = remote.client("devbox");
    let _id = remote.create(&client, "read x");
    let stream = UnixStream::connect(remote.dir.join(ptyd::SOCKET_NAME)).unwrap();
    let (mut reader, mut writer) = (&stream, &stream);
    let hello = Msg::Hello {
        version: 1,
        token: String::new(),
    };
    write_msg_in(&mut writer, &hello, 1).unwrap();
    match read_msg_in(&mut reader, FRAME_LIMIT, 1).unwrap() {
        Some(Msg::Refused { message }) => assert!(message.contains("version"), "{message}"),
        other => panic!("{other:?}"),
    }
}

// spec: platform/terminals#R91, platform/terminals#R94
#[test]
fn noise_from_the_remote_shell_before_the_relay_is_skipped() {
    let remote = Remote::start("noise");
    // A login that prints something first, as a chatty .bashrc would.
    let command = format!(
        "echo 'Welcome!'; echo; {DAEMON} --dir {}",
        remote.dir.display()
    );
    let client = Client::remote(remote.transport_running("devbox", &command));
    assert!(client.list().unwrap().is_empty());
    drop(client);
    // No edom-ptyd there: what the remote shell said comes back.
    let missing = Client::remote(remote.transport_running("devbox", "/nonexistent/edom-ptyd"));
    let error = missing.list().unwrap_err();
    assert!(
        error.to_string().contains("/nonexistent/edom-ptyd"),
        "{error}"
    );
}

/// The real relay, `edom-ptyd --dir DIR --mux=2`, as a child of the test, and the editor's
/// end of its mux.
fn relay_child(dir: &Path) -> (Child, ptyd::Mux) {
    let mut child = Command::new(DAEMON)
        .args(["--dir", &dir.display().to_string(), "--mux=2"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let pipe = Pipe {
        reader: Box::new(child.stdout.take().unwrap()),
        writer: Box::new(child.stdin.take().unwrap()),
        close: None,
        describe: None,
    };
    let mux = ptyd::Mux::client(pipe, Duration::from_secs(10)).expect("the relay answers");
    (child, mux)
}

/// Start `script` in `sh` on an exec channel of `mux`, and wait for its process id.
fn exec_program(mux: &ptyd::Mux, dir: &Path, script: &str) -> (ptyd::mux::MuxStream, u32) {
    use edom_terminal::ptyd::exec::{FromAgent, Spawn, ToAgent};
    use edom_terminal::ptyd::files::{read_frame, write_frame};
    let mut channel = mux.open_service(ptyd::mux::SERVICE_EXEC).unwrap();
    let spawn = Spawn {
        program: b"/bin/sh".to_vec(),
        args: vec![b"-c".to_vec(), script.as_bytes().to_vec()],
        dir: dir.as_os_str().as_encoded_bytes().to_vec(),
        set: Vec::new(),
        unset: Vec::new(),
        pty: None,
        stdin: false,
    };
    write_frame(&mut channel, &ToAgent::Spawn(spawn).encode()).unwrap();
    let body = read_frame(&mut channel).unwrap().unwrap();
    let FromAgent::Started { pid } = FromAgent::decode(&body).unwrap() else {
        panic!("not started");
    };
    (channel, pid)
}

fn wait_exit(child: &mut Child, within: Duration) -> Instant {
    let deadline = Instant::now() + within;
    loop {
        if child.try_wait().unwrap().is_some() {
            return Instant::now();
        }
        assert!(Instant::now() < deadline, "the relay did not exit");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The link drops (the relay's standard input ends): it ends every program it runs for
/// the editor before it exits, one that ignores the hangup included, and removes a write's
/// temporary file (remote-files R179, R40, R51).
// spec: platform/remote-files#R179, platform/processes#R86
#[test]
fn the_relay_ends_its_programs_before_it_exits() {
    let remote = Remote::start("relay-ends");
    let work = remote.dir.with_extension("work");
    std::fs::create_dir_all(&work).unwrap();
    let work = std::fs::canonicalize(&work).unwrap();
    let (mut relay, mux) = relay_child(&remote.dir);
    // One that goes with the hangup, one that ignores it and keeps running.
    let (_quiet, quiet) = exec_program(&mux, &work, "exec sleep 60");
    let (_stubborn, stubborn) = exec_program(
        &mux,
        &work,
        &format!(
            "trap 'echo hup >> {0}/hup' HUP; : > {0}/ready; while :; do sleep 0.05; done",
            work.display()
        ),
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while !work.join("ready").exists() {
        assert!(Instant::now() < deadline, "the program did not start");
        std::thread::sleep(Duration::from_millis(10));
    }
    // A write begun and never committed: its temporary file is beside its target.
    let files = mux.open_service(ptyd::mux::SERVICE_FILES).unwrap();
    let files = edom_terminal::ptyd::files_client::FilesClient::start(
        Box::new(files.clone()),
        Box::new(files),
        "devbox",
        Box::new(|_, _| {}),
        Box::new(|_| {}),
    )
    .unwrap();
    let target = work.join("saved.txt");
    let begun = std::thread::scope(|scope| {
        let written = scope.spawn(|| {
            files.write(
                target.as_os_str().as_encoded_bytes(),
                edom_terminal::ptyd::files::WriteMode::Target,
                edom_terminal::ptyd::files::Precondition::None,
                b"text",
                || {
                    // The link drops before the commit.
                    let deadline = Instant::now() + Duration::from_secs(5);
                    while !std::fs::read_dir(&work)
                        .unwrap()
                        .any(|e| e.unwrap().file_name().to_string_lossy().ends_with(".tmp"))
                    {
                        assert!(Instant::now() < deadline, "no temporary file");
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    mux.close();
                },
            )
        });
        written.join().unwrap()
    });
    assert!(begun.is_err());
    let exited = wait_exit(&mut relay, Duration::from_secs(15));
    // Ended before the relay exited: the hangup first, then the kill.
    assert!(!alive(quiet), "the program went on after its relay");
    assert!(!alive(stubborn), "the program went on after its relay");
    assert!(exited.elapsed() < Duration::from_secs(1));
    let hup = std::fs::read_to_string(work.join("hup")).unwrap_or_default();
    assert!(hup.contains("hup"), "no hangup came first");
    let left: Vec<_> = std::fs::read_dir(&work)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".tmp"))
        .collect();
    assert!(left.is_empty(), "left behind: {left:?}");
    assert!(!target.exists());
    let _ = std::fs::remove_dir_all(&work);
}
