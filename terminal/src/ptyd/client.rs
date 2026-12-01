//! The editor's side of the daemon (TERM-0031): one control connection for requests,
//! and one connection per attached session.
//!
//! The daemon is this machine's, at a socket ([`Client::connect`]), or another machine's,
//! reached through one byte stream that a transport opens (ssh, [`Client::remote`]) and
//! that carries every connection as a channel ([`super::mux`], TERM-0035). Requests and
//! sessions are the same either way.
//!
//! An attached session is handed out as a restored [`Terminal`] and a [`SessionIo`]
//! for [`crate::Session::start_restored`]: the session's reader thread reads the
//! connection (output frames become the bytes it parses), its writer thread writes
//! input frames, and its [`Control`] sends resizes, signals, colours and the stop. When
//! the session is dropped the connection is closed and the program goes on.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use super::mux::{Mux, MuxStream, Pipe};
use super::wire::{read_msg_in, write_msg_in, Msg, SessionInfo, Spec, WireSignal};
use super::wire::{FRAME_LIMIT, OLDEST_VERSION, OUTPUT_CHUNK, PROTOCOL_VERSION, SNAPSHOT_LIMIT};
use super::wire::{SECRET_VERSION, TOKEN_VERSION};
use super::{check_private, private_dir, read_token, SOCKET_NAME};
use crate::pty::{PtySize, Signal};
use crate::session::{Control, SessionIo};
use crate::{Colors, Terminal};

/// The daemon's executable, beside the editor's.
pub const DAEMON_NAME: &str = "edom-ptyd";
/// How long a request waits for its answer.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a request to another machine waits for its answer.
pub const REMOTE_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a new daemon has to start listening.
pub const START_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a snapshot may take to arrive.
pub const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the relay on another machine has to answer once its transport started.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// After a failed connection to another machine, requests fail at once for this long
/// instead of each starting a transport of its own.
pub const RETRY_FLOOR: Duration = Duration::from_secs(1);
/// A write to the daemon that takes longer fails (the daemon always reads its clients).
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn refused(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionRefused, message)
}

/// A connection to a daemon: a Unix socket, or a channel to another machine's.
pub(crate) enum Stream {
    Unix(UnixStream),
    Mux(MuxStream),
}

impl Stream {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        match self {
            Stream::Unix(stream) => stream.set_read_timeout(timeout),
            Stream::Mux(stream) => {
                stream.set_read_timeout(timeout);
                Ok(())
            }
        }
    }

    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        match self {
            Stream::Unix(stream) => stream.set_write_timeout(timeout),
            Stream::Mux(stream) => {
                stream.set_write_timeout(timeout);
                Ok(())
            }
        }
    }

    fn try_clone(&self) -> io::Result<Stream> {
        Ok(match self {
            Stream::Unix(stream) => Stream::Unix(stream.try_clone()?),
            Stream::Mux(stream) => Stream::Mux(stream.clone()),
        })
    }

    fn shutdown(&self) {
        match self {
            Stream::Unix(stream) => {
                let _ = stream.shutdown(std::net::Shutdown::Both);
            }
            Stream::Mux(stream) => stream.shutdown(),
        }
    }
}

impl Read for &Stream {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        match self {
            Stream::Unix(stream) => (&*stream).read(out),
            Stream::Mux(stream) => (&*stream).read(out),
        }
    }
}

impl Write for &Stream {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        match self {
            Stream::Unix(stream) => (&*stream).write(bytes),
            Stream::Mux(stream) => (&*stream).write(bytes),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Stream::Unix(stream) => (&*stream).flush(),
            Stream::Mux(_) => Ok(()),
        }
    }
}

/// What opens the byte stream to another machine's relay: for the editor, `ssh HOST
/// edom-ptyd --mux` started through its process choke point (TERM-0035).
pub type Transport = Arc<dyn Fn() -> io::Result<Pipe> + Send + Sync>;

/// A connection to another machine that something else owns and shares: the editor's one
/// connection per host, which carries its files too (spec/platform/remote-files.md#R20).
/// The client opens its channels on it and never closes it.
pub trait MuxSource: Send + Sync {
    /// The connection's mux, connecting first if it has none (blocks: off the editor's
    /// thread).
    fn mux(&self) -> io::Result<Arc<Mux>>;
    /// Its mux now, without connecting.
    fn current(&self) -> Option<Arc<Mux>>;
}

