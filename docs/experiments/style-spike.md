# Experiment: CSS styling and box layout for the tree (Stylo, Blitz, Taffy)

**Date:** 2026-11-14. **Code:** `experiments/style-spike/` (standalone Cargo project, own
`flake.nix`). **Raw output:** `experiments/style-spike/results/*.txt`. **Images:**
`experiments/style-spike/out/` (four are committed; the probes write the rest).
**Decision this informs:** 0010.

## Question

What is the right way to give edom's tree CSS styling and box layout, so that interpreted
HTML-like content (divs, CSS), Emacs-like text buffers of any size, and things in between (a
document with headings, paragraphs, an inline image and an editable code block) are all the same
kind of thing in one tree? Three options were on the table:

1. **Stylo embedded directly** on a node type edom owns, with Taffy for layout.
2. **`blitz-dom` as a library** (its DOM, style resolution and layout), as edom's tree or as a
   mirror of it.
3. **Taffy plus a small hand-written style subset**, no Stylo.

The real risk is the buffer: can a 100,000-line buffer be "one document element with one rope
leaf" (decision 0010) and still cost well under 1 ms per keystroke?

## Answer in brief

- **All three options work.** Each renders the same HTML + CSS document (nested divs, a flex row,
  padding, border, background, a heading, a paragraph with a link and a bold span) offscreen with
  vello, and the three agree on every box to a tenth of a pixel, because all three end in Taffy
  and Parley.
