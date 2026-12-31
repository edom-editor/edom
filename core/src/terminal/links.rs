//! The links of a terminal's text: hyperlinks a program made (OSC 8) and the `http:` and
//! `https:` URLs its text shows, over the rows they wrap onto (TERM-0055).
//!
//! What a program prints is untrusted: nothing here opens anything but on the owner's key or
//! click, a click and `RET` open only `http:` and `https:`, and the address is said in full.
//! A URL is looked for around one position when it is asked about, never over the grid.

use edom_protocol::{BufferId, WireError};
use edom_terminal::Width;

use super::{column_of_char, terminal_error, TermBuf};
use crate::editor::Editor;
use crate::minibuffer::AfterPrompt;
use crate::Buffer;

/// The most rows one URL is followed over, up and down.
const URL_ROWS_MAX: usize = 32;

/// How far from the terminal's right edge a program may break a long URL itself: Claude
/// Code and others keep a margin of a few columns there.
const PROGRAM_MARGIN: usize = 8;

/// A link of a terminal's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalLink {
    /// Where it goes.
    pub uri: String,
    /// What the terminal shows for it: the URL itself, or a hyperlink's text.
    pub text: String,
}

/// A character of a line of a terminal's buffer.
#[derive(Debug, Clone, Copy)]
pub(super) struct LineChar {
    c: char,
    /// Its position in the buffer.
    pos: usize,
    /// Its first cell column.
    pub(super) column: usize,
    /// How many columns it takes.
    width: usize,
}

/// Lines of the buffer that are one line of the program's, soft-wrapped by the terminal.
struct Unit {
    first: usize,
    last: usize,
    chars: Vec<LineChar>,
}

impl Unit {
    /// The column after the last character.
    fn edge(&self) -> usize {
        self.chars.last().map_or(0, |ch| ch.column + ch.width)
    }

    /// How many characters the leading blanks are.
    fn indent(&self) -> usize {
        self.chars.iter().take_while(|ch| ch.c == ' ').count()
    }

    /// The first word: from the indent to the next blank.
    fn word(&self) -> &[LineChar] {
        let rest = &self.chars[self.indent()..];
        let end = rest
            .iter()
            .position(|ch| ch.c.is_whitespace())
            .unwrap_or(rest.len());
        &rest[..end]
    }

    /// Whether the first word is all there is.
    fn is_one_word(&self) -> bool {
        self.indent() + self.word().len() == self.chars.len()
    }
}

/// Whether `uri` is one a click and `RET` open.
pub(super) fn opens(uri: &str) -> bool {
    url::Url::parse(uri)
        .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some())
}

/// Whether a URL written in text goes on over `c`.
fn url_char(c: char) -> bool {
    if c.is_ascii() {
        c.is_ascii_graphic() && !"<>\"`{}|\\^".contains(c)
    } else {
        c.is_alphanumeric()
    }
}

/// Whether a URL starts at the beginning of `chars`.
fn starts_url(chars: &[LineChar]) -> bool {
    ["https://", "http://"].iter().any(|scheme| {
        chars.len() > scheme.len()
            && scheme
                .chars()
                .zip(chars)
                .all(|(s, ch)| s == ch.c.to_ascii_lowercase())
    })
}

/// How many of `chars` the URL that starts there runs over, `before` being the character
/// before it: to the first that is not a URL's, a closing bracket that nothing in the URL
/// opened, or the quote it began after.
fn run_length(chars: &[LineChar], before: Option<char>) -> usize {
    let mut open: Vec<char> = Vec::new();
    for (i, ch) in chars.iter().enumerate() {
        let c = ch.c;
        if !url_char(c) || (c == '\'' && before == Some('\'')) {
            return i;
        }
        match c {
            '(' => open.push(')'),
            '[' => open.push(']'),
            ')' | ']' if open.pop() != Some(c) => return i,
            _ => {}
        }
    }
    chars.len()
}

