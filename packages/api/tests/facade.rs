//! Packages keep to the package API (decisions 0039, 0090). The compiler holds most of it:
//! a package is lent `edom_api::Ed`, never the core's `Editor`, and nothing the facade
//! exports hands one out. What it cannot see these tests check:
//!
//! - no package crate depends on `edom-core` or names it, and none reaches for
//!   `edom_api::host`, the front ends' way in; a package crate may depend on `edom-api`,
//!   `edom-protocol` and the crates of other packages (decision 0043) and on no other crate
//!   of the workspace;
//! - the facade re-exports no item of the core whose public interface takes or lends the
//!   core's `Editor` (a builder whose closures are called with one, a type alias of such a
//!   closure), and its own public functions name `Editor` only in `host`;
//! - every event and service of the core has its package-side function in the facade;
//! - a package starts programs only through the broker, as its own principal: it names no
//!   principal but its own (`Principal::Core(NAME)`) and does not use `std::process`, so
//!   the programs the owner allowed it are all it runs (decision 0101);
//! - a package reaches files and the network only through the broker: its code outside
//!   `#[cfg(test)]` names neither `std::fs` nor `std::net` (but the address types, which
//!   open nothing; spec/packages/api.md R34);
//! - a package is lent one facade per capability (`Ed::files`, `net`, `processes`,
//!   `secrets`, `trust`, `waker`), never the broker whole: it names neither `broker()`, the
//!   `Broker`, the grants nor the owner's network principal (`NetPrincipal::Owner`), so
//!   what the owner granted Lisp packages is out of its reach (R49).
//!
//! The checks of a package crate are `edom_test_support::facade`, which each package
//! repository runs on its own crate (decision 0182); here they run on the packages kept in
//! the edom repository, remote-control and the fixture (tally). `packages/dist` (the list an
//! app is made of) and `packages/api` itself are not packages and are left out. Tests of a
//! package may use anything: only `src/` is read.

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

use edom_test_support::facade::{
    around_the_broker, code_dependencies, code_lines, dependency_crate, is_ident, mentions_editor,
    names_another_principal, outside_tests, rust_files,
};

fn root() -> PathBuf {
    edom_test_support::repo_root!()
}

/// The package crates kept in the edom repository: every directory under `packages/` with a
/// `Cargo.toml`, but this crate and the list (remote-control and the fixture, tally).
fn packages() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = fs::read_dir(root().join("packages"))
        .expect("packages/")
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.join("Cargo.toml").is_file())
        .filter(|p| {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            name != "api" && name != "dist"
        })
        .collect();
    dirs.sort();
    dirs
}

/// Items of the core whose public interface mentions `Editor`: a type with a `pub fn` (in
/// an `impl` block that starts a line) whose signature names it, a `pub type` alias or a
/// `pub trait` whose text names it, `Editor` itself, and a `pub struct` or `pub enum` whose
/// body names `Editor` or one of those aliases (a field or variant holding such a closure).
fn editor_carrying_items() -> BTreeSet<String> {
    let (mut names, aliases) = editor_signatures();
    let mut files = Vec::new();
    rust_files(&root().join("core/src"), &mut files);
    for file in files {
        let text = fs::read_to_string(&file).expect("read core source");
        let lines: Vec<&str> = code_lines(&text).collect();
        for (i, line) in lines.iter().enumerate() {
            let indent = line.len() - line.trim_start().len();
            let trimmed = line.trim_start();
            let rest = trimmed
                .strip_prefix("pub struct ")
                .or_else(|| trimmed.strip_prefix("pub enum "));
            let Some(rest) = rest else { continue };
            let name: String = rest.chars().take_while(|c| is_ident(*c)).collect();
            let end = format!("{}}}", " ".repeat(indent));
            let carries = lines[i + 1..]
                .iter()
                .take_while(|l| **l != end)
                .flat_map(|l| l.split(|c: char| !is_ident(c)))
                .any(|w| w == "Editor" || aliases.contains(w));
            if carries {
                names.insert(name);
            }
        }
    }
    names
}

