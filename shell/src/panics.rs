//! Panics: where they are logged, and how the event loop keeps going after one (SHELL-0001,
//! SHELL-0002). The same file is the shell's log (spec/shell/app.md#R120): every line the
//! shell says (`say!`) is appended to it with its time in UTC, addresses replaced by
//! `<url>`, so that an app started from the Dock, whose standard error goes nowhere, still
//! leaves a record; and the site data's seals and restores are written there.
//!
//! - **The log.** [`install`] sets a panic hook that appends each panic to
//!   `~/Library/Logs/edom/edom-shell.log` ([`log_path`]). A Finder-started app's standard
//!   error goes nowhere, so the message would otherwise be lost. The first panic at a place
//!   (the site the event loop was in, and the line that panicked) gets a backtrace; a panic
//!   that repeats gets one line, then one line in a hundred. The file is kept under
//!   [`LOG_LIMIT`]: past it, it becomes `edom-shell.log.1` and a new one starts. A panic
//!   inside a guarded site is written by a thread of its own, so the main thread only
//!   formats a line; one outside (which may be about to end the process) is written at once.
//! - **The guard.** [`Guard`] counts the panics the event loop caught, by site. After
//!   [`DEGRADED_AFTER`] of them within [`DEGRADED_WINDOW`] it says to go into degraded mode:
//!   the window then shows a plain notice and offers to save every buffer and restart.

use std::backtrace::Backtrace;
use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// The log file is turned over once it would grow past this many bytes.
pub const LOG_LIMIT: u64 = 1024 * 1024;

/// How many panics within [`DEGRADED_WINDOW`] put the window in degraded mode.
pub const DEGRADED_AFTER: usize = 5;

/// See [`DEGRADED_AFTER`].
pub const DEGRADED_WINDOW: Duration = Duration::from_secs(10);

/// How many panics of one place are logged one line each; after that one in this many.
const LINES_PER_PLACE: u64 = 100;

/// How many log records wait for the writer before more are dropped (and counted).
const QUEUE: usize = 256;

/// The most text a panic record holds before its backtrace (R71).
pub const RECORD_TEXT_LIMIT: usize = 64 * 1024;

/// The most places whose panics are counted apart; further ones share [`OTHER_PLACE`].
pub const PLACES_LIMIT: usize = 4096;

/// The place panics past [`PLACES_LIMIT`] places are counted under.
const OTHER_PLACE: &str = "other";

/// Where panics are written: `~/Library/Logs/edom/edom-shell.log`, or without an absolute
/// `HOME` in the per-user temporary directory; `None` when there is neither (R69, R70).
pub fn log_path() -> Option<PathBuf> {
    log_path_from(
        std::env::var_os("HOME").as_deref(),
        std::env::var_os("TMPDIR").as_deref(),
    )
}

// See spec/shell/app#R69.
// See spec/shell/app#R70.
/// [`log_path`] for these values of `HOME` and `TMPDIR`. A `HOME` that is unset, empty or
/// relative gives no log under it; `TMPDIR` is used only when it is absolute, a directory
/// (not a link), the user's own and closed to others: never a shared `/tmp`.
pub fn log_path_from(
    home: Option<&std::ffi::OsStr>,
    tmpdir: Option<&std::ffi::OsStr>,
) -> Option<PathBuf> {
    if let Some(home) = home.map(Path::new).filter(|home| home.is_absolute()) {
        return Some(home.join("Library/Logs/edom/edom-shell.log"));
    }
    let tmp = tmpdir.map(Path::new).filter(|tmp| tmp.is_absolute())?;
    petra::edom_terminal::ptyd::check_private(tmp).ok()?;
    Some(tmp.join("edom-logs/edom-shell.log"))
}

// ----- sites ---------------------------------------------------------------------------------

/// A place in the event loop that catches panics: what was being handled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Site {
    /// Opening the window and setting up (`resumed`).
    Start,
    /// Restoring the session.
    Restore,
    /// The clock: timers, the which-key panel, the web views' saves (`new_events`).
    Tick,
    /// Saving the session while idle.
    SessionSave,
    /// Auto-saving buffers.
    AutoSave,
    /// A held key's repeat.
    KeyRepeat,
    /// A test script's steps.
    Script,
    /// A key.
    Key,
    /// Drawing a frame.
    Redraw,
    /// A click, the pointer, the wheel.
    Pointer,
    /// Any other window event.
    Window,
    /// The Lisp runtime's messages, web views' reports, open requests.
    Wake,
    /// Before the loop sleeps: frames opened and closed.
    AboutToWait,
    /// The loop ends.
    Exiting,
    /// Saving at quit.
    Quit,
}

