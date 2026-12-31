//! Documents of the editor's tree shown in the window.
//!
//! A document here is a subtree of elements and text leaves in the content tree that brings
//! its own stylesheets: a page (`browse-url`, `view-html`). It goes through the same
//! pipeline as the window's own interface (one [`StyleEngine`], one [`BoxTree`], the same
//! painter), rooted at the document's top element and laid out in the box of the window's
//! view. It is as high as its content and scrolls.
//!
//! A page is laid out once per editor window that shows it ([`Documents`] keeps a view per
//! window id), so two windows on one page have their own widths and scroll offsets.
//!
//! A window's point is drawn as a cursor in the page: the editor says which leaf and
//! offset it stands for ([`Editor::position_at`]) and the box tree says where that is.
//! When point moves, the view scrolls to keep it visible. When the view is scrolled, point
//! may be left outside it; [`Documents::take_drag`] then names the place in view that the
//! engine moves point to.
//!
//! A large document is not laid out in one frame. Its box tree has a budget
//! ([`PAGE_BUDGET`]): each frame shapes that much more of the text, from the top, and shows
//! what there is so far; [`Documents::incomplete`] asks for the next frame. A cursor in a
//! part that has no boxes yet is brought into view when it has. Only the boxes in view are
//! painted.
//!
//! Lengths in a document are CSS pixels; the display scale factor is applied when painting.

use std::collections::HashMap;

use edom_core::{BufferId, Editor, NodeId, Role, Tree, WindowId};
use edom_style::{taffy, Origin, StyleEngine};
use vello::kurbo::{Affine, Rect, Stroke};
use vello::peniko::Fill;
use vello::Scene;

use crate::boxes::{BoxHit, BoxTree, LayoutStats};
use crate::leaf::{CursorShape, LeafColors};
use crate::text::Text;

/// How many bytes of a page's text one frame shapes. Shaping costs about a quarter of a
/// microsecond a byte, so this is about a millisecond of a frame.
pub(crate) const PAGE_BUDGET: usize = 4096;

/// Defaults for HTML elements. Stylo ships no user-agent sheet.
pub(crate) const HTML_CSS: &str = include_str!("html.css");

struct DocumentView {
    root: NodeId,
    styles: StyleEngine,
    /// What the stylesheets in `styles` were read for ([`edom_core::Page::style_revision`]).
    style_key: (u64, u64, u64),
    boxes: BoxTree,
    /// Vertical scroll in CSS pixels.
    scroll_y: f32,
    scale: f32,
    /// The viewport in CSS pixels.
    viewport: (f32, f32),
    fragment: Scene,
    /// Point of the window when the document was last prepared.
    last_point: Option<usize>,
    /// Point moved to a part of the document that had no boxes yet: the view follows it
    /// there once it has.
    reveal: bool,
    /// Where the cursor is, in document coordinates: the box of the character at point.
    cursor: Option<Rect>,
    /// The selection, one rectangle per line fragment.
    selection: Vec<Rect>,
    /// The link the cursor is in, one rectangle per line fragment.
    ring: Vec<Rect>,
    /// Whether the view was prepared for the frame being built.
    shown: bool,
    /// The scroll offset whose first text the core was last told
    /// ([`Documents::take_starts`]).
    told: Option<f32>,
}

/// The document views of the window: one per editor window that shows a rendered page, so
/// that the same page in two windows is laid out for each window's width and scrolled
/// independently. A view is kept while its window exists, also when its workspace is not
/// the one shown, so the page is where it was left on return.
#[derive(Default)]
pub(crate) struct Documents {
    views: HashMap<WindowId, DocumentView>,
    /// Where point should go because the view was scrolled away from it.
    drag: Option<(WindowId, NodeId, usize)>,
    /// What preparing documents has cost since the counters were taken.
    stats: LayoutStats,
    painted: u64,
    /// The theme's colours for documents that bring no stylesheet, if it has any, and a
    /// number that changes when they do.
    theme_sheet: Option<String>,
    theme_serial: u64,
}

/// What painting a document reports, in frame pixels and not clipped.
#[derive(Default)]
pub(crate) struct DocumentDrawn {
    pub cursor: Option<Rect>,
    pub selection: Vec<Rect>,
}

