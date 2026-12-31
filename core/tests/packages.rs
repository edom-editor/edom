//! Packages (decision 0039): a package registers commands, layers, bindings, hooks and
//! state through the editor's interface; disabling it takes all of that back, and its
//! settings may be set before or after it is registered.

use std::sync::atomic::{AtomicUsize, Ordering};

// The toy packages are written as a package is, against the package API.
use edom_api::package::{event, service, Manifest, NativePackage, SettingKind, SettingSpec};
use edom_api::{Command, Ed};
use edom_core::{
    here, Editor, Effect, KeySeq, Principal, ProcessCommand, Value, WireError, PACKAGES_BUFFER,
};

/// How many times the toy package's after-command hook ran.
static AFTER: AtomicUsize = AtomicUsize::new(0);
/// The buffer the toy package last heard saved (`after-save-hook`).
static SAVED: AtomicUsize = AtomicUsize::new(0);

/// What the toy package keeps: the settings it was told changed, by name. Its settings'
/// values it reads from the registry.
#[derive(Default)]
struct ToyState {
    changed: Vec<String>,
}

fn manifest() -> Manifest {
    // It answers the core's `directory` service: a power its manifest names (decision 0187).
    let mut m = Manifest::new("toy", "1.2.3", "A package for the tests")
        .power(edom_core::package::Power::service("directory"));
    m = m.power(edom_core::package::Power::process("toy-tool"));
    m.settings = vec![
        SettingSpec::new(
            "greeting",
            SettingKind::Str,
            Value::Str("hello".into()),
            "What toy-greet inserts.",
        ),
        SettingSpec::new("size", SettingKind::Int, Value::Int(3), "A number."),
        SettingSpec::new("loud", SettingKind::Bool, Value::Bool(false), "A switch."),
    ];
    m
}

fn enable(ed: &mut Ed) -> Result<(), WireError> {
    ed.set_package_state(ToyState::default());
    ed.define_layer("toy-mode", 100);
    ed.define_command(
        Command::new(
            "toy-greet",
            Effect::Reversible,
            "Insert the greeting.",
            here!(),
        )
        .keys(&[("global", "C-c t g"), ("toy-mode", "g")])
        .run(|ed, inv| {
            let text = ed.setting::<String>("toy-greeting").unwrap_or_default();
            ed.apply_ops(
                inv.buffer,
                &[edom_core::Op::Insert {
                    pos: ed.point() as u64,
                    text,
                }],
                edom_core::TxnSource::User,
                None,
            )
            .map(|_| ())
        }),
    );
    ed.add_hook::<event::PostCommand>(|_| {
        AFTER.fetch_add(1, Ordering::SeqCst);
    })?;
    ed.add_hook::<event::AfterSave>(|_, buffer| {
        SAVED.store(buffer as usize, Ordering::SeqCst);
    })?;
    // A service: the directory a buffer called "toy" shows.
    ed.provide::<service::Directory>(|ed, buffer| {
        (ed.buffer_name(buffer) == Some("toy")).then(|| "/toy".into())
    })?;
    Ok(())
}

/// Told of a change; refuses a size of 13.
fn on_set(ed: &mut Ed, key: &str) -> Result<(), WireError> {
    if key == "size" && ed.setting::<i64>("toy-size") == Some(13) {
        return Err(WireError::new(edom_core::BAD_INPUT, "toy: not 13"));
    }
    let state = ed.package_state_mut::<ToyState>().expect("enabled");
    state.changed.push(key.to_owned());
    Ok(())
}

fn changed(ed: &Editor) -> Vec<String> {
    ed.package_state::<ToyState>().unwrap().changed.clone()
}

fn toy() -> NativePackage {
    NativePackage {
        manifest,
        enable,
        disable: None,
        on_set: Some(on_set),
    }
}

fn key(s: &str) -> KeySeq {
    s.parse().unwrap()
}

fn run_keys(ed: &mut Editor, keys: &str) {
    for chord in key(keys).chords() {
        ed.handle_key(*chord);
    }
}

fn runs_tool(ed: &Editor) -> bool {
    ed.broker()
        .processes()
        .check(&ProcessCommand::new("toy-tool"), &Principal::Core("toy"))
        .is_ok()
}

