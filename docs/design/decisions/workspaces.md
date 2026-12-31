# Decisions: workspaces and the mode line

Same format as `../decisions.md`. The request: "Cmd + h j k l should move between tabs. Vim
like motion between workspaces", and, asked what the four directions mean, a 2D grid of
workspaces. The model for the other keys is the owner's `keybinds.el`, where tab-bar tabs are
workspaces (tabspaces) under `SPC TAB …`.

## WS-0001 A workspace is a container under the root that holds its buffers

- **Date:** 2026-11-14
- **Decision:** A workspace is a container node whose parent is the root. The text nodes below
  it are its buffers. Its id is the node's id. The editor keeps, per workspace, what the tree
  has no place for yet: the cell `(column, row)`, the buffer it shows, its most-recently-used
  buffer order, whether it was given a name, and whether a move created it (WS-0003). The node's
  name is the workspace's name. The editor has one current workspace, and the current buffer is
  always the buffer that workspace shows. There is always at least one workspace.
- **The minibuffer** stays a text node directly under the root and belongs to no workspace.
- **API:** `Editor::current_workspace`, `workspaces` (creation order), `workspace_count`,
  `workspace_cell`, `workspace_cells`, `workspace_at`, `workspace_name`, `workspace_is_named`,
  `workspace_index`, `find_workspace`, `workspace_current_buffer`, `workspace_buffers`,
  `buffer_workspace`, `create_workspace`, `switch_to_workspace`, `move_workspace`,
  `rename_workspace`, `close_workspace`. Errors have the kind `workspace-error`.
  `Editor::create_buffer` now creates in the current workspace (it said "under the root").
- **Node ids.** `Editor::new` creates the first buffer, then the first workspace's node, and
  moves the buffer below it (`Tree::reparent`, new, used only there). So the first buffer is
  still node 1. The workspace is node 2, and every node created afterwards has an id one higher
  than before this change. Three existing tests named those ids or the tree's shape and were
  updated: `buffers_are_text_nodes_of_one_tree` (ids and the shape of the tree),
  `a_buffer_layer_shadows_global_in_that_buffer_only` (`buffer:2` became `buffer:3`),
  `find_file_reads_an_existing_file_into_a_new_buffer` (the parent is the workspace, not the
  root). Three more list commands or keys and gained the new ones:
  `commands_are_listed_with_honest_effect_classes`, `the_leader_map_reaches_existing_commands`
  and `where_is_reports_the_keys_of_a_command_in_every_layer`. The engine tests changed for
  the mode line are listed in WS-0008.
- **Cells are editor state, not node attributes.** Decision 0010 plans attributes on element
  nodes; the cell and the name belong there once they exist.
- **Alternatives:** workspaces as a list outside the tree (breaks "one tree": a buffer's
  workspace would not be visible in it); the workspace node created first (every buffer id in
  every existing test would shift).

## WS-0002 The grid is unbounded in every direction and does not wrap

- **Date:** 2026-11-14
- **Decision:** Columns grow to the right and rows grow downwards. Both are `i64` and may be
  negative: going left from column 0 arrives in column -1. There are no edges and no
  wrap-around, so a direction always means the same thing and a workspace never moves.
  Arithmetic saturates at the ends of `i64`.
- **Counts.** `3 s-l` (evil) or `C-u 3 s-l` goes three cells to the right in one jump. The
  cells passed over are not entered, so no workspaces are created in them. A negative prefix
  argument goes the other way and zero stays.
- **Alternatives:** a bounded grid (needs a size and a rule for the edges); wrap-around (with
  creation on entry there is nothing to wrap to).

## WS-0003 Moving into an empty cell creates a workspace; leaving it untouched removes it

- **Date:** 2026-11-14
- **Decision:** `workspace-left/down/up/right` into an empty cell create a workspace there with
  a new, empty `*scratch*`. So that wandering does not litter the grid, a workspace is removed
  again when it is left while it is pristine: a move created it, it has no name, it shows its
  one buffer, and that buffer is an empty, unmodified `*scratch*` that visits no file. "Left"
  is any way out: a move, a switch by name or number, `find-file` jumping to another workspace.
- **Consequences:** Typing and then undoing back to nothing makes the workspace pristine
  again. Killing all its buffers leaves a fresh scratch (WS-0004) and so also makes it
  pristine. A workspace made with `workspace-new` or `Editor::create_workspace` was asked for
  and is never removed this way, and neither is the first one.
- **Removal is not undoable**, like any node removal (FILES-0008).
- **Cost:** every visit to an empty cell uses two node ids (the container and its scratch
  buffer), and ids are never reused (A-0001), so the node table grows by two empty slots per
  visit. Nothing reclaims them.

## WS-0004 Buffer commands act on the current workspace

- **Date:** 2026-11-14
- **Context:** In the owner's tabspaces setup `SPC ,` and `SPC b b` list the workspace's
  buffers and `SPC b B` is "Buffer in ANY workspace".
