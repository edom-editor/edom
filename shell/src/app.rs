//! The windowed event loop: a winit window that an [`Engine`] draws to through a wgpu surface.
//!
//! The loop sleeps until something happens. Key presses become chords and go to
//! [`Engine::key_at`]; a frame is drawn only after a key, a resize, or a Lisp message that
//! changed what is on screen. The Lisp host's reader thread wakes the loop through an
//! [`EventLoopProxy`], and the loop then calls [`Engine::pump`].

use std::error::Error;
use std::sync::Arc;
use std::time::{Duration, Instant};

use petra::edom_core::{FrameId, ScreenRect};
use petra::{Engine, FrameTiming, KeyChord, PresentMode, RenderTimings, WindowSurface};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalPosition, LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, Ime, KeyEvent, StartCause, WindowEvent};
use winit::event_loop::{
    ActiveEventLoop, ControlFlow, EventLoop, EventLoopBuilder, EventLoopProxy,
};
use winit::keyboard::{Key as WinitKey, ModifiersState};
use winit::window::{Window, WindowAttributes, WindowId};

use crate::appearance::{appearance_of, WindowAppearance};
use crate::keys::chord_from_key;
use crate::panics::{Site, Verdict};
use crate::runner::{Ask, ScriptRun};
use crate::script::Step;
use crate::session::SessionSaver;
use crate::web::{Clipboard, WebHost};

// See spec/shell/app#R68.
/// `EDOM_TRACE_STALLS` as a duration: a finite number of milliseconds in 0..=60,000; any
/// other value is ignored, never a panic.
pub fn stall_trace_from(text: Option<&str>) -> Option<Duration> {
    let ms = text?.trim().parse::<f64>().ok()?;
    (ms.is_finite() && (0.0..=60_000.0).contains(&ms)).then(|| Duration::from_secs_f64(ms / 1e3))
}

/// Receives a [`FrameTiming`] after every frame.
pub type FrameHook = Box<dyn FnMut(FrameTiming)>;

/// How to run the window.
#[derive(Debug, Clone)]
pub struct Options {
    pub title: String,
    /// Initial inner size in logical pixels.
    pub size: (u32, u32),
    /// How frames are handed to the display.
    pub present_mode: PresentMode,
    /// Close the window and return after this long.
    pub exit_after: Option<Duration>,
    /// Inject synthetic keys, measure them, then return.
    pub bench: Option<BenchOptions>,
    /// Show `http:` and `https:` pages in the system's web view. Without it, and where
    /// there is no web view, the engine's own renderer shows them.
    pub web: bool,
    /// Where the web views' cookies are kept between runs ([`WebData`]).
    pub web_data: WebData,
    /// Which Safari web extensions are looked for, and how they keep their data
    /// ([`WebExtensionOptions`]).
    pub web_extensions: WebExtensionOptions,
    /// Where the ad and tracker blocker keeps its filter lists, its settings and the
    /// compiled rules. `None`: this run has no blocker.
    pub blocker: Option<std::path::PathBuf>,
    /// Take the keyboard when the window opens. A test that must not disturb whoever is
    /// typing turns this off; the window still opens in front.
    pub activate: bool,
    /// Never show the window (`--invisible-window`, `EDOM_TEST_INVISIBLE=1`, WV-0058): it
    /// is made and drawn to but never ordered onto the screen, and the application is
    /// never activated and has no Dock icon, so window managers do not see it. The
    /// windowed tests run so. `activate` is then false.
    pub invisible: bool,
    /// Keep the kill ring and the system clipboard in step: what is killed or yanked here
    /// can be pasted elsewhere, and what was copied elsewhere is the next thing pasted
    /// here. Off for runs that nobody types into, which must not touch the clipboard.
    pub clipboard: bool,
    /// Run these steps, then return ([`crate::script`]).
    pub script: Option<Vec<Step>>,
    /// The script stands for the owner (`--script-answers`): its steps answer the
    /// questions only he answers. Off, they are the owner's read again
    /// (spec/security/grants-trust.md#R47).
    pub script_answers: bool,
    /// Let Safari's Web Inspector attach to the web views (`--web-inspectable`). Off
    /// otherwise (P-05).
    pub web_inspectable: bool,
    /// Show macOS's title bar (`--titlebar`). Without it the drawing area reaches the top
    /// of the window, the window buttons float over the top-left window, and that window's
    /// text starts below them (decision 0023).
    pub titlebar: bool,
    /// The session file: restored when the window opens, saved while the editor is idle
    /// and when the application quits ([`crate::session`]). `None` restores and saves
    /// nothing.
    pub session: Option<std::path::PathBuf>,
    /// Where the grants to Lisp packages are kept, sealed like the extensions file
    /// (SEC-0069). `None`: in memory only.
    pub grants: Option<std::path::PathBuf>,
    /// Where the trusted directories are kept, sealed like the grants (SEC-0109) and read
    /// once the seal is: the editor was told to wait for them
    /// (`Editor::wait_for_trust_file`). `None`: in memory only.
    pub trust: Option<std::path::PathBuf>,
    /// Where `use-package` keeps the packages it fetches (decision 0065). `None`: it
    /// fetches nothing.
    pub package_dir: Option<std::path::PathBuf>,
    /// The owner's init file loaded this run, its SHA-256 and where the digest of the
    /// last start is kept (SEC-0072).
    pub init_file: Option<(std::path::PathBuf, String, std::path::PathBuf)>,
    /// Files to open in the current workspace once the session is restored; the last one
    /// is shown.
    pub files: Vec<String>,
    /// Why this run is in safe mode (SHELL-0003): the session is not restored, and not
    /// saved over until the owner restores it. `None` for a plain run.
    pub safe_mode: Option<String>,
    /// The marker of this start (SHELL-0003): told when the session is restored and
    /// removed when the first frame is drawn.
    pub start_marker: Option<crate::startup::Marker>,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            title: "edom 𐤀𐤃𐤌".to_owned(),
            size: DEFAULT_FRAME,
            present_mode: PresentMode::default(),
            exit_after: None,
            bench: None,
            web: true,
            web_data: WebData::default(),
            web_extensions: WebExtensionOptions::default(),
            blocker: None,
            activate: true,
            invisible: false,
            clipboard: false,
            script: None,
            script_answers: false,
            web_inspectable: false,
            titlebar: false,
            session: None,
            grants: None,
            trust: None,
            package_dir: None,
            init_file: None,
            files: Vec::new(),
            safe_mode: None,
            start_marker: None,
        }
    }
}

/// Which Safari web extensions a run looks for (WV-0035).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WebExtensionOptions {
    /// The directories of applications searched for extensions (`/Applications` and
    /// `~/Applications`). Empty: this run hosts no extensions.
    pub dirs: Vec<std::path::PathBuf>,
    /// Accept extensions signed ad hoc (with no team): for test runs only.
    pub allow_ad_hoc: bool,
    /// The `default` profile's extensions keep their storage on disk (the owner's real
    /// run); otherwise in memory.
    pub persistent: bool,
}

/// Where the web views' cookies are kept between runs (WV-0024).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WebData {
    /// The jars' directory. `None`: nothing is read or written, every profile is in
    /// memory only (`--web-ephemeral`, and scripted runs not given `--web-dir`).
    pub dir: Option<std::path::PathBuf>,
    /// For tests: this key (64 hexadecimal digits) instead of the Keychain's.
    pub test_key: Option<String>,
    /// Move edom's old plain stores under this home directory into the `default` jar
    /// (the owner's real run only, WV-0027).
    pub legacy_home: Option<std::path::PathBuf>,
    /// Keep the `default` profile's site data (local storage, IndexedDB, ...) between runs
    /// as well, sealed in `dir` (WV-0059): the owner's real run, or a run told so
    /// (`--web-keep-site-data`).
    pub site_data: bool,
}

/// Synthetic key injection through the window's own event loop.
///
/// Each chord is timestamped when it is injected and then takes the same path as a real key
/// press after translation: [`Engine::key_at`], a redraw request, render, present.
#[derive(Debug, Clone)]
pub struct BenchOptions {
    /// How many chords to inject.
    pub keys: usize,
    /// The chords, cycled.
    pub script: Vec<KeyChord>,
    /// Time between a presented frame and the next injection. `None` injects as soon as the
    /// previous frame has been presented.
    pub interval: Option<Duration>,
    /// After presenting each measured frame, block until the GPU has finished it and record
    /// that time too. Presenting returns before the GPU is done, so without this the bench
    /// cannot say when the pixels existed.
    pub wait_for_gpu: bool,
    /// Give up if no frame is presented for this long.
    pub stall_timeout: Duration,
}

impl Default for BenchOptions {
    fn default() -> BenchOptions {
        BenchOptions {
            keys: 200,
            script: vec![KeyChord::char('a')],
            interval: None,
            wait_for_gpu: true,
            stall_timeout: Duration::from_secs(5),
        }
    }
}

/// What happened during [`run`].
#[derive(Debug, Clone, Default)]
pub struct Report {
    /// Frames presented.
    pub frames: u64,
    /// Final window size in physical pixels.
    pub size: (u32, u32),
    pub scale_factor: f64,
    pub present_mode: PresentMode,
    /// The GPU adapter that rendered.
    pub adapter: String,
    /// Refresh rate of the window's monitor in millihertz, if the system reports it.
    pub refresh_millihertz: Option<u32>,
    pub bench: Option<BenchReport>,
    /// Why the script given in [`Options::script`] failed, if it did.
    pub script_failure: Option<String>,
    /// A command asked for edom to start again once this run has gone (`restart-edom`).
    pub restart: bool,
    /// The exit status a quit signal asks for (130 for `SIGINT`), if a signal ended the run
    /// (R107).
    pub exit_status: Option<u8>,
}

/// Samples from a bench run, one per injected key, in injection order.
#[derive(Debug, Clone, Default)]
pub struct BenchReport {
    /// Injection to the frame being handed to the window system.
    pub input_to_present: Vec<Duration>,
    /// Injection to the GPU having finished the frame. Empty unless
    /// [`BenchOptions::wait_for_gpu`] is set.
    pub input_to_gpu_done: Vec<Duration>,
    /// Injection to the start of rendering: key handling plus the wait for the redraw event.
    pub queue: Vec<Duration>,
    /// The renderer's own split of each frame.
    pub frames: Vec<RenderTimings>,
}

/// The first frame, built or presented, for the startup trace (`crate::startup_mark`).
static FIRST_FRAME: std::sync::Once = std::sync::Once::new();

/// Messages posted to the event loop from outside it.
#[derive(Debug, Clone, Copy)]
enum Wake {
    /// The Lisp host received a frame.
    Lisp,
    /// Inject the next bench key.
    BenchKey,
    /// A web view reported something.
    Web,
    /// A test script measures how long the loop takes to get to this, posted at the
    /// time it carries, and then feeds the chord.
    Probe(Instant, KeyChord),
    /// The stall tracer's heartbeat, posted at the time it carries.
    Beat(Instant),
    /// The monospaced families installed have been found ([`FONT_FAMILIES`]).
    Fonts,
    /// Another application asked edom to open a link or a file ([`crate::system_open`]).
    Open,
    /// macOS asked the application to quit (a log out, a restart, the Dock's Quit) and
    /// waits for the answer (spec/shell/app#R106).
    SystemQuit,
    /// `SIGTERM`, `SIGHUP` or `SIGINT` arrived: quit without questions (R107).
    Signal(petra::edom_terminal::QuitSignal),
    /// The system typed text into a window with no key press and no marked text (the
    /// Character Viewer, Dictation), which winit drops: the glue kept it
    /// (spec/input/keymaps.md#R110).
    SystemText,
}

/// The monospaced families installed, found on a thread of their own a while after start
/// so that `set-font` can offer them (decision 0032), until the loop takes them.
static FONT_FAMILIES: std::sync::Mutex<Option<Vec<String>>> = std::sync::Mutex::new(None);

/// How long after start the families are looked for: well after the first frame, so that
/// reading every family's face does not slow the start.
const FONT_FAMILIES_AFTER: Duration = Duration::from_secs(5);

/// Open the window and run until it is closed, `exit_after` elapses or the bench finishes.
///
/// Must be called on the main thread. `hook` receives a [`FrameTiming`] after every presented
/// frame.
pub fn run(
    engine: &mut Engine,
    options: Options,
    hook: Option<FrameHook>,
) -> Result<Report, Box<dyn Error>> {
    // edom's flags are its own: AppKit is not to hand them to LaunchServices as documents.
    #[cfg(target_os = "macos")]
    edom_webview::ignore_unknown_arguments();
    let event_loop = event_loop_builder(options.activate, options.invisible).build()?;
    crate::startup_mark("event loop built");
    let proxy = event_loop.create_proxy();
    let stall_trace = stall_trace_from(std::env::var("EDOM_TRACE_STALLS").ok().as_deref());
    if stall_trace.is_some() {
        // The heartbeat: see `Wake::Beat`.
        let beat = proxy.clone();
        let _ = std::thread::Builder::new()
            .name("edom-heartbeat".to_owned())
            .spawn(move || loop {
                std::thread::sleep(Duration::from_millis(4));
                if beat.send_event(Wake::Beat(Instant::now())).is_err() {
                    break;
                }
            });
    }

    listen_for_open_requests(&options, &proxy);
    listen_for_quit_requests(&proxy);

    // The engine coalesces wake-ups: one posted event covers every Lisp message that arrives
    // before it is handled.
    let waker = proxy.clone();
    engine.set_waker(move || {
        let _ = waker.send_event(Wake::Lisp);
    });
    // Not in runs that are measured or scripted.
    if options.bench.is_none() && options.script.is_none() {
        let fonts = proxy.clone();
        let _ = std::thread::Builder::new()
            .name("edom-font-families".to_owned())
            .spawn(move || {
                std::thread::sleep(FONT_FAMILIES_AFTER);
                let families = petra::monospace_families();
                if let Ok(mut slot) = FONT_FAMILIES.lock() {
                    *slot = Some(families);
                }
                let _ = fonts.send_event(Wake::Fonts);
            });
    }

    let bench = options.bench.clone().map(|options| Bench {
        options,
        sent: 0,
        awaiting: None,
        next_at: None,
        report: BenchReport::default(),
    });
    let report = Report {
        present_mode: options.present_mode,
        adapter: engine.adapter_name(),
        ..Report::default()
    };
    let script = options
        .script
        .clone()
        .map(|steps| ScriptRun::new(steps).answering(options.script_answers));
    let mut app = App {
        engine,
        options,
        hook,
        proxy,
        frames: Vec::new(),
        web: None,
        clipboard: None,
        stall_trace,
        script,
        session: None,
        mods: ModifiersState::empty(),
        pointer: None,
        pointer_frame: 1,
        pointer_shape: petra::Pointer::Default,
        left_held: false,
        scroll_pacing: None,
        held: crate::held::HeldKey::default(),
        started: None,
        bench,
        report,
        error: None,
        quit: false,
        restart: false,
        system_quit: false,
        quit_signal: None,
        after_loop_done: false,
        has_keyboard: false,
        ime_allowed: false,
        ime_area: None,
        last_down: None,
        appearance: WindowAppearance::default(),
        open_ready: false,
        guard: crate::panics::Guard::default(),
        notice: None,
        drawing_notice: false,
        notice_failed: false,
        marker: None,
        marker_until: None,
        frame_errors: crate::panics::Said::default(),
    };
    app.marker = app.options.start_marker.take();
    // A panic that escapes a handler (winit gives it back once the loop has stopped), or an
    // error of the loop, still leaves the steps below to run before it goes on
    // (spec/shell/app#R91).
    let looped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        event_loop.run_app(&mut app)
    }));
    after_loop(&mut app);
    match looped {
        Err(panic) => std::panic::resume_unwind(panic),
        Ok(Err(error)) => return Err(error.into()),
        Ok(Ok(())) => {}
    }
    if let Some(error) = app.error.take() {
        return Err(error.into());
    }
    let mut report = app.report;
    report.bench = app.bench.map(|bench| bench.report);
    report.script_failure = app.script.and_then(|script| script.failure);
    report.restart = app.restart;
    report.exit_status = app.quit_signal.map(|signal| signal.exit_status());
    Ok(report)
}

