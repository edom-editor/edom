//! The measurement loop: one keystroke through `Session::key`, `Session::pump` and the CPU part
//! of the render stage (scene build and GPU submission), timed with four clock readings. That
//! is keystroke-to-submit, the headline. After the last of those readings, and before the next
//! keystroke, the loop waits for the GPU to finish the frame and reads it back; both are timed
//! and reported, and neither is in the headline.
//!
//! The loop drives a [`Pipeline`]: a [`Session`] with the bench's [`RenderStage`] (the
//! first scenarios), or the engine the window uses ([`crate::gate`]'s scenarios).

use std::time::{Duration, Instant};

use edom_core::{InvokeId, KeyChord, KeyOutcome, WireError};
use edom_lisp_host::{GcPause, InvokeOutcome, Session, SessionOutcome};

use crate::render_stage::{RenderBreakdown, RenderStage};
use crate::workload::{KeyKind, Step};

/// One measured keystroke.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sample {
    pub dispatch_ns: u64,
    pub pump_ns: u64,
    /// The CPU part of the frame, by the loop's own clock: building the scene and submitting
    /// its GPU work, up to the moment the frame is in the GPU's hands. Zero when the frame was
    /// not rendered.
    pub render_cpu_ns: u64,
    /// The renderer's account of the frame, including the GPU wait and the readback that
    /// follow the timed region. `None` when the frame was not rendered.
    pub breakdown: Option<RenderBreakdown>,
    pub kind: KeyKind,
}

impl Sample {
    /// Keystroke-to-submit, the headline: dispatch + pump + render CPU.
    pub fn total_ns(&self) -> u64 {
        self.dispatch_ns + self.pump_ns + self.render_cpu_ns
    }

    /// Keystroke-to-GPU-done: the headline plus the wait for the GPU to finish the frame. No
    /// readback. `None` when the frame was not rendered or the wait was not timed.
    pub fn gpu_done_ns(&self) -> Option<u64> {
        let wait = self.breakdown?.gpu_wait_ns?;
        Some(self.total_ns() + wait)
    }
}

/// What to do with a command invocation when an earlier one is still running in the background.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InFlight {
    /// Send it anyway.
    Allow,
    /// Wait (untimed) for the background command to finish first, so at most one is in flight.
    Wait,
    /// Drop this invocation's keystrokes and keep typing.
    Skip,
}

#[derive(Debug, Clone, Copy)]
pub struct RunOptions {
    /// Leading steps that run through the same loop but are not recorded.
    pub warmup: usize,
    /// Sleep between keystrokes, outside the timed region.
    pub pace: Duration,
    pub in_flight: InFlight,
    /// Longest untimed wait for background commands to finish.
    pub drain_timeout: Duration,
}

/// What happened to the measured keystrokes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Counts {
    /// Invokes that returned `done (ok)` within the budget.
    pub done: u64,
    /// Invokes that failed within the budget (`done (error ...)` or could not be sent).
    pub failed: u64,
    /// Invokes that overran the budget and continued in the background.
    pub background: u64,
    /// Background invokes that later completed without error.
    pub background_completed: u64,
    /// Background invokes that later completed with an error.
    pub background_failed: u64,
    /// Background invokes still running when the drain timeout expired.
    pub background_unfinished: u64,
    /// Command invocations dropped by [`InFlight::Skip`].
    pub skipped: u64,
    /// Native commands that returned an error.
    pub native_failed: u64,
    /// Key sequences bound to nothing.
    pub unbound: u64,
    /// The first error seen, for the report.
    pub first_error: Option<String>,
}

impl Counts {
    pub fn invokes(&self) -> u64 {
        self.done + self.failed + self.background
    }

    fn note_error(&mut self, error: impl FnOnce() -> String) {
        if self.first_error.is_none() {
            self.first_error = Some(error());
        }
    }

