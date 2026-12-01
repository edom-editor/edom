//! Text objects: pure functions from a buffer and a position to a character range.

use crate::buffer::Buffer;
use crate::evil::motion::{char_class, matching_close, matching_open, CharClass};

/// Every text object a key can name. `around` selects the `a` form (`aw`), otherwise the
/// inner form (`iw`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextObject {
    Word {
        big: bool,
        around: bool,
    },
    Quote {
        quote: char,
        around: bool,
    },
    Bracket {
        open: char,
        close: char,
        around: bool,
    },
    /// The block of lines indented like the current one or deeper (evil-indent-plus):
    /// `ii`, with the line above (`iI`), with the lines above and below (`iJ`). The `a`
    /// forms add the blank lines after the block, or else those before it. Linewise.
    Indent {
        above: bool,
        below: bool,
        around: bool,
    },
    /// `ip` and `ap`: the lines up to the next empty line. Linewise.
    Paragraph {
        around: bool,
    },
    /// `it` and `at`: the HTML or XML element around point, without or with its tags.
    Tag {
        around: bool,
    },
    /// evil-tex's objects in LaTeX buffers (`im`, `ae`, `ic`, ...).
    Tex {
        object: crate::evil::tex::TexObject,
        around: bool,
    },
}

impl TextObject {
    /// The range `[start, end)` of the object at `pos`, or `None` if there is none.
    pub fn range(self, buf: &Buffer, pos: usize, count: usize) -> Option<(usize, usize)> {
        match self {
            TextObject::Word { big, around: false } => inner_word(buf, pos, count, big),
            TextObject::Word { big, around: true } => a_word(buf, pos, count, big),
            TextObject::Quote { quote, around } => quoted(buf, pos, quote, around),
            TextObject::Bracket {
                open,
                close,
                around,
            } => bracketed(buf, pos, open, close, count, around),
            TextObject::Indent { .. } | TextObject::Paragraph { .. } => {
                let (first, last) = self.lines(buf, pos, count)?;
                Some((buf.line_start(first), buf.line_end(last)))
            }
            TextObject::Tex { object, around } => {
                let text: Vec<char> = buf.text().chars().collect();
                let obj = object.find(&text, pos)?;
                Some(if around { obj.outer } else { obj.inner })
            }
            TextObject::Tag { around } => {
                let tag = tag_at(buf, pos)?;
                Some(if around {
                    (tag.open_start, tag.close_end)
                } else {
                    (tag.open_end, tag.close_start)
                })
            }
        }
    }

    /// For an object made of whole lines, the lines `first..=last` it covers at `pos`.
    /// `None` for the other objects, and when there is no such object at `pos`.
    pub fn lines(self, buf: &Buffer, pos: usize, count: usize) -> Option<(usize, usize)> {
        match self {
            TextObject::Indent {
                above,
                below,
                around,
            } => indent_lines(buf, pos, above, below, around),
            TextObject::Paragraph { around } => Some(paragraph_lines(buf, pos, count, around)),
            _ => None,
        }
    }

    /// Whether the object is made of whole lines.
    pub fn is_linewise(self) -> bool {
        matches!(
            self,
            TextObject::Indent { .. } | TextObject::Paragraph { .. }
        )
    }
}

/// The width of the blanks a line starts with, and whether the line has nothing else. A tab
/// goes to the next multiple of eight, as in Emacs with the default `tab-width`.
fn indentation(buf: &Buffer, line: usize) -> (usize, bool) {
    let mut column = 0;
    for c in buf.rope().line(line).chars() {
        match c {
            '\n' => break,
            '\t' => column = (column / 8 + 1) * 8,
            c if c.is_whitespace() => column += 1,
            _ => return (column, false),
        }
    }
    (column, true)
}

