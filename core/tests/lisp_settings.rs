//! Settings the Lisp defines (decision 0055): `define-setting` and Elisp options in the
//! core's registry, set by `setopt`, read by the `setting` query, taken away while their
//! package is disabled and forgotten by `reload-init` when no file defines them again.

use edom_core::{
    Editor, KeyOutcome, LispManifest, LispSettingDef, PackageKind, Query, Sexp, SourceLoc, Value,
};

fn s(text: &str) -> Value {
    Value::Str(text.to_owned())
}

fn manifest(name: &str, source: &str, kind: PackageKind) -> LispManifest {
    LispManifest {
        name: name.into(),
        kind,
        version: "1".into(),
        summary: String::new(),
        depends: Vec::new(),
        source: source.into(),
    }
}

fn def(name: &str, kind: &str, default: Value, source: &str) -> LispSettingDef {
    LispSettingDef {
        name: name.into(),
        kind: Sexp::parse(kind).unwrap(),
        default,
        doc: "How wide the toy is.\nMore.".into(),
        local: false,
        at: Some(SourceLoc {
            file: source.into(),
            line: 4,
        }),
        source: source.into(),
    }
}

fn setopt(ed: &mut Editor, name: &str, value: Value) -> Result<(), String> {
    let (package, key) = name.split_once('/').unwrap_or(("", name));
    match ed.run_command_with_args(
        "package-set",
        None,
        vec![s(package), s(key), value, s("init.rkt:9")],
    ) {
        KeyOutcome::Ran { .. } => Ok(()),
        KeyOutcome::Failed { error, .. } => Err(error.message),
        other => panic!("{other:?}"),
    }
}

fn query(ed: &mut Editor, name: &str) -> Result<Value, String> {
    let buffer = ed.current_buffer();
    ed.query_mut(
        buffer,
        &Query::Setting {
            name: name.to_owned(),
        },
    )
    .map_err(|e| e.message)
}

// spec: input/settings-hooks-modes#R8, packages-system/packages#R13
#[test]
fn a_package_setting_is_typed_set_read_and_described() {
    let mut ed = Editor::new();
    ed.define_lisp_package(manifest("toy", "pkg/toy.rkt", PackageKind::Lisp))
        .unwrap();
    // Set before it is defined (the owner's init loads first): kept, then taken over.
    setopt(&mut ed, "toy-width", Value::Int(90)).unwrap();
    let now = ed
        .define_lisp_setting(def("toy-width", "int", Value::Int(80), "pkg/toy.rkt"))
        .unwrap();
    assert_eq!(now, Value::Int(90));
    assert_eq!(ed.setting::<i64>("toy-width"), Some(90));
    assert_eq!(query(&mut ed, "toy-width"), Ok(Value::Int(90)));
    // Typed.
    let error = setopt(&mut ed, "toy-width", s("wide")).unwrap_err();
    assert!(error.contains("takes an integer"), "{error}");
    setopt(&mut ed, "toy-width", Value::Int(100)).unwrap();
    assert_eq!(query(&mut ed, "toy-width"), Ok(Value::Int(100)));
    // The runtime is told of each change.
    assert_eq!(
        ed.take_setting_changes(),
        vec![("toy-width".to_owned(), Value::Int(100))]
    );
    // Listed with the package and described.
    let toy = ed.packages().into_iter().find(|p| p.name == "toy").unwrap();
    assert_eq!(toy.settings, vec![("width".to_owned(), Value::Int(100))]);
    let page = ed.describe_setting_page("toy-width").unwrap();
    for part in [
        "toy-width is a setting of the Lisp package toy.",
        "Value: 100\nDefault: 80\n",
        "Set by: command\nDefined at pkg/toy.rkt:4\n",
        "How wide the toy is.",
    ] {
        assert!(page.text().contains(part), "{part:?} in {}", page.text());
    }
    // Another file cannot define the package's settings, nor a native package's.
    assert!(ed
        .define_lisp_setting(def("toy-height", "int", Value::Int(1), "pkg/other.rkt"))
        .is_err());
    assert!(ed
        .define_lisp_setting(def("helia-x", "int", Value::Int(1), "pkg/toy.rkt"))
        .is_err());
    // A default of the wrong type, and a type that is none.
    assert!(ed
        .define_lisp_setting(def("toy-h", "int", s("x"), "pkg/toy.rkt"))
        .is_err());
    assert!(ed
        .define_lisp_setting(def("toy-h", "float", Value::Int(1), "pkg/toy.rkt"))
        .is_err());
}

