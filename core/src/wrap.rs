//! Soft wrapping: where the lines of a buffer in `visual-line-mode` break into screen rows
//! (docs/design/decisions/engine.md, EN-0007).
//!
//! A line is broken at a window's width in columns, after the blanks that end a word; a
//! word longer than a row is broken anywhere. Blanks at a break stay at the end of the row
//! they follow, past its edge if need be, as Emacs's word wrap leaves them in the fringe.
//! Widths are in cells of the monospace font: one for most characters, two for wide ones
//! (CJK, emoji), none for combining marks, and a tab to the next stop counted from the start
//! of its row (the engine shapes each row by itself).
//!
//! The text is never changed. A buffer in the mode keeps, for each width a window shows it
//! at, how many rows each of its lines takes ([`WrapCache`]); the edit that changes lines
//! updates those lines only, and the rows before a line are summed lazily. That is what turns
//! a scroll position in rows into a line and back without wrapping the whole buffer again.

use std::sync::Mutex;

use ropey::{Rope, RopeSlice};

use edom_protocol::{BufferId, Effect, WireError};

use crate::command::Command;
use crate::editor::Editor;
use crate::here;
use crate::mode::Mode;
use crate::Buffer;

/// Tab stops are every this many cells, as in the engine's layout of a line.
pub const TAB_WIDTH: usize = 8;

/// Widths a buffer keeps row counts for: more windows at other widths are wrapped again.
const KEPT_WIDTHS: usize = 4;

/// How many cells `c` takes in the monospace font.
pub fn char_cells(c: char) -> usize {
    let u = c as u32;
    if u < 0x300 {
        return 1;
    }
    match u {
        // Combining marks, zero-width spaces and joiners, variation selectors.
        0x0300..=0x036F
        | 0x0483..=0x0489
        | 0x0591..=0x05BD
        | 0x0610..=0x061A
        | 0x064B..=0x065F
        | 0x200B..=0x200F
        | 0x2028..=0x202E
        | 0x2060..=0x2064
        | 0x20D0..=0x20FF
        | 0xFE00..=0xFE0F
        | 0xFE20..=0xFE2F
        | 0xFEFF
        | 0xE0100..=0xE01EF => 0,
        // East Asian wide and fullwidth, and the emoji blocks.
        0x1100..=0x115F
        | 0x2E80..=0x303E
        | 0x3041..=0x33FF
        | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF
        | 0xA000..=0xA4CF
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x1F300..=0x1F64F
        | 0x1F900..=0x1F9FF
        | 0x20000..=0x3FFFD => 2,
        _ => 1,
    }
}

/// The cells of `c` at column `col` of a row.
fn cells_at(c: char, col: usize) -> usize {
    if c == '\t' {
        TAB_WIDTH - col % TAB_WIDTH
    } else {
        char_cells(c)
    }
}

fn is_blank(c: char) -> bool {
    c == ' ' || c == '\t'
}

/// Walk a line's characters (without its line break) and call `row` with the character
/// index where each row after the first starts, for rows `width` cells wide.
fn each_break(chars: impl Iterator<Item = char>, width: usize, mut row: impl FnMut(usize)) {
    let width = width.max(1);
    // Cells in the current row, where it starts, and the last place it may break: the
    // first character after blanks that follow text in the row, with the cells before it.
    let mut col = 0;
    let mut start = 0;
    let mut text = false;
    let mut after_blank = false;
    let mut chance: Option<(usize, usize)> = None;
    for (i, c) in chars.enumerate() {
        let w = cells_at(c, col);
        if is_blank(c) {
            // Blanks hang past the edge: a row never starts with the blanks of a break.
            col += w;
            after_blank = text;
            continue;
        }
        if after_blank {
            chance = Some((i, col));
            after_blank = false;
        }
        if col + w > width && i > start {
            match chance.filter(|(at, _)| *at > start) {
                Some((at, before)) => {
                    // The word since `at` goes down whole; it has no blanks, so no tabs.
                    row(at);
                    start = at;
                    col -= before;
                }
                None => {
                    row(i);
                    start = i;
                    col = 0;
                }
            }
            chance = None;
            // A word longer than the row: break it where it reaches the edge.
            if col + w > width && i > start {
                row(i);
                start = i;
                col = 0;
            }
        }
        text = true;
        col += w;
    }
}

/// Where the rows of `line` (one line of text, without its break) start after the first,
/// as character indices of the line, in rows `width` cells wide.
pub fn line_breaks(line: &str, width: usize) -> Vec<usize> {
    let mut out = Vec::new();
    each_break(line.chars(), width, |at| out.push(at));
    out
}

/// How many rows a line of a rope takes. Lines no longer than the row in bytes and without a
/// tab take one row without being looked at (a character takes no more cells than bytes,
/// except a tab).
fn rows_of_slice(line: RopeSlice<'_>, width: usize) -> usize {
    COUNTED.with(|c| c.set(c.get() + 1));
    let bytes = line.len_bytes();
    if bytes <= width && !line.chunks().any(|chunk| chunk.contains('\t')) {
        return 1;
    }
    let mut rows = 1;
    each_break(line.chars().filter(|c| *c != '\n'), width, |_| rows += 1);
    rows
}

thread_local! {
    static COUNTED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// How many lines this thread has counted the rows of (a measure for benches).
pub fn lines_counted() -> u64 {
    COUNTED.with(std::cell::Cell::get)
}

/// Line `line` of `rope` without its line break.
fn rope_line(rope: &Rope, line: usize) -> RopeSlice<'_> {
    let slice = rope.line(line);
    let len = slice.len_chars();
    if len > 0 && slice.char(len - 1) == '\n' {
        slice.slice(..len - 1)
    } else {
        slice
    }
}

/// The rows of a line as character ranges of the line: from its breaks and its length.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LineRows {
    /// Where the rows after the first start.
    pub breaks: Vec<usize>,
    /// The line's length in characters.
    pub len: usize,
}

impl LineRows {
    /// The rows of `line` (no line break) at `width` cells.
    pub fn of(line: &str, width: usize) -> LineRows {
        LineRows {
            breaks: line_breaks(line, width),
            len: line.chars().count(),
        }
    }

    /// [`LineRows::of`] a line's characters, not copied into a string.
    pub fn of_chars(chars: impl Iterator<Item = char>, width: usize) -> LineRows {
        let mut breaks = Vec::new();
        let mut len = 0;
        each_break(chars.inspect(|_| len += 1), width, |at| breaks.push(at));
        LineRows { breaks, len }
    }

