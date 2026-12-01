//! `.`: what the last change is, how it is recorded, and how it is made again (EV-0035,
//! spec/input/evil.md R80, R81, R129 to R137).
//!
//! A change is recorded as Vim records its redo buffer:
//!
//! - the keys typed, as [`Step::Key`], but with the counts typed in normal state folded into
//!   one count (`2d3w` is `6` and `dw`), which a count given to `.` replaces;
//! - what a command did in insert state that typing its keys again would not do the same way
//!   (`C-r`'s register, a completion, a yank) as the text it changed around point
//!   ([`Step::Edit`]): Vim's "the inserted text";
//! - for a change made in visual state, the extent the operator acted on ([`Extent`]) and the
//!   keys from the operator on: `.` selects as much from point (Vim's `visual-repeat`);
//! - whether it ran a Lisp command: then `.` plays its keys as a keyboard macro the session
//!   drives, waiting for the Lisp command as a macro does, since the core cannot run it.
//!
//! A unit that ran a Lisp command may edit only once the command has run, after its key was
//! handled: it waits ([`Waiting`]) until edits of its invokes are in the log.

use std::collections::HashMap;

use edom_protocol::{InvokeId, KeyChord, TxnSource};

use super::{CharRead, CharUse, EvilState, Selection, CHAR_ARGUMENT};
use crate::buffer::Change as TextChange;
use crate::editor::{Editor, KeyOutcome};
use crate::txn::TxnKind;

/// How `.` repeats a command (evil's `repeat` property of a command:
/// `evil-declare-repeat`, `evil-declare-change-repeat`, `evil-declare-ignore-repeat`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepeatType {
    /// Its keys are typed again (the default).
    Keys,
    /// In insert state, what it changed around point is made again, not its keys: a
    /// completion, a yank, a register put. Elsewhere as [`RepeatType::Keys`].
    Change,
    /// Not part of a change: its keys are left out, and it does not keep the change from
    /// being recorded (a request for completions, a move through their list).
    Ignore,
}

/// One step of a change.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Step {
    /// A key typed again through key dispatch.
    Key(KeyChord),
    /// A digit typed as a count in normal state (R10); only in a unit, folded into the
    /// change's count when it is recorded.
    Count(KeyChord),
    /// What a command did in insert state, relative to point, and the keys that ran it (typed
    /// instead when the change is played as a keyboard macro).
    Edit(RelEdit, Vec<KeyChord>),
}

/// Changes to the text relative to point, and where point went.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RelEdit {
    changes: Vec<RelChange>,
    point: isize,
}

#[derive(Debug, Clone, PartialEq)]
enum RelChange {
    Insert { at: isize, text: String },
    Delete { at: isize, len: usize },
}

/// What a visual operator acted on, as Vim repeats it (`:help visual-repeat`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Extent {
    /// Characters within one line: as many characters.
    Chars(usize),
    /// Lines: as many lines.
    Lines(usize),
    /// Characters over several lines: as many lines, and on the last one up to the same
    /// column.
    Span { lines: usize, last_col: usize },
    /// A block: as many lines and columns, or to every line's end after `$`.
    Block {
        lines: usize,
        cols: usize,
        to_eol: bool,
    },
}

/// A change `.` repeats.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Change {
    pub(crate) count: Option<i64>,
    pub(crate) steps: Vec<Step>,
    pub(crate) visual: Option<Extent>,
    /// It ran a Lisp command.
    pub(crate) lisp: bool,
}

/// What `.` knows of the keys being typed (the unit, R80).
#[derive(Debug, Default)]
pub(crate) struct Unit {
    steps: Vec<Step>,
    /// Where the key sequence being typed began in `steps`.
    seq_start: usize,
    /// In visual state: where the keys of the command that acts on the selection begin, and
    /// the extent of the selection then.
    visual: Option<(usize, Extent)>,
    lisp: bool,
    invokes: Vec<InvokeId>,
    /// The length of the log before the key being typed.
    log_before_key: usize,
    /// The key being typed is the register's name after `C-r`.
    register_name: bool,
    /// How many marked items had been put before the key being typed
    /// ([`Editor::kills_secret_puts`]).
    secret_puts_before: u64,
}

