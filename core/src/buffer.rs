//! A text node's content: a rope, point and text properties.
//!
//! Positions are 0-based offsets in Unicode scalar values (docs/reference/protocol.md §4). Lines break at
//! LF only.

use edom_protocol::{error_kind, BufferId, Op, Value, WireError};
use edom_syntax::{Language, Syntax};
use ropey::Rope;
use std::sync::Arc;

use crate::props::{PropFragment, PropSpan, Props};

/// A primitive change to a buffer, with everything needed to invert it exactly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// `text` was inserted at `pos`.
    Insert { pos: usize, text: String },
    /// `text` was deleted from `pos`. `props` is what the deleted characters carried.
    Delete {
        pos: usize,
        text: String,
        props: Vec<PropFragment>,
    },
    /// Property `name` was set to `value` on `[start, end)`. `old` is what the range carried.
    SetProp {
        start: usize,
        end: usize,
        name: String,
        value: Value,
        old: Vec<PropSpan>,
    },
    /// Tree edit: `node` was inserted under `parent` at `index`. Undo takes the node out of
    /// the tree but keeps it, so redo puts the same node back.
    InsertNode {
        node: u64,
        parent: u64,
        index: usize,
    },
    /// Tree edit: `node`, with everything below it, was removed from `parent`, where it was
    /// at `index`. The tree keeps the removed nodes for undo.
    RemoveNode {
        node: u64,
        parent: u64,
        index: usize,
    },
    /// Tree edit: `node` was moved from (parent, index) `from` to `to`.
    MoveNode {
        node: u64,
        from: (u64, usize),
        to: (u64, usize),
    },
    /// Tree edit: attribute `name` of element `node` went from `old` to `value`. `None` is
    /// an attribute that is not there.
    SetAttr {
        node: u64,
        name: String,
        old: Option<String>,
        value: Option<String>,
    },
}

impl Change {
    /// Whether this is an edit of the tree's structure or of an element's attributes, as
    /// opposed to an edit of a text leaf's content.
    pub fn is_tree_change(&self) -> bool {
        matches!(
            self,
            Change::InsertNode { .. }
                | Change::RemoveNode { .. }
                | Change::MoveNode { .. }
                | Change::SetAttr { .. }
        )
    }
}

/// The content of a text node. A buffer's id is its node id.
#[derive(Debug, Clone)]
pub struct Buffer {
    id: BufferId,
    rope: Rope,
    point: usize,
    rev: u64,
    props: Props,
    /// The newest edit transaction that is applied to this buffer; `None` when none is (the
    /// content the buffer was created with). Undo moves it back and redo forward, so equal
    /// values mean equal content.
    pub(crate) content_state: Option<usize>,
    /// `content_state` when the buffer was created, loaded or last saved.
    pub(crate) saved_state: Option<usize>,
    /// Edits are refused. Point still moves.
    pub(crate) read_only: bool,
    /// A package named its text unsaved work though it visits no file (a commit message
    /// being written): modified, it is asked about as a file's buffer is, by `kill-buffer`
    /// and before quitting (spec/core/files.md#R67).
    pub(crate) unsaved_work: bool,
    /// Only the owner's edits are taken: its text is something a program runs or writes
    /// (a rebase's list of commits, an export wgrep writes back), so no other principal
    /// may change it ([`crate::Editor::set_buffer_owner_edits_only`]).
    pub(crate) owner_edits_only: bool,
    /// Its text is a secret being typed (a password prompt, SEC-0078): views draw a bullet
    /// for each character.
    pub(crate) concealed: bool,
    /// Positions that follow edits: the points and scroll positions of the windows that show
    /// this buffer without owning its point (`crate::window`). Empty for a buffer shown in
    /// one window, so an edit there does no work for them.
    marks: Vec<(MarkId, usize)>,
    next_mark: MarkId,
    /// Ranges that follow edits, and the edit journal of a language client
    /// ([`crate::ranges`]).
    overlays: crate::ranges::Overlays,
    /// The syntax tree of a buffer with a language, kept in step with every edit
    /// (docs/design/decisions/syntax.md). `None` costs edits nothing.
    syntax: Option<Box<Syntax>>,
    /// `visual-line-mode`: the row counts of the lines at the widths the buffer is shown at,
    /// kept in step with every edit (EN-0007). `None` (the mode is off) costs edits nothing.
    wrap: Option<Box<crate::wrap::WrapCache>>,
    /// The rows of the last long line asked for, so that a frame does not break a
    /// megabyte line into rows again (audit M10).
    long_rows: Box<crate::wrap::LongRows>,
}

/// Names a mark of one buffer ([`Buffer::add_mark`]).
/// A mark's id: never reused within a buffer (spec/core/text.md#R64). 64 bits, so the
/// counter cannot wrap (a mark a nanosecond would take 584 years).
pub(crate) type MarkId = u64;

/// Error kind for an edit of a read-only buffer.
pub const READ_ONLY: &str = "read-only";
/// Error kind for giving a rendered form to a buffer whose text has an edit history.
pub const EDITED: &str = "edited";

fn read_only() -> WireError {
    WireError::new(READ_ONLY, "Buffer is read-only")
}

