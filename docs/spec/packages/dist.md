# What an app is made of (`edom-dist`)

The crate `edom-dist` (`packages/dist`) is the core's own list of native packages and what
a distribution uses to make an app of the core and its packages (decisions 0039, 0043,
0128, 0151, 0182; `docs/design/package-model.md` §8.2). It was `edom-packages`
(`packages/builtin`), the list of the packages compiled into edom, until the packages left
the repository.

## 1. Scope

In scope: the core's packages, how a distribution's list is added to them and registered,
which are enabled in a new session, the `main!` macro, and who may depend on the crate.

Not in scope: what registering and enabling do (`spec/packages/api.md#R11` to `#R18`); the
order the core registers a list in and what it says of a missing dependency
(`spec/packages/model.md#R26`); what each package does (its own repository's spec); Lisp
packages fetched with `use-package`.

## 2. Terms

- **Off by default**: a package whose manifest has `enabled_by_default = false`; it is
  registered and listed but not enabled until the owner enables it (`(use-package NAME)` in
  an init file, or `M-x package-enable`).
- **Distribution**: a crate of its own whose `main.rs` is `edom_dist::main!(...)`, naming
  the package crates of one app (`spec/packages/model.md`, Terms).
- **Front end**: as in `spec/packages/api.md` (Terms).

## 3. Interface

Rust (for front ends and distributions only):

- `core_packages() -> Vec<edom_core::NativePackage>`: the core's own packages: `remote-control`.
- `packages(list) -> Vec<edom_core::NativePackage>`: `core_packages()` and then `list`, a
  distribution's packages (`edom_api::package::NativePackage`).
- `register(&mut Editor, list)`: `Editor::register_packages(packages(list))`.
- `editor_with(list) -> Editor`: `Editor::new()` and `register`; `editor()`: the same with no
  list, edom's own binary.
- `main!(crate, ...)`: a `main` that runs `edom_shell::run(packages(vec![crate::package(), ...]))`.
- Re-exported: `edom_api`, `edom_remote_control`.

No commands, settings, hooks or faces of its own.

## 4. Behaviour

- **R1.** `core_packages()` MUST return exactly `remote-control`, and `packages(list)` the
  core's packages followed by `list` in its order.
- **R2.** `register` MUST register every package of `packages(list)` with the editor, each
  after those its manifest's `depends` names (`spec/packages/model.md#R26`).
- **R3.** A package's manifest `depends` MUST name exactly the packages whose crates its
  `Cargo.toml` lists under `[dependencies]` (dev-dependencies do not count); every package
  repository checks its own with `edom_test_support::facade::check_depends`.
- **R4.** In a session made by `editor()`, `remote-control` MUST be registered and
  disabled, and enabling it MUST then succeed.
- **R5.** Only front ends (`shell`, `bench`, `tests/integration`, `tests/example-config`)
  and distributions MAY depend on `edom-dist` outside dev-dependencies
  (`spec/packages/api.md#R10`).
- **R6.** The core MUST know none of the packages by name: the list is a distribution's,
  and registering happens in the front end after it makes its editor.
- **R7.** The packages off by default MUST be exactly those whose manifests set
  `enabled_by_default` false, each with its reason in its manifest's comment (no shared
  list).
- **R8.** `main!` MUST expand to a `main` that hands `edom_shell::run` the core's packages
  and those named, so that a distribution's `main.rs` is one line.
- **R9.** Package names MUST be unique in a build; `register_package` ignores a second
  package of a name already registered, so a duplicate would silently drop one.
- **R10.** An error enabling one package at registration MUST NOT stop the packages after it
  from being registered or enabled: the error is kept on that package's entry and said
  (`package NAME: MESSAGE`).
- **R11.** Every package that, enabled, would open a way into the session from outside edom
  (a socket, a server) MUST be off by default; enabling such a package MUST still not listen
  until its own mode is turned on (`spec/packages/remote-control.md#R2`).

## 5. State and persistence

None. Which packages the owner disabled is the core's, kept by name
(`spec/packages/api.md#R13`).

## 6. Errors

None of its own. An error enabling a package on registration is shown as
`package NAME: MESSAGE` (`spec/packages/api.md#R13`); a dependency missing from the build as
`spec/packages/model.md`'s R26 says.

## 7. Security

remote-control is off by default because it opens a way into the session from outside
(decision 0128). Being in a build grants each package its manifest's programs (the build
is the owner's distribution); see `spec/packages/api.md#R27`.

## 8. Performance

None measured for the list itself. Registering runs every enabled package's `enable` on the
thread that made the editor, before the first frame.

## 9. Conformance

| Rule | Test |
|---|---|
| R1 | `packages/dist/src/lib.rs::tests::the_core_list_is_remote_control_off_by_default`, `::a_distributions_packages_follow_the_cores` |
| R2 | `packages/dist/src/lib.rs::tests::a_distributions_packages_follow_the_cores`; the order by `core/tests/package_model.rs::packages_are_registered_after_those_they_need_whatever_the_order` |
| R4 | `packages/dist/src/lib.rs::tests::the_core_list_is_remote_control_off_by_default` |
| R5 | `packages/api/tests/facade.rs::only_front_ends_know_the_package_list` |
| R6 | `packages/api/tests/facade.rs::only_front_ends_know_the_package_list` (the core does not depend on the list); by name, `packages/dist/tests/boundary.rs::no_crate_outside_the_packages_names_a_package` |
| R11 | `tests/integration/tests/remote_control.rs::off_by_default_nothing_listens` (the one such package) |

R3 is checked in each package repository (`tests/facade.rs`,
the_manifest_names_the_packages_its_crate_depends_on), R8 by a distribution's build and
its test that its tests run the packages its `main.rs` names. Unchecked: R7 (each manifest's
comment), R9, R10.

## 10. Divergences

None.
