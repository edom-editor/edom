# Performance: where the time goes and how to measure it

Numbers are in `design/measurements.md`; the decisions behind the caches are EN-0010 to EN-0016 in
`design/decisions/engine.md`. This page says what a frame and a start cost, what to watch, and
which command measures what.

## The budget

The target is keystroke-to-pixel p99 under 8 ms, one 120 Hz refresh. The gate (`just bench`)
judges keystroke-to-GPU-done: everything up to the submission below, then the GPU drawing the
frame (bench F-11). It is still a lower bound: compositing and scan-out are not in it. On the
M1 Pro, with the GPU free, a keystroke in a buffer of code spends about:

| part | cost | where |
|---|---:|---|
| the key: keymap, command, transaction | 0.005 to 0.03 ms | `Editor::handle_key` |
| the pump: Lisp messages, background results, spell checking | 0.001 to 0.25 ms | `Session::pump`, `Editor::poll_background` |
| the scene: chrome tree, styles, boxes, layout, text leaves | 0.05 to 0.8 ms | `View::build` |
| the submission: vello encoding and resolve, wgpu | 0.3 to 1.5 ms | `Gpu::submit_offscreen`, `render_to_surface` |
| the GPU drawing the frame | 1.3 to 1.7 ms at the median (measurements, 2026-11-20) | vello's compute passes over the damage (EN-0022), the glyph atlas's pass (EN-0021) |

Everything up to the submission is on the thread that handles input. Lisp never is: its
commands run in the Racket process within the invoke budget (4 ms), then in the
background.

What scales with what:

- **Buffer size** costs nothing per key: lines are shaped when shown and cached by text
  (`text.rs`), wrapping counts rows lazily (EN-0008), highlighting queries the lines shown
  (EN-0011).
- **Windows** cost their visible lines each frame: their rows are encoded again, and a
  highlighted line has a run per colour change (EN-0012). A window's text goes to the
  glyph atlas (EN-0021) unless something of the interface is drawn over it (a popup), when
  vello draws it as paths. Eight windows of Rust were about 2.4 ms of CPU a frame before
  the atlas.
- **Glyphs on screen** cost GPU time once: a glyph is drawn into the atlas the first time
  it shows and is a quad after (at most 512 new ones a frame); a glyph larger than an
  atlas slot (1,024 px, EN-0024) is drawn by vello. vello draws again only what changed
  (EN-0022), but still resolves and bins the whole scene for a small damage.
- **Fonts and themes** (decisions 0032, 0033): a line with italic or bold spans
  (comments and keywords with italic constructs) is shaped twice when it changes, once
  plain for carets and once in its faces; a theme's stylesheet, shadows and cursor glow
  cost nothing measurable. JuliaMono over Menlo and the italics together are about 0.25
  ms of CPU a frame typing in one of eight windows (docs/design/measurements.md, 2026-11-17).
- **Line numbers** (EN-0018) cost a cached glyph fragment per row shown; their labels are
  shaped once and kept with the shaped lines, so typing shapes none and a move in relative
  mode at most the current line's label. A line scrolled sideways under the numbers is
  clipped with one layer, only while it is scrolled. Nothing measurable on a loaded
  machine (design/measurements.md, 2026-11-17); `PERF_LINE_NUMBERS=t` (or `relative`, `visual`)
  runs `perf_bench` with them.
- **Background work** (syntax, spell checking, language servers, helia, pickers) runs on
  threads; its results are applied in `poll_background`. What it may not do there: free a
  large tree (EN-0015), scan every visible line again for one changed (EN-0013), walk a
  whole document for a mode line (EN-0014).

## Startup

From `main` to the first frame, warm, with Lisp: about 290 ms (measurements.md). In order:

1. The Racket runtime is spawned (1 ms) and loads its init files in its own process:
   190 to 200 ms, the critical path.
