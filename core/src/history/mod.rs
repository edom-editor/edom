//! Browsing history: the pages of the `default` profile that were visited, and the URL
//! prompt that offers them as you type (WV-0048).
//!
//! - **What is kept.** For each page: its URL, its title, when it was first and last
//!   visited and how often. The URL is kept without its query and fragment, and without a
//!   user name or password, as the session keeps page URLs (P-10); only the search
//!   engine's result pages keep their query, and only with `set-history-keep-searches`.
//!   Pages of the `private` profile are never recorded, nor `file:` URLs and extension
//!   pages. `set-history` turns recording off.
//! - **Where.** One file ([`Editor::set_history_file`]; the app's is
//!   `~/Library/Application Support/edom/history`), mode 0600, written whole and atomically
//!   by a thread of its own a moment after a change, never on the editor's thread. Without a
//!   file (scripted and timed runs, tests) the history lasts until edom quits.
//! - **How much.** At most [`HISTORY_MAX`] pages; past that the ones with the lowest
//!   frecency ([`frecency`]) go.
//! - **The prompt.** `browse-url` and `browse-url-new-buffer` show candidates as you type:
//!   the open page buffers, the bookmarks and the history, matched and ranked off the
//!   editor's thread (`prompt`). `browse-history` is a picker over the history alone.

mod prompt;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::Duration;

use edom_protocol::{BufferId, Effect, Value, WireError};
use url::Url;

use crate::command::Command;
use crate::editor::Editor;
use crate::fs::FileAccess;
use crate::here;
use crate::minibuffer::{AfterPrompt, Prompt, BAD_INPUT};
use crate::web::seal::{self, FileSeal};
use crate::web_profile::DEFAULT_PROFILE;

pub(crate) use prompt::UrlPrompt;
pub use prompt::{HISTORY_PICKER_LAYER, URL_PROMPT_LIMIT};

/// The history keeps at most this many pages.
pub const HISTORY_MAX: usize = 10_000;
/// A history file larger than this is not read.
pub const HISTORY_FILE_LIMIT: u64 = 16 * 1024 * 1024;
/// A URL longer than this many bytes is not recorded (R161).
pub const HISTORY_URL_MAX: usize = 8192;
/// The version of the history file this build writes. A file with a higher one is not read,
/// and not written over.
pub const HISTORY_VERSION: u32 = 1;
/// Error kind: the history cannot be read, or there is no such entry.
pub const HISTORY_ERROR: &str = "history-error";
/// How long the writer waits after a change for more before it writes the file.
const WRITE_DELAY: Duration = Duration::from_millis(500);
/// The longest a change waits to be written, however often more come (R176).
const WRITE_AT_MOST_AFTER: Duration = Duration::from_secs(5);
/// The first line of the history file, before the version.
const HEADER: &str = "edom-history";
/// A title is kept up to this many characters.
const TITLE_MAX_CHARS: usize = 300;
/// Seconds in a day.
const DAY: u64 = 86_400;

/// One page of the history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryEntry {
    /// Without query and fragment, but for a search kept with `set-history-keep-searches`.
    pub url: String,
    pub title: Option<String>,
    /// Seconds since the Unix epoch.
    pub first_visit: u64,
    pub last_visit: u64,
    pub visits: u32,
}

/// The entries, shared with the writer and the prompt's thread: a change copies the list of
/// pointers, not the entries.
pub(crate) type Entries = Arc<Vec<Arc<HistoryEntry>>>;

/// How much a page is wanted, from how often and how lately it was visited: ten times the
/// logarithm of the visits, halved for every 30 days since the last one.
pub fn frecency(visits: u32, last_visit: u64, now: u64) -> f64 {
    let age_days = now.saturating_sub(last_visit) as f64 / DAY as f64;
    let recency = 0.5f64.powf(age_days / 30.0);
    10.0 * (1.0 + f64::from(visits)).ln() * recency
}

/// What the writer is asked to do.
enum Job {
    Save(Entries),
    /// Write what is waiting now, then answer.
    Flush(Sender<()>),
}

/// The thread that writes the history file.
struct Writer {
    jobs: Sender<Job>,
}

impl Writer {
    fn start(files: FileAccess, file: PathBuf, seal: Option<Arc<dyn FileSeal>>) -> Option<Writer> {
        let (jobs, inbox) = channel::<Job>();
        let spawned = std::thread::Builder::new()
            .name("edom-history".to_owned())
            .spawn(move || {
                write_loop(&inbox, WRITE_DELAY, WRITE_AT_MOST_AFTER, |entries| {
                    write_file(&files, &file, seal.as_deref(), entries);
                });
            });
        spawned.ok().map(|_| Writer { jobs })
    }
}

/// The writer's loop: a change is written once `delay` passes without another, but never
/// later than `most` after the first change not yet written, however often changes come
/// (a page that changes its title every 250 ms does not keep the history from being
/// written; spec/web/browser.md#R176). Returns when the editor's side is gone, writing
/// what waits.
fn write_loop(
    inbox: &std::sync::mpsc::Receiver<Job>,
    delay: Duration,
    most: Duration,
    mut write: impl FnMut(&Entries),
) {
    let mut waiting: Option<(Entries, std::time::Instant)> = None;
    loop {
        let job = if let Some((_, since)) = &waiting {
            let left = most.saturating_sub(since.elapsed());
            match inbox.recv_timeout(delay.min(left)) {
                Ok(job) => Some(job),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => {
                    if let Some((entries, _)) = waiting.take() {
                        write(&entries);
                    }
                    return;
                }
            }
        } else {
            match inbox.recv() {
                Ok(job) => Some(job),
                Err(_) => return,
            }
        };
        match job {
            Some(Job::Save(entries)) => {
                let since = waiting
                    .take()
                    .map_or_else(std::time::Instant::now, |(_, since)| since);
                if since.elapsed() >= most {
                    write(&entries);
                } else {
                    waiting = Some((entries, since));
                }
            }
            Some(Job::Flush(done)) => {
                if let Some((entries, _)) = waiting.take() {
                    write(&entries);
                }
                let _ = done.send(());
            }
            None => {
                if let Some((entries, _)) = waiting.take() {
                    write(&entries);
                }
            }
        }
    }
}

/// Write `entries` to `file`, 0600, atomically, encrypted with `seal` when there is one
/// ([`history_bytes`]); its directory is made if missing.
fn write_file(
    files: &FileAccess,
    file: &std::path::Path,
    seal: Option<&dyn FileSeal>,
    entries: &[Arc<HistoryEntry>],
) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let bytes = match history_bytes(entries, seal, now) {
        Ok(bytes) => bytes,
        Err(why) => {
            edom_protocol::say!("edom: the history was not written: {why}");
            return;
        }
    };
    if let Some(dir) = file.parent() {
        if files.metadata(dir).is_err() {
            let _ = files.create_dir_all(dir);
        }
    }
    match files.write_private_here(file, &bytes.0) {
        Ok(()) => {
            if let (Some(seal), Some(generation)) = (seal, bytes.1) {
                seal.encrypted_written(seal::HISTORY, generation);
            }
        }
        // Shown in edom too, once a run (spec/shell/app.md#R115).
        Err(error) => edom_protocol::log::lost(
            "history",
            format!(
                "edom: cannot write the history to {}: {error}",
                file.display()
            ),
            format!(
                "The browsing history is not being saved: cannot write {}: {error}",
                file.display()
            ),
        ),
    }
}

