//! [`Engine`]: the facade a front end drives.
//!
//! A front end has four jobs: feed keys ([`Engine::key`]), report its size and scale
//! ([`Engine::resize`]), ask for frames ([`Engine::render_to_frame`] or
//! [`Engine::render_to_surface`]) when [`Engine::needs_redraw`] says so, and call
//! [`Engine::pump`] when the waker it installed with [`Engine::set_waker`] fires. After a key or
//! a pump it takes what commands asked of it with [`Engine::take_requests`]. A front end that
//! has a clock also calls [`Engine::tick`] when the instant [`Engine::next_deadline`] names
//! has come: the engine has no clock and starts no timers.
//!
//! The engine is synchronous and belongs to one thread, like [`Session`]. Only the waker is
//! called from other threads.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use edom_core::EvilState;
use edom_core::{
    BufferId, Editor, KeyChord, KeyOutcome, Position, Role, RuleListEvent, WebCommand, WebEvent,
    WindowId,
};
use edom_lisp_host::{Session, SessionOutcome};

use crate::view::{Hit, Theme};
use crate::which_key::{TimerAction, WhichKeyTimer};

use crate::gpu::{PresentMode, RenderError, WindowSurface};
use crate::render::{RenderTimings, Renderer};
use crate::view::Rect;
use crate::{Frame, FrameTiming, SurfaceTarget};

mod clicks;

/// What commands have asked the front end to do. The engine serves requests it can serve
/// itself (scrolling a page) and passes on the rest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Requests {
    /// A command asked to quit the application. A front end with nothing to quit ignores it.
    pub quit: bool,
    /// The quit is a restart: start the application again once it has gone.
    pub restart: bool,
    /// Take the focused frame into the system's full screen, or out of it.
    pub fullscreen: bool,
}

/// A place for the host to show a web page in: the engine's side of the host interface for
/// web surfaces (`docs/engine.md`, "Web surfaces"). The engine says which surfaces exist
/// and where each belongs; a host that has web views obeys. The list is the whole truth
/// each time it is asked for: a surface no longer in it is to be destroyed.
/// A share for the host to start ([`Engine::take_share_requests`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareOrder {
    pub request: edom_core::ShareRequest,
    /// Where to anchor the share picker, in pixels of the last frame.
    pub anchor: Rect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WebSurface {
    /// Names the surface for as long as it exists. There is one per page buffer, whatever
    /// number of windows show the buffer.
    pub id: u64,
    /// The page buffer whose page it shows.
    pub buffer: BufferId,
    /// Which of the editor's windows it is shown in: the selected window if that shows
    /// the buffer, or else the first window of the current workspace that does. Every
    /// other window on the buffer draws the page's mirror with the built-in renderer. 0
    /// while not visible.
    pub window: WindowId,
    /// The editor's frame (OS window) it is shown in (WIN-0018); `rect` and `clip` are
    /// in that frame's pixels.
    pub frame: edom_core::FrameId,
    /// Where it belongs, in pixels of the last frame: the box of that window's buffer,
    /// inside its padding and above its mode line. Meaningless while not visible.
    ///
    /// While something below the windows (the which-key panel, a prompt's candidates)
    /// has taken the bottom of the window area for a moment, the surface keeps the size
    /// it had before, from the top-left corner of its now shorter box, and only `clip`
    /// of it is to be shown (WV-0023): a web view made shorter lays its page out again.
    pub rect: Rect,
    /// The part of `rect` to show: the box of the window's buffer as the last frame drew
    /// it. The same as `rect` but while a panel is up.
    pub clip: Rect,
    /// Where the engine draws over the windows of its frame (a prompt's box, the which-key
    /// panel), in the same pixels: the surface is to have holes there
    /// (spec/engine/faces-themes.md#R89).
    pub over: [Option<Rect>; 2],
    /// Whether it is to be shown. A page whose buffer is in no window of a workspace a
    /// frame shows is kept, hidden.
    pub visible: bool,
    /// Whether the page has the keyboard: keys edom does not keep go to this surface.
    pub has_keys: bool,
    /// The surface is a PDF buffer's, for the host's PDF view, not a web page's
    /// ([`Engine::take_pdf_commands`]). It never has the keyboard.
    pub pdf: bool,
}

/// A frame the engine drew.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Drawn {
    /// When the frame was drawn and which input it answers.
    pub timing: FrameTiming,
    /// The renderer's split of the frame's cost.
    pub render: RenderTimings,
}

/// A [`Session`] and a [`Renderer`] behind the interface a front end needs.
pub struct Engine {
    session: Session,
    renderer: Renderer,
    /// Size of the drawing area in physical pixels.
    size: (u32, u32),
    /// Arrival time of the earliest input not yet shown in a frame.
    input_at: Option<Instant>,
    /// Fingerprint of the editor state in the last frame drawn.
    shown: Option<u64>,
    /// A frame is due whatever the fingerprint says: a key was handled or the size changed.
    redraw: bool,
    /// A command asked to quit and the front end has not taken the request yet.
    quit: bool,
    /// The quit asked for is a restart.
    restart: bool,
    /// A fullscreen toggle asked for and not yet taken by the front end.
    fullscreen: bool,
    /// Whether the front end has been woken and has not pumped since.
    wake_posted: Arc<AtomicBool>,
    /// The pause before the which-key panel.
    which_key: WhichKeyTimer,
    /// The blinking cursor (`blink-cursor-mode`, R90): the last key, click or scroll,
    /// which its pause starts from; whether the front end has the keyboard; whether the
    /// renderer was last told the cursor is lit; and the latest time the engine was told.
    blink_from: Instant,
    has_keyboard: bool,
    cursor_lit: bool,
    clock: Instant,
    /// The window a trackpad last scrolled, and the pixels scrolled there that did not
    /// make a whole line yet.
    wheel_rest: (WindowId, f32),
    /// The editor's terminals as the renderer was last given them: the grid generation
    /// each snapshot was brought to, the snapshot, and the size the pty was last told.
    terminals: std::collections::HashMap<BufferId, ShownTerminal>,
    /// The editor's theme the renderer's was last set for. A theme a front end sets on the
    /// renderer itself stays until the editor's changes.
    theme_shown: Option<std::sync::Arc<edom_core::ThemeSpec>>,
    /// The editor's font generation the renderer's font was last set for.
    font_shown: Option<u64>,
    /// Where each web page's surface was in the last frame that had the window area at
    /// its full height ([`WebSurface::rect`]).
    web_rest: std::collections::HashMap<BufferId, WebRest>,
    /// A border between windows being dragged with the mouse (decision 0023).
    borders: crate::border::BorderDrag,
    /// Where the main button went down on text, while it is held: dragging from there
    /// selects, as visual state does (EN-0019).
    text_drag: Option<TextDrag>,
    /// The link of a terminal's text the main button went down on, until the pointer moves
    /// to another character or the button comes up, which opens it (TERM-0055).
    pressed_link: Option<edom_core::TerminalLink>,
    /// The size, fingerprint and redraw flag of the frames not drawn now (WIN-0018); the
    /// fields above are those of the renderer's frame.
    parked: std::collections::HashMap<edom_core::FrameId, ParkedFrame>,
}

/// A press of the main button on a buffer's text, held (EN-0019).
#[derive(Debug, Clone, Copy)]
struct TextDrag {
    node: edom_core::NodeId,
    anchor: usize,
}

/// What the engine keeps of a frame it is not drawing now ([`Engine::use_frame`]).
#[derive(Debug, Clone, Copy)]
struct ParkedFrame {
    size: (u32, u32),
    shown: Option<u64>,
    redraw: bool,
}

impl Default for ParkedFrame {
    fn default() -> ParkedFrame {
        ParkedFrame {
            size: (0, 0),
            shown: None,
            redraw: true,
        }
    }
}

/// A web surface's place in a frame with nothing below the windows but the echo area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WebRest {
    window: WindowId,
    /// The size of the drawing area then.
    size: (u32, u32),
    /// The window area then: every window's box, mode lines included.
    area: Rect,
    /// The surface's box.
    rect: Rect,
}

/// The smallest rectangle around every window of `frames`: the window area.
fn window_area(frames: &[crate::WindowFrame]) -> Option<Rect> {
    let mut rects = frames.iter().map(|frame| frame.rect);
    let first = rects.next()?;
    let (mut x0, mut y0) = (first.x, first.y);
    let (mut x1, mut y1) = (first.x + first.width, first.y + first.height);
    for rect in rects {
        x0 = x0.min(rect.x);
        y0 = y0.min(rect.y);
        x1 = x1.max(rect.x + rect.width);
        y1 = y1.max(rect.y + rect.height);
    }
    Some(Rect {
        x: x0,
        y: y0,
        width: x1 - x0,
        height: y1 - y0,
    })
}

impl WebRest {
    /// The surface's rectangle in a frame whose window area is `area` and where its box in
    /// `window` is `shown`: the size it had at rest, if only the bottom of the window area
    /// was taken since (by the which-key panel or a prompt's candidates). `None` if
    /// anything else changed, which the surface follows.
    fn kept(&self, window: WindowId, size: (u32, u32), area: Rect, shown: Rect) -> Option<Rect> {
        let rest = self.area;
        let only_shorter = self.window == window
            && self.size == size
            && (area.x, area.y, area.width) == (rest.x, rest.y, rest.width)
            && area.height < rest.height
            && (shown.x, shown.width) == (self.rect.x, self.rect.width)
            && shown.height < self.rect.height;
        only_shorter.then_some(Rect {
            x: shown.x,
            y: shown.y,
            width: self.rect.width,
            height: self.rect.height,
        })
    }
}

