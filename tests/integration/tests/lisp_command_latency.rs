//! What the word commands of the keystroke bench cost from a key, with the real Racket
//! runtime: `upcase-word-at-point` (control Lisp, `C-c u`) and `snake-case-word` (elisp-lite and
//! s.el, `C-c s`), in an empty buffer and in one of 10,000 lines, each after a word typed
//! natively, with a budget long enough that none goes to the background (decision 0118,
//! docs/design/measurements.md). Prints the time of each and the requests it made.
//!
//! ```text
//! cargo test --release -p edom-integration --test all -- --ignored --nocapture lisp_command_latency::
//! ```

use std::time::{Duration, Instant};

use edom_core::{KeyChord, KeySeq, Op, TxnSource};
use edom_integration::repo_root;
use edom_lisp_host::{HostConfig, InvokeOutcome, Session, SessionOutcome};

fn session(lines: usize) -> Session {
    let root = repo_root();
    let mut config = HostConfig::new(&root);
    config.init_files = edom_integration::example_init_files();
    config.invoke_budget = Duration::from_secs(10);
    let mut s = Session::with_lisp(&config, edom_dist::editor())
        .expect("the Lisp runtime starts (run inside `nix develop`, after `just build-lisp`)");
    let line = "The quick brown fox jumps over the lazy dog, twice, and then\n";
    let text = line.repeat(lines);
    let middle = line.chars().count() * (lines / 2);
    let buffer = s.editor.current_buffer();
    s.editor
        .apply_ops(
            buffer,
            &[
                Op::Insert { pos: 0, text },
                Op::SetPoint { pos: middle as u64 },
            ],
            TxnSource::Native,
            None,
        )
        .unwrap();
    s
}

fn percentile(sorted: &[Duration], p: f64) -> f64 {
    let rank = ((p * sorted.len() as f64).ceil() as usize).clamp(1, sorted.len());
    sorted[rank - 1].as_secs_f64() * 1e3
}

/// `rounds` times: type a word natively, then `key`; the key's time and requests.
fn measure(s: &mut Session, key: &str, rounds: usize) -> (Vec<Duration>, Vec<u64>) {
    let seq: KeySeq = key.parse().unwrap();
    let (mut times, mut requests) = (Vec::new(), Vec::new());
    for _ in 0..rounds {
        for c in " hello".chars() {
            s.key(KeyChord::char(c));
        }
        s.pump();
        let before = s.host().unwrap().requests_served();
        let start = Instant::now();
        let mut outcome = None;
        for chord in seq.chords() {
            outcome = Some(s.key(*chord));
        }
        times.push(start.elapsed());
        requests.push(s.host().unwrap().requests_served() - before);
        assert!(
            matches!(
                outcome,
                Some(SessionOutcome::Lisp {
                    outcome: InvokeOutcome::Done,
                    ..
                })
            ),
            "{key}: {outcome:?}"
        );
    }
    (times, requests)
}

#[test]
#[ignore = "a measurement: run in release with --ignored --nocapture"]
fn measure_word_commands() {
    println!("buffer         command           n   p50 ms   p90 ms   p99 ms   max ms  requests");
    for lines in [0, 10_000] {
        let mut s = session(lines);
        // Warm up both commands.
        measure(&mut s, "C-c u", 20);
        measure(&mut s, "C-c s", 20);
        s.host().unwrap().drain_gc_pauses();
        for (key, name) in [
            ("C-c u", "upcase-word-at-point"),
            ("C-c s", "snake-case-word"),
        ] {
            let (mut times, requests) = measure(&mut s, key, 200);
            times.sort_unstable();
            let mut sorted = requests.clone();
            sorted.sort_unstable();
            println!(
                "{:<14} {name:<16} {:>3} {:>8.2} {:>8.2} {:>8.2} {:>8.2}  {}..{}",
                format!("{lines} lines"),
                times.len(),
                percentile(&times, 0.5),
                percentile(&times, 0.9),
                percentile(&times, 0.99),
                times.last().unwrap().as_secs_f64() * 1e3,
                sorted[0],
                sorted.last().unwrap(),
            );
        }
        let gc = s.host().unwrap().drain_gc_pauses();
        let total: u64 = gc.iter().map(|p| p.micros).sum();
        let max = gc.iter().map(|p| p.micros).max().unwrap_or(0);
        println!(
            "{:<14} GC: {} pauses, {:.1} ms in all, longest {:.2} ms",
            format!("{lines} lines"),
            gc.len(),
            total as f64 / 1e3,
            max as f64 / 1e3
        );
    }
}

/// Typing (self-insert, newline, motion) runs native commands only: with edom's own init
/// loaded, the runtime is sent nothing for it, and asked nothing (decision 0118). Counted,
/// not timed.
// spec: lisp/runtime#R56
#[test]
fn native_keys_send_the_runtime_nothing() {
    let mut s = session(1_000);
    s.pump();
    let host = s.host().unwrap();
    let (sent, served) = (host.messages_sent(), host.requests_served());
    for c in "The quick brown fox\njumps over".chars() {
        let chord = match c {
            '\n' => KeyChord::named(edom_core::NamedKey::Return),
            c => KeyChord::char(c),
        };
        assert!(matches!(s.key(chord), SessionOutcome::Core(_)));
        s.pump();
    }
    for key in ["C-b", "C-f", "C-a", "C-e", "C-n", "C-p", "DEL"] {
        let seq: KeySeq = key.parse().unwrap();
        assert!(matches!(s.key(seq.chords()[0]), SessionOutcome::Core(_)));
        s.pump();
    }
    let host = s.host().unwrap();
    assert_eq!(
        host.messages_sent() - sent,
        0,
        "messages sent for native keys"
    );
    assert_eq!(
        host.requests_served() - served,
        0,
        "requests for native keys"
    );
}
