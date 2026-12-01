//! Motions: pure functions from a buffer and a position to a new position.
//!
//! Nothing here touches editor state. Positions are character offsets, as everywhere in the
//! core. A motion may return the position just past the last character of a line; in normal
//! state the editor moves point back onto the last character afterwards.

use crate::buffer::Buffer;

/// How an operator turns a motion's start and end into a range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MotionKind {
    /// The range ends before the later position.
    Exclusive,
    /// The range includes the character at the later position.
    Inclusive,
    /// The range covers whole lines.
    Linewise,
}

/// A character search within a line (`f`, `F`, `t`, `T`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Find {
    pub ch: char,
    pub forward: bool,
    /// Stop one character short of the match.
    pub till: bool,
}

/// Every motion a key can name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motion {
    Left,
    Right,
    Down,
    Up,
    /// `RET`: down to the first non-blank character of the line.
    DownFirstNonBlank,
    /// `w` and `W`.
    WordForward {
        big: bool,
    },
    /// `b` and `B`.
    WordBackward {
        big: bool,
    },
    /// `e` and `E`.
    WordEnd {
        big: bool,
    },
    /// `0`.
    LineStart,
    /// `^`.
    FirstNonBlank,
    /// `$`.
    LineEnd,
    /// `gg`: the first line, or the line given by the count.
    FirstLine,
    /// `G`: the last line, or the line given by the count.
    LastLine,
    /// `}`.
    ParagraphForward,
    /// `{`.
    ParagraphBackward,
    /// `f`, `F`, `t`, `T` with their character. `repeat` is set for `;` and `,`.
    Find {
        find: Find,
        repeat: bool,
    },
    /// `%`.
    MatchBracket,
    /// `gj`, and `j` in `visual-line-mode`: down a screen row, keeping the screen column.
    ScreenDown,
    /// `gk`, and `k` in `visual-line-mode`.
    ScreenUp,
    /// `g0`: the start of the screen row.
    ScreenLineStart,
    /// `g$`: the end of the screen row.
    ScreenLineEnd,
    /// evil-tex's `]]` and `[[`: the next or previous LaTeX heading (`\section` and the
    /// rest).
    TexSection {
        forward: bool,
    },
}

impl Motion {
    pub fn kind(self) -> MotionKind {
        match self {
            Motion::Down
            | Motion::Up
            | Motion::DownFirstNonBlank
            | Motion::FirstLine
            | Motion::LastLine => MotionKind::Linewise,
            Motion::WordEnd { .. } | Motion::MatchBracket | Motion::ScreenLineEnd => {
                MotionKind::Inclusive
            }
            Motion::Find { find, .. } if find.forward => MotionKind::Inclusive,
            _ => MotionKind::Exclusive,
        }
    }

    /// Whether the motion moves between lines keeping a goal column.
    pub fn is_vertical(self) -> bool {
        matches!(
            self,
            Motion::Down | Motion::Up | Motion::ScreenDown | Motion::ScreenUp
        )
    }

    /// Whether the motion moves by screen rows, which only a window knows.
    pub fn is_screen(self) -> bool {
        matches!(
            self,
            Motion::ScreenDown | Motion::ScreenUp | Motion::ScreenLineStart | Motion::ScreenLineEnd
        )
    }

    /// [`Motion::target`] in a window that wraps the buffer's lines at `width` columns
    /// (`visual-line-mode`). The screen-row motions move by rows there; elsewhere, where a
    /// row is a line, as their line motions. For vertical motions `goal` is a screen
    /// column here.
    pub fn target_in(
        self,
        buf: &Buffer,
        pos: usize,
        count: Option<usize>,
        goal: Option<usize>,
        width: Option<usize>,
    ) -> Option<usize> {
        let n = count.unwrap_or(1).max(1);
        let signed = i64::try_from(n).unwrap_or(i64::MAX);
        match (self, width) {
            (Motion::ScreenDown, Some(w)) => {
                crate::wrap::screen_vertical(buf, w, pos, signed, goal).map(|(p, _)| p)
            }
            (Motion::ScreenUp, Some(w)) => {
                crate::wrap::screen_vertical(buf, w, pos, -signed, goal).map(|(p, _)| p)
            }
            (Motion::ScreenLineStart, Some(w)) => Some(crate::wrap::row_ends(buf, w, pos).0),
            (Motion::ScreenLineEnd, Some(w)) => {
                let from = match n {
                    1 => pos,
                    _ => crate::wrap::screen_vertical(buf, w, pos, signed - 1, Some(0))
                        .map_or(pos, |(p, _)| p),
                };
                Some(crate::wrap::row_ends(buf, w, from).1)
            }
            (Motion::ScreenDown, None) => Motion::Down.target(buf, pos, count, goal),
            (Motion::ScreenUp, None) => Motion::Up.target(buf, pos, count, goal),
            (Motion::ScreenLineStart, None) => Motion::LineStart.target(buf, pos, count, goal),
            (Motion::ScreenLineEnd, None) => Motion::LineEnd.target(buf, pos, count, goal),
            _ => self.target(buf, pos, count, goal),
        }
    }

