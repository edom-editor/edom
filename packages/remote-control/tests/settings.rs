//! The package's settings as the owner sets them: `()` is the empty list, not unset, and
//! the mode is on only while the server listens or waits for its directory.

use edom_core::Value;
use edom_remote_control::{METHODS, PACKAGE};

fn strs(items: &[&str]) -> Value {
    Value::List(items.iter().map(|s| Value::Str((*s).to_owned())).collect())
}

// spec: packages/remote-control#R12
#[test]
fn the_empty_list_closes_every_method_and_grants_nothing() {
    let mut ed = edom_dist::editor();
    ed.package_enable(PACKAGE).unwrap();
    assert_eq!(ed.remote_control_methods().len(), METHODS.len());
    // The owner's `(setopt remote-control-methods '())`: no scoped method is left.
    ed.package_set(PACKAGE, "methods", Value::nil()).unwrap();
    assert!(ed.remote_control_methods().is_empty());
    assert_eq!(ed.package_setting(PACKAGE, "methods"), Some(Value::nil()));
    // Kept across disabling and enabling the package.
    ed.package_disable(PACKAGE).unwrap();
    ed.package_enable(PACKAGE).unwrap();
    assert!(ed.remote_control_methods().is_empty());
    // The default back is the default's value, not `()`.
    ed.package_set(PACKAGE, "methods", strs(&METHODS)).unwrap();
    assert_eq!(ed.remote_control_methods().len(), METHODS.len());
    // `()` for the grants grants nothing.
    ed.package_set(PACKAGE, "grants", strs(&["processes"]))
        .unwrap();
    assert!(!ed.remote_control_capabilities().is_empty());
    ed.package_set(PACKAGE, "grants", Value::nil()).unwrap();
    assert!(ed.remote_control_capabilities().is_empty());
}

// spec: packages/remote-control#R12, packages/api#R26
#[test]
fn reload_init_puts_a_list_settings_default_back() {
    let mut ed = edom_dist::editor();
    ed.package_enable(PACKAGE).unwrap();
    ed.while_loading_init(|ed| ed.package_set(PACKAGE, "methods", strs(&["open"])))
        .unwrap();
    assert_eq!(ed.remote_control_methods(), ["open"]);
    // The next init files do not set it: it has its default again, not `()`.
    ed.forget_lisp();
    let reset = ed.init_settings_loaded();
    assert!(
        reset.contains(&"remote-control-methods".to_owned()),
        "{reset:?}"
    );
    assert_eq!(ed.remote_control_methods().len(), METHODS.len());
}

// spec: packages/remote-control#R15
#[test]
fn a_failed_start_leaves_the_mode_off() {
    use std::os::unix::fs::PermissionsExt;
    let open = std::env::temp_dir().join(format!("edom-rc-open-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&open);
    std::fs::create_dir_all(&open).unwrap();
    std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut ed = edom_dist::editor();
    ed.package_enable(PACKAGE).unwrap();
    // No directory yet: on, waiting for one, and no failure.
    ed.set_setting("remote-control-mode", Value::Bool(true))
        .unwrap();
    assert!(ed.remote_control_on());
    assert!(ed.remote_control_socket().is_none());
    // The front end gives a directory others may enter: refused, and the mode is off.
    ed.set_remote_control_dir(Some(open.clone()));
    assert!(!ed.remote_control_on());
    assert!(ed.remote_control_socket().is_none());
    // Turned on again there: the error is said and the mode stays off.
    let refused = ed.set_setting("remote-control-mode", Value::Bool(true));
    assert!(refused.is_err());
    assert!(!ed.remote_control_on());
    assert_eq!(
        ed.setting_value("remote-control-mode"),
        Some(Value::Bool(false))
    );
    let _ = std::fs::remove_dir_all(&open);
}