    /// How many rows.
    pub fn count(&self) -> usize {
        self.breaks.len() + 1
    }

    /// The row character `index` of the line is shown on: a break starts the row after it;
    /// the end of the line is on the last row.
    pub fn row_of(&self, index: usize) -> usize {
        self.breaks.partition_point(|b| *b <= index)
    }

    /// The characters of row `row`, `[start, end)`; the last row ends at the line's end.
    pub fn range(&self, row: usize) -> (usize, usize) {
        let start = match row {
            0 => 0,
            _ => self.breaks.get(row - 1).copied().unwrap_or(self.len),
        };
        let end = self.breaks.get(row).copied().unwrap_or(self.len);
        (start, end)
    }

    /// Whether `row` is the line's last.
    pub fn is_last(&self, row: usize) -> bool {
        row >= self.breaks.len()
    }
}

/// A line of more than this many characters is a long line: its rows are kept
/// ([`LongRows`]), and the engine draws it a row at a time without its colours (EN-0023), as
/// it draws one in a window that does not wrap (EN-0020).
pub const LONG_ROWS: usize = edom_syntax::LONG_LINE;

/// The revision, line, its start and end, and the width the rows were broken at.
type LongRowsKey = (u64, usize, usize, usize, usize);

/// The rows of the last long line of a buffer asked for: a frame of a window on it, and the
/// motions in it, ask for the same line again and again until it changes.
#[derive(Debug, Default)]
pub(crate) struct LongRows(Mutex<Option<(LongRowsKey, std::sync::Arc<LineRows>)>>);

impl Clone for LongRows {
    fn clone(&self) -> LongRows {
        LongRows::default()
    }
}

impl LongRows {
    pub(crate) fn get_or(
        &self,
        key: LongRowsKey,
        of: impl FnOnce() -> std::sync::Arc<LineRows>,
    ) -> std::sync::Arc<LineRows> {
        let mut kept = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((k, rows)) = kept.as_ref() {
            if *k == key {
                return rows.clone();
            }
        }
        let rows = of();
        *kept = Some((key, rows.clone()));
        rows
    }
}

/// The cells from the start of `row` (`[start, end)` of `line`) to character `index` of the
/// line.
pub fn column_in_row(line: &str, start: usize, index: usize) -> usize {
    let mut col = 0;
    for c in line.chars().skip(start).take(index.saturating_sub(start)) {
        col += cells_at(c, col);
    }
    col
}

/// The character of `row` (`[start, end)` of `line`) that column `goal` is on: the last one
/// that starts at or before it. A goal past the row's end gives `end` on the line's last
/// row and the row's last character on another.
pub fn index_at_column(line: &str, (start, end): (usize, usize), last: bool, goal: usize) -> usize {
    let mut col = 0;
    for (index, c) in (start..).zip(line.chars().skip(start).take(end - start)) {
        let w = cells_at(c, col);
        if col + w > goal {
            return index;
        }
        col += w;
    }
    if last || end == start {
        end
    } else {
        end - 1
    }
}

/// A line's length as [`Lines`] keeps it: its bytes, with this bit set when it has a tab.
const TAB_BIT: u32 = 1 << 31;

/// A row count not counted yet: the line's rows are estimated from its length.
const UNCOUNTED: u32 = 0;

/// What a line's length says of its rows at `width`: one, for certain, when it is no longer
/// than the row in bytes and has no tab ([`rows_of_slice`]); else `None`.
fn surely_one(len: u32, width: usize) -> bool {
    len & TAB_BIT == 0 && len as usize <= width
}

/// The rows a line of `len` is taken to have at `width` until it is counted: its bytes over
/// the width, rounded up. Prose of one-byte characters wraps into about that many.
fn estimate(len: u32, width: usize) -> u32 {
    let bytes = (len & !TAB_BIT) as usize;
    bytes.div_ceil(width.max(1)).max(1) as u32
}

/// The length of line `line` of `rope` as [`Lines`] keeps it.
fn line_len(line: RopeSlice<'_>) -> u32 {
    let mut bytes = line.len_bytes();
    if line.len_chars() > 0 && line.char(line.len_chars() - 1) == '\n' {
        bytes -= 1;
    }
    let tab = line.chunks().any(|chunk| chunk.contains('\t'));
    (bytes.min((TAB_BIT - 1) as usize) as u32) | if tab { TAB_BIT } else { 0 }
}

/// The row counts of a buffer's lines at one width, and the rows before each line as far as
/// they have been summed. A line is counted when something asks for its rows exactly (the
/// rows of the lines drawn, motions by rows, the line a row lands on); until then its rows
/// are estimated from its length, and the sums before lines are sums of counts and
/// estimates. So a new width costs a pass over the lengths, not over the text (EN-0008).
#[derive(Debug, Clone)]
struct Counts {
    width: usize,
    /// Rows of each line; [`UNCOUNTED`] where they are estimated.
    rows: Vec<u32>,
    /// `before[i]` is the rows of the lines before line `i`; a prefix of the full table,
    /// cut back to the first line whose rows changed and extended when asked.
    before: Vec<usize>,
}

impl Counts {
    fn new(lens: &[u32], width: usize) -> Counts {
        Counts {
            width,
            rows: lens
                .iter()
                .map(|len| {
                    if surely_one(*len, width) {
                        1
                    } else {
                        UNCOUNTED
                    }
                })
                .collect(),
            before: vec![0],
        }
    }

    /// The rows line `i` counts for in the sums: its count or its estimate.
    fn value(&self, lens: &[u32], i: usize) -> usize {
        match self.rows[i] {
            UNCOUNTED => estimate(lens[i], self.width) as usize,
            n => n as usize,
        }
    }

    /// Make `before` reach line `line` (at most one past the last).
    fn sum_to(&mut self, lens: &[u32], line: usize) {
        let line = line.min(self.rows.len());
        while self.before.len() <= line {
            let i = self.before.len() - 1;
            let next = self.before[i] + self.value(lens, i);
            self.before.push(next);
        }
    }

    /// The rows of line `line`, counted if they were estimated.
    fn count(&mut self, rope: &Rope, lens: &[u32], line: usize) -> usize {
        let Some(n) = self.rows.get(line).copied() else {
            return 1;
        };
        if n != UNCOUNTED {
            return n as usize;
        }
        let counted = rows_of_slice(rope_line(rope, line), self.width) as u32;
        if counted != estimate(lens[line], self.width) {
            self.before.truncate(line + 1);
        }
        self.rows[line] = counted;
        counted as usize
    }

