//! What `I`, `A` and `c` on a block, and `I` and `A` on lines, type on the other lines
//! (spec/input/evil.md#R44, R157 to R160; EV-0039).
//!
//! As evil does it (`evil-cleanup-insert-state` over `evil-insert-vcount`): the keys typed
//! in insert state are recorded, as `.` records them, and when insert state is left they are
//! typed again on each of the other lines, point first put at the column (or the first
//! non-blank, or the line's end). So everything typed reaches every line, whichever way it
//! came (a key, the system's text typed as keys, an input method), and a `DEL`, `C-w` or
//! `C-u` that deleted before the column on the first line deletes before it on each line.
//! A key that ran a Lisp command cannot be typed again here and now: then what the insert
//! did to the first line, relative to where it began, is made on each line instead.

use edom_protocol::{BufferId, KeyChord, TxnSource};

use crate::buffer::MarkId;
use crate::editor::{Editor, KeyOutcome};
use crate::evil::repeat::{RepeatType, Step};
use crate::evil::{motion, EvilState};
use crate::txn::Group;

/// Where a block insert types on each of the other lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Place {
    /// At this column. With `pad`, a shorter line is first filled with spaces up to it
    /// (`A` on a block); without, a line that ends before it is skipped (`I` and `c` on a
    /// block: evil's `evil-insert-skip-empty-lines`).
    Column { col: usize, pad: bool },
    /// At the end of the line (`A` after `$`, `A` on lines).
    LineEnd,
    /// At the first non-blank character (`I` on lines).
    FirstNonBlank,
}

/// The most keys of one insert typed again on the other lines; an insert with more is made
/// on them as what it did to the first line.
const KEYS_MAX: usize = 4096;

/// A block insert in progress: what is typed on the first line is typed on `lines` too
/// when insert state is left.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct BlockInsert {
    buffer: BufferId,
    /// The start of each other line, as a mark that follows what is typed on the first
    /// (a line break typed there moves the lines below it down).
    lines: Vec<MarkId>,
    place: Place,
    /// How many times the text is typed on each line (`3I` types it three times).
    count: usize,
    /// What was typed: keys, and what commands whose keys would not do the same again
    /// (a completion, `C-r`'s register) changed around point.
    steps: Vec<Step>,
    /// The keys of a sequence not finished yet.
    pending: Vec<KeyChord>,
    /// The log's length before the key being typed, and when insert state was entered.
    log_before_key: usize,
    log_start: usize,
    /// A key ran a Lisp command, or there were too many keys: the insert is made on the
    /// other lines as what it did to the first.
    as_edit: bool,
    /// The key being handled was typed in this insert (not the one that began it).
    armed: bool,
}

impl BlockInsert {
    pub(crate) fn buffer(&self) -> BufferId {
        self.buffer
    }
}

/// A block insert that insert state was left from, waiting to be typed on the other lines
/// once the command that left it has finished.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct BlockReplay {
    buffer: BufferId,
    /// The start of each other line, as a mark that follows the edits made on the lines
    /// before it.
    lines: Vec<MarkId>,
    place: Place,
    count: usize,
    steps: Vec<Step>,
    /// Where point was on the first line when insert state was left.
    point: usize,
    /// The undo step of the insert, which the copies join.
    group: Option<Group>,
}

/// Enter insert state at column `col` of `line` (clamped) for a block insert onto `lines`,
/// typed `count` times on each.
pub(crate) fn begin_insert(
    ed: &mut Editor,
    buffer: BufferId,
    line: usize,
    col: usize,
    lines: Vec<usize>,
    place: Place,
    count: usize,
) -> crate::evil::commands::Outcome {
    let buf = ed.buf(buffer)?;
    let at = (buf.line_start(line) + col).min(buf.line_end(line));
    ed.set_point(buffer, at)?;
    let lines = match ed.tree.buffer_mut(buffer) {
        Some(leaf) => {
            let count = leaf.len_lines();
            lines
                .into_iter()
                .filter(|line| *line < count)
                .map(|line| {
                    let start = leaf.line_start(line);
                    leaf.add_mark(start)
                })
                .collect()
        }
        None => Vec::new(),
    };
    ed.evil_set_state(EvilState::Insert);
    let log = ed.log.len();
    ed.evil.block_insert = Some(BlockInsert {
        buffer,
        lines,
        place,
        count: count.max(1),
        steps: Vec::new(),
        pending: Vec::new(),
        log_before_key: log,
        log_start: log,
        as_edit: false,
        armed: false,
    });
    Ok(())
}

