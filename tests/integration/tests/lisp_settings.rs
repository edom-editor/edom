//! Settings the Lisp defines (protocol 10, decision 0055), end to end with the real Racket
//! runtime: a Lisp package's `define-setting` is typed, set by `setopt`, read by its command
//! at once, described in `*Help*`, taken away while the package is disabled and defined
//! again after `reload-init`; an Elisp library's options are its package's settings.

use std::time::Duration;

use edom_core::{KeyOutcome, Value};
use edom_integration::{press_lisp, repo_root};
use edom_lisp_host::{HostConfig, Session};

fn config() -> HostConfig {
    let root = repo_root();
    let mut config = HostConfig::new(&root);
    config.invoke_budget = Duration::from_secs(30);
    config.packages = vec![
        root.join("tests/integration/fixtures/lisp-package.rkt"),
        root.join("tests/integration/fixtures/toy-options.el"),
    ];
    // Guarded packages run only in the sandbox (spec/security/principals.md#R70).
    config.sandbox = Some(edom_integration::test_sandbox("settings", &[]));
    // The package's keys are the owner's to bind (keymaps R90).
    config
        .init_files
        .push(root.join("tests/integration/fixtures/owner-keys.rkt"));
    config
}

fn session() -> Session {
    Session::with_lisp(
        &config(),
        edom_dist::editor_with(vec![edom_tally::package()]),
    )
    .expect(
        "the Lisp runtime starts (run inside `nix develop`, after `just build-lisp` and \
         `just fetch-elisp`)",
    )
}

fn setopt(s: &mut Session, package: &str, key: &str, value: Value) -> KeyOutcome {
    s.editor.run_command_with_args(
        "package-set",
        None,
        vec![Value::Str(package.into()), Value::Str(key.into()), value],
    )
}

// spec: input/settings-hooks-modes#R11
#[test]
fn a_lisp_package_setting_is_typed_read_at_once_described_and_kept_with_its_package() {
    let mut s = session();
    press_lisp(&mut s, "C-c z");
    assert_eq!(s.editor.text(), "hi");

    // Set by setopt, checked against its type, and read by the command at once.
    assert!(matches!(
        setopt(&mut s, "toy-lisp", "greeting", Value::Int(3)),
        KeyOutcome::Failed { .. }
    ));
    assert!(matches!(
        setopt(&mut s, "toy-lisp", "greeting", Value::Str(" yo".into())),
        KeyOutcome::Ran { .. }
    ));
    press_lisp(&mut s, "C-c z");
    assert_eq!(s.editor.text(), "hi yo");

    // describe-variable, in *Help*.
    s.editor.run_command_with_args(
        "describe-variable",
        None,
        vec![Value::Str("toy-lisp-greeting".into())],
    );
    let help = s.editor.help_text().unwrap();
    for part in [
        "toy-lisp-greeting is a setting of the Lisp package toy-lisp.",
        "Type: string (a string)\nValue: \" yo\"\nDefault: \"hi\"\n",
        "Defined at tests/integration/fixtures/lisp-package.rkt:11",
        "What toy-lisp-hello inserts.",
    ] {
        assert!(help.contains(part), "{part:?} in {help}");
    }

    // Disabled, the package's setting is gone; enabled, it is back with its value.
    s.editor.package_disable("toy-lisp").unwrap();
    assert!(s
        .editor
        .describe_setting_page("toy-lisp-greeting")
        .is_none());
    s.editor.package_enable("toy-lisp").unwrap();
    assert_eq!(
        s.editor.setting::<String>("toy-lisp-greeting").as_deref(),
        Some(" yo")
    );

    // reload-init: the new runtime defines it again; the value set by command stays.
    let again = config();
    s.set_reconfigure(Box::new(move |_| Ok(again.clone())));
    s.reload_init().unwrap();
    assert_eq!(
        s.editor.setting::<String>("toy-lisp-greeting").as_deref(),
        Some(" yo")
    );
    press_lisp(&mut s, "C-c z");
    assert_eq!(s.editor.text(), "hi yo yo");
}

// spec: input/settings-hooks-modes#R11
#[test]
fn an_elisp_librarys_options_are_its_packages_settings_and_its_variables_follow() {
    let mut s = session();
    let loud = s
        .editor
        .package_setting_spec("toy-options", "toy-options-loud")
        .expect("the option is a setting");
    assert_eq!(loud.kind.type_name(), "bool");
    assert_eq!(loud.doc, "Whether `toy-options-insert' shouts.");
    let word = s
        .editor
        .package_setting_spec("toy-options", "toy-options-word")
        .expect("listed");
    assert_eq!(word.kind.type_name(), "(choice quiet hush)");
    assert_eq!(
        s.editor.setting::<String>("toy-options-word").as_deref(),
        Some("quiet")
    );
    press_command(&mut s, "toy-options-insert");
    assert_eq!(s.editor.text(), "quiet");

    // setopt sets them, typed; the library sees the values.
    assert!(matches!(
        setopt(
            &mut s,
            "toy-options",
            "toy-options-word",
            Value::Str("loud".into())
        ),
        KeyOutcome::Failed { .. }
    ));
    setopt(
        &mut s,
        "toy-options",
        "toy-options-word",
        Value::Str("hush".into()),
    );
    press_command(&mut s, "toy-options-insert");
    assert_eq!(s.editor.text(), "quiethush");
    setopt(&mut s, "toy-options", "toy-options-loud", Value::Bool(true));
    press_command(&mut s, "toy-options-insert");
    assert_eq!(s.editor.text(), "quiethushLOUD");

    let help = s.editor.describe_setting_page("toy-options-loud").unwrap();
    assert!(
        help.text()
            .starts_with("toy-options-loud is an option of the Elisp package toy-options."),
        "{}",
        help.text()
    );
    assert!(
        help.text()
            .contains("Defined at tests/integration/fixtures/toy-options.el:7"),
        "{}",
        help.text()
    );
}

/// Run `command` as M-x would, and let the runtime serve it.
fn press_command(s: &mut Session, command: &str) {
    let outcome = s.run_command(command, None);
    assert!(
        matches!(outcome, edom_lisp_host::SessionOutcome::Lisp { .. }),
        "{outcome:?}"
    );
}
