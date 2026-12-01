//! The core's settings in the registry (decision 0053): typed, set by `setopt` (the native
//! `package-set` with the package `""`) and by the `set-*` aliases, recorded with where they
//! were set from, and reset by `reload-init` when the init files no longer set them.

use edom_core::package::{SettingKind, SettingScope, SettingSpec};
use edom_core::{Editor, KeyOutcome, KeyRepeat, RowLimit, SettingOrigin, Value};

fn s(text: &str) -> Value {
    Value::Str(text.to_owned())
}

fn run(ed: &mut Editor, command: &str, args: Vec<Value>) {
    let outcome = ed.run_command_with_args(command, None, args);
    assert!(
        matches!(outcome, KeyOutcome::Ran { .. }),
        "{command}: {outcome:?}"
    );
}

fn fails(ed: &mut Editor, command: &str, args: Vec<Value>) -> String {
    match ed.run_command_with_args(command, None, args) {
        KeyOutcome::Failed { error, .. } => error.message,
        other => panic!("{command} should fail: {other:?}"),
    }
}

/// `(setopt NAME VALUE)` from an init file at `at`, as the Lisp host runs it.
fn setopt_from_init(ed: &mut Editor, name: &str, value: Value, at: &str) {
    ed.while_loading_init(|ed| run(ed, "package-set", vec![s(""), s(name), value, s(at)]));
}

#[test]
fn the_core_values_are_settings_with_types_defaults_and_docs() {
    let ed = Editor::new();
    let names: Vec<&str> = ed.settings().iter().map(|i| i.spec.name).collect();
    for name in [
        "auto-themes",
        "candidate-rows",
        "clipboard-yanks-only",
        "comment-syntax",
        "default-input-method",
        "display-line-numbers-current-absolute",
        "display-line-numbers-type",
        "display-line-numbers-width-start",
        "fill-column",
        "font",
        "font-size",
        "font-weight",
        "history",
        "history-keep-searches",
        "key-repeat",
        "line-spacing",
        "popup-rows",
        "search-engine",
        "theme",
        "theme-cycle",
        "visual-fill-column-width",
    ] {
        assert!(names.contains(&name), "{name} is a setting: {names:?}");
    }
    for info in ed.settings() {
        assert!(
            !info.spec.doc.is_empty(),
            "{} has a docstring",
            info.spec.name
        );
        assert_eq!(info.origin, None, "{} not set yet", info.spec.name);
        assert_eq!(
            info.spec.check(&info.spec.default).as_ref(),
            Ok(&info.spec.default),
            "{}'s default has its type",
            info.spec.name
        );
    }
    let fill = ed.setting_spec("fill-column").unwrap();
    assert_eq!(fill.scope, SettingScope::Buffer);
    assert_eq!(ed.setting_value("fill-column"), Some(Value::Int(70)));
    assert_eq!(ed.setting_value("candidate-rows"), Some(s("40%")));
    assert_eq!(
        ed.setting_spec("candidate-rows").unwrap().kind.type_name(),
        "size"
    );
    assert_eq!(
        ed.setting_spec("theme-cycle").unwrap().kind.type_name(),
        "(list-of string)"
    );
    assert_eq!(ed.setting_value("nothing"), None);
}

// spec: input/settings-hooks-modes#R1, packages-system/packages#R11
#[test]
fn values_are_checked_against_their_types_with_errors_naming_them() {
    let mut ed = Editor::new();
    let error = ed.set_setting("font-size", s("big")).unwrap_err();
    assert_eq!(error.message, "font-size takes a number, not \"big\"");
    let error = ed.set_setting("candidate-rows", s("150%")).unwrap_err();
    assert_eq!(
        error.message,
        "candidate-rows takes a number of rows or a percentage (\"40%\"), not \"150%\""
    );
    let error = ed
        .set_setting("theme-cycle", Value::List(vec![s("paper"), Value::Int(3)]))
        .unwrap_err();
    assert_eq!(
        error.message,
        "theme-cycle takes a list of strings, not (\"paper\" 3)"
    );
    let error = ed.set_setting("history", s("maybe")).unwrap_err();
    assert_eq!(error.message, "history takes #t or #f, not \"maybe\"");
    let error = ed.set_setting("nothing", Value::Int(1)).unwrap_err();
    assert!(error.message.starts_with("no setting nothing"), "{error:?}");
    // Of the type, but not a value the setting takes: its own check refuses it and the
    // value stays.
    let error = ed.set_setting("theme", s("nope")).unwrap_err();
    assert!(error.message.contains("No theme named nope"), "{error:?}");
    assert_eq!(ed.setting_value("theme"), Some(s("auto")));
    assert!(ed.set_setting("key-repeat", Value::Bool(true)).is_err());
    assert_eq!(ed.key_repeat(), None);
    assert!(ed.set_setting("fill-column", Value::Int(0)).is_err());
    assert_eq!(ed.setting_value("fill-column"), Some(Value::Int(70)));
    // Written as Lisp would: numbers as strings, a size as a number, #t for t.
    ed.set_setting("font-size", s("13.5")).unwrap();
    assert_eq!(ed.font().points, 13.5);
    ed.set_setting("popup-rows", s("12")).unwrap();
    assert_eq!(ed.popup_rows(), RowLimit::Rows(12));
    ed.set_setting("display-line-numbers-type", Value::Bool(true))
        .unwrap();
    assert_eq!(ed.setting_value("display-line-numbers-type"), Some(s("t")));
    ed.set_setting("font-weight", s("bold")).unwrap();
    assert_eq!(ed.font().weight, 700);
}