impl Editor {
    /// The insert a block insert is typing, if insert state was entered for one here.
    fn evil_block_insert_here(&mut self) -> Option<&mut BlockInsert> {
        let current = self.current;
        let insert = self.evil.state == EvilState::Insert;
        self.evil
            .block_insert
            .as_mut()
            .filter(|b| insert && b.buffer == current)
    }

    /// Before a key is handled in insert state: where the log is.
    pub(crate) fn evil_block_insert_before_key(&mut self) {
        let log = self.log.len();
        if let Some(insert) = self.evil_block_insert_here() {
            insert.log_before_key = log;
            insert.armed = true;
        }
    }

    /// After a key was handled: it is recorded, unless it left insert state (the `ESC`
    /// that ends the insert is not typed on the other lines).
    pub(crate) fn evil_block_insert_after_key(&mut self, chord: KeyChord, outcome: &KeyOutcome) {
        let repeat_type = match outcome {
            KeyOutcome::Ran { command } => Some(self.evil_repeat_type(command)),
            _ => None,
        };
        let edit = match repeat_type {
            Some(RepeatType::Change) => self
                .evil
                .block_insert
                .as_ref()
                .and_then(|b| self.evil_rel_edit(b.log_before_key)),
            _ => None,
        };
        let Some(insert) = self.evil_block_insert_here() else {
            return;
        };
        if insert.as_edit || !std::mem::take(&mut insert.armed) {
            return;
        }
        insert.pending.push(chord);
        match outcome {
            KeyOutcome::Pending => return,
            KeyOutcome::Remote(_) => insert.as_edit = true,
            KeyOutcome::Unbound(_) | KeyOutcome::Failed { .. } => {}
            KeyOutcome::Ran { .. } => match repeat_type {
                Some(RepeatType::Ignore) => {}
                Some(RepeatType::Change) => {
                    let keys = std::mem::take(&mut insert.pending);
                    if let Some(edit) = edit {
                        insert.steps.push(Step::Edit(edit, keys));
                    }
                }
                _ => insert
                    .steps
                    .extend(insert.pending.iter().copied().map(Step::Key)),
            },
        }
        insert.pending.clear();
        if insert.steps.len() > KEYS_MAX {
            insert.as_edit = true;
        }
    }

    /// Insert state is being left: a block insert is typed on its other lines once the
    /// command that left it has finished, or once the state has changed outside any command
    /// ([`Editor::evil_run_block_replay`]). Runs while insert state's undo group is still
    /// held, which the copies join.
    pub(crate) fn evil_finish_block_insert(&mut self) {
        let Some(insert) = self.evil.block_insert.take() else {
            return;
        };
        // Insert state left in another buffer than the one the insert began in.
        if insert.buffer != self.current || insert.lines.is_empty() {
            self.evil_forget_line_marks(insert.buffer, &insert.lines);
            return;
        }
        let steps = if insert.as_edit {
            match self.evil_rel_edit(insert.log_start) {
                Some(edit) => vec![Step::Edit(edit, Vec::new())],
                None => Vec::new(),
            }
        } else {
            insert.steps
        };
        if steps.is_empty() {
            self.evil_forget_line_marks(insert.buffer, &insert.lines);
            return;
        }
        let Some(point) = self.buffer(insert.buffer).map(crate::Buffer::point) else {
            return;
        };
        let lines = insert.lines;
        let group = self.held_group.or(self.active_group);
        self.evil.block_replay = Some(BlockReplay {
            buffer: insert.buffer,
            lines,
            place: insert.place,
            count: insert.count,
            steps,
            point,
            group,
        });
    }