2. Meanwhile the renderer is made: fonts (fontique's system collection) 85 to 110 ms,
   the GPU device and vello's shaders 25 ms, Stylo 1 ms (EN-0010).
3. The handshake: the init files' commands and bindings are served into the editor.
4. The shell's setup (trust file, spell checker, helia path, the edit server), the event
   loop (25 to 30 ms), the window (45 to 50 ms), the surface, the web host (2 ms: views
   are made when pages are shown), session restore (1 to 2 ms for 20 files), the first
   frame (10 to 15 ms).

Off the path: cookie jars and the Keychain (a thread, and never in scripted runs), web
extension discovery (a thread), the blocker's rule lists (a thread), the helia entry
prefetch (a thread), language servers (when a file is opened in a trusted directory).

## Idle

An idle window uses no CPU: the event loop waits for an event or the engine's next
deadline (`Engine::next_deadline`: the which-key panel, a glide, a mode line clock), and
nothing polls. `sample <pid>` of an idle edom shows every thread blocked. A deadline that
fires while nothing changes is a bug; `measure_idle_cpu` catches the steady cases.

## How to measure

All of these are release builds. Note the load average (`uptime`) next to every number:
other builds on the machine inflate the tails and the GPU times.

| command | what | window |
|---|---|---|
| `just bench-all` | everything below that opens no window | no |
| `cargo run --release --manifest-path ~/edom-packages/dist/Cargo.toml --example perf_bench [case ...]` (the owner's distribution's example since decision 0182, so that its cases run with his packages) | key, CPU and GPU per key in everyday cases: `plain`, `large`, `rust`, `prose`, `splits4`, `splits8`, `which-key`, `picker`, `idle`; `session` for memory under `/usr/bin/time -l` | no |
| `PERF_DETAIL=1 ... perf_bench` | the same, with the key, the pump, the scene and the submission apart | no |
| `cargo run --release -p petra --example startup_bench` | Lisp ready, the renderer made, the first frames, headless | no |
| `just measure-startup` | startup phases in the window (`EDOM_TRACE_STARTUP=1`), idle CPU, session restore | yes, not activated |
| `just bench` | the keystroke bench with Lisp in the loop (the MTS verdict) | no |
| `scroll_bench`, `wrap_bench`, `terminal_bench`, `syntax_keys` (petra examples) | trackpad scrolling, wrapping, the terminal grid, highlighting | no |
| `just measure-web` | key latency while pages load, the mirror's cost | yes (WebKit) |
| `EDOM_TRACE_STALLS=8 edom-shell` | each turn of the event loop that held the main thread 8 ms or more | yes |

To find where time goes in a case, run it long and sample it:

```
./target/release/examples/perf_bench rust --keys 5000 &
sample $! 10 1 -file rust.txt
```

`sample` writes a call tree per thread; the main thread's is the one to read. The engine
also counts what each frame did (`Renderer::take_stats`: elements restyled, boxes built,
lines shaped), which the tests assert.

## Caches and what invalidates them

Each cache below has tests for its invalidation; a stale cache shows wrong text or colours,
so a change to one comes with a test.

| cache | key | dropped |
|---|---|---|
| shaped lines (`text.rs`) | the zoom (a buffer's text scale, six kept), the line's text | font, weight, line spacing, size or scale changed; past the number kept, the lines the last frame did not use |
| a line in colours (`LineLayout::styled`) | the spans' colours and italic/bold, the default colour | other spans; a line with italic or bold spans is shaped once more in those faces for it (decision 0032) |
| highlights (`Syntax::highlight_lines`) | the tree's generation, a range of lines | any edit or new tree (the generation); served for lines inside or next to the range (EN-0011) |
| breadcrumbs (`Syntax::crumbs`) | the generation, the byte | any edit or new tree, any move |
| spell words of a line (`LineWords`) | the line's text, how it is checked, its highlight spans | never stale (the key is the whole input); cleared at 4,096 lines (EN-0013) |
| spell underlines drawn (`SpellState::shown`) | the buffer's revision, the lines shown, the word being typed | any change of those, an answer from the checker |
| rows of wrapped lines (`WrapCache`) | the width; per line, its length | an edit recounts its lines; a new width (EN-0008) |
