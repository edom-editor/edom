//! Remote control: tools outside edom (Claude Code, scripts, `edom-ctl`) drive the running
//! edom through a local socket (decision 0070; `docs/reference/remote-control.md` is the contract).
//!
//! - **Off by default.** Nothing listens until the package `remote-control`'s setting `on`
//!   is set (`(remote-control-mode 1)`) and the front end has said where to listen
//!   ([`Editor::set_remote_control_dir`]): the app gives `$TMPDIR/edom-ctl`, a directory of
//!   this user's that nobody else may enter. Tests and benches give none, or their own.
//! - **A token per start.** Each time the server starts it draws 32 bytes from the
//!   system's generator and writes them, in hex, to `ctl.token` (0600) beside the socket
//!   `ctl.sock`. Every request carries the token; it is compared in constant time, and a
//!   request without the right one is refused, logged and its connection closed.
//! - **The client is a principal** ([`REMOTE_CONTROL`]) under the grants (docs/architecture.md's
//!   invariant "One capability system"). It may run without asking a command of class
//!   `pure`, a Lisp command of class `local` or `reversible`, and a native one of those
//!   classes that only edits the buffer (SEC-0091); with reads on it may query. Any other
//!   command (an `external` one, or a native `local` one off that list), or a key that
//!   would run one, waits for the owner to answer a question in edom (`no`, `yes`),
//!   refused if he says no, if no window is up, or when [`DEFAULT_CONFIRM_TIMEOUT`]
//!   passes. Commands that
//!   evaluate as the owner (`eval-expression`, ...) are never run for it.
//! - **Lisp it sends** (`eval`) runs in the control Lisp as that principal, under the
//!   runtime's guard (`lisp/init/remote-control.rkt`): it holds only what the owner
//!   granted it, may not define commands, keys or hooks, and runs commands no stronger
//!   than `reversible`.
//! - **Actions only, unless the owner says otherwise** (SEC-0104). With
//!   `remote-control-reads` off (the default) nothing of edom's state goes back to the
//!   client: every query, `eval` and `subscribe` is refused `reads-off`, and `run`, `keys`
//!   and `open` answer only whether they did it (an error's kind, and a message that
//!   quotes nothing but what the client sent).
//! - **`open`** visits a file as the owner's `find-file` would and shows it, without asking:
//!   a property of the method, not of `find-file` (SEC-0104).
//! - **Seen.** Every request and its outcome is a line of `*remote-control*`; edits are
//!   ordinary transactions, undone like any other.
//!
//! The listener's threads read, authenticate and parse requests; the editor's thread
//! answers them in [`Editor::remote_control_next`], which the session calls between
//! frames and which hands it the commands and keys to run ([`RemoteWork`]).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use edom_protocol::{BufferId, Effect, KeyChord, KeySeq, Value, WireError};
use serde_json::{json, Value as Json};

use crate::browse::BackgroundWaker;
use crate::editor::Editor;
use crate::grants::{Grant, GrantKind};
use crate::here;
use crate::minibuffer::{AfterPrompt, Candidate, Prompt};
use crate::principal::Principal;

/// The principal, the package and the name in questions and grants.
pub const REMOTE_CONTROL: &str = "remote-control";
/// The version of the remote-control API (`docs/reference/remote-control.md`). Raised when a method,
/// a field or an error kind changes meaning or goes; adding one does not raise it. 2:
/// requests are read ahead and may be cancelled, clients subscribe to events, `eval` waits
/// for the owner's answer about a grant, `keys` may accept a prompt it opened, and a peer of
/// another user is refused (decision 0092). 3: events are numbered (decision 0103). 4:
/// actions only unless `remote-control-reads` is on, and `open` (SEC-0104). Version 1's to
/// 3's requests are answered as before while reads are on.
pub const REMOTE_CONTROL_API: u32 = 4;
/// The oldest version a client may say it speaks.
pub const REMOTE_CONTROL_API_MIN: u32 = 1;
/// The directory the app listens in, under the temporary directory.
pub const REMOTE_CONTROL_DIR_NAME: &str = "edom-ctl";
/// The socket's name in the directory.
pub const REMOTE_CONTROL_SOCKET: &str = "ctl.sock";
/// The token's file in the directory.
pub const REMOTE_CONTROL_TOKEN: &str = "ctl.token";
/// The buffer that logs every request.
pub const REMOTE_CONTROL_LOG: &str = "*remote-control*";
/// The Lisp command that evaluates a client's code as the principal.
pub const REMOTE_EVAL: &str = "remote-control-eval";
/// The native command that Lisp answers an evaluation with.
pub const REMOTE_ANSWER: &str = "remote-control-answer";
/// The longest request line read.
pub const REMOTE_REQUEST_LIMIT: usize = 1 << 20;
/// How many clients may be connected at once.
pub const REMOTE_CLIENT_LIMIT: usize = 8;
/// How many events wait for a slow client before newer ones are dropped (it is then told
/// how many with a `dropped` event).
pub const REMOTE_EVENT_QUEUE: usize = 256;
/// How many requests of one connection may wait to be answered; one more is refused `busy`.
pub const REMOTE_PIPELINE_LIMIT: usize = 64;
/// How long a question to the owner waits for an answer.
pub const DEFAULT_CONFIRM_TIMEOUT: Duration = Duration::from_secs(60);
/// How long an evaluation or a Lisp command may run before it is cancelled.
pub const DEFAULT_RUN_TIMEOUT: Duration = Duration::from_secs(60);
/// The most lines `*remote-control*` keeps.
const LOG_LINES: usize = 2000;
/// The longest a connection may stay idle between requests.
const IDLE: Duration = Duration::from_secs(600);

/// How long a write to a client may wait for it to read.
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);

/// The error kinds of the API (`docs/reference/remote-control.md`). A command that fails answers
/// with its own kind (`bad-input`, `read-only`, ...).
pub mod error {
    pub const BAD_REQUEST: &str = "bad-request";
    pub const UNAUTHORIZED: &str = "unauthorized";
    pub const UNSUPPORTED_API: &str = "unsupported-api";
    pub const UNKNOWN_METHOD: &str = "unknown-method";
    pub const UNKNOWN_QUERY: &str = "unknown-query";
    pub const TOO_LARGE: &str = "too-large";
    pub const BUSY: &str = "busy";
    /// Never run for a client, whatever the owner says.
    pub const NOT_ALLOWED: &str = "not-allowed";
    pub const DECLINED: &str = "declined";
    pub const TIMEOUT: &str = "timeout";
    pub const NO_WINDOW: &str = "no-window";
    pub const STOPPED: &str = "stopped";
    pub const EVAL_ERROR: &str = "eval-error";
    /// The client cancelled the request (`cancel`).
    pub const CANCELLED: &str = "cancelled";
    /// An event name a client may not subscribe to.
    pub const UNKNOWN_EVENT: &str = "unknown-event";
    /// It would read edom's state, and `remote-control-reads` is off (SEC-0104).
    pub const READS_OFF: &str = "reads-off";
}

/// A refusal of `what` while reads are off.
fn reads_off(what: &str) -> Answer {
    refusal(
        error::READS_OFF,
        format!(
            "{what} would read edom's state, and remote control is set to actions only \
             (remote-control-reads is off; only the owner turns it on, in edom)"
        ),
    )
}

/// A command's error as the client hears it while reads are off: its kind if it is a kind
/// as edom writes them (`read-only`, `search-failed`), else `error`, since the code that
/// raised it chose it and could have put text in it; and a message of ours, since the
/// command's own may quote the buffer (SEC-0104). The log keeps the command's.
fn plain_failure(kind: &str) -> (String, String) {
    let plain = !kind.is_empty()
        && kind.len() <= 40
        && kind
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    let kind = if plain { kind } else { "error" };
    (
        kind.to_owned(),
        format!(
            "the command failed ({kind}); edom shows why, and remote control does not say \
             while reads are off"
        ),
    )
}

/// What a client may subscribe to (`subscribe`), as nvim's `nvim_buf_attach` and autocmd
/// events: each is sent as `{"event": NAME, "data": {...}}` when it happens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EventKind {
    /// A buffer's text changed: `{"buffer", "id", "rev", "since", "length"}`. `since` is
    /// the `rev` of the client's previous event for the buffer (or its rev when the client
    /// subscribed; `null` for a buffer made since), so changes the editor saw together are
    /// one event and none is missed: the buffer went from `since` to `rev` (API 3).
    BufferChanged,
    /// A command ran (the outermost one): `{"command"}`.
    Command,
    /// The echo area changed: `{"message"}` (`null` when it was cleared).
    Message,
    /// What the mode line shows of the current buffer changed: `{"buffer", "mode",
    /// "modified", "read-only", "line", "column"}`.
    ModeLine,
    /// A prompt opened, closed or its input changed: `{"open", "prompt", "input"}` (the
    /// input of a secret prompt is never sent).
    Prompt,
}

impl EventKind {
    pub const ALL: [EventKind; 5] = [
        EventKind::BufferChanged,
        EventKind::Command,
        EventKind::Message,
        EventKind::ModeLine,
        EventKind::Prompt,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            EventKind::BufferChanged => "buffer-changed",
            EventKind::Command => "command",
            EventKind::Message => "message",
            EventKind::ModeLine => "mode-line",
            EventKind::Prompt => "prompt",
        }
    }

    pub fn parse(name: &str) -> Option<EventKind> {
        EventKind::ALL.into_iter().find(|k| k.as_str() == name)
    }
}

/// Whether a connection from the user `peer` (or a failure to find out) may be served by
/// an edom of the user `own`: only the same user's processes are (decision 0092; the
/// directory's mode keeps others out too, this checks the process at the other end).
/// `text` the client chose, as the log and the echo area show it: line breaks, the other C0
/// and C1 controls and the bidirectional controls replaced by U+FFFD, so that one request
/// is one log line and forges no other (spec/platform/remote-control.md#R105).
pub fn one_line(text: &str) -> String {
    text.chars()
        .map(|c| {
            let bidi = matches!(
                c,
                '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
            );
            if c.is_control() || bidi || matches!(c, '\u{2028}' | '\u{2029}') {
                '\u{FFFD}'
            } else {
                c
            }
        })
        .collect()
}

/// [`one_line`], cut to at most `max` characters (then `...`), for the owner's question
/// (R106).
pub fn one_line_cut(text: &str, max: usize) -> String {
    let clean = one_line(text);
    if clean.chars().count() > max {
        format!("{}...", clean.chars().take(max).collect::<String>())
    } else {
        clean
    }
}

pub fn peer_verdict(peer: std::io::Result<u32>, own: u32) -> Result<(), String> {
    match peer {
        Ok(uid) if uid == own => Ok(()),
        Ok(uid) => Err(format!(
            "a process of user {uid} connected; only user {own}'s are served"
        )),
        Err(error) => Err(format!("the peer's user could not be found out: {error}")),
    }
}

/// What the owner may grant the client beyond the defaults (`remote-control-grants`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Capability {
    /// Lisp it sends may start any program (through the core, as processes of the
    /// principal).
    Processes,
    /// Lisp it sends may reach any host.
    Network,
    /// Lisp it sends may read and write any file.
    Files,
    /// It may run commands of class `external` without being asked.
    External,
}

impl Capability {
    pub const NAMES: [&'static str; 4] = ["processes", "network", "files", "external"];

    pub fn as_str(self) -> &'static str {
        match self {
            Capability::Processes => "processes",
            Capability::Network => "network",
            Capability::Files => "files",
            Capability::External => "external",
        }
    }

    pub fn parse(name: &str) -> Option<Capability> {
        match name {
            "processes" => Some(Capability::Processes),
            "network" => Some(Capability::Network),
            "files" => Some(Capability::Files),
            "external" => Some(Capability::External),
            _ => None,
        }
    }
}

/// Whether running `command` with `args` would change one of remote control's own
/// settings (`package-set "remote-control" ...`, `setopt`'s way, or `package-set ""` with
/// the setting's full name).
fn remote_control_setting(command: &str, args: &[Value]) -> bool {
    command == "package-set"
        && match args {
            [Value::Str(package), ..] if package == REMOTE_CONTROL => true,
            [Value::Str(package), Value::Str(key), ..] if package.is_empty() => {
                key.starts_with("remote-control-")
            }
            _ => false,
        }
}

/// The directory the app listens in: `$TMPDIR/edom-ctl` (per user on macOS).
pub fn default_remote_control_dir() -> PathBuf {
    std::env::temp_dir().join(REMOTE_CONTROL_DIR_NAME)
}

/// Whether two byte strings are equal, in time that depends on their length only.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A new token: 32 bytes of the system's generator, in hex.
pub(crate) fn new_token() -> Result<String, WireError> {
    use ring::rand::SecureRandom;
    let mut bytes = [0u8; 32];
    ring::rand::SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| control_error("the system's random generator failed"))?;
    Ok(hex(&bytes))
}

fn control_error(message: impl Into<String>) -> WireError {
    WireError::new("remote-control-error", message)
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A JSON value as a command's argument.
pub fn json_to_value(json: &Json) -> Result<Value, String> {
    Ok(match json {
        Json::Null => Value::nil(),
        Json::Bool(b) => Value::Bool(*b),
        Json::Number(n) => Value::Int(
            n.as_i64()
                .ok_or_else(|| format!("{n} is not an integer (arguments have no fractions)"))?,
        ),
        Json::String(s) => Value::Str(s.clone()),
        Json::Array(items) => Value::List(
            items
                .iter()
                .map(json_to_value)
                .collect::<Result<Vec<_>, _>>()?,
        ),
        Json::Object(_) => return Err("an argument may not be an object".to_owned()),
    })
}

/// A value as JSON: `()` is `[]`.
pub fn value_to_json(value: &Value) -> Json {
    match value {
        Value::Bool(b) => Json::Bool(*b),
        Value::Int(n) => json!(n),
        Value::Str(s) => Json::String(s.clone()),
        Value::List(items) => Json::Array(items.iter().map(value_to_json).collect()),
    }
}

/// What a request asks for, parsed.
#[derive(Debug, Clone)]
enum Method {
    Version,
    Query {
        name: String,
        params: Json,
    },
    Run {
        command: String,
        args: Vec<Value>,
        prefix: Option<i64>,
    },
    Eval {
        text: String,
    },
    Keys {
        text: String,
        chords: Vec<KeyChord>,
    },
    Subscribe {
        events: Vec<EventKind>,
    },
    /// `None`: every event.
    Unsubscribe {
        events: Option<Vec<EventKind>>,
    },
    /// Cancel this connection's request `id`. Handled as it arrives, not in its turn.
    Cancel {
        id: Json,
    },
    /// Visit `path` (absolute) as the owner's `find-file` would and show it, at `line` and
    /// `column` (1-based) when given (SEC-0104).
    Open {
        path: PathBuf,
        line: Option<usize>,
        column: Option<usize>,
    },
    /// A request refused as it was read (bad JSON, an unknown method): answered in its turn.
    Refused {
        kind: String,
        message: String,
    },
    /// The client will send nothing more (not a request: the reader's end).
    Closed,
}

impl Method {
    fn name(&self) -> &'static str {
        match self {
            Method::Version => "version",
            Method::Query { .. } => "query",
            Method::Run { .. } => "run",
            Method::Eval { .. } => "eval",
            Method::Keys { .. } => "keys",
            Method::Subscribe { .. } => "subscribe",
            Method::Unsubscribe { .. } => "unsubscribe",
            Method::Cancel { .. } => "cancel",
            Method::Open { .. } => "open",
            Method::Refused { .. } => "?",
            Method::Closed => "close",
        }
    }

    /// One line for the log: what was asked, cut short. Code, keys and arguments are not
    /// written there (SEC-0097): they may hold what the client types for the owner, a
    /// password among it; their length is.
    fn summary(&self) -> String {
        let short = |text: &str| {
            let one: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
            if one.chars().count() > 60 {
                format!("{}...", one.chars().take(60).collect::<String>())
            } else {
                one
            }
        };
        match self {
            Method::Version => String::new(),
            Method::Query { name, .. } => name.clone(),
            Method::Run { command, args, .. } if args.is_empty() => command.clone(),
            Method::Run { command, args, .. } => {
                format!("{} ({} arguments)", short(command), args.len())
            }
            Method::Eval { text } => format!("({} characters of code)", text.chars().count()),
            Method::Keys { chords, .. } => format!("({} keys)", chords.len()),
            Method::Subscribe { events } => events
                .iter()
                .map(|e| e.as_str())
                .collect::<Vec<_>>()
                .join(" "),
            Method::Unsubscribe { events: None } => "all".to_owned(),
            Method::Unsubscribe {
                events: Some(events),
            } => events
                .iter()
                .map(|e| e.as_str())
                .collect::<Vec<_>>()
                .join(" "),
            Method::Cancel { id } => short(&id.to_string()),
            // Which file is what the owner looks for in the log: a path, not text typed.
            Method::Open { path, line, .. } => match line {
                Some(line) => format!("{}:{line}", path.display()),
                None => path.display().to_string(),
            },
            Method::Refused { .. } | Method::Closed => String::new(),
        }
    }
}

