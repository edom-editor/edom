# Rendering

The frame pipeline of `petra` (`engine/`): how editor state becomes a frame on a window
surface or in CPU pixels, what is drawn where, how long lines and several displays are
handled, and the latency gate the renderer is judged by.

## 1. Scope

In scope:

- The frame pipeline: when a frame is due (the fingerprint and the redraw flag), the scene
  build (`View::build`), the glyph atlas pass (`TextPass`), vello's layer and its damage,
  the terminal grid pass's place in the order, GPU error scopes, the oversized-scene guard,
  presenting to a surface and reading back offscreen.
- Where each part of the window is drawn: the windows' text, cursors, selections, ranges
  with faces (backgrounds, underlines), the column of line numbers, mode lines, the echo
  line, a prompt's candidates, the popup at point, the which-key panel.
- Long lines, in windows that wrap and that do not.
- Display scale: one renderer drawing frames (OS windows) on displays of different scales.
- The performance gate: the interval measured, the statistic, the target.

Not in scope (each has or will have its own specification):

- What the mode line says, faces, themes and their contrast rules: `spec/engine/faces-themes.md`.
- Syntax highlighting and its budgets: `spec/engine/syntax.md`. Here only the place of
  `Editor::update_syntax` in a frame is stated.
- The shell's event loop, panics guard and degraded mode (SHELL-0001, SHELL-0002):
  `spec/shell/app.md` (the safety states once: `spec/shell/app#R89`). Here only the engine's side
  (errors returned) is stated.
- Web pages, their mirror and web surfaces: `spec/web/browser.md`; PDF views: `spec/web/pdf.md`.
- Terminal grids' contents and their pass's internals (TERM-0015 and after).
- Key handling, commands, scrolling commands and the core's window sizes.
- Pages drawn by the built-in renderer (`document.rs`, `html.css`), beyond their place in
  the frame.

## 2. Terms

- **Frame (OS):** one of the editor's frames (`edom_core::FrameId`, WIN-0018), shown in one
  OS window. The **focused frame** is `Editor::focused_frame()`.
- **Frame (drawn):** one picture of one OS frame, drawn to a surface or into a `Frame`
  (`width * height` pixels of `0x00RRGGBB`, row-major from the top-left, no row padding).
- **Physical pixel:** a pixel of the drawn frame. All lengths below are physical pixels
  unless said otherwise.
- **Scale:** the display's scale factor (2.0 on Retina), as `Engine::resize` was last given
  it, sanitised (R40).