- **Decision:** `switch-to-buffer` (`SPC ,`, `SPC b b`, `SPC TAB b`, `C-x b`), `kill-buffer`,
  `next-buffer` and `previous-buffer` (`SPC b ]`, `SPC b [`), `SPC b l`, `SPC x` and the
  fallback after killing a buffer use the current workspace's buffers and its own
  most-recently-used order. `Editor::recent_buffers` and `last_buffer` are the current
  workspace's. `Editor::buffers` and `find_buffer` still cover every buffer.
- **A name is looked up in the workspace.** `switch-to-buffer` with a name that only a buffer
  of another workspace has creates a new buffer here. Buffer names were not unique before
  (FILES-0003) and are not unique across workspaces: each has its own `*scratch*`.
- **Killing a workspace's last buffer** leaves a new empty `*scratch*` in that workspace,
  whether or not the workspace is current.
- **A file is visited by one buffer, in one workspace.** `find-file` of a file that a buffer
  of another workspace visits goes to that workspace and buffer and says
  `notes.txt is open in workspace 1,0`. A file nobody visits is read into the current
  workspace. This follows FILES-0001 (one buffer per file); the alternative, the same file in
  two buffers, would let them diverge.
- **`Editor::switch_to_buffer(id)` follows the buffer:** if it belongs to another workspace,
  that workspace becomes current. `open_file` behaves the same way.
- **`switch-to-buffer-any-workspace`** (`SPC b B`) lists every buffer as `workspace/buffer`
  (`0,0/*scratch*`, `notes/main.rs`), the current workspace's first.
- **Buffers outside every workspace.** `create_buffer_in` can still put a buffer directly
  under the root or in a host's own container. Such a buffer belongs to no workspace and is
  offered in all of them; showing it does not change the workspace. The commands never create
  one.
- **Not mapped:** `SPC b K` (kill other buffers in the workspace) and `SPC b C-k` (in all).

## WS-0005 Undo is per workspace: one log, one undo tree per workspace

- **Superseded (2026-11-15) by UT-0003** (docs/design/decisions/undo-tree.md): each buffer has its own
  undo tree over the one log, so undo in a buffer touches no other buffer of the workspace. The
  reasoning below about one tree with one position for two histories still holds and is why
  the trees are per buffer and not one tree that skips steps. Kept for the record.
- **Date:** 2026-11-14
- **Context:** A-0006 made the undo tree global. With workspaces, `u` after moving would undo
  an edit in a workspace that is not on screen.
- **Decision:** There is still one transaction log for everything. Each workspace has its own
  undo tree over it, and `undo`, `redo`, `undo_goto` and `Editor::undo_tree` use the tree of
  the current workspace. A transaction is recorded in the tree of the workspace that owns its
  buffer, whoever made it and whichever workspace was current at the time, so a Lisp command
  that finishes in the background after a move still lands in the right history. Buffers
  outside every workspace share one further tree. Closing a workspace drops its tree; its
  transactions stay in the log.
- **Why not one tree that skips other workspaces' steps.** That was the recommendation, as an
  extension of how undo passes over the steps of removed buffers (FILES-0008). It does not
  work for buffers that still exist. Take the steps A1 (workspace A), C1 (workspace C), A2
  (A), in that order on one path. Undo twice in A: A2 is undone, C1 is passed over, A1 is
  undone, and the tree's position is now the root. In C, undo finds nothing above the root, so
  C1 can no longer be undone; and the next edit in A branches from the root and leaves C1
  applied on a dead branch. The tree's meaning ("the path from the root to here is what is
  applied") cannot hold for two workspaces with one position. Skipping is sound for a removed
  buffer only because nothing of it is ever replayed again. That mechanism is kept as it is,
  inside each workspace's tree.
- **What it builds on instead:** the prompt already has an undo tree of its own that is
  swapped in while it is open (MB-0004). A workspace's tree is swapped in the same way when
  the workspace becomes current, and while a prompt is open the swap is applied to the tree
  the prompt set aside.
- **Each buffer's transactions are in exactly one tree**, because a buffer never changes
  workspace (there is no command to move one). So within a tree a buffer's edits are still
  undone strictly as a stack, which FILES-0002 (the modified flag) relies on.
- **Consequence for invariant 3 and A-0006:** one log, as before. A step that edits buffers of
  two workspaces (one Lisp invoke could) becomes one step in each workspace's tree and is
  undone separately in each. Within a workspace a step that spans buffers is still atomic.
- **Checked by** `undo_only_affects_the_current_workspace`,
  `an_edit_to_a_buffer_of_another_workspace_joins_that_buffers_history`, the property test
  `buffers_partition_the_history` (once `workspaces_partition_the_buffers`; typing, undo and redo never change a buffer of another
  workspace) and the integration test with the real Lisp runtime.

## WS-0006 Names, order, commands and keys

- **Date:** 2026-11-14
- **Names.** A workspace is called by its cell, `column,row` (`0,0`, `-1,2`), until
  `workspace-rename` gives it a name. Names are unique. A name that reads as a cell is
  refused, so a name can never collide with an unnamed workspace. An empty name takes the name
  away. The cell never changes.
