# Decisions: the undo tree shown and saved

Same format as `../decisions.md`. The model is the owner's configuration: `packages.el` turns on
`global-undo-tree-mode` with `undo-tree-auto-save-history`, a history directory under
`user-emacs-directory`, `undo-tree-visualizer-timestamps` and `undo-tree-visualizer-diff`;
`evil.el` sets `evil-set-undo-system 'undo-tree`, so `u` and `C-r` are undo-tree's undo and redo,
and evil's integration (`evil-integration.el`, version 1.15.0) remaps the motion keys in the
visualizer. The package sources read are `undo-tree-0.8.2` and `evil-1.15.0` as installed.

What already existed and is not changed: one transaction log for every change from every source
(invariant 3, A-0005), one undo tree per workspace over that log (A-0006, WS-0005; per buffer
since UT-0003), branching on
an edit after undo, redo along the branch most recently created or undone from, `undo_goto`, and
`u` / `C-r` in evil normal state (EV-0005). Branching was already there; what was missing is a
way to see the tree and a way to keep it across runs.

## UT-0001 The visualizer draws the workspace's tree, and moving in it is undo and redo

- **Date:** 2026-11-15
- **Context:** undo-tree's visualizer (`C-x u`, `:undolist`, `:ul`) shows a buffer's tree in a
  window below the buffer; moving in it undoes and redoes the buffer live. In edom the tree that
  `u` walks is the workspace's, not the buffer's (WS-0005).
- **Changed by UT-0003:** the tree drawn is the buffer's own, as in undo-tree, since that is now
  the tree `u` walks; the summary line says "in this buffer's history".
