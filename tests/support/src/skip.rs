//! Skips. A test that needs what this machine may lack (a GPU adapter, a program on PATH)
//! asks here, and either runs or skips through [`skip`], so that skipping is one policy:
//!
//! - It says so on stderr: `SKIPPED <test> (<kind>): <why>`.
//! - `EDOM_REQUIRE=gpu,jj,...` (or `all`) makes a skip of those kinds a failure, so that
//!   a run that should have had the tool cannot pass by skipping (`just test-tools`, CI).
//! - `EDOM_SKIP_LOG=<file>` appends a line per skip (`binary`, kind, test, why, tab
//!   separated), from which `just` prints how many each test binary skipped.

use std::io::Write;
use std::path::PathBuf;

/// What a test may need that a machine may not have, as `EDOM_REQUIRE` names it.
pub const KINDS: &[&str] = &[
    "gpu",
    "jj",
    "git",
    "rg",
    "agda",
    "lake",
    "helia",
    "direnv",
    "rust-analyzer",
    "sqlite3",
    // latexmk or tectonic, for a real LaTeX build (packages/latex).
    "tex",
    "zsh",
    "network",
    "racket",
    // /usr/bin/sandbox-exec, and a profile it applies (SEC-0108).
    "sandbox",
    // The owner's configuration, named by EDOM_OWNER_CONFIG.
    "owner-config",
    // A host reached by a real ssh, with edom-ptyd installed there, named by
    // EDOM_TEST_SSH_HOST: only when the owner opts in (spec/platform/remote-files.md).
    "ssh-host",
];

/// Whether `EDOM_REQUIRE` asks for `kind` (or for `all`).
pub fn required(kind: &str) -> bool {
    std::env::var("EDOM_REQUIRE").is_ok_and(|list| {
        list.split(',')
            .map(str::trim)
            .any(|k| k == kind || k == "all")
    })
}

/// Skip the running test because `kind` is missing: say why, log it, and return, unless
/// `EDOM_REQUIRE` names `kind`, when it fails instead. The caller returns after it.
pub fn skip(kind: &str, why: &str) {
    assert!(KINDS.contains(&kind), "an unknown kind of skip: {kind}");
    let current = std::thread::current();
    let test = current.name().unwrap_or("a test");
    if required(kind) {
        panic!("{test} cannot run: {why} (EDOM_REQUIRE has {kind})");
    }
    eprintln!("SKIPPED {test} ({kind}): {why}");
    if let Some(log) = std::env::var_os("EDOM_SKIP_LOG") {
        let line = skip_log_line(&binary(), kind, test, why);
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
        {
            // One write per line, appended: lines from tests in parallel stay whole.
            let _ = file.write_all(line.as_bytes());
        }
    }
}

/// A line of the skip log.
pub fn skip_log_line(binary: &str, kind: &str, test: &str, why: &str) -> String {
    let clean = |s: &str| s.replace(['\t', '\n'], " ");
    format!(
        "{}\t{}\t{}\t{}\n",
        clean(binary),
        clean(kind),
        clean(test),
        clean(why)
    )
}

/// The running test binary's name without cargo's hash (`all`, `edom_core`).
fn binary() -> String {
    let exe = std::env::current_exe().ok();
    let name = exe
        .as_ref()
        .and_then(|e| e.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let crate_dir = std::env::var("CARGO_PKG_NAME").unwrap_or_default();
    let stem = match name.rsplit_once('-') {
        Some((stem, hash)) if hash.chars().all(|c| c.is_ascii_hexdigit()) => stem.to_owned(),
        _ => name,
    };
    if crate_dir.is_empty() {
        stem
    } else {
        format!("{crate_dir}/{stem}")
    }
}

/// `program` on PATH (or the path itself, when it has a slash and is a file), or a skip of
/// `kind` and `None` when it is not there.
pub fn tool(kind: &str, program: &str) -> Option<PathBuf> {
    let found = if program.contains('/') {
        let path = PathBuf::from(program);
        path.is_file().then_some(path)
    } else {
        std::env::var_os("PATH").and_then(|paths| {
            std::env::split_paths(&paths)
                .map(|d| d.join(program))
                .find(|p| p.is_file())
        })
    };
    if found.is_none() {
        skip(kind, &format!("{program} is not on PATH"));
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_keeps_one_line_per_skip() {
        assert_eq!(
            skip_log_line("core/all", "jj", "vc::a", "no\tjj\n"),
            "core/all\tjj\tvc::a\tno jj \n"
        );
    }

    #[test]
    fn every_kind_is_known() {
        assert!(KINDS.contains(&"gpu"));
        let got = std::panic::catch_unwind(|| skip("printer", "no printer"));
        assert!(got.is_err());
    }
}
