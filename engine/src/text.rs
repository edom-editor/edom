//! Text layout with parley, cached per line.
//!
//! A buffer line is shaped once and kept, keyed by its content, together with its encoded
//! glyphs as a vello scene fragment. A keystroke therefore shapes one line (the one that
//! changed); every other visible line is a hash lookup and an append of an already encoded
//! fragment.
//!
//! [`Text`] also owns the one font context of the renderer, which the box tree borrows to
//! shape the inline text of boxes ([`Text::inline_contexts`]). System fonts are discovered
//! once, when it is created.

use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::HashMap;
use std::sync::Arc;

use parley::{
    FontContext, FontFamily, FontStyle, FontWeight, Layout, LayoutContext, PositionedLayoutItem,
    StyleProperty,
};
use vello::kurbo::Affine;
use vello::peniko::{Color, Fill};
use vello::{Glyph, Scene};

use crate::boxes::Brush;
use crate::glyphs::{pack, FaceKey, LineGlyph, LineGlyphs, RunFace};

/// Monospace families, first available wins: Menlo, the system's, else SF Mono or Monaco.
/// parley falls back per character for anything they lack (CJK, emoji, the rarer
/// mathematical symbols). Written the way a style engine serialises the built-in sheet's
/// `font-family`, so that the two compare equal.
pub(crate) const FONT_STACK: &str = "Menlo, \"SF Mono\", Monaco, \"DejaVu Sans Mono\", \"STIX Two Math\", \"Apple Symbols\", monospace";

/// The family list after the families the owner chose (`font`, its families separated by
/// commas: `JetBrains Mono, JuliaMono`, each tried for the characters the ones before it
/// lack), then the default stack for what they all lack.
pub(crate) fn family_list(family: Option<&str>) -> String {
    let chosen: Vec<String> = family
        .unwrap_or("")
        .split(',')
        .map(|name| name.replace(['"', '\\'], "").trim().to_owned())
        .filter(|name| !name.is_empty())
        .map(|name| format!("\"{name}\""))
        .collect();
    match chosen.is_empty() {
        true => FONT_STACK.to_owned(),
        false => format!("{}, {FONT_STACK}", chosen.join(", ")),
    }
}

#[cfg(test)]
mod family_list_tests {
    use super::{family_list, FONT_STACK};

    #[test]
    fn several_families_are_tried_in_order_before_the_default_stack() {
        assert_eq!(family_list(None), FONT_STACK);
        assert_eq!(
            family_list(Some("JuliaMono")),
            format!("\"JuliaMono\", {FONT_STACK}")
        );
        assert_eq!(
            family_list(Some("JetBrains Mono, JuliaMono")),
            format!("\"JetBrains Mono\", \"JuliaMono\", {FONT_STACK}")
        );
        assert_eq!(
            family_list(Some(" , \"x\\")),
            format!("\"x\", {FONT_STACK}")
        );
    }
}

/// The monospaced families installed: those whose `i`, `M` and `W` have one advance, so that
/// a family that lacks Latin letters (and so falls back to another) is left out. It reads
/// every family's regular face, some hundred milliseconds: run it off the render thread.
pub fn monospace_families() -> Vec<String> {
    let mut fonts = FontContext::new();
    let mut layouts: LayoutContext<()> = LayoutContext::new();
    let names: Vec<String> = fonts
        .collection
        .family_names()
        .filter(|name| !name.starts_with('.'))
        .map(str::to_owned)
        .collect();
    let mut out = Vec::new();
    for name in names {
        let family = format!("\"{}\"", name.replace(['"', '\\'], ""));
        let mut width = |text: &str| {
            let mut builder = layouts.ranged_builder(&mut fonts, text, 1.0, true);
            builder.push_default(StyleProperty::FontFamily(FontFamily::Source(
                Cow::Borrowed(&family),
            )));
            builder.push_default(StyleProperty::FontSize(20.0));
            let mut layout: Layout<()> = builder.build(text);
            layout.break_all_lines(None);
            layout.width()
        };
        let (i, m, w) = (width("iiii"), width("MMMM"), width("WWWW"));
        if i > 1.0 && (i - m).abs() < 0.05 && (m - w).abs() < 0.05 {
            out.push(name);
        }
    }
    out.sort_by_key(|name| name.to_lowercase());
    out.dedup();
    out
}