/// One window's view of a page, for [`Documents::prepare`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct PageRequest {
    pub window: WindowId,
    pub buffer: BufferId,
    /// The top element of the page in the editor's tree.
    pub root: NodeId,
    /// The box the page is shown in, in frame pixels.
    pub area: Rect,
    pub scale: f32,
    /// Lines a command asked to scroll by, of `line_h` frame pixels each.
    pub lines: i64,
    pub line_h: f32,
    /// The window's point, an offset in the buffer's text.
    pub point: usize,
    /// Whether this is the selected window: it shows the focused link.
    pub selected: bool,
}

/// The author stylesheets of the document at `root`, in document order: the text of every
/// `style` element, and of every `link rel=stylesheet` whose sheet has been fetched (the
/// core hangs the sheet's text under the link).
fn author_sheets(tree: &Tree, root: NodeId) -> Vec<String> {
    tree.descendants(root)
        .into_iter()
        .filter(|node| {
            tree.element(*node).is_some_and(|e| match e.local_name() {
                "style" => true,
                "link" => e.attr("rel").is_some_and(|rel| {
                    rel.split_ascii_whitespace()
                        .any(|word| word.eq_ignore_ascii_case("stylesheet"))
                }),
                _ => false,
            })
        })
        .map(|node| tree.text_content(node))
        .filter(|css| !css.is_empty())
        .collect()
}

/// The styles of the document at `root`: the defaults for HTML, then `theme` (the theme's
/// colours for documents, [`Documents::set_theme_sheet`]) when the document brings no
/// stylesheet of its own, then the document's sheets. A page that styles itself keeps its
/// colours, as a browser keeps them; one that does not (the reader's article, plain HTML)
/// takes the theme's, so that a dark theme does not show it black on white.
fn styles_for(tree: &Tree, root: NodeId, viewport: (f32, f32), theme: Option<&str>) -> StyleEngine {
    let mut styles = StyleEngine::new(viewport.0, viewport.1);
    styles.add_stylesheet(HTML_CSS, Origin::UserAgent);
    let sheets = author_sheets(tree, root);
    if let Some(theme) = theme.filter(|_| sheets.is_empty()) {
        styles.add_stylesheet(theme, Origin::UserAgent);
    }
    for css in sheets {
        styles.add_stylesheet(&css, Origin::Author);
    }
    styles
}

impl Documents {
    /// Set the theme's sheet for documents without stylesheets of their own: `None` for the
    /// defaults of HTML (black on white). The documents in view are styled again.
    pub fn set_theme_sheet(&mut self, sheet: Option<String>) {
        if sheet != self.theme_sheet {
            self.theme_sheet = sheet;
            self.theme_serial += 1;
        }
    }

    /// Forget every view; the theme's sheet is kept.
    pub fn reset(&mut self) {
        *self = Documents {
            theme_sheet: self.theme_sheet.take(),
            theme_serial: self.theme_serial,
            ..Documents::default()
        };
    }

    /// Whether a document in view is still being laid out: the last frame showed what
    /// there was of it, and the next one will show more.
    pub fn incomplete(&self) -> bool {
        // A document that is not in view is not worked on, and asks for no frame.
        self.views
            .values()
            .any(|view| view.shown && view.boxes.unfinished())
    }

    /// A frame begins. Until [`Documents::prepare`] is called for it no document is in view.
    pub fn begin_frame(&mut self) {
        for view in self.views.values_mut() {
            view.shown = false;
        }
    }

    /// Drop the views of windows that `keep` does not want any more.
    pub fn retain(&mut self, mut keep: impl FnMut(WindowId) -> bool) {
        if !self.views.is_empty() {
            self.views.retain(|window, _| keep(*window));
        }
    }

    /// The layout counters since the last call.
    pub fn take_stats(&mut self) -> LayoutStats {
        std::mem::take(&mut self.stats)
    }

    /// How many boxes were painted since the last call.
    pub fn take_painted(&mut self) -> u64 {
        std::mem::take(&mut self.painted)
    }