    /// Whether the motion is a jump: it adds the place it leaves to the jump list.
    pub fn is_jump(self) -> bool {
        matches!(
            self,
            Motion::FirstLine
                | Motion::LastLine
                | Motion::MatchBracket
                | Motion::ParagraphForward
                | Motion::ParagraphBackward
        )
    }

    /// Where the motion leads from `pos`. `count` is `None` when no count was typed. `goal` is
    /// the column vertical motions aim for. `None` means the motion cannot be made at all
    /// (no such character, already on the last line).
    pub fn target(
        self,
        buf: &Buffer,
        pos: usize,
        count: Option<usize>,
        goal: Option<usize>,
    ) -> Option<usize> {
        let n = count.unwrap_or(1).max(1);
        match self {
            Motion::Left => Some(left(buf, pos, n)),
            Motion::Right => Some(right(buf, pos, n)),
            Motion::Down => down(buf, pos, n, goal),
            Motion::Up => up(buf, pos, n, goal),
            Motion::DownFirstNonBlank => {
                down(buf, pos, n, None).map(|below| first_non_blank(buf, buf.line_of(below)))
            }
            Motion::WordForward { big } => Some(word_forward(buf, pos, n, big)),
            Motion::WordBackward { big } => Some(word_backward(buf, pos, n, big)),
            Motion::WordEnd { big } => Some(word_end(buf, pos, n, big)),
            Motion::LineStart => Some(buf.line_start(buf.line_of(pos))),
            Motion::FirstNonBlank => Some(first_non_blank(buf, buf.line_of(pos))),
            Motion::LineEnd => Some(line_end(buf, pos, n)),
            Motion::FirstLine => Some(goto_line(buf, count.map_or(0, |n| n.max(1) - 1))),
            Motion::LastLine => Some(goto_line(
                buf,
                count.map_or(buf.len_lines() - 1, |n| n.max(1) - 1),
            )),
            Motion::ParagraphForward => Some(paragraph_forward(buf, pos, n)),
            Motion::ParagraphBackward => Some(paragraph_backward(buf, pos, n)),
            Motion::Find { find, repeat } => find_char(buf, pos, n, find, repeat),
            Motion::MatchBracket => match_bracket(buf, pos),
            Motion::TexSection { forward } => {
                let text: Vec<char> = buf.text().chars().collect();
                let mut at = pos;
                for _ in 0..n {
                    at = crate::evil::tex::heading_near(&text, at, forward)?;
                }
                Some(at)
            }
            screen => screen.target_in(buf, pos, count, goal, None),
        }
    }
}

/// The classes of character that word motions tell apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CharClass {
    Blank,
    Word,
    Punctuation,
}

/// The class of `c`. With `big`, everything that is not blank is one class (`W`, `B`, `E`).
pub fn char_class(c: char, big: bool) -> CharClass {
    if c.is_whitespace() {
        CharClass::Blank
    } else if big || c.is_alphanumeric() || c == '_' {
        CharClass::Word
    } else {
        CharClass::Punctuation
    }
}

fn class_at(buf: &Buffer, pos: usize, big: bool) -> Option<CharClass> {
    buf.char_at(pos).map(|c| char_class(c, big))
}

fn is_blank_at(buf: &Buffer, pos: usize) -> bool {
    class_at(buf, pos, true) == Some(CharClass::Blank)
}

/// Whether `pos` is the newline of an empty line. Word motions stop on empty lines.
fn empty_line_at(buf: &Buffer, pos: usize) -> bool {
    buf.char_at(pos) == Some('\n') && (pos == 0 || buf.char_at(pos - 1) == Some('\n'))
}

