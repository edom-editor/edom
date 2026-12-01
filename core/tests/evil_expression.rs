//! Vim's expression register (spec/input/evil.md R144 to R150): `"=` before a put, `@=`
//! and `C-r =` read an expression, the control Lisp evaluates it, and its value is put,
//! typed or inserted. The test is the Lisp: it takes the invocation of
//! `control-eval-register` and answers with `evil-expression-value`, as
//! `lisp/init/eval.rkt` does (tests/integration has the real runtime).

use edom_core::principal::Principal;
use std::cell::Cell;

use edom_core::evil::expression::{
    CONTROL_EVAL_REGISTER, EXPRESSION_EVAL, EXPRESSION_VALUE, VALUE_MAX,
};
use edom_core::{
    error_kind, AfterPrompt, CommandSpec, Editor, Effect, KeyChord, KeyOutcome, Op, Prompt,
    SourceLoc, TxnSource, Value, REMOTE_CONTROL,
};

/// edom's own Lisp, which defines `control-eval-register`.
const EDOM_LISP: &str = "/edom/lisp/init/eval.rkt";
/// A guarded package.
const PKG: &str = "/home/me/pkg/guarded.el";

fn lisp_command(ed: &mut Editor, name: &str, package: &str) {
    ed.define_lisp_command(
        CommandSpec {
            name: name.to_owned(),
            effect: Effect::External,
            doc: String::new(),
            source: SourceLoc {
                file: package.to_owned(),
                line: 1,
            },
        },
        package.to_owned(),
    );
}

thread_local! {
    /// What the test added to real time, on its own thread.
    static LATER_MS: Cell<u64> = const { Cell::new(0) };
}

/// The test's monotonic clock: real time plus what the test adds.
fn clock() -> std::time::Instant {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    *START.get_or_init(std::time::Instant::now)
        + std::time::Duration::from_millis(LATER_MS.with(Cell::get))
}

fn advance(ms: u64) {
    LATER_MS.with(|later| later.set(later.get() + ms));
}

/// An editor in evil's normal state whose buffer holds `text`, point at `point`, with the
/// control Lisp's `control-eval-register` defined (the runtime is up).
fn evil(text: &str, point: usize) -> Editor {
    let mut ed = Editor::new();
    if !text.is_empty() {
        let insert = Op::Insert {
            pos: 0,
            text: text.to_owned(),
        };
        ed.apply_ops(1, &[insert], TxnSource::Native, None).unwrap();
    }
    ed.set_point(1, point).unwrap();
    ed.set_evil(true);
    ed.set_monotonic_clock(clock);
    ed.set_owner_packages([EDOM_LISP.to_owned()]);
    lisp_command(&mut ed, CONTROL_EVAL_REGISTER, EDOM_LISP);
    lisp_command(&mut ed, "pkg-command", PKG);
    ed
}

/// Each character a key; `<...>` a chord by name; a line break `RET`.
fn chords(keys: &str) -> Vec<KeyChord> {
    let mut out = Vec::new();
    let mut rest = keys;
    while let Some(c) = rest.chars().next() {
        if c == '<' {
            if let Some(close) = rest.find('>') {
                if let Ok(chord) = rest[1..close].parse() {
                    out.push(chord);
                    rest = &rest[close + 1..];
                    continue;
                }
            }
        }
        out.push(match c {
            '\n' => "RET".parse().unwrap(),
            c => KeyChord::char(c),
        });
        rest = &rest[c.len_utf8()..];
    }
    out
}

fn feed(ed: &mut Editor, keys: &str) -> KeyOutcome {
    let mut last = KeyOutcome::Pending;
    for chord in chords(keys) {
        last = ed.handle_key(chord);
    }
    last
}

/// The expression the core handed to the control Lisp, and its number.
fn sent(outcome: KeyOutcome) -> (i64, String) {
    match outcome {
        KeyOutcome::Remote(inv) if inv.command == CONTROL_EVAL_REGISTER => {
            match inv.args.as_slice() {
                [Value::Int(nonce), Value::Str(text)] => (*nonce, text.clone()),
                other => panic!("arguments {other:?}"),
            }
        }
        other => panic!("no evaluation: {other:?}"),
    }
}

/// The Lisp answers: `control-eval-register` runs `evil-expression-value`.
fn answer(ed: &mut Editor, args: Vec<Value>) -> Result<(), edom_core::WireError> {
    answer_as(ed, CONTROL_EVAL_REGISTER, None, args)
}