/// Line layouts kept beyond the ones used by the current frame.
const MAX_CACHED_LINES: usize = 4096;

/// Pixel geometry of the text grid at one font size and scale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Metrics {
    /// Advance of one character of the primary font.
    pub cell_w: f32,
    /// Distance between baselines; a whole number of pixels.
    pub line_h: f32,
    /// Baseline offset from the top of a line; a whole number of pixels.
    pub baseline: f32,
}

/// One shaped line of text.
pub(crate) struct LineLayout {
    layout: Layout<()>,
    /// The glyphs in the foreground colour, baseline at the origin: encoded when first
    /// drawn by vello, which a line drawn from the glyph atlas never is.
    fragment: OnceCell<Scene>,
    /// The foreground colour when the line was shaped.
    color: Color,
    /// Tabs in the source line as (byte index, spaces it was laid out as). The layout is of
    /// the line with tabs expanded, so byte indices have to be mapped through this.
    tabs: Vec<(usize, usize)>,
    /// Frame counter value when this was last used.
    used: u64,
    /// The glyphs in the colours of the last spans asked for ([`Text::styled_fragment`]),
    /// with a hash of those spans and the default colour. Spans in italic or bold are shaped
    /// again in those faces for it.
    styled: Option<(u64, Scene)>,
    /// The glyphs for the atlas ([`crate::glyphs`]): in the line's colour, and in the
    /// colours of the last spans asked for, with their hash.
    glyphs: Option<Arc<LineGlyphs>>,
    styled_glyphs: Option<(u64, Arc<LineGlyphs>)>,
}

/// A colour on bytes `start..end` of a source line.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ColorSpan {
    pub start: usize,
    pub end: usize,
    pub color: Color,
    /// [`crate::leaf::ITALIC`] and [`crate::leaf::BOLD`]: drawn in the family's italic or
    /// bold, shaped again for it.
    pub style: u8,
}

impl LineLayout {
    /// The fragment drawing this line in the foreground colour, baseline at the origin.
    pub fn fragment(&self) -> &Scene {
        self.fragment.get_or_init(|| {
            let mut fragment = Scene::new();
            draw_layout(&mut fragment, &self.layout, Affine::IDENTITY, self.color);
            fragment
        })
    }

    /// Byte index in the expanded text of byte `index` of the source line.
    fn expanded(&self, index: usize) -> usize {
        let shift: usize = self
            .tabs
            .iter()
            .take_while(|(at, _)| *at < index)
            .map(|(_, spaces)| spaces - 1)
            .sum();
        index + shift
    }

    /// Horizontal extent of the character starting at byte `index`: (left edge, advance).
    /// At the end of the line, or for a character with no advance, the advance is `None`.
    pub fn caret(&self, index: usize) -> (f32, Option<f32>) {
        caret(&self.layout, self.expanded(index))
    }

    /// The byte index in the source line of the character under horizontal position `x`.
    /// Past the end of the line it is the line's length.
    pub fn byte_at(&self, x: f32) -> usize {
        // The character whose cell is under `x`, not the nearest boundary between two: a
        // click on the right half of a character is on that character, as in Emacs.
        let x = x.max(0.0);
        let hit = match parley::Cluster::from_point_exact(&self.layout, x, 0.0) {
            Some((cluster, _)) => cluster.text_range().start,
            None => parley::Cursor::from_point(&self.layout, x, 0.0).index(),
        };
        // Back from the expanded text to the source: each tab stands for several bytes.
        let mut source = hit;
        for (at, spaces) in &self.tabs {
            let start = self.expanded(*at);
            if hit >= start + spaces {
                source -= spaces - 1;
            } else if hit > start {
                source -= hit - start;
            }
        }
        source
    }

    /// Encode the glyphs in another colour.
    pub fn draw(&self, scene: &mut Scene, transform: Affine, color: Color) {
        draw_layout(scene, &self.layout, transform, color);
    }
}

/// A hash of spans and a default colour: what a line's colours are cached by.
fn spans_key(spans: &[ColorSpan], default: Color) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let rgba = |color: Color| color.to_rgba8().to_u32();
    rgba(default).hash(&mut hasher);
    for span in spans {
        (span.start, span.end, rgba(span.color), span.style).hash(&mut hasher);
    }
    hasher.finish()
}

