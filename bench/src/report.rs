//! The report: plain text, a Markdown section for docs/design/measurements.md, or one JSON object.

use std::fmt::{self, Write};
use std::time::Duration;

use crate::json::Json;
use crate::machine::Machine;
use crate::render_stage::{RendererInfo, RENDER_LABEL};
use crate::scenarios::{
    CaseResult, CaseVerdict, Config, GcSummary, Outcome, ScenarioKind, ScenarioResult,
};
use crate::stats::{Histogram, Stats};

#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub machine: Machine,
    /// The render stage as it was at the end of the run.
    pub renderer: RendererInfo,
    pub config: Config,
    pub quick: bool,
    pub scenarios: Vec<ScenarioResult>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    Fail,
    /// No case is over the target, but some were measured without a render stage.
    Incomplete,
    /// Nothing was measured.
    NoData,
}

impl Verdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Verdict::Pass => "PASS",
            Verdict::Fail => "FAIL",
            Verdict::Incomplete => "INCOMPLETE",
            Verdict::NoData => "NO DATA",
        }
    }
}

/// The run as a whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Overall {
    pub verdict: Verdict,
    pub measured_cases: usize,
    /// `scenario/case` of every case at or over the target.
    pub failed_cases: Vec<String>,
    /// `scenario/case` of every case under the target that rendered no frames.
    pub incomplete_cases: Vec<String>,
    /// Whether a scenario with the real Lisp runtime was measured.
    pub lisp_in_loop: bool,
    /// Names of the selected scenarios that could not run.
    pub unavailable: Vec<&'static str>,
}

/// Microseconds with one decimal.
fn us(ns: u64) -> String {
    format!("{:.1}", ns as f64 / 1_000.0)
}

fn us_f(ns: f64) -> String {
    format!("{:.1}", ns / 1_000.0)
}

/// Milliseconds with up to three decimals and no trailing zeros: `8`, `2.5`, `0.2`.
fn ms(duration: Duration) -> String {
    let text = format!("{:.3}", duration.as_secs_f64() * 1_000.0);
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// A histogram bound: `500 ns`, `20 µs`, `5 ms`, `1 s`.
fn bound(ns: u64) -> String {
    match ns {
        0 => "0".to_owned(),
        n if n < 1_000 => format!("{n} ns"),
        n if n < 1_000_000 => format!("{} µs", n / 1_000),
        n if n < 1_000_000_000 => format!("{} ms", n / 1_000_000),
        n => format!("{} s", n / 1_000_000_000),
    }
}

fn verdict_word(case: &CaseResult) -> &'static str {
    case.verdict.as_str()
}

/// The CPU total: everything the thread handling input does for a keystroke, up to the
/// frame's submission. The verdict uses it only when the GPU wait was not timed.
pub const HEADLINE: &str = "keystroke-to-submit";
/// The total the verdict uses: [`HEADLINE`] plus the wait for the GPU to finish the frame.
pub const GPU_DONE: &str = "keystroke-to-GPU-done";

