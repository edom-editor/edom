//! The evil commands, their key bindings, and the operators.
//!
//! Every key is bound to a named command in one of the evil layers. A motion command moves
//! point, or, when an operator is pending, hands the range it covers to the operator.

use edom_protocol::{BufferId, Effect, KeyChord, SourceLoc, TxnSource, WireError};

use crate::command::Command;
use crate::command::Invocation;
use crate::editor::Editor;
use crate::evil::motion::{self, Find, Motion, MotionKind};
use crate::evil::registers::{self, ReadFor, RegisterKind, RegisterText};
use crate::evil::repeat::InsertKind;
use crate::evil::textobj::TextObject;
use crate::evil::{align, block, comment, marks, surround, LineRead, LineUse, Target};
use crate::evil::{
    CharRead, CharUse, EvilState, Operator, PendingOp, CHAR_ARGUMENT, EVIL_INSERT_LAYER,
    EVIL_LEADER_LAYER, EVIL_LEADER_PRECEDENCE, EVIL_MOTION_LAYER, EVIL_MOTION_PRECEDENCE,
    EVIL_NORMAL_LAYER, EVIL_OPERATOR_LAYER, EVIL_STATE_PRECEDENCE, EVIL_VISUAL_LAYER,
};
use crate::here;

pub(crate) const MOTION: &str = EVIL_MOTION_LAYER;
pub(crate) const NORMAL: &str = EVIL_NORMAL_LAYER;
pub(crate) const VISUAL: &str = EVIL_VISUAL_LAYER;
pub(crate) const OPERATOR: &str = EVIL_OPERATOR_LAYER;
const LEADER: &str = EVIL_LEADER_LAYER;

/// Pasting repeats the register at most this many times, and never beyond this many bytes.
const MAX_PASTE_REPEAT: usize = 10_000;
pub(crate) const MAX_PASTE_BYTES: usize = 1 << 26;

pub(crate) type Outcome = Result<(), WireError>;

/// What an operator acts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Span {
    /// The characters `[start, end)`.
    Chars(usize, usize),
    /// The lines `first..=last`, whole.
    Lines(usize, usize),
}

/// The count a command was given: a positive prefix argument.
pub(crate) fn count_of(inv: &Invocation) -> Option<usize> {
    inv.prefix_arg
        .filter(|n| *n > 0)
        .map(|n| usize::try_from(n).unwrap_or(usize::MAX))
}

/// `2d3w` deletes six words: the operator's count and the motion's multiply.
pub(crate) fn combine(a: Option<usize>, b: Option<usize>) -> Option<usize> {
    match (a, b) {
        (None, None) => None,
        _ => Some(a.unwrap_or(1).saturating_mul(b.unwrap_or(1))),
    }
}

/// Take the pending operator, if there is one, and leave operator-pending state.
pub(crate) fn take_operator(ed: &mut Editor) -> Option<PendingOp> {
    let pending = ed.evil.op.take();
    if pending.is_some() {
        ed.evil_sync_layers();
    }
    pending
}

/// Run a motion: move point, or apply the pending operator to what the motion covers.
pub(crate) fn run_motion(
    ed: &mut Editor,
    buffer: BufferId,
    motion: Motion,
    count: Option<usize>,
) -> Outcome {
    let pending = take_operator(ed);
    if let Some(pending) = pending.filter(|p| p.op.line_motion() == Some(motion)) {
        let lines = combine(pending.count, count).unwrap_or(1);
        let buf = ed.buf(buffer)?;
        let pos = buf.point();
        let span = lines_from(buf, pos, lines);
        return apply_pending(ed, buffer, pending, span, pos);
    }
    let count = combine(pending.and_then(PendingOp::motion_count), count);
    let width = match motion.is_screen() {
        true => ed.wrap_width(buffer),
        false => None,
    };
    let buf = ed.buf(buffer)?;
    let pos = buf.point();
    let goal = motion.is_vertical().then(|| {
        ed.goal_column.unwrap_or_else(|| match width {
            Some(w) => crate::wrap::screen_column(buf, w, pos),
            None => pos - buf.line_start(buf.line_of(pos)),
        })
    });
    let target = motion.target_in(buf, pos, count, goal, width);
    // In a terminal, a few motions know the shell's input line (as evil-ghostel's do).
    let target = ed.terminal_motion(buffer, motion, count, pos, target);
    let buf = ed.buf(buffer)?;
    let span = target.map(|target| {
        let (low, high) = (pos.min(target), pos.max(target));
        match motion.kind() {
            MotionKind::Linewise => Span::Lines(buf.line_of(low), buf.line_of(high)),
            MotionKind::Inclusive => Span::Chars(low, (high + 1).min(buf.len_chars())),
            MotionKind::Exclusive => {
                let blank = |i: usize| buf.char_at(i).is_some_and(char::is_whitespace);
                let mut end = high;
                if let (Motion::WordForward { .. }, Some(p)) = (motion, pending) {
                    if p.op.changes_words() && !blank(pos) {
                        // `cw` on a word changes the word and leaves the blanks after it.
                        while end > pos + 1 && blank(end - 1) {
                            end -= 1;
                        }
                    } else if buf.line_of(end) > buf.line_of(pos) {
                        // `dw` on the last word of a line stops at the end of that line:
                        // the line break and the next line's indentation stay.
                        let mut back = end;
                        while back > pos && matches!(buf.char_at(back - 1), Some(' ' | '\t')) {
                            back -= 1;
                        }
                        if back > pos && buf.char_at(back - 1) == Some('\n') {
                            end = back - 1;
                        }
                    }
                }
                // evil makes an exclusive motion that ends at the start of a line end
                // before that line's break, and makes it linewise if it also starts in a
                // line's indentation (`ys}`). Of the operators here only surround tells the
                // difference: `d}` is as it was, and the others take whole lines anyway.
                let surrounds = pending.is_some_and(|p| matches!(p.op, Operator::Surround { .. }));
                if !(surrounds && end > low && end == buf.line_start(buf.line_of(end))) {
                    Span::Chars(low, end)
                } else if low <= motion::first_non_blank(buf, buf.line_of(low)) {
                    Span::Lines(buf.line_of(low), buf.line_of(end - 1))
                } else {
                    Span::Chars(low, end - 1)
                }
            }
        }
    });

    if motion.is_vertical() {
        ed.goal_column = goal;
        ed.keep.goal_column = true;
    } else if matches!(motion, Motion::LineEnd | Motion::ScreenLineEnd) {
        // After `$`, `j` and `k` stay at the ends of lines.
        ed.goal_column = Some(usize::MAX);
        ed.keep.goal_column = true;
    }
    match (pending, target, span) {
        (Some(pending), Some(_), Some(span)) => {
            // Vim's motions whose deletes always fill register 1.
            ed.evil.registers.big_motion = matches!(
                motion,
                Motion::MatchBracket | Motion::ParagraphForward | Motion::ParagraphBackward
            );
            apply_pending(ed, buffer, pending, span, pos)
        }
        (None, Some(target), _) => {
            if motion.is_jump() && target != pos {
                ed.evil_push_jump();
            }
            ed.set_point(buffer, target)
        }
        // The motion cannot be made: nothing moves and a pending operator is dropped. A
        // keyboard macro stops there, as Vim's does (spec/input/kmacro.md#R26).
        _ => {
            ed.kmacro_bell("the motion cannot be made");
            Ok(())
        }
    }
}

/// Put `text` in the register named for this command (`"a`), else the unnamed one (the
/// newest entry of the kill ring), with Vim's numbered and small-delete registers
/// ([`Editor::evil_write_register`]). `deleted` says it was taken out of the buffer, not
/// copied (`clipboard-yanks-only`, P-09). Fails, before anything is edited, for a register
/// that cannot be written (`".dd`).
pub(crate) fn store(ed: &mut Editor, text: String, linewise: bool, deleted: bool) -> Outcome {
    let kind = if linewise {
        RegisterKind::Lines
    } else {
        RegisterKind::Chars
    };
    store_kind(ed, text, kind, deleted)
}

/// [`store`] with the register's kind given.
pub(crate) fn store_kind(
    ed: &mut Editor,
    text: String,
    kind: RegisterKind,
    deleted: bool,
) -> Outcome {
    let name = ed.evil_take_register();
    let big = std::mem::take(&mut ed.evil.registers.big_motion);
    // A secret being typed is copied nowhere (spec/input/emacs-editing.md#R90).
    if ed.kills_refused_in(ed.current_buffer()) {
        return Ok(());
    }
    ed.evil_write_register(name, text, kind, deleted, big)
}

/// Apply an operator to a span. `origin` is where point was when the command began.
pub(crate) fn apply_operator(
    ed: &mut Editor,
    buffer: BufferId,
    op: Operator,
    span: Span,
    origin: usize,
) -> Outcome {
    // On a terminal's input line the shell's line editor makes the edit (the buffer
    // itself is read-only).
    if matches!(op, Operator::Delete | Operator::Change) {
        let range = match span {
            Span::Chars(start, end) => ed.terminal_input_range(buffer, (start, end), false),
            Span::Lines(first, last) => ed.terminal_input_range(buffer, (first, last), true),
        };
        if let Some((start, end)) = range {
            if start < end {
                let text = ed.buf(buffer)?.substring(start, end)?;
                store(ed, text, false, true)?;
            }
            ed.terminal_delete_input(buffer, start, end)?;
            if op == Operator::Change {
                ed.terminal_insert_at(buffer, Some(start))?;
            }
            return Ok(());
        }
    }
    let deletes = matches!(op, Operator::Delete | Operator::Change);
    let buf = ed.buf(buffer)?;
    match span {
        Span::Chars(start, end) => {
            if start < end {
                let text = buf.substring(start, end)?;
                store(ed, text, false, deletes)?;
            }
            match op {
                Operator::Yank => {
                    ed.evil_note_change_bounds(buffer, start, end.saturating_sub(1).max(start));
                    ed.set_point(buffer, start)?
                }
                Operator::Delete | Operator::Change => {
                    ed.edit(buffer, TxnSource::User, None, |rec| {
                        rec.delete(start, end)?;
                        rec.set_point(start)
                    })?;
                }
                // The add-on operators are applied by `apply_pending`.
                _ => {}
            }
        }
        Span::Lines(first, last) => {
            let (start, end) = (buf.line_start(first), buf.line_end(last));
            let len = buf.len_chars();
            let is_last = last + 1 >= buf.len_lines();
            let column = origin - buf.line_start(buf.line_of(origin));
            let moved_up = first < buf.line_of(origin);
            let mut text = buf.substring(start, end)?;
            text.push('\n');
            store(ed, text, true, deletes)?;
            match op {
                Operator::Yank => {
                    ed.evil_note_change_bounds(buffer, start, end);
                    if moved_up {
                        let buf = ed.buf(buffer)?;
                        let target = (start + column).min(buf.line_end(first));
                        ed.set_point(buffer, target)?;
                    }
                }
                Operator::Delete => {
                    // Take the lines with one line break: the one after them, or, for the
                    // last lines of the buffer, the one before.
                    let (from, to) = if !is_last {
                        (start, end + 1)
                    } else {
                        (start.saturating_sub(1), len)
                    };
                    ed.edit(buffer, TxnSource::User, None, |rec| {
                        rec.delete(from, to)?;
                        let buf = rec.buffer();
                        let line = first.min(buf.len_lines() - 1);
                        rec.set_point(motion::first_non_blank(buf, line))
                    })?;
                }
                Operator::Change => {
                    // Empty the lines but keep one line to type on.
                    ed.edit(buffer, TxnSource::User, None, |rec| {
                        rec.delete(start, end)?;
                        rec.set_point(start)
                    })?;
                }
                _ => {}
            }
        }
    }
    if op == Operator::Change {
        ed.evil_set_state(EvilState::Insert);
    }
    Ok(())
}