    /// Lines `first..=last` of the old text are lines `first..=new_last` now, of lengths
    /// `fresh`: the lines are counted again.
    fn splice(&mut self, rope: &Rope, first: usize, last: usize, new_last: usize) {
        let fresh: Vec<u32> = (first..=new_last)
            .map(|line| rows_of_slice(rope_line(rope, line), self.width) as u32)
            .collect();
        let same = last - first == new_last - first && self.rows[first..=last] == fresh[..];
        if !same {
            self.rows.splice(first..=last, fresh);
            self.before.truncate(first + 1);
        }
    }
}

/// The lengths of a buffer's lines and the row counts at the widths it is shown at.
#[derive(Debug, Clone, Default)]
struct Tables {
    /// Each line's length ([`line_len`]), or `None` until the first use.
    lens: Option<Vec<u32>>,
    widths: Vec<Counts>,
}

/// What a buffer in `visual-line-mode` keeps: its lines' lengths and row counts at the
/// widths it is shown at. Behind a lock so that a reader with a shared borrow (the
/// renderer) can fill it in; there is no contention, the editor is used from one thread.
#[derive(Debug, Default)]
pub(crate) struct WrapCache {
    tables: Mutex<Tables>,
}

impl Clone for WrapCache {
    fn clone(&self) -> WrapCache {
        WrapCache {
            tables: Mutex::new(self.lock().clone()),
        }
    }
}

impl WrapCache {
    fn lock(&self) -> std::sync::MutexGuard<'_, Tables> {
        self.tables
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Run `f` on the lengths and the counts at `width`, made if there are none, most
    /// recent first. Made counts are estimates but for the lines surely one row.
    fn with<R>(&self, rope: &Rope, width: usize, f: impl FnOnce(&mut Counts, &[u32]) -> R) -> R {
        let width = width.max(1);
        let mut tables = self.lock();
        let Tables { lens, widths } = &mut *tables;
        let lens = lens.get_or_insert_with(|| rope.lines().map(line_len).collect());
        match widths.iter().position(|c| c.width == width) {
            Some(0) => {}
            Some(i) => {
                let counts = widths.remove(i);
                widths.insert(0, counts);
            }
            None => {
                widths.insert(0, Counts::new(lens, width));
                widths.truncate(KEPT_WIDTHS);
            }
        }
        f(&mut widths[0], lens)
    }

    /// Rows line `line` takes, counted if they were estimated.
    pub(crate) fn rows(&self, rope: &Rope, width: usize, line: usize) -> usize {
        self.with(rope, width, |c, lens| c.count(rope, lens, line))
    }

    /// Rows of the lines before `line`: counted rows and estimates.
    pub(crate) fn before(&self, rope: &Rope, width: usize, line: usize) -> usize {
        self.with(rope, width, |c, lens| {
            c.sum_to(lens, line);
            c.before[line.min(c.rows.len())]
        })
    }

    /// Rows of the whole buffer: counted rows and estimates.
    pub(crate) fn total(&self, rope: &Rope, width: usize) -> usize {
        self.with(rope, width, |c, lens| {
            let n = c.rows.len();
            c.sum_to(lens, n);
            c.before[n]
        })
    }

    /// The line row `row` (counted from the start of the buffer, with estimates) is on, and
    /// which of its rows it is. The line found is counted, and the row is at most its last.
    /// Past the end: the last row.
    pub(crate) fn line_at(&self, rope: &Rope, width: usize, row: usize) -> (usize, usize) {
        self.with(rope, width, |c, lens| {
            let n = c.rows.len();
            c.sum_to(lens, n);
            let total = c.before[n];
            let row = row.min(total.saturating_sub(1));
            // The last line whose rows start at or before `row`.
            let line = c.before[..n]
                .partition_point(|b| *b <= row)
                .saturating_sub(1);
            let start = c.before[line];
            let rows = c.count(rope, lens, line);
            (line, (row - start).min(rows.saturating_sub(1)))
        })
    }

    /// How many lines are not counted yet at `width` (their rows are estimates).
    pub(crate) fn uncounted(&self, rope: &Rope, width: usize) -> usize {
        self.with(rope, width, |c, _| {
            c.rows.iter().filter(|n| **n == UNCOUNTED).count()
        })
    }

    /// The text changed: lines `first..=last` of the old text are `first..=new_last` of
    /// `rope`.
    pub(crate) fn edited(&mut self, rope: &Rope, first: usize, last: usize, new_last: usize) {
        let tables = self.tables.get_mut().unwrap_or_else(|p| p.into_inner());
        let Some(lens) = &mut tables.lens else {
            return;
        };
        if first > last || last >= lens.len() || new_last >= rope.len_lines() {
            *tables = Tables::default();
            return;
        }
        let fresh: Vec<u32> = (first..=new_last)
            .map(|line| line_len(rope.line(line)))
            .collect();
        lens.splice(first..=last, fresh);
        for counts in &mut tables.widths {
            counts.splice(rope, first, last, new_last);
        }
    }

    /// The whole text was replaced.
    pub(crate) fn replaced(&mut self) {
        *self.tables.get_mut().unwrap_or_else(|p| p.into_inner()) = Tables::default();
    }
}

/// A screen row of a buffer: a line, and which of its rows.
pub type ScreenRow = (usize, usize);

/// The text of `line` without its line break.
fn line_string(buf: &Buffer, line: usize) -> String {
    String::from(buf.rope().slice(buf.line_start(line)..buf.line_end(line)))
}

/// The screen row position `pos` of `buf` is on at `width` cells.
pub fn row_of_pos(buf: &Buffer, width: usize, pos: usize) -> ScreenRow {
    let pos = pos.min(buf.len_chars());
    let line = buf.line_of(pos);
    let rows = buf.line_rows_shared(line, width);
    (line, rows.row_of(pos - buf.line_start(line)))
}

/// Where screen row `row` starts.
pub fn row_start(buf: &Buffer, width: usize, (line, row): ScreenRow) -> usize {
    buf.line_start(line) + buf.line_rows_shared(line, width).range(row).0
}

/// Screen row `row` counted from the start of the buffer. The buffer must be in
/// `visual-line-mode`, whose row counts this reads.
pub fn global_row(buf: &Buffer, width: usize, (line, row): ScreenRow) -> usize {
    buf.wrap_rows_before(line, width) + row
}

/// The screen row that is `row` rows from the start of the buffer (clamped to the last).
pub fn row_at(buf: &Buffer, width: usize, row: usize) -> ScreenRow {
    buf.wrap_line_at_row(row, width)
}

