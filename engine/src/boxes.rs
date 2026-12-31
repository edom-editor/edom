//! From computed styles to pixels: the box tree, Taffy layout with parley inline content,
//! painting into a vello scene, and hit testing in both directions.
//!
//! A [`BoxTree`] holds the boxes of one document: the subtree of an [`edom_core::Tree`] below
//! one element, styled by an [`edom_style::StyleEngine`]. There are three kinds of box.
//! A container lays out child boxes (block or flex, as Taffy sees its style). An inline box
//! holds the text of a block's inline-level children as one parley layout. A leaf is opaque:
//! its size comes from its style or from a callback, and a callback paints it. The window's
//! views of text buffers are leaves, so a buffer of any size is one box here.
//!
//! The tree is kept between frames and updated from the tree's change journal and the
//! elements the style engine restyled, so a change rebuilds the boxes it touches and Taffy
//! lays out again only what depends on them.
//!
//! Building the boxes of a large document is mostly shaping its text, about a quarter of a
//! microsecond a character: 130 ms for a page of 5,000 paragraphs. A box tree with a budget
//! ([`BoxTree::set_budget`]) shapes that much text in one update and no more, and goes on in
//! the next from where it stopped ([`BoxTree::incomplete`]), in document order. What it has
//! built by then is laid out and painted as the document so far. Painting skips what is
//! outside the part of the document in view. Freeing the boxes of a document that is
//! replaced takes milliseconds too (a text layout each), so a tree with a budget frees them
//! a few hundred an update.
//!
//! What is not here: floats, tables, inline-block, positioned boxes, lists, images, per-corner
//! radii, border styles other than solid. Ported and extended from the spike's `mini::boxes`.

use std::borrow::Cow;
use std::collections::HashMap;

use edom_core::{NodeId, NodeKind, Tree, TreeChange};
use edom_style::taffy::{self, AvailableSpace, Size, TaffyTree};
use edom_style::{ComputedStyle, Display, LineHeight, StyleEngine, TextAlign};
use parley::{
    Affinity, Alignment, AlignmentOptions, Cursor, FontFamily, FontStyle, FontWeight, Layout,
    PositionedLayoutItem, Selection, StyleProperty,
};
use vello::kurbo::{Affine, Rect, RoundedRect};
use vello::peniko::{Color, Fill};
use vello::{Glyph, Scene};

use crate::damage::{hash_between, Mark, PaintRegion, RegionKey};
use crate::drawing::Drawing;
use crate::text::Text;

/// The colour of a run of inline text.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct Brush {
    color: [u8; 4],
}

/// Counters for one or more updates, for tests and the bench.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LayoutStats {
    /// Boxes built or rebuilt.
    pub boxes_built: u64,
    /// Inline boxes whose text was shaped.
    pub inline_shaped: u64,
    /// Bytes of inline text shaped: what a budget is counted in.
    pub bytes_shaped: u64,
    /// Boxes of a replaced document that were freed.
    pub boxes_freed: u64,
    /// Boxes Taffy asked to be measured (inline boxes and leaves it had no cached size for).
    pub measured: u64,
    /// Layout passes that ran. A pass with nothing dirty does not run.
    pub layouts: u64,
}

impl std::ops::AddAssign for LayoutStats {
    fn add_assign(&mut self, more: LayoutStats) {
        self.boxes_built += more.boxes_built;
        self.inline_shaped += more.inline_shaped;
        self.bytes_shaped += more.bytes_shaped;
        self.boxes_freed += more.boxes_freed;
        self.measured += more.measured;
        self.layouts += more.layouts;
    }
}

/// One stretch of an inline box's text that came from one text leaf.
struct Run {
    /// Byte range in the inline box's text.
    start: usize,
    end: usize,
    /// The text leaf the run came from, and the element whose style it carries.
    text_node: NodeId,
    element: NodeId,
    background: [u8; 4],
    /// For each byte of the run, the character offset in the leaf it came from. White-space
    /// collapsing makes this more than a count.
    chars: Vec<u32>,
}

struct InlineBox {
    /// The element whose inline-level children these are, and those children.
    parent: NodeId,
    children: Vec<NodeId>,
    text: String,
    runs: Vec<Run>,
    layout: Layout<Brush>,
    wrap: bool,
    /// Trailing white space counts towards the width (`white-space: pre`).
    keep_trailing: bool,
    align: TextAlign,
    /// The width the lines were last broken at.
    broken: Option<Option<f32>>,
    /// The glyphs, encoded once, with the content box's corner at the origin.
    fragment: Option<Scene>,
}

enum Content {
    Children(Vec<usize>),
    Inline(Box<InlineBox>),
    Leaf,
    /// A vector drawing in the element's colour (`drawing.rs`), sized by its style.
    Drawing(Drawing),
}

struct BoxNode {
    /// The element, or `None` for the viewport and for an anonymous box around inline content.
    node: Option<NodeId>,
    taffy: taffy::NodeId,
    parent: Option<usize>,
    content: Content,
    /// The update that built or rebuilt this box.
    built: u64,
}

/// Where a point landed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoxHit {
    /// The innermost element under the point.
    pub element: NodeId,
    /// The text leaf under the point and the character offset in it nearest the point.
    pub text: Option<(NodeId, usize)>,
    /// Whether `element` is an opaque leaf box. `local` is then relative to its content box.
    pub leaf: bool,
    /// The point relative to the element's border box (content box for a leaf).
    pub local: (f32, f32),
}

/// The boxes of one document.
pub(crate) struct BoxTree {
    taffy: TaffyTree<usize>,
    boxes: Vec<Option<BoxNode>>,
    free: Vec<usize>,
    /// The principal box of each element that has one.
    by_node: HashMap<NodeId, usize>,
    /// The inline box each text leaf's text is in.
    by_text: HashMap<NodeId, usize>,
    /// The viewport box.
    viewport: Option<usize>,
    /// The document's root element and the journal position read up to.
    seen: Option<(NodeId, u64)>,
    /// Elements with this local name are leaves.
    leaf_tag: Option<&'static str>,
    /// Whether this is the window's interface: boxes sit on whole pixels, and preformatted
    /// inline text stays on one line with its line breaks shown.
    ui: bool,
    /// While a box's content is being rebuilt: the boxes its child elements had before.
    reuse: HashMap<NodeId, usize>,
    update: u64,
    /// Whether anything changed since the last layout pass.
    dirty: bool,
    laid_out: Option<(f32, Option<f32>)>,
    stats: LayoutStats,
    /// Boxes painted by the last [`BoxTree::paint`].
    painted: u64,
    /// The parts of the scene each box encoded in the last paint, when they are kept
    /// ([`BoxTree::record_regions`]).
    regions: Option<Vec<PaintRegion>>,
    /// The right edge of what the last paint covered: as far as a leaf's lines can reach.
    paint_width: f64,
    /// How many bytes of inline text one update may shape before it stops building.
    budget: Option<usize>,
    /// Bytes of inline text shaped in the update under way.
    spent: usize,
    /// Where building stopped: the containers that have children without boxes yet. In
    /// document order, so the innermost one, which continues first, is first.
    deferred: Vec<Deferred>,
    /// Boxes of a document that was replaced, not freed yet.
    garbage: Vec<Option<BoxNode>>,
}