/// The first line of an encrypted history file (version 2), before the encrypted text
/// of a version 1 file (spec/web/browser-security.md#R48). Older builds read the whole
/// file as UTF-8 text, which it is not, so they leave it as it is (spec/web/browser.md#R194).
const SEALED_HEADER: &[u8] = b"edom-history 2\n";
/// What encryption adds to the text, at most: the header, the seal's header and its tag.
const SEALED_OVERHEAD: u64 = 4096;

/// The bytes of the history file for `entries`: the text of version 1, or, with `seal`,
/// [`SEALED_HEADER`] and that text encrypted, with its generation. Kept within what the
/// reader takes (R161).
fn history_bytes(
    entries: &[Arc<HistoryEntry>],
    seal: Option<&dyn FileSeal>,
    now: u64,
) -> Result<(Vec<u8>, Option<u64>), String> {
    let Some(seal) = seal else {
        return Ok((
            history_text_within(entries, HISTORY_FILE_LIMIT, now).into_bytes(),
            None,
        ));
    };
    let text = history_text_within(entries, HISTORY_FILE_LIMIT - SEALED_OVERHEAD, now);
    let (sealed, generation) = seal.encrypt(seal::HISTORY, text.as_bytes())?;
    let mut bytes = SEALED_HEADER.to_vec();
    bytes.extend_from_slice(&sealed);
    Ok((bytes, Some(generation)))
}

/// What a history file was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileKind {
    /// Empty, or none.
    Empty,
    /// Plain text (version 1).
    Plain,
    /// Encrypted with the cookie key (version 2).
    Sealed,
}

/// Why a history file was not read, and whether it is an encrypted file that did not open
/// with this run's key (changed, another key, an older copy, garbled inside): such a file
/// is moved aside, never written over (spec/web/browser-security.md#R48).
struct Unread {
    why: String,
    unopened: bool,
}

impl From<String> for Unread {
    fn from(why: String) -> Unread {
        Unread {
            why,
            unopened: false,
        }
    }
}

/// The pages of a history file's bytes, opened with `seal` if it is encrypted. Without a
/// seal an encrypted file is not read; with one, a plain file of an older build is read
/// once, before the first encrypted one is written (it is then written encrypted), and
/// never after (spec/web/browser-security.md#R48).
fn history_from_bytes(
    bytes: &[u8],
    seal: Option<&dyn FileSeal>,
) -> Result<(Vec<HistoryEntry>, FileKind), Unread> {
    if bytes.is_empty() {
        return Ok((Vec::new(), FileKind::Empty));
    }
    if let Some(sealed) = bytes.strip_prefix(SEALED_HEADER) {
        let Some(seal) = seal else {
            return Err(Unread::from(
                "it is encrypted with the cookie key, which this run does not have".to_owned(),
            ));
        };
        let unopened = |why: String| Unread {
            // One of a newer edom is left as it is (spec/web/browser.md#R194).
            unopened: !why.contains("newer"),
            why,
        };
        let text = seal.decrypt(seal::HISTORY, sealed).map_err(unopened)?;
        let text = String::from_utf8(text)
            .map_err(|_| unopened("what it holds is not UTF-8".to_owned()))?;
        let entries = history_from_text(&text).map_err(unopened)?;
        return Ok((entries, FileKind::Sealed));
    }
    if let Some(seal) = seal {
        if seal.encrypted_ever(seal::HISTORY) {
            return Err(Unread::from(
                "it is not encrypted, and edom wrote it encrypted: something else put it there"
                    .to_owned(),
            ));
        }
    }
    let text =
        std::str::from_utf8(bytes).map_err(|_| Unread::from("it is not UTF-8".to_owned()))?;
    Ok((history_from_text(text)?, FileKind::Plain))
}

/// Where the plain history is kept while it is moved into the encrypted one: beside it,
/// `history.plain.bak`, 0600 (spec/web/browser-security.md#R48).
pub fn history_backup_file(file: &std::path::Path) -> PathBuf {
    let name = file
        .file_name()
        .map_or_else(|| "history".into(), |n| n.to_string_lossy().into_owned());
    file.with_file_name(format!("{name}.plain.bak"))
}

/// The mark beside `file` that pages were deleted while a history set aside did not open:
/// `history.forgotten`, the time it happened (R53).
fn history_forgotten_file(file: &std::path::Path) -> PathBuf {
    let name = file
        .file_name()
        .map_or_else(|| "history".into(), |n| n.to_string_lossy().into_owned());
    file.with_file_name(format!("{name}.forgotten"))
}

/// Tabs and line breaks in a title would break the file's lines.
fn clean_title(title: &str) -> Option<String> {
    let cleaned: String = title
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(TITLE_MAX_CHARS)
        .collect();
    let cleaned = cleaned.trim();
    (!cleaned.is_empty()).then(|| cleaned.to_owned())
}

/// The history file's text: a header line, then one line per page, most recent first:
/// first visit, last visit, visits, URL and title, separated by tabs.
fn history_text(entries: &[Arc<HistoryEntry>]) -> String {
    let mut sorted: Vec<&HistoryEntry> = entries.iter().map(|e| &**e).collect();
    sorted.sort_by(|a, b| b.last_visit.cmp(&a.last_visit).then(a.url.cmp(&b.url)));
    let mut text = format!("{HEADER} {HISTORY_VERSION}\n");
    for entry in sorted {
        text.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\n",
            entry.first_visit,
            entry.last_visit,
            entry.visits,
            entry.url,
            entry.title.as_deref().unwrap_or("")
        ));
    }
    text
}

// See spec/web/browser#R161.
/// [`history_text`] of at most `limit` bytes: when the whole would be longer, the pages of
/// lowest frecency at `now` are left out until it fits, so the file written is never one
/// the reader refuses (and then never writes over).
fn history_text_within(entries: &[Arc<HistoryEntry>], limit: u64, now: u64) -> String {
    let text = history_text(entries);
    if text.len() as u64 <= limit {
        return text;
    }
    let line = |e: &HistoryEntry| {
        // The digits of three numbers, four tabs, a newline: at most 3 * 20 + 5.
        65 + e.url.len() + e.title.as_deref().map_or(0, str::len)
    };
    let mut order: Vec<&Arc<HistoryEntry>> = entries.iter().collect();
    // Most wanted first.
    order.sort_by(|a, b| {
        frecency(b.visits, b.last_visit, now)
            .total_cmp(&frecency(a.visits, a.last_visit, now))
            .then(b.last_visit.cmp(&a.last_visit))
    });
    let mut size = (HEADER.len() + 12) as u64;
    let kept: Vec<Arc<HistoryEntry>> = order
        .into_iter()
        .take_while(|e| {
            size += line(e) as u64;
            size <= limit
        })
        .cloned()
        .collect();
    history_text(&kept)
}

/// A visit time later than this past now (wall time, seconds) is from a clock that was
/// wrong or a hand-written file (spec/web/browser.md#R192).
const VISIT_AHEAD_MAX: u64 = 86_400;

/// `entry` with a visit time from a clock set ahead taken as `now`, and its first visit no
/// later than its last (R192).
fn clamp_visit_times(mut entry: HistoryEntry, now: u64) -> HistoryEntry {
    let limit = now.saturating_add(VISIT_AHEAD_MAX);
    if entry.last_visit > limit {
        entry.last_visit = now;
    }
    if entry.first_visit > limit {
        entry.first_visit = now;
    }
    entry.first_visit = entry.first_visit.min(entry.last_visit);
    entry
}

