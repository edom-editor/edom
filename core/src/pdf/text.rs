//! The text of a PDF as the core sees it: each page's characters with their boxes, as the
//! host's PDF library extracted them, made into lines, words and paragraphs for the
//! motions. Nothing here knows PDFKit; tests make pages by hand ([`PdfPageText::lines`]).
//!
//! Coordinates are the page's own: points, origin at the bottom-left corner, y up.

/// A rectangle on a page, in points from its bottom-left corner.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PdfRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl PdfRect {
    pub fn new(x: f32, y: f32, width: f32, height: f32) -> PdfRect {
        PdfRect {
            x,
            y,
            width,
            height,
        }
    }

    /// A character with no box (a line break, a space PDFKit made up).
    pub fn is_empty(&self) -> bool {
        self.width <= 0.0 && self.height <= 0.0
    }

    pub fn top(&self) -> f32 {
        self.y + self.height
    }

    pub fn right(&self) -> f32 {
        self.x + self.width
    }

    pub fn center_x(&self) -> f32 {
        self.x + self.width / 2.0
    }

    pub fn center_y(&self) -> f32 {
        self.y + self.height / 2.0
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x <= self.right() && y >= self.y && y <= self.top()
    }

    fn union(&self, other: &PdfRect) -> PdfRect {
        if self.is_empty() {
            return *other;
        }
        if other.is_empty() {
            return *self;
        }
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        PdfRect {
            x,
            y,
            width: self.right().max(other.right()) - x,
            height: self.top().max(other.top()) - y,
        }
    }
}

/// Where a link in a PDF goes.
#[derive(Debug, Clone, PartialEq)]
pub enum PdfLinkTarget {
    /// An address outside the document.
    Url(String),
    /// A place in the document: a page (from 0) and the height on it, if the link says.
    Page { page: usize, y: Option<f32> },
}

/// A link of a page: the area that is clicked and where it goes.
#[derive(Debug, Clone, PartialEq)]
pub struct PdfLink {
    pub rect: PdfRect,
    pub target: PdfLinkTarget,
}

/// The text of one page as the host extracted it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PdfPageText {
    /// The page's characters in reading order, line breaks included.
    pub text: String,
    /// The box of each character of `text`, by character (not byte).
    pub boxes: Vec<PdfRect>,
    /// The page's size in points.
    pub width: f32,
    pub height: f32,
    pub links: Vec<PdfLink>,
}

impl PdfPageText {
    /// A page made of lines of text set in a plain monospaced way, for tests and examples:
    /// each line `(x, y, size, text)` has characters `size * 0.5` wide from `x`, with the
    /// baseline at `y`; lines are separated by `\n`.
    pub fn lines(width: f32, height: f32, lines: &[(f32, f32, f32, &str)]) -> PdfPageText {
        let mut page = PdfPageText {
            width,
            height,
            ..PdfPageText::default()
        };
        for (n, (x, y, size, text)) in lines.iter().enumerate() {
            if n > 0 {
                page.text.push('\n');
                page.boxes.push(PdfRect::default());
            }
            for (i, c) in text.chars().enumerate() {
                page.text.push(c);
                #[allow(clippy::cast_precision_loss)]
                let left = x + i as f32 * size * 0.5;
                page.boxes.push(PdfRect::new(left, *y, size * 0.5, *size));
            }
        }
        page
    }
}

/// An entry of the document's outline (its table of contents).
#[derive(Debug, Clone, PartialEq)]
pub struct PdfOutlineItem {
    pub title: String,
    /// 0 for the top level.
    pub depth: usize,
    pub page: usize,
    pub y: Option<f32>,
}

/// A place in the text: a page (from 0) and a character of its text (from 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct PdfPos {
    pub page: usize,
    pub index: usize,
}

/// A run of characters on one page: `start..end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PdfRange {
    pub page: usize,
    pub start: usize,
    pub end: usize,
}

/// A line of text: characters `start..end` of a page, with the box round them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Line {
    pub page: usize,
    pub start: usize,
    pub end: usize,
    pub rect: PdfRect,
    /// A paragraph starts with this line.
    pub para: bool,
}

#[derive(Debug, Clone, Default)]
struct Page {
    chars: Vec<char>,
    boxes: Vec<PdfRect>,
    lines: Vec<Line>,
    links: Vec<PdfLink>,
    /// The page's height in points, as the host said (SyncTeX's places are measured from
    /// the top).
    height: f32,
}

/// How a visual selection is made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PdfVisual {
    Char,
    Line,
    Block,
}

/// The part of the document in view, as the host last said: the top edge and the bottom
/// edge, each a page and a height on it.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PdfViewport {
    pub top_page: usize,
    pub top_y: f32,
    pub bottom_page: usize,
    pub bottom_y: f32,
}

