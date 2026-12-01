//! Minor modes (decision 0057): one primitive makes a mode's command with Emacs's argument,
//! `global-NAME`, a setting `setopt`, `setq-local` and describe-variable see, a hook
//! `NAME-hook` and an entry of `describe-mode`; the core's hand-written modes are on it with
//! their command names, keys and saved state unchanged.

use std::sync::Arc;

use edom_api::package::{Manifest, NativePackage};
use edom_api::{Ed, Mode};
use edom_core::package::LispHook;
use edom_core::{here, Editor, KeyOutcome, MemFs, SavedSession, Value, WireError};

fn run(ed: &mut Editor, command: &str, prefix_arg: Option<i64>) -> KeyOutcome {
    ed.run_command(command, prefix_arg)
}

fn run_args(ed: &mut Editor, command: &str, args: Vec<Value>) -> KeyOutcome {
    ed.run_command_with_args(command, None, args)
}

fn ok(outcome: KeyOutcome) {
    assert!(!matches!(outcome, KeyOutcome::Failed { .. }), "{outcome:?}");
}

fn listen(ed: &mut Editor, event: &str, handler: i64) {
    ed.lisp_add_hook(LispHook {
        handler,
        event: event.into(),
        function: format!("f{handler}"),
        package: None,
        buffer: None,
    })
    .unwrap();
}

// spec: input/settings-hooks-modes#R30, input/settings-hooks-modes#R31
#[test]
fn the_core_modes_keep_their_commands_keys_and_settings() {
    let ed = Editor::new();
    for name in [
        "auto-fill-mode",
        "visual-line-mode",
        "global-visual-line-mode",
        "visual-fill-column-mode",
        "global-visual-fill-column-mode",
        "display-line-numbers-mode",
        "global-display-line-numbers-mode",
        "which-key-mode",
        "blocker-mode",
    ] {
        assert!(ed.command(name).is_some(), "{name} is a command");
        assert!(ed.setting_spec(name).is_some(), "{name} is a setting");
        assert!(
            ed.event(&format!("{name}-hook")).is_some(),
            "{name}-hook is a hook"
        );
    }
    assert!(ed
        .where_is("blocker-mode")
        .iter()
        .any(|(layer, key)| layer == edom_core::WEB_EMACS_LAYER && key.to_string() == "C-c C-b m"));
    let names: Vec<&str> = ed.modes().iter().map(|m| m.name).collect();
    assert!(names.contains(&"auto-fill-mode"), "{names:?}");
    // Not a mode's command: its toggling means something else (it follows the theme).
    assert!(!names.contains(&"pdf-view-midnight-mode"));
}

// spec: input/settings-hooks-modes#R30, input/settings-hooks-modes#R31
#[test]
fn a_mode_command_toggles_and_takes_emacs_s_argument() {
    let mut ed = Editor::new();
    assert!(!ed.auto_fill(1));
    ok(run(&mut ed, "auto-fill-mode", None));
    assert!(ed.auto_fill(1));
    assert_eq!(
        ed.message(),
        Some("Auto-Fill mode enabled in current buffer")
    );
    ok(run(&mut ed, "auto-fill-mode", Some(4)));
    assert!(ed.auto_fill(1), "positive: on, not a toggle");
    ok(run(&mut ed, "auto-fill-mode", Some(0)));
    assert!(!ed.auto_fill(1));
    ok(run(&mut ed, "auto-fill-mode", Some(-1)));
    assert!(!ed.auto_fill(1));
    ok(run_args(&mut ed, "auto-fill-mode", vec![Value::Bool(true)]));
    assert!(ed.auto_fill(1));
    ok(run_args(&mut ed, "auto-fill-mode", vec![Value::Int(-1)]));
    assert!(!ed.auto_fill(1));
    // A global form, and a global mode.
    ok(run(&mut ed, "global-visual-line-mode", Some(1)));
    assert!(ed.global_visual_line_mode());
    assert_eq!(ed.message(), Some("Global Visual-Line mode enabled"));
    assert!(ed.visual_line_mode(1));
    let on = ed.which_key_settings().enabled;
    ok(run(&mut ed, "which-key-mode", None));
    assert_eq!(ed.which_key_settings().enabled, !on);
    ok(run(&mut ed, "which-key-mode", Some(1)));
    assert!(ed.which_key_settings().enabled);
}