/// The pages of a history file's text. Lines that do not parse are passed over.
fn history_from_text(text: &str) -> Result<Vec<HistoryEntry>, String> {
    let mut lines = text.lines();
    let version = lines
        .next()
        .and_then(|line| line.strip_prefix(HEADER))
        .and_then(|rest| rest.trim().parse::<u32>().ok())
        .ok_or_else(|| "it is not a history file".to_owned())?;
    if version > HISTORY_VERSION {
        return Err(format!(
            "it is of version {version}, newer than this build's {HISTORY_VERSION}"
        ));
    }
    let mut seen = std::collections::HashSet::new();
    let mut entries = Vec::new();
    for line in lines {
        let mut fields = line.splitn(5, '\t');
        let (Some(first), Some(last), Some(visits), Some(url)) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let (Ok(first_visit), Ok(last_visit), Ok(visits)) =
            (first.parse(), last.parse(), visits.parse())
        else {
            continue;
        };
        if Url::parse(url).is_err() || !seen.insert(url.to_owned()) {
            continue;
        }
        entries.push(HistoryEntry {
            url: url.to_owned(),
            title: fields.next().and_then(clean_title),
            first_visit,
            last_visit,
            visits,
        });
    }
    Ok(entries)
}

/// Whether `url` is a result page of the search engine `template`: same scheme, host and
/// path, with a query.
fn is_search_page(template: &str, url: &Url) -> bool {
    let Ok(probe) = Url::parse(&template.replace("%s", "edom")) else {
        return false;
    };
    url.query().is_some()
        && probe.scheme() == url.scheme()
        && probe.host_str() == url.host_str()
        && probe.port_or_known_default() == url.port_or_known_default()
        && probe.path() == url.path()
}

/// Whether the history file is encrypted with the cookie key (spec/web/browser-security.md#R48).
#[derive(Default, Clone)]
pub(crate) enum Sealing {
    /// Written plain: a run with no key (tests, scripts, a run without web views).
    #[default]
    Plain,
    /// The key is coming: the file is neither read nor written yet.
    Waiting,
    /// Encrypted with this seal.
    Sealed(Arc<dyn FileSeal>),
    /// The key was refused: the file is not read or written this run.
    Refused(String),
}

/// What was done to the history while it waited for the key, done again over the file's
/// pages once it is read.
#[derive(Debug, Clone)]
pub(crate) enum WaitingEdit {
    Visit(HistoryEntry),
    Delete(String),
    Clear(Option<u64>),
}

/// The editor's history.
pub(crate) struct History {
    entries: Entries,
    /// Where each URL is in `entries`.
    index: HashMap<String, usize>,
    max: usize,
    file: Option<PathBuf>,
    /// The file could not be read: it is left as it is and not written.
    keep_file: bool,
    writer: Option<Writer>,
    sealing: Sealing,
    /// What was done while waiting for the key, in order.
    while_waiting: Vec<WaitingEdit>,
    /// The URL prompt that is open, and the one accepted until its action has run.
    pub(crate) prompt: Option<UrlPrompt>,
    pub(crate) accepted: Option<prompt::Accepted>,
    /// Page buffers whose next visit is not recorded: one a prompt's answer opened that
    /// held a marked pasteboard item, a password pasted by mistake
    /// (spec/input/minibuffer.md#R99).
    pub(crate) unrecorded: std::collections::HashSet<BufferId>,
}

impl Default for History {
    fn default() -> History {
        History {
            entries: Arc::new(Vec::new()),
            index: HashMap::new(),
            max: HISTORY_MAX,
            file: None,
            keep_file: false,
            writer: None,
            sealing: Sealing::Plain,
            while_waiting: Vec::new(),
            prompt: None,
            accepted: None,
            unrecorded: std::collections::HashSet::new(),
        }
    }
}

impl History {
    fn reindex(&mut self) {
        self.index = self
            .entries
            .iter()
            .enumerate()
            .map(|(at, entry)| (entry.url.clone(), at))
            .collect();
    }

    pub(crate) fn entries(&self) -> &Entries {
        &self.entries
    }
}

fn history_error(message: impl Into<String>) -> WireError {
    WireError::new(HISTORY_ERROR, message)
}

impl Editor {
    // ----- the file ------------------------------------------------------------------------

    /// Keep the history in `file` from now on, and read what it holds; `None` keeps it in
    /// memory only (the default). A missing file holds nothing. A file that cannot be read
    /// or understood is left alone, not written over, and said. While the history waits
    /// for the cookie key ([`Editor::history_wait_for_seal`]) the file is read when the
    /// key comes, and what was done meanwhile is done over it.
    pub fn set_history_file(&mut self, file: Option<PathBuf>) -> Result<(), WireError> {
        self.history_flush();
        self.browsing.writer = None;
        self.browsing.file = file;
        self.browsing.keep_file = false;
        self.browsing.while_waiting.clear();
        if matches!(self.browsing.sealing, Sealing::Waiting) {
            return Ok(());
        }
        self.history_read_file()
    }

    /// This run keeps the history encrypted with the cookie key, which the host is
    /// getting (spec/web/browser-security.md#R48): until it comes
    /// ([`Editor::set_web_file_seal`]) the file is neither read nor written, and visits
    /// are kept in memory. Called before [`Editor::set_history_file`].
    pub fn history_wait_for_seal(&mut self) {
        self.browsing.sealing = Sealing::Waiting;
    }

    /// The key the history waits for will not come (the run has no web views): the file
    /// is read as in a run without a key, plain.
    pub fn history_seal_not_coming(&mut self) {
        if matches!(self.browsing.sealing, Sealing::Waiting) {
            self.browsing.sealing = Sealing::Plain;
            self.history_read_after_wait();
        }
    }

    /// Whether the history is kept encrypted in this run (its key came).
    pub fn history_encrypted(&self) -> bool {
        matches!(self.browsing.sealing, Sealing::Sealed(_))
    }

    /// The seal came, or will not ([`Editor::set_web_file_seal`]): a history waiting for
    /// it is read now.
    pub(crate) fn history_file_unsealed(&mut self) {
        if !matches!(self.browsing.sealing, Sealing::Waiting) {
            return;
        }
        self.browsing.sealing = match self.web_seal_state() {
            seal::Seal::Ready(seal) => Sealing::Sealed(seal),
            seal::Seal::Unavailable(why) => Sealing::Refused(why),
            seal::Seal::Off | seal::Seal::Waiting => Sealing::Plain,
        };
        self.history_read_after_wait();
    }

    /// Read the file after waiting for the key, then do over its pages what was done while
    /// waiting (visits, deletions, clears), so that nothing forgotten meanwhile comes back
    /// and no visit is lost.
    fn history_read_after_wait(&mut self) {
        let edits = std::mem::take(&mut self.browsing.while_waiting);
        if self.browsing.file.is_none() {
            return;
        }
        let in_memory = std::mem::take(&mut self.browsing.entries);
        self.browsing.reindex();
        let read = self.history_read_file();
        if read.is_err() {
            // The file is kept as it is; the history of the run is what was visited.
            self.browsing.entries = in_memory;
            self.browsing.reindex();
        } else {
            for edit in edits {
                match edit {
                    WaitingEdit::Visit(entry) => self.history_merge_visit(&entry),
                    WaitingEdit::Delete(url) => {
                        self.history_delete(&url);
                    }
                    WaitingEdit::Clear(days) => {
                        self.history_clear(days);
                    }
                }
            }
        }
        if let Err(error) = read {
            self.set_message(error.message);
        }
        self.history_changed();
    }

