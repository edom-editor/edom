//! Test support: a scriptable fake Lisp peer, for this crate's tests, tests/integration and the
//! bench. Nothing here is used by the host itself.
//!
//! A peer script is a closure run on its own thread with the Lisp end of a socket pair:
//!
//! ```
//! use edom_core::Editor;
//! use edom_lisp_host::{testing, LispHost};
//! use std::time::Duration;
//!
//! let (stream, peer) = testing::spawn_peer(|mut peer| {
//!     peer.handshake().unwrap();
//!     peer.ready().unwrap();
//! });
//! let mut editor = Editor::new();
//! let host = LispHost::from_stream(stream, &mut editor, Duration::from_secs(5)).unwrap();
//! assert_eq!(host.runtime(), testing::FAKE_RUNTIME);
//! peer.join().unwrap();
//! ```

use std::collections::VecDeque;
use std::fmt;
use std::io::{self, BufReader, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use edom_core::{BufferId, Effect, InvokeId, Op, Query, SourceLoc, Value, WireError};
use edom_protocol::{
    read_frame, write_frame, CoreToLisp, DecodeError, FrameError, Invoke, LispToCore, RequestId,
    Sexp, PROTOCOL_VERSION,
};

use crate::{Session, Waker};

/// The `runtime` string the fake peer sends in `hello`.
pub const FAKE_RUNTIME: &str = "fake-peer";

/// The package a fake peer's requests name unless told otherwise: its "init file".
pub const FAKE_PACKAGE: &str = "fake-peer/init.rkt";

/// Why a fake peer step failed.
#[derive(Debug)]
pub enum PeerError {
    /// The host closed the connection.
    Closed,
    Frame(FrameError),
    Decode(DecodeError),
    /// A message other than the one the script was waiting for.
    Unexpected(Box<CoreToLisp>),
    /// The core answered a request of the reference runtime with an error.
    Rejected(WireError),
}

impl fmt::Display for PeerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PeerError::Closed => f.write_str("the host closed the connection"),
            PeerError::Frame(e) => write!(f, "{e}"),
            PeerError::Decode(e) => write!(f, "{e}"),
            PeerError::Unexpected(message) => {
                write!(f, "unexpected message {}", message.to_sexp())
            }
            PeerError::Rejected(error) => write!(f, "request rejected: {error}"),
        }
    }
}

impl std::error::Error for PeerError {}

impl From<FrameError> for PeerError {
    fn from(error: FrameError) -> Self {
        match error {
            FrameError::Closed => PeerError::Closed,
            other => PeerError::Frame(other),
        }
    }
}

/// The reply to one request: the core's value or its error.
pub type Reply = Result<Value, WireError>;

/// How a fake runtime runs one invoke: the command's result, which the caller sends as
/// `done`.
pub type ServeFn = fn(&mut FakePeer, &Invoke) -> Result<Result<(), WireError>, PeerError>;

/// The Lisp end of a connection, driven step by step. All calls block.
pub struct FakePeer {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
    next_request: RequestId,
    /// Invokes that arrived while waiting for a reply.
    invokes: VecDeque<Invoke>,
    /// The package its requests name (protocol 21), as a runtime names the package whose
    /// code runs ([`FakePeer::as_package`]): [`FAKE_PACKAGE`] at first, the owner's init
    /// file of a host over a connected stream (`LispHost::from_stream` takes every package
    /// as the owner's); `None`, a request that names none, which is nobody's.
    package: Option<String>,
}

impl FakePeer {
    pub fn new(stream: UnixStream) -> io::Result<FakePeer> {
        Ok(FakePeer {
            reader: BufReader::new(stream.try_clone()?),
            writer: stream,
            next_request: 1,
            invokes: VecDeque::new(),
            package: Some(FAKE_PACKAGE.to_owned()),
        })
    }

    /// Name `package` in the requests sent from now on (`None`: none), as the
    /// runtime does for the package whose code makes them (spec/security/principals.md#R57).
    pub fn as_package(&mut self, package: Option<&str>) {
        self.package = package.map(str::to_owned);
    }

    /// Connect to a host's listening socket, as a spawned runtime does.
    pub fn connect(socket: &Path) -> io::Result<FakePeer> {
        FakePeer::new(UnixStream::connect(socket)?)
    }

    // ----- raw access ----------------------------------------------------------------------

    pub fn send(&mut self, message: &LispToCore) -> Result<(), PeerError> {
        Ok(write_frame(&mut self.writer, &message.to_sexp())?)
    }

    /// Send a frame with an arbitrary payload (malformed messages, unknown tags, bad syntax).
    pub fn send_text(&mut self, payload: &str) -> io::Result<()> {
        let len = u32::try_from(payload.len()).map_err(io::Error::other)?;
        let mut bytes = len.to_be_bytes().to_vec();
        bytes.extend_from_slice(payload.as_bytes());
        self.send_bytes(&bytes)
    }