    /// Where point should be moved to, if scrolling left it outside the view: the window,
    /// a text leaf and an offset in it. The engine applies it and draws again.
    pub fn take_drag(&mut self) -> Option<(WindowId, NodeId, usize)> {
        self.drag.take()
    }

    /// For each view in the frame whose scroll offset changed since the last call: the
    /// first text in view, a leaf and an offset in it. The engine tells the core
    /// ([`Editor::set_window_start`]).
    pub fn take_starts(&mut self) -> Vec<(WindowId, NodeId, usize)> {
        let mut starts = Vec::new();
        for (window, view) in &mut self.views {
            if !view.shown || view.told == Some(view.scroll_y) {
                continue;
            }
            // The first text may lie a little below the top edge and in from the side (a
            // margin, an image).
            let width = view.viewport.0;
            let top = (0..8).find_map(|step| {
                let y = view.scroll_y + 2.0 + step as f32 * 6.0;
                [12.0, width * 0.25, width * 0.5]
                    .into_iter()
                    .find_map(|x| view.boxes.hit(x, y).and_then(|hit| hit.text))
            });
            if let Some((node, offset)) = top {
                view.told = Some(view.scroll_y);
                starts.push((*window, node, offset));
            } else if !view.boxes.unfinished() {
                view.told = Some(view.scroll_y);
            }
        }
        starts
    }

