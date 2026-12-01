//! From resolved per-node style to pixels: box tree, Taffy layout with Parley inline content,
//! painting into a vello scene, hit testing.
//!
//! This is the part edom has to own under options 1 and 3 (Blitz's version of it is
//! `layout/construct.rs`, `layout/inline.rs`, `layout/mod.rs` and the whole of blitz-paint,
//! about 9,000 lines; this one is a few hundred and correspondingly incomplete: no floats, no
//! tables, no inline-block, no positioned boxes, no per-side border styles, no clipping).
//!
//! The box tree is rebuilt from scratch and mirrored into a `TaffyTree`. A production version
//! would implement Taffy's tree traits on the node arena, keep the layout cache in the nodes,
//! and rebuild only damaged subtrees.

use std::borrow::Cow;

use parley::{
    Affinity, Cursor, FontContext, FontFamily, FontWeight, Layout, LayoutContext, LineHeight,
    PositionedLayoutItem, Selection, StyleProperty,
};
use taffy::{AvailableSpace, Size, TaffyTree};
use vello::kurbo::{Affine, Rect, RoundedRect, Stroke};
use vello::peniko::{Color, Fill};
use vello::{Glyph, Scene};

use super::dom::{Dom, Kind, NodeId};

const SANS: &str = "Helvetica, Arial, sans-serif";
const MONO: &str = "Menlo, 'SF Mono', Monaco, monospace";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Display {
    None,
    Inline,
    /// Block-level; `taffy.display` says whether it lays its children out as block or flex.
    Block,
}

/// What the painter and the box builder need to know about one element. Option 3 fills this
/// from its hand-written cascade; option 1 fills it from Stylo's `ComputedValues`.
#[derive(Debug, Clone)]
pub struct Resolved {
    pub display: Display,
    pub taffy: taffy::Style,
    pub color: [u8; 4],
    pub background: [u8; 4],
    pub border_color: [u8; 4],
    pub border_dashed: bool,
    pub border_radius: f32,
    pub font_size: f32,
    pub bold: bool,
    pub monospace: bool,
    pub underline: bool,
    /// Multiple of the font size; `None` is `normal`.
    pub line_height: Option<f32>,
    /// A replaced-like leaf (the virtualised text leaf): the box is sized by `taffy` and
    /// painted by a callback.
    pub leaf: bool,
}

impl Default for Resolved {
    fn default() -> Self {
        Resolved {
            display: Display::Inline,
            taffy: taffy::Style::default(),
            color: [0, 0, 0, 0xff],
            background: [0; 4],
            border_color: [0, 0, 0, 0xff],
            border_dashed: false,
            border_radius: 0.0,
            font_size: 16.0,
            bold: false,
            monospace: false,
            underline: false,
            line_height: None,
            leaf: false,
        }
    }
}

/// Resolved style per node id; `None` for text nodes and anything unstyled.
pub type Styles = Vec<Option<Resolved>>;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct Brush {
    color: [u8; 4],
}

struct Run {
    /// Byte range in the inline box's collapsed text.
    start: usize,
    end: usize,
    /// The DOM text node the run came from, and the element whose style it carries.
    text_node: NodeId,
    element: NodeId,
    background: [u8; 4],
}

struct InlineBox {
    text: String,
    runs: Vec<Run>,
    layout: Layout<Brush>,
}

enum Content {
    Children(Vec<usize>),
    Inline(InlineBox),
    Leaf,
}

struct BoxNode {
    /// The DOM node, or `None` for an anonymous box wrapping inline content.
    node: Option<NodeId>,
    taffy: taffy::NodeId,
    content: Content,
}

/// Font and layout contexts, kept across layouts.
pub struct Engine {
    fonts: FontContext,
    layouts: LayoutContext<Brush>,
}

impl Engine {
    pub fn new() -> Engine {
        Engine {
            fonts: FontContext::new(),
            layouts: LayoutContext::new(),
        }
    }
}

impl Default for Engine {
    fn default() -> Self {
        Engine::new()
    }
}

pub struct BoxTree {
    taffy: TaffyTree<usize>,
    boxes: Vec<BoxNode>,
    root: usize,
}

/// Where a point landed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hit {
    /// The innermost element under the point.
    pub element: NodeId,
    /// The DOM text node and the byte offset in the inline box's (whitespace-collapsed) text.
    pub text: Option<(NodeId, usize)>,
    /// The point relative to the element's box.
    pub local: (f32, f32),
}

