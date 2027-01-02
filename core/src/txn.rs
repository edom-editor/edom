//! Transactions and the undo tree (docs/architecture.md's invariant "One undo").
//!
//! The editor keeps one append-only log of [`Transaction`]s for all buffers. The [`UndoTree`]
//! groups the edit transactions of that log into undo steps and remembers every branch of
//! history: undoing and then editing starts a new branch next to the undone one.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use edom_protocol::{BufferId, InvokeId, TxnSource};

use crate::buffer::Change;

/// Index of a transaction in the log.
pub type TxnId = usize;
/// Index of a step in the undo tree.
pub type UndoNodeId = usize;

/// What a log entry records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxnKind {
    /// New changes, listed in [`Transaction::changes`].
    Edit,
    /// The changes of transaction `of` were inverted.
    Undo { of: TxnId },
    /// The changes of transaction `of` were applied again.
    Redo { of: TxnId },
    /// An edit made in an earlier run, read back from a file's saved undo history
    /// (docs/design/decisions/undo-tree.md, UT-0002). Logged when the history was read and not
    /// applied then: the buffer's text already was its result. Undo and redo replay it like
    /// an [`TxnKind::Edit`].
    Restored,
}

/// One entry of the transaction log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transaction {
    pub id: TxnId,
    pub buffer: BufferId,
    /// The buffer's revision after this transaction.
    pub rev: u64,
    pub source: TxnSource,
    /// The `invoke` the batch belonged to, for Lisp transactions.
    pub invoke: Option<InvokeId>,
    pub kind: TxnKind,
    /// The primitive changes, in order. Empty for undo and redo entries, which refer to the
    /// transaction they replay.
    pub changes: Vec<Change>,
    pub point_before: usize,
    pub point_after: usize,
}

/// Transactions with the same group form one undo step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Group {
    /// One native command, or one batch applied outside any command.
    Local(u64),
    /// All batches of one Lisp `invoke`.
    Invoke(InvokeId),
}

#[derive(Debug)]
struct UndoNode {
    parent: Option<UndoNodeId>,
    children: Vec<UndoNodeId>,
    /// The child that redo follows: the one most recently created or undone from.
    preferred: Option<UndoNodeId>,
    group: Option<Group>,
    txns: Vec<TxnId>,
    /// When a transaction last joined the step, in seconds since the Unix epoch. 0 for the
    /// root.
    time: u64,
    /// The order the step was last joined in, counted by this tree ([`UndoTree::joins`]):
    /// trimming goes by it, not by wall time (spec/core/transactions.md#R72). 0 for a step
    /// put back from a saved history, which is older than anything this run made.
    seq: u64,
}

/// The history of undo steps. Each node is one step; the root is the state before any edit.
/// The path from the root to [`UndoTree::current`] is what is applied right now.
#[derive(Debug)]
pub struct UndoTree {
    nodes: Vec<UndoNode>,
    current: UndoNodeId,
    /// About how many bytes its steps' changes take, as the editor counts them
    /// ([`crate::undo_limit`]).
    pub(crate) bytes: usize,
    /// Joins made so far: the next one's [`UndoNode::seq`].
    joins: u64,
}

impl UndoTree {
    /// The state before any edit.
    pub const ROOT: UndoNodeId = 0;

    pub(crate) fn new() -> UndoTree {
        UndoTree {
            nodes: vec![UndoNode {
                parent: None,
                children: Vec::new(),
                preferred: None,
                group: None,
                txns: Vec::new(),
                time: 0,
                seq: 0,
            }],
            current: UndoTree::ROOT,
            bytes: 0,
            joins: 1,
        }
    }

    /// The step whose result is the present state.
    pub fn current(&self) -> UndoNodeId {
        self.current
    }

    /// Number of steps, the root included.
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Never true: the root always exists.
    pub fn is_empty(&self) -> bool {
        false
    }

    pub fn parent(&self, node: UndoNodeId) -> Option<UndoNodeId> {
        self.nodes.get(node)?.parent
    }

    /// The branches leaving `node`, oldest first.
    pub fn children(&self, node: UndoNodeId) -> &[UndoNodeId] {
        self.nodes.get(node).map_or(&[], |n| n.children.as_slice())
    }