/// A place in the text as the motions see it: a line (of the whole document) and a
/// character of its page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Cell {
    pub line: usize,
    pub index: usize,
}

/// The text of a document: the pages that have arrived, and their lines in order.
#[derive(Debug, Clone, Default)]
pub struct PdfText {
    pages: Vec<Option<Page>>,
    /// Every line of the pages that have arrived, page by page.
    lines: Vec<Line>,
    /// For each page, the index in `lines` of its first line.
    first_line: Vec<usize>,
}

/// What a character is to a word motion: blank, part of a word, or punctuation.
fn class(c: char, big: bool) -> u8 {
    if c.is_whitespace() {
        0
    } else if big || c.is_alphanumeric() || c == '_' {
        1
    } else {
        2
    }
}

fn median(mut values: Vec<f32>) -> Option<f32> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f32::total_cmp);
    Some(values[values.len() / 2])
}

/// Make the lines of a page: a line ends at a line break, or where the next character
/// stands outside the line's height or far back to its left (another column).
fn make_lines(page: usize, chars: &[char], boxes: &[PdfRect]) -> Vec<Line> {
    let mut lines: Vec<Line> = Vec::new();
    let mut current: Option<Line> = None;
    let mut last_box: Option<PdfRect> = None;
    for (i, c) in chars.iter().enumerate() {
        if matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}' | '\u{c}') {
            lines.extend(current.take());
            last_box = None;
            continue;
        }
        let rect = boxes.get(i).copied().unwrap_or_default();
        if let (Some(line), Some(last), false) = (current.as_ref(), last_box, rect.is_empty()) {
            let center = rect.center_y();
            let tolerance = line.rect.height.max(rect.height) * 0.25;
            let outside = center < line.rect.y - tolerance || center > line.rect.top() + tolerance;
            let back = rect.x < last.x - 4.0 * last.height.max(rect.height);
            if outside || back {
                lines.extend(current.take());
            }
        }
        match current.as_mut() {
            Some(line) => {
                line.end = i + 1;
                line.rect = line.rect.union(&rect);
            }
            None => {
                current = Some(Line {
                    page,
                    start: i,
                    end: i + 1,
                    rect,
                    para: false,
                });
            }
        }
        if !rect.is_empty() {
            last_box = Some(rect);
        }
    }
    lines.extend(current);
    // A line of nothing but blanks is no line: it is the space between paragraphs.
    let blank = |line: &Line| {
        chars[line.start..line.end]
            .iter()
            .all(|c| c.is_whitespace())
    };
    let mut kept: Vec<Line> = Vec::with_capacity(lines.len());
    let mut after_blank = false;
    for line in lines {
        if blank(&line) {
            after_blank = true;
            continue;
        }
        let mut line = line;
        line.para = after_blank;
        after_blank = false;
        kept.push(line);
    }
    mark_paragraphs(&mut kept, chars);
    kept
}

/// Decide which lines start a paragraph: after a blank line, after a gap taller than the
/// page's usual gap between lines, at a change of type size, or where a line starts
/// further right than the line before (the indent of a paragraph's first line) while
/// the line before starts at the column's left edge.
fn mark_paragraphs(lines: &mut [Line], chars: &[char]) {
    if lines.is_empty() {
        return;
    }
    // The page's left margin: the leftmost start of a line.
    let margin = lines_left(lines);
    let gaps: Vec<f32> = lines
        .windows(2)
        .filter_map(|pair| {
            let gap = pair[0].rect.y - pair[1].rect.top();
            let height = pair[1].rect.height.max(1.0);
            (gap > -height * 0.5 && gap < height * 2.0).then_some(gap)
        })
        .collect();
    let usual = median(gaps).unwrap_or(0.0);
    // The first line of a page starts a paragraph if it is indented from the margin.
    let first = &mut lines[0];
    if first.rect.x > margin + first.rect.height * 0.8 {
        first.para = true;
    }
    for i in 1..lines.len() {
        let (before, line) = (lines[i - 1], lines[i]);
        let height = line.rect.height.max(1.0);
        let below = line.rect.top() <= before.rect.y + height * 0.5;
        let gap = before.rect.y - line.rect.top();
        let gapped = below && gap > usual + height * 0.6;
        let resized = (line.rect.height - before.rect.height).abs()
            > before.rect.height.max(line.rect.height) * 0.2;
        // The same column: the lines' left edges are near each other.
        let column = (line.rect.x - before.rect.x).abs() < height * 6.0;
        let indented = below
            && column
            && line.rect.x > before.rect.x + height * 0.8
            && (before.rect.x - margin).abs() < height * 0.8;
        // A line that starts below a short one, which ended before the column's right.
        let after_short = below
            && column
            && before.rect.right() < line.rect.right() - height * 4.0
            && ends_sentence(&chars[before.start..before.end]);
        if gapped || resized || indented || after_short {
            lines[i].para = true;
        }
    }
}