    /// Write raw bytes with no framing (bad length prefixes, truncated frames).
    pub fn send_bytes(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.writer.write_all(bytes)?;
        self.writer.flush()
    }

    /// Make [`FakePeer::recv`] fail after `timeout` instead of waiting for ever (`None`).
    pub fn set_read_timeout(&mut self, timeout: Option<std::time::Duration>) -> io::Result<()> {
        self.reader.get_ref().set_read_timeout(timeout)
    }

    /// The next message from the host.
    pub fn recv(&mut self) -> Result<CoreToLisp, PeerError> {
        let datum: Sexp = read_frame(&mut self.reader)?;
        CoreToLisp::from_sexp(&datum).map_err(PeerError::Decode)
    }

    /// Allocate a request id (for hand-built requests).
    /// Number the requests sent from now on from `next`, as a sandboxed runtime numbers its
    /// own from its base (`--id-base`).
    pub fn set_next_request(&mut self, next: RequestId) {
        self.next_request = next;
    }

    pub fn fresh_id(&mut self) -> RequestId {
        let id = self.next_request;
        self.next_request += 1;
        id
    }

    /// Block until the host closes the connection, discarding what it sends.
    pub fn wait_closed(&mut self) {
        while self.recv().is_ok() {}
    }

    /// Close the connection.
    pub fn close(self) {
        let _ = self.writer.shutdown(Shutdown::Both);
    }

    // ----- handshake -----------------------------------------------------------------------

    /// Send `hello` with the given protocol version.
    pub fn hello(&mut self, protocol: i64) -> Result<(), PeerError> {
        self.send(&LispToCore::Hello {
            protocol,
            runtime: FAKE_RUNTIME.to_owned(),
        })
    }

    /// Send `hello` and wait for `welcome`. Follow with registrations and [`FakePeer::ready`].
    pub fn handshake(&mut self) -> Result<(), PeerError> {
        self.hello(PROTOCOL_VERSION)?;
        match self.recv()? {
            CoreToLisp::Welcome { protocol } if protocol == PROTOCOL_VERSION => Ok(()),
            other => Err(PeerError::Unexpected(Box::new(other))),
        }
    }

    pub fn ready(&mut self) -> Result<(), PeerError> {
        self.send(&LispToCore::Ready)
    }

    // ----- requests ------------------------------------------------------------------------

    /// Wait for the reply to request `id`. Invokes that arrive first are kept for
    /// [`FakePeer::next_invoke`]; hooks are dropped.
    pub fn reply_to(&mut self, id: RequestId) -> Result<Reply, PeerError> {
        loop {
            match self.recv()? {
                CoreToLisp::Reply { id: got, result } if got == id => return Ok(result),
                CoreToLisp::Invoke(invoke) => self.invokes.push_back(invoke),
                CoreToLisp::Hook { .. } | CoreToLisp::Event { .. } => {}
                other => return Err(PeerError::Unexpected(Box::new(other))),
            }
        }
    }

    /// Send the request built from a fresh id and wait for its reply.
    pub fn request(
        &mut self,
        build: impl FnOnce(RequestId) -> LispToCore,
    ) -> Result<Reply, PeerError> {
        let id = self.fresh_id();
        self.send(&build(id))?;
        self.reply_to(id)
    }

    pub fn define_command(
        &mut self,
        name: &str,
        effect: Effect,
        doc: &str,
        file: &str,
        line: u32,
    ) -> Result<Reply, PeerError> {
        let package = self.package.clone();
        self.request(|id| LispToCore::DefineCommand {
            id,
            name: name.to_owned(),
            effect,
            doc: doc.to_owned(),
            source: SourceLoc {
                file: file.to_owned(),
                line,
            },
            package,
        })
    }

    pub fn bind_key(&mut self, layer: &str, key: &str, command: &str) -> Result<Reply, PeerError> {
        let package = self.package.clone();
        self.request(|id| LispToCore::BindKey {
            id,
            layer: layer.to_owned(),
            key: key.to_owned(),
            command: command.to_owned(),
            label: None,
            package,
            invoke: None,
        })
    }

    /// `label-key` (protocol 6): name a key sequence of `layer` for which-key.
    pub fn label_key(
        &mut self,
        layer: &str,
        key: &str,
        label: Option<&str>,
    ) -> Result<Reply, PeerError> {
        let package = self.package.clone();
        self.request(|id| LispToCore::LabelKey {
            id,
            layer: layer.to_owned(),
            key: key.to_owned(),
            label: label.map(str::to_owned),
            package,
            invoke: None,
        })
    }