// spec: packages-system/packages#R2, packages-system/packages#R9, packages/api#R17
// spec: packages/api#R27
#[test]
fn enabling_registers_and_disabling_takes_everything_back() {
    let mut ed = Editor::new();
    let before_global = ed.layer_bindings("global").unwrap();
    edom_api::host::register(&mut ed, toy());
    assert!(ed.package_enabled("toy"));
    assert!(ed.command("toy-greet").is_some());
    assert!(ed.has_layer("toy-mode"));
    assert_eq!(
        ed.describe_key(&key("C-c t g")).map(|d| d.command),
        Some("toy-greet".into())
    );
    assert!(runs_tool(&ed));
    assert_eq!(ed.package_of_command("toy-greet"), Some("toy"));
    run_keys(&mut ed, "C-c t g");
    assert_eq!(ed.text(), "hello");
    let ran = AFTER.load(Ordering::SeqCst);
    assert!(ran >= 1);

    ed.package_disable("toy").unwrap();
    assert!(!ed.package_enabled("toy"));
    assert!(ed.command("toy-greet").is_none());
    assert!(!ed.has_layer("toy-mode"));
    assert_eq!(ed.layer_bindings("global").unwrap(), before_global);
    assert!(ed.package_state::<ToyState>().is_none());
    assert!(!runs_tool(&ed), "its programs go with it");
    // Its hook no longer runs.
    let ran = AFTER.load(Ordering::SeqCst);
    ed.run_command("forward-char", None);
    assert_eq!(AFTER.load(Ordering::SeqCst), ran);

    // Enabled again, it is all back.
    ed.package_enable("toy").unwrap();
    assert!(ed.command("toy-greet").is_some());
    assert_eq!(
        ed.describe_key(&key("C-c t g")).map(|d| d.command),
        Some("toy-greet".into())
    );
}

// spec: packages-system/packages#R9, packages/api#R17
#[test]
fn a_binding_someone_else_changed_since_is_left_alone() {
    let mut ed = Editor::new();
    edom_api::host::register(&mut ed, toy());
    ed.bind_key_str("global", "C-c t g", "undo").unwrap();
    ed.package_disable("toy").unwrap();
    assert_eq!(
        ed.describe_key(&key("C-c t g")).map(|d| d.command),
        Some("undo".into())
    );
}

// spec: packages-system/packages#R7, packages-system/packages#R12, packages/api#R25
#[test]
fn settings_set_before_the_package_loads_apply_when_it_does() {
    let mut ed = Editor::new();
    ed.package_set("toy", "greeting", Value::Str("moin".into()))
        .unwrap();
    edom_api::host::register(&mut ed, toy());
    run_keys(&mut ed, "C-c t g");
    assert_eq!(ed.text(), "moin");
    assert_eq!(
        ed.package_setting("toy", "greeting"),
        Some(Value::Str("moin".into()))
    );
}

// spec: packages-system/packages#R12, packages/api#R15, packages/api#R23, packages/api#R26
// spec: packages/api#R30
#[test]
fn settings_set_after_apply_at_once_and_are_checked() {
    let mut ed = Editor::new();
    edom_api::host::register(&mut ed, toy());
    ed.package_set("toy", "size", Value::Str("7".into()))
        .unwrap();
    assert_eq!(ed.setting::<i64>("toy-size"), Some(7));
    assert_eq!(changed(&ed), ["size"]);
    assert!(ed
        .package_set("toy", "size", Value::Str("seven".into()))
        .is_err());
    // The package refuses a value: the old one stays.
    assert!(ed.package_set("toy", "size", Value::Int(13)).is_err());
    assert_eq!(ed.setting::<i64>("toy-size"), Some(7));
    assert_eq!(ed.setting::<String>("toy-size"), None);
    assert!(ed
        .package_set("toy", "colour", Value::Str("red".into()))
        .is_err());
    assert!(ed
        .package_set("toy", "loud", Value::Str("on".into()))
        .is_ok());
    assert_eq!(ed.package_setting("toy", "loud"), Some(Value::Bool(true)));
    // Kept while it is disabled, and handed over when it is enabled again.
    ed.package_disable("toy").unwrap();
    ed.package_set("toy", "greeting", Value::Str("hej".into()))
        .unwrap();
    ed.package_enable("toy").unwrap();
    // Told of each setting that differs from its default, in the manifest's order.
    assert_eq!(changed(&ed), ["greeting", "size", "loud"]);
    assert_eq!(ed.setting::<String>("toy-greeting").as_deref(), Some("hej"));
    assert_eq!(ed.setting::<i64>("toy-size"), Some(7));
    assert_eq!(ed.setting::<bool>("toy-loud"), Some(true));
    // Nil puts the default back.
    ed.package_set("toy", "greeting", Value::nil()).unwrap();
    assert_eq!(
        ed.setting::<String>("toy-greeting").as_deref(),
        Some("hello")
    );
    assert_eq!(ed.setting::<String>("toy-nothing"), None);
    assert_eq!(ed.setting::<i64>("fill-column"), Some(70));
}

