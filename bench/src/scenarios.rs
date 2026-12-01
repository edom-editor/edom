//! The bench scenarios: what is set up, which keys are sent and how the samples are summarised.

use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use edom_core::{Editor, KeySeq, Op, TxnSource};
use edom_lisp_host::{GcPause, HostConfig, LispHost, Session};

use crate::fake_peer::{self, FakePeer, FakePeerConfig};
use crate::render_stage::{RenderBreakdown, RenderStage};
use crate::runner::{self, Counts, InFlight, RawRun, RunOptions};
use crate::stats::Stats;
use crate::workload::{self, KeyKind, Step};

/// The control-Lisp command of MTS criterion 2.
pub const UPCASE_KEY: &str = "C-c u";
/// The elisp-lite command of MTS criterion 3, if the init binds one here.
pub const ELISP_KEY: &str = "C-c s";
/// Bound by `bench/lisp/busy.rkt` to a command that allocates for a while.
pub const CHURN_KEY: &str = "C-c b";
/// The extra init file that defines the churn command, relative to the repository root.
pub const BUSY_INIT: &str = "bench/lisp/busy.rkt";
/// The runtime's default init file, relative to the repository root.
pub const DEFAULT_INIT: &str = edom_lisp_host::DEFAULT_INIT;
/// The examples the bench types into (`upcase-word-at-point` on `C-c u`, decision 0129).
pub const EXAMPLE_INIT: &str = edom_lisp_host::EXAMPLE_INIT;
/// Smallest pacing used by `lisp-in-loop-typing`, so a run spans real Lisp activity.
pub const LISP_IN_LOOP_MIN_PACE: Duration = Duration::from_micros(200);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScenarioKind {
    NativeTyping,
    LispCommand,
    LispInLoopTyping,
    FakePeer,
    AdviceHooks,
    KeymapLayers,
    PromptAnnotations,
    ProgressModeLine,
    LargeSyntax,
    Overlays,
}

impl ScenarioKind {
    pub const ALL: [ScenarioKind; 10] = [
        ScenarioKind::NativeTyping,
        ScenarioKind::LispCommand,
        ScenarioKind::LispInLoopTyping,
        ScenarioKind::FakePeer,
        ScenarioKind::AdviceHooks,
        ScenarioKind::KeymapLayers,
        ScenarioKind::PromptAnnotations,
        ScenarioKind::ProgressModeLine,
        ScenarioKind::LargeSyntax,
        ScenarioKind::Overlays,
    ];

    pub fn name(self) -> &'static str {
        match self {
            ScenarioKind::NativeTyping => "native-typing",
            ScenarioKind::LispCommand => "lisp-command",
            ScenarioKind::LispInLoopTyping => "lisp-in-loop-typing",
            ScenarioKind::FakePeer => "fake-peer",
            ScenarioKind::AdviceHooks => "advice-hooks",
            ScenarioKind::KeymapLayers => "keymap-layers",
            ScenarioKind::PromptAnnotations => "prompt-annotations",
            ScenarioKind::ProgressModeLine => "progress",
            ScenarioKind::LargeSyntax => "large-syntax",
            ScenarioKind::Overlays => "overlays",
        }
    }

    pub fn parse(name: &str) -> Option<ScenarioKind> {
        ScenarioKind::ALL.into_iter().find(|k| k.name() == name)
    }

    pub fn description(self) -> &'static str {
        match self {
            ScenarioKind::NativeTyping => {
                "self-insert and newline keystrokes, no Lisp runtime attached"
            }
            ScenarioKind::LispCommand => {
                "typing interleaved with Lisp-bound keys, real Lisp runtime"
            }
            ScenarioKind::LispInLoopTyping => {
                "plain typing while the real Lisp runtime is connected, idle and busy allocating"
            }
            ScenarioKind::FakePeer => {
                "typing interleaved with C-c u served by an in-process fake peer with a fixed delay per command"
            }
            ScenarioKind::AdviceHooks => {
                "real Lisp runtime: buffer-local post-command-hook and after-change-functions, an advised native command and an advised Lisp command, through the engine"
            }
            ScenarioKind::KeymapLayers => {
                "keymap lookup through many enabled layers, prefix keymaps and remappings, through the engine"
            }
            ScenarioKind::PromptAnnotations => {
                "find-file over a large directory with marginalia's annotations, through the engine"
            }
            ScenarioKind::ProgressModeLine => {
                "real Lisp runtime: typing while progress reporters (Rust threads and a Lisp command) update the mode line, through the engine"
            }
            ScenarioKind::LargeSyntax => {
                "typing in a very large Rust file with tree-sitter highlighting, through the engine"
            }
            ScenarioKind::Overlays => {
                "typing in a buffer with many ranges with faces (overlays), through the engine"
            }
        }
    }

    /// Whether the scenario needs the real Lisp runtime.
    pub fn needs_lisp(self) -> bool {
        matches!(
            self,
            ScenarioKind::LispCommand
                | ScenarioKind::LispInLoopTyping
                | ScenarioKind::AdviceHooks
                | ScenarioKind::ProgressModeLine
        )
    }
}

