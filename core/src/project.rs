//! Text projection: any subtree read as one text, with a mapping both ways between offsets
//! in that text and `(node, offset)` positions in the tree.
//!
//! The projection of a subtree is the text of its leaves in document order. Elements that
//! start a block (a paragraph, a list item, a buffer's `document`) begin on a line of their
//! own, `br` breaks the line, and elements that are never shown (`head`, `style`, `script`,
//! anything with a `hidden` attribute) contribute nothing. The line breaks between blocks
//! belong to no leaf. This is what motions and search run on when the content is not one
//! buffer: a rendered page is edited by nobody, but point moves through its projection.
//!
//! Which elements are blocks is decided by local name here, not by computed style: `core`
//! does not depend on the style crate. A page that turns a `span` into a block with CSS still
//! projects it inline.
//!
//! A projection is built on demand and is valid for the tree it was built from;
//! [`Projection::is_current`] reads the tree's change journal to tell whether anything that
//! went into it has changed since.
//!
//! Building one visits every node below the root, so for a page it is not done on the
//! editor's thread: the thread that fetched the page projects the [`Fragment`] it built
//! ([`Projection::of_fragment`]) and the editor takes the result as the projection of the
//! document the fragment is attached to. The projection also lists the links in it, so
//! going from link to link is a binary search and not a walk over the page.

use crate::tree::{Fragment, Node, NodeId, NodeKind, Role, Tree, TreeChange, DOCUMENT};

/// What a projection needs to know of a node.
pub(crate) enum Seen<'a> {
    Text(TextOf<'a>),
    Element {
        name: &'a str,
        /// It has a `hidden` attribute.
        hidden: bool,
        /// Its role is [`Role::Link`].
        link: bool,
        children: &'a [NodeId],
    },
    Other {
        children: &'a [NodeId],
    },
}

/// The text of a leaf, wherever it is kept.
pub(crate) enum TextOf<'a> {
    Rope(&'a ropey::Rope),
    Str(&'a str),
}

/// Where a projection reads nodes from: a tree, a fragment not yet in one, or a
/// description of nodes kept elsewhere (the mirror thread's copy of a web page,
/// [`crate::web`]). The rules of projection are the same for all of them because there is
/// one walk, [`Builder::walk`].
pub(crate) trait Nodes {
    fn see(&self, id: NodeId) -> Option<Seen<'_>>;
}

fn see_node(node: &Node) -> Seen<'_> {
    match node.kind() {
        NodeKind::Text(buffer) => Seen::Text(TextOf::Rope(buffer.rope())),
        NodeKind::Element(element) => Seen::Element {
            name: element.local_name(),
            hidden: element.attr("hidden").is_some(),
            link: element.role() == Some(Role::Link),
            children: node.children(),
        },
        _ => Seen::Other {
            children: node.children(),
        },
    }
}

impl Nodes for Tree {
    fn see(&self, id: NodeId) -> Option<Seen<'_>> {
        self.node(id).map(see_node)
    }
}

impl Nodes for Fragment {
    fn see(&self, id: NodeId) -> Option<Seen<'_>> {
        self.node(id).map(see_node)
    }
}

/// A place in the tree: before character `offset` of text leaf `node`. For a buffer this is
/// `(buffer id, point)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Position {
    pub node: NodeId,
    pub offset: usize,
}

impl Position {
    pub fn new(node: NodeId, offset: usize) -> Position {
        Position { node, offset }
    }
}

/// One leaf's share of a projection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment {
    /// The text leaf.
    pub node: NodeId,
    /// Where its text starts in the projection, in characters.
    pub start: usize,
    /// Its length in characters.
    pub len: usize,
}

/// The text of a subtree and where each leaf's text is in it.
#[derive(Debug, Clone)]
pub struct Projection {
    root: NodeId,
    text: String,
    len_chars: usize,
    /// In document order, so sorted by `start`.
    segments: Vec<Segment>,
    /// The segments' leaves by id, with their index in `segments`.
    by_node: Vec<(NodeId, usize)>,
    /// The links that have text in the projection, with where their text starts, sorted.
    links: Vec<(usize, NodeId)>,
    /// The tree's change sequence number when this was built or last checked.
    seq: u64,
}