    /// A visit made while waiting for the key, added to the page as the file has it.
    fn history_merge_visit(&mut self, visit: &HistoryEntry) {
        let entries = Arc::make_mut(&mut self.browsing.entries);
        match self.browsing.index.get(&visit.url) {
            Some(&at) => {
                let mut entry = (*entries[at]).clone();
                entry.visits = entry.visits.saturating_add(1);
                entry.last_visit = entry.last_visit.max(visit.last_visit);
                entry.first_visit = entry.first_visit.min(visit.first_visit);
                if visit.title.is_some() {
                    entry.title = visit.title.clone();
                }
                entries[at] = Arc::new(entry);
            }
            None => {
                entries.push(Arc::new(HistoryEntry {
                    visits: 1,
                    ..visit.clone()
                }));
                self.browsing
                    .index
                    .insert(visit.url.clone(), entries.len() - 1);
            }
        }
        if self.browsing.entries.len() > self.browsing.max {
            self.history_evict(Some(&visit.url));
        }
    }

    /// Read the history file as this run's seal allows, and start its writer.
    fn history_read_file(&mut self) -> Result<(), WireError> {
        let Some(file) = self.browsing.file.clone() else {
            return Ok(());
        };
        let seal = match &self.browsing.sealing {
            Sealing::Sealed(seal) => Some(seal.clone()),
            _ => None,
        };
        let mut bytes = Vec::new();
        let entries = match &self.browsing.sealing {
            Sealing::Waiting => return Ok(()),
            Sealing::Refused(why) => Err(Unread::from(format!(
                "there is no key to open it this run ({why})"
            ))),
            Sealing::Plain | Sealing::Sealed(_) => {
                match self.broker.files().read(&file, HISTORY_FILE_LIMIT) {
                    Ok(read) => {
                        bytes = read;
                        history_from_bytes(&bytes, seal.as_deref())
                    }
                    Err(error) if error.kind == crate::fs::FsErrorKind::NotFound => {
                        Ok((Vec::new(), FileKind::Empty))
                    }
                    Err(error) => Err(Unread::from(error.message)),
                }
            }
        };
        // An encrypted file that does not open is moved aside, never written over, and a
        // new history begun; the plain one from before is offered (R48).
        let entries = match entries {
            Err(unread) if unread.unopened && seal.is_some() => {
                match self.history_move_aside(&file) {
                    Ok(aside) => {
                        let mut said = format!(
                            "The history in {} did not open ({}): it was moved to {} and a new \
                             one begun",
                            file.display(),
                            unread.why,
                            aside.display()
                        );
                        // Never set aside without an offer (spec/web/browser-security.md#R51).
                        said.push_str(
                            "; M-x history-restore-backup takes its pages back if it opens with \
                             this run's key",
                        );
                        let backup = history_backup_file(&file);
                        if self.broker.files().metadata(&backup).is_ok() {
                            said.push_str(&format!(
                                ", and those of the history from before it was encrypted, in {}",
                                backup.display()
                            ));
                        }
                        self.set_message(said);
                        Ok((Vec::new(), FileKind::Empty))
                    }
                    Err(why) => Err(Unread::from(format!(
                        "{}, and it could not be moved aside ({why})",
                        unread.why
                    ))),
                }
            }
            other => other,
        };
        // Before a plain history is written again encrypted, it is copied beside it, and
        // the copy kept until a later run has read the encrypted one back (R48).
        let entries = match entries {
            Ok((entries, FileKind::Plain)) if seal.is_some() => {
                let backup = history_backup_file(&file);
                let kept = self.broker.files().metadata(&backup).is_ok()
                    || self
                        .broker
                        .files()
                        .write_private_here(&backup, &bytes)
                        .is_ok();
                if kept {
                    Ok((entries, FileKind::Plain))
                } else {
                    Err(Unread::from(format!(
                        "it could not be copied to {} before it is encrypted",
                        backup.display()
                    )))
                }
            }
            Ok((entries, FileKind::Sealed)) => {
                // Read back: the plain copy has done its work.
                let backup = history_backup_file(&file);
                if self.broker.files().metadata(&backup).is_ok() {
                    let _ = self.broker.files().remove_file(&backup);
                }
                Ok((entries, FileKind::Sealed))
            }
            other => other,
        };
        match entries.map(|(entries, _)| entries) {
            Ok(entries) => {
                let now = self.now();
                self.browsing.entries = Arc::new(
                    entries
                        .into_iter()
                        .map(|entry| Arc::new(clamp_visit_times(entry, now)))
                        .collect(),
                );
                self.browsing.reindex();
                let sealed = seal.is_some();
                self.browsing.writer = Writer::start(self.broker.files().clone(), file, seal);
                // A plain file of an older build is written again encrypted at once
                // (spec/web/browser-security.md#R48).
                if sealed {
                    self.history_changed();
                }
                Ok(())
            }
            Err(Unread { why, .. }) => {
                self.browsing.keep_file = true;
                Err(history_error(format!(
                    "The history in {} was not read: {why}; it is kept as it is and pages \
                     visited now are remembered until edom quits",
                    file.display()
                )))
            }
        }
    }

    /// Move the history `file` that did not open to a name of its own beside it
    /// (`history.unopened`, then `.1`, `.2`, ...), never over another file.
    fn history_move_aside(&self, file: &std::path::Path) -> Result<PathBuf, String> {
        let name = file
            .file_name()
            .map_or_else(|| "history".into(), |n| n.to_string_lossy().into_owned());
        let files = self.broker.files();
        for n in 0..1000 {
            let aside = if n == 0 {
                file.with_file_name(format!("{name}.unopened"))
            } else {
                file.with_file_name(format!("{name}.unopened.{n}"))
            };
            if files.link_metadata(&aside).is_ok() {
                continue;
            }
            return files
                .rename(file, &aside)
                .map(|()| aside)
                .map_err(|error| error.to_string());
        }
        Err("too many histories were set aside already".to_owned())
    }

    /// When pages were last deleted while a history set aside could not be changed
    /// ([`Editor::history_set_aside_retain`]), if they were.
    fn history_forgotten_since(&self) -> Option<u64> {
        let file = self.browsing.file.as_deref()?;
        let bytes = self
            .broker
            .files()
            .read(&history_forgotten_file(file), 64)
            .ok()?;
        String::from_utf8(bytes).ok()?.trim().parse().ok()
    }

    /// The histories set aside because they did not open (`history.unopened`, `.1`,
    /// ...), in the order they were set aside.
    fn history_set_aside(&self, file: &std::path::Path) -> Vec<PathBuf> {
        let name = file
            .file_name()
            .map_or_else(|| "history".into(), |n| n.to_string_lossy().into_owned());
        let files = self.broker.files();
        (0..1000)
            .map(|n| match n {
                0 => file.with_file_name(format!("{name}.unopened")),
                n => file.with_file_name(format!("{name}.unopened.{n}")),
            })
            .filter(|aside| files.link_metadata(aside).is_ok())
            .collect()
    }

