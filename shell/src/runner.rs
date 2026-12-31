//! Running a test script ([`crate::script`]) inside the window's event loop.
//!
//! [`ScriptRun::advance`] runs steps until one has to wait and returns; the event loop
//! calls it again on its next turn. Nothing here blocks.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use petra::edom_core::{Authority, FrameId, NodeId, Tree, Value};
use petra::{Engine, EvilState, KeyChord, KeySeq};

use crate::film::Film;
use crate::script::{Condition, Step};
use crate::stats::Summary;
use crate::web::{Note, WebHost};

/// What a step may ask of the application besides the engine and the web host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    /// Make the window the key window.
    Activate,
    /// Hide the application.
    Hide,
    /// Post a wake-up that carries the time, to measure how long the loop takes to get to
    /// it, and then feed this chord.
    Probe(KeyChord),
    /// Press this key as a typed one is pressed, with edom's repeat (`hold`).
    Hold(KeyChord),
    /// The held key came up, read as this chord (`lift`).
    Lift(KeyChord),
    /// The system inserts this text into the focused window's view (`insert`).
    Insert(String),
    /// Make the focused frame's window this many points wide and high (`size`).
    Resize(u32, u32),
}

/// A `latency` step under way.
#[derive(Debug)]
struct Latency {
    left: usize,
    sent: usize,
    interval: Duration,
    chords: Vec<KeyChord>,
    next_at: Instant,
    /// A probe is on its way through the event loop.
    in_flight: bool,
    /// From posting the wake-up to the loop taking it.
    queued: Vec<Duration>,
    /// The editor handling the key.
    handled: Vec<Duration>,
    /// From posting the wake-up to the frame being handed to the window system.
    presented: Vec<Duration>,
}

pub struct ScriptRun {
    steps: Vec<Step>,
    at: usize,
    /// Since when the step at `at` has been waiting.
    waiting_since: Option<Instant>,
    snapshot: Option<PathBuf>,
    snapshot_result: Option<Option<String>>,
    record: Option<(PathBuf, usize)>,
    latency: Option<Latency>,
    /// A `wheel` step under way: how many events were posted, and when the next is due.
    wheel: Option<(usize, Instant)>,
    pub failure: Option<String>,
    pub finished: bool,
    /// The shell's OS windows: each one's frame and how many frames were drawn for it.
    os_frames: Vec<(FrameId, u64)>,
    /// The steps stand for the owner ([`ScriptRun::answering`]).
    answers: bool,
    /// The film being taken (`film`).
    film: Option<Film>,
    /// How long `key` and `type` wait after each chord (`pace`), if they feed one at a time.
    pace: Option<(Duration, Duration)>,
    /// Of the paced `key` step under way: how many of its chords were fed, and when the
    /// next is due.
    paced: (usize, Instant),
    /// The state of the pauses' pseudo-random sequence: the same script waits the same.
    pause_seed: u64,
}

fn say(text: &str) {
    // Standard output is the script's report, read by whoever ran it; a broken one drops
    // the line rather than panic (`println!`, spec/shell/app#R108).
    {
        use std::io::Write as _;
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "script: {text}");
        let _ = out.flush();
    }
    if std::env::var_os("EDOM_TRACE_STALLS").is_some() {
        crate::trace!("script at {} ms: {text}", crate::clock_ms());
    }
}

impl ScriptRun {
    pub fn new(steps: Vec<Step>) -> ScriptRun {
        ScriptRun {
            steps,
            at: 0,
            waiting_since: None,
            snapshot: None,
            snapshot_result: None,
            record: None,
            latency: None,
            wheel: None,
            failure: None,
            finished: false,
            os_frames: Vec::new(),
            answers: false,
            film: None,
            pace: None,
            paced: (0, Instant::now()),
            pause_seed: 0x2545_f491_4f6c_dd1d,
        }
    }

    /// Let the steps answer the questions only the owner answers (`--script-answers`):
    /// the run stands for him, as edom's own windowed tests do. Off by default: the
    /// script's input is the owner's read again (spec/security/grants-trust.md#R47).
    pub fn answering(mut self, answers: bool) -> ScriptRun {
        self.answers = answers;
        self
    }

    /// The shell's OS windows as they are now, for `frames` and `print frames`: each
    /// one's frame and how many frames were drawn for it.
    pub fn set_os_frames(&mut self, frames: Vec<(FrameId, u64)>) {
        self.os_frames = frames;
    }

    /// Whether the script wants the page's script messages kept for it.
    pub fn records(&self) -> bool {
        self.record.is_some()
    }

    fn fail(&mut self, message: String) {
        say(&format!("FAIL {message}"));
        self.failure = Some(message);
        self.finished = true;
        // What was filmed up to the failure is kept, with its manifest (R9).
        self.end_film();
    }

    /// End the film under way, if there is one, and say what it wrote.
    fn end_film(&mut self) -> Option<String> {
        let film = self.film.take()?;
        let dir = film.dir().to_owned();
        match film.finish() {
            Ok(summary) => {
                say(&format!(
                    "ok   film {}: {} frames, {} written, {} dropped, {} ms",
                    dir.display(),
                    summary.frames,
                    summary.written,
                    summary.dropped,
                    summary.length.as_millis()
                ));
                None
            }
            Err(error) => Some(format!("film {}: {error}", dir.display())),
        }
    }

