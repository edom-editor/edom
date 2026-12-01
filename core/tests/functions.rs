//! Functions of the export registry (decision 0184, spec/packages/model.md R6 to R9, R14,
//! R16, R17): cells with an owner and a home, called by name from Rust and for the Lisp
//! runtimes, decided for the request that calls, answered at once by the core and later by
//! a runtime, and never waited for on the editor's thread.

use std::sync::{Arc, Mutex};

use edom_core::principal::Principal;
use edom_core::{
    error_kind, here, Command, Editor, Effect, Function, FunctionOwner, Grant, GrantKind,
    KeyOutcome, SourceLoc, Value, WireError,
};

const OWNER: &str = "/home/me/.edom/init.rkt";
const P: &str = "/home/me/pkg/p.rkt";
const Q: &str = "/home/me/pkg/q.rkt";

fn src(file: &str) -> SourceLoc {
    SourceLoc {
        file: file.to_owned(),
        line: 3,
    }
}

/// An editor whose owner's init file is OWNER, with P and Q guarded Lisp packages, each
/// with a function of its own, and the owner's function `owner-count`.
fn editor() -> Editor {
    let mut ed = Editor::new();
    ed.set_owner_packages([OWNER.to_owned()]);
    for (name, package) in [("p-count", P), ("q-count", Q), ("owner-count", OWNER)] {
        ed.define_lisp_function(name, "Count.", src(package), Effect::Reversible, package)
            .unwrap();
    }
    ed
}

fn as_package<T>(ed: &mut Editor, package: &str, f: impl FnOnce(&mut Editor) -> T) -> T {
    ed.with_principal(Principal::named(package), f)
}

type Answers = Arc<Mutex<Vec<Result<Value, WireError>>>>;

fn keep(answers: &Answers) -> impl FnOnce(&mut Editor, Result<Value, WireError>) + Send {
    let answers = answers.clone();
    move |_, value| answers.lock().unwrap().push(value)
}

// spec: packages/model#R14
#[test]
fn a_native_function_answers_at_once_by_name() {
    let mut ed = Editor::new();
    ed.define_function(
        Function::new("edom-twice", "Twice its argument.", here!()).run(|_, args| match args {
            [Value::Int(n)] => Ok(Value::Int(n * 2)),
            _ => Err(WireError::new("bad-input", "one integer")),
        }),
    )
    .unwrap();
    assert_eq!(
        ed.call_function_sync("edom-twice", vec![Value::Int(21)]),
        Ok(Value::Int(42))
    );
    // With a continuation, it runs before the call returns.
    let answers = Answers::default();
    ed.call_function("edom-twice", vec![Value::Int(2)], keep(&answers));
    assert_eq!(*answers.lock().unwrap(), [Ok(Value::Int(4))]);
    let error = ed.call_function_sync("edom-nothing", vec![]).unwrap_err();
    assert_eq!(error.kind, error_kind::UNKNOWN_FUNCTION);
}

// spec: packages/model#R14
#[test]
fn a_lisp_function_answers_later_and_call_sync_refuses_it() {
    let mut ed = editor();
    let error = ed
        .call_function_sync("owner-count", vec![Value::Int(1)])
        .unwrap_err();
    assert_eq!(error.kind, error_kind::NOT_SYNC);
    assert!(error.message.contains("answers later"), "{error}");
    let answers = Answers::default();
    ed.call_function("owner-count", vec![Value::Int(1)], keep(&answers));
    assert!(answers.lock().unwrap().is_empty(), "nothing waited for it");
    let calls = ed.take_function_calls(|_| true);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].name, "owner-count");
    assert_eq!(calls[0].package, OWNER);
    assert_eq!(calls[0].args, [Value::Int(1)]);
    ed.function_answered(calls[0].id, Ok(Value::Int(7)));
    assert_eq!(*answers.lock().unwrap(), [Ok(Value::Int(7))]);
}

// spec: packages/model#R7
#[test]
fn a_name_has_one_owner_and_the_owners_init_redefines_any() {
    let mut ed = editor();
    let refused = ed
        .define_lisp_function("p-count", "Mine.", src(Q), Effect::Pure, Q)
        .unwrap_err();
    assert_eq!(refused.kind, "package");
    assert_eq!(refused.message, format!("p-count is already {P}'s"));
    // Its own package may define it again.
    ed.define_lisp_function("p-count", "Again.", src(P), Effect::Pure, P)
        .unwrap();
    // The owner's init file takes it, and describe-function says whose it was.
    ed.define_lisp_function("p-count", "The owner's.", src(OWNER), Effect::Pure, OWNER)
        .unwrap();
    let info = ed.function_info("p-count").unwrap();
    assert_eq!(info.owner, FunctionOwner::Lisp(OWNER.into()));
    assert_eq!(info.replaced, Some(FunctionOwner::Lisp(P.into())));
}

