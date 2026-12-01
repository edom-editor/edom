# Decisions: the shell (B)

Same format as `../decisions.md`.

## B-1 Rendering stack: winit, parley, vello on wgpu (Metal)

- **Date:** 2026-11-14
- **Context:** The first version of the shell rendered on the CPU (fontdue glyphs into a pixel
  buffer, presented with softbuffer). Measured on the built-in display of an M1 Pro MacBook, the
  render took about 0.4 ms but softbuffer's present took 11 to 20 ms at p50 for a 1800x1200
  window: its CoreGraphics path hands the frame over as a device-RGB `CGImage`, and Core Animation
  colour-matches every pixel to the display on the CPU at commit (`sample` showed the time in
  vImage lookup-table and matrix conversion). That alone misses the 8 ms target. The project
  owner then asked for GPU rendering from the start.
- **Decision:** winit 0.30 for the window and input, parley 0.13 for shaping and layout (system
  fonts and per-character fallback through fontique), vello 0.12 for drawing, on wgpu 30 with only
  the Metal backend enabled. pollster 1 blocks on wgpu's async device setup. The CPU renderer and
  its dependencies (softbuffer, fontdue, unicode-width) are gone; there is one path.
- **Alternatives:** softbuffer plus a CPU rasteriser (ruled out by the measurement above);
  uploading a CPU-rendered frame to a Metal texture (fast to present, but two renderers to keep);
  cosmic-text with swash (CPU only).
- **Notes:** vello 0.12 needs Rust 1.89 and parley 0.13 needs 1.88, both above the workspace's
  declared `rust-version = "1.85"`. The Nix toolchain is newer so it builds, but the declared MSRV
  is no longer true for `edom-shell`. vello is built with area antialiasing only
  (`AaSupport::area_only`), which compiles fewer shaders at startup.

## B-2 Two render paths: window surface, and offscreen with readback

- **Date:** 2026-11-14
- **Context:** The bench and the tests call `Renderer::render(&Editor, &mut Frame)` with no window
  and expect pixels. The window must not pay for a readback.
- **Decision:** One scene builder (`view.rs`, CPU only) feeds two paths in `gpu.rs`.
  - Window: `Renderer::render_to_surface` has vello render into an intermediate `Rgba8Unorm`
    texture and blits it to the swapchain drawable. vello renders with compute shaders and
    cannot target the drawable directly; the blit is vello's own `util::RenderSurface` design.
    Nothing is read back.
  - Offscreen: `Renderer::render` has vello render into a texture, waits for the GPU, copies the
    texture to a mapped buffer and converts it to `0x00RRGGBB` in the `Frame`.
  `RenderTimings` (from `Renderer::last_timings` or `try_render`) splits a frame into `scene`
  (parley layout and scene encoding, CPU), `submit` (vello resolving the scene and submitting GPU
  work, CPU), `gpu` (waiting for the GPU to finish, offscreen only), `readback` (offscreen only),
  and `acquire`/`present` (window only). `Renderer::build_scene` runs the CPU part alone.
- **No GPU:** `Renderer::try_new` returns `RenderError::NoAdapter`. `Renderer::new` keeps its
  signature and panics with a message naming `try_new`. GPU tests share one renderer; without an
  adapter each prints `SKIPPED <test>: no usable GPU adapter` and passes. Layout, cursor, scroll
  and cache tests run against the scene builder and need no GPU.
- **Alternatives:** lazy GPU initialisation inside `render` (hides the failure until the first
  frame); a CPU fallback renderer for headless use (two renderers whose output would differ).

## B-3 Present mode: immediate, one frame in flight

- **Date:** 2026-11-14
- **Context:** Under vsync (FIFO) a frame waits for the display's refresh, up to 8.3 ms at 120 Hz,
  and acquiring a drawable can block when frames are produced faster than they are shown.
- **Decision:** The default is `PresentMode::Immediate` (wgpu `AutoNoVsync`, which on Metal turns
  off `displaySyncEnabled`), with `desired_maximum_frame_latency = 1`. `--vsync` selects FIFO for
  comparison. The loop only draws on change, so this does not spin the GPU.
