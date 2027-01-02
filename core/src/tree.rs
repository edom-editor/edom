//! The node tree: all content the runtime owns (docs/architecture.md's invariant "One tree").
//!
//! Every node has an id, a parent, ordered children, a name, an authority level and a kind.
//! There are three kinds: the root, element nodes (a local name and attributes, as in a DOM)
//! and text leaves (a rope with property spans, [`Buffer`]).
//!
//! A buffer is a `document` element holding one text leaf, and its `BufferId` is the leaf's
//! node id. A text leaf below any other element is inline text of a document (the words of a
//! paragraph). The root has id 0, so buffer ids are positive (docs/reference/protocol.md §4). Ids are
//! never reused: a removed node leaves its slot empty.
//!
//! Ids come from a counter that other threads may take ranges from ([`NodeIds`]). That is
//! what lets a large subtree be built away from the tree's thread, with the ids it will have,
//! as a [`Fragment`], and then put into the tree in one cheap step ([`Tree::graft`]): the
//! nodes are boxed, so attaching them moves pointers and copies no node.
//!
//! The same type serves two owners. The editor's tree is reached through `Editor::tree`
//! and changes only through the editor, which logs what it must. A tree made with
//! [`Tree::detached`] belongs to whoever made it and is changed directly; the engine keeps
//! the window's own interface in one.
//!
//! Every structural, attribute and text change is noted in a bounded journal
//! ([`Tree::changes_since`]), which is what a style or layout engine reads to find out what it
//! has to redo. Renames and authority changes are not noted: a reader that shows a node's
//! name (a buffer's or a workspace's) learns of a rename from the editor.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use edom_protocol::WireError;

use crate::buffer::Buffer;

pub type NodeId = u64;

/// Error kind for a node id that names nothing.
pub const UNKNOWN_NODE: &str = "unknown-node";
/// Error kind for adding a child to a node that cannot have children.
pub const NOT_A_CONTAINER: &str = "not-a-container";
/// Error kind for removing a node that must stay (the root).
pub const CANNOT_REMOVE: &str = "cannot-remove";
/// Error kind for an element operation on a node that is not an element.
pub const NOT_AN_ELEMENT: &str = "not-an-element";

/// The local name of the element that holds a buffer's text leaf.
pub const DOCUMENT: &str = "document";

/// Who has the last word on a node's content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum Authority {
    /// The runtime owns it: every change is ours to make and to undo.
    #[default]
    Owned,
    /// A copy of content that lives elsewhere (a web page). Changes may be overwritten.
    Mirrored,
    /// A stand-in for something outside the app, reached through a bridge.
    Bridged,
}

/// What an element is for, as far as commands and keymaps care.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Role {
    Document,
    Link,
    Button,
    TextField,
    Heading,
    Image,
    List,
    ListItem,
}

impl Role {
    /// The role with this name, as written in a `role` attribute.
    pub fn from_name(name: &str) -> Option<Role> {
        Some(match name {
            "document" => Role::Document,
            "link" => Role::Link,
            "button" => Role::Button,
            "textbox" | "text-field" => Role::TextField,
            "heading" => Role::Heading,
            "img" | "image" => Role::Image,
            "list" => Role::List,
            "listitem" => Role::ListItem,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Role::Document => "document",
            Role::Link => "link",
            Role::Button => "button",
            Role::TextField => "textbox",
            Role::Heading => "heading",
            Role::Image => "img",
            Role::List => "list",
            Role::ListItem => "listitem",
        }
    }
}

/// An element: a local name and attributes. `id`, `class` and `style` are ordinary attributes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElementData {
    name: String,
    attrs: Vec<(String, String)>,
    /// Whether the editor made this element the `document` of a buffer
    /// ([`Tree::add_document`]): only the text leaf under such an element is a buffer
    /// (spec/core/tree.md#R58). A `document` element that arrives in content (a batch's
    /// `insert-node`, a page, a parsed file) is never one.
    buffer_document: bool,
}

/// `attrs` with only the first of each name, as an HTML parser keeps the first of a
/// duplicated attribute.
fn first_of_each(mut attrs: Vec<(String, String)>) -> Vec<(String, String)> {
    if attrs.len() > 1 {
        let mut seen: Vec<String> = Vec::with_capacity(attrs.len());
        attrs.retain(|(name, _)| {
            let first = !seen.contains(name);
            if first {
                seen.push(name.clone());
            }
            first
        });
    }
    attrs
}

impl ElementData {
    /// An element named `name` with `attrs`; of an attribute named twice, the first is kept.
    pub fn new(name: &str, attrs: &[(&str, &str)]) -> ElementData {
        ElementData {
            name: name.to_owned(),
            attrs: first_of_each(
                attrs
                    .iter()
                    .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                    .collect(),
            ),
            buffer_document: false,
        }
    }

    /// The element's local name (`document`, `div`, `modeline`).
    pub fn local_name(&self) -> &str {
        &self.name
    }

    /// Whether this is the `document` element the editor made for a buffer: its text leaf
    /// is the buffer. A `document` element from content is not (spec/core/tree.md#R58).
    pub fn is_buffer_document(&self) -> bool {
        self.buffer_document
    }

    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, value)| value.as_str())
    }

    /// The attributes in the order they were first set.
    pub fn attrs(&self) -> impl Iterator<Item = (&str, &str)> {
        self.attrs.iter().map(|(n, v)| (n.as_str(), v.as_str()))
    }

    /// The `id` attribute.
    pub fn id(&self) -> Option<&str> {
        self.attr("id")
    }

    /// The words of the `class` attribute.
    pub fn classes(&self) -> impl Iterator<Item = &str> {
        self.attr("class").unwrap_or("").split_ascii_whitespace()
    }

    pub fn has_class(&self, class: &str) -> bool {
        self.classes().any(|c| c == class)
    }

    /// The element's role: the `role` attribute if it names one, otherwise what the local
    /// name implies.
    pub fn role(&self) -> Option<Role> {
        if let Some(role) = self.attr("role").and_then(Role::from_name) {
            return Some(role);
        }
        Some(match self.name.as_str() {
            DOCUMENT => Role::Document,
            "a" if self.attr("href").is_some() => Role::Link,
            "button" => Role::Button,
            "input" | "textarea" => Role::TextField,
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => Role::Heading,
            "img" => Role::Image,
            "ul" | "ol" => Role::List,
            "li" => Role::ListItem,
            _ => return None,
        })
    }

    /// Set or remove an attribute. Returns the old value.
    fn set(&mut self, name: &str, value: Option<&str>) -> Option<String> {
        let at = self.attrs.iter().position(|(n, _)| n == name);
        match (at, value) {
            (Some(at), Some(value)) => {
                Some(std::mem::replace(&mut self.attrs[at].1, value.to_owned()))
            }
            (Some(at), None) => Some(self.attrs.remove(at).1),
            (None, Some(value)) => {
                self.attrs.push((name.to_owned(), value.to_owned()));
                None
            }
            (None, None) => None,
        }
    }
}

/// A description of a subtree to build: what a parser hands over ([`Tree::append_subtree`])
/// and what the protocol's `insert-node` carries.
pub use edom_protocol::NodeSpec;

/// What a node is.
#[derive(Debug)]
#[non_exhaustive]
pub enum NodeKind {
    /// The single root of the tree.
    Root,
    /// An element with a local name and attributes. It groups other nodes.
    Element(ElementData),
    /// A text leaf: a buffer's text, or inline text of a document.
    Text(Buffer),
}

impl NodeKind {
    /// A short name for the kind, for inspection.
    pub fn name(&self) -> &'static str {
        match self {
            NodeKind::Root => "root",
            NodeKind::Element(_) => "element",
            NodeKind::Text(_) => "text",
        }
    }

    fn can_have_children(&self) -> bool {
        matches!(self, NodeKind::Root | NodeKind::Element(_))
    }
}

#[derive(Debug)]
pub struct Node {
    id: NodeId,
    parent: Option<NodeId>,
    children: Vec<NodeId>,
    name: String,
    authority: Authority,
    kind: NodeKind,
}

impl Node {
    pub fn id(&self) -> NodeId {
        self.id
    }

    /// `None` only for the root.
    pub fn parent(&self) -> Option<NodeId> {
        self.parent
    }

    pub fn children(&self) -> &[NodeId] {
        &self.children
    }

    /// The node's name: a buffer's name, a workspace's name. Empty for most elements, which
    /// are told apart by local name and attributes.
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn kind(&self) -> &NodeKind {
        &self.kind
    }

    pub fn authority(&self) -> Authority {
        self.authority
    }

