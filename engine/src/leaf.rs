//! The virtualised text leaf: a view of a buffer inside one box.
//!
//! To style and layout a text leaf is a single opaque box. What is inside is drawn here:
//! only the lines that are in view are read from the rope, each is shaped once and kept in
//! the per-line cache ([`crate::text`]), and a keystroke shapes one line. The view owns the
//! scroll offsets that keep point visible, draws the selection and the cursor, and maps a
//! point to a character offset and back.
//!
//! There are two forms. [`paint_lines`] shows a buffer line by line and scrolls in both
//! directions; the window's buffer area is one. [`paint_one_line`] shows a whole buffer on
//! one line with line breaks made visible; the minibuffer's input is one.

use std::borrow::Cow;

use edom_core::edom_syntax::{Face, Syntax};
use edom_core::wrap::LineRows;
use edom_core::{Buffer, FaceTable, LineNumbers, Selection, TextRange, Underline};
use edom_protocol::Value;
use std::sync::Arc;
use vello::kurbo::{Affine, BezPath, Rect as KurboRect, Stroke};
use vello::peniko::{Color, Fill};
use vello::Scene;

use crate::damage::{hash_between, Mark, PaintRegion, RegionKey};
use crate::glyphs::GlyphBatch;
use crate::text::{ColorSpan, Text};
use crate::view::{Rect, Theme};

/// How a cursor is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CursorShape {
    Block,
    /// Evil insert state.
    Bar,
    /// The cursor of a buffer that keys do not go to.
    Hollow,
}

/// The scroll position of one view of a text leaf.
///
/// For a window the first line is the core's ([`edom_core::WindowView::top_line`]): it is
/// written here before each paint, and the paint moves it only as far as the box it found
/// needs to keep the cursor inside. The horizontal offset is the view's own.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct LeafScroll {
    /// The first line that is to be in view: the core's, what point is kept below.
    pub top_line: usize,
    /// Horizontal scroll in pixels.
    pub scroll_x: f32,
    /// The first line drawn, and how many pixels of it are above the box: where the view's
    /// pixel scroll position is (EN-0006). `top_line` and no pixels at rest; another line
    /// while a glide runs towards `top_line`.
    pub first: usize,
    pub offset: f32,
    /// In `visual-line-mode` (EN-0007): the width in columns lines are wrapped at, and the
    /// row of `first` the view starts on. Rows are what the pixel position counts then.
    pub wrap: Option<usize>,
    pub first_row: usize,
}

impl LeafScroll {
    /// Lines drawn, whole or in part, in a box `height` high: those from
    /// [`LeafScroll::first`] whose top is above the box's bottom.
    fn lines_drawn(&self, line_h: f32, height: f32) -> usize {
        if line_h <= 0.0 {
            return 0;
        }
        ((height.max(0.0) + self.offset) / line_h).ceil() as usize
    }
}

/// The colours a leaf is drawn with, from the computed style of its box and the theme.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LeafColors {
    pub text: Color,
    pub cursor: Color,
    /// The character under a block cursor.
    pub cursor_text: Color,
    pub selection: Color,
    /// The text colours of the `face` property's values.
    pub faces: FaceColors,
}

/// The text property that colours a range of a buffer's text. A value with no colour in
/// [`FaceColors`] leaves the text in the leaf's colour.
pub(crate) const FACE_PROPERTY: &str = "face";

/// The colours of the faces the `face` property names (every face defined, the core's and
/// the packages', decision 0149) and of the syntax faces, with the theme's other choices
/// for buffer text (decision 0033).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FaceColors {
    /// Every face defined, as the theme draws it.
    pub named: Arc<FaceTable>,
    /// The colour of each syntax face (tree-sitter's highlights, `docs/design/decisions/syntax.md`),
    /// indexed by [`Face::index`]. Their names are faces of the `face` property too.
    pub syntax: [Color; Face::ALL.len()],
    /// Each syntax face's [`ITALIC`] and [`BOLD`].
    pub styles: [u8; Face::ALL.len()],
    /// How a face's wavy underline is drawn (the theme's `spell-underline`).
    pub spell_underline: Underline,
    /// visual-fill-column's margins, when they are not the background.
    pub margin: Option<Color>,
    /// Line numbers (EN-0018), and the current line's.
    pub line_number: Color,
    pub line_number_current: Color,
    /// A soft glow round the block cursor.
    pub glow: bool,
}

/// A span's text in the font's italic.
pub(crate) const ITALIC: u8 = 1;
/// A span's text in the font's bold.
pub(crate) const BOLD: u8 = 2;

/// `0xRRGGBB` as a colour.
fn rgb(c: u32) -> Color {
    Color::from_rgba8((c >> 16) as u8, (c >> 8) as u8, c as u8, 0xFF)
}

impl FaceColors {
    /// The core's faces in `theme`, comments and keywords in italic: what a view draws
    /// before the editor gives it its faces.
    pub(crate) fn from_theme(theme: &Theme) -> FaceColors {
        FaceColors::with(theme, true, Arc::new(FaceTable::core(&theme.spec, true)))
    }

    /// The faces of `theme`, `named` the face table drawn in it; with `italic_constructs`
    /// comments, docstrings and keywords in italic (decision 0032).
    pub(crate) fn with(
        theme: &Theme,
        italic_constructs: bool,
        named: Arc<FaceTable>,
    ) -> FaceColors {
        let p = theme.palette();
        let mut styles = [0; Face::ALL.len()];
        for face in Face::ALL {
            let (italic, bold) = theme.face_style(face, italic_constructs);
            styles[face.index()] = (u8::from(italic) * ITALIC) | (u8::from(bold) * BOLD);
        }
        FaceColors {
            named,
            syntax: theme.syntax.map(rgb),
            styles,
            spell_underline: theme.spec.spell_underline,
            margin: (p.margin != theme.background).then(|| rgb(p.margin)),
            line_number: rgb(p.line_number),
            line_number_current: rgb(p.line_number_current),
            glow: theme.spec.cursor_glow,
        }
    }

    /// The italic and bold of a syntax face.
    pub(crate) fn style(&self, face: Face) -> u8 {
        self.styles[face.index()]
    }

    /// The italic and bold of face `name` of the `face` property.
    pub(crate) fn style_of(&self, name: &str) -> u8 {
        self.named.get(name).map_or(0, |face| {
            (u8::from(face.italic) * ITALIC) | (u8::from(face.bold) * BOLD)
        })
    }

    /// The background of face `name`, if it has one (Agda's goals and problems, the match
    /// a query-replace asks about).
    pub(crate) fn background(&self, name: &str) -> Option<Color> {
        self.named.get(name)?.background.map(rgb)
    }

    /// The colour of a syntax face.
    pub(crate) fn face(&self, face: Face) -> Color {
        self.syntax[face.index()]
    }

    /// The colour of face `name`, if it has one.
    #[cfg(test)]
    pub(crate) fn get(&self, name: &str) -> Option<Color> {
        self.named.get(name)?.foreground.map(rgb)
    }

    /// Face `name` over bytes `start..end` of a line, if it changes how the text is drawn:
    /// it has a foreground, italic or bold (decision 0149: a face that sets only bold is
    /// drawn as bold in the colour under it).
    pub(crate) fn run(&self, name: &str, start: usize, end: usize) -> Option<FaceRun> {
        let color = self.named.get(name)?.foreground.map(rgb);
        let style = self.style_of(name);
        (color.is_some() || style != 0).then_some(FaceRun {
            start,
            end,
            color,
            style,
        })
    }
}

/// What every leaf paint needs besides the leaf itself.
pub(crate) struct LeafContext<'a> {
    pub text: &'a mut Text,
    pub colors: LeafColors,
    /// Display scale factor: line widths are whole pixels at this scale.
    pub scale: f32,
    /// Size of the frame, to clip reported rectangles to.
    pub frame: (f32, f32),
    /// Where the text goes when it is drawn from the glyph atlas ([`crate::glyphs`]):
    /// `None` draws it with vello, as a leaf that something is drawn over must be.
    pub glyphs: Option<&'a mut GlyphBatch>,
    /// Where to keep the parts of the scene each row of a window's text encoded, and the
    /// window's id (EN-0022).
    pub regions: Option<(&'a mut Vec<PaintRegion>, edom_core::WindowId)>,
    /// The clips pushed while the text goes to the glyph batch, innermost last: vello's
    /// scene gets a clip layer only around what it draws inside them (a wavy underline, a
    /// cursor's glow), not one per row cut by the box's edge (EN-0022).
    pub vello_clips: Vec<KurboRect>,
    /// Whether a block or bar cursor is drawn: `false` in a dark spell of the blinking
    /// cursor, when its place is still reported (R90).
    pub cursor_lit: bool,
}

/// Clip what follows to `rect`: with a clip layer in vello's scene, or, when the text goes
/// to the glyph batch, in the batch and around what vello draws in it ([`clipped`]).
pub(crate) fn push_clip(cx: &mut LeafContext<'_>, scene: &mut Scene, rect: &KurboRect) {
    match cx.glyphs.as_deref_mut() {
        Some(batch) => {
            batch.push_clip(*rect);
            cx.vello_clips.push(*rect);
        }
        None => scene.push_clip_layer(Fill::NonZero, Affine::IDENTITY, rect),
    }
}