// spec: input/settings-hooks-modes#R1, packages-system/packages#R11
#[test]
fn the_kinds_check_and_name_themselves() {
    let size = SettingSpec::new("rows", SettingKind::Size, Value::Int(10), "Rows.");
    assert_eq!(size.check(&s(" 40% ")), Ok(s("40%")));
    assert_eq!(size.check(&s("7")), Ok(Value::Int(7)));
    assert!(size.check(&Value::Int(0)).is_err());
    assert!(size.check(&s("0%")).is_err());
    let either = SettingKind::Or(&[SettingKind::Int, SettingKind::Bool]);
    assert_eq!(either.check_value(&s("yes")), Some(Value::Bool(true)));
    assert_eq!(either.check_value(&Value::Int(0)), Some(Value::Int(0)));
    assert_eq!(either.name(), "an integer or #t or #f");
    let list = SettingKind::ListOf(&SettingKind::Int);
    assert_eq!(
        list.check_value(&Value::List(vec![s("1"), Value::Int(2)])),
        Some(Value::List(vec![Value::Int(1), Value::Int(2)]))
    );
    assert_eq!(list.type_name(), "(list-of int)");
    // A pair, as the Lisp sends `(mode "prog" "arg")` and `(mode . "prog")`: its programs
    // are what its `program` names, not the arguments after it.
    static COMMAND: SettingKind = SettingKind::Cons(
        &SettingKind::Program,
        &SettingKind::ListOf(&SettingKind::Str),
    );
    let pair = SettingKind::Cons(&SettingKind::Str, &COMMAND);
    let line = Value::List(vec![s("go-mode"), s(" gopls "), s("serve")]);
    assert_eq!(
        pair.check_value(&line),
        Some(Value::List(vec![s("go-mode"), s("gopls"), s("serve")]))
    );
    assert_eq!(pair.programs(&line), ["gopls"]);
    let dotted = SettingKind::Cons(&SettingKind::Str, &SettingKind::Program);
    let two = Value::List(vec![s("rust-mode"), s("rust-analyzer")]);
    assert_eq!(dotted.check_value(&two), Some(two.clone()));
    assert_eq!(dotted.programs(&two), ["rust-analyzer"]);
    assert!(pair.check_value(&Value::List(vec![s("go-mode")])).is_none());
    assert!(pair.check_value(&Value::nil()).is_none());
    assert!(pair.names_programs() && !list.names_programs());
    assert_eq!(
        pair.type_name(),
        "(cons string (cons program (list-of string)))"
    );
    // Nil puts the default back whatever the kind.
    assert_eq!(size.check(&Value::nil()), Ok(Value::nil()));
}

// spec: input/settings-hooks-modes#R4
#[test]
fn setopt_sets_core_settings_and_records_the_place() {
    let mut ed = Editor::new();
    setopt_from_init(&mut ed, "font", s("JuliaMono"), "init.rkt:11");
    assert_eq!(ed.font().family.as_deref(), Some("JuliaMono"));
    assert_eq!(
        ed.setting_origin("", "font"),
        Some(SettingOrigin::Init(Some("init.rkt:11".into())))
    );
    // Interactively, the origin is the command.
    run(
        &mut ed,
        "package-set",
        vec![s(""), s("fill-column"), Value::Int(72)],
    );
    assert_eq!(ed.fill_column(ed.current_buffer()), 72);
    assert_eq!(
        ed.setting_origin("", "fill-column"),
        Some(SettingOrigin::Command)
    );
    // A wrong value is refused, naming the type.
    let error = fails(
        &mut ed,
        "package-set",
        vec![s(""), s("font-size"), s("big")],
    );
    assert_eq!(error, "font-size takes a number, not \"big\"");
    // Nil puts the default back and forgets the origin.
    run(&mut ed, "package-set", vec![s(""), s("font"), Value::nil()]);
    assert_eq!(ed.font().family, None);
    assert_eq!(ed.setting_origin("", "font"), None);
}

