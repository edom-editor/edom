# The node tree

Specification of `core/src/tree.rs` and the editor's tree operations around it
(`core/src/editor.rs`, `core/src/batch.rs`). Written from the code as of 2026-11-21.

## 1. Scope

The tree is invariant 1 ("one tree"): every buffer, page and interface element the runtime
holds is a node of it. This file covers what a node is (kind, id, parent, children, name,
authority), elements and their attributes and roles, text leaves as far as the tree sees them,
the structural operations (insert, move, remove, detach, attach, graft), the change journal a
style or layout engine reads, fragments built off the tree's thread, and detached trees (trees
outside an editor).

Not covered here:

- The text inside a leaf (rope, positions, properties, read-only): `spec/core/text.md`.
- How tree edits are logged, grouped into undo steps, undone and redone, and what hooks are told:
  `spec/core/transactions.md`. This file says only which editor operations are transactions.
- Workspaces and windows, which are nodes of this tree: `spec/core/windows.md`.
- Text projection of a subtree (`core/src/project.rs`) and positions `(node, offset)`: named
  where the tree depends on them, not specified.
- The web mirror's synchronisation with a live page (`core/src/web.rs`), styling and layout
  (`style/`, `engine/`).

## 2. Terms

- **Node id**: a `u64` (`NodeId`) naming one node of one tree.
- **Live node**: a node reachable from the root; `Tree::node` returns it.
- **Removed node**: a node taken out for good; its id names nothing from then on.
- **Detached node**: a node taken out by an undoable removal and kept so that undo can put the
  same node back. Not live.
- **Element**: a node of kind `Element`, with a local name and attributes.
- **Text leaf**: a node of kind `Text`, holding a `Buffer` (`spec/core/text.md`).
- **Buffer**: a text leaf that is not inline text. In an editor its parent is a `document`
  element and it is that element's first child. Its `BufferId` is the leaf's node id.
- **Inline text**: a text leaf whose parent is an element with a local name other than
  `document` (the words of a paragraph).
- **Document element**: an element with local name `document` (`DOCUMENT`).
- **Rendered form**: the first element child of a document element; a renderer shows it in place
  of the buffer's text.
- **Document order / preorder**: parents before children, siblings in the order of their
  parent's child list.
- **Journal**: the bounded list of `TreeChange` entries the tree keeps, each with a sequence
  number.
- **Fragment**: a subtree built outside its tree, whose nodes already carry the ids they will
  have in it.
- **Detached tree**: a `Tree` made with `Tree::detached()`, owned by whoever made it, outside any
  editor's log (not to be confused with a detached node).

## 3. Interface

Rust (`edom_core`, re-exported from `core/src/lib.rs`; the package facade `edom_api` exposes only
`NodeId`):

| Item | Contract |
|---|---|
| `Tree::ROOT: NodeId = 0` | The root's id (R1). |
| `Tree::detached() -> Tree` | A new tree with only the root (R46). `Tree::new` is crate-private and identical. |
| `Tree::root`, `node(id)`, `element(id)`, `buffer(id)` | Readers; `None` for any id that is not live (R3). |
| `Tree::len`, `is_empty`, `id_bound`, `iter` | Live count (R6), always `false`, id bound (R5), live nodes in id order. |
| `Tree::descendants`, `ancestors`, `is_within`, `index_in_parent` | Preorder subtree (R16), innermost-first ancestors ending at the root, ancestry test (a node is within itself), position among the parent's children. |
| `Tree::text_content(id)` | R17. |
| `Tree::element_by_id(root, id)` | R18. |
| `Tree::is_buffer`, `document_of`, `buffers`, `rendered_form` | R12, R13, R19. |
| `Tree::insert_element`, `append_element`, `insert_text`, `append_text`, `insert_subtree`, `append_subtree` | R21. On the editor's tree only the editor calls them (R35). |
| `Tree::set_attr(id, name, Option<&str>) -> Result<Option<String>>` | R23. |
| `Tree::set_text(id, text) -> bool` | R24. |
| `Tree::set_authority(id, Authority) -> bool` | R20. |
| `Tree::move_node(id, parent, index) -> Result<(NodeId, usize)>` | R25. |
| `Tree::remove(id) -> Result<Removed>` | R26. |
| `Tree::graft(parent, index, Fragment) -> Result<NodeId>` | R29. |
| `Tree::ids() -> NodeIds`; `Fragment::build(&NodeIds, NodeSpec, Authority)`; `Fragment::{top, len, node, iter, text_content}` | R4, R28. |
| `Removed::{iter, len, is_empty, extend, drop_elsewhere}` | R31. |
| `Tree::change_seq`, `changes_since(seq)`; `TreeChange::{Inserted, Removed, Attr, Text}` | R32 to R34. |
| `Node::{id, parent, children, name, kind, authority, as_text, element, role}` | Accessors of the fields in §2. |
| `NodeKind::{Root, Element(ElementData), Text(Buffer)}` (`#[non_exhaustive]`), `NodeKind::name` | R7. |
| `ElementData::{new, local_name, attr, attrs, id, classes, has_class, role}` | R8 to R10. |
| `Authority::{Owned (default), Mirrored, Bridged}` | R20. |
| `Role` (`#[non_exhaustive]`), `Role::from_name`, `Role::name` | R10. |
| Error kinds `UNKNOWN_NODE` (`"unknown-node"`), `NOT_A_CONTAINER` (`"not-a-container"`), `CANNOT_REMOVE` (`"cannot-remove"`), `NOT_AN_ELEMENT` (`"not-an-element"`) | §6. |
| `Editor::tree() -> &Tree` | The editor's tree, read-only; it changes only through the editor. |
| `Editor::insert_element`, `insert_text_node`, `remove_subtree`, `move_node`, `set_attribute` | Undoable tree edits, R35 to R38. |
| `Editor::create_buffer`, `create_buffer_in`, `create_text_node`, `create_container`, `rename_node`, `buffer_document` | Buffers and containers, R14, R15. Not transactions. |
| `Editor::remove_node`, `remove_buffer` | R39. Not a transaction. |
| `Editor::attach_document`, `attach_rendered` | R40. Not a transaction. |

Protocol (`docs/reference/protocol.md`, `ops` and `query`): the batch operations `insert-node`,
`remove-node`, `move-node`, `set-attr` (R41), and the queries `node`, `text`, `element-by-id`,
`document`, `elements` (R42, R43).

Control Lisp (`docs/reference/lisp-api.md`, `lisp/runtime/api.rkt`): `buffer-document`,
`node-kind`, `node-tag`, `node-role`, `node-authority`, `node-parent`, `node-children`,
`node-attributes`, `node-attribute`, `node-text`, `element-by-id`, `elements-by-role`,
`elements-by-tag`, `node-insert!`, `node-remove!`, `node-move!`, `node-set-attribute!`. Each is
the protocol operation or query of the same meaning; their contracts are those of R41 to R43.