/// The cells from the start of its screen row to `pos`.
pub fn screen_column(buf: &Buffer, width: usize, pos: usize) -> usize {
    let pos = pos.min(buf.len_chars());
    let line = buf.line_of(pos);
    let text = line_string(buf, line);
    let rows = LineRows::of(&text, width);
    let index = pos - buf.line_start(line);
    column_in_row(&text, rows.range(rows.row_of(index)).0, index)
}

/// The position on screen row `row` at column `goal` (see [`index_at_column`]).
pub fn pos_at_column(buf: &Buffer, width: usize, (line, row): ScreenRow, goal: usize) -> usize {
    let text = line_string(buf, line);
    let rows = LineRows::of(&text, width);
    let row = row.min(rows.count() - 1);
    buf.line_start(line) + index_at_column(&text, rows.range(row), rows.is_last(row), goal)
}

/// Move `n` screen rows from `pos` (down when positive), keeping column `goal` (the
/// column of `pos` when `None`). Returns the new position and the goal, or `None` when
/// there is no row to move to. The rows are counted, not estimated, on the way.
pub fn screen_vertical(
    buf: &Buffer,
    width: usize,
    pos: usize,
    n: i64,
    goal: Option<usize>,
) -> Option<(usize, usize)> {
    let goal = goal.unwrap_or_else(|| screen_column(buf, width, pos));
    let from = row_of_pos(buf, width, pos);
    let to = rows_from(buf, width, from, n);
    if to == from {
        return None;
    }
    Some((pos_at_column(buf, width, to, goal), goal))
}

/// The screen row `n` rows from `from` (down when positive), as far as the buffer goes,
/// walking line by line through counted rows: as long as `n` is, not as long as the buffer.
pub fn rows_from(buf: &Buffer, width: usize, from: ScreenRow, n: i64) -> ScreenRow {
    let (mut line, mut row) = from;
    let last = buf.len_lines().saturating_sub(1);
    let mut left = n.unsigned_abs();
    while left > 0 {
        if n > 0 {
            let rows = buf.wrap_rows(line, width);
            if row + 1 < rows {
                let step = left.min((rows - 1 - row) as u64);
                row += step as usize;
                left -= step;
                continue;
            }
            if line >= last {
                break;
            }
            line += 1;
            row = 0;
        } else {
            if row > 0 {
                let step = left.min(row as u64);
                row -= step as usize;
                left -= step;
                continue;
            }
            if line == 0 {
                break;
            }
            line -= 1;
            row = buf.wrap_rows(line, width).saturating_sub(1);
        }
        left -= 1;
    }
    (line, row)
}

/// The screen rows from `from` down to `to`, counted, if they are fewer than `limit`:
/// whether `to` is within `limit` rows of `from`. `None` when it is not, or is above it.
pub fn rows_between(
    buf: &Buffer,
    width: usize,
    from: ScreenRow,
    to: ScreenRow,
    limit: usize,
) -> Option<usize> {
    if to < from {
        return None;
    }
    let mut rows = 0;
    let mut line = from.0;
    let mut start = from.1;
    while line < to.0 {
        rows += buf.wrap_rows(line, width).saturating_sub(start);
        if rows >= limit {
            return None;
        }
        line += 1;
        start = 0;
    }
    rows += to.1 - start;
    (rows < limit).then_some(rows)
}

/// The ends of the screen row `pos` is on: its first character and its last (the line's
/// end on the line's last row).
pub fn row_ends(buf: &Buffer, width: usize, pos: usize) -> (usize, usize) {
    let (line, row) = row_of_pos(buf, width, pos);
    let rows = buf.line_rows_shared(line, width);
    let (start, end) = rows.range(row);
    let base = buf.line_start(line);
    let last = if rows.is_last(row) || end == start {
        end
    } else {
        end - 1
    };
    (base + start, base + last)
}

/// The layers that make `j` and `k` move by screen rows in a buffer in `visual-line-mode`
/// and `gj` and `gk` by lines, as `evil-respect-visual-line-mode` does; one per evil state
/// the motions are keys in, enabled in each such buffer (EV-0021). After an operator `j`
/// and `k` stay linewise over buffer lines (`gqj`, `dj`), and `gj` and `gk` are the rows.
pub const VISUAL_LINE_LAYERS: [&str; 3] = [
    "visual-line/normal",
    "visual-line/operator",
    "visual-line/visual",
];

/// The layer of a buffer in `visual-line-mode` when evil is off: `C-a` and `C-e` (and
/// `<home>`, `<end>`) go to the ends of screen rows, as Emacs's visual-line-mode remaps
/// `move-beginning-of-line` and `move-end-of-line` (EN-0008).
pub const VISUAL_LINE_EMACS_LAYER: &str = "visual-line/emacs";

/// Above evil's motion layer, so that its `j` and `k` give way.
const VISUAL_LINE_PRECEDENCE: i32 = 205;

/// `visual-fill-column-width` when a buffer sets none: the owner's org.el's 90.
pub const DEFAULT_VISUAL_FILL_WIDTH: usize = 90;

/// The setting `visual-fill-column-width`.
pub const VISUAL_FILL_COLUMN_WIDTH: &str = "visual-fill-column-width";

/// The width changed: windows of the buffers it applies to keep their starts.
fn apply_visual_fill_width(ed: &mut Editor, buffer: Option<BufferId>) -> Result<(), WireError> {
    let changed = match buffer {
        Some(b) => ed.setting_in(VISUAL_FILL_COLUMN_WIDTH, b),
        None => ed.setting_value(VISUAL_FILL_COLUMN_WIDTH),
    };
    if matches!(changed, Some(edom_protocol::Value::Int(n)) if n < 1) {
        return Err(WireError::new(
            crate::minibuffer::BAD_INPUT,
            "visual-fill-column-width takes a positive integer",
        ));
    }
    let buffers = match buffer {
        Some(b) => vec![b],
        None => ed.buffers(),
    };
    for b in buffers {
        ed.wrap_keep_window_starts(b, std::iter::empty(), true);
    }
    Ok(())
}

/// A buffer's `visual-fill-column-mode` and its two variables, where it sets them. The
/// width is the setting `visual-fill-column-width`: here only as the session keeps it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct VisualFill {
    pub(crate) on: bool,
    pub(crate) width: Option<usize>,
    pub(crate) center: Option<bool>,
}

