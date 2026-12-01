//! What a picker does off the editor's thread: finding the candidates and matching them.
//!
//! A [`Job`] is two threads around one shared state.
//!
//! - The *source* finds candidates and appends them in chunks: it reads the output of
//!   `rg --files`, or walks the directory when there is no `rg`; it cuts a buffer's text into
//!   lines; or, for a live search, it waits for the input to settle, runs `rg` with it and
//!   reads the matches, starting over whenever the input changes.
//! - The *matcher* matches the input against whatever candidates there are so far, in the
//!   style of the minibuffer ([`crate::minibuffer::component_matches`]), and leaves the best
//!   [`LIMIT`] of them, with counts, where [`Job::take`] finds them. It gives up a pass as
//!   soon as the input has changed, and matches only what is new when candidates arrive.
//!
//! The editor's thread does three things, none of which grows with the number of
//! candidates: it sets the input ([`Job::set_query`]: a lock held for a few instructions,
//! and a `kill` for a search), it takes the latest result ([`Job::take`]), and it drops the
//! job, which stops both threads and kills the child. The candidates themselves are freed
//! by the threads.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use ropey::Rope;

use crate::browse::BackgroundWaker;
use crate::fs::FileAccess;
use crate::matching::{Matcher, Order, Ranked};
use crate::minibuffer::{component_matches, Candidate};
use crate::picks::PickOrder;
use crate::process::{ProcessAccess, ProcessCommand, ProcessErrorKind, ProcessHandle};

use super::outline::{definitions, Language};

/// At most this many matching candidates are handed to the minibuffer.
pub const PICKER_LIMIT: usize = 1000;
/// A search is stopped when it has found this many matches.
pub const SEARCH_LIMIT: usize = 20_000;
/// A search starts when the input has this many characters.
pub const SEARCH_MIN_INPUT: usize = 3;
/// How long the input of a search must be left alone before `rg` is started with it. The
/// owner's `consult-async-input-debounce`.
pub const SEARCH_DEBOUNCE: Duration = Duration::from_millis(50);
/// The program that lists and searches.
pub const RIPGREP: &str = "rg";

/// Candidates are appended, and matched, this many at a time.
const CHUNK: usize = 4096;
/// While candidates are arriving, results are handed over at most this often.
const THROTTLE: Duration = Duration::from_millis(15);
/// Directories the walk without `rg` does not enter.
const SKIPPED_DIRS: [&str; 4] = [".git", ".jj", "target", "node_modules"];
/// The walk without `rg` stops after this many files.
const WALK_MAX_FILES: usize = 1_000_000;
/// The walk reads at most this many entries of one directory.
const WALK_MAX_ENTRIES: usize = 100_000;
/// A line is shown up to this many characters.
const LINE_MAX_CHARS: usize = 500;

/// Where a job's candidates come from.
pub(crate) enum Source {
    /// The files below `root`, as paths relative to it.
    Files { root: PathBuf },
    /// The lines of a text that are not blank, starting with line `from` (counted from 0)
    /// and wrapping around.
    Lines { rope: Rope, from: usize },
    /// The matches of the input, a regular expression, in the files below `root`.
    Search { root: PathBuf, debounce: Duration },
    /// The definitions in a text, found by the rules for its language
    /// ([`super::outline`]).
    Outline { rope: Rope, language: Language },
    /// Places found already: what is shown for each and its line, counted from 0.
    Given { items: Vec<(String, usize)> },
    /// Places in files, given (a language server's answer): each shown as its path
    /// relative to `root`, its line number and the text of the line (read here, off the
    /// editor's thread) or its note.
    Places { root: PathBuf, places: Vec<Place> },
}

/// A place in a file, as a language server names one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub path: PathBuf,
    /// Counted from 0.
    pub line: u32,
    /// UTF-16 code units into the line.
    pub character: u32,
    /// Shown instead of the line's text.
    pub note: Option<String>,
}

/// What a candidate stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Target {
    /// A path relative to the root.
    File(String),
    /// A line of the text, counted from 0.
    Line(usize),
    /// A place in a file: the path relative to the root, the line counted from 1 and the
    /// column in bytes counted from 1.
    Match {
        path: String,
        line: usize,
        column: Option<usize>,
    },
}

/// The latest result of a job.
#[derive(Debug)]
pub(crate) struct Update {
    /// The input it is for, as [`Job::set_query`] numbered it.
    pub generation: u64,
    /// The best matches, at most [`PICKER_LIMIT`].
    pub candidates: Vec<Candidate>,
    /// What each of `candidates` stands for.
    pub targets: Vec<Target>,
    pub matched: usize,
    pub total: usize,
    pub running: bool,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Files,
    Lines,
    Search,
    Places,
}

#[derive(Clone)]
struct Item {
    /// What is shown.
    text: Box<str>,
    /// The part that is matched, in lower case, when that differs from the text itself.
    folded: Option<Box<str>>,
    /// Lines: where the matched part starts in `text`. Search: the length of the path.
    key: u32,
    line: u32,
    column: u32,
}

impl Item {
    fn file(path: &str) -> Item {
        Item {
            text: path.into(),
            folded: fold(path),
            key: 0,
            line: 0,
            column: 0,
        }
    }

