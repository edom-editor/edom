//! A terminal's visible grid as plain data, for a renderer.
//!
//! [`GridSnapshot`] is what a renderer draws from: the viewport's cells, row-major, with
//! colours already resolved to RGB, the cursor, and which rows changed since the previous
//! snapshot. It holds no handle or type of the C library, so it can be built by anyone (a
//! test, a recorded session) and moved between threads. [`GridSnapshot::update_from`] fills
//! one from a [`Terminal`], copying only the rows the terminal reports changed and reusing
//! the snapshot's allocations (docs/design/decisions/terminal.md, TERM-0014).

use crate::{Color, Dirty, Point, Space, Terminal, Underline as TermUnderline, Width};

/// A colour as red, green and blue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Rgb {
        Rgb { r, g, b }
    }

    /// From `0x00RRGGBB`, the form the engine's theme uses.
    pub const fn from_u32(rgb: u32) -> Rgb {
        Rgb {
            r: (rgb >> 16) as u8,
            g: (rgb >> 8) as u8,
            b: rgb as u8,
        }
    }

    /// As `0x00RRGGBB`.
    pub const fn to_u32(self) -> u32 {
        (self.r as u32) << 16 | (self.g as u32) << 8 | self.b as u32
    }
}

/// How a cell is underlined (SGR 4 and its sub-parameters).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum UnderlineStyle {
    #[default]
    None,
    Single,
    Double,
    Curly,
    Dotted,
    Dashed,
}

/// One cell of the grid.
///
/// The text is a `char` plus, rarely, the rest of a grapheme cluster. Almost every cell of a
/// terminal holds one code point, so the common cell has no heap allocation and copying a
/// row is a copy of plain values; a cluster of several code points (a letter with combining
/// marks, an emoji ZWJ sequence, a flag) keeps the code points after the first in `extra`,
/// so it is still drawn as one glyph. A blank cell is `' '` with no `extra`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Cell {
    /// The first code point of the cell's text; `' '` for a blank cell.
    pub ch: char,
    /// The code points after `ch` when the cell holds a grapheme cluster of several.
    pub extra: Option<Box<str>>,
    /// Foreground, resolved: palette entries and the default colour already looked up.
    /// Not swapped for `inverse`; the renderer does that.
    pub fg: Rgb,
    /// Background, resolved like `fg`.
    pub bg: Rgb,
    /// The underline's own colour (SGR 58), or `None` for the foreground.
    pub underline_color: Option<Rgb>,
    pub underline: UnderlineStyle,
    pub bold: bool,
    pub italic: bool,
    pub faint: bool,
    pub inverse: bool,
    pub invisible: bool,
    pub strikethrough: bool,
    /// The first of two columns of a wide character.
    pub wide: bool,
    /// The second column of a wide character: drawn as part of the cell before it.
    pub wide_spacer: bool,
    /// Inside the selection, whoever keeps it (the editor or the library).
    pub selected: bool,
}

impl Cell {
    /// A blank cell in the given colours.
    pub fn blank(fg: Rgb, bg: Rgb) -> Cell {
        Cell {
            ch: ' ',
            extra: None,
            fg,
            bg,
            underline_color: None,
            underline: UnderlineStyle::None,
            bold: false,
            italic: false,
            faint: false,
            inverse: false,
            invisible: false,
            strikethrough: false,
            wide: false,
            wide_spacer: false,
            selected: false,
        }
    }

    /// The cell holding `ch` in the given colours, with no attributes.
    pub fn new(ch: char, fg: Rgb, bg: Rgb) -> Cell {
        Cell {
            ch,
            ..Cell::blank(fg, bg)
        }
    }

    /// Whether there is nothing to draw but the background.
    pub fn is_blank(&self) -> bool {
        self.ch == ' ' && self.extra.is_none()
    }

    /// The whole text of the cell into `out` (cleared first).
    pub fn text_into(&self, out: &mut String) {
        out.clear();
        out.push(self.ch);
        if let Some(extra) = &self.extra {
            out.push_str(extra);
        }
    }
}

/// The shape a program asked the cursor to be (DECSCUSR).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CursorShape {
    #[default]
    Block,
    Bar,
    Underline,
    /// An outlined block, as drawn for a terminal that does not have the keyboard.
    HollowBlock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Cursor {
    /// Column, from 0.
    pub col: u16,
    /// Row of the viewport, from 0.
    pub row: u16,
    pub shape: CursorShape,
    pub visible: bool,
    pub blink: bool,
}