/// The text property that keeps the characters it is on from edits, as Emacs's
/// `read-only` does: nothing is inserted strictly inside a run of them, and a deletion
/// that crosses them deletes only the text around them (an editable export's `file:line:`
/// prefixes, PICK-0014); typing at point inside them types after them. Removing the
/// property itself is allowed.
pub const READ_ONLY_PROP: &str = "read-only";

/// Whether a span of the `read-only` property guards its text: any value but `#f`, which is
/// Emacs's nil and so no guard (the Lisp sends nil for it; a native caller may set `#f`).
fn guards(span: &PropSpan) -> bool {
    !matches!(span.value, Value::Bool(false))
}

fn read_only_text() -> WireError {
    WireError::new(READ_ONLY, "Text is read-only")
}

fn out_of_range(what: std::fmt::Arguments<'_>, max: usize) -> WireError {
    WireError::new(
        error_kind::OUT_OF_RANGE,
        format!("{what} but point-max is {max}"),
    )
}

/// Wire positions are `u64`. One that does not fit `usize` is out of range for any buffer.
pub(crate) fn wire_pos(wire: u64) -> usize {
    usize::try_from(wire).unwrap_or(usize::MAX)
}

impl Buffer {
    pub(crate) fn new(id: BufferId) -> Buffer {
        Buffer {
            id,
            rope: Rope::new(),
            point: 0,
            rev: 0,
            props: Props::default(),
            content_state: None,
            saved_state: None,
            read_only: false,
            unsaved_work: false,
            owner_edits_only: false,
            concealed: false,
            marks: Vec::new(),
            next_mark: 0,
            overlays: crate::ranges::Overlays::default(),
            syntax: None,
            wrap: None,
            long_rows: Box::default(),
        }
    }

    // ----- syntax --------------------------------------------------------------------------

    /// The language the buffer is highlighted as, if any.
    pub fn language(&self) -> Option<Language> {
        self.syntax.as_deref().map(Syntax::language)
    }

    /// The buffer's syntax tree and highlights, if it has a language.
    pub fn syntax(&self) -> Option<&Syntax> {
        self.syntax.as_deref()
    }

    pub(crate) fn syntax_mut(&mut self) -> Option<&mut Syntax> {
        self.syntax.as_deref_mut()
    }

    /// Highlight the buffer as `language`, or not at all. The tree is parsed at the next
    /// update ([`crate::Editor::update_syntax`]). Setting the language it has keeps the tree.
    pub(crate) fn set_language(&mut self, language: Option<Language>) {
        if self.language() != language {
            self.syntax = language.map(|l| Box::new(Syntax::new(l)));
        }
    }

    /// The ranges that follow this buffer's edits ([`crate::Editor::add_range`]).
    pub fn ranges(&self) -> &[crate::ranges::TextRange] {
        self.overlays.ranges()
    }

    pub(crate) fn overlays(&self) -> &crate::ranges::Overlays {
        &self.overlays
    }

    pub(crate) fn overlays_mut(&mut self) -> &mut crate::ranges::Overlays {
        &mut self.overlays
    }

    // ----- marks ---------------------------------------------------------------------------

    /// Add a mark at `pos` (clamped). A mark is a position that follows edits: text inserted
    /// before it moves it right, text inserted at it leaves it where it is (unlike point,
    /// and like an Emacs window's point with `window-point-insertion-type` nil), and deleting
    /// around it leaves it at the start of the deletion.
    pub(crate) fn add_mark(&mut self, pos: usize) -> MarkId {
        self.next_mark += 1;
        let pos = pos.min(self.len_chars());
        self.marks.push((self.next_mark, pos));
        self.next_mark
    }

    /// Where a mark is.
    pub(crate) fn mark(&self, id: MarkId) -> Option<usize> {
        self.marks.iter().find(|m| m.0 == id).map(|m| m.1)
    }

    /// Move a mark (clamped). Returns whether there is such a mark.
    pub(crate) fn set_mark(&mut self, id: MarkId, pos: usize) -> bool {
        let pos = pos.min(self.len_chars());
        match self.marks.iter_mut().find(|m| m.0 == id) {
            Some(mark) => {
                mark.1 = pos;
                true
            }
            None => false,
        }
    }

    /// Every mark and where it is.
    pub(crate) fn mark_positions(&self) -> Vec<(MarkId, usize)> {
        self.marks.clone()
    }

    pub(crate) fn remove_mark(&mut self, id: MarkId) {
        self.marks.retain(|m| m.0 != id);
    }

    /// Whether only the owner's edits are taken
    /// ([`crate::Editor::set_buffer_owner_edits_only`]).
    pub fn is_owner_edits_only(&self) -> bool {
        self.owner_edits_only
    }

    /// Whether edits are refused ([`crate::Editor::set_buffer_read_only`]).
    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// Whether its text is a secret being typed, drawn as bullets ([`Prompt::secret`]).
    ///
    /// [`Prompt::secret`]: crate::Prompt::secret
    pub fn is_concealed(&self) -> bool {
        self.concealed
    }

    /// A buffer that starts with `text`, point at the beginning.
    pub(crate) fn with_text(id: BufferId, text: &str) -> Buffer {
        Buffer {
            rope: Rope::from_str(text),
            ..Buffer::new(id)
        }
    }