No commands, settings or hooks belong to this part.

## 4. Behaviour

### Ids and nodes

- **R1.** A tree has exactly one root: id 0, kind `root`, name `"root"`, authority `Owned`,
  parent none. The root MUST NOT be removed, detached or moved (error `cannot-remove`).
- **R2.** Node ids MUST be handed out from one counter per tree, starting at 1, in increasing
  order; each new node takes the next id not yet taken. An id MUST NOT be reused, whether its
  node was removed, or the id was taken and never used.
- **R3.** `Tree::node(id)` (and every reader built on it) MUST return `None` for an id never
  handed out, an id taken but not yet filled, a removed node and a detached node. Such an id
  named as a parent or operand is `unknown-node`.
- **R4.** `NodeIds` (from `Tree::ids`) shares the tree's counter and MAY be sent to another
  thread. Taking `count` ids takes the consecutive block `[first, first + count)` atomically.
  Ids the tree takes afterwards skip that block.
- **R5.** `Tree::id_bound()` is one more than the largest id taken so far by the tree or any
  `NodeIds` clone of it.
- **R6.** `Tree::len()` is the number of live nodes, the root included; removed and detached
  nodes do not count.
- **R7.** A node is of one of three kinds, named `"root"`, `"element"` and `"text"`. Only the
  root and elements MAY have children; adding a child to a text leaf is `not-a-container`. A
  failed add takes no id.

### Elements, attributes and roles

- **R8.** An element has a local name (any string, compared exactly, case-sensitive) and an
  ordered list of attributes, each a name and a string value. A new attribute is appended at the
  end; changing an existing one keeps its place; removing one deletes it, and setting it again
  appends it at the end. `id`, `class` and `style` are ordinary attributes.
- **R9.** `classes()` is the `class` attribute split on ASCII white space (absent attribute: no
  classes). `id()` is the `id` attribute.
- **R10.** An element's role is, first, the role the `role` attribute names, if it names one;
  otherwise the role its local name implies; otherwise none. Role names accepted in a `role`
  attribute, exactly as written: `document`, `link`, `button`, `textbox` or `text-field`,
  `heading`, `img` or `image`, `list`, `listitem`. Local names that imply a role: `document`
  (Document), `a` with an `href` attribute (Link), `button` (Button), `input` and `textarea`
  (TextField), `h1` to `h6` (Heading), `img` (Image), `ul` and `ol` (List), `li` (ListItem). A
  role attribute that names no role falls through to the local name. A role's reported name
  (`Role::name`, the `node` query's `role`) is `document`, `link`, `button`, `textbox`,
  `heading`, `img`, `list` or `listitem`.

### Buffers and documents

- **R11.** A text leaf holds a `Buffer` whose id is the leaf's node id.
- **R12.** A text leaf is a buffer (`is_buffer`) unless its parent is an element whose local
  name is not `document`; then it is inline text. `Tree::buffers()` yields the buffers in id
  order and no inline text. `document_of(id)` is the parent of text leaf `id` when that parent is
  a `document` element, else `None`.
- **R13.** `rendered_form(document)` is the first child of `document` that is an element, or
  `None` when `document` is not a `document` element or has no element child.
- **R14.** Creating a buffer (`create_text_node`, `create_buffer_in`, `create_buffer`) takes two
  consecutive ids: the text leaf gets the smaller, `n`, and its `document` element `n + 1`. The
  document element is appended under the parent and the leaf is its only child. Both carry the
  buffer's name. It is not a transaction. `create_buffer` puts the buffer under the current
  workspace's element. `create_container` appends an element `group` with the given name.
  A new editor's tree is: the first buffer `*scratch*` as node 1, its document node 2, the first
  workspace element (local name `workspace`, name `"1"`) node 3 under the root, holding node 2.
- **R15.** A node's name is a buffer's or workspace's name and is empty for every other node the
  tree makes (elements and text inserted by `insert_*`, subtrees, fragments).
  `Editor::rename_node` renames a node and, when it is a buffer, its document element too.
  Renaming notes nothing in the journal.

### Readers

- **R16.** `descendants(id)` is `id` and every live node below it in document order; for an id
  that is not live it is empty.
- **R17.** `text_content(id)` is the concatenation of the text of every text leaf at or below
  `id`, in document order, with nothing between them. It is not the projection (the `text` query
  is, R42).
- **R18.** `element_by_id(root, id)` is the first element in document order, `root` included,
  whose `id` attribute equals `id` exactly, or `None`.

### Authority

- **R19.** Authority says who has the last word on a node's content: `Owned` (the runtime: every
  change is its own to make and undo), `Mirrored` (a copy of content that lives elsewhere, such as
  a web page; changes may be overwritten by the source), `Bridged` (a stand-in for something
  outside the app).
- **R20.** A node made by `insert_element`, `insert_text`, `insert_subtree` (each node of it) or
  buffer creation MUST take its parent's authority at the time it is made. A fragment's nodes
  keep the authority the fragment was built with, whatever the parent's. `set_authority(id, a)`
  sets one node's authority only (not its descendants'), notes nothing in the journal, and
  returns `false`, changing nothing, when `id` is not live. A web page's mirrored nodes, and only
  they, are `Mirrored`; the buffer's leaf and document element stay `Owned`. No node is made
  `Bridged` by anything in the workspace.

### Structural changes (any tree)

- **R21.** Inserting at `index` places the new node at position `min(index, number of
  children)`; `usize::MAX` appends. The parent MUST be live (`unknown-node`) and the root or an
  element (`not-a-container`, message `node P is a text node and cannot have children`).
  `insert_subtree` builds a `NodeSpec` (`Text(string)` or `Element { name, attrs, children }`)
  in preorder, each node through one insert, and returns the top node's id; its ids are
  therefore consecutive only if nothing else takes ids meanwhile.
- **R22.** Every insert, including the top of a subtree and of a graft, notes `Inserted { node,
  parent }`. `insert_subtree` notes one `Inserted` per node it builds.
- **R23.** `set_attr(id, name, value)`: `id` not live is `unknown-node`; the root or a text leaf
  is `not-an-element`. When the attribute already has `value` (both absent counts), nothing
  changes, nothing is noted, and the result is `value`. Otherwise the attribute is set, or
  removed for `None`, the result is the old value, and `Attr { node, name, old }` is noted.
- **R24.** `set_text(id, text)` replaces the whole text of leaf `id` and notes `Text { node }`.
  It returns `false`, noting nothing, when `id` is not a live text leaf or already holds `text`.
  It is for detached trees; an editor's text changes only through transactions.