    /// Type a block insert that insert state was left from on its other lines.
    pub(crate) fn evil_run_block_replay(&mut self) {
        let Some(replay) = self.evil.block_replay.take() else {
            return;
        };
        let buffer = replay.buffer;
        if self.current != buffer || self.buffer(buffer).is_none() {
            self.evil_forget_line_marks(buffer, &replay.lines);
            return;
        }
        // The keys are not recorded (for `.`, a keyboard macro), leaving insert state does
        // not end the undo step, and they join the insert's.
        let replaying = std::mem::replace(&mut self.evil.replaying, true);
        let in_dot = std::mem::replace(&mut self.evil.repeat.in_dot, true);
        let held = std::mem::replace(&mut self.held_group, replay.group);
        let state = self.evil.state;
        let mut point = replay.point;
        // `3I`: the first line has the text three times too (evil's `evil-insert-count`).
        if replay.count > 1 && self.set_point(buffer, point).is_ok() {
            self.evil_type_on_line(buffer, &replay.steps, replay.count - 1);
            point = self.point();
        }
        for mark in &replay.lines {
            if self.current != buffer {
                break;
            }
            let Some(at) = self.evil_block_line_place(buffer, *mark, replay.place) else {
                continue;
            };
            if self.set_point(buffer, at).is_err() {
                continue;
            }
            self.evil_type_on_line(buffer, &replay.steps, replay.count);
        }
        self.evil_forget_line_marks(buffer, &replay.lines);
        if self.current == buffer {
            let len = self.buffer(buffer).map_or(0, crate::Buffer::len_chars);
            let _ = self.set_point(buffer, point.min(len));
        }
        if self.evil.state != state {
            self.evil_set_state(state);
        }
        self.held_group = held;
        self.evil.repeat.in_dot = in_dot;
        self.evil.replaying = replaying;
        self.evil_fix_cursor();
    }

    /// Where the insert goes on the line whose start `mark` is: `None` to skip it (a line
    /// that ends before the column, without `pad`). Pads the line with spaces if asked.
    fn evil_block_line_place(
        &mut self,
        buffer: BufferId,
        mark: MarkId,
        place: Place,
    ) -> Option<usize> {
        let buf = self.buffer(buffer)?;
        let line = buf.line_of(buf.mark(mark)?);
        let start = buf.line_start(line);
        let len = buf.line_end(line) - start;
        match place {
            Place::Column { col, pad } if len < col => {
                if !pad {
                    return None;
                }
                let end = start + len;
                self.edit(buffer, TxnSource::User, None, |rec| {
                    rec.insert(end, &" ".repeat(col - len))
                })
                .ok()?;
                Some(start + col)
            }
            Place::Column { col, .. } => Some(start + col),
            Place::LineEnd => Some(start + len),
            Place::FirstNonBlank => Some(motion::first_non_blank(buf, line)),
        }
    }

    /// Type `steps` `count` times at point in insert state, as they were typed on the first
    /// line. Stops at a key that leaves insert state or the buffer, or that runs a Lisp
    /// command.
    fn evil_type_on_line(&mut self, buffer: BufferId, steps: &[Step], count: usize) {
        self.evil.state = EvilState::Insert;
        self.evil.insert_start = Some((buffer, self.point()));
        self.evil_sync_layers();
        'typing: for _ in 0..count {
            for step in steps {
                match step {
                    Step::Key(chord) | Step::Count(chord) => {
                        if matches!(self.replay_key(*chord), KeyOutcome::Remote(_)) {
                            break 'typing;
                        }
                    }
                    Step::Edit(edit, _) => self.evil_apply_rel_edit(edit),
                }
                if self.evil.state != EvilState::Insert || self.current != buffer {
                    break 'typing;
                }
            }
        }
        // Whatever the keys left unfinished is ended.
        self.pending.clear();
        self.evil_cancel_pending();
        self.evil.insert_start = None;
        self.evil.replace = None;
        if self.evil.state == EvilState::Insert {
            self.evil.state = EvilState::Normal;
            self.evil_sync_layers();
        }
    }

    fn evil_forget_line_marks(&mut self, buffer: BufferId, marks: &[MarkId]) {
        if let Some(leaf) = self.tree.buffer_mut(buffer) {
            for mark in marks {
                leaf.remove_mark(*mark);
            }
        }
    }
}
