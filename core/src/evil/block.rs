//! Visual block (`C-v`) and the visual-state commands that act on any selection: case
//! (`~`, `u`, `U`), replace (`r`), shift (`>`, `<`), insert and append (`I`, `A`), the
//! other corner (`O`) and paste over the selection (`p`, `P`). See EV-0018.
//!
//! A block is a rectangle of character columns over a run of lines ([`Block`]). Columns are
//! characters, not display cells: a tab is one column. A line that ends before the block's
//! left edge has no part in it.

use edom_protocol::{BufferId, TxnSource, WireError};

use crate::command::Invocation;
use crate::editor::Editor;
use crate::evil::block_insert::{begin_insert, Place};
use crate::evil::commands::{self, count_of, Outcome, Span};
use crate::evil::{motion, Block, EvilState, Operator, Selection};

/// The characters of line `line` of `buf`.
fn line_chars(buf: &crate::Buffer, line: usize) -> Vec<char> {
    buf.rope()
        .slice(buf.line_start(line)..buf.line_end(line))
        .chars()
        .collect()
}

fn line_len(buf: &crate::Buffer, line: usize) -> usize {
    buf.line_end(line) - buf.line_start(line)
}

/// The text of each line of the block, as the register keeps it: one piece per line, lines
/// that do not reach the block giving an empty piece.
pub(crate) fn block_text(buf: &crate::Buffer, block: Block) -> Vec<String> {
    (block.first..=block.last.min(buf.len_lines() - 1))
        .map(|line| {
            let chars = line_chars(buf, line);
            match block.columns(chars.len()) {
                Some((from, to)) => chars[from..to].iter().collect(),
                None => String::new(),
            }
        })
        .collect()
}

/// Store the block's text in the register, marked as a block of `width` columns.
fn store_block(ed: &mut Editor, pieces: &[String], block: Block, deleted: bool) -> Outcome {
    let width = if block.to_line_ends() {
        pieces.iter().map(|p| p.chars().count()).max().unwrap_or(0)
    } else {
        block.right - block.left
    };
    commands::store_kind(
        ed,
        pieces.join("\n"),
        crate::evil::registers::RegisterKind::Block(width),
        deleted,
    )
}

/// The block's top left corner, as far as its first line goes.
fn top_left(buf: &crate::Buffer, block: Block) -> usize {
    (buf.line_start(block.first) + block.left).min(buf.line_end(block.first))
}

/// Delete the block's columns from every line, in one transaction.
fn delete_block(ed: &mut Editor, buffer: BufferId, block: Block) -> Result<(), WireError> {
    ed.edit(buffer, TxnSource::User, None, |rec| {
        for line in (block.first..=block.last).rev() {
            let buf = rec.buffer();
            if line >= buf.len_lines() {
                continue;
            }
            let start = buf.line_start(line);
            if let Some((from, to)) = block.columns(line_len(buf, line)) {
                if from < to {
                    rec.delete(start + from, start + to)?;
                }
            }
        }
        let at = top_left(rec.buffer(), block);
        rec.set_point(at)
    })?;
    Ok(())
}

/// Apply `op` (`d`, `c`, `y`) to a block selection. Other operators act on the lines.
pub(crate) fn operate(ed: &mut Editor, buffer: BufferId, op: Operator, block: Block) -> Outcome {
    let buf = ed.buf(buffer)?;
    let pieces = block_text(buf, block);
    let lens: Vec<usize> = (block.first..=block.last)
        .map(|line| line_len(buf, line))
        .collect();
    let corner = top_left(buf, block);
    ed.evil_set_state(EvilState::Normal);
    match op {
        Operator::Yank => {
            store_block(ed, &pieces, block, false)?;
            ed.evil_note_change_bounds(buffer, corner, corner);
            ed.set_point(buffer, corner)
        }
        Operator::Delete => {
            store_block(ed, &pieces, block, true)?;
            delete_block(ed, buffer, block)?;
            Ok(())
        }
        Operator::Change => {
            store_block(ed, &pieces, block, true)?;
            delete_block(ed, buffer, block)?;
            // `c` puts what is typed where the block was, on the lines it reached.
            let lines = (block.first + 1..=block.last)
                .zip(lens.iter().skip(1))
                .filter(|(_, len)| **len > block.left)
                .map(|(line, _)| line)
                .collect();
            let col = block.left;
            begin_insert(
                ed,
                buffer,
                block.first,
                col,
                lines,
                Place::Column { col, pad: false },
                1,
            )
        }
        _ => Ok(()),
    }
}