- **The buffer question has one answer, and it does not depend on the option.** Text fed through
  an engine's inline layout does not scale: under Blitz a keystroke in a 100,000-line `<pre>`
  costs 1.7 s, 13 ms even at 1,000 lines, and from 10,000 lines the frame cannot be rendered at
  all. A **virtualised leaf** (the engine sees one box; edom lays out and draws the lines in
  view with its own parley layouts, as `shell/src/text.rs` does today) costs **60 to 110 us per
  keystroke** at 100,000 lines under every option (250 to 330 us if the leaf is painted through
  Blitz's widget interface), of which the style and layout engine accounts for 0 to 15 us.
- **Option 2 is the most complete and the least ours.** Blitz rendered the document on the first
  try and has hit testing, selection, scrolling, forms and an incremental pipeline. But its DOM
  holds text as `String`, allocates its own node ids, is a beta with exact-pinned crates, and
  fixes the versions of parley and Stylo that everything else in the process must use. The
  released crates are on parley 0.12 and vello 0.11; the workspace is on 0.13 and 0.12.
- **Option 1 is feasible and smaller than expected.** Stylo's 98 required trait methods fit in
  about 1,000 lines on an arena we own, with Stylo's per-node state in a side table so `core`
  needs no Stylo types. It restyles one element after a one-element change. It needs `unsafe` in
  one place, python at build time, and it leaves box construction, inline layout and painting to
  us.
- **Option 3 is 3 crates and 350 lines**, and is not CSS: no cascade beyond specificity, no
  invalidation, every feature by hand.
- **Recommendation: not Stylo yet, and not blitz-dom.** Build the object model on a node type
  edom owns, with Taffy boxes, the virtualised text leaf, and style behind a narrow interface
  whose first implementation is the hand-written subset (kept a strict subset of CSS). Put Stylo
  behind that interface, as in option 1, when edom first has to interpret CSS it did not write.
  Keep Blitz as the reference implementation and take `stylo_taffy` from it then. Details,
  types, migration and risks are under "Recommendation".

## Environment

| | |
|---|---|
| Machine | Apple M1 Pro, 8 cores (6 performance, 2 efficiency), 16 GiB |
| OS | macOS 27.0.1 (26A434), Darwin 27.0.0 arm64 |
| Rust | rustc 1.99.1, cargo 1.99.0 (root flake's dev shell), stable, no nightly features |
| GPU | Apple M1 Pro (Metal) through wgpu 30.0.2 |
| Crates | blitz-dom / blitz-html / blitz-paint / blitz-traits / stylo_taffy 0.3.0-beta.4, stylo 0.22.0, selectors 0.41, taffy 0.15.1, parley 0.12.0, vello 0.11.0, anyrender 0.14.0, anyrender_vello 0.15.0, html5ever 0.40, ropey 1 |

**Load caveat.** Other edom work was building on the machine throughout. The 1-minute load
average was between 9 and 31 on 8 cores during the recorded runs (each results file starts and
ends with `uptime`). Timings are medians (p50) over 2,000 keystrokes unless stated; the
minimum is given where it helps. p90 is in the raw output and should not be read as a property
of the code.

## Method

`experiments/style-spike/` builds a library and three binaries.

- **`leaf`** (library): the virtualised text leaf. A `ropey` rope plus sorted style spans
  (colour, background, bold) over character ranges. `LeafPainter` keeps one parley layout per
  line, keyed by a hash of the line's text and the spans on it, and draws the lines in view. It
  also maps a point to a character offset and an offset to a caret rectangle. It can paint
  through `anyrender::PaintScene` (so into a Blitz widget) or straight into a `vello::Scene`
  reusing an encoded scene fragment per line, which is what `shell/src/text.rs` does today.
- **`gpu`** (library): offscreen rendering to RGBA and PNG, the approach of `shell/src/gpu.rs`
  copied and cut down, against vello 0.11.
- **`blitz_demo`** (option 2): `blitz-html` parses the document, `blitz-dom` resolves it,
  `blitz-paint` paints into our `vello::Scene` through `anyrender_vello::VelloScenePainter`.
- **`mini_demo hand|stylo`** (options 3 and 1): `mini::dom` is an arena of element and text
  nodes with `u32` ids that we allocate (the stand-in for edom's tree), filled by html5ever.
  `mini::boxes` builds a box tree from per-node resolved style, lays it out with Taffy (parley
  measures inline content), paints into vello and hit-tests. `mini::hand_css` (option 3) and
  `mini::stylo_glue` (option 1) each produce the per-node resolved style; everything after that
  is shared.
- **`buffer_bench`**: the buffer-as-document measurements. The buffer is 100,000 generated
  lines of code-like ASCII (6.3 MB), with 18 styled spans near the middle, viewed at the middle
  in a 1000 x 1042 window (64 lines of 16 px in view). A keystroke inserts one character into a
  line in view; 40 keys go to a line, then the next line, so the line being reshaped stays
  ordinary. Cases:
  - **A, naive:** the text is DOM text in a `<pre>` with `<span>`s, through Blitz.
  - **B, virtualised leaf under Blitz:** the document is a flex column of a `<canvas>` that fills
    the window and an 18 px mode line. The leaf is attached to the canvas as a Blitz custom
    widget. Painted two ways: by the widget (Blitz asks it for an `anyrender::Scene`), and by
    edom over the engine's output (the widget draws nothing; after `paint_scene` edom appends
    its cached per-line fragments at the box Blitz laid out).
  - **C, in between:** heading, paragraph with an inline image and a link, a bordered block
    containing a 40-line leaf whose CSS height edom keeps equal to lines x line height, and a
    paragraph after. A character keystroke and a newline keystroke in the block.
  - **D, baseline:** the same leaf with no document at all.

"Per keystroke" means: edit the rope, run the engine's resolve (restyle and relayout whatever is
dirty), and rebuild the whole `vello::Scene`. GPU work is not included; it is the same under
every option (a one-off frame took 1 to 3 ms in vello's submit and 4 to 6 ms to GPU completion
plus readback, at this window size and under this load).

## Results

### The demo document

`out/blitz-demo.png`, `out/option1-stylo.png`, `out/option3-hand.png`. Release build.

| | Option 2: Blitz | Option 1: Stylo on our arena | Option 3: hand CSS |
|---|---:|---:|---:|
| Parse HTML into the tree | 174 ms (see note) | 0.2 ms | 0.8 ms |
| Parse stylesheets | (in the above) | 3.3 ms | 0.35 ms |
| First style | (below) | 0.63 ms, 18 elements | 0.07 ms, 19 elements |
| First layout (shapes all text, loads fonts) | 10.7 ms with style | 9.0 ms | 10.4 ms |
| Paint to vello scene | 0.45 ms | 0.10 ms | 0.18 ms |
| Mutation (new heading text, `font-size: 40px` on it): restyle | 0.07 ms with layout | 0.10 ms, **1 element restyled** | 0.03 ms, all 19 restyled |
| The same: layout | (in the above, incremental) | 0.18 ms, whole box tree rebuilt | 0.18 ms, whole box tree rebuilt |
| Box of `#card2` (x, y, w, h) | 225.0, 117.5, 350.0, 79.0 | 225.0, 117.5, 350.0, 79.0 | 225.0, 117.5, 350.0, 79.0 |
| `#card2` y after the mutation | 169.5 | 169.5 | 169.5 |
| Hit test at the link's centre | link node, inline root + byte 29 | link node, text node + byte 29 | link node, text node + byte 29 |

- Note on 174 ms: constructing a Blitz `BaseDocument` builds a parley `FontContext` with system
  font discovery and parses the 964-line default stylesheet. It is a one-time cost per document
  (a shared `FontContext` can be passed in `DocumentConfig`), not a parsing cost.
- The three pictures differ in two visible ways, both gaps in `mini::boxes`, not in the style
  engines: it does not propagate the body background to the canvas, and it draws borders as one
  stroke.

### The buffer as a document

**A. Naive: text through the engine's inline layout (Blitz).** `results/buffer_naive.txt`.

| Lines | First resolve | First paint (scene) | Keystroke: resolve p50 | Keystroke: paint p50 | **Keystroke total p50** | Renders |
|---:|---:|---:|---:|---:|---:|---|
| 1,000 | 20 ms | 2.9 ms | 10.9 ms | 2.4 ms | **13.4 ms** | yes |
| 10,000 | 191 ms | 26 ms | 158 ms | 26 ms | **187 ms** | no |
| 100,000 | 1,529 ms | 328 ms | 1,372 ms | 353 ms | **1,699 ms** | no |

- The cost is linear in the size of the buffer, for a one-character edit. A change to a text
  node damages its inline root, and the inline root's whole parley layout is rebuilt.
- `blitz-paint` emits every line of the `<pre>` into the scene, in view or not. From 10,000 lines
  vello cannot render the scene: `wgpu error: Validation Error ... In Device::create_bind_group:
  Buffer binding 1 range 201326592 exceeds max_*_buffer_binding_size limit 134217728`.
- Blitz text nodes are `String`. `DocumentMutator::set_node_text` takes the whole new string;
  there is no splice, and no rope.
- The `<pre>` box is 1,700,000 px tall at 100,000 lines. Taffy's coordinates are `f32`, which
  resolves 0.125 px at that height and only 1 to 2 px at ten times it. A buffer cannot be laid
  out at its full height in general, whoever does the line layout.

**B. Virtualised leaf, one box, 100,000 lines.** `results/buffer_leaf.txt`,
`results/mini_hand.txt`, `results/mini_stylo.txt`, `results/buffer_direct.txt`. The probes write `out/leaf-under-blitz.png` and
`out/leaf-overlay-after-keys.png` (not committed).

Initial cost under Blitz: build rope, spans and painter 111 ms; first resolve 1.9 ms; first
paint 1.4 ms (64 lines shaped).

Per keystroke, p50 (min) in microseconds. "Engine" is restyle + relayout; "paint" is rebuilding
the whole scene including the leaf's 64 lines, one of which is reshaped.

| Case | Engine | Paint | **Total** |
|---|---:|---:|---:|
| D. No document, glyph runs encoded again each frame | 0 | 174 (142) | **174** (142) |
| D. No document, cached per-line fragments (today's method) | 0 | 72 (57) | **72** (58) |
| Option 2, widget paint: character | 0.7 | 245 (209) | **246** (211) |
| Option 2, widget paint: character + mode line text changes | 11.4 | 312 (267) | **325** (280) |
| Option 2, overlay paint: character | 0.7 | 86 (76) | **87** (77) |
| Option 2, overlay paint: character + mode line text changes | 10.9 | 97 (87) | **108** (98) |
| Option 2, overlay paint: scroll by one line | (in total) | (in total) | **53** (51) |
| Option 2, engine alone, leaf drawing nothing | (in total) | (in total) | **3.1** (2.8) |
| Option 1 (Stylo): character | 0 | 62 (53) | **63** (54) |
| Option 1 (Stylo): character + mode line text changes | 1.5 style + 11.1 layout | 74 (62) | **86** (73) |
| Option 3 (hand CSS): character | 0 | 60 (52) | **60** (53) |
| Option 3 (hand CSS): character + mode line text changes | 1.4 style + 12.2 layout | 81 (63) | **94** (74) |

- **A keystroke that changes nothing the engine knows about costs the engine nothing.** Under
  Blitz `resolve()` with nothing dirty is 0.7 us. Under options 1 and 3 the keystroke path does
  not call the engine at all.
- **When the engine does have work (the mode line's text), it is 11 to 14 us** for this tree,
  under every option. Blitz does it incrementally. Options 1 and 3 rebuild the spike's whole
  (three-box) box tree and still land in the same place.
- **The paint path decides the rest.** Through Blitz's widget API the leaf returns an
  `anyrender::Scene`, a list of commands that Blitz clones and replays into the real scene, so
  every glyph run in view is encoded again on every frame: 245 us. Appending cached per-line
  vello fragments is 60 to 90 us. Today's renderer reports scene build at 26 to 136 us
  (`docs/design/measurements.md`), so this is the same order as today, with styled spans.
- All of it is far inside 1 ms. The frame budget goes to vello's submit (about 0.8 ms in
  `docs/design/measurements.md`), which no option changes.
- Hit testing round-trips under every option: the engine maps the point to the leaf's node and a
  point in its box, the leaf maps that to a character offset; the caret rectangle for that
  offset plus the box origin is the point we started from (asserted in the binaries).
- Debug builds: the same keystroke under Blitz was 3.3 ms, nearly all of it parley and vello
  encoding in the leaf's own paint.

**C. In between: heading + paragraph + editable block + paragraph (Blitz).**
`results/buffer_between.txt`, `out/between.png`.

| Keystroke in the block | Engine p50 | Paint p50 | **Total p50** (min) |
|---|---:|---:|---:|
| Character, widget paint | 0.9 us | 203 us | **204 us** (159) |
| Character, overlay paint | 0.9 us | 82 us | **84 us** (66) |
| Newline (block grows by a line), overlay paint | 15 us | 272 us | **301 us** (80) |

- A newline changes the leaf's CSS height (`set_style_property(node, "height", ...)`). Blitz
  restyles that one element and relayouts; the paragraph after the block moved by exactly one
  line height per key (asserted).
- The newline case's paint grows during the run because the block does: it ends at 240 lines and
  the spike's leaf draws all of them. A leaf laid out in flow must clip itself to the viewport;
  the widget API passes it a size, not a visible rectangle.

### How each option handles the things edom needs

| | Option 2: blitz-dom | Option 1: Stylo direct | Option 3: hand subset |
|---|---|---|---|
| Incremental restyle | Stylo's. The mutator sets restyle hints, takes snapshots and marks ancestors dirty for us. | Stylo's, but we keep its inputs: hints, the dirty-descendants bit, and for class, id, attribute and state changes a snapshot of the old values. The spike does this for the `style` attribute only. | None. Every change restyles the whole tree (18 to 31 us for 19 elements; linear in elements x rules). |
| Incremental layout | Yes: damage bits propagate, Taffy caches per node, anonymous boxes rebuilt per damaged subtree. | Ours to build. The spike rebuilds the box tree. The production shape is Taffy's tree traits implemented on our boxes with a cache per node. | The same as option 1. |
| Node ids | Blitz allocates them: `u64` = slot index + version, from a slotmap. Stable while the node lives; a reused slot gets a new version. Not choosable. `remove_node` detaches without dropping, so undo can put the same node back; `remove_and_drop_node` frees it. As a mirror, an id map both ways. | Ours. Stylo sees them as `OpaqueNode(id)`. | Ours. |
| Point to node + text offset | `doc.hit(x, y)` gives node and local point; `find_text_position` gives inline root and byte offset. For a leaf, the local point goes to the leaf. | `mini::boxes::hit`: box walk, then parley `Cursor::from_point`, then the run table maps the byte to a DOM text node. Ours to write and keep. | The same code as option 1. |
| Node + offset to rectangle | `get_client_bounding_rect`, `inline_fragment_rects`, `node_client_rects`; text selection ranges exist. For a leaf, box origin + the leaf's caret rectangle. | `rect_of`, `inline_rects` in the spike. | The same code as option 1. |
| Mutation API that a transaction log can wrap | `DocumentMutator`: create, insert, remove, reparent, set and clear attribute, set text, set style property. It does not return inverses and there is no log or observer, so a wrapper must read the old value before each call. `Node` fields are `pub` and `get_node_mut` exists, so the API can be bypassed. | The tree is ours, so mutation is `core`'s transaction path; the style side is told what changed. | The same as option 1. |
| Text storage | `String` per text node. | Ours (rope). | Ours (rope). |

### Dependency weight

Counts are packages in the build graph for this platform (normal and build dependencies), from
`cargo metadata`. "New" is relative to today's workspace, which has 173. CPU seconds are the sum
of unit times in `cargo build --timings` reports for the units that are new, on this machine
under load.

| | Packages in closure | New package names | New (name, version) | Debug CPU-s | Release CPU-s |
|---|---:|---:|---:|---:|---:|
| Option 3: taffy | 11 | 3 | 3 | 5 | 7 |
| Option 3 + html5ever (only to parse HTML) | 37 | 21 | 21 | 17 | 23 |
| Option 1: stylo + stylo_taffy + taffy | 137 | 81 | 92 | 118 | 204 |
| Option 1 + html5ever | 143 | 87 | 98 | 122 | 211 |
| Option 2: blitz-dom + blitz-paint + anyrender_vello | 248 | 104 | 128 | 199 | 504 |
| Option 2 + blitz-html | 252 | 108 | 132 | 203 | 522 |

- **Wall time.** The first debug build of the spike's dependencies (Blitz, Stylo and everything
  under them, 226 compiled units) took 64 s + 12 s. The release build took 155 s for the
  dependencies, with the load average going from 8 to 43 as it ran. The shared target directory
  already held some of the workspace's dependencies, so these are not from-empty figures. The
  largest single units: stylo 40 s debug and 103 s release, blitz-dom 9 s and 51 s.
- **Disk.** The shared `target/debug` grew from 4.5 GB to 6.6 GB over the first debug build and
  `target/release` from 0.94 GB to 2.4 GB over the release build of the dependencies. Another
  agent was building into the same directory, so these are upper bounds. `libstyle` (Stylo)
  alone is 213 MB as a debug rlib and 163 MB as a release rlib; `libblitz_dom` 188 MB and 87 MB.
- **Binary size** (release, `debug = 1`): `blitz_demo` 28.7 MB, `mini_demo` (Stylo, no Blitz
  painter in use but linked) 25.3 MB. `edom-shell` today is 14.0 MB.
- **Build requirements.** Stable Rust is enough (built on 1.99.1; blitz 0.3.0-beta.4 declares
  `rust-version = 1.91`, stylo is edition 2024). **Stylo's `build.rs` runs `python3`** (or
  `$PYTHON3`) to generate the property code and panics without it. The root dev shell has no
  python; these builds found `/opt/homebrew/bin/python3`. `experiments/style-spike/flake.nix`
  adds a Nix python3 and sets `PYTHON3`; it evaluates and provides Python 3.14.10, but Stylo was
  not rebuilt under it. Adopting Stylo means adding python3 to the root flake.