    fn matched_text(&self) -> &str {
        match &self.folded {
            Some(folded) => folded,
            None => &self.text[self.key as usize..],
        }
    }

    fn target(&self, kind: Kind) -> Target {
        match kind {
            Kind::Files => Target::File(self.text.to_string()),
            Kind::Lines => Target::Line(self.line as usize),
            Kind::Search | Kind::Places => Target::Match {
                path: self.text[..self.key as usize].to_owned(),
                line: self.line as usize,
                column: (self.column > 0).then_some(self.column as usize),
            },
        }
    }
}

/// The text an item is matched as, when it is not its own: lowered and composed (NFC),
/// as the minibuffer's [`crate::matching::fold`] does (spec/input/minibuffer.md#R98).
fn fold(text: &str) -> Option<Box<str>> {
    let folded = crate::matching::fold(text);
    (folded != text).then(|| folded.into())
}

type Chunk = Arc<Vec<Item>>;

struct State {
    query: String,
    /// The candidates so far. Chunks are appended; when they are replaced, `epoch` goes up.
    chunks: Vec<Chunk>,
    epoch: u64,
    total: usize,
    /// The source is still finding candidates.
    running: bool,
    note: Option<String>,
    /// The child that is running for the source, to be killed when it is no longer wanted.
    child: Option<Arc<dyn ProcessHandle>>,
}

struct Shared {
    kind: Kind,
    /// For a list of files: matched with flex and ranked by score and by the owner's
    /// picks (decision 0049). Other lists keep their order.
    ranking: Option<PickOrder>,
    state: Mutex<State>,
    changed: Condvar,
    /// The number of the input in `state.query`. Read without the lock to tell that a pass
    /// is out of date.
    generation: AtomicU64,
    cancelled: AtomicBool,
    outbox: Mutex<Option<Update>>,
    waker: Option<BackgroundWaker>,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    fn wait<'a>(&self, guard: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
        self.changed
            .wait(guard)
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn wait_for<'a>(&self, guard: MutexGuard<'a, State>, time: Duration) -> MutexGuard<'a, State> {
        self.changed
            .wait_timeout(guard, time)
            .unwrap_or_else(PoisonError::into_inner)
            .0
    }

    /// Append candidates. With `generation`, only if the input is still that one.
    fn push(&self, items: Vec<Item>, generation: Option<u64>) {
        if items.is_empty() {
            return;
        }
        let mut state = self.state();
        // Checked under the lock: once the matcher has seen the job cancelled and let go of
        // the candidates, none are added, so that none are left for the editor's thread to
        // free.
        if self.cancelled() || generation.is_some_and(|g| g != self.generation()) {
            drop(state);
            return;
        }
        state.total += items.len();
        state.chunks.push(Arc::new(items));
        drop(state);
        self.changed.notify_all();
    }

    /// The source has found all there is.
    fn finish(&self, note: Option<String>, generation: Option<u64>) {
        let mut state = self.state();
        if generation.is_some_and(|g| g != self.generation()) {
            return;
        }
        state.running = false;
        state.child = None;
        if note.is_some() {
            state.note = note;
        }
        drop(state);
        self.changed.notify_all();
    }
}

/// A picker's background work. Dropping it stops the work.
pub(crate) struct Job {
    shared: Arc<Shared>,
}

impl Job {
    /// Start finding the candidates of `source` and matching the empty input against them.
    pub(crate) fn start(
        source: Source,
        processes: ProcessAccess,
        files: FileAccess,
        waker: Option<BackgroundWaker>,
        picks: PickOrder,
    ) -> Job {
        let kind = match source {
            Source::Files { .. } => Kind::Files,
            Source::Lines { .. } | Source::Outline { .. } | Source::Given { .. } => Kind::Lines,
            Source::Search { .. } => Kind::Search,
            Source::Places { .. } => Kind::Places,
        };
        let shared = Arc::new(Shared {
            kind,
            ranking: (kind == Kind::Files).then_some(picks),
            state: Mutex::new(State {
                query: String::new(),
                chunks: Vec::new(),
                epoch: 0,
                total: 0,
                running: true,
                note: None,
                child: None,
            }),
            changed: Condvar::new(),
            generation: AtomicU64::new(0),
            cancelled: AtomicBool::new(false),
            outbox: Mutex::new(None),
            waker,
        });
        let for_source = shared.clone();
        let source_thread = std::thread::Builder::new()
            .name("edom-pick-source".to_owned())
            .spawn(move || match source {
                Source::Files { root } => list_files(&for_source, &processes, &files, &root),
                Source::Lines { rope, from } => lines(&for_source, &rope, from),
                Source::Search { root, debounce } => {
                    search(&for_source, &processes, &root, debounce);
                }
                Source::Outline { rope, language } => outline(&for_source, &rope, language),
                Source::Given { items } => given(&for_source, items),
                Source::Places { root, places } => {
                    list_places(&for_source, &files, &root, &places);
                }
            });
        let for_matcher = shared.clone();
        let matcher_thread = std::thread::Builder::new()
            .name("edom-pick-match".to_owned())
            .spawn(move || matcher(&for_matcher));
        if let Err(error) = source_thread.and(matcher_thread) {
            // Without its threads the job has nothing to offer but the reason.
            shared.cancelled.store(true, Ordering::Release);
            shared.changed.notify_all();
            *shared.outbox.lock().unwrap_or_else(PoisonError::into_inner) = Some(Update {
                generation: 0,
                candidates: Vec::new(),
                targets: Vec::new(),
                matched: 0,
                total: 0,
                running: false,
                note: Some(format!("Cannot start a thread: {error}")),
            });
        }
        Job { shared }
    }

