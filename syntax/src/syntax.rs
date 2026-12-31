//! One buffer's syntax tree, kept in step with its text.
//!
//! The buffer reports each edit as it makes it ([`Syntax::inserted`], [`Syntax::will_delete`]);
//! the tree is edited at once, which only shifts positions, and marked out of date. Before a
//! frame the host calls [`Syntax::update`] with a budget: the incremental parse runs on the
//! calling thread and gives up when the budget is spent. A parse that gives up (the first
//! parse of a large file does) and the first parse of a language, which compiles its
//! query, run on a thread of their own with a snapshot of the rope (cloning a rope is O(1)); the tree they
//! make is picked up by [`Syntax::poll`], with the edits made meanwhile applied to it, so it
//! is incrementally reparsed on the next update. Until then the edited old tree is drawn.

use std::cell::RefCell;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use ropey::Rope;
use tree_sitter::{InputEdit, ParseOptions, ParseState, Parser, Point, Tree};

use crate::highlight::{self, Span};
use crate::inline::{Paragraphs, Reading, FRAME_BUDGET};
use crate::Language;

/// Called from a parse thread when a tree is ready for [`Syntax::poll`].
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// The most edits kept for an in-flight parse (spec/engine/syntax.md#R55).
pub const MAX_JOB_EDITS: usize = 1024;

impl Drop for Syntax {
    /// A buffer killed, or its language changed: its tree is freed off the editor's thread
    /// too (spec/engine/syntax.md#R54).
    fn drop(&mut self) {
        if let Some(tree) = self.tree.take() {
            drop_elsewhere(tree);
        }
    }
}

/// Drop `tree` on a thread of its own. Freeing the tree of a large file takes
/// milliseconds (5 ms for 4,000 paragraphs of Markdown), which the editor's thread is not to
/// pay when a new tree replaces it (EN-0015). Dropped here when the thread cannot start.
fn drop_elsewhere(tree: Tree) {
    static DROPPER: OnceLock<Option<Mutex<Sender<Tree>>>> = OnceLock::new();
    let dropper = DROPPER.get_or_init(|| {
        let (send, trees) = channel::<Tree>();
        std::thread::Builder::new()
            .name("syntax-drop".to_owned())
            .spawn(move || while trees.recv().is_ok() {})
            .ok()
            .map(|_| Mutex::new(send))
    });
    match dropper {
        Some(send) => {
            let sent = send
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .send(tree);
            // The thread is gone: the tree comes back and is dropped here.
            drop(sent);
        }
        None => drop(tree),
    }
}

/// What [`Syntax::update`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Update {
    /// The tree was already up to date.
    Current,
    /// Parsed on the calling thread within the budget.
    Parsed,
    /// A parse thread has it, or had it already.
    Background,
}

/// A parse running on a thread of its own.
struct Job {
    /// In a mutex only so that a buffer can be shared between threads (an editor is
    /// `Sync`); only the editor's thread takes from it.
    result: Mutex<Receiver<(Option<Tree>, Duration)>>,
    /// Edits made since the snapshot the thread parses.
    edits: Vec<InputEdit>,
    /// Set when the job is let go: its parse stops at its next progress callback (R48).
    cancel: Arc<AtomicBool>,
}

