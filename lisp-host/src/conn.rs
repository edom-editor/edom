//! One protocol connection: a reader thread, a writer thread and the queues between them and
//! the thread that owns the `Editor`.
//!
//! The owner never touches the socket. It pops decoded messages from a bounded inbox and pushes
//! encoded frames to an outbox, so neither a silent peer nor one that stops reading can block it.
//! Back-pressure is end to end: when the peer stops reading, the outbox fills, the owner stops
//! serving requests ([`Connection::congested`]), the inbox fills, the reader stops reading and
//! the peer's own writes block.

use std::collections::VecDeque;
use std::io::{self, BufReader, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use edom_protocol::{read_frame, CoreToLisp, DecodeError, FrameError, LispToCore, MAX_FRAME_LEN};

use crate::Waker;

/// Messages the reader may queue before it stops reading from the socket.
const INBOX_CAPACITY: usize = 256;

/// Queued outgoing bytes above which the owner stops serving requests.
const OUTBOX_HIGH_WATER: usize = 1024 * 1024;

/// Queued outgoing bytes past which the runtime is taken to have stopped reading and the
/// connection is ended (spec/lisp/runtime.md#R104): notifications are queued whatever the
/// outbox holds, so without a bound a runtime that stops reading would grow the editor's
/// memory with every key.
const OUTBOX_LIMIT: usize = 64 * 1024 * 1024;

/// Deadlines closer than this are waited for by polling, not with a timed wait.
const POLL_WITHIN: Duration = Duration::from_millis(8);

/// The share of the time left that one timed wait may ask for.
const TIMED_WAIT_SHARE: u32 = 64;

/// How to wait when `remaining` is left before a deadline that must be kept: `Some(timeout)` to
/// block for at most that long and then look again, `None` to poll (yield and look again).
///
/// A timed wait cannot keep a deadline by itself. The kernel may fire a timer late by a multiple
/// of the interval asked for: macOS does so for processes at reduced priority, where a 4 ms
/// wait was measured at 20 to 36 ms (docs/design/decisions/lisp-host.md, E9). So a timed wait asks for a small
/// share of the time left, which leaves room for it to come back late, and the last few
/// milliseconds are polled. An invoke with the default 4 ms budget polls throughout.
fn timed_wait(remaining: Duration) -> Option<Duration> {
    (remaining > POLL_WITHIN).then(|| remaining / TIMED_WAIT_SHARE)
}

/// What the reader thread hands to the owner.
#[derive(Debug)]
pub(crate) enum Incoming {
    /// One frame that parsed as an s-expression, decoded as a message or not.
    /// Boxed: a message is large (a prompt's fields) and the reader queues them.
    Message(Box<Result<LispToCore, DecodeError>>),
    /// The connection ended; nothing follows. Carries the reason.
    Closed(String),
}

pub(crate) enum Recv {
    Item(Incoming),
    TimedOut,
}

/// The frame would exceed the maximum payload size; holds the payload length.
#[derive(Debug)]
pub(crate) struct TooLarge(pub usize);

struct Outbox {
    frames: VecDeque<Vec<u8>>,
    /// Bytes queued or being written.
    bytes: usize,
    closed: bool,
}

struct Shared {
    /// A handle used only to shut the socket down.
    stream: UnixStream,
    outbox: Mutex<Outbox>,
    /// Signalled when a frame is queued or the connection closes (the writer waits on it).
    queued: Condvar,
    /// Signalled when the outbox falls below the high-water mark or the connection closes.
    drained: Condvar,
    waker: Mutex<Option<Waker>>,
    open: AtomicBool,
    close_reason: Mutex<Option<String>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn wake(&self) {
        // Clone out of the lock so a slow waker cannot hold it.
        let waker = lock(&self.waker).clone();
        if let Some(waker) = waker {
            waker();
        }
    }

    /// Close the connection. The first reason given wins and is returned.
    fn close(&self, reason: String) -> String {
        let reason = lock(&self.close_reason).get_or_insert(reason).clone();
        self.open.store(false, Ordering::SeqCst);
        {
            let mut outbox = lock(&self.outbox);
            outbox.closed = true;
            outbox.frames.clear();
        }
        self.queued.notify_all();
        self.drained.notify_all();
        // Unblocks the reader (EOF) and a writer stuck in `write`.
        let _ = self.stream.shutdown(Shutdown::Both);
        reason
    }
}

pub(crate) struct Connection {
    inbox: Receiver<Incoming>,
    shared: Arc<Shared>,
}

impl Connection {
    /// Take over `stream` and start the reader and writer threads.
    pub(crate) fn start(stream: UnixStream) -> io::Result<Connection> {
        stream.set_nonblocking(false)?;
        let read_half = stream.try_clone()?;
        let write_half = stream.try_clone()?;
        let shared = Arc::new(Shared {
            stream,
            outbox: Mutex::new(Outbox {
                frames: VecDeque::new(),
                bytes: 0,
                closed: false,
            }),
            queued: Condvar::new(),
            drained: Condvar::new(),
            waker: Mutex::new(None),
            open: AtomicBool::new(true),
            close_reason: Mutex::new(None),
        });
        let (tx, inbox) = mpsc::sync_channel(INBOX_CAPACITY);
        let connection = Connection { inbox, shared };
        // If the second spawn fails, dropping `connection` closes the socket and stops the first.
        let shared = Arc::clone(&connection.shared);
        thread::Builder::new()
            .name("edom-lisp-reader".to_owned())
            .spawn(move || read_loop(read_half, tx, &shared))?;
        let shared = Arc::clone(&connection.shared);
        thread::Builder::new()
            .name("edom-lisp-writer".to_owned())
            .spawn(move || write_loop(write_half, &shared))?;
        Ok(connection)
    }

    /// Queue a message for the writer thread. Never blocks. Messages queued after the
    /// connection closed are dropped.
    pub(crate) fn send(&self, message: &CoreToLisp) -> Result<(), TooLarge> {
        send_on(&self.shared, message)
    }

    /// A handle that queues messages on this connection from another thread (a file
    /// worker's reply, spec/security/broker.md#R68).
    pub(crate) fn sender(&self) -> Sender {
        Sender {
            shared: Arc::clone(&self.shared),
        }
    }

    /// Whether the peer is so far behind on reading that the owner should stop serving requests.
    pub(crate) fn congested(&self) -> bool {
        let outbox = lock(&self.shared.outbox);
        !outbox.closed && outbox.bytes > OUTBOX_HIGH_WATER
    }

    /// Wait until the outbox is no longer congested. Returns `false` if `deadline` came first.
    pub(crate) fn wait_uncongested(&self, deadline: Instant) -> bool {
        let mut outbox = lock(&self.shared.outbox);
        while !outbox.closed && outbox.bytes > OUTBOX_HIGH_WATER {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            outbox = match timed_wait(remaining) {
                Some(wait) => {
                    self.shared
                        .drained
                        .wait_timeout(outbox, wait)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
                None => {
                    drop(outbox);
                    thread::yield_now();
                    lock(&self.shared.outbox)
                }
            };
        }
        true
    }

    /// The next incoming item, waiting until `deadline` at most. Returns within the deadline
    /// whether or not the kernel's timers are on time; see [`timed_wait`].
    pub(crate) fn recv_deadline(&self, deadline: Instant) -> Recv {
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Recv::TimedOut;
            }
            let received = match timed_wait(remaining) {
                Some(wait) => self.inbox.recv_timeout(wait).map_err(|error| match error {
                    RecvTimeoutError::Timeout => TryRecvError::Empty,
                    RecvTimeoutError::Disconnected => TryRecvError::Disconnected,
                }),
                None => self.inbox.try_recv(),
            };
            match received {
                Ok(incoming) => return Recv::Item(incoming),
                Err(TryRecvError::Disconnected) => return Recv::Item(self.reader_gone()),
                Err(TryRecvError::Empty) => thread::yield_now(),
            }
        }
    }

    /// The next incoming item if one is already queued.
    pub(crate) fn try_recv(&self) -> Option<Incoming> {
        match self.inbox.try_recv() {
            Ok(incoming) => Some(incoming),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(self.reader_gone()),
        }
    }

    fn reader_gone(&self) -> Incoming {
        Incoming::Closed(self.close("the reader thread stopped".to_owned()))
    }

    pub(crate) fn set_waker(&self, waker: Waker) {
        *lock(&self.shared.waker) = Some(waker);
    }

    /// Call the waker, if set (used to ask the event loop for another pump).
    pub(crate) fn wake(&self) {
        self.shared.wake();
    }

    pub(crate) fn is_open(&self) -> bool {
        self.shared.open.load(Ordering::SeqCst)
    }

    /// Close the connection; returns the reason it closed (the first one recorded).
    pub(crate) fn close(&self, reason: String) -> String {
        self.shared.close(reason)
    }

    /// Wait until everything queued has been written, the connection closes, or `deadline`
    /// passes. For the one message that must still go out before a deliberate close.
    pub(crate) fn flush(&self, deadline: Instant) {
        while self.is_open() && Instant::now() < deadline {
            if lock(&self.shared.outbox).bytes == 0 {
                return;
            }
            std::thread::sleep(std::time::Duration::from_micros(200));
        }
    }
}