/// What names `Editor` in its signature, and of those the type aliases (closure types).
fn editor_signatures() -> (BTreeSet<String>, BTreeSet<String>) {
    let mut files = Vec::new();
    rust_files(&root().join("core/src"), &mut files);
    let mut names: BTreeSet<String> = ["Editor".to_owned()].into();
    let mut aliases = BTreeSet::new();
    for file in files {
        let text = fs::read_to_string(&file).expect("read core source");
        let lines: Vec<&str> = code_lines(&text).collect();
        let mut owner: Option<String> = None;
        for (i, line) in lines.iter().enumerate() {
            if let Some(rest) = line.strip_prefix("impl") {
                let rest = rest.split_once("> ").map_or(rest, |(_, r)| r).trim_start();
                let rest = rest.rsplit(" for ").next().unwrap_or(rest);
                owner = Some(rest.chars().take_while(|c| is_ident(*c)).collect());
                continue;
            }
            if *line == "}" {
                owner = None;
            }
            let signature = || {
                let mut sig = String::new();
                for line in &lines[i..] {
                    sig.push_str(line);
                    if line.contains('{') || line.trim_end().ends_with(';') {
                        break;
                    }
                }
                sig
            };
            let trimmed = line.trim_start();
            if let Some(owner) = owner.as_deref().filter(|o| *o != "Editor") {
                if trimmed.starts_with("pub fn ") && mentions_editor(&signature()) {
                    names.insert(owner.to_owned());
                }
            }
            for kind in ["pub type ", "pub trait "] {
                if let Some(rest) = trimmed.strip_prefix(kind) {
                    if mentions_editor(&signature()) {
                        let name: String = rest.chars().take_while(|c| is_ident(*c)).collect();
                        if kind == "pub type " {
                            aliases.insert(name.clone());
                        }
                        names.insert(name);
                    }
                }
            }
        }
    }
    (names, aliases)
}

/// The names the facade re-exports from the core: the last segment of each path in a
/// `pub use edom_core...;` (braces included) in `packages/api/src`, with its file. A glob
/// (`event::*`, the events' marker types) names nothing.
fn reexported() -> Vec<(String, String)> {
    let mut files = Vec::new();
    rust_files(&root().join("packages/api/src"), &mut files);
    let mut names = Vec::new();
    for file in files {
        let text = fs::read_to_string(&file).expect("read facade source");
        let code: String = code_lines(&text).collect::<Vec<_>>().join("\n");
        let shown = file.file_name().unwrap().to_string_lossy().into_owned();
        let mut rest = code.as_str();
        while let Some(at) = rest.find("pub use edom_core") {
            let item = &rest[at..];
            let end = item.find(';').expect("a use ends");
            let body = &item[..end];
            let inner = match (body.find('{'), body.rfind('}')) {
                (Some(open), Some(close)) => &body[open + 1..close],
                _ => body,
            };
            for part in inner.split(',') {
                let name = part.trim().rsplit("::").next().unwrap_or("").trim();
                if !name.is_empty() && name != "*" {
                    names.push((shown.clone(), name.to_owned()));
                }
            }
            rest = &item[end..];
        }
    }
    names
}

/// The first identifier of each entry of the macro invocation `invocation` (`events! {`):
/// a capitalised name followed by `=` or `:`.
fn macro_entries(text: &str, invocation: &str) -> BTreeSet<String> {
    let Some(start) = text.find(invocation) else {
        return BTreeSet::new();
    };
    let body = &text[start + invocation.len()..];
    let body = &body[..body.find("\n}").unwrap_or(body.len())];
    body.lines()
        .map(str::trim)
        .filter(|line| !line.starts_with("//"))
        .filter_map(|line| {
            let name: String = line.chars().take_while(|c| is_ident(*c)).collect();
            let next = line[name.len()..].trim_start();
            let entry = next.starts_with('=') || next.starts_with(':');
            (name.starts_with(char::is_uppercase) && entry).then_some(name)
        })
        .collect()
}

