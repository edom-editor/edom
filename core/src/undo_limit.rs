//! How much undo a buffer keeps, by Emacs's `undo-limit` and `undo-strong-limit`, and what
//! goes when a buffer is removed (decision 0155).
//!
//! Each buffer's undo tree counts about how many bytes its changes take. Once a tree is over
//! `undo-strong-limit`, its oldest steps go until the whole tree is within `undo-limit`,
//! branches included ([`UndoTree::trim`]): the tip of a branch off the way to the current
//! step goes, or the oldest step on that way becomes the tree's root, and what does not
//! descend from it goes too, as a saved history is trimmed (FILES-0019). The
//! transactions that went keep their places in the log, without their text. Emacs applies
//! its limits when it collects garbage; here they apply after an edit, and the defaults are
//! larger than Emacs's (160 and 240 kB there), as large as the undo history kept for a file
//! (16 MiB), because the history here is a tree that is saved and read back.
//!
//! A buffer that is removed is never undone or redone again (its id is not used again):
//! its undo tree goes, and its transactions lose their text.

use std::collections::HashSet;

use edom_protocol::{BufferId, Value};

use crate::buffer::Change;
use crate::editor::Editor;
use crate::package::SettingKind;
use crate::tree::{NodeId, Removed};
use crate::txn::{Transaction, TxnId, UndoNodeId, UndoTree};
use crate::workspace::UndoScope;

/// The setting: undo steps beyond this many bytes, counted from the newest, go once the
/// strong limit is passed.
pub const UNDO_LIMIT: &str = "undo-limit";
/// The setting: the bytes of undo a buffer may keep before its oldest steps go.
pub const UNDO_STRONG_LIMIT: &str = "undo-strong-limit";

/// `undo-limit` unless it is set: the most a file's saved undo history holds.
pub const DEFAULT_UNDO_LIMIT: i64 = crate::undo_history::UNDO_HISTORY_LIMIT as i64;
/// `undo-strong-limit` unless it is set.
pub const DEFAULT_UNDO_STRONG_LIMIT: i64 = DEFAULT_UNDO_LIMIT / 2 * 3;

/// About how many bytes a change takes in the log: its text, and its record.
fn change_bytes(change: &Change) -> usize {
    32 + match change {
        Change::Insert { text, .. } => text.len(),
        Change::Delete { text, props, .. } => text.len() + props.len() * 32,
        Change::SetProp { name, old, .. } => name.len() + 16 + old.len() * 32,
        _ => 0,
    }
}

/// About how many bytes a transaction takes in the log.
pub(crate) fn txn_bytes(txn: &Transaction) -> usize {
    96 + txn.changes.iter().map(change_bytes).sum::<usize>()
}

impl Editor {
    fn undo_limit_of(&self, name: &str, default: i64) -> usize {
        match self.setting_int_in(name, None) {
            Some(n) if n > 0 => n as usize,
            _ => default as usize,
        }
    }

    /// The bytes of transaction `id`, counted into the undo tree it was recorded in.
    pub(crate) fn undo_count(&mut self, scope: Option<UndoScope>, id: TxnId) {
        let bytes = self.log.get(id).map_or(0, txn_bytes);
        let tree = match scope {
            Some(scope) => self.scope_history_mut(scope),
            None => &mut self.history,
        };
        tree.bytes += bytes;
        if tree.bytes > self.undo_limit_of(UNDO_STRONG_LIMIT, DEFAULT_UNDO_STRONG_LIMIT) {
            self.undo_trim(scope);
        }
    }

    /// Count transactions `from..` of the log, just restored into the undo tree of `scope`
    /// from a saved history, as recorded ones are counted, and trim the tree once if they
    /// pass `undo-strong-limit` (spec/core/transactions.md#R53).
    pub(crate) fn undo_count_restored(&mut self, scope: UndoScope, from: TxnId) {
        let added: usize = self
            .log
            .get(from..)
            .unwrap_or(&[])
            .iter()
            .map(txn_bytes)
            .sum();
        let strong = self.undo_limit_of(UNDO_STRONG_LIMIT, DEFAULT_UNDO_STRONG_LIMIT);
        let tree = self.scope_history_mut(scope);
        tree.bytes += added;
        if tree.bytes > strong {
            self.undo_trim(Some(scope));
        }
    }

