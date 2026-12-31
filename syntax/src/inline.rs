//! The text inside some nodes of a language's tree, read with its second grammar.
//!
//! Markdown is two grammars: one for its blocks, whose tree is the buffer's
//! ([`crate::Syntax`]), and one for the text in a paragraph, a heading or a table's cell
//! (emphasis, code, links). The second is run over the text of the nodes on the lines being
//! drawn, one node at a time, and what it found is kept by that text: a keystroke costs the
//! paragraph it is in, and a paragraph that moved costs nothing.
//!
//! Reading a paragraph takes about a microsecond a byte, and text made for it (nested
//! emphasis that never closes) takes seconds. So the thread that draws reads for at most
//! [`FRAME_BUDGET`]; what does not fit is read on a thread of its own, as a slow parse of
//! the buffer is, and meanwhile the paragraph is drawn as it was before the edit.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use ropey::Rope;
use tree_sitter::{Node, ParseOptions, ParseState, Parser, Point};

use crate::highlight::{captures_in, Inline, Mark};
use crate::Waker;

/// How long one call for highlights reads paragraphs on the calling thread
/// (spec/engine/syntax.md#R60).
pub(crate) const FRAME_BUDGET: Duration = Duration::from_millis(2);
/// How long one paragraph is read on a thread of its own before it is taken to have nothing.
const PARAGRAPH_LIMIT: Duration = Duration::from_millis(250);
/// A paragraph longer than this is read in part: the blocks of this many bytes that the
/// lines asked for touch, and one on each side.
const BLOCK: usize = 4096;
/// What is kept: at most this many paragraphs, of at most this many bytes in all.
const KEPT: usize = 256;
const KEPT_BYTES: usize = 1 << 20;
/// How many paragraphs wait for the thread at once; the oldest go.
const WAITING: usize = 64;

struct Known {
    marks: Arc<[Mark]>,
    used: u64,
}

#[derive(Default)]
struct State {
    known: HashMap<Arc<str>, Known>,
    bytes: usize,
    clock: u64,
    waiting: Vec<Arc<str>>,
    /// The thread is reading.
    running: bool,
    /// It has read something nobody was told of yet.
    arrived: bool,
}

impl State {
    fn find(&mut self, text: &str) -> Option<Arc<[Mark]>> {
        self.clock += 1;
        let known = self.known.get_mut(text)?;
        known.used = self.clock;
        Some(known.marks.clone())
    }

    fn keep(&mut self, text: Arc<str>, marks: Arc<[Mark]>) {
        self.clock += 1;
        let used = self.clock;
        self.bytes += text.len();
        if let Some(old) = self.known.insert(text.clone(), Known { marks, used }) {
            drop(old);
            self.bytes -= text.len();
        }
        if self.known.len() > KEPT || self.bytes > KEPT_BYTES {
            // The half used longest ago goes, so that this is seldom done.
            let mut times: Vec<u64> = self.known.values().map(|k| k.used).collect();
            times.sort_unstable();
            let middle = times[times.len() / 2];
            self.known.retain(|_, k| k.used >= middle);
            self.bytes = self.known.keys().map(|text| text.len()).sum();
        }
    }

    /// What is known of the paragraph `text` was before one edit: the marks of a text that
    /// begins and ends as it does, moved by the difference.
    fn before_edit(&self, text: &str) -> Option<Vec<Mark>> {
        let new = text.as_bytes();
        let (old, known, prefix, suffix) = self
            .known
            .iter()
            .map(|(old, known)| {
                let old = old.as_bytes();
                let room = old.len().min(new.len());
                let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
                let back = old.iter().rev().zip(new.iter().rev());
                let suffix = back.take(room - prefix).take_while(|(a, b)| a == b).count();
                (old, known, prefix, suffix)
            })
            .max_by_key(|(.., prefix, suffix)| prefix + suffix)?;
        // No character is cut.
        let (mut prefix, mut suffix) = (prefix, suffix);
        while !text.is_char_boundary(prefix) {
            prefix -= 1;
        }
        while !text.is_char_boundary(new.len() - suffix) {
            suffix -= 1;
        }
        // The same paragraph, not one that happens to begin alike.
        if (prefix + suffix) * 2 < old.len().max(new.len()) {
            return None;
        }
        let tail = old.len() - suffix;
        let moved = |at: usize| match at {
            at if at >= tail => at + new.len() - old.len(),
            at => at.min(prefix.max(new.len() - suffix)),
        };
        let marks = known.marks.iter().map(|m| Mark {
            start: moved(m.start),
            end: moved(m.end),
            face: m.face,
        });
        Some(marks.filter(|m| m.start < m.end).collect())
    }
}

