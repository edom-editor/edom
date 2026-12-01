//! Many connections to a daemon over one byte stream: what one `ssh` process to another
//! machine carries (TERM-0035).
//!
//! The editor opens a connection to the daemon for requests and one per attached session
//! (TERM-0030). To a daemon on another machine all of them go over one
//! `ssh HOST edom-ptyd --mux`, so that ssh authenticates once per host and one process
//! per host is all there is to watch. The far end, [`relay`], opens a connection to its
//! machine's daemon for every channel the editor opens and copies bytes both ways; the
//! daemon sees ordinary clients and checks each one's user as always.
//!
//! ```text
//! preamble:  "edom-ptyd mux 2\n", from the relay, after anything a shell printed first
//! frame:     u32 big-endian length of the rest | u8 kind | u32 channel | payload
//! kinds:     OPEN (editor to relay), DATA (bytes), CLOSE (optional reason), CREDIT (u32)
//! ```
//!
//! In version 2 an OPEN's payload names the service the channel is for
//! (spec/platform/remote-files.md#R29): empty or `ptyd`, a connection to the daemon as in
//! version 1; `files`, the agent's file service ([`super::agent`]), served by the relay
//! itself; `exec`, one program on the host per channel ([`super::exec`]), served by the
//! relay too. The editor speaks
//! both versions: over a relay of version 1 it opens only daemon connections.
//!
//! Each side may send [`WINDOW`] bytes on a channel before the other has said it read
//! them (CREDIT), so a session whose reader is slow holds back only its own channel: the
//! relay stops reading that daemon connection, which then slows that program as a slow
//! local client would (and the daemon lets go of a client that takes nothing for 5 s).
//! Channels are numbered by the editor and never reused. A CLOSE ends a channel in both
//! directions. When the stream ends every channel ends with it.

use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// What the relay writes before its first frame. Anything before it (a shell's startup
/// files may print) is skipped, up to [`PREAMBLE_SCAN`] bytes.
pub const PREAMBLE: &[u8] = b"edom-ptyd mux 2\n";
/// The version of the mux this build's relay speaks; the editor's end speaks 1 and 2.
pub const MUX_VERSION: u16 = 2;
/// What every preamble starts with; the version and a line feed follow.
const PREAMBLE_HEAD: &[u8] = b"edom-ptyd mux ";
/// The service of a daemon connection, the files service and programs (reserved).
pub const SERVICE_PTYD: &str = "ptyd";
pub const SERVICE_FILES: &str = "files";
pub const SERVICE_EXEC: &str = "exec";
/// How many bytes before the preamble are skipped at most.
pub const PREAMBLE_SCAN: usize = 64 * 1024;
/// Bytes a side may send on a channel before the other says it read them.
pub const WINDOW: usize = 1 << 20;
/// The most bytes of one DATA frame.
pub const CHUNK: usize = 64 * 1024;
/// The longest frame: a chunk and its header, or a reason.
const FRAME_MAX: usize = CHUNK + 16;

const OPEN: u8 = 1;
const DATA: u8 = 2;
const CLOSE: u8 = 3;
const CREDIT: u8 = 4;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The two ends of a byte stream to the relay, and what to do when it is done with (kill
/// the ssh process).
pub struct Pipe {
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
    /// Called once, on a thread of its own, when the multiplexer stops, after the
    /// writer was dropped (the other side's input ends): wait a little for the process
    /// to end by itself, then kill it.
    pub close: Option<Box<dyn FnOnce() + Send>>,
    /// Why the stream ended, as far as the other side said (ssh's standard error): for
    /// the message when the relay never answered.
    pub describe: Option<Box<dyn Fn() -> String + Send + Sync>>,
}

impl Pipe {
    /// A pipe over a child process's standard streams (ssh): its output is read, its
    /// input written, the last of its standard error kept to say why it ended, and `stop`
    /// called when the multiplexer is done with it ([`Pipe::close`]).
    pub fn from_child(
        stdout: Box<dyn Read + Send>,
        stdin: Box<dyn Write + Send>,
        mut stderr: Box<dyn Read + Send>,
        stop: Box<dyn FnOnce() + Send>,
    ) -> Pipe {
        /// What is kept of standard error: its end.
        const KEPT: usize = 4096;
        let said = Arc::new((Mutex::new((Vec::<u8>::new(), false)), Condvar::new()));
        {
            let said = said.clone();
            let _ = std::thread::Builder::new()
                .name("mux-stderr".into())
                .stack_size(64 * 1024)
                .spawn(move || {
                    let mut buf = [0u8; 1024];
                    loop {
                        match stderr.read(&mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                let mut kept = lock(&said.0);
                                kept.0.extend_from_slice(&buf[..n]);
                                let excess = kept.0.len().saturating_sub(KEPT);
                                kept.0.drain(..excess);
                            }
                        }
                    }
                    lock(&said.0).1 = true;
                    said.1.notify_all();
                });
        }
        Pipe {
            reader: stdout,
            writer: stdin,
            close: Some(stop),
            describe: Some(Box::new(move || {
                // The stream ended; standard error ends with the process, soon.
                let deadline = Instant::now() + Duration::from_millis(500);
                let mut kept = lock(&said.0);
                while !kept.1 {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        break;
                    }
                    kept = said
                        .1
                        .wait_timeout(kept, left)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0;
                }
                let text = String::from_utf8_lossy(&kept.0);
                text.lines()
                    .map(str::trim)
                    .rfind(|line| !line.is_empty())
                    .unwrap_or("")
                    .to_owned()
            })),
        }
    }
}

