//! No crate of the core names a package (spec/packages/model.md R61), checked here against
//! the fixture package, tally: the check is `edom_test_support::boundary`, which each
//! package repository runs against its own package and a distribution against all of its
//! packages (decision 0182).

// spec: packages/model#R61
#[test]
fn no_crate_outside_the_packages_names_a_package() {
    let root = edom_test_support::repo_root!();
    let mut ed = edom_dist::editor_with(vec![edom_tally::package()]);
    let sources = [("tally", root.join("packages/tally/src"))];
    let found = edom_test_support::boundary::check(&root, &mut ed, &sources);
    assert!(
        found.names >= 3,
        "the denylist is too short to be tally's: {} names",
        found.names
    );
    assert!(
        found.places.is_empty(),
        "crates of the core name a package:\n{}",
        found.places.join("\n")
    );
}
