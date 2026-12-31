# Decisions: browsing (HTML and CSS, no scripts)

Same format as `../decisions.md`. This builds on the styled element tree
(`object-model.md`): positions, focus and text projection are OM-0010 to OM-0012, and the
protocol's view of the tree is `../../reference/protocol.md` version 2. Measured numbers are in the report
of the work, not here.

## BR-0001 Scope: static pages, fetched in the background

- **Date:** 2026-11-14
- **Decision:** `browse-url` shows `file:`, `http:` and `https:` URLs as rendered pages in
  read-only buffers. HTML and CSS only. No JavaScript engine, by the owner's decision for
  this round; `script` elements are parsed into the tree and never run. No images, no forms,
  no cookies, no cache.
- **Where the code is:** `core/src/net.rs` (the network choke point), `core/src/browse.rs`
  (pages, history, links, the commands), `core/src/search.rs` (search and screenful
  scrolling), `engine/src/html.rs` (the parser), `engine/src/document.rs` (drawing a page with
  a cursor).

## BR-0002 The network choke point

- **Decision:** Everything the core fetches goes through `NetAccess::fetch` in
  `core/src/net.rs`, next to the file-system choke point in `fs.rs` and shaped like it:
  a `check(url)` that allows everything today and is where a principal's grant for an origin
  will be looked up, then a `Fetcher` (the transport) for `http:` and `https:`, or the
  editor's `FileAccess` for `file:`, so a `file:` URL passes the file-system check too.
  Other schemes are refused. The browsing commands are declared `external`.
- **Transport:** `RealNet` uses `ureq` 2.12 (blocking, rustls, gzip; approved by the lead):
  redirects up to 8, a 30 second timeout for connecting and for the whole exchange, user
  agent `edom`, nothing kept between requests. `MemNet` serves canned responses to tests and
  can hold a URL back to stand for a slow server.
- **Dependencies:** `ureq` 2.12.1 and `url` 2.5 in `edom-core`. `url` was already in the
  lock file through Stylo. `Cargo.lock` went from 377 to 390 packages: ureq, rustls,
  rustls-webpki, rustls-pki-types, ring, base64, subtle, untrusted, getrandom 0.2, wasi and
  three more. ureq 3 exists; 2.12 was taken because its API is the one known to work as
  written here without the network to check against.
- **Alternatives:** reqwest or hyper (an async runtime for one blocking call); a hand-written
  HTTP/1.1 client (TLS would still need rustls, and the rest is where the bugs are).

## BR-0003 Input never blocks: a thread per fetch, results applied on the editor's thread

- **Decision:** `Editor::browse` starts a thread that calls the choke point and returns at
  once; the buffer's `Page` says what is loading and the mode line shows it. The thread puts
  its result in an inbox and calls the background waker (`Editor::set_background_waker`),
  which the engine wires to the front end's wake-up, the same one Lisp messages use.
  `Editor::poll_background`, called from `Session::pump`, takes the inbox and applies each
  result: decode, parse, `attach_document`. Parsing and attaching run on the editor's thread.
- **Cancel:** `C-g` (`keyboard-quit`) and `browse-stop` stop waiting: the load is forgotten
  and its result, when it comes, is dropped. So is the result of a load that a later
  navigation in the same buffer superseded, or whose buffer was killed. The fetch itself runs
  to its end or its timeout on its thread; a blocking `ureq` call cannot be interrupted.
- **Known cost:** parsing and laying out a large page happens on the editor's thread when
  the result is applied. Not measured against the frame budget for large pages. Moving the
  parse to the fetch thread needs `NodeSpec` to cross threads (it can) and the parser to be
  `Send` (it is); the attach would stay.
- **Tests:** `a_page_is_fetched_in_the_background_and_input_stays_responsive`
  (`engine/tests/browse.rs`, in-memory network held back) and
  `a_slow_server_does_not_hold_up_the_editor` (`core/tests/http.rs`, a real socket on
  127.0.0.1 that answers after 400 ms).

## BR-0004 A page is a buffer whose text is the page's projection

