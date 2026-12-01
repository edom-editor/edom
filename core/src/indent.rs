//! Indentation by mode: `indent-region`, evil's `=` operator, and the indentation a new
//! line gets from `RET`, `o` and `O` (decision 0044). A mode with an indent function says
//! how far in each line goes; one without leaves lines as they are. Typst (and so helia's
//! `.hel` entries) is the first: [`typst_line_indents`].
//!
//! **Typst.** Each line goes in two blanks per bracket left open by the lines before it,
//! and a line that starts with closing brackets goes in as far as the depth after them.
//! Only real brackets count: in code, `(`, `[` and `{`; in markup, the `[` and `]` of
//! content blocks, never a parenthesis of prose. `#name(...)[...]` chains, `#let` and the
//! other keyword lines are code. A line that starts inside raw text, a string, a block
//! comment or math is left as it is. In markup, a list item (`- `, `+ `, `/ `, `1. `) keeps
//! an indentation deeper than the depth (a nested item), and a line continuing an item that
//! is indented at all goes in to the item's text; one that is not stays at the depth.

use edom_protocol::{BufferId, Effect, TxnSource, WireError};

use crate::command::Command;
use crate::command::Invocation;
use crate::editor::Editor;
use crate::here;

/// One open bracket, or a `#let`-style line of code, while reading Typst.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Frame {
    Paren,
    Brace,
    /// `[...]`: markup.
    Content,
    /// `#let ...` and the like: code to the end of the line. Not a bracket.
    CodeLine,
}

impl Frame {
    fn closer(self) -> Option<char> {
        match self {
            Frame::Paren => Some(')'),
            Frame::Brace => Some('}'),
            Frame::Content => Some(']'),
            Frame::CodeLine => None,
        }
    }
}

/// Something that may run over lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token {
    /// Raw text opened by this many backticks.
    Raw(usize),
    Str,
    Comment,
    Math,
}

/// An open frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Open {
    frame: Frame,
    /// It continues a `#name` chain when it closes.
    chain: bool,
    /// It sets the indentation of the lines inside it: a code bracket, or a content
    /// block whose `[` ends its line (one opened in the middle of prose, as a link's text,
    /// does not).
    counts: bool,
    /// The indentation of the line it was opened on.
    indent: usize,
}

/// The state of a reader of Typst at some place.
#[derive(Debug, Clone, Default)]
struct Reader {
    /// Open frames, innermost last.
    stack: Vec<Open>,
    /// The indentation of the line being read: what a frame opened on it records.
    line_indent: usize,
    token: Option<Token>,
    /// After `#name` or a closed frame of its chain: `(`, `[` or `.name` continue it.
    chain: bool,
}

const KEYWORDS: [&str; 12] = [
    "let", "set", "show", "import", "include", "if", "for", "while", "context", "return", "break",
    "continue",
];

impl Reader {
    fn markup(&self) -> bool {
        matches!(
            self.stack.last(),
            None | Some(Open {
                frame: Frame::Content,
                ..
            })
        )
    }

    /// The indentation of the lines inside the frames open now: two more than the line
    /// that opened the innermost one that counts, else none.
    fn inside(&self) -> usize {
        self.stack
            .iter()
            .rev()
            .find(|o| o.counts)
            .map_or(0, |o| o.indent + 2)
    }

    /// The indentation of a line starting with `rest` (without its blanks): that of the
    /// line which opened the frame its first closing bracket closes, or [`Reader::inside`].
    fn indent_for(&self, rest: &[char]) -> usize {
        let Some(c) = rest.first().filter(|c| matches!(c, ')' | ']' | '}')) else {
            return self.inside();
        };
        self.stack
            .iter()
            .rev()
            .find(|o| o.frame != Frame::CodeLine)
            .filter(|o| o.frame.closer() == Some(*c))
            .map_or_else(|| self.inside(), |o| o.indent)
    }

    /// Open `frame` at `i` of `line`.
    fn push(&mut self, frame: Frame, chain: bool, line: &[char], i: usize) {
        let counts = match frame {
            Frame::Paren | Frame::Brace => true,
            Frame::Content => line[i..].iter().all(|c| *c == ' ' || *c == '\t'),
            Frame::CodeLine => false,
        };
        self.stack.push(Open {
            frame,
            chain,
            counts,
            indent: self.line_indent,
        });
        self.chain = false;
    }