// spec: packages/model#R17
#[test]
fn a_package_calls_another_principals_function_only_with_a_function_grant() {
    let mut ed = editor();
    // Its own: no grant needed.
    as_package(&mut ed, Q, |ed| {
        let answers = Answers::default();
        ed.call_function("q-count", vec![], keep(&answers));
        assert!(answers.lock().unwrap().is_empty(), "sent to the runtime");
    });
    for theirs in ["p-count", "owner-count"] {
        let answers = Answers::default();
        as_package(&mut ed, Q, |ed| {
            ed.call_function(theirs, vec![], keep(&answers))
        });
        let refused = answers.lock().unwrap().pop().expect("refused at once");
        let error = refused.unwrap_err();
        assert_eq!(error.kind, edom_core::grants::NOT_GRANTED, "{theirs}");
        assert!(
            error.message.contains("may not call") && error.message.contains(theirs),
            "{error}"
        );
    }
    // Nothing of a refused call reached a runtime.
    let sent = ed.take_function_calls(|_| true);
    assert_eq!(
        sent.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
        ["q-count"]
    );
    // Granted, it is called.
    ed.grant(Grant::new(Q, GrantKind::Function, "p-count"), false);
    let answers = Answers::default();
    as_package(&mut ed, Q, |ed| {
        ed.call_function("p-count", vec![], keep(&answers))
    });
    assert!(answers.lock().unwrap().is_empty());
    assert_eq!(ed.take_function_calls(|_| true).len(), 1);
    // A grant for one function is not one for another.
    let answers = Answers::default();
    as_package(&mut ed, Q, |ed| {
        ed.call_function("owner-count", vec![], keep(&answers))
    });
    assert!(answers.lock().unwrap()[0].is_err());
}

// spec: packages/model#R17
#[test]
fn a_native_packages_function_is_called_by_a_package_only_with_a_grant() {
    let mut ed = editor();
    let ran = Arc::new(Mutex::new(Vec::new()));
    let seen = ran.clone();
    ed.define_function(
        Function::new("edom-tally-peek", "Peek.", here!()).run(move |ed, _| {
            seen.lock().unwrap().push(ed.request());
            Ok(Value::Int(1))
        }),
    )
    .unwrap();
    let refused = as_package(&mut ed, Q, |ed| {
        ed.call_function_sync("edom-tally-peek", vec![])
    });
    assert_eq!(refused.unwrap_err().kind, edom_core::grants::NOT_GRANTED);
    assert!(
        ran.lock().unwrap().is_empty(),
        "a refused call runs nothing"
    );
    // The owner's code calls it as it is.
    assert_eq!(
        ed.call_function_sync("edom-tally-peek", vec![]),
        Ok(Value::Int(1))
    );
    // Granted, it runs for the caller: the native function holds no rights of its own
    // to lend (model R16).
    ed.grant(Grant::new(Q, GrantKind::Function, "edom-tally-peek"), false);
    let value = as_package(&mut ed, Q, |ed| {
        ed.call_function_sync("edom-tally-peek", vec![])
    });
    assert_eq!(value, Ok(Value::Int(1)));
    let request = ran.lock().unwrap().pop().unwrap();
    assert_eq!(request.principal, Principal::named(Q));
}

// spec: packages/model#R16
#[test]
fn a_lisp_function_runs_as_its_owner_in_the_callers_chain() {
    let mut ed = editor();
    ed.grant(Grant::new(Q, GrantKind::Function, "p-count"), false);
    ed.grant(Grant::new(Q, GrantKind::Function, "owner-count"), false);
    as_package(&mut ed, Q, |ed| {
        ed.call_function("p-count", vec![], |_, _| {});
        ed.call_function("owner-count", vec![], |_, _| {});
    });
    // The owner's code calls P's.
    ed.call_function("p-count", vec![], |_, _| {});
    let calls = ed.take_function_calls(|_| true);
    let chains: Vec<(Option<&str>, Vec<&str>)> = calls
        .iter()
        .map(|c| {
            (
                c.principal.as_deref(),
                c.chain.iter().map(String::as_str).collect(),
            )
        })
        .collect();
    assert_eq!(
        chains,
        [
            // P's function, for Q: it runs as P, held to Q too.
            (Some(P), vec![Q]),
            // The owner's, for Q: it runs held to Q.
            (Some(Q), vec![]),
            // P's for the owner: as P alone.
            (Some(P), vec![]),
        ]
    );
}

