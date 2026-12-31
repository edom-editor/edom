//! Windows: each workspace shows its buffers in a tree of splits.
//!
//! A window shows one buffer and has its own point and its own scroll position, so one
//! buffer can be shown in two windows at different places. A workspace has one selected
//! window; the editor's current buffer is the buffer of the current workspace's selected
//! window. The windows are a structure beside the node tree, kept with their workspace: a
//! window is a view of a node, not content. See docs/design/decisions/windows.md.
//!
//! - `layout` is the tree of splits and its geometry in the unit square.
//! - `commands` defines the window commands and their keys.
//! - This file holds the windows themselves and the editor's side.
//!
//! Point. A buffer's leaf holds one point, as before. It is the point of the window that
//! was last selected while showing the buffer: that window *owns* the buffer's point. Every
//! other window on the buffer keeps its point as a mark in the buffer, which edits move.
//! Selecting a window parks the leaf's point in the mark of the window that owned it and
//! makes the selected window's mark the leaf's point. So everything that reads or moves the
//! current buffer's point reads or moves the selected window's.

mod commands;
mod display;
mod layout;
mod prev_buffers;

use std::collections::HashMap;

use edom_protocol::{BufferId, WireError};

use crate::buffer::MarkId;
use crate::editor::Editor;
use crate::minibuffer::MINIBUFFER_ACTIVE;
use crate::session::{SavedLayout, SavedWindow};
use crate::tree::NodeId;
use crate::wrap::{self, ScreenRow};

pub(crate) use commands::{bind_evil, install};
pub use display::{DisplayAction, DisplaySize, Reuse};
pub(crate) use layout::Layout;
pub use layout::{Axis, Direction, Rect, WindowId};
pub(crate) use prev_buffers::{Leaving, MAX_STEPS as MAX_BUFFER_STEPS};

/// Error kind: a window operation cannot be done (no such window, the only window, no
/// window in that direction, too small to split).
pub const WINDOW_ERROR: &str = "window-error";

/// Buffers a window remembers having shown.
const PREVIOUS_LIMIT: usize = 32;
/// Window configurations a workspace keeps for `winner-undo`.
const WINNER_LIMIT: usize = 200;

/// How many of a buffer's lines `fit-window-to-buffer` reads for its widest.
const FIT_LINES: usize = 10_000;

pub(crate) fn window_error(message: impl Into<String>) -> WireError {
    WireError::new(WINDOW_ERROR, message)
}

/// How many windows a saved layout holds.
fn saved_leaves(saved: &SavedLayout) -> usize {
    match saved {
        SavedLayout::Window(_) => 1,
        SavedLayout::Split { children, .. } if children.is_empty() => 1,
        SavedLayout::Split { children, .. } => children.iter().map(|(_, c)| saved_leaves(c)).sum(),
    }
}

/// The least extent a saved layout can have along `axis` with every window at least
/// [`layout::MIN_EXTENT`] along it, its shares free: [`Layout::least`] for a saved layout.
/// Recursion is bounded by the session reader's nesting (R68).
fn saved_least(saved: &SavedLayout, axis: Axis) -> f64 {
    match saved {
        SavedLayout::Split {
            axis: split,
            children,
        } if !children.is_empty() => {
            let needs = children.iter().map(|(_, child)| saved_least(child, axis));
            if *split == axis {
                needs.sum()
            } else {
                needs.fold(layout::MIN_EXTENT, f64::max)
            }
        }
        _ => layout::MIN_EXTENT,
    }
}

/// How far under [`layout::MIN_EXTENT`] a restored window may be: saved weights are
/// millionths, and each level of nesting can lose half of one (spec/core/windows#R66).
const RESTORE_SLACK: f64 = 1e-4;

/// A saved layout cut to fit the window area (spec/core/windows.md#R66, R67): in each split,
/// `extents` being the part of the window area the split has along columns and rows, the
/// children are kept, from the first, while their windows can all have
/// [`layout::MIN_EXTENT`] along its axis ([`saved_least`]; the selected window's branch is
/// always kept), and a split with a child too small for its windows gets
/// [`layout::fair_shares`] (equal shares where those fit). `selected` is the index of the
/// selected window among the leaves of `saved`, if it is there; the answer gives its index
/// in the layout returned. Recursion is bounded by the session reader's nesting (R68).
pub(crate) fn fit_saved(
    saved: &SavedLayout,
    extents: (f64, f64),
    selected: Option<usize>,
) -> (SavedLayout, Option<usize>) {
    let SavedLayout::Split { axis, children } = saved else {
        return (saved.clone(), selected.filter(|s| *s == 0));
    };
    if children.len() < 2 {
        return match children.first() {
            Some((_, only)) => fit_saved(only, extents, selected),
            None => (saved.clone(), selected.filter(|s| *s == 0)),
        };
    }
    let extent = match axis {
        Axis::Columns => extents.0,
        Axis::Rows => extents.1,
    };
    let needs: Vec<f64> = children
        .iter()
        .map(|(_, child)| saved_least(child, *axis))
        .collect();
    // Which child holds the selected window, and where each child's leaves start.
    let mut starts = Vec::with_capacity(children.len());
    let mut at = 0;
    let mut holder = None;
    for (i, (_, child)) in children.iter().enumerate() {
        let n = saved_leaves(child);
        if selected.is_some_and(|s| s >= at && s < at + n) {
            holder = Some(i);
        }
        starts.push(at);
        at += n;
    }
    // The first children whose windows fit, and the selected window's branch.
    let fits = |total: f64| total <= extent + RESTORE_SLACK;
    let mut kept: Vec<usize> = Vec::with_capacity(children.len());
    let mut total = 0.0;
    for (i, need) in needs.iter().enumerate() {
        if !kept.is_empty() && !fits(total + need) {
            break;
        }
        kept.push(i);
        total += need;
    }
    if let Some(h) = holder.filter(|h| !kept.contains(h)) {
        while let Some(last) = kept.last().copied() {
            if fits(total + needs[h]) {
                break;
            }
            kept.pop();
            total -= needs[last];
        }
        kept.push(h);
    }
    let weights: Vec<f64> = kept
        .iter()
        .map(|i| f64::from(children[*i].0.max(1)))
        .collect();
    let total: f64 = weights.iter().sum();
    let mut shares: Vec<f64> = weights.iter().map(|w| w / total).collect();
    // Saved weights are millionths, so a window made exactly MIN_EXTENT wide comes back a
    // little under it; allow what that rounding loses before re-sharing.
    let kept_needs: Vec<f64> = kept.iter().map(|i| needs[*i]).collect();
    if shares
        .iter()
        .zip(&kept_needs)
        .any(|(share, need)| share * extent < need - RESTORE_SLACK)
    {
        shares = layout::fair_shares(&kept_needs, extent);
    }
    let mut out = Vec::with_capacity(kept.len());
    let mut new_selected = None;
    let mut offset = 0;
    for (i, share) in kept.iter().zip(&shares) {
        let inner = match axis {
            Axis::Columns => (extents.0 * share, extents.1),
            Axis::Rows => (extents.0, extents.1 * share),
        };
        let child_selected = (holder == Some(*i)).then(|| selected.unwrap_or(0) - starts[*i]);
        let (child, chosen) = fit_saved(&children[*i].1, inner, child_selected);
        if let Some(chosen) = chosen {
            new_selected = Some(offset + chosen);
        }
        offset += saved_leaves(&child);
        let millionths = ((share * 1e6).round() as u32).max(1);
        out.push((millionths, child));
    }
    (
        SavedLayout::Split {
            axis: *axis,
            children: out,
        },
        new_selected,
    )
}

fn no_window(id: WindowId) -> WireError {
    window_error(format!("no window {id}"))
}

fn no_edge(axis: Axis) -> WireError {
    window_error(match axis {
        Axis::Columns => "The window's right edge is the edge of the window area",
        Axis::Rows => "The window's bottom edge is the edge of the window area",
    })
}

/// One window.
#[derive(Debug)]
pub(crate) struct Window {
    pub(crate) id: WindowId,
    pub(crate) buffer: BufferId,
    /// The window's point, a mark in `buffer`. Not current while the window owns the
    /// buffer's point.
    point: MarkId,
    /// The start of the first line shown, a mark in `buffer`.
    start: MarkId,
    /// The text lines and columns the host last said the window shows.
    lines: Option<usize>,
    columns: Option<usize>,
    /// The buffers shown before the current one, most recent first, each with where the
    /// window's first line started (Emacs's `window-prev-buffers`).
    previous: Vec<(BufferId, usize)>,
    /// The buffers `previous-buffer` went back from since the window was last given a
    /// buffer any other way, latest first (Emacs's `window-next-buffers`).
    next: Vec<BufferId>,
}

/// What a window showed, for `winner-undo`.
#[derive(Debug, Clone, PartialEq)]
struct KeptWindow {
    id: WindowId,
    buffer: BufferId,
    point: usize,
    start: usize,
}

/// A window configuration: the splits and what each window showed.
#[derive(Debug, Clone, PartialEq)]
struct Config {
    layout: Layout,
    selected: WindowId,
    windows: Vec<KeptWindow>,
}

/// The window-configuration history of one workspace.
#[derive(Debug, Default)]
struct Winner {
    /// The configuration when the last command ended.
    last: Option<Config>,
    /// Earlier configurations, oldest first.
    undo: Vec<Config>,
    /// Configurations `winner-undo` left, for `winner-redo`.
    redo: Vec<Config>,
}

/// The windows of one workspace.
#[derive(Debug)]
pub(crate) struct Windows {
    layout: Layout,
    /// The windows in creation order.
    list: Vec<Window>,
    selected: WindowId,
    /// The windows in the order they were last selected, most recent first.
    recent: Vec<WindowId>,
    winner: Winner,
}

impl Windows {
    /// How many windows there are. At least one.
    pub(crate) fn count(&self) -> usize {
        self.list.len()
    }

    fn get(&self, id: WindowId) -> Option<&Window> {
        self.list.iter().find(|w| w.id == id)
    }

    /// The buffer the selected window shows.
    pub(crate) fn selected_buffer(&self) -> BufferId {
        self.get(self.selected)
            .map_or(self.list[0].buffer, |window| window.buffer)
    }

    /// The indices of the windows in `list`, the selected one's first, then the others in
    /// creation order.
    fn selected_first(&self) -> Vec<usize> {
        let selected = self.list.iter().position(|w| w.id == self.selected);
        selected
            .into_iter()
            .chain((0..self.list.len()).filter(|i| Some(*i) != selected))
            .collect()
    }

    fn touch(&mut self, id: WindowId) {
        self.recent.retain(|w| *w != id);
        self.recent.insert(0, id);
    }

    /// Forget what the host said about sizes: the layout changed, so they are stale.
    fn forget_sizes(&mut self) {
        for window in &mut self.list {
            window.lines = None;
            window.columns = None;
        }
    }
}

