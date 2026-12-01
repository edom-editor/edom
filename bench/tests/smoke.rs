//! End-to-end smoke test: run the `edom-bench` binary with `--quick` and check that the report
//! is complete. Every scenario must be present, either measured or unavailable with a reason,
//! whatever state the Lisp host and the renderer are in.

use std::process::{Command, Output};

use edom_bench::json::Json;
use edom_bench::report::scenario_names;

fn bench(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_edom-bench"))
        .args(args)
        .output()
        .expect("edom-bench runs")
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("UTF-8 output")
}

#[test]
fn quick_json_run_is_complete_and_exits_zero() {
    let output = bench(&["--quick", "--frame", "320x200", "--json"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json = Json::parse(stdout(&output).trim()).expect("stdout is one JSON object");

    let machine = json.get("machine").expect("machine");
    for field in ["utc", "os", "cpu", "rustc", "profile", "commit"] {
        let value = machine.get(field).and_then(Json::as_str);
        assert!(value.is_some_and(|v| !v.is_empty()), "machine.{field}");
    }
    let config = json.get("config").expect("config");
    assert_eq!(config.get("keys").and_then(Json::as_u64), Some(300));
    assert_eq!(config.get("frame_width").and_then(Json::as_u64), Some(320));
    assert_eq!(config.get("quick"), Some(&Json::Bool(true)));
    assert!(json
        .get("renderer")
        .and_then(|r| r.get("available"))
        .is_some());

    let scenarios = json
        .get("scenarios")
        .and_then(Json::as_array)
        .expect("scenarios");
    let names: Vec<&str> = scenarios
        .iter()
        .map(|s| s.get("name").and_then(Json::as_str).expect("name"))
        .collect();
    assert_eq!(names, scenario_names(), "every scenario is present");

    for scenario in scenarios {
        let name = scenario.get("name").and_then(Json::as_str).unwrap();
        let cases = scenario
            .get("cases")
            .and_then(Json::as_array)
            .expect("cases");
        match scenario.get("status").and_then(Json::as_str) {
            Some("unavailable") => {
                let reason = scenario.get("reason").and_then(Json::as_str);
                assert!(
                    reason.is_some_and(|r| !r.is_empty()),
                    "{name} has no reason"
                );
                assert!(cases.is_empty());
            }
            Some("measured") => {
                assert!(!cases.is_empty(), "{name} is measured without cases");
                for case in cases {
                    let verdict = case.get("verdict").and_then(Json::as_str).unwrap();
                    assert!(["PASS", "FAIL", "INCOMPLETE"].contains(&verdict));
                    for part in ["keystroke_to_submit", "dispatch", "pump"] {
                        let stats = case.get(part).unwrap_or_else(|| panic!("{name}: {part}"));
                        let count = stats.get("count").and_then(Json::as_u64).unwrap();
                        assert!(count > 0, "{name}: {part} has no samples");
                        let p50 = stats.get("p50_ns").and_then(Json::as_u64).unwrap();
                        let p99 = stats.get("p99_ns").and_then(Json::as_u64).unwrap();
                        let max = stats.get("max_ns").and_then(Json::as_u64).unwrap();
                        assert!(p50 <= p99 && p99 <= max, "{name}: {part}");
                    }
                    // The render stage is either measured or explained.
                    let measured = |part: &str| case.get(part).is_some_and(|r| *r != Json::Null);
                    let rendered = measured("render_cpu");
                    let explained = case
                        .get("render_unavailable")
                        .and_then(Json::as_str)
                        .is_some();
                    assert!(rendered != explained, "{name}: render stage");
                    // With a renderer, every frame is also completed and read back, and those
                    // times are reported beside the headline, not inside it. The gate's
                    // scenarios run through the engine, which renders but reads nothing back
                    // (decision 0115): for them the GPU parts are not asked for.
                    let through_engine = !scenario_names()[..4].contains(&name);
                    for part in [
                        "scene_build",
                        "gpu_submit",
                        "gpu_wait",
                        "readback",
                        "keystroke_to_gpu_done",
                    ] {
                        if through_engine {
                            continue;
                        }
                        assert_eq!(measured(part), rendered, "{name}: {part}");
                    }
                    if rendered && !through_engine {
                        let p50 = |part: &str| {
                            case.get(part)
                                .and_then(|stats| stats.get("p50_ns"))
                                .and_then(Json::as_u64)
                                .unwrap()
                        };
                        assert!(
                            p50("keystroke_to_gpu_done") >= p50("keystroke_to_submit"),
                            "{name}: GPU-done is submit plus a wait"
                        );
                        assert!(
                            p50("keystroke_to_submit") >= p50("render_cpu"),
                            "{name}: the headline contains the render CPU stage"
                        );
                    }
                }
            }
            other => panic!("{name}: unexpected status {other:?}"),
        }
    }

    // Native typing needs nothing but the core, so it is always measured, with all its keys.
    let native = &scenarios[0];
    assert_eq!(
        native.get("status").and_then(Json::as_str),
        Some("measured")
    );
    let cases = native.get("cases").and_then(Json::as_array).unwrap();
    assert_eq!(cases.len(), 2);
    for case in cases {
        let count = case
            .get("keystroke_to_submit")
            .unwrap()
            .get("count")
            .and_then(Json::as_u64);
        assert_eq!(count, Some(300));
    }

    let verdict = json
        .get("overall")
        .and_then(|o| o.get("verdict"))
        .and_then(Json::as_str)
        .expect("overall verdict");
    assert!(["PASS", "FAIL", "INCOMPLETE"].contains(&verdict));
}

#[test]
fn quick_text_run_names_every_scenario_and_ends_with_a_verdict() {
    let output = bench(&["--quick", "--frame", "320x200"]);
    assert_eq!(output.status.code(), Some(0));
    let text = stdout(&output);
    for name in scenario_names() {
        assert!(
            text.contains(&format!("scenario {name}:")),
            "{name} missing"
        );
    }
    assert!(text.contains("OVERALL: "));
    assert!(text.contains("320x200 pixels"));
    for needle in [
        "edom-bench: keystroke-to-submit latency, headless",
        "render CPU (scene build + GPU submission)",
        "after the submission:",
        "GPU wait after submission",
        "readback (bench artefact)",
        "keystroke-to-GPU-done (submit + GPU wait)",
        "OVERALL: ",
    ] {
        assert!(text.contains(needle), "missing {needle:?}");
    }
    // The test profile is a debug build, and the report must say so.
    if cfg!(debug_assertions) {
        assert!(text.contains("WARNING: DEBUG BUILD"));
    }
}

#[test]
fn markdown_run_of_selected_scenarios() {
    let output = bench(&[
        "--quick",
        "--frame=64x64",
        "--markdown",
        "--scenario",
        "native-typing",
        "--scenario",
        "fake-peer",
    ]);
    assert_eq!(output.status.code(), Some(0));
    let text = stdout(&output);
    assert!(text.starts_with("## 20"), "{text}");
    assert!(text.contains("| native-typing | empty | 300 |"));
    assert!(text.contains("| fake-peer |"));
    assert!(!text.contains("lisp-command"));
    assert!(text.contains("What is and is not measured:"));
    assert!(text.contains("Keystroke-to-submit latency (µs), the CPU part;"));
    assert!(text.contains("| Readback (bench artefact) |"));
}

// spec: engine/rendering#R57
#[test]
fn exit_codes() {
    // No scenario that needs Lisp is selected, so --require-lisp cannot be satisfied.
    let output = bench(&[
        "--quick",
        "--frame",
        "64x64",
        "--keys",
        "20",
        "--warmup",
        "0",
        "--scenario",
        "native-typing",
        "--require-lisp",
    ]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stdout(&output).contains("OVERALL: "),
        "the report is still printed"
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("--require-lisp"));

    let output = bench(&["--no-such-flag"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());

    let output = bench(&["--help"]);
    assert_eq!(output.status.code(), Some(0));
    assert!(stdout(&output).contains("USAGE: edom-bench"));
}
