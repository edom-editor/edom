//! Prompts outside commands (from a hook function and from an init file while it loads),
//! `read-passwd`, `read-file-name`, and the interactive codes `f`, `c` and `r` (decisions
//! 0094, 0095), and describe-symbol's facets (0098), end to end with the real Racket runtime
//! and `fixtures/lisp-readers.rkt` loaded as an init file.

use std::time::{Duration, Instant};

use edom_integration::{press, repo_root, type_text};
use edom_lisp_host::{HostConfig, InvokeOutcome, Session, SessionOutcome};

const FILE: &str = "tests/integration/fixtures/lisp-readers.rkt";
const ASKS: &str = "tests/integration/fixtures/lisp-init-asks.rkt";

fn config(files: &[&str]) -> HostConfig {
    let root = repo_root();
    let mut config = HostConfig::new(&root);
    config.invoke_budget = Duration::from_secs(30);
    config
        .init_files
        .push(root.join(edom_lisp_host::DEFAULT_INIT));
    for file in files {
        config.init_files.push(root.join(file));
    }
    config
}

fn session() -> Session {
    let mut s = Session::with_lisp(&config(&[FILE]), edom_dist::editor())
        .expect("the Lisp runtime starts (run inside `nix develop`, after `just build-lisp`)");
    s.pump();
    let target = s.editor.create_buffer("*target*");
    s.editor.switch_to_buffer(target).unwrap();
    s
}

fn target_text(s: &Session) -> String {
    let id = s.editor.find_buffer("*target*").unwrap();
    s.editor.buffer(id).unwrap().text()
}

fn prompt(s: &Session) -> Option<String> {
    s.editor.minibuffer().map(|m| m.prompt().to_owned())
}