impl Drop for Job {
    // See spec/engine/syntax#R48.
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// A reparse that took more than this share of the budget (1/2) on the editor's thread, or
/// on a thread of its own, sends the buffer's next reparses to a thread straight away: a
/// buffer that is slow to reparse (a file of 200,000 lines takes about 2 ms after a
/// keystroke) costs the editor's thread nothing, and its highlights follow a frame later.
/// A reparse on a thread that is fast again brings them back (decision 0117).
const SLOW_SHARE: u32 = 2;

/// A buffer's syntax tree and language.
pub struct Syntax {
    language: Language,
    tree: Option<Tree>,
    /// The text has changed since the tree was parsed.
    stale: bool,
    /// Bumped whenever the tree changes, edits included.
    generation: u64,
    job: Option<Job>,
    /// The last reparse took more than half the budget: reparse on a thread
    /// ([`SLOW_SHARE`]).
    slow: bool,
    /// The budget of the last [`Syntax::update`], to judge a thread's reparse by.
    budget: Duration,
    /// The last lines highlighted: the generation and lines they were for, and their spans.
    /// A frame that moves only the cursor asks for the same again.
    last: Mutex<Option<Highlighted>>,
    /// The last breadcrumbs: the generation and byte they were for, and the crumbs.
    crumbs: Mutex<Option<(u64, usize, Vec<String>)>>,
    /// A job ended without a tree (it gave up, or its thread panicked): no other is
    /// started before the next edit or reset (R49, R50).
    held: bool,
    /// What the second grammar found in the paragraphs drawn (R59).
    paragraphs: Paragraphs,
    /// Told when paragraphs read on a thread are in: the last [`Syntax::update`]'s.
    waker: Option<Waker>,
    /// Paragraphs are read where they are asked for, however long it takes: the host draws
    /// one frame ([`Syntax::finish_now`]).
    wait: bool,
}

type Highlighted = (u64, Range<usize>, Vec<Vec<Span>>);

impl Clone for Syntax {
    /// The tree, without a parse in flight: a clone whose original was waiting for a
    /// thread is out of date and parses again when updated.
    fn clone(&self) -> Syntax {
        Syntax {
            language: self.language,
            tree: self.tree.clone(),
            stale: self.stale || self.job.is_some(),
            generation: self.generation,
            job: None,
            slow: self.slow,
            budget: self.budget,
            last: Mutex::new(None),
            crumbs: Mutex::new(None),
            held: false,
            paragraphs: Paragraphs::default(),
            waker: None,
            wait: false,
        }
    }
}

impl std::fmt::Debug for Syntax {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Syntax")
            .field("language", &self.language)
            .field("parsed", &self.tree.is_some())
            .field("stale", &self.stale)
            .field("generation", &self.generation)
            .field("parsing", &self.job.is_some())
            .field("slow", &self.slow)
            .finish()
    }
}

thread_local! {
    /// A parser per thread, given the language of each parse.
    static PARSER: RefCell<Parser> = RefCell::new(Parser::new());
}

/// The rope's text from byte `byte` to the end of its chunk.
fn chunk_at(rope: &Rope, byte: usize) -> &[u8] {
    if byte >= rope.len_bytes() {
        return &[];
    }
    let (chunk, chunk_start, _, _) = rope.chunk_at_byte(byte);
    &chunk.as_bytes()[byte - chunk_start..]
}

/// Parse `rope`, incrementally from `old` if given (which must have been edited to match),
/// giving up at `deadline` or once `cancel` is set.
fn parse(
    language: Language,
    rope: &Rope,
    old: Option<&Tree>,
    deadline: Option<Instant>,
    cancel: Option<&AtomicBool>,
) -> Option<Tree> {
    PARSER.with(|parser| {
        let mut parser = parser.borrow_mut();
        parser.set_language(&language.grammar()).ok()?;
        let mut read = |byte: usize, _: Point| chunk_at(rope, byte);
        let mut give_up = |_: &ParseState| {
            deadline.is_some_and(|d| Instant::now() >= d)
                || cancel.is_some_and(|c| c.load(Ordering::Relaxed))
        };
        let options = ParseOptions::new().progress_callback(&mut give_up);
        let tree = parser.parse_with_options(&mut read, old, Some(options));
        if tree.is_none() {
            // Do not resume this parse in the next one, which may be another buffer's.
            parser.reset();
        }
        tree
    })
}

/// Where byte `byte` of `rope` is as a tree-sitter point: line, and byte in the line.
fn point_of(rope: &Rope, byte: usize) -> Point {
    let row = rope.byte_to_line(byte);
    Point::new(row, byte - rope.line_to_byte(row))
}

impl Syntax {
    /// A buffer's syntax in `language`, not parsed yet.
    pub fn new(language: Language) -> Syntax {
        Syntax {
            language,
            tree: None,
            stale: true,
            generation: 0,
            job: None,
            slow: false,
            budget: Duration::ZERO,
            last: Mutex::new(None),
            crumbs: Mutex::new(None),
            held: false,
            paragraphs: Paragraphs::default(),
            waker: None,
            wait: false,
        }
    }