- **What the bench measures:** `input_to_present` ends when the drawable has been handed to the
  window system, which is before the GPU has finished the frame. The bench therefore also blocks
  on the device after each measured frame and reports `gpu_done_*` (key to GPU finished). Neither
  includes the window server's compositing or the panel's scan-out, which a process cannot observe.
- **Alternatives:** FIFO by default (smoother for animation, which the shell does not have yet).

## B-4 Layout: one parley layout per line, cached by content

- **Date:** 2026-11-14
- **Decision:** Only visible lines are laid out. Each line is a separate single-line parley
  `Layout`, cached in a map keyed by the line's text together with its glyphs already encoded as a
  vello scene fragment. A frame appends the cached fragments at their row positions. A keystroke
  shapes one line; cursor movement shapes none. The cache drops entries not used by the current
  frame once it holds more than 4096 lines, and is cleared when the scale factor, font size or
  theme changes. The `FontContext` and `LayoutContext` live as long as the renderer.
- **Consequences:** Rows are a fixed line height taken from the primary font, so a fallback font
  with taller metrics does not move the baseline. Long lines scroll horizontally (the whole view)
  instead of wrapping. Tabs are expanded to spaces at 8-column stops before shaping, because the
  font has no tab glyph. Bidirectional text is shaped and drawn by parley, and the cursor uses
  parley's caret position.
- **Alternatives:** one layout for the whole buffer (re-shapes everything on each keystroke);
  soft wrapping (needs visual-line cursor movement the core does not have).
- **Known cost:** the facade's `Buffer::text()` clones the buffer and the view scans it for line
  starts on every frame. That is linear in buffer size and wants a line-indexed API on the rope.

## B-5 Key translation

- **Date:** 2026-11-14
- **Context:** Protocol §10 folds shift into printable characters. On macOS, Option composes
  characters (Option-b is `∫`).
- **Decision:** `keys::chord_from_key(logical, unmodified, mods)` is a pure function over the
  pieces of a winit key event. The window is created with `OptionAsAlt::Both`, so macOS does not
  compose with Option and winit reports the key with only shift applied; that should give `M-<`
  for Option-Shift-comma on any layout (not yet tried on a physical keyboard). As a second line of defence, when Option is held and the
  layout key is outside ASCII but the unmodified key is ASCII, the unmodified key is used with
  shift kept as a modifier (`M-S-,`). Shift is dropped from a character the layout already
  shifted (`C-?`, not `C-S-?`). Shift+space with no other modifier is plain `SPC`, so holding
  shift across a space while typing capitals still inserts the space.
- **All typing goes through the keymap:** the shell ignores winit's `text` and never inserts
  characters itself. IME is not enabled and dead-key composition is not handled; a dead key
  produces no chord.
- **Alternatives:** a US-layout table for shifted punctuation under Option (wrong on other
  layouts); using winit's `text` for unmodified keys (a second input path beside the keymap).

## B-6 The event loop sleeps; bench keys take the real path

- **Date:** 2026-11-14
- **Decision:** `ControlFlow::Wait`. A frame is requested after a key, a resize, a scale change,
  or a Lisp wake-up that changed a fingerprint of what the renderer reads (buffer revision, point,
  message, pending keys). The Lisp host's waker posts one coalesced user event through
  `EventLoopProxy`; the handler calls `Session::pump`. Frames are drawn in `RedrawRequested`, so
  several keys arriving before a frame share it and `FrameTiming::input_at` is the earliest.
  `--bench-keys` injects chords from inside the same loop into the function real key events call
  after translation, one per presented frame or at `--bench-interval-ms`. The bench fails with a
  message, instead of hanging, if no frame is presented for 5 s (for example an occluded window).
- **Not covered by the bench:** winit's event delivery and key translation, since a synthetic
  winit key event cannot be constructed.

## SHELL-0001 A panic in an event handler is logged and said, not fatal

- **Date:** 2026-11-20
- **Context:** a panic while handling a key reached winit's AppKit callback, which cannot
  unwind, and aborted edom with every unsaved buffer; started from the Finder, its standard
  error goes nowhere, so the message was lost too.
- **Decision:** a panic hook appends each panic, its thread and a backtrace to
  `~/Library/Logs/edom/edom-shell.log`. The window and wake handlers catch a panic, say in
  the echo area that an internal error was logged and where, and go on.