/// How long a quit waits for the auto-saves it handed the writer.
const AUTO_SAVE_FINISH: Duration = Duration::from_secs(5);

/// The longest all of a quit's steps after the loop take together (R112): under launchd's
/// 20 s exit timeout.
const QUIT_STEPS_MAX: Duration = Duration::from_secs(10);

/// How long a quit waits for each of the history, picks, minibuffer history and undo
/// history writers.
const QUIT_FLUSH: Duration = Duration::from_millis(500);

/// Turn the quit signals (R107) and, on macOS, the quits the system asks for (R106) into
/// wake-ups of the loop. The handlers only post: the quit runs on the loop's thread.
fn listen_for_quit_requests(proxy: &EventLoopProxy<Wake>) {
    let signals = proxy.clone();
    if let Err(error) = petra::edom_terminal::on_quit_signals(move |signal| {
        let _ = signals.send_event(Wake::Signal(signal));
    }) {
        crate::lost_state(
            "quit-signals",
            format!("edom-shell: signals end edom without its quit: {error}"),
            format!(
                "A quit signal (from kill or a log out) ends edom without asking about unsaved \
                 buffers: {error}"
            ),
        );
    }
    #[cfg(target_os = "macos")]
    {
        let system = proxy.clone();
        if !edom_webview::on_system_quit(move || {
            let _ = system.send_event(Wake::SystemQuit);
        }) {
            crate::lost_state(
                "system-quit",
                "edom-shell: a log out or the Dock's Quit ends edom without its quit".to_owned(),
                "A log out or the Dock's Quit ends edom without asking about unsaved buffers"
                    .to_owned(),
            );
        }
    }
}

/// What the run does once its loop has ended, however it ended (R83): the session, the
/// histories and picks, the saves still being written and the undo histories. Run once: a
/// quit macOS asked for runs it before answering, since AppKit then ends the process
/// without the loop returning (R106).
fn after_loop(app: &mut App<'_>) {
    if std::mem::replace(&mut app.after_loop_done, true) {
        return;
    }
    // Each part on its own: one that panics does not keep the others from running
    // (SHELL-0002).
    // Secure event input is the process's: it goes with the quit (R110).
    #[cfg(target_os = "macos")]
    edom_webview::set_secure_input(false);
    // The Mac may sleep again once edom has gone (decision 0038). The editor's drop would
    // kill caffeinate too; this does it before the session is saved.
    let _ = crate::panics::catch(Site::Quit, || app.engine.editor_mut().caffeinate_stop());
    // Every step is bounded, and all of them together by QUIT_STEPS_MAX, under launchd's
    // exit timeout (R112).
    let deadline = Instant::now() + QUIT_STEPS_MAX;
    let left = |most: Duration| most.min(deadline.saturating_duration_since(Instant::now()));
    // The auto-saves a quit the system or a signal asked for made (R106, R107): first, so
    // that no slower step keeps them from the disk.
    let _ = crate::panics::catch(Site::Quit, || {
        app.engine
            .editor_mut()
            .auto_save_finish(left(AUTO_SAVE_FINISH))
    });
    // However the loop ended (a quit command, the window's close button), the session is
    // saved as it is now, unless saving is paused ([`SessionSaver::finish`]).
    if let Some(session) = app.session.take() {
        let _ = crate::panics::catch(Site::Quit, || session.finish(app.engine.editor()));
    }
    // The history's writer has the last visits still to write, the picks' the last picks.
    let _ = crate::panics::catch(Site::Quit, || {
        app.engine.editor().history_flush_within(left(QUIT_FLUSH))
    });
    let _ = crate::panics::catch(Site::Quit, || {
        app.engine.editor().picks_flush_within(left(QUIT_FLUSH))
    });
    let _ = crate::panics::catch(Site::Quit, || {
        app.engine.editor().savehist_flush_within(left(QUIT_FLUSH))
    });
    // Saves still being written are finished first: their undo histories follow them.
    let _ = crate::panics::catch(Site::Quit, || {
        app.engine.editor_mut().set_save_writer(false)
    });
    let _ = crate::panics::catch(Site::Quit, || {
        app.engine
            .editor_mut()
            .undo_history_flush_within(left(QUIT_FLUSH))
    });
    // A run that quit, however soon after its first frame, finished its start (R104); one
    // whose first frame was never drawn keeps its marker (R89).
    if app.marker_until.is_some() {
        if let Some(marker) = app.marker.take() {
            marker.finished();
        }
    }
}

struct Bench {
    options: BenchOptions,
    sent: usize,
    /// When the key whose frame we are waiting for was injected.
    awaiting: Option<Instant>,
    /// When to inject the next key (interval mode).
    next_at: Option<Instant>,
    report: BenchReport,
}

/// One frame's OS window and what draws into it.
struct OsFrame {
    id: FrameId,
    window: Arc<Window>,
    surface: WindowSurface,
    /// The window's scale factor, as last reported.
    scale: f64,
    /// Frames drawn for it: built for its size and submitted, or built and not shown because
    /// the window is occluded (always, in an invisible run).
    drawn: u64,
}

/// Where a window is, as the editor keeps it: its outer top-left corner and the size of
/// its drawing area, in points.
fn screen_rect(window: &Window) -> Option<ScreenRect> {
    let scale = window.scale_factor();
    let at = window.outer_position().ok()?.to_logical::<f64>(scale);
    let size = window.inner_size().to_logical::<f64>(scale);
    Some(ScreenRect {
        x: at.x.round() as i32,
        y: at.y.round() as i32,
        width: size.width.round().max(1.0) as u32,
        height: size.height.round().max(1.0) as u32,
    })
}

/// The connected displays' areas, in points, the main one first: what a saved rect is
/// brought onto ([`onto_screen`], spec/core/session.md#R45, spec/shell/app#R77).
fn displays(event_loop: &ActiveEventLoop) -> Vec<ScreenRect> {
    event_loop
        .primary_monitor()
        .into_iter()
        .chain(event_loop.available_monitors())
        .map(|monitor| {
            let scale = monitor.scale_factor();
            let at = monitor.position().to_logical::<f64>(scale);
            let size = monitor.size().to_logical::<f64>(scale);
            ScreenRect {
                x: at.x.round() as i32,
                y: at.y.round() as i32,
                width: size.width.round().max(0.0) as u32,
                height: size.height.round().max(0.0) as u32,
            }
        })
        .collect()
}

struct App<'a> {
    engine: &'a mut Engine,
    options: Options,
    hook: Option<FrameHook>,
    proxy: EventLoopProxy<Wake>,
    /// The OS windows, one per frame of the editor (WIN-0018), the first one made first.
    frames: Vec<OsFrame>,
    /// The web views, if the window shows web pages.
    web: Option<WebHost>,
    /// The system clipboard, if this run uses it.
    clipboard: Option<Clipboard>,
    /// Report turns of the event loop that take this long (`EDOM_TRACE_STALLS`).
    stall_trace: Option<Duration>,
    /// The test script being run.
    script: Option<ScriptRun>,
    /// Saves the session, if this run has one.
    session: Option<SessionSaver>,
    mods: ModifiersState,
    /// Where the pointer is, in physical pixels from the corner of the window it is in,
    /// and the frame of that window.
    pointer: Option<(f32, f32)>,
    pointer_frame: FrameId,
    /// The pointer's look as last set: a border between windows shows a resize pointer.
    pointer_shape: petra::Pointer,
    /// The main button is down after a press on text, so moving drags a selection.
    left_held: bool,
    /// While the trackpad scrolls: until when frames are paced to the display (EN-0006).
    scroll_pacing: Option<Instant>,
    /// A key held down that edom repeats itself, and when it next repeats (EV-0017).
    held: crate::held::HeldKey,
    /// When the window was created.
    started: Option<Instant>,
    bench: Option<Bench>,
    report: Report,
    error: Option<String>,
    /// A command asked to quit.
    quit: bool,
    /// The quit is a restart (`restart-edom`).
    restart: bool,
    /// macOS asked to quit and waits for edom's answer ([`App::settle_system_quit`]).
    system_quit: bool,
    /// The signal the run is quitting for, if it is: a second one is not a second quit.
    quit_signal: Option<petra::edom_terminal::QuitSignal>,
    /// The after-loop steps have run ([`after_loop`]): a quit macOS asked for runs them
    /// before AppKit ends the process, and they are not run twice.
    after_loop_done: bool,
    /// One of edom's windows has the keyboard (its last `Focused` said so).
    has_keyboard: bool,
    /// The system's input methods are on in the windows (spec/input/keymaps.md#R106).
    ime_allowed: bool,
    /// Where the input methods were last told the cursor is, in physical pixels.
    ime_area: Option<(u32, u32, u32, u32)>,
    /// The last key that went down and has not come up, and where it is on the keyboard:
    /// the letter whose accent menu a composition may be (R109).
    last_down: Option<(KeyChord, Option<winit::keyboard::PhysicalKey>)>,
    /// The appearance the window was given for the editor's theme.
    appearance: WindowAppearance,
    /// The session is restored: what other applications asked to open may be opened.
    open_ready: bool,
    /// The panics caught, by site, and whether that made degraded mode (SHELL-0002).
    guard: crate::panics::Guard,
    /// In degraded mode: the editor of its own the notice is drawn from, made when first
    /// drawn.
    notice: Option<Box<petra::Editor>>,
    /// The notice is being drawn: a panic now is the notice's.
    drawing_notice: bool,
    /// Drawing the notice panicked: nothing more is drawn.
    notice_failed: bool,
    /// This start's marker, until [`crate::startup::RUNNING_GRACE`] after the first frame,
    /// or a quit (SHELL-0003, R104).
    marker: Option<crate::startup::Marker>,
    /// When the marker goes: set at the first frame.
    marker_until: Option<Instant>,
    /// The frame errors said on standard error lately (R76).
    frame_errors: crate::panics::Said,
}

