//! Hooks and services in every language (decision 0186, spec/packages/model.md R15, R19,
//! R80 to R84): hooks a package defines, heard by Lisp with value arguments and decided for
//! whoever adds a function or runs one; services answered from Lisp later (`annotate`,
//! without the editor's thread waiting) or by pushed data.

use edom_core::package::HookSpec;
use edom_core::principal::Principal;
use edom_core::{
    error_kind, AfterPrompt, Candidate, Category, Editor, Effect, Grant, GrantKind, LispHook,
    Prompt, SourceLoc, Value,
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

fn spec(name: &str, owner_only: bool) -> HookSpec {
    HookSpec {
        name: name.to_owned(),
        doc: format!("Run when {name} runs."),
        args: vec!["what".to_owned()],
        owner_only,
    }
}

/// An editor whose owner's init file is OWNER, with P and Q guarded Lisp packages: a hook
/// of each (`p-done-functions`, `owner-done-functions`, the owner's `owner-secret-functions`
/// for his code alone) and an annotator function of P's and the owner's.
fn editor() -> Editor {
    let mut ed = Editor::new();
    ed.set_owner_packages([OWNER.to_owned()]);
    ed.define_lisp_hook(spec("p-done-functions", false), P)
        .unwrap();
    ed.define_lisp_hook(spec("owner-done-functions", false), OWNER)
        .unwrap();
    ed.define_lisp_hook(spec("owner-secret-functions", true), OWNER)
        .unwrap();
    for (name, package) in [("p-annotate", P), ("owner-annotate", OWNER)] {
        ed.define_lisp_function(name, "Annotate.", src(package), Effect::Pure, package)
            .unwrap();
    }
    ed
}

fn hook(handler: i64, event: &str, package: &str) -> LispHook {
    LispHook {
        handler,
        event: event.to_owned(),
        function: format!("f{handler}"),
        package: Some(package.to_owned()),
        buffer: None,
    }
}

// spec: packages/model#R80
#[test]
fn a_hook_a_package_defines_is_heard_with_its_values_and_has_one_owner() {
    let mut ed = editor();
    let info = ed.event("p-done-functions").expect("a hook Lisp can name");
    assert_eq!(info.args, ["what"]);
    assert!(ed
        .describe_hook_page("p-done-functions")
        .unwrap()
        .text()
        .contains("Run when p-done-functions runs."));
    ed.lisp_add_hook(hook(1, "p-done-functions", OWNER))
        .unwrap();
    ed.with_principal(Principal::named(P), |ed| {
        ed.lisp_run_hook("p-done-functions", vec![Value::Str("x".into())])
    })
    .unwrap();
    let runs = ed.take_lisp_hooks();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].handlers, vec![1]);
    assert_eq!(runs[0].args, vec![Value::Str("x".into())]);
    // One owner: another package's definition is refused, the core's names are edom's.
    let error = ed
        .define_lisp_hook(spec("p-done-functions", false), Q)
        .unwrap_err();
    assert!(error.message.contains("is already"), "{error}");
    let error = ed
        .define_lisp_hook(spec("after-save-hook", false), OWNER)
        .unwrap_err();
    assert!(error.message.contains("edom's own hook"), "{error}");
    // reload-init takes the Lisp's hooks back.
    ed.forget_lisp();
    assert!(ed.event("p-done-functions").is_none());
}

