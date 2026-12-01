//! `remote-control-grants` and the package's life: the blanket grant `processes` gives the
//! client's principal is there exactly while the package is enabled and the setting lists
//! it. The server itself is tested in `tests/integration/tests/remote_control.rs`.

use edom_core::{GrantKind, Value};
use edom_remote_control::PACKAGE;

fn processes(ed: &edom_core::Editor) -> bool {
    ed.grants().has_blanket(PACKAGE, GrantKind::Process)
}

// spec: packages/remote-control#R5, packages/remote-control#R10, packages/remote-control#R11
#[test]
fn the_processes_grant_holds_only_while_the_package_is_enabled() {
    let mut ed = edom_dist::editor();
    assert!(!ed.package_enabled(PACKAGE));
    // Set before the package is enabled: given when it is.
    let granted = Value::List(vec![Value::Str("processes".to_owned())]);
    ed.package_set(PACKAGE, "grants", granted).unwrap();
    assert!(!processes(&ed));
    ed.package_enable(PACKAGE).unwrap();
    assert!(processes(&ed));
    // Disabled: taken back, though the setting is kept.
    ed.package_disable(PACKAGE).unwrap();
    assert!(!processes(&ed));
    // Enabled again: given again.
    ed.package_enable(PACKAGE).unwrap();
    assert!(processes(&ed));
    // The list without it takes it back.
    ed.package_set(PACKAGE, "grants", Value::List(Vec::new()))
        .unwrap();
    assert!(!processes(&ed));
}