/// A unit that ran a Lisp command and is waiting for its edits.
#[derive(Debug)]
struct Waiting {
    change: Change,
    log: usize,
    invokes: Vec<InvokeId>,
}

/// `.`'s state.
#[derive(Debug, Default)]
pub(crate) struct Repeat {
    pub(crate) unit: Unit,
    pub(crate) last: Option<Change>,
    waiting: Option<Waiting>,
    /// The key just handled ran a Lisp command, whose invoke the session sends next.
    awaiting_invoke: bool,
    /// The Lisp command that key ran: only an invoke of it is the key's (R142).
    awaiting_command: Option<String>,
    /// A `.` is being replayed here and now: it does not run `.` again.
    pub(crate) in_dot: bool,
    /// The serial of the prompt open when a `.` played as a keyboard macro began.
    pub(crate) dot_prompt: Option<Option<u64>>,
    /// While `.` types a change inline: which key it is typing (1-based) and the key.
    dot_key: Option<(usize, KeyChord)>,
    /// Why the inline `.` stopped: a key would have run a command that acts outside the
    /// buffer (R138).
    dot_stopped: Option<String>,
    declared: HashMap<String, RepeatType>,
}

/// The most copies an insert with a count makes, and bytes (R92).
const INSERT_COPIES_MAX: usize = 10_000;

impl Editor {
    /// Declare how `.` repeats `command` (evil's `evil-declare-change-repeat` and
    /// `evil-declare-ignore-repeat`).
    pub fn evil_declare_repeat(&mut self, command: &str, repeat: RepeatType) {
        self.evil.repeat.declared.insert(command.to_owned(), repeat);
    }

    pub(crate) fn evil_repeat_type(&self, command: &str) -> RepeatType {
        self.evil
            .repeat
            .declared
            .get(command)
            .copied()
            .unwrap_or(RepeatType::Keys)
    }

    /// The session started invoke `id` for a Lisp command: when it is the one the key just
    /// typed ran, its edits are the unit's.
    pub fn evil_lisp_invoked(&mut self, id: InvokeId) {
        let repeat = &mut self.evil.repeat;
        if !std::mem::take(&mut repeat.awaiting_invoke) {
            return;
        }
        if !self.evil.unit.is_empty() {
            repeat.unit.invokes.push(id);
        } else if let Some(waiting) = repeat.waiting.as_mut() {
            waiting.invokes.push(id);
        }
    }

    /// The session started invoke `id` of Lisp command `command`: the key just typed's
    /// only when it is that key's command, started for the owner, not remote control's
    /// (R142). The session calls this for every invoke it starts.
    pub fn evil_lisp_invoked_for(&mut self, id: InvokeId, command: &str) {
        let repeat = &self.evil.repeat;
        if !repeat.awaiting_invoke
            || repeat.awaiting_command.as_deref() != Some(command)
            || self.running_for_remote_control()
        {
            return;
        }
        self.evil_lisp_invoked(id);
    }

    /// The Lisp runtimes were dropped (`reload-init`, `restart-lisp`): invoke ids begin
    /// again with the next, so no invoke a unit or a waiting change took is matched any
    /// more (R142).
    pub fn evil_lisp_gone(&mut self) {
        let repeat = &mut self.evil.repeat;
        repeat.waiting = None;
        repeat.unit.invokes.clear();
        repeat.awaiting_invoke = false;
        repeat.awaiting_command = None;
    }

    /// The change `.` repeats now, as keys and the count (tests and `describe`).
    pub fn evil_last_change_keys(&mut self) -> Option<(Option<i64>, Vec<KeyChord>)> {
        self.evil_settle_waiting();
        let change = self.evil.repeat.last.as_ref()?;
        Some((change.count, change_keys(change)))
    }

    // ----- recording ----------------------------------------------------------------------

    /// A unit begins: nothing recorded of it yet.
    pub(crate) fn evil_repeat_unit_begins(&mut self) {
        self.evil_settle_waiting();
        self.evil.repeat.unit = Unit::default();
    }

