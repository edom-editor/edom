//! Hooks and services in every language end to end with the real Racket runtime (package
//! model step 8, spec/packages/model.md R15, R19, R80 to R84): a hook the control Lisp
//! defines and runs, heard in the control Lisp and Elisp; a native package's hook (tally's)
//! heard from both; Elisp's `add-hook` of the core's hooks; a Lisp annotator answered
//! later, the prompt drawn without it first; services pushed ahead of time; and the guarded
//! package (in the sandbox) that hears another's hook only with a `hook` grant, never runs
//! it, never hears an owner-only hook, and answers a service only with a `service` grant.

use std::time::{Duration, Instant};

use edom_core::{Grant, GrantKind, WireError};
use edom_integration::{press, repo_root, type_text};
use edom_lisp_host::{HostConfig, InvokeOutcome, Session, SessionOutcome};

/// The guarded package, as the host names it: its principal.
const PKG: &str = "tests/integration/fixtures/hooks-package.rkt";

fn session() -> Session {
    let root = repo_root();
    let mut config = HostConfig::new(&root);
    config.init_files = vec![
        root.join(edom_lisp_host::DEFAULT_INIT),
        root.join("tests/integration/fixtures/hooks-services.rkt"),
        root.join("tests/integration/fixtures/hooks-elisp.rkt"),
    ];
    config.invoke_budget = Duration::from_millis(300);
    config.packages = vec![root.join(PKG)];
    // Guarded packages run only in the sandbox (spec/security/principals.md#R70).
    config.sandbox = Some(edom_integration::test_sandbox("hooks-services", &[]));
    let mut s = Session::with_lisp(&config, edom_dist::editor_with(vec![edom_tally::package()]))
        .expect(
            "the Lisp runtime starts (run inside `nix develop`, after `just build-lisp` and \
             `just fetch-elisp`)",
        );
    settle(&mut s);
    s
}