    /// How long a paced key waits after its chord: from the pace's least to its most, by a
    /// fixed pseudo-random sequence (xorshift), so a script films the same each time.
    fn pause(&mut self, (min, max): (Duration, Duration)) -> Duration {
        let mut x = self.pause_seed;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.pause_seed = x;
        let span = (max - min).as_millis() as u64;
        min + Duration::from_millis(if span == 0 { 0 } else { x % (span + 1) })
    }

    /// Things web views reported that a step may be waiting for.
    pub fn note(&mut self, note: Note) {
        match note {
            Note::Snapshot { path, error } => {
                if self
                    .film
                    .as_mut()
                    .is_some_and(|film| film.picture(&path, error.as_deref()))
                {
                    return;
                }
                if self.snapshot.as_deref() == Some(path.as_path()) {
                    self.snapshot_result = Some(error);
                }
            }
            Note::Message { buffer, body } => {
                if let Some((dir, count)) = self.record.as_mut() {
                    *count += 1;
                    let file = dir.join(format!("{count:04}-{buffer}.sexp"));
                    if let Err(error) = std::fs::write(&file, body) {
                        say(&format!("cannot record to {}: {error}", file.display()));
                    }
                }
            }
        }
    }

    /// A probe posted for a `latency` step came through the loop: `queued` after it was
    /// posted, and the key took `handled` to handle.
    pub fn probe_done(&mut self, queued: Duration, handled: Duration) {
        if let Some(latency) = self.latency.as_mut() {
            latency.queued.push(queued);
            latency.handled.push(handled);
            latency.in_flight = false;
            latency.left = latency.left.saturating_sub(1);
        }
    }

    /// A frame that answers a probe's key was presented, this long after the probe was
    /// posted.
    pub fn frame_presented(&mut self, since_input: Duration) {
        if let Some(latency) = self.latency.as_mut() {
            latency.presented.push(since_input);
        }
    }