pub(crate) fn pop_clip(cx: &mut LeafContext<'_>, scene: &mut Scene) {
    match cx.glyphs.as_deref_mut() {
        Some(batch) => {
            batch.pop_clip();
            cx.vello_clips.pop();
        }
        None => scene.pop_layer(),
    }
}

/// Draw with vello inside the clips pushed while the text goes to the glyph batch.
fn clipped(cx: &LeafContext<'_>, scene: &mut Scene, draw: impl FnOnce(&mut Scene)) {
    let clip = cx.vello_clips.iter().copied().reduce(|a, b| a.intersect(b));
    match clip {
        Some(clip) => {
            scene.push_clip_layer(Fill::NonZero, Affine::IDENTITY, &clip);
            draw(scene);
            scene.pop_layer();
        }
        None => draw(scene),
    }
}

/// Fill `rect` over what the leaf drew so far: with the glyph pass when the text is in it,
/// so that the order of a row's background, its text and what is drawn over the text is
/// the order they are painted in, as it is in vello's scene (a row's background covers
/// the descenders of the row above).
fn fill_over_text(cx: &mut LeafContext<'_>, scene: &mut Scene, rect: &KurboRect, color: Color) {
    match cx.glyphs.as_deref_mut() {
        Some(batch) => batch.rect(*rect, color),
        None => scene.fill(Fill::NonZero, Affine::IDENTITY, color, None, rect),
    }
}

/// The origin of a translation, for the glyph batch.
fn origin(at: Affine) -> (f32, f32) {
    let t = at.translation();
    (t.x as f32, t.y as f32)
}

/// Where a leaf paint put things, in frame pixels.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct LeafDrawn {
    /// Where in the scene the rows started and ended, when their regions were kept.
    pub rows_span: Option<(Mark, Mark)>,
    pub cursor: Option<Rect>,
    /// One rectangle per visible line of the selection.
    pub selection: Vec<Rect>,
    /// Whole lines that fit in the box.
    pub rows: usize,
    /// The line numbers drawn (EN-0018), top to bottom.
    pub numbers: Vec<NumberDrawn>,
}

/// One line number as drawn: the number, whether in the current line's face, and where, in
/// frame pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct NumberDrawn {
    pub number: usize,
    pub current: bool,
    /// The column's left edge and the row's top.
    pub x: f32,
    pub y: f32,
}

/// A line longer than this many characters is shown, in a window that does not wrap it,
/// through a window of the columns in view: it is never shaped or drawn whole (a minified
/// file of one 3.5 MB line made a scene too large for the GPU, every frame). Its columns
/// are a cell each: tabs and wide characters are not laid out in it, and its colours and
/// selection are not drawn, as Emacs's `so-long-mode` gives such lines up. The core's own
/// threshold for keeping a long line's rows, so the two cannot drift apart.
pub(crate) const LONG_LINE: usize = edom_core::wrap::LONG_ROWS;
/// Columns either side of those in view that a long line's window takes in.
const LONG_LINE_MARGIN: usize = 256;

/// Whether line `number` of `buffer` is drawn as a long line in a window that does not
/// wrap.
fn is_long(buffer: &Buffer, number: usize) -> bool {
    buffer.line_end(number) - buffer.line_start(number) > LONG_LINE
}

/// The columns `[from, to)` of a long line of `chars` characters to draw in a box `width`
/// wide scrolled `scroll_x` pixels sideways, and their text, a character a column.
fn long_window(
    buffer: &Buffer,
    number: usize,
    scroll_x: f32,
    width: f32,
    cell_w: f32,
) -> (usize, String) {
    let start = buffer.line_start(number);
    let chars = buffer.line_end(number) - start;
    let first = (scroll_x.max(0.0) / cell_w).floor() as usize;
    let shown = (width.max(0.0) / cell_w).ceil() as usize + 1;
    let from = first.saturating_sub(LONG_LINE_MARGIN).min(chars);
    let to = (first + shown + LONG_LINE_MARGIN).min(chars);
    let text = buffer
        .rope()
        .slice(start + from..start + to)
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    (from, text)
}

/// One line of a buffer without its line break. Borrowed when the rope stores it in one piece.
pub(crate) fn line_text(buffer: &Buffer, line: usize) -> Cow<'_, str> {
    let (start, end) = (buffer.line_start(line), buffer.line_end(line));
    Cow::from(buffer.rope().slice(start..end))
}

/// A line as shown: the buffer's line with the `after` texts of ranges that end in it put
/// in (an Agda goal's number), and the way between positions of the two.
pub(crate) struct DisplayLine<'a> {
    raw: Cow<'a, str>,
    shown: Option<String>,
    /// Where text was put in, as a byte of the raw line, and how many bytes; in order.
    inserts: Vec<(usize, usize)>,
}

impl<'a> DisplayLine<'a> {
    /// Line `number` of `buffer`, with the after texts of those of `ranges` that end in it.
    pub(crate) fn new<'r>(
        buffer: &'a Buffer,
        number: usize,
        ranges: impl IntoIterator<Item = &'r TextRange>,
    ) -> DisplayLine<'a> {
        let raw = line_text(buffer, number);
        let (start, end) = (buffer.line_start(number), buffer.line_end(number));
        let mut afters: Vec<(usize, &str)> = ranges
            .into_iter()
            .filter(|r| r.end >= start && r.end <= end && r.end > r.start)
            .filter_map(|r| Some((r.end - start, r.after.as_deref()?)))
            .collect();
        if afters.is_empty() {
            return DisplayLine {
                raw,
                shown: None,
                inserts: Vec::new(),
            };
        }
        afters.sort_by_key(|(at, _)| *at);
        let mut shown = String::with_capacity(raw.len() + 8);
        let mut inserts = Vec::with_capacity(afters.len());
        let mut from = 0;
        for (at, text) in afters {
            let byte = byte_of(&raw, at);
            shown.push_str(&raw[from..byte]);
            shown.push_str(text);
            inserts.push((byte, text.len()));
            from = byte;
        }
        shown.push_str(&raw[from..]);
        DisplayLine {
            raw,
            shown: Some(shown),
            inserts,
        }
    }

    /// The text to draw.
    pub(crate) fn text(&self) -> &str {
        self.shown.as_deref().unwrap_or(&self.raw)
    }

    /// The buffer's line.
    pub(crate) fn raw(&self) -> &str {
        &self.raw
    }

    /// Where byte `b` of the raw line is shown: after what was put in at or before it.
    pub(crate) fn byte(&self, b: usize) -> usize {
        b + self
            .inserts
            .iter()
            .take_while(|(at, _)| *at <= b)
            .map(|(_, n)| n)
            .sum::<usize>()
    }

    /// Where character `n` of the raw line is shown.
    pub(crate) fn char_byte(&self, n: usize) -> usize {
        self.byte(byte_of(&self.raw, n))
    }

    /// The byte of the raw line shown at byte `d`; inside inserted text, where it was put.
    pub(crate) fn raw_byte(&self, d: usize) -> usize {
        let mut shift = 0;
        for (at, n) in &self.inserts {
            let shown_at = at + shift;
            if d < shown_at {
                break;
            }
            if d < shown_at + n {
                return *at;
            }
            shift += n;
        }
        d - shift
    }

    /// Spans in bytes of the raw line, as spans of the shown one.
    fn map_spans(&self, spans: Vec<ColorSpan>) -> Vec<ColorSpan> {
        if self.inserts.is_empty() {
            return spans;
        }
        spans
            .into_iter()
            .map(|span| ColorSpan {
                start: self.byte(span.start),
                end: self.byte(span.end),
                ..span
            })
            .collect()
    }
}

/// The part of a shown line that one screen row draws: characters `[from, to)` of the
/// buffer's line and bytes `[start, end)` of the shown one. A line that is not wrapped is
/// one segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Segment {
    from: usize,
    to: usize,
    start: usize,
    end: usize,
    /// Whether this is the line's last row: the one its end and its line break are on.
    last: bool,
}

impl Segment {
    /// Row `row` of `shown`, whose rows are `rows`.
    fn of(shown: &DisplayLine<'_>, rows: &LineRows, row: usize) -> Segment {
        let (from, to) = rows.range(row);
        let last = rows.is_last(row);
        Segment {
            from,
            to,
            start: if row == 0 { 0 } else { shown.char_byte(from) },
            end: if last {
                shown.text().len()
            } else {
                shown.char_byte(to)
            },
            last,
        }
    }

    /// The text the row draws.
    fn text<'a>(&self, shown: &'a DisplayLine<'_>) -> &'a str {
        &shown.text()[self.start..self.end]
    }

    /// Where byte `byte` of the shown line is, from the left of the row, and the advance
    /// of the character there.
    fn caret(&self, text: &mut Text, shown: &DisplayLine<'_>, byte: usize) -> (f32, Option<f32>) {
        let row = self.text(shown);
        if row.is_empty() {
            return (0.0, None);
        }
        text.line(row)
            .caret(byte.clamp(self.start, self.end) - self.start)
    }