    fn key(&mut self, outcome: &SessionOutcome) {
        match outcome {
            SessionOutcome::Lisp { command, outcome } => match outcome {
                InvokeOutcome::Done => self.done += 1,
                InvokeOutcome::Failed(error) => {
                    self.failed += 1;
                    self.note_error(|| format!("{command}: {error}"));
                }
                InvokeOutcome::Background(_) => self.background += 1,
                // The bench's commands do not prompt; one that does waits like one that
                // runs on.
                InvokeOutcome::Prompting(_) => self.background += 1,
            },
            SessionOutcome::Core(KeyOutcome::Failed { command, error }) => {
                self.native_failed += 1;
                self.note_error(|| format!("{command}: {error}"));
            }
            SessionOutcome::Core(KeyOutcome::Unbound(keys)) => {
                self.unbound += 1;
                self.note_error(|| format!("{keys} is unbound"));
            }
            SessionOutcome::Core(_) => {}
        }
    }

    fn completions(&mut self, completed: &[(InvokeId, Result<(), WireError>)]) {
        for (id, result) in completed {
            match result {
                Ok(()) => self.background_completed += 1,
                Err(error) => {
                    self.background_failed += 1;
                    self.note_error(|| format!("background invoke {id}: {error}"));
                }
            }
        }
    }
}

/// The raw result of one run.
#[derive(Debug, Clone, Default)]
pub struct RawRun {
    pub samples: Vec<Sample>,
    pub counts: Counts,
    /// GC pauses the runtime reported while measured keystrokes ran.
    pub gc: Vec<GcPause>,
    /// GC pauses reported before measurement started (runtime start-up and warm-up).
    pub gc_before: Vec<GcPause>,
    /// Wall-clock time of the measured part, including pacing and untimed waits.
    pub wall: Duration,
    /// Whether the Lisp connection was still open at the end. `None` without a host.
    pub host_alive: Option<bool>,
    /// Why frames were not rendered, if the render stage was or became unavailable.
    pub render_unavailable: Option<String>,
}

/// What the loop drives: a key, a pump and a frame, and the session behind them.
pub trait Pipeline {
    fn session(&mut self) -> &mut Session;
    /// Feed one chord (timed: dispatch).
    fn key(&mut self, chord: KeyChord) -> SessionOutcome;
    /// Serve what has arrived (timed: pump). The background invocations that completed, as
    /// far as the pipeline can tell.
    fn pump(&mut self) -> Vec<(InvokeId, Result<(), WireError>)>;
    /// Build the frame and submit its GPU work (timed: render CPU). `None` when no frame was
    /// rendered.
    fn submit(&mut self) -> Option<RenderBreakdown>;
    /// Complete the submitted frame, outside the headline.
    fn finish(&mut self, submitted: RenderBreakdown) -> Option<RenderBreakdown>;
    /// Why frames are not rendered, if they are not.
    fn unavailable_reason(&self) -> Option<String>;
}

/// The first scenarios' pipeline: `Session::key`, `Session::pump` and the render stage.
pub struct SessionStage<'a> {
    pub session: &'a mut Session,
    pub stage: &'a mut RenderStage,
}

impl Pipeline for SessionStage<'_> {
    fn session(&mut self) -> &mut Session {
        self.session
    }
    #[inline]
    fn key(&mut self, chord: KeyChord) -> SessionOutcome {
        self.session.key(chord)
    }
    #[inline]
    fn pump(&mut self) -> Vec<(InvokeId, Result<(), WireError>)> {
        self.session.pump()
    }
    #[inline]
    fn submit(&mut self) -> Option<RenderBreakdown> {
        self.stage.submit(&self.session.editor)
    }
    fn finish(&mut self, submitted: RenderBreakdown) -> Option<RenderBreakdown> {
        self.stage.finish(submitted)
    }
    fn unavailable_reason(&self) -> Option<String> {
        self.stage.unavailable_reason().map(str::to_owned)
    }
}