- **Decision:** `undo-tree-visualize` (`C-x u`; there is no ex command line yet) splits the
  selected window, shows the buffer `*undo-tree*` below it, and draws the current workspace's
  undo tree there, because that is the tree undo walks: showing a per-buffer tree would show
  something `u` does not do. The list of the current step's changes below the tree names the
  buffer each change is in. The drawing is undo-tree's: root at the top, one
  row per depth, `o` for a step, `x` for the current one, `|`, `/`, `\` and a row of `_` where a
  step has several branches, branches spread left to right oldest first.
- **Keys**, from undo-tree's visualizer map and evil's remaps of it, in the layer
  `undo-tree` (and `undo-tree/normal` for evil, which wins over evil's own keys): `j`, `C-n`,
  `n`, down: redo; `k`, `C-p`, `p`, up: undo; `l`, `C-f`, `f`, right and `h`, `C-b`, `b`, left:
  switch the branch redo follows; `RET`: go to the step drawn at point (point can be moved
  with any other motion); `t`: timestamps on or off; `d`: the step's changes on or off; `q`:
  quit, keeping the state; `C-q`: abort, going back to the state the visualizer was opened in.
  Moving is real undo and redo of the workspace: the edited buffer changes in the window above,
  and the log gets the same `Undo`/`Redo` entries as `u` and `C-r` would make.
- **The buffer** is read-only and its text is not a transaction: it is a view of the tree,
  redrawn after every command when the tree has changed (one comparison of the tree's size and
  current step when nothing changed). It goes when `q` or `C-q` closes it (with the window
  made for it) or when it is killed; a second `C-x u` replaces it. It is not kept in the
  session.
- **Timestamps** (`undo-tree-visualizer-timestamps t`): each step keeps the time it was last
  added to, read from the editor's clock (`Editor::set_clock` in tests). Shown relative, as
  undo-tree shows them by default (`-5s`, `-3m`, `-2h`, `-4d`), next to each step.
- **Diff** (`undo-tree-visualizer-diff t`): undo-tree shows a `diff` of the buffer before and
  after the step in a window of its own. edom shows the step's own changes below the tree
  instead: each insertion and deletion with its position and text, the buffer named. This is
  what the step does, which is what the diff is for, without a second window or a diff
  program. Long texts are cut at 200 characters.
- **Not done:** selection mode (`s`), `M-{` / `M-}` (to the next branch point), the horizontal
  scroll keys, lazy drawing of large trees (the whole tree is drawn on each change; that is
  fine for hundreds of steps and has not been measured for tens of thousands).
- **Alternatives:** one tree per buffer, as Emacs has (changes what `u` does, against WS-0005);
  drawing only the path to the current step (hides the branches, which are the point).

## UT-0002 A file's history is saved beside the session, keyed by path, checked by content

*Revised by UT-0003 (the history is taken from and grafted into the buffer's own tree, not the
workspace's; the visualizer shows the buffer's tree), by FILES-0019 (a history over 16 MiB is
trimmed of its oldest steps, not left unwritten, and it is written on the thread
`edom-undo-history`) and by decision 0155 (the trees are trimmed by `undo-limit`).*

- **Date:** 2026-11-15
- **Context:** `undo-tree-auto-save-history` writes a buffer's tree to
  `undo-tree-history/.!path!to!file.~undo-tree~` whenever the file is saved, and reads it back
  when the file is visited, if the file's hash matches the one stored with the tree. edom's
  trees are per workspace and hold the steps of every buffer of the workspace, and their
  transactions are in a log that is not kept across runs.
- **Decision, saving:** when a buffer that visits a file is saved (`save-buffer`,
  `write-file`), its history is taken out of its workspace's tree and written to a file in the
  editor's history directory. Taking it out is a projection: keep, of every step, the
  transactions of that buffer that change its text (property changes and tree edits are left
  out: neither is in the file), and let a step with none of them fall away, its children
  hanging from its nearest kept ancestor. The result is a tree of states of that one buffer;
  its current step is the nearest kept ancestor of the workspace tree's current step, and its
  state is the buffer's text, because the path from the root to the current step is what is
  applied and only the buffer's own transactions change it. Its root is the text the buffer
  was created with. Each step keeps its transactions' changes (insertions and deletions, with
  positions in characters), the point before and after each, its time, and which child redo
  follows.
- **Where:** `Editor::set_undo_history_dir`. The application sets
  `~/Library/Application Support/edom/undo-history`, beside `session.sexp` and `blocker/`, and
  leaves it unset in the runs that do not keep a session (`--no-session`, bench, scripts), the
  way the blocker's directory is handled. Unset (the default of a new editor, so every test
  that does not ask) means no history is written or read. A file is named after a 64-bit
  FNV-1a hash of the absolute path followed by the file's name
  (`3f2a…-main.rs.sexp`), since a path written into a name can exceed the 255 bytes a name may
  have. The path is stored inside and compared on reading, so a collision reads as no history.
- **Format:** s-expressions in the protocol's syntax, versioned like the session
  (`(edom-undo-history (version 1) (path …) (hash …) (length …) (current n) (step …) …)`),
  written atomically through the editor's file access. A file over 16 MiB is not read; a
  history whose text would be over 16 MiB is not written and any older one is removed.
- **Decision, reading:** when a file is visited (find-file, dired, a session restoring it,
  `open_file`), the history file is read if there is one. It is used only if the path matches,
  the stored hash and length are those of the text just read, and every change in it applies:
  the whole tree is replayed once on a copy of the text, undoing from the current step to the
  root and then walking every branch, and each deletion's text must be what is there. Any
  mismatch and the history is passed over in silence (a file edited elsewhere has simply lost
  its history, as in undo-tree). The message line says "Restored undo history" when one was
  used.
- **Grafting:** the history is put into the workspace's tree below the workspace's current
  step: the path from the history's root to its current step becomes a chain of new steps, the
  other branches hang where they hung, and the workspace's current step moves to the end of the
  chain. Each restored change becomes a new entry of the one log, of kind
  `TxnKind::Restored`: an edit made in an earlier run, recorded now and not applied now (the
  buffer's text already is its result). Undo and redo replay these entries like any edit, so
  the one log and one undo still hold: `u` in a reopened file undoes last session's edits, as
  undo-tree does. The buffer's content state (FILES-0002) is set to the last restored entry on
  the path and its saved state to the same, so it is unmodified and undoing past the saved
  state makes it modified, as it should.
- **Consequences:** files opened one after another in a workspace stack their histories on one
  path (the second file's chain is below the first's), so `u` undoes the second file's history
  before the first's. That is what one tree per workspace means (WS-0005) and is how edits
  made in two files in one session already behave. (Fixed by UT-0003: each history now goes
  into its buffer's own tree.) Restored entries are not reported to
  change hooks (they change nothing now). The write happens on the editor's thread during the
  save, like the save itself; FILES-0006 (background saving) covers both.
- **Not done:** trimming of old history (undo-tree has `undo-limit`; neither the log nor the
  tree is trimmed yet, A-0005); text properties in the history; a history for a buffer
  without a file.
- **Alternatives:** per-buffer trees (WS-0005 again); saving the whole workspace tree with the
  session (it holds buffers without files and pages, and would be lost when a file is opened
  in another workspace); keeping the history in the session file (one file rewritten on every
  idle second would carry every file's history).

## UT-0003 One undo tree per buffer over the one log (supersedes WS-0005)

- **Date:** 2026-11-15
- **Context:** WS-0005 gave each workspace one undo tree. In a workspace with several buffers,
  `u` in buffer C could undo an edit made in buffer B a moment before, which is not what the
  owner's Emacs does (undo-tree keeps one tree per buffer), and it made UT-0002 stack the saved
  histories of the files opened in a workspace on one path. The owner was asked whether to keep
  per-workspace trees or move to per-buffer trees and answered "Go ahead" to "per-buffer undo
  (recommended)".
- **Decision:** there is still one transaction log for every change from every source
  (invariant 3, A-0005). Over it each buffer has its own undo tree, as undo-tree has: `undo`,
  `redo`, `undo_goto`, `redo_branches` and `Editor::undo_tree` use the tree of the current
  buffer, so `u` in C undoes only C's edits. A transaction is recorded in the tree of the buffer
  it edits, whoever made it and whichever buffer was current at the time: a Lisp command that
  finishes in the background after a switch, or an edit of the buffer below an open prompt,
  lands in that buffer's history. The tree that undo walks is swapped whenever the current
  buffer changes (`set_current`), the way WS-0005 swapped it on a change of workspace.
- **Which tree a transaction goes to:** a text or property edit, or a batch with tree changes
  (protocol `ops`), goes to the tree of the buffer it was sent for. A tree edit (insert, remove
  or move a node, set an attribute) goes to the tree of the buffer whose document holds the node
  it is anchored at (its parent, or the element whose attribute changed), so an edit of a page's
  elements is in that page buffer's history. A tree edit of a node that is in no buffer's
  document (an element of a workspace's own, or one outside every workspace) keeps the
  behaviour it had: it is a step of the history `u` walks there, which is now the history of the
  buffer current in its workspace (or, outside every workspace, of the editor's current
  buffer). Nothing else changes for those nodes: they are still undone and redone like any
  step, and buffers and workspaces are still not removed through undoable tree edits.
- **A step that spans buffers.** One Lisp invoke or one native command editing two buffers
  makes one step in each buffer's tree (the transactions of one group join the current step of
  their own buffer's tree), undone and redone separately in each, as WS-0005 already did for a
  step that spanned workspaces. Within one buffer the step is atomic. This is what A-0006 listed
  as the cost of per-buffer undo ("a multi-buffer step could then be half undone"); the owner
  accepted it with this decision, and the one log still records the whole invoke in order.
- **The prompt** keeps its own tree, swapped in while it is open and dropped when it closes
  (MB-0004, unchanged). While it is open, a change of the buffer below (the origin removed)
  swaps the tree the prompt set aside.
- **The visualizer** (UT-0001) draws the tree of the buffer it was opened from. Its own buffer
  has no tree: while it is current, undo and redo walk the tree of that buffer, which is why it
  is registered as the visualizer before it is shown.
- **Removed buffers.** Removing a buffer drops its tree; its transactions stay in the log.
  Passing over steps whose buffer is gone (FILES-0008) is kept for the steps of no buffer that
  sit in a buffer's tree.
- **Saved histories (UT-0002).** Saving still writes the projection of the buffer's tree onto
  its own text edits, which now only leaves out property changes and the tree edits of nodes of
  no buffer. Reading a history grafts it below the current step of the buffer's own tree, which
  for a file just visited is the root, so a reopened file's history attaches to its own tree,
  not below the steps of the files opened before it. `u` in a reopened file undoes that file's
  last-session edits and then reports "No further undo information".
- **FILES-0002** (the modified flag) relies on a buffer's edits being undone strictly as a
  stack; with one tree per buffer that holds by construction.
- **Alternatives:** per-workspace trees (WS-0005, superseded); one tree for the whole editor
  (A-0006, superseded by WS-0005 already); per-buffer trees that also hold the other buffers'
  parts of a multi-buffer step, so that undoing it in one buffer undoes it everywhere (keeps
  steps atomic but brings back the problem WS-0005 describes: two trees with one position for
  the same step cannot both stay true once either branches).
- **Checked by** `keys_act_on_the_current_buffer`,
  `one_native_command_is_one_undo_step_in_each_buffer`,
  `a_tree_edit_belongs_to_the_buffer_whose_document_holds_it`,
  `an_edit_below_an_open_prompt_joins_the_buffers_history`,
  `undo_steps_do_not_span_a_visit_elsewhere`,
  `reopened_files_each_get_their_history_back_in_their_own_tree`, the property test
  `buffers_partition_the_history` (typing, undo and redo never change a buffer other than the
  current one, and undoing each buffer's whole history takes it back to empty without touching
  the others), and the integration test `lisp_edits_and_undo_stay_in_their_buffer` with the
  real Lisp runtime.