/// `h`: left within the line.
pub fn left(buf: &Buffer, pos: usize, n: usize) -> usize {
    let start = buf.line_start(buf.line_of(pos));
    pos.saturating_sub(n).max(start)
}

/// `l`: right within the line, at most to its end.
pub fn right(buf: &Buffer, pos: usize, n: usize) -> usize {
    let end = buf.line_end(buf.line_of(pos));
    pos.saturating_add(n).min(end)
}

fn vertical(buf: &Buffer, pos: usize, line: usize, goal: Option<usize>) -> usize {
    let column = goal.unwrap_or(pos - buf.line_start(buf.line_of(pos)));
    buf.line_start(line)
        .saturating_add(column)
        .min(buf.line_end(line))
}

/// `j`: down `n` lines, as far as there are lines. `None` on the last line.
pub fn down(buf: &Buffer, pos: usize, n: usize, goal: Option<usize>) -> Option<usize> {
    let line = buf.line_of(pos);
    let target = line.saturating_add(n).min(buf.len_lines() - 1);
    (target != line).then(|| vertical(buf, pos, target, goal))
}

/// `k`: up `n` lines, as far as there are lines. `None` on the first line.
pub fn up(buf: &Buffer, pos: usize, n: usize, goal: Option<usize>) -> Option<usize> {
    let line = buf.line_of(pos);
    let target = line.saturating_sub(n);
    (target != line).then(|| vertical(buf, pos, target, goal))
}

/// Position of the first character of `line` that is not a space or tab, or the line's end.
pub fn first_non_blank(buf: &Buffer, line: usize) -> usize {
    let end = buf.line_end(line);
    let mut pos = buf.line_start(line);
    while pos < end && matches!(buf.char_at(pos), Some(' ' | '\t')) {
        pos += 1;
    }
    pos
}

/// `$`: the end of the line `n - 1` lines down.
pub fn line_end(buf: &Buffer, pos: usize, n: usize) -> usize {
    let line = buf
        .line_of(pos)
        .saturating_add(n - 1)
        .min(buf.len_lines() - 1);
    buf.line_end(line)
}

/// `gg` and `G`: the first non-blank of `line` (0-based, clamped to the last line).
pub fn goto_line(buf: &Buffer, line: usize) -> usize {
    first_non_blank(buf, line.min(buf.len_lines() - 1))
}

/// `w`: the start of the `n`th next word. An empty line counts as a word.
pub fn word_forward(buf: &Buffer, pos: usize, n: usize, big: bool) -> usize {
    let len = buf.len_chars();
    let mut i = pos.min(len);
    for _ in 0..n {
        if i >= len {
            break;
        }
        let start = i;
        let class = class_at(buf, i, big);
        if class != Some(CharClass::Blank) {
            while i < len && class_at(buf, i, big) == class {
                i += 1;
            }
        }
        while i < len && is_blank_at(buf, i) {
            if i != start && empty_line_at(buf, i) {
                break;
            }
            i += 1;
        }
    }
    i
}

/// `b`: the start of the `n`th previous word. An empty line counts as a word.
pub fn word_backward(buf: &Buffer, pos: usize, n: usize, big: bool) -> usize {
    let mut i = pos.min(buf.len_chars());
    for _ in 0..n {
        if i == 0 {
            break;
        }
        i -= 1;
        while i > 0 && is_blank_at(buf, i) && !empty_line_at(buf, i) {
            i -= 1;
        }
        if is_blank_at(buf, i) {
            continue;
        }
        let class = class_at(buf, i, big);
        while i > 0 && class_at(buf, i - 1, big) == class {
            i -= 1;
        }
    }
    i
}

/// `e`: the last character of the `n`th word end after `pos`.
pub fn word_end(buf: &Buffer, pos: usize, n: usize, big: bool) -> usize {
    let len = buf.len_chars();
    let mut i = pos.min(len);
    for _ in 0..n {
        if i + 1 >= len {
            break;
        }
        i += 1;
        while i + 1 < len && is_blank_at(buf, i) {
            i += 1;
        }
        let class = class_at(buf, i, big);
        while i + 1 < len && class_at(buf, i + 1, big) == class {
            i += 1;
        }
    }
    i
}

fn line_is_empty(buf: &Buffer, line: usize) -> bool {
    buf.line_start(line) == buf.line_end(line)
}