    /// Set the input and return its number: results are for it when their
    /// [`Update::generation`] is that number. A search that is running for an earlier input
    /// is killed.
    pub(crate) fn set_query(&self, query: &str) -> u64 {
        let mut state = self.shared.state();
        query.clone_into(&mut state.query);
        let generation = self.shared.generation.fetch_add(1, Ordering::AcqRel) + 1;
        let child = match self.shared.kind {
            Kind::Search => {
                state.running = true;
                state.child.take()
            }
            Kind::Files | Kind::Lines | Kind::Places => None,
        };
        drop(state);
        if let Some(child) = child {
            child.kill();
        }
        self.shared.changed.notify_all();
        generation
    }

    /// Every candidate found so far, in the order found, with what it stands for: not only
    /// the best [`PICKER_LIMIT`]. For a search these all match the input searched for. The
    /// lock is held only to take the chunks, which are shared, not copied.
    pub(crate) fn all(&self) -> Vec<(String, Target)> {
        let chunks: Vec<Chunk> = self.shared.state().chunks.clone();
        let kind = self.shared.kind;
        chunks
            .iter()
            .flat_map(|chunk| chunk.iter())
            .map(|item| (item.text.to_string(), item.target(kind)))
            .collect()
    }

    /// Whether it searches (its candidates are the matches of its input, all of them).
    pub(crate) fn is_search(&self) -> bool {
        self.shared.kind == Kind::Search
    }

    /// The latest result, if there is one that has not been taken.
    pub(crate) fn take(&self) -> Option<Update> {
        self.shared
            .outbox
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.shared.cancelled.store(true, Ordering::Release);
        let child = self.shared.state().child.take();
        if let Some(child) = child {
            child.kill();
        }
        self.shared.changed.notify_all();
    }
}

// ----- sources ---------------------------------------------------------------------------------

/// Read `output` line by line. `line` gets each line without its line break, and whether
/// reading the next line may have to wait for the child (nothing more has been read yet);
/// it says whether to go on.
fn read_lines(output: impl std::io::Read, mut line: impl FnMut(&[u8], bool) -> bool) {
    let mut reader = BufReader::with_capacity(64 * 1024, output);
    let mut buffer = Vec::new();
    loop {
        buffer.clear();
        match reader.read_until(b'\n', &mut buffer) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        if buffer.last() == Some(&b'\n') {
            buffer.pop();
        }
        if buffer.last() == Some(&b'\r') {
            buffer.pop();
        }
        if !line(&buffer, reader.buffer().is_empty()) {
            return;
        }
    }
}

/// What `rg` said went wrong, in one line: the line that starts with `error:` if there is
/// one (a pattern it cannot read), otherwise the first line.
fn complaint(stderr: &str) -> String {
    let lines = || stderr.lines().map(str::trim).filter(|l| !l.is_empty());
    let why = lines()
        .find_map(|line| line.strip_prefix("error: "))
        .or_else(|| lines().next())
        .unwrap_or("");
    let why = why.strip_prefix("rg: ").unwrap_or(why);
    match why.is_empty() {
        true => format!("{RIPGREP} failed"),
        false => format!("{RIPGREP}: {why}"),
    }
}

/// List the files below `root` with `rg --files`, which leaves out what ignore files name
/// and hidden files, as `rg` does. Without `rg`, walk the directory.
fn list_files(shared: &Arc<Shared>, processes: &ProcessAccess, files: &FileAccess, root: &Path) {
    let command = ProcessCommand::new(RIPGREP).arg("--files").dir(root);
    let mut note = None;
    match processes.spawn(&command) {
        Ok(mut child) => {
            shared.state().child = Some(child.handle.clone());
            if shared.cancelled() {
                child.handle.kill();
            }
            let mut batch = Vec::with_capacity(CHUNK);
            read_lines(&mut child.output, |line, last| {
                let path = String::from_utf8_lossy(line);
                let path = path.strip_prefix("./").unwrap_or(&path);
                if !path.is_empty() {
                    batch.push(Item::file(path));
                }
                // What has been read is handed on before waiting for more.
                if batch.len() >= CHUNK || last {
                    shared.push(std::mem::take(&mut batch), None);
                }
                !shared.cancelled()
            });
            shared.push(batch, None);
            let exit = child.handle.wait();
            if shared.cancelled() {
                return;
            }
            // 0: files were listed. 1: there are none. Anything else is a failure, but what
            // was listed before it is still offered.
            if !matches!(exit.code, Some(0 | 1)) {
                note = Some(complaint(&exit.stderr));
            }
        }
        // On a host without rg it is said, and nothing is listed: the walk is this
        // machine's (spec/platform/remote-files.md#R95).
        Err(error) if crate::remote::path_looks_remote(root) => note = Some(error.message),
        Err(error) if error.kind == ProcessErrorKind::NotFound => {
            if let Err(why) = walk(shared, files, root) {
                note = Some(why);
            }
        }
        Err(error) => note = Some(error.message),
    }
    if shared.cancelled() {
        return;
    }
    // `rg` lists in the order its threads get to the files: sort, so that the list is the
    // same every time. The matcher goes on with the unsorted chunks meanwhile.
    let unsorted: Vec<Chunk> = shared.state().chunks.clone();
    let mut items: Vec<Item> = Vec::with_capacity(unsorted.iter().map(|c| c.len()).sum());
    for chunk in &unsorted {
        items.extend(chunk.iter().cloned());
    }
    drop(unsorted);
    items.sort_unstable_by(|a, b| a.text.cmp(&b.text));
    let mut chunks = Vec::with_capacity(items.len() / CHUNK + 1);
    let mut items = items.into_iter();
    loop {
        let chunk: Vec<Item> = items.by_ref().take(CHUNK).collect();
        if chunk.is_empty() {
            break;
        }
        chunks.push(Arc::new(chunk));
    }
    let mut state = shared.state();
    if shared.cancelled() {
        drop(state);
        return;
    }
    let old = std::mem::replace(&mut state.chunks, chunks);
    state.epoch += 1;
    drop(state);
    drop(old);
    shared.finish(note, None);
}

