//! Frames: the OS windows of one edom, as Emacs calls them (`make-frame`).
//!
//! There is one editor, one Lisp, one set of buffers and one undo log however many frames
//! there are. The workspaces are one list, as in xmonad or i3: each frame shows one
//! workspace, no workspace is shown in two frames at once, and a workspace no frame shows
//! waits in the list. The frame that has the keyboard is the focused frame, and the
//! editor's current workspace is the one it shows. Each frame has its own size, so a
//! workspace's windows are sized by the frame that shows it, and its place on the screen,
//! which `windmove` uses to go from one frame to the next. "Window" keeps meaning a split
//! inside a frame. See docs/design/decisions/windows.md, WIN-0018.

use edom_protocol::{BufferId, Effect, WireError};

use crate::command::Command;
use crate::editor::Editor;
use crate::editor::GLOBAL_LAYER;
use crate::here;
use crate::minibuffer::MINIBUFFER_ACTIVE;
use crate::tree::NodeId;
use crate::window::{Axis, Direction, WindowId};

/// Names a frame for as long as it exists. The first frame is 1.
pub type FrameId = u64;

/// Error kind: a frame operation cannot be done (no such frame).
pub const FRAME_ERROR: &str = "frame-error";

/// Text lines and columns a frame's window area holds before its host has said.
const DEFAULT_LINES: usize = 24;
const DEFAULT_COLUMNS: usize = 80;
/// The most lines and columns a window area may be taken to hold (spec/core/windows.md#R73).
pub(crate) const AREA_MAX: usize = 10_000;

/// How far right and down of the focused frame a new frame opens, in points (WIN-0020).
pub const FRAME_CASCADE: i32 = 30;

/// Where a frame is on the screen, in the host's points, from the top-left corner of the
/// main screen, y downwards: the top-left corner of its OS window (title bar included) and
/// the size of its drawing area.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ScreenRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl ScreenRect {
    fn start(self, axis: Axis) -> f64 {
        match axis {
            Axis::Columns => f64::from(self.x),
            Axis::Rows => f64::from(self.y),
        }
    }

    fn extent(self, axis: Axis) -> f64 {
        match axis {
            Axis::Columns => f64::from(self.width),
            Axis::Rows => f64::from(self.height),
        }
    }

    fn end(self, axis: Axis) -> f64 {
        self.start(axis) + self.extent(axis)
    }

    fn centre(self, axis: Axis) -> f64 {
        self.start(axis) + self.extent(axis) / 2.0
    }
}

/// One frame.
#[derive(Debug, Clone)]
pub(crate) struct Frame {
    pub(crate) id: FrameId,
    /// The workspace it shows.
    pub(crate) workspace: NodeId,
    /// Text lines and columns of its whole window area, as far as its host has said:
    /// what the windows of its workspace are estimated from until each has a size.
    pub(crate) lines: usize,
    pub(crate) columns: usize,
    /// Where it is on the screen, once its host has said.
    pub(crate) screen: Option<ScreenRect>,
}

/// The editor's frames.
#[derive(Debug, Default)]
pub(crate) struct Frames {
    /// In the order they were made.
    pub(crate) list: Vec<Frame>,
    /// The frame that has the keyboard.
    pub(crate) focused: FrameId,
    /// The frames in the order they last had the keyboard, most recent first.
    recent: Vec<FrameId>,
    next_id: FrameId,
    /// A command asked for this frame to be given the keyboard ([`Editor::take_frame_focus`]).
    focus_request: Option<FrameId>,
}

fn frame_error(message: impl Into<String>) -> WireError {
    WireError::new(FRAME_ERROR, message)
}

impl Frames {
    fn get(&self, id: FrameId) -> Option<&Frame> {
        self.list.iter().find(|f| f.id == id)
    }

    fn get_mut(&mut self, id: FrameId) -> Option<&mut Frame> {
        self.list.iter_mut().find(|f| f.id == id)
    }

    /// A new frame showing `workspace`, sized as `like` until its host says. Not focused.
    pub(crate) fn add(&mut self, workspace: NodeId, like: Option<FrameId>) -> FrameId {
        self.next_id += 1;
        let id = self.next_id;
        let (lines, columns) = like
            .and_then(|like| self.get(like))
            .map_or((DEFAULT_LINES, DEFAULT_COLUMNS), |f| (f.lines, f.columns));
        self.list.push(Frame {
            id,
            workspace,
            lines,
            columns,
            screen: None,
        });
        self.recent.push(id);
        id
    }

    fn touch(&mut self, id: FrameId) {
        self.recent.retain(|f| *f != id);
        self.recent.insert(0, id);
    }
}

