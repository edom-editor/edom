//! The facade rules as a library (design §8.4): a package crate keeps to the package API
//! (spec/packages/api.md R6 to R9, R34, R49, R50), whichever repository it is in. Each
//! package repository calls [`check_crate`] from a one-line test; edom's own
//! `packages/api/tests/facade.rs` runs each check on the packages kept in the edom
//! repository (remote-control and the fixture).
//!
//! Only a crate's `src/` and its `Cargo.toml` are read: tests of a package may use anything.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// The crates of the edom repository a package crate's code must not depend on: all but
/// `edom-api` and `edom-protocol` (decision 0043). Any other `edom-*` crate is a package's.
pub const CORE_CRATES: &[&str] = &[
    "edom-core",
    "edom-style",
    "edom-lisp-host",
    "edom-syntax",
    "petra",
    "edom-webview",
    "edom-terminal",
    "edom-shell",
    "edom-bench",
    "edom-dist",
    "edom-packages",
    "edom-test-support",
    "edom-example-config",
    "edom-integration",
];

/// Every `.rs` file under `dir`, sorted.
pub fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Source lines without comments: a line whose text starts with `//` is dropped, as is
/// whatever follows ` // ` on a line.
pub fn code_lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .map(|line| line.split(" // ").next().unwrap_or(line))
}

pub fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Whether `text` names `Editor` as a word.
pub fn mentions_editor(text: &str) -> bool {
    text.match_indices("Editor").any(|(i, _)| {
        let before = text[..i].chars().next_back();
        let after = text[i + "Editor".len()..].chars().next();
        !before.is_some_and(is_ident) && !after.is_some_and(is_ident)
    })
}

/// Whether a package crate's code may depend on the crate `name` (decision 0043): the
/// API, the protocol's types, and other packages; no other crate of the edom repository.
pub fn allowed_dependency(name: &str) -> bool {
    !CORE_CRATES.contains(&name)
}

/// Whether a `Cargo.toml` section lists what a crate's code depends on: `[dependencies]` or
/// a target's (`[target.'cfg(..)'.dependencies]`), not dev- or build-dependencies.
pub fn code_dependencies(section: &str) -> bool {
    section == "[dependencies]"
        || (section.starts_with("[target.") && section.ends_with(".dependencies]"))
}

/// The crate a dependency line names: the `package = "..."` it renames, else its key.
pub fn dependency_crate(line: &str) -> String {
    let word = |c: char| c.is_alphanumeric() || c == '-' || c == '_';
    for (at, _) in line.match_indices("package") {
        if line[..at].chars().next_back().is_some_and(word) {
            continue;
        }
        let rest = line[at + "package".len()..].trim_start();
        if let Some(name) = rest
            .strip_prefix('=')
            .and_then(|r| r.trim_start().strip_prefix('"'))
            .and_then(|r| r.split('"').next())
        {
            return name.to_owned();
        }
    }
    line.chars().take_while(|c| word(*c)).collect()
}

/// The crates the code of the crate at `dir` depends on, from its `Cargo.toml`.
pub fn code_dependency_crates(dir: &Path) -> Vec<String> {
    let manifest = fs::read_to_string(dir.join("Cargo.toml")).expect("Cargo.toml");
    let mut section = String::new();
    let mut out = Vec::new();
    for line in manifest.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            section = line.to_owned();
        } else if code_dependencies(&section) && !line.is_empty() && !line.starts_with('#') {
            out.push(dependency_crate(line));
        }
    }
    out
}

/// The crate's sources under `src/`, each with its path as shown.
fn sources(dir: &Path) -> Vec<(String, String)> {
    let mut files = Vec::new();
    rust_files(&dir.join("src"), &mut files);
    files
        .into_iter()
        .map(|file| {
            let text = fs::read_to_string(&file).expect("read package source");
            let shown = file
                .strip_prefix(dir.parent().unwrap_or(dir))
                .unwrap_or(&file)
                .display()
                .to_string();
            (shown, text)
        })
        .collect()
}