/// What is known of a buffer's paragraphs.
#[derive(Default)]
pub(crate) struct Paragraphs(Arc<Mutex<State>>);

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Paragraphs {
    /// Whether the thread is reading, or has read something [`Paragraphs::take_arrived`]
    /// has not told of.
    pub fn is_busy(&self) -> bool {
        let state = lock(&self.0);
        state.running || state.arrived
    }

    /// Whether the thread has read what was not known when it was last asked for.
    pub fn take_arrived(&self) -> bool {
        std::mem::take(&mut lock(&self.0).arrived)
    }

    /// What `text` holds, reading it here until `until` at the latest and on a thread
    /// after that. `wait`: read it here however long that takes, up to the limit.
    fn marks(
        &self,
        inline: &'static Inline,
        text: String,
        until: Instant,
        wait: bool,
        waker: Option<&Waker>,
    ) -> Arc<[Mark]> {
        if let Some(marks) = lock(&self.0).find(&text) {
            return marks;
        }
        let text: Arc<str> = text.into();
        let until = if wait {
            Instant::now() + PARAGRAPH_LIMIT
        } else {
            until
        };
        let read = read(inline, &text, until);
        let mut state = lock(&self.0);
        if let Some(marks) = read.or_else(|| wait.then(|| Vec::new().into())) {
            state.keep(text, marks.clone());
            return marks;
        }
        let before = state.before_edit(&text).unwrap_or_default().into();
        if !state.waiting.contains(&text) {
            if state.waiting.len() >= WAITING {
                state.waiting.remove(0);
            }
            state.waiting.push(text);
        }
        if !state.running {
            let (shared, waker) = (Arc::downgrade(&self.0), waker.cloned());
            let spawned = std::thread::Builder::new()
                .name("syntax-inline".to_owned())
                .spawn(move || read_waiting(inline, &shared, waker));
            state.running = spawned.is_ok();
        }
        before
    }
}

/// The thread: read what waits, the newest first, until nothing does or the buffer is gone.
fn read_waiting(inline: &'static Inline, shared: &Weak<Mutex<State>>, waker: Option<Waker>) {
    loop {
        let Some(state) = shared.upgrade() else {
            return;
        };
        let mut state = lock(&state);
        let Some(text) = state.waiting.pop() else {
            state.running = false;
            state.arrived = true;
            break;
        };
        drop(state);
        let marks = read(inline, &text, Instant::now() + PARAGRAPH_LIMIT);
        if let Some(state) = shared.upgrade() {
            lock(&state).keep(text, marks.unwrap_or_else(|| Vec::new().into()));
        }
    }
    if let Some(waker) = waker {
        waker();
    }
}

/// What `text` holds, or `None` if that is not known by `until`.
fn read(inline: &Inline, text: &str, until: Instant) -> Option<Arc<[Mark]>> {
    thread_local! {
        static PARSER: std::cell::RefCell<Parser> = std::cell::RefCell::new(Parser::new());
    }
    if Instant::now() >= until {
        return None;
    }
    let tree = PARSER.with(|parser| {
        let mut parser = parser.borrow_mut();
        parser.set_language(&inline.grammar).ok()?;
        let mut give_up = |_: &ParseState| Instant::now() >= until;
        let options = ParseOptions::new().progress_callback(&mut give_up);
        let mut bytes = |at: usize, _: Point| text.as_bytes().get(at..).unwrap_or_default();
        let tree = parser.parse_with_options(&mut bytes, None, Some(options));
        if tree.is_none() {
            // Do not resume this parse in the next one.
            parser.reset();
        }
        tree
    })?;
    let all = 0..text.len();
    Some(captures_in(&inline.query, &inline.faces, &tree, text.as_bytes(), all).into())
}

/// How the paragraphs of a call for highlights are read.
pub(crate) struct Reading<'a> {
    pub paragraphs: &'a Paragraphs,
    pub until: Instant,
    pub wait: bool,
    pub waker: Option<&'a Waker>,
}