/// Whether a projection depends on the attribute `name` of an element: `hidden` takes the
/// element's text out, and `role` and `href` decide whether it is listed as a link.
pub(crate) fn attribute_matters(name: &str) -> bool {
    matches!(name, "hidden" | "role" | "href")
}

/// Elements that are never shown, whatever a stylesheet says about them.
fn is_hidden(name: &str) -> bool {
    matches!(
        name,
        "head" | "style" | "script" | "title" | "meta" | "link" | "template" | "noscript" | "base"
    )
}

/// Whether an element with this local name starts and ends a line in a text projection:
/// the block-level elements of HTML and the core's own `document`, `workspace` and `group`.
pub fn is_block_element(name: &str) -> bool {
    is_block(name)
}

fn is_block(name: &str) -> bool {
    matches!(
        name,
        DOCUMENT
            | "workspace"
            | "group"
            | "html"
            | "body"
            | "div"
            | "p"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "ul"
            | "ol"
            | "li"
            | "dl"
            | "dt"
            | "dd"
            | "pre"
            | "blockquote"
            | "section"
            | "article"
            | "aside"
            | "header"
            | "footer"
            | "nav"
            | "main"
            | "figure"
            | "figcaption"
            | "address"
            | "hr"
            | "form"
            | "fieldset"
            | "table"
            | "thead"
            | "tbody"
            | "tfoot"
            | "tr"
            | "caption"
            | "details"
            | "summary"
    )
}

struct Builder<'a, N: Nodes> {
    tree: &'a N,
    text: String,
    len_chars: usize,
    segments: Vec<Segment>,
    links: Vec<(usize, NodeId)>,
    visited: u64,
}

impl<N: Nodes> Builder<'_, N> {
    /// End the current line, unless the text is empty or already at the start of a line.
    fn break_line(&mut self) {
        if !self.text.is_empty() && !self.text.ends_with('\n') {
            self.text.push('\n');
            self.len_chars += 1;
        }
    }

    /// Project the subtree at `root`, with an explicit stack: a tree of any depth (a
    /// mirrored page nests as deep as its patches make it) cannot overflow the editor
    /// thread's stack (spec/core/tree.md#R55).
    fn walk(&mut self, root: NodeId) {
        let mut stack = vec![Step::Enter(root)];
        while let Some(step) = stack.pop() {
            let id = match step {
                Step::Enter(id) => id,
                Step::Leave {
                    id,
                    block,
                    link,
                    first,
                } => {
                    // A link with text: its text starts where its first leaf does.
                    if link {
                        if let Some(segment) = self.segments.get(first) {
                            self.links.push((segment.start, id));
                        }
                    }
                    if block {
                        self.break_line();
                    }
                    continue;
                }
            };
            self.enter(id, &mut stack);
        }
    }

    /// Project node `id` itself, pushing what is to be walked after it onto `stack`.
    fn enter(&mut self, id: NodeId, stack: &mut Vec<Step>) {
        let tree = self.tree;
        let Some(node) = tree.see(id) else {
            return;
        };
        self.visited += 1;
        match node {
            Seen::Text(text) => {
                let start = self.len_chars;
                let len = match text {
                    TextOf::Rope(rope) => {
                        self.text.extend(rope.chunks());
                        rope.len_chars()
                    }
                    TextOf::Str(text) => {
                        self.text.push_str(text);
                        text.chars().count()
                    }
                };
                self.len_chars += len;
                self.segments.push(Segment {
                    node: id,
                    start,
                    len,
                });
            }
            Seen::Element {
                name,
                hidden,
                link,
                children,
            } => {
                if is_hidden(name) || hidden {
                    return;
                }
                if name == "br" {
                    self.text.push('\n');
                    self.len_chars += 1;
                    return;
                }
                let block = is_block(name);
                if block {
                    self.break_line();
                }
                // A document with a rendered form keeps that form's projection in its own
                // leaf (`Editor::attach_document`); the leaf is not content a second time.
                let is_element =
                    |child: &NodeId| matches!(tree.see(*child), Some(Seen::Element { .. }));
                let rendered = name == DOCUMENT && children.iter().any(is_element);
                let first = self.segments.len();
                stack.push(Step::Leave {
                    id,
                    block,
                    link,
                    first,
                });
                for child in children.iter().rev() {
                    if rendered && !is_element(child) {
                        continue;
                    }
                    stack.push(Step::Enter(*child));
                }
            }
            Seen::Other { children } => {
                stack.extend(children.iter().rev().map(|child| Step::Enter(*child)));
            }
        }
    }
}