    /// Close `c` if it closes the innermost frame (a code line closes first).
    fn close(&mut self, c: char) -> bool {
        while matches!(self.stack.last(), Some(o) if o.frame == Frame::CodeLine) {
            self.stack.pop();
        }
        match self.stack.last() {
            Some(o) if o.frame.closer() == Some(c) => {
                self.chain = o.chain;
                self.stack.pop();
                true
            }
            _ => false,
        }
    }

    /// Read on through a token that runs over lines, from `i`; the place after it, or the
    /// end of the line with the token still open.
    fn in_token(&mut self, line: &[char], mut i: usize) -> usize {
        match self.token {
            Some(Token::Raw(n)) => {
                while i < line.len() {
                    if line[i] == '`' {
                        let m = line[i..].iter().take_while(|c| **c == '`').count();
                        if m >= n {
                            self.token = None;
                            return i + m;
                        }
                        i += m;
                    } else {
                        i += 1;
                    }
                }
                line.len()
            }
            Some(Token::Str) => {
                while i < line.len() {
                    match line[i] {
                        '\\' => i += 2,
                        '"' => {
                            self.token = None;
                            return i + 1;
                        }
                        _ => i += 1,
                    }
                }
                line.len()
            }
            Some(Token::Comment) => {
                while i + 1 < line.len() {
                    if line[i] == '*' && line[i + 1] == '/' {
                        self.token = None;
                        return i + 2;
                    }
                    i += 1;
                }
                line.len()
            }
            Some(Token::Math) => {
                while i < line.len() {
                    match line[i] {
                        '\\' => i += 2,
                        '"' => {
                            // A string in math: read it here; it does not run over lines.
                            i += 1;
                            while i < line.len() && line[i] != '"' {
                                i += if line[i] == '\\' { 2 } else { 1 };
                            }
                            i += 1;
                        }
                        '$' => {
                            self.token = None;
                            return i + 1;
                        }
                        _ => i += 1,
                    }
                }
                line.len()
            }
            None => i,
        }
    }

    /// Start raw text at `i` (its first backtick); the place after it, or the end of the
    /// line with it still open.
    fn raw(&mut self, line: &[char], i: usize) -> usize {
        let n = line[i..].iter().take_while(|c| **c == '`').count();
        if n == 2 {
            return i + 2;
        }
        self.token = Some(Token::Raw(n));
        self.in_token(line, i + n)
    }

    /// Read one line (without its newline).
    fn line(&mut self, line: &[char]) {
        let mut i = self.in_token(line, 0);
        while i < line.len() {
            if self.token.is_some() {
                i = self.in_token(line, i);
                continue;
            }
            let c = line[i];
            let next = line.get(i + 1).copied();
            if self.chain {
                self.chain = false;
                match c {
                    '(' => {
                        self.push(Frame::Paren, true, line, i + 1);
                        i += 1;
                        continue;
                    }
                    '[' => {
                        self.push(Frame::Content, true, line, i + 1);
                        i += 1;
                        continue;
                    }
                    '.' if next.is_some_and(is_ident_start) => {
                        i = ident_end(line, i + 1);
                        self.chain = true;
                        continue;
                    }
                    _ => {}
                }
            }
            if self.markup() {
                match c {
                    '\\' => i += 2,
                    '`' => i = self.raw(line, i),
                    '$' => {
                        self.token = Some(Token::Math);
                        i = self.in_token(line, i + 1);
                    }
                    '/' if next == Some('/') && (i == 0 || line[i - 1] != ':') => {
                        i = line.len();
                    }
                    '/' if next == Some('*') => {
                        self.token = Some(Token::Comment);
                        i = self.in_token(line, i + 2);
                    }
                    '[' => {
                        self.push(Frame::Content, false, line, i + 1);
                        i += 1;
                    }
                    ']' => {
                        self.close(']');
                        i += 1;
                    }
                    '#' => match next {
                        Some('(') => {
                            self.push(Frame::Paren, true, line, i + 2);
                            i += 2;
                        }
                        Some('[') => {
                            self.push(Frame::Content, true, line, i + 2);
                            i += 2;
                        }
                        Some('{') => {
                            self.push(Frame::Brace, false, line, i + 2);
                            i += 2;
                        }
                        Some(n) if is_ident_start(n) => {
                            let end = ident_end(line, i + 1);
                            let word: String = line[i + 1..end].iter().collect();
                            if KEYWORDS.contains(&word.as_str()) {
                                self.push(Frame::CodeLine, false, line, i);
                            } else {
                                self.chain = true;
                            }
                            i = end;
                        }
                        _ => i += 1,
                    },
                    _ => i += 1,
                }
                continue;
            }
            // Code.
            match c {
                '"' => {
                    self.token = Some(Token::Str);
                    i = self.in_token(line, i + 1);
                }
                '`' => i = self.raw(line, i),
                '$' => {
                    self.token = Some(Token::Math);
                    i = self.in_token(line, i + 1);
                }
                '/' if next == Some('/') => i = line.len(),
                '/' if next == Some('*') => {
                    self.token = Some(Token::Comment);
                    i = self.in_token(line, i + 2);
                }
                '(' => {
                    self.push(Frame::Paren, false, line, i + 1);
                    i += 1;
                }
                '{' => {
                    self.push(Frame::Brace, false, line, i + 1);
                    i += 1;
                }
                '[' => {
                    self.push(Frame::Content, false, line, i + 1);
                    i += 1;
                }
                ')' | ']' | '}' => {
                    self.close(c);
                    i += 1;
                }
                _ => i += 1,
            }
        }
        self.chain = false;
        // A line of code ends with its line.
        if self.token.is_none() || self.token == Some(Token::Str) {
            while matches!(self.stack.last(), Some(o) if o.frame == Frame::CodeLine) {
                self.stack.pop();
            }
        }
    }
}

