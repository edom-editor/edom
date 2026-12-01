# Decisions: windows

Same format as `../decisions.md`. The request: window splits and "the window system
keybinds", modelled on the owner's Emacs configuration (`keybinds.el`, `evil.el`, `ui.el`).
This is the core half: the model, the commands and the read API. Nothing is drawn yet; WIN-0010
says what the engine has to do. Code: `core/src/window/` (`layout.rs`, `mod.rs`,
`commands.rs`), tests in `core/tests/windows.rs`.

## WIN-0001 A workspace has a tree of splits whose leaves are windows

- **Date:** 2026-11-15
- **Decision:** Each workspace has a layout: a leaf is a window, an inner node is a split along
  one axis (`Axis::Columns`, side by side; `Axis::Rows`, one above the other) with two or more
  children. Each child has a share of the split; the shares of a split sum to 1. The whole
  layout fills the unit square, so a window's rectangle is computed in the core without a
  pixel (`Editor::window_rect`). As in Emacs, a split never directly holds a split along the
  same axis: splitting a window whose parent runs along the same axis adds a sibling, and what
  is left after a deletion is merged upwards.
- **A window** has an id (`WindowId`, unique in the editor, never reused, not a node id), the
  buffer it shows, its own point, its own scroll position, and the buffers it showed before.
  A workspace has one selected window. The current buffer is the buffer of the current
  workspace's selected window, always.
- **Minimum size.** No window is made or resized below 0.04 of the window area along the axis
  concerned. Splitting a window narrower than twice that fails with "Window too small for
  splitting".
- **Sizes in lines and columns.** Counts in evil are lines and columns. The core knows the
  text lines and columns a window shows only as far as the host reports them
  (`set_window_size`); until then it estimates them from the window's share of a window area
  of 24 lines by 80 columns (or of what the last report implies).

## WIN-0002 Windows are a structure beside the node tree, kept with their workspace

- **Date:** 2026-11-15
- **Context:** Invariant 1 says all content is nodes in one tree. Workspaces are containers in
  it.
- **Decision:** Windows are not nodes. The layout and the windows are fields of the workspace's
  record in the editor, next to its buffer order. A window is a view of a node, not content.
- **Why not nodes.**
  - One buffer can be shown in two windows, so a window cannot be an ancestor of its buffer;
    a window node could only point at a buffer by an attribute. Focus is a node inside the
    buffer's document, and keymap lookup walks from the focus to the root: a window node would
    not be on that path and would bring no keymap layer. Windows as nodes would gain nothing
    from how focus and lookup work.
  - Tree edits are transactions in the one log and are undone by `undo` (decision 0010).
    A layout change is not a text edit (WIN-0005).
  - Every node created after the first workspace would get a different id (WS-0001 records
    what that cost the tests once), and the engine styles every element in the tree.
- **What is lost:** Lisp cannot see windows with the node queries. The protocol is unchanged
  (WIN-0009).
- **Alternatives:** `window` elements under the workspace with a `buffer` attribute, created
  like workspaces outside the log (inspectable from Lisp for free, but needs a second,
  non-transactional way to set attributes and an engine that skips them); windows as parents
  of buffers (rules out one buffer in two windows).

## WIN-0003 Point: the buffer's point is the point of the window that owns it

- **Date:** 2026-11-15
- **Decision:** A buffer's leaf keeps its one point. That point belongs to one window, the
  buffer's point owner: the window that was last selected while showing the buffer. Every
  other window on the buffer keeps its point as a mark in the buffer. Selecting a window parks
  the leaf's point in the mark of the window that owned it and makes the selected window's
  mark the leaf's point. This is Emacs's rule (the selected window's point is the buffer's
  point; it is swapped on selection), applied lazily: nothing is parked until a second window
  wants the buffer's point.
- **Consequences.** Everything that reads or moves the current buffer's point (commands,
  motions, evil, undo, `Query::Point`, `set-point`, an `invoke`'s context) means the selected
  window's point with no change to that code. With one window per workspace no mark is ever
  consulted, so nothing changes there. A buffer that no window shows keeps its point.
