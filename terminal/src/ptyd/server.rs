//! The daemon's side: a listener on a Unix socket, the sessions, and a thread per
//! connection (TERM-0026 to TERM-0030).
//!
//! ```text
//! accept thread:   accept -> peer is this user? -> a connection thread
//! connection:      hello with the token? -> requests (list, create, kill, ...) | attach -> input loop
//! session reader:  read(pty) -> lock core -> feed the terminal -> answer its queries
//!                  -> write the bytes to the attached client, if one is
//! session writer:  input, replies, resizes, colours -> the pty and the terminal
//! idle thread:     no running session and no connection for a while -> stop
//! ```
//!
//! A connection's thread never waits for a session's lock while it reads the client:
//! input and resizes go to the session's writer thread through a channel, so a client's
//! writes are always taken and a client that also reads (the editor) cannot be stuck
//! behind its own output. The reader writes output to the attached client under the
//! session's lock, which is what makes the snapshot and the output after it one stream
//! with nothing lost or doubled; a client that takes no output for
//! [`CLIENT_WRITE_TIMEOUT`] is let go, and the program goes on.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use super::wire::{read_msg, read_msg_in, write_msg, write_msg_in, Msg, SessionInfo, Spec};

/// A stream read until `until` in all: each read is given what time is left, and one past
/// it fails as timed out (R124).
struct Deadline<'a> {
    stream: &'a UnixStream,
    until: Instant,
}

impl Read for Deadline<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.stream.set_read_timeout(Some(left))?;
        let mut stream = self.stream;
        stream.read(buf)
    }
}
use super::wire::{WireSignal, FRAME_LIMIT, META_LIMIT, NOTICE_LIMIT, OUTPUT_CHUNK};
use super::wire::{PROTOCOL_VERSION, SECRET_VERSION, TOKEN_VERSION};
use super::{private_dir, write_token, LOCK_NAME, SOCKET_NAME};
use crate::pty::{Pty, PtyControl, PtySize, Signal};
use crate::{Colors, Terminal};

/// Running sessions a daemon keeps at most; one more is refused.
pub const SESSION_LIMIT: usize = 64;
/// Connections at once; one more is refused at once.
pub const CONNECTION_LIMIT: usize = 64;
/// With no running session and no connection for this long, the daemon exits.
pub const IDLE_EXIT: Duration = Duration::from_secs(10);
/// A client that takes no output for this long is detached.
pub const CLIENT_WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a client has to say hello.
pub const HELLO_TIMEOUT: Duration = Duration::from_secs(5);
/// An unfinished escape sequence kept for a snapshot, at most (an image sent with the
/// Kitty protocol can be longer; a snapshot then waits for it to end).
pub const CONTINUATION_LIMIT: usize = 1 << 20;
/// Scrollback bytes a session's terminal keeps at most.
pub const SCROLLBACK_BYTES: usize = crate::DEFAULT_SCROLLBACK_BYTES;
/// The variables of its own environment a daemon is started with, and gives the login
/// shell it starts for an empty program (TERM-0037).
pub const KEPT_ENV: [&str; 7] = ["HOME", "PATH", "TMPDIR", "USER", "LOGNAME", "SHELL", "LANG"];

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How a daemon is run.
#[derive(Debug, Clone)]
pub struct ServerOptions {
    /// The private directory of its socket and lock.
    pub dir: PathBuf,
    /// Exit after this long with nothing to do; `None` never.
    pub idle_exit: Option<Duration>,
    /// The only user who may connect: the daemon's own. Another value is for tests of the
    /// refusal.
    pub uid: u32,
    /// The login shell started for an empty program; the user's (the password
    /// database's, else `$SHELL`) when `None`. Tests set one.
    pub shell: Option<String>,
}

impl ServerOptions {
    pub fn new(dir: impl Into<PathBuf>) -> ServerOptions {
        ServerOptions {
            dir: dir.into(),
            idle_exit: Some(IDLE_EXIT),
            uid: rustix::process::getuid().as_raw(),
            shell: None,
        }
    }
}

/// A running daemon. Dropping it stops it: every session's program is stopped.
pub struct Server {
    inner: Arc<Inner>,
}