/// Tab stops are every this many characters.
const TAB_WIDTH: usize = 8;

/// Replace each tab with the spaces that reach the next tab stop. Returns the expanded text and
/// each tab's (byte index, space count). Columns are counted in characters, which is exact for
/// text in the monospace font and approximate for wide or combining characters.
fn expand_tabs(text: &str) -> (String, Vec<(usize, usize)>) {
    let mut expanded = String::with_capacity(text.len() + TAB_WIDTH);
    let mut tabs = Vec::new();
    let mut column = 0;
    for (index, c) in text.char_indices() {
        if c == '\t' {
            let spaces = TAB_WIDTH - column % TAB_WIDTH;
            expanded.extend(std::iter::repeat_n(' ', spaces));
            tabs.push((index, spaces));
            column += spaces;
        } else {
            expanded.push(c);
            column += 1;
        }
    }
    (expanded, tabs)
}

fn caret(layout: &Layout<()>, index: usize) -> (f32, Option<f32>) {
    let x = layout.primary_caret(index).map_or(0.0, |(_, x)| x);
    let advance = parley::Cluster::from_byte_index(layout, index)
        .map(|cluster| cluster.advance())
        .filter(|advance| *advance > 0.5);
    (x, advance)
}

/// Encode a single-line layout's glyphs into `scene`, baseline at the origin, each in the
/// colour of the span its character is in and the others in `default`. `spans` are sorted,
/// disjoint and in bytes of the laid-out (tab-expanded) text.
fn draw_layout_spans(scene: &mut Scene, layout: &Layout<()>, spans: &[ColorSpan], default: Color) {
    let color_at = |index: usize| {
        let i = spans.partition_point(|span| span.end <= index);
        spans
            .get(i)
            .filter(|span| span.start <= index)
            .map_or(default, |span| span.color)
    };
    let mut coords: Vec<vello::NormalizedCoord> = Vec::new();
    // Runs of glyphs of one colour, drawn one call each.
    let mut batch: Vec<Glyph> = Vec::new();
    for line in layout.lines() {
        for item in line.items() {
            let PositionedLayoutItem::GlyphRun(glyph_run) = item else {
                continue;
            };
            let run = glyph_run.run();
            coords.clear();
            coords.extend(run.normalized_coords().iter().map(|c| c.to_bits()));
            let draw = |scene: &mut Scene, glyphs: &mut Vec<Glyph>, color: Color| {
                if glyphs.is_empty() {
                    return;
                }
                scene
                    .draw_glyphs(run.font())
                    .font_size(run.font_size())
                    .hint(true)
                    .normalized_coords(&coords)
                    .brush(color)
                    .draw(Fill::NonZero, glyphs.drain(..));
            };
            let mut x = glyph_run.offset();
            let mut current = default;
            for cluster in run.visual_clusters() {
                let color = color_at(cluster.text_range().start);
                if color != current {
                    draw(scene, &mut batch, current);
                    current = color;
                }
                for glyph in cluster.glyphs() {
                    batch.push(Glyph {
                        id: glyph.id,
                        x: x + glyph.x,
                        y: glyph.y,
                    });
                    x += glyph.advance;
                }
            }
            draw(scene, &mut batch, current);
        }
    }
}

/// Encode a single-line layout's glyphs into `scene` with the baseline at `transform`'s origin.
fn draw_layout(scene: &mut Scene, layout: &Layout<()>, transform: Affine, color: Color) {
    let mut coords: Vec<vello::NormalizedCoord> = Vec::new();
    for line in layout.lines() {
        for item in line.items() {
            let PositionedLayoutItem::GlyphRun(glyph_run) = item else {
                continue;
            };
            let run = glyph_run.run();
            coords.clear();
            coords.extend(run.normalized_coords().iter().map(|c| c.to_bits()));
            let mut x = glyph_run.offset();
            scene
                .draw_glyphs(run.font())
                .font_size(run.font_size())
                .hint(true)
                .transform(transform)
                .normalized_coords(&coords)
                .brush(color)
                .draw(
                    Fill::NonZero,
                    glyph_run.glyphs().map(|glyph| {
                        let positioned = Glyph {
                            id: glyph.id,
                            x: x + glyph.x,
                            y: glyph.y,
                        };
                        x += glyph.advance;
                        positioned
                    }),
                );
        }
    }
}

