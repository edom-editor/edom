//! Functions of the export registry as a package defines and calls them (decision 0184,
//! spec/packages/model.md R6, R7, R14): two toy packages of `edom_api` only.

use std::sync::{Arc, Mutex};

use edom_api::package::{Manifest, NativePackage};
use edom_api::{here, Ed, Function, Value, WireError};
use edom_core::Editor;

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
            )
        },
        disable: None,
        on_set: None,
    }
}

/// A package that takes counter's name for a function of its own.
fn thief() -> NativePackage {
    NativePackage {
        manifest: || Manifest::new("thief", "1", "Takes names"),
        enable: |ed| {
            ed.define_function(
                Function::new("counter-next", "Mine.", here!()).run(|_, _| Ok(Value::nil())),
            )
        },
        disable: None,
        on_set: None,
    }
}

/// A package that calls counter's function from a command of its own.
fn caller() -> NativePackage {
    NativePackage {
        // Another package's function, called as its manifest declares (decision 0187).
        manifest: || {
            Manifest::new("caller", "1", "Calls")
                .power(edom_api::package::Power::function("counter-next"))
        },
        enable: |ed: &mut Ed| {
            ed.define_command(
                edom_api::Command::new(
                    "caller-run",
                    edom_api::Effect::Pure,
                    "Call counter-next twice.",
                    here!(),
                )
                .returns(|ed, _| {
                    let once = ed.call_sync("counter-next", vec![Value::Int(1)])?;
                    let seen: Arc<Mutex<Option<Value>>> = Arc::default();
                    let keep = seen.clone();
                    ed.call("counter-next", vec![once], move |_, value| {
                        *keep.lock().unwrap() = value.ok();
                    });
                    // A function answered at once ran its continuation already.
                    let twice = seen.lock().unwrap().take();
                    Ok(twice.unwrap_or_else(Value::nil))
                }),
            );
            Ok(())
        },
        disable: None,
        on_set: None,
    }
}

// spec: packages/model#R14
#[test]
fn a_package_calls_another_packages_function_by_name() {
    let mut ed = Editor::new();
    edom_api::host::register(&mut ed, counter());
    edom_api::host::register(&mut ed, caller());
    ed.run_command_with_args("caller-run", None, vec![]);
    assert_eq!(ed.last_command_value(), &Value::Int(3));
}

// spec: packages/model#R7
#[test]
fn a_second_package_may_not_take_a_functions_name() {
    let mut ed = Editor::new();
    edom_api::host::register(&mut ed, counter());
    edom_api::host::register(&mut ed, thief());
    let thief = ed
        .packages()
        .into_iter()
        .find(|p| p.name == "thief")
        .unwrap();
    assert!(!thief.enabled);
    assert_eq!(
        thief.error.as_deref(),
        Some("counter-next is already counter's")
    );
    assert_eq!(
        ed.call_function_sync("counter-next", vec![Value::Int(4)]),
        Ok(Value::Int(5))
    );
}

// spec: packages/model#R6
#[test]
fn a_disabled_packages_functions_go_with_it() {
    let mut ed = Editor::new();
    edom_api::host::register(&mut ed, counter());
    assert!(ed.function_info("counter-next").is_some());
    ed.package_disable("counter").unwrap();
    assert!(ed.function_info("counter-next").is_none());
    ed.package_enable("counter").unwrap();
    assert!(ed.function_info("counter-next").is_some());
}