/// The editor's window state that belongs to no workspace.
#[derive(Debug, Default)]
pub(crate) struct WindowState {
    next_id: WindowId,
    /// For each buffer, the window whose point the leaf's point is.
    owners: HashMap<BufferId, WindowId>,
    /// Counts changes of any workspace's layout, selection or shown buffers.
    revision: u64,
    /// Scroll requests the core cannot serve itself (rendered pages), by window.
    scrolls: Vec<(WindowId, i64)>,
    /// A preview is showing something in a window for now ([`Editor::window_peek`]): what
    /// the windows show is not a configuration to remember.
    peeking: bool,
    /// A border is being dragged ([`Editor::set_window_drag`]): the moves so far are not
    /// configurations to remember one by one.
    dragging: bool,
    /// The windows [`Editor::fit_window_unless_resized`] fitted, with the axis and share
    /// they were left at.
    pub(crate) fitted: HashMap<WindowId, (Axis, f64)>,
}

/// What a front end needs to draw a window's mode line, apart from what it reads by buffer
/// ([`Editor::buffer_file_display`], [`Editor::evil_state_of`]) and what is the editor's (the
/// workspace).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowModeLine<'a> {
    pub buffer_name: &'a str,
    /// The buffer has unsaved changes.
    pub modified: bool,
    pub read_only: bool,
    /// The buffer shows a rendered page.
    pub rendered: bool,
    /// The line of the window's point, from 1.
    pub line: usize,
    /// The column of the window's point in characters, from 0.
    pub column: usize,
}

/// One window as a front end draws it.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowView<'a> {
    pub id: WindowId,
    pub buffer: BufferId,
    /// Whether this is the workspace's selected window: the one that gets the cursor, unless
    /// a prompt is open.
    pub selected: bool,
    /// The window's place in the unit square, mode line included.
    pub rect: Rect,
    /// The window's point. For the selected window this is the buffer's point.
    pub point: usize,
    /// The first line shown (from 0) and the position where it starts. For a buffer of
    /// lines the core keeps point inside the lines shown; for a rendered page this is what
    /// the front end last reported ([`Editor::set_window_start`]).
    pub top_line: usize,
    pub start: usize,
    /// In `visual-line-mode` (EN-0007): the width in columns the buffer's lines are wrapped
    /// at, and which row of `top_line` the window starts on (`start` is where that row
    /// starts). `None` and 0 otherwise.
    pub wrap: Option<usize>,
    pub top_row: usize,
    /// Blank columns left of the text: `visual-fill-column`'s margin that centres the
    /// column the lines wrap at (EN-0008). The text, its cursor, selections and clicks are
    /// shifted right by this many cells; the mode line is not.
    pub margin: usize,
    /// `display-line-numbers-mode` (EN-0018): the numbers' kind and width. Their column,
    /// [`LineNumbers::gutter`] cells, is right of the margin and left of the text, and
    /// the text is that much narrower.
    pub line_numbers: Option<crate::LineNumbers>,
    /// The scroll position in screen rows: the first row shown counted from the start of
    /// the buffer, and the rows of the whole buffer. Lines, when the buffer is not wrapped.
    pub scroll_row: usize,
    pub scroll_rows: usize,
    /// The text lines and columns the window shows: what the host reported, or an estimate
    /// from the window's share.
    pub lines: usize,
    pub columns: usize,
    /// Whether `lines` and `columns` are what the host reported since the layout last
    /// changed, rather than an estimate. A host reports a size the editor does not have,
    /// even when the estimate happens to be right.
    pub sized: bool,
    /// The buffer's text scale in steps of 1.2 (`text-scale-adjust`, decision 0032).
    pub text_scale: i32,
    pub mode_line: WindowModeLine<'a>,
}

/// A workspace's windows as a tree, for drawing.
#[derive(Debug, Clone, PartialEq)]
pub enum WindowLayout<'a> {
    Window(WindowView<'a>),
    Split {
        axis: Axis,
        /// The split's place in the unit square.
        rect: Rect,
        /// The children in order (left to right, or top to bottom), each with its share of
        /// the split along `axis`. The shares sum to 1.
        children: Vec<(f64, WindowLayout<'a>)>,
    },
}

impl<'a> WindowLayout<'a> {
    /// The windows in cyclic order (top left to bottom right).
    pub fn windows(&self) -> Vec<&WindowView<'a>> {
        fn walk<'b, 'a>(node: &'b WindowLayout<'a>, out: &mut Vec<&'b WindowView<'a>>) {
            match node {
                WindowLayout::Window(view) => out.push(view),
                WindowLayout::Split { children, .. } => {
                    children.iter().for_each(|c| walk(&c.1, out));
                }
            }
        }
        let mut out = Vec::new();
        walk(self, &mut out);
        out
    }
}

impl Editor {
    // ----- finding windows -----------------------------------------------------------------

    fn wins(&self, workspace: NodeId) -> Option<&Windows> {
        self.workspaces
            .iter()
            .find(|w| w.id == workspace)
            .map(|w| &w.windows)
    }

    fn wins_mut(&mut self, workspace: NodeId) -> Option<&mut Windows> {
        self.workspaces
            .iter_mut()
            .find(|w| w.id == workspace)
            .map(|w| &mut w.windows)
    }

    /// The windows of the current workspace.
    fn current_windows(&self) -> &Windows {
        self.wins(self.workspace)
            .expect("the current workspace exists")
    }

    /// Where a window is: the index of its workspace and its index in that workspace's list.
    fn window_index(&self, id: WindowId) -> Option<(usize, usize)> {
        self.workspaces.iter().enumerate().find_map(|(w, ws)| {
            ws.windows
                .list
                .iter()
                .position(|window| window.id == id)
                .map(|i| (w, i))
        })
    }

    fn win(&self, id: WindowId) -> Option<&Window> {
        let (w, i) = self.window_index(id)?;
        Some(&self.workspaces[w].windows.list[i])
    }

    // ----- reading -------------------------------------------------------------------------

    /// The selected window of the current workspace: the one that shows the current buffer
    /// and whose point is the buffer's point. While a prompt is open it is the window the
    /// prompt was opened from.
    pub fn selected_window(&self) -> WindowId {
        self.current_windows().selected
    }

    /// The windows of the current workspace in cyclic order: top left to bottom right.
    pub fn windows(&self) -> Vec<WindowId> {
        self.current_windows().layout.leaves()
    }

    /// How many windows the current workspace has. At least one.
    pub fn window_count(&self) -> usize {
        self.current_windows().count()
    }

    /// The windows of a workspace in cyclic order.
    pub fn workspace_windows(&self, workspace: NodeId) -> Vec<WindowId> {
        self.wins(workspace)
            .map(|w| w.layout.leaves())
            .unwrap_or_default()
    }

    /// The selected window of a workspace.
    pub fn workspace_selected_window(&self, workspace: NodeId) -> Option<WindowId> {
        self.wins(workspace).map(|w| w.selected)
    }

    /// The workspace a window belongs to.
    pub fn window_workspace(&self, window: WindowId) -> Option<NodeId> {
        self.window_index(window)
            .map(|(w, _)| self.workspaces[w].id)
    }

    /// The buffer a window shows.
    pub fn window_buffer(&self, window: WindowId) -> Option<BufferId> {
        self.win(window).map(|w| w.buffer)
    }

    /// The windows of every workspace that show `buffer`.
    pub fn buffer_windows(&self, buffer: BufferId) -> Vec<WindowId> {
        self.workspaces
            .iter()
            .flat_map(|ws| ws.windows.list.iter())
            .filter(|w| w.buffer == buffer)
            .map(|w| w.id)
            .collect()
    }

    fn point_of(&self, window: &Window) -> usize {
        let Some(buffer) = self.buffer(window.buffer) else {
            return 0;
        };
        if self.windows.owners.get(&window.buffer) == Some(&window.id) {
            buffer.point()
        } else {
            buffer.mark(window.point).unwrap_or(buffer.point())
        }
    }

    /// A window's point. For the selected window of the current workspace this is the
    /// current buffer's point.
    pub fn window_point(&self, window: WindowId) -> Option<usize> {
        self.win(window).map(|w| self.point_of(w))
    }

    /// A window's place in the unit square.
    pub fn window_rect(&self, window: WindowId) -> Option<Rect> {
        let (w, _) = self.window_index(window)?;
        self.workspaces[w].windows.layout.rect_of(window)
    }

    /// The text lines and columns of a window with place `rect`.
    fn size_of(&self, window: &Window, rect: Rect) -> (usize, usize) {
        let estimate = |cells: usize, share: f64| ((cells as f64 * share).round() as usize).max(1);
        if let (Some(lines), Some(columns)) = (window.lines, window.columns) {
            return (lines, columns);
        }
        // The window area of the frame that shows the window's workspace (WIN-0018).
        let (area_lines, area_columns) = self.window_workspace(window.id).map_or_else(
            || self.workspace_area(self.workspace),
            |ws| self.workspace_area(ws),
        );
        (
            window
                .lines
                .unwrap_or_else(|| estimate(area_lines, rect.height)),
            window
                .columns
                .unwrap_or_else(|| estimate(area_columns, rect.width)),
        )
    }

    /// The text lines and columns a window shows: what the host reported
    /// ([`Editor::set_window_size`]) or, until it has, an estimate from the window's share
    /// of the window area.
    pub fn window_size(&self, window: WindowId) -> Option<(usize, usize)> {
        let rect = self.window_rect(window)?;
        self.win(window).map(|w| self.size_of(w, rect))
    }

    /// The width a window with place `rect` wraps its buffer's lines at: its columns, when
    /// the buffer is in `visual-line-mode` and is lines of text (not a page, not a
    /// terminal).
    fn wrap_of(&self, window: &Window, rect: Rect) -> Option<usize> {
        self.text_columns_of(window, rect).map(|(wrap, _)| wrap)
    }

    /// The columns a window wraps its buffer's lines at and the blank columns left of
    /// them: `visual-fill-column-mode`'s narrower, centred column (EN-0008), or the whole
    /// window. `None` when the buffer is not in `visual-line-mode`.
    fn text_columns_of(&self, window: &Window, rect: Rect) -> Option<(usize, usize)> {
        let buffer = self.buffer(window.buffer)?;
        (buffer.visual_line()
            && !self.is_rendered(window.buffer)
            && !self.is_terminal(window.buffer))
        .then(|| {
            let columns = self.size_of(window, rect).1.max(1);
            let gutter = self
                .line_numbers_of(window, rect)
                .map_or(0, |numbers| numbers.gutter());
            let columns = columns.saturating_sub(gutter).max(1);
            wrap::text_columns(columns, self.visual_fill_of(window.buffer))
        })
    }

    /// The line numbers a window with place `rect` shows (EN-0018). When they are sized
    /// from what is shown, from the lines below the first line the window would show
    /// unwrapped: what it shows wrapped is near that, and does not depend on the width
    /// the numbers leave.
    fn line_numbers_of(&self, window: &Window, rect: Rect) -> Option<crate::LineNumbers> {
        if !self.display_line_numbers_mode(window.buffer) {
            return None;
        }
        let lines = self.size_of(window, rect).0.max(1);
        let top = match self.display_line_numbers_width_start() {
            Some(_) => 0,
            None => self.top_of(window, lines, None).0,
        };
        self.line_numbers_for(window.buffer, top + lines, lines)
    }

