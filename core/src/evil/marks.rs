//! Vim's marks and the jump list (EV-0020).
//!
//! - `m{a-z}` sets a mark of the buffer, `m{A-Z}` a global one, which names the buffer too.
//!   `'{mark}` goes to the mark's line (its first non-blank), `` `{mark} `` to the mark
//!   itself. Both are motions, so `d'a` and ``y`b`` work.
//! - Marks are buffer marks ([`crate::Buffer::add_mark`]): text inserted before one moves
//!   it, deleting around it leaves it at the start of the deletion.
//! - Special marks: `'` (where the latest jump started; `''` goes back), `.` (the last
//!   change), `^` (where insert state was last left), `[` and `]` (the bounds of the last
//!   change or yank), `<` and `>` (the last visual selection).
//! - A global mark whose buffer goes keeps the file's path, line and column, and opens the
//!   file again when jumped to. Global marks are kept in the session; a buffer's own marks
//!   too, with the buffer.
//! - The jump list: `G`, `gg`, `%`, `{`, `}`, searches, mark jumps and `:{line}` add the
//!   place they leave. `C-o` goes back along it and `C-i` forward again.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use edom_protocol::{BufferId, WireError};

use crate::buffer::{Change, MarkId};
use crate::editor::Editor;
use crate::evil::commands::{apply_pending, count_of, take_operator, Outcome, Span};
use crate::evil::motion;

/// The jump list keeps at most this many places.
const JUMPS_MAX: usize = 100;

/// Error kind: a mark that is not set.
pub const MARK_NOT_SET: &str = "mark-not-set";

/// A place that follows edits while its buffer exists, and is a file's line and column
/// once it is gone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Place {
    Live {
        buffer: BufferId,
        mark: MarkId,
    },
    File {
        path: PathBuf,
        line: usize,
        col: usize,
    },
}

/// The marks of every buffer, the global marks and the jump list.
#[derive(Debug, Default)]
pub(crate) struct Marks {
    local: HashMap<BufferId, HashMap<char, MarkId>>,
    global: BTreeMap<char, Place>,
    jumps: Vec<Place>,
    /// Where in `jumps` `C-o` and `C-i` are: `jumps.len()` when not walking it.
    at: usize,
}

/// A global mark as the session keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedMark {
    pub name: char,
    pub path: String,
    /// Counting from 0.
    pub line: usize,
    pub col: usize,
}

fn not_set() -> WireError {
    WireError::new(MARK_NOT_SET, "Mark not set")
}

/// Whether `c` names a mark of a buffer that `m` can set.
fn settable_local(c: char) -> bool {
    c.is_ascii_lowercase() || matches!(c, '\'' | '`' | '[' | ']' | '<' | '>')
}

impl Editor {
    // ----- setting -------------------------------------------------------------------------

    /// Set mark `name` of `buffer` to `pos`.
    pub(crate) fn evil_set_local_mark(&mut self, buffer: BufferId, name: char, pos: usize) {
        let name = if name == '`' { '\'' } else { name };
        let existing = self
            .evil
            .marks
            .local
            .get(&buffer)
            .and_then(|marks| marks.get(&name))
            .copied();
        let Some(leaf) = self.tree.buffer_mut(buffer) else {
            return;
        };
        match existing {
            Some(id) if leaf.set_mark(id, pos) => {}
            _ => {
                let id = leaf.add_mark(pos);
                self.evil
                    .marks
                    .local
                    .entry(buffer)
                    .or_default()
                    .insert(name, id);
            }
        }
    }

    /// Where mark `name` of `buffer` is, if it is set.
    pub(crate) fn evil_local_mark(&self, buffer: BufferId, name: char) -> Option<usize> {
        let name = if name == '`' { '\'' } else { name };
        let id = *self.evil.marks.local.get(&buffer)?.get(&name)?;
        self.buffer(buffer)?.mark(id)
    }

    /// Set the global mark `name` to `pos` in `buffer`.
    fn evil_set_global_mark(&mut self, buffer: BufferId, name: char, pos: usize) {
        if let Some(Place::Live { buffer: old, mark }) = self.evil.marks.global.remove(&name) {
            if let Some(leaf) = self.tree.buffer_mut(old) {
                leaf.remove_mark(mark);
            }
        }
        if let Some(place) = self.live_place(buffer, pos) {
            self.evil.marks.global.insert(name, place);
        }
    }

    fn live_place(&mut self, buffer: BufferId, pos: usize) -> Option<Place> {
        let mark = self.tree.buffer_mut(buffer)?.add_mark(pos);
        Some(Place::Live { buffer, mark })
    }