    /// Where character `n` of the buffer's line is, from the left of the row.
    fn x(&self, text: &mut Text, shown: &DisplayLine<'_>, n: usize) -> f32 {
        let byte = match n >= self.to && !self.last {
            true => self.end,
            false => shown.char_byte(n),
        };
        self.caret(text, shown, byte).0
    }

    /// The spans of the whole shown line that fall in the row, in bytes of the row.
    fn spans(&self, spans: &[ColorSpan]) -> Vec<ColorSpan> {
        spans
            .iter()
            .filter_map(|span| {
                let (start, end) = (span.start.max(self.start), span.end.min(self.end));
                (start < end).then(|| ColorSpan {
                    start: start - self.start,
                    end: end - self.start,
                    ..*span
                })
            })
            .collect()
    }
}

/// The rows of line `shown` at `wrap` columns, or the line as one row.
fn rows_of(shown: &DisplayLine<'_>, chars: usize, wrap: Option<usize>) -> LineRows {
    match wrap {
        Some(width) => LineRows::of(shown.raw(), width),
        None => LineRows {
            breaks: Vec::new(),
            len: chars,
        },
    }
}

/// The byte offset of character `n` of `text`.
pub(crate) fn byte_of(text: &str, n: usize) -> usize {
    if text.is_ascii() {
        return n.min(text.len());
    }
    text.char_indices()
        .nth(n)
        .map_or(text.len(), |(byte, _)| byte)
}

/// `text` with line breaks made visible, so it is laid out as one line. Characters map one to
/// one.
pub(crate) fn one_line(text: &str) -> Cow<'_, str> {
    if text.contains('\n') {
        Cow::Owned(text.replace('\n', "\u{23ce}"))
    } else {
        Cow::Borrowed(text)
    }
}

/// The part of a rectangle inside the frame, in whole pixels. `None` if nothing is inside.
pub(crate) fn pixel_rect(
    frame: (f32, f32),
    x: f32,
    y: f32,
    width: f32,
    height: f32,
) -> Option<Rect> {
    let x0 = x.round().clamp(0.0, frame.0);
    let y0 = y.round().clamp(0.0, frame.1);
    let x1 = (x + width).round().clamp(0.0, frame.0);
    let y1 = (y + height).round().clamp(0.0, frame.1);
    (x1 > x0 && y1 > y0).then_some(Rect {
        x: x0 as u32,
        y: y0 as u32,
        width: (x1 - x0) as u32,
        height: (y1 - y0) as u32,
    })
}

fn kurbo(x0: f32, y0: f32, x1: f32, y1: f32) -> KurboRect {
    KurboRect::new(f64::from(x0), f64::from(y0), f64::from(x1), f64::from(y1))
}

/// The column of line numbers left of a view's text (EN-0018): what it shows, and its
/// left edge in frame pixels. It is [`LineNumbers::gutter`] cells wide and ends where the
/// text starts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Gutter {
    pub numbers: LineNumbers,
    pub x: f32,
}

/// The signed screen rows from the first row drawn, row `first_row` of line `first`, to
/// the cursor's row at `point`: what `visual` line numbers count from. Counted when the
/// cursor is near the rows drawn, estimated past that (a glide far from point).
fn cursor_rows(
    buffer: &Buffer,
    wrap: Option<usize>,
    (first, first_row): (usize, usize),
    point: usize,
    near: usize,
) -> i64 {
    let Some(width) = wrap else {
        return buffer.line_of(point) as i64 - first as i64;
    };
    use edom_core::wrap;
    let top = (first, first_row);
    let at = wrap::row_of_pos(buffer, width, point);
    let counted = match at >= top {
        true => wrap::rows_between(buffer, width, top, at, near).map(|n| n as i64),
        false => wrap::rows_between(buffer, width, at, top, near).map(|n| -(n as i64)),
    };
    counted.unwrap_or_else(|| {
        wrap::global_row(buffer, width, at) as i64 - wrap::global_row(buffer, width, top) as i64
    })
}

/// Draw the numbers of the rows drawn, `(line, row in the line, top)` each, in the column
/// `gutter`; `current` is the line of the window's point and `cursor` the rows from the
/// first row drawn to point's. Rows cut by the box's edges are clipped to it.
#[allow(clippy::too_many_arguments)]
fn paint_numbers(
    cx: &mut LeafContext<'_>,
    scene: &mut Scene,
    gutter: Gutter,
    rows: &[(usize, usize, f32)],
    current: usize,
    cursor: i64,
    top: f32,
    height: f32,
) -> Vec<NumberDrawn> {
    let m = cx.text.metrics();
    let numbers = gutter.numbers;
    let mut drawn_numbers = Vec::with_capacity(rows.len());
    let x = f64::from(gutter.x.round());
    let right = gutter.x + numbers.gutter() as f32 * m.cell_w;
    let edge = kurbo(gutter.x, top, right, top + height);
    let (dim, bright) = (
        cx.colors.faces.line_number,
        cx.colors.faces.line_number_current,
    );
    for (drawn, &(line, row, row_top)) in rows.iter().enumerate() {
        let from_cursor = (drawn as i64 - cursor).unsigned_abs() as usize;
        let Some(number) = numbers.number(line, row, current, from_cursor) else {
            continue;
        };
        let is_current = numbers.is_current(line, row, current, from_cursor);
        let color = if is_current { bright } else { dim };
        drawn_numbers.push(NumberDrawn {
            number,
            current: is_current,
            x: x as f32,
            y: row_top,
        });
        let label = numbers.label(number);
        let cut = row_top < top || row_top + m.line_h > top + height;
        if cut {
            push_clip(cx, scene, &edge);
        }
        let at = Affine::translate((x, f64::from(row_top + m.baseline)));
        if let Some(batch) = cx.glyphs.as_deref_mut() {
            batch.line(&cx.text.line_glyphs(&label), origin(at), color);
        } else {
            crate::text::append(scene, cx.text.styled_fragment(&label, &[], color), at);
        }
        if cut {
            pop_clip(cx, scene);
        }
    }
    drawn_numbers
}

/// Whole lines that fit in a box `height` high.
pub(crate) fn rows_in(text: &Text, height: f32) -> usize {
    (height.max(0.0) / text.metrics().line_h).floor() as usize
}

