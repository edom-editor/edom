//! Positions that cross nodes, the focused node, and the keymap layers a node brings.
//!
//! A buffer's point is an offset in its text leaf, as before. Where content is more than one
//! leaf (a rendered page under a buffer's `document` element) the leaf holds the text
//! projection of that content ([`crate::Projection`]) and point is an offset in it; the
//! place in the tree it stands for is a [`Position`], `(node, offset)`, found through the
//! projection's mapping. So motions, search and selection work on a page with the code that
//! works on a buffer, and everything that needs to know which node the cursor is in asks
//! [`Editor::position`].
//!
//! The focused node ([`Editor::focus`]) is the node at point unless a command focused an
//! element explicitly ([`Editor::set_focus`]). Keymap lookup walks from it to the root and
//! consults the layers those nodes bring, innermost first within one precedence:
//!
//! - `role:<role>` for an element with that role (`role:link`),
//! - `element:<name>` for an element with that local name,
//! - `page` for a `document` element that shows a rendered form,
//!
//! each also in a form that applies in one input state only: `page/normal`, `page/visual`,
//! `page/insert` (evil's states) and `page/emacs` (evil off). A layer of such a name is
//! consulted wherever the focus is inside a node it names; it needs no enabling. The layers
//! enabled by buffer and globally take part as before.

use std::collections::HashMap;

use edom_protocol::{BufferId, WireError};

use crate::editor::Editor;
use crate::evil::EvilState;
use crate::project::{Position, Projection};
use crate::tree::{NodeId, Role, Tree, DOCUMENT, UNKNOWN_NODE};

/// The context layer of a `document` element that shows a rendered form.
pub const PAGE_LAYER: &str = "page";
/// Precedence of the layers nodes bring when nothing else is said: above evil's state
/// layers and the leader, below the minibuffer and the prefix-argument keys.
pub const NODE_PRECEDENCE: i32 = 350;

/// The page layer that applies in evil's normal state.
pub const PAGE_NORMAL_LAYER: &str = "page/normal";
/// The page layer that applies when evil is off.
pub const PAGE_EMACS_LAYER: &str = "page/emacs";
/// The layer of links.
pub const LINK_LAYER: &str = "role:link";

/// The input states a layer's name can end in (`dired/normal`, `agda/normal`) to apply only
/// in that state.
pub(crate) const INPUT_STATES: [&str; 5] = ["emacs", "operator", "normal", "insert", "visual"];

/// Define the context layers the core itself binds keys in, so that packages can bind in
/// them too.
pub(crate) fn install(ed: &mut Editor) {
    for layer in [PAGE_LAYER, PAGE_NORMAL_LAYER, PAGE_EMACS_LAYER, LINK_LAYER] {
        ed.define_layer(layer, NODE_PRECEDENCE);
    }
    // eww's name of a rendered page's keymap (decision 0125).
    ed.alias_layer("eww-mode-map", PAGE_LAYER);
}

/// The name of the layer that elements with role `role` bring (`"role:link"`).
pub fn role_layer(role: Role) -> String {
    format!("role:{}", role.name())
}

/// A focus set by a command. It holds until point moves.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ExplicitFocus {
    node: NodeId,
    buffer: BufferId,
    point: usize,
}

/// Projections kept between calls, by root node.
#[derive(Debug, Default)]
pub(crate) struct Projections {
    cache: HashMap<NodeId, Projection>,
}

/// Projections of nodes that are not rendered documents kept at most.
const CACHE_LIMIT: usize = 16;

impl Projections {
    pub(crate) fn forget(&mut self, root: NodeId) {
        self.cache.remove(&root);
    }

    /// Forget the projections of `node` and of everything below it.
    pub(crate) fn forget_within(&mut self, tree: &Tree, node: NodeId) {
        self.cache.retain(|root, _| !tree.is_within(*root, node));
    }

    /// Keep `projection` as the projection of `root`.
    pub(crate) fn set(&mut self, root: NodeId, projection: Projection) {
        self.cache.insert(root, projection);
    }

    /// Note that the tree's changes up to now left the projection of `root` as it is.
    pub(crate) fn mark_current(&mut self, root: NodeId, tree: &Tree) {
        if let Some(projection) = self.cache.get_mut(&root) {
            projection.mark_current(tree);
        }
    }
}