/// `I` in visual state: insert on every line of a block at its left edge, on every
/// selected line at its first non-blank, or before a characterwise selection. With a count
/// the text goes in that many times on each line.
pub(crate) fn visual_insert(ed: &mut Editor, inv: &Invocation, append: bool) -> Outcome {
    let Some(selection) = ed.selection() else {
        return Ok(());
    };
    let buffer = inv.buffer;
    let count = count_of(inv).unwrap_or(1);
    let buf = ed.buf(buffer)?;
    if let Some(block) = selection.block {
        let last = block.last.min(buf.len_lines() - 1);
        let lines: Vec<usize> = (block.first + 1..=last).collect();
        if !append {
            // A line that ends before the left edge is skipped when the copies are typed.
            let col = block.left;
            let place = Place::Column { col, pad: false };
            return begin_insert(ed, buffer, block.first, col, lines, place, count);
        }
        if block.to_line_ends() {
            let col = line_len(buf, block.first);
            return begin_insert(ed, buffer, block.first, col, lines, Place::LineEnd, count);
        }
        // The first line is filled up to the block's right edge too.
        let col = block.right;
        let len = line_len(buf, block.first);
        if len < col {
            let at = buf.line_end(block.first);
            ed.edit(buffer, TxnSource::User, None, |rec| {
                rec.insert(at, &" ".repeat(col - len))
            })?;
        }
        let place = Place::Column { col, pad: true };
        return begin_insert(ed, buffer, block.first, col, lines, place, count);
    }
    if selection.linewise {
        // A linewise selection ends at its last line's end, which is that line's start
        // when it is empty.
        let (first, last) = (buf.line_of(selection.start), buf.line_of(selection.end));
        let lines: Vec<usize> = (first + 1..=last).collect();
        if append {
            let col = line_len(buf, first);
            return begin_insert(ed, buffer, first, col, lines, Place::LineEnd, count);
        }
        let col = motion::first_non_blank(buf, first) - buf.line_start(first);
        return begin_insert(ed, buffer, first, col, lines, Place::FirstNonBlank, count);
    }
    let at = if append {
        selection.end
    } else {
        selection.start
    };
    ed.evil_set_state(EvilState::Insert);
    ed.set_point(buffer, at)
}

/// `O` in visual state: in a block, the other corner on the same line; otherwise the other
/// end, as `o`.
pub(crate) fn other_corner(ed: &mut Editor, inv: &Invocation) -> Outcome {
    let Some(selection) = ed.selection() else {
        return Ok(());
    };
    if selection.block.is_none() {
        ed.evil.anchor = selection.head;
        return ed.set_point(inv.buffer, selection.anchor);
    }
    let buf = ed.buf(inv.buffer)?;
    let place = |line: usize, col: usize| (buf.line_start(line) + col).min(buf.line_end(line));
    let column = |pos: usize| pos - buf.line_start(buf.line_of(pos));
    let (a_line, a_col) = (buf.line_of(selection.anchor), column(selection.anchor));
    let (h_line, h_col) = (buf.line_of(selection.head), column(selection.head));
    let anchor = place(a_line, h_col);
    let head = place(h_line, a_col);
    ed.evil.anchor = anchor;
    ed.set_point(inv.buffer, head)
}

/// The parts of the selection, line by line, as `[from, to)` in the buffer.
fn pieces(buf: &crate::Buffer, selection: &Selection) -> Vec<(usize, usize)> {
    let first = buf.line_of(selection.start);
    let last = buf.line_of(selection.end.max(selection.start));
    (first..=last)
        .filter_map(|line| {
            let start = buf.line_start(line);
            selection
                .on_line(line, start, line_len(buf, line))
                .map(|(from, to, _)| (from, to))
        })
        .filter(|(from, to)| from < to)
        .collect()
}

/// Rewrite each selected piece with `f`, as one transaction, leave visual state and put
/// point at the selection's start.
fn rewrite_pieces(ed: &mut Editor, buffer: BufferId, f: impl Fn(&str) -> String) -> Outcome {
    let Some(selection) = ed.selection() else {
        return Ok(());
    };
    let buf = ed.buf(buffer)?;
    let parts = pieces(buf, &selection);
    let corner = selection.start;
    ed.evil_set_state(EvilState::Normal);
    let mut texts = Vec::new();
    for (from, to) in &parts {
        texts.push(ed.buf(buffer)?.substring(*from, *to)?);
    }
    ed.edit(buffer, TxnSource::User, None, |rec| {
        for ((from, to), text) in parts.iter().zip(&texts).rev() {
            let new = f(text);
            if new != *text {
                rec.delete(*from, *to)?;
                rec.insert(*from, &new)?;
            }
        }
        rec.set_point(corner)
    })?;
    Ok(())
}

