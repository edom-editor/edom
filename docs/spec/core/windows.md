# Windows, workspaces and frames

## 1. Scope

This part owns how buffers are shown: the row of workspaces, each workspace's tree of splits
whose leaves are windows, the selected window and the current buffer it determines, each
window's point and first line, the window-configuration history (`winner-undo`), the frames
(OS windows of one edom) and which workspace each shows, moving between windows by geometry
within a frame and across frames, and which of these the session keeps.

It does not own: the bytes of `session.sexp` and what happens to an unreadable one
(`spec/core/session.md`); which undo tree a transaction goes to (`spec/core/transactions.md`,
R14; the undo scope follows the current buffer, R5 here); the node tree, workspace container
nodes and node ids (`spec/core/tree.md`); marks and how edits move them
(`spec/core/text.md`); drawing, pixels and the engine's element tree (`docs/engine.md`,
WIN-0013); focus within a document and node keymap layers (`core/src/focus.rs`); popups
(`core/src/popup.rs`, which draws a popup only in a window that shows its buffer while that
buffer is current); the owner's own keys (his init file, decision 0035).

## 2. Terms

- **Workspace**: a container node under the root (`workspace` element) with its buffers below
  it, and an editor record: name flag, current buffer, most-recently-used buffer order, windows,
  guests. Its id is its node id.
- **Row**: `Editor::workspaces()`, the workspaces in order, left to right. Place = 0-based index;
  number = place + 1.
- **Current workspace**: `Editor::current_workspace()`; always exists.
- **Offered buffers** of a workspace: its own buffers and the buffers of no workspace, in
  creation (node id) order, never the minibuffer (`scoped_buffers`).
- **Guest**: a buffer of another workspace that a workspace's windows may show (WIN-0020).
- **Window**: a leaf of a workspace's layout (`WindowId`, a `u64`, unique in the editor, never
  reused, not a node id), with a buffer, a point mark, a start mark, an optional reported size,
  up to 32 previously shown buffers each with its start, most recent first (Emacs's
  `window-prev-buffers`), and up to 32 buffers `previous-buffer` went back from, latest first
  (`window-next-buffers`), emptied whenever the window is given a buffer any other way.
- **Passed over** (for a window `w`): a buffer that a window other than `w` shows, among the
  windows `switch-to-prev-buffer-skip` looks at: `this`, `w`'s workspace's; `visible` or `0`,
  those of every workspace a frame shows, and `w`'s; `t`, every workspace's; `nil`, none.
- **Pick** from a list of candidates for a window: the first candidate not passed over, else
  the first candidate (WIN-0023).
- **Layout**: a tree whose leaves are windows and whose inner nodes are splits along
  `Axis::Columns` (side by side, left to right) or `Axis::Rows` (top to bottom), each child with
  a weight (share).
- **Unit square**: the workspace's window area as `(0,0)`–`(1,1)`, `y` downward. A window's
  rectangle (`Rect`) includes its mode line.
- **Cyclic order**: the layout's leaves depth first, top left to bottom right
  (`Editor::windows()`).
- **Selected window**: `Editor::selected_window()`, the current workspace's selected window.
- **Point owner** of a buffer: the window whose point is the buffer leaf's point.
- **Start**: a mark at the start of the first line (or, in `visual-line-mode`, the first screen
  row) a window shows.
