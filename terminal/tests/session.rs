//! A terminal session: the program on a pty, a reader thread that parses its output, and
//! the copy the editor takes (stage 1 of TERM-0007 in docs/design/decisions/terminal.md). No
//! window, no keyboard: the programs are `/bin/sh` one-liners.
#![cfg(unix)]

use std::process::Command;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_terminal::{
    Grid, HistoryLine, KeyCode, KeyInput, Session, SessionOptions, Terminal, Update,
};

fn sh(script: &str) -> Command {
    let mut command = Command::new("/bin/sh");
    command
        .arg("-c")
        .arg(script)
        .env("TERM", "xterm-256color")
        .env("PS1", "$ ");
    command
}

/// A session and a channel its waker sends on.
fn start(script: &str, options: SessionOptions) -> (Session, Receiver<()>) {
    let (wake, woken) = channel();
    let session = Session::spawn(
        sh(script),
        options,
        Some(Arc::new(move || {
            let _ = wake.send(());
        })),
    )
    .expect("a session");
    (session, woken)
}

/// The scrollback and the screen as the editor would mirror them.
#[derive(Default)]
struct Mirror {
    grid: Grid,
    history: Vec<HistoryLine>,
    exited: Option<Option<i32>>,
    resets: usize,
}

impl Mirror {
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
        if update.history_reset || update.history_keep.is_some() {
            self.resets += 1;
        }
        self.history.extend(update.history);
        // The editor keeps as many lines as the session does.
        let excess = self
            .history
            .len()
            .saturating_sub(edom_terminal::DEFAULT_SCROLLBACK_LINES);
        self.history.drain(..excess);
        if update.exited.is_some() {
            self.exited = update.exited;
        }
    }

    fn screen(&self) -> Vec<String> {
        self.grid
            .rows
            .iter()
            .map(|row| row.line().to_owned())
            .collect()
    }

    fn lines(&self) -> Vec<String> {
        self.history
            .iter()
            .map(|line| line.text.clone())
            .chain(self.screen())
            .collect()
    }

    fn take(&mut self, session: &Session) -> bool {
        match session.take_update(&mut self.grid) {
            Some(update) => {
                self.apply(update);
                true
            }
            None => false,
        }
    }

    /// Take updates until `done` holds or `limit` passes.
    fn until(
        &mut self,
        session: &Session,
        woken: &Receiver<()>,
        limit: Duration,
        done: impl Fn(&Mirror) -> bool,
    ) -> bool {
        let started = Instant::now();
        loop {
            self.take(session);
            if done(self) {
                return true;
            }
            if started.elapsed() > limit {
                return false;
            }
            let _ = woken.recv_timeout(Duration::from_millis(20));
        }
    }
}

