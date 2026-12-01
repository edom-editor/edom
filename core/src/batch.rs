//! Batches that edit the tree as well as text (docs/reference/protocol.md §7 `ops`), the node queries,
//! and what a transaction reports to hooks.
//!
//! A batch of only text operations takes the path it always took ([`Editor::edit`]). A
//! batch with `insert-node`, `remove-node`, `move-node`, `set-attr` or `set-position` in it is
//! applied here: operation by operation, each seeing the result of the one before, and then
//! logged as **one** transaction whose changes are the text changes and the tree changes in
//! the order they were made. If any operation fails, everything the batch did is taken back
//! and nothing is logged.

use edom_protocol::{
    error_kind, BufferId, ChangeKind, Effect, InvokeId, NodeRef, Op, Query, TreeEdit, TxnSource,
    TxnSummary, Value, WireError,
};

use crate::buffer::{wire_pos, Change, Recorder};
use crate::editor::Editor;
use crate::principal::RequestKind;
use crate::project::Position;
use crate::tree::{Authority, NodeId, NodeKind, NodeSpec, Tree, DOCUMENT, NOT_A_CONTAINER};
use crate::txn::{Group, Transaction, TxnKind};

/// What an applied batch reports back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Batch {
    /// The buffer's revision after the batch.
    pub rev: u64,
    /// The top node each `insert-node` of the batch created, in order.
    pub nodes: Vec<NodeId>,
}

/// Apply or invert one logged tree change. `false` if the nodes involved are gone.
pub(crate) fn replay_tree_change(tree: &mut Tree, change: &Change, undo: bool) -> bool {
    match (change, undo) {
        (Change::InsertNode { node, .. }, true) | (Change::RemoveNode { node, .. }, false) => {
            tree.detach(*node).is_ok()
        }
        (
            Change::InsertNode {
                node,
                parent,
                index,
            },
            false,
        )
        | (
            Change::RemoveNode {
                node,
                parent,
                index,
            },
            true,
        ) => tree.attach(*node, *parent, *index),
        (Change::MoveNode { node, from, .. }, true) => {
            tree.move_node(*node, from.0, from.1).is_ok()
        }
        (Change::MoveNode { node, to, .. }, false) => tree.move_node(*node, to.0, to.1).is_ok(),
        (
            Change::SetAttr {
                node, name, old, ..
            },
            true,
        ) => tree.set_attr(*node, name, old.as_deref()).is_ok(),
        (
            Change::SetAttr {
                node, name, value, ..
            },
            false,
        ) => tree.set_attr(*node, name, value.as_deref()).is_ok(),
        _ => false,
    }
}

/// The nodes whose surroundings a tree change touches: where a rendered document may have
/// to be projected again. Of the attributes only those the projection reads count
/// ([`crate::project::attribute_matters`]): giving an element a class does not project a
/// page again.
pub(crate) fn touched(change: &Change, out: &mut Vec<NodeId>) {
    match change {
        Change::InsertNode { parent, .. } | Change::RemoveNode { parent, .. } => out.push(*parent),
        Change::MoveNode { from, to, .. } => out.extend([from.0, to.0]),
        Change::SetAttr { node, name, .. } if crate::project::attribute_matters(name) => {
            out.push(*node);
        }
        _ => {}
    }
}

/// What hooks are told about the tree changes of a transaction that was applied (`undo`
/// false) or inverted.
pub(crate) fn tree_edits(changes: &[Change], undo: bool) -> Vec<TreeEdit> {
    let edit = |change: &Change| -> Option<TreeEdit> {
        Some(match (change, undo) {
            (Change::InsertNode { node, parent, .. }, false)
            | (Change::RemoveNode { node, parent, .. }, true) => TreeEdit::Inserted {
                node: *node,
                parent: *parent,
            },
            (Change::InsertNode { node, parent, .. }, true)
            | (Change::RemoveNode { node, parent, .. }, false) => TreeEdit::Removed {
                node: *node,
                parent: *parent,
            },
            (Change::MoveNode { node, from, to }, _) => TreeEdit::Moved {
                node: *node,
                parent: if undo { from.0 } else { to.0 },
            },
            (Change::SetAttr { node, name, .. }, _) => TreeEdit::Attr {
                node: *node,
                name: name.clone(),
            },
            _ => return None,
        })
    };
    if undo {
        changes.iter().rev().filter_map(edit).collect()
    } else {
        changes.iter().filter_map(edit).collect()
    }
}