struct Shared {
    writer: Mutex<Box<dyn Write + Send>>,
    channels: Mutex<HashMap<u32, Arc<Chan>>>,
    next: AtomicU32,
    dead: AtomicBool,
    /// Why it died.
    why: Mutex<Option<String>>,
    /// Whether the preamble came; with `ready`'s condvar.
    ready: Mutex<Option<Result<(), String>>>,
    ready_cond: Condvar,
    close: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    describe: Option<Box<dyn Fn() -> String + Send + Sync>>,
    /// Channels opened by the other side are handed to this, with the service named
    /// (the relay's side).
    on_open: Option<Box<dyn Fn(MuxStream, String) + Send + Sync>>,
    /// The version the relay said it speaks.
    version: std::sync::atomic::AtomicU16,
}

struct Chan {
    id: u32,
    state: Mutex<ChanState>,
    cond: Condvar,
}

#[derive(Default)]
struct ChanState {
    inbox: VecDeque<u8>,
    /// Bytes this side may still send.
    credit: usize,
    /// Bytes read here and not yet reported to the other side.
    unacked: usize,
    /// The other side closed it, with why if it said.
    closed_there: bool,
    reason: Option<String>,
    /// This side closed it.
    closed_here: bool,
    read_timeout: Option<Duration>,
    write_timeout: Option<Duration>,
}

/// One end of a multiplexed byte stream. Dropping it (with every clone) closes its
/// channel, if it was not closed before.
pub struct Mux {
    shared: Arc<Shared>,
}

impl Shared {
    fn send(&self, kind: u8, channel: u32, payload: &[u8]) -> io::Result<()> {
        if self.dead.load(Ordering::Acquire) {
            return Err(self.gone());
        }
        let len = 5 + payload.len();
        let mut frame = Vec::with_capacity(4 + len);
        frame.extend_from_slice(&(len as u32).to_be_bytes());
        frame.push(kind);
        frame.extend_from_slice(&channel.to_le_bytes());
        frame.extend_from_slice(payload);
        let mut writer = lock(&self.writer);
        let result = writer.write_all(&frame).and_then(|()| writer.flush());
        drop(writer);
        if let Err(error) = &result {
            self.die(&format!("cannot write: {error}"));
        }
        result
    }

    fn gone(&self) -> io::Error {
        let why = lock(&self.why)
            .clone()
            .unwrap_or_else(|| "the connection ended".to_owned());
        io::Error::new(io::ErrorKind::BrokenPipe, why)
    }

    /// The stream is over: every channel ends, and whatever carried it is stopped.
    fn die(&self, why: &str) {
        if self.dead.swap(true, Ordering::AcqRel) {
            return;
        }
        lock(&self.why).get_or_insert_with(|| why.to_owned());
        {
            let mut ready = lock(&self.ready);
            if ready.is_none() {
                *ready = Some(Err(why.to_owned()));
            }
            self.ready_cond.notify_all();
        }
        let channels: Vec<Arc<Chan>> = lock(&self.channels).drain().map(|(_, c)| c).collect();
        for chan in channels {
            lock(&chan.state).closed_there = true;
            chan.cond.notify_all();
        }
        // The other side's input ends, so that it stops after reading what was sent
        // (killing ssh at once could lose the last keys typed); unless a write is stuck in
        // it, which the stop then ends. The stop waits: not on the caller's thread.
        if let Ok(mut writer) = self.writer.try_lock() {
            *writer = Box::new(io::sink());
        }
        if let Some(close) = lock(&self.close).take() {
            // Without a thread the stop is lost with the closure, and the process ends
            // when its input does.
            let _ = std::thread::Builder::new()
                .name("mux-close".into())
                .stack_size(64 * 1024)
                .spawn(close);
        }
    }

    fn channel(&self, id: u32) -> Option<Arc<Chan>> {
        lock(&self.channels).get(&id).cloned()
    }

    fn new_channel(self: &Arc<Self>, id: u32) -> MuxStream {
        let chan = Arc::new(Chan {
            id,
            state: Mutex::new(ChanState {
                credit: WINDOW,
                ..ChanState::default()
            }),
            cond: Condvar::new(),
        });
        lock(&self.channels).insert(id, chan.clone());
        MuxStream {
            handle: Arc::new(Handle {
                shared: self.clone(),
                chan,
            }),
        }
    }