    /// The buffer, if this is a text node.
    pub fn as_text(&self) -> Option<&Buffer> {
        match &self.kind {
            NodeKind::Text(buffer) => Some(buffer),
            _ => None,
        }
    }

    /// The element data, if this is an element.
    pub fn element(&self) -> Option<&ElementData> {
        match &self.kind {
            NodeKind::Element(element) => Some(element),
            _ => None,
        }
    }

    /// The element's role, if it is an element and has one.
    pub fn role(&self) -> Option<Role> {
        self.element().and_then(ElementData::role)
    }
}

/// One entry of the tree's change journal: what a style or layout engine needs to know to
/// redo only what a change affects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeChange {
    /// `node`, with whatever is below it, is now a child of `parent`.
    Inserted { node: NodeId, parent: NodeId },
    /// `node` left `parent`. `nodes` is everything that went with it, `node` first. A move is
    /// a `Removed` followed by an `Inserted`.
    Removed {
        node: NodeId,
        parent: NodeId,
        nodes: Vec<NodeId>,
    },
    /// An attribute of an element was set, changed or removed. `old` is its value before.
    Attr {
        node: NodeId,
        name: String,
        old: Option<String>,
    },
    /// The text of a leaf changed.
    Text { node: NodeId },
}

/// Journal entries kept. A reader further behind than this starts over: a web page's mirror
/// then resyncs whole. A terminal notes its text at every update, and 1,024 entries were
/// gone in seconds of output, so every patch of a page open beside one was a resync.
/// 16,384 entries are a few hundred kilobytes.
const JOURNAL_CAPACITY: usize = 16_384;

#[derive(Debug)]
enum Slot {
    Live(Box<Node>),
    /// Taken out of the tree by an undoable removal, and kept so undo can put the same node
    /// back. Not visible through [`Tree::node`].
    Detached(Box<Node>),
    Free,
}

/// Where a tree's node ids come from. A clone hands out ids of the same tree and may be
/// sent to another thread, which is how a [`Fragment`] gets the ids its nodes will have in
/// the tree before it is attached. An id taken and never used names nothing, like the id of
/// a removed node.
#[derive(Debug, Clone)]
pub struct NodeIds(Arc<AtomicU64>);

impl NodeIds {
    fn starting_at(first: NodeId) -> NodeIds {
        NodeIds(Arc::new(AtomicU64::new(first)))
    }

    /// Take `count` consecutive ids. Returns the first.
    fn take(&self, count: u64) -> NodeId {
        self.0.fetch_add(count, Ordering::Relaxed)
    }

    fn bound(&self) -> NodeId {
        self.0.load(Ordering::Relaxed)
    }
}

/// A subtree built outside its tree: element and text nodes that already carry the ids
/// they will have in the tree, with no parent yet. Building one costs what building the
/// nodes costs (a rope per text leaf) and can be done on any thread; [`Tree::graft`] then
/// attaches it in one step that moves a pointer per node.
#[derive(Debug)]
pub struct Fragment {
    ids: NodeIds,
    /// The id of `nodes[0]`, the top. `nodes[i]` has id `base + i`; parents come before
    /// their children and siblings are in order.
    base: NodeId,
    /// Boxed, as the tree keeps them: grafting moves the boxes and copies no node.
    #[allow(clippy::vec_box)]
    nodes: Vec<Box<Node>>,
}

fn count_nodes(spec: &NodeSpec) -> u64 {
    match spec {
        NodeSpec::Text(_) => 1,
        NodeSpec::Element { children, .. } => 1 + children.iter().map(count_nodes).sum::<u64>(),
    }
}

impl Fragment {
    /// Build the subtree `spec` describes, with ids from `ids` and every node at authority
    /// `authority`.
    pub fn build(ids: &NodeIds, spec: NodeSpec, authority: Authority) -> Fragment {
        let count = count_nodes(&spec);
        let mut fragment = Fragment {
            ids: ids.clone(),
            base: ids.take(count),
            nodes: Vec::with_capacity(count as usize),
        };
        fragment.push(spec, None, authority);
        fragment
    }

    fn push(&mut self, spec: NodeSpec, parent: Option<NodeId>, authority: Authority) -> NodeId {
        let at = self.nodes.len();
        let id = self.base + at as NodeId;
        crate::work::count(|work| work.nodes_built += 1);
        let (kind, children) = match spec {
            NodeSpec::Text(text) => (NodeKind::Text(Buffer::with_text(id, &text)), Vec::new()),
            NodeSpec::Element {
                name,
                attrs,
                children,
            } => (
                NodeKind::Element(ElementData {
                    name,
                    attrs: first_of_each(attrs),
                    buffer_document: false,
                }),
                children,
            ),
        };
        self.nodes.push(Box::new(Node {
            id,
            parent,
            children: Vec::with_capacity(children.len()),
            name: String::new(),
            authority,
            kind,
        }));
        for child in children {
            let child = self.push(child, Some(id), authority);
            self.nodes[at].children.push(child);
        }
        id
    }

    /// The id of the top node.
    pub fn top(&self) -> NodeId {
        self.base
    }

    /// Number of nodes.
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Never true: a fragment has at least its top node.
    pub fn is_empty(&self) -> bool {
        false
    }

    /// The node with this id, if it is in the fragment.
    pub fn node(&self, id: NodeId) -> Option<&Node> {
        let at = usize::try_from(id.checked_sub(self.base)?).ok()?;
        self.nodes.get(at).map(|node| &**node)
    }

    /// The nodes in document order: parents before children, siblings in order.
    pub fn iter(&self) -> impl Iterator<Item = &Node> {
        self.nodes.iter().map(|node| &**node)
    }

    /// The text of every leaf at or below `id`, in order.
    pub fn text_content(&self, id: NodeId) -> String {
        let mut out = String::new();
        let mut stack = vec![id];
        while let Some(next) = stack.pop() {
            let Some(node) = self.node(next) else {
                continue;
            };
            if let Some(buffer) = node.as_text() {
                out.extend(buffer.rope().chunks());
            }
            stack.extend(node.children.iter().rev());
        }
        out
    }
}

/// Nodes taken out of a tree for good. Dropping tens of thousands of nodes (a rope each)
/// takes milliseconds, so whoever removes a large subtree on a thread that must not stall
/// hands this to another thread to drop ([`Removed::drop_elsewhere`]).
#[derive(Debug, Default)]
pub struct Removed {
    /// The boxes the tree held, moved out of it.
    #[allow(clippy::vec_box)]
    nodes: Vec<Box<Node>>,
}

impl Removed {
    /// The removed nodes, parents before children.
    pub fn iter(&self) -> impl Iterator<Item = &Node> {
        self.nodes.iter().map(|node| &**node)
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Add what another removal took out.
    pub fn extend(&mut self, other: Removed) {
        self.nodes.extend(other.nodes);
    }

    /// Free the nodes on another thread when there are enough of them for that to matter.
    pub fn drop_elsewhere(self) {
        crate::work::drop_elsewhere(self.nodes.len(), self);
    }
}

/// A subtree that is known to be exactly the live nodes with ids in `ranges`: a grafted
/// fragment, and fragments grafted below it since, with nothing else added, removed or
/// moved inside. Removing such a subtree needs no walk over its nodes, which for a page
/// would be tens of thousands of pointers to follow: its slots are emptied in order.
/// Any other change of structure inside it drops the record ([`Tree::disturb`]), and
/// removal then walks.
#[derive(Debug)]
struct Grafted {
    top: NodeId,
    /// Half-open id ranges, the top's first.
    ranges: Vec<(NodeId, NodeId)>,
}

impl Grafted {
    fn has(&self, id: NodeId) -> bool {
        self.ranges
            .iter()
            .any(|(start, end)| (*start..*end).contains(&id))
    }
}

#[derive(Debug)]
pub struct Tree {
    /// Indexed by node id.
    nodes: Vec<Slot>,
    ids: NodeIds,
    live: usize,
    /// The grafted subtrees still intact. Few: one per page shown.
    grafted: Vec<Grafted>,
    journal: VecDeque<TreeChange>,
    /// Sequence number of the first entry in `journal`.
    journal_start: u64,
}

fn unknown(id: NodeId) -> WireError {
    WireError::new(UNKNOWN_NODE, format!("no node {id}"))
}

impl Tree {
    /// The id of the root node.
    pub const ROOT: NodeId = 0;