/// Whether `spec` puts a text leaf directly under a `document` element anywhere in it.
/// Walked with a stack, not recursion (R55).
fn text_under_a_document(spec: &NodeSpec) -> bool {
    let mut stack = vec![spec];
    while let Some(next) = stack.pop() {
        let NodeSpec::Element { name, children, .. } = next else {
            continue;
        };
        if name == DOCUMENT && children.iter().any(|c| matches!(c, NodeSpec::Text(_))) {
            return true;
        }
        stack.extend(children.iter());
    }
    false
}

/// Whether `spec` carries the attribute `edom-id` anywhere in it. Walked with a stack.
fn carries_web_id(spec: &NodeSpec) -> bool {
    let mut stack = vec![spec];
    while let Some(next) = stack.pop() {
        let NodeSpec::Element {
            attrs, children, ..
        } = next
        else {
            continue;
        };
        if attrs
            .iter()
            .any(|(name, _)| name == crate::web::WEB_ID_ATTR)
        {
            return true;
        }
        stack.extend(children.iter());
    }
    false
}

/// A batch's `edom-id` refused (spec/core/tree.md#R68).
fn web_id_refused() -> WireError {
    WireError::new(
        error_kind::EFFECT_DENIED,
        format!(
            "{} is the mirror's: it names the page element a node is, and no batch sets it",
            crate::web::WEB_ID_ATTR
        ),
    )
}

fn index_of(index: Option<u64>) -> usize {
    index.map_or(usize::MAX, wire_pos)
}

fn authority_name(authority: Authority) -> &'static str {
    match authority {
        Authority::Owned => "owned",
        Authority::Mirrored => "mirrored",
        Authority::Bridged => "bridged",
    }
}

fn pair(key: &str, value: Value) -> Value {
    Value::List(vec![Value::Str(key.to_owned()), value])
}

fn id_value(id: NodeId) -> Value {
    Value::Int(i64::try_from(id).unwrap_or(i64::MAX))
}

fn position_value(position: Position) -> Value {
    Value::List(vec![
        id_value(position.node),
        Value::Int(position.offset as i64),
    ])
}

impl Editor {
    /// The effect class `op` needs, with what it does in the words of a refusal. Moving
    /// point is `local`; every edit of text or the tree is `reversible`; a `set-attr` of
    /// `value` or [`crate::WEB_DO_ATTR`] on an element of a live web page fills a field or
    /// clicks for the page, which acts on a remote site and is `external`.
    fn op_effect(&self, op: &Op) -> (Effect, &'static str) {
        match op {
            Op::SetPoint { .. } | Op::SetPosition { .. } => (Effect::Local, "move point"),
            Op::SetAttr {
                node: NodeRef::Id(node),
                name,
                ..
            } if (name == "value" || name == crate::WEB_DO_ATTR)
                && self.tree.element(*node).is_some()
                && self.web_element(*node).is_some() =>
            {
                (Effect::External, "act on a web page")
            }
            // Removing an element of a live page asks the page to remove it from its
            // document; undo does not put it back there, so it is not reversible (SEC-0075).
            Op::RemoveNode {
                node: NodeRef::Id(node),
            } if self.tree.element(*node).is_some() && self.web_element(*node).is_some() => {
                (Effect::External, "remove an element of a web page")
            }
            _ => (Effect::Reversible, "edit"),
        }
    }

    /// Refuse a batch for `command`, declared `effect`, if one of `ops` needs a stronger
    /// class (P-18): error kind `effect-denied`, naming the first such operation.
    fn check_batch_effect(
        &self,
        ops: &[Op],
        command: &str,
        effect: Effect,
    ) -> Result<(), WireError> {
        for op in ops {
            let (needs, what) = self.op_effect(op);
            if !effect.permits(needs) {
                return Err(WireError::new(
                    error_kind::EFFECT_DENIED,
                    format!("{command} is declared {effect} and may not {what}, which is {needs}"),
                ));
            }
        }
        Ok(())
    }