impl<'a> Reading<'a> {
    /// Read each paragraph where it is asked for, however long it takes up to the limit.
    #[cfg(test)]
    pub fn waiting(paragraphs: &'a Paragraphs) -> Reading<'a> {
        Reading {
            paragraphs,
            until: Instant::now(),
            wait: true,
            waker: None,
        }
    }

    /// Paint what the text of `node` holds on `faces`, one face per byte of `rope` from
    /// byte `start` on. The children of kind `inline.gaps` are not text and keep their
    /// faces.
    // See spec/engine/syntax#R59.
    pub fn paint(
        &self,
        inline: &'static Inline,
        node: Node<'_>,
        rope: &Rope,
        start: usize,
        faces: &mut [u8],
    ) {
        let parts = parts(node, inline.gaps, rope, start..start + faces.len());
        let mut text = String::with_capacity(parts.iter().map(|part| part.len()).sum());
        for part in &parts {
            text.extend(rope.byte_slice(part.clone()).chunks());
        }
        if text.is_empty() {
            return;
        }
        let marks = self
            .paragraphs
            .marks(inline, text, self.until, self.wait, self.waker);
        for mark in marks.iter() {
            // Where the mark is in the buffer: in one part, or over several.
            let mut before = 0;
            for part in &parts {
                let a = (part.start + mark.start.saturating_sub(before)).max(start);
                let b = (part.start + mark.end.saturating_sub(before)).min(part.end);
                let b = b.min(start + faces.len());
                if a < b {
                    faces[a - start..b - start].fill(mark.face);
                }
                before += part.len();
            }
        }
    }
}

/// The parts of `node` that are text, near the bytes `shown`: without its children of kind
/// `gaps`, and of a long one only the blocks round `shown` (R60).
fn parts(
    node: Node<'_>,
    gaps: &str,
    rope: &Rope,
    shown: std::ops::Range<usize>,
) -> Vec<std::ops::Range<usize>> {
    let end = node.end_byte().min(rope.len_bytes());
    let begin = node.start_byte().min(end);
    // Blocks counted from the node's start, so that the same text is read while the lines
    // shown move within one.
    let whole = |byte: usize| rope.char_to_byte(rope.byte_to_char(byte));
    let first = (shown.start.saturating_sub(begin) / BLOCK).saturating_sub(1);
    let last = shown.end.saturating_sub(begin) / BLOCK + 2;
    let mut at = whole((begin + first * BLOCK).min(end));
    let to = whole((begin + last * BLOCK).min(end));
    let mut parts = Vec::new();
    let mut walk = node.walk();
    if walk.goto_first_child_for_byte(at).is_some() {
        loop {
            let child = walk.node();
            if child.start_byte() >= to {
                break;
            }
            if child.kind() == gaps {
                parts.push(at..child.start_byte().max(at));
                at = child.end_byte().clamp(at, to);
            }
            if !walk.goto_next_sibling() {
                break;
            }
        }
    }
    parts.push(at..to.max(at));
    parts.retain(|part| !part.is_empty());
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mark(start: usize, end: usize) -> Mark {
        Mark {
            start,
            end,
            face: 1,
        }
    }

    /// A paragraph that is not read yet is drawn as before the edit, its marks moved.
    // spec: engine/syntax#R60
    #[test]
    fn marks_move_with_an_edit() {
        let mut state = State::default();
        state.keep("one **two** three".into(), vec![mark(4, 11)].into());
        state.keep("another one entirely".into(), vec![mark(0, 3)].into());
        let after = |text: &str| state.before_edit(text).unwrap();
        assert_eq!(after("one, **two** three"), [mark(5, 12)], "before it");
        assert_eq!(after("one **twooo** three"), [mark(4, 13)], "in it");
        assert_eq!(after("one **two** thre"), [mark(4, 11)], "after it");
        assert_eq!(after("one ** three"), [mark(4, 6)], "most of it gone");
        assert_eq!(state.before_edit("zzz yyy"), None);
        // Characters that share bytes are not cut.
        state.keep("aaaa é bbbb".into(), vec![mark(5, 7)].into());
        for text in ["aaaa è bbbb", "aaaa ê bbbb", "aaaa  bbbb", "aaaa 漢 bbbb"] {
            for m in state.before_edit(text).unwrap() {
                assert!(text.is_char_boundary(m.start) && text.is_char_boundary(m.end));
            }
        }
    }

    // spec: engine/syntax#R60
    #[test]
    fn what_is_kept_is_bounded() {
        let mut state = State::default();
        for i in 0..2000 {
            let text = format!("{i} {}", "x".repeat(i * 7 % 9000));
            state.keep(text.into(), vec![mark(0, 1)].into());
            assert!(state.known.len() <= KEPT && state.bytes <= KEPT_BYTES);
            assert_eq!(
                state.bytes,
                state.known.keys().map(|t| t.len()).sum::<usize>()
            );
        }
        assert!(state
            .find(&format!("1999 {}", "x".repeat(1999 * 7 % 9000)))
            .is_some());
    }
}
