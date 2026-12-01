//! The virtualised text leaf: a rope with style spans that lays out and draws only the lines in
//! view, with its own parley layouts.
//!
//! This is the design the spike tests for "a buffer is one document element with one rope leaf".
//! The style and layout engine (Blitz, raw Stylo + Taffy, or plain Taffy) sees the leaf as one
//! box. Everything inside the box is done here: line layout, drawing, point to offset, offset to
//! rectangle. The code is the same under all three options, which is the point.
//!
//! It mirrors what `shell/src/text.rs` does today (one parley layout per line, cached by
//! content), with two additions: spans of inline style (colour, weight) that become parley style
//! ranges, and drawing through `anyrender::PaintScene` so the same code can paint into a Blitz
//! custom widget or straight into a `vello::Scene`.

use std::borrow::Cow;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use anyrender::PaintScene;
use parley::{
    Affinity, Cursor, FontContext, FontFamily, FontWeight, Layout, LayoutContext,
    PositionedLayoutItem, StyleProperty,
};
use ropey::Rope;
use vello::kurbo::{Affine, Rect};
use vello::peniko::{Color, Fill};

const FONT_STACK: &str = "Menlo, 'SF Mono', Monaco, 'DejaVu Sans Mono', monospace";
const MAX_CACHED_LINES: usize = 4096;

/// Inline style carried by a range of the rope. In edom this is what text properties such as
/// `face` resolve to; it is a small CSS subset (`color`, `font-weight`, `background-color`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct InlineStyle {
    pub color: Option<[u8; 4]>,
    pub background: Option<[u8; 4]>,
    pub bold: bool,
}

/// `[start, end)` in characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub style: InlineStyle,
}

/// The content of a text leaf: what `core::Buffer` holds today (rope + property spans).
pub struct TextLeaf {
    pub rope: Rope,
    /// Sorted by start, disjoint.
    pub spans: Vec<Span>,
    /// Bumped on every edit.
    pub rev: u64,
}

impl TextLeaf {
    pub fn new(text: &str) -> TextLeaf {
        TextLeaf {
            rope: Rope::from_str(text),
            spans: Vec::new(),
            rev: 0,
        }
    }

    pub fn add_span(&mut self, start: usize, end: usize, style: InlineStyle) {
        let at = self.spans.partition_point(|s| s.start < start);
        self.spans.insert(at, Span { start, end, style });
    }

    /// Insert `text` at character `pos`. A span strictly containing `pos` grows; spans to the
    /// right shift (the rule in `core/src/props.rs`).
    pub fn insert(&mut self, pos: usize, text: &str) {
        let n = text.chars().count();
        self.rope.insert(pos, text);
        let first = self.spans.partition_point(|s| s.end <= pos);
        for span in &mut self.spans[first..] {
            if span.start >= pos {
                span.start += n;
            }
            span.end += n;
        }
        self.rev += 1;
    }

    pub fn len_lines(&self) -> usize {
        self.rope.len_lines()
    }
}

/// Pixel geometry of the leaf's text grid.
#[derive(Debug, Clone, Copy)]
pub struct Metrics {
    pub line_h: f32,
    pub baseline: f32,
    pub cell_w: f32,
}

struct CachedLine {
    layout: Layout<[u8; 4]>,
    /// Background rectangles as (x0, x1, colour), from spans with a background.
    backgrounds: Vec<(f32, f32, [u8; 4])>,
    /// The line encoded as a vello scene fragment, built on first use by `paint_vello`.
    fragment: Option<vello::Scene>,
    used: u64,
}

/// Which lines of the leaf are in view.
#[derive(Debug, Clone, Copy)]
pub struct View {
    pub first_line: usize,
    pub lines: usize,
}

/// Lays out and draws leaves. One per renderer; shared by every leaf of the same font size.
pub struct LeafPainter {
    fonts: FontContext,
    layouts: LayoutContext<[u8; 4]>,
    font_size: f32,
    foreground: [u8; 4],
    metrics: Metrics,
    cache: HashMap<u64, CachedLine>,
    frame: u64,
    /// Lines shaped since the counter was last taken.
    pub shaped: u64,
    scratch: Vec<(usize, usize, InlineStyle)>,
}