- **Order.** `workspace-next`, `workspace-previous` and `workspace-select` use the order of
  creation, so a number keeps meaning the same workspace until one before it is closed. The
  mode line shows that number.

  | Command                           | Effect     | Keys                             |
  |-----------------------------------|------------|----------------------------------|
  | `workspace-left`                  | `local`    | `s-h` (global)                   |
  | `workspace-down`                  | `local`    | `s-j` (global)                   |
  | `workspace-up`                    | `local`    | `s-k` (global)                   |
  | `workspace-right`                 | `local`    | `s-l` (global)                   |
  | `workspace-switch`                | `local`    | `SPC TAB TAB`                    |
  | `workspace-new`                   | `local`    | `SPC TAB n`                      |
  | `workspace-close`                 | `local`    | `SPC TAB d`, `SPC TAB k`         |
  | `workspace-close-discard-changes` | `external` | none (run after a yes)           |
  | `workspace-rename`                | `local`    | `SPC TAB r`                      |
  | `workspace-next`                  | `local`    | `SPC TAB ]`                      |
  | `workspace-previous`              | `local`    | `SPC TAB [`                      |
  | `workspace-select`                | `local`    | `SPC TAB 1` … `SPC TAB 9`        |
  | `switch-to-buffer`                | `local`    | also `SPC TAB b`                 |
  | `switch-to-buffer-any-workspace`  | `local`    | `SPC b B`                        |
  | `save-buffers-kill-terminal`      | `external` | also `C-x C-c` (global); `s-q` until decision 0027 |

- **The movement keys are in the `global` layer**, so they work in every evil state, with evil
  off, and `describe-key` explains them like any key.
- **`workspace-new`** takes the nearest free cell to the right of the current workspace, in
  its row.
- **`workspace-close`** removes the workspace with its buffers and goes to the most recently
  used other workspace. Buffers live in their workspace here, so the owner's `SPC TAB d`
  (close tab) and `SPC TAB k` (close workspace and kill its buffers) are the same command. If
  the workspace holds buffers with unsaved changes to their files, it asks, and a yes runs
  `workspace-close-discard-changes`, declared `external` for the reason FILES-0009 gives for
  `kill-buffer-discard-changes`. The only workspace cannot be closed.
- **Commands that read a name take it as an argument** and prompt only without one, like
  `find-file`, so the prompt's answer runs the same named command.
- **Not mapped:** `SPC TAB p` (project workspace), `SPC TAB s`, `SPC TAB l` (save and restore
  a session), `SPC TAB S` (discover projects).

## WS-0007 What is per workspace and what is global

*Revised by UT-0003: the undo tree is per buffer, not per workspace.*

- **Date:** 2026-11-14
- **Per workspace:** its buffers, the buffer it shows, the buffer order, the undo tree. Point
  is per buffer, as before.
- **Global:** the kill ring, the prefix argument, the echo message, the
  keymaps, the minibuffer and the file associations.
- **The evil state stays with its buffer** (EV-0011; until then the editor had one state and
  it went along). Moving arrives in the state of the buffer the workspace shows, and coming
  back finds insert state or a visual selection as it was left. A pending operator, a pending
  character read and a typed count are dropped by the move.
- **While a prompt is open, workspaces cannot be switched.** The movement keys and the other
  switching commands fail with `minibuffer-active`, as `switch_to_buffer` does, and no
  workspace is created. The prompt stays open. Removing the workspace a prompt came from is
  still possible through the API; the prompt then returns to the workspace that becomes
  current.

## WS-0008 The mode line and the workspace map are drawn by the engine

- **Date:** 2026-11-14
- **Context:** Decision 0009: everything a front end needs is driven by editor state and drawn
  by the engine. FILES-0014 listed the missing mode line.