fn answer_as(
    ed: &mut Editor,
    caller: &str,
    principal: Option<&str>,
    args: Vec<Value>,
) -> Result<(), edom_core::WireError> {
    let buffer = ed.current_buffer();
    ed.run_command_for_invoke_by(
        7,
        (caller, Effect::External),
        principal.map_or(Principal::EDOM, Principal::named),
        buffer,
        EXPRESSION_VALUE,
        None,
        args,
        false,
    )
    .map(|_| ())
}

fn value(ed: &mut Editor, nonce: i64, text: &str) {
    answer(ed, vec![Value::Int(nonce), Value::Str(text.to_owned())]).unwrap();
}

fn input(ed: &Editor) -> String {
    let minibuffer = ed.minibuffer().expect("a prompt");
    ed.buffer(minibuffer.buffer()).unwrap().text()
}

/// `"=` then `p` reads the expression in the prompt `=`, sends it, and puts the value
/// after the cursor when it comes; `P` before it; a count repeats it; the editor goes on
/// meanwhile.
// spec: input/evil#R144
#[test]
fn quote_equals_puts_the_value_of_an_expression() {
    let mut ed = evil("ab", 0);
    feed(&mut ed, "\"=p");
    let prompt = ed.minibuffer().expect("the prompt =");
    assert_eq!(prompt.prompt(), "=");
    // Typed at once: the owner's own key opened it.
    let (nonce, text) = sent(feed(&mut ed, "(* 6 7)\n"));
    assert_eq!(text, "(* 6 7)");
    assert!(ed.minibuffer().is_none());
    assert_eq!(ed.text(), "ab", "nothing is put before the value comes");
    value(&mut ed, nonce, "42");
    assert_eq!(ed.text(), "a42b");
    // The register is not left behind: `p` puts the unnamed register again.
    assert_eq!(ed.evil_get_register('=').ok().flatten(), None);

    let mut ed = evil("ab", 1);
    feed(&mut ed, "\"=2P");
    let (nonce, _) = sent(feed(&mut ed, "\"x\"\n"));
    value(&mut ed, nonce, "x");
    assert_eq!(ed.text(), "axxb");

    // A value that ends with a line break is lines.
    let mut ed = evil("one\ntwo", 0);
    feed(&mut ed, "\"=p");
    let (nonce, _) = sent(feed(&mut ed, "\"mid\\n\"\n"));
    value(&mut ed, nonce, "mid\n");
    assert_eq!(ed.text(), "one\nmid\ntwo");
}

/// `C-r =` in insert state inserts the value at point, and it is part of the insert.
// spec: input/evil#R144
#[test]
fn ctrl_r_equals_inserts_the_value_in_insert_state() {
    let mut ed = evil("ab", 1);
    feed(&mut ed, "i<C-r>=");
    assert_eq!(
        ed.minibuffer().map(|m| m.prompt().to_owned()),
        Some("=".into())
    );
    let (nonce, _) = sent(feed(&mut ed, "(+ 1 2)\n"));
    value(&mut ed, nonce, "3");
    assert_eq!(ed.text(), "a3b");
    feed(&mut ed, "z<ESC>");
    assert_eq!(ed.text(), "a3zb");
}

/// `@=` types the value as keys, as `@a` types a register's text.
// spec: input/evil#R144
#[test]
fn at_equals_types_the_value_as_keys() {
    let mut ed = evil("one two three", 0);
    feed(&mut ed, "@=");
    let (nonce, _) = sent(feed(&mut ed, "\"dw\"\n"));
    value(&mut ed, nonce, "dw");
    ed.kmacro_finish();
    assert_eq!(ed.text(), "two three");
}

/// `C-r =` in a prompt lends the prompt's line to the expression: RET evaluates it and
/// gives the line back, with the value inserted where point was; C-g gives it back as it
/// was, and the prompt stays.
// spec: input/evil#R144
#[test]
fn ctrl_r_equals_in_a_prompt_reads_the_expression_in_its_line() {
    let mut ed = evil("text", 0);
    ed.prompt(Prompt::call("Name: ", |_, _| Ok(AfterPrompt::Done)))
        .unwrap();
    // Past the delay of a prompt no key of the owner's opened.
    advance(1_000);
    feed(&mut ed, "ab<C-r>=");
    assert_eq!(ed.minibuffer().unwrap().prompt(), "=");
    assert_eq!(input(&ed), "");
    let (nonce, text) = sent(feed(&mut ed, "(+ 1 1)\n"));
    assert_eq!(text, "(+ 1 1)");
    assert_eq!(ed.minibuffer().unwrap().prompt(), "Name: ");
    assert_eq!(input(&ed), "ab");
    value(&mut ed, nonce, "2");
    assert_eq!(input(&ed), "ab2");
    // Left with C-g: the line as it was, the prompt open.
    feed(&mut ed, "<C-r>=zz<C-g>");
    assert_eq!(ed.minibuffer().unwrap().prompt(), "Name: ");
    assert_eq!(input(&ed), "ab2");
}