impl App<'_> {
    fn fail(&mut self, event_loop: &ActiveEventLoop, error: impl std::fmt::Display) {
        self.error.get_or_insert(error.to_string());
        event_loop.exit();
    }

    /// A run given `--bench-keys`, `--script` or `--exit-after-ms`: one that may end at
    /// its first error.
    fn measured(&self) -> bool {
        self.options.bench.is_some()
            || self.options.script.is_some()
            || self.options.exit_after.is_some()
    }

    // See spec/shell/app#R76.
    /// A frame could not be drawn. A measured run ends with the error; a plain one goes
    /// on, with the error said (once a minute per message) and counted as a failure at
    /// `redraw`, as a caught panic is: saving pauses, and repeated ones make degraded mode.
    /// No redraw is asked for here, so a frame that cannot be drawn is not tried again at
    /// once.
    fn frame_failed(&mut self, event_loop: &ActiveEventLoop, error: impl std::fmt::Display) {
        let message = format!("cannot draw a frame: {error}");
        if self.measured() {
            return self.fail(event_loop, message);
        }
        if self.frame_errors.say(&message, Instant::now()) {
            crate::say!("edom-shell: {message}");
            crate::panics::log_error(Site::Redraw, &message);
        }
        self.caught(Site::Redraw);
    }

    /// The pointer moved to (`x`, `y`), or left the window: the part of the interface under
    /// it is highlighted, and the pointer is a hand over one a click does something with.
    fn request_redraw(&self) {
        // Every frame whose drawing is out of date: an edit can show in several.
        let due = self.engine.frames_to_redraw();
        for frame in self.frames.iter().filter(|f| due.contains(&f.id)) {
            frame.window.request_redraw();
        }
    }

    /// The OS window of a frame.
    fn os(&self, frame: FrameId) -> Option<&OsFrame> {
        self.frames.iter().find(|f| f.id == frame)
    }

    /// The window of the frame that has the keyboard, or else the first.
    /// A key was typed in the window of a frame that is not the editor's focused frame:
    /// a prompt keeps the keyboard in its own frame. The key is dropped, the prompt's
    /// window brought forward, and the owner told (spec/core/windows.md#R84).
    fn key_in_another_frame(&mut self) {
        self.held.clear();
        if !self.options.invisible {
            if let Some(window) = self.focused_window() {
                window.focus_window();
            }
        }
        self.engine
            .editor_mut()
            .set_message("A prompt is open in another frame");
        self.after_engine();
    }

    fn focused_window(&self) -> Option<&Arc<Window>> {
        self.os(self.engine.editor().focused_frame())
            .or(self.frames.first())
            .map(|f| &f.window)
    }

    /// The frame a winit window belongs to.
    fn frame_of(&self, window: WindowId) -> Option<FrameId> {
        self.frames
            .iter()
            .find(|f| f.window.id() == window)
            .map(|f| f.id)
    }

    /// Make the OS window of `frame`, at `rect` if it is known, and its surface.
    fn open_window(
        &mut self,
        event_loop: &ActiveEventLoop,
        frame: FrameId,
        rect: Option<ScreenRect>,
    ) -> Result<OsFrame, String> {
        // A saved place is brought onto a screen first (spec/core/session.md#R45).
        let screens = displays(event_loop);
        let rect = rect.map(|rect| onto_screen(rect, &screens));
        let (width, height) = match rect {
            Some(rect) => (rect.width, rect.height),
            None => self.options.size,
        };
        let mut attributes = window_attributes(self.options.titlebar)
            .with_active(self.options.activate)
            .with_visible(!self.options.invisible)
            .with_title(self.options.title.clone())
            .with_inner_size(LogicalSize::new(width, height));
        if let Some(rect) = rect {
            attributes = attributes.with_position(LogicalPosition::new(rect.x, rect.y));
        }
        let window = event_loop
            .create_window(attributes)
            .map(Arc::new)
            .map_err(|error| format!("cannot open a window: {error}"))?;
        // As the other windows: the system's input methods on while text would be taken.
        window.set_ime_allowed(self.ime_allowed);
        // Text the system types with no key press (the Character Viewer, Dictation), which
        // winit drops, is kept for the loop (spec/input/keymaps.md#R110).
        #[cfg(target_os = "macos")]
        {
            let proxy = self.proxy.clone();
            edom_webview::keep_system_text(&*window, move || {
                let _ = proxy.send_event(Wake::SystemText);
            });
        }
        // A window the owner sees: remote control may ask them there (decision 0070).
        if !self.options.invisible {
            self.engine.editor_mut().set_remote_control_window(true);
            // Keys he typed for what was there before do not answer a question that
            // appears (SEC-0086).
            self.engine
                .editor_mut()
                .set_question_delay(petra::edom_core::QUESTION_DELAY);
        }
        let size = window.inner_size();
        let scale = window.scale_factor();
        self.engine.use_frame(frame);
        self.engine.resize(size.width, size.height, scale as f32);
        let surface = self
            .engine
            .create_surface(window.clone(), self.options.present_mode)
            .map_err(|error| error.to_string())?;
        window.request_redraw();
        Ok(OsFrame {
            id: frame,
            window,
            surface,
            scale,
            drawn: 0,
        })
    }

    /// Bring the OS windows in line with the editor's frames (WIN-0018): open a window for
    /// a frame that has none, close the window of a frame that is gone, and focus the
    /// window a command asked for.
    fn sync_frames(&mut self, event_loop: &ActiveEventLoop) {
        if self.frames.is_empty() {
            return;
        }
        let wanted = self.engine.editor().frames();
        let same =
            wanted.len() == self.frames.len() && self.frames.iter().all(|f| wanted.contains(&f.id));
        if same && !self.engine.editor().frame_focus_requested() {
            return;
        }
        // Gone first: the engine stops working on a frame before it forgets it.
        let gone: Vec<FrameId> = self
            .frames
            .iter()
            .map(|f| f.id)
            .filter(|id| !wanted.contains(id))
            .collect();
        if !gone.is_empty() {
            let focused = self.engine.editor().focused_frame();
            self.engine.use_frame(focused);
            for id in gone {
                self.frames.retain(|f| f.id != id);
                self.engine.forget_frame(id);
                if let Some(web) = self.web.as_mut() {
                    web.forget_frame(id);
                }
            }
            if self.frames.is_empty() {
                self.engine.editor_mut().set_remote_control_window(false);
            }
        }
        for id in wanted {
            if self.os(id).is_some() {
                continue;
            }
            let rect = self.engine.editor().frame_screen_rect(id);
            match self.open_window(event_loop, id, rect) {
                Ok(frame) => {
                    if let Some(web) = self.web.as_mut() {
                        web.add_frame(id, &frame.window);
                    }
                    if let Some(rect) = screen_rect(&frame.window) {
                        self.engine.editor_mut().set_frame_screen_rect(id, rect);
                    }
                    self.frames.push(frame);
                }
                Err(error) => {
                    crate::say!("edom-shell: frame {id}: {error}");
                    // The editor keeps no frame it cannot show.
                    let _ = self.engine.editor_mut().delete_frame(id);
                }
            }
        }
        if let Some(frame) = self.engine.editor_mut().take_frame_focus() {
            if self.options.activate && !self.options.invisible {
                if let Some(os) = self.os(frame) {
                    os.window.focus_window();
                }
            }
        }
        let focused = self.engine.editor().focused_frame();
        self.engine.use_frame(focused);
        self.request_redraw();
    }

    /// The single entry point for key chords, real or synthetic.
    fn on_chord(&mut self, chord: KeyChord, received: Instant) {
        self.pull_clipboard();
        self.engine.key_at(chord, received);
        self.input_arrived(received);
        self.after_engine();
    }

    /// The user did something at `now`: the session is not saved until they pause.
    fn input_arrived(&mut self, now: Instant) {
        if let Some(session) = self.session.as_mut() {
            session.activity(now);
        }
        // Counts toward auto-save-interval, and auto-save-timeout starts again (FILES-0018).
        self.engine.editor_mut().auto_save_note_input(now);
    }

    /// Restore the session and open the files named on the command line. Called once, when
    /// the window exists and it is known whether there are web views, so that the pages a
    /// session brings back are opened where pages are shown.
    fn restore_session(&mut self) {
        if let Some(marker) = &self.marker {
            marker.reached(crate::startup::Phase::Restore);
        }
        let safe = self.options.safe_mode.is_some();
        if let Some(path) = self.options.session.clone() {
            // A restore that panics as a whole leaves no saver: one is made below, and
            // saving is paused by the panic.
            let restored = crate::panics::catch(Site::Restore, || {
                let editor = self.engine.editor_mut();
                // Safe mode (SHELL-0003): the file is not read, and not saved over until
                // the owner restores it.
                let options = if safe {
                    crate::session::options_without_loading(editor, &path)
                } else {
                    crate::session::load(editor, &path).0
                };
                SessionSaver::new(options, editor)
            });
            match restored {
                Some(saver) => self.session = Some(saver),
                None => {
                    self.caught(Site::Restore);
                    // The file is looked at again before anything is saved over it
                    // (R100); should that panic too, nothing is saved over it.
                    let looked = crate::panics::catch(Site::Restore, || {
                        crate::session::options_without_loading(self.engine.editor_mut(), &path)
                    });
                    let options = looked.unwrap_or_else(|| {
                        self.caught(Site::Restore);
                        crate::session::SessionOptions {
                            path: path.clone(),
                            save: false,
                        }
                    });
                    self.session = Some(SessionSaver::new(options, self.engine.editor()));
                }
            }
        }
        if let Some(marker) = &self.marker {
            marker.reached(crate::startup::Phase::Drawing);
        }
        // What a crash left unsaved is said (FILES-0018).
        if self.options.session.is_some() {
            let _ = crate::panics::catch(Site::Restore, || {
                self.engine.editor_mut().auto_save_check();
            });
        }
        // Each file or URL of the command line on its own: one that panics does not keep
        // the others from opening, nor the steps of the start after them (R92).
        for file in self.options.files.clone() {
            let opened = crate::panics::catch(Site::Restore, || {
                let editor = self.engine.editor_mut();
                if crate::instance::is_url(&file) {
                    let opened = editor.run_command_with_args(
                        "browse-url-new-buffer",
                        None,
                        vec![petra::edom_core::Value::Str(file.clone())],
                    );
                    if let petra::edom_core::KeyOutcome::Failed { error, .. } = opened {
                        crate::say!("edom-shell: {file}: {}", error.message);
                    }
                } else if let Err(error) = editor.open_file(&file) {
                    crate::say!("edom-shell: {error}");
                }
            });
            if opened.is_none() {
                self.caught(Site::Restore);
            }
        }
    }

    /// `toggle-frame-fullscreen` (windows R88): the focused window into the system's full
    /// screen, a Space of its own as the green button gives, or out of it.
    fn toggle_fullscreen(&mut self) {
        let Some(window) = self.focused_window() else {
            return;
        };
        let full = window.fullscreen().is_some();
        window.set_fullscreen((!full).then_some(winit::window::Fullscreen::Borderless(None)));
    }

    /// Another launch of edom handed this one its request (decision 0036): bring the
    /// window to the front, unhidden and not minimized, unless this run must not take the
    /// keyboard (`--no-activate`).
    fn raise_if_asked(&mut self) {
        if !self.engine.editor_mut().take_raise_request()
            || !self.options.activate
            || self.options.invisible
        {
            return;
        }
        let Some(window) = self.focused_window() else {
            return;
        };
        #[cfg(target_os = "macos")]
        edom_webview::activate_application();
        window.set_minimized(false);
        window.set_visible(true);
        window.focus_window();
    }

    /// What the clock makes due apart from the bench and the script: the engine's own
    /// deadline (the which-key panel) and saving the session once the editor is idle.
    fn tick_engine(&mut self, now: Instant) {
        self.end_scroll_pacing(now);
        if self.engine.next_deadline().is_some_and(|at| now >= at) {
            self.engine.tick(now);
            self.after_engine();
        }
        // Saving the web views' cookies a moment after they changed.
        if let Some(web) = self.web.as_mut() {
            web.tick(now);
        }
    }

    /// Save the session if the editor has been idle long enough.
    fn tick_session(&mut self, now: Instant) {
        if let Some(session) = self.session.as_mut() {
            session.tick(self.engine.editor(), now);
        }
    }

    /// The trackpad scrolled at `now` in gesture phase `phase`: present with vsync until
    /// shortly after the gesture (or the momentum after it) ends, so that every refresh of
    /// the display shows one position. Only when frames are otherwise presented at once.
    fn pace_scroll(&mut self, now: Instant, phase: winit::event::TouchPhase) {
        if self.options.present_mode != PresentMode::Immediate {
            return;
        }
        // The momentum phase starts right after the finger's ends: keep pacing over the gap.
        let linger = match phase {
            winit::event::TouchPhase::Ended | winit::event::TouchPhase::Cancelled => SCROLL_GAP,
            _ => SCROLL_IDLE,
        };
        self.scroll_pacing = Some(now + linger);
        for frame in &mut self.frames {
            self.engine
                .set_present_mode(&mut frame.surface, PresentMode::Vsync);
        }
    }

    /// Present at once again once the trackpad has been still for a while.
    fn end_scroll_pacing(&mut self, now: Instant) {
        if self.scroll_pacing.is_some_and(|until| now >= until) {
            self.scroll_pacing = None;
            for frame in &mut self.frames {
                self.engine
                    .set_present_mode(&mut frame.surface, self.options.present_mode);
            }
        }
    }

    /// When [`App::tick_engine`] next has something to do.
    fn engine_deadline(&self) -> Option<Instant> {
        let session = self
            .session
            .as_ref()
            .and_then(|session| session.deadline(self.engine.editor()));
        let web = self.web.as_ref().and_then(WebHost::deadline);
        let auto_save = self.engine.editor().auto_save_deadline();
        [
            self.engine.next_deadline(),
            session,
            self.scroll_pacing,
            web,
            auto_save,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// After the engine handled a key or Lisp messages: do what commands asked of the window
    /// and ask for a frame if what is on screen is out of date.
    fn after_engine(&mut self) {
        self.deliver_open_requests();
        self.sync_appearance();
        self.sync_web();
        self.push_clipboard();
        let requests = self.engine.take_requests();
        self.quit |= requests.quit;
        self.restart |= requests.restart;
        if requests.fullscreen {
            self.toggle_fullscreen();
        }
        self.settle_system_quit();
        self.sync_secure_input();
        self.sync_ime();
        self.sync_accessible();
        self.raise_if_asked();
        self.request_redraw();
    }

    // See spec/input/keymaps.md#R106.
    /// The system's input methods (Dictation's marked text, the accent menu of a held
    /// letter, Kotoeri, ...) on in the windows while text the system types would be taken
    /// where the keyboard is, off otherwise: a held `l` in normal state repeats rather
    /// than opening the accent menu. While they are on, they are told where the cursor
    /// is, so that their windows open at it.
    fn sync_ime(&mut self) {
        let wanted = !self.quit && self.engine.editor().system_text_taken();
        if wanted != self.ime_allowed {
            self.ime_allowed = wanted;
            self.ime_area = None;
            for os in &self.frames {
                os.window.set_ime_allowed(wanted);
            }
        }
        if !wanted {
            return;
        }
        let Some(rect) = self.engine.renderer().cursor_rect() else {
            return;
        };
        let area = (rect.x, rect.y, rect.width.max(1), rect.height.max(1));
        if self.ime_area == Some(area) {
            return;
        }
        self.ime_area = Some(area);
        if let Some(window) = self.focused_window() {
            window.set_ime_cursor_area(
                PhysicalPosition::new(area.0, area.1),
                PhysicalSize::new(area.2, area.3),
            );
        }
    }

    // See spec/shell/app.md#R114 to #R119.
    /// While VoiceOver is on, the window with the keyboard exposes the text around point,
    /// its selection, the mode line and the echo area to the accessibility API; only what
    /// changed is set again.
    #[cfg(target_os = "macos")]
    fn sync_accessible(&mut self) {
        if !edom_webview::voice_over_on() {
            return;
        }
        let Some(window) = self.focused_window().cloned() else {
            return;
        };
        let view = self.engine.editor().accessible_view();
        let scale = window.scale_factor().max(1.0);
        let line_height = self
            .engine
            .renderer()
            .echo_rect()
            .map_or(16, |rect| (f64::from(rect.height) / scale).round() as u32);
        let accessible = edom_webview::Accessible {
            label: view.label,
            text: view.text,
            selection: view.selection,
            insertion_line: view.insertion_line,
            mode_line: view.mode_line,
            echo: view.echo,
            prompt: view.prompt,
            echo_secret: view.echo_secret,
            line_height,
        };
        edom_webview::set_accessible(&*window, &accessible);
    }

    #[cfg(not(target_os = "macos"))]
    fn sync_accessible(&mut self) {}

    // See spec/input/keymaps.md#R107 and #R108.
    /// Text the system typed (committed): to the terminal's program, typed as keys through
    /// the usual path, or refused with a word.
    fn system_text(&mut self, text: &str) {
        let received = Instant::now();
        let typed = type_system_text(
            self,
            text,
            |app| app.engine.editor_mut(),
            |app, chord| app.on_chord(chord, received),
        );
        if !typed {
            self.input_arrived(received);
        }
        self.after_engine();
    }

    // See spec/input/keymaps.md#R109.
    /// What the system is composing changed (empty: it ended): shown in the echo area,
    /// and taken as the accent menu of the letter still held when it starts as that letter.
    fn system_preedit(&mut self, text: &str) {
        let held = self.last_down.and_then(|(chord, _)| match chord.key {
            petra::edom_core::Key::Char(c) if chord.mods == petra::edom_core::Modifiers::NONE => {
                Some(c)
            }
            _ => None,
        });
        self.engine.editor_mut().system_preedit(text, held);
        self.after_engine();
    }

    // See spec/shell/app#R110, spec/shell/app#R113 and spec/web/browser-security.md#R46.
    /// Secure event input on while a secret prompt, a terminal whose program reads a
    /// password, or a page's secret field has the keyboard; off otherwise. The terminal the window with the
    /// keyboard shows is the one watched for a password read (every 100 ms, off this
    /// thread).
    fn sync_secure_input(&mut self) {
        let editor = self.engine.editor_mut();
        let current = editor.current_buffer();
        let watched =
            (self.has_keyboard && !self.quit && editor.is_terminal(current)).then_some(current);
        editor.terminal_watch_secret(watched);
        // A page's secret field too (spec/web/browser-security.md#R46): WebKit's own
        // secure input covers only a `type=password` field of a first-responder view.
        let typed_secret = watched.is_some_and(|buffer| editor.terminal_reads_secret(buffer))
            || editor.web_secret_field_has_keys();
        let on = secure_input_wanted(
            self.quit,
            self.has_keyboard,
            self.engine.editor().minibuffer(),
            typed_secret,
        );
        #[cfg(target_os = "macos")]
        edom_webview::set_secure_input(on);
        #[cfg(not(target_os = "macos"))]
        let _ = on;
    }

    // See spec/shell/app#R106.
    /// macOS asked to quit: auto-save every modified buffer, then quit, or ask about unsaved
    /// work first. The answer to macOS waits for the question ([`App::settle_system_quit`]).
    fn system_quit_asked(&mut self) {
        self.system_quit = true;
        if !self.quit {
            // In degraded mode no question can be shown: the auto-saves keep the text.
            let ask = !self.guard.degraded();
            let asking = self.engine.editor_mut().begin_system_quit(ask);
            #[cfg(target_os = "macos")]
            if asking == petra::edom_core::SystemQuit::Asking && !self.options.invisible {
                // The question is to be seen: a hidden edom comes to the front.
                edom_webview::activate_application();
            }
            #[cfg(not(target_os = "macos"))]
            let _ = asking;
        }
        self.after_engine();
    }

    /// The question of a quit macOS asked for was answered no or cancelled: tell macOS,
    /// which stops the log out. A yes is answered when the quit has run ([`App::finish`]).
    fn settle_system_quit(&mut self) {
        if self.system_quit && !self.quit && self.engine.editor().minibuffer().is_none() {
            self.system_quit = false;
            #[cfg(target_os = "macos")]
            edom_webview::reply_system_quit(false);
        }
    }

    // See spec/shell/app#R107.
    /// A quit signal: every modified buffer auto-saved, then the quit without questions. A
    /// second signal while the quit runs changes nothing.
    fn signal_quit(&mut self, signal: petra::edom_terminal::QuitSignal) {
        if self.quit_signal.is_some() {
            return;
        }
        self.quit_signal = Some(signal);
        self.engine.editor_mut().begin_system_quit(false);
        self.after_engine();
    }

    /// Give the window the appearance of the theme chosen (`load-theme`), or none of its
    /// own for `auto`; then the system's appearance is the editor's to know again.
    fn sync_appearance(&mut self) {
        let Some(window) = self.frames.first().map(|f| f.window.clone()) else {
            return;
        };
        let choice = self.engine.editor().theme_choice();
        if let Some(theme) = self.appearance.update(choice) {
            for frame in &self.frames {
                frame.window.set_theme(theme);
            }
            if theme.is_none() {
                if let Some(system) = window.theme() {
                    self.engine
                        .editor_mut()
                        .set_system_appearance(appearance_of(system));
                }
            }
        }
    }

    /// Text copied in another application since the last look becomes the newest kill.
    fn pull_clipboard(&mut self) {
        let Some(clipboard) = self.clipboard.as_mut() else {
            return;
        };
        if let Some(pasted) = clipboard.changed() {
            self.engine
                .editor_mut()
                .clipboard_arrived_marked(pasted.text, pasted.marked);
        }
    }

    /// The newest kill, when it is new, becomes the clipboard's text; files copied as files
    /// become its content.
    fn push_clipboard(&mut self) {
        let Some(clipboard) = self.clipboard.as_mut() else {
            return;
        };
        if let Some(write) = self.engine.editor_mut().clipboard_write() {
            clipboard.write(&write.text, write.concealed);
        }
        if let Some(files) = self.engine.editor_mut().clipboard_files_write() {
            if !clipboard.write_files(&files) {
                self.engine
                    .editor_mut()
                    .set_message("macOS did not take the files for the clipboard");
            }
        }
    }

    /// Bring the web views in line with what the engine says about its web surfaces.
    fn sync_web(&mut self) {
        if let Some(web) = self.web.as_mut() {
            let scales: Vec<(FrameId, f64)> = self.frames.iter().map(|f| (f.id, f.scale)).collect();
            web.sync(self.engine, &scales);
        }
    }

    /// Hand what the web views have reported to the engine.
    fn pump_web(&mut self) {
        let Some(web) = self.web.as_mut() else {
            return;
        };
        web.pump(self.engine);
        let notes = web.take_notes();
        if let Some(script) = self.script.as_mut() {
            for note in notes {
                script.note(note);
            }
        }
        self.after_engine();
    }

    /// Run the test script as far as it goes without waiting.
    fn run_script(&mut self, event_loop: &ActiveEventLoop) {
        let Some(script) = self.script.as_mut() else {
            return;
        };
        if self.report.frames == 0 && self.started.is_some_and(|at| at.elapsed().as_secs() < 5) {
            // The first frame says where the page goes.
            return;
        }
        script.set_os_frames(self.frames.iter().map(|f| (f.id, f.drawn)).collect());
        let asks = script.advance(self.engine, self.web.as_mut());
        let finished = script.finished;
        for ask in asks {
            match ask {
                Ask::Activate if self.options.invisible => {
                    // Making it key would order the window onto the screen.
                    return self.fail(event_loop, "activate: the window is invisible (WV-0058)");
                }
                Ask::Activate => {
                    if let Some(window) = self.focused_window() {
                        window.focus_window();
                    }
                }
                Ask::Hide => {
                    if let Some(window) = self.focused_window() {
                        hide_application(window);
                    }
                }
                Ask::Probe(chord) => {
                    let _ = self.proxy.send_event(Wake::Probe(Instant::now(), chord));
                }
                Ask::Resize(width, height) => {
                    // Invisible or not, the window keeps out of sight: only its size
                    // changes, and the resize it reports is handled as any other.
                    if let Some(window) = self.focused_window() {
                        let _ = window.request_inner_size(LogicalSize::new(width, height));
                    }
                }
                Ask::Hold(chord) => self.key_down(chord, None, false, Instant::now()),
                Ask::Lift(chord) => self.key_up(chord, None),
                Ask::Insert(text) => {
                    #[cfg(target_os = "macos")]
                    let taken = self
                        .focused_window()
                        .is_some_and(|window| edom_webview::insert_as_system(&**window, &text));
                    #[cfg(target_os = "macos")]
                    if !taken {
                        return self.fail(event_loop, "insert: the view takes no text");
                    }
                    #[cfg(not(target_os = "macos"))]
                    let _ = text;
                }
            }
        }
        self.after_engine();
        if finished {
            self.quit = true;
            self.finish(event_loop);
        }
    }

    /// End the event loop once the web views' cookies are saved (or that took too long).
    /// Until then the loop goes on, so the views can answer.
    fn finish(&mut self, event_loop: &ActiveEventLoop) {
        // No window will show a question from now on: remote control's are refused
        // `no-window` at once rather than left to time out (remote-control R30).
        self.engine.editor_mut().set_remote_control_window(false);
        let ready = match self.web.as_mut() {
            Some(web) => web.ready_to_quit(self.engine),
            None => true,
        };
        if ready && self.system_quit {
            // AppKit ends the process once it has the answer, without the loop returning:
            // the after-loop steps run first (R106), and the windows are closed before them
            // (R125), since `exiting` will not run. The loop is told to stop as well, in
            // case the answer is never taken.
            self.system_quit = false;
            self.close_windows();
            after_loop(self);
            crate::flush_log();
            #[cfg(target_os = "macos")]
            edom_webview::reply_system_quit(true);
            event_loop.exit();
        } else if ready {
            event_loop.exit();
        } else {
            event_loop.set_control_flow(ControlFlow::WaitUntil(
                Instant::now() + Duration::from_millis(10),
            ));
        }
    }

    fn on_key_event(&mut self, event: &KeyEvent, received: Instant) {
        let unmodified = key_without_modifiers(event);
        let chord = chord_from_key(&event.logical_key, unmodified.as_ref(), self.mods);
        let physical = Some(event.physical_key);
        match (chord, event.state) {
            (Some(chord), ElementState::Pressed) => {
                if !event.repeat {
                    self.last_down = Some((chord, physical));
                }
                self.key_down(chord, physical, event.repeat, received);
            }
            (Some(chord), ElementState::Released) => {
                if self.last_down.is_some_and(|(_, down)| down == physical) {
                    self.last_down = None;
                }
                self.key_up(chord, physical);
            }
            (None, _) => {}
        }
    }

    /// A key went down (`system_repeat`: the system repeating it): handle it, and start
    /// edom's own repeat of it if the editor wants that.
    fn key_down(
        &mut self,
        chord: KeyChord,
        physical: Option<winit::keyboard::PhysicalKey>,
        system_repeat: bool,
        received: Instant,
    ) {
        // The system's repeat of a key edom repeats itself is dropped.
        if !self.held.pressed(chord, system_repeat, received) {
            return;
        }
        let before = self.engine.editor().repeat_context();
        self.on_chord(chord, received);
        if !system_repeat {
            // A key that changed the state, a prompt or the buffer is not repeated: `V`
            // held would leave visual line state again, the `RET` that ran `:w` would go
            // on moving down and clear "Wrote ..." (EV-0023).
            let repeat = self.engine.editor().held_key_repeat(chord, before);
            self.held.start(chord, physical, before, received, repeat);
        }
    }

    /// A key came up. A key that scrolls a page while it is held stops.
    fn key_up(&mut self, chord: KeyChord, physical: Option<winit::keyboard::PhysicalKey>) {
        self.held.released(chord, physical);
        self.engine.editor_mut().key_released(chord);
        self.after_engine();
    }

    /// Send the held key again when its repeat is due, while the editor still wants it
    /// repeated (it stops at insert state, a prompt, a page).
    fn repeat_held_key(&mut self, now: Instant) {
        if self.quit {
            self.held.clear();
        }
        if self.held.deadline().is_none_or(|at| now < at) {
            return;
        }
        let editor = self.engine.editor();
        let repeat = self
            .held
            .chord()
            .and_then(|(chord, context)| editor.held_key_repeat(chord, context));
        if let Some(chord) = self.held.due(now, repeat) {
            self.on_chord(chord, now);
        }
    }

    fn inject_bench_key(&mut self) {
        let Some(bench) = self.bench.as_mut() else {
            return;
        };
        if bench.awaiting.is_some()
            || bench.sent >= bench.options.keys
            || bench.options.script.is_empty()
        {
            return;
        }
        let chord = bench.options.script[bench.sent % bench.options.script.len()];
        bench.sent += 1;
        bench.next_at = None;
        let now = Instant::now();
        bench.awaiting = Some(now);
        self.on_chord(chord, now);
    }

    /// Arrange for the next bench key, or finish.
    fn advance_bench(&mut self, event_loop: &ActiveEventLoop) {
        let Some(bench) = self.bench.as_mut() else {
            return;
        };
        if bench.sent >= bench.options.keys || bench.options.script.is_empty() {
            event_loop.exit();
            return;
        }
        match bench.options.interval {
            Some(interval) => bench.next_at = Instant::now().checked_add(interval),
            None => {
                let _ = self.proxy.send_event(Wake::BenchKey);
            }
        }
    }

    fn redraw(&mut self, event_loop: &ActiveEventLoop, frame: FrameId) {
        if self.guard.degraded() {
            return self.redraw_notice(frame);
        }
        let Some(os) = self.frames.iter_mut().find(|f| f.id == frame) else {
            return;
        };
        let size = os.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return;
        }
        self.engine.use_frame(frame);
        self.engine.resize(size.width, size.height, os.scale as f32);
        // Without a title bar the window has no buttons either (R53): nothing is over the
        // content.
        let inset = title_bar_inset(false, os.window.fullscreen().is_some(), os.scale);
        self.engine.set_title_bar_inset(inset);

        let (timing, timings) = match self.engine.render_to_surface(&mut os.surface) {
            Ok(Some(drawn)) => {
                os.drawn += 1;
                (drawn.timing, drawn.render)
            }
            // Occluded or minimised: nothing was shown. A redraw comes when it is visible.
            Ok(None) => {
                os.drawn += 1;
                FIRST_FRAME.call_once(|| crate::startup_mark("first frame built (occluded)"));
                first_frame_drawn(&self.marker, &mut self.marker_until);
                return;
            }
            Err(error) => return self.frame_failed(event_loop, error),
        };
        let (render_start, presented_at) = (timing.render_start, timing.presented_at);
        self.report.frames += 1;
        FIRST_FRAME.call_once(|| crate::startup_mark("first frame presented"));
        // The start finished (SHELL-0003), once it has run a while (R104).
        first_frame_drawn(&self.marker, &mut self.marker_until);
        self.report.size = os.surface.size();
        // The frame's layout says where the page goes.
        self.sync_web();
        if let (Some(script), Some(latency)) = (self.script.as_mut(), timing.input_to_present()) {
            script.frame_presented(latency);
        }
        if let Some(hook) = self.hook.as_mut() {
            hook(timing);
        }
        // The frame itself can leave another one due: scrolling a page takes point along,
        // and the cursor is drawn where it went.
        self.request_redraw();
        let focused = self.engine.editor().focused_frame();
        self.engine.use_frame(focused);

        let Some(bench) = self.bench.as_mut() else {
            return;
        };
        match (bench.awaiting.take(), timing.input_at) {
            (Some(_), Some(input_at)) => {
                let report = &mut bench.report;
                report
                    .input_to_present
                    .push(presented_at.saturating_duration_since(input_at));
                report
                    .queue
                    .push(render_start.saturating_duration_since(input_at));
                report.frames.push(timings);
                if bench.options.wait_for_gpu {
                    if let Err(error) = self.engine.wait_for_gpu() {
                        return self.fail(event_loop, error);
                    }
                    report.input_to_gpu_done.push(input_at.elapsed());
                }
                self.advance_bench(event_loop);
            }
            // The first frame: the window is up, start injecting.
            (None, _) if bench.sent == 0 && bench.next_at.is_none() => {
                self.advance_bench(event_loop);
            }
            _ => {}
        }
    }

    /// Since when the bench has been waiting for a frame, if it is.
    fn bench_waiting_since(&self) -> Option<Instant> {
        let bench = self.bench.as_ref()?;
        bench
            .awaiting
            .or((self.report.frames == 0).then_some(self.started?))
    }

    /// Handle everything that is due by the clock.
    fn tick(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        let Some(started) = self.started else {
            return;
        };
        // See spec/shell/app#R66.
        if self
            .options
            .exit_after
            .and_then(|d| started.checked_add(d))
            .is_some_and(|at| now >= at)
        {
            self.quit = true;
            self.finish(event_loop);
            return;
        }
        // The run has lasted RUNNING_GRACE past its first frame: the start finished (R104).
        if self.marker_until.is_some_and(|until| now >= until) {
            self.marker_until = None;
            if let Some(marker) = self.marker.take() {
                marker.finished();
            }
        }
        // Each part on its own: one that keeps panicking does not stop the others
        // (SHELL-0002).
        self.guarded(Site::Tick, |app| app.tick_engine(now));
        self.guarded(Site::SessionSave, |app| app.tick_session(now));
        self.guarded(Site::AutoSave, |app| {
            app.engine.editor_mut().auto_save_tick(now);
        });
        // Failures that lose state, said so far only on standard error (R115).
        self.guarded(Site::Tick, |app| {
            app.engine.editor_mut().show_lost_state();
        });
        // See spec/shell/app#R72.
        // In degraded mode no repeat reaches the editor.
        if !self.guard.degraded() {
            self.guarded(Site::KeyRepeat, |app| app.repeat_held_key(now));
        }
        self.guarded(Site::Script, |app| app.run_script(event_loop));
        let Some(bench) = self.bench.as_ref() else {
            return;
        };
        let stall = bench.options.stall_timeout;
        if self
            .bench_waiting_since()
            .and_then(|since| since.checked_add(stall))
            .is_some_and(|at| now >= at)
        {
            let message = format!(
                "bench stalled: no frame was presented within {stall:?} (after {} of {} keys); \
                 is the window visible?",
                bench.report.input_to_present.len(),
                bench.options.keys
            );
            return self.fail(event_loop, message);
        }
        if bench.next_at.is_some_and(|at| now >= at) {
            self.inject_bench_key();
        }
    }

    /// The next instant `tick` has something to do.
    fn next_deadline(&self) -> Option<Instant> {
        let started = self.started?;
        // See spec/shell/app#R66.
        let exit = self.options.exit_after.and_then(|d| started.checked_add(d));
        let bench = self.bench.as_ref().and_then(|bench| {
            let stall = self
                .bench_waiting_since()
                .and_then(|since| since.checked_add(bench.options.stall_timeout));
            [stall, bench.next_at].into_iter().flatten().min()
        });
        // A script looks at its conditions again every few milliseconds.
        let script = self
            .script
            .as_ref()
            .filter(|script| !script.finished)
            .and_then(|_| Instant::now().checked_add(SCRIPT_TICK));
        let held = self.held.deadline();
        [
            exit,
            bench,
            script,
            held,
            self.marker_until,
            self.engine_deadline(),
        ]
        .into_iter()
        .flatten()
        .min()
    }
}

