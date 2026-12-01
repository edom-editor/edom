//! Whether undo steps still fit their buffers (spec/core/transactions.md#R50).
//!
//! Undo and redo replay a step's recorded changes as they were logged. A change to a
//! buffer's text that bypassed the log (a package's raw edit, a mirror) can leave the text
//! where a step no longer applies: an insertion past the end, or a removal of text that is
//! not there. Before anything is replayed, the changes are tried on copies of the buffers'
//! ropes (a rope's copy shares its nodes, so this costs what the changes do); a step that
//! does not fit is refused whole, as Emacs's `primitive-undo` signals "Changes to be undone
//! are not in the buffer".

use std::collections::HashMap;

use edom_protocol::BufferId;
use ropey::Rope;

use crate::buffer::Change;
use crate::editor::Editor;
use crate::txn::UndoNodeId;

/// The echo area's message for a step that no longer fits its buffer.
pub const UNDO_NOT_IN_BUFFER: &str = "Changes to be undone are not in the buffer";

/// Whether `change`, replayed in the direction `undo`, fits `rope`; if so it is applied
/// to `rope`.
fn try_change(rope: &mut Rope, change: &Change, undo: bool) -> bool {
    let len = rope.len_chars();
    let remove = |rope: &mut Rope, pos: usize, text: &str| -> bool {
        let n = text.chars().count();
        let Some(end) = pos.checked_add(n) else {
            return false;
        };
        if end > rope.len_chars() || rope.slice(pos..end) != text {
            return false;
        }
        rope.remove(pos..end);
        true
    };
    match (change, undo) {
        (Change::Insert { pos, text }, false) | (Change::Delete { pos, text, .. }, true) => {
            if *pos > len {
                return false;
            }
            rope.insert(*pos, text);
            true
        }
        (Change::Insert { pos, text }, true) | (Change::Delete { pos, text, .. }, false) => {
            remove(rope, *pos, text)
        }
        (Change::SetProp { start, end, .. }, _) => start <= end && *end <= len,
        // Tree edits are replayed on the tree, which checks them itself.
        _ => true,
    }
}

impl Editor {
    /// Whether the steps `steps`, each replayed in its direction (`true` undoes), one after
    /// the other, fit the buffers they change. Transactions of buffers that are gone are
    /// passed over, as replay passes over them.
    pub(crate) fn steps_fit(&self, steps: &[(UndoNodeId, bool)]) -> bool {
        let mut ropes: HashMap<BufferId, Rope> = HashMap::new();
        for &(step, undo) in steps {
            let txns = self.history.transactions(step);
            let mut order: Vec<usize> = txns.to_vec();
            if undo {
                order.reverse();
            }
            for of in order {
                let Some(txn) = self.log.get(of) else {
                    continue;
                };
                if txn.changes.iter().all(Change::is_tree_change) {
                    continue;
                }
                let Some(buffer) = self.tree.buffer(txn.buffer) else {
                    continue;
                };
                let rope = ropes
                    .entry(txn.buffer)
                    .or_insert_with(|| buffer.rope().clone());
                let fits = if undo {
                    txn.changes
                        .iter()
                        .rev()
                        .filter(|c| !c.is_tree_change())
                        .all(|c| try_change(rope, c, true))
                } else {
                    txn.changes
                        .iter()
                        .filter(|c| !c.is_tree_change())
                        .all(|c| try_change(rope, c, false))
                };
                if !fits {
                    return false;
                }
            }
        }
        true
    }

    /// Say that a step was refused because it does not fit (R50).
    pub(crate) fn refuse_unfit_step(&mut self) {
        self.undo_refused = true;
        self.set_message(UNDO_NOT_IN_BUFFER);
    }

    /// Whether the last [`Editor::undo`], [`Editor::redo`] or [`Editor::undo_goto`] stopped
    /// at a step that no longer fits its buffer (it then said so in the echo area), rather
    /// than at the end of the history.
    pub fn undo_refused(&self) -> bool {
        self.undo_refused
    }
}