    /// The text of `buffer` changed: `.`, `[` and `]` follow. Called for every logged
    /// edit while evil is on.
    pub(crate) fn evil_note_change(&mut self, buffer: BufferId, changes: &[Change]) {
        if !self.evil.enabled() || Some(buffer) == self.minibuffer_buffer() {
            return;
        }
        let mut bounds: Option<(usize, usize)> = None;
        let mut last = None;
        for change in changes {
            let (pos, added, removed) = match change {
                Change::Insert { pos, text } => (*pos, text.chars().count(), 0),
                Change::Delete { pos, text, .. } => (*pos, 0, text.chars().count()),
                _ => continue,
            };
            last = Some(pos);
            bounds = Some(match bounds {
                None => (pos, pos + added),
                Some((low, high)) => {
                    let high = if pos <= high {
                        (high + added).saturating_sub(removed.min(high - pos))
                    } else {
                        high
                    };
                    (low.min(pos), high.max(pos + added))
                }
            });
        }
        let (Some((low, high)), Some(last)) = (bounds, last) else {
            return;
        };
        self.evil_set_local_mark(buffer, '.', last);
        self.evil_note_change_bounds(buffer, low, high.saturating_sub(1).max(low));
    }

    /// `[` and `]` mark the first and last character of the last change or yank.
    pub(crate) fn evil_note_change_bounds(&mut self, buffer: BufferId, first: usize, last: usize) {
        if !self.evil.enabled() {
            return;
        }
        self.evil_set_local_mark(buffer, '[', first);
        self.evil_set_local_mark(buffer, ']', last);
    }

    /// Insert state is being left: `^` marks where.
    pub(crate) fn evil_note_insert_exit(&mut self) {
        let buffer = self.current;
        if Some(buffer) == self.minibuffer_buffer() {
            return;
        }
        if let Some(point) = self.buffer(buffer).map(crate::Buffer::point) {
            self.evil_set_local_mark(buffer, '^', point);
        }
    }

    /// Visual state is being left: `<` and `>` mark the selection's ends.
    pub(crate) fn evil_note_visual_marks(&mut self) {
        let Some(selection) = self.selection() else {
            return;
        };
        let buffer = selection.buffer;
        if Some(buffer) == self.minibuffer_buffer() {
            return;
        }
        let (low, high) = (
            selection.anchor.min(selection.head),
            selection.anchor.max(selection.head),
        );
        self.evil_set_local_mark(buffer, '<', low);
        self.evil_set_local_mark(buffer, '>', high);
    }

    /// Buffers are about to be removed: their marks go, and global marks and jumps into
    /// them that have a file keep the file's path and place.
    pub(crate) fn evil_marks_before_removal(&mut self, buffers: &[BufferId]) {
        for buffer in buffers {
            self.evil.marks.local.remove(buffer);
        }
        let to_file = |ed: &Editor, place: &Place| -> Option<Place> {
            match place {
                Place::Live { buffer, mark } if buffers.contains(buffer) => {
                    let path = ed.buffer_file(*buffer)?.to_owned();
                    let leaf = ed.buffer(*buffer)?;
                    let pos = leaf.mark(*mark)?;
                    let line = leaf.line_of(pos);
                    Some(Place::File {
                        path,
                        line,
                        col: pos - leaf.line_start(line),
                    })
                }
                other => Some(other.clone()),
            }
        };
        let global = std::mem::take(&mut self.evil.marks.global);
        self.evil.marks.global = global
            .into_iter()
            .filter_map(|(name, place)| Some((name, to_file(self, &place)?)))
            .collect();
        let jumps = std::mem::take(&mut self.evil.marks.jumps);
        let before = jumps.len();
        self.evil.marks.jumps = jumps
            .iter()
            .filter_map(|place| to_file(self, place))
            .collect();
        let gone = before - self.evil.marks.jumps.len();
        self.evil.marks.at = self
            .evil
            .marks
            .at
            .saturating_sub(gone)
            .min(self.evil.marks.jumps.len());
    }

    // ----- reading -------------------------------------------------------------------------

    /// Where `place` is now: its buffer, if it has one, and its position there.
    fn place_pos(&self, place: &Place) -> Option<(BufferId, usize)> {
        match place {
            Place::Live { buffer, mark } => Some((*buffer, self.buffer(*buffer)?.mark(*mark)?)),
            Place::File { path, line, col } => {
                let buffer = self.find_file_buffer(path)?;
                let leaf = self.buffer(buffer)?;
                let line = (*line).min(leaf.len_lines() - 1);
                let pos = (leaf.line_start(line) + col).min(leaf.line_end(line));
                Some((buffer, pos))
            }
        }
    }