/// How many boxes of a replaced document a tree with a budget frees in one update: about a
/// microsecond each.
const SHED_PER_UPDATE: usize = 256;

/// A container whose box has the boxes of its first children only.
struct Deferred {
    element: NodeId,
    /// The children still to be given boxes, in order.
    rest: Vec<NodeId>,
}

fn rgba(c: [u8; 4]) -> Color {
    Color::from_rgba8(c[0], c[1], c[2], c[3])
}

fn block_style() -> taffy::Style {
    taffy::Style {
        display: taffy::Display::Block,
        ..taffy::Style::default()
    }
}

impl BoxTree {
    /// An empty box tree. Elements named `leaf_tag` become leaves. `ui` is for the window's
    /// own interface: boxes are placed on whole pixels, and preformatted inline text stays
    /// on one line with its line breaks shown.
    pub fn new(leaf_tag: Option<&'static str>, ui: bool) -> BoxTree {
        let mut taffy = TaffyTree::new();
        if !ui {
            taffy.disable_rounding();
        }
        BoxTree {
            taffy,
            boxes: Vec::new(),
            free: Vec::new(),
            by_node: HashMap::new(),
            by_text: HashMap::new(),
            viewport: None,
            seen: None,
            leaf_tag,
            ui,
            reuse: HashMap::new(),
            update: 0,
            dirty: true,
            laid_out: None,
            stats: LayoutStats::default(),
            painted: 0,
            regions: None,
            paint_width: 0.0,
            budget: None,
            spent: 0,
            deferred: Vec::new(),
            garbage: Vec::new(),
        }
    }

    /// Let one [`BoxTree::update`] shape at most about `bytes` bytes of inline text (it
    /// finishes the block it is in). What is left is built by the updates that follow;
    /// [`BoxTree::incomplete`] says whether anything is. `None`, the default, builds
    /// everything at once.
    ///
    /// Existing boxes are never dropped to keep to the budget: an update that has to put
    /// new boxes in front of boxes it keeps builds them all.
    pub fn set_budget(&mut self, bytes: Option<usize>) {
        self.budget = bytes;
    }

    /// Whether some of the document has no boxes yet because an update ran out of budget.
    /// The next update continues.
    pub fn incomplete(&self) -> bool {
        !self.deferred.is_empty()
    }

    /// Whether another update has work to do though nothing changes: boxes to build, or
    /// boxes of a replaced document to free.
    pub fn unfinished(&self) -> bool {
        self.incomplete() || !self.garbage.is_empty()
    }

    /// Free some of the boxes of a document that was replaced.
    fn shed(&mut self) {
        let keep = self.garbage.len().saturating_sub(SHED_PER_UPDATE);
        self.stats.boxes_freed += (self.garbage.len() - keep) as u64;
        self.garbage.truncate(keep);
        if self.garbage.is_empty() && self.garbage.capacity() > 0 {
            self.garbage = Vec::new();
        }
    }

    /// How many boxes the last [`BoxTree::paint`] painted: with a visible rectangle, those
    /// in view and the boxes around them.
    pub fn painted(&self) -> u64 {
        self.painted
    }

    fn over_budget(&self) -> bool {
        self.budget.is_some_and(|budget| self.spent >= budget)
    }

    /// The counters since the last call.
    pub fn take_stats(&mut self) -> LayoutStats {
        std::mem::take(&mut self.stats)
    }

    fn get(&self, index: usize) -> &BoxNode {
        self.boxes[index].as_ref().expect("a live box")
    }

    fn get_mut(&mut self, index: usize) -> &mut BoxNode {
        self.boxes[index].as_mut().expect("a live box")
    }

    fn is_leaf(&self, tree: &Tree, node: NodeId) -> bool {
        match self.leaf_tag {
            Some(tag) => tree.element(node).is_some_and(|e| e.local_name() == tag),
            None => false,
        }
    }

    // ----- building ------------------------------------------------------------------------

    fn push(&mut self, node: Option<NodeId>, style: taffy::Style, content: Content) -> usize {
        let index = self.free.pop().unwrap_or(self.boxes.len());
        let taffy_node = self
            .taffy
            .new_leaf_with_context(style, index)
            .expect("taffy");
        if let Content::Children(children) = &content {
            let ids: Vec<taffy::NodeId> = children.iter().map(|c| self.get(*c).taffy).collect();
            self.taffy.set_children(taffy_node, &ids).expect("taffy");
        }
        let built = BoxNode {
            node,
            taffy: taffy_node,
            parent: None,
            content,
            built: self.update,
        };
        if index == self.boxes.len() {
            self.boxes.push(Some(built));
        } else {
            self.boxes[index] = Some(built);
        }
        self.adopt(index);
        if let Some(node) = node {
            self.by_node.insert(node, index);
        }
        self.stats.boxes_built += 1;
        self.dirty = true;
        index
    }

    /// Point the children of box `index`, and the text leaves of its inline content, at it.
    fn adopt(&mut self, index: usize) {
        let (children, texts): (Vec<usize>, Vec<NodeId>) = match &self.get(index).content {
            Content::Children(children) => (children.clone(), Vec::new()),
            Content::Inline(inline) => (
                Vec::new(),
                inline.runs.iter().map(|run| run.text_node).collect(),
            ),
            Content::Leaf | Content::Drawing(_) => (Vec::new(), Vec::new()),
        };
        for child in children {
            self.get_mut(child).parent = Some(index);
        }
        for text in texts {
            self.by_text.insert(text, index);
        }
    }

    /// Drop box `index` and everything below it.
    fn discard(&mut self, index: usize) {
        let Some(removed) = self.boxes[index].take() else {
            return;
        };
        let _ = self.taffy.remove(removed.taffy);
        if let Some(node) = removed.node {
            if self.by_node.get(&node) == Some(&index) {
                self.by_node.remove(&node);
            }
            if !self.deferred.is_empty() {
                self.deferred.retain(|deferred| deferred.element != node);
            }
        }
        match removed.content {
            Content::Children(children) => {
                for child in children {
                    self.discard(child);
                }
            }
            Content::Inline(inline) => {
                for run in &inline.runs {
                    if self.by_text.get(&run.text_node) == Some(&index) {
                        self.by_text.remove(&run.text_node);
                    }
                }
            }
            Content::Leaf | Content::Drawing(_) => {}
        }
        self.free.push(index);
    }