    pub fn language(&self) -> Language {
        self.language
    }

    /// Whether the tree is behind the text, or there is none yet.
    pub fn is_stale(&self) -> bool {
        self.stale
    }

    /// Whether a parse thread is working for this buffer.
    pub fn is_parsing(&self) -> bool {
        self.job.is_some() || self.paragraphs.is_busy()
    }

    /// Changes whenever the tree does, so a cache of highlights can tell it is out of date.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The tree, for tests and tools. It may be behind the text ([`Syntax::is_stale`]).
    pub fn tree(&self) -> Option<&Tree> {
        self.tree.as_ref()
    }

    fn edit(&mut self, edit: InputEdit) {
        if let Some(tree) = &mut self.tree {
            tree.edit(&edit);
        }
        if let Some(job) = &mut self.job {
            if job.edits.len() >= MAX_JOB_EDITS {
                // Past the bound the job is abandoned (R48): the old tree has every edit,
                // and the next update starts afresh, so `poll` never applies more than
                // MAX_JOB_EDITS edits on the editor's thread (spec/engine/syntax.md#R55).
                self.job = None;
            } else {
                job.edits.push(edit);
            }
        }
        self.stale = true;
        self.held = false;
        self.generation += 1;
    }

    /// `chars` characters were inserted at character `pos`; `rope` is the text after.
    pub fn inserted(&mut self, rope: &Rope, pos: usize, chars: usize) {
        if chars == 0 {
            return;
        }
        let start_byte = rope.char_to_byte(pos);
        let new_end_byte = rope.char_to_byte(pos + chars);
        let start = point_of(rope, start_byte);
        self.edit(InputEdit {
            start_byte,
            old_end_byte: start_byte,
            new_end_byte,
            start_position: start,
            old_end_position: start,
            new_end_position: point_of(rope, new_end_byte),
        });
    }

    /// Characters `start..end` are about to be deleted; `rope` is the text before.
    pub fn will_delete(&mut self, rope: &Rope, start: usize, end: usize) {
        if end <= start {
            return;
        }
        let start_byte = rope.char_to_byte(start);
        let old_end_byte = rope.char_to_byte(end);
        let start_position = point_of(rope, start_byte);
        self.edit(InputEdit {
            start_byte,
            old_end_byte,
            new_end_byte: start_byte,
            start_position,
            old_end_position: point_of(rope, old_end_byte),
            new_end_position: start_position,
        });
    }

    /// The whole text was replaced: the tree is dropped and the next update parses afresh.
    pub fn reset(&mut self) {
        // Freed off the editor's thread: a large file's tree takes milliseconds to free
        // (spec/engine/syntax.md#R54).
        if let Some(old) = self.tree.take() {
            drop_elsewhere(old);
        }
        // Dropped: its parse stops at its next progress callback (R48).
        self.job = None;
        self.stale = true;
        self.held = false;
        self.generation += 1;
    }

    /// Bring the tree up to date with `rope`, parsing on this thread for at most `budget`
    /// and handing what does not fit to a thread of its own, which calls `waker` when it is
    /// done. The first parse of a language always goes to a thread, which compiles its
    /// query.
    ///
    /// A buffer whose last reparse took more than half the budget reparses on a thread
    /// straight away ([`SLOW_SHARE`]), and so does every buffer when `budget` is zero.
    pub fn update(&mut self, rope: &Rope, budget: Duration, waker: Option<&Waker>) -> Update {
        self.waker = waker.cloned();
        self.wait = false;
        if self.job.is_some() {
            return Update::Background;
        }
        if !self.stale {
            return Update::Current;
        }
        // See spec/engine/syntax#R49.
        // See spec/engine/syntax#R50.
        // A job that ended without a tree is not followed by another before an edit.
        if self.held {
            return Update::Current;
        }
        if !budget.is_zero() {
            self.budget = budget;
        }
        // The query is compiled by the first parse of a language, off this thread.
        if !self.slow && !budget.is_zero() && highlight::highlights_ready(self.language).is_some() {
            let start = Instant::now();
            let parsed = parse(
                self.language,
                rope,
                self.tree.as_ref(),
                start.checked_add(budget),
                None,
            );
            self.slow = start.elapsed() > budget / SLOW_SHARE;
            if let Some(tree) = parsed {
                if let Some(old) = self.tree.replace(tree) {
                    drop_elsewhere(old);
                }
                self.stale = false;
                self.generation += 1;
                return Update::Parsed;
            }
        }
        self.spawn(rope, waker);
        Update::Background
    }