- **Decision:** A page lives in a read-only buffer. Its elements hang under the buffer's
  `document` element; the buffer's text is their projection (OM-0011), so evil's motions,
  search, the visual selection and yank work on a page unchanged. The buffer is named after
  `<title>`, or its URL without one. It visits no file. `Editor::page(buffer)` has the URL,
  title, history and what is loading.
- **`view-html`** is now `browse-url` for a file name done at once (the file is read on the
  calling thread, as `find-file` reads one) and reuses a buffer that shows the same URL.
- **Navigation happens in the buffer.** `browse-url` in a page replaces the page and keeps
  the old URL in the buffer's history; from any other buffer it makes a new buffer. Links are
  followed in place.
- **History** is a list of URLs per buffer and an index. Back, forward and reload fetch
  again; nothing is cached. Going somewhere new from the middle drops what was ahead.

## BR-0005 Authority and undo

- **Decision:** The nodes of a fetched page have authority `Mirrored`; the buffer's own leaf
  and `document` element stay `Owned`.
- **Navigation is not undoable.** Loading a page is like loading a file: not a transaction,
  and undo does not go back past it. Back and forward are the buffer's history, not undo.
- **Edits of page nodes are transactions and undo while the page is shown.** A Lisp command
  may remove or change mirrored nodes (`zap-element`); that is logged and undo reverts it.
  When the page is replaced (navigation, reload), its nodes are removed for good and the undo
  steps that refer to them are passed over, as for any removed node (OM-0003).
- **Not enforced:** nothing stops a transaction on mirrored nodes, and a reload silently
  discards such edits. That is what `Mirrored` means ("changes may be overwritten"); a
  package that wants its edits to survive a reload has to reapply them.

## BR-0006 Keys

All through named commands in the keymap (invariant 2); `describe-key` names the layer.
The owner's Emacs configuration has no browser bindings to copy, so these are choices.

| Key | Layer | Command |
|-----|-------|---------|
| `C-x g`, `SPC o u` | global, evil leader | `browse-url` |
| `o` | `page/normal` | `browse-url` (the current URL is offered) |
| `RET` on a link, a click | `role:link` | `follow-link` |
| `TAB`, `S-TAB` | `page` | `next-link`, `previous-link` |
| `H`, `C-o`, `M-<left>` | `page/normal`, `page` | `browse-back` |
| `L`, `M-<right>` | `page/normal`, `page` | `browse-forward` |
| `R` | `page/normal` | `browse-reload` |
| `/`, `?`, `n`, `N`, `SPC s s` | evil motion, leader | search |
| `C-s`, `C-r` | global | search |
| `C-d`, `C-u`, `C-e`, `C-y` | evil | scrolling, as before |
| `C-v`, `M-v`, `<next>`, `<prior>` | global | `scroll-up-command`, `scroll-down-command` |
| `SPC`, `DEL`, `l`, `r`, `g`, `G` | `page/emacs` | scroll, back, forward, reload, `browse-url` |
| `C-g` | global | also stops a load |
| `C-c z` | `page` | `zap-element` (control Lisp) |

- `page/normal` outranks evil's normal state, so `o`, `H`, `L` and `R` do not mean what they
  mean in a buffer. `g r` was not used for reload: a prefix in a higher layer hides `g g`.
- `C-r` in evil's normal state is still redo; the global `C-r` search is for evil off.

## BR-0007 The cursor, focus, and scrolling

- **Cursor.** The engine draws the buffer's point on the page: it asks the editor for the
  tree position of point and the box tree for where that character is. Normal state draws a
  translucent block over the character, insert a bar. A link the cursor is in gets a ring.
  The selection is highlighted leaf by leaf. `Renderer::cursor_rect` reports it as for a
  buffer.
- **Point moves, the view follows.** When point changes, the page scrolls just enough to
  show it.
