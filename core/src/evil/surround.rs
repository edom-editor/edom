//! Surround: add, change and delete the delimiters around text.
//!
//! The model is evil-surround 1.0.4 with its default settings. `ys{motion}{char}` adds,
//! `cs{old}{new}` changes, `ds{char}` deletes, and `S{char}` surrounds the visual selection.
//! See EV-0012 and EV-0013 in docs/design/decisions/evil.md.

use edom_protocol::{BufferId, Effect, TxnSource};

use crate::command::Command;
use crate::command::Invocation;
use crate::editor::Editor;
use crate::evil::commands::{
    apply_pending, combine, count_of, read_line, resolve_target, run_addon_operator, take_operator,
    Outcome, Span, OPERATOR, VISUAL,
};
use crate::evil::motion::first_non_blank;
use crate::evil::textobj::{a_word, bracketed, quoted, tag_at};
use crate::evil::{CharRead, CharUse, LineUse, Operator, PendingOp, SurroundWith};
use crate::here;
use crate::Buffer;

/// What a character stands for when something is surrounded with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Delimiters {
    Pair(String, String),
    /// `t` and `<`: a tag, read next.
    Tag,
    /// `f`: a function name, read next.
    Function,
}

/// The pair `c` adds: `evil-surround-pairs-alist`. Any other character surrounds with itself.
pub(crate) fn delimiters(c: char) -> Delimiters {
    let (left, right) = match c {
        '(' => ("( ", " )"),
        '[' => ("[ ", " ]"),
        '{' => ("{ ", " }"),
        ')' | 'b' => ("(", ")"),
        ']' => ("[", "]"),
        '}' | 'B' => ("{", "}"),
        '#' => ("#{", "}"),
        '>' => ("<", ">"),
        't' | '<' => return Delimiters::Tag,
        'f' => return Delimiters::Function,
        c => return Delimiters::Pair(c.to_string(), c.to_string()),
    };
    Delimiters::Pair(left.to_owned(), right.to_owned())
}

/// Delimiters around point: the pair is `[outer.0, inner.0)` and `[inner.1, outer.1)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Surrounding {
    pub(crate) outer: (usize, usize),
    pub(crate) inner: (usize, usize),
}

/// The delimiters `c` names around `pos`, found the way the text objects `a{c}` and `i{c}`
/// are. An opening bracket takes the blanks inside the pair along; a closing bracket and
/// the aliases `b` and `B` do not.
pub(crate) fn surrounding(buf: &Buffer, pos: usize, c: char) -> Option<Surrounding> {
    let bracket = |open: char, close: char| {
        let (start, end) = bracketed(buf, pos, open, close, 1, true)?;
        Some(Surrounding {
            outer: (start, end),
            inner: (start + 1, end - 1),
        })
    };
    let mut found = match c {
        '(' | ')' | 'b' => bracket('(', ')')?,
        '[' | ']' => bracket('[', ']')?,
        '{' | '}' | 'B' => bracket('{', '}')?,
        '<' | '>' => bracket('<', '>')?,
        '"' | '\'' | '`' => {
            let (start, end) = quoted(buf, pos, c, false)?;
            Surrounding {
                outer: (start - 1, end + 1),
                inner: (start, end),
            }
        }
        't' => {
            let tag = tag_at(buf, pos)?;
            Surrounding {
                outer: (tag.open_start, tag.close_end),
                inner: (tag.open_end, tag.close_start),
            }
        }
        // A word has nothing to delete: `csw` surrounds it.
        'w' | 'W' => {
            let (mut start, mut end) = a_word(buf, pos, 1, c == 'W')?;
            let blank = |i: usize| buf.char_at(i).is_some_and(char::is_whitespace);
            while start < end && blank(start) {
                start += 1;
            }
            while end > start && blank(end - 1) {
                end -= 1;
            }
            Surrounding {
                outer: (start, end),
                inner: (start, end),
            }
        }
        _ => return None,
    };
    if matches!(c, '(' | '[' | '{') {
        let blank = |i: usize| buf.char_at(i).is_some_and(char::is_whitespace);
        let (mut start, mut end) = found.inner;
        while start < end && blank(start) {
            start += 1;
        }
        while end > start && blank(end - 1) {
            end -= 1;
        }
        found.inner = (start, end);
    }
    Some(found)
}