    /// A buffer of no editor that holds `text`, highlighted as `language` and parsed
    /// before it returns: for tests of code that reads a buffer and its highlighting (a
    /// package's).
    pub fn parsed(text: &str, language: Option<Language>) -> Buffer {
        let mut buf = Buffer::with_text(1, text);
        buf.set_language(language);
        if let Some(syntax) = buf.syntax_mut() {
            syntax.finish_now(&Rope::from_str(text));
        }
        buf
    }

    /// The content state the buffer was last saved at (`None`: never), which
    /// [`Buffer::is_modified`] compares with: for a package that saves a buffer itself.
    pub fn saved_state(&self) -> Option<usize> {
        self.saved_state
    }

    /// Put back a saved state kept with [`Buffer::saved_state`] (a save that failed).
    pub fn set_saved_state(&mut self, state: Option<usize>) {
        self.saved_state = state;
    }

    /// Whether the content differs from what the buffer was created with, loaded with or
    /// last saved as. Undoing back to that state clears it; retyping the same text does not.
    pub fn is_modified(&self) -> bool {
        self.content_state != self.saved_state
    }

    /// The newest edit transaction applied to the buffer (`None`: none is). Equal values
    /// mean equal content, whatever undo and redo did in between: a package keeps it to
    /// tell whether the text changed since it last looked (Agda's highlighting).
    pub fn content_state(&self) -> Option<usize> {
        self.content_state
    }

    pub fn id(&self) -> BufferId {
        self.id
    }

    /// The whole text as one string. This copies; use [`Buffer::rope`] to read without copying.
    pub fn text(&self) -> String {
        String::from(&self.rope)
    }

    /// The underlying rope, for readers that want chunks, lines or slices without copying.
    pub fn rope(&self) -> &Rope {
        &self.rope
    }

    /// Number of characters; also the largest valid position (`point-max`).
    pub fn len_chars(&self) -> usize {
        self.rope.len_chars()
    }

    pub fn point(&self) -> usize {
        self.point
    }

    /// Increases with every transaction applied to this buffer, including undo and redo.
    pub fn rev(&self) -> u64 {
        self.rev
    }

    pub fn char_at(&self, pos: usize) -> Option<char> {
        self.rope.get_char(pos)
    }

    /// The text in `[start, end)`.
    pub fn substring(&self, start: usize, end: usize) -> Result<String, WireError> {
        self.check_range(start, end)?;
        Ok(String::from(self.rope.slice(start..end)))
    }

    // ----- lines ---------------------------------------------------------------------------

    /// Number of lines. An empty buffer has one line; a trailing newline starts another.
    pub fn len_lines(&self) -> usize {
        self.rope.len_lines()
    }

    /// The line containing `pos` (clamped to the buffer).
    pub fn line_of(&self, pos: usize) -> usize {
        self.rope.char_to_line(pos.min(self.len_chars()))
    }

    /// Position of the first character of `line` (clamped to the last line).
    pub fn line_start(&self, line: usize) -> usize {
        self.rope.line_to_char(line.min(self.len_lines() - 1))
    }

    /// Position just after the last character of `line`, before its newline.
    pub fn line_end(&self, line: usize) -> usize {
        if line + 1 >= self.len_lines() {
            self.len_chars()
        } else {
            self.rope.line_to_char(line + 1) - 1
        }
    }

    // ----- soft wrapping (visual-line-mode) ---------------------------------------------------

    /// Whether `visual-line-mode` is on: long lines are shown wrapped (EN-0007).
    pub fn visual_line(&self) -> bool {
        self.wrap.is_some()
    }

    pub(crate) fn set_visual_line(&mut self, on: bool) {
        if on != self.wrap.is_some() {
            self.wrap = on.then(Box::default);
        }
    }

    /// The rows of `line` at `width` cells: where they start and end ([`crate::wrap`]).
    /// Wrapped whether or not the mode is on.
    pub fn line_rows(&self, line: usize, width: usize) -> crate::wrap::LineRows {
        (*self.line_rows_shared(line, width)).clone()
    }

    /// [`Buffer::line_rows`], shared: a line of more than [`crate::wrap::LONG_ROWS`]
    /// characters is broken into rows once for each revision of the buffer and width, not
    /// at every frame and motion (audit M10).
    pub fn line_rows_shared(&self, line: usize, width: usize) -> Arc<crate::wrap::LineRows> {
        let (start, end) = (self.line_start(line), self.line_end(line));
        let of = || {
            let rows = crate::wrap::LineRows::of_chars(self.rope.slice(start..end).chars(), width);
            Arc::new(rows)
        };
        if end - start <= crate::wrap::LONG_ROWS {
            return of();
        }
        let key = (self.rev, line, start, end, width);
        self.long_rows.get_or(key, of)
    }

    /// How many rows `line` takes at `width` cells; one when the mode is off.
    pub fn wrap_rows(&self, line: usize, width: usize) -> usize {
        self.wrap
            .as_ref()
            .map_or(1, |wrap| wrap.rows(&self.rope, width, line))
    }