    /// The child of `node` that redo would apply.
    pub fn redo_target(&self, node: UndoNodeId) -> Option<UndoNodeId> {
        self.nodes.get(node)?.preferred
    }

    /// The edit transactions that make up step `node`, in the order they were applied.
    pub fn transactions(&self, node: UndoNodeId) -> &[TxnId] {
        self.nodes.get(node).map_or(&[], |n| n.txns.as_slice())
    }

    /// When a transaction last joined step `node`, in seconds since the Unix epoch. `None`
    /// for the root and for a step that does not exist.
    pub fn time(&self, node: UndoNodeId) -> Option<u64> {
        self.nodes
            .get(node)
            .and_then(|n| n.parent.is_some().then_some(n.time))
    }

    /// How many steps lie between the root and `node`: 0 for the root.
    pub fn depth(&self, node: UndoNodeId) -> usize {
        self.path_from_root(node).len().saturating_sub(1)
    }

    /// The steps from the root down to `node`, both included.
    pub fn path_from_root(&self, node: UndoNodeId) -> Vec<UndoNodeId> {
        let mut path = Vec::new();
        let mut next = (node < self.nodes.len()).then_some(node);
        while let Some(n) = next {
            path.push(n);
            next = self.nodes[n].parent;
        }
        path.reverse();
        path
    }

    /// Record a new edit transaction. It joins the current step when that step has the same
    /// group and nothing has branched off it; otherwise it starts a new step below the current
    /// one.
    pub(crate) fn record(&mut self, group: Group, txn: TxnId, time: u64) {
        let id = self.nodes.len();
        let seq = self.joins;
        self.joins += 1;
        let current = &mut self.nodes[self.current];
        if current.group == Some(group) && current.children.is_empty() {
            current.txns.push(txn);
            current.time = time;
            current.seq = seq;
            return;
        }
        current.children.push(id);
        current.preferred = Some(id);
        self.nodes.push(UndoNode {
            parent: Some(self.current),
            children: Vec::new(),
            preferred: None,
            group: Some(group),
            txns: vec![txn],
            time,
            seq,
        });
        self.current = id;
    }

    /// Add a step below `parent` that holds `txns`, without moving the current step and
    /// without changing which branch redo follows. No later transaction joins it. For
    /// putting a saved history back (UT-0002). Returns the new step, or `None` if `parent`
    /// does not exist.
    pub(crate) fn add_step(
        &mut self,
        parent: UndoNodeId,
        txns: Vec<TxnId>,
        time: u64,
    ) -> Option<UndoNodeId> {
        let id = self.nodes.len();
        self.nodes.get_mut(parent)?.children.push(id);
        self.nodes.push(UndoNode {
            parent: Some(parent),
            children: Vec::new(),
            preferred: None,
            group: None,
            txns,
            time,
            seq: 0,
        });
        Some(id)
    }

    /// Make `node` the current step without replaying anything. The caller vouches that the
    /// path from the root to `node` is what is applied (UT-0002: the steps of a saved
    /// history put back below the current step, whose result the buffer already holds).
    pub(crate) fn set_current_unchecked(&mut self, node: UndoNodeId) {
        if node < self.nodes.len() {
            self.current = node;
        }
    }

    /// Move to the parent. Returns the step that must now be reverted.
    pub(crate) fn step_back(&mut self) -> Option<UndoNodeId> {
        let node = self.current;
        let parent = self.nodes[node].parent?;
        self.nodes[parent].preferred = Some(node);
        self.current = parent;
        Some(node)
    }

    /// Move to the preferred child. Returns the step that must now be applied.
    pub(crate) fn step_forward(&mut self) -> Option<UndoNodeId> {
        let child = self.nodes[self.current].preferred?;
        self.current = child;
        Some(child)
    }

