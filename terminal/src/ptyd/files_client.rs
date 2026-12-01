//! The editor's end of a files channel (spec/platform/remote-files.md §4.4): requests sent
//! with ids, a thread that reads the answers and hands each to the request it answers,
//! and watch events to a callback. Every call blocks its caller until its answer comes, so
//! it is made off the editor's thread (R124); many may be in flight at once, at most
//! [`REQUESTS_MAX`] (a call waits for a slot beyond that).
//!
//! What the agent sends is checked as untrusted input: frames by [`super::files`]'s
//! reader, answers against what is in flight (an answer to no request, a second answer, an
//! answer of a kind its request does not have, or an event of no watch ends the channel
//! and fails everything on it, R120), and reads and listings against their limits
//! whatever the agent says (R121).

use std::collections::{HashMap, HashSet};
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use super::files::{
    content_hash, read_frame, write_frame, Answer, Entry, FailKind, Precondition, Request, Stat,
    WatchEvent, WriteMode, CHUNK_MAX, FILES_VERSION_MAX, FILES_VERSION_MIN, HELLO_TIMEOUT,
    PATH_MAX_BYTES, REQUESTS_MAX,
};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How long one answer (or the next frame of one) may take before the request is given up
/// as lost: a host that keeps the link but stops answering does not hold a thread forever.
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(120);

/// Why a request did not do what it asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilesError {
    /// The agent said no.
    Fail { kind: FailKind, message: String },
    /// The channel ended (the connection was lost, or the agent broke the protocol).
    Lost(String),
}

impl std::fmt::Display for FilesError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FilesError::Fail { message, .. } => f.write_str(message),
            FilesError::Lost(why) => f.write_str(why),
        }
    }
}

/// What the agent said in its `Welcome`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Welcome {
    pub version: u16,
    pub agent: String,
    pub os: String,
    pub arch: String,
    pub home: Vec<u8>,
    pub uid: u32,
    pub host_time_ns: i64,
}

/// What answers a request may be, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Expect {
    /// One answer.
    One,
    /// `Entries` until one without `more`, or a `Fail`.
    List,
    /// `Opened`, `Chunk`s, `End`; or a `Fail`.
    Read { opened: bool },
    /// `Ready`, then `Written` or `Fail`.
    Write { ready: bool },
    /// `Done` (then the watch is set) or `Fail`.
    Watch,
}

struct Pending {
    expect: Expect,
    /// For a listing: whether it asked for metadata (the entries' layout, R36).
    metadata: Option<bool>,
    to: Sender<Answer>,
}

/// What is told once when the channel ends.
type OnEnd = Box<dyn FnOnce(String) + Send>;

struct Shared {
    writer: Mutex<Box<dyn Write + Send>>,
    pending: Mutex<HashMap<u32, Pending>>,
    watches: Mutex<HashSet<u32>>,
    next: AtomicU32,
    dead: AtomicBool,
    why: Mutex<Option<String>>,
    /// Requests in flight, for [`REQUESTS_MAX`].
    slots: (Mutex<usize>, Condvar),
    on_event: Box<dyn Fn(u32, WatchEvent) + Send + Sync>,
    /// Called once when the channel ends, with why.
    on_end: Mutex<Option<OnEnd>>,
    /// The host's name for messages ("the agent on HOST ...").
    host: String,
    /// How long an answer (or its next frame) is waited for: [`ANSWER_TIMEOUT`], shorter in
    /// tests.
    answer_timeout: Mutex<Duration>,
    /// Requests given up (no answer in time, R137): their late frames are ignored.
    given_up: Mutex<HashSet<u32>>,
    /// Watches whose `Unwatch` was sent and not answered: their events cross it (R134).
    unwatching: Mutex<HashSet<u32>>,
}

/// The most requests given up whose late answers are remembered.
const GIVEN_UP_MAX: usize = 4096;

/// A files channel, shared by the connection's threads. Cloning gives another handle on
/// the same channel.
#[derive(Clone)]
pub struct FilesClient {
    shared: Arc<Shared>,
    welcome: Arc<Welcome>,
}

impl Shared {
    fn die(&self, why: String) {
        if self.dead.swap(true, Ordering::AcqRel) {
            return;
        }
        lock(&self.why).get_or_insert(why.clone());
        // Every request in flight fails: their senders go.
        lock(&self.pending).clear();
        lock(&self.watches).clear();
        let (count, cond) = &self.slots;
        *lock(count) = 0;
        cond.notify_all();
        if let Some(end) = lock(&self.on_end).take() {
            end(why);
        }
    }

    fn lost(&self) -> FilesError {
        FilesError::Lost(
            lock(&self.why)
                .clone()
                .unwrap_or_else(|| format!("the files channel to {} ended", self.host)),
        )
    }

    fn send(&self, request: &Request) -> Result<(), FilesError> {
        if self.dead.load(Ordering::Acquire) {
            return Err(self.lost());
        }
        let body = request.encode();
        let mut writer = lock(&self.writer);
        if let Err(error) = write_frame(&mut *writer, &body) {
            drop(writer);
            self.die(format!("{}: the connection was lost ({error})", self.host));
            return Err(self.lost());
        }
        Ok(())
    }