/// What a context layer name asks of a node.
enum Want<'a> {
    Role(Role),
    Element(&'a str),
    Page,
    /// A `document` element whose buffer shows a page of the host's web view.
    Web,
    /// A `document` element whose buffer is a PDF buffer.
    Pdf,
    /// A `document` element whose buffer is a terminal.
    Terminal,
    /// A `document` element whose buffer a client of the editor server waits for.
    EditClient,
    /// A `document` element whose buffer is the undo tree's visualizer.
    UndoTree,
    /// A `document` element whose buffer is an exported list (PICK-0012).
    Export,
    /// A `document` element whose buffer is `*Help*` or `*Settings*` (decision 0055).
    Help(&'a str),
    /// A `document` element whose buffer lists a directory on a host (remote-files R83).
    RemoteDir,
    /// A `document` element whose buffer has a package's context layer (`base`): helia's
    /// lists, views, queries and entries ([`crate::package::service::FocusLayer`]).
    Package(&'a str),
}

impl Editor {
    // ----- projections ---------------------------------------------------------------------

    /// The text projection of the subtree at `node`. It is built when first asked for and
    /// kept; a later call checks the tree's change journal and rebuilds only if something at
    /// or below `node` changed.
    pub fn projection(&mut self, node: NodeId) -> &Projection {
        let current = self
            .projections
            .cache
            .get(&node)
            .is_some_and(|p| p.is_current(&self.tree));
        if current {
            let projection = self.projections.cache.get_mut(&node).expect("checked");
            projection.mark_current(&self.tree);
            return projection;
        }
        if self.projections.cache.len() >= CACHE_LIMIT {
            let tree = &self.tree;
            self.projections
                .cache
                .retain(|root, _| tree.rendered_form(*root).is_some());
        }
        let projection = Projection::of(&self.tree, node);
        self.projections.cache.insert(node, projection);
        &self.projections.cache[&node]
    }

    /// The projection of the rendered form of `buffer`, whose text the buffer's leaf holds.
    /// `None` for a buffer that is plain text. The editor keeps it current through every
    /// change it makes to the page, so reading it costs nothing.
    pub fn page_projection(&self, buffer: BufferId) -> Option<&Projection> {
        let document = self.tree.document_of(buffer)?;
        self.tree.rendered_form(document)?;
        self.projections.cache.get(&document)
    }

    /// Whether `buffer` shows a rendered form rather than its own text.
    pub fn is_rendered(&self, buffer: BufferId) -> bool {
        self.tree
            .document_of(buffer)
            .is_some_and(|document| self.tree.rendered_form(document).is_some())
    }

    /// Bring the leaf of a rendered document in line with the document's content: project
    /// the content and make that the leaf's text. Point is clamped. Not a transaction: the
    /// leaf is derived from the nodes, whose changes are the transactions.
    pub(crate) fn sync_rendered(&mut self, document: NodeId) {
        if self.tree.rendered_form(document).is_none() {
            self.projections.forget(document);
            return;
        }
        let Some(leaf) = self
            .tree
            .node(document)
            .and_then(|node| node.children().first().copied())
            .filter(|leaf| self.tree.buffer(*leaf).is_some())
        else {
            return;
        };
        let mut projection = Projection::of(&self.tree, document);
        let buffer = self.tree.buffer_mut(leaf).expect("checked");
        if buffer.rope() != projection.text() {
            buffer.replace_all(projection.text());
            self.tree.note_text(leaf);
        }
        projection.mark_current(&self.tree);
        self.projections.cache.insert(document, projection);
    }

    /// [`Editor::sync_rendered`] for the rendered document `node` is in, if it is in one.
    pub(crate) fn sync_rendered_around(&mut self, node: NodeId) {
        let document = self
            .tree
            .ancestors(node)
            .find(|n| self.tree.rendered_form(n.id()).is_some())
            .map(|n| n.id());
        if let Some(document) = document {
            self.sync_rendered(document);
        }
    }

    // ----- positions -----------------------------------------------------------------------

    /// The buffer whose document `node` is in: the buffer itself for a buffer's leaf, the
    /// buffer of the page for a node of a rendered form. `None` for nodes outside any
    /// document (a workspace, the root).
    pub fn buffer_of_node(&self, node: NodeId) -> Option<BufferId> {
        buffer_of(&self.tree, node)
    }

    /// Where point of the current buffer is in the tree.
    pub fn position(&self) -> Position {
        self.position_in(self.current)
            .unwrap_or(Position::new(self.current, 0))
    }

    /// Where point of `buffer` is in the tree: `(buffer, point)` for plain text, and the
    /// leaf of the page and the offset in it for a buffer that shows a rendered form.
    pub fn position_in(&self, buffer: BufferId) -> Option<Position> {
        let point = self.tree.buffer(buffer)?.point();
        Some(self.position_at(buffer, point))
    }

    /// The tree position of offset `offset` of `buffer`'s text.
    pub fn position_at(&self, buffer: BufferId, offset: usize) -> Position {
        self.page_projection(buffer)
            .and_then(|projection| projection.position(offset))
            .unwrap_or(Position::new(buffer, offset))
    }

    /// The offset in `buffer`'s text that a tree position stands for, if the position is in
    /// that buffer's document.
    pub fn offset_of(&self, buffer: BufferId, position: Position) -> Option<usize> {
        if position.node == buffer {
            let len = self.tree.buffer(buffer)?.len_chars();
            return Some(position.offset.min(len));
        }
        self.page_projection(buffer)?.offset(&self.tree, position)
    }

    /// Move point to a tree position: point of the buffer whose document holds the node.
    /// The buffer does not become current. Like every point movement this is not undoable.
    pub fn set_position(&mut self, position: Position) -> Result<(), WireError> {
        let found = self
            .buffer_of_node(position.node)
            .and_then(|buffer| Some((buffer, self.offset_of(buffer, position)?)));
        let Some((buffer, offset)) = found else {
            return Err(WireError::new(
                UNKNOWN_NODE,
                format!("node {} is not text of a buffer", position.node),
            ));
        };
        self.set_point(buffer, offset)
    }

    // ----- focus ---------------------------------------------------------------------------

    /// The focused node: the one keys are addressed to. It is the node at point of the
    /// current buffer (the buffer's leaf, or the leaf of a page that point is in) unless a
    /// command focused an element with [`Editor::set_focus`] and point has not moved since.
    pub fn focus(&self) -> NodeId {
        self.focus_in(self.current)
    }

    /// The node that would be focused if `buffer` were current.
    pub fn focus_in(&self, buffer: BufferId) -> NodeId {
        let point = self.tree.buffer(buffer).map(|b| b.point());
        if let Some(explicit) = self.explicit_focus {
            if explicit.buffer == buffer
                && Some(explicit.point) == point
                && self.tree.node(explicit.node).is_some()
            {
                return explicit.node;
            }
        }
        self.position_in(buffer).map_or(buffer, |p| p.node)
    }

    /// Focus `node`, which must be in the document of a buffer. Point of that buffer moves
    /// to where the node's text starts, and the focus stays on the node until point moves
    /// again. The buffer does not become current.
    pub fn set_focus(&mut self, node: NodeId) -> Result<(), WireError> {
        let Some(buffer) = self.buffer_of_node(node) else {
            return Err(WireError::new(
                UNKNOWN_NODE,
                format!("node {node} is not in a buffer's document"),
            ));
        };
        if let Some(offset) = self.offset_of(buffer, Position::new(node, 0)) {
            self.set_point(buffer, offset)?;
        }
        let point = self.buf(buffer)?.point();
        self.explicit_focus = Some(ExplicitFocus {
            node,
            buffer,
            point,
        });
        Ok(())
    }

    /// The innermost element with role `role` that the focus is in, the focus included.
    pub fn focused(&self, role: Role) -> Option<NodeId> {
        self.tree
            .ancestors(self.focus())
            .find(|node| node.role() == Some(role))
            .map(|node| node.id())
    }

    // ----- keymap context ------------------------------------------------------------------

    /// The input state that state-specific context layers are named after.
    pub(crate) fn input_state(&self) -> &'static str {
        match self.evil_state() {
            None => "emacs",
            Some(_) if self.evil_pending_operator().is_some() => "operator",
            Some(EvilState::Normal) => "normal",
            Some(EvilState::Insert) => "insert",
            Some(EvilState::Visual { .. } | EvilState::VisualBlock) => "visual",
        }
    }

    /// How far up from `focus` the node is that brings the layer `layer` (0 is the focus
    /// itself), or `None` if no node between the focus and the root brings it.
    pub(crate) fn context_depth(&self, focus: NodeId, layer: &str) -> Option<usize> {
        let base = match layer.rsplit_once('/') {
            Some((base, state)) => {
                if state != self.input_state() {
                    return None;
                }
                base
            }
            None => layer,
        };
        let want = if base == PAGE_LAYER {
            Want::Page
        } else if base == crate::web::WEB_LAYER {
            Want::Web
        } else if base == crate::pdf::PDF_LAYER {
            Want::Pdf
        } else if base == crate::terminal::TERMINAL_LAYER {
            Want::Terminal
        } else if base == crate::edit_server::EDIT_CLIENT_LAYER {
            Want::EditClient
        } else if base == crate::undo_viz::UNDO_TREE_LAYER {
            Want::UndoTree
        } else if base == crate::pickers::EXPORT_LAYER {
            Want::Export
        } else if base == crate::help::HELP_MODE_LAYER || base == crate::help::SETTINGS_LAYER {
            Want::Help(base)
        } else if base == crate::remote::dir::REMOTE_DIRED_LAYER {
            Want::RemoteDir
        } else if self.packages_own_layer(base) {
            Want::Package(base)
        } else if let Some(role) = base.strip_prefix("role:") {
            Want::Role(Role::from_name(role)?)
        } else {
            Want::Element(base.strip_prefix("element:")?)
        };
        self.tree.ancestors(focus).position(|node| match want {
            Want::Role(role) => node.role() == Some(role),
            Want::Element(name) => node.element().is_some_and(|e| e.local_name() == name),
            // A web page is a page from the moment it is asked for, mirrored or not yet.
            Want::Page => {
                self.tree.rendered_form(node.id()).is_some() || self.is_web_document(node)
            }
            Want::Web => self.is_web_document(node),
            Want::Pdf => {
                node.element().is_some_and(|e| e.local_name() == DOCUMENT)
                    && node.children().iter().any(|child| self.is_pdf(*child))
            }
            Want::Terminal => {
                node.element().is_some_and(|e| e.local_name() == DOCUMENT)
                    && node.children().iter().any(|child| self.is_terminal(*child))
            }
            Want::EditClient => {
                node.element().is_some_and(|e| e.local_name() == DOCUMENT)
                    && node
                        .children()
                        .iter()
                        .any(|child| self.is_edit_client_buffer(*child))
            }
            Want::UndoTree => {
                node.element().is_some_and(|e| e.local_name() == DOCUMENT)
                    && node
                        .children()
                        .iter()
                        .any(|child| self.is_undo_visualizer(*child))
            }
            Want::Export => {
                node.element().is_some_and(|e| e.local_name() == DOCUMENT)
                    && node.children().iter().any(|child| self.is_export(*child))
            }
            Want::Help(base) => {
                node.element().is_some_and(|e| e.local_name() == DOCUMENT)
                    && node
                        .children()
                        .iter()
                        .any(|child| self.is_help_view(base, *child))
            }
            Want::RemoteDir => {
                node.element().is_some_and(|e| e.local_name() == DOCUMENT)
                    && node
                        .children()
                        .iter()
                        .any(|child| self.remote.dirs.contains_key(child))
            }
            Want::Package(base) => {
                node.element().is_some_and(|e| e.local_name() == DOCUMENT)
                    && node
                        .children()
                        .iter()
                        .any(|child| self.packages_focus_layer(base, *child) == Some(true))
            }
        })
    }

    /// Whether `node` is the `document` element of a buffer that shows a web page.
    fn is_web_document(&self, node: &crate::tree::Node) -> bool {
        node.element().is_some_and(|e| e.local_name() == DOCUMENT)
            && node.children().iter().any(|child| self.is_web_page(*child))
    }

    /// The names of the context layers in effect at the focus of `buffer`, innermost node
    /// first: every defined layer that a node between the focus and the root brings.
    pub fn context_layers(&self, buffer: BufferId) -> Vec<String> {
        let focus = self.focus_in(buffer);
        let mut found: Vec<(usize, String)> = self
            .layers()
            .into_iter()
            .filter_map(|layer| Some((self.context_depth(focus, &layer.name)?, layer.name)))
            .collect();
        found.sort_by_key(|(depth, _)| *depth);
        found.into_iter().map(|(_, name)| name).collect()
    }
}

/// The buffer whose document `node` is in.
pub(crate) fn buffer_of(tree: &Tree, node: NodeId) -> Option<BufferId> {
    let document = tree
        .ancestors(node)
        .find(|n| n.element().is_some_and(|e| e.local_name() == DOCUMENT))?;
    document
        .children()
        .iter()
        .copied()
        .find(|child| tree.buffer(*child).is_some())
}