    /// How many lines have their rows at `width` estimated, not counted, yet (EN-0008).
    pub fn wrap_uncounted(&self, width: usize) -> usize {
        self.wrap
            .as_ref()
            .map_or(0, |wrap| wrap.uncounted(&self.rope, width))
    }

    /// The rows before `line` at `width` cells: the row it starts on, counting from the
    /// start of the buffer, the rows of lines not counted yet estimated from their lengths
    /// (EN-0008). Its line number when the mode is off.
    pub fn wrap_rows_before(&self, line: usize, width: usize) -> usize {
        self.wrap
            .as_ref()
            .map_or(line.min(self.len_lines()), |wrap| {
                wrap.before(&self.rope, width, line)
            })
    }

    /// The rows of the whole buffer at `width` cells; its lines when the mode is off.
    pub fn wrap_total_rows(&self, width: usize) -> usize {
        self.wrap
            .as_ref()
            .map_or(self.len_lines(), |wrap| wrap.total(&self.rope, width))
    }

    /// The line that row `row` of the buffer at `width` cells is on, and which row of the
    /// line it is. Clamped to the last row.
    pub fn wrap_line_at_row(&self, row: usize, width: usize) -> (usize, usize) {
        match &self.wrap {
            Some(wrap) => wrap.line_at(&self.rope, width, row),
            None => (row.min(self.len_lines() - 1), 0),
        }
    }

    // ----- text properties -----------------------------------------------------------------

    /// The value of property `name` on the character at `pos`.
    pub fn prop_at(&self, pos: usize, name: &str) -> Option<&Value> {
        self.props.get(pos, name)
    }

    /// Every property of the character at `pos`, in name order.
    pub fn props_at(&self, pos: usize) -> impl Iterator<Item = (&str, &Value)> {
        self.props.at(pos)
    }

    /// The names of all properties present in the buffer, sorted.
    pub fn prop_names(&self) -> impl Iterator<Item = &str> {
        self.props.names()
    }

    /// The spans carrying property `name`: sorted, disjoint, and merged where equal values touch.
    pub fn prop_spans(&self, name: &str) -> &[PropSpan] {
        self.props.spans(name)
    }

    /// Every property span in the buffer, grouped by name.
    pub fn props(&self) -> impl Iterator<Item = (&str, &PropSpan)> {
        self.props.iter()
    }

    /// Check internal invariants (point and property spans within bounds, spans canonical).
    /// For tests.
    pub fn check_invariants(&self) -> Result<(), String> {
        if let Some((id, pos)) = self.marks.iter().find(|m| m.1 > self.len_chars()) {
            return Err(format!(
                "mark {id} at {pos} exceeds length {}",
                self.len_chars()
            ));
        }
        if self.point > self.len_chars() {
            return Err(format!(
                "point {} exceeds length {}",
                self.point,
                self.len_chars()
            ));
        }
        self.props.check(self.len_chars())
    }

    // ----- validation ----------------------------------------------------------------------

    pub(crate) fn check_pos(&self, pos: usize) -> Result<(), WireError> {
        if pos > self.len_chars() {
            return Err(out_of_range(
                format_args!("position {pos}"),
                self.len_chars(),
            ));
        }
        Ok(())
    }

    pub(crate) fn check_range(&self, start: usize, end: usize) -> Result<(), WireError> {
        if start > end || end > self.len_chars() {
            return Err(out_of_range(
                format_args!("range {start}..{end}"),
                self.len_chars(),
            ));
        }
        Ok(())
    }

    // ----- mutation ------------------------------------------------------------------------

    /// Put point at `pos`, in characters; a position past the end is the end, so point is
    /// never outside the text, in any build.
    pub fn set_point(&mut self, pos: usize) {
        self.point = pos.min(self.len_chars());
    }

    pub(crate) fn bump_rev(&mut self) -> u64 {
        self.rev += 1;
        self.rev
    }

    /// Insert text. Point moves like a marker that advances on insertion.
    fn insert_raw(&mut self, pos: usize, text: &str, grow_props: bool) {
        let n = text.chars().count();
        self.overlays.before_insert(&self.rope, pos, text, n);
        let first = self.wrap.is_some().then(|| self.rope.char_to_line(pos));
        self.rope.insert(pos, text);
        if let Some(syntax) = &mut self.syntax {
            syntax.inserted(&self.rope, pos, n);
        }
        if let (Some(wrap), Some(first)) = (&mut self.wrap, first) {
            let last = self.rope.char_to_line(pos + n);
            wrap.edited(&self.rope, first, first, last);
        }
        self.props.insert_gap(pos, n, grow_props);
        if pos <= self.point {
            self.point += n;
        }
        for mark in &mut self.marks {
            if pos < mark.1 {
                mark.1 += n;
            }
        }
    }

    fn clamp_marks(&mut self) {
        let len = self.rope.len_chars();
        for mark in &mut self.marks {
            mark.1 = mark.1.min(len);
        }
    }

    /// Replace the whole content. Properties go; point is clamped. Not recorded anywhere:
    /// only for leaves of a tree outside an editor.
    pub fn replace_all(&mut self, text: &str) {
        self.rope = Rope::from_str(text);
        if let Some(syntax) = &mut self.syntax {
            syntax.reset();
        }
        self.props = Props::default();
        self.overlays.replaced();
        if let Some(wrap) = &mut self.wrap {
            wrap.replaced();
        }
        self.point = self.point.min(self.rope.len_chars());
        self.clamp_marks();
        self.rev += 1;
    }