/// Lines a step of a mouse wheel scrolls (Emacs scrolls 5 for a notch, Ghostty and
/// Terminal.app 3).
pub const WHEEL_LINES: i64 = 3;

/// How far a wheel or a trackpad turned ([`Engine::wheel_at`]); positive moves the content
/// down, towards the start.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WheelDelta {
    /// A mouse wheel's steps.
    Lines(f32),
    /// A trackpad's (or a smooth wheel's) movement, in frame pixels.
    Pixels(f32),
}

/// A terminal buffer as the renderer has it.
struct ShownTerminal {
    seen: u64,
    snapshot: edom_terminal::GridSnapshot,
    told: Option<(u16, u16)>,
    /// While the buffer is shown rather than the program: the line in the first row.
    top: Option<usize>,
    /// While the buffer is shown: what the snapshot was made from.
    view: Option<edom_core::TerminalView>,
    /// The snapshot's cursor was made a bar (insert state).
    bar: bool,
    /// While the buffer is shown: how many pixels of line `top` are above the box, the
    /// view having been scrolled by pixels (EN-0006).
    offset: f32,
}

impl Engine {
    /// An engine around `session` with a new renderer, or [`RenderError::NoAdapter`] if there
    /// is no usable GPU. The drawing area is empty until [`Engine::resize`].
    pub fn new(session: Session) -> Result<Engine, RenderError> {
        Ok(Engine::with_renderer(session, Renderer::try_new()?))
    }

    /// An engine around `session` that draws with `renderer`.
    pub fn with_renderer(mut session: Session, renderer: Renderer) -> Engine {
        crate::html::install_commands(&mut session.editor);
        Engine {
            session,
            renderer,
            size: (0, 0),
            input_at: None,
            shown: None,
            redraw: true,
            quit: false,
            restart: false,
            fullscreen: false,
            wake_posted: Arc::new(AtomicBool::new(false)),
            which_key: WhichKeyTimer::default(),
            blink_from: Instant::now(),
            // A headless host never has the keyboard; a window's front end says when it
            // does (`set_has_keyboard`).
            has_keyboard: false,
            cursor_lit: true,
            clock: Instant::now(),
            wheel_rest: (0, 0.0),
            terminals: std::collections::HashMap::new(),
            theme_shown: None,
            font_shown: None,
            web_rest: std::collections::HashMap::new(),
            borders: crate::border::BorderDrag::default(),
            text_drag: None,
            pressed_link: None,
            parked: std::collections::HashMap::new(),
        }
    }

    // ----- frames (WIN-0018) -----------------------------------------------------------------

    /// The editor's frame (OS window) the engine works on now: what `resize`, the
    /// renders, clicks, the pointer and `needs_redraw` are about. The first is 1.
    pub fn frame(&self) -> edom_core::FrameId {
        self.renderer.frame()
    }

    /// Work on `frame` from now on: a front end with several OS windows calls this before
    /// it passes on an event of one of them or draws it. Each frame keeps its own size,
    /// scale and the state of its last frame. Cheap when it is the frame already.
    pub fn use_frame(&mut self, frame: edom_core::FrameId) {
        let from = self.renderer.frame();
        if from == frame {
            return;
        }
        let next = self.parked.remove(&frame).unwrap_or_default();
        let old = ParkedFrame {
            size: std::mem::replace(&mut self.size, next.size),
            shown: std::mem::replace(&mut self.shown, next.shown),
            redraw: std::mem::replace(&mut self.redraw, next.redraw),
        };
        self.parked.insert(from, old);
        self.renderer.use_frame(frame);
    }

    /// Forget what is kept of a frame that has gone.
    pub fn forget_frame(&mut self, frame: edom_core::FrameId) {
        self.parked.remove(&frame);
        self.renderer.forget_frame(frame);
    }

    /// The editor's frames whose last drawing no longer shows the editor's state: those a
    /// front end with several OS windows redraws. The frame worked on now is among them
    /// when [`Engine::needs_redraw`] is true.
    pub fn frames_to_redraw(&self) -> Vec<edom_core::FrameId> {
        let editor = &self.session.editor;
        editor
            .frames()
            .into_iter()
            .filter(|frame| {
                if *frame == self.renderer.frame() {
                    return self.needs_redraw();
                }
                let parked = self.parked.get(frame).copied().unwrap_or_default();
                parked.redraw || parked.shown != Some(fingerprint_frame(editor, *frame))
            })
            .collect()
    }

    pub fn session(&self) -> &Session {
        &self.session
    }

    /// The session, to change. [`Engine::needs_redraw`] notices changes to what is on screen.
    pub fn session_mut(&mut self) -> &mut Session {
        &mut self.session
    }

    pub fn editor(&self) -> &Editor {
        &self.session.editor
    }

    pub fn editor_mut(&mut self) -> &mut Editor {
        &mut self.session.editor
    }

    /// The renderer: where the last frame put the cursor, the theme, the cell size.
    pub fn renderer(&self) -> &Renderer {
        &self.renderer
    }

    pub fn renderer_mut(&mut self) -> &mut Renderer {
        &mut self.renderer
    }

    pub fn into_session(self) -> Session {
        self.session
    }

    /// Name of the GPU adapter in use.
    pub fn adapter_name(&self) -> String {
        self.renderer.adapter_name()
    }

    /// Feed one key chord, received now. See [`Engine::key_at`].
    pub fn key(&mut self, chord: KeyChord) -> SessionOutcome {
        self.key_at(chord, Instant::now())
    }

    /// Feed one key chord that the front end received at `received`: the single entry point
    /// for keys, real or synthetic. A frame is due afterwards, and the next one reports
    /// `received` as its [`FrameTiming::input_at`].
    ///
    /// `received` is also the engine's notion of now: a pause that the key starts (before
    /// the which-key panel) runs from it. See [`Engine::next_deadline`].
    pub fn key_at(&mut self, chord: KeyChord, received: Instant) -> SessionOutcome {
        self.input_at.get_or_insert(received);
        self.tell_clock(received);
        self.restart_blink(received);
        self.redraw = true;
        // After `C-h` asked for the which-key panel, `n` and `p` turn its pages, if it
        // has more than one. The key sequence in progress stays as it is.
        if self.which_key.paging() {
            let by = [(KeyChord::char('n'), 1), (KeyChord::char('p'), -1)]
                .into_iter()
                .find_map(|(key, by)| (key == chord).then_some(by));
            if by.is_some_and(|by| self.renderer.turn_which_key_page(by)) {
                return SessionOutcome::Core(KeyOutcome::Pending);
            }
        }
        let outcome = self.session.key_at(chord, received);
        if matches!(&outcome, SessionOutcome::Core(KeyOutcome::Ran { command })
            if matches!(command.as_str(), "evil-next-line" | "evil-previous-line"
                | "evil-next-visual-line" | "evil-previous-visual-line"))
        {
            let window = self.session.editor.selected_window();
            if let Some(row) = self.session.editor.window_scroll_row(window) {
                self.renderer.follow_line_motion(window, row);
            }
        }
        self.serve_requests();
        self.sync_which_key(received);
        self.sync_blink(received);
        outcome
    }