    /// Before a key of the unit is handled.
    pub(crate) fn evil_repeat_before_key(&mut self, chord: KeyChord) {
        self.evil.repeat.awaiting_invoke = false;
        let counting = self.evil.state == EvilState::Normal
            && self.evil.read.is_none()
            && self.evil.line.is_none()
            && self.pending.is_empty()
            && self.minibuffer().is_none()
            && super::digit(chord).is_some_and(|d| d != 0 || self.prefix_arg().is_some());
        let register_name = matches!(
            self.evil.read,
            Some(CharRead {
                what: CharUse::InsertRegister,
                ..
            })
        );
        let log = self.log.len();
        let secret_puts = self.kills_secret_puts();
        let unit = &mut self.evil.repeat.unit;
        unit.steps.push(if counting {
            Step::Count(chord)
        } else {
            Step::Key(chord)
        });
        unit.log_before_key = log;
        unit.register_name = register_name;
        unit.secret_puts_before = secret_puts;
    }

    /// The key just handled was taken back out of the unit (`C-h` asking about the sequence).
    pub(crate) fn evil_repeat_forget_key(&mut self) {
        self.evil.repeat.unit.steps.pop();
    }

    /// After a key of the unit ran `command` natively. Returns whether the command taints
    /// the unit (it may not be repeated).
    pub(crate) fn evil_repeat_ran(&mut self, command: &str, was_insert: bool) -> bool {
        let mut kind = self.evil_repeat_type(command);
        if command == CHAR_ARGUMENT && self.evil.repeat.unit.register_name {
            kind = RepeatType::Change;
        }
        match kind {
            RepeatType::Ignore => {
                let unit = &mut self.evil.repeat.unit;
                unit.steps.truncate(unit.seq_start);
                return false;
            }
            // A key that put a password manager's item stays keys: its text is kept nowhere
            // `.` reads it back, and `.` puts what the register holds then
            // (spec/input/evil.md#R139).
            RepeatType::Change
                if was_insert
                    && self.evil.state == EvilState::Insert
                    && self.kills_secret_puts() == self.evil.repeat.unit.secret_puts_before =>
            {
                let edit = self.evil_rel_edit(self.evil.repeat.unit.log_before_key);
                let unit = &mut self.evil.repeat.unit;
                let keys = step_keys(&unit.steps[unit.seq_start.min(unit.steps.len())..]);
                unit.steps.truncate(unit.seq_start);
                if let Some(edit) = edit {
                    unit.steps.push(Step::Edit(edit, keys));
                }
            }
            _ => {}
        }
        // `.` replays keys with nobody asked, so it never repeats an external command.
        self.command(command)
            .is_some_and(|spec| spec.effect == edom_protocol::Effect::External)
    }

    /// After a key of the unit handed `command` to the Lisp runtime. Returns whether it
    /// taints the unit: an external command, a guarded package's.
    pub(crate) fn evil_repeat_ran_lisp(&mut self, command: &str) -> bool {
        if self.evil_repeat_type(command) == RepeatType::Ignore {
            let unit = &mut self.evil.repeat.unit;
            unit.steps.truncate(unit.seq_start);
            return false;
        }
        let external = self
            .command(command)
            .is_some_and(|spec| spec.effect == edom_protocol::Effect::External);
        let guarded = self
            .command_package(command)
            .and_then(|package| self.principal_of_package(package))
            .is_some();
        if external || guarded {
            return true;
        }
        self.evil.repeat.unit.lisp = true;
        self.evil.repeat.awaiting_invoke = true;
        self.evil.repeat.awaiting_command = Some(command.to_owned());
        false
    }

    /// After a key, the unit not yet over: where the next key sequence begins, and in visual
    /// state what is selected.
    pub(crate) fn evil_repeat_after_key(&mut self) {
        let between = self.pending.is_empty()
            && self.evil.op.is_none()
            && self.evil.read.is_none()
            && self.evil.line.is_none()
            && self.prefix_arg().is_none()
            && self.evil.registers.pending.is_none()
            && !self.describing;
        if !between {
            return;
        }
        let extent = if self.evil.state.is_visual() {
            self.selection().and_then(|s| self.extent_of(&s))
        } else {
            None
        };
        let unit = &mut self.evil.repeat.unit;
        unit.seq_start = unit.steps.len();
        if let Some(extent) = extent {
            unit.visual = Some((unit.steps.len(), extent));
        }
    }