fn is_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_'
}

fn ident_end(line: &[char], mut i: usize) -> usize {
    while i < line.len() && (line[i].is_alphanumeric() || line[i] == '_' || line[i] == '-') {
        i += 1;
    }
    // A name does not end with `-` (`#x-` is `#x` then text).
    while i > 0 && line[i - 1] == '-' {
        i -= 1;
    }
    i
}

/// The width of a list item's marker and the blank after it at the start of `rest`.
fn item_marker(rest: &[char]) -> Option<usize> {
    let digits = rest.iter().take_while(|c| c.is_ascii_digit()).count();
    let n = match (digits, rest.first()) {
        (0, Some('-' | '+' | '/')) => 1,
        (1..=9, _) if rest.get(digits) == Some(&'.') => digits + 1,
        _ => return None,
    };
    let blanks = rest[n..].iter().take_while(|c| **c == ' ').count();
    (blanks > 0).then_some(n + blanks)
}

/// How far in each line of `text` (a Typst document) goes, in columns; `None` for a line
/// that starts inside raw text, a string, a block comment or math, which is left alone.
/// A blank line gets 0.
pub fn typst_line_indents(text: &str) -> Vec<Option<usize>> {
    let mut reader = Reader::default();
    let mut out = Vec::new();
    // The list item being continued: the indentation of the lines around it and the
    // column of its text. Blank lines and lines left alone do not end it (an item may
    // have several paragraphs).
    let mut item: Option<(usize, usize)> = None;
    for line in text.split('\n') {
        let chars: Vec<char> = line.chars().collect();
        let blanks = chars
            .iter()
            .take_while(|c| **c == ' ' || **c == '\t')
            .count();
        let rest = &chars[blanks..];
        let indent = if reader.token.is_some() {
            out.push(None);
            blanks
        } else if rest.is_empty() {
            out.push(Some(0));
            0
        } else {
            let base = reader.indent_for(rest);
            let indent = if reader.markup() {
                match item_marker(rest) {
                    Some(width) => {
                        let indent = blanks.max(base);
                        item = Some((base, indent + width));
                        indent
                    }
                    None => match item {
                        Some((b, col)) if b == base && blanks > base => col,
                        _ => {
                            item = None;
                            base
                        }
                    },
                }
            } else {
                base
            };
            out.push(Some(indent));
            indent
        };
        reader.line_indent = indent;
        reader.line(&chars);
    }
    out
}

impl Editor {
    /// How far in each line of `buffer` goes by its mode's indent function, or `None` when
    /// its mode has none.
    fn line_indents(&self, buffer: BufferId) -> Option<Vec<Option<usize>>> {
        match self.buffer_language(buffer)? {
            edom_syntax::Language::Typst => Some(typst_line_indents(&self.buffer(buffer)?.text())),
            _ => None,
        }
    }

    /// Whether `buffer`'s mode has an indent function.
    pub fn has_indent_function(&self, buffer: BufferId) -> bool {
        self.buffer_language(buffer) == Some(edom_syntax::Language::Typst)
    }

    /// Indent lines `first..=last` of `buffer` by its mode, as one transaction; point stays
    /// on its text. Says so and changes nothing when the mode has no indent function.
    pub fn indent_lines(
        &mut self,
        buffer: BufferId,
        first: usize,
        last: usize,
    ) -> Result<(), WireError> {
        self.indent_lines_as(buffer, first, last, false)
    }