impl ApplicationHandler<Wake> for App<'_> {
    // Every handler runs through `guarded`: a panic is caught, logged and said, and the
    // event loop goes on (SHELL-0001, SHELL-0002). AppKit's callbacks cannot unwind.
    fn new_events(&mut self, event_loop: &ActiveEventLoop, _cause: StartCause) {
        self.guarded(Site::Tick, |app| app.tick(event_loop));
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        self.guarded(Site::Start, |app| app.resume(event_loop));
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, wake: Wake) {
        self.guarded(Site::Wake, |app| app.on_user_event(wake));
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let site = match &event {
            WindowEvent::KeyboardInput { .. } => Site::Key,
            WindowEvent::RedrawRequested => Site::Redraw,
            WindowEvent::MouseInput { .. }
            | WindowEvent::CursorMoved { .. }
            | WindowEvent::CursorLeft { .. }
            | WindowEvent::MouseWheel { .. } => Site::Pointer,
            _ => Site::Window,
        };
        self.guarded(site, |app| app.on_window_event_at(event_loop, id, event));
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if !self.guarded(Site::AboutToWait, |app| app.before_waiting(event_loop)) {
            // Whatever failed, a quit still quits, and the loop still sleeps.
            if self.quit {
                event_loop.exit();
            } else {
                event_loop.set_control_flow(ControlFlow::Wait);
            }
        }
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        // See spec/shell/app#R83.
        // The session is saved after the loop has returned ([`run`]), each part guarded.
        self.guarded(Site::Exiting, |app| {
            app.held.clear();
            app.close_windows();
        });
    }
}

