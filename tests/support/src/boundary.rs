//! The boundary between the core and the packages (docs/design/package-model.md §7 step 3,
//! §8; spec/packages/model.md R61): no crate of the core names a package's commands,
//! settings, faces, modes, layers or types. The denylist is built from the packages
//! themselves: what each registers with an editor (its commands, settings, faces and major
//! modes, as the registry records them against it) and what its source exports (the values
//! of its `pub const ...: &str`, the names of its `pub` types and traits). A name the core
//! defines itself is its own and not on the list. remote-control is part of the core
//! (§8.1) and is left out.
//!
//! A library since the packages left the edom repository (decision 0182): edom checks the
//! fixture package, each package repository its own package, and a distribution all of
//! its packages, each against the edom checkout it builds with.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use edom_core::Editor;

/// The package left out: the switch for the core's own server.
const CORE_PACKAGE: &str = "remote-control";

/// The crates of the core that must not name a package, and where their code is.
pub const OUTSIDE: [&str; 9] = [
    "core/src",
    "engine/src",
    "shell/src",
    "style/src",
    "webview/src",
    "terminal/src",
    "syntax/src",
    "protocol/src",
    "lisp-host/src",
];

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// What a scan of Rust source sees: its string literals and identifiers, outside comments.
#[derive(Default)]
struct Tokens {
    strings: Vec<(usize, String)>,
    idents: Vec<(usize, String)>,
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// A small lexer: enough to tell comments, strings (plain and raw), characters and
/// lifetimes from code.
fn tokens(text: &str) -> Tokens {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Tokens::default();
    let (mut i, mut line) = (0, 1);
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        match c {
            '\n' => {
                line += 1;
                i += 1;
            }
            '/' if next == Some('/') => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
            }
            '/' if next == Some('*') => {
                i += 2;
                while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                    line += usize::from(chars[i] == '\n');
                    i += 1;
                }
                i += 2;
            }
            'r' if matches!(next, Some('"' | '#')) && (i == 0 || !is_ident(chars[i - 1])) => {
                let mut j = i + 1;
                let mut hashes = 0;
                while chars.get(j) == Some(&'#') {
                    hashes += 1;
                    j += 1;
                }
                if chars.get(j) != Some(&'"') {
                    i += 1;
                    continue;
                }
                let start = j + 1;
                let mut k = start;
                let at = line;
                loop {
                    if k >= chars.len() {
                        break;
                    }
                    if chars[k] == '"' && (0..hashes).all(|h| chars.get(k + 1 + h) == Some(&'#')) {
                        break;
                    }
                    line += usize::from(chars[k] == '\n');
                    k += 1;
                }
                out.strings
                    .push((at, chars[start..k.min(chars.len())].iter().collect()));
                i = k + 1 + hashes;
            }
            '"' => {
                let mut s = String::new();
                let at = line;
                i += 1;
                while i < chars.len() && chars[i] != '"' {
                    if chars[i] == '\\' {
                        i += 1;
                    }
                    if let Some(&c) = chars.get(i) {
                        line += usize::from(c == '\n');
                        s.push(c);
                    }
                    i += 1;
                }
                out.strings.push((at, s));
                i += 1;
            }
            '\'' => {
                // A character ('a', '\n', '\u{1}') or a lifetime ('a).
                if next == Some('\\') {
                    i += 2;
                    while i < chars.len() && chars[i] != '\'' {
                        i += 1;
                    }
                    i += 1;
                } else if chars.get(i + 2) == Some(&'\'') {
                    i += 3;
                } else {
                    i += 1;
                }
            }
            c if is_ident(c) => {
                let start = i;
                while i < chars.len() && is_ident(chars[i]) {
                    i += 1;
                }
                out.idents.push((line, chars[start..i].iter().collect()));
            }
            _ => i += 1,
        }
    }
    out
}