fn ends_sentence(chars: &[char]) -> bool {
    chars
        .iter()
        .rev()
        .find(|c| !c.is_whitespace())
        .is_some_and(|c| matches!(c, '.' | ':' | '!' | '?' | ')' | '"' | '\u{201d}'))
}

fn lines_left(lines: &[Line]) -> f32 {
    lines
        .iter()
        .map(|line| line.rect.x)
        .fold(f32::INFINITY, f32::min)
}

impl PdfText {
    /// A document of `pages` pages, none of them arrived yet.
    pub fn new(pages: usize) -> PdfText {
        PdfText {
            pages: vec![None; pages],
            lines: Vec::new(),
            first_line: vec![0; pages],
        }
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// How many pages have arrived.
    pub fn pages_arrived(&self) -> usize {
        self.pages.iter().filter(|page| page.is_some()).count()
    }

    pub fn has_page(&self, page: usize) -> bool {
        self.pages.get(page).is_some_and(Option::is_some)
    }

    /// Take in the text of page `index`.
    pub fn set_page(&mut self, index: usize, text: PdfPageText) {
        // See spec/web/pdf#R77.
        // The table is the size `Opened` said: a page past it is not taken, never grown
        // to (an index near `usize::MAX` would abort on allocation).
        if index >= self.pages.len() {
            return;
        }
        let chars: Vec<char> = text.text.chars().collect();
        let mut boxes = text.boxes;
        boxes.resize(chars.len(), PdfRect::default());
        let lines = make_lines(index, &chars, &boxes);
        self.pages[index] = Some(Page {
            chars,
            boxes,
            lines,
            links: text.links,
            height: text.height,
        });
        self.lines.clear();
        for (n, page) in self.pages.iter().enumerate() {
            self.first_line[n] = self.lines.len();
            if let Some(page) = page {
                self.lines.extend_from_slice(&page.lines);
            }
        }
        if let Some(first) = self.lines.first_mut() {
            first.para = true;
        }
    }

    /// The height of page `page` in points, once it has arrived and when it is a usable
    /// number above 0.
    pub fn page_height(&self, page: usize) -> Option<f32> {
        let height = self.page(page)?.height;
        (height.is_finite() && height > 0.0).then_some(height)
    }

    pub(crate) fn lines(&self) -> &[Line] {
        &self.lines
    }

    fn page(&self, page: usize) -> Option<&Page> {
        self.pages.get(page)?.as_ref()
    }

    /// The character at `pos`, if the page has arrived and has it.
    pub fn char_at(&self, pos: PdfPos) -> Option<char> {
        self.page(pos.page)?.chars.get(pos.index).copied()
    }

    /// The box of the character at `pos`.
    pub fn box_at(&self, pos: PdfPos) -> Option<PdfRect> {
        self.page(pos.page)?.boxes.get(pos.index).copied()
    }

    /// The links of a page.
    pub fn links(&self, page: usize) -> &[PdfLink] {
        self.page(page).map_or(&[], |page| &page.links)
    }

    /// The characters of a page in `start..end`.
    pub fn slice(&self, page: usize, start: usize, end: usize) -> String {
        self.page(page).map_or_else(String::new, |page| {
            let end = end.min(page.chars.len());
            page.chars[start.min(end)..end].iter().collect()
        })
    }

    // ----- cells -------------------------------------------------------------------------

    /// The line `pos` is in, or the nearest line after it on its page, or the page's last.
    pub(crate) fn cell_of(&self, pos: PdfPos) -> Option<Cell> {
        if self.lines.is_empty() {
            return None;
        }
        let Some(page) = self.page(pos.page) else {
            // A page that has not arrived: the nearest line before it.
            let line = self
                .first_line
                .get(pos.page)
                .copied()
                .unwrap_or(self.lines.len());
            let line = line.min(self.lines.len()).saturating_sub(1);
            let line = if line < self.lines.len() { line } else { 0 };
            return Some(self.line_start(line));
        };
        if page.lines.is_empty() {
            let line = self.first_line[pos.page]
                .min(self.lines.len())
                .saturating_sub(1);
            return Some(self.line_start(line));
        }
        let first = self.first_line[pos.page];
        let n = page
            .lines
            .iter()
            .position(|line| pos.index < line.end)
            .unwrap_or(page.lines.len() - 1);
        let line = page.lines[n];
        let index = pos.index.clamp(line.start, line.end - 1);
        Some(Cell {
            line: first + n,
            index,
        })
    }

    pub(crate) fn pos_of(&self, cell: Cell) -> PdfPos {
        PdfPos {
            page: self.lines[cell.line].page,
            index: cell.index,
        }
    }

    fn line_start(&self, line: usize) -> Cell {
        Cell {
            line,
            index: self.lines[line].start,
        }
    }

    fn line_end(&self, line: usize) -> Cell {
        Cell {
            line,
            index: self.lines[line].end - 1,
        }
    }

    fn ch(&self, cell: Cell) -> char {
        self.char_at(self.pos_of(cell)).unwrap_or(' ')
    }

    fn next(&self, cell: Cell) -> Option<Cell> {
        let line = self.lines[cell.line];
        if cell.index + 1 < line.end {
            Some(Cell {
                line: cell.line,
                index: cell.index + 1,
            })
        } else if cell.line + 1 < self.lines.len() {
            Some(self.line_start(cell.line + 1))
        } else {
            None
        }
    }

    fn prev(&self, cell: Cell) -> Option<Cell> {
        let line = self.lines[cell.line];
        if cell.index > line.start {
            Some(Cell {
                line: cell.line,
                index: cell.index - 1,
            })
        } else if cell.line > 0 {
            Some(self.line_end(cell.line - 1))
        } else {
            None
        }
    }

    fn first_non_blank(&self, line: usize) -> Cell {
        let l = self.lines[line];
        let index = (l.start..l.end)
            .find(|i| {
                !self
                    .char_at(PdfPos {
                        page: l.page,
                        index: *i,
                    })
                    .is_some_and(char::is_whitespace)
            })
            .unwrap_or(l.start);
        Cell { line, index }
    }

    /// The character of `line` nearest to the height-free position `x`.
    fn at_x(&self, line: usize, x: f32) -> Cell {
        let l = self.lines[line];
        let mut best = l.start;
        let mut best_distance = f32::INFINITY;
        for index in l.start..l.end {
            let Some(rect) = self.box_at(PdfPos {
                page: l.page,
                index,
            }) else {
                continue;
            };
            if rect.is_empty() {
                continue;
            }
            let distance = if rect.x <= x && x <= rect.right() {
                0.0
            } else {
                (rect.center_x() - x).abs()
            };
            if distance < best_distance {
                best_distance = distance;
                best = index;
            }
        }
        Cell { line, index: best }
    }

    /// Where a character is across, for keeping the column on `j` and `k`.
    pub(crate) fn x_of(&self, cell: Cell) -> f32 {
        let pos = self.pos_of(cell);
        match self.box_at(pos).filter(|rect| !rect.is_empty()) {
            Some(rect) => rect.center_x(),
            None => self.lines[cell.line].rect.x,
        }
    }

    // ----- motions -----------------------------------------------------------------------

    pub(crate) fn right(&self, cell: Cell, count: usize) -> Cell {
        let line = self.lines[cell.line];
        Cell {
            line: cell.line,
            index: (cell.index + count).min(line.end - 1),
        }
    }

    pub(crate) fn left(&self, cell: Cell, count: usize) -> Cell {
        let line = self.lines[cell.line];
        Cell {
            line: cell.line,
            index: cell.index.saturating_sub(count).max(line.start),
        }
    }

    /// `count` lines down (up if negative), at the character nearest to `x`.
    pub(crate) fn line_move(&self, cell: Cell, count: i64, x: f32) -> Cell {
        let last = self.lines.len() as i64 - 1;
        let line = (cell.line as i64 + count).clamp(0, last) as usize;
        self.at_x(line, x)
    }

    pub(crate) fn line_first(&self, cell: Cell) -> Cell {
        self.line_start(cell.line)
    }

    pub(crate) fn line_first_non_blank(&self, cell: Cell) -> Cell {
        self.first_non_blank(cell.line)
    }

    pub(crate) fn line_last(&self, cell: Cell) -> Cell {
        self.line_end(cell.line)
    }

    /// The start of the first line of the document, or of page `page`.
    pub(crate) fn start(&self, page: Option<usize>) -> Option<Cell> {
        if self.lines.is_empty() {
            return None;
        }
        match page {
            None => Some(self.first_non_blank(0)),
            Some(page) => {
                let line = (page..self.pages.len())
                    .find(|p| self.page(*p).is_some_and(|page| !page.lines.is_empty()))
                    .map(|p| self.first_line[p])
                    .unwrap_or(self.lines.len() - 1);
                Some(self.first_non_blank(line))
            }
        }
    }

    /// The start of the document's last line.
    pub(crate) fn end(&self) -> Option<Cell> {
        (!self.lines.is_empty()).then(|| self.first_non_blank(self.lines.len() - 1))
    }

    pub(crate) fn word_forward(&self, cell: Cell, big: bool) -> Cell {
        let mut cur = cell;
        let start = class(self.ch(cur), big);
        loop {
            let Some(next) = self.next(cur) else {
                return cur;
            };
            let crossed = next.line != cur.line;
            cur = next;
            if crossed || start == 0 || class(self.ch(cur), big) != start {
                break;
            }
        }
        while class(self.ch(cur), big) == 0 {
            let Some(next) = self.next(cur) else {
                return cur;
            };
            cur = next;
        }
        cur
    }

    pub(crate) fn word_end(&self, cell: Cell, big: bool) -> Cell {
        let Some(mut cur) = self.next(cell) else {
            return cell;
        };
        while class(self.ch(cur), big) == 0 {
            let Some(next) = self.next(cur) else {
                return cur;
            };
            cur = next;
        }
        let kind = class(self.ch(cur), big);
        while let Some(next) = self.next(cur) {
            if next.line != cur.line || class(self.ch(next), big) != kind {
                break;
            }
            cur = next;
        }
        cur
    }

    pub(crate) fn word_backward(&self, cell: Cell, big: bool) -> Cell {
        let Some(mut cur) = self.prev(cell) else {
            return cell;
        };
        while class(self.ch(cur), big) == 0 {
            let Some(prev) = self.prev(cur) else {
                return cur;
            };
            cur = prev;
        }
        let kind = class(self.ch(cur), big);
        while let Some(prev) = self.prev(cur) {
            if prev.line != cur.line || class(self.ch(prev), big) != kind {
                break;
            }
            cur = prev;
        }
        cur
    }

    /// The line that starts the paragraph `line` is in.
    fn para_start_of(&self, line: usize) -> usize {
        (0..=line).rev().find(|l| self.lines[*l].para).unwrap_or(0)
    }

    /// The line that starts the paragraph after the one `line` is in, if there is one.
    fn next_para(&self, line: usize) -> Option<usize> {
        (line + 1..self.lines.len()).find(|l| self.lines[*l].para)
    }

    /// `}`: the start of the next paragraph, or the end of the document.
    pub(crate) fn para_forward(&self, cell: Cell) -> Cell {
        match self.next_para(cell.line) {
            Some(line) => self.first_non_blank(line),
            None => self.line_end(self.lines.len() - 1),
        }
    }

    /// `{`: the start of this paragraph, or of the one before when already there.
    pub(crate) fn para_backward(&self, cell: Cell) -> Cell {
        let start = self.para_start_of(cell.line);
        let here = self.first_non_blank(start);
        if cell > here {
            return here;
        }
        if start == 0 {
            return self.line_start(0);
        }
        self.first_non_blank(self.para_start_of(start - 1))
    }

    /// `}` in visual state: the last character of this paragraph, or of the next one when
    /// already there.
    pub(crate) fn para_end(&self, cell: Cell) -> Cell {
        let end_of = |line: usize| match self.next_para(line) {
            Some(next) => self.line_end(next - 1),
            None => self.line_end(self.lines.len() - 1),
        };
        let end = end_of(cell.line);
        if cell < end {
            return end;
        }
        match self.next_para(cell.line) {
            Some(next) => end_of(next),
            None => end,
        }
    }

    // ----- what is in view ---------------------------------------------------------------

    /// The lines in view, first to last.
    pub(crate) fn visible_lines(&self, view: &PdfViewport) -> Option<(usize, usize)> {
        let shown = |line: &Line| {
            let after_top = line.page > view.top_page
                || (line.page == view.top_page && line.rect.top() <= view.top_y + 1.0);
            let before_bottom = line.page < view.bottom_page
                || (line.page == view.bottom_page && line.rect.y >= view.bottom_y - 1.0);
            after_top && before_bottom
        };
        let first = self.lines.iter().position(shown)?;
        let last = self.lines.iter().rposition(shown)?;
        Some((first, last))
    }

    pub(crate) fn line_cell(&self, line: usize) -> Cell {
        self.first_non_blank(line.min(self.lines.len().saturating_sub(1)))
    }

    pub(crate) fn line_count(&self) -> usize {
        self.lines.len()
    }

    // ----- selections --------------------------------------------------------------------

    /// The runs of characters a visual selection from `anchor` to `cursor` covers, one or
    /// more a line.
    pub(crate) fn selection(&self, anchor: Cell, cursor: Cell, how: PdfVisual) -> Vec<PdfRange> {
        let (from, to) = if anchor <= cursor {
            (anchor, cursor)
        } else {
            (cursor, anchor)
        };
        let mut ranges = Vec::new();
        match how {
            PdfVisual::Char | PdfVisual::Line => {
                for line in from.line..=to.line {
                    let l = self.lines[line];
                    let (start, end) = match how {
                        PdfVisual::Line => (l.start, l.end),
                        _ => (
                            if line == from.line {
                                from.index
                            } else {
                                l.start
                            },
                            if line == to.line { to.index + 1 } else { l.end },
                        ),
                    };
                    ranges.push(PdfRange {
                        page: l.page,
                        start,
                        end,
                    });
                }
            }
            PdfVisual::Block => {
                let (a, b) = (self.x_span(anchor), self.x_span(cursor));
                let (left, right) = (a.0.min(b.0), a.1.max(b.1));
                for line in from.line..=to.line {
                    let l = self.lines[line];
                    let inside: Vec<usize> = (l.start..l.end)
                        .filter(|index| {
                            self.box_at(PdfPos {
                                page: l.page,
                                index: *index,
                            })
                            .is_some_and(|rect| {
                                !rect.is_empty()
                                    && rect.center_x() >= left
                                    && rect.center_x() <= right
                            })
                        })
                        .collect();
                    if let (Some(first), Some(last)) = (inside.first(), inside.last()) {
                        ranges.push(PdfRange {
                            page: l.page,
                            start: *first,
                            end: last + 1,
                        });
                    }
                }
            }
        }
        ranges
    }

    fn x_span(&self, cell: Cell) -> (f32, f32) {
        let pos = self.pos_of(cell);
        match self.box_at(pos).filter(|rect| !rect.is_empty()) {
            Some(rect) => (rect.x, rect.right()),
            None => {
                let x = self.lines[cell.line].rect.x;
                (x, x)
            }
        }
    }

    /// The text of `ranges`, a line of text for each.
    pub fn text_of(&self, ranges: &[PdfRange]) -> String {
        ranges
            .iter()
            .map(|range| self.slice(range.page, range.start, range.end))
            .collect::<Vec<_>>()
            .join("\n")
    }

    // ----- search ------------------------------------------------------------------------

    /// Every match of `pattern` in the text, lines joined by a space; case is ignored
    /// unless the pattern has a capital letter. At most `limit`.
    pub(crate) fn find_all(&self, pattern: &str, limit: usize) -> Vec<(Cell, Cell)> {
        let fold = !pattern.chars().any(char::is_uppercase);
        let norm = |c: char| {
            if fold {
                c.to_lowercase().next().unwrap_or(c)
            } else {
                c
            }
        };
        let wanted: Vec<char> = pattern.chars().map(norm).collect();
        if wanted.is_empty() {
            return Vec::new();
        }
        // The text with a space between lines, and where each character came from.
        let mut text: Vec<char> = Vec::new();
        let mut from: Vec<Option<Cell>> = Vec::new();
        for (n, line) in self.lines.iter().enumerate() {
            if n > 0 {
                text.push(' ');
                from.push(None);
            }
            for index in line.start..line.end {
                let c = self
                    .char_at(PdfPos {
                        page: line.page,
                        index,
                    })
                    .unwrap_or(' ');
                text.push(norm(c));
                from.push(Some(Cell { line: n, index }));
            }
        }
        let mut found = Vec::new();
        let mut i = 0;
        while i + wanted.len() <= text.len() && found.len() < limit {
            if text[i..i + wanted.len()] == wanted[..] {
                let start = from[i..i + wanted.len()].iter().find_map(|c| *c);
                let end = from[i..i + wanted.len()].iter().rev().find_map(|c| *c);
                if let (Some(start), Some(end)) = (start, end) {
                    found.push((start, end));
                }
                i += wanted.len();
            } else {
                i += 1;
            }
        }
        found
    }

    /// The link whose area holds the character at `cell`, and the text under that area.
    pub(crate) fn link_at(&self, cell: Cell) -> Option<(PdfLink, String)> {
        let pos = self.pos_of(cell);
        let rect = self.box_at(pos).filter(|rect| !rect.is_empty())?;
        let page = self.page(pos.page)?;
        let link = page
            .links
            .iter()
            .find(|link| link.rect.contains(rect.center_x(), rect.center_y()))?
            .clone();
        let text: String = page
            .chars
            .iter()
            .zip(&page.boxes)
            .filter(|(_, b)| !b.is_empty() && link.rect.contains(b.center_x(), b.center_y()))
            .map(|(c, _)| *c)
            .collect();
        Some((link, text))
    }

    /// The text under the first link to `url`, in page order from `from` over the pages
    /// that have arrived (and then those before it): what a click on a link to `url` is
    /// checked against, as `RET` on it is (spec/web/pdf.md#R114). `None` when no arrived
    /// page has such a link.
    pub(crate) fn link_text_for_url(&self, url: &str, from: usize) -> Option<String> {
        let count = self.page_count();
        (0..count)
            .map(|n| (from.min(count.saturating_sub(1)) + n) % count.max(1))
            .filter_map(|index| Some((index, self.page(index)?)))
            .find_map(|(_, page)| {
                let link = page
                    .links
                    .iter()
                    .find(|link| matches!(&link.target, PdfLinkTarget::Url(u) if u == url))?;
                Some(
                    page.chars
                        .iter()
                        .zip(&page.boxes)
                        .filter(|(_, b)| {
                            !b.is_empty() && link.rect.contains(b.center_x(), b.center_y())
                        })
                        .map(|(c, _)| *c)
                        .collect(),
                )
            })
    }

    /// The first line at or below height `y` of `page` (the first of the page without one).
    pub(crate) fn line_at(&self, page: usize, y: Option<f32>) -> Option<Cell> {
        let p = self.page(page)?;
        if p.lines.is_empty() {
            return self.start(Some(page));
        }
        let n = match y {
            Some(y) => p
                .lines
                .iter()
                .position(|line| line.rect.y <= y + 1.0)
                .unwrap_or(p.lines.len() - 1),
            None => 0,
        };
        Some(self.first_non_blank(self.first_line[page] + n))
    }

    /// The character at point (`x`, `y`) of `page`, or the nearest one on the nearest line.
    pub fn pos_at_point(&self, page: usize, x: f32, y: f32) -> Option<PdfPos> {
        let p = self.page(page)?;
        let n = p
            .lines
            .iter()
            .enumerate()
            .min_by(|a, b| {
                let d = |line: &Line| {
                    if y >= line.rect.y && y <= line.rect.top() {
                        0.0
                    } else {
                        (line.rect.center_y() - y).abs()
                    }
                };
                d(a.1).total_cmp(&d(b.1))
            })?
            .0;
        Some(self.pos_of(self.at_x(self.first_line[page] + n, x)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The two pages of the windowed tests' `text_pdf()` as PDFKit extracted them: tight
    /// ink boxes, spaces with no height, a period a point tall.
    fn pdfkit_doc() -> PdfText {
        let fixture = include_str!("testdata/pdfkit-paras.txt");
        let mut pages: Vec<PdfPageText> = Vec::new();
        let mut lines = fixture.lines().filter(|line| !line.starts_with('#'));
        while let Some(line) = lines.next() {
            if line == "page" {
                let text = lines.next().unwrap().replace("\\n", "\n");
                pages.push(PdfPageText {
                    text,
                    width: 612.0,
                    height: 792.0,
                    ..PdfPageText::default()
                });
                continue;
            }
            let v: Vec<f32> = line.split(' ').map(|n| n.parse().unwrap()).collect();
            let page = pages.last_mut().unwrap();
            page.boxes.push(PdfRect::new(v[0], v[1], v[2], v[3]));
        }
        let mut text = PdfText::new(pages.len());
        for (i, page) in pages.into_iter().enumerate() {
            text.set_page(i, page);
        }
        text
    }

    /// PDFKit's real text and boxes make the PDF's lines and paragraphs, so `}` and `v }`
    /// go where the windowed test expects (WV-0060).
    // spec: web/pdf#R10, web/pdf#R11, web/pdf#R12, web/pdf#R13, web/pdf#R14, web/pdf#R24
    #[test]
    fn paragraphs_of_pdfkit_text() {
        let text = pdfkit_doc();
        let lines: Vec<(usize, String, bool)> = text
            .lines()
            .iter()
            .map(|l| (l.page, text.slice(l.page, l.start, l.end), l.para))
            .collect();
        let expected = [
            (0, "Alpha beta gamma delta.", true),
            (0, "Epsilon zeta eta theta.", false),
            (0, "Second paragraph starts here", true),
            (0, "and ends on this line.", false),
            // Not indented: it goes on with the page before's last paragraph.
            (1, "The second page has text.", false),
            (1, "Another paragraph at last.", true),
        ];
        let expected: Vec<(usize, String, bool)> = expected
            .iter()
            .map(|(page, s, para)| (*page, (*s).to_owned(), *para))
            .collect();
        assert_eq!(lines, expected);
        // From "beta": `}` to "Second"; `v }` to the paragraph's end, which is on the next
        // page as its first line goes on with it.
        let beta = text.right(text.line_start(0), 6);
        let next = text.para_forward(beta);
        assert_eq!(text.pos_of(next), PdfPos { page: 0, index: 48 });
        let end = text.para_end(next);
        assert_eq!(text.pos_of(end), PdfPos { page: 1, index: 24 });
        let selection = text.selection(next, end, PdfVisual::Char);
        assert_eq!(
            text.text_of(&selection),
            "Second paragraph starts here\nand ends on this line.\nThe second page has text."
        );
    }

    fn doc() -> PdfText {
        let mut text = PdfText::new(2);
        text.set_page(
            0,
            PdfPageText::lines(
                612.0,
                792.0,
                &[
                    (72.0, 700.0, 10.0, "Alpha beta, gamma."),
                    (72.0, 686.0, 10.0, "Delta epsilon zeta."),
                    (82.0, 672.0, 10.0, "Second paragraph starts"),
                    (72.0, 658.0, 10.0, "here and ends."),
                ],
            ),
        );
        text.set_page(
            1,
            PdfPageText::lines(
                612.0,
                792.0,
                &[
                    (72.0, 700.0, 10.0, "Page two text."),
                    (72.0, 660.0, 10.0, "After a gap."),
                ],
            ),
        );
        text
    }

    // spec: web/pdf#R10, web/pdf#R11, web/pdf#R12, web/pdf#R13, web/pdf#R14
    #[test]
    fn lines_and_paragraphs_come_from_the_boxes() {
        let text = doc();
        assert_eq!(text.line_count(), 6);
        let paras: Vec<bool> = text.lines().iter().map(|l| l.para).collect();
        assert_eq!(paras, [true, false, true, false, false, true]);
    }

    // spec: web/pdf#R15, web/pdf#R22
    #[test]
    fn words_move_over_lines() {
        let text = doc();
        let start = text.start(None).unwrap();
        let w = text.word_forward(start, false);
        assert_eq!(text.ch(w), 'b');
        let w = text.word_forward(w, false);
        assert_eq!(text.ch(w), ',');
        let big = text.word_forward(text.word_forward(start, true), true);
        assert_eq!(text.ch(big), 'g');
        // The last word of a line goes to the next line.
        let end = text.line_last(start);
        let next = text.word_forward(end, false);
        assert_eq!((next.line, text.ch(next)), (1, 'D'));
        let back = text.word_backward(next, false);
        assert_eq!((back.line, text.ch(back)), (0, '.'));
        let e = text.word_end(start, false);
        assert_eq!(text.ch(e), 'a');
        assert_eq!(e.index, 4);
    }

    // spec: web/pdf#R24
    #[test]
    fn paragraph_motions() {
        let text = doc();
        let start = text.start(None).unwrap();
        let next = text.para_forward(start);
        assert_eq!((next.line, text.ch(next)), (2, 'S'));
        let next = text.para_forward(next);
        assert_eq!((next.line, text.ch(next)), (5, 'A'));
        let back = text.para_backward(next);
        assert_eq!(back.line, 2);
        let mid = text.right(text.line_start(3), 2);
        assert_eq!(text.para_backward(mid).line, 2);
        let end = text.para_end(start);
        assert_eq!((end.line, text.ch(end)), (1, '.'));
        let end = text.para_end(end);
        assert_eq!(end.line, 4);
    }

    // spec: web/pdf#R30, web/pdf#R31, web/pdf#R32, web/pdf#R33
    #[test]
    fn selections_and_their_text() {
        let text = doc();
        let a = text.right(text.line_start(0), 6);
        let b = text.right(text.line_start(1), 4);
        let chars = text.selection(a, b, PdfVisual::Char);
        assert_eq!(text.text_of(&chars), "beta, gamma.\nDelta");
        let lines = text.selection(b, a, PdfVisual::Line);
        assert_eq!(
            text.text_of(&lines),
            "Alpha beta, gamma.\nDelta epsilon zeta."
        );
        let block = text.selection(
            text.line_start(0),
            text.right(text.line_start(1), 4),
            PdfVisual::Block,
        );
        assert_eq!(text.text_of(&block), "Alpha\nDelta");
    }

    // spec: web/pdf#R35, web/pdf#R36, web/pdf#R37, web/pdf#R38
    #[test]
    fn search_ignores_case_and_crosses_lines() {
        let text = doc();
        let found = text.find_all("gamma. delta", 10);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0.line, 0);
        assert_eq!(found[0].1.line, 1);
        assert!(text.find_all("Gamma", 10).is_empty());
        assert_eq!(text.find_all("a", 100).len(), 16);
    }

    // spec: web/pdf#R21
    #[test]
    fn columns_keep_on_j_and_k() {
        let text = doc();
        let a = text.right(text.line_start(0), 6);
        let x = text.x_of(a);
        let down = text.line_move(a, 1, x);
        assert_eq!(down.index - text.lines()[1].start, 6);
        let page_two = text.line_move(a, 4, x);
        assert_eq!(text.pos_of(page_two).page, 1);
    }
}
