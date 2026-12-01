//! Hooks from Lisp (protocol 11, decision 0056), end to end with the real Racket runtime: a
//! Lisp package's `add-hook` runs its function on the event with the event's arguments,
//! describe-variable lists it, it does not run while its package is disabled, `remove-hook`
//! stops it, and `reload-init` drops it before the file adds it again.

use std::time::Duration;

use edom_integration::{press_lisp, repo_root};
use edom_lisp_host::{HostConfig, Session};

fn config() -> HostConfig {
    let root = repo_root();
    let mut config = HostConfig::new(&root);
    config.invoke_budget = Duration::from_secs(30);
    config.packages = vec![root.join("tests/integration/fixtures/lisp-hooks.rkt")];
    // Guarded packages run only in the sandbox (spec/security/principals.md#R70).
    config.sandbox = Some(edom_integration::test_sandbox("hooks", &[]));
    // The package's keys are the owner's to bind (keymaps R90).
    config
        .init_files
        .push(root.join("tests/integration/fixtures/owner-keys.rkt"));
    config
}

fn session() -> Session {
    Session::with_lisp(&config(), edom_dist::editor()).expect(
        "the Lisp runtime starts (run inside `nix develop`, after `just build-lisp` and \
         `just fetch-elisp`)",
    )
}

/// The Lisp functions on `hook` (the packages that hear it are listed first).
fn lisp_functions(s: &Session, hook: &str) -> Vec<String> {
    s.editor
        .hook_functions(hook)
        .into_iter()
        .filter(|f| !f.starts_with("package "))
        .collect()
}

/// Kill a new buffer, and let the hook reach the runtime.
fn kill_a_buffer(s: &mut Session) {
    let id = s.editor.create_buffer("doomed");
    s.editor.remove_buffer(id).unwrap();
    s.pump();
}

/// What C-c h inserts: the count, after what the buffer holds.
fn count(s: &mut Session) -> String {
    let before = s.editor.text().chars().count();
    press_lisp(s, "C-c h");
    s.editor.text().chars().skip(before).collect()
}

const FILE: &str = "tests/integration/fixtures/lisp-hooks.rkt";

// spec: input/settings-hooks-modes#R20, input/settings-hooks-modes#R27
// spec: input/settings-hooks-modes#R28, lisp/runtime#R52
#[test]
fn a_lisp_hook_runs_on_its_event_until_disabled_removed_or_reloaded() {
    let mut s = session();
    assert_eq!(
        lisp_functions(&s, "kill-buffer-hook"),
        vec![format!("note-killed ({FILE})")]
    );
    let help = s.editor.describe_hook_page("kill-buffer-hook").unwrap();
    assert!(help.text().contains("note-killed"), "{}", help.text());

    kill_a_buffer(&mut s);
    assert_eq!(count(&mut s), "1");

    // Not while its package is disabled.
    s.editor.package_disable("toy-hooks").unwrap();
    kill_a_buffer(&mut s);
    s.editor.package_enable("toy-hooks").unwrap();
    assert_eq!(count(&mut s), "1");

    // reload-init drops the old runtime's hooks; the file adds its own again, once.
    let again = config();
    s.set_reconfigure(Box::new(move |_| Ok(again.clone())));
    s.reload_init().unwrap();
    assert_eq!(
        lisp_functions(&s, "kill-buffer-hook"),
        vec![format!("note-killed ({FILE})")]
    );
    kill_a_buffer(&mut s);
    assert_eq!(count(&mut s), "1", "a new runtime counts from 0");

    // remove-hook.
    press_lisp(&mut s, "C-c H");
    assert!(lisp_functions(&s, "kill-buffer-hook").is_empty());
    kill_a_buffer(&mut s);
    assert_eq!(count(&mut s), "1");
}

// spec: input/settings-hooks-modes#R32
#[test]
fn a_lisp_minor_mode_has_its_command_setting_and_hook_and_its_body_runs() {
    let mut s = session();
    assert!(s.editor.command("toy-shout-mode").is_some());
    assert_eq!(s.editor.mode_on("toy-shout-mode", 1), Some(false));
    assert!(
        lisp_functions(&s, "toy-shout-mode-hook").is_empty(),
        "the body runs in the mode's command (decision 0123), not from its hook"
    );
    s.run_command("toy-shout-mode", None);
    assert_eq!(s.editor.mode_on("toy-shout-mode", 1), Some(true));
    assert_eq!(
        s.editor.setting_in("toy-shout-mode", 1),
        Some(edom_core::Value::Bool(true))
    );
    s.run_command("toy-shout-mode", Some(0));
    assert_eq!(s.editor.mode_on("toy-shout-mode", 1), Some(false));
    press_lisp(&mut s, "C-c t");
    assert_eq!(s.editor.text(), "(on off)");
    let help = s.editor.describe_setting_page("toy-shout-mode").unwrap();
    assert!(
        help.text().contains("Shout what is typed."),
        "{}",
        help.text()
    );
}