    fn build_element(
        &mut self,
        tree: &Tree,
        styles: &StyleEngine,
        text: &mut Text,
        id: NodeId,
    ) -> usize {
        let layout = styles
            .style(id)
            .map_or_else(block_style, |s| s.layout.clone());
        let content = self.build_content(tree, styles, text, id);
        self.push(Some(id), layout, content)
    }

    /// Build the content of element `id`'s box: its child boxes, its inline text, or nothing
    /// for a leaf.
    fn build_content(
        &mut self,
        tree: &Tree,
        styles: &StyleEngine,
        text: &mut Text,
        id: NodeId,
    ) -> Content {
        if self.is_leaf(tree, id) {
            return Content::Leaf;
        }
        if let Some(drawing) = tree
            .element(id)
            .and_then(|e| Drawing::of_element(e.local_name()))
        {
            return Content::Drawing(drawing);
        }
        let Some(node) = tree.node(id) else {
            return Content::Children(Vec::new());
        };
        let children: Vec<NodeId> = node
            .children()
            .iter()
            .copied()
            .filter(|child| match tree.node(*child).map(|n| n.kind()) {
                Some(NodeKind::Text(_)) => true,
                Some(NodeKind::Element(_)) => styles
                    .style(*child)
                    .is_some_and(|s| s.display != Display::None),
                _ => false,
            })
            .collect();
        if children.is_empty() {
            return Content::Children(Vec::new());
        }
        let inline_level = |child: &NodeId| {
            tree.buffer(*child).is_some()
                || styles
                    .style(*child)
                    .is_some_and(|s| s.display == Display::Inline)
        };
        if children.iter().all(inline_level) {
            return Content::Inline(Box::new(self.inline_box(tree, styles, text, id, children)));
        }
        // Mixed content: runs of inline-level children are wrapped in anonymous boxes.
        let mut out = Vec::new();
        self.build_children(tree, styles, text, id, children, &mut out);
        Content::Children(out)
    }

    /// Build boxes for `children`, displayed children of container `id` in order, onto
    /// `out`. Stops after a block child once the update's budget is spent and notes the
    /// children left over as deferred.
    fn build_children(
        &mut self,
        tree: &Tree,
        styles: &StyleEngine,
        text: &mut Text,
        id: NodeId,
        children: Vec<NodeId>,
        out: &mut Vec<usize>,
    ) {
        let inline_level = |child: &NodeId| {
            tree.buffer(*child).is_some()
                || styles
                    .style(*child)
                    .is_some_and(|s| s.display == Display::Inline)
        };
        let mut pending: Vec<NodeId> = Vec::new();
        let mut children = children.into_iter();
        while let Some(child) = children.next() {
            if inline_level(&child) {
                pending.push(child);
                continue;
            }
            self.flush_anonymous(tree, styles, text, id, &mut pending, out);
            // A child that had a box before the rebuild keeps it: what changed in the
            // child itself is dealt with on its own.
            if let Some(kept) = self.reuse.remove(&child) {
                out.push(kept);
                continue;
            }
            out.push(self.build_element(tree, styles, text, child));
            // Out of budget: the rest waits for the next update, unless boxes that are
            // kept come after it, which would then be out of order.
            if self.over_budget() && children.len() > 0 {
                let kept_follow = !self.reuse.is_empty()
                    && children
                        .as_slice()
                        .iter()
                        .any(|c| self.reuse.contains_key(c));
                if !kept_follow {
                    self.deferred.push(Deferred {
                        element: id,
                        rest: children.collect(),
                    });
                    return;
                }
            }
        }
        self.flush_anonymous(tree, styles, text, id, &mut pending, out);
    }

    /// Go on building where earlier updates stopped, as far as this update's budget goes.
    fn resume(&mut self, tree: &Tree, styles: &StyleEngine, text: &mut Text) {
        if self.deferred.is_empty() {
            return;
        }
        self.reuse.clear();
        let waiting = std::mem::take(&mut self.deferred);
        for Deferred { element, rest } in waiting {
            if self.over_budget() {
                // In order: after what the ones before it left over.
                self.deferred.push(Deferred { element, rest });
                continue;
            }
            let Some(index) = self.by_node.get(&element).copied() else {
                continue;
            };
            if !matches!(self.get(index).content, Content::Children(_)) {
                continue;
            }
            // What has gone or is not displayed any more makes no box.
            let rest: Vec<NodeId> = rest
                .into_iter()
                .filter(|child| match tree.node(*child) {
                    Some(node) if node.parent() != Some(element) => false,
                    Some(node) => match node.kind() {
                        NodeKind::Text(_) => true,
                        NodeKind::Element(_) => styles
                            .style(*child)
                            .is_some_and(|s| s.display != Display::None),
                        _ => false,
                    },
                    None => false,
                })
                .collect();
            let mut more = Vec::new();
            self.build_children(tree, styles, text, element, rest, &mut more);
            if more.is_empty() {
                continue;
            }
            let node = self.get(index).taffy;
            for child in &more {
                let child_node = self.get(*child).taffy;
                self.taffy.add_child(node, child_node).expect("taffy");
                self.get_mut(*child).parent = Some(index);
            }
            if let Content::Children(children) = &mut self.get_mut(index).content {
                children.extend(more);
            }
            self.dirty = true;
        }
    }

    fn flush_anonymous(
        &mut self,
        tree: &Tree,
        styles: &StyleEngine,
        text: &mut Text,
        parent: NodeId,
        pending: &mut Vec<NodeId>,
        out: &mut Vec<usize>,
    ) {
        if pending.is_empty() {
            return;
        }
        let inline = self.inline_box(tree, styles, text, parent, std::mem::take(pending));
        // White space between blocks makes no box.
        if !inline.text.is_empty() {
            out.push(self.push(None, block_style(), Content::Inline(Box::new(inline))));
        }
    }