- **Stylo declares `links = "servo_style_crate"`.** Cargo allows one package per `links` key in
  a build, so a process can contain exactly one version of Stylo. That is harmless now and a
  constraint later: an in-process Servo brings its own Stylo, and anything else in the binary
  that uses Stylo (our glue, or Blitz) has to be on that exact version.

### Licences

| Dependency | Licence |
|---|---|
| stylo, stylo_traits, stylo_dom, stylo_atoms, stylo_static_prefs, stylo_derive, selectors, cssparser, cssparser-macros, app_units, to_shmem, to_shmem_derive, uluru, dtoa-short | MPL-2.0 |
| stylo_taffy (from the Blitz repository) | MIT OR Apache-2.0 OR MPL-2.0 |
| blitz-dom, blitz-html, blitz-paint, blitz-traits, anyrender, anyrender_vello | MIT OR Apache-2.0 |
| taffy | MIT |
| parley, vello, html5ever, markup5ever | Apache-2.0 OR MIT |
| icu_* (pulled in by Stylo and Blitz; the workspace already has some through parley) | Unicode-3.0 |

MPL-2.0 is a file-level copyleft. What it means for a project whose own licence is undecided, as
I read the licence and Mozilla's FAQ (this is not legal advice):

- edom's own files can be under any licence. Only the MPL files, and files containing code
  copied from them, stay under the MPL, and their source must be available to whoever receives
  the binary. Linking statically is fine (FAQ Q11).