struct Inner {
    socket: PathBuf,
    uid: u32,
    /// What every client's hello must carry: written to `ptyd.token` at start
    /// (SEC-0083). Being its user is not enough, since a guarded package or a page could
    /// reach the socket as the user; reading the token takes the user's files.
    token: String,
    idle_exit: Option<Duration>,
    shell: Option<String>,
    /// Makes session ids of this daemon unlike those of one before it.
    nonce: String,
    state: Mutex<State>,
    stopping: AtomicBool,
    stopped: (Mutex<bool>, Condvar),
    tokens: AtomicU64,
    /// Held while the daemon serves (`flock`): a second daemon on the same directory
    /// exits. Let go when it stops.
    lock: Mutex<Option<File>>,
}

#[derive(Default)]
struct State {
    sessions: BTreeMap<String, Arc<DSession>>,
    connections: usize,
    next: u64,
}

/// What [`Server::start`] can say besides an error.
#[derive(Debug)]
pub enum StartError {
    /// Another daemon holds the directory.
    Running,
    Io(io::Error),
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StartError::Running => f.write_str("another edom-ptyd runs on this directory"),
            StartError::Io(error) => write!(f, "{error}"),
        }
    }
}

impl From<io::Error> for StartError {
    fn from(error: io::Error) -> StartError {
        StartError::Io(error)
    }
}

impl Server {
    /// Take the directory (made private if it is not there; refused if it is not
    /// private), its lock and its socket, and start listening.
    pub fn start(options: ServerOptions) -> Result<Server, StartError> {
        use std::os::unix::fs::OpenOptionsExt;
        private_dir(&options.dir)?;
        let lock_file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(options.dir.join(LOCK_NAME))?;
        match rustix::fs::flock(
            &lock_file,
            rustix::fs::FlockOperation::NonBlockingLockExclusive,
        ) {
            Ok(()) => {}
            Err(rustix::io::Errno::WOULDBLOCK) => return Err(StartError::Running),
            Err(error) => return Err(StartError::Io(error.into())),
        }
        // Under the lock nobody else listens here: a socket file left is stale.
        let token = write_token(&options.dir)?;
        let socket = options.dir.join(SOCKET_NAME);
        match std::fs::remove_file(&socket) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        // 0600 from the moment it can be reached (SEC-0097), not only after a chmod.
        let listener: UnixListener = crate::bind_private_socket(&socket)?;
        let since = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default();
        let inner = Arc::new(Inner {
            socket,
            uid: options.uid,
            token,
            idle_exit: options.idle_exit,
            shell: options.shell.clone(),
            nonce: format!(
                "{:x}{:x}",
                since.as_secs() & 0xff_ffff,
                std::process::id() & 0xffff
            ),
            state: Mutex::new(State::default()),
            stopping: AtomicBool::new(false),
            stopped: (Mutex::new(false), Condvar::new()),
            tokens: AtomicU64::new(1),
            lock: Mutex::new(Some(lock_file)),
        });
        {
            let inner = inner.clone();
            std::thread::Builder::new()
                .name("ptyd-accept".into())
                .spawn(move || accept_loop(&inner, &listener))?;
        }
        if inner.idle_exit.is_some() {
            let inner = inner.clone();
            std::thread::Builder::new()
                .name("ptyd-idle".into())
                .spawn(move || idle_loop(&inner))?;
        }
        Ok(Server { inner })
    }

    /// The socket clients connect to.
    pub fn socket(&self) -> &Path {
        &self.inner.socket
    }