/// The visible grid of a terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GridSnapshot {
    pub cols: u16,
    pub rows: u16,
    /// `cols * rows` cells, row by row from the top.
    pub cells: Vec<Cell>,
    /// `None` when the cursor is not in the viewport (scrolled back, or hidden off screen).
    pub cursor: Option<Cursor>,
    /// One flag per row: whether it changed since the previous snapshot. A renderer that
    /// has drawn every previous snapshot needs only these rows.
    pub dirty_rows: Vec<bool>,
    pub default_fg: Rgb,
    pub default_bg: Rgb,
    /// Increases with every update. A renderer that missed a generation (it has
    /// `generation - 1` or older, or none) must treat every row as dirty.
    pub generation: u64,
}

impl GridSnapshot {
    /// A blank grid, every row dirty, generation 1.
    pub fn new(cols: u16, rows: u16, default_fg: Rgb, default_bg: Rgb) -> GridSnapshot {
        let mut snapshot = GridSnapshot {
            cols: 0,
            rows: 0,
            cells: Vec::new(),
            cursor: None,
            dirty_rows: Vec::new(),
            default_fg,
            default_bg,
            generation: 0,
        };
        snapshot.resize(cols, rows);
        snapshot.generation = 1;
        snapshot
    }

    /// Change the size, keeping the allocation; every cell becomes blank and every row
    /// dirty.
    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.cols = cols;
        self.rows = rows;
        let blank = Cell::blank(self.default_fg, self.default_bg);
        self.cells.clear();
        self.cells
            .resize(usize::from(cols) * usize::from(rows), blank);
        self.dirty_rows.clear();
        self.dirty_rows.resize(usize::from(rows), true);
    }

    /// The cell at column `col` of row `row`.
    pub fn cell(&self, col: u16, row: u16) -> Option<&Cell> {
        if col >= self.cols || row >= self.rows {
            return None;
        }
        self.cells
            .get(usize::from(row) * usize::from(self.cols) + usize::from(col))
    }

    pub fn cell_mut(&mut self, col: u16, row: u16) -> Option<&mut Cell> {
        if col >= self.cols || row >= self.rows {
            return None;
        }
        let at = usize::from(row) * usize::from(self.cols) + usize::from(col);
        self.cells.get_mut(at)
    }

    /// The cells of row `row`.
    pub fn row(&self, row: u16) -> &[Cell] {
        let cols = usize::from(self.cols);
        let start = usize::from(row) * cols;
        self.cells.get(start..start + cols).unwrap_or(&[])
    }

    pub fn row_mut(&mut self, row: u16) -> &mut [Cell] {
        let cols = usize::from(self.cols);
        let start = usize::from(row) * cols;
        self.cells.get_mut(start..start + cols).unwrap_or(&mut [])
    }

    /// Write `text` into row `row` from column `col` in the given colours, one cell per
    /// character, marking the row dirty. Characters past the last column are dropped. For
    /// tests and examples; wide characters get a spacer after them.
    pub fn write(&mut self, col: u16, row: u16, text: &str, fg: Rgb, bg: Rgb) {
        let mut x = col;
        for ch in text.chars() {
            if x >= self.cols {
                break;
            }
            let wide = is_wide(ch);
            let fits = x + 1 < self.cols;
            if let Some(cell) = self.cell_mut(x, row) {
                *cell = Cell {
                    wide: wide && fits,
                    ..Cell::new(ch, fg, bg)
                };
            }
            x += 1;
            if wide && x < self.cols {
                if let Some(cell) = self.cell_mut(x, row) {
                    *cell = Cell {
                        wide_spacer: true,
                        ..Cell::blank(fg, bg)
                    };
                }
                x += 1;
            }
        }
        self.mark_dirty(row);
    }

    pub fn mark_dirty(&mut self, row: u16) {
        if let Some(flag) = self.dirty_rows.get_mut(usize::from(row)) {
            *flag = true;
        }
    }

    pub fn mark_all_dirty(&mut self) {
        self.dirty_rows.fill(true);
    }

    pub fn clear_dirty(&mut self) {
        self.dirty_rows.fill(false);
    }

    /// Start a new generation: clear the dirty flags and count up. Call before changing
    /// rows for the next snapshot.
    pub fn next_generation(&mut self) {
        self.clear_dirty();
        self.generation += 1;
    }

    /// Rows that changed since the previous snapshot, top to bottom.
    pub fn dirty(&self) -> impl Iterator<Item = u16> + '_ {
        self.dirty_rows
            .iter()
            .enumerate()
            .filter(|(_, dirty)| **dirty)
            .map(|(row, _)| row as u16)
    }

    /// Bring the snapshot up to date with `terminal`'s viewport: the next generation, with
    /// the rows in `dirty` (what [`Terminal::take_dirty`] returned; the caller takes it,
    /// once per frame, because taking it clears it in the terminal) read again and marked
    /// dirty, and every row when the size changed or `dirty.full` is set. Other rows keep
    /// their cells. Colours are resolved through `palette`.
    pub fn update_from(&mut self, terminal: &Terminal, dirty: &Dirty, palette: &Palette) {
        self.next_generation();
        let (cols, rows) = terminal.size();
        let colors_changed =
            (self.default_fg, self.default_bg) != (palette.foreground, palette.background);
        self.default_fg = palette.foreground;
        self.default_bg = palette.background;
        if (cols, rows) != (self.cols, self.rows) || dirty.full || colors_changed {
            self.resize(cols, rows);
        } else {
            for &row in &dirty.rows {
                self.mark_dirty(row);
            }
        }
        let mut text = Vec::new();
        for row in 0..rows {
            if !self.dirty_rows[usize::from(row)] {
                continue;
            }
            for col in 0..cols {
                let Some(source) = terminal.cell(Point {
                    space: Space::Viewport,
                    x: col,
                    y: u32::from(row),
                }) else {
                    break;
                };
                text.clear();
                text.extend(source.text.chars());
                let cell = &mut self.cells[usize::from(row) * usize::from(cols) + usize::from(col)];
                fill_cell(cell, &source, &text, palette);
            }
        }
        let cursor = terminal.cursor();
        let (shape, blink) = terminal.cursor_style();
        self.cursor = (cursor.visible && cursor.x < cols && cursor.y < rows).then_some(Cursor {
            col: cursor.x,
            row: cursor.y,
            shape,
            visible: true,
            blink,
        });
    }
}