    /// Style and lay out the rendered form of a buffer for one window; scroll it by the
    /// lines asked for, or else keep the window's point in view if it moved. Returns how
    /// many elements were restyled.
    pub fn prepare(&mut self, editor: &Editor, request: &PageRequest, text: &mut Text) -> u64 {
        let PageRequest {
            window,
            buffer,
            root,
            area,
            scale,
            lines,
            line_h,
            point,
            selected,
        } = *request;
        let tree = editor.tree();
        let viewport = (area.width() as f32 / scale, area.height() as f32 / scale);
        let (sheets, fetched) = editor
            .page(buffer)
            .map(edom_core::Page::style_revision)
            .unwrap_or_default();
        let style_key = (sheets, fetched, self.theme_serial);
        let theme = self.theme_sheet.as_deref();
        match self.views.get_mut(&window) {
            Some(view) if view.root == root => {
                if view.style_key != style_key {
                    // A stylesheet arrived: read the sheets again. A new style engine
                    // restyles everything, which rebuilds the boxes; the scroll stays.
                    view.styles = styles_for(tree, root, viewport, theme);
                    view.style_key = style_key;
                }
            }
            _ => {
                // The box tree is kept: it frees the boxes of the document it showed a
                // few at a time while it builds this one's.
                let boxes = self.views.remove(&window).map_or_else(
                    || {
                        let mut boxes = BoxTree::new(None, false);
                        boxes.set_budget(Some(PAGE_BUDGET));
                        boxes
                    },
                    |old| old.boxes,
                );
                self.views.insert(
                    window,
                    DocumentView {
                        root,
                        styles: styles_for(tree, root, viewport, theme),
                        style_key,
                        boxes,
                        scroll_y: 0.0,
                        scale,
                        viewport,
                        fragment: Scene::new(),
                        last_point: None,
                        reveal: false,
                        cursor: None,
                        selection: Vec::new(),
                        ring: Vec::new(),
                        shown: false,
                        told: None,
                    },
                );
            }
        }
        let view = self.views.get_mut(&window).expect("set above");
        view.shown = true;
        view.scale = scale;
        view.viewport = viewport;
        view.styles.set_viewport(viewport.0, viewport.1);
        let restyle = view.styles.update(tree, root);
        view.boxes
            .update(tree, &view.styles, root, restyle.full, text);
        view.boxes
            .layout(viewport.0, None, &mut |_, _, _| taffy::Size::ZERO);
        self.stats += view.boxes.take_stats();
        let limit = (view.boxes.content_height() - viewport.1).max(0.0);

        // The cursor: the character at point, or a caret where there is none.
        let position = editor.position_at(buffer, point);
        let caret = view.boxes.caret_rect(position.node, position.offset);
        view.cursor = view
            .boxes
            .text_range_rects(position.node, position.offset, position.offset + 1)
            .into_iter()
            .find(|r| r.width() > 0.5)
            .or(caret.map(|c| Rect::new(c.x0, c.y0, c.x0 + c.height() * 0.5, c.y1)));

        let line = f64::from(line_h / scale);
        let (top, bottom) = (
            f64::from(view.scroll_y),
            f64::from(view.scroll_y + viewport.1),
        );
        if lines != 0 {
            view.reveal = false;
            view.scroll_y = (view.scroll_y + lines as f32 * line_h / scale).clamp(0.0, limit);
            let (top, bottom) = (
                f64::from(view.scroll_y),
                f64::from(view.scroll_y + viewport.1),
            );
            // Point was left behind: find text in view to move it to, starting at the edge
            // it went out by.
            if let Some(c) = caret.filter(|c| c.y0 < top || c.y1 > bottom) {
                let down = c.y0 < top;
                let x = (c.x0 as f32).max(1.0);
                let found = (0..40).find_map(|step| {
                    let offset = f64::from(step) * line * 0.5 + 2.0;
                    let y = if down { top + offset } else { bottom - offset };
                    (y > top && y < bottom)
                        .then(|| view.boxes.hit(x, y as f32))
                        .flatten()
                        .and_then(|hit| hit.text)
                });
                if let Some((node, offset)) = found {
                    self.drag = Some((window, node, offset));
                }
            }
        } else if view.last_point != Some(point) || view.reveal {
            match caret {
                Some(c) => {
                    if c.y0 < top {
                        view.scroll_y = (c.y0 - line) as f32;
                    } else if c.y1 > bottom {
                        view.scroll_y = (c.y1 + line) as f32 - viewport.1;
                    }
                    view.scroll_y = view.scroll_y.clamp(0.0, limit);
                    view.reveal = false;
                }
                // Point is where the document has no boxes yet: follow it when it has.
                None => view.reveal = view.boxes.incomplete(),
            }
        }
        view.last_point = Some(point);

        // The selection, leaf by leaf: the buffer's, from its anchor to this window's point,
        // in every window that shows the buffer.
        view.selection.clear();
        view.ring.clear();
        let selection = editor.selection_in(buffer, point);
        if let (Some(selection), Some(projection)) = (selection, editor.page_projection(buffer)) {
            for segment in projection.segments() {
                let start = selection.start.max(segment.start);
                let end = selection.end.min(segment.start + segment.len);
                if start < end {
                    view.selection.extend(view.boxes.text_range_rects(
                        segment.node,
                        start - segment.start,
                        end - segment.start,
                    ));
                }
            }
        }
        // The link the cursor is in: the selected window's alone.
        if !selected {
            return restyle.restyled as u64;
        }
        let link = tree
            .ancestors(editor.focus_in(buffer))
            .find(|node| node.role() == Some(Role::Link))
            .map(|node| node.id());
        view.ring = match link {
            Some(link) => match view.boxes.rect_of(link) {
                Some(rect) => vec![rect],
                None => view.boxes.inline_rects(link),
            },
            None => Vec::new(),
        };
        restyle.restyled as u64
    }

