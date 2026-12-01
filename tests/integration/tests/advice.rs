//! Advice at the export registry end to end with the real Racket runtime (decision 0185,
//! spec/packages/model.md R10, R11, R13, R18): the control Lisp's and Elisp's advice kept and
//! decided by the core, composed with native advice, never making the editor's thread wait
//! for a runtime, and a guarded package (in the sandbox) that advises another's command only
//! with an `advise` grant, its advice running as itself.

use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_core::{
    here, AdviceHow, AdviceProps, Command, Editor, Effect, Function, Grant, GrantKind,
    NativeAdvice, Op, TxnSource, Value, WireError,
};
use edom_integration::repo_root;
use edom_lisp_host::{HostConfig, InvokeOutcome, Session, SessionOutcome};

/// The guarded packages, as the host names them: their principals.
const PKG: &str = "tests/integration/fixtures/advice-package.rkt";
const OTHER: &str = "tests/integration/fixtures/advice-other.rkt";

fn insert_here(ed: &mut Editor, buffer: u64, text: &str) -> Result<(), WireError> {
    let pos = ed.point() as u64;
    ed.apply_ops(
        buffer,
        &[Op::Insert {
            pos,
            text: text.into(),
        }],
        TxnSource::User,
        None,
    )?;
    Ok(())
}

/// edom with tally and the native commands and function the fixtures advise: `advtest-insert`
/// (with native advice of its own, asked to be outermost), `advtest-plain` and
/// `advtest-twice`, a function answered at once.
fn editor() -> Editor {
    let mut ed = edom_dist::editor_with(vec![edom_tally::package()]);
    ed.define_command(
        Command::new("advtest-insert", Effect::Reversible, "Insert x.", here!())
            .run(|ed, inv| insert_here(ed, inv.buffer, "x")),
    );
    ed.define_command(
        Command::new("advtest-plain", Effect::Reversible, "Insert p.", here!())
            .run(|ed, inv| insert_here(ed, inv.buffer, "p")),
    );
    ed.define_function(Function::new("advtest-twice", "Twice N.", here!()).run(
        |_, args| match args {
            [Value::Int(n)] => Ok(Value::Int(2 * n)),
            _ => Ok(Value::nil()),
        },
    ))
    .unwrap();
    ed.advise(NativeAdvice {
        name: "advtest-insert".into(),
        how: AdviceHow::Around,
        props: AdviceProps::default().depth(-100),
        source: here!(),
        run: Arc::new(|ed, inv, next| {
            insert_here(ed, inv.buffer, "[")?;
            let value = next(ed, inv)?;
            insert_here(ed, inv.buffer, "]")?;
            Ok(value)
        }),
    })
    .unwrap();
    ed
}

fn session() -> Session {
    let root = repo_root();
    let mut config = HostConfig::new(&root);
    config.init_files = vec![
        root.join(edom_lisp_host::DEFAULT_INIT),
        root.join("tests/integration/fixtures/advice.rkt"),
        root.join("tests/integration/fixtures/advice-elisp.rkt"),
    ];
    config.invoke_budget = Duration::from_millis(300);
    config.packages = vec![root.join(PKG), root.join(OTHER)];
    // Guarded packages run only in the sandbox (spec/security/principals.md#R70).
    config.sandbox = Some(edom_integration::test_sandbox("advice", &[]));
    let mut s = Session::with_lisp(&config, editor())
        .expect("the Lisp runtime starts (run inside `nix develop`, after `just build-lisp`)");
    settle(&mut s);
    s
}