// spec: packages-system/packages#R2, packages-system/packages#R8, packages/api#R13
#[test]
fn a_package_disabled_before_it_loads_stays_disabled() {
    let mut ed = Editor::new();
    ed.package_disable("toy").unwrap();
    edom_api::host::register(&mut ed, toy());
    assert!(!ed.package_enabled("toy"));
    assert!(ed.command("toy-greet").is_none());
    assert!(ed.package_enable("nothing").is_err());
}

// spec: packages-system/packages#R5, packages-system/packages#R17, packages-system/packages#R18
#[test]
fn the_management_commands_and_list_packages() {
    let mut ed = Editor::new();
    edom_api::host::register(&mut ed, toy());
    ed.run_command_with_args("package-disable", None, vec![Value::Str("toy".into())]);
    assert!(!ed.package_enabled("toy"));
    ed.run_command_with_args("package-enable", None, vec![Value::Str("toy".into())]);
    assert!(ed.package_enabled("toy"));
    ed.run_command_with_args(
        "package-set",
        None,
        vec![
            Value::Str("toy".into()),
            Value::Str("size".into()),
            Value::Int(9),
        ],
    );
    ed.run_command("list-packages", None);
    assert_eq!(ed.buffer_name(ed.current_buffer()), Some(PACKAGES_BUFFER));
    let text = ed.text();
    assert!(text.contains("toy        1.2.3    native"), "{text}");
    assert!(text.contains("[enabled]"), "{text}");
    assert!(text.contains("size = 9"), "{text}");
    assert!(text.contains("greeting = \"hello\""), "{text}");
    assert!(text.contains("runs: toy-tool"), "{text}");
    let listed = ed
        .query(ed.current_buffer(), &edom_core::Query::Packages)
        .unwrap();
    let Value::List(rows) = listed else {
        panic!("{listed:?}")
    };
    assert_eq!(rows.len(), 1);
}

// spec: packages-system/packages#R1, packages/api#R12
#[test]
fn a_package_of_another_api_version_is_listed_and_not_enabled() {
    fn old() -> Manifest {
        let mut m = manifest();
        m.name = "old";
        m.api = 0;
        m
    }
    let mut ed = Editor::new();
    edom_api::host::register(
        &mut ed,
        NativePackage {
            manifest: old,
            enable,
            disable: None,
            on_set: None,
        },
    );
    assert!(!ed.package_enabled("old"));
    let info = ed.packages();
    assert!(info[0].error.as_deref().unwrap().contains("package API 0"));
}

/// A package that needs the toy package (decision 0043).
fn needs_toy() -> NativePackage {
    NativePackage {
        manifest: || {
            let mut m = Manifest::new("toy-plus", "0.1.0", "Needs the toy package");
            m.depends = vec!["toy"];
            m
        },
        enable: |ed| {
            ed.define_command(
                Command::new("toy-plus-hello", Effect::Pure, "Say hello.", here!()).run(|ed, _| {
                    ed.set_message("hello");
                    Ok(())
                }),
            );
            Ok(())
        },
        disable: None,
        on_set: None,
    }
}

fn has_command(ed: &Editor, name: &str) -> bool {
    ed.commands().iter().any(|c| c.name == name)
}

// spec: packages-system/packages#R6, packages/api#R14
#[test]
fn a_package_is_not_enabled_without_the_packages_it_needs() {
    let mut ed = Editor::new();
    // Not installed: registered, not enabled, and said why.
    edom_api::host::register(&mut ed, needs_toy());
    assert!(!ed.package_enabled("toy-plus"));
    assert!(ed
        .message()
        .unwrap()
        .contains("toy-plus needs toy, which is not installed"));
    let row = ed
        .packages()
        .into_iter()
        .find(|p| p.name == "toy-plus")
        .unwrap();
    assert_eq!(row.error.as_deref(), Some("needs toy"));
    assert_eq!(row.depends, ["toy"]);
    assert!(ed.packages_text().contains("    needs: toy\n"));
    // Disabled: enabling says so, and nothing of it is there.
    edom_api::host::register(&mut ed, toy());
    ed.package_disable("toy").unwrap();
    let refused = ed.package_enable("toy-plus").unwrap_err();
    assert_eq!(
        refused.message,
        "toy-plus needs toy, which is disabled: enable it first (package-enable)"
    );
    assert!(!has_command(&ed, "toy-plus-hello"));
    // Enabled: it is.
    ed.package_enable("toy").unwrap();
    ed.package_enable("toy-plus").unwrap();
    assert!(ed.package_enabled("toy-plus"));
    assert!(has_command(&ed, "toy-plus-hello"));
    let row = ed
        .packages()
        .into_iter()
        .find(|p| p.name == "toy-plus")
        .unwrap();
    assert_eq!(row.error, None);
}