impl GridSnapshot {
    /// Bring the snapshot up to date with a session's [`crate::Grid`]: rows whose
    /// generation is newer than `seen` (the grid generation this snapshot was last brought
    /// to) are copied and marked dirty, and every row when the size changed or the
    /// default colours did. Colours the program left at their defaults take the grid's
    /// own foreground and background; palette entries were resolved by the session.
    pub fn update_from_grid(&mut self, grid: &crate::Grid, seen: u64) {
        self.next_generation();
        let cols = grid.cols;
        let rows = u16::try_from(grid.rows.len()).unwrap_or(u16::MAX);
        let fg = Rgb::new(grid.foreground.0, grid.foreground.1, grid.foreground.2);
        let bg = Rgb::new(grid.background.0, grid.background.1, grid.background.2);
        let colors_changed = (self.default_fg, self.default_bg) != (fg, bg);
        self.default_fg = fg;
        self.default_bg = bg;
        let all = (cols, rows) != (self.cols, self.rows) || colors_changed;
        if all {
            self.resize(cols, rows);
        }
        let palette = Palette::xterm(fg, bg);
        let mut text = Vec::new();
        for (y, row) in grid.rows.iter().enumerate().take(usize::from(rows)) {
            if !all && row.generation <= seen {
                continue;
            }
            let y16 = y as u16;
            self.mark_dirty(y16);
            for x in 0..usize::from(cols) {
                let index = y * usize::from(cols) + x;
                let Some(source) = row.cells.get(x) else {
                    self.cells[index] = Cell::blank(fg, bg);
                    continue;
                };
                text.clear();
                text.extend(row.cell_text(x).chars());
                let cell = &mut self.cells[index];
                fill_from_style(cell, &source.style, source.width, &text, &palette);
                if let Some(c) = source.fg {
                    cell.fg = Rgb::new(c.0, c.1, c.2);
                }
                if let Some(c) = source.bg {
                    cell.bg = Rgb::new(c.0, c.1, c.2);
                }
            }
        }
        let cursor = grid.cursor;
        self.cursor = (cursor.visible && cursor.in_viewport && cursor.x < cols && cursor.y < rows)
            .then_some(Cursor {
                col: cursor.x,
                row: cursor.y,
                shape: match cursor.style {
                    crate::CursorStyle::Block => CursorShape::Block,
                    crate::CursorStyle::Bar => CursorShape::Bar,
                    crate::CursorStyle::Underline => CursorShape::Underline,
                    crate::CursorStyle::BlockHollow => CursorShape::HollowBlock,
                },
                visible: true,
                blink: cursor.blinking,
            });
    }
}

fn fill_cell(cell: &mut Cell, source: &crate::Cell, text: &[char], palette: &Palette) {
    fill_from_style(cell, &source.style, source.width, text, palette);
}