impl Editor {
    // ----- reading -------------------------------------------------------------------------

    /// The frames, in the order they were made. At least one.
    pub fn frames(&self) -> Vec<FrameId> {
        self.frames.list.iter().map(|f| f.id).collect()
    }

    /// The frame that has the keyboard: the one that shows the current workspace.
    pub fn focused_frame(&self) -> FrameId {
        self.frames.focused
    }

    /// The workspace a frame shows.
    pub fn frame_workspace(&self, frame: FrameId) -> Option<NodeId> {
        self.frames.get(frame).map(|f| f.workspace)
    }

    /// The frame that shows a workspace, if one does.
    pub fn workspace_frame(&self, workspace: NodeId) -> Option<FrameId> {
        self.frames
            .list
            .iter()
            .find(|f| f.workspace == workspace)
            .map(|f| f.id)
    }

    /// The frame a window is in: the one that shows its workspace.
    pub fn window_frame(&self, window: WindowId) -> Option<FrameId> {
        self.workspace_frame(self.window_workspace(window)?)
    }

    /// Where a frame is on the screen, as its host last said.
    pub fn frame_screen_rect(&self, frame: FrameId) -> Option<ScreenRect> {
        self.frames.get(frame)?.screen
    }

    /// The text lines and columns of a frame's whole window area, as far as its host has
    /// said (an estimate before).
    pub fn frame_size(&self, frame: FrameId) -> Option<(usize, usize)> {
        self.frames.get(frame).map(|f| (f.lines, f.columns))
    }

    /// The lines and columns of the window area a workspace's windows are sized by: those
    /// of the frame that shows it, or of the focused frame, where it would be shown.
    pub(crate) fn workspace_area(&self, workspace: NodeId) -> (usize, usize) {
        let frame = self
            .frames
            .list
            .iter()
            .find(|f| f.workspace == workspace)
            .or_else(|| self.frames.get(self.frames.focused));
        frame.map_or((DEFAULT_LINES, DEFAULT_COLUMNS), |f| (f.lines, f.columns))
    }

    /// Note what a window's reported size says about the whole window area of the frame
    /// that shows `workspace`.
    pub(crate) fn set_workspace_area(&mut self, workspace: NodeId, lines: usize, columns: usize) {
        if let Some(frame) = self
            .frames
            .list
            .iter_mut()
            .find(|f| f.workspace == workspace)
        {
            // A report from a tiny window implies a huge area: it is capped
            // (spec/core/windows.md#R73), and so is every estimate made from it.
            frame.lines = lines.clamp(1, AREA_MAX);
            frame.columns = columns.clamp(1, AREA_MAX);
        }
    }

    /// The workspaces no frame but `frame` shows, in the order of the row: those a frame
    /// may cycle through.
    pub(crate) fn workspaces_free_for(&self, frame: FrameId) -> Vec<NodeId> {
        self.workspaces()
            .into_iter()
            .filter(|ws| self.workspace_frame(*ws).is_none_or(|f| f == frame))
            .collect()
    }

    /// Whether a command asked for a frame to be given the keyboard and the host has not
    /// taken the request ([`Editor::take_frame_focus`]).
    pub fn frame_focus_requested(&self) -> bool {
        self.frames.focus_request.is_some()
    }

    /// The frame a command asked to be given the keyboard since the last call. A host
    /// with several OS windows focuses that one's.
    pub fn take_frame_focus(&mut self) -> Option<FrameId> {
        self.frames.focus_request.take()
    }

    // ----- changing ------------------------------------------------------------------------

    /// The first frame, showing the first workspace. Called once, at start.
    pub(crate) fn init_frames(&mut self, workspace: NodeId) {
        let id = self.frames.add(workspace, None);
        self.frames.focused = id;
    }

    /// Called when `workspace` becomes current ([`Editor::show`]): the frame that shows it
    /// gets the keyboard, and a command asks its host to focus it; a workspace no frame
    /// shows is shown in the focused frame instead of the one it had.
    pub(crate) fn frames_show(&mut self, workspace: NodeId) {
        match self.workspace_frame(workspace) {
            Some(frame) if frame != self.frames.focused => {
                self.frames.focused = frame;
                self.frames.touch(frame);
                self.frames.focus_request = Some(frame);
            }
            Some(_) => {}
            None => {
                let focused = self.frames.focused;
                if let Some(frame) = self.frames.get_mut(focused) {
                    frame.workspace = workspace;
                }
            }
        }
    }