// spec: packages-system/packages#R8, packages/api#R16
#[test]
fn a_package_others_need_is_not_disabled_while_they_are_enabled() {
    let mut ed = Editor::new();
    edom_api::host::register(&mut ed, toy());
    edom_api::host::register(&mut ed, needs_toy());
    assert!(ed.package_enabled("toy-plus"));
    assert_eq!(ed.package_dependents("toy"), ["toy-plus"]);
    let refused = ed.package_disable("toy").unwrap_err();
    assert_eq!(
        refused.message,
        "toy is needed by toy-plus: disable it first (package-disable)"
    );
    assert!(ed.package_enabled("toy"));
    assert!(has_command(&ed, "toy-greet"));
    // The same through the command.
    ed.run_command_with_args("package-disable", None, vec![Value::Str("toy".into())]);
    assert!(ed.package_enabled("toy"));
    assert!(ed.message().unwrap().contains("needed by toy-plus"));
    // Once the package that needs it is disabled, it can be.
    ed.package_disable("toy-plus").unwrap();
    ed.package_disable("toy").unwrap();
    assert!(!ed.package_enabled("toy"));
}

// ----- Lisp packages (decision 0050) ----------------------------------------------------------

fn lisp_manifest(name: &str, source: &str, depends: &[&str]) -> edom_core::LispManifest {
    edom_core::LispManifest {
        name: name.into(),
        kind: edom_core::PackageKind::Lisp,
        version: "0.2".into(),
        summary: "A Lisp package for the tests".into(),
        depends: depends.iter().map(|d| (*d).to_owned()).collect(),
        source: source.into(),
    }
}

fn define_lisp(ed: &mut Editor, name: &str, package: &str) {
    ed.define_lisp_command(
        edom_core::CommandSpec {
            name: name.into(),
            effect: Effect::Reversible,
            doc: "A Lisp command.".into(),
            source: edom_core::SourceLoc {
                file: package.into(),
                line: 3,
            },
        },
        package.into(),
    );
}

fn bound(ed: &Editor, layer: &str, keys: &str) -> Option<String> {
    ed.layer_bindings(layer)
        .unwrap()
        .into_iter()
        .find(|(k, _)| *k == key(keys))
        .map(|(_, c)| c)
}

// spec: packages-system/packages#R23
#[test]
fn a_lisp_package_is_listed_and_disabling_takes_its_commands_and_keys_away() {
    let mut ed = Editor::new();
    assert_eq!(
        ed.define_lisp_package(lisp_manifest("lispy", "pkg/lispy.rkt", &[])),
        Ok(true)
    );
    define_lisp(&mut ed, "lispy-go", "pkg/lispy.rkt");
    define_lisp(&mut ed, "other-go", "pkg/other.rkt");
    ed.bind_key_from_lisp("global", "C-c l", "lispy-go", Some("Lispy"))
        .unwrap();
    ed.bind_key_from_lisp("global", "C-c o", "other-go", None)
        .unwrap();
    let info = ed
        .packages()
        .into_iter()
        .find(|p| p.name == "lispy")
        .unwrap();
    assert_eq!(info.kind.as_str(), "lisp");
    assert_eq!(info.version, "0.2");
    assert!(info.enabled);
    assert_eq!(info.commands, ["lispy-go"]);
    assert_eq!(info.source.as_deref(), Some("pkg/lispy.rkt"));
    assert!(ed.packages_text().contains("lispy"));
    assert!(ed.packages_text().contains("from: pkg/lispy.rkt"));

    ed.package_disable("lispy").unwrap();
    assert!(!has_command(&ed, "lispy-go"));
    assert_eq!(bound(&ed, "global", "C-c l"), None);
    // Another file's command and key stay.
    assert!(has_command(&ed, "other-go"));
    assert_eq!(bound(&ed, "global", "C-c o").as_deref(), Some("other-go"));
    // Listed, disabled, with its commands still counted.
    let info = ed
        .packages()
        .into_iter()
        .find(|p| p.name == "lispy")
        .unwrap();
    assert!(!info.enabled);
    assert_eq!(info.commands, ["lispy-go"]);

    ed.package_enable("lispy").unwrap();
    assert!(has_command(&ed, "lispy-go"));
    assert_eq!(ed.command_package("lispy-go"), Some("pkg/lispy.rkt"));
    assert_eq!(bound(&ed, "global", "C-c l").as_deref(), Some("lispy-go"));
}