// spec: packages/api#R6
// spec: packages/api#R31
#[test]
fn dependencies_are_read_in_targets_and_through_renames() {
    assert!(code_dependencies("[dependencies]"));
    assert!(code_dependencies("[target.'cfg(unix)'.dependencies]"));
    assert!(!code_dependencies("[dev-dependencies]"));
    assert!(!code_dependencies("[target.'cfg(unix)'.dev-dependencies]"));
    assert!(!code_dependencies("[build-dependencies]"));
    assert_eq!(dependency_crate("edom-api.workspace = true"), "edom-api");
    assert_eq!(
        dependency_crate("core = { package = \"edom-core\", path = \"../../core\" }"),
        "edom-core"
    );
    assert_eq!(
        dependency_crate("edom-dist = { path = \"../dist\" }"),
        "edom-dist"
    );
    assert_eq!(dependency_crate("petra = { path = \"x\" }"), "petra");
}

// spec: packages/api#R6, packages/api#R7
// spec: packages-system/packages#R16, packages/api#R31
#[test]
fn package_crates_do_not_depend_on_the_core() {
    let bad: Vec<String> = packages()
        .iter()
        .flat_map(|dir| edom_test_support::facade::check_dependencies(dir))
        .collect();
    assert!(
        bad.is_empty(),
        "packages outside the API:\n{}",
        bad.join("\n")
    );
}

/// The composition root (decision 0151): only what makes an editor for a session (the
/// shell, the bench, the tests and the examples' configuration) knows the package list; the
/// core, the Lisp host and the engine are handed an editor. Dev-dependencies are tests'.
// spec: packages/api#R10
// spec: packages-system/packages#R16, packages/api#R32, packages/dist#R5, packages/dist#R6
#[test]
fn only_front_ends_know_the_package_list() {
    let front_ends = [
        "shell",
        "bench",
        "tests/integration",
        "tests/example-config",
    ];
    let mut bad = Vec::new();
    for manifest in [
        "core",
        "lisp-host",
        "engine",
        "packages/api",
        "protocol",
        "shell",
        "bench",
        "style",
        "webview",
        "terminal",
        "syntax",
    ] {
        let text = fs::read_to_string(root().join(manifest).join("Cargo.toml"))
            .expect("a crate's Cargo.toml");
        let mut section = String::new();
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('[') {
                section = line.to_owned();
            } else if section.ends_with("dependencies]")
                && !section.contains("dev-dependencies")
                && dependency_crate(line) == "edom-dist"
                && !front_ends.contains(&manifest)
            {
                bad.push(manifest);
            }
        }
    }
    assert!(bad.is_empty(), "depend on edom-dist: {bad:?}");
}

// spec: packages-system/packages#R16, packages/api#R6
#[test]
fn packages_may_depend_on_each_other_but_not_on_the_rest() {
    use edom_test_support::facade::allowed_dependency;
    assert!(allowed_dependency("edom-api"));
    assert!(allowed_dependency("edom-protocol"));
    assert!(allowed_dependency("edom-lsp"));
    assert!(!allowed_dependency("edom-core"));
    assert!(!allowed_dependency("edom-dist"));
    assert!(!allowed_dependency("edom-packages"));
    assert!(!allowed_dependency("edom-lisp-host"));
    let names: Vec<String> = packages()
        .iter()
        .filter_map(|d| d.file_name()?.to_str().map(str::to_owned))
        .collect();
    assert_eq!(names, ["remote-control", "tally"]);
}

/// A package runs programs as its own principal only, through the process choke point
/// (decision 0101): the programs it may run are its manifest's and what the owner named in
/// its settings, and naming another principal (a core feature's, another package's) or
/// starting a process with `std::process` would go around that.
// spec: packages/api#R8
// spec: packages-system/packages#R16, packages/api#R33
#[test]
fn packages_run_programs_only_as_themselves() {
    let bad: Vec<String> = packages()
        .iter()
        .flat_map(|dir| edom_test_support::facade::check_programs(dir))
        .collect();
    assert!(
        bad.is_empty(),
        "packages running programs as another principal or around the broker:\n{}",
        bad.join("\n")
    );
}