    /// Read frames until the stream ends.
    fn pump(self: &Arc<Self>, mut reader: Box<dyn Read + Send>, preamble: bool) {
        if preamble {
            match find_preamble(&mut reader) {
                Ok((version, rest)) => {
                    self.version.store(version, Ordering::Release);
                    *lock(&self.ready) = Some(Ok(()));
                    self.ready_cond.notify_all();
                    reader = Box::new(io::Cursor::new(rest).chain(reader));
                }
                Err(error) => {
                    let mut why = error.to_string();
                    if let Some(describe) = &self.describe {
                        let said = describe();
                        if !said.is_empty() {
                            why = said;
                        }
                    }
                    self.die(&why);
                    return;
                }
            }
        }
        let why = loop {
            match read_frame(&mut reader) {
                Ok(Some((kind, id, payload))) => {
                    if let Err(why) = self.take(kind, id, payload) {
                        break why;
                    }
                }
                Ok(None) => break "the connection ended".to_owned(),
                Err(error) => break format!("the connection broke: {error}"),
            }
        };
        let why = match &self.describe {
            Some(describe) => {
                let said = describe();
                if said.is_empty() {
                    why
                } else {
                    format!("{why}: {said}")
                }
            }
            None => why,
        };
        self.die(&why);
    }

    fn take(self: &Arc<Self>, kind: u8, id: u32, payload: Vec<u8>) -> Result<(), String> {
        match kind {
            DATA => {
                let Some(chan) = self.channel(id) else {
                    return Ok(());
                };
                let mut state = lock(&chan.state);
                if state.closed_here {
                    return Ok(());
                }
                if state.inbox.len() + payload.len() > WINDOW {
                    return Err("the other side sent more than it was allowed".to_owned());
                }
                state.inbox.extend(payload);
                chan.cond.notify_all();
            }
            CREDIT => {
                let n = payload
                    .get(..4)
                    .and_then(|b| b.try_into().ok())
                    .map_or(0, u32::from_le_bytes) as usize;
                if let Some(chan) = self.channel(id) {
                    let mut state = lock(&chan.state);
                    state.credit = (state.credit + n).min(WINDOW);
                    chan.cond.notify_all();
                }
            }
            CLOSE => {
                if let Some(chan) = lock(&self.channels).remove(&id) {
                    let mut state = lock(&chan.state);
                    state.closed_there = true;
                    state.reason = (!payload.is_empty())
                        .then(|| String::from_utf8_lossy(&payload).into_owned());
                    chan.cond.notify_all();
                }
            }
            OPEN => {
                let Some(on_open) = &self.on_open else {
                    return Err("the other side opened a channel".to_owned());
                };
                if self.channel(id).is_some() {
                    return Err("a channel was opened twice".to_owned());
                }
                let service = String::from_utf8_lossy(&payload).into_owned();
                on_open(self.new_channel(id), service);
            }
            other => return Err(format!("a frame of unknown kind {other}")),
        }
        Ok(())
    }
}

/// Skip to the preamble; the version it names and what was read after it. A preamble of
/// a version other than 1 and 2 is an error saying so (spec/platform/remote-files.md#R28).
fn find_preamble(reader: &mut impl Read) -> io::Result<(u16, Vec<u8>)> {
    let mut seen = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "edom-ptyd did not answer (is it installed there?)",
                ))
            }
            Ok(n) => n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        seen.extend_from_slice(&buf[..n]);
        if let Some((version, end)) = preamble_in(&seen) {
            if !(1..=MUX_VERSION).contains(&version) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("edom-ptyd speaks mux {version}; this edom speaks 1 and 2"),
                ));
            }
            return Ok((version, seen.split_off(end)));
        }
        if seen.len() > PREAMBLE_SCAN + PREAMBLE.len() + 8 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "edom-ptyd did not answer as expected (something printed a lot first)",
            ));
        }
    }
}

/// The first whole preamble in `seen`, `edom-ptyd mux N\n` with N 1 to 5 digits: its
/// version (saturated) and where it ends.
fn preamble_in(seen: &[u8]) -> Option<(u16, usize)> {
    let mut from = 0;
    while let Some(at) = seen[from..]
        .windows(PREAMBLE_HEAD.len())
        .position(|w| w == PREAMBLE_HEAD)
    {
        let start = from + at + PREAMBLE_HEAD.len();
        let digits = seen[start..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
        match seen.get(start + digits) {
            Some(b'\n') if (1..=5).contains(&digits) => {
                let text = std::str::from_utf8(&seen[start..start + digits]).ok()?;
                let version = text.parse::<u32>().ok()?;
                return Some((
                    u16::try_from(version).unwrap_or(u16::MAX),
                    start + digits + 1,
                ));
            }
            // Not yet all there.
            None => return None,
            _ => from = start,
        }
    }
    None
}

fn read_frame(reader: &mut impl Read) -> io::Result<Option<(u8, u32, Vec<u8>)>> {
    let mut len = [0u8; 4];
    let mut got = 0;
    while got < 4 {
        match reader.read(&mut len[got..]) {
            Ok(0) if got == 0 => return Ok(None),
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => got += n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    let len = u32::from_be_bytes(len) as usize;
    if !(5..=FRAME_MAX).contains(&len) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("a frame of {len} bytes"),
        ));
    }
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body)?;
    let kind = body[0];
    let id = u32::from_le_bytes([body[1], body[2], body[3], body[4]]);
    body.drain(..5);
    Ok(Some((kind, id, body)))
}