    /// The unit is over, in normal state and untainted: it becomes the last change when it
    /// edited (`edited`: the log grew by an edit not a Lisp command's), or when the Lisp
    /// command it ran edits.
    pub(crate) fn evil_repeat_unit_ends(&mut self, edited: bool) {
        let unit = std::mem::take(&mut self.evil.repeat.unit);
        let lisp = unit.lisp;
        let invokes = unit.invokes.clone();
        let change = unit_change(unit);
        if edited {
            self.evil.repeat.last = Some(change);
            self.evil.repeat.waiting = None;
        } else if lisp {
            self.evil_settle_waiting();
            self.evil.repeat.waiting = Some(Waiting {
                change,
                log: self.evil.unit_log,
                invokes,
            });
        }
    }

    /// A unit that ran a Lisp command becomes the last change once its command edited.
    pub(crate) fn evil_settle_waiting(&mut self) {
        let Some(waiting) = self.evil.repeat.waiting.as_ref() else {
            return;
        };
        let edited = self.log.get(waiting.log..).is_some_and(|new| {
            new.iter().any(|txn| {
                txn.kind == TxnKind::Edit
                    && txn.invoke.is_some_and(|id| waiting.invokes.contains(&id))
            })
        });
        if edited {
            let waiting = self.evil.repeat.waiting.take().expect("just seen");
            self.evil.repeat.last = Some(waiting.change);
        }
    }

    /// What the edits since `log` in the current buffer did, relative to the point before
    /// them.
    pub(crate) fn evil_rel_edit(&self, log: usize) -> Option<RelEdit> {
        let buffer = self.current;
        let txns: Vec<_> = self
            .log
            .get(log..)?
            .iter()
            .filter(|t| t.buffer == buffer && t.kind == TxnKind::Edit)
            .collect();
        let first = txns.first()?;
        let origin = first.point_before as isize;
        let mut changes = Vec::new();
        for txn in &txns {
            for change in &txn.changes {
                match change {
                    TextChange::Insert { pos, text } => changes.push(RelChange::Insert {
                        at: *pos as isize - origin,
                        text: text.clone(),
                    }),
                    TextChange::Delete { pos, text, .. } => changes.push(RelChange::Delete {
                        at: *pos as isize - origin,
                        len: text.chars().count(),
                    }),
                    _ => {}
                }
            }
        }
        let last = txns.last()?;
        Some(RelEdit {
            changes,
            point: last.point_after as isize - origin,
        })
    }

    /// Make `edit` again at point.
    pub(crate) fn evil_apply_rel_edit(&mut self, edit: &RelEdit) {
        let buffer = self.current;
        let _ = self.edit(buffer, TxnSource::User, None, |rec| {
            let origin = rec.buffer().point() as isize;
            for change in &edit.changes {
                let len = rec.buffer().len_chars();
                let at = (origin
                    + match change {
                        RelChange::Insert { at, .. } | RelChange::Delete { at, .. } => *at,
                    })
                .clamp(0, len as isize) as usize;
                match change {
                    RelChange::Insert { text, .. } => rec.insert(at, text)?,
                    RelChange::Delete { len: n, .. } => rec.delete(at, (at + n).min(len))?,
                }
            }
            let len = rec.buffer().len_chars() as isize;
            rec.set_point((origin + edit.point).clamp(0, len) as usize)
        });
    }

    /// The extent of the visual selection `s`, as `.` repeats it.
    fn extent_of(&self, s: &Selection) -> Option<Extent> {
        let buf = self.buffer(s.buffer)?;
        if let Some(block) = s.block {
            let to_eol = block.to_line_ends();
            return Some(Extent::Block {
                lines: block.last - block.first + 1,
                cols: if to_eol {
                    1
                } else {
                    block.right.saturating_sub(block.left).max(1)
                },
                to_eol,
            });
        }
        let first = buf.line_of(s.start);
        if s.linewise {
            let last = buf.line_of(s.end);
            return Some(Extent::Lines(last - first + 1));
        }
        let end = s.end.max(s.start + 1) - 1;
        let last = buf.line_of(end);
        if last == first {
            Some(Extent::Chars(end + 1 - s.start))
        } else {
            Some(Extent::Span {
                lines: last - first + 1,
                last_col: end - buf.line_start(last),
            })
        }
    }