    /// [`Editor::indent_lines`]; with `fresh`, a blank line is indented too (a new line
    /// about to be typed on), where otherwise it is left empty.
    fn indent_lines_as(
        &mut self,
        buffer: BufferId,
        first: usize,
        last: usize,
        fresh: bool,
    ) -> Result<(), WireError> {
        let Some(indents) = self.line_indents(buffer) else {
            self.set_message("No indent function for this buffer's mode");
            return Ok(());
        };
        let buf = self.buf(buffer)?;
        let last = last.min(buf.len_lines() - 1);
        let point = buf.point();
        // Each change: line start, blanks to replace, new indentation.
        let mut changes: Vec<(usize, usize, usize)> = Vec::new();
        for line in first..=last {
            let Some(Some(want)) = indents.get(line).copied() else {
                continue;
            };
            let start = buf.line_start(line);
            let end = buf.line_end(line);
            let text: String = buf.rope().slice(start..end).chars().collect();
            let blanks = text.chars().take_while(|c| *c == ' ' || *c == '\t').count();
            let blank_line = blanks == text.chars().count();
            let want = if blank_line && !fresh {
                0
            } else if blank_line {
                // The indentation a line with nothing on it gets: as if it held text.
                let mut probe: String = buf.text();
                let at = probe
                    .char_indices()
                    .nth(start)
                    .map_or(probe.len(), |(b, _)| b);
                probe.insert(at, 'x');
                typst_line_indents(&probe)
                    .get(line)
                    .copied()
                    .flatten()
                    .unwrap_or(0)
            } else {
                want
            };
            if text.chars().take(blanks).all(|c| c == ' ') && blanks == want {
                continue;
            }
            changes.push((start, blanks, want));
        }
        if changes.is_empty() {
            return Ok(());
        }
        // Point's new place: on the same text, or after the indentation if it was in it.
        let mut shift: isize = 0;
        let mut at = None;
        for &(start, blanks, want) in &changes {
            if point >= start + blanks {
                shift += want as isize - blanks as isize;
            } else {
                if point >= start {
                    at = Some((start as isize + shift) as usize + want);
                }
                break;
            }
        }
        let at = at.unwrap_or((point as isize + shift) as usize);
        self.edit(buffer, TxnSource::User, None, |rec| {
            // From the last, so that earlier places stay right.
            for &(start, blanks, want) in changes.iter().rev() {
                if blanks > 0 {
                    rec.delete(start, start + blanks)?;
                }
                if want > 0 {
                    rec.insert(start, &" ".repeat(want))?;
                }
            }
            rec.set_point(at)
        })?;
        Ok(())
    }

    /// Indent the line point is on by the mode, if it has an indent function: after `RET`,
    /// `o` and `O`. Part of the command's own undo step.
    pub(crate) fn indent_new_line(&mut self, buffer: BufferId) {
        if !self.has_indent_function(buffer) {
            return;
        }
        let Some(buf) = self.buffer(buffer) else {
            return;
        };
        let line = buf.line_of(buf.point());
        let _ = self.indent_lines_as(buffer, line, line, true);
    }
}