/// List the files below `root` through the editor's file access, leaving out
/// [`SKIPPED_DIRS`]. Ignore files are not read. A directory reached twice through links is
/// entered once.
fn walk(shared: &Arc<Shared>, files: &FileAccess, root: &Path) -> Result<(), String> {
    let mut seen = std::collections::HashSet::new();
    let mut pending = vec![String::new()];
    let mut batch = Vec::with_capacity(CHUNK);
    let mut found = 0;
    while let Some(relative) = pending.pop() {
        if shared.cancelled() {
            return Ok(());
        }
        let dir = root.join(&relative);
        let canonical = files.canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        if !seen.insert(canonical) {
            continue;
        }
        let mut entries = match files.list(&dir, WALK_MAX_ENTRIES) {
            Ok(entries) => entries,
            // The root must be readable; a directory below it that is not is passed over.
            Err(error) if relative.is_empty() => return Err(error.message),
            Err(_) => continue,
        };
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        let mut dirs = Vec::new();
        for entry in entries {
            let path = match relative.is_empty() {
                true => entry.name.clone(),
                false => format!("{relative}/{}", entry.name),
            };
            if entry.is_dir {
                if !SKIPPED_DIRS.contains(&entry.name.as_str()) {
                    dirs.push(path);
                }
                continue;
            }
            batch.push(Item::file(&path));
            found += 1;
            if batch.len() >= CHUNK {
                shared.push(std::mem::take(&mut batch), None);
            }
            if found >= WALK_MAX_FILES {
                shared.push(batch, None);
                return Err(format!("Stopped after {WALK_MAX_FILES} files"));
            }
        }
        // Depth first, in name order.
        pending.extend(dirs.into_iter().rev());
    }
    shared.push(batch, None);
    Ok(())
}

/// The lines of `rope` that are not blank, as `number: text`, from line `from` on and then
/// from the top. Only the text is matched.
fn lines(shared: &Arc<Shared>, rope: &Rope, from: usize) {
    let count = rope.len_lines();
    let from = from.min(count.saturating_sub(1));
    let mut batch = Vec::with_capacity(CHUNK);
    for line in (from..count).chain(0..from) {
        let slice = rope.line(line);
        let mut text = String::with_capacity(slice.len_bytes().min(4 * LINE_MAX_CHARS) + 8);
        let number = (line + 1).to_string();
        text.push_str(&number);
        text.push_str(": ");
        let key = text.len();
        let mut blank = true;
        for (at, c) in slice.chars().enumerate() {
            if c == '\n' {
                break;
            }
            if at == LINE_MAX_CHARS {
                text.push('…');
                break;
            }
            blank &= c.is_whitespace();
            text.push(if c == '\t' { ' ' } else { c });
        }
        if blank {
            continue;
        }
        batch.push(Item {
            folded: fold(&text[key..]),
            text: text.into(),
            key: key as u32,
            line: line as u32,
            column: 0,
        });
        if batch.len() >= CHUNK {
            if shared.cancelled() {
                return;
            }
            shared.push(std::mem::take(&mut batch), None);
        }
    }
    shared.push(batch, None);
    shared.finish(None, None);
}

/// An outline item: all of its text is matched.
fn outline_item(text: String, line: usize) -> Item {
    Item {
        folded: fold(&text),
        text: text.into(),
        key: 0,
        line: line as u32,
        column: 0,
    }
}

/// What is said when a text has no definitions.
pub const NO_DEFINITIONS: &str = "No definitions found";

