//! The daemon of terminal sessions (TERM-0026 to TERM-0033): snapshots of libghostty's
//! state, the real `edom-ptyd` binary in a temporary directory, sessions created,
//! attached, detached and attached again with output in between, resizes, exit statuses,
//! refusals. Every daemon a test starts is stopped by it, and the test checks that no
//! process it started is left.
#![cfg(unix)]

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use edom_terminal::ptyd::wire::{read_msg, write_msg, Msg, FRAME_LIMIT};
use edom_terminal::ptyd::{
    self, Client, Server, ServerOptions, SessionInfo, Spec, StartError, PROTOCOL_VERSION,
};
use edom_terminal::{Grid, HistoryLine, Session, SessionOptions, Terminal, Update};

const DAEMON: &str = env!("CARGO_BIN_EXE_edom-ptyd");

/// A private directory of the test's own, short enough for a socket path.
fn temp_dir(name: &str) -> PathBuf {
    let base = std::env::temp_dir().join(format!("ptyd-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    base
}

fn alive(pid: u32) -> bool {
    rustix::process::Pid::from_raw(pid as i32)
        .is_some_and(|pid| rustix::process::test_kill_process(pid).is_ok())
}

/// Wait until none of `pids` runs; fail the test if one still does after a while.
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

/// The real daemon, started the way the editor starts it; stopped and checked on drop.
struct Daemon {
    dir: PathBuf,
    client: Client,
    pids: Vec<u32>,
}

impl Daemon {
    fn start(name: &str) -> Daemon {
        let dir = temp_dir(name);
        let client = Client::connect_or_start(&dir, Path::new(DAEMON), None).expect("a daemon");
        let pids = vec![client.daemon_pid()];
        Daemon { dir, client, pids }
    }

    fn create(&mut self, script: &str) -> String {
        let id = self.client.create(&spec(script)).expect("created");
        let info = self.info(&id).expect("listed");
        self.pids.push(info.pid);
        id
    }

    fn info(&self, id: &str) -> Option<SessionInfo> {
        self.client
            .list()
            .expect("a list")
            .into_iter()
            .find(|s| s.id == id)
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.client.shutdown();
        assert_gone(&self.pids);
        let _ = std::fs::remove_dir_all(&self.dir);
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

    /// Take updates until `done` holds of the mirror, or fail after a few seconds.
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

// spec: platform/terminals#R10, platform/terminals#R81
#[test]
fn a_snapshot_brings_back_screen_scrollback_title_and_modes() {
    let mut terminal = Terminal::new(40, 5).unwrap();
    terminal.set_continuation_limit(1 << 20).unwrap();
    for i in 0..30 {
        terminal.feed(format!("line {i}\r\n").as_bytes());
    }
    terminal.feed(b"\x1b]2;the title\x07\x1b[?2004h\x1b[31mred\x1b[0m");
    // An escape sequence cut in two by the end of a read.
    terminal.feed(b"\x1b[3");
    let bytes = terminal.snapshot().unwrap();
    let mut restored = Terminal::restore(&bytes).unwrap();
    assert_eq!(restored.size(), (40, 5));
    assert_eq!(restored.title(), "the title");
    assert!(restored.mode(2004, false));
    assert_eq!(restored.scrollback_rows(), terminal.scrollback_rows());
    assert_eq!(restored.plain_text(), terminal.plain_text());
    assert_eq!(restored.cursor(), terminal.cursor());
    // The cut sequence goes on in the restored terminal: `CSI 3 2 m`, green.
    restored.feed(b"2mX");
    terminal.feed(b"2mX");
    assert_eq!(restored.plain_text(), terminal.plain_text());
    let cursor = terminal.cursor();
    let at = edom_terminal::Point::active(cursor.x - 1, u32::from(cursor.y));
    assert_eq!(restored.cell(at), terminal.cell(at));
    assert_eq!(
        terminal.cell(at).map(|c| c.style.fg),
        Some(edom_terminal::Color::Palette(2))
    );
}

/// Not a test of behaviour: what a session's terminal and its snapshot cost, printed for
/// docs/design/measurements.md (`--nocapture`).
#[test]
#[ignore = "a measurement, not a check: run by just test-timing"]
fn memory_of_a_full_scrollback() {
    for (cols, lines) in [(80u16, 1_000usize), (80, 10_000), (200, 10_000)] {
        let mut terminal = Terminal::new(cols, 50).unwrap();
        terminal
            .set_scrollback_limit(lines, edom_terminal::DEFAULT_SCROLLBACK_BYTES)
            .unwrap();
        let line: String = "0123456789abcdefghij".repeat(usize::from(cols) / 20);
        for i in 0..lines + 100 {
            terminal
                .feed(format!("\x1b[3{}m{}\x1b[0m\r\n", i % 8, &line[..line.len() - 1]).as_bytes());
        }
        let started = Instant::now();
        let bytes = terminal.snapshot().unwrap();
        let encode = started.elapsed();
        let started = Instant::now();
        let restored = Terminal::restore(&bytes).unwrap();
        let decode = started.elapsed();
        println!(
            "{cols} columns, {} scrollback rows: terminal {} KiB, snapshot {} KiB, \
             encode {encode:?}, decode {decode:?}, restored {} KiB",
            terminal.scrollback_rows(),
            terminal.memory_bytes() / 1024,
            bytes.len() / 1024,
            restored.memory_bytes() / 1024,
        );
    }
}

// spec: platform/terminals#R87
#[test]
fn output_written_while_detached_is_there_on_attaching_again() {
    let mut daemon = Daemon::start("again");
    let id = daemon.create(
        "printf 'before\\n'; while read line; do printf 'got %s\\n' \"$line\"; \
         [ \"$line\" = away ] && { sleep 0.3; printf 'while away\\n'; }; done",
    );
    let mut first = Attached::new(&daemon.client, &id, 80, 24);
    first.until("before", |a| a.text().contains("before"));
    first.session.write(b"one\r".to_vec());
    first.until("got one", |a| a.text().contains("got one"));
    assert!(daemon.info(&id).unwrap().attached);
    // Away: the program prints while nobody is attached.
    first.session.write(b"away\r".to_vec());
    first.until("got away", |a| a.text().contains("got away"));
    drop(first);
    let deadline = Instant::now() + Duration::from_secs(5);
    while daemon.info(&id).unwrap().attached {
        assert!(Instant::now() < deadline, "still attached");
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(500));
    let mut second = Attached::new(&daemon.client, &id, 80, 24);
    second.until("the whole screen", |a| {
        let text = a.text();
        text.contains("before") && text.contains("got one") && text.contains("while away")
    });
    // And it goes on: input reaches the program, output comes back.
    second.session.write(b"two\r".to_vec());
    second.until("got two", |a| a.text().contains("got two"));
    assert_eq!(second.exited, None);
}

// spec: platform/terminals#R87
#[test]
fn scrollback_comes_back_as_lines() {
    let mut daemon = Daemon::start("scroll");
    let id =
        daemon.create("i=0; while [ $i -lt 200 ]; do echo \"row $i\"; i=$((i+1)); done; exec cat");
    // Nobody attached while it printed.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let mut probe = Attached::new(&daemon.client, &id, 80, 24);
        probe.until("a screen", |a| !a.grid.rows.is_empty());
        if probe.text().contains("row 199") {
            break;
        }
        assert!(Instant::now() < deadline, "never printed: {}", probe.text());
        drop(probe);
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut attached = Attached::new(&daemon.client, &id, 80, 24);
    attached.until("the scrollback", |a| {
        a.history.iter().any(|line| line.text == "row 0") && a.text().contains("row 199")
    });
    let rows: Vec<&str> = attached
        .history
        .iter()
        .map(|line| line.text.as_str())
        .filter(|line| line.starts_with("row "))
        .collect();
    assert_eq!(rows.first(), Some(&"row 0"));
    assert!(rows.windows(2).all(|w| w[0] != w[1]), "no line twice");
}

// spec: platform/terminals#R88
#[test]
fn a_resize_reaches_the_program_and_the_daemon() {
    let mut daemon = Daemon::start("resize");
    let id = daemon.create("trap 'stty size' WINCH; stty size; while :; do sleep 0.05; done");
    let mut attached = Attached::new(&daemon.client, &id, 80, 24);
    attached.until("the first size", |a| a.text().contains("24 80"));
    attached.session.resize(100, 30);
    attached.until("the new size", |a| a.text().contains("30 100"));
    let info = daemon.info(&id).unwrap();
    assert_eq!((info.cols, info.rows), (100, 30));
    drop(attached);
    // Attaching at another size resizes before the snapshot.
    let mut again = Attached::new(&daemon.client, &id, 60, 20);
    assert_eq!(again.session.size(), (60, 20));
    again.until("the third size", |a| a.text().contains("20 60"));
}

// spec: platform/terminals#R84
// spec: platform/terminals#R144
#[test]
fn exit_statuses_reach_the_client_and_ended_sessions_wait_to_be_seen() {
    let mut daemon = Daemon::start("exit");
    // Attached when it exits.
    let id = daemon.create("read line; exit 7");
    let mut attached = Attached::new(&daemon.client, &id, 80, 24);
    attached.session.write(b"\r".to_vec());
    attached.until("the exit", |a| a.exited.is_some());
    assert_eq!(attached.exited, Some(Some(7)));
    assert!(!attached.lost);
    let deadline = Instant::now() + Duration::from_secs(5);
    while daemon.info(&id).is_some() {
        assert!(Instant::now() < deadline, "a seen exit is kept");
        std::thread::sleep(Duration::from_millis(5));
    }
    // Detached when it exits: kept, with its last screen, until a client attaches.
    let id = daemon.create("echo goodbye; exit 3");
    let deadline = Instant::now() + Duration::from_secs(5);
    while daemon.info(&id).and_then(|s| s.exited).is_none() {
        assert!(Instant::now() < deadline, "never exited");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(daemon.info(&id).unwrap().exited, Some(Some(3)));
    let mut late = Attached::new(&daemon.client, &id, 80, 24);
    late.until("the exit", |a| a.exited.is_some());
    assert!(late.text().contains("goodbye"));
    assert_eq!(late.exited, Some(Some(3)));
    assert!(daemon.info(&id).is_none(), "seen, then gone");
}

// spec: platform/terminals#R78, platform/terminals#R84, platform/terminals#R89
// spec: platform/terminals#R144, platform/terminals#R147
#[test]
fn killing_a_session_stops_its_program() {
    let mut daemon = Daemon::start("kill");
    let id = daemon.create("while :; do sleep 1; done");
    let pid = daemon.info(&id).unwrap().pid;
    assert!(alive(pid));
    daemon.client.kill(&id).unwrap();
    assert_gone(&[pid]);
    let deadline = Instant::now() + Duration::from_secs(5);
    while daemon.info(&id).is_some() {
        assert!(Instant::now() < deadline, "a killed session is kept");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(daemon.client.kill("nonesuch").is_err());
    // An attached client's own stop.
    let id = daemon.create("while :; do sleep 1; done");
    let mut attached = Attached::new(&daemon.client, &id, 80, 24);
    attached.session.kill();
    attached.until("the end", |a| a.exited.is_some());
    assert!(!attached.lost);
}

// spec: platform/terminals#R86
// spec: platform/terminals#R144
#[test]
fn a_second_client_takes_the_session_and_the_first_is_told() {
    let mut daemon = Daemon::start("steal");
    let id = daemon.create("exec cat");
    let mut first = Attached::new(&daemon.client, &id, 80, 24);
    let mut second = Attached::new(&daemon.client, &id, 80, 24);
    first.until("let go", |a| a.exited.is_some());
    assert!(first.lost, "the program still runs");
    second.session.write(b"hello\r".to_vec());
    second.until("the echo", |a| a.text().contains("hello"));
}

// spec: platform/terminals#R26, platform/terminals#R78
#[test]
fn the_foreground_program_is_named() {
    let mut daemon = Daemon::start("fg");
    let id = daemon.create("exec sleep 30");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let names = daemon
            .client
            .foreground(&id, Duration::from_secs(1))
            .unwrap();
        if names.iter().any(|n| n == "sleep") {
            break;
        }
        assert!(Instant::now() < deadline, "{names:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
    daemon.client.set_meta(&id, "name=x").unwrap();
    assert_eq!(daemon.info(&id).unwrap().meta, "name=x");
}

// spec: platform/terminals#R62
#[test]
fn a_second_daemon_on_the_same_directory_gives_way() {
    let daemon = Daemon::start("twice");
    match Server::start(ServerOptions::new(&daemon.dir)) {
        Err(StartError::Running) => {}
        other => panic!("{:?}", other.map(|_| ())),
    }
    // The binary exits at once, with success.
    let status = Command::new(DAEMON)
        .arg("--dir")
        .arg(&daemon.dir)
        .status()
        .unwrap();
    assert!(status.success());
    // And the first still answers.
    assert!(daemon.client.list().unwrap().is_empty());
}

// spec: platform/terminals#R64, platform/terminals#R66, platform/terminals#R68
// spec: platform/terminals#R117
// spec: platform/terminals#R124
#[test]
fn another_user_and_another_version_are_refused() {
    let dir = temp_dir("refuse");
    let mut options = ServerOptions::new(&dir);
    options.uid = options.uid.wrapping_add(1);
    options.idle_exit = None;
    let server = Server::start(options).unwrap();
    match Client::connect(&dir) {
        Err(error) => assert!(error.to_string().contains("own user"), "{error}"),
        Ok(_) => panic!("connected as someone else"),
    }
    drop(server);
    let mut options = ServerOptions::new(&dir);
    options.idle_exit = None;
    // The lock goes with the first server; a child that another test forks meanwhile
    // holds a copy of its descriptor until it runs its program.
    let deadline = Instant::now() + Duration::from_secs(2);
    let server = loop {
        match Server::start(options.clone()) {
            Ok(server) => break server,
            Err(StartError::Running) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("{error}"),
        }
    };
    let stream = UnixStream::connect(server.socket()).unwrap();
    let (mut reader, mut writer) = (&stream, &stream);
    write_msg(
        &mut writer,
        &Msg::Hello {
            version: 99,
            token: String::new(),
        },
    )
    .unwrap();
    match read_msg(&mut reader, FRAME_LIMIT).unwrap() {
        Some(Msg::Refused { message }) => assert!(message.contains("version"), "{message}"),
        other => panic!("{other:?}"),
    }
    // Something that is not a client at all.
    let mut stream = UnixStream::connect(server.socket()).unwrap();
    stream.write_all(b"\0\0\0\x05hello").unwrap();
    let mut answer = Vec::new();
    let _ = stream.read_to_end(&mut answer);
    let msg = read_msg(&mut answer.as_slice(), FRAME_LIMIT).unwrap();
    assert!(matches!(msg, Some(Msg::Refused { .. })), "{msg:?}");
    drop(server);
    let _ = std::fs::remove_dir_all(&dir);
}

/// SEC-0083: being the daemon's user is not enough; the hello must carry the token the
/// daemon wrote beside its socket, which only its user may read.
// spec: platform/terminals#R63, platform/terminals#R66, platform/terminals#R68
// spec: platform/terminals#R118
// spec: platform/terminals#R125, platform/terminals#R164
#[test]
fn a_hello_without_the_daemons_token_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir("token");
    let mut options = ServerOptions::new(&dir);
    options.idle_exit = None;
    let server = Server::start(options).unwrap();
    let token_file = dir.join(ptyd::TOKEN_NAME);
    let mode = std::fs::metadata(&token_file).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let token = ptyd::read_token(&dir).unwrap();
    assert_eq!(token.len(), 64);
    let hello = |token: &str, version: u16| {
        let stream = UnixStream::connect(server.socket()).unwrap();
        let (mut reader, mut writer) = (&stream, &stream);
        let msg = Msg::Hello {
            version,
            token: token.to_owned(),
        };
        let _ = edom_terminal::ptyd::wire::write_msg_in(&mut writer, &msg, version);
        edom_terminal::ptyd::wire::read_msg_in(&mut reader, FRAME_LIMIT, version).unwrap()
    };
    for wrong in ["", "0000", &"f".repeat(64)] {
        match hello(wrong, PROTOCOL_VERSION) {
            Some(Msg::Refused { message }) => assert!(message.contains("token"), "{message}"),
            other => panic!("answered without the token: {other:?}"),
        }
    }
    // An older client cannot show it.
    match hello("", 2) {
        Some(Msg::Refused { .. }) => {}
        other => panic!("answered an old hello: {other:?}"),
    }
    match hello(&token, PROTOCOL_VERSION) {
        Some(Msg::Welcome { .. }) => {}
        other => panic!("{other:?}"),
    }
    // The client reads it and is answered.
    let client = Client::connect(&dir).unwrap();
    assert!(client.list().unwrap().is_empty());
    drop(client);
    drop(server);
    let _ = std::fs::remove_dir_all(&dir);
}

// spec: platform/terminals#R61, platform/terminals#R117
#[test]
fn a_directory_others_may_enter_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir("open");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(matches!(
        Server::start(ServerOptions::new(&dir)),
        Err(StartError::Io(_))
    ));
    assert!(Client::connect(&dir).is_err());
    assert!(Client::connect_or_start(&dir, Path::new(DAEMON), None).is_err());
    let link = temp_dir("link");
    std::os::unix::fs::symlink(&dir, &link).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(ptyd::check_private(&dir).is_ok());
    assert!(
        ptyd::check_private(&link).is_err(),
        "a link is not followed"
    );
    let _ = std::fs::remove_file(&link);
    let _ = std::fs::remove_dir_all(&dir);
}

// spec: platform/terminals#R69, platform/terminals#R90
#[test]
fn the_stdio_relay_carries_a_connection() {
    let daemon = Daemon::start("stdio");
    let mut relay = Command::new(DAEMON)
        .arg("--dir")
        .arg(&daemon.dir)
        .arg("--stdio")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = relay.stdin.take().unwrap();
    let mut output = relay.stdout.take().unwrap();
    write_msg(
        &mut input,
        // The relay puts in the daemon's token.
        &Msg::Hello {
            version: PROTOCOL_VERSION,
            token: String::new(),
        },
    )
    .unwrap();
    match read_msg(&mut output, FRAME_LIMIT).unwrap() {
        Some(Msg::Welcome { pid, .. }) => assert_eq!(pid, daemon.client.daemon_pid()),
        other => panic!("{other:?}"),
    }
    write_msg(&mut input, &Msg::List).unwrap();
    assert_eq!(
        read_msg(&mut output, FRAME_LIMIT).unwrap(),
        Some(Msg::Sessions(Vec::new()))
    );
    drop(input);
    assert!(relay.wait().unwrap().success());
}

// spec: platform/terminals#R70, platform/terminals#R72, platform/terminals#R122
#[test]
fn an_idle_daemon_exits_by_itself() {
    let dir = temp_dir("idle");
    let client =
        Client::connect_or_start(&dir, Path::new(DAEMON), Some(Duration::from_millis(200)))
            .unwrap();
    let pid = client.daemon_pid();
    let id = client.create(&spec("exit 0")).unwrap();
    let _ = id;
    drop(client);
    assert_gone(&[pid]);
    assert!(!dir.join(ptyd::SOCKET_NAME).exists());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A daemon from before the token (protocol 2) cannot decode a hello that carries one and
/// refuses it as "not a hello". The client tries the older version and is welcomed, so an
/// edom built since still reaches the sessions an older daemon holds (TERM-0047).
// spec: platform/terminals#R119
#[test]
fn a_daemon_from_before_the_token_is_reached_in_its_own_version() {
    use edom_terminal::ptyd::wire::{read_msg_in, write_msg_in, TOKEN_VERSION};
    use std::os::unix::net::UnixListener;
    let dir = temp_dir("old-daemon");
    ptyd::private_dir(&dir).unwrap();
    let listener = UnixListener::bind(dir.join(ptyd::SOCKET_NAME)).unwrap();
    let old = std::thread::spawn(move || {
        let mut versions = Vec::new();
        // The hellos of versions 4 and 3 carry the token; the old daemon refuses both.
        for stream in listener.incoming().take(3) {
            let stream = stream.unwrap();
            let (mut reader, mut writer) = (&stream, &stream);
            // As the old daemon did: a frame of exactly tag, magic and version, or no hello.
            let mut len = [0u8; 4];
            reader.read_exact(&mut len).unwrap();
            let mut body = vec![0u8; u32::from_be_bytes(len) as usize];
            reader.read_exact(&mut body).unwrap();
            if body.len() != 7 {
                versions.push(None);
                let refusal = Msg::Refused {
                    message: "not a hello".into(),
                };
                write_msg_in(&mut writer, &refusal, 2).unwrap();
                continue;
            }
            let version = u16::from_le_bytes([body[5], body[6]]);
            versions.push(Some(version));
            write_msg_in(&mut writer, &Msg::Welcome { version, pid: 4242 }, version).unwrap();
            if let Ok(Some(Msg::List)) = read_msg_in(&mut reader, FRAME_LIMIT, version) {
                write_msg_in(&mut writer, &Msg::Sessions(Vec::new()), version).unwrap();
            }
        }
        versions
    });
    let client = Client::connect(&dir).unwrap();
    assert!(client.version() < TOKEN_VERSION, "{}", client.version());
    assert_eq!(client.daemon_pid(), 4242);
    assert!(client.list().unwrap().is_empty());
    drop(client);
    let versions = old.join().unwrap();
    assert_eq!(versions[0], None, "the version 4 hello was refused");
    assert_eq!(versions[1], None, "the version 3 hello was refused");
    assert_eq!(versions[2], Some(2));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The daemon's socket is 0600 and nothing else is left beside it; its token is read only
/// from a private file of this user's, never through a link or from one others may read.
#[test]
// spec: platform/terminals#R64, platform/terminals#R118
// spec: platform/terminals#R138
fn the_socket_is_private_and_the_token_is_read_only_from_a_private_file() {
    use std::os::unix::fs::PermissionsExt;
    let daemon = Daemon::start("private");
    let socket = daemon.dir.join(ptyd::SOCKET_NAME);
    let mode = std::fs::symlink_metadata(&socket)
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
    let token = ptyd::read_token(&daemon.dir).unwrap();
    assert!(!token.is_empty());

    let other = temp_dir("token");
    std::fs::create_dir_all(&other).unwrap();
    let file = other.join(ptyd::TOKEN_NAME);
    assert!(ptyd::read_token(&other).is_err(), "none");
    std::fs::write(&file, "t\n").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    let refused = ptyd::read_token(&other).unwrap_err();
    assert!(refused.to_string().contains("not private"), "{refused}");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(ptyd::read_token(&other).unwrap(), "t");
    // A link to a private file is not followed.
    std::fs::remove_file(&file).unwrap();
    let elsewhere = other.join("elsewhere");
    std::fs::write(&elsewhere, "t\n").unwrap();
    std::fs::set_permissions(&elsewhere, std::fs::Permissions::from_mode(0o600)).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &file).unwrap();
    assert!(ptyd::read_token(&other).is_err());
    // The open file is what is checked and read, and at most 4096 bytes of it (R138).
    std::fs::remove_file(&file).unwrap();
    std::fs::write(&file, "t".repeat(5000)).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    let long = ptyd::read_token(&other).unwrap_err();
    assert!(long.to_string().contains("longer than a token"), "{long}");
    let _ = std::fs::remove_dir_all(&other);
}

/// What the relays connect with before sending the token: the client's checks (R117), so
/// the token never goes to a socket that is not the daemon's.
// spec: platform/terminals#R139
#[test]
fn the_relays_connect_only_to_a_checked_socket() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir("relay-check");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    // A plain file where the socket should be.
    std::fs::write(dir.join(ptyd::SOCKET_NAME), "").unwrap();
    let refused = ptyd::connect_checked(&dir).unwrap_err();
    assert!(
        refused.to_string().contains("not this user's socket"),
        "{refused}"
    );
    std::fs::remove_file(dir.join(ptyd::SOCKET_NAME)).unwrap();
    let _listener = std::os::unix::net::UnixListener::bind(dir.join(ptyd::SOCKET_NAME)).unwrap();
    assert!(ptyd::connect_checked(&dir).is_ok());
    // A directory others may enter.
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let refused = ptyd::connect_checked(&dir).unwrap_err();
    assert!(refused.to_string().contains("not private"), "{refused}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A program in the daemon that reads a password with echo off: a client of version 4 is
/// told so when it starts, and told again when echo comes back with no output after it
/// (the daemon looks every 100 ms while a client is attached).
// spec: platform/terminals#R173
#[test]
fn the_daemon_tells_its_client_when_a_password_is_read() {
    let mut daemon = Daemon::start("secret");
    let id = daemon.create("stty -echo; echo ready; read x; stty echo; sleep 30");
    let mut attached = Attached::new(&daemon.client, &id, 80, 24);
    attached.until("ready", |a| a.text().contains("ready"));
    let wait = |what: &str, want: bool| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while attached.session.reads_secret() != want {
            assert!(Instant::now() < deadline, "{what} was not told");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    wait("echo off", true);
    attached.session.write(b"not-a-real-secret\n".to_vec());
    wait("echo back", false);
}

/// A link to the daemon that ends while a password is read knows nothing of it any more:
/// the client stops reporting the last `Secret` it was told (spec/platform/terminals.md
/// D40).
// spec: platform/terminals#R174
#[test]
fn a_lost_link_stops_reporting_a_password_read() {
    let mut daemon = Daemon::start("secret-lost");
    let id = daemon.create("stty -echo; echo ready; read x; sleep 30");
    let mut attached = Attached::new(&daemon.client, &id, 80, 24);
    attached.until("ready", |a| a.text().contains("ready"));
    let deadline = Instant::now() + Duration::from_secs(10);
    while !attached.session.reads_secret() {
        assert!(Instant::now() < deadline, "echo off was not told");
        std::thread::sleep(Duration::from_millis(5));
    }
    // The daemon goes: the link ends.
    let pid = daemon.client.daemon_pid();
    std::process::Command::new("kill")
        .arg("-9")
        .arg(pid.to_string())
        .status()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while attached.session.reads_secret() {
        assert!(
            Instant::now() < deadline,
            "the lost link still reports a password read"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}
