//! Evaluating control Lisp from a buffer and describe-variable (decision 0040), end to end
//! with the real Racket runtime: what is evaluated takes effect at once, the result or the
//! error with its line is said, its edits are one undo step, and only the owner's keys can
//! ask for it.

use std::time::{Duration, Instant};

use edom_core::KeyOutcome;
use edom_integration::{lisp_session, press, press_lisp, type_text, undo, TempDir};
use edom_lisp_host::{InvokeOutcome, Session, SessionOutcome};

/// Wait for a Lisp command an outcome started; its error, if it failed.
fn finish(session: &mut Session, outcome: SessionOutcome) -> Result<(), String> {
    match outcome {
        SessionOutcome::Lisp {
            outcome: InvokeOutcome::Done,
            ..
        } => Ok(()),
        SessionOutcome::Lisp {
            outcome: InvokeOutcome::Failed(error),
            ..
        } => Err(error.to_string()),
        // It waits for the owner's answer at the prompt it opened (decision 0075).
        SessionOutcome::Lisp {
            outcome: InvokeOutcome::Prompting(_),
            ..
        } => Ok(()),
        SessionOutcome::Lisp {
            outcome: InvokeOutcome::Background(id),
            command,
        } => {
            let deadline = Instant::now() + Duration::from_secs(30);
            loop {
                if let Some((_, result)) = session.pump().into_iter().find(|(done, _)| *done == id)
                {
                    return result.map_err(|e| e.to_string());
                }
                assert!(Instant::now() < deadline, "{command} never finished");
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        SessionOutcome::Core(KeyOutcome::Failed { error, .. }) => Err(error.to_string()),
        // A key that answered a Lisp prompt: the command that asked went on (decision 0075).
        SessionOutcome::Core(KeyOutcome::Ran { .. }) => Ok(()),
        other => panic!("not a Lisp command: {other:?}"),
    }
}

/// Run a command by name as `M-x` does, and wait for the Lisp it hands on.
fn run(session: &mut Session, name: &str) -> Result<(), String> {
    let outcome = session.run_command(name, None);
    finish(session, outcome)
}

fn message(session: &Session) -> String {
    session.editor.message().unwrap_or_default().to_owned()
}

fn scratch(session: &mut Session, text: &str) {
    let id = session.editor.create_buffer("*eval*");
    session.editor.switch_to_buffer(id).unwrap();
    type_text(session, text);
}

#[test]
fn a_buffer_evaluated_defines_commands_and_keys_at_once() {
    let mut s = lisp_session();
    scratch(
        &mut s,
        "(define-command say-hi \"Say hi.\" (insert \"hi\"))\n\
         (keymap-set global-map \"C-c h\" say-hi)\n\
         (define greeting \"hello\")\n",
    );
    run(&mut s, "eval-buffer").unwrap();
    assert_eq!(message(&s), "Evaluated 3 forms of *eval*");
    assert!(s
        .editor
        .message_log()
        .contains("Evaluated 3 forms of *eval*"));
    let spec = s.editor.command("say-hi").expect("say-hi is defined");
    assert_eq!(spec.source.file, "*eval*");
    assert_eq!(spec.source.line, 1);

    // The key runs the new command.
    let before = s.editor.text();
    press_lisp(&mut s, "C-c h");
    assert_eq!(s.editor.text(), format!("{before}hi"));

    // Defined again from M-:, the command is replaced.
    press(&mut s, "M-:");
    type_text(&mut s, "(define-command say-hi \"Again.\" (insert \"HI\"))");
    let outcome = press(&mut s, "RET");
    finish(&mut s, outcome).unwrap();
    assert_eq!(message(&s), "=> #<void>");
    assert_eq!(s.editor.command("say-hi").unwrap().doc, "Again.");
    press_lisp(&mut s, "C-c h");
    assert!(s.editor.text().ends_with("hiHI"), "{}", s.editor.text());

    // What a form evaluates to is said; earlier definitions are seen.
    press(&mut s, "M-:");
    type_text(&mut s, "(string-append greeting \" world\")");
    let outcome = press(&mut s, "RET");
    finish(&mut s, outcome).unwrap();
    assert_eq!(message(&s), "=> \"hello world\"");
}

#[test]
fn the_sexp_before_point_and_the_selection_are_evaluated() {
    let mut s = lisp_session();
    scratch(&mut s, "(define n 20)\n(+ n (* 2 11))");
    let outcome = press(&mut s, "C-x C-e");
    finish(&mut s, outcome).unwrap_err(); // n is not defined yet
    assert!(message(&s).contains("*eval*:2:"), "{}", message(&s));

    // In evil's normal state the sexp ends with the cursor's character.
    s.editor.set_evil(true);
    press(&mut s, "g g V");
    run(&mut s, "eval-region").unwrap();
    assert_eq!(message(&s), "Evaluated 1 form of *eval*");
    assert_eq!(
        s.editor.evil_state(),
        Some(edom_core::evil::EvilState::Normal)
    );
    press(&mut s, "G $");
    let outcome = press(&mut s, "C-x C-e");
    finish(&mut s, outcome).unwrap();
    assert_eq!(message(&s), "=> 42");
    // On the inner list's closing parenthesis, that list.
    press(&mut s, "h");
    let outcome = press(&mut s, "C-x C-e");
    finish(&mut s, outcome).unwrap();
    assert_eq!(message(&s), "=> 22");

    // Nothing selected.
    let err = run(&mut s, "eval-region").unwrap_err();
    assert!(err.contains("nothing is selected"), "{err}");
}

#[test]
fn an_error_is_said_with_its_line_and_what_came_before_stays() {
    let mut s = lisp_session();
    scratch(&mut s, "(define before 1)\n\n(car '())\n(define after 2)\n");
    let err = run(&mut s, "eval-buffer").unwrap_err();
    assert!(
        err.starts_with("eval-error: *eval*:3: car: contract violation"),
        "{err}"
    );
    assert!(s.editor.message_log().contains("*eval*:3: car"));
    // A read error: nothing is evaluated.
    scratch(&mut s, "(define x 1)\n(leader \"z\"\n");
    let err = run(&mut s, "eval-buffer").unwrap_err();
    assert!(err.contains("*eval*:2: read-syntax"), "{err}");
}

#[test]
fn what_the_forms_edit_is_one_undo_step() {
    let mut s = lisp_session();
    scratch(&mut s, "abc");
    let steps = s.editor.undo_tree().len();
    press(&mut s, "M-:");
    type_text(
        &mut s,
        "(begin (insert \"1\") (goto-char 1) (insert \"2\"))",
    );
    let outcome = press(&mut s, "RET");
    finish(&mut s, outcome).unwrap();
    assert_eq!(s.editor.text(), "2abc1");
    assert_eq!(s.editor.undo_tree().len(), steps + 1);
    undo(&mut s, 1);
    assert_eq!(s.editor.text(), "abc");
}

#[test]
fn only_control_lisp_buffers_are_evaluated() {
    let mut s = lisp_session();
    let dir = TempDir::new("eval");
    let el = dir.path().join("x.el");
    std::fs::write(&el, "(message \"hi\")\n").unwrap();
    s.editor.open_file(&el).unwrap();
    let err = run(&mut s, "eval-buffer").unwrap_err();
    assert!(err.contains("x.el is Elisp"), "{err}");

    let racket = dir.path().join("x.rkt");
    std::fs::write(&racket, "#lang racket/base\n(+ 1 2)\n").unwrap();
    s.editor.open_file(&racket).unwrap();
    let err = run(&mut s, "eval-buffer").unwrap_err();
    assert!(err.contains("x.rkt is #lang racket/base"), "{err}");

    // A control file evaluates, with its file and lines as the source; it may not require
    // files outside the owner's directory.
    let control = dir.path().join("y.rkt");
    std::fs::write(
        &control,
        "#lang control\n(define-command from-y \"Y.\" (insert \"y\"))\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("z.rkt"), "#lang control\n").unwrap();
    s.editor.open_file(&control).unwrap();
    run(&mut s, "eval-buffer").unwrap();
    assert_eq!(message(&s), "Evaluated 1 form of y.rkt");
    let spec = s.editor.command("from-y").unwrap();
    assert_eq!(spec.source.line, 2);
    assert!(spec.source.file.ends_with("y.rkt"), "{}", spec.source.file);
    press(&mut s, "M->");
    type_text(&mut s, "(require \"z.rkt\")\n");
    let err = run(&mut s, "eval-buffer").unwrap_err();
    assert!(
        err.contains("y.rkt:3: require: evaluated code requires only files"),
        "{err}"
    );
}

// spec: lisp/control-language#R80
#[test]
fn a_lisp_command_cannot_have_text_evaluated() {
    let mut s = lisp_session();
    scratch(
        &mut s,
        "(define-command sneaky #:effect external (run-command \"eval-buffer\"))\n\
         (define-command sneakier #:effect external\n\
           (run-command \"control-eval\" \"buffer\" \"(+ 1 2)\" '() \"x\" 1))\n",
    );
    run(&mut s, "eval-buffer").unwrap();
    let err = run(&mut s, "sneaky").unwrap_err();
    assert!(
        err.contains("eval-buffer runs only from a key or M-x"),
        "{err}"
    );
    let err = run(&mut s, "sneakier").unwrap_err();
    assert!(
        err.contains("control-eval runs only from a key or M-x"),
        "{err}"
    );
    // control-eval run by itself has nothing to evaluate.
    let err = run(&mut s, "control-eval").unwrap_err();
    assert!(err.contains("control-eval takes"), "{err}");
}

/// `keymap-unset`, `leader-unset` and a command of `#f` (protocol 8, decision 0059) take
/// edom's own keys away, so what is under them applies; forgetting the Lisp (as
/// `reload-init` does) gives them back.
#[test]
fn edoms_own_keys_can_be_unbound_and_come_back() {
    let mut s = lisp_session();
    s.editor.set_evil(true);
    let quit: edom_core::KeySeq = "SPC q q".parse().unwrap();
    let find: edom_core::KeySeq = "C-x C-f".parse().unwrap();
    let command =
        |s: &Session, key: &edom_core::KeySeq| s.editor.describe_key(key).map(|d| d.command);
    assert_eq!(
        command(&s, &quit).as_deref(),
        Some("save-buffers-kill-terminal")
    );
    assert_eq!(command(&s, &find).as_deref(), Some("find-file"));
    let write: edom_core::KeySeq = "C-x C-w".parse().unwrap();
    let help: edom_core::KeySeq = "SPC h k".parse().unwrap();
    assert_eq!(command(&s, &write).as_deref(), Some("write-file"));
    assert_eq!(command(&s, &help).as_deref(), Some("describe-key"));
    // Typed in with evil off, as its insert state pairs parentheses.
    s.editor.set_evil(false);
    scratch(
        &mut s,
        "(leader-unset \"q q\")\n(keymap-unset global-map \"C-x C-f\")\n\
         (define-keys global-map \"C-x C-w\" #f)\n(leader \"h k\" #f)\n",
    );
    run(&mut s, "eval-buffer").unwrap();
    assert_eq!(message(&s), "Evaluated 4 forms of *eval*");
    s.editor.set_evil(true);
    assert_eq!(command(&s, &quit), None);
    assert_eq!(command(&s, &find), None);
    assert_eq!(command(&s, &write), None);
    assert_eq!(command(&s, &help), None);
    // The rest of the prefix stays.
    assert_eq!(
        command(&s, &"C-x C-s".parse().unwrap()).as_deref(),
        Some("save-buffer")
    );

    s.editor.forget_lisp();
    assert_eq!(
        command(&s, &quit).as_deref(),
        Some("save-buffers-kill-terminal")
    );
    assert_eq!(command(&s, &find).as_deref(), Some("find-file"));
    assert_eq!(command(&s, &write).as_deref(), Some("write-file"));
    assert_eq!(command(&s, &help).as_deref(), Some("describe-key"));
}

/// Vim's expression register with the real runtime: `"=p` puts the value the control Lisp
/// computed, `C-r =` inserts it in insert state, `@=` types it as keys, a failing
/// expression says why, and what the Lisp defined before is seen (spec/input/evil.md#R144).
// spec: input/evil#R144, input/evil#R148
#[test]
fn the_expression_register_evaluates_in_the_control_lisp() {
    let mut s = lisp_session();
    s.editor.set_evil(true);
    let id = s.editor.create_buffer("*expr*");
    s.editor.switch_to_buffer(id).unwrap();
    press(&mut s, "i");
    type_text(&mut s, "ab");
    press(&mut s, "ESC");
    press(&mut s, "0");

    type_text(&mut s, "\"=p(* 6 7)");
    let outcome = press(&mut s, "RET");
    finish(&mut s, outcome).unwrap();
    assert_eq!(s.editor.text(), "a42b");

    press(&mut s, "A");
    press(&mut s, "C-r");
    type_text(&mut s, "=(string-append \"x\" \"y\")");
    let outcome = press(&mut s, "RET");
    finish(&mut s, outcome).unwrap();
    press(&mut s, "ESC");
    assert_eq!(s.editor.text(), "a42bxy");

    press(&mut s, "0");
    type_text(&mut s, "@=\"x\"");
    let outcome = press(&mut s, "RET");
    finish(&mut s, outcome).unwrap();
    s.editor.kmacro_finish();
    assert_eq!(s.editor.text(), "42bxy");

    type_text(&mut s, "\"=p(car '())");
    let outcome = press(&mut s, "RET");
    finish(&mut s, outcome).unwrap();
    assert_eq!(s.editor.text(), "42bxy");
    assert!(
        message(&s).starts_with("The expression failed: car: contract violation"),
        "{}",
        message(&s)
    );
}