/// Another machine's daemon: the transport, and the stream it opened while that lasts.
struct Remote {
    transport: Transport,
    mux: Mutex<Option<Arc<Mux>>>,
    failed: Mutex<Option<(Instant, String)>>,
}

impl Remote {
    /// The stream, opened again if it went. One at a time: the others wait for it.
    fn mux(&self) -> io::Result<Arc<Mux>> {
        let mut mux = lock(&self.mux);
        if let Some(open) = mux.as_ref().filter(|mux| mux.alive()) {
            return Ok(open.clone());
        }
        if let Some((at, why)) = lock(&self.failed).as_ref() {
            if at.elapsed() < RETRY_FLOOR {
                return Err(io::Error::new(io::ErrorKind::NotConnected, why.clone()));
            }
        }
        let opened = (self.transport)().and_then(|pipe| Mux::client(pipe, CONNECT_TIMEOUT));
        match opened {
            Ok(open) => {
                let open = Arc::new(open);
                *mux = Some(open.clone());
                *lock(&self.failed) = None;
                Ok(open)
            }
            Err(error) => {
                *mux = None;
                *lock(&self.failed) = Some((Instant::now(), error.to_string()));
                Err(error)
            }
        }
    }
}

enum Endpoint {
    Local(PathBuf),
    Remote(Remote),
    Shared(Arc<dyn MuxSource>),
}

/// A connection to the daemon for requests. Requests are answered in order; one that
/// fails closes the connection, and the next one opens another.
pub struct Client {
    endpoint: Endpoint,
    control: Mutex<Option<Stream>>,
    daemon_pid: AtomicU32,
    /// The version spoken with this daemon: the newest both speak.
    version: AtomicU16,
}

/// Connect to the daemon at `socket` and check that it is this user's.
fn connect_socket(socket: &Path) -> io::Result<Stream> {
    connect_own_socket(socket).map(Stream::Unix)
}

/// Connect to the daemon of `dir` as [`Client::connect`] does (R117): the directory
/// private, the socket a socket of this uid (`lstat`), the peer of this uid. What the
/// relays connect with before they send the token (R139).
pub fn connect_checked(dir: &Path) -> io::Result<UnixStream> {
    check_private(dir)?;
    connect_own_socket(&dir.join(SOCKET_NAME))
}

fn connect_own_socket(socket: &Path) -> io::Result<UnixStream> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let uid = rustix::process::getuid().as_raw();
    let meta = std::fs::symlink_metadata(socket)?;
    if !meta.file_type().is_socket() || meta.uid() != uid {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is not this user's socket", socket.display()),
        ));
    }
    let stream = UnixStream::connect(socket)?;
    if crate::sys::peer_uid(&stream)? != uid {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the daemon is another user's",
        ));
    }
    Ok(stream)
}

/// What a hello came to.
enum Hello {
    Welcome {
        pid: u32,
    },
    /// Refused for its version: an older daemon.
    OtherVersion(String),
}

/// Say hello in `version`, with the daemon's `token`, on a new connection.
fn hello(stream: &Stream, version: u16, token: &str, timeout: Duration) -> io::Result<Hello> {
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
    let (mut reader, mut writer) = (stream, stream);
    // A daemon that refuses says why before it reads anything, and closes: the hello can
    // then fail to be written while the reason is there to read.
    let hello = Msg::Hello {
        version,
        token: token.to_owned(),
    };
    let wrote = write_msg_in(&mut writer, &hello, version);
    match read_msg_in(&mut reader, FRAME_LIMIT, version) {
        Ok(Some(Msg::Refused { message })) if message.contains("version") => {
            Ok(Hello::OtherVersion(message))
        }
        // A daemon from before the token (TERM-0047) cannot decode a hello that carries one
        // (its body is longer than it expects) and refuses it as no hello at all: an older
        // version is tried, as for a refusal of the version.
        Ok(Some(Msg::Refused { message }))
            if version >= TOKEN_VERSION && message.contains("not a hello") =>
        {
            Ok(Hello::OtherVersion(message))
        }
        Ok(Some(Msg::Refused { message })) => Err(refused(message)),
        Ok(Some(Msg::Welcome { version: v, pid })) if v == version => {
            wrote.map(|()| Hello::Welcome { pid })
        }
        Ok(_) => Err(refused("edom-ptyd did not answer as expected".into())),
        Err(error) => Err(wrote.err().unwrap_or(error)),
    }
}