/// Draw the visible lines of `buffer` in the box `area`, with its selection and, if `shape`
/// says so, a cursor at `point`, scrolling so that the cursor is visible. Only the visible
/// lines are read from the rope, and only theirs are highlighted, in the faces of the
/// buffer's syntax if it has one.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_lines(
    cx: &mut LeafContext<'_>,
    scroll: &mut LeafScroll,
    buffer: &Buffer,
    point: usize,
    selection: Option<Selection>,
    shape: Option<CursorShape>,
    area: KurboRect,
    gutter: Option<Gutter>,
    scene: &mut Scene,
) -> LeafDrawn {
    let m = cx.text.metrics();
    let (left, top, width) = (area.x0 as f32, area.y0 as f32, area.width() as f32);
    let rows = rows_in(cx.text, area.height() as f32);
    let mut drawn = LeafDrawn {
        rows,
        ..LeafDrawn::default()
    };
    let point = point.min(buffer.len_chars());
    let len_lines = buffer.len_lines();
    let cursor_line = buffer.line_of(point);
    let cursor_column = point - buffer.line_start(cursor_line);

    if scroll.wrap.is_some() {
        // Wrapped lines fit the box: no horizontal scroll, and the core keeps point among
        // the rows shown.
        scroll.scroll_x = 0.0;
    } else {
        // Where the cursor is within its line.
        let (cursor_x, cursor_advance) = if is_long(buffer, cursor_line) {
            (cursor_column as f32 * m.cell_w, None)
        } else {
            let line = DisplayLine::new(buffer, cursor_line, buffer.ranges());
            if line.text().is_empty() {
                (0.0, None)
            } else {
                let byte = line.char_byte(cursor_column);
                cx.text.line(line.text()).caret(byte)
            }
        };
        scroll_to(
            scroll,
            rows,
            width,
            cursor_line,
            cursor_x,
            cursor_advance.unwrap_or(m.cell_w),
        );
    }

    let origin_x = f64::from(left - scroll.scroll_x);
    let (first, offset) = (scroll.first, scroll.offset);
    let first_row = match scroll.wrap {
        Some(_) => scroll.first_row,
        None => 0,
    };
    let height = area.height() as f32;
    let drawn_rows = scroll.lines_drawn(m.line_h, height);
    let highlights = buffer
        .syntax()
        .map(|syntax| line_colors(cx, syntax, buffer, first..first + drawn_rows))
        .unwrap_or_default();
    // The ranges that reach the visible lines, once for all of them.
    let visible: Vec<&TextRange> = if buffer.ranges().is_empty() || first >= len_lines {
        Vec::new()
    } else {
        let from = buffer.line_start(first);
        let last = (first + drawn_rows).min(len_lines).saturating_sub(1);
        let to = buffer.line_end(last.max(first));
        buffer
            .ranges()
            .iter()
            .filter(|r| r.start <= to && r.end >= from)
            .collect()
    };
    // A line cut by the box's top or bottom edge is drawn inside a clip of its own, a thin
    // one: a clip over the whole box would cost vello a layer over all of it.
    let edge = kurbo(0.0, top, cx.frame.0, top + height);
    let x0 = left - scroll.scroll_x;
    // Text scrolled sideways is cut at the text's left edge, clear of the line numbers.
    let text_clip = gutter.is_some() && scroll.scroll_x > 0.0;
    if text_clip {
        let clip = kurbo(left, top, left + width, top + height);
        push_clip(cx, scene, &clip);
    }
    // The rows drawn, for their numbers: line, row of the line, top.
    let mut numbered: Vec<(usize, usize, f32)> = match gutter {
        Some(_) => Vec::with_capacity(drawn_rows),
        None => Vec::new(),
    };
    let mut row = 0;
    let mut number = first;
    let mut from_row = first_row;
    while row < drawn_rows && number < len_lines {
        if scroll.wrap.is_none() && is_long(buffer, number) {
            let row_top = top + row as f32 * m.line_h - offset;
            row += 1;
            if gutter.is_some() {
                numbered.push((number, 0, row_top));
            }
            let row_start = cx.regions.is_some().then(|| Mark::of(scene));
            let cut = row_top < top || row_top + m.line_h > top + height;
            if cut {
                push_clip(cx, scene, &edge);
            }
            let (from, line) = long_window(buffer, number, scroll.scroll_x, width, m.cell_w);
            let at = Affine::translate((
                f64::from(x0 + from as f32 * m.cell_w),
                f64::from(row_top + m.baseline),
            ));
            if !line.is_empty() {
                match cx.glyphs.as_deref_mut() {
                    Some(batch) => {
                        let color = cx.colors.text;
                        batch.line(&cx.text.line_glyphs(&line), origin(at), color);
                    }
                    None => draw_text(cx, scene, &line, at),
                }
            }
            if let (true, Some(shape)) = (number == cursor_line, shape) {
                let chars = buffer.line_end(number) - buffer.line_start(number);
                let x = x0 + cursor_column as f32 * m.cell_w;
                let advance = (cursor_column < chars).then_some(m.cell_w);
                // The block's character is redrawn from the window's text only when the
                // cursor is in it.
                let inside = cursor_column >= from && cursor_column < from + line.chars().count();
                let redraw = if inside { line.as_str() } else { "" };
                drawn.cursor = draw_cursor(cx, scene, shape, redraw, at, x, row_top, advance);
            }
            if cut {
                pop_clip(cx, scene);
            }
            if let (Some(start), Some((regions, window))) = (row_start, cx.regions.as_mut()) {
                let end = Mark::of(scene);
                drawn.rows_span = Some((drawn.rows_span.map_or(start, |span| span.0), end));
                if end != start {
                    let rect = kurbo(0.0, row_top - 8.0, cx.frame.0, row_top + m.line_h + 8.0);
                    regions.push(PaintRegion {
                        key: RegionKey::Row(*window, row - 1),
                        rect,
                        hash: hash_between(scene, start, end),
                    });
                }
            }
            number += 1;
            from_row = 0;
            continue;
        }
        if let (Some(cells), true) = (scroll.wrap, is_long(buffer, number)) {
            // A long line in a window that wraps (EN-0023): its rows are kept by the buffer
            // and only those shown are read from the rope, each drawn by itself in the text
            // colour, as a long line is drawn where it is not wrapped (EN-0020).
            let rows_of_line = buffer.line_rows_shared(number, cells);
            let start = buffer.line_start(number);
            let cursor_row = (number == cursor_line).then(|| rows_of_line.row_of(cursor_column));
            for r in from_row..rows_of_line.count() {
                if row >= drawn_rows {
                    break;
                }
                let (a, b) = rows_of_line.range(r);
                let line: String = buffer
                    .rope()
                    .slice(start + a..start + b)
                    .chars()
                    .map(|c| if c.is_control() { ' ' } else { c })
                    .collect();
                let row_top = top + row as f32 * m.line_h - offset;
                row += 1;
                if gutter.is_some() {
                    numbered.push((number, r, row_top));
                }
                let row_start = cx.regions.is_some().then(|| Mark::of(scene));
                let cut = row_top < top || row_top + m.line_h > top + height;
                if cut {
                    push_clip(cx, scene, &edge);
                }
                let at = Affine::translate((origin_x, f64::from(row_top + m.baseline)));
                if !line.is_empty() {
                    match cx.glyphs.as_deref_mut() {
                        Some(batch) => {
                            let color = cx.colors.text;
                            batch.line(&cx.text.line_glyphs(&line), origin(at), color);
                        }
                        None => draw_text(cx, scene, &line, at),
                    }
                }
                if let (Some(true), Some(shape)) = (cursor_row.map(|c| c == r), shape) {
                    let (cursor_x, advance) = if line.is_empty() {
                        (0.0, None)
                    } else {
                        let byte = byte_of(&line, cursor_column - a);
                        cx.text.line(&line).caret(byte)
                    };
                    let x = x0 + cursor_x;
                    drawn.cursor = draw_cursor(cx, scene, shape, &line, at, x, row_top, advance);
                }
                if cut {
                    pop_clip(cx, scene);
                }
                if let (Some(start), Some((regions, window))) = (row_start, cx.regions.as_mut()) {
                    let end = Mark::of(scene);
                    drawn.rows_span = Some((drawn.rows_span.map_or(start, |span| span.0), end));
                    if end != start {
                        let rect = kurbo(0.0, row_top - 8.0, cx.frame.0, row_top + m.line_h + 8.0);
                        regions.push(PaintRegion {
                            key: RegionKey::Row(*window, row - 1),
                            rect,
                            hash: hash_between(scene, start, end),
                        });
                    }
                }
            }
            number += 1;
            from_row = 0;
            continue;
        }
        let shown = DisplayLine::new(buffer, number, visible.iter().copied());
        let start = buffer.line_start(number);
        let chars = buffer.line_end(number) - start;
        let rows_of_line = rows_of(&shown, chars, scroll.wrap);
        // The colours of the whole line, cut per row below.
        let spans = if shown.text().is_empty() {
            Vec::new()
        } else {
            let raw = shown.raw();
            let faced = face_spans(cx, buffer, raw, start);
            let syntax = highlights
                .get(number - first)
                .map_or(&[][..], Vec::as_slice);
            let ranged = range_spans(cx, buffer, number, raw, &visible);
            let default = cx.colors.text;
            let base = paint(raw, syntax, &ranged, default);
            shown.map_spans(paint(raw, &base, &faced, default))
        };
        let cursor_row = (number == cursor_line).then(|| rows_of_line.row_of(cursor_column));
        for r in from_row..rows_of_line.count() {
            if row >= drawn_rows {
                break;
            }
            let seg = Segment::of(&shown, &rows_of_line, r);
            let line = seg.text(&shown);
            let row_top = top + row as f32 * m.line_h - offset;
            row += 1;
            if gutter.is_some() {
                numbered.push((number, r, row_top));
            }
            let row_start = cx.regions.is_some().then(|| Mark::of(scene));
            let cut = row_top < top || row_top + m.line_h > top + height;
            if cut {
                push_clip(cx, scene, &edge);
            }
            let at = Affine::translate((origin_x, f64::from(row_top + m.baseline)));
            fill_backgrounds(
                cx, scene, buffer, number, &shown, seg, &visible, x0, row_top,
            );
            if let Some(selection) = &selection {
                if let Some((from, to)) =
                    selected_span(cx.text, &shown, number, start, chars, selection, seg)
                {
                    let x = (x0 + from).round();
                    let w = (to - from).round().max(1.0);
                    let block = kurbo(x, row_top, x + w, row_top + m.line_h);
                    let highlight = cx.colors.selection;
                    fill_over_text(cx, scene, &block, highlight);
                    drawn
                        .selection
                        .extend(pixel_rect(cx.frame, x, row_top, w, m.line_h));
                }
            }
            if !line.is_empty() {
                let row_spans: Cow<'_, [ColorSpan]> = match scroll.wrap {
                    Some(_) => Cow::Owned(seg.spans(&spans)),
                    None => Cow::Borrowed(&spans),
                };
                let default = cx.colors.text;
                if let Some(batch) = cx.glyphs.as_deref_mut() {
                    let glyphs = match row_spans.is_empty() {
                        true => cx.text.line_glyphs(line),
                        false => cx.text.styled_glyphs(line, &row_spans, default),
                    };
                    batch.line(&glyphs, origin(at), default);
                } else if row_spans.is_empty() {
                    draw_text(cx, scene, line, at);
                } else {
                    crate::text::append(
                        scene,
                        cx.text.styled_fragment(line, &row_spans, default),
                        at,
                    );
                }
            }
            underline_ranges(
                cx, scene, buffer, number, &shown, seg, &visible, x0, row_top,
            );
            if let (Some(true), Some(shape)) = (cursor_row.map(|c| c == r), shape) {
                let byte = shown.char_byte(cursor_column);
                let (cursor_x, advance) = seg.caret(cx.text, &shown, byte);
                let mut x = x0 + cursor_x;
                let hangs = matches!(buffer.char_at(point), Some(' ' | '\t'));
                if scroll.wrap.is_some() && hangs {
                    // On blanks that hang past the edge of a row: at the edge, as Emacs shows
                    // it in the fringe.
                    x = x.min(left + width - advance.unwrap_or(m.cell_w));
                }
                drawn.cursor = draw_cursor(cx, scene, shape, line, at, x, row_top, advance);
            }
            if cut {
                pop_clip(cx, scene);
            }
            if let (Some(start), Some((regions, window))) = (row_start, cx.regions.as_mut()) {
                let end = Mark::of(scene);
                drawn.rows_span = Some((drawn.rows_span.map_or(start, |span| span.0), end));
                if end != start {
                    // The row, and a little more for a glow or an underline past its edges.
                    let rect = kurbo(0.0, row_top - 8.0, cx.frame.0, row_top + m.line_h + 8.0);
                    regions.push(PaintRegion {
                        key: RegionKey::Row(*window, row - 1),
                        rect,
                        hash: hash_between(scene, start, end),
                    });
                }
            }
        }
        number += 1;
        from_row = 0;
    }
    if text_clip {
        pop_clip(cx, scene);
    }
    if let Some(gutter) = gutter {
        let cursor = match gutter.numbers.kind {
            edom_core::LineNumberType::Visual => cursor_rows(
                buffer,
                scroll.wrap,
                (first, first_row),
                point,
                drawn_rows + 1,
            ),
            _ => 0,
        };
        drawn.numbers = paint_numbers(
            cx,
            scene,
            gutter,
            &numbered,
            cursor_line,
            cursor,
            top,
            height,
        );
    }
    drawn
}

