//! Advice at the export registry (decision 0185, spec/packages/model.md R10, R13, R18): one
//! table in the core for every language's advice, decided for whoever adds it, never making
//! the editor's thread wait for a runtime, and described with its adder and source.

use std::sync::Arc;

use edom_core::principal::Principal;
use edom_core::{
    error_kind, here, AdviceHow, AdviceKind, AdviceProps, CommandSpec, Editor, Effect, Function,
    Grant, GrantKind, LispAdvice, NativeAdvice, SourceLoc, Value, WireError,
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

/// An editor whose owner's init file is OWNER and with P and Q guarded Lisp packages: a
/// Lisp function and command of each, the owner's command `owner-eval` that evaluates
/// code, and two native functions of edom's, one for the owner's code only.
fn editor() -> Editor {
    let mut ed = Editor::new();
    ed.set_owner_packages([OWNER.to_owned()]);
    for (name, package) in [("p-count", P), ("q-count", Q), ("owner-count", OWNER)] {
        ed.define_lisp_function(name, "Count.", src(package), Effect::Reversible, package)
            .unwrap();
    }
    for (name, package) in [("p-command", P), ("q-command", Q), ("owner-eval", OWNER)] {
        ed.define_lisp_command(
            CommandSpec {
                name: name.to_owned(),
                effect: Effect::External,
                doc: String::new(),
                source: src(package),
            },
            package.to_owned(),
        );
    }
    ed.mark_evaluates("owner-eval");
    ed.define_function(Function::new("edom-twice", "Twice N.", here!()).run(
        |_, args| match args {
            [Value::Int(n)] => Ok(Value::Int(n * 2)),
            _ => Err(WireError::new("bad-input", "one integer")),
        },
    ))
    .unwrap();
    ed.define_function(
        Function::new("edom-secret", "The owner's.", here!())
            .owner_only()
            .run(|_, _| Ok(Value::Int(1))),
    )
    .unwrap();
    ed
}

fn lisp(handler: i64, name: &str, package: &str) -> LispAdvice {
    LispAdvice {
        handler,
        name: name.to_owned(),
        kind: AdviceKind::Command,
        how: AdviceHow::Around,
        function: format!("f{handler}"),
        package: Some(package.to_owned()),
        depth: 0,
        label: None,
        source: None,
    }
}

fn native(name: &str, how: AdviceHow) -> NativeAdvice {
    NativeAdvice {
        name: name.to_owned(),
        how,
        props: AdviceProps::default(),
        source: here!(),
        run: Arc::new(|_, _, _| Ok(Value::Int(100))),
    }
}

// spec: packages/model#R18, input/settings-hooks-modes#R76
#[test]
fn a_package_advises_another_principals_command_or_function_only_with_an_advise_grant() {
    let mut ed = editor();
    // Its own command and function: no grant is needed.
    ed.lisp_advise(lisp(1, "q-command", Q)).unwrap();
    ed.lisp_advise(lisp(2, "q-count", Q)).unwrap();
    // Another package's, the owner's, edom's: refused, saying what would allow it.
    for (handler, theirs) in [
        (3, "p-command"),
        (4, "p-count"),
        (5, "owner-count"),
        (6, "forward-char"),
    ] {
        let error = ed.lisp_advise(lisp(handler, theirs, Q)).unwrap_err();
        assert_eq!(error.kind, "not-allowed", "{theirs}: {error}");
        assert!(
            error.message.contains("may advise only its own commands")
                && error.message.contains(theirs)
                && error.message.contains("an advise grant"),
            "{error}"
        );
    }
    assert!(
        ed.advice_of("p-count").is_empty(),
        "nothing of a refusal is kept"
    );
    // The owner allows Q one of P's functions, by name.
    ed.grant(Grant::new(Q, GrantKind::Advise, "p-count"), false);
    ed.lisp_advise(lisp(4, "p-count", Q)).unwrap();
    let error = ed.lisp_advise(lisp(3, "p-command", Q)).unwrap_err();
    assert_eq!(error.kind, "not-allowed", "the grant names p-count alone");
    // The owner's code advises anything.
    ed.lisp_advise(lisp(7, "p-command", OWNER)).unwrap();
    ed.lisp_advise(lisp(8, "owner-count", OWNER)).unwrap();
}

// spec: packages/model#R18
#[test]
fn what_only_the_owners_code_runs_is_never_advised_by_guarded_code() {
    let mut ed = editor();
    ed.grant(Grant::new(Q, GrantKind::Advise, "owner-eval"), false);
    ed.grant(Grant::new(Q, GrantKind::Advise, "edom-secret"), false);
    let error = ed.lisp_advise(lisp(1, "owner-eval", Q)).unwrap_err();
    assert_eq!(error.kind, "not-allowed");
    assert!(
        error.message.contains("only the owner's code runs it"),
        "{error}"
    );
    // Native code run for a guarded principal is held the same.
    let error = ed
        .with_principal(Principal::named(Q), |ed| {
            ed.advise(native("edom-secret", AdviceHow::Override))
        })
        .unwrap_err();
    assert_eq!(error.kind, "not-allowed");
    assert!(ed.advice_of("owner-eval").is_empty() && ed.advice_of("edom-secret").is_empty());
    // The owner's code advises both.
    ed.lisp_advise(lisp(2, "owner-eval", OWNER)).unwrap();
    ed.advise(native("edom-secret", AdviceHow::Override))
        .unwrap();
    assert_eq!(
        ed.call_function_sync("edom-secret", vec![]),
        Ok(Value::Int(100))
    );
}

// spec: packages/model#R18
#[test]
fn native_advice_is_decided_for_the_principal_it_is_added_for() {
    let mut ed = editor();
    for theirs in ["edom-twice", "forward-char"] {
        let error = ed
            .with_principal(Principal::named(Q), |ed| {
                ed.advise(native(theirs, AdviceHow::Before))
            })
            .unwrap_err();
        assert_eq!(error.kind, "not-allowed", "{theirs}");
    }
    assert_eq!(
        ed.call_function_sync("edom-twice", vec![Value::Int(2)]),
        Ok(Value::Int(4))
    );
    ed.advise(native("edom-twice", AdviceHow::Override))
        .unwrap();
    assert_eq!(
        ed.call_function_sync("edom-twice", vec![Value::Int(2)]),
        Ok(Value::Int(100))
    );
}

// spec: packages/model#R13, packages/model#R12
#[test]
fn nothing_on_the_editors_thread_waits_for_advice_or_a_function_in_a_runtime() {
    let mut ed = editor();
    // Lisp advice on a function answered at once: refused, saying why.
    let error = ed.lisp_advise(lisp(1, "edom-twice", OWNER)).unwrap_err();
    assert_eq!(error.kind, error_kind::NOT_SYNC);
    assert!(
        error.message.contains("answers at once") && error.message.contains("advise the command"),
        "{error}"
    );
    // Native advice on what a runtime defines: refused likewise.
    for theirs in ["owner-count", "owner-eval"] {
        let error = ed.advise(native(theirs, AdviceHow::Before)).unwrap_err();
        assert_eq!(error.kind, error_kind::NOT_SYNC, "{theirs}");
        assert!(error.message.contains("advise it from Lisp"), "{error}");
    }
    assert!(ed.advice_of("edom-twice").is_empty() && ed.advice_of("owner-count").is_empty());
}

// spec: packages/model#R10
#[test]
fn a_call_of_a_lisp_function_names_its_lisp_advice() {
    let mut ed = editor();
    ed.lisp_advise(lisp(1, "owner-count", OWNER)).unwrap();
    ed.lisp_advise(LispAdvice {
        how: AdviceHow::Before,
        depth: -10,
        ..lisp(2, "owner-count", OWNER)
    })
    .unwrap();
    ed.call_function("owner-count", vec![], |_, _| {});
    let calls = ed.take_function_calls(|_| true);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].advice, vec![2, 1], "outermost first");
}