/// The definitions of `rope` in `language`.
fn outline(shared: &Arc<Shared>, rope: &Rope, language: Language) {
    let mut batch = Vec::with_capacity(256);
    let mut found = 0usize;
    definitions(rope, language, |definition| {
        batch.push(outline_item(definition.text, definition.line));
        found += 1;
        if batch.len() >= CHUNK {
            if shared.cancelled() {
                return false;
            }
            shared.push(std::mem::take(&mut batch), None);
        }
        true
    });
    shared.push(batch, None);
    let note = (found == 0).then(|| NO_DEFINITIONS.to_owned());
    shared.finish(note, None);
}

fn given(shared: &Arc<Shared>, items: Vec<(String, usize)>) {
    let none = items.is_empty();
    let items = items
        .into_iter()
        .map(|(text, line)| outline_item(text, line))
        .collect();
    shared.push(items, None);
    shared.finish(none.then(|| NO_DEFINITIONS.to_owned()), None);
}

/// A file larger than this is not read to show the line of a place in it.
const PLACE_FILE_MAX: u64 = 8 * 1024 * 1024;

/// List `places`, reading each file once for the text of their lines.
fn list_places(shared: &Arc<Shared>, files: &FileAccess, root: &Path, places: &[Place]) {
    let mut texts: std::collections::HashMap<&Path, Option<Rope>> =
        std::collections::HashMap::new();
    let mut batch = Vec::with_capacity(places.len().min(CHUNK));
    for place in places {
        if shared.cancelled() {
            return;
        }
        let text = texts.entry(&place.path).or_insert_with(|| {
            files
                .read(&place.path, PLACE_FILE_MAX)
                .ok()
                .map(|bytes| Rope::from_str(&String::from_utf8_lossy(&bytes)))
        });
        let shown_path = place
            .path
            .strip_prefix(root)
            .unwrap_or(&place.path)
            .to_string_lossy()
            .into_owned();
        let (line_text, column) = match text {
            Some(rope) if (place.line as usize) < rope.len_lines() => {
                let line: String = rope
                    .line(place.line as usize)
                    .chars()
                    .take_while(|c| *c != '\n')
                    .take(LINE_MAX_CHARS)
                    .collect();
                let mut units = 0;
                let mut bytes = 0;
                for c in line.chars() {
                    if units >= place.character as usize {
                        break;
                    }
                    units += c.len_utf16();
                    bytes += c.len_utf8();
                }
                (line, bytes + 1)
            }
            _ => (String::new(), place.character as usize + 1),
        };
        let shown = place.note.clone().unwrap_or(line_text);
        let mut text = String::with_capacity(shown_path.len() + shown.len() + 12);
        text.push_str(&shown_path);
        text.push(':');
        text.push_str(&(place.line + 1).to_string());
        text.push_str(": ");
        text.extend(
            shown
                .trim()
                .chars()
                .map(|c| if c == '\t' || c == '\n' { ' ' } else { c }),
        );
        let key = shown_path.len();
        batch.push(Item {
            folded: fold(&text[key..]),
            text: text.into(),
            key: key as u32,
            line: place.line + 1,
            column: column as u32,
        });
        if batch.len() >= CHUNK {
            shared.push(std::mem::take(&mut batch), None);
        }
    }
    shared.push(batch, None);
    shared.finish(None, None);
}

/// The arguments `rg` searches with, before the pattern. Hidden files are searched, smart
/// case and long lines cut as in the owner's `consult-ripgrep-args`; the version control
/// directories, which `--hidden` would bring in, are left out.
const SEARCH_ARGS: [&str; 16] = [
    "--null",
    "--line-number",
    "--column",
    "--no-heading",
    "--color",
    "never",
    "--smart-case",
    "--hidden",
    "--glob",
    "!.git",
    "--glob",
    "!.jj",
    "--max-columns",
    "500",
    "--max-columns-preview",
    "--regexp",
];

/// One line of `rg --null --line-number --column`: `path NUL line:column:text`.
fn parse_match(line: &[u8]) -> Option<Item> {
    let nul = line.iter().position(|byte| *byte == 0)?;
    let path = String::from_utf8_lossy(&line[..nul]);
    let path = path.strip_prefix("./").unwrap_or(&path);
    let rest = String::from_utf8_lossy(&line[nul + 1..]);
    let (number, rest) = rest.split_once(':')?;
    let (column, shown) = rest.split_once(':')?;
    let number: u32 = number.parse().ok()?;
    let column: u32 = column.parse().unwrap_or(0);
    let mut text = String::with_capacity(path.len() + shown.len() + 12);
    text.push_str(path);
    text.push(':');
    text.push_str(&number.to_string());
    text.push_str(": ");
    text.extend(
        shown
            .trim()
            .chars()
            .map(|c| if c == '\t' { ' ' } else { c }),
    );
    Some(Item {
        text: text.into(),
        folded: None,
        key: path.len() as u32,
        line: number,
        column,
    })
}