- If edom is GPL-3.0-or-later: MPL-2.0 code can be combined with GPL code and the combination
  distributed under the GPL, as a "Larger Work" under section 3.3 (FAQ Q14). GPL 2.0 and later,
  LGPL 2.1 and later and AGPL 3.0 and later are the licence's "Secondary Licenses". The one
  exception is code marked "Incompatible With Secondary Licenses" (Exhibit B); no file in stylo
  0.22.0 carries that notice (checked with grep; the files carry the standard MPL-2.0 header).
- If edom is MIT or Apache: also fine, with the MPL files remaining MPL.
- `mini::stylo_glue` is ported from blitz-dom's `stylo.rs`, which is MIT OR Apache-2.0, not MPL.
  Glue we write against Stylo's public traits is our own file.

So Stylo's licence does not constrain the decision in 0002 either way.

### Version compatibility with the workspace

| | Workspace today | blitz 0.3.0-beta.4 (released 2026-10-16) | blitz `main` (2026-11-14) |
|---|---|---|---|
| parley | 0.13.0 (released 2026-11-12) | 0.12 | 0.13 |
| vello | 0.12.0 (released 2026-11-11) | 0.11, through anyrender_vello 0.15 | git revision of anyrender |
| wgpu | 30 | 30 | 30 |
| peniko / kurbo | 0.6.1 / 0.13.1 | 0.6 / 0.13.1 | 0.6 / 0.13.1 |
| skrifa | 0.49 | 0.44 | 0.49 |
| stylo | none | 0.22 | 0.24 |
| taffy | none | 0.15 | git revision of a DioxusLabs fork |