    /// The host gave a frame the keyboard (its OS window became key): it becomes the
    /// focused frame and the workspace it shows current. Fails while a prompt is open: the
    /// keys stay with the prompt, in the frame that opened it.
    pub fn focus_frame(&mut self, frame: FrameId) -> Result<(), WireError> {
        let workspace = self
            .frame_workspace(frame)
            .ok_or_else(|| frame_error(format!("no frame {frame}")))?;
        if frame == self.frames.focused {
            return Ok(());
        }
        if self.minibuffer().is_some() {
            return Err(WireError::new(
                MINIBUFFER_ACTIVE,
                "Cannot change frames while the minibuffer is active",
            ));
        }
        self.frames.focused = frame;
        self.frames.touch(frame);
        let buffer = self
            .workspace_current_buffer(workspace)
            .expect("a frame shows a workspace that exists");
        self.show(workspace, buffer);
        self.frame_focused();
        // A question waiting for the selected window is asked now, as after a click
        // (spec/web/browser-security.md#R42).
        self.web_ask_waiting();
        Ok(())
    }

    /// The host says where a frame is on the screen (it moved, or was resized).
    pub fn set_frame_screen_rect(&mut self, frame: FrameId, rect: ScreenRect) {
        if let Some(f) = self.frames.get_mut(frame) {
            if f.screen != Some(rect) {
                f.screen = Some(rect);
                self.note_session_change();
            }
        }
    }

    /// Open a frame (`make-frame`): a new workspace, beside the current one in the row,
    /// whose one window shows the current buffer, in a new frame that gets the keyboard,
    /// [`FRAME_CASCADE`] points right of and below the focused frame. The buffer stays in
    /// its workspace, whose frame keeps showing it: the new workspace shows it as a guest,
    /// with a point of its own (WIN-0020), and has a `*scratch*` of its own. A page or a
    /// PDF, which a host shows in one place only (WIN-0017), moves to the new workspace
    /// instead, and the workspace it leaves shows its next buffer. A buffer of no workspace
    /// is shown there and stays where it is. Fails while a prompt is open.
    pub fn make_frame(&mut self) -> Result<FrameId, WireError> {
        self.make_frame_showing(self.current_buffer())
    }

    /// [`Editor::make_frame`], the new frame showing `buffer` rather than the current
    /// buffer (`switch-to-buffer-other-frame`, `find-file-other-frame`): as a guest, or
    /// moved there if it is a page or a PDF.
    pub fn make_frame_showing(&mut self, buffer: BufferId) -> Result<FrameId, WireError> {
        self.buf(buffer)?;
        if self.minibuffer().is_some() {
            return Err(WireError::new(
                MINIBUFFER_ACTIVE,
                "Cannot make a frame while the minibuffer is active",
            ));
        }
        // Each frame is an OS window, a GPU surface and a workspace; a restore keeps as
        // many (spec/core/windows.md#R85).
        if self.frames().len() >= crate::session::FRAMES_RESTORED_MAX {
            return Err(frame_error(format!(
                "At most {} frames",
                crate::session::FRAMES_RESTORED_MAX
            )));
        }
        let from = self.current_workspace();
        let at = self.workspace_index(from).map_or(0, |i| i + 1);
        let workspace = self.add_workspace(at);
        let focused = self.frames.focused;
        let screen = self
            .frames
            .get(focused)
            .and_then(|f| f.screen)
            .map(|r| ScreenRect {
                x: r.x.saturating_add(FRAME_CASCADE),
                y: r.y.saturating_add(FRAME_CASCADE),
                ..r
            });
        let id = self.frames.add(workspace, Some(focused));
        if let Some(frame) = self.frames.get_mut(id) {
            frame.screen = screen;
        }
        // The workspace it is made for is shown in the new frame, not the focused one.
        self.frames.focused = id;
        self.frames.touch(id);
        self.frames.focus_request = Some(id);
        let owned = self.buffer_workspace(buffer).is_some();
        if owned && self.native_surfaces().contains(&buffer) {
            self.move_buffer_to_workspace(buffer, workspace)?;
            self.show(workspace, buffer);
        } else {
            self.add_workspace_guest(workspace, buffer);
            self.show(workspace, buffer);
        }
        self.note_session_change();
        Ok(id)
    }

    /// Give the keyboard to the frame `n` after the focused one in the order frames were
    /// made, before it for a negative `n`, going round (`other-frame`), and ask the host to
    /// bring its OS window forward. With one frame nothing changes, as in Emacs.
    pub fn other_frame(&mut self, n: i64) -> Result<(), WireError> {
        let list = self.frames();
        let at = list
            .iter()
            .position(|f| *f == self.frames.focused)
            .unwrap_or(0);
        // In i128, so no count overflows (spec/core/windows.md#R71): the frame `n` places
        // round from this one, exactly.
        let Some(len) = i128::try_from(list.len()).ok().filter(|len| *len > 0) else {
            return Ok(());
        };
        let to = (at as i128 + i128::from(n)).rem_euclid(len);
        let next = list[usize::try_from(to).unwrap_or(0)];
        if next == self.frames.focused {
            return Ok(());
        }
        self.focus_frame(next)?;
        self.frames.focus_request = Some(next);
        Ok(())
    }

