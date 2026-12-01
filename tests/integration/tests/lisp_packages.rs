//! Lisp packages in the registry (protocol 9, decision 0050), end to end with the real
//! Racket runtime: a `#lang control` file and an Elisp library given with `--package`
//! declare themselves, are listed beside the native packages, and are disabled and enabled
//! the same way; disabling takes their commands and keys away, and `reload-init` keeps the
//! owner's choice.

use std::time::Duration;

use edom_integration::{press, press_lisp, repo_root};
use edom_lisp_host::{HostConfig, Session, SessionOutcome};

fn config() -> HostConfig {
    let root = repo_root();
    let mut config = HostConfig::new(&root);
    // A fixture keeps `C-c` a prefix (`C-c u`), so `C-c z` is one key once the package
    // that binds it is disabled. Not the examples: they load s.el as the owner, and the
    // guarded s.el below may not redefine the owner's functions (SEC-0084).
    config.init_files = vec![
        root.join(edom_lisp_host::DEFAULT_INIT),
        root.join("tests/integration/fixtures/c-c-prefix.rkt"),
    ];
    config.invoke_budget = Duration::from_secs(30);
    config.packages = vec![
        root.join("tests/integration/fixtures/lisp-package.rkt"),
        root.join("third_party/s/s.el"),
    ];
    // Guarded packages run only in the sandbox (spec/security/principals.md#R70).
    config.sandbox = Some(edom_integration::test_sandbox("packages", &[]));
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

fn info(session: &Session, name: &str) -> Option<edom_core::PackageInfo> {
    session
        .editor
        .packages()
        .into_iter()
        .find(|p| p.name == name)
}

// spec: packages-system/packages#R26
#[test]
fn lisp_and_elisp_packages_are_listed_beside_the_native_ones() {
    let s = session();
    let toy = info(&s, "toy-lisp").expect("toy-lisp is listed");
    assert_eq!(toy.kind.as_str(), "lisp");
    assert_eq!(toy.version, "0.3");
    assert_eq!(toy.summary, "A Lisp package for the integration tests");
    assert_eq!(toy.depends, ["tally"]);
    assert_eq!(
        toy.source.as_deref(),
        Some("tests/integration/fixtures/lisp-package.rkt")
    );
    assert!(toy.enabled);
    assert_eq!(toy.commands, ["toy-lisp-hello"]);
    let s_el = info(&s, "s").expect("s.el is listed");
    assert_eq!(s_el.kind.as_str(), "elisp");
    assert_eq!(s_el.version, "1.13.0");
    assert_eq!(
        s_el.summary,
        "The long lost Emacs string manipulation library."
    );
    assert!(s_el.enabled);
    let text = s.editor.packages_text();
    assert!(text.contains("toy-lisp"), "{text}");
    assert!(text.contains("elisp"), "{text}");
}

// spec: packages-system/packages#R23
#[test]
fn disabling_a_lisp_package_takes_its_commands_and_keys_and_enabling_brings_them_back() {
    let mut s = session();
    press_lisp(&mut s, "C-c z");
    assert_eq!(s.editor.text(), "hi");

    // The command with an argument is what Lisp's (package-disable 'toy-lisp) runs.
    let outcome = s.editor.run_command_with_args(
        "package-disable",
        None,
        vec![edom_core::Value::Str("toy-lisp".into())],
    );
    assert!(
        !matches!(outcome, edom_core::KeyOutcome::Failed { .. }),
        "{outcome:?}"
    );
    assert!(!info(&s, "toy-lisp").unwrap().enabled);
    assert!(s.editor.command("toy-lisp-hello").is_none());
    assert!(!matches!(
        press(&mut s, "C-c z"),
        SessionOutcome::Lisp { .. }
    ));
    assert_eq!(s.editor.text(), "hi");
    // tally is needed by it only while it is enabled.
    s.editor.package_enable("toy-lisp").unwrap();
    let error = s.editor.package_disable("tally").unwrap_err();
    assert!(
        error.message.contains("tally is needed by toy-lisp"),
        "{error}"
    );
    press_lisp(&mut s, "C-c z");
    assert_eq!(s.editor.text(), "hihi");
}

// spec: packages-system/packages#R25
#[test]
fn a_lisp_package_the_owner_disabled_stays_disabled_after_reload_init() {
    let mut s = session();
    s.editor.package_disable("toy-lisp").unwrap();
    let again = config();
    s.set_reconfigure(Box::new(move |_| Ok(again.clone())));
    s.reload_init().unwrap();
    let toy = info(&s, "toy-lisp").expect("declared again by the new runtime");
    assert!(!toy.enabled);
    assert!(s.editor.command("toy-lisp-hello").is_none());
    s.editor.package_enable("toy-lisp").unwrap();
    press_lisp(&mut s, "C-c z");
    assert_eq!(s.editor.text(), "hi");
}

// spec: packages-system/packages#R22
#[test]
fn a_lisp_package_needing_a_disabled_one_is_registered_disabled() {
    let mut ed = edom_dist::editor_with(vec![edom_tally::package()]);
    ed.package_disable("tally").unwrap();
    let mut session = edom_lisp_host::Session::start_lisp(&config())
        .unwrap()
        .finish(ed)
        .unwrap();
    // The package is in the sandbox (principals R70), taken in at the first key or now.
    session.settle_sandbox();
    let toy = info(&session, "toy-lisp").unwrap();
    assert!(!toy.enabled);
    assert_eq!(toy.error.as_deref(), Some("needs tally"));
    assert!(session.editor.command("toy-lisp-hello").is_none());
}