- **Option 2 today means two copies of the text stack or a downgrade.** Depending on the
  released Blitz crates from the workspace as it is would link parley 0.12 beside 0.13, and with
  it second versions of parley_data, parley_emoji, parley_engine, fontique, harfrust, skrifa and
  read-fonts, plus a second vello (with vello_encoding and vello_shaders) if `anyrender_vello`
  is used. `weights.py` lists 24 packages that would be present in two versions. The second
  vello is avoidable (`anyrender::PaintScene` is a small trait we could implement for vello
  0.12; peniko and kurbo already match). The second parley is not: Blitz's `FontContext` and
  layouts are parley types, and two parleys means two font collections. The alternative is to
  move the workspace back to parley 0.12 and vello 0.11 until Blitz's next release.
- Blitz `main` is already on parley 0.13 and stylo 0.24, so the mismatch is a matter of weeks.
  But it recurs with every Linebender release, and under option 2 the answer to "which parley is
  edom on" is always "the one the last Blitz release pinned".
- **Options 1 and 3 have no such coupling.** Stylo and Taffy do not depend on parley, vello or
  wgpu. Stylo 0.22 does bring second versions of nine icu crates, rustc-hash and synstructure
  beside the ones the workspace has through parley 0.13 (data and build-time cost, no API
  contact); option 3 duplicates nothing. The spike used parley 0.12 and vello 0.11 throughout
  only so that one build served all three options. The leaf and `mini::boxes` use the same parley and vello calls as
  `shell/src/text.rs` (`ranged_builder`, `break_all_lines`, `draw_glyphs`); the one difference
  met was `Run::font_metrics` for `Run::metrics`.

### Maturity and API stability

What I looked at: the crates.io version lists and dependency lists (API, 2026-11-14), the
READMEs of `DioxusLabs/blitz` and `servo/stylo` on GitHub, Blitz's `main` `Cargo.toml` and its
`packages/parley_code_editor`, and the source of the released crates in the cargo registry.

- **Blitz.** The README says: "Blitz is currently in a beta state", "usable for making apps if
  you are an early adopter", "there are also still many bugs and missing features", and that the
  aim is HTML and CSS rendering, not all of a browser. Six prereleases of 0.3.0 between
  2026-06-15 and 2026-10-16 (alpha.5, alpha.6, beta.1 to beta.4). The crates pin each other
  exactly (`=0.3.0-beta.4`), so they move as a set. No stability policy is stated. 134 open
  issues and 4.5k stars on the day. The API used here (`BaseDocument`, `DocumentMutator`,
  `resolve`, `paint_scene`, `hit`, `get_client_bounding_rect`, `Widget`) is about fifteen calls;
  that is the surface a wrapper would have to track.
- **Blitz's own answer to code editing** is the same design as the virtualised leaf. On
  2026-11-05 its repository gained `parley_code_editor`, "a code editing control built on
  floem-editor-core, Parley and AnyRender": a rope, per-line layouts with a cache
  (`MAX_CACHED_LINES`), painted through any `PaintScene`, outside the DOM. It is unpublished.
- **Stylo.** `servo/stylo` is Servo's downstream copy of the engine in mozilla-central. Its
  README: "Releases are made every time this repository rebases its changes on top of the latest
  version of upstream Stylo", and the crates are "largely implementation details of Stylo". Six
  releases from 0.19 (2026-07-03) to 0.24 (2026-11-11), each a new minor version, so each
  potentially breaking. No statement about embedding outside Servo. In practice Blitz is the
  proof that it can be tracked: one file of glue (`stylo.rs`, 1,518 lines) follows it. The engine
  itself is the most mature part of anything here: it is Firefox's.
- **Taffy.** 0.15.1, MIT, 20 million downloads on crates.io. Four minor versions (0.12 to 0.15)
  since July 2026, so it is not frozen either, but the surface we use is small: build a tree
  of styles, compute, read layouts, with one measure callback for text.

