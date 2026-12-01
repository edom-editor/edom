//! What protocol version 3 lets the Lisp side ask of the core besides edits and node
//! queries (docs/reference/protocol.md §7): making a buffer, listing the buffers, what `run-command`
//! answers with, and the `elements` query, which lists the elements of a subtree that have
//! a role or a name. Running a command for an invocation is
//! [`Editor::run_command_for_invoke`], next to the rest of command dispatch.
//!
//! See docs/design/decisions/protocol-3.md.

use edom_protocol::{error_kind, BufferId, ElementMatch, Value, WireError};

use crate::editor::Editor;
use crate::minibuffer::MINIBUFFER_ACTIVE;
use crate::project::Projection;
use crate::tree::{ElementData, NodeId, Role};

/// The most elements one `elements` query returns, whatever limit it asks for.
pub const ELEMENTS_MAX: usize = 1000;
/// The most nodes one `elements` query visits before it answers with what it has and a
/// cursor. This bounds the time one query holds the editor's thread on a large page.
pub const ELEMENTS_VISIT_MAX: usize = 50_000;

fn int(n: u64) -> Value {
    Value::Int(i64::try_from(n).unwrap_or(i64::MAX))
}

fn opt_int(n: Option<u64>) -> Value {
    n.map_or_else(Value::nil, int)
}

/// Which elements a query wants, with the role names resolved.
enum Wanted<'a> {
    Roles(Vec<Role>),
    Tags(&'a [String]),
}

impl Wanted<'_> {
    fn takes(&self, element: &ElementData) -> bool {
        match self {
            Wanted::Roles(roles) => element.role().is_some_and(|role| roles.contains(&role)),
            Wanted::Tags(tags) => tags.iter().any(|tag| tag == element.local_name()),
        }
    }
}

impl Editor {
    /// A name no buffer has: `name`, or `name<2>`, `name<3>`, ... for the first number that
    /// is free. This is how a buffer that visits no file gets a name of its own; buffers
    /// that visit files are told apart by their directories instead.
    pub fn unique_buffer_name(&self, name: &str) -> String {
        crate::text::unique_name(name, |candidate| self.find_buffer(candidate).is_some())
    }

    /// Make a buffer in the current workspace that visits no file, named `name` or, if a
    /// buffer has that name, `name<N>` ([`Editor::unique_buffer_name`]), holding `text`.
    /// With `show` it becomes the buffer of the selected window, which fails while a prompt
    /// is open; nothing is created then. Returns its id and its name. Like every buffer
    /// creation this is not a transaction: undo does not remove the buffer.
    pub fn create_named_buffer(
        &mut self,
        name: &str,
        text: &str,
        show: bool,
    ) -> Result<(BufferId, String), WireError> {
        if name.is_empty() {
            return Err(WireError::new(
                error_kind::BAD_MESSAGE,
                "a buffer needs a name",
            ));
        }
        if show && self.minibuffer().is_some() {
            return Err(WireError::new(
                MINIBUFFER_ACTIVE,
                "Cannot show a new buffer while the minibuffer is active",
            ));
        }
        let name = self.unique_buffer_name(name);
        let id = self.create_text_node(self.workspace, &name, text)?;
        if show {
            self.switch_to_buffer(id)?;
            if self.depth == 0 {
                self.windows_after_command();
            }
        }
        Ok((id, name))
    }

    /// What the `buffers` query answers: `(ID "name")` for every buffer in creation order.
    /// The minibuffer is left out.
    pub(crate) fn buffer_list(&self) -> Value {
        let minibuffer = self.minibuffer_buffer();
        Value::List(
            self.buffers()
                .into_iter()
                .filter(|id| Some(*id) != minibuffer)
                .map(|id| {
                    Value::List(vec![
                        int(id),
                        Value::Str(self.buffer_name(id).unwrap_or("").to_owned()),
                    ])
                })
                .collect(),
        )
    }

    /// What `run-command` answers with once the command has run: `(REV PROMPT)`, the
    /// revision of `buffer` now (`()` if the command removed it) and whether a prompt is
    /// open.
    pub fn command_result(&self, buffer: BufferId) -> Value {
        Value::List(vec![
            opt_int(self.buffer(buffer).map(|b| b.rev())),
            Value::Bool(self.minibuffer().is_some()),
        ])
    }

    /// Where the text below `node` starts in a projection: the start of the first leaf at
    /// or below it that the projection has. Returns the nodes looked at with it.
    fn start_in(&self, projection: &Projection, node: NodeId) -> (Option<usize>, usize) {
        let mut looked = 0;
        let mut stack = vec![node];
        while let Some(next) = stack.pop() {
            looked += 1;
            if let Some(segment) = projection.segment_of(next) {
                return (Some(segment.start), looked);
            }
            if let Some(found) = self.tree.node(next) {
                stack.extend(found.children().iter().rev());
            }
        }
        (None, looked)
    }

