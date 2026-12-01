//! A change made across several buffers as one, or not at all (S10 of the package model,
//! docs/design/package-model.md §6; Emacs's `atomic-change-group`, across buffers): a
//! language server's workspace edit, wgrep's edits written back to their files.
//!
//! [`Editor::edit_group`] runs a closure. Every edit it makes, in whatever buffer, joins
//! one undo step per buffer (invariant 3: one undo takes the whole change back in each).
//! The first edit of each buffer keeps the buffer's text and saved state first; when the
//! closure fails, each buffer it changed gets them back, the last changed first, and the
//! failure is passed on (spec/packages/model.md R62, R63). A group inside a group is part
//! of the outer one.

use edom_protocol::{BufferId, TxnSource, WireError};

use crate::files::TextSnapshot;
use crate::Editor;

/// What a running group kept: each buffer it changed, as it was before.
#[derive(Debug, Default)]
pub(crate) struct EditGroup {
    before: Vec<(BufferId, TextSnapshot)>,
}

impl Editor {
    /// Run `f` as one change across buffers: its edits are one undo step in each buffer
    /// they are in, and if it fails every buffer it changed is put back as it was (its
    /// text, and unmodified if it was), as transactions of `source` in the same step.
    pub fn edit_group<R>(
        &mut self,
        source: TxnSource,
        f: impl FnOnce(&mut Editor) -> Result<R, WireError>,
    ) -> Result<R, WireError> {
        if self.edit_group.is_some() {
            return f(self);
        }
        let outer = self.active_group;
        let group = match outer {
            Some(group) => group,
            None => self.fresh_group(),
        };
        self.active_group = Some(group);
        self.edit_group = Some(EditGroup::default());
        let result = f(self);
        let kept = self.edit_group.take().unwrap_or_default();
        if result.is_err() {
            for (buffer, before) in kept.before.iter().rev() {
                let _ = self.restore_text(*buffer, before, source);
            }
        }
        self.active_group = outer;
        result
    }

    /// Before an edit of `buffer`: within a group, keep what it was the first time.
    pub(crate) fn edit_group_note(&mut self, buffer: BufferId) {
        let Some(group) = &self.edit_group else {
            return;
        };
        if group.before.iter().any(|(b, _)| *b == buffer) {
            return;
        }
        if let Some(before) = self.text_snapshot(buffer) {
            if let Some(group) = &mut self.edit_group {
                group.before.push((buffer, before));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{Editor, TxnSource, WireError};

    // spec: packages/model#R62
    #[test]
    fn a_group_is_one_undo_step_in_each_buffer() {
        let mut ed = Editor::new();
        let ws = ed.current_workspace();
        let a = ed.create_text_node(ws, "a", "one").unwrap();
        let b = ed.create_text_node(ws, "b", "two").unwrap();
        ed.edit_group(TxnSource::Native, |ed| {
            for buffer in [a, b] {
                ed.edit(buffer, TxnSource::Native, None, |rec| rec.insert(0, "x"))?;
                ed.edit(buffer, TxnSource::Native, None, |rec| rec.insert(0, "y"))?;
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(ed.buffer(a).unwrap().text(), "yxone");
        ed.switch_to_buffer(a).unwrap();
        assert!(ed.undo());
        assert_eq!(
            ed.buffer(a).unwrap().text(),
            "one",
            "both edits in one step"
        );
        ed.switch_to_buffer(b).unwrap();
        assert!(ed.undo());
        assert_eq!(ed.buffer(b).unwrap().text(), "two");
    }

    // spec: packages/model#R63
    #[test]
    fn a_failed_group_puts_every_buffer_it_changed_back() {
        let mut ed = Editor::new();
        let ws = ed.current_workspace();
        let a = ed.create_text_node(ws, "a", "one").unwrap();
        let b = ed.create_text_node(ws, "b", "two").unwrap();
        ed.mark_saved(a);
        let failed: Result<(), WireError> = ed.edit_group(TxnSource::Native, |ed| {
            ed.edit(a, TxnSource::Native, None, |rec| rec.insert(3, "!"))?;
            ed.edit(b, TxnSource::Native, None, |rec| rec.insert(0, "?"))?;
            Err(WireError::new("test", "the third failed"))
        });
        assert_eq!(failed.unwrap_err().message, "the third failed");
        assert_eq!(ed.buffer(a).unwrap().text(), "one");
        assert_eq!(ed.buffer(b).unwrap().text(), "two");
        assert!(!ed.buffer(a).unwrap().is_modified(), "unmodified as it was");
    }
}