/// Whether `line` separates paragraphs as Emacs's default `paragraph-separate` says: it has
/// nothing but spaces, tabs and form feeds.
fn line_is_blank(buf: &Buffer, line: usize) -> bool {
    let (start, end) = (buf.line_start(line), buf.line_end(line));
    (start..end).all(|at| {
        buf.char_at(at)
            .is_some_and(|c| matches!(c, ' ' | '\t' | '\u{c}'))
    })
}

/// `}`: the `n`th next empty line, or the end of the buffer.
pub fn paragraph_forward(buf: &Buffer, pos: usize, n: usize) -> usize {
    paragraph_forward_by(buf, pos, n, line_is_empty)
}

/// `{`: the `n`th previous empty line, or the start of the buffer.
pub fn paragraph_backward(buf: &Buffer, pos: usize, n: usize) -> usize {
    paragraph_backward_by(buf, pos, n, line_is_empty)
}

/// Emacs's `forward-paragraph` (`M-}`): as [`paragraph_forward`], with lines of only blanks
/// separating paragraphs too.
pub fn emacs_paragraph_forward(buf: &Buffer, pos: usize, n: usize) -> usize {
    paragraph_forward_by(buf, pos, n, line_is_blank)
}

/// Emacs's `backward-paragraph` (`M-{`): as [`paragraph_backward`], with lines of only
/// blanks separating paragraphs too.
pub fn emacs_paragraph_backward(buf: &Buffer, pos: usize, n: usize) -> usize {
    paragraph_backward_by(buf, pos, n, line_is_blank)
}

fn paragraph_forward_by(
    buf: &Buffer,
    pos: usize,
    n: usize,
    separates: fn(&Buffer, usize) -> bool,
) -> usize {
    let last = buf.len_lines() - 1;
    let mut line = buf.line_of(pos);
    for _ in 0..n {
        if line >= last {
            break;
        }
        while line < last && separates(buf, line) {
            line += 1;
        }
        while line < last && !separates(buf, line) {
            line += 1;
        }
    }
    if separates(buf, line) {
        buf.line_start(line)
    } else {
        buf.line_end(line)
    }
}

fn paragraph_backward_by(
    buf: &Buffer,
    pos: usize,
    n: usize,
    separates: fn(&Buffer, usize) -> bool,
) -> usize {
    let mut line = buf.line_of(pos);
    for _ in 0..n {
        if line == 0 {
            break;
        }
        while line > 0 && separates(buf, line) {
            line -= 1;
        }
        while line > 0 && !separates(buf, line) {
            line -= 1;
        }
    }
    buf.line_start(line)
}

/// `f`, `F`, `t`, `T`: the `n`th occurrence of the character on the current line. When a
/// `till` search is repeated, a match right next to `pos` is skipped so that `;` makes progress.
pub fn find_char(buf: &Buffer, pos: usize, n: usize, find: Find, repeat: bool) -> Option<usize> {
    let line = buf.line_of(pos);
    let skip = usize::from(find.till && repeat);
    let mut left = n;
    if find.forward {
        let end = buf.line_end(line);
        let mut i = pos + 1 + skip;
        while i < end {
            if buf.char_at(i) == Some(find.ch) {
                left -= 1;
                if left == 0 {
                    return Some(if find.till { i - 1 } else { i });
                }
            }
            i += 1;
        }
    } else {
        let start = buf.line_start(line);
        let mut i = pos.checked_sub(skip)?;
        while i > start {
            i -= 1;
            if buf.char_at(i) == Some(find.ch) {
                left -= 1;
                if left == 0 {
                    return Some(if find.till { i + 1 } else { i });
                }
            }
        }
    }
    None
}

const BRACKETS: [(char, char); 3] = [('(', ')'), ('[', ']'), ('{', '}')];

/// The position of the bracket closing the one at `open_pos`.
pub fn matching_close(buf: &Buffer, open_pos: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 0usize;
    let from = open_pos + 1;
    if from > buf.len_chars() {
        return None;
    }
    // One walk along the rope, not a lookup per character: with no bracket to find this
    // goes to the end of the buffer.
    for (i, c) in buf.rope().chars_at(from).enumerate() {
        if c == open {
            depth += 1;
        } else if c == close {
            if depth == 0 {
                return Some(from + i);
            }
            depth -= 1;
        }
    }
    None
}