    /// Whether the last reparse was slow, so the next goes to a thread ([`SLOW_SHARE`]).
    pub fn is_slow(&self) -> bool {
        self.slow
    }

    fn spawn(&mut self, rope: &Rope, waker: Option<&Waker>) {
        let (send, result) = sync_channel(1);
        let (language, rope, old) = (self.language, rope.clone(), self.tree.clone());
        let waker = waker.cloned();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancelled = cancel.clone();
        let spawned = std::thread::Builder::new()
            .name(format!("syntax-{language}"))
            .spawn(move || {
                let _ = highlight::highlights(language);
                let start = Instant::now();
                let tree = parse(language, &rope, old.as_ref(), None, Some(&cancelled));
                // Nobody waits any more if the buffer was reset or dropped.
                if send.send((tree, start.elapsed())).is_ok() {
                    if let Some(waker) = waker {
                        waker();
                    }
                }
            });
        if spawned.is_ok() {
            self.job = Some(Job {
                result: Mutex::new(result),
                edits: Vec::new(),
                cancel,
            });
        }
    }

    /// Take the tree a parse thread has finished, if it has. Returns whether the tree
    /// changed. The edits made while it parsed are applied to it, so it is still stale
    /// after an edit and the next [`Syntax::update`] reparses it incrementally.
    pub fn poll(&mut self) -> bool {
        // Paragraphs read on a thread are drawn as a new tree is (R60).
        let read = self.paragraphs.take_arrived();
        if read {
            self.generation += 1;
        }
        self.poll_job() || read
    }

    fn poll_job(&mut self) -> bool {
        let Some(job) = &self.job else {
            return false;
        };
        let received = job
            .result
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .try_recv();
        match received {
            // See spec/engine/syntax#R49.
            Ok((tree, took)) => {
                let arrived = tree.is_some();
                self.finish(tree, Some(took));
                arrived
            }
            Err(TryRecvError::Empty) => false,
            // See spec/engine/syntax#R50.
            // The thread ended without sending (it panicked): as one that gave up.
            Err(TryRecvError::Disconnected) => {
                self.job = None;
                self.held = true;
                false
            }
        }
    }

    /// The thread's tree is in, and the reparse took `took` (a first parse, without an
    /// old tree, says nothing about the reparses after it).
    fn finish(&mut self, tree: Option<Tree>, took: Option<Duration>) {
        let Some(job) = self.job.take() else {
            return;
        };
        if let (Some(took), Some(_)) = (took, &self.tree) {
            self.slow = took > self.budget / SLOW_SHARE;
        }
        if tree.is_none() && job.edits.is_empty() {
            // Not tried again before the next edit (R49).
            self.held = true;
        }
        if let Some(mut tree) = tree {
            for edit in &job.edits {
                tree.edit(edit);
            }
            self.stale = !job.edits.is_empty();
            if let Some(old) = self.tree.replace(tree) {
                drop_elsewhere(old);
            }
            self.generation += 1;
        }
    }

    /// Wait for a parse thread and then update with no budget: the tree matches `rope`
    /// when this returns. For tests and for hosts that draw one frame and exit.
    pub fn finish_now(&mut self, rope: &Rope) {
        self.wait = true;
        if let Some(job) = &self.job {
            let result = job.result.lock().unwrap_or_else(PoisonError::into_inner);
            let (tree, took) = match result.recv() {
                Ok((tree, took)) => (tree, Some(took)),
                Err(_) => (None, None),
            };
            drop(result);
            self.finish(tree, took);
        }
        if self.stale {
            let _ = highlight::highlights(self.language);
            if let Some(tree) = parse(self.language, rope, self.tree.as_ref(), None, None) {
                self.tree = Some(tree);
                self.stale = false;
                self.generation += 1;
            }
        }
    }