    /// Read answers until the channel ends, handing each to its request.
    fn pump(&self, mut reader: Box<dyn Read + Send>) {
        let why = loop {
            let body = match read_frame(&mut reader) {
                Ok(Some(body)) => body,
                Ok(None) => break format!("{}: the connection was lost", self.host),
                Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                    break format!("the agent on {} sent a broken frame", self.host)
                }
                Err(error) => break format!("{}: the connection was lost ({error})", self.host),
            };
            let decoded = Answer::decode(&body, |id| {
                lock(&self.pending).get(&id).and_then(|p| p.metadata)
            });
            let answer = match decoded {
                Ok(answer) => answer,
                Err(error) if error.to_string().contains("out of turn") => {
                    break format!("the agent on {} answered out of turn", self.host)
                }
                Err(_) => break format!("the agent on {} sent a broken frame", self.host),
            };
            if let Err(why) = self.route(answer) {
                break why;
            }
        };
        self.die(why);
    }

    /// Ignore what comes of request `id` from now on (R178). The ids given up are never
    /// forgotten while one may still be answered: with [`GIVEN_UP_MAX`] of them the
    /// channel is closed instead, to be opened again (R135). Whether it was not.
    fn forget_answers_of(&self, id: u32) -> bool {
        let remembered = Self::remember_given_up(&mut lock(&self.given_up), id);
        if !remembered {
            self.die_of_too_many_given_up();
        }
        remembered
    }

    /// Add `id` to `given_up` unless it holds [`GIVEN_UP_MAX`] already: whether it was.
    fn remember_given_up(given_up: &mut HashSet<u32>, id: u32) -> bool {
        if given_up.len() >= GIVEN_UP_MAX {
            return false;
        }
        given_up.insert(id);
        true
    }

    fn die_of_too_many_given_up(&self) {
        self.die(format!(
            "{} left {GIVEN_UP_MAX} requests unanswered; the files channel is opened again",
            self.host
        ));
    }

    fn route(&self, answer: Answer) -> Result<(), String> {
        let out_of_turn = || format!("the agent on {} answered out of turn", self.host);
        if let Answer::Event { watch, what } = answer {
            // An event that crosses the watch's start or its unwatch is in turn, and
            // nobody hears it (R134).
            let crossing = lock(&self.unwatching).contains(&watch)
                || lock(&self.given_up).contains(&watch)
                || lock(&self.pending)
                    .get(&watch)
                    .is_some_and(|p| p.expect == Expect::Watch);
            if crossing {
                return Ok(());
            }
            if !lock(&self.watches).contains(&watch) {
                return Err(out_of_turn());
            }
            (self.on_event)(watch, what);
            return Ok(());
        }
        let Some(id) = answer.id() else {
            return Err(out_of_turn());
        };
        // `pending` is held while `given_up` is looked at, as `give_up` holds it while it
        // moves a request from one to the other: a frame read meanwhile finds it in one of
        // them, never in neither (which would be out of turn).
        let mut pending = lock(&self.pending);
        // A late frame of a request given up: ignored, forgotten with its last (R137).
        {
            let mut given_up = lock(&self.given_up);
            if given_up.contains(&id) {
                let last = matches!(
                    answer,
                    Answer::Fail { .. }
                        | Answer::Done { .. }
                        | Answer::Stat { .. }
                        | Answer::Path { .. }
                        | Answer::Hashed { .. }
                        | Answer::End { .. }
                        | Answer::Written { .. }
                        | Answer::Value { .. }
                        | Answer::Entries { more: false, .. }
                );
                if last {
                    given_up.remove(&id);
                }
                return Ok(());
            }
        }
        let Some(request) = pending.get_mut(&id) else {
            return Err(out_of_turn());
        };
        let (fits, last) = match (&mut request.expect, &answer) {
            (_, Answer::Fail { .. }) => (true, true),
            (Expect::One, Answer::Done { .. })
            | (Expect::One, Answer::Stat { .. })
            | (Expect::One, Answer::Path { .. })
            | (Expect::One, Answer::Hashed { .. })
            | (Expect::One, Answer::Value { .. }) => (true, true),
            (Expect::List, Answer::Entries { more, .. }) => (true, !*more),
            (Expect::Read { opened }, Answer::Opened { .. }) if !*opened => {
                *opened = true;
                (true, false)
            }
            (Expect::Read { opened: true }, Answer::Chunk { .. }) => (true, false),
            (Expect::Read { opened: true }, Answer::End { .. }) => (true, true),
            (Expect::Write { ready }, Answer::Ready { .. }) if !*ready => {
                *ready = true;
                (true, false)
            }
            (Expect::Write { ready: true }, Answer::Written { .. }) => (true, true),
            (Expect::Watch, Answer::Done { .. }) => {
                lock(&self.watches).insert(id);
                (true, true)
            }
            _ => (false, true),
        };
        if !fits {
            return Err(out_of_turn());
        }
        let to = request.to.clone();
        if last {
            pending.remove(&id);
            let (count, cond) = &self.slots;
            let mut count = lock(count);
            *count = count.saturating_sub(1);
            cond.notify_one();
        }
        drop(pending);
        // A caller that gave up has dropped its receiver: nothing to do.
        let _ = to.send(answer);
        Ok(())
    }
}

/// An answer, or why none came.
fn next(answers: &Receiver<Answer>, shared: &Shared) -> Result<Answer, FilesError> {
    let timeout = *lock(&shared.answer_timeout);
    match answers.recv_timeout(timeout) {
        Ok(Answer::Fail { kind, message, .. }) => Err(FilesError::Fail { kind, message }),
        Ok(answer) => Ok(answer),
        Err(RecvTimeoutError::Disconnected) => Err(shared.lost()),
        Err(RecvTimeoutError::Timeout) => Err(FilesError::Lost(format!(
            "{}: no answer in {} s",
            shared.host,
            timeout.as_secs()
        ))),
    }
}