- **R25.** `move_node(id, parent, index)` moves `id` with its subtree. Checked in this order:
  `id` not live, `unknown-node`; `id` the root, `cannot-remove` (`the root node cannot be
  moved`); `parent` not live, `unknown-node`; `parent` a text leaf, or `parent` at or below `id`,
  `not-a-container` (`node ID cannot be moved into node P`). `index` is counted after `id` has
  left its old place and clamped as in R21. Ids do not change. It returns the old parent and
  old index, and notes `Removed { node: id, parent: old parent, nodes }` (`nodes` the subtree in
  preorder, `id` first) followed by `Inserted { node: id, parent }`; a move that would end where
  the node is notes nothing (R48).
- **R26.** `remove(id)` takes `id` and its subtree out for good and returns them as `Removed`,
  parents before children. `id` not live is `unknown-node`; the root is `cannot-remove` (`the
  root node cannot be removed`). It notes one `Removed { node, parent, nodes }` with every id
  that went, `node` first. The ids stay retired (R2).
- **R27.** Detaching (crate-private `detach`, used by undoable removal and by undo of an insert)
  unlinks `id`'s subtree as R26 does, notes the same `Removed` entry and returns the parent and
  index, but keeps the nodes. Attaching (`attach(id, parent, index)`) puts the same nodes back,
  with their ids, names, attributes and text, under `parent` at `index` (clamped), and notes
  `Inserted { node: id, parent }`. It returns `false`, changing nothing, when `id` is not
  detached or `parent` is not live or cannot have children. A detached node stays detached until
  it is attached, or freed by R47.

### Fragments

- **R28.** `Fragment::build(ids, spec, authority)` takes a block of `count(spec)` ids (R4) and
  builds the nodes in preorder: node `i` has id `base + i`, the top is `base` and has no parent,
  every node has `authority` and an empty name. It MAY run on any thread. `Fragment::node(id)`
  is `None` outside `[base, base + len)`.
- **R29.** `graft(parent, index, fragment)` attaches the fragment's top under `parent` at
  `index` (clamped). `parent` MUST be live and able to have children (`unknown-node`,
  `not-a-container`); the fragment MUST have been built with this tree's `NodeIds`, else
  `unknown-node` with message `the fragment was built with the ids of another tree`. On error
  the tree is unchanged and the fragment's ids stay taken and unused. On success it notes exactly
  one `Inserted { node: top, parent }`, whatever the fragment's size, and returns `top`.

### Freeing

- **R30.** Removing a subtree that was grafted whole and has had nothing inserted, removed,
  moved, detached or attached inside it since (fragments grafted inside it excepted) MUST give
  the same result as walking it; the tree keeps a record of such subtrees to remove them without
  visiting their nodes (§8).
- **R31.** `Removed::drop_elsewhere` frees the nodes on the thread `edom-drop` (started on first
  use) when there are at least 256 of them, and on the calling thread otherwise, or when that
  thread cannot be started.

### The journal

- **R32.** Every structural change, attribute change and text change MUST note one journal
  entry, in the order the changes happen: `Inserted` (R22, R27, R29), `Removed` (R26, R27), a
  move's two entries (R25), `Attr` (R23), `Text` (R24, R34). Renaming and `set_authority` note
  nothing.
- **R33.** Entries are numbered from 0 in a new tree. `change_seq()` is the number the next
  entry will get. `changes_since(seq)` yields the entries numbered `seq` and later, oldest first;
  it is `None` when `seq` is older than the oldest entry kept, and an empty sequence when `seq`
  is `change_seq()` or later. A reader that gets `None` MUST treat everything as changed.
- **R34.** The journal keeps the newest 16,384 entries; noting one more drops the oldest. In an
  editor, each applied text transaction, each undo or redo of one, and each wholesale
  replacement of a leaf's text (a rendered form's projection, terminal output, generated
  buffers) notes one `Text { node }` for the leaf.

### Editor tree edits

- **R35.** On the editor's tree, `insert_element`, `insert_text_node`, `remove_subtree`,
  `move_node` and `set_attribute` each apply the change of R21, R27, R25 or R23 and log it as one
  transaction (`Change::InsertNode`, `RemoveNode`, `MoveNode`, `SetAttr`) that undo and redo
  replay with the same node ids (`spec/core/transactions.md`). `remove_subtree` detaches
  (R27) rather than removes.
- **R36.** `remove_subtree` and `move_node` MUST refuse, with `cannot-remove` (`node N holds a
  buffer or a workspace, or is the root`), the root and any node whose subtree holds a buffer or
  a workspace element; an unknown node is `unknown-node`, checked first.
- **R37.** `insert_text_node(parent, ...)` MUST refuse, with `not-a-container` (`node P cannot
  hold inline text`), a live parent that is the root or a `document` element, so that no leaf
  becomes a buffer without a buffer's state; an unknown parent is `unknown-node`, and a text-leaf
  parent `not-a-container` (R21).
- **R38.** `set_attribute` to the value the attribute has, and `move_node` to the place the node
  is, log no transaction.
- **R39.** `remove_node(id)` removes for good (R26), not as a transaction. A buffer id stands for
  its document element. Unknown `id` is `unknown-node`; the root is `cannot-remove`; a subtree
  holding the minibuffer's buffer is `cannot-remove` (`The minibuffer cannot be removed`). Every
  buffer at or below the node, not looking inside rendered forms, loses the state kept for it
  outside the tree (keymap layer, visited file, auto-save file, per-buffer settings and modes);
  logged transactions that name removed nodes stay in the log and undo passes over them.
  Workspace consequences are in `spec/core/windows.md`. `remove_buffer(id)` is `unknown-buffer`
  for an id that is not a buffer.
- **R40.** `attach_document(buffer, spec)` builds `spec` with the document element's authority
  and calls `attach_rendered`. `attach_rendered(buffer, form)`, checked in this order: `buffer`
  has no document element, `unknown-buffer`; the form's top is not an element, `not-an-element`
  (`a rendered document starts with an element`); the buffer has an edit history or is modified,
  `edited` (`Buffer NAME has been edited as text and cannot show a rendered page`). Then every
  child of the document element other than the leaf is removed for good (R26), the form is
  grafted (R29) after the leaf, the leaf's text is replaced by the form's projection and
  `Text { node: buffer }` is noted. None of this is a transaction. It returns the top's id.

### Protocol and Lisp

- **R41.** In an `ops` batch, a node operand is an id or `(new K)`, the top node of the batch's
  `K`-th `insert-node` (from 0); `K` not yet created is `bad-message` (`(new K) but the batch has
  inserted N nodes so far`). `insert-node` with `(text ...)` content obeys R37; element content
  obeys R21. `remove-node` and `move-node` obey R36; `remove-node` detaches. On a live web page's
  element, `remove-node` and `set-attr` of `value` or `edom-do` are requests to the page, not
  edits of the mirror (effect `external`). If an operation fails, nodes the batch inserted are
  removed for good and its other tree changes are undone (`spec/core/transactions.md`).