/// The wrapping modes beyond a buffer's own `visual-line-mode` (EN-0008): each buffer's
/// `visual-fill-column-mode`, and the two global modes.
#[derive(Debug, Default)]
pub(crate) struct WrapModes {
    buffers: std::collections::HashMap<BufferId, VisualFill>,
    global_visual_line: bool,
    global_visual_fill: bool,
}

/// What a window of `columns` shows of a buffer in `visual-line-mode` with `fill`: the
/// columns lines wrap at and the blank columns to the left of them. With the mode on, lines
/// wrap at the smaller of the window's width and the fill width; centred, the text column
/// sits in the middle, the blank split evenly (the odd column on the right), as
/// visual-fill-column's margins do.
pub fn text_columns(columns: usize, fill: Option<(usize, bool)>) -> (usize, usize) {
    let columns = columns.max(1);
    match fill {
        Some((width, center)) if width.max(1) < columns => {
            let width = width.max(1);
            (width, if center { (columns - width) / 2 } else { 0 })
        }
        _ => (columns, 0),
    }
}

impl Editor {
    /// Whether `buffer` is in `visual-line-mode`: its long lines are shown wrapped.
    pub fn visual_line_mode(&self, buffer: BufferId) -> bool {
        self.buffer(buffer).is_some_and(Buffer::visual_line)
    }

    /// Turn `visual-line-mode` on or off in `buffer`. A terminal or a page is not lines of
    /// text and is refused.
    pub fn set_visual_line_mode(&mut self, buffer: BufferId, on: bool) -> Result<(), WireError> {
        self.buf(buffer)?;
        if on && (self.is_terminal(buffer) || self.is_rendered(buffer) || self.is_web_page(buffer))
        {
            return Err(WireError::new(
                "not-text",
                "visual-line-mode is for buffers of text",
            ));
        }
        if let Some(leaf) = self.tree.buffer_mut(buffer) {
            leaf.set_visual_line(on);
        }
        let layers = VISUAL_LINE_LAYERS
            .into_iter()
            .chain([VISUAL_LINE_EMACS_LAYER]);
        self.wrap_keep_window_starts(buffer, layers, on);
        Ok(())
    }