/// `run` without what ends the sentence around it rather than the URL.
fn without_punctuation(run: &[LineChar]) -> &[LineChar] {
    let mut end = run.len();
    while end > 0 && ".,;:!?'*([".contains(run[end - 1].c) {
        end -= 1;
    }
    &run[..end]
}

/// Whether the program may have broken a word at the end of `above` and gone on with it at
/// the start of `below`, as far as the two rows tell: the upper row ends at the program's
/// right edge, which is near the terminal's and which the lower row does not pass, and the
/// lower row does not start with a list's mark or a URL of its own.
fn may_go_on(above: &Unit, below: &Unit, cols: usize) -> bool {
    let word = below.word();
    let edge = above.edge();
    let passes = below.chars.iter().any(|ch| ch.column + ch.width > edge);
    if edge + PROGRAM_MARGIN < cols || word.is_empty() || passes {
        return false;
    }
    let text: String = word.iter().map(|ch| ch.c).collect();
    let number = text.trim_end_matches(['.', ')']);
    let mark = !text.contains(char::is_alphanumeric)
        || (number.len() < text.len() && number.chars().all(|c| c.is_ascii_digit()));
    url_char(word[0].c) && !starts_url(word) && (below.is_one_word() || !mark)
}

impl Editor {
    /// The characters of `line` of a terminal's buffer, without trailing blanks, with the
    /// cells they are in.
    pub(super) fn terminal_line(
        &self,
        term: &TermBuf,
        leaf: &Buffer,
        line: usize,
    ) -> Vec<LineChar> {
        let start = leaf.line_start(line);
        let row = line
            .checked_sub(term.history.len())
            .filter(|y| *y < term.screen_rows)
            .and_then(|y| term.grid.rows.get(y));
        if let Some(row) = row {
            let mut x = 0;
            return row
                .line()
                .char_indices()
                .enumerate()
                .map(|(i, (byte, c))| {
                    while row
                        .cells
                        .get(x + 1)
                        .is_some_and(|cell| cell.start as usize <= byte)
                    {
                        x += 1;
                    }
                    let wide = row.cells.get(x).is_some_and(|c| c.width == Width::Wide);
                    LineChar {
                        c,
                        pos: start + i,
                        column: x,
                        width: 1 + usize::from(wide),
                    }
                })
                .collect();
        }
        let mut column = 0;
        let mut chars: Vec<LineChar> = leaf
            .rope()
            .slice(start..leaf.line_end(line))
            .chars()
            .enumerate()
            .map(|(i, c)| {
                let width = 1 + usize::from(edom_terminal::is_wide_char(c));
                column += width;
                LineChar {
                    c,
                    pos: start + i,
                    column: column - width,
                    width,
                }
            })
            .collect();
        while chars.last().is_some_and(|ch| ch.c == ' ') {
            chars.pop();
        }
        chars
    }

    /// The program's line that `line` of the buffer is a row of.
    fn terminal_unit(&self, term: &TermBuf, leaf: &Buffer, line: usize) -> Unit {
        let history = term.history.len();
        let runs_on = |line: usize| match term.history.get(line) {
            Some(row) => row.runs_on,
            None => {
                line - history < term.screen_rows
                    && term
                        .grid
                        .rows
                        .get(line - history)
                        .is_some_and(|row| row.runs_on())
            }
        };
        let (mut first, mut last) = (line, line);
        while first > 0 && line - first < URL_ROWS_MAX && runs_on(first - 1) {
            first -= 1;
        }
        while last + 1 < leaf.len_lines() && last - line < URL_ROWS_MAX && runs_on(last) {
            last += 1;
        }
        Unit {
            first,
            last,
            chars: (first..=last)
                .flat_map(|line| self.terminal_line(term, leaf, line))
                .collect(),
        }
    }