    /// Refuse a batch made for the guarded `principal` (a package's command, hook or timer;
    /// remote control's code) whose tree operations reach outside the document element of
    /// `buffer`: another buffer's rendered form, another tab's page, the workspaces and
    /// windows (spec/core/tree.md#R65). Nodes the batch makes itself are under a parent so
    /// checked.
    pub(crate) fn check_batch_reach(
        &self,
        principal: &str,
        buffer: BufferId,
        ops: &[Op],
    ) -> Result<(), WireError> {
        let document = self.tree.document_of(buffer);
        let within = |node: &NodeRef| match node {
            NodeRef::New(_) => true,
            NodeRef::Id(id) => document.is_some_and(|document| self.tree.is_within(*id, document)),
        };
        for op in ops {
            let reached = match op {
                Op::SetPosition { node, .. }
                | Op::RemoveNode { node }
                | Op::SetAttr { node, .. } => vec![node],
                Op::InsertNode { parent, .. } => vec![parent],
                Op::MoveNode { node, parent, .. } => vec![node, parent],
                _ => Vec::new(),
            };
            if let Some(NodeRef::Id(id)) = reached.into_iter().find(|n| !within(n)) {
                return Err(WireError::new(
                    error_kind::EFFECT_DENIED,
                    format!(
                        "{principal} may not change node {id}: it is not in the buffer the \
                         code runs for"
                    ),
                ));
            }
        }
        Ok(())
    }

    /// [`Editor::apply_batch`] for a batch of a command, `held` being its name and the effect
    /// class it declared: refused as a whole (error kind `effect-denied`) if an operation needs more
    /// than that class permits ([`Editor::op_effect`]). This is how the Lisp host applies the
    /// batches of an invoke (docs/reference/protocol.md §8).
    pub fn apply_batch_as(
        &mut self,
        held: (&str, Effect),
        buffer: BufferId,
        ops: &[Op],
        source: TxnSource,
        invoke: Option<InvokeId>,
        base: Option<u64>,
    ) -> Result<Batch, WireError> {
        self.check_batch_effect(ops, held.0, held.1)?;
        self.apply_batch(buffer, ops, source, invoke, base)
    }

    /// Apply a batch atomically as one transaction (docs/reference/protocol.md §7 `ops`): text
    /// operations on `buffer` and tree operations anywhere, in order. With `base`, the batch
    /// is refused (error kind `stale`) unless that is still the buffer's revision.
    /// Transactions sharing an `invoke` id, and everything one native command does, form
    /// one undo step.
    pub fn apply_batch(
        &mut self,
        buffer: BufferId,
        ops: &[Op],
        source: TxnSource,
        invoke: Option<InvokeId>,
        base: Option<u64>,
    ) -> Result<Batch, WireError> {
        if source == TxnSource::Lisp {
            self.decide_now(RequestKind::EditPrompt { buffer, ops })?;
            self.decide_now(RequestKind::Batch { buffer, ops })?;
        }
        if ops
            .iter()
            .any(|op| matches!(op, Op::Insert { .. } | Op::Delete { .. }))
        {
            self.refuse_others_edit(buffer)?;
        }
        let rev = self.buf(buffer)?.rev();
        if base.is_some_and(|base| base != rev) {
            return Err(WireError::new(
                error_kind::STALE,
                format!(
                    "the batch was made for revision {} of buffer {buffer}, which is at {rev}",
                    base.unwrap_or(0)
                ),
            ));
        }
        if !ops.iter().any(Op::is_tree_op) {
            let rev = self.apply_ops(buffer, ops, source, invoke)?;
            return Ok(Batch {
                rev,
                nodes: Vec::new(),
            });
        }

        let point_before = self.buf(buffer)?.point();
        let bytes_before = self.buf(buffer)?.rope().len_bytes();
        let mut changes: Vec<Change> = Vec::new();
        let mut created: Vec<NodeId> = Vec::new();
        let asked = self.web_commands_mark();
        let result = ops
            .iter()
            .try_for_each(|op| self.apply_one(buffer, op, &mut changes, &mut created))
            .and_then(|()| {
                // The minibuffer's input is at most 64 KiB, whatever path the text took
                // (spec/input/minibuffer.md#R81, #R95).
                let bytes = self.buf(buffer)?.rope().len_bytes();
                if self.minibuffer_buffer() == Some(buffer)
                    && bytes > crate::minibuffer::INPUT_MAX
                    && bytes > bytes_before
                {
                    return Err(WireError::new(
                        crate::minibuffer::BAD_INPUT,
                        "the minibuffer's input is at most 64 KiB",
                    ));
                }
                Ok(())
            });
        if let Err(error) = result {
            self.roll_back(buffer, &changes, point_before);
            // A batch that fails did nothing, also to web pages.
            self.web_commands_rewind(asked);
            return Err(error);
        }
        self.commit_batch(buffer, source, invoke, changes, point_before);
        if self.depth == 0 {
            self.minibuffer_refresh();
            self.packages_after_batch();
        }
        Ok(Batch {
            rev: self.buf(buffer)?.rev(),
            nodes: created,
        })
    }