/// The glyphs of a single-line layout for the atlas, baseline at the origin, each in the
/// colour of the span its character is in and the others in `default`, or with no colour
/// of their own (the line's) when `spans` is `None`. Blanks have no ink and are left out.
fn layout_glyphs(
    layout: &Layout<()>,
    spans: Option<(&[ColorSpan], Color)>,
    faces: &mut HashMap<FaceKey, Arc<RunFace>>,
) -> LineGlyphs {
    let color_at = |index: usize| -> u32 {
        let Some((spans, default)) = spans else {
            return 0;
        };
        let i = spans.partition_point(|span| span.end <= index);
        pack(
            spans
                .get(i)
                .filter(|span| span.start <= index)
                .map_or(default, |span| span.color),
        )
    };
    let mut out = LineGlyphs::default();
    let mut coords: Vec<vello::NormalizedCoord> = Vec::new();
    for line in layout.lines() {
        for item in line.items() {
            let PositionedLayoutItem::GlyphRun(glyph_run) = item else {
                continue;
            };
            let run = glyph_run.run();
            coords.clear();
            coords.extend(run.normalized_coords().iter().map(|c| c.to_bits()));
            let face = RunFace::new(run.font(), run.font_size(), &coords);
            let face = faces
                .entry(face.key())
                .or_insert_with(|| Arc::new(face))
                .clone();
            let index = match out.faces.iter().position(|f| Arc::ptr_eq(f, &face)) {
                Some(index) => index,
                None => {
                    out.faces.push(face);
                    out.faces.len() - 1
                }
            } as u16;
            let mut x = glyph_run.offset();
            for cluster in run.visual_clusters() {
                let blank = cluster.is_space_or_nbsp();
                let color = color_at(cluster.text_range().start);
                for glyph in cluster.glyphs() {
                    if !blank {
                        out.glyphs.push(LineGlyph {
                            face: index,
                            id: glyph.id,
                            x: x + glyph.x,
                            y: glyph.y,
                            advance: glyph.advance,
                            color,
                        });
                    }
                    x += glyph.advance;
                }
            }
        }
    }
    out
}

/// The font and layout contexts and the per-line cache.
pub(crate) struct Text {
    fonts: FontContext,
    layouts: LayoutContext<()>,
    /// For the inline text of boxes, which carries a colour per run.
    inline_layouts: LayoutContext<Brush>,
    family: String,
    font_size: f32,
    scale: f32,
    /// The font's weight, 400 regular.
    weight: f32,
    /// Pixels at scale 1 added between lines (`line-spacing`).
    spacing: f32,
    /// The size buffer text is drawn at, as a factor of `font_size`: a buffer's text scale
    /// ([`Text::set_zoom`]).
    zoom: f32,
    foreground: Color,
    metrics: Metrics,
    lines: HashMap<String, LineLayout>,
    /// The metrics and lines of the other zooms used lately, the oldest first.
    zooms: Vec<(u32, Metrics, HashMap<String, LineLayout>)>,
    frame: u64,
    /// Lines shaped since the counter was last read; for tests and the bench.
    shaped: u64,
    /// The faces the lines' glyphs are in, one each, for the atlas.
    faces: HashMap<FaceKey, Arc<RunFace>>,
}

impl Text {
    pub fn new(font_size: f32, scale: f32, foreground: Color) -> Text {
        let mut text = Text {
            fonts: FontContext::new(),
            layouts: LayoutContext::new(),
            inline_layouts: LayoutContext::new(),
            family: FONT_STACK.to_owned(),
            font_size,
            scale,
            weight: 400.0,
            spacing: 0.0,
            zoom: 1.0,
            foreground,
            metrics: Metrics {
                cell_w: 1.0,
                line_h: 1.0,
                baseline: 1.0,
            },
            lines: HashMap::new(),
            zooms: Vec::new(),
            frame: 0,
            shaped: 0,
            faces: HashMap::new(),
        };
        text.configure(font_size, scale, foreground);
        text
    }

    /// Change size, scale or colour. Drops every cached line.
    pub fn configure(&mut self, font_size: f32, scale: f32, foreground: Color) {
        self.font_size = font_size;
        self.scale = scale;
        self.foreground = foreground;
        self.lines.clear();
        self.zooms.clear();
        self.zoom = 1.0;
        self.metrics = self.measure();
    }