    /// The position of mark `name` for a range of an ex command or a motion in `buffer`:
    /// a mark of the buffer, or a global mark in it.
    pub(crate) fn evil_mark_in(&self, buffer: BufferId, name: char) -> Option<usize> {
        if name.is_ascii_uppercase() {
            let (b, pos) = self.place_pos(self.evil.marks.global.get(&name)?)?;
            return (b == buffer).then_some(pos);
        }
        self.evil_local_mark(buffer, name)
    }

    /// Go to `place`, opening its file if its buffer has gone. Returns the buffer and the
    /// position.
    fn goto_place(&mut self, place: &Place) -> Result<(BufferId, usize), WireError> {
        if let Place::File { path, line, col } = place {
            if self.find_file_buffer(path).is_none() {
                let id = self.open_file(path)?;
                let leaf = self.buf(id)?;
                let line = (*line).min(leaf.len_lines() - 1);
                let pos = (leaf.line_start(line) + col).min(leaf.line_end(line));
                return Ok((id, pos));
            }
        }
        let (buffer, pos) = self.place_pos(place).ok_or_else(not_set)?;
        if buffer != self.current {
            self.switch_to_buffer(buffer)?;
        }
        Ok((buffer, pos))
    }

    // ----- the jump list -------------------------------------------------------------------

    /// A jump is about to leave point in the current buffer: add the place to the jump
    /// list, and make it the `'` mark.
    pub(crate) fn evil_push_jump(&mut self) {
        if !self.evil.enabled() || self.minibuffer().is_some() {
            return;
        }
        let buffer = self.current;
        let Some(point) = self.buffer(buffer).map(crate::Buffer::point) else {
            return;
        };
        self.evil_set_local_mark(buffer, '\'', point);
        self.push_jump_place(buffer, point);
        self.evil.marks.at = self.evil.marks.jumps.len();
    }

    fn push_jump_place(&mut self, buffer: BufferId, point: usize) {
        let line = self.buffer(buffer).map(|b| b.line_of(point));
        // One entry per line: an older one for the same line goes.
        let same: Vec<usize> = self
            .evil
            .marks
            .jumps
            .iter()
            .enumerate()
            .filter(|(_, place)| {
                self.place_pos(place).is_some_and(|(b, pos)| {
                    b == buffer && self.buffer(b).map(|l| l.line_of(pos)) == line
                })
            })
            .map(|(i, _)| i)
            .collect();
        for i in same.into_iter().rev() {
            let place = self.evil.marks.jumps.remove(i);
            self.forget_place(&place);
        }
        if let Some(place) = self.live_place(buffer, point) {
            self.evil.marks.jumps.push(place);
        }
        while self.evil.marks.jumps.len() > JUMPS_MAX {
            let place = self.evil.marks.jumps.remove(0);
            self.forget_place(&place);
        }
    }

    fn forget_place(&mut self, place: &Place) {
        if let Place::Live { buffer, mark } = place {
            if let Some(leaf) = self.tree.buffer_mut(*buffer) {
                leaf.remove_mark(*mark);
            }
        }
    }

    /// `C-o` (`back`) and `C-i`: go `count` places back or forward in the jump list.
    fn evil_jump(&mut self, count: usize, back: bool) -> Outcome {
        let marks = &self.evil.marks;
        if back && marks.at == marks.jumps.len() {
            // Leaving the end of the list: where point is now can be come back to.
            let buffer = self.current;
            let point = self.buf(buffer)?.point();
            self.push_jump_place(buffer, point);
            self.evil.marks.at = self.evil.marks.jumps.len() - 1;
        }
        let at = self.evil.marks.at;
        let target = if back {
            at.checked_sub(count)
        } else {
            at.checked_add(count)
                .filter(|t| *t < self.evil.marks.jumps.len())
        };
        let Some(target) = target else {
            return Ok(());
        };
        let place = self.evil.marks.jumps[target].clone();
        self.evil.marks.at = target;
        let (buffer, pos) = self.goto_place(&place)?;
        self.set_point(buffer, pos)
    }

    // ----- lists ---------------------------------------------------------------------------