impl Mux {
    /// The editor's end: wait up to `timeout` for the relay's preamble on `pipe`, then
    /// read its frames on a thread of its own.
    pub fn client(pipe: Pipe, timeout: Duration) -> io::Result<Mux> {
        let Pipe {
            reader,
            writer,
            close,
            describe,
        } = pipe;
        let shared = Arc::new(Shared {
            writer: Mutex::new(writer),
            channels: Mutex::new(HashMap::new()),
            next: AtomicU32::new(1),
            dead: AtomicBool::new(false),
            why: Mutex::new(None),
            ready: Mutex::new(None),
            ready_cond: Condvar::new(),
            close: Mutex::new(close),
            describe,
            on_open: None,
            version: std::sync::atomic::AtomicU16::new(0),
        });
        {
            let shared = shared.clone();
            std::thread::Builder::new()
                .name("ptyd-mux".into())
                .stack_size(256 * 1024)
                .spawn(move || shared.pump(reader, true))?;
        }
        let deadline = Instant::now() + timeout;
        let mut ready = lock(&shared.ready);
        loop {
            match &*ready {
                Some(Ok(())) => break,
                Some(Err(why)) => {
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionRefused,
                        why.clone(),
                    ))
                }
                None => {}
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                drop(ready);
                shared.die("no answer in time");
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("no answer in {} s", timeout.as_secs()),
                ));
            }
            ready = shared
                .ready_cond
                .wait_timeout(ready, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        drop(ready);
        Ok(Mux { shared })
    }

    /// Open a channel: on the other side, a new connection to its daemon.
    pub fn open(&self) -> io::Result<MuxStream> {
        let id = self.shared.next.fetch_add(1, Ordering::Relaxed);
        let stream = self.shared.new_channel(id);
        self.shared.send(OPEN, id, &[])?;
        Ok(stream)
    }

    /// Open a channel for `service` ([`SERVICE_FILES`], ...). A relay of mux 1 serves only
    /// daemon connections: any other service is refused here, before anything is sent
    /// (spec/platform/remote-files.md#R29).
    pub fn open_service(&self, service: &str) -> io::Result<MuxStream> {
        if service.is_empty() || service == SERVICE_PTYD {
            return self.open();
        }
        if self.version() < 2 {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("its edom-ptyd speaks mux {}", self.version()),
            ));
        }
        let id = self.shared.next.fetch_add(1, Ordering::Relaxed);
        let stream = self.shared.new_channel(id);
        self.shared.send(OPEN, id, service.as_bytes())?;
        Ok(stream)
    }

    /// The version of the mux the relay speaks (1 or 2).
    pub fn version(&self) -> u16 {
        self.shared.version.load(Ordering::Acquire)
    }

    /// Whether the stream still runs.
    pub fn alive(&self) -> bool {
        !self.shared.dead.load(Ordering::Acquire)
    }

    /// Why it stopped, once it has.
    pub fn why(&self) -> Option<String> {
        lock(&self.shared.why).clone()
    }

    /// End the stream and every channel on it (and the ssh process under it).
    pub fn close(&self) {
        self.shared.die("closed");
    }

    /// Channels open now.
    pub fn channels(&self) -> usize {
        lock(&self.shared.channels).len()
    }
}

impl Drop for Mux {
    fn drop(&mut self) {
        self.shared.die("closed");
    }
}

/// The relay's end: write the preamble to `output`, then hand every channel the other
/// side opens to `on_open`, until `input` ends. Blocks. Every channel is handed over,
/// whatever service it names: [`serve_services`] says which.
pub fn serve(
    input: Box<dyn Read + Send>,
    output: Box<dyn Write + Send>,
    on_open: impl Fn(MuxStream) + Send + Sync + 'static,
) -> io::Result<()> {
    serve_services(input, output, MUX_VERSION, move |channel, _| {
        on_open(channel)
    })
}

/// [`serve`] in mux `version` (1 or 2), handing each channel over with the service its
/// OPEN named (empty for mux 1 and a daemon connection). Tests run a relay of version 1
/// with it.
pub fn serve_services(
    input: Box<dyn Read + Send>,
    output: Box<dyn Write + Send>,
    version: u16,
    on_open: impl Fn(MuxStream, String) + Send + Sync + 'static,
) -> io::Result<()> {
    let shared = Arc::new(Shared {
        writer: Mutex::new(output),
        channels: Mutex::new(HashMap::new()),
        next: AtomicU32::new(1),
        dead: AtomicBool::new(false),
        why: Mutex::new(None),
        ready: Mutex::new(Some(Ok(()))),
        ready_cond: Condvar::new(),
        close: Mutex::new(None),
        describe: None,
        on_open: Some(Box::new(on_open)),
        version: std::sync::atomic::AtomicU16::new(version),
    });
    {
        let mut writer = lock(&shared.writer);
        writer.write_all(format!("edom-ptyd mux {version}\n").as_bytes())?;
        writer.flush()?;
    }
    shared.pump(input, false);
    Ok(())
}

struct Handle {
    shared: Arc<Shared>,
    chan: Arc<Chan>,
}

impl Handle {
    fn close(&self, reason: Option<&str>) {
        let send = {
            let mut state = lock(&self.chan.state);
            let send = !state.closed_here && !state.closed_there;
            state.closed_here = true;
            self.chan.cond.notify_all();
            send
        };
        lock(&self.shared.channels).remove(&self.chan.id);
        if send {
            let _ = self
                .shared
                .send(CLOSE, self.chan.id, reason.map_or(&[][..], str::as_bytes));
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.close(None);
    }
}

/// One channel: a connection to the daemon on the other side. Cloning gives another
/// handle on the same channel, as `UnixStream::try_clone` does.
#[derive(Clone)]
pub struct MuxStream {
    handle: Arc<Handle>,
}

impl MuxStream {
    pub fn set_read_timeout(&self, timeout: Option<Duration>) {
        lock(&self.handle.chan.state).read_timeout = timeout;
    }