    /// Trim the undo tree of `scope` (the active one for `None`) to `undo-limit`.
    fn undo_trim(&mut self, scope: Option<UndoScope>) {
        // Not under an open visualizer or prompt, whose places name its steps: the next
        // edit after it closes trims.
        if self.undo_viz_open() || self.minibuffer().is_some() {
            return;
        }
        let limit = self.undo_limit_of(UNDO_LIMIT, DEFAULT_UNDO_LIMIT);
        let tree = match scope {
            Some(scope) => self.scope_history(scope),
            None => Some(&self.history),
        };
        let Some(tree) = tree else { return };
        // What each step takes; the whole tree, its branches too, is held to the limit, so
        // a trim always brings it under the strong limit and the next edits do not walk it
        // again.
        let sizes: Vec<usize> = (0..tree.len())
            .map(|node: UndoNodeId| {
                tree.transactions(node)
                    .iter()
                    .map(|id| self.log.get(*id).map_or(0, txn_bytes))
                    .sum::<usize>()
            })
            .collect();
        // The current step's own changes, to say so if they go (R54).
        let current: Vec<TxnId> = tree.transactions(tree.current()).to_vec();
        let tree = match scope {
            Some(scope) => self.scope_history_mut(scope),
            None => &mut self.history,
        };
        let dropped = tree.trim(&sizes, limit);
        let lost: Vec<TxnId> = current
            .iter()
            .copied()
            .filter(|id| dropped.contains(id))
            .collect();
        if let Some(first) = lost.first().and_then(|id| self.log.get(*id)) {
            let buffer = first.buffer;
            let bytes: usize = lost
                .iter()
                .filter_map(|id| self.log.get(*id))
                .map(txn_bytes)
                .sum();
            let name = self.buffer_name(buffer).unwrap_or("").to_owned();
            self.set_message(format!(
                "Undo information for {name} discarded: it took {bytes} bytes"
            ));
        }
        // The nodes the steps that went took out of the tree (a removal, an undone
        // insertion) can never come back, unless a step that stays names them too.
        let mut detached: Vec<NodeId> = Vec::new();
        for id in &dropped {
            if let Some(txn) = self.log.get(*id) {
                detached.extend(txn.changes.iter().filter_map(|change| match change {
                    Change::InsertNode { node, .. } | Change::RemoveNode { node, .. } => {
                        Some(*node)
                    }
                    _ => None,
                }));
            }
        }
        for id in dropped {
            self.undo_drop_text(id);
        }
        self.undo_free_detached(detached);
        let tree = match scope {
            Some(scope) => self.scope_history(scope),
            None => Some(&self.history),
        };
        let Some(tree) = tree else { return };
        let bytes = undo_tree_bytes(tree, &self.log);
        let tree = match scope {
            Some(scope) => self.scope_history_mut(scope),
            None => &mut self.history,
        };
        tree.bytes = bytes;
    }

    /// Transaction `id` will not be undone or redone again: its text goes, its entry stays
    /// so that ids keep their places.
    fn undo_drop_text(&mut self, id: TxnId) {
        if let Some(txn) = self.log.get_mut(id) {
            txn.changes = Vec::new();
        }
    }

    /// Free the subtrees, detached by steps that went, that no step left names (OM-0003's
    /// "detached nodes are never freed", answered for trimmed steps; OM-0013).
    fn undo_free_detached(&mut self, mut candidates: Vec<NodeId>) {
        candidates.retain(|node| self.tree.is_detached(*node));
        if candidates.is_empty() {
            return;
        }
        // Every node a transaction that can still be undone or redone names.
        let mut keep: HashSet<NodeId> = HashSet::new();
        for txn in self.log.iter().filter(|t| !t.changes.is_empty()) {
            if txn.changes.iter().any(Change::is_tree_change) {
                keep.insert(txn.buffer);
            }
            for change in &txn.changes {
                match change {
                    Change::InsertNode { node, parent, .. }
                    | Change::RemoveNode { node, parent, .. } => {
                        keep.insert(*node);
                        keep.insert(*parent);
                    }
                    Change::MoveNode { node, from, to } => {
                        keep.extend([*node, from.0, to.0]);
                    }
                    Change::SetAttr { node, .. } => {
                        keep.insert(*node);
                    }
                    _ => {}
                }
            }
        }
        let mut freed = Removed::default();
        for node in candidates {
            if let Some(removed) = self.tree.free_detached(node, &keep) {
                freed.extend(removed);
            }
        }
        freed.drop_elsewhere();
    }

    /// `buffer` is removed: its undo tree goes, and its transactions' text.
    pub(crate) fn undo_forget_buffer(&mut self, buffer: BufferId) {
        self.parked.remove(&UndoScope::Buffer(buffer));
        for txn in self.log.iter_mut().filter(|t| t.buffer == buffer) {
            txn.changes = Vec::new();
        }
    }
}

/// The bytes of every step of `tree`.
fn undo_tree_bytes(tree: &UndoTree, log: &[Transaction]) -> usize {
    let mut bytes = 0;
    let mut stack = vec![UndoTree::ROOT];
    while let Some(node) = stack.pop() {
        bytes += tree
            .transactions(node)
            .iter()
            .map(|id| log.get(*id).map_or(0, txn_bytes))
            .sum::<usize>();
        stack.extend_from_slice(tree.children(node));
    }
    bytes
}

pub(crate) fn install(ed: &mut Editor) {
    ed.define_core_setting(
        crate::settings::spec(
            UNDO_LIMIT,
            SettingKind::Int,
            Value::Int(DEFAULT_UNDO_LIMIT),
            "Keep no more undo information than this many bytes once undo-strong-limit is \
             passed: the oldest steps of a buffer's undo tree go, Emacs's undo-limit. Larger \
             here than in Emacs: as much as a file's saved undo history holds.",
        ),
        None,
    );
    ed.define_core_setting(
        crate::settings::spec(
            UNDO_STRONG_LIMIT,
            SettingKind::Int,
            Value::Int(DEFAULT_UNDO_STRONG_LIMIT),
            "The bytes of undo information a buffer may keep before its oldest steps go, down \
             to undo-limit: Emacs's undo-strong-limit.",
        ),
        None,
    );
}