    /// The earliest instant at which the engine has something to do without being given
    /// input: today, show the which-key panel when a key sequence has been left unfinished
    /// for the pause the editor asks for. `None` when there is nothing to wait for.
    ///
    /// The engine has no clock and no timer. A front end reads this after each key, pump
    /// and tick, arranges to be woken then by whatever its host offers, and calls
    /// [`Engine::tick`] with the time. A deadline that is no longer wanted is dropped by
    /// the key that made it moot, so a stale wake-up is harmless: `tick` does nothing.
    pub fn next_deadline(&self) -> Option<Instant> {
        let glide = self.renderer.glide_due();
        let mode_line = self.renderer.mode_line_due();
        // A Lisp timer (decision 0139): its run is sent by the pump that `tick` does then.
        let timer = self.session.editor.next_timer_due();
        // A keyboard macro between two slices goes on at once (spec/input/kmacro.md#R45).
        let kmacro = self.session.editor.kmacro_due().then(Instant::now);
        let blink = self.blink_phase(self.clock).and_then(|phase| phase.next);
        [
            self.which_key.deadline(),
            glide,
            mode_line,
            timer,
            kmacro,
            blink,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// It is `now`, as far as a key, a wheel event, a pump or a tick says.
    fn tell_clock(&mut self, now: Instant) {
        self.clock = self.clock.max(now);
        self.renderer.set_clock(now);
    }

    /// The blinking cursor's phase at `now`, or `None` when it does not blink: the mode
    /// is off or the front end does not have the keyboard (R90).
    fn blink_phase(&self, now: Instant) -> Option<edom_core::blink::BlinkPhase> {
        if !self.has_keyboard {
            return None;
        }
        let blink = self.session.editor.blink_cursor()?;
        Some(blink.phase(self.blink_from, now))
    }

    /// A key, click or scroll at `now`: the cursor is lit and its pause starts again.
    fn restart_blink(&mut self, now: Instant) {
        self.blink_from = self.blink_from.max(now);
        self.sync_blink(now);
    }

    /// Tell the renderer whether the cursor is lit at `now`; a change asks for a frame.
    fn sync_blink(&mut self, now: Instant) {
        let lit = self.blink_phase(now).is_none_or(|phase| phase.lit);
        if lit != self.cursor_lit {
            self.cursor_lit = lit;
            self.renderer.set_cursor_lit(lit);
            self.redraw = true;
        }
    }

    /// Whether the cursor of the window keys go to is drawn now: `false` only in a dark
    /// spell of the blinking cursor.
    pub fn cursor_lit(&self) -> bool {
        self.cursor_lit
    }

    /// Say whether the front end's window has the keyboard. The cursor blinks only while
    /// it does; getting it back starts the pause again, as a key does (R90).
    pub fn set_has_keyboard(&mut self, on: bool, now: Instant) {
        self.tell_clock(now);
        self.has_keyboard = on;
        if on {
            self.restart_blink(now);
        } else {
            self.sync_blink(now);
        }
    }

    /// It is `now`: do what was due by [`Engine::next_deadline`]. Returns
    /// [`Engine::needs_redraw`]. Calling it early or with nothing due does nothing.
    pub fn tick(&mut self, now: Instant) -> bool {
        self.tell_clock(now);
        self.sync_blink(now);
        // A view gliding to its first line moves on.
        if self.renderer.glide_due().is_some_and(|due| now >= due) {
            self.redraw = true;
        }
        // A mode line's clock moved on: a command's time, a job's shimmer.
        if self.renderer.mode_line_due().is_some_and(|due| now >= due) {
            self.redraw = true;
        }
        let status = self.session.editor.which_key_status();
        let action = self.which_key.fire(status, now);
        self.apply_which_key(action);
        if self
            .session
            .editor
            .next_timer_due()
            .is_some_and(|due| now >= due)
            || self.session.editor.kmacro_due()
        {
            return self.pump_at(now);
        }
        self.needs_redraw()
    }

    /// Whether the which-key panel is up.
    pub fn which_key_visible(&self) -> bool {
        self.which_key.visible()
    }

    /// Follow the editor's which-key status after a key or a command at `now`.
    fn sync_which_key(&mut self, now: Instant) {
        let status = self.session.editor.which_key_status();
        let action = self.which_key.observe(status, now);
        self.apply_which_key(action);
    }

    fn apply_which_key(&mut self, action: TimerAction) {
        match action {
            TimerAction::Keep => {}
            TimerAction::Hide => {
                self.renderer.set_which_key(None);
                self.redraw = true;
            }
            // The one place the list of keys is computed: when it is about to be shown.
            TimerAction::Show => {
                let which = self.session.editor.which_key();
                if which.is_none() {
                    self.which_key.hidden();
                }
                self.renderer.set_which_key(which);
                self.redraw = true;
            }
        }
    }

    /// Feed one click at (`x`, `y`) of the last frame, in frame pixels. A click in a window
    /// that is not the selected one selects it first. A click on a link of a page follows
    /// it (the command `follow-link`, as `RET` on the link would); a click on text puts
    /// point there, and one on a link of a terminal's text opens it when the button comes up
    /// ([`Engine::text_drag_release`]). Returns the outcome of the command if one ran.
    pub fn click(&mut self, x: f32, y: f32) -> Option<SessionOutcome> {
        self.click_at(x, y, Instant::now())
    }

    /// [`Engine::click`] for a click the front end received at `received`.
    pub fn click_at(&mut self, x: f32, y: f32, received: Instant) -> Option<SessionOutcome> {
        self.tell_clock(received);
        self.restart_blink(received);
        self.pressed_link = None;
        let hit = self.hit(x, y)?;
        let link = self.terminal_link_under(x, y);
        self.redraw = true;
        let editor = &mut self.session.editor;
        if editor.minibuffer().is_some() {
            return None;
        }
        // The window under the pointer becomes the one keys go to, and its point the
        // buffer's point, before point is put anywhere.
        if let Some(window) = self.renderer.window_at(x, y) {
            if window != editor.selected_window() && editor.select_window(window).is_err() {
                return None;
            }
        }
        self.text_drag = None;
        match hit {
            Hit::Text { node, offset } => {
                // A click leaves a selection made by dragging, or with `v`, as a click
                // leaves the region in Emacs; a drag from here makes a new one (EN-0019).
                if editor.evil_state().is_some_and(|state| state.is_visual()) {
                    editor.evil_set_state(EvilState::Normal);
                }
                self.pressed_link = link;
                if editor.set_position(Position::new(node, offset)).is_ok() {
                    self.text_drag = Some(TextDrag {
                        node,
                        anchor: offset,
                    });
                }
            }
            Hit::Content {
                text: Some((node, offset)),
                ..
            } => {
                let _ = editor.set_position(Position::new(node, offset));
            }
            // A part of a mode line or a mark of the row of workspaces (clicks.rs).
            Hit::Chrome { .. } => return self.click_chrome(x, y, received),
            _ => {}
        }
        let Hit::Content { element, .. } = hit else {
            return None;
        };
        let link = editor
            .tree()
            .ancestors(element)
            .find(|node| node.role() == Some(Role::Link))
            .map(|node| node.id())?;
        editor.set_focus(link).ok()?;
        let outcome = self.session.run_command("follow-link", None);
        self.serve_requests();
        self.sync_which_key(received);
        Some(outcome)
    }

    /// Feed a turn of the mouse wheel or a trackpad scroll at (`x`, `y`) of the last
    /// frame, in frame pixels, received now. See [`Engine::wheel_at_time`].
    pub fn wheel_at(&mut self, x: f32, y: f32, delta: WheelDelta) -> bool {
        self.wheel_at_time(x, y, delta, Instant::now())
    }

    /// Feed a turn of the mouse wheel or a trackpad scroll at (`x`, `y`) of the last
    /// frame, in frame pixels, that the front end received at `received`: `delta` as the
    /// window system gave it (positive moves the content down, towards the start, as on
    /// macOS). The window under the pointer is scrolled, not the selected one.
    ///
    /// A trackpad's pixels move the view by those pixels (EN-0006): a buffer of lines from
    /// its pixel position, the editor's first line following whenever a line is crossed
    /// ([`Editor::scroll_window_lines`], which drags point along as Emacs does); a
    /// terminal's buffer or scrollback the same way through [`Editor::terminal_wheel`].
    /// A wheel's steps scroll [`WHEEL_LINES`] lines each, and the view glides there. A
    /// terminal whose program takes the wheel (mouse reporting, the alternate screen) gets
    /// one step per whole line of pixels added up. Returns whether anything moved or was
    /// sent.
    pub fn wheel_at_time(&mut self, x: f32, y: f32, delta: WheelDelta, received: Instant) -> bool {
        let Some(window) = self.renderer.window_at(x, y) else {
            return false;
        };
        self.tell_clock(received);
        self.restart_blink(received);
        let Some(buffer) = self.session.editor.window_buffer(window) else {
            return false;
        };
        let moved = match delta {
            WheelDelta::Pixels(pixels) => {
                self.wheel_rest.0 = window;
                if self.session.editor.is_terminal(buffer) {
                    self.terminal_pixels(window, buffer, x, y, -pixels)
                } else {
                    self.scroll_pixels(window, buffer, -pixels)
                }
            }
            WheelDelta::Lines(steps) => {
                self.wheel_rest = (window, 0.0);
                let lines = (-steps * WHEEL_LINES as f32).round() as i64;
                lines != 0 && self.scroll_lines(window, buffer, lines, x, y)
            }
        };
        if moved {
            self.redraw = true;
            self.serve_requests();
        }
        moved
    }

    /// Scroll a window that is not a terminal by `pixels` (positive: towards the end).
    fn scroll_pixels(&mut self, window: WindowId, buffer: BufferId, pixels: f32) -> bool {
        let editor = &mut self.session.editor;
        // Rows in visual-line-mode (EN-0007): the editor's scroll position counts them.
        let (Some(core_top), Some(lines), Some(_)) = (
            editor.window_scroll_row(window),
            editor.window_scroll_rows(window),
            editor.buffer(buffer),
        ) else {
            return false;
        };
        let before = self.renderer.scroll_y(window);
        let Some(target) = self.renderer.scroll_pixels(window, pixels, lines, core_top) else {
            // No pixel position (a page, or a window not drawn yet): whole lines.
            return self.scroll_rest(window, buffer, pixels, 0.0, 0.0);
        };
        if target != core_top {
            let editor = &mut self.session.editor;
            editor.scroll_window_lines(window, target as i64 - core_top as i64);
            match editor.window_scroll_row(window) {
                Some(now) if now != target => self.renderer.snap_scroll(window, now),
                _ => {}
            }
        }
        self.renderer.scroll_y(window) != before
    }

    /// Pixels where a view cannot take them: added up, a line at a time (towards the end
    /// when positive) for each whole line of a cell's height.
    fn scroll_rest(
        &mut self,
        window: WindowId,
        buffer: BufferId,
        pixels: f32,
        x: f32,
        y: f32,
    ) -> bool {
        let line = self.renderer.terminal_cell_size().1.max(1) as f32;
        if self.wheel_rest.0 != window {
            self.wheel_rest = (window, 0.0);
        }
        self.wheel_rest.1 += pixels;
        let whole = (self.wheel_rest.1 / line).trunc();
        self.wheel_rest.1 -= whole * line;
        whole != 0.0 && self.scroll_lines(window, buffer, whole as i64, x, y)
    }

    /// Scroll `window` by whole `lines`: a terminal through [`Editor::terminal_wheel`],
    /// any other buffer as Emacs does; the view glides to the new first line.
    fn scroll_lines(
        &mut self,
        window: WindowId,
        buffer: BufferId,
        lines: i64,
        x: f32,
        y: f32,
    ) -> bool {
        if !self.session.editor.is_terminal(buffer) {
            return self.session.editor.scroll_window_lines(window, lines);
        }
        let (cell, pixel) = self.terminal_cell_at(window, x, y);
        let top = self.terminals.get(&buffer).and_then(|shown| shown.top);
        let editor = &mut self.session.editor;
        let now = editor.terminal_wheel(buffer, lines, cell, pixel, top);
        if let Some(shown) = self.terminals.get_mut(&buffer) {
            if now.is_some() {
                shown.top = now;
            }
            shown.offset = 0.0;
        }
        true
    }

    /// The cell and the pixel of `window`'s terminal grid under (`x`, `y`).
    fn terminal_cell_at(&self, window: WindowId, x: f32, y: f32) -> ((u16, u16), (u32, u32)) {
        let (cell_w, cell_h) = self.renderer.terminal_cell_size();
        let pane = self
            .renderer
            .terminal_panes()
            .iter()
            .find(|pane| pane.window == window)
            .copied();
        pane.map_or(((0, 0), (0, 0)), |pane| {
            let px = (x - pane.grid.x as f32).max(0.0) as u32;
            let py = (y - pane.grid.y as f32).max(0.0) as u32;
            let col = (px / cell_w.max(1)).min(u32::from(pane.cols.saturating_sub(1)));
            let row = (py / cell_h.max(1)).min(u32::from(pane.rows.saturating_sub(1)));
            ((col as u16, row as u16), (px, py))
        })
    }

    /// Scroll a terminal's window by `pixels` (positive: towards the end): its view by
    /// pixels if the wheel scrolls a view of it ([`Editor::terminal_wheel_view`]), its
    /// program by whole lines otherwise.
    fn terminal_pixels(
        &mut self,
        window: WindowId,
        buffer: BufferId,
        x: f32,
        y: f32,
        pixels: f32,
    ) -> bool {
        let Some(live) = self.session.editor.terminal_wheel_view(buffer) else {
            return self.scroll_rest(window, buffer, pixels, x, y);
        };
        let Some(shown) = self.terminals.get(&buffer) else {
            return self.scroll_rest(window, buffer, pixels, x, y);
        };
        let cell = self.renderer.terminal_cell_size().1.max(1) as f32;
        let top = shown.top.unwrap_or(live).min(live);
        let from = top as f32 * cell + shown.offset;
        let to = (from + pixels).clamp(0.0, live as f32 * cell);
        let (line, offset) = crate::scroll::split(to, cell);
        let lines = line as i64 - top as i64;
        if lines != 0 {
            let (cell_at, pixel) = self.terminal_cell_at(window, x, y);
            let editor = &mut self.session.editor;
            let now = editor.terminal_wheel(buffer, lines, cell_at, pixel, shown.top);
            let shown = self.terminals.get_mut(&buffer).expect("looked up above");
            match now {
                // Where the view really is: a view of the buffer keeps point in it.
                Some(now) => {
                    shown.top = Some(now);
                    shown.offset = if now == line { offset } else { 0.0 };
                }
                // Back on the live screen.
                None => shown.offset = 0.0,
            }
            return true;
        }
        let shown = self.terminals.get_mut(&buffer).expect("looked up above");
        let moved = shown.offset != offset;
        shown.offset = offset;
        moved
    }

    /// How far `window`'s view is scrolled from the start of its buffer, in frame pixels:
    /// where the last frame showed it, or where the wheel has moved it since. `None` for a
    /// window not drawn or showing a page.
    pub fn scroll_position(&self, window: WindowId) -> Option<f32> {
        let frame = self
            .renderer
            .window_frames()
            .iter()
            .find(|frame| frame.window == window)?;
        if frame.page || frame.web {
            return None;
        }
        let editor = &self.session.editor;
        if editor.is_terminal(frame.buffer) {
            let cell = self.renderer.terminal_cell_size().1 as f32;
            let shown = self.terminals.get(&frame.buffer);
            let top = match shown.and_then(|t| t.top) {
                Some(top) => top,
                None => editor.terminal_view(frame.buffer, None)?.top,
            };
            return Some(top as f32 * cell + shown.map_or(0.0, |t| t.offset));
        }
        self.renderer.scroll_y(window)
    }

    /// Have `wake` called when something has arrived that [`Engine::pump`] should apply: a
    /// message from the Lisp runtime, or a page or stylesheet a fetch thread has finished
    /// with. The front end's job is to get back to the engine's thread and call `pump`.
    /// `wake` is called from other threads; it must be cheap and must not block. Wake-ups
    /// are coalesced: after one call there is no other until the next `pump`.
    ///
    /// A runtime started later (through [`Session::restart_lisp`]) needs the waker set again.
    pub fn set_waker(&mut self, wake: impl Fn() + Send + Sync + 'static) {
        let posted = self.wake_posted.clone();
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if !posted.swap(true, Ordering::AcqRel) {
                wake();
            }
        });
        self.session.editor.set_background_waker(wake.clone());
        // Every runtime wakes the loop, the sandbox's too when it starts later (SEC-0150).
        self.session.set_lisp_waker(wake);
    }