/// `~`, `u` and `U` in visual state: switch, lower or raise the case of the selection.
pub(crate) fn visual_case(ed: &mut Editor, inv: &Invocation, how: Case) -> Outcome {
    rewrite_pieces(ed, inv.buffer, |text| recase(text, how))
}

/// `text` lowered, raised or with each letter's case switched.
fn recase(text: &str, how: Case) -> String {
    match how {
        Case::Lower => text.to_lowercase(),
        Case::Upper => text.to_uppercase(),
        Case::Invert => text
            .chars()
            .flat_map(|c| -> Vec<char> {
                if c.is_lowercase() {
                    c.to_uppercase().collect()
                } else {
                    c.to_lowercase().collect()
                }
            })
            .collect(),
    }
}

/// `gu`, `gU` and `g~` once their motion is known: change the case of `start..end` and
/// put point at its start, as evil's case operators do.
pub(crate) fn case_range(
    ed: &mut Editor,
    buffer: BufferId,
    start: usize,
    end: usize,
    how: Case,
) -> Outcome {
    let text = ed.buf(buffer)?.substring(start, end)?;
    let new = recase(&text, how);
    ed.edit(buffer, TxnSource::User, None, |rec| {
        if new != text {
            rec.delete(start, end)?;
            rec.insert(start, &new)?;
        }
        rec.set_point(start)
    })?;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Case {
    Lower,
    Upper,
    Invert,
}

/// `r` in visual state, once the character is read: replace every selected character but
/// line breaks with `c`.
pub(crate) fn visual_replace(ed: &mut Editor, buffer: BufferId, c: char) -> Outcome {
    rewrite_pieces(ed, buffer, |text| {
        text.chars()
            .map(|old| if old == '\n' { '\n' } else { c })
            .collect()
    })
}

/// `>` and `<` in visual state: shift the selected lines by `count` times the shift width.
/// In a block the shift happens at the block's left edge.
pub(crate) fn visual_shift(ed: &mut Editor, inv: &Invocation, right: bool) -> Outcome {
    let Some(selection) = ed.selection() else {
        return Ok(());
    };
    let times = count_of(inv).unwrap_or(1);
    let width = ed.evil.ex.shiftwidth.saturating_mul(times);
    let buf = ed.buf(inv.buffer)?;
    let (first, last, column) = match selection.block {
        Some(block) => (block.first, block.last, Some(block.left)),
        None => (
            buf.line_of(selection.start),
            buf.line_of(selection.end.saturating_sub(1).max(selection.start)),
            None,
        ),
    };
    ed.evil_set_state(EvilState::Normal);
    shift_lines(ed, inv.buffer, first, last, width, right, column)
}

/// Shift the lines `first..=last` right or left by `width` columns of blanks, at `column`
/// or else at the start of each line. Blank lines are not shifted right. Point goes to the
/// first non-blank of the first line, or to the block's left edge.
pub(crate) fn shift_lines(
    ed: &mut Editor,
    buffer: BufferId,
    first: usize,
    last: usize,
    width: usize,
    right: bool,
    column: Option<usize>,
) -> Outcome {
    // The blanks a right shift adds, on every line, are text a count makes (R92).
    let pad = if right {
        let lines = last.saturating_sub(first).saturating_add(1);
        if width.saturating_mul(lines) > crate::unicode::MAX_REPEATED_BYTES {
            return Err(crate::unicode::too_many_to_insert(
                width.saturating_mul(lines),
            ));
        }
        " ".repeat(width)
    } else {
        String::new()
    };
    commands::rewrite_lines(ed, buffer, first, last, |lines| {
        for line in lines {
            let at = column.unwrap_or(0);
            if line.chars.len() <= at || (column.is_none() && line.is_blank()) {
                continue;
            }
            if right {
                line.insert(at, &pad);
            } else {
                let blanks = line.chars[at..]
                    .iter()
                    .take(width)
                    .take_while(|c| **c == ' ' || **c == '\t')
                    .count();
                line.remove(at, at + blanks);
            }
        }
    })?;
    let buf = ed.buf(buffer)?;
    let target = match column {
        Some(col) => (buf.line_start(first) + col).min(buf.line_end(first)),
        None => motion::first_non_blank(buf, first),
    };
    ed.set_point(buffer, target)
}

/// Paste `pieces`, a block `width` columns wide, at point's column (after it with
/// `after`), on point's line and the lines below, which are made if the buffer ends.
/// Lines shorter than the column are filled with spaces; a piece with text after it is
/// filled out to the block's width.
pub(crate) fn paste_block(
    ed: &mut Editor,
    buffer: BufferId,
    text: &str,
    width: usize,
    after: bool,
    times: usize,
) -> Outcome {
    let pieces: Vec<String> = text
        .split('\n')
        .map(|piece| {
            let mut repeated = String::new();
            for _ in 0..times.max(1) {
                let n = piece.chars().count();
                repeated.push_str(piece);
                if times > 1 {
                    repeated.push_str(&" ".repeat(width.saturating_sub(n)));
                }
            }
            repeated
        })
        .collect();
    let width = width * times.max(1);
    let buf = ed.buf(buffer)?;
    let pos = buf.point();
    let line = buf.line_of(pos);
    let mut col = pos - buf.line_start(line);
    if after && pos < buf.line_end(line) {
        col += 1;
    }
    ed.edit(buffer, TxnSource::User, None, |rec| {
        for (i, piece) in pieces.iter().enumerate() {
            let target = line + i;
            if target >= rec.buffer().len_lines() {
                let end = rec.buffer().len_chars();
                rec.insert(end, "\n")?;
            }
            let buf = rec.buffer();
            let start = buf.line_start(target);
            let len = line_len(buf, target);
            let mut piece = piece.clone();
            if len < col {
                rec.insert(start + len, &" ".repeat(col - len))?;
            } else if len > col {
                let n = piece.chars().count();
                piece.push_str(&" ".repeat(width.saturating_sub(n)));
            }
            rec.insert(start + col, &piece)?;
        }
        let start = rec.buffer().line_start(line);
        rec.set_point(start + col)
    })?;
    Ok(())
}

/// `p` and `P` in visual state: replace the selection with the register. What was
/// selected goes to the register afterwards, as in evil.
pub(crate) fn visual_paste(ed: &mut Editor, inv: &Invocation) -> Outcome {
    let Some(selection) = ed.selection() else {
        return Ok(());
    };
    let buffer = inv.buffer;
    let Some(crate::evil::registers::RegisterText { text, kind }) = commands::register_to_put(ed)?
    else {
        return Ok(());
    };
    let linewise = kind == crate::evil::registers::RegisterKind::Lines;
    let block = match kind {
        crate::evil::registers::RegisterKind::Block(width) => Some(width),
        _ => None,
    };
    let times = count_of(inv)
        .unwrap_or(1)
        .min(1000)
        .min(commands::MAX_PASTE_BYTES / text.len())
        .max(1);
    // Delete the selection, which stores it: the register then holds what was replaced.
    let buf = ed.buf(buffer)?;
    let (first, last) = (buf.line_of(selection.start), buf.line_of(selection.end));
    let was_last = last + 1 >= buf.len_lines();
    let whole = first == 0 && was_last;
    if let Some(b) = selection.block {
        operate(ed, buffer, Operator::Delete, b)?;
    } else {
        let span = if selection.linewise {
            Span::Lines(first, last)
        } else {
            Span::Chars(selection.start, selection.end)
        };
        ed.evil_set_state(EvilState::Normal);
        commands::apply_operator(ed, buffer, Operator::Delete, span, selection.start)?;
    }
    if let Some(width) = block {
        return paste_block(ed, buffer, &text, width, false, times);
    }
    let mut body = text.repeat(times);
    let lines_over_lines = selection.linewise;
    ed.edit(buffer, TxnSource::User, None, |rec| {
        let buf = rec.buffer();
        let pos = buf.point();
        if !lines_over_lines {
            if linewise {
                // Lines into the middle of a line go on lines of their own.
                rec.insert(pos, "\n")?;
                rec.insert(pos + 1, &body)?;
                return rec.set_point(pos + 1);
            }
            rec.insert(pos, &body)?;
            let end = pos + body.chars().count();
            let at = if body.contains('\n') { pos } else { end - 1 };
            return rec.set_point(at);
        }
        // The selected lines went with one line break: the text takes their place.
        if !body.ends_with('\n') {
            body.push('\n');
        }
        if whole {
            let len = buf.len_chars();
            rec.delete(0, len)?;
            rec.insert(0, body.strip_suffix('\n').unwrap_or(&body))?;
            return rec.set_point(motion::first_non_blank(rec.buffer(), 0));
        }
        if was_last {
            let end = buf.len_chars();
            rec.insert(end, "\n")?;
            rec.insert(end + 1, body.strip_suffix('\n').unwrap_or(&body))?;
            let line = rec.buffer().line_of(end + 1);
            return rec.set_point(motion::first_non_blank(rec.buffer(), line));
        }
        let start = buf.line_start(first);
        rec.insert(start, &body)?;
        rec.set_point(motion::first_non_blank(rec.buffer(), first))
    })?;
    Ok(())
}