impl App<'_> {
    /// Close every window while AppKit's loop still runs, before the session is saved and
    /// the process exits (spec/shell/app#R125). A window manager learns that a window went
    /// from its close; one still open when the process exits is missed: AeroSpace kept a
    /// quit edom's windows as tiles, and the next edom (a restart, `SPC q R`) shared the
    /// workspace with them. The editor already has every window's place (`report_place`).
    fn close_windows(&mut self) {
        for frame in &self.frames {
            frame.window.set_visible(false);
        }
        self.frames.clear();
    }

    /// Run `f` as `site`; if it panics, say so, count it, pause saving and perhaps go into
    /// degraded mode ([`App::caught`]). Whether it returned.
    fn guarded(&mut self, site: Site, f: impl FnOnce(&mut Self)) -> bool {
        match crate::panics::catch(site, || f(self)) {
            Some(()) => true,
            None => {
                self.caught(site);
                false
            }
        }
    }

    /// A panic at `site` was caught (and logged by the hook). What the editor holds may be
    /// half changed: automatic saving pauses until the owner says to go on, the echo area
    /// says so, and after [`crate::panics::DEGRADED_AFTER`] in a short time the window goes
    /// into degraded mode. A frame is asked for, except after a panic while drawing one:
    /// that would draw, and panic, again at once.
    fn caught(&mut self, site: Site) {
        // A panic between turning secure input on and off never leaves it on (R110); the
        // next `after_engine` turns it on again if a secret prompt still has the keyboard.
        #[cfg(target_os = "macos")]
        edom_webview::set_secure_input(false);
        let verdict = self.guard.caught(site, Instant::now());
        if self.drawing_notice {
            self.drawing_notice = false;
            self.notice_cannot_be_drawn();
            return;
        }
        if matches!(site, Site::Key | Site::KeyRepeat) {
            // A held key that panics is not repeated.
            self.held.clear();
        }
        let log = crate::panic_log_shown();
        let told = crate::panics::catch(site, || {
            let editor = self.engine.editor_mut();
            editor.pause_saving(format!("an internal error in a {} was caught", site.name()));
            editor.set_message(format!(
                "edom hit an internal error handling a {}; it was logged to {}, which can \
                 hold text from your buffers: read it before you share it. Automatic \
                 saving is paused: M-x resume-automatic-saving goes on, \
                 M-x save-buffers-restart-edom saves every buffer and restarts",
                site.name(),
                log
            ));
        });
        if told.is_none() {
            crate::say!("edom-shell: an internal error was caught; the editor could not be told");
        }
        if verdict == Verdict::Degrade {
            // See spec/shell/app#R72.
            // Whatever the site, a key held now is not repeated into the session.
            self.held.clear();
            crate::say!(
                "edom-shell: {} internal errors in a short time; degraded mode",
                crate::panics::DEGRADED_AFTER
            );
            for frame in &self.frames {
                frame.window.request_redraw();
            }
            return;
        }
        if site != Site::Redraw {
            let _ = crate::panics::catch(site, || self.request_redraw());
        }
    }

    /// Drawing the notice failed: nothing more is drawn, and the windows' titles say what to
    /// press (R38, R74).
    fn notice_cannot_be_drawn(&mut self) {
        self.notice_failed = true;
        crate::say!(
            "edom-shell: the notice of repeated internal errors could not be drawn either; \
             the log is {}",
            crate::panic_log_shown()
        );
        for frame in &self.frames {
            frame
                .window
                .set_title("edom hit repeated internal errors: press s, c or q");
        }
    }

    /// Degraded mode (SHELL-0002): draw the notice, from an editor of its own, in place of
    /// the session's frame.
    fn redraw_notice(&mut self, frame: FrameId) {
        if self.notice_failed {
            return;
        }
        let Some(os) = self.frames.iter_mut().find(|f| f.id == frame) else {
            return;
        };
        let size = os.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return;
        }
        self.drawing_notice = true;
        let notice = self.notice.get_or_insert_with(|| {
            Box::new(notice_editor(self.guard.total(), &crate::panic_log_shown()))
        });
        self.engine.use_frame(frame);
        self.engine.resize(size.width, size.height, os.scale as f32);
        let drawn = self
            .engine
            .render_editor_to_surface(notice, &mut os.surface);
        self.drawing_notice = false;
        // See spec/shell/app#R74.
        // A notice that cannot be drawn is as one that panicked: titles say what to press.
        if let Err(error) = drawn {
            crate::say!("edom-shell: cannot draw the notice: {error}");
            self.notice_cannot_be_drawn();
        }
    }

    /// A key in degraded mode: `s` saves every buffer and restarts, `c` goes on as
    /// before, `q` quits. Nothing else is read.
    fn degraded_key(&mut self, chord: KeyChord) {
        if chord == KeyChord::char('s') {
            let failed = self.engine.editor_mut().save_all_file_buffers();
            if failed.is_empty() {
                self.restart = true;
                self.quit = true;
            } else if let Some(notice) = self.notice.as_mut() {
                notice.set_message(format!("Not saved: {}", failed.join("; ")));
                self.request_notice();
            }
        } else if chord == KeyChord::char('c') {
            self.guard.go_on();
            self.notice = None;
            for frame in &self.frames {
                frame.window.request_redraw();
            }
        } else if chord == KeyChord::char('q') {
            self.quit = true;
        }
    }

    fn request_notice(&self) {
        for frame in &self.frames {
            frame.window.request_redraw();
        }
    }

    /// Before the loop sleeps: quit if asked, open and close frames' windows, and sleep
    /// until the next thing due.
    fn before_waiting(&mut self, event_loop: &ActiveEventLoop) {
        if self.quit {
            self.finish(event_loop);
            return;
        }
        if !self.guard.degraded() {
            self.sync_frames(event_loop);
        }
        event_loop.set_control_flow(match self.next_deadline() {
            Some(deadline) => ControlFlow::WaitUntil(deadline),
            None => ControlFlow::Wait,
        });
    }

    /// Open the first window and set everything up, once.
    fn resume(&mut self, event_loop: &ActiveEventLoop) {
        if !self.frames.is_empty() {
            return;
        }
        let first = self.engine.editor().focused_frame();
        let frame = match self.open_window(event_loop, first, None) {
            Ok(frame) => frame,
            Err(error) => return self.fail(event_loop, error),
        };
        crate::startup_mark("window and surface created");
        let window = frame.window.clone();
        self.report.scale_factor = frame.scale;
        if let Some(system) = window.theme() {
            self.engine
                .editor_mut()
                .set_system_appearance(appearance_of(system));
        }
        self.report.adapter = self.engine.adapter_name();
        self.report.refresh_millihertz = window
            .current_monitor()
            .and_then(|monitor| monitor.refresh_rate_millihertz());
        self.started = Some(Instant::now());
        self.frames.push(frame);
        // Each step on its own: a panic in one is caught, logged and counted, and the
        // steps after it still run, so that the run never lacks its session saver, its
        // trust file or open requests (spec/shell/app#R92).
        self.guarded(Site::Start, |app| {
            if app.options.clipboard {
                app.clipboard = Some(Clipboard::new());
            }
        });
        self.guarded(Site::Start, |app| app.start_web(first, &window));
        crate::startup_mark("web host set up");
        self.guarded(Site::Start, Self::start_files);
        self.restore_session();
        crate::startup_mark("session restored");
        self.guarded(Site::Start, |app| {
            app.place_first_frame(event_loop, first, &window);
        });
        // What other applications asked to open while edom launched: on the next turn.
        self.open_ready = true;
        let _ = self.proxy.send_event(Wake::Open);
        // The session may have chosen a theme.
        self.guarded(Site::Start, Self::sync_appearance);
    }

    /// The web host, its cookies, extensions and blocker, for the first window.
    fn start_web(&mut self, first: FrameId, window: &Window) {
        if self.options.web {
            // The views report from inside AppKit's event handling; the loop is woken to
            // take what they said.
            let proxy = self.proxy.clone();
            self.web = WebHost::new(self.options.web_inspectable, move || {
                let _ = proxy.send_event(Wake::Web);
            });
            if let Some(web) = self.web.as_mut() {
                web.add_frame(first, window);
                self.engine.set_web_host(true);
                // The system's WebKit is edom's engine: `web-page-info` says which.
                self.engine
                    .editor_mut()
                    .set_web_engine_version(edom_webview::webkit_version());
                self.engine.editor_mut().set_share_host(true);
                // The cookies of the profiles are read on a thread of their own; pages
                // wait for them, the window does not.
                let proxy = self.proxy.clone();
                web.start_cookies(&self.options.web_data, move || {
                    let _ = proxy.send_event(Wake::Web);
                });
                // In the owner's run the files of grants are sealed with the cookie key
                // (SEC-0066): they are read once it is.
                if web.cookies_waiting() {
                    self.engine.editor_mut().web_files_wait_for_seal();
                }
                // What sites were allowed for good (P-01) is kept beside the jars; a run
                // with no web dir keeps it for the run only.
                let permissions = self.options.web_data.dir.as_ref().and_then(|dir| {
                    crate::web::web_dir_ready(dir).then(|| dir.join(crate::web::PERMISSIONS_FILE))
                });
                let https_hosts = permissions
                    .as_ref()
                    .and_then(|file| Some(file.parent()?.join(crate::web::HTTPS_HOSTS_FILE)));
                self.engine
                    .editor_mut()
                    .set_web_permissions_file(permissions.clone());
                // The certificates the owner pinned for hosts of the home network (SEC-0076).
                let certificates = permissions
                    .as_ref()
                    .and_then(|file| Some(file.parent()?.join("certificates")));
                self.engine
                    .editor_mut()
                    .set_web_certificates_file(certificates);
                self.engine
                    .editor_mut()
                    .set_web_https_hosts_file(https_hosts);
                // The enabled web extensions and the answers about them are kept beside
                // them too; the applications are searched on a thread of their own.
                let extensions = self.options.web_data.dir.as_ref().and_then(|dir| {
                    crate::web::web_dir_ready(dir).then(|| dir.join(crate::web::EXTENSIONS_FILE))
                });
                self.engine.editor_mut().set_web_extensions_file(extensions);
                let proxy = self.proxy.clone();
                web.start_extensions(self.engine, &self.options.web_extensions, move || {
                    let _ = proxy.send_event(Wake::Web);
                });
                // A script's keys have no releases; it says so itself (`press`).
                self.engine
                    .editor_mut()
                    .set_key_releases(self.script.is_none());
                // The blocker's rules are for web views. Its lists are fetched and
                // converted on a thread of the core's and compiled by WebKit; nothing
                // here waits for them.
                if let Some(dir) = self.options.blocker.clone() {
                    web.set_rule_store(Some(&dir.join("compiled")));
                    let proxy = self.proxy.clone();
                    web.set_rule_compiler(move || {
                        let _ = proxy.send_event(Wake::Web);
                    });
                    self.engine.editor_mut().set_blocker_dir(Some(dir));
                }
            } else {
                crate::say!(
                    "edom-shell: no web view here; pages are shown by the built-in renderer"
                );
            }
        }
        // The history waits for the cookie key only if it is coming (spec/web/
        // browser-security.md#R48); otherwise it is read plain now.
        if !self.web.as_ref().is_some_and(|web| web.cookies_waiting()) {
            self.engine.editor_mut().history_seal_not_coming();
        }
    }

    /// The grants, trust and package files and the init file's digest, each on its own
    /// (R92): a panic in one leaves the others set.
    fn start_files(&mut self) {
        // After the seal is known to be coming, if it is: the grants file and the record
        // of the init file are sealed with it, and read once it is in.
        let grants = self.options.grants.clone();
        self.guarded(Site::Start, |app| {
            app.engine.editor_mut().set_grants_file(grants)
        });
        // The trusted directories likewise (SEC-0109): until they are read nothing saved
        // is trusted and nothing about trust is asked.
        if let Some(trust) = self.options.trust.clone() {
            let approvals = trust.with_file_name("owner-libraries");
            self.guarded(Site::Start, |app| {
                if let Err(error) = app.engine.editor_mut().set_trust_file(Some(trust)) {
                    crate::say!("edom-shell: {error}");
                    app.engine.editor_mut().set_message(error.message);
                }
            });
            // The libraries approved to run as the owner, sealed beside the trust file
            // (spec/security/principals.md#R72).
            self.guarded(Site::Start, |app| {
                app.engine
                    .editor_mut()
                    .set_library_approvals_file(Some(approvals));
            });
        }
        // After the grants, which hold the trust in fetched packages' content.
        if let Some(dir) = self.options.package_dir.clone() {
            self.guarded(Site::Start, |app| {
                if let Err(error) = app.engine.editor_mut().set_package_store(Some(dir)) {
                    crate::say!("edom-shell: {error}");
                }
            });
        }
        if let Some((file, digest, record)) = self.options.init_file.clone() {
            self.guarded(Site::Start, |app| {
                app.engine
                    .editor_mut()
                    .set_init_file_digest(file, digest, Some(record));
            });
        }
    }

    /// The session says where the first frame was; the others open at the next turn.
    fn place_first_frame(&mut self, event_loop: &ActiveEventLoop, first: FrameId, window: &Window) {
        let screens = displays(event_loop);
        if let Some(rect) = self
            .engine
            .editor()
            .frame_screen_rect(first)
            .map(|rect| onto_screen(rect, &screens))
        {
            if !self.options.invisible && self.options.bench.is_none() {
                window.set_outer_position(LogicalPosition::new(rect.x, rect.y));
                let _ = window.request_inner_size(LogicalSize::new(rect.width, rect.height));
            }
        }
        if let Some(rect) = screen_rect(window) {
            self.engine.editor_mut().set_frame_screen_rect(first, rect);
        }
    }

    fn on_user_event(&mut self, wake: Wake) {
        let started = Instant::now();
        let what = match &wake {
            Wake::Lisp => "lisp messages",
            Wake::BenchKey => "bench key",
            Wake::Web => "web view events",
            Wake::Probe(..) => "script key",
            Wake::Fonts => "font families",
            Wake::Open => "open requests",
            Wake::SystemQuit => "the system's quit",
            Wake::SystemText => "text the system typed",
            Wake::Signal(..) => "a quit signal",
            Wake::Beat(posted) => {
                // Posted every few milliseconds by another thread: how long it waited
                // says how long the main thread was busy, with whatever it was.
                if let Some(limit) = self.stall_trace {
                    let waited = posted.elapsed();
                    if waited >= limit {
                        crate::trace!(
                            "stall at {} ms: the main thread did not answer for {:.1} ms",
                            crate::clock_ms(),
                            waited.as_secs_f64() * 1e3
                        );
                    }
                }
                return;
            }
        };
        self.on_wake(wake);
        self.trace_stall(what, started);
    }

    fn on_window_event_at(
        &mut self,
        event_loop: &ActiveEventLoop,
        id: WindowId,
        event: WindowEvent,
    ) {
        let Some(frame) = self.frame_of(id) else {
            return;
        };
        let started = Instant::now();
        let what = match &event {
            WindowEvent::KeyboardInput { .. } => "key",
            WindowEvent::RedrawRequested => "redraw",
            WindowEvent::MouseInput { .. } => "click",
            _ => "window event",
        };
        // A bug in a command must not take edom down with every unsaved buffer: the panic
        // is caught by the handler's guard, logged and said (SHELL-0001, SHELL-0002).
        self.on_window_event(event_loop, frame, event);
        self.trace_stall(what, started);
    }
}