// spec: input/settings-hooks-modes#R7, packages-system/packages#R12
#[test]
fn setopt_sets_a_package_setting_before_the_package_is_there() {
    let mut ed = Editor::new();
    // The empty package is the core, which has no `author`.
    let error = fails(&mut ed, "package-set", vec![s(""), s("author"), s("me")]);
    assert!(error.starts_with("no setting author"), "{error}");
    ed.while_loading_init(|ed| {
        run(
            ed,
            "package-set",
            vec![s("helia"), s("author"), s("me"), s("init.rkt:36")],
        )
    });
    assert_eq!(ed.package_setting("helia", "author"), Some(s("me")));
    assert_eq!(
        ed.setting_origin("helia", "author"),
        Some(SettingOrigin::Init(Some("init.rkt:36".into())))
    );
}

// spec: input/settings-hooks-modes#R7
#[test]
fn the_set_commands_are_aliases_of_the_settings() {
    let mut ed = Editor::new();
    run(&mut ed, "set-font", vec![s("JuliaMono"), Value::Int(16)]);
    assert_eq!(ed.setting_value("font"), Some(s("JuliaMono")));
    assert_eq!(ed.setting_value("font-size"), Some(Value::Int(16)));
    assert_eq!(ed.font().points, 16.0);
    run(&mut ed, "set-line-spacing", vec![Value::Int(3)]);
    assert_eq!(ed.setting_value("line-spacing"), Some(Value::Int(3)));
    run(&mut ed, "set-candidate-rows", vec![s("30%")]);
    assert_eq!(ed.setting_value("candidate-rows"), Some(s("30%")));
    assert_eq!(ed.candidate_rows(), RowLimit::Percent(30));
    run(
        &mut ed,
        "set-key-repeat",
        vec![Value::Int(180), Value::Int(20)],
    );
    assert_eq!(
        ed.setting_value("key-repeat"),
        Some(Value::List(vec![Value::Int(180), Value::Int(20)]))
    );
    assert_eq!(ed.key_repeat(), Some(KeyRepeat::from_millis(180, 20)));
    run(&mut ed, "set-key-repeat", vec![s("off")]);
    assert_eq!(ed.key_repeat(), None);
    run(
        &mut ed,
        "set-search-engine",
        vec![s("https://www.startpage.com/search?q=%s")],
    );
    assert_eq!(
        ed.setting_value("search-engine"),
        Some(s("https://www.startpage.com/search?q=%s"))
    );
    run(&mut ed, "set-theme-cycle", vec![s("paper"), s("ember")]);
    assert_eq!(
        ed.setting_value("theme-cycle"),
        Some(Value::List(vec![s("paper"), s("ember")]))
    );
    run(&mut ed, "load-theme", vec![s("ember")]);
    assert_eq!(ed.setting_value("theme"), Some(s("ember")));
    assert_eq!(ed.theme().name, "ember");
    run(&mut ed, "set-history", vec![s("no")]);
    assert_eq!(ed.setting_value("history"), Some(Value::Bool(false)));
    run(&mut ed, "set-clipboard-yanks-only", vec![s("yes")]);
    assert_eq!(
        ed.setting_value("clipboard-yanks-only"),
        Some(Value::Bool(true))
    );
    run(&mut ed, "set-default-input-method", vec![s("TeX")]);
    assert_eq!(ed.setting_value("default-input-method"), Some(s("TeX")));
    run(
        &mut ed,
        "set-display-line-numbers-type",
        vec![s("relative")],
    );
    assert_eq!(
        ed.setting_value("display-line-numbers-type"),
        Some(s("relative"))
    );
    for (name, origin) in [
        ("font", SettingOrigin::Command),
        ("theme", SettingOrigin::Command),
    ] {
        assert_eq!(ed.setting_origin("", name), Some(origin), "{name}");
    }
    // And the Rust setters are the settings too.
    ed.set_fill_column(ed.current_buffer(), Some(60));
    assert!(ed.setting_is_local("fill-column", ed.current_buffer()));
    assert_eq!(ed.setting_value("fill-column"), Some(Value::Int(70)));
}