/// The indent objects of evil-indent-plus, as lines `first..=last`.
///
/// The block is the lines around `pos` that are indented at least like its line, blank
/// lines included, from the first line indented exactly like it to the last line that is not
/// blank. `above` adds the first line above that is indented less, `below` the first such
/// line below. `around` adds the blank lines after all that, or, if there are none, the blank
/// lines before. The empty line after a final line break is not a line here.
pub fn indent_lines(
    buf: &Buffer,
    pos: usize,
    above: bool,
    below: bool,
    around: bool,
) -> Option<(usize, usize)> {
    let lines = buf.len_lines();
    let last = if lines > 1 && buf.line_start(lines - 1) == buf.len_chars() {
        lines - 2
    } else {
        lines - 1
    };
    let current = buf.line_of(pos).min(last);
    let base = indentation(buf, current).0;
    let blank = |line: usize| indentation(buf, line).1;
    let at_least = |line: usize| {
        let (column, blank) = indentation(buf, line);
        blank || column >= base
    };
    let deeper = |line: usize| {
        let (column, blank) = indentation(buf, line);
        blank || column > base
    };

    let mut first = current;
    while first > 0 && at_least(first - 1) {
        first -= 1;
    }
    while first < last && deeper(first) {
        first += 1;
    }
    let mut end = current;
    while end < last && at_least(end + 1) {
        end += 1;
    }
    while end > 0 && blank(end) {
        end -= 1;
    }
    if above {
        while first > 0 && at_least(first) {
            first -= 1;
        }
    }
    if below {
        while end < last && at_least(end) {
            end += 1;
        }
    }
    if first > end {
        return None;
    }
    if around {
        let mut after = end;
        while after < last && blank(after + 1) {
            after += 1;
        }
        if after == end {
            while first > 0 && blank(first - 1) {
                first -= 1;
            }
        }
        end = after;
    }
    Some((first, end))
}

/// `ip` and `ap`, as lines `first..=last`. A paragraph is a run of lines that are not empty;
/// a run of empty lines counts as one too. `ap` adds the empty lines after the paragraph, or,
/// when none follow, those before it; on empty lines it adds the paragraph after them. Each
/// further count adds the next run (`ip`) or the next paragraph with its empty lines (`ap`).
pub fn paragraph_lines(buf: &Buffer, pos: usize, count: usize, around: bool) -> (usize, usize) {
    let last = buf.len_lines() - 1;
    let empty = |line: usize| buf.line_start(line) == buf.line_end(line);
    let run_end = |line: usize| {
        let kind = empty(line);
        let mut end = line;
        while end < last && empty(end + 1) == kind {
            end += 1;
        }
        end
    };
    let current = buf.line_of(pos);
    let kind = empty(current);
    let mut first = current;
    while first > 0 && empty(first - 1) == kind {
        first -= 1;
    }
    let mut end = run_end(current);
    if !around {
        for _ in 1..count.max(1) {
            if end >= last {
                break;
            }
            end = run_end(end + 1);
        }
        return (first, end);
    }
    if end < last {
        end = run_end(end + 1);
    } else if !kind {
        while first > 0 && empty(first - 1) {
            first -= 1;
        }
    }
    // Stop once the buffer's last paragraph is reached: a count's time is bounded by the
    // buffer, not by the count (spec/input/evil.md#R91).
    for _ in 1..count.max(1) {
        if end >= last {
            break;
        }
        for _ in 0..2 {
            if end < last {
                end = run_end(end + 1);
            }
        }
    }
    (first, end)
}

/// An element: `<name ...>` is `[open_start, open_end)` and `</name>` is
/// `[close_start, close_end)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tag {
    pub open_start: usize,
    pub open_end: usize,
    pub close_start: usize,
    pub close_end: usize,
}

/// How far on either side of point an element is looked for. A key in a large buffer
/// costs a bounded amount, and an element whose tags are further apart than this is not
/// found.
const TAG_WINDOW: usize = 20_000;
/// How many steps a search may take inside that window before it gives up: text full of
/// opening tags that are never closed would otherwise be walked once per tag.
const TAG_STEPS: usize = 400_000;

fn is_tag_name(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ':')
}