    /// `history-restore-backup`: take back the pages of the plain history kept before it
    /// was encrypted (R48) and of every history set aside that opens with this run's key,
    /// an older copy included (R51). Pages there already keep the later visit and the
    /// larger count. The files stay as they are. Returns how many pages were taken and
    /// from which files.
    pub fn history_restore_backup(&mut self) -> Result<(usize, Vec<PathBuf>), WireError> {
        let file = self
            .browsing
            .file
            .clone()
            .ok_or_else(|| history_error("The history is kept in no file this run"))?;
        let backup = history_backup_file(&file);
        let files = self.broker.files().clone();
        let mut pages = Vec::new();
        let mut from = Vec::new();
        let mut refused = Vec::new();
        match files.read(&backup, HISTORY_FILE_LIMIT) {
            Ok(bytes) => {
                let text = String::from_utf8(bytes)
                    .map_err(|_| history_error(format!("{} is not UTF-8", backup.display())))?;
                pages.extend(
                    history_from_text(&text)
                        .map_err(|why| history_error(format!("{}: {why}", backup.display())))?,
                );
                from.push(backup.clone());
            }
            Err(error) if error.kind == crate::fs::FsErrorKind::NotFound => {}
            Err(error) => {
                return Err(history_error(format!(
                    "{}: {}",
                    backup.display(),
                    error.message
                )))
            }
        }
        let seal = match &self.browsing.sealing {
            Sealing::Sealed(seal) => Some(seal.clone()),
            _ => None,
        };
        for aside in self.history_set_aside(&file) {
            let opened = files
                .read(&aside, HISTORY_FILE_LIMIT)
                .map_err(|error| error.message)
                .and_then(|bytes| {
                    let sealed = bytes
                        .strip_prefix(SEALED_HEADER)
                        .ok_or_else(|| "it is not an encrypted history".to_owned())?;
                    let seal = seal
                        .as_ref()
                        .ok_or_else(|| "this run has no key to open it".to_owned())?;
                    let text = seal.decrypt_older(seal::HISTORY, sealed)?;
                    let text = String::from_utf8(text).map_err(|_| "it is not UTF-8".to_owned())?;
                    history_from_text(&text)
                });
            match opened {
                Ok(read) => {
                    pages.extend(read);
                    from.push(aside);
                }
                Err(why) => refused.push(format!("{} ({why})", aside.display())),
            }
        }
        if from.is_empty() {
            return Err(history_error(match refused.is_empty() {
                true => format!(
                    "There is no history to take back: no {} and no history set aside",
                    backup.display()
                ),
                false => format!("No history set aside opens: {}", refused.join(", ")),
            }));
        }
        let now = self.now();
        let count = pages.len();
        for page in pages {
            let page = clamp_visit_times(page, now);
            let entries = Arc::make_mut(&mut self.browsing.entries);
            match self.browsing.index.get(&page.url) {
                Some(&at) => {
                    let mut entry = (*entries[at]).clone();
                    entry.visits = entry.visits.max(page.visits);
                    entry.first_visit = entry.first_visit.min(page.first_visit);
                    entry.last_visit = entry.last_visit.max(page.last_visit);
                    if entry.title.is_none() {
                        entry.title = page.title;
                    }
                    entries[at] = Arc::new(entry);
                }
                None => {
                    entries.push(Arc::new(page));
                    let at = entries.len() - 1;
                    let url = entries[at].url.clone();
                    self.browsing.index.insert(url, at);
                }
            }
        }
        if self.browsing.entries.len() > self.browsing.max {
            self.history_evict(None);
        }
        self.history_changed();
        Ok((count, from))
    }

    /// The file the history is kept in.
    pub fn history_file(&self) -> Option<&std::path::Path> {
        self.browsing.file.as_deref()
    }

    /// Wait until the history file holds every change made so far. The app calls this when
    /// it quits; tests call it before they read the file.
    pub fn history_flush(&self) {
        self.history_flush_within(crate::FLUSH_WAIT_MAX);
    }

    /// [`Editor::history_flush`], waiting at most `max` (a quit's bounded steps,
    /// spec/shell/app.md#R112). Returns whether the file was written.
    pub fn history_flush_within(&self, max: std::time::Duration) -> bool {
        let Some(writer) = &self.browsing.writer else {
            return true;
        };
        let (done, wait) = channel();
        writer.jobs.send(Job::Flush(done)).is_ok() && wait.recv_timeout(max).is_ok()
    }

    /// Keep `edit` to do again over the file's pages, while the file waits for the key.
    fn history_while_waiting(&mut self, edit: impl FnOnce() -> WaitingEdit) {
        if matches!(self.browsing.sealing, Sealing::Waiting) && self.browsing.file.is_some() {
            self.browsing.while_waiting.push(edit());
        }
    }

    fn history_changed(&mut self) {
        if self.browsing.keep_file {
            return;
        }
        if let Some(writer) = &self.browsing.writer {
            let _ = writer.jobs.send(Job::Save(self.browsing.entries.clone()));
        }
    }

    // ----- what is kept --------------------------------------------------------------------

    /// The pages of the history, in no particular order.
    pub fn history_entries(&self) -> Vec<HistoryEntry> {
        self.browsing
            .entries
            .iter()
            .map(|entry| (**entry).clone())
            .collect()
    }

    /// The entry for `url`, as the history keeps URLs ([`Editor::history_url`]).
    pub fn history_entry(&self, url: &str) -> Option<&HistoryEntry> {
        let at = *self.browsing.index.get(url)?;
        self.browsing.entries.get(at).map(|entry| &**entry)
    }

    /// Whether visits are recorded.
    pub fn history_enabled(&self) -> bool {
        self.setting_bool(HISTORY)
    }

    /// Record visits from now on, or not. What is kept stays either way.
    pub fn set_history_enabled(&mut self, on: bool) {
        let _ = self.set_setting(HISTORY, Value::Bool(on));
    }

    /// Whether the search engine's result pages keep their query in the history.
    pub fn history_keep_searches(&self) -> bool {
        self.setting_bool(HISTORY_KEEP_SEARCHES)
    }

    pub fn set_history_keep_searches(&mut self, on: bool) {
        let _ = self.set_setting(HISTORY_KEEP_SEARCHES, Value::Bool(on));
    }

    /// Keep at most `max` pages (at least one); for tests. Pages past it go at once.
    pub fn set_history_max(&mut self, max: usize) {
        self.browsing.max = max.max(1);
        if self.browsing.entries.len() > self.browsing.max {
            self.history_evict(None);
            self.history_changed();
        }
    }

    /// `url` as the history keeps it, or `None` if it is not kept at all: only `http:` and
    /// `https:` pages; no user name, password, fragment, nor query but a search's with
    /// `set-history-keep-searches`.
    pub fn history_url(&self, url: &Url) -> Option<String> {
        if !matches!(url.scheme(), "http" | "https") {
            return None;
        }
        let mut url = url.clone();
        let _ = url.set_username("");
        let _ = url.set_password(None);
        url.set_fragment(None);
        let search = self.history_keep_searches()
            && is_search_page(&self.search_engine(), &url)
            && url.query().is_some_and(|query| !query.is_empty());
        if !search {
            url.set_query(None);
        }
        Some(url.to_string())
    }

    /// Whether a visit of page buffer `buffer` is recorded: history is on and the page is
    /// in the `default` profile.
    fn history_records(&self, buffer: BufferId) -> bool {
        self.history_enabled() && self.web_profile(buffer) == DEFAULT_PROFILE
    }

