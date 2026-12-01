//! What the control Lisp's library asks of a buffer's text (protocol 17, decision 0139):
//! Emacs's regexp searches, run here over the rope with the `regex` crate so that the
//! buffer is not copied to the Lisp; Emacs's line functions; and overlays, the Lisp's
//! ranges of a buffer ([`crate::ranges`]). Offsets are the protocol's, from 0; the Lisp
//! converts to its 1-based positions.

use std::collections::HashMap;

use std::sync::Mutex;
use std::time::{Duration, Instant};

use edom_protocol::{BufferId, Effect, Query, Value, WireError};
use regex::{Regex, RegexBuilder};
use ropey::Rope;

use crate::buffer::{wire_pos, Buffer};
use crate::command::{Command, Invocation};
use crate::editor::Editor;
use crate::here;
use crate::minibuffer::BAD_INPUT;
use crate::ranges::RangeId;

/// The setting that folds case in searches, Emacs's.
pub const CASE_FOLD_SEARCH: &str = "case-fold-search";

/// Who owns the Lisp's overlays among a buffer's ranges.
const OVERLAY_OWNER: &str = "lisp-overlay";
/// The most overlays the runtime may have at once (spec/core/text.md#R68).
pub const OVERLAYS_MAX: usize = 65_536;

/// The Lisp's overlays: its id of each, and the buffer and range it is.
#[derive(Debug, Default)]
pub(crate) struct LispOverlays {
    by_id: HashMap<u64, (BufferId, RangeId)>,
}

fn invalid(why: String) -> WireError {
    WireError::new(BAD_INPUT, why)
}

/// The longest regexp a query takes, in bytes (SEC-0098).
pub const REGEXP_MAX_LEN: usize = 64 * 1024;

/// What a compiled regexp may take, and its lazy DFA's cache (SEC-0098): a pattern that
/// compiles to more is refused rather than built on the editor's thread.
const REGEXP_SIZE_LIMIT: usize = 2 << 20;
const REGEXP_DFA_LIMIT: usize = 4 << 20;

/// How long one search may run on the editor's thread before it gives up (SEC-0098): input
/// must not wait for the Lisp's searches.
pub const SEARCH_BUDGET: Duration = Duration::from_millis(100);

/// The error kind of a search that gave up ([`SEARCH_BUDGET`]).
pub const SEARCH_TOO_LONG: &str = "search-too-long";

/// How a query's regexp is wrapped: as it is, or ending where the text ends (`looking-back`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wrap {
    Plain,
    AtEnd,
}

/// An Emacs regexp for the `regex` crate: `^` and `$` at lines, case folded with `fold`.
pub(crate) fn compile(regexp: &str, fold: bool, wrap: Wrap) -> Result<Regex, WireError> {
    if regexp.len() > REGEXP_MAX_LEN {
        return Err(invalid(format!(
            "Invalid regexp: longer than {REGEXP_MAX_LEN} bytes"
        )));
    }
    let source = crate::evil::align::emacs_regexp_source(regexp).map_err(invalid)?;
    let flags = if fold { "(?mi)" } else { "(?m)" };
    let source = match wrap {
        Wrap::Plain => source,
        Wrap::AtEnd => format!(r"(?:{source})\z"),
    };
    RegexBuilder::new(&format!("{flags}{source}"))
        .size_limit(REGEXP_SIZE_LIMIT)
        .dfa_size_limit(REGEXP_DFA_LIMIT)
        .build()
        .map_err(|error| match error {
            regex::Error::CompiledTooBig(_) => invalid(format!(
                "Invalid regexp: {regexp:?} is too large to search with"
            )),
            _ => invalid(format!("Invalid regexp: {regexp:?}")),
        })
}

/// How many compiled regexps the Lisp's searches keep (decision 0155): a loop of searches
/// uses a few patterns again and again, and compiling one takes 10 to 100 us.
const REGEXPS_KEPT: usize = 32;

/// The compiled regexps of the latest searches, the most recently used first.
#[derive(Debug, Default)]
pub(crate) struct RegexCache {
    kept: Mutex<Vec<(String, bool, Wrap, Regex)>>,
}