    /// Run steps until one waits. Returns what the application is asked to do.
    pub fn advance(&mut self, engine: &mut Engine, mut web: Option<&mut WebHost>) -> Vec<Ask> {
        // The script's keys, clicks and commands are not the owner's at the keyboard: they
        // carry no front-end proof (spec/security/principals.md#R91, grants-trust R47).
        engine.editor_mut().set_scripted_input(!self.answers);
        if let Some(film) = self.film.as_mut() {
            film.tick(engine, web.as_deref_mut());
        }
        let mut asks = Vec::new();
        let mut ran = 0;
        while !self.finished {
            let Some(step) = self.steps.get(self.at).cloned() else {
                if let Some(error) = self.end_film() {
                    self.fail(error);
                    break;
                }
                self.finished = true;
                say("done");
                break;
            };
            // A step that goes to the web views itself (`eval`) or reports what they are
            // doing (`print`) waits until the host has obeyed what the steps before it
            // asked of the views (the page's own evaluations of a key, a share), which it
            // does once this pass returns: else `key }` then `eval` would read the page
            // before the key's script ran.
            if ran > 0 && matches!(step, Step::Eval(_) | Step::Print(_)) {
                break;
            }
            ran += 1;
            let waited = self.waiting_since.map(|since| since.elapsed());
            let done = match step {
                Step::Press(chords) => {
                    engine.editor_mut().set_key_releases(true);
                    for chord in &chords {
                        engine.key_at(*chord, Instant::now());
                    }
                    say(&format!("press {}", describe(&chords)));
                    true
                }
                Step::Release(chords) => {
                    for chord in &chords {
                        engine.editor_mut().key_released(*chord);
                    }
                    engine.editor_mut().set_key_releases(false);
                    say(&format!("release {}", describe(&chords)));
                    true
                }
                Step::Key(chords) => match self.pace {
                    None => {
                        for chord in &chords {
                            engine.key(*chord);
                        }
                        say(&format!("key {}", describe(&chords)));
                        true
                    }
                    Some(pace) => {
                        // One chord at a time, each after the pause the one before it
                        // drew (R7).
                        let now = Instant::now();
                        if self.waiting_since.is_none() {
                            self.waiting_since = Some(now);
                            self.paced = (0, now);
                        }
                        let (fed, due) = self.paced;
                        if fed < chords.len() && now >= due {
                            engine.key(chords[fed]);
                            let pause = self.pause(pace);
                            self.paced = (fed + 1, now + pause);
                        }
                        if self.paced.0 == chords.len() && now >= self.paced.1 {
                            say(&format!("key {}", describe(&chords)));
                            true
                        } else {
                            false
                        }
                    }
                },
                Step::Post(chords) => {
                    let Some(web) = web.as_deref_mut() else {
                        self.fail("post: there is no web host".to_owned());
                        break;
                    };
                    for chord in &chords {
                        if !web.post_key(*chord) {
                            self.fail(format!("post: {chord} has no key"));
                        }
                    }
                    say(&format!("post {}", describe(&chords)));
                    true
                }
                Step::Click(x, y, page, command) => {
                    let editor = engine.editor();
                    let buffer = match &page {
                        None => Some(editor.main_buffer()),
                        Some(page) => editor.native_surfaces().into_iter().find(|buffer| {
                            editor
                                .buffer_name(*buffer)
                                .is_some_and(|name| name.contains(page.as_str()))
                        }),
                    };
                    match (web.as_deref_mut(), buffer) {
                        (Some(web), Some(buffer)) => {
                            web.post_click(buffer, f64::from(x), f64::from(y), command);
                        }
                        (_, None) => {
                            self.fail(format!("click: no page {}", page.unwrap_or_default()));
                            break;
                        }
                        (None, _) => {}
                    }
                    say(&format!("click {x} {y}"));
                    true
                }
                Step::Bind(layer, key, command) => {
                    let outcome = engine
                        .editor_mut()
                        .bind_key_from_lisp(&layer, &key, &command, None);
                    match outcome {
                        Ok(()) => say(&format!("bind {layer} {key} {command}")),
                        Err(error) => self.fail(format!("bind {key} in {layer}: {error}")),
                    }
                    true
                }
                Step::Command(name, arg) => {
                    // With an argument the command is the core's (a prompt's answer given
                    // directly); without one it goes the way `M-x` does, Lisp included.
                    let outcome = match arg {
                        Some(arg) => format!(
                            "{:?}",
                            engine.editor_mut().run_command_with_args(
                                &name,
                                None,
                                arg.split(" | ").map(|a| Value::Str(a.to_owned())).collect()
                            )
                        ),
                        None => format!("{:?}", engine.session_mut().run_command(&name, None)),
                    };
                    say(&format!("command {name}: {outcome}"));
                    true
                }
                Step::Wait(condition, limit) => {
                    self.waiting_since.get_or_insert_with(Instant::now);
                    if holds(&condition, engine, web.as_deref(), &self.os_frames) {
                        say(&format!(
                            "ok   wait {condition:?} ({} ms)",
                            waited.unwrap_or_default().as_millis()
                        ));
                        true
                    } else if waited.is_some_and(|waited| waited >= limit) {
                        let seen = seen(&condition, engine, web.as_deref(), &self.os_frames);
                        self.fail(format!(
                            "wait {condition:?}: not within {} ms; {seen}",
                            limit.as_millis()
                        ));
                        break;
                    } else {
                        false
                    }
                }
                Step::Expect(condition) => {
                    if holds(&condition, engine, web.as_deref(), &self.os_frames) {
                        say(&format!("ok   expect {condition:?}"));
                        true
                    } else {
                        let seen = seen(&condition, engine, web.as_deref(), &self.os_frames);
                        self.fail(format!("expect {condition:?}; {seen}"));
                        break;
                    }
                }
                Step::Sleep(time) => {
                    self.waiting_since.get_or_insert_with(Instant::now);
                    waited.is_some_and(|waited| waited >= time)
                }
                Step::Snapshot(path) => match (&self.snapshot, self.snapshot_result.take()) {
                    (None, _) => {
                        let Some(web) = web.as_deref_mut() else {
                            self.fail("snapshot: there is no web host".to_owned());
                            break;
                        };
                        self.waiting_since = Some(Instant::now());
                        web.snapshot(engine.editor().main_buffer(), &path);
                        self.snapshot = Some(path);
                        false
                    }
                    (Some(_), Some(None)) => {
                        say(&format!("ok   snapshot {}", path.display()));
                        self.snapshot = None;
                        true
                    }
                    (Some(_), Some(Some(error))) => {
                        self.fail(format!("snapshot {}: {error}", path.display()));
                        break;
                    }
                    (Some(_), None) if waited.is_some_and(|w| w > Duration::from_secs(10)) => {
                        self.fail(format!("snapshot {}: no answer", path.display()));
                        break;
                    }
                    (Some(_), None) => false,
                },
                Step::Screenshot(path) => {
                    // Blocks for as long as the capture takes; a test's step, not a
                    // feature.
                    let number = web.as_deref().map_or(0, WebHost::window_number);
                    let status = std::process::Command::new("/usr/sbin/screencapture")
                        .args(["-x", "-o", "-l", &number.to_string()])
                        .arg(&path)
                        .status();
                    match status {
                        Ok(status) if status.success() => {
                            say(&format!("ok   screenshot {}", path.display()));
                        }
                        other => say(&format!("no  screenshot: {other:?}")),
                    }
                    true
                }
                Step::Frame(path) => {
                    // The focused frame's (WIN-0018): the host draws the others too.
                    let focused = engine.editor().focused_frame();
                    engine.use_frame(focused);
                    let mut frame = petra::Frame::new(0, 0);
                    let written = engine
                        .render_to_frame(&mut frame)
                        .map_err(|error| error.to_string())
                        .and_then(|_| {
                            std::fs::write(&path, frame.to_bmp()).map_err(|e| e.to_string())
                        });
                    match written {
                        Ok(()) => {
                            let surfaces = engine.web_surfaces();
                            say(&format!(
                                "ok   frame {} surfaces {surfaces:?}",
                                path.display()
                            ));
                        }
                        Err(error) => self.fail(format!("frame {}: {error}", path.display())),
                    }
                    true
                }
                Step::Film(dir, fps) => {
                    if let Some(error) = self.end_film() {
                        self.fail(error);
                        break;
                    }
                    match Film::start(&dir, fps) {
                        Ok(film) => {
                            say(&format!("film {} at {fps} fps", dir.display()));
                            self.film = Some(film);
                        }
                        Err(error) => {
                            self.fail(format!("film {}: {error}", dir.display()));
                            break;
                        }
                    }
                    true
                }
                Step::FilmStop => {
                    if self.film.is_none() {
                        self.fail("film stop: no film is being taken".to_owned());
                        break;
                    }
                    if let Some(error) = self.end_film() {
                        self.fail(error);
                        break;
                    }
                    true
                }
                Step::Pace(pace) => {
                    self.pace = pace;
                    say(&format!("pace {pace:?}"));
                    true
                }
                Step::Caption(text) => {
                    engine.editor_mut().set_message(text.clone());
                    say(&format!("caption {text}"));
                    true
                }
                Step::Size(width, height) => {
                    asks.push(Ask::Resize(width, height));
                    say(&format!("size {width} {height}"));
                    true
                }
                Step::Dump(path) => {
                    let text = outline(engine);
                    match std::fs::write(&path, text) {
                        Ok(()) => say(&format!("ok   dump {}", path.display())),
                        Err(error) => self.fail(format!("dump {}: {error}", path.display())),
                    }
                    true
                }
                Step::Record(dir) => {
                    match std::fs::create_dir_all(&dir) {
                        Ok(()) => self.record = Some((dir, 0)),
                        Err(error) => self.fail(format!("record {}: {error}", dir.display())),
                    }
                    if let Some(web) = web.as_deref_mut() {
                        web.keep_messages = true;
                    }
                    true
                }
                Step::Eval(script) => {
                    if let Some(web) = web.as_deref_mut() {
                        web.eval(engine.editor().main_buffer(), &script);
                    }
                    true
                }
                Step::Html(url, file) => {
                    let Some(web) = web.as_deref_mut() else {
                        self.fail("html: there is no web host".to_owned());
                        break;
                    };
                    match std::fs::read_to_string(&file) {
                        Ok(html) => {
                            web.load_html(engine.editor().main_buffer(), &html, &url);
                            say(&format!("html {url} {}", file.display()));
                        }
                        Err(error) => self.fail(format!("html: {}: {error}", file.display())),
                    }
                    true
                }
                Step::Print(what) => {
                    let printed = match what.as_str() {
                        "views" => views_line(engine, web.as_deref()),
                        "bar" => bar_line(engine, web.as_deref()),
                        "popup" => web
                            .as_deref()
                            .map_or("no web host".to_owned(), WebHost::popup_line),
                        "shares" => web
                            .as_deref()
                            .map_or("no web host".to_owned(), WebHost::shares_line),
                        "extensions" => {
                            let lines: Vec<String> = engine
                                .editor()
                                .web_extensions()
                                .iter()
                                .map(|status| {
                                    format!(
                                        "{} enabled {} running {:?} problem {:?}",
                                        status.id, status.enabled, status.running, status.problem
                                    )
                                })
                                .collect();
                            lines.join("; ")
                        }
                        "settings" => web.as_deref().map_or("no web host".to_owned(), |web| {
                            web.settings_line(engine.editor().main_buffer())
                        }),
                        "protections" => web.as_deref().map_or("no web host".to_owned(), |web| {
                            web.protections_line(engine.editor().main_buffer())
                        }),
                        "profile" => {
                            let buffer = engine.editor().main_buffer();
                            format!(
                                "{} view {}",
                                engine.editor().web_profile(buffer),
                                web.as_deref()
                                    .and_then(|web| web.profile(buffer))
                                    .unwrap_or("none")
                            )
                        }
                        "frames" => frames_line(engine, &self.os_frames),
                        _ => print(&what, engine),
                    };
                    say(&format!("{what}: {printed}"));
                    if what == "stats" {
                        if let Some(web) = web.as_deref() {
                            say(&format!("host: {}", web.message_cost()));
                        }
                    }
                    true
                }
                Step::Wheel {
                    dx,
                    dy,
                    count,
                    interval,
                } => {
                    let Some(web) = web.as_deref_mut() else {
                        self.fail("wheel: there is no web host".to_owned());
                        break;
                    };
                    let buffer = engine.editor().main_buffer();
                    let (sent, due) = self.wheel.get_or_insert((0, Instant::now()));
                    if Instant::now() < *due {
                        false
                    } else if *sent > count {
                        say(&format!("wheel {dx} {dy} x{count}"));
                        self.wheel = None;
                        true
                    } else {
                        // The first event begins the gesture and the one after the last
                        // ends it, with nothing moved.
                        let (phase, dx, dy) = match *sent {
                            0 => (1, dx, dy),
                            n if n == count => (4, 0, 0),
                            _ => (2, dx, dy),
                        };
                        web.post_scroll(buffer, dx, dy, phase);
                        *sent += 1;
                        *due = Instant::now() + interval;
                        false
                    }
                }
                Step::Latency {
                    count,
                    interval,
                    chords,
                } => {
                    let latency = self.latency.get_or_insert_with(|| Latency {
                        left: count,
                        sent: 0,
                        interval,
                        chords,
                        next_at: Instant::now(),
                        in_flight: false,
                        queued: Vec::new(),
                        handled: Vec::new(),
                        presented: Vec::new(),
                    });
                    if latency.left == 0 || latency.chords.is_empty() {
                        let total: Vec<Duration> = latency
                            .queued
                            .iter()
                            .zip(&latency.handled)
                            .map(|(queued, handled)| *queued + *handled)
                            .collect();
                        say(&format!(
                            "latency keys {} {{{}}} queued {{{}}} handled {{{}}} to-present {{{}}}",
                            total.len(),
                            Summary::of(&total).json_fields("key_to_handled_"),
                            Summary::of(&latency.queued).json_fields("queued_"),
                            Summary::of(&latency.handled).json_fields("handled_"),
                            Summary::of(&latency.presented).json_fields("present_"),
                        ));
                        self.latency = None;
                        true
                    } else {
                        if !latency.in_flight && Instant::now() >= latency.next_at {
                            let chord = latency.chords[latency.sent % latency.chords.len()];
                            latency.sent += 1;
                            latency.in_flight = true;
                            latency.next_at = Instant::now() + latency.interval;
                            asks.push(Ask::Probe(chord));
                        }
                        false
                    }
                }
                Step::Activate => {
                    asks.push(Ask::Activate);
                    true
                }
                Step::Hold(chord) => {
                    asks.push(Ask::Hold(chord));
                    say(&format!("hold {chord}"));
                    true
                }
                Step::Lift(chord) => {
                    asks.push(Ask::Lift(chord));
                    say(&format!("lift {chord}"));
                    true
                }
                Step::Insert(text) => {
                    say(&format!("insert {text}"));
                    asks.push(Ask::Insert(text));
                    true
                }
                Step::Hide => {
                    asks.push(Ask::Hide);
                    true
                }
                Step::Quit => {
                    if let Some(error) = self.end_film() {
                        self.fail(error);
                        break;
                    }
                    self.finished = true;
                    say("quit");
                    break;
                }
            };
            if !done {
                break;
            }
            self.at += 1;
            self.waiting_since = None;
            // What a step asked of the application happens before the next step runs.
            if !asks.is_empty() {
                break;
            }
        }
        asks
    }
}

