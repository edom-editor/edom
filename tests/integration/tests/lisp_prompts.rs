//! Prompts that return their answer to the Lisp that asks, interactive arguments, advice's
//! other combinators and depth, mode bodies, choices read back as symbols, lighters and
//! help (decisions 0075 to 0079), end to end with the real Racket runtime and
//! `fixtures/lisp-gaps.rkt` loaded as an init file.

use std::time::{Duration, Instant};

use edom_core::{KeyOutcome, Value};
use edom_integration::{press, repo_root, type_text, undo};
use edom_lisp_host::{HostConfig, InvokeOutcome, Session, SessionOutcome};

const FILE: &str = "tests/integration/fixtures/lisp-gaps.rkt";

fn session() -> Session {
    let root = repo_root();
    let mut config = HostConfig::new(&root);
    config.invoke_budget = Duration::from_secs(30);
    // edom's own Lisp (eval, describe's Lisp half) and the fixture.
    config
        .init_files
        .push(root.join(edom_lisp_host::DEFAULT_INIT));
    config.init_files.push(root.join(FILE));
    let mut s = Session::with_lisp(&config, edom_dist::editor())
        .expect("the Lisp runtime starts (run inside `nix develop`, after `just build-lisp`)");
    s.pump();
    let target = s.editor.create_buffer("*target*");
    s.editor.switch_to_buffer(target).unwrap();
    s
}

fn lisp(outcome: SessionOutcome) -> InvokeOutcome {
    match outcome {
        SessionOutcome::Lisp { outcome, .. } => outcome,
        other => panic!("not a Lisp command: {other:?}"),
    }
}

/// Press `keys`, which run a Lisp command that asks: it waits for the owner, and the
/// prompt is open.
fn ask(s: &mut Session, keys: &str) -> String {
    let outcome = lisp(press(s, keys));
    assert!(
        matches!(outcome, InvokeOutcome::Prompting(_)),
        "{outcome:?}"
    );
    s.editor
        .minibuffer()
        .expect("the prompt is open")
        .prompt()
        .to_owned()
}

fn target_text(s: &Session) -> String {
    let id = s.editor.find_buffer("*target*").unwrap();
    s.editor.buffer(id).unwrap().text()
}

fn input(s: &Session) -> String {
    let buffer = s.editor.minibuffer().expect("a prompt").buffer();
    s.editor.buffer(buffer).unwrap().text()
}

fn message(s: &Session) -> String {
    s.editor.message().unwrap_or_default().to_owned()
}

/// Serve the runtime until `done` holds (or 10 seconds pass).
fn settle(s: &mut Session, done: impl Fn(&Session) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done(s) && Instant::now() < deadline {
        s.send_events();
        s.pump();
        std::thread::sleep(Duration::from_millis(5));
    }
}

// spec: input/minibuffer#R40, lisp/runtime#R30, lisp/runtime#R31
#[test]
fn a_prompt_returns_its_answer_and_input_never_waits_for_it() {
    let mut s = session();
    assert_eq!(ask(&mut s, "C-c q"), "Name: ");
    // The edit before the prompt is there for the owner to see.
    assert_eq!(target_text(&s), "[");
    assert_eq!(input(&s), "A");
    assert_eq!(s.host().unwrap().waiting().len(), 1);

    // Keys go on while the command waits: typing, a native key, and another Lisp command,
    // which runs to its end in the minibuffer while the first still waits.
    type_text(&mut s, "dax");
    press(&mut s, "DEL");
    let other = lisp(press(&mut s, "C-c !"));
    assert_eq!(other, InvokeOutcome::Done);
    assert_eq!(input(&s), "Ada!");
    press(&mut s, "DEL");
    assert_eq!(
        s.host().unwrap().waiting().len(),
        1,
        "the first still waits"
    );

    // RET hands the answer back, and the command goes on within this key.
    press(&mut s, "RET");
    assert!(s.editor.minibuffer().is_none());
    assert_eq!(target_text(&s), "[Ada]");
    assert!(s.host().unwrap().waiting().is_empty());
    // Before and after the prompt: one undo step.
    undo(&mut s, 1);
    assert_eq!(target_text(&s), "");
}

// spec: input/minibuffer#R40, lisp/runtime#R31
#[test]
fn c_g_at_a_lisp_prompt_is_quit_which_condition_case_catches() {
    let mut s = session();
    ask(&mut s, "C-c q");
    press(&mut s, "C-g");
    assert!(s.editor.minibuffer().is_none());
    assert_eq!(message(&s), "Quit");
    assert_eq!(
        target_text(&s),
        "[",
        "what it did before stays, as in Emacs"
    );
    assert!(s.host().unwrap().waiting().is_empty());

    ask(&mut s, "C-c k");
    press(&mut s, "C-g");
    assert_eq!(target_text(&s), "[(quit)");
}

// spec: input/minibuffer#R42
#[test]
fn y_or_n_p_yes_or_no_p_and_read_number() {
    let mut s = session();
    assert_eq!(ask(&mut s, "C-c y"), "Sure? (y or n) ");
    // y answers at once.
    press(&mut s, "y");
    assert_eq!(
        s.editor.minibuffer().unwrap().prompt(),
        "Really? (yes or no) "
    );
    type_text(&mut s, "no");
    press(&mut s, "RET");
    assert_eq!(
        s.editor.minibuffer().unwrap().prompt(),
        "Count (default 3): "
    );
    type_text(&mut s, "x");
    press(&mut s, "RET");
    // Not a number: asked again.
    assert_eq!(
        s.editor.minibuffer().unwrap().prompt(),
        "Count (default 3): "
    );
    press(&mut s, "RET");
    assert_eq!(target_text(&s), "t nil 3");
}