/// Serve the runtime until `done` holds (or 10 seconds pass).
fn settle(s: &mut Session, done: impl Fn(&Session) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done(s) && Instant::now() < deadline {
        s.send_events();
        s.pump();
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn lisp(outcome: SessionOutcome) -> InvokeOutcome {
    match outcome {
        SessionOutcome::Lisp { outcome, .. } => outcome,
        other => panic!("not a Lisp command: {other:?}"),
    }
}

#[test]
fn a_hook_function_asks_and_gets_its_answer_while_keys_go_on() {
    let mut s = session();
    // The mode's command is native; its hook runs the Lisp function, which asks.
    s.editor
        .run_command_with_args("readers-mode", None, Vec::new());
    settle(&mut s, |s| prompt(s).as_deref() == Some("Why? "));
    assert_eq!(prompt(&s).as_deref(), Some("Why? "));
    type_text(&mut s, "because");
    press(&mut s, "RET");
    assert!(s.editor.minibuffer().is_none());
    settle(&mut s, |s| s.host_ref().unwrap().waiting().is_empty());
    // The function went on with the answer: a command now sees it.
    let mut shown = false;
    for _ in 0..50 {
        let id = s.editor.find_buffer("*target*").unwrap();
        s.editor.switch_to_buffer(id).unwrap();
        assert_eq!(lisp(press(&mut s, "C-c a")), InvokeOutcome::Done);
        if target_text(&s).ends_with("because") {
            shown = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
        s.pump();
    }
    assert!(shown, "{}", target_text(&s));
}

// spec: lisp/runtime#R15
#[test]
fn an_init_file_that_asks_ends_the_handshake_and_loads_the_rest_after_the_answer() {
    let mut s =
        Session::with_lisp(&config(&[ASKS]), edom_dist::editor()).expect("the Lisp runtime starts");
    // The editor runs so that the owner can answer: the prompt is open, ready is not in.
    assert_eq!(prompt(&s).as_deref(), Some("Which theme? "));
    assert!(!s.host().unwrap().is_ready());
    type_text(&mut s, "ember");
    press(&mut s, "RET");
    settle(&mut s, |s| s.host_ref().unwrap().is_ready());
    assert!(s.host().unwrap().is_ready());
    settle(&mut s, |s| s.editor.command("init-asks-show").is_some());
    let target = s.editor.create_buffer("*target*");
    s.editor.switch_to_buffer(target).unwrap();
    assert_eq!(lisp(press(&mut s, "C-c i")), InvokeOutcome::Done);
    assert_eq!(target_text(&s), "ember");
}

// spec: lisp/runtime#R15
#[test]
fn c_g_at_an_init_files_prompt_stops_that_file_and_the_rest_load() {
    let mut s = Session::with_lisp(&config(&[ASKS, FILE]), edom_dist::editor())
        .expect("the Lisp runtime starts");
    assert_eq!(prompt(&s).as_deref(), Some("Which theme? "));
    press(&mut s, "C-g");
    settle(&mut s, |s| s.host_ref().unwrap().is_ready());
    assert!(s.host().unwrap().is_ready());
    settle(&mut s, |s| s.editor.command("readers-password").is_some());
    // The file that quit defined nothing after its prompt; the next file loaded.
    assert!(s.editor.command("init-asks-show").is_none());
    assert!(s.editor.command("readers-password").is_some());
}

#[test]
fn read_passwd_is_not_echoed_nor_kept_and_its_answer_returns() {
    let mut s = session();
    assert!(matches!(
        lisp(press(&mut s, "C-c w")),
        InvokeOutcome::Prompting(_)
    ));
    assert_eq!(prompt(&s).as_deref(), Some("Password: "));
    type_text(&mut s, "hunter2");
    press(&mut s, "RET");
    assert_eq!(target_text(&s), "7");
    // The minibuffer's text and the log's record of the typing were blanked.
    let log = s.editor.message_log();
    assert!(!log.contains("hunter2"), "{log}");
    for name in ["read-passwd", "minibuffer-history", "file-name-history"] {
        assert!(!s
            .editor
            .prompt_history(name)
            .iter()
            .any(|h| h.contains("hunter2")));
    }
}

#[test]
fn the_f_code_reads_an_existing_file_and_c_one_key() {
    let mut s = session();
    let dir = std::env::temp_dir().join(format!("edom-readers-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("here.txt"), "x").unwrap();
    assert!(matches!(
        lisp(press(&mut s, "C-c f")),
        InvokeOutcome::Prompting(_)
    ));
    assert_eq!(prompt(&s).as_deref(), Some("File: "));
    // Replace the input with a file that is not there: asked again.
    let input = s.editor.minibuffer().unwrap().buffer();
    let len = s.editor.buffer(input).unwrap().len_chars();
    for _ in 0..len {
        press(&mut s, "DEL");
    }
    type_text(&mut s, &format!("{}/missing.txt", dir.display()));
    press(&mut s, "RET");
    assert_eq!(s.editor.message(), Some("[No match]"));
    assert_eq!(prompt(&s).as_deref(), Some("File: "));
    for _ in 0.."missing.txt".len() {
        press(&mut s, "DEL");
    }
    type_text(&mut s, "here.txt");
    press(&mut s, "RET");
    assert!(s.editor.minibuffer().is_none());
    assert_eq!(target_text(&s), format!("{}/here.txt", dir.display()));
    std::fs::remove_dir_all(&dir).ok();

    // c: the first key answers.
    let id = s.editor.find_buffer("*target*").unwrap();
    let end = s.editor.buffer(id).unwrap().len_chars();
    s.editor.set_point(id, end).unwrap();
    assert!(matches!(
        lisp(press(&mut s, "C-c c")),
        InvokeOutcome::Prompting(_)
    ));
    type_text(&mut s, "z");
    settle(&mut s, |s| target_text(s).ends_with("zz"));
    assert!(target_text(&s).ends_with("zz"), "{}", target_text(&s));
}

#[test]
fn the_r_code_is_the_visual_selection_and_without_one_an_error() {
    let mut s = session();
    let id = s.editor.find_buffer("*target*").unwrap();
    type_text(&mut s, "hello world");
    s.editor.set_evil(true);
    s.editor.set_point(id, 0).unwrap();
    let outcome = lisp(press(&mut s, "C-c r"));
    assert!(matches!(outcome, InvokeOutcome::Failed(_)), "{outcome:?}");
    press(&mut s, "v");
    press(&mut s, "e");
    assert_eq!(lisp(press(&mut s, "C-c r")), InvokeOutcome::Done);
    assert!(target_text(&s).ends_with("[1 6]"), "{}", target_text(&s));
}

#[test]
fn describe_symbol_of_a_minor_mode_shows_the_command_and_the_setting() {
    let mut s = session();
    // C-h o reads the name in the Lisp half, which passes what it knows back.
    press(&mut s, "C-h o");
    settle(&mut s, |s| s.editor.minibuffer().is_some());
    type_text(&mut s, "readers-mode");
    press(&mut s, "RET");
    settle(&mut s, |s| {
        s.editor
            .help_text()
            .is_some_and(|t| t.contains("readers-mode"))
    });
    let help = s.editor.help_text().unwrap_or_default();
    assert!(help.contains("readers-mode is a native command"), "{help}");
    let rule = help.find('─').expect("a rule between the facets");
    assert!(help[rule..].contains("readers-mode"), "{help}");
}
