//! Which buffer a window shows when it leaves one, as Emacs's `switch-to-prev-buffer` and
//! `switch-to-next-buffer` choose it: for `previous-buffer` and `next-buffer`, for
//! `quit-window`, and for a window whose buffer was killed (Emacs's
//! `replace-buffer-in-windows`). Each window keeps the buffers it showed, most recent first
//! (`window-prev-buffers`, [`super::Window::previous`]), and those `previous-buffer` went
//! back from (`window-next-buffers`, [`super::Window::next`]).
//! `switch-to-prev-buffer-skip` says which buffers are passed over while another will do:
//! by default those another window of the workspace shows (decision WIN-0023,
//! spec/core/windows.md R19, R45).

use edom_protocol::{BufferId, Value, WireError};

use super::{WindowId, PREVIOUS_LIMIT};
use crate::editor::Editor;
use crate::minibuffer::BAD_INPUT;
use crate::package::SettingKind;

/// The setting's name, as Emacs's.
pub(crate) const SWITCH_TO_PREV_BUFFER_SKIP: &str = "switch-to-prev-buffer-skip";

/// The most steps one `next-buffer` or `previous-buffer` takes, whatever its count.
pub(crate) const MAX_STEPS: u64 = 100;

/// What becomes of the buffer a window leaves: Emacs's BURY-OR-KILL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Leaving {
    /// It stays where it was in the window's lists (`previous-buffer`).
    Keep,
    /// The window is done with it (`quit-window`).
    Bury,
    /// It is gone.
    Kill,
}

/// The values of `switch-to-prev-buffer-skip`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Skip {
    /// `nil`: any buffer will do.
    Nothing,
    /// `this`: not one another window of the window's workspace shows.
    This,
    /// `visible` (or 0): not one a window shows in a workspace a frame shows.
    Visible,
    /// `t`: not one any window of any workspace shows.
    Everywhere,
}

impl Editor {
    fn prev_buffer_skip(&self) -> Skip {
        match self.setting_value(SWITCH_TO_PREV_BUFFER_SKIP) {
            Some(Value::Bool(false)) => Skip::Nothing,
            Some(Value::Bool(true)) => Skip::Everywhere,
            Some(Value::Int(0)) => Skip::Visible,
            Some(Value::Str(s)) if s == "visible" => Skip::Visible,
            _ => Skip::This,
        }
    }

    /// Whether `skip` passes over `buffer` for `window`: a window other than `window` that
    /// `skip` looks at shows it.
    fn skipped_for(&self, skip: Skip, window: WindowId, buffer: BufferId) -> bool {
        let home = self.window_workspace(window);
        self.workspaces
            .iter()
            .filter(|ws| match skip {
                Skip::Nothing => false,
                Skip::This => Some(ws.id) == home,
                Skip::Visible => {
                    Some(ws.id) == home || self.frames.list.iter().any(|f| f.workspace == ws.id)
                }
                Skip::Everywhere => true,
            })
            .flat_map(|ws| ws.windows.list.iter())
            .any(|win| win.id != window && win.buffer == buffer)
    }

    /// The first of `candidates` that `switch-to-prev-buffer-skip` does not pass over for
    /// `window`, else the first it passed over: with no other, a buffer another window shows
    /// will do.
    fn first_not_skipped(
        &self,
        window: WindowId,
        candidates: impl IntoIterator<Item = BufferId>,
    ) -> Option<BufferId> {
        let skip = self.prev_buffer_skip();
        let mut skipped = None;
        for buffer in candidates {
            if !self.skipped_for(skip, window, buffer) {
                return Some(buffer);
            }
            skipped.get_or_insert(buffer);
        }
        skipped
    }

    /// Whether `window`, showing `old`, may be given `buffer`: it exists, is not `old` nor
    /// the minibuffer, and the window's workspace may show it (R3).
    fn may_take(&self, window: WindowId, old: BufferId, buffer: BufferId) -> bool {
        buffer != old
            && self.buffer(buffer).is_some()
            && Some(buffer) != self.minibuffer_buffer()
            && self
                .window_workspace(window)
                .is_some_and(|ws| self.workspace_may_show(ws, buffer))
    }

    /// The workspace's buffers in most-recently-used order, without those whose names
    /// start with a space, which Emacs leaves out of a window's choices too.
    fn listed_buffers(&self, window: WindowId) -> Vec<BufferId> {
        let Some(workspace) = self.window_workspace(window) else {
            return Vec::new();
        };
        self.recent_buffers_in(workspace)
            .into_iter()
            .filter(|b| !self.buffer_name(*b).is_some_and(|n| n.starts_with(' ')))
            .collect()
    }

    /// The buffer `switch-to-prev-buffer` would show in `window`: the buffers the window
    /// showed, most recent first; then the workspace's other buffers (least recently used
    /// first when stepping back, so that `next-buffer` and `previous-buffer` go round in
    /// opposite directions; most recently used first when the buffer goes); then those the
    /// window went back from. Stepping back passes over those it went back from in the
    /// first two. `None` when the window has no other buffer to show.
    pub(crate) fn prev_buffer_for(&self, window: WindowId, leaving: Leaving) -> Option<BufferId> {
        let win = self.win(window)?;
        let old = win.buffer;
        let keep = leaving == Leaving::Keep;
        let not_next = |b: &BufferId| !keep || !win.next.contains(b);
        let mut listed = self.listed_buffers(window);
        if keep {
            listed.reverse();
        }
        let candidates = win
            .previous
            .iter()
            .map(|p| p.0)
            .filter(not_next)
            .chain(listed.into_iter().filter(not_next))
            .chain(
                win.next
                    .iter()
                    .rev()
                    .copied()
                    .filter(|b| win.previous.iter().any(|p| p.0 == *b)),
            )
            .filter(|b| self.may_take(window, old, *b));
        self.first_not_skipped(window, candidates)
    }