/// What `c` names around point in `buffer` for `ds` and `cs`: in a LaTeX buffer one of
/// evil-tex's text objects when `c` is one of their keys, else [`surrounding`].
pub(crate) fn surrounding_at(
    ed: &Editor,
    buffer: BufferId,
    c: char,
) -> Result<Option<Surrounding>, edom_protocol::WireError> {
    if let Some(found) = crate::evil::tex_commands::surrounding(ed, buffer, c) {
        return Ok(found);
    }
    let buf = ed.buf(buffer)?;
    Ok(surrounding(buf, buf.point(), c))
}

fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '.' || c == '-'
}

/// The pair for a tag read as `input` (`em`, `div class="x"`). `closed` says the input was
/// ended with `>` and not with `RET`. A tag that replaces another (`cst`) keeps the
/// attributes of the old one, whose opening tag is `old_left`, unless the input was closed.
pub(crate) fn tag_pair(input: &str, closed: bool, old_left: Option<&str>) -> (String, String) {
    let start = input.find(is_name_char).unwrap_or(input.len());
    let rest = &input[start..];
    let name_len = rest.find(|c| !is_name_char(c)).unwrap_or(rest.len());
    let (name, rest) = rest.split_at(name_len);
    let rest = rest.trim_end_matches('>');
    let attributes = old_left
        .filter(|_| !closed)
        .and_then(|left| left.strip_prefix('<'))
        .and_then(|left| {
            let name_len = left.find(|c| !is_name_char(c)).unwrap_or(left.len());
            (name_len > 0).then(|| &left[name_len..])
        });
    (
        format!("<{name}{rest}{}", attributes.unwrap_or(">")),
        format!("</{name}>"),
    )
}

/// The blanks `line` starts with.
fn indent_text(buf: &Buffer, line: usize) -> String {
    let start = buf.line_start(line);
    buf.substring(start, first_non_blank(buf, line))
        .unwrap_or_default()
}

/// Surround `span` with `left` and `right` (`evil-surround-region`).
///
/// - Characters: the pair goes right around them. With `newlines` (`yS`, visual `gS`) the
///   text goes on a line of its own between the two, all three at the indentation of the
///   line the text starts on.
/// - Lines: the pair goes around the first and the last non-blank character. When the lines
///   are several, were selected in visual state, or `newlines` is set, each delimiter goes
///   on a line of its own, at the indentation of the first line.
///
/// Point ends on the opening delimiter.
pub(crate) fn add(
    ed: &mut Editor,
    buffer: BufferId,
    span: Span,
    newlines: bool,
    visual: bool,
    left: &str,
    right: &str,
) -> Outcome {
    let buf = ed.buf(buffer)?;
    let len = buf.len_chars();
    // (where the opening delimiter goes, its text, where the closing one goes, its text)
    let (open_at, open, close_at, close) = match span {
        Span::Chars(start, end) => {
            let (start, end) = (start.min(len), end.min(len));
            if newlines {
                let line = buf.line_of(start);
                let indent = indent_text(buf, line);
                // The opening delimiter goes after the line's indentation, not before it
                // (`ySS` covers the line from its first column).
                let start = start.max(first_non_blank(buf, line)).min(end);
                (
                    start,
                    format!("{}\n{indent}", left.trim_end()),
                    end,
                    format!("\n{indent}{}", right.trim_start()),
                )
            } else {
                (start, left.to_owned(), end, right.to_owned())
            }
        }
        Span::Lines(first, last) => {
            let last = last.min(buf.len_lines() - 1);
            let first = first.min(last);
            let start = first_non_blank(buf, first);
            if newlines || visual || first != last {
                let indent = indent_text(buf, first);
                // The last line of the buffer has no line break after it: the closing
                // delimiter's line gets one, as in evil-surround.
                let end_of_buffer = if last + 1 == buf.len_lines() {
                    "\n"
                } else {
                    ""
                };
                (
                    start,
                    format!("{}\n{indent}", left.trim_end()),
                    buf.line_end(last),
                    format!("\n{indent}{}{end_of_buffer}", right.trim_start()),
                )
            } else {
                let mut end = buf.line_end(last);
                while end > start && buf.char_at(end - 1).is_some_and(char::is_whitespace) {
                    end -= 1;
                }
                (start, left.to_owned(), end, right.to_owned())
            }
        }
    };
    ed.edit(buffer, TxnSource::User, None, |rec| {
        rec.insert(close_at.max(open_at), &close)?;
        rec.insert(open_at, &open)?;
        rec.set_point(open_at)
    })?;
    Ok(())
}

