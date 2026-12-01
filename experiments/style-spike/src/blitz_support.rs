//! Option 2 glue: a Blitz document, the text leaf as a Blitz custom widget, and painting the
//! document into a `vello::Scene`.

use std::cell::RefCell;
use std::rc::Rc;

use anyrender_vello::VelloScenePainter;
use blitz_dom::node::ComputedStyles;
use blitz_dom::{BaseDocument, DocumentConfig, IntrinsicSizes, NodeId, Widget};
use blitz_html::HtmlDocument;
use blitz_traits::shell::{ColorScheme, Viewport};
use vello::kurbo::Affine;

use crate::leaf::{LeafPainter, TextLeaf, View};

/// Parse `html` into a document with a `width` x `height` viewport at scale 1.
pub fn document(html: &str, width: u32, height: u32) -> HtmlDocument {
    HtmlDocument::from_html(
        html,
        DocumentConfig {
            viewport: Some(Viewport::new(width, height, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        },
    )
}

/// Paint a resolved document into a fresh vello scene.
pub fn paint(doc: &mut BaseDocument, width: u32, height: u32) -> vello::Scene {
    let mut scene = vello::Scene::new();
    paint_into(doc, &mut scene, width, height);
    scene
}

/// Paint a resolved document into `scene` (which the caller has reset).
pub fn paint_into(doc: &mut BaseDocument, scene: &mut vello::Scene, width: u32, height: u32) {
    let mut painter = VelloScenePainter::new(scene);
    blitz_paint::paint_scene(&mut painter, doc, 1.0, width, height, 0, 0);
}

/// What edom owns for one text leaf: the rope and spans, the line layouts, and the view state.
pub struct LeafState {
    pub leaf: TextLeaf,
    pub painter: LeafPainter,
    /// First line in view. Scrolling inside the leaf is edom's, not the engine's.
    pub first_line: usize,
    pub cursor: Option<usize>,
    /// Size of the box the engine gave the leaf at the last paint, in CSS pixels.
    pub box_size: (f32, f32),
    /// Number of times the engine asked the widget to paint.
    pub paints: u64,
    /// When set, the widget paints nothing and edom draws the leaf into the vello scene itself
    /// after the engine has painted (see [`paint_with_overlay`]).
    pub overlay: bool,
}

impl LeafState {
    pub fn new(leaf: TextLeaf, font_size: f32) -> Rc<RefCell<LeafState>> {
        Rc::new(RefCell::new(LeafState {
            leaf,
            painter: LeafPainter::new(font_size, [0x20, 0x20, 0x20, 0xff]),
            first_line: 0,
            cursor: None,
            box_size: (0.0, 0.0),
            paints: 0,
            overlay: false,
        }))
    }

    /// The lines that fit in the box at the last paint.
    pub fn view(&self) -> View {
        let lines = (self.box_size.1 / self.painter.metrics().line_h).ceil() as usize;
        View {
            first_line: self.first_line,
            lines: lines.max(1),
        }
    }

    /// The CSS height of the whole leaf when it is laid out in flow (all lines).
    pub fn flow_height(&self) -> f32 {
        self.leaf.len_lines() as f32 * self.painter.metrics().line_h
    }
}

/// The leaf as the engine sees it: a replaced-like box that paints itself.
pub struct LeafWidget(pub Rc<RefCell<LeafState>>);

impl Widget for LeafWidget {
    fn intrinsic_sizes(&self) -> IntrinsicSizes {
        // No intrinsic size: the box is sized by CSS (`height: 100%` for a window-like leaf,
        // or an explicit pixel height that edom keeps equal to `flow_height`).
        IntrinsicSizes::default()
    }

    fn paint(
        &mut self,
        _render_ctx: &mut dyn anyrender::RenderContext,
        _styles: &ComputedStyles,
        width: u32,
        height: u32,
        scale: f64,
    ) -> anyrender::Scene {
        let mut state = self.0.borrow_mut();
        let state = &mut *state;
        state.paints += 1;
        state.box_size = ((f64::from(width) / scale) as f32, (f64::from(height) / scale) as f32);
        let view = state.view();
        let mut scene = anyrender::Scene::new();
        if state.overlay {
            return scene;
        }
        state.painter.paint(
            &state.leaf,
            &mut scene,
            Affine::scale(scale),
            view,
            state.cursor,
        );
        scene
    }
}

/// Attach `state` as the content of the element with id `id` (which must be a `<canvas>`; see
/// the write-up) and return the node.
pub fn attach_leaf(doc: &mut BaseDocument, id: &str, state: &Rc<RefCell<LeafState>>) -> NodeId {
    let node = doc
        .get_element_by_id(id)
        .unwrap_or_else(|| panic!("no element with id {id}"));
    doc.mutate()
        .set_custom_widget(node, Box::new(LeafWidget(state.clone())));
    node
}

/// Paint the document, then draw the leaf's lines straight into the vello scene at the box the
/// engine laid out for `node`, reusing encoded per-line fragments.
///
/// The widget path (`LeafWidget::paint`) hands Blitz an `anyrender::Scene`, a list of drawing
/// commands that Blitz clones and replays into the real scene, so every glyph run in view is
/// encoded again on every frame. Drawing after the engine avoids that at the price of z-order:
/// the leaf is painted above everything in the document, so anything that should cover it (a
/// popup, a positioned sibling) has to be drawn by edom after it as well.
pub fn paint_with_overlay(
    doc: &mut BaseDocument,
    scene: &mut vello::Scene,
    width: u32,
    height: u32,
    node: NodeId,
    state: &Rc<RefCell<LeafState>>,
) {
    paint_into(doc, scene, width, height);
    let Some(rect) = doc.get_client_bounding_rect(node) else {
        return;
    };
    let mut state = state.borrow_mut();
    let state = &mut *state;
    let view = state.view();
    state.painter.paint_vello(
        &state.leaf,
        scene,
        Affine::translate((rect.x, rect.y)),
        view,
        state.cursor,
    );
}