/// A request's answer: the result, or an error's kind and message.
type Answer = Result<Json, (String, String)>;

fn refusal(kind: &str, message: impl Into<String>) -> Answer {
    Err((kind.to_owned(), message.into()))
}

fn from_wire(error: &WireError) -> (String, String) {
    (error.kind.clone(), error.message.clone())
}

/// A request read and authenticated by a listener's thread, from connection `conn`.
struct Incoming {
    conn: u64,
    id: Json,
    method: Method,
    outbox: Arc<Outbox>,
}

/// What is to be written to one client: answers, in the order of its requests, and the
/// events it subscribed to, of which at most [`REMOTE_EVENT_QUEUE`] wait. A connection's
/// writer thread takes them; the editor never waits for a slow client.
#[derive(Default)]
struct Outbox {
    state: Mutex<OutboxState>,
    ready: Condvar,
    /// The requests read and not yet answered.
    pending: AtomicUsize,
}

#[derive(Default)]
struct OutboxState {
    answers: VecDeque<Json>,
    events: VecDeque<Json>,
    /// The number of the last event for this client, sent or dropped: every event has
    /// the next one (`seq`, API 3), so a gap shows what was dropped.
    seq: u64,
    /// Events dropped since the client was last told.
    dropped: u64,
    /// The `seq` of the last of them.
    last_dropped: u64,
    /// A write failed: the client is gone.
    closed: bool,
    /// Nothing more will be queued: the writer ends once the queue is written.
    finished: bool,
}

impl Outbox {
    /// Queue the answer to a request the listener handed to the editor: it takes one from
    /// [`Outbox::pending`].
    fn answer(&self, line: Json) {
        self.queue_answer(line, true);
    }

    /// Queue an answer the listener writes itself (`busy`, `too-large`, `unauthorized`,
    /// `stopped`): its request was never counted, so the count stays (R79).
    fn refuse(&self, line: Json) {
        self.queue_answer(line, false);
    }

    fn queue_answer(&self, line: Json, counted: bool) {
        let mut state = lock(&self.state);
        if !state.closed && !state.finished {
            // More than its requests can have asked for: the client is not reading.
            if state.answers.len() >= 2 * REMOTE_PIPELINE_LIMIT {
                state.closed = true;
            } else {
                state.answers.push_back(line);
            }
        }
        // Only answers take from the count, and they hold the lock: it never goes below 0.
        if counted && self.pending.load(Ordering::SeqCst) > 0 {
            self.pending.fetch_sub(1, Ordering::SeqCst);
        }
        drop(state);
        self.ready.notify_one();
    }

    /// Queue an event, numbered (`seq`), or drop it if [`REMOTE_EVENT_QUEUE`] are waiting.
    fn event(&self, mut line: Json) {
        let mut state = lock(&self.state);
        if state.closed || state.finished {
            return;
        }
        state.seq += 1;
        let seq = state.seq;
        if state.events.len() >= REMOTE_EVENT_QUEUE {
            state.dropped += 1;
            state.last_dropped = seq;
        } else {
            if let Some(object) = line.as_object_mut() {
                object.insert("seq".to_owned(), json!(seq));
            }
            state.events.push_back(line);
        }
        self.ready.notify_one();
    }

    /// Drop the queued, unwritten events whose kind `remove` names (R52): answers are
    /// written ahead of events, so without this an event queued before an `unsubscribe`
    /// would reach the client after its answer.
    fn forget_events(&self, remove: impl Fn(&str) -> bool) {
        let mut state = lock(&self.state);
        state
            .events
            .retain(|line| !line["event"].as_str().is_some_and(&remove));
    }

    /// Nothing more will be queued.
    fn finish(&self) {
        lock(&self.state).finished = true;
        self.ready.notify_one();
    }

    fn close(&self) {
        lock(&self.state).closed = true;
        self.ready.notify_one();
    }

    fn closed(&self) -> bool {
        lock(&self.state).closed
    }