/// `ds`: delete the delimiters `c` names around point. Point ends where the opening one was.
pub(crate) fn delete(ed: &mut Editor, buffer: BufferId, c: char) -> Outcome {
    let Some(found) = surrounding_at(ed, buffer, c)? else {
        ed.set_message(format!("No surrounding {c}"));
        return Ok(());
    };
    ed.edit(buffer, TxnSource::User, None, |rec| {
        rec.delete(found.inner.1, found.outer.1)?;
        rec.delete(found.outer.0, found.inner.0)?;
        rec.set_point(found.outer.0)
    })?;
    Ok(())
}

/// `cs`: replace the delimiters `old` names around point by `left` and `right`, as one edit.
pub(crate) fn change(
    ed: &mut Editor,
    buffer: BufferId,
    old: char,
    left: &str,
    right: &str,
) -> Outcome {
    let Some(found) = surrounding_at(ed, buffer, old)? else {
        ed.set_message(format!("No surrounding {old}"));
        return Ok(());
    };
    ed.edit(buffer, TxnSource::User, None, |rec| {
        rec.delete(found.inner.1, found.outer.1)?;
        rec.insert(found.inner.1, right)?;
        rec.delete(found.outer.0, found.inner.0)?;
        rec.insert(found.outer.0, left)?;
        rec.set_point(found.outer.0)
    })?;
    Ok(())
}

/// Go on with a surround whose delimiters are now known.
pub(crate) fn finish(
    ed: &mut Editor,
    buffer: BufferId,
    with: SurroundWith,
    left: &str,
    right: &str,
) -> Outcome {
    match with {
        SurroundWith::Add {
            span,
            newlines,
            visual,
        } => add(ed, buffer, span, newlines, visual, left, right),
        SurroundWith::Change { old } => change(ed, buffer, old, left, right),
    }
}

/// The tag has been read.
pub(crate) fn with_tag(
    ed: &mut Editor,
    buffer: BufferId,
    with: SurroundWith,
    input: &str,
    closed: bool,
) -> Outcome {
    // A tag that replaces a tag keeps its attributes.
    let old_left = match with {
        SurroundWith::Change { old: 't' } => {
            let buf = ed.buf(buffer)?;
            match surrounding(buf, buf.point(), 't') {
                Some(found) => Some(buf.substring(found.outer.0, found.inner.0)?),
                None => None,
            }
        }
        _ => None,
    };
    let (left, right) = tag_pair(input, closed, old_left.as_deref());
    finish(ed, buffer, with, &left, &right)
}

/// The function name has been read.
pub(crate) fn with_function(
    ed: &mut Editor,
    buffer: BufferId,
    with: SurroundWith,
    name: &str,
) -> Outcome {
    finish(ed, buffer, with, &format!("{name}("), ")")
}

/// Surround with what `c` stands for, reading a tag or a function name first if it asks
/// for one. In a LaTeX buffer evil-tex's characters come first.
fn surround_with(ed: &mut Editor, buffer: BufferId, with: SurroundWith, c: char) -> Outcome {
    if let Some(done) = crate::evil::tex_commands::surround_with(ed, buffer, with, c) {
        return done;
    }
    match delimiters(c) {
        Delimiters::Pair(left, right) => finish(ed, buffer, with, &left, &right),
        Delimiters::Tag => {
            read_line(ed, LineUse::Tag(with));
            Ok(())
        }
        Delimiters::Function => {
            read_line(ed, LineUse::Function(with));
            Ok(())
        }
    }
}