- **R42.** The `node` query answers, for a live node, `kind`, `name`, `authority` (`"owned"`,
  `"mirrored"`, `"bridged"`), `parent` (id or `()` for the root), `children` (ids in order); an
  element adds `tag`, `role` (R10 name or `()`) and `attrs` in R8 order; a text leaf adds
  `length` (characters) and `buffer` (R12). `text` answers the subtree's projection.
  `element-by-id` answers R18 or `()`. Each is `unknown-node` for a node that is not live.
  `document` answers `document_of(buffer)` or `()`.
- **R43.** The `elements` query walks strictly below its root in document order and returns at
  most 1,000 items and visits at most 50,000 nodes per query, with a cursor to continue
  (`docs/reference/protocol.md`, "The elements of a subtree"; `core/src/remote.rs`).

### Detached trees

- **R44.** A detached tree has the same rules as the editor's except that nothing logs: no
  transaction, no undo, and whoever holds it changes it directly through the public methods.
  Its journal works as in R32 to R34.
- **R45.** A detached tree has its own id counter starting at 1; fragments built for one tree
  are refused by another (R29).
- **R46.** `Tree::detached()` returns a tree holding only the root, with an empty journal at
  sequence 0. The engine keeps the window's own interface (`engine/src/chrome.rs`) and parsed
  documents (`engine/src/document.rs`) in detached trees.

### Settled since

- **R47.** When undo trimming (`spec/core/transactions.md` R46) drops steps, every subtree a
  dropped transaction detached (an undoable removal, an undone insertion) MUST be freed for
  good when it is the top of a detached subtree and no node of it is named by a transaction
  that still has its changes (its anchor, a node, parent or place of a tree change); a subtree
  a step that stays can bring back is kept. Freed nodes go as `Removed` do (R31). A removed
  buffer's steps (R39) free nothing; their detached nodes stay until the session ends.
- **R48.** `move_node(id, parent, index)` where `parent` is `id`'s parent and the clamped index
  (counted after `id` has left) is the index it has MUST change nothing, note nothing and leave
  the records of grafted subtrees (R30) intact; it returns the parent and index as R25 says.
- **R49.** On a tree other than the editor's, a text leaf directly under the root is a buffer
  (R12) with no `document_of`; the editor never makes one (R37). "A buffer's parent is its
  document element" holds on the editor's tree.
- **R50.** A fragment built with another tree's ids MUST be refused with `unknown-node` (R29):
  its ids name nothing in this tree. No other kind is added for it.
- **R51.** An element given the same attribute name twice (`ElementData::new`, a `NodeSpec`,
  a fragment) MUST keep only the first, as an HTML parser keeps the first of a duplicated
  attribute; `attr`, `attrs` and the `node` query then agree.
- **R52.** Authority MUST NOT gate an edit: nothing in the core refuses or treats a change
  differently because a node is `Mirrored` or `Bridged`. "Changes may be overwritten" (R19) is
  the web mirror's resync replacing its nodes (BR-0005), not a rule of the tree.

### Hardening (2026-11-21)

Bounds:

- **R53.** A `NodeSpec` that reaches the tree from the wire (an `ops` batch's `insert-node`) is
  nested at most as deep as the s-expression reader allows: 128 lists
  (`protocol/src/sexp.rs` `MAX_DEPTH`); a deeper frame is refused by the reader with
  `nesting too deep` and no operation of it runs. A frame is at most 16 MiB
  (`MAX_FRAME_LEN`), which bounds one batch's node count and attribute bytes.
- **R54.** A web mirror message holds at most 20,000 elements and texts (`MIRROR_MAX_NODES`,
  closes not counted) and at most 8 MiB (`MIRROR_MAX_MESSAGE`); a message past either is
  dropped whole, before any node of it is built, and the mirror is unchanged.
- **R55.** Every walk over a subtree that runs on the editor's thread (`descendants`, the
  removal walk, `check_free_subtree`, `free_detached`, `attach`, `buffers_below`, the text
  projection, `element_by_id`) MUST use an explicit stack, not recursion, so that a tree of
  any depth (a mirrored page nests as deep as its patches make it, R54 bounds one message
  only) cannot overflow the thread's stack. Recursion is allowed only where the depth is
  bounded by R53, or on a thread whose stack is sized for R54 (the mirror thread, 32 MiB).
- **R56.** Removing, detaching, moving or re-attaching a subtree of `n` nodes costs
  `O(n)` time (or `O(1)` per R30) and MUST NOT be quadratic in `n`; `move_node`'s cycle
  check walks `id`'s subtree once.
- **R57.** Indices from the wire are `u64`; one past `usize::MAX` saturates to
  `usize::MAX`, which appends (R21). A `(new K)` with `K` past `usize::MAX` saturates and is
  then `bad-message` (R41).

Buffers only where the editor makes them:

