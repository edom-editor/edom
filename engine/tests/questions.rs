//! A question only the owner answers, through the front end's entry for keys
//! (`Engine::key_at`): a key answers it only if the front end read it after the question
//! became visible plus the question delay, by when it was read, not when the editor got to
//! it (spec/security/principals.md#R89, D56). Skipped, visibly, on a machine with no usable
//! GPU.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use petra::{Engine, KeyChord, KeySeq, Session};

static CLOCK_MS: AtomicU64 = AtomicU64::new(0);
fn clock() -> Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    *START.get_or_init(Instant::now) + Duration::from_millis(CLOCK_MS.load(Ordering::SeqCst))
}

fn engine(name: &str) -> Option<Engine> {
    match Engine::new(Session::headless(edom_dist::editor())) {
        Ok(engine) => Some(engine),
        Err(error) => {
            edom_test_support::skip("gpu", &format!("{name}: {error}"));
            None
        }
    }
}

fn read_at(engine: &mut Engine, keys: &str, at: Instant) {
    let keys: KeySeq = keys.parse().expect("key syntax");
    for chord in keys.chords() {
        engine.key_at(*chord, at);
    }
}

// spec: security/principals#R89, security/grants-trust#R27
#[test]
fn keys_read_before_a_question_do_not_answer_it_however_late_they_are_handled() {
    let Some(mut engine) = engine("keys_read_before_a_question_do_not_answer_it") else {
        return;
    };
    let dir = std::path::Path::new("/edom-read-at-test/project");
    {
        let editor = engine.editor_mut();
        editor.set_monotonic_clock(clock);
        editor.set_question_delay(petra::edom_core::QUESTION_DELAY);
        assert!(!editor.trusted_or_ask(dir, "a test would run its code"));
    }
    // Asked between commands.
    read_at(&mut engine, "C-g", clock());
    assert!(engine.editor().minibuffer().is_some_and(|m| m.owner_only()));
    // Keys the front end read as the question appeared, handled after a stall of the
    // editor's thread longer than the delay: still typed ahead of it.
    let read = clock();
    CLOCK_MS.fetch_add(600, Ordering::SeqCst);
    for c in "session".chars() {
        engine.key_at(KeyChord::char(c), read);
    }
    read_at(&mut engine, "RET", read);
    assert!(
        !engine.editor().is_trusted(dir),
        "a key read before the question answered it"
    );
    assert!(engine.editor().minibuffer().is_some());
    // Read after the delay: the owner's answer.
    read_at(&mut engine, "C-a C-k", clock());
    for c in "session".chars() {
        engine.key_at(KeyChord::char(c), clock());
    }
    read_at(&mut engine, "RET", clock());
    assert!(
        engine.editor().is_trusted(dir),
        "{:?}",
        engine.editor().message()
    );
}