    /// `run-command` outside any invoke (protocol 6), as an init file does while it loads.
    pub fn run_command_loading(
        &mut self,
        command: &str,
        args: Vec<Value>,
    ) -> Result<Reply, PeerError> {
        let package = self.package.clone();
        self.request(|id| LispToCore::RunCommand {
            id,
            invoke: None,
            buffer: None,
            command: command.to_owned(),
            args,
            prefix_arg: None,
            package,
            original: false,
        })
    }

    pub fn query(&mut self, buffer: BufferId, query: Query) -> Result<Reply, PeerError> {
        let package = self.package.clone();
        self.request(|id| LispToCore::Query {
            id,
            buffer,
            query,
            invoke: None,
            package,
        })
    }

    pub fn ops(
        &mut self,
        invoke: Option<InvokeId>,
        buffer: BufferId,
        ops: Vec<Op>,
    ) -> Result<Reply, PeerError> {
        let package = self.package.clone();
        self.request(|id| LispToCore::Ops {
            id,
            invoke,
            buffer,
            base: None,
            ops,
            package,
        })
    }

    /// Like [`FakePeer::ops`] with a base revision.
    pub fn ops_based(
        &mut self,
        buffer: BufferId,
        base: u64,
        ops: Vec<Op>,
    ) -> Result<Reply, PeerError> {
        let package = self.package.clone();
        self.request(|id| LispToCore::Ops {
            id,
            invoke: None,
            buffer,
            base: Some(base),
            ops,
            package,
        })
    }

    /// Send `run-command` for `invoke` in the invoke's buffer and return the request's id.
    /// The reply comes at once for a native command ([`FakePeer::reply_to`]); for a Lisp
    /// command an `invoke` naming this request comes first.
    pub fn send_run_command(
        &mut self,
        invoke: InvokeId,
        command: &str,
        args: Vec<Value>,
        prefix_arg: Option<i64>,
    ) -> Result<RequestId, PeerError> {
        let id = self.fresh_id();
        let package = self.package.clone();
        self.send(&LispToCore::RunCommand {
            id,
            invoke: Some(invoke),
            buffer: None,
            command: command.to_owned(),
            args,
            prefix_arg,
            package,
            original: false,
        })?;
        Ok(id)
    }

    /// Run a native command for `invoke` and wait for the reply. A Lisp command would make
    /// this wait forever: use [`FakePeer::run_command_serving`] for one.
    pub fn run_command(
        &mut self,
        invoke: InvokeId,
        command: &str,
        args: Vec<Value>,
    ) -> Result<Reply, PeerError> {
        let id = self.send_run_command(invoke, command, args, None)?;
        self.reply_to(id)
    }

    /// Run a command for `invoke` the way a runtime does: while waiting for the reply, an
    /// `invoke` that names the request is run with `serve` and answered with `done`.
    pub fn run_command_serving(
        &mut self,
        invoke: InvokeId,
        command: &str,
        args: Vec<Value>,
        serve: ServeFn,
    ) -> Result<Reply, PeerError> {
        let id = self.send_run_command(invoke, command, args, None)?;
        loop {
            match self.recv()? {
                CoreToLisp::Reply { id: got, result } if got == id => return Ok(result),
                CoreToLisp::Invoke(inner) if inner.request == Some(id) => {
                    let result = serve(self, &inner)?;
                    self.done(inner.id, result)?;
                }
                CoreToLisp::Invoke(invoke) => self.invokes.push_back(invoke),
                CoreToLisp::Hook { .. } | CoreToLisp::Event { .. } | CoreToLisp::Cancel { .. } => {}
                other => return Err(PeerError::Unexpected(Box::new(other))),
            }
        }
    }

    /// Ask for a new buffer. The reply is `(ID "name")`.
    pub fn create_buffer(
        &mut self,
        invoke: Option<InvokeId>,
        name: &str,
        text: &str,
        show: bool,
    ) -> Result<Reply, PeerError> {
        self.request(|id| LispToCore::CreateBuffer {
            id,
            invoke,
            name: name.to_owned(),
            text: text.to_owned(),
            show,
            package: None,
        })
    }

    /// Ask for `after-change` hooks.
    pub fn subscribe(&mut self, event: &str) -> Result<Reply, PeerError> {
        let event = event.to_owned();
        let package = self.package.clone();
        self.request(|id| LispToCore::Subscribe {
            id,
            event,
            handler: None,
            function: None,
            package,
            buffer: None,
        })
    }

    /// Subscribe handler `handler` (named `function`) to the named event `event`
    /// (protocol 11).
    pub fn add_hook(
        &mut self,
        event: &str,
        handler: u64,
        function: &str,
    ) -> Result<Reply, PeerError> {
        let (event, function) = (event.to_owned(), function.to_owned());
        let package = self.package.clone();
        self.request(|id| LispToCore::Subscribe {
            id,
            event,
            handler: Some(handler),
            function: Some(function),
            package,
            buffer: None,
        })
    }