    /// Wait until the daemon stopped: asked to ([`Msg::Shutdown`]) or idle.
    pub fn wait(&self) {
        let (done, wake) = &self.inner.stopped;
        let mut done = lock(done);
        while !*done {
            done = wake.wait(done).unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Stop every session's program and stop listening. Waits up to a second for the
    /// programs to be reaped.
    pub fn stop(&self) {
        self.inner.stop();
    }

    /// The process ids of the sessions' programs (for tests: that none is left).
    pub fn pids(&self) -> Vec<u32> {
        lock(&self.inner.state)
            .sessions
            .values()
            .map(|session| session.pid)
            .collect()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.inner.stop();
    }
}

impl Inner {
    fn stop(&self) {
        if self.stopping.swap(true, Ordering::AcqRel) {
            self.wait_stopped();
            return;
        }
        let sessions: Vec<Arc<DSession>> = lock(&self.state).sessions.values().cloned().collect();
        for session in &sessions {
            session.control.kill();
        }
        // Wake the accept thread, which then sees `stopping`.
        let _ = UnixStream::connect(&self.socket);
        let _ = std::fs::remove_file(&self.socket);
        let deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < deadline && sessions.iter().any(|s| !s.ended.load(Ordering::Acquire))
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        lock(&self.state).sessions.clear();
        drop(lock(&self.lock).take());
        let (done, wake) = &self.stopped;
        *lock(done) = true;
        wake.notify_all();
    }

    fn wait_stopped(&self) {
        let (done, wake) = &self.stopped;
        let mut done = lock(done);
        while !*done {
            done = wake.wait(done).unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn session(&self, id: &str) -> Option<Arc<DSession>> {
        lock(&self.state).sessions.get(id).cloned()
    }

    fn forget(&self, id: &str) {
        lock(&self.state).sessions.remove(id);
    }
}

fn accept_loop(inner: &Arc<Inner>, listener: &UnixListener) {
    // A failed accept (out of descriptors) waits before the next: no spinning (R165).
    let mut backoff = crate::AcceptBackoff::default();
    for stream in listener.incoming() {
        if inner.stopping.load(Ordering::Acquire) {
            break;
        }
        let stream = match stream {
            Ok(stream) => {
                backoff.succeeded();
                stream
            }
            Err(error) => {
                backoff.failed(&error);
                continue;
            }
        };
        let inner = inner.clone();
        let spawned = std::thread::Builder::new()
            .name("ptyd-conn".into())
            .stack_size(256 * 1024)
            .spawn(move || connection(&inner, stream));
        if spawned.is_err() {
            // Out of threads: the stream was dropped with the closure, which refuses it.
            continue;
        }
    }
}

fn idle_loop(inner: &Arc<Inner>) {
    let Some(after) = inner.idle_exit else { return };
    let mut idle_since: Option<Instant> = None;
    while !inner.stopping.load(Ordering::Acquire) {
        std::thread::sleep(Duration::from_millis(50).min(after));
        let busy = {
            let state = lock(&inner.state);
            state.connections > 0
                || state
                    .sessions
                    .values()
                    .any(|s| !s.ended.load(Ordering::Acquire))
        };
        if busy {
            idle_since = None;
        } else if idle_since.get_or_insert_with(Instant::now).elapsed() >= after {
            inner.stop();
            return;
        }
    }
}

/// Counts a connection while it lives.
struct Counted<'a>(&'a Inner);

impl Drop for Counted<'_> {
    fn drop(&mut self) {
        let mut state = lock(&self.0.state);
        state.connections = state.connections.saturating_sub(1);
    }
}

/// Whether two byte strings are equal, in time that depends on their length only.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

fn refuse(mut stream: &UnixStream, message: &str) {
    let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
    let _ = write_msg(
        &mut stream,
        &Msg::Refused {
            message: message.to_owned(),
        },
    );
}

fn connection(inner: &Arc<Inner>, stream: UnixStream) {
    // Only the daemon's own user, whatever the socket's mode says.
    match crate::sys::peer_uid(&stream) {
        Ok(uid) if uid == inner.uid => {}
        _ => {
            refuse(&stream, "edom-ptyd talks only to its own user");
            return;
        }
    }
    {
        let mut state = lock(&inner.state);
        if state.connections >= CONNECTION_LIMIT {
            drop(state);
            refuse(&stream, "edom-ptyd has too many connections");
            return;
        }
        state.connections += 1;
    }
    let _counted = Counted(inner);
    let _ = stream.set_read_timeout(Some(HELLO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(CLIENT_WRITE_TIMEOUT));
    // The whole hello within `HELLO_TIMEOUT`, not each read (R124): a byte every few
    // seconds does not hold a connection.
    let mut hello = Deadline {
        stream: &stream,
        until: std::time::Instant::now() + HELLO_TIMEOUT,
    };
    // The client's version, if this daemon speaks it: the rest of the connection is in it.
    // Only a hello with the daemon's token is answered.
    let version = match read_msg(&mut hello, FRAME_LIMIT) {
        Ok(Some(Msg::Hello { version, token }))
            if (TOKEN_VERSION..=PROTOCOL_VERSION).contains(&version) =>
        {
            if !constant_time_eq(token.as_bytes(), inner.token.as_bytes()) {
                refuse(
                    &stream,
                    "edom-ptyd: the hello does not carry the daemon's token",
                );
                return;
            }
            version
        }
        Ok(Some(Msg::Hello { version, .. })) => {
            refuse(
                &stream,
                &format!(
                    "edom-ptyd speaks versions {TOKEN_VERSION} to {PROTOCOL_VERSION} of its \
                     protocol, not {version}"
                ),
            );
            return;
        }
        _ => {
            refuse(&stream, "not a hello");
            return;
        }
    };
    let _ = stream.set_read_timeout(None);
    let mut reader = &stream;
    let mut writer = &stream;
    if write_msg_in(
        &mut writer,
        &Msg::Welcome {
            version,
            pid: std::process::id(),
        },
        version,
    )
    .is_err()
    {
        return;
    }
    loop {
        let msg = match read_msg_in(&mut reader, FRAME_LIMIT, version) {
            Ok(Some(msg)) => msg,
            Ok(None) | Err(_) => return,
        };
        let answer = match msg {
            Msg::List => Msg::Sessions(list(inner)),
            Msg::Create(spec) => match create(inner, &spec) {
                Ok(id) => Msg::Created { id },
                Err(error) => Msg::Error {
                    message: error.to_string(),
                },
            },
            Msg::Attach { id, cols, rows } => {
                attach(inner, &stream, &id, cols, rows, version);
                return;
            }
            Msg::Kill { id } => match inner.session(&id) {
                Some(session) => {
                    session.killed.store(true, Ordering::Release);
                    session.control.kill();
                    if session.ended.load(Ordering::Acquire) {
                        inner.forget(&id);
                    }
                    Msg::Done
                }
                None => no_session(&id),
            },
            Msg::Foreground { id } => match inner.session(&id) {
                Some(session) => Msg::Names(session.foreground()),
                None => no_session(&id),
            },
            Msg::SetMeta { id, meta } => match inner.session(&id) {
                Some(_) if meta.len() > META_LIMIT => Msg::Error {
                    message: "too long".into(),
                },
                Some(session) => {
                    *lock(&session.meta) = meta;
                    Msg::Done
                }
                None => no_session(&id),
            },
            Msg::Shutdown => {
                let _ = write_msg_in(&mut writer, &Msg::Done, version);
                inner.stop();
                return;
            }
            other => Msg::Error {
                message: format!("unexpected {}", name_of(&other)),
            },
        };
        if write_msg_in(&mut writer, &answer, version).is_err() {
            return;
        }
    }
}

fn no_session(id: &str) -> Msg {
    Msg::Error {
        message: format!("no session {id}"),
    }
}

fn name_of(msg: &Msg) -> &'static str {
    match msg {
        Msg::Input(_) | Msg::Resize { .. } | Msg::Signal(_) | Msg::Colors(_) => {
            "input outside an attached session"
        }
        _ => "message",
    }
}

fn list(inner: &Inner) -> Vec<SessionInfo> {
    let sessions: Vec<Arc<DSession>> = lock(&inner.state).sessions.values().cloned().collect();
    sessions.iter().map(|session| session.info()).collect()
}

/// A session: the program on its pty and the daemon's terminal for it.
struct DSession {
    id: String,
    pid: u32,
    program: String,
    dir: String,
    started: u64,
    meta: Mutex<String>,
    core: Mutex<Core>,
    /// What [`Msg::Sessions`] reports, kept apart from `core` so that a list never waits
    /// for a session whose reader is writing to a slow client.
    summary: Mutex<Summary>,
    control: PtyControl,
    to_writer: Mutex<Sender<WriterMsg>>,
    /// When the program last wrote, in seconds since 1970.
    active: AtomicU64,
    /// The program was reaped.
    ended: AtomicBool,
    /// A client asked for it to be stopped: it goes when it ends, seen or not.
    killed: AtomicBool,
    /// The program read a secret at the last look ([`tell_secret`]).
    secret: AtomicBool,
}

struct Core {
    terminal: Terminal,
    client: Option<Client>,
    exited: Option<Option<i32>>,
}

struct Client {
    stream: UnixStream,
    token: u64,
    /// The protocol version of its connection.
    version: u16,
}

#[derive(Default, Clone)]
struct Summary {
    pwd: String,
    title: String,
    cols: u16,
    rows: u16,
    attached: bool,
    exited: Option<Option<i32>>,
    /// A bell and a notification while nobody was attached (TERM-0038).
    bell_at: u64,
    notice_at: u64,
    notice: String,
}

enum WriterMsg {
    Bytes(Vec<u8>),
    Resize(u16, u16),
    Colors(Box<Colors>),
    End,
}

impl DSession {
    fn info(&self) -> SessionInfo {
        let summary = lock(&self.summary).clone();
        SessionInfo {
            id: self.id.clone(),
            pid: self.pid,
            program: self.program.clone(),
            dir: self.dir.clone(),
            pwd: summary.pwd,
            title: summary.title,
            cols: summary.cols,
            rows: summary.rows,
            attached: summary.attached,
            exited: summary.exited,
            meta: lock(&self.meta).clone(),
            started: self.started,
            active: self.active.load(Ordering::Relaxed),
            bell_at: summary.bell_at,
            notice_at: summary.notice_at,
            notice: summary.notice,
        }
    }

    /// Keep what asked for the owner's attention while nobody is attached, for the next
    /// client to show.
    fn note_attention(&self, attention: Vec<crate::Attention>) {
        let now = now_secs();
        let mut summary = lock(&self.summary);
        for one in attention {
            match one {
                crate::Attention::Bell => {
                    if summary.bell_at == 0 {
                        summary.bell_at = now;
                    }
                }
                crate::Attention::Notification { title, body } => {
                    if summary.notice_at == 0 {
                        summary.notice_at = now;
                    }
                    let mut text = match (title.is_empty(), body.is_empty()) {
                        (false, false) => format!("{title}: {body}"),
                        (false, true) => title,
                        _ => body,
                    };
                    if text.len() > NOTICE_LIMIT {
                        let mut end = NOTICE_LIMIT;
                        while !text.is_char_boundary(end) {
                            end -= 1;
                        }
                        text.truncate(end);
                    }
                    summary.notice = text;
                }
            }
        }
    }

    /// A client attached and has been told: what it was told is not kept any longer.
    fn clear_attention(&self) {
        let mut summary = lock(&self.summary);
        summary.bell_at = 0;
        summary.notice_at = 0;
        summary.notice.clear();
    }

    fn send(&self, msg: WriterMsg) {
        let _ = lock(&self.to_writer).send(msg);
    }

    fn foreground(&self) -> Vec<String> {
        let Some(found) = self.control.foreground() else {
            return Vec::new();
        };
        let mut names = vec![found.name];
        names.extend(found.file.filter(|file| *file != names[0]));
        names
    }

    /// Note what the terminal says now; called with the core's lock.
    fn summarize(&self, core: &Core) {
        let (cols, rows) = core.terminal.size();
        let mut summary = lock(&self.summary);
        summary.cols = cols;
        summary.rows = rows;
        summary.attached = core.client.is_some();
        summary.exited = core.exited;
        let title = core.terminal.title();
        if title != summary.title {
            summary.title = title;
        }
        let pwd = core.terminal.pwd();
        if pwd != summary.pwd {
            summary.pwd = pwd;
        }
    }
}

fn create(inner: &Arc<Inner>, spec: &Spec) -> io::Result<String> {
    let running = lock(&inner.state)
        .sessions
        .values()
        .filter(|s| !s.ended.load(Ordering::Acquire))
        .count();
    if running >= SESSION_LIMIT {
        return Err(io::Error::other(format!(
            "edom-ptyd runs {SESSION_LIMIT} sessions already"
        )));
    }
    if spec.meta.len() > META_LIMIT {
        return Err(io::Error::other("the session's meta is too long"));
    }
    // A pty is not made with fewer than 64 descriptors to spare (R167).
    if !crate::descriptors_to_spare() {
        return Err(io::Error::other("edom-ptyd has too many open files"));
    }
    let (cols, rows) = (spec.cols.max(1), spec.rows.max(1));
    // An empty program is this user's login shell, as ssh would start it: in the home
    // directory, with the daemon's own few variables under what the spec sets (TERM-0037).
    let login = spec.program.is_empty();
    let program = if login {
        inner
            .shell
            .clone()
            .or_else(crate::login_shell)
            .or_else(|| std::env::var("SHELL").ok())
            .filter(|shell| shell.starts_with('/'))
            .unwrap_or_else(|| "/bin/sh".to_owned())
    } else {
        spec.program.clone()
    };
    let mut command = std::process::Command::new(&program);
    command.args(&spec.args).env_clear();
    if login {
        for name in KEPT_ENV {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        command.env("SHELL", &program);
    }
    command.envs(spec.env.iter().cloned());
    match &spec.dir {
        Some(dir) => {
            command.current_dir(dir);
        }
        None if login => {
            if let Some(home) = std::env::var_os("HOME") {
                command.current_dir(home);
            }
        }
        None => {}
    }
    let mut terminal = Terminal::new(cols, rows).map_err(io::Error::other)?;
    let lines = (spec.scrollback_lines as usize).max(1);
    terminal
        .set_scrollback_limit(lines, SCROLLBACK_BYTES)
        .map_err(io::Error::other)?;
    if !spec.terminfo.is_empty() {
        terminal
            .set_terminfo_name(&spec.terminfo)
            .map_err(io::Error::other)?;
    }
    if let Some(colors) = &spec.colors {
        terminal.set_colors(colors).map_err(io::Error::other)?;
    }
    terminal
        .set_continuation_limit(CONTINUATION_LIMIT)
        .map_err(io::Error::other)?;
    let pty = Pty::spawn(command, PtySize::cells(cols, rows))
        .map_err(|error| io::Error::new(error.kind(), format!("{program}: {error}")))?;
    let (output, input, control) = pty.into_parts()?;
    let (to_writer, inbox) = channel();
    let id = {
        let mut state = lock(&inner.state);
        state.next += 1;
        format!("{}-{}", inner.nonce, state.next)
    };
    let session = Arc::new(DSession {
        id: id.clone(),
        pid: control.id(),
        program,
        dir: spec.dir.clone().unwrap_or_default(),
        started: now_secs(),
        active: AtomicU64::new(now_secs()),
        meta: Mutex::new(spec.meta.clone()),
        core: Mutex::new(Core {
            terminal,
            client: None,
            exited: None,
        }),
        summary: Mutex::new(Summary {
            cols,
            rows,
            ..Summary::default()
        }),
        control,
        to_writer: Mutex::new(to_writer),
        ended: AtomicBool::new(false),
        killed: AtomicBool::new(false),
        secret: AtomicBool::new(false),
    });
    lock(&inner.state)
        .sessions
        .insert(id.clone(), session.clone());
    {
        let session = session.clone();
        let inner = inner.clone();
        std::thread::Builder::new()
            .name("ptyd-read".into())
            .stack_size(256 * 1024)
            .spawn(move || read_loop(&inner, &session, output))?;
    }
    std::thread::Builder::new()
        .name("ptyd-write".into())
        .stack_size(256 * 1024)
        .spawn(move || write_loop(&session, input, &inbox))?;
    Ok(id)
}

fn read_loop(inner: &Inner, session: &DSession, mut output: File) {
    let mut buf = vec![0u8; OUTPUT_CHUNK];
    loop {
        let n = match output.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        session.active.store(now_secs(), Ordering::Relaxed);
        let mut core = lock(&session.core);
        core.terminal.feed(&buf[..n]);
        let replies = core.terminal.take_replies();
        if !replies.is_empty() {
            session.send(WriterMsg::Bytes(replies));
        }
        // Prompt marks are the attached editor's to read, from the bytes; so are bells
        // and notifications, which are kept for the next client while nobody is attached.
        let _ = core.terminal.take_prompt_events();
        let attention = core.terminal.take_attention();
        if !attention.is_empty() && core.client.is_none() {
            session.note_attention(attention);
        }
        let sent = core.client.as_ref().map(|client| {
            let mut stream = &client.stream;
            write_msg(&mut stream, &Msg::Output(buf[..n].to_vec()))
        });
        if let Some(Err(_)) = sent {
            if let Some(client) = core.client.take() {
                let _ = client.stream.shutdown(std::net::Shutdown::Both);
            }
        }
        tell_secret(session, &mut core, false);
        session.summarize(&core);
    }
    let code = session.control.wait();
    let seen = {
        let mut core = lock(&session.core);
        core.exited = Some(code);
        let seen = core.client.take().map(|client| {
            let mut stream = &client.stream;
            let _ = write_msg(&mut stream, &Msg::Exited { code });
            let _ = client.stream.shutdown(std::net::Shutdown::Both);
        });
        session.summarize(&core);
        seen.is_some()
    };
    session.send(WriterMsg::End);
    session.ended.store(true, Ordering::Release);
    // A client saw the end: the session goes. Otherwise it is kept, with its last screen,
    // for the next client to see.
    if seen || session.killed.load(Ordering::Acquire) {
        inner.forget(&session.id);
    }
}

/// Look at whether the session's program reads a secret, and tell an attached client of
/// version 4 or later when that changed since the last look, or (`always`) in any case.
/// Called with the core's lock, under which output is also written.
fn tell_secret(session: &DSession, core: &mut Core, always: bool) {
    let Some(client) = core
        .client
        .as_ref()
        .filter(|client| client.version >= SECRET_VERSION)
    else {
        return;
    };
    let now = session.control.reads_secret().unwrap_or(false);
    if session.secret.swap(now, Ordering::AcqRel) == now && !always {
        return;
    }
    let mut stream = &client.stream;
    if write_msg_in(&mut stream, &Msg::Secret { on: now }, client.version).is_err() {
        if let Some(client) = core.client.take() {
            let _ = client.stream.shutdown(std::net::Shutdown::Both);
        }
    }
}

/// While a client is attached, the program's terminal settings are looked at this often,
/// so that a secret read that starts or ends with no output is told (R173).
const SECRET_POLL: Duration = crate::session::SECRET_POLL;

fn write_loop(session: &DSession, mut input: File, inbox: &Receiver<WriterMsg>) {
    let mut broken = false;
    let mut looked = Instant::now();
    loop {
        let msg = match inbox.recv_timeout(SECRET_POLL.saturating_sub(looked.elapsed())) {
            Ok(msg) => Some(msg),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
        };
        if looked.elapsed() >= SECRET_POLL {
            looked = Instant::now();
            let mut core = lock(&session.core);
            if core.exited.is_none() {
                tell_secret(session, &mut core, false);
            }
        }
        let Some(msg) = msg else {
            continue;
        };
        match msg {
            WriterMsg::Bytes(bytes) => {
                if !broken && (input.write_all(&bytes).is_err() || input.flush().is_err()) {
                    broken = true;
                }
            }
            WriterMsg::Resize(cols, rows) => {
                let mut core = lock(&session.core);
                resize(session, &mut core, cols, rows);
            }
            WriterMsg::Colors(colors) => {
                let _ = lock(&session.core).terminal.set_colors(&colors);
            }
            WriterMsg::End => return,
        }
    }
}

/// Resize the session's terminal and pty, and tell the attached client where in the
/// stream that happened: the daemon decides, the client follows (TERM-0036). Called with
/// the core's lock, under which output is also written, so nothing comes between.
fn resize(session: &DSession, core: &mut Core, cols: u16, rows: u16) {
    let (cols, rows) = (cols.max(1), rows.max(1));
    if core.terminal.size() == (cols, rows) || core.exited.is_some() {
        return;
    }
    let _ = core.terminal.resize(cols, rows, 0, 0);
    let _ = session.control.resize(PtySize::cells(cols, rows));
    let sent = core
        .client
        .as_ref()
        .filter(|c| c.version >= 2)
        .map(|client| {
            let mut stream = &client.stream;
            write_msg_in(&mut stream, &Msg::Resized { cols, rows }, client.version)
        });
    if let Some(Err(_)) = sent {
        if let Some(client) = core.client.take() {
            let _ = client.stream.shutdown(std::net::Shutdown::Both);
        }
    }
    session.summarize(core);
}

fn attach(inner: &Arc<Inner>, stream: &UnixStream, id: &str, cols: u16, rows: u16, version: u16) {
    let mut writer = stream;
    let Some(session) = inner.session(id) else {
        let _ = write_msg_in(&mut writer, &no_session(id), version);
        return;
    };
    let Ok(clone) = stream.try_clone() else {
        return;
    };
    let token = inner.tokens.fetch_add(1, Ordering::Relaxed);
    {
        let mut core = lock(&session.core);
        // The client attached before is let go first, so that it is not told of this
        // resize: its own terminal is not this one's any more.
        if let Some(old) = core.client.take() {
            let mut old_stream = &old.stream;
            let _ = write_msg_in(
                &mut old_stream,
                &Msg::Detached {
                    reason: "another client attached".into(),
                },
                old.version,
            );
            let _ = old.stream.shutdown(std::net::Shutdown::Both);
        }
        if cols > 0 && rows > 0 {
            resize(&session, &mut core, cols, rows);
        }
        let snapshot = match core.terminal.snapshot() {
            Ok(bytes) => bytes,
            Err(error) => {
                let _ = write_msg(
                    &mut writer,
                    &Msg::Error {
                        message: format!("cannot take the screen of {id}: {error}"),
                    },
                );
                return;
            }
        };
        let mut info = session.info();
        info.attached = true;
        let sent = write_msg_in(
            &mut writer,
            &Msg::Snapshot {
                info: Box::new(info),
                bytes: snapshot,
            },
            version,
        );
        if sent.is_err() {
            session.summarize(&core);
            return;
        }
        session.clear_attention();
        if let Some(code) = core.exited {
            let _ = write_msg_in(&mut writer, &Msg::Exited { code }, version);
            drop(core);
            inner.forget(id);
            return;
        }
        core.client = Some(Client {
            stream: clone,
            token,
            version,
        });
        // Whether a secret is being read, at once: the client does not wait for a change.
        tell_secret(&session, &mut core, true);
        session.summarize(&core);
    }
    let mut reader = stream;
    // Until the client detaches, closes or breaks the stream.
    while let Ok(Some(msg)) = read_msg_in(&mut reader, FRAME_LIMIT, version) {
        match msg {
            Msg::Input(bytes) => session.send(WriterMsg::Bytes(bytes)),
            Msg::Resize { cols, rows } => session.send(WriterMsg::Resize(cols, rows)),
            Msg::Colors(colors) => session.send(WriterMsg::Colors(colors)),
            Msg::Signal(signal) => {
                let signal = match signal {
                    WireSignal::Interrupt => Signal::Interrupt,
                    WireSignal::Terminate => Signal::Terminate,
                    WireSignal::Hangup => Signal::Hangup,
                    WireSignal::Kill => Signal::Kill,
                };
                let _ = session.control.signal(signal);
            }
            Msg::Terminate => {
                session.killed.store(true, Ordering::Release);
                session.control.kill();
            }
            Msg::Detach => break,
            _ => {}
        }
    }
    let mut core = lock(&session.core);
    if core.client.as_ref().is_some_and(|c| c.token == token) {
        if let Some(client) = core.client.take() {
            let _ = client.stream.shutdown(std::net::Shutdown::Both);
        }
        session.summarize(&core);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A peer that sends a byte now and then does not hold the hello past its deadline.
    // spec: platform/terminals#R124
    #[test]
    fn the_hello_has_one_deadline_not_one_per_read() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let dripping = std::thread::spawn(move || {
            let mut theirs = theirs;
            for _ in 0..20 {
                if theirs.write_all(b"x").is_err() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        let started = Instant::now();
        let mut hello = Deadline {
            stream: &ours,
            until: started + Duration::from_millis(200),
        };
        let mut buf = [0u8; 20];
        let error = hello.read_exact(&mut buf).unwrap_err();
        assert!(
            matches!(
                error.kind(),
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
            ),
            "{error}"
        );
        assert!(started.elapsed() < Duration::from_millis(600));
        drop(ours);
        dripping.join().unwrap();
    }
}