/// `text` without its `#[cfg(test)]` items: from the attribute to the end of the item's
/// braces (or its `;`), braces in strings and comments not told apart, which at worst
/// leaves out more of a test.
fn without_tests(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("#[cfg(test)]") {
        out.push_str(&rest[..at]);
        let after = &rest[at..];
        let open = after.find('{');
        let semi = after.find(';');
        let end = match (open, semi) {
            (Some(o), Some(s)) if s < o => s + 1,
            (Some(o), _) => {
                let mut depth = 0;
                let mut end = after.len();
                for (i, c) in after[o..].char_indices() {
                    match c {
                        '{' => depth += 1,
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                end = o + i + 1;
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                end
            }
            (None, Some(s)) => s + 1,
            (None, None) => after.len(),
        };
        // Keep the line count.
        out.extend(after[..end].chars().filter(|c| *c == '\n'));
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

/// The items `text` defines: the names after `struct`, `enum`, `trait`, `type`, `fn`,
/// `const`, `static`, `mod`, `macro_rules!`.
fn defined(tokens: &Tokens) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for pair in tokens.idents.windows(2) {
        if matches!(
            pair[0].1.as_str(),
            "struct" | "enum" | "trait" | "type" | "fn" | "const" | "static" | "mod" | "union"
        ) {
            out.insert(pair[1].1.clone());
        }
    }
    out
}

/// The names a package's source exports: the values of its `pub const NAME: &str = "..."`
/// and the names of its `pub` structs, enums, traits and types.
fn exported(text: &str) -> (BTreeSet<String>, BTreeSet<String>) {
    let (mut values, mut types) = (BTreeSet::new(), BTreeSet::new());
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("pub const ") {
            if let Some((_, value)) = rest.split_once(": &str = \"") {
                if let Some(value) = value.strip_suffix("\";") {
                    values.insert(value.to_owned());
                }
            }
        }
        for kind in ["pub struct ", "pub enum ", "pub trait ", "pub type "] {
            if let Some(rest) = line.strip_prefix(kind) {
                let name: String = rest.chars().take_while(|c| is_ident(*c)).collect();
                if !name.is_empty() {
                    types.insert(name);
                }
            }
        }
    }
    (values, types)
}

/// A package's name as a type's prefix: `vc` is `Vc`, `remote-control` `RemoteControl`.
fn camel(package: &str) -> String {
    package
        .split('-')
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect::<String>())
                .unwrap_or_default()
        })
        .collect()
}

/// What [`check`] found: how long the denylist was, and each place of the core that names
/// a package.
#[derive(Debug, Default)]
pub struct Found {
    pub names: usize,
    pub types: usize,
    pub places: Vec<String>,
}