- **R58.** A text leaf MUST be a buffer only if the editor made it one (R14): a `document`
  element that reaches the tree inside a `NodeSpec` (an `insert-node`'s content at any
  depth, a rendered form, a mirrored page's `<document>` element, a parsed file) MUST NOT
  make the text under it a buffer. `Editor::buffers`, `Tree::buffers` and `is_buffer` MUST
  NOT report such a leaf; a page or a file can never add an entry to the buffer list.
- **R59.** R37's refusal of text directly under the root or a `document` element MUST hold
  at every depth of an `insert-node`'s content, not only for its top node: content that would
  put a text leaf directly under a `document` element is refused whole with
  `not-a-container` and the batch is taken back (R41).

Detached nodes:

- **R60.** `attach(id, ...)` MUST refuse (return `false`, change nothing) an `id` that is
  detached but not the top of its detached subtree (its parent is detached and lists it as a
  child), as `free_detached` does; otherwise the node would be live under the new parent and
  still listed as a child of the detached one, so a later attach of the top would give it two
  parents.
- **R61.** A failed batch (R41) frees, not detaches, the nodes its `insert-node`s made: after
  the refusal `id_bound` is unchanged by the take-back, `len` is what it was before the
  batch, and none of those ids is detached (R3 for each).

Ordering:

- **R62.** A batch's operations apply in order, each seeing the tree the previous ones left;
  a failure at operation `k` takes back operations `k-1` down to `0` in reverse order, so a
  node moved into a node the batch inserted is moved back before that node is freed.
  Requests to a page made by operations before `k` (R41's external cases) are withdrawn
  (`web_commands_rewind`) and none reaches the page.
- **R63.** `NodeIds::take` is the only source of ids and is atomic across threads (R4); a
  fragment built on another thread while the editor inserts nodes gets a block disjoint
  from every id the editor takes. `graft` of such a fragment MUST find each of its slots
  `Free`.

Confidentiality and reach (threat model: guarded package, remote control, web page,
malicious file):

- **R64.** The `text`, `node`, `element-by-id` and `elements` queries MUST be refused with
  `effect-denied` (SEC-0093) when the subtree they read holds a concealed buffer (a secret
  being typed), not only when their node is that buffer or inside it: `(text 0)`, the
  text of a workspace or of the minibuffer's document element are refused while a secret
  prompt is open.
- **R65.** For a batch applied for a guarded principal (a guarded package's command, hook
  or timer; remote control's `eval`), every tree operation's nodes (operand, parent) MUST be
  within the document element of the batch's buffer, else `effect-denied` and the batch is
  taken back: a guarded package edits the buffer it was invoked in (SEC-0091), not another
  buffer's rendered form, another tab's page, or the workspace and window elements.
- **R66.** Attribute names and values and element local names are stored as given (any
  Unicode string, R8); nothing in the tree interprets them as markup. Their total size is
  bounded only by R53/R54. A consumer that writes them out (HTML export, a page, the
  accessibility bridge) escapes them itself.

### Hardening, second pass (2026-11-21)

Rendered forms made by a batch (threat model: a guarded package in its own buffer; any Lisp
command by mistake):

- **R67.** An `insert-node` or `move-node` that would give a buffer's document element an
  element child (and so a rendered form, R13, whose projection replaces the leaf's text) MUST
  be held to R40: refused with `edited` (`Buffer NAME has been edited as text and cannot show
  a rendered page`) when the buffer has an edit history or is modified, and the batch taken
  back. Whatever replaces the leaf's text by a projection MUST NOT run inside a batch that
  later fails (R3 of `spec/core/transactions.md`), and undoing the operation MUST leave the
  leaf's text what it was before it. A buffer's text MUST NOT change outside the log except
  as `spec/core/transactions.md` R50 allows.

The mirror's link to its page:

- **R68.** The attribute `edom-id` (`WEB_ID_ATTR`) of a node of a live web page's mirror
  names the page element that clicks, focus, values and removals of that node reach
  (`web_element`). A batch's `set-attr` of `edom-id` on such a node, and an `insert-node`
  under a live page whose content carries `edom-id` at any depth, MUST be refused with
  `effect-denied`, whatever the command's class: otherwise a `reversible` command re-points a
  harmless link at another element, and the owner's own `RET` (`follow-link`, `web-click`)
  activates that one. Only the mirror (`core/src/web.rs`) sets it.

Undo of tree edits:

- **R69.** Replaying a logged tree change (undo of an `InsertNode`, redo of a `RemoveNode`,
  either way of a `MoveNode`) MUST hold R36 and R39 as the first application did: a replay
  that would detach or move a subtree that now holds a buffer, a workspace or the minibuffer
  MUST be refused, and with it the whole step (`spec/core/transactions.md` R67).

Seams: the secret's subtree (R64) is stated with the query allow-list in
`spec/core/text.md` R89 and owned by `spec/input/minibuffer.md` R86; who a batch is for
(R65) is `spec/security/principals.md` R44; the owner's prompt (R39's minibuffer, and
batches near it) is `spec/security/principals.md` R27.

## 5. State and persistence

In memory, per tree: a vector of slots indexed by node id (`Live`, `Detached` or `Free`), the
shared id counter, the live count, the records of intact grafted subtrees (one per page shown,
roughly), and the journal (a deque of at most 16,384 `TreeChange`s and the sequence number of
its first entry).

Nothing of the tree is written to disk by this part. What the session file records about
buffers and workspaces is in `spec/core/session.md`; node ids are not stable across runs.

## 6. Errors

| Kind | Message | When |
|---|---|---|
| `unknown-node` | `no node N` | An operand or parent that is not live (R3, R21, R23, R25, R26, R39, R42). |
| `unknown-node` | `the fragment was built with the ids of another tree` | R29. |
| `not-a-container` | `node P is a text node and cannot have children` | Insert under a text leaf (R21, R29). |
| `not-a-container` | `node ID cannot be moved into node P` | R25. |
| `not-a-container` | `node P cannot hold inline text` | R37, R41. |
| `cannot-remove` | `the root node cannot be removed` / `the root node cannot be moved` | R26, R25. |
| `cannot-remove` | `node N holds a buffer or a workspace, or is the root` | R36. |
| `cannot-remove` | `The minibuffer cannot be removed` | R39. |
| `not-an-element` | `node N is not an element` | R23. |
| `not-an-element` | `a rendered document starts with an element` | R40. |
| `edited` | `Buffer NAME has been edited as text and cannot show a rendered page` | R40. |
| `unknown-buffer` | (from the buffer lookup) | R39 `remove_buffer`, R40. |
| `bad-message` | `(new K) but the batch has inserted N nodes so far` | R41. |

## 7. Security

The tree acts as no principal of its own; callers are the editor (owner), Lisp batches
(the invoking command's principal and effect class, P-18: tree operations are `reversible`,
the web-page cases of R41 `external`) and the web mirror (a page's content).

Untrusted input reaching the tree: `NodeSpec`s from Lisp `insert-node` and from web pages
(fragments), attribute names and values, and node ids from the wire (`u64`, converted to
`usize` with saturation). Bounds: ids that name nothing are refused (R3); a batch's `(new K)`
is checked (R41); the `elements` query is bounded (R43); buffers, workspaces, the root and the
minibuffer cannot be removed or moved by a batch (R36, R39). There is no bound on the size or
depth of a subtree a caller inserts, or on attribute count or length (a repeated name keeps
its first value, R51); detached nodes are kept only while an undo step can bring them back
(R47).

By attacker (`docs/threat-model.md`):

- **A web page** chooses the shape, depth, names and attributes of its mirrored nodes. It is
  bounded per message (R54) but not in total; it MUST NOT be able to make a buffer (R58),
  overflow the editor thread's stack (R55), or reach another buffer's nodes. Its nodes are
  `Mirrored` (R20) and gate nothing (R52).
- **A malicious file** rendered as a document (`attach_document`, `engine/src/document.rs`)
  has the same reach as a page: R55, R58.
- **A guarded package** or **the remote-control client's `eval`** sends batches and queries:
  wire bounds (R53, R57), no buffer, workspace, root or minibuffer removed or moved (R36,
  R39), no inline text that becomes a buffer (R59), nodes confined to its buffer (R65), no
  read of a secret through a subtree query (R64).
- **Another local process of the same user** does not reach the tree: nothing of it is on
  disk (§5).

## 8. Performance

- **P1.** `graft` builds no node and visits no node: one pointer move per node and one journal
  entry (R29). Measured with the `work` counters (`nodes_built`, `nodes_walked`).
- **P2.** Removing an intact grafted subtree, or an ancestor of one, visits no node of the
  subtree (R30).
- **P3.** Freeing 256 nodes or more happens off the calling thread (R31); applying and replacing
  a 25,005-node page costs the editor's thread no node drops.
- **P4.** The journal holds at most 16,384 entries (R34); a keystroke costs one `Text` entry.
- **P5.** `descendants`, `text_content`, `element_by_id`, `move_node` and `check_free_subtree`
  walk the subtree (linear in its size). Unbounded; no bench.
- **P6.** The slot vector has one entry per id ever taken (`id_bound`), live or not, for the
  tree's life: about 16 bytes per id plus the node. Ids are never reclaimed (R2), so a page
  that keeps replacing its nodes grows it without bound (D3). No bench.
- **P7.** No walk on the editor's thread may recurse per tree level (R55). Unchecked.

## 9. Conformance

Unit tests are in `core/src/tree.rs` (module `tests`).

| Rule | Test |
|---|---|
| R1 | `core/src/tree.rs::tests::nodes_form_one_tree_with_stable_ids`, `removal_takes_the_subtree_and_never_reuses_ids` (remove root), `a_node_moves_with_its_subtree_and_keeps_its_id` (move root); `core/tests/files.rs::nodes_are_removed_with_everything_below_them` |
| R2 | `core/src/tree.rs::tests::nodes_form_one_tree_with_stable_ids`, `removal_takes_the_subtree_and_never_reuses_ids` |
| R3 | `core/src/tree.rs::tests::removal_takes_the_subtree_and_never_reuses_ids`, `a_detached_subtree_comes_back_with_the_same_ids` |
| R4 | `core/src/tree.rs::tests::a_fragment_is_built_on_another_thread_and_grafted_in_one_step` |
| R5 | `core/src/tree.rs::tests::nodes_form_one_tree_with_stable_ids`, `a_fragment_is_built_on_another_thread_and_grafted_in_one_step` |
| R6 | `core/src/tree.rs::tests::removal_takes_the_subtree_and_never_reuses_ids`, `a_detached_subtree_comes_back_with_the_same_ids` |
| R7 | `core/src/tree.rs::tests::only_the_root_and_elements_take_children` (the "takes no id" part is checked only through `len`, not `id_bound`) |
| R8 | `core/src/tree.rs::tests::elements_have_attributes_and_roles`; `core/tests/batch.rs::nodes_can_be_inspected`. Attribute order after change, removal and re-add: unchecked. |
| R9 | `core/src/tree.rs::tests::elements_have_attributes_and_roles` |
| R10 | `core/src/tree.rs::tests::elements_have_attributes_and_roles` (`a[href]`, `role=button`), `a_buffer_is_a_document_element_with_one_leaf` (`document`); `core/tests/tree_edits.rs::moving_a_node_and_setting_attributes_are_undoable`. The aliases `text-field`/`image`, an unknown `role` value, `a` without `href`, and the other local names: unchecked. |
| R11 | `core/src/tree.rs::tests::nodes_form_one_tree_with_stable_ids` |
| R12 | `core/src/tree.rs::tests::a_buffer_is_a_document_element_with_one_leaf`; `core/tests/tree_edits.rs::inserting_an_element_is_a_transaction_that_undo_and_redo_replay_with_the_same_id` |
| R13 | `core/tests/web.rs::a_snapshot_becomes_mirrored_nodes_under_the_buffer_and_its_text`; `core/tests/documents.rs::a_rendered_form_hangs_next_to_the_text_leaf_and_is_not_logged` |
| R14 | `core/src/tree.rs::tests::a_buffer_is_a_document_element_with_one_leaf`; `core/tests/editor.rs::buffers_are_text_nodes_of_one_tree` |
| R15 | `core/src/tree.rs::tests::removal_takes_the_subtree_and_never_reuses_ids` (rename). `rename_node` renaming the document, and "renaming notes nothing": unchecked. |
| R16 | `core/src/tree.rs::tests::nodes_form_one_tree_with_stable_ids`; `core/tests/editor.rs::buffers_are_text_nodes_of_one_tree` |
| R17 | `core/src/tree.rs::tests::a_buffer_is_a_document_element_with_one_leaf` |
| R18 | `core/src/tree.rs::tests::elements_have_attributes_and_roles`; `core/tests/batch.rs::nodes_can_be_inspected` |
| R19 | Definitions; no test. |
| R20 | `core/src/tree.rs::tests::elements_have_attributes_and_roles` (inheritance), `a_fragment_is_built_on_another_thread_and_grafted_in_one_step` (fragment keeps `Mirrored`); `core/tests/web.rs::a_snapshot_becomes_mirrored_nodes_under_the_buffer_and_its_text`. `set_authority` not reaching descendants and returning `false`: unchecked. |
| R21 | `core/src/tree.rs::tests::only_the_root_and_elements_take_children`; `core/tests/tree_edits.rs::removing_a_subtree_is_undone_in_place` (indices). Clamping of an index past the end: unchecked. |
| R22 | `core/src/tree.rs::tests::the_journal_notes_every_change_and_forgets_old_ones` |
| R23 | `core/src/tree.rs::tests::elements_have_attributes_and_roles`, `the_journal_notes_every_change_and_forgets_old_ones` |
| R24 | `core/src/tree.rs::tests::the_journal_notes_every_change_and_forgets_old_ones` |
| R25 | `core/src/tree.rs::tests::a_node_moves_with_its_subtree_and_keeps_its_id`. The journal entries of a move and the index counted after removal: unchecked. |
| R26 | `core/src/tree.rs::tests::removal_takes_the_subtree_and_never_reuses_ids`, `the_journal_notes_every_change_and_forgets_old_ones` |
| R27 | `core/src/tree.rs::tests::a_detached_subtree_comes_back_with_the_same_ids`, `grafted_records_survive_random_changes`; `core/tests/tree_edits.rs::removing_a_subtree_is_undone_in_place`. "Nothing frees it": unchecked. |
| R28 | `core/src/tree.rs::tests::a_fragment_is_built_on_another_thread_and_grafted_in_one_step` |
| R29 | `core/src/tree.rs::tests::a_fragment_is_built_on_another_thread_and_grafted_in_one_step` |
| R30 | `core/src/tree.rs::tests::an_intact_grafted_subtree_is_removed_without_a_walk`, `grafted_records_survive_random_changes` |
| R31 | `engine/tests/browse.rs::applying_a_large_page_is_no_work_for_the_editors_thread`. The 256 threshold itself: unchecked. |
| R32 | `core/src/tree.rs::tests::the_journal_notes_every_change_and_forgets_old_ones`; `core/tests/tree_edits.rs::every_change_reaches_the_journal_a_style_engine_reads` |
| R33 | `core/src/tree.rs::tests::the_journal_notes_every_change_and_forgets_old_ones`. A `seq` past `change_seq()`: unchecked. |
| R34 | `core/src/tree.rs::tests::the_journal_notes_every_change_and_forgets_old_ones`; `core/src/project.rs::tests::a_projection_knows_when_the_tree_has_moved_on`; `core/tests/tree_edits.rs::every_change_reaches_the_journal_a_style_engine_reads` |
| R35 | `core/tests/tree_edits.rs::inserting_an_element_is_a_transaction_that_undo_and_redo_replay_with_the_same_id`, `removing_a_subtree_is_undone_in_place`, `moving_a_node_and_setting_attributes_are_undoable`, `tree_edits_and_text_edits_share_one_undo_history` |
| R36 | `core/tests/tree_edits.rs::buffers_workspaces_and_the_root_are_not_edited_this_way` |
| R37 | `core/tests/tree_edits.rs::buffers_workspaces_and_the_root_are_not_edited_this_way` |
| R38 | `core/tests/tree_edits.rs::moving_a_node_and_setting_attributes_are_undoable` |
| R39 | `core/tests/files.rs::nodes_are_removed_with_everything_below_them`, `removing_the_buffer_a_prompt_came_from_gives_the_prompt_another_home`, `undo_with_nothing_but_removed_buffers_reports_nothing_to_undo`, `killing_an_unmodified_buffer_removes_its_node_and_layer`; `core/tests/tree_edits.rs::a_step_whose_nodes_are_gone_for_good_is_passed_over` |
| R40 | `core/tests/documents.rs::a_rendered_form_hangs_next_to_the_text_leaf_and_is_not_logged`; `core/tests/focus.rs::a_buffer_with_an_edit_history_cannot_take_a_rendered_form` |
| R41 | `core/tests/batch.rs::a_batch_edits_the_tree_as_one_transaction_and_undo_reverts_it`, `a_failing_operation_takes_the_whole_batch_back`; `core/tests/tree_edits.rs::a_batch_is_held_to_its_commands_effect_class`; `lisp/runtime/tests/tree-test.rkt` ("a command reads and edits the tree, in the same batches as its text edits", "a refused tree operation fails the command and applies none of its batch"). That a failed batch frees rather than detaches its inserted nodes: unchecked. |
| R42 | `core/tests/batch.rs::nodes_can_be_inspected` |
| R43 | `core/tests/remote.rs::elements_by_role_come_in_document_order_with_name_attributes_and_text_position`, `elements_refuses_what_it_cannot_answer_and_a_plain_buffer_has_none`, `a_limit_and_a_cursor_page_through_the_elements`, `a_page_of_a_hundred_thousand_nodes_is_answered_in_bounded_slices`; `lisp-host/tests/protocol3.rs::the_elements_query_crosses_the_wire_with_a_cursor` |
| R44 | `core/src/tree.rs::tests::elements_have_attributes_and_roles`, `the_journal_notes_every_change_and_forgets_old_ones` (both on detached trees) |
| R45 | `core/src/tree.rs::tests::a_fragment_is_built_on_another_thread_and_grafted_in_one_step` (stranger fragment) |
| R46 | Unchecked (the root-only shape of a detached tree is used, not asserted). |
| R47 | `core/tests/tree_edits.rs::nodes_detached_by_steps_that_were_trimmed_are_freed` |
| R48 | `core/src/tree.rs::tests::a_move_to_where_the_node_is_notes_nothing` |
| R49 | `core/src/tree.rs::tests::text_under_the_root_of_a_detached_tree_is_a_buffer_without_a_document` |
| R50 | `core/src/tree.rs::tests::a_fragment_is_built_on_another_thread_and_grafted_in_one_step` (stranger fragment) |
| R51 | `core/src/tree.rs::tests::of_an_attribute_named_twice_the_first_is_kept` |
| R52 | Unchecked (a property of what the code lacks). |
| P1 | `core/src/tree.rs::tests::a_fragment_is_built_on_another_thread_and_grafted_in_one_step` |
| P2 | `core/src/tree.rs::tests::an_intact_grafted_subtree_is_removed_without_a_walk` |
| P3 | `engine/tests/browse.rs::applying_a_large_page_is_no_work_for_the_editors_thread` |
| P4, P5 | Unchecked. |

| R53 | `protocol/src/sexp.rs::tests::rejects_excessive_nesting` (the reader; a batch past it: untested) |
| R54 | `core/src/web.rs::tests::a_message_of_more_items_than_the_bound_is_dropped`; the 8 MiB bound: untested |
| R55 | `core/src/project.rs::tests::a_tree_of_any_depth_is_projected_without_recursion` (the projection; the other walks used a stack already) |
| R56 | Untested. |
| R57 | Untested. |
| R58 | `core/src/tree.rs::tests::a_document_element_from_content_makes_no_buffer`, `core/tests/batch.rs::content_that_puts_text_under_a_document_element_is_refused_at_any_depth` |
| R59 | `core/tests/batch.rs::content_that_puts_text_under_a_document_element_is_refused_at_any_depth` |
| R60 | `core/src/tree.rs::tests::only_the_top_of_a_detached_subtree_is_attached` |
| R61 | Untested (R41's note). |
| R62 | `core/tests/batch.rs::a_failing_operation_takes_the_whole_batch_back` (text and tree; the move-into-inserted case and the page rewind: untested) |
| R63 | `core/src/tree.rs::tests::a_fragment_is_built_on_another_thread_and_grafted_in_one_step` (one thread interleaving only) |
| R64 | `core/tests/principals.rs::a_secret_being_typed_is_not_read_through_an_ancestor` |
| R65 | `core/tests/batch.rs::a_guarded_batch_reaches_only_its_buffers_nodes` |
| R66 | Untested. |
| R67 | Untested (fails today: D7). |
| R68 | `core/tests/batch.rs::a_batch_never_sets_edom_id` |
| R69 | Untested (D9). |

Rules with no test at all: R19, R46, R52, R56, R57, R61, R65 to R69, P4 to P7.

### Tests to tag

These check a rule but carry no `// spec: core/tree#Rn` comment:

- `core/src/tree.rs::tests::nodes_form_one_tree_with_stable_ids` (R1, R2, R5, R11, R16)
- `core/src/tree.rs::tests::removal_takes_the_subtree_and_never_reuses_ids` (R1 to R3, R6, R26)
- `core/src/tree.rs::tests::a_detached_subtree_comes_back_with_the_same_ids` (R3, R6, R27)
- `core/src/tree.rs::tests::a_node_moves_with_its_subtree_and_keeps_its_id` (R1, R25)
- `core/src/tree.rs::tests::only_the_root_and_elements_take_children` (R7, R21)
- `core/src/tree.rs::tests::elements_have_attributes_and_roles` (R8 to R10, R18, R20, R23, R44)
- `core/src/tree.rs::tests::a_buffer_is_a_document_element_with_one_leaf` (R10, R12, R14, R17)
- `core/src/tree.rs::tests::the_journal_notes_every_change_and_forgets_old_ones` (R22 to R24, R26, R32 to R34)
- `core/src/tree.rs::tests::an_intact_grafted_subtree_is_removed_without_a_walk` (R30, P2)
- `core/src/tree.rs::tests::grafted_records_survive_random_changes` (R27, R30)
- `core/tests/tree_edits.rs::inserting_an_element_is_a_transaction_that_undo_and_redo_replay_with_the_same_id`, `removing_a_subtree_is_undone_in_place`, `moving_a_node_and_setting_attributes_are_undoable`, `tree_edits_and_text_edits_share_one_undo_history`, `buffers_workspaces_and_the_root_are_not_edited_this_way`, `every_change_reaches_the_journal_a_style_engine_reads`, `a_step_whose_nodes_are_gone_for_good_is_passed_over`, `a_batch_is_held_to_its_commands_effect_class` (R32, R35 to R39, R41)
- `core/tests/batch.rs::a_batch_edits_the_tree_as_one_transaction_and_undo_reverts_it`, `a_failing_operation_takes_the_whole_batch_back`, `nodes_can_be_inspected` (R8, R18, R41, R42, R62)
- `core/tests/documents.rs::a_rendered_form_hangs_next_to_the_text_leaf_and_is_not_logged`; `core/tests/focus.rs::a_buffer_with_an_edit_history_cannot_take_a_rendered_form` (R13, R40)
- `core/tests/remote.rs::a_limit_and_a_cursor_page_through_the_elements`, `a_page_of_a_hundred_thousand_nodes_is_answered_in_bounded_slices` (R43)
- `engine/tests/browse.rs::applying_a_large_page_is_no_work_for_the_editors_thread` (R31, P3) Rules checked only in part are marked above (R7,
R8, R10, R15, R20, R21, R25, R27, R31, R33, R41).

## 10. Divergences

- **D1** Resolved: a text leaf is a buffer only under a `document` element the editor made
  (`ElementData::is_buffer_document`, set by `Tree::add_document` alone), and a batch refuses
  content with text directly under a `document` element at any depth.
- **D2** Resolved: `Tree::attach` refuses a detached node whose detached parent still lists
  it, as `free_detached` does.
- **D3. Slots are never reclaimed (P6).** `reserve_slots` (`core/src/tree.rs:637` on 2026-11-22) grows the
  vector to `id_bound` and nothing shrinks it; there is no bound on a tree's total node count
  or ids taken in a session.
- **D4** Resolved: `Builder::walk` uses an explicit stack. `Tree::insert_subtree` and
  `Fragment::push` still recurse, as R55 allows (bounded by R53 and the mirror thread's stack).
- **D5.** Resolved (security round 2): a tree query (`text`, `node`, `element-by-id`,
  `elements`) whose subtree holds the concealed minibuffer is refused wherever it is asked
  from (`refuse_secret_query`, `core/src/editor.rs`).
- **D6** Resolved (leftovers): `apply_batch` refuses a Lisp batch made while a principal
  other than the owner acts (`acting_principal`; the host applies an invoke's batches under
  its principal) whose tree operations name a node outside the buffer's `document` element
  (`check_batch_reach`); `core/tests/batch.rs::a_guarded_batch_reaches_only_its_buffers_nodes`.
  A batch outside any invoke (a hook's or timer's run that names no invoke) is not held to
  it: it carries no principal.
- **D7. A batch makes a rendered form of an edited buffer and loses its text (R67).**
  `apply_one`'s `InsertNode` and `MoveNode` (`core/src/batch.rs:312`, `:365`) refuse only
  text directly under a document element; an element appended under the buffer's own
  document element (`buffer-document`, then `node-insert!`) becomes its rendered form, and
  `commit_batch` (`core/src/batch.rs:493`) calls `sync_rendered`, which replaces the leaf's
  text with the projection outside the log (`core/src/focus.rs:192`, `replace_all`). R40's
  `edited` check (`core/src/editor.rs:954`) is never made. Undoing the insertion removes the
  form, and `sync_rendered` then only forgets the projection (`core/src/focus.rs:177`): the
  text stays the projection, the buffer reads unmodified (a tree-only transaction changes no
  content state, transactions R10), and its earlier steps no longer fit (transactions R50).
  A `set-position` later in the same batch syncs mid-batch (`core/src/batch.rs:395`), so even
  a batch that then fails has replaced the text (transactions R3). A guarded package may do
  this in the buffer it was invoked in (R65 allows its own document).
- **D8: resolved on 2026-11-22 (branch `data-and-packages`).** `apply_one` refuses a
  `set-attr` of `edom-id` and an `insert-node` whose content carries it anywhere
  (`effect-denied`), on any node: only the mirror sets it. The text as found:
- **D8. `edom-id` can be re-pointed by any batch (R68).** `apply_one`'s `SetAttr`
  (`core/src/batch.rs:377`) passes `edom-id` to `web_set_attr`, which handles only `value`
  and `edom-do` (`core/src/web.rs:1979`), and then sets it on the mirror as a `reversible`
  edit; `web_element` (`core/src/web.rs:1916`) reads the nearest `edom-id`, and
  `follow_link` (`core/src/browse.rs:1167`) and `web-click` (`core/src/web.rs:3545`) activate
  the element it names. The page itself cannot do this (its attributes named `edom-id` are
  dropped, `core/src/web.rs:806`); the mirror is put right at the next patch only, which a
  static page never sends.
- **D9. Undo and redo of tree changes skip R36's check (R69).** `replay_tree_change`
  (`core/src/batch.rs:34`) detaches and moves with `Tree::detach` and `move_node` directly,
  without `check_free_subtree`. No path found today puts a buffer or a workspace below a node
  a batch inserted (buffers are made under workspaces, `core/src/editor.rs:762`), so this is
  latent.
- **Third pass (2026-11-22).** D1, D2, D4, D5, D6 and D8 checked against the code: the
  fixes they name are there (`apply_one` checks free subtrees, `core/src/batch.rs:457`,
  `:472`). D3, D7 and D9 are still open as written (D7's `sync_rendered_around` calls are now
  at `core/src/batch.rs:499`, `:547`, `:597`, `:651`; D9's `replay_tree_change` at
  `core/src/batch.rs:32`). No new divergence was found here.

### Ninth pass (2026-11-24)

- **R64, R65: the tests do not cross the boundary.** R64's test
  (`core/tests/principals.rs::a_secret_being_typed_is_not_read_through_an_ancestor`) calls
  the core's queries with the caller named, and R65's
  (`core/tests/batch.rs::a_guarded_batch_reaches_only_its_buffers_nodes`) applies the batch
  under `with_principal`. A batch's principal is the host's to set from the invoke that
  sent it; no test sends a tree batch from the sandbox runtime with a stale or absent
  invoke, the case in which the host answered `query` as the owner's
  (spec/security/principals.md D23). Found by reading.

