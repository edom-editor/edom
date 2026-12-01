//! Functions of the export registry end to end with the real Racket runtime (decision 0184,
//! spec/packages/model.md R9, R14, R16, R17): the control Lisp's `define-function`, calls by
//! name from the control Lisp, Elisp and Rust, `run-command`'s value, and the guarded
//! package (in the sandbox) that may call another principal's function only with a
//! `function` grant, whose own function runs as it whoever calls it.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use edom_core::{error_kind, Grant, GrantKind, TxnSource, Value, WireError};
use edom_integration::{repo_root, type_text};
use edom_lisp_host::{HostConfig, InvokeOutcome, Session, SessionOutcome};

/// The guarded package, as the host names it: its principal.
const PKG: &str = "tests/integration/fixtures/functions-package.rkt";

fn session() -> Session {
    let root = repo_root();
    let mut config = HostConfig::new(&root);
    config.init_files = vec![
        root.join(edom_lisp_host::DEFAULT_INIT),
        // The examples load s.el as the owner's (elisp-commands.rkt).
        root.join(edom_lisp_host::EXAMPLE_INIT),
        root.join("tests/integration/fixtures/functions.rkt"),
        root.join("tests/integration/fixtures/functions-elisp.rkt"),
    ];
    // A call from one runtime into the other is routed when the session pumps, as a
    // `run-command` of the other's command is (SEC-0150): the calling command goes to the
    // background first, which `run` waits for.
    config.invoke_budget = Duration::from_millis(300);
    config.packages = vec![root.join(PKG)];
    // Guarded packages run only in the sandbox (spec/security/principals.md#R70).
    config.sandbox = Some(edom_integration::test_sandbox("functions", &[]));
    Session::with_lisp(&config, edom_dist::editor_with(vec![edom_tally::package()])).expect(
        "the Lisp runtime starts (run inside `nix develop`, after `just build-lisp` and \
         `just fetch-elisp`)",
    )
}

/// Run command `name` as the owner's menu would and wait until it has finished.
fn run(session: &mut Session, name: &str) -> Result<(), WireError> {
    let deadline = Instant::now() + Duration::from_secs(30);
    match session.run_command(name, None) {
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
                return result;
            }
            assert!(Instant::now() < deadline, "{name} never finished");
            std::thread::sleep(Duration::from_millis(1));
        },
        other => panic!("{name} did not run as a Lisp command: {other:?}"),
    }
}

/// Call function `name` from Rust and pump until its answer comes.
fn call(session: &mut Session, name: &str, args: Vec<Value>) -> Result<Value, WireError> {
    let answer: Arc<Mutex<Option<Result<Value, WireError>>>> = Arc::default();
    let keep = answer.clone();
    session.editor.call_function(name, args, move |_, value| {
        *keep.lock().unwrap() = Some(value)
    });
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(value) = answer.lock().unwrap().take() {
            return value;
        }
        assert!(Instant::now() < deadline, "{name} was never answered");
        session.pump();
        std::thread::sleep(Duration::from_millis(1));
    }
}

// spec: packages/model#R16
#[test]
fn the_control_lisp_calls_a_native_packages_function_by_its_name() {
    let mut s = session();
    type_text(&mut s, "one two three ");
    run(&mut s, "owner-calls-native").unwrap();
    assert_eq!(s.editor.text(), "one two three 3");
}

// spec: packages/model#R9
#[test]
fn run_command_answers_the_commands_value() {
    let mut s = session();
    type_text(&mut s, "a b ");
    run(&mut s, "owner-runs-tally-words").unwrap();
    assert_eq!(s.editor.text(), "a b 2");
}

// spec: packages/model#R14
#[test]
fn rust_calls_a_lisp_function_whose_answer_comes_later() {
    let mut s = session();
    // Nothing on the editor's thread waits for a runtime.
    let error = s
        .editor
        .call_function_sync("owner-greet", vec![Value::Str("Ada".into())])
        .unwrap_err();
    assert_eq!(error.kind, error_kind::NOT_SYNC);
    let answer = call(&mut s, "owner-greet", vec![Value::Str("Ada".into())]);
    assert_eq!(answer, Ok(Value::Str("hi Ada".into())));
}