/// The expression fails: the echo area says why, and nothing is put.
// spec: input/evil#R148
#[test]
fn a_failing_expression_says_why_and_puts_nothing() {
    let mut ed = evil("ab", 0);
    feed(&mut ed, "\"=p");
    let (nonce, _) = sent(feed(&mut ed, "(car '())\n"));
    answer(
        &mut ed,
        vec![
            Value::Int(nonce),
            Value::nil(),
            Value::Str("car: contract violation".into()),
        ],
    )
    .unwrap();
    assert_eq!(ed.text(), "ab");
    assert_eq!(
        ed.message(),
        Some("The expression failed: car: contract violation")
    );
}

/// Without the runtime the register says so at once; when the runtime goes while the
/// value is awaited, so does the echo area.
// spec: input/evil#R149
#[test]
fn without_the_runtime_the_expression_register_says_so() {
    let mut ed = evil("ab", 0);
    ed.remove_command(CONTROL_EVAL_REGISTER);
    match feed(&mut ed, "\"=") {
        KeyOutcome::Failed { error, .. } => assert_eq!(error.kind, "no-lisp"),
        other => panic!("{other:?}"),
    }
    assert!(ed
        .message()
        .unwrap()
        .contains("needs the control Lisp, which is not running"));
    assert!(ed.minibuffer().is_none());

    let mut ed = evil("ab", 0);
    feed(&mut ed, "\"=p");
    let (nonce, _) = sent(feed(&mut ed, "1\n"));
    ed.forget_lisp();
    assert_eq!(
        ed.message(),
        Some("The Lisp runtime stopped: the expression was not evaluated")
    );
    lisp_command(&mut ed, CONTROL_EVAL_REGISTER, EDOM_LISP);
    value(&mut ed, nonce, "1");
    assert_eq!(ed.text(), "ab");
}

/// C-g forgets the expression being evaluated: its value, when it comes, is not used. A
/// value that comes after 10 s is not used either.
// spec: input/evil#R147
#[test]
fn c_g_or_a_late_value_puts_nothing() {
    let mut ed = evil("ab", 0);
    feed(&mut ed, "\"=p");
    let (nonce, _) = sent(feed(&mut ed, "(sleep 9)\n"));
    feed(&mut ed, "<C-g>");
    value(&mut ed, nonce, "late");
    assert_eq!(ed.text(), "ab");

    feed(&mut ed, "\"=p");
    let (nonce, _) = sent(feed(&mut ed, "(sleep 11)\n"));
    advance(11_000);
    value(&mut ed, nonce, "late");
    assert_eq!(ed.text(), "ab");
    assert!(ed.message().unwrap().contains("came too late"));
}

/// A value is at most 64 KiB; one longer is not used.
// spec: input/evil#R146
#[test]
fn a_value_over_64_kib_is_not_used() {
    let mut ed = evil("ab", 0);
    feed(&mut ed, "\"=p");
    let (nonce, _) = sent(feed(&mut ed, "(make-string 70000 #\\a)\n"));
    value(&mut ed, nonce, &"a".repeat(VALUE_MAX + 1));
    assert_eq!(ed.text(), "ab");
    assert!(ed.message().unwrap().contains("longer than 64 KiB"));
}

/// Only the owner's control-eval-register answers, with the number it was given: another
/// number, a guarded package's command, remote control are refused or ignored.
// spec: input/evil#R145
#[test]
fn only_the_owners_lisp_answers_with_the_number_it_was_given() {
    let mut ed = evil("ab", 0);
    feed(&mut ed, "\"=p");
    let (nonce, _) = sent(feed(&mut ed, "1\n"));
    // Another number: ignored.
    value(&mut ed, nonce.wrapping_add(1), "x");
    assert_eq!(ed.text(), "ab");
    // A guarded package's command: refused.
    let refused = answer_as(
        &mut ed,
        "pkg-command",
        None,
        vec![Value::Int(nonce), Value::Str("evil".into())],
    )
    .unwrap_err();
    assert_eq!(refused.kind, error_kind::EFFECT_DENIED);
    let refused = answer_as(
        &mut ed,
        CONTROL_EVAL_REGISTER,
        Some(REMOTE_CONTROL),
        vec![Value::Int(nonce), Value::Str("evil".into())],
    )
    .unwrap_err();
    assert_eq!(refused.kind, error_kind::EFFECT_DENIED);
    // Run from a key: refused.
    assert!(matches!(
        ed.run_command_with_args(
            EXPRESSION_VALUE,
            None,
            vec![Value::Int(nonce), Value::Str("x".into())]
        ),
        KeyOutcome::Failed { .. }
    ));
    assert_eq!(ed.text(), "ab");
    // The owner's answer still comes.
    value(&mut ed, nonce, "1");
    assert_eq!(ed.text(), "a1b");
}