// spec: packages/model#R17
#[test]
fn an_owner_only_function_is_no_other_principals_whatever_it_is_granted() {
    let mut ed = editor();
    ed.define_function(
        Function::new("edom-secret-count", "Count.", here!())
            .owner_only()
            .run(|_, _| Ok(Value::Int(3))),
    )
    .unwrap();
    ed.grant(
        Grant::new(Q, GrantKind::Function, "edom-secret-count"),
        false,
    );
    let refused = as_package(&mut ed, Q, |ed| {
        ed.call_function_sync("edom-secret-count", vec![])
    });
    assert!(refused
        .unwrap_err()
        .message
        .contains("only the owner's code calls it"));
    assert_eq!(
        ed.call_function_sync("edom-secret-count", vec![]),
        Ok(Value::Int(3))
    );
}

// spec: packages/model#R9
#[test]
fn a_native_command_returns_its_value() {
    let mut ed = Editor::new();
    ed.define_command(
        Command::new("edom-answer", Effect::Pure, "The answer.", here!()).returns(|_, inv| {
            Ok(Value::List(vec![
                Value::Int(42),
                Value::Int(inv.args.len() as i64),
            ]))
        }),
    );
    let outcome = ed.run_command_with_args("edom-answer", None, vec![Value::Bool(true)]);
    assert!(matches!(outcome, KeyOutcome::Ran { .. }), "{outcome:?}");
    assert_eq!(
        ed.last_command_value(),
        &Value::List(vec![Value::Int(42), Value::Int(1)])
    );
    // A handler that returns nothing is nil.
    ed.define_command(
        Command::new("edom-quiet", Effect::Pure, "Nothing.", here!()).run(|_, _| Ok(())),
    );
    ed.run_command_with_args("edom-quiet", None, vec![]);
    assert!(ed.last_command_value().is_nil());
}

// spec: packages/model#R6
#[test]
fn a_disabled_lisp_package_takes_its_functions_with_it() {
    let mut ed = editor();
    ed.forget_lisp();
    assert!(ed.function_info("p-count").is_none());
    assert!(ed.function_info("owner-count").is_none());
}

// spec: packages/model#R14
#[test]
fn a_call_waiting_on_a_runtime_that_ends_is_answered() {
    let mut ed = editor();
    let answers = Answers::default();
    ed.call_function("owner-count", vec![], keep(&answers));
    ed.lisp_functions_gone(
        |_| true,
        WireError::new("lisp-dead", "the Lisp runtime ended"),
    );
    assert_eq!(
        answers.lock().unwrap()[0].as_ref().unwrap_err().kind,
        "lisp-dead"
    );
    assert!(ed.function_info("owner-count").is_none());
}

// spec: packages/model#R16
#[test]
fn describe_function_says_whose_a_function_is_where_and_how_it_answers() {
    let mut ed = editor();
    let page = ed
        .describe_function_page("p-count")
        .unwrap()
        .text()
        .to_owned();
    assert!(
        page.starts_with(&format!(
            "p-count is a function of the registry (effect: reversible), defined at {P}:3 by \
             Lisp package {P}."
        )),
        "{page}"
    );
    assert!(
        page.contains("Answers: later, in its Lisp runtime"),
        "{page}"
    );
    assert!(page.contains("another principal than its package needs a function grant"));
    // The owner's init file takes it over: the page says whose it was.
    ed.define_lisp_function("p-count", "The owner's.", src(OWNER), Effect::Pure, OWNER)
        .unwrap();
    let page = ed
        .describe_function_page("p-count")
        .unwrap()
        .text()
        .to_owned();
    assert!(page.contains(&format!("by Lisp package {OWNER}")), "{page}");
    assert!(
        page.contains(&format!("Replaced: the definition of Lisp package {P}")),
        "{page}"
    );
    ed.define_function(Function::new("edom-twice", "Twice.", here!()).run(|_, _| Ok(Value::nil())))
        .unwrap();
    let page = ed
        .describe_function_page("edom-twice")
        .unwrap()
        .text()
        .to_owned();
    assert!(page.contains("by edom."), "{page}");
    assert!(page.contains("Answers: at once, in the core"), "{page}");
    // describe-function shows it.
    ed.run_command_with_args(
        "describe-function",
        None,
        vec![Value::Str("edom-twice".into())],
    );
    let help = ed.find_buffer("*Help*").expect("the help buffer");
    assert!(ed
        .buffer(help)
        .unwrap()
        .text()
        .contains("edom-twice is a function"));
}
