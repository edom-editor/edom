//! The latency gate's scenarios over the paths added since the first ones (decision 0115):
//! advice and buffer-local hooks in Lisp, keymap lookup through remappings and prefix
//! keymaps, a prompt of 50,000 files with marginalia's annotations, the mode line with
//! progress reporters, a 250,000-line (10 MB) file with tree-sitter, and a buffer with many ranges
//! with faces.
//!
//! They run through [`petra::Engine`], what the window drives: a key, the pump, then the
//! frame's scene and GPU submission (which includes the syntax update the window does before
//! each frame). That is keystroke-to-submit, timed by [`runner::run_pipeline`] as for the
//! other scenarios. The engine then waits for the GPU, outside the headline; there is no
//! readback, since the window has none.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use edom_core::{Editor, InvokeId, KeyChord, KeySeq, MemFs, NamedKey, Op, TxnSource, WireError};
use edom_lisp_host::{HostConfig, Session, SessionOutcome};
use petra::Engine;

use crate::render_stage::RenderBreakdown;
use crate::runner::{self, InFlight, Pipeline, RunOptions};
use crate::scenarios::{
    summarize, CaseResult, Config, Outcome, ScenarioKind, ScenarioResult, DEFAULT_INIT,
    EXAMPLE_INIT, LISP_IN_LOOP_MIN_PACE,
};
use crate::workload::{self, KeyKind, Step};

/// The gate's init file, relative to the repository root.
pub const GATE_INIT: &str = "bench/lisp/gate.rkt";
/// `forward-char`, advised `:around` by the gate's init.
pub const ADVISED_NATIVE_KEY: &str = "C-f";
/// `upcase-word-at-point`, advised `:before` and `:after` by the gate's init.
pub const ADVISED_LISP_KEY: &str = "C-c u";
/// `bench-progress`: a second of progress reports from Lisp.
pub const PROGRESS_KEY: &str = "C-c p";
/// A key that runs through a prefix keymap to a command a layer remaps.
pub const PREFIX_KEY: &str = "C-c k a";
/// Display scale of the engine's frames (a Retina display).
pub const SCALE: f32 = 2.0;

/// The engine as a [`Pipeline`].
pub struct EnginePipe {
    pub engine: Engine,
    failed: Option<String>,
}

impl EnginePipe {
    pub fn new(session: Session, (width, height): (u32, u32)) -> Result<EnginePipe, String> {
        let mut engine = Engine::new(session).map_err(|e| format!("no renderer: {e}"))?;
        engine.resize(width, height, SCALE);
        let mut pipe = EnginePipe {
            engine,
            failed: None,
        };
        // The first frames compile pipelines and fill caches; none is measured.
        for _ in 0..crate::render_stage::WARMUP_FRAMES {
            pipe.frame();
        }
        match pipe.failed.take() {
            Some(why) => Err(why),
            None => Ok(pipe),
        }
    }

    pub fn editor(&mut self) -> &mut Editor {
        self.engine.editor_mut()
    }

    /// Draw one frame and wait for it, untimed.
    pub fn frame(&mut self) {
        if let Some(b) = self.submit() {
            self.finish(b);
        }
    }

