# Decisions: the engine crate

Same format as `../decisions.md`. These implement decision 0009 there. The API is described in
`../../engine.md`.

## EN-0001 Three layers: core crates, `petra`, front ends

- **Date:** 2026-11-14
- **Context:** Decision 0009 wants the core and rendering reusable from front ends other than
  our window. `shell` held the renderer, the window and the glue between them in one crate that
  depended on winit.
- **Decision:** A new crate `engine/` (`petra`) depends on `edom-protocol`, `edom-core`
  and `edom-lisp-host`, and on vello, wgpu, parley and pollster. It does not depend on winit.
  `shell/` depends on `petra` and winit and nothing else. The engine re-exports what a
  front end uses from the three crates below it, and the crates themselves, so a front end has
  one dependency. The bench keeps its direct dependencies on the lower crates, because it drives
  the Lisp host's internals.
- **What went where:**
  - To the engine, moved with history: `view.rs`, `text.rs`, `gpu.rs`, `render.rs` and their
    tests, `root.rs`, `examples/snapshot.rs`. `Frame` and `FrameTiming` from `shell/src/lib.rs`.
  - To the engine, out of `shell/src/app.rs`, as the `Engine` facade: the redraw fingerprint and
    its tests, serving of editor requests, the coalescing of Lisp wake-ups, tracking of the
    earliest unanswered input, and the bookkeeping after a frame (visible rows to the editor).
  - To the engine, out of `shell/src/keys.rs`: the rules that combine a key with its modifiers
    (`keys::chord_from_parts`).
  - Staying in the shell: the winit event loop and window, the mapping from winit's key types,
    the CLI, bench mode (key injection through the event loop, stall detection, the JSON
    summary and `stats.rs`), and the per-frame hook.
- **No shims.** `edom_shell` no longer exports `Renderer`, `Frame` and the rest; the bench
  imports them from `petra`.
- **Alternatives:** a rendering crate and a separate facade crate (two crates for one consumer
  interface); putting the facade in `lisp-host` beside `Session` (it would pull the GPU stack
  into every user of the host, including `tests/integration`).

## EN-0002 A surface is made from anything wgpu accepts

- **Date:** 2026-11-14
- **Context:** The window path took an `Arc<winit::window::Window>` in practice. The engine may
  not name winit, and the workspace forbids `unsafe`.
- **Decision:** `Engine::create_surface` and `Renderer::create_surface` take
  `impl Into<wgpu::SurfaceTarget<'static>>`. wgpu provides that conversion for any owned,
  `Send + Sync` value implementing `raw-window-handle`'s `HasWindowHandle` and
  `HasDisplayHandle`, so a winit window in an `Arc` qualifies and so does any other toolkit's
  window that implements the two traits. The engine re-exports `SurfaceTarget` and wgpu's
  re-export of `raw-window-handle` (`petra::rwh`), so a front end names neither wgpu nor
  that crate in its manifest. The surface owns its target, which is what keeps the handles valid
  and the code safe.
- **Alternatives:** our own trait over the two handle traits (a second name for the same bound,
  and a wrapper type to satisfy wgpu); taking raw handles (`SurfaceTargetUnsafe`), which needs
  `unsafe` and a lifetime promise from the caller. The latter is what a host with only a bare
  view pointer would need; it is left out until one exists.

## EN-0003 `Engine` owns the session and the renderer and keeps the redraw state

- **Date:** 2026-11-14
- **Context:** `app.rs` mixed window code with logic every front end needs: when a frame is due,
  what to do with scroll and quit requests, how to avoid a flood of wake-ups.
- **Decision:** `Engine` owns a `Session` and a `Renderer` and is synchronous and
  single-threaded like `Session`. `key_at` and `pump` serve the editor's requests: scrolling
  goes to the engine's own view, quitting is kept for `take_requests`, which returns the
  engine's `Requests { quit }` and not the core's. `needs_redraw` is a forced flag (set by a key
  or a change of size or scale) or a changed fingerprint, so it also notices edits made through
  `editor_mut`. The engine keeps the size and scale; both render paths draw at that size.
  `set_waker` wraps the front end's closure in the coalescing flag that `pump` clears.
- **Behaviour kept:** a key always causes a frame, even one that changed nothing, because the
  windowed bench counts one frame per injected key. A skipped surface frame (occluded window)
  leaves the pending input time and the fingerprint untouched.
- **`app::run` takes `&mut Engine`** where it took `&mut Session`. The binary builds the engine,
  so "no usable GPU" is still reported before a window opens.
- **Not changed, noted:** a scroll request that arrives through `pump` without any other visible
  change does not make `needs_redraw` true, as before the split. No command does this today.
- **Alternatives:** a trait that front ends implement and the engine drives (inverts control,
  and every host already has its own loop); leaving the fingerprint in each front end.

## EN-0004 Key translation is split at "what the key produced"

- **Date:** 2026-11-14
- **Context:** `keys.rs` both read winit's key types and decided how shift, Option-composed
  characters and space become a chord. Only the first half is specific to winit.
- **Decision:** The engine has `keys::KeyPart` (a named key or a character) and
  `keys::chord_from_parts(logical, unmodified, modifiers)`. The shell maps winit's `Key` to a
  `KeyPart` and its modifier state to `Modifiers`. The translation table test stays in the shell
  and now covers both halves; the engine has a smaller test of the rules alone.
- **Alternatives:** leaving all of it in the shell (the next front end with layout-level key
  events would copy the rules). A host that already has key names in key syntax, as Emacs does,
  needs neither half and parses a `KeyChord`.

## EN-0005 `Frame::to_bmp`

- **Date:** 2026-11-14
- **Decision:** The BMP writer that `examples/snapshot.rs` had inline is now `Frame::to_bmp`,
  used by both examples. No image dependency.

## EN-0006 Scrolling is in pixels, in every view, and the compositor moves it (design)