    /// Paint the document prepared for `window` into the box `area`, clipped to it, with
    /// the cursor, the selection and a ring around the focused link.
    pub fn paint(
        &mut self,
        window: WindowId,
        area: Rect,
        scene: &mut Scene,
        colors: LeafColors,
        shape: CursorShape,
    ) -> DocumentDrawn {
        let Some(view) = self.views.get_mut(&window) else {
            return DocumentDrawn::default();
        };
        view.fragment.reset();
        let origin = (0.0, -f64::from(view.scroll_y));
        // The part of the document in view, in the coordinates it is painted in.
        let visible = Rect::new(
            0.0,
            0.0,
            f64::from(view.viewport.0),
            f64::from(view.viewport.1),
        );
        view.boxes.paint(
            &view.styles,
            &mut view.fragment,
            origin,
            Some(visible),
            &mut |_, _, _| false,
        );
        self.painted += view.boxes.painted();
        scene.push_clip_layer(Fill::NonZero, Affine::IDENTITY, &area);
        let place = Affine::translate((area.x0, area.y0)) * Affine::scale(f64::from(view.scale));
        crate::text::append(scene, &view.fragment, place);
        // Marks are in document coordinates.
        let marks = place * Affine::translate(origin);
        // A line of one and a half frame pixels, whatever the scale.
        let thin = 1.5 / f64::from(view.scale);
        for rect in &view.selection {
            scene.fill(
                Fill::NonZero,
                marks,
                colors.selection.with_alpha(0.45),
                None,
                rect,
            );
        }
        for rect in &view.ring {
            scene.stroke(
                &Stroke::new(thin),
                marks,
                colors.cursor,
                None,
                &rect.inflate(1.0, 1.0),
            );
        }
        if let Some(cursor) = view.cursor {
            match shape {
                CursorShape::Block => {
                    scene.fill(
                        Fill::NonZero,
                        marks,
                        colors.cursor.with_alpha(0.5),
                        None,
                        &cursor,
                    );
                }
                CursorShape::Bar => {
                    let bar = Rect::new(cursor.x0, cursor.y0, cursor.x0 + 2.0, cursor.y1);
                    scene.fill(Fill::NonZero, marks, colors.cursor, None, &bar);
                }
                CursorShape::Hollow => {
                    scene.stroke(&Stroke::new(thin), marks, colors.cursor, None, &cursor);
                }
            }
        }
        scene.pop_layer();
        let (scale, scroll) = (f64::from(view.scale), f64::from(view.scroll_y));
        let to_frame = |r: &Rect| {
            Rect::new(
                area.x0 + r.x0 * scale,
                area.y0 + (r.y0 - scroll) * scale,
                area.x0 + r.x1 * scale,
                area.y0 + (r.y1 - scroll) * scale,
            )
        };
        DocumentDrawn {
            cursor: view.cursor.as_ref().map(to_frame),
            selection: view.selection.iter().map(to_frame).collect(),
        }
    }

    /// What is under the point (`x`, `y`), given in frame pixels from the corner of the box
    /// the document of `window` was painted in.
    pub fn hit(&self, window: WindowId, x: f32, y: f32) -> Option<BoxHit> {
        let view = self.views.get(&window)?;
        view.boxes
            .hit(x / view.scale, y / view.scale + view.scroll_y)
    }

    /// Where the caret stands before character `offset` of text leaf `node`, in frame pixels
    /// from the corner of the box the document of `window` was painted in.
    pub fn caret_rect(&self, window: WindowId, node: NodeId, offset: usize) -> Option<Rect> {
        let view = self.views.get(&window)?;
        let r = view.boxes.caret_rect(node, offset)?;
        let (scale, scroll) = (f64::from(view.scale), f64::from(view.scroll_y));
        Some(Rect::new(
            r.x0 * scale,
            (r.y0 - scroll) * scale,
            r.x1 * scale,
            (r.y1 - scroll) * scale,
        ))
    }

