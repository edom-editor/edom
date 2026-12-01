// A fixture of scripts/tests/test_check_spec.py: not compiled.

// spec: core/thing#R1, core/thing#R2
#[test]
fn tagged_test() {}

#[test]
fn untagged_test() {}

/// A doc comment, then the tag between the attribute and the function.
#[test]
// spec: core/thing#R9 R10
fn ranged_test() {}

// spec: core/thing#R99
#[test]
fn names_no_rule() {}

// spec: core/nothing#R1
#[test]
fn names_no_file() {}

fn check_invariants() {}