/// An operator key: start waiting for a motion, act on the visual selection, or, typed twice
/// (`dd`), act on lines.
fn run_operator(ed: &mut Editor, inv: &Invocation, op: Operator) -> Outcome {
    let count = count_of(inv);
    if let Some(selection) = ed.selection() {
        if let Some(rect) = selection.block {
            if matches!(op, Operator::Delete | Operator::Change | Operator::Yank) {
                return block::operate(ed, inv.buffer, op, rect);
            }
        }
        let buf = ed.buf(inv.buffer)?;
        let span = if selection.linewise {
            Span::Lines(buf.line_of(selection.start), buf.line_of(selection.end))
        } else {
            Span::Chars(selection.start, selection.end)
        };
        ed.evil_set_state(EvilState::Normal);
        return apply_operator(ed, inv.buffer, op, span, selection.start);
    }
    match take_operator(ed) {
        None => {
            ed.evil.op = Some(PendingOp { op, count });
            ed.evil.keep_op = true;
            ed.evil_sync_layers();
            Ok(())
        }
        Some(pending) if pending.op == op => {
            let lines = combine(pending.count, count).unwrap_or(1);
            operate_on_lines(ed, inv.buffer, op, lines)
        }
        // The last key of the pending operator's own keys, typed again: its lines (`gcc`).
        Some(pending) if pending.op.line_key() == Some(op) => {
            let lines = combine(pending.count, count).unwrap_or(1);
            let buf = ed.buf(inv.buffer)?;
            let pos = buf.point();
            let span = lines_from(buf, pos, lines);
            apply_pending(ed, inv.buffer, pending, span, pos)
        }
        // A different operator key: the pending one is dropped.
        Some(_) => Ok(()),
    }
}

/// The Command keys' share of evil ([`crate::command_keys`]): `y` on the visual selection
/// (`delete` false) or `d` (`delete` true), leaving visual state as they do.
pub(crate) fn selection_operate(ed: &mut Editor, inv: &Invocation, delete: bool) -> Outcome {
    if ed.selection().is_none() {
        return Ok(());
    }
    run_operator(
        ed,
        inv,
        if delete {
            Operator::Delete
        } else {
            Operator::Yank
        },
    )
}

/// `p` in visual state (with a selection) or `P` in normal state, for Command-V.
pub(crate) fn paste_or_replace(ed: &mut Editor, inv: &Invocation) -> Outcome {
    if ed.selection().is_some() {
        block::visual_paste(ed, inv)
    } else {
        paste(ed, inv, false)
    }
}

/// `lines` whole lines starting at the line of `pos`, as far as there are lines.
fn lines_from(buf: &crate::Buffer, pos: usize, lines: usize) -> Span {
    let first = buf.line_of(pos);
    let last = first
        .saturating_add(lines.max(1) - 1)
        .min(buf.len_lines() - 1);
    Span::Lines(first, last)
}

/// Apply a pending operator to a span. The operators evil itself has (`d`, `c`, `y`) act at
/// once. Those of the add-ons comment or copy lines, or go on to read the character that says
/// what to surround with or to align on.
pub(crate) fn apply_pending(
    ed: &mut Editor,
    buffer: BufferId,
    pending: PendingOp,
    span: Span,
    origin: usize,
) -> Outcome {
    let (first, last) = {
        let buf = ed.buf(buffer)?;
        match span {
            Span::Lines(first, last) => (first, last),
            Span::Chars(start, end) => (
                buf.line_of(start),
                buf.line_of(end.saturating_sub(1).max(start)),
            ),
        }
    };
    match pending.op {
        Operator::Delete | Operator::Change | Operator::Yank => {
            apply_operator(ed, buffer, pending.op, span, origin)
        }
        Operator::Surround { newlines } => {
            ed.evil.read = Some(CharRead {
                what: CharUse::SurroundAdd {
                    target: Target::Span(span),
                    newlines,
                },
                count: None,
            });
            Ok(())
        }
        Operator::Comment => comment::toggle(ed, buffer, first, last),
        Operator::CommentYank => {
            let buf = ed.buf(buffer)?;
            let (text, linewise) = match span {
                Span::Chars(start, end) => (buf.substring(start, end)?, false),
                Span::Lines(first, last) => {
                    let mut text = buf.substring(buf.line_start(first), buf.line_end(last))?;
                    text.push('\n');
                    (text, true)
                }
            };
            store(ed, text, linewise, false)?;
            // evil-commentary declares this operator `:repeat nil`.
            ed.evil.tainted = true;
            comment::toggle(ed, buffer, first, last)
        }
        Operator::Align { right } => {
            ed.evil.read = Some(CharRead {
                what: CharUse::Align {
                    target: Target::Span(Span::Lines(first, last)),
                    right,
                },
                count: pending.count,
            });
            Ok(())
        }
        Operator::Indent => {
            ed.indent_lines(buffer, first, last)?;
            let buf = ed.buf(buffer)?;
            let first = first.min(buf.len_lines() - 1);
            ed.set_point(buffer, motion::first_non_blank(buf, first))
        }
        Operator::Case(how) => {
            let (start, end) = match span {
                Span::Chars(start, end) => (start, end),
                Span::Lines(first, last) => {
                    let buf = ed.buf(buffer)?;
                    (buf.line_start(first), buf.line_end(last))
                }
            };
            block::case_range(ed, buffer, start, end, how)
        }
        Operator::Shift { right } => {
            let width = ed.evil.ex.shiftwidth;
            block::shift_lines(ed, buffer, first, last, width, right, None)
        }
        Operator::Fill { keep } => {
            let filled = ed.fill_lines(buffer, first, last, false)?;
            let target = match (keep, filled.point) {
                (true, Some(at)) => at,
                (true, None) => origin,
                (false, _) => motion::first_non_blank(ed.buf(buffer)?, filled.last_line),
            };
            ed.set_point(buffer, target)
        }
    }
}

/// The key of an add-on operator (`gc`, `gy`, `gl`, `gL`, and `S` in visual state): start
/// waiting for a motion, act on the visual selection, or, typed twice (`gcgc`), act on lines.
pub(crate) fn run_addon_operator(ed: &mut Editor, inv: &Invocation, op: Operator) -> Outcome {
    let count = count_of(inv);
    if let Some(selection) = ed.selection() {
        // The selection stays in view while the character is read.
        let what = match op {
            Operator::Surround { newlines } => CharUse::SurroundAdd {
                target: Target::Selection,
                newlines,
            },
            Operator::Align { right } => CharUse::Align {
                target: Target::Selection,
                right,
            },
            _ => {
                // As for any evil operator on a selection, point goes to its start first.
                let span = selection_span(ed, inv.buffer)?.unwrap_or(Span::Chars(0, 0));
                ed.evil_set_state(EvilState::Normal);
                ed.set_point(inv.buffer, selection.start)?;
                let pending = PendingOp { op, count };
                return apply_pending(ed, inv.buffer, pending, span, selection.start);
            }
        };
        ed.evil.read = Some(CharRead { what, count });
        return Ok(());
    }
    match take_operator(ed) {
        None => {
            ed.evil.op = Some(PendingOp { op, count });
            ed.evil.keep_op = true;
            ed.evil_sync_layers();
            Ok(())
        }
        Some(pending) if pending.op == op => {
            let lines = match op {
                Operator::Align { .. } => 1,
                _ => combine(pending.count, count).unwrap_or(1),
            };
            let buf = ed.buf(inv.buffer)?;
            let pos = buf.point();
            let span = lines_from(buf, pos, lines);
            apply_pending(ed, inv.buffer, pending, span, pos)
        }
        Some(_) => Ok(()),
    }
}

/// `~`, `u`, `U` in visual state act on the selection; `g~`, `gu`, `gU` in normal state
/// are operators (Vim's), and the last key typed again while one is pending (`guu`, `gUgU`)
/// stands for the current lines.
fn case_operator(ed: &mut Editor, inv: &Invocation, how: block::Case) -> Outcome {
    if ed.selection().is_some() {
        return block::visual_case(ed, inv, how);
    }
    run_addon_operator(ed, inv, Operator::Case(how))
}

/// `>` and `<`: on the selection a count of shift widths; in normal state an operator on
/// lines (`>j`, `>>`, `3<<`), each shifted once.
fn shift_operator(ed: &mut Editor, inv: &Invocation, right: bool) -> Outcome {
    if ed.selection().is_some() {
        return block::visual_shift(ed, inv, right);
    }
    run_addon_operator(ed, inv, Operator::Shift { right })
}

/// The visual selection as a span.
pub(crate) fn selection_span(ed: &Editor, buffer: BufferId) -> Result<Option<Span>, WireError> {
    let Some(selection) = ed.selection() else {
        return Ok(None);
    };
    let buf = ed.buf(buffer)?;
    Ok(Some(if selection.linewise {
        Span::Lines(buf.line_of(selection.start), buf.line_of(selection.end))
    } else {
        Span::Chars(selection.start, selection.end)
    }))
}

/// What a command that waited for a character acts on, and whether that was the visual
/// selection, which is left.
pub(crate) fn resolve_target(
    ed: &mut Editor,
    buffer: BufferId,
    target: Target,
) -> Result<Option<(Span, bool)>, WireError> {
    match target {
        Target::Span(span) => Ok(Some((span, false))),
        Target::Selection => {
            let span = selection_span(ed, buffer)?;
            let start = ed.selection().map(|selection| selection.start);
            ed.evil_set_state(EvilState::Normal);
            // As for any evil operator on a selection, point goes to its start first.
            if let Some(start) = start {
                ed.set_point(buffer, start)?;
            }
            Ok(span.map(|span| (span, true)))
        }
    }
}