    pub(crate) fn new() -> Tree {
        Tree {
            nodes: vec![Slot::Live(Box::new(Node {
                id: Tree::ROOT,
                parent: None,
                children: Vec::new(),
                name: "root".to_owned(),
                authority: Authority::Owned,
                kind: NodeKind::Root,
            }))],
            ids: NodeIds::starting_at(Tree::ROOT + 1),
            live: 1,
            grafted: Vec::new(),
            journal: VecDeque::new(),
            journal_start: 0,
        }
    }

    /// A tree of its own, outside any editor: no transaction log, no undo. Whoever holds it
    /// changes it directly. The engine keeps the window's interface in one.
    pub fn detached() -> Tree {
        Tree::new()
    }

    pub fn root(&self) -> &Node {
        match &self.nodes[0] {
            Slot::Live(node) => node,
            _ => unreachable!("the root is never removed"),
        }
    }

    /// The node with this id. `None` for an id never handed out and for a removed node.
    pub fn node(&self, id: NodeId) -> Option<&Node> {
        match self.nodes.get(usize::try_from(id).ok()?)? {
            Slot::Live(node) => Some(node),
            _ => None,
        }
    }

    fn node_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        match self.nodes.get_mut(usize::try_from(id).ok()?)? {
            Slot::Live(node) => Some(node),
            _ => None,
        }
    }

    /// Number of nodes, the root included. Removed nodes do not count.
    pub fn len(&self) -> usize {
        self.live
    }

    /// Never true: the root always exists.
    pub fn is_empty(&self) -> bool {
        false
    }

    /// One more than the largest id handed out so far.
    pub fn id_bound(&self) -> NodeId {
        self.ids.bound()
    }

    /// The source of this tree's node ids, for building a [`Fragment`] elsewhere.
    pub fn ids(&self) -> NodeIds {
        self.ids.clone()
    }

    /// Take `count` consecutive ids and make sure their slots exist. Returns the first.
    /// Ids another thread took in the meantime are skipped: their slots stay empty until a
    /// fragment fills them.
    fn take_ids(&mut self, count: u64) -> NodeId {
        let first = self.ids.take(count);
        self.reserve_slots(first + count);
        first
    }

    fn reserve_slots(&mut self, bound: NodeId) {
        let bound = bound as usize;
        if self.nodes.len() < bound {
            self.nodes.resize_with(bound, || Slot::Free);
        }
    }

    fn put(&mut self, node: Node) {
        crate::work::count(|work| work.nodes_built += 1);
        let at = node.id as usize;
        self.nodes[at] = Slot::Live(Box::new(node));
        self.live += 1;
    }

    /// All nodes in id (creation) order.
    pub fn iter(&self) -> impl Iterator<Item = &Node> {
        self.nodes.iter().filter_map(|slot| match slot {
            Slot::Live(node) => Some(&**node),
            _ => None,
        })
    }

    /// `id` and everything below it, parents before children, siblings in order.
    pub fn descendants(&self, id: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut stack = vec![id];
        while let Some(next) = stack.pop() {
            let Some(node) = self.node(next) else {
                continue;
            };
            out.push(next);
            stack.extend(node.children.iter().rev());
        }
        crate::work::count(|work| work.nodes_walked += out.len() as u64);
        out
    }

    /// The element data of node `id`, if it is an element.
    pub fn element(&self, id: NodeId) -> Option<&ElementData> {
        self.node(id)?.element()
    }

    /// Whether `node` is `ancestor` or somewhere below it.
    pub fn is_within(&self, node: NodeId, ancestor: NodeId) -> bool {
        self.ancestors(node).any(|n| n.id() == ancestor)
    }

    /// `node` and its ancestors, innermost first, ending with the root.
    pub fn ancestors(&self, node: NodeId) -> impl Iterator<Item = &Node> {
        std::iter::successors(self.node(node), |n| n.parent().and_then(|p| self.node(p)))
    }

    /// The rendered form of `document`: the first element among its children, which a
    /// renderer shows in place of the document's text leaf (`Editor::attach_document`).
    pub fn rendered_form(&self, document: NodeId) -> Option<NodeId> {
        let node = self.node(document)?;
        if !node.element()?.is_buffer_document() {
            return None;
        }
        node.children()
            .iter()
            .copied()
            .find(|child| self.element(*child).is_some())
    }

    /// Position of `id` among its parent's children.
    pub fn index_in_parent(&self, id: NodeId) -> Option<usize> {
        let parent = self.node(id)?.parent?;
        self.node(parent)?.children.iter().position(|c| *c == id)
    }

    /// The first element at or below `root` whose `id` attribute is `id`.
    pub fn element_by_id(&self, root: NodeId, id: &str) -> Option<NodeId> {
        self.descendants(root)
            .into_iter()
            .find(|node| self.element(*node).is_some_and(|e| e.id() == Some(id)))
    }

    /// The text of every leaf at or below `id`, in order: the subtree's text projection.
    pub fn text_content(&self, id: NodeId) -> String {
        let mut out = String::new();
        for node in self.descendants(id) {
            if let Some(buffer) = self.buffer(node) {
                out.extend(buffer.rope().chunks());
            }
        }
        out
    }

    /// The text leaf with this id: a buffer, or inline text.
    pub fn buffer(&self, id: NodeId) -> Option<&Buffer> {
        self.node(id)?.as_text()
    }

    /// Whether `id` is a buffer: a text leaf that is not inline text of some other element.
    /// On the editor's tree a buffer's parent is its `document` element; a leaf put directly
    /// under the root of a detached tree is a buffer with no document.
    pub fn is_buffer(&self, id: NodeId) -> bool {
        let Some(node) = self.node(id) else {
            return false;
        };
        node.as_text().is_some() && !self.is_inline_text(node)
    }

    /// Whether a text leaf is inline text: under an element that is not a buffer's
    /// `document` (a `document` element from content counts as any other, R58).
    fn is_inline_text(&self, node: &Node) -> bool {
        node.parent
            .and_then(|parent| self.element(parent))
            .is_some_and(|element| !element.is_buffer_document())
    }

    /// The `document` element that holds buffer `id`.
    pub fn document_of(&self, id: NodeId) -> Option<NodeId> {
        let node = self.node(id)?;
        node.as_text()?;
        let parent = node.parent?;
        self.element(parent)?.is_buffer_document().then_some(parent)
    }

    /// All buffers in id order. Inline text leaves are not buffers.
    pub fn buffers(&self) -> impl Iterator<Item = &Buffer> {
        self.iter()
            .filter(|node| !self.is_inline_text(node))
            .filter_map(Node::as_text)
    }

    pub(crate) fn buffer_mut(&mut self, id: NodeId) -> Option<&mut Buffer> {
        match &mut self.node_mut(id)?.kind {
            NodeKind::Text(buffer) => Some(buffer),
            _ => None,
        }
    }

    // ----- the change journal --------------------------------------------------------------

    /// The sequence number the next change will get. A reader keeps the value it has read up
    /// to and passes it to [`Tree::changes_since`].
    pub fn change_seq(&self) -> u64 {
        self.journal_start + self.journal.len() as u64
    }

    /// The changes with sequence numbers from `seq` on, oldest first. `None` if the journal
    /// no longer reaches back that far; the reader must then treat everything as changed.
    pub fn changes_since(&self, seq: u64) -> Option<impl Iterator<Item = &TreeChange>> {
        let skip = usize::try_from(seq.checked_sub(self.journal_start)?).ok()?;
        Some(self.journal.iter().skip(skip))
    }

    fn note(&mut self, change: TreeChange) {
        if self.journal.len() == JOURNAL_CAPACITY {
            self.journal.pop_front();
            self.journal_start += 1;
        }
        self.journal.push_back(change);
    }

    /// Note that the text of leaf `node` changed.
    pub(crate) fn note_text(&mut self, node: NodeId) {
        self.note(TreeChange::Text { node });
    }

    // ----- adding nodes --------------------------------------------------------------------

    fn check_parent(&self, parent: NodeId) -> Result<&Node, WireError> {
        let Some(parent_node) = self.node(parent) else {
            return Err(unknown(parent));
        };
        if !parent_node.kind.can_have_children() {
            return Err(WireError::new(
                NOT_A_CONTAINER,
                format!(
                    "node {parent} is a {} node and cannot have children",
                    parent_node.kind.name()
                ),
            ));
        }
        Ok(parent_node)
    }