    /// Close a frame (`delete-frame`, or its OS window's close button). Its workspace
    /// stays in the list, shown by no frame. If it was focused, the frame that had the
    /// keyboard before it gets it. The last frame is not closed: closing it quits, which
    /// is the caller's to do.
    pub fn delete_frame(&mut self, frame: FrameId) -> Result<(), WireError> {
        self.frames
            .get(frame)
            .ok_or_else(|| frame_error(format!("no frame {frame}")))?;
        if self.frames.list.len() == 1 {
            return Err(frame_error("Cannot close the only frame"));
        }
        self.frames.list.retain(|f| f.id != frame);
        self.frames.recent.retain(|f| *f != frame);
        if self.frames.focus_request == Some(frame) {
            self.frames.focus_request = None;
        }
        if self.frames.focused == frame {
            let next = self
                .frames
                .recent
                .first()
                .copied()
                .unwrap_or(self.frames.list[0].id);
            if self.minibuffer().is_some() {
                // The prompt was in the frame that went: it is given up.
                self.abort_prompt();
            }
            self.frames.focused = next;
            self.frames.touch(next);
            self.frames.focus_request = Some(next);
            let workspace = self.frame_workspace(next).expect("just found");
            let buffer = self
                .workspace_current_buffer(workspace)
                .expect("a frame shows a workspace that exists");
            self.show(workspace, buffer);
        }
        self.note_session_change();
        Ok(())
    }

    /// After workspaces were removed: a frame whose workspace went shows one no frame
    /// shows, the most recently used first, or a new one. The focused frame's is the
    /// editor's current workspace, which the caller has chosen already.
    pub(crate) fn frames_after_removal(&mut self) {
        let focused = self.frames.focused;
        let current = self.workspace;
        if let Some(frame) = self.frames.get_mut(focused) {
            frame.workspace = current;
        }
        for i in 0..self.frames.list.len() {
            let workspace = self.frames.list[i].workspace;
            if self.ws_exists(workspace) {
                continue;
            }
            let free: Option<NodeId> = self
                .recent_workspaces
                .iter()
                .copied()
                .chain(self.workspaces())
                .find(|ws| self.workspace_frame(*ws).is_none());
            let next = match free {
                Some(next) => next,
                None => self.add_workspace(self.workspace_count()),
            };
            self.frames.list[i].workspace = next;
            self.load_shown_pages(next);
        }
    }

    /// Replace the frames with those of a session: `shown[i]` is the workspace frame `i`
    /// shows and `rects[i]` where it was. The first is the focused frame and keeps the id
    /// of the frame that was focused, so the host's first OS window stays its own. A
    /// workspace shown twice, or gone, is replaced by one no frame shows; with none free
    /// the frame is dropped, so a session makes at most one frame per workspace
    /// (spec/core/windows.md#R69). Linear in the frames and workspaces.
    pub(crate) fn restore_frames(
        &mut self,
        shown: &[(NodeId, Option<ScreenRect>)],
        restored: &[NodeId],
    ) {
        let focused = self.frames.focused;
        let template = self.frames.get(focused).cloned();
        let Some(template) = template else {
            return;
        };
        self.frames.list.clear();
        self.frames.recent.clear();
        // The restored workspaces only: the old ones go after this.
        let all = restored.to_vec();
        let mut taken: std::collections::HashSet<NodeId> = std::collections::HashSet::new();
        let mut cursor = 0;
        for (workspace, rect) in shown {
            let workspace = if !taken.contains(workspace) && self.ws_exists(*workspace) {
                *workspace
            } else {
                while all.get(cursor).is_some_and(|ws| taken.contains(ws)) {
                    cursor += 1;
                }
                match all.get(cursor) {
                    Some(free) => *free,
                    // The first frame always shows something.
                    None if self.frames.list.is_empty() => {
                        self.add_workspace(self.workspace_count())
                    }
                    None => continue,
                }
            };
            taken.insert(workspace);
            let id = if self.frames.list.is_empty() {
                focused
            } else {
                self.frames.next_id += 1;
                self.frames.next_id
            };
            self.frames.list.push(Frame {
                id,
                workspace,
                screen: *rect,
                ..template.clone()
            });
            self.frames.recent.push(id);
        }
        self.frames.focused = focused;
        self.frames.focus_request = None;
        for frame in self.frames.list.clone() {
            self.load_shown_pages(frame.workspace);
        }
    }