fn path_ok(path: &[u8]) -> Result<(), FilesError> {
    if super::files::valid_path(path) {
        Ok(())
    } else {
        Err(FilesError::Fail {
            kind: FailKind::Other,
            message: "not an absolute path".to_owned(),
        })
    }
}

/// A path the agent answered: absolute and within [`PATH_MAX_BYTES`], or the request
/// fails (R119).
fn answered_path(path: Vec<u8>, host: &str) -> Result<Vec<u8>, FilesError> {
    if path.first() == Some(&b'/') && path.len() <= PATH_MAX_BYTES && !path.contains(&0) {
        Ok(path)
    } else {
        Err(FilesError::Lost(format!(
            "the agent on {host} answered a path that is not absolute"
        )))
    }
}

/// What a write's failure came to: whether `WriteCommit` had been sent (R66, R67).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteFailure {
    pub error: FilesError,
    pub committed: bool,
}

impl FilesClient {
    /// Say hello on `stream` (a files channel's two directions) and wait at most
    /// [`HELLO_TIMEOUT`] for the agent's answer. `on_event` hears every watch's events
    /// (on the reading thread: it must not block); `on_end` once when the channel ends.
    /// `host` names the host in messages.
    pub fn start(
        reader: Box<dyn Read + Send>,
        writer: Box<dyn Write + Send>,
        host: &str,
        on_event: Box<dyn Fn(u32, WatchEvent) + Send + Sync>,
        on_end: Box<dyn FnOnce(String) + Send>,
    ) -> Result<FilesClient, FilesError> {
        let mut writer = writer;
        let mut reader = reader;
        let hello = Request::Hello {
            low: FILES_VERSION_MIN,
            high: FILES_VERSION_MAX,
        };
        write_frame(&mut writer, &hello.encode())
            .map_err(|e| FilesError::Lost(format!("{host}: the connection was lost ({e})")))?;
        // The answer to the hello is read on a thread, so that its wait is bounded.
        let (got, answer) = channel();
        let read = std::thread::Builder::new()
            .name("edom-files-hello".into())
            .stack_size(128 * 1024)
            .spawn(move || {
                let body = read_frame(&mut reader);
                let _ = got.send((body, reader));
            })
            .map_err(|e| FilesError::Lost(format!("no thread: {e}")))?;
        drop(read);
        let (body, reader) = match answer.recv_timeout(HELLO_TIMEOUT) {
            Ok(got) => got,
            Err(_) => {
                return Err(FilesError::Lost(format!(
                    "{host}'s agent did not answer in {} s",
                    HELLO_TIMEOUT.as_secs()
                )))
            }
        };
        let body = match body {
            Ok(Some(body)) => body,
            Ok(None) => {
                return Err(FilesError::Lost(format!(
                    "{host}'s edom-ptyd closed the files channel"
                )))
            }
            Err(error) => return Err(FilesError::Lost(format!("{host}: {error}"))),
        };
        let welcome = match Answer::decode(&body, |_| None) {
            Ok(Answer::Welcome {
                version,
                agent,
                os,
                arch,
                home,
                uid,
                host_time_ns,
            }) if (FILES_VERSION_MIN..=FILES_VERSION_MAX).contains(&version) => Welcome {
                version,
                agent,
                os,
                arch,
                home,
                uid,
                host_time_ns,
            },
            Ok(Answer::Refused { message }) => {
                return Err(FilesError::Fail {
                    kind: FailKind::Other,
                    message,
                })
            }
            _ => {
                return Err(FilesError::Lost(format!(
                    "the agent on {host} sent a broken frame"
                )))
            }
        };
        let shared = Arc::new(Shared {
            writer: Mutex::new(writer),
            pending: Mutex::new(HashMap::new()),
            watches: Mutex::new(HashSet::new()),
            next: AtomicU32::new(1),
            dead: AtomicBool::new(false),
            why: Mutex::new(None),
            slots: (Mutex::new(0), Condvar::new()),
            on_event,
            on_end: Mutex::new(Some(on_end)),
            host: host.to_owned(),
            answer_timeout: Mutex::new(ANSWER_TIMEOUT),
            given_up: Mutex::new(HashSet::new()),
            unwatching: Mutex::new(HashSet::new()),
        });
        {
            let shared = shared.clone();
            std::thread::Builder::new()
                .name("edom-files-read".into())
                .stack_size(256 * 1024)
                .spawn(move || shared.pump(reader))
                .map_err(|e| FilesError::Lost(format!("no thread: {e}")))?;
        }
        Ok(FilesClient {
            shared,
            welcome: Arc::new(welcome),
        })
    }

    pub fn welcome(&self) -> &Welcome {
        &self.welcome
    }

    /// Whether the channel still runs.
    pub fn alive(&self) -> bool {
        !self.shared.dead.load(Ordering::Acquire)
    }

    /// Wait `timeout` for each answer instead of [`ANSWER_TIMEOUT`] (tests).
    #[doc(hidden)]
    pub fn set_answer_timeout(&self, timeout: Duration) {
        *lock(&self.shared.answer_timeout) = timeout;
    }

    /// End the channel: every request in flight fails with `why`.
    pub fn close(&self, why: &str) {
        self.shared.die(why.to_owned());
    }

    /// Requests in flight now.
    pub fn in_flight(&self) -> usize {
        lock(&self.shared.pending).len()
    }

