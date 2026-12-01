//! Who may make an `OwnerProof` (spec/security/principals.md#R75): the front end's input
//! events, made in `core/src/principal/who.rs`, and the Lisp host for the owner's
//! runtime's connection. The compiler keeps the first in its module; this checks the
//! one public door, `OwnerProof::owner_runtime`, across the workspace's sources.

use std::path::{Path, PathBuf};

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if path.is_dir() {
            if !matches!(
                name.as_ref(),
                "target" | "third_party" | ".git" | "compiled"
            ) {
                rust_files(&path, out);
            }
        } else if name.ends_with(".rs") {
            out.push(path);
        }
    }
}

// spec: security/principals#R75
#[test]
fn only_the_lisp_host_proves_the_owners_runtime() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    for dir in [
        "core",
        "lisp-host",
        "engine",
        "shell",
        "packages",
        "tests",
        "bench",
    ] {
        rust_files(&root.join(dir), &mut files);
    }
    let allowed = [
        // The door itself, and its own tests.
        "core/src/principal/who.rs",
        // The owner's runtime's connection (R69): the one caller.
        "lisp-host/src/host.rs",
        // This check.
        "core/tests/owner_proof.rs",
    ];
    let mut callers = Vec::new();
    for file in &files {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        if !text.contains("owner_runtime()") {
            continue;
        }
        let shown = file
            .strip_prefix(&root)
            .unwrap_or(file)
            .to_string_lossy()
            .into_owned();
        // Tests may stand for the runtime: they prove nothing to the running editor.
        let test = shown.contains("/tests/") || shown.ends_with("_tests.rs");
        if !allowed.contains(&shown.as_str()) && !test {
            callers.push(shown);
        }
    }
    assert!(
        callers.is_empty(),
        "OwnerProof::owner_runtime called from {callers:?}"
    );
    // And the front end's proof is made in one module only: `OwnerProof::input` is private
    // there, so naming it elsewhere does not compile; nothing else makes one.
    let who = std::fs::read_to_string(root.join("core/src/principal/who.rs")).unwrap();
    assert!(who.contains("    fn input(event: InputEvent, at: Instant) -> OwnerProof"));
}

/// Work the core runs later for a principal it kept (`Editor::run_command_as`) holds the
/// owner's proof read again, never the key's that made it: an owner-only command it runs is
/// refused, and the command it runs sees the owner, not a key (spec/security/
/// principals.md#R91, D58). The front end's own menu entry still runs one.
// spec: security/principals#R91
#[test]
fn work_the_core_runs_later_for_the_owner_holds_a_replayed_proof() {
    use std::sync::{Arc, Mutex};
    let mut ed = edom_core::Editor::new();
    let kept: Arc<Mutex<Option<edom_core::principal::Principal>>> = Arc::new(Mutex::new(None));
    let keep = kept.clone();
    ed.define_command(
        edom_core::Command::new(
            "keep-principal",
            edom_core::Effect::Pure,
            "",
            edom_core::here!(),
        )
        .run(move |ed, _| {
            *keep.lock().unwrap() = Some(ed.principal().clone());
            Ok(())
        }),
    );
    ed.bind_key("global", &"C-c k".parse().unwrap(), "keep-principal")
        .unwrap();
    for c in ["C-c", "k"] {
        let keys: edom_core::KeySeq = c.parse().unwrap();
        for chord in keys.chords() {
            ed.handle_key(*chord);
        }
    }
    let principal = kept
        .lock()
        .unwrap()
        .clone()
        .expect("kept by the key's command");
    assert!(principal.is_owner_at_front_end(), "{principal:?}");
    // Run later with what was kept: the owner, read again.
    *kept.lock().unwrap() = None;
    ed.run_command_as(principal.clone(), "keep-principal", None, Vec::new());
    let later = kept.lock().unwrap().clone().expect("run later");
    assert!(
        !later.is_owner_at_front_end() && later.is_owner(),
        "work run later held the key's proof: {later:?}"
    );
    // An owner-only command run later with it is refused, and opens no question.
    ed.run_command_as(principal, "trust-directory", None, Vec::new());
    assert!(
        ed.minibuffer().is_none(),
        "trust-directory ran for a kept key: {:?}",
        ed.minibuffer().map(|m| m.prompt().to_owned())
    );
    // The front end's menu runs it: its event is now.
    ed.run_command("trust-directory", None);
    assert!(ed.minibuffer().is_some(), "{:?}", ed.message());
}
