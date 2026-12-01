//! The Rust binding: the methods of `Ed` that forward to the core, generated into
//! `packages/api/src/ed/gen/GROUP.rs`, one `impl` block per section; and the conformance
//! check of the methods written by hand (model R3).

use std::collections::BTreeMap;
use std::path::Path;

use crate::header;
use crate::model::{Catalogue, Rust};

/// The parameters of a signature (`(&mut self, a: A, b: B) -> R`), split at the commas that
/// are not nested, the receiver first; and what follows them.
pub fn parameters(signature: &str) -> Result<(Vec<String>, String), String> {
    let start = signature
        .find('(')
        .ok_or_else(|| format!("no parameters in {signature:?}"))?;
    let mut depth = 0i32;
    let mut params = Vec::new();
    let mut current = String::new();
    let mut chars = signature[start..].char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        match c {
            '-' if chars.peek().is_some_and(|(_, n)| *n == '>') => {
                chars.next();
                current.push_str("->");
                continue;
            }
            '(' | '<' | '[' | '{' => {
                depth += 1;
                if depth == 1 {
                    continue;
                }
            }
            ')' | '>' | ']' | '}' => {
                depth -= 1;
                if depth == 0 {
                    if !current.trim().is_empty() {
                        params.push(current.trim().to_owned());
                    }
                    let rest = signature[start + i + 1..].trim().to_owned();
                    return Ok((params, rest));
                }
            }
            ',' if depth == 1 => {
                params.push(current.trim().to_owned());
                current.clear();
                continue;
            }
            _ => {}
        }
        current.push(c);
    }
    Err(format!("unbalanced parameters in {signature:?}"))
}