impl RegexCache {
    /// `regexp` compiled (folding case with `fold`), from the cache when it was used lately.
    pub(crate) fn get(&self, regexp: &str, fold: bool, wrap: Wrap) -> Result<Regex, WireError> {
        {
            let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(i) = kept
                .iter()
                .position(|(r, f, w, _)| *f == fold && *w == wrap && r == regexp)
            {
                let entry = kept.remove(i);
                let re = entry.3.clone();
                kept.insert(0, entry);
                return Ok(re);
            }
        }
        let re = compile(regexp, fold, wrap)?;
        let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        kept.insert(0, (regexp.to_owned(), fold, wrap, re.clone()));
        kept.truncate(REGEXPS_KEPT);
        Ok(re)
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.kept.lock().map_or(0, |k| k.len())
    }
}

fn too_long() -> WireError {
    WireError::new(
        SEARCH_TOO_LONG,
        format!(
            "the search took longer than {} ms and was stopped",
            SEARCH_BUDGET.as_millis()
        ),
    )
}

// Searching without copying the buffer (decision 0155). The `regex` crate searches a `&str`
// and the rope is in chunks, so a search copies a window of the text where it looks, not
// the buffer: forward from where it starts, doubling while it finds nothing (and sliding
// past `max`), and backward in doubling windows that end where it starts. A window begins
// one character early, so `^`, `\b` and the like see the character before it. A match
// that reaches the end of a window that is not the end of the text searched is not taken:
// its `$` or `\b` may be one the edge made up, or it may be cut short. A match is taken
// only when its window goes on past its start by `margin` and twice its length, and a
// window twice as large finds it again: a match that began earlier, or a better
// alternative at the same start (a greedy `[^x]*` running further), could be longer than
// the window. A match that began earlier and runs past both windows can be missed; a
// greedy match is followed as far as it goes. A backward search is exact: its windows
// end where it starts.

/// The sizes of a search's windows, in bytes.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Windows {
    /// The first window a forward search copies.
    first: usize,
    /// How far past a match's start its window must go to take it, besides twice its length.
    margin: usize,
    /// The largest window a forward search grows to while it finds nothing; then it slides.
    max: usize,
    /// The first window a backward search copies.
    first_back: usize,
}

/// The windows of the Lisp's searches: a search that finds a match near where it starts
/// copies 16 and then 32 KiB, where the buffer was copied.
pub(crate) const WINDOWS: Windows = Windows {
    first: 16 << 10,
    margin: 8 << 10,
    max: 4 << 20,
    first_back: 256,
};

/// A match: the char offsets of each group, `None` for one that did not match.
pub(crate) type Groups = Vec<Option<(usize, usize)>>;

/// The byte where the char at or before byte `b` starts.
fn floor_char(rope: &Rope, b: usize) -> usize {
    let b = b.min(rope.len_bytes());
    rope.char_to_byte(rope.byte_to_char(b))
}

/// The byte where the char at or after byte `b` starts.
fn ceil_char(rope: &Rope, b: usize) -> usize {
    let f = floor_char(rope, b);
    if f < b {
        f + rope.char(rope.byte_to_char(f)).len_utf8()
    } else {
        f
    }
}

/// The byte where the char before byte `b` (a char's start) starts, or 0.
fn char_before(rope: &Rope, b: usize) -> usize {
    if b == 0 {
        0
    } else {
        rope.char_to_byte(rope.byte_to_char(b) - 1)
    }
}

/// Bytes `[a, b)` of the rope (both chars' starts), copied.
fn copy(rope: &Rope, a: usize, b: usize) -> String {
    let mut out = String::with_capacity(b - a);
    for chunk in rope.byte_slice(a..b).chunks() {
        out.push_str(chunk);
    }
    out
}

fn groups_of(rope: &Rope, caps: &regex::Captures<'_>, base: usize) -> Groups {
    caps.iter()
        .map(|g| {
            g.map(|m| {
                (
                    rope.byte_to_char(base + m.start()),
                    rope.byte_to_char(base + m.end()),
                )
            })
        })
        .collect()
}

fn check_deadline(began: Instant) -> Result<(), WireError> {
    if began.elapsed() > SEARCH_BUDGET {
        Err(too_long())
    } else {
        Ok(())
    }
}

/// Whether a match `[s, e)` found in a window ending at byte `he`, which is not the end of
/// the text searched, is the match the whole text has.
fn settled(w: Windows, s: usize, e: usize, he: usize) -> bool {
    e < he && he - s >= w.margin + 2 * (e - s)
}