impl App<'_> {
    /// With `EDOM_TRACE_STALLS=<ms>` set: say on standard error when one turn of the event
    /// loop held the main thread for that long or longer. While it is held nothing else
    /// of the application moves: no key is read, and the web views' own animations (a
    /// swipe back, a pinch) stand still.
    fn trace_stall(&self, what: &str, started: Instant) {
        let Some(limit) = self.stall_trace else {
            return;
        };
        let took = started.elapsed();
        // Inside AppKit's tracking loop (a swipe between pages is followed by one) any
        // work at all is reported: the swipe's events wait for it (WV-0022).
        let tracking = in_event_tracking();
        if took >= limit || tracking {
            crate::trace!(
                "{} at {} ms: {what} held the main thread {:.1} ms",
                if tracking {
                    "during event tracking"
                } else {
                    "stall"
                },
                crate::clock_ms(),
                took.as_secs_f64() * 1e3
            );
        }
    }

    fn on_wake(&mut self, wake: Wake) {
        match wake {
            Wake::Lisp => {
                self.engine.pump();
                self.after_engine();
            }
            Wake::BenchKey if self.quit => {}
            Wake::BenchKey => self.inject_bench_key(),
            Wake::Beat(_) => {}
            Wake::Fonts => {
                let families = FONT_FAMILIES.lock().ok().and_then(|mut slot| slot.take());
                if let Some(families) = families {
                    self.engine.editor_mut().set_font_families(families);
                }
            }
            Wake::Web => self.pump_web(),
            Wake::Open => self.after_engine(),
            Wake::SystemQuit => self.system_quit_asked(),
            Wake::SystemText =>
            {
                #[cfg(target_os = "macos")]
                for text in edom_webview::take_system_text() {
                    if system_text_reaches_editor(self.quit, self.guard.degraded()) {
                        self.system_text(&text);
                    }
                }
            }
            Wake::Signal(signal) => self.signal_quit(signal),
            // See spec/shell/app#R82.
            Wake::Probe(..) if self.quit => {}
            Wake::Probe(posted, chord) => {
                let queued = posted.elapsed();
                let start = Instant::now();
                self.on_chord(chord, posted);
                if let Some(script) = self.script.as_mut() {
                    script.probe_done(queued, start.elapsed());
                }
            }
        }
    }

    fn on_window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        frame: FrameId,
        event: WindowEvent,
    ) {
        // What the engine does next is about this window's frame: clicks, the pointer,
        // sizes. Keys go to the editor, whose focused frame this is once it has the keyboard.
        if self.guard.degraded() {
            return self.on_degraded_window_event(event_loop, frame, event);
        }
        // See spec/shell/app#R82.
        // Once a quit is requested no key, click or wheel reaches the editor.
        if self.quit && is_input(&event) {
            self.held.clear();
            return;
        }
        if !matches!(event, WindowEvent::RedrawRequested) {
            self.engine.use_frame(frame);
        }
        match event {
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } if key_is_for_another_frame(
                frame,
                self.engine.editor().focused_frame(),
                event.state,
            ) =>
            {
                self.key_in_another_frame();
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } => self.on_key_event(&event, Instant::now()),
            WindowEvent::ModifiersChanged(mods) => self.mods = mods.state(),
            // See spec/input/keymaps.md#R107 to #R109.
            // What the system's input methods give: winit sends it only while they are on
            // (`sync_ime`), to the window with the keyboard.
            WindowEvent::Ime(Ime::Commit(_)) if frame != self.engine.editor().focused_frame() => {
                self.key_in_another_frame();
            }
            WindowEvent::Ime(Ime::Commit(text)) => self.system_text(&text),
            WindowEvent::Ime(Ime::Preedit(text, _)) => self.system_preedit(&text),
            WindowEvent::Ime(Ime::Enabled | Ime::Disabled) => {}
            // Keys that are down when the window loses the keyboard come up elsewhere.
            WindowEvent::Focused(false) => {
                self.last_down = None;
                self.has_keyboard = false;
                self.held.clear();
                self.engine.editor_mut().keys_released();
                // The cursor stops blinking while another application has the keys.
                self.engine.set_has_keyboard(false, Instant::now());
                self.after_engine();
            }
            // A frame's window got the keyboard: that frame is the focused one, and its
            // workspace current (WIN-0018).
            WindowEvent::Focused(true) => {
                self.has_keyboard = true;
                self.sync_secure_input();
                self.engine.set_has_keyboard(true, Instant::now());
                // A question open while edom was in the background is seen from now: the
                // keys typed on coming back do not answer it (keymaps R102).
                self.engine.editor_mut().question_became_visible();
                if self.engine.editor().focused_frame() == frame {
                    // Back from another application on the same frame: focus-in-hook and
                    // the look at files changed meanwhile run all the same (settings R86).
                    self.engine.editor_mut().focus_returned();
                    self.after_engine();
                } else {
                    let _ = self.engine.editor_mut().focus_frame(frame);
                    self.after_engine();
                }
            }
            WindowEvent::Moved(_) => self.report_place(frame),
            WindowEvent::CursorMoved { position, .. } => {
                let (x, y) = (position.x as f32, position.y as f32);
                self.pointer = Some((x, y));
                self.pointer_frame = frame;
                self.pointer_moved(x, y);
            }
            WindowEvent::CursorLeft { .. } => {
                if self.pointer_frame == frame {
                    self.pointer = None;
                }
                self.engine.pointer_left();
                self.set_pointer(petra::Pointer::Default);
                self.request_redraw();
            }
            // A press on a border between windows drags it (decision 0023); one in the strip
            // above the top-left window moves the window, as a title bar would. A click on a
            // part of a mode line runs its command (decision 0022). Any other click follows
            // the link under the pointer or puts point there. A link of a terminal's text
            // opens at the release, so that a drag from it selects (TERM-0055); Command held
            // makes no difference.
            // A mouse's side buttons over edom's own windows: the jump list, as C-o and
            // C-i (over a page they move its history: `Event::Navigate`).
            WindowEvent::MouseInput {
                state: winit::event::ElementState::Pressed,
                button:
                    button @ (winit::event::MouseButton::Back | winit::event::MouseButton::Forward),
                ..
            } => {
                let command = match button {
                    winit::event::MouseButton::Back => "evil-jump-backward",
                    _ => "evil-jump-forward",
                };
                let _ = self.engine.session_mut().run_command(command, None);
                self.after_engine();
            }
            WindowEvent::MouseInput {
                state: winit::event::ElementState::Pressed,
                button: winit::event::MouseButton::Left,
                ..
            } => {
                if let Some((x, y)) = self.pointer.filter(|_| self.pointer_frame == frame) {
                    let now = Instant::now();
                    if self.engine.border_press(x, y, now) {
                        let shape = self.engine.pointer_at(x, y, now);
                        self.set_pointer(shape);
                    } else if self.engine.title_strip_at(x, y) {
                        if let Some(os) = self.os(frame) {
                            let _ = os.window.drag_window();
                        }
                    } else {
                        self.engine.click_at(x, y, now);
                        self.left_held = true;
                    }
                    self.input_arrived(now);
                    self.after_engine();
                }
            }
            WindowEvent::MouseInput {
                state: winit::event::ElementState::Released,
                button: winit::event::MouseButton::Left,
                ..
            } => {
                self.left_held = false;
                if self.engine.text_drag_release().is_some() {
                    // A click on a link of a terminal's text opened it.
                    self.input_arrived(Instant::now());
                    self.after_engine();
                }
                if self.engine.border_release() {
                    if let Some((x, y)) = self.pointer {
                        let shape = self.engine.pointer_at(x, y, Instant::now());
                        self.set_pointer(shape);
                    }
                    self.after_engine();
                }
            }
            // The wheel and the trackpad scroll the window under the pointer: a terminal's
            // program, scrollback or view, any other buffer as Emacs does (TERM-0024).
            // The trackpad's pixels move the view by those pixels, macOS's momentum
            // included; while it scrolls, frames are paced to the display (EN-0006).
            WindowEvent::MouseWheel { delta, phase, .. } => {
                if let Some((x, y)) = self.pointer.filter(|_| self.pointer_frame == frame) {
                    let now = Instant::now();
                    let delta = match delta {
                        winit::event::MouseScrollDelta::LineDelta(_, lines) => {
                            petra::WheelDelta::Lines(lines)
                        }
                        winit::event::MouseScrollDelta::PixelDelta(pixels) => {
                            self.pace_scroll(now, phase);
                            petra::WheelDelta::Pixels(pixels.y as f32)
                        }
                    };
                    if self.engine.wheel_at_time(x, y, delta, now) {
                        self.input_arrived(now);
                        self.after_engine();
                    }
                }
            }
            WindowEvent::RedrawRequested => self.redraw(event_loop, frame),
            // See spec/input/keymaps.md#R103.
            // A hidden or minimised window gets no key-up: a held key stops.
            WindowEvent::Occluded(true) => self.held.clear(),
            WindowEvent::Occluded(false) if self.engine.editor().focused_frame() == frame => {
                // Shown again: a question in it is seen from now (keymaps R102).
                self.engine.editor_mut().question_became_visible();
                self.report_place(frame);
                if let Some(os) = self.os(frame) {
                    os.window.request_redraw();
                }
            }
            WindowEvent::Resized(_) | WindowEvent::Occluded(false) => {
                self.report_place(frame);
                if let Some(os) = self.os(frame) {
                    os.window.request_redraw();
                }
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                // The next frame passes the new scale to the engine.
                if self.frames.first().is_some_and(|f| f.id == frame) {
                    self.report.scale_factor = scale_factor;
                }
                if let Some(os) = self.frames.iter_mut().find(|f| f.id == frame) {
                    os.scale = scale_factor;
                    os.window.request_redraw();
                }
            }
            // System Settings changed the appearance; winit reports it only while the
            // window has none of its own, which is when the theme follows the system.
            WindowEvent::ThemeChanged(theme) => {
                if self.appearance.follows_system() {
                    self.engine
                        .editor_mut()
                        .set_system_appearance(appearance_of(theme));
                    self.after_engine();
                }
            }
            // The close button of one of several frames closes that frame; its workspace
            // stays (WIN-0018). The last one quits as Command-q does, through
            // save-buffers-kill-terminal, which asks about unsaved changes first (Emacs's
            // `handle-delete-frame` runs `save-buffers-kill-emacs` for the last frame); the
            // quit it requests ends the loop at the next `about_to_wait`.
            WindowEvent::CloseRequested if self.frames.len() > 1 => {
                if self.engine.editor_mut().delete_frame(frame).is_ok() {
                    self.sync_frames(event_loop);
                    self.after_engine();
                }
            }
            WindowEvent::CloseRequested => {
                let _ = self
                    .engine
                    .session_mut()
                    .run_command(LAST_FRAME_CLOSED, None);
                self.after_engine();
            }
            _ => {}
        }
    }
}