/// R6, R7: the crate's code depends on `edom-api` and on no crate of the core, and does
/// not name `edom_core` or reach for `edom_api::host`.
pub fn check_dependencies(dir: &Path) -> Vec<String> {
    let mut bad = Vec::new();
    let deps = code_dependency_crates(dir);
    for name in &deps {
        if (name.starts_with("edom-") || name.starts_with("petra")) && !allowed_dependency(name) {
            bad.push(format!("{}: depends on {name}", dir.display()));
        }
    }
    if !deps.iter().any(|d| d == "edom-api") {
        bad.push(format!("{}: does not depend on edom-api", dir.display()));
    }
    for (shown, text) in sources(dir) {
        if code_lines(&text).any(|line| line.contains("edom_core")) {
            bad.push(format!("{shown}: names edom_core"));
        }
        if code_lines(&text).any(|line| line.contains("edom_api::host")) {
            bad.push(format!("{shown}: uses edom_api::host"));
        }
    }
    bad
}

/// The values of a crate's `const NAME: &str = "..."` and `const PACKAGE: &str = "..."`.
pub fn package_names(sources: &[String]) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for text in sources {
        for line in code_lines(text) {
            let line = line
                .trim()
                .trim_start_matches("pub ")
                .trim_start_matches("pub(crate) ");
            for constant in ["const NAME: &str = \"", "const PACKAGE: &str = \""] {
                if let Some(rest) = line.strip_prefix(constant) {
                    if let Some(name) = rest.split('"').next() {
                        names.insert(name.to_owned());
                    }
                }
            }
        }
    }
    names
}

/// R8: the crate runs programs as its own principal only, through the process choke point
/// (decision 0101): no `std::process`, no `Principal::Core` of another name.
pub fn check_programs(dir: &Path) -> Vec<String> {
    let mut bad = Vec::new();
    let files = sources(dir);
    let texts: Vec<String> = files.iter().map(|(_, t)| t.clone()).collect();
    let mut own = package_names(&texts);
    let dir_name = dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_owned();
    own.insert(dir_name.clone());
    if let Some(short) = dir_name.strip_prefix("edom-") {
        own.insert(short.to_owned());
    }
    for (shown, text) in &files {
        for line in code_lines(text) {
            if line
                .replace("std::process::id()", "")
                .contains("std::process")
            {
                bad.push(format!("{shown}: std::process"));
            }
            for (at, _) in line.match_indices("Principal::Core(") {
                let arg = line[at + "Principal::Core(".len()..]
                    .split(')')
                    .next()
                    .unwrap_or("")
                    .trim();
                let named = match arg.strip_prefix('"') {
                    Some(literal) => literal.trim_end_matches('"').to_owned(),
                    // A constant of the crate (`NAME`, `crate::NAME`, `PACKAGE`): its value is
                    // one of the crate's own names, whichever constant it is.
                    None => {
                        let ident = arg.rsplit("::").next().unwrap_or(arg);
                        match ident {
                            "NAME" | "PACKAGE" if !package_names(&texts).is_empty() => continue,
                            _ => format!("<{arg}>"),
                        }
                    }
                };
                if !own.contains(&named) {
                    bad.push(format!("{shown}: Principal::Core({arg})"));
                }
            }
        }
    }
    bad
}