    /// Answer an `elements` query (docs/reference/protocol.md §7): the elements below `root` (the
    /// document of `buffer` when `None`) that `matching` selects, in document order.
    ///
    /// The answer is `((ITEM ...) NEXT)`. An item is `(ID "tag" ROLE START ATTRS)`: `START`
    /// is where the element's text starts in the text of `buffer`, or `()`; `ATTRS` holds
    /// those of the attributes named in `attrs` that the element has. The walk stops after
    /// `limit` items (at most [`ELEMENTS_MAX`]) or [`ELEMENTS_VISIT_MAX`] nodes; `NEXT` is
    /// then the node to pass as `after` to go on, and `()` once the subtree is exhausted.
    pub(crate) fn query_elements(
        &self,
        buffer: BufferId,
        root: Option<NodeId>,
        matching: &ElementMatch,
        attrs: &[String],
        limit: u64,
        after: Option<NodeId>,
    ) -> Result<Value, WireError> {
        let unknown =
            |node: NodeId| WireError::new(error_kind::UNKNOWN_NODE, format!("no node {node}"));
        let root = match root {
            Some(root) => root,
            None => {
                self.buf(buffer)?;
                self.tree
                    .document_of(buffer)
                    .ok_or_else(|| unknown(buffer))?
            }
        };
        if self.tree.node(root).is_none() {
            return Err(unknown(root));
        }
        let wanted = match matching {
            ElementMatch::Tag(tags) => Wanted::Tags(tags),
            ElementMatch::Role(names) => Wanted::Roles(
                names
                    .iter()
                    .map(|name| {
                        Role::from_name(name).ok_or_else(|| {
                            WireError::new(
                                error_kind::BAD_MESSAGE,
                                format!("no role is named {name:?}"),
                            )
                        })
                    })
                    .collect::<Result<_, _>>()?,
            ),
        };
        let limit = usize::try_from(limit)
            .unwrap_or(usize::MAX)
            .clamp(1, ELEMENTS_MAX);

        // The walk is a stack of (node, index of its next child to visit). Going on after
        // a cursor rebuilds the stack the walk had when it had just visited that node.
        let mut stack: Vec<(NodeId, usize)> = match after {
            None => vec![(root, 0)],
            Some(cursor) => {
                if self.tree.node(cursor).is_none() {
                    return Err(unknown(cursor));
                }
                let mut frames = vec![(cursor, 0)];
                let mut at = cursor;
                while at != root {
                    let place = self
                        .tree
                        .node(at)
                        .and_then(|node| node.parent())
                        .zip(self.tree.index_in_parent(at));
                    let Some((parent, index)) = place else {
                        return Err(WireError::new(
                            error_kind::OUT_OF_RANGE,
                            format!("node {cursor} is not below node {root}"),
                        ));
                    };
                    frames.push((parent, index + 1));
                    at = parent;
                }
                frames.reverse();
                frames
            }
        };

        let projection = self.page_projection(buffer);
        let mut items = Vec::new();
        let mut visited = 0;
        let mut last = None;
        while items.len() < limit && visited < ELEMENTS_VISIT_MAX {
            let Some((parent, index)) = stack.last_mut() else {
                break;
            };
            let child = self
                .tree
                .node(*parent)
                .and_then(|node| node.children().get(*index).copied());
            let Some(child) = child else {
                stack.pop();
                continue;
            };
            *index += 1;
            visited += 1;
            last = Some(child);
            stack.push((child, 0));
            let Some(element) = self.tree.element(child) else {
                continue;
            };
            if !wanted.takes(element) {
                continue;
            }
            let start = projection.and_then(|projection| {
                let (start, looked) = self.start_in(projection, child);
                visited += looked;
                start
            });
            items.push(Value::List(vec![
                int(child),
                Value::Str(element.local_name().to_owned()),
                element
                    .role()
                    .map_or_else(Value::nil, |role| Value::Str(role.name().to_owned())),
                opt_int(start.map(|start| start as u64)),
                Value::List(
                    attrs
                        .iter()
                        .filter_map(|name| {
                            element.attr(name).map(|value| {
                                Value::List(vec![
                                    Value::Str(name.clone()),
                                    Value::Str(value.to_owned()),
                                ])
                            })
                        })
                        .collect(),
                ),
            ]));
        }
        crate::work::count(|work| work.nodes_walked += visited as u64);
        let more = stack.iter().any(|(node, index)| {
            self.tree
                .node(*node)
                .is_some_and(|node| node.children().len() > *index)
        });
        Ok(Value::List(vec![
            Value::List(items),
            if more { opt_int(last) } else { Value::nil() },
        ]))
    }
}