/// One step of [`Builder::walk`]: project a node, or finish an element whose children
/// have been projected.
enum Step {
    Enter(NodeId),
    Leave {
        id: NodeId,
        block: bool,
        link: bool,
        first: usize,
    },
}

impl Projection {
    /// Project the subtree at `root`. An unknown node projects to the empty text.
    pub fn of(tree: &Tree, root: NodeId) -> Projection {
        Projection::build(tree, root, tree.change_seq())
    }

    /// Project a fragment that is not in a tree yet. Once the fragment is attached as the
    /// rendered form of a document this is the projection of that document
    /// (`Editor::attach_fragment` takes it as such).
    pub fn of_fragment(fragment: &Fragment) -> Projection {
        Projection::build(fragment, fragment.top(), 0)
    }

    /// Project nodes kept outside a tree. Like [`Projection::of_fragment`], the result
    /// becomes the projection of a document with [`Projection::adopt`].
    pub(crate) fn of_nodes<N: Nodes>(nodes: &N, root: NodeId) -> Projection {
        Projection::build(nodes, root, 0)
    }

    fn build<N: Nodes>(tree: &N, root: NodeId, seq: u64) -> Projection {
        let mut builder = Builder {
            tree,
            text: String::new(),
            len_chars: 0,
            segments: Vec::new(),
            links: Vec::new(),
            visited: 0,
        };
        builder.walk(root);
        crate::work::count(|work| work.nodes_projected += builder.visited);
        // The line break that would end the last block separates nothing.
        if builder.text.ends_with('\n')
            && builder
                .segments
                .last()
                .is_none_or(|s| s.start + s.len < builder.len_chars)
        {
            builder.text.pop();
            builder.len_chars -= 1;
        }
        let mut by_node: Vec<(NodeId, usize)> = builder
            .segments
            .iter()
            .enumerate()
            .map(|(index, segment)| (segment.node, index))
            .collect();
        by_node.sort_unstable();
        builder.links.sort_unstable();
        Projection {
            root,
            text: builder.text,
            len_chars: builder.len_chars,
            segments: builder.segments,
            by_node,
            links: builder.links,
            seq,
        }
    }

    /// Make this, the projection of a fragment, the projection of the document `root` the
    /// fragment has just been attached to as its rendered form. The two are the same text:
    /// the document's own leaf is not part of its projection.
    pub(crate) fn adopt(&mut self, tree: &Tree, root: NodeId) {
        self.root = root;
        self.seq = tree.change_seq();
    }

    /// The links (elements with [`Role::Link`]) that have text in the projection, each with
    /// the offset its text starts at, sorted by offset and then by id. A hidden link, or
    /// one with no text below it, is not listed.
    pub fn links(&self) -> &[(usize, NodeId)] {
        &self.links
    }