- **Decision:** `engine/src/view.rs` draws a one-line mode line above the echo area (and above
  a prompt's candidate rows):

  ```
  NORMAL  main.rs [+]  ~/proj/src/main.rs  12:5              2/5 notes [1,0] ▫▪▫▫▫
  ```

  Left: the evil state (`NORMAL`, `INSERT`, `VISUAL`, `V-LINE`; nothing with evil off), the
  buffer's name, `[+]` if it is modified, its file with the home directory as `~`
  (`Editor::buffer_file_display`, new), and `line:column` of point (line from 1, column from
  0, in characters). Right: the workspace's number among the workspaces, its name if it has
  one, its cell, and a map. While a prompt is open the line describes the buffer the prompt
  was opened from.
- **The map** is a fixed window of the grid, five columns by three rows of small squares with
  the current workspace in the middle: the current one in the cursor colour, other workspaces
  dark, empty cells light. It shows what the four keys lead to. Workspaces further away are
  not on it; the `2/5` says how many there are.
- **Cheap to lay out.** The map is one pass over the workspaces and fifteen rectangles, with
  no text. The two strings change rarely and are cached by content like buffer lines (B-4).
  The position changes with every move, so it is drawn from single cached characters
  (`0`-`9`, `:`): moving point or typing shapes nothing for the mode line
  (`moving_point_shapes_nothing_for_the_mode_line`).
- **Measured only roughly:** in a debug build on an Apple M1 Pro, the median scene-building
  time of `examples/snapshot` while typing was about 616 µs with the mode line and between
  521 and 603 µs over three runs with its drawing switched off. No release measurement was
  made and nothing was added to `docs/design/measurements.md`, which this work could not edit; the
  bench should be rerun.
- **The evil state left the echo area.** `-- INSERT --` is gone; the echo area shows pending
  keys and messages only.
- **Layout.** The mode line takes one text row. It is left out when the frame has no text row
  to spare for it, and a prompt's candidates give way before it does.
- **Colours.** `Theme` has no new field (it is a public struct with public fields). The band
  is `Theme::mode_line_background()`, derived from the echo area's colours.
- **For a front end:** `Renderer::mode_line()` reports where the line and the map's cells were
  drawn (`ModeLine`, `MapCell`, `MapCellState`). Nothing in `shell/` changed for this.
- **Existing engine tests that changed:** the two that looked for the evil state in the echo
  area (`echo_text_shows_the_evil_state`, `echo_area_shows_the_evil_state`) now look for it in
  the mode line and check that the echo area stays empty. Two that bound the lines shaped by
  a first frame allow for the mode line's strings (`only_visible_lines_are_shaped`,
  `a_huge_buffer_shapes_only_its_visible_lines`). The short-frame prompt test expects two
  candidate rows where it expected three, the third being the mode line. The prompt cursor
  test counts the map's current cell among the pixels in the cursor colour.
- **Not updated:** `docs/engine.md` describes the echo area and says nothing of a mode line.
  It was outside what this work could edit.

## WS-0009 macOS: no default menu, so Cmd+H reaches the editor

- **Date:** 2026-11-14
- **Context:** winit 0.30.13 gives a macOS application a default menu
  (`platform_impl/macos/menu.rs`): About, Services, Hide (key equivalent Cmd+H), Hide Others
  (Cmd+Option+H), Show All and Quit (Cmd+Q). AppKit offers a key press with Command to the
  menu's key equivalents before the window's view gets it as `keyDown:`, so Cmd+H hid the
  application and never became a key event.
- **Decision:** `EventLoopBuilderExtMacOS::with_default_menu(false)` in `shell/src/app.rs`.
  `app_state.rs` then never calls `menu::initialize`, there is no menu, and Command chords go
  to the view, which reports them as `KeyboardInput` like any key. No new dependency.
- **Cmd+Q** went with the menu, so `s-q` is bound in the `global` layer to
  `save-buffers-kill-terminal`, which moved from the evil commands to the file commands so
  that it exists with evil off too. Quitting therefore goes through the existing request path
  and asks about unsaved changes, which the menu's `terminate:` never did.
  **Superseded for `s-q` by decision 0027:** it does nothing, as in the owner's ui.el;
  `C-x C-c` and `SPC q q` quit.
- **Cmd+J, Cmd+K, Cmd+L** have no key equivalent in winit's menu. **Cmd+W and Cmd+M** are
  items of a Window menu, which winit does not create, so they were not intercepted before
  and are not now; they are unbound keys.
