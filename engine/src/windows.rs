//! The window area: the editor's windows as elements of the window's document.
//!
//! A workspace shows its buffers in a tree of splits (`edom_core::WindowLayout`). Here that
//! tree becomes elements under the chrome's `main`:
//!
//! ```text
//! main
//!   split.columns                 one flex container per split: a row or a column
//!     pane                        one per window
//!       view                      the window's buffer: a text leaf, or a page
//!       modeline                  its elements are crate::modeline's; a page's bar is
//!                                 crate::bar's
//!     divider                     between the children of a split into columns
//!     split.rows
//!       pane ...
//! ```
//!
//! Each child of a split carries its share as its flex factor, so Taffy divides the space
//! and `ui.css` says what everything looks like. Nothing here computes a rectangle.
//!
//! The elements are built again only when the shape of the layout changes (a window was
//! split or deleted). Selecting a window, resizing one, or showing another buffer changes
//! an attribute or a text of the elements that are there.

use edom_core::{Axis, BufferId, Editor, NodeId, Tree, WindowId, WindowLayout, WindowView};

use std::time::Instant;

use crate::chrome::element;
use crate::modeline::{ModeLineElements, ModeLinePart};
use crate::view::{window_mode_line_text_in, Rect};

/// One window in the last frame: where its text was drawn and what it showed. See
/// [`crate::Renderer::window_frames`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowFrame {
    pub window: WindowId,
    pub buffer: BufferId,
    /// Whether it is the workspace's selected window.
    pub selected: bool,
    /// The whole window, mode line included.
    pub rect: Rect,
    /// The box its buffer is drawn in, inside the padding. `None` if nothing of it is
    /// inside the frame.
    pub text: Option<Rect>,
    /// Its mode line. `None` when the frame has no room for mode lines.
    pub mode_line: Option<Rect>,
    /// Whole text lines and columns that fit in `text`.
    pub lines: usize,
    pub columns: usize,
    /// The first line shown, for a buffer of lines.
    pub top_line: usize,
    /// Where its cursor was drawn (hollow if the window is not the one keys go to).
    pub cursor: Option<Rect>,
    /// Whether the window shows a rendered page that the engine drew, rather than lines
    /// of text.
    pub page: bool,
    /// Whether `text` was left empty for the host's web view, which shows the buffer's
    /// page there ([`crate::Engine::web_surfaces`]).
    pub web: bool,
}

/// The place of one window that shows a rendered page, for a host that puts a surface of
/// its own over the page (a web view). See [`crate::Renderer::page_surfaces`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageSurface {
    pub window: WindowId,
    pub buffer: BufferId,
    /// The box the page is drawn in, in physical pixels of the frame: the window without
    /// its padding and its mode line. For a window that is not visible, where it was when
    /// it last was.
    pub rect: Rect,
    /// Whether the window was drawn in the last frame. A window of a workspace that is not
    /// the current one is listed with `visible` false until it is deleted.
    pub visible: bool,
}

/// One window's elements.
#[derive(Debug, Clone)]
pub(crate) struct Pane {
    pub window: WindowId,
    pub buffer: BufferId,
    pub selected: bool,
    pub element: NodeId,
    /// The leaf box the buffer is drawn in.
    pub view: NodeId,
    pub modeline: NodeId,
    line: ModeLineElements,
}

/// What a node of the layout is, for telling whether two layouts have the same shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
    Split(Axis, usize),
    Window,
}

pub(crate) struct WindowArea {
    main: NodeId,
    /// The windows in the layout's order: top left to bottom right.
    panes: Vec<Pane>,
    /// The flex items in the order the layout is walked: the root, then every child of
    /// every split, each a `pane` or a `split`.
    items: Vec<NodeId>,
    shape: Vec<Shape>,
    /// The workspace and the layout revision the elements were last brought up to.
    key: Option<(NodeId, u64)>,
}

fn shape_of(node: &WindowLayout<'_>, shape: &mut Vec<Shape>, shares: &mut Vec<f64>, share: f64) {
    shares.push(share);
    match node {
        WindowLayout::Window(_) => shape.push(Shape::Window),
        WindowLayout::Split { axis, children, .. } => {
            shape.push(Shape::Split(*axis, children.len()));
            for (share, child) in children {
                shape_of(child, shape, shares, *share);
            }
        }
    }
}

impl WindowArea {
    pub fn new(main: NodeId) -> WindowArea {
        WindowArea {
            main,
            panes: Vec::new(),
            items: Vec::new(),
            shape: Vec::new(),
            key: None,
        }
    }

    /// Take nothing for granted at the next sync: the editor may be another one.
    pub fn invalidate(&mut self) {
        self.key = None;
    }

    pub fn panes(&self) -> &[Pane] {
        &self.panes
    }

    /// The pane whose buffer is drawn in leaf box `view`.
    pub fn pane_of_view(&self, view: NodeId) -> Option<&Pane> {
        self.panes.iter().find(|pane| pane.view == view)
    }