    /// Flatten inline-level `children` of `parent` into one text with style runs and shape it.
    fn inline_box(
        &mut self,
        tree: &Tree,
        styles: &StyleEngine,
        text: &mut Text,
        parent: NodeId,
        children: Vec<NodeId>,
    ) -> InlineBox {
        let fallback = ComputedStyle::default();
        let parent_style = styles.style(parent).unwrap_or(&fallback);
        let collapse = parent_style.collapse_white_space;
        let one_line = self.ui;
        let mut flat = String::new();
        let mut runs: Vec<Run> = Vec::new();
        let mut run_styles: Vec<&ComputedStyle> = Vec::new();
        let mut last_space = true;
        // (node, the element whose style applies, whether that element is the box itself)
        let mut stack: Vec<(NodeId, NodeId, bool)> =
            children.iter().rev().map(|c| (*c, parent, true)).collect();
        while let Some((id, element, direct)) = stack.pop() {
            let Some(node) = tree.node(id) else {
                continue;
            };
            match node.kind() {
                NodeKind::Text(buffer) => {
                    let style = styles.style(element).unwrap_or(&fallback);
                    let start = flat.len();
                    let mut chars = Vec::new();
                    for (index, c) in buffer.rope().chars().enumerate() {
                        let c = if collapse && c.is_whitespace() {
                            if last_space {
                                continue;
                            }
                            last_space = true;
                            ' '
                        } else {
                            last_space = false;
                            // In the window's interface a line break inside inline text
                            // is shown, not obeyed: its rows are single lines.
                            if c == '\n' && one_line {
                                '\u{23ce}'
                            } else {
                                c
                            }
                        };
                        flat.push(c);
                        chars.resize(flat.len() - start, index as u32);
                    }
                    if flat.len() > start {
                        runs.push(Run {
                            start,
                            end: flat.len(),
                            text_node: id,
                            element,
                            // Text directly in the box does not paint the box's
                            // background again.
                            background: if direct { [0; 4] } else { style.background },
                            chars,
                        });
                        run_styles.push(style);
                    } else {
                        // Keep empty leaves findable, so a later text change reaches this box.
                        runs.push(Run {
                            start,
                            end: start,
                            text_node: id,
                            element,
                            background: [0; 4],
                            chars,
                        });
                        run_styles.push(style);
                    }
                }
                NodeKind::Element(element) => {
                    let visible = styles.style(id).is_some_and(|s| s.display != Display::None);
                    if visible && element.local_name() == "br" {
                        // A forced line break: a character of the text that belongs to no
                        // leaf. White space after it is at the start of a line.
                        if collapse && flat.ends_with(' ') {
                            flat.pop();
                            for run in &mut runs {
                                run.end = run.end.min(flat.len());
                                run.start = run.start.min(flat.len());
                                run.chars.truncate(run.end - run.start);
                            }
                        }
                        flat.push('\n');
                        last_space = true;
                    } else if visible {
                        stack.extend(node.children().iter().rev().map(|c| (*c, id, false)));
                    }
                }
                _ => {}
            }
        }
        if collapse && flat.ends_with(' ') {
            flat.pop();
            for run in &mut runs {
                run.end = run.end.min(flat.len());
                run.start = run.start.min(flat.len());
                run.chars.truncate(run.end - run.start);
            }
        }

        self.stats.inline_shaped += 1;
        self.stats.bytes_shaped += flat.len() as u64;
        self.spent += flat.len();
        let (fonts, layouts) = text.inline_contexts();
        let mut builder = layouts.ranged_builder(fonts, &flat, 1.0, true);
        push_font(&mut builder, parent_style, None);
        builder.push_default(StyleProperty::LineHeight(match parent_style.line_height {
            LineHeight::Normal => parley::LineHeight::MetricsRelative(1.0),
            LineHeight::Number(multiple) => parley::LineHeight::FontSizeRelative(multiple),
            LineHeight::Px(px) => parley::LineHeight::Absolute(px),
        }));
        for (run, style) in runs.iter().zip(&run_styles) {
            if run.start < run.end && run.element != parent {
                push_font(&mut builder, style, Some(run.start..run.end));
            }
        }
        let layout = builder.build(&flat);
        InlineBox {
            parent,
            children,
            text: flat,
            runs,
            layout,
            wrap: parent_style.wrap,
            keep_trailing: !collapse,
            align: parent_style.text_align,
            broken: None,
            fragment: None,
        }
    }

    // ----- updating ------------------------------------------------------------------------

    /// The nearest element at or above `node` that has a box, unless something on the way
    /// up is not displayed.
    fn boxed_ancestor(&self, tree: &Tree, styles: &StyleEngine, node: NodeId) -> Option<usize> {
        let mut current = Some(node);
        while let Some(id) = current {
            if let Some(index) = self.by_node.get(&id) {
                return Some(*index);
            }
            if tree.element(id).is_some()
                && styles.style(id).is_none_or(|s| s.display == Display::None)
            {
                return None;
            }
            current = tree.node(id)?.parent();
        }
        None
    }

    /// Bring the boxes up to date with `tree` and the styles in `styles`, which must have
    /// been updated for the same `root` just before. `restyled` is what that update
    /// restyled; `full` is whether it started over.
    pub fn update(
        &mut self,
        tree: &Tree,
        styles: &StyleEngine,
        root: NodeId,
        full: bool,
        text: &mut Text,
    ) {
        self.update += 1;
        self.spent = 0;
        self.shed();
        let now = tree.change_seq();
        let changes = match self.seen {
            Some((seen_root, seq)) if seen_root == root && !full => tree.changes_since(seq),
            _ => None,
        };
        let Some(changes) = changes else {
            self.rebuild_all(tree, styles, root, text);
            self.seen = Some((root, now));
            return;
        };
        // Boxes whose content must be built again, and inline boxes to shape again.
        let mut rebuild: Vec<usize> = Vec::new();
        let mut reshape: Vec<usize> = Vec::new();
        for change in changes {
            match change {
                TreeChange::Inserted { parent, .. } | TreeChange::Removed { parent, .. } => {
                    rebuild.extend(self.boxed_ancestor(tree, styles, *parent));
                }
                TreeChange::Text { node } => match self.by_text.get(node) {
                    Some(index) => reshape.push(*index),
                    None => {
                        // Text that had no inline box: a leaf's own text (not ours to lay
                        // out), or text in something that is not displayed.
                    }
                },
                TreeChange::Attr { .. } => {}
            }
        }
        for element in styles.restyled() {
            let style = styles.style(*element);
            match (self.by_node.get(element).copied(), style) {
                (Some(index), Some(style)) if style.display == Display::Block => {
                    let node = self.get(index).taffy;
                    self.taffy
                        .set_style(node, style.layout.clone())
                        .expect("taffy");
                    self.dirty = true;
                    // Its own text, and text in anonymous boxes below it, takes its style.
                    match &self.get(index).content {
                        Content::Inline(_) => reshape.push(index),
                        Content::Children(children) => {
                            for child in children {
                                let child_box = self.get(*child);
                                if child_box.node.is_none()
                                    && matches!(child_box.content, Content::Inline(_))
                                {
                                    reshape.push(*child);
                                }
                            }
                        }
                        Content::Leaf | Content::Drawing(_) => {}
                    }
                }
                _ => {
                    // An inline element, an element that gained or lost its box, or one
                    // whose parent must decide again how to lay its children out.
                    let parent = tree.node(*element).and_then(|n| n.parent());
                    let Some(ancestor) = parent.and_then(|p| self.boxed_ancestor(tree, styles, p))
                    else {
                        continue;
                    };
                    let inline = matches!(self.get(ancestor).content, Content::Inline(_));
                    let still_inline = style.is_some_and(|s| s.display == Display::Inline);
                    if inline && still_inline {
                        reshape.push(ancestor);
                    } else {
                        rebuild.push(ancestor);
                    }
                }
            }
        }
        for index in rebuild {
            // A box rebuilt, or dropped, as part of an earlier one needs nothing more.
            if self.boxes[index]
                .as_ref()
                .is_some_and(|b| b.built != self.update)
            {
                self.rebuild_content(tree, styles, text, index);
            }
        }
        for index in reshape {
            if self.boxes[index]
                .as_ref()
                .is_some_and(|b| b.built != self.update)
            {
                self.reshape(tree, styles, text, index);
            }
        }
        self.resume(tree, styles, text);
        self.seen = Some((root, now));
    }

