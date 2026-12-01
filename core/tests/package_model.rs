//! What step 4 of the package model built (decision 0182, spec/packages/model.md R22 to
//! R24, R26): the core registers an app's packages after those each needs, whatever their
//! order, and lists one whose dependency is not in the build; a native package's former
//! name and its settings' former names still work for one version, with a note; an
//! upstream setting name its manifest maps is an alias of its own; a feature has one
//! provider. The packages are defined here, against the package API.

use edom_api::package::{Feature, Manifest, NativePackage, SettingKind, SettingSpec};
use edom_api::{Command, Ed};
use edom_core::{here, Editor, Effect, LispManifest, PackageKind, Value, WireError};

fn enable(ed: &mut Ed) -> Result<(), WireError> {
    ed.define_command(
        Command::new("demo-hello", Effect::Pure, "Say hello.", here!()).run(|_, _| Ok(())),
    );
    Ok(())
}

fn nothing(_: &mut Ed) -> Result<(), WireError> {
    Ok(())
}

/// `edom-demo`, which was `demo`, stands in for the feature `demo` and maps the upstream
/// option `demo-width` onto its `width`.
fn demo() -> NativePackage {
    NativePackage {
        manifest: demo_manifest,
        enable,
        disable: None,
        on_set: None,
    }
}

fn demo_manifest() -> Manifest {
    let mut m = Manifest::new("edom-demo", "0.1.0", "A package of these tests")
        .formerly("demo")
        .provides(
            Feature::new("demo")
                .commands(&["demo-hello"])
                .settings(&[("demo-width", "edom-demo-width")]),
        );
    m.settings = vec![
        SettingSpec::new("width", SettingKind::Int, Value::Int(80), "How wide."),
        SettingSpec::new(
            "colour",
            SettingKind::Str,
            Value::Str("red".into()),
            "Its colour.",
        ),
    ];
    m
}

/// A package that needs `edom-demo`.
fn needs_demo() -> NativePackage {
    NativePackage {
        manifest: || {
            let mut m = Manifest::new("edom-demo-plus", "0.1.0", "Needs edom-demo");
            m.depends = vec!["edom-demo"];
            m
        },
        enable: nothing,
        disable: None,
        on_set: None,
    }
}

/// Another package standing in for the feature `demo`.
fn other_demo() -> NativePackage {
    NativePackage {
        manifest: || {
            Manifest::new("edom-demo-too", "0.1.0", "Another provider")
                .provides(Feature::new("demo"))
        },
        enable: nothing,
        disable: None,
        on_set: None,
    }
}

fn native(list: Vec<NativePackage>) -> Vec<edom_core::NativePackage> {
    list.into_iter().map(edom_api::host::native).collect()
}

// spec: packages/model#R26
#[test]
fn packages_are_registered_after_those_they_need_whatever_the_order() {
    let mut ed = Editor::new();
    ed.register_packages(native(vec![needs_demo(), demo()]));
    assert!(ed.package_enabled("edom-demo"));
    assert!(ed.package_enabled("edom-demo-plus"));
    let names: Vec<String> = ed.packages().into_iter().map(|p| p.name).collect();
    assert_eq!(names, ["edom-demo", "edom-demo-plus"]);
}

// spec: packages/model#R26
#[test]
fn a_package_whose_dependency_is_not_in_the_build_is_listed_and_not_enabled() {
    let mut ed = Editor::new();
    ed.register_packages(native(vec![needs_demo()]));
    let info = ed.packages();
    assert_eq!(info.len(), 1);
    assert!(!info[0].enabled);
    assert_eq!(
        info[0].error.as_deref(),
        Some("edom-demo-plus needs edom-demo, which is not in this build")
    );
}

/// `package-enable`, `use-package` and `PACKAGE-KEY` settings take a package's former name
/// for one version, and say once that it is going (decision 0182).
// spec: packages/model#R22
#[test]
fn a_former_name_enables_and_sets_the_package_with_a_note() {
    let mut ed = Editor::new();
    ed.register_packages(native(vec![demo()]));
    ed.package_disable("demo").unwrap();
    assert!(!ed.package_enabled("edom-demo"));
    assert!(ed
        .message_log()
        .contains("demo is now edom-demo; the old name works until the next version"));
    ed.package_enable("demo").unwrap();
    assert!(ed.package_enabled("edom-demo"));
    ed.package_set("", "demo-colour", Value::Str("blue".into()))
        .unwrap();
    assert_eq!(
        ed.package_setting("edom-demo", "colour"),
        Some(Value::Str("blue".into()))
    );
    assert!(ed.message_log().contains(
        "demo-colour is now edom-demo-colour; the old name works until the next version"
    ));
    // The new names, and a native package's own, say nothing.
    let said = ed.message_log().matches("is now").count();
    ed.package_set("", "edom-demo-colour", Value::Str("green".into()))
        .unwrap();
    assert_eq!(ed.message_log().matches("is now").count(), said);
}

/// An upstream option the manifest maps is an alias of the package's own setting, and
/// says nothing (design §8.7).
// spec: packages/model#R24
#[test]
fn an_upstream_setting_name_is_an_alias_of_the_packages_own() {
    let mut ed = Editor::new();
    ed.register_packages(native(vec![demo()]));
    let said = ed.message_log().matches("is now").count();
    ed.package_set("", "demo-width", Value::Int(100)).unwrap();
    assert_eq!(
        ed.package_setting("edom-demo", "width"),
        Some(Value::Int(100))
    );
    assert_eq!(ed.package_setting("", "demo-width"), Some(Value::Int(100)));
    assert_eq!(ed.message_log().matches("is now").count(), said);
    assert_eq!(ed.feature_provider("demo").as_deref(), Some("edom-demo"));
}

/// A feature has one provider: a second native package that stands in for it is not
/// enabled, nor is a Lisp package of the feature's name, each with a message that says
/// which package holds it and how to disable it (spec/packages/model.md R23).
// spec: packages/model#R23
#[test]
fn a_second_provider_of_a_feature_is_refused() {
    let mut ed = Editor::new();
    ed.register_packages(native(vec![demo(), other_demo()]));
    assert!(ed.package_enabled("edom-demo"));
    assert!(!ed.package_enabled("edom-demo-too"));
    let error = ed.package_enable("edom-demo-too").unwrap_err();
    assert_eq!(
        error.message,
        "demo is provided by edom-demo. To use edom-demo-too instead, add \
         (use-package edom-demo #:disabled #t) to your init."
    );
    let lisp = ed
        .define_lisp_package(LispManifest {
            name: "demo".into(),
            kind: PackageKind::Elisp,
            version: "1".into(),
            summary: String::new(),
            depends: Vec::new(),
            source: "/tmp/demo.el".into(),
        })
        .unwrap_err();
    assert!(
        lisp.message.starts_with("demo is provided by edom-demo."),
        "{}",
        lisp.message
    );
    // Disabling the holder frees the feature.
    ed.package_disable("edom-demo").unwrap();
    ed.package_enable("edom-demo-too").unwrap();
    assert_eq!(
        ed.feature_provider("demo").as_deref(),
        Some("edom-demo-too")
    );
}