    /// Drop the oldest steps until the steps left take at most `limit` bytes, `bytes[n]`
    /// being what step `n` takes: Emacs's `undo-limit` over the whole tree, branches
    /// included, as undo-tree's own discarding goes (decision 0155). A step may go when it
    /// is the tip of a branch off the way from the root to the current step, or when it is
    /// the oldest step on that way: it becomes the root (its changes are applied for good)
    /// and the branches leaving the steps above it go too. Of the two, the older goes
    /// first, by the time it was last joined and then by its number. Steps are numbered
    /// again. Returns the transactions that went.
    pub(crate) fn trim(&mut self, bytes: &[usize], limit: usize) -> Vec<TxnId> {
        let n = self.nodes.len();
        let size = |node: UndoNodeId| bytes.get(node).copied().unwrap_or(0);
        let path = self.path_from_root(self.current);
        let mut on_path = vec![false; n];
        for &node in &path {
            on_path[node] = true;
        }
        let mut total: usize = (0..n).map(size).sum();
        let mut gone = vec![false; n];
        let mut children_left: Vec<usize> = self.nodes.iter().map(|m| m.children.len()).collect();
        let age = |node: UndoNodeId| (self.nodes[node].seq, node);
        let mut tips: BinaryHeap<Reverse<(u64, UndoNodeId)>> = (0..n)
            .filter(|&m| !on_path[m] && self.nodes[m].children.is_empty())
            .map(|m| Reverse(age(m)))
            .collect();
        // The index in `path` of the step that is to be the root.
        let mut front = 0;
        let mut changed = false;
        while total > limit {
            while tips.peek().is_some_and(|Reverse((_, m))| gone[*m]) {
                tips.pop();
            }
            let tip = tips.peek().map(|Reverse(key)| *key);
            let next = path.get(front + 1).map(|&m| age(m));
            match (tip, next) {
                (Some(tip), next) if next.is_none_or(|next| tip <= next) => {
                    tips.pop();
                    let node = tip.1;
                    gone[node] = true;
                    total = total.saturating_sub(size(node));
                    if let Some(parent) = self.nodes[node].parent {
                        children_left[parent] -= 1;
                        if children_left[parent] == 0 && !on_path[parent] && !gone[parent] {
                            tips.push(Reverse(age(parent)));
                        }
                    }
                }
                (_, Some((_, next))) => {
                    // The way's oldest step becomes the root; the other branches of the
                    // step above it go with it.
                    let above = path[front];
                    let mut stack: Vec<UndoNodeId> = self.nodes[above]
                        .children
                        .iter()
                        .copied()
                        .filter(|&c| c != next && !gone[c])
                        .collect();
                    while let Some(node) = stack.pop() {
                        if gone[node] {
                            continue;
                        }
                        gone[node] = true;
                        total = total.saturating_sub(size(node));
                        stack.extend(self.nodes[node].children.iter().copied());
                    }
                    gone[above] = true;
                    total = total.saturating_sub(size(next));
                    front += 1;
                }
                _ => break,
            }
            changed = true;
        }
        if !changed {
            return Vec::new();
        }
        self.rebuild(path[front], &gone)
    }

    /// Make `root` the root, keeping the steps that descend from it and are not `gone`
    /// (every step below a step that is gone must be gone too); its own transactions go,
    /// as applied for good. The current step must be kept. Steps are numbered again, and a
    /// branch redo followed that went gives way to the newest branch kept. Returns the
    /// transactions that went.
    fn rebuild(&mut self, root: UndoNodeId, gone: &[bool]) -> Vec<TxnId> {
        let n = self.nodes.len();
        let mut map: Vec<Option<UndoNodeId>> = vec![None; n];
        let mut order = vec![root];
        map[root] = Some(0);
        let mut i = 0;
        while i < order.len() {
            for &child in &self.nodes[order[i]].children {
                if !gone.get(child).copied().unwrap_or(false) {
                    map[child] = Some(order.len());
                    order.push(child);
                }
            }
            i += 1;
        }
        let mut dropped = Vec::new();
        for (node, new) in self.nodes.iter().zip(&map) {
            if new.is_none() {
                dropped.extend_from_slice(&node.txns);
            }
        }
        dropped.extend_from_slice(&self.nodes[root].txns);
        let mut old = std::mem::take(&mut self.nodes);
        self.nodes = order
            .iter()
            .map(|&id| {
                let node = std::mem::replace(
                    &mut old[id],
                    UndoNode {
                        parent: None,
                        children: Vec::new(),
                        preferred: None,
                        group: None,
                        txns: Vec::new(),
                        time: 0,
                        seq: 0,
                    },
                );
                let children: Vec<UndoNodeId> =
                    node.children.into_iter().filter_map(|c| map[c]).collect();
                let preferred = node
                    .preferred
                    .and_then(|p| map[p].or_else(|| children.last().copied()));
                UndoNode {
                    parent: if id == root {
                        None
                    } else {
                        node.parent.and_then(|p| map[p])
                    },
                    children,
                    preferred,
                    group: if id == root { None } else { node.group },
                    txns: if id == root { Vec::new() } else { node.txns },
                    time: if id == root { 0 } else { node.time },
                    seq: if id == root { 0 } else { node.seq },
                }
            })
            .collect();
        self.current = map[self.current].expect("the current step is kept");
        dropped
    }