// spec: packages/model#R83
#[test]
fn a_guarded_package_hears_another_principals_hook_only_with_a_hook_grant() {
    let mut ed = editor();
    // Its own and the core's: no grant is needed.
    ed.lisp_add_hook(hook(1, "p-done-functions", P)).unwrap();
    ed.lisp_add_hook(hook(2, "after-save-hook", P)).unwrap();
    // The owner's and another package's: refused, saying what would allow it.
    for (handler, theirs, package) in [(3, "owner-done-functions", P), (4, "p-done-functions", Q)] {
        let error = ed
            .lisp_add_hook(hook(handler, theirs, package))
            .unwrap_err();
        assert_eq!(error.kind, "not-allowed", "{theirs}: {error}");
        assert!(
            error
                .message
                .contains("may hear only its own hooks and the core's")
                && error.message.contains(theirs)
                && error.message.contains("a hook grant"),
            "{error}"
        );
    }
    assert_eq!(
        ed.hook_functions("owner-done-functions"),
        Vec::<String>::new()
    );
    ed.grant(
        Grant::new(P, GrantKind::Hook, "owner-done-functions"),
        false,
    );
    ed.lisp_add_hook(hook(3, "owner-done-functions", P))
        .unwrap();
    // The owner's code hears anything.
    ed.lisp_add_hook(hook(5, "p-done-functions", OWNER))
        .unwrap();
}

// spec: packages/model#R84
#[test]
fn an_owner_only_hook_is_heard_by_no_guarded_code_granted_or_not() {
    let mut ed = editor();
    for name in ["owner-secret-functions", "trust-declined-functions"] {
        ed.grant(Grant::new(P, GrantKind::Hook, name), false);
        let error = ed.lisp_add_hook(hook(1, name, P)).unwrap_err();
        assert_eq!(error.kind, "not-allowed");
        assert!(
            error.message.contains("only the owner's code hears it"),
            "{error}"
        );
        ed.lisp_add_hook(hook(2, name, OWNER)).unwrap();
    }
}

// spec: packages/model#R19
#[test]
fn only_a_hooks_owner_and_the_owners_code_run_it() {
    let mut ed = editor();
    ed.lisp_add_hook(hook(1, "owner-done-functions", OWNER))
        .unwrap();
    ed.lisp_add_hook(hook(2, "after-save-hook", OWNER)).unwrap();
    for name in ["owner-done-functions", "after-save-hook"] {
        let error = ed
            .with_principal(Principal::named(P), |ed| ed.lisp_run_hook(name, vec![]))
            .unwrap_err();
        assert_eq!(error.kind, "not-allowed", "{name}");
        assert!(
            error.message.contains("may run only its own hooks"),
            "{error}"
        );
    }
    assert!(ed.take_lisp_hooks().is_empty(), "nothing of a refusal runs");
    // Not even with a hook grant: a grant lets it hear, not fake, the event.
    ed.grant(
        Grant::new(P, GrantKind::Hook, "owner-done-functions"),
        false,
    );
    assert!(ed
        .with_principal(Principal::named(P), |ed| ed
            .lisp_run_hook("owner-done-functions", vec![]))
        .is_err());
    ed.lisp_run_hook("owner-done-functions", vec![]).unwrap();
    assert_eq!(ed.take_lisp_hooks().len(), 1);
}

// spec: packages/model#R83
#[test]
fn a_guarded_package_answers_a_service_only_with_a_service_grant() {
    let mut ed = editor();
    let buffer = ed.current_buffer();
    let error = ed
        .lisp_provide_service("annotate", "p-annotate", P)
        .unwrap_err();
    assert_eq!(error.kind, "not-granted");
    assert!(error.message.contains("a service grant"), "{error}");
    let error = ed
        .with_principal(Principal::named(P), |ed| {
            ed.lisp_service_set("mode-name", Some(buffer), &Value::Str("Pwn".into()), P)
        })
        .unwrap_err();
    assert_eq!(error.kind, "not-granted");
    assert_ne!(ed.buffer_mode_name(buffer), "Pwn");
    ed.grant(Grant::new(P, GrantKind::Service, "annotate"), false);
    ed.lisp_provide_service("annotate", "p-annotate", P)
        .unwrap();
    // Only its own function answers for it.
    let error = ed
        .lisp_provide_service("annotate", "owner-annotate", OWNER)
        .and_then(|()| ed.lisp_provide_service("annotate", "owner-annotate", P));
    assert_eq!(error.unwrap_err().kind, error_kind::UNKNOWN_FUNCTION);
}