    /// The blank columns a window shows left of its text: `visual-fill-column`'s margin
    /// when the text is centred, else 0.
    pub fn window_margin(&self, window: WindowId) -> Option<usize> {
        let rect = self.window_rect(window)?;
        Some(
            self.text_columns_of(self.win(window)?, rect)
                .map_or(0, |(_, margin)| margin),
        )
    }

    /// The first screen row a window shows: a line and its row (always 0 when the window
    /// does not wrap at `wrap`). For a buffer of lines it is where the window was scrolled
    /// to, moved as little as needed to keep the window's point among its `lines` rows.
    fn top_of(&self, window: &Window, lines: usize, wrap: Option<usize>) -> ScreenRow {
        let Some(buffer) = self.buffer(window.buffer) else {
            return (0, 0);
        };
        let start = buffer.mark(window.start).unwrap_or(0);
        if self.is_rendered(window.buffer) {
            return (buffer.line_of(start), 0);
        }
        let point = self.point_of(window);
        let Some(width) = wrap else {
            let top = buffer.line_of(start);
            let line = buffer.line_of(point);
            return if line < top {
                (line, 0)
            } else if line >= top + lines {
                (line + 1 - lines, 0)
            } else {
                (top, 0)
            };
        };
        let top = wrap::row_of_pos(buffer, width, start);
        let at = wrap::row_of_pos(buffer, width, point);
        if at < top {
            return at;
        }
        // Counted rows, not the estimates of rows not shown (EN-0008): point's row is among
        // the `lines` rows from the top, or the top is `lines - 1` rows above it.
        let lines = lines.max(1);
        match wrap::rows_between(buffer, width, top, at, lines) {
            Some(_) => top,
            None => wrap::rows_from(buffer, width, at, 1 - lines as i64),
        }
    }

    /// The first line a window shows, counting from 0.
    pub fn window_top_line(&self, window: WindowId) -> Option<usize> {
        let rect = self.window_rect(window)?;
        let w = self.win(window)?;
        let (lines, _) = self.size_of(w, rect);
        Some(self.top_of(w, lines, self.wrap_of(w, rect)).0)
    }

    /// The line after the last one a window shows, counting from 0 (the line of Emacs's
    /// `window-end`): its rows counted as screen rows when it wraps, so that a long
    /// wrapped line fills the window as drawn. At most the buffer's count of lines.
    pub fn window_end_line(&self, window: WindowId) -> Option<usize> {
        let rect = self.window_rect(window)?;
        let w = self.win(window)?;
        let (lines, _) = self.size_of(w, rect);
        let wrap = self.wrap_of(w, rect);
        let top = self.top_of(w, lines, wrap);
        let buffer = self.buffer(w.buffer)?;
        let below = lines.saturating_sub(1);
        let last = match wrap {
            Some(width) => wrap::rows_from(buffer, width, top, below as i64).0,
            None => top.0 + below,
        };
        Some((last + 1).min(buffer.len_lines()))
    }

    /// The width a window wraps its buffer's lines at, in columns: `Some` while the buffer
    /// is in `visual-line-mode` (EN-0007).
    pub fn window_wrap(&self, window: WindowId) -> Option<usize> {
        let rect = self.window_rect(window)?;
        self.wrap_of(self.win(window)?, rect)
    }

    /// A window's scroll position in screen rows: the first row it shows counted from the
    /// start of its buffer. The first line, when it does not wrap.
    pub fn window_scroll_row(&self, window: WindowId) -> Option<usize> {
        let rect = self.window_rect(window)?;
        let w = self.win(window)?;
        let (lines, _) = self.size_of(w, rect);
        let wrap = self.wrap_of(w, rect);
        let top = self.top_of(w, lines, wrap);
        Some(match (wrap, self.buffer(w.buffer)) {
            (Some(width), Some(buffer)) => wrap::global_row(buffer, width, top),
            _ => top.0,
        })
    }

    /// The screen rows of a window's buffer: its lines, when the window does not wrap.
    pub fn window_scroll_rows(&self, window: WindowId) -> Option<usize> {
        let buffer = self.buffer(self.window_buffer(window)?)?;
        Some(match self.window_wrap(window) {
            Some(width) => buffer.wrap_total_rows(width),
            None => buffer.len_lines(),
        })
    }

    /// The position where the first line a window shows starts: its scroll position.
    pub fn window_start(&self, window: WindowId) -> Option<usize> {
        let top = self.window_top_line(window)?;
        let buffer = self.buffer(self.window_buffer(window)?)?;
        Some(buffer.line_start(top))
    }

    /// A number that changes whenever any workspace's splits, shares, selected window or
    /// the buffer a window shows change. Point and scrolling do not change it.
    pub fn window_layout_revision(&self) -> u64 {
        self.windows.revision
    }

    fn view_of<'a>(&'a self, windows: &Windows, window: &'a Window, rect: Rect) -> WindowView<'a> {
        let (lines, columns) = self.size_of(window, rect);
        let point = self.point_of(window);
        let text_columns = self.text_columns_of(window, rect);
        let wrap = text_columns.map(|(wrap, _)| wrap);
        let margin = text_columns.map_or(0, |(_, margin)| margin);
        let line_numbers = self.line_numbers_of(window, rect);
        let (top_line, top_row) = self.top_of(window, lines, wrap);
        let buffer = self.buffer(window.buffer);
        let line = buffer.map_or(0, |b| b.line_of(point));
        let (start, scroll_row, scroll_rows) = match (wrap, buffer) {
            (Some(width), Some(b)) => (
                wrap::row_start(b, width, (top_line, top_row)),
                wrap::global_row(b, width, (top_line, top_row)),
                b.wrap_total_rows(width),
            ),
            _ => (
                buffer.map_or(0, |b| b.line_start(top_line)),
                top_line,
                buffer.map_or(1, crate::Buffer::len_lines),
            ),
        };
        WindowView {
            id: window.id,
            buffer: window.buffer,
            selected: window.id == windows.selected,
            rect,
            point,
            top_line,
            start,
            wrap,
            top_row,
            margin,
            line_numbers,
            scroll_row,
            scroll_rows,
            lines,
            columns,
            sized: window.lines.is_some() && window.columns.is_some(),
            text_scale: self.text_scale(window.buffer),
            mode_line: WindowModeLine {
                buffer_name: self.buffer_name(window.buffer).unwrap_or(""),
                modified: buffer.is_some_and(crate::Buffer::is_modified),
                read_only: buffer.is_some_and(crate::Buffer::is_read_only),
                rendered: self.is_rendered(window.buffer),
                line: line + 1,
                column: buffer.map_or(0, |b| point - b.line_start(line)),
            },
        }
    }