    /// Select `extent` from point, in the visual state it was made in.
    fn evil_select_extent(&mut self, extent: Extent) {
        let buffer = self.current;
        let Some(buf) = self.buffer(buffer) else {
            return;
        };
        let point = buf.point();
        let line = buf.line_of(point);
        let column = point - buf.line_start(line);
        let last_line = buf.len_lines().saturating_sub(1);
        let on_line = |line: usize, col: usize| {
            let start = buf.line_start(line);
            let len = buf.line_end(line) - start;
            start + col.min(len.saturating_sub(1))
        };
        let (state, head) = match extent {
            Extent::Chars(n) => (
                EvilState::Visual { linewise: false },
                on_line(line, column + n.saturating_sub(1)),
            ),
            Extent::Lines(n) => (
                EvilState::Visual { linewise: true },
                on_line((line + n.saturating_sub(1)).min(last_line), column),
            ),
            Extent::Span { lines, last_col } => (
                EvilState::Visual { linewise: false },
                on_line((line + lines.saturating_sub(1)).min(last_line), last_col),
            ),
            Extent::Block { lines, cols, .. } => (
                EvilState::VisualBlock,
                on_line(
                    (line + lines.saturating_sub(1)).min(last_line),
                    column + cols.saturating_sub(1),
                ),
            ),
        };
        self.evil_set_state(state);
        let _ = self.set_point(buffer, head);
        if let Extent::Block { to_eol: true, .. } = extent {
            self.goal_column = Some(usize::MAX);
        }
    }

    // ----- replaying ----------------------------------------------------------------------

    /// `.`: make the last change again, `count` replacing its count (R81).
    pub(crate) fn evil_replay(&mut self, count: Option<i64>) {
        if self.evil.repeat.in_dot {
            return;
        }
        self.evil_settle_waiting();
        let Some(last) = self.evil.repeat.last.as_mut() else {
            self.set_message("Nothing to repeat");
            return;
        };
        // A count given to the repeat replaces the recorded one from now on; a visual
        // change is made over its extent, whatever the count (Vim's).
        if last.visual.is_none() {
            last.count = count.filter(|n| *n > 0).or(last.count);
        }
        let change = last.clone();
        // Inside `:normal` the keys are already being typed here and now.
        if change.lisp && !self.evil.replaying && self.evil_replay_as_macro(&change) {
            self.evil.tainted = true;
            return;
        }
        self.evil_replay_inline(&change);
    }

    /// Type the change here and now, the core alone, as one undo step.
    fn evil_replay_inline(&mut self, change: &Change) {
        let outer_replaying = std::mem::replace(&mut self.evil.replaying, true);
        self.evil.repeat.in_dot = true;
        let buffer = self.current;
        let prompt = self.minibuffer().map(crate::Minibuffer::serial);
        // Inside `:normal` the replay joins its undo step.
        let outer = (!outer_replaying).then(|| {
            let group = self.fresh_group();
            self.held_group.replace(group)
        });
        if let Some(extent) = change.visual {
            self.evil_select_extent(extent);
        }
        let mut typed = 0;
        let count_keys: Vec<KeyChord> = change
            .count
            .map(|n| n.to_string().chars().map(KeyChord::char).collect())
            .unwrap_or_default();
        self.evil.repeat.dot_stopped = None;
        let keys = count_keys
            .into_iter()
            .map(Step::Key)
            .chain(change.steps.iter().cloned());
        for step in keys {
            match step {
                Step::Key(chord) | Step::Count(chord) => {
                    typed += 1;
                    self.evil.repeat.dot_key = Some((typed, chord));
                    let outcome = self.replay_key(chord);
                    if matches!(outcome, KeyOutcome::Remote(_))
                        || self.evil.repeat.dot_stopped.is_some()
                    {
                        break;
                    }
                }
                Step::Edit(edit, _) => self.evil_apply_rel_edit(&edit),
            }
        }
        self.evil.repeat.dot_key = None;
        let stopped = self.evil.repeat.dot_stopped.take();
        self.evil_end_replay(prompt);
        if let Some(stopped) = stopped {
            self.set_message(stopped);
        }
        self.evil.replaying = outer_replaying;
        self.evil.repeat.in_dot = false;
        // The group held before belongs to the buffer the repeat started in.
        if let Some(outer) = outer {
            self.held_group = outer.filter(|_| self.current == buffer);
        }
        self.evil.tainted = true;
        self.evil_fix_cursor();
    }