    /// The `http:` or `https:` URL the text of terminal `buffer` shows over position `pos`,
    /// put together from the rows it is wrapped onto: by the terminal, or by the program
    /// itself where the rows show that it broke a word too long for its width.
    fn terminal_literal_url(&self, buffer: BufferId, pos: usize) -> Option<String> {
        let leaf = self.buffer(buffer)?;
        let term = self.terminals.map.get(&buffer)?;
        let cols = usize::from(term.grid.cols);
        // From the row of `pos` up, as long as the row above may go on in the one below.
        let mut top = self.terminal_unit(term, leaf, leaf.line_of(pos));
        for above in 0..URL_ROWS_MAX {
            if let Some(url) = self.url_from(term, leaf, &top, pos) {
                return opens(&url).then_some(url);
            }
            let goes_up = if above == 0 {
                top.word().iter().any(|ch| ch.pos == pos)
            } else {
                top.is_one_word()
            };
            if !goes_up || top.first == 0 {
                return None;
            }
            let next = self.terminal_unit(term, leaf, top.first - 1);
            if !may_go_on(&next, &top, cols) {
                return None;
            }
            top = next;
        }
        None
    }

    /// The URL that starts in `top` and covers `pos`, taking in the rows after it that the
    /// URL goes on over.
    fn url_from(&self, term: &TermBuf, leaf: &Buffer, top: &Unit, pos: usize) -> Option<String> {
        let cols = usize::from(term.grid.cols);
        let mut at = 0;
        while at < top.chars.len() {
            let before = at.checked_sub(1).map(|i| top.chars[i].c);
            if !starts_url(&top.chars[at..]) || before.is_some_and(char::is_alphanumeric) {
                at += 1;
                continue;
            }
            let alone = run_length(&top.chars[at..], before);
            let mut run: Vec<LineChar> = top.chars[at..at + alone].to_vec();
            if at + alone == top.chars.len() {
                let mut whole = run.clone();
                let mut last = top.last;
                let mut indent = None;
                let mut previous: Option<Unit> = None;
                for _ in 1..URL_ROWS_MAX {
                    if last + 1 >= leaf.len_lines() {
                        break;
                    }
                    let next = self.terminal_unit(term, leaf, last + 1);
                    let above = previous.as_ref().unwrap_or(top);
                    let column = next.indent();
                    // Every row but the last is broken at the same edge, and all that
                    // follow the first start at the same column, not right of the URL.
                    if !may_go_on(above, &next, cols)
                        || above.edge() != top.edge()
                        || column != *indent.get_or_insert(column)
                        || column > top.chars[at].column
                    {
                        break;
                    }
                    let had = whole.len();
                    whole.extend_from_slice(next.word());
                    let length = run_length(&whole, before);
                    whole.truncate(length);
                    let ended = length < had + next.word().len() || !next.is_one_word();
                    last = next.last;
                    previous = Some(next);
                    if ended {
                        break;
                    }
                }
                // A program breaks only a word that does not fit a row of its own; one
                // that does goes to the next row whole.
                let columns: usize = whole.iter().map(|ch| ch.width).sum();
                if indent.is_some_and(|indent| columns > top.edge().saturating_sub(indent)) {
                    run = whole;
                }
            }
            let url = without_punctuation(&run);
            if url.iter().any(|ch| ch.pos == pos) {
                return Some(url.iter().map(|ch| ch.c).collect());
            }
            at += alone.max(1);
        }
        None
    }

    /// The link a click on position `pos` of terminal `buffer`, or `RET` there, opens: the
    /// hyperlink (OSC 8) there, or else the URL the text shows. Only `http:` and `https:`.
    pub fn terminal_url_at(&self, buffer: BufferId, pos: usize) -> Option<TerminalLink> {
        self.terminal_any_link_at(buffer, pos)
            .filter(|link| opens(&link.uri))
    }