    /// Pump and draw until `ready` or `timeout`; whether it became ready.
    pub fn wait_for(&mut self, timeout: Duration, ready: impl Fn(&Editor) -> bool) -> bool {
        let until = Instant::now() + timeout;
        while !ready(self.engine.editor()) {
            if Instant::now() > until {
                return false;
            }
            self.engine.pump();
            if self.engine.needs_redraw() {
                self.frame();
            } else {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        true
    }

    /// Pump and draw for `time`, so background work has come back.
    pub fn settle(&mut self, time: Duration) {
        let until = Instant::now() + time;
        while Instant::now() < until {
            self.engine.pump();
            if self.engine.needs_redraw() {
                self.frame();
            } else {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
}

fn ns(d: Duration) -> Option<u64> {
    Some(u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
}

impl Pipeline for EnginePipe {
    fn session(&mut self) -> &mut Session {
        self.engine.session_mut()
    }
    #[inline]
    fn key(&mut self, chord: KeyChord) -> SessionOutcome {
        self.engine.key(chord)
    }
    /// The engine does not say which background invocations its pump completed.
    #[inline]
    fn pump(&mut self) -> Vec<(InvokeId, Result<(), WireError>)> {
        self.engine.pump();
        Vec::new()
    }
    #[inline]
    fn submit(&mut self) -> Option<RenderBreakdown> {
        if self.failed.is_some() {
            return None;
        }
        match self.engine.submit_offscreen() {
            Ok(drawn) => Some(RenderBreakdown {
                scene_build_ns: ns(drawn.render.scene),
                gpu_submit_ns: ns(drawn.render.submit),
                gpu_wait_ns: None,
                readback_ns: None,
            }),
            Err(e) => {
                self.failed = Some(format!("the renderer failed: {e}"));
                None
            }
        }
    }
    fn finish(&mut self, submitted: RenderBreakdown) -> Option<RenderBreakdown> {
        let start = Instant::now();
        match self.engine.wait_for_gpu() {
            Ok(()) => Some(RenderBreakdown {
                gpu_wait_ns: ns(start.elapsed()),
                ..submitted
            }),
            Err(e) => {
                self.failed = Some(format!("the GPU failed: {e}"));
                None
            }
        }
    }
    fn unavailable_reason(&self) -> Option<String> {
        self.failed.clone()
    }
}

struct GateCase<'a> {
    name: &'a str,
    description: String,
    steps: &'a [Step],
    in_flight: InFlight,
    pace: Duration,
}

fn buffer_chars(pipe: &mut EnginePipe) -> usize {
    let editor = pipe.engine.editor();
    editor
        .buffer(editor.current_buffer())
        .map_or(0, |buffer| buffer.len_chars())
}

fn run_case(config: &Config, pipe: &mut EnginePipe, case: GateCase<'_>) -> CaseResult {
    let has_host = pipe.session().host().is_some();
    let before = buffer_chars(pipe);
    let options = RunOptions {
        warmup: config.warmup,
        pace: case.pace,
        in_flight: case.in_flight,
        drain_timeout: config.drain_timeout,
    };
    let raw = runner::run_pipeline(pipe, case.steps, &options);
    let after = buffer_chars(pipe);
    summarize(
        case.name,
        case.description,
        &raw,
        config,
        case.pace,
        (before, after),
        has_host,
    )
}

fn seq(key: &str) -> KeySeq {
    key.parse().expect("a valid key sequence")
}

fn steps_total(config: &Config) -> usize {
    config.warmup + config.keys
}

fn unavailable(kind: ScenarioKind, why: String) -> ScenarioResult {
    ScenarioResult {
        kind,
        outcome: Outcome::Unavailable(why),
        notes: Vec::new(),
    }
}

fn gate_session(config: &Config) -> Result<Session, String> {
    let root = config.root.clone().ok_or_else(|| {
        "repository root not found: set EDOM_ROOT or run inside the repository".to_owned()
    })?;
    let mut host = HostConfig::new(&root);
    host.invoke_budget = config.budget;
    host.init_files = vec![
        root.join(DEFAULT_INIT),
        root.join(EXAMPLE_INIT),
        root.join(GATE_INIT),
    ];
    // With `EDOM_BENCH_SANDBOX=1`, the sandbox of guarded packages runs beside the owner's
    // runtime, holding a stub package (without one it would not start, SEC-0150): the
    // gate's keys are the owner's, so this measures what a second runtime costs them.
    if std::env::var_os("EDOM_BENCH_SANDBOX").is_some_and(|v| v == "1") {
        let dir = std::env::temp_dir().join(format!("edom-bench-sandbox-{}", std::process::id()));
        let packages = dir.join("packages");
        std::fs::create_dir_all(&packages).map_err(|e| e.to_string())?;
        let stub = packages.join("bench-stub.rkt");
        std::fs::write(
            &stub,
            "#lang control\n(define-command bench-sandbox-stub #:effect pure \"Nothing.\" (void))\n",
        )
        .map_err(|e| e.to_string())?;
        host.sandbox = Some(edom_lisp_host::sandbox::Sandbox::new(dir.join("data")));
        host.packages = vec![stub];
    }
    let mut editor = edom_dist::editor();
    // With `EDOM_BENCH_POWERED=N` as well, N stub packages with powers run beside it, each in
    // a sandboxed runtime of its own (spec/security/principals.md#R73): what several
    // runtimes cost the owner's keys.
    let powered: usize = std::env::var("EDOM_BENCH_POWERED")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(0);
    if powered > 0 && host.sandbox.is_some() {
        let dir = std::env::temp_dir().join(format!("edom-bench-sandbox-{}", std::process::id()));
        for i in 0..powered {
            let stub = dir.join("packages").join(format!("bench-powered-{i}.rkt"));
            std::fs::write(
                &stub,
                format!(
                    "#lang control\n(define-command bench-powered-stub-{i} #:effect pure \
                     \"Nothing.\" (void))\n"
                ),
            )
            .map_err(|e| e.to_string())?;
            let name = stub
                .canonicalize()
                .map_err(|e| e.to_string())?
                .to_string_lossy()
                .into_owned();
            editor.grant(
                edom_core::Grant::new(name, edom_core::GrantKind::Process, "/usr/bin/true"),
                true,
            );
            host.packages.push(stub);
        }
        editor
            .set_setting(
                edom_core::grants::SANDBOX_MAX_RUNTIMES,
                edom_core::Value::Int(i64::try_from(powered).unwrap_or(i64::MAX)),
            )
            .map_err(|e| e.to_string())?;
    }
    Session::with_lisp(&host, editor).map_err(|e| e.to_string())
}

/// Text in a buffer of its own, shown in the selected window, point in the middle.
fn show_text(editor: &mut Editor, name: &str, text: String) -> Result<(), String> {
    let id = editor.create_buffer(name);
    editor
        .set_window_buffer(editor.selected_window(), id)
        .map_err(|e| e.to_string())?;
    editor
        .apply_ops(id, &[Op::Insert { pos: 0, text }], TxnSource::Native, None)
        .map_err(|e| e.to_string())?;
    middle(editor);
    Ok(())
}

fn middle(editor: &mut Editor) {
    let id = editor.current_buffer();
    if let Some(at) = editor.buffer(id).map(|b| b.line_start(b.len_lines() / 2)) {
        let _ = editor.set_point(id, at);
    }
}

/// Every step a command of its own: `key`'s chords, the last one the command.
fn commands_only(n: usize, key: &KeySeq) -> Vec<Step> {
    let chords = key.chords();
    let mut steps = Vec::with_capacity(n);
    let mut group = 0;
    while steps.len() + chords.len() <= n {
        group += 1;
        for (k, chord) in chords.iter().enumerate() {
            steps.push(Step {
                chord: *chord,
                kind: if k + 1 == chords.len() {
                    KeyKind::Command
                } else {
                    KeyKind::Prefix
                },
                group: Some(group),
            });
        }
    }
    while steps.len() < n {
        steps.push(Step {
            chord: workload::chord_for('x'),
            kind: KeyKind::Native,
            group: None,
        });
    }
    steps
}

// ----- advice and local hooks ---------------------------------------------------------------

pub(crate) fn advice_hooks(config: &Config) -> ScenarioResult {
    let kind = ScenarioKind::AdviceHooks;
    let mut session = match gate_session(config) {
        Ok(session) => session,
        Err(why) => return unavailable(kind, why),
    };
    if session.editor.command_advice("forward-char").is_empty() {
        return unavailable(
            kind,
            format!("the runtime loaded {GATE_INIT} but forward-char has no advice"),
        );
    }
    if let Err(why) = crate::scenarios::prefill(&mut session, config.prefill_lines) {
        return unavailable(kind, why);
    }
    // The local hooks are added by a command, in the buffer it runs in.
    let _ = session.run_command("bench-watch", None);
    // It may overrun its budget (the runtime's first collection, decision 0118): wait.
    let until = Instant::now() + config.drain_timeout;
    while session.host().is_some_and(|h| !h.background().is_empty()) && Instant::now() < until {
        session.pump();
        std::thread::sleep(Duration::from_millis(1));
    }
    let buffer = session.editor.current_buffer();
    let local = ["post-command-hook", "after-change-functions"]
        .iter()
        .all(|hook| {
            !session
                .editor
                .lisp_hook_handlers_in(hook, Some(buffer))
                .is_empty()
        });
    if !local {
        return unavailable(kind, "bench-watch added no local hooks".to_owned());
    }
    let mut pipe = match EnginePipe::new(session, config.frame) {
        Ok(pipe) => pipe,
        Err(why) => return unavailable(kind, why),
    };
    let pace = config.pace.max(LISP_IN_LOOP_MIN_PACE);
    let notes = vec![
        format!(
            "buffer pre-filled with {} lines, point in the middle; bench-watch put a Lisp function on its own post-command-hook and after-change-functions",
            config.prefill_lines
        ),
        format!("keystrokes paced {pace:?} apart (untimed) so the hooks' Lisp work overlaps typing"),
    ];
    let typing = workload::typing(steps_total(config));
    let mut cases = vec![run_case(
        config,
        &mut pipe,
        GateCase {
            name: "local-hooks",
            description: "plain typing; each command and each transaction runs the buffer's local hooks in Lisp".to_owned(),
            steps: &typing,
            in_flight: InFlight::Allow,
            pace,
        },
    )];
    let native = commands_only(steps_total(config), &seq(ADVISED_NATIVE_KEY));
    cases.push(run_case(
        config,
        &mut pipe,
        GateCase {
            name: "advised-native",
            description: format!(
                "{ADVISED_NATIVE_KEY} (forward-char, advised :around in Lisp) on every key: each is an invoke"
            ),
            steps: &native,
            in_flight: InFlight::Wait,
            pace,
        },
    ));
    let lisp = workload::with_commands(
        steps_total(config),
        &[seq(ADVISED_LISP_KEY)],
        config.command_every,
    );
    cases.push(run_case(
        config,
        &mut pipe,
        GateCase {
            name: "advised-lisp",
            description: format!(
                "typing with {ADVISED_LISP_KEY} (upcase-word-at-point, advised :before and :after) after every {} or more characters",
                config.command_every
            ),
            steps: &lisp,
            in_flight: InFlight::Wait,
            pace,
        },
    ));
    ScenarioResult {
        kind,
        outcome: Outcome::Measured(cases),
        notes,
    }
}

// ----- keymaps ------------------------------------------------------------------------------

/// Layers enabled in the buffer, each with a prefix keymap and remappings.
pub const ENABLED_LAYERS: usize = 32;
/// Layers defined and enabled nowhere, as the modes of packages not in use are.
pub const IDLE_LAYERS: usize = 200;

/// Set up the layers: every enabled layer binds `C-c k` to a prefix keymap of its own
/// whose `a` runs `forward-word`, binds keys of its own under `C-c`, and remaps commands;
/// the newest remaps `forward-word` to `forward-char`.
pub fn layered_keymaps(editor: &mut Editor) -> Result<(), WireError> {
    let buffer = editor.current_buffer();
    for i in 0..IDLE_LAYERS {
        let layer = format!("bench-idle-{i}");
        editor.define_layer(&layer, 100);
        editor.bind_key_str(&layer, "C-c k a", "backward-char")?;
        editor.remap_command(&layer, "forward-word", "backward-word")?;
    }
    for i in 0..ENABLED_LAYERS {
        let layer = format!("bench-mode-{i}");
        let prefix = format!("bench-mode-{i}-prefix");
        editor.define_layer(&layer, 100);
        editor.define_layer(&prefix, 100);
        editor.set_layer_enabled_in(&layer, buffer, true)?;
        editor.bind_keymap(&layer, &seq("C-c k"), &prefix)?;
        for c in 'a'..='z' {
            editor.bind_key_str(&prefix, &c.to_string(), "forward-word")?;
        }
        let own = char::from(b'a' + (i % 26) as u8);
        for c in 'a'..='j' {
            editor.bind_key_str(&layer, &format!("C-c {c} {own}"), "forward-line")?;
        }
        editor.remap_command(&layer, &format!("bench-command-{i}"), "forward-line")?;
    }
    editor.remap_command(
        &format!("bench-mode-{}", ENABLED_LAYERS - 1),
        "forward-word",
        "forward-char",
    )?;
    Ok(())
}

pub(crate) fn keymap_layers(config: &Config) -> ScenarioResult {
    let kind = ScenarioKind::KeymapLayers;
    let mut session = Session::headless(edom_dist::editor());
    if let Err(why) = crate::scenarios::prefill(&mut session, config.prefill_lines) {
        return unavailable(kind, why);
    }
    if let Err(e) = layered_keymaps(&mut session.editor) {
        return unavailable(kind, format!("could not set up the layers: {e}"));
    }
    match session.editor.describe_key(&seq(PREFIX_KEY)) {
        Some(d) if d.command == "forward-char" => {}
        other => {
            return unavailable(
                kind,
                format!("{PREFIX_KEY} does not run the remapped forward-char: {other:?}"),
            )
        }
    }
    let mut pipe = match EnginePipe::new(session, config.frame) {
        Ok(pipe) => pipe,
        Err(why) => return unavailable(kind, why),
    };
    let steps = workload::with_commands(
        steps_total(config),
        &[seq(PREFIX_KEY)],
        config.command_every,
    );
    let case = run_case(
        config,
        &mut pipe,
        GateCase {
            name: "remaps-and-prefixes",
            description: format!(
                "typing with {PREFIX_KEY} after every {} or more characters: {ENABLED_LAYERS} layers enabled in the buffer, each with a prefix keymap on C-c k and remappings, {IDLE_LAYERS} more defined and enabled nowhere; C-c k a goes through the newest layer's keymap to forward-word, which it remaps to forward-char",
                config.command_every
            ),
            steps: &steps,
            in_flight: InFlight::Allow,
            pace: config.pace,
        },
    );
    ScenarioResult {
        kind,
        outcome: Outcome::Measured(vec![case]),
        notes: vec![format!(
            "buffer pre-filled with {} lines, point in the middle",
            config.prefill_lines
        )],
    }
}

// ----- a prompt with annotations ------------------------------------------------------------

/// A directory of `files` empty files on the real file system, made once and kept: the
/// parent of `many/`, with a file to visit there so `find-file` starts in it.
fn prompt_dir(files: usize) -> Result<PathBuf, String> {
    let root = std::env::temp_dir().join(format!("edom-bench-prompt-{files}"));
    let many = root.join("many");
    let done = root.join("complete");
    if !done.exists() {
        std::fs::create_dir_all(&many).map_err(|e| format!("{}: {e}", many.display()))?;
        for i in 0..files {
            let path = many.join(format!("file{i:05}.txt"));
            std::fs::write(&path, b"x").map_err(|e| format!("{}: {e}", path.display()))?;
        }
        std::fs::write(root.join("here.txt"), b"").map_err(|e| e.to_string())?;
        std::fs::write(&done, b"").map_err(|e| e.to_string())?;
    }
    Ok(root)
}

fn chords(keys: &str) -> Vec<KeyChord> {
    seq(keys).chords().to_vec()
}

/// One round in the prompt: open it, enter `many/`, type and erase three filters, leave.
fn prompt_round() -> Vec<KeyChord> {
    let mut round = chords("C-x C-f");
    round.extend("many/".chars().map(workload::chord_for));
    for filter in ["file1", "e04", "99"] {
        round.extend(filter.chars().map(workload::chord_for));
        round.extend(std::iter::repeat_n(
            KeyChord::named(NamedKey::Backspace),
            filter.chars().count(),
        ));
    }
    round.extend(chords("C-g"));
    round
}

pub(crate) fn prompt_annotations(config: &Config) -> ScenarioResult {
    let kind = ScenarioKind::PromptAnnotations;
    let dir = match prompt_dir(config.prompt_files) {
        Ok(dir) => dir,
        Err(why) => return unavailable(kind, format!("could not make the directory: {why}")),
    };
    let mut session = Session::headless(edom_dist::editor());
    if !session
        .editor
        .packages()
        .iter()
        .any(|p| p.name == "marginalia" && p.enabled)
    {
        return unavailable(kind, "the marginalia package is not enabled".to_owned());
    }
    if let Err(e) = session.editor.open_file(dir.join("here.txt")) {
        return unavailable(kind, format!("could not visit a file there: {e}"));
    }
    let mut pipe = match EnginePipe::new(session, config.frame) {
        Ok(pipe) => pipe,
        Err(why) => return unavailable(kind, why),
    };
    let round = prompt_round();
    let steps: Vec<Step> = round
        .iter()
        .cycle()
        .take(steps_total(config))
        .map(|chord| Step {
            chord: *chord,
            // The key that enters the directory is reported apart, as a "command key".
            kind: match chord.text() {
                Some('/') => KeyKind::Command,
                _ => KeyKind::Native,
            },
            group: None,
        })
        .collect();
    let case = run_case(
        config,
        &mut pipe,
        GateCase {
            name: "find-file",
            description: format!(
                "C-x C-f, many/ (a directory of {} files, listed when / is typed), three filters typed and erased, C-g; marginalia annotates the rows shown",
                config.prompt_files
            ),
            steps: &steps,
            in_flight: InFlight::Allow,
            pace: config.pace,
        },
    );
    let notes = vec![format!(
        "real file system: {} ({} keys a round); its command keys are the / that enters the directory, its native keys the rest",
        dir.display(),
        round.len()
    )];
    ScenarioResult {
        kind,
        outcome: Outcome::Measured(vec![case]),
        notes,
    }
}

// ----- progress reporters -------------------------------------------------------------------

/// Native reporters updated from threads while the owner types.
pub const NATIVE_REPORTERS: usize = 3;

struct Reporters {
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl Reporters {
    /// `n` reporters, each updated every millisecond by a thread of its own.
    fn start(editor: &mut Editor, n: usize) -> Reporters {
        let stop = Arc::new(AtomicBool::new(false));
        let threads = (0..n)
            .map(|i| {
                let reporter =
                    editor.make_progress_reporter(&format!("Indexing {i}"), Some((0, 1000)));
                let stop = stop.clone();
                std::thread::spawn(move || {
                    let mut value = 0;
                    while !stop.load(Ordering::Relaxed) {
                        value = (value + 1) % 1000;
                        reporter.update(value);
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    reporter.done();
                })
            })
            .collect();
        Reporters { stop, threads }
    }

    fn stop(self) {
        self.stop.store(true, Ordering::Relaxed);
        for thread in self.threads {
            let _ = thread.join();
        }
    }
}

pub(crate) fn progress(config: &Config) -> ScenarioResult {
    let kind = ScenarioKind::ProgressModeLine;
    let mut session = match gate_session(config) {
        Ok(session) => session,
        Err(why) => return unavailable(kind, why),
    };
    if session.editor.describe_key(&seq(PROGRESS_KEY)).is_none() {
        return unavailable(
            kind,
            format!("the runtime loaded {GATE_INIT} but {PROGRESS_KEY} is not bound"),
        );
    }
    if let Err(why) = crate::scenarios::prefill(&mut session, config.prefill_lines) {
        return unavailable(kind, why);
    }
    let mut pipe = match EnginePipe::new(session, config.frame) {
        Ok(pipe) => pipe,
        Err(why) => return unavailable(kind, why),
    };
    let pace = config.pace.max(LISP_IN_LOOP_MIN_PACE);
    let reporters = Reporters::start(pipe.editor(), NATIVE_REPORTERS);
    let typing = workload::typing(steps_total(config));
    let mut cases = vec![run_case(
        config,
        &mut pipe,
        GateCase {
            name: "native-reporters",
            description: format!(
                "plain typing while {NATIVE_REPORTERS} reporters made in Rust are updated every millisecond from threads of their own; the mode line shows the newest and +{}",
                NATIVE_REPORTERS - 1
            ),
            steps: &typing,
            in_flight: InFlight::Allow,
            pace,
        },
    )];
    let steps = workload::with_commands(
        steps_total(config),
        &[seq(PROGRESS_KEY)],
        config.command_every,
    );
    cases.push(run_case(
        config,
        &mut pipe,
        GateCase {
            name: "lisp-reporter",
            description: format!(
                "typing while bench-progress ({PROGRESS_KEY}) reports progress from Lisp every 2 ms and allocates, in the background, re-issued whenever the last has finished; the native reporters run too"
            ),
            steps: &steps,
            in_flight: InFlight::Skip,
            pace,
        },
    ));
    reporters.stop();
    ScenarioResult {
        kind,
        outcome: Outcome::Measured(cases),
        notes: vec![format!(
            "keystrokes paced {pace:?} apart (untimed); buffer pre-filled with {} lines",
            config.prefill_lines
        )],
    }
}

// ----- a large file with syntax highlighting ------------------------------------------------

/// `lines` lines of Rust: the core's editor.rs, repeated.
pub fn large_rust(root: &Path, lines: usize) -> Result<String, String> {
    let path = root.join("core/src/editor.rs");
    let source = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut text = String::with_capacity(source.len() * (lines / source.lines().count() + 1));
    for line in source.lines().cycle().take(lines) {
        text.push_str(line);
        text.push('\n');
    }
    Ok(text)
}

pub(crate) fn large_syntax(config: &Config) -> ScenarioResult {
    let kind = ScenarioKind::LargeSyntax;
    let Some(root) = config.root.clone() else {
        return unavailable(kind, "repository root not found".to_owned());
    };
    let text = match large_rust(&root, config.large_lines) {
        Ok(text) => text,
        Err(why) => return unavailable(kind, why),
    };
    let bytes = text.len();
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me");
    fs.add_file("/home/me/big.rs", &text);
    drop(text);
    let mut session = Session::headless(edom_dist::editor());
    session.editor.set_file_system(fs);
    // Files over 8 MB are refused unless the owner raises the limit (FILES-0006).
    session.editor.set_max_file_size(64 << 20);
    let buffer = match session.editor.open_file("/home/me/big.rs") {
        Ok(id) => id,
        Err(e) => return unavailable(kind, format!("could not visit the file: {e}")),
    };
    middle(&mut session.editor);
    let mut pipe = match EnginePipe::new(session, config.frame) {
        Ok(pipe) => pipe,
        Err(why) => return unavailable(kind, why),
    };
    let parsed = |ed: &Editor| {
        ed.buffer(buffer)
            .and_then(|b| b.syntax())
            .is_some_and(|s| !s.is_stale() && s.tree().is_some())
    };
    let started = Instant::now();
    if !pipe.wait_for(Duration::from_secs(60), parsed) {
        return unavailable(kind, "the first parse did not finish in 60 s".to_owned());
    }
    let first_parse = started.elapsed();
    let steps = workload::typing(steps_total(config));
    let case = run_case(
        config,
        &mut pipe,
        GateCase {
            name: "typing",
            description: format!(
                "typing in the middle of a {} line Rust file ({:.1} MB) highlighted by tree-sitter",
                config.large_lines,
                bytes as f64 / 1e6
            ),
            steps: &steps,
            in_flight: InFlight::Allow,
            pace: config.pace,
        },
    );
    let stale = pipe
        .engine
        .editor()
        .buffer(buffer)
        .and_then(|b| b.syntax())
        .is_some_and(|s| s.is_stale());
    ScenarioResult {
        kind,
        outcome: Outcome::Measured(vec![case]),
        notes: vec![format!(
            "first parse, untimed: {:.0} ms; the tree was {} after the last key",
            first_parse.as_secs_f64() * 1e3,
            if stale {
                "behind the text"
            } else {
                "up to date"
            }
        )],
    }
}

// ----- many ranges with faces ---------------------------------------------------------------

/// Faces of the ranges, in rotation: text colours (Agda's highlighting), backgrounds (its
/// goals) and underlines (diagnostics).
pub const RANGE_FACES: [&str; 6] = [
    "agda-keyword",
    "agda-function",
    "agda-string",
    "agda-goal",
    "warning",
    "error",
];
/// Ranges per line of the buffer.
pub const RANGES_PER_LINE: usize = 5;

pub(crate) fn overlays(config: &Config) -> ScenarioResult {
    let kind = ScenarioKind::Overlays;
    let mut session = Session::headless(edom_dist::editor());
    let text = workload::prefill_text(config.prefill_lines);
    if let Err(why) = show_text(&mut session.editor, "ranges", text) {
        return unavailable(kind, why);
    }
    let editor = &mut session.editor;
    let buffer = editor.current_buffer();
    let mut count = 0;
    for line in 0..config.prefill_lines {
        let Some(b) = editor.buffer(buffer) else {
            break;
        };
        let (start, end) = (b.line_start(line), b.line_end(line));
        if end <= start {
            continue;
        }
        let width = end - start;
        for k in 0..RANGES_PER_LINE {
            let from = start + width * k / RANGES_PER_LINE;
            let to = (from + 4).min(end);
            let face = RANGE_FACES[count % RANGE_FACES.len()];
            if editor
                .add_range(
                    buffer,
                    from,
                    to,
                    "bench",
                    Some(face),
                    edom_core::Value::List(Vec::new()),
                )
                .is_ok()
            {
                count += 1;
            }
        }
    }
    let mut pipe = match EnginePipe::new(session, config.frame) {
        Ok(pipe) => pipe,
        Err(why) => return unavailable(kind, why),
    };
    let steps = workload::typing(steps_total(config));
    let case = run_case(
        config,
        &mut pipe,
        GateCase {
            name: "typing",
            description: format!(
                "typing in the middle of {} lines with {count} ranges with faces ({RANGES_PER_LINE} a line: text colours, backgrounds, underlines)",
                config.prefill_lines
            ),
            steps: &steps,
            in_flight: InFlight::Allow,
            pace: config.pace,
        },
    );
    ScenarioResult {
        kind,
        outcome: Outcome::Measured(vec![case]),
        notes: Vec::new(),
    }
}