    fn rebuild_all(&mut self, tree: &Tree, styles: &StyleEngine, root: NodeId, text: &mut Text) {
        self.taffy.clear();
        if self.budget.is_some() {
            // Not all at once: see `shed`.
            self.garbage
                .extend(self.boxes.drain(..).filter(Option::is_some));
        } else {
            self.boxes.clear();
        }
        self.free.clear();
        self.by_node.clear();
        self.by_text.clear();
        self.deferred.clear();
        self.reuse.clear();
        self.laid_out = None;
        let displayed = styles
            .style(root)
            .is_some_and(|s| s.display != Display::None);
        let children = if displayed {
            vec![self.build_element(tree, styles, text, root)]
        } else {
            Vec::new()
        };
        // The viewport: a block that `layout` gives the document's size, so that the root
        // element fills the width and percentage heights resolve.
        self.viewport = Some(self.push(None, block_style(), Content::Children(children)));
    }

    /// Build the content of box `index` again from its element.
    fn rebuild_content(
        &mut self,
        tree: &Tree,
        styles: &StyleEngine,
        text: &mut Text,
        index: usize,
    ) {
        let Some(element) = self.get(index).node else {
            return;
        };
        let old = std::mem::replace(&mut self.get_mut(index).content, Content::Leaf);
        // Its children are all looked at again; what was left of them to do is void.
        self.deferred.retain(|deferred| deferred.element != element);
        // The boxes of child elements are offered for reuse, so that adding or removing one
        // child does not rebuild its siblings. Anonymous boxes are made again.
        self.reuse.clear();
        match old {
            Content::Children(children) => {
                for child in children {
                    match self.get(child).node {
                        Some(node) => {
                            self.reuse.insert(node, child);
                        }
                        None => self.discard(child),
                    }
                }
            }
            Content::Inline(inline) => {
                for run in &inline.runs {
                    self.by_text.remove(&run.text_node);
                }
            }
            Content::Leaf | Content::Drawing(_) => {}
        }
        let content = self.build_content(tree, styles, text, element);
        let unused: Vec<usize> = self.reuse.drain().map(|(_, kept)| kept).collect();
        for kept in unused {
            self.discard(kept);
        }
        let ids: Vec<taffy::NodeId> = match &content {
            Content::Children(children) => children.iter().map(|c| self.get(*c).taffy).collect(),
            _ => Vec::new(),
        };
        let node = self.get(index).taffy;
        self.taffy.set_children(node, &ids).expect("taffy");
        self.taffy.mark_dirty(node).expect("taffy");
        let update = self.update;
        let this = self.get_mut(index);
        this.content = content;
        this.built = update;
        self.adopt(index);
        self.stats.boxes_built += 1;
        self.dirty = true;
    }

    /// Shape the text of inline box `index` again, in place.
    fn reshape(&mut self, tree: &Tree, styles: &StyleEngine, text: &mut Text, index: usize) {
        let Content::Inline(old) = &self.get(index).content else {
            return;
        };
        let (parent, children) = (old.parent, old.children.clone());
        let texts: Vec<NodeId> = old.runs.iter().map(|run| run.text_node).collect();
        for text_node in texts {
            self.by_text.remove(&text_node);
        }
        let inline = self.inline_box(tree, styles, text, parent, children);
        let node = self.get(index).taffy;
        self.taffy.mark_dirty(node).expect("taffy");
        let update = self.update;
        let this = self.get_mut(index);
        this.content = Content::Inline(Box::new(inline));
        this.built = update;
        self.adopt(index);
        self.stats.boxes_built += 1;
        self.dirty = true;
    }

    /// Note that the size leaf `node` asks for may have changed, so it is measured again.
    pub fn leaf_changed(&mut self, node: NodeId) {
        if let Some(index) = self.by_node.get(&node) {
            let taffy_node = self.get(*index).taffy;
            self.taffy.mark_dirty(taffy_node).expect("taffy");
            self.dirty = true;
        }
    }

    // ----- layout --------------------------------------------------------------------------

    /// Lay the document out `width` wide and, if given, `height` high; without a height it
    /// is as high as its content. `leaf` gives the content size of a leaf box from what is
    /// known and available. Returns whether a pass ran: nothing happens when nothing changed
    /// since the last one.
    pub fn layout(
        &mut self,
        width: f32,
        height: Option<f32>,
        leaf: &mut dyn FnMut(NodeId, Size<Option<f32>>, Size<AvailableSpace>) -> Size<f32>,
    ) -> bool {
        let Some(viewport) = self.viewport else {
            return false;
        };
        if !self.dirty && self.laid_out == Some((width, height)) {
            return false;
        }
        let BoxTree {
            taffy,
            boxes,
            stats,
            ..
        } = self;
        let root = boxes[viewport].as_ref().expect("viewport").taffy;
        if self.laid_out != Some((width, height)) {
            let mut style = block_style();
            style.size = Size {
                width: taffy::Dimension::length(width),
                height: height.map_or(taffy::Dimension::auto(), taffy::Dimension::length),
            };
            taffy.set_style(root, style).expect("taffy");
        }
        taffy
            .compute_layout_with_measure(
                root,
                Size {
                    width: AvailableSpace::Definite(width),
                    height: height.map_or(AvailableSpace::MaxContent, AvailableSpace::Definite),
                },
                |inputs, _node, context, style| {
                    let Some(this) = context.and_then(|index| boxes[*index].as_mut()) else {
                        return taffy::compute_leaf_layout(
                            inputs,
                            style,
                            |_, _| 0.0,
                            |_, _| Size::ZERO,
                        );
                    };
                    taffy::compute_leaf_layout(
                        inputs,
                        style,
                        |_, _| 0.0,
                        |known, available| match &mut this.content {
                            Content::Children(_) | Content::Drawing(_) => Size::ZERO,
                            Content::Leaf => {
                                stats.measured += 1;
                                match this.node {
                                    Some(node) => leaf(node, known, available),
                                    None => Size::ZERO,
                                }
                            }
                            Content::Inline(inline) => {
                                stats.measured += 1;
                                let max = known.width.or(match available.width {
                                    AvailableSpace::Definite(w) => Some(w),
                                    AvailableSpace::MinContent => Some(0.0),
                                    AvailableSpace::MaxContent => None,
                                });
                                inline.break_at(max);
                                Size {
                                    width: inline.width().ceil(),
                                    height: inline.layout.height(),
                                }
                            }
                        },
                    )
                },
            )
            .expect("layout");
        // Break every inline box at its final content width, for painting and hit testing.
        for this in boxes.iter_mut().flatten() {
            let l = *taffy.layout(this.taffy).expect("layout");
            if let Content::Inline(inline) = &mut this.content {
                let content_w = l.size.width
                    - l.padding.left
                    - l.padding.right
                    - l.border.left
                    - l.border.right;
                inline.break_at(Some(content_w.max(0.0)));
            }
        }
        stats.layouts += 1;
        self.dirty = false;
        self.laid_out = Some((width, height));
        true
    }