    /// The marks set, as `:marks` lists them: name, line (from 1), column, and the file or
    /// the line's text.
    pub(crate) fn evil_marks_list(&self, buffer: BufferId) -> Vec<(char, usize, usize, String)> {
        let mut out = Vec::new();
        let line_text = |b: BufferId, pos: usize| -> (usize, usize, String) {
            let Some(leaf) = self.buffer(b) else {
                return (0, 0, String::new());
            };
            let line = leaf.line_of(pos);
            let start = leaf.line_start(line);
            let text = leaf
                .substring(start, leaf.line_end(line))
                .unwrap_or_default();
            (line + 1, pos - start, text.trim().to_owned())
        };
        if let Some(local) = self.evil.marks.local.get(&buffer) {
            let mut names: Vec<char> = local.keys().copied().collect();
            names.sort_by_key(|c| (!c.is_ascii_lowercase(), *c));
            for name in names {
                if let Some(pos) = self.evil_local_mark(buffer, name) {
                    let (line, col, text) = line_text(buffer, pos);
                    out.push((name, line, col, text));
                }
            }
        }
        for (name, place) in &self.evil.marks.global {
            match (place, self.place_pos(place)) {
                (_, Some((b, pos))) => {
                    let (line, col, text) = line_text(b, pos);
                    let what = match self.buffer_file(b) {
                        Some(path) if b != buffer => self.abbreviate_path(path),
                        _ => text,
                    };
                    out.push((*name, line, col, what));
                }
                (Place::File { path, line, col }, None) => {
                    out.push((*name, line + 1, *col, self.abbreviate_path(path)));
                }
                _ => {}
            }
        }
        out
    }

    /// `:delm {marks}`: remove the named marks (`a`, `a-d`, `A`) of `buffer`, or with
    /// `all` every lowercase mark of the buffer (`:delm!`).
    pub(crate) fn evil_delete_marks(
        &mut self,
        buffer: BufferId,
        names: &str,
        all: bool,
    ) -> Result<(), WireError> {
        let mut doomed: Vec<char> = Vec::new();
        if all {
            if let Some(local) = self.evil.marks.local.get(&buffer) {
                doomed.extend(local.keys().filter(|c| c.is_ascii_lowercase()));
            }
        }
        let chars: Vec<char> = names.chars().filter(|c| !c.is_whitespace()).collect();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            if i + 2 < chars.len() && chars[i + 1] == '-' {
                let end = chars[i + 2];
                let same_kind = (c.is_ascii_lowercase() && end.is_ascii_lowercase())
                    || (c.is_ascii_uppercase() && end.is_ascii_uppercase());
                if !same_kind || end < c {
                    return Err(WireError::new(
                        crate::minibuffer::BAD_INPUT,
                        format!("Invalid argument: {names}"),
                    ));
                }
                doomed.extend(c..=end);
                i += 3;
                continue;
            }
            if !(c.is_ascii_alphabetic() || "'`[]<>.^\"".contains(c)) {
                return Err(WireError::new(
                    crate::minibuffer::BAD_INPUT,
                    format!("Invalid argument: {names}"),
                ));
            }
            doomed.push(c);
            i += 1;
        }
        for name in doomed {
            if name.is_ascii_uppercase() {
                if let Some(place) = self.evil.marks.global.remove(&name) {
                    self.forget_place(&place);
                }
                continue;
            }
            let name = if name == '`' { '\'' } else { name };
            let id = self
                .evil
                .marks
                .local
                .get_mut(&buffer)
                .and_then(|marks| marks.remove(&name));
            if let (Some(id), Some(leaf)) = (id, self.tree.buffer_mut(buffer)) {
                leaf.remove_mark(id);
            }
        }
        Ok(())
    }

    // ----- the session ---------------------------------------------------------------------

    /// The global marks as the session keeps them.
    pub(crate) fn evil_saved_marks(&self) -> Vec<SavedMark> {
        self.evil
            .marks
            .global
            .iter()
            .filter_map(|(name, place)| {
                let (path, line, col) = match place {
                    Place::File { path, line, col } => (path.clone(), *line, *col),
                    Place::Live { buffer, mark } => {
                        let path = self.buffer_file(*buffer)?.to_owned();
                        let leaf = self.buffer(*buffer)?;
                        let pos = leaf.mark(*mark)?;
                        let line = leaf.line_of(pos);
                        (path, line, pos - leaf.line_start(line))
                    }
                };
                Some(SavedMark {
                    name: *name,
                    path: path.to_str()?.to_owned(),
                    line,
                    col,
                })
            })
            .collect()
    }

    /// Put back the global marks of a session. Those of files a buffer visits follow that
    /// buffer's edits from now on.
    pub(crate) fn evil_restore_marks(&mut self, saved: &[SavedMark]) {
        for (_, place) in std::mem::take(&mut self.evil.marks.global) {
            self.forget_place(&place);
        }
        for mark in saved {
            if !mark.name.is_ascii_uppercase() {
                continue;
            }
            let place = Place::File {
                path: PathBuf::from(&mark.path),
                line: mark.line,
                col: mark.col,
            };
            let live = self
                .place_pos(&place)
                .and_then(|(buffer, pos)| self.live_place(buffer, pos));
            self.evil
                .marks
                .global
                .insert(mark.name, live.unwrap_or(place));
        }
    }

    /// The lowercase marks of `buffer` with their positions, for the session.
    pub(crate) fn evil_buffer_marks(&self, buffer: BufferId) -> Vec<(char, usize)> {
        let Some(local) = self.evil.marks.local.get(&buffer) else {
            return Vec::new();
        };
        let mut out: Vec<(char, usize)> = local
            .keys()
            .filter(|c| c.is_ascii_lowercase())
            .filter_map(|c| Some((*c, self.evil_local_mark(buffer, *c)?)))
            .collect();
        out.sort();
        out
    }

    /// Global marks set by name, for tests and hosts: `name` in `buffer` at `pos`.
    pub fn evil_mark(&self, buffer: BufferId, name: char) -> Option<(BufferId, usize)> {
        if name.is_ascii_uppercase() {
            return self.place_pos(self.evil.marks.global.get(&name)?);
        }
        Some((buffer, self.evil_local_mark(buffer, name)?))
    }

    /// How many places the jump list holds, and where `C-o` and `C-i` are in it.
    pub fn evil_jump_list(&self) -> (usize, usize) {
        (self.evil.marks.jumps.len(), self.evil.marks.at)
    }
}

