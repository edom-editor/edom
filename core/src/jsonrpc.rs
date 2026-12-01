//! JSON-RPC 2.0 connections: the one client the core and its packages use (Emacs's
//! jsonrpc.el), whatever the server.
//!
//! A connection is made to an [`Endpoint`], a Unix socket the broker checks or the piped
//! standard streams of a child started through the process choke point, and speaks one
//! [`Framing`]: `Content-Length` headers (a language server's) or one JSON value per line
//! (`helia daemon`'s). Its threads, none of them the editor's, connect, write, read and time
//! requests out; the editor's thread only queues text and takes what arrived:
//!
//! - a reader splits the stream into messages, parses them and puts what it finds into the
//!   connection's inbox, which is bounded ([`MAX_QUEUED`], [`MAX_QUEUED_BYTES`]): at a bound
//!   the reader waits until the editor has taken some, and the server blocks writing;
//! - a writer sends what was queued, holds the one request that is to go out after a pause
//!   until it is due or replaced, and answers a request that waited past its timeout;
//! - for a child, a third thread drains standard error, keeping the last of it.
//!
//! The background waker is called whenever something arrives. An answer comes only for a
//! request this connection sent and still waits for: one cancelled, timed out or never
//! asked is dropped. When the connection ends, every request still waiting is answered with
//! why before [`RpcEvent::Closed`].

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde_json::Value as Json;

use crate::browse::BackgroundWaker;
use crate::net::{connect_own_socket, NetAccess};
use crate::process::{PipedChild, ProcessHandle};

/// How messages are cut out of the stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Framing {
    /// `Content-Length: N` and other header lines, a blank line, then N bytes of UTF-8
    /// (the Language Server Protocol's base protocol). A body that is not JSON ends the
    /// connection.
    ContentLength,
    /// One JSON value per line. A line that is not JSON is skipped.
    Newline,
}

/// What a connection is made to.
pub enum Endpoint {
    /// The Unix socket at this path: connected only if it is the owner's
    /// (spec/security/broker.md), by a thread of the connection's.
    Socket(PathBuf),
    /// A child started through the process choke point with pipes: messages go to its
    /// standard input and come from its standard output.
    Child(PipedChild),
}

/// The largest message a connection takes: a larger one closes it, unparsed (a line with
/// its newline, under [`Framing::Newline`]).
pub const MAX_MESSAGE: usize = 64 * 1024 * 1024;

/// At most this many messages read and not yet taken wait in a connection's inbox, and at
/// most this many bytes of them: at either, its reader stops reading until some are taken.
pub const MAX_QUEUED: usize = 1024;
pub const MAX_QUEUED_BYTES: usize = 64 * 1024 * 1024;

/// A header line is at most this long, and a message has at most this many.
const MAX_HEADER_LINE: usize = 8192;
const MAX_HEADERS: usize = 64;

/// This much of a child's standard error is kept.
const STDERR_KEPT: usize = 16 * 1024;

/// How often a reader held back by a full inbox looks whether the connection was closed.
const HELD_CHECK: Duration = Duration::from_millis(100);

/// Why a JSON-RPC request has no result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RpcErrorKind {
    /// The server answered with an error object.
    Remote,
    /// No connection could be made: nothing was sent, so a fallback is safe.
    Unreachable,
    /// The connection ended before the answer came.
    Closed,
    /// No answer within the request's timeout.
    Timeout,
    /// The capability check refused the socket.
    Denied,
}

/// A JSON-RPC request that has no result: the server's error object, or why there is none.
#[derive(Debug, Clone, PartialEq)]
pub struct RpcError {
    pub kind: RpcErrorKind,
    /// The error object's code ([`RpcErrorKind::Remote`]), else 0.
    pub code: i64,
    pub message: String,
}