/// The end of a window of `size` bytes from byte `start`, or `end` if that is nearer.
fn window_end(rope: &Rope, start: usize, size: usize, end: usize) -> usize {
    if end - start <= size {
        end
    } else {
        floor_char(rope, start + size).max(ceil_char(rope, start + 1))
    }
}

/// The first match of `re` that starts at or after char `from` and ends by char `end`:
/// Emacs's `re-search-forward` with `end` its bound.
pub(crate) fn find_forward(
    w: Windows,
    rope: &Rope,
    re: &Regex,
    from: usize,
    end: usize,
) -> Result<Option<Groups>, WireError> {
    let began = Instant::now();
    let end = rope.char_to_byte(end);
    let mut start = rope.char_to_byte(from).min(end);
    let mut size = w.first;
    // What the window before found: a match is taken when a window twice as large finds
    // it again, so that a greedy match running past the smaller is not cut short.
    let mut before: Option<(usize, usize)> = None;
    loop {
        let ctx = char_before(rope, start);
        let he = window_end(rope, start, size, end);
        let hay = copy(rope, ctx, he);
        let at_end = he == end;
        match re.captures_at(&hay, start - ctx) {
            Some(caps) => {
                let m = caps.get(0).expect("group 0");
                let found = (ctx + m.start(), ctx + m.end());
                let again = before == Some(found);
                if at_end || (again && settled(w, found.0, found.1, he)) {
                    return Ok(Some(groups_of(rope, &caps, ctx)));
                }
                before = Some(found);
                // The window grows from the same start, so what it finds stays exact.
                size *= 2;
            }
            None if at_end => return Ok(None),
            None if size < w.max => size *= 2,
            // No match starts before the window's last margin unless it is longer than that.
            None => {
                start = floor_char(rope, he - w.margin).max(ceil_char(rope, start + 1));
                before = None;
            }
        }
        check_deadline(began)?;
    }
}

/// The match of `re` that starts latest, at or after char `lower` and at or before char
/// `from`, and ends by `from`: Emacs's `re-search-backward` with `lower` its bound.
pub(crate) fn find_backward(
    w: Windows,
    rope: &Rope,
    re: &Regex,
    from: usize,
    lower: usize,
) -> Result<Option<Groups>, WireError> {
    let began = Instant::now();
    let from = rope.char_to_byte(from);
    let lower = rope.char_to_byte(lower).min(from);
    // No match starts at or after `known`: the windows before looked there.
    let mut known = from + 1;
    let mut size = w.first_back;
    loop {
        let ws = if from - lower <= size {
            lower
        } else {
            ceil_char(rope, from - size)
        };
        let ctx = char_before(rope, ws);
        let hay = copy(rope, ctx, from);
        let mut at = ws - ctx;
        let mut last = None;
        while at <= hay.len() {
            check_deadline(began)?;
            let Some(m) = re.find_at(&hay, at) else { break };
            if ctx + m.start() >= known {
                break;
            }
            last = Some(m.start());
            at = m.start() + hay[m.start()..].chars().next().map_or(1, char::len_utf8);
        }
        if let Some(s) = last {
            let caps = re.captures_at(&hay, s).expect("a match starts there");
            return Ok(Some(groups_of(rope, &caps, ctx)));
        }
        if ws == lower {
            return Ok(None);
        }
        known = ws;
        size *= 2;
    }
}

/// The match of `re` that starts at char `pos`, if one does: Emacs's `looking-at`.
pub(crate) fn match_at(
    w: Windows,
    rope: &Rope,
    re: &Regex,
    pos: usize,
) -> Result<Option<Groups>, WireError> {
    let began = Instant::now();
    let end = rope.len_bytes();
    let start = rope.char_to_byte(pos);
    let ctx = char_before(rope, start);
    let mut size = w.first;
    // As in [`find_forward`]: a match is taken once a window twice as large agrees.
    let mut before = None;
    loop {
        let he = window_end(rope, start, size, end);
        let hay = copy(rope, ctx, he);
        let at_end = he == end;
        match re.captures_at(&hay, start - ctx) {
            Some(caps) if ctx + caps.get(0).expect("group 0").start() == start => {
                let e = ctx + caps.get(0).expect("group 0").end();
                if at_end || (before == Some(e) && settled(w, start, e, he)) {
                    return Ok(Some(groups_of(rope, &caps, ctx)));
                }
                before = Some(e);
            }
            // A match at `pos`, if there is one, is longer than the margin.
            _ if at_end || he - start >= w.margin => return Ok(None),
            _ => {}
        }
        size *= 2;
        check_deadline(began)?;
    }
}