    /// Apply what has arrived without blocking: pending Lisp messages, and pages and
    /// stylesheets that fetch threads have finished with. Returns [`Engine::needs_redraw`]:
    /// whether that changed what is on screen.
    pub fn pump(&mut self) -> bool {
        self.pump_at(Instant::now())
    }

    /// [`Engine::pump`] with the time given, for a front end that keeps its own clock.
    pub fn pump_at(&mut self, now: Instant) -> bool {
        // Clear the flag first so a message arriving during the pump wakes the front end again.
        self.wake_posted.store(false, Ordering::Release);
        self.tell_clock(now);
        self.session.pump();
        self.serve_requests();
        self.sync_which_key(now);
        // Lisp may have turned blink-cursor-mode off in a dark spell.
        self.sync_blink(now);
        self.needs_redraw()
    }

    // ----- web surfaces ----------------------------------------------------------------------

    /// Say that the front end shows web pages in web views of its own. From then on
    /// `browse-url` of an `http:` or `https:` URL makes a page for a web surface; the
    /// front end keeps its views in step with [`Engine::web_surfaces`], obeys
    /// [`Engine::take_web_commands`] and reports back with [`Engine::web_event`]. Without
    /// this (the default) the engine fetches and draws every page itself.
    pub fn set_web_host(&mut self, on: bool) {
        self.session.editor.set_web_host(on);
        self.redraw = true;
    }