    /// Whether command `name` (of `effect`) may run as a key an inline `.` types again: an
    /// `external` command, or a guarded package's, stops the replay before it runs, as a
    /// keyboard macro's would (R138). The class at record time is not enough: the keys are
    /// looked up again where `.` is typed.
    pub(crate) fn evil_dot_may_run(
        &mut self,
        name: &str,
        effect: edom_protocol::Effect,
    ) -> Result<(), edom_protocol::WireError> {
        if !self.evil.repeat.in_dot {
            return Ok(());
        }
        let Some((n, chord)) = self.evil.repeat.dot_key else {
            return Ok(());
        };
        let guarded = self
            .command_package(name)
            .and_then(|package| self.principal_of_package(package))
            .is_some();
        if effect != edom_protocol::Effect::External && !guarded {
            return Ok(());
        }
        let message = format!(
            "The repeat stopped at key {n} ({chord}): it would run {}, which acts outside this \
             buffer",
            crate::unicode::shown_name(name, 80)
        );
        self.evil.repeat.dot_stopped = Some(message.clone());
        Err(edom_protocol::WireError::new(
            edom_protocol::error_kind::EFFECT_DENIED,
            message,
        ))
    }

    /// A change that ran a Lisp command: its keys are played as a keyboard macro, which the
    /// session drives, so the Lisp command runs and the keys after it wait for it. Returns
    /// whether it was handed over.
    fn evil_replay_as_macro(&mut self, change: &Change) -> bool {
        let mut keys: Vec<KeyChord> = change
            .count
            .map(|n| n.to_string().chars().map(KeyChord::char).collect())
            .unwrap_or_default();
        keys.extend(change_keys_only(change));
        let prompt = self.minibuffer().map(crate::Minibuffer::serial);
        match self.kmacro_play_dot(&keys) {
            Ok(Some(scheduled)) => {
                // The keys are typed after this command: what they act on is selected now.
                if let Some(extent) = change.visual {
                    self.evil_select_extent(extent);
                }
                if scheduled {
                    self.evil.repeat.dot_prompt = Some(prompt);
                }
                true
            }
            Ok(None) => false,
            Err(error) => {
                self.set_message(error.message);
                true
            }
        }
    }

    /// The keys of a `.` played as a keyboard macro have all been typed, or it stopped.
    pub(crate) fn evil_dot_played(&mut self) {
        if let Some(prompt) = self.evil.repeat.dot_prompt.take() {
            self.evil_end_replay(prompt);
            self.evil_fix_cursor();
        }
    }

    /// A replay ends as `:normal` does (R104): what it left unfinished is cancelled, a
    /// prompt it opened is aborted, and the state is normal.
    fn evil_end_replay(&mut self, prompt: Option<u64>) {
        self.evil_cancel_pending();
        self.cancel_prefix();
        if self
            .minibuffer()
            .is_some_and(|m| Some(m.serial()) != prompt)
        {
            self.abort_prompt();
        }
        if self.evil.state != EvilState::Normal {
            self.evil_set_state(EvilState::Normal);
        }
    }

    // ----- inserts with a count -----------------------------------------------------------

    /// An insert command ran with a count: on leaving insert state the text typed is put
    /// `count - 1` times more (Vim's `3ix`, `2o`).
    pub(crate) fn evil_insert_count(&mut self, count: Option<usize>, kind: InsertKind) {
        let start = self.point();
        self.evil.insert_repeat = count
            .filter(|n| *n > 1)
            .map(|n| (n, kind, self.current, start));
    }