    /// The weight and the extra pixels between lines. Drops every cached line.
    pub fn set_weight_and_spacing(&mut self, weight: f32, spacing: f32) {
        if (weight, spacing) != (self.weight, self.spacing) {
            (self.weight, self.spacing) = (weight, spacing);
            self.configure(self.font_size, self.scale, self.foreground);
        }
    }

    /// Draw buffer text at `zoom` times the font's size from now on (a buffer's
    /// `text-scale-adjust`), until set back to 1. The lines and metrics of a few zooms are
    /// kept, so windows at different zooms do not shape their lines every frame.
    pub fn set_zoom(&mut self, zoom: f32) {
        let zoom = if zoom.is_finite() && zoom > 0.0 {
            zoom
        } else {
            1.0
        };
        if zoom == self.zoom {
            return;
        }
        let lines = std::mem::take(&mut self.lines);
        self.zooms.push((self.zoom.to_bits(), self.metrics, lines));
        self.zoom = zoom;
        match self.zooms.iter().position(|z| z.0 == zoom.to_bits()) {
            Some(at) => {
                let (_, metrics, lines) = self.zooms.remove(at);
                self.metrics = metrics;
                self.lines = lines;
            }
            None => self.metrics = self.measure(),
        }
        if self.zooms.len() > 6 {
            self.zooms.remove(0);
        }
    }

    /// The grid of the font at the current size and zoom.
    fn measure(&mut self) -> Metrics {
        let reference = self.shape("M", None);
        let px = self.font_size * self.scale * self.zoom;
        let spacing = (self.spacing * self.scale).round();
        let metrics = match reference.lines().next() {
            Some(line) => {
                let m = line.metrics();
                let line_h = (m.line_height.ceil() + spacing).max(1.0);
                // The baseline is where a line box of exactly `line_h` puts it. The inline
                // text of a box with that line height is laid out the same way, so text in
                // a leaf and text in a box next to it stand on one line.
                let fitted = self.shape("M", Some(line_h));
                let baseline = fitted
                    .lines()
                    .next()
                    .map_or(m.baseline, |line| line.metrics().baseline);
                Metrics {
                    cell_w: m.advance.max(1.0),
                    line_h,
                    baseline: baseline.round(),
                }
            }
            // No font at all: keep a usable grid so layout and the cursor still work.
            None => Metrics {
                cell_w: (px * 0.6).max(1.0),
                line_h: ((px * 1.25).ceil() + spacing).max(1.0),
                baseline: px.round(),
            },
        };
        metrics
    }

    /// The colour cached line fragments are drawn in.
    pub fn foreground(&self) -> Color {
        self.foreground
    }

    /// Change the font family list (CSS syntax). Drops every cached line.
    pub fn set_family(&mut self, family: &str) {
        if family != self.family && !family.is_empty() {
            family.clone_into(&mut self.family);
            self.configure(self.font_size, self.scale, self.foreground);
        }
    }

    /// Change the colour of cached line fragments. Drops every cached line.
    pub fn set_foreground(&mut self, foreground: Color) {
        if foreground != self.foreground {
            self.foreground = foreground;
            self.lines.clear();
        }
    }

    /// The contexts for shaping a box's inline text.
    pub fn inline_contexts(&mut self) -> (&mut FontContext, &mut LayoutContext<Brush>) {
        (&mut self.fonts, &mut self.inline_layouts)
    }

    pub fn metrics(&self) -> Metrics {
        self.metrics
    }

    /// The font context, the leaf font's family list and its size in pixels: what the
    /// terminal grid shapes its cells with, so that a terminal uses the buffers' font.
    pub fn font_setup(&mut self) -> (&mut FontContext, &str, f32) {
        (&mut self.fonts, &self.family, self.font_size * self.scale)
    }

    /// Mark the start of a frame, for cache eviction.
    pub fn begin_frame(&mut self) {
        self.frame += 1;
        if self.lines.len() > MAX_CACHED_LINES {
            let frame = self.frame;
            self.lines.retain(|_, line| line.used + 1 >= frame);
        }
    }

    /// Number of buffer lines shaped since the last call.
    pub fn take_shaped(&mut self) -> u64 {
        std::mem::take(&mut self.shaped)
    }