    /// The script a web host injects into every page at document start, in a script
    /// world of its own, with a message handler named `edom` for what it posts.
    pub fn web_user_script() -> &'static str {
        edom_core::USER_SCRIPT
    }

    /// The web surfaces there are and where each belongs, as of the last frame of each of
    /// the editor's frames: a page shown in a frame other than the one worked on now is
    /// placed in that frame (`WebSurface::frame`), in its pixels.
    pub fn web_surfaces(&self) -> Vec<WebSurface> {
        let editor = &self.session.editor;
        let owner = editor.web_keys_owner();
        let focused = editor.focused_frame();
        // Each frame decided which window each page's web view goes in and left that
        // window's box empty.
        let drawn: Vec<(edom_core::FrameId, &[crate::WindowFrame])> = self
            .renderer
            .frames()
            .into_iter()
            .filter(|frame| editor.frame_workspace(*frame).is_some() || *frame == self.frame())
            .map(|frame| (frame, self.renderer.frame_window_frames(frame)))
            .collect();
        editor
            .native_surfaces()
            .into_iter()
            .map(|buffer| {
                let found = drawn.iter().find_map(|(id, frames)| {
                    let frame = frames
                        .iter()
                        .find(|frame| frame.web && frame.buffer == buffer)?;
                    Some((*id, frame, window_area(frames)))
                });
                let frame_id = found.map_or(self.frame(), |found| found.0);
                let window = found.map_or(0, |found| found.1.window);
                let clip = found.and_then(|found| found.1.text);
                let kept = found.and_then(|(id, _, area)| {
                    let (clip, area) = clip.zip(area)?;
                    self.web_rest
                        .get(&buffer)?
                        .kept(window, self.frame_size(id), area, clip)
                });
                let nothing = Rect {
                    x: 0,
                    y: 0,
                    width: 0,
                    height: 0,
                };
                WebSurface {
                    id: buffer,
                    buffer,
                    window,
                    frame: frame_id,
                    rect: kept.or(clip).unwrap_or(nothing),
                    clip: clip.unwrap_or(nothing),
                    over: self.renderer.frame_over_windows(frame_id),
                    visible: clip.is_some(),
                    // The keyboard is the focused frame's.
                    has_keys: owner == Some(buffer) && frame_id == focused,
                    pdf: editor.is_pdf(buffer),
                }
            })
            .collect()
    }

    /// The size of a frame's drawing area, as last given to [`Engine::resize`] while it was
    /// worked on.
    pub fn frame_size(&self, frame: edom_core::FrameId) -> (u32, u32) {
        if frame == self.frame() {
            return self.size;
        }
        self.parked.get(&frame).map_or((0, 0), |parked| parked.size)
    }

    /// The window the native view (web view or PDF view) of `buffer` was placed in by the
    /// last frame, if it was placed at all.
    pub fn native_view_window(&self, buffer: BufferId) -> Option<WindowId> {
        self.renderer.frames().into_iter().find_map(|frame| {
            self.renderer
                .frame_window_frames(frame)
                .iter()
                .find(|frame| frame.web && frame.buffer == buffer)
                .map(|frame| frame.window)
        })
    }

    /// The left mouse button went down on the native view of `buffer`, which the host
    /// does not route through [`Engine::click`] because the view takes the click itself:
    /// select the window the view is in, as a click in a window of text does (WV-0061).
    /// Returns whether the selection changed. Nothing changes while a prompt is open.
    pub fn native_view_clicked(&mut self, buffer: BufferId) -> bool {
        let Some(window) = self.native_view_window(buffer) else {
            return false;
        };
        let editor = &mut self.session.editor;
        if editor.minibuffer().is_some() || window == editor.selected_window() {
            return false;
        }
        if editor.select_window(window).is_err() {
            return false;
        }
        // A question the page waited to ask until its window was selected.
        editor.web_ask_waiting();
        self.redraw = true;
        true
    }

    /// Remember where each web surface is in a frame that has the window area at its full
    /// height, for [`WebRest::kept`] in the frames that follow.
    fn note_web_rest(&mut self) {
        let frames = self.renderer.window_frames();
        let Some(area) = window_area(frames) else {
            return;
        };
        let pages = self.session.editor.native_surfaces();
        self.web_rest.retain(|buffer, _| pages.contains(buffer));
        for frame in frames.iter().filter(|frame| frame.web) {
            let Some(rect) = frame.text else {
                continue;
            };
            let kept = self
                .web_rest
                .get(&frame.buffer)
                .and_then(|rest| rest.kept(frame.window, self.size, area, rect));
            if kept.is_none() {
                self.web_rest.insert(
                    frame.buffer,
                    WebRest {
                        window: frame.window,
                        size: self.size,
                        area,
                        rect,
                    },
                );
            }
        }
    }

    /// What commands have asked of the web surfaces since the last call, in order.
    pub fn take_web_commands(&mut self) -> Vec<WebCommand> {
        self.session.editor.take_web_commands()
    }

    /// What the PDF buffers ask of the host's PDF views since the last call, in order
    /// (`edom_core::pdf`). A PDF buffer's surface is listed by [`Engine::web_surfaces`]
    /// with `pdf` set; its view is made by [`edom_core::PdfCommand::Open`].
    pub fn take_pdf_commands(&mut self) -> Vec<edom_core::PdfCommand> {
        self.session.editor.take_pdf_commands()
    }

    /// The shares commands have asked for since the last call, in order, each with where
    /// the host is to anchor the system's share picker (`edom_core::share`, WV-0056).
    pub fn take_share_requests(&mut self) -> Vec<ShareOrder> {
        let requests = self.session.editor.take_share_requests();
        requests
            .into_iter()
            .map(|request| {
                let anchor = self.share_anchor(request.buffer);
                ShareOrder { request, anchor }
            })
            .collect()
    }

    /// Where a share of `buffer` is anchored, in pixels of the last frame: the cursor, when
    /// edom drew it in the selected window on that buffer; else the top middle of the box
    /// of a window that shows the buffer (a web page's or a PDF's, whose cursor is the
    /// view's own); else the middle of the frame.
    fn share_anchor(&self, buffer: BufferId) -> Rect {
        let frames = self.renderer.window_frames();
        let frame = frames
            .iter()
            .find(|frame| frame.selected && frame.buffer == buffer)
            .or_else(|| frames.iter().find(|frame| frame.buffer == buffer));
        let native = self.session.editor.native_surfaces().contains(&buffer);
        if let Some(frame) = frame.filter(|frame| frame.selected && !native) {
            if let Some(cursor) = self.renderer.cursor_rect() {
                if frame.rect.contains(cursor.x as f32, cursor.y as f32) {
                    return cursor;
                }
            }
        }
        match frame.map(|frame| frame.text.unwrap_or(frame.rect)) {
            Some(rect) => Rect {
                x: rect.x + rect.width / 2,
                y: rect.y,
                width: 1,
                height: 1,
            },
            None => Rect {
                x: self.size.0 / 2,
                y: self.size.1 / 2,
                width: 1,
                height: 1,
            },
        }
    }

    /// The host says how share `id` ended.
    pub fn share_finished(&mut self, id: u64, outcome: edom_core::ShareOutcome) {
        self.session.editor.share_finished(id, outcome);
        self.redraw = true;
    }

    /// Report what the PDF view of `buffer` did.
    pub fn pdf_event(&mut self, buffer: BufferId, event: edom_core::PdfEvent) {
        self.session.editor.pdf_event(buffer, event);
        self.redraw = true;
    }

    /// Report what the web surface of `buffer` did. Messages of the page's script are
    /// handed to another thread; what they lead to is applied by [`Engine::pump`].
    pub fn web_event(&mut self, buffer: BufferId, event: WebEvent) {
        self.session.editor.web_event(buffer, event);
    }

    /// The web surface of `buffer` wants to navigate to `url`: may it? Every navigation
    /// of a web view is asked about here.
    /// Go `steps` back (negative) or forward in the history of page `buffer`, as a mouse's
    /// side buttons over it ask. A message says why when it cannot.
    pub fn page_history_go(&mut self, buffer: BufferId, steps: i64) {
        if let Err(error) = self.session.editor.page_history_go(buffer, steps) {
            self.session.editor.set_message(error.message);
        }
        self.serve_requests();
        self.redraw = true;
    }

    /// A link of web page `buffer` was clicked with Command: open `url` in a page buffer of
    /// its own ([`Editor::web_link_in_new_buffer`]).
    pub fn web_link_in_new_buffer(&mut self, buffer: BufferId, url: &str, show: bool) {
        self.session
            .editor
            .web_link_in_new_buffer(buffer, url, show);
        self.redraw = true;
    }

    pub fn web_navigation(
        &mut self,
        buffer: BufferId,
        url: &str,
        main_frame: bool,
        new_window: bool,
    ) -> bool {
        self.session
            .editor
            .web_navigation(buffer, url, main_frame, new_window)
    }

    /// [`Engine::web_navigation`] of a request with HTTP method `method`.
    pub fn web_navigation_method(
        &mut self,
        buffer: BufferId,
        url: &str,
        main_frame: bool,
        new_window: bool,
        method: &str,
    ) -> bool {
        self.session
            .editor
            .web_navigation_method(buffer, url, main_frame, new_window, method)
    }

    /// The page buffer whose surface a press of `chord` belongs to, if it belongs to a
    /// page and not to the keymap. A front end with a keyboard asks this before
    /// [`Engine::key`] and gives the key press to that surface instead.
    pub fn web_key_goes_to_page(&self, chord: KeyChord) -> Option<BufferId> {
        self.session.editor.web_key_goes_to_page(chord)
    }

    /// Whether the blocker's rule lists ([`WebCommand::SetRuleLists`]) apply to a page at
    /// `url`. A front end asks this before a web surface navigates its main frame and
    /// attaches the rule lists to the surface or detaches them.
    pub fn blocker_applies(&mut self, url: &str) -> bool {
        self.session.editor.blocker_applies(url)
    }

    /// Report what became of rule list `id` of a [`WebCommand::SetRuleLists`].
    pub fn web_rule_list_event(&mut self, id: &str, event: RuleListEvent) {
        self.session.editor.web_rule_list_event(id, event);
    }

    /// Take what commands have asked of the front end since the last call.
    pub fn take_requests(&mut self) -> Requests {
        self.serve_requests();
        Requests {
            quit: std::mem::take(&mut self.quit),
            restart: std::mem::take(&mut self.restart),
            fullscreen: std::mem::take(&mut self.fullscreen),
        }
    }

    /// Do what commands asked that the engine can do itself, and keep the rest for the front
    /// end.
    fn serve_requests(&mut self) {
        let requests = self.session.editor.take_requests();
        self.quit |= requests.quit;
        self.restart |= requests.restart;
        self.fullscreen ^= requests.fullscreen;
        // Windows on buffers of lines are scrolled by the editor. A page's lines are the
        // renderer's, so scrolling a window that shows one is passed on.
        // A terminal shown as its buffer moves its view as the wheel does, keeping point.
        for (window, lines) in self.session.editor.take_window_scrolls() {
            match self.session.editor.window_buffer(window) {
                Some(buffer) if self.session.editor.is_terminal(buffer) => {
                    let top = self.terminals.get(&buffer).and_then(|shown| shown.top);
                    // A keyboard scroll has no pointer. Aim at the middle of the content,
                    // away from headers and input bars, in both cell and pixel protocols.
                    let (cell_w, cell_h) = self.renderer.terminal_cell_size();
                    let grid = self.session.editor.terminal_grid(buffer).expect("terminal");
                    let cell = (grid.cols / 2, grid.rows.len() as u16 / 2);
                    let pixel = (u32::from(cell.0) * cell_w, u32::from(cell.1) * cell_h);
                    let now = self
                        .session
                        .editor
                        .terminal_wheel(buffer, lines, cell, pixel, top);
                    if let Some(shown) = self.terminals.get_mut(&buffer) {
                        if now.is_some() {
                            shown.top = now;
                        }
                        shown.offset = 0.0;
                    }
                    self.redraw = true;
                }
                _ => self.renderer.scroll_window(window, lines),
            }
        }
    }

    /// Set the size of the drawing area in physical pixels and the display scale factor (2.0
    /// on Retina displays). Cheap when nothing changed.
    pub fn resize(&mut self, width: u32, height: u32, scale: f32) {
        if self.size != (width, height) {
            self.size = (width, height);
            self.redraw = true;
        }
        let before = self.renderer.scale_factor();
        self.renderer.set_scale_factor(scale);
        self.redraw |= self.renderer.scale_factor() != before;
    }

    /// Size of the drawing area in physical pixels.
    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    pub fn scale_factor(&self) -> f32 {
        self.renderer.scale_factor()
    }

    /// Whether the last frame no longer shows the current state: a key was handled, the size
    /// or scale changed, the editor changed, or nothing has been drawn yet.
    pub fn needs_redraw(&self) -> bool {
        self.redraw
            || self.shown
                != Some(fingerprint_frame(
                    &self.session.editor,
                    self.renderer.frame(),
                ))
    }

    /// Draw the current state into `frame` as CPU pixels: an offscreen GPU render followed by
    /// a readback. `frame` takes the engine's size and every pixel is overwritten.
    pub fn render_to_frame(&mut self, frame: &mut Frame) -> Result<Drawn, RenderError> {
        (frame.width, frame.height) = self.size;
        let render_start = Instant::now();
        self.session.editor.update_syntax(edom_core::SYNTAX_BUDGET);
        self.sync_theme();
        self.sync_terminals();
        let timings = self.renderer.try_render(&self.session.editor, frame)?;
        self.note_web_rest();
        self.size_terminals();
        Ok(self.drew(render_start, timings))
    }

    /// Draw the current state offscreen and return once the GPU work is submitted, without
    /// waiting for it or reading anything back: the part of a frame the thread that handles
    /// input pays for. [`Engine::wait_for_gpu`] then waits for the GPU. For benches.
    pub fn submit_offscreen(&mut self) -> Result<Drawn, RenderError> {
        let (width, height) = self.size;
        let render_start = Instant::now();
        self.session.editor.update_syntax(edom_core::SYNTAX_BUDGET);
        self.sync_theme();
        self.sync_terminals();
        let timings = self
            .renderer
            .submit_offscreen(&self.session.editor, width, height)?;
        self.note_web_rest();
        self.size_terminals();
        Ok(self.drew(render_start, timings))
    }

    /// Create a surface of the engine's size for a window. `target` is anything wgpu can draw
    /// to: an owned value that provides a raw window handle and a raw display handle, such as
    /// an `Arc<winit::window::Window>`.
    pub fn create_surface(
        &mut self,
        target: impl Into<SurfaceTarget<'static>>,
        mode: PresentMode,
    ) -> Result<WindowSurface, RenderError> {
        let (width, height) = self.size;
        self.renderer.create_surface(target, width, height, mode)
    }

    /// Draw the current state to `surface`, resized to the engine's size, and present it.
    /// `Ok(None)` means no frame was shown: the drawing area is empty or the window cannot be
    /// drawn to right now (occluded or minimised).
    ///
    /// Returns once the frame has been handed to the window system; the GPU may still be
    /// working on it. [`Engine::wait_for_gpu`] blocks until it is done.
    pub fn render_to_surface(
        &mut self,
        surface: &mut WindowSurface,
    ) -> Result<Option<Drawn>, RenderError> {
        let (width, height) = self.size;
        if width == 0 || height == 0 {
            return Ok(None);
        }
        self.renderer.resize_surface(surface, width, height);
        let render_start = Instant::now();
        // Reparse what the windows show: within a budget here, the rest on a parse thread
        // whose tree a later pump picks up.
        self.session.editor.update_syntax(edom_core::SYNTAX_BUDGET);
        self.sync_theme();
        self.sync_terminals();
        let drawn = self
            .renderer
            .render_to_surface(&self.session.editor, surface)?;
        // The layout is made even when the frame cannot be shown (occluded), and the web
        // surfaces follow it.
        self.note_web_rest();
        if drawn.is_some() {
            self.size_terminals();
        }
        Ok(drawn.map(|timings| self.drew(render_start, timings)))
    }

    /// Draw `editor` instead of the session's, and present it: what a front end shows when
    /// drawing the session keeps failing (SHELL-0002), from an editor of its own that holds
    /// a notice. Nothing of the session is read or changed. Whether a frame was shown.
    pub fn render_editor_to_surface(
        &mut self,
        editor: &edom_core::Editor,
        surface: &mut WindowSurface,
    ) -> Result<bool, RenderError> {
        let (width, height) = self.size;
        if width == 0 || height == 0 {
            return Ok(false);
        }
        self.renderer.resize_surface(surface, width, height);
        Ok(self.renderer.render_to_surface(editor, surface)?.is_some())
    }

    /// Present `surface`'s frames with `mode` from the next frame on: a front end paces
    /// frames to the display (vsync) while the trackpad scrolls, and presents at once
    /// otherwise (EN-0006). Cheap when it is the mode already.
    pub fn set_present_mode(&mut self, surface: &mut WindowSurface, mode: PresentMode) {
        self.renderer.set_present_mode(surface, mode);
    }

    /// Block until the GPU has finished all submitted work.
    pub fn wait_for_gpu(&mut self) -> Result<(), RenderError> {
        self.renderer.wait_for_gpu()
    }

    /// Draw in the theme of the editor's appearance ([`Editor::appearance`]: the theme
    /// chosen with `load-theme`, or the system's), when it changed since the last frame.
    fn sync_theme(&mut self) {
        let editor = &self.session.editor;
        let theme = editor.theme();
        let shown = self
            .theme_shown
            .as_ref()
            .is_some_and(|t| std::sync::Arc::ptr_eq(t, &theme));
        if !shown {
            self.renderer.set_theme(Theme::from_spec(theme.clone()));
            self.theme_shown = Some(theme);
        }
        self.renderer
            .set_italic_constructs(editor.italic_constructs());
        // Every face defined (the core's, the packages', the Lisp's) in that theme.
        self.renderer.set_face_table(editor.face_table());
        // The font, its size with the frame's text scale; the cell grid, mode lines, the
        // minibuffer and terminals follow the metrics.
        let generation = editor.font_generation();
        if self.font_shown != Some(generation) {
            self.font_shown = Some(generation);
            let font = editor.font().clone();
            let points = editor.font_points();
            self.renderer.set_font_size(points);
            self.renderer
                .set_font(font.family.as_deref(), font.weight, font.line_spacing);
        }
    }

    // ----- terminal grids --------------------------------------------------------------------

    /// Give the renderer the grid of every terminal buffer of the editor that changed since
    /// it last had it, copying only the rows that changed, and take back the grids of
    /// terminals that are gone. Costs nothing when there are no terminals.
    fn sync_terminals(&mut self) {
        if self.terminals.is_empty() && self.session.editor.terminals().is_empty() {
            return;
        }
        // The terminals' default colours are the theme's (a no-op once they are).
        let colors = terminal_colors(&self.renderer.theme());
        self.session.editor.set_terminal_colors(colors);
        let editor = &self.session.editor;
        let live = editor.terminals();
        let gone: Vec<BufferId> = self
            .terminals
            .keys()
            .copied()
            .filter(|buffer| !live.contains(buffer))
            .collect();
        for buffer in gone {
            self.terminals.remove(&buffer);
            self.renderer.remove_terminal_grid(buffer);
        }
        for buffer in live {
            let editor = &self.session.editor;
            let Some(grid) = editor.terminal_grid(buffer) else {
                continue;
            };
            let shown = self
                .terminals
                .entry(buffer)
                .or_insert_with(|| ShownTerminal {
                    seen: 0,
                    snapshot: edom_terminal::GridSnapshot::new(
                        0,
                        0,
                        edom_terminal::Rgb::default(),
                        edom_terminal::Rgb::default(),
                    ),
                    told: None,
                    top: None,
                    view: None,
                    bar: false,
                    offset: 0.0,
                });
            if editor.terminal_shows_buffer(buffer) {
                // Normal or visual state: the buffer, with point and the selection, and a
                // row more for the bottom edge of a view scrolled by pixels.
                let Some(view) = editor.terminal_view_rows(buffer, shown.top, 1) else {
                    continue;
                };
                if shown.top != Some(view.top) {
                    // Point moved the view: it rests on its new first line.
                    shown.offset = 0.0;
                }
                self.renderer.set_terminal_offset(buffer, shown.offset);
                if shown.view.as_ref() == Some(&view) {
                    continue;
                }
                shown.snapshot.update_from_grid(&view.grid, 0);
                let cols = usize::from(shown.snapshot.cols);
                for &(row, from, to) in &view.selected {
                    let base = usize::from(row) * cols;
                    for cell in
                        &mut shown.snapshot.cells[base + usize::from(from)..base + usize::from(to)]
                    {
                        cell.selected = true;
                    }
                }
                shown.top = Some(view.top);
                shown.view = Some(view);
                // The live grid is to be taken whole again when the program has the keys.
                shown.seen = 0;
                self.renderer.set_terminal_grid(buffer, &shown.snapshot);
                continue;
            }
            // The program has the keyboard: its screen, live. Its cursor is a bar, as
            // evil's insert state draws it, unless a full-screen program asked for a shape
            // of its own (vim), which is kept; one that asked for none (Claude Code) gets
            // the bar (spec/platform/terminals#R177).
            let bar = !(grid.alternate_screen && grid.cursor.style_asked);
            if shown.seen == grid.generation && shown.seen != 0 && shown.bar == bar {
                continue;
            }
            shown.top = None;
            shown.view = None;
            shown.offset = 0.0;
            self.renderer.set_terminal_offset(buffer, 0.0);
            shown.snapshot.update_from_grid(grid, shown.seen);
            if bar {
                if let Some(cursor) = shown.snapshot.cursor.as_mut() {
                    cursor.shape = edom_terminal::snapshot::CursorShape::Bar;
                }
            }
            shown.bar = bar;
            shown.seen = grid.generation;
            self.renderer.set_terminal_grid(buffer, &shown.snapshot);
        }
    }

    /// After a frame: tell each terminal how many cells its window holds, when that
    /// changed, so that the program and its pty fill the window.
    fn size_terminals(&mut self) {
        if self.terminals.is_empty() {
            return;
        }
        let panes: Vec<(BufferId, u16, u16)> = self
            .renderer
            .terminal_panes()
            .iter()
            .filter(|pane| pane.cols > 0 && pane.rows > 0)
            .map(|pane| (pane.buffer, pane.cols, pane.rows))
            .collect();
        // A terminal in several windows takes the smallest.
        let mut sizes: std::collections::HashMap<BufferId, (u16, u16)> =
            std::collections::HashMap::new();
        for (buffer, cols, rows) in panes {
            let size = sizes.entry(buffer).or_insert((cols, rows));
            *size = (size.0.min(cols), size.1.min(rows));
        }
        for (buffer, size) in sizes {
            let Some(shown) = self.terminals.get_mut(&buffer) else {
                continue;
            };
            if shown.told != Some(size) {
                shown.told = Some(size);
                self.session
                    .editor
                    .set_terminal_size(buffer, size.0, size.1);
                self.redraw = true;
            }
        }
    }

    /// Show `buffer` as a terminal: every window on it draws `grid` with the terminal grid
    /// pass instead of the buffer's text. Call it with each new snapshot (after the
    /// terminal's output was fed, once a frame at most is enough); a frame is due after it.
    /// See [`Renderer::set_terminal_grid`] for what is copied.
    pub fn set_terminal_grid(&mut self, buffer: BufferId, grid: &edom_terminal::GridSnapshot) {
        self.renderer.set_terminal_grid(buffer, grid);
        self.redraw = true;
    }

    /// Show `buffer` as text again.
    pub fn remove_terminal_grid(&mut self, buffer: BufferId) {
        self.renderer.remove_terminal_grid(buffer);
        self.redraw = true;
    }

    /// One terminal cell in physical pixels at the current font and scale: what to size a
    /// terminal's grid and its pty by.
    pub fn terminal_cell_size(&self) -> (u32, u32) {
        self.renderer.terminal_cell_size()
    }

    /// The windows that showed a terminal in the last frame, each with the number of whole
    /// cells that fit in it.
    pub fn terminal_panes(&self) -> &[crate::TerminalPane] {
        self.renderer.terminal_panes()
    }

    // ----- borders and the title bar (decision 0023) ----------------------------------------

    /// The border between two windows whose zone holds (`x`, `y`) of the last frame:
    /// [`crate::BORDER_ZONE`] pixels at scale 1 either side of the divider between windows
    /// side by side, or of the bottom of the upper one's mode line.
    pub fn border_at(&self, x: f32, y: f32) -> Option<crate::Border> {
        let layout = self.session.editor.window_layout();
        let borders = crate::border::borders(&layout, self.renderer.window_frames());
        let zone = crate::BORDER_ZONE * self.renderer.scale_factor();
        crate::border::border_at(&borders, x, y, zone)
    }

    /// Feed a press of the main button at (`x`, `y`) of the last frame, received at
    /// `received`, to the borders between windows. On a border it starts a drag, or on a
    /// second press within [`crate::DOUBLE_CLICK`] gives that split's windows equal sizes,
    /// and the press is taken: the front end does not also click
    /// ([`Engine::click_at`]). Returns whether it was taken. Nothing is taken while a
    /// prompt is open.
    pub fn border_press(&mut self, x: f32, y: f32, received: Instant) -> bool {
        if self.session.editor.minibuffer().is_some() {
            return false;
        }
        let Some(border) = self.border_at(x, y) else {
            return false;
        };
        self.tell_clock(received);
        let editor = &mut self.session.editor;
        if self.borders.press(editor, border, received).is_some() {
            self.serve_requests();
        }
        self.redraw = true;
        true
    }

    /// The pointer is at (`x`, `y`) of the last frame. While a border is held this moves
    /// it there (the command `move-window-edge`), so the next frame has the new sizes.
    /// Returns what the pointer is to look like there.
    pub fn pointer_at(&mut self, x: f32, y: f32, received: Instant) -> crate::Pointer {
        if self.borders.dragging().is_some() {
            self.tell_clock(received);
            let cells = self.border_cells();
            let editor = &mut self.session.editor;
            if self.borders.drag(editor, x, y, cells).is_some() {
                self.redraw = true;
                self.serve_requests();
            }
            return self.borders.pointer(None);
        }
        if self.session.editor.minibuffer().is_some() {
            self.pointer_left();
            return crate::Pointer::Default;
        }
        let shape = self.borders.pointer(self.border_at(x, y));
        if shape != crate::Pointer::Default {
            // A border wins over the part of a mode line it lies on.
            self.pointer_left();
            return shape;
        }
        if self.hover_at(x, y) {
            crate::Pointer::Hand
        } else {
            shape
        }
    }

    /// The pointer moved to (`x`, `y`) with the main button held after a press on text:
    /// once it is on another character of the same buffer, the text from the press to here
    /// is selected in visual state, character by character, so that `y`, `d`, `c` and the
    /// rest act on it; without evil, point follows (EN-0019). Returns whether anything
    /// changed.
    pub fn text_drag_to(&mut self, x: f32, y: f32, received: Instant) -> bool {
        let Some(drag) = self.text_drag else {
            return false;
        };
        let hit = self.hit(x, y);
        let anchor = Hit::Text {
            node: drag.node,
            offset: drag.anchor,
        };
        if hit != Some(anchor) {
            // A drag, not a click on a link.
            self.pressed_link = None;
        }
        let Some(Hit::Text { node, offset }) = hit else {
            return false;
        };
        if node != drag.node {
            return false;
        }
        self.tell_clock(received);
        let editor = &mut self.session.editor;
        let visual = editor.evil_state().is_some_and(|state| state.is_visual());
        if !visual {
            if offset == drag.anchor {
                return false;
            }
            if editor.evil_enabled() && editor.minibuffer().is_none() {
                // The anchor is point when visual state begins: the press's position.
                let _ = editor.set_position(Position::new(node, drag.anchor));
                editor.evil_set_state(EvilState::Visual { linewise: false });
            }
        }
        if editor.set_position(Position::new(node, offset)).is_err() {
            return false;
        }
        self.redraw = true;
        true
    }

    /// The main button came up: a drag over text ends, its selection staying. When it was
    /// no drag but a click on a link of a terminal's text, the link is opened; returns the
    /// outcome of that command.
    pub fn text_drag_release(&mut self) -> Option<SessionOutcome> {
        self.text_drag = None;
        self.open_pressed_link()
    }

    /// Whether a border between windows is being dragged.
    pub fn dragging_border(&self) -> bool {
        self.borders.dragging().is_some()
    }

    /// The main button came up. Returns whether a border was being dragged.
    pub fn border_release(&mut self) -> bool {
        self.borders.release(&mut self.session.editor)
    }

    /// The sizes a drag snaps to and keeps as a minimum, from the last frame.
    fn border_cells(&self) -> crate::border::Cells {
        let (column, line) = self.renderer.cell_exact();
        let mode_line = self
            .renderer
            .window_frames()
            .iter()
            .find_map(|frame| frame.mode_line)
            .map_or(0.0, |rect| rect.height as f32);
        crate::border::Cells {
            line,
            column,
            pad: (4.0 * self.renderer.scale_factor()).round(),
            mode_line,
        }
    }

    /// Keep the top of the top-left window clear of the host's own controls: with the
    /// title bar hidden, macOS's window buttons sit over the top-left corner of the
    /// drawing area. That window's text starts `pixels` (physical) from the top instead of
    /// a margin's width; every other window still reaches the top. 0 takes it away.
    pub fn set_title_bar_inset(&mut self, pixels: u32) {
        if self.renderer.title_bar_inset() != pixels {
            self.renderer.set_title_bar_inset(pixels);
            self.redraw = true;
        }
    }

    /// Whether (`x`, `y`) of the last frame is in the strip that [`Engine::set_title_bar_inset`]
    /// keeps clear above the top-left window's text: where a press moves the host's window,
    /// as its title bar would.
    pub fn title_strip_at(&self, x: f32, y: f32) -> bool {
        let inset = self.renderer.title_bar_inset();
        if inset == 0 {
            return false;
        }
        let Some(frame) = self.renderer.window_frames().first() else {
            return false;
        };
        let top = frame.text.map_or(frame.rect.y + inset, |text| text.y);
        frame.rect.contains(x, y) && y < top as f32
    }

    /// Bookkeeping after a frame, whichever way it was drawn.
    fn drew(&mut self, render_start: Instant, render: RenderTimings) -> Drawn {
        let timing = FrameTiming {
            input_at: self.input_at.take(),
            render_start,
            render: render.cpu(),
            presented_at: Instant::now(),
        };
        self.shown = Some(fingerprint_frame(
            &self.session.editor,
            self.renderer.frame(),
        ));
        // A large page is laid out over several frames: this one showed what there is so
        // far, and the next goes on. Keys are served in between.
        self.redraw = self.renderer.page_incomplete();
        // Tell the editor how many lines and columns each window shows (scrolling commands
        // move by fractions of that) and where scrolled pages start. If that moved a
        // window's first line, or the frame scrolled a page away from point and point
        // followed into view, the next frame shows it.
        self.redraw |= self.renderer.after_frame(&mut self.session.editor);
        Drawn { timing, render }
    }
}