/// The character a surround command was waiting for.
pub(crate) fn char_argument(ed: &mut Editor, buffer: BufferId, what: CharUse, c: char) -> Outcome {
    match what {
        CharUse::SurroundAdd { target, newlines } => {
            let Some((span, visual)) = resolve_target(ed, buffer, target)? else {
                return Ok(());
            };
            let with = SurroundWith::Add {
                span,
                newlines,
                visual,
            };
            surround_with(ed, buffer, with, c)
        }
        CharUse::SurroundDelete => delete(ed, buffer, c),
        CharUse::SurroundChange { old: None } => {
            if surrounding_at(ed, buffer, c)?.is_none() {
                ed.set_message(format!("No surrounding {c}"));
                return Ok(());
            }
            ed.evil.read = Some(CharRead {
                what: CharUse::SurroundChange { old: Some(c) },
                count: None,
            });
            Ok(())
        }
        CharUse::SurroundChange { old: Some(old) } => {
            surround_with(ed, buffer, SurroundWith::Change { old }, c)
        }
        _ => Ok(()),
    }
}

/// `s` and `S` after an operator key: `ys` and `yS` start a surround, typed again (`yss`)
/// they take the current lines, `cs` and `ds` read the pair to change or delete.
fn edit(ed: &mut Editor, inv: &Invocation, newlines: bool) -> Outcome {
    let Some(pending) = take_operator(ed) else {
        return Ok(());
    };
    let count = combine(pending.count, count_of(inv));
    let read = |ed: &mut Editor, what: CharUse| {
        ed.evil.read = Some(CharRead { what, count: None });
        Ok(())
    };
    match pending.op {
        Operator::Yank => {
            ed.evil.op = Some(PendingOp {
                op: Operator::Surround { newlines },
                count,
            });
            ed.evil.keep_op = true;
            ed.evil_sync_layers();
            Ok(())
        }
        // `yss`: the lines as characters, from the start of the first to the end of the
        // last (`evil-surround-line`).
        Operator::Surround { .. } => {
            let buf = ed.buf(inv.buffer)?;
            let pos = buf.point();
            let first = buf.line_of(pos);
            let last = first
                .saturating_add(count.unwrap_or(1) - 1)
                .min(buf.len_lines() - 1);
            let span = Span::Chars(buf.line_start(first), buf.line_end(last));
            apply_pending(ed, inv.buffer, pending, span, pos)
        }
        Operator::Delete if !newlines => read(ed, CharUse::SurroundDelete),
        Operator::Change if !newlines => read(ed, CharUse::SurroundChange { old: None }),
        // `cS` and `dS` do nothing, and no other operator has a surround.
        _ => Ok(()),
    }
}

