//! MTS criteria 2 to 6 end to end: synthetic keystrokes through the core, the Lisp host and the
//! real Racket runtime, with no window.

use std::time::{Duration, Instant};

use edom_core::{Effect, HandlerKind, TxnSource, GLOBAL_LAYER};
use edom_integration::{lisp_session, press, press_lisp, repo_root, type_text, undo};
use edom_lisp_host::{HostConfig, InvokeOutcome, Session, SessionOutcome};

/// Criterion 2: a command defined in the control Lisp, bound to a key, edits through
/// transactions.
#[test]
fn control_lisp_command_edits_the_buffer_through_a_transaction() {
    let mut session = lisp_session();
    type_text(&mut session, "hello world");
    let log_before = session.editor.log().len();

    press_lisp(&mut session, "C-c u");

    assert_eq!(session.editor.text(), "hello WORLD");
    assert_eq!(session.editor.point(), 11);
    let new = &session.editor.log()[log_before..];
    assert!(!new.is_empty(), "the edit is in the transaction log");
    assert!(new.iter().all(|txn| txn.source == TxnSource::Lisp));
}

/// Criterion 3: a command written in elisp-lite that calls into s.el runs from a key.
#[test]
fn elisp_command_calling_s_el_edits_the_buffer() {
    let mut session = lisp_session();
    type_text(&mut session, "let someLongName");

    press_lisp(&mut session, "C-c s");

    assert_eq!(session.editor.text(), "let some_long_name");
    assert_eq!(session.editor.point(), 18);
}

/// A prefix argument typed with `C-u` reaches a control-Lisp command as its count, and the
/// whole command is still one undo step however many words it converted.
// spec: input/commands#R25
#[test]
fn a_prefix_argument_reaches_a_control_lisp_command() {
    let mut session = lisp_session();
    type_text(&mut session, "one two three four");
    press(&mut session, "C-a");
    let steps = session.editor.undo_tree().len();
    let logged = session.editor.log().len();

    press_lisp(&mut session, "C-u 2 C-c u");

    assert_eq!(session.editor.text(), "ONE TWO three four");
    assert_eq!(session.editor.point(), 7);
    assert_eq!(session.editor.undo_tree().len(), steps + 1);
    assert!(session.editor.log()[logged..]
        .iter()
        .all(|txn| txn.source == TxnSource::Lisp));
    // The argument was used up: the next plain C-c u converts one word. Point is right after
    // TWO, so that is the word, and nothing changes.
    assert_eq!(session.editor.prefix_arg(), None);
    press_lisp(&mut session, "C-c u");
    assert_eq!(session.editor.text(), "ONE TWO three four");

    undo(&mut session, 1);
    assert_eq!(session.editor.text(), "one two three four");
    undo(&mut session, "one two three four".len());
    assert_eq!(session.editor.text(), "");

    // C-u alone is 4, and a count past the last word stops there.
    type_text(&mut session, "a b c d e");
    press(&mut session, "C-a");
    press_lisp(&mut session, "C-u C-c u");
    assert_eq!(session.editor.text(), "A B C D e");
    press_lisp(&mut session, "C-u 9 C-c u");
    assert_eq!(session.editor.text(), "A B C D E");
    undo(&mut session, 1);
    assert_eq!(session.editor.text(), "A B C D e");
    undo(&mut session, 1);
    assert_eq!(session.editor.text(), "a b c d e");
}

/// The same for an elisp-lite command, which reads the argument with `(interactive "p")`.
// spec: input/commands#R25
#[test]
fn a_prefix_argument_reaches_an_elisp_command() {
    let mut session = lisp_session();
    type_text(&mut session, "fooBar bazQux lastOne");
    press(&mut session, "C-a");
    let steps = session.editor.undo_tree().len();

    press_lisp(&mut session, "C-u 2 C-c s");

    assert_eq!(session.editor.text(), "foo_bar baz_qux lastOne");
    assert_eq!(session.editor.point(), 15);
    assert_eq!(session.editor.undo_tree().len(), steps + 1);
    undo(&mut session, 1);
    assert_eq!(session.editor.text(), "fooBar bazQux lastOne");

    // Without an argument: one word, as before.
    press_lisp(&mut session, "C-c s");
    assert_eq!(session.editor.text(), "foo_bar bazQux lastOne");
}

/// Criterion 4: undo reverts edits from the user, the control Lisp and elisp-lite, in order,
/// and each Lisp command is one undo step however many batches it sent.
#[test]
fn undo_reverts_edits_from_all_three_sources_in_order() {
    let mut session = lisp_session();
    type_text(&mut session, "hello world");
    press_lisp(&mut session, "C-c u");
    type_text(&mut session, " fooBar");
    press_lisp(&mut session, "C-c s");
    type_text(&mut session, "!");
    assert_eq!(session.editor.text(), "hello WORLD foo_bar!");

    undo(&mut session, 1);
    assert_eq!(
        session.editor.text(),
        "hello WORLD foo_bar",
        "typed character"
    );
    undo(&mut session, 1);
    assert_eq!(
        session.editor.text(),
        "hello WORLD fooBar",
        "elisp-lite command"
    );
    undo(&mut session, " fooBar".len());
    assert_eq!(session.editor.text(), "hello WORLD", "typed text");
    undo(&mut session, 1);
    assert_eq!(session.editor.text(), "hello world", "control-Lisp command");
    assert_eq!(session.editor.point(), 11);
    undo(&mut session, "hello world".len());
    assert_eq!(session.editor.text(), "");

    // Nothing left: undo reports that instead of failing.
    press(&mut session, "C-/");
    assert_eq!(
        session.editor.message(),
        Some("No further undo information")
    );

    // Redo replays the same steps forward, Lisp edits included.
    for _ in 0.."hello world".len() + 1 {
        press(&mut session, "C-?");
    }
    assert_eq!(session.editor.text(), "hello WORLD");
}