/// The underline a face of the table sets itself, and its colour.
fn face_underline(faces: &FaceColors, name: &str) -> Option<(Underline, Color)> {
    let (style, color) = faces.named.get(name)?.underline?;
    Some((style, rgb(color)))
}

/// The underline colour of a range's face: the diagnostics' severities.
fn underline_color(face: &str) -> Option<Color> {
    Some(match face {
        "error" => Color::from_rgba8(0xe0, 0x40, 0x40, 0xff),
        "warning" => Color::from_rgba8(0xe0, 0xa0, 0x30, 0xff),
        "info" => Color::from_rgba8(0x40, 0x90, 0xe0, 0xff),
        "hint" => Color::from_rgba8(0x90, 0x90, 0x90, 0xff),
        // The keys an input method is reading (`\to`).
        "input-pending" => Color::from_rgba8(0x60, 0x70, 0xd0, 0xff),
        _ => return None,
    })
}

/// The part of line `number` that `range` covers, in characters of the line, if any.
fn covered(buffer: &Buffer, number: usize, range: &TextRange) -> Option<(usize, usize)> {
    let (start, end) = (buffer.line_start(number), buffer.line_end(number));
    if range.start > end || range.end < start || (range.end == start && range.start < start) {
        return None;
    }
    Some((range.start.max(start) - start, range.end.min(end) - start))
}

/// The faces of the ranges whose faces change how text is drawn (Agda's highlighting), as
/// runs in bytes of `raw`, line `number` of `buffer`, later ranges over earlier ones.
fn range_spans(
    cx: &LeafContext<'_>,
    buffer: &Buffer,
    number: usize,
    raw: &str,
    ranges: &[&TextRange],
) -> Vec<FaceRun> {
    ranges
        .iter()
        .filter_map(|range| {
            let name = range.face.as_deref()?;
            let (from, to) = covered(buffer, number, range)?;
            if to <= from {
                return None;
            }
            cx.colors
                .faces
                .run(name, byte_of(raw, from), byte_of(raw, to))
        })
        .collect()
}

/// The part `[from, to)` (characters of a line) that lies on row `seg`.
fn on_row(seg: Segment, from: usize, to: usize) -> Option<(usize, usize)> {
    let (a, b) = (from.max(seg.from), to.min(seg.to));
    (a < b).then_some((a, b))
}

/// Fill the backgrounds of the ranges with background faces (Agda's goals and problems)
/// on row `seg` of line `number`, before its text is drawn.
#[allow(clippy::too_many_arguments)]
fn fill_backgrounds(
    cx: &mut LeafContext<'_>,
    scene: &mut Scene,
    buffer: &Buffer,
    number: usize,
    shown: &DisplayLine<'_>,
    seg: Segment,
    ranges: &[&TextRange],
    x0: f32,
    row_top: f32,
) {
    let m = cx.text.metrics();
    // The ranges' backgrounds, then the `face` property's over them, as its text colour is
    // over theirs (decision 0149: every attribute of a face is drawn).
    let mut blocks: Vec<(usize, usize, Color)> = ranges
        .iter()
        .filter_map(|range| {
            let color = cx.colors.faces.background(range.face.as_deref()?)?;
            let (from, to) = covered(buffer, number, range)?;
            Some((from, to, color))
        })
        .collect();
    let property = buffer.prop_spans(FACE_PROPERTY);
    if !property.is_empty() {
        let (start, end) = (buffer.line_start(number), buffer.line_end(number));
        let first = property.partition_point(|span| span.end <= start);
        blocks.extend(
            property[first..]
                .iter()
                .take_while(|span| span.start < end)
                .filter_map(|span| {
                    let Value::Str(name) = &span.value else {
                        return None;
                    };
                    let color = cx.colors.faces.background(name)?;
                    Some((
                        span.start.max(start) - start,
                        span.end.min(end) - start,
                        color,
                    ))
                }),
        );
    }
    for (from, to, color) in blocks {
        let Some((from, to)) = on_row(seg, from, to) else {
            continue;
        };
        let a = seg.x(cx.text, shown, from);
        let b = seg.x(cx.text, shown, to);
        let block = kurbo(
            (x0 + a).round(),
            row_top,
            (x0 + b).round().max(x0 + a + 1.0),
            row_top + m.line_h,
        );
        fill_over_text(cx, scene, &block, color);
    }
}

/// Underline the parts of row `seg` of line `number` (shown as `shown`) that ranges with
/// an underline face cover. An empty range gets one cell.
#[allow(clippy::too_many_arguments)]
fn underline_ranges(
    cx: &mut LeafContext<'_>,
    scene: &mut Scene,
    buffer: &Buffer,
    number: usize,
    shown: &DisplayLine<'_>,
    seg: Segment,
    ranges: &[&TextRange],
    x0: f32,
    row_top: f32,
) {
    if ranges.is_empty() {
        return;
    }
    let m = cx.text.metrics();
    for range in ranges {
        let face = range.face.as_deref();
        // A face with an underline of its own draws it; else the severities' bar.
        let own = face.and_then(|f| face_underline(&cx.colors.faces, f));
        let Some(color) = own
            .map(|(_, c)| c)
            .or_else(|| face.and_then(underline_color))
        else {
            continue;
        };
        let Some((from, to)) = covered(buffer, number, range) else {
            continue;
        };
        let (a, b) = if to > from {
            let Some((from, to)) = on_row(seg, from, to) else {
                continue;
            };
            (seg.x(cx.text, shown, from), seg.x(cx.text, shown, to))
        } else {
            // An empty range is on the row it starts, the last at the line's end.
            if from < seg.from || (from >= seg.to && !seg.last) {
                continue;
            }
            let a = seg.x(cx.text, shown, from);
            (a, a + m.cell_w)
        };
        let y = (row_top + m.line_h - 2.0).round();
        if let Some((style, _)) = own {
            let x1 = (x0 + b).max(x0 + a + 1.0);
            // A wavy underline is drawn as the theme says wavy ones are.
            let style = match style {
                Underline::Wave => cx.colors.faces.spell_underline,
                other => other,
            };
            match style {
                Underline::Wave => {
                    let wave = wave(x0 + a, x1, y - 1.0);
                    clipped(cx, scene, |scene| {
                        scene.stroke(&Stroke::new(1.2), Affine::IDENTITY, color, None, &wave);
                    });
                }
                Underline::Line => {
                    let line = kurbo((x0 + a).round(), y, x1.round(), y + 1.0);
                    fill_over_text(cx, scene, &line, color);
                }
                Underline::Dots => {
                    let mut x = (x0 + a).round();
                    while x < x1 {
                        let dot = kurbo(x, y, (x + 1.5).min(x1), y + 1.5);
                        fill_over_text(cx, scene, &dot, color);
                        x += 3.0;
                    }
                }
            }
            continue;
        }
        let block = kurbo(
            (x0 + a).round(),
            y,
            (x0 + b).round().max(x0 + a + 1.0),
            y + 2.0,
        );
        fill_over_text(cx, scene, &block, color);
    }
}