    fn taffy_layout(&self, index: usize) -> &taffy::Layout {
        self.taffy.layout(self.get(index).taffy).expect("layout")
    }

    /// Position of box `index` in the document.
    fn origin(&self, index: usize) -> (f32, f32) {
        let mut at = (0.0, 0.0);
        let mut current = Some(index);
        while let Some(i) = current {
            let l = self.taffy_layout(i);
            at.0 += l.location.x;
            at.1 += l.location.y;
            current = self.get(i).parent;
        }
        at
    }

    /// The height of the document's content.
    pub fn content_height(&self) -> f32 {
        self.viewport
            .map_or(0.0, |v| self.taffy_layout(v).size.height)
    }

    // ----- geometry queries ----------------------------------------------------------------

    /// The border box of element `node` in document coordinates.
    pub fn rect_of(&self, node: NodeId) -> Option<Rect> {
        let index = *self.by_node.get(&node)?;
        let (x, y) = self.origin(index);
        let l = self.taffy_layout(index);
        Some(Rect::new(
            f64::from(x),
            f64::from(y),
            f64::from(x + l.size.width),
            f64::from(y + l.size.height),
        ))
    }

    /// The content box of element `node` in document coordinates.
    pub fn content_rect_of(&self, node: NodeId) -> Option<Rect> {
        let index = *self.by_node.get(&node)?;
        let (x, y) = self.origin(index);
        Some(content_rect(self.taffy_layout(index), x, y))
    }

    fn content_origin(&self, index: usize) -> (f64, f64) {
        let (x, y) = self.origin(index);
        let l = self.taffy_layout(index);
        (
            f64::from(x + l.border.left + l.padding.left),
            f64::from(y + l.border.top + l.padding.top),
        )
    }

    /// The rectangles of an inline element: one per line fragment of each of its runs.
    pub fn inline_rects(&self, element: NodeId) -> Vec<Rect> {
        let mut out = Vec::new();
        for (index, this) in self.boxes.iter().enumerate() {
            let Some(BoxNode {
                content: Content::Inline(inline),
                ..
            }) = this
            else {
                continue;
            };
            let (cx, cy) = self.content_origin(index);
            for run in inline.runs.iter().filter(|r| r.element == element) {
                for r in inline.range_rects(run.start, run.end) {
                    out.push(Rect::new(cx + r.x0, cy + r.y0, cx + r.x1, cy + r.y1));
                }
            }
        }
        out
    }

    /// Node and offset to rectangle: where the caret stands before character `offset` of
    /// text leaf `text_node`, in document coordinates. One pixel wide.
    pub fn caret_rect(&self, text_node: NodeId, offset: usize) -> Option<Rect> {
        let index = *self.by_text.get(&text_node)?;
        let Content::Inline(inline) = &self.get(index).content else {
            return None;
        };
        let run = inline.runs.iter().find(|r| r.text_node == text_node)?;
        let within = run
            .chars
            .iter()
            .position(|c| *c as usize >= offset)
            .unwrap_or(run.chars.len());
        let cursor =
            Cursor::from_byte_index(&inline.layout, run.start + within, Affinity::Downstream);
        let r = cursor.geometry(&inline.layout, 1.0);
        let (cx, cy) = self.content_origin(index);
        Some(Rect::new(cx + r.x0, cy + r.y0, cx + r.x1, cy + r.y1))
    }

    /// The rectangles covering characters `start..end` of text leaf `text_node`, one per
    /// line fragment, in document coordinates. Empty if the leaf is not laid out or the
    /// range holds nothing that is drawn.
    pub fn text_range_rects(&self, text_node: NodeId, start: usize, end: usize) -> Vec<Rect> {
        let Some(index) = self.by_text.get(&text_node).copied() else {
            return Vec::new();
        };
        let Content::Inline(inline) = &self.get(index).content else {
            return Vec::new();
        };
        let Some(run) = inline.runs.iter().find(|r| r.text_node == text_node) else {
            return Vec::new();
        };
        let byte = |offset: usize| {
            run.start
                + run
                    .chars
                    .iter()
                    .position(|c| *c as usize >= offset)
                    .unwrap_or(run.chars.len())
        };
        let (from, to) = (byte(start), byte(end));
        if from >= to {
            return Vec::new();
        }
        let (cx, cy) = self.content_origin(index);
        inline
            .range_rects(from, to)
            .into_iter()
            .map(|r| Rect::new(cx + r.x0, cy + r.y0, cx + r.x1, cy + r.y1))
            .collect()
    }

    /// Point to node and text offset. The point is in document coordinates.
    pub fn hit(&self, x: f32, y: f32) -> Option<BoxHit> {
        self.hit_box(self.viewport?, x, y, None)
    }

    fn hit_box(&self, index: usize, x: f32, y: f32, parent: Option<NodeId>) -> Option<BoxHit> {
        let this = self.get(index);
        let l = self.taffy_layout(index);
        let (lx, ly) = (x - l.location.x, y - l.location.y);
        if lx < 0.0 || ly < 0.0 || lx >= l.size.width || ly >= l.size.height {
            return None;
        }
        let element = this.node.or(parent);
        let content = (
            lx - l.border.left - l.padding.left,
            ly - l.border.top - l.padding.top,
        );
        match &this.content {
            Content::Children(children) => children
                .iter()
                .rev()
                .find_map(|c| self.hit_box(*c, lx, ly, element))
                .or(element.map(|element| BoxHit {
                    element,
                    text: None,
                    leaf: false,
                    local: (lx, ly),
                })),
            Content::Drawing(_) => element.map(|element| BoxHit {
                element,
                text: None,
                leaf: false,
                local: (lx, ly),
            }),
            Content::Leaf => Some(BoxHit {
                element: element?,
                text: None,
                leaf: true,
                local: content,
            }),
            Content::Inline(inline) => {
                let byte = Cursor::from_point(&inline.layout, content.0, content.1).index();
                let run = inline
                    .runs
                    .iter()
                    .find(|r| byte >= r.start && byte < r.end)
                    .or(inline.runs.iter().rev().find(|r| r.start < r.end))
                    .or(inline.runs.last());
                Some(match run {
                    Some(run) => {
                        let within = byte.saturating_sub(run.start);
                        let offset = match run.chars.get(within) {
                            Some(c) => *c as usize,
                            // Past the run's last byte: after its last character.
                            None => run.chars.last().map_or(0, |c| *c as usize + 1),
                        };
                        BoxHit {
                            element: run.element,
                            text: Some((run.text_node, offset)),
                            leaf: false,
                            local: (lx, ly),
                        }
                    }
                    None => BoxHit {
                        element: element?,
                        text: None,
                        leaf: false,
                        local: (lx, ly),
                    },
                })
            }
        }
    }

