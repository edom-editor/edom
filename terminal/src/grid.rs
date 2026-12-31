//! The visible grid of a terminal as plain data, for whoever draws it.
//!
//! A [`Grid`] is a copy of what the terminal shows: one [`GridRow`] per row of the viewport,
//! each with the generation it last changed in, the cursor, and the default colours. A
//! session keeps one current on the reader thread and hands out the rows that changed
//! ([`crate::Session::take_update`]), so a renderer redraws exactly the rows whose
//! generation is newer than the one it drew last. A row is built once, when a look finds
//! it changed, and is never changed after: the session's copies and the editor's share it
//! behind an [`Arc`] (TERM-0049).
//!
//! No handle, pointer or lifetime of the library is in here.

use std::sync::Arc;

use crate::{RowPrompt, Semantic, Style, Width};

/// A colour as red, green and blue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct Rgb(pub u8, pub u8, pub u8);

/// The colours a terminal uses where a program asks for none, and what its palette's first
/// sixteen entries stand for: the editor's theme, given to the library so that a program
/// that asks (OSC 10, 11, 4; `CSI ? 996 n`) is told what is shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Colors {
    pub foreground: Rgb,
    pub background: Rgb,
    pub cursor: Rgb,
    /// Black, red, green, yellow, blue, magenta, cyan, white, then their bright forms.
    pub ansi: [Rgb; 16],
}

impl Colors {
    /// The whole palette: [`Colors::ansi`], then xterm's 6×6×6 cube and 24 greys.
    pub fn palette(&self) -> [Rgb; 256] {
        let mut colors = [Rgb::default(); 256];
        colors[..16].copy_from_slice(&self.ansi);
        let level = |v: usize| if v == 0 { 0 } else { (55 + 40 * v) as u8 };
        for i in 0..216 {
            colors[16 + i] = Rgb(level(i / 36), level(i / 6 % 6), level(i % 6));
        }
        for i in 0..24 {
            let v = (8 + 10 * i) as u8;
            colors[232 + i] = Rgb(v, v, v);
        }
        colors
    }

    /// Whether the background is dark: its relative luminance is below one half.
    pub fn dark(&self) -> bool {
        let Rgb(r, g, b) = self.background;
        2126 * u32::from(r) + 7152 * u32::from(g) + 722 * u32::from(b) < 10_000 * 128
    }
}

/// One cell of a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GridCell {
    /// Where the cell's text starts in [`GridRow::text`], in bytes.
    pub start: u32,
    /// The length of the cell's text in bytes: 0 for a blank cell and for the second
    /// column of a wide character.
    pub len: u16,
    pub width: Width,
    /// The attributes as the program set them; colours may name palette entries.
    pub style: Style,
    /// The foreground with palette entries resolved, or `None` for the default.
    pub fg: Option<Rgb>,
    /// The background with palette entries resolved, or `None` for the default.
    pub bg: Option<Rgb>,
    /// The cell is part of an OSC 8 hyperlink; [`GridRow::links`] has the address.
    pub hyperlink: bool,
    pub semantic: Semantic,
}

/// A hyperlink (OSC 8) over the columns `start..end` of a row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub start: u16,
    pub end: u16,
    pub uri: String,
}

/// One row of the viewport.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GridRow {
    /// The [`Grid::generation`] in which this row last changed.
    pub generation: u64,
    /// The row's characters, one entry per column except the second columns of wide
    /// characters; blank cells are spaces. Not trimmed, so every cell's text is a slice
    /// of it.
    pub text: String,
    /// One per column.
    pub cells: Vec<GridCell>,
    /// The line goes on in the next row (a soft wrap).
    pub wrap: bool,
    /// Whether the row starts a prompt (OSC 133).
    pub prompt: RowPrompt,
    pub links: Vec<Link>,
}

impl GridRow {
    /// The text of column `x`: empty for a blank cell, the tail of a wide character, or a
    /// column past the end.
    pub fn cell_text(&self, x: usize) -> &str {
        self.cells
            .get(x)
            .and_then(|cell| {
                let start = cell.start as usize;
                self.text.get(start..start + usize::from(cell.len))
            })
            .unwrap_or("")
    }

    /// The row as a line of text, without trailing blanks.
    pub fn line(&self) -> &str {
        self.text.trim_end_matches(' ')
    }

    /// Whether the row's text runs on into the next row: a soft wrap whose last column is
    /// not blank, so that the last character of [`GridRow::line`] and the first of the next
    /// row are neighbours.
    pub fn runs_on(&self) -> bool {
        self.wrap
            && self.cells.last().is_some_and(|cell| {
                cell.width != Width::Narrow
                    || !self.cell_text(self.cells.len() - 1).trim().is_empty()
            })
    }

    /// The address of the link over column `x`, if there is one.
    pub fn link_at(&self, x: u16) -> Option<&str> {
        self.links
            .iter()
            .find(|link| link.start <= x && x < link.end)
            .map(|link| link.uri.as_str())
    }
}

/// How the program asked the cursor to be drawn (DECSCUSR).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CursorStyle {
    Bar,
    #[default]
    Block,
    Underline,
    BlockHollow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GridCursor {
    /// Column and row in the viewport. Meaningful only with `in_viewport`.
    pub x: u16,
    pub y: u16,
    /// The cursor is inside the viewport (it is not when the view is scrolled back).
    pub in_viewport: bool,
    /// The program has not hidden the cursor (DECTCEM).
    pub visible: bool,
    pub blinking: bool,
    pub style: CursorStyle,
    /// The program asked for `style` itself (DECSCUSR), rather than having the default
    /// (spec/platform/terminals.md R177).
    pub style_asked: bool,
    /// The cursor is on the second column of a wide character.
    pub wide_tail: bool,
}

/// The viewport of a terminal: what to draw.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Grid {
    pub cols: u16,
    /// Top to bottom. Shared, not copied: a row that changes is replaced by a new one.
    pub rows: Vec<Arc<GridRow>>,
    pub cursor: GridCursor,
    /// Grows by one with every change that reaches this copy; a row's generation is the
    /// generation it last changed in.
    pub generation: u64,
    pub foreground: Rgb,
    pub background: Rgb,
    /// A full-screen program is running on the alternate screen.
    pub alternate_screen: bool,
}

impl Grid {
    /// The rows that changed after generation `seen`, top to bottom. Everything, after a
    /// resize changed the number of rows since then (the caller compares its own count).
    pub fn rows_changed_since(&self, seen: u64) -> impl Iterator<Item = u16> + '_ {
        self.rows
            .iter()
            .enumerate()
            .filter(move |(_, row)| row.generation > seen)
            .map(|(y, _)| y as u16)
    }
}