### What does not come with each option

| | Option 2: Blitz | Option 1: Stylo + Taffy | Option 3: Taffy + hand subset |
|---|---|---|---|
| CSS parsing, selectors, cascade, inheritance, units, `calc`, variables, media queries | yes (Stylo) | yes (Stylo) | a subset by hand |
| User-agent stylesheet | yes (`default.css`, 964 lines) | no; the spike borrows Blitz's | a dozen rules by hand |
| HTML parsing | blitz-html (html5ever) | html5ever + a tree sink we write | the same |
| Box construction, anonymous boxes, inline layout, lists, tables, floats, replaced elements | yes (about 7,500 lines in `layout/`) | **ours.** The spike's `mini::boxes` is 700 lines: blocks, flex, one inline formatting context per block, no floats, tables, inline-block or positioning | the same |
| Painting: borders per side, radii, gradients, shadows, clipping, transforms, opacity | yes (blitz-paint, about 3,200 lines) | **ours.** The spike paints backgrounds, uniform borders, text, underlines | the same |
| Scrolling of the viewport and of overflow containers | yes | no | no |
| Forms and text inputs | basic; inputs use parley's `PlainEditor` on a `String` | no | no |
| Text editing of buffers, undo, keymaps, commands | no | no | no |
| Selection across nodes | yes (document-level text selection) | no | no |
| Accessibility | an AccessKit tree for DOM nodes; a custom widget's own tree is a TODO in the trait | no | no |
| Networking, images | `NetProvider` trait and image decoding; `blitz-net` is a separate crate | no | no |
| JavaScript | no | no | no |

Under every option edom still owns: the tree and its transaction log, text leaves and their
editing, keymaps and focus, cursor and selection as editor state, window-level scrolling, IME,
the accessibility bridge, capabilities, and anything a page script would do (Servo, later).

## What worked

- Blitz (option 2) rendered the document on the first run, and mutation, incremental resolve,
  hit testing and node rectangles all behaved as documented.
- Raw Stylo (option 1) on our own arena: 98 required methods across seven traits (`TDocument` 4,
  `NodeInfo` 2, `TNode` 13, `TShadowRoot` 3, `TElement` 47, `selectors::Element` 26,
  `DomTraversal` 3), a device with a font metrics provider, a stylist, a traversal driver, and
  a conversion from `ComputedValues` to what the painter needs. It compiled on the second
  attempt, ran after the two panics described below were fixed, and produced the same boxes as
  Blitz.
- Stylo's state in a side table indexed by node id. The arena (`mini::dom`) has no Stylo types,
  which is the property `core` needs.
- `stylo_taffy` used on its own, without blitz-dom, to turn computed values into Taffy styles.
- One box/layout/paint pipeline under two style engines. `mini_demo hand` and `mini_demo stylo`
  differ only in which function fills `Styles`.
- The virtualised leaf under all three options, with styled spans, hit testing both ways, a
  keystroke, a newline that grows the box, and scrolling.
- A Blitz custom widget as the leaf's box, and painting the leaf over Blitz's output instead.

## What did not work

- **Text through Blitz's inline layout at buffer scale** (case A): linear-time keystrokes and a
  scene vello cannot render from 10,000 lines (the wgpu validation error above).
- **Taffy features are not additive with `stylo_taffy`.** A direct `taffy = "0.15"` dependency
  turns on taffy's default `float_layout` feature, which adds fields to `taffy::Style`, and
  `stylo_taffy` without its `floats` feature then fails to compile: `error[E0063]: missing
  fields 'clear' and 'float' in initializer of 'taffy::Style<_>'` at
  `stylo_taffy-0.3.0-beta.4/src/convert.rs:966`. Enabling `floats` on blitz-dom and stylo_taffy
  fixes it. Any crate in the graph that enables taffy's defaults triggers this.