- **Marks** (`Buffer::add_mark`, crate-private) are positions in the leaf that every edit
  moves: `insert_raw` and `remove_raw` are the only two places text changes, so typing, Lisp
  batches, undo, redo and rollback all pass through them. A mark does not advance when text is
  inserted exactly at it (Emacs's `window-point-insertion-type` nil), and a deletion around it
  leaves it at the start of the deletion. A rolled-back batch restores the marks. A buffer
  with one window has no marks, so an edit there does no extra work.
- **Checked by** the property test `window_points_follow_edits_like_markers` (a model of every
  window's point against splits, selections, deletions, typing, Lisp inserts and deletes) and
  `undo_moves_the_selected_windows_point_and_keeps_the_others_valid`.
- **Not Emacs:** returning to a buffer a window showed before takes the buffer's point, not the
  point that window had (`switch-to-buffer-preserve-window-point`). A buffer that belongs to
  no workspace and is shown in two workspaces now has a point per window.

## WIN-0004 Scroll: the core owns the first line of a window on a buffer of lines

- **Date:** 2026-11-15
- **Context:** Scroll state lived in the engine only: `LeafScroll { top_line, scroll_x,
  pending }` for a buffer drawn line by line, a pixel offset for a rendered page. The core sent
  line counts (`Requests::scroll_lines`) and the engine reset the scroll whenever the buffer
  shown changed (WS-0011).
- **Decision:** Each window has a start: a mark at the start of its first line. For a buffer
  of lines the core is the owner. `request_scroll` moves the selected window's start, and the
  first line a front end is given (`WindowView::top_line`) is the start moved as little as
  needed to keep the window's point among its lines, which is the engine's own `scroll_to`
  rule. After every command the result is stored, so the view stays put when point moves
  back. So the same buffer is shown at two places, a workspace comes back scrolled as it was,
  and lines inserted above a window from another window do not move what it shows.
- **Rendered pages** are laid out by the engine and have no lines the core knows. For a window
  on a page the core applies nothing: scroll requests are kept per window
  (`take_window_scrolls`) and the start is whatever the engine reports (`set_window_start`).
  Horizontal scroll stays in the engine, keyed by window id.
- **`Requests::scroll_lines` still accumulates** every request for the selected window, so
  the engine as it is today keeps scrolling its one view. A front end that draws from
  `window_layout` must ignore it.

## WIN-0005 Layout changes are not in the transaction log; they have a history of their own

- **Date:** 2026-11-15
- **Context:** Creating a workspace or a buffer is not a transaction, and removal is not
  undoable (FILES-0008, WS-0003). The log is content: text and tree edits.
- **Decision:** Splitting, deleting, resizing, moving and selecting windows, and showing
  another buffer in a window, log nothing and are not touched by `undo`. Each workspace keeps
  a window-configuration history instead, as winner-mode does: after a command, if the
  workspace's splits, shares or shown buffers differ from what they were after the command
  before, the old configuration is pushed (at most 200). `winner-undo` goes back, `winner-redo`
  forward; a new change drops what could be redone. Selection alone is not a step.
- **Restoring** a configuration recreates deleted windows with their ids. A window that is
  still there and shows the same buffer keeps its point and scroll; the others get what they
  had. Windows whose buffer has been removed are left out, as winner does.
- **Invariant 3** is about mutations of content and is unaffected. If layout should be
  scriptable and undoable by agents later, this history is where that goes.

## WIN-0006 Commands and keys

*Revised by decision 0035: the core binds none of `M-h/j/k/l` and `s-h/j/k/l/H/L`; they are the
owner's configuration (the tests take them from `tests/example-config`). Revised by the window
specification (`spec/core/windows.md` R59): `evil-window-next` with a count past the number
of windows selects the last one, as evil does.*

- **Date:** 2026-11-15
- **The owner's configuration** binds, for windows:
  - `keybinds.el`: `"w" '(evil-window-map :which-key "Evil window")` under the `SPC` leader;
    `">" '(find-file-other-window ...)`; `"S-SPC" '(my/project-find-file-other-window ...)`;
    `"b l" '(evil-switch-to-windows-last-buffer ...)`.
  - `evil.el`: `(setq evil-vsplit-window-right t)`, `(setq evil-split-window-below t)`,
    `(winner-mode 1)`, `(define-key evil-window-map "u" 'winner-undo)`,
    `(define-key evil-window-map "U" 'winner-redo)`. `C-w` is evil's default:
    `(define-key evil-motion-state-map "\C-w" 'evil-window-map)`.
  - `search-and-completion.el`: `("C-x 4 b" . consult-buffer-other-window)`.
  - `ui.el`: `golden-ratio-mode` on the evil window commands.
- **The map** is `evil-window-map` of the evil the owner has installed (1.15.0,
  `evil-maps.el` lines 123 to 171), bound once under `C-w` in `evil-motion` (normal, visual,
  operator pending) and once under `SPC w` in `evil-leader`:

  | Keys after `C-w` / `SPC w`        | Command                                              |
  |-----------------------------------|------------------------------------------------------|
  | `s`, `S`, `C-s`, `C-S-s`          | `evil-window-split` (new window below, selected)     |
  | `v`, `C-v`                        | `evil-window-vsplit` (new window right, selected)    |
  | `n`, `C-n`                        | `evil-window-new` (split below, new buffer `*new*`)  |
  | `c`, `C-c`                        | `evil-window-delete`                                 |
  | `q`                               | `evil-quit` (effect `external`)                      |
  | `o`, `C-o`                        | `delete-other-windows`                               |
  | `h`, `j`, `k`, `l`                | `evil-window-left`, `-down`, `-up`, `-right`         |
  | `w`, `C-w` / `W`, `C-S-w`         | `evil-window-next` / `evil-window-prev`              |
  | `t`, `C-t` / `b`, `C-b`           | `evil-window-top-left` / `evil-window-bottom-right`  |
  | `p`, `C-p`                        | `evil-window-mru`                                    |
  | `r`, `C-r` / `R`, `C-S-r`         | `evil-window-rotate-downwards` / `-upwards`          |
  | `H`, `J`, `K`, `L`, `C-S-h/j/k/l` | `evil-window-move-far-left`, `-very-bottom`, `-very-top`, `-far-right` |
  | `+`, `-`, `>`, `<`                | `evil-window-increase-height`, `-decrease-height`, `-increase-width`, `-decrease-width` |
  | `_`, `C-_` / `\|`                 | `evil-window-set-height` / `evil-window-set-width`   |
  | `=`                               | `balance-windows`                                    |
  | `u` / `U`                         | `winner-undo` / `winner-redo` (the owner's)          |

  `C-S-h` is the chord `C-H` here: shift is folded into letters.
- **Other keys.**

  | Keys                                   | Command                          | Layer         |
  |----------------------------------------|----------------------------------|---------------|
  | `M-h`, `M-j`, `M-k`, `M-l`             | `evil-window-left/down/up/right` | `evil-motion` (and `windmove-*` in `terminal/insert`, `web/insert`) |
  | `SPC >`                                | `find-file-other-window`         | `evil-leader` |
  | `C-x 4 f`, `C-x 4 C-f`                 | `find-file-other-window`         | `global`      |
  | `C-x 4 b`                              | `switch-to-buffer-other-window`  | `global`      |
  | `C-x 2`, `C-x 3`                       | `split-window-below`, `-right`   | `global`      |
  | `C-x 0`, `C-x 1`, `C-x o`, `C-x +`     | `delete-window`, `delete-other-windows`, `other-window`, `balance-windows` | `global` |
  | `C-x ^`, `C-x }`, `C-x {`              | `enlarge-window`, `enlarge-window-horizontally`, `shrink-window-horizontally` | `global` |
  | none (`M-x`)                           | `windmove-left/down/up/right`, `windmove-swap-states-left/down/up/right`, `shrink-window` | |

- **Changed 2026-11-16: Meta (Option) with h, j, k, l** (the owner: "let's change the window
  movement from C-hjkl to M-hjkl"). `C-h` is the help prefix and `C-k` `kill-line` in normal
  state again. `M-h/j/k/l` are also kept by edom while a terminal's program or a page has the
  keyboard, as `s-h/j/k/l` are, with the `windmove-` commands (those layers are bound before
  evil is on). The Emacs config was changed the same way. The owner's AeroSpace config binds
  `alt-h/j/k/l`, which takes the keys before any application; until that changes they do not
  arrive. What follows is the earlier choice.
- **Control with h, j, k, l** was the owner's choice for moving between windows ("I think
  ctrl+hjkl would probably be fine for in app windows"): Option is taken by their window
  manager. They are bound in evil's motion state only. Insert state and evil off keep what the
  keys did. Displaced in normal, visual and operator-pending state: `C-h` as the help prefix
  (`C-h k`, `C-h f`, `C-h w`; help is `SPC h k`, `SPC h f`, `SPC h w` there) and `C-k`
  (`kill-line`, which fell through from `global`). `C-j` and `C-l` were unbound. `M-h/j/k/l`
  are bound to nothing, and `M-j`/`M-k` no longer scroll (`<next>`/`<prior>` still do).
- **describe-key stays truthful.** A sequence whose first keys a higher layer binds to a
  command cannot be typed, so `describe-key` of `C-h k` in normal state reports nothing
  instead of the `global` binding (`Editor::resolve`), and `C-h` is described as
  `evil-window-left`, shadowing nothing it should not. Which-key lists the window maps after
  `C-w` and `SPC w` and nothing after `C-h` in normal state (`core/tests/which_key.rs`).
- **Names.** The `evil-` commands are defined when evil is first turned on, like every `evil-`
  command (`a_new_editor_has_no_evil` holds). The Emacs-named ones exist always.
- **Semantics taken from evil and Emacs.**
  - `evil-window-split`/`-vsplit`: with a count the new window has that many lines or columns
    and nothing else changes; without one the split the window is in is balanced
    (`evil-auto-balance-windows`). `evil-window-delete` balances what is left of the split.
    `C-x 2`, `C-x 3` and `C-x 0` do not balance, and `C-x 2`/`C-x 3` do not select the new
    window.
  - Deleting the selected window selects the most recently selected other one.
  - `evil-window-next`/`-prev` with a count select the count-th window from the top left.
  - Rotating moves every window to the next place in cyclic order; places keep their sizes and
    the selection goes with the content.
  - `evil-window-move-*` gives the window one whole side and balances everything. Where the
    rest is a split along the same axis the result is one flat split (evil nests it and the
    moved window gets half).
  - `balance-windows` gives the children of every split equal shares.
  - `evil-quit` deletes the window; from a workspace's only window it runs
    `save-buffers-kill-terminal`, which asks about unsaved changes. It is declared `external`.
  - "Other window" is the least recently selected other window, or a new one made the way
    `split-window-sensibly` would: below if the window has 80 lines, else to the right if it
    has 160 columns, else below.
- **Not built:** a maximise toggle (the owner binds none; `C-w _` and `C-w |` without a count
  maximise along one axis); `ffap-other-window` (`C-w C-f`, there is no ffap);
  `my/project-find-file-other-window` (`SPC S-SPC`, there is no `project-find-file`);
  `golden-ratio-mode` (a mode that resizes on every selection, not a key; `resize_window` is
  what it would call); the ghostel terminal splits (`SPC t s`, `SPC t v`); other frames.

## WIN-0007 Moving by geometry

- **Date:** 2026-11-15
- **Decision:** `window_in_direction(window, direction)` walks up from the window to the
  innermost split along the direction in which the window is not last (or first), takes the
  neighbouring child and descends into it: across a split along the direction it takes the
  nearest child, across a split along the other axis the child whose side covers a reference
  coordinate. That is the geometric answer in the unit square with no tolerance to tune.
- **The reference coordinate** is where the cursor is, as in windmove: for a move sideways
  its row (the line of point minus the window's first line, over the window's lines), for a
  move up or down its column (over the window's columns), each clamped into the window. It
  is an estimate: wide characters and proportional fonts are not known to the core.
- **No wrap.** At the edge the command fails with "No window right from selected window", as
  `windmove` does. A count repeats the move and fails where it runs out.

## WIN-0008 Windows and the rest

- **Date:** 2026-11-15
- **`switch-to-buffer`, `find-file`, `browse-url`, `next-buffer`** act on the selected window:
  `Editor::show` is still the one place the current buffer changes, and it now puts the buffer
  into the workspace's selected window. `SPC b l` is the selected window's previous buffer,
  falling back to the workspace's.
- **`kill-buffer`.** No window is deleted. Every window that showed the buffer, in any
  workspace, shows the buffer it showed before, or else its workspace's most recently used
  buffer, or the new `*scratch*` when the workspace has nothing left (Emacs's
  `replace-buffer-in-windows`).
- **The minibuffer is not a window.** It stays a buffer under the root that is current while it
  prompts; the selected window stays the one the prompt came from. While a prompt is open
  every command that would select another window or change the splits fails with
  `minibuffer-active` and the prompt stays open, the rule buffers and workspaces already
  follow (WS-0007). Resizing and `balance-windows` are allowed. Emacs refuses the same layout
  changes from the minibuffer but lets selection leave an open minibuffer; here focus cannot
  leave a prompt, so that is refused too.
- **Workspaces.** Each has its own layout, selected window and configuration history. Leaving
  and returning restores them, points and scroll included. Closing a workspace takes its
  windows along.
- **Evil.** The state is the buffer's (EV-0011, which replaced the editor-wide state this
  entry first kept): a window shows its buffer in that buffer's state, and it is never per
  window. Two windows on one buffer share the state and the visual anchor; the other end of
  the selection is the point of the window that looks, so `Editor::selection` is the selected
  window's and `Editor::selection_in(buffer, point)` is any other window's. Selecting another
  window does not end a visual selection. It does drop a pending operator, a pending
  character read and a typed count, also between two windows on one buffer, where the current
  buffer does not change: they were typed for one window's point.
- **Pages.** A page buffer can be shown in several windows; its surface rectangle is per
  window (WIN-0010).

## WIN-0009 Lisp sees the selected window's buffer and point; the protocol is unchanged

- **Date:** 2026-11-15
- **Decision:** An `invoke` carries the buffer of the selected window and that window's point,
  which is the buffer's point (WIN-0003). `ops` and `query` address buffers as before.
- **What a later protocol version would need:** a window id in an `invoke`'s context; queries
  for the layout, a window's buffer, point and start; ops to split, delete, select and resize
  a window and to show a buffer in one; a hook when the selected window changes.

## WIN-0010 What a front end reads, and what the engine has to do

*Revised by WIN-0013: the temporary wrappers (`Editor::window_lines`, `set_window_lines`,
`Requests::scroll_lines`, `workspace_cell`, `workspace_cells`) are gone.*

- **Date:** 2026-11-15
- **The read API.**
  - `Editor::window_layout() -> WindowLayout<'_>`: the current workspace's layout.
    `WindowLayout::Window(WindowView)` or `WindowLayout::Split { axis, rect, children:
    Vec<(f64, WindowLayout)> }`; `WindowLayout::windows()` flattens it in cyclic order.
  - `WindowView { id, buffer, selected, rect, point, top_line, start, lines, columns,
    mode_line: WindowModeLine { buffer_name, modified, read_only, rendered, line, column } }`.
  - `Editor::window_layout_revision() -> u64` changes when splits, shares, the selection or
    a shown buffer change, and not when point moves or a window scrolls.
  - `workspace_window_layout(workspace)`, `window_view(id)`, `windows()`, `selected_window()`,
    `window_rect`, `window_point`, `window_top_line`, `window_start`, `window_size`,
    `buffer_windows`.
  - To report back: `set_window_size(id, lines, columns)`, `set_window_start(id, pos)` (pages),
    `take_window_scrolls() -> Vec<(WindowId, i64)>` (pages).
- **What the engine must do** (`engine/src/chrome.rs`, `view.rs`, `leaf.rs`, `document.rs`):
  1. Build the buffer area from `window_layout()`: one flex container per split
     (`Axis::Columns` a row, `Axis::Rows` a column) with the shares as flex factors, and per
     window one view leaf with one mode line under it. Rebuild this only when
     `window_layout_revision()` changes.
  2. Draw each view leaf from its `WindowView`: the buffer `buffer`, first line `top_line`,
     cursor at `point`. For a buffer of lines take `top_line` from the core and keep no
     `top_line` of its own; keep `scroll_x` per window id. Ignore `Requests::scroll_lines`.
  3. After layout, call `set_window_size(id, lines, columns)` for every window whose text rows
     or columns differ from `WindowView::lines`/`columns`.
  4. Draw a divider between the children of a `Columns` split. Between the children of a
     `Rows` split the upper window's mode line is the divider.
  5. The cursor goes to the window with `selected` set, unless a prompt is open, when it is in
     the minibuffer. Other windows show a hollow cursor or none at their `point`. The visual
     selection is the buffer's and is drawn in every window that shows the buffer
     (`Editor::selection_in(view.buffer, view.point)`, EV-0011).
  6. Each mode line shows its window's buffer name, modified marker, file
     (`buffer_file_display(view.buffer)`) and `line:column` from `WindowModeLine`, and the evil
     state of its buffer (`Editor::evil_state_of(view.buffer)`, EV-0011). Dim the mode lines
     of the windows that are not selected. The workspace part is the editor's (WS-0016).
  7. The minibuffer, the echo area and a prompt's candidates stay below the whole layout at
     full width. They are not in the layout.
  8. A page buffer has one layout per window: a `DocumentView` keyed by window id with its own
     scroll offset, and the WebKit surface rectangle of decision 0013 is the rectangle of the
     window's view leaf, one surface per window that shows the page. Apply
     `take_window_scrolls()` to those views and report where each stands with
     `set_window_start`.
  9. A mouse click selects the window under it (`select_window`) before it sets point.
- **Temporary wrappers,** kept so the engine builds unchanged: `Editor::window_lines` and
  `set_window_lines` (the selected window's lines), `Requests::scroll_lines`, and
  `workspace_cell`/`workspace_cells` (WS-0012). The engine today draws the selected window's
  buffer in the whole area, which is correct for one window and shows only the selected
  window of a split workspace.
- **The shell** has nothing to do for windows: Control and Command chords already arrive as
  key events. Window resizing by mouse (dragging a divider) would call `resize_window`.

## WIN-0011 Existing tests that changed

- **Date:** 2026-11-15
- `core/tests/editor.rs` `commands_are_listed_with_honest_effect_classes`: commands are also
  defined in `window/commands.rs`.
- `core/tests/evil.rs` `the_leader_map_reaches_existing_commands`: `SPC >` is bound, and the
  `SPC w` map is checked in `tests/windows.rs` instead of being listed there.
  `scrolling_moves_point_and_asks_the_host_to_scroll`: `M-j`/`M-k` no longer scroll, so it
  uses `<next>`/`<prior>`.
- `core/tests/minibuffer.rs` `the_leader_keys_open_the_same_prompts`: `C-h f` and `C-h w` are
  checked in insert state, since `C-h` selects a window in normal state.
- `core/tests/which_key.rs` (after merging main): `every_listed_key_does_what_its_entry_says`
  checks `C-w`, `SPC w` and `v C-w` in place of `C-h` in normal state;
  `prefixes_can_be_named_from_native_code` counts three bindings under `C-x 4`;
  `shadowing_is_the_lookups` has the new docstring of `SPC b l`.
- Everything else in `core` passed unchanged with the window model in place. The workspace
  tests changed for WS-0012, not for windows.

## WIN-0012 Not done

- **Date:** 2026-11-15
- Drawing (WIN-0010). Until the engine draws the layout a split workspace shows its selected
  window only.
- Evil state per buffer; dedicated windows; side windows; frames; a window id for Lisp.
- `C-w` followed by a count (`C-w 3 w`); `evil-window-exchange` (not in evil 1.15.0's map).
- Mouse: selecting and resizing windows.
- No measurement was made. The per-key cost added in a workspace with one window is one
  comparison of the layout with the last recorded one and two line lookups in the rope.

## WIN-0013 The engine's half: the window area is part of the window's document

- **Date:** 2026-11-15
- **Decision:** WIN-0010 is built as it says. Code: `engine/src/windows.rs` (the elements),
  `view.rs` (a frame), `leaf.rs` (a buffer of lines), `document.rs` (a page per window),
  `ui.css` (`main`, `split`, `pane`, `divider`, `modeline.inactive`).
- **Elements.** Under `main` there is one `split.columns` or `split.rows` per split and one
  `pane` per window, holding a `view` (a leaf box) and a `modeline`. Every child of a split
  has `style="flex: N 1 0px"` with `N` its share in whole millionths, so Taffy divides the
  space and the dividers take theirs first. Nothing computes a rectangle. Millionths, not
  the fraction, because flex factors that sum to less than one leave space unused.
- **When they are rebuilt.** When `(current workspace, window_layout_revision())` changes
  the shape of the layout (the tree of axes and child counts) is compared with the shape the
  elements were built for. The same shape (a window selected, a share changed, another
  buffer shown, windows rotated) rewrites attributes and texts of the elements that are
  there. Another shape (a split, a deletion) builds the window area again. Other frames walk
  nothing but the list of windows, to write each mode line's text, which changes no element
  whose text is the same.
- **First line.** A window on a buffer of lines is drawn from `WindowView::top_line`. The
  view keeps none between frames. It moves the line for one frame, by the core's own rule,
  when the box it finds has fewer lines than the core believes, so that the cursor is never
  outside the first frame after a layout change; `Renderer::after_frame` then reports the
  size and the core's line and the view's agree. The horizontal offset is the view's, per
  window id, and starts again when the window shows another buffer.
- **Reporting.** A frame only reads the editor, so what it finds out is collected and
  applied afterwards by `Renderer::after_frame(&mut Editor)` (the engine calls it):
  `set_window_size` for windows whose lines or columns differ from `WindowView::lines` and
  `columns`, `set_window_start` for pages whose scroll changed, and the point of a page
  that was scrolled away from under it. If a reported size moves a first line, one more
  frame follows.
- **Cursors.** The selected window has the cursor keys go to (block, or bar in insert
  state). Every other window draws a hollow cursor at its point, and so does the selected
  one while a prompt is open. The selection is drawn in every window that shows a buffer in
  visual state, from the buffer's anchor to that window's point (EV-0011; it was the selected
  window's only).
- **Mode lines.** One per window: name, `[+]`, file or URL, `line:column`. Each shows the
  evil state of its buffer (EV-0011; it was shown in the selected window's only), and those
  of the windows that are not selected are dimmed (`modeline.inactive`, a new
  theme colour `--mode-line-inactive`). The workspace part is not in a mode line (WS-0016).
  Mode lines are hidden together when the whole frame has fewer than two text rows; a window
  too low for its own mode line still has one.
- **Text is cut at the window.** With one window, text runs to the frame's edge as before.
  With several, each view is painted inside a clip of its box, which costs a clip layer per
  window per frame.
- **Pages.** `Documents` keeps a styled and laid-out view per window id, so the same page
  in two windows has two widths and two scroll offsets. A view is kept while its window
  exists, also while its workspace is not shown. `Editor::take_window_scrolls` reaches it
  through `Renderer::scroll_window`. The focused link's ring and the selection are the
  selected window's. Not done: a restored window does not scroll its page to the saved
  start (the page has not been fetched when the window is first drawn).
- **Web views** (decision 0013): WV-0004's rule is built. Of the windows that show a web
  page, the selected one, or else the first, is left empty for the host's web view
  (`WindowFrame::web`, `Engine::web_surfaces`), and the others draw the mirror.
- **The mouse.** `Engine::click` selects the window under the pointer, mode line included,
  before it puts point anywhere. Dragging a divider is not built.
- **For hosts:** `Renderer::window_frames()`, `window_at`, `page_surfaces()`, `main_area`
  (the selected window's box). `docs/engine.md` has the list.
- **The temporary wrappers are gone:** `Editor::window_lines` (now crate-private
  `selected_window_lines`), `set_window_lines`, `Requests::scroll_lines`, `workspace_cell`,
  `workspace_cells`. `Renderer::scroll_lines` became `scroll_window`.

## WIN-0014 What a frame costs with several windows

- **Date:** 2026-11-15
- **Measured in counts,** by `a_keystroke_in_one_of_four_windows_touches_only_what_it_changes`
  (`engine/src/view/tests/windows.rs`): four windows, two by two, one of them on a buffer of
  100,000 lines, in a 1200 by 800 frame.

  | What happened                         | Restyled | Boxes built | Texts shaped | Buffer lines shaped | Layout passes |
  |---------------------------------------|----------|-------------|--------------|---------------------|---------------|
  | A character typed                     | 0        | 1           | 1            | 1                   | 1             |
  | Point moved to another line           | 0        | 1           | 1            | 0                   | 1             |
  | Nothing                               | 0        | 0           | 0            | 0                   | 0             |
  | Another window selected               | 6        | at most 6   | at most 4    | 0                   | 1             |
  | A share changed                       | at most 24 | 0 texts   | 0            | 0                   | 1             |
  | A window made taller                  |          |             | 0            | at most the new lines |             |

  The box built for a keystroke is the position in that window's mode line; it is measured
  at most three times and nothing else is. Selecting restyles two mode lines and the two
  spans in each. The single-window test
  (`a_keystroke_restyles_nothing_and_lays_out_nothing_outside_what_changed`) passes as it
  was.
- **Not measured in time.** No bench run was made with a split layout.

## WIN-0015 Existing engine and shell tests that changed

- **Date:** 2026-11-15
- `engine/src/view.rs`:
  `the_mode_line_text_names_the_workspace` became
  `the_workspace_row_names_every_workspace_and_marks_the_current_one`, and
  `the_workspace_map_shows_the_grid_around_the_current_workspace` became
  `the_workspace_row_is_drawn_once_at_the_end_of_the_echo_line` (the grid is gone, WS-0012).
  `the_mode_line_text_follows_the_buffer_its_file_and_point`: the mode line has no workspace
  part. `moving_point_touches_only_the_position_in_the_mode_line`: its last step makes a
  workspace with `s-L` and counts the two marks of the row instead of a cell of the map.
  `the_default_theme_is_what_the_built_in_stylesheet_says`: 26 elements are styled where the
  map's fifteen cells made it more than 30. `a_point_maps_to_a_buffer_offset_and_back`: a
  point in the empty echo line may land on its `spacer`.
  `scroll_requests_move_the_view_with_the_cursor`: scrolls with `<next>`/`<prior>` and
  `Editor::request_scroll`, and reads the first line the core keeps, since the view has no
  scroll requests of its own. `a_keystroke_shapes_only_the_line_it_changes`: the frame that
  tells the editor the window's size comes before the typing, as in a session.
- `engine/src/render.rs`: `mode_line_is_a_band_with_text_and_the_workspace_map` became
  `mode_line_is_a_band_with_text_and_the_echo_line_ends_with_the_workspace_row`;
  `echo_area_shows_the_message` and
  `mode_line_shows_the_evil_state_and_the_echo_area_stays_free` look at the echo line
  before the row of workspaces, which is now at its end.
  `render/tests/prompt.rs`: the third thing in the cursor's colour is the current
  workspace's mark, not a cell of the map.
- `engine/src/engine.rs`: `fingerprint_tracks_what_the_mode_line_shows` became
  `fingerprint_tracks_the_workspaces_and_the_windows`.
- `engine/tests/headless_frames.rs`, `html_document.rs`, `web_surfaces.rs`: `M-j` became
  `<next>`, `window_lines` became `window_size`, `Renderer::scroll_lines` became
  `scroll_window`, `s-l` became `s-L` where a workspace is made.
- `shell/src/keys.rs` `command_chords_reach_the_workspace_commands`: the Command keys run
  `workspace-new`, `workspace-left`, `workspace-right`, `next-buffer`, `previous-buffer`.
- `tests/integration/tests/workspaces.rs`: `s-L` makes the workspace; places, not cells.
- `core/tests`: `evil.rs` `scrolling_moves_point_and_asks_the_host_to_scroll` became
  `scrolling_moves_point_and_the_windows_first_line`; `windows.rs`, `web.rs` and
  `workspaces.rs` lost their uses of the wrappers WIN-0013 removed.

## WIN-0016 Found in the core half while building on it

- **Date:** 2026-11-15
- **`core/src/web.rs` bound `s-j` and `s-k` in `web/insert` to `workspace-down` and
  `workspace-up`,** which WS-0012 removed. The binding is made only if the command exists,
  so after the merge the two keys silently went to the page in insert state. They are bound
  to `next-buffer` and `previous-buffer` now (`meta_l_from_a_web_page_...` in
  `tests/integration/tests/windows.rs` checks all four).
- **A restored page was always fetched by the editor,** also with a web host. It is opened
  in a web view now (`Editor::load_restored_page`, WS-0017).
- **The estimate of a window's lines is used by commands before the first frame.**
  `settle_scroll` runs after every command with the estimated size (24 lines for the whole
  area until a frame reports) and stores the first line it implies. A host that runs
  commands before its first frame on a larger window therefore starts with the view
  scrolled further down than it need be. The engine cannot undo it: `WindowView::top_line`
  is already adjusted. It does not happen in the shell, where the first frame comes first.
- **`SavedSession::to_text` is slow:** 0.4 ms for 12 KB and 35 ms for 1 MB in a release
  build, ten times that in a debug build (WS-0017). The shell therefore calls it on its
  writer thread.
- **`window_layout_revision` is not documented to change when the current workspace
  changes,** so the engine keys on the workspace as well.

## WIN-0017 A page or a PDF a host shows is in one window (revises WV-0004)

- **Date:** 2026-11-17
- **Context:** The owner: "split view is kinda buggy on web. It opens a weird info panel
  until I open a new buffer." A split shows the same buffer in both windows, as in Emacs.
  A WKWebView (or a PDF view) is in one place, so WV-0004 had the other window draw the
  page's mirror with the engine's renderer: the page's text and structure without its
  styling, links underlined, `iframe`s as placeholders. That unstyled outline was the
  "info panel". It stayed until another buffer was shown in one of the windows. WV-0004
  chose it before there were splits and never checked it in a window (WV-0013).
- **Decision:** with a web host, a buffer the host shows in a native view (a web page, a
  PDF buffer) is shown by one window of the current workspace at most.
  `Editor::settle_native_views` runs after every outermost command and at the end of
  `switch_to_buffer`: for each such buffer shown by several windows, the selected window
  keeps it (or, if it is not one of them, the one selected most recently;
  `Editor::native_view_window`), and every other one shows the most recently used buffer
  of the workspace that no window shows, or else the most recent one that is not a
  native view.
  - **Splits.** The page stays with the selection. `C-x 2` / `C-x 3`
    (`split-window-below` / `-right`) keep the selection in the old window, so the page
    stays there and the new window shows the other buffer, as `other-buffer` would pick
    it. evil's `C-w v` / `C-w s` (and `SPC w v` / `s`) select the new window, so the page
    goes to the new window and the old one shows the other buffer. The page keeps the
    keyboard either way, and in web insert state keys go on to it.
  - **A page shown elsewhere** (`switch-to-buffer`, `next-buffer`, a Lisp command, a
    window going back to it) moves to the selected window, and the window that showed it
    shows the other buffer. This was chosen over a one-line placeholder ("page shown in
    the other window"), which would still leave a window with nothing useful in it.
  - **Without a web host** (headless, `--no-web`) nothing changes: the engine draws pages
    and PDFs itself, in as many windows as show them.
- **Kept:** if the workspace has no other buffer at all, the page stays in both windows and
  the other one draws the mirror, as before.
- **Tests:** `a_page_is_shown_by_one_window_after_a_split_or_a_switch` and
  `without_a_host_a_rendered_page_stays_in_both_windows_of_a_split`
  (`core/tests/web.rs`); windowed, `a_page_in_a_split_window_keeps_one_web_view_and_the_window_keys`,
  `a_click_on_a_page_selects_its_window` and
  `web_views_follow_buffer_cycling_splits_and_the_which_key_panel` (changed: a second split
  shows the second page in the window the first left, so two pages are shown where one
  was).
- **Alternatives:** a still picture of the page in the other window (stale and dead to the
  keyboard, WV-0004); a second WKWebView on the same URL (a second page with its own state,
  scripts and history, which edom's one-page-per-buffer model has no place for); the mirror
  with the page's styles (the mirror has no styles to apply).

## WIN-0018 Frames: several OS windows of one edom, over one list of workspaces

- **Date:** 2026-11-18
- **Context:** The owner wants `M-c` to open another edom OS window, as Emacs's
  `make-frame` does: one editor, one Lisp, one set of buffers and one undo log in all of
  them, and `M-h` `M-j` `M-k` `M-l` going from one to the next. An OS window is a *frame*,
  as in Emacs; "window" keeps meaning a split inside one.
- **Decision: one list of workspaces, shared, as in xmonad or i3** (the owner's choice).
  Code: `core/src/frame.rs`; tests `core/tests/frames.rs`, `engine/tests/frames.rs`.
  - The row of workspaces is the one there was. Each frame shows one workspace, and no
    workspace is shown in two frames at once. A workspace no frame shows waits in the row.
    `Editor::frames`, `focused_frame`, `frame_workspace`, `workspace_frame`, `window_frame`.
  - **The current workspace is the focused frame's.** The frame whose OS window has the
    keyboard is the focused one (`Editor::focus_frame`, which the host calls when a window
    becomes key; refused while a prompt is open, whose keys stay in the frame it was opened
    in). Whatever makes a workspace current (`Editor::show`) focuses the frame that shows
    it and asks the host to bring that window forward (`Editor::take_frame_focus`); a
    workspace no frame shows is shown in the focused frame.
  - **Cycling** (`workspace-next`, `-previous`, and `workspace-left`, `-right` on `s-h` and
    `s-l`) passes over the workspaces other frames show. With none left it says "No other
    workspace that no other frame shows".
  - **The picker** (`workspace-switch`) lists every workspace. Choosing one another frame
    shows focuses that frame; one no frame shows is shown in this frame. So does
    `workspace-select` by number, and any other way of going to a workspace or to one of
    its windows.
  - **`make-frame`** (`alt-c` from anywhere, through aerospace and `--new-frame`; see
    WIN-0019) makes a workspace beside the current one in the row whose one window shows the
    current buffer, and shows it in a new frame that gets the keyboard. A buffer belongs to
    one workspace (WS-0001) and a window shows only its workspace's buffers, so the buffer
    *moves* to the new workspace, as `workspace-move-buffer` moves one, and the workspace it
    left shows its next buffer (a new `*scratch*` if it had none). A buffer of no workspace
    is shown and stays where it is. The new workspace has no `*scratch*` of its own.
    *Revised by WIN-0020: the buffer stays, both frames show it, and frames cascade.*
  - **`delete-frame`** (`SPC q f`), and the close button of a frame's OS window: the frame
    goes and its workspace stays in the row, shown by no frame. Nothing moves. The frame
    that had the keyboard before gets it. The last frame is not closed: `delete-frame`
    runs `save-buffers-kill-terminal` (it is declared `external` for that), and the close
    button quits, as it did.
    *Revised by SHELL-0004: the last frame's close button runs `save-buffers-kill-terminal`
    too, so it asks about unsaved changes.*
  - **Closing a workspace** a frame shows: that frame shows the most recently used
    workspace no frame shows, or a new one, as closing the current workspace did.
- **windmove across frames.** `windmove-*` and `evil-window-left/down/up/right` first try
  inside the frame, as before. With no window that way they take the nearest other frame
  that way by where the frames are on the screen (`Editor::set_frame_screen_rect`, which
  the shell calls when a window opens, moves or is resized): one whose near edge is past
  the middle of this frame that way, those level with the cursor first, then the smallest
  gap. In it they select the window at the edge they enter by that is level with the
  cursor, by the same reference coordinate as within a frame (the cursor's row going
  sideways, its column going up or down; `Editor::windmove_reference`), carried over in
  screen coordinates. Only with no frame that way do they fail, as before. A frame whose
  place is not known is not gone to. The swap commands (`windmove-swap-states-*`,
  `C-w H/J/K/L`) stay inside the frame: swapping windows of two workspaces would move
  buffers between them.
- **Sizes are per frame.** The lines and columns of the window area, which windows not yet
  reported are estimated from (were `Editor::frame_lines` and one `frame_columns`), are the
  frame's (`Editor::frame_size`); a window's report sets those of the frame that shows its
  workspace. A workspace no frame shows is estimated as the focused frame. Terminals' pty
  sizes follow: the engine tells a terminal the cells of its panes in the frame it is
  drawn in, and the core's estimate is its frame's.
- **Drawing.** The engine draws any frame: `Engine::use_frame(frame)` makes what follows
  (`resize`, the renders, clicks, the pointer, `needs_redraw`) about that frame, and
  `Engine::frames_to_redraw` lists the frames whose drawing is out of date. The renderer
  keeps a view per frame (`Renderer::use_frame`: its element tree, styles, boxes, scroll
  state, size and scale) and shares the GPU, the scene and the terminal grids with their
  glyph atlas. A view draws its frame's workspace (`Editor::workspace_window_layout`)
  without making it current, which would change the current buffer and run hooks. A frame
  without the keyboard draws every window as unselected (a hollow cursor, inactive mode
  lines) and has no prompt, which-key panel, popup or message: those are the focused
  frame's. Its mode lines and workspace mark name its own workspace. The fingerprint that
  says a frame is out of date is per frame, but counts edits of the whole tree (pages need
  it), so an edit may redraw a frame it does not show in; the retained views make that
  cheap.
- **The shell** opens a winit window per frame and closes those of frames that went
  (`sync_frames`, at the end of each turn of the loop); each window's events go to the
  engine with its frame in use; one surface per window.
- **Web views.** A web view is a subview of a window. `WebSurface::frame` says which
  frame's window a page is in, and its rectangles are in that window's pixels. The
  shell's `WebHost` names each frame's window to `WebViews` (`add_window`, through the
  window's raw handle; this brings `raw-window-handle` 0.6, already in the lock file
  through winit, into `edom-webview`) and places a view with `place_in`, which moves it
  into that window first. The key, click, side-button and PDF monitors serve every such
  window. The rule for a page in two places is WIN-0017's: a page buffer belongs to one
  workspace and a workspace is in one frame, so a page is in one frame; the keyboard is the
  focused frame's (`has_keys` only there).
- **The session** keeps the frames: `(frames (frame (workspace N) (rect X Y W H)) ...)`,
  the place in the row of each frame's workspace and where it was. The frame that showed
  the current workspace comes back as the focused one and keeps the id of the host's first
  window (1), so the shell moves that window to its place and opens the others. A frame
  whose workspace is gone, or shown twice, shows one no frame shows, or a new one. A file
  without `frames` (every file before this) comes back in one frame. The format version
  stays 1: older builds pass the field over. `restart-edom` goes through the session, so
  it keeps the frames too.
- **Unchanged:** the core <-> Lisp protocol. Lisp sees buffers, the current workspace's
  selected window and commands; `make-frame` and `delete-frame` are commands like others.
- **Alternatives:** per-frame ownership of workspaces, each frame with its own row (not
  taken, the owner's call: two rows to keep in order, a session format that nests them, and
  a command of its own to move a workspace between frames, where with one list moving a
  workspace is switching to it); a second edom process per window (two editors, two undo
  logs); drawing another frame by making its workspace current for a moment (it changes
  the current buffer and runs hooks); one view redrawn for each frame in turn (it would
  rebuild the element tree and layout at every switch); showing the current buffer in the
  new frame without moving it (a window would show a buffer of another workspace, which
  nothing else allows and the session cannot write down; WIN-0020 does it with guests).
- **Not done:** a frame in its own full-screen space is not remembered as such; a frame's
  own title; the terminal glyph atlas is drawn at one scale, so frames on displays of
  different scales share it (done: TERM-0045); Emacs's `C-x 5` keys (`other-frame`, `C-x 5
  2`; done: decision 0086); the shell's side is not covered by a windowed test (done:
  WIN-0021).

## WIN-0019 A new frame from outside edom: `edom-shell --new-frame`, on aerospace's `alt-c`

- **Date:** 2026-11-18
- **Context:** WIN-0018 bound `M-c` to `make-frame` in edom, but the owner's window manager,
  aerospace, takes `alt-c` before any app sees it: it ran `edom-focus-or-open`, which
  focused edom's window or opened the app. The owner wants `alt-c` to open another edom
  window attached to the running edom, as `emacsclient -c` opened a frame of the running
  Emacs.
- **Decision:** a second launch's request to the running edom (decision 0036) may carry
  `"frame": true` (`Forwarded::frame`), which `edom-shell --new-frame` sets. The running
  edom makes a frame, as `make-frame` does, before it opens any files or URLs of the
  request, so they open in the new frame; the frame gets the keyboard and comes forward.
  With no edom running, `--new-frame` changes nothing: edom starts with its one frame.
  aerospace's `alt-c` runs `edom-new-frame` (in dotfiles), which runs the bundle's
  `edom-shell --new-frame` when edom has a window and opens the app otherwise. The `M-c`
  binding in edom's keys is dropped: the key never reaches edom.
- **Alternatives:** a key inside edom (any key aerospace leaves alone) would not open a
  frame from another app; asking over the editor server from a script of its own would
  duplicate the lock file's lookup of the socket, which `edom-shell` already does.

## WIN-0020 A new frame shows the buffer as a guest; new frames cascade (revises WIN-0018)

- **Date:** 2026-11-18
- **Context:** with WIN-0018 `make-frame` moved the current buffer to the new frame's
  workspace, so the frame it was made from stopped showing it. The owner wants both to show
  it, as `emacsclient -c` does. A buffer belongs to one workspace (WS-0001) and a window
  showed only its workspace's buffers; the invariant check refused anything else. New frames
  also opened exactly on top of the focused one.
- **Decision: guests.** A workspace keeps a list of *guests*, buffers of other workspaces
  its windows may show (`Editor::workspace_guests`). Ownership does not change: the buffer
  stays a child of its workspace's node and is listed, saved and closed with it.
  `make-frame` makes the new workspace (with its own `*scratch*`, so every workspace owns a
  buffer), adds the current buffer as its guest and shows it there. Each window already has
  its own point (a mark; the selected window owns the buffer's point, WIN-0003, which works
  across workspaces as it does across splits), so the two frames have a point each and share
  the text, undo and modes.
- **What it touches, each a small rule:**
  - *Showing*: a window may show its workspace's buffers, buffers of no workspace, and its
    workspace's guests (`set_window_buffer`, `check_window_invariants`).
  - *Going to a buffer* (`switch_to_buffer`, so `C-x b`, `find-file`, jumps): a guest of
    the current workspace is shown here, not in its own workspace's frame. The guest stays in
    the workspace's most-recently-used list, so `C-x b` offers it after the window moved on.
    `SPC b [` / `]` still cycle through the workspace's own buffers.
  - *Killing*: a killed buffer leaves every guest list, and every window showing it, in any
    workspace, shows its next buffer, as before. Closing the owning workspace kills the
    buffer; the other frame's window then shows its next.
  - *Moving* a guest to the workspace it is a guest of (`workspace-move-buffer`) makes it
    that workspace's own.
  - *The session*: a workspace writes `(guests (W B) ...)`, the owner's place in the row
    and the buffer's among its kept buffers; a window shows guest `g` as buffer
    `buffers.len() + g`. Restoring makes every workspace's buffers first, then the windows.
    A build without guests reads such a window as one whose buffer was not restored and
    shows the workspace's first buffer. The format version stays 1.
- **Pages and PDFs** a host shows are in one place only (WIN-0017), so a new frame made on
  one still moves it, as WIN-0018 did. A buffer of no workspace is shown and stays where it
  is. Terminals are guests like text: both frames show the one terminal, whose pty takes the
  size of the frame that last drew it.
- **Cascade:** the new frame's place is the focused frame's moved `FRAME_CASCADE` (30)
  points right and down, same size, when the focused frame's place is known; the shell
  already opens a frame's OS window at the frame's rect (`open_window`). A tiling window
  manager (aerospace) may place it anyway.
- **Alternatives:** buffers shared by two workspaces (the tree gives a node one parent; a
  buffer of no workspace is not saved in the session and is offered in every workspace); a
  fresh `*scratch*` in the new frame (the fallback allowed if guests broke the session,
  buffer lists or killing; they did not); a second buffer on the same file (two undo
  histories, two copies of the text).
- **Tests:** `core/tests/frames.rs` (`make_frame_opens_...`,
  `both_frames_show_the_buffer_each_with_its_own_point`,
  `killing_a_buffer_two_frames_show_leaves_each_its_next`,
  `a_guest_moved_to_its_workspace_is_its_own`, `a_new_frame_opens_offset_from_the_focused_one`,
  `the_session_keeps_a_buffer_two_frames_show`); `core/tests/session.rs` (stray guests are
  passed over); `engine/tests/frames.rs`.

## WIN-0021 A windowed test of frames

- **Date:** 2026-11-19
- **Context:** WIN-0018's frames were tested in the core and the engine only; nothing
  checked that the shell opens an OS window per frame, draws each, places a page in the
  right one and closes one.
- **Decision:** the script's `frames <n>` condition (`shell/src/script.rs`): the editor has
  n frames, the shell an OS window for each, and a frame was drawn for each window since it
  opened. In an invisible run (WV-0058) every window is occluded, so the GPU presents
  nothing: a frame built for the window's size and given to the surface counts as drawn.
  `print frames` adds each window's frame and count. `placed` is per frame now: each
  frame's last frame must be of its own workspace's windows, and a page's view is checked
  against the window of the frame that shows its workspace (it checked only the engine's
  current view, which after drawing several frames is the last one drawn). `frame
  <file.bmp>` draws the focused frame.
- **The test:** `shell/tests/web.rs`, `frames_open_draw_take_a_page_with_them_and_close`
  (`just test-web`): `C-x 5 2` opens a second window and both draw (and each frame draws
  itself into a picture); a page is opened, and `C-x 5 2` on it moves it to a third frame
  (WIN-0020), where it is placed in that frame's window; `C-x 5 o` goes round to the first;
  `C-x 5 0` closes it, and its OS window goes.
- **Not done:** frames on displays of different scales in a windowed run (one display in
  a test); the window manager's placement of a new window is not checked.


## WIN-0022 A restored split keeps what resizing may make

- **Revised by WIN-0024:** resizing no longer makes a window under 0.04, and the floor below
  is gone.

- **Date:** 2026-11-22
- **Context:** the session property test (`core/tests/session.rs::a_restored_session_is_the_session`)
  found a layout that `enlarge-window` makes in a small split (a window of half an even
  share, under 0.04 of the area, as `Layout::resize` allows) and that the restore then
  balanced.
- **Decision:** the restore's floor in a split too small for 0.04 each is what resizing
  leaves there, half of `E / N`; elsewhere 0.04 as before (spec/core/windows.md#R66). The
  case is kept in `core/tests/session.proptest-regressions`.
- **Alternatives:** holding `resize` to 0.04 always (a small split could then not be
  resized at all).
- **Tested:** `core/tests/session.rs::a_restored_session_is_the_session`.

## WIN-0023 Stepping and killing pass over buffers another window shows (revises WS-0012's cycling)

- **Date:** 2026-11-25
- **Context:** the owner: when he closes or kills a buffer, the window often shows a buffer
  that is already open in another window; with several windows, `s-j` / `s-k` should cycle
  through the other buffers, and a closed buffer's window should take one that is not open
  in a window, unless there are too few buffers. WS-0012 cycled in creation order and
  ignored other windows; a killed buffer's window took its previous buffer or the
  workspace's most recently used one, shown elsewhere or not.
- **Decision:** as Emacs. Each window keeps the buffers it showed (`window-prev-buffers`,
  as it did) and those `previous-buffer` went back from (`window-next-buffers`, new).
  `previous-buffer` and `next-buffer` pick as `switch-to-prev-buffer` and
  `switch-to-next-buffer` do: the window's own history first, then the workspace's buffers
  (its most-recently-used order, reversed when stepping back), names starting with a space
  left out. `quit-window` and every window of a killed buffer (`kill-buffer`,
  `kill-current-buffer`, `:bd`, a package removing its buffer) pick as
  `switch-to-prev-buffer` does when burying or killing, which is what Emacs's
  `replace-buffer-in-windows` does; the selected window picks first and that is the
  workspace's new current buffer. Emacs's option `switch-to-prev-buffer-skip` says which
  windows count: `this` here by default, the owner's preference (Emacs's default is `nil`);
  `visible`, `0`, `t` and `nil` as Emacs's, a workspace a frame shows standing for a visible
  frame. When every candidate is passed over, the first is shown after all, so two buffers
  in two windows still alternate. Only these automatic choices pass over anything:
  `switch-to-buffer`, its pickers, `:b`, `SPC b l`, bookmarks and `find-file` show what is
  asked for (spec/core/windows.md#R87). vc's message buffers and helia's query buffers no
  longer pick `last_buffer` themselves before they go; their removal picks.
- **Alternatives:** keep the creation-order cycle and only skip visible buffers in it
  (simpler, but not Emacs's, and `previous-buffer` would not go back through what the
  window showed); `other-buffer` for killed buffers (the workspace's most recent buffer
  first): Emacs's `kill-buffer` goes through the window's history first, and so does this.
- **Not done:** a function as the option's value, `switch-to-prev-buffer-skip-regexp`
  (spec D8). The count of one `next-buffer` is held to 100 steps.
- **Tested:** `core/tests/buffer_switching.rs`; `core/tests/windows.rs::killing_a_buffer_gives_every_window_that_showed_it_another`
  now expects the second window to pass over the buffer the first took.

## WIN-0024 No live change makes a window under 0.04, and the restore counts what a child holds (revises WIN-0022)

- **Date:** 2026-11-26
- **Context:** `core/tests/session.rs::a_restored_session_is_the_session` failed on main,
  not every run (case 12c85f14 in `core/tests/session.proptest-regressions`): rows split
  0.4, 0.1, 0.8, then a column 0.1 and a row 0.1, `C-x ^`, and a split 0.1. `Layout::resize`
  held each sibling to `min(0.04/E, 0.5/children)` of the split (WIN-0022's floor, `E` the
  split's extent), so in a split of two windows 0.108 high, room enough for 0.04 each, it
  left the lower one 0.027. The split after it put three windows in 0.108, and the restore,
  keeping `floor(E / 0.04)` children, dropped one. The same gap was open in two more ways:
  a sibling that holds a split along the same axis shrank as a whole with nothing keeping
  its windows at 0.04, and `balance-windows` gave equal shares whatever a child held (13 rows
  inside half the area are each under 0.04).
- **Decision:** one rule, R21, for the live editor and the restore. `Layout::resize` holds
  each sibling to the share at which its smallest window is 0.04 when it is scaled as a whole
  (`Layout::min_extent`, as dragging an edge already did); a window already smaller is not
  made smaller still. `balance-windows` (and evil's balancing after a split or a delete, and
  `move_to_edge`) and `balance-window-edge` give equal shares unless a child needs more, and
  then that child its need and the others equal parts of the rest (`layout::fair_shares`).
  The restore computes each child's need (`saved_least`: 0.04 for a window, the sum along the
  split's axis, the largest across it), keeps children from the first while their needs fit,
  and re-shares a split with a child under its need the same way, so the windows inside keep
  0.04 and none is dropped while the area holds them. WIN-0022's half-share floor is gone
  from both sides: no live change makes a small split any more.
- **Alternatives:** keep resize's floor and make the restore take any layout the live editor
  can make (it would then have to keep windows of any size, R21 meaningless); enforce only in
  `resize` (balancing would still make layouts the restore re-shares).
- **Tested:** `core/tests/session.rs::a_window_enlarged_in_a_small_split_survives_a_restore`
  (fails on main), `core/tests/frames.rs::a_nested_split_saved_too_small_keeps_its_windows`,
  `core/src/window/layout.rs`'s `resizing_does_not_squeeze_the_windows_inside_a_sibling`,
  `balancing_keeps_windows_in_nested_splits_at_the_minimum`,
  `fair_shares_are_equal_unless_a_child_needs_more`; the property test at 3000 cases, run
  repeatedly.