    fn node_ref(&self, node: NodeRef, created: &[NodeId]) -> Result<NodeId, WireError> {
        match node {
            NodeRef::Id(id) => Ok(id),
            NodeRef::New(index) => created.get(wire_pos(index)).copied().ok_or_else(|| {
                WireError::new(
                    error_kind::BAD_MESSAGE,
                    format!(
                        "(new {index}) but the batch has inserted {} nodes so far",
                        created.len()
                    ),
                )
            }),
        }
    }

    /// Apply one operation of a mixed batch, adding what it changed to `changes`. A batch
    /// never sets `edom-id`, nor inserts content that carries it: only the mirror says
    /// which page element a node is (spec/core/tree.md#R68).
    fn apply_one(
        &mut self,
        buffer: BufferId,
        op: &Op,
        changes: &mut Vec<Change>,
        created: &mut Vec<NodeId>,
    ) -> Result<(), WireError> {
        let change = match op {
            Op::InsertNode {
                parent,
                index,
                content,
            } => {
                let parent = self.node_ref(*parent, created)?;
                if carries_web_id(content) {
                    return Err(web_id_refused());
                }
                let inline = self
                    .tree
                    .element(parent)
                    .is_some_and(|element| element.local_name() != DOCUMENT);
                if matches!(content, NodeSpec::Text(_))
                    && self.tree.node(parent).is_some()
                    && !inline
                {
                    return Err(WireError::new(
                        NOT_A_CONTAINER,
                        format!("node {parent} cannot hold inline text"),
                    ));
                }
                // Nor at any depth of the content (spec/core/tree.md#R59): no text directly
                // under a `document` element, whoever's.
                if text_under_a_document(content) {
                    return Err(WireError::new(
                        NOT_A_CONTAINER,
                        "a document element in the content cannot hold text",
                    ));
                }
                let node = self
                    .tree
                    .insert_subtree(parent, index_of(*index), content)?;
                created.push(node);
                let index = self.tree.index_in_parent(node).expect("just inserted");
                Some(Change::InsertNode {
                    node,
                    parent,
                    index,
                })
            }
            Op::RemoveNode { node } => {
                let node = self.node_ref(*node, created)?;
                // An element of a live web page is the page's to remove: the page is
                // told, and the mirror follows when the page reports the change.
                if self.web_remove(node) {
                    return Ok(());
                }
                self.check_free_subtree(node)?;
                let (parent, index) = self.tree.detach(node)?;
                Some(Change::RemoveNode {
                    node,
                    parent,
                    index,
                })
            }
            Op::MoveNode {
                node,
                parent,
                index,
            } => {
                let node = self.node_ref(*node, created)?;
                let parent = self.node_ref(*parent, created)?;
                self.check_free_subtree(node)?;
                let from = self.tree.move_node(node, parent, index_of(*index))?;
                let to = (parent, self.tree.index_in_parent(node).expect("just moved"));
                (from != to).then_some(Change::MoveNode { node, from, to })
            }
            Op::SetAttr { node, name, value } => {
                let node = self.node_ref(*node, created)?;
                // Which page element a node's clicks reach is the mirror's alone (R68).
                if name == crate::web::WEB_ID_ATTR {
                    return Err(web_id_refused());
                }
                // On an element of a live web page some attributes are requests to the
                // page, not edits of the mirror.
                if self.web_set_attr(node, name, value.as_deref())? {
                    return Ok(());
                }
                let old = self.tree.set_attr(node, name, value.as_deref())?;
                (old != *value).then(|| Change::SetAttr {
                    node,
                    name: name.clone(),
                    old,
                    value: value.clone(),
                })
            }
            Op::SetPosition { node, offset } => {
                let node = self.node_ref(*node, created)?;
                // The page may have changed earlier in this batch.
                self.sync_rendered_around(node);
                let position = Position::new(node, wire_pos(*offset));
                let Some(pos) = self.offset_of(buffer, position) else {
                    return Err(WireError::new(
                        error_kind::UNKNOWN_NODE,
                        format!("node {node} is not text of buffer {buffer}"),
                    ));
                };
                let leaf = self.tree.buffer_mut(buffer).expect("checked by the caller");
                return Recorder::new(leaf).set_point(pos);
            }
            text_op => {
                let leaf = self.tree.buffer_mut(buffer).expect("checked by the caller");
                let mut recorder = Recorder::new(leaf);
                return match recorder.op(text_op) {
                    Ok(()) => {
                        changes.extend(recorder.finish().0);
                        Ok(())
                    }
                    Err(error) => {
                        recorder.rollback();
                        Err(error)
                    }
                };
            }
        };
        changes.extend(change);
        Ok(())
    }