/// The position of the bracket opening the one at `close_pos`, or, when `close_pos` is not a
/// closing bracket, the nearest unclosed `open` before it.
pub fn matching_open(buf: &Buffer, close_pos: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = close_pos.min(buf.len_chars());
    let mut chars = buf.rope().chars_at(i);
    while let Some(c) = chars.prev() {
        i -= 1;
        if c == close {
            depth += 1;
        } else if c == open {
            if depth == 0 {
                return Some(i);
            }
            depth -= 1;
        }
    }
    None
}

/// `%`: the bracket matching the first bracket at or after `pos` on its line. Brackets in
/// strings and comments are counted like any other.
pub fn match_bracket(buf: &Buffer, pos: usize) -> Option<usize> {
    let end = buf.line_end(buf.line_of(pos));
    for i in pos..end {
        let c = buf.char_at(i)?;
        for (open, close) in BRACKETS {
            if c == open {
                return matching_close(buf, i, open, close);
            }
            if c == close {
                return matching_open(buf, i, open, close);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evil::tests::buffer;

    #[test]
    fn horizontal_motions_stay_on_the_line() {
        let buf = buffer("ab\ncde\n");
        assert_eq!(left(&buf, 4, 1), 3);
        assert_eq!(left(&buf, 4, 9), 3);
        assert_eq!(left(&buf, 0, 1), 0);
        assert_eq!(right(&buf, 3, 1), 4);
        assert_eq!(right(&buf, 3, usize::MAX), 6);
        assert_eq!(right(&buf, 7, 1), 7);
        assert_eq!(line_end(&buf, 0, 1), 2);
        assert_eq!(line_end(&buf, 0, 2), 6);
        assert_eq!(line_end(&buf, 0, 99), 7);
    }

    #[test]
    fn vertical_motions_keep_the_goal_column() {
        let buf = buffer("abcd\nx\nabcdef");
        assert_eq!(down(&buf, 3, 1, None), Some(6));
        assert_eq!(down(&buf, 6, 1, Some(3)), Some(10));
        assert_eq!(down(&buf, 3, 99, None), Some(10));
        assert_eq!(down(&buf, 8, 1, None), None);
        assert_eq!(up(&buf, 12, 2, None), Some(4));
        assert_eq!(up(&buf, 2, 1, None), None);
        assert_eq!(down(&buf, 0, 2, Some(usize::MAX)), Some(13));
        let ret = |pos, n| Motion::DownFirstNonBlank.target(&buffer("a\n  b\nc"), pos, n, None);
        assert_eq!(ret(0, None), Some(4));
        assert_eq!(ret(0, Some(9)), Some(6));
        assert_eq!(ret(6, None), None);
    }

    #[test]
    fn line_motions() {
        let buf = buffer("  ab\n\t\n\nlast");
        assert_eq!(first_non_blank(&buf, 0), 2);
        assert_eq!(first_non_blank(&buf, 1), 6);
        assert_eq!(first_non_blank(&buf, 2), 7);
        assert_eq!(goto_line(&buf, 0), 2);
        assert_eq!(goto_line(&buf, 99), 8);
        let motion = |m: Motion, pos, count| m.target(&buf, pos, count, None);
        assert_eq!(motion(Motion::LineStart, 3, None), Some(0));
        assert_eq!(motion(Motion::FirstNonBlank, 0, None), Some(2));
        assert_eq!(motion(Motion::FirstLine, 9, None), Some(2));
        assert_eq!(motion(Motion::FirstLine, 0, Some(4)), Some(8));
        assert_eq!(motion(Motion::LastLine, 0, None), Some(8));
        assert_eq!(motion(Motion::LastLine, 9, Some(1)), Some(2));
    }

    #[test]
    fn word_forward_stops_at_class_changes_and_empty_lines() {
        let buf = buffer("foo.bar  baz\n\n  qux");
        let stops: Vec<_> =
            std::iter::successors(Some(0), |p| Some(word_forward(&buf, *p, 1, false)))
                .take(8)
                .collect();
        assert_eq!(stops, [0, 3, 4, 9, 13, 16, 19, 19]);
        assert_eq!(word_forward(&buf, 0, 1, true), 9);
        assert_eq!(word_forward(&buf, 0, 3, false), 9);
        assert_eq!(word_forward(&buf, 0, usize::MAX, false), 19);
        assert_eq!(word_forward(&buffer(""), 0, 1, false), 0);
    }

    #[test]
    fn word_backward_mirrors_word_forward() {
        let buf = buffer("foo.bar  baz\n\n  qux");
        let stops: Vec<_> =
            std::iter::successors(Some(19), |p| Some(word_backward(&buf, *p, 1, false)))
                .take(8)
                .collect();
        assert_eq!(stops, [19, 16, 13, 9, 4, 3, 0, 0]);
        assert_eq!(word_backward(&buf, 12, 1, true), 9);
        assert_eq!(word_backward(&buf, 9, 1, true), 0);
        assert_eq!(word_backward(&buf, 19, usize::MAX, false), 0);
    }

    #[test]
    fn word_end_lands_on_last_characters() {
        let buf = buffer("foo.bar  baz\n\n  qux");
        let stops: Vec<_> = std::iter::successors(Some(0), |p| Some(word_end(&buf, *p, 1, false)))
            .take(7)
            .collect();
        assert_eq!(stops, [0, 2, 3, 6, 11, 18, 18]);
        assert_eq!(word_end(&buf, 0, 1, true), 6);
        assert_eq!(word_end(&buffer("a"), 0, 5, false), 0);
        assert_eq!(word_end(&buffer(""), 0, 1, false), 0);
    }

    #[test]
    fn words_are_made_of_characters_not_bytes() {
        let buf = buffer("héé 日本 λx");
        assert_eq!(word_forward(&buf, 0, 1, false), 4);
        assert_eq!(word_forward(&buf, 4, 1, false), 7);
        assert_eq!(word_end(&buf, 4, 1, false), 5);
        assert_eq!(word_backward(&buf, 9, 2, false), 4);
    }

    #[test]
    fn paragraphs_end_at_empty_lines() {
        let buf = buffer("a\nb\n\n\nc\nd");
        assert_eq!(paragraph_forward(&buf, 0, 1), 4);
        assert_eq!(paragraph_forward(&buf, 4, 1), 9);
        assert_eq!(paragraph_forward(&buf, 0, 2), 9);
        assert_eq!(paragraph_backward(&buf, 9, 1), 5);
        assert_eq!(paragraph_backward(&buf, 5, 1), 0);
        assert_eq!(paragraph_backward(&buf, 9, 9), 0);
    }

    #[test]
    fn find_searches_the_current_line_only() {
        let buf = buffer("a,b,c\n,x");
        let f = |forward, till| Find {
            ch: ',',
            forward,
            till,
        };
        assert_eq!(find_char(&buf, 0, 1, f(true, false), false), Some(1));
        assert_eq!(find_char(&buf, 0, 2, f(true, false), false), Some(3));
        assert_eq!(find_char(&buf, 0, 3, f(true, false), false), None);
        assert_eq!(find_char(&buf, 0, 1, f(true, true), false), Some(0));
        assert_eq!(find_char(&buf, 0, 1, f(true, true), true), Some(2));
        assert_eq!(find_char(&buf, 4, 1, f(false, false), false), Some(3));
        assert_eq!(find_char(&buf, 4, 2, f(false, true), false), Some(2));
        assert_eq!(find_char(&buf, 4, 1, f(false, true), false), Some(4));
        assert_eq!(find_char(&buf, 4, 1, f(false, true), true), Some(2));
        assert_eq!(find_char(&buf, 0, 1, f(false, false), false), None);
        assert_eq!(find_char(&buf, 0, 1, f(false, true), true), None);
    }

    #[test]
    fn percent_matches_nested_brackets() {
        let buf = buffer("f(a[1], {b})\n)");
        assert_eq!(match_bracket(&buf, 0), Some(11));
        assert_eq!(match_bracket(&buf, 11), Some(1));
        assert_eq!(match_bracket(&buf, 3), Some(5));
        assert_eq!(match_bracket(&buf, 6), Some(10));
        assert_eq!(match_bracket(&buf, 13), None);
        assert_eq!(match_bracket(&buffer("no brackets"), 0), None);
    }

    #[test]
    fn kinds() {
        assert_eq!(Motion::Down.kind(), MotionKind::Linewise);
        assert_eq!(Motion::WordEnd { big: false }.kind(), MotionKind::Inclusive);
        assert_eq!(
            Motion::WordForward { big: false }.kind(),
            MotionKind::Exclusive
        );
        let find = |forward| Motion::Find {
            find: Find {
                ch: 'x',
                forward,
                till: false,
            },
            repeat: false,
        };
        assert_eq!(find(true).kind(), MotionKind::Inclusive);
        assert_eq!(find(false).kind(), MotionKind::Exclusive);
    }
}
