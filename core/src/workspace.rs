//! Workspaces: a row of containers under the root, each holding its buffers and windows.
//!
//! A workspace is a container node whose parent is the root. The text nodes below it are its
//! buffers. The workspaces stand in a row, in an order the user makes: `workspace-left` and
//! `workspace-right` step through it (the core binds no key to them; decision 0035), and a
//! workspace exists only because someone asked for it. Each has a current
//! buffer, its own most-recently-used buffer order, its own windows and its own undo history
//! over the one log. The editor has one current workspace, and the current buffer is always
//! one that workspace shows. The minibuffer's node stays directly under the root and belongs
//! to no workspace. See docs/design/decisions/workspaces.md.

use edom_protocol::{BufferId, Effect, Key, Value, WireError};

use crate::command::Command;
use crate::command::Invocation;
use crate::editor::{Editor, GLOBAL_LAYER};
use crate::evil::EVIL_LEADER_LAYER;
use crate::here;
use crate::minibuffer::{
    AfterPrompt, Candidate, Prompt, PromptAction, BAD_INPUT, MINIBUFFER_ACTIVE,
};
use crate::tree::{NodeId, Tree};
use crate::txn::UndoTree;
use crate::window::Windows;

/// Error kind: a workspace operation cannot be done (no such workspace, the cell is taken,
/// the name is in use, it is the only workspace).
pub const WORKSPACE_ERROR: &str = "workspace-error";

const SCRATCH: &str = "*scratch*";

/// The setting that says what a step to another workspace shows for a moment
/// (spec/engine/faces-themes.md#R88).
const WORKSPACE_PREVIEW: &str = "workspace-preview";

/// What `workspace-preview` says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspacePreview {
    /// The workspaces side by side in one row.
    Row,
    /// One under the other, in the candidates' rows.
    List,
    /// Side by side at the top of the frame, always.
    Strip,
    None,
}

impl Editor {
    /// What a step to another workspace shows for a moment.
    pub fn workspace_preview(&self) -> WorkspacePreview {
        match self.setting_value(WORKSPACE_PREVIEW) {
            Some(Value::Str(name)) if name == "list" => WorkspacePreview::List,
            Some(Value::Str(name)) if name == "strip" => WorkspacePreview::Strip,
            Some(Value::Str(name)) if name == "none" => WorkspacePreview::None,
            _ => WorkspacePreview::Row,
        }
    }
}
const CLOSE_DISCARD: &str = "workspace-close-discard-changes";

/// One workspace. Its id is the id of its container node.
#[derive(Debug)]
pub(crate) struct Workspace {
    pub(crate) id: NodeId,
    /// Whether `workspace-rename` gave it a name. Without one it is called by its number in
    /// the row.
    pub(crate) named: bool,
    /// The buffer shown while the workspace is current.
    pub(crate) current: BufferId,
    /// The automatic scratch buffer of a newly added workspace.
    pub(crate) placeholder: Option<BufferId>,
    /// The buffers that have been current here, most recent first.
    pub(crate) recent: Vec<BufferId>,
    /// The workspace's windows. The selected one shows `current`.
    pub(crate) windows: Windows,
    /// Buffers of other workspaces its windows may show as guests, each with a point of
    /// its own, without the buffer moving (WIN-0020): the buffer a new frame was made on.
    pub(crate) guests: Vec<BufferId>,
}

impl Workspace {
    pub(crate) fn touch(&mut self, buffer: BufferId) {
        if self.recent.first() != Some(&buffer) {
            self.recent.retain(|b| *b != buffer);
            self.recent.insert(0, buffer);
        }
    }
}

/// Whose undo history a transaction belongs to (docs/design/decisions/undo-tree.md, UT-0003).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum UndoScope {
    /// The edits of one buffer, and of the nodes of its document.
    Buffer(BufferId),
    /// Before the first buffer became current.
    Unset,
}

/// What a workspace without a name is called: its number in the row, from 1.
fn number_name(index: usize) -> String {
    (index + 1).to_string()
}

/// Whether `name` reads as a number. Such names are reserved for unnamed workspaces.
fn names_a_number(name: &str) -> bool {
    name.trim().parse::<u64>().is_ok()
}

fn workspace_error(message: impl Into<String>) -> WireError {
    WireError::new(WORKSPACE_ERROR, message)
}

fn no_workspace(id: NodeId) -> WireError {
    workspace_error(format!("no workspace {id}"))
}

impl Editor {
    // ----- reading -------------------------------------------------------------------------

    pub(crate) fn ws_exists(&self, id: NodeId) -> bool {
        self.ws(id).is_some()
    }

    fn ws(&self, id: NodeId) -> Option<&Workspace> {
        self.workspaces.iter().find(|w| w.id == id)
    }

    fn ws_mut(&mut self, id: NodeId) -> Option<&mut Workspace> {
        self.workspaces.iter_mut().find(|w| w.id == id)
    }

    /// The current workspace: the id of its container node.
    pub fn current_workspace(&self) -> NodeId {
        self.workspace
    }

    /// The workspaces in the order of the row, from left to right. `workspace-left` and
    /// `workspace-right` (on `s-h` and `s-l` in the example configuration),
    /// `workspace-next`, `workspace-previous` and `workspace-select` use this order.
    pub fn workspaces(&self) -> Vec<NodeId> {
        self.workspaces.iter().map(|w| w.id).collect()
    }

    /// How many workspaces there are. At least one.
    pub fn workspace_count(&self) -> usize {
        self.workspaces.len()
    }

    /// A workspace's name: the one it was given, or its number in the row (`"2"`). It is
    /// also the name of the workspace's node.
    pub fn workspace_name(&self, id: NodeId) -> Option<&str> {
        self.ws(id)?;
        self.tree().node(id).map(|node| node.name())
    }

    /// Whether the workspace was given a name, as opposed to being called by its number.
    pub fn workspace_is_named(&self, id: NodeId) -> bool {
        self.ws(id).is_some_and(|w| w.named)
    }

    /// The workspace with this name.
    pub fn find_workspace(&self, name: &str) -> Option<NodeId> {
        self.workspaces
            .iter()
            .map(|w| w.id)
            .find(|id| self.workspace_name(*id) == Some(name))
    }