    /// Unsubscribe handler `handler` (protocol 11).
    pub fn remove_hook(&mut self, handler: u64) -> Result<Reply, PeerError> {
        self.request(|id| LispToCore::Unsubscribe { id, handler })
    }

    /// The next `hook` or `cancel` from the host; invokes that arrive first are kept for
    /// [`FakePeer::next_invoke`].
    pub fn next_notice(&mut self) -> Result<CoreToLisp, PeerError> {
        loop {
            match self.recv()? {
                CoreToLisp::Invoke(invoke) => self.invokes.push_back(invoke),
                notice @ (CoreToLisp::Hook { .. }
                | CoreToLisp::Event { .. }
                | CoreToLisp::Cancel { .. }) => return Ok(notice),
                other => return Err(PeerError::Unexpected(Box::new(other))),
            }
        }
    }

    // ----- invokes -------------------------------------------------------------------------

    /// The next `invoke` from the host.
    pub fn next_invoke(&mut self) -> Result<Invoke, PeerError> {
        if let Some(invoke) = self.invokes.pop_front() {
            return Ok(invoke);
        }
        loop {
            match self.recv()? {
                CoreToLisp::Invoke(invoke) => return Ok(invoke),
                CoreToLisp::Hook { .. } | CoreToLisp::Event { .. } | CoreToLisp::Cancel { .. } => {}
                other => return Err(PeerError::Unexpected(Box::new(other))),
            }
        }
    }

    pub fn done(&mut self, id: InvokeId, result: Result<(), WireError>) -> Result<(), PeerError> {
        self.send(&LispToCore::Done {
            id,
            result: result.map(|()| Value::nil()),
        })
    }

    /// `done` with the value the command or function returned (protocol 26).
    pub fn done_with(
        &mut self,
        id: InvokeId,
        result: Result<Value, WireError>,
    ) -> Result<(), PeerError> {
        self.send(&LispToCore::Done { id, result })
    }

    pub fn gc_pause(&mut self, us: u64, major: bool) -> Result<(), PeerError> {
        self.send(&LispToCore::GcPause { us, major })
    }
}

/// A connected pair: the host's end and a fake peer on the other.
pub fn pair() -> io::Result<(UnixStream, FakePeer)> {
    let (host_end, peer_end) = UnixStream::pair()?;
    Ok((host_end, FakePeer::new(peer_end)?))
}

/// Run `script` on a new thread as the Lisp peer. Returns the host's end of the connection and
/// the thread's handle; join it to surface panics in the script.
///
/// # Panics
/// If the socket pair or the thread cannot be created.
pub fn spawn_peer<F>(script: F) -> (UnixStream, JoinHandle<()>)
where
    F: FnOnce(FakePeer) + Send + 'static,
{
    let (host_end, peer) = pair().expect("socket pair");
    let handle = thread::Builder::new()
        .name("fake-lisp-peer".to_owned())
        .spawn(move || script(peer))
        .expect("spawn fake peer thread");
    (host_end, handle)
}

// ----- a reference runtime ---------------------------------------------------------------------

/// Name, key and source of the command [`serve_upcase`] registers.
pub const UPCASE_COMMAND: &str = "upcase-word-at-point";
pub const UPCASE_KEY: &str = "C-c u";
pub const UPCASE_SOURCE: (&str, u32) = ("lisp/examples/commands.rkt", 12);

fn expect_ok(reply: Reply) -> Result<Value, PeerError> {
    reply.map_err(PeerError::Rejected)
}

/// Register [`UPCASE_COMMAND`] on [`UPCASE_KEY`]. Call between `handshake` and `ready`.
pub fn register_upcase(peer: &mut FakePeer) -> Result<(), PeerError> {
    let (file, line) = UPCASE_SOURCE;
    expect_ok(peer.define_command(
        UPCASE_COMMAND,
        Effect::Reversible,
        "Convert the word at point to upper case.",
        file,
        line,
    )?)?;
    expect_ok(peer.bind_key("global", UPCASE_KEY, UPCASE_COMMAND)?)?;
    Ok(())
}