    /// Page buffer `buffer` has arrived at a new document: record a visit of its URL.
    pub(crate) fn history_visit(&mut self, buffer: BufferId) {
        if self.browsing.unrecorded.remove(&buffer) {
            return;
        }
        if !self.history_records(buffer) {
            return;
        }
        let Some(page) = self.page(buffer) else {
            return;
        };
        let Ok(url) = Url::parse(page.url()) else {
            return;
        };
        let title = page.title().and_then(clean_title);
        if let Some(url) = self.history_url(&url) {
            self.history_record(&url, title);
        }
    }

    /// Page buffer `buffer` has a title now: the history's entry for its URL gets it.
    pub(crate) fn history_title(&mut self, buffer: BufferId) {
        if !self.history_records(buffer) {
            return;
        }
        let Some(page) = self.page(buffer) else {
            return;
        };
        let (Ok(url), Some(title)) = (Url::parse(page.url()), page.title().and_then(clean_title))
        else {
            return;
        };
        let Some(url) = self.history_url(&url) else {
            return;
        };
        let Some(at) = self.browsing.index.get(&url).copied() else {
            return;
        };
        if self.browsing.entries[at].title.as_deref() == Some(title.as_str()) {
            return;
        }
        let entries = Arc::make_mut(&mut self.browsing.entries);
        let mut entry = (*entries[at]).clone();
        entry.title = Some(title);
        entries[at] = Arc::new(entry);
        self.history_changed();
    }

    /// Record a visit of `url`, which is as the history keeps URLs, now. For the host and
    /// tests; pages record themselves.
    pub fn history_record(&mut self, url: &str, title: Option<String>) {
        // See spec/web/browser#R161.
        // A page's script can make URLs of any length (`pushState`): a long one is not
        // kept, so the history file stays within what its reader takes.
        if url.len() > HISTORY_URL_MAX {
            return;
        }
        let now = self.now();
        let title = title.as_deref().and_then(clean_title);
        self.history_while_waiting(|| {
            WaitingEdit::Visit(HistoryEntry {
                url: url.to_owned(),
                title: title.clone(),
                first_visit: now,
                last_visit: now,
                visits: 1,
            })
        });
        let entries = Arc::make_mut(&mut self.browsing.entries);
        match self.browsing.index.get(url) {
            Some(&at) => {
                let mut entry = (*entries[at]).clone();
                entry.visits = entry.visits.saturating_add(1);
                // A stored time from a clock set ahead is not kept over now (R192).
                entry.last_visit = now.max(entry.last_visit);
                entry = clamp_visit_times(entry, now);
                if title.is_some() {
                    entry.title = title;
                }
                entries[at] = Arc::new(entry);
            }
            None => {
                entries.push(Arc::new(HistoryEntry {
                    url: url.to_owned(),
                    title,
                    first_visit: now,
                    last_visit: now,
                    visits: 1,
                }));
                self.browsing
                    .index
                    .insert(url.to_owned(), entries.len() - 1);
            }
        }
        if self.browsing.entries.len() > self.browsing.max {
            self.history_evict(Some(url));
        }
        self.history_changed();
    }

    /// Drop the pages with the lowest frecency until there are a twentieth fewer than the
    /// most kept, never `keep`.
    fn history_evict(&mut self, keep: Option<&str>) {
        let now = self.now();
        let max = self.browsing.max;
        let target = max - max / 20;
        let len = self.browsing.entries.len();
        if len <= max {
            return;
        }
        let mut order: Vec<(f64, u64, usize)> = self
            .browsing
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| Some(entry.url.as_str()) != keep)
            .map(|(at, entry)| {
                (
                    frecency(entry.visits, entry.last_visit, now),
                    entry.last_visit,
                    at,
                )
            })
            .collect();
        order.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let mut gone = vec![false; len];
        for (_, _, at) in order.into_iter().take(len - target.max(1)) {
            gone[at] = true;
        }
        let entries = Arc::make_mut(&mut self.browsing.entries);
        let mut at = 0;
        entries.retain(|_| {
            let keep = !gone[at];
            at += 1;
            keep
        });
        self.browsing.reindex();
    }

    /// Keep in the plain copy (`history.plain.bak`) only the pages `keep` says: what is
    /// forgotten is forgotten there too, so `history-restore-backup` does not take it back
    /// (spec/web/browser-security.md#R50). A copy left with no page, or that cannot be
    /// read or written again, is removed.
    fn history_backup_retain(&self, keep: impl Fn(&HistoryEntry) -> bool) {
        let Some(file) = self.browsing.file.as_deref() else {
            return;
        };
        let backup = history_backup_file(file);
        let files = self.broker.files();
        if files.link_metadata(&backup).is_err() {
            return;
        }
        let kept = files
            .read(&backup, HISTORY_FILE_LIMIT)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .and_then(|text| history_from_text(&text).ok())
            .map(|pages| {
                pages
                    .into_iter()
                    .filter(|page| keep(page))
                    .map(Arc::new)
                    .collect::<Vec<_>>()
            });
        let written = match kept {
            Some(pages) if !pages.is_empty() => files
                .write_private_here(&backup, history_text(&pages).as_bytes())
                .is_ok(),
            _ => false,
        };
        if !written {
            let _ = files.remove_file(&backup);
        }
    }

    /// The histories set aside keep only the pages `keep` keeps, as the plain copy does
    /// (spec/web/browser-security.md#R53): each that opens with this run's key is written
    /// again without the others (encrypted, as it was) or removed when none is left. One
    /// that does not open this run cannot be changed; a mark beside the history
    /// (`history.forgotten`, a time and nothing else) then makes `history-restore-backup`
    /// say that pages deleted since may come back.
    fn history_set_aside_retain(&self, keep: impl Fn(&HistoryEntry) -> bool) {
        let Some(file) = self.browsing.file.as_deref() else {
            return;
        };
        let files = self.broker.files();
        let seal = match &self.browsing.sealing {
            Sealing::Sealed(seal) => Some(seal.clone()),
            _ => None,
        };
        let now = self.now();
        let mut unopened = 0;
        for aside in self.history_set_aside(file) {
            let opened = files
                .read(&aside, HISTORY_FILE_LIMIT)
                .ok()
                .and_then(|bytes| {
                    let sealed = bytes.strip_prefix(SEALED_HEADER)?;
                    let text = seal.as_ref()?.decrypt_older(seal::HISTORY, sealed).ok()?;
                    history_from_text(&String::from_utf8(text).ok()?).ok()
                });
            let Some(pages) = opened else {
                unopened += 1;
                continue;
            };
            let kept: Vec<_> = pages
                .into_iter()
                .filter(|p| keep(p))
                .map(Arc::new)
                .collect();
            if kept.is_empty() {
                let _ = files.remove_file(&aside);
                continue;
            }
            let written = seal.as_ref().is_some_and(|seal| {
                history_bytes(&kept, Some(seal.as_ref()), now)
                    .is_ok_and(|bytes| files.write_private_here(&aside, &bytes.0).is_ok())
            });
            // A rewrite that fails (a full disk) never takes the other pages with it: the
            // file is kept as it was, and marked as one a restore may bring a deleted page
            // back from (spec/web/browser.md#R205).
            if !written {
                unopened += 1;
            }
        }
        if unopened > 0 {
            let mark = history_forgotten_file(file);
            let _ = files.write_private_here(&mark, now.to_string().as_bytes());
        }
    }

    /// Forget `url` (as the history keeps it, or as a page shows it). Whether it was there.
    pub fn history_delete(&mut self, url: &str) -> bool {
        let key = match self.browsing.index.contains_key(url) {
            true => url.to_owned(),
            false => match Url::parse(url).ok().and_then(|url| self.history_url(&url)) {
                Some(key) => key,
                None => return false,
            },
        };
        self.history_while_waiting(|| WaitingEdit::Delete(key.clone()));
        self.history_backup_retain(|page| page.url != key);
        self.history_set_aside_retain(|page| page.url != key);
        let Some(at) = self.browsing.index.get(&key).copied() else {
            return false;
        };
        Arc::make_mut(&mut self.browsing.entries).remove(at);
        self.browsing.reindex();
        self.history_changed();
        true
    }

    /// Forget every page, or with `older_than_days`, those not visited for that many days.
    /// Returns how many went.
    pub fn history_clear(&mut self, older_than_days: Option<u64>) -> usize {
        self.history_while_waiting(|| WaitingEdit::Clear(older_than_days));
        let before = self.browsing.entries.len();
        match older_than_days {
            None => {
                self.browsing.entries = Arc::new(Vec::new());
                self.history_backup_retain(|_| false);
                // What was set aside is forgotten with the rest (R50).
                if let Some(file) = self.browsing.file.clone() {
                    for aside in self.history_set_aside(&file) {
                        let _ = self.broker.files().remove_file(&aside);
                    }
                    let _ = self
                        .broker
                        .files()
                        .remove_file(&history_forgotten_file(&file));
                }
                // The hosts HTTPS first remembers are a list of sites visited too
                // (spec/web/browser-security.md#R27).
                self.web_forget_https_hosts(crate::DEFAULT_PROFILE, None);
            }
            Some(days) => {
                let cut = self.now().saturating_sub(days.saturating_mul(DAY));
                Arc::make_mut(&mut self.browsing.entries).retain(|entry| entry.last_visit >= cut);
                self.history_backup_retain(|page| page.last_visit >= cut);
                self.history_set_aside_retain(|page| page.last_visit >= cut);
            }
        }
        self.browsing.reindex();
        let gone = before - self.browsing.entries.len();
        if gone > 0 {
            self.history_changed();
        }
        gone
    }
}