    /// Whether [`Editor::terminal_url_at`] would find a link at `pos`, for the pointer's look
    /// as it moves: hyperlinks (OSC 8) in the scrollback are not looked up, which would take
    /// the lock of the terminal's reader.
    pub fn terminal_url_under(&self, buffer: BufferId, pos: usize) -> bool {
        match self.terminal_screen_link(buffer, pos) {
            Some(uri) => opens(&uri),
            None => self.terminal_literal_url(buffer, pos).is_some(),
        }
    }

    /// The link at `pos` of terminal `buffer`, of whatever scheme when a program made it.
    pub(super) fn terminal_any_link_at(
        &self,
        buffer: BufferId,
        pos: usize,
    ) -> Option<TerminalLink> {
        if let Some(uri) = self.terminal_link_at(buffer, pos) {
            let text = self.terminal_link_text_at(buffer, pos);
            return Some(TerminalLink { uri, text });
        }
        let uri = self.terminal_literal_url(buffer, pos)?;
        Some(TerminalLink {
            text: uri.clone(),
            uri,
        })
    }

    /// Open `link` as `browse-url` does and say where it goes, in full; asked about first
    /// when the text the program printed for it names another host, or it is a file (P-07).
    /// Nothing but `http:`, `https:` and `file:` is opened.
    pub(super) fn terminal_follow(&mut self, link: TerminalLink) -> Result<(), WireError> {
        let TerminalLink { uri, text } = link;
        // A URL or nothing: what `browse-url` makes of words typed in its prompt (a host, a
        // file, a search) is not for what a program printed.
        let target = url::Url::parse(&uri).map_err(|_| {
            let shown = crate::unicode::shown_name(&uri, 200);
            terminal_error(format!("Not a URL: {shown}"))
        })?;
        let shown = crate::web::shown_url(target.as_str());
        if !matches!(target.scheme(), "http" | "https" | "file") {
            return Err(terminal_error(format!(
                "Cannot open {shown}: no support for {}: URLs",
                crate::unicode::shown_name(target.scheme(), 64)
            )));
        }
        let from = crate::link_check::LinkFrom::Terminal;
        let doubt = crate::link_check::doubt(&text, &target, from);
        let question = doubt.map(|why| format!("Open {shown}? {why}."));
        let open = move |ed: &mut Editor| {
            // What browse-url does with a URL given to it.
            ed.browse(target.as_str())?;
            ed.set_message(format!("Following {shown}"));
            Ok(())
        };
        match question {
            None => open(self),
            Some(question) => {
                self.confirm(&question, move |ed| open(ed).map(|()| AfterPrompt::Done))
            }
        }
    }

    /// The position of terminal `buffer`'s text at column `cell.0` of row `cell.1` of a view
    /// that starts at line `top` (the live screen when `None`), and whether a character is
    /// there; past the end of a line, the line's end.
    pub fn terminal_position_at(
        &self,
        buffer: BufferId,
        top: Option<usize>,
        cell: (usize, usize),
    ) -> Option<(usize, bool)> {
        let leaf = self.buffer(buffer)?;
        let term = self.terminals.map.get(&buffer)?;
        let line = top.unwrap_or(term.history.len()) + cell.1;
        if line >= leaf.len_lines() {
            return Some((leaf.len_chars(), false));
        }
        let chars = self.terminal_line(term, leaf, line);
        if let Some(ch) = chars.iter().find(|ch| cell.0 < ch.column + ch.width) {
            return Some((ch.pos, true));
        }
        // The cursor's row keeps blanks up to the cursor.
        let edge = chars.last().map_or(0, |ch| ch.column + ch.width);
        let past = leaf.line_start(line) + chars.len() + (cell.0 - edge);
        Some((past.min(leaf.line_end(line)), false))
    }