    /// The glyphs of one line of buffer text in colours: `spans` (sorted, disjoint, in
    /// bytes of `text`) in theirs and the rest in `default`, baseline at the origin. Kept
    /// with the line, so a frame that draws the line in the same colours as the last one
    /// appends what was encoded then.
    pub fn styled_fragment(&mut self, text: &str, spans: &[ColorSpan], default: Color) -> &Scene {
        let key = spans_key(spans, default);
        self.line(text);
        let line = self.lines.get_mut(text).expect("shaped above");
        if line.styled.as_ref().map(|(k, _)| *k) != Some(key) {
            let (expanded, styled) = self.styled_layout(text, spans);
            let line = self.lines.get_mut(text).expect("shaped above");
            let mut scene = Scene::new();
            draw_layout_spans(
                &mut scene,
                styled.as_ref().unwrap_or(&line.layout),
                &expanded,
                default,
            );
            line.styled = Some((key, scene));
        }
        let line = self.lines.get(text).expect("shaped above");
        &line.styled.as_ref().expect("encoded above").1
    }

    /// The spans of a shaped line in bytes of its tab-expanded text, and the line shaped
    /// again in italic and bold if any span is in them.
    fn styled_layout(
        &mut self,
        text: &str,
        spans: &[ColorSpan],
    ) -> (Vec<ColorSpan>, Option<Layout<()>>) {
        let line = self.lines.get(text).expect("shaped by the caller");
        let expanded: Vec<ColorSpan> = spans
            .iter()
            .map(|span| ColorSpan {
                start: line.expanded(span.start),
                end: line.expanded(span.end),
                ..*span
            })
            .collect();
        if !expanded.iter().any(|span| span.style != 0) {
            return (expanded, None);
        }
        // Italic and bold are other faces of the family: shape the line again in them. A
        // monospaced family's italic and bold keep its advance, so the carets of the plain
        // layout stay right.
        let source = match line.tabs.is_empty() {
            true => Cow::Borrowed(text),
            false => Cow::Owned(expand_tabs(text).0),
        };
        let layout = self.shape_styled(&source, &expanded);
        (expanded, Some(layout))
    }

    /// The glyphs of one line of buffer text for the atlas, in the colour it is drawn in
    /// ([`Text::line`] and [`LineLayout::fragment`], for vello).
    pub fn line_glyphs(&mut self, text: &str) -> Arc<LineGlyphs> {
        self.line(text);
        let Text { lines, faces, .. } = self;
        let line = lines.get_mut(text).expect("shaped above");
        line.glyphs
            .get_or_insert_with(|| Arc::new(layout_glyphs(&line.layout, None, faces)))
            .clone()
    }

    /// The glyphs of one line of buffer text in colours for the atlas: what
    /// [`Text::styled_fragment`] encodes for vello.
    pub fn styled_glyphs(
        &mut self,
        text: &str,
        spans: &[ColorSpan],
        default: Color,
    ) -> Arc<LineGlyphs> {
        let key = spans_key(spans, default);
        self.line(text);
        let line = self.lines.get(text).expect("shaped above");
        if let Some((k, glyphs)) = &line.styled_glyphs {
            if *k == key {
                return glyphs.clone();
            }
        }
        let (expanded, styled) = self.styled_layout(text, spans);
        let Text { lines, faces, .. } = self;
        let line = lines.get_mut(text).expect("shaped above");
        let glyphs = Arc::new(layout_glyphs(
            styled.as_ref().unwrap_or(&line.layout),
            Some((&expanded, default)),
            faces,
        ));
        line.styled_glyphs = Some((key, glyphs.clone()));
        glyphs
    }

    /// The layout of one line of buffer text (no newline), shaping it if it is not cached.
    pub fn line(&mut self, text: &str) -> &LineLayout {
        if !self.lines.contains_key(text) {
            self.shaped += 1;
            let (layout, tabs) = if text.contains('\t') {
                let (expanded, tabs) = expand_tabs(text);
                (self.shape(&expanded, None), tabs)
            } else {
                (self.shape(text, None), Vec::new())
            };
            self.lines.insert(
                text.to_owned(),
                LineLayout {
                    layout,
                    fragment: OnceCell::new(),
                    color: self.foreground,
                    tabs,
                    used: self.frame,
                    styled: None,
                    glyphs: None,
                    styled_glyphs: None,
                },
            );
        }
        let line = self.lines.get_mut(text).expect("inserted above");
        line.used = self.frame;
        line
    }