fn yes_no(inv: &crate::command::Invocation, command: &str) -> Result<bool, WireError> {
    match inv.args.first() {
        Some(Value::Bool(on)) => Ok(*on),
        Some(Value::Str(text)) => match text.trim() {
            "yes" | "on" | "t" | "true" => Ok(true),
            "no" | "off" | "nil" | "false" => Ok(false),
            other => Err(WireError::new(
                BAD_INPUT,
                format!("{command} takes yes or no, not {other:?}"),
            )),
        },
        Some(other) if other.is_nil() => Ok(false),
        _ => Err(WireError::new(
            BAD_INPUT,
            format!("{command} takes yes or no"),
        )),
    }
}

/// What `clear-history` was told: `all`, or a number of days.
fn clear_scope(text: &str) -> Result<Option<u64>, WireError> {
    let text = text.trim();
    if text.is_empty() || text == "all" {
        return Ok(None);
    }
    text.parse::<u64>().map(Some).map_err(|_| {
        WireError::new(
            BAD_INPUT,
            format!("Give all or a number of days, not {text:?}"),
        )
    })
}

/// Ask before clearing, then clear.
fn confirm_clear(ed: &mut Editor, scope: Option<u64>) -> Result<(), WireError> {
    let question = match scope {
        None => "Forget every page of the history?".to_owned(),
        Some(days) => format!("Forget the pages not visited in the last {days} days?"),
    };
    ed.confirm(&question, move |ed| {
        let gone = ed.history_clear(scope);
        ed.set_message(match gone {
            1 => "1 page forgotten".to_owned(),
            n => format!("{n} pages forgotten"),
        });
        Ok(AfterPrompt::Done)
    })
}

/// The settings.
pub const HISTORY: &str = "history";
pub const HISTORY_KEEP_SEARCHES: &str = "history-keep-searches";