fn fill_from_style(
    cell: &mut Cell,
    style: &crate::Style,
    width: Width,
    text: &[char],
    palette: &Palette,
) {
    cell.ch = text.first().copied().unwrap_or(' ');
    cell.extra = match text.get(1..) {
        Some(rest) if !rest.is_empty() => Some(rest.iter().collect::<String>().into_boxed_str()),
        _ => None,
    };
    cell.fg = palette.resolve(style.fg, palette.foreground);
    cell.bg = palette.resolve(style.bg, palette.background);
    cell.underline_color = match style.underline_color {
        Color::Default => None,
        other => Some(palette.resolve(other, palette.foreground)),
    };
    cell.underline = match style.underline {
        TermUnderline::None => UnderlineStyle::None,
        TermUnderline::Single => UnderlineStyle::Single,
        TermUnderline::Double => UnderlineStyle::Double,
        TermUnderline::Curly => UnderlineStyle::Curly,
        TermUnderline::Dotted => UnderlineStyle::Dotted,
        TermUnderline::Dashed => UnderlineStyle::Dashed,
    };
    cell.bold = style.bold;
    cell.italic = style.italic;
    cell.faint = style.faint;
    cell.inverse = style.inverse;
    cell.invisible = style.invisible;
    cell.strikethrough = style.strikethrough;
    cell.wide = width == Width::Wide;
    cell.wide_spacer = matches!(width, Width::SpacerTail | Width::SpacerHead);
    cell.selected = false;
}

/// Whether a character takes two columns, by the East Asian Width ranges that matter in
/// practice (CJK, Hangul, kana, fullwidth forms, emoji). For [`GridSnapshot::write`] only;
/// a terminal's own cells say so themselves.
pub fn is_wide(ch: char) -> bool {
    matches!(u32::from(ch),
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
        | 0x20000..=0x3FFFD)
}

/// The colours a terminal's palette indices and default colours stand for: the editor's
/// theme, as the renderer is to show them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Palette {
    pub foreground: Rgb,
    pub background: Rgb,
    pub colors: [Rgb; 256],
}

impl Default for Palette {
    fn default() -> Palette {
        Palette::xterm(Rgb::new(0x20, 0x20, 0x20), Rgb::new(0xFF, 0xFF, 0xFF))
    }
}

impl Palette {
    /// xterm's 256 colours with the given default foreground and background.
    pub fn xterm(foreground: Rgb, background: Rgb) -> Palette {
        const BASE: [u32; 16] = [
            0x000000, 0xCD0000, 0x00CD00, 0xCDCD00, 0x0000EE, 0xCD00CD, 0x00CDCD, 0xE5E5E5,
            0x7F7F7F, 0xFF0000, 0x00FF00, 0xFFFF00, 0x5C5CFF, 0xFF00FF, 0x00FFFF, 0xFFFFFF,
        ];
        let mut colors = [Rgb::default(); 256];
        for (i, rgb) in BASE.iter().enumerate() {
            colors[i] = Rgb::from_u32(*rgb);
        }
        let level = |v: usize| if v == 0 { 0 } else { (55 + 40 * v) as u8 };
        for i in 0..216 {
            colors[16 + i] = Rgb::new(level(i / 36), level(i / 6 % 6), level(i % 6));
        }
        for i in 0..24 {
            let v = (8 + 10 * i) as u8;
            colors[232 + i] = Rgb::new(v, v, v);
        }
        Palette {
            foreground,
            background,
            colors,
        }
    }

    /// The colour `color` stands for, `default` when none is set.
    pub fn resolve(&self, color: Color, default: Rgb) -> Rgb {
        match color {
            Color::Default => default,
            Color::Palette(index) => self.colors[usize::from(index)],
            Color::Rgb(r, g, b) => Rgb::new(r, g, b),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_xterm_palette_has_its_cube_and_greys() {
        let palette = Palette::default();
        assert_eq!(palette.colors[1], Rgb::from_u32(0xCD0000));
        assert_eq!(palette.colors[16], Rgb::new(0, 0, 0));
        assert_eq!(palette.colors[196], Rgb::new(255, 0, 0));
        assert_eq!(palette.colors[231], Rgb::new(255, 255, 255));
        assert_eq!(palette.colors[232], Rgb::new(8, 8, 8));
        assert_eq!(palette.colors[255], Rgb::new(238, 238, 238));
    }

    #[test]
    fn writing_marks_the_row_and_puts_spacers_after_wide_characters() {
        let (fg, bg) = (Rgb::new(1, 2, 3), Rgb::new(4, 5, 6));
        let mut grid = GridSnapshot::new(6, 2, fg, bg);
        grid.next_generation();
        grid.write(0, 1, "a日b", fg, bg);
        assert_eq!(grid.dirty().collect::<Vec<_>>(), [1]);
        let row = grid.row(1);
        assert_eq!(row[0].ch, 'a');
        assert!(row[1].wide && row[1].ch == '日');
        assert!(row[2].wide_spacer);
        assert_eq!(row[3].ch, 'b');
        assert!(row[4].is_blank());
        assert_eq!(grid.generation, 2);
    }
}
