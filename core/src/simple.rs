//! Emacs's editing keys without evil (decision 0140): words, killing, case, transposing,
//! whitespace, paragraphs and sexps, `open-line`, `comment-dwim` and `zap-to-char`, with
//! Emacs's names and the behaviour the Emacs manual describes (chapters "Moving Point",
//! "Killing", "Case", "Transpose", "Deletion", "Paragraphs", "Expressions", "Comment
//! Commands"). The mark and the region are [`crate::region`]'s; query-replace is
//! [`crate::replace`]'s.
//!
//! A word is a run of letters and digits, as Emacs's standard syntax table has it: `_` and
//! punctuation separate words. The kill commands append to the newest kill when the command
//! before them killed too (`M-d M-d`), as Emacs's do, and prepend when they kill backward.

use edom_protocol::{BufferId, Effect, KeyChord, TxnSource, Value, WireError};

use crate::buffer::Buffer;
use crate::command::{Command, Invocation};
use crate::editor::{Editor, KeyOutcome, GLOBAL_LAYER};
use crate::evil::{motion, EVIL_INSERT_LAYER};
use crate::here;
use crate::minibuffer::BAD_INPUT;

/// What the commands that need a buffer to change say in a read-only one.
const READ_ONLY: &str = "Buffer is read-only";

fn is_word(c: char) -> bool {
    c.is_alphanumeric()
}

fn word_at(buf: &Buffer, pos: usize) -> bool {
    buf.char_at(pos).is_some_and(is_word)
}

/// Where `forward-word` leaves point from `pos`, `n` words on (back for a negative `n`):
/// over what is not a word, then over the word.
pub(crate) fn word_move(buf: &Buffer, pos: usize, n: i64) -> usize {
    let len = buf.len_chars();
    let mut pos = pos.min(len);
    if n >= 0 {
        for _ in 0..n {
            while pos < len && !word_at(buf, pos) {
                pos += 1;
            }
            while pos < len && word_at(buf, pos) {
                pos += 1;
            }
        }
    } else {
        for _ in 0..n.unsigned_abs() {
            while pos > 0 && !word_at(buf, pos - 1) {
                pos -= 1;
            }
            while pos > 0 && word_at(buf, pos - 1) {
                pos -= 1;
            }
        }
    }
    pos
}

/// Where `forward-sexp` leaves point from `pos`: past the next balanced expression (a
/// bracketed group, a string, or a run of symbol characters), `None` at the end of a list or
/// of the buffer.
pub(crate) fn sexp_forward(buf: &Buffer, pos: usize) -> Option<usize> {
    let len = buf.len_chars();
    let mut pos = pos;
    while pos < len && buf.char_at(pos).is_some_and(char::is_whitespace) {
        pos += 1;
    }
    let c = buf.char_at(pos)?;
    match c {
        '(' | '[' | '{' => motion::match_bracket(buf, pos).map(|close| close + 1),
        ')' | ']' | '}' => None,
        '"' => {
            let mut at = pos + 1;
            while at < len {
                match buf.char_at(at)? {
                    '\\' => at += 2,
                    '"' => return Some(at + 1),
                    _ => at += 1,
                }
            }
            None
        }
        _ => {
            let mut at = pos;
            while at < len && buf.char_at(at).is_some_and(symbol_char) {
                at += 1;
            }
            (at > pos).then_some(at).or(Some(pos + 1))
        }
    }
}

/// Where `backward-sexp` leaves point from `pos`: at the start of the expression before it.
pub(crate) fn sexp_backward(buf: &Buffer, pos: usize) -> Option<usize> {
    let mut pos = pos.min(buf.len_chars());
    while pos > 0 && buf.char_at(pos - 1).is_some_and(char::is_whitespace) {
        pos -= 1;
    }
    if pos == 0 {
        return None;
    }
    let c = buf.char_at(pos - 1)?;
    match c {
        ')' | ']' | '}' => motion::match_bracket(buf, pos - 1),
        '(' | '[' | '{' => None,
        '"' => {
            let mut at = pos - 1;
            while at > 0 {
                at -= 1;
                if buf.char_at(at) == Some('"') && (at == 0 || buf.char_at(at - 1) != Some('\\')) {
                    return Some(at);
                }
            }
            None
        }
        _ => {
            let mut at = pos;
            while at > 0 && buf.char_at(at - 1).is_some_and(symbol_char) {
                at -= 1;
            }
            Some(if at < pos { at } else { pos - 1 })
        }
    }
}

