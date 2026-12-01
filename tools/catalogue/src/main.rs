//! `cargo run -p edom-catalogue` writes the bindings generated from `api/catalogue/*.sexp`
//! (decision 0183); `cargo run -p edom-catalogue -- --check` only says which differ.

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let check = match std::env::args().nth(1).as_deref() {
        None => false,
        Some("--check") => true,
        Some(other) => {
            eprintln!("usage: edom-catalogue [--check]  (not {other:?})");
            return ExitCode::FAILURE;
        }
    };
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let files = match edom_catalogue::generate(&root) {
        Ok(files) => files,
        Err(e) => {
            eprintln!("edom-catalogue: {e}");
            return ExitCode::FAILURE;
        }
    };
    let stale = edom_catalogue::stale(&root, &files);
    if check {
        for path in &stale {
            eprintln!("out of date: {path}");
        }
        return if stale.is_empty() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    for path in &stale {
        if !files.iter().any(|(p, _)| p == path) {
            if let Err(e) = std::fs::remove_file(root.join(path)) {
                eprintln!("edom-catalogue: {path}: {e}");
                return ExitCode::FAILURE;
            }
            println!("removed {path}");
        }
    }
    for (path, text) in &files {
        if stale.contains(path) {
            let full = root.join(path);
            if let Some(dir) = full.parent() {
                if let Err(e) = std::fs::create_dir_all(dir) {
                    eprintln!("edom-catalogue: {}: {e}", dir.display());
                    return ExitCode::FAILURE;
                }
            }
            if let Err(e) = std::fs::write(&full, text) {
                eprintln!("edom-catalogue: {path}: {e}");
                return ExitCode::FAILURE;
            }
            println!("wrote {path}");
        }
    }
    ExitCode::SUCCESS
}