    /// Make `child` the branch that redo follows from its parent, which is the step it is
    /// among the children of.
    pub(crate) fn prefer(&mut self, child: UndoNodeId) -> bool {
        let Some(parent) = self.parent(child) else {
            return false;
        };
        self.nodes[parent].preferred = Some(child);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: core/transactions#R13, core/transactions#R18
    #[test]
    fn steps_group_and_branch() {
        let mut tree = UndoTree::new();
        assert_eq!(tree.step_back(), None);
        assert_eq!(tree.step_forward(), None);

        tree.record(Group::Local(1), 0, 10);
        tree.record(Group::Invoke(7), 1, 11);
        tree.record(Group::Invoke(7), 2, 12);
        assert_eq!(tree.time(2), Some(12), "the time of the last transaction");
        assert_eq!(tree.time(UndoTree::ROOT), None);
        assert_eq!(tree.depth(2), 2);
        assert_eq!(tree.len(), 3);
        assert_eq!(tree.current(), 2);
        assert_eq!(tree.transactions(2), [1, 2]);
        assert_eq!(tree.path_from_root(2), [0, 1, 2]);

        // Undo the invoke step, then edit: a second branch appears under step 1.
        assert_eq!(tree.step_back(), Some(2));
        assert_eq!(tree.redo_target(1), Some(2));
        tree.record(Group::Local(2), 3, 13);
        assert_eq!(tree.children(1), [2, 3]);
        assert_eq!(tree.redo_target(1), Some(3));

        // Redo follows the newest branch unless another is preferred.
        assert_eq!(tree.step_back(), Some(3));
        assert!(tree.prefer(2));
        assert_eq!(tree.step_forward(), Some(2));
        assert_eq!(tree.current(), 2);
        assert!(!tree.prefer(UndoTree::ROOT));
    }

    #[test]
    // spec: core/transactions#R46
    fn trimming_holds_the_whole_tree_to_the_limit_oldest_first() {
        let mut tree = UndoTree::new();
        // Steps 1, 2, 3 at times 1, 2, 3; then back to 1 and steps 4, 5: the branch 2-3 is
        // off the way to the current step.
        tree.record(Group::Local(1), 0, 1);
        tree.record(Group::Local(2), 1, 2);
        tree.record(Group::Local(3), 2, 3);
        tree.step_back();
        tree.step_back();
        tree.record(Group::Local(4), 3, 4);
        tree.record(Group::Local(5), 4, 5);
        assert_eq!(tree.path_from_root(tree.current()), [0, 1, 4, 5]);
        let sizes = [0, 10, 100, 100, 10, 10];
        assert!(
            tree.trim(&sizes, 230).is_empty(),
            "within the limit nothing goes"
        );
        assert_eq!(tree.len(), 6);

        // The way alone fits in 50 bytes; the branch does not, so it goes too: step 1 (the
        // oldest) becomes the root, then the branch's tip 3 and then 2.
        let mut dropped = tree.trim(&sizes, 50);
        dropped.sort_unstable();
        assert_eq!(dropped, [0, 1, 2]);
        assert_eq!(tree.len(), 3);
        assert_eq!(tree.children(UndoTree::ROOT), [1]);
        assert_eq!(tree.children(1), [2]);
        assert_eq!(tree.current(), 2);
        assert_eq!(tree.transactions(1), [3]);
        assert_eq!(tree.transactions(2), [4]);
        assert!(tree.transactions(UndoTree::ROOT).is_empty());
        assert_eq!(tree.redo_target(UndoTree::ROOT), Some(1));

        // With no room at all the current step becomes the root.
        let mut dropped = tree.trim(&[0, 10, 10], 0);
        dropped.sort_unstable();
        assert_eq!(dropped, [3, 4]);
        assert_eq!(tree.len(), 1);
        assert_eq!(tree.current(), UndoTree::ROOT);
    }

    #[test]
    // spec: core/transactions#R72
    fn trimming_goes_by_the_order_of_joins_not_the_wall_clock() {
        let mut tree = UndoTree::new();
        // Step 1 at a time far ahead (the clock was wrong), then steps 2 and 3 off its
        // branch at earlier times once it was put right; back to the root and step 4.
        tree.record(Group::Local(1), 0, u64::MAX);
        tree.record(Group::Local(2), 1, 10);
        tree.step_back();
        tree.step_back();
        tree.record(Group::Local(4), 2, 20);
        // The branch 1-2 was joined before step 4: it goes, step 1 too though its stamp
        // says it is the newest (by the stamps step 4 would go before it).
        let mut dropped = tree.trim(&[0, 10, 10, 10], 10);
        dropped.sort_unstable();
        assert_eq!(
            dropped,
            [0, 1],
            "the first joined goes first, whatever its stamp"
        );
    }

    #[test]
    // spec: core/transactions#R46
    fn an_older_branch_tip_goes_before_the_way() {
        let mut tree = UndoTree::new();
        // Step 1 at time 5, its branch 2 at time 1 (a saved history put back), step 3 at 6.
        tree.record(Group::Local(1), 0, 5);
        tree.add_step(1, vec![1], 1).unwrap();
        tree.record(Group::Local(3), 2, 6);
        assert_eq!(tree.path_from_root(tree.current()), [0, 1, 3]);
        let dropped = tree.trim(&[0, 10, 10, 10], 20);
        assert_eq!(
            dropped,
            [1],
            "the branch is older than the way's first step"
        );
        assert_eq!(tree.len(), 3);
        assert_eq!(tree.children(1), [2]);
        assert_eq!(tree.current(), 2);
    }

    // spec: core/transactions#R13, core/transactions#R18
    #[test]
    fn a_step_with_branches_is_closed() {
        let mut tree = UndoTree::new();
        tree.record(Group::Invoke(7), 0, 0);
        tree.record(Group::Local(1), 1, 0);
        tree.step_back();
        // The invoke's step already has a child, so a late batch cannot join it.
        tree.record(Group::Invoke(7), 2, 0);
        assert_eq!(tree.transactions(1), [0]);
        assert_eq!(tree.children(1), [2, 3]);
        assert_eq!(tree.current(), 3);
        // The root never takes transactions.
        assert!(tree.transactions(UndoTree::ROOT).is_empty());
        assert!(tree.path_from_root(99).is_empty());
    }

    // spec: core/transactions#R42, core/transactions#R43
    #[test]
    fn added_steps_are_branches_that_nothing_joins() {
        let mut tree = UndoTree::new();
        let a = tree.add_step(UndoTree::ROOT, vec![0, 1], 5).unwrap();
        let b = tree.add_step(a, vec![2], 6).unwrap();
        assert_eq!(tree.current(), UndoTree::ROOT, "adding does not move");
        assert_eq!(tree.redo_target(UndoTree::ROOT), None);
        assert_eq!(tree.add_step(99, vec![], 0), None);
        tree.set_current_unchecked(b);
        assert!(tree.prefer(a));
        assert!(tree.prefer(b));
        // A new edit after the added steps starts a step of its own.
        tree.record(Group::Local(1), 3, 7);
        assert_eq!(tree.children(b), [3]);
        assert_eq!(tree.step_back(), Some(3));
        assert_eq!(tree.step_back(), Some(b));
        assert_eq!(tree.step_back(), Some(a));
        assert_eq!(tree.step_forward(), Some(a));
    }
}