// spec: input/settings-hooks-modes#R30, input/settings-hooks-modes#R31
#[test]
fn a_mode_is_a_setting_setopt_setq_local_and_describe_variable_see() {
    let mut ed = Editor::new();
    // A buffer's mode: the buffer's own value.
    assert_eq!(ed.setting_in("auto-fill-mode", 1), Some(Value::Bool(false)));
    ed.set_setting_local("auto-fill-mode", 1, Value::Bool(true))
        .unwrap();
    assert!(ed.auto_fill(1));
    assert_eq!(ed.setting_in("auto-fill-mode", 1), Some(Value::Bool(true)));
    // Set globally, a buffer's mode without a global form says how to set it.
    let refused = ed.set_setting("auto-fill-mode", Value::Bool(true));
    assert!(refused.unwrap_err().message.contains("setq-local"));
    // With one, its global form is set.
    ed.set_setting("display-line-numbers-mode", Value::Bool(true))
        .unwrap();
    assert!(ed.global_display_line_numbers_mode());
    ed.set_setting("global-display-line-numbers-mode", Value::Bool(false))
        .unwrap();
    assert!(!ed.global_display_line_numbers_mode());
    // A global mode.
    ed.set_setting("which-key-mode", Value::Bool(false))
        .unwrap();
    assert!(!ed.which_key_settings().enabled);
    assert_eq!(ed.setting_value("which-key-mode"), Some(Value::Bool(false)));
    // setopt (the native package-set with the core's package) and its record.
    ok(run_args(
        &mut ed,
        "package-set",
        vec![
            Value::Str(String::new()),
            Value::Str("which-key-mode".into()),
            Value::Bool(true),
        ],
    ));
    assert!(ed.which_key_settings().enabled);
    assert!(ed.setting_origin("", "which-key-mode").is_some());
    // describe-variable.
    let page = ed.describe_setting_page("auto-fill-mode").unwrap();
    assert!(
        page.text()
            .starts_with("auto-fill-mode is a setting of edom."),
        "{}",
        page.text()
    );
    assert!(
        page.text().contains("In this buffer: #t"),
        "{}",
        page.text()
    );
}

// spec: input/settings-hooks-modes#R32
#[test]
fn a_mode_runs_its_hook_and_describe_mode_lists_it() {
    let mut ed = Editor::new();
    listen(&mut ed, "auto-fill-mode-hook", 1);
    listen(&mut ed, "global-visual-line-mode-hook", 2);
    ok(run(&mut ed, "auto-fill-mode", Some(1)));
    ok(run(&mut ed, "global-visual-line-mode", Some(1)));
    let calls = ed.take_lisp_hooks();
    let fired: Vec<(&str, &[Value])> = calls
        .iter()
        .map(|c| (c.event.as_str(), c.args.as_slice()))
        .collect();
    assert!(
        fired.contains(&(
            "auto-fill-mode-hook",
            &[Value::Int(1), Value::Bool(true)][..]
        )),
        "{calls:?}"
    );
    assert!(
        fired
            .iter()
            .any(|(e, _)| *e == "global-visual-line-mode-hook"),
        "{calls:?}"
    );
    run(&mut ed, "describe-mode", None);
    let help = ed.help_text().unwrap();
    assert!(help.contains("Minor modes on here:"), "{help}");
    assert!(
        help.contains("auto-fill-mode (Fill): Toggle auto-fill-mode"),
        "{help}"
    );
    assert!(help.contains("visual-line-mode (Wrap)"), "{help}");
}

