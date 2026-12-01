# Decisions: the object model (styled element tree)

Same format as `../decisions.md`. This implements decision 0010 as the owner decided it after
the style spike (`../../experiments/style-spike.md`): edom's own node type, Stylo embedded directly
on it behind a narrow style interface, Taffy for boxes, virtualised text leaves, Stylo from the
start. Measured numbers are in the report of the work, not here.

## OM-0001 Dependency versions: stylo 0.22, stylo_taffy 0.3.0-beta.4, taffy 0.15

- **Date:** 2026-11-14
- **Context:** The workspace is on parley 0.13, vello 0.12 and wgpu 30. The spike used stylo
  0.22 because the released Blitz crates do. Stylo 0.24 exists (2026-11-11).
- **Decision:** stylo, stylo_dom and stylo_traits 0.22, selectors 0.41, markup5ever 0.40,
  stylo_taffy `=0.3.0-beta.4` with its `floats` feature, taffy 0.15. parley, vello and wgpu
  stay where they were.
- **Why:** Stylo and Taffy do not depend on parley, vello or wgpu, so no version of them puts a
  second parley or vello in the build; the only coupling is stylo_taffy, which converts Stylo's
  computed values to Taffy styles. Its newest release on crates.io (checked 2026-11-14) is
  0.3.0-beta.4, built against stylo 0.22 and taffy 0.15. Stylo 0.24 is paired only with an
  unreleased stylo_taffy on Blitz's main branch and a git revision of Taffy. A process can hold
  one Stylo (`links`), so the pair that has a release decides. These are also the versions the
  spike proved, and they were already in the cargo cache.