/// Check the core crates of the edom checkout at `root` against the packages registered with
/// `ed` (enabled here, those that wait for others after them) and the sources of each
/// package, `(name, its src/ directory)`: the name gives the prefix of its types
/// (`vc` is `Vc`).
pub fn check(root: &Path, ed: &mut Editor, sources: &[(&str, PathBuf)]) -> Found {
    // Every package on, those that wait for their dependencies after them.
    for _ in 0..3 {
        for info in ed.packages() {
            let _ = ed.package_enable(&info.name);
        }
    }
    let mut names: BTreeMap<String, String> = BTreeMap::new();
    for info in ed.packages() {
        if info.name == CORE_PACKAGE {
            continue;
        }
        for command in &info.commands {
            names.insert(command.clone(), format!("{}'s command", info.name));
        }
        for (setting, _) in &info.settings {
            // Its full name (`edom-magit-diff-refine-hunk`), and its key when that is more
            // than one word (`diff-refine-hunk`): a one-word key (`program`) is a word.
            let what = format!("{}'s setting", info.name);
            names.insert(format!("{}-{setting}", info.name), what.clone());
            if setting.contains('-') {
                names.insert(setting.clone(), what);
            }
        }
    }
    for face in ed.faces() {
        if let Some(package) = face.package.filter(|p| *p != CORE_PACKAGE) {
            names.insert(face.name.clone(), format!("{package}'s face"));
        }
    }
    for mode in ed.major_modes() {
        if let Some(package) = mode.package.filter(|p| p.as_str() != CORE_PACKAGE) {
            names.insert(mode.name.to_owned(), format!("{package}'s mode"));
        }
    }
    // What the packages' sources export.
    let mut types: BTreeMap<String, String> = BTreeMap::new();
    for (package, src) in sources {
        let package = (*package).to_owned();
        let mut files = Vec::new();
        rust_files(src, &mut files);
        for file in files {
            let text = fs::read_to_string(&file).expect("readable source");
            let (values, exported) = exported(&text);
            // A one-word value (`function`, `heading`) is a name of the core's or a word.
            for value in values.into_iter().filter(|v| v.contains(['-', '/'])) {
                names
                    .entry(value)
                    .or_insert_with(|| format!("{package}'s name"));
            }
            // A type is the package's when its name says so (`VcState`, `HeliaList`):
            // `Output` or `Entry` may be anyone's.
            let prefix = camel(&package);
            for name in exported
                .into_iter()
                .filter(|n| n.starts_with(&prefix) && *n != prefix)
            {
                types.insert(name, format!("{package}'s type"));
            }
        }
    }
    // What the core registers itself is the core's.
    for command in ed.commands() {
        match ed.package_of_command(&command.name) {
            None => {
                names.remove(&command.name);
            }
            Some(package) if package != CORE_PACKAGE => {
                names.insert(command.name.clone(), format!("{package}'s command"));
            }
            Some(_) => {}
        }
    }
    for face in ed.faces().into_iter().filter(|f| f.package.is_none()) {
        names.remove(&face.name);
    }
    for mode in ed.major_modes().into_iter().filter(|m| m.package.is_none()) {
        names.remove(mode.name);
    }
    // The other crates, and what they define themselves.
    let mut outside = Vec::new();
    let mut theirs = BTreeSet::new();
    for dir in OUTSIDE {
        let mut files = Vec::new();
        rust_files(&root.join(dir), &mut files);
        for file in files {
            let path = file.to_string_lossy();
            if path.contains("/tests/") || path.ends_with("/tests.rs") || path.contains("_tests.rs")
            {
                continue;
            }
            let text = fs::read_to_string(&file).expect("readable source");
            let tokens = tokens(&without_tests(&text));
            theirs.extend(defined(&tokens));
            outside.push((file, tokens));
        }
    }
    types.retain(|name, _| !theirs.contains(name));
    let mut found = Vec::new();
    for (file, tokens) in &outside {
        let shown = file
            .strip_prefix(root)
            .unwrap_or(file)
            .display()
            .to_string();
        for (line, s) in &tokens.strings {
            if let Some(what) = names.get(s) {
                found.push(format!("{shown}:{line}: \"{s}\" is {what}"));
            }
        }
        for (line, ident) in &tokens.idents {
            if let Some(what) = types.get(ident) {
                found.push(format!("{shown}:{line}: {ident} is {what}"));
            }
        }
    }
    Found {
        names: names.len(),
        types: types.len(),
        places: found,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scan_sees_strings_and_names_outside_comments() {
        let t = tokens(
            "// \"hidden\" Hidden\nlet a = \"seen\"; /* \"no\" */ let b = r#\"raw \"x\"\"#; \
             let c = 'q'; fn f<'a>() {} Visible",
        );
        let strings: Vec<&str> = t.strings.iter().map(|(_, s)| s.as_str()).collect();
        assert_eq!(strings, ["seen", "raw \"x\""]);
        let idents: Vec<&str> = t.idents.iter().map(|(_, s)| s.as_str()).collect();
        assert!(idents.contains(&"Visible") && !idents.contains(&"Hidden"));
        assert!(!idents.contains(&"q"));
        assert!(defined(&t).contains("f"));
        let kept = without_tests("a\n#[cfg(test)]\nmod tests {\n fn x() { \"b\" }\n}\nc");
        assert_eq!(kept, "a\n\n\n\n\nc");
        let (values, types) = exported("pub const L: &str = \"x-mode\";\npub struct Thing {}\n");
        assert!(values.contains("x-mode") && types.contains("Thing"));
    }
}