    // ----- painting ------------------------------------------------------------------------

    /// Paint into `scene` with the document's corner at `origin`. `leaf` is called for each
    /// leaf box with its element and its content box in scene coordinates, and says whether
    /// it kept the regions of what it painted itself ([`BoxTree::record_regions`]). With `visible`,
    /// a rectangle in scene coordinates, boxes that lie outside it with everything in them
    /// are skipped.
    pub fn paint(
        &mut self,
        styles: &StyleEngine,
        scene: &mut Scene,
        origin: (f64, f64),
        visible: Option<Rect>,
        leaf: &mut dyn FnMut(NodeId, Rect, &mut Scene) -> bool,
    ) {
        self.painted = 0;
        if let Some(regions) = &mut self.regions {
            regions.clear();
        }
        if let Some(viewport) = self.viewport {
            let l = *self.taffy_layout(viewport);
            self.paint_width = origin.0 + f64::from(l.size.width);
            self.paint_box(styles, viewport, origin, visible, scene, leaf);
        }
    }

    /// Keep, from each paint on, the parts of the scene each box encoded
    /// ([`BoxTree::regions`]): for finding what changed between frames (EN-0022).
    pub fn record_regions(&mut self) {
        self.regions.get_or_insert_with(Vec::new);
    }

    /// The parts of the scene the last paint encoded, box by box, if they are kept.
    pub fn regions(&self) -> &[PaintRegion] {
        self.regions.as_deref().unwrap_or(&[])
    }

    fn paint_box(
        &mut self,
        styles: &StyleEngine,
        index: usize,
        parent_origin: (f64, f64),
        visible: Option<Rect>,
        scene: &mut Scene,
        leaf: &mut dyn FnMut(NodeId, Rect, &mut Scene) -> bool,
    ) {
        let l = *self.taffy_layout(index);
        let node = self.get(index).node;
        let (x, y) = (
            parent_origin.0 + f64::from(l.location.x),
            parent_origin.1 + f64::from(l.location.y),
        );
        let (w, h) = (f64::from(l.size.width), f64::from(l.size.height));
        let frame = Rect::new(x, y, x + w, y + h);
        // Out of view, and nothing of its content sticks out of it: nothing to paint.
        let contained = l.scroll_width() <= 0.5 && l.scroll_height() <= 0.5;
        if let Some(visible) = visible {
            let outside = frame.x1 < visible.x0
                || frame.x0 > visible.x1
                || frame.y1 < visible.y0
                || frame.y0 > visible.y1;
            if outside && contained {
                return;
            }
        }
        self.painted += 1;
        let style = node.and_then(|n| styles.style(n));
        let start = self.regions.is_some().then(|| Mark::of(scene));
        let mut reach = frame;
        if let Some(style) = style {
            let radius = f64::from(style.border_radius);
            if let Some(shadow) = style
                .shadow
                .filter(|s| s.color[3] > 0 && w > 0.0 && h > 0.0)
            {
                // One blurred rectangle under the box (a theme's floating panels, decision
                // 0033): vello draws it as an analytic shape, no blur pass.
                let spread = f64::from(shadow.spread);
                let under = Rect::new(
                    x + f64::from(shadow.x) - spread,
                    y + f64::from(shadow.y) - spread,
                    x + w + f64::from(shadow.x) + spread,
                    y + h + f64::from(shadow.y) + spread,
                );
                scene.draw_blurred_rounded_rect(
                    Affine::IDENTITY,
                    under,
                    rgba(shadow.color),
                    radius,
                    f64::from(shadow.blur / 2.0).max(0.5),
                );
                reach = reach.union(under.inflate(f64::from(shadow.blur), f64::from(shadow.blur)));
            }
            if style.background[3] > 0 && w > 0.0 && h > 0.0 {
                let color = rgba(style.background);
                if radius > 0.0 {
                    let shape = RoundedRect::from_rect(frame, radius);
                    scene.fill(Fill::NonZero, Affine::IDENTITY, color, None, &shape);
                } else {
                    scene.fill(Fill::NonZero, Affine::IDENTITY, color, None, &frame);
                }
            }
            // Borders as four bars: top and bottom across the full width.
            let b = l.border;
            let bars = [
                (b.top, Rect::new(x, y, x + w, y + f64::from(b.top))),
                (
                    b.right,
                    Rect::new(x + w - f64::from(b.right), y, x + w, y + h),
                ),
                (
                    b.bottom,
                    Rect::new(x, y + h - f64::from(b.bottom), x + w, y + h),
                ),
                (b.left, Rect::new(x, y, x + f64::from(b.left), y + h)),
            ];
            for ((width, bar), color) in bars.into_iter().zip(style.border_color) {
                if width > 0.0 && color[3] > 0 {
                    scene.fill(Fill::NonZero, Affine::IDENTITY, rgba(color), None, &bar);
                }
            }
        }
        // Clip only when something actually sticks out: a clip layer is not free. A child
        // can stick out at the start too (a flex line packed to its end that overflows, as
        // the mode line's breadcrumbs do), which the scroll size does not count.
        let starts_before = match &self.get(index).content {
            Content::Children(children) => children
                .iter()
                .any(|child| self.taffy_layout(*child).location.x < -0.5),
            _ => false,
        };
        let overflows = l.scroll_width() > 0.5 || l.scroll_height() > 0.5 || starts_before;
        let clip = style.is_some_and(|s| s.clip) && overflows;
        if clip {
            scene.push_clip_layer(Fill::NonZero, Affine::IDENTITY, &frame);
        }
        // What a box's content can reach: its box, and what sticks out of it unless it is
        // clipped there.
        let content_reach = if clip || !overflows {
            frame
        } else {
            Rect::new(
                x + f64::from(l.location.x.min(0.0)) - w,
                y,
                x + f64::from(l.scroll_width()) + w * 2.0,
                y + h + f64::from(l.scroll_height()),
            )
        };
        if let (Some(start), Some(_)) = (start, &self.regions) {
            let end = Mark::of(scene);
            if end != start {
                let mut hash = hash_between(scene, start, end);
                if clip {
                    hash ^= 0x9e37_79b9_7f4a_7c15;
                }
                self.regions.as_mut().expect("checked").push(PaintRegion {
                    key: RegionKey::Decoration(node, index),
                    rect: reach,
                    hash,
                });
            }
        }
        let content_start = self.regions.is_some().then(|| Mark::of(scene));
        let content = Rect::new(
            x + f64::from(l.border.left + l.padding.left),
            y + f64::from(l.border.top + l.padding.top),
            x + w - f64::from(l.border.right + l.padding.right),
            y + h - f64::from(l.border.bottom + l.padding.bottom),
        );
        let paint_width = self.paint_width;
        let (children, content_rect): (Vec<usize>, Option<Rect>) =
            match &mut self.get_mut(index).content {
                Content::Children(children) => (children.clone(), None),
                Content::Drawing(drawing) => {
                    if let Some(style) = style {
                        drawing.paint(content, rgba(style.color), scene);
                    }
                    (Vec::new(), Some(frame))
                }
                Content::Leaf => {
                    let own = node.is_some_and(|node| leaf(node, content, scene));
                    // A leaf's lines can run past its box sideways (a long line, a wavy
                    // underline under it), and a cursor's glow a little past its rows.
                    let reach = Rect::new(0.0, frame.y0 - 8.0, paint_width, frame.y1 + 8.0);
                    (Vec::new(), (!own).then_some(reach))
                }
                Content::Inline(inline) => {
                    inline.paint(Affine::translate((content.x0, content.y0)), scene);
                    (Vec::new(), Some(content_reach))
                }
            };
        if let (Some(start), Some(rect)) = (content_start, content_rect) {
            let end = Mark::of(scene);
            if end != start {
                let hash = hash_between(scene, start, end);
                if let Some(regions) = &mut self.regions {
                    regions.push(PaintRegion {
                        key: RegionKey::Content(node, index),
                        rect,
                        hash,
                    });
                }
            }
        }
        for child in children {
            self.paint_box(styles, child, (x, y), visible, scene, leaf);
        }
        if clip {
            scene.pop_layer();
        }
    }
}