    /// A workspace's place in the row ([`Editor::workspaces`]), counting from 0.
    pub fn workspace_index(&self, id: NodeId) -> Option<usize> {
        self.workspaces.iter().position(|w| w.id == id)
    }

    /// The buffer a workspace shows when it is current.
    pub fn workspace_current_buffer(&self, id: NodeId) -> Option<BufferId> {
        self.ws(id).map(|w| w.current)
    }

    /// The workspace a node belongs to: the one whose container it is or is below. `None`
    /// for the minibuffer and for nodes a host created outside the workspaces.
    pub fn buffer_workspace(&self, node: NodeId) -> Option<NodeId> {
        let mut node = self.tree().node(node)?;
        loop {
            let parent = node.parent()?;
            if parent == Tree::ROOT {
                break;
            }
            node = self.tree().node(parent)?;
        }
        self.ws(node.id()).map(|w| w.id)
    }

    /// The buffers below a workspace's node, in creation order.
    pub fn workspace_buffers(&self, id: NodeId) -> Vec<BufferId> {
        if self.ws(id).is_none() {
            return Vec::new();
        }
        let mut buffers: Vec<BufferId> = self
            .tree()
            .descendants(id)
            .into_iter()
            // The text inside a page's elements is text leaves too, and not buffers.
            .filter(|node| self.tree().is_buffer(*node))
            .collect();
        buffers.sort_unstable();
        buffers
    }

    /// The buffers of other workspaces that a workspace's windows may show as guests
    /// (WIN-0020), in the order they became guests.
    pub fn workspace_guests(&self, id: NodeId) -> Vec<BufferId> {
        self.ws(id).map(|w| w.guests.clone()).unwrap_or_default()
    }

    /// Whether `workspace`'s windows may show `buffer`: one of its own, of no workspace,
    /// or a guest of it (WIN-0020).
    pub(crate) fn workspace_may_show(&self, workspace: NodeId, buffer: BufferId) -> bool {
        self.buffer_workspace(buffer)
            .is_none_or(|own| own == workspace)
            || self
                .ws(workspace)
                .is_some_and(|w| w.guests.contains(&buffer))
    }

    /// Make `buffer`, of another workspace, a guest of `workspace` (WIN-0020).
    pub(crate) fn add_workspace_guest(&mut self, workspace: NodeId, buffer: BufferId) {
        let foreign = self
            .buffer_workspace(buffer)
            .is_some_and(|own| own != workspace);
        if let Some(ws) = self.ws_mut(workspace) {
            if foreign && !ws.guests.contains(&buffer) {
                ws.guests.push(buffer);
            }
        }
    }

    /// The buffers the buffer commands act on in a workspace: its own and those that belong
    /// to no workspace, in creation order. Never the minibuffer.
    pub(crate) fn scoped_buffers(&self, workspace: NodeId) -> Vec<BufferId> {
        self.buffers()
            .into_iter()
            .filter(|id| Some(*id) != self.minibuffer_buffer())
            .filter(|id| {
                self.buffer_workspace(*id)
                    .is_none_or(|own| own == workspace)
            })
            .collect()
    }

    /// Show the buffer `steps` places along the current workspace's buffers from the
    /// current one, in [`Editor::buffer_cycle_in`]'s order, wrapping.
    pub(crate) fn step_buffer_in_workspace(&mut self, steps: i64) -> Result<(), WireError> {
        let buffers = self.buffer_cycle_in(self.workspace);
        let count = i64::try_from(buffers.len()).unwrap_or(i64::MAX);
        if count < 2 {
            self.set_message("No other buffer");
            return Ok(());
        }
        let here = buffers
            .iter()
            .position(|id| *id == self.current)
            // Not among them: the first going forward, the last going back.
            .map_or(if steps > 0 { -1 } else { 0 }, |at| {
                i64::try_from(at).unwrap_or(0)
            });
        let at = (here + steps).rem_euclid(count);
        let id = buffers[usize::try_from(at).unwrap_or(0)];
        self.switch_to_buffer(id)
    }

    /// [`Editor::recent_buffers`] for any workspace.
    pub(crate) fn recent_buffers_in(&self, workspace: NodeId) -> Vec<BufferId> {
        let mut ids = self
            .ws(workspace)
            .map(|w| w.recent.clone())
            .unwrap_or_default();
        for id in self.scoped_buffers(workspace) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        ids
    }

    /// The first buffer with this name that the current workspace offers.
    pub(crate) fn find_buffer_here(&self, name: &str) -> Option<BufferId> {
        self.scoped_buffers(self.workspace)
            .into_iter()
            .find(|id| self.buffer_name(*id) == Some(name))
    }

    // ----- changing ------------------------------------------------------------------------

    /// Put the editor's first buffer into the first workspace. The buffer is created before
    /// the workspace's node so that it keeps id 1.
    pub(crate) fn init_workspaces(&mut self) {
        let scratch = self
            .create_text_node(Tree::ROOT, SCRATCH, "")
            .expect("the root takes children");
        let id = self
            .create_element(Tree::ROOT, &number_name(0), "workspace")
            .expect("the root takes children");
        self.reparent_node(scratch, id);
        let windows = self.new_windows(scratch);
        self.workspaces.push(Workspace {
            id,
            named: false,
            current: scratch,
            placeholder: None,
            recent: vec![scratch],
            windows,
            guests: Vec::new(),
        });
        self.workspace = id;
        self.recent_workspaces = vec![id];
        self.init_frames(id);
        self.history_scope = UndoScope::Buffer(scratch);
        self.set_current(scratch);
        self.own_selected_point();
    }

    /// Give every workspace without a name the number of its place in the row.
    pub(crate) fn renumber(&mut self) {
        for index in 0..self.workspaces.len() {
            let workspace = &self.workspaces[index];
            let (id, name) = (workspace.id, number_name(index));
            if !workspace.named && self.tree().node(id).is_some_and(|n| n.name() != name) {
                self.rename_node(id, &name);
            }
        }
    }

