//! Buffers: buffers and the tree that holds them.

use super::*;

/// # Buffers
///
/// Buffers and the tree that holds them.
impl Ed<'_> {
    /// Draw `buffer`, a buffer the package draws itself (a listing, a log, a reader), with
    /// `draw`, outside the transaction log: such buffers keep no undo. The projections and
    /// the windows showing it are brought up to date after. `None` when there is no such
    /// buffer. Text the owner edits goes through transactions ([`Ed::apply_ops`],
    /// [`Ed::edit`]) instead. A draw that changes the text forgets the buffer's undo
    /// history, whose steps would no longer fit it (spec/core/transactions.md#R50).
    pub fn draw_buffer<R>(
        &mut self,
        buffer: BufferId,
        draw: impl FnOnce(&mut Buffer) -> R,
    ) -> Option<R> {
        let leaf = self.core_mut().buffer_raw_mut(buffer)?;
        let before = leaf.rope().clone();
        let drawn = draw(leaf);
        let changed = self
            .core()
            .buffer(buffer)
            .is_some_and(|leaf| *leaf.rope() != before);
        self.core_mut().note_buffer_text(buffer);
        if changed {
            self.core_mut().forget_buffer_undo(buffer);
        }
        Some(drawn)
    }

    /// Move point of `buffer`, a buffer the package draws itself, to `pos` (clamped), outside
    /// the transaction log, as [`Ed::draw_buffer`] changes it. `false` when there is no such
    /// buffer.
    pub fn set_drawn_point(&mut self, buffer: BufferId, pos: usize) -> bool {
        match self.core_mut().buffer_raw_mut(buffer) {
            Some(leaf) => {
                let pos = pos.min(leaf.len_chars());
                leaf.set_point(pos);
                true
            }
            None => false,
        }
    }
}

/// # Changes across buffers
impl Ed<'_> {
    /// Run `f` as one change across buffers (Emacs's `atomic-change-group`, across them):
    /// its edits are one undo step in each buffer, and if it fails every buffer it changed
    /// gets its text and saved state back (spec/packages/model.md R62, R63).
    pub fn edit_group<R>(
        &mut self,
        source: TxnSource,
        f: impl FnOnce(&mut Ed<'_>) -> Result<R, WireError>,
    ) -> Result<R, WireError> {
        self.core_mut()
            .edit_group(source, |editor| f(&mut Ed::new(editor)))
    }
}