    /// The address of the hyperlink (OSC 8) at `pos` of terminal `buffer`, if there is
    /// one there.
    pub fn terminal_link_at(&self, buffer: BufferId, pos: usize) -> Option<String> {
        let leaf = self.buffer(buffer)?;
        let term = self.terminals.map.get(&buffer)?;
        let line = leaf.line_of(pos);
        let history = term.history.len();
        if line >= history {
            return self.terminal_screen_link(buffer, pos);
        }
        // A line of the scrollback: the terminal's own scrollback has the cells. Its
        // lines and the buffer's end together, at the screen.
        let column = pos - leaf.line_start(line);
        let x = self.terminal_line(term, leaf, line).get(column)?.column;
        let rows = term.session.scrollback_rows();
        let y = (rows + line).checked_sub(history)?;
        term.session.hyperlink_in_screen(x as u16, y as u32)
    }

    /// [`Editor::terminal_link_at`] for a position on the screen; `None` in the scrollback.
    fn terminal_screen_link(&self, buffer: BufferId, pos: usize) -> Option<String> {
        let leaf = self.buffer(buffer)?;
        let term = self.terminals.map.get(&buffer)?;
        let line = leaf.line_of(pos);
        let row = term.grid.rows.get(line.checked_sub(term.history.len())?)?;
        let x = column_of_char(row, pos - leaf.line_start(line));
        row.link_at(x as u16).map(str::to_owned)
    }

    /// The text a terminal shows for the hyperlink at `pos`: the characters of its line
    /// around `pos` that carry the same link. When they go on over the rows above and below
    /// and spell the address together, or its beginning, that: a program that wraps a long
    /// address itself prints it so. Empty if there is none.
    pub fn terminal_link_text_at(&self, buffer: BufferId, pos: usize) -> String {
        let (Some(uri), Some(leaf)) = (self.terminal_link_at(buffer, pos), self.buffer(buffer))
        else {
            return String::new();
        };
        let same = |pos: usize| self.terminal_link_at(buffer, pos).as_deref() == Some(&uri);
        // The run of the link around `at`, and whether it is at the start and at the end of
        // its line's text.
        let run = |at: usize| {
            let line = leaf.line_of(at);
            let (start, end) = (leaf.line_start(line), leaf.line_end(line));
            let text: Vec<char> = leaf.rope().slice(start..end).chars().collect();
            let (mut first, mut last) = (at - start, at - start);
            while first > 0 && same(start + first - 1) {
                first -= 1;
            }
            while last + 1 < text.len() && same(start + last + 1) {
                last += 1;
            }
            let blank = |chars: &[char]| chars.iter().all(|c| *c == ' ');
            let shown: String = text.get(first..=last).unwrap_or(&[]).iter().collect();
            (
                shown,
                blank(&text[..first.min(text.len())]),
                blank(text.get(last + 1..).unwrap_or(&[])),
            )
        };
        // The first (or last) character of `line` that is not blank.
        let edge_of = |line: usize, last: bool| {
            let start = leaf.line_start(line);
            let text: Vec<char> = leaf
                .rope()
                .slice(start..leaf.line_end(line))
                .chars()
                .collect();
            let at = if last {
                text.iter().rposition(|c| *c != ' ')
            } else {
                text.iter().position(|c| *c != ' ')
            };
            at.map(|at| start + at).filter(|at| same(*at))
        };
        let line = leaf.line_of(pos);
        let (shown, starts, ends) = run(pos);
        let mut whole = shown.clone();
        let (mut up, mut above) = (starts, line);
        while up && above > 0 && line - above < URL_ROWS_MAX {
            above -= 1;
            let Some(at) = edge_of(above, true) else {
                break;
            };
            let (text, starts, _) = run(at);
            whole.insert_str(0, &text);
            up = starts;
        }
        let (mut down, mut below) = (ends, line);
        while down && below + 1 < leaf.len_lines() && below - line < URL_ROWS_MAX {
            below += 1;
            let Some(at) = edge_of(below, false) else {
                break;
            };
            let (text, _, ends) = run(at);
            whole.push_str(&text);
            down = ends;
        }
        if uri.starts_with(&whole) {
            whole
        } else {
            shown
        }
    }
}