/// Everything the scenarios need to know.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// Measured keystrokes per case.
    pub keys: usize,
    /// Unrecorded keystrokes before them.
    pub warmup: usize,
    /// Frame width and height in pixels.
    pub frame: (u32, u32),
    /// A case passes when its keystroke-to-GPU-done p99 is below this (keystroke-to-submit
    /// when the GPU wait was not timed; bench F-11).
    pub target: Duration,
    /// Invoke budget given to the Lisp host.
    pub budget: Duration,
    /// Lines in the pre-filled buffer.
    pub prefill_lines: usize,
    /// Sleep between keystrokes (outside the timed region).
    pub pace: Duration,
    /// Typed characters between Lisp-bound keys.
    pub command_every: usize,
    /// Per-command delays of the fake peer, one case each.
    pub fake_delays: Vec<Duration>,
    /// Repository root, for starting the Lisp runtime.
    pub root: Option<PathBuf>,
    /// Longest untimed wait for background commands.
    pub drain_timeout: Duration,
    /// Lines of the Rust file of `large-syntax`.
    pub large_lines: usize,
    /// Files in the directory of `prompt-annotations`.
    pub prompt_files: usize,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            keys: 10_000,
            warmup: 1_000,
            frame: (2560, 1600),
            target: Duration::from_millis(8),
            budget: Duration::from_millis(4),
            prefill_lines: 10_000,
            pace: Duration::ZERO,
            command_every: 20,
            fake_delays: vec![
                Duration::ZERO,
                Duration::from_millis(1),
                Duration::from_millis(20),
            ],
            root: None,
            drain_timeout: Duration::from_secs(5),
            large_lines: 250_000,
            prompt_files: 50_000,
        }
    }
}

/// GC pauses reported during one case.
#[derive(Debug, Clone, PartialEq)]
pub struct GcSummary {
    pub all: Stats,
    pub minor: Stats,
    pub major: Stats,
    /// Pauses reported before measurement (runtime start-up and warm-up); not in the stats.
    pub before_count: usize,
    pub before_total_ns: u64,
}

impl GcSummary {
    pub fn new(during: &[GcPause], before: &[GcPause]) -> GcSummary {
        let ns = |pauses: &[GcPause], major: Option<bool>| -> Vec<u64> {
            pauses
                .iter()
                .filter(|p| major.is_none_or(|m| p.major == m))
                .map(|p| p.micros.saturating_mul(1_000))
                .collect()
        };
        GcSummary {
            all: Stats::from_samples(&ns(during, None)),
            minor: Stats::from_samples(&ns(during, Some(false))),
            major: Stats::from_samples(&ns(during, Some(true))),
            before_count: before.len(),
            before_total_ns: ns(before, None).iter().sum(),
        }
    }
}

/// How a case compares with the target. Keystroke-to-GPU-done (`CaseResult::gpu_done`, the
/// headline plus the wait for the GPU) decides it when the GPU wait was timed; keystroke-to-
/// submit (`CaseResult::total`) only when it was not (a stage that draws nothing, in tests).
/// Readback never does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseVerdict {
    /// Frames were rendered and the p99 of the judged total is below the target.
    Pass,
    /// The p99 of the judged total is at or above the target, or nothing was measured.
    Fail,
    /// Dispatch and pump are below the target but no frame was rendered, so the case says
    /// nothing about keystroke-to-submit.
    Incomplete,
}

impl CaseVerdict {
    pub fn as_str(self) -> &'static str {
        match self {
            CaseVerdict::Pass => "PASS",
            CaseVerdict::Fail => "FAIL",
            CaseVerdict::Incomplete => "INCOMPLETE",
        }
    }
}

/// One measured configuration of a scenario.
#[derive(Debug, Clone, PartialEq)]
pub struct CaseResult {
    pub name: String,
    pub description: String,
    /// Keystroke-to-submit: dispatch + pump + render CPU, per keystroke. Only dispatch + pump
    /// when the render stage was unavailable. The verdict uses it only when `gpu_done` is
    /// `None`.
    pub total: Stats,
    /// `Session::key`: keymap lookup, the native command, or the Lisp round trips up to the
    /// invoke budget.
    pub dispatch: Stats,
    /// `Session::pump`: serving Lisp messages that had already arrived.
    pub pump: Stats,
    /// The timed part of the render stage: scene build and GPU submission, up to the frame
    /// being in the GPU's hands. `None` when the stage was unavailable.
    pub render_cpu: Option<Stats>,
    /// Why there is no render stage, if there is none.
    pub render_unavailable: Option<String>,
    /// The two parts of `render_cpu` as reported by the renderer. `None` when it reports none.
    pub scene_build: Option<Stats>,
    pub gpu_submit: Option<Stats>,
    /// Waiting, after submission, for the GPU to finish the frame; in `gpu_done`.
    pub gpu_wait: Option<Stats>,
    /// Not in the verdict, and a bench artefact: copying the finished frame into memory. The
    /// windowed path presents the surface instead.
    pub readback: Option<Stats>,
    /// Keystroke-to-GPU-done, the number the verdict uses: keystroke-to-submit plus the GPU
    /// wait, per keystroke. No readback. `None` when the GPU wait was not timed.
    pub gpu_done: Option<Stats>,
    /// Keystroke-to-submit of keys handled natively. `None` when the case has no other kind.
    pub native_keys: Option<Stats>,
    /// Keystroke-to-submit of the chords that triggered an `invoke`.
    pub command_keys: Option<Stats>,
    pub counts: Counts,
    /// `None` when no Lisp host was attached.
    pub gc: Option<GcSummary>,
    /// Characters in the buffer before the warm-up and after the last keystroke.
    pub buffer_chars: (usize, usize),
    pub pace: Duration,
    pub wall: Duration,
    pub verdict: CaseVerdict,
    pub notes: Vec<String>,
}