impl Site {
    /// Its name, for the log and the echo area.
    pub fn name(self) -> &'static str {
        match self {
            Site::Start => "start",
            Site::Restore => "session restore",
            Site::Tick => "timer",
            Site::SessionSave => "session save",
            Site::AutoSave => "auto-save",
            Site::KeyRepeat => "key repeat",
            Site::Script => "script",
            Site::Key => "key",
            Site::Redraw => "redraw",
            Site::Pointer => "pointer",
            Site::Window => "window event",
            Site::Wake => "background message",
            Site::AboutToWait => "frame update",
            Site::Exiting => "exit",
            Site::Quit => "quit",
        }
    }
}

thread_local! {
    /// The guarded site this thread is in, for the hook.
    static SITE: Cell<Option<&'static str>> = const { Cell::new(None) };
}

/// While it lives, panics on this thread are said to be in `site` and caught.
pub struct InSite(Option<&'static str>);

impl InSite {
    pub fn enter(site: Site) -> InSite {
        InSite(SITE.with(|s| s.replace(Some(site.name()))))
    }
}

impl Drop for InSite {
    fn drop(&mut self) {
        SITE.with(|s| s.set(self.0));
    }
}

// ----- the hook ------------------------------------------------------------------------------

/// How a place has panicked so far, for the hook: how many times. At most
/// [`PLACES_LIMIT`] places are kept apart (R71).
#[derive(Default)]
struct Places(HashMap<String, u64>);

impl Places {
    // See spec/shell/app#R71.
    /// Count a panic at `place`: how many there have been there, this one included. Past
    /// [`PLACES_LIMIT`] places, a new one is counted under `other`.
    fn count(&mut self, place: &str) -> u64 {
        let key = if self.0.contains_key(place) || self.0.len() < PLACES_LIMIT {
            place
        } else {
            OTHER_PLACE
        };
        let n = self.0.entry(key.to_owned()).or_insert(0);
        *n = n.saturating_add(1);
        *n
    }
}

// See spec/shell/app#R71.
/// `text` cut to at most `limit` bytes at a character boundary, ending `...` when cut.
pub fn cut_record_text(mut text: String, limit: usize) -> String {
    if text.len() <= limit {
        return text;
    }
    let mut end = limit.saturating_sub(4);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text.push_str("...\n");
    text
}

/// The most characters of a panic's message a record keeps (R124).
pub const MESSAGE_CHARS: usize = 200;

/// What stands in a record for text a panic's message quoted (R124).
const HIDDEN: &str = "<hidden>";

/// Words in backquotes that Rust's own messages use and that are code, not the owner's
/// text: kept as they are.
const CODE_WORDS: [&str; 8] = [
    "Result::unwrap()",
    "Option::unwrap()",
    "Result::expect()",
    "Option::expect()",
    "Err",
    "None",
    "Ok",
    "left == right",
];

// See spec/shell/app#R124.
/// What a panic record keeps of a panic's `message`: its first line only, the text in
/// double quotes, backquotes (other than [`CODE_WORDS`]) and a character's single quotes
/// replaced by `<hidden>` (the `Debug` form of a value, a string sliced off a character
/// boundary), and at most [`MESSAGE_CHARS`] characters of the rest, ending `...` when cut.
/// A panic's message can quote a buffer's line, a secret prompt's input or a file's bytes;
/// the site, the place and the backtrace say where it was.
pub fn record_message(message: &str) -> String {
    let line: Vec<char> = message.lines().next().unwrap_or("").chars().collect();
    let mut out = String::new();
    // Rust's own words in backquotes come first, in its own messages (`called
    // `Result::unwrap()` on an `Err` value`, `assertion `left == right` failed`); after any
    // other backquote everything is hidden to the line's last one: a string Rust quoted in
    // backquotes is not escaped, and a page's title with backquotes of its own would
    // otherwise end the quote and show what follows (browser-security R95).
    let mut code = message.starts_with("called `") || message.starts_with("assertion `");
    let mut i = 0;
    while i < line.len() {
        let c = line[i];
        match c {
            '`' if !(code
                && line[i + 1..]
                    .iter()
                    .position(|d| *d == '`')
                    .is_some_and(|n| {
                        CODE_WORDS
                            .contains(&line[i + 1..i + 1 + n].iter().collect::<String>().as_str())
                    })) =>
            {
                code = false;
                out.push('`');
                out.push_str(HIDDEN);
                match line
                    .iter()
                    .rposition(|d| *d == '`')
                    .filter(|last| *last > i)
                {
                    Some(last) => {
                        out.push('`');
                        i = last + 1;
                    }
                    None => i = line.len(),
                }
            }
            '"' | '`' => {
                // To the closing quote (a backslash escapes one in a `Debug` string), or to
                // the end of the line when there is none.
                let mut end = None;
                let mut at = i + 1;
                while at < line.len() {
                    if line[at] == '\\' && c == '"' {
                        at += 2;
                        continue;
                    }
                    if line[at] == c {
                        end = Some(at);
                        break;
                    }
                    at += 1;
                }
                let inside: String = line[i + 1..end.unwrap_or(line.len()).min(line.len())]
                    .iter()
                    .collect();
                out.push(c);
                if c == '`' && end.is_some() && CODE_WORDS.contains(&inside.as_str()) {
                    out.push_str(&inside);
                } else {
                    out.push_str(HIDDEN);
                }
                match end {
                    Some(end) => {
                        out.push(c);
                        i = end + 1;
                    }
                    None => i = line.len(),
                }
            }
            // A character as `Debug` writes it ('x', '\n', '\u{1f600}'); an apostrophe in a
            // word ("can't") is followed by no such closing quote.
            '\'' => {
                let close = line[i + 1..]
                    .iter()
                    .take(12)
                    .position(|d| *d == '\'')
                    .filter(|n| *n > 0)
                    .filter(|n| !line[i + 1..i + 1 + n].iter().any(|d| d.is_whitespace()));
                match close {
                    Some(n) => {
                        out.push('\'');
                        out.push_str(HIDDEN);
                        out.push('\'');
                        i += n + 2;
                    }
                    None => {
                        out.push('\'');
                        i += 1;
                    }
                }
            }
            _ => {
                out.push(c);
                i += 1;
            }
        }
    }
    if out.chars().count() > MESSAGE_CHARS {
        out = out.chars().take(MESSAGE_CHARS - 3).collect();
        out.push_str("...");
    }
    out
}

/// Whether the `n`th panic of a place is logged: the first hundred, then one in a hundred.
pub fn logs_panic(n: u64) -> bool {
    n <= LINES_PER_PLACE || n.is_multiple_of(LINES_PER_PLACE)
}

/// A panic as the writer gets it. The backtrace is resolved to text there, off the thread
/// that panicked.
struct Record {
    text: String,
    backtrace: Option<Backtrace>,
}

impl Record {
    fn render(self, dropped: u64) -> String {
        let mut text = self.text;
        if dropped > 0 {
            text.push_str(&format!(
                "({dropped} panic records before this one were dropped: too many at once)\n"
            ));
        }
        if let Some(backtrace) = self.backtrace {
            text.push_str(&format!("{backtrace}\n"));
        }
        text
    }
}

/// The log file and how large it is; no path is no log this run (R70).
struct Log {
    path: Option<PathBuf>,
    size: Option<u64>,
}

impl Log {
    fn new(path: Option<PathBuf>) -> Log {
        if path.is_none() {
            crate::lost_state(
                "panic-log",
                "edom-shell: panics are not logged this run: no absolute HOME and no private \
                 TMPDIR"
                    .to_owned(),
                "Panics are not logged this run: no absolute HOME and no private TMPDIR".to_owned(),
            );
        }
        Log { path, size: None }
    }

    /// Append `text`, turning the file over first if it would pass [`LOG_LIMIT`]. A log
    /// that is not a private file of the user's means no log for the rest of the run,
    /// said once.
    fn append(&mut self, text: &str) {
        let Some(path) = self.path.as_ref() else {
            return;
        };
        if let Err(error) = append_capped(path, &mut self.size, text.as_bytes(), LOG_LIMIT) {
            if error.kind() == std::io::ErrorKind::PermissionDenied {
                crate::lost_state(
                    "panic-log",
                    format!("edom-shell: panics are not logged this run: {error}"),
                    format!("Panics are not logged this run: {error}"),
                );
                self.path = None;
            }
        }
    }
}

/// `O_NOFOLLOW`: an open that fails rather than follow a link at the last component.
#[cfg(target_os = "macos")]
pub(crate) const O_NOFOLLOW: i32 = 0x0100;
#[cfg(target_os = "linux")]
pub(crate) const O_NOFOLLOW: i32 = 0o400000;
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) const O_NOFOLLOW: i32 = 0;