/// Search the files below `root` for the input, again for every input that is left alone
/// for `debounce`.
fn search(shared: &Arc<Shared>, processes: &ProcessAccess, root: &Path, debounce: Duration) {
    // No input has been searched for yet, not even the first.
    let mut searched = None;
    loop {
        // Wait for an input that has not been searched for, then until it stays.
        let mut state = shared.state();
        while searched == Some(shared.generation()) && !shared.cancelled() {
            state = shared.wait(state);
        }
        let mut generation = shared.generation();
        loop {
            if shared.cancelled() {
                return;
            }
            // The first input is there when the prompt opens: nobody is typing yet.
            if searched.is_none() {
                break;
            }
            let deadline = std::time::Instant::now() + debounce;
            while generation == shared.generation() && !shared.cancelled() {
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                if left.is_zero() {
                    break;
                }
                state = shared.wait_for(state, left);
            }
            if generation == shared.generation() {
                break;
            }
            generation = shared.generation();
        }
        searched = Some(generation);
        let query = state.query.clone();
        let old = std::mem::take(&mut state.chunks);
        state.epoch += 1;
        state.total = 0;
        state.note = None;
        state.running = true;
        drop(state);
        drop(old);
        shared.changed.notify_all();

        let typed = query.trim().chars().count();
        if typed < SEARCH_MIN_INPUT {
            let note = format!("Type {SEARCH_MIN_INPUT} characters to search");
            shared.finish(Some(note), Some(generation));
            continue;
        }
        let command = ProcessCommand::new(RIPGREP)
            .args(SEARCH_ARGS)
            .arg(query)
            .arg("./")
            .dir(root);
        let mut child = match processes.spawn(&command) {
            Ok(child) => child,
            Err(error) => {
                let note = match error.kind {
                    // `rg is not installed on HOST` (R95).
                    _ if crate::remote::path_looks_remote(root) => error.message,
                    ProcessErrorKind::NotFound => {
                        format!("Searching needs ripgrep: there is no {RIPGREP} on PATH")
                    }
                    _ => error.message,
                };
                shared.finish(Some(note), Some(generation));
                continue;
            }
        };
        {
            let mut state = shared.state();
            if generation == shared.generation() && !shared.cancelled() {
                state.child = Some(child.handle.clone());
            } else {
                // The input changed while the child was being started.
                child.handle.kill();
            }
        }
        let mut batch = Vec::with_capacity(256);
        let mut found = 0;
        read_lines(&mut child.output, |line, last| {
            if let Some(item) = parse_match(line) {
                batch.push(item);
                found += 1;
            }
            // What has been read is handed on before waiting for more.
            if batch.len() >= CHUNK || last {
                shared.push(std::mem::take(&mut batch), Some(generation));
            }
            found < SEARCH_LIMIT && generation == shared.generation() && !shared.cancelled()
        });
        shared.push(batch, Some(generation));
        let stopped = found >= SEARCH_LIMIT;
        if stopped {
            child.handle.kill();
        }
        let exit = child.handle.wait();
        // 0: matches. 1: none. 2: an error, which with no match at all is the pattern's.
        let note = if stopped {
            Some(format!("The first {SEARCH_LIMIT} matches"))
        } else if exit.code == Some(2) && found == 0 {
            Some(complaint(&exit.stderr))
        } else {
            None
        };
        shared.finish(note, Some(generation));
    }
}

// ----- matching --------------------------------------------------------------------------------

/// The matches of one input among the candidates of one epoch, as far as they have been
/// looked at.
#[derive(Default)]
struct Matches {
    generation: u64,
    epoch: u64,
    /// The input in lower case, and its components.
    input: String,
    components: Vec<String>,
    /// The chunks looked at.
    chunks: Vec<Chunk>,
    /// Places `(chunk, item)` of the matches by rank, each up to [`PICKER_LIMIT`].
    exact: Vec<(u32, u32)>,
    prefix: Vec<(u32, u32)>,
    other: Vec<(u32, u32)>,
    matched: usize,
    /// A ranked list ([`Shared::ranking`]): its matcher, the owner's picks, and every match
    /// as a sort key whose low bits are its index in `places`.
    ranked: Option<(Matcher, PickOrder)>,
    keys: Vec<u128>,
    places: Vec<(u32, u32)>,
}

impl Matches {
    fn new(generation: u64, epoch: u64, query: &str, ranking: Option<PickOrder>) -> Matches {
        // In the items' form: lowered and composed (R98).
        let input = crate::matching::fold(query.trim());
        Matches {
            generation,
            epoch,
            components: input.split_whitespace().map(str::to_owned).collect(),
            ranked: ranking.map(|picks| (Matcher::new(&input), picks)),
            input,
            ..Matches::default()
        }
    }

    /// [`Matches::feed`] for a ranked list.
    fn feed_ranked(&mut self, at: u32, chunk: &Chunk) {
        let Some((matcher, picks)) = &mut self.ranked else {
            return;
        };
        if !matcher.is_empty() {
            crate::work::count(|work| work.candidates_matched += chunk.len() as u64);
        }
        for (i, item) in chunk.iter().enumerate() {
            let text = item.matched_text();
            let Some(scored) = matcher.matches(text) else {
                continue;
            };
            self.matched += 1;
            let ranked = Ranked {
                index: self.places.len(),
                tier: scored.tier,
                used: picks.get(&*item.text).copied().unwrap_or(u32::MAX),
                score: scored.score,
                // With no input the source's order stands after the picks.
                len: if matcher.is_empty() {
                    0
                } else {
                    text.chars().count()
                },
            };
            self.places.push((at, i as u32));
            self.keys.push(ranked.key(Order::Best));
        }
    }