    /// Send a request of a new id, made by `make`, waiting for a slot first.
    fn request(
        &self,
        expect: Expect,
        metadata: Option<bool>,
        make: impl FnOnce(u32) -> Request,
    ) -> Result<(u32, Receiver<Answer>), FilesError> {
        let shared = &self.shared;
        {
            let (count, cond) = &shared.slots;
            let mut count = lock(count);
            // A slot is waited for no longer than an answer is (R137).
            let timeout = *lock(&shared.answer_timeout);
            let since = std::time::Instant::now();
            while *count >= REQUESTS_MAX {
                if shared.dead.load(Ordering::Acquire) {
                    return Err(shared.lost());
                }
                if since.elapsed() >= timeout {
                    return Err(FilesError::Lost(format!(
                        "{}: no answer in {} s",
                        shared.host,
                        timeout.as_secs()
                    )));
                }
                count = cond
                    .wait_timeout(count, Duration::from_millis(200))
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
            *count += 1;
        }
        let id = shared.next.fetch_add(1, Ordering::Relaxed);
        let (to, answers) = channel();
        lock(&shared.pending).insert(
            id,
            Pending {
                expect,
                metadata,
                to,
            },
        );
        if let Err(error) = shared.send(&make(id)) {
            if lock(&shared.pending).remove(&id).is_some() {
                let (count, cond) = &shared.slots;
                let mut count = lock(count);
                *count = count.saturating_sub(1);
                cond.notify_one();
            }
            return Err(error);
        }
        Ok((id, answers))
    }

    /// Ask the agent to stop request `target` (R47), not waiting for either answer: the
    /// target's comes to a caller that has gone, the cancel's to nobody.
    pub fn cancel(&self, target: u32) {
        // It takes no slot (a host that answers nothing must not fill them with cancels):
        // its answer is ignored as a given-up request's is.
        let id = self.shared.next.fetch_add(1, Ordering::Relaxed);
        if !self.shared.forget_answers_of(id) {
            return;
        }
        let _ = self.shared.send(&Request::Cancel { id, target });
    }

    /// The next answer of request `id`, or why none came. One that has not come in the
    /// answer timeout is given up: removed from those in flight, its slot freed, the
    /// request cancelled, and its late frames ignored (R137).
    fn next(&self, answers: &Receiver<Answer>, id: u32) -> Result<Answer, FilesError> {
        let got = next(answers, &self.shared);
        if matches!(&got, Err(FilesError::Lost(why)) if why.contains("no answer in")) {
            self.give_up(id);
        }
        got
    }

    fn give_up(&self, id: u32) {
        let shared = &self.shared;
        // Out of `pending` and into `given_up` under `pending`'s lock, as `route` looks at
        // both: a late frame read between the two steps was taken as out of turn, which
        // ended the channel (a read past its limit, under load).
        let (was_pending, remembered) = {
            let mut pending = lock(&shared.pending);
            let was_pending = pending.remove(&id).is_some();
            let remembered = Shared::remember_given_up(&mut lock(&shared.given_up), id);
            (was_pending, remembered)
        };
        if was_pending {
            let (count, cond) = &shared.slots;
            let mut count = lock(count);
            *count = count.saturating_sub(1);
            cond.notify_one();
        }
        if remembered {
            self.cancel(id);
        } else {
            shared.die_of_too_many_given_up();
        }
    }

    fn one(&self, make: impl FnOnce(u32) -> Request) -> Result<Answer, FilesError> {
        let (id, answers) = self.request(Expect::One, None, make)?;
        self.next(&answers, id)
    }

    fn done(&self, make: impl FnOnce(u32) -> Request) -> Result<(), FilesError> {
        match self.one(make)? {
            Answer::Done { .. } => Ok(()),
            _ => Err(self.out_of_turn()),
        }
    }

    fn broken_frame(&self) -> FilesError {
        let why = format!("the agent on {} sent a broken frame", self.shared.host);
        self.shared.die(why.clone());
        FilesError::Lost(why)
    }

    fn out_of_turn(&self) -> FilesError {
        let why = format!("the agent on {} answered out of turn", self.shared.host);
        self.shared.die(why.clone());
        FilesError::Lost(why)
    }

    pub fn stat(&self, path: &[u8], follow: bool) -> Result<Stat, FilesError> {
        path_ok(path)?;
        match self.one(|id| Request::Stat {
            id,
            path: path.to_vec(),
            follow,
        })? {
            Answer::Stat { stat, .. } => Ok(stat),
            _ => Err(self.out_of_turn()),
        }
    }

    /// The path with links resolved, and whether it was found.
    pub fn realpath(&self, path: &[u8]) -> Result<(bool, Vec<u8>), FilesError> {
        path_ok(path)?;
        match self.one(|id| Request::Realpath {
            id,
            path: path.to_vec(),
        })? {
            Answer::Path { found, path, .. } => {
                Ok((found, answered_path(path, &self.shared.host)?))
            }
            _ => Err(self.out_of_turn()),
        }
    }

    /// At most `max` entries of directory `path`, and whether it held more (R42, R121).
    pub fn list(
        &self,
        path: &[u8],
        max: u32,
        metadata: bool,
    ) -> Result<(Vec<Entry>, bool), FilesError> {
        path_ok(path)?;
        let (id, answers) = self.request(Expect::List, Some(metadata), |id| Request::List {
            id,
            path: path.to_vec(),
            max,
            metadata,
        })?;
        let mut entries = Vec::new();
        loop {
            match self.next(&answers, id) {
                Ok(Answer::Entries {
                    more,
                    entries: some,
                    ..
                }) => {
                    // A frame of nothing that says more would never end it (R138).
                    if some.is_empty() && more {
                        return Err(self.broken_frame());
                    }
                    for entry in some {
                        if entries.len() >= max as usize {
                            break;
                        }
                        entries.push(entry);
                    }
                    if !more {
                        return Ok((entries, false));
                    }
                    // Its limit came: given up, not read on to the host's last frame.
                    if entries.len() >= max as usize {
                        self.give_up(id);
                        return Ok((entries, true));
                    }
                }
                Err(FilesError::Fail {
                    kind: FailKind::TooLarge,
                    ..
                }) if !entries.is_empty() => return Ok((entries, true)),
                Err(error) => return Err(error),
                Ok(_) => return Err(self.out_of_turn()),
            }
        }
    }

    /// The bytes of file `path`, at most `max` whatever the agent says (R121), with its
    /// metadata as opened and the content hash of what came, checked against the agent's
    /// `End` (R55).
    pub fn read(&self, path: &[u8], max: u64) -> Result<(Stat, Vec<u8>, u64), FilesError> {
        path_ok(path)?;
        let (id, answers) =
            self.request(Expect::Read { opened: false }, None, |id| Request::Read {
                id,
                path: path.to_vec(),
                max,
            })?;
        let stat = match self.next(&answers, id)? {
            Answer::Opened { stat, .. } => stat,
            _ => return Err(self.out_of_turn()),
        };
        let mut bytes = Vec::new();
        loop {
            match self.next(&answers, id)? {
                Answer::Chunk { bytes: chunk, .. } => {
                    if chunk.len() > CHUNK_MAX {
                        return Err(self.out_of_turn());
                    }
                    // A chunk of nothing would never end the read (R138).
                    if chunk.is_empty() {
                        return Err(self.broken_frame());
                    }
                    if bytes.len() as u64 + chunk.len() as u64 > max {
                        // Not read further: given up, its slot freed, what comes of it
                        // ignored (R178).
                        self.give_up(id);
                        return Err(FilesError::Fail {
                            kind: FailKind::TooLarge,
                            message: format!("longer than {max} bytes"),
                        });
                    }
                    bytes.extend_from_slice(&chunk);
                }
                Answer::End { len, hash, .. } => {
                    let got = content_hash(&bytes);
                    if len != bytes.len() as u64 || hash != got {
                        return Err(FilesError::Fail {
                            kind: FailKind::Changed,
                            message: format!(
                                "the file on {} changed while it was read",
                                self.shared.host
                            ),
                        });
                    }
                    return Ok((stat, bytes, got));
                }
                _ => return Err(self.out_of_turn()),
            }
        }
    }

    /// Write `bytes` to `path` atomically on the host (R40, R63): `WriteBegin`, the bytes in
    /// chunks, `WriteCommit` with their length and hash. `committing` is called just before
    /// the commit is sent. A failure says whether the commit had been sent.
    pub fn write(
        &self,
        path: &[u8],
        mode: WriteMode,
        precondition: Precondition,
        bytes: &[u8],
        committing: impl FnOnce(),
    ) -> Result<Stat, WriteFailure> {
        let before = |error| WriteFailure {
            error,
            committed: false,
        };
        path_ok(path).map_err(before)?;
        let (id, answers) = self
            .request(Expect::Write { ready: false }, None, |id| {
                Request::WriteBegin {
                    id,
                    path: path.to_vec(),
                    mode,
                    precondition,
                }
            })
            .map_err(before)?;
        match self.next(&answers, id).map_err(before)? {
            Answer::Ready { .. } => {}
            _ => return Err(before(self.out_of_turn())),
        }
        for chunk in bytes.chunks(CHUNK_MAX) {
            self.shared
                .send(&Request::WriteChunk {
                    id,
                    bytes: chunk.to_vec(),
                })
                .map_err(before)?;
        }
        committing();
        self.shared
            .send(&Request::WriteCommit {
                id,
                len: bytes.len() as u64,
                hash: content_hash(bytes),
            })
            .map_err(|error| WriteFailure {
                error,
                committed: true,
            })?;
        match self.next(&answers, id) {
            Ok(Answer::Written { stat, .. }) => Ok(stat),
            Ok(_) => Err(WriteFailure {
                error: self.out_of_turn(),
                committed: true,
            }),
            // The agent said why: the file is as it was (R40).
            Err(error @ FilesError::Fail { .. }) => Err(WriteFailure {
                error,
                committed: false,
            }),
            Err(error) => Err(WriteFailure {
                error,
                committed: true,
            }),
        }
    }

    pub fn mkdir(&self, path: &[u8], parents: bool, mode: u32) -> Result<(), FilesError> {
        path_ok(path)?;
        self.done(|id| Request::Mkdir {
            id,
            path: path.to_vec(),
            parents,
            mode,
        })
    }

    pub fn remove(&self, path: &[u8], recursive: bool) -> Result<(), FilesError> {
        path_ok(path)?;
        self.done(|id| Request::Remove {
            id,
            path: path.to_vec(),
            recursive,
        })
    }

    pub fn rename(&self, from: &[u8], to: &[u8], replace: bool) -> Result<(), FilesError> {
        path_ok(from)?;
        path_ok(to)?;
        self.done(|id| Request::Rename {
            id,
            from: from.to_vec(),
            to: to.to_vec(),
            replace,
        })
    }

    pub fn copy(
        &self,
        from: &[u8],
        to: &[u8],
        replace: bool,
        recursive: bool,
    ) -> Result<(), FilesError> {
        path_ok(from)?;
        path_ok(to)?;
        self.done(|id| Request::Copy {
            id,
            from: from.to_vec(),
            to: to.to_vec(),
            replace,
            recursive,
        })
    }

    pub fn chmod(&self, path: &[u8], mode: u32) -> Result<(), FilesError> {
        path_ok(path)?;
        self.done(|id| Request::Chmod {
            id,
            path: path.to_vec(),
            mode,
        })
    }

    /// Watch `path`; its events go to the client's `on_event` with the id returned.
    pub fn watch(&self, path: &[u8]) -> Result<u32, FilesError> {
        path_ok(path)?;
        let (id, answers) = self.request(Expect::Watch, None, |id| Request::Watch {
            id,
            path: path.to_vec(),
        })?;
        match self.next(&answers, id)? {
            Answer::Done { .. } => Ok(id),
            _ => Err(self.out_of_turn()),
        }
    }

    /// Stop watch `watch`. It is forgotten when the agent answers, not before: an event
    /// sent meanwhile crosses the unwatch and is ignored (R134).
    pub fn unwatch(&self, watch: u32) -> Result<(), FilesError> {
        lock(&self.shared.unwatching).insert(watch);
        let done = self.done(|id| Request::Unwatch { id, watch });
        lock(&self.shared.watches).remove(&watch);
        lock(&self.shared.unwatching).remove(&watch);
        done
    }

    /// The nearest directory at or above `path` holding one of `markers`, if any. An answer
    /// that is not at or above `path` is taken as none (R119).
    pub fn project_root(
        &self,
        path: &[u8],
        markers: &[&str],
    ) -> Result<Option<Vec<u8>>, FilesError> {
        path_ok(path)?;
        let answer = self.one(|id| Request::ProjectRoot {
            id,
            path: path.to_vec(),
            markers: markers.iter().map(|m| m.as_bytes().to_vec()).collect(),
        })?;
        let Answer::Path {
            found, path: root, ..
        } = answer
        else {
            return Err(self.out_of_turn());
        };
        if !found {
            return Ok(None);
        }
        let root = answered_path(root, &self.shared.host)?;
        let above = root == b"/"
            || path == root.as_slice()
            || (path.starts_with(&root) && path.get(root.len()) == Some(&b'/'));
        Ok(above.then_some(root))
    }

    /// Where `program` is on the host with `search` as its `PATH`, if anywhere (R45).
    pub fn which(&self, program: &str, search: &str) -> Result<Option<Vec<u8>>, FilesError> {
        match self.one(|id| Request::Which {
            id,
            program: program.as_bytes().to_vec(),
            path: search.as_bytes().to_vec(),
        })? {
            Answer::Path {
                found: true, path, ..
            } => Ok(Some(answered_path(path, &self.shared.host)?)),
            Answer::Path { found: false, .. } => Ok(None),
            _ => Err(self.out_of_turn()),
        }
    }

    /// The length and content hash of file `path` (at most `max` bytes read), and its
    /// metadata: how an unconfirmed save is settled (R68).
    pub fn hash(&self, path: &[u8], max: u64) -> Result<(u64, u64, Stat), FilesError> {
        path_ok(path)?;
        match self.one(|id| Request::Hash {
            id,
            path: path.to_vec(),
            max,
        })? {
            Answer::Hashed {
                len, hash, stat, ..
            } => Ok((len, hash, stat)),
            _ => Err(self.out_of_turn()),
        }
    }

    /// The value of `name` in the agent's own environment, `None` when it is not set
    /// (R173): what `PATH` and `SHELL` of programs on the host start from (R93). An agent
    /// of files version 1 has no such request: that is a `Fail` here, and nothing is sent.
    pub fn getenv(&self, name: &str) -> Result<Option<Vec<u8>>, FilesError> {
        if self.welcome.version < 2 {
            return Err(FilesError::Fail {
                kind: FailKind::Other,
                message: format!("{}'s agent speaks files 1: it cannot say", self.shared.host),
            });
        }
        match self.one(|id| Request::Getenv {
            id,
            name: name.as_bytes().to_vec(),
        })? {
            Answer::Value {
                set: true, value, ..
            } => Ok(Some(value)),
            Answer::Value { set: false, .. } => Ok(None),
            _ => Err(self.out_of_turn()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ptyd::agent::{serve, AgentOptions};
    use std::os::unix::net::UnixStream;

    type Heard = Arc<Mutex<Vec<(u32, WatchEvent)>>>;

    fn host(name: &str) -> (std::path::PathBuf, FilesClient, Heard) {
        let root = std::env::temp_dir().join(format!("edom-fc-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("home/me")).unwrap();
        let (near, far) = UnixStream::pair().unwrap();
        let options = AgentOptions {
            root: Some(std::fs::canonicalize(&root).unwrap()),
            home: Some("/home/me".into()),
            poll: Duration::from_millis(100),
            env: Some(vec![("PATH".to_owned(), "/usr/bin:/bin".to_owned())]),
        };
        let input = far.try_clone().unwrap();
        std::thread::spawn(move || serve(Box::new(input), Box::new(far), options));
        let events = Arc::new(Mutex::new(Vec::new()));
        let heard = events.clone();
        let client = FilesClient::start(
            Box::new(near.try_clone().unwrap()),
            Box::new(near),
            "devbox",
            Box::new(move |watch, what| lock(&heard).push((watch, what))),
            Box::new(|_| {}),
        )
        .unwrap();
        (root, client, events)
    }

    // spec: platform/remote-files#R38, platform/remote-files#R39, platform/remote-files#R40
    #[test]
    fn many_requests_at_once_each_get_their_own_answer() {
        let (root, client, _) = host("many");
        for n in 0..20 {
            std::fs::write(root.join(format!("home/me/f{n}")), format!("file {n}")).unwrap();
        }
        let threads: Vec<_> = (0..20)
            .map(|n| {
                let client = client.clone();
                std::thread::spawn(move || {
                    let path = format!("/home/me/f{n}");
                    let (_, bytes, _) = client.read(path.as_bytes(), 100).unwrap();
                    assert_eq!(bytes, format!("file {n}").as_bytes());
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        let stat = client.stat(b"/home/me/f0", true).unwrap();
        let written = client
            .write(
                b"/home/me/f0",
                WriteMode::Target,
                Precondition::Stamp {
                    mtime_ns: stat.mtime_ns,
                    len: stat.len,
                    hash: None,
                },
                b"new",
                || {},
            )
            .unwrap();
        assert_eq!(written.len, 3);
        assert_eq!(std::fs::read(root.join("home/me/f0")).unwrap(), b"new");
        let (len, hash, _) = client.hash(b"/home/me/f0", 100).unwrap();
        assert_eq!((len, hash), (3, content_hash(b"new")));
        assert_eq!(client.in_flight(), 0);
        let _ = std::fs::remove_dir_all(root);
    }

    // spec: platform/remote-files#R120
    #[test]
    fn an_answer_out_of_turn_ends_the_channel() {
        let (near, far) = UnixStream::pair().unwrap();
        let mut agent_side = far.try_clone().unwrap();
        let mut agent_in = far;
        std::thread::spawn(move || {
            let _ = read_frame(&mut agent_in);
            let welcome = Answer::Welcome {
                version: 1,
                agent: "x".into(),
                os: "linux".into(),
                arch: "x".into(),
                home: b"/home/me".to_vec(),
                uid: 1,
                host_time_ns: 0,
            };
            write_frame(&mut agent_side, &welcome.encode()).unwrap();
            // An answer to a request nobody made.
            let _ = read_frame(&mut agent_in);
            write_frame(&mut agent_side, &Answer::Done { id: 999 }.encode()).unwrap();
            std::thread::sleep(Duration::from_secs(2));
        });
        let ended = Arc::new(Mutex::new(None));
        let end = ended.clone();
        let client = FilesClient::start(
            Box::new(near.try_clone().unwrap()),
            Box::new(near),
            "evil",
            Box::new(|_, _| {}),
            Box::new(move |why| *lock(&end) = Some(why)),
        )
        .unwrap();
        let error = client.stat(b"/x", true).unwrap_err();
        assert!(
            error.to_string().contains("answered out of turn"),
            "{error}"
        );
        assert!(!client.alive());
        assert!(lock(&ended).as_deref().unwrap().contains("evil"));
    }

    /// An agent that says hello and then reads every request and answers none but what
    /// `answer` gives, on frames of its own.
    fn agent_that(answer: impl Fn(u32, &[u8]) -> Vec<Answer> + Send + 'static) -> FilesClient {
        let (near, far) = UnixStream::pair().unwrap();
        let mut agent_side = far.try_clone().unwrap();
        let mut agent_in = far;
        std::thread::spawn(move || {
            let _ = read_frame(&mut agent_in);
            let welcome = Answer::Welcome {
                version: 1,
                agent: "x".into(),
                os: "linux".into(),
                arch: "x".into(),
                home: b"/home/me".to_vec(),
                uid: 1,
                host_time_ns: 0,
            };
            write_frame(&mut agent_side, &welcome.encode()).unwrap();
            while let Ok(Some(body)) = read_frame(&mut agent_in) {
                let id = u32::from_le_bytes([body[1], body[2], body[3], body[4]]);
                for one in answer(id, &body) {
                    if write_frame(&mut agent_side, &one.encode()).is_err() {
                        return;
                    }
                }
            }
        });
        FilesClient::start(
            Box::new(near.try_clone().unwrap()),
            Box::new(near),
            "stuck",
            Box::new(|_, _| {}),
            Box::new(|_| {}),
        )
        .unwrap()
    }

    /// A host that stops answering (a hung mount there): each request is given up after
    /// the answer timeout and frees its slot, so the 65th request is not stuck behind 64
    /// that never come back; a late answer of one given up is ignored, not out of turn.
    // spec: platform/remote-files#R137, platform/remote-files#R38
    #[test]
    fn requests_given_up_free_their_slots() {
        // Only what names `/ok` is answered (not found); the rest never.
        let client = agent_that(|id, body| {
            if body.windows(3).any(|w| w == b"/ok") {
                vec![Answer::Fail {
                    id,
                    kind: FailKind::NotFound,
                    message: "no such file".into(),
                }]
            } else {
                Vec::new()
            }
        });
        client.set_answer_timeout(Duration::from_millis(100));
        let stuck: Vec<_> = (0..REQUESTS_MAX)
            .map(|_| {
                let client = client.clone();
                std::thread::spawn(move || client.stat(b"/nfs/x", true))
            })
            .collect();
        for one in stuck {
            let error = one.join().unwrap().unwrap_err();
            assert!(error.to_string().contains("no answer"), "{error}");
        }
        let (done, got) = std::sync::mpsc::channel();
        let more = client.clone();
        std::thread::spawn(move || {
            let _ = done.send(more.stat(b"/ok", true));
        });
        let answer = got
            .recv_timeout(Duration::from_secs(3))
            .expect("the 65th request waited for ever");
        assert!(
            matches!(
                answer,
                Err(FilesError::Fail {
                    kind: FailKind::NotFound,
                    ..
                })
            ),
            "it got a slot and its answer: {answer:?}"
        );
        assert!(client.alive(), "the channel lives");
    }

    /// Empty frames that would never end an answer (a listing's `Entries` with nothing and
    /// `more`, a read's `Chunk` of 0 bytes) are broken frames (R138).
    /// A read whose chunks pass its limit is given up as one with no answer is: its slot is
    /// freed at once, and what the host goes on sending is ignored (R178, D55).
    // spec: platform/remote-files#R178
    #[test]
    fn a_read_past_its_limit_is_given_up() {
        let stat = Stat {
            kind: crate::ptyd::files::Kind::File,
            len: 100,
            mode: 0o644,
            links: 1,
            uid: 1,
            gid: 1,
            mtime_ns: 0,
            host_time_ns: 0,
            link_target: Vec::new(),
        };
        // A read is answered with more chunks than asked for, and never ended.
        let client = agent_that(move |id, body| {
            if body.first() != Some(&5) {
                return Vec::new();
            }
            let mut answers = vec![Answer::Opened {
                id,
                stat: stat.clone(),
            }];
            for _ in 0..8 {
                answers.push(Answer::Chunk {
                    id,
                    bytes: vec![b'x'; 10],
                });
            }
            answers
        });
        let error = client.read(b"/big", 15).unwrap_err();
        assert!(error.to_string().contains("longer than"), "{error}");
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(client.in_flight(), 0, "the read keeps its slot");
        assert!(client.alive(), "a late chunk was taken as out of turn");
    }

    /// Ids given up are never forgotten while they may still be answered: when there are
    /// too many, the channel is closed instead, to be opened again (R178, R135).
    // spec: platform/remote-files#R178
    #[test]
    fn given_up_ids_are_not_forgotten() {
        let client = agent_that(|_, _| Vec::new());
        for target in 0..=(GIVEN_UP_MAX as u32) {
            client.cancel(target);
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while client.alive() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!client.alive(), "the ids given up were forgotten");
    }

    // spec: platform/remote-files#R138
    #[test]
    fn empty_frames_without_end_are_broken() {
        let stat = Stat {
            kind: crate::ptyd::files::Kind::File,
            len: 1,
            mode: 0o644,
            links: 1,
            uid: 1,
            gid: 1,
            mtime_ns: 0,
            host_time_ns: 0,
            link_target: Vec::new(),
        };
        let client = agent_that(move |id, body| {
            if body.windows(4).any(|w| w == b"/dir") {
                (0..3)
                    .map(|_| Answer::Entries {
                        id,
                        more: true,
                        entries: Vec::new(),
                    })
                    .collect()
            } else {
                let mut out = vec![Answer::Opened {
                    id,
                    stat: stat.clone(),
                }];
                out.extend((0..3).map(|_| Answer::Chunk {
                    id,
                    bytes: Vec::new(),
                }));
                out
            }
        });
        client.set_answer_timeout(Duration::from_secs(5));
        let started = std::time::Instant::now();
        let error = client.list(b"/dir", 10, false).unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(2), "{error}");
        assert!(!client.alive(), "{error}");
        let client = agent_that(move |id, _| {
            let mut out = vec![Answer::Opened {
                id,
                stat: Stat {
                    kind: crate::ptyd::files::Kind::File,
                    len: 1,
                    mode: 0o644,
                    links: 1,
                    uid: 1,
                    gid: 1,
                    mtime_ns: 0,
                    host_time_ns: 0,
                    link_target: Vec::new(),
                },
            }];
            out.extend((0..3).map(|_| Answer::Chunk {
                id,
                bytes: Vec::new(),
            }));
            out
        });
        client.set_answer_timeout(Duration::from_secs(5));
        let started = std::time::Instant::now();
        let error = client.read(b"/file", 10).unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(2), "{error}");
        assert!(!client.alive(), "{error}");
    }

    /// An event that crosses an unwatch (sent, not yet answered) or a watch's start is in
    /// turn: ignored, the channel left alive.
    // spec: platform/remote-files#R134
    #[test]
    fn an_event_crossing_an_unwatch_is_ignored() {
        // The agent answers every request Done, an event for the watch first.
        let client = agent_that(|id, _| {
            let event = Answer::Event {
                watch: 1,
                what: WatchEvent::Changed,
            };
            vec![event, Answer::Done { id }]
        });
        let watch = client.watch(b"/home/me/log").unwrap();
        assert_eq!(watch, 1);
        assert!(
            client.alive(),
            "an event before the watch's Done ended the channel"
        );
        client.unwatch(watch).unwrap();
        assert!(
            client.alive(),
            "an event crossing the unwatch ended the channel"
        );
        std::thread::sleep(Duration::from_millis(50));
        assert!(client.alive());
    }

    // spec: platform/remote-files#R43, platform/remote-files#R119
    #[test]
    fn watch_events_reach_their_watch_and_roots_must_be_above() {
        let (root, client, events) = host("events");
        std::fs::create_dir_all(root.join("home/me/r/.git")).unwrap();
        std::fs::write(root.join("home/me/r/a"), b"1").unwrap();
        let watch = client.watch(b"/home/me/r/a").unwrap();
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(root.join("home/me/r/a"), b"22").unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while lock(&events).is_empty() {
            assert!(std::time::Instant::now() < deadline, "no event");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(lock(&events)[0], (watch, WatchEvent::Changed));
        assert_eq!(
            client.project_root(b"/home/me/r/a", &[".git"]).unwrap(),
            Some(b"/home/me/r".to_vec())
        );
        client.unwatch(watch).unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    // spec: platform/remote-files#R173
    #[test]
    fn the_agents_own_environment_is_read_by_name() {
        let (root, client, _) = host("getenv");
        assert_eq!(client.welcome().version, 2);
        assert_eq!(
            client.getenv("PATH").unwrap(),
            Some(b"/usr/bin:/bin".to_vec())
        );
        assert_eq!(client.getenv("EDOM_SURELY_NOT_SET").unwrap(), None);
        let _ = std::fs::remove_dir_all(root);
    }
}