/// Start the daemon `daemon` on `dir` and return at once: a session leader of its own
/// (no controlling terminal, so the terminal edom was started from does not reach it),
/// with its standard streams on `/dev/null` and an environment of a few variables only.
/// It is not waited for here: a thread reaps it should it exit while this process runs;
/// otherwise it outlives this process.
pub fn start_daemon(daemon: &Path, dir: &Path, idle_exit: Option<Duration>) -> io::Result<()> {
    use std::process::Stdio;
    let mut command = std::process::Command::new(daemon);
    command.arg("--dir").arg(dir);
    if let Some(after) = idle_exit {
        command
            .arg("--idle-exit")
            .arg(format!("{}", after.as_secs_f64()));
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env_clear()
        .current_dir("/");
    for name in super::server::KEPT_ENV {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    crate::sys::detach_from_terminal(&mut command);
    let mut child = command.spawn()?;
    std::thread::Builder::new()
        .name("ptyd-reap".into())
        .spawn(move || {
            let _ = child.wait();
        })?;
    Ok(())
}

impl Client {
    fn with(endpoint: Endpoint) -> Client {
        Client {
            endpoint,
            control: Mutex::new(None),
            daemon_pid: AtomicU32::new(0),
            version: AtomicU16::new(PROTOCOL_VERSION),
        }
    }

    /// Connect to the daemon of `dir`, which must be private.
    pub fn connect(dir: &Path) -> io::Result<Client> {
        check_private(dir)?;
        let client = Client::with(Endpoint::Local(dir.join(SOCKET_NAME)));
        let stream = client.open()?;
        *lock(&client.control) = Some(stream);
        Ok(client)
    }

    /// A daemon on another machine, reached through what `transport` opens, the first
    /// time a request needs it and again whenever the stream went. Nothing is opened
    /// here.
    pub fn remote(transport: Transport) -> Client {
        Client::with(Endpoint::Remote(Remote {
            transport,
            mux: Mutex::new(None),
            failed: Mutex::new(None),
        }))
    }

    /// A daemon on another machine, reached over a connection `source` shares: channels are
    /// opened on it when needed, and closing the client never closes it.
    pub fn shared(source: Arc<dyn MuxSource>) -> Client {
        Client::with(Endpoint::Shared(source))
    }

    /// Connect to the daemon of `dir`, starting `daemon` there first if none answers.
    pub fn connect_or_start(
        dir: &Path,
        daemon: &Path,
        idle_exit: Option<Duration>,
    ) -> io::Result<Client> {
        private_dir(dir)?;
        match Client::connect(dir) {
            Ok(client) => return Ok(client),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) => {}
            Err(error) => return Err(error),
        }
        start_daemon(daemon, dir, idle_exit)?;
        let deadline = Instant::now() + START_TIMEOUT;
        loop {
            match Client::connect(dir) {
                Ok(client) => return Ok(client),
                Err(error) if Instant::now() >= deadline => return Err(error),
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
    }

    /// A new connection, greeted, in the newest version both sides speak.
    fn open(&self) -> io::Result<Stream> {
        let timeout = self.request_timeout();
        let mut version = self.version.load(Ordering::Acquire);
        loop {
            // The token is read again for each connection: a daemon started since has
            // another. Through a relay, the relay puts in its machine's.
            let (stream, token) = match &self.endpoint {
                Endpoint::Local(socket) => {
                    let token = match socket.parent() {
                        // A daemon older than the token wrote none.
                        Some(dir) if version >= TOKEN_VERSION => match read_token(dir) {
                            Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
                            other => other?,
                        },
                        _ => String::new(),
                    };
                    (connect_socket(socket)?, token)
                }
                Endpoint::Remote(remote) => (Stream::Mux(remote.mux()?.open()?), String::new()),
                Endpoint::Shared(source) => (Stream::Mux(source.mux()?.open()?), String::new()),
            };
            match hello(&stream, version, &token, timeout)? {
                Hello::Welcome { pid } => {
                    self.daemon_pid.store(pid, Ordering::Release);
                    self.version.store(version, Ordering::Release);
                    return Ok(stream);
                }
                Hello::OtherVersion(message) if version > OLDEST_VERSION => {
                    let _ = message;
                    stream.shutdown();
                    version -= 1;
                }
                Hello::OtherVersion(message) => return Err(refused(message)),
            }
        }
    }

    fn request_timeout(&self) -> Duration {
        match self.endpoint {
            Endpoint::Local(_) => REQUEST_TIMEOUT,
            Endpoint::Remote(_) | Endpoint::Shared(_) => REMOTE_REQUEST_TIMEOUT,
        }
    }

    /// The daemon's process id (on its machine), as of the last connection.
    pub fn daemon_pid(&self) -> u32 {
        self.daemon_pid.load(Ordering::Acquire)
    }

    /// The version spoken with the daemon, as of the last connection.
    pub fn version(&self) -> u16 {
        self.version.load(Ordering::Acquire)
    }

    /// The daemon's socket, for one on this machine.
    pub fn socket(&self) -> Option<&Path> {
        match &self.endpoint {
            Endpoint::Local(socket) => Some(socket),
            Endpoint::Remote(_) | Endpoint::Shared(_) => None,
        }
    }

    /// Whether the daemon is on another machine.
    pub fn is_remote(&self) -> bool {
        matches!(self.endpoint, Endpoint::Remote(_) | Endpoint::Shared(_))
    }

    /// Whether the stream to another machine is open now (always for this machine's).
    pub fn connected(&self) -> bool {
        match &self.endpoint {
            Endpoint::Local(_) => true,
            Endpoint::Remote(remote) => lock(&remote.mux).as_ref().is_some_and(|mux| mux.alive()),
            Endpoint::Shared(source) => source.current().is_some_and(|mux| mux.alive()),
        }
    }

    /// Close the stream to another machine (the ssh process ends); the next request opens
    /// another. Attached sessions lose their connections, and their programs go on.
    pub fn disconnect(&self) {
        *lock(&self.control) = None;
        if let Endpoint::Remote(remote) = &self.endpoint {
            if let Some(mux) = lock(&remote.mux).take() {
                mux.close();
            }
        }
    }

    /// Close the stream to another machine once only the request connection is left on
    /// it (attached sessions let go of theirs after the keys typed before), waiting at
    /// most `wait`; left open if something still uses it then. Blocks: call it off the
    /// editor's thread.
    pub fn disconnect_when_idle(&self, wait: Duration) {
        let remote = match &self.endpoint {
            Endpoint::Remote(remote) => remote,
            // The connection is its owner's to close (when nothing uses it, R26); only
            // the request connection goes.
            Endpoint::Shared(_) => {
                *lock(&self.control) = None;
                return;
            }
            Endpoint::Local(_) => return,
        };
        let deadline = Instant::now() + wait;
        loop {
            let mux = lock(&remote.mux).clone();
            let Some(mux) = mux.filter(|mux| mux.alive()) else {
                return;
            };
            let requests = usize::from(lock(&self.control).is_some());
            if mux.channels() <= requests {
                self.disconnect();
                return;
            }
            if Instant::now() >= deadline {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn request(&self, msg: &Msg, timeout: Duration) -> io::Result<Msg> {
        let mut control = lock(&self.control);
        if control.is_none() {
            *control = Some(self.open()?);
        }
        let version = self.version();
        let result = (|| {
            let stream = control.as_ref().expect("connected above");
            stream.set_read_timeout(Some(timeout))?;
            let (mut reader, mut writer) = (stream, stream);
            write_msg_in(&mut writer, msg, version)?;
            read_msg_in(&mut reader, FRAME_LIMIT, version)?
                .ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof))
        })();
        match result {
            Ok(Msg::Error { message }) => Err(io::Error::other(message)),
            Ok(answer) => Ok(answer),
            Err(error) => {
                // A late answer would be taken for the next one's: start again.
                if let Some(stream) = control.take() {
                    stream.shutdown();
                }
                Err(error)
            }
        }
    }

    fn done(&self, msg: &Msg) -> io::Result<()> {
        match self.request(msg, self.request_timeout())? {
            Msg::Done => Ok(()),
            _ => Err(io::Error::other("edom-ptyd: unexpected answer")),
        }
    }

    /// The daemon's sessions, oldest first.
    pub fn list(&self) -> io::Result<Vec<SessionInfo>> {
        match self.request(&Msg::List, self.request_timeout())? {
            Msg::Sessions(sessions) => Ok(sessions),
            _ => Err(io::Error::other("edom-ptyd: unexpected answer")),
        }
    }

    /// Start a program in a new session; its id. An empty program is the login shell of
    /// the daemon's user, in its home, with its environment under the spec's (version 2).
    pub fn create(&self, spec: &Spec) -> io::Result<String> {
        if spec.program.is_empty() && self.version() < 2 {
            // Asked of a daemon not yet reached, the version is not known yet.
            let _ = self.list();
            if self.version() < 2 {
                return Err(io::Error::other(
                    "edom-ptyd there is too old to start a login shell (protocol 1)",
                ));
            }
        }
        match self.request(&Msg::Create(Box::new(spec.clone())), self.request_timeout())? {
            Msg::Created { id } => Ok(id),
            _ => Err(io::Error::other("edom-ptyd: unexpected answer")),
        }
    }

    /// Stop a session's program; the session goes.
    pub fn kill(&self, id: &str) -> io::Result<()> {
        self.done(&Msg::Kill { id: id.to_owned() })
    }

    pub fn set_meta(&self, id: &str, meta: &str) -> io::Result<()> {
        self.done(&Msg::SetMeta {
            id: id.to_owned(),
            meta: meta.to_owned(),
        })
    }

    /// The names of the program in a session's foreground, waiting at most `timeout`.
    pub fn foreground(&self, id: &str, timeout: Duration) -> io::Result<Vec<String>> {
        match self.request(&Msg::Foreground { id: id.to_owned() }, timeout)? {
            Msg::Names(names) => Ok(names),
            _ => Err(io::Error::other("edom-ptyd: unexpected answer")),
        }
    }

    /// Stop every session and the daemon.
    pub fn shutdown(&self) -> io::Result<()> {
        self.done(&Msg::Shutdown)
    }

    /// Attach to a session at `cols` by `rows` (the daemon resizes it first): its state
    /// now, and what to start a [`crate::Session`] with.
    pub fn attach(&self, id: &str, cols: u16, rows: u16) -> io::Result<Attachment> {
        let stream = self.open()?;
        let version = self.version();
        stream.set_read_timeout(Some(SNAPSHOT_TIMEOUT))?;
        let (mut reader, mut writer) = (&stream, &stream);
        write_msg_in(
            &mut writer,
            &Msg::Attach {
                id: id.to_owned(),
                cols,
                rows,
            },
            version,
        )?;
        let (info, bytes) = match read_msg_in(&mut reader, SNAPSHOT_LIMIT, version)? {
            Some(Msg::Snapshot { info, bytes }) => (*info, bytes),
            Some(Msg::Error { message }) => return Err(io::Error::other(message)),
            _ => return Err(io::Error::other("edom-ptyd: no snapshot")),
        };
        let terminal = Terminal::restore(&bytes)
            .map_err(|error| io::Error::other(format!("cannot restore {id}: {error}")))?;
        // The daemon may have closed its side already (a session that ended), where
        // macOS refuses socket options: nothing then waits to be read for long anyway.
        let _ = stream.set_read_timeout(None);
        let link = Arc::new(Link {
            writer: Mutex::new(stream.try_clone()?),
            version,
            exit: Mutex::new(None),
            resized: Mutex::new(None),
            lost: AtomicBool::new(false),
            taken: AtomicBool::new(false),
            released: AtomicBool::new(false),
            secret: AtomicBool::new(false),
        });
        let io = SessionIo {
            output: Box::new(LinkReader {
                stream,
                buf: Vec::new(),
                at: 0,
                link: link.clone(),
            }),
            input: Box::new(LinkWriter { link: link.clone() }),
            control: Arc::new(LinkControl { link: link.clone() }),
        };
        Ok(Attachment {
            info,
            terminal,
            io,
            link: AttachLink(link),
        })
    }
}

/// An attached session, to be started.
pub struct Attachment {
    /// The session as it was when attached.
    pub info: SessionInfo,
    /// The daemon's terminal, restored: screen, scrollback, modes, title.
    pub terminal: Terminal,
    pub io: SessionIo,
    pub link: AttachLink,
}

/// A handle on an attached connection, besides the session's own.
#[derive(Clone)]
pub struct AttachLink(Arc<Link>);

impl AttachLink {
    /// Let go of the session now: the connection closes and the program goes on.
    pub fn detach(&self) {
        self.0.release();
    }

    /// Whether the session was let go because another client attached to it.
    pub fn taken(&self) -> bool {
        self.0.taken.load(Ordering::Acquire)
    }
}

struct Link {
    writer: Mutex<Stream>,
    version: u16,
    exit: Mutex<Option<Option<i32>>>,
    /// A resize the daemon made, read from the stream and not yet taken by the session.
    resized: Mutex<Option<PtySize>>,
    lost: AtomicBool,
    taken: AtomicBool,
    released: AtomicBool,
    /// What the daemon last said of a secret read ([`Msg::Secret`], version 4).
    secret: AtomicBool,
}

impl Link {
    fn send(&self, msg: &Msg) -> io::Result<()> {
        if self.released.load(Ordering::Acquire) {
            return Err(io::ErrorKind::NotConnected.into());
        }
        let stream = lock(&self.writer);
        let mut writer = &*stream;
        write_msg_in(&mut writer, msg, self.version)
    }

    fn release(&self) {
        if self.released.load(Ordering::Acquire) {
            return;
        }
        let stream = lock(&self.writer);
        let _ = stream.set_write_timeout(Some(Duration::from_millis(200)));
        let mut writer = &*stream;
        let _ = write_msg_in(&mut writer, &Msg::Detach, self.version);
        self.released.store(true, Ordering::Release);
        stream.shutdown();
    }
}

/// The program's output, as the session's reader reads it.
struct LinkReader {
    stream: Stream,
    buf: Vec<u8>,
    at: usize,
    link: Arc<Link>,
}

impl Read for LinkReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        while self.at >= self.buf.len() {
            match read_msg_in(&mut &self.stream, FRAME_LIMIT, self.link.version) {
                Ok(Some(Msg::Output(bytes))) => {
                    self.buf = bytes;
                    self.at = 0;
                }
                Ok(Some(Msg::Resized { cols, rows })) => {
                    // Here in the stream, and not before: the session resizes its
                    // terminal between the bytes written at either size (TERM-0036).
                    *lock(&self.link.resized) = Some(PtySize::cells(cols, rows));
                    return Err(io::ErrorKind::Interrupted.into());
                }
                Ok(Some(Msg::Secret { on })) => {
                    // The session's reader looks at it now, not at the next output.
                    self.link.secret.store(on, Ordering::Release);
                    return Err(io::ErrorKind::Interrupted.into());
                }
                Ok(Some(Msg::Exited { code })) => {
                    *lock(&self.link.exit) = Some(code);
                    return Ok(0);
                }
                Ok(Some(Msg::Detached { .. })) => {
                    self.link.taken.store(true, Ordering::Release);
                    self.link.lost.store(true, Ordering::Release);
                    return Ok(0);
                }
                Ok(Some(_)) => {}
                // Closed or broken: the program may run on.
                Ok(None) | Err(_) => {
                    self.link.lost.store(true, Ordering::Release);
                    return Ok(0);
                }
            }
        }
        let n = out.len().min(self.buf.len() - self.at);
        out[..n].copy_from_slice(&self.buf[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

/// The program's input, as the session's writer writes it.
struct LinkWriter {
    link: Arc<Link>,
}

impl Write for LinkWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let n = bytes.len().min(OUTPUT_CHUNK);
        self.link.send(&Msg::Input(bytes[..n].to_vec()))?;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The rest of the program, through the daemon.
struct LinkControl {
    link: Arc<Link>,
}

impl Control for LinkControl {
    fn resize(&self, size: PtySize) -> io::Result<()> {
        self.link.send(&Msg::Resize {
            cols: size.cols,
            rows: size.rows,
        })
    }

    fn resizes_in_band(&self) -> bool {
        self.link.version >= 2
    }

    fn take_resize(&self) -> Option<PtySize> {
        lock(&self.link.resized).take()
    }

    fn signal(&self, signal: Signal) -> io::Result<()> {
        let signal = match signal {
            Signal::Interrupt => WireSignal::Interrupt,
            Signal::Terminate => WireSignal::Terminate,
            Signal::Hangup => WireSignal::Hangup,
            Signal::Kill => WireSignal::Kill,
        };
        self.link.send(&Msg::Signal(signal))
    }

    fn kill(&self) {
        let _ = self.link.send(&Msg::Terminate);
    }

    fn wait(&self) -> Option<i32> {
        lock(&self.link.exit).unwrap_or(None)
    }

    fn release(&self) {
        self.link.release();
    }

    fn release_in_order(&self) -> bool {
        true
    }

    fn lost(&self) -> bool {
        self.link.lost.load(Ordering::Acquire) || lock(&self.link.exit).is_none()
    }

    fn colors(&self, colors: &Colors) {
        let _ = self.link.send(&Msg::Colors(Box::new(colors.clone())));
    }

    /// What the daemon said last: it looks at the pty, which is its (R173). Unknown from a
    /// daemon older than version 4.
    fn reads_secret(&self) -> Option<bool> {
        (self.link.version >= SECRET_VERSION).then(|| self.link.secret.load(Ordering::Acquire))
    }
}