/// The groups as the protocol answers them: char offsets, `() ()` for a group that did not
/// match.
pub(crate) fn groups_value(groups: &Groups) -> Value {
    let mut out = Vec::with_capacity(groups.len() * 2);
    for g in groups {
        match g {
            Some((s, e)) => {
                out.push(Value::Int(*s as i64));
                out.push(Value::Int(*e as i64));
            }
            None => {
                out.push(Value::nil());
                out.push(Value::nil());
            }
        }
    }
    Value::List(out)
}

impl Editor {
    fn fold_in(&self, buffer: BufferId) -> bool {
        !matches!(
            self.setting_in(CASE_FOLD_SEARCH, buffer),
            Some(Value::Bool(false))
        )
    }

    /// Answer the queries of protocol 17 that read text.
    pub(crate) fn query_text(&self, buffer: BufferId, query: &Query) -> Result<Value, WireError> {
        let buf = self.buf(buffer)?;
        let len = buf.len_chars();
        let check = |pos: u64| -> Result<usize, WireError> {
            let p = wire_pos(pos);
            buf.check_pos(p)?;
            Ok(p)
        };
        let rope = buf.rope();
        match query {
            Query::Search {
                regexp,
                from,
                bound,
                backward,
            } => {
                let from = check(*from)?;
                let re = self
                    .lisp_regexps
                    .get(regexp, self.fold_in(buffer), Wrap::Plain)?;
                let found = if !backward {
                    let end = bound.map_or(Ok(len), check)?.max(from);
                    find_forward(WINDOWS, rope, &re, from, end)?
                } else {
                    let lower = bound.map_or(Ok(0), check)?.min(from);
                    find_backward(WINDOWS, rope, &re, from, lower)?
                };
                Ok(found.map_or_else(Value::nil, |g| groups_value(&g)))
            }
            Query::LookingAt { regexp, pos } => {
                let pos = check(*pos)?;
                let re = self
                    .lisp_regexps
                    .get(regexp, self.fold_in(buffer), Wrap::Plain)?;
                Ok(
                    match_at(WINDOWS, rope, &re, pos)?
                        .map_or_else(Value::nil, |g| groups_value(&g)),
                )
            }
            Query::LookingBack { regexp, pos, limit } => {
                let pos = check(*pos)?;
                let limit = check(*limit)?.min(pos);
                // Emacs's: the match that ends at `pos` and starts latest.
                let re = self
                    .lisp_regexps
                    .get(regexp, self.fold_in(buffer), Wrap::AtEnd)?;
                Ok(find_backward(WINDOWS, rope, &re, pos, limit)?
                    .map_or_else(Value::nil, |g| groups_value(&g)))
            }
            Query::ForwardLine { pos, n } => {
                let (to, shortage) = forward_line(buf, check(*pos)?, *n);
                Ok(Value::List(vec![
                    Value::Int(to as i64),
                    Value::Int(shortage),
                ]))
            }
            Query::LineEnd { pos } => {
                let pos = check(*pos)?;
                Ok(Value::Int(buf.line_end(buf.line_of(pos)) as i64))
            }
            Query::LineNumber { pos } => {
                let pos = check(*pos)?;
                Ok(Value::Int(buf.line_of(pos) as i64 + 1))
            }
            Query::CountLines { start, end } => {
                let (a, b) = (check(*start)?, check(*end)?);
                let (a, b) = (a.min(b), a.max(b));
                // From the rope's line index (only a line feed breaks a line, R9): O(log n),
                // not a scan of the range (R80).
                let newlines = rope.char_to_line(b) - rope.char_to_line(a);
                let open_end = b > a && rope.char(b - 1) != '\n';
                Ok(Value::Int((newlines + usize::from(open_end)) as i64))
            }
            Query::Overlay { id } => Ok(match self.lisp_overlays.by_id.get(id) {
                Some((b, range)) if *b == buffer => self
                    .ranges(*b)
                    .iter()
                    .find(|r| r.id == *range)
                    .map_or_else(Value::nil, |r| {
                        Value::List(vec![Value::Int(r.start as i64), Value::Int(r.end as i64)])
                    }),
                _ => Value::nil(),
            }),
            _ => unreachable!("answered elsewhere"),
        }
    }