/// Whether `event` is input the user gave: a key, a click, the pointer or the wheel.
fn is_input(event: &WindowEvent) -> bool {
    input_site(event).is_some()
}

/// The site of an input event ([`is_input`]).
fn input_site(event: &WindowEvent) -> Option<Site> {
    match event {
        // Keys, and what the system's input methods give while they are on (keymaps R106).
        WindowEvent::KeyboardInput { .. } | WindowEvent::Ime(_) => Some(Site::Key),
        WindowEvent::MouseInput { .. }
        | WindowEvent::CursorMoved { .. }
        | WindowEvent::CursorLeft { .. }
        | WindowEvent::MouseWheel { .. }
        | WindowEvent::PinchGesture { .. }
        | WindowEvent::PanGesture { .. }
        | WindowEvent::RotationGesture { .. }
        | WindowEvent::DoubleTapGesture { .. }
        | WindowEvent::TouchpadPressure { .. }
        | WindowEvent::Touch(_) => Some(Site::Pointer),
        _ => None,
    }
}

/// Whether secure event input is to be on: a secret prompt is open (R110), or the terminal
/// the focused window shows reads a password (R113) or a page's secret field has the
/// keyboard (`typed_secret`), an edom window has the keyboard and no quit is under way.
// See spec/shell/app.md#R122.
/// Whether text the system typed reaches the editor: as keys do, not once a quit is
/// asked for and not in degraded mode.
fn system_text_reaches_editor(quitting: bool, degraded: bool) -> bool {
    !quitting && !degraded
}

fn secure_input_wanted(
    quitting: bool,
    has_keyboard: bool,
    prompt: Option<&petra::edom_core::Minibuffer>,
    typed_secret: bool,
) -> bool {
    !quitting
        && has_keyboard
        && (prompt.is_some_and(petra::edom_core::Minibuffer::is_secret) || typed_secret)
}

// See spec/core/windows.md#R84 and spec/input/keymaps.md#R101.
/// Whether a key event from `frame`'s window is to be dropped: the editor's focused frame
/// is another (it stays the prompt's while a prompt is open). A key-up is never dropped:
/// it still ends a held key.
fn key_is_for_another_frame(frame: FrameId, focused: FrameId, state: ElementState) -> bool {
    frame != focused && state == ElementState::Pressed
}

/// What the last frame's close button runs: the quit that asks about unsaved changes.
const LAST_FRAME_CLOSED: &str = "save-buffers-kill-terminal";

impl App<'_> {
    /// A window event in degraded mode: frames are the notice, keys answer it, the window
    /// closes; nothing else reaches the editor.
    fn on_degraded_window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        frame: FrameId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } => {
                let unmodified = key_without_modifiers(&event);
                let chord = chord_from_key(&event.logical_key, unmodified.as_ref(), self.mods);
                match (chord, event.state) {
                    (Some(chord), ElementState::Pressed) => self.degraded_key(chord),
                    // See spec/shell/app#R72.
                    // A release still releases a held key.
                    (Some(chord), ElementState::Released) => {
                        self.held.released(chord, Some(event.physical_key));
                    }
                    (None, _) => {}
                }
            }
            WindowEvent::Focused(false) => {
                self.has_keyboard = false;
                self.held.clear();
                #[cfg(target_os = "macos")]
                edom_webview::set_secure_input(false);
            }
            WindowEvent::ModifiersChanged(mods) => self.mods = mods.state(),
            WindowEvent::RedrawRequested => self.redraw(event_loop, frame),
            WindowEvent::Resized(_) | WindowEvent::Occluded(false) => {
                if let Some(os) = self.os(frame) {
                    os.window.request_redraw();
                }
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                if let Some(os) = self.frames.iter_mut().find(|f| f.id == frame) {
                    os.scale = scale_factor;
                    os.window.request_redraw();
                }
            }
            WindowEvent::CloseRequested => {
                self.quit = true;
                self.finish(event_loop);
            }
            _ => {}
        }
    }

    /// The pointer moved: a border being dragged follows it, and the pointer's look
    /// follows what is under it.
    fn pointer_moved(&mut self, x: f32, y: f32) {
        let now = Instant::now();
        let dragging = self.engine.dragging_border();
        let shape = self.engine.pointer_at(x, y, now);
        self.set_pointer(shape);
        if dragging {
            self.input_arrived(now);
            self.after_engine();
        } else if self.left_held && self.engine.text_drag_to(x, y, now) {
            // A drag over text selects it, as visual state (EN-0019).
            self.input_arrived(now);
            self.after_engine();
        } else if self.engine.needs_redraw() {
            // The highlight of a mode line's part moved.
            self.request_redraw();
        }
    }

    /// Show `shape` as the pointer, if it is not what is shown.
    fn set_pointer(&mut self, shape: petra::Pointer) {
        if self.pointer_shape == shape {
            return;
        }
        self.pointer_shape = shape;
        if let Some(os) = self.os(self.pointer_frame) {
            os.window.set_cursor(cursor_icon(shape));
        }
    }

    /// Tell the editor where a frame's window is now (it moved or was resized), for
    /// windmove between frames and the session.
    fn report_place(&mut self, frame: FrameId) {
        let Some(rect) = self.os(frame).and_then(|os| screen_rect(&os.window)) else {
            return;
        };
        self.engine.editor_mut().set_frame_screen_rect(frame, rect);
    }
}

/// The system's pointer for a [`petra::Pointer`].
fn cursor_icon(shape: petra::Pointer) -> winit::window::CursorIcon {
    use winit::window::CursorIcon;
    match shape {
        petra::Pointer::Default => CursorIcon::Default,
        petra::Pointer::ColResize => CursorIcon::ColResize,
        petra::Pointer::RowResize => CursorIcon::RowResize,
        petra::Pointer::Hand => CursorIcon::Pointer,
    }
}

/// The height of macOS's title bar in points: where the window buttons are when it is
/// hidden and the drawing area reaches the top of the window.
pub const TITLE_BAR_POINTS: f64 = 28.0;

/// How far from the top the top-left window's text starts, in physical pixels, so that
/// window buttons over the content do not cover it: the title bar's height when they are
/// over it, nothing when they are not or in full screen.
pub fn title_bar_inset(buttons_over_content: bool, fullscreen: bool, scale: f64) -> u32 {
    if !buttons_over_content || fullscreen || !scale.is_finite() || scale <= 0.0 {
        return 0;
    }
    (TITLE_BAR_POINTS * scale).round() as u32
}

/// The event loop, set up so that Command chords reach the editor.
///
/// On macOS winit gives an application a default menu whose items have key equivalents:
/// Hide (Cmd+H), Hide Others (Cmd+Option+H) and Quit (Cmd+Q). A key equivalent is taken by
/// the menu before the window sees the key, so with that menu `s-h` would hide the
/// application and never arrive here. The menu is left out: every Command chord goes through
/// the keymap, where edom binds `s-q` to `save-buffers-kill-terminal`, which asks about
/// unsaved changes before it quits, and an init file may bind the others (the owner's binds
/// `s-h` to `workspace-left`).
///
/// An invisible run (WV-0058) has the activation policy `Prohibited`: no Dock icon, no
/// place in Cmd-Tab, and the application cannot become active, so a window manager that
/// follows activations and windows of regular applications never hears of it.
#[cfg(target_os = "macos")]
fn event_loop_builder(activate: bool, invisible: bool) -> EventLoopBuilder<Wake> {
    use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
    let mut builder = EventLoop::<Wake>::with_user_event();
    builder.with_default_menu(false);
    builder.with_activate_ignoring_other_apps(activate && !invisible);
    if invisible {
        builder.with_activation_policy(ActivationPolicy::Prohibited);
    }
    builder
}

#[cfg(not(target_os = "macos"))]
fn event_loop_builder(_activate: bool, _invisible: bool) -> EventLoopBuilder<Wake> {
    EventLoop::<Wake>::with_user_event()
}

/// How often a test script looks at what it is waiting for.
const SCRIPT_TICK: Duration = Duration::from_millis(5);

/// How long frames stay paced to the display after the last trackpad event of a gesture.
const SCROLL_IDLE: Duration = Duration::from_millis(150);

/// How long after a gesture (or its momentum) ends, for the momentum that may follow.
const SCROLL_GAP: Duration = Duration::from_millis(60);

/// Hide the application, which gives the keyboard back to the one that had it.
#[cfg(target_os = "macos")]
fn hide_application(_window: &Window) {
    edom_webview::hide_application();
}

#[cfg(not(target_os = "macos"))]
fn hide_application(window: &Window) {
    window.set_visible(false);
}

/// Whether AppKit is running its own event loop on the main thread (following a swipe
/// between pages, a drag, a live resize), whose events wait for whatever we do now.
#[cfg(target_os = "macos")]
fn in_event_tracking() -> bool {
    edom_webview::in_event_tracking()
}

#[cfg(not(target_os = "macos"))]
fn in_event_tracking() -> bool {
    false
}

/// The window: with `titlebar` false (the default), no title bar and no buttons: a
/// borderless window, which macOS draws with square corners, that can still be resized,
/// minimised and taken into full screen (`toggle-frame-fullscreen`); its drawing area is
/// the whole window, and a drag on it does not move it (decision 0023, R53).
#[cfg(target_os = "macos")]
fn window_attributes(titlebar: bool) -> WindowAttributes {
    use winit::platform::macos::{OptionAsAlt, WindowAttributesExtMacOS};
    // Option is Meta: do not let macOS compose characters with it.
    let attributes = Window::default_attributes().with_option_as_alt(OptionAsAlt::Both);
    if titlebar {
        return attributes;
    }
    attributes
        .with_titlebar_hidden(true)
        .with_movable_by_window_background(false)
}

#[cfg(not(target_os = "macos"))]
fn window_attributes(_titlebar: bool) -> WindowAttributes {
    Window::default_attributes()
}

#[cfg(target_os = "macos")]
fn key_without_modifiers(event: &KeyEvent) -> Option<WinitKey> {
    use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
    Some(event.key_without_modifiers())
}

#[cfg(not(target_os = "macos"))]
fn key_without_modifiers(_event: &KeyEvent) -> Option<WinitKey> {
    None
}

// ----- links and files from other applications (WV-0057) ----------------------------------

/// Receive the links and files other applications ask edom to open, from before the
/// application finishes launching (the link that launched it is one). Not in measured runs.
fn listen_for_open_requests(options: &Options, proxy: &EventLoopProxy<Wake>) {
    if options.bench.is_some() {
        return;
    }
    let proxy = std::sync::Mutex::new(proxy.clone());
    crate::system_open::listen(move || {
        if let Ok(proxy) = proxy.lock() {
            let _ = proxy.send_event(Wake::Open);
        }
    });
}

impl App<'_> {
    /// Hand the editor what other applications asked to open, once the session is
    /// restored (what came before waits), and let it open what waited under a prompt.
    fn deliver_open_requests(&mut self) {
        if !self.open_ready {
            return;
        }
        let editor = self.engine.editor_mut();
        let mut source = crate::system_open::AppleEvents;
        if crate::system_open::deliver(editor, &mut source, Instant::now()) {
            self.request_redraw();
        }
    }
}