    pub fn set_write_timeout(&self, timeout: Option<Duration>) {
        lock(&self.handle.chan.state).write_timeout = timeout;
    }

    /// Close the channel: both directions, at once.
    pub fn shutdown(&self) {
        self.handle.close(None);
    }

    /// Close it, saying why (the relay could not reach its daemon).
    pub fn refuse(&self, reason: &str) {
        self.handle.close(Some(reason));
    }

    fn read_bytes(&self, out: &mut [u8]) -> io::Result<usize> {
        let chan = &self.handle.chan;
        let mut state = lock(&chan.state);
        let deadline = state.read_timeout.map(|t| Instant::now() + t);
        loop {
            if !state.inbox.is_empty() {
                let n = out.len().min(state.inbox.len());
                for (slot, byte) in out.iter_mut().zip(state.inbox.drain(..n)) {
                    *slot = byte;
                }
                state.unacked += n;
                let ack = (state.unacked >= WINDOW / 4 || state.inbox.is_empty())
                    .then(|| std::mem::take(&mut state.unacked));
                let open = !state.closed_here && !state.closed_there;
                drop(state);
                if let (Some(ack), true) = (ack, open) {
                    let _ = self
                        .handle
                        .shared
                        .send(CREDIT, chan.id, &(ack as u32).to_le_bytes());
                }
                return Ok(n);
            }
            if state.closed_there {
                return match state.reason.take() {
                    Some(reason) => Err(io::Error::new(io::ErrorKind::ConnectionRefused, reason)),
                    None if self.handle.shared.dead.load(Ordering::Acquire) => {
                        Err(self.handle.shared.gone())
                    }
                    None => Ok(0),
                };
            }
            if state.closed_here {
                return Ok(0);
            }
            state = match deadline {
                None => chan
                    .cond
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner),
                Some(deadline) => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Err(io::ErrorKind::TimedOut.into());
                    }
                    chan.cond
                        .wait_timeout(state, left)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
            };
        }
    }

    fn write_bytes(&self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.is_empty() {
            return Ok(0);
        }
        let chan = &self.handle.chan;
        let mut state = lock(&chan.state);
        let deadline = state.write_timeout.map(|t| Instant::now() + t);
        loop {
            if state.closed_here || state.closed_there {
                if self.handle.shared.dead.load(Ordering::Acquire) {
                    return Err(self.handle.shared.gone());
                }
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            if state.credit > 0 {
                let n = bytes.len().min(state.credit).min(CHUNK);
                state.credit -= n;
                drop(state);
                self.handle.shared.send(DATA, chan.id, &bytes[..n])?;
                return Ok(n);
            }
            state = match deadline {
                None => chan
                    .cond
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner),
                Some(deadline) => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Err(io::ErrorKind::TimedOut.into());
                    }
                    chan.cond
                        .wait_timeout(state, left)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
            };
        }
    }
}

impl Read for &MuxStream {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        self.read_bytes(out)
    }
}