    // ----- moving between frames -----------------------------------------------------------

    /// The frame `direction` leads to from `from`, by where the frames are on the screen,
    /// and the window of it a move arrives in: the nearest frame whose near edge is past
    /// the middle of `from` that way, preferring one level with `at` (a screen coordinate
    /// along the other axis: the cursor's), and in it the window at the edge it is entered
    /// by that is level with `at`. `None` when no frame lies that way or a frame's place is
    /// not known.
    pub(crate) fn frame_in_direction(
        &self,
        from: FrameId,
        direction: Direction,
        at: f64,
    ) -> Option<(FrameId, WindowId)> {
        let here = self.frames.get(from)?.screen?;
        let axis = direction.axis();
        let across = match axis {
            Axis::Columns => Axis::Rows,
            Axis::Rows => Axis::Columns,
        };
        let middle = here.centre(axis);
        let best = self
            .frames
            .list
            .iter()
            .filter(|f| f.id != from)
            .filter_map(|f| Some((f, f.screen?)))
            .filter(|(_, rect)| match direction.forward() {
                true => rect.start(axis) > middle,
                false => rect.end(axis) < middle,
            })
            .map(|(f, rect)| {
                let gap = match direction.forward() {
                    true => rect.start(axis) - here.end(axis),
                    false => here.start(axis) - rect.end(axis),
                }
                .max(0.0);
                let off = if at < rect.start(across) {
                    rect.start(across) - at
                } else if at > rect.end(across) {
                    at - rect.end(across)
                } else {
                    0.0
                };
                (f, rect, off, gap)
            })
            .min_by(|a, b| {
                (a.2 > 0.0, a.3, a.2)
                    .partial_cmp(&(b.2 > 0.0, b.3, b.2))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })?;
        let (frame, rect) = (best.0, best.1);
        let extent = rect.extent(across).max(1.0);
        let unit = ((at - rect.start(across)) / extent).clamp(0.0, 0.999_999);
        let window = self.workspace_entry_window(frame.workspace, direction, unit)?;
        Some((frame.id, window))
    }

    /// A frame's place in screen coordinates of a point given in the unit square of its
    /// window area, along `axis`.
    pub(crate) fn frame_screen_coordinate(
        &self,
        frame: FrameId,
        axis: Axis,
        unit: f64,
    ) -> Option<f64> {
        let rect = self.frames.get(frame)?.screen?;
        Some(rect.start(axis) + rect.extent(axis) * unit)
    }
}

/// Define the frame commands.
pub(crate) fn install(ed: &mut Editor) {
    use Effect::{External, Local};

    ed.define_command(
        Command::new(
            "make-frame",
            Local,
            "Open another frame (an OS window of this edom), a little right of and below this \
             one: a new workspace, beside the current one in the row, whose window shows the \
             current buffer too, with a point of its own; this frame keeps showing it. (A page \
             or a PDF moves there instead.) The new frame gets the keyboard.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-x 5 2")])
        .run(|ed, _| ed.make_frame().map(|_| ())),
    );
    // External: closing the only frame quits.
    ed.define_command(
        Command::new(
            "delete-frame",
            External,
            "Close the focused frame. Its workspace stays in the list, shown by no frame, and \
             the frame that had the keyboard before gets it. Closing the only frame quits, as \
             save-buffers-kill-terminal does.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-x 5 0")])
        .run(|ed, _| {
            if ed.frames().len() == 1 {
                return match ed.run_command_with_args("save-buffers-kill-terminal", None, vec![]) {
                    crate::editor::KeyOutcome::Failed { error, .. } => Err(error),
                    _ => Ok(()),
                };
            }
            ed.delete_frame(ed.focused_frame())
        }),
    );
    ed.define_command(
        Command::new(
            "toggle-frame-fullscreen",
            Local,
            "Take the focused frame into the system's full screen, a Space of its own, or out \
             of it, as the green button does.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "<f11>"), (GLOBAL_LAYER, "C-s-f")])
        .run(|ed, _| {
            ed.request_fullscreen_toggle();
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "other-frame",
            Local,
            "Give the keyboard to the next frame, in the order frames were made, and bring it \
             forward; with a prefix argument N, the Nth next (the Nth before for a negative \
             one). With one frame, does nothing.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-x 5 o")])
        .run(|ed, inv| ed.other_frame(inv.prefix_arg.unwrap_or(1))),
    );
}