    /// Add a node under `parent` at `index` (clamped; `usize::MAX` appends). `kind` is built
    /// from the new node's id.
    fn add_at(
        &mut self,
        parent: NodeId,
        index: usize,
        name: &str,
        kind: impl FnOnce(NodeId) -> NodeKind,
    ) -> Result<NodeId, WireError> {
        let authority = self.check_parent(parent)?.authority;
        self.disturb(parent);
        let id = self.take_ids(1);
        let siblings = &mut self.node_mut(parent).expect("checked").children;
        let index = index.min(siblings.len());
        siblings.insert(index, id);
        self.put(Node {
            id,
            parent: Some(parent),
            children: Vec::new(),
            name: name.to_owned(),
            authority,
            kind: kind(id),
        });
        self.note(TreeChange::Inserted { node: id, parent });
        Ok(id)
    }

    /// Append a node under `parent`. `kind` is built from the new node's id.
    pub(crate) fn add(
        &mut self,
        parent: NodeId,
        name: &str,
        kind: impl FnOnce(NodeId) -> NodeKind,
    ) -> Result<NodeId, WireError> {
        self.add_at(parent, usize::MAX, name, kind)
    }

    /// Append a buffer under `parent`: a `document` element holding one text leaf that starts
    /// with `text`. Both carry `name`. Returns `(leaf, document)`. The leaf gets the smaller
    /// id.
    pub(crate) fn add_document(
        &mut self,
        parent: NodeId,
        name: &str,
        text: &str,
    ) -> Result<(NodeId, NodeId), WireError> {
        let authority = self.check_parent(parent)?.authority;
        self.disturb(parent);
        let leaf = self.take_ids(2);
        let document = leaf + 1;
        self.put(Node {
            id: leaf,
            parent: Some(document),
            children: Vec::new(),
            name: name.to_owned(),
            authority,
            kind: NodeKind::Text(Buffer::with_text(leaf, text)),
        });
        self.put(Node {
            id: document,
            parent: Some(parent),
            children: vec![leaf],
            name: name.to_owned(),
            authority,
            kind: NodeKind::Element(ElementData {
                buffer_document: true,
                ..ElementData::new(DOCUMENT, &[])
            }),
        });
        self.node_mut(parent)
            .expect("checked")
            .children
            .push(document);
        self.note(TreeChange::Inserted {
            node: document,
            parent,
        });
        Ok((leaf, document))
    }

    /// Insert an element under `parent` at `index` (clamped to the number of children).
    /// On the editor's tree use `Editor::insert_element`, which logs the change.
    pub fn insert_element(
        &mut self,
        parent: NodeId,
        index: usize,
        name: &str,
        attrs: &[(&str, &str)],
    ) -> Result<NodeId, WireError> {
        self.add_at(parent, index, "", |_| {
            NodeKind::Element(ElementData::new(name, attrs))
        })
    }

    /// Append an element under `parent`.
    pub fn append_element(
        &mut self,
        parent: NodeId,
        name: &str,
        attrs: &[(&str, &str)],
    ) -> Result<NodeId, WireError> {
        self.insert_element(parent, usize::MAX, name, attrs)
    }

    /// Insert a text leaf holding `text` under `parent` at `index` (clamped). Below a
    /// `document` element it is a buffer's text; below any other element it is inline text.
    pub fn insert_text(
        &mut self,
        parent: NodeId,
        index: usize,
        text: &str,
    ) -> Result<NodeId, WireError> {
        self.add_at(parent, index, "", |id| {
            NodeKind::Text(Buffer::with_text(id, text))
        })
    }

    /// Append a text leaf holding `text` under `parent`.
    pub fn append_text(&mut self, parent: NodeId, text: &str) -> Result<NodeId, WireError> {
        self.insert_text(parent, usize::MAX, text)
    }

    /// Append the subtree `spec` describes under `parent`. Returns the id of its top node.
    pub fn append_subtree(&mut self, parent: NodeId, spec: &NodeSpec) -> Result<NodeId, WireError> {
        self.insert_subtree(parent, usize::MAX, spec)
    }

    /// Build the subtree `spec` describes under `parent` at `index` (clamped). Returns the
    /// id of its top node. On the editor's tree use `Editor::apply_batch`, which logs it.
    pub fn insert_subtree(
        &mut self,
        parent: NodeId,
        index: usize,
        spec: &NodeSpec,
    ) -> Result<NodeId, WireError> {
        match spec {
            NodeSpec::Text(text) => self.insert_text(parent, index, text),
            NodeSpec::Element {
                name,
                attrs,
                children,
            } => {
                let attrs: Vec<(&str, &str)> = attrs
                    .iter()
                    .map(|(name, value)| (name.as_str(), value.as_str()))
                    .collect();
                let id = self.insert_element(parent, index, name, &attrs)?;
                for child in children {
                    self.append_subtree(id, child)?;
                }
                Ok(id)
            }
        }
    }

    /// Attach a fragment under `parent` at `index` (clamped; `usize::MAX` appends). Returns
    /// the id of its top node. The fragment must have been built with this tree's ids
    /// ([`Tree::ids`]); one built for another tree is refused. This moves one pointer per
    /// node and notes one change, whatever the fragment's size.
    /// On the editor's tree use `Editor::attach_document`.
    pub fn graft(
        &mut self,
        parent: NodeId,
        index: usize,
        fragment: Fragment,
    ) -> Result<NodeId, WireError> {
        self.check_parent(parent)?;
        if !Arc::ptr_eq(&fragment.ids.0, &self.ids.0) {
            return Err(WireError::new(
                UNKNOWN_NODE,
                "the fragment was built with the ids of another tree",
            ));
        }
        let Fragment {
            base, mut nodes, ..
        } = fragment;
        let top = base;
        let count = nodes.len() as NodeId;
        self.reserve_slots(base + count);
        nodes[0].parent = Some(parent);
        self.live += nodes.len();
        for (slot, node) in self.nodes[base as usize..].iter_mut().zip(nodes) {
            debug_assert!(matches!(slot, Slot::Free), "the ids were taken for this");
            *slot = Slot::Live(node);
        }
        let siblings = &mut self.node_mut(parent).expect("checked").children;
        let index = index.min(siblings.len());
        siblings.insert(index, top);
        // Below an intact grafted subtree this one becomes part of it.
        let range = (base, base + count);
        match self.grafted.iter_mut().find(|g| g.has(parent)) {
            Some(around) => around.ranges.push(range),
            None => self.grafted.push(Grafted {
                top,
                ranges: vec![range],
            }),
        }
        self.note(TreeChange::Inserted { node: top, parent });
        Ok(top)
    }

    /// The structure at `id` is about to change in a way the records of grafted subtrees
    /// do not follow: a subtree that has `id` in it is no longer known to be intact.
    fn disturb(&mut self, id: NodeId) {
        if !self.grafted.is_empty() {
            self.grafted.retain(|g| !g.has(id));
        }
    }

    /// `id` and everything below it, parents before children. An intact grafted subtree
    /// is listed from its record, without visiting its nodes, so its siblings' order
    /// among the ids is not the document's.
    fn subtree(&self, id: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut walked = 0;
        let mut stack = vec![id];
        while let Some(next) = stack.pop() {
            if let Some(grafted) = self.grafted.iter().find(|g| g.top == next) {
                for (start, end) in &grafted.ranges {
                    out.extend(*start..*end);
                }
                continue;
            }
            let Some(node) = self.node(next) else {
                continue;
            };
            walked += 1;
            out.push(next);
            stack.extend(node.children.iter().rev());
        }
        crate::work::count(|work| work.nodes_walked += walked);
        out
    }

    // ----- changing nodes ------------------------------------------------------------------

    /// Give a node another name.
    pub(crate) fn rename(&mut self, id: NodeId, name: &str) -> bool {
        match self.node_mut(id) {
            Some(node) => {
                name.clone_into(&mut node.name);
                true
            }
            None => false,
        }
    }

    /// Set a node's authority level. New nodes take their parent's.
    pub fn set_authority(&mut self, id: NodeId, authority: Authority) -> bool {
        match self.node_mut(id) {
            Some(node) => {
                node.authority = authority;
                true
            }
            None => false,
        }
    }

    /// Set attribute `name` of element `id`, or remove it with `None`. Returns the old value.
    /// Setting an attribute to the value it has changes nothing and notes nothing.
    /// On the editor's tree use `Editor::set_attribute`, which logs the change.
    pub fn set_attr(
        &mut self,
        id: NodeId,
        name: &str,
        value: Option<&str>,
    ) -> Result<Option<String>, WireError> {
        let Some(node) = self.node_mut(id) else {
            return Err(unknown(id));
        };
        let NodeKind::Element(element) = &mut node.kind else {
            return Err(WireError::new(
                NOT_AN_ELEMENT,
                format!("node {id} is not an element"),
            ));
        };
        if element.attr(name) == value {
            return Ok(value.map(str::to_owned));
        }
        let old = element.set(name, value);
        self.note(TreeChange::Attr {
            node: id,
            name: name.to_owned(),
            old: old.clone(),
        });
        Ok(old)
    }