- **Metrics:** of the text grid at the current font size, scale and zoom: `cell_w` (the
  advance of `M`), `line_h` (distance between baselines, whole pixels), `baseline` (from a
  row's top, whole pixels).
- **Fingerprint:** a 64-bit hash of what the renderer reads from the editor for one frame
  (`fingerprint_frame` in `engine/src/engine.rs`).
- **Scene:** the vello scene a frame encodes (`vello::Scene`).
- **Glyph batch:** the glyphs and rectangles a text leaf sends to the glyph atlas pass
  instead of the scene (`GlyphBatch`).
- **Layer:** a texture per window surface (and one for the offscreen target) holding what
  vello last drew for that target (EN-0022).
- **Paint region:** a part of the scene with a key (`RegionKey`), the rectangle it can draw
  in, and a hash of the encoding it produced (`PaintRegion`).
- **Damage:** what of the layer a frame has vello draw again: nothing, a rectangle, or all.
- **Long line:** a buffer line of more than `LONG_LINE` = 4,096 characters (from
  `line_start` to `line_end`, the line break excluded).
- **Leaf:** a `view` element's box, drawn by `leaf.rs` rather than by the box tree.
- **Fit:** the number of whole text rows between the top padding and the echo line:
  `floor((echo_top - text_top) / line_h)` where `echo_top = height - min(line_h + pad, height)`
  and `text_top = min(pad, echo_top)`.
- **pad:** `round(4 * scale)`. **gap:** `max(round(scale), 1)`.

## 3. Interface

Rust API of `petra` (re-exported from `engine/src/lib.rs`); the shell is its one windowed
front end.

| Item | Contract |
|---|---|
| `Engine::resize(width, height, scale)` | The drawing area in physical pixels and the scale. Sets the redraw flag when the size or the sanitised scale changed (R2). |
| `Engine::needs_redraw() -> bool` | R1. |
| `Engine::frames_to_redraw() -> Vec<FrameId>` | Every OS frame whose last drawing is out of date: the current one by R1, a parked one when its redraw flag is set or its fingerprint changed. |
| `Engine::use_frame(frame)` | Later renders, clicks and `needs_redraw` are about `frame`; each frame keeps its own view (R41). |
| `Engine::render_to_surface(&mut WindowSurface) -> Result<Option<Drawn>, RenderError>` | R6, R31 to R34. `Ok(None)`: nothing shown (zero size, occluded, minimised, acquire timed out). Returns once the frame is handed to the window system. |
| `Engine::render_to_frame(&mut Frame) -> Result<Drawn, RenderError>` | Offscreen render, waits for the GPU, reads back; `frame` takes the engine's size. |
| `Engine::submit_offscreen() -> Result<Drawn, RenderError>` | The frame up to submission, without waiting (benches). `Engine::wait_for_gpu` then waits. |
| `Engine::render_editor_to_surface(&Editor, &mut WindowSurface) -> Result<bool, _>` | Draws another editor (the shell's notice in degraded mode); reads and changes nothing of the session. |
| `Engine::set_present_mode(surface, PresentMode)` | `Immediate` (default) or `Vsync` (FIFO) from the next frame. |
| `Engine::next_deadline() -> Option<Instant>`, `Engine::tick(now) -> bool` | R5. |
| `Engine::set_has_keyboard(on, now)`, `Engine::cursor_lit() -> bool`, `Renderer::set_cursor_lit(bool)` | The blinking cursor, R90. |
| `blink-cursor-mode` (global mode, on by default); settings `blink-cursor-interval` (number, seconds, 0.5), `blink-cursor-delay` (number, seconds, 0.5), `blink-cursor-blinks` (int, 10) | R90; anyone who may set a core setting. |
| `Renderer::try_new() -> Result<Renderer, RenderError>` | `NoAdapter` when no GPU can run vello. `Renderer::new` panics instead. |
| `Renderer::take_stats() -> FrameStats` | Work done since last taken: elements restyled, boxes built, lines shaped, layout passes, terminal and glyph atlas counts (`GlyphStats`: `glyphs`, `rects`, `rasterised`, `fallback`, `grown`, `resets`, `evicted`). |
| `Renderer::last_timings() -> RenderTimings` | `scene`, `lines_shaped`, `submit`, `gpu`, `readback`, `acquire`, `present`; `cpu() = scene + submit`. |
| `Renderer::last_damage() -> Option<(x, y, w, h)>` | `None`: vello drew nothing; the whole frame's size for a full draw. |
| `Renderer::set_glyph_atlas(bool)`, `Renderer::set_damage(bool)` | Switch the atlas pass and damage off, to compare (both on by default). |
| `Renderer::scene_bytes() -> u64` | The estimate R30 uses, of the last scene built. |
| `Renderer::cursor_rect`, `selection_rects`, `echo_rect`, `mode_line`, `popup_rects`, `which_key_rect`, `prompt_rects`, `window_frames` | Where the last frame drew these, in frame pixels. |
| `FrameTiming` (in `Drawn::timing`) | `input_at` (earliest input not yet shown), `render_start`, `render` (CPU), `presented_at`; `input_to_present()`. |

Environment variables (read once, at start):

| Variable | Effect |
|---|---|
| `EDOM_GLYPH_ATLAS=0` | Windows' text drawn by vello (R20 off). Ignored in the view's own unit tests, which always draw with vello. |
| `EDOM_DAMAGE=0` | Every frame drawn whole (R25 off). |

Commands, settings and hooks: none. The settings that change what is drawn (fonts, themes,
`display-line-numbers-*`, `visual-line-mode`, `text-scale-adjust`) belong to their parts.

## 4. Behaviour

### When a frame is drawn

- **R1.** `Engine::needs_redraw()` MUST be true iff the redraw flag is set or the current
  frame's fingerprint differs from the one recorded when its last frame was drawn (or none
  was drawn). The fingerprint covers, for the frame's target: the target and the layout
  revision; per window its id, buffer, selected flag, point, first line, scroll row, wrap
  width, line numbers, the buffer's revision, length in characters and syntax generation,
  its selection and its unfitted mode line text; the workspace row; the popup's generation
  and presence; the minibuffer's buffer revision and point, serial, selection, number of
  matches and results revision; the message; pending keys; keys in progress; the evil
  state; the selection; the theme (by pointer); italic constructs; the font generation;
  the content tree's change sequence; each terminal's generation.
- **R2.** The redraw flag MUST be set by every key (`key_at`), by a size change, by a change
  of the sanitised scale, by the which-key panel showing or hiding, by `tick` when a
  glide or a mode line's clock is due, and by the blinking cursor's lit state changing
  (R90).
- **R3.** After a frame is drawn the engine MUST record its fingerprint and set the redraw
  flag to: the page laid out only in part (`page_incomplete`) or `after_frame` having
  changed the editor (window sizes told, a window's first line moved, point moved into view
  of a scrolled page).
- **R4.** `FrameTiming::input_at` of a frame MUST be the arrival time of the earliest key
  given since the last frame drawn, and `None` when there was none.
- **R5.** `next_deadline()` MUST be the earliest of: the which-key pause's end, the next
  frame of a glide, the mode line's next clock change, the next Lisp timer, the blinking
  cursor's next change (R90); `None` when none exists. `tick(now)` before every deadline MUST do nothing visible and return
  `needs_redraw()`. With nothing due the engine MUST NOT ask to be woken (idle uses no CPU).

### The order of a frame

- **R6.** A frame drawn by `render_to_surface`, `render_to_frame` or `submit_offscreen` MUST
  do, in order: `Editor::update_syntax` with `SYNTAX_BUDGET` (2 ms, editor's monotonic
  clock); the theme and font of the editor's appearance, if changed; the terminals'
  snapshots; the scene build (R7); the GPU work (R31 or R33); the web surfaces' places; the
  terminals' sizes (for `render_to_surface`, only when a frame was shown).
- **R7.** The scene build MUST: reset the scene; bring the chrome element tree in step with
  the editor and restyle what changed, at most twice (again only when the first styles
  changed the metrics); update boxes and lay out; for each window compute its text area,
  zoom, rows and columns and its scroll position; paint the boxes in tree order, the leaves
  through a callback (the windows' text, the minibuffer's input); then paint the popup
  (R50) in the focused frame; then, in the atlas pass's preparation (R21), append to the
  scene whatever the atlas does not draw.
- **R8.** A frame in which nothing the chrome shows changed MUST restyle no element and run
  no layout pass. A keystroke that inserts a character in one window MUST shape exactly the
  line typed in (and, with line numbers, no number label) and rebuild only the boxes whose
  text changed (the mode line's position).
- **R9.** Only the lines in view MUST be read from a buffer and shaped: the cost of a scene
  MUST NOT grow with the buffer's length.
- **R10.** A shaped line MUST be cached by its text, per zoom; the lines and metrics of up
  to 6 other zooms are kept. When more than 4,096 lines are cached, lines not used in the
  current or the previous frame are dropped. A change of font size, scale, family, weight or
  line spacing MUST drop every cached line.
- **R11.** A frame of zero width or zero height MUST build an empty scene, draw nothing and
  not fail; `render_to_surface` returns `Ok(None)` for it, `render_to_frame` returns a frame
  with no pixels.

### Metrics and the window's document

- **R12.** Metrics MUST be measured from `M` at `font_size * scale * zoom` pixels:
  `cell_w = max(advance, 1)`, `line_h = max(ceil(line_height) + round(spacing * scale), 1)`,
  `baseline` = the baseline of a line box exactly `line_h` high, rounded. With no font at
  all: `cell_w = max(0.6 px, 1)`, `line_h = max(ceil(1.25 px) + spacing, 1)`,
  `baseline = round(px)`.
- **R13.** The chrome MUST give the window element the properties `font-size` (font pixels),
  `--line` (`line_h`), `--cell` (`cell_w`), `--pad` (pad), `--half-pad` (`floor(pad / 2)`),
  `--gap` (gap) and `--corner-pad` (`max(title bar inset, pad)`), all in physical pixels.
- **R14.** The window MUST be laid out top to bottom as: the window area (`main`, the
  editor's windows as nested flex splits sized by their shares, a divider `--gap` wide
  between windows side by side); the which-key panel; the minibuffer (its candidates, then
  the echo line). Each window (`pane`) is its text view above its mode line.
- **R15.** The echo line MUST always be `min(line_h + pad, height)` high at the bottom of the
  frame. A window's mode line MUST be `mode_h = round(1.4 * line_h)` high (`MODE_LINE_LINES`)
  and shown iff the room above the echo line is at least `line_h + mode_h`. A prompt's
  candidate rows MUST number `min(wanted, below - 1)`, `below` being the rows of `line_h`
  in that room less `mode_h` when mode lines are shown (the whole room otherwise), where
  `wanted` is the number of matches capped by the candidate-rows setting (one row for a
  picker's note when nothing matches), so at least one text row remains.
- **R16.** The which-key panel MUST take at most `min(floor(fit / 3) - 1, 10)` rows of
  entries (saturating at 0) plus its heading, and MUST be shown only in the focused frame.

### Windows' text

- **R17.** In a window's view, rows MUST be drawn from the scroll position's first line
  (`floor(y / line_h)` with `y mod line_h` pixels of it above the box) for as many rows as
  reach into the box, `whole rows = floor(height / line_h)`. A row cut by the box's top or
  bottom edge MUST be clipped to the box's vertical extent; no clip is used for a row that
  fits.
- **R18.** Colours of a line MUST be composed as: the syntax's highlight spans; over them
  ranges with faces (later ranges over earlier); over those the `face` text property's
  spans; each face's foreground, italic and bold merged as `spec/engine/faces-themes#R62`
  says. A text that a range puts after itself (`TextRange::after`) MUST be
  shown after the range's end and map back to that position for the cursor and clicks.
- **R19.** Per row, the paint order MUST be: backgrounds of ranges with background faces,
  then those of the `face` property's spans; the selection; the text; underlines of ranges with underline faces; the cursor. Underlines
  MUST be 2 px high at `round(row_top + line_h - 2)` (diagnostics `error`, `warning`,
  `info`, `hint`, and `input-pending`); a face with an underline of its own MUST be
  underlined in its colour, a wavy one as the theme's spell underline says: a wave (half waves 2 px long, 1.5 px deep, stroke 1.2 px), a line
  1 px high, or dots 1.5 px every 3 px. An empty range MUST be underlined for one cell.
- **R20.** A window's text MUST go to the glyph batch, not vello's scene, iff the atlas is on,
  the window shows lines (not a page, web view or terminal), no popup is up in the focused
  frame (when the frame drawn is the focused one), and no element outside the window's
  ancestors has a box overlapping the window's visible area by more than 0.5 px each way
  (`drawn_over`). Its backgrounds, selection, solid underlines, bar and block cursor and
  hollow cursor edges MUST then go to the batch as rectangles in paint order; a wavy
  underline and a cursor's glow stay in vello's scene (under the text).
- **R21.** Preparing the batch, each glyph MUST be looked up by (face: font, size in pixels,
  variation coordinates; glyph id; subpixel bin `round(frac(x) * 16)`, a bin of 16 being bin
  0 of the next pixel). A glyph with empty bounds takes no slot and draws nothing. A new
  glyph gets a slot sized from its `glyf` bounds plus 2 px left, top and bottom and 3 px
  right (or, without bounds, from the size and advance), with a 1 px gutter; at most 512 new
  glyphs per frame.
- **R22.** If any glyph of a frame's batch gets no slot because the frame's 512 are spent
  or the atlas is full at its largest, the whole batch MUST be appended to vello's scene in
  order instead, and the slots made MUST still be drawn into the atlas. A glyph over
  1,024 px either way (`MAX_SLOT`) gets no slot and MUST be drawn by vello, appended to the
  scene in order with every rectangle before it in the batch that overlaps its ink box; the
  rest of the batch MUST stay the pass's (EN-0024).
- **R23.** The atlas MUST be 2,048 px wide (at most the device's largest texture), start
  512 px high and double in height up to 8,192 px (at most the device's largest texture).
  A slot MUST go on the lowest shelf whose height is between its height `h` and
  `h + h/4 + 2` with room left, else on a new shelf. When a glyph found no room at the
  largest height, before the next frame the shelves used least lately (below the median age,
  and never one the last frame used) MUST be emptied; if there are none, the whole atlas
  MUST be emptied (`resets`).
- **R24.** Glyphs of colour fonts MUST be drawn from the atlas in their own colours, so a
  selection or cursor rectangle drawn before them does not hide them.

### vello's layer and damage

- **R25.** vello MUST draw into the target's layer, which every frame copies whole into the
  target; the terminal grid pass and then the text pass draw over the copy.
- **R26.** Paint regions MUST be recorded for every box's decoration and content, for every
  row of a window's text drawn (key: window and row from the top; rectangle: the frame's
  width by `row_top - 8` to `row_top + line_h + 8`), for what a window's leaf drew outside
  its rows (rectangle: the frame's width by the window's clip extended 8 px up and down),
  and, when the scene grew after the boxes (popup, vello's glyph fallback), one region for
  it over the whole frame.
- **R27.** The damage of a frame MUST be the union of: the rectangles of regions new this
  frame; old and new rectangles of regions whose rectangle or hash changed; old rectangles
  of regions gone; both rectangles of a key seen twice. It is then widened by 1 px each way,
  its left and top edges moved down to a multiple of 16 px, and clipped to the frame. Empty
  damage MUST draw nothing with vello.
- **R28.** The whole layer MUST be drawn when: it is new; the frame key (OS frame, width,
  height, scale, background colour) differs from the layer's; damage covers more than three
  quarters of the frame's area; any region's rectangle has a non-finite coordinate (and the
  layer's regions are then forgotten); damage is off. A damaged rectangle MUST be drawn by
  rendering the whole scene translated by `(-x, -y)` into a scratch texture of at least the
  damage's size (rounded up to 256 px) and copying it into the layer.
- **R29.** A frame drawn in parts MUST equal the same frame drawn whole within 4 of 255 on
  every channel of every pixel.

### Failure and guards

- **R30.** If the scene's estimated size (4 bytes per word of its path tags/4, path data,
  draw tags, draw data, 6 per transform, 2 per style, plus 1,024 bytes per glyph) exceeds
  half of the device's `max_buffer_size` (R69: of the smaller of it and
  `max_storage_buffer_binding_size`), vello's layer MUST be drawn whole as only its
  background, the layer's regions forgotten, and a line written once per process to stderr
  (the terminal grid pass and the text pass still draw over the layer: their sizes are
  bounded by the cells and glyphs in view, R31, R32):
  `petra: a frame of about {bytes} bytes of scene exceeds the GPU's largest buffer ({max}); drawing its background only`.
- **R31.** vello's render of the layer, the terminal grid pass and the text pass MUST each
  run inside wgpu error scopes for out-of-memory and validation errors; an error caught MUST
  be returned as `RenderError::Gpu` rather than reach the device's uncaptured-error
  handler. An error from vello's layer render MUST make the next frame draw the layer
  whole; one from the grid pass MUST forget the panes' GPU objects, made again on the next
  frame (EN-0024).
- **R32.** If the text pass fails (an error in its scope, or before drawing: the atlas
  higher than `max_texture_dimension_2d`, or its quads, rounded up to a power of two bytes,
  more than `min(max_storage_buffer_binding_size, max_buffer_size)`), the frame MUST return
  the error, the atlas and its GPU objects MUST be forgotten, and the next 600 frames' text
  MUST be drawn by vello.
- **R33.** A frame larger than `max_texture_dimension_2d` in either dimension MUST fail with
  `RenderError::TooLarge`; a surface resize to such a size or to zero MUST be ignored.
- **R34.** Drawing to a surface MUST acquire the drawable after the GPU work is submitted.
  An acquire that times out or finds the window occluded MUST return `Ok(None)`; an outdated
  or lost surface MUST be reconfigured once and acquired again; any other failure returns
  `RenderError::Surface("cannot acquire a frame: ...")`.
- **R35.** Creating a surface that moves the renderer to another GPU device MUST drop the
  terminal grids' and the text pass's GPU objects and the atlas.

### Cursors and selections

- **R36.** The window keys go to (the selected window of the focused frame, with no prompt
  open) MUST show a block cursor, a bar in evil insert state; every other window showing a
  buffer of lines MUST show a hollow cursor at its point. With a prompt open the live
  cursor is in the prompt's input (a bar in insert state, else a block). A frame that is not
  focused shows no live cursor, prompt, which-key panel or popup.
- **R37.** A cursor's left edge MUST be on a whole pixel. A bar is `max(round(2 * scale), 1)`
  wide; a block and a hollow cursor are the character's advance (the cell at a line's end),
  rounded, at least 1; all are `line_h` high. A block MUST redraw the character under it in
  the cursor-text colour, clipped to the block; with the theme's glow on, a blurred rounded
  rectangle in the cursor colour at alpha 0.45, radius `2 * scale`, spread `3 * scale`, is
  drawn under it. A hollow cursor is four edges `min(max(round(scale), 1), width / 2)` thick.
- **R38.** A buffer's selection MUST be drawn in every window showing the buffer, from the
  buffer's anchor to that window's point, one rectangle per row it covers, with edges
  rounded to whole pixels and at least 1 px wide. A selection that runs past a line's end
  MUST also cover one cell for the line break on the line's last row. A block selection
  MUST cover the same buffer columns on every line, including in rows of wrapped lines, and
  MUST draw nothing on a line where it is empty.
- **R39.** In a window that does not wrap, the horizontal offset MUST keep the cursor's
  whole width inside the text area, moving only as far as needed and never below 0; in a
  window that wraps it MUST be 0. In a wrapping window, a cursor on a blank that hangs past
  a row's end MUST be drawn at the row's right edge.
- **R90.** *The blinking cursor.* While `blink-cursor-mode` is on and the front end has
  said it has the keyboard (`set_has_keyboard(true, _)`; an engine starts without it, so
  a headless host never blinks), the live cursor (R36's block or bar, the prompt's, and a
  focused terminal's) MUST be lit or dark as follows, with `from` the latest key, click,
  wheel event or gain of the keyboard, `d` = `blink-cursor-delay`, `i` =
  `blink-cursor-interval` (each a number of seconds, whole or a decimal string, clamped
  to 0.05 to 86,400; not a number: 0.5) and `n` = `blink-cursor-blinks` (`<= 0`: no end):
  lit before `from + d`; after it, spell `k = floor((now - from - d) / i)` is dark for even
  `k` and lit for odd `k`; when `n > 0`, lit for every `k >= 2n - 1`. A dark spell MUST draw
  nothing of the live cursor and MUST still report its place (`cursor_rect`, a terminal
  pane's cursor) as a lit one would; hollow cursors MUST NOT blink. A key, click or wheel
  event MUST light the cursor at once. `next_deadline()` MUST include the start of the
  next spell whose lit state differs from the current one, and none after the last
  change: none once the last lit spell has begun, while the mode is off, or without the
  keyboard. Turning the mode off or losing the keyboard MUST light the cursor by the next
  key, tick or pump.

### Scale and displays

- **R40.** The scale MUST be sanitised to `[0.25, 16]` (non-finite: 1.0) and the font size to
  `[4, 200]` points (non-finite: 14). Lengths of the chrome and text are physical pixels
  computed from them (R12, R13); a page's lengths are CSS pixels scaled when painted.
- **R41.** Each OS frame MUST have its own view (element tree, styles, boxes, text cache,
  scale); the GPU device, the scene, the glyph atlas and the terminal grids are shared, the
  terminal grids with one atlas per scale in use. `Engine::use_frame` with an unknown frame
  MUST make its view from the current one's font settings.
- **R42.** Drawing a frame at another scale than the layer was drawn at MUST draw the layer
  whole (R28); glyphs at different scales MUST take different atlas slots (the face's size
  in pixels differs).
- **R43.** A front end MUST pass each OS window's current scale with its size before
  drawing it; in `shell/`, `ScaleFactorChanged` records the window's new scale and asks for
  a redraw, whose `resize` passes it on.

### Long lines

- **R44.** In a window that does not wrap, a long line MUST be drawn from the columns
  `[max(first - 256, 0), min(first + shown + 256, chars))` only, where
  `first = floor(scroll_x / cell_w)` and `shown = ceil(width / cell_w) + 1`, read from the
  rope, one cell per character, control characters drawn as spaces, in the text colour only
  (no syntax colours, ranges, faces, selection or underlines), with the cursor. Point's
  column, clicks and `rect_at` MUST count one cell per character on it.
- **R45.** In a window that wraps, a long line's rows MUST come from the buffer's kept rows
  (`Buffer::line_rows_shared`, by revision, line and width), and only the rows drawn MUST be
  read from the rope, each drawn by itself in the text colour, control characters as
  spaces, with the cursor; no colours, selection or underlines.
- **R46.** A window on one line of 4 MB MUST draw that line's text at its start, middle and
  end with the cursor in view and a scene under 16 MiB.

### Line numbers

- **R47.** With line numbers on, the column MUST be `LineNumbers::gutter()` = digits + 2 cells
  wide, just left of the text area (so with a centred `visual-fill-column` column, margins,
  numbers and text are centred as a whole), on the text's background; labels are
  right-aligned with a blank each side. Absolute and relative numbers are on a line's first
  row; `visual` numbers every row by its rows from the cursor's row. The current line's
  number uses `line-number-current-line`, the others `line-number`.
- **R48.** While a window with line numbers is scrolled sideways, its text MUST be clipped at
  the text area's left edge so it does not run under the numbers.
- **R49.** With `visual-fill-column`'s column, the margins either side of the gutter and text
  MUST be filled in the theme's margin colour, where it names one, when wider than 0.5 px.

### Popups, which-key, the echo line

- **R50.** The popup of candidates at point MUST be painted after all boxes, in the focused
  frame only, never over a web page or a built-in page: in the selected window showing the
  popup's buffer, anchored at the popup's anchor; at a terminal's cursor; or, for a popup in
  the prompt's buffer, at its anchor in the input, bounded by the frame. It is at most 80
  cells wide, below the anchor's line or above it when only that side has room, inside its
  bounds.
- **R51.** Showing, moving through and hiding the popup MUST restyle nothing and lay out
  nothing.
- **R52.** The echo line MUST show, in order: the prompt and its input (a one-line view, a
  bullet per character for a concealed input, cut at its box with the text shifted so the
  cursor is in view), then the keys of an unfinished command or the first line of the
  message (in brackets after a prompt's input). A frame that is not focused shows no message.
- **R53.** The mode line of a window that is not selected MUST be drawn dimmed (the
  `inactive` class).

### Presenting

- **R54.** Frames MUST be presented `Immediate` by default. In `shell/`, while the trackpad
  scrolls, every surface MUST present `Vsync` until 150 ms after the gesture's last event
  (60 ms after a gesture or its momentum ends), then go back to the configured mode.
- **R55.** A glide to a new first line MUST ease out (cubic) over
  `min(60 ms + 15 ms * lines, 150 ms)`, start at most two boxes of rows short of its target,
  be shown a frame (8.333 ms) into its start, and ask for a frame every 8.333 ms until over.
  A normal or visual line-motion key crossing the visible edge shows the new cursor row
  on the next frame, without a glide.

### The performance gate

- **R56.** The gate (`edom-bench`, MTS criterion 7) MUST time each measured keystroke from
  immediately before the key is given to the session or engine to immediately after the
  frame's GPU work is submitted (keystroke-to-submit: dispatch + pump + scene build +
  submission), then add the time waiting for the GPU to finish that frame
  (keystroke-to-GPU-done). The readback MUST NOT be in any judged total. Each keystroke's
  frame MUST be finished before the next keystroke starts.
- **R57.** A case MUST pass iff it rendered frames and the nearest-rank p99 (rank
  `ceil(n * 99 / 100)`) of keystroke-to-GPU-done is strictly below the target, 8 ms by
  default (`--target-ms`); a case whose GPU wait was not timed is judged by
  keystroke-to-submit; a case below the target that rendered nothing is `Incomplete`; a case
  with no samples fails. Defaults: 10,000 measured keys after 1,000 warm-up keys, frames of
  2,560 x 1,600 pixels, an invoke budget of 4 ms, 8 unmeasured warm-up frames.
- **R58.** Not in the measured interval: the OS's delivery of the key, compositing and
  scan-out, and a frame queued behind another on the GPU. The windowed
  `edom-shell --bench-keys` path measures input arrival to the frame handed to the window
  system (`FrameTiming::input_to_present`).
- **R59.** The gate's engine scenarios (`bench/src/gate.rs`) MUST draw at scale 2.0
  (`gate::SCALE`, a Retina display); the session scenarios' render stage
  (`bench/src/render_stage.rs`) draws at scale 1.0. `docs/design/measurements.md` says so.
- **R60.** `FrameTiming::presented_at` MUST be when the frame was handed to the window
  system; for a frame rendered into a `Frame`, when its pixels had been read back; for a
  frame only submitted offscreen (`submit_offscreen`), when the submission returned.
- **R61.** Text drawn from the atlas MUST match vello's drawing of it within 24 of 255 on
  every channel, with more than 97% of pixels within 2 (`engine/tests/glyph_atlas.rs`'s
  bounds; EN-0021 measured 9 and 98.5%, which is what a regression is judged against).

### The frame's lifecycle after a failure

- **R62.** A render call (`render_to_surface`, `render_to_frame`, `submit_offscreen`) that
  returns `Err` MUST leave the engine as if no frame had been drawn: the fingerprint of the
  last frame shown, the redraw flag and `input_at` unchanged (so `needs_redraw()` stays
  true and the next frame drawn reports the same `input_at`), and `after_frame`, the web
  surfaces' places and the terminals' sizes not run. The engine MUST NOT retry by itself;
  how often a front end tries again is `spec/shell/app.md` (a failing frame retried at frame
  rate with an uncapped log, SHELL-0002).
- **R63.** `render_to_surface` returning `Ok(None)` (zero size, occluded, acquire timed out)
  MUST also leave the fingerprint, the redraw flag and `input_at` unchanged, so the first
  frame shown after the window is visible again is drawn; the web surfaces' places MUST
  still follow the layout made (R6).
- **R64.** After any failure of a frame (an `Err`, a panic caught by the front end, or a
  skipped submission), the next frame MUST draw correct pixels without a restart: every
  cache that the failed frame changed and that describes GPU contents (the layer's regions
  R26, the atlas's slots R21, the panes' GPU objects R31) is either known to match what the
  GPU holds or forgotten. In particular the layer's regions MUST be recorded only together
  with the submission of the draw they describe; a panic between recording damage
  (`Drawn::damage`) and submitting the layer's draw MUST leave them forgotten.

### Every GPU call is guarded and within the device's limits

- **R65.** Every wgpu call the renderer makes that can raise a validation or out-of-memory
  error (texture and buffer creation, copies, render and compute passes, submissions,
  surface configuration, the blit, the readback's map) MUST run inside error scopes for both
  filters, and an error caught MUST be returned as `RenderError::Gpu` (or `Surface` for a
  surface call); none MUST reach the device's uncaptured-error handler, which panics. R31
  is this rule for the three passes (the text pass outside the scopes, ad92f860; the grid
  pass, EN-0024).
- **R66.** Every texture the renderer creates (layers, the damage scratch, the offscreen
  target, the intermediate texture, both atlases) MUST be at most
  `max_texture_dimension_2d` in each dimension, and every buffer (instances, clips, cells,
  the readback buffer) at most `min(max_buffer_size, max_storage_buffer_binding_size)` where
  it is bound as storage, else `max_buffer_size`; each size MUST be checked before the
  object is made, and a size past its limit MUST fail the frame with `RenderError::TooLarge`
  (a frame) or `RenderError::Gpu` (anything else) naming the size and the limit, never
  reach wgpu.
- **R67.** The damage scratch texture MUST be `ceil(w / 256) * 256` by `ceil(h / 256) * 256`
  for the largest damage `w` x `h` seen since it was made, clamped to
  `max_texture_dimension_2d`; it is kept between frames and never larger than the largest
  frame drawn rounded up to 256.
- **R68.** `create_surface` with a size over `max_texture_dimension_2d` either way MUST fail
  with `RenderError::TooLarge`; `render_to_surface` when the engine's size differs from the
  surface's because a resize was refused (R33) MUST fail with `RenderError::TooLarge`
  rather than draw a frame of the old size.
- **R69.** The oversized-scene guard (R30) MUST compare against
  `min(max_buffer_size, max_storage_buffer_binding_size) / 2`; after it fires, the next
  frame MUST be judged afresh (its layer drawn whole, R28), so a scene that fits again is
  drawn normally with no restart.

### Devices: change and loss

- **R70.** When the renderer moves to another device (R35), every GPU object made on the
  old one MUST be dropped before the next frame uses the new one: vello's renderer, the
  offscreen target and its readback buffer, the damage scratch, every window surface's layer
  and intermediate texture, the text pass's objects and atlas, and the terminal grids'
  objects and atlases. No object of one device MUST ever be passed to another.
- **R71.** A lost device (wgpu's device-lost callback, or a `Lost`/`Outdated` that
  reconfiguring does not cure on a surface whose device is lost) MUST fail the frame with
  `RenderError::Gpu("device lost: ...")`; the next frame MUST request a device again and,
  if one is found, rebuild everything R70 lists; if none is, every render call MUST return
  `RenderError::NoAdapter` until one is. The editor's state MUST NOT be touched by any of
  this.

### The glyph atlas's invariants

- **R72.** A quad MUST name a slot only if the glyph's raster into that slot is submitted
  before or in the same submission as the quad. If anything fails or panics after the
  frame's new glyphs are taken for rasterising and before that submission, every slot
  MUST be forgotten (the atlas cleared) before the next frame uses one (wrong glyphs from a
  failed raster, ad92f860).
- **R73.** Whenever a glyph of a batch is drawn by vello instead of the pass (the frame
  overflowed R22, the pass failed lately R32, the glyph is larger than a slot R22), every
  rectangle painted before it in the batch that overlaps its ink box MUST be drawn by vello
  before it, so that no background, selection or cursor rectangle drawn by the pass covers
  a glyph vello drew (emoji hidden under a selection, ad92f860).
- **R74.** A glyph's slot MUST be drawn only within the slot: a font whose stated `glyf`
  bounds are smaller than its ink yields a clipped glyph, never pixels of a neighbouring
  slot. Slot coordinates MUST fit the atlas: `x + w <= width`, `y + h <= height`, both
  within `u16`.
- **R75.** Font tables the renderer reads itself (`head`, `loca`, `glyf`, a collection's
  offsets, colour tables) MUST be read with every offset and length checked (checked
  arithmetic, ranges within the font's bytes); a table that is short, out of range or
  inconsistent (`end < start`, `units_per_em` 0) MUST yield no bounds (the slot is sized
  from the size and advance, R21) and MUST NOT panic or read outside the font.

### Bounds on what any input makes a frame do

- **R76.** Every text shaped outside a window's lines MUST be at most `LONG_LINE` (4,096)
  characters before it is shaped, or drawn through a window of its columns as R44 draws a
  long line: the echo line's note and message (its first line), a prompt's one-line input,
  each candidate row and popup row, each mode-line segment, each which-key entry. A
  message, a pasted input, a page title or a buffer name of any length MUST give a scene
  whose size does not grow with that length (the class of EN-0020).
- **R77.** What a row of a window's text draws into vello's scene MUST lie within its
  region's rectangle (R26): ink beyond `row_top - 8` or `row_top + line_h + 8` (stacked
  combining marks, a tall glyph from a fallback font) MUST be clipped to it, or the
  rectangle widened to the ink's bounds, so a frame drawn in parts still equals the frame
  drawn whole (R29).
- **R78.** A paint region whose part of the scene has more than 2^22 (4,194,304) elements of
  path data and glyphs MUST NOT be hashed; it MUST be taken as changed every frame (a hash
  never used before). Hashing between marks of another scene (one reset since) MUST clamp
  to the scene's streams and never index past them.
- **R79.** Damage computed from finite rectangles of any magnitude or sign MUST saturate
  to the frame (no overflow, no wrap), and a rectangle wholly outside the frame MUST add no
  damage.
- **R80.** Per frame on the editor thread, the renderer's work MUST be bounded independent
  of buffer size, line length, message length and number of buffers: syntax
  `SYNTAX_BUDGET` (2 ms, R6); lines read and shaped only those in view (R9), each at most
  `LONG_LINE` characters or its column window `shown + 512` (R44) or its rows in view (R45);
  restyling at most two passes (R7); at most 512 new glyphs rasterised (R21); damage hashing
  linear in the scene; the terminal pass's cost bounded by the cells in view.
- **R81.** The shaped-line cache (R10) MUST hold at most `max(4,096, lines used in the
  current and previous frame)` lines per zoom, and at most 6 other zooms' caches MUST be
  kept; so its memory is bounded by `7 * max(4,096, rows in view * 2)` lines of at most
  `LONG_LINE` characters each.
- **R82.** `LONG_LINE` MUST be `edom_core::wrap::LONG_ROWS`, one constant, so the core's
  kept rows (R45) and the engine's long-line drawing begin at the same length.

### Text an attacker chose

- **R83.** In a buffer of lines, the bidirectional controls U+202A to U+202E and U+2066 to
  U+2069 SHOULD be drawn visibly (a glyph or a face marking each), so that what a file
  shows cannot hide the order its characters are in (Trojan Source, CVE-2021-42574). A
  long line's controls are drawn as spaces (R44, R45).

### Seams with other parts (2026-11-21, second pass)

- **R84.** *The long-line bound, everywhere.* A line of more than `LONG_ROWS` (4,096)
  characters (`edom_core::wrap::LONG_ROWS` = `edom_syntax::LONG_LINE` = the engine's
  `LONG_LINE`, R82) is a long line for every part of edom that reads a buffer's line on
  the editor thread to draw, colour, check or measure it. No such part MAY read, copy,
  hash, shape or query a long line whole per frame or per keystroke; each MUST either leave
  it out or read only a window of it bounded independently of its length. This file states
  the bound once; each part's rule is where its own behaviour is stated:

  | Part | What it does with a long line | Rule |
  |---|---|---|
  | Drawing, no wrap | the columns in view +/- 256, text colour only | R44, `spec/core/text#R43` |
  | Drawing, wrap | the kept rows, only those in view | R45, `spec/core/text#R44`, `#R85` |
  | Faces | none drawn on it: no syntax colour, range or `face` property | `spec/engine/faces-themes#R77` |
  | Syntax highlights | never queried, no spans; every caller on the editor thread leaves it out | `spec/engine/syntax#R43`, `#R44` |
  | Chrome texts (message, prompt input, candidates, popup rows, mode-line pieces) | cut to 4,096 characters, or a window around point | R76; `spec/input/minibuffer#R78` |
  | Spell checking (jinx) | its words are not looked for and its text is not copied or hashed | this rule (jinx's file states none) |
  | Pages and PDFs shown as buffers | drawn by the rows above; texts a page gives the chrome are at most 4,096 characters | `spec/web/browser.md` (its texts), this rule |

  A part that is added later and reads lines MUST be added to this table.
- **R85.** *Text from outside, in the chrome.* Every text the chrome draws that edom's own
  code did not write (the echo line's message, a prompt's text, candidates and
  annotations, popup rows, which-key descriptions, mode-line pieces, breadcrumbs, page and
  terminal titles) MUST be drawn with format characters (SEC-0087's set,
  `edom_core::unicode::hides_text`, the bidirectional controls among them) removed and
  control characters other than newline drawn as spaces (newline as `⏎`), so that a file
  name, a message, a label or a title cannot reorder or hide what is around it (the chrome's
  half of R83). Where it is done: mode-line pieces `spec/engine/faces-themes#R80`, `#R79`,
  `#R81`; breadcrumbs `spec/engine/syntax#R46`; prompts `spec/input/minibuffer#R79`; page
  titles `spec/web/browser.md`; the rest here.
- **R86.** *The fingerprint costs no more than a frame's input bounds.* Computing the
  fingerprint (R1) MUST cost time independent of the message's length, the minibuffer's
  candidates and the buffers' lengths: the message MUST be hashed by a revision bumped
  when it is set (or at most its first `LONG_ROWS` characters), not by its whole text. The
  fingerprint is computed on every `needs_redraw` and `frames_to_redraw` call (each
  pointer move in `shell/`, every parked OS frame), so its cost is paid many times between
  frames.
- **R87.** *Every change that changes pixels changes the fingerprint.* Besides R1's list,
  the fingerprint MUST change (or the redraw flag MUST be set) when, in a buffer a window
  of the frame shows: a range is added or removed, or its face or after-text changes
  (`add_range`, `remove_range`, `clear_ranges`, `set_range_face`, `set_range_after`); and
  when the face table changes (a `define-face`, a package enabled or disabled,
  `reload-init`; `spec/engine/faces-themes#R12`). So what arrives with no key (a language
  server's diagnostics, jinx's misspellings, a Lisp timer's `defface`) is drawn at the
  next frame the event loop asks for, not at the next key.
- **R88.** *R72 for the terminal grid pass.* A terminal atlas slot MUST be named by a cell
  only if its glyph's raster is submitted before or with the cell's draw; a failure or
  panic after the frame's pending terminal glyphs are taken and before that submission
  MUST leave every terminal slot forgotten (`Grids::drop_gpu`'s clearing) before the next
  frame uses one.
- **R89.** *Which buffers are reparsed before a frame* is `spec/engine/syntax#R53`: those
  the frame being drawn shows, for a parked OS frame too (R41).

## 5. State and persistence

In memory only; nothing is written to disk.

- Per engine: the size, the redraw flag, the fingerprint of the last frame, `input_at`, the
  which-key timer, the parked OS frames (size, fingerprint, redraw flag).
- Per view (per OS frame): the chrome tree, styles, box and Taffy trees, the text cache
  (R10), per window its leaf (scroll position, glide, wrap anchor, text area, rows), the
  popup's scroll, the paint regions of the last scene.
- Per renderer: the scene, the glyph atlas and its GPU textures and buffers, the terminal
  grids, the offscreen target and its readback buffer, the scratch texture for damage
  (R67), the pass's failed-frames count (R32), the once-per-process flag of R30's line.
- Per window surface: its layer and the regions it was drawn from (`damage::Drawn`).

## 6. Errors

`RenderError` (`engine/src/gpu.rs`), returned by every render call:

| Variant | Message (`Display`) | When |
|---|---|---|
| `NoAdapter` | `no usable GPU adapter` | `Renderer::try_new`/`Engine::new` with no GPU that runs vello's compute shaders. |
| `TooLarge { width, height, max }` | `a {width}x{height} frame exceeds the GPU's maximum texture size of {max}` | R33. |
| `Surface(why)` | `window surface: {why}` | R34; surface creation or configuration. |
| `Gpu(why)` | `GPU error: {why}` | R31, R32; `read_back` with no offscreen frame (`no offscreen frame to read back`); a failed GPU wait. |

`Renderer::new` and `Renderer::render` panic with `petra: cannot create a renderer: ...` and
`petra: offscreen render failed: ...` instead of returning these. The stderr line of R30 is
not an error: the frame succeeds. What the shell does with an error is `spec/shell/app.md`.

## 7. Security

The renderer acts as no principal and checks no grant. Untrusted input reaching it is buffer
text and page content (any file opened, any page mirrored). It is bounded by: R9 (only lines
in view are read), R44 and R45 (a line's cost is bounded by the columns or rows in view),
R30 (an oversized scene draws its background instead of failing every frame), R31 and R32
(GPU errors are returned, not panics), R22 and R23 (glyph slots per frame and atlas size are
bounded). Hashes for damage and the atlas are fast and non-cryptographic: a collision chosen
by a file's author could at worst leave a stale region until the next whole frame; that
risk is accepted (`damage.rs`).

Attackers that reach the renderer (`docs/threat-model.md`), and what bounds each:

| Attacker | Input that reaches rendering | It cannot | Rules |
|---|---|---|---|
| A file in a malicious repository | buffer text: line lengths, line counts, combining marks, colour glyphs, bidi controls | make a frame's scene, CPU time or GPU memory grow with the file; stop frames being drawn; leave stale pixels; show text in an order other than stored without a mark | R9, R44 to R46, R76, R77, R80, R83, R30, R69 |
| Malicious terminal output | cell text and colours, the title | grow the terminal pass past the cells in view; panic the pass | R31, R65, R80; R76 for a title shown in the chrome |
| A web page and its scripts | its title and texts the chrome shows (mode line, messages) | grow a chrome text's scene with its length | R76 (the page's own pixels are WebKit's) |
| A guarded package | messages, faces, ranges, after-texts, which-key labels | do the same through the chrome; make the renderer draw outside its windows | R76, R18, R20 |
| A malicious font file (installed by the user or named by a setting) | `head`, `loca`, `glyf`, colour tables; outline sizes | read outside the font, panic, draw outside a slot, exhaust the atlas | R74, R75, R22 (`MAX_SLOT`), R23 |
| A guarded package or fetched Elisp (second pass) | a message of up to 16 MiB, ranges, `defface` | make every pointer move cost the message's length; leave its changes undrawn until a key; reorder the echo line | R85 to R87 |
| A language server or a file name from a malicious repository (second pass) | diagnostics, completion labels, file names in messages | show stale diagnostics; reorder the echo line or a popup row | R85, R87 |

No attacker input decides a GPU object's size beyond R66's limits; a failed frame is
recovered from without a restart (R62 to R64, R70, R71).

## 8. Performance

| Bound | Measured by |
|---|---|
| Keystroke-to-GPU-done p99 < 8 ms per gate case (R57). Latest (2026-11-20, round 2): the three round-1 failures pass alone at load 9 to 13 (5.35 to 6.51 ms); the full 18-case run FAILS 7 of 18 at load 18 to 30. No quiet-machine verdict. | `edom-bench --keys 1000 --warmup 100 --require-lisp`; `docs/design/measurements.md` |
| A keystroke shapes one line and rebuilds only the boxes it changes (R8). | `engine/src/view.rs::tests::a_keystroke_restyles_nothing_and_lays_out_nothing_outside_what_changed`, `engine/src/view/tests/windows.rs::a_keystroke_in_one_of_four_windows_touches_only_what_it_changes` |
| Scene build does not grow with the buffer (R9). | `engine/src/view/tests/prompt.rs::scene_build_time_does_not_grow_with_the_buffer`, `a_huge_buffer_shapes_only_its_visible_lines` |
| A frame of a 4 MB wrapped line about 1 ms (0.87 to 1.01 ms after the first, load 10). Printed, not asserted. | `engine/tests/long_line.rs::a_wrapped_window_on_one_four_megabyte_line_draws_the_rows_in_view` |
| A keystroke's damage 0.1 to 0.7% of the frame at the median. | `perf_bench` with `PERF_DETAIL=1` (not a test) |
| A frame with nothing changed: vello draws nothing. | `engine/tests/damage.rs::frames_drawn_in_parts_are_the_frames_drawn_whole` |
| A frame drawn again from the atlas rasterises no glyph. | `engine/tests/glyph_atlas.rs::*_looks_as_vello_draws_it` |
| Idle: no CPU with nothing due (R5). | `shell/tests/startup.rs::measure_idle_cpu` via `just measure-startup` (windowed, not in CI) |
| Per-frame editor-thread work independent of input sizes (R80). | in part by R9's and R46's tests; message and prompt-input lengths unmeasured |
| Shaped-line cache memory (R81). | unmeasured |

## 9. Conformance

| Rule | Test |
|---|---|
| R1 | `engine/src/engine.rs::tests::fingerprint_tracks_visible_state`, `fingerprint_tracks_the_workspaces_and_the_windows`, `fingerprint_tracks_evil_state_and_selection`; `engine/src/view/tests/popup.rs::the_popup_changes_the_editors_fingerprint`; `engine/tests/headless_frames.rs::scripted_keys_come_out_as_frames` |
| R2 | `engine/tests/headless_frames.rs::scripted_keys_come_out_as_frames` (keys, resize, scale) |
| R3 | `engine/tests/headless_frames.rs::scroll_requests_are_served_by_the_engine`; `lisp_messages_wake_the_front_end_and_pump_redraws` |
| R4 | `engine/tests/headless_frames.rs::scripted_keys_come_out_as_frames` |
| R5 | `engine/tests/windows.rs::the_which_key_panel_comes_after_the_pause_and_goes_with_the_sequence`; `engine/tests/smooth_scroll.rs::a_scrolling_key_glides_in_frames_the_engine_asks_for`; `engine/src/view/tests/mode_line.rs::only_a_clock_driven_part_asks_for_a_frame`. Idle CPU: unchecked in CI. |
| R6 | unchecked (order) |
| R7 | partly: `engine/src/render.rs::tests::the_popup_is_drawn_over_the_text_with_its_selected_row_highlighted` |
| R8 | `engine/src/view.rs::tests::a_keystroke_restyles_nothing_and_lays_out_nothing_outside_what_changed`, `a_keystroke_shapes_only_the_line_it_changes`, `moving_point_touches_only_the_position_in_the_mode_line`; `engine/src/view/tests/line_numbers.rs::typing_and_moving_shape_only_what_changed` |
| R9 | `engine/src/view.rs::tests::only_visible_lines_are_shaped`; `engine/src/view/tests/prompt.rs::a_huge_buffer_shapes_only_its_visible_lines` |
| R10 | `engine/src/text.rs::tests::a_zoom_has_its_own_metrics_and_lines`; eviction at 4,096: unchecked |
| R11 | `engine/src/render.rs::tests::zero_and_tiny_frames_do_not_panic`, `submit_wait_and_read_back_match_render`; `engine/src/view.rs::tests::zero_and_tiny_frames_do_not_panic` |
| R12 | `engine/src/view.rs::tests::metrics_are_sane_and_scale`; no-font fallback unchecked |
| R13 | unchecked |
| R14 | `engine/src/view/tests/windows.rs::a_split_layout_is_laid_out_from_the_shares_with_a_view_and_a_mode_line_per_window`; `engine/src/view/tests/which_key.rs::the_panel_lists_the_next_keys_in_columns_above_the_minibuffer`; `engine/src/view/tests/prompt.rs::candidates_are_rows_above_the_prompt_line` |
| R15 | `engine/src/view.rs::tests::echo_area_is_the_bottom_strip`, `the_mode_line_is_one_line_above_the_echo_area`, `the_mode_line_gives_way_before_the_last_text_row_does`, `the_mode_line_stays_above_a_prompts_candidates`; `engine/src/view/tests/prompt.rs::a_short_frame_keeps_a_text_row_and_tiny_frames_do_not_panic`, `the_list_shrinks_to_its_matches_and_the_limit_is_only_a_maximum`, `candidates_take_a_share_of_the_text_area_or_a_number_of_rows` |
| R16 | `engine/src/view/tests/which_key.rs::entries_that_do_not_fit_are_on_pages`, `showing_the_panel_does_not_disturb_the_windows`; the exact row formula unchecked |
| R17 | `engine/src/view.rs::tests::many_lines_scroll_vertically_to_keep_the_cursor_visible`; `engine/tests/smooth_scroll.rs::the_trackpad_moves_the_text_by_its_pixels`; edge clips unchecked |
| R18 | `engine/src/leaf.rs::tests::the_face_property_shows_over_the_syntax_colours`, `after_texts_are_shown_after_their_ranges_and_map_back`; `engine/src/render.rs::tests::keywords_are_drawn_in_the_keyword_colour` |
| R19 | `engine/src/leaf.rs::tests::a_face_with_a_wavy_underline_gets_a_wave_in_its_colour`; the order and the other underline geometry unchecked |
| R20 | `engine/tests/glyph_atlas.rs::highlighted_code_in_two_windows_at_scale_two_looks_as_vello_draws_it`, `text_in_faces_at_scale_one_looks_as_vello_draws_it`; `drawn_over` and the popup condition unchecked |
| R21 | `engine/tests/glyph_atlas.rs::*_looks_as_vello_draws_it` (largest channel difference <= 24, > 97% of pixels within 2); the 512-glyph budget unchecked |
| R22 | `engine/src/render.rs::tests::a_full_atlas_has_vello_draw_the_frame_and_is_emptied`; `engine/src/glyphs.rs::tests::a_glyph_too_large_for_a_slot_takes_only_what_is_under_it_to_vello` (which items go to vello) |
| R23 | `engine/src/glyphs.rs::tests::slots_share_shelves_of_about_their_height_and_the_atlas_grows`, `a_full_atlas_says_so_and_is_emptied`, `a_full_atlas_gives_up_the_shelves_drawn_from_least_lately` |
| R24 | `engine/tests/glyph_atlas.rs::a_colour_glyph_shows_over_a_selection` |
| R25 | `engine/src/render.rs::tests::what_the_scene_draws_over_a_terminal_stays_over_it` |
| R26 | `engine/tests/damage.rs::frames_drawn_in_parts_are_the_frames_drawn_whole` (indirectly) |
| R27 | `engine/src/damage.rs::tests::a_changed_region_is_damage_and_a_moved_one_damages_both_places`, `hashes_follow_what_the_scene_encodes` |
| R28 | `engine/src/damage.rs::tests::the_first_frame_is_whole_and_an_unchanged_one_is_nothing`, `a_rectangle_that_is_not_a_number_draws_the_whole_frame`; the three-quarters rule unchecked |
| R29 | `engine/tests/damage.rs::frames_drawn_in_parts_are_the_frames_drawn_whole` |
| R30 | `engine/src/gpu.rs::tests::a_scene_is_counted_by_its_streams_and_glyphs` (the estimate only); the guard itself unchecked |
| R31 | unchecked (needs a GPU fault) |
| R32 | `engine/src/render.rs::tests::after_the_text_pass_fails_vello_draws_the_text` (after `fail()`; the error scope and the limits checks unchecked), `engine/src/glyphs.rs::tests::the_frames_after_a_failure_are_counted_with_or_without_text` (the 600 frames) |
| R33 | `engine/src/render.rs::tests::mismatched_and_oversized_frames_are_handled`, `submit_wait_and_read_back_match_render` |
| R34 | unchecked (needs a window) |
| R35 | unchecked |
| R36 | `engine/src/view.rs::tests::cursor_is_a_block_in_normal_state_and_a_bar_in_insert_state`; `engine/src/render.rs::tests::insert_state_draws_a_bar_and_normal_state_a_block`; `engine/src/render/tests/prompt.rs::the_prompt_cursor_is_a_bar_in_insert_state_and_a_block_in_normal_state`; `engine/tests/frames.rs::a_frame_without_the_keyboard_draws_its_own_workspace_at_its_own_size` |
| R37 | `engine/src/render.rs::tests::cursor_block_is_drawn_where_cursor_rect_says`; `engine/src/view.rs::tests::cursor_on_a_wide_character_is_as_wide_as_it`, `cursor_column_counts_characters_not_bytes`; glow and hollow geometry unchecked |
| R38 | `engine/src/view.rs::tests::selection_is_highlighted_line_by_line`, `a_block_is_highlighted_as_a_rectangle`, `the_active_region_is_highlighted_without_evil`, `selection_highlight_follows_vertical_scrolling`; `engine/src/render.rs::tests::visual_selection_is_highlighted`, `a_window_that_is_not_selected_draws_its_buffers_selection`; `engine/src/view/tests/wrap.rs::selections_are_drawn_on_every_row_they_cover`, `a_block_covers_buffer_columns_wherever_they_are_shown` |
| R39 | `engine/src/view.rs::tests::long_lines_scroll_horizontally_to_keep_the_cursor_visible`; `engine/src/render.rs::tests::non_ascii_and_long_lines_render`; `engine/src/view/tests/wrap.rs::a_long_line_takes_rows_and_the_cursor_follows_them`; the hanging blank unchecked |
| R40 | `engine/src/render.rs::tests::hidpi_draws_larger_glyphs`; the clamps unchecked |
| R41 | `engine/tests/frames.rs::a_frame_without_the_keyboard_draws_its_own_workspace_at_its_own_size`; `engine/tests/terminal_grid.rs::frames_on_displays_of_different_scales_each_draw_the_terminal_crisply` |
| R42 | unchecked |
| R43 | unchecked (windowed) |
| R44 | `engine/tests/long_line.rs::a_window_on_one_four_megabyte_line_draws_it` |
| R45 | `engine/tests/long_line.rs::a_wrapped_window_on_one_four_megabyte_line_draws_the_rows_in_view` |
| R46 | `engine/tests/long_line.rs::a_window_on_one_four_megabyte_line_draws_it` |
| R47 | `engine/src/view/tests/line_numbers.rs::the_column_is_as_wide_as_the_digits_and_the_text_starts_after_it`, `relative_numbers_count_from_the_current_line_which_shows_its_own`, `wrapped_lines_are_numbered_on_their_first_row_and_visual_numbers_every_row`, `with_visual_fill_column_the_numbers_sit_just_left_of_the_text_column`; `engine/src/view/tests/theme.rs::line_numbers_of_every_built_in_theme_read_and_recede` |
| R48 | `engine/src/view/tests/line_numbers.rs::a_long_line_scrolls_sideways_under_the_numbers_not_over_them` |
| R49 | `engine/src/view/tests/wrap.rs::a_centred_column_shifts_the_text_the_cursor_and_the_selections` (the margin colour unchecked) |
| R50 | `engine/src/view/tests/popup.rs::the_popup_is_below_the_anchor_with_its_text_under_it`, `the_popup_goes_above_when_there_is_no_room_below_and_stays_in_the_window`, `the_input_methods_popup_is_at_the_keys_in_a_prompt`, `a_terminals_popup_is_at_its_cursor_with_the_keys_over_the_grid`; the 80-cell cap and "never over a page" unchecked |
| R51 | `engine/src/view/tests/popup.rs::showing_and_moving_through_the_popup_restyles_and_lays_out_nothing` |
| R52 | `engine/src/render.rs::tests::echo_area_shows_the_message`, `echo_area_shows_the_pending_prefix`; `engine/src/view.rs::tests::echo_text_prefers_the_pending_prefix`, `the_list_shows_for_a_moment_after_s_j_or_s_h`; `engine/src/view/tests/prompt.rs::a_message_and_pending_keys_show_after_the_input`, `long_and_multi_line_input_keeps_the_cursor_in_the_frame` |
| R53 | `engine/src/view/tests/windows.rs::the_mode_line_of_a_window_that_is_not_selected_is_dimmed_and_shows_its_buffers_state` |
| R54 | unchecked (windowed) |
| R55 | `engine/src/scroll.rs::tests::a_new_line_from_the_core_glides_there_with_an_ease_out`, `a_glide_interrupted_goes_on_from_where_it_is_shown`, `a_long_jump_glides_only_the_last_two_boxes`, `a_new_line_height_rests_on_the_line`; `engine/tests/smooth_scroll.rs::a_scrolling_key_glides_in_frames_the_engine_asks_for`, `engine/tests/smooth_scroll.rs::line_motion_draws_the_cursor_row_immediately_at_both_edges` |
| R56 | `bench/src/runner.rs::tests::the_headline_excludes_gpu_wait_and_readback`, `a_real_frame_is_submitted_and_completed_for_every_keystroke`; `bench/src/scenarios.rs::tests::the_gpu_wait_enters_the_verdict_and_readback_never_does` |
| R57 | `bench/src/scenarios.rs::tests::the_gpu_wait_enters_the_verdict_and_readback_never_does`, `summarize_splits_by_key_kind_and_applies_the_target`, `without_a_render_stage_the_case_is_incomplete_not_passed`, `an_empty_run_fails_the_verdict`; `bench/src/stats.rs::tests::p99_of_a_thousand_samples_is_the_990th`; `bench/src/cli.rs::tests::defaults`; `bench/tests/smoke.rs::exit_codes` |
| R58 | unchecked (a statement of what is not measured) |
| R59 | unchecked (constants) |
| R60 | unchecked |
| R61 | `engine/tests/glyph_atlas.rs::highlighted_code_in_two_windows_at_scale_two_looks_as_vello_draws_it`, `text_in_faces_at_scale_one_looks_as_vello_draws_it` |

| R62 | unchecked |
| R63 | unchecked (needs a window) |
| R64 | unchecked (needs a panic inside vello's render; the regions are taken out of the layer while it is drawn and put back only after the submission, `Gpu::draw_layer`) |
| R65 | unchecked (needs a GPU fault) |
| R66 | partly: `engine/src/render.rs::tests::mismatched_and_oversized_frames_are_handled` (a frame over the limit); other objects unchecked |
| R67 | `engine/src/gpu.rs::tests::the_damage_scratch_is_rounded_to_256_kept_and_clamped_to_the_device` |
| R68 | unchecked (needs a window) |
| R69 | unchecked |
| R70 | unchecked (needs a second GPU) |
| R71 | `engine/src/render.rs::tests::a_lost_device_fails_a_frame_and_a_later_one_is_drawn_on_another` (offscreen; a window's surface unchecked) |
| R72 | `engine/src/render.rs::tests::after_the_text_pass_fails_vello_draws_the_text` (the error path), `::a_panic_before_the_text_pass_is_submitted_forgets_every_slot` (a panic) |
| R73 | partly: `engine/src/glyphs.rs::tests::a_glyph_too_large_for_a_slot_takes_only_what_is_under_it_to_vello`; `engine/src/render.rs::tests::a_full_atlas_has_vello_draw_the_frame_and_is_emptied` |
| R74 | unchecked |
| R75 | unchecked (no malformed-font fixture) |
| R76 | `engine/src/view.rs::tests::the_chromes_texts_are_cut_at_long_line_characters`, `engine/src/leaf.rs::tests::a_long_prompt_input_shows_at_most_long_line_characters_around_point` |
| R77 | unchecked |
| R78 | unchecked |
| R79 | unchecked |
| R80 | partly: R9's and R46's tests |
| R81 | unchecked |
| R82 | unchecked (a constant) |
| R83 | unchecked |
| R84 | in part by the rules' own tests it cites (R44, R45, R76; `spec/engine/syntax#R43`); jinx by edom-jinx's a_long_lines_words_are_not_looked_for |
| R85 | in part by the cited files' tests; `core/tests/editor.rs::messages_are_cleaned_and_cut` (the core's message); the echo line as drawn by `engine/src/view.rs::tests::the_echo_line_is_cleaned_and_reads_only_what_it_draws`; popup rows and which-key descriptions (cleaned by `clean_chrome`) unchecked |
| R86 | `core/tests/editor.rs::messages_are_cleaned_and_cut` (a message is at most 64 KiB), `engine/src/view.rs::tests::the_echo_line_is_cleaned_and_reads_only_what_it_draws` (`shown_message`, what the fingerprint hashes); the mode lines' cost unchecked |
| R87 | `engine/src/engine.rs::tests::ranges_and_faces_that_change_without_a_key_change_the_fingerprint` |
| R88 | unchecked (needs a panic inside the grid pass's raster) |
| R89 | unchecked (see `spec/engine/syntax#R53`) |
| R90 | `core/src/blink.rs::tests::the_cursor_is_lit_then_blinks_then_stays_lit`, `without_an_end_it_blinks_on`; `engine/tests/blink_cursor.rs::the_cursor_blinks_after_a_pause_and_then_stays_lit`, `a_key_lights_the_cursor_and_starts_the_pause_again`, `blink_cursor_mode_off_keeps_the_cursor_lit`; the terminal's cursor and the clamps unchecked |

Rules no test checks: R6, R13, R31, R34, R35, R42, R43, R54, R58, R59, R60, R62 to R65,
R68 to R70, R74, R75, R77 to R79, R81 to R83, R88, R89; in part R84, R85, R86, R5 (idle), R10 (eviction), R12 (no
font), R16, R17 (edge clips), R19 (order, geometry), R20 (`drawn_over`, popup), R21
(budget), R28 (three quarters), R30 (the guard), R32 (scopes, limits), R37 (glow, hollow),
R39 (hanging blank), R40 (clamps), R49, R50, R66, R71 (a window), R73, R80.

### Tests to tag

None: every test the table cites carries its `spec:` comment.

## 10. Divergences

- **MTS criterion 7 says keystroke-to-pixel; the gate measures keystroke-to-GPU-done**, a
  lower bound (R58). The windowed `--bench-keys` path was not rerun in either performance
  round of 2026-11-20 and has no current number. Needs a windowed run on a quiet machine.
- **The gate has no current PASS on all 18 cases.** Round 2's full run FAILS 7 of 18 at load
  18 to 30; the three cases that failed in round 1 pass alone. `measurements.md` says a quiet
  machine is needed for a verdict.
- **R65 (passes).** The surface and layer calls of `engine/src/gpu.rs` now run in error
  scopes (`guarded`), but the text pass's and the terminal pass's own texture and buffer
  creation (`glyphs.rs` `PassGpu::ensure_atlas`, `upload`; `termgrid.rs` likewise) run
  inside the scopes their callers push around `encode`, which is what R31 asks; nothing is
  left outside a scope that is known.
- **R70 (another adapter for one window).** A window whose surface needs another adapter
  moves the renderer there (`Gpu::create_surface`) and every other window's surface is
  configured for the new device at its next frame (`Gpu::follow_device`); a surface the
  new adapter cannot present to fails its frames with `RenderError::Surface` rather than
  move back. Not reproducible without a second GPU.
- **R77: rows' regions are a fixed 8 px.** `engine/src/leaf.rs:811`, `:878`, `:985` give a
  row `row_top - 8` to `row_top + line_h + 8` while a row that fits is not clipped (R17), so
  ink beyond that (stacked combining marks) drawn by vello leaves stale pixels on a partial
  frame. Text drawn from the atlas is drawn whole every frame and is not affected.
- **R81:** the other zooms' caches are never trimmed (EN-0023 "Not done"), so R81's bound
  holds for the current zoom only.
- **R83: bidirectional controls are drawn as parley shapes them**, with no mark; nothing in
  `engine/src/` treats U+202A to U+202E or U+2066 to U+2069.

Found by the second hardening pass (2026-11-21):

- **R72 reopened: the guard ends before the submission.** Resolved (third round,
  2026-11-22): `TextPass::encode` (`engine/src/glyphs.rs`) makes `ForgetOnPanic` before
  `ensure_atlas` and keeps it until `queue.submit`, so a panic in the copy into a grown
  atlas, the rasters, the upload or the pass forgets every slot.
- **R84: jinx reads long lines whole.** Resolved (third round, 2026-11-22): `words_in` leaves out a line of more than 4,096 characters before copying it. As found: `packages/jinx/src/lib.rs:438` (`code_spans`)
  copies a Markdown line of any length to look for backticks, and `:273` keys the line
  cache by the line's whole text (`text.to_owned()`, hashed), so a shown 4 MB line costs
  4 MB copied and hashed each time its words are asked for. Syntax spans are skipped for
  it (`spec/engine/syntax#R43`), its text is not.
- **R85: the echo line, popup rows and which-key descriptions are drawn uncleaned.** Resolved (third round, 2026-11-22): `clean_chrome` (`engine/src/view.rs`) cleans the echo line, popup rows (`capped_line`) and which-key descriptions. As found:
  `engine/src/view.rs:2678` (`echo_note`) cuts the message but leaves format characters;
  `engine/src/popup.rs:25` (`capped_line`) and `engine/src/which_key.rs:230` cut without
  cleaning. A message naming a file from a cloned repository (`Wrote …`, `Theme PATH: …`),
  a completion label from a language server or a key's label from a guarded package can
  carry U+202E. The core cleans nothing on `set_message` (`core/src/editor.rs:1107`).
  (2026-11-22, branch `data-and-packages`: `set_message` and `set_message_unlogged` now
  drop `hides_text` characters, make other control characters but a line feed and a tab
  spaces, and cut at 64 KiB with `…`; the popup rows and which-key are left.)
  Candidates: `spec/input/minibuffer.md`'s own divergence.
- **R86: the fingerprint hashes the whole message and builds every mode line.** Resolved in part (third round): the fingerprint hashes only the drawn part of the message (`shown_message`, at most 4,097 characters of its first line); the mode lines are still built for every fingerprint. As found:
  `engine/src/engine.rs:1648` hashes `editor.message()` whole; a Lisp `message` may be up
  to a wire frame (`protocol::MAX_FRAME_LEN`, 16 MiB), so each `needs_redraw` costs
  milliseconds while it stands, and `shell/src/app.rs:2008` calls it on every pointer move.
  `engine/src/view.rs:2606` builds each window's mode line text (every segment's function)
  for every fingerprint, of the current frame and (`engine/src/engine.rs:333`) of every
  parked one.
- **R87: ranges and the face table are not in the fingerprint.** Resolved (third round): `Editor::ranges_generation` (bumped by every range change) and `Editor::face_generation` are in the fingerprint; a Lisp package enabled or disabled bumps the face generation too. As found: `core/src/ranges.rs:226`
  to `:300` change a buffer's ranges without bumping its revision or the tree's change
  sequence, and `engine/src/engine.rs:1654` hashes the theme's pointer but not the face
  table. `Engine::pump_at` (`engine/src/engine.rs:794`) returns `needs_redraw()` and sets
  no flag, so diagnostics a language server publishes (`packages/lsp/src/lib.rs:2244`,
  `:2272`) with the same counts, or a `defface` from a timer, are drawn only at the next
  key or other change.
- **R88: the terminal atlas has no guard against a panic.** Resolved in the code (third round, 2026-11-22), unchecked by a test: `Grids::encode` marks the pass `unsubmitted` from taking the pending glyphs until `queue.submit`, and the next `set_grid` or `encode` forgets every slot and rebuilds every grid (`drop_gpu`) when a pass never got there. As found: `engine/src/termgrid.rs:719`
  takes the pending glyphs and `:721` rasterises them; an `Err` makes the caller run
  `grids.drop_gpu()` (`engine/src/gpu.rs:398`), but a panic there or before the pass's
  submission leaves slots naming pixels never drawn (blank cells until the atlas is next
  cleared).
