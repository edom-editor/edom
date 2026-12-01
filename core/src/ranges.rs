//! Ranges of a buffer that move with its edits, like Emacs overlays: each has an owner (who
//! made it, so that owner can clear its own), an optional face for the renderer, and a value.
//! Diagnostics are ranges; Agda's goals and a section tree are to be.
//!
//! Ranges are not text: they are not in the undo log and not saved. An edit moves them as it
//! moves the text around them: text inserted before a range or at its start moves it right,
//! text inserted strictly inside it grows it, text inserted at its end stays outside, and a
//! deletion shrinks it (to nothing if it covered all of it; an empty range stays, at the
//! place of the deletion, until its owner removes it). Undo and redo are edits like any other.
//!
//! Beside them lives the edit journal a language client asks a buffer to keep: every edit as
//! a line and UTF-16 column range of the text before it and the text that replaced it, which
//! is what an incremental `textDocument/didChange` sends (docs/design/decisions/lsp.md).

use std::sync::Arc;

use edom_protocol::{BufferId, Value, WireError};
use ropey::Rope;

use crate::editor::Editor;

/// Names a range of one buffer. Never reused within the editor.
pub type RangeId = u64;

/// A range of a buffer that follows its edits.
#[derive(Debug, Clone, PartialEq)]
pub struct TextRange {
    pub id: RangeId,
    pub start: usize,
    pub end: usize,
    /// Who made it, such as `"lsp"`.
    pub owner: Arc<str>,
    /// A face for the renderer to draw it with (`"error"`, `"warning"`, ...), if any.
    pub face: Option<Arc<str>>,
    pub value: Value,
    /// Text drawn right after the range, which is not in the buffer (an overlay's
    /// `after-string`): an Agda goal's number.
    pub after: Option<Arc<str>>,
}

/// A position as a language server counts it: a line, and UTF-16 code units into it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LinePos {
    pub line: u32,
    pub character: u32,
}

/// One edit of a buffer, as a language server is told of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalEdit {
    pub start: LinePos,
    pub end: LinePos,
    pub text: String,
}

/// A journal holds at most this many edits, or this much inserted text, before it gives up
/// and asks for the whole text to be sent instead.
const JOURNAL_MAX_EDITS: usize = 1024;
const JOURNAL_MAX_TEXT: usize = 1024 * 1024;

#[derive(Debug, Default)]
pub(crate) struct Journal {
    edits: Vec<JournalEdit>,
    text: usize,
    /// The edits are not enough to follow the buffer: send all of it.
    full: bool,
}

/// What a buffer keeps of ranges and journal.
#[derive(Debug, Default)]
pub(crate) struct Overlays {
    ranges: Vec<TextRange>,
    journal: Option<Journal>,
}

/// A copy of a buffer has its ranges and keeps no journal: nobody follows the copy.
impl Clone for Overlays {
    fn clone(&self) -> Overlays {
        Overlays {
            ranges: self.ranges.clone(),
            journal: None,
        }
    }
}

/// The line and UTF-16 column of `pos` in `rope`.
pub fn line_pos(rope: &Rope, pos: usize) -> LinePos {
    let pos = pos.min(rope.len_chars());
    let line = rope.char_to_line(pos);
    let start = rope.line_to_char(line);
    let character = rope.char_to_utf16_cu(pos) - rope.char_to_utf16_cu(start);
    LinePos {
        line: u32::try_from(line).unwrap_or(u32::MAX),
        character: u32::try_from(character).unwrap_or(u32::MAX),
    }
}

/// The character position of `at` in `rope`, clamped to the line and the text.
pub fn char_pos(rope: &Rope, at: LinePos) -> usize {
    let lines = rope.len_lines();
    let line = (at.line as usize).min(lines.saturating_sub(1));
    let start = rope.line_to_char(line);
    let end = if line + 1 < lines {
        rope.line_to_char(line + 1) - 1
    } else {
        rope.len_chars()
    };
    let base = rope.char_to_utf16_cu(start);
    let want = base + at.character as usize;
    let limit = rope.char_to_utf16_cu(end);
    if want >= limit {
        return end;
    }
    rope.utf16_cu_to_char(want)
}

impl Overlays {
    /// Called before `text` is inserted at `pos` of `rope`.
    pub(crate) fn before_insert(&mut self, rope: &Rope, pos: usize, text: &str, n: usize) {
        if let Some(journal) = &mut self.journal {
            let at = line_pos(rope, pos);
            journal.push(JournalEdit {
                start: at,
                end: at,
                text: text.to_owned(),
            });
        }
        for range in &mut self.ranges {
            if pos <= range.start {
                range.start += n;
                range.end += n;
            } else if pos < range.end {
                range.end += n;
            }
        }
    }

    /// Called before `[start, end)` of `rope` is removed.
    pub(crate) fn before_remove(&mut self, rope: &Rope, start: usize, end: usize) {
        if let Some(journal) = &mut self.journal {
            journal.push(JournalEdit {
                start: line_pos(rope, start),
                end: line_pos(rope, end),
                text: String::new(),
            });
        }
        let gone = end - start;
        let shift = |p: &mut usize| {
            if *p >= end {
                *p -= gone;
            } else if *p > start {
                *p = start;
            }
        };
        for range in &mut self.ranges {
            shift(&mut range.start);
            shift(&mut range.end);
        }
    }