    /// Add a workspace with an empty `*scratch*` at place `index` of the row (clamped).
    pub(crate) fn add_workspace(&mut self, index: usize) -> NodeId {
        let index = index.min(self.workspaces.len());
        let id = self
            .create_element(Tree::ROOT, &number_name(index), "workspace")
            .expect("the root takes children");
        let scratch = self
            .create_buffer_in(id, SCRATCH)
            .expect("a workspace takes children");
        self.wrap_global_modes_for(scratch);
        let windows = self.new_windows(scratch);
        self.workspaces.insert(
            index,
            Workspace {
                id,
                named: false,
                current: scratch,
                placeholder: Some(scratch),
                recent: vec![scratch],
                windows,
                guests: Vec::new(),
            },
        );
        self.renumber();
        self.note_session_change();
        id
    }

    /// Create a workspace holding an empty `*scratch*` buffer at place `index` of the row,
    /// counting from 0; the workspaces from there on move one place to the right. An index
    /// past the end appends. It does not become current.
    pub fn create_workspace(&mut self, index: usize) -> NodeId {
        self.add_workspace(index)
    }

    fn refuse_in_prompt(&self) -> Result<(), WireError> {
        if self.minibuffer().is_some() {
            return Err(WireError::new(
                MINIBUFFER_ACTIVE,
                "Cannot switch workspaces while the minibuffer is active",
            ));
        }
        Ok(())
    }

    /// Make `buffer` the current buffer and `workspace`, which shows it, the current
    /// workspace.
    pub(crate) fn show(&mut self, workspace: NodeId, buffer: BufferId) {
        self.frames_show(workspace);
        self.workspace = workspace;
        if self.recent_workspaces.first() != Some(&workspace) {
            self.recent_workspaces.retain(|w| *w != workspace);
            self.recent_workspaces.insert(0, workspace);
        }
        if let Some(workspace) = self.ws_mut(workspace) {
            workspace.current = buffer;
            workspace.touch(buffer);
        }
        self.set_current(buffer);
        self.window_show(workspace, buffer);
        self.goal_column = None;
        self.activate_history(self.undo_scope_of(buffer));
        self.load_shown_pages(workspace);
        self.retire_workspace_placeholder(workspace, buffer);
        self.note_session_change();
    }

    pub(crate) fn untouched_placeholder(&self, workspace: &Workspace) -> Option<BufferId> {
        let scratch = workspace.placeholder?;
        (self.buffer_workspace(scratch) == Some(workspace.id)
            && self.buffer_name(scratch) == Some(SCRATCH)
            && self.buffer_file(scratch).is_none()
            && self
                .buffer(scratch)
                .is_some_and(|b| b.len_chars() == 0 && !b.is_modified())
            && self
                .scope_history(UndoScope::Buffer(scratch))
                .is_none_or(|tree| tree.len() == 1))
        .then_some(scratch)
    }

    /// Supply a starter again when the last buffer is killed or moved elsewhere.
    fn replacement_scratch(&mut self, workspace: NodeId) -> BufferId {
        let scratch = self
            .create_buffer_in(workspace, SCRATCH)
            .expect("a workspace takes children");
        self.ws_mut(workspace)
            .expect("the workspace exists")
            .placeholder = Some(scratch);
        scratch
    }

    /// A permanent switch to another buffer of its own replaces the starter. A guest
    /// still needs a local fallback, and another split may still show the scratch buffer.
    pub(crate) fn retire_workspace_placeholder(&mut self, workspace: NodeId, shown: BufferId) {
        let Some(ws) = self.ws(workspace) else { return };
        let Some(scratch) = ws.placeholder else {
            return;
        };
        if shown == scratch || self.buffer_workspace(shown) != Some(workspace) {
            return;
        }
        if !self.buffer_windows(scratch).is_empty() || self.undo_viz_parent(shown) == Some(scratch)
        {
            return;
        }
        let discard = self.untouched_placeholder(ws).is_some();
        if let Some(ws) = self.ws_mut(workspace) {
            ws.placeholder = None;
        }
        if discard {
            let _ = self.remove_buffer(scratch);
        }
    }

    /// Make a workspace current, showing the buffer that was current there. Fails while a
    /// prompt is open.
    pub fn switch_to_workspace(&mut self, id: NodeId) -> Result<(), WireError> {
        let buffer = self.ws(id).ok_or_else(|| no_workspace(id))?.current;
        self.refuse_in_prompt()?;
        if id != self.workspace {
            self.show(id, buffer);
        }
        Ok(())
    }

    /// Go `by` places along the row (negative: to the left) and make the workspace there
    /// current. The row wraps: past the right end is the first workspace, past the left end
    /// the last. No workspace is created: with no other workspace, nothing happens and `None`
    /// is returned. Workspaces another frame shows are not counted. Fails while a prompt is
    /// open.
    pub fn step_workspace(&mut self, by: i64) -> Result<Option<NodeId>, WireError> {
        self.refuse_in_prompt()?;
        // Workspaces another frame shows are passed over (WIN-0018).
        let free = self.workspaces_free_for(self.focused_frame());
        if free.len() < 2 {
            return Ok(None);
        }
        let at = free
            .iter()
            .position(|id| *id == self.workspace)
            .expect("the current workspace exists") as i64;
        let id = free[at.saturating_add(by).rem_euclid(free.len() as i64) as usize];
        self.switch_to_workspace(id)?;
        Ok(Some(id))
    }

    /// Move a workspace `by` places along the row (negative: to the left), stopping at the
    /// ends. The workspaces it passes move one place the other way. Returns its new place.
    pub fn shift_workspace(&mut self, id: NodeId, by: i64) -> Result<usize, WireError> {
        let at = self.workspace_index(id).ok_or_else(|| no_workspace(id))?;
        let last = self.workspaces.len() as i64 - 1;
        let to = (at as i64).saturating_add(by).clamp(0, last) as usize;
        if to != at {
            let workspace = self.workspaces.remove(at);
            self.workspaces.insert(to, workspace);
            self.renumber();
            self.note_session_change();
        }
        Ok(to)
    }