- **Alternatives:** aborting (loses work); restarting edom (loses state the session file
  does not keep).

## SHELL-0002 Every handler is guarded; repeated panics degrade the window; a panic pauses saving

- **Date:** 2026-11-20
- **Context:** on 2026-11-20 a restored session (a 3.5 MB file of one line) panicked in every
  frame. SHELL-0001 caught each panic, then asked for a redraw, which panicked again: the
  window stayed blank, a backtrace was captured and written on the main thread each time,
  and the log grew to 1.8 MB in minutes. Only the window and wake handlers were caught;
  the clock, a held key's repeat, the script runner, the session's save, `about_to_wait`
  and `resumed` (the session's restore) were not, and a panic there aborted edom. And a
  caught panic can leave the editor half changed, which the next idle save wrote over the
  session file.
- **Decision:**
  - **One guard.** Every `ApplicationHandler` method (`new_events`, `resumed`,
    `user_event`, `window_event`, `about_to_wait`, `exiting`) runs through
    `App::guarded(site, ..)`, and so do the parts of the clock on their own (the engine's
    deadline, the session's save, auto-save, a held key's repeat, the script runner), the
    session's restore, and each step after the loop ends (the quit's save, the history and
    picks writers, the undo-history writer). A panic is caught, counted for its site
    (`panics::Guard`), said in the echo area with where it was logged, and the loop goes on.
    `about_to_wait` that panics still quits when asked and still sleeps.
  - **No redraw loop.** A panic while drawing never asks for another frame; other sites
    ask for one so that the echo area shows the message.
  - **The log** (`shell/src/panics.rs`): the hook knows the site the loop was in (a
    thread-local) and the line that panicked. The first panic of a place gets a backtrace,
    captured unresolved; the next hundred get one line, then one in a hundred. A panic in a
    guarded site is formatted on the main thread and written, its backtrace resolved, by
    the thread `edom-panic-log` (a queue of 256; more are counted as dropped and the count
    written); one outside a guarded site, which may end the process, is written at once.
    The file is kept under 1 MiB: past it, it becomes `edom-shell.log.1` (replacing the
    older one) and a new one starts. The default hook's report on standard error is once
    per place.
  - **Degraded mode.** Five panics within ten seconds (`DEGRADED_AFTER`,
    `DEGRADED_WINDOW`), at any sites, put the window in degraded mode: frames are a notice
    drawn from an editor of its own (`notice_editor`, through
    `Engine::render_editor_to_surface`), so that whatever in the session keeps failing is
    not drawn; keys answer the notice and reach nothing else: `s` saves every buffer with
    unsaved changes (`Editor::save_all_file_buffers`, each in its own `catch_unwind`) and
    restarts, `c` goes on as before, `q` quits. Frames are not opened or closed meanwhile.
    If the notice itself panics, nothing more is drawn and the window's title says what to
    press. The same save-and-restart is the command `save-buffers-restart-edom`.
  - **Saving pauses after a caught panic** (`Editor::pause_saving`): no idle save of the
    session, no undo history written, until `M-x resume-automatic-saving`
    (`Editor::session_saving_allowed`). The quit then writes the session beside the file,
    as `session.sexp.unsaved-<time>` (the newest three are kept), not over it; a session
    that cannot even be taken is not written. The next start restores the session as it was
    before the panics. Auto-save goes on (FILES-0018): it never writes over a file of the
    owner's. The mode line says `saving paused` (a click resumes).
- **Alternatives:** restarting edom by itself after a panic (loses the state the session
  does not keep, and loops if the session is what panics); aborting after N panics (loses
  unsaved buffers); keeping a redraw after a redraw panic but throttled (still spins and
  logs); asking at quit whether to save over the file (the window may be what fails, and
  the side file loses nothing).
- **Tested:** `shell/src/panics.rs` (the guard's counting and degrading, the log's lines
  and its turning over, sites), `shell/src/session.rs`
  (`after_a_caught_panic_the_session_is_not_saved_over`, with a panic injected),
  `shell/src/app.rs` (the notice), `core/tests/data_safety.rs`.