/// A wavy line from `x0` to `x1` around height `y`: half waves of 2 pixels each way, as
/// Emacs draws `:underline (:style wave)`.
fn wave(x0: f32, x1: f32, y: f32) -> BezPath {
    const HALF: f64 = 2.0;
    const DEPTH: f64 = 1.5;
    let (x0, x1, y) = (f64::from(x0), f64::from(x1), f64::from(y));
    let mut path = BezPath::new();
    path.move_to((x0, y));
    let mut x = x0;
    let mut up = true;
    while x < x1 {
        let next = (x + HALF).min(x1);
        let peak = if up { y - DEPTH } else { y + DEPTH };
        path.quad_to(((x + next) / 2.0, peak), (next, y));
        x = next;
        up = !up;
    }
    path
}

/// The colours of `lines` of `buffer` from its syntax: per line, the spans of its faces.
fn line_colors(
    cx: &LeafContext<'_>,
    syntax: &Syntax,
    buffer: &Buffer,
    lines: std::ops::Range<usize>,
) -> Vec<Vec<ColorSpan>> {
    syntax
        .highlight_lines(buffer.rope(), lines)
        .into_iter()
        .map(|spans| {
            spans
                .into_iter()
                .map(|span| ColorSpan {
                    start: span.start,
                    end: span.end,
                    color: cx.colors.faces.face(span.face),
                    style: cx.colors.faces.style(span.face),
                })
                .collect()
        })
        .collect()
}

/// Draw one line of leaf text in the leaf's colour: the cached fragment when the colour is
/// the one fragments are encoded in, the glyphs again otherwise.
fn draw_text(cx: &mut LeafContext<'_>, scene: &mut Scene, line: &str, at: Affine) {
    let color = cx.colors.text;
    if color == cx.text.foreground() {
        crate::text::append(scene, cx.text.line(line).fragment(), at);
    } else {
        cx.text.line(line).draw(scene, at, color);
    }
}

/// The faces over `line`, the line of `buffer` that starts at character `start`, as runs in
/// bytes of the line: the spans of the `face` property whose value is a face that changes
/// the text's colour, italic or bold. Empty when there is none, which is every line of most
/// buffers.
fn face_spans(cx: &LeafContext<'_>, buffer: &Buffer, line: &str, start: usize) -> Vec<FaceRun> {
    let spans = buffer.prop_spans(FACE_PROPERTY);
    if spans.is_empty() {
        return Vec::new();
    }
    let end = start + line.chars().count();
    let first = spans.partition_point(|span| span.end <= start);
    spans[first..]
        .iter()
        .take_while(|span| span.start < end)
        .filter_map(|span| {
            let Value::Str(name) = &span.value else {
                return None;
            };
            cx.colors.faces.run(
                name,
                byte_of(line, span.start.max(start) - start),
                byte_of(line, span.end.min(end) - start),
            )
        })
        .collect()
}

/// A face drawn over text, in bytes of a line: its foreground, if it has one, replaces the
/// colour under it (else the text keeps that colour), and its italic and bold are added to
/// those under it. A face's background is filled behind the text ([`fill_backgrounds`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct FaceRun {
    pub start: usize,
    pub end: usize,
    pub color: Option<Color>,
    pub style: u8,
}

/// `runs` laid over `base` in order: `base` spans in bytes of `line` (in any order,
/// overlapping, later over earlier), text outside them in `default`; the result sorted,
/// disjoint spans. The `face` property is laid over the ranges, and they over the syntax's
/// colours, so a face a command writes shows over both.
fn paint(line: &str, base: &[ColorSpan], runs: &[FaceRun], default: Color) -> Vec<ColorSpan> {
    if runs.is_empty() {
        return base.to_vec();
    }
    let mut colors: Vec<Option<(Color, u8)>> = vec![None; line.len()];
    for span in base {
        let end = span.end.min(line.len());
        if span.start < end {
            colors[span.start..end].fill(Some((span.color, span.style)));
        }
    }
    for run in runs {
        let end = run.end.min(line.len());
        for cell in colors[run.start.min(end)..end].iter_mut() {
            let (color, style) = cell.unwrap_or((default, 0));
            *cell = Some((run.color.unwrap_or(color), style | run.style));
        }
    }
    let mut out: Vec<ColorSpan> = Vec::new();
    for (byte, painted) in colors.into_iter().enumerate() {
        let Some((color, style)) = painted else {
            continue;
        };
        match out.last_mut() {
            Some(last) if last.end == byte && last.color == color && last.style == style => {
                last.end += 1;
            }
            _ => out.push(ColorSpan {
                start: byte,
                end: byte + 1,
                color,
                style,
            }),
        }
    }
    out
}

/// Where the part of `len` characters a one-line view shows starts, around `point`: all
/// of it when it is at most [`LONG_LINE`], else [`LONG_LINE`] characters with point in
/// them (R76).
pub(crate) fn one_line_start(len: usize, point: usize) -> usize {
    if len <= LONG_LINE {
        return 0;
    }
    point
        .min(len)
        .saturating_sub(LONG_LINE / 2)
        .min(len - LONG_LINE)
}

/// The text a one-line view shows: the buffer with line breaks made visible, at most
/// [`LONG_LINE`] characters of it around point (R76), and the character it starts at.
fn one_line_text(buffer: &Buffer) -> (String, usize) {
    let len = buffer.len_chars();
    let start = one_line_start(len, buffer.point());
    let end = len.min(start + LONG_LINE);
    // A secret being typed is drawn a bullet a character (SEC-0078).
    if buffer.is_concealed() {
        return ("\u{2022}".repeat(end - start), start);
    }
    let text = if start == 0 && end == len {
        buffer.text()
    } else {
        buffer.substring(start, end).unwrap_or_default()
    };
    let shown = match one_line(&text) {
        Cow::Borrowed(_) => text,
        Cow::Owned(shown) => shown,
    };
    (shown, start)
}

/// How far right of the start of a one-line view of `buffer` character `offset` is.
pub(crate) fn one_line_x(text: &mut Text, buffer: &Buffer, offset: usize) -> f32 {
    let (shown, start) = one_line_text(buffer);
    if shown.is_empty() {
        return 0.0;
    }
    text.line(&shown)
        .caret(byte_of(&shown, offset.saturating_sub(start)))
        .0
}

/// The width a one-line view of `buffer` wants: its text and room for the cursor after it.
pub(crate) fn one_line_width(text: &mut Text, buffer: &Buffer) -> f32 {
    let cell = text.metrics().cell_w;
    let (shown, _) = one_line_text(buffer);
    if shown.is_empty() {
        return cell.ceil();
    }
    (text.line(&shown).caret(shown.len()).0 + cell).ceil()
}

/// Draw the whole of `buffer` as one line in the box `area` with the cursor in it, shifted
/// so that the cursor is in view when the text is wider than the box. Returns the cursor.
pub(crate) fn paint_one_line(
    cx: &mut LeafContext<'_>,
    buffer: &Buffer,
    shape: CursorShape,
    area: KurboRect,
    scene: &mut Scene,
) -> Option<Rect> {
    let m = cx.text.metrics();
    let (left, top, width) = (area.x0 as f32, area.y0 as f32, area.width() as f32);
    let (shown, start) = one_line_text(buffer);
    let cursor_byte = byte_of(&shown, buffer.point().saturating_sub(start));
    let (cursor_x, advance, text_width) = if shown.is_empty() {
        (0.0, None, 0.0)
    } else {
        let line = cx.text.line(&shown);
        let (x, advance) = line.caret(cursor_byte);
        (x, advance, line.caret(shown.len()).0)
    };
    let overflow = cursor_x + advance.unwrap_or(m.cell_w) - width;
    let shift = overflow.max(0.0).ceil();
    let at = Affine::translate((f64::from(left - shift), f64::from(top + m.baseline)));
    // Text that does not fit is cut at the box, so it cannot run under what is next to it.
    let clip = shift > 0.0 || text_width > width;
    if clip {
        scene.push_clip_layer(Fill::NonZero, Affine::IDENTITY, &area);
    }
    if !shown.is_empty() {
        draw_text(cx, scene, &shown, at);
    }
    let x = left + cursor_x - shift;
    let cursor = draw_cursor(cx, scene, shape, &shown, at, x, top, advance);
    if clip {
        scene.pop_layer();
    }
    cursor
}