- **Lost with the menu:** the About panel, the Services menu and Hide Others.
- **Verified:** by reading winit's source for the version in `Cargo.lock`; by the key
  translation table (`s-h`, `s-j`, `s-k`, `s-l`, `s-q` from winit's key types) and
  `command_chords_reach_the_workspace_commands`; by a window run with
  `--bench-script "s-l s-h"`, which injects chords after translation and so exercises the
  window, the commands and the mode line, but not the path from the keyboard.
- **Not verified:** that a physical Cmd+H now arrives as a key event, and that a physical
  Cmd+Q quits. That needs a person at the keyboard. System-wide shortcuts (Cmd+Tab,
  Cmd+Space, Mission Control) are taken by macOS before any application and are not affected.
- **Alternatives:** building a menu without the Hide key equivalent (needs `objc2-app-kit` as a
  direct dependency and `unsafe`, which is forbidden here); rebinding to keys macOS does not
  claim (not what was asked for).

## WS-0010 Lisp sees buffers, not workspaces

- **Date:** 2026-11-14
- **Decision:** The wire protocol is unchanged. Buffer ids are node ids and stay valid across
  workspaces; an `invoke` carries the id of the buffer current where the command was run, and
  `ops` and `query` address any buffer by id whichever workspace is current. Lisp cannot ask
  about or change workspaces, except by running the native commands where it can run commands.
- **What protocol v2 would need:** queries for the list of workspaces (id, name, cell, the
  buffer shown), the current workspace and the workspace of a buffer; operations to switch,
  create at a cell, rename and close a workspace and to create a buffer in a given workspace;
  the workspace id in an `invoke`'s context; a hook when the current workspace changes. With
  decision 0010 these become ordinary node queries and attributes instead of special cases.

## WS-0011 Not done

- **Date:** 2026-11-14
- Session save and restore; project discovery and project workspaces.
- Moving a buffer to another workspace, moving a workspace to another cell, swapping cells.
- A view of the whole grid; the map shows five by three cells.
- Scroll position per workspace: the view keeps one scroll offset and resets it when the
  buffer shown changes, as it did for a change of buffer before.
- Telling the Lisp runtime about workspaces (WS-0010).
- A mode line that Lisp or a theme can configure.

## WS-0012 Workspaces are a row, made only on request (supersedes WS-0002, WS-0003 and the grid of WS-0001, WS-0006, WS-0008)

*Revised by decision 0035 (the core binds none of `s-h/j/k/l/H/L`; they are the owner's
configuration) and by WIN-0013 (`workspace_cell` and `workspace_cells` are gone).*

- **Date:** 2026-11-15
- **Context:** The owner, having tried the grid: "cmd+h/j/k/l does work. But I guess by default
  there should be one workspace. Or however many a user has created. I imagine that this
  should also be persisted across sessions. Then cmd+h/j/k/l should swap between workspaces".
  And on the keys: "I'd like edom to have this kind of scheme where there is some notion of
  space, and some notion of cycling things in that space. Then separately, there are binds for
  visually navigating between windows", "cmd+j/k switch between buffers in a workspace.
  cmd+h/l moves between work spaces", "I don't ever really use M-j or M-k for scrolling so
  those can be removed and reused".
- **Decision:** The workspaces stand in a row, in an order. `Editor::workspaces()` is that
  order, and it is the order of the editor's list; there are no cells. A workspace exists
  because it was asked for: nothing is created by moving and nothing is removed by leaving.
  There is one workspace in a new editor.

  | Keys                         | Command                                 | What it does                            |
  |------------------------------|-----------------------------------------|-----------------------------------------|
  | `s-h`, `s-l`                 | `workspace-left`, `workspace-right`     | the workspace before, after this one    |
  | `s-j`, `s-k`                 | `next-buffer`, `previous-buffer`        | the workspace's next, previous buffer   |
  | `s-L`, `SPC TAB n`           | `workspace-new`                         | make one after this one and go there    |
  | `s-H`                        | `workspace-new-left`                    | make one before this one and go there   |
  | `SPC TAB ]`, `SPC TAB [`     | `workspace-next`, `-previous`           | as before, in the row's order, wrapping |
  | `SPC TAB 1` … `9`            | `workspace-select`                      | by place in the row                     |
  | `SPC TAB TAB`, `r`, `d`, `k` | `workspace-switch`, `-rename`, `-close` | unchanged                               |
  | none (`M-x`)                 | `workspace-move-left`, `-right`         | move this workspace along the row       |

  All in the `global` layer except the `SPC TAB` ones, so they work in every evil state and
  with evil off. `s-L` is the chord Cmd+Shift+l.
- **The ends.** `s-h` and `s-l` do not wrap. Where there is no workspace nothing happens and
  the echo area says "No workspace to the right; s-L makes one". The command still succeeds:
  it is not an error to be at the end. With a count, `3 s-l` goes three places or, if there
  are not three, nowhere. `SPC TAB ]` and `[` wrap, as tab-next does.
- **No gaps.** A row has no empty places, so "the neighbour in a direction" is the next
  workspace in the order. The question the grid raised does not come up.
- **Names.** A workspace without a name is called by its number in the row, from 1, and the
  number follows it when the row changes (the node is renamed). A name that reads as a number
  is refused.
- **Cycling buffers.** *Revised by WIN-0023: `next-buffer` and `previous-buffer` pick as
  Emacs's, from the window's history and passing over buffers another window shows.*
  `s-j` and `s-k` show the workspace's next and previous buffer in the
  selected window. The order is the order the buffers were created in and it wraps. Cycling
  does not reorder it, so going round visits every buffer once; the most-recently-used order,
  which `switch-to-buffer` offers and `SPC b l` uses, is updated as by any switch. Only
  buffers a workspace offers are in the cycle: its own and those of no workspace. The
  minibuffer is never among them, and there are no other internal buffers. `next-buffer` and
  `previous-buffer` are now defined with the workspaces, with evil on or off (`SPC b ]` and
  `SPC b [` still run them).
- **`M-j` and `M-k`** no longer scroll and are unbound (`<next>` and `<prior>` still scroll by
  a line). Window keys are in `windows.md`, WIN-0006.
- **API.** `create_workspace(index) -> NodeId` (at a place in the row, not made current),
  `step_workspace(by) -> Result<Option<NodeId>>`, `shift_workspace(id, by)`. Gone:
  `move_workspace`, `workspace_at`, `create_workspace(column, row)`. `workspace_cell` and
  `workspace_cells` remain and report `(index, 0)`, so the engine's grid map draws the row
  until it is changed.
- **For the engine** (`engine/src/chrome.rs`, `view.rs`): the mode line's map is a 5 by 3 grid
  centred on the current workspace. It should become a row: one mark per entry of
  `Editor::workspaces()`, the one equal to `current_workspace()` highlighted, with
  `workspace_index`, `workspace_count`, `workspace_name` and `workspace_is_named` for the
  text. The cell in square brackets (`[1,0]`) has no meaning any more.
- **Core tests rewritten** in `core/tests/workspaces.rs`:
  `a_new_editor_has_one_workspace_at_the_origin_holding_the_first_buffer` (now
  `a_new_editor_has_one_workspace_holding_the_first_buffer`),
  `the_four_keys_move_through_the_grid_and_create_workspaces_on_entry` (now
  `cmd_shift_l_and_h_make_workspaces_and_cmd_l_and_h_step_through_the_row`),
  `the_grid_is_unbounded_in_every_direction_and_does_not_wrap` (now
  `the_row_has_two_ends_does_not_wrap_and_nothing_is_made_by_moving`),
  `leaving_a_pristine_workspace_that_a_move_created_removes_it` and
  `a_workspace_with_another_buffer_or_a_name_is_not_pristine` (now
  `a_workspace_stays_until_it_is_closed`), `counts_move_several_cells_in_one_jump` (now
  `counts_step_several_places_or_not_at_all`),
  `movement_works_in_every_evil_state_and_in_emacs_mode` (now
  `the_command_keys_work_in_every_evil_state_and_in_emacs_mode`),
  `workspace_new_takes_the_nearest_free_cell_to_the_right` (now
  `workspace_new_goes_to_the_right_of_the_current_one`),
  `next_previous_and_select_use_creation_order` (now
  `next_previous_and_select_use_the_order_of_the_row`). New:
  `cmd_j_and_k_cycle_through_the_workspaces_buffers`, `a_workspace_moves_along_the_row`. The
  other tests there kept their meaning and changed `s-l` to `s-L` where they meant "make a
  workspace", cells to places, and names such as `0,0` to `1`. The property test steps with
  all six Command keys and checks places and numbered names.
- **Tests outside `core` that assert the old behaviour** and were not touched here:
  `engine/src/view.rs` (around lines 1234, 1342, 1365, 1411: the map and `s-j`/`s-k`; 1708
  and 1720: `M-j`/`M-k` scrolling), `engine/src/render.rs` (761), `engine/src/engine.rs`
  (386), `engine/tests/headless_frames.rs` (116, `M-j`), `shell/src/keys.rs` (237),
  `tests/integration/tests/workspaces.rs`. Each uses `s-l` to make a workspace, or a cell.

## WS-0013 The session: what survives a restart

- **Date:** 2026-11-15
- **Decision:** `Editor::session() -> SavedSession` takes, and
  `Editor::restore_session(&SavedSession) -> Vec<String>` rebuilds, the row of workspaces.
  `save_session(path)` and `load_session(path) -> SessionLoad` write and read it as text
  through the editor's file access (`core/src/fs.rs`): the atomic write of the file commands,
  a bounded read, and a new `FileSystem::create_dir_all` for the directory (with a default
  that refuses, so other implementations still compile). `Editor::new()` reads and writes
  nothing. Code: `core/src/session.rs`, tests in `core/tests/session.rs`.
- **What is kept:** the order of the workspaces, their names, which one is current; per
  workspace its buffers in creation order, the most-recently-used order, the window layout
  with shares (as whole millionths), the selected window, and per window its buffer, point
  and scroll position; per buffer its name, its point and what brings it back.
- **What brings a buffer back.**
  - A buffer that visits a file: the path. The file is read again on restore. Unsaved changes
    are not kept: quitting already asks about them, and a session that silently carried edits
    the file does not have would be a second, hidden place where text lives.
  - A page buffer: the URL. On restore the buffer comes back empty and read-only, and the fetch
    starts on a background thread when a window of the current workspace first shows it
    (at restore for the current workspace, on arrival for the others). Nothing is fetched on
    the editor's thread, and a session with twenty pages does not start twenty requests.
    History within the page buffer is not kept.
  - A buffer with neither (`*scratch*`, a named buffer): its text, up to
    `SESSION_TEXT_LIMIT` (256 KiB) per buffer. A longer one is written as `(too-large)` and
    comes back empty, with a note. Scratch text is where unsaved thoughts live, so it is
    kept; the cap keeps the file readable and the save cheap.
  - Not kept: the minibuffer, buffers that belong to no workspace, a rendered form that came
    from neither a page nor a file, undo history, the kill ring, the evil state, window
    configuration history, the sizes a host reported.
- **The format** is one s-expression in the wire protocol's syntax
  (`edom_protocol::Sexp`), written with line breaks:

  ```
  (edom-session
   (version 1)
   (current 0)
   (workspace
    (name "writing")
    (buffers
     (buffer (name "notes.txt") (file "/home/me/proj/notes.txt") (point 8))
     (buffer (name "*scratch*") (text "hello") (point 5)))
    (recent 0 1)
    (selected 0)
    (windows
     (split columns
      (700000 (window (buffer 0) (point 8) (start 0)))
      (300000 (window (buffer 1) (point 5) (start 0)))))))
  ```

  Fields are found by name. One this build does not know is passed over, a missing one gets a
  default, and a buffer of an unknown kind is left out. `(version N)` with `N` above
  `SESSION_VERSION` is not read at all.
- **Restoring never fails as a whole.** A file that is gone, unreadable, too large or not
  UTF-8 is left out with a note ("notes.txt was not restored: ..."); a window that showed it
  shows another buffer of its workspace; a workspace left with nothing gets an empty
  `*scratch*`; an index out of range falls back; a name that cannot be given is dropped with
  a note. A session file that is missing means a first start and says nothing. One that
  cannot be read or parsed, holds no workspace, or is from a newer version leaves the editor
  as it is, with one note, which is also the echo-area message. For a newer version
  `SessionLoad::newer_version` is set so that the host does not write over it.
- **Restoring replaces** the editor's workspaces, with their buffers and undo histories,
  without asking. It is meant for startup. It refuses while a prompt is open.
- **Files are read on the caller's thread** at restore, each bounded by the file size limit
  (8 MiB). That is the one thing here that can take time; nothing else waits.
- **Knowing when to save.** `session_generation()` is a number that changes when a
  workspace or buffer is made, removed, renamed or switched to, a window layout changes, or
  text is edited (it is the sum of three counters the editor keeps anyway). Moving point and
  scrolling alone do not change it; they are in the session whenever it is taken.
  `session_is_dirty()` compares it with its value at the last save or load. The core reads
  no clock.
- **Checked by** `a_session_comes_back_through_text`,
  `a_file_that_is_gone_is_left_out_and_said`,
  `a_missing_unreadable_or_newer_session_file_starts_fresh`,
  `unknown_fields_are_passed_over_and_missing_ones_get_defaults`,
  `a_page_comes_back_by_its_url_and_is_fetched_when_first_shown`,
  `saving_goes_through_the_file_system_and_clears_the_dirty_flag` and the property
  `a_restored_session_is_the_session` (restoring a session gives an editor whose session is
  equal, through text and through a file).
- **Alternatives:** keeping unsaved changes of file buffers (auto-save by another name; it
  needs a rule for a file that changed on disk meanwhile); fetching every page at restore
  (network traffic nobody asked for); JSON or a binary format (a second syntax in the project,
  or not readable by hand).

## WS-0014 What the shell has to do for the session

- **Date:** 2026-11-15
- Nothing in `shell/` was changed. To wire it:
  - **Where:** `~/Library/Application Support/edom/session.sexp` (under the application's
    name once it has its final one). `save_session` creates the directory.
  - **Start:** unless `--no-session` is given, or the run is a bench or scripted run
    (`--bench-keys`, `--bench-script`), call `editor.load_session(path)` after the file
    system, fetcher and page parser are installed and before anything else. Then open the
    files named on the command line with `open_file`, in order: a file a restored buffer
    already visits is gone to in its workspace, any other is read into the current workspace,
    and the last one named is current. With `--no-session` nothing is loaded and nothing is
    saved.
  - **Saving:** after serving input, if `editor.session_is_dirty()` and the editor has been
    idle for a moment (the shell owns the clock; a second or two), call
    `editor.save_session(path)`. On quit, when the quit request is taken, save
    unconditionally, so that points and scroll positions are current. If
    `SessionLoad::newer_version` was set at start, do not save in that run.
  - **Cost:** a save builds the text and does one atomic write with a flush, about what a file
    save costs (the 18 ms recorded for it). Saving when idle keeps that out of a key's frame;
    it is still on the editor's thread. Not measured.
  - **Tests and benches** must not point at the real file. Nothing in `core` knows the path:
    it is always the caller's argument, and `Editor::new()` touches no disk.

## WS-0015 Not done (replaces WS-0011)

- **Date:** 2026-11-15
- Project discovery and project workspaces; moving a buffer to another workspace.
- The row drawn in the mode line (WS-0012); the shell's side of the session (WS-0014).
- Unsaved changes of file buffers, page history and undo history in the session.
- Saving the session off the editor's thread.
- Telling the Lisp runtime about workspaces (WS-0010).

## WS-0016 The row is drawn at the end of the echo line

- **Date:** 2026-11-15
- **Context:** The grid map was in the mode line. There is a mode line per window now
  (WIN-0013), and the row of workspaces is the editor's, not a window's.
- **Decision:** One indicator, at the right end of the echo line: a mark per workspace in
  the row's order, each saying the workspace's name or, without one, its number, the
  current one on the cursor's colour. Elements `workspaces > ws(.current)` in `ui.css`,
  filled by `engine/src/chrome.rs` from `Editor::workspaces`, `workspace_name` and
  `current_workspace`; `Renderer::workspace_marks` says where they were drawn.
- **Why there.** It stays in one place whichever window is selected and however the
  windows are split, it costs no row, and a narrow window cannot cut it off. Emacs's way
  (global information repeated in, or moved to, a mode line) would make it jump on every
  `C-h`/`C-l`. A status line of its own would cost a row for a handful of characters.
- **What it costs the echo line.** Messages and a prompt's input share the line with it and
  are cut off before it. The echo area is no longer empty when there is nothing to say.
- **Many workspaces.** At most nine are named (`MAX_WORKSPACE_MARKS`), those around the
  current one, and `…` stands for the rest at either end.
- **Cost:** stepping to another workspace restyles the two marks concerned. The row is
  compared with the editor every frame, which allocates a short list of names.
- **Alternatives:** the selected window's mode line (WIN-0010 item 6 suggested it); every
  mode line; a separate bottom status line.

## WS-0017 The shell's side of the session

- **Date:** 2026-11-15
- **Decision:** WS-0014 is built in `shell/src/session.rs`, with these particulars.
  - **Where:** `~/Library/Application Support/edom/session.sexp`, or the file given with
    `--session-file`. `--no-session` restores and saves nothing, and neither does a run
    with `--bench-keys`, `--script` or `--exit-after-ms`, whatever else is given.
  - **Start:** the session is restored when the window has been created, not before the
    event loop starts, because only then is it known whether there are web views, and a
    restored page is opened where pages are shown (WIN-0016). The files named on the
    command line are opened after it, in the current workspace. Without a session they
    are opened before the window, as they were.
  - **Saving:** `SessionSaver` saves when `Editor::session_generation` differs from the one
    last saved and no key or click has arrived for one second (`IDLE`), and once more when
    the event loop ends, however it ended (`s-q`, `SPC q q`, the close button), waiting for
    the file. A file from a newer version is never written.
  - **Threads:** `Editor::session()` is taken on the editor's thread; turning it into text
    and writing it (a temporary file beside the target, flushed, renamed) happen on a
    writer thread. Sessions that pile up are written once, the newest.
- **Measured** (`what_a_save_costs` in `shell/src/session.rs`, a release build, Apple M1
  Pro, 2026-11-15, medians of 30 saves, the largest in brackets):

  | Session                              | Taking it (editor's thread) | As text (writer) | Write and flush (writer) | `Editor::save_session`, one thread |
  |--------------------------------------|-----------------------------|------------------|--------------------------|------------------------------------|
  | 1 workspace, empty (284 bytes)       | 0.008 ms (0.035)            | 0.04 ms          | 5.5 ms (16.6)            | 9.4 ms (14.1)                      |
  | 5 workspaces, 2 KB each (12 KB)      | 0.011 ms (0.036)            | 0.42 ms          | 4.9 ms (7.8)             | 9.8 ms (13.5)                      |
  | 5 workspaces, 200 KB each (1 MB)     | 0.071 ms (0.41)             | 34.7 ms          | 5.5 ms (6.7)             | 43.6 ms (110)                      |

  In a debug build the same three rows take 0.06, 0.27 and 1.1 ms on the editor's thread
  and 0.13, 4.1 and 263 ms as text. The flush alone is five milliseconds, so the write
  could not stay on the editor's thread. The text is slow out of proportion (35 ms for a
  megabyte, WIN-0016); it is off the editor's thread too, which leaves that thread with
  the copy: under a tenth of a millisecond.
- **Not done:** the error of a failed save is printed to the terminal, not shown in the
  echo area. Unsaved changes of files are still not in the session (WS-0013).
- **Tests** never use the real path: `SessionSaver` and `load` take the path, the tests
  name files in a temporary directory, and no test opens a window.

## WS-0018 workspace-left and workspace-right wrap around the row

- **Date:** 2026-12-17
- **Context:** the row had two ends (WS-0002's "no wrap-around", kept when the grid became a
  row): `s-l` in the last workspace said `No workspace to the right` and stayed. The owner
  wants `s-h` and `s-l` to go round, as `workspace-next-buffer` does down the buffer list.
- **Decision:** `step_workspace` counts places modulo the workspaces this frame may step to
  (those no other frame shows): past the last is the first, past the first the last, and a
  count goes on round (`9 s-l` from place 1 of 5 is place 0). With one such workspace nothing
  happens and the message stays `No workspace to the right; workspace-new makes one`.
  Nothing is created, as before. Spec core/windows R12 is revised to match.
- **Alternatives:** binding `s-h`/`s-l` to `workspace-previous`/`-next` in the owner's
  config, which already wrap (R13). Rejected: the example configuration and its README
  bind `workspace-left`/`-right`, and the left/right names should mean the same everywhere.
  `workspace-left`/`-right` and `workspace-previous`/`-next` now differ only in their
  messages.

## WS-0019 A step to another workspace shows the workspaces side by side

- **Date:** 2026-12-30
- **Context:** the owner: s-h and s-l bring up a vertical, scrolling list, which is
  confusing, since the keys go left and right; perhaps a horizontal view for a moment, or
  none, to be tried.
- **Decision:** a row of its own above the echo line for 0.8 s, in the workspaces' order, the
  current one filled (faces-themes R88), and a setting to try the others:
  `workspace-preview` is `row` (the default), `list` (as before) or `none`. s-j and s-k
  keep their list, which goes the way they do.
- **Alternatives:** the end of the echo line, where a row was before (small, and it shared
  the line with messages); pictures of the workspaces (more to draw at each step than
  0.8 s lets anyone read).
- **Tested:** see R88.
