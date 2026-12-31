# The engine and its front ends

`petra` (`engine/`) is the library decision 0009 asks for: it turns input into tree changes
and tree state into drawn frames, and knows nothing about windows. A front end is whatever sits
between it and a host: our winit application (`shell/`), the headless example
(`engine/examples/headless_frames.rs`), or later an Emacs module drawing into a canvas.

```
protocol   core   lisp-host        no rendering, no window system
     \      |      /
      petra                 Session + Renderer + Engine; vello, wgpu, parley
      /     |      \
 shell   examples   (emacs module, not started)
 winit   no window
```

A front end depends on `petra` alone. The engine re-exports what front ends use from the
crates below it (`Session`, `HostConfig`, `SessionOutcome`, `InvokeOutcome`, `Editor`, `KeyChord`,
`KeySeq`, `Key`, `NamedKey`, `Modifiers`, ...) and the crates themselves (`petra::edom_core`,
`petra::edom_lisp_host`, `petra::edom_protocol`) for everything else.

## What a front end must provide

1. **Keys.** Each key press as a `KeyChord`. A host that names keys in key syntax (`C-x`,
   `M-<left>`, `RET`) parses them: `"C-x".parse::<KeyChord>()`. A host that reports what a key
   produced reduces it to `keys::KeyPart`s and `Modifiers` and calls `keys::chord_from_parts`,
   which holds the rules about shift and composed characters. All typing goes through here; a
   front end never inserts text itself.
2. **A size and a scale.** `Engine::resize(width, height, scale)`: physical pixels and the
   display scale factor (2.0 on Retina).
3. **A place to put pixels, or a surface.** Either a `Frame` that the engine fills with CPU
   pixels, or anything wgpu can make a surface from (see "Surfaces").
4. **A wake-up.** A closure the engine may call from another thread when something has arrived
   for it to apply: a message from the Lisp runtime, or a page or stylesheet that a fetch
   thread has finished with. The front end's job is to get back to the engine's thread and
   call `Engine::pump`.
5. **Clicks, if it has a pointer.** `Engine::click(x, y)` in physical pixels of the last
   frame. Optional: everything a click does has a key.
6. **Web views, if it has them.** A front end that can show real web pages says so and
   keeps its views in step with the engine's list of web surfaces (see "Web surfaces").
   Optional: without them the engine fetches and draws pages itself.
7. **A clock, if it has one.** The engine reads no clock and starts no timer. What it wants
   done later (showing the which-key panel after a pause) it states as an instant,
   `Engine::next_deadline()`, and the front end calls `Engine::tick(now)` when that instant
   has come (see "Deadlines"). Optional: a front end that never calls `tick` never shows the
   panel by itself; `C-h` after a prefix still shows it at once.

It also decides what `Requests::quit` means for it and when to draw: after a key or a pump, if
`Engine::needs_redraw()`; and whenever its host asks (expose, resize).

## The API

