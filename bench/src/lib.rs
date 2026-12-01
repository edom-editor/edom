//! Latency and GC-pause bench (MTS criterion 7).
//!
//! Drives synthetic keystrokes through the real pipeline in one process, with no window:
//! `Session::key` -> `Session::pump` -> `Renderer::submit_offscreen` (scene build and GPU
//! submission), and reports the distribution of the time that takes per keystroke. That is
//! **keystroke-to-submit**: the CPU work the thread handling input does before the frame is in
//! the GPU's hands.
//!
//! After each submission the bench waits for the GPU to finish the frame and reads it back.
//! **Keystroke-to-GPU-done**, keystroke-to-submit plus that wait, is the number the verdict
//! uses (F-11); the readback is a bench artefact in no total. Not measured at all: delivery of
//! the key by the OS, compositing and scan-out. The shell's `--bench-keys` mode measures the
//! windowed path. See docs/design/decisions/bench.md, F-10 and F-11.
//!
//! - [`runner`] is the measurement loop.
//! - [`render_stage`] owns the renderer: built once, warmed up, and allowed to be unavailable.
//! - [`workload`] builds the keystrokes, [`scenarios`] sets up sessions and summarises runs.
//! - [`fake_peer`] is a stand-in Lisp runtime for measuring the protocol on its own.
//! - [`gate`] holds the scenarios over the paths added since (decision 0115), driven
//!   through the engine the window uses.
//! - [`stats`] defines the percentiles and the histogram.
//! - [`report`] renders text, Markdown and JSON; [`machine`] describes the machine and build.

pub mod cli;
pub mod fake_peer;
pub mod gate;
pub mod json;
pub mod machine;
pub mod render_stage;
pub mod report;
pub mod runner;
pub mod scenarios;
pub mod stats;
pub mod workload;

use edom_lisp_host::HostConfig;

use cli::Options;
use machine::Machine;
use render_stage::RenderStage;
use report::Report;

/// Run the selected scenarios and collect the report. `progress` gets one line per step.
pub fn run(options: &Options, progress: &mut dyn FnMut(&str)) -> Report {
    let mut config = options.config.clone();
    if config.root.is_none() {
        config.root = machine::find_root();
    }
    let mut machine = Machine::probe(config.root.as_deref());

    // One renderer for the whole run, built and warmed up before anything is timed.
    progress("setting up the renderer");
    let mut stage = RenderStage::new(config.frame.0, config.frame.1);
    if let Some(why) = stage.unavailable_reason() {
        progress(&format!(
            "render stage unavailable, timing dispatch and pump only: {why}"
        ));
    }

    let mut scenarios = Vec::with_capacity(options.scenarios.len());
    for kind in &options.scenarios {
        progress(&format!("running {}", kind.name()));
        let result = scenarios::run_scenario(*kind, &config, &mut stage);
        if let scenarios::Outcome::Unavailable(why) = &result.outcome {
            progress(&format!("{} is unavailable: {why}", kind.name()));
        }
        scenarios.push(result);
    }
    let lisp_ran = scenarios
        .iter()
        .any(|s| s.kind.needs_lisp() && s.is_measured());
    if let (true, Some(root)) = (lisp_ran, &config.root) {
        machine.racket = machine::racket_version(&HostConfig::new(root).racket);
    }
    Report {
        machine,
        renderer: stage.info(),
        config,
        quick: options.quick,
        scenarios,
    }
}