    /// Match the items of one more chunk. `filter` is off for search results, which all
    /// match what was searched for.
    fn feed(&mut self, chunk: &Chunk, filter: bool) {
        let at = self.chunks.len() as u32;
        self.chunks.push(chunk.clone());
        if self.ranked.is_some() && filter {
            self.feed_ranked(at, chunk);
            return;
        }
        if !filter || self.components.is_empty() {
            let room = PICKER_LIMIT.saturating_sub(self.other.len());
            self.other
                .extend((0..chunk.len().min(room)).map(|i| (at, i as u32)));
            self.matched += chunk.len();
            return;
        }
        crate::work::count(|work| work.candidates_matched += chunk.len() as u64);
        for (i, item) in chunk.iter().enumerate() {
            let text = item.matched_text();
            if !self.components.iter().all(|c| component_matches(text, c)) {
                continue;
            }
            self.matched += 1;
            let rank = if text == self.input {
                &mut self.exact
            } else if text.starts_with(&self.input) {
                &mut self.prefix
            } else {
                &mut self.other
            };
            if rank.len() < PICKER_LIMIT {
                rank.push((at, i as u32));
            }
        }
    }

    fn best(&mut self, kind: Kind) -> (Vec<Candidate>, Vec<Target>) {
        if self.ranked.is_some() {
            if self.keys.len() > PICKER_LIMIT {
                self.keys.select_nth_unstable(PICKER_LIMIT - 1);
            }
            let top = self.keys.len().min(PICKER_LIMIT);
            self.keys[..top].sort_unstable();
            let ranked: Vec<(u32, u32)> = self.keys[..top]
                .iter()
                .map(|key| self.places[*key as u32 as usize])
                .collect();
            return self.candidates_at(ranked.iter(), kind);
        }
        let places = self
            .exact
            .iter()
            .chain(&self.prefix)
            .chain(&self.other)
            .take(PICKER_LIMIT);
        self.candidates_at(places, kind)
    }

    fn candidates_at<'a>(
        &self,
        places: impl Iterator<Item = &'a (u32, u32)>,
        kind: Kind,
    ) -> (Vec<Candidate>, Vec<Target>) {
        let mut candidates = Vec::with_capacity(PICKER_LIMIT.min(self.matched));
        let mut targets = Vec::with_capacity(candidates.capacity());
        for (chunk, item) in places {
            let item = &self.chunks[*chunk as usize][*item as usize];
            candidates.push(Candidate::new(&*item.text));
            targets.push(item.target(kind));
        }
        (candidates, targets)
    }
}

/// What the matcher's last result was computed from.
#[derive(PartialEq, Eq)]
struct Seen {
    generation: u64,
    epoch: u64,
    chunks: usize,
    running: bool,
    note: Option<String>,
}