- **A two-word element handle.** The first handle for Stylo was a `(context, node id)` pair. It
  compiles and then panics at the first traversal: `assertion 'left == right' failed, left:
  4120, right: 3864` in `stylo-0.22.0/sharing/mod.rs:602`. `StyleSharingCache::new` asserts that
  its cache entries have the size they would have with a one-word element. So the handle must be
  one word. Blitz gets that by keeping a raw pointer to the tree in every node. The spike builds
  a table of `(context, id)` links for each traversal and uses a reference into it, which is
  safe but O(nodes) per restyle. A production version needs a pointer-sized handle that can
  reach the tree: a node address plus a back-pointer (Blitz's way), or an id plus a
  thread-local context.
- **`thread_state::initialize` followed by `enter`** panics (`assertion failed:
  !current_state.intersects(additional_flags)`, `thread_state.rs:75`). Only `enter` and `exit`
  around the traversal are wanted.
- **A Blitz custom widget only takes effect on replaced elements.** `set_custom_widget` on a
  `<div>` is accepted and ignored; layout consults the widget only under
  `is_replaced_element` (`img`, `svg`, `canvas`, `video`, `embed`, `iframe`). The leaf has to be
  a `<canvas>`.
- **`TaffyTree` and `stylo_taffy` disagree on the style type** (`Style<String>` against
  `Style<Atom>`). The spike copies the non-grid fields across. The production answer is Taffy's
  low-level tree traits with `stylo_taffy::TaffyStyloStyle`, which is what Blitz does.
- **Not attempted:** scale factors other than 1 for the widget path; class, id and state
  invalidation through Stylo snapshots; pseudo-elements; animations; a from-empty build time
  (the target directory is shared); Stylo 0.24 and parley 0.13 (the spike stayed on the
  versions the released Blitz crates use).
- **`unsafe`:** only in `src/mini/stylo_glue.rs`. Stylo mutates an element's style data through
  a shared handle during the traversal, so the side table holds it in an `UnsafeCell` and is
  declared `Sync` (three `unsafe impl`s, sound while the traversal runs on one thread), and
  Stylo declares five of the trait methods we implement `unsafe fn` (`ensure_data`,
  `clear_data`, `set_dirty_descendants`, `unset_dirty_descendants`, `set_handled_snapshot`),
  which the impl must repeat. The workspace forbids
  `unsafe_code`, so the crate that holds the glue would need an exception.

## Recommendation

**Not Stylo yet, and do not adopt blitz-dom. Build the object model on edom's own node type
with Taffy boxes and virtualised text leaves, with style behind a narrow interface. Start with
the hand-written CSS subset. Embed Stylo directly (option 1) behind that interface when edom
first needs to interpret CSS it did not write.**

Why, from the evidence above:

1. **The only part with a latency budget is settled by the leaf design, and the leaf is ours
   under every option.** The style engine's share of a keystroke is 0 to 15 us whichever engine
   it is. Nothing about editor latency argues for one option over another.
2. **Text must not be DOM text.** Blitz's node type cannot hold a rope, and its inline layout is
   whole-root. Blitz's authors built their own code editor outside the DOM for the same reason.
   So "one tree" cannot mean "Blitz's tree": edom's tree has rope leaves with spans, authority
   levels, roles and a transaction log, none of which blitz-dom has. Blitz could only ever be a
   mirror for rendering, which is a second fully materialised tree plus an id map.
3. **Blitz would decide edom's versions.** It is a beta with exact pins. It fixes parley (the
   library the leaf is built on) and Stylo (of which a process can hold exactly one version)
   for everything else in the binary. The workspace is already one release ahead of the
   released Blitz on parley and vello.
4. **The style engine is a replaceable part; the spike replaced it.** The same box, layout and
   paint code ran under the hand subset and under Stylo and produced identical geometry. So
   starting with the subset is not a dead end, as long as the subset stays valid CSS so that
   every sheet written for it means the same under Stylo.
5. **Stylo's costs are real and nothing needs them yet.** 92 more packages, the largest
   compile unit in the build, python in the toolchain, an `unsafe` exception, a new minor
   version every month, and glue that has to follow it. What it buys is CSS that other people
   wrote. Until edom loads such CSS (themes and user sheets beyond the subset, package UIs,
   HTML documents), the subset does the job in 350 lines and three crates.
6. **What we give up by not using Blitz is its layout and paint code**, which is the bulk of
   the work under options 1 and 3 and which the spike only sketches. Blitz is MIT OR Apache-2.0
   and is the reference to port from. Real web pages are Servo's job in a later phase, so the
   target is edom's own documents and UI, not the web.

When to revisit: if rendering arbitrary HTML documents well (tables, floats, forms) becomes a
goal before Servo arrives, use blitz-dom as a mirror for those subtrees. The spike shows that
shape working (case C) at 84 to 300 us per keystroke with an edom leaf inside it.

### edom's node type

```rust
// core: no style, layout or text-shaping types.
pub type NodeId = u64;                 // allocated by the tree, never reused (as today)

pub enum Authority { Owned, Mirrored, Bridged }

pub struct Node {
    id: NodeId,
    parent: Option<NodeId>,
    children: Vec<NodeId>,
    authority: Authority,
    kind: NodeKind,
}

pub enum NodeKind {
    Root,
    Element(ElementData),
    Text(TextLeaf),                    // today's Buffer
}

pub struct ElementData {
    name: Name,                        // interned: document, div, h1, window, modeline, ...
    attrs: Vec<(Name, Value)>,         // id, class, style and anything else
}

pub struct TextLeaf {
    rope: Rope,
    props: Props,                      // spans by property name, as today; style-bearing
                                       // properties are inline style on ranges, not nodes
    rev: u64,
}

pub struct Position { node: NodeId, offset: usize }   // offset in characters, as protocol 0003
```

```rust
// engine (the rendering crate that decision 0009 splits out of shell).
pub struct Resolved { /* display, taffy style, colours, border, font, line height */ }

/// The seam between the tree and whichever style engine is in use.
pub trait Styler {
    /// Told about each committed transaction, so it can keep hints and snapshots.
    fn changed(&mut self, tree: &Tree, change: &TreeChange);
    /// Restyle what is dirty. Returns the nodes whose resolved style changed.
    fn resolve(&mut self, tree: &Tree) -> &[NodeId];
    fn style(&self, node: NodeId) -> Option<&Resolved>;
}
// First implementation: the built-in sheet and the hand subset (mini::hand_css).
// Second, in its own crate: Stylo with a side table by NodeId (mini::stylo_glue).

struct LeafView {                      // per (window, text leaf): edom's, not the engine's
    first_line: usize,
    lines: LineCache,                  // parley layout + vello fragment per line, as today
}
```

- A buffer is a `document` element with one `Text` child. Its box fills its window; scrolling
  inside it is view state, so the box never has the buffer's full height.