    /// Shape one line in the leaf font with `spans` (in bytes of `text`) in their italic
    /// and bold.
    fn shape_styled(&mut self, text: &str, spans: &[ColorSpan]) -> Layout<()> {
        let mut builder = self
            .layouts
            .ranged_builder(&mut self.fonts, text, 1.0, true);
        builder.push_default(StyleProperty::FontFamily(FontFamily::Source(
            Cow::Borrowed(&self.family),
        )));
        builder.push_default(StyleProperty::FontSize(
            self.font_size * self.scale * self.zoom,
        ));
        builder.push_default(StyleProperty::FontWeight(FontWeight::new(self.weight)));
        for span in spans {
            let range = span.start.min(text.len())..span.end.min(text.len());
            if range.is_empty() {
                continue;
            }
            if span.style & crate::leaf::ITALIC != 0 {
                builder.push(StyleProperty::FontStyle(FontStyle::Italic), range.clone());
            }
            if span.style & crate::leaf::BOLD != 0 {
                let bold = (self.weight + 300.0).clamp(600.0, 900.0);
                builder.push(StyleProperty::FontWeight(FontWeight::new(bold)), range);
            }
        }
        let mut layout: Layout<()> = builder.build(text);
        layout.break_all_lines(None);
        layout
    }

    /// Shape one line in the leaf font, in physical pixels. `line_height` fixes the height
    /// of the line box; `None` is what the font says.
    fn shape(&mut self, text: &str, line_height: Option<f32>) -> Layout<()> {
        let mut builder = self
            .layouts
            .ranged_builder(&mut self.fonts, text, 1.0, true);
        builder.push_default(StyleProperty::FontFamily(FontFamily::Source(
            Cow::Borrowed(&self.family),
        )));
        builder.push_default(StyleProperty::FontSize(
            self.font_size * self.scale * self.zoom,
        ));
        builder.push_default(StyleProperty::FontWeight(FontWeight::new(self.weight)));
        if let Some(height) = line_height {
            builder.push_default(StyleProperty::LineHeight(parley::LineHeight::Absolute(
                height,
            )));
        }
        let mut layout: Layout<()> = builder.build(text);
        layout.break_all_lines(None);
        layout
    }
}

