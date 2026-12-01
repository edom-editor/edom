//! How many round trips heavy Lisp commands make to the core, and what they cost
//! (decision 0064, docs/design/measurements.md), with the real Racket runtime and
//! `fixtures/round-trips.rkt`.
//!
//! `workloads_are_correct` runs on a small buffer with every test run. The measurement is
//! `measure_round_trips`, ignored by default; run it in release:
//!
//! ```text
//! cargo test --release -p edom-integration --test all -- --ignored --nocapture lisp_round_trips::
//! ```

use std::time::{Duration, Instant};

use edom_core::{Op, TxnSource};
use edom_integration::repo_root;
use edom_lisp_host::{HostConfig, InvokeOutcome, Session, SessionOutcome};

fn session(lines: usize) -> Session {
    session_as(lines, false)
}

/// The fixture loaded as an init file, the owner's, which may make overlays; or as a
/// package.
fn session_as(lines: usize, owner: bool) -> Session {
    let root = repo_root();
    let mut config = HostConfig::new(&root);
    config.invoke_budget = Duration::from_secs(120);
    let fixture = root.join("tests/integration/fixtures/round-trips.rkt");
    if owner {
        config.init_files.push(fixture);
    } else {
        config.packages = vec![fixture];
        // Guarded packages run only in the sandbox (spec/security/principals.md#R70).
        config.sandbox = Some(edom_integration::test_sandbox("round-trips", &[]));
    }
    let mut s = Session::with_lisp(&config, edom_dist::editor())
        .expect("the Lisp runtime starts (run inside `nix develop`, after `just build-lisp`)");
    let text: String = (0..lines)
        .map(|i| format!("line {i:05} of the buffer, forty characters\n"))
        .collect();
    let buffer = s.editor.current_buffer();
    s.editor
        .apply_batch(
            buffer,
            &[Op::Insert { pos: 0, text }],
            TxnSource::Native,
            None,
            None,
        )
        .unwrap();
    s
}

/// One run of `command`: its time, the requests it made and what it said.
fn run(s: &mut Session, command: &str) -> (Duration, u64, String) {
    let before = s.host().expect("a runtime").requests_served();
    let started = Instant::now();
    let outcome = s.run_command(command, None);
    let took = started.elapsed();
    assert!(
        matches!(
            outcome,
            SessionOutcome::Lisp {
                outcome: InvokeOutcome::Done,
                ..
            }
        ),
        "{command}: {outcome:?}"
    );
    let requests = s.host().expect("a runtime").requests_served() - before;
    (
        took,
        requests,
        s.editor.message().unwrap_or_default().to_owned(),
    )
}

#[test]
fn workloads_are_correct() {
    let mut s = session(200);
    let (_, _, said) = run(&mut s, "bench-read-lines");
    assert_eq!(said, "201 lines, 8400 characters");
    let (_, _, said) = run(&mut s, "bench-read-whole");
    assert_eq!(said, "201 lines, 8400 characters");
    let (_, _, said) = run(&mut s, "bench-edit-places");
    assert_eq!(said, "20 edits");
    assert_eq!(s.editor.text().matches('*').count(), 20);
    let (_, _, said) = run(&mut s, "bench-queries");
    assert!(said.starts_with("2000 queries"), "{said}");
}

/// What an overlay a match and a loop of string-match cost in requests (performance round
/// 2). Every `run-command` (an overlay made, its face) forgets point and point-max, so the
/// next search asks for both again: 6 requests a match. Every string-match asked for
/// case-fold-search; now a command reads it once.
// spec: core/text#R49
#[test]
fn overlays_on_matches_and_string_matches_ask_little() {
    let lines = 200;
    let mut s = session_as(lines, true);

    let (_, overlays, said) = run(&mut s, "bench-overlay-matches");
    assert_eq!(said, format!("{lines} overlays"));
    let (_, matches, said) = run(&mut s, "bench-string-matches");
    assert_eq!(said, "100 of 1000 matched", "case-fold-search folds");

    let n = lines as u64;
    println!(
        "{n} overlays: {overlays} requests (were {}); 1,000 string-matches: {matches} \
         requests (were 1000)",
        6 * n + 1
    );
    // Point and point-max after a run-command need the core to answer them (the
    // `positions` field, not in this branch): until then a match costs what it did.
    assert!(overlays <= 6 * n + 1, "{overlays}");
    // case-fold-search, once.
    assert_eq!(matches, 1);
}

#[test]
#[ignore = "a measurement: run in release with --ignored --nocapture"]
fn measure_round_trips() {
    let mut s = session(10_000);
    println!("workload            total ms   requests   us/request");
    for command in [
        "bench-read-lines",
        "bench-read-whole",
        "bench-edit-places",
        "bench-queries",
    ] {
        // The best of three: the first run includes the runtime warming up.
        let mut best: Option<(Duration, u64)> = None;
        for _ in 0..3 {
            let (took, requests, _) = run(&mut s, command);
            if best.is_none_or(|(t, _)| took < t) {
                best = Some((took, requests));
            }
            // Keep the buffer as it was for the next run of the edits.
            while s.editor.text().contains('*') {
                s.editor.undo();
            }
        }
        let (took, requests) = best.expect("ran");
        let per = took.as_secs_f64() * 1e6 / requests.max(1) as f64;
        println!(
            "{command:<18} {:>9.1} {requests:>10} {per:>12.1}",
            took.as_secs_f64() * 1e3
        );
    }
}