#[test]
fn completing_read_returns_the_candidate_and_interactive_reads_arguments() {
    let mut s = session();
    ask(&mut s, "C-c p");
    let texts: Vec<String> = s
        .editor
        .minibuffer()
        .unwrap()
        .candidates()
        .iter()
        .map(|c| c.text.clone())
        .collect();
    assert_eq!(texts, ["alpha", "beta", "gamma"]);
    type_text(&mut s, "gam");
    press(&mut s, "RET");
    assert_eq!(target_text(&s), "gamma");

    // M-x of a command with arguments reads them as its #:interactive says.
    let outcome = lisp(s.run_command("gap-greet", None));
    assert!(
        matches!(outcome, InvokeOutcome::Prompting(_)),
        "{outcome:?}"
    );
    assert_eq!(s.editor.minibuffer().unwrap().prompt(), "Who: ");
    type_text(&mut s, "Bo");
    press(&mut s, "RET");
    assert_eq!(s.editor.minibuffer().unwrap().prompt(), "Times: ");
    type_text(&mut s, "2");
    press(&mut s, "RET");
    assert_eq!(target_text(&s), "gammaBo,Bo");

    // A pure command may not ask.
    match lisp(press(&mut s, "C-c 0")) {
        InvokeOutcome::Failed(error) => assert!(error.message.contains("local"), "{error}"),
        other => panic!("{other:?}"),
    }
    assert!(s.editor.minibuffer().is_none());
}

#[test]
fn message_returns_its_text() {
    let mut s = session();
    assert_eq!(lisp(press(&mut s, "C-c m")), InvokeOutcome::Done);
    assert_eq!(target_text(&s), "said 1");
    // M-: shows the value of a top-level message.
    s.run_command("eval-expression", None);
    type_text(&mut s, "(message \"hi %s\" 2)");
    press(&mut s, "RET");
    settle(&mut s, |s| message(s).starts_with("=>"));
    assert_eq!(message(&s), "=> \"hi 2\"");
}

// spec: input/settings-hooks-modes#R53
#[test]
fn advice_combinators_and_depth() {
    let mut s = session();
    assert_eq!(lisp(press(&mut s, "C-c v")), InvokeOutcome::Done);
    assert_eq!(target_text(&s), "50 (outer inner) 5 stopped after");

    // :before-while on a native command: it runs only when the advice says so.
    s.editor.set_point(s.editor.current_buffer(), 0).unwrap();
    press(&mut s, "C-f");
    assert_eq!(s.editor.point(), 0);
    press(&mut s, "C-c o");
    press(&mut s, "C-f");
    assert_eq!(s.editor.point(), 1);
}

// spec: input/settings-hooks-modes#R33
#[test]
fn choices_read_back_as_symbols_and_lighters_show_in_the_mode_line() {
    let mut s = session();
    assert_eq!(lisp(press(&mut s, "C-c 5")), InvokeOutcome::Done);
    assert_eq!(target_text(&s), "plain t");

    let buffer = s.editor.current_buffer();
    let gap = |s: &Session| {
        let (lighters, hidden) = s.editor.mode_line_lighters(buffer);
        (lighters.contains(&("gap-mode", "Gap")), hidden)
    };
    assert_eq!(gap(&s), (false, false));
    s.run_command("gap-mode", None);
    assert_eq!(gap(&s), (true, false));
    s.editor
        .set_setting(
            "mode-line-collapse-minor-modes",
            Value::List(vec![Value::Str("gap-mode".into())]),
        )
        .unwrap();
    assert_eq!(gap(&s), (false, true), "hidden behind one \u{2026}");
    s.editor
        .set_setting("mode-line-collapse-minor-modes", Value::Bool(false))
        .unwrap();
}

// spec: input/commands#R71, input/commands#R72
#[test]
fn describe_function_shows_a_lisp_function_and_tab_moves_between_links() {
    let mut s = session();
    let outcome = lisp(s.run_command("describe-function", None));
    assert!(
        matches!(outcome, InvokeOutcome::Prompting(_)),
        "{outcome:?}"
    );
    type_text(&mut s, "gap-value");
    let outcome = press(&mut s, "RET");
    assert!(
        !matches!(outcome, SessionOutcome::Core(KeyOutcome::Failed { .. })),
        "{outcome:?}"
    );
    settle(&mut s, |s| {
        s.editor
            .help_text()
            .is_some_and(|t| t.contains("gap-value"))
    });
    let help = s.editor.help_text().unwrap();
    assert!(
        help.contains("gap-value is a function of the control Lisp."),
        "{help}"
    );
    assert!(help.contains("lisp-gaps.rkt:"), "{help}");
    assert!(
        help.contains(":before-while note-outer (depth -100)"),
        "{help}"
    );

    // A command is described as describe-command does; describe-symbol does settings too.
    let help_buffer = s.editor.find_buffer("*Help*").unwrap();
    s.editor.switch_to_buffer(help_buffer).unwrap();
    s.editor.set_point(help_buffer, 0).unwrap();
    press(&mut s, "TAB");
    let first = s.editor.point();
    assert!(first > 0, "TAB goes to the first link");
    press(&mut s, "S-TAB");
    assert!(
        s.editor.point() >= first,
        "S-TAB from the first wraps to the last"
    );
    press(&mut s, "TAB");
    assert_eq!(
        s.editor.point(),
        first,
        "and TAB from the last to the first"
    );
}