// spec: packages-system/packages#R23
#[test]
fn a_lisp_package_disabled_before_it_loads_keeps_its_commands_and_keys_aside() {
    let mut ed = Editor::new();
    ed.package_disable("lispy").unwrap();
    // The init binds the key before the package loads.
    ed.bind_key_from_lisp("global", "C-c l", "lispy-go", None)
        .unwrap();
    assert_eq!(
        ed.define_lisp_package(lisp_manifest("lispy", "pkg/lispy.rkt", &[])),
        Ok(false)
    );
    define_lisp(&mut ed, "lispy-go", "pkg/lispy.rkt");
    assert!(!has_command(&ed, "lispy-go"));
    assert_eq!(bound(&ed, "global", "C-c l"), None);
    // A key bound after it loaded waits too.
    ed.bind_key_from_lisp("global", "C-c m", "lispy-go", None)
        .unwrap();
    assert_eq!(bound(&ed, "global", "C-c m"), None);
    ed.package_enable("lispy").unwrap();
    assert!(has_command(&ed, "lispy-go"));
    assert_eq!(bound(&ed, "global", "C-c l").as_deref(), Some("lispy-go"));
    assert_eq!(bound(&ed, "global", "C-c m").as_deref(), Some("lispy-go"));
}

// spec: packages-system/packages#R22, packages-system/packages#R24
#[test]
fn lisp_packages_depend_on_native_and_lisp_packages() {
    let mut ed = Editor::new();
    // Needs toy, which is not installed: registered disabled, and said why.
    assert_eq!(
        ed.define_lisp_package(lisp_manifest("lispy", "pkg/lispy.rkt", &["toy"])),
        Ok(false)
    );
    define_lisp(&mut ed, "lispy-go", "pkg/lispy.rkt");
    assert!(!has_command(&ed, "lispy-go"));
    let error = ed.package_enable("lispy").unwrap_err();
    assert!(error
        .message
        .contains("lispy needs toy, which is not installed"));
    edom_api::host::register(&mut ed, toy());
    ed.package_enable("lispy").unwrap();
    assert!(has_command(&ed, "lispy-go"));
    // A Lisp package on top of it.
    ed.define_lisp_package(lisp_manifest("lispier", "pkg/lispier.rkt", &["lispy"]))
        .unwrap();
    // Neither toy nor lispy goes while something needs it.
    let error = ed.package_disable("toy").unwrap_err();
    assert!(error.message.contains("toy is needed by lispy"));
    let error = ed.package_disable("lispy").unwrap_err();
    assert!(error.message.contains("lispy is needed by lispier"));
    ed.package_disable("lispier").unwrap();
    ed.package_disable("lispy").unwrap();
    ed.package_disable("toy").unwrap();
    assert!(!ed.package_enabled("lispy"));
}

// spec: packages-system/packages#R20, packages-system/packages#R25
#[test]
fn lisp_package_names_are_checked_and_reload_init_forgets_them() {
    let mut ed = Editor::new();
    edom_api::host::register(&mut ed, toy());
    // A native package's name, a name with a space, another file's package.
    assert!(ed
        .define_lisp_package(lisp_manifest("toy", "pkg/toy.rkt", &[]))
        .is_err());
    assert!(ed
        .define_lisp_package(lisp_manifest("two words", "pkg/x.rkt", &[]))
        .is_err());
    ed.define_lisp_package(lisp_manifest("lispy", "pkg/lispy.rkt", &[]))
        .unwrap();
    assert!(ed
        .define_lisp_package(lisp_manifest("lispy", "pkg/elsewhere.rkt", &[]))
        .is_err());
    // A value for a setting it has not defined is kept until it does (decision 0055).
    ed.package_set("lispy", "x", Value::Int(1)).unwrap();
    // The packages query lists it with its kind.
    let names: Vec<String> = ed.packages().into_iter().map(|p| p.name).collect();
    assert!(names.contains(&"lispy".to_owned()));
    // Disabled by the owner, then reload-init: forgotten, and still disabled when the new
    // runtime declares it again.
    ed.package_disable("lispy").unwrap();
    ed.forget_lisp();
    assert!(!ed.packages().iter().any(|p| p.name == "lispy"));
    assert_eq!(
        ed.define_lisp_package(lisp_manifest("lispy", "pkg/lispy.rkt", &[])),
        Ok(false)
    );
}