/// Nobody but the owner's keys reads an expression: a guarded package or remote control
/// running the commands is refused; the prompt's action runs only for the prompt; a
/// password prompt never takes C-r =; a macro played from the kill ring may not use it.
// spec: input/evil#R145
#[test]
fn only_the_owners_keys_use_the_expression_register() {
    let mut ed = evil("ab", 0);
    for (caller, principal) in [
        ("pkg-command", None),
        (CONTROL_EVAL_REGISTER, Some(REMOTE_CONTROL)),
    ] {
        let buffer = ed.current_buffer();
        let refused = ed
            .run_command_for_invoke_by(
                3,
                (caller, Effect::External),
                principal.map_or(Principal::EDOM, Principal::named),
                buffer,
                EXPRESSION_EVAL,
                None,
                vec![Value::Str("(delete-file \"x\")".into())],
                false,
            )
            .unwrap_err();
        assert_eq!(refused.kind, error_kind::EFFECT_DENIED, "{caller}");
    }
    // Not from M-x with a text of its own: no prompt = read it.
    assert!(matches!(
        ed.run_command_with_args(EXPRESSION_EVAL, None, vec![Value::Str("1".into())]),
        KeyOutcome::Failed { .. }
    ));
    // A password prompt.
    ed.prompt(Prompt::call("Password: ", |_, _| Ok(AfterPrompt::Done)).secret())
        .unwrap();
    advance(1_000);
    assert!(matches!(feed(&mut ed, "<C-r>="), KeyOutcome::Failed { .. }));
    assert_eq!(ed.minibuffer().unwrap().prompt(), "Password: ");
    feed(&mut ed, "<C-g>");
    // A macro played from the kill ring (a guarded package's kill may be there).
    ed.kill_new("\"=p".to_owned());
    feed(&mut ed, "@\"");
    ed.kmacro_finish();
    assert!(ed.minibuffer().is_none(), "no prompt = opened");
    assert!(
        ed.message()
            .unwrap_or_default()
            .contains("kill ring or the pasteboard"),
        "{:?}",
        ed.message()
    );
    assert_eq!(ed.text(), "ab");
}

/// Naming `=` for a command that writes fails before the buffer changes.
// spec: input/evil#R150
#[test]
fn the_expression_register_is_read_only() {
    let mut ed = evil("ab", 0);
    assert!(matches!(feed(&mut ed, "\"=yy"), KeyOutcome::Failed { .. }));
    assert!(ed.message().unwrap().contains("Register = is read-only"));
    assert_eq!(ed.text(), "ab");
}

/// Keys a macro plays, as the shell plays them: whether one of them sent an expression.
fn play_sends_expression(ed: &mut Editor) -> bool {
    let mut sent = false;
    while let Some((chord, ours)) = ed.kmacro_next_key() {
        let outcome = ed.handle_key(chord);
        if matches!(&outcome, KeyOutcome::Remote(inv) if inv.command == CONTROL_EVAL_REGISTER) {
            sent = true;
        }
        if ours {
            ed.kmacro_after_key(edom_core::kmacro::KmacroFed::of_core(&outcome));
        }
    }
    sent
}

/// `C-r =` in a prompt's line typed by a macro (or `.`) is not evaluated: the playback
/// stops there, as at the prompt `=` (spec/input/evil.md D-E2).
// spec: input/evil#R152
#[test]
fn a_macro_does_not_evaluate_an_expression_typed_into_a_prompt() {
    let mut ed = evil("text", 0);
    ed.evil_set_register('a', ":\u{12}=(delete-directory \"~/x\" t)\r")
        .unwrap();
    feed(&mut ed, "@a");
    assert!(!play_sends_expression(&mut ed), "the macro evaluated Lisp");
    let said = ed.message().unwrap_or_default().to_owned();
    assert!(said.contains("expression"), "{said}");
    // The owner's own keys still evaluate it.
    let mut ed = evil("text", 0);
    ed.prompt(Prompt::call("Name: ", |_, _| Ok(AfterPrompt::Done)))
        .unwrap();
    advance(1_000);
    feed(&mut ed, "<C-r>=");
    let (_, text) = sent(feed(&mut ed, "(+ 1 1)\n"));
    assert_eq!(text, "(+ 1 1)");
}