pub(crate) fn install(ed: &mut Editor) {
    ed.define_command(
        Command::new(
            "history-restore-backup",
            Effect::Local,
            "Take back the pages of the plain history kept beside the history file when it was \
             first encrypted (history.plain.bak), and of every history that did not open and \
             was moved aside (history.unopened) that opens with this run's key, an older copy \
             included. Pages there already keep their later visit. The owner's alone.",
            here!(),
        )
        .run(|ed, _| {
            let forgotten = ed.history_forgotten_since();
            let (count, from) = ed.history_restore_backup()?;
            let from: Vec<String> = from.iter().map(|f| f.display().to_string()).collect();
            let since = match forgotten {
                Some(_) => {
                    "; pages deleted while a history set aside did not open may have come back"
                }
                None => "",
            };
            ed.set_message(format!(
                "Took {count} pages back from {}{since}",
                from.join(", ")
            ));
            Ok(())
        }),
    );
    use crate::package::SettingKind;
    use crate::settings::spec;
    ed.define_core_setting(
        spec(
            HISTORY,
            SettingKind::Bool,
            Value::Bool(true),
            "Whether pages of the default profile are recorded in the browsing history. What \
             is kept stays either way; clear-history forgets it.",
        ),
        None,
    );
    ed.define_core_setting(
        spec(
            HISTORY_KEEP_SEARCHES,
            SettingKind::Bool,
            Value::Bool(false),
            "Whether the search engine's result pages keep their query (what was searched \
             for) in the browsing history; without it they are kept as the engine's URL \
             alone, as every other page is kept without its query.",
        ),
        None,
    );
    use Effect::{External, Local};

    prompt::install(ed);
    ed.define_command(
        Command::new(
            "browse-history",
            External,
            "Read a page of the browsing history in the minibuffer, matched as you type (words \
             in any order), most visited and most recent first, and open it as browse-url does. \
             In the prompt, C-. d forgets the selected page.",
            here!(),
        )
        .run(|ed, inv| ed.browse_history(inv.buffer, false)),
    );
    ed.define_command(
        Command::new(
            "history-delete-entry",
            Local,
            "Forget one page of the browsing history. Given a URL, forgets that page; in the \
             browse-history prompt, the selected one; otherwise reads one in the minibuffer.",
            here!(),
        )
        .run(|ed, inv| match inv.args.first() {
            Some(Value::Str(url)) => {
                if ed.history_delete(url) {
                    ed.set_message(format!("Forgot {}", crate::web::shown_url(url)));
                    Ok(())
                } else {
                    Err(history_error(format!("{url} is not in the history")))
                }
            }
            Some(other) => Err(WireError::new(
                BAD_INPUT,
                format!("history-delete-entry takes a URL, not {other:?}"),
            )),
            None if ed.url_prompt_is_history() => ed.url_prompt_delete_selected(),
            None => ed.browse_history(inv.buffer, true),
        }),
    );
    ed.define_command(
        Command::new(
            "clear-history",
            Local,
            "Forget the browsing history after a yes: all of it, or, given a number of days, \
             the pages not visited in that many days. Without an argument, reads all or a \
             number in the minibuffer.",
            here!(),
        )
        .run(|ed, inv| match inv.args.first() {
            Some(Value::Int(days)) => {
                let days = u64::try_from(*days)
                    .map_err(|_| WireError::new(BAD_INPUT, "Give a number of days"))?;
                confirm_clear(ed, Some(days))
            }
            Some(Value::Str(text)) => confirm_clear(ed, clear_scope(text)?),
            Some(other) => Err(WireError::new(
                BAD_INPUT,
                format!("clear-history takes all or a number of days, not {other:?}"),
            )),
            None => ed.prompt(Prompt::call(
                "Clear history (all, or older than how many days): ",
                |ed, answer| {
                    let scope = clear_scope(answer)?;
                    confirm_clear(ed, scope)?;
                    Ok(AfterPrompt::Done)
                },
            )),
        }),
    );
    ed.define_command(
        Command::new(
            "set-history",
            Local,
            "Say whether pages of the default profile are recorded in the browsing history: \
             yes (the default) or no. What is kept stays; clear-history forgets it. From an \
             init file: (run-command \"set-history\" \"no\").",
            here!(),
        )
        .run(|ed, inv| {
            let on = yes_no(inv, "set-history")?;
            ed.set_history_enabled(on);
            ed.set_message(match on {
                true => "Pages are recorded in the history",
                false => "Pages are not recorded in the history",
            });
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "set-history-keep-searches",
            Local,
            "Say whether the search engine's result pages keep their query (what was searched \
             for) in the browsing history: no (the default) keeps them as the engine's URL \
             alone, as every other page is kept without its query.",
            here!(),
        )
        .run(|ed, inv| {
            let on = yes_no(inv, "set-history-keep-searches")?;
            ed.set_history_keep_searches(on);
            ed.set_message(match on {
                true => "Searches are kept in the history with what was searched for",
                false => "Searches are kept in the history without what was searched for",
            });
            Ok(())
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Changes that come more often than the quiet delay still get written: by the most
    /// wait after the first of them, not when they stop.
    // spec: web/browser#R176
    #[test]
    fn changes_that_never_stop_are_written_within_the_most_wait() {
        let (jobs, inbox) = channel::<Job>();
        let (wrote, written) = channel::<std::time::Instant>();
        let writer = std::thread::spawn(move || {
            write_loop(
                &inbox,
                Duration::from_millis(100),
                Duration::from_millis(300),
                |_| {
                    let _ = wrote.send(std::time::Instant::now());
                },
            );
        });
        let start = std::time::Instant::now();
        // A change every 20 ms for 1 s: the quiet delay of 100 ms never passes.
        while start.elapsed() < Duration::from_secs(1) {
            jobs.send(Job::Save(Arc::new(Vec::new()))).unwrap();
            std::thread::sleep(Duration::from_millis(20));
        }
        let first = written
            .try_recv()
            .expect("written while the changes went on");
        assert!(
            first - start < Duration::from_millis(700),
            "{:?}",
            first - start
        );
        drop(jobs);
        writer.join().unwrap();
    }

    // spec: core/session#R26
    #[test]
    fn the_file_reads_back_what_was_written() {
        let entries: Vec<Arc<HistoryEntry>> = vec![
            Arc::new(HistoryEntry {
                url: "https://a.test/".to_owned(),
                title: Some("A".to_owned()),
                first_visit: 10,
                last_visit: 20,
                visits: 3,
            }),
            Arc::new(HistoryEntry {
                url: "https://b.test/x".to_owned(),
                title: None,
                first_visit: 5,
                last_visit: 30,
                visits: 1,
            }),
        ];
        let text = history_text(&entries);
        assert_eq!(
            text,
            "edom-history 1\n5\t30\t1\thttps://b.test/x\t\n10\t20\t3\thttps://a.test/\tA\n"
        );
        let back = history_from_text(&text).unwrap();
        assert_eq!(back.len(), 2);
        assert_eq!(back[0], *entries[1]);
        assert_eq!(back[1], *entries[0]);
    }

    // spec: core/session#R26, core/session#R33, web/browser#R192
    #[test]
    fn a_newer_file_or_another_file_is_not_read() {
        assert!(history_from_text("edom-history 2\n").is_err());
        // See spec/web/browser#R192.
        let ahead = clamp_visit_times(
            HistoryEntry {
                url: "https://a.example/".to_owned(),
                title: None,
                first_visit: u64::MAX,
                last_visit: 1_000 + 2 * VISIT_AHEAD_MAX,
                visits: 3,
            },
            1_000,
        );
        assert_eq!((ahead.first_visit, ahead.last_visit), (1_000, 1_000));
        let fine = clamp_visit_times(
            HistoryEntry {
                url: "https://a.example/".to_owned(),
                title: None,
                first_visit: 900,
                last_visit: 1_100,
                visits: 3,
            },
            1_000,
        );
        assert_eq!((fine.first_visit, fine.last_visit), (900, 1_100));
        assert!(history_from_text("(edom-session 1)\n").is_err());
        let back = history_from_text("edom-history 1\nbad line\n1\t2\t3\tnot a url\t\n").unwrap();
        assert!(back.is_empty());
    }

    // spec: core/session#R26, web/browser#R84
    #[test]
    fn titles_lose_their_control_characters() {
        assert_eq!(clean_title("a\tb\nc").as_deref(), Some("a b c"));
        assert_eq!(clean_title("  \n "), None);
    }

    // spec: web/browser#R161
    #[test]
    fn a_long_url_is_not_kept_and_the_file_written_is_one_the_reader_takes() {
        let mut ed = Editor::new();
        let long = format!("https://a.example/{}", "x".repeat(HISTORY_URL_MAX));
        ed.history_record(&long, None);
        ed.history_record("https://a.example/short", None);
        let urls: Vec<String> = ed.browsing.entries.iter().map(|e| e.url.clone()).collect();
        assert_eq!(urls, ["https://a.example/short"]);
        // Entries whose text would pass the limit: the least wanted are left out.
        let entries: Vec<Arc<HistoryEntry>> = (0..100u32)
            .map(|i| {
                Arc::new(HistoryEntry {
                    url: format!("https://b.example/{i:03}/{}", "y".repeat(1000)),
                    title: None,
                    first_visit: 0,
                    last_visit: u64::from(i),
                    visits: 1,
                })
            })
            .collect();
        let whole = history_text(&entries).len() as u64;
        let limit = whole / 2;
        let text = history_text_within(&entries, limit, 1000);
        assert!(text.len() as u64 <= limit, "{} > {limit}", text.len());
        let back = history_from_text(&text).unwrap();
        assert!(back.len() > 10, "{}", back.len());
        // The most recent (the most wanted, at equal visits) are the ones kept.
        assert!(back
            .iter()
            .any(|e| e.url.starts_with("https://b.example/099/")));
        assert!(!back
            .iter()
            .any(|e| e.url.starts_with("https://b.example/000/")));
    }

    // spec: web/browser#R85
    #[test]
    fn frecency_grows_with_visits_and_halves_in_thirty_days() {
        let now = 100 * DAY;
        assert!(frecency(10, now, now) > frecency(2, now, now));
        let fresh = frecency(3, now, now);
        let old = frecency(3, now - 30 * DAY, now);
        assert!((old - fresh / 2.0).abs() < 1e-9);
    }

    // spec: web/browser#R83
    #[test]
    fn search_pages_are_known_by_scheme_host_and_path() {
        let startpage = "https://www.startpage.com/search?q=%s";
        assert!(is_search_page(
            startpage,
            &Url::parse("https://www.startpage.com/search?q=rust").unwrap()
        ));
        assert!(!is_search_page(
            startpage,
            &Url::parse("https://www.startpage.com/settings?q=rust").unwrap()
        ));
        assert!(!is_search_page(
            startpage,
            &Url::parse("https://www.startpage.com/search").unwrap()
        ));
    }
}