    /// Replace `[start, end)` with `text`, recorded nowhere, keeping point where it was
    /// when it is outside the range. For views the editor writes (a dired listing), never for
    /// text with an undo history. The range is clamped as [`Buffer::mirror_replace`] clamps
    /// it (spec/core/text.md#R63).
    pub fn splice_raw(&mut self, start: usize, end: usize, text: &str) {
        let len = self.len_chars();
        let (start, end) = (start.min(len), end.min(len).max(start.min(len)));
        let point = self.point;
        self.remove_raw(start, end, None);
        self.insert_raw(start, text, false);
        if point < start || point >= end {
            let len = self.rope.len_chars();
            let shifted = if point >= end {
                point - (end - start) + text.chars().count()
            } else {
                point
            };
            self.point = shifted.min(len);
        }
        self.rev += 1;
    }

    /// Set property `name` to `value` on `[start, end)` (clamped), recorded nowhere. For
    /// views the editor writes (the faces of a version control buffer), never for text
    /// with an undo history.
    pub fn set_prop_raw(&mut self, start: usize, end: usize, name: &str, value: &Value) {
        let end = end.min(self.len_chars());
        if start < end {
            self.props.set(start, end, name, value);
            self.rev += 1;
        }
    }

    /// [`Buffer::replace_all`] with a rope built elsewhere: nothing is copied.
    pub(crate) fn replace_rope(&mut self, rope: Rope) {
        self.rope = rope;
        if let Some(syntax) = &mut self.syntax {
            syntax.reset();
        }
        self.props = Props::default();
        self.overlays.replaced();
        if let Some(wrap) = &mut self.wrap {
            wrap.replaced();
        }
        self.point = self.point.min(self.rope.len_chars());
        self.clamp_marks();
        self.rev += 1;
    }

    fn remove_raw(&mut self, start: usize, end: usize, removed: Option<&mut Vec<PropFragment>>) {
        self.overlays.before_remove(&self.rope, start, end);
        if let Some(syntax) = &mut self.syntax {
            syntax.will_delete(&self.rope, start, end);
        }
        let lines = self
            .wrap
            .is_some()
            .then(|| (self.rope.char_to_line(start), self.rope.char_to_line(end)));
        self.rope.remove(start..end);
        if let (Some(wrap), Some((first, last))) = (&mut self.wrap, lines) {
            wrap.edited(&self.rope, first, last, first);
        }
        self.props.remove_range(start, end, removed);
        if self.point >= end {
            self.point -= end - start;
        } else if self.point > start {
            self.point = start;
        }
        for mark in &mut self.marks {
            if mark.1 >= end {
                mark.1 -= end - start;
            } else if mark.1 > start {
                mark.1 = start;
            }
        }
    }

    /// Replay a recorded change (redo).
    pub(crate) fn apply(&mut self, change: &Change) {
        match change {
            Change::Insert { pos, text } => self.insert_raw(*pos, text, true),
            Change::Delete { pos, text, .. } => {
                self.remove_raw(*pos, *pos + text.chars().count(), None);
            }
            Change::SetProp {
                start,
                end,
                name,
                value,
                ..
            } => {
                self.props.set(*start, *end, name, value);
            }
            // Tree edits are applied to the tree, not to a leaf.
            _ => {}
        }
    }

    /// Invert a recorded change (undo, rollback). The buffer must be in the state the change
    /// left it in. Point is the caller's to restore.
    pub(crate) fn revert(&mut self, change: &Change) {
        match change {
            Change::Insert { pos, text } => {
                self.remove_raw(*pos, *pos + text.chars().count(), None);
            }
            Change::Delete { pos, text, props } => {
                // The deleted text comes back carrying exactly what it carried, no more.
                self.insert_raw(*pos, text, false);
                for fragment in props {
                    self.props.put(&fragment.name, fragment.span.clone());
                }
            }
            Change::SetProp {
                start,
                end,
                name,
                old,
                ..
            } => self.props.restore(*start, *end, name, old),
            _ => {}
        }
    }
}

impl Buffer {
    /// Replace `[start, end)` with `text` without recording it anywhere, as a mirror of
    /// content that lives elsewhere does (a terminal's screen). Read-only does not stop it.
    /// Point keeps its column when it was inside the range, as far as the new text goes;
    /// marks follow as for any edit.
    pub(crate) fn mirror_replace(&mut self, start: usize, end: usize, text: &str) {
        let len = self.len_chars();
        let (start, end) = (start.min(len), end.min(len).max(start.min(len)));
        let point = self.point;
        let inside = point >= start && point <= end;
        if end > start {
            self.remove_raw(start, end, None);
        }
        if !text.is_empty() {
            self.insert_raw(start, text, false);
        }
        if inside {
            let n = text.chars().count();
            self.point = start + (point - start).min(n);
        }
        self.rev += 1;
    }
}