/// Queues messages on a connection from another thread; see [`Connection::sender`].
#[derive(Clone)]
pub(crate) struct Sender {
    shared: Arc<Shared>,
}

impl Sender {
    /// As [`Connection::wake`].
    pub(crate) fn wake(&self) {
        self.shared.wake();
    }

    /// As [`Connection::is_open`].
    pub(crate) fn is_open(&self) -> bool {
        self.shared.open.load(Ordering::SeqCst)
    }

    /// As [`Connection::send`].
    pub(crate) fn send(&self, message: &CoreToLisp) -> Result<(), TooLarge> {
        send_on(&self.shared, message)
    }
}

fn send_on(shared: &Shared, message: &CoreToLisp) -> Result<(), TooLarge> {
    let payload = message.to_sexp().to_string();
    if payload.len() > MAX_FRAME_LEN {
        return Err(TooLarge(payload.len()));
    }
    let len = u32::try_from(payload.len()).map_err(|_| TooLarge(payload.len()))?;
    let mut frame = Vec::with_capacity(4 + payload.len());
    frame.extend_from_slice(&len.to_be_bytes());
    frame.extend_from_slice(payload.as_bytes());
    let stopped_reading = {
        let mut outbox = lock(&shared.outbox);
        if outbox.closed {
            None
        } else if outbox.bytes + frame.len() > OUTBOX_LIMIT {
            Some(outbox.bytes)
        } else {
            outbox.bytes += frame.len();
            outbox.frames.push_back(frame);
            shared.queued.notify_one();
            None
        }
    };
    if let Some(waiting) = stopped_reading {
        // The reader sees the shutdown and reports the close, with this reason, to the
        // owner: the runtime's death (R50) or, for the sandbox, its end (broker R65).
        shared.close(format!(
            "the runtime stopped reading: {waiting} bytes wait for it"
        ));
    }
    Ok(())
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.shared.close("the host was dropped".to_owned());
    }
}