    /// Name a workspace. An empty name takes the name away, so the workspace is called by
    /// its number again. A name must not be in use and must not read as a number.
    pub fn rename_workspace(&mut self, id: NodeId, name: &str) -> Result<(), WireError> {
        let index = self.workspace_index(id).ok_or_else(|| no_workspace(id))?;
        let name = name.trim();
        self.note_session_change();
        if name.is_empty() {
            self.rename_node(id, &number_name(index));
            if let Some(workspace) = self.ws_mut(id) {
                workspace.named = false;
            }
            return Ok(());
        }
        if names_a_number(name) {
            return Err(workspace_error(format!(
                "{name} is a number; numbers name the workspaces without a name"
            )));
        }
        if self.find_workspace(name).is_some_and(|other| other != id) {
            return Err(workspace_error(format!(
                "A workspace is already called {name}"
            )));
        }
        self.rename_node(id, name);
        if let Some(workspace) = self.ws_mut(id) {
            workspace.named = true;
        }
        Ok(())
    }

    /// Move `buffer` to workspace `to` (tabspaces' `tabspaces-remove-current-buffer` and
    /// switching to it there). In `to` it
    /// becomes the current buffer, shown in the selected window; in the workspace it
    /// leaves, a window that showed it shows another buffer of that workspace (a new
    /// `*scratch*` if it had no other). Its undo history goes with it. If the workspace it
    /// leaves is current, that stays current. Fails for the minibuffer and other buffers of
    /// no workspace, and while a prompt is open.
    pub fn move_buffer_to_workspace(
        &mut self,
        buffer: BufferId,
        to: NodeId,
    ) -> Result<(), WireError> {
        self.buf(buffer)?;
        self.ws(to).ok_or_else(|| no_workspace(to))?;
        self.refuse_in_prompt()?;
        let from = self.buffer_workspace(buffer).ok_or_else(|| {
            workspace_error("This buffer belongs to no workspace and cannot be moved")
        })?;
        if from == to {
            let name = self.workspace_name(to).unwrap_or("").to_owned();
            return Err(workspace_error(format!(
                "The buffer is in workspace {name} already"
            )));
        }
        self.leave_workspace(buffer, from, to);
        if let Some(workspace) = self.ws_mut(to) {
            workspace.current = buffer;
            workspace.touch(buffer);
        }
        self.window_show(to, buffer);
        if self.workspace == from {
            let shown = self
                .workspace_current_buffer(from)
                .expect("the workspace exists");
            self.set_current(shown);
            self.goal_column = None;
            self.own_selected_point();
        } else if self.workspace == to {
            self.set_current(buffer);
            self.own_selected_point();
        }
        self.retire_workspace_placeholder(to, buffer);
        self.note_session_change();
        Ok(())
    }

    /// Make `buffer` one of workspace `to`'s, shown in none of its windows yet, closing the
    /// windows that showed it where it was ([`Editor::display_buffer_beside`]). Fails while
    /// a prompt is open if the workspace it leaves shows it as its current buffer.
    pub(crate) fn carry_buffer_to_workspace(
        &mut self,
        buffer: BufferId,
        to: NodeId,
    ) -> Result<(), WireError> {
        self.ws(to).ok_or_else(|| no_workspace(to))?;
        let Some(from) = self.buffer_workspace(buffer).filter(|from| *from != to) else {
            return Ok(());
        };
        if self.workspace_current_buffer(from) == Some(buffer) {
            self.refuse_in_prompt()?;
        }
        for window in self.buffer_windows(buffer) {
            // The only window of a workspace stays, showing another buffer.
            let _ = self.delete_window(window);
        }
        self.leave_workspace(buffer, from, to);
        if self.workspace == from && self.current == buffer {
            let shown = self
                .workspace_current_buffer(from)
                .expect("the workspace exists");
            self.set_current(shown);
            self.goal_column = None;
            self.own_selected_point();
        }
        self.note_session_change();
        Ok(())
    }

    /// Put `buffer` in `to`, and see to it that `from` keeps a current buffer of its own.
    fn leave_workspace(&mut self, buffer: BufferId, from: NodeId, to: NodeId) {
        self.reparent_node(buffer, to);
        // A guest of the workspace it moves to is its own now.
        if let Some(workspace) = self.ws_mut(to) {
            workspace.guests.retain(|b| *b != buffer);
        }
        // The workspace it left keeps a current buffer of its own.
        let next = match self
            .recent_buffers_in(from)
            .into_iter()
            .find(|id| *id != buffer && self.buffer_workspace(*id) == Some(from))
        {
            Some(next) => next,
            None => self.replacement_scratch(from),
        };
        if let Some(workspace) = self.ws_mut(from) {
            workspace.recent.retain(|b| *b != buffer);
            if workspace.current == buffer {
                workspace.current = next;
                workspace.touch(next);
            }
        }
        self.windows_after_move(buffer, from);
    }

    /// The workspace called `name`, made at the end of the row if there is none.
    fn workspace_named_or_new(&mut self, name: &str) -> Result<NodeId, WireError> {
        let name = name.trim();
        if let Some(id) = self.find_workspace(name) {
            return Ok(id);
        }
        if name.is_empty() {
            return Err(WireError::new(BAD_INPUT, "A workspace needs a name"));
        }
        if names_a_number(name) {
            return Err(workspace_error(format!("No workspace {name}")));
        }
        let id = self.add_workspace(self.workspaces.len());
        self.rename_workspace(id, name)?;
        Ok(id)
    }

    /// Remove a workspace and its buffers, without asking. This cannot be undone. If it was
    /// current, the most recently used other workspace becomes current. The only workspace
    /// cannot be closed.
    pub fn close_workspace(&mut self, id: NodeId) -> Result<(), WireError> {
        self.ws(id).ok_or_else(|| no_workspace(id))?;
        if self.workspaces.len() == 1 {
            return Err(workspace_error("Cannot close the only workspace"));
        }
        self.remove_node(id)
    }

