# Decisions

Project-wide entries are below. Per-area logs are in `docs/design/decisions/`; [`decisions/index.md`](decisions/index.md)
maps each prefix of their numbers (WV, TERM, SEC, EV, ...) to its file, and says what the
records' recurring terms (the brief, the lead, workstreams, the owner) mean.

ADR-style log. One entry per non-obvious choice: context, decision, alternatives.

## 0001 Toolchain comes from Nix, not rustup

- **Date:** 2026-11-13
- **Context:** The project brief suggests Rust stable via rustup and Racket on `PATH`. The project owner
  asked for Nix to manage dependencies.
- **Decision:** `flake.nix` provides a dev shell with cargo, rustc, clippy, rustfmt, Racket (full
  distribution, for `raco test` and rackunit), curl and just. `flake.lock` pins nixpkgs. Every
  documented command runs as `nix develop -c <command>`. The shell sets `PLTCOLLECTS` so `lisp/`
  is a collection root.
- **Alternatives:** rustup plus a system Racket (unpinned, differs per machine); fenix or
  rust-overlay for an exact Rust version (more moving parts than the MTS needs; revisit if we need
  nightly or a specific stable).

## 0002 Project license: 0BSD

- **Date:** opened 2026-11-14, decided 2026-11-15.
- **Context:** dash.el and s.el are GPL. We fetch them at build time and never commit them. Loading
  GNU Elisp libraries into our process later raises the question of our own license. The
  recommendation on the table was GPL-3.0-or-later.
- **Decision:** The project owner chose "most permissive license". That is the BSD Zero Clause
  License (SPDX `0BSD`): it grants every use and asks for nothing, not even that the notice be
  kept, and it is approved by the OSI. `LICENSE` holds the text; every crate's manifest says
  `0BSD`.
- **Consequences:**
  - GPL code can never be committed here, which was already the rule. dash.el, s.el and the
    blocker's filter lists (GPL or CC BY-SA) stay things a user's machine fetches.
  - A user who loads GPL Elisp into a running edom is running a GPL program on an interpreter,
    which the GPL allows. Distributing edom bundled with GPL Elisp would make that bundle GPL;
    we do not bundle.
  - Dependencies keep their own licences. The copyleft one is Stylo (MPL-2.0, file-level: changes
    to Stylo's own files must be published, nothing else is affected). The rest are MIT,
    Apache-2.0, BSD, ISC, Zlib or Unicode licences, and a binary distribution has to carry their
    notices. That list has not been audited crate by crate (`cargo deny` or `cargo about` would).
- **Alternatives:** MIT-0 (equivalent in effect; 0BSD is the shorter and older text); the
  Unlicense and CC0 (public-domain dedications, which some jurisdictions and some companies'
  lawyers do not accept; CC0 withholds patent rights explicitly); MIT or Apache-2.0, alone or
  dual as most Rust crates are (both require the notice to be kept; Apache-2.0 adds a patent grant
  and conditions, so it is safer for contributors and less permissive); GPL-3.0-or-later (the
  earlier recommendation, set aside by the owner's choice).
- **Open under this:** 0BSD has no patent grant. If outside contributions arrive, decide then
  whether to ask contributors for one.

## 0003 Protocol positions are 0-based character offsets

- **Date:** 2026-11-13
- **Context:** Elisp positions are 1-based; Rust and Racket index from 0; bytes, UTF-16 units and
  scalar values are all candidate units.
- **Decision:** The wire uses 0-based offsets in Unicode scalar values with half-open ranges.
  Racket string indices and rope char indices are both this unit, so neither side converts. The
  elisp-lite layer adds 1 at its own boundary.
- **Alternatives:** 1-based on the wire (leaks Elisp into the contract); byte offsets (the project brief
  rules out depending on byte offsets); grapheme clusters (not stable across Unicode versions).

## 0004 Every Lisp request is acknowledged; `done` and `gc-pause` are added to the contract

- **Date:** 2026-11-13
- **Context:** The project brief lists `invoke`/`hook`/`reply` and `ops`/`query`/`define-command`/
  `bind-key`. That leaves no way to learn that an invoke finished, that a batch was rejected, or
  how long Lisp GC paused.
- **Decision:** Add `hello`/`welcome`/`ready` (versioned handshake), `done` (completes an invoke),
  `gc-pause` (notification for the bench). `ops`, `define-command` and `bind-key` carry ids and get
  a `reply`, like `query`. A batch that fails applies nothing.
- **Alternatives:** fire-and-forget `ops` (errors invisible to Lisp, and a later query could not
  tell whether the batch applied); measuring GC from Racket's stderr log (not structured).

## 0005 One undo step per invoke

- **Date:** 2026-11-13
- **Context:** A Lisp command usually sends several `ops` batches (Elisp code calls `insert` and
  `delete-region` separately), each one transaction. Undoing them one at a time would expose
  intermediate states the user never saw.
- **Decision:** `ops` carries the invoke id; transactions sharing it form one undo step. Each stays
  a separate transaction in the log.
- **Alternatives:** buffer all ops in Lisp until `done` (breaks read-your-writes for queries
  without a Lisp-side shadow buffer); one undo step per batch.

## 0006 Rendering is GPU-accelerated (vello) and split from windowing

- **Date:** 2026-11-13 (revised the same day; the first version chose a CPU renderer)
- **Context:** The project brief suggests winit + parley + vello. The bench and CI need to render frames
  with no window. The project owner asked for GPU acceleration from the start.
- **Decision:** winit for the window, parley for text layout, vello on wgpu (Metal) for drawing.
  `shell` is a library plus a binary. The binary renders straight to the window surface. The
  library also renders offscreen to a texture and reads it back into a `Frame` (a `Vec<u32>` pixel
  buffer) for tests and the bench; readback is reported separately because the windowed path does
  not pay for it. Tests skip visibly on a machine with no GPU adapter.
- **Alternatives:** winit + softbuffer + a CPU rasteriser (simpler build and trivially headless,
  but it would be replaced as soon as the tree holds more than one monospace buffer, and its
  latency numbers would not transfer).

## 0007 The core starts as a facade

- **Date:** 2026-11-13
- **Context:** Workstreams B, E and F need the core's API while A is still building it.
- **Decision:** Step 0 ships a small working core (string buffer, linear undo, one keymap layer)
  behind the intended public API. A replaces the internals and extends the API compatibly.
- **Alternatives:** traits with mock implementations per consumer (three mocks to keep in sync);
  serialising the workstreams behind A.

## 0008 Third-party Elisp is pinned by tag and checksum

- **Date:** 2026-11-13
- **Decision:** `scripts/fetch-elisp.sh` fetches s.el 1.13.0 and dash.el 2.19.1 and verifies them
  against `scripts/elisp.sha256`, so reported pass rates refer to fixed inputs.

## 0009 Continue the rewrite; the engine must be reusable

- **Date:** 2026-11-14
- **Context:** The alternative considered was a browser inside GNU Emacs drawing into the new
  canvas image type. That gives fast pixels in an Emacs window, but the page stays an opaque image
  to Emacs, and three invariants are out of reach there: input that never blocks (Lisp shares the
  input thread), a capability system (packages have full authority) and one tree (a buffer is flat
  text with properties).
- **Decision (project owner):** Continue the rewrite and work out the ecosystem later. Build the
  core and rendering as a reusable engine: a library that turns input into tree changes and tree
  state into drawn frames, with our own window as one front end among possible others (an Emacs
  module drawing into a canvas is the motivating second one).
- **Consequences:** Everything a front end needs is driven by editor state and lives in the
  engine (minibuffer, cursor, selection, echo area), not in window code. `shell` is to be split
  into an engine-side rendering crate and a thin winit application. Front ends talk to the engine
  through `Session` and the renderer; nothing in `core` may depend on a window system.
- **Alternatives:** Emacs plus canvas only (fastest route to a usable browser in the current
  workflow, without the unified model); both from the start (deferred until the canvas API is
  spiked).

## 0010 The object model is a styled element tree (built; details in `decisions/object-model.md`)

- **Date:** 2026-11-14
- **Context:** The tree must take interpreted divs and CSS, Emacs-like buffers, and anything in
  between. Today it has root, container and text nodes, and transactions, point and the protocol
  are addressed to a buffer.
- **Direction:** Element nodes with attributes and text leaves; CSS-like style resolved per node;
  layout to boxes; drawing with the existing parley and vello stack. A buffer is one document
  element with one rope leaf styled as preformatted text, and text properties are inline style on
  spans of the rope rather than a node per span. Roles (link, button, text field) are derived from
  elements and are what commands and keymaps dispatch on. Positions become (node, offset); tree
  edits join the one transaction log; keymap lookup walks from the focused node to the root; any
  subtree projects to text so motions and search work on it. Nodes carry an authority level
  (owned, mirrored, bridged) because content we mirror cannot always be undone.
- **Open:** which style and layout implementation (Stylo and Taffy, as Blitz uses, are the obvious
  candidates and are heavy dependencies needing approval); stable ids for mirrored nodes; how much
  goes into protocol v2. JavaScript-driven pages need a full engine (Servo, a later phase).
- **Approved (project owner, 2026-11-14):** Stylo as a dependency for style resolution.
- **Built (2026-11-14):** element nodes with attributes, authority and
  roles in `core`; tree edits as transactions; Stylo in the `style/` crate behind
  `StyleEngine`; a Taffy box tree in the engine; the window's own interface as a styled document
  (`engine/src/ui.css`); static HTML as read-only content (`view-html`). See OM-0001 to
  OM-0009.
- **Built later the same day:** `(node, offset)` positions, text projection,
  a focused node with key lookup from focus to root, and the tree operations in protocol
  version 2. Browsing on top of it is in `decisions/browsing.md`.
- **Spike result (2026-11-14, `docs/experiments/style-spike.md`):** all three options rendered
  the same document with identical geometry, since each ends in Taffy and Parley. Findings:
  - A buffer cannot be DOM text. As a `<pre>` under Blitz, 100k lines cost 1.7 s per keystroke
    and fail to render. As a virtualised leaf (one opaque box to the style and layout engine,
    with edom laying out visible lines itself) a keystroke costs 60 to 90 microseconds under
    every option, the same as today, and the engine's share is 0 to 15 microseconds.
  - The style engine is swappable behind a narrow interface: the same box, layout and paint code
    ran under a hand-written CSS subset and under Stylo.
  - Stylo costs 92 packages, python at build time, an `unsafe` exception, and one Stylo version
    per process (which an in-process Servo would later dictate). `blitz-dom` would also dictate
    our parley and vello versions.
- **Recommendation from the spike (not yet decided):** edom's own node type, Taffy for boxes,
  virtualised text leaves, style behind an interface. Start with a hand-written strict subset of
  CSS; embed Stylo directly behind the interface when edom first has to interpret CSS it did
  not write. Do not adopt `blitz-dom`; keep Blitz as the reference to port from.
- **Decision (project owner, 2026-11-14, after the spike):** take Stylo from the start. The
  rest of the spike's design stands: edom's own node type, Stylo embedded directly on it behind
  a narrow style interface (not `blitz-dom`), Taffy for boxes, virtualised text leaves. The
  Stylo glue lives in its own crate, the one place in the workspace where `unsafe` is allowed.
  Python is added to the dev shell for Stylo's build script.
- **Status:** implementation started.

## 0011 HTTP fetching uses `ureq`

- **Date:** 2026-11-14
- **Context:** Browsing needs `http:` and `https:`. Fetches run on a background thread, so a
  blocking client fits; an async runtime would be a second scheduler next to the input loop.
- **Decision:** `ureq` 2.12 with rustls, behind the `Fetcher` trait in `core/src/net.rs`. Chosen
  by the lead and reported to the owner; it adds 13 packages to the lock file.
- **Alternatives:** `reqwest` with tokio (heavier); shelling out to `curl` (no dependency, worse
  errors and limits); `ureq` 3 (newer API, not evaluated).

## 0012 Rex as an influence on syntax and structure (OPEN, no change made)

- **Date:** 2026-11-14
- **Context:** The owner pointed at Rex (runic expressions, from Plunder and Pallas): a notation
  under several languages in which one uniform tree can be written in several layouts (nested,
  indented, infix, juxtaposed) that all read to the same tree, with one width-aware printer and
  structural editing shared by every language on it. It assigns no semantics.
- **Where it meets this design:**
  - edom already has a tree and a layout engine. Rex treats layout as a choice made when
    printing the tree; here the same choice could be made by the box tree when showing code,
    with the text projection as the textual form.
  - Structural edits (slurp, barf, raise) are tree moves. Protocol version 2 has `move-node`,
    so one set of commands could serve code, pages and interface trees.
  - The control Lisp is ours to design and has only a small amount of code, so its surface
    syntax can still change. Elisp cannot: it stays s-expression text read as documented.
  - Both Lisps are meant to compile to one core IR. A Rex-like reader would be a third surface
    over that IR, not a new semantics.
- **Cautions:** Rex is young, has two differing descriptions and a Haskell implementation, so
  it is a source of ideas, not a dependency. Code held only as a tree has the usual problem of
  half-typed input; text with a derived tree avoids it. A 100,000-line buffer must stay a rope
  leaf.
- **Possible spike:** a `#lang` reader in Racket for a Rex-like notation that expands to the
  control Lisp's existing forms, plus a printer, to see how the existing commands read in it.

## 0013 Full websites through the system WebKit view

- **Date:** 2026-11-15
- **Context:** The owner wants full websites, which need a complete browser engine with
  JavaScript. The project brief names Servo for a later phase. Asked which engine, the owner's
  criterion was "most performant and easiest to build".
- **Decision:** Embed the macOS system web view (WKWebView) now. The page is drawn by WebKit in
  its own native surface, placed where edom's layout puts it; keys go through edom's keymap
  first; the page's DOM is mirrored into the tree through injected script as nodes edom does
  not own. The built-in Stylo renderer stays for edom's interface, owned content, and as the
  headless and fallback page renderer. Servo remains the long-term engine. This brings forward
  the "web content later" item of the project brief with a different first engine.
- **Alternatives:** Chromium through CEF (same site coverage, better DOM mirroring through the
  DevTools protocol, about 200 MB and a downloaded C++ runtime); Servo now (Rust and forkable,
  but many real sites break, the build is very large, and its Stylo version conflicts with
  ours). The performance comparison is general knowledge of the engines, not measured here.
- **Costs accepted:** page access is asynchronous and second-hand; the web view is macOS only;
  pages are not in the undo log; the page is not part of the vello scene.

## 0014 The project is named edom; the engine is Petra

- **Date:** 2026-11-15
- **Context:** "Arbor" was a placeholder. The owner wanted a name in the Emacs spirit ("editor
  macros") and chose between edom and Emu.
- **Decision:** edom, read as "editor DOM": everything shown is an element tree that can be
  edited. It is also "mode" backwards.
- **Applied (2026-11-15):** crates are `edom-*`, the engine crate is `petra`, the application
  binary is `edom-shell`, environment variables are `EDOM_*`, the session file is under
  `Application Support/edom`. Every tracked file was rewritten, including earlier entries in
  these logs, so old entries name crates that were called `arbor-*` when they were written.
  Directory names inside the repository (`engine/`, `shell/`, ...) are unchanged. The
  repository directory itself is still `eieio`; renaming it is left to the owner because the
  agent sessions and their saved state are keyed to that path. Whether the name is free as a
  crate or domain is unchecked.
- **Known clash:** `EDOM` is a C `errno` constant.
- **Branding (owner, 2026-11-15):** the Phoenician spelling 𐤀𐤃𐤌 (U+10900 alf, U+10903 delt,
  U+1090C mem; right to left) goes in the documents and branding. Code, crate, binary and
  command names stay ASCII `edom`.
- **Engine name (owner, 2026-11-15):** the rendering engine (`petra`) is to be named
  Petra. Other parts get plain descriptive names; the owner does not want further obscure
  references.

- **Lowercase (owner, 2026-11-15):** the name is written "edom", in lowercase, in prose, in
  the window title and wherever else it is shown ("branded in lowercase like emacs"), at the
  start of a sentence too. Every tracked file was rewritten; the directory under
  `Application Support` is `edom` (the same directory on a case-insensitive volume).

## 0015 The kill ring and the system clipboard are kept in step

- **Date:** 2026-11-15
- **Context:** Text killed or yanked stayed in the editor's kill ring. With web pages in the
  window (and `y` copying from them) that left no way to carry text to or from another
  application.
- **Decision:** The host keeps the two in step, as GNU Emacs does with
  `interprogram-cut-function` and `interprogram-paste-function`.
  - Out: after the engine has handled a key or other event, if the newest kill is not the text
    last agreed on, it is written to the general pasteboard.
  - In: before each key, the host looks at the pasteboard's change count. If something else
    changed it and it holds text, that text becomes the newest kill
    (`Editor::clipboard_arrived`), so the next paste pastes it. It is pasted characterwise.
  - The core knows nothing of pasteboards. The AppKit calls are in `webview/src/mac.rs`
    (`Clipboard`), the one module where `unsafe` is allowed; the shell does the comparing.
  - Runs that nobody types into (`--script`, `--bench-keys`, `--exit-after-ms`) leave the
    clipboard alone, and `--no-clipboard` turns it off.
- **Cost:** one look at the pasteboard's change count before each key, 48 µs in a debug build
  on a loaded machine (`docs/design/measurements.md`).
- **Not done:** only plain text; no clipboard history beyond the kill ring; a kill made by a
  Lisp command in the background reaches the pasteboard with the next event the shell handles.
- **Alternatives:** a clipboard crate (`arboard`: a new dependency for three AppKit calls);
  `pbcopy`/`pbpaste` subprocesses (a process per kill); keeping them apart with explicit
  commands (the vim `"+` register: more to type for what is nearly always wanted).

## 0016 No general Emacs compatibility: port what the owner uses

- **Revised (2026-11-20):** the compatibility clause is revised by C-22
  (`decisions/elisp-lite.md`): edom's Elisp aims to be a superset of the manual's interface.
- **Date:** 2026-11-15
- **Context:** edom amounts to rewriting Emacs. Adoption by Emacs users would need their
  packages to run, and packages such as Magit and Org lean on thousands of primitives, text
  properties, overlays, processes and display behaviour: years of work on Elisp fidelity
  before anything new is gained. Three ways were put to the owner: fidelity first; real GNU
  Emacs as a guest process whose buffers are mirrored; or no parity.
- **Decision (owner):** no parity. edom is a new environment whose reason to exist is what
  Emacs cannot do without replacing its core: input that never waits on Lisp, content that is
  not text (pages and application interfaces as nodes of the tree), and limits on what a
  package may do. What gets built is what the owner uses day to day, measured from their own
  configuration, not what Emacs has.
- **Consequences:**
  - The Elisp front end stops being a goal in itself. `elisp-lite` stays as it is (s.el and
    dash.el pass, MTS criterion 3 holds); work on it resumes only for a library the owner
    needs that is cheaper to load than to rewrite.
  - New functionality is written against edom's own interfaces (the control Lisp, protocol
    version 3), with evil keys.
  - Adopters, if any, come for the new capabilities. Their Emacs configuration does not carry
    over, and the documents should not suggest it will.
  - The earlier line in the project brief, that Elisp compatibility targets the Emacs Lisp
    Reference Manual, still describes `elisp-lite`'s rule for what counts as correct. It is no
    longer a promise of coverage.
- **Set aside:** GNU Emacs as a guest process. It would give Magit and Org at once, at lower
  fidelity, and can be taken up later without undoing anything here.
- **Browsing, decided the same day:** the owner wants a full modern browser with no added
  input latency (games such as game.example, video). Blitz has no JavaScript; `xwidget-webkit` and
  EAF put Emacs between the keyboard and the page. edom's web view gets key presses from the
  system directly while the page has the keyboard, so the system WebKit view stays
  (decision 0013). Servo is a later experiment.

## 0017 As much as possible on the GPU (owner's direction)

- **Date:** 2026-11-15
- **Decision (owner):** "we want as much as possible to be gpu accelerated", said with the
  choice of libghostty for terminals ("in a gpu accelerated way").
- **Where edom stands:** what the engine draws is rasterised on the GPU already (vello on
  wgpu), and web pages are drawn by WebKit's GPU process. Still on the CPU each frame: style
  (Stylo), layout (Taffy), text shaping (parley) and building vello's scene. Which of those
  can move, and what a terminal's grid needs (a glyph atlas and instanced cells rather than
  outlines drawn again every frame), is being worked out with the terminal proposal
  (`docs/design/decisions/terminal.md`, in progress).
- **How to apply it:** when a new kind of content is added, prefer a design whose per-frame
  work is on the GPU and whose CPU work is proportional to what changed, and measure both.
  It does not override the frame budget (p99 keystroke-to-pixel under 8 ms) or the rule that
  one renderer owns the frame.

## 0018 neomacs and GNU Emacs are references for packages, not a source of code or design

- **Date:** 2026-11-15
- **Context:** The owner asked how edom compares with neomacs (a GPL-3.0 hard fork of GNU
  Emacs with its C core rewritten in Rust and a wgpu display engine, aiming to run existing
  configurations unchanged), and whether its backward compatibility could be taken while
  keeping what edom is for. Its compatibility is not a separable part: it is the whole of
  an Emacs core (buffers, markers, text properties, overlays, syntax tables, Emacs regular
  expressions, keymaps, processes, windows) plus GNU Emacs's Lisp library, all GPL.
  Alternatives weighed: copying code (makes edom GPL, against decision 0002, and brings
  Emacs's architecture with it); running a headless Emacs beside edom as a bridge for
  buffer-based packages (keeps the licences apart, weakens one undo and the capability
  grants, and adds a run-time dependency on GNU Emacs).
- **Decision (the owner: "Study it for packages but keep our plan for core
  architecture"):** edom's core stays as decided: one tree, one keymap, one undo, one
  capability system, input never blocking, its own Lisp. No code is taken from neomacs or
  GNU Emacs, and no Emacs runs beside edom. neomacs, GNU Emacs and the packages' own
  sources are studied as references for behaviour: what a package does, which keys and
  buffers it has, which primitives it relies on. edom's versions are written from that, as
  the evil add-ons (EV-0012 to EV-0016), dired and the porcelains were.
- **Consequence:** each package the owner uses is either ported natively or, where its
  primitive surface is small, a candidate for running on edom's own Elisp front end later.
  Which is which is decided per package from a study of what it needs (`docs/notes/package-survey.md`).

## 0019 A dark theme, following macOS's appearance by default

- **Date:** 2026-11-15
- **Context:** The owner asked for a dark theme. In Emacs he loads `ef-rosa` and rotates
  through ef-themes (`ef-cherie`, `ef-trio-dark`, `ef-winter`, ... and light ones), so he
  switches between light and dark. The engine had one theme (`Theme::default`, black on
  white) and a `Renderer::set_theme` nothing called; faces already picked dark shades from
  the background's luma.
- **Decision:** `Theme::dark()` (engine/src/view.rs) is our own palette in ef-rosa's feel: a
  rose-tinted near black (`#1c1417`), pale pink text (`#eddde0`), a rose cursor (`#f08cae`),
  pinks, lilacs, sage green, teal and amber for the syntax faces, and a dark 16-colour
  terminal palette (`dark_terminal_colors`). Every colour text is drawn in, on every
  background it is drawn on (buffer, selection, cursor, echo area, mode lines, popup,
  Agda's problem backgrounds, plain pages, terminal colours but black), is at least WCAG
  AA's 4.5:1; a test computes all of them. On a dark theme "dim" text is three quarters of
  the way to the text rather than half way, which would fall under 4.5:1; the light theme
  is unchanged.
- **Switching:** the core holds the choice (`light`, `dark`, `auto`; `Editor::theme_choice`)
  and what the front end says of the system (`set_system_appearance`); `Editor::appearance`
  is what is drawn. `auto` is the default and follows macOS (winit's `Window::theme` at start
  and `ThemeChanged`). `load-theme` (with a name, or read with completion) and
  `toggle-theme` change it; an init file says `(run-command "load-theme" "dark")`. The
  session keeps a choice other than `auto`. The engine sets the renderer's theme when the
  appearance changes, and the terminals' colours follow the theme, so programs that ask
  for the background (OSC 11) are told a dark one.
- **Web pages:** the shell gives its window the chosen appearance (`Window::set_theme`, i.e.
  `NSWindow.appearance`; none of its own for `auto`), and the web views, subviews of the
  window, follow it, so pages see `prefers-color-scheme` as the editor's theme. No new
  `unsafe`: winit does it. The built-in renderer gives a dark theme's colours to documents
  that bring no stylesheet (the reader's article, plain HTML); a page with its own sheets
  keeps its colours, as a browser keeps a page's colours that does not ask for dark.
- **Alternatives:** porting ef-rosa's values (its palette is GPL, part of Emacs); a theme file
  the user writes (later, if wanted: `Theme` is plain data); darkening every page in the
  built-in renderer (unreadable where a page sets its text colour and not its background).
- **Since:** decision 0033 makes themes files: these two are `edom-light` and `edom-dark`
  among twelve, and `light` and `dark` name the light and dark theme used last.

## 0020 Pages stay on WebKit; no switch to Chromium or Gecko

- **Date:** 2026-11-16
- **Context:** The owner asked whether to move pages to Chromium or Firefox's engine for
  site compatibility, and whether edom could run on Linux. WebKit's `WKWebExtension` had just
  been shown to host a password manager's Safari extension unmodified
  (a probe, kept privately).
- **Decision:** Keep WKWebView on macOS. Keep the `webview/` interface engine-neutral so that
  another back end can be added later (WebKitGTK or WPE for Linux, CEF if Chrome-only sites
  become a real problem, Servo as planned). Note sites that misbehave; a pattern of
  Chrome-only breakage is the evidence to revisit.
- **Alternatives:**
  - Gecko: no supported desktop embedding (GeckoView is Android only).
  - Chromium through CEF: feasible, but its embedded mode supports almost no Chrome
    extensions (losing the password manager route), adds about 250 MB of framework and signed
    helper apps, uses more memory and battery on a Mac, and means rewriting the mirror,
    injected scripts, cookie profiles and jar, permissions, bar, blocker and web tests. Page
    speed is comparable; the cost would be in fitting it into edom.

## 0021 The mode line in the owner's doom-modeline layout

- **Context:** the mode line said the evil state as a word, the buffer, `[+]`, the file's
  full path, the position and a few words on the right. The owner's Emacs uses
  doom-modeline (`workspace-name modals matches process buffer-info vcs remote-host
  buffer-position selection-info` / `misc-info minor-modes input-method buffer-encoding
  major-mode check`), and approved a mock-up of it for edom (the base, plus a progress line
  for long jobs, breadcrumbs, and terminal mode lines).
- **Decision:** every window's mode line (engine/src/modeline.rs, its text computed in
  `view.rs` as `ModeLineText` and compared each frame, styled in `ui.css`) shows, left to
  right: the evil state as a coloured block at the left edge (`N`, `I`, `V`, `VL`: the
  cursor's colour, green, amber); the workspace's name as a pill and the buffer's place
  among those `s-j`/`s-k` step through (`2/5`); a file-type icon drawn as boxes, the name in
  bold, an amber dot for unsaved changes and a small lock for read-only, the directory
  relative to the project (dimmed); a terminal's remote host as a pill; the branch (git,
  read from `HEAD`) or the jj bookmark of `@` or `@-`, else `@`'s change id, with a branch
  glyph; a terminal's running command and the time it has run; the search's matches
  (`/query 3/11`, while point stays on the match); the position, scroll and selection;
  the breadcrumbs from the syntax tree (outer dimmed, innermost bold, eliding from the
  left). At the right end: a long job's text, error and warning counts (hidden at zero),
  the language server's program (`…` starting, `!` stopped), a page's marks, zoom,
  blocker, profile, `envrc`, `CRLF`, a terminal's last nonzero exit, the project, and the
  mode with its icon. A window that is not selected has the same parts, dimmed, with no
  coloured block. A page keeps its browser bar (WV-0028) after the pill and place.
- **Progress line:** the page-load line along the top edge is shared: a page's load, a
  job that says how far it has come (LSP `$/progress` percentage), or a shimmer that moves
  along it for one that cannot say (Agda checking, a helia build or sync). The engine has no
  reduced-motion setting; the shimmer restyles one element every 50 ms while a job runs.
  A running terminal command's time is written once a second while it runs. Both report a
  deadline (`Renderer::mode_line_due`) that `Engine::next_deadline` includes; nothing else
  in the mode line wakes the engine.
- **Nothing on the render path does I/O or runs a program.** The mode line reads what the
  core keeps: the place in the workspace is listed again only after the tree changed;
  diagnostics are counted when published; the search's index is counted when it lands
  (in a text of at most 200,000 characters: counting reads the whole text, which a search
  that finds a match near point does not; a longer one shows the pattern alone);
  breadcrumbs are cached per tree generation and place; the version control head is
  looked up in a table, and a repository not in it is only marked as wanted. The editor's
  thread fills it from `poll_background`: only in a directory the owner trusts (decision on
  trust, SEC-0004), never asking (an untrusted repository shows no branch), git by reading
  `HEAD`, jj by `jj log --ignore-working-copy -r '@ | @-'` through the version control
  jobs. Saving, version control commands, a terminal command ending and trusting a
  directory make it stale.
- **Terminals:** OSC 7's host is kept; a host that is not this machine (`uname -n`, by its
  first label, case ignored; `localhost` is local) is shown as a pill and the directory is
  then written as reported, not with `~`. The command and its start come from OSC 133 `C`
  (its `cmdline_url` when the shell sends one). "Waiting for you" for claude or opencode is
  not shown: the terminal crate reports no bell (libghostty's bell callback would be needed
  in `terminal/src/sys.rs`), and neither program's title is a documented state.
- **Icons** are boxes (rings, bars, dots) positioned in `ui.css`, one cell wide, coloured by
  the kind of language from the syntax faces; no icon font. The painter now clips a box
  whose child starts before it (a flex line packed to its end that overflows), which the
  breadcrumbs need.
- **Alternatives:** an icon font (nerd-icons; share-alike or large); running `git` for the
  branch (a process per repository, and repository configuration can run programs);
  computing the breadcrumbs from imenu's line rules (they need the whole buffer; the tree is
  already there); deciding what fits in code (the pane's width is known only after layout;
  flex shrink factors do it: breadcrumbs first, then the directory, version control, the
  right end's left part).

## 0022 A clickable mode line, a brief row of workspaces, terminals that wait

- **Context:** after 0021 the current workspace was said twice, in each mode line (pill
  and `2/5`) and in the echo line's permanent row. The owner asked for the mode line's
  parts to do something on click, as doom-modeline's segments do; for "waiting for you"
  on terminals running Claude Code or OpenCode; and for narrow splits never to push the
  right end out.
- **The row of workspaces** is no longer always there. It shows at the end of the echo
  line for 1.5 s after the row changes (another workspace current, one made, closed,
  renamed or moved, a terminal of one starting to wait), as tabspaces and persp-mode
  flash theirs; the deadline goes through `Renderer::mode_line_due`, so the engine is
  woken to take it away. The echo line stays: it is the minibuffer. A waiting
  workspace's mark has a dot. A click on a mark runs `workspace-select` with its number.
- **Clicks.** Every part of a mode line is its own element (each crumb and each part of
  the right end a span) and a `ModeLinePart`. `Engine::click_at` hands a click on the
  window's interface to `engine/src/engine/clicks.rs`, after selecting the window under
  it, which runs the part's command through the session (`Session::run_command`), as a
  key would: state → `evil-insert` / `evil-normal-state` (`terminal-insert` /
  `terminal-normal-state`, `web-insert` / `web-normal`); workspace pill →
  `workspace-switch`; place and name → `switch-to-buffer`; directory → `dired-jump`;
  branch → `magit-status` (`jj-log` for jj); waiting → `terminal-insert`; matches →
  `search-next`; position → `goto-line`; a crumb → `breadcrumb-jump` with its number as
  the prefix argument; errors, warnings → `lsp-diagnostics`; language server →
  `lsp-describe-session` (`lsp-restart` once it stopped); `envrc` → `envrc-status`;
  project → `project-switch`; zoom → `web-zoom-reset`; blocker → `blocker-status`;
  profile → `web-switch-profile`; an extension's badge → `web-extension-popup`; mode →
  `describe-mode`; a page's bar → `web-page-info`. A terminal's host, running command,
  exit code, a job's text, a page's history marks and `CRLF` do nothing: what they say
  is all there is. New commands where none existed: `goto-line` (`M-g g`, `M-g M-g`),
  `breadcrumb-jump`, `describe-mode` (`C-h m`), `envrc-status`, `lsp-describe-session`.
  `Engine::pointer_at` gives the part under the pointer the attribute `hover` (a quiet
  background in `ui.css`; the state block is underlined) and the shell shows a pointing
  hand. Nothing is clicked or highlighted while a prompt is open.
- **Waiting.** libghostty-vt's bell and desktop-notification callbacks (OSC 9, OSC 777)
  are wired in `terminal/src/sys.rs` and reach the core as `Update::attention`. A terminal
  waits after a bell while an escape program (the setting
  `terminal-escape-programs`) is in its foreground, or after any desktop
  notification; a bell from a shell (a failed completion) does not count. A key typed
  while it is the current buffer, or input sent to its program, ends it. Its mode line
  shows a `waiting` pill, kept loud in a window that is not selected; the buffer and
  workspace switchers' annotations say `waiting`, and the row's mark has a dot.
  Titles are not read: neither program documents them as a state.
- **Narrow windows.** What fits is decided in code (`engine/src/view/fit.rs`), from the
  window's share of the frame's width in cells (known when the chrome is synced, so the
  first frame is right): parts are measured as `ui.css` lays them out and dropped in
  order (breadcrumbs, which only get what is left, then the directory, version control,
  the project, the rest of the right end, a job's text, the place, the workspace, the
  matches, the host, the running command, the diagnostics, the scroll position, the lock),
  then the name is cut with `…`, and in a window a few cells wide the position, the icon,
  the name and the waiting pill go, leaving the state and the mode. The stylesheet
  still lets the position shrink as a margin for the estimate. The staleness check hashes
  the mode line before fitting.
- **Alternatives:** a dedicated workspace-switcher popup on the pill (the existing
  `workspace-switch` picker lists them and the brief row shows them); keeping the row and
  shrinking it (still a duplicate); flex shrink factors alone (0021's choice: they cannot
  drop a part whole, and fixed parts on the left pushed the mode out); reading terminal
  titles for "waiting" (undocumented, changes between versions).

## 0023 Window borders dragged with the mouse; no title bar

- **Date:** 2026-11-16
- **Context:** the owner asked to drag the size of windows with the mouse on their borders,
  as in Emacs, and to hide the macOS title bar to save vertical space while keeping a normal
  window (movable, resizable, full screen, the window buttons).
- **Decision, borders:**
  - A border is the line between two children of a split as the last frame drew them: the
    divider between windows side by side, the bottom of the upper window's mode line for
    windows one above the other. A press within 3 pixels at scale 1 either side of it
    (plus the divider's own width) takes it; the nearest border wins, so where a split's
    border meets an inner one, each is taken on its own side (`engine/src/border.rs`).
  - The core names a border by the window before it: the border is the *trailing edge*
    of that window along an axis, owned by the innermost split in which something follows
    the window. `move-window-edge WINDOW columns|rows PLACE [MIN]` (millionths of the
    window area) moves it; only the two children of that split on its sides change, each
    keeping its own shares, and no window on either side gets below the minimum (the
    caller's or the core's `MIN_EXTENT`) unless it already was, when it gets no smaller.
    `balance-window-edge WINDOW columns|rows` gives that split's children equal shares
    and leaves the splits inside them alone. Both are ordinary `local` window commands
    (no keys), so a drag is inspectable, refused while a prompt is open, and saved with the
    session as any split's shares are.
  - Each movement of the pointer while a border is held runs `move-window-edge`, so the
    next frame lays the windows out at the new shares: terminals are resized and web views
    moved as on any layout change. The place is snapped so the side before the border has
    whole lines (after its margin and mode line) or whole columns; the minimum is 2 lines
    and the mode line, or 8 columns, plus a pixel of rounding. A movement that asks for the
    same place runs nothing.
  - A whole drag is one step of `winner-undo`: the core does not remember the
    configurations between press and release one by one (`Editor::set_window_drag`).
  - A second press on the same border within 500 ms balances its split instead of starting
    a drag. A press on a border is never a click: it selects no window and places no point;
    a press anywhere else clicks as before.
  - The pointer is a column or row resize pointer over a border and while dragging one
    (`Engine::pointer_at`, winit's `CursorIcon::ColResize` / `RowResize`).
  - A host's report of a window's size is sent even when the core's estimate was right:
    the estimate is taken from whatever window reported last and changes under it
    (`WindowView::sized`). Found by the drag tests.
- **Decision, title bar:** the shell's window has a transparent, hidden title bar and a
  full-size content view (`with_titlebar_transparent`, `with_title_hidden`,
  `with_fullsize_content_view`), and is not moved by dragging its background
  (`with_movable_by_window_background(false)`, so drags select text and move borders).
  The window buttons then float over the top-left corner of the drawing area. Of the
  ways to keep them off the text, the top-left window (always the first window of the
  layout) starts its text 28 points down instead of a margin's width; every other window
  reaches the top. With one window that is what the title bar cost; with windows side by
  side or a split below, the others gain its height. The inset is 0 in full screen, where
  the buttons are not over the content. The empty strip above that window's text is the
  handle to move the window by (a press there calls winit's `drag_window`), and whatever
  AppKit itself does with presses in the title bar's area is left to it. `--titlebar`
  brings the system title bar back. Web views are placed in the same coordinates as the
  drawing area (the content view now covers the whole window), so they start at the
  right height without a change.
- **Not verified by hand:** the app was not run here. Whether AppKit takes presses in
  the top 28 points of the other windows for the title bar (which would keep a click on
  their first line from placing point) is not known; the strip above the top-left window
  is a handle either way. The 28 points are the height of a title bar with no toolbar on
  current macOS, not read from the window.
- **Alternatives:** an inset across the whole top (saves nothing); indenting only the top
  line's first ten columns (the leaf painter lays out lines, not a shape around the
  buttons); hiding the buttons (`with_titlebar_buttons_hidden`; the owner wants them);
  moving them (no winit API, and AppKit puts them back on resize); dragging the whole
  window background (would take every drag in the text); running the command only on
  release with a preview during the drag (the layout would not be the core's while it is
  dragged); a second command per movement for the minimum instead of an argument.

## 0024 Bookmarks; moving buffers between workspaces

- **Date:** 2026-11-16
- **Context:** The owner asked for bookmarks of pages (and, as cheap, of files, as Emacs's
  bookmark.el), and for moving a buffer to another workspace, which his Emacs does with
  tabspaces and two helpers of his own (`my/workspace-move-buffer`,
  `my/switch-buffer-any-workspace`).
- **Decision (bookmarks, `core/src/bookmarks.rs`):**
  - A bookmark is a name and a place: a page (URL kept whole, query and fragment
    included, since the owner chose to keep it; its title; whether it was private) or a
    file (absolute path, line from 1). `bookmark-set` offers the page's title or the file's
    name as the name and replaces a bookmark of the same name; the message shows the URL.
    `bookmark-jump` reads a name with the place as annotation (host and URL, or path and
    line) and previews a file's bookmark at its line; a page is not loaded for a preview.
    A page opens as `browse-url` opens one (in the page jumped from when it is a page of
    the same profile), in the current page's profile, or private if it was bookmarked
    there. `bookmark-delete`, `bookmark-rename`, and the list `*Bookmarks*` (`bookmarks`;
    `RET` opens, `d` deletes, `r` renames, in normal and Emacs states).
  - **Private pages:** setting one asks a yes-or-no question that only a typed key answers
    (owner-only, as SEC-0059's), saying the address will be saved to disk.
  - **The file:** `~/Library/Application Support/edom/bookmarks` (`--bookmark-file`
    elsewhere), s-expressions in the protocol's syntax with a version, written whole after
    every change through the file access's `write_private` (mode 0600, atomic). Loaded at
    start. A run that is measured, scripted or timed keeps bookmarks in memory unless given
    `--bookmark-file`. A file that cannot be read, or is of a newer version, is said and
    left alone: bookmarks of that run are not written over it.
  - **Keys:** `SPC RET` jump, `SPC b m` set, `SPC b M` delete (Doom's), `SPC b L` the list;
    `C-x r m`, `C-x r b`, `C-x r l` (Emacs's); on web pages `b` in normal state jumps
    (Vimium's and qutebrowser's open-a-bookmark key; it was evil's word motion over the
    invisible mirror text) and `s-d` sets (the browser habit), also in insert state.
- **Decision (buffer moves, `core/src/workspace.rs`):** `workspace-move-buffer`
  (`SPC TAB m`) reads a workspace (the others offered; a new name makes one at the end of
  the row) and moves the current buffer's document under it. There it is current and shown
  in the selected window; here a window that showed it shows the next buffer of this
  workspace, or a new `*scratch*`; this workspace stays current. The buffer keeps its undo
  history. `switch-to-buffer-any-workspace` with a prefix argument (`SPC u SPC b B`) brings
  the chosen buffer here instead of going to its workspace. The session follows the tree,
  so the moved buffer is saved in its new workspace, in creation order, as `s-j` and the
  mode line's place (`2/5`) count.
- **Alternatives:** JSON for the file (the session's syntax was already there; serde would
  do it as well); keeping bookmarks in the session (they outlive a session that is not
  restored); stripping queries from bookmarked URLs as the session does (the owner wants
  them shown, not silently changed); moving by copying the buffer (loses its undo history
  and its page view).

## 0025 Bookmarks imported from Zen, Firefox and Emacs; folders, tags and keywords

- **Date:** 2026-11-16
- **Superseded in part:** folders and tags were dropped by decision 0034; keywords stay.
- **Context:** The owner asked for "the rest of the bookmarks for zen and the emacs
  config": his existing bookmarks brought in, and edom's good enough to replace them. What
  his files hold, counted on copies (no contents recorded): Zen's `default` profile is the
  only one with data; its places database has no bookmarks (the five roots only), so his
  Zen "bookmarks" are its pinned tabs: 38 in 4 workspaces, no Essentials, one Zen folder
  (a live folder) holding an empty placeholder tab and one feed item. Zen keeps them in
  `zen-sessions.jsonlz4`; the older `zen_pins` table in `places.sqlite` holds a stale copy
  (20 rows, last changed months ago) and is not read. Emacs: `~/.emacs.d/bookmarks` holds
  2 file bookmarks, one of whose files is gone; no eww bookmarks, no bookmark+. The config
  uses `consult-bookmark` on the same file; `projectile-bookmarks.eld` and `projects` are
  lists of projects, not bookmarks.
- **Decision (`core/src/bookmarks/`):**
  - **Folders, tags, keywords:** a bookmark has a folder (a path of names, shown
    `Toolbar/Work`), tags and, for a page, a keyword. Typing the keyword at `browse-url`,
    with words after it, opens the bookmark's URL with the words in place of `%s` (encoded
    as a query's words) or `%S` (as typed), as Firefox does; a URL with neither opens as it
    is. Keywords are matched without case and kept unique. The file is version 2 (folder,
    tags, keyword added); a version 1 file loads as bookmarks with none, and a build that
    reads only version 1 refuses a version 2 file and leaves it alone (decision 0024).
    `bookmark-set` on an existing name keeps its folder, tags and keyword.
  - **The list:** `*Bookmarks*` is grouped by folder, the bookmarks in no folder first,
    each folder under a heading in the order its first bookmark comes; `S` switches to most
    recent first with the folder at the end of the line (tabulated-list's sort key). Tags
    show as `#tag`, the keyword as `keyword k`; `bookmark-jump`'s annotations say the
    folder, tags and keyword.
  - **Zen and Firefox** (`bookmarks-import-zen`, `bookmarks-import-firefox`, one code
    path): the profiles under `~/Library/Application Support/{zen,Firefox}/Profiles` that
    hold `places.sqlite` (or, for Zen, `zen-sessions.jsonlz4`); one is read at once, several
    are offered in the minibuffer with what each holds; a directory given as the argument
    is read as a profiles directory or as a profile. `places.sqlite` and its `-wal` are
    copied (mode 0600) into a new directory under the system's temporary directory and
    read there by `/usr/bin/sqlite3 -init /dev/null -safe -readonly -json`, one query, by
    its fixed path through the process choke point (principal `bookmarks`), on a worker
    thread; the copy is removed. The `-shm` file is not copied: sqlite3 rebuilds it from
    the log, and a stale one could describe a different log. Folders come from the tree
    under the roots (`Toolbar`, `Menu`, `Other`, `Mobile`, in that order), tags from the
    folders under the tags root, keywords from `moz_keywords` (not those with POST data).
    Separators are ignored; `place:`, `javascript:` and other URLs edom does not open are
    passed over and counted. Zen's pinned tabs go in a folder named after their workspace
    (`Pinned` if it is not known), Essentials in `Essentials`, with Zen's folders under
    those; a pinned tab goes to the URL it was pinned on, under its own label if it was
    renamed. Open tabs, empty placeholder tabs and live folder items are not bookmarks.
  - **Emacs** (`bookmarks-import-emacs`): bookmark.el's file (`~/.emacs.d/bookmarks`, else
    `~/.config/emacs/bookmarks`, or the file given) and eww's `eww-bookmarks` beside it
    (folder `eww`). They are read as data by a small reader of Emacs Lisp's printed syntax
    (strings, symbols, numbers, dotted lists, vectors, `#("..." props)`), nothing
    evaluated. A file bookmark gets the line of its `position`, moved to where its
    `front-context-string` is if the file changed; a file that cannot be read is kept at
    line 1 and counted. eww and w3m bookmarks (`location`, or a URL as `filename`) are
    pages; `dired-bookmark-jump` is a file; other handlers (Info, magit) are passed over and
    named. bookmark+'s `tags` are read.
  - **Asking and merging:** each import says what it found ("36 bookmarks in 4 folders
    from Zen's default profile (passed over: 1 empty tab, 1 live folder item); 0 already
    in edom") and asks yes or no by a question only a typed key answers (owner-only, as a
    private page's): it copies another program's private data into edom's file. Running
    again merges: a page of the same URL, or a file bookmark of the same file and name, is
    updated (folder if the import has one, title, line, keyword, tags joined) and keeps
    its edom name; a new one goes at the end under its own name, or `name<2>` when that is
    taken (bookmark.el's way). Within one import the first of two equal places wins and
    the second's tags join it. Effect class `external`. Nothing of Zen's, Firefox's or
    Emacs's is written; the tests check the fixture profile's bytes after the import.
  - **mozlz4:** decoded by about forty lines of safe Rust (magic, length, one LZ4 block),
    bounded by the length the file states and a limit, instead of a crate.
  - **Export** (`bookmarks-export`): Netscape bookmark HTML, which browsers import:
    folders as nested `<H3>`, tags and keywords as Firefox's `TAGS` and `SHORTCUTURL`, file
    bookmarks as `file:` URLs, private pages left out and counted. Mode 0600; an existing
    file is replaced after a yes.
- **Alternatives:** a SQLite crate (`rusqlite` bundles SQLite's C source: heavy, and
  `unsafe` outside the three glue modules); reading `places.sqlite` in place (locked
  while Zen runs); Firefox's JSON backups in
  `bookmarkbackups/` (also mozlz4, and only as fresh as the last backup); `lz4_flex` for
  mozlz4 (a dependency for forty lines); importing open tabs too (they are a session, not
  bookmarks); a folder per source (`Zen/...`, `Emacs/...`) instead of the source's own
  folders; reading Zen's `zen_pins` table (stale since Zen moved pins to its sessions
  file).
- **Not done:** setting a bookmark's folder, tags or keyword by hand (only imports set
  them); POST keywords; Firefox's bookmark descriptions and icons; Zen's live folder
  feeds; Chrome and Safari.

## 0026 The `*Messages*` buffer

- **Date:** 2026-11-16
- **Context:** The owner wants Emacs's `*Messages*`: what the echo area said, to read again.
  `:w` that seemed not to save (EV-0021) is the kind of thing it answers.
- **Decision (`core/src/messages.rs`):** every message of the echo area is logged:
  `Editor::set_message`, which every place that sets the echo area now goes through (a
  failed command's error, "Wrote ...", "... is undefined", `describe-key`'s answer, what the
  Lisp host reports of a Lisp command that failed). A message said again right after itself
  is counted (`text [3 times]`), as Emacs does. At most 1000 messages are kept
  (`MESSAGE_LOG_MAX`, Emacs's `message-log-max`). The diagnostic shown as point arrives on
  one is not logged (`set_message_unlogged`), as Emacs's eldoc logs nothing.
- **The buffer:** `*Messages*`, made from the log the first time it is asked for
  (`view-echo-area-messages`: `C-h e` as in Emacs, `SPC h e` with evil, which was free in
  edom's `SPC h` map) and kept up to date from then on; point at its end follows new
  messages. It is made late so that a run that never asks has no extra buffer (buffer ids
  and counts stay as they were). It sits directly under the root, in no workspace, so every
  workspace's buffer list offers it, as the owner's tabspaces config includes it in every
  workspace (`tabspaces-include-buffers`). Its text is written as a terminal's is
  (`mirror_replace`): no transaction, nothing to undo, nothing in the log or the undo tree,
  no undo history file (it visits no file). It is read-only. The session does not keep it:
  it is in no workspace, and the log is in memory only.
- **Secrets (P-10, P-11):** nothing is logged while a private page is the current buffer,
  nor while edom handles something a private page's view did (`web_event`,
  `web_navigation`, run through `Editor::for_page`), whatever buffer is current then. In
  every logged message an `http:` or `https:` URL loses its query and fragment, as the
  session keeps pages' URLs: magic links, OAuth codes and search terms live there. The
  field-edit refusals for password, one-time code and card fields carry no value (checked);
  the values of a page's fields never reach a message.
- **Alternatives:** making the buffer at start (shifts buffer ids and counts that many tests
  and scripts rely on); a buffer per workspace (Emacs has one); logging private pages'
  messages with URLs removed (what else such a message carries, a hint's text or a search,
  is the page's content; leaving them out is simpler to trust).
- **Not done:** Lisp's own `message` has no echo-area operation in protocol version 4; when
  it gets one, it goes through `set_message` and is logged.

## 0027 The owner's keys, compared and ported

- **Date:** 2026-11-16
- **Context:** The owner asked for every key binding of his Emacs configuration
  (`~/.emacs.d/`) to be compared with edom's, and for what is missing to be
  ported where edom has the command or the command is small.
- **Decision:**
  - `docs/notes/owner-keys.md` is the comparison: one row per key with the context it is looked up in,
    the owner's command, edom's, and a status (`have`, `ported`, `different`, `conflict`,
    `in progress`, `needs a feature`, `n/a`), then the edom keys that shadow his habits and
    what the missing features would cost. `core/tests/owner_keys.rs` parses the tables and
    checks every row edom has with `describe-key` in that row's context, so the document
    cannot drift from the keymaps without a test failing. The which-key group names are
    checked against the configuration's `:which-key` strings.
  - Keys that no module binds go in `core/src/owner_keys.rs` (global keys at the end of
    `Editor::new`, leader and motion keys at the end of evil's install); keys of a mode's
    layer go with that mode (vc, terminal, minibuffer).
  - New commands, each a few lines over existing primitives: `rename-buffer`,
    `kill-other-buffers-in-workspace` (the current workspace's own buffers; buffers of no
    workspace stay, as `tabspaces-include-buffers` do), `kill-other-buffers`, both asking
    once about unsaved files, `describe-char` (what-cursor-position's line), five commands
    that visit the configuration's files under `~/dotfiles`, `yank-from-kill-ring` (M-y,
    consult-yank-pop; a password manager's copies are not offered, SEC-0051),
    `section-cycle-global` (S-TAB), the vertico-directory `DEL` and `M-DEL` of file prompts,
    and `ignore`.
  - **Where the configuration and edom disagreed, the configuration won**, and the rows say
    so: `s-q` does nothing (ui.el), so it no longer quits (WS-0009); `C-x C-c` quits, so a
    quit key remains with evil off. `M-s d` is consult-find there, so it is
    `project-find-file` here; `search-directory` keeps `SPC s d`. `DEL` after a directory in a
    file prompt goes up to the parent. `C-n` and `C-p` in normal and visual state are evil's
    line motions, which a mode's own `C-n` (sections, prompts) overrides, as my/next-thing
    does.
  - Not changed: `A` in the jj log stays new-after although the configuration has
    agent-review there, since edom has no agent-review; `<f5>` on pages stays reload.
  - Things that need a real feature were not built; `docs/notes/owner-keys.md` lists them with
    estimates for the owner to choose from.
- **Alternatives:** a hand-written key list in the test (two copies to keep in step); one
  row per key of every package's default map (evil-collection binds hundreds; the rows are
  the ones edom has or the owner's configuration names); keeping `s-q` as quit because the
  configuration's reason (a daemon) does not apply to edom (the instruction was to follow the
  configuration; one line to undo).

## 0030 Spell checking as jinx does it, with the system's checker

- **Date:** 2026-11-16
- **Context:** the owner's `packages.el` turns on `global-jinx-mode` at startup with
  `jinx-languages` `en_US` (enchant, which is AppleSpell on macOS), remaps `ispell-word`
  (evil's `z =`) to `jinx-correct`, and his keybinds.el has `SPC c t s` for `jinx-mode`.
  jinx checks only what windows show, and in code only comments and strings.
- **Decision:**
  - **The checker** is the system's: NSSpellChecker, behind a safe API in
    `webview/src/mac.rs` (`edom_webview::spell::{misspelled, suggestions, languages,
    resolve_language}`), the one file of that crate allowed `unsafe`. The core sees it
    through a trait, `SpellChecker` (`core/src/spell.rs`), so tests give a fake and nothing
    in the core needs AppKit; the shell gives the system's (`shell/src/spell.rs`), except
    in runs that are measured or scripted. `en_US` is resolved to a language the system has
    (`en` on this Mac). Words go to the checker in one batch, joined by spaces, and each
    misspelling it reports is mapped back to its word.
  - **Off the input thread:** `poll_background` finds the words of the lines windows show
    (in every buffer in jinx-mode), underlines those already judged, and sends the others
    to a thread of their own (`edom-spell`), one batch at a time; the underlines are drawn
    when the answer arrives. Verdicts are remembered for the session (cleared when the
    checker or the language changes), so scrolling back or retyping a word asks nothing.
    NSSpellChecker's checking and guessing methods may be used from a secondary thread (the
    ignored test calls them from one). `z =` and `]s` need an answer at once and ask on the
    editor's thread, for the words not judged yet.
  - **Which words:** words are letters, digits and apostrophes, apostrophes around them
    trimmed; left out are words with digits, words in capitals, URLs and e-mail addresses
    (jinx-exclude-regexps), and the word point is at the end of while typing (insert state,
    or evil off), so a word is not underlined half typed. In code (every language but
    Markdown, Typst and LaTeX) only text the highlighting calls a comment or a string, and
    camelCase words part by part (jinx-camel-modes); in Markdown, Typst and LaTeX
    everything but code, links, math and commands (jinx-exclude-faces), with Markdown's
    inline code found by its backticks, since the highlighting has no inline grammar.
    Buffers without a language: all of it.
  - **Which buffers:** `global-jinx-mode` is on by default; it turns jinx-mode on in buffers
    of files that are not read-only and in `*scratch*` (jinx's text, programming and
    configuration modes, not read-only ones). `jinx-mode` toggles it in one buffer.
  - **Underlines:** ranges of owner `jinx`, face `jinx-misspelled`, drawn as a wave in the
    diagnostics' warning colour (jinx's face is a wave too).
  - **`jinx-correct`** (`z =`, and `M-$` as jinx's): the misspelled word at point, else the
    nearest one the window shows (jinx-correct-nearest), and a prompt: the checker's
    suggestions, words accepted this session within three edits, `@word` (accept for good:
    edom's word list), `+word` (accept for the session), and the word itself ("skip", which
    leaves it). Typed text that is no candidate replaces the word. The replacement is one
    undo step.
  - **The word list** is edom's own: one word a line in `spell-words` beside the session file
    in Application Support, mode 0600, read at start. NSSpellChecker's `learnWord:` would
    write the owner's system dictionary, which edom must not touch. A capitalised word is
    accepted when its lower case is listed, as jinx does.
  - **`]s` and `[s`** (`jinx-next`, `jinx-previous`): to the start of the next or previous
    misspelled word in all of the buffer, round at the ends. Evil binds them to flyspell's
    commands, which do nothing under jinx in the owner's Emacs; here they work.
- **Not done:** jinx's quick-select digits in the prompt, `jinx-correct-all` (`C-u z =`),
  file- and directory-local words (`jinx-local-words`), several languages at once, a mode
  line lighter; grammar.
- **Alternatives:** hunspell or enchant through the process layer (a program per check, a
  dictionary to install, and AppleSpell's dictionaries are what the owner's jinx uses); the
  asynchronous `requestCheckingOfString:` (its completion handler comes on a queue of
  AppKit's; a thread of ours is simpler); checking the whole buffer (jinx does not; long
  files would cost a batch per edit).
- **Tests:** `core/src/spell.rs` (which words, on samples of text, Rust, Markdown and
  LaTeX), `core/tests/spell.rs` (a fake checker: underlines from a thread named
  `edom-spell`, only the visible lines asked about, comments and strings in code, the toggle
  and the default, `z =` replacing and undone, `@word` written to a 0600 file and read
  back, `+word`, `]s`/`[s` round the ends, no checker), `engine/src/leaf.rs` (the wave), and
  `the_system_checker_finds_misspellings_and_guesses` in `webview/src/mac.rs` (ignored:
  NSSpellChecker for real, from a test thread).

## 0031 Bookmarks edited by hand in their list

- **Date:** 2026-11-16
- **Superseded in part:** the list is flat and `S` is gone (decision 0034); moving a
  bookmark is within the whole list, not its folder.
- **Context:** The owner asked for bookmarks he can change after setting them: renamed,
  sent elsewhere, reordered, deleted, and edited as text the way wdired edits a directory.
  He then said he does not need annotations, tags or folders, and that his bookmarks are
  public sites and the services of
  a home server, on the LAN or over Tailscale: plain http, IP addresses with ports, single
  labels, `*.local`, `*.ts.net`.
- **Decision (`core/src/bookmarks/edit.rs`):**
  - **One at a time, in `*Bookmarks*`:** `d` flags the bookmark on the line (`D` at the
    start of its line) and goes to the next, `u` takes the flag off, `x` deletes the flagged
    ones, as bookmark-bmenu does (Emacs's default asks nothing; edom neither). `e` (and `R`,
    bookmark-bmenu's relocate) reads where it goes: an http, https or file URL, kept as
    typed; a host without a scheme (`nas.local:5000`, `10.0.0.2/grafana`) gets `http://`
    when it is an IP address, `localhost`, a single label, or under `.local`, `.lan`,
    `.home.arpa` or `.ts.net`, `https://` otherwise; or a file's absolute path with `:line`.
    Other schemes (`javascript:`, `ftp:`) are refused. `k` (`K` in evil's normal state, where
    `k` is up) sets or clears a page's keyword, one word, unique without case. `C-k`/`C-j`
    in normal state, `M-<up>`/`M-<down>` in both, `M-p`/`M-n` with evil off, move it within
    its folder; the order is the file's (so `S`'s "most recent first" is the file's order).
    `RET` opens it, `o` in another window, `w` puts the URL (a file's path) on the kill ring.
    `r` renames, as before. `n`/`p` move by lines with evil off.
  - **As text:** `C-x C-q` (or `i` in normal state, which starts in insert state) turns the
    list into a line per bookmark, `name | URL or file:line`, an ordinary writable buffer
    with undo. `C-c C-c` (or `C-x C-q` again) checks every line first and changes nothing if
    one is wrong, saying which line and why (a missing `|`, an empty or repeated name, a URL
    that is not http, https or file, a relative path, a line added or removed); the edits
    stay for fixing. `C-c C-k` (or `C-c ESC`) drops them. A line stands for the bookmark that
    was on it, so lines are not added, removed or moved here. A page sent to a file loses
    its keyword. The list's undo history is dropped on the way in and out, since the
    editor, not a transaction, writes the list.
  - **Layers:** `bookmarks` (both states), `bookmarks/normal`, `bookmarks/emacs`, and
    `bookmarks-edit` while editing, when the others are off.
  - Folders and tags stay as imports set them, shown and kept in the file; nothing edits
    them, and the file format is unchanged (version 2). `bookmark-set` reads the name only,
    as before; `bookmark-jump` opens a URL as it is kept, so the HTTPS-first rules (SEC-0054)
    apply to it as to any typed http URL: hosts with a port, IP addresses, single labels and
    `.local` are not upgraded.
- **Alternatives:** wdired's way of editing the list as shown (its columns are padded and
  grouped by folder, which cannot be read back without ambiguity); ids hidden in text
  properties to let lines move (more machinery than the owner's few dozen bookmarks need);
  `https://` for every host typed without a scheme, as `browse-url` does (wrong for most
  home-server services).
- **Not done (the owner does not want them):** annotations, editing folders and tags,
  folder and tag filters in `bookmark-jump`, folder and tag questions in `bookmark-set`.

## 0032 Fonts: JuliaMono by default, set-font, text scaling, italic and bold faces

- **Date:** 2026-11-17
- **Context:** The owner's Emacs draws in JuliaMono at height 140 (14 pt) with
  `modus-themes-mixed-fonts` and `modus-themes-italic-constructs` on. edom drew in a fixed
  Menlo stack at 14 px with no italic or bold in buffer text, and had no way to change the
  font or its size.
- **Decision (`core/src/font.rs`, `engine/src/text.rs`):**
  - **The setting** is the core's: a family (none: the engine's list), a size in points, a
    weight and `line-spacing` in pixels. The session keeps it (`(font (family ...) (size
    tenths) (weight n) (line-spacing n))`, left out when it is the default). Commands:
    `set-font` (family, then size and weight; without arguments, completion over the
    monospaced families installed), `set-font-size`, `set-font-weight` (100 to 900 or a
    name), `set-line-spacing`. From an init file: `(run-command "set-font" "JuliaMono" 14)`.
  - **The default** is the stack `JuliaMono, Menlo, "SF Mono", Monaco, ...`: JuliaMono when
    it is installed (it is in `~/Library/Fonts`; it is OFL and not in the repository), else
    Menlo. A family the owner chooses goes first, the stack after it for what it lacks. The
    font reaches the window as a stylesheet over `window` (`font-family`, `font-weight`),
    which the leaf painter reads back as it read the built-in sheet's family. *Revised
    2026-11-28:* the stack starts at Menlo (`Menlo, "SF Mono", Monaco, ...`); JuliaMono was
    one person's choice, and an init file names it (`(setopt font "JuliaMono")`).
  - **Finding the families:** `petra::monospace_families()` shapes `iiii`, `MMMM` and
    `WWWW` in every installed family and keeps those with one advance (a family without
    Latin letters falls back and is left out). It reads every family's face, so the shell
    runs it on a thread of its own five seconds after start and hands the list to the
    editor; runs that are measured or scripted do not.
  - **Text scaling** in steps of 1.2, as Emacs's `text-scale-adjust`: per buffer with
    `C-x C-=` (`C-x C-+`), `C-x C--`, `C-x C-0`, in every window that shows the buffer;
    for the frame with `s-=` (`s-+`), `s--`, `s-0`, which scales everything: the cell grid,
    terminals' cells (their ptys are told the new size), mode lines, the minibuffer,
    which-key and popups. On a page `s-=`, `s--` and `s-0` stay the page's zoom keys (page
    layers win). A buffer's scale is drawn with a zoom of the leaf's text
    (`Text::set_zoom`): each zoom has its own metrics and line cache (six kept), the
    window's lines and columns are counted with them and told to the core, so wrapping,
    scrolling, the cursor and clicks follow; the chrome keeps the frame's cell. A
    buffer's scale applies to buffers of lines; pages and terminals in its window take the
    frame's.
  - **Italic and bold:** a theme says which syntax faces are italic or bold
    (decision 0033), and with `italic-constructs` (on by default, as the owner's
    `modus-themes-italic-constructs`; `toggle-italic-constructs`) comments, docstrings and
    keywords are italic too. A line with such spans is shaped once more with the spans in
    the family's italic and bold faces (bold is the weight plus 300); its plain layout stays
    the one carets and clicks are measured on, since a monospaced family's italic and bold
    keep its advance (tested for JuliaMono and Menlo).
  - **Symbols:** parley falls back per character. JuliaMono has Agda's and Unicode's usual
    mathematical symbols (`∀ℕ→≡⊔λ⊢∘ℓ𝓁⟨⟩≤∷`, tested: every one gets a glyph). A fallback glyph
    wider than a cell is laid out at its own advance, so the rest of that line shifts; the
    grid is not forced.
  - **Clicks** land on the character whose cell is under the pointer, not the nearest
    boundary (a click on a character's right half was the next character, which a font
    with a fractional advance such as JuliaMono's showed).
- **Mixed fonts (`modus-themes-mixed-fonts`): not built.** Buffer text is laid out in cells
  throughout: the core wraps `visual-line-mode` lines by counting characters against the
  window's columns, evil's motions and the region count columns, and the leaf maps points
  to offsets per line in a monospaced grid. A variable-pitch face for prose would need the
  core to wrap by measured width, which only the engine can measure, so every edit of a
  prose line would wait on a round trip for row breaks, and code spans and tables in the
  same buffer would need per-span fonts with mixed metrics in one row. That is a layout
  change, not a theme option; until the owner wants prose in a proportional face enough to
  pay for it, prose stays monospaced (JuliaMono reads well as prose).
- **Not done:** Emacs's repeat map after `C-x C-=` (pressing `=` again); per-face sizes
  (headings larger) for the same cell reason.
- **Alternatives:** shaping every line in the italic and bold faces always (a second shape
  per line on every theme, even where nothing is italic); sizing the whole window per
  buffer (the chrome would change size with the buffer shown); font enumeration through
  CoreText in `webview/src/mac.rs` (new `unsafe` for what parley's collection already
  lists).

## 0033 Themes as data: twelve built in, a picker with preview, and themes that style more than colours

- **Date:** 2026-11-17
- **Context:** The owner asked first for a theme rotation like his Emacs's (ef-themes with
  `<f5>` to rotate, `C-<f5>` to select, `M-<f5>` for a random one), then: "We're not in
  emacs so we can recreate whatever we want as theming. Make 10 new themes from scratch and
  give me commands/keybinds to cycle through them." edom had two themes in Rust code
  (decision 0019) and a light/dark/auto choice. ef-themes and modus-themes are GPL: none of
  their values, names or code is used.
- **Decision (`core/src/theme/`, `engine/src/view.rs`, `engine/src/ui.css`):**
  - **A theme is a file** of s-expressions (`core/src/theme/spec.rs` documents it): a
    name, `(kind dark)` or `(kind light)`, a one-line `doc`, `colors` (36 named colours:
    background, text, cursor, selection, echo area, mode lines active and inactive with
    their text, dim, popup, the workspace pill, the evil states' blocks and their text,
    warning, error, success (since SEC-0012), amber, link, diff added/removed/changed, version-control heading and
    bookmark, spell underline, info, search match, visual-fill-column margin, divider,
    popup border, which-key's keys), `faces` (each of the 20 syntax faces: a colour,
    `italic`, `bold`), `terminal` (sixteen colours), `cursor-glow`, `spell-underline`
    (`wave`, `line`, `dots`) and `css`, rules over the window's elements. Only background,
    text and cursor are required; the rest are made from them as `edom-light` and
    `edom-dark` make theirs, so a small file is a whole theme. `;` starts a comment. A file
    that does not read is refused with where and why; one that reads with text under 4.5:1
    is loaded and said, both in the echo area and `*Messages*`.
  - **Built in:** twelve files compiled in, read once. The owner's are read from
    `~/Library/Application Support/edom/themes/*.theme` (read only; `theme-reload`); one
    with a built-in's name replaces it.
  - **The faces** grew to 20: keyword, string, comment, type, function, constant, number,
    operator, punctuation, variable.builtin, attribute, heading, and now builtin (built-in
    functions and macros), escape, link, raw (code in markup), emphasis, strong,
    docstring and property, from the captures tree-sitter's queries already name. Heading
    levels are not told apart: the Markdown query edom uses captures headings without their
    level.
  - **Drawing:** the palette becomes one custom property per colour on `:root`
    (`--mode-line-background`, `--match`, ...), and the theme's `css` follows it in the
    author sheet, so a theme can reshape the window: the mode line's height, edges, margin
    and corners, the state block's shape, panels' borders and shadows, dividers. The style
    crate now reads `box-shadow` (the first outer shadow), painted as one blurred rounded
    rectangle; the cursor's glow is the same primitive. visual-fill-column's margins take
    the theme's margin colour. Terminals take the theme's sixteen colours and its
    background (the owner's Emacs makes a terminal's background the frame's). Agda's
    goal and problem backgrounds are tinted from the theme's background as far towards
    their hue as keeps the text at 4.5:1. Pages without a stylesheet take the theme's text,
    background and link colours unless the background is white.
  - **Contrast:** `ThemeSpec::text_pairs` lists every text colour on every background it is
    drawn on (about eighty pairs a theme, terminal colours included); a core test holds every
    built-in theme at 4.5:1 or more (`beacon` at 7:1), and an engine test checks the same as
    the renderer has it, with what it makes itself. Fixing this for the first two themes
    changed a few of their colours: `edom-light`'s mode lines are lighter (`#d4d4d4`,
    `#e4e4e4`), its dim text darker (`#5c5c5c`), its visual-state block browner
    (`#7f4a00`), its comment face a shade darker and its bright terminal colours deeper;
    `edom-dark`'s dim mode-line text lighter.
  - **Choosing:** the core holds the theme by name, or `auto`, which follows the system's
    appearance with the light and the dark theme used last (choosing a theme makes it the
    one of its kind; `set-auto-themes` sets both). `load-theme` reads a name with live
    preview: moving through the candidates draws each, `RET` keeps it, `C-g` puts the old
    one back; `light` and `dark` still name the last-used of each kind, so init files and
    sessions of decision 0019 keep working. `theme-next` and `theme-previous` go through the
    cycle (`set-theme-cycle`; by default the ten new themes, dark first), `theme-random`
    picks another of it. The session keeps the theme and the light and dark ones used last.
    The window, and so its web views (`prefers-color-scheme`), gets the theme's appearance
    as before.
  - **Keys:** `<f5>` theme-next, `S-<f5>` theme-previous, `C-<f5>` load-theme, `M-<f5>`
    theme-random (on a page `<f5>` stays reload); `SPC h t` load-theme, `SPC c t n`
    theme-next and `SPC c t p` theme-previous, which work on pages too. `toggle-theme`
    stays, unbound.
- **The ten** (`core/src/theme/builtin/`; each file's comment says its intent at more
  length):
  - `ember` (dark): coals in a grate, warm charcoal with firelight orange, straw gold and
    sage; the cursor glows; an orange edge along the selected mode line's top.
  - `abyss` (dark): the deep sea at night, blue-black with bioluminescent cyan, coral and
    violet; the cursor glows; rounded state block, panels with a soft shadow.
  - `graphite` (dark): a pencil drawing with one highlighter, near-monochrome greys with
    bold white keywords and a single acid lime; square edges, a rule under the mode line.
  - `orchid` (dark): plum velvet, violet with magenta, mint and apricot; the mode line
    floats as a rounded bar with a pill for the state.
  - `nightshift` (dark, low light): for two in the morning, almost black, no blue, embers
    and old brass; contrast at AA and no more; quiet weights.
  - `paper` (light): ink on warm paper, blue-black ink, oxblood and sepia; the mode line is
    a ruled line, margins are a page's edge, misspellings get a proofreader's line.
  - `meadow` (light): a field in May, green-tinted white, leaf green, berry and cornflower;
    soft pills.
  - `porcelain` (light): blue-and-white china, cool white with cobalt and one warm clay;
    thin edges, a faint shadow over the which-key panel, dotted misspellings.
  - `sandstone` (light): desert rock at noon, sand, terracotta, olive and an oasis teal;
    a heavy band under the mode line, wide state blocks.
  - `beacon` (light, high contrast): black on white, every text colour at 7:1 or more,
    thick black rules round the mode line and panels.
  `edom-light` and `edom-dark` stay as the defaults of `auto` until another light or dark
  theme is chosen.
- **Not done:** gradients (`background-image`; the style crate does not read it, and a
  theme's look did not need it); search-match highlighting in buffers (edom does not draw
  matches yet; the palette has the colour for when it does); dired, magit and jj have no
  faces beyond the diff and version-control ones the themes colour.
- **Alternatives:** TOML (a new dependency, where the wire syntax and its parser are there);
  hue rotations of one palette (rejected by the owner's brief: each palette is designed);
  letting a theme set any CSS without a palette (colours would not be checkable for
  contrast).
- **Revised by** 0035: the keys above are the owner's configuration, not edom's defaults;
  edom binds none of the theme commands. 0149: a tint keeps its text at 4.6:1, not 4.5.

## 0034 Bookmarks are one flat list: no folders, no tags

- **Date:** 2026-11-17
- **Context:** The owner said he does not need bookmark folders or tags (decision 0031
  already left them uneditable). Keeping them meant group headings in `*Bookmarks*`, a sort
  toggle, reordering within a folder, and folder and tag handling in every import and the
  export. Supersedes the folder and tag parts of decisions 0025 and 0031; keywords stay.
- **Decision (`core/src/bookmarks/`):**
  - A bookmark is a name, a place and, for a page, a keyword. `*Bookmarks*` is one line per
    bookmark in the file's order (most recently set first, imports after, unless
    reordered), with no headings. `C-k`/`C-j`, `M-<up>`/`M-<down>` and `M-p`/`M-n` move a
    bookmark up or down the whole list, stopping at either end. `S` and
    `bookmark-list-toggle-order` are gone: with no groups, "most recent first" and the
    saved order are the same list. `bookmark-jump`'s annotations show the place and the
    keyword.
  - **The file** is version 3, without `folder` or `tags`. Versions 1 and 2 still load; a
    version 2 file's folders and tags are passed over, and the file is rewritten as version
    3 the next time the bookmarks change. Loading writes nothing.
  - **Imports** give flat bookmarks in the order of their source: Firefox's roots
    (Toolbar, Menu, Other, Mobile) and the folders in them, depth first; Zen's places
    database, then its Essentials, then its pinned tabs workspace by workspace in Zen's
    order; bookmark.el's file, then `eww-bookmarks`. No folder name is prefixed to a
    bookmark's name; a name already taken becomes `name<2>`, as before. Firefox's tags
    root is passed over, and bookmark+'s `tags` are not read. Merging takes the title, line
    and keyword. The question no longer counts folders.
  - **Export** is one flat `<DL>` of `<A>` entries, with `SHORTCUTURL` for keywords and no
    `TAGS`.
- **Alternatives:** keeping folders in the file but not showing them (data nothing uses);
  keeping `S` as a toggle between the saved order and an order by name (not asked for);
  prefixing an imported bookmark's name with its folder (`Work/Docs`; long names for few
  clashes).

## 0035 The owner's configuration lives in Lisp, in ~/.edom; edom keeps small defaults

- **Date:** 2026-11-17
- **Context:** The owner's keys (the whole `SPC` leader map of his keybinds.el, Command
  and Option with h/j/k/l, his theme and consult keys) and preferences (Kagi, key repeat,
  direnv, JuliaMono 14) were bound in Rust (decision 0027), so a fresh user got the
  owner's setup and the owner could change it only by changing edom. As in Emacs's
  `~/.emacs.d/`, personalization belongs to the user's own Lisp. The owner versions his
  in `~/dotfiles/edom/`, linked to `~/.edom` by home-manager.
- **Decision:**
  - **Loader** (`core/src/init_file.rs` `find_owner_init`, `shell/src/run.rs`): edom
    loads `~/.edom/init.rkt`, which may `require` sibling files; only if there is none,
    `~/Library/Application Support/edom/init.rkt`. *Messages* says which ("Init:
    ~/.edom/init.rkt (in /Users/.../dotfiles/edom)"). The link is resolved. SEC-0072's
    check applies to every `.rkt` file below the directory (hidden and `compiled`
    directories left out; in the fallback place only the files beside `init.rkt`) and to
    every directory from it up to the home directory: owned by the owner or root, not
    writable by the group or others (a root-owned sticky directory is accepted). One
    failure refuses the whole configuration with the reason; edom runs with its defaults.
    The sealed digest has a line per file (`SHA  PATH`), so a change is said by file name
    ("keys.rkt changed since last start"); the record is
    `Application Support/edom/init.rkt.digest`, not in the versioned directory. The
    runtime gets each checked file's SHA-256 (`--owner-dir`, `--owner-file`) and loads a
    file of that directory only from source and only while it still hashes so; a module
    of the directory may require by path only files of the directory
    (`lisp/runtime/owner.rkt`). The control language's `require` takes sibling `.rkt`
    files only. A run that is measured, scripted or timed loads no init unless
    `--init-home DIR` says where; `--no-init` loads none.
  - **Errors** in the init are said in *Messages* with the file and line ("init failed:
    keys.rkt:4: car: contract violation"); the control language notes each top-level
    form's line for errors Racket gives no location. What ran before the error stays;
    edom's defaults and its own Lisp are intact.
  - **`reload-init`** (`SPC q r` in the owner's keys) restarts the Lisp runtime rather
    than re-running the init in it: the core keeps what each keymap layer held before the
    runtime first changed it and puts that back, removes every Lisp command, then a fresh
    runtime loads edom's Lisp and the init files, checked again. A restart is simpler than
    tracking each binding and command per source file and unloading Racket modules (which
    Racket cannot), and costs about 0.4 s (`tests/integration/tests/owner_config.rs`
    prints it). Programs the runtime started are stopped.
  - **Defaults vs personal.** edom's core keeps evil's and Emacs's standard keys,
    mode-local keys (dired, magit, jj, bookmarks, rebase, terminals' insert pass-through of
    `M-x`, pages), macOS's Command keys (`s-z`, `s-=`, `s-c`/`s-v`/`s-x`, `s-q` quit), and
    a small doom-like leader map: `SPC SPC`, `SPC .`, `SPC ,`, `SPC :`, `SPC x`, `SPC u`,
    `SPC RET`; `SPC b` b d k [ ] l r m M; `SPC f` r s S y; `SPC h` k f m w e t; `SPC w`
    (evil's window map); `SPC p` p f; `SPC s` s p d i; `SPC g g`; `SPC TAB` TAB n d r [ ]
    1-9; `SPC q q`, with the groups named `buffer`, `file`, `git`, `help`, `project`,
    `quit`, `search`, `window`, `workspace`. Everything else that came from the owner's
    configuration moved to his `keys.rkt`; `docs/notes/owner-keys.md` says for every key where it is
    bound.
  - **Defaults changed:** `s-q` quits (the owner's init makes it do nothing); the search
    engine is DuckDuckGo; edom's own key repeat is off (his: 180/20 ms);
    direnv is off (`set-direnv`, his: on); `next-buffer` and `previous-buffer` are on
    Emacs's `C-x <right>` and `C-x <left>`. The font default (JuliaMono when installed,
    else Menlo, decision 0032) and the theme (`auto`) stay.
  - **Lisp API** (`lisp/control/main.rkt`): `(leader KEY COMMAND [LABEL])`,
    `(leader-group KEY LABEL)`, `(define-keys LAYERS KEY COMMAND ...)`,
    `(label-key LAYERS KEY LABEL)` with layers by short name (`global`, `leader`, `motion`,
    `terminal-insert`, `web-insert` ...), commands by bare name; `set-theme`,
    `set-theme-cycle`, `set-font`, `set-key-repeat`, `set-search-engine`, `set-direnv`,
    `message`. A theme an init sets wins over the one the session kept. Protocol 6
    (docs/reference/protocol.md) carries labels, `message`, and native `run-command` from init files
    while they load.
- **Alternatives:** re-running the init in the same runtime with bindings tracked per
  source file (Racket cannot unload a module, so redefinitions would pile up, and a file
  removed from the init would leave its commands); a TOML or s-expression settings file
  (two languages for one configuration); keeping the owner's keys as a built-in "owner"
  profile (still his setup in edom); caching compiled init files (a second place code
  comes from, to check and seal; the init expands in about 0.1 s).
- **Not done:** unbinding a default key from Lisp; compiling the init; `describe-variable`
  of settings.
- **Tested:** `core/tests/init_loader.rs`, `core/tests/grants.rs`
  (`a_change_to_a_required_file_is_said_by_name`), `core/tests/owner_keys.rs`
  (`the_core_rows_hold_without_an_init_file`), `tests/integration/tests/owner_config.rs`,
  `lisp/control/tests/control-test.rkt`, `lisp/runtime/tests/wire-test.rkt`.

## 0036 One edom per user: an instance lock, and a second launch hands over its request

- **Date:** 2026-11-17
- **Context:** Two windows of edom started by the owner (the app opened twice, or the app
  and a build from the checkout) share the session file, the encrypted cookie jars, the
  bookmarks, the grants and the undo histories, and each overwrites what the other wrote.
  The jars are worse than lost: their rollback counter (WV-0024) can make one instance set
  the other's newer jar aside as a rollback. macOS's LaunchServices keeps one copy of a
  bundle running, but not a second bundle, a `cargo run`, or the binary started by hand.
- **Decision (`shell/src/instance.rs`, `core/src/edit_server.rs`):**
  - **The lock.** The owner's real run takes an exclusive `flock` on `instance.lock` in
    `~/Library/Application Support/edom/` (made 0600, its directory 0700) right after its
    arguments are parsed, before the Lisp runtime starts or anything is read or written,
    and holds it until it exits; the lock goes with the process, so a crash leaves nothing
    to clean up. Taking it empties the file; once the editor server listens the holder
    writes the server's socket path there. `std::fs::File::try_lock` is the `flock`: no
    new dependency and no `unsafe`.
  - **A second launch** that cannot take the lock reads the socket path (waiting up to
    10 s for a holder that is still starting, and taking the lock after all if the holder
    ends meanwhile), sends `{"open": {"files": [...], "urls": [...]}}` over the editor
    server's socket (TERM-0025's `edom-edit` socket, the existing seam for other processes
    asking edom to open files) and exits 0 once the running edom has taken it, without
    reading or writing any state. Files are made absolute against the second launch's
    working directory; arguments that start with `http://` or `https://` are URLs. A
    request with neither only asks to come forward. If the running edom never answers, the
    launch exits 1 and says so. The lock file cannot be made or locked (an unwritable
    directory): edom runs without it, with a warning, as before.
  - **The running edom** opens the files as `find-file` does and the URLs as
    `browse-url-new-buffer` does (not while a prompt is open: then it says what was asked
    and leaves it), says "Opened N items for another launch of edom", and
    `Editor::take_raise_request` tells the shell to bring the window forward:
    `NSApplication` `unhide:` and `activateIgnoringOtherApps:` (`edom_webview::
    activate_application`, in the glue module), the window un-minimized and focused. A run
    with `--no-activate` does not take the keyboard for it. The socket only takes absolute
    paths and http(s) URLs; anything else is refused. The socket is the user's own (0700
    directory), as for `edom-edit`, which can already make edom open any file.
  - **Which runs lock.** Only the owner's real run, by default. Runs that are measured,
    scripted or timed (`--bench-keys`, `--script`, `--exit-after-ms`) and runs given
    their own `--session-file` or `--web-dir` (tests, temporary directories) take no lock:
    they keep their state elsewhere, and tests run beside the owner's edom.
    `--instance-lock PATH` takes the lock at PATH in any run, which is how the test of two
    shells works; `EDOM_INSTANCE_LOCK` moves the default lock, for the test that a scripted
    run leaves it alone.
  - **URLs as arguments** open as pages in the first launch too (they were taken for file
    names before), once the window knows whether it has web views.
  - **Found on the way:** a request that reached the editor server before the shell set
    its waker (the server starts in `main`, the waker once the event loop exists) waited
    for some other wake; in a run without Lisp nothing came. Setting the waker now wakes
    the editor at once when a request is waiting.
- **Not done:** macOS's open-URL and open-document Apple events (a URL clicked in another
  application, a file dropped on the Dock icon) are not handled by edom at all yet; when
  they are, they go to the running instance by LaunchServices itself. (Done since:
  WV-0057, which also says what happens to a link that launches the bundle while another
  edom holds the lock.)
- **Alternatives:** a lock in the temporary directory (cleared by the system while edom
  runs; the state it guards is in Application Support); a PID file (stale after a crash,
  and PIDs are reused); a socket of its own for the second launch (one more listener when
  the editor server already takes such requests); letting a second instance run read-only
  (every store would need a read-only mode); `NSRunningApplication` checks by bundle id
  (miss a binary run outside the bundle).
- **Clarified (2026-11-21, `spec/shell/app#R15`):** "before anything is read or written"
  means anything of edom's state. Before the lock the shell installs the panic log's hook
  and its writer thread, prefixes `PATH` from the bundle's `tools-path`, and runs the
  blocker's `--compile-rule-list` subcommand, which the running edom spawns and which must
  not take the lock; none of these reads or writes the session, the marker or the data
  directory.

## 0038 caffeinate: keeping the Mac awake from a command

- **Date:** 2026-11-17
- **Context:** The owner keeps the Mac awake by running `caffeinate` in a terminal of its
  own, and asked for a command that takes a time instead.
- **Decision (`core/src/caffeinate.rs`):**
  - **`caffeinate`** asks "Keep the Mac awake for: " with `30m`, `1h`, `2h`, `4h`, `8h` and
    `until stopped`, and takes a time typed: `90m`, `1h30m`, `1h 30m`, `45s`, a bare number
    of minutes, `17:30` or `until 17:30` (that local time today, or tomorrow if it has
    passed; a change of daylight saving time in between is not allowed for). Once what is
    typed reads as a time the candidates go, so `RET` takes `4` as four minutes and not
    the `4h` it matches. From Lisp or `M-x` the time is the argument, a string as typed or
    a number of minutes. A bad time is refused and nothing runs.
  - **Flags.** `/usr/bin/caffeinate -d -i -w <edom's pid>`, then `-t <seconds>` for a time
    and nothing for `until stopped`. `-d` keeps the display on and `-i` prevents idle
    sleep, which is what a terminal's bare `caffeinate -d` habit wants. With a prefix
    argument the display may sleep: `-i` alone. Not `-s` (it holds only on AC power, and
    `-i` already prevents the idle sleep meant) and not `-m` (disk idle sleep means
    nothing for an SSD). `-w` makes caffeinate end when edom's process
    ends, however that happens.
  - **The grant.** It runs through the process choke point as the core principal
    `caffeinate`, whose list holds the one path `/usr/bin/caffeinate`, compared whole
    (`Grants::allow_core_path`): a `caffeinate` on `PATH` or anywhere else is refused, as
    is any other program. No shell. The working directory is `/` and no project
    environment is applied, so nothing waits for direnv.
  - **Again while one runs** replaces it, without asking: the old one is killed, the new
    one started, and the echo area starts "Replaced the running caffeinate."
  - **`caffeinate-stop`** kills it. **`caffeinate-status`** says the time left, rounded up
    to the minute, and the local time it ends ("The Mac is kept awake 1:23 more, until
    15:40"); with a prefix argument it asks "Stop it?" as well.
  - **Mode line.** While it runs every window's mode line shows `awake 1:23` (`awake` until
    stopped) in the amber colour, after the right end's other parts and before the mode.
    The engine writes the time from its clock and asks for its next frame when the minute
    shown changes, through the mode line's deadline (`View::mode_line_due`); until stopped
    it asks for none. A click runs `caffeinate-status` with a prefix argument: the time
    left and the offer to stop. In a narrow window it goes with the rest of the right end.
  - **The end.** A thread waits for the child. When it ends, after `-t` or killed outside
    edom, the part goes and the echo area says "The Mac may sleep again"; a failure says
    its exit status and the first line of its stderr. The end of one replaced or stopped
    says nothing more.
  - **Quitting stops it.** The shell stops it once the event loop has ended, the editor's
    drop kills it otherwise, and `-w` ends it if edom crashes or is killed. It never
    outlives edom: a Mac kept awake by a process nobody can see is worse than having to
    start it again.
  - **No key** in the core; the owner's keys are in his Lisp config.
- **Alternatives:** asking before replacing (the owner said to replace and say so); IOKit
  power assertions from Rust (`IOPMAssertionCreateWithName`, more `unsafe` and a framework
  for what one system program does); writing the time left every second (a frame a second
  for a minute's resolution); keeping caffeinate running after quitting (an invisible
  assertion).

## 0039 Packages: features outside the core, enabled, disabled and configured by name

- **Date:** 2026-11-17
- **Context:** The owner asked which parts of the core belong in packages of their own
  (magit, jj, envrc, helia and the like), allowing compiled crates, wanting a Lisp API for
  managing and configuring them, and Wasm packages later ("heterogeneity here is nice").
  Every feature lived in `edom-core` as `impl Editor` blocks with their own fields on
  `Editor` and calls from the editor's command loop, file saving, trust and polling: the
  core could not be built, tested or reasoned about without all of them, and none could be
  turned off. (0037 is not used: the number was skipped when 0038 was written.)
- **Decision: what a package is.** A unit the owner enables, disables and configures by
  name, with a manifest known before its code runs. Three kinds, one manifest:
  - **Native** (built now): a Rust crate under `packages/<name>/` (crate `edom-<name>`),
    compiled into edom and listed in `packages/builtin` (`edom-packages`), which the
    sessions (`lisp-host`'s `Session`, so the shell, the integration tests and the bench)
    register with their editor. The core depends on no package; `Editor::new()` has none.
  - **Lisp** (protocol 5's `--package` files, and Elisp libraries loaded unmodified,
    `docs/design/decisions/elisp-lite.md` C-15): the same manifest, its commands defined over the protocol
    as today, its programs and network and files held by SEC-0069/0070's grants. Not
    wired to the registry yet (see the plan). An Elisp library fits as C-15 describes: its
    name is its feature, its commands are what `elisp-package-commands` reports, its
    settings are its user options (C-17), set with `customize-set-variable` when
    `package-set` names it, its grants the guard's; disabling unbinds its commands' keys.
    The host passes it with `--package`, so the registry needs no protocol change for it
    beyond listing.
  - **Wasm** (later): a module plus the same manifest; see the measurements below.
- **The manifest** (`edom_core::package::Manifest`): `name` (also its principal), `version`,
  `summary`, `api` (the package API it was written against, `PACKAGE_API_VERSION`, 1 now;
  a mismatch is listed and not enabled), `enabled_by_default`, and what the capability
  broker needs: `programs` (by file name) and `program_paths` (absolute, compared whole),
  `hosts`, `paths`, and `settings`, each with a name, a type (`Bool`, `Int`, `Str`, `Path`,
  `Choice`), a default and a docstring. Commands, layers and keys are not in the native
  manifest: they are recorded as the package registers them (below), which cannot drift
  from what it really does; a Lisp or Wasm manifest lists them because the owner should see
  them before the code is fetched.
- **The package API** (`core/src/package/`): what a package's code may use is the editor's
  public interface. `NativePackage` has `manifest`, `enable`, optional `disable` and `set`
  (a setting changed, already checked against the manifest). While a package's code runs
  (`enable`, `set`, its hooks) everything it registers is recorded against it:
  `native_in`/`define_command`, `define_layer`, `bind_key`. Hooks (`Editor::add_hook`,
  `Hook`) are the points where the core used to call features by name: after a command,
  background polling, the waker, a buffer removed, a file visited, a save taken over
  (`Save`), a buffer written, after a save, evil installed, trust given or declined, a
  question waiting, a quit held, a buffer's mode-line job, a context layer's focus test, a
  buffer's mode name. Per-package state is one value per type, `set_package_state`,
  `package_state(_mut)`, dropped when the package is disabled. Programs run through
  `Editor::process_access()` as `Principal::Core(<package name>)`, whose list is the
  manifest's programs while it is enabled (`Grants::disallow_core` takes them back); files
  through `Editor::files()`, the network through `Editor::net_access()`; project
  environments are a trait the core asks (`ProjectEnv`, `set_project_env_provider`), so
  direnv is a provider and the process choke point knows no direnv. Text the owner edits
  goes through transactions (`apply_ops`, `edit` with its `Recorder`); buffers a package
  draws itself (lists, readers, logs) may be written raw (`buffer_raw_mut`,
  `note_buffer_text`) as the core's own such buffers are, and keep no undo.
- **Enable, disable, configure.** `register_package` enables a package unless its manifest
  or the owner says otherwise; `package_enable` runs its `enable`, adds its programs, then
  hands it each setting that differs from the default (and, if evil is already installed,
  runs its evil hook); `package_disable` runs its `disable`, then removes its commands, the
  layers it defined, the bindings it made in other layers that still run its command (one
  the owner rebound since is left), its hooks, its state and its programs. Settings are kept
  by package and name whether or not the package is registered or enabled
  (`package_set`), so an init file may set them before or after the package loads; they are
  checked against the manifest when it is known (`"on"`/`"off"` and numbers written as
  strings are read). A package disabled before it is registered stays disabled.
- **Lisp** (`#lang control`, protocol 7): `(package-enable 'envrc)`, `(package-disable
  'helia)`, `(package-set 'helia 'default-root "~/notes")` (native commands run by name, so
  they work from the init file while it loads, as `set-theme` does), and `(packages)` in a
  command (the new `packages` query; an init file has no tree to ask). `M-x list-packages`
  shows `*Packages*`: each package, its version, kind, state, settings with their values,
  programs and how many commands. `M-x package-enable`, `package-disable`, `package-set`.
- **Moved:** `core/src/direnv.rs` to `packages/envrc` (`edom-envrc`; its tests
  `packages/envrc/tests/{envrc,direnv}.rs`) and `core/src/helia/` to `packages/helia`
  (`edom-helia`; `packages/helia/tests/{helia,helia_pdf}.rs`, and the trust test of an
  untrusted notes tree stays in `core/tests/trust.rs`, registering the package). Every
  command name, key, layer, setting command (`set-direnv`, `set-helia-sync-live`) and
  behaviour is unchanged; `set-direnv` is now `(package-set 'envrc 'on ...)` underneath, so
  the setting is kept across disable and enable. The shell sets helia's notes root and
  executable as package settings (`default-root`, `executable`), which the owner's init can
  set again. helia's `impl Editor` blocks became extension traits (`edom_helia::prelude`),
  generated mechanically so the move reviews as renames plus small edits; its state is
  package state instead of a field of `Editor`.
- **Changes a reader would notice:** envrc's principal is `envrc` (it was `direnv`) in
  `list-grants`; protocol version 7 (the `packages` query; compatible with 3 to 6). The
  core's public interface grew by what the two packages use (about fifty items that were
  `pub(crate)`: trust questions, prompts' `owner_only`, `lsp_attach`, the section renderer,
  `Recorder`, file and network access, `remove_command`, `replace_buffer_text` and others).
  That is the package API for now; it is wide because helia was written against the
  core's insides.
- **Not done:** a Lisp or Wasm package in the registry; a check that `packages/*/src` uses
  only a narrow set of core items (today: whatever is `pub`); `describe-key` naming a native
  package ("defined by package helia"); unbinding package keys that `reload-init` reverts
  (a layer kept before Lisp's first change and reverted after a package bound in it loses
  the package's binding until the package is enabled again); `list-packages` as a buffer
  with keys (`e`/`d` to toggle) rather than text.
- **Plan for the rest, in order:**
  1. **Narrow the API** before more moves: a `PackageApi` facade (a struct a package gets,
     wrapping `&mut Editor`) for those fifty items, a source check in `core/tests` that
     package crates use only it, and a version bump when it changes. Risk: helia's
     extension traits call each other with `&mut Editor`; the facade has to be what
     prompts and command handlers receive, which touches `Prompt::call` and `NativeFn`.
  2. **dired** (1150 lines, few hooks: buffer removed, its layer's focus test): small, a
     good test that the facade suffices.
  3. **spell** (1200 lines: the system checker through the shell, a poll hook, faces).
  4. **bookmarks** (6400 lines with the floccus sync): its own buffers and prompts, but the
     web code, history and `s-d` call it; needs a "bookmark this page" hook the web code
     calls. Medium risk.
  5. **LSP** (2700 lines): agda, the mode line, completion popups, `lsp_attach` from envrc
     and trust all call it. Its server table (helia's `helia lsp` is an entry) becomes
     settings. Highest coupling of the list after vc.
  6. **vc** (magit, jj, rebase, blame, menus; 9200 lines): the section renderer and
     transient menus it owns are used by helia's lists, so they stay in the core (or a
     `edom-section` crate) and vc moves as two packages, `magit` and `jj`, over them.
     Highest risk: the mode line's branch, terminals and session restore read vc state.
  7. **TeX/Agda input method** and **Agda** (3000 + 2700 lines) together, as `agda`.
  8. **Lisp packages in the registry**, with the Elisp host: the runtime sends a manifest
     (`define-package`, protocol 8), the core lists, enables and disables them like native
     ones (disable: drop their commands and keys as `reload-init` does for all of Lisp).
  9. **Wasm packages**, below.
- **Wasm: wasmi first, behind a small trait; wasmtime if guests turn out compute-bound.**
  Measured on 2026-11-17 in a throwaway bench (not in the repository, no dependency added;
  M1 Pro, macOS 27.0.1, rustc 1.99.1; median / p99), wasmi 2.0.0 against wasmtime 50.0.2
  with its default features and with only `cranelift`, `runtime`, `std`:

  | | wasmi 2.0 | wasmtime (minimal) | wasmtime (default) |
  |---|---|---|---|
  | compile a 142-byte module | 3.3 / 5.4 µs | 236 / 453 µs | 304 / 543 µs |
  | compile 1000 functions (95 KB) | 0.7 ms (0.3 lazy) | 81 ms | 27 ms (parallel) |
  | load a precompiled module | n/a | 16.5 µs | 18 µs |
  | instantiate (store, linker, instance) | 0.75 µs | 1.8 µs (0.75 pre-linked) | 2.2 µs |
  | host to guest call | 42 / 142 ns | 15 ns | 17 ns |
  | guest to host round trip | 15.8 / 19.6 ns | 2.7 ns | 3.6 ns |
  | binary size added, stripped | 2.35 MB | 8.1 MB | 12.0 MB |
  | crates compiled, clean release build | 16 crates, 17 s | 83, 84 s | 144, 130 s |

  Fuel (wasmi) and epoch interruption (wasmtime) cost nothing measurable on this guest;
  both stopped a runaway guest (wasmtime's epoch after 5 ms of wall clock, from another
  thread; wasmi's fuel after a count of instructions, which has to be calibrated to a time
  budget). A package making a thousand host calls costs about 16 µs in wasmi, far inside
  the 8 ms frame, and runs off the render thread anyway (invariant 5). **Recommendation:**
  wasmi, for its size (a sixth of wasmtime's), its sixteen crates, compilation in
  microseconds with no cache to keep and seal, and its fuel for budgets; wasmtime (with
  epochs) only if measurement shows packages bound by computation in the guest. A Wasm
  package's host functions would be the same package API through a WIT-free, hand-written
  ABI (strings in linear memory). **Adding either needs the owner's approval** (the project brief:
  heavy dependencies); nothing was added.
- **Alternatives:** keeping features in the core behind cargo features (no runtime
  enable/disable, no settings, no place for Lisp or Wasm packages); dynamic libraries
  (`dylib`, an unstable ABI and `unsafe` loading); packages depending on a separate
  `package-api` crate instead of `edom-core` (right in the end, but it means first moving
  `Editor`'s public interface behind traits, which is step 1 above; doing it before the
  moves would have changed every file twice); one trait object per package with `&mut self`
  hooks (a package's state then lives outside the editor and every command handler needs a
  way back to it).
- **Tested:** `core/tests/packages.rs` (register, record, disable takes back commands,
  layers, bindings, hooks, state and programs; a rebinding is left; settings before and
  after, checked; disabled before registered; the management commands, `list-packages` and
  the `packages` query; an old API version), `packages/envrc/tests`, `packages/helia/tests`,
  `lisp/control/tests/control-test.rkt` (the Lisp API), `tests/integration/tests/
  owner_config.rs` (the owner's `keys.rkt` resolves with the packages registered).

## 0040 Evaluating control Lisp from a buffer; describe-variable

- **Date:** 2026-11-18
- **Context:** The owner edits his configuration (`~/.edom`, decision 0035) and wants to
  evaluate forms in the running session instead of `reload-init`, as `eval-region` and
  `eval-buffer` do in Emacs (`SPC ;`, `SPC e r`, `SPC e b`, `SPC b e` in keybinds.el), and
  `SPC h v` to see a variable. keys.md had estimated a protocol message `eval` for the
  first and a query of the Lisp's variables for the second.
- **Decision: native commands that hand text to one Lisp command.** `eval-region`,
  `eval-buffer`, `eval-last-sexp` (`C-x C-e`) and `eval-expression` (`M-:`, a prompt) are
  native (`core/src/eval.rs`, effect `external`): they work out what is selected (evil's
  visual selection, char or line; a block is refused), the sexp that ends at point (after
  the cursor's character in normal state, as evil-mode does; strings, comments, `#\(` and
  `#| |#` read as Racket reads them), the buffer's file and its Lisp. Then the command
  hands the text to the Lisp command `control-eval` (`lisp/init/eval.rkt`) through a new
  editor hook, `then_run_lisp`: the key's outcome becomes that command's invocation, so the
  session sends it to the runtime as if the key had run it. **No protocol change:** the
  invoke's `args` carry what, the text, the file, the buffer's name and the first line.
  One invoke means the invoke budget, the runtime's thread, the background and `cancel`
  as for any Lisp command, and one undo step for whatever the forms edit.
- **How it evaluates.** The text is read with the file (or the buffer's name) and its real
  lines as the source, all of it before anything runs (a read error evaluates nothing),
  with `read-accept-reader` and `read-accept-lang` off; a `#lang control` first line is
  blanked, another `#lang` refused. The forms run one after another at the top level of one
  namespace that has the control language and shares the runtime's module instances, kept
  for the session: `define-command` defines or replaces a command (its source is the file
  and line), `leader`, `define-keys`, `bind-key` bind at once, `set-…` and `package-set`
  run their native commands (the invoke is `external`, so it may), and a `define` stays for
  the next evaluation. What it says: `Evaluated 3 forms of keys.rkt` (with `=> value` when
  the last form has one) for a region or buffer, `=> value` for a sexp or an expression,
  printed as the REPL prints; an error is the command's error, kind `eval-error`, as
  `keys.rkt:12: car: contract violation ...`, the line Racket gives or the form's. Forms
  before the error stay evaluated, as in Emacs.
- **Which Lisp.** A `.rkt` file whose first line is `#lang control`, or a buffer that
  visits no file (`*scratch*`), is control Lisp. **`.el` buffers are refused**, with a
  message that Elisp libraries load as packages (`elisp-package` in init.rkt):
  elisp-lite runs third-party Elisp under its package guard (C-15, SEC-0070), and
  evaluating Elisp unguarded with the owner's rights would mix that world with the
  owner's; the owner's configuration is control Lisp, and decision 0016 rules out general
  Emacs compatibility. Other files, pages, terminals, PDFs and the minibuffer are refused.
- **Trust.** Evaluating is the owner's explicit act on text he sees, so it needs no trust
  of the file's directory (unlike a language server or `.envrc`, which run code a directory
  controls without being asked). Where trust applies:
  - Only the owner asks: each eval command refuses to run for a Lisp command
    (`run-command`; the editor knows by the undo group of the invoke,
    `Editor::running_for_lisp`), and `control-eval` refuses an invoke that serves a
    `run-command` and one without its arguments. So a guarded package (SEC-0070) cannot get
    text evaluated with the owner's rights. The `M-:` prompt is owner-only (Lisp may not
    type into it or accept it).
  - What the text pulls in: `require` loads only files of the owner's configuration
    directory that the host checked and that still hash so (`runtime/owner.rkt`'s guard;
    a resolver wraps the evaluation and refuses any other file before loading it). The
    control language's own `require` already takes only sibling strings. A file already
    loaded is imported as it is, not run again: evaluating `init.rkt` does not rerun
    `keys.rkt`; evaluate `keys.rkt` for that.
  - Whose rights: forms from a file of the owner's directory run as the owner's init
    package (so `describe-key` names it, as for the loaded files, SEC-0071); others as
    edom's own Lisp (`lisp/init/main.rkt`). Both are init packages, with the owner's rights.
  - Macros and agents: the commands are `external`, so the confirmation that section 8 of
    the protocol plans for applies to them.
- **describe-variable** (`C-h v`, `SPC h v` in the core's leader map, next to `SPC h f`):
  native, handing on to the Lisp command `control-describe-variable`, which lists the
  control Lisp's variables and the packages' settings (`envrc/on`, `helia/default-root`,
  from the `packages` query) and reads one with a new native command, `pick-and-run`
  (prompt, command, candidates; it refuses an `external` command, so a prompt Lisp opens is
  never one `RET` from effects outside the tree). A variable is a top-level `(define NAME
  EXPR)`: the control language's module body notes each with its file and line and a
  thunk for its value (so `set!` is seen), and the evaluator notes each it evaluates
  (`runtime/variables.rkt`); function definitions are not variables. The answer goes to
  the echo area and *Messages*, as `describe-command`'s does (there is no help buffer in
  edom yet): `my-width is a variable of the control Lisp, defined at keys.rkt:4 (package
  …). Value: 80`. A setting is described natively (`describe-package-setting`): what it
  takes, its value, its default and the manifest's docstring.
- **Fixed on the way:** the runtime's encoder refused the `packages` query (protocol 7), so
  `(packages)` never worked from Lisp.
- **Alternatives:** a protocol message `eval` from the core to Lisp with a reply carrying
  the value (a new request direction, the core waiting on Lisp outside an invoke, and the
  budget and undo handled again); Lisp commands reading the region and the file through
  new queries (two protocol additions, and the sexp at point would be found in Racket
  over round trips); pushing variables to the core as `define-command` pushes commands
  (values go stale); evaluating `.el` buffers in elisp-lite with the owner's rights.
- **Not done:** docstrings for control variables (the language has none; `(define x v
  "doc")` is a syntax error in Racket, so it could be added); elisp-lite's variables
  (`defvar`/`defcustom` of loaded Elisp packages) in describe-variable; a help buffer; the
  owner's `SPC ;`, `SPC e r`, `SPC e b`, `SPC b e` wait for their lines in his keys.rkt.
- **Tested:** `core/src/eval.rs` (the sexp at a position), `tests/integration/tests/eval.rs`
  (definitions and keys at once, a command replaced, values, errors with lines, one undo
  step, the sexp in normal state, the selection, refused buffers and requires, Lisp
  refused, describe-variable through its prompt, a package's setting),
  `tests/integration/tests/owner_config.rs` (a file of `~/.edom` evaluated: its keys at
  once, `init.rkt` as the init's package), `lisp/init/tests/eval-test.rkt`.
## 0041 The package API is a crate, `edom-api`, and a list of editor methods

- **Revised by** 0090: `Ed`, not a list of methods.

- **Date:** 2026-11-18
- **Context:** Step 1 of decision 0039's plan: before more features leave the core,
  packages should use a narrow, named part of it rather than whatever is `pub`. The plan
  imagined a `PackageApi` struct wrapping `&mut Editor`, handed to command handlers,
  prompts and hooks instead of the editor. That changes the signature of `NativeFn`,
  `Prompt::call`, every `Hook` and every one of helia's extension traits (about 11,000
  lines), for a boundary the compiler would still not hold, since the struct must give
  back `&mut Editor` wherever a core function takes one.
- **Decision:** the facade is a crate, `edom-api` (`packages/api`), which re-exports the
  types, constants and functions packages may name (about forty, grouped as the core
  groups them: `package`, `net`, `process`, `fs`, `evil`, `section`, `syntax`) and lists
  in `EDITOR_METHODS` the public methods of `Editor` they may call (87 of the 777 public
  ones). A package crate depends on `edom-api` and `edom-protocol` and not on `edom-core`
  (its tests may: they drive the whole editor). `packages/api/tests/facade.rs`, part of
  `cargo test --workspace` and so of `just check`, fails when a package's `Cargo.toml`
  depends on `edom-core`, when its `src/` names `edom_core`, when its `src/` calls a public
  `Editor` method (`.name(`, `.name::<`, `Editor::name`) not in the list, and when the
  list names something that is not a public method or is out of order. Names are held by
  the compiler; methods by the test, which reads the core's `impl Editor` blocks for the
  public ones. `packages/builtin` is the list of packages, called by front ends, and may
  use the core. `PACKAGE_API_VERSION` is 2.
- **Limits:** the method check is textual: a package method of its own with the name of
  an editor method passes or fails with it, and a method reached through a function value
  that is not named `Editor::...` is not seen. A call to a listed method is allowed
  whatever it is called on (`text` is `Buffer::text` as often as `Editor::text`).
- **Alternatives:** the wrapping struct (above); a module in `edom-core` re-exporting the
  API with a source check of paths (no compiler help for names); clippy's
  `disallowed-methods` (a deny list, the wrong way round for 777 methods); moving
  `Editor`'s interface behind traits in a crate of its own (the end state 0039 names, still
  to come: the list says which methods such traits must have).

## 0042 Spell checking is the `jinx` package; the checker stays a service of the core

- **Date:** 2026-11-18
- **Context:** Decision 0039's plan, step 2: `core/src/spell.rs` (decision 0030) leaves
  the core.
- **Decision:** `packages/jinx` (crate `edom-jinx`, package `jinx`, enabled by default)
  holds jinx-mode, global-jinx-mode, jinx-correct, jinx-next/previous, jinx-languages,
  the finding of words, the underlines and the word lists; its tests are
  `packages/jinx/tests/jinx.rs` and its unit tests. Command names, keys (`M-$`, and `z =`,
  `]s`, `[s` once evil defines its layers: the `EvilInstalled` hook) and behaviour are
  unchanged. The package is named after the Emacs package, as envrc and magit are. What
  stays in the core: the `SpellChecker` trait and `Editor::set_spell_checker` (the front
  end's service, as the share service and the secrets are; a serial tells the package a
  new checker was given, so it forgets what the old one said), and `SPELL_FACE` and
  `SPELL_OWNER`, which the renderer and the themes draw.
- **Settings:** `language` (`en_US`; `jinx-languages` sets it) and `words-file` (the
  personal word list; the shell sets it beside the session, as before, through
  `package_set`). Both are kept across disable and enable; the list is read again when
  the package is enabled. Disabling it clears its underlines.
- **Changed for tests:** `Buffer::parsed(text, language)` is public, for a package's unit
  tests of code that reads highlighting (it was three `pub(crate)` calls).
- **Alternatives:** the checker as package state (the shell would have to give it again
  after every enable); the trait in the package (the shell, which implements it, would then
  depend on a package).

## 0043 Packages may depend on packages; the language-server client is the `lsp` package

- **Date:** 2026-11-18
- **Context:** Decision 0039's plan, step 5: `core/src/lsp/` leaves the core. The envrc
  package attaches buffers to their servers once their environment is there
  (`lsp_attach`) and asks which servers run under a directory, and helia makes `helia lsp`
  one of the servers (`lsp_servers`, `set_lsp_servers`). The previous pass stopped here
  because one package then calls another, and how is the owner's choice. **The owner
  decided:** a package crate may depend on another package's crate directly.
- **Decision: dependencies.**
  - A package crate's `[dependencies]` may name `edom-api`, `edom-protocol` and the crates of
    other packages under `packages/` (as `edom-envrc` and `edom-helia` name `edom-lsp`), and
    no other crate of the workspace: never `edom-core`, nor `edom-packages`, the lisp host
    or the engine. `packages/api/tests/facade.rs` checks it. A package's own methods
    (the `edom_lsp::Lsp` extension trait) are not `Editor`'s, so the list of editor methods
    does not cover them: what a package offers others is its crate's public interface.
  - The manifest says so at run time: `Manifest::depends`, the names of the packages it
    needs. Each package names exactly the packages whose crates it depends on, and the list
    of packages (`packages/builtin`) registers a package after those it needs; a test there
    checks both against the `Cargo.toml` files.
  - **Enabling a package whose dependency is not enabled is refused**, with
    `helia needs lsp, which is disabled: enable it first (package-enable)` (or "which is
    not installed"). Nothing of it is registered; `list-packages` shows it as `disabled:
    needs lsp`, with a `needs: lsp` line. At startup the same message goes to the echo area.
    A dependency enabled later does not enable the package by itself: the owner enables it.
  - **Disabling a package that enabled packages need is refused**, naming them:
    `lsp is needed by envrc, helia: disable them first (package-disable)`. Not a cascade:
    turning off envrc and helia because the owner asked to turn off lsp would surprise him,
    and a package whose dependency went away would hold calls into a crate whose state is
    gone (its settings, such as helia's server, lost with it).
    `Editor::package_dependents` lists them.
  - `PACKAGE_API_VERSION` is 3 (the editor's `lsp_*` methods left with the client).
- **Decision: the `lsp` package** (`packages/lsp`, crate `edom-lsp`, LSP-0010 in
  `docs/design/decisions/lsp.md`). The client, its transport, its commands, keys and completion
  layer move unchanged, as extension traits (`Lsp`, and its own methods) over the package
  API with its state as package state. Its setting `on` (off by default, as `set_lsp` was;
  `Lsp::set_lsp` sets it, and the shell turns it on) replaces the editor's flag. What the
  core keeps, because more than the client uses it: the popup at point, the edit journal
  (`journal_start`/`take`/`stop`, now public), the picker of places in files
  (`Editor::pick_places`, `FilePlace`), and the places `M-,` goes back to
  (`Editor::remember_jump`, `take_jump_back`), which Agda's go-to-definition pushes too, as
  xref's marker stack is shared in Emacs. The mode line asks through two new hooks,
  `ServerStatus` and `DiagnosticCounts`, so the engine's `lsp_status` and
  `lsp_diagnostic_counts` are now the core's questions to packages, and `LspStatus` is the
  mode line's type. New hooks also for the moments the core used to call the client:
  `AfterBatch` (a Lisp batch outside a command), `FileOpened` (`open_file`), `FileMoved`.
  `lsp-describe-session` moved from the mode line's commands into the package. The
  programs it may run are its manifest's (the default servers') and those it is given.
- **Alternatives:** packages talking through hooks or a service registry in the core
  (every call between packages would need a core type first); one crate per pair of
  packages (`edom-lsp-api`); cascading disable (above); retrying packages whose dependency
  was enabled later (implicit, and an owner who disabled helia on purpose would see it come
  back).

## 0044 Indentation by mode; Typst's rule

- **Date:** 2026-11-18
- **Context:** the owner asked for an indenter for his helia (Typst) notes, on evil's `=`,
  `indent-region` and the indentation a new line gets. edom had none of them.
- **Decision:** `core/src/indent.rs`. A mode may have an indent function, which says how far
  in each line goes; `indent-region` (the selection's lines, else the current line), evil's
  `=` operator (`==`, `=ip`, `=G`, visual `=`) and `RET`, `o` and `O` use it, each one undo
  step with point on its text. A mode without one is left alone (`=` says so). Typst (and so
  `.hel` and `.fx`) is the first:
  - two blanks more than the line that opened the innermost open bracket; brackets opened
    on one line count once together (`#helia.group("x", query-list(` indents its arguments
    two blanks, as the owner writes them); a line starting with a closing bracket goes to
    the line that opened what it closes;
  - only real brackets: in code `(`, `[`, `{`; in markup the content blocks of `#name[...]`
    and `[...]`, never prose parentheses. A content block whose `[` does not end its line
    (a link's text running over lines) does not indent;
  - a line starting inside raw text, a string, a block comment or math is left exactly as
    it is;
  - in markup a list item (`- `, `+ `, `/ `, `1. `) keeps a deeper indentation (a nested
    item); a line continuing an item that is indented at all goes to the item's text, also
    after blank lines (an item's later paragraphs); an unindented one stays (it ends the
    item in Typst, and moving it would change the document);
  - a new line from `RET`/`o` gets the indentation it would have with text on it.
- **Alternatives:** two blanks for every unclosed bracket, however many open on one line:
  changed 72 of the owner's entries where it changes 30, every one a style he does not use;
  tree-sitter-typst's tree: the grammar does not mark list continuations, and the tree lags
  an edit on `RET`.

## 0045 auto-fill in all prose; Typst's `#` is never a fill prefix

- **Date:** 2026-11-18
- **Decision:** `auto-fill-mode` is on in every prose buffer (Markdown, Typst and helia
  entries, text, Org), not only Markdown. The session stores the flag where it differs from
  that, so turning it off in such a buffer is remembered as off. `.hel` and `.fx` get Typst's
  `//` comments (they had none, so filling tried every common comment start, `#` among
  them, and `#link(...)` at a line's start would have become `##link(...)`); a buffer whose
  mode is Typst or Markdown whatever its file's name gets that mode's comments; and such a
  buffer is prose. `fill-paragraph`, `gq` and auto-fill share the rule.

## 0046 Edit-client prose is Markdown with the Agda input method

- **Date:** 2026-11-18
- **Context:** Claude Code's `C-g` writes its prompt to `claude-prompt-<id>.md` in the
  temporary directory (read in its binary, 2.1.322: `OUe(e="claude-prompt", r=".md")`) and
  opens `$EDITOR` on it.
- **Decision:** a file opened for an edit client whose language edom does not know, or is
  Markdown, is put in Markdown with the Agda input method (as `set-input-method agda`) and
  auto-fill on, in that buffer only. `COMMIT_EDITMSG` gets the input method and keeps its
  mode, Markdown since edom gives it none (no auto-fill: git's summary line is better left
  alone). A code file keeps its language and gets no input method.

## 0047 How many rows the lists of suggestions show

- **Date:** 2026-11-18
- **Decision:** a prompt's candidates and the completion popup at point each show at most a
  `RowLimit`: a number of rows or a percentage of the height, the frame's text area for the
  candidates, the popup's window for the popup, and a percentage never gives fewer than
  four rows. **Default 40% for both** (about 20 candidates on a laptop's full-height frame,
  where there were 10). Set with the native commands `set-candidate-rows` and
  `set-popup-rows` (`"40%"` or `20`), which the control Lisp wraps as
  `(set-candidate-rows "40%")` and `(set-popup-rows 20)`, the way `set-font` and the other
  settings reach the core (no protocol change). Scrolling and the scroll bar are as before;
  the candidates still keep their number while a prompt is open. **Changed by 0049:** the
  limit is a maximum; the candidate rows are as many as the matches.
- **Alternatives:** a fixed larger number (does not suit both a laptop and a large display);
  names after vertico (`vertico-count`) and company (`company-tooltip-limit`): edom's
  settings are `set-...` commands.

## 0048 `fill-paragraph` with a region; `fill-region`; `s-f`

- **Date:** 2026-11-18
- **Context:** `M-q` never reaches edom: aerospace's `alt-q` closes the window.
- **Decision:** with a visual selection (characterwise or linewise) `fill-paragraph` fills
  every paragraph the selection touches, whole, as Emacs's does with an active region, and
  leaves visual state, as `gq` does; without one it fills the paragraph at point as before.
  `fill-region` does the former by name. One undo step. edom has no Emacs-style mark, so
  the selection is the region. The owner's keys bind `s-f` (global, so in every evil state
  that does not bind it, visual included) to `fill-paragraph`.

## 0049 Candidate lists: as tall as their matches, flex matching by score, picks first

- **Date:** 2026-11-18
- **Context:** the owner asked for three things of every list of suggestions (the prompt's
  candidates and the popup at point): the limit of 0047 should be a maximum, not a height;
  matching should be fuzzy as fzf's is; and what he picks should come first, as prescient
  and vertico's history sorting do.
- **Height.** The prompt's list reserved the rows of the limit for as long as the prompt
  was open (`engine/src/chrome.rs` took the number of all candidates, or the whole limit
  for a picker, so the text above would not move). Now it has one row per match up to the
  limit: no match takes no row (the prompt line's `*/0` says so), a picker's note takes
  one. The text above moves as the list grows and shrinks, as vertico's does with
  `vertico-resize`. The popup at point already fit its rows.
- **Matching** (`core/src/matching.rs`). Every space-separated component must match, in
  any order, ignoring case, as before (substring, word prefixes, initialism), or *flex*:
  its characters in order anywhere (`fndfl` in `find-file`, `hlnn` in `helia-notes-new`).
  A match has a tier: the candidate is the input, starts with it, matches every component
  in an orderless way, or needs flex. Within a tier a score in the manner of fzf's second
  algorithm (its constants): each character 16, a bonus at the start of the candidate and
  of a word (after a space, `/`, `-`, `_`, `.`, `:` and the like), doubled for the
  component's first character, runs keep the bonus of their first character, a gap costs 3
  and 1 more per character. The best alignment is found by dynamic programming over the
  part of the candidate between the first place of the first character and the last of
  the last; a component that is not a subsequence is rejected before any of that. Order:
  tier, then picks (below), then score, then length (shorter first), then the source's
  order. Lists of more than 8192 candidates are matched on up to four threads.
  Measured: 50,000 file names in 1.1 to 4.5 ms (median per input) in release on a loaded
  machine (`docs/design/measurements.md`).
- **Where.** The minibuffer for every prompt; a project's files in the picker's worker;
  the language client's completion popup, narrowing the server's items (matched against
  `filterText`, else the label) as typing goes on, the server's order the last tie-break.
  The input method's popup does not filter: it is the table's translations for the keys
  typed, and keeps the table's order (see picks). Line search, imenu, xref and diagnostics
  in the worker keep their order and their orderless matching (tiers exact, prefix, the
  rest, without flex: in prose flex matches nearly every line). The URL prompt keeps its
  own ranking (WV-0048).
- **Picks** (`core/src/picks.rs`). A prompt opts in with `Prompt::sorted_by_use(list)`;
  accepting one of its candidates records it under `list`. With no input, the five most
  recent picks come first (most recent first), then the other remembered ones by count,
  each count halving every 30 days without a pick, then the rest in the source's order;
  with input, after the tier and before the score. A list keeps at most 200 picks (the
  five most recent, then the most frequent), at most 100 lists are kept (the one picked
  from least recently goes), and a pick not repeated for a year is forgotten. Packages use
  `record_pick` and `picked_places`.
- **Which lists.** By recency: `M-x` (`commands`), describe-command and where-is
  (`describe-command`), themes, fonts, workspaces (switch and move buffer), bookmarks, web
  profiles, input methods (the prompt), spell-checking languages, terminal hosts, helia's
  tags and entries (`helia-tags`, `helia-entries`), a project's files
  (`project-files:ROOT`), and LSP completions per server (`lsp:NAME`). Keep their order
  (`Prompt::keep_order`: tier, then the source's order): the buffer switchers and
  kill-buffer (most recent first already), terminals, recent files and projects (most
  recent first), find-file and every path completion (the directory's order), the ex
  command line, the kill ring, transient choices, a PDF's headings, jj's operations, the
  spelling suggestions (likeliest first), helia's visibility levels, line search, imenu,
  xref, diagnostics and grep (in the worker), the URL prompt. Everything else (yes/no
  questions, grants, permissions, Lisp's prompts) is ranked by score with no memory.
  **Changed by 0200:** the order is by recency alone, every prompt has a list by its
  category or history unless it keeps its order, file prompts put the files picked and
  opened in their directory first, and `completions-sort` says which.
  The input method's translations are not reordered: the first is what typing on commits
  and the digits are positions the owner learns.
- **Persisted** in `picks` beside the session file (`~/Library/Application
  Support/edom/picks`, 0600, an s-expression), written by a thread two seconds after the
  last pick and at quit. A run without a session (`--no-session`, measured, scripted or
  timed runs, every test) keeps them in memory only; a file that does not read is left
  alone.
- **Alternatives:** a library (nucleo, fuzzy-matcher, frizbee): a dependency, and the
  owner's lists are small enough; fzf's first algorithm (greedy, faster, misses better
  alignments); flex for every list including lines (noise in prose); picks as plain
  frecency (one number mixes up the recency the owner asked for first); persisting picks
  in the session file (written only on quit and session changes).

## 0050 Lisp packages in the registry: `define-package` (protocol 9)

- **Date:** 2026-11-18
- **Context:** Decision 0039's plan, step 8: packages written in the control Lisp, and Elisp
  libraries loaded through elisp-lite (`docs/design/decisions/elisp-lite.md` C-15), should be listed,
  enabled and disabled as the native ones are. The runtime knew its files as packages
  (SEC-0071: the loader's name for each file is its commands' principal), but the core knew
  no manifest for them, and an Elisp library the owner's init loads ran as `(unknown)`.
- **Decision: the manifest is a request, `define-package`** (protocol 9; compatible with
  version 3 to 8 runtimes): name, kind (`lisp` or `elisp`), version, description,
  dependencies and source, the last being the loader's name for the file. A package's
  commands are those whose principal is its source, so the runtime says nothing more per
  command, and a file cannot declare commands for another (the name is the loader's, not the
  file's claim). The core keeps the Lisp packages beside the native ones
  (`core/src/package/lisp.rs`, `Editor::define_lisp_package`); `packages()`,
  `list-packages` (a `from:` line with the source) and the `packages` query list them, with
  kind `lisp` or `elisp`, and `package-enable`, `package-disable` (and so Lisp's
  `package-enable`/`-disable`) act on them.
- **Enable and disable happen in the core alone.** Disabling takes the package's commands
  out of the command table and the keys bound to them (by anyone: a key bound to a command
  that is gone does nothing useful) out of their layers, with their which-key labels, and
  keeps both aside; enabling puts them back, leaving a key the owner bound to something
  else meanwhile. Nothing is sent to the runtime: a command the core does not have is never
  invoked, and the code stays loaded (Elisp's `unload-feature` is not in tier 1, and a
  Racket module cannot be unloaded). A package declared while disabled (the owner disabled
  it, before or after it loaded, or a package it needs is not enabled) keeps its commands
  and the keys bound to them aside as they arrive, including keys the init bound before the
  package loaded. `reload-init` forgets the Lisp packages with the rest of Lisp
  (`forget_lisp`) and the new runtime declares them again; a package the owner disabled
  stays disabled, as a native one does. Lisp packages have no settings (`package-set`
  says so); an Elisp library's user options stay `elisp-setopt`'s.
- **Dependencies follow 0043:** a Lisp package may need native and Lisp packages
  (`#:depends (dired)`; an Elisp library's `Package-Requires:` entries that were loaded
  as packages before it, so `emacs` and libraries elisp-lite has built in are not
  dependencies). It is not enabled while one is not, and a package it needs, native or
  Lisp, cannot be disabled while it is enabled (`package_dependents` lists both kinds). A
  native package cannot need a Lisp one: its manifest is compiled in.
- **What declares a package.**
  - `#lang control`: `(define-package NAME #:version "1.0" #:description "..." #:depends
    (pkg ...))`, in the file loaded as a package (a `--package` file or an init file). In a
    file that one requires it is an error: the commands it would claim are the requiring
    file's.
  - Elisp: `elisp-package-load` declares every guarded library after it loads and before its
    commands are registered: named after its feature (the one named as the file, else the
    first it provided), its description from the first line's `---`, its `Version:` (or
    `Package-Version:`), `0` without one. A library loaded unguarded (tests) is not a
    package: its commands are its caller's.
  - **The owner's config files** (`~/.edom`'s `init.rkt`, `keys.rkt`, `commands.rkt`) are
    not packages and are not listed: they are the owner's configuration, loaded with his
    rights, and disabling them is `reload-init` without them. An init file that declares a
    package becomes one (all its commands, those of the files it requires included, are
    the package's), which is allowed but not what the owner's files do.
- **Elisp libraries the init loads become known.** Before `ready`, the host takes the
  source of a `define-package` as a package it knows (it may be a library the init files
  load with `elisp-package`, which the host did not pass): such a library's commands are
  then made as itself rather than `(unknown)`, and the guard's refusals are asked about,
  which is what C-15 said the manifest would bring. Only names the runtime's loader gives
  reach the core (`current-package` is a protected export), and a newly known principal
  starts with no grants. After `ready` a file the host does not know cannot declare a
  package.
- **Changed:** protocol version 9 (docs/reference/protocol.md, `protocol/`, `lisp/runtime/wire.rkt`);
  `PackageKind` has `Lisp` and `Elisp`; `PackageInfo` has `source`;
  `Editor::package_dependents` returns `String`s. `PACKAGE_API_VERSION` is unchanged: no
  facade item changed.
- **Not done:** `describe-key` still names a Lisp command's package by its source; Elisp
  user options as package settings (C-15's plan); a Lisp package's network and file grants
  in `list-packages`.
- **Alternatives:** sending enable and disable to the runtime, which would unregister and
  register again (a round trip for what the core can do alone, and a runtime that dies
  would leave the core and it disagreeing); one package per `elisp-package` call without a
  manifest (no version, description or dependencies); naming a command's package in each
  `define-command` (the loader's name already says it).
- **Tested:** `core/tests/packages.rs` (listed, disable takes commands and keys, enable
  brings them back; disabled before loading, keys bound before and after; dependencies on
  native and Lisp packages both ways; names checked; no settings; `forget_lisp`),
  `protocol` (round trip), `lisp/runtime/tests/wire-test.rkt`,
  `lisp/control/tests/control-test.rkt` (`define-package`, and refused in a required
  file), `lisp/elisp-lite/tests/package-test.rkt` (the header, `Package-Requires:`),
  `tests/integration/tests/lisp_packages.rs` (a control file and `s.el` with the real
  runtime: listed, disabled and enabled by command, a dependency kept, `reload-init` keeps
  the owner's disabling, registered disabled when dired is).

## 0051 `xref-go-back` (`M-,`) is the core's, not the lsp package's

- **Date:** 2026-11-18
- **Context:** `M-,` was `lsp-go-back`, a command of the lsp package, though what it pops is
  the core's list of places (`Editor::remember_jump`, decision 0043) that both the lsp
  package's jumps (`g d`, `M-.`) and Agda's fill. With lsp disabled, Agda's `g d` still
  jumped and `M-,` was unbound (AGDA-0015). Emacs calls the command `xref-go-back`.
- **Decision:** the core defines `xref-go-back` (effect `external`: it may visit the file
  again), bound to `M-,` in the global layer, as `Editor::xref_go_back`; error kind
  `xref-error` when there is nowhere to go. The lsp package no longer defines `lsp-go-back`
  and no longer calls `take_jump_back`, which leaves the package API
  (`PACKAGE_API_VERSION` 6). No alias `lsp-go-back`: neither the owner's configuration
  (`~/dotfiles/edom/*.rkt`) nor the docs named it, only AGDA-0015, now updated.
  `docs/notes/owner-keys.md` gains the `M-,` row.
- **Tests:** `g_d_and_back_work_with_the_lsp_package_disabled`
  (`packages/agda/tests/agda.rs`); the lsp and Agda tests that type `M-,` run it through the
  core now; `core/tests/owner_keys.rs` reads the new row.
- **Alternatives:** keeping the command in lsp and adding an Agda copy (two commands for one
  list), or a package of its own for one command.

## 0052 The owner's init files are kept compiled, by their checked digests

- **Date:** 2026-11-18
- **Context:** the runtime loads the owner's files (`~/.edom`, decision 0035) only from
  their sources, after hashing each and comparing it with the SHA-256 the host checked
  (`--owner-file`), and never from a `compiled/` directory there, which the host did not
  check. So `keys.rkt` and the rest were expanded and compiled at every start: about 200 ms
  of the owner's startup, all before the first frame (docs/design/measurements.md, 2026-11-17 and
  2026-11-18).
- **Decision:** a cache of their compiled forms, outside the owner's directory, keyed by
  what was checked.
  - **Where:** `~/Library/Caches/edom/init` in the owner's real run; `--init-cache DIR`
    otherwise. A run with `--init-home`, measured, scripted or timed keeps none unless told
    where, as with the other files. Never in `~/.edom` (or `~/dotfiles`).
  - **Checked as the configuration is:** the host makes the directory mode 0700 and checks
    it and every directory above it up to `/` as it checks `~/.edom`: owned by the owner (or
    root) and not writable by the group or others (`edom_core::prepare_init_cache`). A
    directory that fails is not used: the files are compiled as before, and stderr says why.
    The host passes it as `--owner-cache DIR` (`HostConfig::owner_cache`).
  - **The key** of a file: SHA-256 of the file's checked digest, its path, the digests of
    all the owner's checked files (a macro of one file is expanded into another: change any
    file and all are compiled again), and the runtime's key: Racket's version and virtual
    machine and a digest of edom's Lisp (`lisp/`, every `.rkt` source and `.dep` record,
    tests left out). The file is `KEY.zo`, written whole (a temporary file renamed), the
    compiled module as `compiler/cm` writes one.
  - **The trust rule holds:** every load of an owner file first hashes it and compares the
    digest with the checked one, as before; only then is the cache asked, under a key made
    from that digest. A file changed since the check is refused whatever the cache holds; a
    file checked again with new bytes has a new key and is compiled from its source. The
    cache never holds anything that was not compiled from checked bytes by this runtime.
  - **Kept small:** writing an entry removes the entries no checked file has as its key.
- **How:** `lisp/runtime/owner.rkt` (the guard's load handler: `read-syntax` with
  `with-module-reading-parameterization`, `check-module-form`, `compile`, `write`; from the
  cache `read` with `read-accept-compiled` and `eval` under the module's name), `main.rkt`
  (`--owner-cache`), `lisp-host` (the argument), `shell` (`--init-cache`, the default).
  `reload-init` uses the same cache.
- **Measured:** Lisp ready with the owner's init from a median 592 ms to 432 ms (quieter:
  520 to 325 ms), the first frame from 745 to 605 ms (quieter: 655 to 445 ms), debug shell,
  loaded machine; ready now equals no init's within the spread (docs/design/measurements.md).
- **Alternatives:** Racket's `compiled/` directories beside the files, through
  `compiler/cm` (writes into `~/.edom`, versioned in `~/dotfiles`; cm trusts a `.zo`
  newer than its source without hashing); `PLTCOMPILEDROOTS` to put them elsewhere (cm's
  checks are timestamps and SHA-1s of its own records, not the host's digests); a key of the
  file's digest alone (stale when a macro of another owner file changes); the edom version
  of the binary as the runtime's key (a checkout's Lisp changes without it).
- **Tests:** `the_compiled_init_is_kept_by_digest_and_a_changed_file_never_runs_from_it`
  and `a_cache_directory_others_can_change_is_not_used`
  (`tests/integration/tests/owner_config.rs`: compiled once, used again untouched, a file
  changed after the check refused with the cache full, a macro's change reaching the file
  that uses it, old entries gone, mode 0700); `only_a_plain_run_caches_the_compiled_init`
  (`shell/src/run.rs`).

## 0053 The core's values are typed settings in one registry; `setopt`

- **Date:** 2026-11-18
- **Context:** step 1 of the API plan the owner approved (an audit of the Lisp and package
  API, with five migration steps). The core had 21 native `set-*` commands whose values
  were fields of `Editor`: untyped, not listed by describe-variable, and kept by
  `reload-init` after the line that set them was deleted (`forget_lisp` took back commands
  and keys only). Package settings were typed (`SettingSpec`) but a size ("40%") was parsed
  by hand (`list_rows.rs`), there was no list type and no buffer scope, and nothing recorded
  who set a value. Settings were changed three ways in Lisp (`set-*`, `package-set`,
  `elisp-setopt`).
- **Decision: one typed registry.** `SettingKind` gains `Number` (14, or "13.5": the wire
  has no fractions), `Size` (a row count, or a percentage "1%" to "100%"), `ListOf(kind)`
  and `Or(kinds)` (the first that takes the value: `key-repeat` is `#f` or `(180 20)`);
  `Choice` takes `#t` as "t". `SettingSpec` has a scope, global or `Buffer` (a buffer may
  have its own value; the global one is the default of the rest). Each kind names itself
  for errors ("font-size takes a number, not \"big\"") and as a type (`(list-of string)`).
- **The core's settings** (`core/src/settings.rs`), with plain names: `font` (string),
  `font-size` (number), `font-weight` (int or a weight's name), `line-spacing` (int),
  `theme` (string, `auto`), `auto-themes` and `theme-cycle` (lists of strings),
  `key-repeat` (`#f` or a list of ints), `search-engine` (string), `candidate-rows` and
  `popup-rows` (size), `fill-column`, `visual-fill-column-width` (int, buffer) and
  `comment-syntax` (string, buffer), `display-line-numbers-type` (choice),
  `display-line-numbers-current-absolute` (bool), `display-line-numbers-width-start` (int
  or bool), `clipboard-yanks-only` (bool or `auto`), `history`,
  `history-keep-searches` (bool), `default-input-method` (string). Each has a default and a
  docstring. `set-input-method` stays a command (it turns a method on in the buffer, and sets
  `default-input-method`); the three package `set-*` commands (`set-direnv`,
  `set-bookmark-sync`, `set-helia-sync-live`) are step 2's.
- **Values have one home.** The `Editor` fields went (`ListRows`, `KeyRepeatSetting`,
  `BufferFill::column`, the browser's search engine, the history's two flags, the clipboard
  flag, the line numbers' three, the default input method, the theme's choice, pair and
  cycle, the comment syntax per buffer); the code that uses a value reads it from the
  registry (`Editor::setting`, `setting_in`). Two derived forms stay, written only by their
  setting's apply function: the `FontSetting` the engine draws (from four settings) and the
  theme's preview state. A setting's apply function (`ApplyFn`) runs after a change: it
  refuses values of the type that the feature does not take (`theme "nope"`, `key-repeat
  #t`), and the old value is put back; it bumps the font's generation, keeps window starts,
  notes the session. The Rust setters (`set_font`, `set_fill_column`, `load_theme`...) and
  the `set-*` commands set the setting; the front end's key repeat is the setting's default
  (`set_setting_default`).
- **Where a value came from** (`SettingOrigin`): an init file while it loads (with
  `file:line` when the Lisp says it), Lisp in a command (`eval-region`), a command the owner
  ran, the session restored, or edom itself. Recorded for the core's and the packages'
  settings (`Editor::setting_origin`). The host runs an init file's `run-command`s inside
  `Editor::while_loading_init`; `restore_session` runs as the session's.
- **`reload-init` resets what the init no longer sets.** `forget_lisp` marks the settings
  whose last origin is an init file; when the new runtime says `ready` (or cannot start),
  `Editor::init_settings_loaded` puts back to its default each that the new init files did
  not set again, core and package settings alike. Marking and resetting at the end rather
  than at once means a setting the init sets again does not flicker through its default (no
  font reload, no theme change). A value set by command, by Lisp in a command or by the
  session is kept. Buffers' own values are not reset.
- **Lisp:** `(setopt NAME VALUE)` and `(setopt PKG/NAME VALUE)` (a macro: the name is a
  symbol, and the form's file and line go with it); `(setq-local NAME VALUE)` for the
  command's buffer (Emacs's name, as the owner asked: Emacs's names wherever Emacs has one). They run the native `package-set` with the package `""` for the core
  (and a fourth argument, the place) and a new native `setq-local`: **no protocol
  version change**. A package's setting may be set before the package loads, as before. The
  `set-*` functions stay, as aliases that set the settings and pass the place of the init
  form that calls them; `package-set` passes it too. Values: a symbol as its name, a list as
  a list, a fraction as a string.
- **describe-variable** lists the core's settings with the Lisp's variables and the
  packages' settings (the native command passes them to its Lisp half), and says one
  natively: `fill-column is a setting of edom, of type int (an integer). Value: 72; default
  70 (a buffer may have its own: setq-local). Set by /Users/me/.edom/init.rkt:3. The
  column ...`.
  A package's setting says where it was set too, and `(setopt pkg/key ...)`.
- **Not done (later steps):** packages reading their settings from the registry and the
  package `set-*` aliases (step 2); `define-setting` in Lisp, a `*Help*` buffer and
  `list-settings` (step 3); hooks and modes (step 4); renames (step 5). Buffers' own values
  are not in the session beyond the fill column and visual fill width it already kept, and
  are not reset by `reload-init`. `PACKAGE_API_VERSION` is unchanged: the facade's items
  grew (new kinds, `SettingSpec::scope`, `local`) but nothing a package uses changed.
  `toggle-italic-constructs` and the modes' on/off states are not settings yet.
- **Alternatives:** a new protocol request `setopt` (a version bump for what a native
  command carries); keeping the fields and having the registry read them through getters
  (two homes again, and `reload-init` could not tell who set them); resetting init settings
  at `forget_lisp` (every reload would flicker the font and theme through their defaults);
  making the Lisp `set-*` functions macros for their line (the noted top-level form gives
  the same line without changing what they are).
- **Tested:** `core/tests/settings.rs` (the settings and their types; errors naming the
  type; a feature refusing a value; kinds; `setopt` on core and package settings with their
  place; the aliases; buffer values; reload resetting an init setting, not a command's;
  describe-variable), `lisp/control/tests/control-test.rkt` (`setopt`, `setq-local`, the
  aliases' requests), `tests/integration/tests/owner_config.rs` (`setopt` in an init file
  through the real runtime, its place, a wrong value with its line, `reload-init` resetting
  and keeping), `tests/integration/tests/eval.rs` (describe-variable lists and says a core
  setting).

## 0054 Packages read their settings from the registry; `setopt` is the only setter

- **Date:** 2026-11-18
- **Context:** step 2 of the API plan the owner approved (after 0053). Each native package's
  `set` matched on key strings and copied the value into its own state, so the registry and
  the package held two copies that could drift. Three package settings were not settings:
  `set-direnv` was a command beside `envrc/on`, `set-bookmark-sync` packed six arguments
  into one string (BM-0002), and `set-helia-sync-live` lived in helia's state and was lost
  on disable and enable. Lisp still had the `set-*` aliases and `package-set` beside
  `setopt`. The owner wants Emacs's names wherever Emacs has one.
- **Decision: a typed read, a notification.** `Editor::setting::<T>(name)` reads a setting
  as `bool`, `i64`, `String`, `PathBuf`, `Vec<String>` or `Value` (`FromSetting`): a core
  setting by its name, a package's as `package/name` (`ed.setting::<String>("helia/author")`).
  `None` for nil, an unknown name or another type. The raw read is `setting_value` (what
  `setting` was). `NativePackage::set(ed, key, &value)` became `on_set(ed, key)`: the value
  is in the registry already, and the package does only what must happen at once (a file
  read, a thread started, a provider installed); a value it uses later it reads when it uses
  it. When `on_set` fails the old value is put back (it was kept before), as a core
  setting's apply function does. `enable` still calls it for each setting that differs from
  its default. `PACKAGE_API_VERSION` is 7 (`SetFn` is `OnSetFn`; `setting` is in the
  facade's list).
- **The packages keep no copy.** `lsp` (`on`: its `enabled` flag went), `jinx` (`language`,
  `words-file`: the state's language and file went; the cache of answers is cleared on a
  change), `envrc` (`on`: installs or drops the project-environment provider), `helia`
  (`default-root`, `executable` (grants and the `helia lsp` server on change), `serve-port`
  (a port that is not one is refused), `author`, `unpaywall-email`: five fields went),
  `bookmarks` (`file`: read on change). The Rust setters (`set_helia_executable`,
  `set_bookmark_file`, `set_spell_language`, ...) set the settings.
- **New package settings:** `helia/sync-live` (bool, `#f`) and `helia/sync-idle` (int, ms,
  400), so live sync survives disable and enable; `bookmarks/sync-url`, `sync-user`,
  `sync-file`, `sync-folder` (strings, unset), `sync-interval` (int, minutes, 15),
  `sync-encrypted` (bool, `#f`) in place of `bookmarks/sync` (BM-0002 amended). A change
  restarts the sync only when the configuration they make differs; a value that makes one
  the sync refuses is refused. The password and passphrase stay in the Keychain.
- **Removed.** The native commands `set-direnv`, `set-bookmark-sync` and
  `set-helia-sync-live` (none is an Emacs name, and each was configuration rather than an
  interactive convenience; `M-x package-set` sets any package setting). The control Lisp's
  `set-theme`, `set-theme-cycle`, `set-font`, `set-key-repeat`, `set-search-engine`,
  `set-candidate-rows`, `set-popup-rows`, `set-direnv`, `set-bookmark-sync`,
  `set-helia-sync-live` and `package-set`: each is now a syntax error that names the
  `setopt` form to write (`set-direnv: is gone: write (setopt envrc/on #t)`), so an old init
  file says which line needs changing.
- **Stayed.** The core's native `set-*` commands (`set-fill-column`, `set-font`,
  `set-theme`, `set-key-repeat`, `set-candidate-rows`, ...) as `M-x` conveniences, which set
  their settings (`set-fill-column` and `set-input-method` are Emacs's names); they are not
  the Lisp configuration API. The native `package-set`, which `setopt` runs (no protocol
  change). `elisp-setopt` (below).
- **Deferred: Elisp options as `pkg/opt` settings.** Making them settings of the registry
  needs the core to know an Elisp package's options (types, defaults) and to hand a value
  set to the runtime, which is a protocol change; step 3 brings one (`define-setting`,
  protocol 10), and these belong with it. A runtime-only `setopt` for them would have no
  type, no record of where it was set and no describe-variable, so it was not done.
  `elisp-setopt` stays until then, and 0050's "Lisp packages have no settings" stands.
- **The owner's config** (`~/dotfiles/edom/init.rkt`) is all `setopt`: `font` and
  `font-size`, `theme`, `key-repeat` as a list, `search-engine`, `envrc/on`,
  `bookmarks/sync-user` then `bookmarks/sync-url` (so the sync starts once), `helia/author`.
- **Alternatives:** keeping `set(ed, key, &value)` with the registry as the only store (the
  package would still be tempted to copy); one setting `bookmarks/sync` of a new record kind
  (the core has no record kind, and six plain settings are what `describe-variable` and
  `list-settings` can show); keeping the Lisp aliases as deprecated functions with a warning
  (the owner's config was the only user; an error at expansion names the line).
- **Tested:** `core/tests/packages.rs` (the typed read, `on_set` told in the manifest's
  order, a refusal keeping the old value), `packages/helia/tests/helia.rs` (every setting
  read from the registry and kept across disable and enable, live sync included; wrong
  types refused), `packages/bookmarks/tests/bookmark_sync.rs` (the six settings kept across
  disable and enable; refused values), `packages/envrc/tests/envrc.rs`,
  `packages/jinx/tests/jinx.rs`, `lisp/control/tests/control-test.rkt` (`setopt` on the
  new settings; the old setters' errors), `tests/integration/tests/owner_config.rs` (the
  owner's real `init.rkt` through the real Lisp, every setting it sets taken and recorded as
  the init's; an old setter's error with its line).

## 0055 Lisp settings, documented variables, `*Help*` and `list-settings` (protocol 10)

- **Date:** 2026-11-18
- **Context:** step 3 of the API plan the owner approved (after 0053 and 0054). Lisp could
  set settings but not declare them: 0050 said Lisp packages have no settings, an Elisp
  library's options were set with `elisp-setopt` outside the registry (no type, no record of
  where, no describe-variable), `(define x 5 "doc")` was a syntax error, and the `describe-`
  commands answered in the echo area, which a variable's kind, type, value, default, buffer
  value, origin, definition and docstring do not fit. The owner wants Emacs's names wherever
  Emacs has one.
- **Decision: `define-setting` is a request** (protocol 10): `(define-setting NAME DEFAULT
  ["doc"] #:type T [#:local? #t])` in the control Lisp. Inside a `define-package` the name is
  `package/name` and only the package's file may define it; in an init file a plain name, not
  one of the core's or another file's. `T` is `bool`, `int`, `number`, `string`, `path`,
  `size`, `value` (new: any value), `(choice a ...)`, `(list-of T)`, `(or T ...)`; without
  `#:type` it is taken from the default. The core answers with the value now, which may have
  been set before the definition (`setopt` of a package not loaded yet keeps the value; the
  definition takes it over if it fits).
- **One home.** A Lisp-defined setting lives in the core's map beside the core's own, with its
  definer (`SettingDefiner`: the file, the package, `file:line`, whether Elisp): `setopt`,
  `setq-local` (`#:local? #t`), the typed read, describe-variable and `list-settings` treat it
  as any other. Disabling its package takes it out (its value kept with the package's
  values) and enabling brings it back, as for commands; this lifts 0050's "Lisp packages have
  no settings". `reload-init` marks every Lisp-defined setting stale; the new runtime defines
  again what it still defines, and at `ready` the rest are forgotten (a package's value is
  kept with its values, as for a package not loaded). Names, docstrings and types arrive at
  run time while `SettingSpec` holds `'static` strings: they are interned once per process
  (`core/src/lisp_settings.rs`), so reloading allocates nothing new.
- **Reading a value from Lisp: `symbol-value`** (Emacs's name), and the name itself:
  `define-setting` binds NAME in its file to an identifier that reads the setting. Each read
  is the new `setting` query, so a changed setting is seen at once; in a command it is the
  command's buffer's own value when it has one; outside one the runtime asks with buffer 0
  and gets the global value. `symbol-value` falls back to a control Lisp variable (a
  top-level `define`). `set!` on a setting's name is a syntax error: settings are set with
  `setopt`. A choice reads back as its name, a string.
- **Elisp options are settings** of their package, `package/option`, the option's own Emacs
  name after the package's (`string-inflection/string-inflection-skip-backward-when-done`):
  each `defcustom` of a guarded library is sent with its value after loading as the default.
  `:type` maps where it is obvious: `boolean`, `integer`/`natnum`, `number`/`float`,
  `string`/`regexp`, `file`/`directory`, `(choice (const ...) ...)` of symbols or strings,
  `(repeat T)`; anything else, or a value the mapped type does not take, is `value`. The core
  tells the runtime when such a setting changes (the `setting` notification, served in turn
  with invokes), and the runtime sets the variable with `customize-set-variable`, turning the
  value back (`#t` to `t`, a choice's name to its symbol, a string to a symbol where the
  variable holds one). `elisp-setopt` is gone, a syntax error naming the `setopt` form, as
  0054's setters are; the Elisp front end did not use it.
- **`define` with a docstring:** `(define x 5 "doc")` is a variable with a docstring, which
  describe-variable shows; the control language's `define` handles exactly that shape (an
  identifier, a value, a string literal) and hands every other to Racket's, so `(define (f)
  "str")` is still a function returning the string. A module of one form only is partially
  expanded by Racket before the module language sees it, so its variable is not noted; any
  real init file has more.
- **`*Help*`** (`core/src/help.rs`): `describe-key` (`C-h k`), `describe-command` (`C-h f`,
  edom's name for describe-function since its functions with names are commands),
  `describe-variable` (`C-h v`) and `describe-mode` (`C-h m`) write a page to the read-only
  `*Help*`, shown as Emacs's `display-buffer` would: the window showing it, else the least
  recently used other window, else a new one split off. The selected window stays selected
  unless the new core setting `help-window-select` (Emacs's option, nil by default) is on. In
  `*Help*` `q` is `quit-window`, which deletes the window when it was made for help, and `RET`
  follows the link at point or the line's only link: a source `file:line` (relative to
  edom's sources, `$EDOM_ROOT` or the checkout edom was built from) opens in another window
  at its line, a command is described, `list-settings` lists the settings. The first
  paragraph of a key's or a command's page is the echo area's old line, so describe-key still
  reports the binding, the command, the effect class and the defining source (MTS item 5),
  and its tests read `*Help*`. A key that runs nothing is still said in the echo area.
  `describe-variable` shows the kind (a setting of edom, of a package, of a Lisp package, an
  option of an Elisp package, defined in Lisp, or a variable of the control Lisp), the
  package, the type, the value, the default, the buffer's own value for a buffer-scoped
  setting, where it was set, where it is defined and the docstring. A Lisp variable's page is
  made by the native `describe-lisp-variable`, which the Lisp half runs.
- **`describe-key-briefly`** (`C-h c`, new) answers in one line: `C-f runs the command
  forward-char`.
- **`list-settings`** (`*Settings*`): every setting, edom's first and then by package, with
  its value and the first line of its docstring. `RET` reads a value (choices offered for a
  choice or a boolean; Lisp syntax otherwise, a symbol as its name) and sets it as a command
  for the session; `w` (and `Y` in normal state) puts `(setopt NAME VALUE)` on the kill ring;
  `g` (`g r`) lists again. Nothing is written to a file: the owner's files stay hand-written.
- **Protocol 10** (compatible with 3 to 9): the `define-setting` request, the `setting`
  query, the `setting` notification (sent only to a version 10 runtime, only about settings
  it defined). `PACKAGE_API_VERSION` is unchanged: no facade item a package uses changed
  (`SettingKind` gained `Any`).
- **Alternatives:** a runtime cache of setting values pushed by the core (two copies again,
  and buffer values would need pushing per buffer); `get-setting` or `setting-value` as the
  reader (Emacs reads a variable by its name, and `symbol-value` is its function for a name
  given); keeping the Elisp option's whole value in the runtime with `elisp-setopt` (no type,
  no place, no describe-variable); leaking each spec's strings (every reload would leak
  again); selecting the help window always (Emacs does not by default, and keys typed after
  `C-h k` would land in `*Help*`).
- **Not done:** `describe-function` as a second name of `describe-command`; buttons with
  `TAB` between links; buffer values of Lisp settings in the session; a choice read back as a
  symbol.
- **Tested:** `core/tests/lisp_settings.rs` (typed, set before defined, read by the query,
  refused names and types, disabled and enabled, forgotten by reload, buffer values, an Elisp
  option), `core/tests/help.rs` (`*Help*` in another window, links, source opened, `q`,
  `C-h c`, `help-window-select`, `describe-mode`, `list-settings` set, refused and copied),
  `core/tests/settings.rs` (describe-variable's page), `protocol` (round trip, encodings),
  `lisp/control/tests/control-test.rkt` (`define-setting`, package names, `symbol-value`,
  documented `define`, an Elisp option as a setting), `lisp/runtime/tests/client-test.rkt`
  and `wire-test.rkt` (the request, the query, the notification),
  `tests/integration/tests/lisp_settings.rs` (through the real runtime).

## 0056 Hooks are events and services; Lisp's `add-hook` and `remove-hook` (protocol 11)

- **Date:** 2026-11-18
- **Context:** step 4 of the API plan the owner approved (after 0053 to 0055). The core's
  `Hook` enum (37 variants) mixed two things: moments many packages hear (a buffer saved, a
  command ended) and questions one package answers (the mode line's branch, the directory a
  buffer shows). All were bare `fn` pointers with no name or docstring, none visible from Lisp,
  and Lisp had `add-hook!` with one event, `"after-change"`, and no way to take a handler
  back. `Hook::EvilInstalled` existed only because evil's layers did not exist when packages
  were enabled. The owner wants Emacs's names wherever Emacs has one.
- **Decision: events.** Something that happened, heard by every subscriber
  (`core/src/package/hooks.rs`). Each is a type with an Emacs-style name and a docstring:
  `post-command-hook`, `kill-buffer-hook`, `find-file-hook`, `after-save-hook`,
  `after-set-visited-file-name-hook`, `auto-mode-hook`, `after-rename-file-hook`,
  `after-write-file-hook`, `trust-changed-hook`, `trust-declined-functions`,
  `terminal-command-end-hook`, `embark-after-export-hook`, `files-changed-hook`, and new ones:
  `window-configuration-change-hook` and `window-selection-change-functions` (after a command
  that split, deleted or selected a window), `focus-in-hook` (a frame got the focus) and
  `after-mode-change-hook` (decision 0057). `after-lisp-batch-hook`, `background-poll-hook`
  and `background-waker-hook` are for native packages only (they come too often for Lisp, or
  carry what Lisp cannot hold). A package subscribes with
  `ed.add_hook::<event::AfterSave>(|ed, buffer| ...)`; describe-variable describes each
  (`after-save-hook is a hook of edom`, what its functions are called with, what runs on it
  now: `package lsp; package helia; note-saved (init.rkt)`), and lists them with the
  settings. `list-packages` says which hooks a package subscribed to (`hooks:`).
- **Decision: services.** A question the core asks and a package answers, provided with
  `ed.provide::<service::VcHead>(|ed, buffer| ...)`: `questions` (envrc's pending question and
  how to ask it, one provider value of two functions where there were two hooks), `hold-quit`,
  `save`, `buffer-job`, `server-status`, `diagnostic-counts`, `mode-name`, `focus-layer`,
  `directory`, `open-directory`, `revert`, `vc-buffer`, `vc-head`, `url-keywords`,
  `url-candidates`, `preview-place`, `export-busy`. Several packages may provide one (each
  answers for its own layers or buffers: dired, helia, vc, magit, jj and wgrep all provide
  `focus-layer`); they are asked in registration order and the first answer counts, except
  that the URL keywords and candidates of every provider are gathered. `list-packages` says
  what a package provides (`provides:`). Both events and services are typed: the handler's or
  provider's signature is the event's or service's associated type, so a closure is checked
  against it where it is registered. Both are recorded against the package whose code
  registers them, run only while it is enabled, and go when it is disabled.
- **`EvilInstalled` is gone.** Every editor declares evil's layers (motion, normal, visual,
  operator, insert, leader) when it is made, empty and enabled nowhere; evil's commands and
  bindings still come when evil is installed. Packages bind their evil keys in `enable`
  (jinx's `z =`, `] s`, lsp's `g d`, `K`, helia's, bookmarks' `SPC RET`, magit's `SPC g g`).
  Evil's own bindings come later and do not use those keys.
- **Lisp: `add-hook` and `remove-hook`** (`lisp/runtime/api.rkt`, exported by the control
  Lisp): `(add-hook 'after-save-hook f)` with Emacs's names (a symbol, or a string);
  `after-change` is `after-change-functions`. `f` is called with the event's arguments
  (`after-save-hook`: the buffer; a mode's hook: the buffer and whether it is on), or with
  none if it takes none; it runs between commands, never during one, as the old handlers did.
  Adding a function twice adds it once. `(remove-hook 'after-save-hook f)` takes it away and
  says whether it was there; `hook-functions` lists a hook's functions. A hook added by a
  package's file does not run while the package is disabled (the core leaves it out when it
  sends the event), and `reload-init` drops every Lisp hook with the runtime; the files add
  theirs again as they load. `add-hook!` is a syntax error naming `add-hook`. Hooks may name
  any event Lisp may hear; one only native packages hear is refused (`unknown-event`).
- **Protocol 11** (compatible with 3 to 10): `subscribe` takes `handler` (the runtime's id
  for one function), `function` (its name, for describe-variable) and `package` (the file
  that added it); `unsubscribe` takes a handler back; `hook` carries `handlers` (the handlers
  to run now) and, for a named event, `args`. A subscription without `handler` is the old
  whole-event `after-change`. `PACKAGE_API_VERSION` is 8.
- **Alternatives:** one enum of events and one of services, both with payloads as `Hook` had
  (registration stays untyped at the type level, and an event's name and docstring would be
  a match away from its variant); services as one trait object per package (a package
  implementing a trait of seventeen optional methods); letting the runtime decide which
  handlers run (it does not know when a package is enabled, decision 0050 sends it nothing);
  declaring evil's layers only when a package asks (two ways for a layer to come to be).
- **Not done:** a `before-` event that can refuse (a save, a kill), which would have to wait
  on Lisp inside a command (invariant 5); hooks local to a buffer (Emacs's `LOCAL` argument);
  `add-hook`'s `DEPTH`.
- **Tested:** `core/tests/packages.rs` (events and services named, listed and gone with
  their package; refused outside a package's code; Lisp handlers filtered by their package,
  removed, forgotten by `reload-init`, queued for the host), `core/tests/help.rs`
  (describe-variable on a hook), `protocol` (round trip, the version 11 forms),
  `lisp-host/tests/fake_peer.rs` (named events reach their handlers until removed; a
  native-only or unknown event refused), `lisp/runtime/tests/tree-test.rkt` (`add-hook` and
  `remove-hook` through the client), `wire-test.rkt`, `client-test.rkt`,
  `lisp/control/tests/control-test.rkt` (`add-hook!` gone), and
  `tests/integration/tests/lisp_hooks.rs` (through the real runtime: run, described, not while
  the package is disabled, dropped and added again by `reload-init`, removed).

## 0057 Minor modes are one primitive: `Mode` in Rust, `define-minor-mode` in Lisp

- **Date:** 2026-11-18
- **Context:** step 4 of the API plan the owner approved, after 0056. About fifteen mode
  commands were written by hand, each with its own toggle (`fill::toggled`,
  `line_numbers::toggled`, jinx's): the argument read three ways (only display-line-numbers
  took `#t` from Lisp; which-key-mode and blocker-mode ignored it), no mode was a setting, none
  had a hook, `describe-mode` did not list them, and Lisp could not define one. The owner wants
  Emacs's names wherever Emacs has one.
- **Decision: `Mode`** (`core/src/mode.rs`): `Mode::new(name, doc, here!())`, a buffer's mode
  unless `.global()`; its state kept by the core, or by its feature through
  `.buffer_state(get, set)` / `.global_state(get, set)` (fill keeps `auto-fill-mode`, and the
  session saves it as before); `.globalized(doc, get, set)` for `global-NAME`;
  `.lighter(" Fill")`, `.layer(L)` (a keymap layer on wherever the mode is), `.effect(E)`,
  `.keys(..)`, `.message(f)` (what the command says, where the usual "Auto-Fill mode enabled in
  current buffer" is not what it said). `Editor::define_mode` makes:
  - **the command `NAME`**, with Emacs's argument: none toggles; a positive prefix argument,
    `#t`, a positive number or `"on"` turns it on; zero, a negative one, `#f` or `"off"` off;
  - **`global-NAME`** for a globalized mode;
  - **a setting `NAME`** (and `global-NAME`), a boolean, a buffer's own for a buffer's mode:
    reading it says whether the mode is on, setting it turns the mode on or off (`setq-local
    auto-fill-mode #t`; `setopt` of a buffer's mode with a global form sets that form, without
    one it is refused naming `setq-local`); describe-variable and `list-settings` show it, and
    `reload-init` turns off one the init no longer sets, as any setting;
  - **a hook `NAME-hook`** (0056), run after each toggle with the buffer and whether it is on;
    natively `event::ModeChange` (`after-mode-change-hook`) for every mode;
  - **an entry of `describe-mode`**: "Minor modes on here:", each with its lighter and its
    doc's first sentence, linked to its command.
- **The modes moved onto it**, with their command names, keys, effect classes and saved state
  unchanged: `auto-fill-mode`, `visual-line-mode` and `global-visual-line-mode`,
  `visual-fill-column-mode` and `global-visual-fill-column-mode`, `display-line-numbers-mode`
  and `global-display-line-numbers-mode`, `which-key-mode`, `blocker-mode` (`C-c b m` in web
  pages, external), and the packages' `jinx-mode` and `global-jinx-mode` (jinx) and
  `helia-sync-mode` (helia, external). which-key-mode and blocker-mode now take the argument
  (they toggled whatever it was). `pdf-view-midnight-mode` stays a command of its own: it has
  three states (on, off, following the theme) and its prefix argument means "follow the theme
  again", which is not a minor mode's argument. `visual-fill-column-toggle-center-text` and
  `set-display-line-numbers-current-absolute` read their argument as modes do.
- **Lisp: `define-minor-mode`** (control Lisp): `(define-minor-mode NAME "doc" [#:global? #t]
  [#:lighter " X"] [#:layer "name"] BODY ...)` (`#:keymap` is another name for `#:layer`).
  The core keeps its state; protocol 11's `define-mode` request (with 0056's hooks) carries
  name, doc, global, lighter, layer, source and package. BODY runs from `NAME-hook` with
  `NAME` bound to whether the mode is on now; like any hook it runs between commands, so it
  cannot edit the buffer (a command can). A mode's name ends in `-mode` and is not edom's or a
  native package's. Its command is its file's, so it is set aside while its package is
  disabled; `reload-init` drops the Lisp's modes with the runtime and the files define them
  again.
- **A package's modes** go when it is disabled: command, setting, hook and state.
  `PACKAGE_API_VERSION` stays 8 (the facade gained `Mode` and `define_mode`, within this
  step's bump).
- **Alternatives:** keeping each mode's state in the settings registry (the features would
  read their own state through the registry, the session's per-buffer flags would move, and
  the globalized modes, which apply to buffers of text only, would not fit "the global value
  is the default of the rest"); running a Lisp mode's body inside its command (a Lisp command
  per mode, and the native setting could not turn it on without a round trip); `global-`
  forms as modes of their own (two definitions to keep in step).
- **Not done:** lighters in the mode line (describe-mode shows them); `define-derived-mode`
  and `define-globalized-minor-mode` in Lisp; a mode's keymap as anything but a layer's name.
- **Tested:** `core/tests/modes.rs` (the core's modes keep commands, keys and settings;
  Emacs's argument; the setting through `setq-local`, `setopt` and describe-variable; hooks
  and describe-mode; saved state through the session; a Rust mode kept by the core and gone
  with its package; a Lisp mode gone at reload), `core/src/mode.rs` (names, argument),
  `protocol` (round trip), `lisp/control/tests/control-test.rkt` (`define-minor-mode`), and
  `tests/integration/tests/lisp_hooks.rs` (a Lisp mode through the real runtime: command,
  setting, hook, body). The modes' own suites (`fill.rs`, `visual_line.rs`, `visual_fill.rs`,
  `line_numbers.rs`, `blocker.rs`, jinx's, helia's) pass unchanged.

## 0058 Annotations are the `marginalia` package's; the core keeps the mechanism

- **Date:** 2026-11-18
- **Context:** step 4 of the API plan the owner approved, after 0056 and 0057. The owner
  asked for "all of marginalia, as a package". The core annotated three kinds of prompt
  itself (M-x with effect class and keys, buffers with lines and flags, files with
  permissions, size and age, reading the metadata of a directory's first 2,000 entries when
  the prompt opened), and themes and workspaces had their own notes; nothing could turn them
  off.
- **Decision: the mechanism in the core.** A prompt says what its candidates are
  (`Category`: `Files`, `Buffers`, `QualifiedBuffers`, `Commands`, `Variables`, `Packages`,
  `Bookmarks`, `Themes`, `Workspaces`, `Projects`, besides `Picker` and `Urls`); each has
  marginalia's name for it (`file`, `buffer`, `command`). Packages provide the service
  `annotate` (0056) for the categories they know: an `AnnotationRequest` (category, the
  input's base, the candidate, the prompt's own note) to an annotation or `None`.
  `Editor::candidate_annotation(i)` asks for match `i` only when the engine draws it, once
  while the prompt is open (`refresh_annotations` forgets them). The core adds no
  annotations of its own to categorised prompts; a picker's and a URL prompt's notes (where a
  match is, a page's title) and a question's (the meaning of yes, no and session) stay theirs.
  Prompts newly categorised: M-x, describe-command and where-is (`Commands`),
  describe-variable (`Variables`), kill-buffer and the other-window buffer prompt
  (`Buffers`), the buffers of every workspace (`QualifiedBuffers`), workspace-switch,
  load-theme, project-switch and project-workspace. `M-x package-enable` and
  `package-disable` read a package's name when given none (`Packages`).
- **Decision: the `marginalia` package** (`packages/marginalia`, crate `edom-marginalia`,
  enabled by default): a native reimplementation of marginalia's documented behaviour (none of
  marginalia.el is used). Files: permissions, size, age (the core's `file_annotation` moved
  here). Buffers: modified, size, mode, the file visited, or terminal (waiting) or web page.
  Commands: `on`/`off` for a minor mode, up to three keys, effect class, the docstring's
  first sentence. Variables: a setting's value, type and doc line; a hook's functions; a
  Lisp variable's place as describe-variable's Lisp half gives it. Packages: version,
  enabled or disabled, summary. Bookmarks: `url` and the URL, or `file` and its place
  (through the bookmarks package's `url-candidates` and `preview-place`, so marginalia needs
  no other package). Themes: kind and description (`Editor::theme_summary`). Workspaces:
  number, buffers, a waiting terminal. Projects: the directory and its age. Annotations are
  right-aligned at the window's edge, dimmed, as marginalia lays them out (`ui.css`).
- **`M-A` (`marginalia-cycle`)**, an edom default in the minibuffer: detailed, brief (the
  field that matters most: keys, size, value, type), none, for the prompt's category; the
  choice holds for that category for the session, as marginalia's rotation of its
  annotator registry does.
- **Disabled**, the service goes with the package: categorised prompts show no annotations,
  and `M-A` is gone. `PACKAGE_API_VERSION` is 9.
- **Revised by** MB-0009: a candidate's own annotation is shown when no annotator answers
  (the package disabled, or a candidate it does not know); `none` answers empty.
- **Fast:** nothing is read per candidate when a prompt opens; a 50,000-file directory lists
  in 12 ms and its 20 rows shown are annotated in 0.1 ms (docs/design/measurements.md).
- **Not done:** edom has no prompt of faces, characters (the input method's popup is not a
  prompt; a character's Unicode name needs a table edom does not have, which would be a new
  dependency to ask the owner about) or the kill ring (whose entries keep no time), so those
  annotators wait for their prompts; minor modes are annotated where their commands are
  (M-x), there being no prompt of modes. marginalia's `marginalia-align` other than right,
  and its field widths that adapt to the window.
- **Alternatives:** the annotator per category as a field of the prompt (each prompt would
  call marginalia's code, and disabling it would mean every prompt asking); annotating every
  candidate when the prompt opens (what the core did for files, and 50,000 metadata reads);
  marginalia depending on the bookmarks crate (disabling bookmarks would be refused while
  marginalia is enabled).
- **Tested:** `packages/marginalia/tests/marginalia.rs` (files, recent files, buffers,
  commands with a mode's state, variables, hooks and a Lisp variable, packages, themes,
  workspaces, bookmarks; `M-A` cycling and kept per category; disabled: nothing shown,
  prompts work; 50,000 files), its unit test (the file format).

## 0059 Names and the facade: one command reference, keys with the layer first, a command builder

- **Revised by** 0090 and 0091.

- **Date:** 2026-11-18
- **Context:** step 5, the last, of the API plan the owner approved (after 0053 to 0058). The
  control Lisp still had uneven names: `bind-key` took the key first with `#:layer`, while
  `define-keys` and `label-key` took the layer first; `unbind-key` and `leader-unbind` were
  built in opposite orders; `leader` and `define-keys` took a bare name, `bind-key` and
  `run-command` a command or a string but not a symbol; `hash-ref` was exported only to read
  a hook's record and `node-info`'s; `message` sat among the settings; Lisp had no prompt but
  the core's `pick-and-run`. In Rust, `native_in` took six positional arguments, bookmarks
  needed `#![allow(private_interfaces, private_bounds)]`, helia's traits were `HeliaLib1`,
  `HeliaLib2`, `HeliaIndex1`, ..., and the facade re-exported some types twice. The owner wants
  Emacs's names wherever Emacs has one.
- **Decision: one kind of command reference.** Wherever a command is expected (`keymap-set`,
  `define-keys`, `leader`, `run-command`, `read-string`, `completing-read`) it may be a
  command value, a symbol or a string; in the key forms a bare name is the command of that
  name. Anything else is refused, naming what is taken.
- **Decision: keys take the layer first**, then the key, then the command or label, as
  Emacs's `(keymap-set KEYMAP KEY DEFINITION)`, and a command of `#f` unbinds:
  `(keymap-set L KEY CMD)` (new, Emacs 29's name, replacing `bind-key`), `(keymap-unset L
  KEY)` (Emacs's, replacing `unbind-key`), `(define-keys L KEY CMD ...)`, `(keymap-label L KEY
  LABEL)` (replacing `label-key`, so the layer forms share Emacs's `keymap-` prefix). The
  leader forms are the same with evil's leader layer filled in and `SPC ` before the key:
  `(leader KEY CMD [LABEL])`, `(leader-unset KEY)` (replacing `leader-unbind`, parallel to
  `keymap-unset`), `(leader-group KEY LABEL)`. Both explicit unbinding forms stay beside `#f`.
- **Kept, and why.** `define-keys`, `leader` and `leader-group`: the owner's `keys.rkt` has 10,
  156 and 21 of them, and `leader-group` names what it does in a leader map (a group of keys
  under a prefix; a binding's label is `leader`'s third argument). `define-command`,
  `define-package`, `define-setting`: the control Lisp's `define-` family. `start-process`,
  `prefix-arg`, `create-buffer`: Emacs's nearest names (`make-process`, `current-prefix-arg`,
  `generate-new-buffer`) take other arguments or are variables, so the change would not make
  them Emacs's.
- **Decision: Emacs's names, `!` only on tree edits.** `process-send-string`,
  `process-send-eof` and `kill-process` replace `process-send`, `process-close-input` and
  `process-kill`; `set-buffer-position` replaces `buffer-set-position!` (it moves point; only
  `node-insert!`, `node-remove!`, `node-move!` and `node-set-attribute!` edit the tree).
  `hash-ref` and `node-info` are no longer provided: `after-change-functions` functions read
  their record with `transaction?`, `transaction-buffer`, `-revision`, `-source`, `-changes`,
  `-kind` and `-tree`, and nodes have their `node-` accessors.
- **Decision: prompts from Lisp.** `(read-string PROMPT COMMAND [#:initial-input T])` and
  `(completing-read PROMPT COLLECTION COMMAND [#:require-match? B] [#:initial-input T])`,
  grouped with `message`. A command cannot wait for the owner (invariant 5), so the prompt
  runs COMMAND with the answer as its argument, as `interactive` would hand it over. Both go
  through the core's `pick-and-run`, which now takes, optionally, whether a match is required
  (default yes, as before) and the initial input; with no candidates and none required it
  reads any text. Effect classes hold as before: `pick-and-run` is `local`, so a `pure`
  command cannot open a prompt, and it refuses an `external` COMMAND. `completing-read`
  takes any text unless `#:require-match? #t`, as Emacs's.
- **Removed names** are syntax errors naming their successors (`bind-key: is gone: write
  (keymap-set global "C-c u" COMMAND), the layer first, as Emacs's keymap-set`), as 0054's
  were. edom's own Lisp and the test fixtures moved. **The owner's files** use none of them;
  his `init.rkt`, `commands.rkt` and `keys.rkt` load unchanged, and the README in
  `~/dotfiles/edom` names `keymap-label`.
- **Decision: a command builder in Rust.** `ed.define_command(Command::new(name, effect, doc,
  here!()).keys(&[(layer, key)]).run(f))`, beside `Mode::new(..)` and `define_mode`. The old
  `define_command(spec, handler)` is `define_command_with`, for a handler that is not native.
  Every command moved: the packages' (222) and the core's (about 400, with its modes'), so
  there is one way to define a native command; the core's shorthands `native` and
  `native_in` are gone. `define_command` joined `EDITOR_METHODS` and `define_command_with`
  is not in it, so a package can only use the builder.
- **Decision: traits named for what they hold.** bookmarks' methods that name its private
  types (a list row, an import's findings and browser, a sync's outcome and changes) moved to
  `pub(crate)` traits (`BookmarkCommandsInternal`, `BookmarkImportInternal`,
  `BookmarkSyncInternal`), so the allow went; `facade.rs` now fails on such an allow in any
  package. helia's: `Helia` (was `HeliaLib1`, with `HeliaLib2`'s one method), `HeliaInternal`,
  `HeliaNotesInternal`, `HeliaBuffersInternal`, and `HeliaIndex`, `HeliaList`, `HeliaPdf`,
  `HeliaRun`, `HeliaSync`, `HeliaView` with their `...Internal` (the numbers went).
- **The facade:** re-exports grouped by what they are for, each name once (`Principal`,
  `ProcessCommand`, `ProcessErrorKind` only under `process`, which took in `procs`;
  `PACKAGE_API_VERSION` at the root only), and its docs name the seven concepts.
  `PACKAGE_API_VERSION` is 10. **Protocol:** unchanged at 11 (`pick-and-run`'s new arguments
  are a native command's).
- **Still awkward (not done):** `Editor` is re-exported whole and `EDITOR_METHODS` is checked
  by reading source text, as 0041 says, until the interface moves behind traits; packages
  bind keys outside a command with `bind_key_str(layer, key, command)` rather than the audit's
  `ed.keys(layer, &[(key, cmd)])`; `package_set`, `package_setting` and
  `package_setting_spec` sit beside `setting` in the list; `message` reads the echo area
  while `set_message` writes it;
  `prefix-arg` is a function where Emacs's `current-prefix-arg` is a variable; a prompt from
  Lisp takes a command, not a function, for its answer.
- **Alternatives:** keeping `bind-key` key first as use-package's `bind-key.el` has it (two
  argument orders again, which the audit named; `keymap-set` is Emacs's own since 29);
  `label-key` kept (it would be the one layer form outside `keymap-`); renaming
  `leader-group` to `leader-label` (21 lines of the owner's for no gain in clarity); a
  `completing-read` that returns the answer (it would block the Lisp on the owner's typing,
  against invariant 5); `ed.command(..)` as the builder's method (`ed.command(name)` reads a
  command's spec already); keeping `native_in` for the core's own commands (two ways to
  define one).
- **Tested:** `lisp/control/tests/control-test.rkt` (command references as a value, a symbol, a
  string and refused otherwise; the key forms with the layer first, `#f`, `keymap-unset` and
  `leader-unset`; every removed name's error; `read-string` and `completing-read`; the
  transaction accessors; `message`; every example of docs/reference/lisp-api.md expands),
  `tests/integration/tests/eval.rs` (unbinding four ways through the real runtime and back at
  reload; `read-string` and `completing-read` through the real runtime and the core's prompt,
  an external command refused, a pure caller refused), `tests/integration/tests/owner_config.rs`
  (the owner's real files), `core/tests/editor.rs` (the builder: keys, run, redefinition, a
  missing `run`), `packages/api/tests/facade.rs` (no package allows private interfaces;
  packages define commands with the builder), and every package's own suite.

## 0060 Advice on commands and functions; the configuration language stays Racket

- **Date:** 2026-11-19
- **Context:** the owner wants the pieces of Emacs an Emacs user reaches for, under Emacs's
  names: advice, major modes, buffer-local hooks, `with-current-buffer` and `save-excursion`
  (decisions 0060 to 0064). The owner chose to keep `~/.edom/*.rkt` as the configuration
  language.
- **Decision: the configuration language is the control Lisp**, Racket-hosted, with Emacs's
  names (`setopt`, `keymap-set`, `add-hook`, `advice-add`, `define-derived-mode`). Elisp
  (elisp-lite) is for running Emacs libraries as packages, not for configuring edom; an Emacs
  user's init is not loaded as such.
- **Decision: `advice-add`, `advice-remove`, `advice-member-p`** (`lisp/control/main.rkt`,
  `lisp/runtime/api.rkt`) with Emacs's `:around`, `:before`, `:after` and `:override`, the
  newest outermost; `:around` gets the original and the arguments, `:after` keeps the
  original's value.
  - **On a command**, native or Lisp, which need not exist yet: the core keeps the advice
    (`core/src/advice.rs`, protocol 13's `advise`). Where a key, `M-x`, a prompt or
    `run-command` runs an advised command, the core hands an invocation of it to the Lisp with
    the handlers to run (`invoke`'s `advice`); the runtime combines them, and the innermost
    runs the command as defined: a Lisp command's body, or a `run-command` of the native
    command with `original`, which bypasses the advice once.
  - **Effect classes are kept**: the invocation is of the advised command, held to its class
    (section 8 of docs/reference/protocol.md), so advice cannot do more than the command may; an
    `:override` of a `local` command that edits is refused (`effect-denied`). Escalating with
    the owner's confirmation waits for the confirmation mechanism the project brief defers.
  - The command's edits and the advice's are one undo step; `describe-command` lists the
    advice, outermost first, with its file, and whether its package is disabled.
  - **On a function** defined at the top of a control Lisp file: `define` makes such a
    function advisable (keeping its name and arity), and the runtime runs the advice on every
    call. A name that is such a function when `advice-add` runs is a function's, else a
    command's. The core records function advice too, to say which is off.
  - **Principals.** Advice belongs to the file that added it: none runs while that file's
    package is disabled (the core leaves it out of `invoke`, and tells the runtime with the
    `advice-state` notification for function advice), and `reload-init` drops it all with the
    runtime. A remote-control client's code (0070) may not add advice.
  - `keyboard-quit` and `reload-init` cannot be advised: they must work when the Lisp does not.
    Without a live runtime an advised native command runs as defined (the session falls back).
- **Not done:** Emacs's other combinators (`:filter-args`, `:filter-return`, `:before-while`,
  `:after-until`, ...) and `advice-add`'s `PROPS`; advice on a native command that another
  native command calls inside the core; advice when a Lisp command is called directly as a
  function (`(my-command)`, which runs its body; `run-command` runs it advised).
- **Alternatives:** the runtime deciding alone which advice runs (it does not know when a
  package is disabled, 0050); advice as a hook before and after the command (no `:around` or
  `:override`, and a native command's run could not be replaced); advising every function by
  rebinding module variables (Racket's modules do not allow it; `define` making top-level
  functions advisable keeps the language closed); the advice as its own command (two
  commands for one name in describe-key).
- **Tested:** `core/tests/emacs_pieces.rs` (an advised command handed to the Lisp, newest
  first; unadvised run; disabled package; `advice-state`; reload; `keyboard-quit`),
  `protocol` (version 13 forms), `lisp/runtime/tests/wire-test.rkt`,
  `lisp/control/tests/control-test.rkt` (function advice, combinators, inactive advice,
  arity), `tests/integration/tests/emacs_pieces.rs` (`:around` on `forward-char` until
  disabled, reloaded or removed; `:before` and `:after` on a Lisp command, one undo step; an
  `:override` that may not edit; a function advised).

## 0061 Major modes: `define-derived-mode`, parents, `auto-mode-alist`

- **Date:** 2026-11-19
- **Context:** a buffer had a language (`edom_syntax::Language`, from its file name) and a mode
  line name worked out from it, from the kind of buffer and from the packages' `mode-name`
  service (helia said "Helia"); there was no major mode, no parent, and Lisp could not define
  one (0057 deferred `define-derived-mode`).
- **Decision: `MajorMode`** (`core/src/major_mode.rs`): a name, a parent, a docstring, a mode
  line name (Emacs's `mode-name`), an optional keymap layer and an optional language. A buffer
  has at most one. Its chain brings the parents': every layer of the chain is on in the buffer
  (Emacs's keymap parents), the nearest language highlights and indents it, and turning a
  buffer to the mode runs each parent's hook, the farthest first, then `NAME-hook`, then the
  new event `after-change-major-mode-hook` (Emacs's `run-mode-hooks` order), each with the
  buffer. Defining a mode makes the command `NAME` and the hook; `describe-mode` says the mode
  and what it derives from.
- **Built-in modes** under Emacs's names: `fundamental-mode`, `text-mode`, `prog-mode`, and
  one per language (`rust-mode`, `nix-mode`, `agda2-mode`, `lean4-mode`, `typst-ts-mode`,
  `latex-mode`, `emacs-lisp-mode`, `markdown-mode`, `racket-mode`, `scheme-mode`,
  `toml-ts-mode`, `json-ts-mode`, `sh-mode`, `python-mode`, `yaml-ts-mode`), each deriving from
  `text-mode` or `prog-mode` and carrying its language; their mode line names are those
  the mode line gave the languages (`Rust`, `Lean 4`, `LaTeX`, `Shell`), so it does not change,
  except that files it called `Text` though edom highlights them (`.scm`, `.envrc`) now say
  their mode, and a `.lagda.md` file is `Markdown`. The helia package defines `helia-mode`
  (from `typst-ts-mode`, "Helia") and gives it to entries, in place of its `mode-name`
  provider.
- **Files get their mode** where they got their language (`set_language_for_path`): the first
  pair of the new core setting **`auto-mode-alist`** (pairs of an Emacs regular expression and
  a mode, checked when set) that matches the file's name, else the built-in mode of the
  language the name says. edom's own name-to-language mapping stays in `edom_syntax` and is not
  copied into the setting's default. The packages' `auto-mode-hook` runs after.
- **Lisp:** `(define-derived-mode NAME PARENT ["Name"] "doc" [#:lighter "Name"] [#:layer L]
  BODY ...)` (protocol 13's `define-derived-mode`); Emacs's two-string form and the one-string
  form both read. BODY runs from `NAME-hook` inside `with-current-buffer` of the buffer (0063),
  before the functions added to it, so parents' bodies run first. `major-mode`,
  `derived-mode-p`, and `add-to-list` for list settings (`(add-to-list 'auto-mode-alist '("\\.toy\\'"
  . toy-mode))`; a pair is sent as a list of two).
- A package's modes go when it is disabled, the Lisp's at `reload-init`, with the modes
  derived from them; their buffers have no mode until given one. `PACKAGE_API_VERSION` is
  unchanged: the facade gained `MajorMode`, `define_major_mode` and `set_major_mode`, and
  nothing a package used changed.
- **Not done:** a mode's body running inside a command, so it cannot `setq-local` or run
  native commands (every hook runs between commands, and `run-command` outside one is refused
  after `ready`); `is_prose` (auto-fill and visual line in prose) is still by file name and
  language, not `derived-mode-p 'text-mode`; terminals, web pages and rendered pages have no
  major mode yet (the mode line still names them); Emacs's `:syntax-table`,
  `:abbrev-table`, `:after-hook` keywords; `define-globalized-minor-mode`.
- **Alternatives:** the whole name mapping as the setting's default (a second copy of
  `Language::for_path`, and hundreds of regexps matched at every visit); major modes as a kind
  of minor mode (one at a time per buffer, and parents, do not fit 0057's on and off); running
  a Lisp mode's body as a Lisp command after the native one (a hidden command per mode, and no
  body for files visited outside a command).
- **Tested:** `core/tests/emacs_pieces.rs` (built-in chains, languages and mode line names; a
  mode's language, layers and hook order; refused parents and cycles; `auto-mode-alist` types;
  a Lisp mode gone at reload), `lisp/control/tests/control-test.rkt`,
  `tests/integration/tests/emacs_pieces.rs` (a file of `auto-mode-alist`, the body run in its
  buffer, the layer's key, a child mode, `major-mode` and `derived-mode-p`, describe-mode).

## 0062 Buffer-local hooks

- **Date:** 2026-11-19
- **Context:** 0056 deferred hooks local to a buffer (Emacs's `LOCAL` argument).
- **Decision:** `(add-hook HOOK F nil t)`, as Emacs, or `#:local? #t`, adds F to the current
  buffer's own value of the hook (protocol 13's `subscribe` with `buffer`). The core sends the
  event to a local handler only for its buffer's events: the buffer the event's first argument
  names, or for an event that names none (`post-command-hook`) the buffer current when it
  fires. Local handlers run before the global ones; a buffer's local hooks are dropped when it
  is removed, after its own `kill-buffer-hook`; `reload-init` drops them all. `remove-hook`
  and `hook-functions` take the same argument; describe-variable marks a local function with
  its buffer. A local hook needs a buffer: in a command, or inside `with-current-buffer`.
  `DEPTH` must be `#f`: it is refused rather than ignored.
- **Not done:** Emacs's `t` in a local value (run the global functions there or not: they
  always run after the local ones); `DEPTH`.
- **Alternatives:** keeping local hooks in the runtime and filtering there (the runtime does
  not know which buffer an event is of for events that name none, nor when a buffer goes).
- **Tested:** `core/tests/emacs_pieces.rs`, `lisp/control/tests/control-test.rkt`,
  `tests/integration/tests/emacs_pieces.rs` (only the watched buffer's kill counted, the hook
  gone with it).

## 0063 `with-current-buffer` and `save-excursion`

- **Date:** 2026-11-19
- **Context:** a Lisp command could read and edit only the buffer it ran in.
- **Decision:** `(with-current-buffer BUFFER BODY ...)`, BUFFER an id or a name, runs BODY with
  the buffer API on that buffer through a protocol backend of its own
  (`current-buffer-switcher` in `lisp/runtime/api.rkt`, supplied by `client.rkt`): its
  batches carry the command's invoke id, so in a command they join its undo step; outside one
  (a hook, a process callback) they are one batch. The outer backend's queue is sent first and
  what it knew of its buffer is forgotten after, in case BODY edited it. `(save-excursion BODY
  ...)` keeps point in a **marker** (`make-marker`, moved by the edits made through its
  buffer's backend, an insertion at its place going after it, as Emacs's) and puts it back
  when BODY ends or fails, in the same batch as BODY's edits.
- **Not done:** `set-buffer`, `save-current-buffer` (parameterized scope makes the buffer come
  back by itself); markers moved by edits a command run with `run-command` made.
- **Tested:** `lisp/control/tests/control-test.rkt` (point moved by edits before it, an
  insertion at it, a deletion around it, a failing body), `tests/integration/tests/emacs_pieces.rs`
  (a command writes to an unshown buffer and keeps its point).

## 0064 What a Lisp round trip costs; a piece of text read once

- **Date:** 2026-11-19
- **Context:** the owner asked what heavy Lisp commands cost. docs/design/measurements.md has the
  numbers: one small query is about 65 µs in release, so a command that reads a 10,000-line
  buffer line by line made 20,001 requests and took 1.4 s, while 1,000 edits took 2 ms (they
  were batched already) and point cost nothing (tracked).
- **Decision: the protocol backend keeps a piece of the text** (`lisp/runtime/client.rkt`): a
  `char-after` or a `buffer-substring` of up to 4,096 characters that the piece does not hold
  reads 4,096 characters around it (from a little before, for backward scans) in one query and
  answers from it; the backend's own inserts and deletes are applied to the piece, so it stays
  right while the command edits. It is forgotten wherever point is (a tree edit, a
  `run-command`, a shown buffer, a refused batch, `with-current-buffer` returning). A read past
  the text's end still asks the core, which answers nil or says what is wrong, and with the
  query goes the queued batch, so a refused edit still surfaces at a read. Reading every line
  went to 35 ms (112 requests); 1,000 scattered `char-after`s from 65 to 20 ms.
- **Not added: a `buffer-lines` query.** Reading all 430,000 characters at once costs 30 ms,
  most of it the frame's encoding; a query for lines would carry the same text.
- **Recommendation** (docs/design/measurements.md): commands read ranges and edit in batches; native
  help would pay for search over the buffer and for line movement, which the control Lisp
  does not have yet.
- **Alternatives:** a cache pushed by the core (a copy of every shown buffer, kept in step
  across the socket); prefetching the whole buffer per command (430,000 characters for a
  command that reads one word).
- **Tested:** `lisp/runtime/tests/client-test.rkt` (2,000 reads in one round trip; the piece
  follows inserts and deletes; reads past the end; a refused batch surfacing),
  `tests/integration/tests/lisp_round_trips.rs` (the workloads' results; the measurement,
  ignored by default).
## 0065 `use-package`: Lisp packages fetched with git, locked, trusted by their content, loaded lazily (protocol 12)

- **Date:** 2026-11-19
- **Context:** the owner asked for a package manager in the manner of `use-package` and
  lazy.nvim: one declaration in the init (Racket first, `~/.edom/*.rkt`) for a package from
  GitHub, a git URL or a local repository, pinned, with the grants it may use, lazy triggers
  and settings, and the same form for edom's own packages. His rule holds throughout: code
  shouldn't be run unless trust is given to it. The design was to be dependable as a mature
  package manager is: reproducible locks, clear errors, safe updates and rollbacks.
- **Decision: the declaration** (control Lisp, `lisp/control/main.rkt`): `(use-package NAME
  [#:source S] [#:pin P] [#:main F] [#:grants (...)] [#:commands (...)] [#:modes (...)]
  [#:hook (...)] [#:custom ((SETTING VALUE) ...)] [#:disabled #t])`, Emacs's keywords where
  Emacs has them. It runs the native command `use-package-declare` (allowed while an init
  file loads, protocol 6) and a `setopt` per `#:custom` at the form's line (a name without
  `/` is `NAME/SETTING`; a package's setting may be set before it is defined, decision
  0055). Without `#:source` the form names a package edom has, native or Lisp: `#:disabled`
  disables it, and `reload-init` without it enables it again; fetching keywords are refused
  there. Mistakes are said with the form's name: an `http://` or `git://` source ("not
  authenticated"), git's `ext::` helpers (they run commands), a pin that is no revision or
  starts with `-`, a trigger that is a command of edom's or another package's, a hook Lisp
  does not hear, a name with a dot, a native package's name with a source.
- **Decision: the store and the lock** (`core/src/package/store.rs`). The app's store is
  `~/Library/Application Support/edom/packages` (`--package-dir`; none in a measured,
  scripted or timed run), set after the grants file. A package is `NAME/git` (a bare clone)
  and `NAME/COMMIT` (a checkout per commit, files made read-only); the current and the
  previous are kept. `packages.lock` (tab-separated: name, source URL, pin, commit, content,
  previous commit and content) is written whole after each change. While a package's
  source and pin are as locked, every start checks out exactly the locked commit and refuses
  it if its content hash differs; `package-update` resolves the pin anew and keeps the
  commit before, `package-rollback` goes back to it, `package-install` makes the checkout
  again (the way to restore one changed on disk), `package-delete` and `package-autoremove`
  remove packages. Git is the system's, run through the process choke point as the core
  feature `package-manager`, whose only program it is, on a worker thread (invariant 5),
  with hooks off, no submodules, `protocol.ext.allow=never` and no password prompts. Nothing
  is fetched while the init loads; once it has (`ready`), declared packages are fetched or
  checked.
- **Decision: the content hash** is the SHA-256 of the checkout's listing in `sha256sum`'s
  format, sorted by path, `.git` left out (`sha256:HEX`), so it can be checked by hand. A
  checkout with a symbolic link, more than 10,000 files or 64 MB is refused.
- **Decision: trust is a grant.** `GrantKind::Code` with the content hash as its target, so
  the trust lives in the sealed grants file with every other grant, `list-grants` shows it
  and `revoke-grant` takes it back. No parallel trust store. The question is owner-only (a
  typed key answers it), asked between commands once a package is fetched, and names the
  package, its source, pin and commit, the short hash and what it asks for; `yes` keeps it,
  `session` until edom quits, `no` (or leaving the prompt) until edom quits, and
  `package-trust` asks again (so does running one of its stub commands). An update is other
  content and is asked about again; a rollback to content trusted before is not. Trust
  waits for the grants file to be read when it waits for the seal, so a trusted package is
  never asked about at a start.
- **Decision: a changed checkout is refused, not asked about.** Its content is not the
  locked commit's; asking would make the lock mean nothing. The runtime checks every file it
  reads besides (below), so a change after the core's check is refused as well.
- **Decision: grants held to the declaration.** `Grants::set_declared(name, kinds)`: a
  package declared with `#:grants` may have grants only of those kinds; others are refused
  without a question (`ask_for_grant` says which word is missing), even if granted before.
  `network`, `processes`, `files` let it ask, as any Lisp package does; `(net "host")`,
  `(process "prog")` and `(file "dir")` are granted with the trust (`always` with `yes`;
  with `session`, once).
- **Decision: loading is protocol 12's `load-package`.** The runtime loads a package only
  when told: the core sends the directory, the main file (`NAME.rkt`, `main.rkt` or
  `NAME.el` unless `#:main` says), every file's digest and its network and file grants; the
  runtime (`runtime/package.rkt`) refuses unlisted, missing or changed files, installs a
  module loader that reads the store's modules from source only (never `compiled/`) and
  hashes each as it reads it, guards it as a `--package` file is (SEC-0070) under the name
  it was declared as, which is its principal (grants by name survive updates), and answers
  `package-loaded`. The host adds the name to the packages it accepts. Its `define-package`
  gives version, description and dependencies; its name in edom stays the declared one.
- **Decision: lazy loading.** With `#:commands`, `#:modes` or `#:hook` it is not loaded at
  start. Each command and mode is a native stub (effect `external`: it may fetch and runs
  code) recorded as the package's, so keys bind to it and disabling sets it aside. Running
  one loads the package (fetching, asking for trust first if need be), and once
  `package-loaded` arrives the session runs the real command with the same arguments and
  prefix argument (`Editor::take_lazy_calls`). The package's own `define-command` and
  `define-minor-mode` replace their stubs (the host lets a package replace its own stub, and
  no other native command). A hook's first run loads it, and the event is sent again to the
  functions the package added to that hook while it loaded. Without triggers it loads at
  once.
- **Integration.** `list-packages` shows source, pin and commit, content hash, trust, state
  (`not fetched`, `fetching`, `loaded`, `not loaded (loads on first use)`, `failed: ...`),
  grants and triggers; `PackageInfo::fetched` carries them, and marginalia's package
  annotator shows them (`PACKAGE_API_VERSION` 11). Disabling works as for any Lisp package
  (decision 0050); `package-delete` also removes its commands, keys, settings, hooks, files,
  lock line and grants (its code stays in the runtime until `reload-init`, unreachable).
  `reload-init` forgets the declarations; the new init declares again, packages trusted
  already are checked and loaded again without a question, stubs of packages no longer
  declared go, and `package-autoremove` deletes their files.
- **Why in the core, not a package crate:** it rides on the Lisp registry, the command
  table, grants and the host's protocol, all the core's; a native package would need half the
  core's insides in the facade.
- **Alternatives:** lazy.nvim's lock in the configuration directory (`~/.edom` is the owner's
  versioned `~/dotfiles`, which edom never writes, decision 0052); trusting a directory
  (any later change would run); trust kept in the trust file (unsealed, and by directory);
  asking again for a changed checkout (the lock would mean nothing); a runtime restart to
  load a package (400 ms and the Lisp's state lost); the runtime fetching (no network for
  Lisp, and no git outside the choke point); loading lazy packages' code but not their
  commands (it would run untrusted triggers' top levels).
- **Not done** (all but signed tags done since, decisions 0080 to 0084): Elisp libraries
  fetched with use-package are loaded by elisp-lite's loader, which reads files itself: their digests are checked before loading, not as each file is
  read. `:hook (HOOK . FUNCTION)` pairs, `:bind`, `:after`, `:init` and `:config` blocks; a
  local working tree loaded as it is (`:load-path`), which would need trust per edit; a
  timeout for a fetch that hangs on the network; showing fetch progress in the mode line;
  a package's dependencies fetched for it (`Package-Requires:`); signed tags; a calls
  remembered while a fetch or the trust question takes long are run when it is done, even
  if the owner has moved on.
- **Tested:** `core/tests/use_package.rs` (with git repositories made in temporary
  directories, no network: a pin and the lock across restarts, update, rollback and pruning;
  nothing loaded before trust, and only a typed key trusts; trust pinned to content through
  update, rollback and a changed checkout; undeclared grants refused without a question;
  lazy loading on a command and on a hook; built-in forms; disable, delete, install and
  autoremove; bad declarations), `core/src/package/store.rs` (sources, names, pins, the
  lock's text), `lisp/runtime/tests/store-package-test.rkt` (digests checked before and
  while reading, unlisted files, `compiled/` refused), `lisp/control/tests/control-test.rkt`
  (the declaration and `#:custom` as sent), `protocol` (round trip), `packages/marginalia`
  (the annotation), `shell` (the default directory), and
  `tests/integration/tests/use_package.rs` (the real runtime: fetched at a pinned tag,
  trusted by typed keys, loaded on its first command with its `#:custom` setting, and again
  after a restart without a question).

## 0070 Remote control: a token-guarded socket, the client a principal, `edom-ctl`

- **Revised by** 0092: API 2, the peer check, `eval` and `keys` waiting. SEC-0104
  (`design/decisions/security.md`): API 4, actions only unless `remote-control-reads` is
  on, and `open`.

- **Date:** 2026-11-19
- **Context:** tools outside edom (Claude Code first, scripts, other editors' plugins) should
  drive the running edom: read its buffers and settings, run its commands, type keys and
  evaluate Lisp, as nvim's RPC API allows. Each of those is a way in for any program of the
  owner's, so it must hold to invariant 4 (one capability system) and never hand out the
  owner's rights.
- **Decision: off by default, a native package for the switch, the server in the core.** The
  package `remote-control` holds `remote-control/on` (`#f`) and `remote-control/grants`
  (`()`), so they are set with `setopt`, listed by `list-settings` and go with a disabled
  package. The server is the core's (`core/src/remote_control.rs`) and the session's
  (`Session::serve_remote_control`): it needs the grants, owner-only prompts, the Lisp host
  and key dispatch, none of which a package reaches through the API. The app listens only in
  the owner's one edom (decision 0036), in `$TMPDIR/edom-ctl` (0700, checked), beside the
  editor server's directory; through the network seam's socket check (`NetAccess`).
- **Decision: a token per start.** 32 bytes of `ring`'s `SystemRandom` (the generator the
  cookie key uses), in hex, in `ctl.token` (0600, written fresh, `O_EXCL`). Every request
  carries it; it is compared in constant time; a wrong or missing one is answered
  `unauthorized`, logged without what was given, and the connection closed.
- **Decision: the client is the principal `remote-control`.** Queries and commands of class
  `pure`, `local` and `reversible` run; an `external` one, or a key that would run one, waits
  for the owner's `no` / `yes` / `always` in an owner-only prompt (60 s, refused at once
  with no window up); `always` is a new grant kind, `command`, kept in the grants file.
  Commands that evaluate as the owner (`eval-*`, `control-eval`) are never run for it, and it
  may never change a `remote-control/` setting. While an owner-only question is open, run,
  keys and eval are refused `busy`.
- **Decision: eval runs as the principal, not as the owner.** `remote-control-eval`
  (`lisp/init/remote-control.rkt`) evaluates in a namespace of its own under the runtime's
  guard and a weaker code inspector, as a `--package` (SEC-0070), with no directory of its
  own; confined (`check-unconfined!` in the runtime): no commands, keys, hooks, settings,
  modes, packages or Elisp packages, so nothing it leaves runs later with anyone's rights; on
  a nested thread under a custodian with a memory limit. It is declared `external`, for the
  processes its grants allow, and the core holds what it runs with `run-command` to
  `reversible` unless `external` is granted. Its processes are the principal's whatever
  command runs it (the host names `remote-control` for that invoke), so the owner's process
  grants are not its; `remote-control/grants` adds `processes`, `network`, `files` (blanket
  grants, never written to the grants file) and `external`. The value comes back through
  `remote-control-answer` with a nonce the core gave the invoke. **No protocol bump**: the
  wire between core and Lisp is unchanged; eval is an ordinary invoke of a Lisp command.
- **Decision: JSON lines, API version 1** (`docs/reference/remote-control.md`): `version`, `query`
  (nine named queries), `run`, `eval`, `keys`; answers `{"id", "ok", "result" | "error":
  {"kind", "message"}}`; additions keep the version, changes raise it. `edom-ctl` is a
  standard-library client beside `edom-edit` in the bundle, with its own small JSON reader
  rather than a new dependency of `edom-shell`.
- **Threat model.**
  - *A malicious process of the same user* can already read the owner's files, so it can read
    the token: the token does not keep it out, and nothing local could (it could also
    attach a debugger). What holds is that it gets no more than the principal's rights
    through this door: no evaluation as the owner, no process, host or file the owner did
    not grant, no external command without his yes, nothing left behind that runs later.
    Other users cannot enter the directory (0700, checked by edom and by `edom-ctl`).
  - *Token theft* (a log, a backup): the token dies with the process; a new start makes a
    new one, and it is never logged. Compared in constant time, so timing does not leak it.
  - *Replay:* the socket is local and the connection is the authentication; there is nothing
    on a network to capture. A recorded request replayed against the same run is a request by
    whoever holds the token, held to the same checks; after a restart it is refused.
  - *Confused deputy via eval:* the code runs as `remote-control`, not as the owner or the
    init file: the guard, the inspector and the confinement are dynamic, so an owner's
    function it calls runs with its rights, not his. It cannot set its own grants (setopt is
    `package-set`, refused), bind a key to an owner-only command for the owner to press,
    define a command or hook that runs later, answer the owner's questions (refused `busy`;
    keys are never an owner's typed key), or have `run` evaluate as the owner (`eval-*`
    never run). A Lisp command cannot run `remote-control-eval` to borrow the principal's
    grants (refused for a `run-command`), nor answer for it without the nonce.
  - *Why the defaults hold:* off by default; on, every request is authenticated and
    logged in `*remote-control*`, everything that leaves the tree needs the owner's yes or
    a grant he wrote, and every edit is in the one undo log.
- **Not done (corners).** A peer-credential check (`getpeereid`) would need `unsafe` outside
  the glue modules; the 0700 directory does the job. Removing `network` or `files` from the
  setting takes effect for eval at once (the capabilities go with each request), but a host
  or directory the owner allowed when asked holds until the runtime restarts, as for any
  guarded package. eval does not wait for a grant prompt: it fails and the owner is asked,
  and the client retries. Keys that accept a prompt (`RET` in `M-x`) wait for a question that
  cannot be asked while that prompt is open, and time out: use `run` with arguments. The
  `external` grant makes the client nearly the owner (it can run `list-settings` and accept
  its prompts). No streaming, notifications or subscriptions yet (nvim's `nvim_buf_attach`);
  no per-request cancellation by the client.
- **Alternatives:** the editor server's socket with a new request kind (it has no token and
  serves `edom-edit`, which every program in a terminal can run; mixing them would make the
  token optional); TCP on localhost (reachable by every user and by pages); evaluating as the
  owner, as `eval-expression` does (the client would be the owner); a protocol message for
  eval's value (the answer command does it with no change to the contract); `serde_json` in
  `edom-shell` for `edom-ctl` (a dependency for 200 lines).
- **Tests:** `tests/integration/tests/remote_control.rs` (off by default, private files and a
  new token per start, bad and missing tokens refused and logged, queries and local commands
  and keys, undo, external commands answered both ways, timed out and refused with no window,
  eval under the principal's grants and the owner's process prompt, no self-granting),
  `lisp/init/tests/remote-control-test.rkt` (values, errors, confinement),
  `shell/tests/ctl.rs` (the `edom-ctl` round trip and exit statuses), and unit tests in
  `core/src/remote_control.rs` and `shell/src/bin/edom-ctl.rs`.

## 0075 Prompts return their answer to the Lisp that asks; the command parks, nothing waits (protocol 14)

- **Context.** `read-string` and `completing-read` (0059) took a command to run with the
  answer, because a Lisp command could not wait for typing without holding the runtime, and
  the runtime ran commands one at a time on one thread. That is not how Emacs code reads:
  `(let ((name (read-string "Name: "))) ...)`, `interactive "s"`, `y-or-n-p` inside a body.
  Packages ported from Emacs, and anyone who knows Emacs, write that.
- **Decision.** A new request, `read-from-minibuffer`, is answered when the owner answers (or
  with the error kind `quit` when the prompt is left). In the runtime, each command a key
  starts runs on a Racket thread of its own; the invoke loop waits for it to end *or to
  park*. A command that reads sends its edits, sends the request and parks; the loop goes on
  with the next events (other commands, hooks, process callbacks); the reply arrives as an
  event that gives the parked thread its turn back. So there is still one thing running at a
  time, and a waiting command holds nothing up. In the host, an invoke that opens a prompt
  while it is waited for returns `InvokeOutcome::Prompting`, keeping what was left of its
  budget; once the answer is sent, `LispHost::resume` waits for it for that much, within the
  key that answered (`Session` does it after every key), and only then may it go to the
  background. In the core, a Lisp prompt is a prompt like any other whose answer is queued
  for the host (`core/src/lisp_read.rs`); one that closes unaccepted answers `quit`, as
  Emacs signals `quit`. The control Lisp has Emacs's readers (`read-string`,
  `completing-read` with `#:history`, `#:default`, `#:category`, `y-or-n-p` with
  `y-or-n-p-map`, `yes-or-no-p`, `read-number`), `condition-case` for `quit` and `error`,
  and `define-command (NAME ARG ...)` with `#:interactive`, a string of Emacs's codes (`s`,
  `n`, `b`, `B`, `p`, `P`) or a form for the list of arguments. A prompt is `local`; the
  answer goes back to the command, which stays held to its class, so the old rule that a
  prompt's command may not be `external` is no longer needed. `pick-and-run` is gone (its
  last user, describe-variable's Lisp half, reads with the new request); the old forms are an
  error that says what to write.
- **Alternatives.** Keeping the callback form beside the new one (two ways to say one thing,
  and the callback's command got its own undo step and context); continuations in place of
  threads (parameterizations, `dynamic-wind` and breaks across a captured continuation are
  more subtle than a parked thread, and threads are cheap in Racket CS); a nested event loop
  on the command's own stack, as Emacs's recursive edit (a second command that waited would
  hold the first until it ended); recursive minibuffers (Emacs has them off by default; one
  prompt at a time, `minibuffer-active` otherwise).
- **Not done.** A Lisp prompt from a hook function or an init file (there is nobody to hand
  the answer to: `not-running`); `read-passwd`, `read-file-name` and `read-buffer` as their
  own functions (`completing-read` with `#:category 'buffer` and the `b` code cover buffers);
  the `r` (region), `f` (file) and `c` (character) interactive codes; a default shown in
  `read-string`'s prompt (`format-prompt`). A thread per command costs 5.4 µs a Lisp command
  (docs/design/measurements.md), a tenth of a round trip; the keystroke bench was not rerun.
- **Tests.** `tests/integration/tests/lisp_prompts.rs` (the answer returned within the RET
  key, keys and another Lisp command running while a prompt waits, one undo step, `C-g` as
  `quit` caught and uncaught, `y-or-n-p`, `yes-or-no-p`, `read-number` asking again,
  `completing-read`, `#:interactive` from `M-x`, a `pure` command refused),
  `lisp/runtime/tests/minibuffer-test.rkt` (parking and resuming against the mock core),
  `lisp/control/tests/control-test.rkt` (the readers, `condition-case`, arguments).

## 0076 `message` returns its text; init files print no values

- **Context.** Emacs's `message` returns the string it said, so `M-: (message ...)` shows it.
  Ours returned nothing so that a top-level `message` in an init file printed nothing.
- **Decision.** `message` returns the text. The control language's module body is Racket's
  `#%plain-module-begin`, which does not print top-level values: what an init file's forms
  return goes nowhere, as in Emacs. `eval-*` show the value as before.
- **Alternatives.** Returning the text only when evaluated interactively (two behaviours of
  one function).

## 0077 Advice: Emacs's other combinators, `depth`, names, `advice-mapc` (protocol 14)

- **Decision.** `:before-while`, `:before-until`, `:after-while`, `:after-until`,
  `:filter-args` and `:filter-return`, combined in the runtime as nadvice combines them, for
  commands and functions alike. `advice-add`'s PROPS: `(depth . D)` from -100 (outermost) to
  100, of one depth the newest outermost, sent to the core (`advise`'s `depth`) which orders
  the handlers an invoke names, and shown by describe; `(name . N)` replaces advice of that
  name and lets `advice-remove` take the name. `advice-mapc`. The rules of 0060 stand: the
  advised run is the command's own invoke, held to its class, one undo step. A native
  command's value, for the combinators that look at it, is `#t`.
- **Alternatives.** Combining in the core (it cannot call Lisp functions; the runtime
  already runs the chain).
- **Not done.** `add-function` on variables holding functions; advice on a native command run
  by another native command inside the core (as 0060).

## 0078 A major mode's body runs as part of the command that turns the mode on (protocol 14)

- **Context.** The body ran from `NAME-hook`, between commands, so it could not `setq-local`
  or run any command: `run-command` needs a running command.
- **Decision.** `define-derived-mode` sends `body`. The core notes a buffer turned to a mode
  whose chain has a Lisp body; when the native command that did it (the mode's command,
  `find-file` through `auto-mode-alist`) returns, its outcome is the runtime's Lisp command
  `run-mode-body MODE BUFFER`, as `then_run_lisp` hands describe-variable on, and from a
  Lisp `run-command` it is the nested invoke that answers the request. `run-mode-body` runs
  the bodies of the Lisp modes in the chain, the farthest first, in the buffer, before the
  hooks are sent. A buffer given its mode outside a command has the front end run
  `run-mode-body` as a command of its own (`Session` after events and keys). A mode with a
  body has a `reversible` command. `setq-local` takes the buffer to set, so it works inside
  `with-current-buffer`.
- **Alternatives.** The core running a hook function inside a command (needs the core to wait
  on Lisp in the middle of a native command, which invariant 5 forbids); making the mode's
  command a Lisp command (the native one also sets layers and language and must work without
  the Lisp).
- **Not done.** `is_prose` by mode; `kill-all-local-variables` (a mode change keeps the
  buffer's own values).

## 0079 Help and settings: describe-function, describe-symbol, buttons, choices as symbols, lighters (protocol 14)

- **Decision.**
  - `describe-function` (`C-h f`, `SPC h f`) describes a command or a function a control
    Lisp file defines at top level (now noted with its argument list and docstring);
    `describe-symbol` (`C-h o`, `SPC h o`) a command or function, else a setting, hook or
    variable. The core describes what it knows and hands the rest, and reading a name, to
    the Lisp half (`control-describe-symbol`), which reads with `completing-read`. Without
    the Lisp they read commands alone. `describe-command` stays.
  - In `*Help*`, `TAB` and `S-TAB` run `forward-button` and `backward-button`, wrapping.
  - A setting whose type is a choice reads back as a symbol, in a list or an `or` type too:
    the runtime asks the core a setting's type once (`setting-type` query) or knows it for
    its own.
  - The mode line names the minor modes on by their lighters after the major mode
    (`Rust Fill Gap`), as Emacs does; `mode-line-collapse-minor-modes` (Emacs 30's option:
    `#t` or a list of modes) hides them behind one `…`.
- **Alternatives.** diminish's or minions's names for the setting (a package's names; Emacs
  30 has its own); symbols on the wire (the protocol keeps symbols for its own tags).
- **Not done.** `describe-symbol` shows one description where Emacs shows both for a name that
  is a function and a variable (a minor mode is described as its command); the mode line's
  lighters are not clickable (Emacs's `mouse-1` on a lighter).

## 0080 use-package's `#:bind` and `#:bind*`: keys that load the package

- **Date:** 2026-11-19
- **Context:** decision 0065 left out `:bind`, the keyword most Emacs configurations use to
  load a package lazily from a key. edom's keymaps are layers, not keymaps bound in keys.
- **Decision:** `#:bind (("C-c f" . foo-do) :map LAYER ("k" . foo-kill))` as use-package
  writes it. The commands are triggers, so they are stubs (decision 0065) until the package
  loads, and the key is bound to the stub at the declaration (as `keymap-set` from the init,
  so `reload-init` reverts it); pressing it loads the package and then runs the command.
  `:map` names a layer by its short name, its own name, or `global-map`; a layer that does
  not exist yet (a mode's, which the package makes) is bound once the package has loaded,
  and the echo area says so if it made none. `#:bind*` binds in `override-global-map`, made
  on first use at precedence 150 and on everywhere: above the modes' and buffers' layers
  (100), below evil's states (200), so it wins over a mode as bind-key's override map does
  without breaking normal state. For a package edom has, `#:bind` binds its commands at once.
- **Alternatives:** binding in the control Lisp's macro with `keymap-set` (a mode's layer
  does not exist at the declaration); a layer above evil for `#:bind*` (it would shadow
  evil's own keys, which bind-key's override map does not do in Emacs with evil).
- **Not done:** `:bind-keymap` (edom binds keys to commands, not to keymaps), bind-key's
  `:prefix`, `:prefix-map`, `:menu-name`, `:filter`, `:repeat-map` (refused as syntax errors
  saying so), `[remap ...]` keys.
- **Tested:** `core/tests/use_package_keywords.rs`
  (`bind_keys_load_the_package_and_a_modes_layer_is_bound_once_it_has_loaded`),
  `tests/integration/tests/use_package.rs` (a bound key loads a package through the real
  runtime), `lisp/control/tests/control-test.rkt` (what the macro sends).

## 0081 use-package's `#:hook` pairs and `#:after`

- **Date:** 2026-11-19
- **Context:** decision 0065's `#:hook (h ...)` loaded a package on a hook's first run and
  handed the event to what the package added; use-package's `:hook` means something else:
  `(prog-mode . foo-mode)` adds `foo-mode` to `prog-mode-hook`. `:after` was missing.
- **Decision: `#:hook` is use-package's.** The macro reads `HOOK`, `(HOOK . FN)`, `((H1 H2) .
  FN)` and lists of them; a hook's name gets `-hook` unless it ends in `-hook` or
  `-functions`, and a bare one runs `NAME-mode` (`NAME` if it ends in `-mode`). The core
  takes `(HOOK FN)` pairs: `FN` is a trigger (a stub until the package loads). Each run of
  the hook runs `FN` as `M-x` would, in the hook's buffer, a name ending in `-mode` with a
  prefix argument of 1 (Emacs calls a mode from a hook with no argument, which turns it on;
  edom's mode commands toggle without one). The first run loads the package first. For a
  package edom has, the hook runs its command. The old meaning stays in the core for a hook
  named alone over the wire (it loads the package and hands it the event), which the macro
  no longer sends.
- **Decision: `#:after`.** A name, a list of names (all), `(:all ...)`, `(:any ...)`, nested.
  A package that would load at once waits until what it names has loaded: a package of the
  store when the runtime said `package-loaded`, any other when it is enabled. Each load and
  each `package-loaded` looks again at every waiting package. A trigger still loads it, as
  an autoload does in Emacs. `list-packages` says "waits for (:all bar) to load".
- **Tested:** `core/tests/use_package_keywords.rs` (`hook_pairs_run_the_packages_command_and_load_it_first`,
  `after_holds_a_package_until_the_others_have_loaded`), `lisp/control/tests/control-test.rkt`.

## 0082 use-package's `#:init` and `#:config`

- **Date:** 2026-11-19
- **Context:** the owner's rule is that code never runs without trust. `#:init` and
  `#:config` are the owner's own code, but `#:config` exists to act on the package, so it must
  not run before the package is trusted and loaded.
- **Decision:** `#:init FORM ...` runs where the form is, as the init file. `#:config FORM ...`
  is a thunk the macro leaves in the runtime (`add-package-config!`, `runtime/package.rkt`)
  under the name of the file that declared it; when the runtime has loaded the package (which
  the core asks only after the owner trusted it, decision 0065), it runs each thunk once, as
  that file, before it says `package-loaded`. An error in it is said in the echo area and
  does not undo the load. For a package edom has it runs at once. `#:disabled #t` runs
  neither. While a package's `load-package` is outstanding the host lets the init files'
  principal run native commands outside a command (`setopt`, `load-theme`), as it does while
  the init files load (protocol 6), and what they set counts as the init's (decision 0053),
  so `reload-init` without the line resets it. No protocol change.
- **Alternatives:** running `#:config` from a core-side hook on `package-loaded` (the code
  lives in the runtime; the core would only send it back); allowing `run-command` from any
  Lisp code between commands (it would let hooks and timers act outside a command).
- **Tested:** `lisp/runtime/tests/store-package-test.rkt` (once, after loading),
  `lisp/control/tests/control-test.rkt` (`#:init` in place, `#:config` of a fetched package
  waits, of edom's own runs, nothing of a disabled one), `tests/integration/tests/use_package.rs`
  (`#:config`'s `setopt` reaches the loaded package's command).

## 0083 Dependencies between packages, and `#:load-path`

- **Date:** 2026-11-19
- **Context:** a package manager as dependable as use-package plus lazy.nvim fetches what a
  package needs. A package's manifest is its own code, which may not run before it is
  trusted; and the owner should be asked once for a package and what it brings.
- **Decision: the manifest is read as text.** `define-package`'s `#:depends` takes `NAME`,
  `(NAME "VERSION")` and `(NAME "VERSION" #:source "..." #:pin "...")`; the runtime still
  sends only the names (decision 0043, no protocol change). Once a package is fetched the core
  reads its main file with a small reader (`store::manifest_of`: lists, strings, atoms,
  comments; nothing is evaluated) for its `#:version` and `#:depends`, or an Elisp library's
  `Version:` and `Package-Requires:`.
- **Decision: resolution.** A dependency the init declares is that declaration (its source
  and pin win); one with a `#:source` the init does not declare is declared for it, as a
  dependency (`needed_by`), fetched, and loaded only with what needs it; one edom has (native,
  or a Lisp package loaded otherwise) must be enabled and new enough. An Elisp library's
  `Package-Requires:` counts only the libraries declared with use-package: the others may be
  built into elisp-lite, and its own loader says what is missing. Versions compare as
  Emacs's `version-to-list` does (numbers, a `v` dropped).
- **Decision: refused before anything is asked.** A dependency with nowhere to come from, too
  old a version, a failed or disabled one, and a cycle (`a -> b -> a`) make the package "not
  loaded: ..." with the reason, in the echo area and `list-packages`; nothing of the set is
  asked about or loaded. Loading follows the dependencies, deepest first, each after the
  runtime said the one before loaded.
- **Decision: one question.** The trust question names the package and each dependency not
  trusted yet, with source, commit, hash and grants; `yes` or `session` trusts all of them,
  `no` none. A dependency is never asked about on its own.
- **Decision: `package-autoremove`** keeps the packages the owner declares and everything
  their manifests, as the store has them (the checkout of this run or the one the lock
  names), need; so it is right even before a start has fetched anything.
- **Decision: `#:load-path DIR`** (absolute or `~/`), in place of `#:source`: the directory is
  read as it is on a worker thread (no git, no lock line, the commit shown as `local`). Its
  content hash is computed at every start and `package-update`; trust is that hash, so an
  edit is asked about again, and the runtime checks each file as it reads it, so an edit
  after the question is refused. No rollback (it has no versions). This is the "trust per
  edit" decision 0065 put off.
- **Tested:** `core/tests/use_package_keywords.rs` (fetched for it, one question, order,
  `needed by`, autoremove; too old, missing, a cycle; a local directory, its trust pinned to
  its content), `core/src/package/store.rs` (the reader, Elisp headers, versions),
  `tests/integration/tests/use_package.rs` (a dependency fetched and loaded first in the
  real runtime).

## 0084 Fetches held to a time, their progress shown, failed updates kept; Elisp checked as read; late calls

- **Date:** 2026-11-19
- **Decision: a timeout per run of git** (the setting `package-fetch-timeout`, seconds,
  default 120). Each run has a watchdog thread that kills git through its process handle
  when the time is up; the fetch fails with "git clone took longer than 120 s and was stopped
  (package-fetch-timeout)". A clone or checkout is made under a `.tmp` name and renamed when
  whole, and a failed one is removed, so the store holds what it held before.
- **Decision: progress in the echo area.** The fetch thread tells each step as it starts
  (cloning, fetching, checking out, reading a directory) and wakes the editor; polling shows
  "Package foo: cloning github:someone/foo..." when the step changes, and `list-packages`
  says "fetching: cloning ...". Not in the mode line: a segment of its own for a few seconds
  at a start was not worth it.
- **Decision: a failed update leaves the package as it was.** A failed `package-update` or
  `package-rollback` keeps the checkout, the lock line and the load as they were; the echo
  area says "use-package foo: package-update failed: ...; it stays at 46f9cab983af", and
  `list-packages` "loaded; the last update failed: ...". The commit before the last good
  update stays in the lock, so `package-rollback` still works.
- **Decision: Elisp files checked as each is read.** elisp-lite's `load-file!` reads a file's
  bytes once and hands them to a check the runtime installs (`set-elisp-source-check!`), which
  refuses a file below a store package's directory whose digest is not the one trusted; the
  bytes checked are the bytes evaluated. Before, they were checked only before loading.
- **Decision: a late call is not run.** The editor counts the commands the owner starts
  outside the minibuffer (not those an init file or `#:config` runs). A stub's call keeps the
  count; when its package has loaded the call runs only if no other command started since,
  else the echo area says "foo loaded; run foo-do again". A hook's call always runs.
- **Tested:** `core/tests/use_package_keywords.rs` (a slow git through the process runner,
  stopped, with its step shown, and fetched once it is not slow; an update stopped, the
  package at its commit and its lock unchanged, then a rollback; a late call and one after
  the trust question), `lisp/runtime/tests/store-package-test.rkt` (an Elisp file changed on
  disk after loading refused when read).

## 0085 Major modes for terminals, web pages, PDFs and edom's special buffers; prose by mode

- **Date:** 2026-11-19
- **Context:** 0061 gave files major modes but left terminals, web pages, rendered pages,
  PDFs and the buffers edom writes (help, lists, logs) without one, so `derived-mode-p`
  and mode hooks did not work for them; `is_prose` (auto-fill and visual lines, 0045) was
  still a list of file name extensions; and a literate Agda file became `markdown-mode`, so
  the mode line said Markdown, not Agda as before.
- **Decision: a mode for each kind**, under Emacs's names, derived from `special-mode` where
  Emacs's are: `special-mode` ("Special", from `fundamental-mode`); terminals `vterm-mode`
  ("Terminal", from `fundamental-mode`, as vterm's and term's are; vterm is the Emacs
  terminal edom's is most like, a full emulator, so not `term-mode`, and Emacs has no
  `terminal-mode`); web pages in the system's web view `xwidget-webkit-mode` ("Web"; Emacs's
  mode of WebKit views), pages edom fetches and renders `eww-mode` ("Page"); PDFs
  `pdf-view-mode` ("PDFView"); `*Help*` and `*Faces*` `help-mode`; `*Messages*`
  `messages-buffer-mode`; `*Settings*` `Custom-mode`; `*undo-tree*`
  `undo-tree-visualizer-mode`; `tabulated-list-mode` and from it `package-menu-mode`
  (`*Packages*`) and the bookmarks package's `bookmark-bmenu-mode`; the dired package's
  `dired-mode` ("Dired", special, as Emacs's is). The core gives the mode where it makes the
  buffer (`Editor::give_major_mode`, which runs the hooks only when the mode changes); a
  page buffer that becomes a web view's, or is fetched by edom, gets the mode of its view.
  The mode line names the major mode first, so these keep the names it gave them (`*Help*`
  and the lists now say their mode, not "Fundamental"; a PDF says `PDFView`, not `Text`).
- **Decision: prose is `text-mode` and its derived modes** (`Editor::is_prose`), or a buffer
  highlighted as a language whose mode derives from `text-mode` (a literate Agda file's
  Markdown; an edit client's Markdown buffer, which has no mode). The extension list is
  gone. Markdown, Typst, `.hel` (helia-mode), `.txt` (now `text-mode`) and `.org` (the new
  `org-mode`) stay prose. **Changed:** LaTeX (`latex-mode` derives from `text-mode`, as in
  Emacs) and literate `.lagda.tex` files are prose now: visual lines, the fill column's
  margins and auto-fill come on in them.
- **Decision: literate Agda is `agda2-mode`**, as Agda's own Emacs mode makes it. A mode may
  say its language by file (`MajorMode::file_language`): agda2-mode highlights `.lagda.md`
  as Markdown, `.lagda.tex` and `.lagda` as LaTeX, `.lagda.org` as nothing and `.agda` as
  Agda; the agda package's keys and input method attach by file name as before.
- **Alternatives:** `terminal-mode` (not an Emacs name); a
  `literate-agda-mode` from `markdown-mode` (the mode line would say Agda, but
  `agda2-mode-hook` would not run for literate files and `derived-mode-p 'agda2-mode` would
  be false, unlike Emacs); keeping the extension list beside the modes (two rules for one
  thing).
- **Not done:** `special-mode`'s keys (`q`, `g`) as its layer: the special buffers keep the
  layers they had; `magit-status-mode` and the version control buffers, the agda package's
  information buffer, the web profile and grants lists have no mode yet; `org-mode` is a
  name and a parent only.
- **Tested:** `core/tests/emacs_pieces.rs` (prose by mode, a mode of the owner's from
  text-mode, literate Agda's modes and languages, special buffers' modes and hook order),
  `core/tests/terminal.rs`, `pdf.rs`, `web.rs` (their modes), `packages/agda/tests/agda.rs`
  (a `.lagda.md` buffer: agda2-mode, "Agda", Markdown, `C-c C-l`), `packages/dired`,
  `packages/bookmarks`.

## 0086 Emacs's `C-x 5` keys; `other-frame`; a windowed test of frames

- **Date:** 2026-11-19
- **Context:** frames (WIN-0018 to WIN-0020) had `make-frame` and `delete-frame` but none of
  Emacs's `C-x 5` keys, no `other-frame`, and no windowed test.
- **Decision:** edom defaults in the global layer, as Emacs has them: `C-x 5 2`
  `make-frame`, `C-x 5 0` `delete-frame` (the last frame quits, as before), `C-x 5 o`
  `other-frame` (the next frame in the order they were made, a count going that many, a
  negative one backwards; nothing with one frame, as in Emacs; the host brings its window
  forward), `C-x 5 f` and `C-x 5 C-f` `find-file-other-frame`, `C-x 5 b`
  `switch-to-buffer-other-frame`: a new frame showing the buffer
  (`Editor::make_frame_showing`, `make-frame`'s rules for guests and pages), or for a file
  no buffer visits, a new frame that then visits it. docs/notes/owner-keys.md lists them.
- **The windowed test** (WIN-0021): `shell/tests/web.rs`,
  `frames_open_draw_take_a_page_with_them_and_close`, an invisible scripted run.
- **Not done:** Emacs's other `C-x 5` keys (`C-x 5 1` delete-other-frames, `C-x 5 d`
  dired-other-frame, `C-x 5 r` find-file-read-only-other-frame).
- **Tested:** `core/tests/frames.rs` (the keys, `other-frame` round and back, the two
  other-frame commands, a visited file shown not read again).

## 0087 Faces, characters and the kill ring for marginalia; `unicode_names2`

- **Date:** 2026-11-19
- **Context:** 0058 left marginalia without annotators for faces, characters and the kill
  ring: edom had no face prompt, no `insert-char`, kill ring entries kept no time, and a
  character's Unicode name needed a table edom did not have.
- **Decision: the kill ring keeps when** each entry came (the editor's clock; an entry
  pushed straight onto the ring is stamped when the ring is next looked at, which the host
  does every turn). `yank-from-kill-ring` (`M-y`, consult-yank-pop's prompt, which edom had)
  is of category `kill-ring`; `Editor::kill_ring_entry` gives an annotator the entry of a
  line, with when and how (copied, deleted, from the clipboard). marginalia shows the age,
  how and the size (`2 hours ago  deleted  3 lines`); brief: the age.
- **Decision: faces.** A face is a name the `face` text property takes and the engine draws:
  the syntax faces and the diff and version control faces (`core/src/faces.rs`).
  `describe-face` reads one (category `face`) and says in `*Help*` what it is for (with
  Emacs's corresponding `font-lock-` face) and the current theme's colour;
  `list-faces-display` writes `*Faces*` (help-mode), each line the name, a sample drawn in
  the face and its colours. marginalia shows the colour, italic and bold, and the doc line;
  brief: the colours. An annotation is plain text, so it gives the colours, not a sample.
- **Decision: characters by name, with the crate `unicode_names2`** (1.3, licence
  `(MIT OR Apache-2.0) AND Unicode-DFS-2016`, all permissive; the owner approved it on
  2026-11-19). It brings `phf` 0.11 at run time and, to generate its tables at build time,
  `unicode_names2_generator`, `phf_codegen`, `phf_generator`, `getopts` and `rand` 0.8
  (all MIT or Apache-2.0). About 500 KB of tables in the binary. `insert-char` (`C-x 8 RET`,
  Emacs's key) reads a name with completion (category `unicode-name`; names made from the
  code point, CJK and Tangut ideographs' about a hundred thousand, are left out of the
  candidates) or a code as `read-char-by-name` takes it (`3bb`, `#x3bb`, `U+03BB`,
  `#o1673`, `#955`), and inserts it, a prefix argument's count of times, as one undo step.
  marginalia shows the character and its code point. The input methods' popup (Agda's,
  TeX's) shows each one-character translation's name in lower case beside its number.
- **Alternatives:** the names the TeX method reads from the system's Perl tables
  (`input_method/names.rs`; Unicode 1.0 names, and nothing where the tables are not
  understood); a table of our own (a large generated file to keep); colouring annotations
  (the minibuffer's annotations are plain text).
- **Not done:** `yank-pop` after a yank (replacing the text yanked by the next older kill);
  marginalia's Unicode general category and block for characters; the faces of packages
  that map onto the syntax faces (agda's) listed as faces of their own.
- **Tested:** `core/tests/faces_and_chars.rs` (describe-face, `*Faces*` with a sample in each
  face, `insert-char` by name, by code, with a count and one undo step, the popup's names),
  `core/src/unicode.rs` (reading names and codes), `packages/marginalia/tests/marginalia.rs`
  (kill ring ages and sizes, faces' colours, characters), `packages/agda/tests/agda.rs`.


## 0090 The package API is a type, `Ed`, that the core lends; the facade has its own builders

- **Date:** 2026-11-19
- **Context:** decisions 0041 and 0059 left the facade re-exporting `Editor` whole, with
  `EDITOR_METHODS`, a list of the methods packages could call, checked by reading their
  source text. That was a filtered view of the internals, not an API. 0041 turned the
  wrapping type down because it would have to give back `&mut Editor` wherever a core
  function takes one. The owner wants a real, stable, documented API, as nvim has.
- **Decision: `edom_api::Ed<'a>`.** Everything a package hands the core is called with
  an `Ed`: a command's handler, a hook, a service, a prompt's answer, a mode's getter and
  setter, a transient group's condition, and `enable`, `disable` and `on_set`. It is
  `&mut Ed` where the code may change the editor and `&Ed` where it only reads, as
  `&mut Editor` and `&Editor` are. Its methods are the API, one `impl` block per concept
  in `packages/api/src/ed/`: the package, commands, settings, keys, hooks and services,
  modes, buffers, text, files and projects, windows, prompts and messages, processes, the
  web, and capabilities. They take and return the core's data types. `Ed` holds either
  `&mut Editor` or `&Editor`. A shared one is only ever lent as `&Ed`, so the `&mut self`
  methods never meet one (their arm is `unreachable!`, documented). No unsafe code and no
  new dependency.
- **The facade's own builders.** `Command`, `Prompt`/`PromptAction`, `Mode`,
  `transient::{Menu, Group}` and `package::NativePackage` wrap the core's, and their
  closures take an `Ed`. Events and services get `package::Hook` and `package::Provide`:
  for each event and service of the core they name the function a package hands over
  (`fn(&mut Ed, BufferId)`, `fn(&Ed, BufferId) -> Option<VcHead>`). `edom_api::host` is
  for front ends and tests, which hold the editor: `register`, `native`, and
  `Host::api()` and `view()` to call a package's own interface. A package is never given
  an `Editor`, so it cannot use these.
- **Changed in the core.** The event and service handlers, `NativePackage`'s functions,
  a mode's state and message, and a transient group's condition are `Arc` closures rather
  than function pointers, so the facade can wrap them. `ServerStatus` answers an owned
  program name.
- **Capabilities instead of back doors.** These changed shape:
  - `buffer_raw_mut` plus `note_buffer_text` became `draw_buffer(buffer, f)`, which
    always notes the text, and `set_drawn_point`;
  - `wrap_native`'s handler-level closures became `advise_command(name, around)`, which
    is Emacs's `:around`;
  - `grants().allow_core(..)` became `allow_program(package, program)`, for a program
    the owner configured.
- **Checked.** The compiler holds the boundary now. `tests/facade.rs` checks what it
  cannot:
  - no package depends on or names `edom-core`, and none uses `edom_api::host`;
  - the facade re-exports no core item whose public interface takes or lends `Editor`
    (found by reading the core's `impl` blocks, type aliases, traits, and the structs and
    enums holding such aliases);
  - the facade's public functions name `Editor` only in `host`;
  - every event and service of the core has its facade side.
  `tests/api.rs` drives a toy package through the facade. `EDITOR_METHODS` is gone.
  `PACKAGE_API_VERSION` is 12.
- **Migrated mechanically.** All 13 packages, `packages/builtin` (it converts with
  `host::native`), the shell, the engine's examples, the packages' tests (`ed.api()` and
  `ed.view()`) and the core's own toy packages, which now go through the facade.
- **Corners.**
  - `allow_program` lets a package grant any package a program. It is meant for
    programs named by a setting, and the broker cannot tell those apart.
  - The re-export check is textual and skips globs (`event::*`, the marker types).
  - `unbind_key` is not offered.
  - `Ed` mirrors `Editor`'s signatures, so its methods still return core types such as
    `Buffer` and `Minibuffer`.
- **Alternatives:**
  - `Ed` in the core: the facade crate would again be a list of re-exports.
  - A trait per concept: callers would have to import them, and helpers would have to be
    generic.
  - A `#[repr(transparent)]` cast from `&Editor`: unsafe, or a dependency such as
    `ref-cast`.
  - Separate read and write types: helpers called from both would need `view()` calls.

## 0091 `ed.keys(layer, bindings)`; one read and one write path for settings

- **Date:** 2026-11-19
- **Context:** 0059 named two remaining corners. Keys outside a command were bound with
  `bind_key_str`, one at a time. `package_set`, `package_setting` and
  `package_setting_spec` sat beside `setting`.
- **Decision:**
  - `Ed::keys(layer, &[(key, command), ..])` is Emacs's `keymap-set` for a package. Its
    bindings are recorded and taken back on disable, and it stops at the first key that
    does not parse.
  - Settings have one read and one write path: `setting::<T>(name)`,
    `setting_value(name)`, `setting_spec(name)` and `set_setting(name, value)`. A name is
    the core's (`fill-column`) or a package's `package/name`. A core setting with that
    name, such as one defined from Lisp, comes first; anything else goes to the
    package's. `on_set` may refuse a value as before.
  - The packages moved to these, and `package_set` and friends are not in the facade.
    The core keeps them for the Lisp host and the shell.

## 0092 Remote control API 2: read ahead, cancel, events, `eval` that waits, `keys` through prompts, a peer check

- **Date:** 2026-11-19
- **Context:** 0070's corners:
  - `eval` failed when a program needed a grant, and the client retried;
  - keys that accept a prompt timed out;
  - there were no notifications;
  - a client could not cancel a request;
  - there was no peer check. (`getpeereid` was already in `terminal/src/sys.rs`, with a
    SAFETY comment, behind the safe `edom_terminal::peer_uid` that TERM-0029 and SEC-0074
    use. No new unsafe code was needed.)
- **Decision: connections.**
  - A connection's lines are read as they come. The editor takes up one request of a
    connection at a time, in order, so answers keep their order, as version 1's did.
  - `cancel {"id": X}` is handled as it arrives and answered at once: the request is
    answered `cancelled`, a question about it is taken away, and its Lisp command is
    cancelled.
  - At most 64 requests of a connection wait to be answered. The next is answered `busy`.
  - A writer thread per connection drains an outbox, answers first.
- **Decision: events.** `subscribe {"events": [...]}` and `unsubscribe` choose from
  `buffer-changed`, `command`, `message`, `mode-line` and `prompt`. Each is sent as
  `{"event", "data"}` without an `id`.
  - Changes are found between frames, against what the last look saw. Commands and
    messages are also queued as they happen, so none is missed.
  - At most 256 events wait for a client. Newer ones are dropped and the client is told
    how many with a `dropped` event. The editor never waits for a client.
  - A secret prompt's input is never sent.
- **Decision: `eval` waits for the owner's answer about a grant.** The host holds the
  evaluation's `process-start` while the question waits or is open
  (`Editor::grant_undecided`). It then starts the program if the owner allowed it, or
  answers the refusal. The evaluation thread waits, and the request keeps its 60 s run
  timeout. No protocol change: a reply comes later.
- **Decision: `keys` through prompts.**
  - `RET` (exit-minibuffer) is allowed without asking in a prompt that the same request's
    keys opened, because the key that opened it was checked.
  - What the prompt then runs (M-x's command, a `PromptAction::Command`,
    `AfterPrompt::Run`) is checked as `run` checks it: an external command is held and
    the owner is asked once the prompt is gone, and the remaining keys follow his yes.
  - Accepting a prompt the request did not open is refused at once, `not-allowed`,
    rather than timing out: the owner cannot be asked while it is open.
- **Decision: the peer check.** Every accepted connection is checked with `peer_uid`
  before it is served. A process of another user, or one whose user cannot be found
  out, is answered `unauthorized` and logged. The pure function `peer_verdict` holds the
  rule and is unit-tested, since tests run as one user.
- **Threat model (amends 0070's).**
  - *Another user's process* is now kept out twice. The directory is 0700, and the process
    at the other end of the socket must be the owner's user.
  - *A malicious process of the same user* still gets in. The token is readable to it,
    and the peer check cannot tell one of the owner's processes from another. It still
    gets only the principal's rights.
  - *Events* add no rights. Everything they carry, a client could already query. A
    secret prompt's input is never sent.
  - *Read-ahead and the event queue* are bounded (64 requests, 256 events), so a client
    cannot make edom hold unbounded memory or block its thread.
  - *A held `process-start`* is answered by the owner's typed answer only, as before.
- **Version.** `REMOTE_CONTROL_API` is 2 and `REMOTE_CONTROL_API_MIN` is 1. Requests
  saying `api: 1` are answered as before. A later version is refused `unsupported-api`,
  naming the range. The changelog is in `docs/reference/remote-control.md`. `edom-ctl` speaks 2 and
  has `watch [EVENT...]`.
- **Corners.**
  - Events are found by comparison, so a buffer changed twice between looks is one event.
  - A message shown without being logged is seen only if it is still there at the next
    look.
  - `cancel` cannot stop a native command already running, since commands are
    synchronous.
  - A held `process-start` is answered only by the owner or by the run timeout.
- **Alternatives:**
  - Answers out of order: version 1 clients would see a changed meaning.
  - Retrying the whole `eval` after the answer: its earlier forms would run twice.
  - A second socket for events: two tokens and two handshakes for one client.

## 0093 A store package's load asks the broker for nothing

- **Date:** 2026-11-19
- **Context:** loading any use-package package logged "Lisp package foo may not read and
  write files in /: its use-package declaration has no files in #:grants" about eight
  times. The requester was `source-file-string` (`runtime/source-path.rkt`), which
  `define-package` and `define-command` call to name their source. When the plain
  comparison with the repository root fails, it resolves links with `normalize-path`,
  which looks at every directory up to `/`. That ran under the package's guard, which
  refused `/` and told the core.
- **Decision:** the resolution runs under the runtime's own security guard, kept when
  `source-path.rkt` is instantiated. It only names a path the package already gave and
  reads no file. Packages cannot reach that guard.
- **Tested:** every test of `tests/integration/tests/use_package.rs` asserts that
  `message_log()` has no "may not". A new test loads a package that the owner's init
  declares, with the init cache, as the app does.

## 0094 Prompts outside commands: hook functions, process callbacks and init files ask too (protocol 15)

- **Date:** 2026-11-19
- **Context:** 0075 let a command wait for the owner's answer, but a hook function, a
  process callback, a package's `#:config` or an init file got `not-running`: "nobody to
  hand the answer to". Emacs code asks from all of these (`y-or-n-p` in a
  `find-file-hook`, an init file that asks which machine it is on), and a port has to
  rewrite it.
- **Decision: they run on a thread of their own and park as a command does.** The runtime
  runs every hook event, process event and package load on a thread of its own, its
  prompts its package's (`client.rkt`'s `run-outside-command!`); the invoke loop waits for
  it to end or park, exactly as for a command. So a hook's functions still run in order (a
  later one runs after an earlier one's answer), and meanwhile keys, commands and other
  events go on, as Emacs runs timers and process filters while the minibuffer reads. `C-g`
  is `quit` in the function, which ends it, not the hook's other functions, and is not
  reported as a failure.
- **Decision: `read-from-minibuffer` may name no invoke.** Protocol 15: `(invoke ())` with
  `(package "NAME")`. Such a prompt is held to no effect class (as `process-start` without
  an invoke is not), and the host replies when the owner answers, as for a command's;
  there is no budget to keep, since nothing waits for it.
- **Decision: an init file that asks ends the handshake.** The runtime loads the init files
  on such a thread too. If one asks, the host sees the prompt before `ready` and returns
  from the handshake at once (`prompted_at_startup`), so the front end runs and the owner
  sees the question in the first frame. The runtime's invoke loop starts meanwhile: the
  commands and keys the files defined before the question work. After the answer the rest
  of the files load and `ready` is sent; the host then does what it did at `ready`
  (`on_ready`: settings the files no longer set reset, use-package's declarations load).
  `LispHost::is_ready` says which. `C-g` stops that file as an error in it would, and the
  next files load. This is Emacs's behaviour at startup, without the frame waiting.
- **Not supported:** a setting's watcher (it runs inside the invoke loop, which cannot
  park) still fails with `not-running`.
- **Alternatives:**
  - Defer an init file's prompt until `ready` and give it a default: the file's later forms
    would run with an answer the owner never gave.
  - Hold the handshake until the owner answers: no frame to answer in.
  - Run each hook function, not each event, on its own thread: a hook's functions would
    run out of order around a prompt.
- **Tested:** `lisp/runtime/tests/minibuffer-test.rkt` (a hook function parks, a command
  runs meanwhile, the next function after; quit ends one function; code run with
  `client-run-waiting!`), `tests/integration/tests/lisp_readers.rs` (a mode hook asks; an
  init file asks, the handshake ends, `ready` and the file's command come after the
  answer; `C-g` at it stops that file and the next loads).

## 0095 `read-passwd`, `read-file-name`, `read-char`, the region, and more interactive codes (protocol 15)

- **Date:** 2026-11-19
- **Decision: the readers are Emacs's, by `read-from-minibuffer`'s `kind`.**
  - `read-passwd PROMPT [CONFIRM] [DEFAULT]`: kind `secret`, the core's secret prompt
    (SEC-0078): bullets, no history whatever the caller asks, only the owner's key enters
    it, the log's record of the typing blanked, remote control's events never carry it.
    CONFIRM asks twice, again until they agree, with Emacs's message.
  - `read-file-name PROMPT [DIR] [DEFAULT] [MUSTMATCH] [INITIAL]` and
    `read-directory-name`: kinds `file` and `directory`, completed by the core's path
    completion and annotated as files (the prompt `find-file` has). The answer is always
    an absolute path. **Changed from Emacs**, which returns the name as typed: callers
    `expand-file-name` it anyway, and the Lisp cannot always expand `~` or a relative
    name the way the core does. DEFAULT is the answer when the input is left as it
    started. MUSTMATCH refuses a name that is not there ("[No match]") and opens the
    prompt again with what was typed, as Emacs keeps the minibuffer open; the core checks,
    since a guarded package may not stat the file itself. Only `#f` and true are
    supported, not Emacs's `confirm` and `confirm-after-completion`.
  - `read-char [PROMPT]`: kind `char`; the first character typed answers. A Racket
    character, where Emacs's is an integer. `RET` is `#\return`.
  - `read-buffer`, as the `b` code reads.
- **Decision: the region is evil's visual selection.** edom has no Emacs mark; in evil the
  region is the visual selection. Protocol 15's `region` query, and the control Lisp's
  `region-beginning`, `region-end` (an error without one, Emacs's message) and
  `use-region-p`.
- **Decision: the interactive codes** `f`, `F`, `D`, `c`, `r` (two arguments), `d`, `i` and
  `N`, beside `s n b B p P`; `*`, `@` and `^` at the start are accepted and change
  nothing. Not supported (read with an expression): `a C e k K m M S U v x X z Z`. `m` needs
  a mark, `C` and `a` the core's command list in the Lisp, `k` a key read.
- **Alternatives:** a separate request per reader (the prompt is one thing with variants);
  the Lisp checking MUSTMATCH (needs file access a guarded package may not have).
- **Tested:** `core/tests/special_and_yank.rs` (the region, a `char` read, a `secret` read
  keeps no history, a `file` read's default, absolute answer, `[No match]` and directory),
  `lisp/control/tests/control-test.rkt` (the readers' arguments and the codes),
  `tests/integration/tests/lisp_readers.rs` (`read-passwd` end to end, not in *Messages*;
  `f` refusing a missing file; `c`; `r` with and without a selection).

## 0096 `special-mode`'s keys, and a mode's layer for each input state

- **Date:** 2026-11-19
- **Context:** 0085 gave the special buffers `special-mode` as their parent, but not its keys:
  `q` and `g` worked only where a buffer had its own layer (`*Help*`, dired, the vc views).
  A major mode had one layer, at the buffers' precedence (100), below evil's states (210),
  so a mode could not bind `q` in normal state over evil's macro key, as evil-collection
  does with `(evil-define-key 'normal special-mode-map ...)`.
- **Decision: a mode's layer `L` brings `L/normal`, `L/visual`, `L/insert`, `L/operator` and
  `L/emacs`,** defined with it and turned on and off with it in the mode's buffers, each
  applying only in that input state (the rule buffer layers named `X/STATE` already had).
  The evil states' are at `MODE_STATE_PRECEDENCE` (250: above evil's states, below its
  leader at 300, so `SPC` stays the leader), `L/emacs` with `L` at 100. Within one
  precedence the newer layer wins, so a derived mode's keys win over its parent's, as
  Emacs's keymap parents do. Lisp's `define-derived-mode` with `#:layer` gets them too.
- **Decision: `special-mode-map`**, Emacs's: `q` `quit-window`, `g` `revert-buffer`, `SPC`
  and `S-SPC`/`DEL` scroll, `<` and `>` the ends, `h` and `?` `describe-mode`; in
  `special-mode-map/normal`, evil-collection's `q` and `g r` (`g g` still goes to the top:
  the 250 layer says nothing about it). Every special buffer has them below its own keys.
- **Decision: `revert-buffer` does the buffer's revert.** A version control view reads
  itself again (the vc package's `Revert` service, magit's `g`); a page is fetched again
  (eww's revert is `eww-reload`). `*Help*`, `*Messages*` and the other buffers with nothing
  to revert from say so, as Emacs's do.
- **Alternatives:** binding `q` in each special buffer's own layer (the old way, and every
  new kind would need it); putting all of a mode's keys above evil (Emacs's mode maps are
  below evil's state maps, and `h`, `<` and `>` would stop moving point in normal state).
- **Tested:** `core/tests/special_and_yank.rs` (`*Messages*` with evil off and in normal
  state, `g g`, a plain buffer has none; a Lisp mode's `toy-mode-map/normal` over its
  parent's, only in normal state, gone with the mode).

## 0097 Major modes for the version control views and the Agda information buffer

- **Date:** 2026-11-19
- **Decision:** the vc package defines, under magit's and majutsu's names (each mode's
  parent as there): `magit-section-mode` (from `special-mode`), `magit-mode` and
  `majutsu-mode` from it, and `magit-status-mode`, `magit-log-mode`, `magit-diff-mode`,
  `magit-revision-mode` (from `magit-diff-mode`), `magit-stashes-mode`, `magit-blame-mode`,
  `magit-process-mode`, `majutsu-log-mode`, `majutsu-diff-mode`, `majutsu-op-log-mode`,
  `majutsu-op-diff-mode` and `majutsu-evolog-mode`, one per kind of view
  (`ViewKind::mode`). A view gets its mode when it is made. A message buffer (a commit or
  description) is `text-mode`, as Emacs's commit buffer is, so it is prose (auto-fill,
  visual lines). The agda package's `*Agda information*` is `agda2-info-mode`
  ("AgdaInfo", from `special-mode`); Agda's own Emacs mode uses `compilation-mode` there.
- **Names that are not Emacs's:** `magit-blame-mode` is a minor mode of the file's buffer in
  magit; edom's blame is a buffer of its own, so it is a major mode here. Process output
  of both porcelains is `magit-process-mode` (majutsu has `majutsu-process-mode`; edom
  keeps one buffer for both).
- **Alternatives:** the porcelains defining their modes (the views and their kinds are the
  vc package's); a single `vc-view-mode` (no hook per kind, and not the names Emacs
  configurations use).
- **Tested:** `packages/vc/tests/vc.rs` (the jj log's and the git status's modes and parents;
  `revert-buffer` reads the status again), `packages/agda/tests/agda.rs` (the information
  buffer's mode).

## 0098 `describe-symbol` shows every facet of a name

- **Date:** 2026-11-19
- **Context:** 0079's `describe-symbol` described a name as a command if it was one, so a
  minor mode (a command and a setting) showed only its command.
- **Decision:** `describe-symbol` builds one page of every facet, as Emacs's does: first the
  function (a command, else a function of the control Lisp), then, each after a rule, the
  setting, the hook and the Lisp variable of that name (`HelpText::append_section`, which
  keeps every facet's links). With the Lisp running the core always hands a name to the
  Lisp half, which passes back the facts of its function and variable to the new native
  `describe-lisp-symbol`; without it, the core's facets alone. `describe-function` is
  unchanged.
- **Tested:** `core/tests/special_and_yank.rs` (`auto-fill-mode`: command, rule, setting),
  `tests/integration/tests/lisp_readers.rs` (a Lisp minor mode through `C-h o`).

## 0099 `yank-pop` after a yank

- **Date:** 2026-11-19
- **Context:** `M-y` was `yank-from-kill-ring` (consult-yank-pop's prompt) whatever came
  before; Emacs's `yank-pop` right after a yank replaces the yanked text with the next older
  kill.
- **Decision:** `yank` records what it put where (`LastYank`); the command after it may
  `yank-pop` (`M-y`): the text is replaced by the next older entry of the kill ring, going
  round, a prefix argument N going N on (negative: back). Marked entries (a password
  manager's) and empty ones are passed over, as the prompt leaves them out. Each
  `yank-pop` is an undo step of its own. A prefix argument's keys between do not count as
  the next command. After anything else, or when the yanked text is no longer where it was,
  `yank-pop` runs `yank-from-kill-ring`, as Emacs 28's does (and consult-yank-pop, which
  the owner had on `M-y`, also replaces after a yank).
- **Not done:** after evil's `p` (evil's `evil-paste-pop`, a linewise or block paste's
  replacement).
- **Tested:** `core/tests/special_and_yank.rs`.

## 0100 Keys bound to layers, command remapping; `unbind_key`; use-package's `[remap]`, `:prefix-map`, `#:bind-keymap`

- **Date:** 2026-11-19
- **Context:** decision 0080 left out `:bind-keymap`, bind-key's `:prefix`/`:prefix-map`
  and `[remap ...]`, because edom bound keys to commands only. The package API could bind
  but not unbind (0090's corner). Emacs has two general keymap features under these:
  a key bound to a keymap, and command remapping.
- **Decision: a key may be bound to a layer** (`Keymaps::bind_keymap`, `Editor::bind_keymap`,
  `Ed::bind_keymap`). The keys after it are looked up in that layer's bindings whether or
  not the layer is enabled, as Emacs's prefix keymaps; binding or unbinding through the key
  (`C-c p f`) changes the layer under it, as `keymap-set` does in the keymap under a prefix.
  A key bound to a layer that does not exist is an empty prefix. Chains end after 8 layers.
  `where-is` follows such keys. Lookup still does not allocate.
- **Decision: command remapping is a layer's** (`Keymaps::remap`): a layer remaps `from` to
  `to`; wherever the layer applies, a key that would run `from` runs `to`. The remapping is
  chosen among layers exactly as a binding is (`pick_by`: precedence, innermost node,
  newest), applies once (as Emacs's), and also to the self-insert fallback. It is written
  as Emacs's `keymap-set` takes it, `"<remap> <kill-line>"`, or `"[remap kill-line]"`
  (`KeyTarget::parse`), wherever a key is taken: `Ed::keys`, `bind_key_str`, the Lisp's
  `keymap-set`/`keymap-unset` (no protocol change: the key is a string). `describe-key`
  says "remapped from kill-line by layer L", `describe-command` "Remapped to",
  `where-is` of the target lists the keys of the command remapped, `command_remapping`
  is Emacs's `command-remapping`. Reverted by `reload-init` as the Lisp's bindings are.
- **Decision: `Ed::unbind_key(layer, key)`**, Emacs's `keymap-unset`, for keys and
  remappings. Symmetric with binding: a package's unbinding is recorded and put back when
  it is disabled, if nothing else was bound there since; its keymap keys and remappings are
  taken back.
- **Decision: use-package.** `#:bind` takes `[remap CMD]` keys and bind-key's `:prefix-map
  MAP :prefix KEY [:menu-name NAME]`: the declaration makes the layer MAP (enabled
  nowhere), binds KEY to it in the `:map` layer, labelled NAME for which-key, and the keys
  after it until the next `:map` or `:prefix-map` bind in MAP. `#:bind-keymap` (and
  `#:bind-keymap*`) binds a key to a keymap the package makes: typing it loads the package
  (as a stub command would), the keys typed meanwhile wait in `pending` and are read again
  through the session's key path once it has loaded (`take_replay_keys`, as use-package's
  `unread-command-events`). `C-g` stops the wait; so does the trust question, which takes
  the keys from there (type it again after). `:filter`, `:repeat-map` and the rest are
  still refused as syntax errors. The wire's BINDS entries gain a fourth (and fifth) part.
- **Alternatives:** copying a prefix map's bindings into the parent layer (a later
  `keymap-set` in the map would not show); remapping as a rewrite at bind time (a mode
  turned on later would not remap); a protocol message to bind a key to a layer from Lisp
  in general (not done: use-package covers the common uses; see the corner).
- **Corners:** the control Lisp has no general `(keymap-set LAYER KEY KEYMAP)` yet (only
  through use-package and the Rust API); which-key lists the command a key is bound to,
  not what it is remapped to.
- **Tested:** `core/src/keymap.rs` (layers under keys, missing layers, remapping),
  `core/tests/use_package_keywords.rs` (`a_bind_keymap_key_loads_the_package...`,
  `keys_waiting_for_a_keymap_stop...`, `prefix_maps_and_remaps_of_a_declaration`),
  `packages/api/tests/api.rs` (`unbinding_remapping_and_prefix_maps_go_back_with_the_package`),
  `lisp/control/tests/control-test.rkt` (what the macro sends, and its refusals).

## 0101 Programs are the owner's to name: no `allow_program`, settings of kind `Program`

- **Date:** 2026-11-19
- **Context:** `Ed::allow_program(package, program)` (0090) let any package grant itself,
  or another, any program. The owner's rule: code runs only with his trust.
- **Decision:** a native package's principal may run exactly:
  1. its manifest's `programs` and `program_paths`, granted when it is enabled: the
     builtin list and the front end that registers packages are the owner's build, so
     registration is the owner's policy; disabling the package takes them;
  2. what its settings of the new kind `SettingKind::Program` (or a list of them) name, as
     the owner set them, and what such a setting of another package lends it
     (`SettingSpec::programs_for`: helia's `executable` is also the `lsp` package's server).
  The list is worked out again (`Grants::set_core`) whenever the package is enabled or
  disabled and whenever such a setting changes, so an old value stops being runnable.
- **Decision: only the owner sets a program.** `Ed::set_setting` refuses a program setting
  (`not-granted`). In the core, a value whose origin is another's code is refused and names
  nothing: the new `SettingOrigin::Package(name)` is a `setopt` run by a Lisp command of a
  package `use-package` fetched or read (found from the `run-command`'s caller), or by the
  remote-control client. The owner's init files, his commands, the session and the front
  end set it.
- **Changed:** `allow_program` is gone; `Ed::may_run(package, program)` asks.
  `set_lsp_servers`, `set_agda_program` and `set_project_env` grant nothing: a server or
  program runs if the package may run it. helia's `executable` is a `Program` setting.
  `PACKAGE_API_VERSION` is 13. Tests that gave a package a made-up program grant it as the
  front end does (`grants().allow_core`).
- **Checked:** `packages/api/tests/facade.rs` fails when a package names a principal but
  its own (`Principal::Core("other")`) or uses `std::process`: the programs above are
  then all a package runs.
- **Threat model:** native packages are compiled-in code the owner chose, not sandboxed;
  this holds them, and their data (a project's file, a server's reply, a fetched package's
  `setopt`), to what the owner named. A package that broke the facade's rules on purpose
  is outside it, as before (the facade test is textual).
- **Alternatives:** a trust prompt for each program a package wants (it would ask about
  the owner's own settings); delegation between packages at run time (the facade does not
  know which package calls, so a lender could not be checked).
- **Tested:** `core/tests/grants.rs` (`a_program_is_granted_by_the_owners_setting...`),
  `core/tests/use_package_keywords.rs` (`a_fetched_packages_code_cannot_name_a_program...`).

## 0102 Progress reporters and cancellation tokens

- **Date:** 2026-11-19
- **Context:** a native command could not be cancelled, nor a remote request's native
  work; long jobs (fetches, version control) showed only in the echo area.
- **Decision:** `core::progress`. A `ProgressReporter` is Emacs's progress reporter
  (`make_progress_reporter(message, range)`, `update`, `set_message`, `done`), cheap to
  clone, updated from any thread, waking the editor when the percent or message shown
  changes; done when the last clone is dropped too. Each has a `CancelToken`
  (`is_cancelled`, `cancel`, `on_cancel(stop) -> OnCancel`): a job checks it between steps
  and hangs the kill of the child it waits on it. Native commands run on the editor's
  thread and return; their long work is on other threads, which the token reaches.
- **Who cancels:** a reporter remembers who made it. `C-g` (`keyboard-quit`) cancels the
  jobs of the owner's command just before it (he is still waiting; one run by a Lisp
  command is part of that command); a remote-control `cancel` those of its request;
  `M-x progress-cancel` any, by its message. A job started outside any command is the
  editor's: only `progress-cancel` stops it. So a fetch the owner moved on from is not
  stopped by an unrelated `C-g`.
- **The mode line:** `buffer_job` (the job segment) shows the buffer's own job (a language
  server's) or else the newest running reporter, "Package foo: cloning... 40% +1". A
  reporter with an empty message is not shown and still cancellable.
- **Used by:** use-package fetches (each git run is killed; the fetch fails "git clone was
  cancelled" and the store is as it was, as for a timeout); version control jobs (`git
  commit`, `jj git fetch` shown; refreshes hidden; git or jj killed, the command says it
  was cancelled); an exported search run again (`rg` stopped, the list kept).
- **Lisp:** `make-progress-reporter`, `progress-reporter-update` (with Emacs's SUFFIX) and
  `progress-reporter-done` in the control Lisp run the native commands of those names
  (no protocol change); a Lisp reporter is the invocation's and is done when it ends
  (`Editor::progress_invoke_ended`, from the host). Lisp commands are cancelled as before
  (`C-g` and `cancel` reach the runtime).
- **API:** `Ed::make_progress_reporter`, `progress_reporters`, `cancel_progress`;
  `edom_api::progress`.
- **Not done:** elisp-lite's own `make-progress-reporter`; the pickers' live searches,
  already stopped by leaving their prompt, have no reporter.
- **Tested:** `core/src/progress.rs`, `core/tests/progress.rs`,
  `core/tests/use_package_keywords.rs` (`a_fetch_shows_in_the_mode_line_and_progress_cancel_stops_it`),
  `packages/vc/tests/vc_menus.rs` (`a_job_shows_in_the_mode_line_and_c_g...`),
  `lisp/control/tests/control-test.rkt`.

## 0103 Remote control API 3: numbered events and buffer changes that chain

- **Date:** 2026-11-19
- **Context:** 0092 found changes between frames, so two changes in one frame were one
  event and a client could not tell what it had missed.
- **Decision:** an explicit coalescing contract rather than an event per change (the
  buffer's change is found where it is drawn, and a per-edit stream would cost the
  editor's thread work per keystroke for every client):
  - every event has `seq`, numbered per connection from 1, dropped events included, so a
    gap is exactly what was dropped; `dropped` says `count` and `last`;
  - `buffer-changed` has `since`: the `rev` of this client's previous event for the
    buffer (its rev at subscription for the first, `null` for a buffer made since);
    `rev - since` changes happened. Revs are tracked per connection;
  - commands and messages stay one event each; `mode-line` and `prompt` are states.
- **Version:** additions only, which the stability rules allow without a bump; it is 3 all
  the same, so that a client relying on the contract can check for it. `REMOTE_CONTROL_API`
  is 3, `_MIN` 1; `edom-ctl` speaks 3.
- **Tested:** `core/src/remote_control.rs` (numbering and the dropped notice),
  `tests/integration/tests/remote_control.rs` (`buffer_changes_chain_from_rev_to_rev...`).

## 0104 An Elisp library's `Package-Requires:` is fetched

- **Date:** 2026-11-19
- **Context:** 0083 counted only the libraries declared with use-package; the others were
  left to elisp-lite's loader, so `(use-package foo #:source ...)` of a library needing
  `dash` failed until the owner declared dash.
- **Decision:** when a fetched Elisp library names a library in `Package-Requires:`:
  - one elisp-lite has built in (`emacs`, `cl-lib`, `subr-x`, ...) is left out. The list
    is `lisp/elisp-lite/builtin-features.txt`, read by the core with `include_str!` and
    checked against elisp-lite's `features` and lazy features by a Racket test;
  - one the init declares is that declaration;
  - else the core setting `package-recipes`, `(("dash" "github:magnars/dash.el" ["PIN"])
    ...)`, straight.el's recipes written as `#:source`, says where it comes from: it is
    declared as a dependency, fetched, locked, asked about in the package's one trust
    question and loaded first, as `#:depends` with a `#:source` is (0083); its own
    `Package-Requires:` are resolved the same way;
  - a library in none of these is left to elisp-lite's loader, which says what is missing.
  The required version is checked as before.
- **Alternatives:** looking recipes up in MELPA's repository (a clone of thousands of
  recipe files, kept fresh; worth doing later behind the same setting); a list of sources
  built into edom (it would go stale, and it is code the owner did not choose).
- **Tested:** `core/tests/use_package_keywords.rs`
  (`an_elisp_librarys_package_requires_are_fetched_from_the_recipes...`),
  `lisp/elisp-lite/tests/builtin-features-test.rkt`.

## 0119 Guides, whose examples are tests

- **Date:** 2026-11-19
- **Context:** the references (`lisp-api.md`, `packages.md`, `keys.md`) say everything but
  give no path for someone coming from Emacs or Neovim, and nothing kept their examples
  true: `lisp-api.md`'s after-save-hook example called `buffer-name` where it fails.
- **Decision:** seven guides in `docs/guide/` (getting started, configuring, from Emacs,
  from Neovim, a Lisp package, a native package, trust), plain Markdown with an index.
  Their code cannot drift from edom:
  - every `racket` and `elisp` block is, line for line, part of a fixture under
    `tests/integration/fixtures/guide/`, and every Lisp cell of a table column headed
    `edom`; every `rust` and `toml` block is part of `packages/api/tests/guide/`, its test
    or `tests/integration/tests/guides.rs`. `guides.rs` checks this and loads each fixture
    into a session with the real runtime (as `~/.edom` through `find_owner_init` where the
    guide says so), checking what the guide says it does;
  - every table headed `Key | Where | Command` is checked against a fresh edom with no
    init (`core/tests/guide_keys.rs`, with `keys.md`'s places), and the Emacs keys guide 3
    calls missing are checked to be unbound;
  - the Lisp package `jot` is also published to a local git repository and fetched,
    trusted and loaded by `use-package` as guide 5 says; the native package `tally` is a
    module of `packages/api/tests/guide.rs`, against `edom_api` only.
  Blocks of other languages (`emacs-lisp`, `lua`, `sh`, `text`) are someone else's code
  or shell commands, and are not checked.
- **Small fixes found on the way:** `buffer-name`'s argument is optional, as Emacs's;
  `lisp-api.md` says a hook function reads buffers inside `with-current-buffer`, no longer
  lists `program` among `define-setting`'s types (the Lisp refuses it), and no longer says
  `q` records a macro.
- **Alternatives:** doctests in the Racket sources (the guides are prose for users, not
  API docs); extracting the blocks into files at test time (the fixtures then could not be
  read or run on their own, and a guide's excerpt of a larger file could not be checked).
- **Tested:** `tests/integration/tests/guides.rs`, `core/tests/guide_keys.rs`,
  `packages/api/tests/guide.rs`.

## 0115 The latency gate covers the paths added since it was set, through the engine

- **Date:** 2026-11-19
- **Context:** the keystroke bench (`edom-bench`, MTS criterion 7) was last run on
  2026-11-16, before prompts on threads, advice, hooks by name, modes with bodies,
  marginalia, remapping and prefix keymaps, progress reporters, use-package's lazy loading
  and the remote-control socket. Its scenarios type plain text and run two word commands,
  and its render stage draws the editor with a `Renderer` of its own, which leaves out
  what the window's `Engine` does before each frame (the syntax update, which-key).
- **Decision:** six scenarios more, each a case or three, in `bench/src/gate.rs`, driven
  through `petra::Engine` as the window drives it: a key, the engine's pump, then
  `Engine::submit_offscreen` (syntax update, scene, GPU submission). The measurement
  loop is the same for both kinds (`runner::Pipeline`), and so is the verdict:
  keystroke-to-submit p99 under 8 ms; the GPU wait is measured and not judged (F-10).
  - `advice-hooks` (real runtime, `bench/lisp/gate.rkt`): typing with a Lisp function on
    the buffer's own `post-command-hook` and `after-change-functions`; `C-f` with
    `forward-char` advised `:around` on every key (each key an invoke); typing with
    `upcase-word` advised `:before` and `:after`.
  - `keymap-layers`: 32 layers enabled in the buffer, each with a prefix keymap on `C-c k`
    and remappings, 200 more enabled nowhere; `C-c k a` goes through the newest layer's
    keymap to `forward-word`, which it remaps to `forward-char`.
  - `prompt-annotations`: `find-file` into a directory of 50,000 files on the real file
    system (made once under the temporary directory), three filters typed and erased,
    marginalia annotating the rows shown. The key that enters the directory is reported
    apart, as the case's command key.
  - `progress` (real runtime): typing while three reporters made in Rust are updated
    every millisecond from threads, then also while `bench-progress` reports from Lisp
    every 2 ms in the background.
  - `large-syntax`: typing in the middle of a 250,000-line (10 MB) Rust file highlighted
    by tree-sitter (the file size limit, 8 MB, raised for it).
  - `overlays`: typing in 10,000 lines with 50,000 ranges with faces, five a line: text
    colours, backgrounds and underlines.
  `--quick` makes them small (a 2,000-line file, 500 files) for the smoke test. The
  engine scenarios do not run on the null render stage of the unit tests.
- **Alternatives:** cases in `perf_bench` (an example with no verdict, no GC pauses and
  no Lisp); the bench's own render stage for the new cases (it would not run the syntax
  update, which turned out to be the cost in the large file).
- **Tested:** `cargo test -p edom-bench` (the smoke test runs every scenario quick);
  numbers in docs/design/measurements.md.

## 0116 A large directory is listed off the editor's thread for a file name prompt

- **Date:** 2026-11-19
- **Context:** `find-file` into a directory of 50,000 files: the key that typed `/` listed
  10,000 entries (`MAX_DIR_ENTRIES`), sorted and folded them on the editor's thread,
  7.4 ms (p50) of keystroke-to-submit, which put the case's p99 at 7.7 to 8.1 ms.
- **Decision:** `PathCompletion` lists a directory on the editor's thread up to
  `SYNC_DIR_ENTRIES` (1,000) entries. When there are that many, it offers them and
  starts a thread (`DirListings`) that lists the directory again, whole (up to the
  10,000 as before), sorted; when it is done, `poll_background` asks the open prompt's
  source again (`minibuffer_source_changed`), which takes the listing and matches it
  against what was typed meanwhile. A listing nobody took is dropped once no prompt is
  open. `Work::dir_entries_listed` counts the entries a thread lists.
- **Alternatives:** a dynamic prompt (candidates found and matched on a thread, as the
  project file picker does): the matching of 10,000 candidates per key costs about a
  millisecond on the editor's thread, so it was not needed for the gate; it is the way to
  lift the 10,000 limit. Listing with no first part (an empty prompt for a moment).
- **Not done:** the 10,000 limit stays: a directory with more offers the first 10,000 the
  file system lists.
- **Tested:** `core/tests/files.rs` (`a_large_directory_is_listed_off_the_editors_thread`:
  at most 1,000 entries listed on the editor's thread, counted; the rest arrive).

## 0117 One syntax budget per frame; a buffer slow to reparse reparses on a thread

- **Date:** 2026-11-19
- **Context:** `update_syntax` gave each shown buffer its own 2 ms (`SYNTAX_BUDGET`) on the
  editor's thread. After a keystroke in a 10 MB Rust file the incremental reparse takes
  about 2 ms (p50 1.9 ms, `edom-syntax`'s `measure` example): every key spent it, half the
  time to give up and parse again on a thread. Keystroke-to-submit p50 was 3.4 ms there,
  1.2 ms of it the frame; and four such windows could spend 8 ms.
- **Decision:** the shown buffers share one budget per frame. A buffer whose last reparse
  took more than half its budget, on the editor's thread or on a thread of its own,
  reparses on a thread straight away (`Syntax::is_slow`); a reparse there that is fast
  again brings it back. A first parse (no old tree) says nothing either way. The frame
  after a key in such a buffer draws the old tree's highlights moved by the edit; the
  thread's tree is drawn when it arrives.
- **Alternatives:** a smaller budget for large buffers (still spent on every key); no
  reparse on the editor's thread at all (a frame of lag in small files, where it costs
  0.1 to 0.3 ms).
- **Tested:** `syntax/src/tests.rs` (`a_slow_reparse_sends_the_next_to_a_thread`, with
  budgets of a nanosecond and a minute, not timed).

## 0118 A major collection after the init files load; counting a keystroke's messages

- **Date:** 2026-11-19
- **Context:** in `lisp-command` on the 10,000-line buffer, 9 to 23 of 40 word commands
  overran the 4 ms budget, went to the background and then lost to the next key
  (`stale`), and the case's p99 was 5.4 to 10.8 ms (2.9 ms on 2026-11-16). Measured alone
  the commands take 0.4 to 0.7 ms and two requests each; but each fresh runtime made one
  collection of 20 to 35 ms within its first hundred or so commands: the first collection
  of an older generation, which copies what the init files made (87 MB of heap; a major
  collection takes about 20 ms). The rest of the tail is the loaded machine.
- **Decision:** the runtime runs `(collect-garbage 'major)` once, right after it sends
  `ready`, while the core builds its first frame. The longest pause during the word
  commands went to about 1 ms; `lisp-command` prefilled p99 to 2.2 to 4.0 ms at load 6
  to 12. Ready is not later; a Lisp key in the first 20 ms after it waits for the
  collection.
  `LispHost::messages_sent` counts what the host sends, so a test can say that typing
  with edom's own init sends the runtime nothing.
- **Alternatives:** an incremental collector (Racket CS has none); a collection when the
  runtime has been idle a while (later, and it could land in a command all the same).
- **Not done:** a command that overruns its budget still loses to the keys typed after it
  (protocol, section 6: keys are not queued behind a background command). Queuing the
  keys typed in its buffer for a while, as Emacs runs a command before the next key,
  would make a slow command on a loaded machine succeed instead of failing `stale`.
- **Tested:** `tests/integration/tests/lisp_command_latency.rs`
  (`native_keys_send_the_runtime_nothing`; `measure_word_commands`, ignored, the
  measurement).
## 0105 A coverage corpus for elisp-lite: libraries people use, with their own suites

- **Date:** 2026-11-19
- **Context:** s.el, dash.el and tier 1 (C-14, C-21) pass, but they were chosen because
  they were small. For edom to be a next step beyond Emacs for people other than its owner,
  the measure has to be the Elisp people really use, and the target stays the Reference
  Manual's documented interface (decision 0016, the project brief).
- **Decision:** the corpus, fetched at pinned tags by `scripts/fetch-elisp.sh` into
  `third_party/` (never committed: all GPL), checked against `scripts/elisp.sha256`:
  - **libraries with their own ERT suites:** compat 30.1.0.0 (its suite tests the Emacs
    30 API itself, since elisp-lite claims 30.1 and compat then adds nothing), ts 0.3,
    xr (commit fc4d6b5, no tags), yaml.el 1.2.4, cond-let 1.1.5, llama 1.0.6;
  - **GNU Emacs 30.1's own suites** for the documented libraries elisp-lite provides
    itself: seq, map, pcase, subr-x, cl-lib, cl-seq, cl-extra, gv (from
    `test/lisp/emacs-lisp/`; they test elisp-lite, nothing of Emacs is loaded);
  - **load-only**, packages without suites, to see how far they get and what they call
    that is missing: orderless 1.8, consult 3.10, transient 0.13.9, magit-section 4.7.2.
  The per-suite pass rates are in `docs/design/measurements.md`, the floors in
  `lisp/elisp-lite/tests/suite-test.rkt`, the honest summary in `docs/notes/porting.md`.
- **Alternatives:** more utility libraries of the s/dash kind (they would pass and say
  little); MELPA's top downloads wholesale (most need display, windows and processes, out
  of tier 1, so they measure the wrong thing); Emacs's `test/src/*-tests.el` for the C
  primitives (many test implementation details; worth adding file by file later).

## 0106 The suite harness: table-driven, and ERT as Emacs runs it

- **Date:** 2026-11-19
- **Decision:** `lisp/elisp-lite/suite.rkt` describes each suite as data (directory,
  features, dependencies, test files); `tools/run-suite.rkt` runs one, several, `all`,
  `suites` or `load-only`. A library that fails to load, or a test file the reader rejects
  part-way, is counted (its tests fail) rather than ending the run. As Emacs runs tests:
  a test with `:expected-result :failed` passes when it fails; tests tagged
  `:expensive-test` are left out, as `make check` leaves them out, and counted out of
  scope; `load-file-name` is the test file while it is read; the file's
  `read-symbol-shorthands` apply. ts.el's tests hard-code its author's zone, so its suite
  runs with `TZ=America/Chicago`.
- **Out of scope** (`out-of-scope.rkt`, each with a reason) gained three kinds, all about
  implementation rather than documented behaviour: tests comparing closures with `equal`
  (llama: GNU Emacs 30's closure objects), tests of a macro's exact expansion or of an
  internal function (pcase, cl-lib), and two test defects in ts.el that fail in GNU Emacs
  too. Failures for want of display, windows, the minibuffer, processes or Org stay
  failures: they are documented behaviour tier 1 leaves out (C-21).
- **Alternatives:** running the suites in GNU Emacs to find the expected failures (a
  dependency on GNU Emacs, against the project brief).

## 0107 Libraries written in Elisp, loaded at start or by their first `require`

- **Date:** 2026-11-19
- **Decision:** much of what the corpus needed is library code, not primitives, and is
  clearer in Elisp: `lisp/elisp-lite/lib/` holds it, written from the manuals (C-12: no
  GNU source): `struct.el` (cl-defstruct), `seq.el`, `subr.el` (subr, subr-x, cl-lib,
  macroexp, advice, decoded times), `keymap.el`, `files.el`, `minibuffer.el` (completion
  tables) load with the prelude, because Emacs has them preloaded or elisp-lite already
  claims their features; `map.el` and `ert-x.el` load on their first `require`. A lazy
  library's text is read when elisp-lite starts, so that a guarded package's `require` of
  it reads no file. Start-up grew from about 97 ms to 110 ms (median of ten,
  `docs/design/measurements.md`); no per-keystroke work is added.
- **Alternatives:** everything in Racket (more code for the same behaviour, and no
  `pcase-defmacro`/`gv-define-setter` to build on); loading GNU's own seq.el and map.el at
  run time (they need cl-generic, and would make elisp-lite depend on fetched GPL code).

## 0108 Records and cl-defstruct

- **Date:** 2026-11-19
- **Decision:** a record (manual, "Records") is a Racket struct holding a vector whose slot
  0 is the type; `equal` compares slots, `type-of` gives the type, `aref`/`aset`/
  `copy-sequence` work, and it prints and reads as `#s(TYPE ...)`. `cl-defstruct` makes
  records (or lists and vectors with `:type`, tagged with `:named`) with keyword and BOA
  constructors, `:include`, `:conc-name`, `:copier`, `:predicate`, read-only slots,
  accessors that are `setf` places, `cl-struct-slot-value`, `cl-struct-slot-info` and the
  `cl-struct` pcase pattern; `cl-typep` follows `:include`. Metadata lives on the type's
  symbol (`cl-struct-slots`, `cl-struct-type`, `cl-struct-parent`).
- **Alternatives:** vectors with a tag (what Emacs did before 26; `vectorp` would be true
  and `type-of` wrong); EIEIO classes (out of tier 1).

## 0109 Advice is real

- **Date:** 2026-11-19
- **Context:** `advice-add` was a no-op, so a library that advised a function silently
  behaved differently; llama, transient and magit-section use `define-advice` at load.
- **Decision:** `advice-add` and `advice-remove` wrap a symbol's function with every
  documented HOW (`:around`, `:before`, `:after`, `:override`, `:after-until`,
  `:after-while`, `:before-until`, `:before-while`, `:filter-args`, `:filter-return`),
  innermost by `depth`; `define-advice`, `advice-member-p`, `add-function` and
  `remove-function` on places. The wrapper is in the symbol's function cell, so calls from
  compiled code see it. It changes elisp-lite functions only: edom's commands and keys are
  the core's, and a package's reach is still its guard's (C-15).
- **Not done:** advice on a function defined after the advice is added (Emacs keeps it;
  here the later `defun` replaces the wrapper).

## 0110 Time: every timestamp form, POSIX and database zones

- **Date:** 2026-11-19
- **Decision:** `time.rkt` implements the manual's "Time of Day" to "Time Calculations":
  timestamps in each documented form held as exact seconds; `decode-time`, `encode-time`
  (both calling conventions, fields out of range normalised, the DST flag honoured);
  `format-time-string` with its conversions, flags and widths; `parse-time-string` (ISO
  8601 first, then the older free forms); zones as offsets, `(OFFSET ABBR)`, POSIX TZ
  strings with daylight rules, and names read from the system's TZif files
  (`/usr/share/zoneinfo`, RFC 8536) and cached; local time is `TZ`'s zone when it is set
  (`setenv`, `set-time-zone-rule`), else the system's. Names are in English (the C locale).
- **Limit (superseded by 0120):** a guarded package that named a zone the cache did not
  hold yet could be refused the file by its guard, and the zone was then local time.
- **Alternatives:** Racket's `racket/date` alone (no zones but local and UTC); a tz
  database package (a dependency, and the system already has one).

## 0111 Keymaps are data; the global map also binds edom keys

- **Date:** 2026-11-19
- **Decision:** keymaps are the manual's lists, `(keymap (EVENT . BINDING) ... . PARENT)`,
  built and read by `define-key`, `keymap-set`, `lookup-key`, `define-keymap`,
  `defvar-keymap` and the rest (`lib/keymap.el`): new bindings in front, prefix keymaps
  made as needed, meta characters as ESC prefixes, `REMOVE`. A library's mode maps are
  therefore inspectable data, as in Emacs. Binding a named command in the global map
  still makes an edom key binding (C-09, C-14); other maps are not edom layers yet.
- **Alternatives:** keeping keymaps as recorded strings (what it was: `lookup-key` and
  every library that reads its own map failed).

## 0112 A failing macro expansion signals when the code runs

- **Date:** 2026-11-19
- **Decision:** when compiling a macro call signals an error, the compiled code signals that
  error when it runs, instead of the whole definition failing to load. GNU Emacs does the
  same: eager macro expansion falls back to lazy expansion. Tests that check a macro
  rejects bad input (`(should-error (## list %1 &1))`) depend on it.

## 0113 Symbol shorthands and the reader's other gaps

- **Date:** 2026-11-19
- **Decision:** the reader applies a file's `read-symbol-shorthands` (manual,
  "Shorthands"), found in its local variables section; reads `#N=`/`#N#` labels
  ("Circular Objects"); and gives `"\M-a"` in a string its meta character. `intern-soft`
  knows the symbols read so far (every Racket symbol is interned, so it cannot ask
  Racket); `put` adds a property at the end; `let` refuses to bind `nil`, `t` and
  keywords.

## 0114 Completion tables are data elisp-lite computes; reading input stays edom's

- **Date:** 2026-11-19
- **Decision:** `all-completions`, `try-completion`, `test-completion`, completion
  boundaries and metadata, the `completion-table-*` combinators, `completion-styles-alist`
  and the basic styles are in elisp-lite (`lib/minibuffer.el`), so that completion styles
  such as orderless load and compute matches. `completing-read` and the minibuffer itself
  remain edom's prompts and pickers (decision 0095), not elisp-lite's.
- **Alternatives:** leaving orderless to edom's native matching (decision 0049) only:
  that is what the owner uses, but a library that defines a completion style could not
  load at all.

## 0120 The system's time zone database is read with the runtime's authority

- **Date:** 2026-11-19
- **Context:** 0110 read a zone's TZif file under the guard of whoever named the zone. A
  guarded package's guard may refuse `/usr/share/zoneinfo`, and the zone then silently
  became local time: the same name meant different instants in different packages, with
  no error to say why.
- **Decision:** the fixed system directories of the database are read under the
  runtime's own guard (as `source-path.rkt` resolves links), for names made only of plain
  segments, so no name reaches outside them. The data is public and read-only, and what a
  package learns is a zone's offsets, which any program on the machine can ask for.
  `TZDIR`, which a package can set with `setenv`, is still read under the caller's guard,
  and a name that resolves nowhere is local time, as POSIX does.
- **Alternatives:** signalling an error when the guard refuses (correct but pointless: no
  owner would refuse the zone database, and every package naming a zone would have to
  ask); granting every package read access to the directories (a grant in every
  package's list for something that is not a capability); keeping the silent fallback.
- **Tested:** `lisp/elisp-lite/tests/coverage-test.rkt` ("time"): a zone not read before
  resolves under a guard that refuses every file.

## 0121 A hook's functions run as a command of their own (protocol 16)

- **Date:** 2026-11-19
- **Context:** the guides (0119) found that the commonest Emacs idiom,
  `(add-hook 'prog-mode-hook #'display-line-numbers-mode)`, had no equivalent: a hook's
  functions ran outside any invoke, so `run-command` was refused ("only init files may")
  and a mode could be turned on from a hook only by use-package's `#:hook`, for an enabled
  package. Emacs runs a hook's functions inside whatever ran the hook, with every power a
  command has.
- **Decision: a hook's run is an invoke.** To a version 16 runtime the core sends every
  `hook` with handlers together with an invoke id it chose for this run, and the buffer
  current for it (0122). The runtime runs the functions as it runs a command's body (a
  backend of the buffer with that invoke, the core backend, the minibuffer reader, the
  process backend) and answers `done` when all have run. So a function edits (one undo
  step of its own: the command that caused the event has ended, and invariant 5 forbids
  waiting on Lisp inside it), runs commands, `setq-local`s, makes buffers and asks the
  owner, through the paths every command takes. The host keeps the run as a `Live` invoke
  that nothing waits for (no budget), serves its requests as any invoke's, and `C-g`
  (`cancel_background`) stops runs that go on. A function's failure is said in *Messages*
  and the echo area as Emacs's `Error in HOOK (FUNCTION): ...`, and the others run.
- **Decision: the run is held to `external`.** A hook's functions are the owner's code (an
  init file) or a package's he trusted; they are not the command whose event they hear,
  and Emacs lets them do anything a key does. Holding them to the causing command's class
  would make `post-command-hook` after `forward-char` unable to edit and would change what
  a hook may do with what happened to cause it. Invariant 4 stays: a program they start or
  a host they reach is the package's of the function that asks (the request's `package`,
  as outside a command), under its grants. Macros and agents, when they are held to
  confirmation (section 8), are held for the commands they run; a hook's functions are
  the owner's.
- **Decision: a command named in a hook runs as one.** `add-hook` takes a function or a
  command: its value, its quoted name, or `#'NAME`. The control language provides Emacs's
  `function`, which `#'` reads as: a function the file (or evaluated text) defines, else
  the command NAME, which need not exist yet. Each run of the hook runs the command with no
  arguments; a name ending in `-mode` with a prefix argument of 1, since Emacs's mode
  functions called from Lisp without an argument turn the mode on (use-package's `#:hook`
  did the same, 0081). `hook-functions` lists it by its name.
- **Decision: loops are cut as Emacs cuts them.** A command a Lisp command (or a hook's
  run) runs no longer makes Lisp's `post-command-hook` run (native subscribers still hear
  it, as before), and a Lisp batch no longer does either; the host runs it once a Lisp
  command a key or `M-x` started has answered `done` (it never ran for one before). So a
  `post-command-hook` function that runs a command does not run itself again. What the
  functions of `after-change-functions` change, by an edit or a command, is not reported to
  them again (`inhibit-modification-hooks`): the host drops those transactions' summaries.
- **Handlers run in the core's order** (a buffer's own first, then the global ones), not
  sorted by id as before, which put a buffer's own after global ones added earlier.
- **Alternatives:** running each hook function as an `invoke` of a Lisp command
  (`run-hooks`), waited for with a budget (every key with a `post-command-hook` function
  would wait for a round trip, and the hook's order around prompts would need the same
  parking anyway); allowing `run-command` outside an invoke for hooks (no undo step, no
  effect class, no principal to hold it to); holding a run to the causing command's class
  (above); joining the causing command's undo step (it has ended; reopening a closed group
  would let a late hook's edit merge into whatever the owner did next).
- **Not done:** `kill-buffer-hook`'s functions see a buffer that has gone (the core does not
  wait for the Lisp before a kill); process callbacks still run outside an invoke; `DEPTH`.
- **Tested:** `lisp/runtime/tests/tree-test.rkt` (a run's functions see its buffer, edit it
  as the run's invoke, a failing one's edit is dropped, a command named in a hook runs),
  `lisp/runtime/tests/client-test.rkt` (a failure in *Messages*), `lisp/control/tests/
  control-test.rkt` (`#'`, quoted names and command values in hooks), `core/tests/
  hooks_modes.rs`, `protocol` (the version 16 forms), `tests/integration/tests/
  hooks_modes.rs` (display-line-numbers-mode from text-mode-hook in the hook's buffer only;
  a find-file-hook function's edit, one undo step; post-command-hook once a command).

## 0122 The hook's buffer is current; a command runs in the buffer Lisp names

- **Date:** 2026-11-19
- **Context:** a hook's function had no current buffer: `buffer-name`, `buffer-list` and the
  buffer API failed outside `with-current-buffer`, where Emacs runs a buffer's hook with
  that buffer current. And `run-command` was refused (`not-current`) for any buffer but
  the one keys act on, so neither a hook nor `with-current-buffer` could turn a mode on in
  another buffer.
- **Decision:** every run of a hook names its buffer: the buffer the event's first argument
  names (`after-save-hook`, `find-file-hook`, a mode's hooks, `kill-buffer-hook`), the
  transaction's for `after-change-functions`, else the buffer current when the event fired
  (`post-command-hook`, `focus-in-hook`). `docs/reference/lisp-api.md` has the table.
  `run-command` in a buffer keys do not act on makes it current for the command (the core's
  `set_current`, as use-package's hook calls already did), and makes the old one current
  again unless the command went elsewhere itself; nothing is shown, as Emacs's
  `with-current-buffer`. While a prompt is open the minibuffer stays current and such a
  request is still `not-current`. `with-current-buffer` in a command or a run now gives its
  body the core backend of its buffer too, so commands it runs run there.
- **Alternatives:** showing the buffer to run the command (changes the windows the owner
  sees); keeping `not-current` and having hooks switch buffers themselves (every hook
  function would `switch-to-buffer` and back).
- **Not done:** a killed buffer for `kill-buffer-hook` (0121).
- **Tested:** `core/tests/hooks_modes.rs` (a command in another buffer, the old one current
  again, refused during a prompt), the integration tests of 0121.

## 0123 Minor modes as Emacs's: a body in the command, on and off hooks, the mode's name

- **Date:** 2026-11-19
- **Context:** a `define-minor-mode` body ran from `NAME-hook`, between commands: it could not
  edit, `setq-local` or run commands, and macro hygiene hid the `buffer` argument. There
  was no `NAME-on-hook`, `NAME-off-hook`, `:after-hook` or `:init-value`, and the mode's
  name meant nothing in Lisp.
- **Decision: the body runs as part of the command that turns the mode on or off**, as a
  major mode's does (0078): `define-mode` takes `(body #t)` (protocol 16); `set_mode` notes
  the body due, and the native command's outcome is the runtime's `run-mode-body MODE
  BUFFER`, which now runs a minor mode's body too, with the buffer current. A mode turned
  on by its setting outside a command has its body run by the front end, as a major mode's.
  The body runs before the hooks, as Emacs's; a mode with a body has a `reversible`
  command.
- **Decision: Emacs's hooks and keywords.** `NAME-on-hook` and `NAME-off-hook` (with the
  buffer) follow `NAME-hook` for every mode, native or Lisp. `:after-hook FORM` runs after
  them, last (a function on both, marked to run after the others). `:init-value #t` makes
  a global mode on from the start without its body; for a buffer's mode the core refuses
  it, since every buffer, made later or not, would need the mode on and its layers
  enabled. `:keymap` takes a layer's name or Emacs's list of bindings; `:global` is
  `#:global?`'s Emacs name. `:variable` is a syntax error: the core keeps a mode's state.
- **Decision: the mode's name** in the file that defines it reads whether the mode is on in
  the current buffer (Emacs's mode variable), and `(NAME)`, `(NAME 1)`, `(NAME 0)` run its
  command, `(NAME)` turning it on; `#'NAME` is the command. `buffer` is bound in the body.
- **Alternatives:** running the body from the hook inside the hook's run (0121): it could
  then edit, but after the hook's other functions and in an undo step of its own, and a
  buffer's own `NAME-hook` functions would run first; a Lisp command per mode (a hidden
  command per mode, and a native setting could not turn it on without a round trip, as
  0057 found).
- **Tested:** `lisp/control/tests/control-test.rkt`, `core/tests/hooks_modes.rs` (body due,
  on and off hooks, init value, refused for a buffer's mode),
  `tests/integration/tests/hooks_modes.rs` (body edits, `setq-local`, the order body,
  on-hook, after-hook), `tests/integration/tests/lisp_hooks.rs`.

## 0124 A minor mode's keymap: layers for the input states, above the major mode's

- **Date:** 2026-11-19
- **Context:** a minor mode's layer was one layer at the buffers' precedence (100), tied
  with major modes' and below evil's states, so a minor mode could not bind `g j` in normal
  state, and nothing said it beat the major mode, as Emacs's `minor-mode-map-alist` beats
  the local map. Major modes had layers per state (0096).
- **Decision:** a minor mode's layer `L` (native `Mode::layer`, Lisp `#:keymap`) is defined
  at `MINOR_MODE_PRECEDENCE` (120: above the buffers' and major modes' layers, below
  `override-global-map` at 150 and evil), with `L/emacs`; `L/normal`, `/visual`, `/insert`
  and `/operator` at `MINOR_MODE_STATE_PRECEDENCE` (260: above the major modes' 250, below
  the input method's 270 and evil's leader at 300), as evil puts minor modes' state maps
  above major modes'. All are turned on and off with the mode. Every Lisp minor mode has a
  keymap, `NAME-map` unless `#:keymap` names another (0125). `evil-define-key` binds in a
  map's layer for a state.
- **Alternatives:** the minor mode's state layers at the major modes' precedence (newest
  wins, so a major mode defined after a minor mode would win); above evil's leader (the
  leader `SPC` would be shadowed).
- **Tested:** `core/tests/hooks_modes.rs` (precedence over the major mode, the normal state
  layer over evil's `g`, gone with the mode), `tests/integration/tests/hooks_modes.rs`.

## 0125 Emacs's names of keymaps name layers

- **Date:** 2026-11-19
- **Context:** Emacs users write `dired-mode-map`; edom's native modes' layers are `dired`,
  `dired/normal`, a Lisp mode's are whatever `#:layer` said. The owner's configuration uses
  the short names (`global`, `normal`, `leader`, ...) and strings.
- **Decision:** the keymaps keep aliases: `Editor::alias_layer` (and `Ed::alias_layer` in the
  package API, `PACKAGE_API_VERSION` 14) makes a name another name of a layer wherever a
  layer is named (binding, unbinding, labels, enabling, a key bound to a layer,
  describe), `ALIAS/STATE` resolving to `LAYER/STATE`; a layer of the alias's own name
  wins. The core declares `global-map` and evil's `evil-*-state-map`; each native package
  its modes' (`dired-mode-map`, `magit-mode-map`, `git-rebase-mode-map`,
  `majutsu-mode-map`, `majutsu-op-log-mode-map`, `bookmark-bmenu-mode-map`,
  `wgrep-mode-map`, `helia-mode-map`, `agda2-mode-map`), and the core's (`help-mode-map`,
  `Custom-mode-map`, `undo-tree-visualizer-mode-map`, `vterm-mode-map`,
  `xwidget-webkit-mode-map`, `eww-mode-map`, `pdf-view-mode-map`). Every mode with a layer
  `L`, major or minor, makes `NAME-map` another name of `L`. Lisp's `define-derived-mode`
  and `define-minor-mode` give a mode the layer `NAME-map` when they name none, as Emacs's
  macros make one. In the control Lisp a bare symbol ending in `-map` names that layer
  (`(keymap-set dired-mode-map "h" ...)`), and `#:keymap`/`#:layer` take one.
- **The owner's configuration** (`~/dotfiles/edom/*.rkt`) uses only the short names and
  `global`; nothing it names changed, and every old name stays.
- **Alternatives:** renaming the native layers to Emacs's names (every package's constants,
  the context-layer services and the owner's muscle memory of `C-h m` would change for a
  name); aliases in the Lisp only (a string `"dired-mode-map"`, describe-key and
  use-package's `:map` would not know them).
- **Not done:** distinct keymaps for magit's views (`magit-status-mode-map` and the others
  share `magit`'s layer, so only the parent's name is an alias).
- **Tested:** `core/tests/hooks_modes.rs` (an alias and its states bind in the layer, a real
  layer of the name wins), `lisp/control/tests/control-test.rkt` (`-map` names,
  `evil-define-key`), `tests/integration/tests/hooks_modes.rs` (`dired-mode-map`).

## 0126 A refused registration is said in *Messages*, with its file and line

- **Date:** 2026-11-19
- **Context:** a `bind-key` to a layer nobody makes, an `add-hook` of a hook that is not one,
  a mode the core refused: the runtime wrote `edom: bind-key ... rejected` to stderr, which
  the owner never sees.
- **Decision:** the runtime sends each refusal as a `message`, `FILE:LINE: bind-key "C-c x"
  in layer "nope" rejected: unknown-layer: ...`, where FILE:LINE is the top-level form of
  the file that was loading when the registration was made (the control language already
  notes each form, 0035; it now forgets it once the file has loaded, so registrations made
  later name only their file), or what the form said (a mode's definition). An init
  file's goes to the echo area and *Messages*; a guarded package's to *Messages* only, as
  protocol 16's `(echo #f)`. stderr still has it.
- **Alternatives:** a source location in every registration request (the core would format
  it; every request grows for the rare refusal); failing the form (a refused binding would
  stop the rest of the init file).
- **Tested:** `tests/integration/tests/hooks_modes.rs` (the fixture's refused binding, with
  its line), `protocol` (`echo`).

## 0127 The product's source is neutral: one user's setup is that user's init file

- **Date:** 2026-11-20
- **Context:** before publication, edom's source carried its first user's own setup: a
  `nix-rebuild` command (`sudo darwin-rebuild switch` in `~/dotfiles`) in
  `core/src/owner_keys.rs`, helia's notes root set by the shell to `~/notes`,
  his personal key table as the core's test fixture (pulled into the engine's sources by
  `#[path]`), an integration test that copied his real configuration from
  `~/dotfiles/edom`, and his names and entry titles in fixtures.
- **Decision:** what one person uses goes in that person's init file (`~/.edom`, 0035);
  the product keeps only what is generally useful, behind names anyone may use.
  - `nix-rebuild` is gone. What it did is the general command `terminal-run COMMAND-LINE
    [DIRECTORY [BUFFER-NAME]]`: the command line with the shell on a terminal in a trusted
    directory (asked otherwise), shown, so `sudo` asks there; while a run in that buffer is
    not finished it is shown again. An init file defines its own `nix-rebuild` with it.
    What was left of `owner_keys.rs` (`ignore`, `describe-char`, `rename-buffer`, killing
    the other buffers, the quit keys) is `misc_commands.rs`.
  - helia has no default notes root (`helia/default-root` is unset until an init file sets
    it); the shell looks for the `helia` program only when the init file did not name one.
  - `typst_reindent`, used only by helia's test of real entries, is helia's (test-only);
    the core keeps `typst_line_indents`, the Typst indent rule its `indent-region` uses.
  - The test key table is an example init file's keys (`tests/example-config`, the crate
    `edom-example-config`, a dev-dependency of the crates whose tests use it, with every
    package enabled); no crate reaches into another's tests by `#[path]` for it.
  - `tests/integration/tests/owner_config.rs` makes its own home directories; the test
    against a real configuration runs only when `EDOM_OWNER_CONFIG` names its directory.
  - Fixtures use neutral names and titles; comments say "the user" where they meant one
    person, and keep "the owner" where it is the principal (the owner of this edom, as
    against a package or a remote client).
- **Not moved:** the Agda input method stays in the core. The package API has no way for a
  package to add an input method: `InputMethod` is a closed enum (`Agda`, `TeX`) that the
  session, `set-input-method`'s completion and the mode line name; the tables are built,
  merged with the TeX rules they inherit and cached by core-private code (`InputTable`,
  `build_table`, the cache directory the host sets); and the key paths that compose
  (self-insert, terminals, web fields, the minibuffer) call the core directly. Moving it
  needs `register_input_method(name, title, loader)` in the API with a loader run on a
  worker under the package's principal, and the inherited table handed to it.
- **Alternatives:** scrub the personal values out at publication only (the source would
  still be one person's; the published tree would never be the tested one); keep
  `nix-rebuild` with a configurable directory and command (a command for one tool that
  `terminal-run` covers).
- **Tested:** `core/tests/terminal_run.rs` (was `nix_rebuild.rs`), `core/tests/key_table.rs`
  (was `owner_keys.rs`), `tests/integration/tests/owner_config.rs` with and without
  `EDOM_OWNER_CONFIG`.

## 0128 Packages that need one user's tools are off by default; use-package turns them on

- **Date:** 2026-11-20
- **Context:** every package compiled in was on (0039). Some do nothing useful without
  something most people do not have: helia needs the `helia` program and a notes tree,
  agda needs Agda, remote-control opens a way into the session from outside.
- **Decision:** `helia`, `agda` and `remote-control` are off by default
  (`Manifest::enabled_by_default = false`). `(use-package NAME)` of an edom package that
  is off enables it, as use-package loads a package in Emacs; `reload-init` turns it off
  again when the init no longer declares it, as it puts back a package a `#:disabled`
  declaration turned off. `M-x package-enable` still works. The others stay on: magit, jj
  and vc, lsp, dired, envrc (which still acts only once `envrc/on` is set), jinx (the
  system's spell checker), marginalia, wgrep, and bookmarks, whose sync is off until a
  `bookmarks/sync-url` is set and whose imports run only when asked.
- **Alternatives:** split bookmarks' sync and imports into packages of their own (they
  share the bookmark list and its file; nothing runs until set or asked); turn off every
  package and let the init list them (a fresh edom would have no magit or dired).
- **Tested:** `edom_example_config::enable_all_packages` in the tests that drive every
  package; `tests/integration/tests/owner_config.rs` checks that a configuration with
  `(use-package helia)` and `(use-package agda)` keeps every key of `docs/notes/owner-keys.md`.

## 0129 edom's own init binds no `C-c` letter and needs nothing fetched

- **Date:** 2026-11-20
- **Context:** the default init (`lisp/init/main.rkt`) carried the MTS demonstrations:
  `upcase-word` on `C-c u`, `snake-case-word` and `reverse-words-line` over s.el and dash.el
  on `C-c s` and `C-c d`, and the page commands on `C-c z`, `C-c n`, `C-c p` and `C-c o`.
  Emacs reserves `C-c` with a letter for users, and a fresh build without the GPL
  libraries fetched said at every start that the init had failed.
- **Decision:** the demonstrations are examples, in `lisp/examples/` (`main.rkt` requires
  `commands.rkt`, `elisp-commands.rkt` and `page-keys.rkt`), which the tests and the bench
  load explicitly after the default init (`edom_lisp_host::EXAMPLE_INIT`; the integration
  tests' `example_init_files`). The app never loads them. The page commands stay in the
  default init, with only `] ]` and `[ [` in evil's normal state on a page; the rest are
  reached with `M-x`.
- **Alternatives:** keep them on other keys (any key edom picks is one a user may want;
  they demonstrate the MTS, not features); load the Elisp example only when s.el is
  present (the default init would still bind `C-c` letters).
- **Tested:** `lisp/runtime/tests/main-test.rkt` (the default init loads without failure and
  binds no `C-c` letter), the MTS tests through the examples.

## 0130 Positions are 1-based in the control Lisp, as Emacs's

- **Date:** 2026-11-20
- **Context:** the control Lisp has Emacs's names (`point`, `goto-char`, `point-min`) with
  0-based positions, so `(goto-char 1)` went to the second character and every Emacs habit
  was off by one. elisp-lite already counted from 1 and converted.
- **Decision:** every position the control Lisp takes or answers is 1-based: `point`,
  `point-min` (1), `point-max` (length plus one), `goto-char` (kept in the buffer, as
  Emacs's), `delete-region`, `buffer-substring`, `char-after`, `char-before`,
  `get-text-property`, `word-at`, `scan-forward`, `scan-backward`, `region-beginning`,
  `region-end`, the `r` and `d` interactive codes, `element-start`, `buffer-position-at`,
  `buffer-offset-of`, the match data and every function of the library (decision 0139). The
  conversion is at the boundary in `lisp/control/main.rkt` (`pos`, `off`); runtime/api.rkt
  and the protocol keep 0-based offsets. A node's offset in the tree stays the tree's.
  `buffer-text-property` is gone: `get-text-property` is Emacs's name.
- **Alternatives:** keep 0-based and document it (the Emacs name would mean something
  else); convert in api.rkt (elisp-lite converts itself and would convert twice).
- **Tested:** `lisp/control/tests/control-test.rkt` (the buffer API, word-at, scans,
  save-excursion, the readers), the integration fixtures (round-trips, emacs-pieces).

## 0131 `format`, `message` and `error` take Emacs's directives

- **Date:** 2026-11-20
- **Context:** `message` and `format` were Racket's (`~a`, `~s`): an Emacs name with another
  language's mini-language.
- **Decision:** `lisp/control/format.rkt` is Emacs's `format`: `%s` (princ), `%S` (prin1),
  `%d`, `%o`, `%x`, `%X`, `%c`, `%f`, `%e`, `%g`, `%%`, with flags, width, precision and
  field numbers. `message`, `error` and `user-error` use it; `(message nil)` clears the echo
  area. Values print as Emacs prints them: `#f` and `'()` as `nil`, `#t` as `t`, a list as
  `(a "b")` with `%S`. Racket's `error` (`(error 'sym "~a")`) is not provided.
- **Alternatives:** keep both under two names (two ways); translate `~a` too (a `~` would mean
  something in an Emacs format string).
- **Tested:** `format.rkt` through `control-test.rkt` ("message says a line"), the fixtures.

## 0132 What is false: `nil` is `'()`, and both it and `#f` are false

- **Date:** 2026-11-20
- **Context:** `nil` and `t` were unbound, and Racket's `if` takes `'()` as true, so an Emacs
  reader's `(when (seq-filter ...) ...)` ran on an empty list.
- **Decision:** `nil` is `'()` and `t` is `#t`. The language's conditionals (`if`, `when`,
  `unless`, `cond`, `and`, `or`, `not`, `null`, `while`) and the library's predicates take
  `#f` and `'()` as false, anything else as true. `if` is Emacs's: without an else it is nil,
  and its else is a body. Functions answer `#f` for "no" and `'()` for an empty list; a
  setting takes the symbols `nil` and `t` in quoted data as `'()` and `#t`. The rule is
  written once, at the top of docs/reference/lisp-api.md.
- **Alternatives:** `nil` as `#f` (then `'()` is true, not Emacs's); leave Racket's truth
  (Emacs names, Racket meanings).
- **Tested:** `control-test.rkt` ("truth: nil and #f are false").

## 0133 A package's setting is `PACKAGE-NAME`, as Emacs names options

- **Date:** 2026-11-20
- **Context:** package settings were `helia/author`, `lsp/server-programs`: a slash no Emacs
  option has. An Elisp `defcustom` became `s/s-style`.
- **Decision:** a package's setting is named `PACKAGE-KEY` everywhere the user sees one
  (`setopt`, `C-h v`, `list-settings`, `#:custom`, `symbol-value`, the packages query,
  remote control) and in the Rust API (`ed.setting("helia-author")`). The core keeps native
  packages' values by package and key and finds the package of a name with
  `Editor::split_setting_name`: the longest package name, native, Lisp or declared with
  `use-package`, that the name starts with and a dash, preferring one that has the key. A
  control Lisp package's `define-setting KEY` is `PACKAGE-KEY` (a name already prefixed
  keeps it), and another package's prefix is refused; an Elisp option keeps its own name and
  belongs to the package whose file defined it. A name of no known package is no setting
  (an error, as before for the core's), so set a fetched package's setting after its
  `use-package`. Renamed keys: jinx's `language` is `jinx-languages` (jinx's name, space
  separated; the system checker uses the first), bookmark's `file` is
  `bookmark-default-file` (bookmark.el's). PACKAGE_API_VERSION is 15.
- **Alternatives:** keep the slash (no Emacs user writes it); store every setting by its full
  name (a native manifest declares keys; the split is one function).
- **Tested:** `core/tests/lisp_settings.rs`, `core/tests/settings.rs`,
  `tests/integration/tests/lisp_settings.rs`, the packages' tests.
- **Revised by** 0156: jinx checks in every language of `jinx-languages`, not the first.

## 0134 Every mode is a function and a variable

- **Date:** 2026-11-20
- **Context:** a mode defined in a file was callable there, `(shout-mode 1)`; the core's and
  the packages' were not: `(run-command "global-display-line-numbers-mode" 1)`.
- **Decision:** the control Lisp's `#%app` and `#%top` make any name ending in `-mode` that
  nothing binds a mode: called, `(auto-fill-mode 1)` runs it with Emacs's argument (none,
  nil or a positive number on, zero or negative off, `'toggle` toggles); read, it says
  whether the mode is on in the current buffer. In a command or a hook's run the mode's
  command runs (its undo step); in an init file while it loads the mode's setting is set as
  `setopt` sets it, with the form's place, so that `reload-init` turns the mode off once the
  files no longer turn it on. `:keyword` symbols evaluate to themselves, as Emacs's.
- **Alternatives:** a `define-mode-function` per mode (the core's modes are not known when a
  file is expanded); always run the command (an init file's mode would stay on after its
  line is deleted).
- **Tested:** `control-test.rkt` ("a minor mode's name reads it and runs it").

## 0135 A package's switch is a global minor mode

- **Date:** 2026-11-20
- **Context:** `envrc/on`, `lsp/on` and `remote-control/on` were boolean settings where Emacs
  has modes (`envrc-global-mode`).
- **Decision:** the settings are gone and each package defines a global minor mode in its
  `enable`: `envrc-global-mode` (envrc.el's own name), `global-lsp-mode` (Emacs's
  convention for a mode on in every buffer, `global-NAME-mode`, as
  `global-display-line-numbers-mode`; lsp-mode has no global mode to borrow a name from),
  `remote-control-mode` (the package's prefix; Emacs's analogue is `server-mode`). Each is a
  command, a setting (`(setopt envrc-global-mode #t)` works) and a function, `(envrc-global-mode
  1)`. A package disabled takes its mode with it, and enabled again its mode is off until
  turned on. `Ed::remote_control_on` reads the remote-control state.
- **Alternatives:** keep the settings beside the modes (two ways); `server-mode` for remote
  control (a different program's name).
- **Tested:** `packages/envrc/tests/envrc.rs`, `tests/integration/tests/remote_control.rs`,
  `shell/tests/ctl.rs`, the owner's configuration test.

## 0136 A keymap is named by Emacs's symbol for it

- **Date:** 2026-11-20
- **Context:** layers had short names (`global`, `normal`, `terminal-insert`, `web`, `page`),
  strings (`"dired-mode-map/normal"`) and, since decision 0125, Emacs's names too: three ways.
- **Decision:** the control Lisp names a keymap only by Emacs's symbol: `global-map`,
  `override-global-map`, evil's `evil-*-state-map`, and `NAME-mode-map` of every mode
  (`vterm-mode-map` for terminals, `xwidget-webkit-mode-map` for web pages, `eww-mode-map`
  for rendered pages). A mode's keymap for one evil state is bound with `evil-define-key`,
  whose MAP may be a list (edom's; evil takes one). Strings and short names are refused,
  naming what is taken. `define-derived-mode` and `define-minor-mode` take `#:keymap` only.
  The core keeps its layer ids and shows Emacs's names: `describe-key` says `bound in
  global-map`, `C-h m` lists keymaps, `where-is` and `describe-function` name keys' keymaps
  (`Keymaps::display_name`). The leader has its own forms, `leader`, `leader-group`,
  `leader-unset`.
- **Alternatives:** keep the short names as conveniences (two names for each layer); expose
  `NAME-map/normal` symbols (not Emacs's; `evil-define-key` is how Emacs says it).
- **Tested:** `control-test.rkt` (configuration forms, keymaps by Emacs's names), the
  owner's configuration test, `core/tests/help.rs`, `core/tests/minibuffer.rs`.

## 0137 One spelling: keywords, use-package, and no tombstones

- **Date:** 2026-11-20
- **Context:** every rename had kept the old name as a syntax error naming its successor
  (`bind-key`, `set-font`, `package-set`, `add-hook!`, `process-send`, `node-info`,
  `hash-ref`, ...), and some forms had two spellings (`#:global?`, `#:layer`,
  `describe-command`). `use-package` took `#:custom ((x 1))`, an unknown keyword failed
  with syntax-parse's message, and `:bind` and `#:bind` both looked plausible.
- **Decision:** the tombstones and the "Names that changed" table are gone: an old name is
  an unbound identifier. One spelling of each keyword (`#:global`, `#:keymap`); the native
  `describe-command` is gone (`describe-function` describes commands). `#:` is for edom's
  own forms; Emacs's functions take Emacs's arguments, positional (`read-string PROMPT
  INITIAL HISTORY DEFAULT`, `completing-read PROMPT COLLECTION PREDICATE REQUIRE-MATCH ...`),
  with edom's extras as keywords (`#:category`). `use-package` refuses a keyword it does not
  take with the list of those it does, and says `:bind` is written `#:bind`; `#:custom`
  takes `(NAME VALUE ["comment"])` pairs one paren level deep, names as written
  (`foo-level`); `#:mode` adds to `auto-mode-alist` and loads the package as `#:modes` does;
  `#:demand #t` loads at once, `#:defer #t` only by a trigger (a `use-package-declare`
  argument, LOAD). `setopt` takes several pairs. Commands are named by symbol in the docs
  (`(run-command 'find-file ...)`); a string is still taken.
- **Alternatives:** keep the tombstones for a release (nobody depends on the API yet: the
  owner decided to break it now).
- **Tested:** `control-test.rkt` (the replaced names are unbound, use-package's keywords and
  refusals), `core/tests/use_package_keywords.rs`.

## 0138 Packages are named as the Emacs packages they stand for

- **Date:** 2026-11-20
- **Context:** the package `jj` had commands `jj-log`, `jj-dispatch` and modes
  `majutsu-log-mode`; `bookmarks` had `bookmark-set` beside `bookmarks-export` and the list
  command `bookmarks`.
- **Decision:** the jj porcelain is the package `majutsu` (crate `edom-majutsu`,
  `packages/majutsu`), as the Emacs package it follows, and its commands are majutsu's:
  `majutsu-log`, `majutsu-dispatch`, `majutsu-git-fetch-transient`, every `jj-X` is
  `majutsu-X`. Bookmarks are the package `bookmark` (crate `edom-bookmark`,
  `packages/bookmark`), bookmark.el's name: `bookmarks` is `bookmark-bmenu-list` (Emacs's),
  `bookmarks-X` is `bookmark-X`, its settings `bookmark-*`. Internal layer ids stay.
- **Alternatives:** rename only the packages (`majutsu` with `jj-` commands would not match
  its prefix); rename the modes to `jj-` (an Emacs user knows majutsu's names).
- **Tested:** `packages/vc/tests`, `packages/bookmark/tests`, `packages/builtin` (a
  package's crate is named as the package), the owner's configuration test.

## 0139 The control Lisp's library: Emacs's functions, the buffer's searched by the core

- **Date:** 2026-11-20
- **Context:** the control Lisp had no `/`, regexps, buffer search, line functions, hash
  tables, timers, faces, overlays or files: too small for a real package.
- **Decision:** `lisp/control/library.rkt` has Emacs's arithmetic (`/` truncating, `%`,
  `mod`, `1+`, `floor` answering integers), hash tables (`:test`), vectors, `sort`,
  seq.el's basics, strings, `string-match` and the match data with elisp-lite's Emacs regexp
  translator, and file names; Racket's `match` is re-exported (no `pcase`). The buffer's
  functions are in main.rkt: `re-search-forward` and the other searches, `looking-at`,
  `looking-back`, `replace-match`, the line functions, `put-text-property`,
  `add-face-text-property`, overlays, files and timers. A buffer of the core is searched by
  the core (protocol 17's `search`, `looking-at`, `looking-back` and the line queries, in
  `core/src/lisp_text.rs`, with the core's Emacs-regexp translator and the `regex` crate):
  the text is not copied to the Lisp. `case-fold-search` is a core setting, a buffer's own
  if set so. A buffer of the Lisp's own (`with-temp-buffer`) is answered by
  `lisp/control/text.rkt` the same way. Overlays are the core's ranges, made with native
  commands and read with the `overlay` query. Timers are the core's
  (`core/src/timers.rs`): the function is a handler of the event `timer-event-handler`,
  `timer-start` starts it, and when due the core runs that handler as a hook's run (an
  invoke, the current buffer current, budgeted); idle time counts from the last key; the
  engine wakes for the next timer. Files are read through the runtime's guard as the code
  that asks; `getenv` is refused to a guarded package.
- **Cut:** `defface` (faces are the themes' closed set; the engine draws known names, Emacs's
  `font-lock-*-face` mapped onto them), backreferences in buffer regexps (the `regex`
  crate has none), timers started from a process callback (no invoke to run
  `timer-start`), text properties in a temporary buffer.
- **Alternatives:** search in Racket over a copy of the buffer (a round trip of the whole
  text per search); timers as Racket threads (Lisp running when no invoke is, outside the
  budgets); a `fancy-regex` dependency for backreferences (a new dependency).
- **Tested:** `control-test.rkt` (the library's tests), `core/src/lisp_text.rs` and
  `core/src/timers.rs` unit tests, `tests/integration/tests/lisp_library.rs`.
- **Revised by** 0149: `defface` is back, over protocol 18's `define-face`; faces are a
  registry any package or init file adds to, not the themes' closed set.

## 0140 Emacs's editing keys without evil, in the core

- **Date:** 2026-11-20
- **Context:** with evil off edom had the motions by character and line, `C-k`, `C-y` and the
  `C-x` and `C-h` maps, and no word motions, no killing or copying of a region, no case,
  transposing, whitespace, paragraph or sexp commands, no `query-replace`. An Emacs user
  had to turn evil on to edit.
- **Decision:** `core/src/simple.rs` (the commands of Emacs's simple.el, written from the
  Emacs manual's description, not from GNU Emacs's source) defines them in the global layer,
  with Emacs's names and keys: `forward-word` `M-f`, `backward-word` `M-b`, `kill-word`
  `M-d`, `backward-kill-word` `M-DEL` and `C-DEL`, `kill-region` `C-w`, `kill-ring-save`
  `M-w`, `upcase-word` `M-u`, `downcase-word` `M-l`, `capitalize-word` `M-c`,
  `upcase-region` `C-x C-u`, `downcase-region` `C-x C-l`, `capitalize-region`,
  `transpose-chars` `C-t`, `transpose-words` `M-t`, `zap-to-char` `M-z`, `just-one-space`
  `M-SPC`, `delete-horizontal-space` `M-\`, `back-to-indentation` `M-m`,
  `forward-paragraph` `M-}`, `backward-paragraph` `M-{`, `forward-sexp` `C-M-f`,
  `backward-sexp` `C-M-b`, `open-line` `C-o`, `comment-dwim` `M-;`. A word is letters and
  digits (Emacs's standard syntax table); kills in a row join one kill-ring entry, backward
  kills before it. Paragraphs are evil's `{` and `}` (blank lines), which is what Emacs's
  text paragraphs are; sexps are bracketed groups, strings and symbols. `zap-to-char` reads
  its character with a native `read-char`: the next key that types one. `comment-dwim` uses
  commentary's comment syntax. `upcase-region` and `downcase-region` are not disabled
  commands, as they are in Emacs.
- **With evil:** the global map applies in evil's states that do not bind a key, so these
  keys reach insert state too. Insert state gets evil's own `C-w`
  (`evil-delete-backward-word`) rather than `kill-region`, and motion state evil's `SPC`
  (`evil-forward-char`), which the leader shadows while it is `SPC`.
- **A Lisp command of the same name** (`upcase-word` in `lisp/examples/commands.rkt`)
  replaces the native one, as before; the native one now comes back when the Lisp forgets
  its commands (`reload-init`).
- **Alternatives:** leave them to an init file in Lisp (every Emacs user would write the same
  file); Elisp's simple.el through elisp-lite (GPL, and tied to the display).
- **Tested:** `core/tests/emacs_keys.rs`, `core/src/simple.rs`'s units.
- **Revised by** 0157: `M-}` and `M-{` also stop at lines of only blanks; `kill-line`
  takes a prefix argument; `kill-whole-line`; `kill-ring-max`.

## 0141 The mark and the region; one region for evil and Emacs

- **Date:** 2026-11-20
- **Context:** the region was evil's visual selection (decision 0095); without evil there
  was no mark.
- **Decision:** `core/src/region.rs`: every buffer has a mark, a buffer mark that follows
  edits, and a mark ring of 16 (`mark-ring-max`). `set-mark-command` (`C-SPC`, `C-@`) sets
  and activates it, pushing the old one; typed twice it deactivates it; `C-u C-SPC` jumps to
  the mark and rotates the ring. `exchange-point-and-mark` (`C-x C-x`, activating unless
  given an argument), `mark-whole-buffer` (`C-x h`), `mark-word` (`M-@`, extending when
  repeated), `yank` (the mark at the text's start), `M-<` and `M->` (a mark where point was,
  unless the region is active) set it. `transient-mark-mode` is a global mode, on: an active
  region is drawn, and `C-g`, any command that edits the buffer (the log grew for it during
  the command, or a Lisp command's batch edited it) and leaving evil's insert state
  deactivate it. The region commands use the text between point and the mark, active or
  not, as Emacs's do.
- **One region:** `Editor::selection_in` reports the visual selection in visual state and
  otherwise, with evil off or in insert state, the active region, as a `Selection` with
  `region: true` and an exclusive end. The renderers, the mode line's count,
  `region-beginning` and `region-end` (protocol 15's `region` query), `eval-region`, `s-c`,
  `s-x`, `s-a`, magit's and helia's region commands all see it. In normal state `C-SPC`
  starts a visual selection and in visual state `C-x C-x` is `o`, so the Emacs keys work on
  evil's region too. The control Lisp gains `region-active-p`; `use-region-p` is true only
  for a region that is not empty, as Emacs's is.
- **Alternatives:** a mark only while evil is off (two regions for every consumer to tell
  apart); the Emacs region in normal state too (evil's commands read the selection as "in
  visual state").
- **Tested:** `core/tests/emacs_keys.rs`, `engine/src/view.rs`'s
  `the_active_region_is_highlighted_without_evil`, `core/tests/command_keys.rs`.

## 0142 The leader and the localleader are settings; the leader under `C-c SPC`

- **Date:** 2026-11-20
- **Context:** the leader was `SPC` in normal and visual state, fixed, and unreachable
  without evil; modes had no leader map of their own.
- **Decision:** four settings (`core/src/evil/leader.rs`, EV-0031): `evil-leader-key`
  (`"SPC"`), `evil-leader-alt-key` (`"C-c SPC"`), `evil-localleader-key` (`"SPC m"`, Doom's)
  and `evil-localleader-alt-key` (`"C-c SPC m"`). The leader map stays in the layer
  `evil-leader` with its keys after `SPC`: there `SPC` stands for the leader, so
  `(leader "f f" ...)` and `(keymap-set leader "SPC f f" ...)` keep their meaning with any
  leader key. Another leader key leaves that layer off and binds the key, in the layer
  `evil-leader-key`, to what is under `SPC` in it: a key may now be bound below a prefix of
  a layer (`Binding::Under`), looked up, labelled and bound through as a key bound to a whole
  layer is (decision 0100). The alt key is bound so in the global map and in a terminal's
  insert state, replacing the terminal's own `C-c SPC` translation. A mode's localleader map
  is the layer `NAME/localleader` (`dired-mode-map/localleader` by Emacs's name), made when
  something binds in it (`(localleader dired-mode-map "x" ...)`); the localleader keys are
  bound to it in the mode's `/normal` and `/visual` layers and in its own, and which-key
  names them "Local leader". Changing a setting rebinds them all. No mode has a localleader
  map by default.
- **Why `C-c SPC`:** it is neither `C-c` and a letter (the user's, decision 0146) nor a key
  Emacs binds, and terminals already used it. Doom's `M-SPC` is Emacs's `just-one-space`,
  Spacemacs's `M-m` is `back-to-indentation`. **Why `SPC m`:** the leader map is Doom's, and
  so is this; `,` is evil's `evil-repeat-find-char-reverse`, which Vim users keep.
- **where-is** lists a leader command's leader keys, not each again under `C-c SPC`.
- **Alternatives:** rewriting every leader binding when the key changes (a later `leader`
  form would bind under the old key); a leader map layer without `SPC` (every binding and
  test of the leader layer would change).
- **Tested:** `core/tests/emacs_keys.rs` (`the_leader_*`, `a_modes_localleader_map_*`),
  `core/src/keymap.rs`'s units, `lisp/control/tests/control-test.rkt`.

## 0143 `evil-mode` is a global minor mode, defined from the start

- **Date:** 2026-11-20
- **Context:** evil could be turned off only by starting with `--emacs`, and the front end
  set it after the init files ran, so an init file could not choose.
- **Decision:** `Editor::new` defines evil's commands and layers, off (EV-0030), and the
  global mode `evil-mode` (`core/src/evil/toggle.rs`): `M-x evil-mode` toggles, an argument
  says on or off, `(setopt evil-mode #f)` and the control Lisp's `(evil-mode -1)` work, and
  `evil-mode-hook` runs. The shell sets its value from `--emacs` before the init files run,
  so they have the last word. Turned off, a visual selection becomes the active region;
  turned on, every buffer is in normal state and an active region becomes a visual selection
  over it.
- **Alternatives:** a per-buffer `evil-local-mode` as well (no use yet); keeping the flag
  authoritative (an Emacs user would need a shell alias).
- **Tested:** `core/tests/emacs_keys.rs` (`evil_mode_turns_evil_on_and_off_at_run_time`),
  `core/tests/evil.rs` (`a_new_editor_has_evil_off`).

## 0144 query-replace and the replacement commands

- **Date:** 2026-11-20
- **Decision:** `core/src/replace.rs`: `query-replace` (`M-%`), `query-replace-regexp`
  (`C-M-%`), `replace-string` and `replace-regexp` read what to replace and with what in the
  minibuffer (or take both from Lisp) and work from point, or on the active region. A
  query-replace reads keys itself, not through a prompt: the next key is looked up in the
  layer `query-replace-map` alone (`y` `SPC` replace, `n` `DEL` skip, `!` the rest, `.` this
  one and stop, `q` `RET` `ESC` stop, `?` help), and any other key ends it and is read as
  usual, as Emacs's does. Point is after the match, which is drawn with the face `match`.
  Every replacement one command makes is one undo step. Case folds when what is replaced
  has no upper-case letter, and then the replacement follows a match all in capitals or
  capitalized. Regexps are Emacs's, as `:s` reads them; in a replacement `\&` is the match,
  `\N` a group, `\\` a backslash. `occur` is not there: `search-lines` (`M-s l`) lists the
  matching lines.
- **Not there:** `^` (back to the previous match), `,` (replace and stay), `C-r` (recursive
  edit), `E` (edit the replacement), `\#` and `\?` in replacements.
- **Tested:** `core/tests/emacs_keys.rs` (`query_replace_*`), `core/src/replace.rs`'s units.
- **Revised by** 0157: a prefix argument replaces whole words; `Y` and `N`; the mark
  at the scope's start; `C-g` says `Quit`.

## 0145 A key bound to a keymap's name; evil's window map is a keymap

- **Date:** 2026-11-20
- **Context:** the terminal translated `C-c w` into the leader's `SPC w` for the owner's
  ghostel habit: a `C-c` letter in the core (decision 0146). Emacs binds such a key to a
  keymap: `(keymap-set term-map "C-c w" 'evil-window-map)`.
- **Decision:** evil's window map is the layer `evil-window-map` (below the global map, so
  where-is lists `C-w v` before its own `v`), reached through `C-w` in motion state and
  `SPC w` in the leader map. A key bound from Lisp to a name ending in `-map` that is a layer
  and no command is bound to that keymap. The terminal's translation is gone; the owner's
  init binds `C-c w` in `terminal-insert` to `evil-window-map`.
- **Tested:** `core/tests/windows.rs`, `core/tests/terminal.rs` (through the example keys).

## 0146 `C-c` and a letter are the user's; the core's keys move to `C-c C-` letters

- **Date:** 2026-11-20
- **Context:** Emacs keeps `C-c` and a letter for users ("Key Binding Conventions" in the
  Emacs Lisp manual), and decision 0129 took them out of edom's init. The core still bound
  them: terminals (`C-c c`, `n`, `o`, `b`, `s`, `v`, `k`, `e`), web pages without evil
  (`C-c f`, `F`, `i`, `I`, `r`, `m`, `t`, `y`, `p`, `b m`, `b t`, `b u`, `b s`) and pages
  (`C-c l`).
- **Decision:** they move under `C-c` and a control character, which the conventions give to
  major modes. Terminals: `terminal-new` `C-c C-t`, `terminal-other` `C-c C-f`,
  `terminal-switch` `C-c C-b`, `terminal-split-below` `C-c C-s` (and `C-c "`),
  `terminal-split-right` `C-c C-v` (and `C-c %`), `terminal-kill` `C-c C-q`,
  `terminal-send-escape` `C-c C-e`. Web pages: `web-hint` `C-c C-f`, `web-hint-new-buffer`
  `C-c C-o`, `web-focus-field` `C-c C-e`, `web-passthrough` `C-c C-a`, `web-reader`
  `C-c C-r`, `web-mark` `C-c C-v`, `web-yank-text` `C-c C-t`, `web-copy-url` `C-c C-w`
  (eww's `w`), `web-extension-popup` `C-c C-p`, the blocker's `C-c C-b m`, `t`, `u`, `s`;
  pages' `web-page-info` `C-c C-l`. The owner's ghostel keys go to his init (`~/.edom`), as
  the example config binds them. `core/tests/emacs_keys.rs` checks that no layer of a fresh
  edom, every package enabled, binds `C-c` and a letter.
- **Left:** the examples of guides 5 and 6 and `docs/reference/packages.md`, which show what
  a user's own package may bind.

## 0147 One capability broker

- **Date:** 2026-11-20
- **Context:** the capability system (invariant 4) was not one thing: the process choke point
  (with trust and grants inside it) lived in the pickers' state, the network and the
  background waker in the browser's, the file system and the secrets on the editor, and the
  trust and grants files and their questions in two more fields. A package reached them
  through seven `Ed` methods (`files`, `net_access`, `process_access`, `secrets`,
  `background_waker`, `trust`, `may_run`).
- **Decision:** `edom_core::broker::Broker`, owned by the editor, holds the file system, the
  network, the process choke point, the secrets, the waker, and the owner's trust and grants
  with their files and questions. Every access of the core goes through it
  (`self.broker.files()`, `.net()`, `.processes()`); a package's through `ed.broker()`, the
  one capability method of `Ed`. `Broker::may_run(principal, program)` asks the process
  check without starting anything. Only the editor changes what the broker reaches through
  (`Editor::set_file_system`, `set_fetcher`, `set_process_runner`, `set_process_policy`,
  `set_secrets`, `set_background_waker`). `PACKAGE_API_VERSION` 16.
- **Alternatives:** keeping the `Ed` methods as shortcuts beside `broker()` (two ways to the
  same thing); giving each package a broker narrowed to its principal (wanted, later: today a
  native package runs in edom's process and names its principal itself, so narrowing would
  not confine it).
- **No change in behaviour;** the tests are those of before.

## 0148 Packages define their own events and services

- **Date:** 2026-11-20
- **Context:** the events and services were closed lists in the core, and some named a
  package's own vocabulary: `vc-buffer` with `VcBuffer` and `VcBufferKind`, the core's types,
  so the core knew what a version control view is. A package could not define an event or
  a service for the packages built on it.
- **Decision:** the registry was already keyed by `TypeId`; each registration now carries
  its name and whether it is an event or a service, so nothing in the core lists them
  (`list-packages` and describe-variable read the names registered). The package API's
  `Hook` and `Provide` are traits a package implements for a type of its own (`NAME`,
  `Function`); the core's events implement them in the API, adapting the function to the
  core's handler. `Ed::run_hook::<E>` runs a package-defined event's subscribers, each as
  its package; `Ed::providers::<S>` lists a package-defined service's providers.
  `VcBuffer`, `VcBufferKind` and the service `VcBufferService` are `edom_vc`'s; magit
  provides it. What the core asked of them is three general services, which `vc` answers for
  every version control package's buffers: `DefaultDirectory` (a buffer that visits no
  file), `KeepInSession` (Emacs's `desktop-save-buffer`) and `BufferIcon` (the mode line's
  icon). `PACKAGE_API_VERSION` 17.
- **Kept in the core, as general extension points:** `Annotate` (what a prompt shows beside
  a candidate: Emacs's `annotation-function`, which marginalia is one provider of),
  `UrlCandidates` (pages the URL prompt offers; bookmarks are one provider) and `ExportBusy`
  (an export, a core feature, may not be listed again). The core asks each and they name
  no package. `VcHead` and the language server's `ServerStatus` and `LspStatus` move with
  the mode line's segments (decision 0150).
- **Alternatives:** an `Any`-keyed map of names to functions (no types; a typo is a silent
  miss); package events visible to Lisp's `add-hook` (wanted when a Lisp package needs one;
  the event's arguments would need a conversion to values).
- **Tested:** `packages/api/tests/api.rs` (`a_package_defines_events_and_services_*`),
  `packages/vc/tests/vc.rs`.

## 0149 Faces are defined, as Emacs's `defface` defines them

- **Date:** 2026-11-20
- **Context:** the faces the `face` property may name were a closed list in the renderer
  (`engine/src/leaf.rs`), which knew Agda's aspects and backgrounds, wgrep's deleted and
  skipped lines and the diff faces by name, and a second list in the core for
  `describe-face`. A package could not bring a face; the API cleanup cut the control Lisp's
  `defface` for lack of one.
- **Decision:** `core/src/faces.rs` keeps a registry of `FaceSpec`s: a name, a docstring,
  the face it inherits (`:inherit`), and a foreground, a background, italic and bold, each
  optional. A colour is relative to the theme (`FaceColor`): one of the theme's own by the
  name a theme file gives it (`error`, `diff-added`, a syntax face's `keyword`), a colour
  for light themes and one for dark (Emacs's display conditions), or a hue tinted into the
  theme's background only as far as keeps its text at 4.6:1 (Agda's problems). The core
  defines the syntax faces, the diff and section faces and `match`; a package defines its
  own in `enable` (`Ed::define_face`, gone when it is disabled): Agda its 38 aspects
  (`packages/agda/src/faces.rs`), wgrep its two. `Editor::face_table` resolves every face
  against the current theme, after inheritance, and keeps the table until the theme, the
  italic of constructs or a definition changes; the engine draws any face the table has
  (`Renderer::set_face_table`, each frame, a pointer compare when nothing changed).
  `describe-face` and `list-faces-display` list every face with its package.
- **The control Lisp's `defface`** (protocol 18, `define-face`): `(defface FACE SPEC DOC)`
  with Emacs's SPEC, `t` or `((background dark))` displays, and `:foreground`,
  `:background`, `:inherit`, `:weight` and `:slant`; the attributes edom does not draw
  (`:underline`, `:height`, `:box`, ...) are refused by name. Its faces go at `reload-init`.
- **Changed:** Agda's aspects inherit the syntax faces, so the italic of constructs reaches
  `agda-keyword` and `agda-comment` as it does `keyword` and `comment` (they were drawn
  upright before). The contrast test checks every face of every package on every built-in
  theme (`engine/src/view/tests/theme.rs`), not a list.
- **Alternatives:** faces as CSS classes in `ui.css` (the renderer draws buffer text
  itself, not through the stylesheet); one global table per theme computed in the engine
  (the core needs the colours for `describe-face` and marginalia too).
- **Tested:** `core/src/faces.rs`'s units, `packages/agda/tests/faces.rs`,
  `core/tests/faces_and_chars.rs`, `lisp/control/tests/control-test.rkt`,
  `lisp/runtime/tests/wire-test.rkt`, `tests/integration/tests/lisp_library.rs`.

## 0150 The mode line's segments are defined, and the renderer knows none

- **Date:** 2026-11-20
- **Context:** the renderer's mode line (`engine/src/modeline.rs`, `engine/src/view.rs`)
  built its right end from a closed enum of parts (`Misc`: the language server, envrc with
  its tones, the blocker, the profile, the extensions' badges, ...) by calling the editor's
  accessors for each, and its clicks (`engine/src/engine/clicks.rs`) named packages'
  commands: `magit-status` and `majutsu-log` for the branch, `lsp-restart`,
  `envrc-show-log`, `lsp-diagnostics`, `dired-jump`. The core kept `VcHead`, `LspStatus`
  and the services `VcHead`, `ServerStatus` and `DiagnosticCounts` for them, and
  `envrc-status` was a core command.
- **Decision:** a segment (`core/src/mode_line.rs`) is a name, a place (`Left`, after the
  buffer's directory and host; `Right`, before caffeinate's part and the mode), an order
  among those of its place, a priority (how long it stays in a narrow window, lower going
  first), and a function of the editor and the buffer that returns the pieces to show, each
  a `SegmentText`: text, a face (decision 0149), an icon `ui.css` draws, and the command a
  click runs. The core defines its own (`terminal-link`, `terminal-exit`, `history-marks`,
  `zoom`, `blocker`, `web-profile`, `web-extensions`, `input-method`, `line-endings`,
  `minor-modes`, `project`); a package its own in `enable`, gone when it is disabled:
  `vc`'s branch (left), `lsp-diagnostics` and `lsp` (right), `envrc` (right, in its faces
  `envrc-mode-line-on-face` and `envrc-mode-line-error-face`). The renderer draws whatever
  pieces there are, each a `segment` element with its icon and its face's colour, and a
  click on one runs the command its segment says (`ModeLinePart::Segment(name, index)`).
  The fitting of a narrow window drops the core's parts and the segments by priority, in
  the order of decision 0022.
- **What packages now say for themselves:** the branch's click is the porcelain's, through
  `edom_vc::VcStatusCommand`, a service `vc` defines (decision 0148) that `magit` answers
  for git (`magit-status`) and `majutsu` for jj (`majutsu-log`); without a porcelain the
  branch shows and a click does nothing. A click on a part the core draws runs what a
  package says through `service::ModeLineClick`, else the core's command: dired takes `dir`
  (`dired-jump`), whose core default is now `find-file`. `envrc-status` is the envrc
  package's command.
- **Moved:** `VcHead` to `edom_vc`, `LspStatus` to `edom_lsp`; the services `VcHead`,
  `ServerStatus` and `DiagnosticCounts` and `Editor::vc_head`, `lsp_status` and
  `lsp_diagnostic_counts` are gone. `PACKAGE_API_VERSION` 19.
- **Not done:** segments from the control Lisp (doom-modeline's `doom-modeline-def-segment`):
  wanted, over a protocol message that sends the pieces when they change rather than a
  round trip a frame; the owner choosing the order (doom-modeline's
  `doom-modeline-def-modeline`): the orders are the defining code's.
- **Alternatives:** keeping core features' parts built in the renderer and only packages'
  as segments (two mechanisms for one thing); a segment returning one string (the
  diagnostics are two pieces, each its own colour and click).
- **Tested:** `engine/src/view/tests/mode_line.rs`, `engine/src/engine/clicks.rs`'s units,
  `engine/tests/mode_line_clicks.rs`, `packages/lsp/tests/lsp.rs`, `packages/vc/tests/vc.rs`.

## 0151 The front end is the composition root; packages read the session, not flags

- **Date:** 2026-11-20
- **Context:** the Lisp host depended on every package (`Session::headless` and
  `StartingSession::finish` made `edom_packages::editor()`, and `edom_lisp_host` re-exported
  `edom_packages`), so the dependency graph ran from the host down to the packages, and the
  shell configured packages by name after the init files had loaded: it turned the lsp
  package on, set `bookmark-default-file` and `jinx-words-file` from its own paths (over
  what an init file set), looked for helia outside `PATH` and set `helia-executable`, and
  started helia's fetch.
- **Decision:** a `Session` is given its editor: `Session::headless(editor)`,
  `Session::with_lisp(config, editor)`, `StartingSession::finish(editor)`. `edom-lisp-host`
  depends on the core and the protocol only; the shell, the bench and the tests depend on
  `edom-packages` and make their editors (`packages/api/tests/facade.rs` checks that only
  front ends do). The shell makes the editor, says what kind of session it is and where it
  keeps its files, reads the trust file, then registers the packages, which read those as
  they are enabled:
  - `Editor::noninteractive` (Emacs's `noninteractive`): true in a new editor, false in the
    app's plain run. The lsp package's `lsp-global-mode` starts on where it is false (an
    init file's `(setopt lsp-global-mode #f)` now has the last word).
  - `Editor::user_data_dir` (Emacs's `user-emacs-directory`): the app's Application Support
    directory, `None` for a measured, scripted or timed run. The bookmarks (`bookmarks`) and
    jinx's words (`spell-words`) are kept there when their settings are unset, as the shell
    put them before; a setting an init file gives wins, where the shell's used to.
  - `event::AfterInit` (`after-init-hook`), run once the init files have loaded, or at once
    in a headless session. helia finds its program outside `PATH` there (HEL-0010), unless
    the setting names one other than `helia`, keeping what it found in its state rather than
    in the owner's setting (a package cannot name a program; the manifest's `helia`, by file
    name, is what lets it run), and fetches the notes' entries.
  The shell's `--bookmark-file` is gone: an init file's `(setopt bookmark-default-file ...)`
  is the way. `PACKAGE_API_VERSION` 20.
- **Changed:** a run with `--bench-keys`, `--script` or `--exit-after-ms` is noninteractive,
  so it starts no language server (it did); the trust file is read before the packages are
  enabled (it was read after the init files).
- **Alternatives:** an `edom-app` crate between the shell and the packages (the shell is
  the only app; a second front end would warrant one); flags that set any setting by name
  (`--setopt`; nothing needs one yet).
- **Tested:** `packages/api/tests/facade.rs` (`only_front_ends_know_the_package_list`),
  `core/tests/packages.rs` (`the_session_facts_*`), the packages' and the integration tests
  over the new constructors.

## 0152 Input methods are defined; Agda's is the agda package's

- **Date:** 2026-11-20
- **Context:** `InputMethod` was a closed enum of the core's, `Agda` and `TeX`, and the core
  read agda-input.el itself: it ran `agda --emacs-mode locate` (as its own principal, with
  `agda` on the core's list), evaluated agda-input.el's tweaks, and cached both tables. The
  editor server turned the Agda method on in prose it opened for a client.
- **Decision:** an input method is a name (`InputMethod`, `InputMethod::TEX`) defined with
  `Editor::define_input_method(InputMethodDef)`: its title, a line on what it is, the method
  it inherits, and a source factory, called on the editor's thread (as the defining package,
  so it reads that package's settings) to make an `InputSource`. The core reads every
  method's table on one thread, a parent's before its children's, each source's programs
  run as its package (`Principal::Core(NAME)`): the source's `stamp` says what the table is
  built from, and a cached table (`NAME-input.tsv` in the cache directory, the same files as
  before) whose stamp, joined with the parent's, matches is used as it is; otherwise the
  source `build`s its pairs, lent the parent's pairs in the parent's own order (built then
  if the parent came from the cache, as before), and the core caches the table. The core
  keeps TeX (latin-ltx.el and the character names), the trie, the cache format and the
  reader of Lisp data (`input_method::elisp`, public for packages). The agda package defines
  `Agda` over `TeX` (`packages/agda/src/input.rs`: agda-input.el's translation lists and
  tweaks, and the source that locates and reads it with the agda package's program), turns
  it on in Agda files, and takes it back when disabled. `agda` left the core's input-method
  principal. The editor server turns on the method the core setting
  `edit-server-input-method` names (unset: none); the owner's init sets it to `Agda` once
  this is merged (`(setopt edit-server-input-method "Agda")`), so it stays as it was. `PACKAGE_API_VERSION` 21.
- **Same as before:** the tables, their cache files and what describe says of their origin
  (`… agda-input.el and … latin-ltx.el (cached)`); the TeX table's cache stamp now holds
  TeX's own inputs only, so it is built once again.
- **Alternatives:** a loader that returns a finished table (the child could not take its
  parent's pairs in their own order, and a tweak that maps two keys onto one would order
  their translations differently); `default-input-method` for the editor server (it is
  also what `C-\` toggles, which the owner leaves unset).
- **Tested:** `core/src/input_method/mod.rs`'s units
  (`a_child_takes_its_parents_pairs_and_the_tables_are_cached`), `core/tests/input_method.rs`
  over a method of the tests' own, `packages/agda/tests/agda.rs`
  (`the_installed_agdas_input_table`, `the_agda_input_method_comes_and_goes_with_the_package`),
  `packages/agda/src/input.rs`'s units, `core/tests/edit_server.rs`.

## 0153 Tests: a binary per crate, a support crate, tiers, required skips, advisory timing

- **Date:** 2026-11-20
- **Context:** an audit of the tests before publishing. Each `tests/*.rs` file was a test
  binary of its own: 186 test executables, 9.1 GB of them in `target/debug/deps` (13 GB in
  `target/debug`), each linked again when a crate below changed. Worktrees sharing a target
  directory overwrite each other's binaries, and a binary built in one read the other's
  files through `env!("CARGO_MANIFEST_DIR")`. About 45 tests polled the wall clock in
  copies of `settle`/`until`/`wait_for`; about 20 asserted how fast something was; seven
  that failed on a loaded machine were skipped by name in CI. 80 GPU-gated and 11
  tool-gated tests printed `SKIPPED` and passed, so a run without jj or direnv passed
  without testing them. There were no tiers.
- **Decision:**
  - **One test binary per crate** with integration tests: `autotests = false`, and
    `tests/all.rs` declares a module per file (the files stay where they are). Run one
    file's tests with `--test all -- <file>::`. A test that runs itself as a child names
    itself with `edom_test_support::test_name(module_path!(), ...)`.
  - **`edom-test-support`** (`tests/support`, tests only): `manifest_dir!()` and
    `repo_root!()` compare the compile-time crate directory with the one cargo or nextest
    runs the test in and panic with "stale test binary: built for X, run in Y" when they
    differ; `bin!()` finds the crate's programs beside the running test binary; `TempDir`;
    with the `editor` feature `keys`, `type_str`, `EditorBuilder` and `wait_until`, which
    sleeps on the editor's background waker with one deadline (`EDOM_TEST_DEADLINE_SECS`,
    60 s) that bounds a hang and measures nothing.
  - **No test asserts speed** except through `timing_assert!`, which prints a miss and fails
    only under `EDOM_TIMING=1` (`just test-timing`, CI's advisory `timing` job). Flaky tests
    were made deterministic at their cause, not retried: helia's sync thread takes a manual
    clock (`set_helia_sync_manual_clock`, `helia_sync_advance`: `Order::Tick`), envrc's
    retry clock is injectable (`set_envrc_clock`), the fake runtime writes its pidfile and
    renames it, the terminal-grid test about atlases per scale gets a renderer of its own
    and the shared one is reset to frame 1 before each test, the nested-command test
    presses `C-g` once the inner command says it is in its body, the edit server's clients
    connect in order, and a remote-control test waits to its one deadline. Measurements
    that ran as tests are `#[ignore]`d and run by `just test-timing`.
  - **One skip policy**: `edom_test_support::skip(kind, why)` and `tool(kind, program)`.
    `EDOM_REQUIRE=gpu,jj,...` (or `all`) turns a skip of those kinds into a failure;
    `EDOM_SKIP_LOG` collects them and `scripts/skip-summary.sh` prints a line per binary.
    jj, direnv and cargo-nextest are in the dev shell; CI requires the tools it has
    (jj, git, rg, direnv, rust-analyzer, racket), not the GPU or the owner's own tools.
  - **Tiers**: `just quick` (unit tests, the protocol, Racket's reader and evaluator: no
    Racket process, pty, GPU or network), `just test` (everything hermetic, through
    cargo-nextest with groups for Racket, the GPU and ptys, `.config/nextest.toml`; the
    required tier and CI's), `just test-tools` (`EDOM_REQUIRE` for every kind),
    `just test-timing` (advisory).
- **Measured** (docs/design/measurements.md, 2026-11-20): `target/debug` 13 GB to 6.3 GB,
  test executables 186 (9.1 GB) to 58 (2.0 GB); a clean build of the tests 2 min 55 s to
  1 min 53 s; after touching `core/src/lib.rs` the workspace's tests rebuild in 55 s, not
  87 s. Touching one core test file costs 7.8 s instead of 1.2 s (the whole crate's tests
  compile again). The suite runs in 2 min 19 s under nextest against 5 min 20 s under
  `cargo test`.
- **Alternatives:** retries for flaky tests (they hide the cause); a test binary per area
  rather than per crate (more links for little); `#[ignore]` for every timing check (they
  would never run); cargo-fuzz for the reader (needs nightly; proptest is already a
  dependency and runs in every `cargo test`).
- **Tested:** `tests/support`'s units (a stale binary is named, temporary directories are
  apart, the skip log's lines), and every suite above passing under `cargo test` and
  `cargo nextest`.

## 0154 The latency gate waits for the GPU; text from an atlas; vello draws what changed

- **Date:** 2026-11-20
- **Context:** the performance study of 2026-11-20: the gate (MTS criterion 7) judged
  keystroke-to-submit and passed while the frames behind it were not drawn in time; with
  the GPU wait, prose, split windows and several gate cases missed p99 < 8 ms, most of it
  vello redrawing every glyph and every window each frame.
- **Decision:** the gate's verdict is keystroke-to-GPU-done (bench F-11). Windows' text is
  drawn from a glyph atlas by a pass of its own (EN-0021); vello keeps its frame and draws
  again only the part whose encoding changed (EN-0022). A line of megabytes is drawn
  through a window of its columns and a scene too large for the GPU is not drawn (EN-0020,
  already on main). Each is behind a switch for comparison (`EDOM_GLYPH_ATLAS=0`,
  `EDOM_DAMAGE=0`) and pixel-tested against the old drawing.
- **Alternatives:** keeping the verdict and reporting the GPU apart (what F-10 did, which
  hid the misses); a different renderer for text (vello's own hybrid CPU/GPU renderer is
  not released for wgpu 30); per-window textures composited by blits (a larger change to
  painting, and vello's fixed cost per render would be paid per window).

## 0155 The Lisp's searches look through windows of the rope; undo has Emacs's limits

- **Date:** 2026-11-20
- **Context:** the performance study (round 2): a search of protocol 17 copied the
  buffer's text up to its bound and compiled its regexp at every call, and a backward search
  found every match from the buffer's start to take the last; a `re-search-forward` loop
  over a 10 MB buffer cost 1.3 ms a search on the core's thread. The copy also began where
  the search did, so `(looking-at "^")` mid-line was true. The undo trees and the log of
  transactions grew without end, and a killed buffer's edits stayed in them.
- **Decision:**
  - A search copies a window of the text where it looks (`core/src/lisp_text.rs`):
    forward from where it starts, 16 KiB, doubling while it finds nothing (sliding past
    4 MiB); backward in doubling windows that end where it starts, from 256 bytes. A
    window begins a character early so that `^`, `\b` and the like see the character before
    it. A forward match is taken when it ends before its window does (else its `$` or `\b`
    may be one the edge made up), the window goes on past its start by 8 KiB and twice its
    length, and a window twice as large finds it again, so that a greedy match is followed
    as far as it goes. What can be missed: a match that starts earlier than the one found
    and runs past both windows. Backward searches and `looking-back` are exact.
  - `looking-back` takes the match that ends at point and starts latest, as Emacs's does
    without GREEDY (the control Lisp's temporary buffers answer the same way).
  - The 32 regexps used last are kept compiled, by pattern, case folding and form.
  - `query-replace` and the other replacement commands search the same way, with `^` and
    `$` at lines (they were at the start and end of the rest of the buffer).
  - `undo-limit` and `undo-strong-limit`, Emacs's names (`core/src/undo_limit.rs`): once a
    buffer's undo tree holds more than the strong limit, its oldest steps on the way to the
    current one go until the rest fit in `undo-limit`; the step reached is the new root, as
    a saved history is trimmed (FILES-0019). The defaults are 16 and 24 MiB, not Emacs's
    160 and 240 kB: the tree is saved and read back, and 16 MiB is what a saved history
    holds. Not while the visualizer or a prompt is open (their places name steps).
  - A removed buffer's undo tree goes, and its transactions keep their entries in the log
    without their text.
- **Not done:** the log's entries themselves (about 100 bytes each) are never dropped:
  ids are their places in it; a regex engine that walks the rope's chunks (regex-automata's
  lazy DFA, already built as part of `regex`, or regex-cursor) would make forward searches
  exact for any length.
- **Alternatives:** a cache of the copied text by revision (a revision is bumped after a
  transaction's changes, not with each, so it can be stale in between); a depth limit on
  undo trees (a step's size varies too much).

## 0156 jinx: every language, a bounded judge on the editor's thread, words that read back

- **Date:** 2026-11-21
- **Context:** the specification (`spec/packages/jinx.md`) found three gaps. `jinx-languages`
  took several languages, as jinx's does, but only the first was asked (decision 0133), so a
  word right in the second was underlined. `jinx-correct`, `]s` and `[s` judged every word
  not judged yet on the editor's thread at once; `]s` judges the whole buffer, so a long
  buffer with the system's checker had no bound. A personal word starting with `#` was
  written to the words file and then read as a comment.
- **Decision:**
  - A word is right if any language of `jinx-languages` has it (jinx's rule); each language
    after the first is asked only about the words still wrong. `jinx-correct`'s suggestions
    are each language's in turn. An answer is kept only if the languages are still those
    it was asked in.
  - The commands judge their words in the order they need them (nearest point for
    `jinx-correct`, after point and round for `jinx-next`, the reverse for `jinx-previous`)
    and stop once the answer is known; on the editor's thread at most 2000 words a call
    (`JUDGE_NOW_MAX`), 250 per call of the checker. Past that, the words still unknown go
    to the checker's thread, as the poll's do, and the command says `Still checking
    spelling; try again`.
  - A personal word that would not read back (empty, white space at its ends, a line break,
    a leading `#`) is refused with `bad-input`; the file format is unchanged.
  - Underlines stay only on visible lines (jinx keeps its overlays out of view): out of view
    they show nothing, and they are drawn again from the remembered verdicts with no call.
- **Alternatives:** an escape in the words file (`\#word`; a format change for a word no
  text gives, since jinx's words have no `#`); a time budget (not deterministic in tests;
  the count bounds the checker's work); asking only the first language (what 0133 said).
- **Tested:** `packages/jinx/tests/jinx.rs`: `a_word_any_language_has_is_right`,
  `bracket_s_judges_a_bounded_number_of_words_on_the_editors_thread`,
  `a_personal_word_that_would_not_read_back_is_refused`.

## 0157 Emacs editing closer to the manual: kill-line's argument, the kill ring's limit, whole-word replacing, justifying

- **Date:** 2026-11-21
- **Context:** the Emacs-editing specification (`docs/spec/input/emacs-editing.md`) listed
  where edom's Emacs keys differed from the Emacs manual: `C-k` ignored its prefix
  argument, the kill ring had no limit, `C-u M-%` replaced inside words, `C-u M-q` did not
  justify, `M-}` passed over lines of only blanks, the mark a region's query-replace left
  was where point had been, and `set-fill-column`'s error kind was one the protocol does
  not have.
- **Decision:**
  - `kill-line` with N kills N lines from point, line breaks and all; 0 back to the line's
    start; a negative N back to the start of the line N up, as a kill before.
    `kill-whole-line` is there, on no key (Emacs's `C-S-backspace` would need a row of its
    own in the key tables for a key that is rarely typed).
  - `kill-ring-max` (Emacs's, 120): the ring drops its oldest entries beyond it, when a
    kill comes and when the setting is lowered.
  - A prefix argument that is not negative makes the four replacement commands match only
    between word boundaries (Emacs's DELIMITED, `\b` around what is matched), and their
    prompts and question say `word`. `Y` and `N` in `query-replace-map` are `!` and `q`:
    Emacs's multi-buffer answers, for edom's one buffer.
  - The mark a replacement leaves is where its scope started (the region's start), as
    Emacs's `perform-replace` pushes it. `C-g` stops a query-replace and says `Quit`, as
    Emacs's quit does; the replacements made stay, one undo step.
  - `fill-paragraph` and `fill-region` with a prefix argument justify: every line of a
    paragraph but its last is widened to the fill column at the gaps between its words,
    the leftmost gaps taking the spaces that do not divide evenly.
  - `forward-paragraph` and `backward-paragraph` take a line of only spaces, tabs and form
    feeds as a separator, as Emacs's default `paragraph-separate` does; evil's `{` and `}`
    keep Vim's empty lines.
  - `set-fill-column` with N <= 0 fails with `bad-input`, as the core's other refusals of
    an argument do.
- **Not done:** a negative prefix argument (Emacs: replace backward) is ignored; `,`, `^`,
  `C-r`, `C-w` and `E` in a query-replace; sexp motion by syntax table.
- **Alternatives:** keep `M-}` on Vim's paragraphs for one definition everywhere (an Emacs
  user's `M-}` would pass over a line holding an indent); random placement of justifying
  spaces (Emacs's choice is not specified by the manual; the leftmost is reproducible).
- **Tested:** `core/tests/emacs_keys.rs`, `core/tests/fill.rs`, `core/src/fill.rs`'s units.

## 0158 A package's list setting set to `()` is the empty list

- **Date:** 2026-11-21
- **Context:** a package setting set to nil read as unset, its default returned. For a
  list that turned the owner's `(setopt remote-control-methods '())`, meant to close every
  method, into all six (spec/packages/remote-control.md D1). Lisp has one value for nil
  and the empty list, so the setting's kind has to say which is meant.
- **Decision:** a native package's setting whose kind takes a list (`ListOf`, or an `Or`
  with a list among its kinds: `SettingKind::takes_empty_list`) keeps `()` as the empty
  list; every other kind's nil still unsets. Such a setting has its default again only
  when its value is removed: `reload-init` removes what the init files no longer set
  (`Editor::package_unset`), and a caller who wants the default sets the default's value.
  The core's own settings and the Lisp-defined ones keep nil as unset.
- **Alternatives:** a separate "unset" value on the wire (a protocol change for one case);
  keeping nil as unset and documenting `'()` as "the default" (the owner's closing the
  switch would silently open it).
- **Tested:** `packages/remote-control/tests/settings.rs`.

## 0159 The package store bounds what git writes, not only how long it runs

- **Date:** 2026-11-21
- **Context:** a fetched package's checkout and clone were bounded only by
  `package-fetch-timeout`: a repository of a few megabytes whose blobs expand to gigabytes
  filled the store's disk before the content check (64 MiB, 10,000 files) saw it, and that
  check read each file whole before counting it (spec/packages-system/packages.md D1, D2).
- **Decision:** the content check sizes and counts a file before reading it, and reads no
  more than the room left. Before a checkout, `git ls-tree -r -l -z COMMIT` lists the tree
  and the checkout is refused when it holds more than 10,000 entries or 64 MiB of blobs,
  so nothing too big is written. The bare clone may take 256 MiB of disk: the watchdog
  that holds git to the timeout also measures the clone's directory every 250 ms and stops
  a clone or fetch past it. One run of git may print 16 MiB.
- **Alternatives:** a quota from the file system (not available to an app on macOS
  without privileges); `git clone --filter=blob:limit=N` (needs the server's partial-clone
  support, and leaves blobs to fetch at checkout); measuring the checkout while it is
  written (the listing gives the sizes before any byte is written). 256 MiB is far above
  any Lisp package's history and well below what fills a disk.
- **Tested:** `core/src/package/store.rs`'s units.

## 0161 envrc: files through the broker, overtaken runs stopped, bounded output and watches, the allowed file is the one asked about

- **Date:** 2026-11-21
- **Context:** the envrc specification (`docs/spec/packages/envrc.md`, D2 to D9) found by
  reading the code that roots and watches were looked at with `std::fs` while every other
  package goes through the broker; that a reload started a second direnv beside one that
  never ended; that `export json`'s output, the variables it names and the files it watches
  had no bound; that a failed deny thread was silent; that `envrc-allow`'s `yes` allowed the
  `.envrc` as it was when answered, not as it was when asked; and that only CSI escapes were
  removed from the log.
- **Decision:**
  - Roots, watches and the allow question's file are looked at through
    `Ed::broker().files()` as it was when the mode was turned on; the facade test forbids
    `std::fs` and `std::net` (but the address types) in packages' code outside
    `#[cfg(test)]` (spec/packages/api.md R34). Watches compare whole seconds, from the
    file system's nanoseconds when it has them.
  - Each root keeps the child of its run in flight. A reload, an allow and a deny stop it
    before going on, a run whose child starts after it was overtaken stops it itself, and
    turning the mode off stops them all. No time limit: a first `use flake` can build for
    many minutes, and `envrc-reload` stops one that hangs.
  - `export json` is read up to 16 MiB, then the child is stopped and the root fails;
    allow's and deny's output is read and dropped. Variables with an empty name, `=` or
    NUL in the name, or NUL in the value are dropped and counted in the log. At most 1024
    watches, the `.envrc` first.
  - The allow question records the `.envrc`'s length and modification time; a `yes` after
    either changed allows nothing and says to ask again.
  - The log removes every escape sequence (CSI, OSC, DCS and the other string sequences,
    two- and three-byte `ESC` sequences, their 8-bit forms) and control characters but tab.
- **Alternatives:** hashing the `.envrc` for the allow question (a read of a file the
  owner has not allowed, on the editor's thread, for what length and time already tell
  apart in practice); a time limit on runs (would fail first builds of a flake); keeping
  `std::fs` for envrc alone (a test's `MemFs` would not see its lookups).
- **Tested:** `packages/envrc/tests/envrc.rs`, `packages/envrc/src/lib.rs`'s units,
  `packages/api/tests/facade.rs`.

## 0162 pre-command-hook, as post-command-hook

- **Date:** 2026-11-22
- **Context:** the owner's decision: add Emacs's `pre-command-hook` the way
  `post-command-hook` is done.
- **Decision:** a core event `pre-command-hook` (Lisp may subscribe), run before each
  outermost command a key, `M-x` or a prompt's answer runs, native or Lisp, and not for
  what a Lisp command or a hook runs (decision 0121). Native handlers run before the
  command; Lisp functions are queued as any hook's run and served with the host's next
  hook runs, so for a Lisp command they run as its invoke goes out, not before it. No
  protocol change.
- **Alternatives:** running the Lisp functions synchronously before the invoke (a round
  trip on every key, against the latency gate).
- **Tested:** `core/tests/hooks_modes.rs::pre_command_hook_runs_before_the_owners_commands_not_what_lisp_runs`.

## 0163 Typing undone 20 characters at a time outside evil

- **Date:** 2026-11-22
- **Context:** spec/core/transactions.md D9; the owner's decision to group typing as
  Emacs's amalgamation does.
- **Decision:** the app starts with amalgamation on (`edom_shell::startup::editing_defaults`):
  outside evil up to 20 `self-insert-command`s are one undo step, as Emacs's
  `amalgamating-undo-limit`. `Editor::new` keeps it off, so tests and benches undo a
  character at a time; evil's insert state groups its own typing as before.
- **Alternatives:** on in `Editor::new` (every test that undoes typing would change
  meaning); a setting (Emacs has none the owner sets; it can come when wanted).
- **Tested:** `shell/src/startup.rs::tests::the_app_groups_twenty_typed_characters_to_an_undo_step_outside_evil`.

## 0164 query-replace's `,` and `^`

- **Date:** 2026-11-22
- **Context:** the owner's decision to add the two answers of Emacs's `query-replace-map`
  that edom lacked.
- **Decision:** `,` (`query-replace-act-and-show`) replaces and stays on the match, the
  replacement drawn as the match; `^` (`query-replace-backup`) goes back to the match
  before, repeatedly. A match replaced already answers only by going on. The session
  keeps the matches asked about, which later replacements never move (they are after
  them). One undo step still takes back the whole session.
- **Tested:** `core/tests/emacs_keys.rs::query_replace_comma_stays_and_caret_goes_back`.

## 0165 magit's blame menu in magit-file-dispatch

- **Date:** 2026-11-22
- **Context:** spec/packages/magit.md R16; the owner's decision to do as magit does, with
  `B` left for bisect.
- **Decision:** `magit-blame` has no key in magit's buffers and is not in
  `magit-dispatch`; a new `magit-file-dispatch` (on `C-c M-g`, magit's global key) has
  `B` blame menu, `b` blame, `L`/`l` log, `D` diff, `c` commit, `g` status.
- **Alternatives:** keeping `B` until bisect exists (a key that changes meaning later).
- **Tested:** `packages/vc/tests/vc.rs::the_git_status_buffer_stages_and_commits`,
  `packages/vc/tests/magit_fixes.rs::blame_keeps_the_arguments_it_was_asked_with`.

## 0166 A revert keeps diagnostics and overlays

- **Date:** 2026-11-22
- **Context:** spec/core/text.md D8; the owner's decision.
- **Decision:** a revert replaces only the part that differs (FILES-0010); a range that
  overlaps it now keeps each end as point does (in the part kept at its text, in the part
  replaced at its line and column) instead of shrinking to where the part was. A save and
  revisit still starts with none.
- **Tested:** `core/tests/auto_revert.rs::an_auto_revert_keeps_diagnostics_and_overlays`.

## 0167 Remote files through edom's agent on the terminals' connection

- **Date:** 2026-11-22
- **Context:** the owner asked for remote editing as TRAMP does it. Remote terminals
  already reach hosts through one `ssh HOST edom-ptyd --mux` per host (TERM-0035).
  Invariant 5 rules out anything that blocks the editor's thread on the network.
- **Decision:** files and programs on a host go over that same connection: version 2 of
  the mux names a service per channel (`ptyd`, `files`, `exec`), and the relay serves
  `files` (stat, read, atomic write with a precondition, list, watch, project root,
  which) and `exec` (one program per channel) itself, in binary frames, as the ssh user.
  File names are Emacs's TRAMP syntax, multi-hop included, parsed once into a typed
  `FileName`; a package's `buffer_file` is `None` for a remote buffer. Every request runs
  off the editor's thread; a remote buffer appears at once and fills. Auto-save files and
  undo histories stay local; the text being saved is auto-saved first, and a save whose
  answer was lost is settled by a hash on reconnect. Trust is per remote directory with
  the host in its name, and nothing a host sends trusts anything. ssh's own config and
  agent are the only credentials; ssh's questions reach owner-only prompts through
  `SSH_ASKPASS` for the owner's own connects, and background connects stay in batch mode.
  Design: `docs/design/remote-files.md`; rules: `spec/platform/remote-files.md`.
- **Alternatives:** SFTP (no programs, no watches, a second login; kept as a later
  fallback for files on hosts without the agent); TRAMP's shell method (parsing shell
  output, quoting names into shell words; rejected); sshfs (blocking calls, a kernel
  extension; rejected); edom headless on the host (splits the tree and the undo log;
  rejected); the file service in the daemon rather than the relay (state outliving the
  link for no gain; rejected for now).
- **Tested:** phase 1 is decision 0168.

## 0168 Remote files, phase 1: names, the shared connection, the files service

- **Date:** 2026-11-22
- **Context:** decision 0167 designed remote files; the owner chose its recommendations
  (edom-ptyd installed by him on his hosts, no SFTP fallback yet, auto-revert of remote files
  on, ssh's questions only for his own commands, background reconnects in batch mode, remote
  buffers restored lazily, programs ending with the link, no ControlMaster of edom's own,
  undo histories here, `edom-ctl open` only on a host already connected, scp, sftp, rsync and
  sshx as names of ssh). Phase 1 is the files half.
- **Decision:** `edom_core::remote` holds the names (`FileName`, `RemoteName`, `Hop`,
  `Identity`), parsed once where they enter; the old protocol-3 module `remote` is now
  `lisp_queries`. One connection per identity (the hub) carries terminals and files: the
  terminals' client takes its channels from it (`Client::shared`, a `MuxSource`), and its
  ssh runs as `Core("remote")`. Mux 2 names a service in OPEN; the relay serves `files`
  itself (`ptyd::agent`), refuses `exec` (phase 2) and any other name. The editor's end of a
  files channel (`ptyd::files_client`) is blocking, called from threads that hand closures
  back to the editor's poll; a remote buffer is not in the local visits, so everything that
  takes a local path sees no file (the package API's `buffer_file` is `None`), and saving,
  reverting, auto-saving and the session handle remote buffers explicitly. Every local file
  access refuses a path whose text looks remote, so a host's name is never a path here. A
  remote auto-save file is always the hashed form, its first line `R` and the canonical name
  (R126). `Ed::default_directory` returns a `FileName` (package API 23); the packages that
  work only here use `Ed::local_default_directory` and do nothing in a remote buffer. Remote
  directories are the core's buffers in dired's long format (decision 0039's dired package
  sees only local ones). ssh's questions reach an owner-only prompt through `edom-askpass`,
  a binary of the terminal crate beside `edom-ptyd`.
- **Alternatives:** remote visits in the local `FileInfo` with a `FileName` path (every local
  caller would have needed a remote branch, and a forgotten one would act on a local path);
  teaching the dired package remote listings now (an asynchronous listing API for packages,
  larger than phase 1 needs); a separate ssh for files (two logins per host, against R20);
  an asynchronous files client with callbacks (the threads are simpler and bounded by the
  64 requests in flight).
- **Tested:** `core/tests/remote_files.rs` over an in-process host (the relay's mux and the
  agent on a temporary directory), the wire, agent and client unit tests of
  `terminal/src/ptyd/`, the names' and hub's unit tests; see the spec's §9. What phase 1 does
  not do is the spec's §10 (D2 to D9).

## 0169 Remote files, phase 1 fixes: who may name a host, one attempt, a files channel is not the connection

- **Date:** 2026-11-22
- **Context:** phase 1 (decision 0168) shipped to the owner's app, and the fifth hardening
  pass found it could connect to a host a program named (a local terminal's OSC 7, a
  language server's `file:` URI), loop for ever on a host that is down, lose remote
  buffers' changes at a restart, run `:!` and the terminals in the home directory here,
  break an older edom's terminals once a host's `edom-ptyd` was updated, and take a host's
  terminals down when its files channel broke (spec/platform/remote-files.md D11 to D42).
- **Decision:** a host is named only by the owner's own typing or choice, a remote buffer's
  own directory, the session, recent files and the trust and grants files: `Ed::visit_file`
  and `Ed::open_file` take a path here (`Editor::visit_local_file`, `open_local_file`);
  `Editor::open_file` keeps parsing for the command line. A request makes at most one
  connection attempt of its own. The files channel's end on a live transport leaves the
  connection ready and the next request opens another channel (at most one a second). The
  editor asks the relay for `--mux=2` and, when the relay says nothing, once more with
  `--mux`; a relay writes mux 1 for a bare `--mux`. Every save command takes a remote
  buffer (`buffer_file_name`, not `buffer_file`), and save-all waits 5 s for the hosts'
  answers. Until programs on hosts are built, what would run or name a file relative to a
  remote buffer's directory refuses (`Editor::directory_here`) instead of using one here. A
  save's answer ends its request (the buffer's token is bumped), so earlier looks and
  settlings are dropped. Watch events are cut to 10 a second a connection, one look in
  flight a buffer.
- **Alternatives:** a `Path`-taking API that refuses remote-looking text (still lets a
  package's string become a host through `parse_file_name` when it means to: that is
  explicit); a retry budget of several attempts (each asks the password again); running
  `:!` on the host now (phase 2's exec service).
- **Tested:** the tests the spec's §9 cites for R133 to R138, R142, R160 to R169.

## 0170 Remote files, phase 2: programs on hosts

- **Date:** 2026-11-22
- **Context:** decision 0167 designed programs on hosts through the relay's `exec` service
  and the process choke point; phase 1 (0168) reserved `exec` and left every feature that
  runs a program doing nothing, or acting here, in a remote buffer.
- **Decision:** a remote directory reaches the choke point as `ProcessCommand::dir` holding
  the canonical remote name's text (as the trust list already keeps remote roots), so that
  no caller's type changes and every local file access, which refuses remote-looking paths,
  fails safe on it. `ProcessAccess` has a second runner for such commands (the remote
  runner, over the hub), chosen after the same check (code hold, trust of the remote
  directory, the principal's grant, on-behalf, policy); the local runners, the terminal
  daemon here and project environments refuse or skip a remote directory, and a command's
  `runs_code_from` must be on the same identity as its directory. The relay serves `exec`
  (`ptyd::exec`: one program per channel, the agent's environment with the unsets and sets,
  a session and group of its own, `SIGHUP` then `SIGKILL` when the channel ends); the
  editor's end (`ptyd::exec_client`) can hand a program out before its channel is open, so
  `spawn_piped` from the editor's thread returns at once, and bounds what it holds. The
  agent's `PATH` comes from the file service's new request `Getenv` (files version 2, which
  only adds); `tramp-remote-path` is assembled from it, directories and the login shell's.
  Project roots on a host are the agent's `ProjectRoot`, asked when a remote file is read and
  kept for the run; `vc_root_then` lets magit-status and majutsu-log wait for one. Paths a
  program prints become file names of its machine through one function, `printed_path`.
  Terminals in a remote directory are the host daemon's sessions created in that directory.
  Package API 24.
- **Alternatives:** `ProcessCommand::dir` as a `FileName` (every caller of the choke point,
  and every package, changed at once, for the same checks); a `host` field beside a local
  `dir` (a caller that forgot it would run the program here in a path of the host's); the
  agent's `PATH` from a shell run through `exec` (a program per connection, and the login
  shell's dotfiles for what `tramp-default-remote-path` means as the agent's own); exec in
  the daemon (programs that outlive the link, which 0167 set aside).

## 0171 Richer diffs in magit and majutsu: one diff view in vc

- **Date:** 2026-11-22
- **Context:** the owner: "magit in edom needs a better diff, such as diff range", then
  "get magit and majutsu clones richer in this regard". magit's diff menu had four
  suffixes and no arguments; diff buffers had no header, no diffstat, no word-level
  refinement, no context change, and `RET` always visited the working tree's file at the
  new side's line, whatever the diff compared. majutsu had a change's diff only.
- **Decision:** what both porcelains' diff buffers do is the `vc` package's (`diffview`):
  refinement (Emacs's word split, a longest common subsequence per block of removed and
  added lines, worked out on a thread of its own after each read and drawn on the hunk at
  point or every hunk, as `magit-diff-refine-hunk` says; edom's default is the hunk at
  point, magit's is none), the lines of context (`+`, `-`/`=`, `0`), the diffstat (written
  from the diff, so `--stat` never reaches the program), the jump between it and the diff,
  visiting a line in the side it is on (the old side for a removed line; a revision's copy
  of the file in a read-only buffer `PATH.~REV~`, read with `git cat-file` or `jj file
  show`), large diffs shown folded. A view's sides are set by its porcelain's build
  (`Info::diff_sides`); a porcelain gives `vc` a `DiffPorcelain` (its setting, its context
  flag, its blob program) and `default_args` (the arguments remembered per repository).
  magit gets its full diff menu (`d`: dwim, range, paths, worktree, staged, unstaged,
  commit, stash; magit's arguments), the refresh menu (`D`), ranges `A..B`, `A...B` and one
  revision (the working tree against it), the log's region as a range, and
  `magit-reverse`, `a` and `u` on committed hunks; majutsu gets `D` (from/to, the working
  copy against a revision, `jj interdiff`), the region as `--from`/`--to`, and the same
  buffer keys. The arguments a menu's key ran a command with are told apart from a
  command run otherwise by `Ed::transient_suffix_args`, and a revision's copy takes its
  mode by name through `Ed::set_auto_mode` (package API 25). A waiting read of a view is
  replaced by a newer ask (vc R53's fix), so changing a diff's arguments is never lost.
- **Alternatives:** a hunk's refinement drawn by writing the buffer again on each move
  (simple, but it would end a visual selection and cost the whole text per move); the
  diffstat from `git diff --stat -p` (a second format to parse, and jj's `--stat` is
  another); one command set named `vc-diff-*` for both porcelains (not the names magit and
  majutsu users know); keeping `-` as `magit-revert-no-commit` (magit's `v` on a hunk is
  `magit-reverse`, which on a commit is that command, so `-` does both).
- **Left:** hunks of a jj change are not restored or squashed from a diff (jj has no patch
  application; `R` restores a file); `w` (save the arguments for later sessions) is not in
  the refresh menu; `C-u` inside a menu is not passed to its suffix; completion of the
  part after `..` in a range; a remote repository's revision copies and visits are as
  remote files phase 2 gives them, untested here.

## 0172 Remote programs, sixth hardening pass: the host's names stay the host's, the relay ends what it runs

- **Date:** 2026-11-23
- **Context:** the sixth hardening pass found that a remote terminal's OSC 7 made its
  directory a path here, that the relay exited leaving its programs running, that the
  pickers joined a host's output onto the root's text (a printed `/ssh:...` name connected
  elsewhere), that terminals on a host skipped the choke point, and smaller gaps in
  cleanup, trust, watches, `PATH` and the relay's retry (spec/platform/remote-files.md D53
  to D68; processes D23; broker D37; terminals D38; browser D44, D45).
- **Decision:** a terminal in a host's daemon always has a remote name for its directory:
  the host's home when opened by host name, and an OSC 7 report only when its host is
  empty, `localhost` or the hop's host by short name (a host whose own name differs from
  its ssh alias then keeps the directory it started in; ignoring is the safe side). The
  relay keeps its agent channels and their programs and ends them before it exits;
  an exec channel's thread waits for its program's end, and a program on pipes keeps its
  leader unreaped (`waitid` with `WNOWAIT`) until its group has had `SIGHUP` and, at the
  grace, `SIGKILL`, whatever the leader did, so every channel's end costs the agent a
  thread for the 2 s grace. Standard input waits in a queue the channel's reader never
  blocks on, up to 16 MiB, past which the program's input is closed: the channel's
  signals and close are always read. A program runs on a host only when something in this
  run connected to it. The trust of a remote root is checked again on the directory the
  host resolves, and the program runs there. R133's second try keys on the old relay's
  own usage text, the only sign that a relay ran and said no version. A host's commit
  template is not read: it is the host's file, and the broker reads this machine's.
  `abbreviate_path` is for local paths and quotes remote-looking ones; `abbreviate_name`
  is for a text that may be a remote name (trust's roots).
- **Alternatives:** trusting any OSC 7 host (a shell `ssh`'d onward would name a third
  host's paths as this host's); a credit-exempt mux frame for signals (a protocol change,
  and the queue does it); reaping the leader at once and signalling the group after (its
  id may be reused once the group is empty); dropping a host's commit template silently
  versus reading it over the files service (left for a later round).
- **Tested:** the tests spec/platform/remote-files.md §9 cites for R174, R176 to R190, and
  the browser's R196, R197, processes' R86, broker's R77 and terminals' R170.

## 0173 Keyboard macros: one recorder and player for Emacs's keys and evil's `q` and `@`

- **Date:** 2026-11-23
- **Context:** the owner: "i need to be able to record macros a la emacs", with evil's `q`
  and `@` mattering most. edom had neither (spec/input/evil.md listed `q` and `@` as
  missing). the project brief says macros may not run external commands without confirmation, and
  edom keeps secrets out of everything.
- **Decision:** a macro is keys, as in Emacs: the owner's keys at the top of
  `Editor::handle_key` are recorded, prompts' keys among them; the keys of the command
  that ends the recording, and of a key sequence that failed outside a prompt, are left
  out; `C-g` outside a prompt drops a recording (`kmacro-keyboard-quit`). Playing feeds
  the keys through `handle_key` again. A playback a key starts runs after that key, in
  slices of at most 4096 keys or 8 ms driven by the session, so that Lisp commands in it
  go to the runtime (a background one makes it wait) and `C-g` stops it between slices;
  keys the owner types meanwhile wait and run after it. A macro called by a macro's key is
  spliced into the keys to come (Vim's typeahead), which makes `qaq` then `qa...@aq` run
  until a step fails; one started by `:normal` or `.` plays there and then, the core
  alone. A step that fails, is unbound, or rings the bell (an evil motion that cannot be
  made, `C-n` and `C-f` at the buffer's end) stops the playback and says at which key and
  round. A playback is one undo step. evil's `q`/`@` use registers of their own (a to z,
  0 to 9, upper case appends); a register's macro is also the last macro, which `C-x e`
  plays, and `@@` plays the register played last or else the last macro. Safety: an
  `external` command a playback's step would run, at any depth, is refused in
  `run_with`, the playback goes back to where the editor was last idle and asks once
  ("This macro runs NAME, which acts outside this buffer. Run it?"); `y` allows external
  commands for the rest of that playback, `n` stops it. A macro never answers an owner-only
  question or a secret prompt, nor a prompt that opened by itself: it stops there. Keys
  typed into a secret prompt, a page or a terminal's program end the recording before
  them. Only the owner records and plays. Bounds: 100000 keys a macro, counts up to a
  million, ten million keys a playback, a million keys queued, 256 keys typed ahead.
- **Alternatives:** recording commands with their arguments (what `.` does in evil's
  sense; Emacs records keys, so prompts and character reads replay naturally, and the
  owner asked for Emacs's); playing a macro synchronously inside the command that starts
  it, as `.` and `:normal` do (simple, but a Lisp command could not run in the middle, the
  editor's thread would be held for a long macro, and `C-g` could not stop it); asking
  before every external step (the owner would answer the same question N times for `N@a`);
  asking before the playback starts (it cannot know which commands the keys reach);
  treating evil's registers as Vim's text registers (edom has no named registers, so a
  register holding text and a macro both would be new surface for nothing the owner asked
  for).
- **Then:** Emacs's keys on the same recorder: `C-x (`/`F3`, `C-x )`/`F4`, `C-x e` with
  `e` repeating (and `C-k`, `C-n`, `C-p`, `C-l`, `C-v` after their `C-x C-k` keys), the
  ring, the counter and its format, `C-x C-k n` and `b` making commands, `C-x C-k e`
  editing in a buffer, `apply-macro-to-region-lines`, `consult-kmacro`. `C-u C-x (` needs
  Emacs's raw prefix `(4)`, which edom otherwise does not tell from 4: a crate-internal
  `prefix_is_universal_alone` gives it to these two commands only. Keeping a macro is
  writing it into the owner's Lisp: `insert-kbd-macro` inserts
  `(define-kbd-macro NAME "KEYS")` (or `(setopt last-kbd-macro "KEYS")`), which the control
  Lisp runs at load; nothing goes into the session file, and registers are not kept, as
  Vim's are not without viminfo. Lisp reads Emacs's three variables as core settings.
- **Left:** `C-x C-k l` (no lossage is kept), `kbd-macro-query`, step editing, Emacs's
  `(defalias 'NAME (kmacro ...))` form, and keeping registers across restarts.

## 0174 Version control's files on a host: through the files service, not this machine

- **Date:** 2026-11-24
- **Context:** phase 2 ran git and jj on a host but left what the porcelains read and write
  as files in the repository on this machine, which refuses every remote name
  (spec/platform/remote-files.md D44): no branch in the mode line, hunk staging and the
  rebase list failing with `P is on another machine`, no rebase seen in progress, majutsu's
  ignore writing nothing, and `RET` on a diff's line opening the host's file at its top
  (decision 0171's note). Separately, `a_read_past_its_limit_is_given_up` failed under load.
- **Decision:** the core lends packages five small file operations on a host (what a name
  is, a small read, a new file of its own, an atomic write that refuses a link, a removal),
  each run on a thread and answered by a callback on the editor's thread, plus a visit at a
  line that waits for the text (package API 26). magit writes a hunk's patch in the git
  directory on the host with a name of its own and queues `git apply` only once it is
  written, removing it when the job answers; the rebase list is written there atomically
  before the buffer closes and the rebase starts, and read there for `r e`; after each read
  of a status it looks in the git directory there (never connecting) and reads the status
  again when a rebase, merge, cherry-pick or revert started or ended. The mode line's head of
  a file on a host is found there: `jj log` on the host for jj, `HEAD` read through the
  files service for git, only over a connection that is up. The agent's create-only write
  takes its name with a hard link, so it never replaces a file that appeared after its look.
  The files client moves a request from in flight to given up under the one lock `route`
  reads both under (D74).
- **Alternatives:** feeding the patch to `git apply` on standard input over the exec channel
  (no file to remove, but the vc job runner has no stdin and a jj counterpart would need
  one too); running `git symbolic-ref` on the host for the branch (a program per save where
  a read of `HEAD` is what the local lookup does, and it would run code from the
  repository); finding a rebase in progress from `git status`'s human text (locale and
  version dependent); making the patch write and `git apply` one job (a package cannot hold
  the files channel, and the order of writes would still be the host's).
- **Left:** `MERGE_MSG` is not read on a host (a merge's commit message is git's default);
  two hunks staged at once on a host may apply in either order (each patch is queued when
  its write answers); a remote file buffer's head is looked at only once its root is known
  (after its text came); a diff buffer's patch goes to `REPO/.git` as magit D19 says, so in a
  worktree on a host its write fails and nothing runs.
- **Tested:** spec/platform/remote-files.md §9's rows for R196 to R203, each seen failing
  on the code before; `FC::tests::a_read_past_its_limit_is_given_up` 77 of 100 failing
  under CPU load before, 0 of 100 after.

## 0175 Remote programs, seventh hardening pass: input past the bound is said, code is trusted where the host resolves it

- **Date:** 2026-11-24
- **Context:** the seventh hardening pass found that input past the agent's 16 MiB queue was
  dropped while `process-send` went on succeeding, that a terminal's code directory and an
  exec channel's directory written from the home or missing were trusted by their text,
  that cleanup asked to end terminals it left running, that an IP address's first octet
  matched as a host's short name, and that steady watch events put off the look at dropped
  ones (spec/platform/remote-files.md D69 to D73).
- **Decision:** past the bound the agent refuses the frame, keeps and writes what it had
  accepted, closes the program's input after it, and tells the editor once with a new
  answer, `StdinStopped` 84; the exec client's writer fails from then on, and the process
  layer keeps the reason so every later `process-send` fails with `PROGRAM on HOST stopped
  taking its input`. The program does see its input end after what was accepted: the
  alternative R191 allows, chosen because holding the editor back needs a reader that
  still takes `Signal` frames while it leaves `Stdin` frames in the mux window, which one
  frame stream cannot do without buffering them, which is what the bound is against. A
  code directory is made absolute under the agent's home and resolved with `Realpath`
  before anything starts, for exec channels and for `terminal-run` in a host's daemon
  (resolved on the create thread, the session started in what it resolved to); one that
  does not exist or cannot be resolved is refused. So a root trusted by its `~` text no
  longer lets code run: trust a host's root by its absolute name. Cleanup's question
  counts only exec channels, which it ends; `terminal-run` sessions live in the host's
  terminal daemon, which outlives the connection, so they are named after the cleanup
  (`Cleaned up devbox; 1 terminal goes on there (make)`), matched by the terminal's
  identity when known and else by user and host. An OSC 7 host compares with the
  terminal's own by first label only when both are DNS names, and whole when either is an
  address. Dropped watches are looked at a second after the first drop at the latest.
- **Alternatives:** back-pressure through the mux window (signals would queue behind
  input, R180); ending the `terminal-run` sessions at cleanup (a build the owner started
  would die with a connection cleanup, which he may run to fix ssh, not to stop work);
  resolving trusted `~` roots on the host when they are trusted (left: trust's names are
  resolved without a connection today).
- **Tested:** the tests spec/platform/remote-files.md §9 cites for R191 to R195 and R184.


## 0176 Keyboard macros, seventh hardening pass: the owner's keys, bounded inline work, the question's scope

- **Context:** the seventh pass (spec/input/kmacro.md R122 to R133, D1 to D14) found
  macros typing text another principal chose (`@/`, `@#`), `.` scheduling a playback for
  a client, `last-kbd-macro` readable by anyone, held keys reaching a password prompt,
  inline playbacks and `@:` holding the thread, slices ending inside a key sequence, going
  back before the question doing things twice, unrelated Lisp refused, a wait outliving its
  runtime, names and keys `insert-kbd-macro` and `kmacro-bind-to-key` mishandled, one yes
  covering text from the pasteboard, a ranking change taking another candidate, and
  `execute-kbd-macro` taking a string as a name.
- **Decision:** each is fixed in the core (the spec's divergences say how). Three choices
  were not obvious:
  - `:normal` (and `:g/PAT/normal`), `@:` with a count and `@` at the top are scheduled
    playbacks: `:normal` is apply-macro-to-region-lines' player with one round a line, a
    failing key ending only its line, and each line ended as `:normal` ends one; `@:`
    types `:`, the line and `RET`. They play in slices, `C-g` stops them, and each is one
    undo step, so `:%normal @a` over thousands of lines finishes (the owner's use). Keys
    typed inside another command (a macro's key, `.`, `:normal` inside `:normal`) cannot
    wait for slices: they stop after `INLINE_TIME` (5 s) or when the front end sets
    `Editor::interrupt_flag`, saying how far they got. A first try bounded everything at
    50 ms, which stopped real `:%normal` runs; the coordinator asked for slices.
  - D12 is the owner's call: one yes still covers a playback of a macro he recorded; keys
    from outside edom (`@+`, `@*`, `@"` of a pasteboard item) ask about each external
    command (R135).
  - D13: a candidate taken while recording is recorded as its text typed in full, which
    ranks first as an exact match (spec/input/minibuffer.md R12), rather than keeping the
    answer beside the keys: a macro stays keys, as the registers and `format-kbd-macro`
    show it. Only for a prompt whose input was empty when its keys began.
- **Alternatives:** running `:normal`'s lines as a job of its own between frames (the
  macro player already slices, waits for Lisp commands, holds typed-ahead keys and keeps
  one undo step); refusing `last-kbd-macro` by giving nil (an
  error says why); dropping held keys whenever a playback stops (keys meant for after a
  macro that failed are still the owner's to type).

## 0177 One package model: a catalogue, an export registry, one manifest, packages in repositories of their own

- **Date:** 2026-11-28
- **Context:** The owner's direction: packages in Rust, the control Lisp, Elisp, Scheme or
  anything else, all controlled through one Lisp API as Emacs controls any package; thin
  packages that front a tool, preferably in Lisp; real Emacs packages running under
  elisp-lite; no bloat and no duplicated work. Two reviews of the same day found three
  package APIs written separately against `Editor` (`Ed`, the protocol, elisp-lite's own
  world), no functions or return values across languages, no package hooks Lisp can hear,
  no services from Lisp, Elisp's modes, keymaps, hooks and faces invisible to the core, an
  author/user split in `#:grants`, unenforced manifest fields in Rust, and about 3k lines of
  machinery each package rebuilds. The owner then decided that no packages stay in the
  edom repository, and that a native re-implementation must not take its upstream
  package's name.
- **Decision** (`docs/design/package-model.md`; rules in `spec/packages/model.md`):
  - **One catalogue** of the core's operations, `api/catalogue/*.sexp`, in the protocol's
    own s-expression subset plus `;` comments, read by `edom_protocol::Sexp` and by
    Racket's `read`. A generator crate writes, and commits, the `Ed` forwarders and
    dispatcher, the protocol's message types, the Racket encoders, the control Lisp stubs,
    the Elisp primitives, the reference and later WIT; a test fails on drift. The catalogue
    becomes the source of truth for operations; `protocol.md` stays it for transport,
    framing, handshake and conventions.
  - **One export registry**, Emacs's obarray with an owner on every cell (function, value,
    face, service, segment, transient, input method). Functions with return values, and
    commands returning values, callable from every language. Every cell answers `sync`
    (in-process only), `async` (a continuation on the editor's thread) or, for services,
    by pushed data: no code on the editor's thread waits for a runtime. Advice, every
    nadvice combinator, is kept at the registry, so it applies to Rust-to-Rust calls made
    through it; Lisp advice on a `sync` cell is refused. Calls run in the chain (SEC-0167)
    with the callee's owner added; new `function` and `advise` grants.
  - **One manifest** for every language, with author-declared powers (Rust builder,
    `define-package #:powers`, an `Edom-Powers:` header for Elisp, recipes for packages
    without one); `use-package #:grants` only narrows; every power is enforced, native
    hosts and paths included; native packages become `Principal::Package`.
  - **Elisp's objects are the core's**: modes, named keymaps, hooks, faces, buffer-local
    settings, text properties, overlays and markers, in C-22's rounds 2 to 4, with a hook
    bridge added to round 3.
  - **Runtimes**: Rust in-process (trusted, built in, not confined at run time), Racket
    runtimes as built (SEC-0169, SEC-0170), elisp-lite inside them, other languages over
    the protocol under the sandbox and never as the owner, Wasm last.
  - **Shared machinery in the API**: the thinning audit's P1 (jobs, bounded runs,
    compilation buffers, next-error, diagnostics, display-buffer, tabulated lists,
    sections, edit-as-text, multi-buffer edit groups, JSON-RPC, completion at point), each
    a catalogue operation with Emacs's name.
  - **Packages in repositories of their own**, `~/edom-packages/edom-NAME`. The edom
    repository keeps the core, `edom-api`, the catalogue, `edom-dist`,
    `edom-test-support` and remote-control, the core's own switch. An app is a
    distribution crate naming `edom-shell` and the package crates, with `Cargo.lock` as its
    lock; the core registers packages by their `depends`. `edom-api`'s minor version is
    `PACKAGE_API_VERSION`, and `links` keeps one version per build. The core's CI uses a
    fixture package; package repositories use `edom-test-support`, whose facade checks
    replace the in-repository facade test for them. vc is `edom-vc`, a library package the
    porcelains depend on by crate and by name.
  - **Names**: a native package is `edom-NAME` everywhere (registry, principal, crate,
    repository, use-package, settings prefix). A re-implementation declares the feature it
    stands in for (`magit`) and that feature's names; a feature has one provider per
    session, the second is refused with a plain message; upstream command, keymap, setting
    and hook names exist only while their package holds the feature, the settings and hooks
    as aliases of the package's own cells. Docstrings are written for edom; the licence
    audit may add constraints.
  - **Order**: mechanical thinning; shared machinery; the boundary fixes the split needs
    (vc stops knowing the porcelains, section generic, jinx's face out of the core,
    `ProjectEnvChanged`); the split; the catalogue; functions; advice; hooks and services;
    the manifest; the Lisp host through the generated layer; audits per package; latex to
    the control Lisp; marginalia, wgrep and envrc replaced by the real packages as C-22's
    rounds land; other runtimes; Wasm. The split comes after the shared machinery (not
    straight after the thinning, as first proposed), because each machinery item changes
    nine packages, which is one change in one workspace and nine after the split.
- **Alternatives:** the catalogue as a Rust declarative macro (generates only Rust; the
  other bindings would parse Rust), or as Racket read by Racket (the Rust build would need
  Racket); generating into `OUT_DIR` with a build script (rustdoc and grep do not see it);
  Lisp advice on `sync` cells applied only to calls from Lisp (advice that holds for some
  callers and not others); a second distribution format beside Cargo (`edom-packages.toml`
  generating a workspace: two lock files for one build); splitting before the shared
  machinery; keeping upstream names for native packages (collides with the real package
  under elisp-lite).
- **Open (the owner's):** wasmi; where the distribution lives; whether a fetched Lisp
  package with powers (latex) runs sandboxed (about 136 MiB) or approved as the owner;
  the packages' private extension traits as free functions.

## 0178 Licence clean-up before publishing: clean-room library forms, menus and messages in edom's words

- **Date:** 2026-11-28
- **Context:** the licence audit of 2026-11-28 (kept privately) found GNU Emacs function
  bodies reproduced near-verbatim in elisp-lite's library (8-atom shingle coverage of 50 to
  100 % for `file-size-human-readable`, `file-modes-number-to-symbolic`, the ring functions,
  `file-name-split`, `directory-abbrev-apply`, `format-prompt`, `string-truncate-left`,
  `make-decoded-time`, `forward-whitespace`, `bounds-of-thing-at-point`,
  `with-buffer-unmodified-if-unchanged`, the `completion-table-*` combinators, the
  `define-derived-mode` expansion, `define-abbrev-table`, `dolist`, `custom-add-option`,
  `custom-autoload` and a few seq functions); magit's and majutsu's menu labels as data
  (187 of 202 and 74 of 84 identical); agda2-mode's (MIT) docstrings and prompts;
  latin-ltx.el's regexps in a test fixture and in `ComputedRule::recognise`; and some Emacs
  docstrings and messages.
- **Decision:**
  - The listed library forms were deleted unread (their line ranges found by a paren
    matcher that printed only ranges) and written again from the Elisp manual's interface,
    edom's tests and the Emacs test suites the suite runner already runs, without opening
    Emacs's sources. New structure where a choice exists: a ring is a record of capacity
    and a newest-first list; `define-derived-mode` links the parents' tables when the mode
    runs and defers hooks by binding `delay-mode-hooks`; thing-at-point moves over a thing
    and checks the span holds point. Other forms at 40 % or more (`define-advice`,
    `cl-assert`, `when-let`, `keymap-set`, `seq-contains`, `complete-with-action`,
    `ert-with-temp-directory`, `forward-symbol`) were rewritten too. No form of 15 atoms or
    more is now above 40 %. The per-form numbers were measured with the audit's 8-atom coverage check.
  - Menus (magit, majutsu, both diff menus): keys, flags and command names stay, as the
    interface users know; every group title and description is edom's own.
  - Agda: the docstrings, prompts and messages are reworded; the protocol's command names
    and the keys stay. No agda2-mode text remains, so no credit is needed.
  - latin-ltx: computed rules are recognised by the name words their regexp mentions, so
    the fixture uses edom's own stand-in regexps; the table is still read at run time from
    the installed Emacs. The key-building code is idiomatic Rust checked against Emacs's
    output (AGDA-0013), not a translation of the file's lambdas, and stays.
  - Messages: reworded where no compatibility needs them (the password check, the
    history's ends, the last window, the macro ring, the search bound). Kept: the
    messages Elisp code sees through elisp-lite and Emacs's suites match (`The mark is not
    set now, so there is no region`, `No mark set in this buffer`, `Don't have two things
    to transpose`, the standard errors' messages such as `Symbol's function definition is
    void`, `keymap--check`'s), and the core's and the control Lisp's same messages, so one
    condition reads the same everywhere.
  - NOTICE says the library and packages are independent implementations of documented
    interfaces, with no code from GNU Emacs or the packages they are named after, and not
    affiliated with or endorsed by their authors.
- **Alternatives:** a decision that menu text is functional interface (weaker before
  publishing); crediting agda2-mode instead of rewording (both allowed by MIT; rewording
  was cheap); keeping latin-ltx's regexps in the fixture as interoperability strings.

## 0179 Shared machinery for packages, step 2 of the package model: jobs, bounded runs, process buffers, next-error, diagnostics, display-buffer

- **Date:** 2026-11-28
- **Context:** decision 0177's migration step 2 (design §6, the thinning audit's P1): every
  package rebuilt the same machinery (a thread with an inbox and a waker, a run with a byte
  cap and a watchdog, a process-output buffer, next-error over a list, an owner's ranges
  redrawn, display-buffer placement, get-or-default state), each a little differently.
- **Decision:** one implementation each in the core, forwarded by `edom_api`, with the
  packages' copies deleted (spec/packages/model.md R28 to R49):
  - **S1 jobs** (`Ed::spawn_job(Job, work, then)`, `JobCtx::post`, `Ed::run_soon`,
    `Ed::job_poster`, `cancel_job`): `then` and posts run on the editor's thread at a poll,
    in order, as the package's code; nothing of a disabled package's jobs runs and their
    tokens are cancelled. A job belongs to the package whose code started it: its hook,
    service or `enable`, else the innermost native command of that package running then
    (the editor keeps that stack: commands are not run as their package). Moved: latex's
    build, jinx's checks, bookmark's imports and sync thread, vc's queue and refinement,
    agda's reader and scans, helia's CLI runs and sync watcher, the guide's tally.
  - **S2 bounded runs** (`Run`, `ProcessAccess::run_bounded`, `run_streamed`,
    `read_bounded`, `Watchdog`): the limit kills at the first byte past it; the outcome is
    flags, said by each caller in its own words. Moved: vc's steps, helia's CLI, the
    store's git (its disk check is the watchdog's check), bookmark's sqlite3,
    `output_within`. A watchdog thread that cannot start leaves the run unwatched (the
    store's rule); bookmark used to refuse the run then.
  - **S13** `package_state_or_default`, the twelve copies gone.
  - **S6** `display_buffer(buffer, DisplayAction)` and `fit_window_unless_resized`: the
    fit's memory of a window the owner resized moved from agda's state to the core's.
    Moved: agda's information window, latex's windows, helia's preview. magit's diff
    beside the message buffer opens a view in a new window, not display-buffer; helia's
    `other window` takes the first other window, not the least recent, and stays.
  - **S5** `replace_ranges_of` (only what differs is removed and added) and a small
    flymake (`set_diagnostics`, counts, `diagnostics_of`, `next_diagnostic`). Moved:
    agda's colours, jinx's misspellings, lsp's diagnostics and counts.
  - **S4** location lists and the core's `next-error`, `previous-error`, `first-error`
    on `M-g n`, `M-g M-n`, `M-g p`, `M-g M-p`, as Emacs binds them: the current buffer's
    diagnostics first (as a buffer with a `next-error-function`), else the list set last;
    a list with errors visits its errors only. latex's `TeX-next-error` and overview use
    its build's list. *Changes:* `M-g n` was lsp's `lsp-next-diagnostic` (still a command,
    unbound): in a buffer with diagnostics it does what it did; elsewhere it now visits the
    last build's errors instead of failing.
  - **S3** process buffers (`compilation_start`, merged or output-then-error streams, the
    last run of a name only, capped, kept until shown). Moved: helia's serve, build and
    sync; latex's build. *Changes:* latex's cap counts characters (1 Mi) where it counted
    bytes, and a character split between reads is no longer garbled.
  - **S10, part:** `text_snapshot`, `restore_text`, `replace_buffer_contents` (the core's
    revert diff); lsp's workspace-edit and wgrep's rollback use them. The edit group as
    one undo step across buffers is left for later.
  - **Step 3, envrc:** envrc says `project_env_changed(root)` and `project_env_ready()`;
    the core runs `ProjectEnvChanged` and `ProjectEnvReady`; lsp hears them. envrc no
    longer depends on lsp (a dev-dependency remains for its tests).
  - **Private extension traits** (the audit's item 28, the owner's call): a package's
    private traits on `Ed` become free functions `fn name(ed: &mut Ed, ..)`, as envrc and
    latex already wrote them; the public traits stay as a package's interface. Done for
    nine packages; helia next.
  - `PACKAGE_API_VERSION` stays: everything here is added to `edom_api`, nothing a
    package used is taken away.
- **Alternatives:** keeping each package's inbox and only sharing the waker (the audit's
  smallest step, but 450 lines stay); an async runtime (a new heavy dependency); `then`
  required to be run on a package principal given explicitly (packages would have to
  repeat their name; the command stack gives it).

## 0180 Shared machinery, the rest of step 2, and the boundaries step 3 needs

- **Date:** 2026-11-28
- **Context:** decision 0179 left S7 to S12, `hack-local-variables`, `shr`, helia's private
  traits and step 3's boundaries (design §7) for the next round; after them no crate
  outside `packages/` should name a package, so that the packages can leave the
  repository (step 4).
- **Decision:** one implementation each in the core, forwarded by `edom_api`, the
  packages' copies deleted (spec/packages/model.md R50 to R65 and those the round added
  after them):
  - **S8 sections** are generic over what a section stands for (`Section<T>`,
    `Rendered<T>`, `SectionBuffer<T>`: the anchor that keeps point on its section across
    a refresh, the section and sibling motions, fold, cycle, fold the children). vc's
    `Thing` and `Area` and its faces move into vc (`edom_vc::section`); the core's own
    section faces are `section-heading` and `shadow`, transient's `transient-key` and
    `transient-value`. vc's `vc-*` faces inherit them or keep their colours, so nothing
    is drawn differently.
  - **S7 tabulated lists** in the core (`tabulated-list-print`, `-get-id`, `-sort`, the
    padding with its tag, `:pad-right`, groups as foldable sections, the sort key kept
    with the buffer). bookmark's list and helia's lists are printed by it. *Changes:* the
    bookmark list has no empty line after its last row (a section buffer ends on its last
    line, so `G` lands on it); a bookmark place with a control character in it shows on one
    line.
  - **S9 editing as text** (`edit_as_text`, `edit_as_text_end`: wdired's session) for
    bookmark's list. wgrep keeps its own: it guards its prefixes with read-only text and
    switches keys through `FocusLayer`, not layers; kmacro's edit buffer is a new buffer
    killed at the end, with no view to go back to.
  - **S10 edit groups** (`edit_group`, Emacs's `atomic-change-group` across buffers): one
    undo step in each buffer, every buffer put back if the change fails. lsp's workspace
    edit and wgrep's writing back use it; wgrep's saves after it stay its own (a save that
    fails takes back only the targets from it on, as before).
  - **S11 one JSON-RPC client** (`edom_api::jsonrpc`, `rpc_connect(Endpoint, Framing)`):
    Content-Length or newline framing over a socket or a child's pipes, the bounded inbox,
    delayed requests replaced by newer ones, timeouts, server requests. lsp's transport is
    deleted; helia uses it as it used `RpcConnection`. It is polled, not called back.
  - **S12 completion at point** in the core (`completion-at-point-functions`' shape: a
    function answers now or later; the core owns the popup, narrowing, selection, keys and
    accepting). lsp is a backend. *Changes:* the keys' commands are the core's
    (`completion-at-point`, `company-select-next`, `-previous`, `company-complete-selection`,
    `company-abort`) where they were lsp's, the layer is `completion`; the input method
    keeps its own keys (moving them would change what the owner sees).
  - **`hack-local-variables`** (`edom_api::elisp::file_local_variables`): the first line's
    `-*- -*-` and the `Local Variables:` block, values read as Lisp data. latex's
    `TeX-master` reads it.
  - **`shr`** (`edom_api::shr`): helia's HTML renderer's generic part (tokens, blocks,
    lists, `pre`, faces for headings, code and links) moves to the core, with a `Tags` hook
    (Emacs's `shr-external-rendering-functions`) through which helia marks its entry links
    and spans. The web reader writes HTML rather than reads it, and stays.
  - **helia's private traits** are free functions, as the other nine packages' are.
  - **Step 3:** vc no longer knows magit or majutsu (VC-0013 revised: the porcelains
    supply their view kinds, modes, view information, pending operations and message
    actions; vc's tests run over a fake porcelain, the porcelain-driving tests moved to
    magit and majutsu, and vc has no porcelain among its dev-dependencies); jinx's face,
    owner and language leave the core and engine (faces have an underline attribute: line,
    wave or dots in a colour; jinx defines `jinx-misspelled` with a wave in the theme's
    `spell` colour, drawn as the theme's `spell-underline` says); the remote-control switch
    leaves `Ed` for `edom_api::remote_control`, which a facade test keeps to that package;
    a test (`packages/builtin/tests/boundary.rs`) fails when the code of a crate outside
    `packages/` names a package's command, setting, face, mode, layer or exported name, or
    a type named for the package.
  - **Remote dired stays in the core.** Decision 0168 put remote directories in the core
    on purpose (the dired package has no asynchronous listing API), design §7 step 3 does
    not list it, and merging the two renderers changes the remote buffer's look and layer
    names (the thinning report's P2 item 33, the owner's call). It names none of the dired
    package's commands or layers.
  - `PACKAGE_API_VERSION` stays: what packages used is kept or renamed in the packages
    that used it, and the rest is added.
- **Alternatives:** keeping the tabulated list in each package's state (no generic
  `tabulated-list-sort`, nothing for Lisp to bind later); a rollback that removes the
  failed step from the undo tree (the restore in the same step leaves it doing nothing,
  as lsp's and wgrep's did); callbacks on the JSON-RPC client (both users poll and match
  ids; left for when Lisp calls it); scanning the other crates' tests too (the core's and
  engine's tests that run real packages move with step 4).

## 0181 An init file loads a file kept out of its repository with `(load "private.rkt" t)`

- **Date:** 2026-11-29
- **Context:** the owner keeps his configuration in a dotfiles repository he publishes; a
  few values (addresses, servers' URLs) should not be pushed, and the configuration should
  still work for anyone who clones it. `require` is resolved when the file is compiled, so
  it cannot name a file that may be missing.
- **Decision:** the control Lisp has Emacs's `load`, for sibling files only:
  `(load FILE [NOERROR])` runs FILE (named as `require` names one, relative to the file
  the form is in) when the form runs, through the same guard as a required file (from
  `~/.edom`, only files the host checked), and answers `t`; with NOERROR a missing file
  answers `nil`. The owner's `init.rkt` sets dummy defaults, then `(load "private.rkt" t)`;
  `private.rkt` is gitignored and a `private.example.rkt` is pushed. edom adds nothing
  else: the values are ordinary settings, readable by every principal as every setting is
  (settings-hooks-modes R84), so a password still goes in the secret store.
- **Alternatives:** a data file of private values read by a `private-value` function
  (more machinery, and a second format beside the configuration's own); a `require` that
  tolerates a missing file (a compile-time form that depends on the file system at run
  time); `file-exists-p` plus `require` (a static `require` of a missing file fails at
  compile time, so it cannot be guarded).

## 0182 The split, step 4 of the package model: every package in a repository of its own, renamed `edom-NAME`; an app is a distribution

- **Date:** 2026-11-29
- **Context:** decision 0177's step 4 (design §7, §8): after the shared machinery and the
  boundaries (decisions 0179, 0180) no crate of the core names a package, so the packages
  can leave. The owner settled every open point of §8 for the split: all thirteen packages
  leave, each to `~/edom-packages/edom-NAME` (local, no remote), named `edom-NAME`
  everywhere; edom-vc is a library package the porcelains depend on; the distribution is
  `~/edom-packages/dist`; his app is built from it and must keep every package and key he
  has, his configuration loading unchanged.
- **Decision:**
  - **Repositories.** Each package's history is kept (`git filter-repo
    --subdirectory-filter packages/NAME`, the same as `git subtree split`): edom-agda,
    edom-bookmark, edom-dired, edom-envrc, edom-helia, edom-jinx, edom-latex, edom-lsp,
    edom-magit, edom-majutsu, edom-marginalia, edom-vc, edom-wgrep. Each has its crate
    (edom's crates by absolute path, the others by `../edom-NAME`), its tests in one test
    binary, its spec file (`docs/spec/packages/NAME.md`, same rule ids), a README, LICENSE
    (0BSD), NOTICE for those that re-implement an Emacs package, a justfile (`just check`
    in edom's dev shell), and a test that runs edom's facade rules, the manifest-against-
    Cargo check and the boundary check on its crate.
  - **edom keeps** the core crates, `edom-api` (crate version `0.31`, `PACKAGE_API_VERSION`
    as its minor; `links = "edom-api"`, so one build holds one), `edom-test-support`,
    remote-control (the core's switch), `edom-tally` (the guide's package, now a crate in
    `packages/tally`, the core tests' fixture package) and `edom-dist` (what was
    `packages/builtin`): `core_packages()` (remote-control), `packages(list)`,
    `editor_with(list)` and `edom_dist::main!(crate, ...)`, a distribution's one-line
    `main`. The shell is a library with `edom_shell::run(packages)`; edom's own `edom-shell`
    runs the core's packages alone.
  - **The core registers a list after what each needs** (`Editor::register_packages`), so
    the order does not matter, and lists a package whose dependency is not in the build
    with `NAME needs DEP, which is not in this build` (model R26).
  - **Names (model R22 to R24).** `Manifest::provides(Feature)` declares the Emacs feature a
    package stands in for and the upstream setting names that are aliases of its own
    (`magit-diff-refine-hunk`, `jinx-languages`, `bookmark-default-file`,
    `agda2-program-name`, `helia-notes-default-root`, `helia-executable`,
    `helia-serve-port`); a second native provider is not enabled, and a Lisp or Elisp
    package of a held feature's name is refused, saying which package holds it and how to
    disable it. Command names stay upstream's. `Manifest::formerly(OLD)` keeps the old name
    working for one version: `package-enable`, `package-disable`, `use-package`, `package-set`
    and `PACKAGE-KEY` settings take it, saying once a session `OLD is now NEW; the old name
    works until the next version`. edom-vc's own names are `edom-vc-...` (its commands,
    `edom-vc-process-mode`, its faces, its services `edom-vc-buffer` and
    `edom-vc-status-command`), and no alias keeps the old ones (the owner names none).
  - **Tests.** Every test that needed a real package left with it: to that package's
    repository when it needed one (with the packages it depends on), else to the
    distribution (`~/edom-packages/dist/tests`, the owner's app tested whole: the key table,
    the owner-config tests with `EDOM_OWNER_CONFIG`, the guides' configurations, trust
    across features, remote version control, the mode line's package parts, the list of
    his fourteen packages and the boundary check over all of them). The toy Lisp package of
    the integration tests depends on tally instead of dired. Engine unit tests that showed
    a package's part (jinx's lighter, dired's directory click, the Agda input method, the
    switcher's annotation) keep their core part, and the package part is a distribution test
    through `petra::testing` (the mode line as drawn, `#[doc(hidden)]`). The perf and
    snapshot examples are the distribution's, so their cases run with his packages.
  - **Checks travel as libraries:** `edom_test_support::facade` (the package API's rules on
    a crate, `check_depends`), `edom_test_support::boundary` (the core names no package),
    `edom_test_support::edom_root()`; `scripts/check-spec.py --root REPO --refs EDOM` checks
    a repository's spec with edom's rules and tests as references, and edom's own run
    warns (does not fail) on a test tagged with a package's rule kept elsewhere.
    `scripts/test-packages.sh` (`just test-packages`) runs every repository's tests and the
    distribution's against the working checkout (copies with the path replaced when they
    name another checkout).
  - **`just app` and `just app-dist`** build the distribution's binary when
    `~/edom-packages/dist` (or `EDOM_DIST`) exists, else edom-shell, and bundle it as
    before (`EDOM_APP_BINARY` for `make-app.sh`; `EDOM_BUNDLE_ID` as before).
- **Alternatives:** keeping the packages' tests in edom with dev-dependencies on the
  repositories (edom's CI would need them; the design keeps the core's CI to the fixture);
  aliases for every old setting name kept for good (the design maps only upstream names;
  the old `edom`-made names are kept one version, with a note); rewriting the core tests
  that used a package onto tally (each would test less of what it did; moved unchanged
  instead, and the core's own cases kept where they were separable); `[patch]` for
  `scripts/test-packages.sh` (Cargo cannot patch path dependencies).
- **Open:** a feature's upstream hook names (no package maps one yet); `(require 'magit)`
  from Elisp while edom-magit holds `magit` (model D2); the commands and keymaps of each
  feature listed in its manifest (step 11's audits); the package repositories name edom
  by path until it has a URL.

## 0183 The catalogue, step 5 of the package model: today's queries, operations and `Ed` written once, the bindings generated

- **Date:** 2026-11-29
- **Context:** design §1 and §7 step 5 (decision 0177): one catalogue of the core's
  operations, from which the protocol's types, the Racket encoders, the forwarding methods
  of `Ed` and the protocol reference's message list are generated, with no change of
  behaviour and no renames. The design leaves the layout's details open.
- **Decision:**
  - **Layout.** `api/catalogue/GROUP.sexp`, one file per file of `packages/api/src/ed/`
    (`buffer`, `text`, `file`, ...) plus `tree` for the tree's queries and operations.
    A file holds `(section (doc ..))` and `(operation NAME ..)` forms; a section is one
    `impl Ed` block, headed by its doc, so rustdoc's grouping stays as it was. The group
    is the file, not a field. Docs are one string per line (`(doc "line" "line")`), the
    Markdown rustdoc reads.
  - **Fields.** `doc`, `args`, `returns`, `effect`, `decide`, `answer`, `wire`, `rust`,
    `since`, checked as read (unknown or missing ones refused). `wire` is `query`, `op` or
    `none` so far; requests and notifications come in a later step (model D3). `rust` is
    `(forward "METHOD") (signature "..") [(core "CORE-METHOD")]` (generated),
    `(hand "ed/FILE.rs" "METHOD") (signature "..")` (written by hand, checked), or
    `none "REASON"` (a query reached through `Ed::query`, an operation through
    `Ed::apply_ops`).
  - **Rust-only operations** (the 283 methods of `Ed`, 226 forwarding and 57 by hand) carry
    their Rust signature as their arguments and return type until a second binding needs
    catalogue types; `decide` is `none` (no request reaches `Editor::decide` from native
    code); `effect` is `pure` for a `&self` method and otherwise by what it does; `answer`
    is `async` for one that answers through a continuation. An operation's name is the
    kebab case of its method; the eight that would take a wire operation's name are
    `ed-NAME` (`ed-point`) until the renames merge each with its twin.
  - **Types on the wire:** `int`, `size`, `bool`, `string`, `value`, `position` (a buffer
    offset), `offset` (into a text leaf), `index` (among children), `node`, `node-ref`
    (`(new K)` too), `node-content`, `element-match`, `overlay`, `(or T nil)` and
    `(list-of T)`. Each maps to one Rust type and one Racket check, so the generated codecs
    and their error messages are what was written by hand.
  - **Generator.** `tools/catalogue` (`edom-catalogue`, over `edom-protocol` alone): `cargo
    run -p edom-catalogue` writes, `-- --check` reports. Committed outputs:
    `protocol/src/message/gen.rs` (`Query`, `Op`, their codecs), `lisp/runtime/gen/ops.rkt`
    (the `op-*` encoders, `query-get-ok?`), `packages/api/src/ed/gen/GROUP.rs` (the
    forwarding methods), and the two tables between `<!-- generated: catalogue .. -->`
    markers in `docs/reference/protocol.md`. Generated Rust modules are `#[rustfmt::skip]`
    so that `cargo fmt` and the generator never disagree. The paths differ from design §1.4
    (`protocol/src/gen/`, `packages/api/src/gen/`): the generated code must be a child of
    the module whose private helpers and imports it uses.
  - **Reading.** `Sexp::parse_file` reads a file of data with `;` comments; `Sexp::parse`,
    the wire's reader, still refuses comments, so the wire is unchanged.
  - **Racket.** The subset's predicates and the argument checks moved from `wire.rkt` to
    `wire-types.rkt`, which the generated `gen/ops.rkt` requires; `wire.rkt` re-provides
    the same names (protected where they are defined).
  - **Checks.** `generated_files_are_current` (model R2);
    `every_method_of_ed_is_generated_or_named_by_an_operation` (R3, the operation half
    of the facade's checks: `facade.rs` had none of its own, and keeps its other rules);
    `every_operation_is_in_every_binding_it_does_not_leave_out` (R4). The wire is pinned by
    `protocol/tests/golden/operations.txt` (R79), written from the hand-written codecs
    before they were generated and read by a Rust and a Racket test; the protocol version
    stays 25.
- **Alternatives:** a `build.rs` generating into `OUT_DIR` (the design rules it out:
  rustdoc, grep and review want real files); running rustfmt from the generator (a test
  depending on a tool on `PATH`); a data module that Racket turns into encoders at run time
  (the encoders would not be code to read); merging `Ed::point` with the query `point`
  now (different signatures; that is the renames' work); abstract types for the Rust-only
  operations now (each would need a Rust spelling beside it, 283 times, before any binding
  uses them).

## 0184 Functions and return values, step 6 of the package model: function cells, calls by name, `run-command`'s value

- **Date:** 2026-11-29
- **Context:** design §2.1 to §2.4 and §2.6's calls, §7 step 6 (decision 0177): Lisp
  configured Rust packages but could not program against them; nothing returned a value
  across languages; the core had no `function` grant.
- **Decision:**
  - **Cells.** `core/src/function.rs`: a function cell has a spec (name, doc, source,
    effect, answer, callers, evaluates), an owner (`FunctionOwner::{Core, Native(package),
    Lisp(package)}`) and a home (a native closure, or the runtime that defined it). Native
    cells answer `sync`, Lisp cells `async`. `Editor::define_function` (`Ed::define_function`,
    `edom_api::Function`) records the cell against the native package whose code runs, and
    disabling that package takes it back (R6); `define_lisp_function` serves the protocol's
    `define-function`, and a disabled Lisp package's cells are kept aside with it. A name
    has one owner (R7): another owner's definition is refused `NAME is already OWNER's`,
    except from the owner's init files, whose definition replaces any and is recorded as
    his (describe-function says what it replaced).
  - **Calls.** `Editor::call_function(name, args, then)` (`Ed::call`) runs a native cell at
    once and `then` before it returns; a Lisp cell's call is queued, the host sends it as
    an `invoke` with `function`, and `then` runs on the editor's thread when `done` comes.
    `call_function_sync` (`Ed::call_sync`) refuses a Lisp cell with `not-sync`: nothing on
    the editor's thread waits for a runtime (invariant 5, R12, R14). A call whose runtime
    ends is answered with its error.
  - **Permissions.** `RequestKind::CallFunction { name, owner, callers, evaluates }` in
    `decide`: every guarded link of the request's chain must be the cell's owner or hold a
    `function` grant naming the function (`GrantKind::Function`, `#:grants ((function
    "NAME"))`); a cell for the owner's callers only, or one that evaluates code, is called
    by no guarded link, granted or not. This is stricter than design §2.6's "any principal
    may call a cell whose callers is any": a package calling another principal's function
    needs a grant, the core's and native packages' included, so untrusted code gets nothing
    it did not have. The callee runs in the caller's chain with the owner added (R16): a Lisp
    cell of a guarded package runs as that package, held to the caller too; a native cell
    and the owner's runs as the caller. A refusal names the grant it lacks and asks nobody.
  - **Protocol 26.** Requests `define-function` (name, effect, doc, source, package) and
    `call` (invoke or `()`, function, args, package; answered with the value); `invoke`'s
    `function`; `done`'s `(ok VALUE)` (nil is still written `(ok)`); `run-command`'s reply
    `(REV PROMPT VALUE)`, the command's value (R9). The query `fboundp`, in the catalogue.
    A runtime of version 25 or older is served as before: it never defines a function, is
    sent no `function` invoke and gets `(REV PROMPT)`. A `call` of a Lisp function outside
    an invoke is refused `not-running`; one of another runtime's function is forwarded as a
    `run-command` of another runtime's command is (SEC-0150), 8 deep at most.
  - **Command values.** `NativeFn` returns `Result<Value, WireError>`; `Command::run` keeps
    its `()` handler (value nil) and `Command::returns` takes one with a value, so no
    package repository had to change. `Editor::last_command_value` is what `run-command`
    answers; `advise_command` keeps its signature and passes the value through. A Lisp
    command's `done` carries its body's value (nil when it has no wire form); a function's
    must have one.
  - **Lisp.** The runtime keeps its functions (`register-function!`), sends
    `define-function`, runs a `function` invoke as the defining package, and calls a
    name it does not run itself through `call` (`registry-function`, `call-function`);
    within the runtime a call is direct, except into another guarded package's function,
    which goes through the core so that the core decides it. The control Lisp gains
    `define-function` and Emacs's `funcall`; a name nothing binds, in call position, is the
    registry's, resolved when the call runs (`#%app`/`#%top`): `NAME: unbound identifier;
    undefined here and no function of the registry` when there is none. A use elsewhere is
    still an expansion-time error. So control-language R4 changes: an unknown called name
    is found out when the call runs, as in Emacs, not when the file is read; the language
    stays closed (nothing of Racket is reachable). elisp-lite's `symbol-function`,
    `fboundp` and the call of a name no `defun` defines fall back to the registry; its
    cells are a source the owner's control Lisp reaches directly, so an approved library's
    functions are callable from his init. `run-command` and `edom-run-command` return the
    command's value, no longer whether a prompt is open.
  - **Catalogue.** `api/catalogue/function.sexp`: `define-function`, `call`, `call-sync`
    (Rust, by hand) and the query `fboundp`; `decide` gains `call-function`. The requests
    `call` and `define-function` are not in the catalogue yet, as no request is (model D3).
- **Not done here:** advice at the registry (step 7); hooks and services (step 8); R8's
  naming rule for a package's cells; a command called as a function (`call` of a command's
  name answers `unknown-function`; `run-command` runs it); Elisp `defun`s as cells of the
  registry (other runtimes and Rust do not reach them yet).
- **Alternatives:** changing `Command::run`'s handler type (every package repository
  would change for no gain: a handler with nothing to return returns nil); a field on
  `KeyOutcome::Ran` for the value (28 matches in the package repositories); resolving an
  unknown name at expansion (the registry lives in the runtime's phase 0 and the core,
  neither of which a macro sees) or checking every unknown name when a module is
  instantiated (a function defined later in the same init, an approved library loaded by
  an earlier form, is not there yet); design §2.6's free calls of `callers any` cells
  (it lends any principal every native package's functions with the caller's rights,
  which no one granted).

## 0185 Advice at the registry, step 7 of the package model: one table in the core for every language's advice

- **Date:** 2026-11-29
- **Context:** design §2.5 and §2.6's advice, §7 step 7 (decision 0177). Native advice was
  `advise_command`, an `:around` wrapper written into a native command's handler at the
  time it was added (lost when the command was redefined, unknown to describe, never on a
  function); Lisp advice was the runtime's: it decided whose function a guarded package
  may advise (R127), kept the `name` property, and the core learnt only enough to hand
  commands to it. Function cells (decision 0184) had no advice at all.
- **Decision:**
  - **One table.** `core/src/advice.rs` keeps every piece of advice on a name, a command's
    or a function cell's: its combinator (all ten of nadvice's), depth, `name` property
    (label), adder (`AdviceAdder::{Core, Native, Lisp}`), source, and home: a native
    closure (`AdviceFn`) or a runtime's handler. Ordering is one rule for every language:
    the lowest depth outermost, and of one depth the newest. A label replaces the same
    adder's piece of that label on the same name. At most 64 pieces on a name (R65).
    Disabling a native package takes its advice back; a disabled Lisp package's stays and
    does not run, as before; `reload-init` drops the Lisp advice and keeps the native.
  - **Rust.** `Ed::advise(name, AdviceHow, f, AdviceProps) -> Result<AdviceId, WireError>`
    with `f(ed, invocation, next)`, `Ed::unadvise(id)`, `Ed::unadvise_named(name, label)`;
    the core's `Editor::advise(NativeAdvice)`. A function's arguments are the invocation's
    `args`; `:filter-args` returns the new list and `:filter-return` is called with the
    value; only `:around` is given a `next` that runs. Native advice runs wherever the
    command or function is run through the registry, at any depth: keys, prompts,
    `run-command` from Lisp, a native command's `run_command`, `Ed::call` and
    `Ed::call_sync`. It runs as the native package that added it (what it registers is
    that package's) in the chain of the run, held to the advised command's effect class.
    `advise_command` stays one API version as a deprecated alias of `advise` with
    `:around` (API 32): no package repository had to change (edom-helia uses it).
  - **Lisp.** The runtimes are front ends: `advice-add` sends each piece (protocol 27's
    `advise` with `label` and `source`, the control Lisp's from the form's location), the
    core decides it, and the runtime drops what the core refuses; the runtime holds the
    advice functions and combines the pieces an invoke names. A call of a Lisp function
    cell through the core names its Lisp advice in the invoke, as a command's run does.
    A direct call inside the runtime of a function it defines runs the runtime's mirror:
    its own advice by the function's package and by the owner's code; another guarded
    package's (granted) advice runs on the calls the core makes. Elisp's `advice-add` on a
    name Elisp does not define, with a core connected, goes to the core as the control
    Lisp's does, so Elisp advises edom's commands; advice on Elisp's own functions stays
    Elisp's (Elisp `defun`s are not cells yet, D4).
  - **Input never blocks** (design §2.4). Lisp advice on a function answered at once (a
    native cell) is refused `not-sync` with the reason and "advise the command that calls
    it instead" (R13). Native advice on what a runtime defines (a Lisp command or function)
    is refused `not-sync` likewise: its `next` would wait. So on a native command the Lisp
    advice is always outside the native advice, whatever their depths: the core hands the
    run to the runtime, whose innermost `original` comes back for the native advice and the
    command. Lisp advice still runs only where a key, a prompt or Lisp runs the command; a
    native command run inside another native command runs its native advice only.
  - **Permissions** (§2.6, R18). `RequestKind::Advise { name, owner, owner_only }` in
    `decide`: every guarded link of the request's chain must own the command or function or
    hold an `advise` grant naming it (`GrantKind::Advise`, `#:grants ((advise "NAME"))`);
    what only the owner's code runs (an evaluating command, a function for the owner's
    callers alone, the expression register) no guarded link advises, granted or not.
    Refusals are `not-allowed` (R76's kind). Lisp advice is decided as the package that
    adds it, in the chain of the request (an invoke's when there is one). Native packages
    are the owner's code until step 9 makes them principals, so their advice is the
    owner's, except when native code runs for a guarded principal, which is decided as that
    principal. The host also refuses (`effect-denied`) advice on a name that runs in
    another runtime than the adder's (a native command runs in the owner's): its advice
    would not run there (SEC-0150's routing names only a runtime's own handlers), so a
    guarded package in the sandbox advises only what the sandbox runs. Advice runs as its
    adder, in the chain of the run it wraps (Lisp advice in the chain it was added in too,
    principals R66).
  - **describe-function** lists, for a command and for a function cell, each piece outermost
    first: `:HOW FUNCTION [named LABEL] [(depth D)] (ADDER), added at SOURCE`, and whether it
    is off (its package disabled) or not run (a home it cannot wrap).
  - **Protocol 27.** `advise` gains `label` and `source` and may name a function cell; a
    function's `invoke` carries `advice`; `advise` may answer `not-allowed`, `not-sync` and
    `effect-denied`. A runtime of version 26 or older sends neither field and gets the same
    checks; a version 26 runtime combines a function invoke's `advice` as it does a
    command's. The golden lines gain two `advise` lines; the old ones are unchanged.
  - **Catalogue.** `advise`, `unadvise`, `unadvise-named` and the deprecated `advise-command`
    in `api/catalogue/command.sexp`; `decide` gains `advise`.
- **Not done here:** native advice around what a runtime defines (it would need an
  asynchronous `next`); Lisp advice on a native command run inside another native command;
  advice from one runtime on what another runtime runs; another guarded package's granted
  advice on a runtime's direct calls of its own function; Elisp advice on Elisp functions
  in the core's table (Elisp `defun`s become cells first). Hooks and services are step 8.
- **Alternatives:** composing every piece in the core with continuations (native `:around`
  would need an asynchronous `next`, a breaking change to every native advice for a mix
  nobody uses yet); keeping `wrap_native` (advice lost on redefinition and invisible to
  describe); deciding advice in each runtime (a sandboxed runtime is not trusted to decide
  for itself); refusing advice from the sandbox on owner's commands silently, as the host
  did (`own_advice` dropped it at run time without a word).

## 0186 Hooks and services in every language, step 8 of the package model: hooks with value arguments, Lisp-defined hooks, services answered from Lisp later or pushed

- **Date:** 2026-11-29
- **Context:** design §2.4, §2.6's hooks and services, §7 step 8 (decision 0177). The core's
  events reached the control Lisp with value arguments (protocol 11), but a native package's
  own hook (`Hook`, decision 0148) did not reach Lisp at all, Elisp's `add-hook` stayed in
  Elisp (Elisp heard none of the core's hooks), the control Lisp could neither define nor run
  a hook, and no service could be answered from Lisp: every one of them was asked on the
  editor's thread and answered at once by a native closure. Steps 6 and 7 had made calls and
  advice decided and granted; hooks and services were not.
- **Decision:**
  - **Hooks a package defines.** The core keeps the hooks packages define (`DefinedHook`,
    in `core/src/package/hooks.rs`): name, doc, the names of what a run carries, whether
    only the owner's code hears it, and its owner (a native package or a Lisp package's
    file). They are events like the core's: describe-variable lists them, Lisp names them,
    `hookp` answers for them. One owner per name: the core's own names and another owner's
    are refused (`NAME is edom's own hook`, `NAME is already OWNER's`); at most 1000, with
    16 arguments each. A native package's go when it is disabled (model R6), a disabled Lisp
    package's are not there while it is, and `reload-init` drops the Lisp's.
  - **Rust.** `Hook` gains `DOC`, `ARGS`, `OWNER_ONLY` (all defaulted) and `type Args:
    HookArgs`, a tuple of up to four `ToValue`s (`u64` for a buffer, `usize`, `i64`, `bool`,
    `String`, `str`, `Path`, `PathBuf`, `Value`, `Option`, `Vec`, references): what a run
    carries converts to values by type, so the native handlers' arguments and Lisp's cannot
    disagree in kind. `Ed::define_hook::<E>()` declares the hook (in `enable`);
    `Ed::run_hook::<E>(&args, call)` runs the native subscribers, then queues the Lisp
    functions with `args.values()`, with the depth bound of R64. The core's events carry
    their `Args` too, read from `EVENTS` at compile time. tally, the fixture package, defines
    `tally-counted-functions` (buffer, words) as the guide's example. API 33:
    `advise_command` stays deprecated one more version (edom-helia still uses it); no
    package repository implements `Hook` or calls `run_hook`, so none had to change.
  - **The control Lisp.** `(define-hook NAME "doc" #:args (ARG ...) [#:owner-only? B])`,
    Emacs's `run-hooks` and `run-hook-with-args`. A run goes through the core (protocol 28's
    `run-hook`), which queues the hook's functions in every runtime; they run once the
    code that ran it is done, as every hook's functions do (decision 0121), not inside the
    call: the control Lisp's `run-hooks` returns before they run. Running a hook by the
    request in the hook's own run is one deeper (R64's bound).
  - **Elisp.** `add-hook` and `remove-hook` of a hook the core runs (`hookp`), while a core
    is connected, also add the function there, so it runs when the core runs the hook; the
    function stays in the Elisp variable too. A normal hook's function (a name ending in
    `-hook`) is called with no arguments, as Emacs calls it, with the event's buffer
    current; an abnormal hook's (`-functions`) with the hook's arguments. `LOCAL` hooks stay
    Elisp's, and `after-change-functions` is left out (Emacs calls it with BEG END LEN, the
    core with a transaction). Elisp's own `run-hooks` still runs the variable.
  - **Services from Lisp** (`core/src/package/lisp_services.rs`): `annotate` is answered
    **later** (protocol 28's `provide-service`, the control Lisp's `(provide-service
    'annotate 'FUNCTION)`): the function is a `define-function` of the providing package;
    the core calls it through the registry (`Editor::call_function`, so calls' decisions,
    chains and advice apply) with the category and the candidate (base and text). The prompt
    is drawn without it: `candidate_annotation` notes the candidate (once per prompt) and
    shows its own note; between frames the noted candidates are asked; the answer (a string,
    at most 200 characters, control characters dropped; empty shows nothing; nil or an error
    asks the next annotator, the candidate's note when none answers) is kept for the open
    prompt and the prompt drawn again. Native annotators are asked first, at once. The
    services the core asks while drawing or dispatching a key are answered from Lisp only by
    **pushed** data (protocol 28's `service-set`, `(service-set 'SERVICE BUFFER VALUE)`):
    `mode-name`, `buffer-icon`, `keep-in-session`, `default-directory` per buffer;
    `url-keywords`, `url-candidates`, `hold-quit` for every buffer. Each value is checked
    against its service's type and bounded (a mode name of 1 to 40 characters on one line,
    an icon of `ui.css`'s, a flag, an absolute path, lists of at most 1000 entries; 4096
    pushed answers, 256 distinct mode names a session); nil takes one back. A native
    provider's answer comes first; a buffer's pushed answers go with it; a disabled Lisp
    package's do not count; `reload-init` drops them. `provide-service` of a pushed or
    native-only service is refused `not-sync` (model R15). `save`, `revert`,
    `open-directory`, `preview-place`, a mode-line segment and `focus-layer` are not
    answered from Lisp yet.
  - **Permissions** (model R19, R83, R84). `RequestKind::Subscribe { name, owner, core,
    owner_only }`: a guarded link hears its own hooks and the core's (its events and modes'
    hooks, as before), another principal's (the owner's or a native package's included) only
    with a `hook` grant naming it (`GrantKind::Hook`, `#:grants ((hook "NAME"))`), and an
    owner-only hook never, granted or not; decided for the package that adds the function,
    in the request's chain, as advice is. Owner-only among the core's events:
    `trust-declined-functions` (the directories the owner declined) and
    `tramp-cleanup-connection-hook` (the hosts he reaches). `RequestKind::RunHook { name,
    owner }`: only the hook's own package, and the owner's code, run it; no grant allows
    another (a grant lets a package hear an event, not fake it), so no guarded code runs the
    core's events. `RequestKind::Provide { service }`: a guarded link answers a service,
    later or pushed, only with a `service` grant naming it (`GrantKind::Service`, `#:grants
    ((service "annotate"))`). Hook functions still run as their adder (decision 0121); a
    guarded annotator runs as its package, called in the owner's chain with its package
    added (model R16).
  - **Protocol 28.** Requests `define-hook` (name, doc, args, `owner-only`, package),
    `run-hook` (invoke, name, args, package), `provide-service` (service, function,
    package), `service-set` (invoke, service, buffer or `()`, value, package), each answered
    `(ok #t)`; the query `hookp`, in the catalogue. A runtime of version 27 or older never
    sends them and is served as before; a hook a package defines reaches it, if it
    subscribed, as any named event's `hook` does. The golden file gains seven lines; the
    old ones are unchanged.
  - **Catalogue.** `define-hook` and `run-hook`'s new signature (Rust, by hand) and the
    query `hookp` in `api/catalogue/hook.sexp`; `decide` gains `subscribe`, `run-hook` and
    `provide` as `RequestKind`s (not yet catalogue fields: no catalogued operation names
    them, the requests being outside the catalogue, D3).
- **Not done here:** native code hearing a Lisp-defined hook (no `Ed` method subscribes by
  name); `run-hooks` running native subscribers (their arguments are typed; Lisp's are
  values) or an Elisp-defined hook through the core (Elisp `defvar` hooks are not cells);
  `save`, `revert`, `open-directory` and the other services the design lists answered from
  Lisp; `setq-local mode-name` as the pushed form (design §2.4's example): `service-set` is
  the one form for now; Elisp `LOCAL` hooks in the core.
- **Alternatives:** `run_hook` taking `Vec<Value>` beside the typed call (the two could
  disagree; a typed `Args` makes the values follow from the type); declaring a hook on its
  first `run_hook` (Lisp could not add a function before the first run); the Lisp annotator
  answered synchronously with a deadline (the editor's thread would wait: invariant 5);
  caching Lisp annotations across prompts (a file's size or a buffer's state changes between
  prompts; the per-prompt cache is marginalia's own); letting any principal provide a
  service, as design §2.6 has it (an untrusted package would put its text beside the owner's
  file and command names, or point `default-directory` elsewhere: untrusted code gets
  nothing new without a grant, as steps 6 and 7 hold calls and advice); keeping all core
  events open to guarded code but warning (a path is learnt once heard).

## 0187 One manifest, step 9 of the package model: powers in every language, native packages as principals held to them

- **Date:** 2026-11-30
- **Context:** design §3, §2.6 and §7 step 9 (decision 0177). A Lisp package's powers were
  whatever the owner's `use-package #:grants` listed; nothing let its author say what it
  needs. A native package's `programs` were enforced, its `hosts` and `paths` were
  descriptions only (API R41), and its code was the owner's in `decide` (decisions 0184 to
  0186: "native packages are the owner's code until step 9").
- **Decision:**
  - **One shape.** `edom_core::package::Power` (`core/src/package/powers.rs`), written as a
    `#:grants` entry: `(process "git")`, `(process "git" #:args (...))`, `(file "D" read)`,
    `(file "D" write)`, `(net "host")`, `(function "N")`, `(advise "N")`, `(hook "N")`,
    `(service "N")`, `(command "N")`, `(page "site")`, and the words `processes`,
    `network`, `files` that ask each time. For native packages also what the owner
    configures, not the author: `(net #:setting "S")` (the server, scheme, host and port,
    of the URL the owner's value of setting S names), `(file #:setting "S" write)`, and
    `(file #:data write)`, the session's own directory, where packages keep their state.
  - **Rust.** `Manifest::powers` and `Manifest::power(Power)` replace `programs`,
    `program_paths`, `hosts` and `paths` (API 34). The programs' list (decision 0101) is
    made from the process powers, and, as decision 0101 has it, a program the owner names in
    a `Program` setting (from his init files, `customize`, the front end) is one the
    package may run as if declared: the owner chose it (`(setopt edom-agda-program-name
    "ragda")`, a fork of Agda on `PATH`). A value set by a guarded package or another
    package's code is refused and widens nothing. While a native package is enabled the build grants its
    registry powers (`Grants::set_built`), and the core keeps its file and network powers
    (`Held`), the setting ones read from the owner's values when it is enabled and when such
    a setting changes, `~/` and `#:data` when the file system or the session's directory
    changes.
  - **Native packages as principals.** Where the core knows a native package's code runs
    (`Editor::native_package_now`: its `enable`, commands, functions (now run as their
    package), hooks, services, setting handlers and jobs), it is `Principal::Package(NAME)`
    in the chain of what it asks (`Editor::native_request`): `Ed::call`, `Ed::advise`,
    `Ed::add_hook` and `Ed::provide` are decided for it. Its own cells, and hooks and
    services named after a package its manifest `depends` on (the Rust-to-Rust events and
    services between crates, design §8.5), need nothing; the core's events need nothing
    but those only the owner's code hears; another's function, command, hook, and any
    service of the core's need a power naming it. A declared power over what only the
    owner's code may do (`trust-declined-functions`) is honoured: the owner built the
    package in, and the manifest makes it visible. Refusals say `NAME may not ...: its
    manifest does not declare (KIND "TARGET")`. `Ed::files` and `Ed::net` return copies
    held to the package's file and network powers (`FileAccess::held_by`,
    `NetAccess::held_by`), on any thread they go to: reading and listing need a power at or
    above the path, writing one that writes, a socket one that writes; a URL a declared
    host or a name under it, or a setting's server exactly. Running commands, edits and
    queries are still decided for the request's principal: native packages run the owner's
    commands as his build does.
  - **Lisp.** `define-package` takes `#:powers (POWER ...)` and `#:exports (#:commands
    (...) #:modes (...))`, read as text before the file runs (the macro checks their
    shape only); an Elisp library's `;; Edom-Powers: (...)` header (Emacs ignores it); its
    `;;;###autoload` cookies are scanned as text (an interactive `defun`, the mode macros)
    and give its exports; `package-recipes` entries take a powers list after the source
    and pin. The trust question lists the manifest's powers; `#:grants` narrows them (each
    must be within a declared power, else the package is blocked saying so); with no
    powers declared, `#:grants` is the list and the question says "declared by you"; with
    neither, nothing beyond its own directory. Exported commands become stubs once fetched.
    The protocol is unchanged (no bump): manifests are read from files, not sent.
  - **API R41 is withdrawn**; model spec R20, R21 and the new R85 are built (D7 says how
    far); packages spec R87 revised, R117 to R119 added.
  - **`EDOM_POWER_LOG`**: a file every power a native package used or was refused is
    written to, once each. Each package repository's manifest was written from it: its
    tests and the distribution's run with every check off, the refusals listed, then the
    powers declared and the same tests run with the checks on, with no refusal left but
    those the tests assert.
- **Alternatives:** keeping `hosts` and `paths` as descriptions (the owner could not tell
  what a package reaches, and nothing held a well-behaved package to it); deciding every
  request of native code as the package (it would need command grants for the core's own
  commands, which no one could give them: a native package is part of the owner's build);
  holding the broker's single `FileAccess` to whichever package runs (the core's own work
  on the owner's behalf, inside a package's command, would be refused); a setting's host
  read at each fetch on the worker's thread (the editor's settings are not there; the
  copy is made when the package asks for it); `#:powers` in recipes (a keyword is not data
  on the wire); naming every service a native package answers as free (they decide what
  the owner sees on save, revert and in every prompt).

## 0188 No index.lock from edom: git reads take no lock, and a git edom stops is asked to end

- **Date:** 2026-11-30
- **Context:** The distribution's test
  `remote_files::a_failed_or_cut_apply_on_a_host_leaves_the_index_and_no_patch` failed now
  and then with `git reset -q: Unable to create '.git/index.lock': File exists`. edom runs
  one git at a time per repository and waits for each to end, so it never raced itself.
  The `git reset` was the test's own: after the failed `git apply`, edom read the status
  again, and that read's `git status` and `git diff` wrote refreshed stat back to the
  index, holding `index.lock` while they did. Any git the owner runs (in a terminal, a
  script, an editor hook) can meet that refresh and fail the same way; the test only
  timed it closely. `GIT_OPTIONAL_LOCKS=0` stops `git status` writing, but `git diff`
  ignores it (git 2.54) and writes whenever a file's stat changed and its text did not.
  Looking further: a cancelled job, a read past its deadline (vc R32) and a run past its
  output limit were stopped with `SIGKILL`, so a git cut off while it held the lock (`git
  commit -a` in its pre-commit hook, `git apply --cached`, a rebase step, or a read that
  took the optional lock) left it behind, and every git after failed until the owner
  removed the file. On a host a cut link already ends programs with `SIGHUP` and a grace
  (remote-files R51), which git cleans up after.
- **Decision:**
  - **edom-vc** (vc R83): every git runs with `GIT_OPTIONAL_LOCKS=0` and `-c
    diff.autoRefreshIndex=false` (`edom_vc::GIT_OPTIONS`). What a view shows is unchanged:
    git refreshes stat in memory, and a patch or `--stat` lists no file whose text is the
    same.
  - **Core** (model R86, processes R14): `ProcessHandle::end`, whose default is `kill`;
    for a real child it is R84's ending: `SIGTERM` to the group, `SIGKILL` to the group and
    the child at the 2 s grace unless the child has been reaped (a `reaped` flag set under
    the child's lock wherever its status is taken, so a reused id is never signalled).
    Bounded runs (cancel, deadline, limit) and watchdogs stop their programs with it and
    return once the program has ended, so git removes its own lock.
  - **No lock removal by edom.** A git that ignores `SIGTERM` for 2 s and is then killed
    could still leave its lock; edom does not remove it, since it cannot be sure the file
    is that process's and not another git's. git handles `SIGTERM` by removing its lock
    files, so this needs a git that is stuck in a way the owner should see.
  - **The test** waits for git's failure in `*Messages*`, not the echo area: the buffer of
    the file the host changed is reverted after the job and says so, which could replace
    the failure before the patch was removed (a second, rarer flake of the same test).
- **Alternatives:** retrying the test's git or sleeping before it (hides a failure the
  owner meets too); `--no-optional-locks` as an argument (the same as the variable, and it
  still leaves `git diff`); `git diff-files -p` for the unstaged diff (also lock-free, but
  a different command for one of the reads); removing `index.lock` after killing git when
  it was not there before the step (another git may have taken it meanwhile); keeping
  `SIGKILL` for cancels (decision 0102's `C-g` would keep leaving locks).

## 0189 The Lisp host through the generated layer, step 10 of the package model: one binding onto the core for every request

- **Date:** 2026-11-30
- **Context:** design §1.4 and §7 step 10 (decision 0177). `lisp-host` served each message
  of the protocol by calling `Editor`'s methods directly, while a native package reaches
  the core through `Ed`. The catalogue
  (decision 0183) held the queries and the operations of a batch, not the other requests
  and notifications (model D3), and `dispatch` was not generated.
- **Decision:**
  - **The catalogue** holds every request and notification a runtime sends, `(wire
    request)` or `(wire notification)`, with a new field `(dispatch BINDING ...)`: `(core
    NAME "method" "signature")`, the core's method; `(ed NAME "method" "signature")`, the
    method of `Ed` a native package calls; `(hand NAME "file")`, written by hand; or
    `(dispatch none REASON)`. A query says it only when it is not answered through
    `Editor::query_mut` (`library-approval`). New types `effect`, `source`, `op`, `program`,
    `process`; new decide kinds `subscribe`, `run-hook`, `provide`, `open-prompt`,
    `start-program`. A request's `args` are the message's own fields, documentation until
    the Lisp stubs are generated. The fourteen Rust-only operations whose names a request
    takes are renamed `ed-NAME`, as D3 did for eight.
  - **Generated** (`packages/api/src/dispatch/gen.rs`): one request type per binding, its
    fields the signature's parameters (borrowed for the request's lifetime), served by
    calling that method; `OPERATIONS`, each operation's request types or why none.
    `edom_api::host::dispatch(editor, request)` serves one: it takes the core's `Editor`,
    which no package has, and the serving trait is sealed, so a package may name a request
    type but never serve it. Typed, not `dispatch(ed, name, args)` over values as the design
    sketched: the wire decoder has typed every message already, and re-encoding to values
    to decode them again would add a conversion and nothing else; a runtime that sends
    values by name (Wasm, step 15) adds that entry. One binding is by hand,
    `RunCommandWhileLoading` (`run-command` outside an invoke runs in the core's
    `while_loading_init` closure, and the theme it loads wins over the session's).
  - **The host** makes a request type for every request, notification and query it serves
    and dispatches it inside the principal and chain it did before (`with_chain`,
    `with_principal`): the same core methods, called in the same order, so every decision
    is the one it was. It calls the core itself only for the 44 methods
    `lisp-host/tests/dispatch.rs` lists with reasons: the principal and chain of a request,
    the reads that decide whether and for whom it serves one (a guarded package's keymaps,
    faces, commands), `process-start`'s explicit `decide`, run-command's answer, and the
    core's side of the protocol (invokes, prompts closed, loads, the handshake). The test
    fails on any other call of the core, on a listed method no longer called, and on a
    request type the host never makes; `edom-catalogue`'s
    `every_request_is_dispatched_or_says_why` on a request without a binding.
  - **Not through a method of the core:** `file` and `net`, made by the host's workers under
    the broker's grants, off the editor's thread; `hello`, `ready`, `chain`, `gc-pause`,
    the protocol's own.
  - Model spec R87 and D8. No wire change: the golden forms and the corpus are unchanged,
    the protocol stays at 28, and no package API break (a new module, `edom_api::dispatch`,
    and `host::dispatch`).
- **Alternatives:** `dispatch(ed, name, args) -> Result<Value, WireError>` (four requests
  need what the core returns, not a value: the command a run-command runs in Lisp, the
  function a call runs in Lisp, a library approval that waits, a process id); new methods
  on `Ed` for the Lisp definitions (every package would see `define_lisp_command` and
  `apply_batch` with any `TxnSource`); making `Ed::query` ask the owner as `query_mut` does
  (a change for native packages, not this step's); moving the host's checks (a guarded
  package's keymaps and faces, process-start's `decide`) into the bindings (same
  behaviour, but a check now beside its reason in the host would sit in generated code).

## 0190 HTTPS-only in the default profile: plain http only on the owner's yes

- **Date:** 2026-11-30
- **Area:** browser security (closes Q1 of `docs/spec/web/browser-security.md`; P-03,
  SEC-0054, WV-0026).
- **Context:** Q1 had left `default` HTTPS first with a silent fallback: an `http:` URL
  was tried over `https:`, and loaded over `http:` when nothing answered (-1004, -1001,
  -1005), with a message after the fact; a TLS failure stopped the load with no way on.
  `private` never fell back. The owner wants `default` HTTPS-only too.
- **Decision:**
  - What HTTPS first upgrades (`spec/web/browser#R12`: a public domain name on the default
    port, typed, typed without a scheme, a page's link, the owner's link in a buffer of
    its own, a URL from another application) is loaded over `http:` in `default` only
    after the owner's `y` to `<host> has no secure connection; load it over plain http?
    (y/n) `, asked in the minibuffer (the line of death, browser-security R16), owner only,
    naming the host in ASCII and nothing else of the URL (R10, R12, R90). The load stops
    while it is asked. Asked whatever the failure: nothing answered, TLS, a certificate,
    or the `https:` server sending the page back to `http:` (which before was let through
    silently, in `private` too; `private` now refuses it).
  - The yes is the host's in that profile for the rest of the run: `http_hosts` is now
    (profile, host), never written to disk; the next run asks again. A yes in `default`
    never opens `http:` to a private page.
  - Kept: a host that has served the profile over `https:` (R14) is not asked about, its
    failure stops the load (a downgrade there is the attack, as HSTS has it); `private`
    never falls back; local hosts (loopback, `localhost`, `.local`, `.localhost`, single
    labels, the home network's addresses and names, `net::is_local_host`) are exempt and
    a local host typed without a scheme still falls back without a question (developer
    servers, the owner's NAS); subresources follow WebKit (`upgradeKnownHostsToHTTPS`).
  - The owner's link in a buffer of its own (R100) asks too; its yes still leaves the
    `http:` link for him to open again, as the page's, never loaded as edom's.
  - Spec: browser R12, R13 rewritten; browser-security R101 new, R100 amended, Q1 closed.
- **Not covered (recorded in R101):** a server's redirect to another host's `http:` and a
  window a page opens with nothing committed go on as WebKit sends them (R75: there is no
  one's own load to make in their place, and loading them as edom's would forge the
  owner's request); `http:` on an explicit port or a public address is not upgraded (the
  bar says `not secure`), since HTTPS there is rarely served and asking for every such
  load would make the question noise.
- **Alternatives:** a setting for HTTPS-only (Q1 asked for a behaviour, and two modes
  double the tests of the most attacked path); remembering a yes between runs (a host
  that lacked HTTPS once is no reason to send a later visit in the clear without asking);
  a page of edom's in the view instead of the minibuffer (a page can draw anything above
  the mode line; R16 puts every question below it); asking after TLS failures only for
  hosts never seen (the seen-host rule already refuses those, and a question after a
  certificate error on a new host is what Safari's and Firefox's HTTPS-only do).

## 0191 latex to the control Lisp, step 12 of the package model: edom-latex is a Lisp package, over the shared machinery the control Lisp gains

- **Date:** 2026-11-30
- **Context:** design §7 step 12 (decision 0177): the first native package ported to the
  control Lisp, over S2 and S3 (bounded runs, process buffers), S4 (`next-error`) and
  `hack-local-variables` (decisions 0179, 0180), with the `process` powers of its manifest
  (0187); same name `edom-latex`, providing `tex` and `latex` (design §8.7); its spec's
  rules carried over. The control Lisp could reach none of that machinery: its library had
  no process buffer, no location list, no file-local variables, no buffer's file, no
  trust question, no display-buffer and no forward search, and a guarded package can bind
  neither `RET` nor a key in a keymap it did not make (keymaps R90, R91).
- **Decision:**
  - **The control Lisp's library** (spec/lisp/control-library.md §3.26, R132 to R146),
    Emacs's names, each a native command of the core's (`core/src/lisp_library.rs`) the
    library runs with `run-command`, answering a value (0184): `compilation-start` (S3: a
    job of the core's for the calling principal, held to its process grants at the choke
    point; its end reaches the one function that asked, as the core's event
    `compilation-handle-exit` sent to that handler only, as a timer's is), `compilation-kill`,
    `compilation-show`; the package's location list (`next-error-set-locations`, `-clear-`,
    `-locations-p`, `-next-location`, `-goto-location`) through the core's `next-error`;
    `next-error-list-buffer` and the core's `compilation-mode`, whose `RET` is
    `compile-goto-error`, so a guarded package's list buffer visits a line's location
    without binding `RET`; `file-local-variables-alist` (the core's reader, values as data);
    `buffer-file-name`, `buffer-modified-p`, `get-file-buffer`, `find-file-noselect` (a file
    command, held to file grants as `find-file`), `file-truename`, `project-current`,
    `project-root`; `trusted-or-ask` (with WHAT, the core's untrusted error in the same step:
    a second request would find the trust question open); `display-buffer`,
    `pop-to-buffer`, `pdf-sync-forward`; and `string-search`, `plist-get`, `&optional` and
    `&rest` in `define-function`. A guarded package may run these commands (R146); each
    holds it to its own runs (a name another principal's run holds is refused; at most 8
    at once), its own list and its own list buffers. Disabling a Lisp package stops its
    runs and clears its list; `reload-init` stops every run the Lisp started.
  - **The core's event `after-load-functions`** (Emacs's, with the package's name): run
    when a package `use-package` declared has loaded, so that a package can act on the
    buffers there were before it loaded (a package's code may not run commands while it
    loads). `compilation-handle-exit` is listed beside `timer-event-handler`.
  - **`#:provides`** in a control Lisp `define-package`, read as text with the manifest
    (packages-system R120): the features it holds while enabled, and upstream setting names
    mapped onto its own (`(tex #:settings ((TeX-engine edom-latex-engine)))`), resolved as a
    native package's are (`split_setting_name`), with no "is now" note. The manifest's text
    reader reads Racket character literals (`#\(`) as one datum (R121).
  - **edom-latex** (`~/edom-packages/edom-latex`, branch `latex-lisp`) is `edom-latex.rkt`,
    about 600 lines: the master search, the log parser, the build, the overview, viewing,
    `TeX-master-file` and `TeX-master-directory` as `define-function`s. Its keys are the
    minor mode `edom-latex-mode`, whose keymap is AUCTeX's `LaTeX-mode-map` (a keymap the
    package makes, so it may bind there), turned on in LaTeX buffers from
    `after-change-major-mode-hook` and `after-load-functions`; `TeX-error-overview-mode`
    derives from `compilation-mode`. Its powers: `(process "latexmk")`, `(process
    "tectonic")` and `files` (it asks per directory: a Lisp file grant reads and writes, and
    `/` for a whole disk was too wide to ask for at trust). It runs in a sandboxed runtime of
    its own (the design call already made). The Rust crate is gone; the repository keeps
    a test crate only (`tests/`), which drives the package through the core and the real
    runtime: every test of the crate's ported, test for test.
  - **Shipping:** as design §8.2 says of Lisp packages, not in the distribution: the
    owner's init declares it, `(use-package edom-latex #:source
    "/Users/me/edom-packages/edom-latex")`, fetched by git from the repository's
    default branch, locked, trusted with his yes and loaded at once. The distribution stops
    depending on the crate; its keys (`SPC l ...`) name the commands, which exist once the
    package has loaded (stubs before, from its `#:exports`).
  - **Settings:** the package's own are `edom-latex-...` (design §2.2, §8.7: a package's
    cells are its name's); AUCTeX's name differs for one, `TeX-engine`, which `#:provides`
    maps onto `edom-latex-engine` while the package holds `tex`. The former names
    `latex-...` (decision 0182's one version) are gone. `edom-latex-build-program` is a
    choice of `latexmk` and `tectonic` (a Lisp package's setting names no program, 0101);
    `edom-latex-shell-escape-directories` is set by the owner and by no package's code, as
    every package setting, but no longer marked owner-only, which only a native manifest
    says.
  - **Changes the owner sees:** latexmk is tried and tectonic run only when latexmk is not
    found (the project's environment counts now); a log is read up to 8 Mi characters
    (16 MiB before: a sandboxed runtime is given 8 MiB of a file); errors are `user-error`s;
    the build's timeout message names `edom-latex-build-timeout`; `RET` in `*TeX errors*` is
    `compile-goto-error`; the first save in a directory asks whether the package may write
    there.
- **Alternatives:** functions of the registry owned by the core for the library (design §2's
  shape, but a guarded caller needs a `function` grant for each, decision 0184); reading
  the log on the job's thread in the core (`compilation-start`'s `after`, as the Rust
  crate did; it would need the package's file powers checked off the editor's thread);
  a `LaTeX-mode` major mode remapped from `latex-mode` (AUCTeX 14's shape, but a package
  cannot set `auto-mode-alist`, and disabling it would leave buffers without a mode);
  `executable-find` to choose tectonic before starting (one more question of the editor;
  trying latexmk first also finds it in the project's environment); `TeX-engine` as the
  setting and `edom-latex-engine` its alias (the task's wording; it contradicts §2.2 and
  §8.7, which keep a package's cells under its name and map upstream names onto them);
  `(file "/" read)` as the Rust crate's power was (a Lisp file grant writes too); shipping
  the package in the distribution's Lisp (design §8.2 keeps Lisp packages out of it).

## 0192 marginalia, wgrep and envrc stay native, step 13 of the package model: the upstream packages need C-22's rounds 2 to 4, which are not built

- **Date:** 2026-11-30
- **Context:** design §7 step 13 (decision 0177): replace edom-marginalia, edom-wgrep and
  edom-envrc with marginalia.el, wgrep.el and envrc.el run under elisp-lite, each when the
  upstream package's own tests and edom's spec rules for it pass, the GPL sources fetched
  and never committed. The step is written "as the C-22 rounds land": marginalia needs
  rounds 3 and 4, wgrep round 2 with round 4's file writes, envrc round 4. Only round 1 is
  built (C-23, C-24): overlays, core text properties, change hooks on typing, windows,
  `completing-read`, processes and file buffers are unbound with a reason
  (`unsupported.rkt`).
- **Decision:** all three stay native, unchanged. Measured, not assumed
  (`docs/design/measurements.md`, 2026-11-30):
  - **wgrep 3.0.0** does not load (`(require 'grep)`; grep.el and compile.el are not
    provided); 0 of its 6 tests pass. Past that stop it calls 27 functions elisp-lite lacks,
    most of them overlays (round 2) and file buffers (round 4), and its suite runs `grep`
    and edits through `text-read-only`. It also edits a grep.el buffer, where edom-wgrep
    edits the core's export of a prompt (PICK-0014), which includes a buffer's lines with no
    file; the export would have to become a `grep-mode` buffer for upstream to take it.
  - **envrc 0.16** does not load (`(require 'json)`, then `inheritenv`, a MELPA package, and
    `ansi-color`, `diff-mode`, `let-alist`); 0 of its 17 tests pass. It runs `direnv` itself
    (`make-process`, `process-file`; round 4) and works by a buffer-local
    `process-environment` and `exec-path` that Emacs's process functions read; edom's
    process choke point reads the project environment edom-envrc pushes, and design §4's
    row for pushing Elisp's buffer-local environment there is round 4. The trust rule
    (an `.envrc` is run only in a directory the owner trusts; SEC-0003, SEC-0012,
    SEC-0104) would be edom's glue around `envrc--direnv-export`, since upstream defers only
    to direnv's own allow list; nothing of that is weakened by staying native.
  - **marginalia 2.13** loads, but has no test suite upstream, so the step's first
    condition cannot be met; it calls 60 functions elisp-lite lacks (windows, frames,
    `documentation-property`, `where-is-internal`, `format-mode-line`, ...), and it
    annotates by advising `completion-metadata-get`, which edom's prompt (the core's,
    asking the `annotate` service) never calls. Round 4's `completing-read` with metadata is
    what it needs.
  - **Kept for when the rounds land:** wgrep 3.0.0 and envrc 0.16 with their suites are
    fetched by `scripts/fetch-elisp.sh` at pinned tags with SHA-256 sums
    (`scripts/elisp.sha256`) into `third_party/` (gitignored), and are suites of
    `run-suite.rkt` (`suite.rkt`), so each round reports how far they get. They have no
    regression floor in `suite-test.rkt` (they pass nothing). marginalia stays load-only.
    When a package converts, its repository holds edom's glue (0BSD), its manifest, tests
    and spec, and the owner gets the upstream file the same way: fetched at a pinned tag,
    checked against a recorded SHA-256, never committed.
- **Changes the owner sees:** none. `(envrc-global-mode 1)` and his `SPC p e` keys keep
  working; the distribution still lists the three crates.
- **Alternatives:** building rounds 2 to 4 of C-22 in this step (each is a round of its own
  in C-22's plan, touching the core's buffers, keymaps, prompt and process choke point;
  not a package port); edom's own Elisp re-implementations under the upstream names (not
  upstream, so not step 13; they would duplicate the native packages); converting
  marginalia on edom's spec rules alone (upstream has no suite to pass, and the prompt never
  asks Elisp for annotations, so it would not run as itself).

## 0193 Other runtimes, step 14 of the package model: a manifest's runtime names a program, run under Seatbelt as its package; `api-info` returns the catalogue as data

- **Date:** 2026-11-30
- **Context:** design §3.1 and §5, §7 step 14 (decision 0177): a package written in any
  language, as a child process speaking the protocol, started like the sandboxed Racket
  runtimes (decision 0191: `sandbox-exec`, `--socket-fd`, one principal per connection),
  and a query returning the catalogue (decision 0183) as data, as Neovim's
  `nvim_get_api_info`, so that a client library can be generated. Security is the point: a
  foreign runtime must be at least as confined as a sandboxed Racket package.
- **Decision:**
  - **The field.** A program package's manifest is `edom-package.sexp`, a file of data in
    the package's root (found after `NAME.rkt`, `main.rkt` and `NAME.el`, or named with
    `#:main`), holding one `define-package` form with the control Lisp's keys and
    `#:runtime (program FILE ARG ...)`, which it must have. FILE is a file of the package
    (relative, no `..`); each ARG a string, at most 32 of 1024 bytes. Not an interpreter
    and a file: the program is FILE, executed directly, and a script names its interpreter
    on its `#!` line, which must be an absolute path and not `env` (which would take it
    from the owner's `PATH`), and must be neither set-user-ID nor a file of the package
    where it lies (bytes nobody checked). A control Lisp file's `#:runtime` may only be
    `control`. The registry lists the package as kind `program`, whatever it declares of
    itself. The design's other `runtime` values (`(racket LANG)`, `(wasm FILE)`) are not
    built: Lisp files say what they are by their extension, and Wasm is step 15.
  - **Trust.** No new question: a program package is a store package (`#:source` or
    `#:load-path`), trusted by its content hash, which covers FILE (the "no code without
    trust" rule as `use-package` already asks it). The question says it runs a program,
    naming FILE and its interpreter. `approve-library` never makes it the owner's.
  - **How it runs.** When it loads, the host copies its listed files, each checked against
    the digest the owner trusted, into `<data>-code` beside its runtime's data directory
    (only the core writes there; the profile cannot), and starts that copy:
    `sandbox-exec -p PROFILE -D ... FILE --socket-fd 0 --id-base N ARG ...`, the core's
    arguments first, each manifest argument one `argv` entry. The profile,
    `lisp-host/sandbox/program.sb`, is the Racket runtime's less what Racket alone needs (no
    run-time code generation, no installation but an interpreter's): exec of FILE and its
    interpreter only; read the code copy, the system's libraries and those FILE and its
    interpreter link (never `/` or a directory holding the home); write its data and
    temporary directories; no network, fork, Mach services or other processes. Its
    environment is SEC-0092's list and its `TMPDIR` (no `EDOM_ROOT`); std opens every
    descriptor close-on-exec, so it inherits its three standard streams alone. Its runtime
    is `Role::Powered`, of its own (whether or not it holds powers): every request on the
    connection is `Principal::Package(NAME)`'s, held to its manifest's powers and its chain
    at the core's choke points (`process-start`, `file`, `net`, keys, calls, hooks); a
    request naming another package is refused; its ids are checked against its
    `--id-base`. It is never the owner's runtime, the shared sandbox or another package's
    library: a package that needs it, or that it needs, is reached through the core by
    name. Powers never open anything in the profile: they are used through the core, so
    the profile is derived from them only in that it holds nothing a power names.
  - **Handshake and budgets.** As the Racket runtime: `hello` with its version (the core
    accepts 3 to 29), `welcome`, `ready` with nothing between, then `load-package`, its
    definitions, `package-loaded`. It has `min(10 s, the startup timeout)` to be ready;
    invokes have the session's budget and go to the background past it; a flood is held
    back by the connection's bounded queues (the editor's thread never waits); a frame
    that is not a message closes it. Its end is a sandboxed runtime's end (broker R65):
    said once, commands fail until `restart-lisp`, never started again by itself. A new
    load of a program already started (an update) waits for `restart-lisp`.
  - **`api-info`** (protocol 29): a query in the catalogue, answered from
    `protocol/src/api_info/gen.rs`, generated from it: the protocol version, the oldest
    accepted, the largest frame, the type names, and every operation on the wire (query,
    batch operation, request, notification), each with its name, group, wire kind,
    arguments and types (structured: `("or" "int" "nil")`), return type, effect, `decide`,
    the kinds of grant a guarded principal needs, answer, version and doc. The grants come
    from a new optional catalogue field `(grants KIND ...)`, else from `decide` (`run-command`
    needs `command`, `start-program` `process`, `query` `page`, ...); `file` and `net` say
    theirs. The protocol's envelopes (`hello`, `ops`, `query`, `invoke`, `reply`, `done`)
    are protocol.md's, not operations, and are not listed. **Visibility:** every principal,
    guarded packages and `(unknown)` included, and on a buffer holding a secret: it is the
    interface, identical for every edom of the version, and reads nothing of the owner's.
  - **Proof.** `edom-test-runtime` (`tests/integration/src/bin`), a client of the protocol in
    Rust's standard library alone, its own s-expression reader and writer, as a runtime in
    Python or Guile would be. `tests/integration/tests/runtimes.rs` drives it through the
    real core: trusted by a typed yes, it asks `api-info`, defines commands, edits through
    one undoable transaction; is refused a program, a file, a host, a key outside its
    keymaps and naming another package, with no question; its own attempts at a file, the
    home, TCP and Unix sockets, another program and a write outside are refused by the
    operating system, its environment and descriptors are clean (the probe seen failing
    first with the network, `/private/etc` and exec allowed); a flood of 20,000 queries
    never holds up the pump; an exit, a silent start and a garbled one are each said and
    touch nothing else; a `#!` script runs under its interpreter; bytes changed after the
    trust never run.
  - Spec: model R88, R89 (R25 now tested), packages-system R122, R123, broker R89 to R92.
    Protocol 29. No package API break; no repository outside edom changes.
- **Alternatives:** `(program INTERPRETER FILE)` with an interpreter named by the manifest
  and found on `PATH` (the program that runs would be the owner's `PATH`'s choice, and
  decision 0101 keeps programs found on `PATH` the owner's to name); the program run from
  the store where it lies (a `#:load-path` directory is the owner's and changes after
  trust; only a checked copy is the trusted bytes); granted files and hosts opened in the
  profile (two checks of one grant, and a path rule in Seatbelt follows links the broker's
  handles refuse, broker R80); the Racket profile as it is (it allows run-time code
  generation, which a program does not need); a JSON framing (design §5: only if a real
  package needs it); hiding `api-info` from guarded principals (it is public interface;
  hiding it protects nothing and makes clients guess); envelopes in `api-info` (they are
  fixed by the protocol's text and versioned with it, not catalogue operations).

## 0194 `advise_command` removed: package API 35

- **Date:** 2026-11-30
- **Context:** decision 0185 put every language's advice in one table at the registry and
  kept `Ed::advise_command`, the old `:around` wrapper, as a deprecated alias of
  `Ed::advise` for one API version; decisions 0186 and 0187 kept it one version more each,
  because edom-helia still called it. edom-helia now gates its commands with `Ed::advise`,
  and no package repository calls `advise_command`.
- **Decision:** `Ed::advise_command` and its catalogue entry are gone; `PACKAGE_API_VERSION`
  is 35 and `edom-api`'s crate version 0.35. A package that wrapped a command with it writes
  `ed.advise(name, AdviceHow::Around, |ed, inv, next| .., AdviceProps::default())`, whose
  `next` returns the command's value. The package repositories change only their
  `Cargo.lock`.
- **Alternatives:** keeping the alias for good (two ways to do one thing, and the old one
  swallowed a refusal into the echo area instead of returning it).

## 0195 exec-path in the core: `executable_find` and `exec_path`, and the control Lisp's `executable-find`

- **Date:** 2026-11-30
- **Context:** packages need Emacs's `executable-find`: whether a program is there, and
  where, before they offer or start it. The core had `ProcessAccess::installed` (whether a
  `ProcessCommand` would find its program on its `PATH`, no project environment), and
  edom-helia kept a private `find_helia` that looked on `PATH` and then in the nix,
  Homebrew and cargo directories an application opened from the Finder lacks on its `PATH`
  (HEL-0010). The control Lisp had no `executable-find`; elisp-lite's reads the runtime's
  own `PATH`.
- **Decision:**
  - **Core** (processes R87): `ProcessAccess::exec_path(dir)` is Emacs's `exec-path`: the
    absolute entries of the `PATH` a program started in `dir` now would get (the project
    environment computed before, when it sets `PATH`; else the editor's), then
    `INSTALL_DIRS`, helia's list made the core's (`/run/current-system/sw/bin`, the per-user
    and default nix profiles, `~/.nix-profile/bin`, Homebrew, `/usr/local/bin`,
    `~/.cargo/bin`). `executable_find(program, dir)` answers the first executable regular
    file of that name, as an absolute path. A program is a name: one with a `/` finds
    nothing (a guarded package must not probe paths with it). Packages reach both through
    `Ed::processes()`, on any thread; no new `Ed` method, no API break beyond 0194's.
  - **Finding is not running.** Neither runs anything or is checked; what it found still
    starts only through the choke point, held to the principal's `process` power (a native
    package's power names the program, which matches the found path's file name, as
    before). The project environment is asked with no wait: what direnv computed before
    (a provider may start computing one for a trusted project, as a program started there
    would).
  - **A start by name is unchanged:** it still looks on `PATH` alone. A package that wants
    a program found after `PATH` runs it by the path answered, as edom-helia did.
  - **The control Lisp** gains `(executable-find COMMAND [REMOTE])` (control-library R147),
    a native command of the library's (decision 0191) for the current buffer's default
    directory; a guarded package may run it. REMOTE is not supported.
  - **edom-helia** uses `executable_find("helia", None)` (edom's own `PATH`, not a
    project's: its R31) in place of `find_helia`, which goes.
- **Not done:** elisp-lite's `executable-find` still reads the runtime's `PATH` (empty in
  the sandbox) and not its `exec-path` variable or the core's; routing it through the core
  is round 4 of C-22, with the buffer-local `exec-path` (design §4). A program on a host
  (Emacs's REMOTE) is not looked for.
- **Alternatives:** putting `INSTALL_DIRS` on edom's own `PATH` at startup (every program
  started by name would change where it is found, a wider change than finding); an
  `Ed::executable_find` beside `processes()` (two ways in, and a catalogue entry for a
  method that only forwards); waiting for the project environment (`PROJECT_ENV_WAIT`, up
  to a minute on the caller's thread).

## 0196 A file a package keeps in step is watched by auto-revert's watcher for it: `file-changed-on-disk-functions`

- **Date:** 2026-11-30
- **Context:** edom-helia's synced notes (HEL-0014) are kept in step by the package: the
  device's replica writes other devices' changes into the file, and the package merges them
  into the buffer beside unsaved edits. The core's auto-revert left such a buffer alone
  (`service::WatchesFile`, FILES-0016), so the package ran a thread of its own that read
  every synced file whole every 0.5 s. The core already had a watcher that does this better:
  one `stat` per file per `auto-revert-interval`, a read only when the stat changed or the
  stamp is racy, results handed to the editor's thread through the front end's waker. No
  notification let a package hear it.
- **Decision:**
  - **One event** (files R98, the smallest fit): `file-changed-on-disk-functions`
    (`event::FileChangedOnDisk`, native packages only, `lisp: false`), with the buffer and
    the file's bytes as UTF-8, or nothing when the file is gone. A buffer whose file a
    package watches is now watched by the core whatever the auto-revert modes; each finding
    goes to that event instead of a revert; the stamps move on so the same change is handed
    over once and nothing asks about it (R43 revised, R33 extended). Turning a minor mode on
    or off rebuilds the watcher's list, so `helia-sync-mode` turned on by its key is watched
    from the next look.
  - **edom-helia** drops its thread, `HELIA_SYNC_POLL` and the test clock
    (`set_helia_sync_poll`, `set_helia_sync_manual_clock`, `helia_sync_advance`); its tests
    look with `Editor::auto_revert_check_now`. What a change does in the buffer is
    unchanged (its R24, R80).
  - Not a package API break: a new event type and its `Hook` impl; API 35 (0194) covers it.
- **What the owner notices:** another device's change reaches an open synced note within
  `auto-revert-interval` (1 s by default, his to set) instead of 0.5 s; one thread fewer and no
  whole-file reads every half second.
- **Alternatives:** the `revert` service (Emacs's `revert-buffer-function`): auto-revert
  never reverts a modified buffer, and helia's merge beside unsaved edits is the point;
  a general `file-notify-add-watch` for packages (Emacs's filenotify: a watch per path with
  a callback, more API than one package needs); passing only the buffer and letting the
  package read the file (a read on the editor's thread); hearing it from Lisp (the event
  carries a file's text; a Lisp package that keeps a file in step would need `WatchesFile`
  from Lisp first).

## 0197 A feature lists the upstream functions its package defines: `Feature::functions`, `#:functions`

- **Date:** 2026-11-30
- **Context:** model R8: a Rust or control Lisp package defines only names under its own
  prefix, or names its manifest lists for the feature it provides. A feature listed
  commands, keymaps, settings and hooks, not functions; yet four packages define upstream
  functions as cells of the registry (decision 0184), which Emacs code calls by their
  upstream names: edom-bookmark (`bookmark-all-names`, `bookmark-get-filename`,
  `bookmark-location`), edom-dired (`dired-get-marked-files`, `dired-get-filename`,
  `dired-current-directory`), edom-lsp (`eglot-current-server`, `eglot-managed-p`,
  `lsp-workspace-root`) and edom-latex (`TeX-master-file`, `TeX-master-directory`). No
  manifest could make those true of R8.
- **Decision:** a feature has `functions`: `Feature::functions(&[NAME, ...])` in Rust (a new
  field and builder; `Feature` is built with `Feature::new`, so no package breaks), and
  `#:functions (NAME ...)` in a control Lisp `#:provides` entry, beside `#:settings`, in
  either order (packages-system R120; at most 64). The four packages list theirs (branch
  `leftovers` in each). Like a feature's commands and keymaps the list is declarative: the
  core reads it and nothing checks names against it yet (model D1, D4).
- **Not done:** enforcing R8. The native packages' features list neither their commands nor
  their keymaps (decision 0182's open item, the step 11 audits), so a check now would refuse
  `dired`, `magit-status` and the like; it lands with those lists.
- **Alternatives:** functions under the package's prefix with the upstream name as an
  alias (the registry has no function aliases, and Emacs code calls the upstream name);
  treating every name of a provided feature's prefix (`dired-`) as the package's (a feature
  does not own a prefix: `dired-` names are also dired-x's and the owner's).

## 0198 A program runtime stats only its own paths; the Racket runtime keeps every path's metadata

- **Date:** 2026-11-30
- **Context:** both Seatbelt profiles, `lisp-host/sandbox/runtime.sb` (a sandboxed Racket
  runtime) and `program.sb` (a package's program, decision 0193), allowed
  `file-read-metadata` of every path: a sandboxed package could learn whether any file on
  the machine exists, its type, size and times (broker D6).
- **Decision:**
  - **`program.sb` is narrowed** (broker R93): metadata of what it may read or write (the
    rules that allow `file-read*` cover it), of each directory above those paths
    (`ANC_<n>`, a `-D` parameter each, generated by `program_command`, so that realpath
    walks reach them), and of `/dev/fd`. Every other stat is refused with EPERM. Every
    runtime test passes under it; the probe now stats a directory outside and the owner's
    `~/Library` and is refused both (seen allowed first with the old rule).
  - **`runtime.sb` keeps `file-read-metadata` of every path.** Narrowed the same way,
    Racket started and the escape suite passed, but elisp-lite's file predicates
    (`file-exists-p`, `file-readable-p`, `file-directory-p`, `file-attributes`, and
    `insert-file-contents`'s existence check) stat paths in the runtime, while a path the
    owner granted a package is reached through the core's broker, which has no metadata
    operation: a granted file outside the sandbox's own directories looked missing
    (`sandbox::elisp_file_functions_refused_by_the_os_ask_the_core` failed with
    `file-missing`). Narrowing it needs a `metadata` operation on the protocol's `file`
    request, decided as a read is, and elisp-lite asking it when a stat is refused.
- **What is still told:** a name that does not exist answers ENOENT under the narrowed
  profile (the lookup fails before the rule is asked), so a program can tell that a path
  exists (EPERM) from one that does not; not its type, size or times.
- **Alternatives:** narrowing both and keeping a list of extra paths for elisp-lite (the
  paths are whatever the owner grants, known only to the core); `(allow file-read-metadata
  (subpath "/"))` minus the home directory (Seatbelt's later rules win, but the rest of the
  machine is still told); a `require-not` ancestor filter in Seatbelt (it has none for
  "directories above").

## 0199 The packages published under edom-editor: `just app` clones the distribution and builds it with this checkout's crates

- **Date:** 2026-11-30
- **Context:** edom and its package repositories (decision 0182) are to be published under
  the GitHub organisation `edom-editor`: `https://github.com/edom-editor/edom`, `.../dist`
  and `.../edom-NAME`. Someone who clones edom alone and runs `just app` got the core
  without its packages, because the distribution was only looked for at
  `~/edom-packages/dist`. The package repositories name edom's crates by absolute path and
  each other by `../edom-NAME`, which only the owner's machine has.
- **Decision:**
  - **Published repositories name crates by git URL**, each repository's `main` branch
    (`edom-api = { git = "https://github.com/edom-editor/edom", branch = "main" }`,
    `edom-vc = { git = "https://github.com/edom-editor/edom-vc", branch = "main" }`), with
    `Cargo.lock` pinning the commits. Every repository uses the same spelling (`branch =
    "main"`), since Cargo counts a differently spelt reference as another source and
    `links = "edom-api"` would then refuse the build. The owner's working repositories keep
    their paths; the published branch of each is an export made from them.
  - **`just app` obtains the distribution.** `dist` is `EDOM_DIST` when set, else
    `~/edom-packages/dist` when it is there (the owner's, so his workflow is unchanged),
    else `distribution/` in the checkout (gitignored). `app` and `app-dist` clone
    `https://github.com/edom-editor/dist` there when it is that default and absent;
    `just fetch-dist` clones or updates it (`git pull --ff-only`, after restoring
    `Cargo.lock`). `EDOM_DIST=none` builds the core alone, as a missing distribution did.
  - **The app is built from one checkout.** `scripts/dist.sh DIR cargo ...` runs cargo on
    a distribution; when its `Cargo.toml` names edom by URL, each of edom's crates its
    `Cargo.lock` names is patched to this checkout (`--config patch."URL".NAME.path=...`).
    The bundle carries this checkout's Lisp (scripts/make-app.sh), so its Rust must be the
    same revision's whatever edom commit the distribution pins; the packages stay at the
    commits it pins. A distribution that names edom by path (the owner's) is built as
    before, with no patch.
- **Install:** `git clone https://github.com/edom-editor/edom && cd edom && nix develop &&
  just fetch-elisp && just app && open target/edom.app` gives the app with every package.
- **Alternatives:** a cargo git dependency of edom on the distribution (a cycle: the
  distribution depends on edom-shell); vendoring the packages into edom (undoes decision
  0182); a git submodule (one more step, and a commit of edom to move on each package
  release); building the distribution against the edom revision its `Cargo.lock` pins
  (two edoms in one bundle, the pinned Rust and the checkout's Lisp, and a protocol
  mismatch whenever they differ); naming the owner's layout only through `EDOM_DIST` in
  his environment (changes his workflow).

## 0200 Lists sort by what was picked most recently, by default: `completions-sort`, and every path prompt is a file prompt

- **Date:** 2026-11-30
- **Context:** the owner wants file pickers, buffer switching, command lists and queries to
  offer what he used most recently first, by default, as vertico does with
  `vertico-sort-function` set to its history sorting fed by savehist and recentf. edom
  had the means (decision 0049's picks) but most prompts did not opt in (`sorted_by_use`),
  the order was prescient's (the five most recent, then by frequency), and file prompts kept
  the directory's order. A page's upload prompt completed paths but had no category, so
  marginalia did not annotate it; several other path prompts had none either.
- **Decision:**
  - **The setting `completions-sort`**, as Emacs 29/30 names it (edom's minibuffer is
    vertico's, but the setting edom can name after Emacs itself is the built-in one; its
    `historical` is Emacs 30's): `historical` (the default), `alphabetical`, or `nil`
    (`#f`). `historical` puts the candidates picked from the prompt's list first, most
    recent first, then the list's own order or the best match; `alphabetical` sorts a
    list that does not keep its order alphabetically; `nil` uses nothing picked. Picks
    are recorded whatever it says, so turning it back on loses nothing. The project file
    picker follows it.
  - **Recency alone.** A list's order is its picks by recency; at most 200 kept, the most
    recent. The count is still written in the picks file (its format is unchanged) and
    orders nothing.
  - **Every prompt has a list unless its order means something** (minibuffer R102): the
    one it names; else a file prompt listing a directory has `file`; else, for a prompt
    that does not keep its order, its category's (`commands`, `themes`, `workspaces`,
    `bookmarks`, `variable`, `package`, `face`, `unicode-name`), else its history's
    (`history:NAME`). So `M-x` and describe-command, describe-variable, describe-face,
    insert-char, themes, workspaces, bookmarks and every Lisp prompt with a history or a
    category sort by recency. Buffer switchers and project lists already list the most
    recently used first (Emacs's buffer list order), and keep it. Pickers of lines,
    matches and places, the URL prompt and the kill ring keep their own ranking.
  - **`keep_order()` is "my order matters"**: such a prompt is not given a list by its
    category or history; a list it names goes first, then its order (tier, recency, order:
    `Order::Source` now sorts by recency after the tier when there is a list). The callers
    are choices (transient, y/n), logs, headings, the kill ring and lists already most
    recent first. The control Lisp's `completing-read` keeps its order (R40) after the
    picks of its category or history, as vertico sorts completing-read.
  - **File prompts** (R105): the list `file` holds every file picked at a file prompt and
    every file opened (recentf's), as absolute paths; a prompt listing a directory puts the
    entries of that directory found in it first, most recent first, then the directory's
    order. Nothing else changes: `RET` with nothing typed takes the input, entering a
    directory and `DEL` work as before. A remote directory is not ordered.
  - **Never ordered:** a secret prompt (no list whatever it names, R103); an owner-only
    question other than a file prompt, so that `always` at a page's permission question is
    never first by habit; another principal's prompt (R100). A page never sees a prompt's
    list or its order: its upload question answers only the accepted path.
  - **Every path completion is a file prompt** (R106): `CompletionSource::category`, which
    `PathCompletion` answers with `Category::Files`, gives a prompt that names no category
    the source's. So the upload and folder questions, a download's "save to",
    `trust-directory`, `approve-library`, the undo history's purge, `pdf-save-as`, and
    dired's create-directory, copy and rename are annotated by marginalia (size, modes,
    age) and ordered as find-file's. Embark's rename now completes paths; "Move buffer to
    workspace" has the `workspace` category; edom-bookmark's `bookmark-set` the
    `bookmark` category; edom-magit's diff of two files completes paths. The upload
    question has no preview: it would show files in the page's window.
- **Alternatives:** `vertico-sort-function` (a function-valued setting: edom's settings are
  typed values, and vertico is not loaded; `completions-sort`'s names fit); keeping
  prescient's frequency after the five most recent (the owner asked for most recent first,
  and one rule is easier to predict); feeding file prompts from the recent-files list alone
  (it has no times to merge with the answers of prompts that open nothing, such as an
  upload); ordering every prompt with a history, kept order or not (a log or a list of
  choices would move); a separate `fixed_order()` builder (`keep_order` already says it,
  and its callers are exactly those lists).

## 0201 CI with Nix: the dev shell's store as one cache entry, and the package repositories checked against edom's main

- **Date:** 2026-11-30
- **Context:** The first runs on GitHub (macos-15) installed Nix with
  DeterminateSystems/nix-installer-action and cached the store with
  DeterminateSystems/magic-nix-cache-action. Each of the three jobs built the dev shell
  itself, so a cold run built libghostty-vt's Zig derivation three times (four minutes each,
  in parallel); the dev shell step took five minutes. Magic Nix Cache uploads each store
  path as an Actions cache entry of its own (over 800 after two runs), paths from
  cache.nixos.org too, and only in the job's post step: the first run, cancelled, uploaded
  nothing, so the second built libghostty-vt again. A warm run still took 1.5 minutes to
  enter the dev shell after 45 seconds of installing Nix, and every job carried an error
  annotation about FlakeHub, which the action now leads to (an account). Cargo's cache was
  actions/cache of `~/.cargo` and `target` keyed on `flake.lock` and `Cargo.lock`; the
  workspace's own artefacts in it are rebuilt anyway (a checkout's files are new). The
  package repositories (decision 0182) and the distribution had no CI.
- **Decision:**
  - **The Nix store is one Actions cache entry per flake** (nix-community/cache-nix-action,
    the whole `/nix`, keyed on `flake.nix`, `flake.lock` and `nix/`), with Nix installed
    by nixbuild/nix-quick-install-action (single-user, seconds; the installer that action
    is made for). A composite action, `.github/actions/nix`, does it for every job:
    restore; when the entry is missing, build the dev shell and save the entry at once
    (not at the job's end, so a failing check does not lose it); put the dev shell's cargo
    and rustc on PATH. No restore by prefix: a flake change starts from an empty store, so
    old paths never accumulate and no garbage collection is needed.
  - **ci.yml's `nix` job warms the cache** (lookup only on a hit, so it takes seconds) and
    builds cargo-deny's closure with the dev shell; `check`, `timing` and `dependencies`
    need it and restore the entry. libghostty-vt is built once per flake change, not once
    per job.
  - **Cargo's cache is Swatinem/rust-cache**: one entry per toolchain and `Cargo.lock`
    (`shared-key: edom`), the dependencies only (it drops the workspace's own artefacts),
    saved by `check` on main, even when a test fails, and restored by `check` and `timing`
    elsewhere. It needs `rustc` and `cargo` on PATH, which the composite action provides.
  - **The package repositories and the distribution share one reusable workflow**,
    `.github/workflows/package.yml` (`workflow_call`), which each repository's
    `.github/workflows/ci.yml` calls at `@main` (push to main, pull requests, by hand). It
    checks the repository out with edom's main beside it, uses the same composite action
    (its own cache entry, per repository), writes `.cargo/config.toml` patching edom's
    crates to that checkout (`scripts/dist.sh DIR patch`, the patches `just app` uses),
    compiles edom's Lisp there, and runs `just check` in edom's dev shell; the distribution
    runs `just fmt-check lint test` and `cargo build --bin edom`. A package is checked
    against edom's main, as the app is built (decision 0199) and as the owner tests
    locally, not against the edom commit its `Cargo.lock` pins: that commit's Lisp is not
    compiled in Cargo's checkout, and its specs are not those `check-spec` reads.
  - **edom's packages.yml runs that workflow over every package repository and the
    distribution** after `ci` passes on a push to main (or by hand), against that commit:
    an API change is seen breaking a package once it lands, as `just test-packages` shows it
    locally. It is a workflow of its own, so it is not a required check and does not turn
    `ci` red; four at a time, and it saves no Cargo cache (fourteen entries would crowd out
    `ci`'s within the repository's 10 GB).
  - The reusable workflow is named at `@main`, not by commit, unlike every action: the
    repositories are checked against edom's main, so the workflow that does it follows main.
- **Alternatives:** keeping Magic Nix Cache (works once its uploads finish, but a cache
  entry per path, uploads lost with a cancelled job, rate limits, and FlakeHub's prompts);
  Cachix, considered and set aside for now: one free public cache would let all fifteen
  repositories share libghostty-vt's build, and keep it after an idle week, where the
  Actions cache is per repository and evicts an entry unused for seven days, so a quiet
  package repository builds libghostty-vt again (four minutes). It needs an account and
  an organisation secret; revisit it if package CI is slow after that eviction (it would
  go in `.github/actions/nix` beside the Actions entry, read-only without the secret); FlakeHub Cache (paid, an account); actions/cache of `/nix` by hand
  (what cache-nix-action does, without its handling of the store database); keeping
  actions/cache for Cargo (keeps the workspace's artefacts, which are rebuilt anyway, and
  never refreshes an entry while `Cargo.lock` is unchanged); sccache (not wanted); each
  package repository testing the edom commit its `Cargo.lock` pins (see above); a scheduled
  run in each package repository instead of edom's matrix (finds a break a day late).

## 0202 The cursor blinks: Emacs's `blink-cursor-mode`, timed by the engine, drawn by leaving the cursor out

- **Date:** 2026-12-11
- **Context:** the owner finds it hard to see where the cursor is. edom's cursor never
  blinked (`docs/engine.md` said so for terminals; text windows did not either). Emacs
  blinks it by default on a graphical display (`blink-cursor-mode`, with
  `blink-cursor-interval`, `-delay` and `-blinks`).
- **Decision:**
  - **Emacs's mode and settings, Emacs's defaults:** on; half a second lit and half dark,
    starting half a second after the last key, ten blinks and then lit until the next
    key. `blink-cursor-blinks` 0 or less blinks for as long as nothing is typed. The
    interval and delay are clamped to 0.05 s to a day, so a 0 does not ask for a frame at
    every turn of the event loop.
  - **The core keeps the settings, the engine the clock** (`docs/engine.md`, "Deadlines"):
    the phase is a pure function of the last key, click or scroll and now
    (`BlinkCursor::phase`), and its next change is one more entry in `next_deadline`, so
    the shell wakes twice a second while blinking and not at all once the blinks are over.
  - **Only while edom has the keyboard,** as Emacs stops on focus-out: the shell tells the
    engine on winit's `Focused`. An engine starts without it, which keeps headless hosts and
    every existing deadline test free of it.
  - **A dark spell leaves the live cursor out of the frame** and keeps its rectangle, so
    input methods, accessibility and the tests' `cursor_rect` see it where it is. Hollow
    cursors (other windows) do not blink, as in Emacs. A focused terminal's cursor blinks
    the same way; the program's own blink request (DECSCUSR) is still not followed.
- **Alternatives:** macOS's insertion-point blink period (`NSTextInsertionPointBlinkPeriodOn`;
  edom's names are Emacs's, and a setting the owner can change in Lisp is what he wants);
  fading the cursor in and out (a frame every few milliseconds for a cue the hard edge
  already gives); a timer thread in the engine (the engine has no clock by design);
  blinking forever by default (Emacs's ten blinks keep an idle edom from drawing).

## 0203 Emacs's customize commands: `customize-set-variable` reads a setting from anywhere

- **Date:** 2026-12-11
- **Context:** the owner, told by edom-agda's message to run `M-x customize-set-variable`,
  found there was no such command: the only way to set a setting for the session was to
  open `*Settings*` (`list-settings`) and find its line among several hundred. The
  message, two docs and the program-setting refusals all named the command.
- **Decision:** Emacs's names, as decision 0055 does for the rest of customize.
  `customize-set-variable` (and `set-variable`, the same command) reads the name with
  completion over every setting `*Settings*` lists, each annotated with its value and the
  first line of its doc, then reads the value exactly as `RET` in `*Settings*` does, and
  sets it as a command, so for the session only and as the owner (a guarded package
  running it is still that package). With arguments it reads less: a name, or a name and
  a value. `customize-variable` (and `customize-option`) shows `*Settings*` at the
  setting's line; `customize` is `list-settings`. Nothing writes the init files: `w` in
  `*Settings*` still copies the `setopt` form.
- **Alternatives:** Emacs's `set-variable` for any variable of the control Lisp too (its
  variables are set with `setq` in `M-:`; settings are what the owner customizes); a
  Custom-style buffer per setting with widgets (more to build than a prompt that already
  checks the type); changing the messages to name `list-settings` (the command they
  named is the one an Emacs user reaches for).

## 0204 Demo videos are filmed by the app itself in an invisible scripted run

- **Date:** 2026-11-30
- **Number:** written as 0201; main took 0200 and 0201 first (completion order, CI), so it is
  0204 (written as 0202 on its branch, renumbered at merge: 0202 went to the blinking cursor).
- **Context:** edom needs demo videos (a README's GIF, an MP4) that show the app as it is
  used: the owner's keys, the which-key panel, pickers with marginalia, terminals, pages,
  magit. Recording the screen needs a visible window and the Screen Recording permission,
  takes the owner's screen while it runs, and records whatever else is on it. The engine
  can already draw a frame into memory (`Engine::render_to_frame`), the shell's test
  scripts already drive the real app with invisible windows (WV-0058), and WebKit draws a
  page into a picture on request (`snapshot`); only the web views are missing from the
  engine's frame, since they are native views over its box.
- **Decision:**
  - **The real app films itself.** A script step `film DIR [FPS]` makes the shell's script
    runner render the focused frame into memory at a steady rate, the same frame the window
    shows, and paste over each web view's box the newest picture WebKit drew of it, scaled
    to the box and clipped to what is shown. The run is the app as the owner runs it
    (Lisp, init files, packages, which-key on its timer, web views, terminals); its window
    is invisible. `pace MIN MAX` makes `key` and `type` steps type one chord at a time with
    pauses from a fixed pseudo-random sequence; `caption TEXT` puts a line in the echo
    area; `size W H` sizes the window. Rules: `spec/shell/film.md`.
  - **Frames are written only when they change**, as PNG files (the `png` crate, already
    built for vello), with a concat-demuxer manifest (`frames.ffconcat`) giving each file
    how long it was on screen. A 2560x1600 frame is 12 MB as BMP and a few hundred kB as
    PNG; most of a demo is the same picture for a while. Comparing, pasting, decoding and
    encoding run on the film's threads; the editor's thread only renders. Frames that would
    queue beyond six are dropped and counted, never the web views' pictures.
  - **`just demo`** builds the distribution's app and `edom-webview`'s `invisible` example
    (a watch that runs a program as the windowed tests run the shell: killed at once if a
    window of it is on the screen or it is active; the check is now
    `edom_webview::visibility_problem`, which the tests' watch shares), then
    `scripts/demo.py` runs each shot of `demo/shots/` and makes of each a GIF and an MP4,
    `TOPIC-N-what` (`terminals-2-evil.gif`), at most about 20 seconds, with `index.md`
    listing them: a README shows one feature at a time, and a short GIF stays small (under
    5 MB; one that is not is made again at a lower rate or width). ffmpeg is taken from
    `PATH`, or `nix run nixpkgs#ffmpeg`; it is not in the dev shell. One long film, joined
    from the shots, was the first version; per feature replaced it (2026-12-01).
  - **The demo's app is built as `app-dist` builds**, in its target directory with its
    flags (`--remap-path-prefix` of the home and the checkout, no debug information): help
    shows a Rust command's source as `./core/src/...` or `~/.cargo/git/...`, never the
    owner's home. The window has macOS's title bar (`--titlebar`), which a film does not
    show, so the strip edom keeps clear for the window buttons is not an empty band.
  - **Nothing of the owner's is in a film.** Each shot runs with `HOME` a new demo home,
    as a `--script` run (no session, history, trust, grants, packages, cookie jar,
    Keychain key, instance lock or daemon of terminals: spec/shell/app#R6, R7, R10, R11)
    with `--web-ephemeral`. Of the owner's configuration only `keys.rkt`, `ui.rkt` and
    `commands.rkt` are copied (his keys are the point of the demo); `private.rkt`,
    `web.rkt` (his search engine) and `packages.rkt` (remote control, his notes, a package
    from his own directory) are not; `demo/config/demo.rkt` fixes the theme. The project
    is a clone of edom's public history (the local `public` branch as it is at the run, or
    the published repository). The home is made under `/tmp`, not in the work directory,
    whose path may name the owner, and the checkout's compiled Lisp is copied into it, so
    help's paths name no directory of his.
    The terminal's shell reads the demo home's `.zshrc`, whose prompt shows no user or
    host name.
  - **The page is a real one**, `https://en.wikipedia.org/wiki/Emacs` by default
    (`--page`): a fixture page shows less of what browsing in edom is, and a public page
    is no one's data. The cost is that the shot depends on the network and the page's
    current text.
  - **Revised 2027-01-02.** `--app` films a bundle that is built already. Its programs are
    copied out and signed again, and the builder's home in their source paths is replaced by
    a demo home of the same length. Nothing of the owner's configuration is copied unless
    `--config` names one: the clips show edom's default keys. Shots are `TOPIC.script`, work
    in invented projects that `demo/setup/` makes, and may not list a directory, because
    dired shows the owner's login name. Spelling cannot be filmed, because a scripted run has
    no spell checker, nor can images and PDFs, whose picture comes out white. A GIF is at
    most 1.5 MB, without dithering. The page is the documentation of Rust's standard library
    (MIT or Apache-2.0), since Wikipedia's text is under a share-alike licence.
- **Alternatives:** screen recording (`screencapture -v`, AVFoundation): visible window,
  a permission, the owner's screen; an engine-level front end like
  `engine/examples/headless_frames.rs` with Lisp added: a second front end to keep in step
  with the shell (which-key's timer, web views, terminals, the shell's own steps), and
  web pages would need their own WKWebView host; one frame per key into BMP files (the
  existing `frame` step in a loop): no timing for a video, 12 MB a frame; ffmpeg in the
  dev shell: a large closure for one recipe (the owner decides).