    /// Replace the whole text of leaf `id`. Returns whether anything changed. This is for
    /// trees outside an editor; an editor's text changes through transactions.
    pub fn set_text(&mut self, id: NodeId, text: &str) -> bool {
        let Some(buffer) = self.buffer_mut(id) else {
            return false;
        };
        if buffer.rope() == text {
            return false;
        }
        buffer.replace_all(text);
        self.note(TreeChange::Text { node: id });
        true
    }

    fn check_move(&self, id: NodeId, parent: NodeId) -> Result<NodeId, WireError> {
        let Some(old) = self.node(id).map(Node::parent) else {
            return Err(unknown(id));
        };
        let Some(old) = old else {
            return Err(WireError::new(
                CANNOT_REMOVE,
                "the root node cannot be moved",
            ));
        };
        let Some(target) = self.node(parent) else {
            return Err(unknown(parent));
        };
        if !target.kind.can_have_children() || self.descendants(id).contains(&parent) {
            return Err(WireError::new(
                NOT_A_CONTAINER,
                format!("node {id} cannot be moved into node {parent}"),
            ));
        }
        Ok(old)
    }

    /// Move `id`, with everything below it, to position `index` among `parent`'s children
    /// (clamped; counted after `id` has left its old place). Ids do not change. The root
    /// cannot be moved, and a node cannot be moved below itself. Returns the old parent and
    /// the old index. On the editor's tree use `Editor::move_node`, which logs the change.
    pub fn move_node(
        &mut self,
        id: NodeId,
        parent: NodeId,
        index: usize,
    ) -> Result<(NodeId, usize), WireError> {
        let old = self.check_move(id, parent)?;
        let old_index = self.index_in_parent(id).expect("has a parent");
        // A move to the place the node is: nothing changes and nothing is noted.
        if old == parent {
            let others = self.node(parent).map_or(0, |p| p.children.len()) - 1;
            if index.min(others) == old_index {
                return Ok((old, old_index));
            }
        }
        for touched in [id, old, parent] {
            self.disturb(touched);
        }
        let nodes = self.descendants(id);
        self.node_mut(old)
            .expect("the parent exists")
            .children
            .remove(old_index);
        let siblings = &mut self.node_mut(parent).expect("checked").children;
        let index = index.min(siblings.len());
        siblings.insert(index, id);
        self.node_mut(id).expect("checked").parent = Some(parent);
        self.note(TreeChange::Removed {
            node: id,
            parent: old,
            nodes,
        });
        self.note(TreeChange::Inserted { node: id, parent });
        Ok((old, old_index))
    }

    /// Move `id`, with everything below it, to the end of `parent`'s children.
    pub(crate) fn reparent(&mut self, id: NodeId, parent: NodeId) -> Result<(), WireError> {
        self.move_node(id, parent, usize::MAX).map(|_| ())
    }

    /// Unlink `id` from its parent. Returns the parent, the index it had and the ids of the
    /// subtree.
    fn unlink(&mut self, id: NodeId) -> Result<(NodeId, usize, Vec<NodeId>), WireError> {
        let Some(parent) = self.node(id).map(Node::parent) else {
            return Err(unknown(id));
        };
        let Some(parent) = parent else {
            return Err(WireError::new(
                CANNOT_REMOVE,
                "the root node cannot be removed",
            ));
        };
        let index = self.index_in_parent(id).expect("has a parent");
        // A grafted subtree that loses a node inside it is not intact any more; one that
        // goes whole is.
        self.grafted
            .retain(|g| g.top == id || !(g.has(id) || g.has(parent)));
        let nodes = self.subtree(id);
        self.node_mut(parent)
            .expect("the parent exists")
            .children
            .remove(index);
        self.note(TreeChange::Removed {
            node: id,
            parent,
            nodes: nodes.clone(),
        });
        Ok((parent, index, nodes))
    }

    /// Forget the records of grafted subtrees that have left the tree.
    fn forget_grafted(&mut self) {
        let nodes = &self.nodes;
        self.grafted
            .retain(|g| matches!(nodes.get(g.top as usize), Some(Slot::Live(_))));
    }

    /// Remove `id` and everything below it for good. Returns the removed nodes, parents
    /// before children. Their ids are not handed out again. The root cannot be removed.
    /// On the editor's tree use `Editor::remove_node` or `Editor::remove_subtree`.
    pub fn remove(&mut self, id: NodeId) -> Result<Removed, WireError> {
        let (_, _, nodes) = self.unlink(id)?;
        let removed: Vec<Box<Node>> = nodes
            .into_iter()
            .filter_map(|node| {
                match std::mem::replace(&mut self.nodes[node as usize], Slot::Free) {
                    Slot::Live(node) => Some(node),
                    _ => None,
                }
            })
            .collect();
        self.live -= removed.len();
        self.forget_grafted();
        Ok(Removed { nodes: removed })
    }

    /// Take `id` and everything below it out of the tree, keeping the nodes so that
    /// [`Tree::attach`] can put the same ones back. Returns the parent and the index it had.
    pub(crate) fn detach(&mut self, id: NodeId) -> Result<(NodeId, usize), WireError> {
        let (parent, index, nodes) = self.unlink(id)?;
        self.live -= nodes.len();
        for node in nodes {
            let slot = &mut self.nodes[node as usize];
            *slot = match std::mem::replace(slot, Slot::Free) {
                Slot::Live(node) => Slot::Detached(node),
                other => other,
            };
        }
        self.forget_grafted();
        Ok((parent, index))
    }

    /// Free for good the detached subtree whose top is `id`, unless a node of it is in
    /// `keep` (named by a step that undo or redo can still reach). `None`, changing nothing,
    /// when `id` is not the top of a detached subtree (not detached, or inside another
    /// detached subtree) or a node of it is kept.
    pub(crate) fn free_detached(
        &mut self,
        id: NodeId,
        keep: &std::collections::HashSet<NodeId>,
    ) -> Option<Removed> {
        let Some(Slot::Detached(top)) = self.nodes.get(id as usize) else {
            return None;
        };
        if let Some(parent) = top.parent {
            if let Some(Slot::Detached(above)) = self.nodes.get(parent as usize) {
                if above.children.contains(&id) {
                    return None;
                }
            }
        }
        let mut subtree = Vec::new();
        let mut stack = vec![id];
        while let Some(next) = stack.pop() {
            if let Some(Slot::Detached(node)) = self.nodes.get(next as usize) {
                subtree.push(next);
                stack.extend(node.children.iter().copied());
            }
        }
        if subtree.iter().any(|node| keep.contains(node)) {
            return None;
        }
        let nodes = subtree
            .into_iter()
            .filter_map(|node| {
                match std::mem::replace(&mut self.nodes[node as usize], Slot::Free) {
                    Slot::Detached(node) => Some(node),
                    _ => None,
                }
            })
            .collect();
        Some(Removed { nodes })
    }

    /// Whether `id` is detached: taken out by an undoable removal and kept for undo.
    pub fn is_detached(&self, id: NodeId) -> bool {
        matches!(self.nodes.get(id as usize), Some(Slot::Detached(_)))
    }