fn in_flight(session: &mut Session) -> usize {
    session.host().map_or(0, |host| host.background().len())
}

fn drain_gc(session: &mut Session) -> Vec<GcPause> {
    session
        .host()
        .map_or_else(Vec::new, |host| host.drain_gc_pauses())
}

/// Pump until no command is running in the background or `timeout` passes. Not timed.
fn wait_idle(pipe: &mut impl Pipeline, timeout: Duration, mut counts: Option<&mut Counts>) {
    let deadline = Instant::now() + timeout;
    loop {
        let completed = pipe.pump();
        if let Some(counts) = counts.as_deref_mut() {
            counts.completions(&completed);
        }
        if in_flight(pipe.session()) == 0 || Instant::now() >= deadline {
            return;
        }
        std::thread::sleep(Duration::from_micros(200));
    }
}

/// Drive `steps` through the pipeline and record a [`Sample`] for each one after the warm-up.
///
/// The renderer inside `stage` was built and warmed up before this is called. Between the first
/// and the last clock reading of a keystroke the loop runs only the pipeline: no allocation of
/// its own, no I/O, no bookkeeping. The outcome values the pipeline returns are
/// inspected and dropped after the last reading, and samples go into a vector allocated up front.
///
/// The last reading is taken when the frame's GPU work has been submitted. The loop then
/// completes the frame (GPU wait, readback) before it does anything else, so every keystroke's
/// frame is really drawn and no submitted work is left queued on the GPU when the next
/// keystroke starts.
pub fn run(
    session: &mut Session,
    stage: &mut RenderStage,
    steps: &[Step],
    options: &RunOptions,
) -> RawRun {
    run_pipeline(&mut SessionStage { session, stage }, steps, options)
}