fn is_inline_level(dom: &Dom, styles: &Styles, id: NodeId) -> bool {
    match &dom.node(id).kind {
        Kind::Text(_) => true,
        Kind::Element(_) => styles[id as usize]
            .as_ref()
            .is_none_or(|s| s.display != Display::Block),
        Kind::Document => false,
    }
}

fn rgba(c: [u8; 4]) -> Color {
    Color::from_rgba8(c[0], c[1], c[2], c[3])
}

impl BoxTree {
    /// Build the box tree for the subtree at `root` (normally the `<body>` element).
    pub fn build(dom: &Dom, styles: &Styles, engine: &mut Engine, root: NodeId) -> BoxTree {
        let mut tree = BoxTree {
            taffy: TaffyTree::new(),
            boxes: Vec::new(),
            root: 0,
        };
        tree.taffy.disable_rounding();
        let body = tree.build_element(dom, styles, engine, root);
        // The viewport: a block that `layout` gives the window's size, so that the root
        // element fills the width and percentage heights resolve.
        let viewport = taffy::Style {
            display: taffy::Display::Block,
            ..taffy::Style::default()
        };
        tree.root = tree.push(None, viewport, Content::Children(vec![body]));
        tree
    }

    fn push(&mut self, node: Option<NodeId>, style: taffy::Style, content: Content) -> usize {
        let index = self.boxes.len();
        let taffy = match &content {
            Content::Children(children) => {
                let ids: Vec<taffy::NodeId> =
                    children.iter().map(|c| self.boxes[*c].taffy).collect();
                self.taffy.new_with_children(style, &ids).expect("taffy")
            }
            _ => self
                .taffy
                .new_leaf_with_context(style, index)
                .expect("taffy"),
        };
        self.boxes.push(BoxNode {
            node,
            taffy,
            content,
        });
        index
    }

    fn build_element(
        &mut self,
        dom: &Dom,
        styles: &Styles,
        engine: &mut Engine,
        id: NodeId,
    ) -> usize {
        let style = styles[id as usize].clone().unwrap_or_default();
        if style.leaf {
            return self.push(Some(id), style.taffy, Content::Leaf);
        }
        let children = &dom.node(id).children;
        let visible = |c: &&NodeId| {
            styles[**c as usize]
                .as_ref()
                .is_none_or(|s| s.display != Display::None)
        };
        let all_inline = children
            .iter()
            .filter(visible)
            .all(|c| is_inline_level(dom, styles, *c));
        if all_inline {
            let inline = self.inline_box(dom, styles, engine, id, children, &style);
            return self.push(Some(id), style.taffy, Content::Inline(inline));
        }
        // Mixed content: runs of inline-level children are wrapped in anonymous boxes.
        let mut out = Vec::new();
        let mut pending: Vec<NodeId> = Vec::new();
        let flush = |tree: &mut BoxTree,
                     engine: &mut Engine,
                     pending: &mut Vec<NodeId>,
                     out: &mut Vec<usize>| {
            if pending.is_empty() {
                return;
            }
            let inline = tree.inline_box(dom, styles, engine, id, pending, &style);
            pending.clear();
            if !inline.text.is_empty() {
                let anon = taffy::Style {
                    display: taffy::Display::Block,
                    ..taffy::Style::default()
                };
                out.push(tree.push(None, anon, Content::Inline(inline)));
            }
        };
        for child in children.iter().filter(visible) {
            if is_inline_level(dom, styles, *child) {
                pending.push(*child);
            } else {
                flush(self, engine, &mut pending, &mut out);
                out.push(self.build_element(dom, styles, engine, *child));
            }
        }
        flush(self, engine, &mut pending, &mut out);
        self.push(Some(id), style.taffy, Content::Children(out))
    }