#[test]
fn the_modes_saved_state_comes_back_with_the_session() {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.add_file("/home/me/a.txt", "alpha\n");
    let mut ed = Editor::new();
    ed.set_file_system(fs.clone());
    let id = ed.open_file("/home/me/a.txt").unwrap();
    ok(run(&mut ed, "auto-fill-mode", Some(1)));
    ok(run(&mut ed, "visual-line-mode", Some(1)));
    ok(run(&mut ed, "display-line-numbers-mode", Some(1)));
    let text = ed.session().to_text();
    let mut back = Editor::new();
    back.set_file_system(fs);
    back.restore_session(&SavedSession::from_text(&text).unwrap());
    let id = back.find_buffer("a.txt").unwrap_or(id);
    assert!(back.auto_fill(id));
    assert!(back.visual_line_mode(id));
    assert!(back.display_line_numbers_mode(id));
}

/// A package's mode, kept by the core.
fn toy() -> NativePackage {
    NativePackage {
        manifest: || Manifest::new("toy", "1", "A package with a mode"),
        enable: |ed: &mut Ed| -> Result<(), WireError> {
            ed.define_mode(
                Mode::new("toy-mode", "Be a toy.", here!())
                    .lighter(" Toy")
                    .layer("toy-mode-map"),
            )
        },
        disable: None,
        on_set: None,
    }
}

// spec: input/settings-hooks-modes#R34
#[test]
fn a_mode_defined_in_rust_is_kept_by_the_core_and_goes_with_its_package() {
    let mut ed = Editor::new();
    edom_api::host::register(&mut ed, toy());
    assert_eq!(ed.mode_on("toy-mode", 1), Some(false));
    ok(run(&mut ed, "toy-mode", None));
    assert_eq!(ed.mode_on("toy-mode", 1), Some(true));
    assert!(ed.layer_is_active("toy-mode-map", 1));
    assert_eq!(ed.message(), Some("Toy mode enabled in current buffer"));
    let other = ed.create_buffer("other");
    assert_eq!(
        ed.mode_on("toy-mode", other),
        Some(false),
        "a buffer's mode"
    );
    ed.set_setting_local("toy-mode", other, Value::Bool(true))
        .unwrap();
    assert_eq!(ed.mode_on("toy-mode", other), Some(true));
    ok(run(&mut ed, "toy-mode", None));
    assert_eq!(ed.mode_on("toy-mode", 1), Some(false));
    assert!(!ed.layer_is_active("toy-mode-map", 1));

    ed.package_disable("toy").unwrap();
    assert!(ed.command("toy-mode").is_none());
    assert!(ed.setting_spec("toy-mode").is_none());
    assert!(ed.event("toy-mode-hook").is_none());
    assert_eq!(ed.mode_on("toy-mode", other), None);
    ed.package_enable("toy").unwrap();
    assert_eq!(
        ed.mode_on("toy-mode", other),
        Some(false),
        "its state went with it"
    );
}

// spec: input/settings-hooks-modes#R34
#[test]
fn a_mode_the_lisp_defines_is_kept_by_the_core_and_goes_at_reload() {
    let mut ed = Editor::new();
    let at = edom_core::SourceLoc {
        file: "init.rkt".into(),
        line: 3,
    };
    ed.define_lisp_mode(
        "shout-mode",
        "Shout.",
        true,
        Some(" Shout"),
        None,
        at.clone(),
        Some("init.rkt".into()),
        false,
        false,
    )
    .unwrap();
    assert!(ed
        .define_lisp_mode(
            "shout",
            "",
            false,
            None,
            None,
            at.clone(),
            None,
            false,
            false
        )
        .is_err());
    assert!(ed
        .define_lisp_mode(
            "auto-fill-mode",
            "",
            false,
            None,
            None,
            at.clone(),
            None,
            false,
            false
        )
        .is_err());
    ok(run(&mut ed, "shout-mode", None));
    assert_eq!(ed.mode_on("shout-mode", 1), Some(true));
    assert_eq!(ed.message(), Some("Shout mode enabled"));
    assert_eq!(ed.setting_value("shout-mode"), Some(Value::Bool(true)));
    ed.forget_lisp();
    assert!(ed.command("shout-mode").is_none());
    assert!(ed.setting_spec("shout-mode").is_none());
}
