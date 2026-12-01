# Decisions: the core (A)

Same format as `../decisions.md`.

## A-0001 The tree is a flat table of nodes; the root is node 0

- **Date:** 2026-11-14
- **Context:** Invariant 1 wants one runtime-owned tree. The MTS needs a root, containers and
  text nodes. `BufferId` must stay a positive integer and the first buffer must stay id 1.
- **Decision:** `Tree` stores nodes in a `Vec` indexed by `NodeId`. A node has a parent, ordered
  children, a name and a `NodeKind` (`Root`, `Container`, `Text(Buffer)`; the enum is
  `#[non_exhaustive]` so page and UI kinds can be added). The root is id 0, ids are handed out in
  creation order and never reused, and a buffer's id is its node id. Only the root and containers
  take children. An id that names a non-text node is `unknown-buffer` to the protocol.
- **Not done:** removing or moving nodes, and logging structural changes as transactions. Node
  creation is not in the undo log. Removing a buffer needs a rule for the undo steps that refer to
  it, which is better decided when something needs it.
- **Alternatives:** an arena crate or `Rc` links (more machinery than three node kinds need);
  a separate id space for buffers (two names for one thing).

## A-0002 ropey, with lines breaking at LF only

- **Date:** 2026-11-14
- **Decision:** Buffer text is a `ropey::Rope`. Its char indices are the protocol's positions, so
  nothing converts. ropey's `cr_lines` and `unicode_lines` features are off: a line ends at `\n`
  and nowhere else, which is what the line commands and a renderer expect. `Buffer::rope()`
  exposes the rope (and the crate re-exports `ropey`) so readers can take lines and chunks
  without copying; `Buffer::text()` still returns a `String` for the callers that already use it.
- **Alternatives:** a hand-written rope or piece table (no reason to own that code); crop or
  xi-rope (byte-indexed, so every protocol position would need converting).

## A-0003 Text properties are per-name span lists; typing inside a span extends it

- **Date:** 2026-11-14
- **Context:** The protocol defines `set-prop` on a range and says nothing about what happens to
  properties when text is inserted or deleted, or whether property changes are undoable.
- **Decision:** For each property name the buffer keeps a sorted list of disjoint spans, with
  equal neighbours always merged, so the representation is canonical. `set-prop` overwrites that
  name on the range (splitting what it overlaps); a nil value removes it. Deleting text clips and
  shifts spans. Inserted text takes a property only when the insertion point is strictly inside a
  span of it; text inserted at either edge of a span stays outside. Property changes are logged
  and undone like text changes: a deletion records the property fragments it removed and its
  undo reinserts the text carrying exactly those, so undo restores properties exactly.
- **Cost:** an edit touches every span to its right, per name. Fine for the MTS; an interval tree
  or storing spans in the rope's leaves is the upgrade if a buffer ever carries very many spans.
- **Alternatives:** Emacs's rule (plain `insert` never inherits, `insert-and-inherit` and
  stickiness decide) needs stickiness in the contract; properties excluded from undo (then a
  `reversible` command that sets faces would not be reversible).

## A-0004 Batches are atomic by record and rollback

- **Date:** 2026-11-14
- **Context:** The facade cloned the buffer for every batch so a failing operation could be
  discarded. That is a full copy per keystroke.
- **Decision:** A `Recorder` applies operations to the buffer in place and records each as an
  invertible `Change`. If one fails, the recorded changes are inverted in reverse order and point
  is restored. The same inverses implement undo, so there is one code path to get right, and the
  property tests check it against a model.
- **Measured:** `self-insert-command` through `handle_key` in a 9 MiB buffer took about 2.9 µs
  per key in one run (release build, Apple Silicon laptop;
  `cargo test -p edom-core --release --test all -- --ignored --nocapture editor::`).