/// `m` once its character is read: set the mark.
pub(crate) fn set_mark(ed: &mut Editor, buffer: BufferId, c: char) -> Outcome {
    let point = ed.buf(buffer)?.point();
    if c.is_ascii_uppercase() {
        ed.evil_set_global_mark(buffer, c, point);
    } else if settable_local(c) {
        ed.evil_set_local_mark(buffer, c, point);
    } else {
        return Err(WireError::new(
            crate::minibuffer::BAD_INPUT,
            "Argument must be a letter or forward/backward quote",
        ));
    }
    Ok(())
}

/// `'` and `` ` `` once the mark's name is read: move to the mark (the first non-blank of
/// its line with `line`), or hand the range to the pending operator.
pub(crate) fn goto_mark(ed: &mut Editor, buffer: BufferId, c: char, line: bool) -> Outcome {
    let pending = take_operator(ed);
    let point = ed.buf(buffer)?.point();
    if let Some(pending) = pending {
        // An operator acts within the buffer.
        let target = ed.evil_mark_in(buffer, c).ok_or_else(not_set)?;
        let buf = ed.buf(buffer)?;
        let (low, high) = (point.min(target), point.max(target));
        let span = if line {
            Span::Lines(buf.line_of(low), buf.line_of(high))
        } else {
            Span::Chars(low, high)
        };
        return apply_pending(ed, buffer, pending, span, point);
    }
    let place = if c.is_ascii_uppercase() {
        ed.evil.marks.global.get(&c).cloned().ok_or_else(not_set)?
    } else {
        let name = if c == '`' { '\'' } else { c };
        let id = ed
            .evil
            .marks
            .local
            .get(&buffer)
            .and_then(|marks| marks.get(&name))
            .copied()
            .ok_or_else(not_set)?;
        Place::Live { buffer, mark: id }
    };
    // The place is read before the jump moves the `'` mark.
    let resolved = ed.place_pos(&place);
    ed.evil_push_jump();
    let (target_buffer, pos) = match resolved {
        Some((b, pos)) => {
            if b != ed.current {
                ed.switch_to_buffer(b)?;
            }
            (b, pos)
        }
        None => ed.goto_place(&place)?,
    };
    let leaf = ed.buf(target_buffer)?;
    let target = if line {
        motion::first_non_blank(leaf, leaf.line_of(pos))
    } else {
        pos
    };
    ed.set_point(target_buffer, target)?;
    // A global mark of a file opened again follows its buffer from now on.
    if c.is_ascii_uppercase() && matches!(place, Place::File { .. }) {
        ed.evil_set_global_mark(target_buffer, c, pos);
    }
    Ok(())
}

pub(crate) fn jump(ed: &mut Editor, inv: &crate::command::Invocation, back: bool) -> Outcome {
    ed.evil_jump(count_of(inv).unwrap_or(1), back)
}