impl Write for &MuxStream {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.write_bytes(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Read for MuxStream {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        self.read_bytes(out)
    }
}

impl Write for MuxStream {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.write_bytes(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The mux version a relay started with `arg` writes (R133, terminals R168): `--mux` alone
/// is an editor of before mux 2, which reads only `edom-ptyd mux 1\n`; `--mux=N` the
/// highest version the editor reads, so the lower of it and this relay's. `None` for
/// another argument.
pub fn mux_version_asked(arg: &str) -> Option<u16> {
    match arg.strip_prefix("--mux") {
        Some("") => Some(1),
        Some(rest) => {
            let asked: u16 = rest.strip_prefix('=')?.parse().ok()?;
            (asked >= 1).then(|| asked.min(MUX_VERSION))
        }
        None => None,
    }
}

/// `edom-ptyd --mux`: carry the channels of the editor at the other end of standard input
/// and output, each to a connection of its own to the daemon of `dir`, which is started
/// (`daemon`) if none answers. Returns when standard input ends; the daemon's clients
/// then go, and their programs go on.
pub fn relay(
    dir: &Path,
    daemon: &Path,
    idle_exit: Option<Duration>,
    version: u16,
    input: Box<dyn Read + Send>,
    output: Box<dyn Write + Send>,
) -> io::Result<()> {
    // Make sure one runs before saying hello, so that a daemon that cannot start is said
    // at once rather than on every channel.
    drop(super::Client::connect_or_start(dir, daemon, idle_exit)?);
    let dir = dir.to_path_buf();
    let daemon = daemon.to_path_buf();
    // The channels still giving the daemon what the editor sent.
    let carrying: Arc<(Mutex<usize>, Condvar)> = Arc::default();
    let counted = carrying.clone();
    // The agent's channels and the programs they run, ended before this process exits.
    let agents = super::exec::Channels::default();
    let served_by = agents.clone();
    let served = serve_services(input, output, version, move |channel, service| {
        match service.as_str() {
            "" | SERVICE_PTYD => {}
            // Served here, as the user the relay runs as, with no token: ssh's login is
            // the door (spec/platform/remote-files.md#R31).
            SERVICE_FILES => {
                serve_files_in(channel, super::agent::AgentOptions::default(), &served_by);
                return;
            }
            SERVICE_EXEC => {
                serve_exec_in(channel, super::agent::AgentOptions::default(), &served_by);
                return;
            }
            other => {
                let shown: String = other.chars().take(64).filter(|c| !c.is_control()).collect();
                channel.refuse(&format!("unknown service {shown}"));
                return;
            }
        }
        // Checked as the client checks (R117) before the token goes to it (R139).
        let connected = super::connect_checked(&dir).or_else(|_| {
            // It went (idle) since: start it again.
            drop(super::Client::connect_or_start(&dir, &daemon, idle_exit)?);
            super::connect_checked(&dir)
        });
        // The editor's hello goes on with this machine's token (SEC-0083).
        let connected = connected.and_then(|stream| Ok((stream, super::read_token(&dir)?)));
        match connected {
            Ok((stream, token)) => carry(channel, stream, token, counted.clone()),
            Err(error) => channel.refuse(&format!("edom-ptyd on {}: {error}", dir.display())),
        }
    });
    // The stream ended (ssh went, edom quit or cleaned up): every program run for the
    // editor here ends before this process does, as nothing else would end it (R179).
    let deadline = Instant::now() + Duration::from_secs(5);
    agents.end_all();
    // What came before the stream's end still reaches the daemon before this process
    // exits, the last keys typed included.
    let (count, done) = &*carrying;
    let mut left = lock(count);
    while *left > 0 {
        let wait = deadline.saturating_duration_since(Instant::now());
        if wait.is_zero() {
            break;
        }
        left = done
            .wait_timeout(left, wait)
            .unwrap_or_else(PoisonError::into_inner)
            .0;
    }
    served
}

/// Serve the agent's file service on `channel`, on a thread of its own: what the relay does
/// with a `files` channel, and what tests' in-process hosts do.
pub fn serve_files(channel: MuxStream, options: super::agent::AgentOptions) {
    serve_files_in(channel, options, &super::exec::Channels::default());
}

/// [`serve_files`], counted among a relay's `channels` until it has ended (R179, R40).
pub fn serve_files_in(
    channel: MuxStream,
    options: super::agent::AgentOptions,
    channels: &super::exec::Channels,
) {
    let input = channel.clone();
    let serving = channels.serving();
    let spawned = std::thread::Builder::new()
        .name("edom-files".into())
        .stack_size(256 * 1024)
        .spawn(move || {
            super::agent::serve(Box::new(input), Box::new(channel), options);
            drop(serving);
        });
    // Without a thread the channel is dropped, and so closed: the editor is told.
    drop(spawned);
}

/// Serve the agent's exec service on `channel` (one program, spec/platform/remote-files.md
/// §4.5), on a thread of its own: what the relay does with an `exec` channel, and what
/// tests' in-process hosts do. The program ends when the channel does (R51).
pub fn serve_exec(channel: MuxStream, options: super::agent::AgentOptions) {
    serve_exec_in(channel, options, &super::exec::Channels::default());
}

/// [`serve_exec`], its program among a relay's `channels`, which ends it before the relay
/// exits (R179).
pub fn serve_exec_in(
    channel: MuxStream,
    options: super::agent::AgentOptions,
    channels: &super::exec::Channels,
) {
    let input = channel.clone();
    let channels = channels.clone();
    let spawned = std::thread::Builder::new()
        .name("edom-exec".into())
        .stack_size(256 * 1024)
        .spawn(move || {
            super::exec::serve_in(Box::new(input), Box::new(channel), options, &channels);
        });
    // Without a thread the channel is dropped, and so closed: the editor is told.
    drop(spawned);
}

/// Copy bytes between a channel and a daemon connection, a thread each way. `carrying`
/// counts the channels whose bytes to the daemon are not all written yet.
fn carry(
    channel: MuxStream,
    stream: std::os::unix::net::UnixStream,
    token: String,
    carrying: Arc<(Mutex<usize>, Condvar)>,
) {
    let Ok(to_daemon) = stream.try_clone() else {
        channel.shutdown();
        return;
    };
    let from = channel.clone();
    *lock(&carrying.0) += 1;
    let done = carrying.clone();
    let spawned = std::thread::Builder::new()
        .name("mux-in".into())
        .stack_size(128 * 1024)
        .spawn(move || {
            let mut to_daemon = to_daemon;
            let mut buf = vec![0u8; CHUNK];
            let greeted = super::wire::relay_hello(&mut &from, &mut to_daemon, &token);
            loop {
                if !matches!(greeted, Ok(true)) {
                    break;
                }
                match (&from).read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if to_daemon.write_all(&buf[..n]).is_err() {
                            break;
                        }
                    }
                }
            }
            let _ = to_daemon.shutdown(std::net::Shutdown::Both);
            from.shutdown();
            *lock(&done.0) -= 1;
            done.1.notify_all();
        });
    if spawned.is_err() {
        *lock(&carrying.0) -= 1;
        channel.shutdown();
        return;
    }
    let _ = std::thread::Builder::new()
        .name("mux-out".into())
        .stack_size(128 * 1024)
        .spawn(move || {
            let mut from_daemon = stream;
            let mut buf = vec![0u8; CHUNK];
            loop {
                match from_daemon.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if (&channel).write_all(&buf[..n]).is_err() {
                            break;
                        }
                    }
                }
            }
            // Only this direction: the other thread may still have the editor's last
            // bytes to write (its keys, then the detach); it closes the rest.
            let _ = from_daemon.shutdown(std::net::Shutdown::Read);
            channel.shutdown();
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;