```rust
pub struct Engine { /* a Session and a Renderer */ }

impl Engine {
    pub fn new(session: Session) -> Result<Engine, RenderError>;      // NoAdapter without a GPU
    pub fn with_renderer(session: Session, renderer: Renderer) -> Engine;

    // Input.
    pub fn key(&mut self, chord: KeyChord) -> SessionOutcome;         // received now
    pub fn key_at(&mut self, chord: KeyChord, received: Instant) -> SessionOutcome;
    pub fn click(&mut self, x: f32, y: f32) -> Option<SessionOutcome>; // a link was followed
    pub fn click_at(&mut self, x: f32, y: f32, received: Instant) -> Option<SessionOutcome>;
    pub fn wheel_at(&mut self, x: f32, y: f32, delta: WheelDelta) -> bool;  // received now
    pub fn wheel_at_time(&mut self, x: f32, y: f32, delta: WheelDelta, received: Instant) -> bool;
    pub fn scroll_position(&self, window: WindowId) -> Option<f32>;   // pixels, last frame
    pub fn border_press(&mut self, x: f32, y: f32, received: Instant) -> bool; // taken?
    pub fn pointer_at(&mut self, x: f32, y: f32, received: Instant) -> Pointer; // drags too
    pub fn border_release(&mut self) -> bool;
    pub fn border_at(&self, x: f32, y: f32) -> Option<Border>;
    pub fn set_title_bar_inset(&mut self, pixels: u32);              // 0: none
    pub fn title_strip_at(&self, x: f32, y: f32) -> bool;            // moves the host window

    // Lisp and background work (fetched pages).
    pub fn set_waker(&mut self, wake: impl Fn() + Send + Sync + 'static);
    pub fn pump(&mut self) -> bool;                                   // true: a frame is due
    pub fn pump_at(&mut self, now: Instant) -> bool;

    // Time (for a front end with a clock).
    pub fn next_deadline(&self) -> Option<Instant>;                   // when to call tick
    pub fn tick(&mut self, now: Instant) -> bool;                     // true: a frame is due
    pub fn which_key_visible(&self) -> bool;

    // What commands asked of the front end.
    pub fn take_requests(&mut self) -> Requests;                      // Requests { quit: bool }

    // Frames: the editor's OS windows (WIN-0018). What follows is about the one in use.
    pub fn frame(&self) -> FrameId;                                   // the first is 1
    pub fn use_frame(&mut self, frame: FrameId);
    pub fn forget_frame(&mut self, frame: FrameId);
    pub fn frames_to_redraw(&self) -> Vec<FrameId>;
    pub fn frame_size(&self, frame: FrameId) -> (u32, u32);

    // Geometry.
    pub fn resize(&mut self, width: u32, height: u32, scale: f32);
    pub fn size(&self) -> (u32, u32);
    pub fn scale_factor(&self) -> f32;

    // Frames.
    pub fn needs_redraw(&self) -> bool;
    pub fn render_to_frame(&mut self, frame: &mut Frame) -> Result<Drawn, RenderError>;
    pub fn create_surface(
        &mut self,
        target: impl Into<SurfaceTarget<'static>>,
        mode: PresentMode,
    ) -> Result<WindowSurface, RenderError>;
    pub fn render_to_surface(
        &mut self,
        surface: &mut WindowSurface,
    ) -> Result<Option<Drawn>, RenderError>;                          // None: nothing was shown
    pub fn wait_for_gpu(&mut self) -> Result<(), RenderError>;
    pub fn set_present_mode(&mut self, surface: &mut WindowSurface, mode: PresentMode);
    pub fn submit_offscreen(&mut self) -> Result<Drawn, RenderError>; // no readback (benches)
    pub fn adapter_name(&self) -> String;

    // Web surfaces (for a front end with web views).
    pub fn set_web_host(&mut self, on: bool);
    pub fn web_user_script() -> &'static str;
    pub fn web_surfaces(&self) -> Vec<WebSurface>;
    pub fn native_view_window(&self, buffer: BufferId) -> Option<WindowId>;
    pub fn native_view_clicked(&mut self, buffer: BufferId) -> bool; // a click the view took
    pub fn take_web_commands(&mut self) -> Vec<WebCommand>;
    pub fn web_event(&mut self, buffer: BufferId, event: WebEvent);
    pub fn web_navigation(&mut self, buffer: BufferId, url: &str,
                          main_frame: bool, new_window: bool) -> bool;
    pub fn web_key_goes_to_page(&self, chord: KeyChord) -> Option<BufferId>;
    pub fn blocker_applies(&mut self, url: &str) -> bool;             // the blocker, below
    pub fn web_rule_list_event(&mut self, id: &str, event: RuleListEvent);

    // Terminal grids (see "Terminal grids").
    pub fn set_terminal_grid(&mut self, buffer: BufferId, grid: &edom_terminal::GridSnapshot);
    pub fn remove_terminal_grid(&mut self, buffer: BufferId);
    pub fn terminal_cell_size(&self) -> (u32, u32);
    pub fn terminal_panes(&self) -> &[TerminalPane];

    // The parts.
    pub fn session(&self) -> &Session;
    pub fn session_mut(&mut self) -> &mut Session;
    pub fn editor(&self) -> &Editor;
    pub fn editor_mut(&mut self) -> &mut Editor;
    pub fn renderer(&self) -> &Renderer;
    pub fn renderer_mut(&mut self) -> &mut Renderer;
    pub fn into_session(self) -> Session;
}

pub struct Drawn { pub timing: FrameTiming, pub render: RenderTimings }
pub struct Frame { pub width: u32, pub height: u32, pub pixels: Vec<u32> }
```

Notes on behaviour:

- **Keys.** `key_at` is the single entry point for keys. It runs the chord through the session
  (core keymap, then the Lisp host within the invoke budget), serves requests the engine can
  serve itself, and marks a frame as due. `received` is reported back as `FrameTiming::input_at`
  of the next frame, which is how latency is measured.
- **Scrolling is in pixels** (`docs/design/decisions/engine.md`, EN-0006). `wheel_at_time`
  moves the view under the pointer by a trackpad's pixels (a wheel's notches by
  `WHEEL_LINES` lines); the editor's first line follows whole lines. When a command
  changes a window's first line the view glides there: the glide is timed from the key's
  arrival, and while it runs `next_deadline` asks for a frame every 8.3 ms, which `tick`
  draws. A front end that presents at once may pace frames to the display while the
  trackpad scrolls (`set_present_mode`; the shell does, EN-0006). In a buffer in
  `visual-line-mode` the position counts screen rows (`WindowView::scroll_row`, EN-0007).
- **Clicks.** `click` maps the point with `Renderer::hit`. A click in a window that is not
  the selected one selects it first (`Editor::select_window`), mode line included. On a link
  of a page it then focuses the link and runs the command `follow-link`, exactly what `RET`
  on the link does; on text, of a page or a buffer, it puts point there. While a prompt is
  open it does nothing.