- **Alternatives:** validate the whole batch first, then apply (needs a second implementation of
  every operation's effect on positions, because later operations see earlier ones).

## A-0005 What the log holds, and what the revision counts

- **Date:** 2026-11-14
- **Decision:** `Editor::log()` is one append-only list for all buffers. A batch that changes
  content (text or properties) is an `Edit` entry with its source, invoke id, changes and point
  before and after. Undo and redo append `Undo { of }` and `Redo { of }` entries that point at
  the edit they replay, so the log alone says how the present state came about. A batch that
  only moves point is not logged and cannot be undone (effect class `local`), but it still gets
  a revision, because the protocol says every batch does and a renderer can then treat "revision
  changed" as "redraw". Undo and redo bump the revision once per transaction replayed.
- **Not done:** the log and the undo tree grow without bound. Trimming needs a policy.
  *Revised by decision 0155: each buffer's tree is held to `undo-limit`, its branches too
  (A-0012), and the entries of steps that went lose their text; the log's entries themselves
  still grow without bound.*


## A-0006 One undo tree for the whole editor

- **Superseded** by WS-0005 (one tree per workspace) and then by UT-0003
  (docs/design/decisions/undo-tree.md: one tree per buffer). What a step is, branching, redo and
  `undo_goto` are as below, within each buffer's tree.
- **Date:** 2026-11-14
- **Context:** Invariant 3 says one undo. A step can span buffers (one native command, or one
  Lisp invoke, editing two of them).
- **Decision:** The undo tree is global. Each node is one step: the edit transactions that share
  a group (an invoke id, or one run of a native command; a batch applied outside both is its own
  step). A new transaction joins the current node when the groups match and nothing has branched
  off that node; otherwise it starts a child. Undo moves to the parent and never deletes
  anything, so undoing and then editing leaves the undone step as a sibling branch. Redo follows
  the branch most recently created or undone from; `redo_branches` and `select_redo_branch`
  enumerate and switch, and `undo_goto` travels to any node. Undo restores point to where it was
  before the step, redo to where it was after.
- **Alternatives:** per-buffer undo as in Emacs (a multi-buffer step could then be half undone);
  Emacs's "undo is itself an undoable edit" (keeps everything but is linear and hard to steer).

## A-0007 Typed characters are separate undo steps unless amalgamation is switched on

- **Date:** 2026-11-14
- **Decision:** By default every `self-insert-command` is its own step, which is what the
  existing core and integration tests expect. `Editor::set_amalgamate_inserts(true)` makes
  consecutive self-inserts share a step, up to 20 characters as in Emacs; any other command, an
  undo, or an edit from another source ends the run.

## A-0008 Keymap layers

- **Date:** 2026-11-14
- **Decision:** A layer is a named trie from chords to commands with an integer precedence;
  higher wins, and between equal precedences the newer layer wins. A layer is consulted when it
  is enabled everywhere or in the buffer at hand. Predefined: `global` (0, everywhere), one
  `buffer:<id>` layer per buffer (100, that buffer only) and `universal-argument` (1000, on only
  while a prefix argument is being typed). `define_layer` creates more at runtime. Because layers
  have ordinary names, the protocol's `bind-key` can already target a buffer's layer.
- **Lookup:** for the keys typed so far, ask the active layers from the top; the first that says
  anything decides. A command there runs, even if a lower layer has longer bindings under the
  same keys. A prefix there waits for more keys, and the continuation is again looked up in every
  layer, so prefixes from different layers merge. A single unmodified printable key that no layer
  binds runs `self-insert-command`, reported as the pseudo-layer `default`.
- **Within a layer the newest binding wins:** binding `C-c u` when `C-c` ran a command turns
  `C-c` into a prefix, and binding `C-c` to a command drops what was under it. The protocol has
  no error kind for the conflict, and init files rebinding keys should just work.
- **Shadowing:** `KeyDescription` is unchanged (adding a field would break struct literals in
  other crates). `Editor::key_bindings` returns every active layer's answer for a key in
  precedence order; the first is the winner and the rest are what it shadows. The interactive
  `describe-key` message includes the docstring and the shadowed bindings.

## A-0009 The prefix argument is a transient layer

- **Date:** 2026-11-14
- **Decision:** `universal-argument` (`C-u`), `digit-argument` (`M-0`..`M-9`) and
  `negative-argument` (`M--`) are ordinary commands. While an argument is being typed the
  `universal-argument` layer is enabled and binds the plain digits and `-`, so they extend the
  argument instead of self-inserting, and `describe-key` can say so. The next other command
  receives the value in `Invocation::prefix_arg` or `RemoteInvocation::prefix_arg` and the state
  is cleared. `C-u` is 4, each further `C-u` multiplies by 4, `C-u` after digits ends the
  argument so a digit can be the command.
- **Simplifications:** the argument is numeric only (Emacs's raw form, which distinguishes
  `C-u` from `4`, does not fit `Option<i64>`), and `-` always toggles the sign.

## A-0010 Change summaries are opt-in and undo is reported as `native`

- **Date:** 2026-11-14
- **Decision:** `Editor::set_change_tracking(true)` makes the editor queue a protocol
  `TxnSummary` for every log entry; `drain_changes` hands them to the host, which decides whether
  to send hooks. Off by default so a host that never drains does not accumulate them. `changes`
  is the number of primitive changes in the transaction. Undo and redo entries carry the source
  `native`, since the core applies them whoever asked.

## A-0011 Transaction sources of the default commands

- **Date:** 2026-11-14
- **Decision:** Edits made by the built-in editing commands (typing, newline, deletion, kill,
  yank) are logged with source `user`, as in the facade. `native` is for Rust code calling
  `apply_ops` on its own account, and for undo and redo entries.

## A-0012 Undo trimming holds the whole tree to the limit

- **Date:** 2026-11-21
- **Context:** decision 0155 trimmed a tree by walking the path from the root to the current
  step: the newest steps that fit in `undo-limit` stayed. Steps on branches undone from were
  not counted against the limit, so a tree whose bytes were mostly in those branches was never
  brought under `undo-strong-limit`, and every later edit walked the path again for nothing.
- **Decision:** a trim drops the oldest steps of the whole tree until what is left fits in
  `undo-limit`, as undo-tree's `undo-tree-discard-history` does: the candidates are the tips of
  branches off the current path and the oldest step on the path (which becomes the root); the
  older goes first, by time and then by step number. One pass over the tree and a heap of tips
  (`UndoTree::trim`), and each trim ends within `undo-limit`, so trims stay rare.
- **Alternatives:** dropping whole side branches before any path step (loses a recent branch
  before a very old path step); counting only the path (the bug).