/// `ELOOP` (macOS, Linux): what an open with [`O_NOFOLLOW`] of a link fails with.
pub(crate) const ELOOP: [i32; 2] = [62, 40];

fn not_private(path: &Path, why: &str) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        format!("{} is {why}", path.display()),
    )
}

// See spec/shell/app#R70.
/// The log's directory: made with mode 0700 if missing, and used only when it is a
/// directory (not a link) of the user's; one of the user's that others may enter is
/// closed to them.
fn private_log_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let meta = std::fs::symlink_metadata(dir)?;
    if !meta.file_type().is_dir() {
        return Err(not_private(dir, "not a directory"));
    }
    if meta.uid() != petra::edom_terminal::current_uid() {
        return Err(not_private(dir, "another user's"));
    }
    if meta.mode() & 0o077 != 0 {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

// See spec/shell/app#R70.
/// Open the log for appending: created with mode 0600, never through a link, and only a
/// regular file of the user's.
fn open_log(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(O_NOFOLLOW)
        .open(path)
        .map_err(|error| match error.raw_os_error() {
            Some(code) if ELOOP.contains(&code) => not_private(path, "a link"),
            _ => error,
        })?;
    let meta = file.metadata()?;
    if !meta.file_type().is_file() {
        return Err(not_private(path, "not a regular file"));
    }
    if meta.uid() != petra::edom_terminal::current_uid() {
        return Err(not_private(path, "another user's"));
    }
    // A log an older edom made readable by others is closed to them.
    if meta.mode() & 0o077 != 0 {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(file)
}

/// Append `bytes` to the file at `path`, whose size is `size` if known, so that it stays
/// under `limit`: when it would pass it, it is renamed to `<path>.1` (replacing an older
/// one) and a new file is started. A record larger than `limit` is cut. The directory and
/// the file are the user's alone (R70): a link, another user's file or one that is not a
/// regular file is an error of kind `PermissionDenied`, and nothing is written.
pub fn append_capped(
    path: &Path,
    size: &mut Option<u64>,
    bytes: &[u8],
    limit: u64,
) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        private_log_dir(dir)?;
    }
    let bytes = &bytes[..bytes
        .len()
        .min(usize::try_from(limit).unwrap_or(usize::MAX))];
    let mut file = open_log(path)?;
    let mut now = match *size {
        Some(size) => size,
        None => file.metadata().map_or(0, |m| m.len()),
    };
    if now > 0 && now.saturating_add(bytes.len() as u64) > limit {
        // What was opened is the user's own regular file: that is what is turned over.
        drop(file);
        let mut old = path.as_os_str().to_owned();
        old.push(".1");
        let old = PathBuf::from(old);
        std::fs::rename(path, &old)?;
        // An older edom's log may have been readable by others: the old one is closed too.
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o600));
        }
        now = 0;
        file = open_log(path)?;
    }
    file.write_all(bytes)?;
    *size = Some(now + bytes.len() as u64);
    Ok(())
}