- **Borders (decision 0023).** A front end with a pointer gives each press of the main
  button to `border_press` first and clicks only if it was not taken; it gives every
  movement to `pointer_at` and shows the `Pointer` it returns (a column or row resize
  pointer over a border and while dragging); it gives the release to `border_release`. A
  border is the divider between windows side by side, or the bottom of the upper window's
  mode line, within `BORDER_ZONE` pixels at scale 1; the nearest wins, so the border of the
  split that owns the edge is the one dragged. Each movement runs the core's
  `move-window-edge`, snapped so the side before the border has whole lines or columns,
  keeping `MIN_LINES` lines and a mode line, `MIN_COLUMNS` columns; a second press within
  `DOUBLE_CLICK` runs `balance-window-edge`. While a prompt is open borders take nothing.
- **Title bar inset.** A host whose own controls cover the top-left corner of the drawing
  area (macOS's window buttons with the title bar hidden) sets `set_title_bar_inset`: the
  top-left window's text then starts that many pixels down, the other windows still reach
  the top, and `title_strip_at` says whether a point is in the strip kept clear, where a
  press should move the host's window.
- **Pump.** `pump` serves pending Lisp messages and applies what fetch threads have finished
  (`Editor::poll_background`): a page is parsed and attached, a stylesheet added. Fetching
  itself never runs on the engine's thread.
- **Requests.** Commands ask things of their host through `Editor::take_requests`. The engine
  takes them: quitting is passed on in `Requests`. Scrolling is not a request any more: a
  window on a buffer of lines is scrolled by the editor (`WindowView::top_line`), and what
  commands asked of windows that show pages (`Editor::take_window_scrolls`) the engine passes
  to its renderer (`Renderer::scroll_window`). A front end calls `Engine::take_requests`, not
  the editor's.
- **Redraw.** `needs_redraw` is true after a key, after a change of size or scale, before the
  first frame, and whenever a fingerprint of the editor state the renderer reads differs from
  the one of the last frame drawn. The last case is what catches edits made by Lisp during
  `pump` and edits a front end makes through `editor_mut`. Drawing a frame clears it. A front
  end may draw when it is false (its host asked for a repaint); the frame is the same.
- **After a frame** the engine tells the editor what the frame found out
  (`Renderer::after_frame`): how many text lines and columns each window shows
  (`Editor::set_window_size`), which scrolling commands, counts and moving between windows
  use; and where each scrolled page starts (`Editor::set_window_start`). If that moved a
  window's first line (the editor had estimated the window larger than it is), or the frame
  scrolled a page so that point was left outside the view and point followed to the text at
  the edge it left by, `needs_redraw` is true again and the next frame shows it. A front
  end that draws only when asked should check `needs_redraw` after drawing. A host that
  pairs a bare `Editor` with a `Renderer` calls `after_frame` itself.
- **A large page takes many frames.** A page is laid out about 4 KB of text a frame, from
  the top, and each frame shows what there is so far (`docs/design/decisions/browsing.md`,
  BR-0014). While more is to come `needs_redraw` stays true after drawing
  (`Renderer::page_incomplete` for a host without an `Engine`), so a front end that checks it
  after each frame draws the page over the frames it takes and handles keys in between. A
  host that draws one frame and stops shows the top of the page only.
- **`render_to_frame`** gives `frame` the engine's size and overwrites every pixel. It is an
  offscreen GPU render followed by a readback; `Drawn::render` has the split.
- **`render_to_surface`** resizes the surface to the engine's size, draws and presents. It
  returns `None` when the size is zero or the window is occluded.
- **Windows.** The frame draws every window of the current workspace
  (`Editor::window_layout`): its buffer from its own first line, with its own horizontal
  offset, a cursor at its point (the cursor keys go to in the selected window, a hollow one
  in the others and, while a prompt is open, in all of them) and a mode line under it. The
  same buffer in two windows is two views. `Renderer::window_frames()` lists them as drawn:
  `WindowFrame { window, buffer, selected, rect, text, mode_line, lines, columns, top_line,
  cursor, page, web }`, and `Renderer::window_at(x, y)` names the window at a point.
  `Renderer::page_surfaces()` lists the windows whose page the engine draws itself, as
  `PageSurface { window, buffer, rect, visible }`, also those of workspaces not in view.
  `cursor_rect`, `selection_rects`, `mode_line`, `visible_rows`, `text_rect`, `element_rects`
  and `main_area` are about the selected window.
- **The popup at point.** When the editor has a popup of candidates (`Editor::popup`,
  `core/src/popup.rs`: completion, an input method's candidates) and the selected window
  shows its buffer as text with the anchor in view, the frame draws it over the window's
  text, after everything else, without moving anything (`engine/src/popup.rs`,
  `docs/design/decisions/lsp.md` LSP-0008). `Renderer::popup_rects()` says where:
  `PopupRects { rect, rows, first, selected, above }`. A feature shows one with
  `Editor::set_popup(owner, Some(Popup::new(buffer, anchor, rows)))`.
- **The row of workspaces** is at the end of the echo line, one mark per workspace with the
  current one marked (`Renderer::workspace_marks(editor)`).
- **What was drawn where.** `engine.renderer()` reports the geometry of the last frame:
  `cursor_rect`, `selection_rects`, `echo_rect`, `prompt_rects`, `mode_line`, `cell_size`,
  `visible_rows`. A host that positions things itself (an input-method window, say) reads them
  there. Theme and font size are set through `renderer_mut`.
- **Points and nodes.** `Renderer::hit(editor, x, y)` maps a point of the last frame to what is
  under it: `Hit::Text { node, offset }` in a view of a buffer, `Hit::Content { element, text }`
  in a rendered document, `Hit::Chrome { element }` on the window's own interface.
  `Renderer::text_rect(editor, node, offset)` goes the other way for text, and
  `Renderer::element_rects(node)` for elements of a rendered document. `Renderer::chrome()` is
  the interface's element tree and `chrome_rect(element)` where one of its elements was drawn.
- **What the engine adds to the editor.** `Engine::with_renderer` calls `install_commands`
  for the session's editor: it installs the HTML parser that the core's browsing uses
  (`Editor::set_page_parser`; the core has no parser, and shows HTML as its source without
  one) and defines `view-html`. A host that pairs a bare `Editor` with a `Renderer` calls it
  itself. The browsing commands themselves (`browse-url`, `follow-link`, ...) are the
  core's (`docs/design/decisions/browsing.md`).
- **Finding Lisp.** `root::find_root()` locates the repository root for `HostConfig::new`
  (`$EDOM_ROOT`, or `lisp/runtime` above the executable or the current directory). A front end
  loaded into another program should pass the root explicitly.

`Renderer` stays public for callers that render without a session: the bench times
`submit_offscreen`, `wait_for_gpu` and `read_back` separately, and the owner's distribution's `examples/snapshot.rs` (`~/edom-packages/dist`, decision 0182) draws a
bare `Editor`.

## How a frame is made

Everything on screen is a styled element tree (decision 0010, `docs/design/decisions/object-model.md`).

```
editor state ──> chrome tree ──> styles ──> boxes ──> layout ──> scene
                 chrome.rs       edom-style  boxes.rs  Taffy     vello
                 (ui.css)        (Stylo)                          leaf.rs paints text leaves
```

- **The window is a document.** `engine/src/chrome.rs` keeps a tree of elements (`window`,
  `main`, `split`, `pane`, `view`, `modeline`, `divider`, `whichkey`, `minibuffer`,
  `candidates`, `line`, `workspaces`) in step with the editor. The editor's windows are
  elements too (`engine/src/windows.rs`): a flex container per split, whose children carry
  their shares as flex factors, and per window a `pane` holding its `view` and its
  `modeline`. Taffy divides the space; no rectangle is computed by hand. The elements are
  made again only when the shape of the layout changes. It is a detached `edom_core::Tree` owned by the renderer: derived from editor state,
  the same for every front end, not part of the content tree and not in the undo log. Each frame
  it writes what changed (a text, a class) and the tree's change journal records it.
- **Style.** `engine/src/ui.css` is the built-in stylesheet, embedded at build time. The theme
  is its custom properties (`--background`, `--cursor`, `--selection`, ...); `Renderer::set_theme`
  generates a sheet that sets them, one per colour of the theme's palette, followed by the
  theme's own rules (decision 0033). The font you chose is one more sheet over `window`
  (decision 0032). `edom-style` (`style/`) resolves computed styles with Stylo
  and restyles only what a change can affect. The engine sees plain `ComputedStyle` structs,
  never Stylo types.
- **Boxes and layout.** `engine/src/boxes.rs` builds a box per displayed element, with the
  inline text of a block as one parley layout, mirrors it into a Taffy tree, and keeps both
  between frames. A change rebuilds the boxes it touches; Taffy lays out again what depends on
  them. Lengths in the window's document are physical pixels; the engine gives the sheet the
  measured line height and character advance as `--line` and `--cell`.
- **Text leaves.** A `view` element is one opaque box. `engine/src/leaf.rs` draws the visible
  lines of a window's buffer into it from the per-line cache (`text.rs`), with selection and
  cursor. The first line is the editor's, or while a glide to it runs (EN-0006) the glide's,
  easing toward the editor's; the horizontal offset is kept per window. The style
  and layout engines never see the buffer's text, so a keystroke in a buffer of any size
  shapes one line, in a layout of any number of windows. The minibuffer's input is one more
  view. A buffer in `visual-line-mode` (EN-0007) is drawn in rows: each line is broken where
  the core breaks it (`edom_core::wrap`) and each row shaped by itself, with no horizontal
  offset.
- **Documents as content.** A buffer whose `document` element holds an element tree next to its
  text leaf (a page: `browse-url`, `view-html`) is shown as that tree, through a second style
  engine and box tree rooted at it (`document.rs`), with `html.css` as defaults, the page's
  own `<style>` sheets and the external sheets the core has fetched (their text hangs under
  their `link` elements). Its lengths are CSS pixels, scaled when painted.
- **The cursor on a page.** The buffer's text is the page's text projection and point is an
  offset in it; the editor translates that to a leaf and an offset (`Editor::position_in`)
  and the box tree to a rectangle, where the cursor is drawn: a translucent block in normal
  state. The selection is highlighted leaf by leaf, and the link the cursor is in gets a
  ring. When point moves the page scrolls to show it; when the page is scrolled, point is
  moved into view (see "After a frame").
- **What a frame costs** is counted: `Renderer::take_stats()` returns `FrameStats` (elements
  restyled, boxes built, inline texts shaped, boxes measured, layout passes, buffer lines
  shaped). A frame in which nothing changed does none of these. Typing a character shapes the
  line typed in and rebuilds one box, the position in the mode line. Tests assert these counts
  (`a_keystroke_restyles_nothing_and_lays_out_nothing_outside_what_changed` in `view.rs`;
  with four windows, `a_keystroke_in_one_of_four_windows_touches_only_what_it_changes` in
  `view/tests/windows.rs`; for the which-key panel,
  `showing_the_panel_does_not_disturb_the_windows` in `view/tests/which_key.rs`).

## Frames

The editor may have several frames, OS windows over one list of workspaces, each showing
one workspace (`docs/design/decisions/windows.md`, WIN-0018). A front end with one window never
hears of them: the engine works on frame 1. One with several keeps a window per
`Editor::frames()`, opening and closing windows as frames come and go, and before it
passes on an event of a window or draws it, calls `Engine::use_frame` with that window's
frame: `resize`, the renders, clicks, the pointer, borders and `needs_redraw` are then
about that frame, with its own size and scale. `Engine::frames_to_redraw()` lists the
frames whose last drawing is out of date (an edit may show in several). The renderer
keeps a view per frame and shares the GPU and the terminal grids. A frame that does not
have the keyboard draws its workspace with no live cursor, prompt, which-key panel or
popup. The front end tells the editor which window has the keyboard
(`Editor::focus_frame`) and where each is on the screen (`Editor::set_frame_screen_rect`,
for windmove between frames), and focuses the window `Editor::take_frame_focus` names.
Web surfaces carry their frame: a host puts each in that frame's window, at that window's
scale. `engine/tests/frames.rs` draws a frame without the keyboard offscreen.

## Deadlines

The engine has no clock, no timer and no thread of its own, and still some things happen
after a pause: today one, the which-key panel, which appears when a key sequence has been
left unfinished for as long as the editor asks (`Editor::which_key_status`, 300 ms by
default).

- Every key carries the time it arrived (`key_at`; `key` uses now). A pause runs from there.
- `Engine::next_deadline()` is the earliest instant the engine wants to be called back at,
  or `None`. A front end reads it after each key, pump, click and tick and arranges to wake
  then: `shell/` folds it into the `ControlFlow::WaitUntil` of its event loop; a test calls
  `tick` with whatever time it likes.
- `Engine::tick(now)` does what is due at `now` and returns `needs_redraw`. Called early, or
  with nothing due, it does nothing. The key that makes a deadline moot removes it, so a
  wake-up that arrives late is harmless.
- When the pause is over the engine asks the editor for the keys once (`Editor::which_key`,
  the only place the list is computed) and shows them. A panel that is up follows the next
  prefix key at once. After `C-h` asked for the panel, `n` and `p` turn its pages when it has
  more than one (docs/design/decisions/which-key.md, WK-0009).
- A host that drives a `Renderer` itself shows the panel with
  `renderer.set_which_key(editor.which_key())` whenever it likes.
- **The blinking cursor** (`blink-cursor-mode`, on by default, with Emacs's
  `blink-cursor-interval`, `-delay` and `-blinks`; spec/engine/rendering#R90). The
  core keeps the mode and the settings (`Editor::blink_cursor`); the engine keeps the last
  key, click or scroll and asks `BlinkCursor::phase` whether the cursor is lit now and
  when that changes, which goes into `next_deadline`. It blinks only after the front end
  says it has the keyboard (`Engine::set_has_keyboard`; the shell does on winit's
  `Focused`), so headless hosts and tests see no deadline from it. A dark spell draws no
  live cursor and keeps its rectangle (`Engine::cursor_lit`, `Renderer::set_cursor_lit`
  for a host that drives a renderer itself).

## Web surfaces

Real web pages (scripts and all) are drawn by a web view the front end owns, not by the
engine (decision 0013, `docs/design/decisions/webview.md`). The engine does not know what a web
view is. It says which *web surfaces* exist, where each belongs and what to do with them; a
front end that has web views obeys and reports back. `shell/src/web.rs` is the one
implementation, with WKWebView (`webview/`).

A front end opts in with `Engine::set_web_host(true)`. From then on `browse-url` of an
`http:` or `https:` URL makes a page buffer whose page is a web surface. A front end that
never opts in (the headless example, every test, a canvas host) is never asked for
anything: pages are fetched and drawn by the engine as before.

```rust
pub struct WebSurface {
    pub id: u64,          // names the surface while it exists; one per page buffer
    pub buffer: BufferId, // the page buffer it shows
    pub window: WindowId, // which of the editor's windows it is in (0 while hidden)
    pub frame: FrameId,   // which frame's OS window it is in; rect and clip are its pixels
    pub rect: Rect,       // where it belongs: the box of that window's buffer; its size is
                          // kept while a panel takes the bottom of the window area
    pub clip: Rect,       // the part of rect to show (the box as drawn; rect but then)
    pub visible: bool,    // false: keep the view and its page, hidden
    pub has_keys: bool,   // the page has the keyboard
}

pub enum WebCommand {            // Engine::take_web_commands, in order
    Open { buffer, url, profile },  // load url; make the surface's view first if it has
                                    // none, with the store of profile (WV-0025)
    Go { buffer, steps },        // through the view's own history; negative is back
    Reload { buffer },
    Stop { buffer },
    Close { buffer },            // the buffer is gone: destroy the view
    Eval { buffer, script },     // evaluate in the page, in the injected script's world
    Find { buffer, text, backwards },   // the view's own find
    SetRuleLists { lists },      // the blocker's rules for every view; not about one buffer
    FetchSiteData { profile },   // answered with Editor::web_site_data
    ClearSiteData { profile, site },  // one site or all; Editor::web_site_data_cleared
}

pub struct RuleList {            // one content rule list of SetRuleLists
    pub id: String,              // names it in the host's store; holds a hash of the JSON
    pub json: String,            // WebKit content-rule-list JSON; empty: look up by id only
    pub rules: usize,
}

pub enum RuleListEvent {         // Engine::web_rule_list_event
    Ready { cached, took },      // in force; cached: the host had it compiled under its id
    Failed { message },          // not in force, and why
}

pub enum WebEvent {              // Engine::web_event
    State { phase, url, title, loading, history, index },
    Failed { url, message },
    Message(String),             // what the injected script posted
    Found(bool),                 // the answer to Find
    Terminated,                  // the page's process ended
}
```

The contract:

- **One surface, one window.** A web view is in one place. When the layout has several
  windows, the surface of a page is in the selected window if that shows the page's buffer,
  and otherwise in the first window of the current workspace that does; `rect` is that
  window's box, inside its padding and above its mode line, and the engine draws nothing
  there (`WindowFrame::web`). Every other window on the same buffer draws the page's mirror
  with the built-in renderer. Selecting such a window moves the surface there. A page whose
  buffer no window of the current workspace shows is listed with `visible` false. The
  keyboard follows the selected window: `has_keys` can only be true for the surface in it.
- **The list is the truth.** After a key, a pump and a frame the front end calls
  `take_web_commands` and then `web_surfaces`, and makes its views agree: a surface with a
  view is placed at `rect` (physical pixels; divide by the scale for points) and shown or
  hidden; a view whose surface is no longer listed is destroyed. A surface gets its view
  when its first `Open` arrives. Rectangles are known after a frame; before the first one
  nothing is visible.
- **Several surfaces.** The list has one entry per page buffer, visible or not, each with
  its own rectangle and window. Today one is visible at most. When the layout has several
  windows, two pages side by side are two visible entries, and nothing else in the
  interface changes. A buffer has one surface however many windows show it: the selected
  window's entry is the surface, and the other windows draw the buffer's mirror with the
  engine's own renderer (WV-0004). With a host a split or a switch never leaves a page in
  two windows (WIN-0017); `native_view_clicked` selects the window a clicked view is in
  (WV-0061).
- **The injected script.** The front end injects `Engine::web_user_script()` into every
  main frame at document start, in a script world separate from the page's, with a message
  handler named `edom`; what the script posts goes to `web_event` as `Message`. The
  script reports the page as a tree, which the engine keeps as nodes under the page's
  buffer (the mirror), and carries out `Eval` calls.
- **Navigation is asked about.** Before a view navigates, for any reason, the front end
  asks `web_navigation` and obeys the answer. This is where the capability check for a URL
  runs (`core/src/net.rs`). `new_window` is true for a navigation that wants a window of
  its own; the engine refuses those and issues an `Open` in the same surface.
- **History is the view's.** `State` carries a copy of the view's back-forward list and
  the index shown. The engine does not keep a history of its own for a web page.
- **Keys.** Every key press goes to `Engine::key` unless a page has the keyboard and the
  key is not one the keymap keeps then. A front end with a keyboard decides that before
  its web view can see the key: `web_key_goes_to_page(chord)` names the surface the key
  belongs to, or `None` for the keymap. (`WebSurface::has_keys` and
  `Editor::web_kept_keys` are the same answer in a form that can be copied, for a host
  that must decide where it cannot borrow the engine; the shell's key monitor is such a
  place.) The front end also moves its own keyboard focus to the surface that `has_keys`
  when that changes, and back.
- **The blocker's rule lists** (`docs/design/decisions/blocker.md`). `SetRuleLists` carries the
  whole set of content rule lists for all views, those that exist and those made later;
  an empty set means no rules. For each list the front end looks in its store of compiled
  lists under `id` and compiles `json` only if the list is not there (a list with empty
  `json` is only looked up, and its absence is a failure), then answers with
  `web_rule_list_event`. The views keep the set they had until every list of the new one
  has been answered for. Compiled lists that start with
  `edom_core::blocker::RULE_LIST_PREFIX` and are not in the set may be removed. Whether a
  view has the lists is decided page by page: before a view navigates its main frame, and
  after `web_navigation` has allowed it, the front end asks `blocker_applies(url)` and
  attaches the lists to that view or detaches them (the answer is false for a site the
  user has turned the blocker off for, and whenever the blocker is off). Compiling must
  not hold up the front end's thread: WebKit parses a list on the main thread of the
  process that asks (about 4 microseconds a rule), so the shell has a process of its own
  compile each list and only looks the result up.
- **Nothing blocks.** No method here waits for a page. `Message` strings are handed to a
  thread that parses them and builds nodes; what it built is applied by `Engine::pump`,
  and the waker is called when there is something to apply. A front end must likewise
  never wait for its web view inside a call from the engine.

## Terminal grids

A terminal's screen is drawn by a pass of its own, not by the text path
(`docs/design/decisions/terminal.md`, TERM-0014 to TERM-0019). The engine is given the grid as
plain data, an `edom_terminal::GridSnapshot` (re-exported as `petra::edom_terminal`), and
draws it in every window that shows the buffer it was given for:

```rust
engine.set_terminal_grid(buffer, &snapshot);   // after each update; a frame is then due
engine.remove_terminal_grid(buffer);           // the buffer is shown as text again
engine.terminal_cell_size()                    // (width, height) of a cell, physical pixels
engine.terminal_panes()                        // the windows that showed a grid last frame

pub struct TerminalPane {
    pub window: WindowId,
    pub buffer: BufferId,
    pub rect: Rect,           // the window's buffer box
    pub grid: Rect,           // where the grid was drawn, cut to the box
    pub cols: u16,            // whole cells that fit in `rect`: the size for the pty
    pub rows: u16,
    pub cursor: Option<Rect>,
}
```

- **Any buffer can be a terminal** for the renderer: until the core has a terminal buffer
  kind, a front end or test gives a grid for any buffer id. Whoever owns the terminal calls
  `GridSnapshot::update_from(&terminal, &terminal.take_dirty(), &palette)` and then
  `set_terminal_grid`; a snapshot that is the next generation of the last one given is
  copied row by dirty row, anything else whole.
- **Cost.** Changed rows are turned into cell instances and uploaded; unchanged rows cost
  nothing, and a scroll uploads only the new rows. Glyphs are shaped once (parley, the
  buffers' font stack and fallback) and drawn once into a glyph atlas (by vello). A frame
  that shows no terminal does none of this. `FrameStats::terminal` counts rows built and
  uploaded, glyphs shaped and rasterised, scrolls found and panes drawn;
  `Renderer::terminal_atlas()` gives the atlas's size at the scale of the frame drawn now.
- **One atlas per display scale** (TERM-0045). Frames on displays of different scales
  (WIN-0018) each have their grids' cell instances, glyph atlas and pass at their own
  scale, so a terminal two frames show is crisp in both and drawing one does not empty the
  other's atlas; every snapshot goes to each scale. A scale no frame is drawn at any more
  loses its atlas (`Renderer::terminal_atlas_scales()`).
- **Order.** The grid is drawn into the frame vello has just drawn, before it is
  presented: over vello's result where nothing of the interface overlaps the window, and
  under it, through a hole vello leaves, where something does (TERM-0016). Either way what
  the scene puts above the window stays above the grid.
- **Cursor.** The snapshot's, in the shape the program asked for, in the selected window
  while no prompt is open; a hollow block in other windows. It blinks with edom's own
  cursor (`blink-cursor-mode`, see Deadlines), not as the program asks.
- `engine/tests/terminal_grid.rs` and `engine/examples/terminal_frames.rs` use all of it.

## Pixels

`Frame::pixels` is `width * height` values of `0x00RRGGBB`, row-major from the top-left, with no
row padding. Read as bytes on a little-endian machine that is B, G, R, 0 with a stride of
`4 * width`. The colours are sRGB-encoded and opaque; the top byte is always zero.
`Frame::to_bmp` encodes a frame as a BMP file, for looking at one.

## Surfaces

To draw to a window, wgpu needs a raw window handle and a raw display handle that stay valid for
as long as the surface lives. `Engine::create_surface` therefore takes
`impl Into<wgpu::SurfaceTarget<'static>>`, re-exported as `petra::SurfaceTarget`. wgpu
implements that conversion for every owned, `Send + Sync` value whose type implements
`HasWindowHandle` and `HasDisplayHandle` (the `raw-window-handle` traits, re-exported as
`petra::rwh`). So:

- winit: `engine.create_surface(Arc<winit::window::Window>, mode)`. This is all `shell/` does.
- Any other toolkit whose window type implements the two traits (SDL, GTK through its wrappers,
  an `NSView` wrapper): pass an `Arc` or `Box` of it.

No `unsafe` is involved on our side, because ownership of the window by the surface is what makes
the handles valid. A host that can only offer a bare pointer (an `NSView*` handed over a C ABI)
would need wgpu's `SurfaceTargetUnsafe`; nothing needs it today and the engine does not expose it.

## Threading

The engine is synchronous and single-threaded, like `Session`. Whoever creates the `Engine` owns
its thread, and every method is called there. The engine starts no threads of its own; the Lisp
host inside the session has a reader and a writer thread (`docs/design/decisions/lisp-host.md`). `Engine` and
`Renderer` are not `Send`: the style engine (Stylo) and the layout tree (Taffy) are not, so an
engine stays on the thread that created it.

The core starts one short-lived thread per fetch (`core/src/browse.rs`); such a thread only
calls the network choke point, puts its result in an inbox and calls the waker. With a web
host there is also one long-lived thread (`edom-mirror`, started with the first message of
a page's script) that parses the script's reports and builds the mirror's nodes, and, if
the blocker has a directory (`Editor::set_blocker_dir`), one more (`edom-blocker`) that
fetches the filter lists, converts them and writes the blocker's files; it starts a thread
a list while it fetches. Both put their results in an inbox and call the waker.

The one thing that crosses threads is the waker. The Lisp host's reader thread calls it when a
message arrives or the connection closes, and a fetch thread when its result is ready. It must be cheap and must not block: post an event to
the host's loop and return. Wake-ups are coalesced, so after one call there is no other until
`pump` has been called. In `shell/` the waker posts a winit user event. A front end with a
polling loop can skip the waker and call `pump` on a timer.

`key` blocks for at most the invoke budget (4 ms by default) when the chord runs a Lisp command;
after that the command continues in the background and its edits arrive through `pump`.
`render_to_frame` blocks until the GPU has finished and the pixels are read back.
`render_to_surface` returns when the frame has been handed to the window system.

A waker installed with `set_waker` belongs to the Lisp runtime running at the time. After
`Session::restart_lisp`, set it again.

## A front end in thirty lines

`engine/examples/headless_frames.rs` is the whole pattern with image files in place of a canvas,
and `engine/tests/headless_frames.rs` is the same in memory. The front end is the
composition root (decision 0151): it makes the editor and registers the packages it ships
(`edom_packages::editor()` registers all of them), and hands the editor to the session:

```rust
let mut engine = Engine::new(Session::headless(edom_packages::editor()))?;
engine.resize(960, 400, 2.0);
let mut frame = Frame::new(0, 0);
for chord in keys.chords() {
    engine.key(*chord);
    if engine.needs_redraw() {
        engine.render_to_frame(&mut frame)?;
        // hand frame.pixels to the host
    }
    if engine.take_requests().quit { break; }
}
```

```sh
cargo run -p petra --example headless_frames -- /tmp/frames "i h i ESC" 2
```

## An Emacs canvas front end (not started)

Nothing here is built. This section lists what it would need on top of the engine, so that the
engine's API can be judged against it.

- **A C ABI over `Engine`.** An Emacs dynamic module is a shared library with a C entry point
  (`emacs_module_init`) and the `plugin_is_GPL_compatible` symbol. That needs a `cdylib` crate
  with `extern "C"` functions and raw pointers, which is `unsafe` Rust. The workspace forbids
  `unsafe`, so the module would be the one crate with an exception, or live outside the
  workspace like `experiments/`. Its surface would be small: create and destroy an engine,
  `key`, `pump`, `resize`, `render`, `take_requests`, each a thin wrapper over the method of the
  same name. The engine stays free of `unsafe` either way.
- **Threading.** Module functions run on Emacs's main thread, and that thread would own the
  `Engine`. The waker runs on the Lisp host's reader thread, where the module environment must
  not be used. The module API's `open_channel` (Emacs 28 and later) gives a file descriptor that
  any thread may write to and whose data arrives at a pipe process's filter on the main thread;
  the waker would write a byte to it and the filter would call `pump`. To be confirmed in the
  spike.
- **Pixels.** The engine hands out `0x00RRGGBB` words, top row first, stride `4 * width`, alpha
  byte zero (see "Pixels"). What the canvas image type expects (channel order, whether alpha is
  premultiplied or must be `0xFF`, row stride, whether it wants its own buffer filled in place)
  has not been checked: decision 0009 defers this until the canvas API is spiked. If the formats
  differ, the conversion is one pass over the frame, or `Frame` grows a second layout that the
  readback writes directly. Writing straight into a buffer the canvas owns would save a copy and
  would need a `render_to_frame` variant that takes `&mut [u32]`.
- **Size and scale.** The canvas's pixel size and the frame's scale factor go to
  `Engine::resize`. Emacs reports sizes in its own units; where the scale factor comes from on
  each platform is an open question.
- **Key forwarding.** An Emacs-side keymap that captures every key in the canvas buffer and
  passes `(key-description key)` to the module. edom's key syntax follows Emacs's (`C-x`,
  `M-<left>`, `RET`, `SPC`, `DEL`, `<f1>`), so the module parses the string as a `KeyChord`.
  Differences between the two syntaxes (function-key names, how Emacs spells shifted control
  characters, terminal-only encodings such as `ESC` prefixes for Meta) need a table and tests.
- **Requests.** `Requests::quit` would bury or kill the canvas buffer, not Emacs.
- **Licensing.** A module must be GPL-compatible, which bears on the project's open licence
  decision.
- **Cost.** A canvas frame pays for the GPU readback that the window path avoids. The bench
  reports it separately (`docs/design/measurements.md`).