fn symbol_char(c: char) -> bool {
    !c.is_whitespace() && !matches!(c, '(' | ')' | '[' | ']' | '{' | '}' | '"' | '\'' | ';')
}

/// Kill `[start, end)` of `buffer`: delete it and put it on the kill ring, joined to the
/// newest kill when the command before killed too (before it with `before`, as backward
/// kills join). A read-only buffer's text is only copied.
pub(crate) fn kill_text(
    ed: &mut Editor,
    buffer: BufferId,
    start: usize,
    end: usize,
    before: bool,
) -> Result<(), WireError> {
    let (start, end) = (start.min(end), start.max(end));
    let buf = ed.buf(buffer)?;
    let text = buf.substring(start, end)?;
    if buf.is_read_only() {
        ed.push_copied(text);
        ed.set_message(format!("{READ_ONLY}; text copied to the kill ring"));
        return Ok(());
    }
    if start == end {
        ed.keep.kill = true;
        return Ok(());
    }
    ed.edit(buffer, TxnSource::User, None, |rec| rec.delete(start, end))?;
    // A secret being typed is deleted and stored nowhere (spec/input/emacs-editing.md#R90).
    if ed.kills_refused_in(buffer) {
        return Ok(());
    }
    let by = ed.principal().guarded_name();
    let joins = ed.last_was_kill && ed.last_kill_by == by;
    ed.last_kill_by = by;
    match ed.kill_ring.last_mut() {
        Some(last) if joins => {
            if before {
                last.insert_str(0, &text);
            } else {
                last.push_str(&text);
            }
            ed.note_deleted();
        }
        _ => ed.push_deleted(text),
    }
    ed.keep.kill = true;
    Ok(())
}