/// The writer thread's end, and what the hook shares with it.
struct Shared {
    places: Mutex<Places>,
    log: Mutex<Log>,
    queue: SyncSender<Record>,
    dropped: std::sync::atomic::AtomicU64,
}

static SHARED: OnceLock<Shared> = OnceLock::new();

/// Write every panic to [`log_path`] (as the module says), then let the default hook report
/// it on standard error, once per place.
pub fn install() {
    install_at(log_path());
}

/// [`install`], with the log at `path` (none: panics are not logged).
pub fn install_at(path: Option<PathBuf>) {
    let (queue, records) = sync_channel::<Record>(QUEUE);
    SHARED.get_or_init(|| Shared {
        places: Mutex::new(Places::default()),
        log: Mutex::new(Log::new(path)),
        queue,
        dropped: std::sync::atomic::AtomicU64::new(0),
    });
    let _ = std::thread::Builder::new()
        .name("edom-panic-log".to_owned())
        .spawn(move || {
            while let Ok(record) = records.recv() {
                let Some(shared) = SHARED.get() else { break };
                let dropped = shared.dropped.swap(0, std::sync::atomic::Ordering::Relaxed);
                let text = record.render(dropped);
                if let Ok(mut log) = shared.log.lock() {
                    log.append(&text);
                }
            }
        });
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let site = SITE.with(Cell::get);
        let thread = std::thread::current();
        let thread = thread.name().unwrap_or("?").to_owned();
        let place = format!(
            "{} at {}",
            site.map_or(thread.as_str(), |site| site),
            info.location()
                .map_or_else(|| "?".to_owned(), ToString::to_string)
        );
        let Some(shared) = SHARED.get() else {
            default(info);
            return;
        };
        let n = shared.places.lock().map_or(1, |mut p| p.count(&place));
        if !logs_panic(n) {
            return;
        }
        let when = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        // Not `{info}` whole: what a panic quotes can be the owner's text (R124), and no
        // address either (browser-security R73).
        let payload = info.payload();
        let message = payload
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
            .unwrap_or("(a panic with no message)");
        let text = record_text(when, &thread, &place, &record_message(message));
        let mut text = cut_record_text(text, RECORD_TEXT_LIMIT);
        if n > 1 {
            text.push_str(&format!(
                "(panic {n} there; the backtrace is with the first)\n"
            ));
        }
        let record = Record {
            text,
            backtrace: (n == 1).then(Backtrace::force_capture),
        };
        match site {
            // Caught by the event loop: written by the writer, the main thread goes on.
            Some(_) => match shared.queue.try_send(record) {
                Ok(()) => {}
                Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => {
                    shared
                        .dropped
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
            },
            // Perhaps the last thing the process does: written now.
            None => {
                let text = record.render(0);
                if let Ok(mut log) = shared.log.lock() {
                    log.append(&text);
                }
            }
        }
        if n == 1 {
            default(info);
        }
    }));
}

// ----- the guard -----------------------------------------------------------------------------

/// What the event loop should do after a panic it caught.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Say so and go on.
    GoOn,
    /// This panic made too many in a short time: go into degraded mode.
    Degrade,
}

/// The panics the event loop caught: how many at each site, and lately.
#[derive(Debug, Default)]
pub struct Guard {
    counts: HashMap<Site, u64>,
    recent: VecDeque<Instant>,
    degraded: bool,
}