    /// The layers of `visual-line-mode` on or off in `buffer`, and its windows' first lines
    /// put at the start of a row again, after the width they wrap at changed.
    pub(crate) fn wrap_keep_window_starts<'a>(
        &mut self,
        buffer: BufferId,
        layers: impl Iterator<Item = &'a str>,
        on: bool,
    ) {
        for layer in layers {
            self.keymaps
                .set_in_buffer(layer, buffer, on)
                .expect("the visual-line layers are defined");
        }
        // The window's first line starts a row again (or a line).
        for window in self.buffer_windows(buffer) {
            if let Some(start) = self.window_start(window) {
                let _ = self.set_window_start(window, start);
            }
        }
        self.note_session_change();
    }

    /// Whether `visual-fill-column-mode` is on in `buffer`: in `visual-line-mode` its lines
    /// wrap at [`Editor::visual_fill_column_width`] when the window is wider, centred if
    /// [`Editor::visual_fill_column_center_text`] says (EN-0008).
    pub fn visual_fill_column_mode(&self, buffer: BufferId) -> bool {
        self.wrap_modes.buffers.get(&buffer).is_some_and(|f| f.on)
    }

    /// Turn `visual-fill-column-mode` on or off in `buffer`. A terminal or a page is refused.
    pub fn set_visual_fill_column_mode(
        &mut self,
        buffer: BufferId,
        on: bool,
    ) -> Result<(), WireError> {
        self.buf(buffer)?;
        if on && (self.is_terminal(buffer) || self.is_rendered(buffer) || self.is_web_page(buffer))
        {
            return Err(WireError::new(
                "not-text",
                "visual-fill-column-mode is for buffers of text",
            ));
        }
        self.wrap_modes.buffers.entry(buffer).or_default().on = on;
        self.wrap_keep_window_starts(buffer, std::iter::empty(), on);
        Ok(())
    }

    /// The width `buffer`'s lines wrap at in `visual-fill-column-mode` (90 unless set).
    pub fn visual_fill_column_width(&self, buffer: BufferId) -> usize {
        self.setting_int_in(VISUAL_FILL_COLUMN_WIDTH, Some(buffer))
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(DEFAULT_VISUAL_FILL_WIDTH)
            .max(1)
    }

    /// Set `visual-fill-column-width` in `buffer` (its own value of the setting); `None`
    /// goes back to the global one.
    pub fn set_visual_fill_column_width(&mut self, buffer: BufferId, width: Option<usize>) {
        let value = width.map_or_else(edom_protocol::Value::nil, |w| {
            edom_protocol::Value::Int(i64::try_from(w.max(1)).unwrap_or(i64::MAX))
        });
        let _ = self.set_setting_local(VISUAL_FILL_COLUMN_WIDTH, buffer, value);
    }

    /// Prose is centred by default. A draft opened from a field or a terminal starts
    /// at the left edge while it is being edited for its caller.
    pub fn visual_fill_column_center_text(&self, buffer: BufferId) -> bool {
        self.wrap_modes
            .buffers
            .get(&buffer)
            .and_then(|f| f.center)
            .unwrap_or_else(|| !self.is_field_edit(buffer) && !self.is_edit_client_buffer(buffer))
    }

    /// Set `visual-fill-column-center-text` in `buffer`; `None` goes back to the default.
    pub fn set_visual_fill_column_center_text(&mut self, buffer: BufferId, center: Option<bool>) {
        self.wrap_modes.buffers.entry(buffer).or_default().center = center;
        self.note_session_change();
    }

    /// The fill width and centring a window of `buffer` wraps with, when the mode is on.
    pub(crate) fn visual_fill_of(&self, buffer: BufferId) -> Option<(usize, bool)> {
        self.visual_fill_column_mode(buffer).then(|| {
            (
                self.visual_fill_column_width(buffer),
                self.visual_fill_column_center_text(buffer),
            )
        })
    }

    pub(crate) fn wrap_forget_buffer(&mut self, buffer: BufferId) {
        self.wrap_modes.buffers.remove(&buffer);
    }

    /// The buffer's `visual-fill-column` settings as the session keeps them.
    pub(crate) fn visual_fill_saved(&self, buffer: BufferId) -> VisualFill {
        let fill = self
            .wrap_modes
            .buffers
            .get(&buffer)
            .copied()
            .unwrap_or_default();
        VisualFill {
            width: self
                .setting_is_local(VISUAL_FILL_COLUMN_WIDTH, buffer)
                .then(|| self.visual_fill_column_width(buffer)),
            ..fill
        }
    }

    /// Whether the buffers a global wrapping mode turns its mode on in include `buffer`:
    /// text, not the minibuffer's input, a terminal or a page.
    fn wrap_global_applies(&self, buffer: BufferId) -> bool {
        Some(buffer) != self.minibuffer_buffer()
            && !self.is_terminal(buffer)
            && !self.is_rendered(buffer)
            && !self.is_web_page(buffer)
    }

    /// Whether `global-visual-line-mode` is on.
    pub fn global_visual_line_mode(&self) -> bool {
        self.wrap_modes.global_visual_line
    }

    /// Turn `global-visual-line-mode` on or off: `visual-line-mode` in every buffer of text
    /// there is, and in those made or visited while it is on (Emacs's globalized minor mode).
    pub fn set_global_visual_line_mode(&mut self, on: bool) {
        self.wrap_modes.global_visual_line = on;
        for buffer in self.buffers() {
            if self.wrap_global_applies(buffer) {
                let _ = self.set_visual_line_mode(buffer, on);
            }
        }
    }

    /// Whether `global-visual-fill-column-mode` is on.
    pub fn global_visual_fill_column_mode(&self) -> bool {
        self.wrap_modes.global_visual_fill
    }

    /// Turn `global-visual-fill-column-mode` on or off, as
    /// [`Editor::set_global_visual_line_mode`] does `visual-line-mode`.
    pub fn set_global_visual_fill_column_mode(&mut self, on: bool) {
        self.wrap_modes.global_visual_fill = on;
        for buffer in self.buffers() {
            if self.wrap_global_applies(buffer) {
                let _ = self.set_visual_fill_column_mode(buffer, on);
            }
        }
    }

    /// A buffer just made or visited: the global modes that are on turn theirs on in it.
    pub(crate) fn wrap_global_modes_for(&mut self, buffer: BufferId) {
        if !self.wrap_global_applies(buffer) {
            return;
        }
        if self.wrap_modes.global_visual_line {
            let _ = self.set_visual_line_mode(buffer, true);
        }
        if self.wrap_modes.global_visual_fill {
            let _ = self.set_visual_fill_column_mode(buffer, true);
        }
    }

    /// Whether `buffer` is prose: its major mode derives from `text-mode` (Markdown, Typst
    /// and helia's entries, LaTeX, Org, plain text), or it is highlighted as a language
    /// whose mode does (a literate Agda file's Markdown, an edit-client buffer's Markdown).
    pub fn is_prose(&self, buffer: BufferId) -> bool {
        use crate::major_mode::{mode_of_language, TEXT_MODE};
        self.derived_mode_p(buffer, TEXT_MODE)
            || self
                .buffer_language(buffer)
                .is_some_and(|l| self.mode_derives_from(mode_of_language(l), TEXT_MODE))
    }

    /// The text modes a file's buffer starts with (EN-0007, EN-0008): `visual-line-mode`,
    /// `visual-fill-column-mode` and `auto-fill-mode` in prose (Markdown, Typst and helia
    /// entries, text; decision 0045); and those the global modes turn on.
    pub(crate) fn text_modes_for_file(&mut self, buffer: BufferId) {
        self.wrap_global_modes_for(buffer);
        if !self.is_prose(buffer) {
            return;
        }
        let _ = self.set_visual_line_mode(buffer, true);
        let _ = self.set_visual_fill_column_mode(buffer, true);
        self.set_auto_fill(buffer, true);
    }

    /// `C-a` and `C-e` in visual-line-mode: point to the start (or, with `end`, the end)
    /// of its screen row, after moving `n - 1` rows down (up when negative).
    fn visual_line_edge(&mut self, buffer: BufferId, n: i64, end: bool) -> Result<(), WireError> {
        let width = self.wrap_width(buffer);
        let buf = self.buf(buffer)?;
        let mut pos = buf.point();
        let Some(width) = width else {
            let line = (buf.line_of(pos) as i64 + n - 1).clamp(0, buf.len_lines() as i64 - 1);
            let line = line as usize;
            let at = if end {
                buf.line_end(line)
            } else {
                buf.line_start(line)
            };
            return self.set_point(buffer, at);
        };
        if n != 1 {
            if let Some((moved, _)) = screen_vertical(buf, width, pos, n - 1, Some(0)) {
                pos = moved;
            }
        }
        let (start, last) = row_ends(buf, width, pos);
        self.set_point(buffer, if end { last } else { start })
    }

    /// The width the selected window wraps `buffer` at, or that of another window that
    /// shows it: what screen-row motions move in. `None` when it is not wrapped.
    pub(crate) fn wrap_width(&self, buffer: BufferId) -> Option<usize> {
        let selected = self.selected_window();
        if self.window_buffer(selected) == Some(buffer) {
            return self.window_wrap(selected);
        }
        self.buffer_windows(buffer)
            .into_iter()
            .find_map(|window| self.window_wrap(window))
    }
}