- A text property such as `face` on a span resolves through the style sheet to the small inline
  set the leaf can apply to a range (colour, background, weight, slant, underline). Properties
  that would change geometry between lines stay out of spans.
- Roles are derived from `name` and `attrs` and are what keymaps dispatch on (decision 0010).

### Migration from today's `Tree` and `Buffer`

- **`core`.** `NodeKind::Container` becomes `Element(ElementData)`; `Node` gains `authority`.
  `Buffer` stays as the text leaf; `point` moves out of it into cursor state as a `Position`.
  `Change` gains tree edits (`InsertNode`, `RemoveNode`, `SetAttr`) so they are transactions in
  the one log; a removed node is kept by the undo record, so undo restores the same id. Nothing
  in `core` depends on Taffy, parley or Stylo.
- **Renderer.** `view.rs`'s line renderer becomes the leaf painter confined to a box. The mode
  line, minibuffer and echo area become element nodes styled by a built-in sheet. A box tree on
  Taffy sits between the tree and the scene. The engine's API gains `hit(x, y) -> Position` and
  rectangles for a `Position` range, for the cursor, selection and mouse.
- **Lisp protocol (v2).** A buffer id is the text leaf's node id, so `insert`, `delete`,
  `set-prop`, `buffer-substring` and `char-after` keep their meaning. `point` and `set-point`
  become positions `(node offset)` where a caller wants to cross nodes. New ops: `insert-node`,
  `remove-node`, `set-attr`. New queries: children, attributes, and the text projection of a
  subtree. Hooks carry node ids. No style or layout types cross the wire.

### First steps

1. **`core`: element nodes and tree edits as transactions.** No rendering change. Tests: insert
   and remove a subtree, undo and redo restore the same ids; the existing buffer tests pass
   unchanged.
2. **Engine: the box tree and the leaf.** Taffy boxes built from the tree with the built-in
   sheet (port `mini::boxes` and `mini::hand_css`, move the leaf painter from the spike onto
   `shell/src/text.rs`'s cache); the window's chrome as element nodes; `hit` and rectangle
   queries. Acceptance: the existing render tests and the bench's scene-build figure do not
   regress.
3. **Positions as `(node, offset)`** through `Session`, the cursor and the protocol, with a
   second text leaf on screen (a split window or the minibuffer as a real leaf) as the test.

Stylo goes in after that, as a separate crate implementing `Styler`, when one of these happens:
a sheet needs a selector or value the subset lacks and the second such request arrives; edom
loads CSS from outside (themes, packages, HTML); or mirrored content needs restyling by us.

### Main risks

- **The hand subset creeps.** Each addition is cheap and the sum is a bad CSS engine. Hold the
  line stated above and keep the subset valid CSS.
- **Box construction, inline layout and painting are ours** under this plan, and that is where
  the work is. Rich documents (lists, tables, images in text, bidi, `white-space` modes) will
  each need code that Blitz already has. Mitigation: port from Blitz rather than invent, and
  scope to edom's documents.
- **Stylo, when it comes:** monthly breaking releases, no embedding API promise, the one-word
  handle and `unsafe`, python at build time, and the one-version-per-process rule colliding with
  an in-process Servo. Mitigation: the glue is one file behind `Styler`, and option 1 lets us
  choose the Stylo version, which option 2 would not.
- **`f32` layout coordinates** cap what can be laid out at full height. Window-sized leaves
  avoid it; a leaf in flow (the code block in a document) is fine until it is hundreds of
  thousands of lines, and must clip its drawing to the viewport itself.
- **Leaf and box model meeting points** that the spike did not exercise: soft wrapping inside a
  leaf (line heights then depend on width, so the leaf needs a height index), a leaf whose width
  depends on its content, selection that runs from DOM text into a leaf, and scale factors.
- **Two ways to get z-order wrong** if Blitz is ever used as a mirror: the widget path is slow
  (every glyph run encoded again per frame) and the overlay path paints the leaf above
  everything in the document.

## How to reproduce

From the repository root, in the root dev shell (which must be able to find `python3`; or use
`nix develop ./experiments/style-spike`, which provides one):

```sh
export CARGO_TARGET_DIR=/path/to/a/target/dir     # several GB; see "Dependency weight"
nix develop -c experiments/style-spike/run.sh      # release build, all probes, into results/
SKIP_NAIVE=1 nix develop -c experiments/style-spike/run.sh   # without the slow naive case
```

Single probes, after `cargo build --release --manifest-path experiments/style-spike/Cargo.toml`:

```sh
$CARGO_TARGET_DIR/release/blitz_demo                  # option 2, out/blitz-demo*.png
$CARGO_TARGET_DIR/release/mini_demo stylo             # option 1, out/option1-stylo*.png
$CARGO_TARGET_DIR/release/mini_demo hand              # option 3, out/option3-hand*.png
$CARGO_TARGET_DIR/release/buffer_bench leaf           # B  [--lines N] [--keys N]
$CARGO_TARGET_DIR/release/buffer_bench between        # C
$CARGO_TARGET_DIR/release/buffer_bench direct         # D
$CARGO_TARGET_DIR/release/buffer_bench naive          # A; RENDER_NAIVE=1 shows the wgpu panic
```

Dependency counts and per-crate build times come from `cargo metadata` and
`cargo build --timings`; the script that tabulates them is `experiments/style-spike/weights.py`.