- **`floats`:** depending on taffy with default features turns on `float_layout`, which adds
  fields to `taffy::Style` that stylo_taffy only fills with this feature (spike, "What did not
  work").
- **Alternatives:** write the computed-values-to-Taffy conversion ourselves and take stylo 0.24
  (about 1,000 lines to own and keep in step with Stylo); a git dependency on Blitz main.
- **Revisit** at the next stylo_taffy release.

## OM-0002 Node type: elements and text leaves in `core`; a buffer is a document element with one leaf

*Revised by BR-0005: a fetched page's nodes are `Mirrored`; authority gates no edit.*

- **Decision:** `NodeKind` is `Root`, `Element(ElementData)` (a local name and attributes; `id`,
  `class` and `style` are ordinary attributes) or `Text(Buffer)`. Every node has an `Authority`
  (`Owned`, `Mirrored`, `Bridged`; new nodes take their parent's, and only `Owned` occurs).
  `ElementData::role()` is the `role` attribute if it names a role, else what the local name
  implies (`document`, `a[href]`, `button`, `input`, `h1`..`h6`, `img`, lists).
- **A buffer** is a `document` element holding one text leaf. `BufferId` is still the leaf's id.
  A text leaf below any other element is inline text (the words of a paragraph), is not in
  `Editor::buffers()`, and has no keymap layer. `Tree::is_buffer`, `Tree::document_of`,
  `Editor::buffer_document`.
- **Node ids.** The leaf is allocated before its document element, so the first buffer is still
  node 1. Everything after has other ids than before: the first workspace is node 3, not 2.
- **API changes in `edom_core`** (everything else is unchanged or added):
  - `NodeKind::Container` is gone; `Element(ElementData)` takes its place. `kind().name()` says
    `"element"`. `Editor::create_container` makes a `group` element; workspaces are `workspace`
    elements.
  - `Change` has four more variants (`InsertNode`, `RemoveNode`, `MoveNode`, `SetAttr`); an
    exhaustive `match` on it needs a wildcard.
  - A buffer's parent is its document element, not the workspace; `Tree::len` counts two nodes
    per buffer.
  - `Tree::buffers()` yields buffers only, not inline text leaves.
- **Tests updated for the tree's shape** (ids, parents, node counts), in `core/tests`:
  `buffers_are_text_nodes_of_one_tree`, `a_buffer_layer_shadows_global_in_that_buffer_only`,
  `find_file_reads_an_existing_file_into_a_new_buffer`,
  `killing_an_unmodified_buffer_removes_its_node_and_layer`,
  `the_minibuffer_is_a_text_node_that_a_prompt_makes_current`,
  `a_new_editor_has_one_workspace_at_the_origin_holding_the_first_buffer`,
  `the_minibuffer_stays_under_the_root_and_belongs_to_no_workspace`,
  `the_four_keys_move_through_the_grid_and_create_workspaces_on_entry`,
  `workspaces_cannot_be_switched_while_a_prompt_is_open`, `buffers_partition_the_history`;
  and the `match` on `Change` in `core/tests/files.rs`.
- **Deviation from the spike's sketch:** `point` stays in the leaf; positions as `(node,
  offset)` through the cursor and the protocol are the spike's step 3 and are not done.

## OM-0003 Tree edits are transactions; what is outside the log

*Revised by UT-0003 (a tree edit goes to the undo tree of the buffer whose document holds the
node, or of the buffer current in its workspace), by protocol version 2 (tree transactions
are reported through `drain_changes` with their tree edits) and by OM-0013 (nodes detached
by trimmed undo steps are freed).*

- **Decision:** `Editor::insert_element`, `insert_text_node`, `remove_subtree`, `move_node` and
  `set_attribute` each log one transaction (`Change::InsertNode`, `RemoveNode`, `MoveNode`,
  `SetAttr`) in the one log, in the undo history of the workspace the node is in, grouped with
  the command that made them like text edits. Undo and redo replay them. A removed subtree is
  detached, not dropped (`Tree::detach`, `attach`), so undo puts the same nodes back with the
  same ids.
- **Outside the log, as before or new:**
  - Creating and removing buffers and workspaces (`create_buffer`, `remove_node`), as the
    earlier records say. `remove_subtree` and `move_node` refuse a subtree that holds a buffer
    or a workspace, because those carry state outside the tree (keymap layers, visited files,
    undo histories).
  - `Editor::attach_document` (the parsed page of `view-html`): like loading a file's text, it
    is what the buffer is created with.
  - `set_buffer_read_only`.
  - Detached nodes are never freed. A long session that inserts and undoes much keeps them.
  - A tree transaction has `rev: 0` and no point, names its anchor node in
    `Transaction::buffer`, and is not reported through `drain_changes`, so the Lisp side does
    not see it (protocol v1 has no words for it).
- **An undo step whose nodes were since removed for good** is passed over, like a step of a
  removed buffer.

## OM-0004 Dirty marks: a bounded change journal on the tree

*Revised by OM-0013: the journal keeps 16,384 entries, not 1,024.*

- **Decision:** `Tree` notes every change in a journal of `TreeChange` (`Inserted`, `Removed`
  with the ids that went, `Attr` with the old value, `Text`), with a sequence number.
  `Tree::changes_since(seq)` gives a reader what it has not seen; the journal keeps 1,024
  entries, and a reader further behind gets `None` and starts over. Readers keep their own
  position, so any number of them (a style engine and a box tree per document) read one
  journal and the tree needs no `&mut` access to be read.
- **Why not dirty bits on nodes:** the consumers are outside `core` and there are several; bits
  would need clearing by each, through `&mut`.
- **Flow.** `StyleEngine::update` reads the journal: an attribute change becomes a Stylo
  snapshot of the element's earlier attributes (so Stylo invalidates exactly the elements whose
  selector matches can differ), a `style` attribute change a restyle hint, an insertion new side
  entries, a removal dropped ones; ancestors get the dirty-descendants bit. Then the traversal
  runs and the engine reports which elements it restyled. `BoxTree::update` reads the same
  journal for structure and text and takes the restyled list for style.
- **Text edits** of a buffer are journal entries too (one per transaction), which the box tree
  ignores for a leaf it does not lay out. That is the whole cost of a keystroke to style and
  layout.

## OM-0005 The style crate and its interface

- **Decision:** `style/` (`edom-style`) depends on `edom-core` for `Tree` and on Stylo. Its
  interface is `StyleEngine` (`new`, `add_stylesheet`, `clear_stylesheets`, `set_viewport`,
  `update(tree, root) -> Restyle`, `style(node) -> Option<&ComputedStyle>`, `restyled()`) and
  `ComputedStyle`, a plain struct: display, a `taffy::Style`, colours, font, line height, white
  space, clip, caret colour. No Stylo type is public. `core` does not depend on this crate.
  The "small read-only interface the core exposes" is `Tree`'s public readers (`node`,
  `element`, `children`, the journal), not a trait: the window's tree is the same type.
- **A document is a subtree.** `update` takes the element to root the document at; `:root`
  matches it and nothing outside is styled. One engine per document.
- **Stylo's per-node data** is in a side table indexed by node id.
- **`unsafe`** is allowed in this crate only (`unsafe_code = "deny"` in its `Cargo.toml`, allowed
  item by item in `glue.rs`; the workspace keeps `forbid`). The uses, each commented where it is:
  1. `unsafe impl Sync for Side`: Stylo's `ElementDataWrapper` is an `UnsafeCell`. The traversal
     is sequential, on the calling thread.
  2. One `unsafe` block, in `H::cx`: dereferencing the thread-local context pointer. Stylo
     requires a one-word element handle, so the handle is the node id and the tree is reached
     through a pointer that a guard sets for the duration of `resolve` and clears on drop.
  3. The five `unsafe fn`s Stylo's `TElement` declares, which contain no unsafe operations, and
     the two calls of them in the traversal callback.
- **Deviation from the spike:** the spike built a table of links per traversal (O(nodes)) to
  get a one-word handle without a pointer; this uses the thread-local the write-up proposed.
  The side table holds the wrapper eagerly with an `AtomicBool` for "has data", so there is no
  `UnsafeCell` of our own. Snapshots are implemented (the spike had none), so class, id and
  attribute changes invalidate precisely.
- **Not Send.** A `StyleEngine` is not `Send` (Stylo's device holds a non-`Send` box), and
  `taffy::Style` is not either. So `petra::Renderer` and `Engine` are no longer `Send`.
  Nothing in the workspace moved one between threads except the engine's GPU tests, which now
  keep their shared renderer on a thread of its own. Asserting `Send` for Stylo's and Taffy's
  types with an `unsafe impl` was the alternative and was not taken.
- **Limits:** no pseudo-elements, animations, presentational attributes or shadow DOM; `ex`
  and `ch` use fixed ratios; grid line names are not carried into the Taffy style; `calc()`
  with percentages in a layout property resolves to zero in Taffy (lengths alone are fine,
  Stylo computes them).

## OM-0006 Where the chrome tree lives

- **Decision:** The window's interface is a detached `edom_core::Tree` owned by the
  renderer (`engine/src/chrome.rs`), built and updated from editor state each frame.
- **Why there:** decision 0009 wants everything a front end shows driven by editor state and
  built in the engine, the same for any front end. It is derived state: nothing in it is the
  user's to edit or undo, so it must not be in the transaction log, and it would be noise in the
  content tree that Lisp and the user inspect. Using the same `Tree` type (not a second node
  type) keeps "one kind of thing": the style crate, the box tree and the painter cannot tell
  the chrome from content. `Tree::detached()` and the tree's public mutators exist for this;
  the editor's own tree is only reachable as `&Tree`, so they cannot bypass its log.
- **Views.** The chrome has `view` elements, which are leaf boxes. The engine paints a text
  leaf of the content tree into one (the current buffer, the minibuffer's input) or lays out a
  content document in it. The binding from view to content is engine state, not an attribute.
- **Decided in code, not CSS:** how many candidate rows exist (only rows shown are elements),
  and hiding the mode line and the map when the frame is too small for them. The engine also
  computes the lengths the sheet cannot (`--line`, `--cell`, `--pad`, `--map-cell`) from the
  font and sets them on `window`.
- **The theme** is the sheet's custom properties. `Theme` and `Renderer::set_theme` remain and
  generate an author sheet setting them.
- **Deviation:** a buffer's own `document` element is not styled when the buffer is shown as
  text; the `view` element's style gives the leaf its font family and colours, and the font
  size comes from `Renderer::set_font_size`. Styling the content `document` element (so a
  buffer could be one part of a larger document, the spike's case C) is the next step for
  leaves.

## OM-0007 Layout and paint

- **Decision:** `engine/src/boxes.rs`: a persistent box tree mirrored into a `TaffyTree`,
  updated from the journal and the restyled list, with child boxes reused when a parent's
  content is rebuilt. Inline content is one parley layout per block, cached as an encoded vello
  fragment. Taffy's own cache makes a layout pass redo only what is dirty; no pass runs when
  nothing changed.
- **Deviation from the spike's "production shape":** it keeps `TaffyTree` and copies
  `Style<Atom>` into `Style<String>` rather than implementing Taffy's low-level tree traits on
  our boxes with `stylo_taffy::TaffyStyloStyle`. The counts and times did not call for it.
- **Not built:** floats, tables, inline-block, positioned boxes, list markers, images, border
  styles other than solid, per-corner radii, `<br>`. Clipping is by box, only where content
  overflows.
- **Tests** compare the geometry of the spike's demo document with the numbers the spike
  recorded under all three options, to a tenth of a pixel.

## OM-0008 HTML as content: `view-html`

- **Decision:** A dedicated command, `view-html`, not `find-file` on `.html` (which keeps
  opening the source as text). It visits the file, so there is a read-only buffer holding the
  source, parses it with html5ever and attaches the element tree to the buffer's `document`
  element (`Editor::attach_document`). A buffer whose document element holds an element is
  shown rendered. The buffer gives the page a name, a place in a workspace, a mode line, and
  something for the keymap to be current in.
- **Where the parser is:** in the engine (`html5ever` 0.40 and `markup5ever_rcdom`), which
  already has markup5ever through Stylo. `core` gets no parser; it takes a `NodeSpec`.
  The engine defines the command (`install_commands`).
- **Scrolling** uses the existing scroll requests. Those commands are evil's (`C-d`, `C-u`,
  `C-e`, `C-y`); they also move point in the hidden source, which shows in the mode line.
- **Superseded in part (2026-11-14):** the buffer no longer holds the source or visits the
  file (OM-0011), and `view-html` is `browse-url` for a file done at once
  (`browsing.md`, BR-0004). Text projection and link activation are built (OM-0010,
  BR-0006).
- **Not in scope, next steps (as written at the time):** text projection (motions and search over the page's text; the
  text is in the tree as leaves and `Tree::text_content` reads it), link activation (roles are
  there: `a[href]` is `Role::Link`, and `Renderer::hit` finds it), editing, images, scripts,
  networking, re-parsing when the source changes, per-document zoom.

## OM-0009 What protocol v2 needs

The Lisp protocol is unchanged. For the tree to be scriptable it needs:

- **Ops:** `insert-node` (parent, index, element name and attributes, or text), `remove-node`,
  `move-node`, `set-attr`, mapping onto the editor methods of OM-0003, in the same atomic
  batch as text ops.
- **Queries:** a node's kind, name, attributes, role, authority, parent and children; the text
  projection of a subtree; element by id.
- **Positions** as `(node, offset)` where a caller crosses nodes; `buffer` stays a leaf id.
- **Hooks** carrying node ids and tree changes (today tree transactions are not reported).
- No style or layout types on the wire.

## OM-0010 Text projection: by element name, in `core`, cached against the journal

- **Date:** 2026-11-14
- **Context:** Decision 0010 wants any subtree to project to text with a mapping both ways, so
  motions and search work on content that is not one buffer.
- **Decision:** `core/src/project.rs`. `Projection::of(tree, node)` is the text of the leaves
  at or below `node` in document order, with the list of segments (leaf, start, length).
  Block elements start and end a line, `br` breaks one, and `head`, `style`, `script`,
  `title`, `link`, `meta`, `template`, `noscript`, `base` and anything with a `hidden` attribute
  contribute nothing. Line breaks between blocks belong to no leaf. `position(offset)` gives
  `(node, offset)`; `offset(position)` and `range_of(element)` go back. Offsets are in
  characters, like the protocol's.
- **Blocks are decided by local name, not computed style.** `core` does not depend on the
  style crate (OM-0005) and must be able to project without a renderer. A page that makes a
  `span` a block in CSS, or hides something with `display: none`, projects differently from
  how it is drawn. The engine could hand `core` a display lookup later; nothing needs it yet.
- **White space is normalised when HTML is parsed** (`engine/src/html.rs`), the way CSS
  `white-space: normal` collapses it, except in `pre` and `textarea`. So a leaf's text is the
  text on screen and the mapping from projection to leaf is a plain offset, not a table per
  leaf. Cost: the tree no longer holds the source's white space, and `white-space` set by a
  stylesheet on other elements is not honoured.
- **Lazy and cached.** Nothing is projected until asked. `Editor::projection(node)` keeps the
  result and on the next call reads the tree's change journal (OM-0004) from where it left
  off: it rebuilds only if a leaf of the projection changed text or something was inserted,
  removed or hidden at or below the node. A reader the journal has left behind rebuilds.
  Typing in a buffer costs a projection nothing unless the buffer is in it.
- **Alternatives:** projecting from the box tree (exact, but the engine would have to exist
  for a headless core to search a page); a rope per projection kept in step edit by edit
  (not needed while pages are read-only).

## OM-0011 Positions: point stays in the leaf; a page's leaf holds the page's projection

- **Date:** 2026-11-14
- **Decision:** `Position { node, offset }` is the place before character `offset` of text
  leaf `node`. A buffer's point is still an offset in its leaf and `BufferId` is still the
  leaf's id; the editing path is unchanged. A buffer that shows a rendered form
  (`Editor::attach_document`) holds that form's text projection in its leaf, kept in step by
  the editor after every tree transaction on the page (and their undo and redo). Point is an
  offset in the projection; `Editor::position`, `position_at`, `offset_of` and `set_position`
  translate through the projection's mapping. For a plain buffer they are the identity.
- **Why:** every motion, text object, search and the visual selection work on a page with
  the code that works on a buffer, with no second cursor type and no change to the 2,700
  lines of evil. `buffer-substring` over the protocol reads a page's text for the same reason.
- **Consequences:**
  - The buffer of a page no longer holds its source. `view-html` reads the file itself
    (`Editor::read_file`, through the file-system choke point).
  - The leaf of a rendered buffer is derived state: it is replaced outside the log, and the
    buffer is not "modified" by it. `save-buffer`, `write-file` and `revert-buffer` refuse a
    rendered buffer, because the leaf is not the file's text.
  - `attach_document` refuses a buffer whose text has an edit history (error kind `edited`):
    its undo steps would apply to text that is no longer there.
  - `Tree::text_content` of a page's `document` element counts the text twice (leaf and
    page); `Projection` skips the leaf.
- **Test changed:** `a_rendered_form_hangs_next_to_the_text_leaf_and_is_not_logged`
  (`core/tests/documents.rs`) and `the_page_becomes_nodes_of_the_tree_under_a_read_only_buffer`
  (`engine/tests/html_document.rs`) asserted that the buffer kept its old text or the source;
  they now assert the projection.
- **Alternative:** a cursor that is a `Position` everywhere, with motions written against a
  text-source trait. That is the rewrite of the editing path this stage was told not to do.

## OM-0012 Focus, and keymap lookup from the focused node to the root

- **Date:** 2026-11-14
- **Decision:** `Editor::focus()` is the node keys are addressed to: the node at point (the
  buffer's leaf, or the leaf of the page point is in), unless a command focused an element
  with `Editor::set_focus`, which holds until point moves. `set_focus` puts point at the
  start of the element's text, so a focused element is also where the cursor is.
- **Layers a node brings** (`core/src/focus.rs`): `role:<role>` for an element with that
  role, `element:<name>` for its local name, `page` for a `document` element that shows a
  rendered form; each also as `<layer>/normal`, `/visual`, `/insert` (evil's states) or
  `/emacs` (evil off), consulted in that state only. These are ordinary named layers with
  bindings and a precedence. They are not enabled per buffer: lookup consults one wherever
  the focus is inside a node that brings it.
- **Order.** Lookup still goes by precedence, highest first, and stops at the first
  precedence where a layer says something about the keys. Within one precedence the layer of
  the node nearest the focus wins, then layers that are merely enabled, newest first. Context
  layers are defined at `NODE_PRECEDENCE` (350): above evil's state layers (210) and the
  leader (300), below the minibuffer (400) and the prefix-argument keys (1000). So `RET` on a
  link beats evil's `RET` motion, and a page's `page/normal` keys beat evil's normal state.
- **`describe-key`** uses the same lookup, so it names the layer (`role:link`) and lists
  what it shadows. `Editor::context_layers(buffer)` lists the layers in effect.
- **Not done:** an operator-pending lookup does not consult context layers (state
  `operator` matches no suffix); `element:` and `role:` layers exist only once something
  defines them.
- **Cost:** lookup walks from the focus to the root for each context layer that is defined;
  in a buffer that is three nodes. It does not allocate.

## OM-0013 The journal's size, freeing detached nodes, and small tree rules

- **Date:** 2026-11-21
- **Journal:** 16,384 entries (`JOURNAL_CAPACITY`), not OM-0004's 1,024. A terminal notes its
  text at every update, and 1,024 entries were gone within seconds of output, so a page's
  mirror open beside one resynced whole at every patch. 16,384 entries are a few hundred
  kilobytes.
- **Detached nodes are freed with the undo steps that kept them.** OM-0003 kept every detached
  subtree for the session. When undo trimming (A-0012) drops steps, the subtrees their
  removals and undone insertions detached are freed, unless a step that stays names a node of
  them (a step on a branch can still bring one back). Finding that out scans the log's
  entries that still hold changes, once per trim that dropped a tree edit; trims are rare.
  A removed buffer's tree edits still keep their nodes.
- **A move to where the node is** changes nothing and notes nothing in the journal, so readers
  of the journal do not redo work for it.
- **An attribute named twice** keeps its first value, as HTML parsing does, so `attr` and the
  `node` query agree.
- **A fragment of another tree** stays `unknown-node`: its ids name nothing here.
- **Alternatives:** a journal sized by bytes (the entries are small and alike); reference
  counts on detached nodes (every undo, redo and trim would keep them).