    /// Where element `node` of the document of `window` is, in frame pixels from the corner
    /// of the box the document was painted in: the border box of an element that has one,
    /// or one rectangle per line fragment of an inline element. Empty if it is not
    /// displayed.
    pub fn rects_of(&self, window: WindowId, node: NodeId) -> Vec<Rect> {
        let Some(view) = self.views.get(&window) else {
            return Vec::new();
        };
        let rects = match view.boxes.rect_of(node) {
            Some(rect) => vec![rect],
            None => view.boxes.inline_rects(node),
        };
        let (scale, scroll) = (f64::from(view.scale), f64::from(view.scroll_y));
        rects
            .into_iter()
            .map(|r| {
                Rect::new(
                    r.x0 * scale,
                    (r.y0 - scroll) * scale,
                    r.x1 * scale,
                    (r.y1 - scroll) * scale,
                )
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use edom_core::{Authority, Projection, Tree};

    use super::*;

    pub(crate) fn large_page(paragraphs: usize) -> String {
        let mut source = String::from("<html><head><title>Large</title></head><body>");
        for i in 0..paragraphs {
            source.push_str(&format!(
                "<p id=p{i}>Paragraph {i} has <a href=\"/p/{i}\">a link</a> and some more text \
                 to make it a line or two long when it is laid out in a window.</p>"
            ));
        }
        source.push_str("</body></html>");
        source
    }

    /// Where the time of showing a large page goes, step by step. Run with
    /// `cargo test --release -p petra --lib -- --ignored --nocapture phases_of`.
    #[test]
    #[ignore = "timing, not a correctness check"]
    fn phases_of_a_large_page() {
        let source = large_page(5000);
        let bytes = source.clone().into_bytes();
        for round in 0..3 {
            let t = Instant::now();
            let text = String::from_utf8(bytes.clone()).unwrap();
            let decode = t.elapsed();
            let t = Instant::now();
            let spec = crate::html::parse_html(&text);
            let parse = t.elapsed();

            let mut tree = Tree::detached();
            let doc = tree.append_element(Tree::ROOT, "document", &[]).unwrap();
            let t = Instant::now();
            let top = tree.append_subtree(doc, &spec).unwrap();
            let build = t.elapsed();
            let t = Instant::now();
            let nodes = tree.descendants(top);
            let walk = t.elapsed();
            let t = Instant::now();
            for node in &nodes {
                tree.set_authority(*node, Authority::Mirrored);
            }
            let authority = t.elapsed();
            let t = Instant::now();
            let projection = Projection::of(&tree, doc);
            let project = t.elapsed();
            let t = Instant::now();
            let rope = edom_core::ropey::Rope::from_str(projection.text());
            let rope_t = t.elapsed();
            let t = Instant::now();
            drop(rope);
            let rope_drop = t.elapsed();

            let viewport = (1000.0, 1000.0);
            let t = Instant::now();
            let mut styles = styles_for(&tree, top, viewport, None);
            let sheets = t.elapsed();
            let t = Instant::now();
            let restyle = styles.update(&tree, top);
            let style = t.elapsed();
            let mut text_cx = Text::new(14.0, 1.0, vello::peniko::Color::BLACK);
            let mut boxes = BoxTree::new(None, false);
            let t = Instant::now();
            boxes.update(&tree, &styles, top, restyle.full, &mut text_cx);
            let build_boxes = t.elapsed();
            let t = Instant::now();
            boxes.layout(viewport.0, None, &mut |_, _, _| taffy::Size::ZERO);
            let layout = t.elapsed();
            let mut scene = Scene::new();
            let t = Instant::now();
            boxes.paint(&styles, &mut scene, (0.0, 0.0), None, &mut |_, _, _| false);
            let paint = t.elapsed();
            let t = Instant::now();
            let visible = Rect::new(0.0, 0.0, 1000.0, 1000.0);
            boxes.paint(
                &styles,
                &mut scene,
                (0.0, -5000.0),
                Some(visible),
                &mut |_, _, _| false,
            );
            let paint_visible = t.elapsed();
            let painted = boxes.painted();
            let stats = boxes.take_stats();
            let t = Instant::now();
            let removed = tree.remove(top).unwrap();
            let remove = t.elapsed();
            let t = Instant::now();
            drop(removed);
            let drop_nodes = t.elapsed();
            let t = Instant::now();
            drop(spec);
            let drop_spec = t.elapsed();
            let t = Instant::now();
            drop(boxes);
            let drop_boxes = t.elapsed();
            let t = Instant::now();
            drop(styles);
            let drop_styles = t.elapsed();
            let t = Instant::now();
            drop(scene);
            let drop_scene = t.elapsed();
            eprintln!(
                "round {round}: decode {decode:?}, parse {parse:?}, build tree {build:?}, \
                 descendants {walk:?}, authority {authority:?}, project {project:?}, rope of \
                 projection {rope_t:?} (drop {rope_drop:?}), unlink old {remove:?}, drop old \
                 nodes {drop_nodes:?}, drop spec {drop_spec:?}\n  engine: stylesheets \
                 {sheets:?}, style {} elements {style:?}, boxes {build_boxes:?}, layout \
                 {layout:?}, paint all {paint:?}, paint what is in view ({painted} boxes) \
                 {paint_visible:?}; {stats:?}\n  dropping: boxes {drop_boxes:?}, styles \
                 {drop_styles:?}, scene {drop_scene:?}",
                restyle.restyled
            );
        }
    }
}