/// A package reads and writes files only through `Ed::files()` and reaches the
/// network only through the broker's network access (decision 0147), so the editor's file
/// system (a test's `MemFs`) and the broker's checks see every access.
// spec: packages/api#R34
#[test]
fn packages_reach_files_and_the_network_only_through_the_broker() {
    let bad: Vec<String> = packages()
        .iter()
        .flat_map(|dir| edom_test_support::facade::check_files_and_network(dir))
        .collect();
    assert!(
        bad.is_empty(),
        "packages reaching files or the network around the broker:\n{}",
        bad.join("\n")
    );
}

// spec: packages/api#R34
#[test]
fn the_broker_check_skips_tests_and_address_types() {
    let text = r#"use std::net::IpAddr;
fn f() { let _ = std::fs::read("x"); }
#[cfg(test)]
mod tests {
    fn g() { let _ = '{'; let _ = std::fs::read("}"); }
}
fn h() { let _ = std::net::TcpStream::connect("a:1"); }
#[cfg(test)]
use std::fs;
use std::{collections::HashMap, fs};
"#;
    let found: Vec<_> = outside_tests(text)
        .into_iter()
        .filter_map(around_the_broker)
        .collect();
    assert_eq!(found, ["std::fs", "std::net", "std::fs"]);
}

/// A package's extension traits are split into what its callers may name and what only it
/// uses (decision 0059), so no package hides a private type behind a public trait.
// spec: packages-system/packages#R16, packages/api#R9
// spec: packages/model#R65
#[test]
fn only_remote_control_turns_remote_control() {
    let bad: Vec<String> = packages()
        .iter()
        .flat_map(|dir| edom_test_support::facade::check_remote_control(dir))
        .collect();
    assert!(
        bad.is_empty(),
        "only the remote-control package turns the server:\n{}",
        bad.join("\n")
    );
}

#[test]
fn packages_do_not_allow_private_interfaces() {
    let bad: Vec<String> = packages()
        .iter()
        .flat_map(|dir| edom_test_support::facade::check_private_interfaces(dir))
        .collect();
    assert!(
        bad.is_empty(),
        "packages allowing private interfaces or bounds:\n{}",
        bad.join("\n")
    );
}

// spec: packages-system/packages#R16, packages/api#R3
#[test]
fn the_facade_hands_out_no_editor() {
    let carrying = editor_carrying_items();
    let expected = [
        "Editor",
        "Command",
        "Prompt",
        "PromptAction",
        "Mode",
        "NativeFn",
        "OnSetFn",
        "Condition",
        "Group",
        "NativePackage",
        "Asker",
        "Handler",
    ];
    for expected in expected {
        assert!(
            carrying.contains(expected),
            "{expected} should be found to carry Editor; has the core's layout changed? \
             {carrying:?}"
        );
    }
    let found = reexported();
    assert!(found.len() > 80, "found only {} re-exports", found.len());
    let leaked: Vec<String> = found
        .into_iter()
        .filter(|(_, name)| carrying.contains(name))
        .map(|(file, name)| format!("{name} (packages/api/src/{file})"))
        .collect();
    assert!(
        leaked.is_empty(),
        "the facade re-exports items of the core that take or lend the core's Editor: \
         {leaked:?}; give the facade its own form of them, lent an Ed"
    );
}

// spec: packages-system/packages#R16, packages/api#R2
#[test]
fn the_facade_names_editor_only_in_host() {
    let mut files = Vec::new();
    rust_files(&root().join("packages/api/src"), &mut files);
    let mut bad = Vec::new();
    for file in files {
        if file.file_name().is_some_and(|n| n == "host.rs") {
            continue;
        }
        let text = fs::read_to_string(&file).expect("read facade source");
        for line in code_lines(&text) {
            let line = line.trim_start();
            let public = line.starts_with("pub fn ") || line.starts_with("pub type ");
            if public && mentions_editor(line) {
                bad.push(format!("{}: {line}", file.display()));
            }
        }
    }
    assert!(
        bad.is_empty(),
        "public facade items naming Editor: {bad:#?}"
    );
}

