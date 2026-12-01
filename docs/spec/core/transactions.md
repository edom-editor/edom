# Transactions and undo

## 1. Scope

This part owns the one transaction log of the editor (invariant 3, "one undo"), the undo tree
each buffer has over that log, how transactions are grouped into undo steps, the limits that
trim undo trees (`undo-limit`, `undo-strong-limit`), the undo-tree visualizer, and the
per-file undo history that is written when a file is saved and read back when it is visited
(its file format, its checks, its trimming and the thread that writes it).

It does not own: what a change does to text, point, marks and properties
(`spec/core/text.md`); the tree changes themselves and the node ids they name
(`spec/core/tree.md`); when a file is saved, reverted or visited, the modified flag as the user
sees it, and the save writer (`spec/core/files.md`); the protocol's `ops` and `hook` messages
beyond what is restated here (`docs/reference/protocol.md` §6, §7); the prompt's own history
(`docs/design/decisions/minibuffer.md`, MB-0004) beyond R14.

## 2. Terms

- **Transaction**: one entry of the log (`edom_core::Transaction`): id, buffer, revision,
  source, invoke id, kind, changes, point before, point after.
- **Log**: `Editor::log()`, the list of every transaction on every buffer, in the order applied.
  A transaction's id is its index in the log.
- **Change**: one primitive edit (`edom_core::Change`): `Insert`, `Delete`, `SetProp` (text
  changes, positions in characters) or `InsertNode`, `RemoveNode`, `MoveNode`, `SetAttr` (tree
  changes).
- **Batch**: a list of operations applied atomically (`Editor::apply_ops`, `Editor::edit`,
  `Editor::apply_batch`, protocol `ops`).
- **Source**: `TxnSource`: `user`, `native`, `lisp`, `disk`.
- **Kind**: `TxnKind`: `Edit`, `Undo { of }`, `Redo { of }`, `Restored`.
- **Group**: what decides which transactions share a step: `Local(n)` (one native command, or
  one batch applied outside any command) or `Invoke(id)` (every batch of one Lisp invoke).
- **Step**: a node of an undo tree (`UndoNodeId`), holding the ids of the edit transactions of
  one group in the order applied. Step 0 (`UndoTree::ROOT`) is the state before any edit and
  holds none.
- **Current step**: the step whose result the buffer holds; the path from the root to it is
  what is applied.
- **Redo target** (preferred child): the child of a step that redo applies.
- **Undo scope**: `UndoScope::Buffer(id)` or `UndoScope::Unset`; the key under which a tree is
  kept.
- **Content state** of a buffer: the id of the last edit transaction applied to its text, or
  none. **Saved state**: the content state when it was created, loaded or last saved.
- **Saved history**: a file's undo history as written to disk (§5.2).
- **Editor clock**: `Editor::now()`, seconds since the Unix epoch, from the system's wall clock
  unless a test sets another with `Editor::set_clock`.

## 3. Interface

### Commands