- **The view moves, point follows.** The scroll commands only move the view of a page (a
  page's lines are not screen lines, so "half a screen of lines" means nothing for point).
  If that leaves point outside the view, the engine moves point to the text nearest the
  edge it left by, after the frame, and draws once more. A host that uses a `Renderer`
  without an `Engine` gets the place from `Renderer::take_page_drag`.
- **`j` and `k` move by lines of the projection**, which are blocks (a paragraph is one
  line), not by lines on screen. Visual-line motion is not built.
- **Mouse.** `Engine::click(x, y)` maps the point with `Renderer::hit`: on a link it runs
  `follow-link`, on text it puts point there. The shell forwards left clicks. Not tried in a
  window.

## BR-0008 Parsing choices that put text in the tree

- **White space** is collapsed at parse time (OM-0010).
- **List markers** are text: each `li` of a `ul`, `ol` or `menu` starts with a `marker`
  element holding a bullet or its number (`start` is honoured; `type`, `reversed` and `value`
  are not). Stylo has no pseudo-elements here, and this way markers are in the projection.
  They sit inside the item's box, not in the margin.
- **Images** are their alternative text in brackets, as a text leaf of the `img` element
  (`[image]` without `alt`, nothing for `alt=""`). No image is fetched.
- **`br`** is a line break in the inline text and in the projection.
- **Tables** are rows of cells side by side (`tr` is a flex row); columns are not aligned
  across rows, and `colspan` and `rowspan` do nothing. In the projection the cells of a row
  run together.
- **Consequence:** the tree is not the source's DOM. A stylesheet's `li:first-child` still
  works; `li > :first-child` now matches the marker.

## BR-0009 Stylesheets

- **Decision:** `style` elements apply as before. For each `link rel=stylesheet` (the first
  16 of a page) the core fetches the sheet in the background, at most 1 MiB, and hangs its
  text under the `link` element as a text leaf. The engine reads author sheets from `style`
  and from such `link` elements in document order, so the cascade order is the page's. A
  page is drawn at once with the sheets it has and again when one arrives
  (`Page::style_revision` tells the engine to read them again).
- **Not done:** `@import`, `media` attributes on `link`, alternate sheets, `url()` in CSS
  (nothing fetches images or fonts), `style` attributes are handled by Stylo as before.

## BR-0010 Limits and encodings

- **Size:** a page body may be 8 MiB (`Editor::set_max_page_size`; the limit for opening a
  file), a stylesheet 1 MiB. Longer bodies are refused without being read to the end.
- **Type:** `text/html` and `application/xhtml+xml` are parsed as HTML; other `text/*` is
  shown as it is in a `pre`; with no type, a body that starts like HTML is HTML and anything
  else is text; any other type is refused with a message.
- **Encoding:** UTF-8. A body declared `iso-8859-1`, `latin1` or `windows-1252` that is not
  valid UTF-8 is read as Latin-1. Anything else that is not valid UTF-8 is read with U+FFFD
  for the bad bytes and the echo area says so. `<meta charset>` is not consulted.
  (Files opened with `find-file` are still refused when not UTF-8; a page is read-only, so
  showing it lossily destroys nothing.)
- **Failures:** a fetch that fails leaves the page shown as it is and reports in the echo
  area; a buffer with no page yet shows the failure as its page.

## BR-0011 Left out

Scripts; images; forms and inputs; cookies and any state between requests; a cache;
`@import`; floats, positioned boxes and real tables (OM-0007); `<base href>`; `<meta
refresh>`; `target` and new windows; downloads; `view-source` (the source is kept in
`Page::source` but no command shows it); visual-line motion on pages; hover; visited-link
styling; a URL history across buffers or completion in the URL prompt; text selection with
the mouse; HTTP authentication and client certificates; proxy settings.

## BR-0012 A page is prepared on the fetch thread and attached by pointer

- **Date:** 2026-11-14
- **Context:** BR-0003 left parsing and attaching on the editor's thread. Measured on a
  720 KB page of 5,000 paragraphs (25,005 nodes), that held the thread for 21 ms in a
  release build and 305 ms in a debug build: parsing was under half of it; building the
  nodes (a rope and its allocation per text leaf, a journal entry per node) cost as much,
  and projecting and walking the tree for the title and stylesheets the rest. This
  supersedes the "known cost" paragraph of BR-0003.
- **Decision:** The fetch thread does everything whose cost grows with the page
  (`prepare` in `core/src/browse.rs`): decode, parse, build the nodes, project them, build
  the rope of the projected text, find the title, the stylesheet links and the element the
  URL's fragment names. `Editor::poll_background` attaches the result
  (`Editor::attach_rendered`): one pointer per node, one journal entry, the rope and the
  projection taken as they come.
- **Node ids** come from a counter shared between the tree and whoever builds for it
  (`NodeIds`, an atomic). A thread takes a range for the nodes it builds, so they carry
  their final ids before they are in the tree, and nothing has to be renumbered when they
  are attached. Consequences: ids are still never reused and still unique, but an id may
  name nothing (a load that was cancelled keeps its range), the order of ids is no longer
  the order of attachment, and which ids a page gets depends on when its thread asked. No
  test or protocol user may assume particular ids after a fetch.
- **Nodes are boxed** in the tree's slots. `Fragment` is a vector of such boxes and
  `Tree::graft` moves them into the slots reserved by their ids. A slot is 16 bytes, so
  attaching 25,000 nodes writes 400 KB, and the slot vector growing no longer copies nodes.
- **Removing the page that is replaced** would walk its nodes, tens of thousands of
  pointers that another thread allocated. The tree records which grafted subtrees are
  intact: exactly the nodes of the id ranges they were grafted as, fragments grafted below
  them included (a stylesheet's text under its `link`). Removing such a subtree empties
  its slots in order without visiting a node. Any other change of structure inside it
  drops the record and removal walks as before. A randomised test checks the records
  against walks after every kind of change.
- **Freeing** 25,000 nodes takes 1 to 3 ms. Removed nodes (`Removed`), and a prepared page
  nobody waits for any more, are handed to one long-lived thread to be dropped
  (`work::drop_elsewhere`).
- **`kill-buffer` of a page** treated each of the page's 15,000 inline text leaves as a
  buffer (keymap layer, visit, workspace lists): 5 ms. It now looks only at buffers and
  does not walk the rendered form.
- **Stylesheets** are decoded and made into their text leaf on their fetch thread and
  grafted; the page is not projected again for them (a `link` is never shown).
- **What survives:** page nodes are `Mirrored` (built so), the leaf's text is the
  projection, loading is not a transaction, cancel and supersede drop the load's entry so
  the answer is dropped when it comes (BR-0003), at any point: before the fetch answers,
  while the thread parses, or with the result in the inbox.
- **`view-html` and `Editor::show_page`** still prepare on the calling thread: the caller
  has the bytes and wants the buffer back with the page in it. For this page that is
  20 ms. `browse-url` with a file name goes through the fetch thread.
- **Counting, not timing:** `edom_core::take_work` reads per-thread counters of nodes
  built, projected, walked and handed off, and bytes searched. The tests assert that the
  editor's thread built, projected and walked nothing while the page was applied, replaced
  and dropped, with keys typed between polls; one generous bound in time (30 ms, the best
  of four, against 1 to 4 ms measured in a debug build and 305 ms before) guards the rest.
- **Alternatives:** renumbering a fragment built with local ids when it is attached (a
  pass over every node on the editor's thread, or a second round trip to the thread);
  attaching in slices across pumps (needs half-attached nodes that are in the tree but not
  reachable; unnecessary once attaching is a pointer per node); keeping nodes inline in
  the slots (attaching copies 5 MB and a growing vector copies the whole tree).

## BR-0013 Links are listed with the projection; what a projection reads; search in place

- **Decision:** A `Projection` lists the links that have text, with the offset their text
  starts at, built in the same walk as the text. `next-link` and `previous-link` are a
  binary search in the list. The list lives and dies with the projection, which the editor
  already replaces on every change that can affect it, so there is no second cache to keep
  in step. It was 0.55 ms a key on the 5,000-link page and is about a microsecond.
- **Attributes:** a projection depends on `hidden` (the text), and on `role` and `href`
  (whether an element is a link). Setting any other attribute on a page's node no longer
  projects the page again.
- **Not done: incremental reprojection.** A change of structure, of `hidden`, or of a
  leaf's text inside a page still projects the whole page: about 1.2 ms for this page,
  once per transaction. The journal says which node changed but not where its text was in
  the old projection once the node is gone, and whether a line break stands between two
  blocks depends on the text before it. Doing it needs the projection kept per block, with
  the breaks decided when the blocks are joined. Recorded, not built.
- **Search** read the whole text into a vector of folded characters for every search
  (4.3 ms on this page). It now reads the rope's chunks in place from where it starts and
  stops at the match; only bytes that can begin a match are compared further (the
  pattern's first character in either case, or the first byte of a character outside
  ASCII, which may fold to anything). What it finds is unchanged; a test compares it with
  the old way on text with characters of every length. A search that fails or wraps still
  reads everything: 1.4 ms on this page. Running it on another thread over a snapshot of
  the rope (a rope clones in constant time) is the remedy if that is ever too long.

## BR-0014 The render path: a large page is laid out a budget's worth a frame

- **Context:** With the core fixed, the first frame of the same page took 133 ms in a
  release build on the render path, which is the editor's thread: 7 ms to style 10,003
  elements, 120 to 160 ms to build the boxes (shaping 5,000 paragraphs with parley, a
  quarter of a microsecond a byte), 7 to 16 ms to lay them out and 18 ms to paint all of
  them. Every later frame painted all 5,000 paragraphs again, 2.4 ms of scene building
  with nothing changed, and replacing the page freed its boxes in one go, 5 to 8 ms.
- **Decision:**
  - A box tree can have a budget (`BoxTree::set_budget`): an update shapes about that many
    bytes of inline text, finishes the block it is in and stops. The containers it stopped
    in are remembered with the children still to do, and the next update goes on from
    there, in document order. What is built is laid out and painted as the document so
    far. A page's tree has 4,096 bytes a frame (`PAGE_BUDGET`, about 1 ms); the window's
    own interface has none.
  - `Renderer::page_incomplete` says whether more is to come, and `Engine::needs_redraw`
    stays true while it is, so a front end that draws when asked draws the page over the
    frames it takes (129 for this page) and handles keys between them.
  - Painting a page skips boxes outside the view (a box whose content does not stick out
    of it is skipped with everything in it).
  - The boxes of a page that is replaced are freed 256 an update, by the same tree while
    it builds the new page's.
  - Point may be where the page has no boxes yet (`G`, a search, a fragment). The cursor
    is not drawn until that part exists; then the view goes to it.
- **Existing boxes are never dropped for the budget.** A rebuild that would have to put
  new boxes in front of boxes it keeps builds them all at once, as before.
- **What is still over a frame, and the proposal:**
  - The first frame of a page styles every element in one pass: 7 ms for 10,003 elements,
    12 ms for the frame. Stylo's traversal is not sliced here, and the style engine is not
    `Send`. The remedy that fits BR-0012 is to style (and then shape) the fragment on the
    fetch thread before it is attached, which needs the glue to read a `Fragment` and the
    style engine's side tables to cross threads; it touches `style/src/glue.rs`, where the
    `unsafe` is, and was not attempted.
  - A stylesheet that arrives restyles everything again (7 ms) and the page is built again
    from the top, in slices.
  - A page of plain text is one `pre` and so one inline box: its text is shaped in one go
    whatever the budget (a quarter of a microsecond a byte). Splitting a `pre` into a box a
    line is the remedy.
  - Each frame while a page is being built lays out the body again; Taffy has the built
    children cached, but the pass grows with their number (0.9 ms a frame at the start of
    this page, 1.5 ms at the end, the shaping included).
- **Alternatives:** virtualising the page like a buffer (heights of unbuilt paragraphs
  would be guesses, and the scroll height and every position below would shift as they
  are built); a time budget instead of a byte budget (adapts to the machine, but the tests
  could no longer count).

## BR-0015 The URL prompt starts with the page's address

- **Date:** 2026-12-31
- **Context:** the owner: s-o on a page should start with the page's URL, to change it. The
  prompt was empty (R89 of spec/web/browser).
- **Decision:** `browse-url` from a page starts with its URL, point at the end;
  `browse-url-new-buffer` stays empty. A prompt has no selection that typing replaces, so
  `s-DEL` in any prompt deletes all of its input (Emacs's
  `delete-minibuffer-contents`).
- **Alternatives:** Emacs's `M-n` for the default (one key more for what was asked).
- **Tested:** `core/tests/history.rs::a_pages_prompt_starts_with_its_address_and_a_new_buffers_is_empty`.