// spec: input/settings-hooks-modes#R59
#[test]
fn define_setting_takes_cons_and_refuses_program() {
    let mut ed = Editor::new();
    ed.define_lisp_package(manifest("toy", "pkg/toy.rkt", PackageKind::Lisp))
        .unwrap();
    let pair = Value::List(vec![s("a"), s("b")]);
    let now = ed
        .define_lisp_setting(def(
            "toy-pair",
            "(cons string (list-of string))",
            pair.clone(),
            "pkg/toy.rkt",
        ))
        .unwrap();
    assert_eq!(now, pair);
    // Only a native package's setting names programs (decision 0101).
    for kind in ["program", "(list-of program)", "(cons string program)"] {
        let error = ed
            .define_lisp_setting(def("toy-run", kind, Value::nil(), "pkg/toy.rkt"))
            .unwrap_err();
        assert_eq!(error.kind, "bad-input", "{kind}");
        assert!(
            error.message.contains("cannot name a program"),
            "{kind}: {}",
            error.message
        );
    }
    assert!(query(&mut ed, "toy-run").is_err());
}

// spec: input/settings-hooks-modes#R12, packages-system/packages#R23
#[test]
fn disabling_the_package_takes_its_settings_away_and_enabling_brings_them_back() {
    let mut ed = Editor::new();
    ed.define_lisp_package(manifest("toy", "pkg/toy.rkt", PackageKind::Lisp))
        .unwrap();
    ed.define_lisp_setting(def("toy-width", "int", Value::Int(80), "pkg/toy.rkt"))
        .unwrap();
    setopt(&mut ed, "toy-width", Value::Int(70)).unwrap();
    ed.package_disable("toy").unwrap();
    assert!(query(&mut ed, "toy-width").is_err());
    assert!(ed.describe_setting_page("toy-width").is_none());
    ed.package_enable("toy").unwrap();
    assert_eq!(query(&mut ed, "toy-width"), Ok(Value::Int(70)));
}

// spec: input/settings-hooks-modes#R10
#[test]
fn reload_init_forgets_the_settings_no_file_defines_again() {
    let mut ed = Editor::new();
    ed.define_lisp_setting(def("my-width", "int", Value::Int(80), "init.rkt"))
        .unwrap();
    ed.define_lisp_setting(def("my-other", "bool", Value::Bool(false), "init.rkt"))
        .unwrap();
    // A plain name is not the core's, nor another file's.
    assert!(ed
        .define_lisp_setting(def("fill-column", "int", Value::Int(1), "init.rkt"))
        .is_err());
    assert!(ed
        .define_lisp_setting(def("my-width", "int", Value::Int(1), "other.rkt"))
        .is_err());
    ed.run_command_with_args(
        "package-set",
        None,
        vec![s(""), s("my-width"), Value::Int(72)],
    );
    ed.forget_lisp();
    // The new init defines my-width again, and not my-other.
    ed.define_lisp_setting(def("my-width", "int", Value::Int(80), "init.rkt"))
        .unwrap();
    let forgotten = ed.init_settings_loaded();
    assert!(forgotten.contains(&"my-other".to_owned()), "{forgotten:?}");
    assert_eq!(query(&mut ed, "my-width"), Ok(Value::Int(72)));
    assert!(query(&mut ed, "my-other").is_err());
}

// spec: input/settings-hooks-modes#R2
#[test]
fn a_local_setting_has_a_value_per_buffer() {
    let mut ed = Editor::new();
    let mut d = def("my-indent", "int", Value::Int(2), "init.rkt");
    d.local = true;
    ed.define_lisp_setting(d).unwrap();
    let buffer = ed.current_buffer();
    ed.run_command_with_args("setq-local", None, vec![s("my-indent"), Value::Int(4)]);
    assert_eq!(query(&mut ed, "my-indent"), Ok(Value::Int(4)));
    assert_eq!(ed.setting_value("my-indent"), Some(Value::Int(2)));
    assert!(ed.setting_is_local("my-indent", buffer));
}

// spec: input/settings-hooks-modes#R8
#[test]
fn an_elisp_option_is_a_setting_of_its_package() {
    let mut ed = Editor::new();
    ed.define_lisp_package(manifest("s", "third_party/s.el", PackageKind::Elisp))
        .unwrap();
    ed.define_lisp_setting(def(
        "s-style",
        "(choice \"snake\" \"camel\")",
        s("snake"),
        "third_party/s.el",
    ))
    .unwrap();
    assert!(setopt(&mut ed, "s-style", s("kebab")).is_err());
    setopt(&mut ed, "s-style", s("camel")).unwrap();
    assert_eq!(
        ed.take_setting_changes(),
        vec![("s-style".to_owned(), s("camel"))]
    );
    let page = ed.describe_setting_page("s-style").unwrap();
    assert!(page
        .text()
        .starts_with("s-style is an option of the Elisp package s."));
}