impl RpcError {
    fn new(kind: RpcErrorKind, message: impl Into<String>) -> RpcError {
        RpcError {
            kind,
            code: 0,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// What a JSON-RPC connection has received.
#[derive(Debug, Clone, PartialEq)]
pub enum RpcEvent {
    /// The answer to the request numbered `id`.
    Answer {
        id: u64,
        result: Result<Json, RpcError>,
    },
    /// A message from the server with a method and no id.
    Notification { method: String, params: Json },
    /// A request from the server, to be answered with [`Rpc::respond`] or
    /// [`Rpc::respond_error`] and this `id`.
    Request {
        id: Json,
        method: String,
        params: Json,
    },
    /// The connection could not be made or has ended: why, and the last of what a child
    /// wrote to standard error (empty for a socket). Every request still waiting has been
    /// answered before this.
    Closed { reason: String, stderr: String },
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// ----- The inbox ---------------------------------------------------------------------------------

/// What a connection's threads found, for the editor to take, oldest first. Messages read
/// are bounded; timeouts, the answers a close gives and the close are not (there is one of
/// each per request, and one close).
struct Inbox {
    queue: Mutex<Queue>,
    /// Signalled when the editor takes a bounded message: a held reader may go on.
    room: Condvar,
    max_messages: usize,
    max_bytes: usize,
}

#[derive(Default)]
struct Queue {
    /// Each with its body's size when it counts against the bounds.
    items: VecDeque<(RpcEvent, Option<usize>)>,
    /// How many bounded messages wait, and their bodies' bytes.
    count: usize,
    bytes: usize,
}

impl Inbox {
    fn with_bounds(max_messages: usize, max_bytes: usize) -> Inbox {
        Inbox {
            queue: Mutex::default(),
            room: Condvar::new(),
            max_messages,
            max_bytes,
        }
    }

    /// Queue what is not bounded.
    fn push(&self, event: RpcEvent) {
        lock(&self.queue).items.push_back((event, None));
    }

    /// Queue a message whose body was `size` bytes, waiting while the messages queued are
    /// at a bound. False, with nothing queued, if `stop` is set meanwhile.
    fn push_bounded(&self, event: RpcEvent, size: usize, stop: &AtomicBool) -> bool {
        let mut queue = lock(&self.queue);
        loop {
            if stop.load(Ordering::SeqCst) {
                return false;
            }
            // One message alone always fits: a body is at most MAX_MESSAGE bytes.
            let full = queue.count >= self.max_messages
                || (queue.count > 0 && queue.bytes + size > self.max_bytes);
            if !full {
                break;
            }
            queue = self
                .room
                .wait_timeout(queue, HELD_CHECK)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        queue.count += 1;
        queue.bytes += size;
        queue.items.push_back((event, Some(size)));
        true
    }

    /// The oldest thing queued, if any; a held reader may go on.
    fn take(&self) -> Option<RpcEvent> {
        let mut queue = lock(&self.queue);
        let (event, size) = queue.items.pop_front()?;
        if let Some(size) = size {
            queue.count = queue.count.saturating_sub(1);
            queue.bytes = queue.bytes.saturating_sub(size);
            self.room.notify_all();
        }
        Some(event)
    }

    fn take_all(&self) -> Vec<RpcEvent> {
        let mut queue = lock(&self.queue);
        let items = std::mem::take(&mut queue.items);
        queue.count = 0;
        queue.bytes = 0;
        self.room.notify_all();
        items.into_iter().map(|(event, _)| event).collect()
    }

    fn is_empty(&self) -> bool {
        lock(&self.queue).items.is_empty()
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        lock(&self.queue).items.len()
    }
}

// ----- What the threads share ---------------------------------------------------------------------

/// How the owner stops the reader: by shutting the socket or killing the child.
enum Stopper {
    Socket(UnixStream),
    Child(Arc<dyn ProcessHandle>),
}

struct Shared {
    inbox: Inbox,
    /// The requests waiting for an answer, with when they time out; `None` for the delayed
    /// one not yet sent.
    waiting: Mutex<HashMap<u64, Option<Instant>>>,
    next_id: AtomicU64,
    /// Set by the owner to stop the threads, and when the connection ends.
    closed: AtomicBool,
    /// A connection was made.
    connected: AtomicBool,
    stopper: Mutex<Option<Stopper>>,
    waker: Option<BackgroundWaker>,
}

impl Shared {
    fn wake(&self) {
        if let Some(waker) = &self.waker {
            waker();
        }
    }

    fn push(&self, event: RpcEvent) {
        self.inbox.push(event);
        self.wake();
    }

    /// Answer every waiting request with `kind` and say that the connection is closed.
    fn finish(&self, kind: RpcErrorKind, reason: &str, stderr: String) {
        // Set before the drain: a request made meanwhile is either drained or sees it.
        self.closed.store(true, Ordering::SeqCst);
        let mut ids: Vec<u64> = lock(&self.waiting).drain().map(|(id, _)| id).collect();
        ids.sort_unstable();
        for id in ids {
            self.inbox.push(RpcEvent::Answer {
                id,
                result: Err(RpcError::new(kind, reason)),
            });
        }
        self.inbox.push(RpcEvent::Closed {
            reason: reason.to_owned(),
            stderr,
        });
        self.wake();
    }

    /// Stop the threads: the reader's stream is shut or its child killed.
    fn stop(&self) {
        let stopper = lock(&self.stopper);
        self.closed.store(true, Ordering::SeqCst);
        match &*stopper {
            Some(Stopper::Socket(stream)) => {
                let _ = stream.shutdown(std::net::Shutdown::Both);
            }
            Some(Stopper::Child(handle)) => handle.kill(),
            None => {}
        }
    }

    /// Deliver one parsed message. False if the connection was closed while the inbox
    /// was full.
    fn dispatch(&self, message: Json, size: usize) -> bool {
        let Some(event) = classify(message) else {
            return true;
        };
        if let RpcEvent::Answer { id, .. } = &event {
            // Only an answer to a request sent and still waited for: one cancelled, timed
            // out, not yet sent or never made is dropped.
            let mut waiting = lock(&self.waiting);
            if !matches!(waiting.get(id), Some(Some(_))) {
                return true;
            }
            waiting.remove(id);
        }
        if !self.inbox.push_bounded(event, size, &self.closed) {
            return false;
        }
        self.wake();
        true
    }

    /// Answer the requests whose time is up; when the next one is.
    fn time_out(&self, now: Instant) -> Option<Instant> {
        let mut late: Vec<u64> = Vec::new();
        let next = {
            let mut waiting = lock(&self.waiting);
            waiting.retain(|id, deadline| match deadline {
                Some(at) if *at <= now => {
                    late.push(*id);
                    false
                }
                _ => true,
            });
            waiting.values().flatten().min().copied()
        };
        late.sort_unstable();
        for id in late {
            self.push(RpcEvent::Answer {
                id,
                result: Err(RpcError::new(
                    RpcErrorKind::Timeout,
                    "Timed out waiting for an answer",
                )),
            });
        }
        next
    }
}

/// What a parsed message is: a request (a string `method` and an id), a notification (a
/// method, no or a null id), an answer (no method, an unsigned id), or nothing.
fn classify(message: Json) -> Option<RpcEvent> {
    let method = message
        .get("method")
        .and_then(Json::as_str)
        .map(str::to_owned);
    let id = message.get("id").cloned().unwrap_or(Json::Null);
    match method {
        Some(method) => {
            let params = message.get("params").cloned().unwrap_or(Json::Null);
            Some(if id.is_null() {
                RpcEvent::Notification { method, params }
            } else {
                RpcEvent::Request { id, method, params }
            })
        }
        None => {
            let id = id.as_u64()?;
            let result = match message.get("error").filter(|e| !e.is_null()) {
                Some(error) => Err(RpcError {
                    kind: RpcErrorKind::Remote,
                    code: error.get("code").and_then(Json::as_i64).unwrap_or(0),
                    message: error
                        .get("message")
                        .and_then(Json::as_str)
                        .unwrap_or("the server failed")
                        .to_owned(),
                }),
                None => Ok(message.get("result").cloned().unwrap_or(Json::Null)),
            };
            Some(RpcEvent::Answer { id, result })
        }
    }
}

// ----- Framing -----------------------------------------------------------------------------------

/// `text` framed for the wire.
fn frame(framing: Framing, text: &str) -> Vec<u8> {
    match framing {
        Framing::ContentLength => {
            let mut bytes = format!("Content-Length: {}\r\n\r\n", text.len()).into_bytes();
            bytes.extend_from_slice(text.as_bytes());
            bytes
        }
        Framing::Newline => {
            // A serialized value has no raw newline in it.
            let mut bytes = text.as_bytes().to_vec();
            bytes.push(b'\n');
            bytes
        }
    }
}

/// Read one `Content-Length` message: headers up to a blank line, then the body.
/// `Ok(None)` at the end.
pub(crate) fn read_message(from: &mut impl BufRead) -> Result<Option<String>, String> {
    let mut length = None;
    let mut line = String::new();
    let mut headers = 0usize;
    loop {
        line.clear();
        // A header is a line, not the whole of memory (SEC-0103).
        headers += 1;
        if headers > MAX_HEADERS {
            return Err(format!("more than {MAX_HEADERS} header lines"));
        }
        let n = (&mut *from)
            .take(MAX_HEADER_LINE as u64)
            .read_line(&mut line)
            .map_err(|error| format!("cannot read: {error}"))?;
        if n == MAX_HEADER_LINE && !line.ends_with('\n') {
            return Err(format!("a header line longer than {MAX_HEADER_LINE} bytes"));
        }
        if n == 0 {
            // At the end between messages, the connection ends; after a header line, a
            // message was cut off.
            return if headers == 1 {
                Ok(None)
            } else {
                Err("ended inside a header".to_owned())
            };
        }
        let header = line.trim_end_matches(['\r', '\n']);
        if header.is_empty() {
            if length.is_some() {
                break;
            }
            // An empty line ends the headers, and they had no length.
            return Err("a message without Content-Length".to_owned());
        }
        if let Some((name, value)) = header.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                length = Some(
                    value
                        .trim()
                        .parse::<usize>()
                        .map_err(|_| format!("bad Content-Length {value:?}"))?,
                );
            }
        }
    }
    let length = length.unwrap_or_default();
    if length > MAX_MESSAGE {
        return Err(format!("a message of {length} bytes is too large"));
    }
    let mut body = vec![0; length];
    from.read_exact(&mut body)
        .map_err(|error| format!("cannot read a message: {error}"))?;
    String::from_utf8(body)
        .map(Some)
        .map_err(|_| "a message is not UTF-8".to_owned())
}

/// Read one line, never more than [`MAX_MESSAGE`] and its newline in memory. `Ok(None)` at
/// the end, a last line without its newline included.
fn read_line(from: &mut impl BufRead) -> Result<Option<Vec<u8>>, String> {
    let mut line = Vec::new();
    let read = (&mut *from)
        .take(MAX_MESSAGE as u64 + 1)
        .read_until(b'\n', &mut line)
        .map_err(|error| format!("Reading failed: {error}"))?;
    if line.len() > MAX_MESSAGE {
        return Err(format!(
            "The server sent a line longer than {MAX_MESSAGE} bytes"
        ));
    }
    if read == 0 || !line.ends_with(b"\n") {
        return Ok(None);
    }
    Ok(Some(line))
}

/// Read messages until the stream ends or fails, or the connection is closed while the
/// inbox is full; why it stopped.
fn read_all(shared: &Shared, framing: Framing, from: &mut impl BufRead, end: &str) -> String {
    loop {
        let message = match framing {
            Framing::ContentLength => match read_message(from) {
                Ok(None) => return end.to_owned(),
                Err(error) => return error,
                Ok(Some(text)) => match serde_json::from_str::<Json>(&text) {
                    Ok(message) => (message, text.len()),
                    Err(error) => return format!("the server sent bad JSON: {error}"),
                },
            },
            Framing::Newline => match read_line(from) {
                Ok(None) => return end.to_owned(),
                Err(error) => return error,
                Ok(Some(line)) => match serde_json::from_slice::<Json>(&line) {
                    Ok(message) => (message, line.len()),
                    Err(_) => continue,
                },
            },
        };
        // Held here while the editor has not taken enough; the server blocks writing.
        if !shared.dispatch(message.0, message.1) {
            return "the server was stopped".to_owned();
        }
    }
}

// ----- The writer --------------------------------------------------------------------------------

enum Sink {
    Socket(UnixStream),
    Pipe(Box<dyn Write + Send>),
}

impl Sink {
    fn write(&mut self, bytes: &[u8]) -> bool {
        let out: &mut dyn Write = match self {
            Sink::Socket(stream) => stream,
            Sink::Pipe(pipe) => pipe,
        };
        out.write_all(bytes).and_then(|()| out.flush()).is_ok()
    }

    /// Say that nothing more comes: the server reads the end.
    fn close(self) {
        if let Sink::Socket(stream) = self {
            let _ = stream.shutdown(std::net::Shutdown::Write);
        }
    }
}

enum Out {
    /// Send these bytes.
    Send(Vec<u8>),
    /// Send request `id` after `delay`, unless another delayed one comes first.
    Later {
        bytes: Vec<u8>,
        id: u64,
        delay: Duration,
        timeout: Duration,
    },
    /// Where to write, once a socket is connected.
    Attach(Sink),
    /// The connection ended.
    Stop,
}

/// Where the writer is: where to write, what waits for that, and whether a write failed
/// (then nothing more is written, but requests still time out).
struct Writing {
    sink: Option<Sink>,
    held: Vec<Vec<u8>>,
    broken: bool,
}

impl Writing {
    fn send(&mut self, bytes: Vec<u8>) {
        if self.broken {
            return;
        }
        match &mut self.sink {
            None => self.held.push(bytes),
            Some(out) => self.broken = !out.write(&bytes),
        }
    }
}

/// Send what is queued (held until there is somewhere to write), the delayed request when
/// it is due, and answer the requests whose time is up, until the connection ends.
fn write_all(shared: &Shared, outs: &Receiver<Out>, sink: Option<Sink>) {
    let mut writing = Writing {
        sink,
        held: Vec::new(),
        broken: false,
    };
    // The delayed request: when, its bytes, its id and timeout.
    let mut later: Option<(Instant, Vec<u8>, u64, Duration)> = None;
    let mut next = None;
    loop {
        let at = next.into_iter().chain(later.as_ref().map(|l| l.0)).min();
        let received = match at {
            None => outs.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(at) => outs.recv_timeout(at.saturating_duration_since(Instant::now())),
        };
        match received {
            Ok(Out::Send(bytes)) => writing.send(bytes),
            Ok(Out::Later {
                bytes,
                id,
                delay,
                timeout,
            }) => {
                let replaced = later.replace((Instant::now() + delay, bytes, id, timeout));
                if let Some((_, _, old, _)) = replaced {
                    // Never sent: nothing waits for its answer.
                    let mut waiting = lock(&shared.waiting);
                    if waiting.get(&old) == Some(&None) {
                        waiting.remove(&old);
                    }
                }
            }
            Ok(Out::Attach(out)) => {
                writing.sink = Some(out);
                for bytes in std::mem::take(&mut writing.held) {
                    writing.send(bytes);
                }
            }
            Ok(Out::Stop) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
        let now = Instant::now();
        if later.as_ref().is_some_and(|l| l.0 <= now) {
            let (_, bytes, id, timeout) = later.take().expect("just checked");
            // Unless it was cancelled meanwhile.
            let due = {
                let mut waiting = lock(&shared.waiting);
                let due = waiting.get(&id) == Some(&None);
                if due {
                    waiting.insert(id, Some(now + timeout));
                }
                due
            };
            if due {
                writing.send(bytes);
            }
        }
        next = shared.time_out(now);
    }
    if let Some(sink) = writing.sink {
        sink.close();
    }
}

// ----- Starting a connection ----------------------------------------------------------------------

fn spawn(name: &str, stack: usize, run: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name(name.to_owned())
        .stack_size(stack)
        .spawn(run)
        .map(drop)
}

/// The socket's thread: connect, hand the writer its half, then read until the end.
fn socket_thread(shared: &Shared, path: &Path, framing: Framing, out: &Sender<Out>) {
    let unreachable = |reason: &str| {
        shared.finish(RpcErrorKind::Unreachable, reason, String::new());
        let _ = out.send(Out::Stop);
    };
    let stream = match connect_own_socket(path) {
        Ok(stream) => stream,
        Err(error) => {
            return unreachable(&format!("Cannot connect to {}: {error}", path.display()));
        }
    };
    let (Ok(writer), Ok(stopper)) = (stream.try_clone(), stream.try_clone()) else {
        return unreachable("Cannot use the socket");
    };
    {
        let mut held = lock(&shared.stopper);
        shared.connected.store(true, Ordering::SeqCst);
        if shared.closed.load(Ordering::SeqCst) {
            drop(held);
            let _ = stream.shutdown(std::net::Shutdown::Both);
            shared.finish(
                RpcErrorKind::Closed,
                "The connection was closed",
                String::new(),
            );
            let _ = out.send(Out::Stop);
            return;
        }
        *held = Some(Stopper::Socket(stopper));
    }
    let _ = out.send(Out::Attach(Sink::Socket(writer)));
    let mut from = BufReader::with_capacity(64 * 1024, stream);
    let reason = read_all(
        shared,
        framing,
        &mut from,
        "The server closed the connection",
    );
    let reason = if shared.closed.load(Ordering::SeqCst) {
        "The connection was closed".to_owned()
    } else {
        reason
    };
    shared.finish(RpcErrorKind::Closed, &reason, String::new());
    let _ = out.send(Out::Stop);
}

impl NetAccess {
    /// Open a JSON-RPC connection to `endpoint`, speaking `framing`. Returns at once: a
    /// socket is connected by a thread of the connection's, and requests may be made
    /// before it is. `waker` is called whenever something arrives.
    pub fn rpc_connect(
        &self,
        endpoint: Endpoint,
        framing: Framing,
        waker: Option<BackgroundWaker>,
    ) -> Rpc {
        let shared = Arc::new(Shared {
            inbox: Inbox::with_bounds(MAX_QUEUED, MAX_QUEUED_BYTES),
            waiting: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(0),
            closed: AtomicBool::new(false),
            connected: AtomicBool::new(false),
            stopper: Mutex::new(None),
            waker,
        });
        let (out, outs) = channel::<Out>();
        let mut rpc = Rpc {
            shared: shared.clone(),
            out: out.clone(),
            framing,
            path: None,
        };
        match endpoint {
            Endpoint::Socket(path) => {
                rpc.path = Some(path.clone());
                if let Err(error) = self.check_socket(&path) {
                    shared.finish(RpcErrorKind::Denied, &error.message, String::new());
                    return rpc;
                }
                let writer_shared = shared.clone();
                let writer = spawn("edom-rpc-write", 256 * 1024, move || {
                    write_all(&writer_shared, &outs, None);
                });
                let thread_shared = shared.clone();
                let started = writer.and_then(|()| {
                    spawn("edom-rpc", 1024 * 1024, move || {
                        socket_thread(&thread_shared, &path, framing, &out);
                    })
                });
                if started.is_err() {
                    shared.finish(
                        RpcErrorKind::Unreachable,
                        "Cannot start a thread",
                        String::new(),
                    );
                    let _ = rpc.out.send(Out::Stop);
                }
            }
            Endpoint::Child(child) => start_child(&shared, child, framing, outs, out),
        }
        rpc
    }
}

/// Take over a started child: its reader, writer and standard error's drain.
fn start_child(
    shared: &Arc<Shared>,
    child: PipedChild,
    framing: Framing,
    outs: Receiver<Out>,
    out: Sender<Out>,
) {
    let PipedChild {
        stdin,
        stdout,
        stderr,
        handle,
    } = child;
    *lock(&shared.stopper) = Some(Stopper::Child(handle.clone()));
    shared.connected.store(true, Ordering::SeqCst);
    let failed = |error: std::io::Error| {
        handle.kill();
        shared.finish(
            RpcErrorKind::Closed,
            &format!("Cannot start a thread: {error}"),
            String::new(),
        );
    };

    let kept: Arc<Mutex<Vec<u8>>> = Arc::default();
    let keep = kept.clone();
    let drain = spawn("edom-rpc-stderr", 64 * 1024, move || {
        let mut stderr = stderr;
        let mut chunk = [0; 4096];
        while let Ok(n @ 1..) = stderr.read(&mut chunk) {
            let mut kept = lock(&keep);
            kept.extend_from_slice(&chunk[..n]);
            if kept.len() > STDERR_KEPT {
                let cut = kept.len() - STDERR_KEPT;
                kept.drain(..cut);
            }
        }
    });
    if let Err(error) = drain {
        return failed(error);
    }

    let writer_shared = shared.clone();
    let writer = spawn("edom-rpc-write", 256 * 1024, move || {
        write_all(&writer_shared, &outs, Some(Sink::Pipe(stdin)));
    });
    if let Err(error) = writer {
        return failed(error);
    }

    let reader_shared = shared.clone();
    let reader_handle = handle.clone();
    let reader = spawn("edom-rpc-read", 1024 * 1024, move || {
        let mut from = BufReader::with_capacity(64 * 1024, stdout);
        let reason = read_all(
            &reader_shared,
            framing,
            &mut from,
            "the server closed its output",
        );
        reader_handle.kill();
        let code = reader_handle.wait().code;
        let stderr = String::from_utf8_lossy(&lock(&kept)).into_owned();
        let reason = match code {
            Some(code) => format!("{reason} (exit status {code})"),
            None => reason,
        };
        reader_shared.finish(RpcErrorKind::Closed, &reason, stderr);
        let _ = out.send(Out::Stop);
    });
    if let Err(error) = reader {
        failed(error);
    }
}

// ----- The owner's side ---------------------------------------------------------------------------

/// A JSON-RPC 2.0 connection, made by [`NetAccess::rpc_connect`]. What arrives is taken
/// with [`Rpc::take_event`] or [`Rpc::take_events`], after the background waker. Dropping
/// it closes the connection (a child is killed).
pub struct Rpc {
    shared: Arc<Shared>,
    out: Sender<Out>,
    framing: Framing,
    path: Option<PathBuf>,
}

impl Rpc {
    /// The socket, for a connection to one.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// A new id, waiting for its answer from `deadline`, or `None` with the answer given
    /// at once when the connection has ended.
    fn register(&self, deadline: Option<Instant>) -> (u64, bool) {
        let id = self.shared.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        // Checked and registered under the lock `finish` drains with: a connection that
        // closes between the check and the insert would otherwise leave the request
        // waiting for an answer that never comes.
        let mut waiting = lock(&self.shared.waiting);
        if self.shared.closed.load(Ordering::SeqCst) {
            drop(waiting);
            let kind = if self.shared.connected.load(Ordering::SeqCst) {
                RpcErrorKind::Closed
            } else {
                RpcErrorKind::Unreachable
            };
            self.shared.push(RpcEvent::Answer {
                id,
                result: Err(RpcError::new(kind, "The connection is closed")),
            });
            return (id, false);
        }
        waiting.insert(id, deadline);
        (id, true)
    }

    fn framed(&self, message: &Json) -> Vec<u8> {
        frame(self.framing, &message.to_string())
    }

    /// Send a request; its answer comes as [`RpcEvent::Answer`] with the id returned, within
    /// `timeout` or as [`RpcErrorKind::Timeout`] (jsonrpc.el's `jsonrpc-async-request`).
    pub fn request(&self, method: &str, params: Json, timeout: Duration) -> u64 {
        let (id, open) = self.register(Some(Instant::now() + timeout));
        if open {
            let message = serde_json::json!({
                "jsonrpc": "2.0", "id": id, "method": method, "params": params,
            });
            // The writer has gone only when the connection has ended, which is reported.
            let _ = self.out.send(Out::Send(self.framed(&message)));
        }
        id
    }

    /// Send a request after `delay`, replacing the one this made before if that has not
    /// gone yet (whose answer then never comes); its timeout runs from when it is sent.
    /// [`Rpc::cancel`] before then keeps it from being sent.
    pub fn request_later(
        &self,
        method: &str,
        params: Json,
        delay: Duration,
        timeout: Duration,
    ) -> u64 {
        let (id, open) = self.register(None);
        if open {
            let message = serde_json::json!({
                "jsonrpc": "2.0", "id": id, "method": method, "params": params,
            });
            let _ = self.out.send(Out::Later {
                bytes: self.framed(&message),
                id,
                delay,
                timeout,
            });
        }
        id
    }

    /// Send a notification: no answer comes (`jsonrpc-notify`).
    pub fn notify(&self, method: &str, params: Json) {
        self.send(&serde_json::json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    /// Answer the server's request `id` with `result`.
    pub fn respond(&self, id: Json, result: Json) {
        self.send(&serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    }

    /// Answer the server's request `id` with an error object.
    pub fn respond_error(&self, id: Json, code: i64, message: &str) {
        self.send(&serde_json::json!({
            "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message },
        }));
    }

    /// Send `message` as it is, framed.
    pub fn send(&self, message: &Json) {
        let _ = self.out.send(Out::Send(self.framed(message)));
    }

    /// Forget request `id`: its answer, when it comes, is dropped, and a delayed request
    /// not yet sent is not sent. Telling the server (`$/cancelRequest`) is the caller's.
    pub fn cancel(&self, id: u64) {
        lock(&self.shared.waiting).remove(&id);
    }

    /// The oldest thing that arrived, if any. A reader held by a full inbox goes on.
    pub fn take_event(&self) -> Option<RpcEvent> {
        self.shared.inbox.take()
    }

    /// Everything that has arrived since the last call, in order.
    pub fn take_events(&self) -> Vec<RpcEvent> {
        self.shared.inbox.take_all()
    }

    /// Whether something arrived that was not taken.
    pub fn has_events(&self) -> bool {
        !self.shared.inbox.is_empty()
    }

    /// How many requests wait for an answer (the delayed one included).
    pub fn waiting(&self) -> usize {
        lock(&self.shared.waiting).len()
    }

    /// Whether the connection has not ended (it may still be being made).
    pub fn is_open(&self) -> bool {
        !self.shared.closed.load(Ordering::SeqCst)
    }

    /// Whether a connection was made.
    pub fn connected(&self) -> bool {
        self.shared.connected.load(Ordering::SeqCst)
    }

    /// Close the connection: a socket is shut, a child killed. What is queued is dropped;
    /// [`RpcEvent::Closed`] still comes.
    pub fn close(&self) {
        self.shared.stop();
    }
}

impl Drop for Rpc {
    fn drop(&mut self) {
        self.shared.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::{FileAccess, MemFs};
    use crate::net::{MemNet, NetErrorKind};
    use crate::process::Exit;
    use std::sync::atomic::AtomicUsize;

    fn socket_path(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("edom-rpc-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("s.sock")
    }

    fn access() -> NetAccess {
        NetAccess::new(
            Arc::new(MemNet::new()),
            FileAccess::new(Arc::new(MemFs::new())),
        )
    }

    fn events_until(connection: &Rpc, done: impl Fn(&[RpcEvent]) -> bool) -> Vec<RpcEvent> {
        let started = std::time::Instant::now();
        let mut all = Vec::new();
        while !done(&all) {
            all.extend(connection.take_events());
            assert!(started.elapsed() < Duration::from_secs(10), "{all:?}");
            std::thread::sleep(Duration::from_millis(2));
        }
        all
    }

    /// Over a Unix socket, one value per line: requests made before the connection is up
    /// are sent, answered, failed by the server or timed out.
    // spec: packages/model#R66, packages/model#R67
    #[test]
    fn json_rpc_over_a_unix_socket_answers_notifies_and_times_out() {
        use std::io::{BufRead, Write};
        let path = socket_path("rpc");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut out = stream.try_clone().unwrap();
            let mut lines = std::io::BufReader::new(stream).lines();
            while let Some(Ok(line)) = lines.next() {
                let request: serde_json::Value = serde_json::from_str(&line).unwrap();
                let id = request["id"].clone();
                let answer = match request["method"].as_str() {
                    // Answered in two pieces, with a notification first.
                    Some("echo") => {
                        out.write_all(
                            b"{\"jsonrpc\":\"2.0\",\"method\":\"ready\",\"params\":{}}\n",
                        )
                        .unwrap();
                        let text =
                            serde_json::json!({"jsonrpc":"2.0","id":id,"result":request["params"]})
                                .to_string();
                        let (a, b) = text.split_at(5);
                        out.write_all(a.as_bytes()).unwrap();
                        out.flush().unwrap();
                        std::thread::sleep(Duration::from_millis(120));
                        format!("{b}\n")
                    }
                    Some("fail") => format!(
                        "{}\n",
                        serde_json::json!({"jsonrpc":"2.0","id":id,
                            "error":{"code":-32002,"message":"no entry `x`"}})
                    ),
                    // Never answered.
                    _ => continue,
                };
                out.write_all(answer.as_bytes()).unwrap();
            }
        });
        let access = NetAccess::new(
            Arc::new(MemNet::new()),
            FileAccess::new(Arc::new(MemFs::new())),
        );
        let woken = Arc::new(AtomicUsize::new(0));
        let counter = woken.clone();
        let connection = access.rpc_connect(
            Endpoint::Socket(path.clone()),
            Framing::Newline,
            Some(Arc::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
            })),
        );
        let echo = connection.request(
            "echo",
            serde_json::json!({"a": "é"}),
            Duration::from_secs(5),
        );
        let fail = connection.request("fail", serde_json::json!({}), Duration::from_secs(5));
        let silent =
            connection.request("silent", serde_json::json!({}), Duration::from_millis(200));
        let events = events_until(&connection, |e| {
            e.iter()
                .filter(|e| matches!(e, RpcEvent::Answer { .. }))
                .count()
                == 3
        });
        assert!(events.contains(&RpcEvent::Notification {
            method: "ready".to_owned(),
            params: serde_json::json!({})
        }));
        let answer = |id: u64| {
            events
                .iter()
                .find_map(|e| match e {
                    RpcEvent::Answer { id: i, result } if *i == id => Some(result.clone()),
                    _ => None,
                })
                .unwrap()
        };
        assert_eq!(answer(echo), Ok(serde_json::json!({"a": "é"})));
        let failed = answer(fail).unwrap_err();
        assert_eq!((failed.kind, failed.code), (RpcErrorKind::Remote, -32002));
        assert_eq!(failed.message, "no entry `x`");
        assert_eq!(answer(silent).unwrap_err().kind, RpcErrorKind::Timeout);
        assert!(woken.load(Ordering::SeqCst) > 0);
        assert!(connection.connected() && connection.is_open());
        drop(connection);
        server.join().unwrap();
    }

    // spec: packages/model#R66, packages/model#R67
    #[test]
    fn a_socket_nobody_listens_on_is_unreachable() {
        let path = socket_path("none");
        let access = NetAccess::new(
            Arc::new(MemNet::new()),
            FileAccess::new(Arc::new(MemFs::new())),
        );
        let connection = access.rpc_connect(Endpoint::Socket(path.clone()), Framing::Newline, None);
        let id = connection.request(
            "entries.list",
            serde_json::json!({}),
            Duration::from_secs(5),
        );
        // The answer and the close both come; which first depends on whether the connect
        // failed before the request was queued.
        let events = events_until(&connection, |e| {
            e.iter().any(|e| matches!(e, RpcEvent::Closed { .. }))
                && e.iter().any(|e| matches!(e, RpcEvent::Answer { .. }))
        });
        let answer = events
            .iter()
            .find(|e| matches!(e, RpcEvent::Answer { .. }))
            .expect("an answer");
        match answer {
            RpcEvent::Answer {
                id: i,
                result: Err(error),
            } => {
                assert_eq!(*i, id);
                assert_eq!(error.kind, RpcErrorKind::Unreachable);
            }
            other => panic!("{other:?}"),
        }
        assert!(!connection.is_open() && !connection.connected());
        // A request after that is answered at once.
        let again = connection.request("x", serde_json::json!({}), Duration::from_secs(1));
        assert!(matches!(
            &connection.take_events()[..],
            [RpcEvent::Answer { id, result: Err(RpcError { kind: RpcErrorKind::Unreachable, .. }) }] if *id == again
        ));
        let exchange = access.json_exchange(&path, &serde_json::json!({}), Duration::from_secs(1));
        assert_eq!(exchange.unwrap_err().kind, NetErrorKind::Failed);
    }

    /// A daemon's line longer than 64 MiB closes the connection, unparsed: its requests
    /// fail as closed.
    // spec: packages/helia#R43, packages/model#R71
    #[test]
    fn a_daemon_line_over_the_limit_closes_the_connection() {
        use std::io::Write;
        let path = socket_path("long");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let chunk = vec![b'x'; 1024 * 1024];
            for _ in 0..=MAX_MESSAGE / chunk.len() {
                if stream.write_all(&chunk).is_err() {
                    return;
                }
            }
        });
        let access = NetAccess::new(
            Arc::new(MemNet::new()),
            FileAccess::new(Arc::new(MemFs::new())),
        );
        let connection = access.rpc_connect(Endpoint::Socket(path.clone()), Framing::Newline, None);
        let id = connection.request("x", serde_json::json!({}), Duration::from_secs(60));
        let events = events_until(&connection, |e| {
            e.iter().any(|e| matches!(e, RpcEvent::Answer { .. }))
        });
        let closed = events.iter().any(|e| {
            matches!(e, RpcEvent::Answer { id: i, result: Err(RpcError { kind: RpcErrorKind::Closed, .. }) } if *i == id)
        });
        assert!(closed, "{events:?}");
        // Its descriptors closed, the server's next write fails and it ends.
        drop(connection);
        let _ = server.join();
    }

    // spec: packages/lsp#R8, packages/lsp#R39
    #[test]
    fn messages_are_framed_and_read_back() {
        let mut bytes = frame(
            Framing::ContentLength,
            r#"{"jsonrpc":"2.0","id":1,"result":null}"#,
        );
        bytes.extend(b"content-length: 2\r\nContent-Type: x\r\n\r\n{}");
        let mut from = BufReader::new(&bytes[..]);
        let first = read_message(&mut from).unwrap().unwrap();
        assert_eq!(
            classify(serde_json::from_str(&first).unwrap()),
            Some(RpcEvent::Answer {
                id: 1,
                result: Ok(Json::Null)
            })
        );
        assert_eq!(read_message(&mut from).unwrap().as_deref(), Some("{}"));
        assert_eq!(read_message(&mut from).unwrap(), None);
        let mut bad = BufReader::new(&b"Content-Length: x\r\n\r\n"[..]);
        assert!(read_message(&mut bad).is_err());
        let mut bad = BufReader::new(&b"Content-Length: 2\r\n\r\n\xff\xfe"[..]);
        assert_eq!(
            read_message(&mut bad),
            Err("a message is not UTF-8".to_owned())
        );
    }

    fn read(bytes: &[u8]) -> Result<Option<String>, String> {
        read_message(&mut BufReader::new(bytes))
    }

    /// Headers with no length end the connection, and so does input that ends inside
    /// them; nothing is skipped looking for a length further on.
    // spec: packages/lsp#R8, packages/model#R71
    #[test]
    fn a_header_block_without_a_length_or_cut_off_ends_the_connection() {
        assert_eq!(read(b""), Ok(None));
        assert_eq!(
            read(b"\r\nContent-Length: 2\r\n\r\n{}"),
            Err("a message without Content-Length".to_owned())
        );
        assert_eq!(
            read(b"Content-Type: x\r\n\r\n{}"),
            Err("a message without Content-Length".to_owned())
        );
        assert_eq!(
            read(b"Content-Type: x\r\n"),
            Err("ended inside a header".to_owned())
        );
        assert_eq!(
            read(b"Content-Length: 2\r\n"),
            Err("ended inside a header".to_owned())
        );
        // A bare `\n` ends a line too.
        assert_eq!(read(b"Content-Length: 2\n\n{}"), Ok(Some("{}".to_owned())));
        let many = "X-A: 1\r\n".repeat(MAX_HEADERS) + "Content-Length: 2\r\n\r\n{}";
        assert_eq!(
            read(many.as_bytes()),
            Err(format!("more than {MAX_HEADERS} header lines"))
        );
        let long = format!("X-A: {}\r\n", "a".repeat(MAX_HEADER_LINE));
        assert_eq!(
            read(long.as_bytes()),
            Err(format!("a header line longer than {MAX_HEADER_LINE} bytes"))
        );
        let huge = format!("Content-Length: {}\r\n\r\n", MAX_MESSAGE + 1);
        assert_eq!(
            read(huge.as_bytes()),
            Err(format!(
                "a message of {} bytes is too large",
                MAX_MESSAGE + 1
            ))
        );
        assert!(
            read(b"Content-Length: 4\r\n\r\n{}").is_err(),
            "cut off in the body"
        );
    }

    fn note() -> RpcEvent {
        RpcEvent::Notification {
            method: "m".to_owned(),
            params: Json::Null,
        }
    }

    /// A connection's messages wait for the editor up to a count and a size; then its
    /// reader waits, dropping nothing, until the editor takes one, or until the connection
    /// is closed. Each connection has its inbox: another's are not held by its.
    // spec: packages/lsp#R40, packages/model#R70
    #[test]
    fn a_full_inbox_holds_the_reader_back_and_drops_nothing() {
        let inbox = Arc::new(Inbox::with_bounds(3, 100));
        let stop = Arc::new(AtomicBool::new(false));
        for _ in 0..3 {
            assert!(inbox.push_bounded(note(), 10, &stop));
        }
        let other = Inbox::with_bounds(3, 100);
        assert!(
            other.push_bounded(note(), 10, &stop),
            "another connection's"
        );
        inbox.push(RpcEvent::Answer {
            id: 7,
            result: Err(RpcError::new(RpcErrorKind::Timeout, "late")),
        });
        assert_eq!(inbox.len(), 4, "a timeout is not held");

        let held = |inbox: &Arc<Inbox>, size: usize| {
            let (inbox, stop) = (inbox.clone(), Arc::new(AtomicBool::new(false)));
            let done = Arc::new(AtomicBool::new(false));
            let (thread_stop, thread_done) = (stop.clone(), done.clone());
            let thread = std::thread::spawn(move || {
                let pushed = inbox.push_bounded(note(), size, &thread_stop);
                thread_done.store(true, Ordering::SeqCst);
                pushed
            });
            (thread, stop, done)
        };

        // The fourth message waits for the editor to take one.
        let (thread, _, done) = held(&inbox, 10);
        std::thread::sleep(Duration::from_millis(150));
        assert!(!done.load(Ordering::SeqCst), "held at the count");
        assert_eq!(inbox.len(), 4);
        assert!(matches!(inbox.take(), Some(RpcEvent::Notification { .. })));
        assert!(thread.join().unwrap(), "queued once there was room");
        assert_eq!(inbox.len(), 4, "nothing dropped");

        // By size: 60 bytes wait, and 60 more would pass 100.
        let sized = Arc::new(Inbox::with_bounds(3, 100));
        assert!(sized.push_bounded(note(), 60, &stop));
        let (thread, stopped, done) = held(&sized, 60);
        std::thread::sleep(Duration::from_millis(150));
        assert!(!done.load(Ordering::SeqCst), "held at the size");
        // Closed, the reader gives up and queues nothing.
        stopped.store(true, Ordering::SeqCst);
        assert!(!thread.join().unwrap());
        assert_eq!(sized.len(), 1);
        while inbox.take().is_some() {}
        assert!(inbox.is_empty());
        // Taken, the bounds are free again.
        for _ in 0..3 {
            assert!(inbox.push_bounded(note(), 30, &stop));
        }
        assert_eq!(inbox.take_all().len(), 3);
        assert!(inbox.push_bounded(note(), 30, &stop), "all taken at once");
    }

    /// A child the test plays. Killed, its standard streams are shut; it exits with 3.
    struct FakeHandle {
        ours: Vec<UnixStream>,
    }

    impl ProcessHandle for FakeHandle {
        fn kill(&self) {
            for stream in &self.ours {
                let _ = stream.shutdown(std::net::Shutdown::Both);
            }
        }

        fn wait(&self) -> Exit {
            Exit {
                code: Some(3),
                stderr: String::new(),
            }
        }
    }

    struct Played {
        /// What the client sent, as the child reads it.
        input: BufReader<UnixStream>,
        output: UnixStream,
        errors: UnixStream,
    }

    fn fake_child() -> (PipedChild, Played) {
        let (stdin, input) = UnixStream::pair().unwrap();
        let (stdout, output) = UnixStream::pair().unwrap();
        let (stderr, errors) = UnixStream::pair().unwrap();
        let handle = FakeHandle {
            ours: vec![stdin.try_clone().unwrap(), stdout.try_clone().unwrap()],
        };
        let child = PipedChild {
            stdin: Box::new(stdin),
            stdout: Box::new(stdout),
            stderr: Box::new(stderr),
            handle: Arc::new(handle),
        };
        let played = Played {
            input: BufReader::new(input),
            output,
            errors,
        };
        (child, played)
    }

    impl Played {
        fn read(&mut self) -> Json {
            let text = read_message(&mut self.input).unwrap().unwrap();
            serde_json::from_str(&text).unwrap()
        }

        fn write(&mut self, message: &Json) {
            self.output
                .write_all(&frame(Framing::ContentLength, &message.to_string()))
                .unwrap();
        }
    }

    fn events_from(rpc: &Rpc, done: impl Fn(&[RpcEvent]) -> bool) -> Vec<RpcEvent> {
        let started = Instant::now();
        let mut all = Vec::new();
        while !done(&all) {
            all.extend(rpc.take_event());
            assert!(started.elapsed() < Duration::from_secs(10), "{all:?}");
            std::thread::sleep(Duration::from_millis(2));
        }
        all
    }

    /// Over a child's standard streams with `Content-Length` frames: a request and its
    /// answer (one to an id never asked dropped), the server's request answered, a
    /// notification; then a body that is not JSON ends the connection, the waiting request
    /// answered as closed first, the reason with the exit status and the end of standard
    /// error.
    // spec: packages/model#R66, packages/model#R67, packages/model#R69, packages/model#R71
    #[test]
    fn a_child_speaks_content_length_and_answers_the_servers_requests() {
        let (child, mut played) = fake_child();
        let rpc = access().rpc_connect(Endpoint::Child(child), Framing::ContentLength, None);
        assert!(rpc.connected() && rpc.is_open() && rpc.path().is_none());
        let id = rpc.request(
            "initialize",
            serde_json::json!({"a": 1}),
            Duration::from_secs(5),
        );
        rpc.notify("initialized", serde_json::json!({}));
        let asked = played.read();
        assert_eq!(asked["method"], "initialize");
        assert_eq!(asked["id"], Json::from(id));
        assert_eq!(asked["params"], serde_json::json!({"a": 1}));
        assert_eq!(played.read()["method"], "initialized");

        played.write(&serde_json::json!({"jsonrpc": "2.0", "id": "s1",
            "method": "workspace/configuration", "params": {"items": [{}]}}));
        played.write(&serde_json::json!({"jsonrpc": "2.0", "method": "note", "params": 2}));
        played.write(&serde_json::json!({"jsonrpc": "2.0", "id": id + 41, "result": "guess"}));
        played.write(&serde_json::json!({"jsonrpc": "2.0", "id": id, "result": {"ok": true}}));
        let events = events_from(&rpc, |e| {
            e.iter().any(|e| matches!(e, RpcEvent::Answer { .. }))
        });
        assert_eq!(
            events,
            [
                RpcEvent::Request {
                    id: Json::from("s1"),
                    method: "workspace/configuration".to_owned(),
                    params: serde_json::json!({"items": [{}]}),
                },
                RpcEvent::Notification {
                    method: "note".to_owned(),
                    params: Json::from(2),
                },
                RpcEvent::Answer {
                    id,
                    result: Ok(serde_json::json!({"ok": true})),
                },
            ]
        );
        rpc.respond(Json::from("s1"), serde_json::json!([null]));
        rpc.respond_error(Json::from(9), -32601, "no");
        assert_eq!(
            played.read(),
            serde_json::json!({"jsonrpc": "2.0", "id": "s1", "result": [null]})
        );
        assert_eq!(played.read()["error"]["code"], -32601);

        let waiting = rpc.request("hover", Json::Null, Duration::from_secs(30));
        assert_eq!(played.read()["method"], "hover");
        played.errors.write_all(b"first\nboom\n").unwrap();
        drop(played.errors);
        std::thread::sleep(Duration::from_millis(100));
        played
            .output
            .write_all(b"Content-Length: 4\r\n\r\nnope")
            .unwrap();
        let events = events_from(&rpc, |e| {
            e.iter().any(|e| matches!(e, RpcEvent::Closed { .. }))
        });
        let [RpcEvent::Answer {
            id: answered,
            result: Err(error),
        }, RpcEvent::Closed { reason, stderr }] = &events[..]
        else {
            panic!("{events:?}");
        };
        assert_eq!((*answered, error.kind), (waiting, RpcErrorKind::Closed));
        assert!(reason.starts_with("the server sent bad JSON: "), "{reason}");
        assert!(reason.ends_with(" (exit status 3)"), "{reason}");
        assert_eq!(stderr, "first\nboom\n");
        assert!(!rpc.is_open());
        let late = rpc.request("x", Json::Null, Duration::from_secs(1));
        assert!(matches!(
            &rpc.take_events()[..],
            [RpcEvent::Answer { id, result: Err(RpcError { kind: RpcErrorKind::Closed, .. }) }] if *id == late
        ));
    }

    /// A delayed request goes out after its pause, unless a newer one or a cancel comes
    /// first; its timeout runs from when it is sent.
    // spec: packages/model#R68
    #[test]
    fn a_delayed_request_waits_and_a_newer_one_or_a_cancel_replaces_it() {
        let (child, mut played) = fake_child();
        let rpc = access().rpc_connect(Endpoint::Child(child), Framing::ContentLength, None);
        let started = Instant::now();
        let pause = Duration::from_millis(100);
        let first = rpc.request_later("first", Json::Null, pause, Duration::from_secs(5));
        let second = rpc.request_later("second", Json::Null, pause, Duration::from_millis(100));
        let sent = played.read();
        assert_eq!(sent["method"], "second");
        assert_eq!(sent["id"], Json::from(second));
        assert!(started.elapsed() >= pause);
        assert_eq!(rpc.waiting(), 1, "the first forgotten");
        // An answer to the one replaced is not taken.
        played.write(&serde_json::json!({"jsonrpc": "2.0", "id": first, "result": 1}));
        let events = events_from(&rpc, |e| !e.is_empty());
        let [RpcEvent::Answer {
            id,
            result: Err(error),
        }] = &events[..]
        else {
            panic!("{events:?}");
        };
        assert_eq!((*id, error.kind), (second, RpcErrorKind::Timeout));
        assert!(
            started.elapsed() >= Duration::from_millis(200),
            "timed from the send"
        );

        let third = rpc.request_later(
            "third",
            Json::Null,
            Duration::from_millis(50),
            Duration::from_secs(5),
        );
        rpc.cancel(third);
        rpc.notify("after", Json::Null);
        std::thread::sleep(Duration::from_millis(150));
        rpc.notify("last", Json::Null);
        assert_eq!(played.read()["method"], "after");
        assert_eq!(
            played.read()["method"],
            "last",
            "the cancelled one never sent"
        );
        assert_eq!(rpc.waiting(), 0);
        assert!(!rpc.has_events());
    }
}