/// Start reading text key by key in the echo area.
pub(crate) fn read_line(ed: &mut Editor, what: LineUse) {
    let line = LineRead {
        what,
        text: String::new(),
    };
    echo_line(ed, &line);
    ed.evil.line = Some(line);
    ed.evil.read = Some(CharRead {
        what: CharUse::Line,
        count: None,
    });
}

fn echo_line(ed: &mut Editor, line: &LineRead) {
    let prompt = match line.what {
        LineUse::Tag(_) => "<".to_owned(),
        LineUse::Function(_) => "function: ".to_owned(),
        what @ (LineUse::TexCommand(_) | LineUse::TexEnv(_)) => {
            crate::evil::tex_commands::line_prompt(what)
                .unwrap_or_default()
                .to_owned()
        }
        // evil-lion's prompt names what an empty answer means.
        LineUse::Pattern { .. } => format!(
            "Pattern [{}]: ",
            ed.evil.last_pattern.as_deref().unwrap_or("/")
        ),
    };
    ed.set_message(format!("{prompt}{}", line.text));
}

/// A key for the text being read: a character joins it, `DEL` takes one back, `RET` ends
/// it, and so does `>` in a tag.
fn line_key(ed: &mut Editor, inv: &Invocation) -> Outcome {
    use edom_protocol::{Key, NamedKey};

    let Some(mut line) = ed.evil.line.take() else {
        return Ok(());
    };
    let Some(chord) = inv.last_key else {
        return Ok(());
    };
    let closed = match (chord.key, chord.text()) {
        (Key::Named(NamedKey::Return), _) => false,
        (_, Some('>')) if matches!(line.what, LineUse::Tag(_)) => true,
        (key, c) => {
            // Taking back more than was typed gives the read up.
            let goes_on = match c {
                Some(c) => {
                    line.text.push(c);
                    true
                }
                None => key == Key::Named(NamedKey::Backspace) && line.text.pop().is_some(),
            };
            if goes_on {
                echo_line(ed, &line);
                ed.evil.line = Some(line);
                ed.evil.read = Some(CharRead {
                    what: CharUse::Line,
                    count: None,
                });
            } else {
                ed.set_message("Quit");
            }
            return Ok(());
        }
    };
    match line.what {
        LineUse::Tag(with) => surround::with_tag(ed, inv.buffer, with, &line.text, closed),
        LineUse::Function(with) => surround::with_function(ed, inv.buffer, with, &line.text),
        what @ (LineUse::TexCommand(_) | LineUse::TexEnv(_)) => {
            crate::evil::tex_commands::line_done(ed, inv.buffer, what, &line.text)
        }
        LineUse::Pattern {
            first,
            last,
            right,
            nth,
        } => {
            let pattern = if line.text.is_empty() {
                ed.evil.last_pattern.clone().unwrap_or_else(|| "/".into())
            } else {
                line.text
            };
            // As in evil-lion, the answer is remembered even if it does not compile.
            ed.evil.last_pattern = Some(pattern.clone());
            match align::emacs_regexp(&pattern) {
                Ok(pattern) => align::align(ed, inv.buffer, first, last, &pattern, right, nth),
                Err(why) => {
                    ed.set_message(why);
                    Ok(())
                }
            }
        }
    }
}

/// The character an add-on command was waiting for. `None` when the pending read is one of
/// evil's own (`f`, `t`, `r`).
fn addon_char_argument(ed: &mut Editor, inv: &Invocation) -> Option<Outcome> {
    let read = ed.evil.read?;
    let c = inv.last_key.and_then(|k| k.text());
    let outcome = match (read.what, c) {
        (
            CharUse::Find { .. }
            | CharUse::Replace
            | CharUse::ReplaceSelection
            | CharUse::SetMark
            | CharUse::GotoMark { .. }
            | CharUse::RecordMacro
            | CharUse::ExecuteMacro
            | CharUse::UseRegister,
            _,
        ) => return None,
        (CharUse::InsertRegister, _) => {
            ed.evil.read = None;
            match inv.last_key {
                Some(chord) => insert_register(ed, inv.buffer, chord),
                None => Ok(()),
            }
        }
        (CharUse::Line, _) => {
            ed.evil.read = None;
            line_key(ed, inv)
        }
        (CharUse::TexMark | CharUse::TexToggle | CharUse::TexSurround { .. }, Some(c)) => {
            ed.evil.read = None;
            crate::evil::tex_commands::char_argument(ed, inv.buffer, read.what, c)
        }
        (CharUse::Align { target, right }, c) => {
            ed.evil.read = None;
            align::char_argument(ed, inv.buffer, target, right, read.count, c)
        }
        (what, Some(c)) => {
            ed.evil.read = None;
            surround::char_argument(ed, inv.buffer, what, c)
        }
        (_, None) => {
            ed.evil.read = None;
            Ok(())
        }
    };
    Some(outcome)
}

/// A line of a buffer being rewritten in memory, with point's column if point is on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Line {
    pub(crate) chars: Vec<char>,
    pub(crate) mark: Option<usize>,
}

impl Line {
    /// Insert `text` at column `at`. Point stays on the character it was on.
    pub(crate) fn insert(&mut self, at: usize, text: &str) {
        let before = self.chars.len();
        self.chars.splice(at..at, text.chars());
        let added = self.chars.len() - before;
        if let Some(mark) = self.mark.as_mut().filter(|mark| at < **mark) {
            *mark += added;
        }
    }

    /// Remove the columns `[start, end)`. Point inside them moves to `start`.
    pub(crate) fn remove(&mut self, start: usize, end: usize) {
        self.chars.drain(start..end);
        if let Some(mark) = self.mark.as_mut() {
            if *mark >= end {
                *mark -= end - start;
            } else if *mark > start {
                *mark = start;
            }
        }
    }

    /// The number of blanks the line starts with.
    pub(crate) fn indent(&self) -> usize {
        self.chars.iter().take_while(|c| c.is_whitespace()).count()
    }

    /// The length of the line without the blanks it ends with.
    pub(crate) fn trimmed_len(&self) -> usize {
        self.chars.len()
            - self
                .chars
                .iter()
                .rev()
                .take_while(|c| c.is_whitespace())
                .count()
    }

    pub(crate) fn is_blank(&self) -> bool {
        self.chars.iter().all(|c| c.is_whitespace())
    }
}

/// Rewrite the lines `first..=last` with `rewrite`, as one transaction that changes only the
/// part of each line that differs. Point stays on the character it was on. Nothing is
/// recorded when no line changes.
pub(crate) fn rewrite_lines(
    ed: &mut Editor,
    buffer: BufferId,
    first: usize,
    last: usize,
    rewrite: impl FnOnce(&mut [Line]),
) -> Outcome {
    let buf = ed.buf(buffer)?;
    let last = last.min(buf.len_lines() - 1);
    if first > last {
        return Ok(());
    }
    let point = buf.point();
    let point_line = buf.line_of(point);
    let old: Vec<Line> = (first..=last)
        .map(|line| {
            let (start, end) = (buf.line_start(line), buf.line_end(line));
            Line {
                chars: buf.rope().slice(start..end).chars().collect(),
                mark: (line == point_line).then(|| point - start),
            }
        })
        .collect();
    let mut new = old.clone();
    rewrite(&mut new);
    if new
        .iter()
        .zip(&old)
        .all(|(new, old)| new.chars == old.chars)
    {
        return Ok(());
    }
    ed.edit(buffer, TxnSource::User, None, |rec| {
        let mut shift_after = 0isize;
        // From the last line up, so that the positions of the lines above stay as they are.
        for (i, (new, old)) in new.iter().zip(&old).enumerate().rev() {
            if new.chars == old.chars {
                continue;
            }
            let prefix = new
                .chars
                .iter()
                .zip(&old.chars)
                .take_while(|(a, b)| a == b)
                .count();
            let room = new.chars.len().min(old.chars.len()) - prefix;
            let suffix = new
                .chars
                .iter()
                .rev()
                .zip(old.chars.iter().rev())
                .take(room)
                .take_while(|(a, b)| a == b)
                .count();
            let start = rec.buffer().line_start(first + i);
            rec.delete(start + prefix, start + old.chars.len() - suffix)?;
            let middle: String = new.chars[prefix..new.chars.len() - suffix].iter().collect();
            rec.insert(start + prefix, &middle)?;
            shift_after += new.chars.len() as isize - old.chars.len() as isize;
        }
        let target = match new.get(point_line.wrapping_sub(first)).and_then(|l| l.mark) {
            Some(mark) if point_line >= first => rec.buffer().line_start(point_line) + mark,
            _ if point_line > last => point.saturating_add_signed(shift_after),
            _ => point,
        };
        rec.set_point(target.min(rec.buffer().len_chars()))
    })?;
    Ok(())
}

/// Apply `op` to `lines` lines starting at the current one, as far as there are lines.
fn operate_on_lines(ed: &mut Editor, buffer: BufferId, op: Operator, lines: usize) -> Outcome {
    let buf = ed.buf(buffer)?;
    let pos = buf.point();
    let first = buf.line_of(pos);
    let last = first
        .saturating_add(lines.max(1) - 1)
        .min(buf.len_lines() - 1);
    apply_operator(ed, buffer, op, Span::Lines(first, last), pos)
}

/// Apply `op` from point to the end of the line `count - 1` lines down (`D`, `C`), or to
/// `count` characters on either side of point (`x`, `X`, `s`).
fn operate_on_chars(
    ed: &mut Editor,
    inv: &Invocation,
    op: Operator,
    range: impl Fn(&crate::Buffer, usize, usize) -> (usize, usize),
) -> Outcome {
    let buf = ed.buf(inv.buffer)?;
    let pos = buf.point();
    let (start, end) = range(buf, pos, count_of(inv).unwrap_or(1));
    apply_operator(ed, inv.buffer, op, Span::Chars(start, end), pos)
}