    /// Flatten inline-level `children` of `parent` into one text with style runs, collapsing
    /// white space as `white-space: normal` does, and build its parley layout.
    fn inline_box(
        &mut self,
        dom: &Dom,
        styles: &Styles,
        engine: &mut Engine,
        parent: NodeId,
        children: &[NodeId],
        parent_style: &Resolved,
    ) -> InlineBox {
        let mut text = String::new();
        let mut runs: Vec<Run> = Vec::new();
        let mut run_styles: Vec<Resolved> = Vec::new();
        let mut last_space = true;
        fn walk(
            dom: &Dom,
            styles: &Styles,
            id: NodeId,
            element: NodeId,
            style: &Resolved,
            text: &mut String,
            runs: &mut Vec<Run>,
            run_styles: &mut Vec<Resolved>,
            last_space: &mut bool,
        ) {
            match &dom.node(id).kind {
                Kind::Text(t) => {
                    let start = text.len();
                    for c in t.chars() {
                        if c.is_whitespace() {
                            if !*last_space {
                                text.push(' ');
                            }
                            *last_space = true;
                        } else {
                            text.push(c);
                            *last_space = false;
                        }
                    }
                    if text.len() > start {
                        runs.push(Run {
                            start,
                            end: text.len(),
                            text_node: id,
                            element,
                            background: style.background,
                        });
                        run_styles.push(style.clone());
                    }
                }
                Kind::Element(_) => {
                    let Some(own) = styles[id as usize].as_ref() else {
                        return;
                    };
                    if own.display == Display::None {
                        return;
                    }
                    for child in &dom.node(id).children {
                        walk(dom, styles, *child, id, own, text, runs, run_styles, last_space);
                    }
                }
                Kind::Document => {}
            }
        }
        // Text directly in the box carries the box's style but not its background (the box
        // paints that itself).
        let direct = Resolved {
            background: [0; 4],
            ..parent_style.clone()
        };
        for child in children {
            walk(
                dom,
                styles,
                *child,
                parent,
                &direct,
                &mut text,
                &mut runs,
                &mut run_styles,
                &mut last_space,
            );
        }
        if text.ends_with(' ') {
            text.pop();
            if let Some(last) = runs.last_mut() {
                last.end = last.end.min(text.len());
            }
        }

        let mut builder = engine
            .layouts
            .ranged_builder(&mut engine.fonts, &text, 1.0, true);
        builder.push_default(StyleProperty::FontFamily(FontFamily::Source(Cow::Borrowed(
            SANS,
        ))));
        builder.push_default(StyleProperty::FontSize(parent_style.font_size));
        builder.push_default(StyleProperty::Brush(Brush {
            color: parent_style.color,
        }));
        builder.push_default(StyleProperty::LineHeight(match parent_style.line_height {
            Some(multiple) => LineHeight::FontSizeRelative(multiple),
            None => LineHeight::MetricsRelative(1.0),
        }));
        for (run, style) in runs.iter().zip(&run_styles) {
            let range = run.start..run.end;
            builder.push(StyleProperty::Brush(Brush { color: style.color }), range.clone());
            builder.push(StyleProperty::FontSize(style.font_size), range.clone());
            if style.bold {
                builder.push(StyleProperty::FontWeight(FontWeight::BOLD), range.clone());
            }
            if style.monospace {
                builder.push(
                    StyleProperty::FontFamily(FontFamily::Source(Cow::Borrowed(MONO))),
                    range.clone(),
                );
            }
            if style.underline {
                builder.push(StyleProperty::Underline(true), range);
            }
        }
        let layout = builder.build(&text);
        InlineBox { text, runs, layout }
    }

    /// Lay the tree out in a `width` x `height` viewport.
    pub fn layout(&mut self, width: f32, height: f32) {
        let BoxTree { taffy, boxes, root } = self;
        let root_id = boxes[*root].taffy;
        let mut viewport = taffy.style(root_id).expect("style").clone();
        viewport.size = Size {
            width: taffy::Dimension::length(width),
            height: taffy::Dimension::length(height),
        };
        taffy.set_style(root_id, viewport).expect("style");
        taffy
            .compute_layout_with_measure(
                root_id,
                Size {
                    width: AvailableSpace::Definite(width),
                    height: AvailableSpace::Definite(height),
                },
                |inputs, _node, context, style| {
                    let inline = context.and_then(|index| match &mut boxes[*index].content {
                        Content::Inline(inline) => Some(inline),
                        _ => None,
                    });
                    taffy::compute_leaf_layout(
                        inputs,
                        style,
                        |_, _| 0.0,
                        |known, available| {
                            let Some(inline) = inline else {
                                return Size::ZERO;
                            };
                            let max = known.width.or(match available.width {
                                AvailableSpace::Definite(w) => Some(w),
                                AvailableSpace::MinContent => Some(0.0),
                                AvailableSpace::MaxContent => None,
                            });
                            inline.layout.break_all_lines(max);
                            Size {
                                width: inline.layout.width().ceil(),
                                height: inline.layout.height(),
                            }
                        },
                    )
                },
            )
            .expect("layout");
        // Break every inline box at its final content width, for painting and hit testing.
        for index in 0..boxes.len() {
            let l = *taffy.layout(boxes[index].taffy).expect("layout");
            if let Content::Inline(inline) = &mut boxes[index].content {
                let content_w =
                    l.size.width - l.padding.left - l.padding.right - l.border.left - l.border.right;
                inline.layout.break_all_lines(Some(content_w.max(0.0)));
            }
        }
    }