    /// Take back the applied part of a batch that failed.
    fn roll_back(&mut self, buffer: BufferId, changes: &[Change], point_before: usize) {
        let mut around = Vec::new();
        for change in changes.iter().rev() {
            if let Change::InsertNode { node, .. } = change {
                // The node never was: free it rather than keep it for a redo.
                let _ = self.tree.remove(*node);
            } else if change.is_tree_change() {
                replay_tree_change(&mut self.tree, change, true);
            } else if let Some(leaf) = self.tree.buffer_mut(buffer) {
                leaf.revert(change);
            }
            touched(change, &mut around);
        }
        if let Some(leaf) = self.tree.buffer_mut(buffer) {
            leaf.set_point(point_before);
        }
        for node in around {
            self.sync_rendered_around(node);
        }
    }

    /// Log an applied mixed batch as one transaction.
    fn commit_batch(
        &mut self,
        buffer: BufferId,
        source: TxnSource,
        invoke: Option<InvokeId>,
        changes: Vec<Change>,
        point_before: usize,
    ) {
        let leaf = self.tree.buffer_mut(buffer).expect("just edited");
        let rev = leaf.bump_rev();
        if changes.is_empty() {
            return;
        }
        let point_after = leaf.point();
        let group = match (invoke, self.active_group) {
            (Some(id), _) => Group::Invoke(id),
            (None, Some(group)) => group,
            (None, None) => self.fresh_group(),
        };
        let id = self.log.len();
        let text_changes = changes.iter().filter(|c| !c.is_tree_change()).count();
        if text_changes > 0 {
            self.tree.note_text(buffer);
            let leaf = self.tree.buffer_mut(buffer).expect("just edited");
            self.state_before.push(leaf.content_state.replace(id));
        } else {
            self.state_before.push(None);
        }
        let mut around = vec![buffer];
        changes.iter().for_each(|c| touched(c, &mut around));
        let tree = tree_edits(&changes, false);
        self.log.push(Transaction {
            id,
            buffer,
            rev,
            source,
            invoke,
            kind: TxnKind::Edit,
            changes,
            point_before,
            point_after,
        });
        self.record_step(buffer, group, id);
        self.amalgam = None;
        for node in around {
            self.sync_rendered_around(node);
        }
        self.note_summary(buffer, source, ChangeKind::Edit, text_changes, tree);
    }