/// Pump until the runtimes' answers to what they asked have come.
fn settle(s: &mut Session) {
    for _ in 0..50 {
        s.pump();
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Run command `name` as the owner's menu would and wait until it has finished.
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

/// Call function `name` from Rust and pump until its answer comes.
fn call(session: &mut Session, name: &str, args: Vec<Value>) -> Result<Value, WireError> {
    let answer: Arc<std::sync::Mutex<Option<Result<Value, WireError>>>> = Arc::default();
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

// spec: packages/model#R10, packages/model#R11
#[test]
fn a_lisp_functions_advice_runs_whoever_calls_it() {
    let mut s = session();
    // Called by Rust through the core: the core names the advice.
    assert_eq!(
        call(&mut s, "owner-shout", vec![Value::Str("hey".into())]),
        Ok(Value::Str("<hey!>".into()))
    );
    // Called directly in its runtime: the runtime's mirror of it.
    run(&mut s, "owner-calls-shout").unwrap();
    assert_eq!(s.editor.text(), "<hi!>");
    let pieces = s.editor.advice_of("owner-shout");
    assert_eq!(pieces.len(), 1);
    assert_eq!(pieces[0].label.as_deref(), Some("wrap"));
}

// spec: packages/model#R10, packages/model#R12
#[test]
fn lisp_advice_is_outside_native_advice_on_a_native_command_and_one_undo_step_with_it() {
    let mut s = session();
    run(&mut s, "advtest-insert").unwrap();
    assert_eq!(
        s.editor.text(),
        "([x])",
        "the Lisp's around the native advice, whatever their depths"
    );
    s.editor.undo();
    assert_eq!(s.editor.text(), "", "one undo step");
    // With no Lisp to run its Lisp advice in, its native advice still runs.
    let ran = s
        .editor
        .run_command_unadvised("advtest-insert", None, vec![]);
    assert!(matches!(ran, edom_core::KeyOutcome::Ran { .. }), "{ran:?}");
    assert_eq!(s.editor.text(), "[x]");
}

// spec: packages/model#R13
#[test]
fn lisp_advice_on_a_function_answered_at_once_is_refused_saying_why() {
    let s = session();
    assert!(s.editor.advice_of("advtest-twice").is_empty());
    let log = s.editor.message_log();
    assert!(
        log.contains("advice-add \"advtest-twice\" rejected: not-sync")
            && log.contains("advise the command that calls it instead"),
        "{log}"
    );
}

// spec: packages/model#R11, lisp/elisp-lite#R28
#[test]
fn elisp_advice_on_a_command_it_does_not_define_goes_to_the_core() {
    let mut s = session();
    let pieces = s.editor.advice_of("advtest-plain");
    assert_eq!(pieces.len(), 1, "{pieces:?}");
    assert_eq!(pieces[0].how, AdviceHow::After);
    assert_eq!(pieces[0].label.as_deref(), Some("el-after"));
    run(&mut s, "advtest-plain").unwrap();
    assert_eq!(s.editor.text(), "p{el}");
}

// spec: packages/model#R18
#[test]
fn a_package_advises_anothers_command_only_with_a_grant_and_its_advice_runs_as_it() {
    let mut s = session();
    // Without a grant: refused, and nothing of it runs.
    run(&mut s, "toy-adv-advise-other").unwrap();
    assert!(s.editor.advice_of("toy-other-insert").is_empty());
    assert!(
        s.editor
            .message_log()
            .contains("may advise only its own commands"),
        "{}",
        s.editor.message_log()
    );
    run(&mut s, "toy-other-insert").unwrap();
    assert_eq!(s.editor.text(), "other");
    // The owner allows it: the advice runs, as the package that added it, not as toy-other.
    s.editor
        .grant(Grant::new(PKG, GrantKind::Advise, "toy-other-insert"), true);
    run(&mut s, "toy-adv-advise-other").unwrap();
    assert_eq!(s.editor.advice_of("toy-other-insert").len(), 1);
    let error = run(&mut s, "toy-other-insert").unwrap_err();
    assert!(
        error.message.contains("may not run next-buffer") && error.message.contains(PKG),
        "{error}"
    );
    // The owner's command is the owner's: refused, granted or not, for it runs in his
    // runtime, where this advice would not.
    run(&mut s, "toy-adv-advise-owner").unwrap();
    s.editor.grant(
        Grant::new(PKG, GrantKind::Advise, "owner-calls-shout"),
        true,
    );
    run(&mut s, "toy-adv-advise-owner").unwrap();
    assert!(s.editor.advice_of("owner-calls-shout").is_empty());
    let log = s.editor.message_log();
    assert!(
        log.contains("runs in another Lisp runtime than this advice"),
        "{log}"
    );
}

// spec: packages/model#R18
#[test]
fn describe_function_says_each_pieces_adder_and_where_it_was_added() {
    let s = session();
    let text = s
        .editor
        .describe_command_page("advtest-insert")
        .unwrap()
        .text()
        .to_owned();
    assert!(text.contains("Advice:"), "{text}");
    assert!(
        text.contains("(depth -100) (edom), added at ") && text.contains("tests/advice.rs:"),
        "the native piece, by edom: {text}"
    );
    assert!(
        text.contains(":around ") && text.contains("fixtures/advice.rkt:"),
        "the Lisp piece, with where it was added: {text}"
    );
}