/// The content box of a laid-out box whose border box is at (`x`, `y`).
fn content_rect(l: &taffy::Layout, x: f32, y: f32) -> Rect {
    Rect::new(
        f64::from(x + l.border.left + l.padding.left),
        f64::from(y + l.border.top + l.padding.top),
        f64::from(x + l.size.width - l.border.right - l.padding.right),
        f64::from(y + l.size.height - l.border.bottom - l.padding.bottom),
    )
}

/// Push the font and colour properties of `style`, as defaults or for a range.
fn push_font(
    builder: &mut parley::RangedBuilder<'_, Brush>,
    style: &ComputedStyle,
    range: Option<std::ops::Range<usize>>,
) {
    let mut properties: Vec<StyleProperty<'_, Brush>> = vec![
        StyleProperty::FontSize(style.font_size),
        StyleProperty::Brush(Brush { color: style.color }),
        StyleProperty::FontWeight(FontWeight::new(style.font_weight)),
        StyleProperty::FontStyle(if style.italic {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        }),
        StyleProperty::Underline(style.underline),
    ];
    if !style.font_family.is_empty() {
        properties.push(StyleProperty::FontFamily(FontFamily::Source(Cow::Owned(
            style.font_family.clone(),
        ))));
    }
    for property in properties {
        match &range {
            Some(range) => builder.push(property, range.clone()),
            None => builder.push_default(property),
        }
    }
}

impl InlineBox {
    fn break_at(&mut self, max: Option<f32>) {
        let max = if self.wrap { max } else { None };
        if self.broken == Some(max) {
            return;
        }
        let alignment = match self.align {
            TextAlign::Start => Alignment::Start,
            TextAlign::Center => Alignment::Center,
            TextAlign::End => Alignment::End,
        };
        self.layout
            .set_alignment(alignment, AlignmentOptions::default());
        self.layout.break_all_lines(max);
        self.broken = Some(max);
        self.fragment = None;
    }

    fn width(&self) -> f32 {
        if self.keep_trailing {
            self.layout.full_width()
        } else {
            self.layout.width()
        }
    }

    /// The rectangles covering bytes `start..end`, one per line, in content coordinates.
    fn range_rects(&self, start: usize, end: usize) -> Vec<Rect> {
        let selection = Selection::new(
            Cursor::from_byte_index(&self.layout, start, Affinity::Downstream),
            Cursor::from_byte_index(&self.layout, end, Affinity::Upstream),
        );
        selection
            .geometry(&self.layout)
            .into_iter()
            .map(|(r, _)| Rect::new(r.x0, r.y0, r.x1, r.y1))
            .collect()
    }

    fn paint(&mut self, transform: Affine, scene: &mut Scene) {
        if self.fragment.is_none() {
            let mut fragment = Scene::new();
            self.encode(&mut fragment);
            self.fragment = Some(fragment);
        }
        if let Some(fragment) = &self.fragment {
            crate::text::append(scene, fragment, transform);
        }
    }

    fn encode(&self, scene: &mut Scene) {
        // Backgrounds of inline elements, one rectangle per line fragment.
        for run in self
            .runs
            .iter()
            .filter(|r| r.background[3] > 0 && r.start < r.end)
        {
            for rect in self.range_rects(run.start, run.end) {
                let color = rgba(run.background);
                scene.fill(Fill::NonZero, Affine::IDENTITY, color, None, &rect);
            }
        }
        let mut coords: Vec<vello::NormalizedCoord> = Vec::new();
        for line in self.layout.lines() {
            for item in line.items() {
                let PositionedLayoutItem::GlyphRun(glyph_run) = item else {
                    continue;
                };
                let run = glyph_run.run();
                let style = glyph_run.style();
                coords.clear();
                coords.extend(run.normalized_coords().iter().map(|c| c.to_bits()));
                // Baselines on whole pixels keep hinted text crisp.
                let baseline = glyph_run.baseline().round();
                let mut x = glyph_run.offset();
                scene
                    .draw_glyphs(run.font())
                    .font_size(run.font_size())
                    .hint(true)
                    .normalized_coords(&coords)
                    .brush(rgba(style.brush.color))
                    .draw(
                        Fill::NonZero,
                        glyph_run.glyphs().map(|glyph| {
                            let positioned = Glyph {
                                id: glyph.id,
                                x: x + glyph.x,
                                y: baseline + glyph.y,
                            };
                            x += glyph.advance;
                            positioned
                        }),
                    );
                if let Some(underline) = &style.underline {
                    let metrics = run.font_metrics();
                    let offset = underline.offset.unwrap_or(metrics.underline_offset);
                    let size = underline.size.unwrap_or(metrics.underline_size);
                    let top = f64::from(baseline - offset);
                    let rect = Rect::new(
                        f64::from(glyph_run.offset()),
                        top,
                        f64::from(glyph_run.offset() + glyph_run.advance()),
                        top + f64::from(size.max(1.0)),
                    );
                    let color = rgba(underline.brush.color);
                    scene.fill(Fill::NonZero, Affine::IDENTITY, color, None, &rect);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
