//! Advice at the export registry as a native package adds it (decision 0185,
//! spec/packages/model.md R10, R11, R18): `Ed::advise` on native functions and commands,
//! through `edom_api` only.

use std::sync::{Arc, Mutex};

use edom_api::package::{Manifest, NativePackage};
use edom_api::{here, AdviceHow, AdviceProps, Command, Ed, Effect, Function, Value, WireError};
use edom_core::Editor;

/// `counter-next`, one more than its argument, and `counter-twice`, a command that runs
/// `counter-bump` (a command) inside itself.
fn counter() -> NativePackage {
    NativePackage {
        manifest: || Manifest::new("counter", "1", "Counts"),
        enable: |ed| {
            ed.define_function(
                Function::new("counter-next", "One more than N.", here!()).run(
                    |_, args| match args {
                        [Value::Int(n)] => Ok(Value::Int(n + 1)),
                        _ => Err(WireError::new("bad-input", "one integer")),
                    },
                ),
            )?;
            ed.define_command(
                Command::new("counter-bump", Effect::Pure, "Answer 1.", here!())
                    .returns(|_, _| Ok(Value::Int(1))),
            );
            ed.define_command(
                Command::new("counter-twice", Effect::Pure, "Bump inside.", here!()).returns(
                    |ed, _| {
                        ed.run_command_with_args("counter-bump", None, vec![]);
                        Ok(Value::Int(2))
                    },
                ),
            );
            Ok(())
        },
        disable: None,
        on_set: None,
    }
}

fn int(value: &Value) -> i64 {
    match value {
        Value::Int(n) => *n,
        other => panic!("not an integer: {other:?}"),
    }
}

fn editor() -> Editor {
    let mut ed = Editor::new();
    edom_api::host::register(&mut ed, counter());
    ed
}

fn next(ed: &mut Editor, n: i64) -> Result<Value, WireError> {
    ed.call_function_sync("counter-next", vec![Value::Int(n)])
}

// spec: packages/model#R11
#[test]
fn every_combinator_composes_as_nadvice_does() {
    let advised = |how: AdviceHow, f: fn(&mut Ed<'_>, &[Value]) -> Value, n: i64| {
        let mut ed = editor();
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let log = seen.clone();
        edom_api::host::ed(&mut ed)
            .advise(
                "counter-next",
                how,
                move |ed, inv, next| {
                    log.lock().unwrap().push(format!("{:?}", inv.args));
                    match how {
                        AdviceHow::Around => {
                            let inner = edom_api::Invocation {
                                args: vec![Value::Int(10 * int(&inv.args[0]))],
                                ..inv.clone()
                            };
                            next(ed, &inner)
                        }
                        _ => Ok(f(ed, &inv.args)),
                    }
                },
                AdviceProps::default(),
            )
            .unwrap();
        let value = next(&mut ed, n);
        let seen = seen.lock().unwrap().clone();
        (value, seen)
    };
    // :around runs the original with what it chooses.
    assert_eq!(
        advised(AdviceHow::Around, |_, _| Value::nil(), 2).0,
        Ok(Value::Int(21))
    );
    // :before and :after see the arguments; the original's value stands.
    let (value, seen) = advised(AdviceHow::Before, |_, _| Value::Int(99), 2);
    assert_eq!(
        (value, seen),
        (Ok(Value::Int(3)), vec!["[Int(2)]".to_owned()])
    );
    assert_eq!(
        advised(AdviceHow::After, |_, _| Value::Int(99), 2).0,
        Ok(Value::Int(3))
    );
    // :override replaces it.
    assert_eq!(
        advised(AdviceHow::Override, |_, _| Value::Int(7), 2).0,
        Ok(Value::Int(7))
    );
    // :before-while and :before-until gate it on the advice's answer.
    assert_eq!(
        advised(AdviceHow::BeforeWhile, |_, _| Value::nil(), 2).0,
        Ok(Value::nil())
    );
    assert_eq!(
        advised(AdviceHow::BeforeWhile, |_, _| Value::Bool(true), 2).0,
        Ok(Value::Int(3))
    );
    assert_eq!(
        advised(AdviceHow::BeforeUntil, |_, _| Value::Int(5), 2).0,
        Ok(Value::Int(5))
    );
    assert_eq!(
        advised(AdviceHow::BeforeUntil, |_, _| Value::nil(), 2).0,
        Ok(Value::Int(3))
    );
    // :after-while and :after-until run on the original's answer.
    assert_eq!(
        advised(AdviceHow::AfterWhile, |_, _| Value::Int(8), 2).0,
        Ok(Value::Int(8))
    );
    let (value, seen) = advised(AdviceHow::AfterUntil, |_, _| Value::Int(8), 2);
    assert_eq!(value, Ok(Value::Int(3)));
    assert!(
        seen.is_empty(),
        ":after-until runs only on a false answer: {seen:?}"
    );
    // :filter-args gives the original its arguments; :filter-return its value.
    assert_eq!(
        advised(
            AdviceHow::FilterArgs,
            |_, _| Value::List(vec![Value::Int(40)]),
            2
        )
        .0,
        Ok(Value::Int(41))
    );
    let (value, seen) = advised(
        AdviceHow::FilterReturn,
        |_, args| Value::Int(100 + int(&args[0])),
        2,
    );
    assert_eq!(value, Ok(Value::Int(103)));
    assert_eq!(seen, vec!["[Int(3)]".to_owned()], "called with the value");
}