/// A value that comes after the owner went on is not used somewhere else: `@=`'s is not
/// typed once he entered insert state, and `C-r =`'s is not inserted once the insert visit
/// ended (spec/input/evil.md D-E1).
// spec: input/evil#R151
#[test]
fn a_late_value_is_not_used_where_the_owner_went() {
    let mut ed = evil("one two three", 0);
    feed(&mut ed, "@=");
    let (nonce, _) = sent(feed(&mut ed, "\"dw\"\n"));
    feed(&mut ed, "i");
    value(&mut ed, nonce, "dw");
    ed.kmacro_finish();
    assert_eq!(ed.text(), "one two three");
    let said = ed.message().unwrap_or_default().to_owned();
    assert!(said.contains("came after you went on"), "{said}");

    let mut ed = evil("ab", 0);
    feed(&mut ed, "i");
    let (nonce, _) = sent(feed(&mut ed, "<C-r>=(+ 1 1)\n"));
    feed(&mut ed, "<ESC>");
    value(&mut ed, nonce, "2");
    assert_eq!(ed.text(), "ab");
    let said = ed.message().unwrap_or_default().to_owned();
    assert!(said.contains("came after you went on"), "{said}");
}

/// `C-g` in any prompt forgets a value awaited, as `keyboard-quit` does
/// (spec/input/evil.md D-E3).
// spec: input/evil#R153
#[test]
fn c_g_in_a_prompt_forgets_an_awaited_value() {
    let mut ed = evil("ab", 0);
    feed(&mut ed, "\"=p");
    let (nonce, _) = sent(feed(&mut ed, "(sleep 2)\n"));
    ed.prompt(Prompt::call("Name: ", |_, _| Ok(AfterPrompt::Done)))
        .unwrap();
    feed(&mut ed, "<C-g>");
    assert!(ed.minibuffer().is_none());
    value(&mut ed, nonce, "late");
    assert_eq!(ed.text(), "ab");
}

/// The runtime ending without being dropped (a crash) forgets an awaited value, saying
/// so, and `"=` then fails with `no-lisp` until a runtime defines the command again
/// (spec/input/evil.md D-E4).
// spec: input/evil#R154
#[test]
fn a_crashed_runtime_takes_the_expression_register_with_it() {
    let mut ed = evil("ab", 0);
    feed(&mut ed, "\"=p");
    let (nonce, _) = sent(feed(&mut ed, "1\n"));
    ed.lisp_runtime_gone();
    assert_eq!(
        ed.message(),
        Some("The Lisp runtime stopped: the expression was not evaluated")
    );
    value(&mut ed, nonce, "1");
    assert_eq!(ed.text(), "ab");
    match feed(&mut ed, "\"=") {
        KeyOutcome::Failed { error, .. } => assert_eq!(error.kind, "no-lisp"),
        other => panic!("{other:?}"),
    }
    lisp_command(&mut ed, CONTROL_EVAL_REGISTER, EDOM_LISP);
    let outcome = feed(&mut ed, "<ESC>\"=p");
    assert_eq!(
        ed.minibuffer().map(|m| m.prompt().to_owned()),
        Some("=".into()),
        "{:?} {outcome:?}",
        ed.message()
    );
}

/// `@=`'s value comes after the owner began an operator, a count or a register: it is not
/// typed, so its keys never become the motion of what he began (spec/input/evil.md D-E6).
// spec: input/evil#R156
#[test]
fn a_late_value_is_not_typed_into_what_the_owner_began() {
    // An operator, a count, a register (evil's `C-u` scrolls; its count is the digits).
    for began in ["d", "3", "\"a"] {
        let mut ed = evil("one two three", 0);
        feed(&mut ed, "@=");
        let (nonce, _) = sent(feed(&mut ed, "\"w\"\n"));
        feed(&mut ed, began);
        value(&mut ed, nonce, "w");
        ed.kmacro_finish();
        assert_eq!(ed.text(), "one two three", "after {began}");
        let said = ed.message().unwrap_or_default().to_owned();
        assert!(said.contains("it was not typed"), "after {began}: {said}");
    }
}
