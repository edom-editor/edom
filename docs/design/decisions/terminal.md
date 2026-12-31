# Decisions: terminals in the editor, on libghostty

Same format as `../decisions.md`. This covers rows 4 and 7 of `../../notes/porting.md`: a terminal
emulator in a buffer, where the owner's shells and agents (Claude Code, OpenCode) run. The
owner has decided the emulator: **"I'd like to use libghostty in edom in a gpu accelerated
way"**, and added: **"we want as much as possible to be gpu accelerated."** What follows is
how, what was tried, and what is still to be decided. Everything said about libghostty was
checked on 2026-11-15 against the sources cited; what was not checked says so.

The entries are recommendations until the owner accepts them. TERM-0004 and TERM-0006 are
already implemented on the branch as a spike (`terminal/`, `nix/libghostty-vt.nix`).

## TERM-0001 What libghostty is today

- **Date:** 2026-11-15
- **Finding.** There is one library an outside program is meant to use, and it reached 1.0
  nine days ago.
  - **`libghostty-vt`** parses what a program writes and keeps the terminal's state: screen,
    cursor, scrollback, modes, styles, hyperlinks, Kitty graphics, prompt marks. It draws
    nothing and owns no pty. 1.0.0 was released 2026-11-06 and 1.0.1 on 2026-11-11
    (<https://lib.ghostty.org/vt/1.0.1/release-notes.html>). It is released separately from
    the Ghostty application, with its own `vt-X.Y.Z` tags
    (<https://github.com/ghostty-org/ghostty/tags>) and its own tarballs at
    `https://release.files.ghostty.org/libghostty-vt/VERSION/`, signed with minisign; that
    directory "is the only place releases are published" (`PACKAGING-LIBGHOSTTY.md` in the
    1.0.1 tarball).
  - **The fuller libghostty** (fonts, the Metal and OpenGL renderers, surfaces, the pty and
    IO threads) exists only as `include/ghostty.h`, whose first lines in the 1.0.1 source
    read: "Ghostty's internal embedder API, a.k.a. 'libghostty-internal'. The only consumer
    of this API is the macOS app, and while it is fairly comprehensive, it is tailored to the
    needs of the macOS app and not designed for external use, hence why most functions are
    undocumented and some are macOS-specific ... External embedders should instead use
    `libghostty-vt` or other related packages." It has no version, no stability promise and
    no release artefact of its own.
  - **Further libraries** (input, GPU rendering, GTK and Swift widgets) were announced as
    the plan in <https://mitchellh.com/writing/libghostty-is-coming> (2025-09-22). I found
    no released renderer library and no date for one. Input encoding (keys, mouse, paste,
    focus) has meanwhile shipped inside `libghostty-vt`.
- **C API surface** (headers in `include/ghostty/vt/`, 31 files, about 14,000 lines with
  documentation, 184 exported functions counted with `grep GHOSTTY_API`):
  terminal (`terminal.h`), render state for renderers (`render.h`), cells and rows
  (`screen.h`, `grid_ref.h`, `style.h`), selection and selection gestures (`selection.h`),
  search (`search.h`), formatting the screen as plain text, VT or HTML (`formatter.h`), key,
  mouse, paste and focus encoders (`key.h`, `mouse.h`, `paste.h`, `focus.h`), Kitty graphics
  (`kitty_graphics.h`), snapshots of a whole terminal (`snapshot.h`), and stand-alone OSC and
  SGR parsers. Reference: <https://lib.ghostty.org/vt/1.0.1/>.
- **Stability.** "The C ABI is stable. A program built against one 1.x release keeps working
  with every later 1.x release." A minor release may only add functions, types, enum values
  and fields at the end of sized structs; "nothing is removed, resized, reordered or
  re-typed" (<https://lib.ghostty.org/vt/1.0.1/stability.html>). Semantic versioning; the
  shared library's name carries only the major version. The snapshot byte format is
  excluded from the promise. The library describes its own type layouts at run time
  (`ghostty_type_json`), which the spike uses to check its declarations.
- **Licence.** MIT (`LICENSE` in the tarball: "Copyright (c) 2024 Mitchell Hashimoto, Ghostty
  contributors"). The code compiled into the library from other projects is listed in
  `deps/libghostty-vt-third-party.json`: highway (Apache-2.0 OR BSD-3-Clause), simdutf
  (Apache-2.0 OR MIT), uucode (MIT AND Unicode-3.0), wuffs (Apache-2.0 OR MIT), translate_c
  (MIT). **A 0BSD project can link and redistribute all of these.** They are permissive and
  place no condition on edom's own licence; what they require is that a distributed binary
  carries their copyright and permission notices. edom's source stays 0BSD; a shipped app
  bundle needs a notices file with these texts. (This is a reading of the licence texts, not
  legal advice. edom's licence itself is still listed as open in `../decisions.md`.)
- **Platforms.** "We build and test libghostty-vt for Linux, macOS, iOS, Android, FreeBSD,
  Windows, WebAssembly, and bare-metal RISC-V and ARM"
  (<https://libghostty.tip.ghostty.org/>). It needs only libc.
- **How it is built.** With Zig, exactly 0.17.x for 1.0.x: "each libghostty-vt release
  requires a specific Zig version ... Any Zig 0.17.x works, but Zig 0.16 and Zig 0.18 do
  not" (`PACKAGING-LIBGHOSTTY.md`). The build can run offline from two tarballs (source and
  Zig dependencies). It installs a static and a shared library, headers, pkg-config and
  CMake files.
- **Prebuilt artefacts.** For 1.0.1 the release directory has an XCFramework for Apple
  platforms (16 MB), two WebAssembly modules and Windows zips; no prebuilt macOS or Linux
  `.a` outside the XCFramework (`SHA256SUMS` there). **nixpkgs** has `libghostty-vt`, but at
  the revision this flake pins it is `0.1.0-unstable-2026-08-06` built with Zig 0.16, and
  nixpkgs `master` had the same on 2026-11-15: a snapshot from before the stable ABI. The
  pinned nixpkgs does have `zig_0_17` (0.17.1).
- **Rust bindings by others.** The crates `libghostty-vt` and `libghostty-vt-sys` 0.2.2
  (<https://github.com/uzaaft/libghostty-rs>) were published 2026-09-28, before 1.0.0. Their
  default feature is called `vendored`, which I take to mean the library is built with Zig
  from the build script. Neither that nor whether they follow 1.0 was checked; they are not used here (TERM-0004).
- **How ghostel uses it.** ghostel (<https://github.com/dakra/ghostel>) is a Zig dynamic
  module for Emacs on `libghostty-vt`: the library keeps the state, the module turns rows
  into buffer text with faces, Emacs draws. It requires Zig 0.17.x. Local buffers use "a
  native PTY path by default. The native reader consumes PTY output on a background thread",
  redraws are on a timer of about 30 a second with unchanged rows skipped, and output just
  after a keystroke skips the timer. Scrollback (5 MB by default) is "materialized into the
  Emacs buffer so isearch / consult-line work over history". Copy mode "freezes the
  terminal"; its evil package sends ESC to the program while an alternate-screen program
  runs (<https://dakra.github.io/ghostel/>). So the owner's present terminal is already
  route (a) below, with Emacs's CPU redisplay as the renderer.

## TERM-0002 Which way to be GPU accelerated (recommendation: edom draws the grid)

- **Date:** 2026-11-15
- **The two routes.**
  - **(a)** `libghostty-vt` for state only; edom draws the grid with petra, on the GPU. The
    terminal is a node in edom's tree.
  - **(b)** The full libghostty with its own Metal renderer drawing into a layer that edom
    places in its window the way it places a web view.

| | (a) state library, edom draws | (b) Ghostty's renderer in a foreign layer |
|---|---|---|
| API status | Documented, stable since 1.0, versioned, MIT | "libghostty-internal", "not designed for external use", undocumented, unversioned |
| What changed | `ghostty_render_state_update`, then a global state (clean, partial, full) and a per-row dirty flag; `..._row_iterator_next_dirty` visits only changed rows (`render.h`). Row identity across updates and overscan rows exist for scrolling | Not edom's business: Ghostty redraws itself |
| Cells, attributes | Per cell: grapheme codepoints, a 16-byte style (three colours as none, palette or RGB; bold, italic, faint, blink, inverse, invisible, strikethrough, overline; five underline styles), width class, resolved foreground and background (`render.h`, `style.h`) | Not readable through the surface API as far as the header shows (not verified beyond reading `ghostty.h`) |
| Colours | Default foreground, background, cursor colour and the 256-entry palette, each settable by edom and overridable by the program (OSC 4, 10, 11, 12) | Ghostty's configuration |
| Cursor | Position in the viewport, shape (bar, block, underline, hollow), visible, blinking, on a wide character's tail, password input | Drawn by Ghostty |
| Scrollback | Kept by the library (byte or line limit, optional compression); viewport scrolling; every row addressable; the whole screen as plain text, VT or HTML (`formatter.h`) | Kept by Ghostty; reachable only through Ghostty's own actions |
| Selection | Either: edom's own selection over mirrored text, or the library's (set a selection, select word, line, command output, gestures) reported per row to the renderer | Ghostty's, with the mouse |
| Hyperlinks (OSC 8) | Per cell flag and the URI (`ghostty_grid_ref_hyperlink_uri`); tested in the spike | Opened by Ghostty's own handler |
| Kitty graphics | Storage, placements and layers are tracked and reported to the renderer; edom must supply a PNG decoder and draw the images (`kitty_graphics.h`) | Complete |
| Kitty keyboard | `ghostty_key_encoder_*` encodes a key event from the terminal's current modes, legacy and Kitty | Complete, but keys must reach Ghostty's view |
| Prompt marks (OSC 133) | A callback per step (prompt, input, output, command end with exit code), a per-row "prompt starts here" flag, a per-cell prompt, input or output class, and "select this command's output". Tested in the spike | Ghostty's own jump-to-prompt action |
| What edom writes | The renderer for the grid (TERM-0005), the key mapping, the pty and its thread (TERM-0003), the node type and its commands | An AppKit layer host, focus and key forwarding, a second configuration system, glue against an API that changes without notice |
| One tree | Yes: cells, rows, title, directory and marks are data edom holds and Lisp can read | No: an opaque rectangle, like a web page before it was mirrored, with nothing to mirror from |
| One keymap | Yes: keys go through edom's lookup, and one command passes a key to the program | A second key system. The web view needed a key monitor and first-responder juggling for the same reason (`webview.md`, WV-0003) |
| Normal state in the scrollback, yank, search | Ordinary buffer operations on mirrored text | Not possible without reimplementing them over Ghostty's actions |
| Splits, workspaces | Free: a terminal is a view like any other | Each surface is a native layer to place, clip and reorder by hand |
| Input never blocks | The parser runs on its own thread; the editor's thread only copies a frame's worth of rows | Ghostty has its own threads; edom's loop is not involved, but also not in control |
| Latency | edom's frame path: under 8 ms at p99 today for text buffers; the terminal's cost is TERM-0005's to prove | Ghostty's own, very good; but outside edom's bench, so the 8 ms claim could not be measured |
| Throughput | Parser measured here at 130 to 840 MB/s on a loaded machine (`../measurements.md`) | Same parser |

- **Recommendation: (a).** The three strongest reasons:
  1. **(b) has no supported interface.** The only header for it calls itself internal and
     not designed for external use, with no version. edom would be pinned to a Ghostty
     commit and broken by its refactors. The supported library is the state library, and it
     was built for exactly this ("Use this when you draw the terminal yourself", `render.h`).
  2. **(b) gives up what the terminal is wanted for.** The owner's list is cells readable by
     Lisp, one keymap, evil normal state in the scrollback, selection and yank like any
     buffer, splits and workspaces for free. Every one of these needs the cells in edom's
     hands. With (b) the terminal is the one buffer in the editor that is not a buffer.
  3. **A foreign surface is the thing that just cost a day.** A WKWebView inside the window
     brought first-responder fights, a key monitor, compositing order and trackpad stalls
     (`webview.md`; `../measurements.md`, the web view entries). A web engine is worth that
     because edom cannot draw the web. A grid of monospace cells is the easiest thing a
     renderer draws, and edom already draws text on the GPU.
- **What (a) costs honestly.** edom's rendering will not be Ghostty's pixel for pixel: font
  fallback, box-drawing and ligature decisions are edom's. Kitty graphics are work (a
  decoder and image drawing), not a given. And the frame cost of a dense 200x60 grid through
  the current renderer is unmeasured (TERM-0005); if vello's scene is too slow for it, the
  answer is a dedicated pass inside petra, still route (a).
- **"GPU accelerated" under (a)** is true in the same sense as for every other buffer in
  edom, and can be made as true as it is for Ghostty: see TERM-0005.
- **Alternatives.** (b), rejected above. `alacritty_terminal` or another Rust emulator: not
  considered, the owner chose libghostty, and nothing found makes it unusable.

## TERM-0003 The pty and the process

- **Date:** 2026-11-15
- **Finding.** `libghostty-vt` has no pty or process layer: "This has no GUI window and
  doesn't use a real PTY" (<https://libghostty.tip.ghostty.org/>), and no function in the
  headers opens one. (Ghostty's own pty and exec code is in the internal library.) What it
  does provide is the reverse channel: a callback with the bytes the terminal wants written
  to the program (`GHOSTTY_TERMINAL_OPT_WRITE_PTY`), and encoders for keys, mouse, paste and
  focus. So edom opens the pty.
- **How, safely.** `rustix` 1.1.6 is already in `Cargo.lock` (and 0.38.44); `nix` and
  `portable-pty` are not. rustix has safe wrappers for everything but one step:
  `openpt`, `grantpt`, `unlockpt`, `ptsname`, opening the slave, `tcsetwinsize`. The child's
  standard streams are set with `std::process::Command`. The one step that needs `unsafe` is
  making the child a session leader with the pty as controlling terminal (`setsid`, then
  `ioctl(TIOCSCTTY)`) between `fork` and `exec`: `CommandExt::pre_exec` is an `unsafe fn`.
  Without it the shell has no job control and a resize has no foreground process group to
  signal, so it is not optional. The spike does exactly this (`terminal/src/pty.rs`, the
  closure in `terminal/src/sys.rs`) and tests it: output arrives, the program sees a
  terminal of 24 by 80 as its controlling terminal, a resize reaches it as `SIGWINCH`, and
  the terminal's reply to a cursor-position query reaches the program
  (`terminal/tests/pty.rs`). `portable-pty` would hide the same `unsafe` in a dependency and
  add crates for Windows and serial ports that edom does not need.
- **Resize.** `tcsetwinsize` on the master (the kernel signals the program), and
  `ghostty_terminal_resize` with the same size and the cell size in pixels. The primary
  screen reflows wrapped lines; tested.
- **Where the read loop runs.** One thread per terminal, never the editor's thread:

  ```
  reader thread:  read(master, 64 KiB) -> lock -> feed -> take replies -> unlock
                  -> write replies to the master -> mark dirty -> wake the editor (coalesced)
  editor thread:  per frame, if dirty: lock -> begin_update -> unlock -> end_update -> draw
  ```

  The library is built for this split: `ghostty_render_state_begin_update` is the only part
  that needs the terminal, "so a caller can hold its lock for this call only"; the end phase
  "is safe to call while the terminal is being modified" (`render.h`). The waker is the one
  the Lisp host and fetch threads already use (`../../engine.md`, "Threading").
- **Back-pressure.** There is no queue of bytes between the pty and the parser, so nothing
  grows: the reader parses each chunk before it reads the next, and when a program writes
  faster than that, the kernel's pty buffer fills and the program blocks in `write`. `yes`
  or `cat` of a huge file then costs one busy core on the reader thread and frames at the
  display's rate showing whatever the screen is at that moment; the editor's thread does a
  bounded amount of work per frame whatever the flood. Two details to build in: the reader
  holds the lock for one chunk only (64 KiB is under half a millisecond at the measured
  rates) and gives way when the editor's thread is waiting, since a plain mutex is not fair;
  and programs that ask for synchronized output (mode 2026, common in full-screen TUIs) are
  honoured through the library's render-hold callback so half-drawn frames are not shown.
  None of this is built yet; it is stage 1 of TERM-0007 and its test is a flood.
- **What a terminal needs from the process choke point** (`core/src/process.rs`, being
  written by another workstream for `rg`; not touched here). A terminal is a process with
  four differences from `rg`:
  1. **A pty instead of pipes**: one option on spawn, with an initial size; the choke point
     returns one read-write handle instead of three pipes.
  2. **Raw bytes to a sink on a thread the choke point does not own the pace of**: no
     line splitting, no UTF-8 decoding, no collecting into a buffer. The terminal's reader
     must be able to take the handle and block on it.
  3. **Three more operations**: write bytes, resize, and signal the foreground process
     group (and kill on buffer close); plus the exit status as an event.
  4. **Environment and directory**: `TERM`, `COLORTERM`, the working directory (the
     project's), later direnv (row 10 of `../../notes/porting.md`).
  The capability check (who may start what) belongs in the choke point for both. If the
  choke point offers "spawn on a pty, give me the master", `terminal/src/pty.rs` moves
  behind it and the `pre_exec` closure is the only pty code that stays in `terminal/`, or
  the choke point calls `edom-terminal` for it so that `core` stays free of `unsafe`. That
  dependency direction is a question for whoever owns `process.rs`.

## TERM-0004 Getting the library into the build (done on the branch)

- **Date:** 2026-11-15
- **Decision.** A nix derivation in this repository builds `libghostty-vt` 1.0.1 from the
  two signed release tarballs with `zig_0_17` from the pinned nixpkgs; the dev shell exports
  its store path; `terminal/build.rs` links the static archive. No flake input was added and
  `flake.lock` is unchanged.
  - `nix/libghostty-vt.nix`: `fetchurl` of
    `libghostty-vt-1.0.1.tar.gz` (4.5 MB) and `libghostty-vt-1.0.1-deps.tar.gz` (5.9 MB)
    with the SHA-256 sums of the release's `SHA256SUMS`, then
    `zig build --system <deps> -Doptimize=ReleaseSafe -Dcpu=baseline` (ReleaseFast until SEC-0176, terminals R176), as
    `PACKAGING-LIBGHOSTTY.md` prescribes. The build is offline. On macOS it applies the same
    four path substitutions nixpkgs applies (`/bin/cp`, `/usr/bin/ranlib`, `/bin/ln`,
    `/usr/bin/xcrun`) and needs `cctools` and `xcbuild`.
  - `flake.nix`: `packages.<system>.libghostty-vt`, and `LIBGHOSTTY_VT_DIR` in the dev shell.
  - `terminal/build.rs`: copies `lib/libghostty-vt.a` to `OUT_DIR` and links it with
    `static=ghostty-vt`. The copy is needed because the package also has a `.dylib` in the
    same directory and Apple's linker prefers it (the first test run failed at load with
    "Library not loaded: @rpath/libghostty-vt.1.dylib"). No compiler runs in the build
    script and no bindings are generated.
- **Static, not dynamic.** One binary, no rpath to manage in the app bundle, and the header
  and library versions cannot differ. The archive is 3.0 MB and needs nothing but libc
  (`Libs.private` in its pkg-config file is empty; simdutf and highway are inside it and it
  does not need the C++ standard library).
- **Hand-written FFI declarations, not bindgen.** The spike uses 24 of the 184 functions,
  eight structs and two unions. bindgen would add libclang to the dev shell and generate 14,000 lines of
  header into every build; the 1.x ABI only grows, so declarations written once stay valid.
  The guard against a slip of the hand is a test that compares the size of every declared
  struct with the library's own description of its types (`ghostty_type_json`), and
  compile-time assertions for the two layouts the headers call frozen.
- **Cost, measured on this machine (M1 Pro, 8 cores, load average 8 to 9 at the time):**
  - Download: Zig 0.17.1 and its LLVM library from the binary cache, 89.3 MiB (505 MB in the
    store), plus 10.4 MB of tarballs.
  - First `nix develop` after the change: 3 min 48 s in all, of which the library's build
    phase was 3 min 31 s. This happens once per machine and per change of the derivation.
    After that `nix develop` starts as before.
  - Result in the store: 5.4 MB.
  - `cargo build -p edom-terminal` from clean: 4.1 s (rustix, libc, bitflags, errno and the
    crate). `Cargo.lock` gains one package, `edom-terminal`; rustix was already there.
- **What this costs the rest of the workspace.** Every `nix develop` now needs the library
  built once. A `cargo` run outside the nix shell fails in `terminal/build.rs` with a
  message saying so. Linux was not built (the derivation has no Linux-specific part, but
  that is untested). CI needs the same 4 minutes once, or a binary cache.
- **Alternatives.**
  - *nixpkgs' `libghostty-vt`*: the natural choice once it carries 1.x. Today it is a
    pre-1.0 snapshot with a different ABI. When it catches up, `nix/libghostty-vt.nix` can
    be deleted and the attribute used; nothing else changes.
  - *The upstream flake as an input* (`ghostty-org/ghostty` exports
    `packages.libghostty-vt`): pulls the whole Ghostty repository and its nixpkgs pin into
    `flake.lock`, and builds from a git checkout rather than the release tarball.
  - *The prebuilt XCFramework* (16 MB, signed): no Zig at all, but Apple platforms only and
    a binary where a 4-minute source build is available.
  - *The `libghostty-vt-sys` crate*: runs Zig from a cargo build script (a network fetch or
    a vendored tree inside cargo's build), published before 1.0.
  - *Zig fetched by a `build.rs`*: against "all dependencies through nix".

## TERM-0005 Rendering the grid in petra, and what runs on the GPU

- **Date:** 2026-11-15
- **Status:** a plan with estimates. Nothing here is built or measured except where a
  number is given with its source.

### How petra draws today, as far as it matters here

A frame is one vello `Scene`, built on the CPU, handed to `vello::Renderer::render_to_texture`
(`engine/src/gpu.rs`), which draws into an intermediate texture with compute shaders; that
texture is then blitted to the window's drawable. For buffer text, a line is shaped once by
parley and kept with its glyphs already encoded as a scene fragment, keyed by the line's
text (`engine/src/text.rs`); a frame appends the fragments of the visible lines
(`engine/src/leaf.rs`). vello keeps no glyph atlas: it caches each glyph's outline
(`vello_encoding/src/glyph_cache.rs`) and rasterises every glyph from its outline on the
GPU in every frame. There is no partial redraw: every frame draws the whole window.

### Three ways to draw a terminal, compared

| | 1. Through petra's vello scene | 2. A dedicated wgpu pass in petra (instanced quads, glyph atlas) | 3. Ghostty's Metal renderer |
|---|---|---|---|
| Technique | Each row is a cached scene fragment (glyph runs plus background rectangles); the frame appends them | One instance per cell in a GPU buffer; a vertex and fragment shader draw background and a glyph sampled from an atlas texture; one draw call | The same technique as 2, in Ghostty's code |
| CPU per frame, nothing changed | Append 60 fragments, then vello resolves the whole scene (packs all paths again) | None for the grid: buffers and atlas are already on the GPU | None in edom |
| CPU per frame, one row changed | Re-encode one row; resolve the whole scene | Rewrite one row's instances (200 small structs) | None in edom |
| GPU per frame | Every glyph of the window rasterised from outlines, every frame: cost grows with glyphs on screen (up to 12,000 for a full 200x60) | 12,000 textured quads: trivial for any GPU | Same as 2 |
| Glyph rasterisation | GPU, every frame, no atlas | Once per glyph into the atlas; after that a texture sample | Once per glyph into an atlas |
| Scrolling | Rows keep their fragments (key them by the library's row identity), so a scroll re-encodes only new rows; the GPU still redraws everything | A scroll is a change of row offset plus instances for the new rows; with overscan rows, a smooth pixel scroll is a uniform | Ghostty's |
| Lives inside petra's one frame | Yes, it is the existing path | Yes: see below | No: a foreign layer |
| New code | Small: a leaf painter like `leaf.rs` | A pipeline, two shaders, an atlas, instance buffers; a few hundred lines in `engine/src/gpu.rs` and a new module | Layer hosting and key forwarding against an internal API |
| New dependencies | None | None needed if the atlas is filled by vello (below) | The internal library |
| Expected frame cost, 200x60 full redraw | Unmeasured. Text-buffer frames today cost 0.6 to 1.5 ms of submit at the median for a window of ordinary lines (`../measurements.md`, 2026-11-15); a dense terminal has several times the glyphs plus a background rectangle per colour run. A few milliseconds is my guess, and the p99 is what matters | Well under a millisecond of CPU and GPU by the general experience of GPU terminals; unmeasured here | Lowest, with 2 |

- **Which is cheapest.** Routes 2 and 3 are the same technique and should cost the same to
  within noise: the least CPU per frame and the least GPU work. Route 1 is the most
  expensive of the three per frame, on both sides, because vello does work in proportion to
  everything on screen in every frame. Route 3 is not available for the reasons in
  TERM-0002. **So the lowest frame cost edom can have is route 2**, and route 1 is the
  quickest to a working terminal.
- **Can a dedicated pass live inside petra without breaking "one renderer owns the frame"?
  Yes, in either of two ways**, both confined to `engine/src/gpu.rs` and the scene builder:
  1. *As a texture vello composites.* The pass draws a terminal pane into its own
     `Rgba8Unorm` texture; `vello::Renderer::register_texture` (vello 0.12) makes that
     texture an image that the scene draws at the pane's rectangle like any other content.
     Order, clipping, overlays (the which-key panel, the minibuffer over a pane) and the
     offscreen test path all keep working because vello still composes the whole frame.
     Cost: vello copies a registered texture into its image atlas at the start of each
     frame (its documentation says so), one GPU copy of the pane per frame.
  2. *As a pass between vello and the blit.* `render_to_surface` already has two steps
     (vello into `target_view`, then a blit to the drawable); a render pass that loads
     `target_view` and draws the grid inside a scissor rectangle fits between them, with no
     copy. But anything vello drew over the pane's rectangle would be painted over, so
     overlays above terminals would need a second vello scene on top, and the intermediate
     texture would need the render-attachment usage (it has storage and texture binding
     today; `vello/src/util.rs`).
  The first keeps the design intact and is the one to try; the copy is the price. Whether
  that copy matters is a measurement.
- **The glyph atlas without a new rasteriser.** Glyphs can be drawn into the atlas texture
  by vello itself, once each, as a tiny scene per new glyph (or a batch per frame). The
  atlas then has exactly the antialiasing and hinting of the rest of edom's text, and no
  CPU rasteriser (swash or similar; none is in `Cargo.lock`) is added. Not tried.

### Recommended route: stage by stage, CPU or GPU

For route (a), first through the vello scene (stage 3 of TERM-0007), then the dedicated pass
(stage 8) if the bench says the first is not enough; the owner's "as much as possible on
the GPU" makes stage 8 the intended end state, not an option.

| Stage of a terminal frame | First version (vello scene) | With the dedicated pass | Could anything more move? |
|---|---|---|---|
| Parsing program output | CPU, libghostty-vt, reader thread | Same | No. It is sequential state-machine work; 130 to 840 MB/s measured |
| Copying changed rows out of the terminal | CPU, editor thread, under the lock (`begin_update`) | Same | No, and it is small: dirty rows only |
| Cell to glyph lookup | CPU. A map from (character or cluster, bold, italic) to (font, glyph id), filled by parley once per distinct cell text; ASCII is a table | Same map, giving an atlas slot | No: a lookup per changed cell |
| Shaping | CPU, parley, once per distinct cluster (and per ligature run if ligatures are wanted), then cached | Same | No |
| Glyph rasterisation | GPU, vello, from outlines, every frame | GPU, once per glyph, into the atlas (by vello); afterwards a texture sample | This is the main thing that moves from "every frame" to "once" |
| Cell backgrounds | GPU, as rectangles in the scene, one per run of equal colour; encoded on the CPU per changed row | GPU, per instance, no CPU per frame | |
| Cursor | GPU, one rectangle (or outline, bar, underline) | GPU, one instance or a uniform | |
| Selection | GPU, rectangles per row from the row's selected range | GPU, a flag in the instance or a second colour | |
| Underlines, strikethrough, overline | GPU, rectangles and, for curly and dotted, short paths | GPU, in the fragment shader from the instance's flags | |
| Box drawing and block characters | GPU, drawn as rectangles and lines computed from the cell size instead of font glyphs, so they join exactly | GPU, procedural in the shader or as atlas entries generated the same way | |
| Scrolling | CPU re-encodes only rows that are new (fragments kept by row identity); GPU redraws everything | GPU: a row offset; only new rows upload instances | The pass makes a scroll nearly free |
| Compositing with the window | GPU, it is the same vello scene | GPU, the pane's texture drawn by vello (one copy) | The copy disappears with way 2 above, at the cost of overlay handling |
| Presenting | GPU, blit to the drawable | Same | |

### The concrete plan against petra (first version)

- **A terminal leaf.** Like a `view`, a terminal pane is one opaque box to style and layout;
  a painter (a sibling of `leaf.rs`) fills it. Its size in cells is the box's size divided
  by the metrics petra already has (`Text::metrics`: cell width, line height, baseline), and
  a change of that size is the resize of TERM-0003.
- **Do not shape every cell every frame.** Two caches:
  - a *glyph map*: cell text and weight and slant to font and glyph id. ASCII in the primary
    font is filled once at start (95 characters, four styles). Anything else is shaped by
    parley on first sight, which also gives font fallback (CJK, emoji, symbols).
  - a *row fragment cache*: for each row, the encoded scene fragment (backgrounds, glyph
    runs grouped by font and colour, decorations), kept by the library's row identity and
    replaced only when the library reports the row dirty. A frame with nothing changed
    appends 60 cached fragments, as buffer lines are appended today.
- **Only dirty rows.** `Terminal::take_dirty` (already in the spike) gives the rows; "full"
  drops the cache. The spike shows what to expect: typing dirties the cursor's row; moving
  the cursor dirties the row left and the row arrived at.
- **Positions come from the grid, not from the font.** Every glyph is placed at
  `column * cell width`; advances are ignored. A wide character takes two cells (the library
  marks the head and the spacer); a glyph wider than its cell overflows or is scaled to fit
  (to decide by looking).
- **Colours.** 24-bit colours are used as given. Palette indices 0 to 255 and the default
  foreground, background and cursor colour come from edom's theme: set on the terminal with
  `GHOSTTY_TERMINAL_OPT_COLOR_*` so that programs asking for the colours (OSC 10, 11) get
  the theme's. Bold is a font weight, not a brighter colour (an owner preference to confirm).
  Faint is half alpha, inverse swaps, invisible draws nothing.
- **Emoji.** Colour glyphs go through vello's `draw_glyphs`, which as far as I know draws
  colour fonts (not tried here), two cells wide. In the later atlas they need a colour atlas page.
- **Ligatures: no, at first.** A grid cell is shaped alone, so there are none; this is also
  what most terminal users expect of TUIs. Doing them means shaping runs of equal style
  and splitting the result back over cells; it can be added behind the glyph map.
- **Box drawing (U+2500 to U+259F) and Powerline symbols** are drawn as geometry from the
  cell rectangle so that lines join across cells at any font size. Ghostty draws these itself
  too (from memory, not checked today); edom's will be its own and may differ in detail.
- **Underlines:** single, double, dashed and dotted as rectangles; curly as a short path
  repeated per cell; colour from the cell's underline colour or its foreground.
- **Cursor and selection** as today's leaf painter draws them, from the terminal's cursor
  (shape and blink as the program asked, DECSCUSR) in insert state and edom's own cursor in
  normal state.
- **Expected cost and how to measure it.** Unknown until measured; the comparison table
  gives my guess. The measurement uses the existing harness: a new scenario in
  `bench/src/scenarios.rs` beside the existing ones, on the same `RenderStage`
  (`bench/src/render_stage.rs`, which already splits scene build, submit and GPU-done):
  1. `terminal-full-redraw`: a 200x60 terminal fed a full screen of dense styled text
     (every cell filled, a colour change every few cells) before each frame, so every row is
     dirty every frame. Reports scene build, submit, GPU-done p50 and p99.
  2. `terminal-typing`: the same screen, one character echoed per frame (one dirty row).
     This is the keystroke-to-pixel case and the one the 8 ms target applies to.
  3. `terminal-flood`: the reader thread fed at full speed while keys are typed into a
     second buffer, to show the flood does not move the editor's p99.
  The same three run again on the dedicated pass. Results go in `../measurements.md`, pass
  or fail. If `terminal-typing` passes and `terminal-full-redraw` is a few milliseconds,
  the first version is good enough to live in while the pass is written.

### What else in edom is not on the GPU (a side finding)

For an ordinary text-buffer frame, from reading `engine/src/` and vello 0.12; nothing was
changed and nothing here was measured anew:

| Step | Where | CPU or GPU |
|---|---|---|
| Chrome tree update (what changed since last frame) | `engine/src/chrome.rs`, `windows.rs` | CPU; only on change |
| Style resolution | `style/` (Stylo), called from `view.rs` | CPU; restyles only what a change affects |
| Box building and layout | `engine/src/boxes.rs` (Taffy) | CPU; only for boxes a change touches |
| Text shaping | `engine/src/text.rs` (parley), per line, cached by content | CPU; one line per keystroke |
| Scene encoding | `text.rs` `draw_layout`, `leaf.rs`, `boxes.rs` | CPU; cached per line as a fragment, appended each frame |
| vello resolve (inside `render_to_texture`, timed as "submit") | `engine/src/gpu.rs`; vello's `Resolver` | CPU, every frame, whole scene: packs the encoded paths, takes glyph outlines from vello's cache (font scaling and hinting by skrifa on first use of a glyph), uploads buffers |
| Path flattening, binning, tiling, coarse and fine rasterisation | vello's compute shaders (`use_cpu` is false: `new_vello` in `gpu.rs` takes the default) | GPU, every frame, whole window |
| Blit to the drawable and present | `gpu.rs` `render_to_surface` | GPU |
| Readback of pixels | `gpu.rs` `read_offscreen` | CPU; tests and bench only, not the window path |

  Three things follow, for the owner to weigh:
  - **Rasterisation is already entirely on the GPU**, glyphs included. What is not cached on
    the GPU is the result: there is no glyph atlas, so glyph coverage is recomputed every
    frame. For prose windows this has been cheap enough (the passing bench); a terminal or
    a very dense window is where it shows.
  - **The largest CPU item per frame is vello's resolve and submit**, 0.6 to 1.5 ms at the
    median against 0.09 to 0.25 ms for scene building (`../measurements.md`,
    2026-11-15). It is proportional to what is on screen, not to what changed.
  - **Nothing is drawn incrementally.** Every frame redraws the whole window; there is no
    damage tracking and no retained layer per pane. A glyph-atlas pass for text leaves, or
    per-pane textures redrawn only when their content changes, would cut both the resolve
    time and the GPU work; the terminal pass of stage 8 is the same machinery and could
    carry ordinary text views afterwards. That is a larger decision than this document's.

## TERM-0006 Where `unsafe` is (done on the branch)

- **Date:** 2026-11-15
- **Decision.** A third exception to the workspace's `unsafe_code = "forbid"`, shaped like
  the other two (`style/src/glue.rs`, `webview/src/mac.rs`): a new crate `terminal/`
  (`edom-terminal`) with `unsafe_code = "deny"` in its own lint table and one module,
  `terminal/src/sys.rs`, where it is allowed. `clippy::undocumented_unsafe_blocks` is denied
  in the crate, so a block without its reason does not compile under clippy. `core`,
  `engine` and `shell` stay without `unsafe`.
- **What is in the module.** The `extern "C"` declarations, the calls, the two callbacks the
  library calls during a write, an `unsafe impl Send`, and the closure that runs between
  `fork` and `exec` (TERM-0003). The general argument is at the top of the file: handles are
  private, never null and freed once; everything the library lends is copied before the
  function returns; values come back into initialised locals of the documented type and
  enums are matched as integers; callbacks touch only a box the terminal owns and never
  re-enter the library; a terminal may move between threads but is not shared.
- **The safe interface** (what the rest of edom sees; `terminal/src/lib.rs`):

  ```rust
  Terminal::new(cols, rows) -> Result<Terminal, Error>
  term.feed(&[u8])                      // program output in
  term.take_replies() -> Vec<u8>        // bytes to write back to the program
  term.take_prompt_events() -> Vec<PromptEvent>   // OSC 133 steps, with exit codes
  term.resize(cols, rows, cell_w_px, cell_h_px)
  term.size(), term.cursor(), term.screen(), term.title(), term.pwd(), term.scrollback_rows()
  term.cell(Point) -> Option<Cell>      // text, width, Style, prompt/input/output, hyperlink
  term.hyperlink(Point) -> Option<String>
  term.row(Space, y) -> Option<Row>     // wrapped, continuation, prompt start
  term.row_text(Space, y) -> String
  term.take_dirty() -> Dirty            // rows changed since last asked
  Pty::spawn(Command, PtySize), pty.reader(), pty.write_all(), pty.resize(), pty.wait()
  ```

  Plain owned values only: no pointer, lifetime or handle of the library crosses it. It will
  grow by a bulk row read for the renderer (cells of a dirty row in one call, from the
  render state rather than cell by cell), the key, mouse and paste encoders, viewport
  scrolling, selection and search.
- **Alternative.** The `libghostty-vt` crate would move the `unsafe` out of the workspace
  into a dependency. That hides it rather than removing it, ties edom to a third party's
  release timing for a library that just went stable, and brings a Zig build into cargo.

## TERM-0007 Stages, each with its test

Smallest useful first. A stage is done when its test passes headless in CI.

| # | Stage | Acceptance test |
|---|---|---|
| 0 | **Done.** The state library linked; a pty | `cargo test -p edom-terminal`: 15 tests of the state (SGR colours and attributes, cursor movement, wrap, alternate screen, OSC 133 events and row marks, replies, wide characters, title, directory, OSC 8, scrollback, dirty rows, reflow on resize, move to a thread, struct sizes against the library) and 4 pty tests (output, controlling terminal and size, replies reach the program, resize) |
| 1 | A terminal session: reader thread, lock, coalesced wake, render hold | Headless: `yes` for two seconds, then a marker line; assert the marker arrives, memory stays bounded, the editor-side frame copy stays under a millisecond at p99 during the flood, and the process is killed on drop |
| 2 | A terminal buffer in the core: a `terminal` node, started through the process choke point under a grant; its text mirrored into the buffer outside the undo log (as the web mirror is) | Integration test: start `/bin/sh`, send `echo hi` and return as synthetic keys, assert the buffer's text has the prompt, the command and `hi`; assert undo in another buffer is unaffected |
| 3 | Drawn by petra through the vello scene (TERM-0005) | Offscreen pixel tests: a coloured cell has its colour, a wide character covers two cells, the cursor is where the terminal says; frame statistics show one row encoded per keystroke; the three bench scenarios recorded |
| 4 | Keys and resize: the key encoder (legacy and Kitty), bracketed paste, focus events; window size to pty size | Integration: a program that prints the bytes it receives shows the right sequences for a table of keys in both modes; `describe-key` in insert state names the pass-through command; splitting the window changes `stty size` |
| 5 | Scrollback with evil: normal state on the mirrored text, motions, visual, yank, search; `i` returns to the program | Integration: after 200 lines of output, `ESC`, `g g`, `y y` yanks the first line; `i` and a key reach the program again |
| 6 | Prompt jumps on OSC 133 rows; select a command's output; OSC 7 directory as the buffer's directory; OSC 8 links opened by `browse-url`; title in the mode line | Integration with a scripted shell that emits the marks: the jump commands land on prompt rows; "yank last output" gives the output |
| 7 | The owner's bindings (from `keybinds.el` and `packages.el` of the Emacs configuration `../../notes/porting.md` surveys): `SPC t t` default terminal, `t n` new, `t o` other, `t p` project terminal, `t s` and `t v` split below and right, `t b` picker, `t k` kill; `C-c c`, `C-c n`, `C-c o` inside a terminal | Integration over the keymap: each chord resolves to its command with its effect class; splits create panes holding terminal buffers; the picker lists them |
| 8 | The dedicated wgpu pass with a glyph atlas (TERM-0005), then Kitty graphics | The pixel tests of stage 3 pass on the new path within a tolerance; the three bench scenarios recorded again and compared |

Stages 1 and 2 need the process choke point; stage 3 can start beside them on recorded
output (feed a captured session, draw it).

## TERM-0008 The session: two threads, two locks, rows followed by identity (stage 1, built)

- **Date:** 2026-11-15
- **Decision.** `edom_terminal::Session` (`terminal/src/session.rs`) owns the terminal and
  the program's input, output and control, with two threads per terminal:
  - a **reader** (`edom-term-read`) reads up to 64 KiB, parses it under the terminal's
    lock, and at most every 8 ms (`PUBLISH_INTERVAL`) *looks*: updates the render state,
    copies the rows that changed into plain data (`Grid`, `GridRow`, `GridCell` in
    `terminal/src/grid.rs`) and merges them into a second, *published* copy under a second
    lock, then wakes the host once (an atomic flag: one pending wake at most);
  - a **writer** (`edom-term-write`) writes keys, pastes and the terminal's replies to the
    program, applies resizes, and does the look that a burst's last chunk was owed when
    the interval is up (so the end of a burst is never left unshown), and the resync below.
  The editor's thread only ever takes the published lock, to copy the rows whose
  generation is newer than what it took last (`Session::take_update`). It never takes the
  terminal's lock on the key path: keys are encoded with a key encoder that the reader
  keeps in step with the program's modes inside the published copy.
- **Why the writer thread** (TERM-0003 had the reader write replies itself): a program that
  stops reading its input fills the pty's input buffer, and a write then blocks. On the
  reader that is a deadlock (the program waits for its output to be read); on the editor's
  thread it breaks invariant 5. A thread per direction blocks only itself.
- **Back-pressure** as TERM-0003 planned: no byte queue; the reader parses a chunk before
  reading the next, so `yes` blocks in `write` when the kernel's buffer is full. The
  published history waiting for the editor is capped at the scrollback limit.
- **Synchronized output** (mode 2026) is honoured through the library's render-hold
  callback: while a hold is on, no look is published, for at most 1 s (`HOLD_LIMIT`).
- **The scrollback as text, followed by row identity.** The render state gives every
  viewport row an identity that survives scrolling. At each look the rows of the previous
  look that are gone from the top went into the scrollback, by as many rows as the first
  surviving row moved up, and their text is known from the previous look: no read of the
  scrollback is needed. A scroll inside a scrolling region is told apart by the library's
  scrollback count not growing. When everything on the screen scrolled away between two
  looks (a flood, `cat` of a big file), the scrollback is taken again as a whole with the
  library's plain-text formatter (`Terminal::plain_text`), at most every 100 ms and once
  after the burst. Measured on this machine (debug build, 200x60, 10,000 lines): a resync
  takes 3.6 to 4.3 ms, on the reader or writer thread, never the editor's.
- **The scrollback limit** is set on the library: 10,000 lines (the library's default is
  10,000 *bytes*, which is a page or so) and 64 MiB.
- **Dropping a session** sends a hangup to the program's process group and kills the
  program; the reader sees the output end and reaps it. Neither thread is joined, so a
  drop never waits; a grandchild that keeps the pty open keeps the reader alive until it
  exits (not handled further).
- **Alternatives.** One lock for everything (the editor would wait for a chunk's parse on
  every frame); the editor's thread doing the look (it would pay for the render state
  update and the cell copy of a flood, and it would have to poll for the last look of a
  burst); following the scrollback by its row count alone (the count stops growing at the
  limit and drops by whole pages when the library prunes, so it cannot say what is new).
- **Resync timing, revised the same day.** A resync every 100 ms during a sustained flood
  made the editor replace its whole scrollback ten times a second. Now a resync waits
  until the output has paused for 30 ms (`RESYNC_QUIET`): during a flood the lines that no
  look could follow are missing from the text, and the whole scrollback is taken once
  when the flood stops.

## TERM-0009 Where the core meets libghostty: the core depends on `edom-terminal` (stage 2, built)

- **Date:** 2026-11-15
- **Decision.** `edom-core` depends on `edom-terminal`. The core's terminals
  (`core/src/terminal.rs`) hold `edom_terminal::Session`s and hand out
  `edom_terminal::Grid` (re-exported as `edom_core::TerminalGrid`) to whoever draws.
  `unsafe` stays in `terminal/src/sys.rs`; the core keeps `unsafe_code = "forbid"`.
- **Why not a backend the host installs** (as the engine installs the HTML parser with
  `set_page_parser`), which would keep libghostty out of the core's link:
  1. *The grid type.* The renderer (stage 3, another workstream) draws a `GridSnapshot`
     defined in `edom-terminal`. With an installed backend the core could not name that
     type and would hand out a copy of its own, converted on every frame.
  2. *The pty.* The process choke point must start programs on a pty (TERM-0003), which
     needs the one `pre_exec` step that is `unsafe`; the core cannot do it itself. Either
     the choke point calls `edom-terminal` for it, or the pty is a second thing a host
     installs. The first keeps "every program the core runs starts in `process.rs`" true
     without a host.
  3. *Who installs it.* The engine is the one front end that builds the editor for the
     app and its tests, and it is another workstream's; an installed backend would leave
     terminals dead in the app until that workstream wires it.
  The cost: `cargo build -p edom-core` now needs `LIBGHOSTTY_VT_DIR` (the flake's dev shell
  sets it; the workspace needed it already since `terminal/` is a member), and the core's
  test binaries link the 3 MB static archive.
- **The process choke point** (`core/src/process.rs`) grew what TERM-0003 listed, keeping
  the pickers' path as it was: `ProcessCommand` has `env` and `pty` (builder methods
  `env`, `on_pty`); `ProcessRunner::spawn_pty` (a default method that refuses, so other
  runners keep compiling) returns a `PtyChild` of output, input and an `Arc<dyn PtyHandle>`
  (`ProcessHandle` plus `resize` and `signal`); `ProcessAccess::spawn_pty` runs the same
  `check` first. `RealProcesses` implements it with `edom_terminal::Pty`; `MemProcesses`
  plays scripted programs on a fake terminal (`pty_program`, `FakeTerminal::shell`) and
  records what was written, the sizes and the signals, so core tests need no real pty.
  The exit status is an event of the session (reported once, written into the buffer).
- **The buffer.** A terminal is an ordinary text buffer, read-only to edits, whose leaf
  text is the scrollback followed by the screen, one line per row. Updates are applied by
  a raw replace on the leaf (`Buffer::mirror_replace`) that records nothing: not in the
  transaction log, not in the undo tree, the way the web mirror's text is outside them.
  Per poll the core replaces only the rows whose generation changed and inserts the lines
  that scrolled off before the screen; the scrollback part is cut to the limit (10,000
  lines, `Editor::set_terminal_scrollback`). Measured cost (debug build, this machine): 78
  microseconds per update of one row with 3,000 lines of scrollback (the copy from the
  session included); under `yes`, 376 microseconds mean and 1.5 ms worst per poll. The
  cursor's row is mirrored up to the cursor, so that point can stand after a prompt's
  trailing space.
- **Alternatives.** A host-installed backend (above). A `terminal` node kind in the tree
  instead of a text buffer: everything that works on buffers (evil, search, yank,
  windows, pickers, sessions) would have needed a second path.

## TERM-0010 Keys, ESC and the size (stage 4, built)

*Revised by 0146: edom's own keys are `C-c C-t` (new), `C-c C-f` (other), `C-c C-b`
(switch), `C-c C-s` (split below), `C-c C-v` (split right), `C-c C-q` (kill); the
`C-c LETTER` keys here are the owner's configuration (`tests/example-config`).*

- **Date:** 2026-11-15
- **Keys go through edom's keymap, then to the program.** While a terminal has the
  keyboard (evil's insert state in the terminal's buffer; with evil off, until
  `terminal-normal-state`) lookup consults only the layer `terminal/insert`, and every
  other single key resolves to `terminal-pass-key` (effect `external`), as `web/insert`
  and `web-pass-key` do for pages (WV-0019). `describe-key` therefore says
  `terminal-pass-key` for `a`, `C-a`, `<up>`, `RET`. The command maps the chord to a key
  press (US layout for the physical key, shift that made the character counted as used)
  and encodes it with libghostty's key encoder, which the reader keeps in step with the
  program's modes: cursor key mode, modifyOtherKeys, the Kitty flags the program pushed.
  The Option key is sent as Alt (edom's Meta).
- **Kept in insert state** (`terminal/insert`): `s-h`, `s-j`, `s-k`, `s-l`, `M-x` (as on
  web pages), `ESC` (below), and a `C-c` prefix with the owner's ghostel keys: `C-c c` and
  `C-c n` new terminal, `C-c o` other, `C-c b` switch, `C-c s` / `C-c "` split below,
  `C-c v` / `C-c %` split right, `C-c k` kill, `C-c C-c` sends C-c to the program, `C-c C-n`
  leaves insert state, `C-c C-r` toggles where ESC goes; `S-RET` and `M-RET` send a literal
  newline (the owner's binding for OpenCode), `s-v` pastes. Not ported: `C-c w` (the evil
  window map) and `C-c SPC` (the leader from insert state).
- **ESC** (`terminal-escape`, the owner's choice, ghostel's rule): to the program while
  it is on the alternate screen, otherwise back to normal state. (Changed by TERM-0022: Claude Code
  and OpenCode are left on ESC even on the alternate screen, and ESC in normal state
  reaches them.) `C-c C-r` makes it go to
  the program always, per terminal. The command that always leaves is on `C-c C-n`, not
  on ghostel's `C-c <escape>`: with evil on, ESC abandons an unfinished key sequence
  before it is looked up (`evil_before_key`), so `C-c ESC` cannot be typed.
- **Paste and focus.** Pastes go through libghostty's paste encoder, bracketed when the
  program set mode 2004; focus reports (`CSI I` / `CSI O`, mode 1004) are sent when the
  current buffer becomes or stops being the terminal.
- **The size.** After every command the core fits each terminal to the smallest window
  showing it (in text lines and columns as the windows know them: the host's report, or
  an estimate from the window's share of the frame). A front end that measures cells with
  the terminal font says the size with `Editor::set_terminal_size(buffer, cols, rows)`;
  that holds until the window layout next changes. The resize is applied on the session's
  writer thread (terminal, then pty, which signals the program); the scrollback is taken
  again afterwards because the library reflows wrapped lines.
- **Measured** (`core/tests/terminal.rs`, real programs on real ptys): the bytes a
  program receives for a table of keys in legacy encoding and with the Kitty protocol's
  disambiguate flag, a bracketed paste, focus out and in, and `stty size` after a split
  (24 80, then 12 80, then 30 100 once a size is set) are as listed in the tests. Only
  the disambiguate flag of the Kitty protocol was tried, not the others (event types,
  alternate keys, all keys as escapes, associated text).

## TERM-0011 Normal state in the scrollback (stage 5, built)

- **Date:** 2026-11-15
- **Decision.** Normal and visual state need nothing of their own: the buffer's text is
  the scrollback and the screen, so evil's motions, counts, text objects, visual state,
  yank and `/` work on it as on any buffer, and its edits fail because the buffer is
  read-only. The layer `terminal/normal` adds what differs: `i`, `a`, `I` and `A` give the
  keyboard back to the program with point at its cursor (the prompt, wherever point was;
  ghostel's evil package moves the shell's cursor to point instead, which TERM-0021 now
  does), `p` and `P` paste the last kill into the program. Point follows the program's
  cursor only while the program has the keyboard; in normal state new output leaves point
  where it is (edits after point do not move it; a replaced row keeps point's column).
  Each buffer keeps its own evil state (EV-0011), and a new terminal starts in insert
  state, as the owner's `evil-ghostel-initial-state` says.
- **Unlike ghostel's copy mode** the terminal is not frozen in normal state: output
  goes on arriving and being mirrored. The owner chose the live mirror.

## TERM-0012 Shell integration (stage 6, built)

- **Date:** 2026-11-15
- **Prompt rows.** Every mirrored line carries the row's prompt mark from OSC 133 (kept
  for the scrollback lines as they leave the screen, and read again from the library at a
  resync). `[ [` and `] ]` (`terminal-previous-marked-prompt`, `-next-`) go to marked rows
  only. `C-p` and `C-n` in normal state (`terminal-previous-prompt`, `-next-`; the owner's
  Emacs config moved prompt jumps there because `C-h/j/k/l` are window keys) also stop at
  lines that start with `> ` or `❯ `, after the marker: the owner's
  `my/ghostel-prompt-regexp`, which finds Claude Code's prompt, which sends no marks.
  Both take a count.
- **The last command's output** (`terminal-yank-last-output`, `g o` in normal state,
  `C-c C-o`): the lines between the last two marked prompts, without the command line and
  the further rows of a multi-row prompt, without blank lines at the end; while a command
  runs, from its prompt to the end. It needs OSC 133; without marks it says so. The
  library's own "select the command's output" was not used: the mirror's lines are what
  the user sees and yanks anyway.
- **The directory** (OSC 7, `file://host/path`, percent-decoded) becomes the terminal's
  directory, which `default_directory` returns for the buffer, so `project-find-file` and
  the other project commands run from a terminal work in the shell's project.
- **Links** (OSC 8): the reader collects each row's link runs with their addresses;
  `terminal-follow-link` (`g x`, `C-c RET` without evil) opens the one at point the way
  `browse-url` does with a URL given to it. A link in a scrollback line is looked up in
  the library's own scrollback, by counting from the end, under the terminal's lock; that
  path was not tested.
- **The title** (OSC 0 or 2) becomes part of the buffer's name: `*terminal: TITLE*`, made
  unique with `<2>` and so on. The mode line shows the buffer's name; nothing else of the
  mode line was changed.
- **Not built:** the exit status of commands (OSC 133 `D`) is in the session's prompt
  events but not shown anywhere; the input region (OSC 133 `B` to `C`) is not used to
  limit edits, since the buffer is not edited.

## TERM-0013 The owner's bindings, sessions, and what the renderer reads (stage 7, built)

*Revised by 0146: edom's own keys are `C-c C-t` (new), `C-c C-f` (other), `C-c C-b`
(switch), `C-c C-s` (split below), `C-c C-v` (split right), `C-c C-q` (kill); the
`C-c LETTER` keys here are the owner's configuration (`tests/example-config`).*

- **Date:** 2026-11-15
- **Leader keys** (`SPC t`, from `keybinds.el`; the group was already labelled "Terminal"
  by the leader labels, which use the owner's own names, so it was left so rather than
  changed to "terminal"): `SPC t t` `terminal` (the workspace's `*terminal*`, started if
  it is not running), `t n` `terminal-new` (with a prefix argument it reads a name, as
  `my/ghostel-new` does), `t o` `terminal-other` (the next terminal of the workspace, or a
  new one), `t p` `terminal-project` (one terminal per project, at `project_root`, named
  `*terminal PROJECT*`, used again), `t s` / `t v` `terminal-split-below` / `-right` (split,
  select the new window, show the default terminal; a new one with a prefix argument, as
  `my/ghostel-split-*`), `t b` `terminal-switch` (a prompt over the workspace's running
  terminals; a name that is none starts a terminal of that name, as `consult-ghostel`
  does), `t k` `terminal-kill` (program and buffer). Inside a terminal, in every state,
  the `C-c` keys of `packages.el` listed in TERM-0010. All are `external`.
- **Killing.** Removing a terminal buffer, by any command, drops its session, which kills
  the program (TERM-0008). A program that exits by itself leaves `Process exited with
  code N` at the end of the buffer, a message, and the buffer in normal state; the buffer
  stays until it is killed, and keys then act on it as text. **Superseded by TERM-0023:** the buffer now goes
  with its program unless `Editor::set_terminal_kill_on_exit(false)`, which keeps this.
- **Sessions** (`core/src/session.rs`): a terminal is saved as `(terminal "DIR")`, the
  directory its shell was last in, and restored as a new shell there, under its base name
  (the title is not kept), without its contents. An older build reading such a session
  leaves the buffer out, as it does for any kind it does not know.
- **What the renderer reads** (the engine is another workstream's; nothing was changed
  there). All on `Editor`, none of them waits for anything:
  `terminal_grid(buffer) -> Option<&TerminalGrid>`,
  `terminal_generation(buffer) -> Option<u64>`,
  `terminal_rows_changed_since(buffer, seen: u64) -> Vec<u16>`,
  `terminal_cursor(buffer) -> Option<TerminalCursor>`,
  `terminal_modes(buffer) -> Option<TerminalModes>`, `is_terminal(buffer) -> bool`, and
  `set_terminal_size(buffer, cols: u16, rows: u16)` for the size in cells the engine
  measures. `TerminalGrid` is `edom_terminal::Grid` (`terminal/src/grid.rs`): rows of
  `GridCell`s (text as a slice of the row's text, width class, SGR style, resolved
  foreground and background or `None` for the default, hyperlink flag, semantic class),
  the cursor (position, visibility, blink, shape), the default colours, a generation per
  row. The other workstream's `GridSnapshot` (`terminal/src/snapshot.rs`) did not exist
  when this was written. To adapt: either `GridSnapshot` is built from `Grid` (a
  `From<&Grid>`, or the engine reads `Grid` directly), or `Grid` is replaced by
  `GridSnapshot` in `session.rs` and `sys.rs`'s `Frame`, which fill it; the session only
  needs per-row generations and `Clone`.

## TERM-0014 What the renderer draws from: `GridSnapshot` (done on the branch)

- **Date:** 2026-11-15
- **Decision.** The renderer takes plain data, not the terminal: `terminal/src/snapshot.rs`,
  re-exported as `edom_terminal::{GridSnapshot, Palette, Rgb}`. No type of the C library is
  in it, so a test, a recorded session or another emulator can fill one, and it can cross
  threads.

  ```rust
  pub struct GridSnapshot {
      pub cols: u16, pub rows: u16,
      pub cells: Vec<Cell>,            // cols * rows, row by row from the top
      pub cursor: Option<Cursor>,      // None: not in the viewport or hidden
      pub dirty_rows: Vec<bool>,       // one per row: changed since the previous snapshot
      pub default_fg: Rgb, pub default_bg: Rgb,
      pub generation: u64,             // counts up with every update
  }
  pub struct Cell {
      pub ch: char,                    // ' ' for a blank cell
      pub extra: Option<Box<str>>,     // the rest of a grapheme cluster, rarely set
      pub fg: Rgb, pub bg: Rgb,        // resolved: palette and default colours looked up
      pub underline_color: Option<Rgb>,// None: the foreground
      pub underline: UnderlineStyle,   // None, Single, Double, Curly, Dotted, Dashed
      pub bold, italic, faint, inverse, invisible, strikethrough: bool,
      pub wide: bool,                  // first of two columns
      pub wide_spacer: bool,           // second of two columns
      pub selected: bool,
  }
  pub struct Cursor { pub col: u16, pub row: u16, pub shape: CursorShape,
                      pub visible: bool, pub blink: bool }
  pub enum CursorShape { Block, Bar, Underline, HollowBlock }
  ```

- **A `char` and, rarely, the rest of a cluster.** Nearly every cell holds one code point.
  With a `char` the common cell has no heap allocation and copying a row copies plain
  values; a cell that holds a cluster (a letter with combining marks, a ZWJ emoji, a flag)
  keeps the code points after the first in `extra`, so it is still shaped and drawn as one
  glyph. A small inline string (15 bytes) was the alternative; it makes every cell larger
  for the rare case and still needs a heap fallback for long ZWJ sequences.
- **Colours are resolved by whoever fills the snapshot.** `GridSnapshot::update_from(&Terminal,
  &Dirty, &Palette)` resolves palette indices and the default colours through a `Palette`
  (xterm's 256 colours by default; the theme's in the end) and leaves `inverse` and `faint`
  to the renderer. The colours a program sets with OSC 4, 10 and 11 are not read from the
  library yet.
- **Only dirty rows are copied.** `update_from` takes the `Dirty` of `Terminal::take_dirty`
  (the caller takes it once a frame; taking it clears it), starts the next generation,
  reads the dirty rows' cells again and leaves the others; a change of size or of default
  colours, or `full`, reads every row. The vector is reused.
- **One accessor added to the terminal** (`Terminal::cursor_style`, in `sys.rs`): the
  cursor's shape (DECSCUSR) and blink, from the render state that `take_dirty` brings up to
  date (`GHOSTTY_RENDER_STATE_DATA_CURSOR_VISUAL_STYLE` and `_BLINKING`). Nothing else in
  `sys.rs` changed. Cells are read with the existing `Terminal::cell`, one call per cell of a
  dirty row; the bulk row read TERM-0006 mentions would make this cheaper and was not
  written.
- **Tests:** `terminal/tests/snapshot.rs` (colours, attributes, wide characters, clusters,
  cursor shape, only the changed row is dirty, the allocation is reused).

## TERM-0015 The grid pass: instances, atlas and glyphs (done on the branch)

- **Date:** 2026-11-15
- **What it is.** `engine/src/termgrid.rs` and `termgrid.wgsl`: one quad per cell, drawn
  instanced (`draw(0..4, 0..cols*rows)`, a triangle strip, no vertex buffer); the vertex
  shader places the quad from the instance index, the fragment shader draws background,
  glyph, underline or strikethrough and cursor in one go. A cell instance is 20 bytes in a
  storage buffer: atlas position of its glyph, foreground, background, flags (colour glyph,
  underline style, strikethrough), underline colour. `inverse`, `faint` (half way to the
  background) and `selected` (the theme's selection colour) are applied when the instance
  is built. A wide character's second cell shows the right half of the same atlas slot, so
  every quad is one cell. One draw call per pane.
- **What rasterises glyphs: vello.** No crate was added: there is no CPU rasteriser in
  `Cargo.lock` (no swash, no zeno; skrifa is there, inside vello). New glyphs are drawn by
  vello in one scene per frame (only on frames that meet new glyphs) into a scratch texture
  covering the atlas rows they go to, each clipped to its slot, then copied into the atlas
  with texture copies. So the atlas has the same outlines, hinting (`hint(true)`) and area
  antialiasing as buffer text. Colour emoji come out of vello in colour (it draws COLR and
  bitmap fonts) into the same RGBA atlas; a font is taken to be a colour font if its table
  directory has `COLR`, `sbix` or `CBDT` (read by hand from the font bytes), and such
  glyphs are drawn with their own colours instead of tinted.
- **Shaping:** per cell, alone (no ligatures, accepted), by parley with the buffers' font
  context, family list and size (`Text::font_setup`), bold as weight 700 and italic as the
  italic style; parley's fallback finds fonts for what the primary font lacks (CJK, emoji,
  symbols). Positions come from the grid: a glyph is centred in its one or two cells and
  cut to them. Synthetic italic (skew) is applied; synthetic bold is not.
- **Lookup:** ASCII in an array of 128 by 4 styles, everything else in a hash map from
  (character or cluster, bold, italic, wide) to a slot. A miss shapes the cell and reserves a
  slot; nothing is shaped or rasterised twice while the font and scale stay.
- **The atlas:** RGBA8, 2048 pixels wide, 512 high at first, doubled in height when full,
  up to 8192 (64 MB). Slots are a grid of cell-sized places (two for a wide glyph),
  filled in order. **Eviction:** none until the atlas is full at 8192; then it is emptied
  and the frame's grids are built again from their snapshots (counted in
  `TerminalStats::atlas_resets`). At scale 2 with 17x33 cells that is 28,000 glyphs, more
  than a 200x60 screen can show at once. A change of font, size or scale empties it.
  Measured: after a frame, the same frame again rasterises nothing and the atlas stays as
  it was (test `one_dirty_row_uploads_one_row_and_a_second_identical_frame_nothing`).
- **Box drawing and block elements, U+2500 to U+259F,** are drawn as geometry from the
  cell's size (`engine/src/termgrid/sprites.rs`), in white, into the atlas, and tinted like
  glyphs: lines from the centre to the edges at whole-pixel positions that are the same in
  every cell, so neighbours join (test `box_drawing_joins_across_cells`, at scale 1 and
  2); light, heavy and double weights, dashes, rounded corners, diagonals, half and eighth
  blocks, quadrants, and the three shades as 25, 50 and 75% coverage. Where a double line
  meets another line the inner strokes are not mitred the way a font would draw them; that
  is visible only at junctions of double lines.
- **Cursor:** in the shader from a uniform (column, row, width in cells, shape), so moving
  it uploads no row. Block (the cell in the theme's cursor colour, the glyph in the cursor
  text colour), bar, underline, hollow. A window that is not the selected one, or any window
  while a prompt is open, shows a hollow block, as text windows do. The live cursor blinks
  with edom's own (`blink-cursor-mode`, spec/engine/rendering#R90): the pane's draw has no
  cursor in a dark spell. The program's own blink (DECSCUSR) is not followed.
- **Decorations:** single, double, curly (a sine wave, one period per cell so it joins),
  dotted and dashed (patterns counted across the pane so they run on across cells),
  strikethrough; line thickness about a fourteenth of the font size in whole pixels.

## TERM-0016 Where the pass draws: into vello's frame, before it is presented

- **Date:** 2026-11-15
- **Decision.** The pass draws into the texture vello has just drawn the frame into, after
  vello and before the blit (`Gpu::render_to_surface`) or the readback
  (`Gpu::submit_offscreen`): TERM-0005's second way, not a texture registered with vello.
  How it composes depends on whether anything of the interface is drawn over the pane:
  - **Nothing over the pane** (every pane today: the chrome is laid out in flow, and the
    which-key panel and minibuffer take their own space): vello fills the window's box
    around the grid with the grid's default background and leaves the grid's rectangle
    alone; the pass replaces those pixels. vello does no extra work for the grid.
  - **Something over the pane:** vello erases the grid's rectangle to transparent with a
    destination-out layer, the scene draws what comes after as usual, and the pass draws
    under it (`src * (1 - dst.a) + dst * dst.a`; vello's output is not premultiplied), so
    what the scene draws over the grid stays over it, edges included (test
    `what_the_scene_draws_over_a_terminal_stays_over_it`). Whether a pane is overlapped is
    decided each frame from the chrome's boxes: any element other than the view and its
    ancestors whose box overlaps it.
- **Why not a texture composited by vello** (`register_texture`). Read in vello 0.12: the
  registered texture is copied into vello's image atlas only when marked dirty (0.12 has an
  image cache, so not every frame as TERM-0005 feared), but then vello samples it in its
  fine shader over the whole pane every frame, the copy is of the whole pane whenever any
  row changed, and vello's image atlas grows to 8192 by 8192 (256 MB) to hold panes of a
  large window. Drawing straight into the frame has none of that.
- **Why the two ways.** Measured (`docs/design/measurements.md`, "Terminal grid pass"): the
  destination-out layer alone cost about 1.9 ms of GPU time a frame for a 200x60 grid at
  scale 2, more than the grid pass itself (about 0.5 ms). A Porter-Duff `Clear` layer, tried
  first, clears every tile the layer touches, not only its shape, and was not usable.
- **"One renderer owns the frame"** still holds: one renderer builds one frame, the scene
  decides what is above what, and the pass is a step of the same submission on the same
  texture. The terminal is not a foreign surface.
- **What it costs when no terminal is shown:** nothing. No pipeline is made, no buffer
  allocated and no pass encoded; the grid code runs only when a window shows a buffer that
  has a grid. The render-target usage the pass needs on vello's intermediate texture is
  added only then: the offscreen texture is made again with it, and a window surface's
  intermediate texture is replaced with one that has it (and again after a resize).
- **Not verified:** the window path. Nothing here opened a window; `render_to_surface`
  runs the same `encode` on the surface's intermediate texture before the blit, but that was
  not run. Device changes (`create_surface` moving to another adapter) drop the pass's GPU
  objects; not exercised.

## TERM-0017 What a frame uploads: dirty rows, and scrolls as a turn of a ring

- **Date:** 2026-11-15
- **Per snapshot** (`Renderer::set_terminal_grid`): if the snapshot is the next generation
  of the one before and has the same size, only its dirty rows are copied into the
  renderer's copy and marked for rebuilding; otherwise all of it is taken and every row is
  rebuilt.
- **Per frame:** rows marked for rebuilding are turned into instances and hashed (FNV-1a
  over the instance bytes). The GPU buffer is a ring of row slots: screen row `r` is in slot
  `(r + base) % rows`, `base` being a uniform. A row is uploaded only if the hash of what is
  in its slot differs. When more than two rows are stale, each stale row looks up where its
  content already is on the GPU and votes for that distance; if turning the ring by the
  winning distance leaves fewer stale rows, `base` moves and only what is new is uploaded.
- **Measured** (tests): typing one character uploads one row; a scroll by one line of a
  snapshot uploads one row; `yes`-style output through libghostty-vt, which reports every row
  dirty on each line, uploads two (the line written and the cursor's line) and is counted as
  a scroll; a second identical frame uploads, builds, shapes and rasterises nothing.
- **CPU per scroll:** every row is still rebuilt and hashed (the snapshot says every row
  changed), which is most of the 0.5 ms of a scroll frame. Using the library's row identity
  (TERM-0002) to know which rows only moved would save that; not done.

## TERM-0018 The engine's terminal seam

- **Date:** 2026-11-15
- **API** (`docs/engine.md`, "Terminal grids"):

  ```rust
  impl Engine {
      pub fn set_terminal_grid(&mut self, buffer: BufferId, grid: &edom_terminal::GridSnapshot);
      pub fn remove_terminal_grid(&mut self, buffer: BufferId);
      pub fn terminal_cell_size(&self) -> (u32, u32);          // physical pixels
      pub fn terminal_panes(&self) -> &[TerminalPane];
  }
  impl Renderer {   // the same four, plus
      pub fn clear_terminal_grids(&mut self);
      pub fn terminal_atlas(&self) -> AtlasInfo;               // width, height, glyphs
  }
  pub struct TerminalPane { window, buffer, rect, grid, cols, rows, cursor: Option<Rect> }
  pub struct FrameStats { ..., pub terminal: TerminalStats } // rows_built, rows_uploaded,
      // glyphs_shaped, glyphs_rasterised, atlas_grown, atlas_resets, scrolls, panes, overlaid
  ```

- **Where it plugs in.** A window whose buffer has a grid is laid out like any window (its
  `view` box), and in the paint step (`View::build`, the leaf callback) it is handed to the
  pass instead of the text path. Until the core has a terminal buffer kind, any buffer can be
  shown as a grid: the session agent's terminal buffer calls `set_terminal_grid` with its
  buffer id after each `update_from`, and the pty is sized from `TerminalPane::cols` and
  `rows` (whole cells of `terminal_cell_size` that fit in the window's box).
- **Cell metrics:** the buffers' font advance rounded to a whole pixel by the line height:
  8x16 at 14 points and scale 1, 17x33 at scale 2 (Menlo on this machine).
- **Exercised by** `engine/tests/terminal_grid.rs` (14 tests, snapshots built by hand and
  filled from libghostty-vt fed recorded bytes), a test in `engine/src/render.rs` for the
  overlaid path, and `engine/examples/terminal_frames.rs`, which writes BMPs of recorded
  `ls --color` output, a vim-like full-screen redraw and `yes`-style scrolling.

## TERM-0019 Not built, or not verified, in the grid pass

- **Not built:** ligatures (cells are shaped alone); Kitty graphics; overline (the snapshot
  has no field for it, though the library reports it); the blinking a program asks for
  (DECSCUSR; edom's own `blink-cursor-mode` blinks the cursor); underlining of
  hyperlinks; synthetic bold; glyphs wider than their cells are cut at the cell's edge
  (italic overhang, wide Nerd Font icons); the terminal's own palette changes (OSC 4, 10,
  11) are not read into the snapshot; Powerline symbols (U+E0B0 and on) come from the font.
- **Not verified:** the window path (no window was opened); a full atlas being emptied and
  refilled (written, not exercised by a test); moving to another GPU adapter; Linux; how the
  grid looks next to Ghostty's own rendering (not compared).

## TERM-0020 The join: the editor's terminals are drawn by the grid pass

- **Date:** 2026-11-15
- **Context:** The two halves were built at the same time against plain data: the session
  publishes a `Grid` per terminal (TERM-0008 to TERM-0013), the renderer draws a
  `GridSnapshot` (TERM-0014 to TERM-0019).
- **Decision:**
  - `GridSnapshot::update_from_grid(&Grid, seen)` copies the rows whose generation is
    newer than `seen` (all of them after a resize or a change of default colours) and marks
    them dirty, so the renderer's per-row upload logic sees exactly what changed. The
    session's resolved colours are used as they are; the defaults are the grid's own.
  - The engine keeps, per terminal buffer, the snapshot and the generation it was brought
    to. Before each frame (`Engine::sync_terminals`) it updates and hands over the grids
    that changed and takes back those of terminals that are gone. After each frame
    (`Engine::size_terminals`) it tells each terminal the cells its pane holds (the
    smallest, when a terminal is in several windows), only when that changed. With no
    terminals both cost nothing.
  - A terminal's grid generation is part of the frame fingerprint, so output with no key
    pressed asks for a frame.
  - Two colour types remain: the session's `GridRgb` and the snapshot's `Rgb`.
- **Tested:** `engine/tests/terminal_live.rs` runs `/bin/sh` in a terminal buffer: the pty
  is told the pane's size (`stty size` agrees), a red background drawn by the program
  appears in the frame (the buffer's text mirror has no colours, so only the pass could
  draw it), a split halves the rows, killing the buffer takes the grid away. Also run once
  in the real window (`--script`, not activated): `ls --color` and 5,000 lines of `yes`
  drawn correctly; the main thread was held at most 27 ms, once, at the first frame.
- **Not done:** the terminal's default colours were the session's (dark), not edom's
  theme, and the cursor did not change shape with evil state (both done in TERM-0021); no
  one has typed into one with a real keyboard.

## TERM-0021 Evil in the terminal, the theme's colours, the cursor by state

- **Date:** 2026-11-15
- **Context:** The owner: "we should allow evil mode in terminal and match theming for the
  terminal; also cursor change for evil". Normal state did not show anything: point moved
  over the scrollback, but the grid pass kept drawing the live screen with the program's
  cursor, so `k`, `v` and `/` had no visible effect, and `d`, `c`, `x` failed on the
  read-only buffer. The owner's Emacs runs evil-ghostel, whose operators drive the shell's
  line editor.
- **The buffer is shown in normal and visual state.** While the program does not have the
  keyboard (normal or visual state; evil off after `terminal-normal-state`; or the program
  has exited: `Editor::terminal_shows_buffer`), a window on the terminal shows the buffer
  through the same grid pass: `Editor::terminal_view(buffer, top)` gives as many rows as the
  screen has, from a first line moved as little as keeps point in view and never below the
  live screen. Rows of the screen keep the program's colours; scrollback lines, which the
  mirror keeps as text only, are drawn in the default colours. The cursor is a block at
  point; the visual selection is shaded with the theme's selection colour. Output keeps
  arriving; the view does not jump to it (as evil-ghostel: new output does not pull
  normal state back down). `i` or `a` returns to the live screen.
- **The command line is edited by the shell** (evil-ghostel's way). `d`, `c`, `x`, `X`,
  `s`, `D`, `C`, `S`, `dd`, `cc` and the visual forms go through evil's one choke point
  (`apply_operator`): when the range is on the shell's input line it is cut down to the
  input (after the prompt, never into it) and applied with arrow keys to its end and as
  many backspaces as characters; the text goes into the kill ring as usual; `c` then gives
  the keyboard to the shell. `r` deletes and pastes. Where input starts: the shell's marks
  (OSC 133 input or prompt cells), else a line that begins with a prompt marker (`> `,
  `❯ `), else the start of the line is not protected. `i`, `a`, `I`, `A` move the shell's
  cursor to point, after point, the start or the end of the input when point is on the
  input line (elsewhere point goes to the cursor, as before). `p` and `P` paste after or at
  point and stay in normal state (before, they gave the keyboard to the program). `u` sends
  `C-_`, the undo of readline and zsh; each deleted character is one step of the shell's
  undo, so `u` after `dw` brings back one character, as with evil-ghostel. Leaving insert
  state leaves point on the last character, as vim does, so `ESC i` puts the shell's cursor
  one to the left. Off the input line, or while a full-screen program runs, the operators
  fail on the read-only buffer as before.
- **Colours.** The editor gives libghostty the theme's default foreground, background and
  cursor and a 16-colour palette chosen to be read on white (xterm's yellow, white and
  bright colours are not), with xterm's cube and greys after it
  (`Editor::set_terminal_colors`, `default_terminal_colors`; the engine passes its theme's
  three colours). The library resolves palette entries with it, answers OSC 10, 11 and 4
  queries with it, and answers `CSI ? 996 n` light or dark by the background's luminance,
  so programs that look (vim, Claude Code) choose their light schemes.
- **The cursor by state:** a bar in insert state (evil's), a block at point in normal and
  visual state, hollow in a window that is not selected. A full-screen program (alternate
  screen) keeps the shape it asked for, as evil-ghostel defers to it.
- **The shell and the locale.** A new terminal runs the account's login shell from the
  user database (`getpwuid_r`), not `$SHELL`, which a nix shell changes to bash; and it is
  given `LANG=en_US.UTF-8` when edom has no `LANG`, as an application opened from the
  Finder has none. Without a UTF-8 locale a shell counts the three bytes of `❯` as three
  columns and its line editor draws in the wrong places. (The system's bash 3.2 misdraws a
  line edited in the middle even with a UTF-8 locale, though the line it runs is right;
  zsh does not. The tests run zsh.)
- **Tested:** `core/tests/terminal.rs` with a real zsh on a pty (`b d w`, `0 d e` keeping
  the prompt, `$ x`, `u`, `c c`, `I`, `A`, `f l i`); the view's rows, cursor, scrolling into
  the scrollback and linewise selection; `terminal/tests/state.rs` for the colours and the
  query answers; `engine/tests/terminal_live.rs` for the white background and the cursor
  drawn as a bar, a block that moves up with `k`, and a bar again after `i`.
- **Finished the same day** (the owner: "yes finish it"):
  - `^` on the input line goes to the start of the input; `j` and `RET` do not go below
    the input line; `G` without a count goes to the shell's cursor (on its last character,
    as normal state keeps point). One hook in `run_motion`, so `d^`, `dG` and the visual
    forms follow.
  - A suggestion is not input: text after the cursor that is all faint or bright black or
    a palette grey (zsh-autosuggestions, fish) ends the input at the cursor, so `A` and the
    clamps never right-arrow into it, which would accept it.
  - `C-c SPC ...` in insert state is the leader (`SPC ...`) and `C-c w ...` the window keys
    (`SPC w ...`, the same commands as `C-w ...`), looked up in the leader's layer when
    typed, so bindings added later are reached too. The program receives nothing.
  - The exit code of the last command and its command line, from the shell's marks (OSC
    133 `C` and `D`): `Editor::terminal_last_command`. Nothing shows it yet; the mode line
    is the natural place.
- **Not done:** colours in the scrollback (the mirror keeps text only).

## TERM-0022 ESC leaves insert state for Claude Code, and reaches it from normal state

*Revised by 0146: edom's own keys are `C-c C-t` (new), `C-c C-f` (other), `C-c C-b`
(switch), `C-c C-s` (split below), `C-c C-v` (split right), `C-c C-q` (kill) and `C-c C-e` (one ESC to the program); the
`C-c LETTER` keys and `C-c e` are the owner's configuration (`tests/example-config`).*

- **Date:** 2026-11-15
- **Context:** The owner: "in edom I would like it if claude code would go to normal mode
  when I hit ESC rather than the cli capturing the general input so that its hard to get
  out of." TERM-0010's rule (ghostel's) sent ESC to any program on the alternate screen,
  Claude Code's TUI included, so the only ways out were `C-c C-n` and the `C-c` keys.
  Claude Code itself uses ESC to interrupt a turn, so the program must still be able to
  get one.
- **Decision.** The rule looks at which program is in the terminal's foreground:
  - **Insert state, ESC** (`terminal-escape`): to the program while it is on the
    alternate screen, *unless* the foreground program is one of
    `Editor::set_terminal_escape_programs` (default `claude`, `opencode`; since TERM-0053 a setting,
    empty by default); otherwise, and for those, it leaves insert state. vim, less, htop and
    the rest keep their ESC. `C-c C-r` (ESC to the program always) is unchanged.
  - **Normal state, ESC** (`terminal-normal-escape`, new, `terminal/normal`): sends ESC to
    the program when a full-screen program or one of the listed programs runs, so `ESC
    ESC` from insert state is "leave, then interrupt Claude Code". With a count (`3 ESC`)
    it only cancels, as evil's ESC does. At a shell prompt on the primary screen nothing
    is sent: zsh would take a lone ESC as Meta for the next key typed after `i`.
  - **`C-c e`** (`terminal-send-escape`, new, insert state): one ESC to the program,
    whatever ESC would do. `C-c C-c` (C-c to the program) and `C-c C-n` as before.
- **The foreground program** is the leader of the pty's foreground process group:
  `tcgetpgrp` on the master side (rustix), then the kernel's name (`proc_name`) and the
  executable's file name (`proc_pidpath`) from libproc, declared in `terminal/src/sys.rs`
  with SAFETY comments (`edom_terminal::PtyControl::foreground`, `Foreground`); the core
  reaches it through `PtyHandle::foreground` (a default of "unknown", so other runners need
  nothing; `MemProcesses::set_tty_foreground` for tests) and `Editor::terminal_foreground`.
  It is asked at each ESC (two system calls, a few microseconds); nothing polls.
- **Measured on this machine:** Claude Code from nixpkgs runs as `.claude-unwrapped`
  (`/run/current-system/sw/bin/claude` is a wrapper that executes it), so a nix wrapper's
  `.NAME-unwrapped` and `.NAME-wrapped` count as NAME. The kernel names a process by the
  file it executed: a link called `claude` to `sleep` is `sleep`, and so is `exec -a
  claude` (which changes only argv[0], what `ps -c` shows). A job a shell started under
  job control is its own process group and becomes the foreground; a script is named by
  its interpreter. Tested in `terminal/tests/pty.rs` on real ptys (a session leader, a job
  under `set -m`, a re-signed copy of `sleep` named `claude`, a link, `exec -a`) and in
  `core/tests/terminal.rs` with `MemProcesses`.
- **Alternatives:** Flip the default to "ESC leaves" with a list of programs that keep it
  (vim, less, ...): the list of full-screen programs that want ESC is long and open, the
  list that should not have it is two. A list matched against the window title: programs
  set titles freely, and Claude Code's is the task's. Leaving the rule and binding another
  key: the owner's hands go to ESC.

## TERM-0023 A terminal's buffer goes when its program exits (supersedes part of TERM-0013)

- **Date:** 2026-11-15
- **Context:** The owner: "terminal buffers should close when I C-d, which kills the
  terminal process but not the buffer." TERM-0013 kept the buffer with `Process exited
  with code N`. ghostel's default is `ghostel-kill-buffer-on-exit t`, and the owner's
  configuration does not change it.
- **Decision:** When the program exits by itself (`C-d`, `exit`), the buffer is removed as
  `kill-buffer` removes it: the message `NAME: the program has exited` stays in the echo
  area, and the windows that showed it show what they show after `kill-buffer` (the most
  recently used other buffer). `Editor::set_terminal_kill_on_exit(false)` keeps TERM-0013's
  behaviour; the default is true. Tested in `core/tests/terminal.rs` (both settings).

## TERM-0024 The mouse wheel and the trackpad

- **Date:** 2026-11-15
- **Context:** The owner: "scrolling with the trackpad does nothing in these buffers". The
  shell ignored winit's `MouseWheel` everywhere, text buffers included (pages in the
  system web view scroll themselves).
- **Decision**, as Ghostty and xterm do it (`Editor::terminal_wheel`):
  - the program has the keyboard and asked for mouse events (modes 1000, 1002, 1003; not
    9, which reports no wheel): each line is a press of button 64 (up) or 65 (down) at the
    cell under the pointer, written in the program's format (SGR 1006, SGR pixels 1016,
    urxvt 1015, UTF-8 1005, else X10), at most a screenful per event. Encoded in Rust
    (`edom_terminal::Modes::encode_wheel`), not with libghostty's mouse encoder: that one
    must be synced from the terminal, which lives on the session's reader thread, and the
    wheel needs five formats of one press. The session's `Modes` now carry the mouse
    tracking, the format and mode 1007, read from the library like the other modes;
  - on the alternate screen otherwise: arrow keys up or down (alternate scroll), unless
    the program turned mode 1007 off (it is on by default), then nothing;
  - on the primary screen: the window shows the buffer from a line up in the scrollback
    while the program keeps the keyboard; it stays there while output arrives, and goes
    back to the live screen when any key, paste or byte goes to the program, when it is
    scrolled down past the screen, or when insert state is left;
  - in normal or visual state: the view moves through the scrollback and the screen, and
    point moves only as far as keeps it in view, in its column, as in Emacs.
  Other buffers scroll the same way (`Editor::scroll_window_lines`: the window's start
  moves, point is dragged along only when it would leave the window); a rendered page's
  request goes to the renderer as other scrolls do.
- **Lines from pixels.** `Engine::wheel_at(x, y, WheelDelta)` scrolls the window under the
  pointer (not the selected one). A trackpad's pixel deltas add up per window and scroll
  by whole lines of a terminal cell's height, which makes the movement smooth line by
  line; a wheel's steps scroll `WHEEL_LINES` (3) lines each. The shell passes winit's
  `MouseWheel` with the pointer's position.
- **Tested:** `terminal/tests/session.rs` (the modes a program sets, each format's bytes);
  `core/tests/terminal.rs` (scrollback view until a key, arrows and mode 1007, SGR presses
  at the cell, normal state keeping point in view); `core/tests/windows.rs` (a text
  buffer); `engine/tests/terminal_live.rs` (a real shell: pixels below a line do nothing,
  a line's worth scrolls, back down returns to the live screen).
- **Superseded in part (2026-11-16, EN-0006):** pixels are no longer added up into
  lines for a view: a terminal's buffer or scrollback moves by the trackpad's pixels,
  drawn by the grid pass with one row more at a y offset (`Renderer::set_terminal_offset`)
  and `Editor::terminal_wheel` called per line crossed. A program that takes the wheel
  (mouse reporting, the alternate screen) still gets a press or an arrow per whole line
  of pixels added up. Test: `the_trackpad_scrolls_a_terminal_by_pixels`.
- **Not done:** horizontal scrolling; momentum is whatever macOS sends (it is pixels, so
  it scrolls); the scrolled-back view of a terminal whose program has the keyboard draws
  the scrollback in the default colours as normal state does (TERM-0021).

## TERM-0025 `$EDITOR` in edom's terminals is edom: `edom-edit` and the editor server

- **Date:** 2026-11-15
- **Context:** The owner: "C-g here in claude code should open this as an editor, not
  emacs". Claude Code's `C-g` runs `$VISUAL` or `$EDITOR` on its prompt. His shell sets
  `EDITOR="emacsclient -t -a ''"` from home-manager's session variables, sourced from
  `~/.zshenv`; inside Emacs (`INSIDE_EMACS`) his `.zshrc` sets `emacsclient`. His
  configuration is not to be changed.
- **The client.** `edom-edit` (a second binary of `edom-shell`, standard library only,
  beside `edom-shell` in `target/` and in `edom.app`): `edom-edit [+LINE] FILE...` sends
  one JSON line to the socket in `EDOM_EDIT_SOCKET` (files made absolute, the line, and
  `EDOM_TERMINAL`), waits for the answer line, and exits 0 when it says done, 1 when
  cancelled or when edom cannot be reached.
- **The server** (`core/src/edit_server.rs`, `Editor::start_edit_server`): a listener
  thread and a thread per client, through `NetAccess::listen_socket` (the socket
  capability check, next to the existing socket client); a stale socket file nobody
  answers on is replaced, a live one refused. `poll_background` takes the requests: the
  first file is shown in the window that shows the client's terminal (else the selected
  window), which is selected, in normal state, at the line asked for. The buffer has the
  context layer `edit-client`: `C-c C-c` or `Z Z` (`server-edit`) saves it if changed and
  answers done; `C-c C-k` or `Z Q` (`server-edit-abort`) answers cancelled without saving;
  killing the buffer any other way answers done, as emacsclient's `server-kill-buffer`. A
  buffer the server made goes afterwards, one that visited the file before stays; the
  window shows the client's next file or its terminal again. There is no `:wq` because
  edom has no ex command line yet; `Z Z` and `Z Q` are evil's own.
- **The host** (`shell/src/run.rs`): every run but a bench makes
  `$TMPDIR/edom-PID/` (mode 0700; short, for the 104-byte socket path limit, and without
  spaces, since programs split `EDITOR` on them), with `edit.sock` and the zsh shim, and
  removes it at exit. Without `edom-edit` beside the executable the terminals' `EDITOR` is
  left alone, with a message.
- **The environment.** Every terminal gets `EDOM_TERMINAL` (a serial), and with the
  server `EDITOR`, `VISUAL` and `EDOM_EDITOR` naming the client and `EDOM_EDIT_SOCKET`
  (`Editor::set_terminal_editor`, in `open_terminal_in`).
- **Why that is not enough, measured** with the owner's real files (`zsh -l -i -c`, as a
  terminal starts it, edom's variables inherited): his `.zshenv` sources
  `hm-session-vars.sh`, which exports `EDITOR="emacsclient -t -a ''"` unless
  `__HM_SESS_VARS_SOURCED` is set, so an inherited `EDITOR` loses. Ways it could win:
  - setting `__HM_SESS_VARS_SOURCED`: home-manager then skips *all* his session variables
    (`XDG_*`, `TERMINFO_DIRS`), not just `EDITOR`; rejected;
  - setting `INSIDE_EMACS`: his `.zshrc` then turns off zsh-vi-mode and sets
    `emacsclient`; rejected;
  - **a `ZDOTDIR` shim**, as Ghostty's shell integration does (chosen): a zsh is started
    with `ZDOTDIR` at a directory holding one `.zshenv` (`edom_core::ZSH_SHIM`), which puts
    `ZDOTDIR` back as the user had it (unset, or `EDOM_USER_ZDOTDIR` when edom itself had
    one), sources the user's `.zshenv`, and exports `EDITOR` and `VISUAL` from
    `EDOM_EDITOR` again. zsh then reads the user's own `.zprofile`, `.zshrc` and `.zlogin`
    from the user's directory, and a zsh started inside the terminal sees only the user's
    files. An interactive shell also sets them once more before its first prompt (a
    `precmd` hook that removes itself), over anything `.zshrc` set. Only zsh gets the
    shim; other shells get the variables as they are.
  With his real configuration the shim gives `EDITOR=VISUAL=<the client>`, `ZDOTDIR`
  unset, his home-manager variables (`XDG_CONFIG_HOME`) set and his `.zshrc` run (the
  zsh-vi-mode hook defined); without it, `emacsclient -t -a ''`. Nothing of his was
  changed, and no change is needed.
- **Tested:** `core/tests/edit_server.rs`: the environment of a terminal and of a zsh; a
  client on the socket waits until `C-c C-c` (saved, done) in the terminal's window and the
  terminal is shown again; `Z Q` cancels, `Z Z` saves, killing the buffer is done, a buffer
  visiting the file before stays, a bad request is refused, a socket in use is refused;
  the shim with the system's zsh against a home-manager-like `HOME` (inherited `EDITOR`
  loses without it; wins with it; `ZDOTDIR` as it was; the user's files all run; the
  `.zshrc` override is undone before the first prompt on a real pty; a user's own
  `ZDOTDIR` is kept). `shell/tests/edit.rs`: the real `edom-edit` blocks until the buffer
  is finished, exits 0 when done and 1 when cancelled or when there is no edom. Not run:
  the real Claude Code.
- **Not done:** `:wq` (no ex command line); several files are shown one after another,
  each finished on its own, and the client is answered when all are; a client killed
  while it waits (`C-c` in its terminal) leaves the buffer open, answered into nothing.

## TERM-0026 Saved terminal sessions: a daemon owns the programs, edom is a client

- **Date:** 2026-11-16
- **Context:** The owner: saved terminal sessions in the manner of rex (Mitchell
  Hashimoto's terminal): a background server owns the sessions and the GUI is only a
  client, so programs keep running when the app quits or crashes, and the client
  reattaches later, also to sessions on another machine. Until now a terminal's program
  was a child of edom on a pty edom held (TERM-0003, TERM-0008): quitting or crashing
  hung it up.
- **Decision:** a small daemon, `edom-ptyd` (a binary of `edom-terminal`, beside
  `edom-shell` and `edom-edit` in `target/` and in `edom.app`), owns each program's pty
  and a libghostty-vt terminal fed with everything the program writes. edom creates
  terminals in it by default and is attached to each one it shows: the program's output
  goes from the daemon to edom's own `Session` (TERM-0008) over a Unix socket, and keys,
  pastes, resizes and signals go back. When edom quits or crashes the connections close
  and the daemon keeps the programs, their screens and their scrollback. The next edom
  attaches again from its saved session; sessions nobody shows are listed by
  `terminal-sessions`.
- **What changes in edom:** almost nothing above the session. The core's terminal code
  still drives an `edom_terminal::Session`; only where its bytes come from differs
  (`SessionIo` from the daemon instead of a local pty, TERM-0031). Evil's normal state in
  the scrollback, colours, the mouse and the wheel, bracketed paste, OSC 7 and 133, the
  foreground program for ESC (TERM-0022), kill-on-exit (TERM-0023) and `$EDITOR`
  (TERM-0025) all work as before, because the editor's terminal sees the same bytes.
- **Alternatives:** keep ptys in edom and save only the scrollback (programs still die:
  not what was asked); tmux or a tmux-like multiplexer under edom (its own terminal
  emulation between the program and libghostty, so two emulators can disagree, and a
  second keymap; rejected); launchd agent (needs a plist installed in
  `~/Library/LaunchAgents`, outside the bundle; rejected for now, TERM-0028).
- **Turning it off:** `--no-ptyd` (and every bench, script and timed run) keeps today's
  in-process ptys; `Editor::set_ptyd(None)` in the core, which is the default of
  `Editor::new()`, so the core's tests use local ptys unless they ask for a daemon.

## TERM-0027 The daemon keeps libghostty's state; a client starts from its snapshot

- **Date:** 2026-11-16
- **Context:** On reattach the client must redraw the screen and the scrollback exactly,
  in the program's modes (alternate screen, bracketed paste, mouse, Kitty keyboard),
  with the title and directory. Two ways: the daemon keeps a byte log of the output and
  replays it into a new terminal, or the daemon keeps a terminal and sends its state.
- **Decision: the daemon keeps a terminal.** libghostty-vt 1.0.1 has a snapshot encoder
  and decoder (`snapshot.h`: `ghostty_snapshot_encode_alloc`,
  `ghostty_snapshot_decoder_decode`) for "the complete state of a terminal": both
  screens, the scrollback, the cursor, modes, palette, title, directory, and an escape
  sequence that a read cut in two (with `GHOSTTY_TERMINAL_OPT_CONTINUATION_MAX_BYTES`
  set; the daemon keeps up to 1 MiB of one). On attach the daemon encodes its terminal
  and sends it; the client decodes it into a `Terminal` (`Terminal::restore`) and starts
  its `Session` from it (`Session::start_restored`), which takes the scrollback as text
  at once. Every byte the program writes after the snapshot follows on the same
  connection, written under the session's lock, so the stream has no gap and nothing
  twice.
- **Why not a byte log:** a bounded log loses its beginning, and replaying a tail that
  starts in the middle of a full-screen program, or after a mode was set, gives a wrong
  screen; an unbounded one grows without end. The terminal is bounded by its scrollback
  limit and is exact.
- **Who answers the program.** Queries (cursor position, device attributes, OSC 10/11
  colours, `CSI ? 996 n`) are answered by the daemon's terminal, which sees every byte
  first and also answers while nobody is attached. The editor's session is started with
  `SessionOptions::answer` off, so nothing is answered twice. The editor sends its theme's
  colours to the daemon (`Control::colors`).
- **Measured** (Apple M1 Pro, debug build of the test, `cargo test -p edom-terminal --test
  ptyd memory_of_a_full_scrollback -- --nocapture`; docs/design/measurements.md): a terminal
  with 9,459 rows of scrollback at 80 columns (10,000 lines asked; the library rounds to
  pages) takes 6.8 MiB, its snapshot 2.9 MiB, encoded in 1.4 ms and decoded in 3.5 ms;
  200 columns and 9,813 rows: 16.4 MiB, snapshot 7.5 MiB, 3.3 ms and 9.3 ms. 459 rows at
  80 columns: 400 KiB. So a session costs about as much in the daemon as it does in edom,
  where the same terminal lives once more; ten busy terminals cost under 200 MiB in all.
- **Resizes** are applied by both terminals, each at its own point in the stream, as a
  local session's terminal and its pty already were (TERM-0008); the daemon's is the one
  the next attach shows. Attaching at another size resizes the daemon's terminal (and the
  pty) before the snapshot. (Superseded for clients of version 2 by TERM-0036: the
  daemon decides and the editor follows its acknowledgement.)

## TERM-0028 Starting, finding and stopping the daemon

*Revised by SEC-0083 and TERM-0037: the directory also holds the token `ptyd.token`, and
the daemon's environment keeps `SHELL` and `LANG` too.*

- **Date:** 2026-11-16
- **Where:** `~/Library/Application Support/edom/ptyd/` (beside the session file; `--dir`
  and `Editor::set_ptyd` name another, which every test does): `ptyd.sock` and
  `ptyd.lock`, nothing else. A fixed name is needed to find the daemon again after a
  crash; a random name (as the editor server's, A-22) only defends a directory others can
  write, which this is not: the directory is made 0700 and checked on both sides (a
  directory, not a link, of this user, no rights for others; otherwise refused). macOS's
  per-user `$TMPDIR` would also do, but it is emptied at boot and the session file that
  names the sessions is in Application Support anyway.
- **Started on demand:** the first terminal edom opens connects to the socket and, when
  nobody answers, starts `edom-ptyd --dir DIR` from beside its own executable and waits
  up to 5 s for it to listen. The daemon is made a session leader with no controlling
  terminal (`setsid` in the child, the same `detach_from_terminal` the core's other
  children use), its standard streams on `/dev/null`, its environment cut down to `HOME`,
  `PATH`, `TMPDIR`, `USER` and `LOGNAME`, its directory `/`. There is no double fork: edom
  keeps a thread that reaps it if it exits while edom runs, and when edom exits first
  launchd adopts it. A crash of edom therefore does not reach it, nor a `C-c` in the
  terminal edom was started from.
- **One per directory:** the daemon takes an exclusive `flock` on `ptyd.lock` before it
  touches the socket; a second one started at the same time finds the lock taken and
  exits with success, and the editor connects to the first. Under the lock a socket file
  left by a dead daemon is removed and bound again.
- **Exits when idle:** with no running session and no connection for 10 s
  (`--idle-exit`) it stops and removes its socket. Ended sessions nobody has seen do not
  keep it (they go with it); a connected edom does, so the daemon stays while edom runs.
  `Msg::Shutdown` stops it at once, killing every program (tests use it).
- **No launchd agent:** an agent would restart the daemon after a crash of its own and
  start it at login, but needs a plist outside the bundle. The daemon is small and has
  no state worth restarting for: its sessions die with it.

## TERM-0029 Security of the daemon

*Revised by SEC-0083: the token `ptyd.token` is on disk beside the socket and the lock.*

- **Date:** 2026-11-16
- **Only the owner's user.** The socket is in the 0700 directory above, mode 0600, and
  the daemon asks the kernel who connected (`getpeereid`, in `terminal/src/sys.rs`, the
  crate's glue module): another uid is refused before anything is read. The client checks
  the same of the daemon (the socket file and the peer are its own user's). Tested with a
  daemon told to expect another uid.
- **No network:** a Unix socket only; nothing listens on TCP. Remote sessions go through
  ssh (TERM-0032), which brings its own authentication.
- **Nothing on disk** but the socket and the lock: screens and scrollback are in memory
  only, and go when the daemon exits; there is no log. Persisting scrollback to disk
  (so that a reboot keeps the text) was not built: it would put everything a terminal
  ever showed, passwords typed at a prompt that echoes included, into a file.
- **Environments stay in the daemon.** A program gets exactly the environment edom sends
  for it (the editor's own with the terminal's variables, as a local pty gets), and the
  daemon's own environment is not passed on. Nothing reports an environment back: a
  session's listing has its id, process id, program, directories, title, size, state and
  the editor's meta string (buffer name and terminal serial), no variables.
- **Bounded:** 64 running sessions, 64 connections, frames of 1 MiB (snapshots 512 MiB),
  meta strings of 4 KiB, a hello within 5 s; a client that takes no output for 5 s is
  detached (the program goes on) so a stopped edom cannot hold a program forever, and
  the daemon reads every client's input without waiting for a session's lock.
- **Signed like the app:** `scripts/make-app.sh` copies it into `Contents/MacOS/` where
  `sign_app` signs it with the bundle (hardened runtime, no entitlement), and
  `check-app.sh` checks every executable there.
- **What a same-user attacker gains:** what they had. Any process of the owner can
  connect, list the sessions, type into a shell and read its screen; the same process
  could already read the owner's files and start shells. The daemon adds a
  place where long-lived shells with the owner's environment are reachable by name
  (finding F-32 of the security review).

## TERM-0030 The protocol, version 1

- **Date:** 2026-11-16
- **Frames:** a 4-byte big-endian length and the body; the body's first byte is the
  message. Numbers little-endian; strings and byte strings a 4-byte length and the bytes;
  lists a count and the items, the count checked against what is left. Every connection
  starts with `Hello` (magic `EDPT` and the version) answered by `Welcome` (version, the
  daemon's pid) or `Refused` (with why: another user, another version, not a client, too
  many connections). A client of another version is refused, never half understood; the
  version goes up with any change. `terminal/src/ptyd/wire.rs`.
- **Requests** on a connection, each answered in order: `List` (`Sessions`), `Create`
  (program, arguments, directory, the whole environment, size, scrollback lines, terminfo
  name, colours, meta; `Created` with the id), `Kill`, `Foreground` (`Names`: the
  program in the foreground, for ESC in insert state, TERM-0022), `SetMeta`, `Shutdown`.
  Errors come back as `Error`.
- **Attach** turns a connection into a session's: `Attach` (id, size) is answered by
  `Snapshot` (the listing and the terminal's bytes), then `Output` frames of up to 64 KiB
  as the program writes, and at the end `Exited` (the exit code, none for a signal) or
  `Detached` (another client attached: one client per session, as `tmux attach -d`).
  The client sends `Input`, `Resize`, `Signal`, `Colors`, `Terminate` and `Detach`.
- **Backpressure:** the daemon writes output to the attached client under the session's
  lock; a client that reads slowly slows the reader, which leaves the program blocked in
  `write` on a full pty, as with a local session. A client that reads nothing for 5 s is
  let go instead. While nobody is attached the daemon parses as fast as the program
  writes.
- **Events:** the title (OSC 0/2), the directory (OSC 7), prompt marks (OSC 133) and
  the cursor are in the bytes, and the client's own terminal reads them as a local one
  does; the listing carries the title, the reported directory and the exit status for
  sessions nobody is attached to. A bell is not reported: the terminal crate reads no
  bell yet (STATUS, mode line G).
- **Ended sessions:** a program that exits while a client is attached ends the session.
  One that exits while nobody is attached leaves its session, with its last screen and
  its exit status, until a client attaches (and sees the end) or kills it.

## TERM-0031 The editor's side: settings, closing, quitting, restoring

- **Date:** 2026-11-16
- **The setting:** `Editor::set_ptyd(Some(PtydConfig { dir, daemon }))`; the shell sets
  it to the directory of TERM-0028 and `edom-ptyd` beside its executable, unless
  `--no-ptyd` (or a bench, a script or a timed run; `--ptyd-dir DIR` names another
  directory). The daemon is reached the first time a terminal is opened. If it cannot be
  reached, terminals are local, with a message.
- **Creating:** the command line, directory and environment are built and checked
  exactly as before (the process choke point: direnv, the capability check,
  `ProcessAccess::prepare_pty`); then sent to the daemon with the editor's environment
  made whole. The buffer's session is the attachment's.
- **Closing a terminal buffer** that a daemon session is behind asks `Terminal NAME:
  detach (keep it running) or kill?` with `detach` and `kill` (the default first, so RET
  takes it) when `terminal-close-asks` is on (the shell turns it on; the default
  `Editor::new()` has it off), and does the default otherwise:
  `set_terminal_close_default` (`detach` in the shell, `kill` in `Editor::new()`).
  `terminal-kill` (`SPC t k`, `C-c k`) always kills; `terminal-detach` (`SPC t d`) always
  detaches.
- **Quitting edom detaches every terminal:** the sessions are dropped with the editor, and
  a dropped attached session closes its connection without stopping the program
  (`Control::release`, which a local pty answers by killing as before). A crash closes
  the same connections.
- **Restoring:** a terminal in a saved session is written with its daemon session's id
  (`(ptyd "ID")` beside its directory). On start, a terminal whose session is alive in the
  daemon is attached again, its buffer coming back with its screen and scrollback; one
  whose session is gone gets a new shell in its directory, as before. Then the number of
  sessions no buffer shows is said in a message, and `terminal-sessions` (`SPC t a`)
  lists them (id, title or program, directory, size, whether it ended): RET on one asks
  `attach` or `kill`.
- **The serial** (`EDOM_TERMINAL`, TERM-0025) is kept in the session's meta and taken
  again on attach, and new serials start past every serial the daemon knows, so that
  `edom-edit` in a reattached terminal finds its buffer.
- **`$EDITOR` across restarts:** a shell in the daemon keeps the `EDOM_EDIT_SOCKET` it was
  started with. With the daemon on, the shell puts the editor server's socket and zsh
  shim in a fixed private directory (`$TMPDIR/edom-edit/`) instead of one per process, so
  that the path stays right for the next edom; a second edom running at the same time
  finds the socket answered and falls back to its own directory.
- **Lost connections:** a session whose connection goes without an exit (the daemon
  killed, or another client attached) is attached again once; if that fails the buffer
  is treated as exited without a code.

## TERM-0032 Remote sessions (designed, the relay built)

- **Date:** 2026-11-16
- **Since:** built as TERM-0035 to TERM-0041, with one ssh per host carrying every
  connection (`--mux`) instead of one ssh per connection.
- **Design:** edom reaches a daemon on another machine through ssh, never through a
  listener of its own. `edom-ptyd --stdio` (built) connects to the daemon of its machine,
  starting it if needed, and carries one connection over its standard input and output;
  so `ssh host edom-ptyd --stdio` is a connection to that host's daemon with ssh's
  authentication, and the protocol is the same. Since a client opens one connection for
  requests and one per attached session, edom would run one `ssh` per connection,
  sharing one ssh master connection (`-o ControlMaster=auto -o ControlPath=...`) so that
  only the first one authenticates. The alternative of forwarding the remote socket
  (`ssh -L local.sock:remote.sock`) needs the remote path in advance and a local socket
  file; the relay needs neither.
- **Needed for it, not built:** a `Client` over any `Read + Write` pair instead of a Unix
  socket path; the ssh process as its transport (started through the process choke
  point); a host in the session file and in `terminal-sessions`; the remote binary
  installed (`edom-ptyd` on the remote `PATH`). The remote daemon checks its own peer's
  uid (the relay, run by the remote user).
- **Tested:** the relay carries a hello and a listing (`terminal/tests/ptyd.rs`).

## TERM-0033 Not built, or not verified, for daemon sessions

- **Date:** 2026-11-16
- Remote sessions: built since (TERM-0035 to TERM-0041; what is not, TERM-0043).
- A bell while detached: kept and shown on reattach since (TERM-0038).
- Scrollback is not kept across a reboot or a crash of the daemon (TERM-0029).
- Resizes: the daemon decides since (TERM-0036), for clients of version 2.
- The daemon's own crash: its programs are hung up with it, and edom says the terminals
  ended. A launchd agent would not bring them back either.
- Not run in the bundle or with a person at the keyboard: the tests run the binary from
  `target/` in temporary directories.

## TERM-0034 Protocol version 2, and a client that speaks 1 to an older daemon

- **Date:** 2026-11-16
- **Context:** The leftovers below need more in a session's listing (last activity, a bell
  or notification kept while detached) and one more message (the daemon's resize,
  TERM-0036). TERM-0030 says the version goes up with any change. But the owner's daemon
  outlives edom: after an update the running `edom-ptyd` is the old one, and a new edom
  that only spoke version 2 would be refused by it and fall back to local terminals,
  leaving the running sessions unreachable until they all ended.
- **Decision:** version 2, and both sides speak 1 and 2. A daemon answers a hello of any
  version from `OLDEST_VERSION` (1) to `PROTOCOL_VERSION` (2) and speaks that version on
  the connection; a client says 2 and, refused by a daemon for its version, says 1 on a
  new connection and keeps to it. In version 1 nothing changes on the wire; in version 2
  `SessionInfo` has four fields more at its end (`active`, `bell_at`, `notice_at`,
  `notice`) and there is `Resized`. Encoding and decoding take the version
  (`Msg::encode_in`, `decode_in`, `read_msg_in`, `write_msg_in`; the old functions are the
  newest version). A client of version 1 gets resizes as before (both sides at their own
  point) and no activity or bell in lists.
- **Tested:** `wire.rs` (`version_1_has_no_new_fields_and_no_resized`),
  `terminal/tests/remote.rs` (`a_client_of_version_1_is_still_answered_in_version_1`).
- **Superseded in part (SEC-0083):** a daemon now answers only version 3, whose hello
  carries its token; clients still fall back to 2 and 1 for a daemon from before it.
  The test is now `a_client_of_version_1_is_refused`.

## TERM-0035 Remote sessions: one ssh per host, many connections over it

- **Date:** 2026-11-16
- **Context:** TERM-0032 designed remote sessions as one `ssh host edom-ptyd --stdio` per
  connection, sharing an ssh master. The owner's ssh configuration has no
  `ControlMaster`, so each attach would authenticate again (and ask again, for a key with
  a passphrase not in the agent), and there would be one ssh process per terminal.
- **Decision:** one `ssh` per host, carrying every connection to that host's daemon as a
  channel: `ssh HOST edom-ptyd --mux`. The far end (`ptyd::mux::relay`, run by
  `edom-ptyd --mux`) opens a connection to its machine's daemon (starting it if none
  runs) for each channel the editor opens and copies bytes both ways; the daemon sees
  ordinary clients and checks each one's user. The editor's `Client::remote` reaches the
  daemon through a transport (the ssh process, started through the process choke point,
  TERM-0040) and opens it again when it went; all of a host's terminals and requests use
  it. Whatever the owner's ssh configuration says applies as to any `ssh` they run
  (`ControlMaster`, `ProxyJump`, keys), since edom runs `ssh` with that configuration.
- **The stream** (`terminal/src/ptyd/mux.rs`): the relay writes a preamble line
  (`edom-ptyd mux 1`), after whatever the remote shell's startup files printed (skipped,
  up to 64 KiB), then frames: a 4-byte length, a kind (open, data, close, credit), a
  channel number, the payload, at most 64 KiB. Each side may send 1 MiB on a channel
  before the other has said it read it (credit), so a session whose reader is slow holds
  back only its own channel: the relay stops reading that daemon connection, which slows
  that program as a slow local client would. More than the window is a broken stream.
  Channels are numbered by the editor and not reused; a close ends both directions.
- **Ending:** the editor ends the ssh by closing its input, so that ssh sends what it has
  and exits; one that has not after 2 s is killed. The relay, at the end of its input,
  waits until every channel's last bytes reached the daemon (up to 5 s) before it exits:
  the keys typed just before a detach arrive, then the detach. When the last terminal on
  a host goes, its ssh is closed once only the request connection is left on it.
- **Why not one ssh per connection:** an authentication (and possibly a prompt) per
  attach without `ControlMaster`, and N processes. **Why not a forwarded socket**
  (`ssh -L local.sock:remote.sock`): it needs the remote path in advance and a local
  socket file (TERM-0032). **Why not version 3 of the protocol with channels in it:** the
  daemon would change for something only the transport needs; the relay keeps the daemon
  and its peer checks as they are.
- **Tested** (`terminal/tests/remote.rs`, with a shell script in place of ssh that runs
  the remote command here as sshd would, and the real `edom-ptyd --mux`): two sessions
  over one ssh, a dropped connection opened again with what was written meanwhile, an
  unreachable host and the retry floor, noise before the relay, no relay installed.
  `mux.rs`: channels apart, the window, the end of the stream, a refused channel.

## TERM-0036 The daemon decides a terminal's size; the editor follows its acknowledgement

- **Date:** 2026-11-16
- **Context:** TERM-0027 left resizes to both terminals at their own points in the
  stream: the editor resized its terminal at once and told the daemon; output the
  program wrote before the daemon's resize, still on its way, was then parsed by the
  editor at the new size and by the daemon at the old one, so the two could disagree
  about where lines wrapped (and the next attach shows the daemon's). Over ssh the bytes
  on their way are many more.
- **Decision:** in version 2 the editor only asks (`Resize`). The daemon resizes its
  terminal and the pty under the session's lock, under which it also writes output, and
  writes `Resized` to the attached client at that point. The client's reader resizes the
  editor's terminal when it reads `Resized` (`Control::resizes_in_band`,
  `Control::take_resize`; the link's reader returns `Interrupted` there so that the
  session's reader thread resizes between the bytes written at either size). Both
  terminals now change size between the same two bytes. A local pty is as before.
- **Tested:** `the_client_takes_its_size_from_the_daemons_acknowledgement` (a daemon
  written by hand holds the acknowledgement back: a line written before it wraps at the
  old width, one after it at the new), and the existing `a_resize_reaches_the_program_and_the_daemon`.

## TERM-0037 A remote terminal is the remote user's login shell

- **Date:** 2026-11-16
- **Decision:** the editor does not know the remote shell or environment, and must not
  send its own (its `PATH` and variables are this machine's). In version 2 a `Create`
  with an empty program starts the login shell of the daemon's user (the password
  database, else `$SHELL`, else `/bin/sh`) with `-l`, in the home directory, with the
  daemon's own few variables (`HOME`, `PATH`, `TMPDIR`, `USER`, `LOGNAME`, `SHELL`, `LANG`)
  under what the spec sets. The editor sets only `TERM`, `COLORTERM`, `TERM_PROGRAM` and
  `LANG`. `EDOM_TERMINAL` and `$EDITOR` are not set remotely: `edom-edit` there could not
  reach this editor. `ServerOptions::shell` names another shell (tests use `/bin/sh`).

## TERM-0038 A bell or notification while detached is kept and shown on reattach

- **Date:** 2026-11-16
- **Decision:** the daemon takes the bells and desktop notifications (OSC 9, OSC 777) of
  its terminal while no client is attached, and keeps when the first of each came and
  the last notification's text (512 bytes at most) in the session's listing. A client
  that attaches is told in the snapshot's listing, and the daemon forgets them. The
  editor treats them as if they had just come: a notification makes the terminal wait for
  the owner (the mode line's `waiting`, the buffer list's mark), a bell does so when the
  foreground program is one of the escape programs (Claude Code), as when attached.
  `terminal-sessions` shows `(waiting: TEXT)` or `(rang)`.
- **Tested:** `a_bell_and_a_notification_while_detached_are_kept_for_the_next_attach`
  (terminal), `a_notification_while_detached_waits_for_the_owner_and_the_list_says_so`
  (local), `a_notification_while_detached_waits_for_the_owner_on_reattach` (remote).

## TERM-0039 edom-ptyd on Linux

- **Date:** 2026-11-16
- **What was macOS-only in the daemon's path:** the peer check (`getpeereid` is not in
  glibc), the foreground program's names (`proc_name`, `proc_pidpath`), the login shell
  (`getpwuid_r` was declared for macOS only) and the default directory (`~/Library`).
- **Decision:** on Linux the peer check is `SO_PEERCRED` through rustix (the crate's
  `net` feature, Linux only; no new dependency); the names are `/proc/PID/comm` and the
  link `/proc/PID/exe`; the login shell is read from `/etc/passwd` (users of a directory
  service fall back to `$SHELL`); the directory is `$XDG_STATE_HOME/edom/ptyd`, by
  default `~/.local/state/edom/ptyd`, not `$XDG_RUNTIME_DIR`, which is removed when the
  user's last login ends (an ssh that drops may be that). No `unsafe` was added. The
  libghostty-vt derivation already lists Linux (Zig builds it).
- **Not verified:** nothing was compiled for Linux here (no Linux toolchain or builder on
  this machine). Install steps are in docs/terminal-sessions.md.

## TERM-0040 ssh in batch mode; a prompt is answered in a terminal of the owner's

- **Date:** 2026-11-16
- **Decision:** edom runs `/usr/bin/ssh` (never one from `PATH`), through the process
  choke point, with no shell: `-T -e none -o BatchMode=yes -o ConnectTimeout=10
  -o ServerAliveInterval=15 -o ServerAliveCountMax=3 -- HOST 'edom-ptyd --mux'`. The host
  must be a host name or `user@host` (letters, digits, `.-_@:%[]`, not starting with `-`).
  The remote command is the setting (`--remote-ptyd`, `Editor::set_terminal_remote_command`;
  `edom-ptyd` on the remote `PATH` unless set), `--mux` after it. Batch mode is on for
  every connection, the interactive ones too: ssh's standard streams are the protocol's,
  and a child of edom has no terminal to ask on (PROC-0006), so there is nobody to type a
  password to. A host that needs one (or a host key to be accepted, or a key's passphrase
  that is not in the agent) fails at once; the buffer says so and that `ssh HOST` once in
  a terminal (or `ssh-add`) is the way, after which keys, the agent or the owner's
  `ControlMaster` let edom in. Showing ssh's prompt in a terminal buffer first was not
  built: it would need the ssh in a pty and the stream after it in the same process.
- **The dead-connection timeout:** 45 s of silence (`ServerAlive`), after which the
  terminal says `disconnected` and is attached again.

## TERM-0041 The editor's side of remote terminals

- **Date:** 2026-11-16
- **Commands:** `terminal-remote` (`SPC t r`) reads a host (the hosts reached before, then
  the `Host` names of `~/.ssh/config` and the files it includes, read only, patterns left
  out) and opens a login shell there in a new buffer `*terminal HOST*`.
  `terminal-reconnect` tries again now. `terminal-sessions` lists this machine's sessions
  no buffer shows at once, and those of every host connected or among the last 8 reached
  as their answers come (`ID@HOST`; an `@HOST` row while it is asked, and with
  `unreachable: WHY` when it cannot be). `attach` and `kill` work on either.
- **Nothing on the editor's thread talks to another machine.** Creating, attaching,
  listing, killing and renaming are done on threads whose answers the editor takes with
  the terminals' updates. The foreground program (ESC in insert state, TERM-0022) is asked
  with the same 100 ms limit as locally, and not at all while the host is not connected.
- **The buffer exists at once.** Until its session is attached, and whenever its
  connection is lost, a remote terminal has a session of its own that ended at once and
  whose screen says what goes on; the mode line says `connecting` (being reached the
  first time) or `disconnected` (lost, or not reached; a click runs `terminal-reconnect`),
  and the `@host` pill shows the host as for a shell that reported one (OSC 7). A thread
  attaches it again: at once, then after 1, 2, 4, 8, 16, 30, 30 and 60 s; then it gives
  up and the buffer says so. A session the daemon no longer has ends the terminal.
- **Session file:** a remote terminal is kept as `(terminal DIR) (ptyd ID) (host HOST)`
  while it runs, attached or not, and the hosts reached as `(remote-hosts ...)`, most
  recent first, at most 20. On restore its buffer comes back at once and is attached when
  the host answers; until then it is the placeholder above.
- **Rename:** `terminal-rename` (`SPC t R`) names a terminal `*NAME*` and keeps the name in
  its daemon's meta, so lists and the next attach (here or after a restart) show it.
- **Tested** (`core/tests/terminal_remote.rs`, with the ssh stand-in running this test
  program as the relay): a shell on a host and a second over the same ssh, killing one,
  the ssh ending with the editor; a dropped connection (`disconnected`, then back with
  what was written meanwhile); an unreachable host; a saved session attached again, and
  kept as a placeholder while the host is down until `terminal-reconnect`; listing per
  host with an unreachable one, rename, attach from the list; a notification kept.

## TERM-0042 Scrollback colours on reattach

- **Date:** 2026-11-16
- **Checked:** libghostty's snapshot keeps the colours of the scrollback: a line written
  in red with a true-colour background, scrolled off the screen in the daemon, has its
  palette foreground and its RGB background in the restored terminal
  (`scrollback_keeps_its_colours_through_a_snapshot_and_an_attach`). Nothing to fix there.
- **Not changed:** the editor mirrors scrollback into the buffer as text (TERM-0011) and
  draws scrolled-back rows from it without colours, for local terminals and reattached
  ones alike; only the screen's rows are drawn with their cells. Colour in the drawn
  scrollback would be a change to the mirror, not to sessions.

## TERM-0043 Not built, or not verified, for remote sessions

- **Date:** 2026-11-16
- Showing ssh's own prompt (password, passphrase, host key) in a terminal buffer: batch
  mode only (TERM-0040).
- `edom-ptyd` was not built or run on Linux (TERM-0039); no real host was reached: every
  test runs the relay here behind a stand-in for ssh.
- A remote daemon could send a snapshot of up to 512 MiB, which edom reads into memory,
  and its bytes are decoded by libghostty (finding F-33 of the security review).
- Keys typed while a remote terminal is disconnected are dropped, not kept for when it is
  back.
- The remote foreground program for ESC is asked over the network on the editor's thread
  (at most 100 ms, as locally).
- Not run in the app or with a person at the keyboard.

## Open questions for the owner

1. **Live mirror or copy mode?** Should the buffer always hold the scrollback as text (as
   ghostel does, so search and motions work at any time, at the cost of mirroring every
   changed row into the tree), or only when leaving insert state (a snapshot, as a "copy
   mode")? The plan above assumes the live mirror, outside the undo log.
2. **ESC.** In insert state, does `ESC` go to the program or to evil? ghostel's default
   sends it to the program while an alternate-screen program runs (vim, Claude Code) and to
   evil otherwise. The same rule, or a dedicated key for normal state?
3. **Which keys edom keeps in insert state** (as `web/insert` keeps `s-h/j/k/l` and `M-x`):
   the same set, plus `C-c` prefixed ones from the Emacs configuration?
4. **`TERM`.** `xterm-ghostty` describes the emulator exactly and its terminfo entry is on
   this machine because Ghostty.app is installed, but it is not on remote hosts and edom
   would have to ship it; `xterm-256color` works everywhere and hides some features. The
   spike's tests use `xterm-256color`.
5. **Ligatures and bold:** no ligatures and bold as weight only, as proposed?
6. **Kitty graphics:** needed soon (for which program?), or after everything else?
7. **Is the first version through the vello scene acceptable to live in** until the
   dedicated pass exists, or should the pass come before daily use? The bench of stage 3
   will give the number to decide with.
8. **The notices file** for MIT and Apache-2.0 code in a distributed binary, and edom's own
   licence decision, which this touches but does not settle.
9. **Who owns pty spawning**: the process choke point calling into `edom-terminal`, or
   `edom-terminal` asking the choke point for permission and spawning itself (TERM-0003)?

## Not verified

- Linux: the derivation and the crate were built and tested on aarch64-darwin only.
- The minisign signatures of the tarballs were not checked with `minisign`; the checksums
  in the derivation are those of the release's `SHA256SUMS`, fetched over HTTPS from the
  same host.
- Everything in TERM-0005 except the reading of petra's and vello's code: no terminal has
  been drawn.
- Thread hand-off under a flood, lock fairness, synchronized output: designed, not built.
- That the library's own selection, search, key encoder and Kitty graphics behave as their
  headers say: read, not called.
- The parser throughput is from a loaded machine and a `-Dcpu=baseline` build; upstream
  reports 2,214 to 4,093 MB/s for ASCII on macOS in its 1.0.1 notes, which this did not
  reproduce or try to.
- Added with stages 1, 2 and 4 to 7 (TERM-0008 to TERM-0013): the thread hand-off under a
  flood and synchronized output are now built and tested; lock fairness is not handled
  beyond short critical sections. Not verified: a program that keeps the pty open after
  its shell is killed (the reader thread then lingers); a hyperlink in a scrollback line;
  Kitty keyboard flags other than "disambiguate"; the terminal in the real window (no
  window was opened; drawing is stage 3); release-build numbers.

## TERM-0044 A restored terminal is named by its base, not its last name

- **Date:** 2026-11-18
- **Context:** A terminal's name is its base and, after `: `, the program's title
  (`*terminal: building*`). On restore the title was stripped only from names that began
  `*terminal`; a terminal with another base (named after a project, or by the owner) kept
  its whole name as the base, and the program's title was added to it again. With Claude
  Code, which retitles its terminal all the time, each restart grew the name by one more
  title, until the mode line showed nothing else.
- **Decision:** a terminal attached again to its daemon session takes the base the session
  was made with (its `base` meta field, written once at creation). Without a session, the
  saved name is cut at its first `: ` whatever its base. A grown name heals at the next
  restart.
- **Tested:** `a_saved_name_gives_back_its_base` (core/src/terminal.rs).

## TERM-0045 A glyph atlas per display scale

- **Date:** 2026-11-19
- **Context:** frames (WIN-0018) may be on displays of different scales (a 1x external
  monitor, the 2x built-in one). The terminal pass had one atlas, rasterised at one cell
  size, shared by every frame (WIN-0018's "Not done"): drawing the 2x frame after the 1x
  one changed the metrics, which emptied the atlas and rebuilt every row, every frame,
  in turn.
- **Decision:** `ScaledGrids` (`engine/src/termgrid.rs`) keeps a `Grids` per scale: its
  copy of each grid's snapshot, its cell instances, its atlas and its GPU pass. The
  renderer draws a frame with its view's scale's grids; `set_terminal_grid` gives the
  snapshot to every scale (a copy of the dirty rows each); a new scale starts from the
  latest snapshots. A scale no view is drawn at any more is dropped when a view's scale
  changes or a frame is forgotten (one is kept at least).
- **Alternatives:** one snapshot shared by the scales, with only instances and atlas per
  scale (less memory, a larger change to `Grid`, which ties rows to be rebuilt to the
  snapshot copy); keying by the whole cell metrics rather than the scale (the font is the
  same in every frame, so the scale is what differs).
- **Tested:** `engine/tests/terminal_grid.rs`,
  `frames_on_displays_of_different_scales_each_draw_the_terminal_crisply`: a terminal in a
  1x frame and a 2x frame draws the pixels each scale draws alone, and drawing the two in
  turn rasterises no glyph again and empties no atlas.

## TERM-0046 A remote session's new name stands in for the host's until the host has it

- **Date:** 2026-11-19
- **Context:** `terminal-rename` of a remote terminal sends the new name to the host's
  daemon on a thread of its own. A `terminal-sessions` list read before it arrived (the
  list runs on another thread, over its own request) showed the old name, and the
  prompt does not ask again. Seen as a flaky test under load
  (`terminal_sessions_lists_remote_sessions_per_host`).
- **Decision:** the editor keeps the names it has sent and the host may not have yet, by
  host and session id. A listing of that host shows the kept name in place of the one
  the host gave; once a listing shows the host has it, it is forgotten. A rename that
  failed to reach the host is forgotten too, and says so.
- **Alternatives:** ordering the rename before later requests to the host (one queue per
  host: a larger change for one request); asking the host again for the list (still a
  race, only narrower).

## TERM-0047 A daemon from before the token is reached in its own version

- **Date:** 2026-11-20
- **Context:** SEC-0083 added a token to the hello (protocol 3). A daemon from before it
  decodes a hello only of its own length, so it refused the longer one as "not a hello",
  and the client fell back to an older version only on a refusal that named the version:
  an edom built since could not reach the sessions an older daemon still held.
- **Decision:** a refusal of a hello of the token's version as "not a hello" is taken as
  an older daemon, and the client tries the version before, as for a refusal of the
  version. The token still guards every daemon that has one.
- **Alternatives:** stopping the old daemon at upgrade (its sessions' programs would end).

## TERM-0048 A remembered host can be forgotten

- **Date:** 2026-11-20
- **Context:** `terminal-sessions` lists the hosts reached lately (kept in the session as
  `remote-hosts`); a host that cannot be reached any more stays listed as "unreachable"
  and nothing took it out.
- **Decision:** choosing a host's own line in `terminal-sessions` asks `forget` or `keep`;
  `terminal-forget-host` does the same from a list of the remembered hosts or for a host
  given as an argument. Forgetting drops the host from the history (and so from the saved
  session) and closes its connection unless a terminal buffer still uses it. Sessions on
  that host are not killed: they are there again if the host is reached later.
- **Alternatives:** expiring hosts not reached for a while (a host down for a week is still
  wanted).

## TERM-0049 Rows are built once and shared; a resync sends only what the editor lacks

- **Date:** 2026-11-20
- **Context:** in a flood each changed row was copied about five times on its way to the
  screen: the look built it, the merge into the published grid copied it, `take_update`
  copied it into the editor's grid, the normal-state view (`terminal_view_rows`) copied
  every screen row each frame, and the engine converted it into its `GridSnapshot`. And
  every resync after a flood replaced the whole scrollback in the buffer (10,000 lines
  deleted and inserted on the editor's thread) though most of it was there already.
- **Decision:**
  - `Grid::rows` are `Arc<GridRow>`. A look builds a changed row once, with the look's
    generation in it, and the session's own copy, its published grid, the editor's grid
    and the normal-state view all point at that row. A row is never changed once built; a
    change is a new row. Merging a look and taking an update move pointers. What is left
    per row is the build, the mirror's text in the buffer and the engine's snapshot.
  - The session keeps a 64-bit hash (text and prompt mark) of every scrollback line it
    sent, as many as the scrollback holds. A resync compares the scrollback it took with
    them: the lines the editor has that begin the new scrollback (after any the library
    dropped at its limit) are kept, and the editor is told to take back the newest
    `history_retract` lines it has, keep the newest `history_keep`, and add the rest
    (`Update`). Only when nothing matches is the whole scrollback sent again
    (`history_reset`), as before. Lines still waiting for the editor are changed in place.
  - So that an editor that keeps fewer lines than the session still ends with the newest
    lines of the scrollback, a resync never takes back more lines than it sends.
- **Alternatives:** the editor comparing the whole new scrollback with its buffer (exact
  without hashes, but the editor's thread would still receive and compare 10,000 lines);
  reading only the rows the library added since the gap (the library's count of rows stops
  growing at the limit and drops by pages, TERM-0008, so what is new cannot be told by
  position there); sharing the engine's snapshot with the renderer (the renderer keeps one
  per display scale, so its copy of the dirty rows stays).
- **Bench:** `cargo run --release -p petra --example flood_bench` (`yes` and `cat` of a
  50 MiB file; editor-thread milliseconds per second of output).

## TERM-0050 A remote shell nobody saw is killed, not left running

- **Date:** 2026-11-21
- **Context:** `terminal-remote` opens its buffer at once and creates the shell off the
  editor's thread. When the buffer went before the shell was attached, the code let go of
  the new session with a detach, under a comment saying the shell went too: the shell kept
  running in the remote daemon, unseen until `terminal-sessions` listed it. Closing the
  buffer could not kill it either, since its id was not known yet.
- **Decision:** the thread that created the session kills it when it finds the attempt
  cancelled, and so does the editor when the answer arrives for a buffer that went (the
  arrival carries the client for a session it created), off the editor's thread. A session
  that already existed (an attach) is only let go, as before
  (`docs/spec/platform/terminals.md#R123`).
- **Alternatives:** honouring the close default (detach would keep a shell nobody has seen,
  which only `terminal-sessions` could find).

## TERM-0051 The token is read through one descriptor; the relays connect as the client does

- **Date:** 2026-11-22
- **Context:** spec/platform/terminals.md D18 to D21.
- **Decision:** `read_token` opens `ptyd.token` with `O_NOFOLLOW | O_NONBLOCK`, checks the
  open file and reads at most 4096 bytes of it. Both relays connect with
  `ptyd::connect_checked` (a private directory, a socket of this uid, a peer of this uid)
  before they send the token. A session id that is not 1 to 64 hex digits and `-` is not
  listed, and what a daemon, relay or ssh says is cleaned before it is shown.
- **Tested:** `terminal/tests/ptyd.rs::the_socket_is_private_and_the_token_is_read_only_from_a_private_file`,
  `::the_relays_connect_only_to_a_checked_socket`,
  `core/src/terminal/remote.rs::tests::session_ids_and_what_a_daemon_says_are_held_to_their_form`.

## TERM-0052 Whether a terminal's program reads a password: termios on the session's threads, `Secret` in protocol 4

- **Date:** 2026-11-24
- **Context:** `spec/shell/app.md` R113 wants secure event input while the focused
  terminal's program reads a password with echo off, and off as soon as echo is back.
- **Decision:** a session looks at its pty's local modes (`tcgetattr` on the master side,
  which shares the slave's settings): echo off with canonical input on is a password read,
  raw mode (an editor, `less`) is not. It looks after each chunk of output (at most every
  10 ms of a flood) and every 100 ms on the writer thread while the editor watches it (the
  terminal the window with the keyboard shows) or while a password is read, so that echo
  coming back with no output after it is seen; the editor reads a flag and is woken when
  it changes. A program in `edom-ptyd` has its pty there: protocol 4 adds `Secret { on }`
  (tag 76), which the daemon sends an attached client of version 4 after the snapshot and
  whenever the state changes, looking after output and every 100 ms while a client is
  attached. A client falls back to version 3 for an older daemon and then learns nothing
  of password reads (`reads_secret` is unknown, taken as no).
- **Alternatives:** a new request asked every 100 ms (a round trip per poll, and through
  ssh for a host); keeping version 3 and sending the new message anyway (an older client
  refuses an unknown tag and would drop the connection); `ECHO` alone (raw-mode programs
  turn it off too, and would hold secure input on for as long as an editor runs).
- **Tested:** `terminal/tests/session.rs::a_password_read_is_seen_while_echo_is_off_and_not_after`,
  `::raw_mode_is_not_a_password_read`,
  `terminal/tests/ptyd.rs::the_daemon_tells_its_client_when_a_password_is_read`,
  `terminal/src/ptyd/wire.rs::tests::secret_is_a_message_of_version_4_only`.

## TERM-0053 The escape programs are the user's setting, empty by default

- **Date:** 2026-12-03
- **Context:** TERM-0022 built `claude` and `opencode` into the core as the programs whose
  ESC leaves insert state. Codex behaved differently from Claude Code until it was added,
  and the owner: "this should probably be a config level thing and not built into edom".
  Which agents someone runs is their configuration, and the list could only be changed
  from Rust.
- **Decision:** the list is the core setting `terminal-escape-programs` (list of strings,
  `TERMINAL_ESCAPE_PROGRAMS` names it), empty by default; `Editor::set_terminal_escape_programs`
  sets it. An init file names its programs:
  `(setopt terminal-escape-programs '("claude" "codex" "opencode"))`. With it empty every
  full-screen program keeps its ESC, as TERM-0010 had it. The same list still decides
  which bells mark a terminal as waiting.
- **Alternatives:** adding `codex` to the built-in list (each new agent would need a
  release); keeping the defaults and letting a setting extend them (the core would still
  name particular programs).
- **Tested:** `core/tests/terminal.rs::escape_leaves_insert_state_for_claude_code_and_reaches_it_from_normal_state`
  sets the setting from Lisp's name and checks the default is empty.

## TERM-0054 A full-screen program that asks for no cursor shape gets the insert-state bar

- **Date:** 2026-12-11
- **Context:** the owner saw no change of cursor between normal and insert state in the
  terminal running Claude Code. Claude Code runs on the alternate screen and never sends
  DECSCUSR; recorded through libghostty-vt, its cursor is visible and at the caret of its
  input. edom kept a full-screen program's own shape (so vim's shapes show), and the
  library reports the default block for a program that asked for nothing, so insert state
  showed a block, as normal state does.
- **Decision:** the terminal crate reads the program's bytes for cursor-shape requests
  (`shape_request.rs`, safe code beside the glue) and marks the grid's cursor
  `style_asked`; the engine keeps the program's shape only on the alternate screen and only
  when it asked for one (spec/platform/terminals R177). A default request, a full or soft
  reset, and entering or leaving the alternate screen forget the request.
- **Alternatives:** a bar for every program in insert state (vim's normal-mode block would
  become a bar); setting the library's default shape to a bar (the library reports what it
  draws, not whether it was asked; and a block asked for would be indistinguishable
  still); naming programs in a setting, as TERM-0053 does for ESC (a list the owner keeps
  for something the bytes already say).
- **Not done:** a terminal reattached from edom-ptyd starts with no request seen, so a
  program that asked for a shape before the reattach shows the bar until it asks again.

## TERM-0055 RET and a click open the URLs a terminal shows

- **Date:** 2026-12-31
- **Context:** the owner wants to open the URLs Claude Code prints: `RET` on one in normal
  state, or a click. `g x` followed hyperlinks a program made (OSC 8) and nothing else; a
  URL that is only text did nothing.
- **Decision:** one lookup, `Editor::terminal_url_at`, gives the link at a position: the
  OSC 8 hyperlink, else the URL in the text (spec/platform/terminals R179). `RET` in normal
  state (`terminal-ret`), a click and `g x` (`terminal-follow-link`) use it and open through
  the same code: the address in full in the echo area, a question first when a hyperlink's
  text names another host. `RET` and clicks open `http` and `https` only. `g x` still asks
  about a `file:` hyperlink, as it did; it now refuses every other
  scheme itself. Before, `browse-url`'s reading of typed words was applied to a program's
  link, so a `mailto:` one became a page of the host or a web search.
- **Clicks:** a plain click opens, and Command-click is the same click. edom never sent
  mouse buttons to a terminal's program (R37), so mouse reporting, which Claude Code may turn
  on, takes nothing away here. The link opens when the button comes up and only if the
  pointer stayed on the character, so a drag from a URL still selects. The cost: a click can
  no longer put point inside a URL and stay in the terminal (evil's motions do), and a click
  that brings edom's window or another of its windows to the front opens a URL it lands on.
  Should buttons be sent to programs one day, a click on a URL has to stay edom's.
- **Wrapped URLs:** the terminal's own wraps are marked, on the screen and now for the lines
  kept of the scrollback, and are certain. A program that wraps by itself leaves only rows.
  Those are joined when they look as a word broken for being too long does: full to one
  right edge near the terminal's, continued at one indent, and wider together than a row. The
  last is what tells it from a URL that merely ends near the edge, since such programs move a
  word that fits to the next row whole. What remains can be wrong once in a while: a URL that
  ends exactly where a row would, followed by a plain word on the next row that is longer than
  what stands before the URL on its own, takes that word in; a URL in a box or a table
  is not joined past the box's border. The address said when it opens shows either.
- **Cost:** nothing scans the grid. A lookup reads the rows around one position, at `RET`, at
  a press, and as the pointer moves over a terminal, for the hand; there it does not look up
  hyperlinks in the scrollback, which takes the lock of the terminal's reader.
- **Also:** clicks and drags in a terminal were placed as in a buffer of text, from the
  buffer's first line and with the font's unrounded advance; they are now placed by the
  grid's cells and the lines the view shows.
- **Alternatives:** Command-click only, as other terminals do (they give the plain click to
  the program, edom does not; the owner asked for a click); opening at the press (a drag from
  a URL could not select); URLs underlined all the time (every changed row scanned as it is
  drawn); never joining rows a program broke (Claude Code's long URLs would open cut short).
- **Tested:** `core/tests/terminal_links.rs`; `engine/tests/terminal_live.rs`, the tests with
  `click` and `drag` in their names.