/// Draw a cursor whose left edge is at `x` on the row at `top`. `line` is the text of the
/// row and `at` where its baseline starts; a block cursor redraws the character under it.
/// `advance` is the width of that character, if there is one.
#[allow(clippy::too_many_arguments)]
fn draw_cursor(
    cx: &mut LeafContext<'_>,
    scene: &mut Scene,
    shape: CursorShape,
    line: &str,
    at: Affine,
    x: f32,
    top: f32,
    advance: Option<f32>,
) -> Option<Rect> {
    let m = cx.text.metrics();
    // Snap to whole pixels so the edges are crisp.
    let x = x.round();
    let width = match shape {
        CursorShape::Bar => (2.0 * cx.scale).round().max(1.0),
        CursorShape::Block | CursorShape::Hollow => advance.unwrap_or(m.cell_w).round().max(1.0),
    };
    let block = kurbo(x, top, x + width, top + m.line_h);
    let cursor = cx.colors.cursor;
    if !cx.cursor_lit && shape != CursorShape::Hollow {
        // A dark spell: nothing is drawn, and the cursor is where it was for input
        // methods and accessibility.
        return pixel_rect(cx.frame, x, top, width, m.line_h);
    }
    match shape {
        CursorShape::Bar => fill_over_text(cx, scene, &block, cursor),
        CursorShape::Block => {
            if cx.colors.faces.glow {
                // A soft glow round the block (decision 0033): one blurred rectangle, which
                // vello draws as a single analytic shape.
                let glow = cursor.with_alpha(0.45);
                let spread = f64::from(3.0 * cx.scale);
                let radius = f64::from(2.0 * cx.scale);
                clipped(cx, scene, |scene| {
                    scene.draw_blurred_rounded_rect(Affine::IDENTITY, block, glow, radius, spread);
                });
            }
            fill_over_text(cx, scene, &block, cursor);
            if advance.is_some() && !line.is_empty() {
                // Redraw the line in the cursor's text colour, clipped to the block.
                let cursor_text = cx.colors.cursor_text;
                if let Some(batch) = cx.glyphs.as_deref_mut() {
                    batch.push_clip(block);
                    batch.line(&cx.text.line_glyphs(line), origin(at), cursor_text);
                    batch.pop_clip();
                } else {
                    scene.push_clip_layer(Fill::NonZero, Affine::IDENTITY, &block);
                    cx.text.line(line).draw(scene, at, cursor_text);
                    scene.pop_layer();
                }
            }
        }
        CursorShape::Hollow => {
            let t = cx.scale.round().max(1.0).min(width / 2.0);
            let (right, bottom) = (x + width, top + m.line_h);
            for edge in [
                kurbo(x, top, right, top + t),
                kurbo(x, bottom - t, right, bottom),
                kurbo(x, top, x + t, bottom),
                kurbo(right - t, top, right, bottom),
            ] {
                fill_over_text(cx, scene, &edge, cursor);
            }
        }
    }
    pixel_rect(cx.frame, x, top, width, m.line_h)
}

/// The horizontal extent, from the left of the row, of the selected part of row `seg` of a
/// line that starts at character `line_start` of the buffer and is `chars` characters
/// long. A block has the same columns of the buffer's lines on every line it covers, so in
/// `visual-line-mode` it is drawn wherever those columns are shown, as Emacs's rectangles
/// are.
#[allow(clippy::too_many_arguments)]
fn selected_span(
    text: &mut Text,
    shown: &DisplayLine<'_>,
    number: usize,
    line_start: usize,
    chars: usize,
    selection: &Selection,
    seg: Segment,
) -> Option<(f32, f32)> {
    let cell_w = text.metrics().cell_w;
    let (from, to, newline) = selection.on_line(number, line_start, chars)?;
    let (from, to) = (from - line_start, to - line_start);
    if selection.block.is_some() && from == to {
        return None;
    }
    let (a, b) = (from.max(seg.from), to.min(seg.to));
    // A selection that runs past the end of the line also covers its line break, which is
    // on the line's last row.
    let breaks = newline && seg.last;
    if a > b || (a == b && !breaks) {
        return None;
    }
    let left = seg.x(text, shown, a);
    let right = seg.x(text, shown, b) + if breaks { cell_w } else { 0.0 };
    Some((left, right))
}

/// Adjust the scroll offsets so the cursor block is inside a box `rows` lines high and
/// `width` wide.
fn scroll_to(scroll: &mut LeafScroll, rows: usize, width: f32, line: usize, x: f32, cursor_w: f32) {
    let target = scroll.top_line;
    if line < scroll.top_line || rows == 0 {
        scroll.top_line = line;
    } else if line >= scroll.top_line + rows {
        scroll.top_line = line + 1 - rows;
    }
    if scroll.top_line != target {
        // The cursor is not where the core kept it: show the lines it is in now.
        (scroll.first, scroll.offset) = (scroll.top_line, 0.0);
    }
    if x < scroll.scroll_x {
        scroll.scroll_x = x.floor();
    } else if x + cursor_w > scroll.scroll_x + width {
        scroll.scroll_x = (x + cursor_w - width).ceil().min(x.floor());
    }
    scroll.scroll_x = scroll.scroll_x.max(0.0);
}

/// Point to offset: the character of `buffer` under the point (`x`, `y`), given relative to
/// the corner of the box a [`paint_lines`] view with scroll position `scroll` was drawn in.
/// A point past the end of a line gives the end of that line; one below the last line gives
/// the end of the buffer.
pub(crate) fn offset_at(
    text: &mut Text,
    scroll: &LeafScroll,
    buffer: &Buffer,
    x: f32,
    y: f32,
) -> usize {
    let m = text.metrics();
    let row = ((y.max(0.0) + scroll.offset) / m.line_h).floor() as usize;
    if let Some(width) = scroll.wrap {
        return offset_at_wrapped(text, scroll, buffer, width, x, row);
    }
    let number = scroll.first + row;
    if number >= buffer.len_lines() {
        return buffer.len_chars();
    }
    if is_long(buffer, number) {
        let (start, end) = (buffer.line_start(number), buffer.line_end(number));
        let column = ((x + scroll.scroll_x).max(0.0) / m.cell_w).floor() as usize;
        return (start + column).min(end);
    }
    let shown = DisplayLine::new(buffer, number, buffer.ranges());
    if shown.text().is_empty() {
        return buffer.line_start(number);
    }
    let byte = text.line(shown.text()).byte_at(x + scroll.scroll_x);
    let raw = shown.raw();
    let byte = shown.raw_byte(byte).min(raw.len());
    buffer.line_start(number) + raw[..byte].chars().count()
}

/// [`offset_at`] in a wrapped view: the character under `x` on row `row` of the box. Past
/// the end of a row that is not its line's last, the row's last character.
fn offset_at_wrapped(
    text: &mut Text,
    scroll: &LeafScroll,
    buffer: &Buffer,
    width: usize,
    x: f32,
    row: usize,
) -> usize {
    let (mut number, mut r, mut left) = (scroll.first, scroll.first_row, row);
    loop {
        if number >= buffer.len_lines() {
            return buffer.len_chars();
        }
        let count = buffer.line_rows_shared(number, width).count();
        if r + left < count {
            r += left;
            break;
        }
        left -= count - r;
        number += 1;
        r = 0;
    }
    let shown = DisplayLine::new(buffer, number, buffer.ranges());
    let start = buffer.line_start(number);
    let rows = rows_of(&shown, buffer.line_end(number) - start, Some(width));
    let seg = Segment::of(&shown, &rows, r);
    let row_text = seg.text(&shown);
    if row_text.is_empty() {
        return start + seg.from;
    }
    let byte = seg.start + text.line(row_text).byte_at(x);
    let raw = shown.raw();
    let byte = shown.raw_byte(byte).min(raw.len());
    let n = raw[..byte].chars().count();
    let n = match seg.last {
        true => n,
        false => n.min(seg.to.saturating_sub(1)),
    };
    start + n.max(seg.from)
}