    /// The named definitions around character `pos` of `rope`, outermost first
    /// (`["impl Editor", "fn terminal_wheel"]`): see [`crate::crumbs`]. Empty while there
    /// is no tree, and for a language without them. Kept until the tree or `pos` changes.
    pub fn crumbs(&self, rope: &Rope, pos: usize) -> Vec<String> {
        let Some(tree) = &self.tree else {
            return Vec::new();
        };
        let byte = rope.char_to_byte(pos.min(rope.len_chars()));
        let mut last = self.crumbs.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((generation, at, crumbs)) = &*last {
            if *generation == self.generation && *at == byte {
                return crumbs.clone();
            }
        }
        let crumbs = crate::crumbs::crumbs(self.language, tree, rope, byte);
        *last = Some((self.generation, byte, crumbs.clone()));
        crumbs
    }

    /// Where each of [`Syntax::crumbs`] at `pos` starts, as a character offset of `rope`,
    /// outermost first. Not kept: it is asked for by a command, not each frame.
    pub fn crumb_starts(&self, rope: &Rope, pos: usize) -> Vec<usize> {
        let Some(tree) = &self.tree else {
            return Vec::new();
        };
        let byte = rope.char_to_byte(pos.min(rope.len_chars()));
        crate::crumbs::crumb_places(self.language, tree, rope, byte)
            .into_iter()
            .map(|(_, start)| rope.byte_to_char(start.min(rope.len_bytes())))
            .collect()
    }

    /// The highlight spans of each of `lines` of `rope`, one list per line, in bytes of
    /// the line. Empty lists while there is no tree or the query is not compiled yet.
    /// Costs a query over the lines' range of the tree, not over the buffer.
    pub fn highlight_lines(&self, rope: &Rope, lines: Range<usize>) -> Vec<Vec<Span>> {
        let (Some(tree), Some(highlights)) =
            (&self.tree, highlight::highlights_ready(self.language))
        else {
            return vec![Vec::new(); lines.len()];
        };
        // Every change to the text bumps the generation, so equal keys mean equal spans. A
        // line's spans do not depend on the range asked for, so lines within the cached
        // range are served from it (EN-0011): the frame and the spell checker ask for
        // nearly the same lines, a row or so apart.
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        let reading = Reading {
            paragraphs: &self.paragraphs,
            until: Instant::now() + FRAME_BUDGET,
            wait: self.wait,
            waker: self.waker.as_ref(),
        };
        let query = |range: Range<usize>| {
            highlight::highlight_lines(highlights, tree, rope, range, &reading)
        };
        let (keep, spans) = match last.take() {
            Some((generation, range, cached)) if generation == self.generation => {
                if range.start <= lines.start && lines.end <= range.end {
                    let from = lines.start - range.start;
                    let out = cached[from..from + lines.len()].to_vec();
                    *last = Some((generation, range, cached));
                    return out;
                }
                // Next to or over the cached lines (a scroll, the other asker's range):
                // keep both if that is not much more than was asked for, and query only
                // the lines the cache does not have.
                let union = range.start.min(lines.start)..range.end.max(lines.end);
                let touches = range.start <= lines.end && lines.start <= range.end;
                if touches {
                    let keep = if union.len() <= 2 * lines.len().max(1) {
                        union
                    } else {
                        lines.clone()
                    };
                    let mid = range.start.max(keep.start)..range.end.min(keep.end);
                    let mut spans = Vec::with_capacity(keep.len());
                    if mid.is_empty() {
                        spans = query(keep.clone());
                    } else {
                        spans.extend(query(keep.start..mid.start));
                        spans.extend_from_slice(
                            &cached[mid.start - range.start..mid.end - range.start],
                        );
                        spans.extend(query(mid.end..keep.end));
                    }
                    (keep, spans)
                } else {
                    (lines.clone(), query(lines.clone()))
                }
            }
            _ => (lines.clone(), query(lines.clone())),
        };
        let from = lines.start - keep.start;
        let out = spans[from..from + lines.len()].to_vec();
        *last = Some((self.generation, keep, spans));
        out
    }
}