/// The opening tag that starts at `at`: its name and the position after its `>`. `None` for
/// closing tags, comments, declarations and tags that close themselves (`<br/>`).
fn opening_tag<'a>(text: &'a [char], at: usize, steps: &mut usize) -> Option<(&'a [char], usize)> {
    if text.get(at) != Some(&'<') || !text.get(at + 1).is_some_and(|c| c.is_alphanumeric()) {
        return None;
    }
    let mut i = at + 1;
    while text.get(i).is_some_and(|c| is_tag_name(*c)) {
        i += 1;
    }
    let name = &text[at + 1..i];
    // Attributes: a `>` inside a quoted value does not end the tag.
    let mut quote = None;
    let mut before = None;
    loop {
        *steps = steps.checked_sub(1)?;
        let c = *text.get(i)?;
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == '<' => return None,
            None if c == '>' => {
                return (before != Some('/')).then_some((name, i + 1));
            }
            None => {}
        }
        before = Some(c);
        i += 1;
    }
}

/// Whether `</name>` starts at `at`, and where it ends.
fn closing_tag(text: &[char], at: usize, name: &[char]) -> Option<usize> {
    if text.get(at) != Some(&'<') || text.get(at + 1) != Some(&'/') {
        return None;
    }
    let mut i = at + 2;
    if !text.get(i..)?.starts_with(name) {
        return None;
    }
    i += name.len();
    while text.get(i).is_some_and(|c| c.is_whitespace()) {
        i += 1;
    }
    (text.get(i) == Some(&'>')).then_some(i + 1)
}

/// The closing tag for an element `name` whose opening tag ends at `from`: start and end.
fn closing_of(
    text: &[char],
    from: usize,
    name: &[char],
    steps: &mut usize,
) -> Option<(usize, usize)> {
    let mut depth = 0usize;
    let mut i = from;
    loop {
        *steps = steps.checked_sub(1)?;
        if *text.get(i)? == '<' {
            if let Some(end) = closing_tag(text, i, name) {
                if depth == 0 {
                    return Some((i, end));
                }
                depth -= 1;
                i = end;
                continue;
            }
            if let Some((inner, end)) = opening_tag(text, i, steps) {
                if inner == name {
                    depth += 1;
                }
                i = end;
                continue;
            }
        }
        i += 1;
    }
}

/// The innermost element whose tags or content contain `pos`. Tags are matched by name;
/// what looks like a tag inside a comment or a script counts like any other.
pub fn tag_at(buf: &Buffer, pos: usize) -> Option<Tag> {
    let len = buf.len_chars();
    let pos = pos.min(len.checked_sub(1)?);
    let from = pos.saturating_sub(TAG_WINDOW);
    let to = pos.saturating_add(TAG_WINDOW).min(len);
    let text: Vec<char> = buf.rope().slice(from..to).chars().collect();
    let target = pos - from;
    let mut steps = TAG_STEPS;
    let mut at = target;
    loop {
        steps = steps.checked_sub(1)?;
        if let Some((name, open_end)) = opening_tag(&text, at, &mut steps) {
            if let Some((close_start, close_end)) = closing_of(&text, open_end, name, &mut steps) {
                if close_end > target {
                    return Some(Tag {
                        open_start: from + at,
                        open_end: from + open_end,
                        close_start: from + close_start,
                        close_end: from + close_end,
                    });
                }
            }
        }
        at = at.checked_sub(1)?;
    }
}

/// The line of `pos` as `(start, end, pos clamped onto a character)`. `None` for an empty line.
fn line_at(buf: &Buffer, pos: usize) -> Option<(usize, usize, usize)> {
    let line = buf.line_of(pos);
    let (start, end) = (buf.line_start(line), buf.line_end(line));
    (start < end).then(|| (start, end, pos.clamp(start, end - 1)))
}

fn class(buf: &Buffer, pos: usize, big: bool) -> Option<CharClass> {
    buf.char_at(pos).map(|c| char_class(c, big))
}

/// The end of the run of one character class starting at `pos`, within `end`.
fn run_end(buf: &Buffer, pos: usize, end: usize, big: bool) -> usize {
    let first = class(buf, pos, big);
    let mut i = pos;
    while i < end && class(buf, i, big) == first {
        i += 1;
    }
    i
}