fn matcher(shared: &Arc<Shared>) {
    let filter = shared.kind != Kind::Search;
    let mut posted: Option<Seen> = None;
    let mut matches = Matches::default();
    let mut state = shared.state();
    loop {
        if shared.cancelled() {
            // The candidates are freed here, not by whoever lets go of the job last.
            let chunks = std::mem::take(&mut state.chunks);
            drop(state);
            drop(chunks);
            return;
        }
        let seen = Seen {
            generation: shared.generation(),
            epoch: state.epoch,
            chunks: state.chunks.len(),
            running: state.running,
            note: state.note.clone(),
        };
        if posted.as_ref() == Some(&seen) {
            state = shared.wait(state);
            continue;
        }
        if matches.generation != seen.generation
            || matches.epoch != seen.epoch
            || matches.chunks.len() > seen.chunks
        {
            let old = std::mem::replace(
                &mut matches,
                Matches::new(
                    seen.generation,
                    seen.epoch,
                    &state.query,
                    shared.ranking.clone(),
                ),
            );
            // Not under the lock: this may free every candidate of an epoch.
            drop(state);
            drop(old);
            state = shared.state();
            if state.epoch != seen.epoch || shared.generation() != seen.generation {
                continue;
            }
        }
        let new: Vec<Chunk> = state.chunks[matches.chunks.len()..seen.chunks].to_vec();
        let total = state.total;
        drop(state);

        let mut current = true;
        for chunk in &new {
            if shared.generation() != seen.generation || shared.cancelled() {
                current = false;
                break;
            }
            matches.feed(chunk, filter);
        }
        if current {
            let (candidates, targets) = matches.best(shared.kind);
            *shared.outbox.lock().unwrap_or_else(PoisonError::into_inner) = Some(Update {
                generation: seen.generation,
                candidates,
                targets,
                matched: matches.matched,
                total,
                running: seen.running,
                note: seen.note.clone(),
            });
            if let Some(waker) = &shared.waker {
                waker();
            }
            // More is coming on top of what is shown: let some of it gather, unless the
            // input changes or the source finishes. The first candidates and the last are
            // never held back.
            let gather = seen.running && total > 0;
            let generation = seen.generation;
            posted = Some(seen);
            state = shared.state();
            if gather {
                let deadline = std::time::Instant::now() + THROTTLE;
                while shared.generation() == generation && !shared.cancelled() && state.running {
                    let left = deadline.saturating_duration_since(std::time::Instant::now());
                    if left.is_zero() {
                        break;
                    }
                    state = shared.wait_for(state, left);
                }
            }
        } else {
            state = shared.state();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(paths: &[&str]) -> Chunk {
        Arc::new(paths.iter().map(|p| Item::file(p)).collect())
    }

    fn texts(matches: &mut Matches) -> Vec<String> {
        matches
            .best(Kind::Files)
            .0
            .into_iter()
            .map(|c| c.text)
            .collect()
    }

    /// A composed input matches a decomposed name and the other way round, in the plain
    /// and the ranked lists (spec/input/minibuffer.md#R98).
    // spec: input/minibuffer#R98
    #[test]
    fn the_pickers_match_in_one_normalisation_form() {
        let decomposed = "notes/cafe\u{301}.md";
        let composed = "notes/caf\u{e9}.md";
        for ranking in [None, Some(Arc::new(Default::default()))] {
            let mut matches = Matches::new(1, 0, "caf\u{e9}", ranking.clone());
            matches.feed(&chunk(&[decomposed, "notes/other.md"]), true);
            assert_eq!(texts(&mut matches), [decomposed], "{ranking:?}");
            let mut matches = Matches::new(1, 0, "Cafe\u{301}", ranking);
            matches.feed(&chunk(&[composed, "notes/other.md"]), true);
            assert_eq!(texts(&mut matches), [composed]);
        }
    }

    #[test]
    fn chunks_are_matched_as_the_minibuffer_matches_and_ranked_the_same() {
        let mut matches = Matches::new(1, 0, " Main ", None);
        matches.feed(&chunk(&["src/main.rs", "README.md", "main"]), true);
        matches.feed(&chunk(&["Main.hs", "docs/domain.md", "x/remain"]), true);
        assert_eq!(matches.matched, 5);
        assert_eq!(
            texts(&mut matches),
            [
                "main",
                "Main.hs",
                "src/main.rs",
                "docs/domain.md",
                "x/remain"
            ]
        );
        // Components in any order, word prefixes and initialisms, as in the minibuffer.
        let mut matches = Matches::new(1, 0, "rs core", None);
        matches.feed(&chunk(&["core/src/lib.rs", "core/Cargo.toml"]), true);
        assert_eq!(texts(&mut matches), ["core/src/lib.rs"]);
        let mut matches = Matches::new(1, 0, "c/s/l", None);
        matches.feed(&chunk(&["core/src/lib.rs", "core/Cargo.toml"]), true);
        assert_eq!(texts(&mut matches), ["core/src/lib.rs"]);
    }

    #[test]
    fn files_are_matched_with_flex_and_ranked_by_picks_then_score() {
        let picks: PickOrder = Arc::new([("core/src/popup.rs".to_owned(), 0)].into());
        let files = ["core/src/minibuffer.rs", "core/src/popup.rs", "src/main.rs"];
        let mut matches = Matches::new(1, 0, "", Some(picks.clone()));
        matches.feed(&chunk(&files), true);
        assert_eq!(
            texts(&mut matches),
            ["core/src/popup.rs", "core/src/minibuffer.rs", "src/main.rs"],
            "the pick first, then the source's order"
        );
        let mut matches = Matches::new(1, 0, "mnbf", Some(picks.clone()));
        matches.feed(&chunk(&files), true);
        assert_eq!(texts(&mut matches), ["core/src/minibuffer.rs"]);
        let mut matches = Matches::new(1, 0, "src", Some(picks));
        matches.feed(&chunk(&files), true);
        assert_eq!(
            texts(&mut matches),
            ["src/main.rs", "core/src/popup.rs", "core/src/minibuffer.rs"],
            "the prefix match, then the pick"
        );
        assert_eq!(matches.matched, 3);
    }

    #[test]
    fn only_the_best_are_kept_but_all_are_counted() {
        let paths: Vec<String> = (0..3 * PICKER_LIMIT).map(|i| format!("f{i}")).collect();
        let refs: Vec<&str> = paths.iter().map(String::as_str).collect();
        let mut matches = Matches::new(1, 0, "", None);
        matches.feed(&chunk(&refs), true);
        assert_eq!(matches.matched, 3 * PICKER_LIMIT);
        assert_eq!(texts(&mut matches).len(), PICKER_LIMIT);
        let mut matches = Matches::new(1, 0, "f1", None);
        matches.feed(&chunk(&refs), true);
        let best = texts(&mut matches);
        assert_eq!(best[0], "f1", "the exact match leads");
        assert_eq!(matches.matched, 1111);
        assert_eq!(best.len(), PICKER_LIMIT);
    }

    #[test]
    fn a_match_line_is_a_path_a_line_a_column_and_the_text() {
        let item = parse_match(b"./core/src/a:b.rs\x0012:7:\tlet x = 1; // a:b").unwrap();
        assert_eq!(&*item.text, "core/src/a:b.rs:12: let x = 1; // a:b");
        assert_eq!(
            item.target(Kind::Search),
            Target::Match {
                path: "core/src/a:b.rs".to_owned(),
                line: 12,
                column: Some(7)
            }
        );
        assert!(parse_match(b"no separator").is_none());
        assert!(parse_match(b"path\x00not a number:1:x").is_none());
    }
}