    /// Leaving insert state: the copies an insert with a count asked for.
    pub(crate) fn evil_finish_insert_count(&mut self) {
        let Some((count, kind, buffer, start)) = self.evil.insert_repeat.take() else {
            return;
        };
        if buffer != self.current || self.evil.block_insert.is_some() {
            return;
        }
        let Some(buf) = self.buffer(buffer) else {
            return;
        };
        let point = buf.point();
        if point <= start {
            return;
        }
        let Ok(text) = buf.substring(start, point) else {
            return;
        };
        let copies = (count - 1)
            .min(INSERT_COPIES_MAX)
            .min(super::commands::MAX_PASTE_BYTES / text.len().max(1));
        for _ in 0..copies {
            let result = match kind {
                InsertKind::Insert => self
                    .edit(buffer, TxnSource::User, None, |rec| {
                        let point = rec.buffer().point();
                        rec.insert(point, &text)
                    })
                    .map(|_| ()),
                InsertKind::Open => self.evil_open_copy(buffer, &text),
                InsertKind::Replace => self.evil_overwrite_text(buffer, &text),
            };
            if result.is_err() {
                break;
            }
        }
    }

    /// One more line below with `text` on it (`3o`).
    fn evil_open_copy(
        &mut self,
        buffer: edom_protocol::BufferId,
        text: &str,
    ) -> Result<(), crate::WireError> {
        self.edit(buffer, TxnSource::User, None, |rec| {
            let buf = rec.buffer();
            let end = buf.line_end(buf.line_of(buf.point()));
            rec.insert(end, "\n")?;
            rec.set_point(end + 1)
        })?;
        self.indent_new_line(buffer);
        self.edit(buffer, TxnSource::User, None, |rec| {
            let point = rec.buffer().point();
            rec.insert(point, text)
        })?;
        Ok(())
    }
}

impl Editor {
    // ----- replace state (`R`) -------------------------------------------------------------

    /// Where the text typed in insert state began in `buffer`, while it is in insert state.
    pub(crate) fn evil_insert_start(&self, buffer: edom_protocol::BufferId) -> Option<usize> {
        self.evil
            .insert_start
            .filter(|(b, _)| *b == buffer && self.evil.state == EvilState::Insert)
            .map(|(_, pos)| pos)
    }

    /// Whether `buffer` is in replace state (`R`): typed characters replace those at point.
    fn evil_replacing(&self, buffer: edom_protocol::BufferId) -> bool {
        self.evil.enabled()
            && self.evil.state == EvilState::Insert
            && self.evil.replace.is_some()
            && buffer == self.current
    }

    /// `self-insert-command` in replace state: `c`, `count` times, over the characters at
    /// point; past a line's end it is added. `None` outside replace state.
    pub(crate) fn evil_overwrite(
        &mut self,
        buffer: edom_protocol::BufferId,
        c: char,
        count: usize,
    ) -> Option<Result<(), crate::WireError>> {
        if !self.evil_replacing(buffer) {
            return None;
        }
        let text: String = std::iter::repeat_n(c, count.min(INSERT_COPIES_MAX)).collect();
        Some(self.evil_overwrite_text(buffer, &text))
    }

    /// Put `text` at point over the characters there, as replace state types it.
    pub(crate) fn evil_overwrite_text(
        &mut self,
        buffer: edom_protocol::BufferId,
        text: &str,
    ) -> Result<(), crate::WireError> {
        let mut replaced = Vec::new();
        self.edit(buffer, TxnSource::User, None, |rec| {
            for c in text.chars() {
                let point = rec.buffer().point();
                let old = rec.buffer().char_at(point).filter(|old| *old != '\n');
                if old.is_some() {
                    rec.delete(point, point + 1)?;
                }
                replaced.push(old);
                rec.insert(point, c.encode_utf8(&mut [0; 4]))?;
                rec.set_point(point + 1)?;
            }
            Ok(())
        })?;
        if let Some(stack) = self.evil.replace.as_mut() {
            stack.extend(replaced);
        }
        Ok(())
    }