fn run_start(buf: &Buffer, pos: usize, start: usize, big: bool) -> usize {
    let first = class(buf, pos, big);
    let mut i = pos;
    while i > start && class(buf, i - 1, big) == first {
        i -= 1;
    }
    i
}

/// `iw`: the run of word characters, punctuation or blanks at `pos`. Each further count adds
/// the next run. Stays on the line.
pub fn inner_word(buf: &Buffer, pos: usize, count: usize, big: bool) -> Option<(usize, usize)> {
    let (line_start, line_end, pos) = line_at(buf, pos)?;
    let start = run_start(buf, pos, line_start, big);
    let mut end = run_end(buf, pos, line_end, big);
    for _ in 1..count.max(1) {
        if end >= line_end {
            break;
        }
        end = run_end(buf, end, line_end, big);
    }
    Some((start, end))
}

/// `aw`: a word with the blanks after it, or before it when none follow. On blanks: the
/// blanks and the word after them. Stays on the line.
pub fn a_word(buf: &Buffer, pos: usize, count: usize, big: bool) -> Option<(usize, usize)> {
    let (line_start, line_end, pos) = line_at(buf, pos)?;
    let blank = |i: usize| class(buf, i, big) == Some(CharClass::Blank);
    let mut start = run_start(buf, pos, line_start, big);
    let mut end = run_end(buf, pos, line_end, big);
    let mut trailing = false;
    if blank(pos) {
        if end < line_end {
            end = run_end(buf, end, line_end, big);
        }
    } else if end < line_end && blank(end) {
        end = run_end(buf, end, line_end, big);
        trailing = true;
    }
    for _ in 1..count.max(1) {
        if end >= line_end {
            break;
        }
        // One more word, with its blanks on the side they have been taken from so far.
        let leading = blank(end);
        end = run_end(buf, end, line_end, big);
        if end < line_end && (leading || (trailing && blank(end))) {
            end = run_end(buf, end, line_end, big);
        }
    }
    if !blank(pos) && !trailing && start > line_start && blank(start - 1) {
        start = run_start(buf, start - 1, line_start, big);
    }
    Some((start, end))
}

/// `i"` and `a"`: the quoted string on the line that contains `pos`, or else the next one.
/// Quotes pair up from the start of the line; a backslash escapes the next character.
pub fn quoted(buf: &Buffer, pos: usize, quote: char, around: bool) -> Option<(usize, usize)> {
    let line = buf.line_of(pos);
    let (line_start, line_end) = (buf.line_start(line), buf.line_end(line));
    let mut open = None;
    let mut i = line_start;
    let (open, close) = loop {
        if i >= line_end {
            return None;
        }
        let c = buf.char_at(i)?;
        if c == '\\' {
            i += 2;
            continue;
        }
        if c == quote {
            match open {
                None => open = Some(i),
                Some(start) if i >= pos => break (start, i),
                Some(_) => open = None,
            }
        }
        i += 1;
    };
    if !around {
        return Some((open + 1, close));
    }
    let blank = |i: usize| matches!(buf.char_at(i), Some(' ' | '\t'));
    let (mut start, mut end) = (open, close + 1);
    if end < line_end && blank(end) {
        while end < line_end && blank(end) {
            end += 1;
        }
    } else {
        while start > line_start && blank(start - 1) {
            start -= 1;
        }
    }
    Some((start, end))
}