/// Offset to rectangle: where character `offset` of `buffer` is in a [`paint_lines`] view
/// with scroll position `scroll`, relative to the corner of its box: (x, y, width, height).
/// `None` if its line is scrolled out of a box `rows` lines high.
pub(crate) fn rect_at(
    text: &mut Text,
    scroll: &LeafScroll,
    buffer: &Buffer,
    rows: usize,
    offset: usize,
) -> Option<(f32, f32, f32, f32)> {
    let m = text.metrics();
    let offset = offset.min(buffer.len_chars());
    let number = buffer.line_of(offset);
    let drawn = rows + usize::from(scroll.offset > 0.0);
    if let Some(width) = scroll.wrap {
        let (line, row) = edom_core::wrap::row_of_pos(buffer, width, offset);
        // Rows counted from the first one drawn, not the estimates of rows elsewhere.
        let top = (scroll.first, scroll.first_row);
        let down = edom_core::wrap::rows_between(buffer, width, top, (line, row), drawn)?;
        let shown = DisplayLine::new(buffer, line, buffer.ranges());
        let start = buffer.line_start(line);
        let rows_of_line = rows_of(&shown, buffer.line_end(line) - start, Some(width));
        let seg = Segment::of(&shown, &rows_of_line, row);
        let (x, advance) = seg.caret(text, &shown, shown.char_byte(offset - start));
        return Some((
            x,
            down as f32 * m.line_h - scroll.offset,
            advance.unwrap_or(m.cell_w),
            m.line_h,
        ));
    }
    if number < scroll.first || number >= scroll.first + drawn {
        return None;
    }
    if is_long(buffer, number) {
        let column = offset - buffer.line_start(number);
        return Some((
            column as f32 * m.cell_w - scroll.scroll_x,
            (number - scroll.first) as f32 * m.line_h - scroll.offset,
            m.cell_w,
            m.line_h,
        ));
    }
    let shown = DisplayLine::new(buffer, number, buffer.ranges());
    let (x, advance) = if shown.text().is_empty() {
        (0.0, None)
    } else {
        let byte = shown.char_byte(offset - buffer.line_start(number));
        text.line(shown.text()).caret(byte)
    };
    Some((
        x - scroll.scroll_x,
        (number - scroll.first) as f32 * m.line_h - scroll.offset,
        advance.unwrap_or(m.cell_w),
        m.line_h,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: engine/rendering#R76
    #[test]
    fn a_long_prompt_input_shows_at_most_long_line_characters_around_point() {
        assert_eq!(one_line_start(10, 5), 0);
        assert_eq!(one_line_start(LONG_LINE, LONG_LINE), 0);
        let len = LONG_LINE * 100;
        assert_eq!(one_line_start(len, 0), 0);
        let start = one_line_start(len, len / 2);
        assert!(start <= len / 2 && len / 2 < start + LONG_LINE);
        assert_eq!(one_line_start(len, len), len - LONG_LINE);
        assert_eq!(one_line_start(len, len + 7), len - LONG_LINE);
        let mut buffer = Buffer::parsed(&"x".repeat(len), None);
        buffer.set_point(len);
        let (shown, start) = one_line_text(&buffer);
        assert_eq!(shown.chars().count(), LONG_LINE);
        assert_eq!(start, len - LONG_LINE);
    }

    // spec: engine/rendering#R19
    #[test]
    fn a_face_with_a_wavy_underline_gets_a_wave_in_its_colour() {
        let theme = Theme::default();
        let mut specs = edom_core::core_faces();
        specs.push(
            edom_core::FaceSpec::new("misspelled", "a package's")
                .underline(Underline::Wave, edom_core::FaceColor::theme("spell")),
        );
        let table = Arc::new(FaceTable::resolve(&specs, &theme.spec, true));
        let faces = FaceColors::with(&theme, true, table);
        assert_eq!(
            face_underline(&faces, "misspelled"),
            Some((Underline::Wave, rgb(theme.palette().spell)))
        );
        assert_eq!(face_underline(&faces, "warning"), None);
        let path = wave(10.0, 20.0, 5.0);
        let bounds = vello::kurbo::Shape::bounding_box(&path);
        assert_eq!((bounds.x0, bounds.x1), (10.0, 20.0));
        assert!(bounds.y0 < 5.0 && bounds.y1 > 5.0, "{bounds:?}");
    }

    // spec: engine/faces-themes#R49
    // spec: core/text#R34, engine/rendering#R18, engine/syntax#R29
    #[test]
    fn the_face_property_shows_over_the_syntax_colours() {
        let (red, blue) = (Color::from_rgb8(255, 0, 0), Color::from_rgb8(0, 0, 255));
        let black = Color::from_rgb8(0, 0, 0);
        let span = |start, end, color| ColorSpan {
            start,
            end,
            color,
            style: 0,
        };
        let run = |start, end, color| FaceRun {
            start,
            end,
            color: Some(color),
            style: 0,
        };
        let base = [span(0, 2, red), span(3, 7, red)];
        assert_eq!(paint("fn main", &base, &[], black), base);
        assert_eq!(
            paint("fn main", &[], &[run(0, 2, red), run(3, 7, red)], black),
            base
        );
        assert_eq!(
            paint("fn main", &base, &[run(1, 5, blue)], black),
            [span(0, 1, red), span(1, 5, blue), span(5, 7, red)]
        );
    }

    // spec: engine/faces-themes#R49, engine/faces-themes#R62
    #[test]
    fn a_face_without_a_foreground_keeps_the_colour_under_it() {
        let (red, black) = (Color::from_rgb8(255, 0, 0), Color::from_rgb8(0, 0, 0));
        let span = |start, end, color, style| ColorSpan {
            start,
            end,
            color,
            style,
        };
        let bold = FaceRun {
            start: 1,
            end: 5,
            color: None,
            style: BOLD,
        };
        // Over the syntax's red, and past it over text in the leaf's colour.
        assert_eq!(
            paint("fn main", &[span(0, 3, red, ITALIC)], &[bold], black),
            [
                span(0, 1, red, ITALIC),
                span(1, 3, red, ITALIC | BOLD),
                span(3, 5, black, BOLD)
            ]
        );
    }

    // spec: engine/faces-themes#R49, engine/faces-themes#R50, engine/faces-themes#R62
    #[test]
    fn every_attribute_of_a_face_is_drawn() {
        use edom_core::{FaceColor, FaceSpec};
        let theme = Theme::default();
        let specs = [
            FaceSpec::new("only-bold", "").bold(true),
            FaceSpec::new("only-back", "").background(FaceColor::Theme("match".into())),
            FaceSpec::new("red-italic", "")
                .foreground(FaceColor::Fixed {
                    light: 0xff0000,
                    dark: 0xff0000,
                })
                .italic(true),
        ];
        let table = Arc::new(FaceTable::resolve(&specs, &theme.spec, true));
        let faces = FaceColors::with(&theme, true, table);
        let bold = faces
            .run("only-bold", 0, 3)
            .expect("a bold face changes the text");
        assert_eq!((bold.color, bold.style), (None, BOLD));
        // A face with only a background leaves the text as it is; its background is filled.
        assert_eq!(faces.run("only-back", 0, 3), None);
        assert!(faces.background("only-back").is_some());
        let red = faces.run("red-italic", 0, 3).unwrap();
        assert_eq!(red.color, Some(Color::from_rgba8(0xff, 0, 0, 0xff)));
        assert_eq!(red.style, ITALIC);
        assert_eq!(faces.run("no-such-face", 0, 3), None);
    }

    // spec: engine/faces-themes#R2, engine/faces-themes#R49
    #[test]
    fn faces_take_their_shades_from_the_theme() {
        let light = FaceColors::from_theme(&Theme::default());
        let dark = FaceColors::from_theme(&Theme::dark());
        let rgb = |r, g, b| Some(Color::from_rgba8(r, g, b, 0xFF));
        assert_eq!(light.get("diff-added"), rgb(0x22, 0x86, 0x3A));
        assert_eq!(dark.get("diff-added"), rgb(0x9D, 0xD6, 0x9A));
        assert_eq!(light.get("transient-key"), rgb(0x2F, 0x6F, 0xDE));
        assert_eq!(light.get("shadow"), rgb(0x5C, 0x5C, 0x5C));
        assert_eq!(light.get("font-lock-keyword-face"), None);
        // The syntax faces are faces of the property too.
        let keyword = Theme::default().face(Face::Keyword);
        assert_eq!(light.get("keyword"), Some(crate::view::color(keyword)));
        assert_eq!(light.face(Face::Keyword), crate::view::color(keyword));
    }

    // spec: engine/faces-themes#R8
    #[test]
    fn comments_and_keywords_are_italic_with_italic_constructs() {
        let paper = Theme::named("paper").unwrap();
        let core = |on| Arc::new(edom_core::FaceTable::core(&paper.spec, on));
        let on = FaceColors::with(&paper, true, core(true));
        let off = FaceColors::with(&paper, false, core(false));
        for face in [Face::Comment, Face::Keyword, Face::Docstring] {
            assert_eq!(on.style(face) & ITALIC, ITALIC, "{face:?}");
            assert_eq!(off.style(face) & ITALIC, 0, "{face:?}");
        }
        assert_eq!(on.style(Face::String), 0);
        // The theme's own: paper's headings are bold, its emphasis italic either way.
        assert_eq!(off.style(Face::Heading), BOLD);
        assert_eq!(off.style(Face::Emphasis), ITALIC);
        assert_eq!(on.style_of("heading"), BOLD);
        assert_eq!(on.style_of("diff-added"), 0);
    }

    // spec: engine/rendering#R18
    #[test]
    fn after_texts_are_shown_after_their_ranges_and_map_back() {
        let mut ed = edom_core::Editor::new();
        let buffer = ed.current_buffer();
        ed.apply_ops(
            buffer,
            &[edom_protocol::Op::Insert {
                pos: 0,
                text: "f = {!!} x\nn".to_owned(),
            }],
            edom_protocol::TxnSource::User,
            None,
        )
        .unwrap();
        let range = ed
            .add_range(buffer, 4, 8, "agda-goal", Some("agda-goal"), Value::Int(12))
            .unwrap();
        ed.set_range_after(buffer, range, Some("12"));
        let leaf = ed.buffer(buffer).unwrap();
        let shown = DisplayLine::new(leaf, 0, leaf.ranges());
        assert_eq!(shown.text(), "f = {!!}12 x");
        assert_eq!(shown.raw(), "f = {!!} x");
        assert_eq!(shown.char_byte(7), 7);
        // At the end of the range, after the number.
        assert_eq!(shown.char_byte(8), 10);
        assert_eq!(shown.char_byte(9), 11);
        assert_eq!(shown.raw_byte(8), 8);
        assert_eq!(shown.raw_byte(9), 8);
        assert_eq!(shown.raw_byte(10), 8);
        assert_eq!(shown.raw_byte(11), 9);
        let other = DisplayLine::new(leaf, 1, leaf.ranges());
        assert_eq!(other.text(), "n");
    }
}
