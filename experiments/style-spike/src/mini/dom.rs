//! An arena DOM that we own: element nodes with attributes, and text leaves.
//!
//! This is the stand-in for edom's tree in options 1 and 3. Ids are indices we allocate and
//! never reuse, as in `core/src/tree.rs`. Nothing here knows about Stylo or Taffy.

use html5ever::tendril::TendrilSink;
use markup5ever::{LocalName, QualName};
use markup5ever_rcdom::{Handle, NodeData, RcDom};

pub type NodeId = u32;

#[derive(Debug)]
pub enum Kind {
    Document,
    Element(Element),
    Text(String),
}

#[derive(Debug)]
pub struct Element {
    pub name: QualName,
    pub attrs: Vec<(QualName, String)>,
}

impl Element {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(n, _)| &*n.local == name)
            .map(|(_, v)| v.as_str())
    }

    pub fn set_attr(&mut self, name: &str, value: &str) {
        match self.attrs.iter_mut().find(|(n, _)| &*n.local == name) {
            Some((_, v)) => *v = value.to_owned(),
            None => self.attrs.push((
                QualName::new(None, markup5ever::ns!(), LocalName::from(name)),
                value.to_owned(),
            )),
        }
    }

    pub fn tag(&self) -> &str {
        &self.name.local
    }

    pub fn classes(&self) -> impl Iterator<Item = &str> {
        self.attr("class").unwrap_or("").split_ascii_whitespace()
    }
}

#[derive(Debug)]
pub struct Node {
    pub id: NodeId,
    pub parent: Option<NodeId>,
    pub children: Vec<NodeId>,
    pub kind: Kind,
}

impl Node {
    pub fn element(&self) -> Option<&Element> {
        match &self.kind {
            Kind::Element(e) => Some(e),
            _ => None,
        }
    }

    pub fn text(&self) -> Option<&str> {
        match &self.kind {
            Kind::Text(t) => Some(t),
            _ => None,
        }
    }
}

#[derive(Debug)]
pub struct Dom {
    pub nodes: Vec<Node>,
}

impl Dom {
    pub const ROOT: NodeId = 0;

    pub fn new() -> Dom {
        Dom {
            nodes: vec![Node {
                id: 0,
                parent: None,
                children: Vec::new(),
                kind: Kind::Document,
            }],
        }
    }

    pub fn add(&mut self, parent: NodeId, kind: Kind) -> NodeId {
        let id = self.nodes.len() as NodeId;
        self.nodes.push(Node {
            id,
            parent: Some(parent),
            children: Vec::new(),
            kind,
        });
        self.nodes[parent as usize].children.push(id);
        id
    }

    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id as usize]
    }

    pub fn element_mut(&mut self, id: NodeId) -> &mut Element {
        match &mut self.nodes[id as usize].kind {
            Kind::Element(e) => e,
            _ => panic!("node {id} is not an element"),
        }
    }

    pub fn by_id(&self, id: &str) -> Option<NodeId> {
        self.nodes
            .iter()
            .find(|n| n.element().is_some_and(|e| e.attr("id") == Some(id)))
            .map(|n| n.id)
    }

    pub fn by_tag(&self, tag: &str) -> Vec<NodeId> {
        self.nodes
            .iter()
            .filter(|n| n.element().is_some_and(|e| e.tag() == tag))
            .map(|n| n.id)
            .collect()
    }

    /// The text below `id`, concatenated.
    pub fn text_content(&self, id: NodeId) -> String {
        let mut out = String::new();
        let mut stack = vec![id];
        while let Some(next) = stack.pop() {
            let node = self.node(next);
            if let Kind::Text(t) = &node.kind {
                out.push_str(t);
            }
            stack.extend(node.children.iter().rev());
        }
        out
    }

    /// Position of `id` among its parent's children.
    pub fn index_in_parent(&self, id: NodeId) -> Option<usize> {
        let parent = self.node(id).parent?;
        self.node(parent).children.iter().position(|c| *c == id)
    }

    /// Parse an HTML document with html5ever (into its reference `RcDom`) and copy the result
    /// into the arena. A production version would implement html5ever's `TreeSink` on the arena
    /// directly, as blitz-html does on blitz-dom.
    pub fn parse_html(html: &str) -> Dom {
        let rc = html5ever::parse_document(RcDom::default(), Default::default()).one(html);
        let mut dom = Dom::new();
        fn copy(dom: &mut Dom, parent: NodeId, handle: &Handle) {
            let id = match &handle.data {
                NodeData::Document => parent,
                NodeData::Element { name, attrs, .. } => dom.add(
                    parent,
                    Kind::Element(Element {
                        name: name.clone(),
                        attrs: attrs
                            .borrow()
                            .iter()
                            .map(|a| (a.name.clone(), a.value.to_string()))
                            .collect(),
                    }),
                ),
                NodeData::Text { contents } => {
                    dom.add(parent, Kind::Text(contents.borrow().to_string()));
                    return;
                }
                _ => return,
            };
            for child in handle.children.borrow().iter() {
                copy(dom, id, child);
            }
        }
        copy(&mut dom, Dom::ROOT, &rc.document);
        dom
    }
}

impl Default for Dom {
    fn default() -> Self {
        Dom::new()
    }
}