/// The editor degraded mode draws (SHELL-0002): one of its own, so that whatever the
/// session holds that keeps failing is not drawn, holding the notice and its choices.
fn notice_editor(panics: u64, log: &str) -> petra::Editor {
    let mut notice = petra::Editor::new();
    let text = format!(
        "edom hit repeated internal errors ({panics} so far); each was logged to\n\
         {log}.\n\n\
         Automatic saving stopped at the first one: the session file holds what was there \
         before\n\
         them, and this run's session is written beside it when edom quits.\n\n\
         \x20 s   save every buffer with unsaved changes to its file, and restart edom\n\
         \x20 c   go on as before (saving stays paused until M-x resume-automatic-saving)\n\
         \x20 q   quit\n"
    );
    let buffer = notice.current_buffer();
    let _ = notice.apply_ops(
        buffer,
        &[petra::edom_protocol::Op::Insert { pos: 0, text }],
        petra::edom_core::TxnSource::Native,
        None,
    );
    notice.set_message(
        "edom hit repeated internal errors: s saves all and restarts, c goes on, q quits",
    );
    notice
}

/// A frame was drawn (or built for an occluded window, R27): the first one says the start
/// is running, and the marker goes [`crate::startup::RUNNING_GRACE`] later or at a quit,
/// so that a run brought down a moment after its first frame leads to safe mode at the next
/// start (spec/shell/app#R104).
fn first_frame_drawn(marker: &Option<crate::startup::Marker>, until: &mut Option<Instant>) {
    if until.is_some() {
        return;
    }
    if let Some(marker) = marker {
        marker.reached(crate::startup::Phase::Running);
        *until = Instant::now().checked_add(crate::startup::RUNNING_GRACE);
    }
}

/// The smallest a restored frame is made, in logical points (spec/core/session.md#R45).
const FRAME_MIN: (u32, u32) = (200, 120);

/// The size the first window opens at, in logical points (R22).
const DEFAULT_FRAME: (u32, u32) = (900, 600);

/// `rect`, a frame's saved place in logical points, brought onto a screen of `screens`
/// (the main one first): at least [`FRAME_MIN`], no larger than the screen it ends on, and
/// its top-left inside a screen, else centred on the main one. A session written elsewhere
/// (another display, a planted file) cannot open a window of no size or off every screen.
pub(crate) fn onto_screen(rect: ScreenRect, screens: &[ScreenRect]) -> ScreenRect {
    let inside = |s: &ScreenRect| {
        let (x, y) = (i64::from(rect.x), i64::from(rect.y));
        x >= i64::from(s.x)
            && y >= i64::from(s.y)
            && x < i64::from(s.x) + i64::from(s.width)
            && y < i64::from(s.y) + i64::from(s.height)
    };
    let mut out = ScreenRect {
        width: rect.width.max(FRAME_MIN.0),
        height: rect.height.max(FRAME_MIN.1),
        ..rect
    };
    // No display reported (a closed lid, a display being set up): a saved size is not to be
    // trusted, so the window opens at the default size, where it was (spec/shell/app#R101).
    let Some(main) = screens.first() else {
        return ScreenRect {
            width: DEFAULT_FRAME.0,
            height: DEFAULT_FRAME.1,
            ..rect
        };
    };
    let screen = screens.iter().find(|s| inside(s)).unwrap_or(main);
    out.width = out.width.min(screen.width.max(FRAME_MIN.0));
    out.height = out.height.min(screen.height.max(FRAME_MIN.1));
    if !screens.iter().any(inside) {
        let centre = |start: i32, extent: u32, own: u32| {
            let start = i64::from(start) + (i64::from(extent) - i64::from(own)) / 2;
            start.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
        };
        out.x = centre(main.x, main.width, out.width);
        out.y = centre(main.y, main.height, out.height);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: core/session#R45, shell/app#R77
    #[test]
    fn a_restored_frame_is_brought_onto_a_screen() {
        let main = ScreenRect {
            x: 0,
            y: 0,
            width: 1440,
            height: 900,
        };
        let left = ScreenRect {
            x: -1920,
            y: 0,
            width: 1920,
            height: 1080,
        };
        let screens = [main, left];
        // Of no size: the smallest.
        let tiny = onto_screen(
            ScreenRect {
                x: 10,
                y: 10,
                width: 0,
                height: 0,
            },
            &screens,
        );
        assert_eq!((tiny.width, tiny.height), (200, 120));
        assert_eq!((tiny.x, tiny.y), (10, 10));
        // On the other screen: kept there.
        let there = ScreenRect {
            x: -1000,
            y: 100,
            width: 800,
            height: 600,
        };
        assert_eq!(onto_screen(there, &screens), there);
        // Off every screen: centred on the main one, and no larger than it.
        let far = onto_screen(
            ScreenRect {
                x: 100_000,
                y: -50_000,
                width: 9000,
                height: 9000,
            },
            &screens,
        );
        assert_eq!((far.width, far.height), (1440, 900));
        assert_eq!((far.x, far.y), (0, 0));
        let lost = onto_screen(
            ScreenRect {
                x: i32::MAX,
                y: i32::MIN,
                width: 400,
                height: 300,
            },
            &screens,
        );
        assert_eq!((lost.x, lost.y), (520, 300));
    }

    // spec: shell/app#R101
    #[test]
    fn with_no_display_a_saved_size_is_not_used() {
        let planted = ScreenRect {
            x: 40,
            y: 60,
            width: u32::MAX,
            height: u32::MAX,
        };
        let opened = onto_screen(planted, &[]);
        assert_eq!((opened.width, opened.height), DEFAULT_FRAME);
        assert_eq!((opened.x, opened.y), (40, 60));
    }

    // spec: shell/app#R38
    #[test]
    fn the_notice_says_what_each_key_does() {
        let notice = notice_editor(7, "/tmp/edom-shell.log");
        let text = notice.text();
        assert!(text.contains("(7 so far)") && text.contains("/tmp/edom-shell.log"));
        assert!(text.contains("  s   save every buffer") && text.contains("  q   quit"));
    }

    // spec: shell/app#R49
    #[test]
    fn the_last_frames_close_button_asks_about_unsaved_changes() {
        use petra::edom_core::{Editor, MemFs, Op, TxnSource};
        let fs = MemFs::new();
        fs.add_file("/p/notes.txt", "hello\n");
        let mut editor = Editor::new();
        editor.set_file_system(std::sync::Arc::new(fs));
        let buffer = editor.visit_file("/p/notes.txt").unwrap();
        editor
            .apply_ops(
                buffer,
                &[Op::Insert {
                    pos: 0,
                    text: "x".to_owned(),
                }],
                TxnSource::User,
                None,
            )
            .unwrap();
        editor.run_command(LAST_FRAME_CLOSED, None);
        let prompt = editor.minibuffer().expect("a question").prompt().to_owned();
        assert!(prompt.contains("unsaved changes; quit anyway?"), "{prompt}");
        assert!(!editor.take_requests().quit);
    }

    // spec: core/windows#R84, input/keymaps#R101
    #[test]
    fn a_key_typed_in_another_frames_window_is_dropped_while_a_prompt_holds_the_keyboard() {
        use petra::edom_core::{AfterPrompt, Editor, Prompt};
        let mut editor = Editor::new();
        let first = editor.focused_frame();
        let second = editor.make_frame().unwrap();
        assert_eq!(editor.focused_frame(), second);
        editor
            .prompt(Prompt::call("Save anyway? ", |_, _| Ok(AfterPrompt::Done)))
            .unwrap();
        // The owner clicks the first frame's window: the editor keeps the prompt's frame.
        assert!(editor.focus_frame(first).is_err());
        assert_eq!(editor.focused_frame(), second);
        assert!(key_is_for_another_frame(
            first,
            editor.focused_frame(),
            ElementState::Pressed
        ));
        assert!(!key_is_for_another_frame(
            first,
            editor.focused_frame(),
            ElementState::Released
        ));
        assert!(!key_is_for_another_frame(
            second,
            editor.focused_frame(),
            ElementState::Pressed
        ));
    }

    /// Text the system types is held to what keys are: none of it in degraded mode or
    /// once a quit is asked for (spec/shell/app.md D46).
    // spec: shell/app#R122
    #[test]
    fn system_text_does_not_reach_a_degraded_editor() {
        assert!(system_text_reaches_editor(false, false));
        assert!(!system_text_reaches_editor(true, false));
        assert!(!system_text_reaches_editor(false, true));
    }

    // spec: shell/app#R110, input/minibuffer#R97
    #[test]
    fn secure_input_is_wanted_only_while_a_secret_prompt_has_the_keyboard() {
        use petra::edom_core::{AfterPrompt, Editor, Prompt};
        let mut editor = Editor::new();
        assert!(!secure_input_wanted(
            false,
            true,
            editor.minibuffer(),
            false
        ));
        editor
            .prompt(Prompt::call("Password: ", |_, _| Ok(AfterPrompt::Done)).secret())
            .unwrap();
        assert!(secure_input_wanted(false, true, editor.minibuffer(), false));
        // The window lost the keyboard, or a quit is under way: off.
        assert!(!secure_input_wanted(
            false,
            false,
            editor.minibuffer(),
            false
        ));
        assert!(!secure_input_wanted(true, true, editor.minibuffer(), false));
        // The prompt ended: off.
        assert!(editor.abort_prompt());
        assert!(!secure_input_wanted(
            false,
            true,
            editor.minibuffer(),
            false
        ));
        // An ordinary prompt is not a secret.
        editor
            .prompt(Prompt::call("Name: ", |_, _| Ok(AfterPrompt::Done)))
            .unwrap();
        assert!(!secure_input_wanted(
            false,
            true,
            editor.minibuffer(),
            false
        ));
    }

    // spec: shell/app#R113
    #[test]
    fn secure_input_is_wanted_while_the_focused_terminal_reads_a_password() {
        use petra::edom_core::Editor;
        let editor = Editor::new();
        assert!(secure_input_wanted(false, true, editor.minibuffer(), true));
        // Echo came back, the window lost the keyboard, or a quit is under way: off.
        assert!(!secure_input_wanted(
            false,
            true,
            editor.minibuffer(),
            false
        ));
        assert!(!secure_input_wanted(
            false,
            false,
            editor.minibuffer(),
            true
        ));
        assert!(!secure_input_wanted(true, true, editor.minibuffer(), true));
    }

    // spec: shell/app#R68
    #[test]
    fn a_stall_trace_that_is_not_a_finite_number_in_range_is_ignored() {
        assert_eq!(stall_trace_from(Some("8")), Some(Duration::from_millis(8)));
        assert_eq!(stall_trace_from(Some("0")), Some(Duration::ZERO));
        assert_eq!(
            stall_trace_from(Some("60000")),
            Some(Duration::from_secs(60))
        );
        for bad in ["inf", "-inf", "NaN", "-1", "60001", "1e300", "many", ""] {
            assert_eq!(stall_trace_from(Some(bad)), None, "{bad}");
        }
        assert_eq!(stall_trace_from(None), None);
    }

    // spec: shell/app#R82
    #[test]
    fn only_input_is_kept_from_the_editor_after_a_quit() {
        assert!(!is_input(&WindowEvent::RedrawRequested));
        assert!(!is_input(&WindowEvent::CloseRequested));
        assert!(!is_input(&WindowEvent::Focused(false)));
        assert!(!is_input(&WindowEvent::Occluded(true)));
    }

    // spec: shell/app#R53
    #[test]
    fn the_title_bar_inset_is_the_title_bar_at_the_displays_scale() {
        assert_eq!(title_bar_inset(true, false, 1.0), 28);
        assert_eq!(title_bar_inset(true, false, 2.0), 56);
        assert_eq!(title_bar_inset(true, false, 1.5), 42);
        // Shown, or in full screen, the buttons are not over the content.
        assert_eq!(title_bar_inset(false, false, 2.0), 0);
        assert_eq!(title_bar_inset(true, true, 2.0), 0);
        assert_eq!(title_bar_inset(true, false, f64::NAN), 0);
        assert_eq!(title_bar_inset(true, false, 0.0), 0);
    }
}

/// Type the text the system committed (`text`) as the app does: the keys the editor hands
/// back are fed one by one through `feed`, the editor asked before each after the first
/// whether the rest may go on (one commit, one place: spec/input/keymaps.md#R112), and
/// told when it is done. Whether keys were handed back (not refused, not a terminal's).
pub(crate) fn type_system_text<T>(
    host: &mut T,
    text: &str,
    editor: impl Fn(&mut T) -> &mut petra::edom_core::Editor,
    mut feed: impl FnMut(&mut T, petra::edom_core::KeyChord),
) -> bool {
    let outcome = editor(host).system_text(text);
    let petra::edom_core::SystemTextOutcome::Keys(keys) = outcome else {
        return false;
    };
    let count = keys.len();
    for (n, chord) in keys.into_iter().enumerate() {
        if n > 0 && !editor(host).system_text_may_go_on(count - n) {
            break;
        }
        feed(host, chord);
    }
    editor(host).system_text_done();
    true
}

#[cfg(test)]
mod system_text_tests {
    use super::type_system_text;
    use petra::edom_core::Editor;

    /// The app's own loop, with the editor's key path as its feed: a commit that leaves
    /// its buffer stops there, and what a mode binds is never run
    /// (spec/input/keymaps.md D-IME8).
    // spec: input/keymaps#R112, input/keymaps#R114
    #[test]
    fn the_apps_loop_types_one_commit_into_one_place() {
        let mut ed = Editor::new();
        let first = ed.current_buffer();
        assert!(type_system_text(
            &mut ed,
            "ab",
            |ed| ed,
            |ed, chord| {
                ed.handle_key(chord);
            }
        ));
        assert_eq!(ed.buffer(first).unwrap().text(), "ab");
        // A key of the commit that moves to another buffer: the rest is not typed there.
        let other = ed.create_buffer("*other*");
        let mut fed = 0;
        type_system_text(
            &mut ed,
            "xyz",
            |ed| ed,
            |ed, chord| {
                fed += 1;
                ed.handle_key(chord);
                if fed == 1 {
                    ed.switch_to_buffer(other).unwrap();
                }
            },
        );
        assert_eq!(fed, 1, "the keys after the move were fed");
        assert_eq!(ed.buffer(other).unwrap().text(), "");
        // Refused: nothing is fed.
        ed.define_layer("marks-mode-map", 100);
        ed.bind_key_str("marks-mode-map", "?", "kill-line").unwrap();
        ed.set_layer_enabled_in("marks-mode-map", first, true)
            .unwrap();
        ed.switch_to_buffer(first).unwrap();
        let mut fed = 0;
        assert!(!type_system_text(&mut ed, "a?", |ed| ed, |_, _| fed += 1));
        assert_eq!(fed, 0);
    }
}