/// Run upcase-word-at-point for `invoke` the way a real command would: two queries, then a delete batch
/// and an insert batch (so the invoke spans several transactions), without sending `done`.
/// It upcases from point to the end of the next word, like Emacs.
pub fn upcase_word(peer: &mut FakePeer, invoke: &Invoke) -> Result<(), PeerError> {
    let buffer = invoke.buffer;
    let as_int = |value: Value| match value {
        Value::Int(n) => u64::try_from(n).unwrap_or(0),
        _ => 0,
    };
    let point = as_int(expect_ok(peer.query(buffer, Query::Point)?)?);
    let max = as_int(expect_ok(peer.query(buffer, Query::PointMax)?)?);
    let rest = match expect_ok(peer.query(
        buffer,
        Query::BufferSubstring {
            start: point,
            end: max,
        },
    )?)? {
        Value::Str(text) => text,
        _ => String::new(),
    };
    let chars: Vec<char> = rest.chars().collect();
    let skip = chars.iter().take_while(|c| !c.is_alphanumeric()).count();
    let word = chars[skip..]
        .iter()
        .take_while(|c| c.is_alphanumeric())
        .count();
    if word == 0 {
        return Ok(());
    }
    let (start, end) = (point + skip as u64, point + (skip + word) as u64);
    let upper: String = chars[skip..skip + word]
        .iter()
        .flat_map(|c| c.to_uppercase())
        .collect();
    let new_end = start + upper.chars().count() as u64;
    expect_ok(peer.ops(Some(invoke.id), buffer, vec![Op::Delete { start, end }])?)?;
    expect_ok(peer.ops(
        Some(invoke.id),
        buffer,
        vec![
            Op::Insert {
                pos: start,
                text: upper,
            },
            Op::SetPoint { pos: new_end },
        ],
    )?)?;
    Ok(())
}

/// Name and key of a command of the reference runtime that is built on `run-command`: it
/// runs [`UPCASE_COMMAND`], a command of the same runtime, twice, and then the native
/// `forward-char`. One undo takes all of it back.
pub const UPCASE_TWO_COMMAND: &str = "upcase-two-words";
pub const UPCASE_TWO_KEY: &str = "C-c U";

/// Register [`UPCASE_TWO_COMMAND`] on [`UPCASE_TWO_KEY`]. Call between `handshake` and
/// `ready`, next to [`register_upcase`].
pub fn register_upcase_two(peer: &mut FakePeer) -> Result<(), PeerError> {
    let (file, _) = UPCASE_SOURCE;
    expect_ok(peer.define_command(
        UPCASE_TWO_COMMAND,
        Effect::Reversible,
        "Convert two words to upper case by running upcase-word-at-point twice.",
        file,
        30,
    )?)?;
    expect_ok(peer.bind_key("global", UPCASE_TWO_KEY, UPCASE_TWO_COMMAND)?)?;
    Ok(())
}

/// Run one invoke of the reference runtime and return the command's result, without
/// sending `done`. [`UPCASE_COMMAND`] runs [`upcase_word`]; [`UPCASE_TWO_COMMAND`] runs
/// that command twice through `run-command`, serving the nested invokes itself, and then
/// `forward-char`; other commands fail with `unknown-command`.
pub fn run_reference(
    peer: &mut FakePeer,
    invoke: &Invoke,
) -> Result<Result<(), WireError>, PeerError> {
    match invoke.command.as_str() {
        UPCASE_COMMAND => {
            upcase_word(peer, invoke)?;
            Ok(Ok(()))
        }
        UPCASE_TWO_COMMAND => {
            for _ in 0..2 {
                let reply =
                    peer.run_command_serving(invoke.id, UPCASE_COMMAND, Vec::new(), run_reference)?;
                if let Err(error) = reply {
                    return Ok(Err(error));
                }
            }
            Ok(peer
                .run_command(invoke.id, "forward-char", Vec::new())?
                .map(|_| ()))
        }
        other => Ok(Err(WireError::new(
            edom_core::error_kind::UNKNOWN_COMMAND,
            format!("no command {other}"),
        ))),
    }
}

/// A complete small runtime: handshake, register upcase-word-at-point, then [`serve_invokes`].
pub fn serve_upcase(mut peer: FakePeer) -> Result<(), PeerError> {
    peer.handshake()?;
    register_upcase(&mut peer)?;
    peer.ready()?;
    serve_invokes(peer)
}

/// Serve invokes with [`run_reference`] until the host closes the connection.
pub fn serve_invokes(mut peer: FakePeer) -> Result<(), PeerError> {
    loop {
        let invoke = match peer.next_invoke() {
            Ok(invoke) => invoke,
            Err(PeerError::Closed) => return Ok(()),
            Err(error) => return Err(error),
        };
        let result = match run_reference(&mut peer, &invoke) {
            Ok(result) => result,
            Err(PeerError::Closed) => return Ok(()),
            Err(error) => return Err(error),
        };
        peer.done(invoke.id, result)?;
    }
}

// ----- waiting without sleeping ----------------------------------------------------------------

/// The receiving side of a [`Waker`] made by [`wake_channel`].
pub struct WakeSignal {
    rx: Receiver<()>,
}

impl WakeSignal {
    /// Wait for the next wake-up. Returns `false` on timeout.
    pub fn wait(&self, timeout: Duration) -> bool {
        self.rx.recv_timeout(timeout).is_ok()
    }
}