/// The forwarding body of a method with `signature`: `self.core_mut().CORE(a, b)`.
fn forward_body(signature: &str, core: &str) -> Result<String, String> {
    let (params, _) = parameters(signature)?;
    let (receiver, rest) = params
        .split_first()
        .ok_or_else(|| format!("no receiver in {signature:?}"))?;
    let editor = match receiver.as_str() {
        "&self" => "core",
        "&mut self" => "core_mut",
        other => {
            return Err(format!(
                "a forwarded method takes &self or &mut self, not {other}"
            ))
        }
    };
    let args = rest
        .iter()
        .map(|p| {
            let name = p.split(':').next().unwrap_or("").trim();
            let name = name.strip_prefix("mut ").unwrap_or(name);
            if name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !name.is_empty() {
                Ok(name.to_owned())
            } else {
                Err(format!("a forwarded parameter is a name, not {p:?}"))
            }
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(format!("self.{editor}().{core}({})", args.join(", ")))
}

/// `packages/api/src/ed/gen/GROUP.rs` for each group with a forwarded method, and
/// `ed/gen/mod.rs`, as (path, text).
pub fn generate(catalogue: &Catalogue) -> Result<Vec<(String, String)>, String> {
    let mut files = Vec::new();
    let mut modules = Vec::new();
    for group in &catalogue.groups {
        let mut text = String::new();
        for section in &group.sections {
            let mut methods = String::new();
            for op in &section.operations {
                let Rust::Forward {
                    method,
                    signature,
                    core,
                } = &op.rust
                else {
                    continue;
                };
                let body =
                    forward_body(signature, core).map_err(|e| format!("{}: {e}", op.name))?;
                methods.push_str(&crate::doc_comment(&op.doc, "    "));
                methods.push_str(&format!(
                    "    pub fn {method}{signature} {{\n        {body}\n    }}\n\n"
                ));
            }
            if methods.is_empty() {
                continue;
            }
            text.push_str(&crate::doc_comment(&section.doc, ""));
            text.push_str("impl Ed<'_> {\n");
            text.push_str(methods.trim_end_matches('\n'));
            text.push_str("\n}\n\n");
        }
        if text.is_empty() {
            continue;
        }
        let head = format!(
            "{}//! The methods of `Ed` in `api/catalogue/{}.sexp` that forward to the core.\n\n\
             use crate::ed::*;\n\n",
            header("//"),
            group.name
        );
        files.push((
            format!("packages/api/src/ed/gen/{}.rs", group.name),
            head + text.trim_end_matches('\n') + "\n",
        ));
        modules.push(group.name.clone());
    }
    let mut module = header("//");
    module.push_str(
        "//! The methods of `Ed` generated from the catalogue: those that forward to the core\n\
         //! with the same arguments (decision 0183). The methods written by hand are in\n\
         //! `ed/GROUP.rs`.\n\n",
    );
    for name in &modules {
        module.push_str(&format!("mod {name};\n"));
    }
    files.push(("packages/api/src/ed/gen/mod.rs".to_owned(), module));
    Ok(files)
}

/// One public method of `Ed` written by hand: its file (under `packages/api/src`), name and
/// signature with its whitespace collapsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandMethod {
    pub file: String,
    pub method: String,
    pub signature: String,
}

/// A signature as the catalogue writes it: whitespace collapsed, no space inside the
/// parentheses, no comma before the closing one (rustfmt's multi-line form on one line).
pub fn normalize(signature: &str) -> String {
    let collapsed = signature.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed
        .replace("( ", "(")
        .replace(", )", ")")
        .replace(",)", ")")
}

/// Every `pub fn` in an `impl Ed` block of the facade's sources outside `ed/gen/`.
pub fn hand_methods(api_src: &Path) -> Result<Vec<HandMethod>, String> {
    let mut files = Vec::new();
    rust_files(api_src, &mut files)?;
    files.sort();
    let mut found = Vec::new();
    for path in files {
        let rel = path
            .strip_prefix(api_src)
            .map_err(|e| e.to_string())?
            .to_string_lossy()
            .replace('\\', "/");
        if rel.starts_with("ed/gen/") {
            continue;
        }
        let text = std::fs::read_to_string(&path).map_err(|e| format!("{rel}: {e}"))?;
        let lines: Vec<&str> = text.lines().collect();
        let mut in_ed = false;
        let mut i = 0;
        while i < lines.len() {
            let line = lines[i];
            if line.starts_with("impl") {
                in_ed = line.starts_with("impl Ed<") || line.starts_with("impl<'a> Ed<");
            } else if line == "}" {
                in_ed = false;
            }
            let trimmed = line.trim_start();
            if in_ed && trimmed.starts_with("pub fn ") {
                let mut signature = String::new();
                let mut j = i;
                loop {
                    signature.push(' ');
                    signature.push_str(lines[j].trim());
                    if lines[j].trim_end().ends_with('{') || j + 1 == lines.len() {
                        break;
                    }
                    j += 1;
                }
                let signature = normalize(signature.trim().trim_end_matches('{'));
                let rest = &signature["pub fn ".len()..];
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect();
                found.push(HandMethod {
                    file: rel.clone(),
                    signature: rest[name.len()..].trim().to_owned(),
                    method: name,
                });
                i = j;
            }
            i += 1;
        }
    }
    Ok(found)
}

fn rust_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) -> Result<(), String> {
    for entry in std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let path = entry.map_err(|e| e.to_string())?.path();
        if path.is_dir() {
            rust_files(&path, out)?;
        } else if path.extension().is_some_and(|x| x == "rs") {
            out.push(path);
        }
    }
    Ok(())
}

/// What breaks model R3: a public method of `Ed` written by hand that no operation names
/// with that file and signature, and an operation naming a method that is not there.
pub fn conformance(catalogue: &Catalogue, api_src: &Path) -> Result<Vec<String>, String> {
    let found = hand_methods(api_src)?;
    let mut wanted: BTreeMap<&str, (&str, &str, &str)> = BTreeMap::new();
    for op in catalogue.operations() {
        if let Rust::Hand {
            file,
            method,
            signature,
        } = &op.rust
        {
            wanted.insert(method, (file, signature, &op.name));
        }
    }
    let mut problems = Vec::new();
    for m in &found {
        match wanted.remove(m.method.as_str()) {
            None => problems.push(format!(
                "Ed::{} ({}) is in no operation of the catalogue",
                m.method, m.file
            )),
            Some((file, signature, op)) => {
                if file != m.file {
                    problems.push(format!(
                        "{op}: Ed::{} is in {}, the catalogue says {file}",
                        m.method, m.file
                    ));
                }
                if normalize(signature) != m.signature {
                    problems.push(format!(
                        "{op}: Ed::{} is `{}`, the catalogue says `{signature}`",
                        m.method, m.signature
                    ));
                }
            }
        }
    }
    for (method, (file, _, op)) in wanted {
        problems.push(format!("{op}: Ed::{method} is not in {file}"));
    }
    Ok(problems)
}