    /// Position of box `index` in the viewport.
    fn origin(&self, index: usize) -> (f32, f32) {
        let mut at = (0.0, 0.0);
        let mut current = Some(self.boxes[index].taffy);
        while let Some(id) = current {
            let l = self.taffy.layout(id).expect("layout");
            at.0 += l.location.x;
            at.1 += l.location.y;
            current = self.taffy.parent(id);
        }
        at
    }

    /// Node to rectangle: the border box of `node` in the viewport.
    pub fn rect_of(&self, node: NodeId) -> Option<Rect> {
        let index = self.boxes.iter().position(|b| b.node == Some(node))?;
        let (x, y) = self.origin(index);
        let l = self.taffy.layout(self.boxes[index].taffy).expect("layout");
        Some(Rect::new(
            f64::from(x),
            f64::from(y),
            f64::from(x + l.size.width),
            f64::from(y + l.size.height),
        ))
    }

    /// Node to rectangles for an inline element: one per line fragment.
    pub fn inline_rects(&self, element: NodeId) -> Vec<Rect> {
        let mut out = Vec::new();
        for (index, b) in self.boxes.iter().enumerate() {
            let Content::Inline(inline) = &b.content else {
                continue;
            };
            let l = self.taffy.layout(b.taffy).expect("layout");
            let (x, y) = self.origin(index);
            let (cx, cy) = (
                f64::from(x + l.border.left + l.padding.left),
                f64::from(y + l.border.top + l.padding.top),
            );
            for run in inline.runs.iter().filter(|r| r.element == element) {
                let selection = Selection::new(
                    Cursor::from_byte_index(&inline.layout, run.start, Affinity::Downstream),
                    Cursor::from_byte_index(&inline.layout, run.end, Affinity::Upstream),
                );
                for (r, _) in selection.geometry(&inline.layout) {
                    out.push(Rect::new(cx + r.x0, cy + r.y0, cx + r.x1, cy + r.y1));
                }
            }
        }
        out
    }

    /// Point to node and text offset.
    pub fn hit(&self, styles: &Styles, x: f32, y: f32) -> Option<Hit> {
        let _ = styles;
        self.hit_box(self.root, x, y, None)
    }

    fn hit_box(&self, index: usize, x: f32, y: f32, parent: Option<NodeId>) -> Option<Hit> {
        let b = &self.boxes[index];
        let l = self.taffy.layout(b.taffy).expect("layout");
        let (lx, ly) = (x - l.location.x, y - l.location.y);
        if lx < 0.0 || ly < 0.0 || lx >= l.size.width || ly >= l.size.height {
            return None;
        }
        let element = b.node.or(parent);
        if let Content::Children(children) = &b.content {
            return children
                .iter()
                .rev()
                .find_map(|c| self.hit_box(*c, lx, ly, element))
                .or(element.map(|element| Hit {
                    element,
                    text: None,
                    local: (lx, ly),
                }));
        }
        let element = element?;
        match &b.content {
            Content::Children(_) => unreachable!("handled above"),
            Content::Leaf => Some(Hit {
                element,
                text: None,
                local: (
                    lx - l.border.left - l.padding.left,
                    ly - l.border.top - l.padding.top,
                ),
            }),
            Content::Inline(inline) => {
                let (tx, ty) = (
                    lx - l.border.left - l.padding.left,
                    ly - l.border.top - l.padding.top,
                );
                let byte = Cursor::from_point(&inline.layout, tx, ty).index();
                let run = inline
                    .runs
                    .iter()
                    .find(|r| byte >= r.start && byte < r.end)
                    .or(inline.runs.last());
                Some(match run {
                    Some(run) => Hit {
                        element: run.element,
                        text: Some((run.text_node, byte)),
                        local: (lx, ly),
                    },
                    None => Hit {
                        element,
                        text: None,
                        local: (lx, ly),
                    },
                })
            }
        }
    }

    /// Paint into `scene`. `leaf` is called for each replaced-like leaf with its DOM node and
    /// its content box in the viewport.
    pub fn paint(
        &self,
        styles: &Styles,
        scene: &mut Scene,
        leaf: &mut dyn FnMut(NodeId, Rect, &mut Scene),
    ) {
        self.paint_box(styles, self.root, (0.0, 0.0), scene, leaf);
    }