/// A waker that signals a channel, so a test or bench can block until the host has something
/// to pump instead of sleeping.
pub fn wake_channel() -> (Waker, WakeSignal) {
    let (tx, rx) = mpsc::channel();
    let waker: Waker = Arc::new(move || {
        let _ = tx.send(());
    });
    (waker, WakeSignal { rx })
}

/// Pump `session` each time the host wakes until at least `count` background invocations have
/// completed, or `timeout` passes. Returns the completions seen.
pub fn pump_until_completed(
    session: &mut Session,
    wake: &WakeSignal,
    count: usize,
    timeout: Duration,
) -> Vec<(InvokeId, Result<(), WireError>)> {
    let deadline = Instant::now() + timeout;
    let mut completed = session.pump();
    while completed.len() < count {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() || !wake.wait(remaining) {
            completed.extend(session.pump());
            break;
        }
        completed.extend(session.pump());
    }
    completed
}

// ----- the boundary a guarded principal crosses ----------------------------------------------

/// The owner's init file of a [`GuardedHost`].
pub const OWNER_INIT: &str = "init.rkt";
/// The guarded package of a [`GuardedHost`]: not the owner's code.
pub const GUARDED: &str = "pkg/guarded.rkt";

/// The guarded packages of a [`GuardedHost`]'s sandbox.
pub const SANDBOXED: [&str; 2] = [GUARDED, "pkg/other.rkt"];

/// Which fake runtime a request goes through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Owner,
    Sandbox,
}

/// A session's runtimes, faked, behind the real `LispHost`s (SEC-0168 step 1): the owner's
/// runtime holding his init file [`OWNER_INIT`] and nothing guarded, and the sandbox
/// holding guarded packages [`SANDBOXED`] ([`GUARDED`] first). For tests of the security
/// rules that send each request as a runtime would, through the connection it would come
/// on, so that the host decides whose it is (spec/security/principals.md#R69). Nothing here
/// names a principal inside the core: an invoke of a package's command is started by the
/// host as a key's would be, and every request is served by the host of its connection.
pub struct GuardedHost {
    /// The owner's runtime's host and its fake runtime.
    pub host: crate::LispHost,
    pub peer: FakePeer,
    /// The sandbox's.
    pub sandbox: crate::LispHost,
    pub sandbox_peer: FakePeer,
    pub editor: edom_core::Editor,
    mail: crate::route::Mail,
}

impl GuardedHost {
    /// The editor `editor` with the owner's runtime and the sandbox faked over socket pairs:
    /// its owner packages are [`OWNER_INIT`] alone.
    pub fn new(mut editor: edom_core::Editor) -> GuardedHost {
        let (owner_mail, sandbox_mail) = crate::route::Mail::pair();
        let (host_end, mut peer) = pair().expect("a socket pair");
        let (sandbox_end, mut sandbox_peer) = pair().expect("a socket pair");
        let mut host = crate::LispHost::over(host_end, None, owner_mail.clone()).expect("a host");
        host.set_packages_for_tests(&[OWNER_INIT]);
        let mut sandbox = crate::LispHost::over(sandbox_end, None, sandbox_mail).expect("a host");
        sandbox.set_packages_for_tests(&SANDBOXED);
        editor.set_owner_packages([OWNER_INIT.to_owned()]);
        // The sandbox's requests are numbered from its base, as its runtime numbers them.
        sandbox_peer.next_request = crate::route::SANDBOX_ID_BASE + 1;
        // A request the host does not answer fails the test rather than hanging it.
        for p in [&mut peer, &mut sandbox_peer] {
            p.set_read_timeout(Some(Duration::from_secs(5)))
                .expect("a read timeout");
        }
        GuardedHost {
            host,
            peer,
            sandbox,
            sandbox_peer,
            editor,
            mail: owner_mail,
        }
    }

    /// The connection `message` comes on: an invoke's runtime's, else the sandbox's for a
    /// package it holds, else the owner's.
    pub fn side_of(message: &LispToCore) -> Side {
        let invoke = match message {
            LispToCore::Ops { invoke, .. }
            | LispToCore::Query { invoke, .. }
            | LispToCore::RunCommand { invoke, .. }
            | LispToCore::ReadFromMinibuffer { invoke, .. }
            | LispToCore::CreateBuffer { invoke, .. }
            | LispToCore::ProcessStart { invoke, .. }
            | LispToCore::ProcessSend { invoke, .. }
            | LispToCore::ProcessClose { invoke, .. }
            | LispToCore::ProcessKill { invoke, .. }
            | LispToCore::File { invoke, .. }
            | LispToCore::BindKey { invoke, .. }
            | LispToCore::UnbindKey { invoke, .. }
            | LispToCore::LabelKey { invoke, .. }
            | LispToCore::Advise { invoke, .. } => *invoke,
            _ => None,
        };
        if let Some(invoke) = invoke {
            return match crate::route::Role::of_id(invoke) {
                crate::route::Role::Owner => Side::Owner,
                _ => Side::Sandbox,
            };
        }
        match message
            .package_claims()
            .iter()
            .any(|p| SANDBOXED.contains(p))
        {
            true => Side::Sandbox,
            false => Side::Owner,
        }
    }