/// A hash of everything the renderer reads from the editor, to tell whether a Lisp message
/// changed what is on screen.
#[cfg(test)]
fn fingerprint(editor: &Editor) -> u64 {
    fingerprint_frame(editor, editor.focused_frame())
}

/// [`fingerprint`] of what the view of `frame` reads (WIN-0018).
fn fingerprint_frame(editor: &Editor, frame: edom_core::FrameId) -> u64 {
    let mut hasher = DefaultHasher::new();
    // Every window of the frame: its buffer, point, first line and mode line; and the
    // workspaces.
    let target = crate::view::target_of(editor, frame);
    crate::view::hash_target(editor, target, &mut hasher);
    if let Some(prompt) = editor.minibuffer() {
        // The minibuffer's input.
        if let Some(buffer) = editor.buffer(prompt.buffer()) {
            buffer.rev().hash(&mut hasher);
            buffer.point().hash(&mut hasher);
        }
        prompt.serial().hash(&mut hasher);
        prompt.selected().hash(&mut hasher);
        // The matches follow from the input, the candidates and the results revision, all
        // hashed here: their number is enough, not 50,000 indices a frame.
        prompt.matches().len().hash(&mut hasher);
        // A picker's candidates and counts, which change without the input changing.
        prompt.results_revision().hash(&mut hasher);
    }
    // Only what the echo line draws of it: a message may be 16 MiB, and this runs at
    // every pointer move (spec/engine/rendering.md#R86).
    editor
        .message()
        .map(crate::view::shown_message)
        .hash(&mut hasher);
    editor.pending_keys().hash(&mut hasher);
    editor.keys_in_progress().hash(&mut hasher);
    editor.evil_state().hash(&mut hasher);
    editor.selection().hash(&mut hasher);
    // The theme (one previewed too), the font, and text scales.
    (std::sync::Arc::as_ptr(&editor.theme()) as usize).hash(&mut hasher);
    editor.italic_constructs().hash(&mut hasher);
    editor.font_generation().hash(&mut hasher);
    // Tree edits, and pages attached to buffers.
    editor.tree().change_seq().hash(&mut hasher);
    // What arrives with no key: ranges (a language server's diagnostics, jinx's words)
    // and faces (a timer's `defface`), which change no buffer's revision (R87).
    editor.ranges_generation().hash(&mut hasher);
    editor.face_generation().hash(&mut hasher);
    // What terminals show, which changes with no key pressed.
    for buffer in editor.terminals() {
        editor.terminal_generation(buffer).hash(&mut hasher);
    }
    hasher.finish()
}