impl Guard {
    /// A panic at `site`, caught at `now`.
    pub fn caught(&mut self, site: Site, now: Instant) -> Verdict {
        *self.counts.entry(site).or_insert(0) += 1;
        self.recent.push_back(now);
        while self
            .recent
            .front()
            .is_some_and(|at| now.saturating_duration_since(*at) > DEGRADED_WINDOW)
        {
            self.recent.pop_front();
        }
        if !self.degraded && self.recent.len() >= DEGRADED_AFTER {
            self.degraded = true;
            return Verdict::Degrade;
        }
        Verdict::GoOn
    }

    /// How many panics were caught at `site`.
    pub fn count(&self, site: Site) -> u64 {
        self.counts.get(&site).copied().unwrap_or(0)
    }

    /// How many panics were caught in all.
    pub fn total(&self) -> u64 {
        self.counts.values().sum()
    }

    pub fn degraded(&self) -> bool {
        self.degraded
    }

    /// The owner chose to go on: out of degraded mode, with the recent panics forgotten.
    pub fn go_on(&mut self) {
        self.degraded = false;
        self.recent.clear();
    }
}

/// How often one message of [`Said`] is said again.
pub const SAID_EVERY: Duration = Duration::from_secs(60);

/// The most distinct messages [`Said`] remembers; past it the oldest is forgotten.
const SAID_LIMIT: usize = 64;

// See spec/shell/app#R76.
/// Errors said on standard error once per distinct message per minute, so that a frame
/// that fails at every turn of the loop does not fill it.
#[derive(Debug, Default)]
pub struct Said {
    last: VecDeque<(String, Instant)>,
}

impl Said {
    /// Whether `message` is to be said at `now`: the first time, and again a minute after
    /// it last was.
    pub fn say(&mut self, message: &str, now: Instant) -> bool {
        if let Some(at) = self.last.iter_mut().find(|(m, _)| m == message) {
            if now.saturating_duration_since(at.1) < SAID_EVERY {
                return false;
            }
            at.1 = now;
            return true;
        }
        if self.last.len() >= SAID_LIMIT {
            self.last.pop_front();
        }
        self.last.push_back((message.to_owned(), now));
        true
    }
}