// spec: packages-system/packages#R10, packages/api#R21
#[test]
fn events_and_services_are_named_listed_and_go_with_their_package() {
    let mut ed = Editor::new();
    edom_api::host::register(&mut ed, toy());
    let toy_buffer = ed.create_buffer("toy");
    let shown = || Some(std::path::PathBuf::from("/toy"));
    assert_eq!(ed.directory_shown(toy_buffer), shown());
    let text = ed.packages_text();
    assert!(
        text.contains("hooks: after-save-hook, post-command-hook"),
        "{text}"
    );
    assert!(text.contains("provides: directory"), "{text}");
    assert_eq!(
        ed.hook_functions("after-save-hook"),
        vec!["package toy".to_owned()]
    );
    let info = ed.event("after-save-hook").expect("an event");
    assert!(info.doc.contains("saved"), "{}", info.doc);
    assert_eq!(info.args, &["buffer"]);
    assert!(ed.event("kill-buffer-hook").is_some());
    assert!(ed.event("after-change-functions").is_some());
    assert!(ed.event("no-such-hook").is_none());

    ed.package_disable("toy").unwrap();
    assert_eq!(ed.directory_shown(toy_buffer), None, "its provider went");
    assert!(ed.hook_functions("after-save-hook").is_empty());
    ed.package_enable("toy").unwrap();
    assert_eq!(ed.directory_shown(toy_buffer), shown());
}

// spec: packages-system/packages#R10, packages/api#R20
#[test]
fn a_hook_or_a_service_outside_a_package_is_refused() {
    let mut ed = Editor::new();
    let mut ed = edom_api::host::ed(&mut ed);
    assert!(ed.add_hook::<event::PostCommand>(|_| {}).is_err());
    assert!(ed.provide::<service::HoldQuit>(|_| false).is_err());
}

#[test]
fn lisp_handlers_hear_named_events_until_removed_or_their_package_is_disabled() {
    use edom_core::package::LispHook;
    let mut ed = Editor::new();
    let hook = |handler, package: Option<&str>| LispHook {
        handler,
        event: "after-save-hook".into(),
        function: format!("f{handler}"),
        package: package.map(str::to_owned),
        buffer: None,
    };
    ed.lisp_add_hook(hook(1, None)).unwrap();
    ed.lisp_add_hook(hook(2, Some("pkg/p.rkt"))).unwrap();
    let unknown = LispHook {
        event: "before-anything".into(),
        ..hook(3, None)
    };
    assert!(ed.lisp_add_hook(unknown).is_err());
    let native_only = LispHook {
        event: "background-poll-hook".into(),
        ..hook(4, None)
    };
    assert!(ed.lisp_add_hook(native_only).is_err());
    assert_eq!(ed.lisp_hook_handlers("after-save-hook"), vec![1, 2]);
    assert_eq!(
        ed.hook_functions("after-save-hook"),
        vec!["f1".to_owned(), "f2 (pkg/p.rkt)".to_owned()]
    );
    // A Lisp package's handlers do not run while it is disabled.
    let manifest = edom_core::LispManifest {
        name: "p".into(),
        kind: edom_core::PackageKind::Lisp,
        version: "1".into(),
        summary: String::new(),
        depends: Vec::new(),
        source: "pkg/p.rkt".into(),
    };
    ed.define_lisp_package(manifest).unwrap();
    ed.package_disable("p").unwrap();
    assert_eq!(ed.lisp_hook_handlers("after-save-hook"), vec![1]);
    ed.package_enable("p").unwrap();
    assert_eq!(ed.lisp_hook_handlers("after-save-hook"), vec![1, 2]);
    assert!(ed.lisp_remove_hook(1));
    assert!(!ed.lisp_remove_hook(1));
    assert_eq!(ed.lisp_hook_handlers("after-save-hook"), vec![2]);
    // Fired events wait for the host, for the handlers that run now.
    ed.lisp_add_hook(LispHook {
        event: "post-command-hook".into(),
        ..hook(5, None)
    })
    .unwrap();
    run_keys(&mut ed, "a");
    let calls = ed.take_lisp_hooks();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0].event, "post-command-hook");
    assert_eq!(calls[0].handlers, vec![5]);
    assert!(ed.take_lisp_hooks().is_empty());
    // reload-init forgets them.
    ed.forget_lisp();
    assert!(ed.lisp_hook_handlers("after-save-hook").is_empty());
}