    fn parts(&mut self, side: Side) -> (&mut crate::LispHost, &mut FakePeer) {
        match side {
            Side::Owner => (&mut self.host, &mut self.peer),
            Side::Sandbox => (&mut self.sandbox, &mut self.sandbox_peer),
        }
    }

    /// The fake runtime of `side`.
    pub fn peer_of(&mut self, side: Side) -> &mut FakePeer {
        self.parts(side).1
    }

    /// Serve `message` on `side`'s connection, then what goes between the runtimes (a
    /// `run-command` of the other's command), as the session does.
    fn deliver(&mut self, side: Side, message: LispToCore) {
        let editor = &mut self.editor;
        let host = match side {
            Side::Owner => &mut self.host,
            Side::Sandbox => &mut self.sandbox,
        };
        host.handle(
            editor,
            crate::conn::Incoming::Message(Box::new(Ok(message))),
        );
        self.settle();
    }

    /// Hand each runtime the `run-command`s of its commands the other made, and answer
    /// those that ended.
    pub fn settle(&mut self) {
        for forward in self.mail.take_forwards() {
            match forward.to {
                crate::route::Role::Owner => self.host.invoke_forwarded(&mut self.editor, forward),
                _ => self.sandbox.invoke_forwarded(&mut self.editor, forward),
            }
        }
        self.host.answer_forwarded(&mut self.editor);
        self.sandbox.answer_forwarded(&mut self.editor);
    }

    /// Send the request `build` makes on the connection [`GuardedHost::side_of`] says and do
    /// not wait for its answer (a `run-command` of a Lisp command is answered when that
    /// command is done). Returns its id.
    pub fn send(&mut self, build: impl FnOnce(RequestId) -> LispToCore) -> RequestId {
        let probe = build(0);
        let side = Self::side_of(&probe);
        self.send_on(side, |id| with_id(probe, id))
    }

    /// [`GuardedHost::send`] on `side`'s connection, whatever the message names.
    pub fn send_on(
        &mut self,
        side: Side,
        build: impl FnOnce(RequestId) -> LispToCore,
    ) -> RequestId {
        let id = self.peer_of(side).fresh_id();
        let message = build(id);
        self.deliver(side, message);
        id
    }

    /// Define Lisp command `name` of `package` with class `effect`, as `define-command`
    /// through the host of the runtime holding `package` does.
    pub fn define(&mut self, name: &str, effect: Effect, package: &str) {
        let package = package.to_owned();
        let name = name.to_owned();
        self.request(move |id| LispToCore::DefineCommand {
            id,
            name,
            effect,
            doc: String::new(),
            source: SourceLoc {
                file: package.clone(),
                line: 1,
            },
            package: Some(package),
        })
        .expect("defined");
    }

    /// Start Lisp command `name` (of [`GUARDED`] unless defined before) as a key would:
    /// the editor's dispatch hands it to the host of the runtime that defined it, which
    /// sends the invoke and leaves it running. Returns the invoke's id.
    pub fn start(&mut self, name: &str, effect: Effect) -> InvokeId {
        if self.editor.command(name).is_none() {
            self.define(name, effect, GUARDED);
        }
        let edom_core::KeyOutcome::Remote(invocation) = self.editor.run_command(name, None) else {
            panic!("{name} is not a Lisp command");
        };
        let side = match self
            .mail
            .runtime_of(&self.editor, &invocation.command, &invocation.args)
        {
            crate::route::Role::Owner => Side::Owner,
            _ => Side::Sandbox,
        };
        let editor = &mut self.editor;
        let host = match side {
            Side::Owner => &mut self.host,
            Side::Sandbox => &mut self.sandbox,
        };
        let outcome = host.invoke(editor, invocation, Duration::ZERO);
        let crate::InvokeOutcome::Background(id) = outcome else {
            panic!("{name} did not go on: {outcome:?}");
        };
        let invoke = self.peer_of(side).next_invoke().expect("the invoke");
        assert_eq!(invoke.id, id);
        id
    }

    /// Send the request `build` makes, as the runtime does, and the host's answer.
    pub fn request(
        &mut self,
        build: impl FnOnce(RequestId) -> LispToCore,
    ) -> Result<Value, WireError> {
        let probe = build(0);
        let side = Self::side_of(&probe);
        self.request_on(side, move |id| with_id(probe, id))
    }