impl LeafPainter {
    pub fn new(font_size: f32, foreground: [u8; 4]) -> LeafPainter {
        let mut painter = LeafPainter {
            fonts: FontContext::new(),
            layouts: LayoutContext::new(),
            font_size,
            foreground,
            metrics: Metrics {
                line_h: 1.0,
                baseline: 1.0,
                cell_w: 1.0,
            },
            cache: HashMap::new(),
            frame: 0,
            shaped: 0,
            scratch: Vec::new(),
        };
        let reference = painter.shape("M", &[]);
        if let Some(line) = reference.lines().next() {
            let m = line.metrics();
            painter.metrics = Metrics {
                line_h: m.line_height.ceil().max(1.0),
                baseline: m.baseline.round(),
                cell_w: m.advance.max(1.0),
            };
        }
        painter.shaped = 0;
        painter
    }

    pub fn metrics(&self) -> Metrics {
        self.metrics
    }

    fn shape(&mut self, text: &str, spans: &[(usize, usize, InlineStyle)]) -> Layout<[u8; 4]> {
        self.shaped += 1;
        let mut builder = self
            .layouts
            .ranged_builder(&mut self.fonts, text, 1.0, true);
        builder.push_default(StyleProperty::FontFamily(FontFamily::Source(Cow::Borrowed(
            FONT_STACK,
        ))));
        builder.push_default(StyleProperty::FontSize(self.font_size));
        builder.push_default(StyleProperty::Brush(self.foreground));
        for &(start, end, style) in spans {
            if let Some(color) = style.color {
                builder.push(StyleProperty::Brush(color), start..end);
            }
            if style.bold {
                builder.push(StyleProperty::FontWeight(FontWeight::BOLD), start..end);
            }
        }
        let mut layout: Layout<[u8; 4]> = builder.build(text);
        layout.break_all_lines(None);
        layout
    }

    /// The text of `line` without its newline, and its first character's position.
    fn line_text(leaf: &TextLeaf, line: usize) -> (Cow<'_, str>, usize) {
        let start = leaf.rope.line_to_char(line);
        let slice = leaf.rope.line(line);
        let mut len = slice.len_chars();
        if len > 0 && slice.char(len - 1) == '\n' {
            len -= 1;
        }
        (Cow::from(slice.slice(..len)), start)
    }

    /// Layout of one line, shaped if it is not cached. The key is a hash of the line's text and
    /// of the style spans on it (relative to the line), so an edit reshapes one line and a
    /// scroll reshapes none that were seen before. A spike shortcut: the key is the 64-bit hash
    /// alone, with no collision check.
    fn line(&mut self, leaf: &TextLeaf, line: usize) -> (u64, usize) {
        let (text, start) = LeafPainter::line_text(leaf, line);
        let end = start + text.chars().count();
        self.scratch.clear();
        let first = leaf.spans.partition_point(|s| s.end <= start);
        let ascii = text.is_ascii();
        for span in leaf.spans[first..].iter().take_while(|s| s.start < end) {
            let (a, b) = (span.start.max(start) - start, span.end.min(end) - start);
            if a >= b {
                continue;
            }
            let to_byte = |c: usize| {
                if ascii {
                    c
                } else {
                    text.char_indices().nth(c).map_or(text.len(), |(i, _)| i)
                }
            };
            self.scratch.push((to_byte(a), to_byte(b), span.style));
        }
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        text.hash(&mut hasher);
        self.scratch.hash(&mut hasher);
        let key = hasher.finish();
        if !self.cache.contains_key(&key) {
            let spans = std::mem::take(&mut self.scratch);
            let layout = self.shape(&text, &spans);
            let mut backgrounds = Vec::new();
            for &(a, b, style) in &spans {
                if let Some(color) = style.background {
                    let x0 = Cursor::from_byte_index(&layout, a, Affinity::Downstream)
                        .geometry(&layout, 0.0)
                        .x0 as f32;
                    let x1 = Cursor::from_byte_index(&layout, b, Affinity::Upstream)
                        .geometry(&layout, 0.0)
                        .x0 as f32;
                    backgrounds.push((x0, x1, color));
                }
            }
            self.scratch = spans;
            self.cache.insert(
                key,
                CachedLine {
                    layout,
                    backgrounds,
                    fragment: None,
                    used: self.frame,
                },
            );
        }
        self.cache.get_mut(&key).expect("inserted above").used = self.frame;
        (key, start)
    }