// spec: packages-system/packages#R16, packages/api#R4
#[test]
fn every_event_and_service_has_its_package_side() {
    let core = fs::read_to_string(root().join("core/src/package/hooks.rs")).expect("hooks.rs");
    let facade =
        fs::read_to_string(root().join("packages/api/src/package.rs")).expect("package.rs");
    let events = macro_entries(&core, "events! {");
    let services = macro_entries(&core, "services! {");
    assert!(
        events.len() > 15 && services.len() > 10,
        "{events:?} {services:?}"
    );
    let hooks = macro_entries(&facade, "hooks! {");
    let provides = macro_entries(&facade, "provides! {");
    let missing: Vec<&String> = events.difference(&hooks).collect();
    assert!(
        missing.is_empty(),
        "events without a facade handler: {missing:?}"
    );
    let missing: Vec<&String> = services.difference(&provides).collect();
    assert!(
        missing.is_empty(),
        "services without a facade provider: {missing:?}"
    );
    assert!(facade.contains("impl Provide for service::Questions"));
}

// spec: packages/api#R2
#[test]
fn editor_is_found_as_a_word() {
    assert!(mentions_editor("fn f(ed: &mut Editor)"));
    assert!(!mentions_editor("fn f(ed: &mut EditorState)"));
    assert!(!mentions_editor("fn f(ed: &mut MyEditor)"));
}

/// A package is lent one facade per capability, never the broker whole: its code names
/// neither `broker()` nor the `Broker`, not the grants (what the owner allowed Lisp
/// packages, which a native package could otherwise widen) and not the owner's network
/// principal (spec/packages/api.md#R49, principals P8).
// spec: packages/api#R49
#[test]
fn packages_get_one_facade_per_capability_and_never_the_broker() {
    let bad: Vec<String> = packages()
        .iter()
        .flat_map(|dir| edom_test_support::facade::check_capabilities(dir))
        .collect();
    assert!(
        bad.is_empty(),
        "packages reaching past their facades:\n{}",
        bad.join("\n")
    );
    // Nor does the facade hand the broker out.
    let api = fs::read_to_string(root().join("packages/api/src/lib.rs")).unwrap();
    assert!(
        !api.contains("broker::Broker"),
        "edom_api re-exports the broker"
    );
    let ed = fs::read_to_string(root().join("packages/api/src/ed/capability.rs")).unwrap();
    assert!(!ed.contains("pub fn broker("), "Ed lends the broker whole");
}

/// The lint of R50 is a check of what the code names, not of one spelling: the ways round
/// the old text search are each caught, and what packages write today is not.
// spec: packages/api#R50
#[test]
fn the_principal_lint_sees_through_aliases_and_globs() {
    for bad in [
        "let p = NetPrincipal::Owner;",
        "use edom_api::net::NetPrincipal as N;",
        "let p = N::Owner;",
        "use edom_api::process::Principal::{Core, Owner};",
        "use edom_api::process::*;",
        "use edom_api::process::Principal::*;",
        "let p = Principal::Lisp { package: x, command: None };",
        "let p = edom_api::process::Principal::lisp(\"dash\", None);",
        "let proof = OwnerProof::owner_runtime();",
        "use edom_api::principal as who;",
    ] {
        assert!(names_another_principal(bad).is_some(), "{bad}");
    }
    for good in [
        "let p = Principal::Core(NAME);",
        "use edom_api::process::{Principal, ProcessCommand};",
        "use serde_json::Value as Json;",
        "use edom_api::ProjectEnvStatus as Env;",
        "let owner = self.owner_name();",
        "Lisplike::Ownership",
    ] {
        assert_eq!(names_another_principal(good), None, "{good}");
    }
}

/// No package names a principal but its own, by any spelling (spec/packages/api.md#R50):
/// the facades lend no principal of the owner's or of a Lisp package's.
// spec: packages/api#R50
#[test]
fn packages_name_no_principal_but_their_own() {
    let bad: Vec<String> = packages()
        .iter()
        .flat_map(|dir| edom_test_support::facade::check_principals(dir))
        .collect();
    assert!(
        bad.is_empty(),
        "packages naming another principal:\n{}",
        bad.join("\n")
    );
}