/// The lines of `text` outside items marked `#[cfg(test)]`, comments dropped
/// ([`code_lines`]): the item after the attribute is skipped to its closing brace, or to
/// its `;` if it opens none. Braces in character and string literals are not counted.
pub fn outside_tests(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut skipping = false;
    let mut depth = 0i64;
    let mut opened = false;
    for line in code_lines(text) {
        if !skipping {
            if line.trim_start().starts_with("#[cfg(test)]") {
                skipping = true;
                depth = 0;
                opened = false;
            } else {
                out.push(line);
            }
            continue;
        }
        let code = line.replace("'{'", "").replace("'}'", "");
        let mut in_string = false;
        let mut escaped = false;
        for c in code.chars() {
            match c {
                _ if escaped => escaped = false,
                '\\' if in_string => escaped = true,
                '"' => in_string = !in_string,
                '{' if !in_string => {
                    depth += 1;
                    opened = true;
                }
                '}' if !in_string => depth -= 1,
                _ => {}
            }
        }
        if (opened && depth <= 0) || (!opened && line.trim_end().ends_with(';')) {
            skipping = false;
        }
    }
    out
}

/// The address types of `std::net`, which open nothing.
const NET_ADDRESSES: &[&str] = &[
    "IpAddr",
    "Ipv4Addr",
    "Ipv6Addr",
    "SocketAddr",
    "SocketAddrV4",
    "SocketAddrV6",
    "AddrParseError",
];

/// Why `line` reaches files or the network around the broker, if it does.
pub fn around_the_broker(line: &str) -> Option<&'static str> {
    if line.contains("std::fs") {
        return Some("std::fs");
    }
    if line.contains("use std::{") && line.split(|c: char| !is_ident(c)).any(|w| w == "fs") {
        return Some("std::fs");
    }
    for (at, _) in line.match_indices("std::net") {
        let item: String = line[at + "std::net".len()..]
            .strip_prefix("::")
            .unwrap_or("")
            .chars()
            .take_while(|c| is_ident(*c))
            .collect();
        if !NET_ADDRESSES.contains(&item.as_str()) {
            return Some("std::net");
        }
    }
    None
}

/// R34: the crate reaches files and the network only through the broker: its code outside
/// `#[cfg(test)]` names neither `std::fs` nor `std::net` (but the address types).
pub fn check_files_and_network(dir: &Path) -> Vec<String> {
    let mut bad = Vec::new();
    for (shown, text) in sources(dir) {
        for line in outside_tests(&text) {
            if let Some(what) = around_the_broker(line) {
                bad.push(format!("{shown}: {what}: {}", line.trim()));
            }
        }
    }
    bad
}

/// R9 (model R65): only the remote-control package turns the remote-control server.
pub fn check_remote_control(dir: &Path) -> Vec<String> {
    if dir.file_name().is_some_and(|n| n == "remote-control") {
        return Vec::new();
    }
    sources(dir)
        .into_iter()
        .filter(|(_, text)| code_lines(text).any(|line| line.contains("remote_control::")))
        .map(|(shown, _)| format!("{shown}: turns remote control"))
        .collect()
}

/// No `private_interfaces` or `private_bounds` allowed (decision 0059).
pub fn check_private_interfaces(dir: &Path) -> Vec<String> {
    sources(dir)
        .into_iter()
        .filter(|(_, text)| {
            code_lines(text)
                .any(|line| line.contains("private_interfaces") || line.contains("private_bounds"))
        })
        .map(|(shown, _)| {
            format!(
                "{shown}: allows private interfaces or bounds; split the trait into a public \
                 one and a pub(crate) one instead"
            )
        })
        .collect()
}

/// R49: one facade per capability, never the broker whole.
pub fn check_capabilities(dir: &Path) -> Vec<String> {
    let forbidden = [
        ".broker()",
        "Broker",
        ".grants()",
        "Grants",
        "NetPrincipal::Owner",
    ];
    let mut bad = Vec::new();
    for (shown, text) in sources(dir) {
        for line in code_lines(&text) {
            for word in forbidden {
                if line.contains(word) {
                    bad.push(format!("{shown}: {word}: {}", line.trim()));
                }
            }
        }
    }
    bad
}