    /// Draw the lines in `view` with the leaf's top-left corner at `transform`'s origin.
    /// `cursor` is a character position to draw a caret at, if it is in view.
    pub fn paint(
        &mut self,
        leaf: &TextLeaf,
        scene: &mut impl PaintScene,
        transform: Affine,
        view: View,
        cursor: Option<usize>,
    ) {
        self.frame += 1;
        if self.cache.len() > MAX_CACHED_LINES {
            let frame = self.frame;
            self.cache.retain(|_, line| line.used + 1 >= frame);
        }
        let metrics = self.metrics;
        let last = (view.first_line + view.lines).min(leaf.len_lines());
        for line in view.first_line..last {
            let (key, _) = self.line(leaf, line);
            let cached = &self.cache[&key];
            let top = f64::from((line - view.first_line) as f32 * metrics.line_h);
            draw_line(
                cached,
                scene,
                transform.pre_translate((0.0, top).into()),
                metrics.line_h,
            );
        }
        if let Some(rect) = cursor.and_then(|pos| self.caret_rect(leaf, view, pos)) {
            scene.fill(Fill::NonZero, transform, rgba(CARET), None, &rect);
        }
    }

    /// The same picture as [`LeafPainter::paint`], straight into a `vello::Scene`, reusing an
    /// encoded scene fragment per line. This is what `shell/src/text.rs` does today: a
    /// keystroke encodes one line, and every other line in view is an append of bytes that are
    /// already encoded. It needs the concrete vello scene, so it cannot go through
    /// `anyrender::PaintScene` (and so not through a Blitz custom widget).
    pub fn paint_vello(
        &mut self,
        leaf: &TextLeaf,
        scene: &mut vello::Scene,
        transform: Affine,
        view: View,
        cursor: Option<usize>,
    ) {
        self.frame += 1;
        if self.cache.len() > MAX_CACHED_LINES {
            let frame = self.frame;
            self.cache.retain(|_, line| line.used + 1 >= frame);
        }
        let metrics = self.metrics;
        let last = (view.first_line + view.lines).min(leaf.len_lines());
        for line in view.first_line..last {
            let (key, _) = self.line(leaf, line);
            let cached = self.cache.get_mut(&key).expect("just laid out");
            if cached.fragment.is_none() {
                let mut fragment = vello::Scene::new();
                draw_line(
                    cached,
                    &mut anyrender_vello::VelloScenePainter::new(&mut fragment),
                    Affine::IDENTITY,
                    metrics.line_h,
                );
                cached.fragment = Some(fragment);
            }
            let top = f64::from((line - view.first_line) as f32 * metrics.line_h);
            scene.append(
                cached.fragment.as_ref().expect("just built"),
                Some(transform.pre_translate((0.0, top).into())),
            );
        }
        if let Some(rect) = cursor.and_then(|pos| self.caret_rect(leaf, view, pos)) {
            scene.fill(Fill::NonZero, transform, rgba(CARET), None, &rect);
        }
    }

    /// Offset to rectangle: where the caret for character position `pos` is, in the leaf's
    /// coordinates, or `None` when its line is not in view.
    pub fn caret_rect(&mut self, leaf: &TextLeaf, view: View, pos: usize) -> Option<Rect> {
        let line = leaf.rope.char_to_line(pos.min(leaf.rope.len_chars()));
        if line < view.first_line || line >= view.first_line + view.lines {
            return None;
        }
        let (key, start) = self.line(leaf, line);
        let (text, _) = LeafPainter::line_text(leaf, line);
        let byte = text
            .char_indices()
            .nth(pos - start)
            .map_or(text.len(), |(i, _)| i);
        let layout = &self.cache[&key].layout;
        let x = Cursor::from_byte_index(layout, byte, Affinity::Downstream)
            .geometry(layout, 0.0)
            .x0;
        let top = f64::from((line - view.first_line) as f32 * self.metrics.line_h);
        Some(Rect::new(
            x,
            top,
            x + 2.0,
            top + f64::from(self.metrics.line_h),
        ))
    }