/// The colours terminals use where programs ask for none: the theme's text, background and
/// cursor, with the editor's palette for light backgrounds.
fn terminal_colors(theme: &Theme) -> edom_core::TerminalColors {
    let rgb = |v: u32| edom_terminal::GridRgb((v >> 16) as u8, (v >> 8) as u8, v as u8);
    // The default background is the theme's, as Emacs's terminals make their
    // background the frame's.
    edom_core::TerminalColors {
        foreground: rgb(theme.foreground),
        background: rgb(theme.background),
        cursor: rgb(theme.cursor),
        ansi: theme.spec.terminal.map(rgb),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What arrives with no key changes the fingerprint, so it is drawn at the next frame:
    /// a range (a diagnostic), its face, its removal, a face's definition.
    // spec: engine/rendering#R87, engine/faces-themes#R86
    #[test]
    fn ranges_and_faces_that_change_without_a_key_change_the_fingerprint() {
        let mut editor = Editor::new();
        let buffer = editor.current_buffer();
        let mut last = fingerprint(&editor);
        let mut changed = |editor: &Editor, what: &str| {
            let now = fingerprint(editor);
            assert_ne!(now, last, "{what} left the fingerprint as it was");
            last = now;
        };
        let id = editor
            .add_range(buffer, 0, 4, "lsp", Some("error"), edom_core::Value::Int(0))
            .unwrap();
        changed(&editor, "a range added");
        editor.set_range_face(buffer, id, Some("warning"));
        changed(&editor, "a range's face");
        editor.remove_range(buffer, id);
        changed(&editor, "a range removed");
        editor
            .define_face(edom_core::FaceSpec::new("from-a-timer", "A face."))
            .unwrap();
        changed(&editor, "a face defined");
    }

    #[test]
    fn terminals_take_the_themes_sixteen_colours_and_its_background() {
        let abyss = Theme::named("abyss").unwrap();
        let colors = terminal_colors(&abyss);
        let rgb = |c: edom_terminal::GridRgb| {
            (u32::from(c.0) << 16) | (u32::from(c.1) << 8) | u32::from(c.2)
        };
        assert_eq!(rgb(colors.background), abyss.background);
        assert_eq!(rgb(colors.foreground), abyss.foreground);
        assert_eq!(colors.ansi.map(rgb), abyss.spec.terminal);
        let paper = terminal_colors(&Theme::named("paper").unwrap());
        assert_ne!(paper.ansi, colors.ansi);
    }

    // spec: engine/rendering#R1
    #[test]
    fn fingerprint_tracks_visible_state() {
        let mut editor = Editor::new();
        let empty = fingerprint(&editor);
        assert_eq!(empty, fingerprint(&Editor::new()));

        editor.handle_key(KeyChord::char('a'));
        let typed = fingerprint(&editor);
        assert_ne!(empty, typed);

        editor.handle_key(KeyChord::ctrl('b'));
        let moved = fingerprint(&editor);
        assert_ne!(typed, moved);

        editor.set_message("hello");
        let messaged = fingerprint(&editor);
        assert_ne!(moved, messaged);

        editor.handle_key(KeyChord::ctrl('h'));
        assert_ne!(messaged, fingerprint(&editor));
    }

    // spec: engine/rendering#R1
    #[test]
    fn fingerprint_tracks_the_workspaces_and_the_windows() {
        let mut editor = Editor::new();
        let home = fingerprint(&editor);

        // Another workspace, with a buffer that looks the same as the first.
        editor.handle_key("s-L".parse().unwrap());
        let right = fingerprint(&editor);
        assert_ne!(home, right);

        // A name for the workspace.
        let workspace = editor.current_workspace();
        editor.rename_workspace(workspace, "notes").unwrap();
        let named = fingerprint(&editor);
        assert_ne!(right, named);

        // A workspace appearing elsewhere changes the row.
        editor.create_workspace(0);
        let three = fingerprint(&editor);
        assert_ne!(named, three);

        // A second window on the same buffer, then the other window selected, then a
        // window made wider: each is a different picture.
        let window = editor.selected_window();
        let other = editor
            .split_window(window, edom_core::Direction::Right, None)
            .unwrap();
        let split = fingerprint(&editor);
        assert_ne!(three, split);
        editor.select_window(other).unwrap();
        let selected = fingerprint(&editor);
        assert_ne!(split, selected);
        editor
            .resize_window(other, edom_core::Axis::Columns, 0.1)
            .unwrap();
        let resized = fingerprint(&editor);
        assert_ne!(selected, resized);

        // The point of a window that is not selected, and where it is scrolled to.
        editor.set_window_point(window, 0).unwrap();
        let same = fingerprint(&editor);
        assert_eq!(resized, same, "it was there already");
        for _ in 0..40 {
            editor.handle_key("RET".parse().unwrap());
        }
        let typed = fingerprint(&editor);
        editor.set_window_point(window, 12).unwrap();
        let moved = fingerprint(&editor);
        assert_ne!(typed, moved);
        editor.set_window_start(window, 8).unwrap();
        assert_ne!(moved, fingerprint(&editor));
    }

    // spec: engine/rendering#R1
    #[test]
    fn fingerprint_tracks_evil_state_and_selection() {
        let mut editor = Editor::new();
        editor.handle_key(KeyChord::char('a'));
        editor.handle_key(KeyChord::char('b'));
        let plain = fingerprint(&editor);
        editor.set_evil(true);
        let normal = fingerprint(&editor);
        assert_ne!(plain, normal);

        // A state change alone, with point and text as they were.
        editor.handle_key(KeyChord::char('i'));
        let insert = fingerprint(&editor);
        assert_ne!(normal, insert);
        editor.handle_key("ESC".parse().unwrap());
        let normal = fingerprint(&editor);
        assert_ne!(insert, normal);

        editor.handle_key(KeyChord::char('v'));
        let visual = fingerprint(&editor);
        assert_ne!(normal, visual);
        editor.handle_key(KeyChord::char('V'));
        assert_ne!(visual, fingerprint(&editor));
        editor.handle_key("ESC".parse().unwrap());

        // A pending operator and a count.
        editor.handle_key(KeyChord::char('d'));
        let pending = fingerprint(&editor);
        assert_ne!(normal, pending);
        editor.handle_key(KeyChord::char('2'));
        assert_ne!(pending, fingerprint(&editor));
    }
}