// spec: packages/model#R11
#[test]
fn advice_is_ordered_by_depth_then_newest_and_a_name_replaces_its_piece() {
    let mut ed = editor();
    let order: Arc<Mutex<Vec<&'static str>>> = Arc::default();
    let piece = |tag: &'static str, depth: i64, name: Option<&str>| {
        let order = order.clone();
        let mut props = AdviceProps::default().depth(depth);
        if let Some(name) = name {
            props = props.name(name);
        }
        (tag, props, order)
    };
    for (tag, props, order) in [
        piece("deep", 50, None),
        piece("old", 0, Some("mine")),
        piece("outer", -50, None),
        piece("newer", 0, None),
        piece("replaced", 0, Some("mine")),
    ] {
        edom_api::host::ed(&mut ed)
            .advise(
                "counter-next",
                AdviceHow::Before,
                move |_, _, _| {
                    order.lock().unwrap().push(tag);
                    Ok(Value::nil())
                },
                props,
            )
            .unwrap();
    }
    assert_eq!(next(&mut ed, 1), Ok(Value::Int(2)));
    assert_eq!(
        *order.lock().unwrap(),
        vec!["outer", "replaced", "newer", "deep"],
        "outermost first: the lowest depth, then the newest; the name replaced \"old\""
    );
    assert!(edom_api::host::ed(&mut ed).unadvise_named("counter-next", "mine"));
    assert!(!edom_api::host::ed(&mut ed).unadvise_named("counter-next", "mine"));
    assert_eq!(ed.advice_of("counter-next").len(), 3);
}

// spec: packages/model#R10
#[test]
fn native_advice_runs_on_a_command_run_inside_another() {
    let mut ed = editor();
    let runs: Arc<Mutex<u32>> = Arc::default();
    let count = runs.clone();
    let id = edom_api::host::ed(&mut ed)
        .advise(
            "counter-bump",
            AdviceHow::Around,
            move |ed, inv, next| {
                *count.lock().unwrap() += 1;
                Ok(Value::Int(int(&next(ed, inv)?) + 10))
            },
            AdviceProps::default(),
        )
        .unwrap();
    ed.run_command_with_args("counter-bump", None, vec![]);
    assert_eq!(
        ed.last_command_value(),
        &Value::Int(11),
        "the advice's value"
    );
    ed.run_command_with_args("counter-twice", None, vec![]);
    assert_eq!(*runs.lock().unwrap(), 2, "inside counter-twice too");
    assert!(edom_api::host::ed(&mut ed).unadvise(id));
    ed.run_command_with_args("counter-bump", None, vec![]);
    assert_eq!(ed.last_command_value(), &Value::Int(1));
}

#[derive(Default)]
struct Seen(u32);

/// A package that advises counter's function, keeping what it sees as its own state.
fn watcher() -> NativePackage {
    NativePackage {
        // Another package's function, advised as its manifest declares (decision 0187).
        manifest: || {
            Manifest::new("watcher", "1", "Watches")
                .power(edom_api::package::Power::advise("counter-next"))
        },
        enable: |ed| {
            ed.advise(
                "counter-next",
                AdviceHow::Before,
                |ed, _, _| {
                    ed.package_state_or_default::<Seen>().0 += 1;
                    Ok(Value::nil())
                },
                AdviceProps::default(),
            )?;
            Ok(())
        },
        disable: None,
        on_set: None,
    }
}

// spec: packages/model#R18
#[test]
fn advice_runs_as_the_package_that_added_it_and_goes_with_it() {
    let mut ed = editor();
    edom_api::host::register(&mut ed, watcher());
    assert_eq!(next(&mut ed, 1), Ok(Value::Int(2)));
    assert_eq!(ed.package_state::<Seen>().map(|s| s.0), Some(1));
    // Its state was made as watcher's, not as counter's: it goes with watcher.
    ed.package_disable("watcher").unwrap();
    assert!(
        ed.package_state::<Seen>().is_none(),
        "the advice ran as watcher"
    );
    assert!(
        ed.advice_of("counter-next").is_empty(),
        "its advice went with it"
    );
    assert_eq!(next(&mut ed, 1), Ok(Value::Int(2)));
    assert!(ed.package_state::<Seen>().is_none());
}