    /// The next line to write, waiting for one: answers first, then the notice of dropped
    /// events, then events. `None` once finished and written, or closed.
    fn next(&self) -> Option<Json> {
        let mut state = lock(&self.state);
        loop {
            if state.closed {
                return None;
            }
            if let Some(line) = state.answers.pop_front() {
                return Some(line);
            }
            if state.dropped > 0 && state.events.len() < REMOTE_EVENT_QUEUE {
                let count = std::mem::take(&mut state.dropped);
                let last = state.last_dropped;
                return Some(json!({"event": "dropped",
                                   "data": {"count": count, "last": last}}));
            }
            if let Some(line) = state.events.pop_front() {
                return Some(line);
            }
            if state.finished {
                return None;
            }
            state = self
                .ready
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// What the listener's threads share with the editor.
struct Shared {
    token: String,
    inbox: Mutex<Vec<Incoming>>,
    /// Refusals the threads made (a bad token, a request too long), for the log.
    notes: Mutex<Vec<(String, String)>>,
    waker: Mutex<Option<BackgroundWaker>>,
    stopped: AtomicBool,
}

impl Shared {
    fn wake(&self) {
        if let Some(wake) = lock(&self.waker).clone() {
            wake();
        }
    }

    fn note(&self, what: &str, outcome: String) {
        lock(&self.notes).push((what.to_owned(), outcome));
        self.wake();
    }
}

/// The line answering request `id`.
fn answer_line(id: &Json, answer: Answer) -> Json {
    match answer {
        Ok(result) => json!({"id": id, "ok": true, "result": result}),
        Err((kind, message)) => {
            json!({"id": id, "ok": false, "error": {"kind": kind, "message": message}})
        }
    }
}

fn write_line(stream: &mut UnixStream, line: &Json) -> bool {
    stream
        .write_all(format!("{line}\n").as_bytes())
        .and_then(|()| stream.flush())
        .is_ok()
}

/// Parse a request line, checking its token first. `Err` is the answer, and whether the
/// connection is to be closed (a wrong token).
// Parsed once per request, on a client's thread: the size of a refusal does not matter.
#[allow(clippy::result_large_err)]
fn parse_request(line: &str, token: &str) -> Result<(Json, Method), (Json, Answer, bool)> {
    let value: Json = serde_json::from_str(line.trim()).map_err(|error| {
        (
            Json::Null,
            refusal(error::BAD_REQUEST, format!("not JSON: {error}")),
            false,
        )
    })?;
    let id = value.get("id").cloned().unwrap_or(Json::Null);
    let given = value.get("token").and_then(Json::as_str).unwrap_or("");
    if !constant_time_eq(given.as_bytes(), token.as_bytes()) {
        let why = if given.is_empty() {
            "no token: read it from the token file beside the socket"
        } else {
            "wrong token: edom makes a new one at every start"
        };
        return Err((id, refusal(error::UNAUTHORIZED, why), true));
    }
    let bad = |message: String| (id.clone(), refusal(error::BAD_REQUEST, message), false);
    if let Some(api) = value.get("api") {
        let api = api
            .as_u64()
            .ok_or_else(|| bad("api is not a number".to_owned()))?;
        if api < u64::from(REMOTE_CONTROL_API_MIN) || api > u64::from(REMOTE_CONTROL_API) {
            return Err((
                id.clone(),
                refusal(
                    error::UNSUPPORTED_API,
                    format!(
                        "this edom speaks API {REMOTE_CONTROL_API_MIN} to {REMOTE_CONTROL_API}, \
                         not {api}"
                    ),
                ),
                false,
            ));
        }
    }
    let method = value
        .get("method")
        .and_then(Json::as_str)
        .ok_or_else(|| bad("no method".to_owned()))?;
    let params = value.get("params").cloned().unwrap_or(json!({}));
    if !params.is_object() {
        return Err(bad("params is not an object".to_owned()));
    }
    let string = |key: &str| -> Result<String, (Json, Answer, bool)> {
        params
            .get(key)
            .and_then(Json::as_str)
            .map(str::to_owned)
            .ok_or_else(|| bad(format!("{method} takes the string {key}")))
    };
    let method = match method {
        "version" => Method::Version,
        "query" => Method::Query {
            name: string("name")?,
            params: params.clone(),
        },
        "run" => {
            let args = match params.get("args") {
                None | Some(Json::Null) => Vec::new(),
                Some(Json::Array(items)) => items
                    .iter()
                    .map(json_to_value)
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| bad(format!("run: {e}")))?,
                Some(_) => return Err(bad("run: args is not a list".to_owned())),
            };
            let prefix = match params.get("prefix") {
                None | Some(Json::Null) => None,
                Some(n) => Some(
                    n.as_i64()
                        .ok_or_else(|| bad("run: prefix is not an integer".to_owned()))?,
                ),
            };
            Method::Run {
                command: string("command")?,
                args,
                prefix,
            }
        }
        "eval" => Method::Eval {
            text: string("code")?,
        },
        "keys" => {
            let text = string("keys")?;
            let keys: KeySeq = text
                .trim()
                .parse()
                .map_err(|e| bad(format!("keys: {text:?}: {e}")))?;
            Method::Keys {
                chords: keys.chords().to_vec(),
                text,
            }
        }
        "subscribe" => Method::Subscribe {
            events: events(&params, method, &id)?.unwrap_or_else(|| EventKind::ALL.to_vec()),
        },
        "unsubscribe" => Method::Unsubscribe {
            events: events(&params, method, &id)?,
        },
        "cancel" => Method::Cancel {
            id: params
                .get("id")
                .cloned()
                .ok_or_else(|| bad("cancel takes the id of the request to cancel".to_owned()))?,
        },
        "open" => open_params(&params).map_err(bad)?,
        other => {
            return Err((
                id,
                refusal(
                    error::UNKNOWN_METHOD,
                    format!(
                        "no method {other}: version, query, run, eval, keys, open, \
                         subscribe, unsubscribe or cancel"
                    ),
                ),
                false,
            ))
        }
    };
    Ok((id, method))
}

/// The parameters of `open`: `path`, absolute or relative to `cwd` (absolute); `line` and
/// `column`, from 1. `..` is resolved by name, as `find-file` resolves what it is given.
fn open_params(params: &Json) -> Result<Method, String> {
    let given = params
        .get("path")
        .and_then(Json::as_str)
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .ok_or("open takes the string path")?;
    let path = if given.is_absolute() {
        given
    } else {
        match params.get("cwd") {
            Some(Json::String(cwd)) if Path::new(cwd).is_absolute() => Path::new(cwd).join(given),
            Some(Json::String(cwd)) => return Err(format!("open: cwd {cwd} is not absolute")),
            _ => {
                return Err(format!(
                    "open: {} is relative, and no cwd was given to find it in",
                    given.display()
                ))
            }
        }
    };
    let position = |key: &str| -> Result<Option<usize>, String> {
        match params.get(key) {
            None | Some(Json::Null) => Ok(None),
            Some(n) => n
                .as_u64()
                .filter(|n| *n >= 1)
                .and_then(|n| usize::try_from(n).ok())
                .map(Some)
                .ok_or_else(|| format!("open: {key} is not a whole number from 1")),
        }
    };
    let line = position("line")?;
    let column = position("column")?;
    if column.is_some() && line.is_none() {
        return Err("open: a column needs a line".to_owned());
    }
    Ok(Method::Open {
        path: crate::fs::normalize(&path),
        line,
        column,
    })
}

/// The `events` of a `subscribe` or `unsubscribe`: `None` when not given.
#[allow(clippy::result_large_err)]
fn events(
    params: &Json,
    method: &str,
    id: &Json,
) -> Result<Option<Vec<EventKind>>, (Json, Answer, bool)> {
    let bad = |kind: &str, message: String| (id.clone(), refusal(kind, message), false);
    let Some(list) = params.get("events") else {
        return Ok(None);
    };
    let Some(list) = list.as_array() else {
        return Err(bad(
            error::BAD_REQUEST,
            format!("{method}: events is not a list"),
        ));
    };
    list.iter()
        .map(|name| {
            let name = name.as_str().unwrap_or("");
            EventKind::parse(name).ok_or_else(|| {
                bad(
                    error::UNKNOWN_EVENT,
                    format!(
                        "no event {name:?}: {}",
                        EventKind::ALL.map(EventKind::as_str).join(", ")
                    ),
                )
            })
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}

/// Serve one client, connection `conn`: a writer thread writes what [`Outbox`] holds, and
/// this thread reads requests one line at a time, handing each to the editor without
/// waiting for its answer. The editor takes up one request of a connection at a time, in
/// order (but `cancel`, at once), so answers come in the order of the requests.
fn serve(stream: UnixStream, shared: &Arc<Shared>, conn: u64) {
    let _ = stream.set_read_timeout(Some(IDLE));
    let (Ok(reader), Ok(mut writer)) = (stream.try_clone(), stream.try_clone()) else {
        return;
    };
    // A client that stops reading is dropped once a write has waited this long, not
    // waited for (SEC-0097); its answers are at most REMOTE_PIPELINE_LIMIT and its events
    // REMOTE_EVENT_QUEUE.
    let _ = writer.set_write_timeout(Some(WRITE_TIMEOUT));
    let outbox = Arc::new(Outbox::default());
    let writer_outbox = outbox.clone();
    let writer_shared = shared.clone();
    let written = std::thread::Builder::new()
        .name("edom-remote-writer".to_owned())
        .stack_size(256 * 1024)
        .spawn(move || {
            while let Some(line) = writer_outbox.next() {
                if !write_line(&mut writer, &line) {
                    writer_outbox.close();
                    writer_shared.wake();
                    return;
                }
            }
            let _ = writer.shutdown(std::net::Shutdown::Both);
        });
    if written.is_err() {
        return;
    }
    let push = |id: Json, method: Method| {
        lock(&shared.inbox).push(Incoming {
            conn,
            id,
            method,
            outbox: outbox.clone(),
        });
        shared.wake();
    };
    let mut reader = BufReader::new(reader);
    loop {
        let mut bytes = Vec::new();
        let read = (&mut reader)
            .take(REMOTE_REQUEST_LIMIT as u64 + 1)
            .read_until(b'\n', &mut bytes);
        match read {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if bytes.len() > REMOTE_REQUEST_LIMIT {
            shared.note(
                "?",
                format!("refused: a request longer than {REMOTE_REQUEST_LIMIT} bytes"),
            );
            let answer = refusal(
                error::TOO_LARGE,
                format!("a request is at most {REMOTE_REQUEST_LIMIT} bytes"),
            );
            outbox.refuse(answer_line(&Json::Null, answer));
            outbox.finish();
            break;
        }
        if shared.stopped.load(Ordering::SeqCst) {
            let answer = refusal(error::STOPPED, "remote control was turned off");
            outbox.refuse(answer_line(&Json::Null, answer));
            outbox.finish();
            return;
        }
        let line = String::from_utf8_lossy(&bytes);
        if line.trim().is_empty() {
            continue;
        }
        match parse_request(&line, &shared.token) {
            Ok((id, method)) => {
                let cancel = matches!(method, Method::Cancel { .. });
                if !cancel && outbox.pending.load(Ordering::SeqCst) >= REMOTE_PIPELINE_LIMIT {
                    let answer = refusal(
                        error::BUSY,
                        format!("{REMOTE_PIPELINE_LIMIT} requests of this connection wait"),
                    );
                    outbox.refuse(answer_line(&id, answer));
                    continue;
                }
                outbox.pending.fetch_add(1, Ordering::SeqCst);
                push(id, method);
            }
            Err((id, answer, close)) => {
                let Err((kind, message)) = answer else {
                    continue;
                };
                let method = serde_json::from_str::<Json>(line.trim())
                    .ok()
                    .and_then(|v| v.get("method").and_then(Json::as_str).map(str::to_owned))
                    .unwrap_or_else(|| "?".to_owned());
                shared.note(&method, format!("refused ({kind}): {message}"));
                if close {
                    // A wrong token: nothing more is read or answered.
                    outbox.refuse(answer_line(&id, Err((kind, message))));
                    outbox.finish();
                    return;
                }
                outbox.pending.fetch_add(1, Ordering::SeqCst);
                push(id, Method::Refused { kind, message });
            }
        }
    }
    push(Json::Null, Method::Closed);
}

/// Counts a client as connected while it lives.
struct Connected(Arc<AtomicUsize>);

impl Drop for Connected {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// What the session is to do for a request ([`Editor::remote_control_next`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteWork {
    /// Run the command `name` with `args`, as `M-x` would, then report with
    /// [`Editor::remote_control_ran`]. Lisp commands are the session's to dispatch.
    Command {
        serial: u64,
        name: String,
        args: Vec<Value>,
        prefix: Option<i64>,
    },
    /// Feed one key, as typed, then report with [`Editor::remote_control_key_fed`].
    Key { serial: u64, chord: KeyChord },
    /// The request timed out while its Lisp command ran in the background: cancel it.
    Cancel { serial: u64 },
}

/// How a command run for a request ended ([`Editor::remote_control_ran`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteRan {
    Done,
    Failed(WireError),
    /// It runs on in the background; [`Editor::remote_control_ran`] is called again when it
    /// ends.
    Background,
}

/// Where a request is.
#[derive(Debug)]
enum Stage {
    /// To look at.
    Ready,
    /// Waiting for the owner.
    Confirm { question: String, deadline: Instant },
    /// The owner said yes to what it waited for: go on without asking for that again.
    Approved,
    /// Handed to the session; for an evaluation, the nonce its answer must carry and the
    /// answer once it came.
    Running {
        deadline: Instant,
        nonce: Option<String>,
        answer: Option<Json>,
    },
}

struct Request {
    /// The connection it came on, which it is answered on.
    conn: u64,
    id: Json,
    method: Method,
    outbox: Arc<Outbox>,
    stage: Stage,
    /// For keys: how many are fed.
    fed: usize,
    /// For keys: the prompts (by serial) its keys opened, which its keys may accept.
    prompts: BTreeSet<u64>,
    /// For keys: the prompt open before the key being fed, if any.
    prompt_before: Option<u64>,
    /// For keys: the command a prompt it accepted is to run, held for the owner's yes.
    deferred: Option<(String, Option<i64>, Vec<Value>)>,
    /// The owner said yes to it: what it runs may go beyond the commands that only edit
    /// (SEC-0091), within what the owner was asked about.
    approved: bool,
}

impl Request {
    fn new(conn: u64, id: Json, method: Method, outbox: Arc<Outbox>) -> Request {
        Request {
            conn,
            id,
            method,
            outbox,
            stage: Stage::Ready,
            fed: 0,
            prompts: BTreeSet::new(),
            prompt_before: None,
            deferred: None,
            approved: false,
        }
    }
}

/// A client's connection as the editor knows it.
struct Connection {
    outbox: Arc<Outbox>,
    /// What it subscribed to.
    events: BTreeSet<EventKind>,
    /// Each buffer's rev as this client was last told it (`buffer-changed`'s `since`).
    revs: BTreeMap<BufferId, u64>,
    /// It will send no more requests.
    reader_done: bool,
}

/// What events are worked out against: the editor as the last look saw it.
#[derive(Default)]
struct Seen {
    revs: BTreeMap<BufferId, u64>,
    message: Option<String>,
    mode_line: Json,
    prompt: Json,
    /// The commands that ran since the last look.
    commands: Vec<String>,
    /// The messages said since the last look.
    messages: Vec<String>,
}

/// The question being asked, if one is.
struct Asking {
    serial: u64,
    minibuffer: BufferId,
}

/// The editor's side of remote control.
pub(crate) struct RemoteControl {
    dir: Option<PathBuf>,
    /// `remote-control-mode`.
    wanted: bool,
    shared: Option<Arc<Shared>>,
    socket: Option<PathBuf>,
    waker: Option<BackgroundWaker>,
    requests: BTreeMap<u64, Request>,
    next: u64,
    asking: Option<Asking>,
    /// Whether a window shows edom, so that the owner can answer a question.
    window: bool,
    confirm_timeout: Duration,
    run_timeout: Duration,
    /// The session can start remote control's eval runtime of its own
    /// (spec/security/principals.md#R71): `eval` waits for it rather than needing the
    /// command defined already.
    eval_runtime: bool,
    /// A command runs for another launch of edom (a forwarded URL): not the owner's act,
    /// so the hold stays (R98.3).
    pub(crate) forwarding: bool,
    /// The connections with requests or subscriptions, by number.
    connections: BTreeMap<u64, Connection>,
    /// The keys request whose key is being fed now.
    feeding: Option<u64>,
    /// The held buffer `open` made current last, and when: a key read sooner than the
    /// question delay after does not make it the owner's (R117, D28).
    made_current: Option<(BufferId, Instant)>,
    /// Requests whose Lisp command the session is to cancel.
    cancels: Vec<u64>,
    /// For events: the editor as last seen; `None` while nobody subscribes.
    seen: Option<Seen>,
    /// The buffers `open` made that the owner has not run a command in yet: what a visit
    /// starts for a file (`find-file-hook`, a language server) waits for him (SEC-0104).
    held: BTreeSet<BufferId>,
    /// Programs that run a project's code are held at the choke point, from an `open`
    /// until the owner's next command.
    code_held: bool,
}

impl Default for RemoteControl {
    fn default() -> RemoteControl {
        RemoteControl {
            dir: None,
            wanted: false,
            shared: None,
            socket: None,
            waker: None,
            requests: BTreeMap::new(),
            next: 1,
            asking: None,
            window: false,
            confirm_timeout: DEFAULT_CONFIRM_TIMEOUT,
            run_timeout: DEFAULT_RUN_TIMEOUT,
            eval_runtime: false,
            forwarding: false,
            connections: BTreeMap::new(),
            feeding: None,
            made_current: None,
            cancels: Vec::new(),
            seen: None,
            held: BTreeSet::new(),
            code_held: false,
        }
    }
}

impl RemoteControl {
    /// Stop listening: the thread is woken to see it, and the socket and token go.
    fn stop(&mut self) {
        if let Some(shared) = self.shared.take() {
            shared.stopped.store(true, Ordering::SeqCst);
            if let Some(socket) = &self.socket {
                let _ = UnixStream::connect(socket);
            }
        }
        if let Some(socket) = self.socket.take() {
            let _ = std::fs::remove_file(&socket);
            if let Some(dir) = socket.parent() {
                let _ = std::fs::remove_file(dir.join(REMOTE_CONTROL_TOKEN));
            }
        }
        for (_, request) in std::mem::take(&mut self.requests) {
            request.outbox.answer(answer_line(
                &request.id,
                refusal(error::STOPPED, "remote control was turned off"),
            ));
        }
        for (_, connection) in std::mem::take(&mut self.connections) {
            connection.outbox.finish();
        }
        self.seen = None;
        self.feeding = None;
    }
}

impl Drop for RemoteControl {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Write `token` to `path`, readable by this user only; an old file is replaced.
pub(crate) fn write_token(path: &Path, token: &str) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(format!("{token}\n").as_bytes())?;
    file.sync_all()
}

impl Editor {
    /// Listen in `dir` once remote control is on (`None`, the default: never). The front
    /// end calls this; the directory is made private if it is not there, and refused if it
    /// is not private.
    pub fn set_remote_control_dir(&mut self, dir: Option<PathBuf>) {
        self.remote_control.stop();
        self.remote_control.dir = dir;
        if self.remote_control.wanted {
            if let Err(error) = self.remote_control_start() {
                // The mode is on only while the server listens or waits for its directory
                // (spec/packages/remote-control.md#R15).
                self.remote_control.wanted = false;
                self.set_message(error.message);
            }
        }
    }

    /// Whether remote control is wanted on (`remote-control-mode`).
    pub fn remote_control_on(&self) -> bool {
        self.remote_control.wanted
    }

    /// Turn remote control on or off (`remote-control-mode`, decision 0135). On, it
    /// listens once there is a directory to listen in.
    pub fn set_remote_control(&mut self, on: bool) -> Result<(), WireError> {
        self.remote_control.wanted = on;
        if !on {
            self.remote_control.stop();
            return Ok(());
        }
        if self.remote_control.shared.is_some() || self.remote_control.dir.is_none() {
            return Ok(());
        }
        let started = self.remote_control_start();
        if started.is_err() {
            // A failed start never reads as listening (spec/packages/remote-control.md#R15).
            self.remote_control.wanted = false;
        }
        started
    }

    /// The socket remote control listens on, while it does.
    pub fn remote_control_socket(&self) -> Option<&Path> {
        self.remote_control
            .shared
            .as_ref()
            .and(self.remote_control.socket.as_deref())
    }

    /// Say whether a window shows edom: a question to the owner is refused at once when
    /// none does. Off in a new editor.
    pub fn set_remote_control_window(&mut self, up: bool) {
        self.remote_control.window = up;
    }

    /// How long a question to the owner waits, and how long a command run for a client
    /// may run in the background, before the request is refused (tests shorten them).
    pub fn set_remote_control_timeouts(&mut self, confirm: Duration, run: Duration) {
        self.remote_control.confirm_timeout = confirm;
        self.remote_control.run_timeout = run;
    }

    /// Whether the request served now is a remote-control client's.
    pub fn running_for_remote_control(&self) -> bool {
        matches!(self.acting, Principal::RemoteControl(_))
    }

    /// The request whose command or key runs now, if one does: whose jobs its `cancel`
    /// reaches (decision 0102). It is carried with the work, as its principal
    /// (spec/security/principals.md#R82, remote-control D12).
    pub(crate) fn remote_control_request_now(&self) -> Option<u64> {
        self.acting.remote_request()
    }

    /// What the owner granted the client (`remote-control-grants`).
    pub fn remote_control_capabilities(&self) -> BTreeSet<Capability> {
        match self.package_setting(REMOTE_CONTROL, "grants") {
            Some(Value::List(items)) => items
                .iter()
                .filter_map(|v| match v {
                    Value::Str(s) => Capability::parse(s),
                    _ => None,
                })
                .collect(),
            _ => BTreeSet::new(),
        }
    }

    /// Whether the client may read edom's state (`remote-control-reads`, off by default:
    /// actions only, SEC-0104). Only the owner sets it.
    pub fn remote_control_reads(&self) -> bool {
        matches!(
            self.package_setting(REMOTE_CONTROL, "reads"),
            Some(Value::Bool(true))
        )
    }

    /// The scoped methods the owner allows (`remote-control-methods`; all of them while the
    /// package is not registered).
    pub fn remote_control_methods(&self) -> Vec<&'static str> {
        match self.package_setting(REMOTE_CONTROL, "methods") {
            Some(Value::List(items)) => SCOPED_METHODS
                .into_iter()
                .filter(|m| items.iter().any(|v| matches!(v, Value::Str(s) if s == m)))
                .collect(),
            _ => SCOPED_METHODS.to_vec(),
        }
    }

    /// Whether the owner allows method `name`: `version`, `cancel` and `unsubscribe`
    /// always, the others as `remote-control-methods` says (SEC-0104).
    fn remote_control_method_allowed(&self, name: &str) -> bool {
        !SCOPED_METHODS.contains(&name) || self.remote_control_methods().contains(&name)
    }

    /// Whether remote control opened `buffer` and the owner has not yet run a command in
    /// it: what a visit would start for it (its `find-file-hook`, a language server, a
    /// project's environment) waits for him (SEC-0104).
    pub fn remote_control_holds(&self, buffer: BufferId) -> bool {
        self.remote_control.held.contains(&buffer)
    }

    /// Visit `path` for someone other than the owner (remote control's `open`, the edit
    /// server): a buffer it makes is held ([`Editor::remote_control_holds`]) and code is
    /// held from before the visit, so that what the visit's own hooks start is held too,
    /// until the owner acts (SEC-0104, SEC-0111). The buffer is not made current.
    pub(crate) fn visit_held(&mut self, path: &Path) -> Result<BufferId, WireError> {
        self.remote_control_hold_code(true);
        let existed = self.find_file_buffer(path).is_some();
        let id = self.visit_file(path)?;
        if !existed {
            self.remote_control.held.insert(id);
        }
        Ok(id)
    }

    /// [`Editor::visit_held`] made current, or a directory opened as `find-file` opens one
    /// (dired), with code held.
    pub fn open_held(&mut self, path: &Path) -> Result<BufferId, WireError> {
        let is_dir = self
            .broker
            .files()
            .metadata(path)
            .is_ok_and(|m| m.kind == crate::fs::FileKind::Dir);
        if is_dir {
            self.remote_control_hold_code(true);
            return self.open_directory(path);
        }
        let id = self.visit_held(path)?;
        self.switch_to_buffer(id)?;
        if self.remote_control.held.contains(&id) {
            self.remote_control.made_current = Some((id, Instant::now()));
        }
        Ok(id)
    }

    /// When `open` made held buffer `buffer` current, if it was the last it made current.
    pub(crate) fn remote_control_made_current(&self, buffer: BufferId) -> Option<Instant> {
        self.remote_control
            .made_current
            .filter(|(made, _)| *made == buffer)
            .map(|(_, at)| at)
    }

    /// Hold `buffer`, which remote control made, until the owner acts in it (R121).
    pub(crate) fn remote_control_hold_buffer(&mut self, buffer: BufferId) {
        self.remote_control.held.insert(buffer);
    }

    pub(crate) fn remote_control_hold_code(&mut self, held: bool) {
        if self.remote_control.code_held != held {
            self.remote_control.code_held = held;
            self.broker.processes().set_code_held(held);
        }
    }

    /// The owner ran a command (an outermost one, not for remote control, a principal or
    /// the Lisp): programs that run a project's code are no longer held, and a buffer
    /// remote control opened that he is in now becomes his, as if he had opened it: its
    /// `find-file-hook` runs, and it is a recent file (SEC-0104).
    pub(crate) fn remote_control_owner_acted(&mut self) {
        if self.remote_control.forwarding || self.running_deferred {
            return;
        }
        // Only a front-end event of his, read no sooner than the question delay after
        // `open` made the buffer current (spec/security/principals.md#R81, R82; R117, D28).
        let buffer = self.current_buffer();
        let release = crate::principal::RequestKind::ReleaseHold { buffer };
        if !self.allowed_now(release) {
            return;
        }
        self.remote_control.made_current = None;
        self.remote_control_hold_code(false);
        if self.remote_control.held.is_empty() {
            return;
        }
        let gone: Vec<BufferId> = self
            .remote_control
            .held
            .iter()
            .copied()
            .filter(|b| self.buffer_name(*b).is_none())
            .collect();
        for buffer in gone {
            self.remote_control.held.remove(&buffer);
        }
        let current = self.current_buffer();
        if self.remote_control.held.remove(&current) {
            self.note_file_opened(current);
            self.remote_note_opened(current);
            self.packages_file_opened(current);
        }
    }

    /// Give the remote-control principal what `capabilities` grants it at the process
    /// choke point (the rest is read where it is used).
    pub fn remote_control_grants_changed(&mut self) {
        let mut kinds = BTreeSet::new();
        if self
            .remote_control_capabilities()
            .contains(&Capability::Processes)
        {
            kinds.insert(GrantKind::Process);
        }
        self.grants().set_blanket(REMOTE_CONTROL, kinds);
    }

    fn remote_control_start(&mut self) -> Result<(), WireError> {
        let Some(dir) = self.remote_control.dir.clone() else {
            return Err(control_error(
                "remote control has no directory to listen in",
            ));
        };
        crate::ptyd::private_dir(&dir)
            .map_err(|e| control_error(format!("remote control: {e}")))?;
        let socket = dir.join(REMOTE_CONTROL_SOCKET);
        let listener = self
            .broker
            .net()
            .listen_socket(&socket)
            .map_err(|e| control_error(e.message))?;
        let token = new_token()?;
        write_token(&dir.join(REMOTE_CONTROL_TOKEN), &token).map_err(|e| {
            let _ = std::fs::remove_file(&socket);
            control_error(format!("remote control: cannot write the token: {e}"))
        })?;
        let shared = Arc::new(Shared {
            token,
            inbox: Mutex::new(Vec::new()),
            notes: Mutex::new(Vec::new()),
            waker: Mutex::new(self.remote_control.waker.clone().or(self.broker.waker())),
            stopped: AtomicBool::new(false),
        });
        let connected = Arc::new(AtomicUsize::new(0));
        let numbers = AtomicU64::new(1);
        let own = edom_terminal::current_uid();
        let thread_shared = shared.clone();
        std::thread::Builder::new()
            .name("edom-remote-control".to_owned())
            .spawn(move || {
                // A failed accept waits before the next (spec/security/broker.md#R61).
                let mut backoff = edom_terminal::AcceptBackoff::default();
                for stream in listener.incoming() {
                    if thread_shared.stopped.load(Ordering::SeqCst) {
                        return;
                    }
                    let mut stream = match stream {
                        Ok(stream) => {
                            backoff.succeeded();
                            stream
                        }
                        Err(error) => {
                            backoff.failed(&error);
                            continue;
                        }
                    };
                    if let Err(why) = peer_verdict(edom_terminal::peer_uid(&stream), own) {
                        thread_shared.note("connect", format!("refused: {why}"));
                        let answer = refusal(error::UNAUTHORIZED, why);
                        write_line(&mut stream, &answer_line(&Json::Null, answer));
                        continue;
                    }
                    if connected.fetch_add(1, Ordering::SeqCst) >= REMOTE_CLIENT_LIMIT {
                        connected.fetch_sub(1, Ordering::SeqCst);
                        let answer = refusal(
                            error::BUSY,
                            format!("{REMOTE_CLIENT_LIMIT} clients are connected already"),
                        );
                        write_line(&mut stream, &answer_line(&Json::Null, answer));
                        continue;
                    }
                    let guard = Connected(connected.clone());
                    let shared = thread_shared.clone();
                    let conn = numbers.fetch_add(1, Ordering::SeqCst);
                    let _ = std::thread::Builder::new()
                        .name("edom-remote-client".to_owned())
                        .stack_size(256 * 1024)
                        .spawn(move || {
                            let _guard = guard;
                            serve(stream, &shared, conn);
                        });
                }
            })
            .map_err(|e| control_error(format!("Cannot start a thread: {e}")))?;
        self.remote_control.shared = Some(shared);
        self.remote_control.socket = Some(socket.clone());
        self.remote_control_log("start", &self.abbreviate_path(&socket), "listening");
        Ok(())
    }

    /// The waker changed ([`Editor::set_background_waker`]).
    pub(crate) fn remote_control_set_waker(&mut self, waker: Option<BackgroundWaker>) {
        self.remote_control.waker = waker.clone();
        if let Some(shared) = &self.remote_control.shared {
            *lock(&shared.waker) = waker;
            shared.wake();
        }
    }

    /// Append a line to `*remote-control*`.
    fn remote_control_log(&mut self, method: &str, summary: &str, outcome: &str) {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        let time = crate::local_time(secs).map_or_else(
            || format!("{secs}"),
            |t| {
                format!(
                    "{}-{:02}-{:02} {:02}:{:02}:{:02}",
                    t.year,
                    t.month,
                    t.day,
                    t.hour,
                    t.minute,
                    secs.rem_euclid(60)
                )
            },
        );
        let outcome = one_line(&outcome.lines().collect::<Vec<_>>().join(" "));
        let (method, summary) = (one_line(method), one_line(summary));
        let mut line = format!("{time}  {method:<7} {summary}");
        line.push_str(&format!("  => {outcome}\n"));
        let id = match self.find_buffer(REMOTE_CONTROL_LOG) {
            Some(id) => id,
            None => match self.create_text_node(self.workspace, REMOTE_CONTROL_LOG, "") {
                Ok(id) => {
                    let _ = self.set_buffer_read_only(id, true);
                    id
                }
                Err(_) => return,
            },
        };
        if let Some(leaf) = self.tree.buffer_mut(id) {
            let mut text = leaf.text();
            text.push_str(&line);
            let lines = text.lines().count();
            if lines > LOG_LINES {
                text = text
                    .lines()
                    .skip(lines - LOG_LINES)
                    .map(|l| format!("{l}\n"))
                    .collect();
            }
            let point = leaf.point();
            leaf.replace_all(&text);
            leaf.set_point(point.min(leaf.len_chars()));
        }
        self.tree.note_text(id);
    }

    /// The text of `*remote-control*`.
    pub fn remote_control_log_text(&self) -> String {
        self.find_buffer(REMOTE_CONTROL_LOG)
            .and_then(|id| self.buffer(id))
            .map(|b| b.text())
            .unwrap_or_default()
    }

    /// Answer request `serial` and log it.
    fn remote_control_answer(&mut self, serial: u64, answer: Answer) {
        self.remote_control_answer_as(serial, answer, None);
    }

    /// Answer request `serial` with the error a command it ran failed with: while reads are
    /// off the client hears only its kind (SEC-0104); the log keeps the message.
    fn remote_control_failed(&mut self, serial: u64, error: (String, String)) {
        let shown = (!self.remote_control_reads()).then(|| Err(plain_failure(&error.0)));
        self.remote_control_answer_as(serial, Err(error), shown);
    }

    /// Answer request `serial` and log `answer`; the client is told `shown` instead when
    /// given.
    fn remote_control_answer_as(&mut self, serial: u64, answer: Answer, shown: Option<Answer>) {
        if self
            .remote_control
            .asking
            .as_ref()
            .is_some_and(|a| a.serial == serial)
        {
            self.remote_control.asking = None;
        }
        let Some(request) = self.remote_control.requests.remove(&serial) else {
            return;
        };
        let outcome = match &answer {
            Ok(_) => "ok".to_owned(),
            // An evaluation's error quotes its code.
            Err((kind, _)) if matches!(request.method, Method::Eval { .. }) => kind.clone(),
            Err((kind, message)) => format!("{kind}: {message}"),
        };
        self.remote_control_log(request.method.name(), &request.method.summary(), &outcome);
        let answer = shown.unwrap_or(answer);
        request.outbox.answer(answer_line(&request.id, answer));
    }

    /// Take what clients asked, answer what the core answers alone, ask the owner what
    /// needs him, and hand the session the next thing to run. The session calls it again
    /// after each piece of work until it returns `None`.
    pub fn remote_control_next(&mut self) -> Option<RemoteWork> {
        if let Some(shared) = self.remote_control.shared.clone() {
            for (method, outcome) in std::mem::take(&mut *lock(&shared.notes)) {
                self.remote_control_log(&method, "", &outcome);
            }
            for incoming in std::mem::take(&mut *lock(&shared.inbox)) {
                self.remote_control_intake(incoming);
            }
        }
        self.remote_control_forget_gone();
        self.remote_control_events();
        if let Some(serial) = self.remote_control.cancels.pop() {
            return Some(RemoteWork::Cancel { serial });
        }
        if self.remote_control.requests.is_empty() {
            return None;
        }
        let now = Instant::now();
        // The question went away unanswered (C-g, another prompt): declined.
        if let Some(asking) = &self.remote_control.asking {
            let serial = asking.serial;
            if self.minibuffer().map(|m| m.buffer()) != Some(asking.minibuffer) {
                self.remote_control.asking = None;
                self.remote_control_answer(
                    serial,
                    refusal(error::DECLINED, "you declined it in edom"),
                );
            }
        }
        // Timeouts.
        let mut expired = Vec::new();
        for (serial, request) in &self.remote_control.requests {
            match &request.stage {
                Stage::Confirm { deadline, .. } if *deadline <= now => {
                    expired.push((*serial, false));
                }
                Stage::Running { deadline, .. } if *deadline <= now => {
                    expired.push((*serial, true));
                }
                _ => {}
            }
        }
        if let Some(&(serial, running)) = expired.first() {
            if running {
                self.remote_control_answer(
                    serial,
                    refusal(error::TIMEOUT, "the command ran too long and was cancelled"),
                );
                return Some(RemoteWork::Cancel { serial });
            }
            if self
                .remote_control
                .asking
                .as_ref()
                .is_some_and(|a| a.serial == serial)
            {
                self.abort_prompt();
                self.set_message("Remote control: the question was not answered in time");
            }
            self.remote_control_answer(
                serial,
                refusal(error::TIMEOUT, "it was not answered in edom in time"),
            );
            return self.remote_control_next();
        }
        self.remote_control_ask_next();
        // One request of a connection at a time, the first: its answers keep their order.
        let requests = &self.remote_control.requests;
        let ready: Vec<u64> = requests
            .iter()
            .filter(|(_, r)| matches!(r.stage, Stage::Ready | Stage::Approved))
            .filter(|(s, r)| !requests.range(..**s).any(|(_, o)| o.conn == r.conn))
            .map(|(s, _)| *s)
            .collect();
        for serial in ready {
            if let Some(work) = self.remote_control_take_up(serial) {
                return Some(work);
            }
        }
        None
    }

    /// Look at request `serial`, ready or approved: answer it, ask about it, or hand it on.
    fn remote_control_take_up(&mut self, serial: u64) -> Option<RemoteWork> {
        let name = self.remote_control.requests.get(&serial)?.method.name();
        if !self.remote_control_method_allowed(name) {
            let allowed = self.remote_control_methods().join(", ");
            self.remote_control_answer(
                serial,
                refusal(
                    error::NOT_ALLOWED,
                    format!(
                        "the owner allows remote control only {}: not {name} \
                         (remote-control-methods)",
                        if allowed.is_empty() {
                            "version"
                        } else {
                            allowed.as_str()
                        }
                    ),
                ),
            );
            return None;
        }
        let request = self.remote_control.requests.get_mut(&serial)?;
        let approved = matches!(request.stage, Stage::Approved);
        if approved {
            request.approved = true;
        }
        let method = request.method.clone();
        let fed = request.fed;
        let conn = request.conn;
        match method {
            Method::Version => {
                let answer = Ok(json!({
                    "api": REMOTE_CONTROL_API,
                    "api-min": REMOTE_CONTROL_API_MIN,
                    "edom": env!("CARGO_PKG_VERSION"),
                    "methods": METHODS,
                    "queries": QUERIES,
                    "events": EventKind::ALL.map(EventKind::as_str),
                    // Whether the queries, eval and the events are answered (API 4): a
                    // setting of the owner's, not edom's state.
                    "reads": self.remote_control_reads(),
                    // The methods the owner allows (API 4, remote-control-methods).
                    "allowed": self.remote_control_methods(),
                }));
                self.remote_control_answer(serial, answer);
                None
            }
            // Every event says something of what is in edom or what the owner does: a
            // buffer's name, a message, a prompt, the commands he runs and when (SEC-0104).
            Method::Subscribe { .. } if !self.remote_control_reads() => {
                self.remote_control_answer(serial, reads_off("subscribe"));
                None
            }
            Method::Query { .. } if !self.remote_control_reads() => {
                self.remote_control_answer(serial, reads_off("a query"));
                None
            }
            // Its code could read any buffer, and its value and output come back.
            Method::Eval { .. } if !self.remote_control_reads() => {
                self.remote_control_answer(serial, reads_off("eval"));
                None
            }
            Method::Open { path, line, column } => {
                let answer = self.remote_control_open(&path, line, column);
                // Why a file could not be opened (its size, its encoding, where it is not
                // UTF-8, what dired said) is the file's: the client hears one message, the
                // log keeps why.
                let shown = match &answer {
                    Err((kind, _)) if kind != error::BUSY => Some(refusal(
                        crate::files::FILE_ERROR,
                        format!(
                            "{} could not be opened in edom (not there, not a file or a \
                             directory edom shows, or not readable as text)",
                            path.display()
                        ),
                    )),
                    _ => None,
                };
                self.remote_control_answer_as(serial, answer, shown);
                None
            }
            Method::Subscribe { events } => {
                if self.remote_control.seen.is_none() {
                    self.remote_control.seen = Some(self.remote_control_snapshot());
                }
                let revs = self.remote_control_revs();
                let subscribed = self.remote_control.connections.get_mut(&conn).map(|c| {
                    if events.contains(&EventKind::BufferChanged)
                        && !c.events.contains(&EventKind::BufferChanged)
                    {
                        c.revs = revs;
                    }
                    c.events.extend(events);
                    c.events.iter().map(|e| e.as_str()).collect::<Vec<_>>()
                });
                let answer = Ok(json!({"events": subscribed.unwrap_or_default()}));
                self.remote_control_answer(serial, answer);
                None
            }
            Method::Unsubscribe { events } => {
                let subscribed = self.remote_control.connections.get_mut(&conn).map(|c| {
                    match &events {
                        None => c.events.clear(),
                        Some(events) => events.iter().for_each(|e| {
                            c.events.remove(e);
                        }),
                    }
                    // Queued and unwritten events of what was removed go too (R52).
                    let kept: Vec<&str> = c.events.iter().map(|e| e.as_str()).collect();
                    c.outbox.forget_events(|kind| !kept.contains(&kind));
                    kept
                });
                let answer = Ok(json!({"events": subscribed.unwrap_or_default()}));
                self.remote_control_answer(serial, answer);
                None
            }
            Method::Refused { kind, message } => {
                self.remote_control_answer(serial, Err((kind, message)));
                None
            }
            Method::Cancel { .. } | Method::Closed => {
                self.remote_control_answer(serial, refusal(error::BAD_REQUEST, "not a request"));
                None
            }
            Method::Query { name, params } => {
                let answer = self.remote_control_query(&name, &params);
                self.remote_control_answer(serial, answer);
                None
            }
            Method::Run {
                command,
                args,
                prefix,
            } => {
                // A yes approves the command, not the moment: a prompt opened since is
                // still not the client's (R92).
                if approved {
                    if let Some(answer) = self.remote_control_moment(serial) {
                        self.remote_control_answer(serial, answer);
                        return None;
                    }
                }
                if !approved {
                    if let Err(answer) = self.remote_control_may_run(serial, &command, &args, None)
                    {
                        if let Some(answer) = answer {
                            self.remote_control_answer(serial, answer);
                        }
                        return None;
                    }
                }
                self.remote_control_running(serial, None);
                Some(RemoteWork::Command {
                    serial,
                    name: command,
                    args,
                    prefix,
                })
            }
            Method::Eval { text } => {
                // Its code acts where keys act, which is the question's minibuffer then.
                if let Some(answer) = self
                    .remote_control_foreign_prompt(serial)
                    .filter(|_| !self.remote_control_owner_busy())
                {
                    self.remote_control_answer(serial, answer);
                    return None;
                }
                if self.remote_control_owner_busy() {
                    self.remote_control_answer(
                        serial,
                        refusal(
                            error::BUSY,
                            "the owner is answering a question only the owner may answer; try \
                             again later",
                        ),
                    );
                    return None;
                }
                if self.command(REMOTE_EVAL).is_none() && !self.remote_control.eval_runtime {
                    self.remote_control_answer(
                        serial,
                        refusal(
                            crate::eval::NO_LISP,
                            "eval needs the Lisp runtime, which is not running",
                        ),
                    );
                    return None;
                }
                let nonce = new_token().ok()?;
                let caps: Vec<Value> = self
                    .remote_control_capabilities()
                    .into_iter()
                    .map(|c| Value::Str(c.as_str().to_owned()))
                    .collect();
                self.remote_control_running(serial, Some(nonce.clone()));
                Some(RemoteWork::Command {
                    serial,
                    name: REMOTE_EVAL.to_owned(),
                    args: vec![
                        Value::Int(serial as i64),
                        Value::Str(nonce),
                        Value::Str(text),
                        Value::List(caps),
                    ],
                    prefix: None,
                })
            }
            Method::Keys { chords, text } => {
                // A prompt its keys accepted runs this, now the owner said yes.
                let deferred = self
                    .remote_control
                    .requests
                    .get_mut(&serial)
                    .and_then(|r| r.deferred.take());
                if approved {
                    if let Some(answer) = self.remote_control_moment(serial) {
                        self.remote_control_answer(serial, answer);
                        return None;
                    }
                }
                if let (true, Some((name, prefix, args))) = (approved, deferred) {
                    self.remote_control_running(serial, None);
                    return Some(RemoteWork::Command {
                        serial,
                        name,
                        args,
                        prefix,
                    });
                }
                let Some(&chord) = chords.get(fed) else {
                    let answer = Ok(self.remote_control_where());
                    self.remote_control_answer(serial, answer);
                    return None;
                };
                if !approved {
                    if let Err(answer) = self.remote_control_may_type(serial, &text, chord) {
                        if let Some(answer) = answer {
                            self.remote_control_answer(serial, answer);
                        }
                        return None;
                    }
                }
                self.remote_control_running(serial, None);
                let open = self.minibuffer().map(|m| m.serial());
                if let Some(request) = self.remote_control.requests.get_mut(&serial) {
                    request.prompt_before = open;
                }
                self.remote_control.feeding = Some(serial);
                Some(RemoteWork::Key { serial, chord })
            }
        }
    }

    fn remote_control_running(&mut self, serial: u64, nonce: Option<String>) {
        let deadline = Instant::now() + self.remote_control.run_timeout;
        if let Some(request) = self.remote_control.requests.get_mut(&serial) {
            request.stage = Stage::Running {
                deadline,
                nonce,
                answer: None,
            };
        }
    }

    /// The checks a yes does not lift (R92): an owner-only question, or a prompt this
    /// request did not open, is open now. `Some(busy)` then.
    fn remote_control_moment(&self, serial: u64) -> Option<Answer> {
        if self.remote_control_owner_busy() {
            return Some(refusal(
                error::BUSY,
                "edom shows a question only you may answer; try again once it is answered",
            ));
        }
        self.remote_control_foreign_prompt(serial)
    }

    /// Whether an owner-only question is open: nothing a client sends may touch it.
    fn remote_control_owner_busy(&self) -> bool {
        self.minibuffer().is_some_and(|m| m.owner_only())
    }

    /// `busy` when a prompt is open that request `serial`'s own keys did not open: the
    /// owner's (a `:` command line, `M-x`, a file name he is typing) or another request's.
    /// What a client typed there would be his to accept with one `RET` (SEC-0104).
    fn remote_control_foreign_prompt(&self, serial: u64) -> Option<Answer> {
        let open = self.minibuffer()?.serial();
        let own = self
            .remote_control
            .requests
            .get(&serial)
            .is_some_and(|r| r.prompts.contains(&open));
        (!own).then(|| {
            refusal(
                error::BUSY,
                "a prompt is open in edom that this request did not open; try again once it \
                 is closed",
            )
        })
    }

    /// May the client run `command` now? `Err(Some(answer))`: refused at once;
    /// `Err(None)`: the owner is being asked. `keys`: the keys that would run it.
    fn remote_control_may_run(
        &mut self,
        serial: u64,
        command: &str,
        args: &[Value],
        keys: Option<&str>,
    ) -> Result<(), Option<Answer>> {
        if remote_control_setting(command, args) {
            return Err(Some(refusal(
                error::NOT_ALLOWED,
                "remote control's own settings are yours to change, in edom, not a client's",
            )));
        }
        // Never a command that evaluates code given to it with the owner's rights (eval-
        // region and the like, and remote control's own plumbing): a property the command
        // declares, not a list of names here (SEC-0088).
        if self.command_evaluates(command) {
            return Err(Some(refusal(
                error::NOT_ALLOWED,
                format!(
                    "{command} is never run for remote control: it evaluates with the owner's \
                     rights (send code with the eval method)"
                ),
            )));
        }
        // Never what changes what the owner allowed, whatever the client was granted, and
        // without asking (spec/security/grants-trust.md#R37).
        if crate::principal::owner_only_command(command) {
            return Err(Some(refusal(
                error::NOT_ALLOWED,
                crate::principal::owner_only_refusal(REMOTE_CONTROL, command),
            )));
        }
        let Some(effect) = self.command(command).map(|spec| spec.effect) else {
            return Err(Some(refusal(
                edom_protocol::error_kind::UNKNOWN_COMMAND,
                format!("no command {command}"),
            )));
        };
        if self.remote_control_owner_busy() {
            return Err(Some(refusal(
                error::BUSY,
                "edom shows a question only you may answer; try again once it is answered",
            )));
        }
        if let Some(answer) = self.remote_control_foreign_prompt(serial) {
            return Err(Some(answer));
        }
        // Accepting a prompt runs what it was opened for: external, as for Lisp.
        let effect = if command == crate::minibuffer::EXIT_MINIBUFFER {
            Effect::External
        } else {
            effect
        };
        // Without asking: a Lisp command (what it runs is checked as it runs) that is not
        // external, or a native command that only edits the buffer (SEC-0091).
        let lisp = self.command_kind(command) == Some(crate::command::HandlerKind::Remote);
        let edits_only = effect == Effect::Pure
            || (effect != Effect::External && (lisp || self.command_edits_only(command)));
        if edits_only
            || self
                .remote_control_capabilities()
                .contains(&Capability::External)
        {
            return Ok(());
        }
        // A command allowed `always` before SEC-0086 stays allowed until revoked, as the
        // definition it was first used on (R127).
        if self.remote_control_granted_now(serial, command) {
            return Ok(());
        }
        if command == crate::minibuffer::EXIT_MINIBUFFER && self.minibuffer().is_some() {
            // The owner could only be asked once the prompt is gone, which accepting it
            // needs.
            return Err(Some(refusal(
                error::NOT_ALLOWED,
                "accepting a prompt these keys did not open needs the owner's yes, which \
                 cannot be asked while the prompt is open",
            )));
        }
        // The client's text cleaned and cut: the command, its class and `Allow it?` are
        // always the editor's own (R106).
        let shown = if args.is_empty() {
            command.to_owned()
        } else {
            let args = args
                .iter()
                .map(crate::package::show)
                .collect::<Vec<_>>()
                .join(" ");
            format!("{command} {}", one_line_cut(&args, 200))
        };
        let keys = keys.map(|keys| one_line_cut(keys, 200));
        let question = match keys {
            Some(keys) => format!(
                "Remote control wants to type {keys}, which runs {shown} ({effect}). Allow it? "
            ),
            None => format!("Remote control wants to run {shown} ({effect}). Allow it? "),
        };
        Err(self.remote_control_confirm(serial, question))
    }

    /// May the client type `chord` (of `text`) now?
    fn remote_control_may_type(
        &mut self,
        serial: u64,
        text: &str,
        chord: KeyChord,
    ) -> Result<(), Option<Answer>> {
        if self.remote_control_owner_busy() {
            return Err(Some(refusal(
                error::BUSY,
                "edom shows a question only you may answer; try again once it is answered",
            )));
        }
        if let Some(answer) = self.remote_control_foreign_prompt(serial) {
            return Err(Some(answer));
        }
        let buffer = self.current_buffer();
        // Keys in a terminal go to its program, and in a page to the page: what they do
        // is not a command of edom's, so they are asked about.
        if self.is_terminal(buffer) || self.is_web_page(buffer) {
            let what = if self.is_terminal(buffer) {
                "a terminal"
            } else {
                "a page"
            };
            if self
                .remote_control_capabilities()
                .contains(&Capability::External)
            {
                return Ok(());
            }
            let text = one_line_cut(text, 200);
            let question = format!("Remote control wants to type {text} into {what}. Allow it? ");
            return Err(self.remote_control_confirm(serial, question));
        }
        let mut keys = self.pending_keys().to_vec();
        keys.push(chord);
        let Some(description) = KeySeq::new(keys).and_then(|seq| self.describe_key(&seq)) else {
            // A prefix, or unbound: nothing runs yet.
            return Ok(());
        };
        let command = description.command;
        // Accepting a prompt this request's own keys opened finishes what the key that
        // opened it began, which was checked then; what the prompt then runs is checked as
        // it runs ([`Editor::remote_control_prompt_runs`]).
        let own_prompt = self.minibuffer().map(|m| m.serial()).is_some_and(|open| {
            self.remote_control
                .requests
                .get(&serial)
                .is_some_and(|r| r.prompts.contains(&open))
        });
        if command == crate::minibuffer::EXIT_MINIBUFFER && own_prompt {
            return Ok(());
        }
        self.remote_control_may_run(serial, &command, &[], Some(text))
    }

    /// Ask the owner `question` for request `serial`. `None` when he is asked (or will be
    /// once the minibuffer is free); `Some` when he cannot be.
    fn remote_control_confirm(&mut self, serial: u64, question: String) -> Option<Answer> {
        if !self.remote_control.window {
            return Some(refusal(
                error::NO_WINDOW,
                "this needs your yes in edom, and no window of edom is up to ask in",
            ));
        }
        let deadline = Instant::now() + self.remote_control.confirm_timeout;
        if let Some(request) = self.remote_control.requests.get_mut(&serial) {
            request.stage = Stage::Confirm { question, deadline };
        }
        // Woken when the time is up, to refuse it.
        if let Some(waker) = self.remote_control.waker.clone() {
            let wait = self.remote_control.confirm_timeout + Duration::from_millis(20);
            let _ = std::thread::Builder::new()
                .name("edom-remote-timeout".to_owned())
                .spawn(move || {
                    std::thread::sleep(wait);
                    waker();
                });
        }
        self.remote_control_ask_next();
        None
    }

    /// Ask the first question waiting, if none is open and the minibuffer is free.
    fn remote_control_ask_next(&mut self) {
        if self.remote_control.asking.is_some()
            || self.minibuffer().is_some()
            || !self.pending_keys().is_empty()
        {
            return;
        }
        let Some((serial, question)) =
            self.remote_control
                .requests
                .iter()
                .find_map(|(serial, r)| match &r.stage {
                    Stage::Confirm { question, .. } => Some((*serial, question.clone())),
                    _ => None,
                })
        else {
            return;
        };
        // No `always`: a client is asked each time (SEC-0086). What it may do without
        // asking is `remote-control-grants`, which only the owner's configuration sets.
        let candidates = vec![
            Candidate::annotated("no", "refuse it"),
            Candidate::annotated("yes", "allow it this once"),
        ];
        let prompt = Prompt::call(question, move |ed, answer| {
            ed.remote_control_answered(serial, answer);
            Ok(AfterPrompt::Done)
        })
        .candidates(candidates)
        .require_match(true)
        .owner_only();
        if self.prompt(prompt).is_ok() {
            if let Some(minibuffer) = self.minibuffer().map(|m| m.buffer()) {
                self.remote_control.asking = Some(Asking { serial, minibuffer });
            }
        }
    }

    /// The owner answered the question about request `serial`.
    fn remote_control_answered(&mut self, serial: u64, answer: &str) {
        self.remote_control.asking = None;
        match answer {
            "yes" => {
                if let Some(request) = self.remote_control.requests.get_mut(&serial) {
                    request.stage = Stage::Approved;
                }
                self.set_message("Remote control: allowed");
                // The session is woken to run it.
                if let Some(wake) = self.remote_control.waker.clone() {
                    wake();
                }
            }
            _ => {
                self.remote_control_answer(
                    serial,
                    refusal(error::DECLINED, "you declined it in edom"),
                );
                self.set_message("Remote control: refused");
            }
        }
    }

    /// The command handed on for request `serial` ran, or ended in the background.
    pub fn remote_control_ran(&mut self, serial: u64, ran: RemoteRan) {
        let Some(request) = self.remote_control.requests.get_mut(&serial) else {
            return;
        };
        let eval = matches!(request.method, Method::Eval { .. });
        let keys = matches!(request.method, Method::Keys { .. });
        let answer = match &mut request.stage {
            Stage::Running { answer, .. } => answer.take(),
            _ => None,
        };
        match ran {
            RemoteRan::Background => {}
            // A prompt its keys accepted ran its command: the keys go on.
            RemoteRan::Done if keys => request.stage = Stage::Ready,
            // Reads were turned off while it ran: neither its value nor its error (which
            // its code wrote, from what it read) is sent.
            RemoteRan::Failed(_) | RemoteRan::Done if eval && !self.remote_control_reads() => {
                self.remote_control_answer(serial, reads_off("eval"));
            }
            RemoteRan::Failed(error) if eval => {
                self.remote_control_answer(serial, Err(from_wire(&error)));
            }
            // A command's error may quote the buffer.
            RemoteRan::Failed(error) => self.remote_control_failed(serial, from_wire(&error)),
            RemoteRan::Done if eval => {
                let answer = answer.map_or_else(
                    || refusal(error::EVAL_ERROR, "the evaluation gave no answer"),
                    Ok,
                );
                self.remote_control_answer(serial, answer);
            }
            RemoteRan::Done => {
                let result = self.remote_control_where();
                self.remote_control_answer(serial, Ok(result));
            }
        }
    }

    /// A key handed on for request `serial` was fed.
    pub fn remote_control_key_fed(&mut self, serial: u64, result: Result<(), WireError>) {
        self.remote_control.feeding = None;
        let open = self.minibuffer().map(|m| m.serial());
        let Some(request) = self.remote_control.requests.get_mut(&serial) else {
            return;
        };
        request.fed += 1;
        request.stage = Stage::Ready;
        if let Some(open) = open.filter(|open| request.prompt_before != Some(*open)) {
            request.prompts.insert(open);
        }
        if let Err(error) = result {
            let fed = request.fed;
            let mut error = from_wire(&error);
            error.1 = format!("key {fed}: {}", error.1);
            request.deferred = None;
            self.remote_control_failed(serial, error);
            return;
        }
        // The key accepted a prompt whose command needs the owner's yes: ask now that the
        // prompt is gone.
        let Some((name, _, args)) = request.deferred.clone() else {
            return;
        };
        let text = match &request.method {
            Method::Keys { text, .. } => text.clone(),
            _ => String::new(),
        };
        match self.remote_control_may_run(serial, &name, &args, Some(&text)) {
            Ok(()) => {
                if let Some(request) = self.remote_control.requests.get_mut(&serial) {
                    request.stage = Stage::Approved;
                }
            }
            Err(Some(answer)) => self.remote_control_answer(serial, answer),
            Err(None) => {}
        }
    }

    /// A prompt that a client's key accepted is to run `command` with `args`: held to the
    /// client's rules, as `run` is. `None`: run it. `Some`: the key's outcome instead, a
    /// refusal, or the command held for the owner's yes, asked once the key is done.
    pub(crate) fn remote_control_prompt_runs(
        &mut self,
        command: &str,
        prefix_arg: Option<i64>,
        args: &[Value],
    ) -> Option<crate::KeyOutcome> {
        let serial = self
            .remote_control
            .feeding
            .filter(|serial| self.acting.remote_request() == Some(*serial))?;
        if remote_control_setting(command, args) || self.command_evaluates(command) {
            return Some(crate::KeyOutcome::Failed {
                command: command.to_owned(),
                error: WireError::new(
                    error::NOT_ALLOWED,
                    format!("{command} is never run for remote control"),
                ),
            });
        }
        let effect = self.command(command)?.effect;
        let granted = self
            .remote_control_capabilities()
            .contains(&Capability::External)
            || self.remote_control_granted_now(serial, command);
        let lisp = self.command_kind(command) == Some(crate::command::HandlerKind::Remote);
        let edits_only = effect == Effect::Pure
            || (effect != Effect::External && (lisp || self.command_edits_only(command)));
        if edits_only || granted {
            return None;
        }
        let request = self.remote_control.requests.get_mut(&serial)?;
        request.deferred = Some((command.to_owned(), prefix_arg, args.to_vec()));
        Some(crate::KeyOutcome::Ran {
            command: crate::minibuffer::EXIT_MINIBUFFER.to_owned(),
        })
    }

    /// Take in a request read from connection `conn`: `cancel` and the end of the
    /// connection at once, anything else in its turn.
    fn remote_control_intake(&mut self, incoming: Incoming) {
        let Incoming {
            conn,
            id,
            method,
            outbox,
        } = incoming;
        let connection = self
            .remote_control
            .connections
            .entry(conn)
            .or_insert_with(|| Connection {
                outbox: outbox.clone(),
                events: BTreeSet::new(),
                revs: BTreeMap::new(),
                reader_done: false,
            });
        match method {
            Method::Closed => connection.reader_done = true,
            Method::Cancel { id: target } => {
                let found = self
                    .remote_control
                    .requests
                    .iter()
                    .find(|(_, r)| r.conn == conn && r.id == target)
                    .map(|(s, _)| *s);
                if let Some(serial) = found {
                    self.remote_control_cancel(serial, true);
                }
                let outcome = if found.is_some() {
                    "ok"
                } else {
                    "nothing to cancel"
                };
                self.remote_control_log("cancel", &target.to_string(), outcome);
                outbox.answer(answer_line(&id, Ok(json!({"cancelled": found.is_some()}))));
            }
            method => {
                let serial = self.remote_control.next;
                self.remote_control.next += 1;
                self.remote_control
                    .requests
                    .insert(serial, Request::new(conn, id, method, outbox));
            }
        }
    }

    /// Stop request `serial` wherever it is: a question about it is taken away, its Lisp
    /// command cancelled. `answer`: answer it `cancelled` (else it is dropped: its client
    /// went).
    fn remote_control_cancel(&mut self, serial: u64, answer: bool) {
        let Some(request) = self.remote_control.requests.get(&serial) else {
            return;
        };
        let asked = self
            .remote_control
            .asking
            .as_ref()
            .is_some_and(|a| a.serial == serial);
        let running = matches!(request.stage, Stage::Running { .. });
        if asked {
            self.remote_control.asking = None;
            self.abort_prompt();
        }
        if running {
            self.remote_control.cancels.push(serial);
        }
        // The jobs its command started (decision 0102).
        self.cancel_remote_progress(serial);
        if answer {
            self.remote_control_answer(
                serial,
                refusal(error::CANCELLED, "the client cancelled it"),
            );
        } else if let Some(request) = self.remote_control.requests.remove(&serial) {
            let summary = request.method.summary();
            self.remote_control_log(request.method.name(), &summary, "dropped: the client went");
        }
    }

    /// Drop the requests of clients that went, and let go of connections that have nothing
    /// more to send or hear.
    fn remote_control_forget_gone(&mut self) {
        let gone: Vec<u64> = self
            .remote_control
            .connections
            .iter()
            .filter(|(_, c)| c.outbox.closed())
            .map(|(n, _)| *n)
            .collect();
        for conn in gone {
            self.remote_control.connections.remove(&conn);
            let serials: Vec<u64> = self
                .remote_control
                .requests
                .iter()
                .filter(|(_, r)| r.conn == conn)
                .map(|(s, _)| *s)
                .collect();
            for serial in serials {
                self.remote_control_cancel(serial, false);
            }
        }
        let requests = &self.remote_control.requests;
        let done: Vec<u64> = self
            .remote_control
            .connections
            .iter()
            .filter(|(n, c)| {
                c.reader_done && c.events.is_empty() && !requests.values().any(|r| r.conn == **n)
            })
            .map(|(n, _)| *n)
            .collect();
        for conn in done {
            if let Some(connection) = self.remote_control.connections.remove(&conn) {
                connection.outbox.finish();
            }
        }
    }

    /// A command ran (the outermost one), for the `command` event.
    pub(crate) fn remote_control_note_command(&mut self, name: &str) {
        if let Some(seen) = self.remote_control.seen.as_mut() {
            if seen.commands.len() < REMOTE_EVENT_QUEUE {
                seen.commands.push(name.to_owned());
            }
        }
    }

    /// A message was said, for the `message` event.
    pub(crate) fn remote_control_note_message(&mut self, message: &str) {
        if let Some(seen) = self.remote_control.seen.as_mut() {
            if seen.messages.len() < REMOTE_EVENT_QUEUE {
                seen.messages.push(message.to_owned());
            }
        }
    }

    /// Each buffer's rev now.
    fn remote_control_revs(&self) -> BTreeMap<BufferId, u64> {
        self.buffers()
            .into_iter()
            .filter_map(|id| Some((id, self.buffer(id)?.rev())))
            .collect()
    }

    /// The editor as events see it.
    fn remote_control_snapshot(&self) -> Seen {
        let revs = self.remote_control_revs();
        let buffer = self.main_buffer();
        let mode_line = self.buffer(buffer).map_or(Json::Null, |b| {
            let line = b.line_of(b.point());
            json!({
                "buffer": self.buffer_name(buffer).unwrap_or(""),
                "mode": self.buffer_mode_name(buffer),
                "modified": b.is_modified(),
                "read-only": b.is_read_only(),
                "line": line + 1,
                "column": b.point() - b.line_start(line),
            })
        });
        let prompt = match self.minibuffer() {
            Some(m) => json!({
                "open": true,
                "prompt": m.prompt(),
                "input": (!m.is_secret()).then(|| m.input_text()),
            }),
            None => json!({"open": false, "prompt": null, "input": null}),
        };
        Seen {
            revs,
            message: self.message().map(str::to_owned),
            mode_line,
            prompt,
            commands: Vec::new(),
            messages: Vec::new(),
        }
    }

    /// Send the subscribers what changed since the last look.
    fn remote_control_events(&mut self) {
        // Reads turned off: the subscriptions made while they were on end (SEC-0104).
        let subscribed = self
            .remote_control
            .connections
            .values()
            .any(|c| !c.events.is_empty());
        // `subscribe` taken out of the methods allowed: they end too (remote-control R18).
        if subscribed
            && (!self.remote_control_reads() || !self.remote_control_method_allowed("subscribe"))
        {
            for connection in self.remote_control.connections.values_mut() {
                connection.events.clear();
            }
            self.remote_control.seen = None;
            return;
        }
        let wanted: BTreeSet<EventKind> = self
            .remote_control
            .connections
            .values()
            .flat_map(|c| c.events.iter().copied())
            .collect();
        if wanted.is_empty() {
            self.remote_control.seen = None;
            return;
        }
        let now = self.remote_control_snapshot();
        let Some(mut seen) = self.remote_control.seen.take() else {
            self.remote_control.seen = Some(now);
            return;
        };
        let mut events: Vec<(EventKind, Json)> = Vec::new();
        for command in std::mem::take(&mut seen.commands) {
            events.push((EventKind::Command, json!({"command": command})));
        }
        // Buffer changes, per client: from the rev it was last told to the rev now.
        let mut changed: Vec<(u64, BufferId, Option<u64>, u64)> = Vec::new();
        // A concealed buffer's revision and length are a secret's keystrokes and length:
        // never told, and its revision taken as told, so that the first event once it is
        // no longer concealed says nothing of what was typed (R125).
        let concealed: std::collections::HashSet<BufferId> = now
            .revs
            .keys()
            .copied()
            .filter(|id| self.buffer(*id).is_some_and(|b| b.is_concealed()))
            .collect();
        for (conn, connection) in &mut self.remote_control.connections {
            if !connection.events.contains(&EventKind::BufferChanged) {
                continue;
            }
            for (id, rev) in &now.revs {
                let since = connection.revs.get(id).copied();
                if concealed.contains(id) {
                    connection.revs.insert(*id, *rev);
                    continue;
                }
                if since != Some(*rev) {
                    changed.push((*conn, *id, since, *rev));
                    connection.revs.insert(*id, *rev);
                }
            }
            connection.revs.retain(|id, _| now.revs.contains_key(id));
        }
        for (conn, id, since, rev) in changed {
            let length = self.buffer(id).map_or(0, |b| b.len_chars());
            let data = json!({"buffer": self.buffer_name(id), "id": id, "rev": rev,
                              "since": since, "length": length});
            if let Some(connection) = self.remote_control.connections.get(&conn) {
                connection
                    .outbox
                    .event(json!({"event": EventKind::BufferChanged.as_str(), "data": data}));
            }
        }
        // Each message said, though a later one replaced it before this look; else a change
        // seen only now (one not logged, or the echo area cleared).
        let said = std::mem::take(&mut seen.messages);
        let changed = now.message != seen.message;
        for message in &said {
            events.push((EventKind::Message, json!({"message": message})));
        }
        if changed && (said.is_empty() || now.message.is_none()) {
            events.push((EventKind::Message, json!({"message": now.message})));
        }
        if now.mode_line != seen.mode_line {
            events.push((EventKind::ModeLine, now.mode_line.clone()));
        }
        if now.prompt != seen.prompt {
            events.push((EventKind::Prompt, now.prompt.clone()));
        }
        self.remote_control.seen = Some(now);
        for connection in self.remote_control.connections.values() {
            for (kind, data) in &events {
                if *kind != EventKind::BufferChanged && connection.events.contains(kind) {
                    connection
                        .outbox
                        .event(json!({"event": kind.as_str(), "data": data}));
                }
            }
        }
    }

    /// The effect class a `run-command` of `caller` is held to: for remote control's
    /// eval, `reversible` unless the owner granted `external`; never a change of remote
    /// control's own settings.
    pub(crate) fn remote_control_caller<'a>(
        &self,
        caller: (&'a str, Effect),
        name: &str,
        args: &[Value],
    ) -> Result<(&'a str, Effect), WireError> {
        if caller.0 != REMOTE_EVAL {
            return Ok(caller);
        }
        if remote_control_setting(name, args) {
            return Err(WireError::new(
                edom_protocol::error_kind::EFFECT_DENIED,
                "remote control's code may not change remote control's settings",
            ));
        }
        if self
            .remote_control_capabilities()
            .contains(&Capability::External)
        {
            Ok(caller)
        } else {
            let held = if caller.1.strength() > Effect::Reversible.strength() {
                Effect::Reversible
            } else {
                caller.1
            };
            Ok((caller.0, held))
        }
    }

    /// Say whether the session can start remote control's eval runtime (R71 of
    /// spec/security/principals.md): it starts it at the first `eval`.
    pub fn set_remote_eval_runtime(&mut self, available: bool) {
        self.remote_control.eval_runtime = available;
    }

    /// Serve remote-control request `serial` (its command or its key): until
    /// [`Editor::remote_control_serve_end`] with what this returns, the request's
    /// principal is remote control serving that request, which the work it queues keeps
    /// (spec/security/principals.md#R81, remote-control D12).
    pub fn remote_control_serve(&mut self, serial: u64) -> Principal {
        // What it kills stays in the kill ring, off the pasteboard (SEC-0104).
        self.kills_remote_begin();
        // The programs started meanwhile are started for the client (SEC-0091).
        self.set_acting_principal(Principal::RemoteControl(Some(serial)))
    }

    /// The end of [`Editor::remote_control_serve`]: `before` is what it returned.
    pub fn remote_control_serve_end(&mut self, before: Principal) {
        self.kills_remote_end();
        self.set_acting_principal(before);
    }

    /// Whether the owner granted remote control `command`: a handle on the command as the
    /// file that defined it when the grant was first used, so a command of that name
    /// another file defines later is not covered (R127, principals R85).
    /// Whether request `serial` of remote control may run `command` by a `command` grant,
    /// as [`Editor::decide`] decides it (principals R90).
    fn remote_control_granted_now(&mut self, serial: u64, command: &str) -> bool {
        let request = crate::principal::Request {
            principal: crate::principal::Principal::RemoteControl(Some(serial)),
            chain: Vec::new(),
        };
        self.decide(
            &request,
            crate::principal::RequestKind::RunByRemoteControlGrant { name: command },
        )
        .is_ok()
    }

    /// The grant check [`Editor::decide`] makes for
    /// [`crate::principal::RequestKind::RunByRemoteControlGrant`]: a `command` grant held,
    /// as a handle on the definition it was first used on.
    pub(crate) fn remote_control_command_granted(&self, command: &str) -> bool {
        let grant = Grant::new(REMOTE_CONTROL, GrantKind::Command, command);
        if !self.grants().allows(&grant) {
            return false;
        }
        let definer = self.command_package(command).unwrap_or_default().to_owned();
        self.grants().command_handle(&grant, &definer)
    }

    /// Whether the client may run `command`, which is not one that only edits, now: the
    /// owner granted it external commands or this one, or said yes to the request that
    /// runs (SEC-0091).
    pub(crate) fn remote_control_may_run_more(&self, command: &str) -> bool {
        self.command(command)
            .is_some_and(|spec| spec.effect == Effect::Pure)
            || self
                .remote_control_capabilities()
                .contains(&Capability::External)
            || self.remote_control_command_granted(command)
            || self
                .remote_control_request_now()
                .and_then(|serial| self.remote_control.requests.get(&serial))
                .is_some_and(|request| request.approved)
    }

    /// What a run or keys request answers: where the editor is afterwards; while reads are
    /// off, nothing but that it was done (`{}`): the buffer's name, point and the echo
    /// area are edom's state (SEC-0104).
    fn remote_control_where(&self) -> Json {
        if !self.remote_control_reads() {
            return json!({});
        }
        let buffer = self.current_buffer();
        json!({
            "buffer": self.buffer_name(buffer).unwrap_or(""),
            "point": self.buffer(buffer).map_or(0, |b| b.point()),
            "message": self.message(),
            "prompt": self.minibuffer().is_some(),
        })
    }

    /// `open`: visit `path` as `find-file` reads it, in the selected window of the focused
    /// frame, at `line` and `column` (1-based, clamped to the buffer), and ask the front end
    /// to bring edom forward. Allowed without asking, as a property of this method
    /// (SEC-0104): the answer is only whether it was done.
    ///
    /// **Nothing runs for it that the owner did not start.** Opening a file in a trusted
    /// project would start its language server, whose build scripts and proc macros the
    /// client may have written: project code with the owner's rights, outside the client's
    /// sandbox. So a buffer `open` makes is *held* ([`Editor::remote_control_holds`]) until
    /// the owner runs a command in it: its `find-file-hook` waits (the language server's
    /// attach among it), the language client and direnv leave it alone, and it is not a
    /// recent file yet. Until his next command anywhere, every program that runs a
    /// project's code is refused at the choke point, whatever starts it
    /// ([`crate::process::ProcessAccess::set_code_held`]). Once he acts in it, it is as if he
    /// had opened it. A buffer that visited the file already is his: it is only shown.
    ///
    /// A directory opens as `find-file` opens one (dired). A file that is not there is
    /// refused rather than made: a client shows what it made, and a wrong path should fail
    /// where the client sees it, not become an empty buffer the owner might save. Anything
    /// else that is not a regular file is refused, as visiting refuses it. The client hears
    /// one fixed message for every failure but `busy` (the take-up's); the log keeps why.
    fn remote_control_open(
        &mut self,
        path: &Path,
        line: Option<usize>,
        column: Option<usize>,
    ) -> Answer {
        use crate::fs::{FileKind, FsErrorKind};
        if self.remote_control_owner_busy() {
            return refusal(
                error::BUSY,
                "edom shows a question only you may answer; try again once it is answered",
            );
        }
        // As another launch's files wait (decision 0036): the buffer a prompt was opened
        // from is not changed under it.
        if self.minibuffer().is_some() {
            return refusal(
                error::BUSY,
                "a prompt is open in edom; try again once it is closed",
            );
        }
        // A file on a host only when its connection is up: remote control never makes one
        // (spec/platform/remote-files.md#R116), and starts nothing there (R128).
        match self.remote_target(path) {
            Ok(Some(name)) => {
                let host = one_line(&crate::unicode::shown_name(name.host(), 200));
                if !matches!(
                    self.remote_connection_state(&name),
                    Some(crate::remote::ConnectionState::Ready { .. })
                ) {
                    return refusal(crate::files::FILE_ERROR, format!("{host} is not connected"));
                }
                return match self.open_remote_held(&name) {
                    Ok(_) => {
                        self.edit_server_request_raise();
                        let shown = one_line(&self.shown_remote_name(&name));
                        self.set_message(format!("Opened {shown} for remote control"));
                        Ok(json!({}))
                    }
                    Err(error) => Err(from_wire(&error)),
                };
            }
            Ok(None) => {}
            Err(error) => return Err(from_wire(&error)),
        }
        let shown = path.display();
        match self.broker.files().metadata(path) {
            Ok(meta) if meta.kind == FileKind::Other => {
                return refusal(
                    crate::files::FILE_ERROR,
                    format!("{shown} is not a regular file or a directory"),
                )
            }
            Ok(_) => {}
            Err(e) if e.kind == FsErrorKind::NotFound => {
                return refusal(crate::files::FILE_ERROR, format!("no file {shown}"))
            }
            Err(_) => return refusal(crate::files::FILE_ERROR, format!("{shown} cannot be read")),
        }
        let id = self.open_held(path);
        let id = match id {
            Ok(id) => id,
            Err(error) => return Err(from_wire(&error)),
        };
        if let (Some(line), Some(buffer)) = (line, self.buffer(id)) {
            let at = line - 1;
            let start = buffer.line_start(at);
            let end = buffer.line_end(at.min(buffer.len_lines() - 1));
            let pos = start.saturating_add(column.map_or(0, |c| c - 1)).min(end);
            let _ = self.set_point(id, pos);
        }
        self.edit_server_request_raise();
        let shown = one_line(&self.abbreviate_path(path));
        self.set_message(format!("Opened {shown} for remote control"));
        Ok(json!({}))
    }

    /// `remote-control-answer SERIAL NONCE VALUE OUTPUT`: Lisp's answer to an evaluation.
    fn remote_control_eval_answer(&mut self, args: &[Value]) -> Result<(), WireError> {
        let [Value::Int(serial), Value::Str(nonce), Value::Str(value), Value::Str(output)] = args
        else {
            return Err(WireError::new(
                crate::minibuffer::BAD_INPUT,
                "remote-control-answer takes a request, its nonce, the value and the output",
            ));
        };
        let request = u64::try_from(*serial)
            .ok()
            .and_then(|s| self.remote_control.requests.get_mut(&s));
        match request.map(|r| &mut r.stage) {
            Some(Stage::Running {
                nonce: Some(expected),
                answer,
                ..
            }) if constant_time_eq(expected.as_bytes(), nonce.as_bytes()) => {
                *answer = Some(json!({"value": value, "output": output}));
                Ok(())
            }
            _ => Err(WireError::new(
                edom_protocol::error_kind::EFFECT_DENIED,
                "remote-control-answer: no evaluation waits for this answer",
            )),
        }
    }
}

pub use serde_json::{json as remote_json, Value as RemoteJson};

/// A client of the API, for tests and tools written in Rust: read the token beside the
/// socket in `dir`, send one request and return the answer line, parsed. Waits as long as
/// `timeout` for it.
pub fn remote_control_call(
    dir: &Path,
    method: &str,
    params: Json,
    timeout: Duration,
) -> Result<Json, String> {
    let token = std::fs::read_to_string(dir.join(REMOTE_CONTROL_TOKEN))
        .map_err(|e| format!("no token in {}: {e}", dir.display()))?;
    let request = json!({"id": 1, "api": REMOTE_CONTROL_API, "token": token.trim(),
                         "method": method, "params": params});
    remote_control_send(
        &dir.join(REMOTE_CONTROL_SOCKET),
        &request.to_string(),
        timeout,
    )
}

/// Send one request line, as it is, to the socket at `socket` and return the answer.
pub fn remote_control_send(socket: &Path, line: &str, timeout: Duration) -> Result<Json, String> {
    let mut stream = UnixStream::connect(socket)
        .map_err(|e| format!("cannot reach {}: {e}", socket.display()))?;
    let _ = stream.set_read_timeout(Some(timeout));
    stream
        .write_all(format!("{line}\n").as_bytes())
        .map_err(|e| format!("cannot send: {e}"))?;
    let mut answer = String::new();
    BufReader::new(stream)
        .read_line(&mut answer)
        .map_err(|e| format!("no answer: {e}"))?;
    if answer.trim().is_empty() {
        return Err("the connection was closed".to_owned());
    }
    serde_json::from_str(answer.trim()).map_err(|e| format!("bad answer {answer:?}: {e}"))
}

/// The methods `remote-control-methods` scopes (the package's `METHODS`): the others
/// (`version`, `cancel`, `unsubscribe`) are always answered.
pub const SCOPED_METHODS: [&str; 6] = ["open", "run", "keys", "query", "eval", "subscribe"];

/// The methods.
const METHODS: [&str; 9] = [
    "version",
    "query",
    "run",
    "eval",
    "keys",
    "open",
    "subscribe",
    "unsubscribe",
    "cancel",
];

/// The named queries.
const QUERIES: [&str; 9] = [
    "buffers",
    "buffer",
    "settings",
    "setting",
    "commands",
    "packages",
    "describe-key",
    "describe-command",
    "describe-setting",
];

impl Editor {
    fn remote_control_query(&self, name: &str, params: &Json) -> Answer {
        let param = |key: &str| params.get(key).and_then(Json::as_str);
        let need = |key: &str| {
            param(key).ok_or_else(|| {
                (
                    error::BAD_REQUEST.to_owned(),
                    format!("query {name} takes the string {key}"),
                )
            })
        };
        match name {
            "buffers" => {
                let current = self.current_buffer();
                let list: Vec<Json> = self
                    .buffers()
                    .into_iter()
                    .map(|id| {
                        // A page's buffer is named by its title: none for one the client
                        // may not read (spec/platform/remote-control.md#R124).
                        let readable = self.principal_may_read_buffer(REMOTE_CONTROL, id).is_ok();
                        json!({
                            "id": id,
                            "name": if readable {
                                Json::String(self.buffer_name(id).unwrap_or("").to_owned())
                            } else {
                                Json::Null
                            },
                            "file": self.buffer_file(id).map(|f| f.to_string_lossy().into_owned()),
                            "modified": self.buffer_modified(id),
                            "current": id == current,
                        })
                    })
                    .collect();
                Ok(Json::Array(list))
            }
            "buffer" => {
                let id = match param("buffer") {
                    Some(n) => self.find_buffer(n).ok_or_else(|| {
                        (
                            edom_protocol::error_kind::UNKNOWN_BUFFER.to_owned(),
                            format!("no buffer {n}"),
                        )
                    })?,
                    None => self.current_buffer(),
                };
                let buffer = self.buffer(id).ok_or_else(|| {
                    (
                        edom_protocol::error_kind::UNKNOWN_BUFFER.to_owned(),
                        "no such buffer".to_owned(),
                    )
                })?;
                // A page's reading is read under remote control's `page` grant, never a
                // private page's, as its `eval` reads it (remote-control R124,
                // browser-security R29, R54).
                self.principal_may_read_buffer(REMOTE_CONTROL, id)
                    .map_err(|e| (e.kind, e.message))?;
                // A secret being typed (a password prompt's input) is nobody's to read but
                // the prompt's (SEC-0093).
                let concealed = buffer.is_concealed();
                Ok(json!({
                    "id": id,
                    "name": self.buffer_name(id).unwrap_or(""),
                    "file": self.buffer_file(id).map(|f| f.to_string_lossy().into_owned()),
                    "modified": self.buffer_modified(id),
                    "text": if concealed { Json::Null } else { Json::String(buffer.text()) },
                    "concealed": concealed,
                    "point": if concealed { Json::Null } else { json!(buffer.point()) },
                    "point-max": if concealed { Json::Null } else { json!(buffer.len_chars()) },
                }))
            }
            "settings" => {
                let mut list: Vec<Json> = self
                    .settings()
                    .into_iter()
                    .map(|info| {
                        // What the client may not read is listed with no value (R124).
                        let readable = self
                            .principal_may_read_setting(REMOTE_CONTROL, info.spec.name)
                            .is_ok();
                        json!({
                            "name": info.spec.name,
                            "type": info.spec.kind.type_name(),
                            "value": if readable { value_to_json(&info.value) } else { Json::Null },
                            "doc": info.spec.doc,
                        })
                    })
                    .collect();
                for package in self.packages() {
                    for (key, value) in &package.settings {
                        let spec = self.package_setting_spec(&package.name, key);
                        let full = crate::package::full_setting_name(&package.name, key);
                        let readable = self
                            .principal_may_read_setting(REMOTE_CONTROL, &full)
                            .is_ok();
                        list.push(json!({
                            "name": full,
                            "type": spec.as_ref().map(|s| s.kind.type_name()),
                            "value": if readable { value_to_json(value) } else { Json::Null },
                            "doc": spec.as_ref().map(|s| s.doc),
                        }));
                    }
                }
                Ok(Json::Array(list))
            }
            "setting" => {
                let full = need("setting")?;
                self.principal_may_read_setting(REMOTE_CONTROL, full)
                    .map_err(|e| (e.kind, e.message))?;
                self.package_setting("", full)
                    .map(|v| json!({"name": full, "value": value_to_json(&v)}))
                    .ok_or_else(|| (error::BAD_REQUEST.to_owned(), format!("no setting {full}")))
            }
            "commands" => Ok(Json::Array(
                self.commands()
                    .into_iter()
                    .map(|spec| {
                        json!({
                            "name": spec.name,
                            "effect": spec.effect.to_string(),
                            "doc": spec.doc,
                            "package": self.command_package(&spec.name),
                        })
                    })
                    .collect(),
            )),
            "packages" => Ok(Json::Array(
                self.packages()
                    .into_iter()
                    .map(|p| {
                        json!({
                            "name": p.name,
                            "kind": p.kind.as_str(),
                            "version": p.version,
                            "summary": p.summary,
                            "enabled": p.enabled,
                            "error": p.error,
                        })
                    })
                    .collect(),
            )),
            "describe-key" => {
                let text = need("key")?;
                let key: KeySeq = text.trim().parse().map_err(|e| {
                    (
                        error::BAD_REQUEST.to_owned(),
                        format!("{text:?} is not a key: {e}"),
                    )
                })?;
                Ok(match self.describe_key(&key) {
                    Some(d) => json!({
                        "key": d.key.to_string(),
                        "command": d.command,
                        "layer": d.layer,
                        "effect": d.spec.as_ref().map(|s| s.effect.to_string()),
                        "doc": d.spec.as_ref().map(|s| s.doc.clone()),
                        "source": d.spec.as_ref().map(|s| s.source.to_string()),
                        "package": d.package,
                        "text": d.to_string(),
                    }),
                    None => Json::Null,
                })
            }
            "describe-command" => {
                let name = need("command")?;
                let spec = self.command(name).ok_or_else(|| {
                    (
                        edom_protocol::error_kind::UNKNOWN_COMMAND.to_owned(),
                        format!("no command {name}"),
                    )
                })?;
                Ok(json!({
                    "name": spec.name,
                    "effect": spec.effect.to_string(),
                    "doc": spec.doc,
                    "source": spec.source.to_string(),
                    "package": self.command_package(name),
                    "keys": self.where_is(name).into_iter()
                        .map(|(layer, key)| json!({"layer": layer, "key": key.to_string()}))
                        .collect::<Vec<_>>(),
                }))
            }
            "describe-setting" => {
                let name = need("setting")?;
                self.principal_may_read_setting(REMOTE_CONTROL, name)
                    .map_err(|e| (e.kind, e.message))?;
                self.describe_setting_page(name)
                    .map(|page| json!({"name": name, "text": page.text()}))
                    .ok_or_else(|| (error::BAD_REQUEST.to_owned(), format!("no setting {name}")))
            }
            other => refusal(
                error::UNKNOWN_QUERY,
                format!("no query {other}: {}", QUERIES.join(", ")),
            ),
        }
    }
}

pub(crate) fn install(ed: &mut Editor) {
    // Its own plumbing takes code and answers for evaluations: never run for a client.
    ed.mark_evaluates(REMOTE_EVAL);
    ed.mark_evaluates(REMOTE_ANSWER);
    ed.define_command(
        crate::command::Command::new(
            REMOTE_ANSWER,
            Effect::Pure,
            "The Lisp half of remote control's eval method answers with this: the request, \
             its nonce, the value printed and what the code printed. Not run by itself.",
            here!(),
        )
        .run(|ed, inv| ed.remote_control_eval_answer(&inv.args)),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A client's path or command with a line break writes one log line, not two, and the
    /// question is cut.
    // spec: platform/remote-control#R105, platform/remote-control#R106
    #[test]
    fn the_clients_text_is_one_line_and_cut() {
        let forged = "/tmp/x\n2026-11-21 10:00:00  run     kill-emacs  => ok\u{202E}";
        let clean = one_line(forged);
        assert!(
            !clean.contains('\n') && !clean.contains('\u{202E}'),
            "{clean:?}"
        );
        assert_eq!(clean.matches('\u{FFFD}').count(), 2);
        for c in [
            '\r', '\u{85}', '\u{2028}', '\u{2029}', '\u{200F}', '\u{2066}', '\u{1b}',
        ] {
            assert_eq!(one_line(&c.to_string()), "\u{FFFD}", "{c:?}");
        }
        let long = one_line_cut(&"a".repeat(500), 200);
        assert_eq!(long.chars().count(), 203);
        assert!(long.ends_with("..."));
        let mut ed = Editor::new();
        ed.remote_control_log("open", forged, "ok\nforged");
        assert_eq!(ed.remote_control_log_text().lines().count(), 1);
    }

    // spec: platform/remote-control#R5
    #[test]
    fn tokens_compare_whole_and_differ() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
        let (a, b) = (new_token().unwrap(), new_token().unwrap());
        assert_eq!(a.len(), 64);
        assert_ne!(a, b);
    }

    // spec: platform/remote-control#R12, platform/remote-control#R13, platform/remote-control#R27
    // spec: platform/remote-control#R32
    #[test]
    fn requests_need_the_token_and_name_a_method() {
        let token = "t0k";
        let (_, answer, close) =
            parse_request(r#"{"id":1,"method":"version"}"#, token).unwrap_err();
        assert!(close);
        assert_eq!(answer.unwrap_err().0, error::UNAUTHORIZED);
        let (_, answer, close) =
            parse_request(r#"{"id":1,"token":"bad","method":"version"}"#, token).unwrap_err();
        assert!(close);
        assert_eq!(answer.unwrap_err().0, error::UNAUTHORIZED);
        let (id, method) =
            parse_request(r#"{"id":7,"token":"t0k","method":"version"}"#, token).unwrap();
        assert_eq!(id, json!(7));
        assert!(matches!(method, Method::Version));
        let (_, answer, close) =
            parse_request(r#"{"token":"t0k","method":"frob"}"#, token).unwrap_err();
        assert!(!close);
        assert_eq!(answer.unwrap_err().0, error::UNKNOWN_METHOD);
        // Versions 1 to 4 are spoken; a later one is refused, saying which are.
        for api in [1, 2, 3, 4] {
            let line = format!(r#"{{"token":"t0k","api":{api},"method":"version"}}"#);
            assert!(parse_request(&line, token).is_ok(), "api {api}");
        }
        let (_, answer, _) =
            parse_request(r#"{"token":"t0k","api":5,"method":"version"}"#, token).unwrap_err();
        let (kind, message) = answer.unwrap_err();
        assert_eq!(kind, error::UNSUPPORTED_API);
        assert!(message.contains("1 to 4"), "{message}");
        let (_, method) = parse_request(
            r#"{"token":"t0k","method":"run","params":{"command":"x","args":[1,"a",[true]]}}"#,
            token,
        )
        .unwrap();
        let Method::Run { args, .. } = method else {
            panic!()
        };
        assert_eq!(
            args,
            [
                Value::Int(1),
                Value::Str("a".into()),
                Value::List(vec![Value::Bool(true)])
            ]
        );
        let (_, answer, _) = parse_request(
            r#"{"token":"t0k","method":"keys","params":{"keys":"C-"}}"#,
            token,
        )
        .unwrap_err();
        assert_eq!(answer.unwrap_err().0, error::BAD_REQUEST);
    }

    // spec: platform/remote-control#R44
    #[test]
    #[allow(clippy::result_large_err)]
    fn open_takes_an_absolute_path_or_one_relative_to_cwd() {
        let open = |params: &str| {
            parse_request(
                &format!(r#"{{"token":"t","method":"open","params":{params}}}"#),
                "t",
            )
        };
        let Ok((_, Method::Open { path, line, column })) =
            open(r#"{"path":"/a/b/../c.rs","line":3,"column":2}"#)
        else {
            panic!()
        };
        assert_eq!(path, PathBuf::from("/a/c.rs"));
        assert_eq!((line, column), (Some(3), Some(2)));
        let Ok((_, Method::Open { path, line, .. })) = open(r#"{"path":"src/x.rs","cwd":"/work"}"#)
        else {
            panic!()
        };
        assert_eq!(path, PathBuf::from("/work/src/x.rs"));
        assert_eq!(line, None);
        for bad in [
            r#"{"path":"src/x.rs"}"#,
            r#"{"path":"src/x.rs","cwd":"rel"}"#,
            r#"{"path":""}"#,
            r#"{}"#,
            r#"{"path":"/x","line":0}"#,
            r#"{"path":"/x","line":"3"}"#,
            r#"{"path":"/x","column":2}"#,
        ] {
            let (_, answer, close) = open(bad).unwrap_err();
            assert!(!close);
            assert_eq!(answer.unwrap_err().0, error::BAD_REQUEST, "{bad}");
        }
        // The log says which file: the owner wants to see it.
        let (_, method) = open(r#"{"path":"/a/c.rs","line":3}"#).unwrap();
        assert_eq!(method.summary(), "/a/c.rs:3");
        assert_eq!(method.name(), "open");
    }

    // spec: platform/remote-control#R23
    #[test]
    fn a_failure_while_reads_are_off_says_only_its_kind() {
        let (kind, message) = plain_failure("search-failed");
        assert_eq!(kind, "search-failed");
        assert!(message.contains("(search-failed)"), "{message}");
        // A kind is the raising code's choice: one that is not a kind's shape is not sent.
        let long = "x".repeat(41);
        for odd in ["", "has space", "Secret", long.as_str(), "a\"b"] {
            assert_eq!(plain_failure(odd).0, "error", "{odd:?}");
        }
    }

    // spec: platform/remote-control#R8
    #[test]
    fn only_the_same_user_is_served() {
        assert!(peer_verdict(Ok(501), 501).is_ok());
        let other = peer_verdict(Ok(502), 501).unwrap_err();
        assert!(other.contains("user 502"), "{other}");
        let unknown = peer_verdict(Err(std::io::Error::other("no peer")), 501).unwrap_err();
        assert!(unknown.contains("could not be found out"), "{unknown}");
    }

    // spec: platform/remote-control#R51, platform/remote-control#R52, platform/remote-control#R58
    // spec: platform/remote-control#R59, platform/remote-control#R60
    #[test]
    fn subscriptions_and_cancels_parse() {
        let token = "t0k";
        let (_, method) = parse_request(
            r#"{"token":"t0k","method":"subscribe","params":{"events":["message","prompt"]}}"#,
            token,
        )
        .unwrap();
        let Method::Subscribe { events } = method else {
            panic!()
        };
        assert_eq!(events, [EventKind::Message, EventKind::Prompt]);
        let (_, method) = parse_request(r#"{"token":"t0k","method":"subscribe"}"#, token).unwrap();
        assert!(matches!(method, Method::Subscribe { events } if events.len() == 5));
        let (_, answer, _) = parse_request(
            r#"{"token":"t0k","id":4,"method":"subscribe","params":{"events":["frob"]}}"#,
            token,
        )
        .unwrap_err();
        assert_eq!(answer.unwrap_err().0, error::UNKNOWN_EVENT);
        let (_, method) = parse_request(
            r#"{"token":"t0k","method":"cancel","params":{"id":7}}"#,
            token,
        )
        .unwrap();
        assert!(matches!(method, Method::Cancel { id } if id == json!(7)));
        let (_, method) =
            parse_request(r#"{"token":"t0k","method":"unsubscribe"}"#, token).unwrap();
        assert!(matches!(method, Method::Unsubscribe { events: None }));
    }

    // spec: platform/remote-control#R56, platform/remote-control#R57
    #[test]
    fn a_slow_client_loses_events_not_answers_and_is_told() {
        let outbox = Outbox::default();
        for n in 0..REMOTE_EVENT_QUEUE + 10 {
            outbox.event(json!({"event": "message", "data": {"n": n}}));
        }
        outbox.pending.store(1, Ordering::SeqCst);
        outbox.answer(json!({"id": 1, "ok": true}));
        outbox.finish();
        // The answer first, then the events that fit, then how many were dropped.
        assert_eq!(outbox.next(), Some(json!({"id": 1, "ok": true})));
        assert_eq!(outbox.pending.load(Ordering::SeqCst), 0);
        let first = outbox.next().unwrap();
        assert_eq!(first["data"]["n"], json!(0));
        // Numbered from 1, the dropped ones too: the notice says the last.
        assert_eq!(first["seq"], json!(1));
        let mut events = 1;
        let mut dropped = None;
        while let Some(line) = outbox.next() {
            if line["event"] == json!("dropped") {
                dropped = Some(line["data"]["count"].clone());
                assert_eq!(line["data"]["last"], json!(REMOTE_EVENT_QUEUE + 10));
            } else {
                events += 1;
            }
        }
        assert_eq!(events, REMOTE_EVENT_QUEUE);
        assert_eq!(dropped, Some(json!(10)));
    }

    /// An event queued before an `unsubscribe` of its kind is not written after the answer:
    /// answers go first, so it would otherwise reach the client once it is unsubscribed.
    // spec: platform/remote-control#R52
    #[test]
    fn an_unsubscribe_takes_its_kinds_queued_events_with_it() {
        let outbox = Outbox::default();
        outbox.event(json!({"event": "message", "data": {"message": "Quit"}}));
        outbox.event(json!({"event": "prompt", "data": {"open": false}}));
        outbox.event(json!({"event": "command", "data": {"command": "keyboard-quit"}}));
        // `unsubscribe` of message and prompt: command stays subscribed.
        outbox.forget_events(|kind| kind == "message" || kind == "prompt");
        outbox.pending.store(1, Ordering::SeqCst);
        outbox.answer(json!({"id": 2, "ok": {"events": ["command"]}}));
        outbox.finish();
        assert_eq!(
            outbox.next(),
            Some(json!({"id": 2, "ok": {"events": ["command"]}}))
        );
        let rest: Vec<Json> = std::iter::from_fn(|| outbox.next()).collect();
        assert_eq!(rest.len(), 1, "{rest:?}");
        assert_eq!(rest[0]["event"], json!("command"));
    }

    /// Remote control's `command` grant is a handle on the owner's command as the file that
    /// defined it at its first use: another file's definition of the name is not what the
    /// owner allowed (spec/platform/remote-control.md#R127, D39).
    // spec: platform/remote-control#R127
    #[test]
    fn remote_controls_command_grant_is_a_handle_on_its_definition() {
        let mut ed = Editor::new();
        ed.set_owner_packages(["a.rkt".to_owned(), "b.rkt".to_owned()]);
        let define = |ed: &mut Editor, file: &str| {
            ed.define_lisp_command(
                crate::command::CommandSpec {
                    name: "owner-cmd".into(),
                    effect: Effect::External,
                    doc: String::new(),
                    source: crate::SourceLoc {
                        file: file.into(),
                        line: 1,
                    },
                },
                file.into(),
            );
        };
        define(&mut ed, "a.rkt");
        ed.grant(
            Grant::new(REMOTE_CONTROL, GrantKind::Command, "owner-cmd"),
            true,
        );
        assert!(ed.remote_control_may_run_more("owner-cmd"));
        define(&mut ed, "b.rkt");
        assert!(
            !ed.remote_control_may_run_more("owner-cmd"),
            "another file's command ran under the grant for a.rkt's"
        );
    }
}