    /// Invert or re-apply a logged transaction that changed both text and the tree.
    pub(crate) fn replay_mixed(&mut self, of: usize, kind: TxnKind) -> bool {
        let undo = matches!(kind, TxnKind::Undo { .. });
        let txn = self.log[of].clone();
        if self.tree.buffer(txn.buffer).is_none() {
            return false;
        }
        let point_before = self.buf(txn.buffer).map_or(0, |b| b.point());
        let mut around = vec![txn.buffer];
        let order: Vec<&Change> = if undo {
            txn.changes.iter().rev().collect()
        } else {
            txn.changes.iter().collect()
        };
        for change in order {
            if change.is_tree_change() {
                replay_tree_change(&mut self.tree, change, undo);
                touched(change, &mut around);
            } else if let Some(leaf) = self.tree.buffer_mut(txn.buffer) {
                if undo {
                    leaf.revert(change);
                } else {
                    leaf.apply(change);
                }
            }
        }
        self.tree.note_text(txn.buffer);
        let leaf = self.tree.buffer_mut(txn.buffer).expect("checked");
        if undo {
            leaf.set_point(txn.point_before);
            leaf.content_state = self.state_before[of];
        } else {
            leaf.set_point(txn.point_after);
            leaf.content_state = Some(of);
        }
        let entry = Transaction {
            id: self.log.len(),
            buffer: txn.buffer,
            rev: leaf.bump_rev(),
            source: TxnSource::Native,
            invoke: None,
            kind,
            changes: Vec::new(),
            point_before,
            point_after: leaf.point(),
        };
        self.log.push(entry);
        self.state_before.push(None);
        for node in around {
            self.sync_rendered_around(node);
        }
        let text_changes = txn.changes.iter().filter(|c| !c.is_tree_change()).count();
        self.note_summary(
            txn.buffer,
            TxnSource::Native,
            if undo {
                ChangeKind::Undo
            } else {
                ChangeKind::Redo
            },
            text_changes,
            tree_edits(&txn.changes, undo),
        );
        true
    }

    /// Queue a summary of a logged transaction for [`Editor::drain_changes`]. `anchor` is the
    /// text leaf that changed or a node at which the tree changed.
    pub(crate) fn note_summary(
        &mut self,
        anchor: NodeId,
        source: TxnSource,
        kind: ChangeKind,
        text_changes: usize,
        tree: Vec<TreeEdit>,
    ) {
        if !self.track_changes {
            return;
        }
        let buffer = self.buffer_of_node(anchor);
        // A secret being typed: not even how many keys, or when (spec/input/minibuffer.md
        // R90, settings-hooks-modes.md R78, principals.md D20).
        if buffer
            .and_then(|id| self.tree.buffer(id))
            .is_some_and(crate::buffer::Buffer::is_concealed)
        {
            return;
        }
        self.summaries.push(TxnSummary {
            buffer: buffer.unwrap_or(0),
            rev: buffer
                .and_then(|id| self.tree.buffer(id))
                .map_or(0, |b| b.rev()),
            source,
            kind,
            changes: text_changes as u64,
            tree,
        });
    }