#[cfg(test)]
mod job_tests {
    use super::*;

    fn big_rust() -> Rope {
        Rope::from_str(&"fn f() { let x = [1, 2, 3]; }\n".repeat(200_000))
    }

    // spec: engine/syntax#R48
    #[test]
    fn a_cancelled_parse_stops_at_once() {
        let rope = big_rust();
        let cancel = AtomicBool::new(true);
        let start = Instant::now();
        assert!(parse(Language::Rust, &rope, None, None, Some(&cancel)).is_none());
        assert!(
            start.elapsed() < Duration::from_millis(500),
            "{:?}",
            start.elapsed()
        );
        // A job let go sets its flag.
        let mut syntax = Syntax::new(Language::Rust);
        assert_eq!(
            syntax.update(&rope, Duration::ZERO, None),
            Update::Background
        );
        let flag = syntax.job.as_ref().map(|job| job.cancel.clone()).unwrap();
        syntax.reset();
        assert!(flag.load(Ordering::Relaxed));
    }

    /// Edits made while a long parse runs are kept for it only up to the bound: past it the
    /// job is let go, so its tree never has more to catch up with on the editor's thread.
    // spec: engine/syntax#R55
    #[test]
    fn a_job_keeps_at_most_the_bound_of_edits_and_is_let_go_past_it() {
        let mut syntax = Syntax::new(Language::Rust);
        // A job still running: its thread has not answered.
        let (_send, result) = sync_channel(1);
        let cancel = Arc::new(AtomicBool::new(false));
        syntax.job = Some(Job {
            result: Mutex::new(result),
            edits: Vec::new(),
            cancel: cancel.clone(),
        });
        let mut text = String::from("fn main() {}\n");
        for n in 0..MAX_JOB_EDITS {
            text.push('x');
            syntax.inserted(&Rope::from_str(&text), 13 + n, 1);
        }
        assert_eq!(
            syntax.job.as_ref().map(|job| job.edits.len()),
            Some(MAX_JOB_EDITS)
        );
        text.push('x');
        syntax.inserted(&Rope::from_str(&text), 13 + MAX_JOB_EDITS, 1);
        assert!(!syntax.is_parsing(), "the job was let go");
        assert!(cancel.load(Ordering::Relaxed), "and told to stop");
    }

    // spec: engine/syntax#R49
    // spec: engine/syntax#R50
    #[test]
    fn a_job_that_ends_without_a_tree_is_not_followed_by_another_before_an_edit() {
        let rope = Rope::from_str("fn main() {}\n");
        let mut syntax = Syntax::new(Language::Rust);
        // A job whose thread ended without sending, as one that panicked does.
        let (send, result) = sync_channel(1);
        drop(send);
        syntax.job = Some(Job {
            result: Mutex::new(result),
            edits: Vec::new(),
            cancel: Arc::new(AtomicBool::new(false)),
        });
        assert!(!syntax.poll(), "no tree arrived");
        assert!(!syntax.is_parsing());
        assert_eq!(syntax.update(&rope, Duration::ZERO, None), Update::Current);
        assert!(!syntax.is_parsing(), "no job before an edit");
        // One that sent no tree likewise.
        let (send, result) = sync_channel(1);
        send.send((None, Duration::ZERO)).unwrap();
        syntax.held = false;
        syntax.job = Some(Job {
            result: Mutex::new(result),
            edits: Vec::new(),
            cancel: Arc::new(AtomicBool::new(false)),
        });
        assert!(!syntax.poll(), "poll is true only when a tree arrived");
        assert_eq!(syntax.update(&rope, Duration::ZERO, None), Update::Current);
        assert!(!syntax.is_parsing());
        // An edit lets it parse again.
        let edited = Rope::from_str("fn main() {}\n\n");
        syntax.inserted(&edited, 13, 1);
        assert_eq!(
            syntax.update(&edited, Duration::ZERO, None),
            Update::Background
        );
    }
}