fn describe(chords: &[KeyChord]) -> String {
    chords
        .iter()
        .map(KeyChord::to_string)
        .collect::<Vec<_>>()
        .join(" ")
}

fn state(engine: &Engine) -> &'static str {
    match engine.editor().evil_state() {
        None => "emacs",
        Some(EvilState::Normal) => "normal",
        Some(EvilState::Insert) => "insert",
        Some(EvilState::Visual { .. } | EvilState::VisualBlock) => "visual",
    }
}

fn holds(
    condition: &Condition,
    engine: &Engine,
    web: Option<&WebHost>,
    os_frames: &[(FrameId, u64)],
) -> bool {
    let editor = engine.editor();
    let buffer = editor.main_buffer();
    let page = editor.page(buffer);
    match condition {
        Condition::Title(text) => editor
            .buffer_name(buffer)
            .is_some_and(|name| name.contains(text)),
        Condition::Url(text) => page.is_some_and(|page| page.url().contains(text)),
        Condition::Text(text) => editor
            .buffer(buffer)
            .is_some_and(|b| b.text().contains(text)),
        Condition::NoText(text) => editor
            .buffer(buffer)
            .is_some_and(|b| !b.text().contains(text)),
        Condition::Message(text) => editor.message().is_some_and(|m| m.contains(text)),
        Condition::Loaded => page.is_some_and(|page| page.loading().is_none()),
        Condition::State(wanted) => state(engine) == wanted,
        Condition::Focus(wanted) => {
            let focused = web.and_then(WebHost::focused);
            match wanted.as_str() {
                "web" => focused == Some(buffer),
                _ => focused.is_none(),
            }
        }
        Condition::Keys(wanted) => {
            let to_editor = web.is_none_or(WebHost::keys_to_editor);
            to_editor == (wanted == "edom")
        }
        Condition::Nodes(count) => editor
            .web_mirror_stats(buffer)
            .is_some_and(|stats| stats.nodes >= *count),
        Condition::History(count) => page.is_some_and(|page| page.history().len() == *count),
        Condition::Index(index) => page.is_some_and(|page| page.history_index() == *index),
        Condition::Buffers(count) => editor.buffers().len() == *count,
        Condition::Workspaces(count) => editor.workspace_count() == *count,
        Condition::Views(count) => web.is_some_and(|web| web.counts().0 == *count),
        Condition::Shown(count) => web.is_some_and(|web| web.counts().1 == *count),
        Condition::Hinting(on) => editor.web_hinting() == *on,
        Condition::Popup(on) => {
            web.is_some_and(|web| (web.popup_line() != "none") == *on)
                && editor.web_extension_popup().is_some() == *on
        }
        Condition::Hints(count) => editor.web_hints().is_some_and(|h| h.len() == *count),
        Condition::KeyWindow => web.is_some_and(WebHost::is_key_window),
        Condition::Blocker(text) => editor.blocker_status().line().contains(text),
        Condition::Security(wanted) => security_word(editor.page_security(buffer)) == wanted,
        Condition::Blocking(on) => {
            let (attached, lists) = web.map_or((false, 0), |web| web.blocking(buffer));
            (attached && lists > 0) == *on
        }
        Condition::Placed => web.is_some() && misplaced(engine, web).is_empty(),
        Condition::Pdf(pages) => editor
            .pdf_info(buffer)
            .is_some_and(|info| info.pages == *pages && info.pages_arrived == *pages),
        Condition::Kill(text) => editor
            .kill_ring()
            .last()
            .is_some_and(|kill| kill.contains(text.as_str())),
        Condition::Prompt(text) => editor
            .minibuffer()
            .is_some_and(|active| active.prompt().contains(text)),
        Condition::Frames(count) => {
            let frames = editor.frames();
            frames.len() == *count
                && os_frames.len() == *count
                && os_frames
                    .iter()
                    .all(|(id, drawn)| frames.contains(id) && *drawn > 0)
        }
    }
}