/// Criterion 5: describe-key reports the binding, the command, its effect class and where it
/// was defined, for native, control-Lisp and elisp-lite commands.
// spec: input/keymaps#R50, input/keymaps#R51
#[test]
fn describe_key_reports_binding_command_effect_and_source() {
    let mut session = lisp_session();
    let describe = |session: &Session, keys: &str| {
        session
            .editor
            .describe_key(&keys.parse().unwrap())
            .unwrap_or_else(|| panic!("{keys}"))
    };

    let control = describe(&session, "C-c u");
    assert_eq!(control.command, "upcase-word-at-point");
    assert_eq!(control.layer, GLOBAL_LAYER);
    let spec = control.spec.expect("defined");
    assert_eq!(spec.effect, Effect::Reversible);
    assert_eq!(spec.source.file, "lisp/examples/commands.rkt");
    assert!(spec.doc.contains("upper case"), "{}", spec.doc);
    assert_eq!(
        session.editor.command_kind("upcase-word-at-point"),
        Some(HandlerKind::Remote)
    );
    // The reported line is where the definition really is.
    let source = std::fs::read_to_string(repo_root().join(&spec.source.file)).unwrap();
    let line = source.lines().nth(spec.source.line as usize - 1).unwrap();
    assert!(
        line.contains("define-command upcase-word-at-point"),
        "line {}: {line}",
        spec.source.line
    );

    let elisp = describe(&session, "C-c s");
    assert_eq!(elisp.command, "snake-case-word");
    let spec = elisp.spec.expect("defined");
    assert_eq!(spec.effect, Effect::Reversible);
    assert_eq!(spec.source.file, "lisp/examples/elisp-commands.rkt");
    let source = std::fs::read_to_string(repo_root().join(&spec.source.file)).unwrap();
    let line = source.lines().nth(spec.source.line as usize - 1).unwrap();
    assert!(
        line.contains("snake-case-word"),
        "line {}: {line}",
        spec.source.line
    );

    let native = describe(&session, "C-/");
    assert_eq!(native.command, "undo");
    assert_eq!(
        session.editor.command_kind("undo"),
        Some(HandlerKind::Native)
    );
    assert!(native
        .spec
        .expect("defined")
        .source
        .file
        .starts_with("core/src/"));

    // The interactive command: `C-h k` then the key. The described key must not run.
    type_text(&mut session, "word");
    press(&mut session, "C-h k");
    assert_eq!(
        press(&mut session, "C-c u"),
        SessionOutcome::Core(edom_core::KeyOutcome::Ran {
            command: "describe-key".to_owned()
        })
    );
    assert_eq!(session.editor.text(), "word");
    // In *Help*, its first line what the echo area said before (decision 0055).
    let message = session
        .editor
        .help_text()
        .expect("describe-key shows *Help*");
    for part in [
        "C-c u",
        "upcase-word-at-point",
        "reversible",
        "lisp/examples/commands.rkt:",
        "global",
    ] {
        assert!(message.contains(part), "{part:?} missing from {message:?}");
    }
}

/// Invariant 5: with no budget at all the command goes to the background, typing carries on,
/// and the edit lands on a later pump as one undo step.
// spec: input/commands#R45, input/commands#R46, lisp/runtime#R26
#[test]
fn a_command_over_budget_does_not_block_input() {
    let mut config = HostConfig::new(repo_root());
    config.init_files = edom_integration::example_init_files();
    config.invoke_budget = Duration::ZERO;
    let mut session =
        Session::with_lisp(&config, edom_dist::editor()).expect("the Lisp runtime starts");
    type_text(&mut session, "abc");

    let started = Instant::now();
    let outcome = press(&mut session, "C-c u");
    let elapsed = started.elapsed();
    let SessionOutcome::Lisp {
        outcome: InvokeOutcome::Background(id),
        ..
    } = outcome
    else {
        panic!("expected the command to go to the background, got {outcome:?}");
    };
    edom_test_support::timing_assert!(
        elapsed < Duration::from_millis(250),
        "dispatch took {elapsed:?}"
    );
    assert_eq!(session.background_commands().len(), 1);

    let deadline = Instant::now() + Duration::from_secs(30);
    let result = loop {
        if let Some((_, result)) = session.pump().into_iter().find(|(done, _)| *done == id) {
            break result;
        }
        assert!(
            Instant::now() < deadline,
            "the background command never finished"
        );
        std::thread::sleep(Duration::from_millis(1));
    };
    assert_eq!(result, Ok(()));
    assert_eq!(session.editor.text(), "ABC");
    assert!(session.background_commands().is_empty());

    type_text(&mut session, "d");
    undo(&mut session, 2);
    assert_eq!(session.editor.text(), "abc");
}