    /// Point to offset: the character position nearest to `(x, y)` in the leaf's coordinates.
    pub fn hit(&mut self, leaf: &TextLeaf, view: View, x: f32, y: f32) -> usize {
        let row = (y / self.metrics.line_h).floor().max(0.0) as usize;
        let line = (view.first_line + row).min(leaf.len_lines() - 1);
        let (key, start) = self.line(leaf, line);
        let layout = &self.cache[&key].layout;
        let byte = Cursor::from_point(layout, x, self.metrics.line_h / 2.0).index();
        let (text, _) = LeafPainter::line_text(leaf, line);
        start + text[..byte.min(text.len())].chars().count()
    }
}

const CARET: [u8; 4] = [0x20, 0x60, 0xd0, 0xff];

fn rgba(c: [u8; 4]) -> Color {
    Color::from_rgba8(c[0], c[1], c[2], c[3])
}

/// Draw one laid-out line with its top-left corner at `transform`'s origin.
fn draw_line(cached: &CachedLine, scene: &mut impl PaintScene, transform: Affine, line_h: f32) {
    for &(x0, x1, color) in &cached.backgrounds {
        let rect = Rect::new(f64::from(x0), 0.0, f64::from(x1), f64::from(line_h));
        scene.fill(Fill::NonZero, transform, rgba(color), None, &rect);
    }
    let mut coords: Vec<i16> = Vec::new();
    for item in cached.layout.lines().flat_map(|l| l.items()) {
        let PositionedLayoutItem::GlyphRun(glyph_run) = item else {
            continue;
        };
        let run = glyph_run.run();
        coords.clear();
        coords.extend(run.normalized_coords().iter().map(|c| c.to_bits()));
        scene.draw_glyphs(
            run.font(),
            run.font_size(),
            true,
            &coords,
            Default::default(),
            Fill::NonZero,
            rgba(glyph_run.style().brush),
            1.0,
            transform,
            None,
            glyph_run.positioned_glyphs().map(|g| anyrender::Glyph {
                id: g.id as _,
                x: g.x,
                y: g.y,
            }),
        );
    }
}

/// Where the `i`-th benchmark keystroke goes: 40 keys on a line, then on to the next of 50
/// lines in view, so no line grows without bound and the line being reshaped stays ordinary.
pub fn key_position(leaf: &TextLeaf, first_line: usize, i: usize) -> usize {
    let line = first_line + 5 + (i / 40) % 50;
    leaf.rope.line_to_char(line) + 20 + i % 40
}

/// A generated buffer: `lines` lines of code-like ASCII text, about 50 bytes each.
pub fn generate_text(lines: usize) -> String {
    let mut text = String::with_capacity(lines * 52);
    for i in 0..lines {
        use std::fmt::Write;
        let _ = writeln!(
            text,
            "    let value_{i:06} = compute(alpha, beta, {i:6}); // {i:06}"
        );
    }
    text
}

/// A few styled spans around the middle of the buffer, as the task describes: colours and bold.
pub fn add_demo_spans(leaf: &mut TextLeaf, around_line: usize) {
    for k in 0..6 {
        let line = around_line + k * 3;
        if line >= leaf.len_lines() {
            break;
        }
        let start = leaf.rope.line_to_char(line);
        // `let` in colour and bold; the call in another colour; the comment on a background.
        leaf.add_span(
            start + 4,
            start + 7,
            InlineStyle {
                color: Some([0xa0, 0x20, 0xa0, 0xff]),
                bold: true,
                background: None,
            },
        );
        leaf.add_span(
            start + 23,
            start + 30,
            InlineStyle {
                color: Some([0x10, 0x60, 0xc0, 0xff]),
                bold: false,
                background: None,
            },
        );
        leaf.add_span(
            start + 53,
            start + 62,
            InlineStyle {
                color: Some([0x40, 0x80, 0x40, 0xff]),
                bold: false,
                background: Some([0xe8, 0xf4, 0xe8, 0xff]),
            },
        );
    }
}