// spec: input/settings-hooks-modes#R50
#[test]
fn advice_of_the_same_name_from_the_same_package_replaces_it() {
    let mut ed = editor();
    let named = |handler, package: &str| LispAdvice {
        label: Some("loud".into()),
        ..lisp(handler, "forward-char", package)
    };
    ed.lisp_advise(named(1, OWNER)).unwrap();
    ed.lisp_advise(named(2, OWNER)).unwrap();
    assert_eq!(ed.command_advice("forward-char"), vec![2]);
    // Another package's advice of the same name is another piece.
    ed.grant(Grant::new(Q, GrantKind::Advise, "forward-char"), false);
    ed.lisp_advise(named(3, Q)).unwrap();
    assert_eq!(ed.command_advice("forward-char"), vec![3, 2]);
}

// spec: packages/model#R18, input/settings-hooks-modes#R58
#[test]
fn describe_function_names_each_pieces_adder_and_source() {
    let mut ed = editor();
    ed.advise(NativeAdvice {
        props: AdviceProps::default().depth(-20).name("double"),
        ..native("edom-twice", AdviceHow::FilterReturn)
    })
    .unwrap();
    let page = ed.describe_function_page("edom-twice").unwrap();
    let text = page.text();
    assert!(text.contains("Advice:"), "{text}");
    assert!(
        text.contains(":filter-return (native advice at advice.rs:")
            && text.contains("named double (depth -20) (edom), added at ")
            && text.contains("core/tests/advice.rs:"),
        "{text}"
    );
    ed.lisp_advise(LispAdvice {
        label: Some("loud".into()),
        source: Some(format!("{OWNER}:9")),
        ..lisp(1, "forward-char", OWNER)
    })
    .unwrap();
    let text = ed
        .describe_command_page("forward-char")
        .unwrap()
        .text()
        .to_owned();
    assert!(
        text.contains(&format!(
            ":around f1 named loud ({OWNER}), added at {OWNER}:9"
        )),
        "{text}"
    );
}