    pub fn selected(&self) -> Option<&Pane> {
        self.panes.iter().find(|pane| pane.selected)
    }

    /// The window whose mode line `node` is in, the part of it, and the part's element.
    pub fn mode_line_part(
        &self,
        tree: &Tree,
        node: NodeId,
    ) -> Option<(WindowId, ModeLinePart, NodeId)> {
        let pane = self
            .panes
            .iter()
            .find(|pane| tree.is_within(node, pane.modeline))?;
        let (part, element) = pane.line.part_of(tree, node)?;
        Some((pane.window, part, element))
    }

    /// The parts of `window`'s mode line and their elements.
    pub fn mode_line_parts(&self, window: WindowId) -> Vec<(ModeLinePart, NodeId)> {
        self.panes
            .iter()
            .find(|pane| pane.window == window)
            .map(|pane| pane.line.part_elements())
            .unwrap_or_default()
    }

    fn build(&mut self, tree: &mut Tree, parent: NodeId, node: &WindowLayout<'_>) {
        match node {
            WindowLayout::Window(window) => {
                // The first window is the top-left one, whose top may have to keep clear of
                // the host's window buttons (decision 0023).
                let attrs: &[(&str, &str)] = if self.panes.is_empty() {
                    &[("class", "corner")]
                } else {
                    &[]
                };
                let pane = element(tree, parent, "pane", attrs);
                let view = element(tree, pane, "view", &[]);
                let modeline = element(tree, pane, "modeline", &[]);
                let line = ModeLineElements::build(tree, modeline);
                self.items.push(pane);
                self.panes.push(Pane {
                    window: window.id,
                    buffer: window.buffer,
                    selected: window.selected,
                    element: pane,
                    view,
                    modeline,
                    line,
                });
            }
            WindowLayout::Split { axis, children, .. } => {
                let class = match axis {
                    Axis::Columns => "columns",
                    Axis::Rows => "rows",
                };
                let split = element(tree, parent, "split", &[("class", class)]);
                self.items.push(split);
                for (index, (_, child)) in children.iter().enumerate() {
                    // Between windows side by side there is a line. Between windows one
                    // above the other the upper one's mode line is the line.
                    if index > 0 && *axis == Axis::Columns {
                        element(tree, split, "divider", &[]);
                    }
                    self.build(tree, split, child);
                }
            }
        }
    }

    /// Bring the elements in line with the editor's windows at `now`. `mode_lines` says
    /// whether the frame has room for mode lines. Returns when the clock next changes what a
    /// mode line shows, if it will ([`ModeLineElements::sync`]). `cells` is the frame's
    /// width less the padding of a window, in cells, and `pad` the padding in cells: a
    /// mode line says what fits in its window's share of it (view/fit.rs).
    #[allow(clippy::too_many_arguments)]
    pub fn sync(
        &mut self,
        tree: &mut Tree,
        editor: &Editor,
        workspace: NodeId,
        layout: &WindowLayout<'_>,
        windows: &[&WindowView<'_>],
        mode_lines: bool,
        now: Instant,
        (cells, pad): (f32, f32),
    ) -> Option<Instant> {
        let key = (workspace, editor.window_layout_revision());
        if self.key != Some(key) || self.panes.len() != windows.len() {
            self.key = Some(key);
            let (mut shape, mut shares) = (Vec::new(), Vec::new());
            shape_of(layout, &mut shape, &mut shares, 1.0);
            if shape != self.shape {
                let old: Vec<NodeId> = tree
                    .node(self.main)
                    .map(|main| main.children().to_vec())
                    .unwrap_or_default();
                for child in old {
                    tree.remove(child).expect("a child of main");
                }
                self.panes.clear();
                self.items.clear();
                self.build(tree, self.main, layout);
                self.shape = shape;
            }
            // The shares as flex factors, in whole millionths so that they never sum to
            // less than one (which would leave a strip of the area unused).
            for (item, share) in self.items.iter().zip(&shares) {
                let grow = (share * 1_000_000.0).round().max(1.0);
                let style = format!("flex: {grow} 1 0px");
                tree.set_attr(*item, "style", Some(&style))
                    .expect("an element of this tree");
            }
        }
        let mut due: Option<Instant> = None;
        for (pane, window) in self.panes.iter_mut().zip(windows) {
            pane.window = window.id;
            pane.buffer = window.buffer;
            pane.selected = window.selected;
            let class = match (mode_lines, window.selected) {
                (false, _) => "hidden",
                (true, true) => "",
                (true, false) => "inactive",
            };
            tree.set_attr(pane.modeline, "class", (!class.is_empty()).then_some(class))
                .expect("an element of this tree");
            if !mode_lines {
                continue;
            }
            let columns = (window.rect.width as f32 * cells - 2.0 * pad)
                .floor()
                .max(1.0);
            let text = window_mode_line_text_in(editor, window, columns as usize);
            if let Some(next) = pane.line.sync(tree, &text, now) {
                due = Some(due.map_or(next, |d| d.min(next)));
            }
        }
        due
    }
}