    /// Put a detached subtree back under `parent` at `index`. `false`, changing nothing, if
    /// `id` is not detached, is not the top of its detached subtree (its detached parent
    /// still lists it, spec/core/tree.md#R60, as [`Tree::free_detached`] checks), or
    /// `parent` is gone.
    pub(crate) fn attach(&mut self, id: NodeId, parent: NodeId, index: usize) -> bool {
        let Some(Slot::Detached(top)) = self.nodes.get(id as usize) else {
            return false;
        };
        if let Some(above) = top.parent {
            if let Some(Slot::Detached(above)) = self.nodes.get(above as usize) {
                if above.children.contains(&id) {
                    return false;
                }
            }
        }
        if self.check_parent(parent).is_err() {
            return false;
        }
        self.disturb(parent);
        // Bring the subtree back to life, parents first.
        let mut stack = vec![id];
        while let Some(next) = stack.pop() {
            let slot = &mut self.nodes[next as usize];
            *slot = match std::mem::replace(slot, Slot::Free) {
                Slot::Detached(node) => {
                    stack.extend(node.children.iter().copied());
                    self.live += 1;
                    Slot::Live(node)
                }
                other => other,
            };
        }
        self.node_mut(id).expect("just revived").parent = Some(parent);
        let siblings = &mut self.node_mut(parent).expect("checked").children;
        let index = index.min(siblings.len());
        siblings.insert(index, id);
        self.note(TreeChange::Inserted { node: id, parent });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(tree: &mut Tree, parent: NodeId, name: &str) -> NodeId {
        tree.add(parent, name, |id| NodeKind::Text(Buffer::new(id)))
            .unwrap()
    }

    fn group(tree: &mut Tree, parent: NodeId, name: &str) -> NodeId {
        tree.add(parent, name, |_| {
            NodeKind::Element(ElementData::new("group", &[]))
        })
        .unwrap()
    }

    // spec: core/tree#R1, core/tree#R2, core/tree#R5, core/tree#R11, core/tree#R16
    #[test]
    fn nodes_form_one_tree_with_stable_ids() {
        let mut tree = Tree::new();
        assert_eq!(tree.root().kind().name(), "root");
        let a = text(&mut tree, Tree::ROOT, "a");
        let group_id = group(&mut tree, Tree::ROOT, "group");
        let b = text(&mut tree, group_id, "b");
        assert_eq!((a, group_id, b), (1, 2, 3));
        assert_eq!(tree.len(), 4);
        assert_eq!(tree.root().children(), [a, group_id]);
        assert_eq!(tree.node(b).unwrap().parent(), Some(group_id));
        assert_eq!(tree.node(b).unwrap().name(), "b");
        assert_eq!(tree.buffer(b).unwrap().id(), b);
        assert!(tree.buffer(group_id).is_none());
        assert!(tree.node(9).is_none());
        assert_eq!(tree.descendants(Tree::ROOT), [0, a, group_id, b]);
        assert_eq!(tree.descendants(group_id), [group_id, b]);
        assert_eq!(tree.iter().count(), 4);
        assert_eq!(tree.id_bound(), 4);
    }

    // spec: core/tree#R7, core/tree#R21
    #[test]
    fn only_the_root_and_elements_take_children() {
        let mut tree = Tree::new();
        let a = text(&mut tree, Tree::ROOT, "a");
        let err = tree.append_element(a, "div", &[]).unwrap_err();
        assert_eq!(err.kind, NOT_A_CONTAINER);
        let err = tree.append_element(42, "div", &[]).unwrap_err();
        assert_eq!(err.kind, UNKNOWN_NODE);
        assert_eq!(tree.len(), 2, "failed adds allocate no id");
    }

    // spec: core/tree#R1, core/tree#R2, core/tree#R3, core/tree#R6, core/tree#R15, core/tree#R26
    #[test]
    fn removal_takes_the_subtree_and_never_reuses_ids() {
        let mut tree = Tree::new();
        let a = text(&mut tree, Tree::ROOT, "a");
        let group_id = group(&mut tree, Tree::ROOT, "group");
        let b = text(&mut tree, group_id, "b");
        let inner = group(&mut tree, group_id, "inner");
        let c = text(&mut tree, inner, "c");

        let removed = tree.remove(group_id).unwrap();
        let ids: Vec<NodeId> = removed.iter().map(Node::id).collect();
        assert_eq!(ids, [group_id, b, inner, c]);
        assert_eq!(tree.len(), 2);
        assert_eq!(tree.root().children(), [a]);
        for id in ids {
            assert!(tree.node(id).is_none());
            assert!(tree.buffer(id).is_none());
        }
        assert_eq!(tree.descendants(Tree::ROOT), [0, a]);
        assert_eq!(tree.iter().count(), 2);

        // A removed node is unknown, as a parent too, and its id stays retired.
        assert_eq!(tree.remove(group_id).unwrap_err().kind, UNKNOWN_NODE);
        assert_eq!(
            tree.append_element(group_id, "x", &[]).unwrap_err().kind,
            UNKNOWN_NODE
        );
        let d = text(&mut tree, Tree::ROOT, "d");
        assert_eq!(d, c + 1);
        assert_eq!(tree.remove(Tree::ROOT).unwrap_err().kind, CANNOT_REMOVE);
        assert!(tree.rename(a, "renamed"));
        assert_eq!(tree.node(a).unwrap().name(), "renamed");
        assert!(!tree.rename(b, "gone"));
    }

    // spec: core/tree#R1, core/tree#R25
    #[test]
    fn a_node_moves_with_its_subtree_and_keeps_its_id() {
        let mut tree = Tree::new();
        let a = text(&mut tree, Tree::ROOT, "a");
        let group_id = group(&mut tree, Tree::ROOT, "group");
        let inner = group(&mut tree, group_id, "inner");

        tree.reparent(a, inner).unwrap();
        assert_eq!(tree.root().children(), [group_id]);
        assert_eq!(tree.node(a).unwrap().parent(), Some(inner));
        assert_eq!(tree.descendants(Tree::ROOT), [0, group_id, inner, a]);
        assert_eq!(tree.len(), 4);

        // Not below itself, not into a text node, not the root, not unknown nodes.
        let kind = |result: Result<(), WireError>| result.unwrap_err().kind;
        assert_eq!(kind(tree.reparent(group_id, inner)), NOT_A_CONTAINER);
        assert_eq!(kind(tree.reparent(group_id, group_id)), NOT_A_CONTAINER);
        assert_eq!(kind(tree.reparent(inner, a)), NOT_A_CONTAINER);
        assert_eq!(kind(tree.reparent(Tree::ROOT, group_id)), CANNOT_REMOVE);
        assert_eq!(kind(tree.reparent(9, group_id)), UNKNOWN_NODE);
        assert_eq!(kind(tree.reparent(a, 9)), UNKNOWN_NODE);
        assert_eq!(tree.descendants(Tree::ROOT), [0, group_id, inner, a]);
    }

    // spec: core/tree#R10, core/tree#R12, core/tree#R14, core/tree#R17
    #[test]
    fn a_buffer_is_a_document_element_with_one_leaf() {
        let mut tree = Tree::new();
        let (leaf, document) = tree.add_document(Tree::ROOT, "notes", "hello").unwrap();
        assert_eq!((leaf, document), (1, 2));
        assert_eq!(tree.node(leaf).unwrap().parent(), Some(document));
        assert_eq!(tree.node(document).unwrap().children(), [leaf]);
        assert_eq!(tree.document_of(leaf), Some(document));
        assert_eq!(tree.node(document).unwrap().role(), Some(Role::Document));
        assert_eq!(tree.node(leaf).unwrap().authority(), Authority::Owned);
        assert!(tree.is_buffer(leaf));
        assert!(!tree.is_buffer(document));

        // Text below any other element is inline text, not a buffer.
        let p = tree.append_element(Tree::ROOT, "p", &[]).unwrap();
        let words = tree.append_text(p, " world").unwrap();
        assert!(!tree.is_buffer(words));
        assert_eq!(tree.document_of(words), None);
        assert_eq!(tree.buffers().map(Buffer::id).collect::<Vec<_>>(), [leaf]);
        assert_eq!(tree.buffer(words).unwrap().text(), " world");
        assert_eq!(tree.text_content(Tree::ROOT), "hello world");
    }

    // spec: core/tree#R8, core/tree#R9, core/tree#R10, core/tree#R18, core/tree#R20, core/tree#R23
    // spec: core/tree#R44
    #[test]
    fn elements_have_attributes_and_roles() {
        let mut tree = Tree::detached();
        let a = tree
            .append_element(Tree::ROOT, "a", &[("href", "x"), ("class", "one two")])
            .unwrap();
        let element = tree.element(a).unwrap();
        assert_eq!(element.local_name(), "a");
        assert_eq!(element.attr("href"), Some("x"));
        assert!(element.has_class("two") && !element.has_class("three"));
        assert_eq!(element.role(), Some(Role::Link));

        assert_eq!(tree.set_attr(a, "id", Some("link")).unwrap(), None);
        assert_eq!(tree.element_by_id(Tree::ROOT, "link"), Some(a));
        assert_eq!(
            tree.set_attr(a, "role", Some("button")).unwrap(),
            None,
            "no role attribute before"
        );
        assert_eq!(tree.node(a).unwrap().role(), Some(Role::Button));
        assert_eq!(
            tree.set_attr(a, "href", None).unwrap(),
            Some("x".to_owned())
        );
        assert_eq!(tree.element(a).unwrap().attr("href"), None);
        let leaf = tree.append_text(a, "t").unwrap();
        assert_eq!(
            tree.set_attr(leaf, "id", Some("x")).unwrap_err().kind,
            NOT_AN_ELEMENT
        );
        // New nodes take their parent's authority.
        assert!(tree.set_authority(a, Authority::Mirrored));
        let child = tree.append_element(a, "b", &[]).unwrap();
        assert_eq!(tree.node(child).unwrap().authority(), Authority::Mirrored);
    }

    #[test]
    // spec: core/tree#R51
    fn of_an_attribute_named_twice_the_first_is_kept() {
        let element = ElementData::new("a", &[("href", "x"), ("class", "c"), ("href", "y")]);
        let attrs: Vec<(&str, &str)> = element.attrs().collect();
        assert_eq!(attrs, [("href", "x"), ("class", "c")]);
        let ids = Tree::detached().ids();
        let spec = NodeSpec::Element {
            name: "p".to_owned(),
            attrs: vec![
                ("id".to_owned(), "1".to_owned()),
                ("id".to_owned(), "2".to_owned()),
            ],
            children: Vec::new(),
        };
        let fragment = Fragment::build(&ids, spec, Authority::Owned);
        let top = fragment.node(fragment.top()).unwrap().element().unwrap();
        assert_eq!(top.attrs().collect::<Vec<_>>(), [("id", "1")]);
    }

    #[test]
    // spec: core/tree#R48
    fn a_move_to_where_the_node_is_notes_nothing() {
        let mut tree = Tree::detached();
        let div = tree.append_element(Tree::ROOT, "div", &[]).unwrap();
        let a = tree.append_element(div, "a", &[]).unwrap();
        let b = tree.append_element(div, "b", &[]).unwrap();
        let seq = tree.change_seq();
        assert_eq!(tree.move_node(a, div, 0).unwrap(), (div, 0));
        // `b` is last: any index past the others puts it back there.
        assert_eq!(tree.move_node(b, div, usize::MAX).unwrap(), (div, 1));
        assert_eq!(tree.change_seq(), seq, "nothing noted");
        assert_eq!(tree.node(div).unwrap().children(), [a, b]);
        // A real move is noted as before.
        assert_eq!(tree.move_node(a, div, 1).unwrap(), (div, 0));
        assert_eq!(tree.node(div).unwrap().children(), [b, a]);
        assert_eq!(tree.change_seq(), seq + 2);
    }

    // spec: core/tree#R58
    #[test]
    fn a_document_element_from_content_makes_no_buffer() {
        let mut tree = Tree::new();
        let (leaf, _) = tree.add_document(Tree::ROOT, "notes", "hello").unwrap();
        // `div > document > "x"`, as a page's `<document>` element or a batch's content.
        let spec = NodeSpec::Element {
            name: "div".into(),
            attrs: Vec::new(),
            children: vec![NodeSpec::Element {
                name: DOCUMENT.into(),
                attrs: Vec::new(),
                children: vec![NodeSpec::Text("x".into())],
            }],
        };
        let div = tree.append_subtree(Tree::ROOT, &spec).unwrap();
        let document = tree.node(div).unwrap().children()[0];
        let x = tree.node(document).unwrap().children()[0];
        assert!(!tree.is_buffer(x));
        assert_eq!(tree.document_of(x), None);
        assert_eq!(tree.rendered_form(document), None);
        assert_eq!(tree.buffers().map(Buffer::id).collect::<Vec<_>>(), [leaf]);
        // An element named `document` made by hand is no buffer's either.
        let by_hand = tree.append_element(Tree::ROOT, DOCUMENT, &[]).unwrap();
        let y = tree.append_text(by_hand, "y").unwrap();
        assert!(!tree.is_buffer(y));
        assert_eq!(tree.buffers().count(), 1);
    }

    // spec: core/tree#R60
    #[test]
    fn only_the_top_of_a_detached_subtree_is_attached() {
        let mut tree = Tree::detached();
        let a = tree.append_element(Tree::ROOT, "a", &[]).unwrap();
        let b = tree.append_element(a, "b", &[]).unwrap();
        let c = tree.append_text(b, "c").unwrap();
        tree.detach(a).unwrap();
        // b is detached but its detached parent still lists it: attaching it would give it
        // two parents once a is attached.
        let seq = tree.change_seq();
        assert!(!tree.attach(b, Tree::ROOT, 0));
        assert!(tree.is_detached(b) && tree.is_detached(c));
        assert_eq!(tree.change_seq(), seq);
        assert!(tree.attach(a, Tree::ROOT, 0));
        assert_eq!(tree.node(b).unwrap().parent(), Some(a));
        assert_eq!(tree.root().children(), [a]);
    }

    #[test]
    // spec: core/tree#R49
    fn text_under_the_root_of_a_detached_tree_is_a_buffer_without_a_document() {
        let mut tree = Tree::detached();
        let leaf = tree.append_text(Tree::ROOT, "x").unwrap();
        assert!(tree.is_buffer(leaf));
        assert_eq!(tree.document_of(leaf), None);
    }

    // spec: core/tree#R22, core/tree#R23, core/tree#R24, core/tree#R26, core/tree#R32
    // spec: core/tree#R33, core/tree#R34, core/tree#R44
    #[test]
    fn the_journal_notes_every_change_and_forgets_old_ones() {
        let mut tree = Tree::detached();
        let start = tree.change_seq();
        let div = tree.append_element(Tree::ROOT, "div", &[]).unwrap();
        let leaf = tree.append_text(div, "a").unwrap();
        tree.set_attr(div, "class", Some("x")).unwrap();
        tree.set_attr(div, "class", Some("x")).unwrap();
        assert!(tree.set_text(leaf, "b"));
        assert!(!tree.set_text(leaf, "b"));
        tree.remove(div).unwrap();
        let changes: Vec<TreeChange> = tree.changes_since(start).unwrap().cloned().collect();
        assert_eq!(
            changes,
            [
                TreeChange::Inserted {
                    node: div,
                    parent: Tree::ROOT
                },
                TreeChange::Inserted {
                    node: leaf,
                    parent: div
                },
                TreeChange::Attr {
                    node: div,
                    name: "class".to_owned(),
                    old: None
                },
                TreeChange::Text { node: leaf },
                TreeChange::Removed {
                    node: div,
                    parent: Tree::ROOT,
                    nodes: vec![div, leaf]
                },
            ]
        );
        assert_eq!(tree.changes_since(tree.change_seq()).unwrap().count(), 0);

        // A reader that falls too far behind is told to start over.
        let div = tree.append_element(Tree::ROOT, "div", &[]).unwrap();
        for i in 0..JOURNAL_CAPACITY + 10 {
            tree.set_attr(div, "n", Some(&i.to_string())).unwrap();
        }
        assert!(tree.changes_since(start).is_none());
        let recent = tree.change_seq() - 3;
        assert_eq!(tree.changes_since(recent).unwrap().count(), 3);
    }

    fn el(name: &str, attrs: &[(&str, &str)], children: Vec<NodeSpec>) -> NodeSpec {
        NodeSpec::Element {
            name: name.to_owned(),
            attrs: attrs
                .iter()
                .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()))
                .collect(),
            children,
        }
    }

    fn words(text: &str) -> NodeSpec {
        NodeSpec::Text(text.to_owned())
    }

    /// A list of `items` items, each a `li` with a text: `1 + 2 * items` nodes.
    fn list(items: usize) -> NodeSpec {
        el(
            "ul",
            &[],
            (0..items)
                .map(|i| el("li", &[], vec![words(&format!("item {i}"))]))
                .collect(),
        )
    }

    /// Every live node is reachable from the root exactly once, through a parent that
    /// lists it, and the count of live nodes is right.
    fn assert_consistent(tree: &Tree) {
        let reachable = tree.descendants(Tree::ROOT);
        let mut sorted = reachable.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), reachable.len(), "a node is listed twice");
        let live: Vec<NodeId> = tree.iter().map(Node::id).collect();
        assert_eq!(sorted, live, "live nodes and reachable nodes differ");
        assert_eq!(tree.len(), live.len());
        for node in tree.iter() {
            for child in node.children() {
                assert_eq!(tree.node(*child).unwrap().parent(), Some(node.id()));
            }
        }
        // What the records of grafted subtrees say is what a walk finds.
        for grafted in &tree.grafted {
            let mut walked = tree.descendants(grafted.top);
            walked.sort_unstable();
            let mut recorded = tree.subtree(grafted.top);
            recorded.sort_unstable();
            assert_eq!(walked, recorded, "a stale record of a grafted subtree");
        }
    }

    // spec: core/tree#P1, core/tree#R4, core/tree#R5, core/tree#R20, core/tree#R45
    #[test]
    // spec: core/tree#R28, core/tree#R29, core/tree#R50
    fn a_fragment_is_built_on_another_thread_and_grafted_in_one_step() {
        let mut tree = Tree::detached();
        let host = tree.append_element(Tree::ROOT, "div", &[]).unwrap();
        let ids = tree.ids();
        let fragment =
            std::thread::spawn(move || Fragment::build(&ids, list(1000), Authority::Mirrored))
                .join()
                .unwrap();
        assert_eq!(fragment.len(), 2001);
        let top = fragment.top();
        assert_eq!(
            fragment.node(top).unwrap().element().unwrap().local_name(),
            "ul"
        );
        assert_eq!(fragment.node(top).unwrap().parent(), None);
        assert_eq!(fragment.text_content(top + 1), "item 0");
        assert!(fragment.node(top + 2001).is_none() && fragment.node(0).is_none());

        // The tree goes on handing out ids of its own; they do not collide.
        let other = tree.append_element(Tree::ROOT, "p", &[]).unwrap();
        assert_eq!(other, top + 2001);
        assert!(tree.node(top).is_none(), "not in the tree yet");
        assert_eq!(tree.len(), 3);

        let seq = tree.change_seq();
        crate::work::take_work();
        assert_eq!(tree.graft(host, usize::MAX, fragment).unwrap(), top);
        let work = crate::work::take_work();
        assert_eq!(
            (work.nodes_built, work.nodes_walked),
            (0, 0),
            "grafting builds and visits no node"
        );
        let changes: Vec<TreeChange> = tree.changes_since(seq).unwrap().cloned().collect();
        assert_eq!(
            changes,
            [TreeChange::Inserted {
                node: top,
                parent: host
            }],
            "one change, whatever the size"
        );
        assert_eq!(tree.len(), 2004);
        assert_eq!(tree.node(host).unwrap().children(), [top]);
        assert_eq!(tree.node(top).unwrap().parent(), Some(host));
        assert_eq!(tree.node(top).unwrap().children().len(), 1000);
        let last = tree.node(top).unwrap().children()[999];
        assert_eq!(tree.text_content(last), "item 999");
        assert_eq!(tree.node(last).unwrap().authority(), Authority::Mirrored);
        let leaf = tree.node(last).unwrap().children()[0];
        assert_eq!(tree.buffer(leaf).unwrap().id(), leaf);
        assert_eq!(tree.id_bound(), top + 2002);
        assert_consistent(&tree);

        // A fragment built with another tree's ids is refused and nothing changes.
        let stranger = Fragment::build(&Tree::detached().ids(), list(1), Authority::Owned);
        assert_eq!(
            tree.graft(host, 0, stranger).unwrap_err().kind,
            UNKNOWN_NODE
        );
        let fragment = Fragment::build(&tree.ids(), list(1), Authority::Owned);
        assert_eq!(
            tree.graft(leaf, 0, fragment).unwrap_err().kind,
            NOT_A_CONTAINER
        );
        assert_eq!(tree.len(), 2004);
        assert_consistent(&tree);
    }

    // spec: core/tree#P2, core/tree#R30
    #[test]
    fn an_intact_grafted_subtree_is_removed_without_a_walk() {
        let mut tree = Tree::detached();
        let host = tree.append_element(Tree::ROOT, "div", &[]).unwrap();
        let graft = |tree: &mut Tree, parent: NodeId, items: usize| {
            let fragment = Fragment::build(&tree.ids(), list(items), Authority::Owned);
            tree.graft(parent, usize::MAX, fragment).unwrap()
        };

        // Intact, with a second fragment grafted inside it (a stylesheet under its link).
        let top = graft(&mut tree, host, 500);
        let inner = tree.node(top).unwrap().children()[7];
        let more = graft(&mut tree, inner, 3);
        assert_consistent(&tree);
        crate::work::take_work();
        let removed = tree.remove(top).unwrap();
        assert_eq!(crate::work::take_work().nodes_walked, 0);
        assert_eq!(removed.len(), 1001 + 7);
        assert!(tree.node(top).is_none() && tree.node(more).is_none());
        assert_eq!(tree.len(), 2);
        assert_consistent(&tree);

        // Removed through an ancestor: still no walk of the fragment.
        let top = graft(&mut tree, host, 500);
        crate::work::take_work();
        assert_eq!(tree.remove(host).unwrap().len(), 1002);
        assert_eq!(
            crate::work::take_work().nodes_walked,
            1,
            "the ancestor only"
        );
        assert!(tree.node(top).is_none());
        assert_consistent(&tree);

        // Changed inside: the record is dropped and removal walks, with the same result.
        let host = tree.append_element(Tree::ROOT, "div", &[]).unwrap();
        for change in 0..5 {
            let top = graft(&mut tree, host, 20);
            let items = tree.node(top).unwrap().children().to_vec();
            let expected = match change {
                0 => {
                    tree.append_text(items[3], "added").unwrap();
                    42
                }
                1 => {
                    tree.remove(items[3]).unwrap();
                    39
                }
                2 => {
                    tree.move_node(items[3], host, 0).unwrap();
                    39
                }
                3 => {
                    let (parent, index) = tree.detach(items[3]).unwrap();
                    assert!(tree.attach(items[3], parent, index));
                    41
                }
                _ => {
                    let outside = tree.append_element(host, "p", &[]).unwrap();
                    tree.move_node(outside, items[3], 0).unwrap();
                    42
                }
            };
            assert_consistent(&tree);
            crate::work::take_work();
            assert_eq!(tree.remove(top).unwrap().len(), expected, "change {change}");
            assert_eq!(
                crate::work::take_work().nodes_walked,
                expected as u64,
                "change {change}"
            );
            assert_consistent(&tree);
        }
    }

    /// Grafts, removals and every other change of structure in a random order: the tree
    /// stays one tree and the records of grafted subtrees stay true.
    // spec: core/tree#R27, core/tree#R30
    #[test]
    fn grafted_records_survive_random_changes() {
        let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut random = move |below: usize| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((seed >> 33) as usize) % below.max(1)
        };
        let mut tree = Tree::detached();
        let mut detached: Vec<NodeId> = Vec::new();
        tree.append_element(Tree::ROOT, "div", &[]).unwrap();
        for _ in 0..1500 {
            let live: Vec<NodeId> = tree.iter().map(Node::id).collect();
            let elements: Vec<NodeId> = live
                .iter()
                .copied()
                .filter(|id| tree.node(*id).unwrap().kind().can_have_children())
                .collect();
            let any = live[random(live.len())];
            let parent = elements[random(elements.len())];
            match random(8) {
                0 | 1 => {
                    let fragment = Fragment::build(&tree.ids(), list(random(6)), Authority::Owned);
                    tree.graft(parent, random(4), fragment).unwrap();
                }
                2 => {
                    tree.insert_element(parent, random(4), "p", &[]).unwrap();
                }
                3 => {
                    tree.insert_text(parent, random(4), "t").unwrap();
                }
                4 => {
                    let _ = tree.move_node(any, parent, random(4));
                }
                5 => {
                    // Keep the tree from emptying out too often.
                    if tree.len() > 20 {
                        let _ = tree.remove(any);
                    }
                }
                6 => {
                    if tree.detach(any).is_ok() {
                        detached.push(any);
                    }
                }
                _ => {
                    if let Some(node) = detached.pop() {
                        tree.attach(node, parent, random(4));
                    }
                }
            }
            assert_consistent(&tree);
        }
        assert!(tree.len() > 1);
    }

    // spec: core/tree#R3, core/tree#R6, core/tree#R27
    #[test]
    fn a_detached_subtree_comes_back_with_the_same_ids() {
        let mut tree = Tree::detached();
        let first = tree.append_element(Tree::ROOT, "p", &[]).unwrap();
        let div = tree.append_element(Tree::ROOT, "div", &[]).unwrap();
        let leaf = tree.append_text(div, "text").unwrap();
        let last = tree.append_element(Tree::ROOT, "p", &[]).unwrap();

        assert_eq!(tree.detach(div).unwrap(), (Tree::ROOT, 1));
        assert_eq!(tree.len(), 3);
        assert!(tree.node(div).is_none() && tree.node(leaf).is_none());
        assert_eq!(tree.root().children(), [first, last]);
        assert_eq!(tree.detach(div).unwrap_err().kind, UNKNOWN_NODE);

        assert!(tree.attach(div, Tree::ROOT, 1));
        assert_eq!(tree.len(), 5);
        assert_eq!(tree.root().children(), [first, div, last]);
        assert_eq!(tree.node(leaf).unwrap().parent(), Some(div));
        assert_eq!(tree.buffer(leaf).unwrap().text(), "text");
        assert!(!tree.attach(div, Tree::ROOT, 0), "it is not detached now");
    }
}
