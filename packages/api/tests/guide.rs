//! The native package of docs/guide/06-native-package.md (`packages/tally/src/lib.rs`), registered with
//! an editor as a front end registers it, and tested the way a package's own tests are.
//! `tests/integration/tests/guides.rs` checks that the guide's code is this code.

#[path = "../../tally/src/lib.rs"]
mod tally;

use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_api::host::Host;
use edom_core::{Editor, FakeRun, MemProcesses, Value};
use edom_test_support::{keys, type_str};

/// An editor with tally registered, programs faked by `processes`.
fn editor(processes: &Arc<MemProcesses>) -> Editor {
    let mut ed = Editor::new();
    ed.set_process_runner(processes.clone());
    edom_api::host::register(&mut ed, tally::package());
    ed
}

/// Take the jobs' answers until the echo area says `want`.
fn wait_for_message(ed: &mut Editor, want: &str) {
    let start = Instant::now();
    while ed.message() != Some(want) {
        ed.poll_background();
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "never said {want:?}; said {:?}",
            ed.message()
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// A file with `text`, visited.
fn visit(ed: &mut Editor, dir: &std::path::Path, text: &str) -> u64 {
    let path = dir.join("essay.txt");
    std::fs::write(&path, text).unwrap();
    let b = ed.open_file(&path).unwrap();
    ed.switch_to_buffer(b).unwrap();
    b
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("edom-guide-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
}

#[test]
fn tally_words_counts_the_buffer_from_its_key() {
    let processes = Arc::new(MemProcesses::new());
    let mut ed = editor(&processes);
    type_str(&mut ed, "one two three");
    keys(&mut ed, "C-c w");
    assert_eq!(ed.message(), Some("3 words, 1 min to read"));
    let d = ed.describe_key(&"C-c w".parse().unwrap()).unwrap();
    assert_eq!(d.command, "tally-words");
}

// spec: packages/api#R24
#[test]
fn a_setting_is_read_when_used_and_on_set_can_refuse_a_value() {
    let processes = Arc::new(MemProcesses::new());
    let mut ed = editor(&processes);
    type_str(&mut ed, &"word ".repeat(30));
    // The owner sets it: (setopt tally-words-per-minute 10).
    ed.package_set(tally::PACKAGE, "words-per-minute", Value::Int(10))
        .unwrap();
    keys(&mut ed, "C-c w");
    assert_eq!(ed.message(), Some("30 words, 3 min to read"));
    assert!(ed
        .package_set(tally::PACKAGE, "words-per-minute", Value::Int(0))
        .is_err());
    assert_eq!(ed.setting::<i64>("tally-words-per-minute"), Some(10));
}

#[test]
fn tally_file_runs_the_program_in_the_background() {
    let processes = Arc::new(MemProcesses::new());
    processes.program("wc", |command| {
        assert_eq!(command.args[0], "-w");
        FakeRun::prints(format!("      42 {}\n", command.args[1]))
    });
    let mut ed = editor(&processes);
    let dir = temp_dir("tally-file");
    visit(&mut ed, &dir, "not what wc says\n");
    ed.run_command("tally-file", None);
    wait_for_message(&mut ed, "42 words in the file");
    assert_eq!(processes.spawned().len(), 1);
    let _ = std::fs::remove_dir_all(dir);
}

// spec: packages/api#R27, packages/api#R28
#[test]
fn a_program_is_the_owners_to_name() {
    let processes = Arc::new(MemProcesses::new());
    processes.program("gwc", |_| FakeRun::prints("7 x\n"));
    let mut ed = editor(&processes);
    // The manifest's program, and nothing else.
    assert!(ed
        .api()
        .may_run(&edom_api::process::Principal::Core(tally::PACKAGE), "wc"));
    assert!(!ed
        .api()
        .may_run(&edom_api::process::Principal::Core(tally::PACKAGE), "gwc"));
    // The package cannot set a program setting, not even its own.
    assert!(ed
        .api()
        .set_setting("tally-program", Value::Str("gwc".into()))
        .is_err());
    // The owner can, (setopt tally-program "gwc"), and then the package may run it.
    ed.package_set(tally::PACKAGE, "program", Value::Str("gwc".into()))
        .unwrap();
    assert!(ed
        .api()
        .may_run(&edom_api::process::Principal::Core(tally::PACKAGE), "gwc"));
    let dir = temp_dir("tally-owner");
    visit(&mut ed, &dir, "x\n");
    ed.run_command("tally-file", None);
    wait_for_message(&mut ed, "7 words in the file");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_cancelled_job_kills_its_program() {
    let processes = Arc::new(MemProcesses::new());
    processes.program("wc", |_| FakeRun::prints("").held());
    let mut ed = editor(&processes);
    let dir = temp_dir("tally-cancel");
    visit(&mut ed, &dir, "x\n");
    ed.run_command("tally-file", None);
    let jobs = ed.api().progress_reporters();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].message, "Counting words with wc");
    assert!(ed.api().cancel_progress(jobs[0].id));
    wait_for_message(&mut ed, "tally: wc was cancelled");
    assert_eq!(processes.kills(), 1);
    assert!(ed.api().progress_reporters().is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn tally_mode_says_the_words_on_each_save() {
    let processes = Arc::new(MemProcesses::new());
    let mut ed = editor(&processes);
    let dir = temp_dir("tally-mode");
    let b = visit(&mut ed, &dir, "a b c d\n");
    ed.run_command("tally-mode", None);
    assert_eq!(ed.api().mode_on("tally-mode", b), Some(true));
    type_str(&mut ed, "e ");
    ed.run_command("save-buffer", None);
    assert_eq!(ed.message(), Some("5 words, 1 min to read"));
    let _ = std::fs::remove_dir_all(dir);
}

// spec: packages/api#R18
#[test]
fn disabling_the_package_takes_back_what_it_registered() {
    let processes = Arc::new(MemProcesses::new());
    let mut ed = editor(&processes);
    ed.package_disable(tally::PACKAGE).unwrap();
    assert!(ed.command("tally-words").is_none());
    assert!(ed.describe_key(&"C-c w".parse().unwrap()).is_none());
    ed.package_enable(tally::PACKAGE).unwrap();
    assert!(ed.command("tally-words").is_some());
}