    /// [`GuardedHost::request`] on `side`'s connection, whatever the message names: what
    /// a runtime that claims another's package would send.
    pub fn request_on(
        &mut self,
        side: Side,
        build: impl FnOnce(RequestId) -> LispToCore,
    ) -> Result<Value, WireError> {
        let id = self.peer_of(side).fresh_id();
        let message = build(id);
        self.deliver(side, message);
        match self.peer_of(side).reply_to(id) {
            Ok(reply) => reply,
            Err(error) => panic!("no answer to request {id}: {error}"),
        }
    }

    /// `run-command` of `command` with `args` for `invoke`, in its buffer, from the code of
    /// `package`.
    pub fn run(
        &mut self,
        invoke: InvokeId,
        package: &str,
        command: &str,
        args: Vec<Value>,
    ) -> Result<Value, WireError> {
        let (package, command) = (package.to_owned(), command.to_owned());
        self.request(move |id| LispToCore::RunCommand {
            id,
            invoke: Some(invoke),
            buffer: None,
            command,
            args,
            prefix_arg: None,
            package: Some(package),
            original: false,
        })
    }

    /// A batch of `ops` on `buffer` for `invoke` (or none), from the code of `package`.
    pub fn ops(
        &mut self,
        invoke: Option<InvokeId>,
        package: Option<&str>,
        buffer: BufferId,
        ops: Vec<Op>,
    ) -> Result<Value, WireError> {
        let package = package.map(str::to_owned);
        self.request(move |id| LispToCore::Ops {
            id,
            invoke,
            buffer,
            base: None,
            ops,
            package,
        })
    }

    /// A query of `buffer` for `invoke` (or none), from the code of `package`.
    pub fn query(
        &mut self,
        invoke: Option<InvokeId>,
        package: Option<&str>,
        buffer: BufferId,
        query: Query,
    ) -> Result<Value, WireError> {
        let package = package.map(str::to_owned);
        self.request(move |id| LispToCore::Query {
            id,
            buffer,
            query,
            invoke,
            package,
        })
    }

    /// `read-from-minibuffer` for `invoke` (or none) from the code of `package`: `Ok` when
    /// a prompt opened (nothing answers it here), else the refusal.
    pub fn read(
        &mut self,
        invoke: Option<InvokeId>,
        package: Option<&str>,
        prompt: &str,
    ) -> Result<(), WireError> {
        let probe = LispToCore::ReadFromMinibuffer {
            id: 0,
            invoke,
            package: package.map(str::to_owned),
            prompt: prompt.to_owned(),
            initial: String::new(),
            candidates: Vec::new(),
            require_match: false,
            history: None,
            category: None,
            kind: None,
            dir: None,
            default: None,
        };
        let side = Self::side_of(&probe);
        let id = self.peer_of(side).fresh_id();
        let message = with_id(probe, id);
        let before = self.editor.minibuffer().map(edom_core::Minibuffer::serial);
        self.deliver(side, message);
        let now = self.editor.minibuffer().map(edom_core::Minibuffer::serial);
        if now.is_some() && now != before {
            return Ok(());
        }
        match self.peer_of(side).reply_to(id) {
            Ok(Err(error)) => Err(error),
            Ok(Ok(value)) => panic!("answered {value:?} without a prompt"),
            Err(error) => panic!("no answer to read-from-minibuffer: {error}"),
        }
    }
}

/// `message` with request id `id`.
fn with_id(mut message: LispToCore, new: RequestId) -> LispToCore {
    match &mut message {
        LispToCore::Ops { id, .. }
        | LispToCore::Query { id, .. }
        | LispToCore::DefineCommand { id, .. }
        | LispToCore::Subscribe { id, .. }
        | LispToCore::Unsubscribe { id, .. }
        | LispToCore::BindKey { id, .. }
        | LispToCore::LabelKey { id, .. }
        | LispToCore::DefineFace { id, .. }
        | LispToCore::UnbindKey { id, .. }
        | LispToCore::DefinePackage { id, .. }
        | LispToCore::DefineSetting { id, .. }
        | LispToCore::DefineMode { id, .. }
        | LispToCore::Advise { id, .. }
        | LispToCore::Unadvise { id, .. }
        | LispToCore::DefineDerivedMode { id, .. }
        | LispToCore::ReadFromMinibuffer { id, .. }
        | LispToCore::RunCommand { id, .. }
        | LispToCore::CreateBuffer { id, .. }
        | LispToCore::ProcessStart { id, .. }
        | LispToCore::ProcessSend { id, .. }
        | LispToCore::ProcessClose { id, .. }
        | LispToCore::ProcessKill { id, .. }
        | LispToCore::File { id, .. } => *id = new,
        _ => {}
    }
    message
}