/// Applies operations to one buffer while recording the changes, so the batch can be committed
/// as a transaction or rolled back.
pub struct Recorder<'a> {
    buf: &'a mut Buffer,
    changes: Vec<Change>,
    point_before: usize,
    /// The marks before the batch, put back by a rollback. Empty, and no allocation, for a
    /// buffer without marks.
    marks_before: Vec<(MarkId, usize)>,
    /// Where the ranges were before the batch, put back by a rollback (R73). Empty, and no
    /// allocation, for a buffer without ranges.
    ranges_before: Vec<(usize, usize)>,
}

impl<'a> Recorder<'a> {
    pub(crate) fn new(buf: &'a mut Buffer) -> Recorder<'a> {
        let point_before = buf.point;
        let marks_before = buf.marks.clone();
        let ranges_before = buf.overlays.positions();
        Recorder {
            buf,
            changes: Vec::new(),
            point_before,
            marks_before,
            ranges_before,
        }
    }

    pub fn buffer(&self) -> &Buffer {
        self.buf
    }

    pub fn insert(&mut self, pos: usize, text: &str) -> Result<(), WireError> {
        if pos > self.buf.len_chars() {
            return Err(out_of_range(
                format_args!("insert at {pos}"),
                self.buf.len_chars(),
            ));
        }
        if text.is_empty() {
            return Ok(());
        }
        if self.buf.read_only {
            return Err(read_only());
        }
        let mut pos = pos;
        let inside = self
            .buf
            .props
            .spans(READ_ONLY_PROP)
            .iter()
            .find(|span| span.start < pos && pos < span.end && guards(span))
            .map(|span| span.end);
        if let Some(after) = inside {
            // Typing at point inside read-only text types after it (`cc` on a line of an
            // editable export leaves point before the prefix); anything else is refused.
            if pos != self.buf.point {
                return Err(read_only_text());
            }
            self.buf.point = after;
            pos = after;
        }
        self.buf.insert_raw(pos, text, true);
        self.changes.push(Change::Insert {
            pos,
            text: text.to_owned(),
        });
        Ok(())
    }

    pub fn delete(&mut self, start: usize, end: usize) -> Result<(), WireError> {
        if start > end || end > self.buf.len_chars() {
            return Err(out_of_range(
                format_args!("delete {start}..{end}"),
                self.buf.len_chars(),
            ));
        }
        if start == end {
            return Ok(());
        }
        if self.buf.read_only {
            return Err(read_only());
        }
        let guarded = self.buf.props.spans(READ_ONLY_PROP);
        let overlaps = |s: &&PropSpan| s.start < end && start < s.end && guards(s);
        if guarded.iter().any(|s| overlaps(&s)) {
            // Only what is around the read-only text goes, from the end back.
            let mut pieces = Vec::new();
            let mut from = start;
            for span in guarded.iter().filter(overlaps) {
                if span.start > from {
                    pieces.push((from, span.start));
                }
                from = from.max(span.end);
            }
            if from < end {
                pieces.push((from, end));
            }
            if pieces.is_empty() {
                return Err(read_only_text());
            }
            for (from, to) in pieces.into_iter().rev() {
                self.delete_unguarded(from, to);
            }
            return Ok(());
        }
        self.delete_unguarded(start, end);
        Ok(())
    }

    fn delete_unguarded(&mut self, start: usize, end: usize) {
        let text = String::from(self.buf.rope.slice(start..end));
        let mut props = Vec::new();
        self.buf.remove_raw(start, end, Some(&mut props));
        self.changes.push(Change::Delete {
            pos: start,
            text,
            props,
        });
    }

    pub fn set_point(&mut self, pos: usize) -> Result<(), WireError> {
        if pos > self.buf.len_chars() {
            return Err(out_of_range(
                format_args!("set-point {pos}"),
                self.buf.len_chars(),
            ));
        }
        self.buf.point = pos;
        Ok(())
    }

    /// Give the characters `start..end` the text property `name` (nil removes it), as one
    /// change of the transaction.
    pub fn set_prop(
        &mut self,
        start: usize,
        end: usize,
        name: &str,
        value: &Value,
    ) -> Result<(), WireError> {
        if start > end || end > self.buf.len_chars() {
            return Err(out_of_range(
                format_args!("set-prop {start}..{end}"),
                self.buf.len_chars(),
            ));
        }
        if start == end {
            return Ok(());
        }
        // Removing a property from a range that carries none of it changes nothing, and so
        // is not refused even in a read-only buffer (R5; Emacs's `remove-text-properties`
        // changes nothing there either).
        if value.is_nil()
            && !self
                .buf
                .props
                .spans(name)
                .iter()
                .any(|s| s.start < end && start < s.end)
        {
            return Ok(());
        }
        if self.buf.read_only {
            return Err(read_only());
        }
        if !value.is_nil() && self.buf.props.would_pass_names_max(name) {
            return Err(WireError::new(
                crate::minibuffer::BAD_INPUT,
                format!(
                    "too many text properties ({})",
                    crate::props::PROP_NAMES_MAX
                ),
            ));
        }
        let old = self.buf.props.set(start, end, name, value);
        if old.is_empty() && value.is_nil() {
            // Removing a property from a range that does not carry it changes nothing.
            return Ok(());
        }
        self.changes.push(Change::SetProp {
            start,
            end,
            name: name.to_owned(),
            value: value.clone(),
            old,
        });
        Ok(())
    }

    pub(crate) fn op(&mut self, op: &Op) -> Result<(), WireError> {
        match op {
            Op::Insert { pos, text } => self.insert(wire_pos(*pos), text),
            Op::Delete { start, end } => self.delete(wire_pos(*start), wire_pos(*end)),
            Op::SetPoint { pos } => self.set_point(wire_pos(*pos)),
            Op::SetProp {
                start,
                end,
                name,
                value,
            } => self.set_prop(wire_pos(*start), wire_pos(*end), name, value),
            // The name only, never the operands (spec/core/text.md#R77).
            other => Err(WireError::new(
                error_kind::BAD_MESSAGE,
                format!("{} is not an operation on text", other.wire_name()),
            )),
        }
    }

    /// Undo everything recorded so far, leaving the buffer as it was.
    pub(crate) fn rollback(self) {
        for change in self.changes.iter().rev() {
            self.buf.revert(change);
        }
        self.buf.point = self.point_before;
        self.buf.marks = self.marks_before;
        self.buf.overlays.restore_positions(&self.ranges_before);
    }

    /// The recorded changes and the point before the first of them.
    pub(crate) fn finish(self) -> (Vec<Change>, usize) {
        (self.changes, self.point_before)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: engine/syntax#R9, engine/syntax#R10
    #[test]
    fn the_rope_changes_only_in_the_four_places_that_tell_the_syntax() {
        // The field is private, so this file is the only one that can change it.
        let source = include_str!("buffer.rs");
        let code = &source[..source.find("#[cfg(test)]\nmod tests").unwrap()];
        let count = |parts: &[&str]| code.matches(parts.concat().as_str()).count();
        // insert_raw; remove_raw; replace_all and replace_rope.
        assert_eq!(count(&["self.rope", ".insert("]), 1);
        assert_eq!(count(&["self.rope", ".remove("]), 1);
        assert_eq!(count(&["self.rope", " = "]), 2);
        for mutating in [".append(", ".split_off(", ".insert_char(", "_mut("] {
            assert_eq!(count(&["self.rope", mutating]), 0, "{mutating}");
        }
        assert_eq!(count(&["&mut ", "self.rope"]), 0);
    }

    fn buffer(text: &str) -> Buffer {
        let mut buf = Buffer::new(1);
        let mut rec = Recorder::new(&mut buf);
        rec.insert(0, text).unwrap();
        buf
    }

    // spec: core/text#R63
    #[test]
    fn a_raw_splice_clamps_its_range() {
        let mut buf = buffer("abcdef");
        buf.splice_raw(4, 2, "X");
        assert_eq!(buf.text(), "abcdXef");
        buf.splice_raw(5, 99, "Y");
        assert_eq!(buf.text(), "abcdXY");
        buf.splice_raw(99, 100, "Z");
        assert_eq!(buf.text(), "abcdXYZ");
    }

    // spec: core/text#R64
    #[test]
    fn mark_ids_are_not_reused_past_32_bits() {
        let mut buf = buffer("abc");
        buf.next_mark = MarkId::from(u32::MAX);
        let a = buf.add_mark(1);
        let b = buf.add_mark(2);
        assert_eq!(a, MarkId::from(u32::MAX) + 1);
        assert_ne!(a, b);
        assert!(a > 1 && b > a);
        assert_eq!(buf.mark(a), Some(1));
    }

    // spec: core/text#R77
    #[test]
    fn a_tree_operation_on_text_is_named_without_its_operands() {
        let mut buf = buffer("abc");
        let mut rec = Recorder::new(&mut buf);
        let op = Op::SetAttr {
            node: edom_protocol::NodeRef::Id(7),
            name: "a-long-attribute-name".into(),
            value: Some("x".repeat(1000)),
        };
        let error = rec.op(&op).unwrap_err();
        assert_eq!(error.message, "set-attr is not an operation on text");
    }

    // spec: core/text#R69
    #[test]
    fn a_buffer_carries_at_most_1024_property_names() {
        let mut buf = buffer("abc");
        let mut rec = Recorder::new(&mut buf);
        for n in 0..crate::props::PROP_NAMES_MAX {
            rec.set_prop(0, 1, &format!("p{n}"), &Value::Int(1))
                .unwrap();
        }
        let error = rec.set_prop(0, 1, "one-more", &Value::Int(1)).unwrap_err();
        assert_eq!(error.kind, "bad-input");
        assert_eq!(error.message, "too many text properties (1024)");
        // A name it has may still be set, and removing one is never refused.
        rec.set_prop(1, 2, "p0", &Value::Int(2)).unwrap();
        rec.set_prop(0, 1, "one-more", &Value::nil()).unwrap();
    }

    #[test]
    // spec: core/text#R45, core/text#R54
    fn set_point_past_the_end_is_the_end() {
        let mut buf = buffer("abc");
        buf.set_point(2);
        assert_eq!(buf.point(), 2);
        buf.set_point(99);
        assert_eq!(buf.point(), 3);
    }

    // spec: core/text#R1, core/text#R2, core/text#R3, core/text#R4
    #[test]
    fn positions_count_scalar_values() {
        let buf = buffer("aλ😀b");
        assert_eq!(buf.len_chars(), 4);
        assert_eq!(buf.char_at(2), Some('😀'));
        assert_eq!(buf.char_at(4), None);
        assert_eq!(buf.substring(1, 3).unwrap(), "λ😀");
        assert_eq!(buf.substring(4, 4).unwrap(), "");
        assert_eq!(
            buf.substring(3, 5).unwrap_err().kind,
            error_kind::OUT_OF_RANGE
        );
        assert_eq!(
            buf.substring(3, 2).unwrap_err().kind,
            error_kind::OUT_OF_RANGE
        );
    }

    // spec: core/text#R14
    #[test]
    fn point_is_an_advancing_marker() {
        let mut buf = buffer("hello");
        assert_eq!(buf.point(), 5);
        let mut rec = Recorder::new(&mut buf);
        rec.set_point(2).unwrap();
        rec.insert(2, "XY").unwrap(); // at point: advances
        assert_eq!(rec.buffer().point(), 4);
        rec.insert(5, "Z").unwrap(); // after point: stays
        assert_eq!(rec.buffer().point(), 4);
        rec.delete(0, 1).unwrap(); // before point: moves left
        assert_eq!(rec.buffer().point(), 3);
        rec.delete(1, 6).unwrap(); // spanning point: goes to the start
        assert_eq!(rec.buffer().point(), 1);
        rec.delete(1, 2).unwrap(); // starting at point: stays
        assert_eq!(rec.buffer().point(), 1);
        assert_eq!(buf.text(), "e");
    }

    // spec: core/text#R9, core/text#R10, core/text#R11
    #[test]
    fn lines_break_at_lf_only() {
        let buf = buffer("ab\r\ncd\u{2028}e\n");
        assert_eq!(buf.len_lines(), 3);
        assert_eq!(buf.line_of(0), 0);
        assert_eq!(buf.line_of(4), 1);
        assert_eq!(buf.line_start(1), 4);
        assert_eq!(buf.line_end(0), 3);
        assert_eq!(buf.line_end(1), 8);
        assert_eq!((buf.line_start(2), buf.line_end(2)), (9, 9));
        assert_eq!(buf.line_of(99), 2);
        assert_eq!(Buffer::new(1).len_lines(), 1);
    }

    // spec: core/text#R19
    #[test]
    fn rollback_restores_text_point_and_props() {
        let mut buf = buffer("hello world");
        let mut rec = Recorder::new(&mut buf);
        rec.set_prop(0, 5, "face", &Value::Str("bold".into()))
            .unwrap();
        rec.set_point(3).unwrap();
        let _ = rec.finish();
        let (text, point, props) = (buf.text(), buf.point(), buf.props.clone());

        let mut rec = Recorder::new(&mut buf);
        rec.insert(2, "XX").unwrap();
        rec.delete(1, 9).unwrap();
        rec.set_prop(0, 3, "face", &Value::nil()).unwrap();
        rec.set_point(0).unwrap();
        assert!(rec.delete(0, 99).is_err());
        rec.rollback();
        assert_eq!((buf.text(), buf.point()), (text, point));
        assert_eq!(buf.props, props);
    }

    // spec: core/text#R5
    #[test]
    fn no_op_edits_record_nothing() {
        let mut buf = buffer("abc");
        let mut rec = Recorder::new(&mut buf);
        rec.insert(1, "").unwrap();
        rec.delete(2, 2).unwrap();
        rec.set_prop(1, 1, "face", &Value::Int(1)).unwrap();
        rec.set_prop(0, 3, "face", &Value::nil()).unwrap();
        rec.set_point(1).unwrap();
        assert!(rec.finish().0.is_empty());
    }

    // spec: core/text#R2, core/text#R3
    #[test]
    fn huge_wire_positions_are_out_of_range() {
        let mut buf = buffer("abc");
        let mut rec = Recorder::new(&mut buf);
        let err = rec.op(&Op::SetPoint { pos: u64::MAX }).unwrap_err();
        assert_eq!(err.kind, error_kind::OUT_OF_RANGE);
        let err = rec.op(&Op::Delete { start: 5, end: 9 }).unwrap_err();
        assert_eq!(err.message, "delete 5..9 but point-max is 3");
    }

    // spec: core/text#R18
    #[test]
    fn typing_inside_a_span_extends_it_and_at_its_edges_does_not() {
        let mut buf = buffer("abcdef");
        let mut rec = Recorder::new(&mut buf);
        rec.set_prop(2, 4, "face", &Value::Int(1)).unwrap();
        rec.insert(3, "X").unwrap();
        rec.insert(2, "L").unwrap();
        rec.insert(6, "R").unwrap();
        assert_eq!(buf.text(), "abLcXdRef");
        let spans = buf.prop_spans("face");
        assert_eq!((spans[0].start, spans[0].end), (3, 6));
        assert_eq!(buf.prop_at(4, "face"), Some(&Value::Int(1)));
        assert_eq!(buf.prop_at(2, "face"), None);
        assert_eq!(buf.props_at(3).count(), 1);
        buf.check_invariants().unwrap();
    }
}