## SHELL-0003 A start that did not finish leads to safe mode

- **Date:** 2026-11-20
- **Context:** after the crash of 2026-11-20 every start restored the session that broke
  drawing; started from the Finder, there was no way to pass `--no-session`.
- **Decision:**
  - **The marker.** A run with a session writes `starting` beside the session file before
    the init files load, says in it how far it got (`init`, `restore`, `drawing`) and how
    many starts in a row did not finish, and removes it when its first frame is drawn (or
    built for an occluded window). A marker found at launch means the last start never got
    there: it crashed, hung, or drew nothing until it was quit.
  - **Safe mode** follows such a start, an Option key held at launch
    (`edom_webview::option_key_held`, NSEvent's modifier flags, in the glue module), or
    `--safe`. The session is not restored, and not saved over until it has been: `M-x
    session-restore` brings all of it back (saving then goes on), `M-x
    session-restore-workspace` one workspace at a time beside what is open (to find the one
    that fails; saving waits), and `M-x resume-automatic-saving` makes what is open the
    session. Files named on the command line are opened.
  - **Init files** still load, and the packages they enable: a crash there happens in the
    Lisp process, which edom survives (it runs without Lisp), and they are what the owner
    needs to work in safe mode. Only when the last start stopped while loading them
    (`init`) are they left out too (`skip_init`).
  - **Obvious:** the echo area says why and how to restore (`startup::message`, set last
    so it is what shows), standard error too, and the mode line says `safe mode` (a click
    runs `session-restore`).
- **Alternatives:** safe mode only after two unfinished starts (one crash at the same place
  is reason enough, and leaving safe mode is one command); leaving init out always (the
  owner's keys are gone exactly when they are needed); a dialog before the window (AppKit
  modal panels from winit's loop need more glue).
- **Tested:** `shell/src/startup.rs` (the marker, the count, the choice and the message),
  `shell/src/session.rs` (`safe_mode_leaves_the_session_file_until_it_is_restored`),
  `core/tests/data_safety.rs` (the mode line).

## SHELL-0004 The last window's close button asks; safe mode is said last whatever else failed

- **Date:** 2026-11-21
- **Context:** the specification (`spec/shell/app.md`) found the last frame's close button
  ending the loop at once (WIN-0018: "the close button quits, as it did"), so unsaved
  changes were kept only by auto-save and the session, while Command-q goes through
  `save-buffers-kill-terminal`, which asks. And a safe start without Lisp showed the Lisp
  message, set after safe mode's, so the owner did not see that the session was left out.
- **Decision:** the last frame's close button runs `save-buffers-kill-terminal`, as Emacs's
  `handle-delete-frame` runs `save-buffers-kill-emacs` for the last frame; its quit ends
  the loop at the next `about_to_wait`. In degraded mode (SHELL-0002) the close button
  still quits at once. At a start the messages are said in one order
  (`startup::start_messages`): the init files', then why there is no Lisp, then safe
  mode's, so safe mode is what the echo area shows and the others are in `*Messages*`.
  This revises WIN-0018's close button.
- **Alternatives:** a native "unsaved changes" sheet (AppKit glue for one question the
  minibuffer already asks); keeping the close button's quit and relying on auto-save (the
  session keeps fileless buffers, not unsaved file edits past the last auto-save).
- **Tested:** `shell/src/app.rs::tests::the_last_frames_close_button_asks_about_unsaved_changes`,
  `shell/src/startup.rs::tests::safe_mode_is_said_last_even_without_lisp`.

## SHELL-0005 Quits from outside go through edom's quit; messages go through one queue

- **Date:** 2026-11-22
- **Context:** the third hardening pass (`spec/shell/app.md` D32 to D35) found that a log
  out, a restart, the Dock's Quit and `SIGTERM`/`SIGHUP` ended edom without the steps
  after the loop (session, histories, saves in flight, undo histories), and that any
  crate's `eprintln!` could panic on a broken stderr or block the editor's thread on a full
  pipe.
- **Decision:** signals are handled in the POSIX glue module (`terminal/src/sys.rs`,
  `on_quit_signals`): the handler writes the signal's number to a non-blocking socket, a
  thread posts `Wake::Signal`, and the loop auto-saves every modified buffer and quits
  without questions (`Editor::begin_system_quit(false)`), with status 130 for `SIGINT`. A
  quit macOS asks for reaches a method `applicationShouldTerminate:` added to winit's
  delegate (`webview/src/mac.rs`, `on_system_quit`), which answers `NSTerminateLater`; the
  loop auto-saves, then asks as `save-buffers-kill-terminal` does; a no answers NO, a yes
  runs the after-loop steps and answers YES from the run loop (winit's handler cannot be
  entered twice, and AppKit ends the process once it has the answer). Every message of
  the linked crates goes through `edom_protocol::log`: a queue of 1,000 lines written by a
  thread of its own, the oldest dropped and counted. The auto-save writer catches a panic
  of a write and counts it a failure; `auto_save_finish` waits up to 5 s for it at a quit.
- **Alternatives:** the `signal-hook` crate (a new dependency, for three signals the glue
  module handles in forty lines); answering `NSTerminateCancel` and quitting by edom's own
  path (stops every log out, which the owner must then start again); `eprintln!` behind a
  non-blocking stderr (`O_NONBLOCK` on a descriptor shared with the terminal changes it
  for the shell edom was started from too).
- **Tested:** `terminal/src/sys.rs::signal_tests::a_quit_signal_wakes_the_listener_and_does_not_end_the_process`,
  `core/tests/data_safety.rs::a_quit_from_outside_auto_saves_before_it_asks_or_goes`,
  `protocol/src/log.rs::tests::a_stalled_standard_error_never_holds_up_who_says_a_message`,
  `lisp-host/src/child.rs::tests::the_runtimes_output_is_read_to_its_end_in_lines_of_bounded_length`.
  The AppKit reply itself is not checked: only a windowed run with a log out could.

## SHELL-0006 Secure input for terminal passwords and secret page fields; VoiceOver through the view's own setters

- **Date:** 2026-11-24
- **Context:** `spec/shell/app.md` D39 and D40, `spec/web/browser-security.md` D36: a
  password typed into a terminal (`sudo`, `ssh`, `read -s`) or into a page's field masked
  with `-webkit-text-security` went through the event stream with secure event input off,
  and VoiceOver read nothing of a frame.
- **Decision:** the shell's one switch for secure event input (`sync_secure_input`) also
  turns it on while the terminal the window with the keyboard shows reads a password (its
  pty's echo off with canonical input on, TERM-0052) and while the page with the keyboard
  has a secret's field focused (the page's script adds a flag to its `focus` message, from
  the same test that keeps such a field's value out of the mirror). Every enable stays
  balanced by the glue's one flag. For VoiceOver, the window's view (winit's) is made an
  accessibility element through the setters NSView has for that, with no subclass and no
  new dependency (AccessKit is not in the lock file): a text area whose value is the lines
  around point (`Editor::accessible_view`), with the selection and insertion point, and
  two `NSAccessibilityElement` children, the mode line and the echo area; a secret prompt
  makes the echo area a secure text field with no value. What changed is set again after
  each change the engine makes, only while VoiceOver is on, and VoiceOver is told (value,
  selection, focus when the buffer changes, an announcement for each message and prompt).
- **Alternatives:** AccessKit through winit's `accesskit` feature (a new dependency of
  some size, and its macOS adapter wants to own the view's accessibility); a subclass of
  winit's view in the glue (winit makes the view; replacing its class is more invasive
  than the setters); polling the terminal's settings on the editor's thread (a system call
  per frame); exposing the whole buffer (a large file copied at every key).
- **Limits:** only the text around point (100 lines each way, 64 Ki characters) is the
  text area's value; VoiceOver's own line and word navigation over it needs the
  parameterised attributes (`AXStringForRange`, `AXLineForIndex`, ...), which setters
  cannot give; frames of the rows are approximate; Zoom's follow-the-cursor is not served
  while VoiceOver is off.
- **Tested:** `shell/src/app.rs::tests::secure_input_is_wanted_while_the_focused_terminal_reads_a_password`,
  `core/tests/terminal.rs::a_password_read_in_the_watched_terminal_is_reported`,
  `core/tests/web.rs::a_focused_secret_field_of_the_page_with_the_keyboard_wants_secure_input`,
  `core/tests/accessibility.rs` (what is exposed). The AppKit side is not checked by a test:
  only a run with VoiceOver on could.

## SHELL-0007 Failures that lose state are shown in edom; the trust and grants files are merged on write

- **Date:** 2026-11-24
- **Context:** the seventh hardening pass (`spec/shell/app.md` R115, D43) found that the
  failures that lose or stop keeping the owner's state (the session, an undo history, the
  picks or a history not written; a run without the one-edom lock; no panic log; quits
  not caught) were said only on standard error, which an app started from the Finder does
  not have, and that two runs without the lock wrote their in-memory trust and grants over
  each other's, so a directory the owner stopped trusting in one was written back by the
  other.
- **Decision:** such a failure is said through `edom_protocol::log::lost(kind, line,
  shown)`: `line` goes to standard error as before, and `shown`, the first of its kind
  this run, waits on a queue of at most 32 (`LOST_WAITING`) that any thread may add to.
  The shell's tick calls `Editor::show_lost_state`, which puts each waiting message in the
  echo area and `*Messages*`; a failure said before the window exists (the lock) waits for
  it. The trust file and the grants file are merged on every write once the seal is
  ready: the file is read again, this run's changes since it last read or wrote it (what
  it added, what it removed) are applied to what the file holds now, and that is both
  kept in memory and written. A file that does not read at that moment is written as
  before, with what this run holds.