| Command | Effect | Keys by default | Contract |
|---|---|---|---|
| `undo` | reversible | `C-/`, `s-z` (`global`) | Undo one step of the current buffer's tree (R16); on none, the echo area says `No further undo information`. |
| `redo` | reversible | `C-?`, `s-Z` (`global`) | Redo along the redo target (R17); on none, `No further redo information`. |
| `undo-switch-branch` | local | none | Make the next child (cyclically, oldest first) the redo target; says `Redo branch K of N`, or `No further redo information` when the current step has no redo target. |
| `evil-undo`, `evil-redo` | reversible | `u`, `C-r` (`normal`) | As `undo`, `redo` (owned by evil; `docs/design/decisions/evil.md`). |
| `undo-tree-visualize` | local | `C-x u` (`global`) | Open the visualizer (R31). |
| `undo-tree-visualize-undo` | reversible | `k` (`undo-tree/normal`), `C-p`, `<up>` (`undo-tree`), `p` (`undo-tree/emacs`) | Undo one step. |
| `undo-tree-visualize-redo` | reversible | `j`, `C-n`, `<down>`, `n` | Redo one step. |
| `undo-tree-visualize-switch-branch-right` / `-left` | local | `l`, `C-f`, `<right>`, `f` / `h`, `C-b`, `<left>`, `b` | Move the redo target one child right / left, clamped. |
| `undo-tree-visualizer-set` | reversible | `RET` | Go to the step drawn at point (`undo_goto`). |
| `undo-tree-visualizer-toggle-timestamps` | local | `t` | Timestamps on or off. |
| `undo-tree-visualizer-toggle-diff` | local | `d` | The step's changes on or off. |
| `undo-tree-visualizer-quit` | local | `q` | Close, keeping the state. |
| `undo-tree-visualizer-abort` | reversible | `C-q` | Go back to the step current when it opened, then close. |
| `undo-history-purge` | external | none | Ask `Purge the saved undo history of file (or all): ` (initial input: the current buffer's file, abbreviated); remove that file's saved history, or, for `all` and after `Remove every saved undo history?`, every one (R45). |

The keymap `undo-tree-visualizer-mode-map` is an alias of the layer `undo-tree`.

### Settings

| Setting | Type | Default | Who may set it | Meaning |
|---|---|---|---|---|
| `undo-limit` | integer, bytes | 16777216 (16 MiB) | any (core setting) | What trimming keeps (R22). A value ≤ 0 means the default. |
| `undo-strong-limit` | integer, bytes | 25165824 (24 MiB) | any (core setting) | When trimming happens (R21). A value ≤ 0 means the default. |

### Hooks and events

- `after-change` (protocol §6 `hook`) / `after-change-functions` (Lisp): once per logged
  transaction of kind `Edit`, `Undo` or `Redo` (R11). Arguments: the transaction's buffer,
  revision, source, number of text and property changes, kind and tree changes.

### Rust API (`edom_core`, re-exported through `edom_api` where packages use it)

- `Editor::apply_ops(buffer, ops, source, invoke) -> Result<u64, WireError>`: apply a batch;
  returns the buffer's new revision.
- `Editor::apply_batch(buffer, ops, source, invoke, base) -> Result<Batch, WireError>`: the same
  with tree operations and an optional base revision.
- `Editor::edit(buffer, source, invoke, f)`: run `f` against a recorder as one transaction.
- `Editor::log() -> &[Transaction]`.
- `Editor::undo() -> bool`, `Editor::redo() -> bool`, `Editor::undo_goto(step) -> bool`,
  `Editor::redo_branches() -> &[UndoNodeId]`, `Editor::select_redo_branch(step) -> bool`,
  `Editor::undo_tree() -> &UndoTree`.
- `UndoTree::{current, len, parent, children, redo_target, transactions, time, depth,
  path_from_root}`; `UndoTree::ROOT`.
- `Editor::amalgamate_inserts()`, `Editor::set_amalgamate_inserts(bool)`.
- `Editor::forget_buffer_undo(buffer)`: replace the buffer's tree by an empty one.
- `Editor::set_undo_history_dir(Option<PathBuf>)`, `Editor::undo_history_dir()`,
  `Editor::undo_history_file(path) -> Option<PathBuf>`,
  `Editor::undo_history_denied(path) -> bool`, `Editor::undo_history_purge(path)`,
  `Editor::undo_history_purge_all()`.
- `Editor::set_undo_history_writer(bool)`, `Editor::undo_history_flush()`.
- `Editor::set_clock(fn() -> u64)`, `Editor::now()`.

### Lisp

The control Lisp sees transactions through `ops` (each batch one transaction) and through
`after-change-functions` with `transaction-buffer`, `transaction-revision`,
`transaction-source`, `transaction-changes`, `transaction-kind` and `transaction-tree`
(`docs/reference/lisp-api.md`). elisp-lite lists `primitive-undo`, the change-group functions,
`undo-boundary`, `undo`, `undo-only` and `undo-redo` as unsupported
(`lisp/elisp-lite/unsupported.rkt`).

## 4. Behaviour

### The log

- **R1.** A batch that makes at least one change MUST be appended to the log as one transaction
  of kind `Edit`, whose changes are the batch's primitive changes in the order made, with the
  batch's source and invoke id, the buffer's point before the batch and after it, and the
  buffer's revision after it. Ids MUST be consecutive from 0.
- **R2.** Every batch that succeeds MUST increase its buffer's revision by exactly 1, including a
  batch that only moves point and an empty batch. A batch that makes no change MUST NOT be logged
  and MUST NOT be an undo step.
- **R3.** A batch in which any operation fails MUST leave the buffer's text, point, properties,
  revision, the log and the undo tree as they were before it (text and tree operations alike),
  and return the operation's error.
- **R4.** A batch given a `base` revision MUST be refused with the error kind `stale`, changing
  nothing, unless `base` equals the buffer's revision.
- **R5.** The log MUST be append-only: entries are never removed or reordered. The text of an
  entry MAY be dropped (its `changes` emptied) when it can no longer be undone or redone (R23,
  R25); its id keeps its place.
- **R6.** Undoing a transaction MUST append an entry `Undo { of }` and redoing one
  `Redo { of }`, where `of` is the replayed transaction's id, with source `native`, no invoke id,
  no changes, the buffer's point before and after the replay, and a revision bumped by 1 per
  transaction replayed.
- **R7.** Transactions made by keys typed into a buffer (`self-insert-command` and the default
  insert commands) MUST have source `user`; native commands' other edits MUST have the source
  their caller gives (`native` for the core's commands); a Lisp batch MUST have `lisp`; a
  revert of a buffer to its file's text MUST have `disk` (`spec/core/files.md`). A runtime that
  speaks a protocol older than version 19 MUST be told `native` for `disk`.
- **R8.** A tree edit made through `Editor::insert_element`, `insert_text_node`,
  `remove_subtree`, `move_node` or `set_attribute` MUST be one transaction of source `native`,
  revision 0, points 0, whose `buffer` field is the anchor node (the parent, or the element whose
  attribute changed). Setting an attribute to the value it has, and moving a node to where it
  is, MUST log nothing.
- **R9.** A batch with both text and tree operations MUST be one transaction whose changes are
  the text and tree changes in the order made (`spec/core/tree.md`).
- **R10.** A transaction of kind `Edit` that changes text or properties MUST set its buffer's
  content state to its id, and the log MUST remember the content state before it. Undoing it
  MUST put that earlier content state back; redoing it MUST set the content state to its id
  again. Tree-only transactions MUST NOT change any content state. A buffer is modified exactly
  when its content state differs from its saved state (`spec/core/files.md`).
- **R11.** Each `Edit`, `Undo` and `Redo` transaction MUST be reported once to change
  subscribers, after the key or batch that made it has been handled, with source `native` for
  undo and redo. Batches that only move point MUST NOT be reported. `Restored` entries MUST NOT
  be reported.

### Steps and groups

- **R12.** The group of a transaction MUST be: `Invoke(id)` when the batch carries an invoke
  id; otherwise the group of the native command running (the outermost command's, so a command
  that runs another is one step); otherwise a fresh `Local` group of its own. A Lisp
  `run-command` from an invoke MUST run the native command in that invoke's group.
- **R13.** A new edit transaction MUST join the current step of its tree when that step has the
  same group and no children, and set the step's time to the editor clock; otherwise it MUST
  become a new step, a child of the current step, which becomes the redo target of its parent
  and the current step. The root never joins a group.
- **R14.** Each buffer MUST have its own undo tree over the one log (UT-0003). A transaction
  MUST be recorded in the tree of: the buffer it edits, for text and property changes and mixed
  batches; the buffer whose document holds the anchor node, for tree edits; and, for a node in
  no buffer's document, the buffer current in the workspace that holds it, or else the editor's
  main buffer. A transaction anchored in the undo visualizer's buffer MUST go to the tree of the
  buffer the visualizer was opened from. An edit of the minibuffer MUST go to the tree that is
  active (the prompt's own while a prompt is open); an edit of the buffer below an open prompt
  MUST go to that buffer's tree.
- **R15.** One native command or one invoke that edits several buffers MUST make one step in
  each buffer's tree; each is undone and redone separately.
- **R16.** `undo` MUST act on the current buffer's tree: move the current step to its parent,
  make the step left the parent's redo target, and replay that step's transactions in reverse
  order, each change of each in reverse, as undo; point MUST end at the first transaction's
  `point_before`. A step none of whose transactions' buffers or nodes still exist MUST be passed
  over (undo goes on to the next). It MUST return `false` at the root.
- **R17.** `redo` MUST move to the current step's redo target and replay its transactions in
  order as redo; point MUST end at the last transaction's `point_after`. Steps whose buffers are
  gone MUST be passed over. It MUST return `false` when there is no redo target.
- **R18.** Undo MUST NOT delete anything: an edit after an undo MUST start a new child next to
  the undone step (R13), so both branches stay reachable. `redo_branches` MUST list the current
  step's children oldest first; `select_redo_branch(step)` MUST succeed only for one of them.
- **R19.** `undo_goto(step)` MUST undo until the current step is on the path from the root to
  `step`, then redo along that path, making each step on it the redo target of its parent; it
  MUST return `false`, doing nothing, for a step that does not exist.
- **R20.** With amalgamation off (the default), every `self-insert-command` MUST be its own
  step. With it on, consecutive `self-insert-command`s MUST share one group, at most 20 of them;
  any other command, an undo or redo, a change of current buffer's tree, removing a buffer or a
  tree edit MUST end the run. An edit from another source between typed characters splits the
  run by R13.
- **R20b.** The app (`edom-shell`) MUST start with amalgamation on
  (`edom_shell::startup::editing_defaults`), as Emacs's `amalgamating-undo-limit` of 20:
  outside evil, up to 20 typed characters are one undo step. `Editor::new` keeps it off.
- **R20a.** While evil is in insert state, every native command MUST record into the group of
  the command that entered insert state, until insert state is left (`spec` of evil; EV-0005).

### Limits

- **R21.** After each transaction is recorded, the tree it went to MUST add the transaction's
  size to its count, where a transaction's size is 96 bytes plus, for each change, 32 bytes
  plus: an insertion's text length in bytes (UTF-8); a deletion's text length plus 32 per
  property fragment; a property change's name length plus 16 plus 32 per old span; nothing for
  a tree change. When the count exceeds `undo-strong-limit`, the tree MUST be trimmed (R46).
- **R22.** Withdrawn: it trimmed only the path to the current step, so side branches kept a
  tree over the limit (replaced by R46).
- **R23.** The transactions of steps that go by R46 MUST lose their text (R5).
- **R24.** Trimming MUST NOT happen while the visualizer or a prompt is open; the next
  transaction recorded after both are closed trims.
- **R25.** Removing a buffer MUST drop its undo tree and drop the text of every transaction of
  that buffer in the log.
- **R26.** `forget_buffer_undo` MUST replace the buffer's tree with an empty one.

### The visualizer

- **R27.** `undo-tree-visualize` in a buffer that is not the visualizer MUST remove any open
  visualizer, create a read-only buffer `*undo-tree*` in `undo-tree-visualizer-mode`, split the
  selected window downward, select the new window, show the buffer there and draw the tree of
  the buffer it was opened from; if the split fails it is shown in the selected window. In the
  visualizer it MUST do nothing.
- **R28.** The drawing MUST put the root at the top, one row per depth, `o` for a step, `x` for
  the current one, `|`, `/`, `\` and `_` for edges, branches left to right oldest first, with
  timestamps (on by default) written relative to the editor clock as `-Ns`, `-Nm`, `-Nh`, `-Nd`,
  `-Ny` or `-ages`, and (on by default) the current step's changes below, each text cut to 200
  characters followed by `...`. It MUST be redrawn after a command only when the tree's size,
  current step or redo target changed. Its text is not a transaction.
- **R29.** While the visualizer is current, undo and redo MUST walk the tree of the buffer it was
  opened from.
- **R30.** `q` MUST close the visualizer (its window if it made one and another window remains,
  else showing the buffer it was opened from) and remove its buffer; `C-q` MUST first
  `undo_goto` the step that was current when it opened. Either, with no visualizer open, MUST
  fail with `Undo-tree visualizer is not open`; the movement commands outside it MUST fail
  with `Not in the undo-tree visualizer`.
- **R31.** The visualizer is not kept in the session.

### Saved histories

- **R32.** With no history directory set (`set_undo_history_dir(None)`, the default), no
  history MUST be read or written. The application sets it to `undo-history` beside the session
  file, and leaves it unset in runs without a session.
- **R33.** The history of the file at path P MUST be kept in
  `DIR/HHHHHHHHHHHHHHHH-NAME.sexp`, where `H…` is the 64-bit FNV-1a hash (offset basis
  `0xcbf29ce484222325`, prime `0x100000001b3`) of P's bytes as given (not resolved), in 16
  lower-case hex digits, and `NAME` is P's last component.
- **R34.** No history MUST be written or read for a secret file: one whose last component is
  `.netrc`, `.pgpass`, `.git-credentials`, `.npmrc` or `.pypirc` or starts with `.env`,
  `id_rsa`, `id_dsa`, `id_ecdsa` or `id_ed25519`; whose extension, compared without case, is one
  of `pem`, `key`, `p12`, `pfx`, `jks`, `keystore`, `kdbx`, `gpg`, `age`, `asc`; or that lies
  below `~/.ssh`, `~/.gnupg`, `~/.password-store`, `~/.config/dcli`, `~/.aws`, `~/.kube`,
  `~/.docker` or `~/.config/gh` (`~` the file system's home directory) — as named or with its
  links resolved. Saving a secret file MUST remove any history kept for it. `.envrc` is a
  secret by the `.env` rule on purpose (SEC-0115): direnv's users export tokens in it. A
  secret file is not auto-saved either (`spec/core/files.md` R45).
- **R35.** When a file buffer is saved (`save-buffer`, `write-file`, a background save whose
  buffer's content state is still the one written), and when a buffer is reverted from disk and
  its text changed, its history MUST be written, unless saving is paused (decision SHELL-0002),
  in which case nothing is written.
- **R36.** The history written MUST be the projection of the buffer's tree onto its own text
  edits: each step keeps, of its transactions, those of this buffer with at least one
  insertion or deletion, and of those only the insertions and deletions; a step left with none
  is dropped and its children hang from its nearest kept ancestor. Saved node 0 is the root;
  the saved current step is the nearest kept ancestor of the tree's current step; a kept step's
  redo target is the first kept step along its chain of redo targets. `hash` and `length` MUST
  be those of the buffer's text now (FNV-1a over its UTF-8 bytes; length in characters).
  Nodes are numbered in depth-first order, children oldest first, so each parent's index is
  smaller than its child's.
- **R37.** A history with only the root MUST NOT be kept: the file is removed instead.
- **R38.** A history whose text is over 16 MiB (16,777,216 bytes) MUST be trimmed before it is
  written: drop the 1, then 2, 4, 8, … oldest states on the path to the current step (the state
  that many steps from the root becomes the root, its transactions emptied, and what does not
  descend from it goes), until the text fits; if nothing but the root is left, the file is
  removed.
- **R39.** The file MUST be written atomically, with mode 0600, creating the directory if
  needed (`spec/core/files.md`, the file-system access's `write_private`).
- **R40.** With the writer on (`set_undo_history_writer(true)`; the application turns it on
  whenever a history directory is set), a save MUST take the history on the editor's thread and
  hand it to the thread `edom-undo-history`, which writes, for each file, only the newest
  history handed over since it last woke, files in the order they first came. A failure there
  MUST be written to standard error as `edom: undo history PATH not saved: WHY`.
  `undo_history_flush` (at quit, and when the writer is turned off) MUST wait until everything
  handed over is written and stop the thread. Without the writer, the write MUST happen on the
  caller's thread and a failure MUST be appended to the echo area as `; undo history not saved:
  WHY`.
- **R41.** When a file is visited and loaded (find-file, dired, `open_file`, a session restore),
  its history MUST be read if one exists and the buffer has no content state yet. It MUST be
  used only if: the file is at most 16 MiB; it parses as a history (§5.2) of version ≤ 1; it
  has more than the root; its `path` is the visited path; `hash` and `length` match the text
  just read; node 0 has no transactions; every parent index is smaller than its node's; every
  redo target is a child of its node; and replaying fits — undoing from the current state to
  the root and then applying and reverting every branch depth-first, every insertion position
  is within the text, every deletion's text is the text there, and every point is within the
  text. Otherwise it MUST be passed over without a message.
- **R42.** A history used MUST be grafted below the current step of the buffer's tree: one new
  step per saved step, below the step its saved parent became (the saved root becomes the
  current step), with the saved times; the saved redo targets MUST be preferred; the current
  step MUST become the step the saved current step became, without replaying anything. Each
  saved transaction MUST become a new log entry of kind `Restored`, source `native`, no invoke,
  the buffer's current revision, with its insertions and deletions (deletions without
  properties) and points. The buffer's content state and saved state MUST both become the last
  restored entry on the path to the current step, so it is unmodified. The echo area MUST say
  `Restored undo history`.
- **R43.** Undo and redo MUST replay `Restored` entries as they replay `Edit` entries.
- **R44.** When a visited file is renamed from A to B (or a directory above it), the history kept
  under A MUST be moved to B's name with its `path` rewritten, any history kept under B removed,
  and nothing kept if B is a secret or the history's path was not A. Then, if the buffer is
  unmodified, its history MUST be written again (R35).
- **R45.** `undo_history_purge(P)` MUST remove P's history file and return whether there was
  one; `undo_history_purge_all` MUST remove every non-directory entry of the history directory
  whose name ends in `.sexp` and return how many. The command says `Removed the saved undo
  history of P` or `No undo history of P is saved` (P abbreviated with `~`), or `Removed N saved
  undo histories`.

### Settled since

- **R46.** Trimming MUST hold the whole tree, side branches included, to `undo-limit`: while the
  steps left take more than `undo-limit` bytes, the older of two candidates goes, by the time
  the step was last joined and then by its number: the oldest tip of a branch off the path from
  the root to the current step (a step with no children left, not on the path; its parent may
  then become a tip), or the oldest step on that path below the root, which becomes the new
  root (its own transactions go, and so does every step that does not descend from it). The
  current step may itself become the root. The remaining steps are renumbered breadth-first
  from the new root (0); a redo target that went gives way to the newest child kept; the count
  is recomputed over what remains. Each trim thus ends within `undo-limit`, so the next
  transactions do not trim again until the strong limit is passed again (decision 0155, A-0012,
  as undo-tree discards history).
- **R47.** A history file's name and its stored `path` MUST use the visited path as given,
  links not resolved (R33, R41), as undo-tree names its files by `buffer-file-name`: two names
  for one file keep two histories, and a rename through another spelling does not find the old
  one. The secret check alone also resolves links (R34), so a secret is never kept under any
  name.
- **R48.** `.envrc` (and every name starting with `.env`) MUST count as a secret (R34): direnv
  files commonly export tokens, so they keep no undo history.
- **R49.** A visualizer "year" MUST be 315,360,000 s, the constant undo-tree's
  `undo-tree-timestamp-to-string` divides by (ten 365-day years); `-ages` past 999 of them.
  edom keeps the constant so its relative times read as undo-tree's do.

### Hardening (2026-11-21)

Replay and its failures:

- **R50.** Undo, redo and `undo_goto` MUST check, before changing anything, that every change
  of the steps they replay fits the buffer as it is (an insertion's position at most the
  length in characters; the text an undo removes, or a redo deletes, is the text there). A
  step that does not fit MUST be refused whole, changing nothing (text, point, content state,
  current step), with the echo area saying `Changes to be undone are not in the buffer` (as
  Emacs's `primitive-undo` signals); it MUST NOT panic. A change to a buffer's text outside
  the log (`Ed::buffer_raw_mut`, `mirror_replace`, `replace_rope` outside a `disk`
  transaction) MUST either forget the buffer's undo tree (R26) or be refused for a buffer
  whose tree is not empty.
- **R51.** A failed batch (R3) MUST NOT leave a log entry, an undo step, a change summary or a
  bumped revision; its error is the first failing operation's. A panic caught by the shell
  (SHELL-0002) in the middle of a batch is a bug; the next transaction MUST still find the log
  and every undo tree consistent (each step's transactions exist in the log, each
  transaction is in at most one tree).
- **R52.** A transaction is appended to the log, recorded in its tree and counted (R21) in one
  call on the editor's thread; no Lisp, hook or package code runs between the three. Change
  subscribers (R11) and `after-change` see it only after all three.

Limits:

- **R53.** Restored transactions (R42) MUST count toward their tree's bytes (R21) as recorded
  ones do, and the tree is trimmed (R46) after the graft when the count passes
  `undo-strong-limit`.
- **R54.** One transaction larger than `undo-limit` is kept until the next trim, which leaves
  it as the root's content (its text dropped, R23): it can then no longer be undone. The trim
  MUST then say in the echo area `Undo information for BUFFER discarded: it took N bytes`
  (as Emacs warns past `undo-outer-limit`).
- **R55.** While trimming is held (R24) a tree MAY exceed `undo-strong-limit`; the first
  transaction recorded after the visualizer and the prompt are both closed MUST trim it.
- **R56.** `undo-limit` and `undo-strong-limit` are read as `i64`; a value ≤ 0 is the default
  (§3). When `undo-limit` ≥ `undo-strong-limit`, a trim still ends at or under `undo-limit`.
- **R57.** The log is append-only (R5), so its length grows by one per edit, undo, redo and
  restored transaction for the life of the editor. An entry whose text was dropped MUST hold
  no change text (its `changes` empty): what remains per entry is of constant size.

Saved histories as untrusted input (threat model: another local process of the same user, a
file copied in from elsewhere):

- **R58.** Reading a saved history MUST NOT fail the visit, the session restore or the start:
  every malformed input (not UTF-8, unparsable, nested past 128, numbers past `i64`, a
  `parent`, `current` or `redo` out of range, a position or point past the text, any number
  of steps) is passed over without a message and without a panic (the bug class of a session
  that panicked at restore and made every start fail, FILES-0017).
- **R59.** The history file is read through the broker with a limit of 16 MiB: a larger file,
  a directory, a FIFO, a device or a socket at the history's name MUST be passed over without
  blocking the editor's thread (`spec/core/files.md`).
- **R60.** Checking a history (R41) on the editor's thread MUST take time linear in the file's
  size plus the text's (one parse, one replay on a copy), and grafting it time linear in its
  steps and transactions.
- **R61.** A saved `time` later than the editor clock MUST read as `-0s` in the visualizer
  (saturating subtraction), not wrap.
- **R62.** A history file is written through a new temporary file created with `O_EXCL` in the
  history directory and renamed over the name (R39), so a link planted beside it is never
  followed. A link planted at the history's own name MUST NOT be followed either: the rename
  replaces the link, not what it points to.
- **R63.** `undo_history_purge_all` MUST remove only entries of the history directory itself
  (no recursion), only non-directories whose names end in `.sexp`, and MUST NOT follow a link
  at an entry's name (it removes the link).
- **R64.** A write that fails leaves the old file in place. A crash or kill during the write
  leaves the old file or the new one, never a mix, and at most a `.NAME.edom-PID-N.tmp`
  beside it, which no later write reuses.

Principals:

- **R65.** A guarded package, its hook or timer, and the remote-control client MAY run `undo`
  and `redo` (`core/src/principal.rs`) and so replay any step of the current buffer's tree,
  the owner's included; they MUST NOT run `undo-history-purge` (`external`). Nothing on the
  wire names a log entry or an undo step to replay.

### Hardening, second pass (2026-11-21)

One batch, two paths:

- **R66.** A batch with tree operations (R9, `Editor::apply_batch`'s mixed path) MUST be held
  to every check and after-effect of a batch of text operations alone (`apply_ops`): the
  minibuffer's 64 KiB input bound (`spec/input/minibuffer.md` R81), the mark's deactivation
  after a Lisp edit, evil's `.`, `[` and `]` marks, and the windows', minibuffer's and
  packages' refresh after a command. Adding one `set-attr` to a batch MUST NOT change what its
  text operations are allowed to do.

Replaying tree changes:

- **R67.** An undo, redo or `undo_goto` of a step with tree changes MUST replay all of them
  or none: before changing anything it MUST check that each tree change can be replayed (its
  node, its parent and the place it goes back to are live or detached as the change needs,
  and `spec/core/tree.md` R69 holds), and a step where one cannot MUST be refused as R50
  says, its text changes not replayed alone.

Saved histories and the writer thread (every interleaving with the editor's thread):

- **R68.** Every removal of a history file (`undo_history_purge`, `undo_history_purge_all`,
  the removal of a secret file's history on save, R34, a history with only the root, R37, and
  a rename's move, R44) MUST be ordered after every write handed to the writer (R40) before
  it for that name: either it goes through the writer's queue, or it first drops or waits for
  the pending writes of that name. A history handed over before a purge MUST NOT reach the
  disk after the purge said it was removed, and a rename MUST move the newest history handed
  over, not the one on disk. With the writer on, a rename's move (which reads and writes up
  to 16 MiB) MUST NOT run on the editor's thread.
- **R69.** The crash points of a history are those of R64 alone: the writer holds a history
  only in memory between the save that handed it over and its write, and a crash then leaves
  the file of the save before (or none). A save that reports success MUST NOT be taken to mean
  its history is on disk until `undo_history_flush` has returned.

Seams:

- **R70.** The log keeps the text of a secret prompt's edits only while the prompt is open:
  closing it, by its action or by `C-g`, MUST blank every inserted or deleted text the log
  recorded for the minibuffer since it opened. This is stated by `spec/input/minibuffer.md`
  R86 (the secret's reach) and done by `minibuffer_forget_secret`
  (`core/src/minibuffer.rs:944`); R5's append-only log is not broken by it, as each entry
  keeps its place and length in characters. Who may run `undo` and `redo` (R65) is
  `spec/security/principals.md` R18.

### Hardening, third pass (2026-11-22)

- **R71.** *Undo is an edit in a buffer only the owner edits.* R65's permission stops at a
  buffer that takes only the owner's edits (`set_buffer_owner_edits_only`,
  `spec/security/principals.md#R44`): `undo`, `redo`, `undo_goto` and the visualizer's
  moves, run while a principal other than the owner acts, MUST refuse a step that changes such
  a buffer with R44's `effect-denied` (`P may not edit NAME: only the owner edits it`),
  changing nothing, as a batch or a native edit is refused. Otherwise a guarded package's
  hook that runs `undo` in a rebase's list puts back a `pick` the owner had just made `drop`,
  and the program then runs what the owner did not leave there. (D19.)
- **R72.** *Trimming does not trust the wall clock.* R46's "by the time the step was last
  joined" MUST be an order that cannot go backwards (a count of joins this history made, kept
  by a restored history), not the wall-clock stamp: a clock that was ahead and
  was put right, or a history restored from another machine, otherwise makes the newest
  branch the first to go. The stamps are for the visualizer's labels only, which MUST say
  `in the future` rather than a negative age for a stamp later than now.
  (D20.)
- **R73.** *An older edom keeps a newer history.* A history file of a version higher than
  this build reads (R33's refusal) MUST NOT be written over, removed or moved by this build's
  saves, renames or `undo-history-purge` of that file (only `undo-history-purge-all`, which
  says how many it removed, may remove it): a run of an older edom between two runs of a newer
  one otherwise replaces the newer history with a shorter one. (D21.)
- **R74.** A history's file name and its recorded `path` MUST be the visited file's resolved
  path (`spec/core/files.md#R87`), and a path that is not UTF-8, which §5.2 cannot record,
  MUST get no history file at all rather than one that can never be read back. (D22.)

## 5. State and persistence

### 5.1 In memory

- The log (`Vec<Transaction>`) and, parallel to it, for each entry the content state its buffer
  had before it (none for undo, redo and tree entries).
- The active tree (`history`) and its scope; other buffers' trees, parked by scope; the prompt's
  tree while one is open. Each tree: nodes (parent, children oldest first, redo target, group,
  transaction ids, time in seconds since the epoch, 0 for the root) and its byte count (R21).
- The amalgamation run (group, count), the held group (evil insert state), the active group.
- The visualizer's state (buffer, parent, window, initial step, toggles, last drawn signature).
- The history directory and the writer thread.

Nothing here is written to the session file; undo trees of buffers without a file are lost at
quit.

### 5.2 The saved history file

UTF-8 text in the protocol's s-expression syntax (`docs/reference/protocol.md` §3; strings
escape `\\`, `\"`, `\n`, `\t`, `\r` and other control characters as `\UXXXXXXXX`). Written
exactly as:

```
history   = "(edom-undo-history\n"
            " (version 1)\n"
            " (path " STRING ")\n"
            " (hash \"" 16 HEXDIGIT-LOWER "\")\n"
            " (length " NAT ")\n"
            " (current " NAT ")\n"
            *( " " step "\n" )
            ")\n"
step      = "(step (parent " NAT ") (time " NAT ")" [ " (redo " NAT ")" ] *( " " txn ) ")"
txn       = "(txn (point " NAT " " NAT ")" 1*( " " change ) ")"
change    = "(insert " NAT " " STRING ")" / "(delete " NAT " " STRING ")"
```

- `path`: the absolute path visited, as text. `hash`: FNV-1a (R33's parameters) of the text at
  the current step, UTF-8 with LF line endings, as the buffer holds it. `length`: that text's
  length in characters. `current`: index of the current step. Steps are numbered by their order
  in the file from 0; step 0 is the root, written with `(parent 0) (time 0)` and no
  transactions. `time`: seconds since the Unix epoch by the editor clock when a transaction last
  joined the step. `point`: point before and after, in characters, 0-based. Change positions
  are 0-based character offsets.
- Reading is by tag, not position: fields may come in any order; unknown fields are ignored;
  a missing `length`, `current` or `parent` reads as 0; a missing `version`, `hash`, `path`,
  `time` or `point`, a `hash` that is not hex, a negative number or a change that is not
  `(insert N S)` or `(delete N S)` makes the file unreadable. An unreadable file, one with a
  higher version, or one over 16 MiB is passed over (R41) and left in place; the next save
  overwrites it.

## 6. Errors

| Kind | Message | When |
|---|---|---|
| `out-of-range`, `read-only`, `unknown-buffer`, ... | per operation (`spec/core/text.md`, `spec/core/tree.md`) | A batch's operation fails (R3). |
| `stale` | `the batch was made for revision B of buffer N, which is at R` | R4. |
| `cannot-remove` | `node N holds a buffer or a workspace, or is the root` | A tree edit would move or remove a buffer, workspace or the root. |
| (echo area) | `No further undo information` / `No further redo information` | `undo` / `redo` with nothing to do. |
| `not-undo-tree` | `Undo-tree visualizer is not open` / `Not in the undo-tree visualizer` | R30. |
| `file-error` | the file system's message | `undo-history-purge` cannot remove a file or list the directory. |
| `no-file` | `No file given` | `undo-history-purge` answered with nothing. |
| (echo area suffix) | `; undo history not saved: WHY` | R40, writer off. |
| (stderr) | `edom: undo history PATH not saved: WHY` | R40, writer on. |

## 7. Security

- Transactions are made by whoever holds the editor: native code, the Lisp runtime through
  `ops` (bounded by its grants and the command's effect class, `docs/reference/protocol.md`),
  packages through `edom_api`. Undo and redo act as the editor (source `native`). The commands
  `undo` and `redo` are in the set a remote principal may run (`core/src/principal.rs`).
- A saved history holds deleted text. It MUST be written with mode 0600 (R39) and is never kept
  for secret files (R34); `undo-history-purge` removes it on request.
- A history file is untrusted input (another process may write the directory). It is bounded to
  16 MiB, parsed with the s-expression reader's nesting limit (128), and applied only after a
  full replay on a copy proves every change fits (R41); a collision of the name hash reads as
  no history because the stored path is compared. It MUST NOT be able to fail a start (R58),
  block the editor's thread (R59) or take more than linear time (R60).
- A history file MUST NOT be a way to write elsewhere: writes go through a fresh `O_EXCL`
  temporary file and a rename, and a link at the history's name is replaced, not followed
  (R62, D11); purging follows no link (R63).
- A guarded package or remote control can undo the owner's edits in the current buffer (R65);
  undo is `reversible`, so redo takes it back.
- The undo tree and the log keep deleted text in memory until trimmed (R46) or the buffer is
  removed (R25).

## 8. Performance

- A batch's commit, and recording into a tree, MUST be O(changes) on the editor thread; a
  trim is O(steps of the tree) and happens at most once per `undo-strong-limit − undo-limit`
  bytes recorded. Not measured.
- A save's editor-thread time with a history of 5,000 steps: 0.13 ms median (0.19 max) with the
  save writer and history writer on, against 15.1 ms writing on the editor thread
  (`core/tests/auto_revert.rs::measure_editor_thread_time_per_save`, `docs/design/measurements.md`).
- Reading a history replays it once on a copy (O(total changed text + text length)) on the
  editor's thread during the visit. Not measured.
- The visualizer redraws the whole tree on each change; not measured beyond hundreds of steps
  (UT-0001). A restored history can hold hundreds of thousands of steps (16 MiB, R41); the
  redraw is then linear in that on the editor's thread, with no bound (D13).
- The log grows by one constant-size entry per transaction for the session's life (R57); not
  measured.

## 9. Conformance

| Rule | Test |
|---|---|
| R1, R2, R6 | `core/tests/editor.rs::every_content_change_is_logged_with_its_source` |
| R3 | `core/tests/editor.rs::a_failing_batch_changes_nothing`, `core/tests/batch.rs::a_failing_operation_takes_the_whole_batch_back` |
| R4 | `core/tests/batch.rs::a_base_revision_that_is_no_longer_current_refuses_the_batch` |
| R7 (`disk`) | `core/tests/auto_revert.rs::an_unmodified_buffer_is_reverted_as_one_step_undo_takes_back` |
| R8, R9 | `core/tests/batch.rs::a_batch_edits_the_tree_as_one_transaction_and_undo_reverts_it`, `core/tests/batch.rs::text_and_tree_operations_share_a_transaction` |
| R10 | `core/tests/undo_tree.rs::saving_a_file_keeps_its_history_and_visiting_it_brings_it_back` (modified after undo past the save) |
| R11 | `core/tests/batch.rs::tree_transactions_are_reported_with_their_changes`, `core/tests/editor.rs::change_summaries_can_be_drained` |
| R12 | `core/tests/editor.rs::a_command_running_another_is_still_one_step`, `core/tests/editor.rs::undo_reverts_user_native_and_lisp_edits_in_order`, `core/tests/editor.rs::a_failed_native_command_keeps_the_batches_it_applied` |
| R13, R18 | `core/src/txn.rs::tests::steps_group_and_branch`, `core/src/txn.rs::tests::a_step_with_branches_is_closed`, `core/tests/editor.rs::undoing_then_editing_keeps_the_undone_branch` |
| R14 | `core/tests/editor.rs::keys_act_on_the_current_buffer`, `core/tests/tree_edits.rs::a_tree_edit_belongs_to_the_buffer_whose_document_holds_it`, `core/tests/minibuffer.rs::an_edit_below_an_open_prompt_joins_the_buffers_history`, `core/tests/workspaces.rs::buffers_partition_the_history` (property test), `tests/integration/tests/workspaces.rs::lisp_edits_and_undo_stay_in_their_buffer` |
| R15 | `core/tests/editor.rs::one_native_command_is_one_undo_step_in_each_buffer` |
| R16, R17 | `core/tests/editor.rs::undo_reverts_user_native_and_lisp_edits_in_order`, `core/tests/editor.rs::undoing_then_editing_keeps_the_undone_branch` |
| R19 | `core/tests/editor.rs::undoing_then_editing_keeps_the_undone_branch` |
| `undo-switch-branch` | `core/tests/editor.rs::the_branch_command_cycles_redo_targets` |
| R20 | `core/tests/editor.rs::typed_characters_amalgamate_only_when_asked` |
| R20a | `core/tests/evil_buffers.rs::undo_steps_do_not_span_a_visit_elsewhere` |
| R20b | `shell/src/startup.rs::tests::the_app_groups_twenty_typed_characters_to_an_undo_step_outside_evil` |
| R21, R23, R46 | `core/tests/undo_tree.rs::the_oldest_undo_steps_go_past_the_strong_limit` (bounds only: 10 to 59 steps left) |
| R46 | `core/src/txn.rs::tests::trimming_holds_the_whole_tree_to_the_limit_oldest_first`, `core/src/txn.rs::tests::an_older_branch_tip_goes_before_the_way`, `core/tests/undo_tree.rs::branches_undone_from_count_toward_the_limit` |
| R48 | `core/src/undo_history.rs::secret_tests::secrets_are_known_by_name_extension_and_place` (`/p/.envrc`) |
| R49 | `core/src/undo_viz.rs::tests::relative_times_are_written_as_undo_tree_writes_them` |
| R27, R28 | `core/tests/undo_tree.rs::c_x_u_draws_the_tree_below_the_buffer`, `core/src/undo_viz.rs::tests::relative_times_are_written_as_undo_tree_writes_them` |
| R29 | `core/tests/undo_tree.rs::moving_in_the_visualizer_is_undo_and_redo`, `core/tests/undo_tree.rs::the_visualizer_follows_edits_made_while_it_is_open` |
| R30 | `core/tests/undo_tree.rs::c_q_goes_back_to_where_the_visualizer_opened` |
| R32 | `core/tests/undo_tree.rs::a_history_that_does_not_fit_the_file_is_passed_over` (last part) |
| R33, R36, R39 | `core/tests/undo_tree.rs::saving_a_file_keeps_its_history_and_visiting_it_brings_it_back` (name suffix, mode 0600, head of the file, the other file's edit left out) |
| R34, R45 | `core/tests/undo_tree.rs::secrets_keep_no_history_and_histories_can_be_purged`, `core/src/undo_history.rs::secret_tests::secrets_are_known_by_name_extension_and_place` |
| R35 (paused) | `core/tests/data_safety.rs::undo_histories_are_not_written_while_saving_is_paused` |
| R35 (revert) | `core/tests/auto_revert.rs::the_undo_history_kept_follows_the_revert` |
| R38 | `core/src/undo_history.rs::trim_tests::a_history_loses_its_oldest_steps_and_still_fits_the_text` |
| R41 | `core/tests/undo_tree.rs::a_history_that_does_not_fit_the_file_is_passed_over` |
| R41 (session) | `core/tests/undo_tree.rs::a_session_restores_files_with_their_histories` |
| R42, R43 | `core/tests/undo_tree.rs::saving_a_file_keeps_its_history_and_visiting_it_brings_it_back`, `core/tests/undo_tree.rs::reopened_files_each_get_their_history_back_in_their_own_tree`, `core/src/txn.rs::tests::added_steps_are_branches_that_nothing_joins` |
| R44 | `core/tests/undo_tree.rs::write_file_keeps_the_history_under_the_new_name` (write-file only) |

**No test checks:** R5 (dropped text keeps ids; only implied), R7 for a runtime older than
version 19, R11 for `Restored` entries not being reported, R16/R17 passing over steps of removed
buffers (FILES-0008 has no named test here), R21's exact byte formula, R24 (no trim under the visualizer or a prompt), R25 (a removed
buffer's tree and text go), R26, R31, R37, R38's doubling and removal when nothing fits, R40
(the writer thread: coalescing, order, flush, the stderr message; only the ignored measurement
turns it on), R44 for renames by dired or of a directory above, the moved history's `path`
rewrite, and the secret destination case; R47 (two names for one file).

### New rules (2026-11-21)

| Rule | Test |
|---|---|
| R50 | `core/tests/editor.rs::{an_undo_that_no_longer_fits_is_refused_whole, a_redo_or_a_goto_that_no_longer_fits_is_refused_whole, steps_that_still_fit_are_undone_after_an_outside_change}` |
| R51 | `core/tests/editor.rs::a_failing_batch_changes_nothing` (the panic case untested). |
| R52 | Untested. |
| R53 | `core/tests/undo_tree.rs::a_restored_history_counts_toward_the_limits` |
| R54 | `core/tests/undo_tree.rs::a_transaction_larger_than_the_limit_is_discarded_with_a_message` |
| R55 | Untested. |
| R56 | Untested. |
| R57 | Untested. |
| R58 | `core/tests/undo_tree.rs::a_history_that_does_not_fit_the_file_is_passed_over` (bad hash and text only; no out-of-range indices, no fuzz). |
| R59 to R61 | Untested. |
| R62 | Untested for histories (the shell's writer: `shell/src/session.rs::the_session_is_written_through_no_link_put_beside_it`); `core/src/fs.rs::tests::a_link_at_a_private_files_name_is_replaced_not_followed` (the writer histories use) |
| R63 to R65 | Untested. |
| R66 | Untested (fails today: D15). |
| R67 | Untested (fails today: D16). |
| R68 | `core/tests/undo_tree.rs::a_purge_after_a_save_is_not_undone_by_the_writer` (purge; the secret case and a rename's move wait the same way, untested) |
| R69 | Untested. |
| R70 | Untested (the blanking of the log; the secret tests in `core/tests/principals.rs` check queries and kills only). |

Untested new rules: 11 of 16; second pass: 5 of 5.

Third pass (2026-11-22):

| Rule | Test |
|---|---|
| R71 | `core/tests/principals.rs::undo_and_redo_by_another_principal_leave_an_owner_only_buffer_alone` |
| R72 | `core/src/txn.rs::tests::trimming_goes_by_the_order_of_joins_not_the_wall_clock` (the trim; the visualizer's ages unchecked) |
| R73 | `core/src/undo_history.rs::version_tests::an_older_edom_never_writes_over_a_newer_history` (the writer; the move's case unchecked) |
| R74 | Untested. |

Untested third-pass rules: 4 of 4.

### Tests to tag

Tagged today: the two R46 tests of `core/tests/undo_tree.rs`, the two of `core/src/txn.rs`,
`core/src/undo_history.rs::secret_tests::secrets_are_known_by_name_extension_and_place` and
`core/src/undo_viz.rs::tests::relative_times_are_written_as_undo_tree_writes_them`. Every other
test in the tables above checks a rule and has no `// spec: core/transactions#Rn` comment;
first: `core/tests/editor.rs::every_content_change_is_logged_with_its_source` (R1, R2, R6),
`core/tests/editor.rs::a_failing_batch_changes_nothing` (R3, R51),
`core/tests/batch.rs::a_base_revision_that_is_no_longer_current_refuses_the_batch` (R4),
`core/tests/undo_tree.rs::saving_a_file_keeps_its_history_and_visiting_it_brings_it_back` (R10,
R33, R36, R39, R42), `core/tests/undo_tree.rs::a_history_that_does_not_fit_the_file_is_passed_over`
(R32, R41, R58), `core/tests/data_safety.rs::undo_histories_are_not_written_while_saving_is_paused`
(R35), `core/src/undo_history.rs::trim_tests::a_history_loses_its_oldest_steps_and_still_fits_the_text`
(R38), `core/tests/undo_tree.rs::write_file_keeps_the_history_under_the_new_name` (R44),
`core/tests/editor.rs::typed_characters_amalgamate_only_when_asked` (R20).

## 10. Divergences

- **D9** Resolved (leftovers, the owner's decision): the app starts with amalgamation on
  (R20b, `shell/src/startup.rs::tests::the_app_groups_twenty_typed_characters_to_an_undo_step_outside_evil`);
  `Editor::new` keeps it off, so the tests' and benches' editors undo a character at a time.
- **D10** Resolved: undo, redo and `undo_goto` try a step's changes on copies of the ropes
  first (`core/src/undo_fit.rs`) and refuse a step that does not fit whole, with R50's message;
  `Ed::draw_buffer` forgets the undo history of a buffer whose text it changed.
- **D11.** Resolved (security round 2): histories are written with `write_private_here`.
- **D12** Resolved: `graft_history` counts what it adds (`undo_count_restored`) and trims once
  past `undo-strong-limit`.
- **D13. No bound on the steps the visualizer draws.** `core/src/undo_viz.rs` draws every step;
  a restored history of the largest size has about half a million.
- **D14** Resolved: `undo_trim` says R54's message when the current step's transactions go.
- **D15. A batch with a tree operation skips the text path's checks (R66).**
  `apply_batch` sends a batch without tree operations to `apply_ops`
  (`core/src/batch.rs:257`), which goes through `Editor::edit` and its 64 KiB minibuffer
  bound (`core/src/editor.rs:2777`), `region_after_lisp_edit` and `windows_after_command`
  (`core/src/editor.rs:2749`), and `commit`'s `evil_note_change` (`core/src/editor.rs:2859`).
  Any other batch's text operations go through a bare `Recorder` in `apply_one`
  (`core/src/batch.rs:406`) and `commit_batch` (`core/src/batch.rs:448`), which has none of
  these: a Lisp prompt's input can pass 64 KiB by adding one `set-attr` to the batch.
- **D16. Undo of a mixed step replays its text when its tree changes fail (R67).**
  `replay_mixed` ignores `replay_tree_change`'s result (`core/src/batch.rs:618`, still so on
  2026-11-22), and
  `steps_fit` counts every tree change as fitting (`core/src/undo_fit.rs:50`): a step whose
  node was removed for good (tree R39) or replaced by a page's patch has its text changes
  undone and its tree changes silently not, and is reported as undone.
- **D17: resolved on 2026-11-22 (branch `data-and-packages`).** Every removal, the secret
  case and a rename's move first wait for the writer (`HistoryWriter::wait`, a flush that
  answers once what was handed over before is written); the move still reads and writes on
  the editor's thread after that wait. The text as found:
- **D17. History removals race the writer thread (R68).** With the writer on (the owner's
  run), `save_undo_history` hands the history to `edom-undo-history`
  (`core/src/undo_history.rs:644`), but `undo_history_purge` (`:404`),
  `undo_history_purge_all` (`:429`), the secret case (`:635`) and `undo_history_moved`
  (`:685`, `:686`) remove files on the editor's thread at once, while the writer may still
  hold a job for that name (`core/src/undo_history.rs:919`). Saving then running
  `undo-history-purge` within the writer's latency says `Removed the saved undo history of
  P` and then the history, with the deleted text it holds, is written again; saving then
  renaming the file leaves the history written under the old name (an orphan, found only by
  purging all) and moves the older one on disk. `undo_history_moved` also reads and writes
  the file on the editor's thread.
- **D18. R50's "forget or refuse" is kept by `draw_buffer` alone (D10 reopened in part).**
  `Ed::replace_buffer_text` (`packages/api/src/ed/text.rs:28`) and
  `Editor::replace_buffer_text` (`core/src/editor.rs:1351-1358` on 2026-11-22) replace a buffer's whole text
  "read-only or not" without forgetting its undo tree, as does the projection of a rendered
  form (`core/src/focus.rs:192`, tree D7). The fit check (R50) then refuses most steps, but
  a step that happens to fit the new text (an insertion's undo where the same characters
  now stand) is replayed on text it was never made for.
- **D17: checked against the code on 2026-11-22 (third pass).** `undo_history_purge`,
  `undo_history_purge_all` and `undo_history_moved` call `undo_history_wait` first
  (`core/src/undo_history.rs:413`, `:426`, `:696`), as does the secret case (`:646`).
- **D19. Undo replays steps in an owner-only-edits buffer for any principal (R71).**
Resolved (fourth round): `undo`, `redo` and `undo_goto` refuse, changing nothing, when a transaction of a step they would replay is in a buffer `refuse_others_edit` refuses for the acting principal (`Editor::replay_allowed`); the commands return the `effect-denied` error. As found:   `undo`, `redo` and `undo_goto` (`core/src/editor.rs:3378-3460`) and their commands
  (`core/src/editor.rs:4086-4105`) never call `refuse_others_edit`, which only the edit path
  (`core/src/editor.rs:3003`) and batches (`core/src/batch.rs:323`) call; `undo` and `redo` are
  in `EDITS_ONLY` (`core/src/principal.rs:73-74`). Found by reading.
- **D20. Trimming goes by wall time (R72).** Resolved (fourth round): in part: each step keeps the order it was last joined in (`UndoNode::seq`, a count the tree keeps; 0 for a step put back from a saved history, which is older than any this run made), and the trim goes by it. Left: a saved history keeps no count, so its own steps are trimmed by their numbers; the visualizer still shows `now - time`, so a stamp in the future reads as now. As found: `UndoTree`'s trim takes the tips oldest first
  by `(time, node)` (`core/src/txn.rs:255-259`), `time` being the editor's wall clock in
  seconds (`core/src/editor.rs:533-537`); the visualizer shows `now.saturating_sub(time)`
  (`core/src/undo_viz.rs:211`, `:256`), so a stamp in the future reads as `now`.
- **D21. A newer history is written over (R73).** Resolved (fourth round): `write_history` (the writer thread's and the direct one) leaves a file whose `(version N)` is newer than this build's as it is and says the history was not saved; `undo_history_moved` moves a newer history whole and never removes one at the new name. As found: `History::from_text` refuses a higher
  version (`core/src/undo_history.rs:153-155`) and the visit then has no history, but the next
  save's `save_undo_history` (`core/src/undo_history.rs:633-663`) writes this build's history
  to the same name with `write_history` (`:839-857`), and `undo_history_moved` removes the
  file at the old and the new name before it tries to read it (`:697-699`).
- **D22. Histories are named by the path as visited (R74).** `undo_history_file` hashes
  `buffer_file`'s path, the path as visited (`core/src/undo_history.rs:498-502`;
  `spec/core/files.md` D22); `buffer_history` gives no history for a path that is not UTF-8
  (`core/src/undo_history.rs:566`), which holds, but `restore_undo_history` compares
  `path.to_str()` (`:747`), so this part of R74 is met.

### Fourth pass (2026-11-22)

- **R74's change of name across builds:** the history of a file reached through a link
  that the previous build wrote under the path as visited is neither loaded nor purged by
  this build (`core/src/undo_history.rs:501-507`, `:409-419`). The rule and divergence are
  `spec/core/files.md#R93` and its D28.
- **R74 reopened in part: the recorded `path` is still the path as visited.** The file's
  name now comes from the resolved path (`undo_history_file`, `core/src/undo_history.rs:503`),
  but `buffer_history` records `buffer_file` as visited (`:570`) and `restore_undo_history`
  compares the record with the path as visited (`:768`). A file visited once through a
  link and once by its real path shares one history file whose recorded path matches only
  one of them: the other visit does not load it, and its next save writes its own history
  over it, so the first visit's undo history is lost. Found by reading.