- **Frame**: an OS window (`FrameId`, `u64`, the first is 1) showing one workspace, with a
  window-area size in lines and columns and an optional screen place (`ScreenRect`: `x`, `y` of
  the OS window's top-left corner including its title bar, in the host's points from the main
  screen's top-left, `y` down; `width`, `height` of its drawing area).
- **Focused frame**: `Editor::focused_frame()`, the one with the keyboard.
- **Configuration**: a workspace's layout, selected window, and per window its id, buffer,
  point and start (`winner-undo`'s unit).

## 3. Interface

### Commands (core; effect class; keys bound by the core)

Emacs-named, defined always:

| Command | Effect | Keys | Contract |
|---|---|---|---|
| `split-window-below` / `split-window-right` | local | `C-x 2` / `C-x 3` | R20, R22. |
| `delete-window` | local | `C-x 0` | R24. |
| `delete-other-windows` | local | `C-x 1` | R25. |
| `quit-window` | local | none (bound by views) | R39. |
| `other-window` | local | `C-x o` | R30. |
| `balance-windows` | local | `C-x +` | R27. |
| `enlarge-window`, `shrink-window` | local | `C-x ^`, none | R28, by lines. |
| `enlarge-window-horizontally`, `shrink-window-horizontally` | local | `C-x }`, `C-x {` | R28, by columns. |
| `fit-window-to-buffer` | local | none | R86, the selected window along its split's axis, between 1 and the whole window area. |
| `move-window-edge` | local | none | args: window id, `"columns"`/`"rows"`, place in millionths, optional minimum in millionths (R29). |
| `balance-window-edge` | local | none | args: window id, `"columns"`/`"rows"` (R29). |
| `windmove-left/-down/-up/-right` | local | none | R32–R34. |
| `windmove-swap-states-left/-down/-up/-right` | local | none | R35. |
| `winner-undo`, `winner-redo` | local | none (`C-w u`, `C-w U` through evil's map) | R41–R44. |
| `find-file-other-window` | external | `C-x 4 f`, `C-x 4 C-f` | R38. Prompt `Find file in other window: `. |
| `switch-to-buffer-other-window` | local | `C-x 4 b` | R38. Prompt `Switch to buffer in other window: `. |
| `find-file-other-frame` | external | `C-x 5 f`, `C-x 5 C-f` | R55. |
| `switch-to-buffer-other-frame` | local | `C-x 5 b` | R55. |
| `make-frame` | local | `C-x 5 2` | R51. |
| `delete-frame` | external | `C-x 5 0` | R53. |
| `other-frame` | local | `C-x 5 o` | R52. |
| `toggle-frame-fullscreen` | local | `<f11>`, `C-s-f` | R88. |
| `workspace-left`, `workspace-right` | local | none | R12. |
| `workspace-new`, `workspace-new-left` | local | `SPC TAB n` (first, leader) | R10. |
| `workspace-next`, `workspace-previous` | local | `SPC TAB ]`, `SPC TAB [` | R13. |
| `workspace-select` | local | `SPC TAB 1` … `SPC TAB 9` | R14. |
| `workspace-switch` | local | `SPC TAB TAB` | R14a. Prompt `Switch to workspace: `. |
| `workspace-rename` | local | `SPC TAB r` | R11. Prompt `Rename workspace: `. |
| `workspace-close` | local | `SPC TAB d` | R16. |
| `workspace-close-discard-changes` | external | none | R16. |
| `workspace-move-left`, `workspace-move-right` | local | none | R15. |
| `workspace-move-buffer` | local | none | R17. Prompt `Move buffer to workspace: `. |
| `switch-to-buffer-any-workspace` | local | none | R18. |
| `next-buffer`, `previous-buffer` | local | `C-x <right>`, `C-x <left>`; `SPC b ]`, `SPC b [` | R19. |
| `workspace-next-buffer`, `workspace-previous-buffer` | local | none | R89. |

### Settings

| Setting | Type | Default | Contract |
|---|---|---|---|
| `switch-to-prev-buffer-skip` | `nil`, `t`, `this`, `visible` or `0` (another integer is refused, `bad-input`) | `this` | Which windows count when a window passes over buffers (Terms, R19, R39, R45), as Emacs's option; set by anyone who may set a core setting. Emacs's function value is not taken (D8). |

Evil's (defined when evil is first turned on; all `local` except `evil-quit`, `external`):
`evil-window-split`, `-vsplit`, `-new`, `-delete`, `evil-quit`, `evil-window-left/-down/-up/-right`,
`-next`, `-prev`, `-top-left`, `-bottom-right`, `-mru`, `-rotate-downwards`, `-rotate-upwards`,
`-move-far-left`, `-move-very-bottom`, `-move-very-top`, `-move-far-right`,
`-increase-height`, `-decrease-height`, `-increase-width`, `-decrease-width`, `-set-height`,
`-set-width`, `evil-switch-to-windows-last-buffer` (`SPC b l`). The keymap layer
`evil-window-map` (precedence −1, enabled nowhere) holds evil 1.15.0's window map plus `u`
`winner-undo` and `U` `winner-redo` (table `WINDOW_MAP` in `core/src/window/commands.rs`), and
is bound under `C-w` in `evil-motion` and `SPC w` in `evil-leader`.

The core binds no Command (`s-h/j/k/l/H/L`) or Meta (`M-h/j/k/l`) window or workspace key;
those are an init file's (decision 0035; the test editor `tests/example-config` binds them).

### Rust API (`edom_core::Editor`)

Reading: `windows`, `window_count`, `selected_window`, `workspace_windows`,
`workspace_selected_window`, `window_workspace`, `window_buffer`, `buffer_windows`,
`window_point`, `window_rect`, `window_size`, `window_top_line`, `window_start`,
`window_wrap`, `window_margin`, `window_scroll_row`, `window_scroll_rows`,
`window_layout_revision`, `window_view`, `window_layout`, `workspace_window_layout`,
`window_in_direction`, `window_edge`, `window_split_axis`, `native_view_window`, `check_window_invariants`
(tests). Writing: `select_window`, `set_window_buffer`, `set_window_point`, `set_window_start`,
`set_window_size`, `scroll_window_lines`, `take_window_scrolls`, `split_window`,
`delete_window`, `delete_other_windows`, `balance_windows`, `resize_window`,
`fit_window_to_buffer`, `set_window_edge`, `set_window_drag`, `balance_window_edge`, `swap_windows`, `rotate_windows`,
`move_window_to_edge`, `winner_undo`, `winner_redo`, `quit_window`, `other_window_for_display`,
`windows_after_command`. Workspaces: `current_workspace`, `workspaces`, `workspace_count`,
`workspace_name`, `workspace_is_named`, `find_workspace`, `workspace_index`,
`workspace_current_buffer`, `buffer_workspace`, `workspace_buffers`, `workspace_guests`,
`create_workspace`, `switch_to_workspace`, `step_workspace`, `shift_workspace`,
`rename_workspace`, `move_buffer_to_workspace`, `close_workspace`, `buffer_by_qualified_name`,
`switch_to_buffer`, `recent_buffers`, `last_buffer`. Frames: `frames`, `focused_frame`,
`frame_workspace`, `workspace_frame`, `window_frame`, `frame_screen_rect`, `frame_size`,
`frame_focus_requested`, `take_frame_focus`, `focus_frame`, `set_frame_screen_rect`,
`make_frame`, `make_frame_showing`, `other_frame`, `delete_frame`. Types: `WindowId`, `Axis`,
`Direction`, `Rect`, `WindowView`, `WindowModeLine`, `WindowLayout`, `FrameId`, `ScreenRect`,
`FRAME_CASCADE` (30), `WINDOW_ERROR`, `FRAME_ERROR`, `WORKSPACE_ERROR`, `EVIL_WINDOW_MAP`.

### Hooks

`focus-in-hook` runs when the host focuses a frame (R50). `window-selection-change-functions`
is defined in `core/src/package/mod.rs` (not specified here).

### Lisp

The protocol carries no window, workspace or frame (WIN-0009, WS-0010): an `invoke` names the
selected window's buffer and point (R7). Lisp reaches windows only by running the commands.

## 4. Behaviour

### The current buffer and the row

- **R1.** A new editor MUST have exactly one workspace (node 2, named `1`) holding `*scratch*`
  (node 1), one window on it, and one frame (id 1) showing it, focused.
- **R2.** There MUST always be at least one workspace. The current buffer MUST be the buffer of
  the current workspace's selected window, and that window MUST own the buffer's point, except
  while a prompt is open, when the current buffer is the minibuffer and the selected window
  stays the one the prompt was opened from.
- **R3.** Every window MUST show an existing buffer that its workspace may show: one of its
  own, one of no workspace, or one of its guests. The minibuffer MUST NOT be shown in a window.
- **R4.** An unnamed workspace MUST be named its number in the row, renumbered whenever the row
  changes. `rename_workspace` MUST trim the name; an empty name removes it; a name that parses
  as an unsigned integer after trimming MUST be refused (`N is a number; numbers name the
  workspaces without a name`), and so MUST a name another workspace has (`A workspace is
  already called N`).
- **R5.** Making a buffer current through any path (`Editor::show`) MUST: make its workspace
  current and the focused frame's (R49), put the workspace first in the workspaces'
  most-recently-used order, make the buffer the workspace's current buffer and first in its
  buffer order, show it in the workspace's selected window and give that window its point, and
  make that buffer's undo tree the active one (`spec/core/transactions.md` R14).
- **R6.** `switch_to_buffer(b)` MUST fail with `minibuffer-active` while a prompt is open and
  for the minibuffer; otherwise it MUST show `b` in the current workspace if the workspace may
  show it, else in `b`'s own workspace (making that workspace current).
- **R7.** An `invoke`'s buffer and point MUST be the selected window's buffer and point.
- **R8.** Switching workspaces, stepping, creating by command, moving buffers, making frames
  and changing frames MUST fail with `minibuffer-active` while a prompt is open, the prompt
  staying open (messages `Cannot switch workspaces while the minibuffer is active`, `Cannot
  make a frame while the minibuffer is active`, `Cannot change frames while the minibuffer is
  active`).
- **R9.** `create_workspace(i)` MUST insert a workspace with a new empty `*scratch*` at place
  `min(i, len)` without making it current. Showing another buffer owned by that workspace
  retires the starter once its last view is replaced, provided it is still empty, has
  its original name, and has no undo history. An explicitly created scratch buffer is kept.
- **R10.** `workspace-new` / `workspace-new-left` MUST insert a workspace after / before the
  current one and make it current.
- **R11.** `workspace-rename` MUST rename the current workspace (R4) and say `Workspace NAME`;
  the prompt's initial input is the current name if it was given one, else empty.
- **R12.** `workspace-right` / `workspace-left` with count n (default 1) MUST go n places
  right / left among the workspaces no other frame shows, in row order, wrapping around the
  ends (past the last is the first) and without creating; with fewer than two such
  workspaces nothing changes and the echo area says `No workspace to the right; workspace-new
  makes one` (left: `…; workspace-new-left makes one`).
- **R13.** `workspace-next` / `workspace-previous` MUST step by the count (default 1) among
  the workspaces no other frame shows, wrapping. With fewer than two such workspaces nothing
  changes and the echo area says `No other workspace` (one frame) or `No other workspace that
  no other frame shows`.
- **R14.** `workspace-select` MUST go to the workspace numbered by the prefix argument, else by
  the digit key that ran it, counting every workspace of the row; none: `bad-input`
  `workspace-select needs a workspace number`; out of range: `workspace-error` `No workspace
  N`. Going to a workspace another frame shows MUST focus that frame (R49).
- **R14a.** `workspace-switch` MUST list every workspace (others most recently used first,
  then the current one) and go to the one chosen, with R49's frame rule; given a name argument
  that no workspace has: `bad-input` `No workspace named NAME`.
- **R15.** `workspace-move-left/-right` MUST move the current workspace by the count, clamped
  at the ends, and say `Workspace P of N` (P its new number).
- **R16.** `close_workspace` MUST remove the workspace and its buffers (not undoable) and fail
  with `Cannot close the only workspace` for the last. If it was current, the most recently
  used workspace that no other frame shows becomes current (a new one if none). A frame that
  showed a removed workspace MUST show the most recently used workspace no frame shows, or a
  new one. `workspace-close` MUST first ask `Workspace NAME has 1 buffer with unsaved changes;
  close anyway?` (or `has N buffers …`) when the workspace has file buffers with unsaved
  changes and is not the only one; yes runs `workspace-close-discard-changes` with its id.
- **R17.** `move_buffer_to_workspace(b, to)` MUST reparent `b` under `to`, drop it from `to`'s
  guests, give the workspace it left another current buffer (its most recently used own buffer,
  else a new `*scratch*`), make every window there that showed `b` show another, make `b` the
  current buffer of `to` shown in `to`'s selected window, and keep the current workspace
  current. It MUST fail for a buffer of no workspace (`This buffer belongs to no workspace and
  cannot be moved`) and when `to` is its workspace (`The buffer is in workspace N already`).
  `workspace-move-buffer` with a name no workspace has MUST make a workspace of that name at
  the end of the row; it says `Moved B to workspace W`.
- **R18.** `switch-to-buffer-any-workspace` MUST offer every buffer as `WORKSPACE/BUFFER` and
  go there; with a prefix argument a buffer of another workspace is first moved here (R17),
  saying `Brought B here`.
- **R19.** `previous-buffer` (Emacs's `switch-to-prev-buffer`) in the selected window `w`,
  showing `old`, MUST show the pick (Terms) from: `w`'s previous buffers, most recent first;
  then the workspace's buffers in most-recently-used order reversed (least recent first),
  without names that start with a space; then `w`'s next buffers, oldest first, that are also
  among its previous buffers. The first two leave out `w`'s next buffers. Every candidate MUST
  be a buffer that exists, is not `old` and that the workspace may show (R3). Afterwards `w`'s
  next buffers MUST be `old` followed by the earlier ones without the buffer shown.
  `next-buffer` (`switch-to-next-buffer`) MUST show the pick from: `w`'s next buffers, latest
  first; then the workspace's buffers in most-recently-used order that are not among `w`'s
  previous buffers, without names that start with a space; then `w`'s previous buffers, oldest
  first; afterwards `w`'s next buffers MUST be the earlier ones without the buffer shown. A
  count `n` MUST repeat the step `|n|` times, at most 100, a negative count stepping the other
  way; each says the name of the buffer shown, and with no candidate nothing changes and the
  message is `No next buffer` / `No previous buffer`. Both MUST fail with
  `minibuffer-active` (`Cannot switch buffers while the minibuffer is active`) while a prompt
  is open.
- **R87.** Passing over (R19, R39, R45) MUST apply only to those choices. Every choice a user
  makes by name or from a list (`switch-to-buffer` and its pickers, `:b`, `SPC b l`, the
  buffer list, recent files, bookmarks, `find-file` of a visiting file, `switch_to_buffer`)
  MUST offer and show a buffer another window shows.
- **R19a.** Killing a workspace's last buffer MUST leave a new empty `*scratch*` in it.

### Splits

- **R20.** The layout MUST keep: every split has at least two children; weights are positive
  and sum to 1 (within 1e-9); no split is the direct child of a split along the same axis
  (merged upward); the leaves cover the unit square exactly (the last child of a split ends at
  the split's end whatever the rounding).
- **R21.** No window MUST be made smaller than 0.04 of the window area along the split's axis
  by a split, a resize or a balance, the windows inside a split that is resized or balanced as
  a whole included, at any depth; a window already smaller MUST NOT be made smaller still
  (WIN-0024). `split_window` of a window whose extent along the axis is below 0.08 MUST fail
  with `window-error` `Window too small for splitting`.
- **R22.** `split_window(w, side, share)` MUST add a new window on `side` of `w` showing `w`'s
  buffer at `w`'s point and start, taking `share` (default 0.5, clamped to
  `[0.04/e, 1 − 0.04/e]`, e being `w`'s extent) of `w`'s space; if `w`'s parent splits along
  the same axis the new window becomes its sibling there. It MUST NOT select the new window,
  and MUST forget every reported size in the workspace.
- **R23.** `C-x 2` / `C-x 3` MUST split without selecting or balancing; a count is the height in
  lines / width in columns of the window that stays. `evil-window-split` / `-vsplit` MUST split
  below / right and select the new window; a count is the new window's lines / columns;
  without one the split holding the new window is balanced. `evil-window-new` MUST do
  `evil-window-split` and show a new buffer `*new*` there.
- **R24.** `delete_window(w)` MUST give `w`'s weight to the sibling before it (the one after
  when `w` was first) and fail with `The only window here cannot be deleted` for
  a workspace's only window. If `w` was selected, the most recently selected remaining window
  MUST be selected. `evil-window-delete` additionally balances the split `w` was in.
  `evil-quit` (`:q`) MUST delete the window, or with one window quit (with `!`, without
  asking): it MUST ask first even if nothing would be lost, `Quit edom? (y or n) `, and a yes
  runs `save-buffers-kill-terminal`; if something would be lost that command's own question
  (`spec/core/files.md#R28`) is the only one.
- **R25.** `delete_other_windows(w)` MUST leave `w` as the only window, selected.
- **R26.** Rotating MUST move each window to the next (`-downwards`) or previous place in
  cyclic order, places keeping their sizes and the selected window staying selected.
  `move_window_to_edge` MUST give the window one whole side, the rest keeping its arrangement,
  and then balance every split; an only window is left alone.
- **R27.** `balance_windows` MUST give the children of every split equal weights, except that
  a child whose windows need more than an equal share to keep 0.04 each along the split's
  axis (with its own splits balanced too) MUST get what they need, the others sharing the rest
  equally; when the needs exceed the split, the shares are in proportion to them (R21).
- **R28.** Resizing by n lines or columns MUST change the window's share by n times one line's
  (column's) share of the window, taking space from the siblings after it first, then those
  before, each sibling shrinking as a whole (its inner shares kept) only until its smallest
  window is 0.04 along the axis (R21); the window's own branch shrinks under the same bound,
  giving the space to the next sibling (or the previous for the last). A window spanning the
  window area along the axis MUST fail with `The window is as wide as the window area` /
  `… as high as …`. `evil-window-set-height/-width` without a count MUST grow as far as
  possible.
- **R29.** `set_window_edge(w, axis, p, min)` MUST move the border after `w` in the innermost
  split along `axis` where something follows `w`, to `p` clamped so that no window on either
  side gets smaller than `max(min, 0.04)` unless it already was; only the two children beside
  the border change weight, each keeping its inner shares. With no such border it MUST fail
  with `The window's right edge is the edge of the window area` (columns) or `… bottom edge …`
  (rows). `balance_window_edge` MUST give the children of that split equal weights, each
  keeping its inner shares, but no child less than keeps its smallest window at 0.04 (R27's
  rule). While a
  drag is on (`set_window_drag(true)`), edge moves MUST NOT be recorded one by one; ending it
  records once.
- **R30.** `other-window` MUST select the window n places on in cyclic order (negative: back),
  wrapping. `evil-window-next` / `-prev` without a count MUST do the same by ±1; with count c
  they MUST select the window at index `min(c, count) − 1` (R59). `-top-left` / `-bottom-right`
  select the first / last in cyclic order; `evil-window-mru` the most recently selected other
  window, or fail with `No other window`.
- **R31.** Window commands that select another window or change the splits MUST fail with
  `minibuffer-active` (`Cannot split a window while the minibuffer is active`, `select another
  window`, `delete a window`, `delete windows`, `move windows`, `change the window
  configuration`) while a prompt is open; `resize_window`, `balance_windows`,
  `set_window_edge` and `balance_window_edge` MUST be allowed (R60).

### Moving by geometry

- **R32.** `window_in_direction(w, d)` MUST walk from `w` up to the innermost split along
  `d`'s axis in which `w`'s branch is not last (right, down) or first (left, up), take the
  neighbouring child, and descend: across a split along the same axis to its first (moving
  right/down) or last (left/up) child, across a split along the other axis to the child whose
  extent covers the reference coordinate (the last child if none does). It MUST return `None`
  at the window area's edge.
- **R33.** The reference coordinate MUST be, moving sideways, `rect.y + rect.height ·
  (row + 0.5) / lines`, where row = (line of point − first line shown), clamped to
  `lines − 1`; moving up or down, `rect.x + rect.width · (col + 0.5) / columns`, where col =
  characters from the start of point's line, clamped to `columns − 1`.
- **R34.** `windmove-*` and `evil-window-<dir>` with count n MUST repeat the move n times; when
  no window lies that way in the frame, the move MUST go to another frame (R54); with neither,
  it MUST fail with `window-error` `No window DIR from selected window` (`DIR` one of `left`,
  `down`, `up`, `right`), keeping the moves already made.
- **R35.** `windmove-swap-states-*` MUST swap the selected window's place with the window that
  way in the same workspace (never across frames), the selection moving with the content;
  with none, the R34 error.

### Points and starts

- **R36.** Each window MUST have its own point. The point owner's point is the buffer's point;
  every other window keeps its point as a mark that edits move like a marker that does not
  advance on insertion at it. Selecting a window MUST park the old owner's point in its mark
  and set the buffer's point to the selected window's mark.
- **R37.** A window newly showing a buffer MUST take the buffer's current point, and as start
  the start of the line of the start it had when it last showed that buffer (0 if never).
- **R38.** "Another window" MUST be the least recently selected other window of the workspace,
  or, with one window, a new window split below (or to the right when the window has fewer
  than 80 lines and at least 160 columns). `find-file-other-window` and
  `switch-to-buffer-other-window` MUST select it and act there; on failure (no prompt open)
  the old window is selected again and a window made for it is deleted.
- **R39.** `quit_window` MUST delete the window if it was made to show help and is not the
  only one; otherwise show the pick (Terms) from the window's previous buffers, most recent
  first, then the workspace's buffers in most-recently-used order without names that start
  with a space, then its next buffers that are among its previous ones, oldest first (each
  existing, not the buffer shown, one the workspace may show), and take the buffer it left out
  of both its lists; with no candidate nothing changes. The buffer stays.
- **R40.** After every outermost command and every batch at depth 0
  (`windows_after_command`), for each window of the current workspace on a buffer of lines
  (not a rendered page), the start MUST be set to the start of the first line shown: the stored
  start's line, moved the least so that point's line is among the window's `lines` lines (in
  `visual-line-mode`, by screen rows). Rendered pages and terminals shown as their buffer keep
  the start the host reports.
- **R40a.** `scroll_window_lines(w, n)` on a buffer of lines MUST move the first line by n,
  clamped to `[0, rows − 1]`, and move point only as far as needed to stay among the lines
  shown, keeping its column; for a rendered page the request MUST be queued for
  `take_window_scrolls`, which returns and clears the non-zero totals per window.
- **R40b.** The text lines and columns of a window MUST be what `set_window_size` last reported
  since the layout last changed (each at least 1), else `max(1, round(area · share))` of the
  frame area showing its workspace (the focused frame's for a workspace no frame shows), which
  starts at 24 × 80. Every layout change MUST forget reported sizes. A report MUST also set the
  frame's area to `round(lines / height)` × `round(columns / width)`.
- **R40c.** `window_layout_revision` MUST change when any workspace's splits, shares, selected
  window or a window's buffer change, and MUST NOT change for point moves or scrolling.

### Window-configuration history

- **R41.** Layout changes MUST NOT be transactions and `undo` MUST NOT touch them.
- **R42.** After each command, if the current workspace's layout or the (id, buffer) of its
  windows differ from what they were after the last recorded command, the earlier
  configuration MUST be pushed (at most 200, oldest dropped) and the redo list cleared.
  Selection and point alone MUST NOT be a step. Nothing is recorded during a preview or a drag.
- **R43.** `winner-undo` / `winner-redo` MUST restore the previous / next configuration:
  deleted windows come back with their ids, a window still there on the same buffer keeps its
  point and start, others get the saved ones; windows whose buffer is gone are left out, and a
  configuration with none left is skipped. With nothing left they MUST fail with `window-error`
  `No earlier window configuration` / `No later window configuration`.
- **R44.** Each workspace MUST have its own history.

### Buffers that go, native views

- **R45.** When a buffer is removed, every window in any workspace that showed it MUST show
  the pick (Terms) from R39's candidates for that window, the removed buffers left out (Emacs's
  `replace-buffer-in-windows`), each workspace's selected window first and its pick becoming
  the workspace's current buffer, then its other windows in creation order, each seeing what
  the earlier ones now show; with no candidate a window shows its workspace's current buffer
  (R19a's `*scratch*` when none is left). No window is deleted. The buffer MUST leave every
  guest list and every window's lists.
- **R46.** With a web host, after every outermost command and every `switch_to_buffer`, a
  buffer shown in a native view (web page, PDF) MUST be shown by at most one window of the
  current workspace: the selected window if it is one, else the most recently selected; every
  other shows the most recently used buffer no window shows, else the most recent one not in a
  native view. Without a web host nothing changes.

### Frames

- **R47.** No workspace MUST be shown by two frames; the focused frame MUST show the current
  workspace.
- **R48.** Each frame MUST have its own window-area size; a new frame takes the size of the
  frame it was made from, else 24 × 80.
- **R49.** When a workspace becomes current, the frame showing it MUST become focused (most
  recent) and a focus request MUST be raised for the host (`take_frame_focus`); a workspace no
  frame shows MUST be shown in the focused frame instead of its workspace.
- **R50.** `focus_frame(f)` (the host: an OS window became key) MUST make `f` focused, its
  workspace current, and run `focus-in-hook` and an immediate auto-revert look; it MUST fail
  with `frame-error` `no frame F` for an unknown frame and with `minibuffer-active` while a
  prompt is open (unless `f` is focused already).
- **R51.** `make_frame_showing(b)` MUST insert a new workspace after the current one, a frame
  showing it with the screen place of the focused frame moved 30 points right and down (none if
  that is unknown), focus it and raise a focus request; `b` MUST become a guest of the new
  workspace and be shown there with its own point, unless `b` belongs to a workspace and is
  shown in a native view, in which case it MUST be moved there (R17) and the new `*scratch*`
  removed.
- **R52.** `other_frame(n)` MUST focus the frame n places on in creation order, wrapping, and
  raise a focus request; with one frame nothing happens.
- **R53.** `delete_frame(f)` MUST remove the frame, keep its workspace in the row shown by no
  frame, and, if `f` was focused, abort an open prompt and focus the most recently focused
  remaining frame. The only frame MUST NOT be deleted (`Cannot close the only frame`);
  `delete-frame` then quits, asking first as `evil-quit` does from the last window (R24).
- **R54.** Moving out of a frame in direction d MUST choose, among frames whose place is known
  and whose near edge lies beyond the middle of this frame that way (strictly), the one that
  minimises (not level with the cursor, gap, distance off level), where level means the
  cursor's screen coordinate along the other axis falls within the frame's extent and the gap
  is the distance between facing edges (at least 0). The cursor's screen coordinate is R33's
  reference mapped onto this frame's place. In the chosen frame the window MUST be the one
  reached entering its layout from the near edge at that coordinate (clamped to `[0, 0.999999]`
  of its extent). A frame whose own place is unknown MUST NOT be left this way.
- **R55.** `find-file-other-frame` MUST show a file already visited in a new frame (R51);
  otherwise make a frame and run `find-file` there. `switch-to-buffer-other-frame` MUST make a
  frame showing the named buffer.

### What is saved

- **R56.** The session MUST keep, per workspace: its windows' layout with each split's weights
  as whole millionths summing to 1,000,000 (each at least 1, the last taking the rest), the
  selected window as its index in cyclic order, and per window its buffer (index among the
  workspace's saved buffers, guests after them), point and the start of its start's line; and
  the guests. It MUST keep the frames: for each, the place in the row of the workspace it shows
  and its screen place. Format: `spec/core/session.md`.
- **R57.** Not kept: window ids, reported sizes, frame sizes, the previous-buffer lists, the
  window-configuration history, focus requests, the drag state.
- **R58.** Restoring MUST rebuild each layout (a split with one child becomes that child, with
  none a window on the workspace's first restored buffer; weights `max(share,1)/10⁶`,
  normalised), clamp points and starts to the buffer, show the workspace's first restored
  buffer (or a new `*scratch*`) in a window whose buffer did not come back, select index
  `min(selected, windows − 1)`, and make the frame that showed the current workspace the
  focused one with id unchanged; a frame whose workspace is gone or already shown shows one
  no frame shows, or a new one; a session without frames comes back in one frame.

### Settled since

- **R59.** `evil-window-next` and `evil-window-prev` with a count c larger than the number of
  windows MUST select the last window in cyclic order, as evil's `(min count (length
  (window-list)))` does; they never wrap with a count.
- **R60.** Changing sizes MUST be allowed under a prompt whatever asks (WIN-0008): the mouse's
  `set_window_edge` (`move-window-edge`) and `balance_window_edge` as well as `resize_window`
  and `balance_windows`. Only changes of the splits and of the selection are refused (R31).
- **R61.** `scroll_window_lines` (the wheel's lines) MUST hand the request of a window that
  shows a rendered page or a terminal shown as its buffer to `take_window_scrolls`, as
  `request_scroll` does (R40a); it scrolls every other buffer itself.
- **R62.** The reference coordinate of R33 MUST be counted in logical lines and characters,
  also in `visual-line-mode` and with wide characters: it is an estimate (WIN-0007), good to
  the row of the line's start; moving sideways from a wrapped line's later rows may pick the
  window level with its first row.
- **R63.** A frame's `ScreenRect` MUST hold the corner of its OS window (title bar included)
  and the size of its drawing area, as the host restores frames by them; R54 maps the unit
  square onto `[y, y + height]` of every frame alike, so all frames are shifted by the same
  title bar and their order, levels and gaps are as on the screen.
- **R64.** `window_layout_revision` MUST NOT change on a workspace switch alone (no window,
  split or buffer of any workspace changed); a front end keys its layout on the current
  workspace as well (WIN-0016).
- **R65.** The core MUST bind no key to the commands that move between windows and
  workspaces by direction (`M-h/j/k/l`, `s-h/j/k/l/H/L`, and their `windmove-` and
  `workspace-` commands): they come from the owner's configuration (decision 0035;
  `tests/example-config` binds them for the tests, which is why tests named after `M-h` or
  `s-L` use them).

### Hardening (2026-11-21)

Bounds and units:

- **R66.** Shares are `f64` fractions of the unit square; saved weights are `u32` millionths
  (R56). A restored layout MUST satisfy R20 and R21: after restoring, every window MUST be at
  least 0.04 of the window area along each split's axis, less 1e-4 for what saving shares as
  millionths loses (a window made exactly 0.04 wide comes back unchanged). A child's need
  along a split's axis is the least extent at which all its windows have 0.04 there: 0.04 for
  a window, the sum of its children's needs for a split along the same axis, the largest for
  one across it. A split MUST keep its children from the first while their needs fit in its
  extent `E` (within 1e-4), the selected window's branch always among them (later kept
  children give way to it); the windows dropped are not made. A split with a kept child under
  its need MUST be given R27's shares (equal where those fit), so that every window inside
  keeps 0.04. Since R21 holds for every live change, a layout the owner made restores as it
  was; one from a session saved before WIN-0024 with a window under 0.04 is re-shared, none
  of its windows dropped while the area holds them.
- **R67.** By R21 a workspace holds at most 25 windows along one axis and at most 625 in all;
  every path that makes windows (split, `winner-undo`, restore) MUST keep that bound.
- **R68.** A restored layout is nested at most as deep as the session reader allows (128
  lists, `protocol/src/sexp.rs` `MAX_DEPTH`); a deeper session file is unreadable
  (`spec/core/session.md`), not half restored.
- **R69.** A restore MUST make at most one frame per restored workspace: a saved frame whose
  workspace index is out of range or already shown, when no restored workspace is free, MUST
  be dropped, not given a new workspace (revises R58's "or a new one" for restore; the planted
  session of 10,000 frames otherwise opens 10,000 OS windows and makes as many workspaces).
- **R70.** A saved frame's `rect` MUST be four integers with `x`, `y` in `i32` and `width`,
  `height` in `u32`; anything else reads as no place (R54 then does not leave that frame). A
  width or height of 0 MUST count as 1 in R54's arithmetic. The cascade of R51 MUST saturate
  at `i32::MAX`.
- **R71.** Counts are the prefix argument, an `i64`. Every count arithmetic (`other-window`,
  `other-frame`, `next-buffer`, `workspace-next`, `workspace-move-*`, resizes) MUST saturate,
  never overflow or panic; a count of `i64::MIN` or `i64::MAX` gives the same result as the
  largest count that changes anything.
- **R72.** Repeated moves (`windmove-*`, `evil-window-<dir>` with count n) MUST stop at the
  first move that fails (R34); a count of any size costs at most windows + frames moves.
- **R73.** The window area a report implies (R40b's `round(lines / height)` ×
  `round(columns / width)`) MUST be capped at 10,000 lines and 10,000 columns, and so MUST
  every estimated size derived from it, so that a report from a tiny window (a share near
  0.04, or a restored one below it) cannot give other windows, and the terminals fitted to
  them, sizes of millions of rows.

Errors and state:

- **R74.** Restoring windows MUST NOT panic for any layout the session reader accepts: a
  window's buffer index out of range, a buffer that did not come back, a split with zero or
  one child, `selected` out of range, points and starts past the text (R58). The bug class:
  a session that panicked at restore made every start fail (FILES-0017).
- **R75.** A window's saved buffer index MUST name the workspace's saved buffer at that index
  even when an earlier saved buffer did not come back (an unknown kind, a missing file): the
  restored list keeps a hole for each, not a shorter list (d0571e4d, 3fd3fac4).
- **R76.** Every window command that fails MUST leave the layout, the selection, every
  window's point and start, the frames and the window-configuration history as they were,
  except R34's moves already made and R38's take-back.
- **R77.** After a revert from disk (`spec/core/files.md`), every window on the buffer MUST
  keep its point and first line on the same text where that text is still there, else on the
  same line and column clamped to the buffer (auto-revert, FILES-0016).

Ordering and time:

- **R78.** `windows_after_command` (R40, R42, R46) runs once after the outermost command or
  depth-0 batch, never inside a Lisp invoke or a nested command; a Lisp batch at depth > 0
  sees no window change.
- **R79.** The work after each command (R40, R42, R46) MUST be linear in the current
  workspace's windows and independent of the buffers' lengths beyond `O(log n)` line lookups
  per window.

Principals (threat model: guarded package, remote control, planted session):

- **R80.** No window, workspace or frame command is in `EDITS_ONLY` (`core/src/principal.rs`):
  a guarded package, its hook or timer, and remote control without the owner's yes or a
  command grant MUST be refused every command of §3 (`effect-denied`), at every depth;
  `find-file-other-window` and `find-file-other-frame` also need a file grant for the path
  (`spec/security/principals.md`). The protocol names no window (WIN-0009), so the Lisp
  runtime changes windows only through those commands.
- **R81.** A session file planted by another local process of the same user, or left by an
  older edom, MUST NOT through its window data make more windows than R67, more frames than
  R69, sizes past R73, or a panic (R74); window data that breaks these is clamped or dropped,
  and the rest of the session still comes back.

### Hardening, second pass (2026-11-21)

- **R82.** `winner-undo` and `winner-redo` MUST keep R3: a saved window whose buffer still
  exists but now belongs to another workspace (moved there since, R17) MUST come back with
  that buffer made a guest of the workspace (`add_workspace_guest`), as R51 makes one; it is
  not R43's "gone". The same holds for every path that sets a window's buffer from a list
  kept across commands (winner's configurations, a window's previous buffers, R32).
- **R83.** Showing or selecting a window is not, by itself, the owner taking a held buffer
  (`spec/platform/remote-control.md` R98): only the owner's outermost command, with the held
  buffer then current, ends its hold (R98.2 there). A window that remote control's `open`
  shows a held buffer in leaves it held; the owner's next command in that window ends it.

### Hardening, third pass (2026-11-22)

Frames and an open prompt:

- **R84.** *A key reaches a prompt only from the frame that shows it.* While a prompt is open,
  focusing another frame fails (R8), so the core's focused frame stays the prompt's. A key
  typed into the OS window of any other frame (the owner clicked it, or it is on another
  Space or display, where the prompt cannot be seen) MUST NOT be read as input to the prompt:
  the host MUST bring the prompt's frame forward (and to its Space) and drop that key, saying
  `A prompt is open in another frame` in the frame it was typed in. Otherwise text typed
  into the window the owner looks at answers a question they have not seen: a `y` or `RET`
  meant for a buffer answers `Save anyway?`, a package's `yes-or-no-p`, or picks the first
  candidate. (D6.)
- **R85.** *Frames are bounded where they are made.* `make-frame` and the commands that make a
  frame (`*-other-frame`, `edom-shell --new-frame`)
  MUST refuse a frame past 32, as a restore keeps at most 32 (`spec/core/session.md#R45`),
  with `frame-error` `At most 32 frames`; each frame is an OS window, a GPU surface and a
  workspace. A new frame's cascaded place (`FRAME_CASCADE`) MUST be brought onto a screen as
  a restored one is (R63, `onto_screen`), so that the 30th frame is not made off every
  screen where it cannot be seen. (D7.)

### Fitting a window to its buffer (2026-11-25, AGDA-0024)

- **R86.** `window_split_axis(w)` MUST be the axis of the split `w` is a child of, and `None`
  for a workspace's only window. `fit_window_to_buffer(w, axis, min, max)` (Emacs's
  `fit-window-to-buffer`) MUST resize `w` along `axis` as R28 does to N lines or columns,
  N being, for `Rows`, the buffer's lines (a final newline starts none), and for `Columns`
  its widest line's characters plus one, of its first 10,000 lines; N is clamped to
  `[max(min, 1), max(max, min)]`. It MUST return the window's lines or columns after, and
  fail as R28 does when the window spans the window area along `axis`. The command fits the
  selected window along `window_split_axis`, between 1 and the whole window area, and fails
  with `The window fills the window area` for an only window.
- **R89.** `workspace-next-buffer` and `workspace-previous-buffer` MUST show in the selected
  window the buffer N places after (before) the current one among the current workspace's
  buffers in `buffer_cycle_in` order (the order `next-buffer`'s list shows, creation
  order), wrapping, N the prefix argument or 1; a current buffer not among them counts as
  just before the first (after the last). With fewer than two they say `No other buffer`.
- **R88.** `toggle-frame-fullscreen` (Emacs's name and `<f11>`, macOS's `C-s-f`) MUST ask
  the front end (`Requests::fullscreen`) to take the focused frame into the system's full
  screen, a Space of its own, or out of it when it is there; a front end without windows
  ignores it.

## 5. State and persistence

In memory, per workspace (`Workspace`): id, `named`, `current`, `recent`, `guests`, and
`Windows` (layout, windows in creation order, selected id, selection order most recent first,
`Winner` with `last`, `undo` ≤ 200, `redo`). Editor-wide (`WindowState`): next window id, point
owners by buffer, layout revision, queued page scrolls, `peeking`, `dragging`; the workspaces'
most-recently-used order; `Frames`: frames in creation order, focused id, focus order, next
id, pending focus request.

Written to disk only through the session (R56, R57; grammar in `spec/core/session.md`). An
unreadable session is `spec/core/session.md`'s; a readable one with bad window data falls back
by R58.

## 6. Errors

| Kind | Message | When |
|---|---|---|
| `window-error` | `no window N` | An unknown window id. |
| `window-error` | `Window too small for splitting` | R21. |
| `window-error` | `The only window here cannot be deleted` | R24. |
| `window-error` | `No window DIR from selected window` | R34, R35. |
| `window-error` | `The window is as wide as the window area` / `… as high as …` | R28. |
| `window-error` | `A size change must be a number` | `resize_window` with a non-finite delta. |
| `window-error` | `The window fills the window area` | `fit-window-to-buffer` in a workspace's only window (R86). |
| `window-error` | `The window's right edge is the edge of the window area` / `… bottom edge …` | R29. |
| `window-error` | `The windows are in different workspaces` | `swap_windows`. |
| `window-error` | `No earlier window configuration` / `No later window configuration` | R43. |
| `window-error` | `No other window` | `evil-window-mru`. |
| `window-error` | `Buffer B cannot be shown in a window of this workspace` | `set_window_buffer` with a buffer R3 forbids. |
| `minibuffer-active` | `Cannot … while the minibuffer is active` | R8, R31, R6. |
| `workspace-error` | `no workspace N`, `No workspace N`, `Cannot close the only workspace`, R4's and R17's messages | as stated. |
| `frame-error` | `no frame N`, `Cannot close the only frame` | R50, R53. |
| `bad-input` | `No buffer named N`, `No workspace named N`, `C takes a string, not V`, `C takes a window, columns or rows, and K numbers at most`, `move-window-edge needs a place`, `workspace-select needs a workspace number`, `A workspace needs a name` | command arguments. |
| (echo area) | R12, R13, R15, R19 messages | not errors. |

## 7. Security

Window, workspace and frame commands act as the editor; none touches files except
`find-file-other-window` and `find-file-other-frame` (external, through `find-file`). The
host is trusted for frame screen places and window sizes; sizes are clamped to at least 1 and
weights stay positive. `delete-frame` of the last frame and `evil-quit` of the last window are
external because they quit. Untrusted session text reaching R58 is bounded by index clamping.

By attacker (`docs/threat-model.md`):

- **A guarded package, its hook or timer**: runs no command of this part (R80); it sees the
  selected window's buffer and point only through its invoke (R7).
- **The remote-control client**: the same, unless the owner says yes to the request or grants
  the command; then the command runs as the owner's would, held to R71's and R72's bounds.
- **Another local process of the same user** (out of scope, narrowed where cheap): a planted
  `session.sexp` reaches R58; R66 to R70, R73 to R75 and R81 bound what its window and frame
  data can do.
- **A web page or a malicious file** reaches no window state; a page's buffer is held to one
  window by R46.

## 8. Performance

- A keystroke in a workspace with one window MUST cost no layout walk in `settle_scroll` (the
  one-window case uses the unit square directly) and one configuration comparison. Not
  measured in time (WIN-0012).
- Per keystroke with four windows, the engine's counts are in WIN-0014
  (`engine/src/view/tests/windows.rs::a_keystroke_in_one_of_four_windows_touches_only_what_it_changes`);
  no time bench of a split layout exists.
- Geometry (rectangles, neighbours) is O(windows) per query on the unit square. Unchecked.

## 9. Conformance

| Rule | Test |
|---|---|
| R1 | `core/tests/windows.rs::a_new_editor_has_one_window_that_shows_the_current_buffer`, `core/tests/workspaces.rs::a_new_editor_has_one_workspace_holding_the_first_buffer`, `core/tests/frames.rs::a_new_editor_has_one_frame_showing_the_current_workspace` |
| R2, R3, R20, R36, R47 | invariants checked after random steps: `core/tests/windows.rs::windows_stay_consistent`, `core/tests/workspaces.rs::buffers_partition_the_history` (with `check_window_invariants`) |
| R2 (minibuffer) | `core/tests/workspaces.rs::the_minibuffer_stays_under_the_root_and_belongs_to_no_workspace` |
| R4, R11, R14a | edom-marginalia's workspaces_are_renamed_and_switched_to_by_name |
| R5 | `core/tests/workspaces.rs::each_workspace_has_its_own_current_buffer_and_buffer_order`, `core/tests/windows.rs::each_workspace_has_its_own_windows_and_gets_them_back` |
| R6 | `core/tests/workspaces.rs::find_file_goes_to_the_workspace_where_the_file_is_open`, `core/tests/workspaces.rs::buffer_commands_act_on_the_current_workspace` |
| R7 | `core/tests/windows.rs::a_lisp_invocation_names_the_selected_windows_buffer_and_point` |
| R8 | `core/tests/workspaces.rs::workspaces_cannot_be_switched_while_a_prompt_is_open` |
| R9, R10 | `core/tests/workspaces.rs::workspace_new_goes_to_the_right_of_the_current_one`, `core/tests/workspaces.rs::cmd_shift_l_and_h_make_workspaces_and_cmd_l_and_h_step_through_the_row`, `core/tests/workspaces.rs::starter_scratch_survives_a_restore_and_a_split_until_its_last_view_is_replaced` |
| R12 | `core/tests/workspaces.rs::the_row_wraps_and_nothing_is_made_by_moving`, `core/tests/workspaces.rs::counts_step_several_places_or_not_at_all`, `core/tests/frames.rs::cycling_passes_over_the_workspaces_other_frames_show` |
| R13, R14 | `core/tests/workspaces.rs::next_previous_and_select_use_the_order_of_the_row`, `core/tests/frames.rs::cycling_with_no_workspace_free_says_so` |
| R14a (frames) | `core/tests/frames.rs::the_picker_focuses_the_frame_that_shows_a_workspace` |
| R15 | `core/tests/workspaces.rs::a_workspace_moves_along_the_row` |
| R16 | `core/tests/workspaces.rs::closing_a_workspace_removes_its_buffers_and_goes_to_the_last_used_one`, `core/tests/workspaces.rs::closing_a_workspace_with_unsaved_file_buffers_asks_first`, `core/tests/workspaces.rs::removing_the_current_workspaces_node_keeps_the_editor_in_a_workspace`, `core/tests/frames.rs::closing_a_workspace_another_frame_shows_gives_that_frame_another` |
| R17 | `core/tests/workspaces.rs::a_buffer_moves_to_another_workspace_and_the_window_shows_the_next`, `core/tests/workspaces.rs::moving_to_a_new_name_makes_the_workspace_and_a_last_buffer_leaves_a_scratch`, `core/tests/frames.rs::a_guest_moved_to_its_workspace_is_its_own` |
| R18 | `core/tests/workspaces.rs::a_buffer_of_any_workspace_is_reached_with_its_workspace_name`, `core/tests/workspaces.rs::a_prefix_brings_a_buffer_of_another_workspace_here` |
| R19 | `core/tests/workspaces.rs::cmd_j_and_k_cycle_through_the_workspaces_buffers`, `core/tests/buffer_switching.rs::cmd_j_and_k_pass_over_the_buffer_the_other_window_shows`, `core/tests/buffer_switching.rs::next_buffer_then_previous_buffer_comes_back`, `core/tests/buffer_switching.rs::previous_buffer_goes_back_through_what_this_window_showed`, `core/tests/buffer_switching.rs::with_too_few_buffers_cycling_falls_back_to_one_another_window_shows`, `core/tests/buffer_switching.rs::switch_to_prev_buffer_skip_takes_emacs_values` |
| R19a | `core/tests/workspaces.rs::killing_a_workspaces_last_buffer_leaves_a_scratch_buffer_in_it` |
| R21 | `core/tests/windows.rs::a_window_too_small_is_not_split`, `core/tests/session.rs::a_window_enlarged_in_a_small_split_survives_a_restore`, `core/src/window/layout.rs` `resizing_does_not_squeeze_the_windows_inside_a_sibling`, `balancing_keeps_windows_in_nested_splits_at_the_minimum` |
| R22, R23 | `core/tests/windows.rs::evil_splits_select_the_new_window_and_balance`, `core/tests/windows.rs::a_count_is_the_new_windows_size_and_nothing_is_balanced`, `core/tests/windows.rs::the_emacs_keys_split_without_selecting` |
| R24 | `core/tests/windows.rs::deleting_a_window_gives_its_space_away_and_selects_the_last_used_one`, `core/tests/windows.rs::evil_quit_deletes_the_window_and_quits_from_the_last` |
| R26, R35 | `core/tests/windows.rs::rotating_moves_the_windows_through_the_places`, `core/tests/windows.rs::a_window_moves_to_an_edge_and_swaps_with_a_neighbour` |
| R28 | `core/tests/windows.rs::windows_are_resized_in_lines_and_columns` |
| R29 | `core/tests/windows.rs::moving_an_edge_changes_the_two_sides_of_its_border_and_is_one_winner_step`, `core/tests/windows.rs::an_edge_keeps_every_window_at_its_minimum`, `core/tests/windows.rs::balancing_at_an_edge_balances_the_split_that_owns_it` |
| R30 | `core/tests/windows.rs::evil_moves_with_counts_cycles_and_jumps` |
| R31 | `core/tests/windows.rs::window_commands_are_refused_while_a_prompt_is_open` |
| R32, R33, R34 | `core/tests/windows.rs::meta_h_j_k_l_select_by_geometry_at_the_cursors_height`, `core/tests/windows.rs::moving_up_and_down_goes_by_the_cursors_column` |
| R36 | `core/tests/windows.rs::two_windows_on_one_buffer_have_their_own_points`, `core/tests/windows.rs::window_points_follow_edits_like_markers` (property), `core/tests/windows.rs::a_failed_batch_leaves_the_other_windows_points_alone`, `core/tests/windows.rs::undo_moves_the_selected_windows_point_and_keeps_the_others_valid`, `core/tests/frames.rs::both_frames_show_the_buffer_each_with_its_own_point` |
| R37, switching | `core/tests/windows.rs::switching_buffers_changes_the_selected_window_only` |
| R38 | `core/tests/windows.rs::other_window_commands_use_another_window_or_make_one` |
| R40 | `core/tests/windows.rs::each_window_scrolls_on_its_own_and_keeps_its_point_in_view`, `core/tests/windows.rs::evil_scrolling_moves_the_selected_windows_view_with_point`, `core/tests/windows.rs::j_and_k_scroll_only_after_crossing_the_visible_edge` |
| R40a | `core/tests/windows.rs::the_wheel_scrolls_a_window_and_drags_point_along_only_when_it_would_leave`, `core/tests/windows.rs::a_rendered_pages_scroll_requests_go_to_the_front_end_by_window` |
| R40c, layout views | `core/tests/windows.rs::the_layout_is_a_tree_of_splits_with_shares_and_views` |
| R59 | `core/tests/windows.rs::evil_moves_with_counts_cycles_and_jumps` |
| R60 | `core/tests/windows.rs::window_commands_are_refused_while_a_prompt_is_open` |
| R61 | `core/tests/windows.rs::a_rendered_pages_scroll_requests_go_to_the_front_end_by_window` (a page; a terminal unchecked) |
| R41–R43 | `core/tests/windows.rs::winner_undo_restores_window_configurations_and_text_undo_does_not` |
| R45 | `core/tests/windows.rs::killing_a_buffer_gives_every_window_that_showed_it_another`, `core/tests/windows.rs::killing_the_buffer_under_a_prompt_fixes_every_window`, `core/tests/frames.rs::killing_a_buffer_two_frames_show_leaves_each_its_next`, `core/tests/buffer_switching.rs::killing_a_buffer_shows_one_no_other_window_shows`, `core/tests/buffer_switching.rs::killing_a_buffer_goes_back_through_the_windows_history_past_shown_buffers`, `core/tests/buffer_switching.rs::killing_one_of_two_buffers_in_two_windows_shows_the_other`, `core/tests/buffer_switching.rs::a_killed_buffer_in_two_windows_leaves_each_a_different_buffer_when_it_can` |
| R39 | `core/tests/buffer_switching.rs::quit_window_passes_over_a_buffer_another_window_shows` |
| R87 | `core/tests/buffer_switching.rs::the_choices_made_by_hand_still_reach_a_buffer_another_window_shows` (`SPC b b`, `C-x b`, `:b`, `switch_to_buffer`; the buffer list, recent files, bookmarks and `find-file` untested) |
| R46 | `core/tests/web.rs::a_page_is_shown_by_one_window_after_a_split_or_a_switch`, `core/tests/web.rs::without_a_host_a_rendered_page_stays_in_both_windows_of_a_split` |
| R48, R40b (frames) | `core/tests/frames.rs::each_frame_has_its_own_size` |
| R49, R50 | `core/tests/frames.rs::the_host_focusing_a_frame_makes_its_workspace_current` |
| R51 | `core/tests/frames.rs::make_frame_opens_a_new_workspace_on_the_current_buffer_and_focuses_it`, `core/tests/frames.rs::a_new_frame_opens_offset_from_the_focused_one` |
| R52, keys | `core/tests/frames.rs::the_c_x_5_keys_are_emacss_frame_commands` |
| R53 | `core/tests/frames.rs::closing_a_frame_keeps_its_workspace_in_the_list`, `core/tests/frames.rs::closing_the_last_frame_quits`, `core/tests/frames.rs::closing_a_frame_that_is_not_focused_keeps_the_keyboard_where_it_is` |
| R54 | `core/tests/frames.rs::windmove_goes_to_the_frame_that_way_at_the_window_by_its_near_edge`, `core/tests/frames.rs::windmove_does_not_cross_to_a_frame_whose_place_is_unknown`, `core/tests/frames.rs::windmove_picks_the_nearest_frame_that_way_level_with_the_cursor` |
| R55 | `core/tests/frames.rs::switch_to_buffer_and_find_file_other_frame_show_it_in_a_new_frame` |
| R56, R58 | `core/tests/session.rs::a_session_comes_back_through_text`, `core/tests/session.rs::a_restored_session_is_the_session` (property), `core/tests/windows.rs::each_workspace_has_its_own_windows_and_gets_them_back`, `core/tests/frames.rs::the_session_keeps_the_frames`, `core/tests/frames.rs::a_session_without_frames_comes_back_in_one_frame`, `core/tests/frames.rs::a_restored_frame_whose_workspace_is_gone_shows_a_free_one`, `core/tests/frames.rs::the_session_keeps_a_buffer_two_frames_show` |
| evil's map | `core/tests/windows.rs::the_window_map_is_evils_with_the_owners_winner_keys`, `core/tests/windows.rs::describe_key_explains_the_window_keys` |

**No test checks:** R22's share clamp and "forget sizes"; R25 on its own (only through
`C-w o` inside the winner test); R27 except under a prompt; R39's help window; R40b's
estimate formula and the frame-area update from a report; R40c's "not for point or scroll";
R42's limit of 200 and "nothing during a preview or a drag" (drag: partly, by
`moving_an_edge_changes_the_two_sides_of_its_border_and_is_one_winner_step`); R44; R51's
removal of the new `*scratch*` when a page moves; R53's prompt abort; R57; R58's degenerate
layouts (a split with zero or one child, `selected` out of range); R14a's error for an
unknown name; R62 with wrapping; R63; R64; R65.

### New rules (2026-11-21)

| Rule | Test |
|---|---|
| R66 | `core/tests/frames.rs::restored_windows_are_each_at_least_the_smallest_share`, `core/tests/frames.rs::a_nested_split_saved_too_small_keeps_its_windows`, `core/tests/session.rs::a_window_enlarged_in_a_small_split_survives_a_restore`, `core/tests/session.rs::a_restored_session_is_the_session` (property) |
| R67 | `core/tests/frames.rs::restored_windows_are_each_at_least_the_smallest_share` (restore); splitting: `core/tests/windows.rs::a_window_too_small_is_not_split` checks R21's refusal only. |
| R68 | `protocol/src/sexp.rs::tests::rejects_excessive_nesting` (the reader; a session file past it: untested). |
| R69 | `core/tests/frames.rs::a_session_makes_at_most_one_frame_per_workspace` |
| R70 | `core/tests/frames.rs::a_new_frame_opens_offset_from_the_focused_one` (the cascade, not its saturation); the rest untested. |
| R71 | `core/tests/frames.rs::other_frame_with_a_huge_count_goes_round_without_overflowing` (`other-frame`; the other counts saturated already) |
| R72 | `core/tests/windows.rs::meta_h_j_k_l_select_by_geometry_at_the_cursors_height` (moves kept at the edge); a large count untested. |
| R73 | `core/tests/frames.rs::the_area_a_window_report_implies_is_capped` |
| R74 | `core/tests/session.rs::a_restored_session_is_the_session` (sessions edom wrote only); planted layouts untested. |
| R75 | `core/tests/session.rs::a_buffer_of_an_unknown_kind_keeps_the_indices_after_it` |
| R76 | Untested. |
| R77 | `core/tests/auto_revert.rs::another_windows_first_line_stays_on_its_text`, `core/tests/auto_revert.rs::point_keeps_its_text_or_its_line_and_column` |
| R78, R79 | Untested. |
| R80 | `core/tests/principals.rs::other_commands_are_refused_and_the_owners_run` (`split-window-below` only). |
| R81 | Untested. |

Untested new rules: 6 of 16 (R76, R78, R79, R81 wholly; R70, R74 in the parts that
matter).

Second pass (2026-11-21):

| Rule | Test |
|---|---|
| R82 | Untested (fails today: D5). |
| R83 | The hold's own tests (`spec/platform/remote-control.md` R98's row); none from the windows' side. |