/// [`run`] over any [`Pipeline`].
pub fn run_pipeline(pipe: &mut impl Pipeline, steps: &[Step], options: &RunOptions) -> RawRun {
    let warmup = options.warmup.min(steps.len());
    let mut samples: Vec<Sample> = Vec::with_capacity(steps.len() - warmup);
    let mut counts = Counts::default();
    let mut gc_before = Vec::new();
    let mut measured_from = Instant::now();
    let mut skipping: Option<u32> = None;
    let mut last_group: Option<u32> = None;

    for (index, step) in steps.iter().enumerate() {
        let measured = index >= warmup;
        if index == warmup {
            // Start the measured part with nothing in flight and an empty GC record.
            wait_idle(pipe, options.drain_timeout, None);
            gc_before = drain_gc(pipe.session());
            measured_from = Instant::now();
        }
        if step.group.is_some() && step.group != last_group {
            // First chord of a command invocation.
            skipping = None;
            if options.in_flight != InFlight::Allow && in_flight(pipe.session()) > 0 {
                match options.in_flight {
                    InFlight::Wait => {
                        let counts = measured.then_some(&mut counts);
                        wait_idle(pipe, options.drain_timeout, counts);
                    }
                    InFlight::Skip => {
                        skipping = step.group;
                        if measured {
                            counts.skipped += 1;
                        }
                    }
                    InFlight::Allow => {}
                }
            }
        }
        last_group = step.group;
        if step.group.is_some() && step.group == skipping {
            continue;
        }

        let start = Instant::now();
        let outcome = pipe.key(step.chord);
        let after_key = Instant::now();
        let completed = pipe.pump();
        let after_pump = Instant::now();
        let submitted = pipe.submit();
        let end = Instant::now();

        // Outside the headline: let the GPU finish this frame and read it back. A frame that
        // could not be completed counts as not rendered.
        let breakdown = submitted.and_then(|submitted| pipe.finish(submitted));

        if measured {
            samples.push(Sample {
                dispatch_ns: (after_key - start).as_nanos() as u64,
                pump_ns: (after_pump - after_key).as_nanos() as u64,
                render_cpu_ns: match breakdown {
                    Some(_) => (end - after_pump).as_nanos() as u64,
                    None => 0,
                },
                breakdown,
                kind: step.kind,
            });
            counts.key(&outcome);
            counts.completions(&completed);
        }
        drop(outcome);
        drop(completed);
        if !options.pace.is_zero() {
            std::thread::sleep(options.pace);
        }
    }

    let wall = measured_from.elapsed();
    wait_idle(pipe, options.drain_timeout, Some(&mut counts));
    counts.background_unfinished = in_flight(pipe.session()) as u64;
    let gc = drain_gc(pipe.session());
    let host_alive = pipe.session().host().map(|host| host.is_alive());
    RawRun {
        samples,
        counts,
        gc,
        gc_before,
        wall,
        host_alive,
        render_unavailable: pipe.unavailable_reason(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workload;
    use edom_core::KeySeq;

    fn options(warmup: usize) -> RunOptions {
        RunOptions {
            warmup,
            pace: Duration::ZERO,
            in_flight: InFlight::Wait,
            drain_timeout: Duration::from_millis(50),
        }
    }

    #[test]
    fn records_one_sample_per_measured_key_and_types_the_text() {
        let mut session = Session::headless(edom_dist::editor());
        let steps = workload::typing(120);
        let run = run(
            &mut session,
            &mut RenderStage::null(16, 8),
            &steps,
            &options(20),
        );
        assert_eq!(run.samples.len(), 100);
        assert_eq!(session.editor.text().chars().count(), 120);
        assert_eq!(run.counts, Counts::default());
        assert!(run.gc.is_empty() && run.gc_before.is_empty());
        assert_eq!(run.host_alive, None);
        assert_eq!(run.render_unavailable, None);
        for sample in &run.samples {
            assert_eq!(sample.kind, KeyKind::Native);
            assert_eq!(sample.breakdown, Some(RenderBreakdown::NOT_REPORTED));
            assert_eq!(
                sample.total_ns(),
                sample.dispatch_ns + sample.pump_ns + sample.render_cpu_ns
            );
            // The null stage times no GPU wait, so there is no GPU-done total to report.
            assert_eq!(sample.gpu_done_ns(), None);
        }
    }

    // spec: engine/rendering#R56
    #[test]
    fn the_headline_excludes_gpu_wait_and_readback() {
        let sample = Sample {
            dispatch_ns: 1_000,
            pump_ns: 10,
            render_cpu_ns: 200,
            breakdown: Some(RenderBreakdown {
                scene_build_ns: Some(120),
                gpu_submit_ns: Some(70),
                gpu_wait_ns: Some(5_000_000),
                readback_ns: Some(3_000_000),
            }),
            kind: KeyKind::Native,
        };
        assert_eq!(sample.total_ns(), 1_210);
        assert_eq!(sample.gpu_done_ns(), Some(5_001_210));
        let unrendered = Sample {
            render_cpu_ns: 0,
            breakdown: None,
            ..sample
        };
        assert_eq!(unrendered.total_ns(), 1_010);
        assert_eq!(unrendered.gpu_done_ns(), None);
    }

    // spec: engine/rendering#R56
    #[test]
    fn a_real_frame_is_submitted_and_completed_for_every_keystroke() {
        let mut stage = RenderStage::new(64, 48);
        if let Some(reason) = stage.unavailable_reason() {
            eprintln!(
                "SKIPPED a_real_frame_is_submitted_and_completed_for_every_keystroke: {reason}"
            );
            return;
        }
        let mut session = Session::headless(edom_dist::editor());
        let steps = workload::typing(30);
        let run = run(&mut session, &mut stage, &steps, &options(5));
        assert_eq!(run.render_unavailable, None);
        assert_eq!(run.samples.len(), 25);
        for sample in &run.samples {
            let parts = sample.breakdown.expect("rendered");
            let scene = parts.scene_build_ns.expect("scene build");
            let submit = parts.gpu_submit_ns.expect("GPU submission");
            let wait = parts.gpu_wait_ns.expect("GPU wait");
            assert!(parts.readback_ns.is_some_and(|ns| ns > 0));
            // The timed stage contains the renderer's two CPU parts and nothing after them.
            assert!(sample.render_cpu_ns >= scene + submit);
            assert_eq!(
                sample.total_ns(),
                sample.dispatch_ns + sample.pump_ns + sample.render_cpu_ns
            );
            assert_eq!(sample.gpu_done_ns(), Some(sample.total_ns() + wait));
        }
    }

    #[test]
    fn without_a_renderer_dispatch_and_pump_are_still_measured() {
        let mut session = Session::headless(edom_dist::editor());
        let mut stage = RenderStage::unavailable("no GPU adapter");
        let steps = workload::typing(40);
        let run = run(&mut session, &mut stage, &steps, &options(10));
        assert_eq!(run.samples.len(), 30);
        assert_eq!(session.editor.text().chars().count(), 40);
        assert_eq!(run.render_unavailable.as_deref(), Some("no GPU adapter"));
        for sample in &run.samples {
            assert_eq!((sample.render_cpu_ns, sample.breakdown), (0, None));
            assert_eq!(sample.total_ns(), sample.dispatch_ns + sample.pump_ns);
        }
    }

    #[test]
    fn warmup_longer_than_the_workload_measures_nothing() {
        let mut session = Session::headless(edom_dist::editor());
        let steps = workload::typing(5);
        let run = run(
            &mut session,
            &mut RenderStage::null(16, 8),
            &steps,
            &options(50),
        );
        assert!(run.samples.is_empty());
        assert_eq!(session.editor.text().chars().count(), 5);
    }

    #[test]
    fn failures_are_counted_not_hidden() {
        // Without a Lisp host, `C-c u` is unbound: the run must say so.
        let mut session = Session::headless(edom_dist::editor());
        let seq: KeySeq = "C-c u".parse().unwrap();
        let steps = workload::with_commands(200, &[seq], 10);
        let commands = steps.iter().filter(|s| s.kind == KeyKind::Command).count() as u64;
        assert!(commands > 0);
        let run = run(
            &mut session,
            &mut RenderStage::null(16, 8),
            &steps,
            &options(0),
        );
        assert_eq!(run.samples.len(), 200);
        // The facade reports the lone `C-c` as unbound and then self-inserts `u`.
        assert_eq!(run.counts.unbound, commands);
        assert!(run.counts.first_error.as_deref().unwrap().contains("C-c"));
        assert_eq!(run.counts.invokes(), 0);
    }

    #[test]
    fn a_remote_command_without_a_host_counts_as_a_failed_invoke() {
        use edom_core::{CommandSpec, Effect, Handler, GLOBAL_LAYER};
        let mut session = Session::headless(edom_dist::editor());
        session.editor.define_command_with(
            CommandSpec {
                name: "upcase-word-at-point".into(),
                effect: Effect::Reversible,
                doc: String::new(),
                source: edom_core::here!(),
            },
            Handler::Remote,
        );
        session
            .editor
            .bind_key_str(GLOBAL_LAYER, "C-c u", "upcase-word-at-point")
            .unwrap();
        let seq: KeySeq = "C-c u".parse().unwrap();
        let steps = workload::with_commands(100, &[seq], 10);
        let commands = steps.iter().filter(|s| s.kind == KeyKind::Command).count() as u64;
        let run = run(
            &mut session,
            &mut RenderStage::null(16, 8),
            &steps,
            &options(0),
        );
        assert_eq!(run.counts.failed, commands);
        assert_eq!(run.counts.unbound, 0);
        assert!(run
            .counts
            .first_error
            .as_deref()
            .unwrap()
            .starts_with("upcase-word-at-point: no-lisp"));
    }
}