/// Why `line` of a package's code names a principal not its own (spec/packages/api.md#R50,
/// D11): the owner's or a Lisp package's, however it is spelled.
pub fn names_another_principal(line: &str) -> Option<&'static str> {
    let code = line.trim();
    let word_after = |text: &str, sep: &str, word: &str| {
        text.match_indices(sep).any(|(at, _)| {
            let rest = &text[at + sep.len()..];
            rest.starts_with(word)
                && !rest[word.len()..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_alphanumeric() || c == '_')
        })
    };
    for variant in ["Owner", "Lisp"] {
        if word_after(code, "::", variant) {
            return Some("a principal's Owner or Lisp variant");
        }
    }
    let is_use = code.starts_with("use ") || code.starts_with("pub use ");
    let principal_types = ["Principal", "NetPrincipal", "principal"];
    if is_use {
        let names_principal = principal_types.iter().any(|t| {
            code.match_indices(t).any(|(at, _)| {
                let before = code[..at].chars().last();
                let after = code[at + t.len()..].chars().next();
                !before.is_some_and(|c| c.is_alphanumeric() || c == '_')
                    && !after.is_some_and(|c| c.is_alphanumeric() || c == '_')
            })
        });
        if names_principal && code.contains(" as ") {
            return Some("a principal imported under another name");
        }
        if ["process::*", "net::*", "principal::*", "Principal::*"]
            .iter()
            .any(|glob| code.contains(glob))
        {
            return Some("a glob import of principals");
        }
        if names_principal
            && ["{Owner", " Owner", "{Lisp", " Lisp"]
                .iter()
                .any(|v| code.contains(v))
        {
            return Some("a principal's variant imported");
        }
    }
    if code.contains("owner_runtime") {
        return Some("the owner's runtime's proof");
    }
    if code.contains("Principal::lisp(") {
        return Some("a Lisp package's principal");
    }
    None
}

/// R50: the crate names no principal but its own.
pub fn check_principals(dir: &Path) -> Vec<String> {
    let mut bad = Vec::new();
    for (shown, text) in sources(dir) {
        for line in code_lines(&text) {
            if let Some(why) = names_another_principal(line) {
                bad.push(format!("{shown}: {why}: {}", line.trim()));
            }
        }
    }
    bad
}

/// Every facade rule on the package crate at `dir` (its `Cargo.toml`'s directory): panics
/// with every place that breaks one.
pub fn check_crate(dir: &Path) {
    let bad: Vec<String> = [
        check_dependencies(dir),
        check_programs(dir),
        check_files_and_network(dir),
        check_remote_control(dir),
        check_private_interfaces(dir),
        check_capabilities(dir),
        check_principals(dir),
    ]
    .concat();
    assert!(
        bad.is_empty(),
        "the package at {} keeps outside the package API:\n{}",
        dir.display(),
        bad.join("\n")
    );
}

/// spec/packages/dist.md R3: a package's manifest `depends` names exactly the packages
/// whose crates its code depends on, its `Cargo.toml` read at `dir`: every `edom-*` crate
/// but the API and the protocol is a package's, and a package's name is its crate's
/// (`edom-NAME`, decision 0182).
pub fn check_depends(dir: &Path, depends: &[&str]) {
    let mut crates: Vec<String> = code_dependency_crates(dir)
        .into_iter()
        .filter(|c| c.starts_with("edom-") && allowed_dependency(c))
        .filter(|c| c != "edom-api" && c != "edom-protocol")
        .collect();
    crates.sort();
    let mut depends: Vec<String> = depends.iter().map(|d| (*d).to_owned()).collect();
    depends.sort();
    assert_eq!(
        depends,
        crates,
        "{}: the manifest's depends against Cargo.toml",
        dir.display()
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_package_may_depend_on_the_api_and_other_packages_only() {
        assert!(allowed_dependency("edom-api"));
        assert!(allowed_dependency("edom-protocol"));
        assert!(allowed_dependency("edom-vc"));
        assert!(!allowed_dependency("edom-core"));
        assert!(!allowed_dependency("edom-dist"));
        assert!(!allowed_dependency("edom-lisp-host"));
    }
}
