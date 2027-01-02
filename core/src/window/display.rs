//! Emacs's `display-buffer` for packages (spec/packages/model.md#R37 to R39, decision
//! 0179): show a buffer in a window by an action (reuse a window that shows it, else split
//! one on a side by a size, else another window), and `fit-window-to-buffer` that leaves
//! alone a window the owner has resized since it was fitted.

use edom_protocol::{BufferId, WireError};

use super::{Axis, Direction, WindowId};
use crate::editor::Editor;

/// How large a window [`Editor::display_buffer`] splits off is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DisplaySize {
    /// This share of the window split, from 0 to 1.
    Share(f64),
    /// About this many columns (or lines, split below or above) of the window split, and
    /// never more than half of it.
    Cells(usize),
}

/// Where a window that already shows the buffer may be reused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Reuse {
    /// One in the workspace of the window the action starts from.
    #[default]
    Workspace,
    /// None: a window is always split off or chosen.
    Never,
}

/// How [`Editor::display_buffer`] shows a buffer: Emacs's action alist, the parts packages
/// use.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct DisplayAction {
    /// The window to start from: its workspace is where a window is reused, and it is the
    /// one split. The selected window when `None`.
    pub from: Option<WindowId>,
    /// Split `from` on this side. `None`: the other window Emacs's `pop-to-buffer` would
    /// take (the least recently selected other window, or one split off the selected
    /// window the way `split-window-sensibly` does), and `from` is the selected window.
    pub side: Option<Direction>,
    /// How large the split-off window is; half when `None`.
    pub size: Option<DisplaySize>,
    pub reuse: Reuse,
    /// Select the window after.
    pub select: bool,
}

impl DisplayAction {
    /// Reuse a window of the workspace, else take another window; nothing selected.
    pub fn new() -> DisplayAction {
        DisplayAction::default()
    }

    /// Start from `window` instead of the selected one.
    pub fn from(mut self, window: WindowId) -> DisplayAction {
        self.from = Some(window);
        self
    }

    /// Split on `side`.
    pub fn side(mut self, side: Direction) -> DisplayAction {
        self.side = Some(side);
        self
    }

    /// Split off this share.
    pub fn share(mut self, share: f64) -> DisplayAction {
        self.size = Some(DisplaySize::Share(share));
        self
    }

    /// Split off about `cells` columns or lines, at most half.
    pub fn cells(mut self, cells: usize) -> DisplayAction {
        self.size = Some(DisplaySize::Cells(cells));
        self
    }

    /// Reuse no window that shows the buffer.
    pub fn no_reuse(mut self) -> DisplayAction {
        self.reuse = Reuse::Never;
        self
    }

    /// Select the window it shows the buffer in.
    pub fn select(mut self, select: bool) -> DisplayAction {
        self.select = select;
        self
    }
}

impl Editor {
    /// Show `buffer` as `action` says (Emacs's `display-buffer`,
    /// spec/packages/model.md#R37): in a window of the starting window's workspace that
    /// shows it already, unless the action reuses none; else in a window split off the
    /// starting window on the action's side and by its size; else in another window.
    /// Returns the window.
    pub fn display_buffer(
        &mut self,
        buffer: BufferId,
        action: &DisplayAction,
    ) -> Result<WindowId, WireError> {
        let from = action.from.unwrap_or_else(|| self.selected_window());
        let workspace = self.window_workspace(from);
        let reused = match action.reuse {
            Reuse::Workspace => self
                .buffer_windows(buffer)
                .into_iter()
                .find(|w| self.window_workspace(*w) == workspace),
            Reuse::Never => None,
        };
        let window = match (reused, action.side) {
            (Some(window), _) => window,
            (None, Some(side)) => {
                let share = action.size.map(|size| match size {
                    DisplaySize::Share(share) => share,
                    DisplaySize::Cells(cells) => {
                        let (lines, columns) = self.window_size(from).unwrap_or((80, 160));
                        let across = match side.axis() {
                            Axis::Columns => columns,
                            Axis::Rows => lines,
                        };
                        (cells as f64 / across.max(1) as f64).min(0.5)
                    }
                });
                let window = self.split_window(from, side, share)?;
                self.set_window_buffer(window, buffer)?;
                window
            }
            (None, None) => {
                let (window, _) = self.other_window_for_display()?;
                self.set_window_buffer(window, buffer)?;
                window
            }
        };
        if action.select {
            self.select_window(window)?;
        }
        Ok(window)
    }

