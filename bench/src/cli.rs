//! Command-line parsing. Hand-written: the option set is small and fixed.

use std::time::Duration;

use crate::scenarios::{Config, ScenarioKind};

pub const USAGE: &str = "\
edom-bench: keystroke latency and Lisp GC pauses, headless

Keystroke-to-GPU-done is the time from a key chord entering the core to the GPU having
finished its frame: dispatch + pump + scene build + GPU submission (keystroke-to-submit, the
CPU part) + the wait for the GPU. The verdict uses its p99. The readback of the frame is a
bench artefact, measured after that and in no total.

USAGE: edom-bench [OPTIONS]

  --keys <N>            measured keystrokes per case (default 10000)
  --warmup <N>          unrecorded keystrokes before them (default 1000)
  --frame <WxH>         frame size in pixels (default 2560x1600)
  --scenario <NAME>     run only this scenario; repeatable. One of native-typing,
                        lisp-command, lisp-in-loop-typing, fake-peer, advice-hooks,
                        keymap-layers, prompt-annotations, progress, large-syntax,
                        overlays (default: all)
  --target-ms <MS>      a case passes when its keystroke-to-GPU-done p99 is below this
                        (default 8)
  --budget-ms <MS>      invoke budget given to the Lisp host (default 4)
  --prefill-lines <N>   lines in the pre-filled buffer (default 10000)
  --pace-us <US>        sleep between keystrokes, outside the timed region (default 0)
  --command-every <N>   typed characters between Lisp-bound keys (default 20)
  --fake-delays-ms <L>  comma-separated per-command delays of the fake peer (default 0,1,20)
  --require-lisp        exit 1 unless every selected scenario that needs the real Lisp
                        runtime was measured (and at least one was selected)
  --quick               small run for CI: 300 keys, 30 warm-up, 500 pre-filled lines,
                        a 2,000-line file for large-syntax and 500 files for
                        prompt-annotations (250,000 and 50,000 otherwise)
  --markdown            print a section for docs/design/measurements.md
  --json                print one JSON object
  -h, --help            print this help

The repository root (for starting the Lisp runtime) is $EDOM_ROOT, or the nearest
directory above the current one that contains lisp/runtime.
Exit status: 0 on a completed run whatever the verdict, 1 with --require-lisp when Lisp
was not measured, 2 on a usage error.
";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Text,
    Markdown,
    Json,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Options {
    /// Scenario settings. `root` is left for the caller to fill in.
    pub config: Config,
    /// Scenarios to run, in canonical order, without duplicates.
    pub scenarios: Vec<ScenarioKind>,
    pub format: Format,
    pub require_lisp: bool,
    pub quick: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    Run(Options),
    Help,
}

fn number<T: std::str::FromStr>(flag: &str, value: &str) -> Result<T, String> {
    value
        .parse()
        .map_err(|_| format!("{flag}: {value:?} is not a valid number"))
}

fn positive(flag: &str, value: &str) -> Result<usize, String> {
    match number::<usize>(flag, value)? {
        0 => Err(format!("{flag} must be at least 1")),
        n => Ok(n),
    }
}

/// Milliseconds, fractions allowed (`0.5`).
fn millis(flag: &str, value: &str) -> Result<Duration, String> {
    let ms: f64 = number(flag, value)?;
    if !ms.is_finite() || ms < 0.0 || ms > 3_600_000.0 {
        return Err(format!("{flag}: {value:?} is out of range"));
    }
    Ok(Duration::from_secs_f64(ms / 1000.0))
}

fn frame_size(flag: &str, value: &str) -> Result<(u32, u32), String> {
    let bad = || format!("{flag}: {value:?} is not WIDTHxHEIGHT");
    let (w, h) = value.split_once(['x', 'X']).ok_or_else(bad)?;
    let (w, h): (u32, u32) = (w.parse().map_err(|_| bad())?, h.parse().map_err(|_| bad())?);
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > 256 * 1024 * 1024 {
        return Err(format!("{flag}: {value:?} is not a usable frame size"));
    }
    Ok((w, h))
}