    /// The node this is the projection of.
    pub fn root(&self) -> NodeId {
        self.root
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// Length of the text in characters.
    pub fn len_chars(&self) -> usize {
        self.len_chars
    }

    /// The leaves that contributed, in document order.
    pub fn segments(&self) -> &[Segment] {
        &self.segments
    }

    /// The segment of leaf `node`, if the leaf is part of the projection.
    pub fn segment_of(&self, node: NodeId) -> Option<Segment> {
        let at = self
            .by_node
            .binary_search_by_key(&node, |(id, _)| *id)
            .ok()?;
        Some(self.segments[self.by_node[at].1])
    }

    /// The tree position of projected offset `offset` (clamped to the text): the leaf it
    /// falls in and the offset there. Where one leaf ends and the next begins on the same
    /// line, the position is the start of the second: a cursor on a link's first character
    /// is in the link. An offset on a line break between blocks is the end of the leaf
    /// before it. `None` when the projection has no leaves.
    pub fn position(&self, offset: usize) -> Option<Position> {
        let offset = offset.min(self.len_chars);
        // The last segment that starts at or before `offset`.
        let after = self.segments.partition_point(|s| s.start <= offset);
        let index = after.saturating_sub(1);
        let segment = *self.segments.get(index)?;
        Some(Position {
            node: segment.node,
            offset: offset.saturating_sub(segment.start).min(segment.len),
        })
    }

    /// The projected offset of a tree position. For a text leaf of the projection that is
    /// its start plus the offset (clamped to the leaf). For an element it is where the first
    /// leaf below it starts. `None` for anything that is not in the projection.
    pub fn offset(&self, tree: &Tree, position: Position) -> Option<usize> {
        if let Some(segment) = self.segment_of(position.node) {
            return Some(segment.start + position.offset.min(segment.len));
        }
        self.range_of(tree, position.node).map(|(start, _)| start)
    }

    /// The projected range `[start, end)` that the text below element `node` covers, if any
    /// of it is in the projection.
    pub fn range_of(&self, tree: &Tree, node: NodeId) -> Option<(usize, usize)> {
        if let Some(segment) = self.segment_of(node) {
            return Some((segment.start, segment.start + segment.len));
        }
        tree.element(node)?;
        if !tree.is_within(node, self.root) {
            return None;
        }
        let mut range: Option<(usize, usize)> = None;
        for id in tree.descendants(node) {
            if let Some(segment) = self.segment_of(id) {
                let end = segment.start + segment.len;
                range = Some(match range {
                    Some((start, old_end)) => (start.min(segment.start), old_end.max(end)),
                    None => (segment.start, end),
                });
            }
        }
        range
    }

    /// Whether the tree still projects to this: nothing at or below the root has been
    /// inserted, removed, hidden or had its text changed since it was built. Reads the
    /// change journal from where this projection was built; `false` if the journal no
    /// longer reaches back that far.
    pub fn is_current(&self, tree: &Tree) -> bool {
        if tree.node(self.root).is_none() {
            return false;
        }
        let Some(changes) = tree.changes_since(self.seq) else {
            return false;
        };
        for change in changes {
            let stale = match change {
                TreeChange::Text { node } => self.segment_of(*node).is_some(),
                TreeChange::Inserted { parent, .. } | TreeChange::Removed { parent, .. } => {
                    tree.is_within(*parent, self.root)
                }
                TreeChange::Attr { node, name, .. } => {
                    attribute_matters(name) && tree.is_within(*node, self.root)
                }
            };
            if stale {
                return false;
            }
        }
        true
    }

    /// Note that the journal has been read up to now and nothing in it concerns this
    /// projection, so the next [`Projection::is_current`] starts from here.
    pub(crate) fn mark_current(&mut self, tree: &Tree) {
        self.seq = tree.change_seq();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::NodeSpec;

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

    fn text(text: &str) -> NodeSpec {
        NodeSpec::Text(text.to_owned())
    }

    // spec: core/tree#R55
    #[test]
    fn a_tree_of_any_depth_is_projected_without_recursion() {
        // 200,000 nested elements: one stack frame each would overflow a test thread's.
        let mut tree = Tree::detached();
        let mut at = Tree::ROOT;
        for _ in 0..200_000 {
            at = tree.append_element(at, "span", &[]).unwrap();
        }
        tree.append_text(at, "deep").unwrap();
        let top = tree.root().children()[0];
        let projection = Projection::of(&tree, top);
        assert_eq!(projection.text(), "deep");
    }

    fn page() -> (Tree, NodeId) {
        let mut tree = Tree::detached();
        let spec = el(
            "html",
            &[],
            vec![
                el("head", &[], vec![el("title", &[], vec![text("T")])]),
                el(
                    "body",
                    &[],
                    vec![
                        el("h1", &[], vec![text("Title")]),
                        el(
                            "p",
                            &[],
                            vec![
                                text("one "),
                                el("a", &[("href", "x")], vec![text("two")]),
                                text(" three"),
                                el("br", &[], vec![]),
                                text("four"),
                            ],
                        ),
                        el("div", &[("hidden", "")], vec![text("unseen")]),
                        el("ul", &[], vec![el("li", &[], vec![text("item")])]),
                    ],
                ),
            ],
        );
        let root = tree.append_subtree(Tree::ROOT, &spec).unwrap();
        (tree, root)
    }

    fn leaf(tree: &Tree, root: NodeId, content: &str) -> NodeId {
        tree.descendants(root)
            .into_iter()
            .find(|id| tree.buffer(*id).is_some_and(|b| b.text() == content))
            .unwrap()
    }

    #[test]
    fn blocks_are_lines_and_hidden_elements_are_left_out() {
        let (tree, root) = page();
        let projection = Projection::of(&tree, root);
        assert_eq!(projection.text(), "Title\none two three\nfour\nitem");
        assert_eq!(projection.len_chars(), 29);
        assert_eq!(projection.segments().len(), 6);
    }

    #[test]
    fn offsets_map_to_positions_and_back() {
        let (tree, root) = page();
        let projection = Projection::of(&tree, root);
        let title = leaf(&tree, root, "Title");
        let one = leaf(&tree, root, "one ");
        let two = leaf(&tree, root, "two");
        let three = leaf(&tree, root, " three");
        let item = leaf(&tree, root, "item");

        // Every offset maps to a position that maps back to it.
        for offset in 0..=projection.len_chars() {
            let position = projection.position(offset).unwrap();
            assert_eq!(projection.offset(&tree, position), Some(offset), "{offset}");
        }
        assert_eq!(projection.position(0), Some(Position::new(title, 0)));
        assert_eq!(projection.position(5), Some(Position::new(title, 5)));
        assert_eq!(projection.position(6), Some(Position::new(one, 0)));
        // The boundary between two leaves on one line is the start of the second.
        assert_eq!(projection.position(10), Some(Position::new(two, 0)));
        assert_eq!(projection.position(12), Some(Position::new(two, 2)));
        assert_eq!(projection.position(13), Some(Position::new(three, 0)));
        assert_eq!(projection.position(29), Some(Position::new(item, 4)));
        assert_eq!(projection.position(999), Some(Position::new(item, 4)));

        // Positions in a leaf clamp to it; elements map to their first leaf.
        assert_eq!(
            projection.offset(&tree, Position::new(two, 99)),
            Some(13),
            "clamped to the leaf"
        );
        let link = tree.node(two).unwrap().parent().unwrap();
        assert_eq!(projection.offset(&tree, Position::new(link, 0)), Some(10));
        assert_eq!(projection.range_of(&tree, link), Some((10, 13)));
        assert_eq!(projection.offset(&tree, Position::new(Tree::ROOT, 0)), None);
        let unseen = leaf(&tree, root, "unseen");
        assert_eq!(projection.offset(&tree, Position::new(unseen, 0)), None);
    }

    // spec: core/tree#R34
    #[test]
    fn a_projection_knows_when_the_tree_has_moved_on() {
        let (mut tree, root) = page();
        let projection = Projection::of(&tree, root);
        assert!(projection.is_current(&tree));

        // Changes elsewhere do not concern it.
        let other = tree.append_element(Tree::ROOT, "p", &[]).unwrap();
        let other_leaf = tree.append_text(other, "x").unwrap();
        tree.set_text(other_leaf, "y");
        tree.set_attr(other, "hidden", Some("")).unwrap();
        assert!(projection.is_current(&tree));

        // A class is not content; a text change, `hidden`, an insertion and a removal are.
        let two = leaf(&tree, root, "two");
        let link = tree.node(two).unwrap().parent().unwrap();
        tree.set_attr(link, "class", Some("seen")).unwrap();
        assert!(projection.is_current(&tree));
        tree.set_text(two, "2");
        assert!(!projection.is_current(&tree));

        let projection = Projection::of(&tree, root);
        tree.set_attr(link, "hidden", Some("")).unwrap();
        assert!(!projection.is_current(&tree));
        let projection = Projection::of(&tree, root);
        assert_eq!(projection.text(), "Title\none  three\nfour\nitem");
        tree.append_text(link, "more").unwrap();
        assert!(!projection.is_current(&tree));
        let projection = Projection::of(&tree, root);
        tree.remove(link).unwrap();
        assert!(!projection.is_current(&tree));

        // A reader the journal has left behind starts over.
        let projection = Projection::of(&tree, root);
        // More changes than the journal keeps (16,384).
        for i in 0..20_000 {
            tree.set_attr(other, "n", Some(&i.to_string())).unwrap();
        }
        assert!(!projection.is_current(&tree));
    }

    #[test]
    fn a_fragment_projects_to_what_its_document_will() {
        use crate::tree::{Authority, Fragment};

        // The same content attached as the rendered form of a document, and as a fragment.
        let (page_tree, page_root) = page();
        let spec = |tree: &Tree, root: NodeId| -> NodeSpec {
            fn copy(tree: &Tree, id: NodeId) -> NodeSpec {
                let node = tree.node(id).unwrap();
                match node.kind() {
                    NodeKind::Text(buffer) => NodeSpec::Text(buffer.text()),
                    _ => NodeSpec::Element {
                        name: node.element().unwrap().local_name().to_owned(),
                        attrs: node
                            .element()
                            .unwrap()
                            .attrs()
                            .map(|(n, v)| (n.to_owned(), v.to_owned()))
                            .collect(),
                        children: node.children().iter().map(|c| copy(tree, *c)).collect(),
                    },
                }
            }
            copy(tree, root)
        };
        let mut tree = Tree::detached();
        let (leaf, document) = tree.add_document(Tree::ROOT, "page", "").unwrap();
        let fragment = Fragment::build(
            &tree.ids(),
            spec(&page_tree, page_root),
            Authority::Mirrored,
        );
        crate::work::take_work();
        let mut early = Projection::of_fragment(&fragment);
        // Counted for the thread that did it; the title and the hidden text are not visited.
        let projected = crate::work::take_work().nodes_projected;
        assert!(projected > 10 && projected < fragment.len() as u64);
        let top = tree.graft(document, usize::MAX, fragment).unwrap();
        early.adopt(&tree, document);
        let late = Projection::of(&tree, document);
        assert_eq!(early.text(), "Title\none two three\nfour\nitem");
        assert_eq!(early.text(), late.text());
        assert_eq!(early.len_chars(), late.len_chars());
        assert_eq!(early.segments(), late.segments());
        assert_eq!(early.links(), late.links());
        assert_eq!(early.root(), document);
        assert!(early.is_current(&tree));
        assert!(
            early.segment_of(leaf).is_none(),
            "the document's leaf is not content"
        );
        assert_eq!(early.range_of(&tree, top), Some((0, 29)));
    }

    #[test]
    fn the_links_with_text_are_listed_in_order() {
        let mut tree = Tree::detached();
        let link = |href: &str, children: Vec<NodeSpec>| el("a", &[("href", href)], children);
        let spec = el(
            "body",
            &[],
            vec![
                el("p", &[], vec![text("see "), link("one", vec![text("one")])]),
                // No text, hidden, not a link, a link by role, nested links.
                link("empty", vec![]),
                el(
                    "div",
                    &[("hidden", "")],
                    vec![link("unseen", vec![text("unseen")])],
                ),
                el("a", &[], vec![text(" anchor ")]),
                el("span", &[("role", "link")], vec![text("by role")]),
                el(
                    "p",
                    &[],
                    vec![link(
                        "outer",
                        vec![link("inner", vec![text("in")]), text("out")],
                    )],
                ),
            ],
        );
        let root = tree.append_subtree(Tree::ROOT, &spec).unwrap();
        let projection = Projection::of(&tree, root);
        assert_eq!(projection.text(), "see one\n anchor by role\ninout");
        let found: Vec<(usize, String)> = projection
            .links()
            .iter()
            .map(|(start, node)| {
                let element = tree.element(*node).unwrap();
                (
                    *start,
                    element
                        .attr("href")
                        .unwrap_or(element.local_name())
                        .to_owned(),
                )
            })
            .collect();
        assert_eq!(
            found,
            [
                (4, "one".to_owned()),
                (16, "span".to_owned()),
                (24, "outer".to_owned()),
                (24, "inner".to_owned()),
            ]
        );
        // What the list says is what asking each link gives.
        for (start, node) in projection.links() {
            assert_eq!(projection.range_of(&tree, *node).unwrap().0, *start);
        }
    }

    #[test]
    fn an_empty_subtree_projects_to_nothing() {
        let mut tree = Tree::detached();
        let div = tree.append_element(Tree::ROOT, "div", &[]).unwrap();
        let projection = Projection::of(&tree, div);
        assert_eq!(projection.text(), "");
        assert_eq!(projection.position(0), None);
        assert_eq!(Projection::of(&tree, 99).text(), "");
    }
}