    /// A relay writes the preamble of the highest version the editor reads: mux 1 for a
    /// bare `--mux` (an edom of before mux 2), never more than its own.
    // spec: platform/remote-files#R133, platform/terminals#R168
    #[test]
    fn a_relay_writes_what_the_editor_reads() {
        assert_eq!(mux_version_asked("--mux"), Some(1));
        assert_eq!(mux_version_asked("--mux=2"), Some(2));
        assert_eq!(mux_version_asked("--mux=1"), Some(1));
        assert_eq!(mux_version_asked("--mux=9"), Some(MUX_VERSION));
        assert_eq!(mux_version_asked("--mux=0"), None);
        assert_eq!(mux_version_asked("--mux=x"), None);
        assert_eq!(mux_version_asked("--muxy"), None);
        assert_eq!(mux_version_asked("--stdio"), None);
        // What the relay then writes, read by an editor of mux 1 only.
        let (pipe, far) = pipe_pair();
        let Pipe { reader, writer, .. } = pipe;
        std::thread::spawn(move || {
            let _ = serve_services(reader, writer, 1, |channel, _| channel.refuse("no"));
        });
        let mut far = far;
        let mut preamble = [0u8; 16];
        far.read_exact(&mut preamble).unwrap();
        assert_eq!(&preamble, b"edom-ptyd mux 1\n");
    }

    fn pipe_pair() -> (Pipe, UnixStream) {
        let (near, far) = UnixStream::pair().unwrap();
        let pipe = Pipe {
            reader: Box::new(near.try_clone().unwrap()),
            writer: Box::new(near),
            close: None,
            describe: None,
        };
        (pipe, far)
    }

    /// An echo relay: every channel sends back what it gets.
    fn echo(far: UnixStream) {
        let input = far.try_clone().unwrap();
        std::thread::spawn(move || {
            let _ = serve(Box::new(input), Box::new(far), |channel| {
                std::thread::spawn(move || {
                    let mut buf = [0u8; 1000];
                    loop {
                        match (&channel).read(&mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                if (&channel).write_all(&buf[..n]).is_err() {
                                    break;
                                }
                            }
                        }
                    }
                });
            });
        });
    }