/// Replace `[start, end)` of `buffer` with `text`, keeping point where it is relative to the
/// text (a case change keeps every length).
fn replace_keeping_point(
    ed: &mut Editor,
    buffer: BufferId,
    start: usize,
    end: usize,
    text: &str,
) -> Result<(), WireError> {
    if ed.buf(buffer)?.substring(start, end)? == text {
        return Ok(());
    }
    ed.edit(buffer, TxnSource::User, None, |rec| {
        let point = rec.buffer().point();
        rec.delete(start, end)?;
        rec.insert(start, text)?;
        rec.set_point(point.min(rec.buffer().len_chars()))
    })?;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Case {
    Up,
    Down,
    Capitalize,
}

/// `text` in `case`. Capitalizing makes each word's first letter upper case and the rest
/// lower case.
pub(crate) fn recase(text: &str, case: Case) -> String {
    match case {
        Case::Up => text.to_uppercase(),
        Case::Down => text.to_lowercase(),
        Case::Capitalize => {
            let mut out = String::with_capacity(text.len());
            let mut in_word = false;
            for c in text.chars() {
                if is_word(c) {
                    if in_word {
                        out.extend(c.to_lowercase());
                    } else {
                        out.extend(c.to_uppercase());
                    }
                    in_word = true;
                } else {
                    out.push(c);
                    in_word = false;
                }
            }
            out
        }
    }
}

/// `M-u`, `M-l`, `M-c`: change the case of the `n` words after point and move over them; of
/// the words before point for a negative `n`, leaving point where it is.
fn case_word(ed: &mut Editor, inv: &Invocation, case: Case) -> Result<(), WireError> {
    let buffer = inv.buffer;
    let n = inv.prefix_arg.unwrap_or(1);
    let buf = ed.buf(buffer)?;
    let point = buf.point();
    let other = word_move(buf, point, n);
    let (start, end) = (point.min(other), point.max(other));
    let text = recase(&buf.substring(start, end)?, case);
    replace_keeping_point(ed, buffer, start, end, &text)?;
    if n > 0 {
        ed.set_point(buffer, end)?;
    }
    Ok(())
}

/// `C-x C-u`, `C-x C-l`: change the case of the region (between point and the mark).
fn case_region(ed: &mut Editor, inv: &Invocation, case: Case) -> Result<(), WireError> {
    let (start, end) = ed.region_bounds(inv.buffer)?;
    let text = recase(&ed.buf(inv.buffer)?.substring(start, end)?, case);
    replace_keeping_point(ed, inv.buffer, start, end, &text)
}

fn horizontal_space(c: char) -> bool {
    c == ' ' || c == '\t'
}

/// The run of spaces and tabs around `pos` on its line, as `(start, end)`.
fn space_around(buf: &Buffer, pos: usize) -> (usize, usize) {
    let (mut start, mut end) = (pos, pos);
    while start > 0 && buf.char_at(start - 1).is_some_and(horizontal_space) {
        start -= 1;
    }
    while buf.char_at(end).is_some_and(horizontal_space) {
        end += 1;
    }
    (start, end)
}

fn refuse_read_only(ed: &Editor, buffer: BufferId) -> Result<(), WireError> {
    if ed.buf(buffer)?.is_read_only() {
        return Err(WireError::new(BAD_INPUT, READ_ONLY));
    }
    Ok(())
}

/// `C-t`: swap the characters around point and move forward over them; at the end of a
/// line, swap the two before point. With a prefix argument N, drag the character before
/// point N characters forward (back for a negative N).
fn transpose_chars(ed: &mut Editor, inv: &Invocation) -> Result<(), WireError> {
    let buffer = inv.buffer;
    let buf = ed.buf(buffer)?;
    let len = buf.len_chars();
    let mut point = buf.point();
    let at_eol = buf.char_at(point).is_none_or(|c| c == '\n');
    if inv.prefix_arg.is_none() && at_eol && point >= 2 {
        point -= 1;
    }
    if point == 0 || point >= len {
        return Err(WireError::new(
            BAD_INPUT,
            "Don't have two things to transpose",
        ));
    }
    let n = inv.prefix_arg.unwrap_or(1);
    let c = buf.substring(point - 1, point)?;
    let to = (point as i64 - 1 + n).clamp(0, len as i64 - 1) as usize;
    ed.edit(buffer, TxnSource::User, None, |rec| {
        rec.delete(point - 1, point)?;
        rec.insert(to, &c)?;
        rec.set_point(to + 1)
    })?;
    Ok(())
}

/// `M-t`: swap the word before (or around) point with the word after it, leaving point
/// after both; the text between them stays.
fn transpose_words(ed: &mut Editor, inv: &Invocation) -> Result<(), WireError> {
    let buffer = inv.buffer;
    let buf = ed.buf(buffer)?;
    let point = buf.point();
    // The word before point, or the one point is in; at the start of the buffer, the first.
    let end1 = word_move(buf, word_move(buf, point, -1), 1);
    let start1 = word_move(buf, end1, -1);
    let end2 = word_move(buf, end1, 1);
    let start2 = word_move(buf, end2, -1);
    if end1 <= start1 || end2 <= start2 || start2 < end1 {
        return Err(WireError::new(
            BAD_INPUT,
            "Don't have two things to transpose",
        ));
    }
    let (one, between, two) = (
        buf.substring(start1, end1)?,
        buf.substring(end1, start2)?,
        buf.substring(start2, end2)?,
    );
    let text = format!("{two}{between}{one}");
    ed.edit(buffer, TxnSource::User, None, |rec| {
        rec.delete(start1, end2)?;
        rec.insert(start1, &text)?;
        rec.set_point(end2)
    })?;
    Ok(())
}

/// `M-;`: with an active region, comment its lines out, or in again when they all are;
/// otherwise go to the current line's comment, adding one at its end if it has none.
fn comment_dwim(ed: &mut Editor, inv: &Invocation) -> Result<(), WireError> {
    let buffer = inv.buffer;
    if let Some(selection) = ed.selection().filter(|s| s.region && s.start < s.end) {
        let buf = ed.buf(buffer)?;
        let first = buf.line_of(selection.start);
        let mut last = buf.line_of(selection.end);
        // A region ending at a line's start does not take in that line.
        if last > first && buf.line_start(last) == selection.end {
            last -= 1;
        }
        return crate::evil::comment::toggle(ed, buffer, first, last);
    }
    let Some(syntax) = ed.comment_syntax(buffer) else {
        ed.set_message(format!(
            "No comment syntax is known for this buffer ({} sets one)",
            crate::evil::comment::SET_COMMENT_SYNTAX
        ));
        return Ok(());
    };
    refuse_read_only(ed, buffer)?;
    let buf = ed.buf(buffer)?;
    let line = buf.line_of(buf.point());
    let (start, end) = (buf.line_start(line), buf.line_end(line));
    let text = buf.substring(start, end)?;
    let opener = syntax.start.trim_end();
    if let Some(at) = text.find(opener) {
        // Past the comment's start and the space after it.
        let mut pos = start + text[..at].chars().count() + opener.chars().count();
        while buf.char_at(pos) == Some(syntax.start.chars().next().unwrap_or(' ')) {
            pos += 1;
        }
        if buf.char_at(pos) == Some(' ') {
            pos += 1;
        }
        return ed.set_point(buffer, pos.min(end));
    }
    let blank = text.trim().is_empty();
    let lead = if blank || text.ends_with(char::is_whitespace) {
        ""
    } else {
        " "
    };
    let opener = if syntax.doubled {
        format!("{0}{0}", syntax.start.trim_end())
    } else {
        syntax.start.trim_end().to_owned()
    };
    let close = if syntax.end.is_empty() {
        String::new()
    } else {
        format!(" {}", syntax.end.trim_start())
    };
    let insert = format!("{lead}{opener} {close}");
    let after = end + lead.chars().count() + opener.chars().count() + 1;
    ed.edit(buffer, TxnSource::User, None, |rec| {
        rec.insert(end, &insert)?;
        rec.set_point(after)
    })?;
    Ok(())
}

// ----- reading one character ----------------------------------------------------------

/// A command waiting for the next character typed (`zap-to-char`'s), as Emacs's
/// `read-char`: the command runs again with the character as its argument.
#[derive(Debug, Clone)]
pub(crate) struct CharWait {
    command: String,
    prefix_arg: Option<i64>,
}

/// The key readers of the command loop: a character read, a query-replace session.
#[derive(Debug, Default)]
pub(crate) struct Readers {
    pub(crate) char_wait: Option<CharWait>,
    pub(crate) replace: Option<crate::replace::Session>,
    /// The answer to "NAME changed on disk; really edit the buffer?" (FILES-0016).
    pub(crate) supersession: Option<crate::auto_revert::Threat>,
}

impl Editor {
    /// Read the next character typed for `command`, which then runs with it as its first
    /// argument and `prefix_arg`. `prompt` goes to the echo area. `C-g` or any key that is
    /// not a character gives up.
    pub(crate) fn read_char_for(&mut self, command: &str, prefix_arg: Option<i64>, prompt: &str) {
        self.readers.char_wait = Some(CharWait {
            command: command.to_owned(),
            prefix_arg,
        });
        self.set_message(prompt.to_owned());
    }

    /// Whether a command waits for a character or a query-replace answer.
    pub fn reading_key(&self) -> bool {
        self.readers.char_wait.is_some()
            || self.readers.replace.is_some()
            || self.readers.supersession.is_some()
    }

    /// Give `chord` to what reads keys, if anything does: a command waiting for a
    /// character, then a query-replace session. `None` when the key is to be looked up as
    /// usual (nothing read it, or it ended the reading and is read again).
    pub(crate) fn readers_key(&mut self, chord: KeyChord) -> Option<KeyOutcome> {
        if let Some(threat) = self.readers.supersession.take() {
            return self.supersession_key(threat, chord);
        }
        if let Some(wait) = self.readers.char_wait.take() {
            if let Some(c) = chord.text() {
                return Some(self.run_command_with_args(
                    &wait.command,
                    wait.prefix_arg,
                    vec![Value::Str(c.to_string())],
                ));
            }
            if chord == KeyChord::ctrl('g') {
                return None;
            }
            self.set_message(format!("{}: not a character", wait.command));
            return Some(KeyOutcome::Ran {
                command: wait.command,
            });
        }
        crate::replace::session_key(self, chord)
    }
}

/// The character argument a command was run again with.
fn char_arg(inv: &Invocation) -> Option<char> {
    match inv.args.first() {
        Some(Value::Str(s)) => s.chars().next(),
        _ => None,
    }
}

/// `M-z`: kill up to and including the Nth next occurrence of a character read (the Nth
/// before point for a negative N).
fn zap_to_char(ed: &mut Editor, inv: &Invocation) -> Result<(), WireError> {
    let Some(target) = char_arg(inv) else {
        ed.read_char_for(&inv.command, inv.prefix_arg, "Zap to char: ");
        return Ok(());
    };
    let buffer = inv.buffer;
    let n = inv.prefix_arg.unwrap_or(1);
    let buf = ed.buf(buffer)?;
    let point = buf.point();
    let len = buf.len_chars();
    let mut found: u64 = 0;
    let end = if n >= 0 {
        let mut at = point;
        loop {
            if at >= len {
                return Err(WireError::new(
                    BAD_INPUT,
                    format!("Search failed: {target}"),
                ));
            }
            if buf.char_at(at) == Some(target) {
                found += 1;
                if found == n.max(1).unsigned_abs() {
                    break at + 1;
                }
            }
            at += 1;
        }
    } else {
        let mut at = point;
        loop {
            if at == 0 {
                return Err(WireError::new(
                    BAD_INPUT,
                    format!("Search failed: {target}"),
                ));
            }
            at -= 1;
            if buf.char_at(at) == Some(target) {
                found += 1;
                if found == n.unsigned_abs() {
                    break at;
                }
            }
        }
    };
    kill_text(ed, buffer, point, end, n < 0)
}

pub(crate) fn install(ed: &mut Editor) {
    use Effect::{Local, Reversible};
    fn n(inv: &Invocation) -> i64 {
        inv.prefix_arg.unwrap_or(1)
    }
    ed.define_command(
        Command::new(
            "forward-word",
            Local,
            "Move point forward over a word (with a prefix argument N, N words; back for a \
             negative N): past what is not a word, then to the word's end.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "M-f")])
        .run(|ed, inv| {
            let to = word_move(ed.buf(inv.buffer)?, ed.buf(inv.buffer)?.point(), n(inv));
            ed.set_point(inv.buffer, to)
        }),
    );
    ed.define_command(
        Command::new(
            "backward-word",
            Local,
            "Move point back to the start of a word (with a prefix argument N, N words).",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "M-b")])
        .run(|ed, inv| {
            let buf = ed.buf(inv.buffer)?;
            let to = word_move(buf, buf.point(), -n(inv));
            ed.set_point(inv.buffer, to)
        }),
    );
    ed.define_command(
        Command::new(
            "kill-word",
            Reversible,
            "Kill to the end of the word after point (with a prefix argument N, N words; back \
             for a negative N). Kills in a row make one entry of the kill ring.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "M-d")])
        .run(|ed, inv| {
            let buf = ed.buf(inv.buffer)?;
            let point = buf.point();
            let to = word_move(buf, point, n(inv));
            kill_text(ed, inv.buffer, point, to, to < point)
        }),
    );
    ed.define_command(
        Command::new(
            "backward-kill-word",
            Reversible,
            "Kill back to the start of the word before point (with a prefix argument N, N \
             words). Kills in a row make one entry of the kill ring.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "M-DEL"), (GLOBAL_LAYER, "C-DEL")])
        .run(|ed, inv| {
            let buf = ed.buf(inv.buffer)?;
            let point = buf.point();
            let to = word_move(buf, point, -n(inv));
            kill_text(ed, inv.buffer, point, to, to < point)
        }),
    );
    ed.define_command(
        Command::new(
            "kill-whole-line",
            Reversible,
            "Kill the line point is on, its line break too (on the last line, the one before \
             it). With a prefix argument N, N lines from it; with 0, its text only; with a \
             negative N, it and the lines before it back to the line break that ends the \
             line N up. Emacs binds it to C-S-backspace; edom binds it to no key.",
            here!(),
        )
        .run(|ed, inv| {
            let buf = ed.buf(inv.buffer)?;
            let line = buf.line_of(buf.point());
            let lines = buf.len_lines();
            let after = |l: usize| {
                if l >= lines {
                    buf.len_chars()
                } else {
                    buf.line_start(l)
                }
            };
            let (start, end, before) = match n(inv) {
                0 => (buf.line_start(line), buf.line_end(line), false),
                n if n > 0 => {
                    let below = line.saturating_add(n as usize);
                    let start = buf.line_start(line);
                    if below >= lines {
                        // Up to the buffer's end: the line break before goes instead.
                        (start.saturating_sub(1), buf.len_chars(), false)
                    } else {
                        (start, after(below), false)
                    }
                }
                n => {
                    let up = n.unsigned_abs() as usize;
                    match line.checked_sub(up) {
                        Some(top) => (buf.line_end(top), buf.line_end(line), true),
                        None => (0, after(line + 1), true),
                    }
                }
            };
            kill_text(ed, inv.buffer, start, end, before)
        }),
    );
    ed.define_command(
        Command::new(
            "evil-delete-backward-word",
            Reversible,
            "Delete the word before point, as C-w does in Vim's insert state. The text goes to \
             the kill ring.",
            here!(),
        )
        .keys(&[(EVIL_INSERT_LAYER, "C-w")])
        .run(|ed, inv| {
            let buf = ed.buf(inv.buffer)?;
            let point = buf.point();
            let mut to = word_move(buf, point, -1);
            // It stops once where the text typed began, as Vim's does.
            if let Some(start) = ed.evil_insert_start(inv.buffer) {
                if to < start && start < point {
                    to = start;
                }
            }
            kill_text(ed, inv.buffer, point, to, true)
        }),
    );
    ed.define_command(
        Command::new(
            "kill-region",
            Reversible,
            "Kill the text between point and the mark (the region), whether or not the region \
             is active. A read-only buffer's text is copied instead.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-w")])
        .run(|ed, inv| {
            let (start, end) = ed.region_bounds(inv.buffer)?;
            kill_text(ed, inv.buffer, start, end, false)?;
            ed.deactivate_mark(inv.buffer);
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "kill-ring-save",
            Local,
            "Copy the text between point and the mark (the region) to the kill ring, and so to \
             the system clipboard, and deactivate the mark.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "M-w")])
        .run(|ed, inv| {
            let (start, end) = ed.region_bounds(inv.buffer)?;
            if ed.kills_refused_in(inv.buffer) {
                ed.deactivate_mark(inv.buffer);
                ed.set_message("A secret is not copied");
                return Ok(());
            }
            let text = ed.buf(inv.buffer)?.substring(start, end)?;
            ed.push_copied(text);
            ed.deactivate_mark(inv.buffer);
            Ok(())
        }),
    );
    for (name, case, key, doc) in [
        (
            "upcase-word",
            Case::Up,
            "M-u",
            "Make the word after point upper case and move over it (with a prefix argument N, \
             N words; the words before point for a negative N, which leaves point).",
        ),
        (
            "downcase-word",
            Case::Down,
            "M-l",
            "Make the word after point lower case and move over it (with a prefix argument N, \
             N words; the words before point for a negative N, which leaves point).",
        ),
        (
            "capitalize-word",
            Case::Capitalize,
            "M-c",
            "Capitalize the word after point (its first letter upper case, the rest lower) and \
             move over it (with a prefix argument N, N words).",
        ),
    ] {
        ed.define_command(
            Command::new(name, Reversible, doc, here!())
                .keys(&[(GLOBAL_LAYER, key)])
                .run(move |ed, inv| case_word(ed, inv, case)),
        );
    }
    for (name, case, key, doc) in [
        (
            "upcase-region",
            Case::Up,
            Some("C-x C-u"),
            "Make the text between point and the mark upper case.",
        ),
        (
            "downcase-region",
            Case::Down,
            Some("C-x C-l"),
            "Make the text between point and the mark lower case.",
        ),
        (
            "capitalize-region",
            Case::Capitalize,
            None,
            "Capitalize the words between point and the mark.",
        ),
    ] {
        let command = Command::new(name, Reversible, doc, here!());
        let command = match key {
            Some(key) => command.keys(&[(GLOBAL_LAYER, key)]),
            None => command,
        };
        ed.define_command(command.run(move |ed, inv| case_region(ed, inv, case)));
    }
    ed.define_command(
        Command::new(
            "transpose-chars",
            Reversible,
            "Swap the characters before and after point and move forward one; at the end of a \
             line, swap the two characters before point. With a prefix argument N, drag the \
             character before point N characters forward.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-t")])
        .run(transpose_chars),
    );
    ed.define_command(
        Command::new(
            "transpose-words",
            Reversible,
            "Swap the word before (or around) point with the word after it and leave point \
             after them; what is between them stays (FOO, BAR becomes BAR, FOO).",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "M-t")])
        .run(transpose_words),
    );
    ed.define_command(
        Command::new(
            "zap-to-char",
            Reversible,
            "Read a character and kill up to and including its next occurrence (with a prefix \
             argument N, the Nth; before point for a negative N).",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "M-z")])
        .run(zap_to_char),
    );
    ed.define_command(
        Command::new(
            "just-one-space",
            Reversible,
            "Delete the spaces and tabs around point, leaving one space (with a prefix argument \
             N, N spaces).",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "M-SPC")])
        .run(|ed, inv| {
            refuse_read_only(ed, inv.buffer)?;
            let buf = ed.buf(inv.buffer)?;
            let (start, end) = space_around(buf, buf.point());
            let spaces = crate::unicode::repeated(' ', usize::try_from(n(inv)).unwrap_or(0))?;
            ed.edit(inv.buffer, TxnSource::User, None, |rec| {
                rec.delete(start, end)?;
                rec.insert(start, &spaces)?;
                rec.set_point(start + spaces.len())
            })?;
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "delete-horizontal-space",
            Reversible,
            "Delete the spaces and tabs around point; with a prefix argument, only those before \
             point.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "M-\\")])
        .run(|ed, inv| {
            refuse_read_only(ed, inv.buffer)?;
            let buf = ed.buf(inv.buffer)?;
            let point = buf.point();
            let (start, end) = space_around(buf, point);
            let end = if inv.prefix_arg.is_some() { point } else { end };
            if start < end {
                ed.edit(inv.buffer, TxnSource::User, None, |rec| {
                    rec.delete(start, end)
                })?;
            }
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "back-to-indentation",
            Local,
            "Move point to the first character on the line that is not a space or a tab.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "M-m")])
        .run(|ed, inv| {
            let buf = ed.buf(inv.buffer)?;
            let line = buf.line_of(buf.point());
            let mut pos = buf.line_start(line);
            while buf.char_at(pos).is_some_and(horizontal_space) {
                pos += 1;
            }
            ed.set_point(inv.buffer, pos)
        }),
    );
    ed.define_command(
        Command::new(
            "forward-paragraph",
            Local,
            "Move point to the end of the paragraph: the blank line after it, or the end of the \
             buffer (with a prefix argument N, N paragraphs; back for a negative N).",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "M-}")])
        .run(|ed, inv| {
            let buf = ed.buf(inv.buffer)?;
            let k = n(inv);
            let to = if k >= 0 {
                motion::emacs_paragraph_forward(buf, buf.point(), k as usize)
            } else {
                motion::emacs_paragraph_backward(buf, buf.point(), k.unsigned_abs() as usize)
            };
            ed.set_point(inv.buffer, to)
        }),
    );
    ed.define_command(
        Command::new(
            "backward-paragraph",
            Local,
            "Move point to the start of the paragraph: the blank line before it, or the start of \
             the buffer (with a prefix argument N, N paragraphs).",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "M-{")])
        .run(|ed, inv| {
            let buf = ed.buf(inv.buffer)?;
            let k = n(inv);
            let to = if k >= 0 {
                motion::emacs_paragraph_backward(buf, buf.point(), k as usize)
            } else {
                motion::emacs_paragraph_forward(buf, buf.point(), k.unsigned_abs() as usize)
            };
            ed.set_point(inv.buffer, to)
        }),
    );
    ed.define_command(
        Command::new(
            "forward-sexp",
            Local,
            "Move point over the next balanced expression: a bracketed group, a string or a \
             symbol (with a prefix argument N, N of them; back for a negative N).",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-M-f")])
        .run(|ed, inv| move_sexps(ed, inv.buffer, n(inv))),
    );
    ed.define_command(
        Command::new(
            "backward-sexp",
            Local,
            "Move point back over the balanced expression before it (with a prefix argument N, \
             N of them).",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-M-b")])
        .run(|ed, inv| move_sexps(ed, inv.buffer, -n(inv))),
    );
    ed.define_command(
        Command::new(
            "open-line",
            Reversible,
            "Insert a newline after point, leaving point before it (with a prefix argument N, \
             N newlines).",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-o")])
        .run(|ed, inv| {
            refuse_read_only(ed, inv.buffer)?;
            let breaks = crate::unicode::repeated('\n', usize::try_from(n(inv)).unwrap_or(0))?;
            ed.edit(inv.buffer, TxnSource::User, None, |rec| {
                let point = rec.buffer().point();
                rec.insert(point, &breaks)?;
                rec.set_point(point)
            })?;
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "comment-dwim",
            Reversible,
            "With an active region, comment its lines out, or in again when every one is \
             commented; otherwise go to the comment on the current line, adding one at its end \
             if it has none.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "M-;")])
        .run(comment_dwim),
    );
}

fn move_sexps(ed: &mut Editor, buffer: BufferId, n: i64) -> Result<(), WireError> {
    let buf = ed.buf(buffer)?;
    let mut pos = buf.point();
    for _ in 0..n.unsigned_abs() {
        let next = if n > 0 {
            sexp_forward(buf, pos)
        } else {
            sexp_backward(buf, pos)
        };
        match next {
            Some(to) => pos = to,
            None => {
                ed.set_point(buffer, pos)?;
                return Err(WireError::new(
                    BAD_INPUT,
                    if n > 0 {
                        "Scan error: no more expressions after point"
                    } else {
                        "Scan error: no more expressions before point"
                    },
                ));
            }
        }
    }
    ed.set_point(buffer, pos)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buf(text: &str) -> Buffer {
        Buffer::with_text(1, text)
    }

    // spec: input/emacs-editing#R30
    #[test]
    fn words_are_letters_and_digits() {
        let b = buf("foo_bar, baz9 qux");
        assert_eq!(word_move(&b, 0, 1), 3);
        assert_eq!(word_move(&b, 3, 1), 7);
        assert_eq!(word_move(&b, 7, 1), 13);
        assert_eq!(word_move(&b, 0, 3), 13);
        assert_eq!(word_move(&b, 13, -1), 9);
        assert_eq!(word_move(&b, 9, -1), 4);
        assert_eq!(word_move(&b, 17, -9), 0);
    }

    // spec: input/emacs-editing#R31, input/emacs-editing#R32, input/emacs-editing#R33
    #[test]
    fn sexps_are_groups_strings_and_symbols() {
        let b = buf("(a (b c)) \"s ) t\" sym");
        assert_eq!(sexp_forward(&b, 0), Some(9));
        assert_eq!(sexp_forward(&b, 9), Some(17));
        assert_eq!(sexp_forward(&b, 17), Some(21));
        assert_eq!(sexp_forward(&b, 21), None);
        assert_eq!(sexp_backward(&b, 21), Some(18));
        assert_eq!(sexp_backward(&b, 18), Some(10));
        assert_eq!(sexp_backward(&b, 10), Some(0));
        assert_eq!(sexp_backward(&b, 0), None);
        assert_eq!(sexp_forward(&b, 3), Some(8));
    }

    // spec: input/emacs-editing#R40, input/emacs-editing#R41
    #[test]
    fn capitalizing_starts_each_word() {
        assert_eq!(recase("hELLO wORLD", Case::Capitalize), "Hello World");
        assert_eq!(recase("ab-cd", Case::Capitalize), "Ab-Cd");
    }
}