/// Append `fragment` to `scene`, moved by `transform`; nothing if the fragment is empty.
/// vello takes over an appended scene's flags. An empty one's say that no transform has to
/// follow, so after glyphs, which leave their own transform behind, the next shape would be
/// drawn where the glyphs are.
pub(crate) fn append(scene: &mut Scene, fragment: &Scene, transform: Affine) {
    let encoding = fragment.encoding();
    if encoding.is_empty() && encoding.resources.glyph_runs.is_empty() {
        return;
    }
    scene.append(fragment, Some(transform));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The font each glyph run of `layout` is in: its data and index in a collection.
    fn fonts_of(layout: &Layout<()>) -> Vec<(u64, u32)> {
        let mut fonts = Vec::new();
        for line in layout.lines() {
            for item in line.items() {
                if let PositionedLayoutItem::GlyphRun(run) = item {
                    let font = run.run().font();
                    fonts.push((font.data.id(), font.index));
                }
            }
        }
        fonts
    }

    #[test]
    fn italic_and_bold_spans_are_shaped_in_the_familys_other_faces() {
        let mut text = Text::new(14.0, 1.0, Color::BLACK);
        let plain = text.shape("let x", None);
        let span = |style| ColorSpan {
            start: 0,
            end: 3,
            color: Color::BLACK,
            style,
        };
        let italic = text.shape_styled("let x", &[span(crate::leaf::ITALIC)]);
        let bold = text.shape_styled("let x", &[span(crate::leaf::BOLD)]);
        let (plain, italic, bold) = (fonts_of(&plain), fonts_of(&italic), fonts_of(&bold));
        assert_eq!(plain.len(), 1, "{plain:?}");
        assert_eq!(italic.len(), 2, "`let` and ` x` in two faces: {italic:?}");
        assert_ne!(italic[0], plain[0], "the italic face");
        assert_eq!(italic[1], plain[0]);
        assert_ne!(bold[0], plain[0], "the bold face");
        // A monospaced family's italic keeps the grid.
        let cell = text.metrics().cell_w;
        let layout = text.shape_styled("let x", &[span(crate::leaf::ITALIC)]);
        assert!(
            (layout.width() - 5.0 * cell).abs() < 0.5,
            "{}",
            layout.width()
        );
    }

    #[test]
    fn mathematical_symbols_have_glyphs_from_the_font_or_a_fallback() {
        let mut text = Text::new(14.0, 1.0, Color::BLACK);
        let symbols = "∀ℕ→≡⊔λ⊢∘ℓ𝓁⟨⟩≤∷";
        let layout = text.shape(symbols, None);
        let mut glyphs = 0;
        for line in layout.lines() {
            for item in line.items() {
                if let PositionedLayoutItem::GlyphRun(run) = item {
                    for glyph in run.glyphs() {
                        assert_ne!(glyph.id, 0, "a missing glyph in {symbols}");
                        glyphs += 1;
                    }
                }
            }
        }
        assert_eq!(glyphs, symbols.chars().count());
    }

    // spec: engine/rendering#R10
    #[test]
    fn a_zoom_has_its_own_metrics_and_lines() {
        let mut text = Text::new(14.0, 1.0, Color::BLACK);
        let base = text.metrics();
        text.line("hello");
        text.set_zoom(1.44);
        let zoomed = text.metrics();
        assert!(zoomed.cell_w > base.cell_w * 1.3, "{zoomed:?} {base:?}");
        assert!(zoomed.line_h > base.line_h * 1.3);
        assert_eq!(text.take_shaped(), 1);
        text.line("hello");
        assert_eq!(text.take_shaped(), 1, "shaped again at the zoom");
        text.set_zoom(1.0);
        assert_eq!(text.metrics(), base);
        text.line("hello");
        assert_eq!(text.take_shaped(), 0, "the line at zoom 1 was kept");
        // Extra pixels between lines.
        text.set_weight_and_spacing(400.0, 3.0);
        assert_eq!(text.metrics().line_h, base.line_h + 3.0);
    }

    #[test]
    fn tabs_expand_to_the_next_stop() {
        assert_eq!(expand_tabs("\t"), (" ".repeat(8), vec![(0, 8)]));
        assert_eq!(expand_tabs("ab\tc"), ("ab      c".to_owned(), vec![(2, 6)]));
        let (expanded, tabs) = expand_tabs("12345678\t\tx");
        assert_eq!(expanded, format!("12345678{}x", " ".repeat(16)));
        assert_eq!(tabs, [(8, 8), (9, 8)]);
    }

    #[test]
    fn carets_account_for_tabs() {
        let mut text = Text::new(14.0, 1.0, Color::BLACK);
        let cell = text.metrics().cell_w;
        let line = text.line("\tab\tc");
        let x = |index| line.caret(index).0 / cell;
        let close = |a: f32, b: f32| (a - b).abs() < 0.05;
        assert!(close(x(0), 0.0), "{}", x(0));
        assert!(close(x(1), 8.0), "{}", x(1));
        assert!(close(x(3), 10.0), "{}", x(3));
        assert!(close(x(4), 16.0), "{}", x(4));
        assert!(close(x(5), 17.0), "{}", x(5));
    }

    #[test]
    fn a_point_maps_back_to_the_character_under_it() {
        let mut text = Text::new(14.0, 1.0, Color::BLACK);
        let cell = text.metrics().cell_w;
        let line = text.line("\tab\tc");
        assert_eq!(line.byte_at(0.5 * cell), 0, "inside the first tab");
        assert_eq!(line.byte_at(7.5 * cell), 0);
        assert_eq!(line.byte_at(8.2 * cell), 1);
        assert_eq!(line.byte_at(9.2 * cell), 2);
        assert_eq!(line.byte_at(12.0 * cell), 3, "inside the second tab");
        assert_eq!(line.byte_at(16.2 * cell), 4);
        assert_eq!(line.byte_at(400.0 * cell), 5, "past the end");
        let plain = text.line("héllo");
        assert_eq!(plain.byte_at(2.2 * cell), 3, "bytes, not characters");
    }
}