    /// Bring the workspaces in line with the tree after nodes were removed. `removed` are
    /// the buffers that went.
    pub(crate) fn workspaces_after_removal(&mut self, removed: &[BufferId]) {
        let gone: Vec<NodeId> = self
            .workspaces
            .iter()
            .map(|w| w.id)
            .filter(|id| self.tree().node(*id).is_none())
            .collect();
        self.workspaces.retain(|w| !gone.contains(&w.id));
        self.recent_workspaces.retain(|id| !gone.contains(id));
        for workspace in &mut self.workspaces {
            workspace.recent.retain(|b| !removed.contains(b));
            workspace.guests.retain(|b| !removed.contains(b));
        }

        // Every workspace keeps a current buffer that exists: the one its selected window
        // shows next, picked as switch-to-prev-buffer picks it when the buffer goes (R45).
        for id in self.workspaces() {
            if self.ws(id).is_some_and(|w| !removed.contains(&w.current)) {
                continue;
            }
            let next = match self.replacement_buffer(id) {
                Some(next) => next,
                None => self.replacement_scratch(id),
            };
            if let Some(workspace) = self.ws_mut(id) {
                workspace.current = next;
                workspace.touch(next);
            }
        }

        if gone.contains(&self.workspace) {
            // The most recently used workspace no other frame shows (WIN-0018).
            let focused = self.focused_frame();
            let free = |ed: &Editor, id: NodeId| {
                ed.frames
                    .list
                    .iter()
                    .all(|f| f.workspace == id && f.id == focused || f.workspace != id)
            };
            let found = self
                .recent_workspaces
                .iter()
                .copied()
                .chain(self.workspaces.iter().map(|w| w.id))
                .find(|id| free(self, *id));
            let next = match found {
                Some(next) => next,
                None => self.add_workspace(self.workspaces.len()),
            };
            self.workspace = next;
            self.recent_workspaces.retain(|w| *w != next);
            self.recent_workspaces.insert(0, next);
        }

        self.frames_after_removal();
        self.windows_after_removal(removed);
        let shown = self
            .workspace_current_buffer(self.workspace)
            .expect("the current workspace exists");
        if self.main_buffer() != shown && !self.minibuffer_set_origin(shown) {
            self.set_current(shown);
            self.goal_column = None;
        }
        self.own_selected_point();
        self.activate_history(self.undo_scope_of(shown));
        // A removed buffer's history goes with it; its transactions stay in the log.
        for buffer in removed {
            self.parked.remove(&UndoScope::Buffer(*buffer));
        }
        for id in gone {
            self.pickers_forget_workspace(id);
        }
        self.renumber();
        self.note_session_change();
    }

    // ----- undo histories ------------------------------------------------------------------

    /// The undo history the edits of `node` belong to (UT-0003). Those of a buffer, or of a
    /// node in a buffer's document, belong to that buffer's. A node of no buffer (an element
    /// of a workspace's own, or one outside every workspace) joins the history of the buffer
    /// current in its workspace, or else of the editor's current buffer: the history `u`
    /// walks there. The visualizer's buffer has no history of its own: it shows, and moves
    /// in, the history of the buffer it was opened from.
    pub(crate) fn undo_scope_of(&self, node: NodeId) -> UndoScope {
        let buffer = if self.tree().is_buffer(node) {
            node
        } else if let Some(buffer) = crate::focus::buffer_of(self.tree(), node)
            .filter(|buffer| self.tree().is_buffer(*buffer))
        {
            buffer
        } else {
            self.buffer_workspace(node)
                .and_then(|workspace| self.workspace_current_buffer(workspace))
                .unwrap_or_else(|| self.main_buffer())
        };
        UndoScope::Buffer(self.undo_viz_parent(buffer).unwrap_or(buffer))
    }

    /// Make the undo history of `scope` the one undo and redo walk. While a prompt is open
    /// its own history stays in use and the change applies to the one it set aside.
    pub(crate) fn activate_history(&mut self, scope: UndoScope) {
        if scope == self.history_scope {
            return;
        }
        let incoming = self.parked.remove(&scope).unwrap_or_else(UndoTree::new);
        let outgoing = match self.minibuffer_saved_history() {
            Some(saved) => std::mem::replace(saved, incoming),
            None => std::mem::replace(&mut self.history, incoming),
        };
        self.parked.insert(self.history_scope, outgoing);
        self.history_scope = scope;
        self.amalgam = None;
    }

    // ----- what the commands do ------------------------------------------------------------

    /// The workspaces as candidates: the others, most recently used first, then the current
    /// one.
    fn workspace_candidates(&self) -> Vec<Candidate> {
        let current = self.workspace;
        let mut ids: Vec<NodeId> = self
            .recent_workspaces
            .iter()
            .copied()
            .filter(|id| *id != current)
            .collect();
        for id in self.workspaces() {
            if id != current && !ids.contains(&id) {
                ids.push(id);
            }
        }
        ids.push(current);
        ids.into_iter()
            .filter_map(|id| Some(Candidate::new(self.workspace_name(id)?)))
            .collect()
    }

    /// The buffer called `name` among the buffers of all workspaces (`workspace/buffer`, or
    /// the name alone for one in no workspace), as the prompt of every workspace's buffers
    /// names them.
    pub fn buffer_by_qualified_name(&self, name: &str) -> Option<BufferId> {
        self.all_buffers()
            .into_iter()
            .find(|id| self.qualified_buffer_name(*id).as_deref() == Some(name))
    }

    /// What a buffer is called among the buffers of all workspaces: `workspace/buffer`, or
    /// the buffer's name alone for a buffer that belongs to no workspace.
    fn qualified_buffer_name(&self, id: BufferId) -> Option<String> {
        let name = self.buffer_name(id)?;
        Some(match self.buffer_workspace(id) {
            Some(workspace) => format!("{}/{name}", self.workspace_name(workspace)?),
            None => name.to_owned(),
        })
    }