    /// `DEL` in replace state: the last character typed over is put back, or the one added
    /// taken away; before what was typed point only moves back (Vim's). `None` outside
    /// replace state.
    pub(crate) fn evil_replace_backspace(
        &mut self,
        buffer: edom_protocol::BufferId,
        count: usize,
    ) -> Option<Result<(), crate::WireError>> {
        if !self.evil_replacing(buffer) {
            return None;
        }
        // At most what was typed over in this visit is put back, and point moves back by at
        // most what is before it: the count costs nothing more (R141).
        let stack = self.evil.replace.as_mut()?;
        let taken = count.min(stack.len());
        let undo: Vec<Option<char>> = stack.drain(stack.len() - taken..).rev().collect();
        let mut back = count - taken;
        Some(
            self.edit(buffer, TxnSource::User, None, |rec| {
                for old in undo {
                    let point = rec.buffer().point();
                    if point == 0 {
                        back = 0;
                        break;
                    }
                    match old {
                        // Typed over `c`: `c` again.
                        Some(c) => {
                            rec.delete(point - 1, point)?;
                            rec.insert(point - 1, c.encode_utf8(&mut [0; 4]))?;
                        }
                        // Added at a line's end: gone again.
                        None => rec.delete(point - 1, point)?,
                    }
                    rec.set_point(point - 1)?;
                }
                // Before what was typed, point only moves back.
                let point = rec.buffer().point();
                if back == 0 || point == 0 {
                    return Ok(());
                }
                rec.set_point(point - back.min(point))
            })
            .map(|_| ()),
        )
    }

    /// `R`: enter replace state.
    pub(crate) fn evil_replace_state(&mut self, count: Option<usize>) {
        self.evil_set_state(EvilState::Insert);
        self.evil.replace = Some(Vec::new());
        self.evil_insert_count(count, InsertKind::Replace);
    }
}

/// Which insert command a count repeats the text of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InsertKind {
    /// `i`, `a`, `I`, `A`: the text again at point.
    Insert,
    /// `o`, `O`: the text again on new lines below.
    Open,
    /// `R`: the text again, replacing.
    Replace,
}

/// The keys of `steps`.
fn step_keys(steps: &[Step]) -> Vec<KeyChord> {
    let mut keys = Vec::new();
    for step in steps {
        match step {
            Step::Key(chord) | Step::Count(chord) => keys.push(*chord),
            Step::Edit(_, typed) => keys.extend(typed.iter().copied()),
        }
    }
    keys
}

/// The keys of a change without its count.
fn change_keys_only(change: &Change) -> Vec<KeyChord> {
    step_keys(&change.steps)
}

/// The keys `.` types for `change`, its count first.
fn change_keys(change: &Change) -> Vec<KeyChord> {
    let mut keys: Vec<KeyChord> = change
        .count
        .map(|n| n.to_string().chars().map(KeyChord::char).collect())
        .unwrap_or_default();
    keys.extend(change_keys_only(change));
    keys
}

/// The change a unit makes: its counts folded into one (`2d3w` is 6 and `dw`, Vim's),
/// and for a visual change the keys from the operator on.
fn unit_change(unit: Unit) -> Change {
    let (steps, visual) = match unit.visual {
        Some((start, extent)) => (
            unit.steps
                .get(start..)
                .map(<[Step]>::to_vec)
                .unwrap_or_default(),
            Some(extent),
        ),
        None => (unit.steps, None),
    };
    let mut count: Option<i64> = None;
    let mut typing: Option<i64> = None;
    let mut kept = Vec::with_capacity(steps.len());
    for step in steps {
        match step {
            Step::Count(chord) if visual.is_none() => {
                let d = i64::from(super::digit(chord).unwrap_or(0));
                typing = Some(typing.unwrap_or(0).saturating_mul(10).saturating_add(d));
            }
            step => {
                if let Some(n) = typing.take() {
                    count = Some(count.unwrap_or(1).saturating_mul(n));
                }
                kept.push(match step {
                    Step::Count(chord) => Step::Key(chord),
                    other => other,
                });
            }
        }
    }
    Change {
        count,
        steps: kept,
        visual,
        lisp: unit.lisp,
    }
}