/// A text object: the range for a pending operator, or the new visual selection.
pub(crate) fn run_text_object(ed: &mut Editor, inv: &Invocation, object: TextObject) -> Outcome {
    let pending = take_operator(ed);
    let count = combine(pending.and_then(PendingOp::motion_count), count_of(inv)).unwrap_or(1);
    let buf = ed.buf(inv.buffer)?;
    let pos = buf.point();
    if object.is_linewise() {
        let Some((first, last)) = object.lines(buf, pos, count) else {
            return Ok(());
        };
        let (anchor, head) = (buf.line_start(first), buf.line_start(last));
        return match pending {
            Some(pending) => apply_pending(ed, inv.buffer, pending, Span::Lines(first, last), pos),
            None if ed.evil.state.is_visual() => {
                ed.evil_set_state(EvilState::Visual { linewise: true });
                ed.evil.anchor = anchor;
                ed.set_point(inv.buffer, head)
            }
            None => Ok(()),
        };
    }
    let Some((start, end)) = object.range(buf, pos, count) else {
        return Ok(());
    };
    match pending {
        Some(pending) => apply_pending(ed, inv.buffer, pending, Span::Chars(start, end), pos),
        None if ed.evil.state.is_visual() && start < end => {
            ed.evil.anchor = start;
            ed.set_point(inv.buffer, end - 1)
        }
        None => Ok(()),
    }
}

/// Enter insert state after moving point with `place`.
fn insert_at(
    ed: &mut Editor,
    inv: &Invocation,
    place: impl Fn(&crate::Buffer, usize) -> usize,
) -> Outcome {
    let buf = ed.buf(inv.buffer)?;
    let target = place(buf, buf.point());
    ed.evil_set_state(EvilState::Insert);
    ed.set_point(inv.buffer, target)?;
    // `3ix`: the text typed is put twice more on leaving insert state (R130).
    ed.evil_insert_count(count_of(inv), InsertKind::Insert);
    Ok(())
}

/// `o` and `O`: open a line below or above and enter insert state on it.
fn open_line(ed: &mut Editor, inv: &Invocation, below: bool) -> Outcome {
    ed.edit(inv.buffer, TxnSource::User, None, |rec| {
        let buf = rec.buffer();
        let line = buf.line_of(buf.point());
        if below {
            let end = buf.line_end(line);
            rec.insert(end, "\n")?;
            rec.set_point(end + 1)
        } else {
            let start = buf.line_start(line);
            rec.insert(start, "\n")?;
            rec.set_point(start)
        }
    })?;
    ed.indent_new_line(inv.buffer);
    ed.evil_set_state(EvilState::Insert);
    ed.evil_insert_count(count_of(inv), InsertKind::Open);
    Ok(())
}

/// `p` and `P`: insert the unnamed register after or before point. Text stored linewise goes
/// on lines of its own below or above the current line.
fn paste(ed: &mut Editor, inv: &Invocation, after: bool) -> Outcome {
    // `"=p`: the expression is read first, and the put runs when its value comes (R144).
    if ed.evil.registers.pending == Some('=') && !ed.expression_ready() {
        ed.evil_take_register();
        return ed.expression_read(super::expression::ExprUse::Put {
            buffer: inv.buffer,
            after,
            count: count_of(inv),
        });
    }
    paste_in(ed, inv.buffer, count_of(inv), after)
}

/// [`paste`] in `buffer` with `count`: also the put of `"=p` once the value came.
pub(crate) fn paste_in(
    ed: &mut Editor,
    buffer: BufferId,
    count: Option<usize>,
    after: bool,
) -> Outcome {
    if ed.expression_ready() {
        ed.evil.registers.pending = Some('=');
    }
    let Some(RegisterText { text, kind }) = register_to_put(ed)? else {
        return Ok(());
    };
    let linewise = kind == RegisterKind::Lines;
    let block = match kind {
        RegisterKind::Block(width) => Some(width),
        _ => None,
    };
    let times = count
        .unwrap_or(1)
        .min(MAX_PASTE_REPEAT)
        .min(MAX_PASTE_BYTES / text.len())
        .max(1);
    if let Some(width) = block {
        return block::paste_block(ed, buffer, &text, width, after, times);
    }
    let body = text.repeat(times);
    ed.edit(buffer, TxnSource::User, None, |rec| {
        let buf = rec.buffer();
        let pos = buf.point();
        let line = buf.line_of(pos);
        if !linewise {
            let at = if after && pos < buf.line_end(line) {
                pos + 1
            } else {
                pos
            };
            rec.insert(at, &body)?;
            // On the last pasted character, or at the start of a paste that spans lines.
            let end = at + body.chars().count();
            return rec.set_point(if body.contains('\n') { at } else { end - 1 });
        }
        let target = if !after {
            rec.insert(buf.line_start(line), &body)?;
            line
        } else if line + 1 < buf.len_lines() {
            rec.insert(buf.line_start(line + 1), &body)?;
            line + 1
        } else {
            // Below the last line, which has no line break of its own to paste after.
            let at = buf.len_chars();
            rec.insert(at, "\n")?;
            rec.insert(at + 1, body.strip_suffix('\n').unwrap_or(&body))?;
            line + 1
        };
        rec.set_point(motion::first_non_blank(rec.buffer(), target))
    })?;
    Ok(())
}

/// What `p`, `P` and visual `p` put: the register named for the command (`"ap`), else the
/// unnamed one. `None`, saying so, when it holds nothing.
pub(crate) fn register_to_put(ed: &mut Editor) -> Result<Option<RegisterText>, WireError> {
    let name = ed.evil_take_register().unwrap_or('"');
    let got = ed
        .evil_read_register(name, ReadFor::Put)?
        .filter(|r| !r.text.is_empty());
    if got.is_none() {
        ed.set_message(if name == '"' {
            "Nothing to paste".to_owned()
        } else {
            format!("Nothing in register {name}")
        });
    }
    Ok(got)
}

/// `"`: read the name of the register the next command (`y`, `d`, `c`, `x`, `p`, ...)
/// uses. A count typed before it stays for that command.
fn use_register(ed: &mut Editor, inv: &Invocation) -> Outcome {
    let _ = inv;
    ed.evil.read = Some(CharRead {
        what: CharUse::UseRegister,
        count: None,
    });
    ed.evil.keep_op = true;
    ed.keep.prefix = true;
    Ok(())
}

/// The register's name after `"`.
fn register_named(ed: &mut Editor, c: char) -> Outcome {
    if c == '=' {
        // Read when the put runs (R144).
        ed.expression_name_register()?;
    }
    if !registers::is_register(c) {
        return Err(registers::register_error(format!(
            "Invalid register name: {c}"
        )));
    }
    ed.evil.registers.pending = Some(c);
    ed.evil.registers.keep = true;
    ed.keep.prefix = true;
    Ok(())
}

/// `C-r` then a register's name in insert state or a prompt: insert its text at point, as
/// Vim's `i_CTRL-R` (and `c_CTRL-R`); `C-w` inserts the word at point of the buffer below.
fn insert_register(ed: &mut Editor, buffer: BufferId, chord: KeyChord) -> Outcome {
    let in_prompt = ed.minibuffer_buffer() == Some(buffer);
    let secret_puts_at_start = ed.kills_secret_puts();
    let text = if chord == KeyChord::ctrl('w') {
        let below = ed.main_buffer();
        word_at_point(ed.buf(below)?)
    } else {
        let Some(c) = chord.text() else {
            return Ok(());
        };
        if c == '=' {
            // Read in a prompt of its own, or in the prompt's own line (R144).
            return if in_prompt {
                ed.expression_start_prompt_line()
            } else {
                ed.expression_read(super::expression::ExprUse::Insert { buffer })
            };
        }
        if !registers::is_register(c) {
            return Err(registers::register_error(format!(
                "Invalid register name: {c}"
            )));
        }
        let read = ed.evil_read_register(c, ReadFor::Put)?;
        if ed.kills_secret_puts() != secret_puts_at_start && !in_prompt {
            // A password manager's item: the `.` register keeps none of this visit
            // (spec/input/evil.md#R139).
            ed.evil_forget_inserted();
        }
        match read {
            Some(entry) => entry.text,
            None => {
                ed.set_message(format!("Nothing in register {c}"));
                return Ok(());
            }
        }
    };
    // A prompt reads one line: a register of lines goes in without its last line break.
    let text = if in_prompt {
        text.strip_suffix('\n').unwrap_or(&text).to_owned()
    } else {
        text
    };
    if text.is_empty() {
        return Ok(());
    }
    ed.edit(buffer, TxnSource::User, None, |rec| {
        let at = rec.buffer().point();
        rec.insert(at, &text)?;
        rec.set_point(at + text.chars().count())
    })?;
    if !in_prompt && ed.kills_secret_puts() == secret_puts_at_start {
        ed.evil_note_inserted_text(&text);
    }
    Ok(())
}

/// The word (letters, digits, `_`) at or after point on its line, for `C-r C-w`.
fn word_at_point(buf: &crate::Buffer) -> String {
    let pos = buf.point();
    let line = buf.line_of(pos);
    let (start, end) = (buf.line_start(line), buf.line_end(line));
    let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    let mut at = pos;
    while at < end && !word(buf.char_at(at)) {
        at += 1;
    }
    let mut from = at;
    while from > start && word(buf.char_at(from - 1)) {
        from -= 1;
    }
    let mut to = at;
    while to < end && word(buf.char_at(to)) {
        to += 1;
    }
    buf.substring(from, to).unwrap_or_default()
}

/// `r`: overwrite `count` characters with `c`, if the line has that many after point.
fn replace_chars(ed: &mut Editor, buffer: BufferId, c: char, count: usize) -> Outcome {
    let buf = ed.buf(buffer)?;
    let pos = buf.point();
    let line_end = buf.line_end(buf.line_of(pos));
    let Some(end) = pos.checked_add(count).filter(|end| *end <= line_end) else {
        return Ok(());
    };
    let text = c.to_string().repeat(count);
    if let Some((start, stop)) = ed.terminal_input_range(buffer, (pos, end), false) {
        // A terminal's input line: through the shell, as `d` and then a paste.
        if stop - start == count {
            ed.terminal_delete_input(buffer, start, stop)?;
            ed.terminal_paste(buffer, &text)?;
            if let Some(leaf) = ed.tree.buffer_mut(buffer) {
                leaf.set_point(end - 1);
            }
        }
        return Ok(());
    }
    ed.edit(buffer, TxnSource::User, None, |rec| {
        rec.delete(pos, end)?;
        rec.insert(pos, &text)?;
        rec.set_point(end - 1)
    })?;
    Ok(())
}