    /// Answer the queries that are about nodes and positions (protocol version 2 and later).
    pub(crate) fn query_tree(&self, buffer: BufferId, query: &Query) -> Result<Value, WireError> {
        let unknown =
            |node: NodeId| WireError::new(error_kind::UNKNOWN_NODE, format!("no node {node}"));
        match query {
            Query::Rev => Ok(Value::Int(self.buf(buffer)?.rev() as i64)),
            Query::TextProperty { pos, name } => {
                let leaf = self.buf(buffer)?;
                let pos = wire_pos(*pos);
                leaf.check_pos(pos)?;
                Ok(leaf.prop_at(pos, name).cloned().unwrap_or_else(Value::nil))
            }
            Query::Position => {
                self.buf(buffer)?;
                Ok(position_value(
                    self.position_in(buffer).expect("the buffer exists"),
                ))
            }
            Query::PositionAt { pos } => {
                let pos = wire_pos(*pos);
                self.buf(buffer)?.check_pos(pos)?;
                Ok(position_value(self.position_at(buffer, pos)))
            }
            Query::OffsetOf { node, offset } => {
                self.buf(buffer)?;
                let position = Position::new(*node, wire_pos(*offset));
                Ok(self
                    .offset_of(buffer, position)
                    .map_or_else(Value::nil, |pos| Value::Int(pos as i64)))
            }
            Query::Focus => {
                self.buf(buffer)?;
                Ok(id_value(self.focus_in(buffer)))
            }
            Query::Document => {
                self.buf(buffer)?;
                Ok(self
                    .tree
                    .document_of(buffer)
                    .map_or_else(Value::nil, id_value))
            }
            Query::Node { node } => {
                let found = self.tree.node(*node).ok_or_else(|| unknown(*node))?;
                let mut fields = vec![
                    pair("kind", Value::Str(found.kind().name().to_owned())),
                    pair("name", Value::Str(found.name().to_owned())),
                    pair(
                        "authority",
                        Value::Str(authority_name(found.authority()).to_owned()),
                    ),
                    pair("parent", found.parent().map_or_else(Value::nil, id_value)),
                    pair(
                        "children",
                        Value::List(found.children().iter().copied().map(id_value).collect()),
                    ),
                ];
                match found.kind() {
                    NodeKind::Element(element) => {
                        fields.push(pair("tag", Value::Str(element.local_name().to_owned())));
                        fields.push(pair(
                            "role",
                            element
                                .role()
                                .map_or_else(Value::nil, |r| Value::Str(r.name().to_owned())),
                        ));
                        fields.push(pair(
                            "attrs",
                            Value::List(
                                element
                                    .attrs()
                                    .map(|(name, value)| pair(name, Value::Str(value.to_owned())))
                                    .collect(),
                            ),
                        ));
                    }
                    NodeKind::Text(leaf) => {
                        fields.push(pair("length", Value::Int(leaf.len_chars() as i64)));
                        fields.push(pair("buffer", Value::Bool(self.tree.is_buffer(*node))));
                    }
                    _ => {}
                }
                Ok(Value::List(fields))
            }
            Query::Text { node } => {
                if self.tree.node(*node).is_none() {
                    return Err(unknown(*node));
                }
                Ok(Value::Str(
                    crate::project::Projection::of(&self.tree, *node)
                        .text()
                        .to_owned(),
                ))
            }
            Query::ElementById { root, id } => {
                if self.tree.node(*root).is_none() {
                    return Err(unknown(*root));
                }
                Ok(self
                    .tree
                    .element_by_id(*root, id)
                    .map_or_else(Value::nil, id_value))
            }
            Query::BufferSubstring { .. }
            | Query::Point
            | Query::PointMax
            | Query::CharAfter { .. } => unreachable!("answered by Editor::query"),
            Query::Buffers => Ok(self.buffer_list()),
            Query::Packages => Ok(crate::package::packages_value(self)),
            // The interface, the same for everyone (decision 0193).
            Query::ApiInfo => Ok(edom_protocol::api_info()),
            Query::Fboundp { name } => Ok(Value::Bool(self.function_info(name).is_some())),
            Query::Hookp { name } => {
                Ok(Value::Bool(self.event(name).is_some_and(|info| info.lisp)))
            }
            Query::Setting { name } => self.setting_query(buffer, name),
            Query::SettingType { name } => self.setting_type_query(name),
            Query::MajorMode => Ok(Value::List(
                self.major_mode_chain(buffer)
                    .into_iter()
                    .map(|m| Value::Str(m.to_owned()))
                    .collect(),
            )),
            Query::Search { .. }
            | Query::LookingAt { .. }
            | Query::LookingBack { .. }
            | Query::ForwardLine { .. }
            | Query::LineEnd { .. }
            | Query::LineNumber { .. }
            | Query::CountLines { .. }
            | Query::Overlay { .. } => self.query_text(buffer, query),
            // The host answers it, from the owner's connection only (principals R70).
            Query::LibraryApproval { .. } => Err(WireError::new(
                edom_protocol::error_kind::EFFECT_DENIED,
                "library-approval is asked only by the owner's runtime, through its host",
            )),
            Query::Region => {
                let point = self.buf(buffer)?.point();
                Ok(match self.selection_in(buffer, point) {
                    Some(selection) => Value::List(vec![
                        Value::Int(selection.start as i64),
                        Value::Int(selection.end as i64),
                    ]),
                    None => Value::nil(),
                })
            }
            Query::Elements {
                root,
                matching,
                attrs,
                limit,
                after,
            } => self.query_elements(buffer, *root, matching, attrs, *limit, *after),
        }
    }
}