- **Alternatives:** refusing to write trust and grants in a run without the lock (the
  owner's real run when the lock file is broken: then nothing he trusts or revokes would
  be kept, and an untrust not written comes back at the next start); a file lock around
  each write (the runs still write what they hold in memory); a new startup-notes file for
  failures at a quit (written to `~/.edom`, the volume that just failed; left open, see
  D43).
- **Tested:** `core/tests/lost_state.rs::a_file_of_the_owners_state_not_written_is_shown_once_in_the_echo_area_and_messages`,
  `protocol/src/log.rs::tests::a_lost_state_failure_waits_to_be_shown_once_per_kind`,
  `shell/src/panics.rs::tests::no_panic_log_is_shown_in_edom`,
  `core/tests/trust.rs::a_run_writing_the_trust_file_keeps_what_another_run_changed_in_it`,
  `core/tests/grants.rs::a_run_writing_the_grants_file_keeps_what_another_run_changed_in_it`.
  That the tick shows them is checked by reading: only a windowed run could.


## SHELL-0008 The shell's log is its record: every message, and the site data's seals and restores, without browsing data

- **Date:** 2026-11-24
- **Context:** the owner lost a site's data and there was no evidence of what the seal at
  the quit did: its line went to standard error, which goes nowhere in an app started
  from the Dock, and `~/Library/Logs/edom/edom-shell.log` had not been written since
  2026-11-20, because only panics went there and none had happened since (the file was
  also 1.8 MB and mode 0644, from an edom older than R34 and R70).
- **Decision:** every line the shell says, and each lost-state failure, is appended to that
  log through its writer thread, with its time in UTC and every `scheme://` address
  replaced by `<url>`. Each restore at a start and each seal, backup put back or removal at
  a quit writes a record of counts and times: files, bytes, the archive's size, how many
  origins (WebKit's origin directories, counted by their hashed names, never read), the
  wait for WebKit, steady or not, the live folder removed or kept, the backup kept, and at
  a seal how the origins changed since the restore (`origins 46 → 45: 1 gone, 0 new`), so
  a site whose data disappears shows as a count. The quit's record is written by the
  sealing thread itself (the process may end before the writer thread drains) and kept
  beside the archive as `site-data.last-seal` (0600), which the next start's record, shown
  in `*Messages*`, ends with. The log's bound (1 MiB, one `.1`) stays; the `.1` is made
  0600 when it is turned over.
- **Alternatives:** naming the origins that went (the owner would see which site; but which
  sites he visits is browsing data, and the log is plain text outside the sealed store);
  a log of its own for the site data (one file to look in is easier to find); writing
  every `edom_protocol::log` line from every crate (the Lisp runtime's output and other
  crates' messages may carry text a page or a program chose).