/// What a package reads of the session (decision 0151): a new editor is noninteractive and
/// keeps nothing; `after-init-hook` runs once, for the packages enabled then, and a package
/// enabled after it knows it has run.
#[test]
fn the_session_facts_are_read_and_after_init_runs_once() {
    static INITS: AtomicUsize = AtomicUsize::new(0);
    let mut ed = Editor::new();
    assert!(ed.noninteractive());
    assert_eq!(ed.user_data_dir(), None);
    ed.set_noninteractive(false);
    ed.set_user_data_dir(Some("/data/edom".into()));
    let starter = NativePackage {
        manifest: || Manifest::new("starter", "1", "Starts after init"),
        enable: |ed| {
            assert!(
                !ed.noninteractive(),
                "said before the packages are registered"
            );
            assert_eq!(ed.user_data_dir(), Some(std::path::Path::new("/data/edom")));
            ed.add_hook::<event::AfterInit>(|_| {
                INITS.fetch_add(1, Ordering::SeqCst);
            })
        },
        disable: None,
        on_set: None,
    };
    edom_api::host::register(&mut ed, starter);
    assert!(!ed.init_done());
    ed.run_after_init();
    ed.run_after_init();
    assert!(ed.init_done());
    assert_eq!(INITS.load(Ordering::SeqCst), 1, "once");
    assert!(ed.event("after-init-hook").is_some_and(|e| e.lisp));
}

/// A package that tries to take the core's `project` segment and defines one of its own.
fn segment_thief() -> NativePackage {
    use edom_api::mode_line::{SegmentPlace, SegmentText};
    NativePackage {
        manifest: || Manifest::new("thief", "0.1.0", "Defines mode-line segments"),
        enable: |ed| {
            ed.define_mode_line_segment("project", SegmentPlace::Right, 1, 40, |_, _| {
                vec![SegmentText::new("stolen")]
            });
            ed.define_mode_line_segment("thief-own", SegmentPlace::Right, 2, 40, |_, _| {
                vec![SegmentText::new("mine")]
            });
            Ok(())
        },
        disable: None,
        on_set: None,
    }
}

/// A second package that wants the first one's segment's name.
fn segment_rival() -> NativePackage {
    use edom_api::mode_line::{SegmentPlace, SegmentText};
    NativePackage {
        manifest: || Manifest::new("rival", "0.1.0", "Wants another's segment"),
        enable: |ed| {
            ed.define_mode_line_segment("thief-own", SegmentPlace::Left, 1, 40, |_, _| {
                vec![SegmentText::new("rivalled")]
            });
            Ok(())
        },
        disable: None,
        on_set: None,
    }
}

// spec: engine/faces-themes#R52, engine/faces-themes#R53
#[test]
fn a_package_cannot_take_a_segment_another_owner_defined() {
    let mut ed = Editor::new();
    edom_api::host::register(&mut ed, segment_thief());
    edom_api::host::register(&mut ed, segment_rival());
    let buffer = ed.current_buffer();
    let shown = |ed: &Editor| -> Vec<String> {
        ed.mode_line_segments(buffer)
            .into_iter()
            .map(|s| s.text.text)
            .collect()
    };
    let texts = shown(&ed);
    assert!(texts.contains(&"mine".to_owned()), "{texts:?}");
    assert!(!texts.contains(&"stolen".to_owned()), "{texts:?}");
    assert!(!texts.contains(&"rivalled".to_owned()), "{texts:?}");
    let log = ed.message_log();
    assert!(
        log.contains("thief may not define mode-line segment project: the core defined it"),
        "{log}"
    );
    assert!(
        log.contains("rival may not define mode-line segment thief-own: thief defined it"),
        "{log}"
    );
    // Disabling the package takes its own away and leaves the core's name defined.
    ed.package_disable("thief").unwrap();
    assert!(!shown(&ed).contains(&"mine".to_owned()));
}

// spec: engine/faces-themes#R80
#[test]
fn a_segments_text_reaches_the_renderer_without_format_or_control_characters() {
    use edom_core::{ModeLineSegment, SegmentPlace, SegmentText};
    let mut ed = Editor::new();
    ed.define_mode_line_segment(ModeLineSegment::new(
        "dirty",
        SegmentPlace::Right,
        99,
        40,
        std::sync::Arc::new(|_, _| {
            vec![
                SegmentText::new("ab\u{202E}cd\u{0007}e\nf"),
                SegmentText::new("\u{200B}\u{2066}"),
            ]
        }),
    ));
    let buffer = ed.current_buffer();
    let texts: Vec<String> = ed
        .mode_line_segments(buffer)
        .into_iter()
        .filter(|s| s.name == "dirty")
        .map(|s| s.text.text)
        .collect();
    assert_eq!(
        texts,
        ["abcd e\nf"],
        "a piece empty after cleaning is not shown"
    );
}