Untested second-pass rules: 2 of 2.

Third pass (2026-11-22):

| Rule | Test |
|---|---|
| R84 | `shell/src/app.rs::tests::a_key_typed_in_another_frames_window_is_dropped_while_a_prompt_holds_the_keyboard` (the decision; the raise and the message in a window unchecked) |
| R85 | `core/tests/frames.rs::make_frame_stops_at_thirty_two_frames` (the bound; the cascade onto a screen is the shell's `open_window`, unchecked) |

Untested third-pass rules: 2 of 2.

Fitting (2026-11-25):

| Rule | Test |
|---|---|
| R86 | `core/tests/windows.rs::windows_are_fitted_to_their_buffers` |
| R88 | `core/tests/windows.rs::toggle_frame_fullscreen_asks_the_front_end` |
| R89 | `core/tests/windows.rs::workspace_next_buffer_steps_down_the_list_in_order` |

### Tests to tag

Tagged today: `core/tests/windows.rs` at R59, at R31/R60 and at R61. Every other test in the
tables above checks a rule and has no `// spec: core/windows#Rn` comment; first:
`core/tests/windows.rs::windows_stay_consistent` (R2, R3, R20, R36, R47),
`core/tests/workspaces.rs::buffers_partition_the_history` (R2, R3),
`core/tests/windows.rs::a_window_too_small_is_not_split` (R21),
`core/tests/windows.rs::deleting_a_window_gives_its_space_away_and_selects_the_last_used_one` (R24),
`core/tests/windows.rs::winner_undo_restores_window_configurations_and_text_undo_does_not` (R41 to R43),
`core/tests/windows.rs::killing_a_buffer_gives_every_window_that_showed_it_another` (R45),
`core/tests/frames.rs::windmove_goes_to_the_frame_that_way_at_the_window_by_its_near_edge` (R54),
`core/tests/frames.rs::a_restored_frame_whose_workspace_is_gone_shows_a_free_one` (R58),
`core/tests/session.rs::a_buffer_of_an_unknown_kind_keeps_the_indices_after_it` (R75; tagged
for `core/session#R30` only), `core/tests/auto_revert.rs::another_windows_first_line_stays_on_its_text`
(R77), `core/tests/principals.rs::other_commands_are_refused_and_the_owners_run` (R80).

## 10. Divergences

- **D1** Resolved: `fit_saved` (`core/src/window/mod.rs`) cuts a restored layout to what fits
  at 0.04 along each split's axis, keeping the selected window's branch, and gives R27's
  shares to a split with a child below its need (WIN-0024).
- **D2** Resolved: `restore_frames` gives a frame whose workspace is gone or shown a free
  restored one, or drops it; it is linear in frames and workspaces.
- **D3** Resolved: `other_frame` computes in `i128`.
- **D4** Resolved: `set_workspace_area` caps the implied area at 10,000 lines and columns.
- **D5. Winner can show a buffer the workspace may not show (R82, R3).** `restore_config`
  (`core/src/window/mod.rs:1953-1996`) keeps every saved window whose buffer exists
  (`self.buffer(saved.buffer).is_some()`, `:1957`) and never calls `add_workspace_guest`
  (`core/src/workspace.rs:196`); `move_buffer_to_workspace` (`core/src/workspace.rs:431`)
  leaves the winner configurations alone. Split a workspace on A and B, move B to another
  workspace (R17 shows another buffer there, recording a configuration), then `winner-undo`:
  the window shows B, a buffer of another workspace and not a guest, which
  `check_invariants` (`core/src/window/mod.rs:2286-2290`) rejects. Seen by reading; not run.
- **D6. Keys typed in another frame answer the open prompt (R84).** Resolved (fourth round): the shell drops a key-down from a window whose frame is not the editor's focused frame, brings the prompt's window forward and says `A prompt is open in another frame`. As found: The shell hands every
  key event to `on_key_event` whatever OS window it came from (`shell/src/app.rs:1840-1844`);
  a window that becomes key calls `focus_frame`, whose refusal under a prompt
  (`core/src/frame.rs:268-273`) the shell ignores (`shell/src/app.rs:1854-1858`), so the key
  goes to the editor's current buffer, the minibuffer, drawn in the other frame. Found by
  reading.
- **D7. `make-frame` has no bound, and cascades off the screen (R85).** Resolved (fourth round): `make_frame_showing` refuses a 33rd frame with `frame-error` `At most 32 frames`; the cascaded place goes through the shell's `open_window`, which brings every place it is given onto a screen (`onto_screen`), a new frame's included. As found: `make_frame_showing`
  (`core/src/frame.rs:308-350`) adds a workspace and a frame each time with no count, and
  places it `FRAME_CASCADE` (30) points right of and below the focused frame by
  `saturating_add` (`:322-329`) without `onto_screen` (`shell/src/app.rs:2323`, used for
  restored frames only). Found by reading.

- **D8. `switch-to-prev-buffer-skip` takes no function (WIN-0023).** Emacs's option may be a
  function of the window, the buffer and BURY-OR-KILL; a core setting holds no function, so
  only `nil`, `t`, `this`, `visible` and `0` are taken. Emacs's `switch-to-prev-buffer-skip-regexp`
  is not defined. `next-buffer` and `previous-buffer` with nothing to show say so in the echo
  area (R19) where Emacs signals a `user-error`. A window keeps no buffer it shows among its
  previous buffers, where Emacs's `window-prev-buffers` keeps an entry for it.

- **D9. `enlarge-window` left windows the restore dropped (R21, R66; WIN-0024).** Resolved:
  `Layout::resize` held each sibling to `min(0.04/E, 0.5/children)` of its split, so in a split
  under twice 0.04 per child (two windows in 0.108) it left a window 0.027 high, and a sibling
  holding a split along the same axis shrank as a whole with nothing keeping the windows
  inside it at 0.04; balancing gave equal shares whatever was inside. A split of the larger
  window then put three windows in 0.108, and `fit_saved`, keeping `floor(E / 0.04)` of them,
  dropped one (`core/tests/session.proptest-regressions` 12c85f14). Now resizing and both
  balances keep R21 at every depth, and the restore counts each child's need, so the live
  editor and the restore follow one rule. Emacs's `window-min-height` binds the same way;
  its `balance-windows` gives equal pixel sizes and can leave a window under it, where edom
  gives the child what it needs.

### Ninth pass (2026-11-24)

- **R80: the test does not cross the boundary.** Its test
  (`core/tests/principals.rs::other_commands_are_refused_and_the_owners_run`) runs each
  window command through `run_command_for_invoke_by` with the principal given, or with
  `set_remote_control_serving`, not through the Lisp host or the remote-control socket's
  `command` method. Found by reading.

