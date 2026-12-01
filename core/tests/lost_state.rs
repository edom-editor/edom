//! Failures that lose or stop keeping the owner's state are shown in edom, not only on
//! standard error (spec/shell/app.md#R115, D43): an app started from the Finder has none.
//! One test in its own binary: the failures wait on one queue for the process.

use std::sync::Arc;

use edom_core::fs::{FsErrorKind, MemOp};
use edom_core::{AfterPrompt, Candidate, Editor, KeyOutcome, KeySeq, MemFs, Prompt};

fn keys(ed: &mut Editor, seq: &str) -> KeyOutcome {
    let seq: KeySeq = seq.parse().unwrap();
    let mut last = KeyOutcome::Pending;
    for chord in seq.chords() {
        last = ed.handle_key(*chord);
    }
    last
}

/// Pick `input` from a prompt whose picks are kept, as the owner would.
fn pick(ed: &mut Editor, input: &str) {
    let candidates = ["alpha", "beta", "gamma"]
        .iter()
        .map(|n| Candidate::new(*n))
        .collect();
    let prompt = Prompt::call("Name: ", |_, _| Ok(AfterPrompt::Done))
        .candidates(candidates)
        .require_match(true)
        .sorted_by_use("names");
    ed.prompt(prompt).unwrap();
    for c in input.chars() {
        keys(ed, &c.to_string());
    }
    keys(ed, "RET");
    assert!(ed.minibuffer().is_none());
}

// spec: shell/app#R115
#[test]
fn a_file_of_the_owners_state_not_written_is_shown_once_in_the_echo_area_and_messages() {
    let fs = Arc::new(MemFs::new());
    fs.add_dir("/state");
    let file = std::path::PathBuf::from("/state/picks");
    let mut ed = Editor::new();
    ed.set_file_system(fs.clone());
    ed.set_picks_file(Some(file.clone())).unwrap();
    // The volume is full: nothing is written.
    fs.fail(MemOp::CreateNew, FsErrorKind::Other);
    pick(&mut ed, "beta");
    ed.picks_flush();
    assert!(fs.file(&file).is_none());
    assert!(ed.show_lost_state());
    let shown = ed.message().unwrap_or_default().to_owned();
    assert!(shown.contains("picks"), "{shown}");
    assert!(shown.contains("/state/picks"), "{shown}");
    assert!(ed.message_log().contains(&shown), "{}", ed.message_log());
    // Said once: the next failure of the same kind is not shown again.
    pick(&mut ed, "gamma");
    ed.picks_flush();
    assert!(!ed.show_lost_state());

    // A failure said before the editor was there (the lock at start) waits for it.
    edom_protocol::log::lost(
        "test-before-the-frame",
        "edom-shell: running without the one-edom lock: test",
        "edom runs without the one-edom lock: test",
    );
    let mut fresh = Editor::new();
    assert!(fresh.show_lost_state());
    assert_eq!(
        fresh.message(),
        Some("edom runs without the one-edom lock: test")
    );
}