    /// Every buffer but the minibuffer: the current workspace's first, most recently used
    /// first, then the other workspaces' in creation order.
    pub(crate) fn all_buffers(&self) -> Vec<BufferId> {
        let mut ids = self.recent_buffers();
        for workspace in self.workspaces() {
            for id in self.recent_buffers_in(workspace) {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
        ids
    }

    /// The visiting buffers of a workspace that have unsaved changes.
    fn modified_file_buffers_in(&self, workspace: NodeId) -> Vec<BufferId> {
        self.workspace_buffers(workspace)
            .into_iter()
            .filter(|id| self.holds_unsaved_work(*id))
            .collect()
    }

    /// Create a workspace beside the current one (after it, or before it) and go there.
    fn new_workspace_beside(&mut self, after: bool) -> Result<(), WireError> {
        self.refuse_in_prompt()?;
        let at = self
            .workspace_index(self.workspace)
            .expect("the current workspace exists");
        let id = self.add_workspace(at + usize::from(after));
        self.switch_to_workspace(id)
    }

    /// `next-buffer` (`by` > 0) or `previous-buffer` (`by` < 0), `|by|` times (at most
    /// [`crate::window::MAX_BUFFER_STEPS`]): show in the selected window the buffer
    /// `switch-to-next-buffer` or `switch-to-prev-buffer` picks (R19).
    pub(crate) fn cycle_buffer(&mut self, by: i64) -> Result<(), WireError> {
        if self.minibuffer().is_some() {
            return Err(WireError::new(
                MINIBUFFER_ACTIVE,
                "Cannot switch buffers while the minibuffer is active",
            ));
        }
        let mut shown = None;
        for _ in 0..by.unsigned_abs().min(crate::window::MAX_BUFFER_STEPS) {
            let step = match by > 0 {
                true => self.switch_to_next_buffer()?,
                false => self.switch_to_prev_buffer(crate::window::Leaving::Keep)?,
            };
            match step {
                Some(id) => shown = Some(id),
                None => break,
            }
        }
        // The buffer shown says nothing in the echo line: its mode line names it, and the
        // front end lists the workspace's buffers for a moment (faces-themes R88).
        match shown {
            Some(_) => {}
            None => self.set_message(match by > 0 {
                true => "No next buffer",
                false => "No previous buffer",
            }),
        }
        Ok(())
    }

    /// Step through the workspaces in the order of the row, wrapping, passing over those
    /// another frame shows (WIN-0018).
    fn cycle_workspace(&mut self, by: i64) -> Result<(), WireError> {
        let ids = self.workspaces_free_for(self.focused_frame());
        if ids.len() < 2 {
            self.set_message(match self.frames().len() {
                1 => "No other workspace",
                _ => "No other workspace that no other frame shows",
            });
            return Ok(());
        }
        let at = ids.iter().position(|id| *id == self.workspace).unwrap_or(0) as i64;
        let next = at.saturating_add(by).rem_euclid(ids.len() as i64) as usize;
        self.switch_to_workspace(ids[next])
    }
}

/// The string a command was given as its first argument, if any.
fn string_arg(inv: &Invocation) -> Result<Option<&str>, WireError> {
    match inv.args.first() {
        None => Ok(None),
        Some(Value::Str(text)) => Ok(Some(text)),
        Some(other) => Err(WireError::new(
            BAD_INPUT,
            format!("{} takes a string, not {other:?}", inv.command),
        )),
    }
}

/// The workspace a command was given by id as its first argument, or the current one.
fn workspace_arg(ed: &Editor, inv: &Invocation) -> Result<NodeId, WireError> {
    match inv.args.first() {
        None => Ok(ed.current_workspace()),
        Some(Value::Int(id)) => Ok(NodeId::try_from(*id).unwrap_or(0)),
        Some(other) => Err(WireError::new(
            BAD_INPUT,
            format!("{} takes a workspace id, not {other:?}", inv.command),
        )),
    }
}

/// Define the workspace commands and their global keys.
pub(crate) fn install(ed: &mut Editor) {
    use Effect::{External, Local};

    for (name, by, side, maker) in [
        ("workspace-left", -1i64, "left", "workspace-new-left"),
        ("workspace-right", 1, "right", "workspace-new"),
    ] {
        let doc = format!(
            "Go to the workspace to the {side} of this one in the row; with a count, that many \
             places away. The row wraps around its ends, and nothing is created: with no \
             other workspace, nothing happens. {maker} makes one."
        );
        ed.define_command(
            Command::new(name, Local, &doc, here!()).run(move |ed, inv| {
                let count = inv.prefix_arg.unwrap_or(1);
                if ed.step_workspace(by.saturating_mul(count))?.is_none() {
                    ed.set_message(format!("No workspace to the {side}; {maker} makes one"));
                }
                Ok(())
            }),
        );
    }
    // Emacs binds these to C-x <right> and C-x <left>; an init file may add s-j and s-k.
    for (name, key, by, which) in [
        ("next-buffer", "C-x <right>", 1i64, "next"),
        ("previous-buffer", "C-x <left>", -1, "previous"),
    ] {
        let doc = format!(
            "Show the current workspace's {which} buffer in the selected window; with a \
             count, that many times. As Emacs's {which}-buffer: previous-buffer goes back \
             through the buffers this window showed, then the workspace's others; \
             next-buffer goes forward again, then to buffers the window has not shown. \
             Buffers another window shows are passed over while another will do \
             (switch-to-prev-buffer-skip)."
        );
        ed.define_command(
            Command::new(name, Local, &doc, here!())
                .keys(&[(GLOBAL_LAYER, key)])
                .run(move |ed, inv| {
                    ed.cycle_buffer(by.saturating_mul(inv.prefix_arg.unwrap_or(1)))
                }),
        );
    }
    // See spec/engine/faces-themes#R88.
    ed.define_core_setting(
        crate::settings::spec(
            WORKSPACE_PREVIEW,
            crate::package::SettingKind::Choice(&["row", "list", "strip", "none"]),
            Value::Str("row".to_owned()),
            "What is shown for a moment after a step to another workspace (workspace-left, \
             workspace-right, workspace-new): row, the workspaces side by side; list, one \
             under the other with how many buffers each has; strip, nothing then, since they \
             are always at the top of the frame, side by side; none, nothing.",
        ),
        None,
    );
    // In the workspace's own order, as the list after them shows it (faces-themes R88):
    // where next-buffer follows the window's history, these step down and up the list.
    for (name, by, which) in [
        ("workspace-next-buffer", 1i64, "next"),
        ("workspace-previous-buffer", -1, "previous"),
    ] {
        let doc = format!(
            "Show the current workspace's {which} buffer in the selected window, in the \
             order the workspace lists its buffers (the order they were made), wrapping at \
             the ends; with a count, that many steps. Unlike {which}-buffer, which follows the \
             window's history, the order does not change with use."
        );
        ed.define_command(
            Command::new(name, Local, &doc, here!()).run(move |ed, inv| {
                let steps = by.saturating_mul(inv.prefix_arg.unwrap_or(1));
                ed.step_buffer_in_workspace(steps)
            }),
        );
    }
    for (name, by, side) in [
        ("workspace-move-left", -1i64, "left"),
        ("workspace-move-right", 1, "right"),
    ] {
        let doc = format!(
            "Move the current workspace one place to the {side} in the row; with a count, \
             that many places. It stops at the end of the row."
        );
        ed.define_command(
            Command::new(name, Local, &doc, here!()).run(move |ed, inv| {
                let count = inv.prefix_arg.unwrap_or(1);
                let id = ed.current_workspace();
                let place = ed.shift_workspace(id, by.saturating_mul(count))?;
                ed.set_message(format!(
                    "Workspace {} of {}",
                    place + 1,
                    ed.workspace_count()
                ));
                Ok(())
            }),
        );
    }
    ed.define_command(
        Command::new(
            "workspace-switch",
            Local,
            "Read a workspace name in the minibuffer and go to that workspace. Given a name as an \
             argument, does not read one.",
            here!(),
        )
        .run(|ed, inv| match string_arg(inv)? {
            Some(name) => {
                let id = ed.find_workspace(name).ok_or_else(|| {
                    WireError::new(BAD_INPUT, format!("No workspace named {name}"))
                })?;
                ed.switch_to_workspace(id)
            }
            None => {
                let candidates = ed.workspace_candidates();
                let action = PromptAction::Command("workspace-switch".to_owned());
                ed.prompt(
                    Prompt::new("Switch to workspace: ", action)
                        .candidates(candidates)
                        .category(crate::minibuffer::Category::Workspaces)
                        .require_match(true)
                        .sorted_by_use("workspaces"),
                )
            }
        }),
    );
    ed.define_command(
        Command::new(
            "workspace-rename",
            Local,
            "Read a name in the minibuffer and give it to the current workspace. An empty name \
             takes the name away, so the workspace is called by its number again. Given a name as an \
             argument, does not read one.",
            here!(),
        )
        .run(|ed, inv| match string_arg(inv)? {
            Some(name) => {
                let id = ed.current_workspace();
                ed.rename_workspace(id, name)?;
                let name = ed.workspace_name(id).unwrap_or("").to_owned();
                ed.set_message(format!("Workspace {name}"));
                Ok(())
            }
            None => {
                let id = ed.current_workspace();
                let initial = match ed.workspace_is_named(id) {
                    true => ed.workspace_name(id).unwrap_or("").to_owned(),
                    false => String::new(),
                };
                let action = PromptAction::Command("workspace-rename".to_owned());
                ed.prompt(Prompt::new("Rename workspace: ", action).initial_input(initial))
            }
        }),
    );
    ed.define_command(
        Command::new(
            "workspace-new",
            Local,
            "Create a workspace with an empty *scratch* to the right of the current one in the \
             row, and go there.",
            here!(),
        )
        .run(|ed, _| ed.new_workspace_beside(true)),
    );
    ed.define_command(
        Command::new(
            "workspace-new-left",
            Local,
            "Create a workspace with an empty *scratch* to the left of the current one in the \
             row, and go there.",
            here!(),
        )
        .run(|ed, _| ed.new_workspace_beside(false)),
    );
    ed.define_command(
        Command::new(
            "workspace-close",
            Local,
            "Remove the current workspace and its buffers and go to the most recently used other \
             workspace. If it holds buffers with unsaved changes to their files, it is removed \
             only after a yes, by workspace-close-discard-changes. This cannot be undone.",
            here!(),
        )
        .run(|ed, inv| {
            let id = workspace_arg(ed, inv)?;
            let unsaved = ed.modified_file_buffers_in(id).len();
            if unsaved == 0 || ed.workspace_count() == 1 {
                return ed.close_workspace(id);
            }
            let name = ed.workspace_name(id).unwrap_or("").to_owned();
            let question = match unsaved {
                1 => format!("Workspace {name} has 1 buffer with unsaved changes; close anyway?"),
                n => {
                    format!("Workspace {name} has {n} buffers with unsaved changes; close anyway?")
                }
            };
            ed.confirm(&question, move |_| {
                Ok(AfterPrompt::Run {
                    command: CLOSE_DISCARD.to_owned(),
                    prefix_arg: None,
                    args: vec![Value::Int(id as i64)],
                })
            })
        }),
    );
    ed.define_command(
        Command::new(
            CLOSE_DISCARD,
            External,
            "Remove a workspace (the current one, or the one whose id is given) and its buffers \
             without asking, discarding any unsaved changes. This cannot be undone, which is why \
             it is declared external although no file changes.",
            here!(),
        )
        .run(|ed, inv| {
            let id = workspace_arg(ed, inv)?;
            ed.close_workspace(id)
        }),
    );
    ed.define_command(
        Command::new(
            "workspace-next",
            Local,
            "Go to the next workspace in the row, wrapping at the end.",
            here!(),
        )
        .run(|ed, inv| ed.cycle_workspace(inv.prefix_arg.unwrap_or(1))),
    );
    ed.define_command(
        Command::new(
            "workspace-previous",
            Local,
            "Go to the previous workspace in the row, wrapping at the start.",
            here!(),
        )
        .run(|ed, inv| ed.cycle_workspace(inv.prefix_arg.unwrap_or(1).saturating_neg())),
    );
    ed.define_command(
        Command::new(
            "workspace-select",
            Local,
            "Go to a workspace by its number in the row, counting from 1. \
             The number is the prefix argument or the digit the command was typed with.",
            here!(),
        )
        .run(|ed, inv| {
            let typed = match inv.last_key.map(|k| k.key) {
                Some(Key::Char(c)) => c.to_digit(10).map(i64::from),
                _ => None,
            };
            let number = inv.prefix_arg.or(typed).ok_or_else(|| {
                WireError::new(BAD_INPUT, "workspace-select needs a workspace number")
            })?;
            let ids = ed.workspaces();
            let id = usize::try_from(number)
                .ok()
                .and_then(|n| n.checked_sub(1))
                .and_then(|index| ids.get(index))
                .ok_or_else(|| workspace_error(format!("No workspace {number}")))?;
            ed.switch_to_workspace(*id)
        }),
    );
    ed.define_command(
        Command::new(
            "workspace-move-buffer",
            Local,
            "Read a workspace's name in the minibuffer and move the current buffer there \
             (tabspaces: tabspaces-remove-current-buffer, then the buffer in the other \
             tab). A name no workspace has makes a workspace of \
             that name at the end of the row. This workspace's window shows its next buffer, \
             and the moved buffer is the one the other workspace shows. Given a name as an \
             argument, does not read one.",
            here!(),
        )
        .run(|ed, inv| match string_arg(inv)? {
            Some(name) => {
                let buffer = ed.current_buffer();
                if ed.buffer_workspace(buffer).is_none() {
                    return Err(workspace_error(
                        "This buffer belongs to no workspace and cannot be moved",
                    ));
                }
                if ed.find_workspace(name.trim()) == Some(ed.current_workspace()) {
                    return Err(workspace_error(format!(
                        "The buffer is in workspace {} already",
                        name.trim()
                    )));
                }
                let to = ed.workspace_named_or_new(name)?;
                ed.move_buffer_to_workspace(buffer, to)?;
                let shown = ed.buffer_name(buffer).unwrap_or("").to_owned();
                let to = ed.workspace_name(to).unwrap_or("").to_owned();
                ed.set_message(format!("Moved {shown} to workspace {to}"));
                Ok(())
            }
            None => {
                let current = ed.current_workspace();
                let candidates = ed
                    .workspace_candidates()
                    .into_iter()
                    .filter(|c| ed.find_workspace(&c.text) != Some(current))
                    .collect();
                let action = PromptAction::Command("workspace-move-buffer".to_owned());
                ed.prompt(
                    Prompt::new("Move buffer to workspace: ", action)
                        .candidates(candidates)
                        .category(crate::minibuffer::Category::Workspaces)
                        .sorted_by_use("workspaces"),
                )
            }
        }),
    );
    ed.define_command(
        Command::new(
            "switch-to-buffer-any-workspace",
            Local,
            "Read the name of a buffer of any workspace in the minibuffer, written \
             workspace/buffer, and go to that workspace and buffer (tabspaces' \
             tabspaces-switch-buffer-and-tab). With a prefix argument (SPC u SPC b B) the buffer \
             is brought into the current workspace instead, as workspace-move-buffer would move \
             it, and shown here. Given such a name as an argument, does not read one.",
            here!(),
        )
        .run(|ed, inv| match string_arg(inv)? {
            Some(name) => {
                let id = ed
                    .all_buffers()
                    .into_iter()
                    .find(|id| ed.qualified_buffer_name(*id).as_deref() == Some(name))
                    .ok_or_else(|| WireError::new(BAD_INPUT, format!("No buffer {name}")))?;
                let here = ed.current_workspace();
                let elsewhere = ed.buffer_workspace(id).is_some_and(|own| own != here);
                if inv.prefix_arg.is_some() && elsewhere {
                    ed.move_buffer_to_workspace(id, here)?;
                    let shown = ed.buffer_name(id).unwrap_or("").to_owned();
                    ed.set_message(format!("Brought {shown} here"));
                }
                ed.switch_to_buffer(id)
            }
            None => {
                let candidates = ed
                    .all_buffers()
                    .into_iter()
                    .filter_map(|id| Some(Candidate::new(ed.qualified_buffer_name(id)?)))
                    .collect();
                let bring = inv.prefix_arg;
                let question = if bring.is_some() {
                    "Bring buffer here (any workspace): "
                } else {
                    "Switch to buffer (any workspace): "
                };
                ed.prompt(
                    Prompt::call(question, move |_, answer| {
                        Ok(AfterPrompt::Run {
                            command: "switch-to-buffer-any-workspace".to_owned(),
                            prefix_arg: bring,
                            args: vec![Value::Str(answer.to_owned())],
                        })
                    })
                    .candidates(candidates)
                    .category(crate::minibuffer::Category::QualifiedBuffers)
                    .require_match(true)
                    .keep_order(),
                )
            }
        }),
    );
}

/// edom's leader keys for workspaces (`SPC TAB …`, decision 0035). Called
/// when evil defines its layers.
pub(crate) fn bind_leader(ed: &mut Editor) {
    let mut bindings = vec![
        ("SPC TAB TAB".to_owned(), "workspace-switch"),
        ("SPC TAB n".to_owned(), "workspace-new"),
        ("SPC TAB d".to_owned(), "workspace-close"),
        ("SPC TAB r".to_owned(), "workspace-rename"),
        ("SPC TAB ]".to_owned(), "workspace-next"),
        ("SPC TAB [".to_owned(), "workspace-previous"),
    ];
    for digit in 1..=9 {
        bindings.push((format!("SPC TAB {digit}"), "workspace-select"));
    }
    for (key, command) in bindings {
        ed.bind_key_str(EVIL_LEADER_LAYER, &key, command)
            .expect("leader binding is valid");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_recognised() {
        for name in ["1", "42", " 7 "] {
            assert!(names_a_number(name), "{name}");
        }
        for name in ["notes", "1,0", "-1", "1.5", "a1", ""] {
            assert!(!names_a_number(name), "{name}");
        }
        assert_eq!(number_name(0), "1");
    }

    #[test]
    fn unknown_nodes_belong_to_no_workspace() {
        let ed = Editor::new();
        assert_eq!(ed.buffer_workspace(99), None);
        assert_eq!(ed.buffer_workspace(Tree::ROOT), None);
        assert_eq!(ed.buffer_workspace(1), Some(ed.current_workspace()));
    }
}