/// Parse the arguments after the program name.
pub fn parse<I, S>(args: I) -> Result<Command, String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let defaults = Config::default();
    let mut keys = None;
    let mut warmup = None;
    let mut prefill_lines = None;
    let mut config = defaults.clone();
    let mut selected: Vec<ScenarioKind> = Vec::new();
    let mut format = Format::Text;
    let mut require_lisp = false;
    let mut quick = false;

    let mut args = args.into_iter().map(Into::into);
    while let Some(arg) = args.next() {
        // Accept both `--flag value` and `--flag=value`.
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => {
                (flag.to_owned(), Some(value.to_owned()))
            }
            _ => (arg.clone(), None),
        };
        let mut value = || -> Result<String, String> {
            inline
                .clone()
                .or_else(|| args.next())
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        let mut set_format = |new: Format| -> Result<(), String> {
            if format != Format::Text && format != new {
                return Err("--markdown and --json cannot be combined".to_owned());
            }
            format = new;
            Ok(())
        };
        match flag.as_str() {
            "--keys" => keys = Some(positive(&flag, &value()?)?),
            "--warmup" => warmup = Some(number::<usize>(&flag, &value()?)?),
            "--prefill-lines" => prefill_lines = Some(number::<usize>(&flag, &value()?)?),
            "--frame" => config.frame = frame_size(&flag, &value()?)?,
            "--scenario" => {
                let name = value()?;
                let kind = ScenarioKind::parse(&name).ok_or_else(|| {
                    let known: Vec<&str> = ScenarioKind::ALL.iter().map(|k| k.name()).collect();
                    format!(
                        "unknown scenario {name:?}; expected one of {}",
                        known.join(", ")
                    )
                })?;
                selected.push(kind);
            }
            "--target-ms" => {
                config.target = millis(&flag, &value()?)?;
                if config.target.is_zero() {
                    return Err(format!("{flag} must be above 0"));
                }
            }
            "--budget-ms" => config.budget = millis(&flag, &value()?)?,
            "--pace-us" => config.pace = Duration::from_micros(number(&flag, &value()?)?),
            "--command-every" => config.command_every = positive(&flag, &value()?)?,
            "--fake-delays-ms" => {
                let list = value()?;
                config.fake_delays = list
                    .split(',')
                    .map(|item| millis(&flag, item.trim()))
                    .collect::<Result<_, _>>()?;
            }
            "--require-lisp" | "--quick" | "--markdown" | "--json" | "-h" | "--help"
                if inline.is_some() =>
            {
                return Err(format!("{flag} takes no value"));
            }
            "--require-lisp" => require_lisp = true,
            "--quick" => quick = true,
            "--markdown" => set_format(Format::Markdown)?,
            "--json" => set_format(Format::Json)?,
            "-h" | "--help" => return Ok(Command::Help),
            other => return Err(format!("unknown argument {other:?}")),
        }
    }

    // `--quick` only changes defaults; explicit values win wherever they appear.
    let (quick_keys, quick_warmup, quick_lines) = (300, 30, 500);
    config.keys = keys.unwrap_or(if quick { quick_keys } else { defaults.keys });
    config.warmup = warmup.unwrap_or(if quick { quick_warmup } else { defaults.warmup });
    config.prefill_lines = prefill_lines.unwrap_or(if quick {
        quick_lines
    } else {
        defaults.prefill_lines
    });
    if quick {
        config.large_lines = 2_000;
        config.prompt_files = 500;
    }

    let scenarios = ScenarioKind::ALL
        .into_iter()
        .filter(|kind| selected.is_empty() || selected.contains(kind))
        .collect();
    Ok(Command::Run(Options {
        config,
        scenarios,
        format,
        require_lisp,
        quick,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(args: &[&str]) -> Options {
        match parse(args.iter().copied()) {
            Ok(Command::Run(options)) => options,
            other => panic!("expected a run, got {other:?}"),
        }
    }

    fn error(args: &[&str]) -> String {
        parse(args.iter().copied()).expect_err("a usage error")
    }

    // spec: engine/rendering#R57
    #[test]
    fn defaults() {
        let options = run(&[]);
        assert_eq!(options.config, Config::default());
        assert_eq!(options.config.keys, 10_000);
        assert_eq!(options.config.warmup, 1_000);
        assert_eq!(options.config.frame, (2560, 1600));
        assert_eq!(options.config.target, Duration::from_millis(8));
        assert_eq!(options.config.budget, Duration::from_millis(4));
        assert_eq!(options.scenarios, ScenarioKind::ALL);
        assert_eq!(options.format, Format::Text);
        assert!(!options.require_lisp && !options.quick);
    }

    #[test]
    fn every_option_is_read() {
        let options = run(&[
            "--keys",
            "500",
            "--warmup=0",
            "--frame",
            "800x600",
            "--target-ms",
            "2.5",
            "--budget-ms=1",
            "--prefill-lines",
            "42",
            "--pace-us",
            "150",
            "--command-every",
            "7",
            "--fake-delays-ms",
            "0, 0.5,30",
            "--require-lisp",
            "--json",
        ]);
        let config = &options.config;
        assert_eq!((config.keys, config.warmup), (500, 0));
        assert_eq!(config.frame, (800, 600));
        assert_eq!(config.target, Duration::from_micros(2_500));
        assert_eq!(config.budget, Duration::from_millis(1));
        assert_eq!(config.prefill_lines, 42);
        assert_eq!(config.pace, Duration::from_micros(150));
        assert_eq!(config.command_every, 7);
        assert_eq!(
            config.fake_delays,
            [
                Duration::ZERO,
                Duration::from_micros(500),
                Duration::from_millis(30)
            ]
        );
        assert!(options.require_lisp);
        assert_eq!(options.format, Format::Json);
    }

    #[test]
    fn scenarios_are_repeatable_deduplicated_and_ordered() {
        let options = run(&[
            "--scenario",
            "fake-peer",
            "--scenario=native-typing",
            "--scenario",
            "fake-peer",
        ]);
        assert_eq!(
            options.scenarios,
            [ScenarioKind::NativeTyping, ScenarioKind::FakePeer]
        );
        assert!(error(&["--scenario", "typing"]).contains("unknown scenario"));
    }

    #[test]
    fn quick_changes_defaults_but_explicit_values_win() {
        let options = run(&["--quick"]);
        assert!(options.quick);
        assert_eq!(
            (
                options.config.keys,
                options.config.warmup,
                options.config.prefill_lines
            ),
            (300, 30, 500)
        );
        for args in [["--quick", "--keys", "77"], ["--keys", "77", "--quick"]] {
            let options = run(&args);
            assert_eq!((options.config.keys, options.config.warmup), (77, 30));
        }
    }

    #[test]
    fn output_formats_are_exclusive() {
        assert_eq!(run(&["--markdown"]).format, Format::Markdown);
        assert_eq!(run(&["--json", "--json"]).format, Format::Json);
        assert!(error(&["--json", "--markdown"]).contains("cannot be combined"));
    }

    #[test]
    fn help_wins() {
        assert_eq!(parse(["--keys", "5", "--help"]), Ok(Command::Help));
        assert_eq!(parse(["-h"]), Ok(Command::Help));
        for flag in [
            "--keys",
            "--warmup",
            "--frame",
            "--scenario",
            "--target-ms",
            "--budget-ms",
            "--require-lisp",
            "--quick",
            "--markdown",
            "--json",
        ] {
            assert!(USAGE.contains(flag), "{flag} is not documented");
        }
    }

    #[test]
    fn bad_input_is_rejected_with_the_flag_named() {
        assert!(error(&["--keys"]).contains("--keys needs a value"));
        assert!(error(&["--keys", "0"]).contains("at least 1"));
        assert!(error(&["--keys", "many"]).contains("--keys"));
        assert!(error(&["--warmup", "-1"]).contains("--warmup"));
        assert!(error(&["--frame", "800"]).contains("WIDTHxHEIGHT"));
        assert!(error(&["--frame", "0x600"]).contains("usable"));
        assert!(error(&["--frame", "axb"]).contains("WIDTHxHEIGHT"));
        assert!(error(&["--target-ms", "0"]).contains("above 0"));
        assert!(error(&["--target-ms", "-3"]).contains("out of range"));
        assert!(error(&["--budget-ms", "nan"]).contains("--budget-ms"));
        assert!(error(&["--fake-delays-ms", "1,,2"]).contains("--fake-delays-ms"));
        assert!(error(&["--quick=yes"]).contains("takes no value"));
        assert!(error(&["--frobnicate"]).contains("unknown argument"));
        assert!(error(&["extra"]).contains("unknown argument"));
    }
}