/// Write `text` to the panic log as a record of an error caught at `site` that was not a
/// panic (a frame that could not be drawn), through the writer thread.
pub fn log_error(site: Site, text: &str) {
    let Some(shared) = SHARED.get() else {
        return;
    };
    let when = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let text = cut_record_text(
        format!(
            "--- error at unix time {when}, in {}\n{text}\n",
            site.name()
        ),
        RECORD_TEXT_LIMIT,
    );
    let record = Record {
        text,
        backtrace: None,
    };
    if shared.queue.try_send(record).is_err() {
        shared
            .dropped
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// `secs` since the Unix epoch as a UTC time: `2026-11-24T09:05:03Z`.
pub fn utc(secs: u64) -> String {
    petra::edom_core::time::utc_date_time(i64::try_from(secs).unwrap_or(i64::MAX))
}

/// The time now in UTC, as [`utc`] writes it.
pub fn utc_now() -> String {
    utc(std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs()))
}

/// `line` with every address (`scheme://...`, `data:`, `blob:`, up to the next blank)
/// replaced by `<url>`, wherever it starts in a word (after `=`, `:`, `(`, a quote) and
/// after any blank: what the shell says may name a page, and the log keeps no browsing
/// (spec/shell/app.md#R120, #R123).
/// The first lines of a panic's record: when, where, and what the panic said, without the
/// addresses in it, as every other line of the log (a panic's message may quote a page's
/// URL or text; spec/web/browser-security.md#R73).
fn record_text(when: u64, thread: &str, place: &str, said: &str) -> String {
    let said = said
        .lines()
        .map(without_urls)
        .collect::<Vec<_>>()
        .join("\n");
    format!("--- panic at unix time {when} on thread {thread}, in {place}\n{said}\n")
}

pub fn without_urls(line: &str) -> String {
    let scheme_char = |c: char| c.is_ascii_alphanumeric() || "+.-".contains(c);
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    loop {
        // The first address left: where its scheme starts.
        let mut found: Option<usize> = None;
        let mut search = 0;
        while let Some(at) = rest[search..].find("://").map(|at| at + search) {
            let start = rest[..at]
                .char_indices()
                .rev()
                .take_while(|(_, c)| scheme_char(*c))
                .last()
                .map_or(at, |(i, _)| i);
            // A scheme begins with a letter (`a1+b://`, not `://` alone or `9://`).
            let start = rest[start..at]
                .char_indices()
                .find(|(_, c)| c.is_ascii_alphabetic())
                .map(|(i, _)| start + i);
            if let Some(start) = start {
                found = Some(start);
                break;
            }
            search = at + 3;
        }
        for marker in ["data:", "blob:"] {
            if let Some(at) = rest.find(marker) {
                let word_start =
                    at == 0 || !rest[..at].ends_with(|c: char| c.is_ascii_alphanumeric());
                if word_start && found.is_none_or(|f| at < f) {
                    found = Some(at);
                }
            }
        }
        let Some(start) = found else {
            out.push_str(rest);
            return out;
        };
        out.push_str(&rest[..start]);
        out.push_str("<url>");
        let end = rest[start..]
            .find(char::is_whitespace)
            .map_or(rest.len(), |e| start + e);
        rest = &rest[end..];
    }
}

/// Append a line the shell said to the log, with the time, through the writer thread:
/// never on the caller's thread (spec/shell/app.md#R109, R120).
pub fn log_said(line: &str) {
    let Some(shared) = SHARED.get() else {
        return;
    };
    let text = cut_record_text(
        format!("{} {}\n", utc_now(), without_urls(line)),
        RECORD_TEXT_LIMIT,
    );
    let record = Record {
        text,
        backtrace: None,
    };
    if shared.queue.try_send(record).is_err() {
        shared
            .dropped
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Append `text` (a record of counts and times: the site data's seals and restores) to the
/// log now, on the caller's thread, which must not be the editor's: at a quit the writer
/// thread may not get to it before the process ends. `false` when there is no log.
pub fn log_now(text: &str) -> bool {
    let Some(shared) = SHARED.get() else {
        return false;
    };
    let text = cut_record_text(
        format!("{} {}\n", utc_now(), without_urls(text)),
        RECORD_TEXT_LIMIT,
    );
    match shared.log.lock() {
        Ok(mut log) => {
            log.append(&text);
            log.path.is_some()
        }
        Err(_) => false,
    }
}

/// Run `f` as `site`: its result, or `None` if it panicked (the panic is logged by the
/// hook, under that site).
pub fn catch<R>(site: Site, f: impl FnOnce() -> R) -> Option<R> {
    let _site = InSite::enter(site);
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).ok()
}

#[cfg(test)]
mod tests {
    /// A panic's record says no address its message quoted (browser-security R73).
    // spec: web/browser-security#R73
    #[test]
    fn a_panics_record_says_no_address() {
        let text = super::record_text(
            1,
            "main",
            "x.rs:1",
            "panicked at 'byte index 3 is not a char boundary' of \"https://clinic.example/r?id=42\"",
        );
        assert!(!text.contains("clinic.example"), "{text}");
        assert!(text.contains("panicked at"), "{text}");
    }

    /// A panic's record keeps no page's text: Rust's slicing panic quoted the string in
    /// backquotes (up to 256 bytes) before Rust 1.9x, and a title with backquotes of its own
    /// (or a code word of Rust's at its start) lets none of it out; today's says `of string`
    /// and quotes only the character (browser-security R95).
    // spec: web/browser-security#R95
    #[test]
    fn a_panics_record_keeps_no_text_of_a_title_it_quoted() {
        for title in [
            "é`my bank password is hunter2`x and more",
            "éErr` my bank password is hunter2 `x",
            "é` called `Result::unwrap()` hunter2",
        ] {
            // The message as older Rust wrote it.
            let message = format!(
                "byte index 1 is not a char boundary; it is inside 'é' (bytes 0..2) of `{title}`"
            );
            let kept = super::record_message(&message);
            assert!(!kept.contains("hunter2"), "{title}: {kept}");
            assert!(
                kept.starts_with("byte index 1 is not a char boundary"),
                "{kept}"
            );
            // And as today's Rust writes it, from a real panic.
            let sliced = title.to_owned();
            let caught = std::panic::catch_unwind(move || sliced[1..].len());
            let payload = caught.expect_err("slicing off a character boundary panics");
            let message = payload
                .downcast_ref::<String>()
                .cloned()
                .expect("Rust's slicing panic says why");
            let text = super::record_text(1, "main", "x.rs:1", &super::record_message(&message));
            assert!(!text.contains("hunter2") && !text.contains('é'), "{text}");
        }
        // Rust's own words in backquotes are kept where Rust writes them.
        assert_eq!(
            super::record_message("called `Option::unwrap()` on a `None` value"),
            "called `Option::unwrap()` on a `None` value"
        );
        assert_eq!(
            super::record_message("called `Result::unwrap()` on an `Err` value: \"a`b`c\""),
            "called `Result::unwrap()` on an `Err` value: \"<hidden>\""
        );
    }

    use super::*;

    // spec: shell/app#R38
    #[test]
    fn five_panics_in_ten_seconds_degrade_once() {
        let mut guard = Guard::default();
        let t0 = Instant::now();
        for i in 0..4 {
            assert_eq!(
                guard.caught(Site::Redraw, t0 + Duration::from_secs(i)),
                Verdict::GoOn
            );
        }
        assert_eq!(
            guard.caught(Site::Key, t0 + Duration::from_secs(4)),
            Verdict::Degrade
        );
        assert!(guard.degraded());
        assert_eq!(
            guard.caught(Site::Redraw, t0 + Duration::from_secs(5)),
            Verdict::GoOn,
            "said once"
        );
        assert_eq!(guard.count(Site::Redraw), 5);
        assert_eq!(guard.count(Site::Key), 1);
        assert_eq!(guard.total(), 6);
        guard.go_on();
        assert!(!guard.degraded());
    }

    // spec: shell/app#R38
    #[test]
    fn panics_spread_out_do_not_degrade() {
        let mut guard = Guard::default();
        let t0 = Instant::now();
        for i in 0..20 {
            assert_eq!(
                guard.caught(Site::Tick, t0 + Duration::from_secs(i * 3)),
                Verdict::GoOn
            );
        }
        assert!(!guard.degraded());
    }

    // spec: shell/app#R33
    #[test]
    fn a_place_is_logged_a_hundred_times_then_one_in_a_hundred() {
        assert!(logs_panic(1) && logs_panic(100));
        assert!(!logs_panic(101) && !logs_panic(199));
        assert!(logs_panic(200) && logs_panic(1000));
        let mut places = Places::default();
        assert_eq!(places.count("redraw at a.rs:1:1"), 1);
        assert_eq!(places.count("redraw at a.rs:1:1"), 2);
        assert_eq!(places.count("key at a.rs:1:1"), 1);
    }

    // spec: shell/app#R34
    #[test]
    fn the_log_is_turned_over_at_its_limit() {
        let dir = std::env::temp_dir().join(format!(
            "edom-shell-panic-log-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("edom-shell.log");
        let mut size = None;
        for _ in 0..10 {
            append_capped(&path, &mut size, &[b'x'; 30], 100).unwrap();
        }
        let now = std::fs::metadata(&path).unwrap().len();
        let old = std::fs::metadata(dir.join("edom-shell.log.1"))
            .unwrap()
            .len();
        assert!(now <= 100 && old <= 100, "{now} {old}");
        assert_eq!(size, Some(now));
        // A record larger than the limit is cut.
        append_capped(&path, &mut size, &[b'y'; 500], 100).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 100);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "edom-shell-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    // spec: shell/app#R69
    // spec: shell/app#R70
    #[test]
    fn the_log_is_under_an_absolute_home_or_a_private_tmpdir_and_never_relative() {
        use std::ffi::OsStr;
        assert_eq!(
            log_path_from(Some(OsStr::new("/Users/a")), None),
            Some(PathBuf::from("/Users/a/Library/Logs/edom/edom-shell.log"))
        );
        // An empty or relative HOME, and no TMPDIR: no log, never one relative to the
        // working directory or in a shared /tmp.
        assert_eq!(log_path_from(Some(OsStr::new("")), None), None);
        assert_eq!(log_path_from(Some(OsStr::new("rel")), None), None);
        assert_eq!(log_path_from(None, None), None);
        assert_eq!(log_path_from(None, Some(OsStr::new("tmp"))), None);
        // /tmp is open to every user.
        assert_eq!(log_path_from(None, Some(OsStr::new("/tmp"))), None);
        let dir = scratch("tmpdir");
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        }
        assert_eq!(
            log_path_from(Some(OsStr::new("")), Some(dir.as_os_str())),
            Some(dir.join("edom-logs/edom-shell.log"))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// No panic log is a failure shown in edom, not only on standard error (R115).
    // spec: shell/app#R115
    #[test]
    fn no_panic_log_is_shown_in_edom() {
        let _ = Log::new(None);
        let shown = petra::edom_protocol::log::take_lost();
        assert!(
            shown
                .iter()
                .any(|message| message.starts_with("Panics are not logged this run")),
            "{shown:?}"
        );
    }

    // spec: shell/app#R70
    #[test]
    fn the_log_is_private_and_never_written_through_a_link() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("private-log");
        let path = dir.join("logs/edom-shell.log");
        let mut size = None;
        append_capped(&path, &mut size, b"one\n", 1000).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir.join("logs")), 0o700);
        assert_eq!(mode(&path), 0o600);
        // A link put where the log goes is not followed: the file it names is untouched.
        let victim = dir.join("victim");
        std::fs::write(&victim, b"mine").unwrap();
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&victim, &path).unwrap();
        let mut size = None;
        let error = append_capped(&path, &mut size, b"two\n", 1000).unwrap_err();
        assert_eq!(
            error.kind(),
            std::io::ErrorKind::PermissionDenied,
            "{error}"
        );
        assert_eq!(std::fs::read(&victim).unwrap(), b"mine");
        // A directory there is not a log either.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        let error = append_capped(&path, &mut None, b"three\n", 1000).unwrap_err();
        assert!(matches!(
            error.kind(),
            std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::IsADirectory
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // spec: shell/app#R76
    #[test]
    fn a_frame_error_is_said_once_a_minute() {
        let t0 = Instant::now();
        let mut said = Said::default();
        assert!(said.say("cannot draw a frame: lost", t0));
        assert!(!said.say("cannot draw a frame: lost", t0 + Duration::from_secs(1)));
        assert!(said.say("cannot draw a frame: out of memory", t0));
        assert!(said.say("cannot draw a frame: lost", t0 + SAID_EVERY));
        for i in 0..200 {
            said.say(&format!("error {i}"), t0);
        }
        assert!(said.last.len() <= SAID_LIMIT);
    }

    // spec: shell/app#R71
    #[test]
    fn a_record_and_the_places_counted_are_bounded() {
        let text = format!("--- panic\n{}", "é".repeat(RECORD_TEXT_LIMIT));
        let cut = cut_record_text(text, RECORD_TEXT_LIMIT);
        assert!(cut.len() <= RECORD_TEXT_LIMIT, "{}", cut.len());
        assert!(cut.ends_with("...\n"));
        assert_eq!(cut_record_text("short".into(), 10), "short");
        let mut places = Places::default();
        for i in 0..PLACES_LIMIT {
            assert_eq!(places.count(&format!("key at a.rs:{i}:1")), 1);
        }
        assert_eq!(
            places.count("key at a.rs:0:1"),
            2,
            "a known place is counted"
        );
        assert_eq!(places.count("key at b.rs:1:1"), 1, "further ones are other");
        assert_eq!(places.count("key at c.rs:1:1"), 2);
        assert_eq!(places.0.len(), PLACES_LIMIT + 1);
    }

    // spec: shell/app#R36
    #[test]
    fn a_caught_panic_is_an_error_and_the_site_is_left() {
        assert_eq!(catch(Site::Key, || 7), Some(7));
        assert_eq!(catch(Site::Key, || -> u8 { panic!("injected") }), None);
        assert_eq!(SITE.with(Cell::get), None);
        let outer = InSite::enter(Site::Wake);
        let _ = catch(Site::Redraw, || panic!("injected"));
        assert_eq!(SITE.with(Cell::get), Some("background message"));
        drop(outer);
        assert_eq!(SITE.with(Cell::get), None);
    }

    /// What a record keeps of a message: the first line, quoted text hidden, 200 characters
    /// at most (spec/shell/app.md#R124).
    // spec: shell/app#R124
    #[test]
    fn a_record_keeps_a_short_first_line_with_quoted_text_hidden() {
        assert_eq!(
            record_message(
                "byte index 8 is not a char boundary; it is inside 'é' (bytes 7..9) of \
                 `hunter2é secret`"
            ),
            "byte index 8 is not a char boundary; it is inside '<hidden>' (bytes 7..9) of \
             `<hidden>`"
        );
        assert_eq!(
            record_message("called `Result::unwrap()` on an `Err` value: \"tok\\\"en=abc\" x"),
            "called `Result::unwrap()` on an `Err` value: \"<hidden>\" x"
        );
        assert_eq!(
            record_message("assertion `left == right` failed\n  left: \"swordfish\""),
            "assertion `left == right` failed"
        );
        assert_eq!(
            record_message("can't open 'x' now"),
            "can't open '<hidden>' now"
        );
        assert_eq!(
            record_message("unclosed \"rest of it"),
            "unclosed \"<hidden>"
        );
        let long = record_message(&"é".repeat(500));
        assert_eq!(long.chars().count(), MESSAGE_CHARS);
        assert!(long.ends_with("..."));
        assert_eq!(record_message(""), "");
    }

    /// Times are written in UTC; addresses never reach the log; the log turned over stays
    /// the owner's alone, even one an older edom left readable (spec/shell/app.md#R120).
    // spec: shell/app#R120, shell/app#R123
    #[test]
    fn the_log_has_times_no_addresses_and_a_private_old_file() {
        assert_eq!(utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(utc(1_795_824_000 + 3_723), "2026-11-28T01:02:03Z");
        assert_eq!(
            without_urls(
                "PDF https://arcade.example/x in /tmp/a (http://b.example) file:///Users/me"
            ),
            "PDF <url> in /tmp/a (<url> <url>"
        );
        // Wherever an address starts in a word, and after any blank (spec/shell/app.md D47).
        assert_eq!(
            without_urls("load url=https://a.example/?q=secret failed"),
            "load url=<url> failed"
        );
        assert_eq!(
            without_urls("NSErrorFailingURLKey:https://a.example/b,\tnext\thttps://c.example/d\nhttp://e.example"),
            "NSErrorFailingURLKey:<url>\tnext\t<url>\n<url>"
        );
        assert_eq!(without_urls("x=data:text/html,hi"), "x=<url>");
        assert_eq!(
            without_urls("sealed 3 files: origins 2 → 1"),
            "sealed 3 files: origins 2 → 1"
        );
        let dir = std::env::temp_dir().join(format!(
            "edom-shell-old-log-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("edom-shell.log");
        std::fs::write(&path, [b'x'; 90]).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let mut size = None;
        append_capped(&path, &mut size, &[b'y'; 30], 100).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir.join("edom-shell.log.1")), 0o600);
        assert_eq!(mode(&path), 0o600);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