/// `J`: join `count` lines (at least two) with single spaces.
fn join_lines(ed: &mut Editor, inv: &Invocation) -> Outcome {
    let mut joins = count_of(inv).unwrap_or(2).max(2) - 1;
    // In visual state: the selected lines, at least two.
    if let Some(selection) = ed.selection().filter(|_| ed.evil.state.is_visual()) {
        let buf = ed.buf(inv.buffer)?;
        let first = buf.line_of(selection.start);
        let last = buf.line_of(selection.end.max(selection.start + 1) - 1);
        let last = if selection.linewise {
            buf.line_of(selection.end)
        } else {
            last
        };
        joins = last.saturating_sub(first).max(1);
        let start = buf.line_start(first);
        ed.evil_set_state(EvilState::Normal);
        ed.set_point(inv.buffer, start)?;
    }
    ed.edit(inv.buffer, TxnSource::User, None, |rec| {
        for _ in 0..joins {
            let buf = rec.buffer();
            let line = buf.line_of(buf.point());
            if line + 1 >= buf.len_lines() {
                break;
            }
            let (start, end) = (buf.line_start(line), buf.line_end(line));
            let next = motion::first_non_blank(buf, line + 1);
            let next_empty = next == buf.line_end(line + 1);
            let after_blank =
                start == end || matches!(buf.char_at(end - 1), Some(' ' | '\t') | None);
            let glue = if next_empty || after_blank || buf.char_at(next) == Some(')') {
                ""
            } else {
                " "
            };
            rec.delete(end, next)?;
            rec.insert(end, glue)?;
            rec.set_point(end)?;
        }
        Ok(())
    })?;
    Ok(())
}

/// `~`: switch the case of `count` characters and move past them.
fn invert_case(ed: &mut Editor, inv: &Invocation) -> Outcome {
    let buf = ed.buf(inv.buffer)?;
    let pos = buf.point();
    let end = motion::right(buf, pos, count_of(inv).unwrap_or(1));
    let mut inverted = String::new();
    for c in buf.substring(pos, end)?.chars() {
        if c.is_lowercase() {
            inverted.extend(c.to_uppercase());
        } else {
            inverted.extend(c.to_lowercase());
        }
    }
    ed.edit(inv.buffer, TxnSource::User, None, |rec| {
        rec.delete(pos, end)?;
        rec.insert(pos, &inverted)?;
        rec.set_point(pos + inverted.chars().count())
    })?;
    Ok(())
}

/// Move point by lines and ask the host to scroll its view by the same amount.
fn scroll(ed: &mut Editor, inv: &Invocation, lines: usize, down: bool) -> Outcome {
    // A rendered page's lines are not the buffer's: only the view moves, and the host
    // brings point back into it.
    if ed.is_rendered(inv.buffer) {
        let signed = i64::try_from(lines).unwrap_or(i64::MAX);
        ed.request_scroll(if down { signed } else { -signed });
        return Ok(());
    }
    let width = ed.wrap_width(inv.buffer);
    let buf = ed.buf(inv.buffer)?;
    let pos = buf.point();
    let target = match width {
        // In visual-line-mode, rows: the view moves by as many rows as point does.
        Some(w) => {
            let rows = i64::try_from(lines).unwrap_or(i64::MAX);
            let moved = crate::wrap::screen_vertical(
                buf,
                w,
                pos,
                if down { rows } else { -rows },
                ed.goal_column,
            );
            if let Some((_, goal)) = moved {
                ed.goal_column = Some(goal);
                ed.keep.goal_column = true;
            }
            let signed = i64::try_from(lines).unwrap_or(i64::MAX);
            ed.request_scroll(if down { signed } else { -signed });
            return match moved {
                Some((target, _)) => ed.set_point(inv.buffer, target),
                None => Ok(()),
            };
        }
        None => {
            let goal = ed
                .goal_column
                .unwrap_or(pos - buf.line_start(buf.line_of(pos)));
            let target = if down {
                motion::down(buf, pos, lines, Some(goal))
            } else {
                motion::up(buf, pos, lines, Some(goal))
            };
            ed.goal_column = Some(goal);
            target
        }
    };
    ed.keep.goal_column = true;
    let signed = i64::try_from(lines).unwrap_or(i64::MAX);
    ed.request_scroll(if down { signed } else { -signed });
    match target {
        Some(target) => ed.set_point(inv.buffer, target),
        None => Ok(()),
    }
}

fn half_page(ed: &Editor, inv: &Invocation) -> usize {
    count_of(inv).unwrap_or((ed.selected_window_lines() / 2).max(1))
}

/// `v` and `V`: enter visual state, switch between its two kinds, or leave it.
fn toggle_visual(ed: &mut Editor, linewise: bool) {
    let next = match ed.evil.state {
        EvilState::Visual { linewise: now } if now == linewise => EvilState::Normal,
        _ => EvilState::Visual { linewise },
    };
    ed.evil_set_state(next);
}

/// `C-v`: enter visual block state, or leave it.
fn toggle_visual_block(ed: &mut Editor) {
    let next = match ed.evil.state {
        EvilState::VisualBlock => EvilState::Normal,
        _ => EvilState::VisualBlock,
    };
    ed.evil_set_state(next);
}

/// Define a motion command and bind it in the motion layer.
fn motion_command(
    ed: &mut Editor,
    name: &str,
    keys: &[&str],
    motion: Motion,
    doc: &str,
    source: SourceLoc,
) {
    let bindings: Vec<(&str, &str)> = keys.iter().map(|key| (MOTION, *key)).collect();
    ed.define_command(
        Command::new(name, Effect::Local, doc, source)
            .keys(&bindings)
            .run(move |ed, inv| run_motion(ed, inv.buffer, motion, count_of(inv))),
    );
    // A motion moves point in the buffer: any principal may (SEC-0091).
    ed.mark_edits_only(name);
}

/// Define a text object command and bind it where text objects apply.
fn object_command(ed: &mut Editor, name: &str, keys: &[&str], object: TextObject, doc: &str) {
    let bindings: Vec<(&str, &str)> = keys
        .iter()
        .flat_map(|key| [(OPERATOR, *key), (VISUAL, *key)])
        .collect();
    ed.define_command(
        Command::new(name, Effect::Local, doc, here!())
            .keys(&bindings)
            .run(move |ed, inv| run_text_object(ed, inv, object)),
    );
    ed.mark_edits_only(name);
}

/// Define a command that starts reading the character for `what`.
fn char_reader(
    ed: &mut Editor,
    name: &str,
    layer: &str,
    key: &str,
    what: CharUse,
    doc: &str,
    source: SourceLoc,
) {
    ed.define_command(
        Command::new(name, Effect::Local, doc, source)
            .keys(&[(layer, key)])
            .run(move |ed, inv| {
                ed.evil.read = Some(CharRead {
                    what,
                    count: count_of(inv),
                });
                ed.evil.keep_op = true;
                Ok(())
            }),
    );
    // A mark of another file opens it: not a motion in the buffer.
    if !matches!(what, CharUse::GotoMark { .. }) {
        ed.mark_edits_only(name);
    }
}

/// Define the evil layers, commands and bindings. The layers start disabled.
/// Define evil's layers, empty and enabled nowhere: every editor has them from the start,
/// so that packages bind keys in them when they are enabled, whether or not evil is on yet
/// (decision 0056).
pub(crate) fn declare_layers(ed: &mut Editor) {
    ed.define_layer(EVIL_MOTION_LAYER, EVIL_MOTION_PRECEDENCE);
    for layer in [
        EVIL_NORMAL_LAYER,
        EVIL_VISUAL_LAYER,
        EVIL_OPERATOR_LAYER,
        EVIL_INSERT_LAYER,
    ] {
        ed.define_layer(layer, EVIL_STATE_PRECEDENCE);
    }
    ed.define_layer(EVIL_LEADER_LAYER, EVIL_LEADER_PRECEDENCE);
    ed.define_layer(super::leader::EVIL_LEADER_KEY_LAYER, EVIL_LEADER_PRECEDENCE);
    // Emacs's and evil's names of these keymaps (decision 0125).
    for (alias, layer) in [
        ("global-map", crate::editor::GLOBAL_LAYER),
        ("evil-motion-state-map", EVIL_MOTION_LAYER),
        ("evil-normal-state-map", EVIL_NORMAL_LAYER),
        ("evil-visual-state-map", EVIL_VISUAL_LAYER),
        ("evil-operator-state-map", EVIL_OPERATOR_LAYER),
        ("evil-insert-state-map", EVIL_INSERT_LAYER),
    ] {
        ed.alias_layer(alias, layer);
    }
}

pub(crate) fn install(ed: &mut Editor) {
    use Effect::Local;

    declare_layers(ed);

    install_states(ed);
    install_motions(ed);
    install_text_objects(ed);
    install_edits(ed);

    // In insert state `.` puts again the text a yank put, not what the kill ring holds by
    // then: Vim records the text inserted.
    for command in ["yank", "yank-pop"] {
        ed.evil_declare_repeat(command, crate::evil::RepeatType::Change);
    }

    // The leader map: a small doom-like one; an init file binds the rest.
    for (key, command) in [
        ("SPC u", "universal-argument"),
        ("SPC h k", "describe-key"),
        ("SPC h e", "view-echo-area-messages"),
    ] {
        ed.bind_key_str(LEADER, key, command)
            .expect("leader binding is valid");
    }
    crate::minibuffer::bind_leader(ed);
    crate::files::bind_leader(ed);
    crate::workspace::bind_leader(ed);
    crate::window::bind_evil(ed);
    crate::search::bind_evil(ed);
    crate::which_key::label_leader(ed);
    ed.define_command(
        Command::new(
            "scratch-buffer",
            Local,
            "Switch to the current workspace's *scratch* buffer, creating it if there is none.",
            here!(),
        )
        .keys(&[(LEADER, "SPC x")])
        .run(|ed, _| {
            let id = match ed.find_buffer_here("*scratch*") {
                Some(id) => id,
                None => ed.create_buffer("*scratch*"),
            };
            ed.switch_to_buffer(id)
        }),
    );
    // next-buffer and previous-buffer are defined with the workspaces (s-j, s-k).
    for (key, command) in [("SPC b ]", "next-buffer"), ("SPC b [", "previous-buffer")] {
        ed.bind_key_str(LEADER, key, command)
            .expect("leader binding is valid");
    }
    ed.define_command(
        Command::new(
            "evil-switch-to-windows-last-buffer",
            Local,
            "Switch to the buffer the selected window showed before this one, or else to the \
             buffer that was current before this one in the current workspace.",
            here!(),
        )
        .keys(&[(LEADER, "SPC b l")])
        .run(|ed, _| {
            let Some(last) = ed.window_previous_buffer().or_else(|| ed.last_buffer()) else {
                ed.set_message("No other buffer");
                return Ok(());
            };
            ed.switch_to_buffer(last)?;
            let name = ed.buffer_name(last).unwrap_or("").to_owned();
            ed.set_message(name);
            Ok(())
        }),
    );

    // Counts: 1 to 9 start a prefix argument. Its layer then takes the digits, 0 included.
    for digit in '1'..='9' {
        ed.bind_key_str(MOTION, &digit.to_string(), "digit-argument")
            .expect("digit binding is valid");
    }

    // The add-ons of the owner's evil.el: indent-plus, surround, commentary, lion.
    install_more_text_objects(ed);
    crate::evil::tex_commands::install(ed);
    surround::install(ed);
    comment::install(ed);
    align::install(ed);

    // Visual block, the visual commands, marks and the jump list, the ex command line.
    install_visual(ed);
    install_marks(ed);
    crate::evil::ex::install(ed);
    // Last: the leader keys that no module above binds (docs/notes/owner-keys.md).
    crate::misc_commands::bind_evil(ed);
}