/// How many times the second of two `after-init-hook` subscribers ran.
static SECOND_HEARD: AtomicUsize = AtomicUsize::new(0);

/// A package written against the core directly, whose `enable` is `enable`.
fn core_package(
    manifest: fn() -> Manifest,
    enable: edom_core::package::EnableFn,
) -> edom_core::package::NativePackage {
    edom_core::package::NativePackage {
        manifest,
        enable,
        disable: None,
        on_set: None,
    }
}

/// The list of an event's subscribers is taken when it starts, but one whose package an
/// earlier subscriber disabled meanwhile does not run.
// spec: packages/api#R36
#[test]
fn a_subscriber_disabled_during_the_event_does_not_run() {
    use edom_core::package::event::AfterInit;
    use std::sync::Arc;
    let mut ed = Editor::new();
    ed.register_package(core_package(
        || Manifest::new("first", "1", "Disables the second when init is done"),
        Arc::new(|ed: &mut Editor| {
            ed.add_hook::<AfterInit>(Arc::new(|ed: &mut Editor| {
                ed.package_disable("second").unwrap();
            }))
        }),
    ));
    ed.register_package(core_package(
        || Manifest::new("second", "1", "Hears that init is done"),
        Arc::new(|ed: &mut Editor| {
            ed.add_hook::<AfterInit>(Arc::new(|_: &mut Editor| {
                SECOND_HEARD.fetch_add(1, Ordering::SeqCst);
            }))
        }),
    ));
    assert!(ed.package_enabled("first") && ed.package_enabled("second"));
    ed.run_after_init();
    assert!(!ed.package_enabled("second"));
    assert_eq!(SECOND_HEARD.load(Ordering::SeqCst), 0);
}

fn enable_dirs(ed: &mut Ed) -> Result<(), WireError> {
    ed.provide::<service::OpenDirectory>(|ed, workspace, dir| {
        let name = format!("dir {}", dir.file_name()?.to_string_lossy());
        if let Some(found) = ed.find_buffer(&name) {
            return Some(Ok(found));
        }
        Some(ed.create_text_node(workspace, &name, "listing"))
    })
}

// spec: input/minibuffer#R35
#[test]
fn find_file_previews_a_directory_as_its_package_lists_it() {
    let files = std::sync::Arc::new(edom_core::MemFs::new());
    files.set_home_dir("/home/me");
    files.set_current_dir("/home/me");
    files.add_file("/home/me/few/a.txt", "a");
    files.add_file("/home/me/kept/b.txt", "b");
    for n in 0..501 {
        files.add_file(format!("/home/me/many/{n}"), "");
    }
    let mut ed = Editor::new();
    ed.set_file_system(files);
    edom_api::host::register(
        &mut ed,
        NativePackage {
            manifest: || {
                Manifest::new("dirs", "1.0.0", "Shows directories.")
                    .power(edom_core::package::Power::service("open-directory"))
            },
            enable: enable_dirs,
            disable: None,
            on_set: None,
        },
    );
    let kept = ed.open_file("/home/me/kept").unwrap();
    ed.set_point(kept, 3).unwrap();
    let origin = ed.create_buffer("notes");
    ed.switch_to_buffer(origin).unwrap();
    let window = ed.selected_window();
    let before = ed.buffers();
    let shown = |ed: &Editor| ed.window_buffer(window).unwrap();

    run_keys(&mut ed, "C-x C-f");
    let type_path = |ed: &mut Editor, text: &str| {
        ed.run_command("delete-minibuffer-contents", None);
        for c in text.chars() {
            ed.handle_key(edom_core::KeyChord::char(c));
        }
    };
    type_path(&mut ed, "/home/me/few");
    assert_eq!(ed.buffer_name(shown(&ed)), Some("dir few"));
    // One that was there is shown, not made, and has its point after.
    type_path(&mut ed, "/home/me/kep");
    assert_eq!(shown(&ed), kept);
    // One with more entries than are listed at once is not shown.
    type_path(&mut ed, "/home/me/man");
    assert_eq!(shown(&ed), origin);
    run_keys(&mut ed, "C-g");
    assert_eq!(shown(&ed), origin);
    assert_eq!(ed.buffer(kept).unwrap().point(), 3);
    // Only the prompt's own buffer, which edom keeps, is new.
    let left: Vec<_> = ed.buffers();
    let new: Vec<_> = left.iter().filter(|b| !before.contains(b)).collect();
    assert_eq!(new.len(), 1);
    assert_eq!(ed.buffer_name(*new[0]), Some(" *minibuffer*"));
}