    /// One window as a front end draws it.
    pub fn window_view(&self, window: WindowId) -> Option<WindowView<'_>> {
        let (w, i) = self.window_index(window)?;
        let windows = &self.workspaces[w].windows;
        let rect = windows.layout.rect_of(window)?;
        Some(self.view_of(windows, &windows.list[i], rect))
    }

    /// The windows of the current workspace as a tree of splits: everything a front end
    /// needs to draw the buffer area. See docs/design/decisions/windows.md for how to draw it.
    pub fn window_layout(&self) -> WindowLayout<'_> {
        self.workspace_window_layout(self.workspace)
            .expect("the current workspace exists")
    }

    /// [`Editor::window_layout`] for any workspace.
    pub fn workspace_window_layout(&self, workspace: NodeId) -> Option<WindowLayout<'_>> {
        fn build<'a>(
            ed: &'a Editor,
            windows: &'a Windows,
            node: &Layout,
            rect: Rect,
        ) -> WindowLayout<'a> {
            match node {
                Layout::Leaf(id) => {
                    let window = windows.get(*id).expect("every leaf is a window");
                    WindowLayout::Window(ed.view_of(windows, window, rect))
                }
                Layout::Split { axis, children } => {
                    let (start, extent) = (rect.start(*axis), rect.extent(*axis));
                    let mut from = start;
                    let mut sum = 0.0;
                    let last = children.len() - 1;
                    let children = children
                        .iter()
                        .enumerate()
                        .map(|(i, (weight, child))| {
                            sum += weight;
                            let to = if i == last {
                                start + extent
                            } else {
                                start + extent * sum
                            };
                            let child_rect = match axis {
                                Axis::Columns => Rect {
                                    x: from,
                                    width: to - from,
                                    ..rect
                                },
                                Axis::Rows => Rect {
                                    y: from,
                                    height: to - from,
                                    ..rect
                                },
                            };
                            from = to;
                            (*weight, build(ed, windows, child, child_rect))
                        })
                        .collect();
                    WindowLayout::Split {
                        axis: *axis,
                        rect,
                        children,
                    }
                }
            }
        }
        let windows = self.wins(workspace)?;
        Some(build(self, windows, &windows.layout, Rect::UNIT))
    }

    /// The window a move in `direction` from `window` arrives in, or `None` at the edge of
    /// the window area. Where several windows lie along that side, the one level with the
    /// cursor is taken, as windmove does: the cursor's place is estimated from the window's
    /// point, its first line and its size in lines and columns.
    pub fn window_in_direction(&self, window: WindowId, direction: Direction) -> Option<WindowId> {
        let (w, _) = self.window_index(window)?;
        let at = self.windmove_reference(window, direction)?;
        self.workspaces[w]
            .windows
            .layout
            .neighbour(window, direction, at)
    }

    /// Where the cursor of `window` is along the axis across `direction`, in the unit square
    /// of its window area: the coordinate windmove picks a neighbour by. Moving sideways
    /// the cursor's row decides, moving up or down its column.
    pub(crate) fn windmove_reference(&self, window: WindowId, direction: Direction) -> Option<f64> {
        let (w, i) = self.window_index(window)?;
        let windows = &self.workspaces[w].windows;
        let window = &windows.list[i];
        let rect = windows.layout.rect_of(window.id)?;
        let (lines, columns) = self.size_of(window, rect);
        Some(match direction.axis() {
            Axis::Columns => {
                let point = self.point_of(window);
                let line = self.buffer(window.buffer).map_or(0, |b| b.line_of(point));
                let row = line
                    .saturating_sub(self.top_of(window, lines, self.wrap_of(window, rect)).0)
                    .min(lines - 1);
                rect.y + rect.height * (row as f64 + 0.5) / lines as f64
            }
            Axis::Rows => {
                let point = self.point_of(window);
                let column = self
                    .buffer(window.buffer)
                    .map_or(0, |b| point - b.line_start(b.line_of(point)));
                let column = column.min(columns - 1);
                rect.x + rect.width * (column as f64 + 0.5) / columns as f64
            }
        })
    }

    /// The window of `workspace` a move in `direction` enters it by, at `at` (a coordinate
    /// in the unit square along the other axis): the one at the near edge level with it.
    pub(crate) fn workspace_entry_window(
        &self,
        workspace: NodeId,
        direction: Direction,
        at: f64,
    ) -> Option<WindowId> {
        Some(self.wins(workspace)?.layout.entry(direction, at))
    }

    // ----- points and marks ----------------------------------------------------------------

    /// A window on `buffer`, which must exist, with its point at `point` and its first line
    /// at `start`.
    fn fresh_window(&mut self, buffer: BufferId, point: usize, start: usize) -> Window {
        self.windows.next_id += 1;
        let (point, start) = self.window_marks(buffer, point, start);
        Window {
            id: self.windows.next_id,
            buffer,
            point,
            start,
            lines: None,
            columns: None,
            previous: Vec::new(),
            next: Vec::new(),
        }
    }

    fn window_marks(&mut self, buffer: BufferId, point: usize, start: usize) -> (MarkId, MarkId) {
        let leaf = self
            .tree
            .buffer_mut(buffer)
            .expect("a window shows a buffer that exists");
        (leaf.add_mark(point), leaf.add_mark(start))
    }

    /// The windows of a new workspace: one window on `buffer`.
    pub(crate) fn new_windows(&mut self, buffer: BufferId) -> Windows {
        let point = self.buffer(buffer).map_or(0, crate::Buffer::point);
        let window = self.fresh_window(buffer, point, 0);
        Windows {
            layout: Layout::Leaf(window.id),
            selected: window.id,
            recent: vec![window.id],
            list: vec![window],
            winner: Winner::default(),
        }
    }

    /// Take a window's marks out of its buffer and end its ownership of the buffer's point.
    fn release_window(&mut self, window: &Window) {
        if let Some(leaf) = self.tree.buffer_mut(window.buffer) {
            leaf.remove_mark(window.point);
            leaf.remove_mark(window.start);
        }
        if self.windows.owners.get(&window.buffer) == Some(&window.id) {
            self.windows.owners.remove(&window.buffer);
        }
    }

    /// Make `window` the owner of its buffer's point: the leaf's point becomes the window's,
    /// and the window that owned it keeps its own in a mark.
    fn own_point(&mut self, window: WindowId) {
        let Some((buffer, mark)) = self.win(window).map(|w| (w.buffer, w.point)) else {
            return;
        };
        let owner = self.windows.owners.get(&buffer).copied();
        if owner == Some(window) {
            return;
        }
        let Some(leaf) = self.buffer(buffer) else {
            return;
        };
        let at = leaf.point();
        let target = leaf.mark(mark).unwrap_or(at);
        let parked = owner
            .and_then(|owner| self.win(owner))
            .filter(|owner| owner.buffer == buffer)
            .map(|owner| owner.point);
        if let (Some(parked), Some(leaf)) = (parked, self.tree.buffer_mut(buffer)) {
            leaf.set_mark(parked, at);
        }
        self.windows.owners.insert(buffer, window);
        if target != at {
            // Cannot fail: a mark is within the buffer.
            let _ = self.set_point(buffer, target);
        }
    }

    /// Make the selected window of the current workspace the owner of its buffer's point.
    pub(crate) fn own_selected_point(&mut self) {
        self.own_point(self.selected_window());
    }

    /// Show `buffer`, which exists, in `window` without selecting it.
    fn show_in_window(&mut self, window: WindowId, buffer: BufferId) {
        let Some((w, i)) = self.window_index(window) else {
            return;
        };
        let old = self.workspaces[w].windows.list[i].buffer;
        if old == buffer {
            return;
        }
        self.winner_checkpoint(w);
        let (old_point, old_start) = {
            let window = &self.workspaces[w].windows.list[i];
            (window.point, window.start)
        };
        let old_start = self.buffer(old).map(|leaf| {
            let start = leaf.mark(old_start).unwrap_or(0);
            (start, leaf.mark(old_point))
        });
        if let Some(leaf) = self.tree.buffer_mut(old) {
            leaf.remove_mark(self.workspaces[w].windows.list[i].point);
            leaf.remove_mark(self.workspaces[w].windows.list[i].start);
        }
        if self.windows.owners.get(&old) == Some(&window) {
            self.windows.owners.remove(&old);
        }
        let leaf = self.buffer(buffer).expect("the buffer exists");
        let point = leaf.point();
        let remembered = self.workspaces[w].windows.list[i]
            .previous
            .iter()
            .find(|p| p.0 == buffer)
            .map(|p| p.1);
        let start = remembered.map_or(0, |start| {
            leaf.line_start(leaf.line_of(start.min(leaf.len_chars())))
        });
        let (point, start) = self.window_marks(buffer, point, start);
        let entry = &mut self.workspaces[w].windows.list[i];
        entry.previous.retain(|p| p.0 != buffer && p.0 != old);
        if let Some((start, _)) = old_start {
            entry.previous.insert(0, (old, start));
            entry.previous.truncate(PREVIOUS_LIMIT);
        }
        // As Emacs's record-window-buffer; switch_to_prev_buffer puts back what it keeps.
        entry.next.clear();
        entry.buffer = buffer;
        entry.point = point;
        entry.start = start;
        self.windows.revision += 1;
    }

    /// Called when `buffer` becomes the buffer `workspace` shows: its selected window shows
    /// the buffer and owns the buffer's point.
    pub(crate) fn window_show(&mut self, workspace: NodeId, buffer: BufferId) {
        let Some(selected) = self.wins(workspace).map(|w| w.selected) else {
            return;
        };
        self.show_in_window(selected, buffer);
        self.own_point(selected);
    }

    /// Say whether a preview is using the selected window ([`Editor::window_peek`]). While
    /// it is, `winner-undo` gets nothing to remember.
    pub(crate) fn set_window_peeking(&mut self, on: bool) {
        self.windows.peeking = on;
    }

    /// Show `buffer` in the selected window of the current workspace with point at `point`
    /// and the line of `start` first, for a preview while a prompt is open. Unlike
    /// [`Editor::window_show`] nothing is remembered: not the buffer the window showed,
    /// not a window configuration, not that the buffer was used. The current buffer does
    /// not change (it is the minibuffer). The caller puts back what the window showed, with
    /// this same call, before the prompt closes.
    pub(crate) fn window_peek(&mut self, buffer: BufferId, point: usize, start: usize) {
        let window = self.selected_window();
        let Some((w, i)) = self.window_index(window) else {
            return;
        };
        let Some(leaf) = self.buffer(buffer) else {
            return;
        };
        let point = point.min(leaf.len_chars());
        let start = leaf.line_start(leaf.line_of(start.min(leaf.len_chars())));
        let old = self.workspaces[w].windows.list[i].buffer;
        if old == buffer {
            let mark = self.workspaces[w].windows.list[i].start;
            if let Some(leaf) = self.tree.buffer_mut(buffer) {
                leaf.set_mark(mark, start);
            }
        } else {
            let (old_point, old_start) = {
                let entry = &self.workspaces[w].windows.list[i];
                (entry.point, entry.start)
            };
            if let Some(leaf) = self.tree.buffer_mut(old) {
                leaf.remove_mark(old_point);
                leaf.remove_mark(old_start);
            }
            if self.windows.owners.get(&old) == Some(&window) {
                self.windows.owners.remove(&old);
            }
            let (point_mark, start_mark) = self.window_marks(buffer, point, start);
            let entry = &mut self.workspaces[w].windows.list[i];
            entry.buffer = buffer;
            entry.point = point_mark;
            entry.start = start_mark;
            self.workspaces[w].current = buffer;
            self.windows.revision += 1;
        }
        self.own_point(window);
        // Cannot fail: the position is within the buffer.
        let _ = self.set_point(buffer, point);
    }

    /// The window whose point the point of `buffer` is, if a window owns it.
    pub(crate) fn point_owner(&self, buffer: BufferId) -> Option<WindowId> {
        self.windows.owners.get(&buffer).copied()
    }

    /// Put back the point of a buffer that the selected window no longer shows after a
    /// preview, and the window that owned it.
    pub(crate) fn restore_point(
        &mut self,
        buffer: BufferId,
        point: usize,
        owner: Option<WindowId>,
    ) {
        let Some(leaf) = self.tree.buffer_mut(buffer) else {
            return;
        };
        leaf.set_point(point.min(leaf.len_chars()));
        match owner.filter(|owner| self.window_buffer(*owner) == Some(buffer)) {
            Some(owner) => self.windows.owners.insert(buffer, owner),
            None => self.windows.owners.remove(&buffer),
        };
    }

    /// The buffer the selected window of the current workspace showed before the one it
    /// shows now, if that buffer still exists.
    pub(crate) fn window_previous_buffer(&self) -> Option<BufferId> {
        let window = self.win(self.selected_window())?;
        window
            .previous
            .iter()
            .map(|p| p.0)
            .find(|id| *id != window.buffer && self.buffer(*id).is_some())
    }

    /// Show the buffer `switch-to-prev-buffer` picks when the window is done with this one,
    /// as `quit-window` does when it buries a buffer: the one the selected window showed
    /// before, passing over those `switch-to-prev-buffer-skip` names while another will do
    /// (R39). The buffer stays.
    pub fn quit_window(&mut self) -> Result<(), WireError> {
        // A window made to show help goes with it, as Emacs's quit-window deletes a window
        // `display-buffer` made (decision 0055).
        let selected = self.selected_window();
        if self.help.window == Some(selected) {
            self.help.window = None;
            if self.window_count() > 1 {
                return self.delete_window(selected);
            }
        }
        self.switch_to_prev_buffer(Leaving::Bury).map(|_| ())
    }

    /// Window `i` of workspace `w` shows a buffer it may not show any more: show the one
    /// `switch-to-prev-buffer` picks as the buffer goes (R45), else the workspace's current
    /// one; the selected window shows the workspace's current one, which
    /// [`Editor::replacement_buffer`] picked.
    fn window_show_next(&mut self, w: usize, i: usize, selected: bool) {
        let window = self.workspaces[w].windows.list[i].id;
        let current = self.workspaces[w].current;
        let next = match selected {
            true => current,
            false => self
                .prev_buffer_for(window, Leaving::Kill)
                .unwrap_or(current),
        };
        let start = self.workspaces[w].windows.list[i]
            .previous
            .iter()
            .find(|p| p.0 == next)
            .map_or(0, |p| p.1);
        let leaf = self.buffer(next).expect("a workspace's buffers exist");
        let point = leaf.point();
        let start = leaf.line_start(leaf.line_of(start.min(leaf.len_chars())));
        let (point, start) = self.window_marks(next, point, start);
        let window = &mut self.workspaces[w].windows.list[i];
        window.previous.retain(|p| p.0 != next);
        window.next.retain(|b| *b != next);
        window.buffer = next;
        window.point = point;
        window.start = start;
        self.windows.revision += 1;
    }

    /// Bring the windows of workspace `from` in line after `moved` went to another
    /// workspace and `from` has been given a current buffer of its own: a window that
    /// showed it shows another, as after a removal, and its marks in the buffer go.
    pub(crate) fn windows_after_move(&mut self, moved: BufferId, from: NodeId) {
        let Some(w) = self.workspaces.iter().position(|ws| ws.id == from) else {
            return;
        };
        if let Some(owner) = self.windows.owners.get(&moved).copied() {
            if self.workspaces[w]
                .windows
                .list
                .iter()
                .any(|win| win.id == owner)
            {
                self.windows.owners.remove(&moved);
            }
        }
        for i in self.workspaces[w].windows.selected_first() {
            let selected = self.workspaces[w].windows.selected;
            let window = &mut self.workspaces[w].windows.list[i];
            window.previous.retain(|p| p.0 != moved);
            window.next.retain(|b| *b != moved);
            if window.buffer != moved {
                continue;
            }
            let selected = window.id == selected;
            let (point, start) = (window.point, window.start);
            if let Some(leaf) = self.tree.buffer_mut(moved) {
                leaf.remove_mark(point);
                leaf.remove_mark(start);
            }
            self.window_show_next(w, i, selected);
        }
    }

    /// Bring the windows in line with the tree after buffers were removed and every
    /// workspace has been given a current buffer that exists. A window that showed a
    /// removed buffer shows the one `switch-to-prev-buffer` picks as the buffer goes (R45),
    /// the selected window first, so that the others see what it shows. Its marks went
    /// with the buffer.
    pub(crate) fn windows_after_removal(&mut self, removed: &[BufferId]) {
        self.windows.owners.retain(|b, _| !removed.contains(b));
        for w in 0..self.workspaces.len() {
            for i in self.workspaces[w].windows.selected_first() {
                let selected = self.workspaces[w].windows.selected;
                let window = &mut self.workspaces[w].windows.list[i];
                window.previous.retain(|p| !removed.contains(&p.0));
                window.next.retain(|b| !removed.contains(b));
                if !removed.contains(&window.buffer) {
                    continue;
                }
                let selected = window.id == selected;
                self.window_show_next(w, i, selected);
            }
        }
        // Windows of workspaces that went.
        let live: Vec<WindowId> = self
            .workspaces
            .iter()
            .flat_map(|ws| ws.windows.list.iter().map(|w| w.id))
            .collect();
        self.windows.owners.retain(|_, w| live.contains(w));
        self.windows.scrolls.retain(|(w, _)| live.contains(w));
    }

    // ----- selecting and showing -----------------------------------------------------------

    /// Window selection and layout stay as they are while a prompt is open: the minibuffer
    /// is not a window, and the keys go to it until it closes.
    fn refuse_windows_in_prompt(&self, what: &str) -> Result<(), WireError> {
        if self.minibuffer().is_some() {
            return Err(WireError::new(
                MINIBUFFER_ACTIVE,
                format!("Cannot {what} while the minibuffer is active"),
            ));
        }
        Ok(())
    }

    /// After the selected window of workspace `w` changed or was given another buffer: make
    /// the workspace, and the editor if the workspace is current, show that buffer.
    fn sync_selected(&mut self, workspace: NodeId) {
        let Some(buffer) = self
            .wins(workspace)
            .and_then(|w| w.get(w.selected))
            .map(|w| w.buffer)
        else {
            return;
        };
        if workspace == self.workspace {
            self.show(workspace, buffer);
            self.evil_cancel_in_flight();
        } else if let Some(ws) = self.workspaces.iter_mut().find(|w| w.id == workspace) {
            ws.current = buffer;
            ws.touch(buffer);
        }
    }

    /// Select a window: it becomes the window keys act on, its buffer the current buffer
    /// and its point the buffer's point. A window of another workspace makes that workspace
    /// current. Fails while a prompt is open.
    pub fn select_window(&mut self, window: WindowId) -> Result<(), WireError> {
        let workspace = self
            .window_workspace(window)
            .ok_or_else(|| no_window(window))?;
        self.refuse_windows_in_prompt("select another window")?;
        let current = workspace == self.workspace;
        let windows = self.wins_mut(workspace).expect("just found");
        let changed = windows.selected != window;
        if !changed && current {
            return Ok(());
        }
        windows.selected = window;
        windows.touch(window);
        if changed {
            self.windows.revision += 1;
        }
        let buffer = self.window_buffer(window).expect("just found");
        self.show(workspace, buffer);
        // The other window may show the same buffer, and then the current buffer did not
        // change: an operator or count typed for one window's point must still not act at
        // the other's.
        self.evil_cancel_in_flight();
        Ok(())
    }

    /// Show `buffer` in `window`. For the selected window of the current workspace this is
    /// [`Editor::switch_to_buffer`]; any other window shows the buffer at the buffer's point
    /// and nothing is selected. The buffer must be one the window's workspace offers: its
    /// own, or one that belongs to no workspace.
    pub fn set_window_buffer(
        &mut self,
        window: WindowId,
        buffer: BufferId,
    ) -> Result<(), WireError> {
        let workspace = self
            .window_workspace(window)
            .ok_or_else(|| no_window(window))?;
        self.buf(buffer)?;
        let foreign = !self.workspace_may_show(workspace, buffer);
        if foreign || self.minibuffer_buffer() == Some(buffer) {
            return Err(window_error(format!(
                "Buffer {} cannot be shown in a window of this workspace",
                self.buffer_name(buffer).unwrap_or("")
            )));
        }
        let selected = self.wins(workspace).map(|w| w.selected) == Some(window);
        if selected && workspace == self.workspace {
            return self.switch_to_buffer(buffer);
        }
        self.show_in_window(window, buffer);
        if selected {
            self.sync_selected(workspace);
        }
        self.retire_workspace_placeholder(workspace, buffer);
        Ok(())
    }

    /// Move a window's point. For a window that owns its buffer's point (the selected
    /// window does) this is [`Editor::set_point`].
    pub fn set_window_point(&mut self, window: WindowId, pos: usize) -> Result<(), WireError> {
        let (buffer, mark) = self
            .win(window)
            .map(|w| (w.buffer, w.point))
            .ok_or_else(|| no_window(window))?;
        if self.windows.owners.get(&buffer) == Some(&window) {
            return self.set_point(buffer, pos);
        }
        self.buf(buffer)?.check_pos(pos)?;
        if let Some(leaf) = self.tree.buffer_mut(buffer) {
            leaf.set_mark(mark, pos);
        }
        Ok(())
    }

    /// Scroll a window so that the line holding `pos` is the first one shown. For a buffer
    /// of lines, point stays where it is and the window scrolls back as far as needed to
    /// show it.
    pub fn set_window_start(&mut self, window: WindowId, pos: usize) -> Result<(), WireError> {
        let (buffer, mark) = self
            .win(window)
            .map(|w| (w.buffer, w.start))
            .ok_or_else(|| no_window(window))?;
        let wrap = self.window_wrap(window);
        let leaf = self.buf(buffer)?;
        leaf.check_pos(pos)?;
        let start = match wrap {
            Some(width) => wrap::row_start(leaf, width, wrap::row_of_pos(leaf, width, pos)),
            None => leaf.line_start(leaf.line_of(pos)),
        };
        if let Some(leaf) = self.tree.buffer_mut(buffer) {
            leaf.set_mark(mark, start);
        }
        Ok(())
    }

    /// Tell the editor how many text lines and columns a window shows. Scrolling commands,
    /// counts given in lines and columns, and moving between windows use it.
    pub fn set_window_size(
        &mut self,
        window: WindowId,
        lines: usize,
        columns: usize,
    ) -> Result<(), WireError> {
        let rect = self.window_rect(window).ok_or_else(|| no_window(window))?;
        let (lines, columns) = (lines.max(1), columns.max(1));
        let (w, i) = self.window_index(window).expect("just found");
        let entry = &mut self.workspaces[w].windows.list[i];
        entry.lines = Some(lines);
        entry.columns = Some(columns);
        // What the whole window area of the window's frame holds, to estimate the windows
        // not reported yet.
        let workspace = self.workspaces[w].id;
        self.set_workspace_area(
            workspace,
            ((lines as f64 / rect.height).round() as usize).max(1),
            ((columns as f64 / rect.width).round() as usize).max(1),
        );
        self.terminals_fit_windows();
        Ok(())
    }

    // ----- scrolling -----------------------------------------------------------------------

    /// Scroll the selected window of the current workspace by `lines`. A buffer of lines is
    /// scrolled here; for a rendered page, whose lines are the front end's, the request is
    /// kept for [`Editor::take_window_scrolls`].
    pub(crate) fn scroll_selected_window(&mut self, lines: i64) {
        let id = self.selected_window();
        let Some(window) = self.win(id) else {
            return;
        };
        let (buffer, mark) = (window.buffer, window.start);
        // A terminal shown as its buffer is drawn from a line the front end keeps
        // ([`crate::TerminalView::top`]): the request is passed on, like a page's.
        if self.is_rendered(buffer) || self.terminal_shows_buffer(buffer) {
            match self.windows.scrolls.iter_mut().find(|s| s.0 == id) {
                Some(entry) => entry.1 = entry.1.saturating_add(lines),
                None => self.windows.scrolls.push((id, lines)),
            }
            return;
        }
        let (Some(top), Some(rows)) = (self.window_scroll_row(id), self.window_scroll_rows(id))
        else {
            return;
        };
        let wrap = self.window_wrap(id);
        let Some(leaf) = self.buffer(buffer) else {
            return;
        };
        let last = rows.saturating_sub(1);
        let target = (top as i64).saturating_add(lines).clamp(0, last as i64) as usize;
        let start = match wrap {
            Some(width) => wrap::row_start(leaf, width, wrap::row_at(leaf, width, target)),
            None => leaf.line_start(target),
        };
        if let Some(leaf) = self.tree.buffer_mut(buffer) {
            leaf.set_mark(mark, start);
        }
    }

    /// Scroll `window` by `lines` (positive: towards the end) as the mouse wheel or the
    /// trackpad does in Emacs: the view moves, and point moves with it only as far as
    /// keeps it among the lines shown, in its column. The request of a rendered page, and
    /// of a terminal shown as its buffer (drawn from a line the front end keeps), is kept
    /// for [`Editor::take_window_scrolls`], as [`Editor::request_scroll`]'s is. Returns
    /// whether anything moved.
    pub fn scroll_window_lines(&mut self, window: WindowId, lines: i64) -> bool {
        let Some((buffer, mark)) = self.win(window).map(|w| (w.buffer, w.start)) else {
            return false;
        };
        if lines == 0 {
            return false;
        }
        if self.is_rendered(buffer) || self.terminal_shows_buffer(buffer) {
            match self.windows.scrolls.iter_mut().find(|s| s.0 == window) {
                Some(entry) => entry.1 = entry.1.saturating_add(lines),
                None => self.windows.scrolls.push((window, lines)),
            }
            return true;
        }
        let (Some(top), Some((shown, _)), Some(point), Some(rows)) = (
            self.window_scroll_row(window),
            self.window_size(window),
            self.window_point(window),
            self.window_scroll_rows(window),
        ) else {
            return false;
        };
        let wrap = self.window_wrap(window);
        let Some(leaf) = self.buffer(buffer) else {
            return false;
        };
        let last = rows.saturating_sub(1);
        let target = (top as i64).saturating_add(lines).clamp(0, last as i64) as usize;
        if target == top {
            return false;
        }
        if let Some(width) = wrap {
            // Rows: point stays among the rows shown, in its screen column.
            let at = wrap::global_row(leaf, width, wrap::row_of_pos(leaf, width, point));
            let keep = at.clamp(target, target + shown.max(1) - 1).min(last);
            let pos = (keep != at).then(|| {
                let goal = wrap::screen_column(leaf, width, point);
                wrap::pos_at_column(leaf, width, wrap::row_at(leaf, width, keep), goal)
            });
            let start = wrap::row_start(leaf, width, wrap::row_at(leaf, width, target));
            if let Some(leaf) = self.tree.buffer_mut(buffer) {
                leaf.set_mark(mark, start);
            }
            if let Some(pos) = pos {
                let _ = self.set_window_point(window, pos);
            }
            return true;
        }
        let line = leaf.line_of(point);
        let column = point - leaf.line_start(line);
        let keep = line.clamp(target, target + shown.max(1) - 1).min(last);
        let pos = (leaf.line_start(keep) + column).min(leaf.line_end(keep));
        let start = leaf.line_start(target);
        if let Some(leaf) = self.tree.buffer_mut(buffer) {
            leaf.set_mark(mark, start);
        }
        if keep != line {
            let _ = self.set_window_point(window, pos);
        }
        true
    }

    /// Take the scroll requests the core could not serve itself: for each window that shows
    /// a rendered page or a terminal shown as its buffer, the lines commands and
    /// [`Editor::scroll_window_lines`] asked to scroll by since the last call (positive:
    /// towards the end). Windows that show buffers of lines are scrolled by the core
    /// ([`WindowView::top_line`]).
    pub fn take_window_scrolls(&mut self) -> Vec<(WindowId, i64)> {
        let mut scrolls = std::mem::take(&mut self.windows.scrolls);
        scrolls.retain(|s| s.1 != 0);
        scrolls
    }

    /// The window of the current workspace that keeps a buffer the host shows in a native
    /// view (a web page or a PDF) when several show it: the selected window if it is one
    /// of them, else the one selected most recently. `None` when no window shows it.
    pub fn native_view_window(&self, buffer: BufferId) -> Option<WindowId> {
        let windows = self.current_windows();
        let showing: Vec<WindowId> = windows
            .list
            .iter()
            .filter(|w| w.buffer == buffer)
            .map(|w| w.id)
            .collect();
        if showing.contains(&windows.selected) {
            return Some(windows.selected);
        }
        windows
            .recent
            .iter()
            .find(|w| showing.contains(w))
            .or(showing.first())
            .copied()
    }

    /// A buffer the host shows in a native view is shown by one window of the current
    /// workspace at most: a web view or a PDF view is in one place (WIN-0017). When a
    /// command left such a buffer in several windows (a split, a switch to a page that
    /// another window shows), [`Editor::native_view_window`] keeps it and every other one
    /// shows the most recently used buffer of the workspace that no window shows, or else
    /// one the editor draws itself. Without a host for web views nothing changes: the
    /// editor draws pages and PDFs in as many windows as show them.
    pub(crate) fn settle_native_views(&mut self) {
        if !self.web_host() || self.current_windows().count() < 2 {
            return;
        }
        let native = self.native_surfaces();
        for page in native.iter().copied() {
            let Some(keeper) = self.native_view_window(page) else {
                continue;
            };
            let windows = self.current_windows();
            let others: Vec<WindowId> = windows
                .list
                .iter()
                .filter(|w| w.buffer == page && w.id != keeper)
                .map(|w| w.id)
                .collect();
            for window in others {
                let shown: Vec<BufferId> = self
                    .current_windows()
                    .list
                    .iter()
                    .map(|w| w.buffer)
                    .collect();
                let recent = self.recent_buffers_in(self.workspace);
                let next = recent
                    .iter()
                    .find(|id| **id != page && !shown.contains(id))
                    .or_else(|| {
                        recent
                            .iter()
                            .find(|id| **id != page && !native.contains(id))
                    })
                    .copied();
                if let Some(next) = next {
                    let _ = self.set_window_buffer(window, next);
                }
            }
        }
    }

    /// Store, for every window of the current workspace, the first line it shows now that
    /// point may have moved, so that the view stays put when point moves back.
    fn settle_scroll(&mut self) {
        let Some(w) = self
            .workspaces
            .iter()
            .position(|ws| ws.id == self.workspace)
        else {
            return;
        };
        for i in 0..self.workspaces[w].windows.list.len() {
            let window = &self.workspaces[w].windows.list[i];
            let (buffer, mark) = (window.buffer, window.start);
            if self.is_rendered(buffer) {
                continue;
            }
            let Some(leaf) = self.buffer(buffer) else {
                continue;
            };
            let stored = leaf.mark(mark).unwrap_or(0);
            // One window: its place is the whole area, with no tree walk.
            let rect = if self.workspaces[w].windows.list.len() == 1 {
                Rect::UNIT
            } else {
                self.workspaces[w]
                    .windows
                    .layout
                    .rect_of(window.id)
                    .unwrap_or(Rect::UNIT)
            };
            let (lines, _) = self.size_of(window, rect);
            let wrap = self.wrap_of(window, rect);
            let top = self.top_of(window, lines, wrap);
            let start = match wrap {
                Some(width) => wrap::row_start(leaf, width, top),
                None => leaf.line_start(top.0),
            };
            if start != stored {
                if let Some(leaf) = self.tree.buffer_mut(buffer) {
                    leaf.set_mark(mark, start);
                }
            }
        }
    }

    /// Runs after every outermost command and every batch of operations.
    pub fn windows_after_command(&mut self) {
        self.settle_native_views();
        self.settle_scroll();
        self.winner_record();
        self.terminals_fit_windows();
        self.undo_viz_refresh();
    }

    // ----- changing the layout -------------------------------------------------------------

    /// Split `window`: a new window appears on `side` of it and takes `share` of its space
    /// (half when `None`). The new window shows the same buffer at the same point and
    /// scroll position. It is not selected. Returns the new window. Fails while a prompt is
    /// open and when the window is too small.
    pub fn split_window(
        &mut self,
        window: WindowId,
        side: Direction,
        share: Option<f64>,
    ) -> Result<WindowId, WireError> {
        let (w, i) = self.window_index(window).ok_or_else(|| no_window(window))?;
        self.refuse_windows_in_prompt("split a window")?;
        let axis = side.axis();
        let extent = self.workspaces[w]
            .windows
            .layout
            .rect_of(window)
            .expect("just found")
            .extent(axis);
        if extent < 2.0 * layout::MIN_EXTENT {
            return Err(window_error("Window too small for splitting"));
        }
        let least = layout::MIN_EXTENT / extent;
        let share = share
            .filter(|s| s.is_finite())
            .unwrap_or(0.5)
            .clamp(least, 1.0 - least);
        self.winner_checkpoint(w);
        let (buffer, point, start) = {
            let old = &self.workspaces[w].windows.list[i];
            let start = self
                .buffer(old.buffer)
                .and_then(|leaf| leaf.mark(old.start))
                .unwrap_or(0);
            (old.buffer, self.point_of(old), start)
        };
        let new = self.fresh_window(buffer, point, start);
        let id = new.id;
        let windows = &mut self.workspaces[w].windows;
        windows
            .layout
            .split(window, axis, id, !side.forward(), share);
        windows.list.push(new);
        windows.recent.push(id);
        windows.forget_sizes();
        self.windows.revision += 1;
        Ok(id)
    }

    /// Remove `window`. Its space goes to a sibling. If it was selected, the most recently
    /// selected other window of its workspace is. The only window of a workspace cannot be
    /// removed. Fails while a prompt is open.
    pub fn delete_window(&mut self, window: WindowId) -> Result<(), WireError> {
        self.delete_window_then(window, false)
    }

    /// [`Editor::delete_window`]; with `balance`, the windows of the split the window was
    /// in get equal sizes afterwards.
    pub(crate) fn delete_window_then(
        &mut self,
        window: WindowId,
        balance: bool,
    ) -> Result<(), WireError> {
        let (w, i) = self.window_index(window).ok_or_else(|| no_window(window))?;
        self.refuse_windows_in_prompt("delete a window")?;
        if self.workspaces[w].windows.count() == 1 {
            return Err(window_error("The only window here cannot be deleted"));
        }
        self.winner_checkpoint(w);
        let workspace = self.workspaces[w].id;
        let windows = &mut self.workspaces[w].windows;
        windows.layout.remove_then(window, balance);
        let gone = windows.list.remove(i);
        windows.recent.retain(|id| *id != window);
        windows.forget_sizes();
        let reselect = windows.selected == window;
        if reselect {
            windows.selected = windows
                .recent
                .first()
                .copied()
                .unwrap_or(windows.list[0].id);
            let selected = windows.selected;
            windows.touch(selected);
        }
        self.release_window(&gone);
        self.windows.scrolls.retain(|s| s.0 != window);
        self.windows.revision += 1;
        if reselect {
            self.sync_selected(workspace);
        }
        self.retire_workspace_placeholder(workspace, self.workspaces[w].current);
        Ok(())
    }

    /// Remove every window of `window`'s workspace but `window`, which is selected. Fails
    /// while a prompt is open.
    pub fn delete_other_windows(&mut self, window: WindowId) -> Result<(), WireError> {
        let (w, _) = self.window_index(window).ok_or_else(|| no_window(window))?;
        self.refuse_windows_in_prompt("delete windows")?;
        if self.workspaces[w].windows.count() == 1 {
            return Ok(());
        }
        self.winner_checkpoint(w);
        let workspace = self.workspaces[w].id;
        let windows = &mut self.workspaces[w].windows;
        let (kept, gone): (Vec<Window>, Vec<Window>) = std::mem::take(&mut windows.list)
            .into_iter()
            .partition(|other| other.id == window);
        windows.list = kept;
        windows.layout = Layout::Leaf(window);
        windows.recent = vec![window];
        windows.forget_sizes();
        let reselect = windows.selected != window;
        windows.selected = window;
        for other in &gone {
            self.release_window(other);
            self.windows.scrolls.retain(|s| s.0 != other.id);
        }
        self.windows.revision += 1;
        if reselect {
            self.sync_selected(workspace);
        }
        self.retire_workspace_placeholder(workspace, self.workspaces[w].current);
        Ok(())
    }

    /// Change the layout of `window`'s workspace with `change`, which says whether it did
    /// anything. Refused while a prompt is open.
    fn change_layout(
        &mut self,
        window: WindowId,
        what: &str,
        change: impl FnOnce(&mut Layout) -> bool,
    ) -> Result<bool, WireError> {
        self.window_index(window).ok_or_else(|| no_window(window))?;
        self.refuse_windows_in_prompt(what)?;
        self.change_sizes(window, change)
    }

    /// [`Editor::change_layout`] for a change of the windows' sizes only, which a prompt
    /// does not hold back (WIN-0008: resizing is allowed under a prompt, the mouse's too).
    fn change_sizes(
        &mut self,
        window: WindowId,
        change: impl FnOnce(&mut Layout) -> bool,
    ) -> Result<bool, WireError> {
        let (w, _) = self.window_index(window).ok_or_else(|| no_window(window))?;
        self.winner_checkpoint(w);
        let windows = &mut self.workspaces[w].windows;
        let before = windows.layout.clone();
        let done = change(&mut windows.layout);
        if windows.layout != before {
            windows.forget_sizes();
            self.windows.revision += 1;
        }
        Ok(done)
    }

    /// Give the windows of `window`'s workspace equal shares: the children of every split
    /// get the same size, unless a child's windows would then be under the minimum, when
    /// it gets what keeps them at it (spec/core/windows.md#R27).
    pub fn balance_windows(&mut self, window: WindowId) -> Result<(), WireError> {
        let (w, _) = self.window_index(window).ok_or_else(|| no_window(window))?;
        self.winner_checkpoint(w);
        let windows = &mut self.workspaces[w].windows;
        let before = windows.layout.clone();
        windows.layout.balance();
        if windows.layout != before {
            windows.forget_sizes();
            self.windows.revision += 1;
        }
        Ok(())
    }

    /// Balance the split that holds `window` directly and everything below it, as evil does
    /// after a split and after deleting a window.
    pub(crate) fn balance_around(&mut self, window: WindowId) {
        if let Some((w, _)) = self.window_index(window) {
            let windows = &mut self.workspaces[w].windows;
            windows.layout.balance_parent(window);
            windows.forget_sizes();
            self.windows.revision += 1;
        }
    }

    /// Change the size of `window` along `axis` (its width for [`Axis::Columns`], its height
    /// for [`Axis::Rows`]) by `delta`, a share of the window area; negative shrinks. The
    /// space comes from or goes to the windows beside it, none of which gets smaller than a
    /// minimum. Returns the change made. Fails when the window spans the window area along
    /// `axis`.
    pub fn resize_window(
        &mut self,
        window: WindowId,
        axis: Axis,
        delta: f64,
    ) -> Result<f64, WireError> {
        let (w, _) = self.window_index(window).ok_or_else(|| no_window(window))?;
        if !delta.is_finite() {
            return Err(window_error("A size change must be a number"));
        }
        self.winner_checkpoint(w);
        let windows = &mut self.workspaces[w].windows;
        let Some(applied) = windows.layout.resize(window, axis, delta) else {
            return Err(window_error(match axis {
                Axis::Columns => "The window is as wide as the window area",
                Axis::Rows => "The window is as high as the window area",
            }));
        };
        if applied != 0.0 {
            windows.forget_sizes();
            self.windows.revision += 1;
        }
        Ok(applied)
    }

    /// The axis of the split `window` is directly in: [`Axis::Columns`] when its siblings
    /// are beside it, [`Axis::Rows`] when they are above or below it. `None` for the only
    /// window of its workspace, and for no window.
    pub fn window_split_axis(&self, window: WindowId) -> Option<Axis> {
        let (w, _) = self.window_index(window)?;
        self.workspaces[w].windows.layout.parent_axis(window)
    }

    /// Emacs's `fit-window-to-buffer`, along `axis`: make `window` as many lines high as
    /// its buffer has lines ([`Axis::Rows`]; a final newline starts no line), or as many
    /// columns wide as its widest line has characters, plus one for the cursor at a line's
    /// end ([`Axis::Columns`]; of its first 10,000 lines). The size is kept between
    /// `min` and `max` lines or columns (`max` below `min` is `min`, and each is at least
    /// 1). The space comes from or goes to the windows beside it as [`Editor::resize_window`]
    /// gives it, so the window may end up nearer the size than at it. Returns the lines or
    /// columns the window has after. Fails as [`Editor::resize_window`] does.
    pub fn fit_window_to_buffer(
        &mut self,
        window: WindowId,
        axis: Axis,
        min: usize,
        max: usize,
    ) -> Result<usize, WireError> {
        let win = self.win(window).ok_or_else(|| no_window(window))?;
        let buffer = win.buffer;
        let min = min.max(1);
        let max = max.max(min);
        let wanted = match self.buffer(buffer) {
            None => min,
            Some(leaf) => match axis {
                Axis::Rows => {
                    let lines = leaf.len_lines();
                    let last_empty = lines > 1 && leaf.line_start(lines - 1) == leaf.len_chars();
                    lines - usize::from(last_empty)
                }
                Axis::Columns => {
                    let mut widest = 0;
                    for line in 0..leaf.len_lines().min(FIT_LINES) {
                        widest = widest.max(leaf.line_end(line) - leaf.line_start(line));
                        if widest >= max {
                            break;
                        }
                    }
                    widest + 1
                }
            },
        }
        .clamp(min, max);
        let rect = self.window_rect(window).ok_or_else(|| no_window(window))?;
        let (lines, columns) = self.window_size(window).unwrap_or((1, 1));
        let cells = match axis {
            Axis::Rows => lines,
            Axis::Columns => columns,
        };
        if wanted != cells {
            let share = rect.extent(axis) / cells.max(1) as f64;
            self.resize_window(window, axis, (wanted as f64 - cells as f64) * share)?;
        }
        let (lines, columns) = self.window_size(window).unwrap_or((1, 1));
        Ok(match axis {
            Axis::Rows => lines,
            Axis::Columns => columns,
        })
    }

    /// Where the trailing edge of `window` along `axis` is (its right edge for
    /// [`Axis::Columns`], its bottom edge, below its mode line, for [`Axis::Rows`]), in the
    /// unit square. `None` when that edge is the edge of the window area.
    pub fn window_edge(&self, window: WindowId, axis: Axis) -> Option<f64> {
        let (w, _) = self.window_index(window)?;
        self.workspaces[w].windows.layout.edge(window, axis)
    }

    /// Move the trailing edge of `window` along `axis` to `position` in the unit square, as
    /// dragging the border with the mouse does. The border belongs to the innermost split
    /// in which something follows the window along `axis`; only the two children of that
    /// split on either side of it change size, and each keeps the shares inside it. No
    /// window on either side gets smaller than `min` (a share of the window area, at least
    /// the core's own minimum) unless it already was. Returns where the edge is now. Fails
    /// when the edge is the edge of the window area. A prompt does not hold it back.
    pub fn set_window_edge(
        &mut self,
        window: WindowId,
        axis: Axis,
        position: f64,
        min: f64,
    ) -> Result<f64, WireError> {
        let min = if min.is_finite() {
            min.max(layout::MIN_EXTENT)
        } else {
            layout::MIN_EXTENT
        };
        let mut at = None;
        self.change_sizes(window, |layout| {
            at = layout.set_edge(window, axis, position, min);
            at.is_some()
        })?;
        at.ok_or_else(|| no_edge(axis))
    }

    /// A border is being dragged (`on`), or the drag is over. While it is, every
    /// `move-window-edge` changes the layout but none is remembered for `winner-undo` on its
    /// own; when it ends, the configuration from before the drag is remembered once.
    pub fn set_window_drag(&mut self, on: bool) {
        let ended = self.windows.dragging && !on;
        self.windows.dragging = on;
        if ended {
            self.winner_record();
        }
    }

    /// Give the children of the split that owns the trailing edge of `window` along `axis`
    /// equal shares, as double-clicking the border does. The splits inside them keep theirs.
    pub fn balance_window_edge(&mut self, window: WindowId, axis: Axis) -> Result<(), WireError> {
        let done = self.change_sizes(window, |layout| layout.balance_edge(window, axis))?;
        if done {
            Ok(())
        } else {
            Err(no_edge(axis))
        }
    }

    /// Exchange what two windows of one workspace show: each takes the other's place in the
    /// layout. A window keeps its buffer, point and scroll position, and the selected window
    /// stays selected, so the selection moves with its content.
    pub fn swap_windows(&mut self, a: WindowId, b: WindowId) -> Result<(), WireError> {
        if self.window_workspace(a) != self.window_workspace(b) {
            return Err(window_error("The windows are in different workspaces"));
        }
        self.change_layout(a, "move windows", |layout| {
            layout.swap(a, b);
            true
        })?;
        Ok(())
    }

    /// Move every window of the current workspace one place on in cyclic order (`forward`)
    /// or one place back; the places keep their sizes and the selected window stays
    /// selected.
    pub fn rotate_windows(&mut self, forward: bool) -> Result<(), WireError> {
        self.change_layout(self.selected_window(), "move windows", |layout| {
            layout.rotate(forward);
            true
        })?;
        Ok(())
    }

    /// Give `window` the whole of one side of the window area; the other windows keep their
    /// arrangement in the rest, and all sizes are balanced. Nothing happens to an only
    /// window.
    pub fn move_window_to_edge(
        &mut self,
        window: WindowId,
        side: Direction,
    ) -> Result<(), WireError> {
        self.change_layout(window, "move windows", |layout| {
            layout.move_to_edge(window, side)
        })?;
        Ok(())
    }

    // ----- window-configuration history ----------------------------------------------------

    fn config_of(&self, w: usize) -> Config {
        let windows = &self.workspaces[w].windows;
        Config {
            layout: windows.layout.clone(),
            selected: windows.selected,
            windows: windows
                .list
                .iter()
                .map(|window| KeptWindow {
                    id: window.id,
                    buffer: window.buffer,
                    point: self.point_of(window),
                    start: self
                        .buffer(window.buffer)
                        .and_then(|leaf| leaf.mark(window.start))
                        .unwrap_or(0),
                })
                .collect(),
        }
    }

    /// Whether workspace `w` has the splits of `config` and shows the same buffers in the
    /// same windows. Points and the selection are not compared.
    fn config_matches(&self, w: usize, config: &Config) -> bool {
        let windows = &self.workspaces[w].windows;
        windows.layout == config.layout
            && windows.list.len() == config.windows.len()
            && windows
                .list
                .iter()
                .zip(&config.windows)
                .all(|(live, saved)| live.id == saved.id && live.buffer == saved.buffer)
    }

    /// Called before a change to workspace `w`'s configuration: if nothing has changed since
    /// the last command, remember the configuration as it is now, points included.
    fn winner_checkpoint(&mut self, w: usize) {
        let unchanged = match &self.workspaces[w].windows.winner.last {
            None => true,
            Some(last) => self.config_matches(w, last),
        };
        if unchanged {
            self.workspaces[w].windows.winner.last = Some(self.config_of(w));
        }
    }

    /// After a command: if the current workspace's configuration is not what it was after
    /// the command before, the old one goes into the history.
    fn winner_record(&mut self) {
        if self.windows.peeking || self.windows.dragging {
            return;
        }
        let Some(w) = self
            .workspaces
            .iter()
            .position(|ws| ws.id == self.workspace)
        else {
            return;
        };
        let changed = match &self.workspaces[w].windows.winner.last {
            // Nothing has touched the configuration yet.
            None => return,
            Some(last) => !self.config_matches(w, last),
        };
        if !changed {
            return;
        }
        let now = self.config_of(w);
        let winner = &mut self.workspaces[w].windows.winner;
        if let Some(old) = winner.last.replace(now) {
            winner.undo.push(old);
            if winner.undo.len() > WINNER_LIMIT {
                winner.undo.remove(0);
            }
        }
        winner.redo.clear();
    }

    /// Make workspace `w` look like `config` again. Windows whose buffers are gone are left
    /// out; returns `false`, changing nothing, if that leaves none. A window that is still
    /// there and shows the same buffer keeps its point and scroll position.
    fn restore_config(&mut self, w: usize, config: &Config) -> bool {
        let usable: Vec<&KeptWindow> = config
            .windows
            .iter()
            .filter(|saved| self.buffer(saved.buffer).is_some())
            .collect();
        if usable.is_empty() {
            return false;
        }
        let mut layout = config.layout.clone();
        for saved in &config.windows {
            if self.buffer(saved.buffer).is_none() {
                layout.remove(saved.id);
            }
        }
        let mut old = std::mem::take(&mut self.workspaces[w].windows.list);
        let mut list = Vec::with_capacity(usable.len());
        for saved in usable {
            let live = old
                .iter()
                .position(|window| window.id == saved.id)
                .map(|at| old.remove(at));
            match live {
                Some(window) if window.buffer == saved.buffer => list.push(window),
                live => {
                    let previous = match live {
                        Some(window) => {
                            self.release_window(&window);
                            window.previous
                        }
                        None => Vec::new(),
                    };
                    let (point, start) = self.window_marks(saved.buffer, saved.point, saved.start);
                    list.push(Window {
                        id: saved.id,
                        buffer: saved.buffer,
                        point,
                        start,
                        lines: None,
                        columns: None,
                        previous,
                        next: Vec::new(),
                    });
                }
            }
        }
        for window in &old {
            self.release_window(window);
            self.windows.scrolls.retain(|s| s.0 != window.id);
        }
        let workspace = self.workspaces[w].id;
        let windows = &mut self.workspaces[w].windows;
        windows.selected = if list.iter().any(|window| window.id == config.selected) {
            config.selected
        } else {
            layout.leaves()[0]
        };
        windows.recent.retain(|id| layout.contains(*id));
        for window in &list {
            if !windows.recent.contains(&window.id) {
                windows.recent.push(window.id);
            }
        }
        let selected = windows.selected;
        windows.touch(selected);
        windows.layout = layout;
        windows.list = list;
        windows.forget_sizes();
        self.windows.revision += 1;
        self.sync_selected(workspace);
        true
    }

    fn winner_step(&mut self, back: bool) -> Result<(), WireError> {
        self.refuse_windows_in_prompt("change the window configuration")?;
        let w = self
            .workspaces
            .iter()
            .position(|ws| ws.id == self.workspace)
            .expect("the current workspace exists");
        // A change made outside any command has not been recorded yet.
        self.winner_record();
        loop {
            let winner = &mut self.workspaces[w].windows.winner;
            let next = if back {
                winner.undo.pop()
            } else {
                winner.redo.pop()
            };
            let Some(config) = next else {
                return Err(window_error(if back {
                    "No earlier window configuration"
                } else {
                    "No later window configuration"
                }));
            };
            let now = self.config_of(w);
            if self.restore_config(w, &config) {
                let live = self.config_of(w);
                let winner = &mut self.workspaces[w].windows.winner;
                if back {
                    winner.redo.push(now);
                } else {
                    winner.undo.push(now);
                }
                winner.last = Some(live);
                return Ok(());
            }
        }
    }

    /// Go back to the window configuration (splits, sizes and the buffers shown) the current
    /// workspace had before the last command that changed it. This is a history of its own:
    /// it is not in the transaction log and `undo` does not touch it.
    pub fn winner_undo(&mut self) -> Result<(), WireError> {
        self.winner_step(true)
    }

    /// Go forward again after [`Editor::winner_undo`].
    pub fn winner_redo(&mut self) -> Result<(), WireError> {
        self.winner_step(false)
    }

    // ----- sessions -----------------------------------------------------------------------

    /// The windows of workspace `w` for a session, and which of them is selected, counting
    /// from the top left. `index` gives a buffer's place among the workspace's saved
    /// buffers; a window on a buffer that is not saved is recorded on the first.
    pub(crate) fn save_windows(
        &self,
        w: usize,
        index: &dyn Fn(BufferId) -> Option<usize>,
    ) -> (SavedLayout, usize) {
        fn save(
            ed: &Editor,
            windows: &Windows,
            node: &Layout,
            index: &dyn Fn(BufferId) -> Option<usize>,
        ) -> SavedLayout {
            match node {
                Layout::Leaf(id) => {
                    let window = windows.get(*id).expect("every leaf is a window");
                    let saved = index(window.buffer);
                    // Where the window was scrolled to as it is stored, not as a front end
                    // would show it: that depends on the window's size in lines, which a
                    // session does not keep.
                    let start = match (saved, ed.buffer(window.buffer)) {
                        (Some(_), Some(leaf)) => {
                            leaf.line_start(leaf.line_of(leaf.mark(window.start).unwrap_or(0)))
                        }
                        _ => 0,
                    };
                    SavedLayout::Window(SavedWindow {
                        buffer: saved.unwrap_or(0),
                        point: saved.map_or(0, |_| ed.point_of(window)),
                        start,
                    })
                }
                Layout::Split { axis, children } => {
                    // Whole millionths that sum to a million: the last takes the rest.
                    let mut left = 1_000_000u32;
                    let last = children.len() - 1;
                    let children = children
                        .iter()
                        .enumerate()
                        .map(|(i, (weight, child))| {
                            let rest = (last - i) as u32;
                            let share = if i == last {
                                left
                            } else {
                                ((weight * 1e6).round() as u32).clamp(1, left - rest)
                            };
                            left -= share;
                            (share, save(ed, windows, child, index))
                        })
                        .collect();
                    SavedLayout::Split {
                        axis: *axis,
                        children,
                    }
                }
            }
        }
        let windows = &self.workspaces[w].windows;
        let selected = windows
            .layout
            .leaves()
            .iter()
            .position(|id| *id == windows.selected)
            .unwrap_or(0);
        (save(self, windows, &windows.layout, index), selected)
    }

    /// The windows of a workspace being restored from a session (`saved` cut to fit by
    /// [`fit_saved`] first). `buffers` are the
    /// workspace's saved buffers as far as they came back; a window whose buffer did not
    /// shows `fallback`.
    pub(crate) fn restore_windows(
        &mut self,
        saved: &SavedLayout,
        selected: usize,
        buffers: &[Option<BufferId>],
        fallback: BufferId,
    ) -> Windows {
        fn build(
            ed: &mut Editor,
            saved: &SavedLayout,
            buffers: &[Option<BufferId>],
            fallback: BufferId,
            list: &mut Vec<Window>,
        ) -> Layout {
            match saved {
                SavedLayout::Split { axis, children } if children.len() > 1 => Layout::Split {
                    axis: *axis,
                    children: children
                        .iter()
                        .map(|(share, child)| {
                            let weight = f64::from((*share).max(1)) / 1e6;
                            (weight, build(ed, child, buffers, fallback, list))
                        })
                        .collect(),
                },
                SavedLayout::Split { children, .. } => match children.first() {
                    Some((_, only)) => build(ed, only, buffers, fallback, list),
                    None => {
                        let window = ed.fresh_window(fallback, 0, 0);
                        list.push(window);
                        Layout::Leaf(list[list.len() - 1].id)
                    }
                },
                SavedLayout::Window(saved) => {
                    let known = buffers.get(saved.buffer).copied().flatten();
                    let buffer = known.unwrap_or(fallback);
                    let leaf = ed.buffer(buffer).expect("restored buffers exist");
                    let (point, start) = match known {
                        Some(_) => {
                            let len = leaf.len_chars();
                            let start = leaf.line_start(leaf.line_of(saved.start.min(len)));
                            (saved.point.min(len), start)
                        }
                        None => (leaf.point(), 0),
                    };
                    let window = ed.fresh_window(buffer, point, start);
                    list.push(window);
                    Layout::Leaf(list[list.len() - 1].id)
                }
            }
        }
        // Every window at least MIN_EXTENT along each split's axis (R66, R67): what cannot
        // fit is not made.
        let (saved, selected) = fit_saved(saved, (1.0, 1.0), Some(selected));
        let selected = selected.unwrap_or(0);
        let mut list = Vec::new();
        let mut layout = build(self, &saved, buffers, fallback, &mut list);
        layout.normalise();
        let leaves = layout.leaves();
        let selected = leaves[selected.min(leaves.len() - 1)];
        let mut recent = vec![selected];
        recent.extend(leaves.iter().filter(|id| **id != selected));
        self.windows.revision += 1;
        Windows {
            layout,
            list,
            selected,
            recent,
            winner: Winner::default(),
        }
    }

    /// Check the windows' invariants. For tests.
    #[doc(hidden)]
    pub fn check_window_invariants(&self) -> Result<(), String> {
        // Frames (WIN-0018): each shows a workspace that exists, no two the same one, and
        // the focused one shows the current workspace.
        let mut shown = Vec::new();
        for frame in self.frames() {
            let workspace = self.frame_workspace(frame).unwrap_or(0);
            if !self.ws_exists(workspace) {
                return Err(format!(
                    "frame {frame} shows workspace {workspace}, which is gone"
                ));
            }
            if shown.contains(&workspace) {
                return Err(format!("workspace {workspace} is shown in two frames"));
            }
            shown.push(workspace);
        }
        if self.frame_workspace(self.focused_frame()) != Some(self.workspace) {
            return Err(format!(
                "the focused frame {} does not show the current workspace {}",
                self.focused_frame(),
                self.workspace
            ));
        }
        for ws in &self.workspaces {
            let windows = &ws.windows;
            let mut leaves = windows.layout.leaves();
            let mut ids: Vec<WindowId> = windows.list.iter().map(|w| w.id).collect();
            leaves.sort_unstable();
            ids.sort_unstable();
            if leaves != ids {
                return Err(format!("leaves {leaves:?} but windows {ids:?}"));
            }
            let mut recent = windows.recent.clone();
            recent.sort_unstable();
            if recent != ids {
                return Err(format!("selection order {recent:?} but windows {ids:?}"));
            }
            let Some(selected) = windows.get(windows.selected) else {
                return Err(format!("selected window {} is gone", windows.selected));
            };
            if selected.buffer != ws.current {
                return Err(format!(
                    "workspace {} shows buffer {} but its selected window shows {}",
                    ws.id, ws.current, selected.buffer
                ));
            }
            let area: f64 = windows
                .layout
                .rects()
                .iter()
                .map(|(_, r)| r.width * r.height)
                .sum();
            if (area - 1.0).abs() > 1e-6 {
                return Err(format!("the windows cover {area} of the area"));
            }
            for window in &windows.list {
                let Some(leaf) = self.buffer(window.buffer) else {
                    return Err(format!("window {} shows a removed buffer", window.id));
                };
                if leaf.mark(window.point).is_none() || leaf.mark(window.start).is_none() {
                    return Err(format!("window {} has lost its marks", window.id));
                }
                if !self.workspace_may_show(ws.id, window.buffer) {
                    return Err(format!(
                        "window {} shows a buffer of another workspace, not a guest",
                        window.id
                    ));
                }
                leaf.check_invariants()?;
            }
        }
        for (buffer, owner) in &self.windows.owners {
            if self.window_buffer(*owner) != Some(*buffer) {
                return Err(format!(
                    "window {owner} owns the point of {buffer}, which it does not show"
                ));
            }
        }
        if self.minibuffer().is_none() {
            let selected = self.selected_window();
            if self.window_buffer(selected) != Some(self.current) {
                return Err("the selected window does not show the current buffer".to_owned());
            }
            if self.windows.owners.get(&self.current) != Some(&selected) {
                return Err("the selected window does not own the current buffer's point".into());
            }
        }
        Ok(())
    }
}