pub(crate) fn install(ed: &mut Editor) {
    ed.define_command(
        Command::new(
            "indent-region",
            Effect::Reversible,
            "Indent the lines of the selection (or the current line) by the buffer's mode. In \
             Typst and helia buffers lines go in two blanks per open bracket.",
            here!(),
        )
        .run(|ed: &mut Editor, inv: &Invocation| {
            let (first, last) = match ed.selection() {
                Some(selection) => {
                    let buf = ed.buf(inv.buffer)?;
                    let first = buf.line_of(selection.start);
                    let last = if selection.linewise {
                        buf.line_of(selection.end)
                    } else {
                        buf.line_of(selection.end.saturating_sub(1).max(selection.start))
                    };
                    (first, last)
                }
                None => {
                    let buf = ed.buf(inv.buffer)?;
                    let line = buf.line_of(buf.point());
                    (line, line)
                }
            };
            ed.indent_lines(inv.buffer, first, last)
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn indents(text: &str) -> Vec<Option<usize>> {
        typst_line_indents(text)
    }

    /// `text` with every line Typst would indent at its indentation.
    fn typst_reindent(text: &str) -> String {
        let indents = typst_line_indents(text);
        text.split('\n')
            .zip(indents)
            .map(|(line, indent)| match indent {
                Some(n) => {
                    let rest = line.trim_start_matches([' ', '\t']);
                    if rest.is_empty() {
                        String::new()
                    } else {
                        format!("{}{rest}", " ".repeat(n))
                    }
                }
                None => line.to_owned(),
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn brackets_in_code_and_content_indent() {
        let text = "#helia.meta(\ntitle: [A],\n    tags: (\"a\",),\n)\n\nText (with a paren\nover lines).\n";
        assert_eq!(
            typst_reindent(text),
            "#helia.meta(\n  title: [A],\n  tags: (\"a\",),\n)\n\nText (with a paren\nover lines).\n"
        );
        let quote = "#quote(block: true)[\nAfter all,\n  the PC\n]\n";
        assert_eq!(
            typst_reindent(quote),
            "#quote(block: true)[\n  After all,\n  the PC\n]\n"
        );
        let nested = "#figure(table(\ncolumns: 2,\n[a], [b],\n))\n";
        assert_eq!(
            typst_reindent(nested),
            "#figure(table(\n  columns: 2,\n  [a], [b],\n))\n"
        );
    }

    #[test]
    fn raw_strings_comments_and_math_are_left_alone() {
        let raw = "#cd(```\n#diagram(\n   x\n```)\nafter\n";
        assert_eq!(indents(raw), [Some(0), None, None, None, Some(0), Some(0)]);
        let math = "$ f(x\n     + y) $\n   text\n";
        assert_eq!(indents(math), [Some(0), None, Some(0), Some(0)]);
        let comment = "/* a (\n  b */\n  c\n";
        assert_eq!(indents(comment), [Some(0), None, Some(0), Some(0)]);
        let string = "#let s = \"a (\n  b\"\n  c\n";
        assert_eq!(indents(string), [Some(0), None, Some(0), Some(0)]);
        // A URL is not a comment.
        let url = "#link(\"x\")[https://a.b/(c]\n  d\n";
        assert_eq!(indents(url), [Some(0), Some(0), Some(0)]);
    }

    #[test]
    fn chains_and_keyword_lines() {
        let text = "#helia.link(\"x\")[a\nb]\n#let f(x) = {\nx\n}\n#set text(\nsize: 2pt)\n";
        assert_eq!(
            typst_reindent(text),
            "#helia.link(\"x\")[a\nb]\n#let f(x) = {\n  x\n}\n#set text(\n  size: 2pt)\n"
        );
    }

    #[test]
    fn brackets_opened_on_one_line_indent_once() {
        // As they are often written: a line's open brackets go in one step together, and a
        // closing bracket goes back to the line that opened it.
        let text = "#helia.group(\"h\", query-list(\n  fold: false,\n))\n";
        assert_eq!(typst_reindent(text), text);
        let fold = "#let s = xs.fold((0, ()), ((a, o), x) => {\n  let n = a\n}).at(1)\n\
            #let p = f(\n  (pts, c) => {\n    pts\n  })\n";
        assert_eq!(typst_reindent(fold), fold);
        // A link's text running over lines in prose does not indent.
        let link = "See #helia.link(\"x\")[vertical to\ninitial algebras]).\n";
        assert_eq!(typst_reindent(link), link);
    }

    #[test]
    fn list_items_go_on_over_blank_lines_and_math() {
        let text = "+ For all $x$, a $f(K,\n  y)$ and\n  more\n\n  #cd(```\n  x\n  ```)\n+ next\n";
        assert_eq!(typst_reindent(text), text);
    }

    #[test]
    fn list_items_keep_their_continuations() {
        let text =
            "- an item\n  continued\n    too far\n- next\nnot continued\n  - nested\n    more\n";
        assert_eq!(
            typst_reindent(text),
            "- an item\n  continued\n  too far\n- next\nnot continued\n  - nested\n    more\n"
        );
        let numbered = "1. one\n   two\n";
        assert_eq!(typst_reindent(numbered), numbered);
        let in_content = "#box[\n- a\n   b\n]\n";
        assert_eq!(typst_reindent(in_content), "#box[\n  - a\n    b\n]\n");
    }

    #[test]
    fn markup_brackets_and_closers() {
        let text = "#f[\n[x\n]\n]\n";
        assert_eq!(typst_reindent(text), "#f[\n  [x\n  ]\n]\n");
        // A prose `]` with nothing open does not go negative.
        assert_eq!(typst_reindent("a]\n b\n"), "a]\nb\n");
    }
}
