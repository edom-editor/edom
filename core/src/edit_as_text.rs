//! Editing a buffer the editor writes as text, as wdired edits a directory listing (S9 of
//! the package model, docs/design/package-model.md §6): a read-only list becomes
//! editable for a while, its view's keys give way to the editing keys, and at the end it
//! is read-only again with the view's keys back.
//!
//! [`Editor::edit_as_text`] starts a session and [`Editor::edit_as_text_end`] ends it; the
//! package's own commands (on the editing layer: `C-c C-c` applies, `C-c C-k` gives up, as
//! wdired binds them) do what finishing means and then end the session. At either end the
//! buffer's undo is forgotten: the steps made while editing are about text the list no
//! longer shows, and the list's text was not made by edits (spec/packages/model.md R59,
//! R60).

use edom_protocol::{BufferId, WireError};

use crate::evil::EvilState;
use crate::Editor;

/// What editing a buffer as text changes, and what it says.
#[derive(Debug, Clone, Default)]
pub struct EditSession {
    /// The layers of the buffer's view: off while it is edited.
    pub view_layers: Vec<String>,
    /// The layers of the editing keys: on while it is edited.
    pub edit_layers: Vec<String>,
    /// With evil, start in insert state (`A`, `I`) rather than normal.
    pub insert: bool,
    /// Said when editing starts.
    pub message: Option<String>,
}

/// Error kind of editing as text where a session is or is not running.
pub const EDITING: &str = "editing";

impl Editor {
    /// Make `buffer`, a buffer the editor writes, editable as text (wdired's `C-x C-q`):
    /// its undo forgotten, writable, the view's layers off and the editing layers on, evil
    /// in normal (or insert) state, and `session`'s message said.
    pub fn edit_as_text(
        &mut self,
        buffer: BufferId,
        session: EditSession,
    ) -> Result<(), WireError> {
        self.buf(buffer)?;
        if self.edit_sessions.contains_key(&buffer) {
            return Err(WireError::new(
                EDITING,
                "This buffer is being edited already",
            ));
        }
        self.forget_buffer_undo(buffer);
        self.set_buffer_read_only(buffer, false)?;
        self.edit_session_layers(buffer, &session, true)?;
        if self.evil_enabled() {
            let state = if session.insert {
                EvilState::Insert
            } else {
                EvilState::Normal
            };
            self.evil_set_state_of(buffer, state);
        }
        if let Some(message) = &session.message {
            self.set_message(message.clone());
        }
        self.edit_sessions.insert(buffer, session);
        Ok(())
    }

    /// Whether `buffer` is being edited as text.
    pub fn editing_as_text(&self, buffer: BufferId) -> bool {
        self.edit_sessions.contains_key(&buffer)
    }

    /// End the session of `buffer` (after `C-c C-c` or `C-c C-k`): the editing layers off,
    /// the view's on, read-only again, its undo forgotten, evil in normal state. The caller
    /// writes the list again after.
    pub fn edit_as_text_end(&mut self, buffer: BufferId) -> Result<(), WireError> {
        let Some(session) = self.edit_sessions.remove(&buffer) else {
            return Err(WireError::new(EDITING, "This buffer is not being edited"));
        };
        self.edit_session_layers(buffer, &session, false)?;
        self.set_buffer_read_only(buffer, true)?;
        self.forget_buffer_undo(buffer);
        if self.evil_enabled() {
            self.evil_set_state_of(buffer, EvilState::Normal);
        }
        Ok(())
    }

    fn edit_session_layers(
        &mut self,
        buffer: BufferId,
        session: &EditSession,
        editing: bool,
    ) -> Result<(), WireError> {
        for layer in &session.view_layers {
            self.set_layer_enabled_in(layer, buffer, !editing)?;
        }
        for layer in &session.edit_layers {
            self.set_layer_enabled_in(layer, buffer, editing)?;
        }
        Ok(())
    }
}