    /// Show `buffer` with what it says of `beside`, as the Agda mode shows its information:
    /// in `beside`'s workspace, whichever is on screen (`buffer` moves there), in the
    /// window there that shows it, else at the right of `beside`'s, fitted to its text: at
    /// most 80 columns or half the area, and no narrower than it opens, 80 columns or half
    /// of what the two have, however little it says yet. Where no window shows `beside`, in
    /// none.
    pub fn display_buffer_beside(
        &mut self,
        buffer: BufferId,
        beside: BufferId,
        select: bool,
    ) -> Result<(), WireError> {
        const COLUMNS: usize = 80;
        let Some(workspace) = self.buffer_workspace(beside) else {
            return self
                .display_buffer(buffer, &DisplayAction::new().select(select))
                .map(|_| ());
        };
        self.carry_buffer_to_workspace(buffer, workspace)?;
        let there = |ed: &Editor, b: BufferId| {
            ed.buffer_windows(b)
                .into_iter()
                .find(|w| ed.window_workspace(*w) == Some(workspace))
        };
        let Some(base) = there(self, beside) else {
            return Ok(());
        };
        let action = DisplayAction::new()
            .from(base)
            .side(Direction::Right)
            .cells(COLUMNS)
            .select(select);
        let window = self.display_buffer(buffer, &action)?;
        let width = |w| {
            self.window_rect(w)
                .map_or(0.0, |rect| rect.extent(Axis::Columns))
        };
        let half = (width(base) + width(window)) / 2.0;
        self.fit_window_unless_resized(window, |axis, (lines, columns), share| match axis {
            Axis::Columns => {
                let area = (columns as f64 / share).round();
                let most = (COLUMNS as f64).min(area / 2.0).floor() as usize;
                (most.min((area * half).floor() as usize), most)
            }
            Axis::Rows => {
                let area = (lines as f64 / share).round();
                (2, (area * 0.35).floor() as usize)
            }
        });
        Ok(())
    }

    /// `fit-window-to-buffer` along the axis of the split `window` is in, between the
    /// bounds `bounds` gives for that axis, its lines and columns and its share of the
    /// area, unless the owner has resized it since it was last fitted here (R38). Returns
    /// whether it was fitted. A window alone in its workspace, or with no share, is not.
    pub fn fit_window_unless_resized(
        &mut self,
        window: WindowId,
        bounds: impl FnOnce(Axis, (usize, usize), f64) -> (usize, usize),
    ) -> bool {
        let Some(axis) = self.window_split_axis(window) else {
            return false;
        };
        let Some(share) = self
            .window_rect(window)
            .map(|rect| rect.extent(axis))
            .filter(|s| *s > 0.0)
        else {
            return false;
        };
        if let Some((fitted_axis, left)) = self.windows.fitted.get(&window) {
            if *fitted_axis != axis || (share - left).abs() > 1e-9 {
                // Resized since by the owner: his size stays.
                return false;
            }
        }
        let size = self.window_size(window).unwrap_or((1, 1));
        let (min, max) = bounds(axis, size, share);
        if self.fit_window_to_buffer(window, axis, min, max).is_err() {
            return false;
        }
        if let Some(left) = self.window_rect(window).map(|rect| rect.extent(axis)) {
            // One remembered window per fit that is still there.
            let live: Vec<WindowId> = self
                .windows
                .fitted
                .keys()
                .copied()
                .filter(|w| self.window_workspace(*w).is_some())
                .collect();
            self.windows.fitted.retain(|w, _| live.contains(w));
            self.windows.fitted.insert(window, (axis, left));
        }
        true
    }
}