/// The two parts of the timed render stage: label and samples, `None` when the renderer does
/// not report that part.
fn render_parts(case: &CaseResult) -> [(&'static str, &Option<Stats>); 2] {
    [
        ("scene build", &case.scene_build),
        ("GPU submission", &case.gpu_submit),
    ]
}

/// What is measured after the frame's submission: label and samples, `None` when it was not
/// measured. The GPU wait is in the judged total; readback in none.
fn outside_verdict(case: &CaseResult) -> [(&'static str, &Option<Stats>); 3] {
    [
        ("GPU wait after submission", &case.gpu_wait),
        ("readback (bench artefact)", &case.readback),
        ("keystroke-to-GPU-done (submit + GPU wait)", &case.gpu_done),
    ]
}

/// Escape text for a Markdown table cell.
fn cell(text: &str) -> String {
    text.replace('|', "\\|").replace(['\n', '\r'], " ")
}

impl Report {
    pub fn overall(&self) -> Overall {
        let mut measured_cases = 0;
        let mut failed_cases = Vec::new();
        let mut incomplete_cases = Vec::new();
        for scenario in &self.scenarios {
            for case in scenario.cases() {
                measured_cases += 1;
                let id = format!("{}/{}", scenario.kind.name(), case.name);
                match case.verdict {
                    CaseVerdict::Pass => {}
                    CaseVerdict::Fail => failed_cases.push(id),
                    CaseVerdict::Incomplete => incomplete_cases.push(id),
                }
            }
        }
        let verdict = if measured_cases == 0 {
            Verdict::NoData
        } else if !failed_cases.is_empty() {
            Verdict::Fail
        } else if !incomplete_cases.is_empty() {
            Verdict::Incomplete
        } else {
            Verdict::Pass
        };
        Overall {
            verdict,
            measured_cases,
            failed_cases,
            incomplete_cases,
            lisp_in_loop: self
                .scenarios
                .iter()
                .any(|s| s.kind.needs_lisp() && s.is_measured()),
            unavailable: self
                .scenarios
                .iter()
                .filter(|s| !s.is_measured())
                .map(|s| s.kind.name())
                .collect(),
        }
    }

    /// The name of the total the verdict judged: keystroke-to-GPU-done when any measured
    /// case timed the GPU wait, keystroke-to-submit otherwise.
    pub fn judged_name(&self) -> &'static str {
        let waited = self
            .scenarios
            .iter()
            .flat_map(|s| s.cases())
            .any(|case| case.gpu_done.is_some());
        if waited {
            GPU_DONE
        } else {
            HEADLINE
        }
    }

    fn target_text(&self) -> String {
        format!("p99 < {} ms", ms(self.config.target))
    }

    /// One sentence for the verdict and one for whether Lisp was in the loop.
    pub fn overall_lines(&self) -> (String, String) {
        let overall = self.overall();
        let target = self.target_text();
        let judged = self.judged_name();
        let first = match overall.verdict {
            Verdict::Pass => format!(
                "PASS: {judged} {target} in all {} measured cases",
                overall.measured_cases
            ),
            Verdict::Fail => format!(
                "FAIL: {judged} {target} missed in {} of {} measured cases ({})",
                overall.failed_cases.len(),
                overall.measured_cases,
                overall.failed_cases.join(", ")
            ),
            Verdict::Incomplete => format!(
                "INCOMPLETE: no frames were rendered in {} of {} measured cases ({}); dispatch + pump meet {target} there, but {HEADLINE} was not measured",
                overall.incomplete_cases.len(),
                overall.measured_cases,
                overall.incomplete_cases.join(", ")
            ),
            Verdict::NoData => "NO DATA: nothing was measured".to_owned(),
        };
        let second = if overall.lisp_in_loop {
            if overall.unavailable.is_empty() {
                "Lisp was in the loop.".to_owned()
            } else {
                format!(
                    "Lisp was in the loop. Unavailable: {}.",
                    overall.unavailable.join(", ")
                )
            }
        } else {
            let why = if overall.unavailable.is_empty() {
                "no scenario with the real Lisp runtime was selected".to_owned()
            } else {
                format!("unavailable: {}", overall.unavailable.join(", "))
            };
            format!(
                "Lisp was NOT in the loop ({why}), so this run does not demonstrate MTS criterion 7."
            )
        };
        (first, second)
    }

    /// Reasons not to trust the numbers of this run.
    pub fn warnings(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        if self.machine.profile != "release" {
            warnings.push(
                "WARNING: DEBUG BUILD. These numbers are not valid measurements. Run with `cargo run --release -p edom-bench`.".to_owned(),
            );
        }
        if self.machine.is_busy() {
            warnings.push(format!(
                "WARNING: MACHINE BUSY. The load average was {} on {} cores when the run started; other work competed for the CPU, so the tail percentiles are inflated. Re-run on an idle machine before recording.",
                self.machine.load(),
                self.machine.logical_cores.unwrap_or(0)
            ));
        }
        warnings
    }

    /// What the numbers mean and what they leave out.
    pub fn notes(&self) -> Vec<String> {
        let (w, h) = self.config.frame;
        vec![
            format!(
                "The verdict uses {GPU_DONE}: the time from just before `Session::key(chord)` to the GPU having finished the frame. {HEADLINE} is its CPU part, up to just after the frame's GPU work has been submitted: the work the thread handling input does for a keystroke. There is one sample per key chord, prefix chords such as `C-c` included, and every keystroke builds and submits a full {w}x{h} frame."
            ),
            format!(
                "{HEADLINE} = dispatch + pump + render CPU. dispatch is `Session::key`: keymap lookup and the command, and for a Lisp-bound key the `invoke` with its round trips, up to the invoke budget. pump is `Session::pump`: serving Lisp messages that had already arrived, including those of background commands. render CPU is \"{RENDER_LABEL}\": parley text layout and vello scene encoding (scene build), then vello resolving the scene and submitting its GPU work to an offscreen target (GPU submission), by the bench's own clock."
            ),
            format!(
                "Excluded from {GPU_DONE}: delivery of the key event by the OS and window system; handing the frame to the window system, compositing and scan-out. So it is a lower bound on keystroke-to-pixel, not keystroke-to-pixel. The shell's `--bench-keys` mode measures the windowed path: key received to frame handed to the window system, and to the GPU having finished."
            ),
            "Measured after the submission: \"GPU wait after submission\" is how long the bench then blocked until the GPU had finished the frame. The input loop does not block on it, but the frame is not on screen before it ends. \"readback\" is copying the finished frame into memory; it is a bench artefact, the windowed path presents the frame and never reads it back, and it is in no total.".to_owned(),
            format!(
                "{GPU_DONE} = {HEADLINE} + GPU wait, per keystroke, with no readback: the time until the frame's pixels exist on the GPU. The verdict uses it; only a case whose GPU wait was not timed is judged by {HEADLINE}."
            ),
            "Every keystroke's frame is completed (GPU wait, then readback) before the next keystroke starts, so frames are really drawn and each submission meets an idle GPU. A real window can submit a frame while the previous one is still on the GPU; that is not modelled.".to_owned(),
            format!(
                "The renderer is built once per run and draws {} frames before any case starts ({} ms in this run); none of that is in a sample. If it cannot be built, fails or panics, the render stage is reported as unavailable, {HEADLINE} is dispatch + pump only, and the case is INCOMPLETE rather than PASS.",
                self.renderer.warmup_frames,
                ms(self.renderer.construction)
            ),
            format!(
                "Percentiles are exact nearest-rank values over the measured samples: the sample at rank ceil(p/100 * n) of the sorted samples. The first {} keystrokes of each case are warm-up and are not recorded.",
                self.config.warmup
            ),
            format!(
                "A case passes when the p99 of its {GPU_DONE} is below {} ms. Keys that run Lisp commands count like any other keystroke; they are also reported separately (\"native keys\" and \"command keys\" are {HEADLINE} of those keys).",
                ms(self.config.target)
            ),
            format!(
                "A Lisp command that has not finished after the invoke budget ({} ms) continues in the background while typing goes on. \"In budget\" and \"background\" count how the invokes of measured keystrokes ended.",
                ms(self.config.budget)
            ),
            "GC pauses are the ones the Lisp runtime reported with `gc-pause` while measured keystrokes ran. Pauses during runtime start-up and warm-up are counted separately and are not in the distribution.".to_owned(),
            if self.config.pace.is_zero() {
                "Keystrokes are sent back to back unless a scenario states its pacing. Sleeps between keystrokes are never inside the timed region.".to_owned()
            } else {
                format!(
                    "Keystrokes are paced at least {:?} apart. Sleeps between keystrokes are never inside the timed region.",
                    self.config.pace
                )
            },
            format!(
                "The headline region of each keystroke takes four `Instant::now()` readings of about {} ns each; that cost is inside the reported numbers.",
                self.machine.clock_ns
            ),
        ]
    }

    fn machine_rows(&self) -> Vec<(&'static str, String)> {
        let m = &self.machine;
        let c = &self.config;
        vec![
            ("Date (UTC)", m.utc.clone()),
            ("Commit", m.commit_label()),
            ("OS", format!("{} ({})", m.os, m.arch)),
            ("CPU", m.cpu.clone()),
            ("Cores", m.cores()),
            ("Memory", m.memory()),
            ("Load average", m.load()),
            ("rustc", m.rustc.clone()),
            ("Build", m.build()),
            (
                "Racket",
                m.racket
                    .clone()
                    .unwrap_or_else(|| "runtime not started".to_owned()),
            ),
            ("Frame", format!("{}x{} pixels", c.frame.0, c.frame.1)),
            (
                "Renderer",
                match &self.renderer.unavailable {
                    Some(why) => format!("unavailable: {why}"),
                    None => format!(
                        "built once, {} warm-up frames, {} ms (not in any sample)",
                        self.renderer.warmup_frames,
                        ms(self.renderer.construction)
                    ),
                },
            ),
            (
                "Keys",
                format!(
                    "{} measured per case after {} warm-up{}",
                    c.keys,
                    c.warmup,
                    if self.quick { " (--quick)" } else { "" }
                ),
            ),
            ("Target", self.target_text()),
            ("Invoke budget", format!("{} ms", ms(c.budget))),
            (
                "Clock",
                format!("Instant::now, about {} ns per reading", m.clock_ns),
            ),
        ]
    }

    // ----- text --------------------------------------------------------------------------------

    pub fn render_text(&self) -> String {
        let mut out = String::new();
        self.write_text(&mut out)
            .expect("writing to a String cannot fail");
        out
    }

    fn write_text(&self, out: &mut String) -> fmt::Result {
        writeln!(out, "edom-bench: {HEADLINE} latency, headless")?;
        writeln!(out, "===================================================")?;
        let warnings = self.warnings();
        for warning in &warnings {
            writeln!(out, "\n!!! {warning} !!!")?;
        }
        writeln!(out)?;
        for (label, value) in self.machine_rows() {
            writeln!(out, "{label:<14} {value}")?;
        }
        for scenario in &self.scenarios {
            writeln!(out)?;
            writeln!(
                out,
                "scenario {}: {}",
                scenario.kind.name(),
                scenario.kind.description()
            )?;
            match &scenario.outcome {
                Outcome::Unavailable(why) => writeln!(out, "  unavailable: {why}")?,
                Outcome::Measured(cases) => {
                    for case in cases {
                        self.write_text_case(out, case)?;
                    }
                }
            }
            for note in &scenario.notes {
                writeln!(out, "  note: {note}")?;
            }
        }
        writeln!(
            out,
            "\nsummary (µs): the verdict is {GPU_DONE} p99 against the target ({HEADLINE} when the GPU wait was not timed)"
        )?;
        writeln!(
            out,
            "  {:<22} {:<12} {:>7} | {:^32} | {:<10} | {:^21}",
            "", "", "", HEADLINE, "", GPU_DONE
        )?;
        writeln!(
            out,
            "  {:<22} {:<12} {:>7} | {:>10} {:>10} {:>10} | {:<10} | {:>10} {:>10}",
            "scenario", "case", "keys", "p50", "p99", "max", "verdict", "p50", "p99"
        )?;
        for scenario in &self.scenarios {
            let name = scenario.kind.name();
            match &scenario.outcome {
                Outcome::Unavailable(_) => writeln!(out, "  {name:<22} unavailable")?,
                Outcome::Measured(cases) => {
                    for case in cases {
                        let (done_p50, done_p99) = match &case.gpu_done {
                            Some(stats) => (us(stats.p50_ns), us(stats.p99_ns)),
                            None => ("n/a".to_owned(), "n/a".to_owned()),
                        };
                        writeln!(
                            out,
                            "  {name:<22} {:<12} {:>7} | {:>10} {:>10} {:>10} | {:<10} | {:>10} {:>10}",
                            case.name,
                            case.total.count,
                            us(case.total.p50_ns),
                            us(case.total.p99_ns),
                            us(case.total.max_ns),
                            verdict_word(case),
                            done_p50,
                            done_p99
                        )?;
                    }
                }
            }
        }
        writeln!(out, "\nwhat the numbers mean")?;
        for note in self.notes() {
            writeln!(out, "  - {note}")?;
        }
        let (verdict, lisp) = self.overall_lines();
        writeln!(out, "\nOVERALL: {verdict}")?;
        writeln!(out, "         {lisp}")?;
        for warning in &warnings {
            writeln!(out, "\n!!! {warning} !!!")?;
        }
        Ok(())
    }

    fn write_text_case(&self, out: &mut String, case: &CaseResult) -> fmt::Result {
        /// Width of the label column: the longest label plus its indent.
        const LABEL: usize = 46;
        writeln!(out, "  case {}: {}", case.name, case.description)?;
        writeln!(
            out,
            "    buffer {} -> {} chars, pace {:?}, wall {:.2} s",
            case.buffer_chars.0,
            case.buffer_chars.1,
            case.pace,
            case.wall.as_secs_f64()
        )?;
        writeln!(
            out,
            "    {:<LABEL$} {:>7} {:>9} {:>9} {:>9} {:>9} {:>9} {:>9} {:>9}",
            "µs", "count", "min", "mean", "p50", "p90", "p99", "p99.9", "max"
        )?;
        let row = |out: &mut String, label: &str, stats: &Stats| -> fmt::Result {
            if stats.is_empty() {
                return writeln!(out, "    {label:<LABEL$} {:>7}", 0);
            }
            writeln!(
                out,
                "    {label:<LABEL$} {:>7} {:>9} {:>9} {:>9} {:>9} {:>9} {:>9} {:>9}",
                stats.count,
                us(stats.min_ns),
                us_f(stats.mean_ns),
                us(stats.p50_ns),
                us(stats.p90_ns),
                us(stats.p99_ns),
                us(stats.p999_ns),
                us(stats.max_ns)
            )
        };
        let total_label = if case.render_cpu.is_some() {
            HEADLINE.to_owned()
        } else {
            format!("{HEADLINE} (dispatch + pump only)")
        };
        row(out, &total_label, &case.total)?;
        row(out, "  dispatch", &case.dispatch)?;
        row(out, "  pump", &case.pump)?;
        let render_label = format!("  {RENDER_LABEL}");
        match &case.render_cpu {
            Some(stats) => row(out, &render_label, stats)?,
            None => writeln!(
                out,
                "    {render_label:<LABEL$} unavailable: {}",
                case.render_unavailable
                    .as_deref()
                    .unwrap_or("no reason recorded")
            )?,
        }
        let optional = |out: &mut String, label: &str, stats: &Option<Stats>| match stats {
            Some(stats) => row(out, label, stats),
            None => writeln!(out, "    {label:<LABEL$} {:>7}", "n/a"),
        };
        for (label, stats) in render_parts(case) {
            optional(out, &format!("    {label}"), stats)?;
        }
        if let Some(stats) = &case.native_keys {
            row(out, &format!("{HEADLINE}, native keys"), stats)?;
        }
        if let Some(stats) = &case.command_keys {
            row(out, &format!("{HEADLINE}, command keys"), stats)?;
        }
        writeln!(out, "    after the submission:")?;
        for (label, stats) in outside_verdict(case) {
            optional(out, &format!("  {label}"), stats)?;
        }
        if let Some(gc) = &case.gc {
            row(out, "gc pauses", &gc.all)?;
            row(out, "  minor", &gc.minor)?;
            row(out, "  major", &gc.major)?;
            writeln!(
                out,
                "    gc total {} ms in {} pauses while measuring; {} pauses ({} ms) before",
                ms(Duration::from_nanos(gc.all.sum_ns)),
                gc.all.count,
                gc.before_count,
                ms(Duration::from_nanos(gc.before_total_ns))
            )?;
        }
        let counts = &case.counts;
        if case.gc.is_some() || counts.invokes() > 0 {
            writeln!(
                out,
                "    invokes: {} ({} done in budget, {} failed, {} to background: {} completed, {} failed, {} unfinished)",
                counts.invokes(),
                counts.done,
                counts.failed,
                counts.background,
                counts.background_completed,
                counts.background_failed,
                counts.background_unfinished
            )?;
        }
        writeln!(out, "    histogram of {HEADLINE}:")?;
        write_histogram(out, &case.total.histogram)?;
        for note in &case.notes {
            writeln!(out, "    note: {note}")?;
        }
        let (judged, judged_stats) = case.judged();
        writeln!(
            out,
            "    verdict: {} ({judged} p99 {} µs, target < {} µs)",
            verdict_word(case),
            us(judged_stats.p99_ns),
            us(self.config.target.as_nanos() as u64)
        )
    }

    // ----- markdown ----------------------------------------------------------------------------

    pub fn render_markdown(&self) -> String {
        let mut out = String::new();
        self.write_markdown(&mut out)
            .expect("writing to a String cannot fail");
        out
    }

    fn write_markdown(&self, out: &mut String) -> fmt::Result {
        let date = self.machine.utc.get(..10).unwrap_or(&self.machine.utc);
        writeln!(
            out,
            "## {date}: edom-bench at `{}`\n",
            self.machine.commit_label()
        )?;
        let (verdict, lisp) = self.overall_lines();
        writeln!(out, "**{verdict}.** {lisp}\n")?;
        for warning in self.warnings() {
            writeln!(out, "> **{warning}**\n")?;
        }
        writeln!(out, "| Machine | |")?;
        writeln!(out, "|---|---|")?;
        for (label, value) in self.machine_rows() {
            writeln!(out, "| {label} | {} |", cell(&value))?;
        }

        writeln!(
            out,
            "\nKeystroke-to-submit latency (µs), the CPU part; the verdict is that of keystroke-to-GPU-done, in the next table:\n"
        )?;
        writeln!(
            out,
            "| Scenario | Case | Keys | p50 | p90 | p99 | p99.9 | max | Verdict |"
        )?;
        writeln!(out, "|---|---|---:|---:|---:|---:|---:|---:|---|")?;
        for scenario in &self.scenarios {
            let name = scenario.kind.name();
            match &scenario.outcome {
                Outcome::Unavailable(why) => writeln!(
                    out,
                    "| {name} | unavailable: {} | | | | | | | n/a |",
                    cell(why)
                )?,
                Outcome::Measured(cases) => {
                    for case in cases {
                        let t = &case.total;
                        writeln!(
                            out,
                            "| {name} | {} | {} | {} | {} | {} | {} | {} | {} |",
                            cell(&case.name),
                            t.count,
                            us(t.p50_ns),
                            us(t.p90_ns),
                            us(t.p99_ns),
                            us(t.p999_ns),
                            us(t.max_ns),
                            verdict_word(case)
                        )?;
                    }
                }
            }
        }

        let measured: Vec<(&ScenarioResult, &CaseResult)> = self
            .scenarios
            .iter()
            .flat_map(|s| s.cases().iter().map(move |c| (s, c)))
            .collect();
        if !measured.is_empty() {
            let pair = |stats: &Stats| {
                if stats.is_empty() {
                    "none".to_owned()
                } else {
                    format!("{} / {}", us(stats.p50_ns), us(stats.p99_ns))
                }
            };
            let opt = |stats: &Option<Stats>, absent: &str| {
                stats.as_ref().map_or_else(|| absent.to_owned(), pair)
            };

            writeln!(
                out,
                "\nMeasured after the frame was submitted, p50 / p99 (µs); the verdict uses keystroke-to-GPU-done. Readback is a bench artefact and is in neither total:\n"

            )?;
            writeln!(
                out,
                "| Scenario | Case | GPU wait after submission | Keystroke-to-GPU-done (submit + GPU wait) | Readback (bench artefact) |"
            )?;
            writeln!(out, "|---|---|---:|---:|---:|")?;
            for (scenario, case) in &measured {
                writeln!(
                    out,
                    "| {} | {} | {} | {} | {} |",
                    scenario.kind.name(),
                    cell(&case.name),
                    opt(&case.gpu_wait, "n/a"),
                    opt(&case.gpu_done, "n/a"),
                    opt(&case.readback, "n/a")
                )?;
            }

            writeln!(out, "\nBreakdown of keystroke-to-submit, p50 / p99 (µs):\n")?;
            writeln!(
                out,
                "| Scenario | Case | Dispatch | Pump | {RENDER_LABEL} | Scene build | GPU submission | Native keys | Command keys |"
            )?;
            writeln!(out, "|---|---|---:|---:|---:|---:|---:|---:|---:|")?;
            for (scenario, case) in &measured {
                let [scene, submit] = render_parts(case).map(|(_, stats)| opt(stats, "n/a"));
                writeln!(
                    out,
                    "| {} | {} | {} | {} | {} | {scene} | {submit} | {} | {} |",
                    scenario.kind.name(),
                    cell(&case.name),
                    pair(&case.dispatch),
                    pair(&case.pump),
                    opt(&case.render_cpu, "unavailable"),
                    opt(&case.native_keys, "-"),
                    opt(&case.command_keys, "-")
                )?;
            }
        }

        let with_host: Vec<&(&ScenarioResult, &CaseResult)> =
            measured.iter().filter(|(_, c)| c.gc.is_some()).collect();
        if with_host.is_empty() {
            writeln!(
                out,
                "\nLisp invokes and GC pauses: none, no Lisp runtime ran."
            )?;
        } else {
            writeln!(out, "\nLisp invokes of measured keystrokes:\n")?;
            writeln!(
                out,
                "| Scenario | Case | Invokes | In budget | Failed | Background | Completed later | Failed later | Unfinished |"
            )?;
            writeln!(out, "|---|---|---:|---:|---:|---:|---:|---:|---:|")?;
            for (scenario, case) in &with_host {
                let c = &case.counts;
                writeln!(
                    out,
                    "| {} | {} | {} | {} | {} | {} | {} | {} | {} |",
                    scenario.kind.name(),
                    cell(&case.name),
                    c.invokes(),
                    c.done,
                    c.failed,
                    c.background,
                    c.background_completed,
                    c.background_failed,
                    c.background_unfinished
                )?;
            }
            writeln!(out, "\nLisp GC pauses while measuring (µs):\n")?;
            writeln!(
                out,
                "| Scenario | Case | Kind | Count | Total (ms) | p50 | p90 | p99 | max |"
            )?;
            writeln!(out, "|---|---|---|---:|---:|---:|---:|---:|---:|")?;
            for (scenario, case) in &with_host {
                let gc = case.gc.as_ref().expect("filtered on gc");
                for (kind, stats) in [("all", &gc.all), ("minor", &gc.minor), ("major", &gc.major)]
                {
                    let numbers = if stats.is_empty() {
                        "0 | 0 | | | | ".to_owned()
                    } else {
                        format!(
                            "{} | {} | {} | {} | {} | {}",
                            stats.count,
                            ms(Duration::from_nanos(stats.sum_ns)),
                            us(stats.p50_ns),
                            us(stats.p90_ns),
                            us(stats.p99_ns),
                            us(stats.max_ns)
                        )
                    };
                    writeln!(
                        out,
                        "| {} | {} | {kind} | {numbers} |",
                        scenario.kind.name(),
                        cell(&case.name)
                    )?;
                }
            }
        }

        writeln!(out, "\nCases:\n")?;
        for scenario in &self.scenarios {
            let name = scenario.kind.name();
            match &scenario.outcome {
                Outcome::Unavailable(why) => {
                    writeln!(
                        out,
                        "- `{name}`: {}. Unavailable: {why}",
                        scenario.kind.description()
                    )?;
                }
                Outcome::Measured(cases) => {
                    writeln!(out, "- `{name}`: {}.", scenario.kind.description())?;
                    for case in cases {
                        writeln!(
                            out,
                            "  - `{}`: {}. Buffer {} -> {} chars.",
                            case.name, case.description, case.buffer_chars.0, case.buffer_chars.1
                        )?;
                        for note in &case.notes {
                            writeln!(out, "    - Note: {note}")?;
                        }
                    }
                }
            }
            for note in &scenario.notes {
                writeln!(out, "  - Note: {note}")?;
            }
        }

        writeln!(out, "\nWhat is and is not measured:\n")?;
        for note in self.notes() {
            writeln!(out, "- {note}")?;
        }
        Ok(())
    }

    // ----- json --------------------------------------------------------------------------------

    pub fn render_json(&self) -> String {
        self.to_json().to_string()
    }

    pub fn to_json(&self) -> Json {
        let m = &self.machine;
        let c = &self.config;
        let opt_u32 = |n: Option<u32>| Json::opt(n.map(Json::uint));
        let ns = |d: Duration| Json::Int(d.as_nanos() as i128);
        let overall = self.overall();
        let (verdict_line, lisp_line) = self.overall_lines();
        Json::object([
            ("tool", Json::str("edom-bench")),
            // 2: the headline is keystroke-to-submit, not a render with GPU wait and readback.
            ("schema", Json::uint(3u32)),
            (
                "verdict_metric",
                Json::str(match self.judged_name() {
                    GPU_DONE => "keystroke_to_gpu_done",
                    _ => "keystroke_to_submit",
                }),
            ),
            (
                "not_in_verdict",
                Json::Array(["readback"].map(Json::str).to_vec()),
            ),
            (
                "machine",
                Json::object([
                    ("utc", Json::str(&*m.utc)),
                    ("os", Json::str(&*m.os)),
                    ("arch", Json::str(&*m.arch)),
                    ("cpu", Json::str(&*m.cpu)),
                    ("physical_cores", opt_u32(m.physical_cores)),
                    ("logical_cores", opt_u32(m.logical_cores)),
                    ("performance_cores", opt_u32(m.performance_cores)),
                    ("efficiency_cores", opt_u32(m.efficiency_cores)),
                    ("memory_bytes", Json::opt(m.memory_bytes.map(Json::uint))),
                    ("rustc", Json::str(&*m.rustc)),
                    ("profile", Json::str(&*m.profile)),
                    ("opt_level", Json::str(&*m.opt_level)),
                    ("debug_build", Json::Bool(m.profile != "release")),
                    ("commit", Json::str(&*m.commit)),
                    ("dirty", Json::opt(m.dirty.map(Json::Bool))),
                    ("racket", Json::opt(m.racket.as_deref().map(Json::str))),
                    ("clock_ns", Json::uint(m.clock_ns)),
                    (
                        "load_average",
                        Json::opt(
                            m.load_average
                                .map(|load| Json::Array(load.map(Json::Float).to_vec())),
                        ),
                    ),
                    ("busy", Json::Bool(m.is_busy())),
                ]),
            ),
            (
                "warnings",
                Json::Array(self.warnings().into_iter().map(Json::Str).collect()),
            ),
            (
                "renderer",
                Json::object([
                    ("available", Json::Bool(self.renderer.unavailable.is_none())),
                    (
                        "unavailable_reason",
                        Json::opt(self.renderer.unavailable.as_deref().map(Json::str)),
                    ),
                    ("construction_ns", ns(self.renderer.construction)),
                    ("warmup_frames", Json::size(self.renderer.warmup_frames)),
                    ("render_stage", Json::str(RENDER_LABEL)),
                ]),
            ),
            (
                "config",
                Json::object([
                    ("keys", Json::size(c.keys)),
                    ("warmup", Json::size(c.warmup)),
                    ("frame_width", Json::uint(c.frame.0)),
                    ("frame_height", Json::uint(c.frame.1)),
                    ("target_ns", ns(c.target)),
                    ("budget_ns", ns(c.budget)),
                    ("prefill_lines", Json::size(c.prefill_lines)),
                    ("pace_ns", ns(c.pace)),
                    ("command_every", Json::size(c.command_every)),
                    (
                        "fake_delays_ns",
                        Json::Array(c.fake_delays.iter().map(|d| ns(*d)).collect()),
                    ),
                    ("quick", Json::Bool(self.quick)),
                ]),
            ),
            (
                "scenarios",
                Json::Array(self.scenarios.iter().map(scenario_json).collect()),
            ),
            (
                "overall",
                Json::object([
                    ("verdict", Json::str(overall.verdict.as_str())),
                    ("measured_cases", Json::size(overall.measured_cases)),
                    (
                        "failed_cases",
                        Json::Array(overall.failed_cases.iter().map(Json::str).collect()),
                    ),
                    (
                        "incomplete_cases",
                        Json::Array(overall.incomplete_cases.iter().map(Json::str).collect()),
                    ),
                    ("lisp_in_loop", Json::Bool(overall.lisp_in_loop)),
                    (
                        "unavailable",
                        Json::Array(overall.unavailable.iter().map(|n| Json::str(*n)).collect()),
                    ),
                    ("summary", Json::str(format!("{verdict_line}. {lisp_line}"))),
                ]),
            ),
            (
                "notes",
                Json::Array(self.notes().into_iter().map(Json::Str).collect()),
            ),
        ])
    }
}

fn write_histogram(out: &mut String, histogram: &Histogram) -> fmt::Result {
    let Some((first, last)) = histogram.occupied() else {
        return writeln!(out, "      (no samples)");
    };
    let peak = histogram.counts.iter().copied().max().unwrap_or(1).max(1);
    for index in first..=last {
        let count = histogram.counts[index];
        let (low, high) = Histogram::bucket_range(index);
        let range = match high {
            Some(high) => format!("[{}, {})", bound(low), bound(high)),
            None => format!("[{}, inf)", bound(low)),
        };
        // At least one mark for a non-empty bucket, so outliers stay visible.
        let width = match count {
            0 => 0,
            n => ((n * 40).div_ceil(peak) as usize).max(1),
        };
        writeln!(out, "      {range:<18} {count:>8} {}", "#".repeat(width))?;
    }
    Ok(())
}

fn strings(items: &[String]) -> Json {
    Json::Array(items.iter().map(Json::str).collect())
}

fn stats_json(stats: &Stats) -> Json {
    let buckets = stats
        .histogram
        .counts
        .iter()
        .enumerate()
        .filter(|(_, count)| **count > 0)
        .map(|(index, count)| {
            let (low, high) = Histogram::bucket_range(index);
            Json::object([
                ("from_ns", Json::uint(low)),
                ("to_ns", Json::opt(high.map(Json::uint))),
                ("count", Json::uint(*count)),
            ])
        })
        .collect();
    Json::object([
        ("count", Json::size(stats.count)),
        ("sum_ns", Json::uint(stats.sum_ns)),
        ("min_ns", Json::uint(stats.min_ns)),
        ("mean_ns", Json::Float(stats.mean_ns)),
        ("p50_ns", Json::uint(stats.p50_ns)),
        ("p90_ns", Json::uint(stats.p90_ns)),
        ("p99_ns", Json::uint(stats.p99_ns)),
        ("p999_ns", Json::uint(stats.p999_ns)),
        ("max_ns", Json::uint(stats.max_ns)),
        ("histogram", Json::Array(buckets)),
    ])
}

fn gc_json(gc: &GcSummary) -> Json {
    Json::object([
        ("all", stats_json(&gc.all)),
        ("minor", stats_json(&gc.minor)),
        ("major", stats_json(&gc.major)),
        ("before_count", Json::size(gc.before_count)),
        ("before_total_ns", Json::uint(gc.before_total_ns)),
    ])
}

fn case_json(case: &CaseResult) -> Json {
    let counts = &case.counts;
    let opt_stats = |stats: &Option<Stats>| Json::opt(stats.as_ref().map(stats_json));
    Json::object([
        ("name", Json::str(&*case.name)),
        ("description", Json::str(&*case.description)),
        ("verdict", Json::str(verdict_word(case))),
        // dispatch + pump + render_cpu. The verdict compares its p99 only when the GPU wait
        // was not timed.
        ("keystroke_to_submit", stats_json(&case.total)),
        ("dispatch", stats_json(&case.dispatch)),
        ("pump", stats_json(&case.pump)),
        ("render_cpu", opt_stats(&case.render_cpu)),
        (
            "render_unavailable",
            Json::opt(case.render_unavailable.as_deref().map(Json::str)),
        ),
        ("scene_build", opt_stats(&case.scene_build)),
        ("gpu_submit", opt_stats(&case.gpu_submit)),
        // After the submission. keystroke_to_gpu_done is what the verdict compares; readback
        // is a bench artefact and is in neither total.
        ("gpu_wait", opt_stats(&case.gpu_wait)),
        ("readback", opt_stats(&case.readback)),
        ("keystroke_to_gpu_done", opt_stats(&case.gpu_done)),
        ("native_keys", opt_stats(&case.native_keys)),
        ("command_keys", opt_stats(&case.command_keys)),
        (
            "invokes",
            Json::object([
                ("total", Json::uint(counts.invokes())),
                ("done_in_budget", Json::uint(counts.done)),
                ("failed", Json::uint(counts.failed)),
                ("background", Json::uint(counts.background)),
                (
                    "background_completed",
                    Json::uint(counts.background_completed),
                ),
                ("background_failed", Json::uint(counts.background_failed)),
                (
                    "background_unfinished",
                    Json::uint(counts.background_unfinished),
                ),
                ("skipped", Json::uint(counts.skipped)),
            ]),
        ),
        ("native_failed", Json::uint(counts.native_failed)),
        ("unbound", Json::uint(counts.unbound)),
        (
            "first_error",
            Json::opt(counts.first_error.as_deref().map(Json::str)),
        ),
        ("gc", Json::opt(case.gc.as_ref().map(gc_json))),
        ("buffer_chars_before", Json::size(case.buffer_chars.0)),
        ("buffer_chars_after", Json::size(case.buffer_chars.1)),
        ("pace_ns", Json::Int(case.pace.as_nanos() as i128)),
        ("wall_ns", Json::Int(case.wall.as_nanos() as i128)),
        ("notes", strings(&case.notes)),
    ])
}

fn scenario_json(scenario: &ScenarioResult) -> Json {
    let (status, reason) = match &scenario.outcome {
        Outcome::Measured(_) => ("measured", Json::Null),
        Outcome::Unavailable(why) => ("unavailable", Json::str(&**why)),
    };
    Json::object([
        ("name", Json::str(scenario.kind.name())),
        ("description", Json::str(scenario.kind.description())),
        ("needs_lisp", Json::Bool(scenario.kind.needs_lisp())),
        ("status", Json::str(status)),
        ("reason", reason),
        (
            "cases",
            Json::Array(scenario.cases().iter().map(case_json).collect()),
        ),
        ("notes", strings(&scenario.notes)),
    ])
}

/// Whether `--require-lisp` is satisfied: at least one scenario that needs the real runtime was
/// selected, and all of those were measured.
pub fn lisp_requirement_met(scenarios: &[ScenarioResult]) -> bool {
    let mut lisp = scenarios.iter().filter(|s| s.kind.needs_lisp()).peekable();
    lisp.peek().is_some() && lisp.all(ScenarioResult::is_measured)
}

/// For callers that only have the kinds: the names in canonical order.
pub fn scenario_names() -> Vec<&'static str> {
    ScenarioKind::ALL.iter().map(|k| k.name()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render_stage::RenderBreakdown;
    use crate::runner::{Counts, RawRun, Sample};
    use crate::scenarios::summarize;
    use crate::workload::KeyKind;
    use edom_lisp_host::GcPause;

    fn machine() -> Machine {
        Machine {
            utc: "2026-11-13T12:34:56Z".into(),
            os: "macOS 27.0 (27A1)".into(),
            arch: "aarch64".into(),
            cpu: "Test CPU | with a pipe".into(),
            physical_cores: Some(8),
            logical_cores: Some(8),
            performance_cores: Some(4),
            efficiency_cores: Some(4),
            memory_bytes: Some(16 << 30),
            rustc: "rustc 1.99.0".into(),
            profile: "release".into(),
            opt_level: "3".into(),
            commit: "abc123def456".into(),
            dirty: Some(false),
            racket: None,
            clock_ns: 21,
            load_average: Some([1.5, 1.25, 1.0]),
        }
    }

    fn config() -> Config {
        Config {
            keys: 100,
            warmup: 10,
            frame: (640, 400),
            ..Config::default()
        }
    }

    fn case(name: &str, slow_ns: u64, with_host: bool) -> CaseResult {
        let mut samples = vec![
            Sample {
                dispatch_ns: 2_000,
                pump_ns: 100,
                render_cpu_ns: 300_000,
                breakdown: Some(RenderBreakdown::NOT_REPORTED),
                kind: KeyKind::Native,
            };
            95
        ];
        samples.extend(
            [Sample {
                dispatch_ns: slow_ns,
                pump_ns: 100,
                render_cpu_ns: 300_000,
                breakdown: Some(RenderBreakdown::NOT_REPORTED),
                kind: KeyKind::Command,
            }; 5],
        );
        let raw = RawRun {
            samples,
            counts: Counts {
                done: 3,
                background: 2,
                background_completed: 2,
                ..Counts::default()
            },
            gc: vec![
                GcPause {
                    micros: 250,
                    major: false,
                },
                GcPause {
                    micros: 6_000,
                    major: true,
                },
            ],
            gc_before: Vec::new(),
            wall: Duration::from_millis(40),
            host_alive: with_host.then_some(true),
            render_unavailable: None,
        };
        summarize(
            name,
            format!("the {name} case"),
            &raw,
            &config(),
            Duration::ZERO,
            (0, 95),
            with_host,
        )
    }

    fn report() -> Report {
        Report {
            machine: machine(),
            renderer: RendererInfo {
                construction: Duration::from_millis(12),
                warmup_frames: 8,
                unavailable: None,
            },
            config: config(),
            quick: false,
            scenarios: vec![
                ScenarioResult {
                    kind: ScenarioKind::NativeTyping,
                    outcome: Outcome::Measured(vec![case("empty", 1_000_000, false)]),
                    notes: vec![],
                },
                ScenarioResult {
                    kind: ScenarioKind::LispCommand,
                    outcome: Outcome::Measured(vec![
                        case("empty", 3_000_000, true),
                        case("prefilled", 9_000_000, true),
                    ]),
                    notes: vec!["C-c u runs the command upcase-word-at-point".into()],
                },
                ScenarioResult {
                    kind: ScenarioKind::LispInLoopTyping,
                    outcome: Outcome::Unavailable("it broke | badly".into()),
                    notes: vec![],
                },
                ScenarioResult {
                    kind: ScenarioKind::FakePeer,
                    outcome: Outcome::Unavailable("the Lisp host is not implemented yet".into()),
                    notes: vec![],
                },
            ],
        }
    }

    /// The report with only scenarios that never start Lisp.
    fn stub_report() -> Report {
        let mut report = report();
        report.scenarios[1].outcome = Outcome::Unavailable("stub".into());
        report
    }

    #[test]
    fn overall_verdict_follows_the_cases() {
        let overall = report().overall();
        assert_eq!(overall.verdict, Verdict::Fail);
        assert_eq!(overall.measured_cases, 3);
        assert_eq!(overall.failed_cases, ["lisp-command/prefilled"]);
        assert!(overall.lisp_in_loop);
        assert_eq!(overall.unavailable, ["lisp-in-loop-typing", "fake-peer"]);

        let stub = stub_report();
        let overall = stub.overall();
        assert_eq!(overall.verdict, Verdict::Pass);
        assert!(!overall.lisp_in_loop);
        let (verdict, lisp) = stub.overall_lines();
        assert_eq!(
            verdict,
            "PASS: keystroke-to-submit p99 < 8 ms in all 1 measured cases"
        );
        assert!(lisp.contains("NOT in the loop") && lisp.contains("criterion 7"));

        let mut empty = stub;
        empty.scenarios.clear();
        assert_eq!(empty.overall().verdict, Verdict::NoData);
        assert!(empty
            .overall_lines()
            .1
            .contains("no scenario with the real Lisp runtime"));
    }

    /// The report as it looks when the renderer could not be built.
    fn no_renderer_report() -> Report {
        let mut report = stub_report();
        let why = "the renderer could not be set up: no GPU adapter";
        report.renderer = RendererInfo {
            construction: Duration::from_millis(3),
            warmup_frames: 0,
            unavailable: Some(why.into()),
        };
        let Outcome::Measured(cases) = &mut report.scenarios[0].outcome else {
            panic!("native-typing is measured");
        };
        let mut samples = vec![
            Sample {
                dispatch_ns: 2_000,
                pump_ns: 100,
                render_cpu_ns: 0,
                breakdown: None,
                kind: KeyKind::Native,
            };
            100
        ];
        samples[99].dispatch_ns = 50_000;
        let raw = RawRun {
            samples,
            render_unavailable: Some(why.into()),
            ..RawRun::default()
        };
        cases[0] = summarize(
            "empty",
            "the empty case".into(),
            &raw,
            &config(),
            Duration::ZERO,
            (0, 100),
            false,
        );
        report
    }

    #[test]
    fn an_unavailable_render_stage_is_reported_with_dispatch_and_pump_intact() {
        let report = no_renderer_report();
        let overall = report.overall();
        assert_eq!(overall.verdict, Verdict::Incomplete);
        assert_eq!(overall.incomplete_cases, ["native-typing/empty"]);
        assert!(overall.failed_cases.is_empty());
        assert!(report
            .overall_lines()
            .0
            .starts_with("INCOMPLETE: no frames were rendered in 1 of 1 measured cases"));

        let text = report.render_text();
        for needle in [
            "Renderer       unavailable: the renderer could not be set up: no GPU adapter",
            "keystroke-to-submit (dispatch + pump only)",
            "  render CPU (scene build + GPU submission)    unavailable: the renderer could not be set up: no GPU adapter",
            "note: render stage unavailable (the renderer could not be set up: no GPU adapter); keystroke-to-submit is dispatch + pump only",
            "verdict: INCOMPLETE",
            "OVERALL: INCOMPLETE",
        ] {
            assert!(text.contains(needle), "missing {needle:?} in:\n{text}");
        }
        // Dispatch and pump rows still carry numbers.
        let dispatch = text
            .lines()
            .find(|l| l.trim_start().starts_with("dispatch"))
            .unwrap();
        assert!(
            dispatch.contains("2.0") && dispatch.contains("50.0"),
            "{dispatch}"
        );

        let markdown = report.render_markdown();
        assert!(markdown.contains(
            "| native-typing | empty | 100 | 2.1 | 2.1 | 2.1 | 50.1 | 50.1 | INCOMPLETE |"
        ));
        assert!(markdown.contains(
            "| native-typing | empty | 2.0 / 2.0 | 0.1 / 0.1 | unavailable | n/a | n/a | - | - |"
        ));
        // GPU wait, keystroke-to-GPU-done and readback: none without a renderer.
        assert!(markdown.contains("| native-typing | empty | n/a | n/a | n/a |"));
        assert!(markdown.contains("**INCOMPLETE: no frames were rendered"));

        let json = Json::parse(&report.render_json()).unwrap();
        let renderer = json.get("renderer").unwrap();
        assert_eq!(renderer.get("available"), Some(&Json::Bool(false)));
        let case = &json.get("scenarios").and_then(Json::as_array).unwrap()[0]
            .get("cases")
            .and_then(Json::as_array)
            .unwrap()[0];
        for part in [
            "render_cpu",
            "gpu_wait",
            "readback",
            "keystroke_to_gpu_done",
        ] {
            assert_eq!(case.get(part), Some(&Json::Null), "{part}");
        }
        assert_eq!(
            case.get("verdict").and_then(Json::as_str),
            Some("INCOMPLETE")
        );
        assert!(case
            .get("render_unavailable")
            .and_then(Json::as_str)
            .is_some());
        assert_eq!(
            case.get("dispatch")
                .unwrap()
                .get("max_ns")
                .and_then(Json::as_u64),
            Some(50_000)
        );
        assert_eq!(
            json.get("overall")
                .unwrap()
                .get("verdict")
                .and_then(Json::as_str),
            Some("INCOMPLETE")
        );
    }

    #[test]
    fn text_report_is_complete() {
        let text = report().render_text();
        // A row of the per-case table that has no samples of its own.
        let absent = |label: &str| format!("    {label:<46} {:>7}\n", "n/a");
        for needle in [
            absent("    scene build").as_str(),
            absent("    GPU submission").as_str(),
            absent("  GPU wait after submission").as_str(),
            absent("  readback (bench artefact)").as_str(),
            absent("  keystroke-to-GPU-done (submit + GPU wait)").as_str(),
            "edom-bench: keystroke-to-submit latency, headless",
            format!("    {:<46} {:>7}", "keystroke-to-submit", 100).as_str(),
            "    keystroke-to-submit, native keys                    95",
            "    keystroke-to-submit, command keys                    5",
            "    after the submission:",
            "summary (µs): the verdict is keystroke-to-GPU-done p99 against the target (keystroke-to-submit when the GPU wait was not timed)",
            "handing the frame to the window system",
            "compositing and scan-out",
            "a lower bound on keystroke-to-pixel",
            "keystroke-to-GPU-done = keystroke-to-submit + GPU wait",
            "2026-11-13T12:34:56Z",
            "abc123def456",
            "Test CPU",
            "8 physical, 8 logical (4 performance + 4 efficiency)",
            "640x400 pixels",
            "release (opt-level 3)",
            "scenario native-typing:",
            "scenario lisp-command:",
            "scenario lisp-in-loop-typing:",
            "scenario fake-peer:",
            "unavailable: the Lisp host is not implemented yet",
            "case prefilled: the prefilled case",
            "p99.9",
            "  dispatch",
            "  render CPU (scene build + GPU submission)        100",
            "Renderer       built once, 8 warm-up frames, 12 ms (not in any sample)",
            "bench artefact",
            "command keys",
            "  major",
            "invokes: 5 (3 done in budget, 0 failed, 2 to background: 2 completed",
            "histogram of keystroke-to-submit:",
            "[200 µs, 500 µs)",
            "verdict: FAIL (keystroke-to-submit p99 9300.1 µs, target < 8000.0 µs)",
            "verdict: PASS",
            "note: C-c u runs the command upcase-word-at-point",
            "delivery of the key event by the OS and window system",
            "--bench-keys",
            "nearest-rank",
            "OVERALL: FAIL: keystroke-to-submit p99 < 8 ms missed in 1 of 3 measured cases (lisp-command/prefilled)",
            "Lisp was in the loop.",
        ] {
            assert!(text.contains(needle), "missing {needle:?} in:\n{text}");
        }
        assert!(!text.contains("DEBUG BUILD"));
    }

    #[test]
    fn debug_builds_are_flagged_loudly_in_every_format() {
        let mut report = report();
        report.machine.profile = "debug".into();
        let text = report.render_text();
        assert_eq!(text.matches("WARNING: DEBUG BUILD").count(), 2);
        assert!(report
            .render_markdown()
            .contains("> **WARNING: DEBUG BUILD"));
        let json = Json::parse(&report.render_json()).unwrap();
        assert_eq!(
            json.get("machine").unwrap().get("debug_build"),
            Some(&Json::Bool(true))
        );
    }

    #[test]
    fn a_busy_machine_is_flagged_in_every_format() {
        let mut report = report();
        assert!(report.warnings().is_empty());
        report.machine.load_average = Some([155.9, 96.29, 50.72]);
        let text = report.render_text();
        assert_eq!(text.matches("WARNING: MACHINE BUSY").count(), 2);
        assert!(text.contains("Load average   155.90 96.29 50.72 (1, 5, 15 min, at start)"));
        assert!(text.contains("on 8 cores"));
        assert!(report
            .render_markdown()
            .contains("> **WARNING: MACHINE BUSY"));
        let json = Json::parse(&report.render_json()).unwrap();
        assert_eq!(
            json.get("machine").unwrap().get("busy"),
            Some(&Json::Bool(true))
        );
        assert_eq!(
            json.get("warnings")
                .and_then(Json::as_array)
                .map(<[Json]>::len),
            Some(1)
        );
    }

    #[test]
    fn histogram_marks_every_occupied_bucket() {
        let stats = Stats::from_samples(&[1_500, 1_600, 1_700, 1_800, 9_000_000]);
        let mut out = String::new();
        write_histogram(&mut out, &stats.histogram).unwrap();
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 12, "{out}");
        assert!(lines[0].contains("[1 µs, 2 µs)") && lines[0].ends_with(&"#".repeat(40)));
        assert!(lines[11].contains("[5 ms, 10 ms)") && lines[11].ends_with(" 1 ##########"));
        assert!(lines[5].trim_end().ends_with('0'));
        let mut out = String::new();
        write_histogram(&mut out, &Histogram::new()).unwrap();
        assert!(out.contains("no samples"));
    }

    #[test]
    fn units_are_formatted_consistently() {
        assert_eq!(us(0), "0.0");
        assert_eq!(us(1_250), "1.2");
        assert_eq!(us(8_000_000), "8000.0");
        assert_eq!(ms(Duration::from_millis(8)), "8");
        assert_eq!(ms(Duration::from_micros(2_500)), "2.5");
        assert_eq!(ms(Duration::ZERO), "0");
        assert_eq!(ms(Duration::from_millis(20)), "20");
        assert_eq!(bound(500), "500 ns");
        assert_eq!(bound(20_000), "20 µs");
        assert_eq!(bound(5_000_000), "5 ms");
        assert_eq!(bound(1_000_000_000), "1 s");
        assert_eq!(cell("a|b\nc"), "a\\|b c");
    }

    /// Split a Markdown table row into cells, honouring `\|`.
    fn cells(row: &str) -> Vec<String> {
        let mut cells = vec![String::new()];
        let mut chars = row.trim().chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\\' if chars.peek() == Some(&'|') => {
                    chars.next();
                    cells.last_mut().unwrap().push('|');
                }
                '|' => cells.push(String::new()),
                c => cells.last_mut().unwrap().push(c),
            }
        }
        cells
    }

    #[test]
    fn markdown_is_well_formed() {
        let markdown = report().render_markdown();
        let lines: Vec<&str> = markdown.lines().collect();
        assert_eq!(lines[0], "## 2026-11-13: edom-bench at `abc123def456`");
        assert!(lines[2].starts_with("**FAIL: keystroke-to-submit p99 < 8 ms missed in 1 of 3"));

        // Every table: a header, a separator with the same number of columns, and rows with
        // that number of columns too.
        let mut tables = 0;
        let mut i = 0;
        while i < lines.len() {
            if !lines[i].starts_with('|') {
                i += 1;
                continue;
            }
            tables += 1;
            let columns = cells(lines[i]).len();
            let separator = cells(lines[i + 1]);
            assert_eq!(separator.len(), columns, "separator of {}", lines[i]);
            assert!(separator[1..columns - 1]
                .iter()
                .all(|c| !c.is_empty() && c.chars().all(|ch| ch == '-' || ch == ':')));
            assert!(
                i == 0 || lines[i - 1].is_empty(),
                "no blank line before a table"
            );
            let mut rows = 0;
            i += 2;
            while i < lines.len() && lines[i].starts_with('|') {
                assert_eq!(cells(lines[i]).len(), columns, "row {}", lines[i]);
                assert!(lines[i].ends_with('|'));
                rows += 1;
                i += 1;
            }
            assert!(rows > 0);
        }
        assert_eq!(
            tables, 6,
            "machine, latency, not in the verdict, breakdown, invokes, gc"
        );

        for needle in [
            "| CPU | Test CPU \\| with a pipe |",
            "| native-typing | empty | 100 | 302.1 | 302.1 | 1300.1 | 1300.1 | 1300.1 | PASS |",
            "| lisp-command | prefilled | 100 | 302.1 | 302.1 | 9300.1 | 9300.1 | 9300.1 | FAIL |",
            "| lisp-in-loop-typing | unavailable: it broke \\| badly | | | | | | | n/a |",
            "| fake-peer | unavailable: the Lisp host is not implemented yet | | | | | | | n/a |",
            "Keystroke-to-submit latency (µs), the CPU part; the verdict is that of keystroke-to-GPU-done, in the next table:",
            "Measured after the frame was submitted, p50 / p99 (µs); the verdict uses keystroke-to-GPU-done. Readback is a bench artefact and is in neither total:",
            "| Scenario | Case | GPU wait after submission | Keystroke-to-GPU-done (submit + GPU wait) | Readback (bench artefact) |",
            "| lisp-command | empty | n/a | n/a | n/a |",
            "Breakdown of keystroke-to-submit, p50 / p99 (µs):",
            "| Scenario | Case | Dispatch | Pump | render CPU (scene build + GPU submission) | Scene build | GPU submission | Native keys | Command keys |",
            "| lisp-command | empty | 2.0 / 3000.0 | 0.1 / 0.1 | 300.0 / 300.0 | n/a | n/a | 302.1 / 302.1 | 3300.1 / 3300.1 |",
            "| native-typing | empty | 2.0 / 1000.0 | 0.1 / 0.1 | 300.0 / 300.0 | n/a | n/a | 302.1 / 302.1 | 1300.1 / 1300.1 |",
            "| Renderer | built once, 8 warm-up frames, 12 ms (not in any sample) |",
            "it is a bench artefact, the windowed path presents the frame and never reads it back",
            "| lisp-command | empty | 5 | 3 | 0 | 2 | 2 | 0 | 0 |",
            "| lisp-command | empty | all | 2 | 6.25 | 250.0 | 6000.0 | 6000.0 | 6000.0 |",
            "| lisp-command | empty | minor | 1 | 0.25 | 250.0 | 250.0 | 250.0 | 250.0 |",
            "- `lisp-command`:",
            "  - Note: C-c u runs the command upcase-word-at-point",
            "What is and is not measured:",
            "- Excluded from keystroke-to-GPU-done: delivery of the key event",
        ] {
            assert!(markdown.contains(needle), "missing {needle:?} in:\n{markdown}");
        }
    }

    #[test]
    fn markdown_without_lisp_says_so() {
        let markdown = stub_report().render_markdown();
        assert!(markdown.contains("Lisp invokes and GC pauses: none, no Lisp runtime ran."));
        assert!(markdown.contains("| Racket | runtime not started |"));
        assert!(markdown.contains("Lisp was NOT in the loop"));
        assert!(!markdown.contains("| Kind |"));
    }

    #[test]
    fn json_is_well_formed_and_complete() {
        let report = report();
        let text = report.render_json();
        assert!(!text.contains('\n'), "one object on one line");
        let json = Json::parse(&text).expect("valid JSON");
        assert_eq!(json, report.to_json(), "parses back to what was written");

        assert_eq!(json.get("tool").and_then(Json::as_str), Some("edom-bench"));
        assert_eq!(json.get("schema").and_then(Json::as_u64), Some(3));
        assert_eq!(
            json.get("verdict_metric").and_then(Json::as_str),
            Some("keystroke_to_submit")
        );
        let outside: Vec<&str> = json
            .get("not_in_verdict")
            .and_then(Json::as_array)
            .unwrap()
            .iter()
            .filter_map(Json::as_str)
            .collect();
        assert_eq!(outside, ["readback"]);
        let machine = json.get("machine").unwrap();
        assert_eq!(
            machine.get("cpu").and_then(Json::as_str),
            Some("Test CPU | with a pipe")
        );
        assert_eq!(machine.get("racket"), Some(&Json::Null));
        assert_eq!(machine.get("debug_build"), Some(&Json::Bool(false)));
        let config = json.get("config").unwrap();
        assert_eq!(
            config.get("target_ns").and_then(Json::as_u64),
            Some(8_000_000)
        );
        assert_eq!(config.get("frame_width").and_then(Json::as_u64), Some(640));
        assert_eq!(
            config
                .get("fake_delays_ns")
                .and_then(Json::as_array)
                .map(<[Json]>::len),
            Some(3)
        );

        let scenarios = json.get("scenarios").and_then(Json::as_array).unwrap();
        let names: Vec<&str> = scenarios
            .iter()
            .map(|s| s.get("name").and_then(Json::as_str).unwrap())
            .collect();
        // The sample has the first four; the gate's scenarios (decision 0115) come after.
        assert_eq!(names, scenario_names()[..4]);
        let statuses: Vec<&str> = scenarios
            .iter()
            .map(|s| s.get("status").and_then(Json::as_str).unwrap())
            .collect();
        assert_eq!(
            statuses,
            ["measured", "measured", "unavailable", "unavailable"]
        );
        assert_eq!(
            scenarios[3].get("reason").and_then(Json::as_str),
            Some("the Lisp host is not implemented yet")
        );
        assert_eq!(scenarios[0].get("reason"), Some(&Json::Null));

        let case = &scenarios[1].get("cases").and_then(Json::as_array).unwrap()[1];
        assert_eq!(case.get("name").and_then(Json::as_str), Some("prefilled"));
        assert_eq!(case.get("verdict").and_then(Json::as_str), Some("FAIL"));
        assert_eq!(case.get("total"), None, "the old name is gone");
        let total = case.get("keystroke_to_submit").unwrap();
        assert_eq!(total.get("count").and_then(Json::as_u64), Some(100));
        assert_eq!(total.get("p50_ns").and_then(Json::as_u64), Some(302_100));
        assert_eq!(total.get("p99_ns").and_then(Json::as_u64), Some(9_300_100));
        let mean = total.get("mean_ns").and_then(Json::as_f64).unwrap();
        assert!((mean - 752_000.0).abs() < 1.0, "{mean}");
        let histogram = total.get("histogram").and_then(Json::as_array).unwrap();
        assert_eq!(histogram.len(), 2);
        assert_eq!(
            histogram[0].get("from_ns").and_then(Json::as_u64),
            Some(200_000)
        );
        assert_eq!(histogram[0].get("count").and_then(Json::as_u64), Some(95));
        for part in [
            "dispatch",
            "pump",
            "render_cpu",
            "native_keys",
            "command_keys",
        ] {
            assert!(case.get(part).unwrap().get("p99_ns").is_some(), "{part}");
        }
        for part in [
            "scene_build",
            "gpu_submit",
            "gpu_wait",
            "readback",
            "keystroke_to_gpu_done",
            "render_unavailable",
        ] {
            assert_eq!(case.get(part), Some(&Json::Null), "{part}");
        }
        let renderer = json.get("renderer").unwrap();
        assert_eq!(renderer.get("available"), Some(&Json::Bool(true)));
        assert_eq!(
            renderer.get("warmup_frames").and_then(Json::as_u64),
            Some(8)
        );
        assert_eq!(
            renderer.get("render_stage").and_then(Json::as_str),
            Some("render CPU (scene build + GPU submission)")
        );
        let invokes = case.get("invokes").unwrap();
        assert_eq!(
            invokes.get("done_in_budget").and_then(Json::as_u64),
            Some(3)
        );
        assert_eq!(invokes.get("background").and_then(Json::as_u64), Some(2));
        let gc = case.get("gc").unwrap();
        assert_eq!(
            gc.get("major")
                .unwrap()
                .get("max_ns")
                .and_then(Json::as_u64),
            Some(6_000_000)
        );
        assert_eq!(
            gc.get("minor").unwrap().get("count").and_then(Json::as_u64),
            Some(1)
        );

        let native = &scenarios[0].get("cases").and_then(Json::as_array).unwrap()[0];
        assert_eq!(native.get("gc"), Some(&Json::Null));

        let overall = json.get("overall").unwrap();
        assert_eq!(overall.get("verdict").and_then(Json::as_str), Some("FAIL"));
        assert_eq!(overall.get("lisp_in_loop"), Some(&Json::Bool(true)));
        assert!(json.get("notes").and_then(Json::as_array).unwrap().len() >= 5);
    }

    /// A report whose one case has a fast path to submission (2.4 µs) behind a slow GPU (9 ms
    /// wait) and a slow readback (5 ms): everything after submission is over the target.
    fn slow_gpu_report() -> Report {
        let samples = vec![
            Sample {
                dispatch_ns: 2_000,
                pump_ns: 100,
                render_cpu_ns: 300,
                breakdown: Some(RenderBreakdown {
                    scene_build_ns: Some(180),
                    gpu_submit_ns: Some(110),
                    gpu_wait_ns: Some(9_000_000),
                    readback_ns: Some(5_000_000),
                }),
                kind: KeyKind::Native,
            };
            100
        ];
        let raw = RawRun {
            samples,
            ..RawRun::default()
        };
        let case = summarize(
            "empty",
            "the empty case".into(),
            &raw,
            &config(),
            Duration::ZERO,
            (0, 100),
            false,
        );
        let mut report = stub_report();
        report.scenarios[0].outcome = Outcome::Measured(vec![case]);
        report
    }

    #[test]
    fn gpu_time_decides_the_verdict_and_readback_is_reported_apart() {
        let report = slow_gpu_report();
        // 2.4 µs to submission, 9 ms on the GPU: over the target.
        assert_eq!(report.overall().verdict, Verdict::Fail);

        let text = report.render_text();
        let row = |label: &str, p50: &str| {
            let line = text
                .lines()
                .find(|l| l.trim_start().starts_with(label))
                .unwrap_or_else(|| panic!("no row {label:?} in:\n{text}"));
            assert!(line.contains(p50), "{line}");
        };
        row("keystroke-to-submit", "2.4");
        row("render CPU (scene build + GPU submission)", "0.3");
        row("scene build", "0.2");
        row("GPU submission", "0.1");
        row("GPU wait after submission", "9000.0");
        row("readback (bench artefact)", "5000.0");
        row("keystroke-to-GPU-done (submit + GPU wait)", "9002.4");
        // What is measured after the submission comes after the line that says so.
        let divider = text.find("after the submission:").unwrap();
        assert!(text.find("    GPU submission").unwrap() < divider);
        assert!(divider < text.find("  GPU wait after submission").unwrap());
        for needle in [
            "verdict: FAIL (keystroke-to-GPU-done p99 9002.4 µs, target < 8000.0 µs)",
            "  native-typing          empty            100 |        2.4        2.4        2.4 | FAIL       |     9002.4     9002.4",
            "OVERALL: FAIL: keystroke-to-GPU-done p99 < 8 ms missed in 1 of 1 measured cases (native-typing/empty)",
        ] {
            assert!(text.contains(needle), "missing {needle:?} in:\n{text}");
        }

        let markdown = report.render_markdown();
        for needle in [
            "| native-typing | empty | 100 | 2.4 | 2.4 | 2.4 | 2.4 | 2.4 | FAIL |",
            "| native-typing | empty | 9000.0 / 9000.0 | 9002.4 / 9002.4 | 5000.0 / 5000.0 |",
            "| native-typing | empty | 2.0 / 2.0 | 0.1 / 0.1 | 0.3 / 0.3 | 0.2 / 0.2 | 0.1 / 0.1 | - | - |",
        ] {
            assert!(markdown.contains(needle), "missing {needle:?} in:\n{markdown}");
        }

        let json = Json::parse(&report.render_json()).unwrap();
        let case = &json.get("scenarios").and_then(Json::as_array).unwrap()[0]
            .get("cases")
            .and_then(Json::as_array)
            .unwrap()[0];
        let p99 = |part: &str| {
            case.get(part)
                .and_then(|stats| stats.get("p99_ns"))
                .and_then(Json::as_u64)
        };
        assert_eq!(case.get("verdict").and_then(Json::as_str), Some("FAIL"));
        assert_eq!(
            json.get("verdict_metric").and_then(Json::as_str),
            Some("keystroke_to_gpu_done")
        );
        assert_eq!(p99("keystroke_to_submit"), Some(2_400));
        assert_eq!(p99("render_cpu"), Some(300));
        assert_eq!(p99("scene_build"), Some(180));
        assert_eq!(p99("gpu_submit"), Some(110));
        assert_eq!(p99("gpu_wait"), Some(9_000_000));
        assert_eq!(p99("readback"), Some(5_000_000));
        assert_eq!(p99("keystroke_to_gpu_done"), Some(9_002_400));
    }

    #[test]
    fn require_lisp_needs_every_selected_lisp_scenario_measured() {
        let report = report();
        // lisp-command measured, lisp-in-loop-typing unavailable.
        assert!(!lisp_requirement_met(&report.scenarios));
        assert!(lisp_requirement_met(&report.scenarios[..2]));
        // Only scenarios that do not need Lisp.
        assert!(!lisp_requirement_met(&report.scenarios[..1]));
        assert!(!lisp_requirement_met(&[]));
    }
}