    /// The buffer `switch-to-next-buffer` would show in `window`: those `previous-buffer`
    /// went back from, latest first; then the workspace's buffers the window has not shown,
    /// most recently used first; then those it showed, oldest first.
    fn next_buffer_for(&self, window: WindowId) -> Option<BufferId> {
        let win = self.win(window)?;
        let old = win.buffer;
        let listed = self.listed_buffers(window);
        let candidates = win
            .next
            .iter()
            .copied()
            .chain(
                listed
                    .into_iter()
                    .filter(|b| !win.previous.iter().any(|p| p.0 == *b)),
            )
            .chain(win.previous.iter().rev().map(|p| p.0))
            .filter(|b| self.may_take(window, old, *b));
        self.first_not_skipped(window, candidates)
    }

    /// The buffer the selected window of `workspace` shows when its buffer is killed, as
    /// `replace-buffer-in-windows` picks it; `None` when there is none to show.
    pub(crate) fn replacement_buffer(&self, workspace: crate::tree::NodeId) -> Option<BufferId> {
        let window = self.workspace_selected_window(workspace)?;
        self.prev_buffer_for(window, Leaving::Kill)
    }

    /// Show in the selected window the buffer `switch-to-prev-buffer` picks
    /// ([`Editor::prev_buffer_for`]), and keep the window's lists as Emacs does: the buffer
    /// left goes to the front of the buffers it went back from, or, when the window is done
    /// with it, out of both lists. Returns the buffer shown, or `None` when there was none.
    pub(crate) fn switch_to_prev_buffer(
        &mut self,
        leaving: Leaving,
    ) -> Result<Option<BufferId>, WireError> {
        let window = self.selected_window();
        let Some(new) = self.prev_buffer_for(window, leaving) else {
            return Ok(None);
        };
        let Some(win) = self.win(window) else {
            return Ok(None);
        };
        let (old, mut next) = (win.buffer, win.next.clone());
        self.switch_to_buffer(new)?;
        next.retain(|b| *b != new && *b != old);
        if let Some((w, i)) = self.window_index(window) {
            let win = &mut self.workspaces[w].windows.list[i];
            match leaving {
                Leaving::Keep => next.insert(0, old),
                Leaving::Bury | Leaving::Kill => win.previous.retain(|p| p.0 != old),
            }
            next.truncate(PREVIOUS_LIMIT);
            win.next = next;
        }
        Ok(Some(new))
    }

    /// Show in the selected window the buffer `switch-to-next-buffer` picks
    /// ([`Editor::next_buffer_for`]); it leaves the buffers the window went back from.
    pub(crate) fn switch_to_next_buffer(&mut self) -> Result<Option<BufferId>, WireError> {
        let window = self.selected_window();
        let Some(new) = self.next_buffer_for(window) else {
            return Ok(None);
        };
        let next = self.win(window).map(|w| w.next.clone()).unwrap_or_default();
        self.switch_to_buffer(new)?;
        if let Some((w, i)) = self.window_index(window) {
            let win = &mut self.workspaces[w].windows.list[i];
            win.next = next.into_iter().filter(|b| *b != new).collect();
        }
        Ok(Some(new))
    }
}

/// `switch-to-prev-buffer-skip` takes nil, t, `this`, `visible` and 0; not another number.
fn apply_skip(ed: &mut Editor, _: Option<BufferId>) -> Result<(), WireError> {
    match ed.setting_value(SWITCH_TO_PREV_BUFFER_SKIP) {
        Some(Value::Int(n)) if n != 0 => Err(WireError::new(
            BAD_INPUT,
            "switch-to-prev-buffer-skip takes nil, t, this, visible or 0",
        )),
        _ => Ok(()),
    }
}

pub(crate) fn install(ed: &mut Editor) {
    ed.define_core_setting(
        crate::settings::spec(
            SWITCH_TO_PREV_BUFFER_SKIP,
            // Int first, so that 0 is Emacs's 0 and not #f.
            SettingKind::Or(&[
                SettingKind::Int,
                SettingKind::Bool,
                SettingKind::Choice(&["this", "visible"]),
            ]),
            Value::Str("this".to_owned()),
            "Which buffers next-buffer, previous-buffer, quit-window and a window whose buffer \
             was killed pass over while another buffer will do, as Emacs's option of that \
             name: this (the default) passes over a buffer another window of the workspace \
             shows; visible, or 0, one a window shows in any workspace a frame shows; t, one \
             any window shows; nil passes over none. When every other buffer is passed over, \
             the first of them is shown after all. Choosing a buffer yourself (C-x b, SPC b b, \
             :b) is never affected.",
        ),
        Some(apply_skip),
    );
}