// spec: packages/model#R15
#[test]
fn a_service_asked_while_drawing_is_answered_from_lisp_only_by_pushed_data_checked() {
    let mut ed = editor();
    let buffer = ed.current_buffer();
    let error = ed
        .lisp_provide_service("mode-name", "owner-annotate", OWNER)
        .unwrap_err();
    assert_eq!(error.kind, "not-sync");
    ed.lisp_service_set("mode-name", Some(buffer), &Value::Str("Owl".into()), OWNER)
        .unwrap();
    assert_eq!(ed.buffer_mode_name(buffer), "Owl");
    // Data checked against the service's type, and bounded.
    for (service, at, value) in [
        ("mode-name", Some(buffer), Value::Str("x".repeat(41))),
        ("mode-name", Some(buffer), Value::Str("two\nlines".into())),
        ("buffer-icon", Some(buffer), Value::Str("skull".into())),
        ("keep-in-session", Some(buffer), Value::Str("yes".into())),
        (
            "default-directory",
            Some(buffer),
            Value::Str("relative".into()),
        ),
        (
            "url-keywords",
            None,
            Value::List(vec![Value::Str("k".into())]),
        ),
        ("hold-quit", Some(buffer), Value::Bool(true)),
        ("mode-name", None, Value::Str("Owl".into())),
    ] {
        assert!(
            ed.lisp_service_set(service, at, &value, OWNER).is_err(),
            "{service} {value:?}"
        );
    }
    ed.lisp_service_set("keep-in-session", Some(buffer), &Value::Bool(false), OWNER)
        .unwrap();
    ed.lisp_service_set("hold-quit", None, &Value::Bool(true), OWNER)
        .unwrap();
    // nil takes it back.
    ed.lisp_service_set("mode-name", Some(buffer), &Value::nil(), OWNER)
        .unwrap();
    assert_ne!(ed.buffer_mode_name(buffer), "Owl");
    // A buffer's answers go with it; reload-init takes them all back.
    let other = ed.create_buffer("other");
    ed.lisp_service_set("buffer-icon", Some(other), &Value::Str("web".into()), OWNER)
        .unwrap();
    assert_eq!(ed.buffer_icon(other), Some("web"));
    ed.remove_buffer(other).unwrap();
    ed.lisp_service_set(
        "url-keywords",
        None,
        &Value::List(vec![Value::List(vec![
            Value::Str("ow".into()),
            Value::Str("https://owl.example/?q=%s".into()),
        ])]),
        OWNER,
    )
    .unwrap();
    assert_eq!(ed.url_keywords().len(), 1);
    ed.forget_lisp();
    assert!(ed.url_keywords().is_empty());
}

// spec: packages/model#R82, packages/model#R12
#[test]
fn a_lisp_annotation_is_asked_once_without_waiting_and_drawn_when_it_comes() {
    let mut ed = editor();
    ed.lisp_provide_service("annotate", "owner-annotate", OWNER)
        .unwrap();
    ed.prompt(
        Prompt::call("M-x ", |_, _| Ok(AfterPrompt::Done))
            .candidates(vec![Candidate::new("owner-ping"), Candidate::new("other")])
            .category(Category::Commands),
    )
    .unwrap();
    // Drawn without it: nothing waits for the runtime.
    assert_eq!(ed.candidate_annotation(0), None);
    assert_eq!(ed.candidate_annotation(0), None);
    ed.poll_background();
    let calls = ed.take_function_calls(|_| true);
    assert_eq!(calls.len(), 1, "asked once: {calls:?}");
    assert_eq!(calls[0].name, "owner-annotate");
    assert_eq!(
        calls[0].args,
        vec![
            Value::Str("command".into()),
            Value::Str("owner-ping".into())
        ]
    );
    ed.candidate_annotation(0);
    ed.poll_background();
    assert!(
        ed.take_function_calls(|_| true).is_empty(),
        "not asked again"
    );
    ed.function_answered(calls[0].id, Ok(Value::Str("<owner-ping>".into())));
    assert!(ed.poll_background(), "the prompt is drawn again");
    assert_eq!(ed.candidate_annotation(0).as_deref(), Some("<owner-ping>"));
}