    /// `reload-init`: the runtime's overlays go with it.
    pub(crate) fn forget_lisp_overlays(&mut self) {
        for (_, (buffer, range)) in std::mem::take(&mut self.lisp_overlays.by_id) {
            self.remove_range(buffer, range);
        }
    }
}

/// Emacs's `forward-line` of `n` lines from `pos`: where it ends and the count of lines it
/// could not move, as cmds.c counts it (a partial last line counts as a line moved).
pub(crate) fn forward_line(buf: &Buffer, pos: usize, n: i64) -> (usize, i64) {
    let line = buf.line_of(pos) as i64;
    let lines = buf.rope().len_lines() as i64;
    if n <= 0 {
        let target = line + n;
        let to = buf.line_start(target.max(0) as usize);
        return (to, target.min(0));
    }
    let available = lines - 1 - line;
    if n <= available {
        return (buf.rope().line_to_char((line + n) as usize), 0);
    }
    let to = buf.len_chars();
    let mut shortage = n - available;
    if to != pos && to > 0 && buf.rope().char(to - 1) != '\n' {
        shortage -= 1;
    }
    (to, shortage)
}

fn overlay_command(ed: &mut Editor, inv: &Invocation, what: &str) -> Result<(), WireError> {
    let id = match inv.args.first() {
        Some(Value::Int(n)) if *n >= 0 => *n as u64,
        _ => {
            return Err(invalid(format!(
                "{what} takes the runtime's overlay id first"
            )))
        }
    };
    let int = |i: usize| match inv.args.get(i) {
        Some(Value::Int(n)) if *n >= 0 => Ok(*n as usize),
        _ => Err(invalid(format!("{what} takes offsets"))),
    };
    match what {
        "overlay-make" => {
            let (start, end) = (int(1)?, int(2)?);
            if !ed.lisp_overlays.by_id.contains_key(&id)
                && ed.lisp_overlays.by_id.len() >= OVERLAYS_MAX
            {
                return Err(invalid(format!("too many overlays ({OVERLAYS_MAX})")));
            }
            // Made again (`move-overlay`), it keeps its face and after-string (R79).
            let mut kept = (None, None);
            if let Some((b, range)) = ed.lisp_overlays.by_id.remove(&id) {
                if let Some(old) = ed.ranges(b).iter().find(|r| r.id == range) {
                    kept = (old.face.clone(), old.after.clone());
                }
                ed.remove_range(b, range);
            }
            let range = ed.add_range(
                inv.buffer,
                start.min(end),
                start.max(end),
                OVERLAY_OWNER,
                kept.0.as_deref(),
                Value::nil(),
            )?;
            if kept.1.is_some() {
                ed.set_range_after(inv.buffer, range, kept.1.as_deref());
            }
            ed.lisp_overlays.by_id.insert(id, (inv.buffer, range));
            Ok(())
        }
        "overlay-face" => {
            let Some((b, range)) = ed.lisp_overlays.by_id.get(&id).copied() else {
                return Err(invalid(format!("overlay {id} is deleted")));
            };
            let face = match inv.args.get(1) {
                Some(Value::Str(f)) => Some(f.clone()),
                _ => None,
            };
            // Only the face changes: the after-string and the range's place among the
            // buffer's ranges stay (R79, as Emacs's `overlay-put`).
            ed.set_range_face(b, range, face.as_deref());
            Ok(())
        }
        "overlay-after-string" => {
            let Some((b, range)) = ed.lisp_overlays.by_id.get(&id).copied() else {
                return Err(invalid(format!("overlay {id} is deleted")));
            };
            let after = match inv.args.get(1) {
                Some(Value::Str(s)) => Some(s.clone()),
                _ => None,
            };
            ed.set_range_after(b, range, after.as_deref());
            Ok(())
        }
        _ => {
            if let Some((b, range)) = ed.lisp_overlays.by_id.remove(&id) {
                ed.remove_range(b, range);
            }
            Ok(())
        }
    }
}