fn running(pid: u32) -> bool {
    Command::new("/bin/kill")
        .arg("-0")
        .arg(pid.to_string())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn key(code: KeyCode) -> KeyInput {
    KeyInput::plain(code)
}

#[test]
fn output_arrives_keys_reach_the_program_and_the_exit_is_reported() {
    let (session, woken) = start(
        "printf 'hello\\n'; read line; echo \"got:$line\"; exit 3",
        SessionOptions::default(),
    );
    let mut mirror = Mirror::default();
    assert!(
        mirror.until(&session, &woken, Duration::from_secs(10), |m| m
            .screen()
            .first()
            .is_some_and(|l| l == "hello"))
    );
    assert_eq!(mirror.grid.rows.len(), 24);
    assert_eq!(mirror.grid.cols, 80);
    for c in "abc".chars() {
        session.key(&key(KeyCode::Char(c)));
    }
    assert_eq!(session.key(&key(KeyCode::Enter)), b"\r");
    assert!(
        mirror.until(&session, &woken, Duration::from_secs(10), |m| m
            .exited
            .is_some())
    );
    assert!(
        mirror.screen().contains(&"got:abc".to_owned()),
        "{:?}",
        mirror.screen()
    );
    assert_eq!(mirror.exited, Some(Some(3)));
    assert!(session.ended());
}

#[test]
fn the_formatter_text_has_the_scrollback_first() {
    let mut term = Terminal::new(20, 3).unwrap();
    term.feed(b"one\r\ntwo\r\nthree\r\nfour\r\nfive");
    assert_eq!(term.scrollback_rows(), 2);
    assert_eq!(term.plain_text(), "one\ntwo\nthree\nfour\nfive");
}

// spec: platform/terminals#R31, platform/terminals#R32
#[test]
fn lines_that_scroll_off_are_followed_into_the_scrollback() {
    // A few lines at a time, so every look sees the screen move by less than its height.
    let (session, woken) = start(
        "i=1; while [ $i -le 60 ]; do echo line$i; i=$((i+1)); \
         case $i in *0|*5) sleep 0.05;; esac; done; echo end; exec sleep 30",
        SessionOptions::default(),
    );
    let mut mirror = Mirror::default();
    assert!(
        mirror.until(&session, &woken, Duration::from_secs(20), |m| m
            .screen()
            .contains(&"end".to_owned()))
    );
    let mut expected: Vec<String> = (1..=60).map(|i| format!("line{i}")).collect();
    expected.push("end".to_owned());
    let lines: Vec<String> = mirror
        .lines()
        .into_iter()
        .filter(|l| !l.is_empty())
        .collect();
    assert_eq!(lines, expected);
    assert_eq!(mirror.history.len(), 61 - 23);
}

// spec: platform/terminals#R31, platform/terminals#R32
#[test]
fn a_burst_longer_than_the_screen_is_taken_again_as_a_whole() {
    let (session, woken) = start(
        "seq 1 5000; echo end; exec sleep 30",
        SessionOptions::default(),
    );
    let mut mirror = Mirror::default();
    let arrived = mirror.until(&session, &woken, Duration::from_secs(10), |m| {
        m.screen().contains(&"end".to_owned()) && m.history.len() == 5001 - 23
    });
    assert!(
        arrived,
        "history {} lines, resets {}, screen {:?}, stats {:?}",
        mirror.history.len(),
        mirror.resets,
        mirror.screen(),
        session.stats()
    );
    let mut expected: Vec<String> = (1..=5000).map(|i| i.to_string()).collect();
    expected.push("end".to_owned());
    let lines: Vec<String> = mirror
        .lines()
        .into_iter()
        .filter(|l| !l.is_empty())
        .collect();
    assert_eq!(lines, expected);
    assert!(mirror.resets >= 1);
}

// spec: platform/terminals#R9
#[test]
fn synchronized_output_is_not_shown_until_the_program_ends_it() {
    let (session, woken) = start(
        "printf 'before\\n'; sleep 0.3; printf '\\033[?2026hpartial'; sleep 0.6; \
         printf ' done\\033[?2026l\\n'; exec sleep 30",
        SessionOptions::default(),
    );
    let mut mirror = Mirror::default();
    assert!(
        mirror.until(&session, &woken, Duration::from_secs(10), |m| m
            .screen()
            .contains(&"before".to_owned()))
    );
    // During the hold the partial frame never reaches the copy.
    let started = Instant::now();
    let mut saw_partial_alone = false;
    while started.elapsed() < Duration::from_millis(700) {
        mirror.take(&session);
        if mirror.screen().contains(&"partial".to_owned()) {
            saw_partial_alone = true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!saw_partial_alone, "the held frame was shown");
    assert!(
        mirror.until(&session, &woken, Duration::from_secs(10), |m| m
            .screen()
            .contains(&"partial done".to_owned()))
    );
}

/// The acceptance test of stage 1: `yes` for two seconds, then a marker line. The marker
/// arrives, memory stays bounded, the copy the editor takes stays under a millisecond at
/// the 99th percentile during the flood, and dropping the session kills the program.
#[test]
fn a_flood_stays_bounded_and_the_copy_stays_quick() {
    let dir = std::env::temp_dir().join(format!("edom-flood-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let pidfile = dir.join("pid");
    let script = format!(
        "echo $$ > '{}'; yes & p=$!; sleep 2; kill $p; wait $p 2>/dev/null; \
         echo edom-flood-marker; exec sleep 60",
        pidfile.display()
    );
    let options = SessionOptions {
        cols: 200,
        rows: 60,
        ..SessionOptions::default()
    };
    let (session, woken) = start(&script, options);
    let mut mirror = Mirror::default();
    let mut copies: Vec<Duration> = Vec::new();
    let mut max_waiting = 0usize;
    let mut max_history = 0usize;
    let started = Instant::now();
    let mut marker = false;
    // Until the one deadline: on a loaded machine the flood can take long to drain.
    while started.elapsed() < edom_test_support::deadline() {
        let copy = Instant::now();
        let update = session.take_update(&mut mirror.grid);
        let took = copy.elapsed();
        if let Some(update) = update {
            copies.push(took);
            mirror.apply(update);
        }
        max_waiting = max_waiting.max(session.stats().history_waiting);
        max_history = max_history.max(mirror.history.len());
        // `yes` is killed mid-line as often as not, so the marker may follow a "y" on its
        // line: any line that has it will do.
        if mirror
            .screen()
            .iter()
            .any(|line| line.contains("edom-flood-marker"))
        {
            marker = true;
            break;
        }
        // An editor takes a copy per frame at most.
        let _ = woken.recv_timeout(Duration::from_millis(8));
    }
    assert!(
        marker,
        "the marker did not arrive: {:?}, screen ends {:?}",
        session.stats(),
        mirror.screen().iter().rev().take(3).collect::<Vec<_>>()
    );
    let stats = session.stats();
    copies.sort();
    let p50 = copies[copies.len() / 2];
    let p99 = copies[copies.len() * 99 / 100];
    let max = *copies.last().unwrap();
    eprintln!(
        "flood: {} bytes in {} chunks, {} looks, {} resyncs (longest {:?}), \
         longest chunk under the lock {:?}, terminal memory {} KiB, \
         {} copies: p50 {:?} p99 {:?} max {:?}, history waiting at most {}, \
         mirrored history at most {} lines",
        stats.bytes,
        stats.chunks,
        stats.publishes,
        stats.resyncs,
        stats.max_resync,
        stats.max_chunk_hold,
        stats.terminal_bytes / 1024,
        copies.len(),
        p50,
        p99,
        max,
        max_waiting,
        max_history,
    );
    assert!(stats.bytes > 1_000_000, "only {} bytes", stats.bytes);
    edom_test_support::timing_assert!(p99 < Duration::from_millis(1), "copy p99 {p99:?}");
    assert!(max_waiting <= edom_terminal::DEFAULT_SCROLLBACK_LINES);
    assert!(max_history <= edom_terminal::DEFAULT_SCROLLBACK_LINES);
    // 10,000 lines of 200 columns, with the library's page granularity.
    assert!(
        stats.terminal_bytes < 128 * 1024 * 1024,
        "{} bytes",
        stats.terminal_bytes
    );

    let pid: u32 = std::fs::read_to_string(&pidfile)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(running(pid));
    drop(session);
    let dropped = Instant::now();
    while running(pid) && dropped.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!running(pid), "the program outlived its session");
    let _ = std::fs::remove_dir_all(&dir);
}

/// TERM-0024: the mouse modes a program sets are in the session's modes, and the wheel is
/// written as the program asked.
// spec: platform/terminals#R36
#[test]
fn mouse_modes_are_followed_and_the_wheel_is_encoded_by_them() {
    use edom_terminal::{Modes, MouseFormat, MouseTracking};
    let (session, woken) = start(
        "printf 'plain\\n'; read a; printf '\\033[?1049h\\033[?1000h\\033[?1006hmouse\\n'; \
         read b; printf '\\033[?1006l\\033[?1007l\\033[?1003hx10\\n'; read c",
        SessionOptions::default(),
    );
    let mut mirror = Mirror::default();
    let wait = Duration::from_secs(10);
    let shows = |word: &'static str| move |m: &Mirror| m.screen().iter().any(|l| l == word);
    assert!(mirror.until(&session, &woken, wait, shows("plain")));
    let modes = session.modes();
    assert_eq!(modes.mouse, MouseTracking::None);
    assert!(modes.alternate_scroll, "mode 1007 is on unless turned off");
    assert!(modes.encode_wheel(true, 0, 0, (0, 0)).is_empty());
    session.key(&key(KeyCode::Enter));
    assert!(mirror.until(&session, &woken, wait, shows("mouse")));
    let modes = session.modes();
    assert_eq!(
        (modes.mouse, modes.mouse_format, modes.alternate_screen),
        (MouseTracking::Normal, MouseFormat::Sgr, true)
    );
    assert_eq!(modes.encode_wheel(true, 4, 2, (0, 0)), b"\x1b[<64;5;3M");
    assert_eq!(modes.encode_wheel(false, 0, 0, (0, 0)), b"\x1b[<65;1;1M");
    session.key(&key(KeyCode::Enter));
    assert!(mirror.until(&session, &woken, wait, shows("x10")));
    let modes = session.modes();
    assert_eq!(
        (modes.mouse, modes.mouse_format, modes.alternate_scroll),
        (MouseTracking::Any, MouseFormat::X10, false)
    );
    // 32 + 65, 32 + 10, 32 + 1.
    assert_eq!(
        modes.encode_wheel(false, 9, 0, (0, 0)),
        b"\x1b[M\x61\x2a\x21"
    );
    let urxvt = Modes {
        mouse: MouseTracking::Button,
        mouse_format: MouseFormat::Urxvt,
        ..Modes::default()
    };
    assert_eq!(urxvt.encode_wheel(true, 0, 1, (0, 0)), b"\x1b[96;1;2M");
    let x10_only = Modes {
        mouse: MouseTracking::X10,
        ..Modes::default()
    };
    assert!(x10_only.encode_wheel(true, 0, 0, (0, 0)).is_empty());
    session.kill();
}

/// Wait until `done` holds, or fail after ten seconds.
fn wait_for(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "waited for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A program that turns echo off to read a password is seen to, and echo coming back is
/// seen too, with no output after it: the watched session looks every 100 ms.
// spec: platform/terminals#R171, platform/terminals#R172
#[test]
fn a_password_read_is_seen_while_echo_is_off_and_not_after() {
    let (session, _woken) = start(
        "stty -echo; echo ready; read x; stty echo; sleep 30",
        SessionOptions::default(),
    );
    session.watch_secret(true);
    wait_for("echo off", || session.reads_secret());
    session.write(b"not-a-real-secret\n".to_vec());
    wait_for("echo back", || !session.reads_secret());
    session.kill();
}

/// Echo off without canonical input (an editor's raw mode) is no password read.
// spec: platform/terminals#R171
#[test]
fn raw_mode_is_not_a_password_read() {
    use edom_terminal::secret_modes;
    use rustix::termios::LocalModes;
    assert!(secret_modes(LocalModes::ICANON));
    assert!(!secret_modes(LocalModes::ICANON | LocalModes::ECHO));
    assert!(!secret_modes(LocalModes::empty()));
    assert!(!secret_modes(LocalModes::ECHO));
    let (session, _woken) = start(
        "stty raw -echo; echo ready; sleep 30",
        SessionOptions::default(),
    );
    session.watch_secret(true);
    std::thread::sleep(Duration::from_millis(400));
    assert!(!session.reads_secret());
    session.kill();
}