    fn paint_box(
        &self,
        styles: &Styles,
        index: usize,
        parent_origin: (f32, f32),
        scene: &mut Scene,
        leaf: &mut dyn FnMut(NodeId, Rect, &mut Scene),
    ) {
        let b = &self.boxes[index];
        let l = self.taffy.layout(b.taffy).expect("layout");
        let (x, y) = (parent_origin.0 + l.location.x, parent_origin.1 + l.location.y);
        let frame = Rect::new(
            f64::from(x),
            f64::from(y),
            f64::from(x + l.size.width),
            f64::from(y + l.size.height),
        );
        if let Some(style) = b.node.and_then(|n| styles[n as usize].as_ref()) {
            let radius = f64::from(style.border_radius);
            if style.background[3] > 0 {
                scene.fill(
                    Fill::NonZero,
                    Affine::IDENTITY,
                    rgba(style.background),
                    None,
                    &RoundedRect::from_rect(frame, radius),
                );
            }
            let w = f64::from(l.border.top);
            if w > 0.0 && style.border_color[3] > 0 {
                // One stroke for all four sides: the widths are taken to be equal.
                let mut stroke = Stroke::new(w);
                if style.border_dashed {
                    stroke = stroke.with_dashes(0.0, [w * 3.0, w * 2.0]);
                }
                scene.stroke(
                    &stroke,
                    Affine::IDENTITY,
                    rgba(style.border_color),
                    None,
                    &RoundedRect::from_rect(frame.inset(-w / 2.0), (radius - w / 2.0).max(0.0)),
                );
            }
        }
        let content = (
            f64::from(x + l.border.left + l.padding.left),
            f64::from(y + l.border.top + l.padding.top),
        );
        match &b.content {
            Content::Children(children) => {
                for child in children {
                    self.paint_box(styles, *child, (x, y), scene, leaf);
                }
            }
            Content::Leaf => {
                let rect = Rect::new(
                    content.0,
                    content.1,
                    f64::from(x + l.size.width - l.border.right - l.padding.right),
                    f64::from(y + l.size.height - l.border.bottom - l.padding.bottom),
                );
                leaf(b.node.expect("leaf has a node"), rect, scene);
            }
            Content::Inline(inline) => paint_inline(inline, Affine::translate(content), scene),
        }
    }

    pub fn box_count(&self) -> usize {
        self.boxes.len()
    }

    /// The collapsed text of the inline box that holds text node `text_node`, for reports.
    pub fn inline_text(&self, text_node: NodeId) -> Option<&str> {
        self.boxes.iter().find_map(|b| match &b.content {
            Content::Inline(inline) if inline.runs.iter().any(|r| r.text_node == text_node) => {
                Some(inline.text.as_str())
            }
            _ => None,
        })
    }
}

fn paint_inline(inline: &InlineBox, transform: Affine, scene: &mut Scene) {
    // Backgrounds of inline elements, one rectangle per line fragment.
    for run in inline.runs.iter().filter(|r| r.background[3] > 0) {
        let selection = Selection::new(
            Cursor::from_byte_index(&inline.layout, run.start, Affinity::Downstream),
            Cursor::from_byte_index(&inline.layout, run.end, Affinity::Upstream),
        );
        for (r, _) in selection.geometry(&inline.layout) {
            let rect = Rect::new(r.x0 - 3.0, r.y0 + 1.0, r.x1 + 3.0, r.y1 - 1.0);
            scene.fill(Fill::NonZero, transform, rgba(run.background), None, &rect);
        }
    }
    let mut coords: Vec<vello::NormalizedCoord> = Vec::new();
    for line in inline.layout.lines() {
        for item in line.items() {
            let PositionedLayoutItem::GlyphRun(glyph_run) = item else {
                continue;
            };
            let run = glyph_run.run();
            let style = glyph_run.style();
            coords.clear();
            coords.extend(run.normalized_coords().iter().map(|c| c.to_bits()));
            scene
                .draw_glyphs(run.font())
                .font_size(run.font_size())
                .hint(true)
                .transform(transform)
                .normalized_coords(&coords)
                .brush(rgba(style.brush.color))
                .draw(
                    Fill::NonZero,
                    glyph_run.positioned_glyphs().map(|g| Glyph {
                        id: g.id as _,
                        x: g.x,
                        y: g.y,
                    }),
                );
            if let Some(underline) = &style.underline {
                let metrics = run.font_metrics();
                let offset = underline.offset.unwrap_or(metrics.underline_offset);
                let size = underline.size.unwrap_or(metrics.underline_size);
                let top = f64::from(glyph_run.baseline() - offset);
                let rect = Rect::new(
                    f64::from(glyph_run.offset()),
                    top,
                    f64::from(glyph_run.offset() + glyph_run.advance()),
                    top + f64::from(size.max(1.0)),
                );
                scene.fill(Fill::NonZero, transform, rgba(underline.brush.color), None, &rect);
            }
        }
    }
}