/// What is wrong with where the web views are, against the editor's windows and the last
/// frame: one line for each view that is not where it belongs. Empty when all are.
fn misplaced(engine: &Engine, web: Option<&WebHost>) -> Vec<String> {
    let Some(web) = web else {
        return vec!["there is no web host".to_owned()];
    };
    let editor = engine.editor();
    let mut wrong = Vec::new();
    // Each frame's last frame must be of its windows as they are now (WIN-0018: a frame
    // draws its own workspace).
    for frame in editor.frames() {
        let Some(workspace) = editor.frame_workspace(frame) else {
            continue;
        };
        let drawn: Vec<_> = engine
            .renderer()
            .frame_window_frames(frame)
            .iter()
            .map(|f| (f.window, f.buffer))
            .collect();
        let now: Vec<_> = editor
            .workspace_windows(workspace)
            .into_iter()
            .map(|window| (window, editor.window_buffer(window).unwrap_or(0)))
            .collect();
        if drawn != now {
            wrong.push(format!(
                "frame {frame}'s last frame drew windows {drawn:?}, its windows are {now:?}"
            ));
        }
    }
    if !wrong.is_empty() {
        return wrong;
    }
    for page in editor.web_pages() {
        let Some((rect, _size, shown)) = web.view_frame(page) else {
            continue;
        };
        let name = editor.buffer_name(page).unwrap_or("");
        // The frame that shows the page's workspace, if one does (a page is in one frame).
        let workspace = editor.buffer_workspace(page);
        let frame = workspace.and_then(|w| editor.workspace_frame(w));
        let windows = workspace.map_or_else(Vec::new, |w| editor.workspace_windows(w));
        let selected = workspace.and_then(|w| editor.workspace_selected_window(w));
        // WV-0013: the selected window if it shows the page, else the first that does.
        let showing: Vec<_> = windows
            .iter()
            .copied()
            .filter(|window| editor.window_buffer(*window) == Some(page))
            .collect();
        let home = showing
            .iter()
            .copied()
            .find(|window| Some(*window) == selected)
            .or(showing.first().copied());
        let (Some(home), Some(frame)) = (home, frame) else {
            if shown {
                wrong.push(format!(
                    "{name:?} is in no window of a frame but its view is shown"
                ));
            }
            continue;
        };
        if !shown {
            wrong.push(format!(
                "{name:?} is in window {home} but its view is hidden"
            ));
            continue;
        }
        let frames = engine.renderer().frame_window_frames(frame);
        let Some(drawn) = frames.iter().find(|f| f.window == home) else {
            wrong.push(format!(
                "window {home} of {name:?} was not in frame {frame}'s last frame"
            ));
            continue;
        };
        if drawn.buffer != page || !drawn.web {
            wrong.push(format!(
                "frame {frame}'s last frame drew window {home} with buffer {} (web {}), not \
                 {name:?}",
                drawn.buffer, drawn.web
            ));
            continue;
        }
        let Some(text) = drawn.text else {
            wrong.push(format!("window {home} of {name:?} had no box"));
            continue;
        };
        let want = [text.x, text.y, text.width, text.height].map(f64::from);
        if rect
            .iter()
            .zip(want)
            .any(|(got, want)| (got - want).abs() > 1.5)
        {
            wrong.push(format!(
                "the view of {name:?} is at {rect:?}, window {home}'s box at {want:?}"
            ));
        }
    }
    wrong
}