fn read_loop(stream: UnixStream, tx: SyncSender<Incoming>, shared: &Shared) {
    let mut reader = BufReader::new(stream);
    loop {
        let incoming = match read_frame(&mut reader) {
            Ok(datum) => Incoming::Message(Box::new(LispToCore::from_sexp(&datum))),
            Err(error) => {
                let reason = match error {
                    FrameError::Closed => "the Lisp runtime closed the connection".to_owned(),
                    other => format!("bad frame from the Lisp runtime: {other}"),
                };
                Incoming::Closed(shared.close(reason))
            }
        };
        let last = matches!(incoming, Incoming::Closed(_));
        // Blocks while the inbox is full; fails once the owner is gone.
        if tx.send(incoming).is_err() {
            return;
        }
        shared.wake();
        if last {
            return;
        }
    }
}

fn write_loop(mut stream: UnixStream, shared: &Shared) {
    loop {
        let frame = {
            let mut outbox = lock(&shared.outbox);
            loop {
                if outbox.closed {
                    return;
                }
                if let Some(frame) = outbox.frames.pop_front() {
                    break frame;
                }
                outbox = shared
                    .queued
                    .wait(outbox)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        };
        if let Err(error) = stream.write_all(&frame) {
            // The reader sees the shutdown and reports the close to the owner.
            shared.close(format!("write to the Lisp runtime failed: {error}"));
            return;
        }
        let relieved = {
            let mut outbox = lock(&shared.outbox);
            let was_over = outbox.bytes > OUTBOX_HIGH_WATER;
            outbox.bytes = outbox.bytes.saturating_sub(frame.len());
            was_over && outbox.bytes <= OUTBOX_HIGH_WATER
        };
        if relieved {
            shared.drained.notify_all();
            shared.wake();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use edom_protocol::{Value, WireError};

    /// A runtime that stops reading has its connection ended once 64 MiB waits for it,
    /// however the bytes were queued (spec/lisp/runtime.md#R104).
    // spec: lisp/runtime#R104
    #[test]
    fn a_runtime_that_stops_reading_is_disconnected_at_the_bound() {
        const LIMIT: usize = 64 * 1024 * 1024;
        const MIB: usize = 1024 * 1024;
        let (ours, theirs) = UnixStream::pair().unwrap();
        let conn = Connection::start(ours).unwrap();
        // One reply of 1 MiB, queued again and again for a peer that never reads.
        let reply = CoreToLisp::Reply {
            id: 1,
            result: Ok::<Value, WireError>(Value::Str("x".repeat(MIB))),
        };
        for _ in 0..(LIMIT / MIB + 8) {
            assert!(conn.send(&reply).is_ok());
        }
        assert!(!conn.is_open(), "the connection outlived the bound");
        let queued = lock(&conn.shared.outbox).bytes;
        assert!(queued <= LIMIT, "{queued} bytes kept");
        let deadline = Instant::now() + Duration::from_secs(5);
        let reason = loop {
            match conn.recv_deadline(deadline) {
                Recv::Item(Incoming::Closed(reason)) => break reason,
                Recv::Item(Incoming::Message(_)) => {}
                Recv::TimedOut => panic!("no close was reported"),
            }
        };
        assert!(reason.contains("stopped reading"), "{reason}");
        drop(theirs);
    }
}