pub(crate) fn install(ed: &mut Editor) {
    use Effect::Local;

    ed.define_command(
        Command::new(
            "evil-surround-edit",
            Local,
            "After y, d or c: surround, or delete or change what surrounds. ys{motion}{char} \
             puts a pair around what the motion covers, and yss around the line: ( [ { with a \
             space inside, ) ] } b B without, > for angle brackets, # for #{ }, t or < for a tag \
             read up to > or RET, f for a function call, any other character for itself. \
             ds{char} deletes the pair around point and cs{old}{new} replaces it (t is a tag, w \
             a word). The edit is made by evil-char-argument (effect: reversible).",
            here!(),
        )
        .keys(&[(OPERATOR, "s")])
        .run(|ed, inv| edit(ed, inv, false)),
    );
    ed.define_command(
        Command::new(
            "evil-Surround-edit",
            Local,
            "After y: surround what the next motion covers and put the delimiters on lines of \
             their own (yS{motion}{char}, ySS for the line). After d or c it does nothing. The \
             edit is made by evil-char-argument (effect: reversible).",
            here!(),
        )
        .keys(&[(OPERATOR, "S")])
        .run(|ed, inv| edit(ed, inv, true)),
    );
    ed.define_command(
        Command::new(
            "evil-surround-region",
            Local,
            "Read a character and surround the selection with its pair. A linewise selection \
             gets the delimiters on lines of their own. The edit is made by evil-char-argument \
             (effect: reversible).",
            here!(),
        )
        .keys(&[(VISUAL, "S")])
        .run(|ed, inv| run_addon_operator(ed, inv, Operator::Surround { newlines: false })),
    );
    ed.define_command(
        Command::new(
            "evil-Surround-region",
            Local,
            "Read a character and surround the selection with its pair, the delimiters on lines \
             of their own. The edit is made by evil-char-argument (effect: reversible).",
            here!(),
        )
        .keys(&[(VISUAL, "g S")])
        .run(|ed, inv| run_addon_operator(ed, inv, Operator::Surround { newlines: true })),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evil::tests::buffer;

    #[test]
    fn every_listed_character_has_its_pair() {
        let pair = |c| match delimiters(c) {
            Delimiters::Pair(left, right) => (left, right),
            other => panic!("{c}: {other:?}"),
        };
        for (c, left, right) in [
            ('(', "( ", " )"),
            (')', "(", ")"),
            ('b', "(", ")"),
            ('[', "[ ", " ]"),
            (']', "[", "]"),
            ('{', "{ ", " }"),
            ('}', "{", "}"),
            ('B', "{", "}"),
            ('>', "<", ">"),
            ('#', "#{", "}"),
            ('"', "\"", "\""),
            ('*', "*", "*"),
            ('é', "é", "é"),
        ] {
            assert_eq!(pair(c), (left.to_owned(), right.to_owned()), "{c}");
        }
        assert_eq!(delimiters('t'), Delimiters::Tag);
        assert_eq!(delimiters('<'), Delimiters::Tag);
        assert_eq!(delimiters('f'), Delimiters::Function);
    }

    #[test]
    fn tags_are_built_from_what_was_typed() {
        let pair = |input, closed, old| {
            let (left, right) = tag_pair(input, closed, old);
            format!("{left}|{right}")
        };
        assert_eq!(pair("em", true, None), "<em>|</em>");
        assert_eq!(pair("em", false, None), "<em>|</em>");
        assert_eq!(
            pair("div class=\"a\"", true, None),
            "<div class=\"a\">|</div>"
        );
        assert_eq!(pair("h1", true, None), "<h1>|</h1>");
        assert_eq!(pair("", false, None), "<>|</>");
        // RET keeps the attributes of the tag that is replaced, > drops them.
        let old = Some("<a href=\"x\">");
        assert_eq!(pair("b", false, old), "<b href=\"x\">|</b>");
        assert_eq!(pair("b", true, old), "<b>|</b>");
        // What was deleted was not a tag: nothing to keep.
        assert_eq!(pair("b", false, Some("\"")), "<b>|</b>");
    }

    #[test]
    fn surrounding_delimiters_are_found_like_text_objects() {
        let buf = buffer("f( a, [b] ) \"q\" <p id=\"1\">x <b>y</b></p>");
        let parts = |pos, c| {
            surrounding(&buf, pos, c).map(|s| {
                (
                    buf.substring(s.outer.0, s.inner.0).unwrap(),
                    buf.substring(s.inner.0, s.inner.1).unwrap(),
                    buf.substring(s.inner.1, s.outer.1).unwrap(),
                )
            })
        };
        let own = |a: &str, b: &str, c: &str| Some((a.to_owned(), b.to_owned(), c.to_owned()));
        // An opening bracket takes the blanks inside along; the others do not.
        assert_eq!(parts(3, '('), own("( ", "a, [b]", " )"));
        assert_eq!(parts(3, ')'), own("(", " a, [b] ", ")"));
        assert_eq!(parts(3, 'b'), own("(", " a, [b] ", ")"));
        assert_eq!(parts(7, ']'), own("[", "b", "]"));
        assert_eq!(parts(13, '"'), own("\"", "q", "\""));
        assert_eq!(parts(27, 't'), own("<p id=\"1\">", "x <b>y</b>", "</p>"));
        assert_eq!(parts(32, 't'), own("<b>", "y", "</b>"));
        assert_eq!(parts(3, '{'), None);
        assert_eq!(parts(3, '*'), None);
    }
}