pub(crate) fn install(ed: &mut Editor) {
    ed.define_core_setting(
        crate::settings::spec(
            VISUAL_FILL_COLUMN_WIDTH,
            crate::package::SettingKind::Int,
            edom_protocol::Value::Int(DEFAULT_VISUAL_FILL_WIDTH as i64),
            "The column lines wrap at in visual-fill-column-mode. A buffer may have its own \
             (set-visual-fill-column-width sets the current buffer's).",
        )
        .local(),
        Some(apply_visual_fill_width),
    );
    for layer in VISUAL_LINE_LAYERS {
        ed.define_layer(layer, VISUAL_LINE_PRECEDENCE);
        // An operator takes `j` and `k` as the buffer lines they span, linewise: `gqj` fills
        // this line and the next, `dj` deletes both, as with the mode off (EV-0021).
        let operator = layer == "visual-line/operator";
        let (down, up) = match operator {
            true => ("evil-next-line", "evil-previous-line"),
            false => ("evil-next-visual-line", "evil-previous-visual-line"),
        };
        let (row_down, row_up) = match operator {
            true => ("evil-next-visual-line", "evil-previous-visual-line"),
            false => ("evil-next-line", "evil-previous-line"),
        };
        for (key, command) in [("j", down), ("k", up), ("g j", row_down), ("g k", row_up)] {
            ed.bind_key_str(layer, key, command)
                .expect("visual-line binding is valid");
        }
    }
    ed.define_layer(VISUAL_LINE_EMACS_LAYER, VISUAL_LINE_PRECEDENCE);
    ed.define_command(
        Command::new(
            "beginning-of-visual-line",
            Effect::Local,
            "Move point to the start of its screen line: the row it is on when visual-line-mode \
             wraps the line, else the line. With a prefix argument N, N - 1 rows down first. In \
             visual-line-mode with evil off, C-a.",
            here!(),
        )
        .keys(&[
            (VISUAL_LINE_EMACS_LAYER, "C-a"),
            (VISUAL_LINE_EMACS_LAYER, "<home>"),
        ])
        .run(|ed, inv| ed.visual_line_edge(inv.buffer, inv.prefix_arg.unwrap_or(1), false)),
    );
    ed.define_command(
        Command::new(
            "end-of-visual-line",
            Effect::Local,
            "Move point to the end of its screen line: on a wrapped row its last character (the \
             blank the row breaks after), on a line's last row the line's end. With a prefix \
             argument N, N - 1 rows down first. In visual-line-mode with evil off, C-e.",
            here!(),
        )
        .keys(&[
            (VISUAL_LINE_EMACS_LAYER, "C-e"),
            (VISUAL_LINE_EMACS_LAYER, "<end>"),
        ])
        .run(|ed, inv| ed.visual_line_edge(inv.buffer, inv.prefix_arg.unwrap_or(1), true)),
    );
    ed.define_mode(
        Mode::new(
            "visual-fill-column-mode",
            "Toggle visual-fill-column-mode in the current buffer: in visual-line-mode its \
             lines wrap at visual-fill-column-width (90 unless set) when the window is wider, \
             and the text column is centred in the window unless \
             visual-fill-column-center-text is off. With a positive prefix argument turn it \
             on, with zero or a negative one off.",
            here!(),
        )
        .buffer_state(
            |ed, buffer| ed.visual_fill_column_mode(buffer),
            |ed, buffer, on| ed.set_visual_fill_column_mode(buffer, on),
        )
        .globalized(
            "Toggle visual-fill-column-mode in every buffer of text, and in the buffers made \
             or visited while it is on, as global-visual-line-mode does visual-line-mode. With \
             a positive prefix argument turn it on, with zero or a negative one off.",
            |ed| ed.global_visual_fill_column_mode(),
            |ed, on| {
                ed.set_global_visual_fill_column_mode(on);
                Ok(())
            },
        )
        .message(|ed, buffer, on| {
            let note = if on && !ed.visual_line_mode(buffer) {
                " (it shows with visual-line-mode)"
            } else {
                ""
            };
            format!(
                "Visual-Fill-Column mode {} in current buffer{note}",
                if on { "enabled" } else { "disabled" }
            )
        }),
    )
    .expect("visual-fill-column-mode is a mode");
    ed.define_command(
        Command::new(
            "set-visual-fill-column-width",
            Effect::Local,
            "Set visual-fill-column-width in the current buffer: the column its lines wrap at in \
             visual-fill-column-mode. The prefix argument is the width; without one it is read \
             in the minibuffer.",
            here!(),
        )
        .run(|ed, inv| {
            let buffer = inv.buffer;
            let set = move |ed: &mut Editor, width: usize| {
                let old = ed.visual_fill_column_width(buffer);
                ed.set_visual_fill_column_width(buffer, Some(width));
                ed.set_message(format!(
                    "visual-fill-column-width set to {width} (was {old})"
                ));
            };
            match inv.prefix_arg {
                Some(n) if n > 0 => {
                    set(ed, usize::try_from(n).unwrap_or(usize::MAX));
                    Ok(())
                }
                Some(_) => Err(WireError::new(
                    crate::minibuffer::BAD_INPUT,
                    "Invalid width",
                )),
                None => {
                    let old = ed.visual_fill_column_width(buffer);
                    let prompt = crate::minibuffer::Prompt::call(
                        format!("visual-fill-column-width (now {old}): "),
                        move |ed, answer| {
                            let width = answer.trim().parse::<usize>().ok().filter(|w| *w > 0);
                            let Some(width) = width else {
                                return Err(WireError::new(
                                    crate::minibuffer::BAD_INPUT,
                                    "The width is a number of columns",
                                ));
                            };
                            set(ed, width);
                            Ok(crate::minibuffer::AfterPrompt::Done)
                        },
                    )
                    .initial_input(old.to_string());
                    ed.prompt(prompt)
                }
            }
        }),
    );
    ed.define_command(
        Command::new(
            "visual-fill-column-toggle-center-text",
            Effect::Local,
            "Toggle visual-fill-column-center-text in the current buffer: whether the column of \
             visual-fill-column-mode is centred in the window or at its left edge. With a \
             positive prefix argument centre it, with zero or a negative one do not.",
            here!(),
        )
        .run(|ed, inv| {
            let on = crate::mode::mode_arg(inv, ed.visual_fill_column_center_text(inv.buffer))?;
            ed.set_visual_fill_column_center_text(inv.buffer, Some(on));
            ed.set_message(format!(
                "visual-fill-column-center-text {}",
                if on { "on" } else { "off" }
            ));
            Ok(())
        }),
    );
    ed.define_mode(
        Mode::new(
            "visual-line-mode",
            "Toggle visual-line-mode in the current buffer: long lines wrap at the window's \
             edge, at word boundaries, without changing the text, and j and k move by screen \
             lines (gj and gk by lines). With a positive prefix argument turn it on, with zero \
             or a negative one off.",
            here!(),
        )
        .buffer_state(
            |ed, buffer| ed.visual_line_mode(buffer),
            |ed, buffer, on| ed.set_visual_line_mode(buffer, on),
        )
        .globalized(
            "Toggle visual-line-mode in every buffer of text, and in the buffers made or \
             visited while it is on (terminals, pages and the minibuffer are left alone). \
             Turning it off turns visual-line-mode off in every buffer. With a positive prefix \
             argument turn it on, with zero or a negative one off.",
            |ed| ed.global_visual_line_mode(),
            |ed, on| {
                ed.set_global_visual_line_mode(on);
                Ok(())
            },
        )
        .lighter(" Wrap"),
    )
    .expect("visual-line-mode is a mode");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(line: &str, width: usize) -> Vec<String> {
        let r = LineRows::of(line, width);
        let chars: Vec<char> = line.chars().collect();
        (0..r.count())
            .map(|i| {
                let (a, b) = r.range(i);
                chars[a..b].iter().collect()
            })
            .collect()
    }

    #[test]
    fn a_new_width_counts_no_line_until_asked() {
        let long = "the quick brown fox jumps over the lazy dog ".repeat(4);
        let mut text = String::new();
        for _ in 0..500 {
            text.push_str("short\n");
            text.push_str(long.trim_end());
            text.push('\n');
        }
        let rope = Rope::from_str(&text);
        let cache = WrapCache::default();
        let before = lines_counted();
        // Every sum and the whole buffer's rows come from lengths: nothing is counted.
        let total = cache.total(&rope, 20);
        assert_eq!(lines_counted() - before, 0);
        assert_eq!(cache.uncounted(&rope, 20), 500);
        assert!(total > rope.len_lines());
        // Asking for a line's rows counts that line, once.
        let exact = rows_of_slice(rope_line(&rope, 1), 20);
        let before = lines_counted();
        assert_eq!(cache.rows(&rope, 20, 1), exact);
        assert_eq!(cache.rows(&rope, 20, 1), exact);
        assert_eq!(lines_counted() - before, 1);
        assert_eq!(cache.uncounted(&rope, 20), 499);
        // The line a row lands on is counted, and the row is one of its own.
        let (line, row) = cache.line_at(&rope, 20, total / 2);
        assert!(row < cache.rows(&rope, 20, line));
        // Another width: again nothing until asked.
        let before = lines_counted();
        cache.total(&rope, 33);
        assert_eq!(lines_counted() - before, 0);
    }

    #[test]
    fn rows_estimated_wrongly_are_walked_by_their_counts() {
        // Cyrillic takes two bytes a character: the estimates are twice the rows.
        let line = "съешь же ещё этих мягких французских булок ".repeat(3);
        let rope = Rope::from_str(&format!("{line}\n{line}\n{line}\n"));
        let cache = WrapCache::default();
        let exact = rows_of_slice(rope_line(&rope, 0), 30);
        assert!(estimate(line_len(rope.line(0)), 30) as usize > exact);
        let (line, row) = cache.line_at(&rope, 30, exact + 1);
        assert!(row < cache.rows(&rope, 30, line), "{line} {row}");
    }

    #[test]
    fn the_fill_column_is_centred_in_a_wider_window() {
        assert_eq!(text_columns(120, None), (120, 0));
        assert_eq!(text_columns(120, Some((90, true))), (90, 15));
        assert_eq!(text_columns(121, Some((90, true))), (90, 15));
        assert_eq!(text_columns(120, Some((90, false))), (90, 0));
        assert_eq!(text_columns(80, Some((90, true))), (80, 0));
        assert_eq!(text_columns(90, Some((90, true))), (90, 0));
        assert_eq!(text_columns(0, Some((0, true))), (1, 0));
    }

    #[test]
    fn lines_break_after_the_blanks_that_end_a_word() {
        assert_eq!(rows("short", 10), ["short"]);
        assert_eq!(rows("the quick brown fox", 10), ["the quick ", "brown fox"]);
        // Exactly full rows; the blank hangs.
        assert_eq!(rows("abcde fghij", 5), ["abcde ", "fghij"]);
        assert_eq!(
            rows("one two three four", 9),
            ["one two ", "three ", "four"]
        );
    }

    #[test]
    fn a_word_longer_than_a_row_breaks_anywhere() {
        assert_eq!(rows("abcdefghij", 4), ["abcd", "efgh", "ij"]);
        assert_eq!(rows("ab cdefghijk", 4), ["ab ", "cdef", "ghij", "k"]);
    }

    #[test]
    fn indentation_alone_is_not_a_row() {
        assert_eq!(rows("    abcdefgh", 6), ["    ab", "cdefgh"]);
    }

    #[test]
    fn wide_characters_take_two_cells_and_tabs_reach_a_stop() {
        assert_eq!(rows("日本語です", 4), ["日本", "語で", "す"]);
        assert_eq!(char_cells('é'), 1);
        assert_eq!(char_cells('\u{301}'), 0);
        // A tab at column 2 takes 6 cells, so `cd` does not fit after it.
        assert_eq!(rows("ab\tcd ef", 9), ["ab\t", "cd ef"]);
        assert_eq!(rows("ab\tc d", 9), ["ab\tc ", "d"]);
    }

    #[test]
    fn positions_map_to_rows_and_columns() {
        let line = "the quick brown fox";
        let r = LineRows::of(line, 10);
        assert_eq!(r.breaks, [10]);
        assert_eq!(r.row_of(0), 0);
        assert_eq!(r.row_of(9), 0);
        assert_eq!(r.row_of(10), 1);
        assert_eq!(r.row_of(19), 1);
        assert_eq!(column_in_row(line, 10, 13), 3);
        assert_eq!(index_at_column(line, r.range(1), true, 3), 13);
        assert_eq!(index_at_column(line, r.range(1), true, 40), 19);
        // On a row that is not the last, at most its last character.
        assert_eq!(index_at_column(line, r.range(0), false, 40), 9);
    }

    #[test]
    fn counts_follow_edits_and_sum_lazily() {
        let mut rope = Rope::from_str("aaaa bbbb cccc\nx\nyyyy zzzz\n");
        let mut cache = WrapCache::default();
        assert_eq!(cache.rows(&rope, 5, 0), 3);
        assert_eq!(cache.total(&rope, 5), 3 + 1 + 2 + 1);
        assert_eq!(cache.before(&rope, 5, 2), 4);
        assert_eq!(cache.line_at(&rope, 5, 4), (2, 0));
        assert_eq!(cache.line_at(&rope, 5, 5), (2, 1));
        assert_eq!(cache.line_at(&rope, 5, 100), (3, 0));
        // Line 1 grows to two rows.
        let first = rope.char_to_line(16);
        rope.insert(16, " wwwww");
        cache.edited(&rope, first, first, rope.char_to_line(16 + 6));
        assert_eq!(cache.rows(&rope, 5, 1), 2);
        assert_eq!(cache.before(&rope, 5, 2), 5);
        // A line break inserted in line 0.
        rope.insert(5, "\n");
        cache.edited(&rope, 0, 0, 1);
        assert_eq!(rope.len_lines(), 5);
        assert_eq!(cache.total(&rope, 5), 1 + 2 + 2 + 2 + 1);
        // Two lines joined.
        rope.remove(5..6);
        cache.edited(&rope, 0, 1, 0);
        assert_eq!(cache.total(&rope, 5), 3 + 2 + 2 + 1);
        // Another width is counted by itself.
        assert_eq!(cache.total(&rope, 100), 4);
    }
}