// spec: input/settings-hooks-modes#R2
#[test]
fn a_buffer_has_its_own_value_of_a_buffer_setting() {
    let mut ed = Editor::new();
    let here = ed.current_buffer();
    run(
        &mut ed,
        "setq-local",
        vec![s("fill-column"), Value::Int(72)],
    );
    assert_eq!(ed.fill_column(here), 72);
    assert_eq!(ed.setting_value("fill-column"), Some(Value::Int(70)));
    // The global value is the default of buffers without their own.
    ed.set_setting("fill-column", Value::Int(80)).unwrap();
    assert_eq!(ed.fill_column(here), 72);
    let other = ed.create_buffer("other");
    assert_eq!(ed.fill_column(other), 80);
    // Nil takes the global value again.
    run(&mut ed, "setq-local", vec![s("fill-column"), Value::nil()]);
    assert_eq!(ed.fill_column(here), 80);
    // A global setting has no buffer values.
    let error = fails(&mut ed, "setq-local", vec![s("font"), s("Menlo")]);
    assert_eq!(
        error,
        "font has one value for all buffers: set it with setopt"
    );
}

// spec: input/settings-hooks-modes#R10
#[test]
fn reload_init_resets_what_the_init_files_no_longer_set() {
    let mut ed = Editor::new();
    setopt_from_init(&mut ed, "font", s("JuliaMono"), "init.rkt:11");
    setopt_from_init(&mut ed, "fill-column", Value::Int(72), "init.rkt:12");
    setopt_from_init(&mut ed, "theme", s("ember"), "init.rkt:13");
    ed.while_loading_init(|ed| {
        run(
            ed,
            "package-set",
            vec![s("helia"), s("author"), s("me"), s("init.rkt:36")],
        )
    });
    // Set by the owner since: kept whatever the init files say.
    run(&mut ed, "set-candidate-rows", vec![Value::Int(15)]);
    run(&mut ed, "package-set", vec![s(""), s("theme"), s("paper")]);

    // reload-init: the old init files are forgotten, the new ones set the font and the
    // fill column again, no longer the package's setting.
    ed.forget_lisp();
    setopt_from_init(&mut ed, "font", s("JuliaMono"), "init.rkt:11");
    assert_eq!(ed.font().family.as_deref(), Some("JuliaMono"), "no flicker");
    assert_eq!(ed.fill_column(ed.current_buffer()), 72, "kept until loaded");
    let reset = ed.init_settings_loaded();
    assert_eq!(
        reset,
        vec!["fill-column".to_owned(), "helia-author".to_owned()]
    );
    assert_eq!(ed.font().family.as_deref(), Some("JuliaMono"));
    assert_eq!(ed.fill_column(ed.current_buffer()), 70);
    assert_eq!(ed.setting_origin("", "fill-column"), None);
    assert_eq!(ed.setting_origin("helia", "author"), None);
    assert_eq!(ed.candidate_rows(), RowLimit::Rows(15));
    assert_eq!(ed.setting_value("theme"), Some(s("paper")));
    // Nothing left to reset.
    assert!(ed.init_settings_loaded().is_empty());
}

// spec: input/settings-hooks-modes#R9
#[test]
fn describe_variable_says_a_core_setting() {
    let mut ed = Editor::new();
    setopt_from_init(&mut ed, "fill-column", Value::Int(72), "init.rkt:12");
    ed.set_setting_local("fill-column", ed.current_buffer(), Value::Int(60))
        .unwrap();
    run(&mut ed, "describe-variable", vec![s("fill-column")]);
    // In *Help* (decision 0055).
    let text = ed.help_text().unwrap();
    for part in [
        "fill-column is a setting of edom.\n",
        "Type: int (an integer)\n",
        "Value: 72\nDefault: 70\nIn this buffer: 60\n",
        "Set by: init.rkt:12\nDefined by edom\n",
        "The column lines are filled at",
        "Set it with (setopt fill-column ...).\nlist-settings lists every setting.",
    ] {
        assert!(text.contains(part), "{part:?} in {text}");
    }
    run(
        &mut ed,
        "describe-package-setting",
        vec![s(""), s("theme-cycle")],
    );
    let text = ed.help_text().unwrap();
    assert!(
        text.starts_with("theme-cycle is a setting of edom.\n\nType: (list-of string)"),
        "{text}"
    );
}