impl CaseResult {
    /// The total the verdict compares with the target, and its name: keystroke-to-GPU-done
    /// when the GPU wait was timed, else keystroke-to-submit.
    pub fn judged(&self) -> (&'static str, &Stats) {
        match &self.gpu_done {
            Some(stats) => (crate::report::GPU_DONE, stats),
            None => (crate::report::HEADLINE, &self.total),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Measured(Vec<CaseResult>),
    /// The scenario could not run; the string says why.
    Unavailable(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScenarioResult {
    pub kind: ScenarioKind,
    pub outcome: Outcome,
    pub notes: Vec<String>,
}

impl ScenarioResult {
    pub fn is_measured(&self) -> bool {
        matches!(self.outcome, Outcome::Measured(_))
    }

    pub fn cases(&self) -> &[CaseResult] {
        match &self.outcome {
            Outcome::Measured(cases) => cases,
            Outcome::Unavailable(_) => &[],
        }
    }
}

/// Turn a raw run into a [`CaseResult`].
pub fn summarize(
    name: &str,
    description: String,
    raw: &RawRun,
    config: &Config,
    pace: Duration,
    buffer_chars: (usize, usize),
    has_host: bool,
) -> CaseResult {
    // If the render stage failed at any point, no sample's render time is used: a total that
    // mixes rendered and unrendered keystrokes would mean nothing.
    let rendered = raw.render_unavailable.is_none();
    let total_of = |s: &runner::Sample| {
        if rendered {
            s.total_ns()
        } else {
            s.dispatch_ns + s.pump_ns
        }
    };
    let column =
        |f: &dyn Fn(&runner::Sample) -> u64| -> Vec<u64> { raw.samples.iter().map(f).collect() };
    let of_kind = |kind: KeyKind| -> Vec<u64> {
        raw.samples
            .iter()
            .filter(|s| s.kind == kind)
            .map(total_of)
            .collect()
    };
    let optional = |f: &dyn Fn(&runner::Sample) -> Option<u64>| -> Option<Stats> {
        let values: Vec<u64> = raw.samples.iter().filter_map(f).collect();
        (rendered && !values.is_empty()).then(|| Stats::from_samples(&values))
    };
    let part = |f: fn(&RenderBreakdown) -> Option<u64>| -> Option<Stats> {
        optional(&|s| s.breakdown.as_ref().and_then(f))
    };
    let total = Stats::from_samples(&column(&total_of));
    let gpu_done = optional(&runner::Sample::gpu_done_ns);
    let commands = of_kind(KeyKind::Command);
    let split = !commands.is_empty() || raw.samples.iter().any(|s| s.kind == KeyKind::Prefix);
    // The verdict waits for the GPU: a frame submitted is not a frame drawn.
    let judged = gpu_done.as_ref().unwrap_or(&total);
    let below_target = !judged.is_empty() && u128::from(judged.p99_ns) < config.target.as_nanos();
    let verdict = match (below_target, rendered) {
        (false, _) => CaseVerdict::Fail,
        (true, true) => CaseVerdict::Pass,
        (true, false) => CaseVerdict::Incomplete,
    };

    let counts = raw.counts.clone();
    let mut notes = Vec::new();
    if let Some(why) = &raw.render_unavailable {
        notes.push(format!(
            "render stage unavailable ({why}); keystroke-to-submit is dispatch + pump only"
        ));
    }
    if total.count != config.keys {
        notes.push(format!(
            "{} keystrokes measured instead of {}",
            total.count, config.keys
        ));
    }
    let failures = counts.failed + counts.background_failed + counts.native_failed + counts.unbound;
    if failures > 0 {
        notes.push(format!(
            "{failures} keystrokes or invokes failed ({} invokes in budget, {} in the background, {} native commands, {} unbound sequences); first error: {}",
            counts.failed,
            counts.background_failed,
            counts.native_failed,
            counts.unbound,
            counts.first_error.as_deref().unwrap_or("not recorded")
        ));
    }
    if counts.background_unfinished > 0 {
        notes.push(format!(
            "{} background invokes had not finished {:?} after the last keystroke",
            counts.background_unfinished, config.drain_timeout
        ));
    }
    if counts.skipped > 0 {
        notes.push(format!(
            "{} command invocations were skipped because the previous one was still running",
            counts.skipped
        ));
    }
    if raw.host_alive == Some(false) {
        notes.push("the Lisp connection was closed by the end of the run".to_owned());
    }

    CaseResult {
        name: name.to_owned(),
        description,
        dispatch: Stats::from_samples(&column(&|s| s.dispatch_ns)),
        pump: Stats::from_samples(&column(&|s| s.pump_ns)),
        render_cpu: rendered.then(|| Stats::from_samples(&column(&|s| s.render_cpu_ns))),
        render_unavailable: raw.render_unavailable.clone(),
        scene_build: part(|b| b.scene_build_ns),
        gpu_submit: part(|b| b.gpu_submit_ns),
        gpu_wait: part(|b| b.gpu_wait_ns),
        readback: part(|b| b.readback_ns),
        gpu_done,
        native_keys: split.then(|| Stats::from_samples(&of_kind(KeyKind::Native))),
        command_keys: split.then(|| Stats::from_samples(&commands)),
        total,
        counts,
        gc: has_host.then(|| GcSummary::new(&raw.gc, &raw.gc_before)),
        buffer_chars,
        pace,
        wall: raw.wall,
        verdict,
        notes,
    }
}

fn buffer_chars(session: &Session) -> usize {
    let editor = &session.editor;
    editor
        .buffer(editor.current_buffer())
        .map_or(0, |buffer| buffer.len_chars())
}

/// Insert `lines` lines of text in one native transaction and put point in the middle, so the
/// measured keystrokes edit the interior of a large buffer.
pub fn prefill(session: &mut Session, lines: usize) -> Result<(), String> {
    let text = workload::prefill_text(lines);
    let middle = workload::prefill_text(lines / 2).chars().count() as u64;
    let buffer = session.editor.current_buffer();
    session
        .editor
        .apply_ops(
            buffer,
            &[Op::Insert { pos: 0, text }, Op::SetPoint { pos: middle }],
            TxnSource::Native,
            None,
        )
        .map(|_| ())
        .map_err(|e| format!("could not pre-fill the buffer: {e}"))
}

struct Case<'a> {
    name: &'a str,
    description: String,
    steps: &'a [Step],
    in_flight: InFlight,
    pace: Duration,
}

fn run_case(
    config: &Config,
    stage: &mut RenderStage,
    session: &mut Session,
    case: Case<'_>,
) -> CaseResult {
    let has_host = session.host().is_some();
    let before = buffer_chars(session);
    let options = RunOptions {
        warmup: config.warmup,
        pace: case.pace,
        in_flight: case.in_flight,
        drain_timeout: config.drain_timeout,
    };
    let raw = runner::run(session, stage, case.steps, &options);
    let after = buffer_chars(session);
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

fn steps_total(config: &Config) -> usize {
    config.warmup + config.keys
}

fn seq(key: &str) -> KeySeq {
    key.parse().expect("a valid key sequence")
}

fn host_config(config: &Config, extra_init: bool) -> Result<HostConfig, String> {
    let root = config.root.clone().ok_or_else(|| {
        "repository root not found: set EDOM_ROOT or run inside the repository".to_owned()
    })?;
    let mut host = HostConfig::new(&root);
    host.invoke_budget = config.budget;
    // Naming init files replaces the default, so name the default too; the examples have
    // the commands the bench types (`upcase-word-at-point` on `C-c u`, decision 0129).
    host.init_files = vec![root.join(DEFAULT_INIT), root.join(EXAMPLE_INIT)];
    if extra_init {
        host.init_files.push(root.join(BUSY_INIT));
    }
    Ok(host)
}

fn lisp_session(config: &Config, extra_init: bool) -> Result<Session, String> {
    let host = host_config(config, extra_init)?;
    Session::with_lisp(&host, edom_dist::editor()).map_err(|e| e.to_string())
}

fn native_typing(config: &Config, stage: &mut RenderStage) -> ScenarioResult {
    let steps = workload::typing(steps_total(config));
    let mut cases = Vec::new();
    let mut notes = Vec::new();

    let mut session = Session::headless(edom_dist::editor());
    cases.push(run_case(
        config,
        stage,
        &mut session,
        Case {
            name: "empty",
            description: "typing into an initially empty buffer".to_owned(),
            steps: &steps,
            in_flight: InFlight::Allow,
            pace: config.pace,
        },
    ));

    let mut session = Session::headless(edom_dist::editor());
    match prefill(&mut session, config.prefill_lines) {
        Ok(()) => cases.push(run_case(
            config,
            stage,
            &mut session,
            Case {
                name: "prefilled",
                description: format!(
                    "typing in the middle of a buffer pre-filled with {} lines",
                    config.prefill_lines
                ),
                steps: &steps,
                in_flight: InFlight::Allow,
                pace: config.pace,
            },
        )),
        Err(why) => notes.push(format!("prefilled case not measured: {why}")),
    }

    ScenarioResult {
        kind: ScenarioKind::NativeTyping,
        outcome: Outcome::Measured(cases),
        notes,
    }
}

fn unavailable(kind: ScenarioKind, why: String) -> ScenarioResult {
    ScenarioResult {
        kind,
        outcome: Outcome::Unavailable(why),
        notes: Vec::new(),
    }
}

fn lisp_command(config: &Config, stage: &mut RenderStage) -> ScenarioResult {
    let kind = ScenarioKind::LispCommand;
    let mut session = match lisp_session(config, false) {
        Ok(session) => session,
        Err(why) => return unavailable(kind, why),
    };
    let mut notes = Vec::new();
    let mut commands = Vec::new();
    match session.editor.describe_key(&seq(UPCASE_KEY)) {
        Some(description) => {
            notes.push(description.to_string());
            commands.push(seq(UPCASE_KEY));
        }
        None => {
            return unavailable(
                kind,
                format!("the runtime started but its init does not bind {UPCASE_KEY}"),
            )
        }
    }
    match session.editor.describe_key(&seq(ELISP_KEY)) {
        Some(description) => {
            notes.push(description.to_string());
            commands.push(seq(ELISP_KEY));
        }
        None => notes.push(format!(
            "{ELISP_KEY} is not bound, so no elisp-lite command is in the workload"
        )),
    }
    let keys = commands
        .iter()
        .map(KeySeq::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    let steps = workload::with_commands(steps_total(config), &commands, config.command_every);
    let workload_text = format!(
        "typing with {keys} after every {} or more typed characters; at most one command in flight",
        config.command_every
    );

    let mut cases = vec![run_case(
        config,
        stage,
        &mut session,
        Case {
            name: "empty",
            description: format!("initially empty buffer; {workload_text}"),
            steps: &steps,
            in_flight: InFlight::Wait,
            pace: config.pace,
        },
    )];
    drop(session);

    let prefilled = lisp_session(config, false).and_then(|mut session| {
        prefill(&mut session, config.prefill_lines)?;
        Ok(session)
    });
    match prefilled {
        Ok(mut session) => cases.push(run_case(
            config,
            stage,
            &mut session,
            Case {
                name: "prefilled",
                description: format!(
                    "buffer pre-filled with {} lines, point in the middle; {workload_text}",
                    config.prefill_lines
                ),
                steps: &steps,
                in_flight: InFlight::Wait,
                pace: config.pace,
            },
        )),
        Err(why) => notes.push(format!("prefilled case not measured: {why}")),
    }

    ScenarioResult {
        kind,
        outcome: Outcome::Measured(cases),
        notes,
    }
}

fn lisp_in_loop_typing(config: &Config, stage: &mut RenderStage) -> ScenarioResult {
    let kind = ScenarioKind::LispInLoopTyping;
    let pace = config.pace.max(LISP_IN_LOOP_MIN_PACE);
    let mut session = match lisp_session(config, false) {
        Ok(session) => session,
        Err(why) => return unavailable(kind, why),
    };
    let mut notes = vec![format!(
        "keystrokes are paced {pace:?} apart (untimed sleep) so each case spans real Lisp activity"
    )];
    let steps = workload::typing(steps_total(config));
    let mut cases = vec![run_case(
        config,
        stage,
        &mut session,
        Case {
            name: "idle",
            description: "plain typing; the runtime is connected and has nothing to do".to_owned(),
            steps: &steps,
            in_flight: InFlight::Allow,
            pace,
        },
    )];
    drop(session);

    // The busy case needs a command that allocates. The runtime's init has none, so the bench
    // loads its own as an extra init file.
    let busy = lisp_session(config, true).and_then(|session| {
        match session.editor.describe_key(&seq(CHURN_KEY)) {
            Some(_) => Ok(session),
            None => Err(format!(
                "the runtime started with {BUSY_INIT} as an init file but {CHURN_KEY} is not bound"
            )),
        }
    });
    match busy {
        Ok(mut session) => {
            let steps = workload::with_commands(
                steps_total(config),
                &[seq(CHURN_KEY)],
                config.command_every,
            );
            cases.push(run_case(
                config,
                stage,
                &mut session,
                Case {
                    name: "busy",
                    description: format!(
                        "typing while bench-churn ({CHURN_KEY}, defined in {BUSY_INIT}) allocates in the background; it is re-issued whenever the previous one has finished"
                    ),
                    steps: &steps,
                    in_flight: InFlight::Skip,
                    pace,
                },
            ));
        }
        Err(why) => notes.push(format!(
            "busy case not measured: no way to make the runtime allocate: {why}"
        )),
    }

    ScenarioResult {
        kind,
        outcome: Outcome::Measured(cases),
        notes,
    }
}

/// A session whose Lisp side is a [`FakePeer`] with the given delay.
fn fake_session(config: &Config, delay: Duration) -> Result<(Session, FakePeer), String> {
    let (ours, theirs) = UnixStream::pair().map_err(|e| format!("socketpair failed: {e}"))?;
    let peer = FakePeer::spawn(theirs, FakePeerConfig::with_delay(delay));
    let mut editor = Editor::new();
    let host = LispHost::from_stream(ours, &mut editor, Duration::from_secs(10))
        .map_err(|e| e.to_string())?;
    let session = Session::with_host(editor, host, config.budget);
    if session.editor.describe_key(&seq(fake_peer::KEY)).is_none() {
        return Err(format!(
            "the host accepted the fake peer but {} is not bound",
            fake_peer::KEY
        ));
    }
    Ok((session, peer))
}

fn fake_peer_scenario(config: &Config, stage: &mut RenderStage) -> ScenarioResult {
    let kind = ScenarioKind::FakePeer;
    let steps = workload::with_commands(
        steps_total(config),
        &[seq(fake_peer::KEY)],
        config.command_every,
    );
    let mut cases = Vec::new();
    let mut notes = Vec::new();
    for delay in &config.fake_delays {
        let name = format!("delay-{}ms", delay.as_millis());
        let (mut session, peer) = match fake_session(config, *delay) {
            Ok(pair) => pair,
            Err(why) if cases.is_empty() => return unavailable(kind, why),
            Err(why) => {
                notes.push(format!("{name} not measured: {why}"));
                continue;
            }
        };
        let relation = if *delay > config.budget {
            "above the invoke budget, so every command goes to the background"
        } else {
            "within the invoke budget"
        };
        let mut case = run_case(
            config,
            stage,
            &mut session,
            Case {
                name: &name,
                description: format!(
                    "{} after every {} or more typed characters; the peer is busy for {delay:?} per command ({relation}); at most one command in flight",
                    fake_peer::KEY,
                    config.command_every
                ),
                steps: &steps,
                in_flight: InFlight::Wait,
                pace: config.pace,
            },
        );
        drop(session);
        match peer.finish(Duration::from_secs(2)) {
            Some(Ok(_)) => {}
            Some(Err(why)) => case
                .notes
                .push(format!("the fake peer stopped early: {why}")),
            None => case.notes.push(
                "the fake peer was still connected 2 s after the session was dropped".to_owned(),
            ),
        }
        cases.push(case);
    }
    if cases.is_empty() {
        return unavailable(kind, "no delays configured".to_owned());
    }
    ScenarioResult {
        kind,
        outcome: Outcome::Measured(cases),
        notes,
    }
}

/// Run one scenario. `stage` holds the renderer, built once for the whole bench run.
pub fn run_scenario(
    kind: ScenarioKind,
    config: &Config,
    stage: &mut RenderStage,
) -> ScenarioResult {
    match kind {
        ScenarioKind::NativeTyping => native_typing(config, stage),
        ScenarioKind::LispCommand => lisp_command(config, stage),
        ScenarioKind::LispInLoopTyping => lisp_in_loop_typing(config, stage),
        ScenarioKind::FakePeer => fake_peer_scenario(config, stage),
        // The engine draws these itself; the stage's renderer is not used. Without one (the
        // null stage of the unit tests) they are not run.
        _ if !stage.is_available() || stage.is_null() => unavailable(
            kind,
            "no renderer: the engine scenarios need a GPU".to_owned(),
        ),
        ScenarioKind::AdviceHooks => crate::gate::advice_hooks(config),
        ScenarioKind::KeymapLayers => crate::gate::keymap_layers(config),
        ScenarioKind::PromptAnnotations => crate::gate::prompt_annotations(config),
        ScenarioKind::ProgressModeLine => crate::gate::progress(config),
        ScenarioKind::LargeSyntax => crate::gate::large_syntax(config),
        ScenarioKind::Overlays => crate::gate::overlays(config),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::Sample;

    fn stage() -> RenderStage {
        RenderStage::null(32, 16)
    }

    fn quick() -> Config {
        Config {
            keys: 150,
            warmup: 10,
            frame: (32, 16),
            prefill_lines: 50,
            root: crate::machine::find_root(),
            ..Config::default()
        }
    }

    #[test]
    fn scenario_names_round_trip() {
        for kind in ScenarioKind::ALL {
            assert_eq!(ScenarioKind::parse(kind.name()), Some(kind));
            assert!(!kind.description().is_empty());
        }
        assert_eq!(ScenarioKind::parse("nope"), None);
    }

    #[test]
    fn native_typing_measures_both_buffers() {
        let config = quick();
        let result = run_scenario(ScenarioKind::NativeTyping, &config, &mut stage());
        let cases = result.cases();
        assert_eq!(cases.len(), 2, "{:?}", result.notes);
        assert_eq!(
            (cases[0].name.as_str(), cases[1].name.as_str()),
            ("empty", "prefilled")
        );
        for case in cases {
            assert_eq!(case.total.count, 150);
            assert_eq!(case.dispatch.count, 150);
            assert_eq!(case.buffer_chars.1 - case.buffer_chars.0, 160);
            assert!(case.gc.is_none());
            assert!(case.native_keys.is_none() && case.command_keys.is_none());
            assert!(case.notes.is_empty(), "{:?}", case.notes);
            // The verdict depends on machine speed and load; only its kind is checked here.
            assert!(matches!(
                case.verdict,
                CaseVerdict::Pass | CaseVerdict::Fail
            ));
            let render = case
                .render_cpu
                .as_ref()
                .expect("the test stage always renders");
            assert_eq!(render.count, 150);
            assert!(case.total.max_ns >= render.min_ns);
            assert!(case.scene_build.is_none() && case.readback.is_none());
            assert!(case.gpu_wait.is_none() && case.gpu_done.is_none());
        }
        assert_eq!(cases[0].buffer_chars.0, 0);
        assert!(cases[1].buffer_chars.0 > 1_000);
    }

    #[test]
    fn prefill_puts_point_in_the_middle() {
        let mut session = Session::headless(edom_dist::editor());
        prefill(&mut session, 10).unwrap();
        let text = session.editor.text();
        assert_eq!(text.lines().count(), 10);
        let point = session.editor.point();
        assert_eq!(point, workload::prefill_text(5).chars().count());
        assert!(point > 0 && point < text.chars().count());
    }

    #[test]
    fn lisp_scenarios_are_measured_or_unavailable_with_a_reason() {
        let config = quick();
        for kind in [
            ScenarioKind::LispCommand,
            ScenarioKind::LispInLoopTyping,
            ScenarioKind::FakePeer,
        ] {
            let result = run_scenario(kind, &config, &mut stage());
            match &result.outcome {
                Outcome::Unavailable(why) => assert!(!why.is_empty()),
                Outcome::Measured(cases) => {
                    assert!(!cases.is_empty());
                    for case in cases {
                        assert!(case.total.count > 0);
                        assert!(case.gc.is_some());
                    }
                }
            }
        }
    }

    #[test]
    fn a_missing_root_makes_lisp_scenarios_unavailable() {
        let config = Config {
            root: None,
            ..quick()
        };
        let result = run_scenario(ScenarioKind::LispCommand, &config, &mut stage());
        assert!(matches!(&result.outcome, Outcome::Unavailable(why) if why.contains("EDOM_ROOT")));
    }

    fn sample(dispatch: u64, kind: KeyKind) -> Sample {
        Sample {
            dispatch_ns: dispatch,
            pump_ns: 10,
            render_cpu_ns: 100,
            breakdown: Some(RenderBreakdown::NOT_REPORTED),
            kind,
        }
    }

    // spec: engine/rendering#R56, engine/rendering#R57
    #[test]
    fn the_gpu_wait_enters_the_verdict_and_readback_never_does() {
        // Every keystroke is 1.11 µs to submission, then 20 ms of GPU and 30 ms of readback.
        let mut samples = vec![sample(1_000, KeyKind::Native); 100];
        for (i, s) in samples.iter_mut().enumerate() {
            s.breakdown = Some(RenderBreakdown {
                scene_build_ns: Some(60),
                gpu_submit_ns: Some(30),
                gpu_wait_ns: Some(20_000_000 + i as u64),
                readback_ns: Some(30_000_000),
            });
        }
        let raw = RawRun {
            samples,
            ..RawRun::default()
        };
        let config = Config {
            keys: 100,
            ..Config::default()
        };
        let case = summarize(
            "c",
            "d".into(),
            &raw,
            &config,
            Duration::ZERO,
            (0, 100),
            false,
        );
        // A frame submitted in a microsecond is not drawn for 20 ms: the case fails.
        assert_eq!(case.verdict, CaseVerdict::Fail);
        assert_eq!(case.judged().0, crate::report::GPU_DONE);
        assert_eq!((case.total.p50_ns, case.total.max_ns), (1_110, 1_110));
        assert_eq!(case.render_cpu.as_ref().unwrap().max_ns, 100);
        assert_eq!(case.scene_build.as_ref().unwrap().p50_ns, 60);
        assert_eq!(case.gpu_submit.as_ref().unwrap().p50_ns, 30);
        let wait = case.gpu_wait.as_ref().unwrap();
        assert_eq!(
            (wait.count, wait.min_ns, wait.max_ns),
            (100, 20_000_000, 20_000_099)
        );
        assert_eq!(case.readback.as_ref().unwrap().p99_ns, 30_000_000);
        // Keystroke-to-GPU-done is the headline plus the wait, sample by sample; no readback.
        let done = case.gpu_done.as_ref().unwrap();
        assert_eq!(
            (done.count, done.min_ns, done.max_ns),
            (100, 20_001_110, 20_001_209)
        );
        assert!(case.notes.is_empty(), "{:?}", case.notes);

        // 5 ms on the GPU passes, whatever the readback costs.
        let mut raw = raw;
        for s in &mut raw.samples {
            s.breakdown = Some(RenderBreakdown {
                gpu_wait_ns: Some(5_000_000),
                ..s.breakdown.unwrap()
            });
        }
        let case = summarize(
            "c",
            "d".into(),
            &raw,
            &config,
            Duration::ZERO,
            (0, 100),
            false,
        );
        assert_eq!(case.verdict, CaseVerdict::Pass);

        // The same GPU numbers with a slow path to submission fail.
        for s in &mut raw.samples[..2] {
            s.render_cpu_ns = 8_000_000;
        }
        let case = summarize(
            "c",
            "d".into(),
            &raw,
            &config,
            Duration::ZERO,
            (0, 100),
            false,
        );
        assert_eq!(case.verdict, CaseVerdict::Fail);
    }

    // spec: engine/rendering#R57
    #[test]
    fn summarize_splits_by_key_kind_and_applies_the_target() {
        let mut samples = vec![sample(1_000, KeyKind::Native); 98];
        samples.push(sample(500, KeyKind::Prefix));
        samples.push(sample(9_000_000, KeyKind::Command));
        let raw = RawRun {
            samples,
            counts: Counts {
                background: 1,
                background_completed: 1,
                ..Counts::default()
            },
            gc: vec![
                GcPause {
                    micros: 300,
                    major: false,
                },
                GcPause {
                    micros: 500,
                    major: false,
                },
                GcPause {
                    micros: 7_000,
                    major: true,
                },
            ],
            gc_before: vec![GcPause {
                micros: 40_000,
                major: true,
            }],
            wall: Duration::from_millis(12),
            host_alive: Some(true),
            render_unavailable: None,
        };
        let config = Config {
            keys: 100,
            ..Config::default()
        };
        let case = summarize(
            "c",
            "d".into(),
            &raw,
            &config,
            Duration::ZERO,
            (0, 98),
            true,
        );
        assert_eq!(case.total.count, 100);
        assert_eq!(case.total.p50_ns, 1_110);
        // 100 samples: p99 is the 99th, a native key; the slow command is only the max.
        assert_eq!(case.total.p99_ns, 1_110);
        assert_eq!(case.total.max_ns, 9_000_110);
        assert_eq!(case.verdict, CaseVerdict::Pass);
        assert_eq!(case.native_keys.as_ref().unwrap().count, 98);
        assert_eq!(case.command_keys.as_ref().unwrap().count, 1);
        assert_eq!(case.command_keys.as_ref().unwrap().max_ns, 9_000_110);
        assert_eq!(case.dispatch.max_ns, 9_000_000);
        assert_eq!(case.pump.p50_ns, 10);
        assert_eq!(case.render_cpu.as_ref().unwrap().p50_ns, 100);
        assert!(case.scene_build.is_none() && case.gpu_submit.is_none());
        assert!(case.gpu_wait.is_none() && case.readback.is_none() && case.gpu_done.is_none());
        let gc = case.gc.unwrap();
        assert_eq!((gc.all.count, gc.minor.count, gc.major.count), (3, 2, 1));
        assert_eq!(gc.all.sum_ns, 7_800_000);
        assert_eq!(gc.minor.max_ns, 500_000);
        assert_eq!(gc.major.p50_ns, 7_000_000);
        assert_eq!((gc.before_count, gc.before_total_ns), (1, 40_000_000));
        assert!(case.notes.is_empty(), "{:?}", case.notes);

        // Two slow keys out of 100 put p99 over the target.
        let mut raw = raw;
        raw.samples[0] = sample(8_500_000, KeyKind::Native);
        let case = summarize(
            "c",
            "d".into(),
            &raw,
            &config,
            Duration::ZERO,
            (0, 98),
            true,
        );
        assert_eq!(case.total.p99_ns, 8_500_110);
        assert_eq!(case.verdict, CaseVerdict::Fail);
    }

    // spec: engine/rendering#R57
    #[test]
    fn without_a_render_stage_the_case_is_incomplete_not_passed() {
        let mut samples = vec![sample(1_000, KeyKind::Native); 100];
        // A sample from before the renderer failed: its render time must not be used.
        samples[0].render_cpu_ns = 5_000_000;
        samples[0].breakdown = Some(RenderBreakdown {
            gpu_wait_ns: Some(7_000_000),
            ..RenderBreakdown::NOT_REPORTED
        });
        for s in &mut samples[1..] {
            s.render_cpu_ns = 0;
            s.breakdown = None;
        }
        let mut raw = RawRun {
            samples,
            render_unavailable: Some("the renderer panicked: device lost".into()),
            ..RawRun::default()
        };
        let config = Config {
            keys: 100,
            ..Config::default()
        };
        let case = summarize(
            "c",
            "d".into(),
            &raw,
            &config,
            Duration::ZERO,
            (0, 100),
            false,
        );
        assert_eq!(case.verdict, CaseVerdict::Incomplete);
        assert!(case.render_cpu.is_none());
        assert!(case.gpu_wait.is_none() && case.gpu_done.is_none());
        assert_eq!(
            case.render_unavailable.as_deref(),
            Some("the renderer panicked: device lost")
        );
        assert_eq!((case.total.count, case.total.max_ns), (100, 1_010));
        assert_eq!((case.dispatch.p99_ns, case.pump.p99_ns), (1_000, 10));
        assert!(
            case.notes[0].contains("render stage unavailable (the renderer panicked: device lost)")
        );

        // Dispatch alone over the target is a failure whether or not frames were rendered.
        raw.samples[1].dispatch_ns = 9_000_000;
        raw.samples[2].dispatch_ns = 9_000_000;
        let case = summarize(
            "c",
            "d".into(),
            &raw,
            &config,
            Duration::ZERO,
            (0, 100),
            false,
        );
        assert_eq!(case.verdict, CaseVerdict::Fail);
    }

    #[test]
    fn a_reported_breakdown_is_summarised() {
        let mut samples = vec![sample(1_000, KeyKind::Native); 10];
        for (i, s) in samples.iter_mut().enumerate() {
            s.breakdown = Some(RenderBreakdown {
                scene_build_ns: Some(10 + i as u64),
                gpu_submit_ns: Some(50),
                gpu_wait_ns: None,
                readback_ns: None,
            });
        }
        let raw = RawRun {
            samples,
            ..RawRun::default()
        };
        let config = Config {
            keys: 10,
            ..Config::default()
        };
        let case = summarize(
            "c",
            "d".into(),
            &raw,
            &config,
            Duration::ZERO,
            (0, 10),
            false,
        );
        let scene = case.scene_build.unwrap();
        assert_eq!((scene.count, scene.min_ns, scene.max_ns), (10, 10, 19));
        assert_eq!(case.gpu_submit.unwrap().p50_ns, 50);
        assert!(case.gpu_wait.is_none() && case.readback.is_none() && case.gpu_done.is_none());
    }

    #[test]
    fn summarize_reports_problems_in_notes() {
        let raw = RawRun {
            samples: vec![sample(1, KeyKind::Native); 3],
            counts: Counts {
                failed: 2,
                background_unfinished: 1,
                skipped: 4,
                first_error: Some("upcase-word-at-point: no-lisp: nope".into()),
                ..Counts::default()
            },
            host_alive: Some(false),
            ..RawRun::default()
        };
        let config = Config {
            keys: 5,
            ..Config::default()
        };
        let case = summarize(
            "c",
            "d".into(),
            &raw,
            &config,
            Duration::ZERO,
            (0, 3),
            false,
        );
        let notes = case.notes.join("\n");
        for needle in [
            "3 keystrokes measured instead of 5",
            "first error: upcase-word-at-point: no-lisp: nope",
            "1 background invokes had not finished",
            "4 command invocations were skipped",
            "connection was closed",
        ] {
            assert!(notes.contains(needle), "missing {needle:?} in {notes}");
        }
        assert!(case.gc.is_none());
    }

    // spec: engine/rendering#R57
    #[test]
    fn an_empty_run_fails_the_verdict() {
        let config = Config::default();
        let case = summarize(
            "c",
            "d".into(),
            &RawRun::default(),
            &config,
            Duration::ZERO,
            (0, 0),
            false,
        );
        assert_eq!(case.verdict, CaseVerdict::Fail);
        assert!(case.total.is_empty());
    }
}