    /// The whole text was replaced.
    pub(crate) fn replaced(&mut self) {
        self.ranges.clear();
        if let Some(journal) = &mut self.journal {
            journal.edits.clear();
            journal.text = 0;
            journal.full = true;
        }
    }

    pub(crate) fn ranges(&self) -> &[TextRange] {
        &self.ranges
    }

    /// Where each range is, in order: what a rolled-back batch puts back.
    pub(crate) fn positions(&self) -> Vec<(usize, usize)> {
        self.ranges.iter().map(|r| (r.start, r.end)).collect()
    }

    /// Move ranges by id to `[start, end)`, `end` at least `start` (a revert's places,
    /// spec/core/text.md#R7a). An id not there is passed over.
    pub(crate) fn place(&mut self, places: &[(RangeId, usize, usize)]) {
        for &(id, start, end) in places {
            if let Some(range) = self.ranges.iter_mut().find(|r| r.id == id) {
                range.start = start;
                range.end = end.max(start);
            }
        }
    }

    /// Put the ranges back where [`Overlays::positions`] found them (spec/core/text.md#R73).
    /// Nothing adds or removes a range in a batch; if the count differs, nothing is moved.
    pub(crate) fn restore_positions(&mut self, saved: &[(usize, usize)]) {
        if saved.len() != self.ranges.len() {
            return;
        }
        for (range, &(start, end)) in self.ranges.iter_mut().zip(saved) {
            range.start = start;
            range.end = end;
        }
    }
}

impl Journal {
    fn push(&mut self, edit: JournalEdit) {
        if self.full {
            return;
        }
        self.text += edit.text.len();
        if self.edits.len() >= JOURNAL_MAX_EDITS || self.text > JOURNAL_MAX_TEXT {
            self.edits.clear();
            self.full = true;
            return;
        }
        self.edits.push(edit);
    }
}

/// What a buffer's journal says has happened since it was last taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JournalTake {
    /// These edits, in order (possibly none).
    Edits(Vec<JournalEdit>),
    /// Too much, or the text was replaced: send the whole text.
    Full,
}

fn no_buffer(buffer: BufferId) -> WireError {
    WireError::new(
        edom_protocol::error_kind::UNKNOWN_BUFFER,
        format!("No buffer {buffer}"),
    )
}

impl Editor {
    /// Add a range `[start, end)` of `buffer` (clamped) owned by `owner`, drawn with `face`.
    pub fn add_range(
        &mut self,
        buffer: BufferId,
        start: usize,
        end: usize,
        owner: &str,
        face: Option<&str>,
        value: Value,
    ) -> Result<RangeId, WireError> {
        // The buffer first: a failed call takes no id (spec/core/text.md#R78).
        let leaf = self
            .tree
            .buffer_mut(buffer)
            .ok_or_else(|| no_buffer(buffer))?;
        self.next_range += 1;
        self.ranges_generation = self.ranges_generation.wrapping_add(1);
        let id = self.next_range;
        let len = leaf.len_chars();
        let start = start.min(len);
        leaf.overlays_mut().ranges.push(TextRange {
            id,
            start,
            end: end.clamp(start, len),
            owner: owner.into(),
            face: face.map(Into::into),
            value,
            after: None,
        });
        Ok(id)
    }

    /// Draw `after` right after range `id` of `buffer` (or nothing, with `None`). Returns
    /// whether there is such a range.
    pub fn set_range_after(&mut self, buffer: BufferId, id: RangeId, after: Option<&str>) -> bool {
        let Some(leaf) = self.tree.buffer_mut(buffer) else {
            return false;
        };
        match leaf.overlays_mut().ranges.iter_mut().find(|r| r.id == id) {
            Some(range) => {
                range.after = after.map(Into::into);
                self.ranges_generation = self.ranges_generation.wrapping_add(1);
                true
            }
            None => false,
        }
    }

    /// Draw range `id` of `buffer` with `face` (or none), changing nothing else of it.
    /// Returns whether there is such a range.
    pub fn set_range_face(&mut self, buffer: BufferId, id: RangeId, face: Option<&str>) -> bool {
        let Some(leaf) = self.tree.buffer_mut(buffer) else {
            return false;
        };
        match leaf.overlays_mut().ranges.iter_mut().find(|r| r.id == id) {
            Some(range) => {
                range.face = face.map(Into::into);
                self.ranges_generation = self.ranges_generation.wrapping_add(1);
                true
            }
            None => false,
        }
    }

    /// Remove range `id` of `buffer`. Returns whether there was one.
    pub fn remove_range(&mut self, buffer: BufferId, id: RangeId) -> bool {
        let removed = self.tree.buffer_mut(buffer).is_some_and(|leaf| {
            let ranges = &mut leaf.overlays_mut().ranges;
            let before = ranges.len();
            ranges.retain(|r| r.id != id);
            ranges.len() != before
        });
        if removed {
            self.ranges_generation = self.ranges_generation.wrapping_add(1);
        }
        removed
    }