/// Pump until the runtimes' answers to what they asked, and the hooks' runs, have come.
fn settle(s: &mut Session) {
    for _ in 0..60 {
        s.pump();
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Run command `name` as the owner's menu would, wait until it has finished, and let the
/// hooks it ran run.
fn run(session: &mut Session, name: &str) -> Result<(), WireError> {
    let deadline = Instant::now() + Duration::from_secs(30);
    let result = match session.run_command(name, None) {
        SessionOutcome::Lisp {
            outcome: InvokeOutcome::Done,
            ..
        } => Ok(()),
        SessionOutcome::Lisp {
            outcome: InvokeOutcome::Failed(error),
            ..
        } => Err(error),
        SessionOutcome::Lisp {
            outcome: InvokeOutcome::Background(id),
            ..
        } => loop {
            if let Some((_, result)) = session.pump().into_iter().find(|(done, _)| *done == id) {
                break result;
            }
            assert!(Instant::now() < deadline, "{name} never finished");
            std::thread::sleep(Duration::from_millis(1));
        },
        SessionOutcome::Core(edom_core::KeyOutcome::Ran { .. }) => Ok(()),
        SessionOutcome::Core(edom_core::KeyOutcome::Failed { error, .. }) => Err(error),
        other => panic!("{name} did not run: {other:?}"),
    };
    settle(session);
    result
}

/// What command `name` inserts at the end of the buffer.
fn inserted(s: &mut Session, name: &str) -> String {
    let before = s.editor.text().chars().count();
    run(s, name).unwrap();
    s.editor.text().chars().skip(before).collect()
}

/// A grant of `kind` (by its name, `hook` or `service`) to the guarded package.
fn grant(s: &mut Session, kind: &str, target: &str) {
    let kind = GrantKind::parse(kind).unwrap_or_else(|| panic!("no grant kind {kind}"));
    s.editor.grant(Grant::new(PKG, kind, target), true);
}

// spec: packages/model#R80, packages/model#R81
#[test]
fn a_hook_the_control_lisp_defines_and_runs_is_heard_in_every_language() {
    let mut s = session();
    let info = s
        .editor
        .event("owner-ping-functions")
        .expect("a hook of the registry");
    assert_eq!(info.args, ["word"]);
    run(&mut s, "owner-ping").unwrap();
    assert_eq!(inserted(&mut s, "owner-heard"), "ping;");
    assert!(
        inserted(&mut s, "el-hooks-report").ends_with("/ping"),
        "Elisp heard it too: {}",
        s.editor.text()
    );
}

// spec: packages/model#R80
#[test]
fn a_native_packages_hook_is_heard_from_the_control_lisp_and_elisp() {
    let mut s = session();
    type_text(&mut s, "three little words");
    run(&mut s, "tally-words").unwrap();
    assert_eq!(inserted(&mut s, "owner-heard"), "tally 3;");
    assert!(
        inserted(&mut s, "el-hooks-report").contains("/3/"),
        "{}",
        s.editor.text()
    );
    let help = s
        .editor
        .describe_hook_page("tally-counted-functions")
        .unwrap();
    assert!(
        help.text().contains("tally") && help.text().contains("words"),
        "describe-variable says what it carries: {}",
        help.text()
    );
}

// spec: packages/model#R80
#[test]
fn elisps_add_hook_of_a_hook_the_core_runs_goes_to_the_core() {
    let mut s = session();
    let functions = s.editor.hook_functions("kill-buffer-hook");
    assert!(
        functions.iter().any(|f| f.contains("hooks-elisp")),
        "{functions:?}"
    );
    let id = s.editor.create_buffer("doomed");
    s.editor.remove_buffer(id).unwrap();
    settle(&mut s);
    assert!(
        inserted(&mut s, "el-hooks-report").starts_with("1/"),
        "a normal hook's function is called with no arguments: {}",
        s.editor.text()
    );
}

// spec: packages/model#R82
#[test]
fn a_lisp_annotator_answers_later_and_the_prompt_draws_without_it_first() {
    let mut s = session();
    press(&mut s, "M-x");
    type_text(&mut s, "owner-pin");
    let first = s.editor.candidate_annotation(0);
    assert_eq!(
        first, None,
        "nothing waits for the runtime: drawn without it"
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        s.pump();
        if s.editor.candidate_annotation(0).as_deref() == Some("<owner-ping>") {
            break;
        }
        assert!(Instant::now() < deadline, "the annotation never came");
        std::thread::sleep(Duration::from_millis(2));
    }
}

// spec: packages/model#R15
#[test]
fn a_service_the_core_asks_while_drawing_is_answered_from_lisp_only_by_pushed_data() {
    let mut s = session();
    let log = s.editor.message_log();
    assert!(
        log.contains("provide-service \"mode-name\" rejected: not-sync"),
        "{log}"
    );
    run(&mut s, "owner-push").unwrap();
    let buffer = s.editor.current_buffer();
    assert_eq!(s.editor.buffer_mode_name(buffer), "Owl");
    assert!(
        s.editor
            .url_keywords()
            .contains(&("ow".to_owned(), "https://owl.example/?q=%s".to_owned())),
        "{:?}",
        s.editor.url_keywords()
    );
}

// spec: packages/model#R83
#[test]
fn a_guarded_package_hears_another_principals_hook_only_with_a_hook_grant() {
    let mut s = session();
    // Its own hook, heard and run.
    run(&mut s, "toy-hk-run-own").unwrap();
    assert_eq!(inserted(&mut s, "toy-hk-got"), "own;");
    // The owner's hook: refused without a grant.
    run(&mut s, "toy-hk-hear-owner").unwrap();
    let log = s.editor.message_log();
    assert!(
        log.contains("may hear only its own hooks and the core's"),
        "{log}"
    );
    run(&mut s, "owner-ping").unwrap();
    assert_eq!(inserted(&mut s, "toy-hk-got"), "own;");
    // Granted: heard, and its function runs as the package.
    grant(&mut s, "hook", "owner-ping-functions");
    run(&mut s, "toy-hk-hear-owner").unwrap();
    run(&mut s, "owner-ping").unwrap();
    assert_eq!(inserted(&mut s, "toy-hk-got"), "own;owner ping;");
}

// spec: packages/model#R19
#[test]
fn only_a_hooks_owner_and_the_owners_code_run_it() {
    let mut s = session();
    let error = run(&mut s, "toy-hk-run-owners").unwrap_err();
    assert!(
        error.message.contains("may run only its own hooks"),
        "{error}"
    );
    assert_eq!(
        inserted(&mut s, "owner-heard"),
        "",
        "the owner's hook did not run"
    );
}

// spec: packages/model#R84
#[test]
fn an_owner_only_hook_is_heard_by_no_guarded_code_granted_or_not() {
    let mut s = session();
    grant(&mut s, "hook", "trust-declined-functions");
    run(&mut s, "toy-hk-hear-declined").unwrap();
    let functions = s.editor.hook_functions("trust-declined-functions");
    assert!(functions.is_empty(), "{functions:?}");
    let log = s.editor.message_log();
    assert!(log.contains("only the owner's code hears it"), "{log}");
}

// spec: packages/model#R83
#[test]
fn a_guarded_package_answers_a_service_only_with_a_service_grant() {
    let mut s = session();
    run(&mut s, "toy-hk-provide").unwrap();
    let log = s.editor.message_log();
    assert!(log.contains("a service grant"), "{log}");
    grant(&mut s, "service", "annotate");
    run(&mut s, "toy-hk-provide").unwrap();
    press(&mut s, "M-x");
    type_text(&mut s, "tally-wor");
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        s.pump();
        if s.editor.candidate_annotation(0).as_deref() == Some("toy says") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the package's annotation never came"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}