/// `i(` and `a(` (and the other bracket pairs): the `count`th pair enclosing `pos`. Brackets
/// in strings and comments are counted like any other.
pub fn bracketed(
    buf: &Buffer,
    pos: usize,
    open: char,
    close: char,
    count: usize,
    around: bool,
) -> Option<(usize, usize)> {
    let mut start = if buf.char_at(pos) == Some(open) {
        pos
    } else {
        matching_open(buf, pos, open, close)?
    };
    for _ in 1..count.max(1) {
        start = matching_open(buf, start, open, close)?;
    }
    let end = matching_close(buf, start, open, close)?;
    Some(if around {
        (start, end + 1)
    } else {
        (start + 1, end)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evil::tests::buffer;

    fn text(buf: &Buffer, range: Option<(usize, usize)>) -> Option<String> {
        range.map(|(start, end)| buf.substring(start, end).unwrap())
    }

    #[test]
    fn inner_word_is_one_run() {
        let buf = buffer("foo.bar  baz\n\nx");
        let iw = |pos, count| text(&buf, inner_word(&buf, pos, count, false));
        assert_eq!(iw(1, 1).as_deref(), Some("foo"));
        assert_eq!(iw(3, 1).as_deref(), Some("."));
        assert_eq!(iw(7, 1).as_deref(), Some("  "));
        assert_eq!(iw(0, 3).as_deref(), Some("foo.bar"));
        assert_eq!(iw(9, 9).as_deref(), Some("baz"));
        // At the end of the line the last character is used.
        assert_eq!(iw(12, 1).as_deref(), Some("baz"));
        assert_eq!(iw(13, 1), None);
        assert_eq!(
            text(&buf, inner_word(&buf, 1, 1, true)).as_deref(),
            Some("foo.bar")
        );
    }

    #[test]
    fn a_word_takes_blanks_from_one_side() {
        let buf = buffer("one two  three");
        let aw = |pos, count| text(&buf, a_word(&buf, pos, count, false));
        assert_eq!(aw(0, 1).as_deref(), Some("one "));
        assert_eq!(aw(5, 1).as_deref(), Some("two  "));
        // No blanks after the last word: take the ones before it.
        assert_eq!(aw(10, 1).as_deref(), Some("  three"));
        // On blanks: the blanks and the next word.
        assert_eq!(aw(3, 1).as_deref(), Some(" two"));
        assert_eq!(aw(0, 2).as_deref(), Some("one two  "));
        assert_eq!(aw(0, 9).as_deref(), Some("one two  three"));
        assert_eq!(text(&buffer("x"), a_word(&buffer("x"), 0, 1, false)), {
            Some("x".to_owned())
        });
        assert_eq!(a_word(&buffer(""), 0, 1, false), None);
    }

    #[test]
    fn quotes_pair_up_from_the_line_start() {
        let buf = buffer(r#"say "hi \" there" and "bye" now"#);
        let q = |pos, around| text(&buf, quoted(&buf, pos, '"', around));
        assert_eq!(q(6, false).as_deref(), Some(r#"hi \" there"#));
        assert_eq!(q(6, true).as_deref(), Some(r#""hi \" there" "#));
        // Before any string: the first one. Between two: the next one.
        assert_eq!(q(0, false).as_deref(), Some(r#"hi \" there"#));
        assert_eq!(q(19, false).as_deref(), Some("bye"));
        assert_eq!(q(29, false), None);
        assert_eq!(quoted(&buf, 6, '\'', false), None);
        let end = buffer("x 'y'");
        assert_eq!(
            text(&end, quoted(&end, 3, '\'', true)).as_deref(),
            Some(" 'y'")
        );
    }

    #[test]
    fn brackets_nest_and_span_lines() {
        let buf = buffer("f(a, (b\n c), d)");
        let b = |pos, count, around| text(&buf, bracketed(&buf, pos, '(', ')', count, around));
        assert_eq!(b(6, 1, false).as_deref(), Some("b\n c"));
        assert_eq!(b(6, 1, true).as_deref(), Some("(b\n c)"));
        assert_eq!(b(6, 2, false).as_deref(), Some("a, (b\n c), d"));
        assert_eq!(b(6, 3, false), None);
        // On the brackets themselves.
        assert_eq!(b(5, 1, false).as_deref(), Some("b\n c"));
        assert_eq!(b(10, 1, false).as_deref(), Some("b\n c"));
        assert_eq!(b(0, 1, false), None);
        assert_eq!(bracketed(&buf, 3, '[', ']', 1, false), None);
    }
}