    // spec: platform/terminals#R91, platform/terminals#R94
    #[test]
    fn channels_are_separate_and_noise_before_the_preamble_is_skipped() {
        let (pipe, mut far) = pipe_pair();
        far.write_all(b"Welcome to the machine\nlast login: never\n")
            .unwrap();
        echo(far);
        let mux = Mux::client(pipe, Duration::from_secs(5)).unwrap();
        let a = mux.open().unwrap();
        let b = mux.open().unwrap();
        (&a).write_all(b"one").unwrap();
        (&b).write_all(b"two").unwrap();
        let mut buf = [0u8; 3];
        (&b).read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"two");
        (&a).read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"one");
        assert_eq!(mux.channels(), 2);
        drop(a);
        assert_eq!(mux.channels(), 1);
        // More than a window goes through, credited as it is read.
        let big = vec![7u8; 3 * WINDOW];
        let writer = b.clone();
        let sent = big.clone();
        let t = std::thread::spawn(move || (&writer).write_all(&sent).unwrap());
        let mut got = vec![0u8; big.len()];
        (&b).read_exact(&mut got).unwrap();
        t.join().unwrap();
        assert_eq!(got, big);
    }

    // spec: platform/terminals#R92, platform/terminals#R93
    #[test]
    fn a_reader_that_stops_holds_back_only_its_own_channel() {
        let (pipe, far) = pipe_pair();
        echo(far);
        let mux = Mux::client(pipe, Duration::from_secs(5)).unwrap();
        let slow = mux.open().unwrap();
        slow.set_write_timeout(Some(Duration::from_millis(300)));
        // Nobody reads `slow`: its echoes fill the window and its writes stop.
        let chunk = vec![1u8; CHUNK];
        let mut stopped = false;
        for _ in 0..(4 * WINDOW / CHUNK) {
            if (&slow).write_all(&chunk).is_err() {
                stopped = true;
                break;
            }
        }
        assert!(stopped, "the window held nothing back");
        let fast = mux.open().unwrap();
        fast.set_read_timeout(Some(Duration::from_secs(5)));
        (&fast).write_all(b"still here").unwrap();
        let mut buf = [0u8; 10];
        (&fast).read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"still here");
    }

    // spec: platform/terminals#R95
    #[test]
    fn the_end_of_the_stream_ends_every_channel_and_says_why() {
        let (near, far) = UnixStream::pair().unwrap();
        let closed = Arc::new(AtomicBool::new(false));
        // As killing ssh would: the far side sees the end.
        let end = near.try_clone().unwrap();
        let pipe = Pipe {
            reader: Box::new(near.try_clone().unwrap()),
            writer: Box::new(near),
            close: Some(Box::new({
                let closed = closed.clone();
                move || {
                    closed.store(true, Ordering::Release);
                    let _ = end.shutdown(std::net::Shutdown::Both);
                }
            })),
            describe: None,
        };
        let relay = far.try_clone().unwrap();
        let t = std::thread::spawn(move || {
            // Kept open, saying nothing.
            let kept = Mutex::new(Vec::new());
            let _ = serve(Box::new(relay), Box::new(far), move |channel| {
                lock(&kept).push(channel);
            });
        });
        let mux = Mux::client(pipe, Duration::from_secs(5)).unwrap();
        let a = mux.open().unwrap();
        a.set_read_timeout(Some(Duration::from_millis(50)));
        let mut buf = [0u8; 1];
        assert_eq!(
            (&a).read(&mut buf).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        a.set_read_timeout(None);
        mux.close();
        assert!(!mux.alive());
        assert!((&a).read(&mut buf).is_err());
        // Stopped on a thread of its own.
        let deadline = Instant::now() + Duration::from_secs(5);
        while !closed.load(Ordering::Acquire) {
            assert!(Instant::now() < deadline, "never stopped");
            std::thread::sleep(Duration::from_millis(5));
        }
        t.join().unwrap();
    }

    // spec: platform/terminals#R91, platform/terminals#R94
    // spec: platform/terminals#R135
    #[test]
    fn a_relay_that_never_answers_is_an_error_with_what_it_said() {
        let (near, far) = UnixStream::pair().unwrap();
        let pipe = Pipe {
            reader: Box::new(near.try_clone().unwrap()),
            writer: Box::new(near),
            close: None,
            describe: Some(Box::new(|| {
                "ssh: Could not resolve hostname nowhere".into()
            })),
        };
        drop(far);
        let error = Mux::client(pipe, Duration::from_secs(5))
            .err()
            .expect("no mux");
        assert!(error.to_string().contains("resolve hostname"), "{error}");
        // A relay that says nothing at all.
        let (pipe, far) = pipe_pair();
        let error = Mux::client(pipe, Duration::from_millis(100))
            .err()
            .expect("no mux");
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        drop(far);
    }

    // spec: platform/remote-files#R28, platform/remote-files#R29
    #[test]
    fn the_editor_speaks_mux_1_and_2_and_names_services_only_in_2() {
        // A relay of mux 1: daemon connections only.
        let (pipe, far) = pipe_pair();
        let input = far.try_clone().unwrap();
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let saw = seen.clone();
        std::thread::spawn(move || {
            let _ = serve_services(
                Box::new(input),
                Box::new(far),
                1,
                move |channel, service| {
                    lock(&saw).push(service);
                    drop(channel);
                },
            );
        });
        let mux = Mux::client(pipe, Duration::from_secs(5)).unwrap();
        assert_eq!(mux.version(), 1);
        let error = mux.open_service(SERVICE_FILES).err().expect("refused");
        assert!(error.to_string().contains("mux 1"), "{error}");
        assert!(mux.open().is_ok());
        // Mux 2: the service is the OPEN's payload.
        let (pipe, far) = pipe_pair();
        let input = far.try_clone().unwrap();
        let saw = seen.clone();
        std::thread::spawn(move || {
            let _ = serve_services(
                Box::new(input),
                Box::new(far),
                2,
                move |channel, service| {
                    lock(&saw).push(service);
                    drop(channel);
                },
            );
        });
        let mux = Mux::client(pipe, Duration::from_secs(5)).unwrap();
        assert_eq!(mux.version(), 2);
        let files = mux.open_service(SERVICE_FILES).unwrap();
        let mut buf = [0u8; 1];
        let _ = (&files).read(&mut buf);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !lock(&seen).iter().any(|s| s == SERVICE_FILES) {
            assert!(
                Instant::now() < deadline,
                "the service never reached the relay"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        // Another version altogether is said, not spoken.
        let (pipe, mut far) = pipe_pair();
        far.write_all(b"motd\nedom-ptyd mux 7\n").unwrap();
        let error = Mux::client(pipe, Duration::from_secs(5))
            .err()
            .expect("refused");
        assert!(error.to_string().contains("speaks mux 7"), "{error}");
        drop(far);
    }

    // spec: platform/terminals#R91, platform/terminals#R94
    // spec: platform/terminals#R137
    #[test]
    fn a_refused_channel_says_why() {
        let (pipe, far) = pipe_pair();
        let input = far.try_clone().unwrap();
        std::thread::spawn(move || {
            let _ = serve(Box::new(input), Box::new(far), |channel| {
                channel.refuse("no daemon here")
            });
        });
        let mux = Mux::client(pipe, Duration::from_secs(5)).unwrap();
        let a = mux.open().unwrap();
        let mut buf = [0u8; 1];
        let error = (&a).read(&mut buf).unwrap_err();
        assert!(error.to_string().contains("no daemon here"), "{error}");
    }
}