pub(crate) fn install(ed: &mut Editor) {
    ed.define_core_setting(
        crate::settings::spec(
            CASE_FOLD_SEARCH,
            crate::package::SettingKind::Bool,
            Value::Bool(true),
            "Whether searches of the Lisp's (re-search-forward, string-match, looking-at) \
             ignore case, Emacs's case-fold-search. A buffer may have its own value.",
        )
        .local(),
        None,
    );
    for (name, doc) in [
        ("overlay-make", "Make or move an overlay of the Lisp's (make-overlay, move-overlay): its id, start and end."),
        ("overlay-face", "Give an overlay of the Lisp's its face (overlay-put OV 'face FACE)."),
        ("overlay-after-string", "Draw a string after an overlay of the Lisp's (overlay-put OV 'after-string S)."),
        ("overlay-delete", "Delete an overlay of the Lisp's (delete-overlay)."),
    ] {
        ed.define_command(
            Command::new(name, Effect::Local, doc, here!())
                .run(move |ed, inv| overlay_command(ed, inv, name)),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buf(text: &str) -> Buffer {
        Buffer::with_text(1, text)
    }

    // spec: core/text#R47, core/text#R48
    #[test]
    fn forward_line_counts_as_emacs_does() {
        let b = buf("ab\ncd\nef");
        assert_eq!(forward_line(&b, 0, 1), (3, 0));
        assert_eq!(forward_line(&b, 0, 2), (6, 0));
        // The last line has no newline: moving onto its end counts.
        assert_eq!(forward_line(&b, 0, 3), (8, 0));
        assert_eq!(forward_line(&b, 0, 5), (8, 2));
        assert_eq!(forward_line(&b, 4, 0), (3, 0));
        assert_eq!(forward_line(&b, 4, -1), (0, 0));
        assert_eq!(forward_line(&b, 4, -3), (0, -2));
        let ends = buf("ab\n");
        assert_eq!(forward_line(&ends, 3, 1), (3, 1));
    }

    // spec: core/text#R49
    #[test]
    fn a_regexp_too_long_or_too_large_is_refused_not_built() {
        let long = "a".repeat(REGEXP_MAX_LEN + 1);
        assert!(compile(&long, false, Wrap::Plain).is_err());
        // Small to write, huge to compile: nested counted repetitions.
        let huge = r"\(\(a\{1,100\}\)\{1,100\}\)\{1,100\}";
        let refused = compile(huge, false, Wrap::Plain).unwrap_err();
        assert!(refused.message.contains("too large"), "{refused:?}");
        assert!(compile("foo\\|bar", true, Wrap::Plain).is_ok());
    }

    /// Small windows, so that short texts cross many of their edges.
    const SMALL: Windows = Windows {
        first: 64,
        margin: 16,
        max: 256,
        first_back: 8,
    };

    fn re(regexp: &str) -> Regex {
        compile(regexp, false, Wrap::Plain).unwrap()
    }

    fn whole(g: Option<Groups>) -> Option<(usize, usize)> {
        g.and_then(|g| g[0])
    }

    /// The match the whole text has, found over a copy of all of it: what a search over
    /// windows must agree with.
    fn naive_forward(text: &str, re: &Regex, from: usize, end: usize) -> Option<(usize, usize)> {
        let rope = Rope::from_str(text);
        let hay = rope.slice(..end).to_string();
        let m = re.find_at(&hay, rope.char_to_byte(from))?;
        Some((rope.byte_to_char(m.start()), rope.byte_to_char(m.end())))
    }

    fn naive_backward(text: &str, re: &Regex, from: usize, lower: usize) -> Option<(usize, usize)> {
        let rope = Rope::from_str(text);
        let hay = rope.slice(..from).to_string();
        let mut at = rope.char_to_byte(lower);
        let mut last = None;
        while let Some(m) = re.find_at(&hay, at) {
            last = Some(m.start());
            at = m.start() + hay[m.start()..].chars().next().map_or(1, char::len_utf8);
            if at > hay.len() {
                break;
            }
        }
        let m = re.find_at(&hay, last?)?;
        Some((rope.byte_to_char(m.start()), rope.byte_to_char(m.end())))
    }

    /// Text of many windows: lines of words, some with letters of more than one byte.
    fn long_text() -> String {
        let mut text = String::new();
        let mut n = 0u32;
        while text.len() < 40 * SMALL.max {
            n = n.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let word = ["alpha", "βeta", "gamma", "δelta", "end", "x"][(n >> 16) as usize % 6];
            text.push_str(word);
            text.push(if (n >> 8).is_multiple_of(7) {
                '\n'
            } else {
                ' '
            });
        }
        text
    }

    // spec: core/text#R49
    #[test]
    fn searches_over_windows_agree_with_searches_over_the_whole_text() {
        let text = long_text();
        let rope = Rope::from_str(&text);
        let len = rope.len_chars();
        // A greedy match across lines, longer than a window and shorter than two.
        for pattern in [
            "^gamma",
            "end$",
            "\\bx\\b",
            "δelta x",
            "a\nx",
            "zzz",
            "^$",
            "[^z]\\{0,90\\}end",
            "x\\'",
        ] {
            let re = re(pattern);
            for from in (0..len).step_by(len / 37 + 1) {
                assert_eq!(
                    whole(find_forward(SMALL, &rope, &re, from, len).unwrap()),
                    naive_forward(&text, &re, from, len),
                    "forward {pattern:?} from {from}"
                );
                assert_eq!(
                    whole(find_backward(SMALL, &rope, &re, from, 0).unwrap()),
                    naive_backward(&text, &re, from, 0),
                    "backward {pattern:?} from {from}"
                );
            }
        }
    }

    // spec: core/text#R49
    #[test]
    fn a_long_search_finds_what_lies_past_many_windows() {
        let mut text = "a".repeat(3 * SMALL.max);
        text.push_str("needle");
        let rope = Rope::from_str(&text);
        let found = find_forward(SMALL, &rope, &re("needle"), 5, rope.len_chars()).unwrap();
        assert_eq!(whole(found), Some((3 * SMALL.max, 3 * SMALL.max + 6)));
        let back = find_backward(SMALL, &rope, &re("^a"), rope.len_chars(), 0).unwrap();
        assert_eq!(whole(back), Some((0, 1)));
    }

    // spec: core/text#R49
    #[test]
    fn a_match_longer_than_the_first_window_is_found_whole() {
        // `x[^y]*y` runs past the first window and the next.
        let mut text = String::from("x");
        text.push_str(&"-".repeat(SMALL.first * 3));
        text.push_str("y z");
        let rope = Rope::from_str(&text);
        let found = find_forward(SMALL, &rope, &re("x[^y]*y"), 0, rope.len_chars()).unwrap();
        assert_eq!(whole(found), Some((0, SMALL.first * 3 + 2)));
    }

    // spec: core/text#R49
    #[test]
    fn looking_at_sees_the_character_before_point() {
        let rope = Rope::from_str("ab\ncd");
        // Mid-line, `^` is not at a line's start; after the newline it is.
        assert_eq!(whole(match_at(SMALL, &rope, &re("^"), 1).unwrap()), None);
        assert_eq!(
            whole(match_at(SMALL, &rope, &re("^c"), 3).unwrap()),
            Some((3, 4))
        );
        assert_eq!(whole(match_at(SMALL, &rope, &re("\\bb"), 1).unwrap()), None);
        assert_eq!(
            whole(match_at(SMALL, &rope, &re("b$"), 1).unwrap()),
            Some((1, 2))
        );
        // A match after point is not a match at point.
        assert_eq!(whole(match_at(SMALL, &rope, &re("c"), 1).unwrap()), None);
    }

    // spec: lisp/control-library#R108
    // spec: lisp/elisp-lite#R101
    #[test]
    fn a_regexp_means_in_a_core_buffer_what_it_means_in_a_string() {
        // `_` is a symbol constituent, not a word one, as in elisp-lite and Emacs.
        let rope = Rope::from_str("a_b é1");
        let len = rope.len_chars();
        let at = |pattern: &str, from: usize| {
            whole(find_forward(SMALL, &rope, &re(pattern), from, len).unwrap())
        };
        assert_eq!(at("\\w+", 0), Some((0, 1)));
        assert_eq!(at("\\W", 0), Some((1, 2)));
        assert_eq!(at("\\s_", 0), Some((1, 2)));
        assert_eq!(at("\\sw+", 4), Some((4, 6)));
        assert_eq!(at("[[:alpha:]]+", 4), Some((4, 5)));
        assert_eq!(at("[[:word:]]\\{2,\\}", 0), Some((4, 6)));
        assert_eq!(at("b\\{,2\\}", 2), Some((2, 3)));
        // Backreferences need an engine the core does not have: refused, saying so.
        let refused = compile("\\(a\\)\\1", false, Wrap::Plain).unwrap_err();
        assert!(refused.message.contains("Backreferences"), "{refused:?}");
    }

    // spec: core/text#R49
    #[test]
    fn looking_back_takes_the_match_that_starts_latest() {
        let rope = Rope::from_str("one aaa");
        let at_end = compile("a+", false, Wrap::AtEnd).unwrap();
        let len = rope.len_chars();
        assert_eq!(
            whole(find_backward(SMALL, &rope, &at_end, len, 0).unwrap()),
            Some((6, 7))
        );
        // The limit is a start the match may not go before, not where the text begins.
        let line = compile("^o", false, Wrap::AtEnd).unwrap();
        assert_eq!(
            whole(find_backward(SMALL, &rope, &line, 1, 0).unwrap()),
            Some((0, 1))
        );
        let mid = compile("^a", false, Wrap::AtEnd).unwrap();
        assert_eq!(
            whole(find_backward(SMALL, &rope, &mid, 5, 4).unwrap()),
            None
        );
    }

    // spec: core/text#R49
    #[test]
    fn compiled_regexps_are_kept_and_the_oldest_dropped() {
        let cache = RegexCache::default();
        for i in 0..REGEXPS_KEPT + 5 {
            cache.get(&format!("a{i}"), true, Wrap::Plain).unwrap();
        }
        assert_eq!(cache.len(), REGEXPS_KEPT);
        assert!(cache.get("\\(", true, Wrap::Plain).is_err());
        assert_eq!(cache.len(), REGEXPS_KEPT);
    }

    /// The search of protocol 17 as it was before decision 0155: the rope's prefix copied and
    /// the regexp compiled at each call.
    fn old_search_forward(rope: &Rope, regexp: &str, from: usize) -> Option<usize> {
        let re = compile(regexp, true, Wrap::Plain).unwrap();
        let hay = rope.slice(..rope.len_chars()).to_string();
        let start = rope.char_to_byte(from);
        re.captures_at(&hay, start)
            .map(|c| rope.byte_to_char(c.get(0).unwrap().end()))
    }

    /// A `re-search-forward` loop over every line of 1 MB and 10 MB of Rust-like text, as the
    /// core answers it (the round trip to the Lisp is not in it): the way it was, and over
    /// windows with the compiled regexp kept. Recorded in docs/design/measurements.md.
    #[test]
    #[ignore = "a measurement: cargo test --release -p edom-core --lib -- --ignored --nocapture measure_search_loop"]
    fn measure_search_loop() {
        let line = "    let value = compute(alpha, beta); // a comment here\n";
        for mb in [1usize, 10] {
            let text = line.repeat(mb * 1_000_000 / line.len());
            let rope = Rope::from_str(&text);
            let cache = RegexCache::default();
            let lines = rope.len_lines() - 1;
            let regexp = "^ +let \\([a-z]+\\)";
            // The new way, every line.
            let started = Instant::now();
            let mut at = 0;
            let mut found = 0;
            while let Some(g) = {
                let re = cache.get(regexp, true, Wrap::Plain).unwrap();
                find_forward(WINDOWS, &rope, &re, at, rope.len_chars()).unwrap()
            } {
                at = g[0].unwrap().1;
                found += 1;
            }
            let new = started.elapsed();
            assert_eq!(found, lines);
            // The old way, on the first 200 lines only (it is quadratic), scaled.
            let started = Instant::now();
            let mut at = 0;
            for _ in 0..200 {
                at = old_search_forward(&rope, regexp, at).unwrap();
            }
            let old = started.elapsed();
            println!(
                "{mb} MB, {lines} lines: new {:.2} us a search ({:?} for all), old {:.1} us a search",
                new.as_secs_f64() * 1e6 / lines as f64,
                new,
                old.as_secs_f64() * 1e6 / 200.0,
            );
        }
    }
}