/// Each web view: its page's name, the box it is shown in, its own size (in pixels) and
/// whether it is shown.
fn views_line(engine: &Engine, web: Option<&WebHost>) -> String {
    let editor = engine.editor();
    let Some(web) = web else {
        return "there is no web host".to_owned();
    };
    editor
        .web_pages()
        .into_iter()
        .filter_map(|page| {
            let (rect, size, shown) = web.view_frame(page)?;
            let [x, y, w, h] = rect.map(|n| n.round() as i64);
            let [sw, sh] = size.map(|n| n.round() as i64);
            Some(format!(
                "[{:?} {x},{y},{w}x{h} size {sw}x{sh} {}]",
                editor.buffer_name(page).unwrap_or(""),
                if shown { "shown" } else { "hidden" }
            ))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Each window of the last frame: its id, its buffer's name, its whole box and its text
/// box, in pixels.
fn windows_line(engine: &Engine) -> String {
    let editor = engine.editor();
    engine
        .renderer()
        .window_frames()
        .iter()
        .map(|frame| {
            let r = frame.rect;
            let text = frame.text.map_or("-".to_owned(), |t| {
                format!("{},{},{}x{}", t.x, t.y, t.width, t.height)
            });
            format!(
                "[{} {:?} {},{},{}x{} text {text}{}]",
                frame.window,
                editor.buffer_name(frame.buffer).unwrap_or(""),
                r.x,
                r.y,
                r.width,
                r.height,
                if frame.web { " web" } else { "" }
            )
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The editor's frames with their screen boxes and the focused one, then the shell's OS
/// windows: each one's frame and the frames drawn for it.
fn frames_line(engine: &Engine, os_frames: &[(FrameId, u64)]) -> String {
    let editor = engine.editor();
    format!(
        "{:?} focused {} windows {}",
        editor
            .frames()
            .into_iter()
            .map(|f| (f, editor.frame_screen_rect(f)))
            .collect::<Vec<_>>(),
        editor.focused_frame(),
        os_frames
            .iter()
            .map(|(id, drawn)| format!("{id}:{drawn}"))
            .collect::<Vec<_>>()
            .join(" ")
    )
}

/// What there is instead, for the message of a condition that does not hold.
fn seen(
    condition: &Condition,
    engine: &Engine,
    web: Option<&WebHost>,
    os_frames: &[(FrameId, u64)],
) -> String {
    let editor = engine.editor();
    let buffer = editor.main_buffer();
    let page = editor.page(buffer);
    match condition {
        Condition::Title(_) | Condition::Buffers(_) | Condition::Workspaces(_) => format!(
            "the buffer is {:?} of {} buffers in {} workspaces",
            editor.buffer_name(buffer).unwrap_or(""),
            editor.buffers().len(),
            editor.workspace_count()
        ),
        Condition::Views(_) | Condition::Shown(_) => {
            format!("web views (all, shown): {:?}", web.map(WebHost::counts))
        }
        Condition::Popup(_) => format!(
            "the popup: {:?} in the editor, {:?} in the window; message {:?}",
            editor.web_extension_popup(),
            web.map(WebHost::popup_line),
            editor.message()
        ),
        Condition::Hinting(_) | Condition::Hints(_) => format!(
            "hinting: {}, hints: {:?}, message {:?}",
            editor.web_hinting(),
            editor.web_hints(),
            editor.message()
        ),
        Condition::Url(_) | Condition::Loaded => format!(
            "the page is {:?}, loading {:?}",
            page.map(|page| page.url().to_owned()),
            page.and_then(|page| page.loading().map(str::to_owned))
        ),
        Condition::Text(_) | Condition::NoText(_) => {
            let text = editor.buffer(buffer).map(|b| b.text()).unwrap_or_default();
            let start: String = text.chars().take(400).collect();
            format!(
                "the text ({} characters) starts {start:?}; mirror {:?}, last error {:?}",
                text.chars().count(),
                editor.web_mirror_stats(buffer),
                editor.web_last_error(buffer),
            )
        }
        Condition::Message(_) => format!("the message is {:?}", editor.message()),
        Condition::Pdf(_) => format!(
            "the buffer is {:?}: {:?}",
            editor.buffer_name(buffer),
            editor.pdf_info(buffer)
        ),
        Condition::Kill(_) => format!("the newest kill is {:?}", editor.kill_ring().last()),
        Condition::Prompt(_) => format!(
            "the prompt is {:?}",
            editor.minibuffer().map(|active| active.prompt())
        ),
        Condition::Frames(_) => frames_line(engine, os_frames),
        Condition::State(_) => format!("the state is {}", state(engine)),
        Condition::Keys(_) => format!(
            "typed keys go to {}",
            if web.is_none_or(WebHost::keys_to_editor) {
                "edom"
            } else {
                "the page"
            }
        ),
        Condition::Focus(_) | Condition::KeyWindow => format!(
            "the keyboard is with {:?}; key window: {:?}",
            web.and_then(WebHost::focused),
            web.map(WebHost::is_key_window)
        ),
        Condition::Nodes(_) => format!("the mirror: {:?}", editor.web_mirror_stats(buffer)),
        Condition::History(_) | Condition::Index(_) => format!(
            "the history is {:?} at {:?}",
            page.map(|page| page
                .history()
                .into_iter()
                .map(str::to_owned)
                .collect::<Vec<_>>()),
            page.map(petra::edom_core::Page::history_index)
        ),
        Condition::Placed => format!(
            "{}; windows: {}",
            misplaced(engine, web).join("; "),
            windows_line(engine)
        ),
        Condition::Security(_) => bar_line(engine, web),
        Condition::Blocker(_) | Condition::Blocking(_) => format!(
            "the blocker: {}; the view: {:?}",
            editor.blocker_status().line(),
            web.map(|web| web.blocking(buffer))
        ),
    }
}

/// The security indicator as a script names it.
fn security_word(security: Option<petra::edom_core::PageSecurity>) -> &'static str {
    use petra::edom_core::PageSecurity;
    match security {
        Some(PageSecurity::Secure) => "secure",
        Some(PageSecurity::Mixed) => "mixed",
        Some(PageSecurity::Pinned) => "pinned",
        Some(PageSecurity::NotSecure) => "not-secure",
        Some(PageSecurity::Local) => "local",
        Some(PageSecurity::Unknown) => "unknown",
        None => "none",
    }
}

/// What the browser bar shows of the page shown, and what its view reported of progress.
fn bar_line(engine: &Engine, web: Option<&WebHost>) -> String {
    let editor = engine.editor();
    let buffer = editor.main_buffer();
    let (reports, most) = web.map_or((0, 0), |web| web.progress_seen(buffer));
    format!(
        "security {} progress {:?} can_go {:?} certificates {:?} progress_reports {reports} \
         progress_max {most}",
        security_word(editor.page_security(buffer)),
        editor.page_progress(buffer),
        editor.page_can_go(buffer),
        editor.web_certificates(buffer),
    )
}

fn print(what: &str, engine: &Engine) -> String {
    let editor = engine.editor();
    let buffer = editor.main_buffer();
    let page = editor.page(buffer);
    let (word, rest) = what.split_once(' ').unwrap_or((what, ""));
    match word {
        "title" => editor.buffer_name(buffer).unwrap_or("").to_owned(),
        "url" => page.map(|page| page.url().to_owned()).unwrap_or_default(),
        "text" => editor.buffer(buffer).map(|b| b.text()).unwrap_or_default(),
        "message" => editor.message().unwrap_or("").to_owned(),
        "prompt" => editor
            .minibuffer()
            .map(|active| active.prompt().to_owned())
            .unwrap_or_default(),
        "history" => format!(
            "{:?} at {:?}",
            page.map(|page| page
                .history()
                .into_iter()
                .map(str::to_owned)
                .collect::<Vec<_>>()),
            page.map(petra::edom_core::Page::history_index)
        ),
        "stats" => match editor.web_mirror_stats(buffer) {
            Some(stats) => format!(
                "snapshots {} patches {} dropped {} nodes {} truncated {} bytes {} \
                 apply_last_us {} apply_max_us {} apply_total_us {} script {:?}",
                stats.snapshots,
                stats.patches,
                stats.dropped,
                stats.nodes,
                stats.truncated,
                stats.bytes,
                stats.last_apply.as_micros(),
                stats.max_apply.as_micros(),
                stats.total_apply.as_micros(),
                editor.web_script_report(),
            ),
            None => "not a web page".to_owned(),
        },
        "describe" => match rest.parse::<KeySeq>() {
            Ok(keys) => match editor.describe_key(&keys) {
                Some(description) => description.to_string(),
                None => format!("{keys} is undefined or a prefix"),
            },
            Err(error) => error.to_string(),
        },
        "blocker" => editor.blocker_report(buffer).replace('\n', " | "),
        "windows" => windows_line(engine),
        "pdf" => match editor.pdf_info(buffer) {
            Some(info) => format!(
                "pages {} arrived {} page {} cursor {}:{} char {:?} selection {:?} zoom {:?} \
                 scale {:?} continuous {} matches {} failed {:?}",
                info.pages,
                info.pages_arrived,
                info.page,
                info.cursor.page,
                info.cursor.index,
                editor.pdf_cursor_char(buffer),
                info.selection,
                info.zoom,
                info.scale,
                info.continuous,
                info.matches,
                info.failed
            ),
            None => "not a PDF".to_owned(),
        },
        "kill" => format!("{:?}", editor.kill_ring().last()),
        other => format!("nothing to print for {other:?}"),
    }
}

/// The mirror of the page shown, one node a line, for reading and for comparing runs.
/// Node ids are left out: they differ from run to run.
fn outline(engine: &Engine) -> String {
    let editor = engine.editor();
    let tree = editor.tree();
    let mut out = String::new();
    let Some(document) = editor.buffer_document(editor.main_buffer()) else {
        return out;
    };
    let top = tree.rendered_form(document);
    let mut stack: Vec<(NodeId, usize)> = top.map(|top| (top, 0)).into_iter().collect();
    while let Some((id, depth)) = stack.pop() {
        write_node(tree, id, depth, &mut out);
        if let Some(node) = tree.node(id) {
            stack.extend(
                node.children()
                    .iter()
                    .rev()
                    .map(|child| (*child, depth + 1)),
            );
        }
    }
    out
}

fn write_node(tree: &Tree, id: NodeId, depth: usize, out: &mut String) {
    let Some(node) = tree.node(id) else {
        return;
    };
    let _ = write!(out, "{:width$}", "", width = depth * 2);
    if let Some(text) = node.as_text() {
        let _ = writeln!(out, "{:?}", text.text());
        return;
    }
    if let Some(element) = node.element() {
        let _ = write!(out, "<{}", element.local_name());
        for (name, value) in element.attrs() {
            if name != petra::edom_core::WEB_ID_ATTR {
                let _ = write!(out, " {name}={value:?}");
            }
        }
        let mirrored = node.authority() == Authority::Mirrored;
        let _ = writeln!(out, ">{}", if mirrored { "" } else { " (not mirrored)" });
    }
}