    /// Remove every range of `buffer` that `owner` made.
    pub fn clear_ranges(&mut self, buffer: BufferId, owner: &str) {
        if let Some(leaf) = self.tree.buffer_mut(buffer) {
            let ranges = &mut leaf.overlays_mut().ranges;
            let before = ranges.len();
            ranges.retain(|r| &*r.owner != owner);
            if ranges.len() != before {
                self.ranges_generation = self.ranges_generation.wrapping_add(1);
            }
        }
    }

    /// A number that changes whenever any buffer's ranges change, which no buffer
    /// revision says: what the renderer's fingerprint hashes (spec/engine/rendering.md#R87).
    pub fn ranges_generation(&self) -> u64 {
        self.ranges_generation
    }

    /// The ranges of `buffer`, in the order they were added.
    pub fn ranges(&self, buffer: BufferId) -> &[TextRange] {
        self.tree
            .buffer(buffer)
            .map_or(&[][..], |leaf| leaf.overlays().ranges())
    }

    /// The ranges of `buffer` that hold `pos`: start at or before it and end after it, or
    /// are empty at it.
    pub fn ranges_at(&self, buffer: BufferId, pos: usize) -> Vec<&TextRange> {
        self.ranges(buffer)
            .iter()
            .filter(|r| (r.start <= pos && pos < r.end) || (r.start == pos && r.end == pos))
            .collect()
    }

    /// Start keeping an edit journal for `buffer` (or keep the one there is).
    pub fn journal_start(&mut self, buffer: BufferId) {
        if let Some(leaf) = self.tree.buffer_mut(buffer) {
            leaf.overlays_mut()
                .journal
                .get_or_insert_with(Journal::default);
        }
    }

    /// Stop keeping it.
    pub fn journal_stop(&mut self, buffer: BufferId) {
        if let Some(leaf) = self.tree.buffer_mut(buffer) {
            leaf.overlays_mut().journal = None;
        }
    }

    /// What the journal of `buffer` holds, which is emptied. `None` without a journal.
    pub fn journal_take(&mut self, buffer: BufferId) -> Option<JournalTake> {
        let journal = self
            .tree
            .buffer_mut(buffer)?
            .overlays_mut()
            .journal
            .as_mut()?;
        let full = std::mem::take(&mut journal.full);
        journal.text = 0;
        let edits = std::mem::take(&mut journal.edits);
        Some(if full {
            JournalTake::Full
        } else {
            JournalTake::Edits(edits)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: core/text#R12, core/text#R13
    #[test]
    fn line_positions_count_utf16_units() {
        let rope = Rope::from_str("a🦀b\nxy");
        assert_eq!(
            line_pos(&rope, 2),
            LinePos {
                line: 0,
                character: 3
            }
        );
        assert_eq!(
            line_pos(&rope, 5),
            LinePos {
                line: 1,
                character: 1
            }
        );
        assert_eq!(
            char_pos(
                &rope,
                LinePos {
                    line: 0,
                    character: 3
                }
            ),
            2
        );
        // Past the end of a line is its end; past the last line is the last line.
        assert_eq!(
            char_pos(
                &rope,
                LinePos {
                    line: 0,
                    character: 40
                }
            ),
            3
        );
        assert_eq!(
            char_pos(
                &rope,
                LinePos {
                    line: 9,
                    character: 1
                }
            ),
            5
        );
    }

    /// Text with astral, wide and two-unit characters among plain ones and newlines.
    fn astral_text() -> impl proptest::strategy::Strategy<Value = String> {
        use proptest::prelude::*;
        proptest::collection::vec(
            prop_oneof![
                Just('a'),
                Just('\n'),
                Just('é'),
                Just('日'),
                Just('🦀'),
                Just('😀'),
                Just('\u{10ffff}'),
                Just('\u{2028}'),
                Just('\r'),
                any::<char>(),
            ],
            0..40,
        )
        .prop_map(|cs| cs.into_iter().collect())
    }

    proptest::proptest! {
        /// line_pos counts lines by `\n` and columns in UTF-16 units, as a language server
        /// does (decision 0153), and char_pos takes it back to the same character.
        // spec: core/text#R12, core/text#R13
        #[test]
        fn positions_are_utf16_columns_and_go_back_to_the_same_character(
            text in astral_text(),
            at in proptest::prelude::any::<proptest::sample::Index>(),
        ) {
            let rope = Rope::from_str(&text);
            let chars: Vec<char> = text.chars().collect();
            let pos = at.index(chars.len() + 1);
            let before = &chars[..pos];
            let line = before.iter().filter(|c| **c == '\n').count();
            let start = before.iter().rposition(|c| *c == '\n').map_or(0, |i| i + 1);
            let character: usize = before[start..].iter().map(|c| c.len_utf16()).sum();
            let got = line_pos(&rope, pos);
            proptest::prop_assert_eq!(
                got,
                LinePos { line: line as u32, character: character as u32 }
            );
            proptest::prop_assert_eq!(char_pos(&rope, got), pos);
        }
    }
}