- **Date:** 2026-11-16
- **Context:** The owner: "scrolling is pretty choppy in the terminal in edom. Why is
  ghostel so smooth but this so choppy. Even trackpad scrolling in buffers is kinda
  stuttery." Then: "we are not using emacs verbatim though. Everything should have native
  smooth scrolling in edom with a more first class gpu solution other than a
  package-level solution like ultra scroll." His Emacs scrolls by pixels (ultra-scroll;
  ghostel buffers are Emacs buffers, so they do too). edom added the trackpad's pixels up
  and scrolled whole lines (`Engine::wheel_at`, TERM-0024): measured with
  `engine/examples/scroll_bench.rs` (docs/design/measurements.md, "Trackpad scrolling"), a
  fling of 124 events moved the view on 324 of 744 events, by steps of 33 or 66 pixels,
  and the view was on average 22 pixels and at worst 44 from where the fingers put it.
  The frames themselves were cheap (CPU p99 1.3 ms, GPU p50 2.3 ms at 3440x2112): the
  stutter was the quantisation, not the cost.
- **Decision: the scroll position of a view is a pixel quantity, owned by the engine's
  view state.** Lines are derived from it.
  - Each window that shows lines (text buffers of every kind: files, dired, vc, helia,
    undo-tree, which are all buffers of lines; terminals, live and scrolled back) has a
    `Scroll` in the renderer (`engine/src/scroll.rs`): `y`, the pixels from the start of
    the buffer to the top of the box as shown, and an animation towards a target if one
    is running. The first line shown is `floor(y / line)`, and the content is drawn
    `y mod line` pixels up, with as many lines as reach the bottom of the box (one more
    than fit whole, cut at the box's edge).
  - **The core keeps lines.** `WindowView::top_line` stays what commands, counts, the
    mode line and the session read and write, because commands are about lines
    (`C-d` is half the window's lines). It is the line at the *target* of the scroll. The
    two meet in one place each way: (1) the trackpad and the wheel move `y`, and when
    `floor(y / line)` changes the engine moves the core's first line by the difference
    (`Editor::scroll_window_lines`, which drags point as Emacs does, so point stays on a
    line shown whole); (2) when a command or point moving out of the box changed the
    core's first line, the frame sees a first line other than the one at its target and
    animates `y` to it.
  - **Keyboard scrolling animates through the same path.** Any change of the first line
    that the wheel did not make (`C-d`, `C-u`, `C-f`, `C-b`, `C-e`, `C-y`, `zz`, `j` past
    the bottom, a search far away) moves `y` there with an ease-out (cubic) over 60 ms
    plus 15 ms a line, at most 150 ms. A new target or a touch of the trackpad
    interrupts it from where it is shown, so a held `j` or `C-d` glides instead of
    restarting. A jump of more than two boxes starts its animation two boxes short of the
    target, so `G` in a large file is a short glide, not a blur of the whole file. The
    frame drawn right after the key already shows the animation one frame (8.3 ms) in, so
    a key's first frame moves.
  - **Time.** The engine still reads no clock (`docs/engine.md`, "Deadlines"): an
    animation is timed from the arrival of the key that started it (`key_at`), sampled at
    the time of the last `tick`, and asks for the next frame through `next_deadline`
    (every 8.3 ms while it runs). The shell already folds that deadline into its event
    loop.
  - **The trackpad's own momentum.** macOS sends the finger's movement and then its own
    momentum as pixel deltas with phases (winit's `TouchPhase`: Started, Moved, Ended,
    once for the finger and once for the momentum). Every delta moves `y` by its pixels,
    so momentum is macOS's, with no inertia of ours. The phases are used only to pace
    frames (below).
  - **Mouse wheels** (line deltas, no pixels) still scroll `WHEEL_LINES` (3) lines a
    notch, and animate there like a key. A terminal whose program takes the mouse, or
    is on the alternate screen, still gets one wheel button press (or arrow) per whole
    line of pixels added up: the program scrolls, not us.
- **The compositor.** A view moved by pixels changes nothing but a translation. The plan,
  in stages:
  1. *Text buffers*: the scene draws the visible lines at the offset; the partial lines at
     the edges are clipped by thin clip layers of their own (a clip layer over the whole
     box costs vello about as much as the destination-out layer of TERM-0016). vello
     redraws the frame each scroll frame, as it does for every frame today.
  2. *Terminals*: the grid pass draws the rows from `y` with one row more, at a y
     translation in its uniform, cut by the scissor to the box. A pixel step inside a
     line changes only the uniform; crossing a line turns the row ring (TERM-0017), which
     uploads one row.
  3. *Cached layers for text* (the browser model): each window's lines are rendered by
     vello into a texture of their own, a ring of line strips taller than the box; a
     scroll frame composites the texture at its translation (one textured quad, like the
     grid pass) and renders only the strips newly exposed, and a frame whose only change
     is a translation skips vello for the rest of the frame (its intermediate texture is
     kept). Built only if stage 1's numbers show a scroll frame is too dear for the
     display (8.3 ms at 120 Hz).
  4. *Asynchronous scrolling*: applying the latest trackpad position on the compositor's
     own thread at each display refresh while the editor's thread is busy. It needs the
     renderer's GPU half on another thread; not before stage 3.
- **Frame pacing.** A frame is drawn for every wheel event that moved a view (winit
  coalesces redraw requests per turn of the event loop; the trackpad sends events at the
  display's rate). While a gesture or an animation is under way the shell presents with
  vsync (FIFO), so each display refresh shows one position and the movement is even;
  otherwise frames are presented at once, which keeps keystroke-to-pixel latency low
  (`PresentMode::Immediate`, decision B).
- **Built (2026-11-16):** stage 1 for text buffers (`engine/src/scroll.rs`, `View`'s
  `WindowLeaf::smooth`, `leaf::paint_lines` drawing from `LeafScroll::first` and
  `offset`, `Engine::wheel_at_time`), glides for every change of a window's first line,
  `Engine::scroll_position`; stage 2 for terminals (`Editor::terminal_wheel_view`,
  `Editor::terminal_view_rows` with one row more, `Renderer::set_terminal_offset`, the
  offset in `termgrid::lay_out_pane`); frame pacing in the shell (`App::pace_scroll`,
  `Engine::set_present_mode`: vsync from a trackpad event until 150 ms after the last,
  60 ms after a phase ends). Measured (docs/design/measurements.md, "Trackpad scrolling"): every
  event now moves the view by its pixels, a scroll frame costs 0.6 ms of CPU and 2.4 ms
  of GPU at the median at 3440x2112, so stage 3 was not needed by its own criterion.
- **Not built:** stage 3 (cached layers) and stage 4 (scrolling on its own thread); pages
  of the built-in renderer and the reader, the prompt's candidates, the which-key panel
  and popups still scroll by lines or rows (their positions are already pixels inside
  `document.rs` for pages; the wheel reaches a page as whole lines); glides for terminals
  moved by keys in normal state (they jump); rubber-banding at the edges; horizontal
  scrolling. The window path was not run: the pacing switch and how it looks on the
  display are unverified.
- **Alternatives:** a sub-line offset (Emacs's `vscroll`, as ultra-scroll uses) on top of
  the line model, kept in the core's window: rejected by the owner as a package-level
  solution; and the core is the wrong owner of pixels, which depend on the font and the
  display. Pixels in the core's window as the only scroll position: every command would
  have to convert with a line height it does not know. Synthetic inertia: macOS already
  sends momentum; adding ours would double it.

## EN-0007 Soft wrapping: `visual-line-mode`, rows counted by the core

- **Date:** 2026-11-16
- **Context:** The owner: "a visual line mode where things wrap". His Emacs has
  `visual-line-mode` on `SPC c t v` and turns it on for prose (org, with
  `visual-fill-column` at 90). edom showed every buffer line as one screen row and scrolled
  sideways.
- **Decision: the core breaks lines, the engine draws the breaks.** A buffer in the mode
  (`Buffer::visual_line`) is shown with each line broken into rows at the window's width in
  columns, after the blanks that end a word; a word longer than a row breaks anywhere; blanks
  at a break stay at the end of their row, past the edge if need be, as Emacs leaves them in
  the fringe. No continuation mark (Emacs shows none in this mode). The text is not changed.
  `core/src/wrap.rs` has the rule (`LineRows`); the engine shapes each row by itself
  (`Segment` in `engine/src/leaf.rs`) and so draws exactly the rows the core's motions move
  through.
- **Widths are cells, not shaped advances.** The leaf's font is monospaced (Menlo first):
  a character is one cell, wide ones (CJK, emoji) two, combining marks none, a tab reaches
  the next stop of eight counted from its row's start. The core needs the rows of lines no
  frame has shaped (`j` past the bottom, `C-d`, the scroll position of the whole buffer),
  so breaking from the engine's glyph runs would make the two disagree. Characters from a
  fallback font whose advance is not exactly one or two cells make their row a little
  shorter or longer than the box; nothing is clipped differently from an unwrapped line.
  The `after` texts of ranges (Agda's goal numbers) are drawn but not counted.
- **Rows are counted per line and kept in step with edits.** A buffer in the mode keeps,
  for each width it is shown at (up to four), the rows of every line (`WrapCache`, behind a
  lock so that the renderer's shared borrow can fill it). The first use at a width counts
  every line once: a line no longer than the row in bytes and without a tab is one row
  without being looked at. An edit recounts the lines it touched, from the same hooks that
  keep the syntax tree in step (`Buffer::insert_raw`, `remove_raw`); the rows before each
  line are summed lazily from the first line an edit changed. Nothing is wrapped again per
  frame: a frame breaks the lines it shows (`LineRows::of`) and shapes the rows from the
  per-line cache, keyed by the row's text.
- **Windows start on a row.** The window's start mark may be inside a line (the start of a
  row); `WindowView` has `wrap` (the width), `top_row`, and the scroll position in rows
  (`scroll_row`, `scroll_rows`). Keeping point among the rows shown, `C-d`/`C-u` and the
  wheel (`Editor::scroll_window_lines`) move by rows. The engine's pixel position
  (EN-0006) counts rows in such a window: `follow` and `by_pixels` work unchanged, the first
  row shown is mapped to a line and its row (`Buffer::wrap_line_at_row`), and a change of
  width or of the mode puts the view at rest at the new position. A frame drawn at a width
  the editor had not been told is drawn again once it has (`Renderer::after_frame`).
- **What else counts rows:** the cursor, character, line and block selections (a block is
  buffer columns, as Emacs's rectangles are, drawn wherever those columns are shown),
  search and range highlights, syntax colours (per line, cut per row), clicks
  (`offset_at`), text rects (popups) and the mode line's `Top`/`Bot`/`%`. The mode line
  says `Wrap` (Emacs's lighter for the mode) and `Fill` for `auto-fill-mode`, when there is
  room; a click on either toggles it.
- **Prose starts wrapped.** A file whose name ends in `.md`, `.markdown`, `.typ`, `.hel`,
  `.txt`, `.text` or `.org` is opened in the mode; code is not. Cheap: a file of short
  lines is counted at a byte comparison a line, and 50,000 lines of long prose cost one
  count per width (docs/design/measurements.md). Markdown also starts in `auto-fill-mode`, as the
  owner's `markdown-mode` hook has it (EV-0022). The session keeps a buffer's modes where
  they differ from that.
- **Not wrapped:** terminals (their grid is the program's) and pages; the command refuses
  them. The minibuffer's input stays one line.
- **Alternatives:** wrapping from the shaped glyph runs in the engine and telling the core
  the rows of the lines shown (the core could not move through lines no frame has drawn);
  a global row index rebuilt per frame (linear in the file); keeping the scroll position in
  lines and the row as a separate offset (every pixel step across a line of several rows
  would need the line's rows anyway). Not built then: `global-visual-line-mode`,
  `visual-fill-column` (a wrap width below the window's), word wrap that breaks after
  hyphens or by the Unicode line-breaking rules. The first two, and a lazy recount, are
  EN-0008.

## EN-0008 `visual-fill-column-mode`, the global wrapping modes, and rows counted lazily

- **Date:** 2026-11-16
- **Context:** The rest of soft wrapping (EN-0007): a text column narrower than the window
  and centred in it, as `visual-fill-column` does (GPL: its behaviour is ported, not its
  code); `global-visual-line-mode`; `C-a`/`C-e` by screen rows with evil off; and the
  recount of every line at each new width, 47 ms on 50,000 lines (docs/design/measurements.md),
  which a border dragged across a wrapped file paid at every column. The owner's Emacs
  (`org.el`) turns `visual-fill-column-mode` on, width 90 and centred, only in
  `org-present`'s slides; it binds no key to it, and turns `visual-line-mode` on nowhere
  but there.
- **Decision (the column):** per buffer, `visual-fill-column-mode`,
  `visual-fill-column-width` (90 unless set; `set-visual-fill-column-width`, the prefix
  argument or a prompt) and `visual-fill-column-center-text` (on unless set;
  `visual-fill-column-toggle-center-text`). In `visual-line-mode` a window wraps at the
  smaller of its width and the fill width; centred, the blank is split evenly, the odd
  column on the right (`wrap::text_columns`). `WindowView::margin` is the blank on the
  left, in cells; the window's columns are still the window's. The engine draws the text in
  a box right of the margin and as wide as the column (`text_area`), so the cursor, the
  selections (block ones too), backgrounds and underlines, popups' anchors and
  `text_rect` follow, and a click is moved left by the margin: in the left margin it is a
  row's first character, past the column a row's last. The blanks that hang past a row's
  end are drawn at the column's right edge. The mode line and the window's reported size
  are not changed. Without `visual-line-mode` the mode shows nothing (Emacs's narrows the
  window either way; edom's unwrapped lines scroll sideways and would run into the
  margin). Prose files (`.md`, `.markdown`, `.typ`, `.hel`, `.txt`, `.text`, `.org`) start
  with it as with `visual-line-mode`, as the lead asked; the owner's configuration would
  have it in neither, so `visual-fill-column-mode` off in a prose buffer is kept by the
  session, like the width and the centring where set.
- **Decision (global modes):** `global-visual-line-mode` and
  `global-visual-fill-column-mode` turn the mode on (off) in every buffer of text there is
  (not the minibuffer's input, terminals, pages), and on in the buffers made by
  `create-buffer`, the workspaces' first `*scratch*` and the files visited while on. Off
  turns the mode off everywhere, as Emacs's globalized modes do, prose included.
- **Decision (`C-a`/`C-e`):** a layer `visual-line/emacs` in each buffer in the mode, only
  with evil off, binds `C-a`/`<home>` to `beginning-of-visual-line` and `C-e`/`<end>` to
  `end-of-visual-line` (Emacs remaps the commands; `describe-key` says the row commands).
  The end of a row that is not its line's last is the blank it breaks after; a prefix
  argument moves `N - 1` rows first.
- **Decision (rows counted lazily):** the cache keeps each line's length in bytes and
  whether it has a tab, once, and in step with edits. A new width makes its counts from the
  lengths alone: a line no longer than the row and without a tab is one row for certain;
  any other is *uncounted*, and its rows are estimated as its bytes over the width,
  rounded up. Sums of rows before a line (the scroll position in rows, the buffer's rows,
  `%`) add counts and estimates. A line is counted when something needs its rows exactly:
  `Buffer::wrap_rows`, the line a row lands on (`line_at`, whose row is clamped to the
  line's), and the walks that replaced arithmetic on global rows where exactness matters:
  `screen_vertical` (`j`, `k`, `C-n`, `C-p`), keeping point among the rows shown
  (`top_of`, `rows_between`, `rows_from`) and the engine's `rect_at`; each walks as many
  rows as it moves or shows, not the buffer. An edit counts the lines it touched, as
  before. When counting lines above the view changes the rows before its first line, the
  engine moves its pixel position by the difference (`Scroll::shift`, from the first line
  drawn and the rows before it as of the last frame), so nothing visible moves and a glide
  goes on. `wrap::lines_counted` (per thread) counts lines counted, for tests and benches.
  The rest of the file is never counted unless asked; estimates stand for it.
- **Alternatives:** counting the rest on a worker thread (a copy of the rope is cheap) and
  installing the counts when done, which makes the scroll position jump unless shifted as
  above, and the estimates were close enough for what the sums are used for; a budget of
  lines counted per idle frame (the same, on the render thread); estimating from the
  previous width's counts (no better than lengths for prose); a margin outside the text box
  as Emacs's window margins (a second box per window for no gain).
- **Not done:** `visual-fill-column-extra-text-width`, `-fringes-outside-margins`,
  `-adjust-for-text-scale`; a column for buffers not in `visual-line-mode`; a key (the
  owner has none).

## EN-0010 The Lisp runtime starts while the renderer is made

- **Date:** 2026-11-16
- **Context:** Before the first frame the shell waited for the Racket runtime to load its
  init files (180 to 250 ms, s.el and dash.el included) and only then made the renderer
  (85 to 110 ms of fonts, fontique's system collection; 25 ms of GPU device and vello's
  shaders; 1 ms of Stylo). The runtime is another process, so the wait was idle.
- **Decision:** `Session::start_lisp` spawns the runtime and returns a `StartingSession`;
  `StartingSession::finish` accepts its connection and runs the handshake, serving its
  commands and bindings into a new editor, as `with_lisp` did (which is now the two in a
  row). `LispHost::start` and `StartingHost::finish` are the same split one level down;
  the startup timeout runs from the spawn. The shell spawns first, makes the `Renderer`,
  then finishes and goes on with its own setup in the same order as before, so flags still
  win over init files and init files over defaults. Dropping a `StartingSession` kills the
  runtime (no GPU: the shell exits as before). `EDOM_TRACE_STARTUP=1` prints each phase
  (`shell/src/lib.rs`, `startup_mark`); `shell/tests/startup.rs` measures them.
- **Numbers:** first frame, warm, with Lisp, load 10 to 16: 379 to 384 ms before, 281 to
  293 ms after (docs/design/measurements.md). The runtime is now the critical path.
- **Alternatives:** making the renderer on a thread (Stylo and Taffy are not `Send`); the
  window and its surface as well before the handshake (moves the shell's setup after the
  init files, which changes what wins); starting Lisp after the first frame (keys bound by
  init files would do nothing until then); vello's parallel shader compilation (vello
  advises one thread on macOS).
- **Not done:** the runtime's own start: `racket/base` 80 ms, `racket/unix-socket` and
  `racket/async-channel` with their contracts about 80 ms more, the runtime module 90 ms,
  s.el and dash.el 50 ms.

## EN-0011 The highlight cache serves lines near the cached ones

- **Date:** 2026-11-16
- **Context:** `Syntax::highlight_lines` kept the last answer for one exact range. The
  frame and the spell checker ask for the window's lines with a row's difference, so one
  of them missed on every key and every scroll, and a scroll by one line queried every
  visible line again: in a Rust file the frame's query and spell's were each about a
  tenth of a millisecond.
- **Decision:** with the tree's generation unchanged, a range inside the cached one is
  sliced from it; a range that overlaps or touches it gets the cached lines from the cache
  and queries only the lines before and after; the cache keeps the union while it is at
  most twice the lines asked for, else the lines asked for. This rests on a line's spans
  not depending on the range asked for (`set_byte_range` returns every match that crosses
  the range, clipped per line), which a test checks on `core/src/editor.rs` and
  `docs/engine.md` for ranges of 1 to 61 lines; another scrolls a line at a time both
  ways, jumps and alternates two askers against a query over the whole file.
- **Numbers:** `perf_bench rust`, `j`/`k`: frame scene 0.26 to 0.13 ms; key and pump 0.22
  to 0.07 ms.
- **Alternatives:** two entries (still a full query on a scroll); per-line spans kept
  across edits by the tree's changed ranges (more to get right; a key still queries the
  window once).

## EN-0012 Glyph runs grouped by colour: not done

- **Date:** 2026-11-16
- **Context:** A highlighted line is a glyph run per colour change, and vello's resolve
  sets up a font's outlines for each run (`OutlineGlyphCollection::new`) every frame: with
  eight windows of Rust most of the 1.5 ms of submission.
- **Decision:** not changed. One run per colour and line cut the CPU by 5 to 11 % (8
  windows: 2.38 to 2.11 ms at the median) but added about 5 % of GPU time, so the frame
  was no faster, and glyphs of different colours would be drawn in another order where
  they touch.
- **Alternatives:** one run per colour for a whole window (the cursor, selections and the
  rows cut by the edges are drawn between lines, so it would need splitting there); a
  layer cached per window (EN-0006, stage 3).

## EN-0013 Spell checking finds a line's words once

- **Date:** 2026-11-16
- **Context:** `spell_poll` found the words of every visible line after each key and each
  scroll (0.25 to 0.3 ms a key in a Rust file, with the highlight query).
- **Decision:** the words of a line depend on its text, how its language is checked (code,
  prose, plain) and its highlight spans. They are kept in a map from those three, compared
  in full (no hash stands for a line), with positions relative to the line; the word being
  typed is left out after the lookup, as before. The map is cleared at 4,096 lines. A test
  compares cached words with fresh ones before and after an edit that moves every line and
  changes one, and checks that only the two changed lines are scanned again.
- **Numbers:** `perf_bench rust`, pump while typing: 0.275 to 0.234 ms.

## EN-0014 A Markdown section's heading is found in one pass

- **Date:** 2026-11-16
- **Context:** tree-sitter-md puts everything before the first ATX heading in one
  `section`; the crumb of a section scanned its children for an ATX heading and then for
  a setext one. In a file without ATX headings that is every block, twice, for each mode
  line on each key: half the frame's CPU with 4,000 blocks.
- **Decision:** one pass, with the same answer (the first ATX heading, else the first
  setext one).
- **Numbers:** `perf_bench prose`, frame scene: typing 1.02 to 0.70-0.80 ms, `j`/`k` 1.37 to
  1.01-1.10 ms.
- **Not done:** the pass is still as long as that section, once per key or cursor move.

## EN-0015 A replaced syntax tree is freed off the editor's thread

- **Date:** 2026-11-16
- **Context:** When a parse that went to a thread came back, the old tree was freed on the
  editor's thread inside `pump`: 5 to 6 ms in a Markdown file of 4,000 blocks, on every
  key whose parse went to a thread.
- **Decision:** the replaced tree (from a thread's parse or from one within the budget) is
  sent to a long-lived `syntax-drop` thread and freed there; if that thread cannot start
  it is freed in place.
- **Numbers:** `perf_bench prose`, typing: pump p99 6.0 to 0.03 ms.

## EN-0016 The release profile stays as it is

- **Date:** 2026-11-16
- **Context:** Whether thin LTO pays for itself.
- **Decision:** no change (`[profile.release] debug = 1`). Thin LTO made frames 2 to 4 %
  cheaper in CPU (perf_bench, three alternating runs), the binary 1.3 MB larger (56.9 MB),
  a full release build 2 min 21 s and a release rebuild after an edit in `engine/` 47 s
  instead of 10 to 11 s. `panic = "abort"` was not tried: it would end the application
  where a thread's panic is now contained.

## EN-0018 `display-line-numbers-mode`: a column of numbers left of the text

- **Date:** 2026-11-17
- **Context:** The owner: "a line numbers mode". His Emacs (`ui.el`) has
  `(global-display-line-numbers-mode 1)` with the default type (absolute), and turns the
  mode off in ghostel's terminals (`packages.el`) and in org-present's slides (`org.el`); no
  key toggles it. Emacs's global mode applies to every buffer but the minibuffer and the
  modes in `display-line-numbers-exempt-modes` (its terminal and shell modes), so dired and
  magit show numbers there.
- **Decision (the modes):** per buffer `display-line-numbers-mode` and
  `global-display-line-numbers-mode` (`core/src/line_numbers.rs`), off by default as in
  Emacs. A buffer's own setting wins; without one it follows the global mode. Turning the
  global mode on or off clears every buffer's own setting, as Emacs's globalized mode sets
  the mode in each buffer. The global mode leaves out the minibuffer's input, terminals and
  pages (the Emacs exemptions, and pages are not lines), and the per-buffer command refuses
  them; every other buffer, `*Messages*`, dired and the vc views included, gets numbers, as
  in Emacs. The session keeps a buffer's own setting where it differs from what the global
  mode gives; the owner's init turns the global mode on before the session is restored, so
  a buffer turned off stays off. Both commands take a prefix argument or, from Lisp, an
  argument: `(run-command "global-display-line-numbers-mode" 1)`.
- **Decision (settings):** `display-line-numbers-type` (`set-display-line-numbers-type`:
  `t` or `absolute`, `relative`, `visual`), `display-line-numbers-current-absolute` (on: in
  the relative kinds the current line shows its own number, else 0) and
  `display-line-numbers-width-start`. They are global and not kept by the session; an init
  file sets them, as Emacs's `setq` does.
- **Decision (the width):** the digits of the buffer's line count (the line after a final
  line break counts, as edom's mode line does), so the column never changes width as the
  window scrolls: `display-line-numbers-width-start` on by default, as the lead asked
  (Emacs's default is off). It grows when the buffer crosses a power of ten. Off, it is the
  digits of the last line the window can show, as Emacs's default sizes from the numbers
  shown. Relative and visual numbers count up to the window's rows, so in those kinds the
  width is at least the digits of the window's rows: a short file of long wrapped lines
  numbers more rows than it has lines. The column is the digits and a blank on each side, numbers right-aligned, as Emacs
  pads them (`pint2str` to width + 1, then a space).
- **Decision (what is numbered):** absolute and relative numbers are on the first row of a
  line; a wrapped line's other rows are blank. `visual` numbers every row by its distance in
  screen rows from the cursor's row, which shows its line's number. The current line's
  number (the cursor's row's in `visual`) is in `line-number-current-line`.
- **Decision (layout):** the core gives each window its numbers (`WindowView::line_numbers`:
  kind and digits). The window's columns stay what the host reported; `visual-line-mode`
  wraps at the columns less the column of numbers, and `visual-fill-column` centres its
  column in what is left. The numbers sit just left of the text column, in the left margin,
  so with a centred column `[margin][numbers][text][margin]` is centred as a whole (Emacs
  draws the numbers inside the text area, after the window's left margin, which is where
  visual-fill-column's margin is). The gutter is on the text's background, not the margin
  colour. The engine draws the text in a box right of the numbers (`text_area`), so the
  cursor, selections (block ones too), backgrounds, underlines, popups' anchors and
  `text_rect` follow without change; a click on a number is the first character shown on
  its row. A line scrolled sideways is clipped at the text's left edge so it does not run
  under the numbers (one clip layer, only while scrolled sideways). The mode line and the
  window's reported size are not changed.
- **Faces:** two colours of the theme palette, `line-number` (at 3:1 or more, WCAG's AA
  for large text: numbers recede on purpose, as Emacs's are drawn dim) and
  `line-number-current-line` (at 4.5:1 or more, the text's level). Every built-in theme
  names both, the current line in the theme's accent where it has one; a theme file that
  names neither gets the colour nearest the background, in 32nds towards the text, with
  3.5:1, and the text colour. `ThemeSpec::contrast_problems` checks both, and so does the
  engine's contrast test.
- **Cost:** a number is shaped once per label text and kept with the shaped lines; each
  row appends a cached fragment. Typing shapes no number; a move in relative mode shapes at
  most the current line's own label. Measured in docs/design/measurements.md (2026-11-17).
- **Keys:** none, as in Emacs and the owner's configuration. A toggle on `SPC c t l` beside
  the other toggles would fit if he wants one.
- **Alternatives:** a gutter as its own box beside the text box (a second box per window,
  and clicks and popups would need it too); the margin outside the numbers sized from the
  whole window, so the text column stays where it was without numbers (the numbers would
  have to fit in the margin and move into the text when it is narrow); a width from the
  numbers shown by default (the column jumps when scrolling past line 99, which the lead
  asked to avoid); redrawing only the changed numbers (vello encodes the whole scene each
  frame; there is nothing to keep across frames but the shaped labels, which are kept).
- **Not done:** `display-line-numbers-widen`, `-major-tick`/`-minor-tick`,
  `display-line-numbers-grow-only` (the width follows the line count, which only shrinks
  when lines are deleted), numbers on pages or in the minibuffer, a per-buffer type.
- **Revised by** EN-0022: what vello drew is now kept across frames (a layer, drawn again
  only where damaged). The scene is still encoded whole each frame, and vello still
  resolves and bins all of it for a small damage.

## EN-0019 Dragging over text selects it in visual state

- **Date:** 2026-11-19
- **Context:** a press of the main button on text put point there and a drag did nothing;
  the owner selects with the mouse and expects `y` to copy what is selected.
- **Decision:** a press on a buffer's text remembers where it was while the button is
  held. Once the pointer is on another character of the same buffer, the buffer goes into
  character-wise visual state anchored at the press (as `v` there would), and point
  follows the pointer, so `y`, `d`, `c`, `>` and the rest act on the selection. The
  selection stays after the release. A click leaves visual state first, as a click
  leaves the region in Emacs. Without evil, point follows the drag and nothing is
  selected (edom has no mark).
- **Not done:** scrolling while the pointer is dragged past the window's edge;
  double-click for a word and triple-click for a line; drags in terminals and in the
  minibuffer.
- **Alternatives:** a selection of the mouse's own, apart from visual state (two kinds
  of selection, and the evil operators would not see it).

## EN-0020 A long line is drawn through a window of its columns; a scene too large is not drawn

- **Date:** 2026-11-20
- **Context:** a window on a 3.5 MB HTML file of one line panicked at every frame: the
  line was shaped whole and vello asked wgpu for a 3 GB scene buffer (the device's largest
  is 256 MB). SHELL-0001 kept edom up but nothing was drawn, and the session restored the
  buffer at the next start.
- **Decision:** a line of more than `LONG_LINE` (4,096) characters, in a window that does
  not wrap, is drawn through a window of the columns in view and 256 either side, read from
  the rope, a character a column, in the text colour with the cursor; it is never shaped
  whole. Point's column, clicks and `rect_at` count a cell a character on it. As a last
  guard the GPU side estimates the resolved scene's size (its streams and 1 KiB a glyph)
  and draws a frame of only its background when that is over half the largest buffer, and
  vello runs inside wgpu error scopes, so an error is returned rather than reaching the
  handler that panics.
- **Not done:** colours, selections and underlines on such a line; tabs and wide
  characters in it; in `visual-line-mode` the long line is still read and broken into rows
  whole each frame (slow on a megabyte line, but each row is shaped alone).
- **Alternatives:** truncating the line (point could not be shown past the cut); wrapping it
  for display only (the scroll position counts lines, so point deep in it would be off
  screen).
- **Revised by** EN-0023: in `visual-line-mode` the long line's rows are kept by the buffer
  and only the rows shown are read; the "Not done" about it no longer holds.

## EN-0021 Windows' text is drawn from a glyph atlas

- **Date:** 2026-11-20
- **Context:** vello draws each glyph as a path every frame: flattening, binning and
  rasterising every outline on screen again. That was 1.3 to 2.5 ms of GPU time a frame,
  4 to 5 ms with a screen of prose, and with the GPU wait in the gate (bench F-11) the
  prose and split cases missed p99 < 8 ms. The terminal grid already drew from an atlas
  (TERM-0015).
- **Decision:** a text leaf that nothing of the interface is drawn over (no popup in the
  focused frame, no other element's box over it: `drawn_over`) sends its glyphs to a
  `GlyphBatch` instead of vello's scene; its backgrounds, selection, cursor and solid
  underlines go in as rectangles, so that the order a row is painted in (background, text,
  what is over the text) is kept. After the view is built, each glyph is looked up in an
  atlas by face (font, size, variation coordinates), id and subpixel bin (sixteen across a
  pixel; a hinted glyph's vertical position is rounded, as vello rounds it). A new glyph
  gets a slot sized from the font's `glyf` bounds (or generously from the size for CFF
  fonts) and is drawn by vello, white on transparent, at its frame position's fraction, into
  a scratch texture and copied into the slot. One instanced draw call then blends every
  quad over vello's frame. Glyphs of colour fonts (emoji), and any the atlas has no room
  for, are appended to vello's scene as before. `EDOM_GLYPH_ATLAS=0` draws everything with
  vello, to compare. Clip layers in rows (a row cut by the box's edge, a window among
  several) are kept in the batch and given to vello only around what it still draws there.
- **Looks the same:** `tests/glyph_atlas.rs` draws a highlighted, split, numbered fixture
  at scale 2 and text in faces with an emoji at scale 1 both ways: the largest difference
  of a channel is 9 of 255 (glyph edges at a sixteenth of a pixel's difference), 98.5% of
  pixels are within 2, and per cell of the text grid the ink is within a tenth with nothing
  clearly inked in one and not the other. Wavy underlines and a cursor's glow stay in
  vello, under the text instead of over it.
- **Alternatives:** images in vello's scene (no tint for a coverage mask, and still a
  path each); the atlas for chrome text too (shadows of later boxes would go under it); a
  pass of its own between two vello renders for overlays (a second full vello render
  whenever a popup shows).

## EN-0022 vello draws again only what changed of the frame

- **Date:** 2026-11-20
- **Context:** with the text in the atlas, vello still drew a whole frame of backgrounds,
  borders and mode lines every keystroke: about 2.5 ms of GPU time at 2400x1800 when the
  machine is quiet.
- **Decision:** the frame vello draws is kept in a texture of its own (a layer, per window
  surface and for the offscreen target); every frame copies it into the target, and the
  terminal and text passes draw over the copy. What changed is found from the scene: the
  chrome's boxes record, as they paint, a hash of the part of the encoding each box's
  decoration and content took and the rectangle it can reach; a text leaf records one per
  row and one for the rest. A region whose hash or rectangle differs from the layer's last
  frame, or that is new or gone, is damage. vello then draws the whole scene moved to the
  damage's corner (on its 16-pixel tile grid, so the moved scene falls on the tiles as the
  whole one does) into a texture the damage's size, which is copied into the layer; with
  no damage it draws nothing. Damage over three quarters of the frame, another frame size,
  scale, background or editor frame draws the layer whole. `EDOM_DAMAGE=0` draws every
  frame whole.
- **Tested:** `tests/damage.rs` types, moves, selects, shows a message, scrolls, splits and
  deletes, drawing each frame in parts and then whole: no pixel differs by more than 4 of
  255, and most steps draw a part. perf_bench's detail line reports the part of the frame
  vello drew again: typing in the cases measured is 0.1 to 0.7% at the median.
- **Not done:** vello still resolves and bins the whole scene for a small damage, so a
  damaged frame costs its fixed overhead (about a millisecond on a loaded M1 Pro); a popup
  or a glyph vello draws after the boxes (an emoji) moving makes the frame whole.
- **Alternatives:** fingerprints of the editor's state per window (`hash_target`): what
  vello draws follows from more than the editor (themes, the clock, hover), and a missed
  input is a stale pixel; the scene's own encoding is what is drawn. A scene per window
  composited by blits: a larger change to how boxes are painted.

### EN-0021 and EN-0022 follow-up: failure, a full atlas, colour glyphs (audit round 3)

- The text pass runs inside the same wgpu error scopes as vello (`guarded`): an
  out-of-memory or a limit (the atlas past `max_texture_dimension_2d`, the quads past
  `max_storage_buffer_binding_size`, both checked first) fails the frame once, forgets the
  atlas and its GPU objects, and vello draws the text for the next 600 frames.
- A frame draws at most 512 new glyphs into the atlas (invariant 5). A glyph that does not
  go in (that budget spent, or the atlas full at its largest) makes the whole frame's batch
  vello's, glyphs and rectangles in their order; the slots made are still drawn into the
  atlas, and a full atlas is emptied before the next frame. Not done: evicting the least
  used glyphs instead of emptying it.
- Colour fonts' glyphs (emoji) are in the atlas, in their own colours, so a selection or a
  cursor over one no longer hides it (vello drew them under the pass's rectangles).
- The damage hash is a fast hash of the raw fields (no `format!`), takes in variable fonts'
  coordinates, treats a part of over 4M elements as changed, and a rectangle that is not a
  number draws the whole frame and forgets the layer's regions.
- The `loca` and table offsets of the glyph bounds are checked arithmetic.

## EN-0023 Long lines in wrapping windows; an atlas that keeps what is in use

- **Date:** 2026-11-20
- **Context:** audit round 3 (M10): a line over `LONG_LINE` in a `visual-line-mode` window
  was still copied, coloured and broken into rows whole at every frame (12 to 16 ms a frame
  for a 4 MB line); and a full glyph atlas was emptied, so every glyph in view was drawn
  again (M8).
- **Decision:** the buffer keeps the rows of the last long line asked for, by revision,
  line and width (`Buffer::line_rows_shared`), which the core's motions use too; the engine
  draws such a line a row at a time, reading only the rows shown, in the text colour
  without its colours or selection, as EN-0020 draws one that is not wrapped. A full atlas
  empties the half of its shelves drawn from least lately and keeps the others; it is
  emptied whole only when the last frame drew from every shelf (`GlyphStats::evicted`).
- **Not done:** the text cache of shaped lines and the other zooms' maps are not trimmed
  beyond what EN-0010 does; tree slots are not compacted.

## EN-0024 The terminal pass in the error scopes; a glyph larger than a slot goes alone

- **Date:** 2026-11-21
- **Context:** the specification (`spec/engine/rendering.md`) found two gaps in the follow-up
  to EN-0021 and EN-0022: the terminal grid pass ran outside the wgpu error scopes the
  layer render and the text pass run in, so a validation or memory error there reached
  wgpu's uncaptured-error handler, which panics; and a glyph over 1,024 px either way (a
  very large text scale) got no slot without marking the atlas full, so every frame
  showing it handed its window's whole batch to vello, with no recovery.
- **Decision:** the grid pass runs in `guarded` too; an error caught fails the frame
  (`RenderError::Gpu`) and forgets the panes' GPU objects (`Grids::drop_gpu`), made again
  on the next frame. A glyph larger than `MAX_SLOT` (1,024 px) is drawn by vello alone,
  with the rectangles painted before it that overlap its ink (its row's background and
  selection), so they stay under it; the rest of the batch stays in the atlas. The pass
  draws over vello's scene, so a rectangle after the glyph (an underline, the cursor)
  still goes over it.
- **Alternatives:** slots up to the atlas's width (2,048 px): fewer cases, but such glyphs
  would fill the atlas and still fail past its width; rasterising the glyph smaller and
  scaling the quad (blurred text).
- **Tested:** `engine/src/glyphs.rs::tests::a_glyph_too_large_for_a_slot_takes_only_what_is_under_it_to_vello`
  (which items go to vello); the error scope needs a GPU fault to test and is not.

## EN-0025 Lists below the windows or over them, by a setting

- **Date:** 2026-12-31
- **Context:** a prompt's candidates, the lists shown for a moment and the which-key panel
  push the windows up, as Emacs's minibuffer does. The owner finds the jump of the mode line
  distracting, wants to keep that layout, and to try what other editors do: vertico-posframe,
  Telescope, and a tab bar.
- **Decision:** `prompt-placement`, `preview-placement` and `which-key-placement`
  (faces-themes R89), all `bottom` as before by default, and `strip` for
  `workspace-preview`. The same elements are moved into a `float` element, positioned over
  the windows, so themes and faces style them once. A window under the box is drawn by vello
  that frame, not by the glyph or terminal passes, which draw over the scene. A system web
  view is above everything the engine draws, so its clip view is masked where the list is,
  and passes clicks there on. (At first the lists stayed below over a page or a PDF: stepping
  through buffers of both kinds, the list jumped between two places.)
- **Alternatives:** one setting for all three (a centred which-key panel covers what the keys
  act on); Telescope's two boxes (the preview is the window itself in edom, so `side` leaves
  it in view); hiding the web view while a prompt is open (the page flickers).
- **Tested:** see R89.