// spec: packages/model#R16
#[test]
fn a_lisp_functions_edits_are_the_lisps_in_one_undo_step() {
    let mut s = session();
    type_text(&mut s, "x");
    let logged = s.editor.log().len();
    assert_eq!(call(&mut s, "owner-stamp", vec![]), Ok(Value::Int(7)));
    assert_eq!(s.editor.text(), "x[stamp]");
    let new = &s.editor.log()[logged..];
    assert!(!new.is_empty());
    assert!(
        new.iter().all(|txn| txn.source == TxnSource::Lisp),
        "{new:?}"
    );
    s.editor.undo();
    assert_eq!(
        s.editor.text(),
        "x",
        "one undo step takes the function's edits back"
    );
}

// spec: packages/model#R16
#[test]
fn the_owners_control_lisp_calls_an_approved_elisp_librarys_function() {
    let mut s = session();
    run(&mut s, "owner-calls-elisp").unwrap();
    assert_eq!(s.editor.text(), "foo_bar");
}

// spec: packages/model#R16
#[test]
fn elisp_finds_the_registrys_functions_through_symbol_function() {
    let mut s = session();
    type_text(&mut s, "w w ");
    run(&mut s, "fn-elisp-calls-registry").unwrap();
    assert_eq!(s.editor.text(), "w w hi el2.");
}

#[test]
fn a_name_nothing_defines_is_unbound_when_the_call_runs() {
    let mut s = session();
    let error = run(&mut s, "owner-calls-nothing").unwrap_err();
    assert!(
        error
            .message
            .contains("no-such-function-anywhere: unbound identifier"),
        "{error}"
    );
}

// spec: packages/model#R17
#[test]
fn a_package_without_a_function_grant_calls_no_other_principals_function() {
    let mut s = session();
    type_text(&mut s, "w ");
    for command in ["toy-fn-calls-owner", "toy-fn-calls-native"] {
        let error = run(&mut s, command).unwrap_err();
        assert_eq!(
            error.kind,
            edom_core::grants::NOT_GRANTED,
            "{command}: {error}"
        );
        assert!(error.message.contains("may not call"), "{error}");
    }
    assert_eq!(s.editor.text(), "w ", "nothing of a refused call ran");
    // Its own function needs no grant.
    run(&mut s, "toy-fn-calls-own").unwrap();
    assert_eq!(s.editor.text(), "w 42");
    // Granted, it calls the native function, and the owner's in his runtime.
    s.editor
        .grant(Grant::new(PKG, GrantKind::Function, "tally-count"), true);
    s.editor
        .grant(Grant::new(PKG, GrantKind::Function, "owner-greet"), true);
    run(&mut s, "toy-fn-calls-native").unwrap();
    run(&mut s, "toy-fn-calls-owner").unwrap();
    assert_eq!(s.editor.text(), "w 422hi pkg");
}

// spec: packages/model#R16
#[test]
fn the_owners_call_of_a_packages_function_runs_as_the_package() {
    let mut s = session();
    let before = s.editor.current_buffer();
    s.editor.create_buffer("*other*");
    // The function edits as the package, then runs what only the owner may: refused, for it
    // runs as the package, not as the owner who called it.
    let error = run(&mut s, "owner-calls-package").unwrap_err();
    assert!(error.message.contains("may not run next-buffer"), "{error}");
    assert!(error.message.contains(PKG), "{error}");
    assert_eq!(s.editor.current_buffer(), before);
    assert_eq!(s.editor.text(), "<toy>");
    // Rust's call of it is the same.
    let error = call(&mut s, "toy-fn-whoami", vec![]).unwrap_err();
    assert!(error.message.contains("may not run next-buffer"), "{error}");
}
