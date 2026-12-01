//! What edom's start costs, measured (docs/performance.md): the shell started with a
//! script that quits at once and `EDOM_TRACE_STARTUP`, several times in a row, its phases
//! printed; and restoring a session of twenty files into an editor.
//!
//! Ignored: these open a window and print numbers. Run them with `just measure-startup`
//! (release build). Scripted runs read no session, no Keychain and no cookie jar.

#![cfg(target_os = "macos")]

use crate::support;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let dir = std::env::temp_dir().join(format!(
            "edom-startup-{name}-{}-{nanos:08x}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("a temporary directory");
        TempDir(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn checkout() -> PathBuf {
    edom_test_support::repo_root!()
}

/// One start of the window: each phase and when it was reached, in ms since `main`.
fn start(dir: &Path, lisp: bool, files: &[PathBuf]) -> Vec<(String, f64)> {
    let script = dir.join("script.txt");
    std::fs::write(&script, "quit\n").expect("the script is written");
    let mut command = Command::new(env!("CARGO_BIN_EXE_edom-shell"));
    command.env("EDOM_TRACE_STARTUP", "1");
    if lisp {
        command.env("EDOM_ROOT", checkout());
    } else {
        command.arg("--no-lisp");
    }
    let output = support::output(
        command
            .current_dir(std::env::temp_dir())
            .args(["--no-activate", "--web-ephemeral", "--script"])
            .arg(&script)
            .args(files),
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "the shell failed:\n{stderr}");
    stderr
        .lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("startup: ")?;
            let (phase, at) = rest.rsplit_once(" at ")?;
            let ms: f64 = at.trim_end_matches(" ms").parse().ok()?;
            Some((phase.to_owned(), ms))
        })
        .collect()
}

// spec: shell/app#R15
#[test]
#[ignore = "opens a window and prints measurements; run with `just measure-startup`"]
fn measure_startup() {
    let dir = TempDir::new("window");
    let files = vec![checkout().join("engine/src/view.rs")];
    for (lisp, label) in [(true, "with Lisp"), (false, "without Lisp")] {
        for run in 1..=4 {
            let phases = start(&dir.0, lisp, &files);
            let line: Vec<String> = phases
                .iter()
                .map(|(phase, ms)| format!("{phase} {ms:.1}"))
                .collect();
            println!("startup, {label}, run {run}: {}", line.join(" | "));
        }
    }
}

#[test]
#[ignore = "prints measurements; run with `just measure-startup`"]
fn measure_session_restore() {
    use edom_shell::session::{load, SessionOptions, SessionSaver};
    use petra::Editor;
    let dir = TempDir::new("session");
    let path = dir.0.join("session.sexp");
    let sources = [
        "core/src/editor.rs",
        "core/src/tree.rs",
        "core/src/terminal.rs",
        "core/src/web.rs",
        "engine/src/view.rs",
        "engine/src/render.rs",
        "engine/src/leaf.rs",
        "engine/src/boxes.rs",
        "shell/src/app.rs",
        "shell/src/main.rs",
    ];
    let mut editor = Editor::new();
    for workspace in 0..2 {
        if workspace > 0 {
            editor.create_workspace(1);
        }
        for file in sources {
            editor.open_file(checkout().join(file)).expect("a file");
        }
    }
    let options = SessionOptions {
        path: path.clone(),
        save: true,
    };
    let saver = SessionSaver::new(options, &editor);
    saver.finish(&editor);
    let bytes = std::fs::metadata(&path).map_or(0, |m| m.len());
    let mut times = Vec::new();
    for _ in 0..5 {
        let mut fresh = Editor::new();
        let started = Instant::now();
        let _ = load(&mut fresh, &path);
        times.push(started.elapsed());
    }
    times.sort();
    let ms = |d: Duration| d.as_secs_f64() * 1e3;
    println!(
        "session restore, 20 files in 2 workspaces ({bytes} bytes): min {:.2} ms, median {:.2} \
         ms, max {:.2} ms",
        ms(times[0]),
        ms(times[2]),
        ms(times[4])
    );
}

/// The CPU time (user + system, in seconds) of a run of the window that closes itself
/// after `ms`, as `/usr/bin/time` reports it.
fn cpu_of_timed_run(ms: u64, lisp: bool, files: &[PathBuf]) -> f64 {
    let mut command = Command::new("/usr/bin/time");
    command.arg("-p").arg(env!("CARGO_BIN_EXE_edom-shell"));
    // Invisible too; the watch would see `time`, not the shell, so there is none here.
    support::invisible(&mut command);
    if lisp {
        command.env("EDOM_ROOT", checkout());
    } else {
        command.arg("--no-lisp");
    }
    let output = command
        .current_dir(std::env::temp_dir())
        .args(["--no-activate", "--web-ephemeral", "--exit-after-ms"])
        .arg(ms.to_string())
        .args(files)
        .output()
        .expect("the shell starts");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "the shell failed:\n{stderr}");
    let field = |name: &str| -> f64 {
        stderr
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or_else(|| panic!("no {name} in\n{stderr}"))
    };
    field("user ") + field("sys ")
}

/// CPU while nothing happens: the difference between a run of 13 s and one of 3 s, over
/// the 10 s between, as a share of one core. Should be about 0: nothing polls. The Lisp
/// runtime is another process and not counted.
// spec: shell/app#R58
#[test]
#[ignore = "opens a window and prints measurements; run with `just measure-startup`"]
fn measure_idle_cpu() {
    let rust = vec![checkout().join("engine/src/view.rs")];
    for (label, lisp, files) in [
        ("empty, without Lisp", false, Vec::new()),
        ("a Rust file, with Lisp", true, rust),
    ] {
        let short = cpu_of_timed_run(3_000, lisp, &files);
        let long = cpu_of_timed_run(
            std::env::var("EDOM_IDLE_MS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(13_000),
            lisp,
            &files,
        );
        println!(
            "idle CPU, {label}: {short:.2} s in 3 s, {long:.2} s in 13 s: {:.2} % of a core \
             while idle",
            (long - short) / 10.0 * 100.0
        );
    }
}