fn install_visual(ed: &mut Editor) {
    use crate::evil::block::Case;
    use Effect::{Local, Reversible};

    ed.define_command(
        Command::new(
            "evil-visual-block",
            Local,
            "Select a rectangle: enter visual block state, or leave it. After $ the block runs to \
             the end of every line.",
            here!(),
        )
        .keys(&[(NORMAL, "C-v"), (VISUAL, "C-v")])
        .run(|ed, _| {
            toggle_visual_block(ed);
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "evil-insert",
            Local,
            "Enter insert state at point. In visual state: at the start of the selection; on \
             each selected line at its first non-blank (linewise); at the block's left edge on \
             every line that reaches it (block), the text typed going to each when insert state \
             is left.",
            here!(),
        )
        .keys(&[(NORMAL, "i"), (VISUAL, "I")])
        .run(|ed, inv| {
            if ed.evil.state.is_visual() {
                return block::visual_insert(ed, inv, false);
            }
            insert_at(ed, inv, |_, pos| pos)
        }),
    );
    ed.define_command(
        Command::new(
            "evil-append",
            Local,
            "Enter insert state after the character at point. In visual state: after the \
             selection; at the end of each selected line (linewise); after the block on every \
             line, short lines filled with spaces, or at every line's end after $ (block).",
            here!(),
        )
        .keys(&[(NORMAL, "a"), (VISUAL, "A")])
        .run(|ed, inv| {
            if ed.evil.state.is_visual() {
                return block::visual_insert(ed, inv, true);
            }
            insert_at(ed, inv, |buf, pos| motion::right(buf, pos, 1))
        }),
    );
    // Pages keep C-v as it was before visual block: scrolling a screenful.
    for layer in [
        crate::focus::PAGE_NORMAL_LAYER,
        crate::web::WEB_NORMAL_LAYER,
    ] {
        ed.bind_key_str(layer, "C-v", "scroll-up-command")
            .expect("the page layers are defined");
    }
    ed.define_command(
        Command::new(
            "evil-visual-exchange-corners",
            Local,
            "In a block, move point to the other corner on the same line; otherwise to the \
             other end of the selection, as o.",
            here!(),
        )
        .keys(&[(VISUAL, "O")])
        .run(block::other_corner),
    );
    ed.define_command(
        Command::new(
            "evil-invert-case",
            Reversible,
            "Switch the case of the selection, or of the text the next motion or text object \
             covers (g~). Typed twice (g~~) it switches the case of lines.",
            here!(),
        )
        .keys(&[
            (VISUAL, "~"),
            (NORMAL, "g ~"),
            (OPERATOR, "g ~"),
            (OPERATOR, "~"),
        ])
        .run(|ed, inv| case_operator(ed, inv, Case::Invert)),
    );
    ed.define_command(
        Command::new(
            "evil-downcase",
            Reversible,
            "Make the selection lower case, or the text the next motion or text object covers \
             (gu). Typed twice (guu) it lowers lines.",
            here!(),
        )
        .keys(&[
            (VISUAL, "u"),
            (NORMAL, "g u"),
            (OPERATOR, "g u"),
            (OPERATOR, "u"),
        ])
        .run(|ed, inv| case_operator(ed, inv, Case::Lower)),
    );
    ed.define_command(
        Command::new(
            "evil-upcase",
            Reversible,
            "Make the selection upper case, or the text the next motion or text object covers \
             (gU). Typed twice (gUU) it raises lines.",
            here!(),
        )
        .keys(&[
            (VISUAL, "U"),
            (NORMAL, "g U"),
            (OPERATOR, "g U"),
            (OPERATOR, "U"),
        ])
        .run(|ed, inv| case_operator(ed, inv, Case::Upper)),
    );
    char_reader(
        ed,
        "evil-visual-replace",
        VISUAL,
        "r",
        CharUse::ReplaceSelection,
        "Read a character and replace every selected character with it (line breaks stay). \
         The edit is made by evil-char-argument (effect: reversible).",
        here!(),
    );
    ed.define_command(
        Command::new(
            "evil-shift-right",
            Reversible,
            "Shift the selected lines right by the shift width (:set sw), with a count that many \
             times; in a block, at the block's left edge. In normal state, shift the lines the \
             next motion or text object touches once; typed twice (>>) the current line, with \
             a count that many lines.",
            here!(),
        )
        .keys(&[(VISUAL, ">"), (NORMAL, ">"), (OPERATOR, ">")])
        .run(|ed, inv| shift_operator(ed, inv, true)),
    );
    ed.define_command(
        Command::new(
            "evil-shift-left",
            Reversible,
            "Shift the selected lines left by the shift width, as far as they have blanks; with \
             a count that many times; in a block, from the block's left edge. In normal state, \
             shift the lines the next motion or text object touches once; typed twice (<<) \
             the current line, with a count that many lines.",
            here!(),
        )
        .keys(&[(VISUAL, "<"), (NORMAL, "<"), (OPERATOR, "<")])
        .run(|ed, inv| shift_operator(ed, inv, false)),
    );
    ed.define_command(
        Command::new(
            "evil-visual-paste",
            Reversible,
            "Replace the selection with the register. The register then holds what was \
             selected. A block in the register is put as a block.",
            here!(),
        )
        .keys(&[(VISUAL, "p"), (VISUAL, "P")])
        .run(block::visual_paste),
    );
}

fn install_marks(ed: &mut Editor) {
    use Effect::Local;

    char_reader(
        ed,
        "evil-set-marker",
        NORMAL,
        "m",
        CharUse::SetMark,
        "Read a mark's name and set the mark at point: a to z for the buffer, A to Z global \
         (the buffer too; kept in the session). The mark follows edits.",
        here!(),
    );
    char_reader(
        ed,
        "evil-goto-mark-line",
        MOTION,
        "'",
        CharUse::GotoMark { line: true },
        "Read a mark's name and go to the first non-blank of its line; linewise with an \
         operator. '' goes back to where the latest jump started, '. to the last change, \
         '^ to where insert state was left, '[ '] to the last change or yank, '< '> to the \
         last selection.",
        here!(),
    );
    char_reader(
        ed,
        "evil-goto-mark",
        MOTION,
        "`",
        CharUse::GotoMark { line: false },
        "Read a mark's name and go to the mark; exclusive with an operator. `` goes back to \
         where the latest jump started.",
        here!(),
    );
    ed.define_command(
        Command::new(
            "evil-jump-backward",
            Local,
            "Go back to an older place in the jump list (G, gg, %, {, }, searches, marks and \
             :line add to it), with a count that many.",
            here!(),
        )
        .keys(&[(MOTION, "C-o")])
        .run(|ed, inv| marks::jump(ed, inv, true)),
    );
    ed.define_command(
        Command::new(
            "evil-jump-forward",
            Local,
            "Go forward again in the jump list after C-o, with a count that many places.",
            here!(),
        )
        .keys(&[(MOTION, "C-i")])
        .run(|ed, inv| marks::jump(ed, inv, false)),
    );
}

/// The indent objects of evil-indent-plus, and the paragraph and tag objects that the
/// add-on operators are used with (`gcap`, `glip=`, `dst`).
fn install_more_text_objects(ed: &mut Editor) {
    for (around, prefix, inner_or_a) in [(false, "i", "i"), (true, "a", "a")] {
        let blanks = if around {
            ", and the blank lines after it or else before it"
        } else {
            ""
        };
        for (above, below, key, suffix, more) in [
            (false, false, "i", "indent", ""),
            (
                true,
                false,
                "I",
                "indent-up",
                " and the line above that is indented less",
            ),
            (
                true,
                true,
                "J",
                "indent-up-down",
                " and the lines above and below that are indented less",
            ),
        ] {
            object_command(
                ed,
                &format!("evil-indent-plus-{inner_or_a}-{suffix}"),
                &[&format!("{prefix} {key}")],
                TextObject::Indent {
                    above,
                    below,
                    around,
                },
                &format!(
                    "The lines around point indented like its line or deeper{more}{blanks}. \
                     Linewise."
                ),
            );
        }
    }
    for (around, prefix, inner_or_a, the) in
        [(false, "i", "inner", "without"), (true, "a", "a", "with")]
    {
        object_command(
            ed,
            &format!("evil-{inner_or_a}-paragraph"),
            &[&format!("{prefix} p")],
            TextObject::Paragraph { around },
            &format!("The paragraph at point, {the} the empty lines next to it. Linewise."),
        );
        object_command(
            ed,
            &format!("evil-{inner_or_a}-tag"),
            &[&format!("{prefix} t")],
            TextObject::Tag { around },
            &format!("The HTML or XML element around point, {the} its tags."),
        );
    }
}

fn install_states(ed: &mut Editor) {
    use Effect::Local;

    ed.define_command(
        Command::new(
            "evil-normal-state",
            Local,
            "Return to normal state and cancel a pending operator, count or key sequence.",
            here!(),
        )
        .keys(&[(MOTION, "ESC"), (EVIL_INSERT_LAYER, "ESC")])
        .run(|ed, _| {
            ed.evil_cancel_pending();
            ed.describing = false;
            ed.evil_set_state(EvilState::Normal);
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "evil-insert-line",
            Local,
            "Enter insert state at the first non-blank character of the line.",
            here!(),
        )
        .keys(&[(NORMAL, "I")])
        .run(|ed, inv| {
            insert_at(ed, inv, |buf, pos| {
                motion::first_non_blank(buf, buf.line_of(pos))
            })
        }),
    );
    ed.define_command(
        Command::new(
            "evil-replace-state",
            Local,
            "Enter replace state: insert state in which each character typed replaces the one \
             at point (a line's end is extended), and DEL puts back what was typed over. With \
             a count, the text typed replaces as much again that many times when ESC leaves.",
            here!(),
        )
        .keys(&[(NORMAL, "R")])
        .run(|ed, inv| {
            ed.evil_replace_state(count_of(inv));
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "evil-append-line",
            Local,
            "Enter insert state at the end of the line.",
            here!(),
        )
        .keys(&[(NORMAL, "A")])
        .run(|ed, inv| insert_at(ed, inv, |buf, pos| buf.line_end(buf.line_of(pos)))),
    );
    ed.define_command(
        Command::new(
            "evil-open-below",
            Effect::Reversible,
            "Open a line below the current one and enter insert state on it.",
            here!(),
        )
        .keys(&[(NORMAL, "o")])
        .run(|ed, inv| open_line(ed, inv, true)),
    );
    ed.define_command(
        Command::new(
            "evil-open-above",
            Effect::Reversible,
            "Open a line above the current one and enter insert state on it.",
            here!(),
        )
        .keys(&[(NORMAL, "O")])
        .run(|ed, inv| open_line(ed, inv, false)),
    );
    ed.define_command(
        Command::new(
            "evil-visual-char",
            Local,
            "Select characters: enter characterwise visual state, or leave it.",
            here!(),
        )
        .keys(&[(NORMAL, "v"), (VISUAL, "v")])
        .run(|ed, _| {
            toggle_visual(ed, false);
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "evil-visual-line",
            Local,
            "Select lines: enter linewise visual state, or leave it.",
            here!(),
        )
        .keys(&[(NORMAL, "V"), (VISUAL, "V")])
        .run(|ed, _| {
            toggle_visual(ed, true);
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "evil-visual-exchange-ends",
            Local,
            "Move point to the other end of the selection.",
            here!(),
        )
        .keys(&[(VISUAL, "o")])
        .run(|ed, inv| {
            let Some(selection) = ed.selection() else {
                return Ok(());
            };
            ed.evil.anchor = selection.head;
            ed.set_point(inv.buffer, selection.anchor)
        }),
    );
}

fn install_motions(ed: &mut Editor) {
    use Effect::Local;

    motion_command(
        ed,
        "evil-backward-char",
        &["h", "<left>", "DEL"],
        Motion::Left,
        "Move left on the line.",
        here!(),
    );
    motion_command(
        ed,
        "evil-forward-char",
        &["l", "<right>", "SPC"],
        Motion::Right,
        "Move right on the line.",
        here!(),
    );
    motion_command(
        ed,
        "evil-next-line",
        &["j", "<down>"],
        Motion::Down,
        "Move down a line, keeping the column.",
        here!(),
    );
    motion_command(
        ed,
        "evil-previous-line",
        &["k", "<up>"],
        Motion::Up,
        "Move up a line, keeping the column.",
        here!(),
    );
    motion_command(
        ed,
        "evil-ret",
        &["RET"],
        Motion::DownFirstNonBlank,
        "Move down to the first non-blank character of the next line.",
        here!(),
    );
    motion_command(
        ed,
        "evil-forward-word-begin",
        &["w"],
        Motion::WordForward { big: false },
        "Move to the start of the next word.",
        here!(),
    );
    motion_command(
        ed,
        "evil-forward-WORD-begin",
        &["W"],
        Motion::WordForward { big: true },
        "Move to the start of the next blank-delimited word.",
        here!(),
    );
    motion_command(
        ed,
        "evil-backward-word-begin",
        &["b"],
        Motion::WordBackward { big: false },
        "Move to the start of the previous word.",
        here!(),
    );
    motion_command(
        ed,
        "evil-backward-WORD-begin",
        &["B"],
        Motion::WordBackward { big: true },
        "Move to the start of the previous blank-delimited word.",
        here!(),
    );
    motion_command(
        ed,
        "evil-forward-word-end",
        &["e"],
        Motion::WordEnd { big: false },
        "Move to the end of the word.",
        here!(),
    );
    motion_command(
        ed,
        "evil-forward-WORD-end",
        &["E"],
        Motion::WordEnd { big: true },
        "Move to the end of the blank-delimited word.",
        here!(),
    );
    motion_command(
        ed,
        "evil-beginning-of-line",
        &["0", "<home>"],
        Motion::LineStart,
        "Move to the start of the line. After a count has been started, 0 is a digit instead.",
        here!(),
    );
    motion_command(
        ed,
        "evil-first-non-blank",
        &["^"],
        Motion::FirstNonBlank,
        "Move to the first non-blank character of the line.",
        here!(),
    );
    motion_command(
        ed,
        "evil-end-of-line",
        &["$", "<end>"],
        Motion::LineEnd,
        "Move to the end of the line.",
        here!(),
    );
    motion_command(
        ed,
        "evil-goto-first-line",
        &["g g"],
        Motion::FirstLine,
        "Move to the first line, or to the line given by the count.",
        here!(),
    );
    motion_command(
        ed,
        "evil-goto-line",
        &["G"],
        Motion::LastLine,
        "Move to the last line, or to the line given by the count.",
        here!(),
    );
    motion_command(
        ed,
        "evil-forward-paragraph",
        &["}"],
        Motion::ParagraphForward,
        "Move to the next empty line.",
        here!(),
    );
    motion_command(
        ed,
        "evil-backward-paragraph",
        &["{"],
        Motion::ParagraphBackward,
        "Move to the previous empty line.",
        here!(),
    );
    motion_command(
        ed,
        "evil-jump-item",
        &["%"],
        Motion::MatchBracket,
        "Move to the bracket matching the next bracket on the line.",
        here!(),
    );
    motion_command(
        ed,
        "evil-next-visual-line",
        &["g j"],
        Motion::ScreenDown,
        "Move down a screen line, keeping the screen column. In visual-line-mode a long line \
         is several screen lines, and j does this.",
        here!(),
    );
    motion_command(
        ed,
        "evil-previous-visual-line",
        &["g k"],
        Motion::ScreenUp,
        "Move up a screen line, keeping the screen column. In visual-line-mode k does this.",
        here!(),
    );
    motion_command(
        ed,
        "evil-beginning-of-visual-line",
        &["g 0", "g <home>"],
        Motion::ScreenLineStart,
        "Move to the start of the screen line.",
        here!(),
    );
    motion_command(
        ed,
        "evil-end-of-visual-line",
        &["g $", "g <end>"],
        Motion::ScreenLineEnd,
        "Move to the end of the screen line, or of the screen line count - 1 down.",
        here!(),
    );

    let find = |forward, till| CharUse::Find { forward, till };
    char_reader(
        ed,
        "evil-find-char",
        MOTION,
        "f",
        find(true, false),
        "Read a character and move to its next occurrence on the line.",
        here!(),
    );
    char_reader(
        ed,
        "evil-find-char-backward",
        MOTION,
        "F",
        find(false, false),
        "Read a character and move to its previous occurrence on the line.",
        here!(),
    );
    char_reader(
        ed,
        "evil-find-char-to",
        MOTION,
        "t",
        find(true, true),
        "Read a character and move to just before its next occurrence on the line.",
        here!(),
    );
    char_reader(
        ed,
        "evil-find-char-to-backward",
        MOTION,
        "T",
        find(false, true),
        "Read a character and move to just after its previous occurrence on the line.",
        here!(),
    );
    ed.define_command(
        Command::new(
            CHAR_ARGUMENT,
            Local,
            "Hand the typed character to the command that is reading one (f, F, t, T or r; the \
             pair of ys, cs, ds and S; the character of gl and gL; a tag, function name or \
             pattern read key by key, which RET ends).",
            here!(),
        )
        .run(|ed, inv| {
            if let Some(outcome) = addon_char_argument(ed, inv) {
                return outcome;
            }
            let (Some(read), Some(c)) = (ed.evil.read.take(), inv.last_key.and_then(|k| k.text()))
            else {
                return Ok(());
            };
            match read.what {
                CharUse::Find { forward, till } => {
                    let find = Find {
                        ch: c,
                        forward,
                        till,
                    };
                    ed.evil.last_find = Some(find);
                    let motion = Motion::Find {
                        find,
                        repeat: false,
                    };
                    run_motion(ed, inv.buffer, motion, read.count)
                }
                CharUse::Replace => replace_chars(ed, inv.buffer, c, read.count.unwrap_or(1)),
                CharUse::ReplaceSelection => block::visual_replace(ed, inv.buffer, c),
                CharUse::SetMark => marks::set_mark(ed, inv.buffer, c),
                CharUse::GotoMark { line } => marks::goto_mark(ed, inv.buffer, c, line),
                CharUse::RecordMacro => ed.evil_record_macro_into(c),
                CharUse::ExecuteMacro => ed.evil_execute_macro(c, read.count),
                CharUse::UseRegister => register_named(ed, c),
                // The add-ons' reads were taken by `addon_char_argument`.
                _ => Ok(()),
            }
        }),
    );
    for (name, key, reverse, doc) in [
        (
            "evil-repeat-find-char",
            ";",
            false,
            "Repeat the last f, F, t or T.",
        ),
        (
            "evil-repeat-find-char-reverse",
            ",",
            true,
            "Repeat the last f, F, t or T in the other direction.",
        ),
    ] {
        ed.define_command(
            Command::new(name, Local, doc, here!())
                .keys(&[(MOTION, key)])
                .run(move |ed, inv| {
                    let Some(mut find) = ed.evil.last_find else {
                        ed.evil_cancel_pending();
                        return Ok(());
                    };
                    find.forward ^= reverse;
                    let motion = Motion::Find { find, repeat: true };
                    run_motion(ed, inv.buffer, motion, count_of(inv))
                }),
        );
    }

    ed.define_command(
        Command::new(
            "evil-scroll-down",
            Local,
            "Move down half a page, or by the count in lines, and scroll the view with point.",
            here!(),
        )
        .keys(&[(MOTION, "C-d")])
        .run(|ed, inv| {
            let lines = half_page(ed, inv);
            scroll(ed, inv, lines, true)
        }),
    );
    ed.define_command(
        Command::new(
            "evil-scroll-up",
            Local,
            "Move up half a page, or by the count in lines, and scroll the view with point.",
            here!(),
        )
        .keys(&[(MOTION, "C-u")])
        .run(|ed, inv| {
            let lines = half_page(ed, inv);
            scroll(ed, inv, lines, false)
        }),
    );
    ed.define_command(
        Command::new(
            "evil-scroll-line-down",
            Local,
            "Scroll the view down a line, keeping point at the same place on screen.",
            here!(),
        )
        .keys(&[(MOTION, "<next>")])
        .run(|ed, inv| scroll(ed, inv, count_of(inv).unwrap_or(1), true)),
    );
    ed.define_command(
        Command::new(
            "evil-scroll-line-up",
            Local,
            "Scroll the view up a line, keeping point at the same place on screen.",
            here!(),
        )
        .keys(&[(MOTION, "<prior>")])
        .run(|ed, inv| scroll(ed, inv, count_of(inv).unwrap_or(1), false)),
    );
}

fn install_text_objects(ed: &mut Editor) {
    for (around, prefix, inner_or_a) in [(false, "i", "inner"), (true, "a", "a")] {
        let the = if around { "with" } else { "without" };
        for (big, key, name) in [(false, "w", "word"), (true, "W", "WORD")] {
            object_command(
                ed,
                &format!("evil-{inner_or_a}-{name}"),
                &[&format!("{prefix} {key}")],
                TextObject::Word { big, around },
                &format!("The {name} at point, {the} the blanks next to it."),
            );
        }
        for (quote, name) in [
            ('"', "double-quote"),
            ('\'', "single-quote"),
            ('`', "back-quote"),
        ] {
            object_command(
                ed,
                &format!("evil-{inner_or_a}-{name}"),
                &[&format!("{prefix} {quote}")],
                TextObject::Quote { quote, around },
                &format!("The {quote}-quoted string at or after point, {the} its quotes."),
            );
        }
        for (open, close, alias, name) in [
            ('(', ')', Some('b'), "paren"),
            ('[', ']', None, "bracket"),
            ('{', '}', Some('B'), "curly"),
            ('<', '>', None, "angle"),
        ] {
            let keys: Vec<String> = [Some(open), Some(close), alias]
                .into_iter()
                .flatten()
                .map(|key| format!("{prefix} {key}"))
                .collect();
            let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
            object_command(
                ed,
                &format!("evil-{inner_or_a}-{name}"),
                &keys,
                TextObject::Bracket {
                    open,
                    close,
                    around,
                },
                &format!("The text enclosed by {open} and {close}, {the} the brackets."),
            );
        }
    }
}

fn install_edits(ed: &mut Editor) {
    use Effect::{Local, Reversible};

    ed.define_command(
        Command::new(
            "evil-fill-and-move",
            Reversible,
            "Fill the lines the next motion or text object touches, or those of the selection, at \
             the fill column, keeping their fill prefix, and move to the last line filled. gqq \
             fills the current line.",
            here!(),
        )
        .keys(&[
            (NORMAL, "g q"),
            (OPERATOR, "g q"),
            (OPERATOR, "q"),
            (VISUAL, "g q"),
        ])
        .run(|ed, inv| run_addon_operator(ed, inv, Operator::Fill { keep: false })),
    );
    ed.define_command(
        Command::new(
            "evil-indent",
            Reversible,
            "Indent the lines the next motion or text object touches, or those of the \
             selection, by the buffer's mode (indent-region). == indents the current line.",
            here!(),
        )
        .keys(&[(NORMAL, "="), (OPERATOR, "="), (VISUAL, "=")])
        .run(|ed, inv| run_addon_operator(ed, inv, Operator::Indent)),
    );
    ed.define_command(
        Command::new(
            "evil-fill",
            Reversible,
            "Fill the lines the next motion or text object touches, or those of the selection, at \
             the fill column, keeping their fill prefix; point stays on its text. gww fills the \
             current line.",
            here!(),
        )
        .keys(&[(NORMAL, "g w"), (OPERATOR, "g w"), (VISUAL, "g w")])
        .run(|ed, inv| run_addon_operator(ed, inv, Operator::Fill { keep: true })),
    );
    ed.define_command(
        Command::new(
            "evil-delete",
            Reversible,
            "Delete the text the next motion or text object covers, or the selection, and store \
             it in the register. Typed twice (dd) it deletes lines.",
            here!(),
        )
        .keys(&[(NORMAL, "d"), (OPERATOR, "d"), (VISUAL, "d"), (VISUAL, "x")])
        .run(|ed, inv| run_operator(ed, inv, Operator::Delete)),
    );
    ed.define_command(
        Command::new(
            "evil-change",
            Reversible,
            "Delete the text the next motion or text object covers, or the selection, and enter \
             insert state. Typed twice (cc) it changes lines. After gc it stands for the current \
             lines (gcc), as the last key of an operator typed again does.",
            here!(),
        )
        .keys(&[(NORMAL, "c"), (OPERATOR, "c"), (VISUAL, "c"), (VISUAL, "s")])
        .run(|ed, inv| run_operator(ed, inv, Operator::Change)),
    );
    ed.define_command(
        Command::new(
            "evil-yank",
            Local,
            "Copy the text the next motion or text object covers, or the selection, into the \
             register. Typed twice (yy) it copies lines. After gy it stands for the current lines \
             (gyy).",
            here!(),
        )
        .keys(&[(NORMAL, "y"), (OPERATOR, "y"), (VISUAL, "y")])
        .run(|ed, inv| run_operator(ed, inv, Operator::Yank)),
    );
    ed.define_command(
        Command::new(
            "evil-delete-char",
            Reversible,
            "Delete the character at point.",
            here!(),
        )
        .keys(&[(NORMAL, "x"), (NORMAL, "<delete>")])
        .run(|ed, inv| {
            operate_on_chars(ed, inv, Operator::Delete, |buf, pos, n| {
                (pos, motion::right(buf, pos, n))
            })
        }),
    );
    ed.define_command(
        Command::new(
            "evil-delete-backward-char",
            Reversible,
            "Delete the character before point.",
            here!(),
        )
        .keys(&[(NORMAL, "X")])
        .run(|ed, inv| {
            operate_on_chars(ed, inv, Operator::Delete, |buf, pos, n| {
                (motion::left(buf, pos, n), pos)
            })
        }),
    );
    ed.define_command(
        Command::new(
            "evil-substitute",
            Reversible,
            "Delete the character at point and enter insert state.",
            here!(),
        )
        .keys(&[(NORMAL, "s")])
        .run(|ed, inv| {
            operate_on_chars(ed, inv, Operator::Change, |buf, pos, n| {
                (pos, motion::right(buf, pos, n))
            })
        }),
    );
    ed.define_command(
        Command::new(
            "evil-delete-line",
            Reversible,
            "Delete to the end of the line.",
            here!(),
        )
        .keys(&[(NORMAL, "D")])
        .run(|ed, inv| {
            operate_on_chars(ed, inv, Operator::Delete, |buf, pos, n| {
                (pos, motion::line_end(buf, pos, n))
            })
        }),
    );
    ed.define_command(
        Command::new(
            "evil-change-line",
            Reversible,
            "Delete to the end of the line and enter insert state.",
            here!(),
        )
        .keys(&[(NORMAL, "C")])
        .run(|ed, inv| {
            operate_on_chars(ed, inv, Operator::Change, |buf, pos, n| {
                (pos, motion::line_end(buf, pos, n))
            })
        }),
    );
    ed.define_command(
        Command::new(
            "evil-change-whole-line",
            Reversible,
            "Empty the line and enter insert state.",
            here!(),
        )
        .keys(&[(NORMAL, "S")])
        .run(|ed, inv| {
            operate_on_lines(ed, inv.buffer, Operator::Change, count_of(inv).unwrap_or(1))
        }),
    );
    ed.define_command(
        Command::new(
            "evil-yank-line",
            Local,
            "Copy the line into the register.",
            here!(),
        )
        .keys(&[(NORMAL, "Y")])
        .run(|ed, inv| {
            operate_on_lines(ed, inv.buffer, Operator::Yank, count_of(inv).unwrap_or(1))
        }),
    );
    char_reader(
        ed,
        "evil-replace",
        NORMAL,
        "r",
        CharUse::Replace,
        "Read a character and replace the character at point with it. The edit is made by \
         evil-char-argument (effect: reversible).",
        here!(),
    );
    ed.define_command(
        Command::new(
            "evil-join",
            Reversible,
            "Join the line with the next one. In visual state: join the selected lines.",
            here!(),
        )
        .keys(&[(NORMAL, "J"), (VISUAL, "J")])
        .run(join_lines),
    );
    ed.define_command(
        Command::new(
            "evil-invert-char",
            Reversible,
            "Switch the case of the character at point and move right.",
            here!(),
        )
        .keys(&[(NORMAL, "~")])
        .run(invert_case),
    );
    ed.define_command(
        Command::new(
            "evil-paste-after",
            Reversible,
            "Insert the register after point, or below the line if it holds lines.",
            here!(),
        )
        .keys(&[(NORMAL, "p")])
        .run(|ed, inv| paste(ed, inv, true)),
    );
    ed.define_command(
        Command::new(
            "evil-paste-before",
            Reversible,
            "Insert the register before point, or above the line if it holds lines.",
            here!(),
        )
        .keys(&[(NORMAL, "P")])
        .run(|ed, inv| paste(ed, inv, false)),
    );
    ed.define_command(
        Command::new(
            "evil-use-register",
            Local,
            "Read a register's name for the next command: \"ayy copies the line into register \
             a, \"Ayy appends to it, \"ap puts it, \"_dd deletes into no register, \"+yiw copies \
             the word to the pasteboard. A count may come before or after: 3\"ayy, \"a3yy. \
             :registers lists the registers.",
            here!(),
        )
        .keys(&[(NORMAL, "\""), (VISUAL, "\"")])
        .run(use_register),
    );
    ed.define_command(
        Command::new(
            "evil-paste-from-register",
            Reversible,
            "In insert state and in a prompt: read a register's name and insert its text at \
             point (C-r a, C-r \" the unnamed register, C-r + the pasteboard, C-r : the last ex \
             line); C-r C-w inserts the word at point of the buffer below.",
            here!(),
        )
        .keys(&[(EVIL_INSERT_LAYER, "C-r")])
        .run(|ed, _| {
            ed.evil.read = Some(CharRead {
                what: CharUse::InsertRegister,
                count: None,
            });
            Ok(())
        }),
    );
    registers::install(ed);
    super::expression::install(ed);
    ed.define_command(
        Command::new("evil-undo", Reversible, "Undo the last change.", here!())
            .keys(&[(NORMAL, "u")])
            .run(|ed, inv| {
                for _ in 0..count_of(inv).unwrap_or(1) {
                    if !ed.undo() {
                        if !ed.undo_refused() {
                            ed.set_message("No further undo information");
                        }
                        break;
                    }
                }
                ed.undo_denial()
            }),
    );
    ed.define_command(
        Command::new(
            "evil-redo",
            Reversible,
            "Redo the last undone change.",
            here!(),
        )
        .keys(&[(NORMAL, "C-r")])
        .run(|ed, inv| {
            for _ in 0..count_of(inv).unwrap_or(1) {
                if !ed.redo() {
                    if !ed.undo_refused() {
                        ed.set_message("No further redo information");
                    }
                    break;
                }
            }
            ed.undo_denial()
        }),
    );
    ed.define_command(
        Command::new(
            "evil-repeat",
            Reversible,
            "Repeat the last change by typing its keys again. A count replaces the count the \
             change was typed with.",
            here!(),
        )
        .keys(&[(NORMAL, ".")])
        .run(|ed, inv| {
            ed.evil.replay = Some(inv.prefix_arg);
            Ok(())
        }),
    );
}
