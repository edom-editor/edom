//! Keyboard macros (docs/spec/input/kmacro.md, decision 0173): evil's `q` and `@`, the
//! recorder and the player they share with Emacs's keys, driven through
//! `Editor::handle_key` with no session (the core drives playback itself).

use edom_core::principal::Principal;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use edom_core::kmacro::{MACRO_KEYS_MAX, REPEAT_MAX};
use edom_core::{
    error_kind, AfterPrompt, Command, Editor, Effect, KeyChord, KeyOutcome, Op, Prompt, SourceLoc,
    TxnSource, Value, GLOBAL_LAYER,
};

/// An editor in evil's normal state whose buffer holds `text`, point at `point`.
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
    ed
}

/// Test key notation: each character is a key, `<...>` a chord by name (`<ESC>`, `<C-g>`).
fn chords(keys: &str) -> Vec<KeyChord> {
    let mut out = Vec::new();
    let mut rest = keys;
    while let Some(c) = rest.chars().next() {
        if c == '<' {
            if let Some(close) = rest.find('>') {
                let inner = &rest[1..close];
                let chord = inner
                    .parse()
                    .ok()
                    .or_else(|| format!("<{inner}>").parse().ok());
                if let Some(chord) = chord {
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

fn register(ed: &Editor, name: char) -> Option<String> {
    ed.kmacro_register(name)
        .map(|keys| edom_core::kmacro::format_keys(&keys))
}

fn source() -> SourceLoc {
    SourceLoc {
        file: "core/tests/kmacro.rs".to_owned(),
        line: 1,
    }
}

/// Bind `C-c x` to an external command that inserts `X` and counts its runs.
fn external_command(ed: &mut Editor) -> Arc<AtomicUsize> {
    let runs = Arc::new(AtomicUsize::new(0));
    let counted = runs.clone();
    ed.define_command(
        Command::new("test-external", Effect::External, "Acts outside.", source())
            .keys(&[(GLOBAL_LAYER, "C-c x")])
            .run(move |ed, inv| {
                counted.fetch_add(1, Ordering::SeqCst);
                ed.edit(inv.buffer, TxnSource::User, None, |rec| {
                    rec.insert(rec.buffer().point(), "X")
                })?;
                Ok(())
            }),
    );
    runs
}

// spec: input/kmacro#R1, input/kmacro#R2, input/kmacro#R10, input/kmacro#R14, input/kmacro#R20
#[test]
fn q_records_into_a_register_and_at_plays_it() {
    let mut ed = evil("one two three four", 0);
    feed(&mut ed, "qa");
    assert!(ed.defining_kbd_macro());
    assert_eq!(ed.kmacro_recording_register(), Some('a'));
    feed(&mut ed, "dwq");
    assert!(!ed.defining_kbd_macro());
    assert_eq!(register(&ed, 'a').as_deref(), Some("dw"));
    assert_eq!(ed.text(), "two three four");
    // The macro is the last keyboard macro too.
    assert_eq!(
        ed.last_kbd_macro().map(edom_core::kmacro::format_keys),
        Some("dw".to_owned())
    );
    feed(&mut ed, "@a");
    assert_eq!(ed.text(), "three four");
    assert!(!ed.executing_kbd_macro());
}

// spec: input/kmacro#R14
#[test]
fn a_count_plays_that_many_times_and_at_at_plays_the_last_register_again() {
    let mut ed = evil("abcdefghij", 0);
    feed(&mut ed, "qbxq");
    assert_eq!(ed.text(), "bcdefghij");
    feed(&mut ed, "3@b");
    assert_eq!(ed.text(), "efghij");
    feed(&mut ed, "@@");
    assert_eq!(ed.text(), "fghij");
    feed(&mut ed, "2@@");
    assert_eq!(ed.text(), "hij");
    // An empty register plays nothing; `@@` before any `@` plays the last macro.
    let mut fresh = evil("abc", 0);
    assert!(matches!(feed(&mut fresh, "@@"), KeyOutcome::Failed { .. }));
    assert_eq!(
        fresh.message(),
        Some("kmacro-error: No previously used register")
    );
    feed(&mut fresh, "@z");
    assert_eq!(fresh.text(), "abc");
    assert_eq!(fresh.message(), Some("Register z is empty"));
}

// spec: input/kmacro#R10
#[test]
fn an_upper_case_register_appends() {
    let mut ed = evil("abcdef", 0);
    feed(&mut ed, "qaxq");
    feed(&mut ed, "qAlq");
    assert_eq!(register(&ed, 'a').as_deref(), Some("xl"));
    // `qaq` empties a register.
    feed(&mut ed, "qaq");
    assert_eq!(register(&ed, 'a').as_deref(), Some(""));
}

// spec: input/kmacro#R13
#[test]
fn a_register_that_is_not_one_is_refused() {
    let mut ed = evil("abc", 0);
    let outcome = feed(&mut ed, "q!");
    assert!(matches!(outcome, KeyOutcome::Failed { .. }), "{outcome:?}");
    assert!(!ed.defining_kbd_macro());
    assert_eq!(ed.message(), Some("kmacro-error: Invalid register name: !"));
}

// spec: input/kmacro#R12
#[test]
fn the_mode_line_says_def_while_recording() {
    let mut ed = evil("abc", 0);
    let shown = |ed: &Editor| -> Vec<String> {
        ed.mode_line_segments(ed.current_buffer())
            .into_iter()
            .filter(|s| s.name == "kmacro")
            .map(|s| s.text.text)
            .collect()
    };
    assert!(shown(&ed).is_empty());
    feed(&mut ed, "qa");
    assert_eq!(shown(&ed), vec!["Def @a".to_owned()]);
    feed(&mut ed, "q");
    assert!(shown(&ed).is_empty());
}

// spec: input/kmacro#R15, input/kmacro#R22
#[test]
fn normal_plays_a_register_on_each_line_of_a_range() {
    let mut ed = evil("a1\nb1\nc1\nd1", 0);
    feed(&mut ed, "qaA!<ESC>q");
    assert_eq!(ed.text(), "a1!\nb1\nc1\nd1");
    feed(&mut ed, ":2,3normal @a\n");
    assert_eq!(ed.text(), "a1!\nb1!\nc1!\nd1");
    feed(&mut ed, ":%norm @a\n");
    assert_eq!(ed.text(), "a1!!\nb1!!\nc1!!\nd1!");
}

// spec: input/kmacro#R27
#[test]
fn a_playback_is_one_undo_step() {
    let mut ed = evil("abcdefgh", 0);
    feed(&mut ed, "qaxq");
    feed(&mut ed, "4@a");
    assert_eq!(ed.text(), "fgh");
    feed(&mut ed, "u");
    assert_eq!(ed.text(), "bcdefgh");
}

// spec: input/kmacro#R25, input/kmacro#R26
#[test]
fn a_motion_that_cannot_be_made_stops_the_playback_and_says_where() {
    let mut ed = evil("a\nb\nc", 0);
    feed(&mut ed, "qaxjq");
    assert_eq!(ed.text(), "\nb\nc");
    feed(&mut ed, "99@a");
    // The second round deletes `c`; its `j` cannot be made on the last line.
    assert_eq!(ed.text(), "\n\n");
    let message = ed.message().unwrap_or_default().to_owned();
    assert!(
        message.contains("stopped at key 4 (j), round 2: the motion cannot be made"),
        "{message}"
    );
    assert!(!ed.executing_kbd_macro());
}

// spec: input/kmacro#R25
#[test]
fn a_failing_step_stops_the_playback() {
    let mut ed = evil("abc", 0);
    feed(&mut ed, "qaxq");
    // A key bound to nothing in the middle of a macro: recorded through the register API.
    ed.set_last_kbd_macro(chords("x<C-c>Zx")).unwrap();
    let keys = ed.last_kbd_macro().unwrap().to_vec();
    ed.execute_kbd_macro(&keys, None, "the keyboard macro")
        .unwrap();
    ed.kmacro_finish();
    assert_eq!(ed.text(), "c");
    let message = ed.message().unwrap_or_default().to_owned();
    assert!(message.contains("is undefined"), "{message}");
}

// spec: input/kmacro#R3
#[test]
fn a_key_bound_to_nothing_is_left_out_of_the_recording() {
    let mut ed = evil("abc", 0);
    feed(&mut ed, "qax<C-c>Zxq");
    assert_eq!(register(&ed, 'a').as_deref(), Some("xx"));
}

// spec: input/kmacro#R23, input/kmacro#R24
#[test]
fn a_macro_that_calls_itself_runs_until_a_step_fails() {
    let mut ed = evil("1\n2\n3\n4", 0);
    // Vim's idiom: empty the register, then record a macro that calls itself.
    feed(&mut ed, "qaqqaxj@aq");
    assert_eq!(register(&ed, 'a').as_deref(), Some("xj@a"));
    assert_eq!(ed.text(), "\n2\n3\n4");
    feed(&mut ed, "@a");
    assert_eq!(ed.text(), "\n\n\n");
    // One that calls itself and changes nothing stops at once.
    let mut idle = evil("abc", 0);
    feed(&mut idle, "qbqqb@bq");
    feed(&mut idle, "@b");
    assert!(!idle.executing_kbd_macro());
    let message = idle.message().unwrap_or_default().to_owned();
    assert!(message.contains("without changing anything"), "{message}");
}

// spec: input/kmacro#R4
#[test]
fn c_g_outside_a_prompt_drops_the_macro_being_recorded() {
    let mut ed = evil("abc", 0);
    feed(&mut ed, "qbxq");
    feed(&mut ed, "qbll<C-g>");
    assert!(!ed.defining_kbd_macro());
    assert_eq!(register(&ed, 'b').as_deref(), Some("x"));
    // In a prompt C-g is recorded and recording goes on.
    feed(&mut ed, "qc:<C-g>xq");
    assert_eq!(register(&ed, 'c').as_deref(), Some(": C-g x"));
}

// spec: input/kmacro#R30, input/kmacro#R31
#[test]
fn keys_typed_while_a_macro_plays_wait_and_c_g_stops_it() {
    let mut ed = evil("abcdefgh", 0);
    feed(&mut ed, "qaxq");
    ed.set_kmacro_slice_keys(Some(1));
    feed(&mut ed, "3@a");
    assert!(ed.executing_kbd_macro());
    assert_eq!(ed.text(), "cdefgh");
    // A key typed meanwhile waits for the macro.
    assert_eq!(feed(&mut ed, "$"), KeyOutcome::Pending);
    assert_eq!(ed.point(), 0);
    ed.kmacro_finish();
    assert_eq!(ed.text(), "efgh");
    assert_eq!(ed.point(), 3, "the key typed ahead ran after the macro");

    feed(&mut ed, "0");
    feed(&mut ed, "3@a");
    assert!(ed.executing_kbd_macro());
    feed(&mut ed, "l<C-g>");
    assert!(!ed.executing_kbd_macro());
    let message = ed.message().unwrap_or_default().to_owned();
    assert!(message.contains("stopped by C-g"), "{message}");
    assert_eq!(ed.text(), "fgh", "one key ran before C-g, none after");
    ed.kmacro_finish();
    assert_eq!(ed.text(), "fgh");
    assert_eq!(ed.point(), 0, "the key typed before C-g was dropped");
}

// spec: input/kmacro#R60, input/kmacro#R61
#[test]
fn an_external_step_is_asked_about_once_per_playback() {
    let mut ed = evil("", 0);
    let runs = external_command(&mut ed);
    feed(&mut ed, "qaia<ESC><C-c>xq");
    assert_eq!(runs.load(Ordering::SeqCst), 1, "recording runs it");
    assert_eq!(register(&ed, 'a').as_deref(), Some("ia ESC C-c x"));
    let before = ed.text();

    // Asked; y lets every external step of this playback run.
    feed(&mut ed, "2@a");
    let asked = ed.minibuffer().expect("the question").prompt().to_owned();
    assert_eq!(
        asked,
        "This macro runs test-external, which acts outside this buffer. Run it? (y or n) "
    );
    assert_eq!(
        runs.load(Ordering::SeqCst),
        1,
        "nothing external ran before the yes"
    );
    feed(&mut ed, "y");
    assert!(ed.minibuffer().is_none());
    assert_eq!(
        runs.load(Ordering::SeqCst),
        3,
        "both rounds ran it, asked once"
    );
    assert_eq!(
        ed.text().matches('X').count(),
        before.matches('X').count() + 2
    );

    // n stops the playback.
    feed(&mut ed, "@a");
    assert!(ed.minibuffer().is_some());
    feed(&mut ed, "n");
    assert!(!ed.executing_kbd_macro());
    assert_eq!(runs.load(Ordering::SeqCst), 3);
    let message = ed.message().unwrap_or_default().to_owned();
    assert!(
        message.contains("you did not let it run test-external"),
        "{message}"
    );

    // C-g on the question stops it too.
    feed(&mut ed, "@a");
    assert!(ed.minibuffer().is_some());
    feed(&mut ed, "<C-g>");
    assert!(ed.minibuffer().is_none());
    assert!(!ed.executing_kbd_macro());
    assert_eq!(runs.load(Ordering::SeqCst), 3);
}

// spec: input/kmacro#R62
#[test]
fn an_external_step_inside_normal_is_asked_about_at_the_top_and_stops_inline() {
    let mut ed = evil("one\ntwo", 0);
    let runs = external_command(&mut ed);
    feed(&mut ed, "qa<C-c>xq");
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    // At the top `:normal` is a playback: the macro spliced in is asked about.
    feed(&mut ed, ":%normal @a\n");
    ed.kmacro_finish();
    assert!(ed.minibuffer().is_some_and(|m| m.owner_only()), "asked");
    feed(&mut ed, "n");
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    assert!(!ed.executing_kbd_macro());
    // Typed by a macro's key, `:normal` is inline: the external step stops it unasked.
    let ran = ed.run_command_with_args(
        "evil-set-register",
        None,
        vec![Value::Str("c".into()), Value::Str(":normal @a<CR>".into())],
    );
    assert!(!matches!(ran, KeyOutcome::Failed { .. }), "{ran:?}");
    feed(&mut ed, "@c");
    ed.kmacro_finish();
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    assert!(ed.minibuffer().is_none());
    let message = ed.message().unwrap_or_default().to_owned();
    assert!(message.contains("does not ask"), "{message}");
}

// spec: input/kmacro#R50
#[test]
fn a_secret_prompt_ends_the_recording_before_its_keys() {
    let mut ed = evil("abc", 0);
    ed.define_command(
        Command::new("test-password", Effect::Local, "Asks a password.", source())
            .keys(&[(GLOBAL_LAYER, "C-c p")])
            .run(|ed, _| {
                ed.prompt(Prompt::call("Password: ", |_, _| Ok(AfterPrompt::Done)).secret())
            }),
    );
    feed(&mut ed, "qax<C-c>p");
    assert!(ed.minibuffer().is_some_and(|m| m.is_secret()));
    assert!(ed.defining_kbd_macro());
    feed(&mut ed, "h");
    assert!(!ed.defining_kbd_macro());
    let message = ed.message().unwrap_or_default().to_owned();
    assert!(message.contains("password"), "{message}");
    feed(&mut ed, "unter2");
    assert_eq!(register(&ed, 'a').as_deref(), Some("x C-c p"));
}

// spec: input/kmacro#R52
#[test]
fn a_question_only_the_owner_answers_is_not_recorded_and_stops_a_playback() {
    let mut ed = evil("abc", 0);
    let answered = Arc::new(AtomicUsize::new(0));
    let count = answered.clone();
    ed.define_command(
        Command::new("test-question", Effect::Local, "Asks the owner.", source())
            .keys(&[(GLOBAL_LAYER, "C-c q")])
            .run(move |ed, _| {
                let count = count.clone();
                ed.prompt(
                    Prompt::call("Allow it? ", move |_, _| {
                        count.fetch_add(1, Ordering::SeqCst);
                        Ok(AfterPrompt::Done)
                    })
                    .owner_only(),
                )
            }),
    );
    feed(&mut ed, "qa<C-c>qyes\nxq");
    assert_eq!(answered.load(Ordering::SeqCst), 1);
    assert_eq!(register(&ed, 'a').as_deref(), Some("C-c qx"));
    feed(&mut ed, "@a");
    // The question is open for the owner; the macro did not type into it.
    let prompt = ed.minibuffer().expect("the question stays");
    assert!(prompt.owner_only());
    assert!(!ed.executing_kbd_macro());
    assert_eq!(answered.load(Ordering::SeqCst), 1);
    let message = ed.message().unwrap_or_default().to_owned();
    assert!(message.contains("a question only you answer"), "{message}");
}

// spec: input/kmacro#R70, input/kmacro#R71
#[test]
fn only_the_owner_records_and_plays_macros() {
    let mut ed = evil("abcdef", 0);
    feed(&mut ed, "qaxq");
    let principal = Principal::named("remote-control");
    // A client's `@` and `q` are refused: no playback, no recording.
    for key in ["@", "q"] {
        let outcome = ed.with_principal(principal.clone(), |ed| feed(ed, key));
        match outcome {
            KeyOutcome::Failed { error, .. } => assert_eq!(error.kind, error_kind::EFFECT_DENIED),
            other => panic!("{key}: {other:?}"),
        }
    }
    let ran = ed.with_principal(principal.clone(), |ed| {
        ed.run_command("evil-execute-macro", None)
    });
    assert!(matches!(ran, KeyOutcome::Failed { .. }), "{ran:?}");
    assert_eq!(ed.text(), "bcdef");
    assert!(!ed.defining_kbd_macro());
    let refused = ed.with_principal(principal.clone(), |ed| {
        ed.execute_kbd_macro(&chords("x"), None, "a macro")
    });
    assert_eq!(refused.unwrap_err().kind, error_kind::EFFECT_DENIED);
    assert_eq!(ed.text(), "bcdef");
    // A client's keys are never part of the owner's macro.
    feed(&mut ed, "qc");
    ed.with_principal(principal, |ed| {
        feed(ed, "x");
    });
    feed(&mut ed, "lq");
    assert_eq!(register(&ed, 'c').as_deref(), Some("l"));
}

// spec: input/kmacro#R40, input/kmacro#R41
#[test]
fn macros_and_counts_are_bounded() {
    let mut ed = evil("abc", 0);
    let long = vec![KeyChord::char('l'); MACRO_KEYS_MAX + 1];
    assert!(ed.set_last_kbd_macro(long.clone()).is_err());
    assert!(ed.execute_kbd_macro(&long, None, "m").is_err());
    let x = chords("x");
    assert!(ed
        .execute_kbd_macro(&x, Some(REPEAT_MAX as i64 + 1), "m")
        .is_err());
    assert!(ed.execute_kbd_macro(&x, Some(-1), "m").is_err());
    assert_eq!(ed.text(), "abc");
}

// spec: input/kmacro#R5
#[test]
fn keys_are_written_and_read_as_emacs_does() {
    use edom_core::kmacro::{format_keys, parse_keys};
    let keys = chords("<C-a>hello world<RET>R<ESC>");
    let text = format_keys(&keys);
    assert_eq!(text, "C-a hello SPC world RET R ESC");
    assert_eq!(parse_keys(&text).unwrap(), keys);
    // A word that would read as a key name is written a key at a time.
    let typed = chords("RET");
    assert_eq!(format_keys(&typed), "R E T");
    assert_eq!(parse_keys("R E T").unwrap(), typed);
    assert!(parse_keys("C-nonsense").is_err());
}

// ----- Emacs's keys (evil off) --------------------------------------------------------------

/// An editor with evil off whose buffer holds `text`, point at `point`.
fn emacs(text: &str, point: usize) -> Editor {
    let mut ed = Editor::new();
    if !text.is_empty() {
        let insert = Op::Insert {
            pos: 0,
            text: text.to_owned(),
        };
        ed.apply_ops(1, &[insert], TxnSource::Native, None).unwrap();
    }
    ed.set_point(1, point).unwrap();
    ed
}

fn last(ed: &Editor) -> Option<String> {
    ed.last_kbd_macro().map(edom_core::kmacro::format_keys)
}

fn run(ed: &mut Editor, command: &str, args: Vec<Value>) -> KeyOutcome {
    ed.run_command_with_args(command, None, args)
}

// spec: input/kmacro#R80, input/kmacro#R82, input/kmacro#R83, input/kmacro#R12
#[test]
fn c_x_paren_records_and_c_x_e_plays_and_e_repeats() {
    let mut ed = emacs("", 0);
    feed(&mut ed, "<C-x>(");
    assert!(ed.defining_kbd_macro());
    let shown: Vec<String> = ed
        .mode_line_segments(ed.current_buffer())
        .into_iter()
        .filter(|s| s.name == "kmacro")
        .map(|s| s.text.text)
        .collect();
    assert_eq!(shown, vec!["Def".to_owned()]);
    feed(&mut ed, "ab<C-x>)");
    assert!(!ed.defining_kbd_macro());
    assert_eq!(last(&ed).as_deref(), Some("ab"));
    feed(&mut ed, "<C-x>e");
    assert_eq!(ed.text(), "abab");
    assert_eq!(ed.message(), Some("(Type e to repeat macro)"));
    feed(&mut ed, "ee");
    assert_eq!(ed.text(), "abababab");
    // Another key ends the repeating: e then types itself.
    feed(&mut ed, "<C-f>e");
    assert_eq!(ed.text(), "ababababe");
    // F4 plays it too, with a count.
    feed(&mut ed, "<C-u>2<f4>");
    assert_eq!(ed.text(), "ababababeabab");
}

// spec: input/kmacro#R80, input/kmacro#R100
#[test]
fn f3_inserts_the_counter_while_recording_and_f4_plays() {
    let mut ed = emacs("", 0);
    feed(&mut ed, "<f3><f3>\n<f4>");
    assert_eq!(last(&ed).as_deref(), Some("<f3> RET"));
    assert_eq!(ed.text(), "0\n");
    feed(&mut ed, "<f4><f4><f4>");
    assert_eq!(ed.text(), "0\n1\n2\n3\n");
    // A number before C-x ( starts the counter there.
    let mut ed = emacs("", 0);
    feed(&mut ed, "<C-u>5<C-x>(<f3> <C-x>)<C-x>e");
    assert_eq!(ed.text(), "5 6 ");
}

// spec: input/kmacro#R81, input/kmacro#R2
#[test]
fn a_count_on_c_x_close_paren_plays_it_that_many_times_counting_the_recording() {
    let mut ed = emacs("", 0);
    feed(&mut ed, "<C-x>(x<C-u>3<C-x>)");
    assert_eq!(last(&ed).as_deref(), Some("x"));
    assert_eq!(ed.text(), "xxx");
    // M-x end-kbd-macro RET is not part of the macro either.
    feed(&mut ed, "<C-x>(y<M-x>kmacro-end-macro\n");
    assert_eq!(last(&ed).as_deref(), Some("y"));
}

// spec: input/kmacro#R82, input/kmacro#R24, input/kmacro#R26
#[test]
fn a_count_of_zero_plays_until_a_step_rings_the_bell() {
    let mut ed = emacs("a\nb\nc", 0);
    feed(&mut ed, "<C-x>(<C-a>-<C-n><C-x>)");
    assert_eq!(ed.text(), "-a\nb\nc");
    feed(&mut ed, "<C-u>0<C-x>e");
    assert_eq!(ed.text(), "-a\n-b\n-c");
    let message = ed.message().unwrap_or_default().to_owned();
    assert!(message.contains("End of buffer"), "{message}");
}

// spec: input/kmacro#R80
#[test]
fn c_u_c_x_paren_plays_the_last_macro_and_appends_to_it() {
    let mut ed = emacs("", 0);
    feed(&mut ed, "<C-x>(a<C-x>)");
    feed(&mut ed, "<C-u><C-x>(b<C-x>)");
    assert_eq!(last(&ed).as_deref(), Some("ab"));
    assert_eq!(ed.text(), "aab");
}

// spec: input/kmacro#R6, input/kmacro#R90, input/kmacro#R83
#[test]
fn the_ring_turns_swaps_forgets_and_plays_its_second() {
    let mut ed = emacs("", 0);
    for key in ["a", "b", "c"] {
        feed(&mut ed, &format!("<C-x>({key}<C-x>)"));
    }
    assert_eq!(last(&ed).as_deref(), Some("c"));
    let ring = |ed: &Editor| -> Vec<String> {
        ed.kmacro_ring()
            .iter()
            .map(|k| edom_core::kmacro::format_keys(k))
            .collect()
    };
    assert_eq!(ring(&ed), ["b", "a"]);
    feed(&mut ed, "<C-x><C-k><C-n>");
    assert_eq!(last(&ed).as_deref(), Some("b"));
    assert_eq!(ed.message(), Some("Macro: b"));
    feed(&mut ed, "<C-n>");
    assert_eq!(last(&ed).as_deref(), Some("a"));
    assert_eq!(ring(&ed), ["c", "b"]);
    feed(&mut ed, "<C-x><C-k><C-p>");
    assert_eq!(last(&ed).as_deref(), Some("b"));
    // C-x C-k C-k plays the last, and C-k again.
    feed(&mut ed, "<C-x><C-k><C-k><C-k>");
    assert_eq!(ed.text(), "abcbb");
    // C-x C-k C-l plays the one before it.
    feed(&mut ed, "<C-x><C-k><C-l>");
    assert_eq!(ed.text(), "abcbba");
    feed(&mut ed, "<C-x><C-k><C-t>");
    assert_eq!(last(&ed).as_deref(), Some("a"));
    feed(&mut ed, "<C-x><C-k><C-d>");
    assert_eq!(last(&ed).as_deref(), Some("b"));
    // An empty recording leaves the last macro as it was.
    feed(&mut ed, "<C-x>(<C-x>)");
    assert_eq!(ed.message(), Some("Ignore empty macro"));
    assert_eq!(last(&ed).as_deref(), Some("b"));
}

// spec: input/kmacro#R100, input/kmacro#R101
#[test]
fn the_counter_is_set_added_to_formatted_and_inserted() {
    let mut ed = emacs("", 0);
    feed(&mut ed, "<C-u>5<C-x><C-k><C-c>");
    assert_eq!(ed.kmacro_counter(), 5);
    feed(&mut ed, "<C-x><C-k><C-i>");
    assert_eq!(ed.text(), "5");
    feed(&mut ed, "<C-u>10<C-x><C-k><C-a>");
    assert_eq!(ed.kmacro_counter(), 16);
    run(
        &mut ed,
        "kmacro-set-format",
        vec![Value::Str("[%03d]".into())],
    );
    feed(&mut ed, "<C-x><C-k><C-i>");
    assert_eq!(ed.text(), "5[016]");
    // C-u inserts the value before the last addition and adds nothing.
    feed(&mut ed, "<C-u><C-x><C-k><C-i>");
    assert_eq!(ed.text(), "5[016][016]");
    assert_eq!(ed.kmacro_counter(), 17);
    // Without a count the value is read.
    feed(&mut ed, "<C-x><C-k><C-c>");
    assert!(ed.minibuffer().is_some());
    feed(&mut ed, "42\n");
    assert_eq!(ed.kmacro_counter(), 42);
    use edom_core::kmacro::format_counter;
    assert_eq!(
        format_counter("%x %X %o %c %% %5d|", 255),
        "ff FF 377 ÿ %   255|"
    );
    assert_eq!(format_counter("%03d", -7), "-07");
}

// spec: input/kmacro#R110, input/kmacro#R112
#[test]
fn a_named_macro_is_a_command_and_insert_kbd_macro_writes_it_for_an_init_file() {
    let mut ed = emacs("", 0);
    feed(&mut ed, "<C-x>(hi<C-x>)");
    feed(&mut ed, "<C-x><C-k>n");
    feed(&mut ed, "say-hi\n");
    assert!(ed.command("say-hi").is_some());
    run(&mut ed, "say-hi", vec![]);
    ed.kmacro_finish();
    assert_eq!(ed.text(), "hihi");
    // A command that is not a macro keeps its name.
    let refused = run(
        &mut ed,
        "name-last-kbd-macro",
        vec![Value::Str("forward-char".into())],
    );
    assert!(matches!(refused, KeyOutcome::Failed { .. }), "{refused:?}");
    // insert-kbd-macro writes the control Lisp form.
    let form = ed.kbd_macro_form("say-hi").unwrap();
    assert_eq!(form, "(define-kbd-macro say-hi\n  \"hi\")\n");
    assert_eq!(
        ed.kbd_macro_form("").unwrap(),
        "(setopt last-kbd-macro \"hi\")\n"
    );
    run(
        &mut ed,
        "insert-kbd-macro",
        vec![Value::Str("say-hi".into())],
    );
    assert!(ed.text().ends_with("(define-kbd-macro say-hi\n  \"hi\")\n"));
    // define-kbd-macro, as an init file runs it.
    run(
        &mut ed,
        "define-kbd-macro",
        vec![Value::Str("shout".into()), Value::Str("H I RET".into())],
    );
    assert_eq!(
        ed.kmacro_named("shout").map(edom_core::kmacro::format_keys),
        Some("HI RET".to_owned())
    );
}

// spec: input/kmacro#R111
#[test]
fn bind_to_key_binds_the_last_macro() {
    let mut ed = emacs("", 0);
    feed(&mut ed, "<C-x>(ok<C-x>)");
    run(
        &mut ed,
        "kmacro-bind-to-key",
        vec![Value::Str("C-c m".into())],
    );
    feed(&mut ed, "<C-c>m");
    assert_eq!(ed.text(), "okok");
    run(&mut ed, "kmacro-bind-to-key", vec![Value::Str("1".into())]);
    feed(&mut ed, "<C-x><C-k>1");
    assert_eq!(ed.text(), "okokok");
    // A key of another command is refused.
    let refused = run(
        &mut ed,
        "kmacro-bind-to-key",
        vec![Value::Str("C-f".into())],
    );
    assert!(matches!(refused, KeyOutcome::Failed { .. }), "{refused:?}");
}

// spec: input/kmacro#R113
#[test]
fn edit_kbd_macro_edits_the_keys_in_a_buffer() {
    let mut ed = emacs("", 0);
    feed(&mut ed, "<C-x>(ab<C-a><C-x>)");
    let from = ed.current_buffer();
    feed(&mut ed, "<C-x><C-k><RET>");
    let edit = ed.current_buffer();
    assert_ne!(edit, from);
    let text = ed.text();
    assert!(text.contains("Command: last-kbd-macro"), "{text}");
    assert!(text.ends_with("Macro:\n\nab\nC-a\n"), "{text}");
    let end = text.chars().count() as u64;
    let insert = Op::Insert {
        pos: end,
        text: "C-e ;; to the end\nz\n".to_owned(),
    };
    ed.apply_ops(edit, &[insert], TxnSource::User, None)
        .unwrap();
    feed(&mut ed, "<C-c><C-c>");
    assert_eq!(last(&ed).as_deref(), Some("ab C-a C-e z"));
    assert!(ed.buffer(edit).is_none());
    // A register, and giving up.
    let mut ed = evil("", 0);
    feed(&mut ed, "qaxq");
    run(&mut ed, "edit-kbd-macro", vec![Value::Str("@a".into())]);
    assert!(ed.text().contains("Command: @a"));
    feed(&mut ed, "<C-c><C-k>");
    assert_eq!(register(&ed, 'a').as_deref(), Some("x"));
}

// spec: input/kmacro#R93, input/kmacro#R27
#[test]
fn apply_macro_to_region_lines_plays_on_each_line_as_one_undo_step() {
    let mut ed = emacs("a\nb\nc\nd", 0);
    feed(&mut ed, "<C-x>(<C-e>!<C-x>)");
    assert_eq!(ed.text(), "a!\nb\nc\nd");
    // The region from line 1 to the start of line 3: lines 1 and 2.
    ed.set_point(1, 3).unwrap();
    feed(&mut ed, "<C-SPC>");
    ed.set_point(1, 7).unwrap();
    feed(&mut ed, "<C-x><C-k>r");
    assert_eq!(ed.text(), "a!\nb!\nc!\nd");
    feed(&mut ed, "<C-/>");
    assert_eq!(ed.text(), "a!\nb\nc\nd");
}

// spec: input/kmacro#R120, input/kmacro#R121
#[test]
fn lisp_reads_and_sets_the_macro_variables_and_executes_keys() {
    let mut ed = emacs("", 0);
    assert_eq!(
        ed.setting_value("defining-kbd-macro"),
        Some(Value::Bool(false))
    );
    feed(&mut ed, "<C-x>(");
    assert_eq!(
        ed.setting_value("defining-kbd-macro"),
        Some(Value::Bool(true))
    );
    feed(&mut ed, "x<RET><C-x>)");
    assert_eq!(
        ed.setting_value("last-kbd-macro"),
        Some(Value::Str("x RET".into()))
    );
    ed.set_setting("last-kbd-macro", Value::Str("y z".into()))
        .unwrap();
    assert_eq!(last(&ed).as_deref(), Some("yz"));
    assert!(ed
        .set_setting("executing-kbd-macro", Value::Bool(true))
        .is_err());
    run(
        &mut ed,
        "execute-kbd-macro",
        vec![Value::Str("q".into()), Value::Int(3)],
    );
    ed.kmacro_finish();
    assert!(ed.text().ends_with("qqq"), "{}", ed.text());
    // start-kbd-macro and end-kbd-macro, as Lisp calls them.
    run(&mut ed, "start-kbd-macro", vec![]);
    assert!(ed.defining_kbd_macro());
    feed(&mut ed, "w");
    run(&mut ed, "end-kbd-macro", vec![]);
    assert_eq!(last(&ed).as_deref(), Some("w"));
}

// spec: input/kmacro#R61
#[test]
fn an_external_command_run_through_m_x_is_asked_about_and_typed_again() {
    let mut ed = emacs("", 0);
    let runs = external_command(&mut ed);
    feed(&mut ed, "<C-x>(<M-x>test-external\n<C-x>)");
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    feed(&mut ed, "<C-x>e");
    // The keys from M-x on are typed again after the yes.
    assert!(ed
        .minibuffer()
        .is_some_and(|m| m.prompt().starts_with("This macro runs test-external")));
    feed(&mut ed, "y");
    assert_eq!(runs.load(Ordering::SeqCst), 2);
    assert!(ed.minibuffer().is_none());
}

// spec: input/kmacro#R114
#[test]
fn consult_kmacro_picks_a_macro_to_play() {
    let mut ed = emacs("", 0);
    feed(&mut ed, "<C-x>(a<C-x>)<C-x>(b<C-x>)");
    run(&mut ed, "consult-kmacro", vec![]);
    assert!(ed.minibuffer().is_some());
    feed(&mut ed, "<C-n>\n");
    ed.kmacro_finish();
    assert!(ed.text().ends_with('a'), "{}", ed.text());
}

fn failed_kind(outcome: KeyOutcome) -> String {
    match outcome {
        KeyOutcome::Failed { error, .. } => error.kind,
        other => panic!("not a failure: {other:?}"),
    }
}

/// `@/` types only a search the owner made: one made for remote control or a guarded
/// package chose the keys. `@#` types only a file's name (D1).
// spec: input/kmacro#R122
#[test]
fn at_slash_types_only_the_owners_own_search() {
    let mut ed = evil("abc x", 0);
    let client = Principal::named("remote-control");
    let found = ed.with_principal(client, |ed| ed.search(1, "x", true));
    assert_eq!(found.unwrap(), Some(4));
    assert_eq!(
        failed_kind(feed(&mut ed, "@/")),
        edom_core::evil::registers::REGISTER_ERROR
    );
    assert_eq!(ed.text(), "abc x");
    let message = ed.message().unwrap_or_default().to_owned();
    assert!(message.contains("remote-control"), "{message}");
    // The owner's own search is typed: `x` deletes the character at point.
    ed.search(1, "x", true).unwrap();
    feed(&mut ed, "@/");
    assert_eq!(ed.text(), "abc ");

    // `@#`: a buffer with no file has a name something else may have chosen.
    let first = ed.current_buffer();
    let other = ed.create_buffer("dd");
    ed.switch_to_buffer(other).unwrap();
    ed.switch_to_buffer(first).unwrap();
    assert_eq!(
        failed_kind(feed(&mut ed, "@#")),
        edom_core::evil::registers::REGISTER_ERROR
    );
    assert_eq!(ed.text(), "abc ");
}

/// `last-kbd-macro` holds the owner's keystrokes: a guarded package's or a client's query
/// is refused; the owner's is answered (D3).
// spec: input/kmacro#R124
#[test]
fn only_the_owner_reads_last_kbd_macro() {
    let mut ed = evil("abc", 0);
    feed(&mut ed, "qaxq");
    let query = edom_core::Query::Setting {
        name: "last-kbd-macro".to_owned(),
    };
    let buffer = ed.current_buffer();
    for who in ["some-package", "remote-control"] {
        let read = ed.with_principal(Principal::named(who), |ed| ed.query_mut(buffer, &query));
        let error = read.expect_err(who);
        assert_eq!(error.kind, error_kind::EFFECT_DENIED, "{who}");
    }
    assert_eq!(
        ed.query_mut(buffer, &query).unwrap(),
        Value::Str("x".to_owned())
    );
    // Whether a macro is being defined or played is anyone's to read.
    let defining = edom_core::Query::Setting {
        name: "defining-kbd-macro".to_owned(),
    };
    let read = ed.with_principal(Principal::named("some-package"), |ed| {
        ed.query_mut(buffer, &defining)
    });
    assert_eq!(read.unwrap(), Value::Bool(false));
}

/// Keys the owner typed while a macro played are dropped, not typed, when it ends at a
/// password prompt: they were commands, not a password (D4).
// spec: input/kmacro#R125
#[test]
fn keys_held_during_a_playback_are_dropped_at_a_password_prompt() {
    let mut ed = evil("abcdef", 0);
    let sent = Arc::new(AtomicUsize::new(0));
    let count = sent.clone();
    ed.define_command(
        Command::new("test-password", Effect::Local, "Asks a password.", source())
            .keys(&[(GLOBAL_LAYER, "C-c p")])
            .run(move |ed, _| {
                let count = count.clone();
                ed.prompt(
                    Prompt::call("Password: ", move |_, _| {
                        count.fetch_add(1, Ordering::SeqCst);
                        Ok(AfterPrompt::Done)
                    })
                    .secret(),
                )
            }),
    );
    feed(&mut ed, "qax<C-c>p");
    feed(&mut ed, "<C-g>");
    assert!(ed.minibuffer().is_none());
    assert_eq!(register(&ed, 'a').as_deref(), Some("x C-c p"));
    ed.set_kmacro_slice_keys(Some(1));
    feed(&mut ed, "@a");
    assert!(ed.executing_kbd_macro());
    // Typed meanwhile: held for after the macro.
    assert_eq!(feed(&mut ed, "jj\n"), KeyOutcome::Pending);
    ed.kmacro_finish();
    assert!(ed.minibuffer().is_some_and(|m| m.is_secret()));
    assert_eq!(
        sent.load(Ordering::SeqCst),
        0,
        "RET did not send a password"
    );
    let message = ed.message().unwrap_or_default().to_owned();
    assert!(
        message.contains("3 keys typed while the macro played were dropped"),
        "{message}"
    );
    // Keys held for a playback that ends anywhere else are typed after it, as before.
    feed(&mut ed, "<C-g>");
    feed(&mut ed, "qbxq0");
    feed(&mut ed, "@b");
    feed(&mut ed, "$");
    ed.kmacro_finish();
    assert_eq!(ed.point() + 1, ed.text().chars().count());
}

/// A clock that moves 10 s on each look: every look past the first is over
/// [`edom_core::kmacro::INLINE_TIME`].
fn jumping_clock() -> std::time::Instant {
    static BASE: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    static TICKS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let base = *BASE.get_or_init(std::time::Instant::now);
    base + std::time::Duration::from_secs(TICKS.fetch_add(10, Ordering::SeqCst))
}

/// `:%normal @a` over 5,000 lines is a scheduled playback: it returns at once, plays in
/// slices, finishes, and is one undo step (D5, as the coordinator revised it).
// spec: input/kmacro#R126
#[test]
fn normal_over_five_thousand_lines_completes_in_slices_as_one_undo_step() {
    let lines = vec!["x"; 5_000].join("\n");
    let mut ed = evil(&lines, 0);
    feed(&mut ed, "qaA!<ESC>q");
    feed(&mut ed, "u");
    assert_eq!(ed.text(), lines);
    ed.set_kmacro_slice_keys(Some(100));
    feed(&mut ed, ":%normal @a\n");
    // Scheduled: a slice ran, the rest waits for the next.
    assert!(ed.executing_kbd_macro());
    let done = ed.text().matches("x!").count();
    assert!(done > 0 && done < 5_000, "{done} lines after one slice");
    ed.kmacro_finish();
    assert!(!ed.executing_kbd_macro());
    assert_eq!(ed.text().matches("x!").count(), 5_000);
    assert_eq!(ed.evil_state(), Some(edom_core::EvilState::Normal));
    feed(&mut ed, "u");
    assert_eq!(ed.text(), lines, "one undo step");
    // A line whose keys fail ends there; the next line goes on (Vim's).
    let mut ed = evil("a,b\nc\nd,e", 0);
    feed(&mut ed, ":%normal f,x\n");
    assert_eq!(ed.text(), "ab\nc\nde");
}

/// `C-g` stops a long `:normal` between slices, saying so; what it did stays.
// spec: input/kmacro#R126
#[test]
fn c_g_stops_a_long_normal() {
    let lines = vec!["x"; 5_000].join("\n");
    let mut ed = evil(&lines, 0);
    ed.set_kmacro_slice_keys(Some(10));
    feed(&mut ed, ":%normal A!\n");
    assert!(ed.executing_kbd_macro());
    feed(&mut ed, "<C-g>");
    assert!(!ed.executing_kbd_macro());
    let message = ed.message().unwrap_or_default().to_owned();
    assert!(message.contains("stopped by C-g"), "{message}");
    ed.kmacro_finish();
    let done = ed.text().matches("x!").count();
    assert!(done > 0 && done < 5_000, "{done}");
    assert_eq!(ed.evil_state(), Some(edom_core::EvilState::Normal));
}

/// Inside another command (a macro's key types `:normal` or `3@:`) the keys are typed
/// there and then: they stop after INLINE_TIME, or when the front end's interrupt flag is
/// set, saying how far they got (D5).
// spec: input/kmacro#R126
#[test]
fn normal_and_at_colon_inside_a_macro_stop_after_their_time_or_on_c_g() {
    let lines = vec!["x"; 40].join("\n");
    let set = |ed: &mut Editor, name: &str, text: &str| {
        let ran = ed.run_command_with_args(
            "evil-set-register",
            None,
            vec![Value::Str(name.into()), Value::Str(text.into())],
        );
        assert!(!matches!(ran, KeyOutcome::Failed { .. }), "{ran:?}");
    };
    // The front end asked to stop: the inline `:normal` stops before its first line.
    let mut ed = evil(&lines, 0);
    set(&mut ed, "c", ":%normal A!<CR>");
    ed.interrupt_flag()
        .store(true, std::sync::atomic::Ordering::SeqCst);
    feed(&mut ed, "@c");
    ed.kmacro_finish();
    assert!(!ed.text().contains('!'), "{}", ed.text());
    let message = ed.message().unwrap_or_default().to_owned();
    assert!(
        message.contains(":normal stopped after 0 of 40 lines: stopped by C-g"),
        "{message}"
    );
    // Without it, the same macro runs to the end.
    feed(&mut ed, "@c");
    ed.kmacro_finish();
    assert_eq!(ed.text().matches("x!").count(), 40);
    // Too long: it stops and says how far it got.
    let mut ed = evil(&lines, 0);
    set(&mut ed, "c", ":%normal A!<CR>");
    ed.set_monotonic_clock(jumping_clock);
    feed(&mut ed, "@c");
    ed.kmacro_finish();
    let message = ed.message().unwrap_or_default().to_owned();
    assert!(message.contains(":normal stopped after"), "{message}");
    assert!(message.contains("cannot be played in slices"), "{message}");
    // `@:` typed by a macro: inline, and bounded the same way.
    let mut ed = evil(&lines, 0);
    feed(&mut ed, ":d\n");
    set(&mut ed, "d", "3@:");
    ed.set_monotonic_clock(jumping_clock);
    feed(&mut ed, "@d");
    ed.kmacro_finish();
    let message = ed.message().unwrap_or_default().to_owned();
    assert!(
        message.contains("@: stopped after 1 of 3 times"),
        "{message}"
    );
    // At the top `@:` is a playback: a count of 30 deletes 30 lines.
    let mut ed = evil(&lines, 0);
    feed(&mut ed, ":d\n30@:");
    ed.kmacro_finish();
    assert_eq!(ed.text().lines().count(), 40 - 31);
}

/// A slice of a scheduled playback ends only between key sequences: never after `d` of
/// `dw`, where a key served between slices would land inside the macro's (D6).
// spec: input/kmacro#R127
#[test]
fn a_slice_ends_only_between_key_sequences() {
    let mut ed = evil("one two three four", 0);
    feed(&mut ed, "qadwq");
    assert_eq!(ed.text(), "two three four");
    ed.set_kmacro_slice_keys(Some(1));
    feed(&mut ed, "2@a");
    // The first slice typed `d` and went on to `w`, though a slice is one key here.
    assert_eq!(ed.text(), "three four");
    assert!(ed.executing_kbd_macro());
    ed.kmacro_finish();
    assert_eq!(ed.text(), "four");
    // A count is part of the sequence too: `3x` is not cut after `3`.
    let mut ed = evil("abcdefgh", 0);
    feed(&mut ed, "qa3xq");
    assert_eq!(ed.text(), "defgh");
    ed.set_kmacro_slice_keys(Some(1));
    feed(&mut ed, "@a");
    assert_eq!(ed.text(), "gh");
}

/// Before asking about an external command the playback goes back only when nothing but
/// point, pending keys and prompts changed: here its keys made a buffer, which typing
/// them again would make twice, so it stops instead (D7).
// spec: input/kmacro#R128
#[test]
fn a_playback_that_made_a_buffer_stops_rather_than_go_back_and_ask() {
    let mut ed = evil("abc", 0);
    let runs = external_command(&mut ed);
    ed.define_command(
        Command::new(
            "test-make-and-ask",
            Effect::Local,
            "Makes a buffer and asks.",
            source(),
        )
        .keys(&[(GLOBAL_LAYER, "C-c m")])
        .run(|ed, _| {
            ed.create_buffer("made");
            ed.prompt(Prompt::call("Name: ", |ed, _| {
                ed.run_command("test-external", None);
                Ok(AfterPrompt::Done)
            }))
        }),
    );
    feed(&mut ed, "qa<C-c>mok\nq");
    assert_eq!(runs.load(Ordering::SeqCst), 1, "recording runs it");
    let buffers = ed.buffers().len();
    feed(&mut ed, "@a");
    ed.kmacro_finish();
    assert!(ed.minibuffer().is_none(), "no question: it cannot go back");
    assert!(!ed.executing_kbd_macro());
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    assert_eq!(ed.buffers().len(), buffers + 1, "made once, not twice");
    let message = ed.message().unwrap_or_default().to_owned();
    assert!(message.contains("cannot ask first"), "{message}");
}

/// Play `@a` as the session does, until it waits for the Lisp command its key ran, which
/// the session gave invoke `id`.
fn play_until_lisp(ed: &mut Editor, keys: &str, id: u64) {
    for chord in chords(keys) {
        ed.handle_key(chord);
    }
    while let Some((chord, from_macro)) = ed.kmacro_next_key() {
        let outcome = ed.handle_key(chord);
        if from_macro {
            let fed = match outcome {
                KeyOutcome::Remote(_) => edom_core::kmacro::KmacroFed::Waiting(id),
                other => edom_core::kmacro::KmacroFed::of_core(&other),
            };
            ed.kmacro_after_key(fed);
        }
    }
}

fn lisp_command_on(ed: &mut Editor, name: &str, key: &str) {
    ed.define_command_with(
        edom_core::CommandSpec {
            name: name.to_owned(),
            effect: Effect::Local,
            doc: "A Lisp command.".to_owned(),
            source: source(),
        },
        edom_core::Handler::Remote,
    );
    ed.bind_key_str(GLOBAL_LAYER, key, name).unwrap();
}

/// While a playback waits for its Lisp command, only that invoke's commands are its: a
/// timer's external command runs; the waited command's is refused until asked (D8).
// spec: input/kmacro#R129
#[test]
fn only_the_waited_invokes_commands_are_the_playbacks() {
    let mut ed = evil("abc", 0);
    ed.set_kmacro_driver(true);
    let runs = external_command(&mut ed);
    lisp_command_on(&mut ed, "test-lisp", "C-c l");
    feed(&mut ed, "qa<C-c>lxq");
    play_until_lisp(&mut ed, "@a", 7);
    assert!(ed.executing_kbd_macro(), "it waits for invoke 7");
    let buffer = ed.current_buffer();
    // A timer's code (invoke 9) runs an external command: not the macro's.
    let timer = ed.run_command_for_invoke(
        9,
        ("test-timer", Effect::External),
        buffer,
        "test-external",
        None,
        Vec::new(),
    );
    assert!(timer.is_ok(), "{timer:?}");
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    // The waited command's own is the macro's: refused until the owner says yes.
    let waited = ed.run_command_for_invoke(
        7,
        ("test-lisp", Effect::External),
        buffer,
        "test-external",
        None,
        Vec::new(),
    );
    assert_eq!(waited.unwrap_err().kind, edom_core::kmacro::KMACRO_EXTERNAL);
    assert_eq!(runs.load(Ordering::SeqCst), 1);
}

/// A playback waiting for a Lisp command stops when the runtime is dropped (reload-init,
/// restart-lisp), saying so, and the keys typed meanwhile are typed after it (D9).
// spec: input/kmacro#R130
#[test]
fn a_playback_waiting_for_a_dropped_runtime_stops() {
    let mut ed = evil("abcdef", 0);
    ed.set_kmacro_driver(true);
    lisp_command_on(&mut ed, "test-lisp", "C-c l");
    feed(&mut ed, "qa<C-c>lxq");
    // Recording ran the `x`.
    let before = ed.text();
    play_until_lisp(&mut ed, "@a", 7);
    assert!(ed.executing_kbd_macro());
    // Typed while it waits: held.
    assert_eq!(feed(&mut ed, "$"), KeyOutcome::Pending);
    ed.kmacro_lisp_gone();
    assert!(!ed.executing_kbd_macro());
    let message = ed.message().unwrap_or_default().to_owned();
    assert!(message.contains("Lisp runtime was restarted"), "{message}");
    // The held key is typed now; the macro's `x` is not.
    while let Some((chord, _)) = ed.kmacro_next_key() {
        ed.handle_key(chord);
    }
    assert_eq!(ed.text(), before);
    assert_eq!(ed.point(), before.chars().count() - 1);
    // With nothing waiting, it changes nothing.
    ed.kmacro_lisp_gone();
    assert_eq!(ed.text(), before);
}

/// A macro's name must read back as an identifier, so that `insert-kbd-macro`'s form
/// loads: names the reader takes as a number or as `.` are refused (D10).
// spec: input/kmacro#R131
#[test]
fn names_that_read_as_numbers_are_refused() {
    let mut ed = emacs("", 0);
    let keys = edom_core::kmacro::parse_keys("a").unwrap();
    for bad in ["1", "+1", "1e3", "1/2", ".5", "+inf.0", ".", "12.5"] {
        let refused = ed.define_kbd_macro(bad, keys.clone());
        let error = refused.expect_err(bad);
        assert_eq!(error.kind, edom_core::kmacro::KMACRO_ERROR, "{bad}");
        assert!(error.message.starts_with("Not a name for a macro"), "{bad}");
    }
    for good in ["a1", "+", "...", "x.5", "go-1", "1+"] {
        assert!(ed.define_kbd_macro(good, keys.clone()).is_ok(), "{good}");
        assert!(ed.kbd_macro_form(good).is_ok(), "{good}");
    }
}

/// `kmacro-bind-to-key` refuses a prefix key, and binds a key with punctuation under a
/// name it accepts (D11).
// spec: input/kmacro#R132
#[test]
fn bind_to_key_refuses_a_prefix_and_takes_punctuation() {
    let mut ed = emacs("", 0);
    feed(&mut ed, "<C-x>(ok<C-x>)");
    let refused = run(
        &mut ed,
        "kmacro-bind-to-key",
        vec![Value::Str("C-x".into())],
    );
    assert!(matches!(refused, KeyOutcome::Failed { .. }), "{refused:?}");
    let message = ed.message().unwrap_or_default().to_owned();
    assert!(message.contains("prefix"), "{message}");
    // `C-x C-f` still reaches its command: nothing was bound over the prefix.
    assert!(ed
        .describe_key(&"C-x C-f".parse().unwrap())
        .is_some_and(|found| !found.command.starts_with("kmacro-key")));
    let bound = run(
        &mut ed,
        "kmacro-bind-to-key",
        vec![Value::Str("C-c ,".into())],
    );
    assert!(!matches!(bound, KeyOutcome::Failed { .. }), "{bound:?}");
    feed(&mut ed, "<C-c>,");
    assert_eq!(ed.text(), "okok");
}

/// Keys from outside edom (`@+`: what another application copied) ask about each external
/// command; a yes is for that command, once. A macro the owner recorded keeps one yes for
/// the playback (D12, the owner's decision).
// spec: input/kmacro#R60
#[test]
fn keys_from_the_pasteboard_ask_about_each_external_command() {
    let mut ed = evil("abc", 0);
    let runs = external_command(&mut ed);
    ed.clipboard_arrived("<C-c>xl<C-c>x".to_owned());
    feed(&mut ed, "@+");
    assert!(ed.minibuffer().is_some_and(|m| m.owner_only()), "asked");
    feed(&mut ed, "y");
    ed.kmacro_finish();
    assert_eq!(runs.load(Ordering::SeqCst), 1, "the yes was for one run");
    assert!(
        ed.minibuffer().is_some_and(|m| m.owner_only()),
        "asked again for the second"
    );
    feed(&mut ed, "y");
    ed.kmacro_finish();
    assert_eq!(runs.load(Ordering::SeqCst), 2);
    assert!(ed.minibuffer().is_none());
    assert!(!ed.executing_kbd_macro());
    // `n` to the second stops it.
    ed.clipboard_arrived("<C-c>xh<C-c>x".to_owned());
    feed(&mut ed, "@+y");
    ed.kmacro_finish();
    assert_eq!(runs.load(Ordering::SeqCst), 3);
    feed(&mut ed, "n");
    assert_eq!(runs.load(Ordering::SeqCst), 3);
    assert!(!ed.executing_kbd_macro());

    // The owner's own macro: one yes for the playback, as before.
    let mut ed = evil("abc", 0);
    let runs = external_command(&mut ed);
    feed(&mut ed, "qa<C-c>xl<C-c>xq");
    assert_eq!(runs.load(Ordering::SeqCst), 2, "recording runs them");
    feed(&mut ed, "@ay");
    ed.kmacro_finish();
    assert_eq!(runs.load(Ordering::SeqCst), 4);
    assert!(ed.minibuffer().is_none());
}

/// A prompt answered while recording by `RET` on the first-ranked candidate is played back
/// as that candidate, typed in full: a ranking that changed since takes no other (D13).
// spec: input/kmacro#R134
#[test]
fn a_candidate_taken_while_recording_is_taken_again_at_playback() {
    use std::sync::Mutex;
    let mut ed = evil("", 0);
    let offered = Arc::new(Mutex::new(vec!["apple", "apricot"]));
    let answers = Arc::new(Mutex::new(Vec::<String>::new()));
    let (list, got) = (offered.clone(), answers.clone());
    ed.define_command(
        Command::new("test-pick", Effect::Local, "Picks a fruit.", source())
            .keys(&[(GLOBAL_LAYER, "C-c f")])
            .run(move |ed, _| {
                let got = got.clone();
                let candidates = list
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|c| edom_core::Candidate::new(*c))
                    .collect();
                ed.prompt(
                    Prompt::call("Fruit: ", move |_, answer| {
                        got.lock().unwrap().push(answer.to_owned());
                        Ok(AfterPrompt::Done)
                    })
                    .candidates(candidates)
                    .require_match(true),
                )
            }),
    );
    feed(&mut ed, "qa<C-c>fap\nq");
    assert_eq!(*answers.lock().unwrap(), ["apple"]);
    assert_eq!(register(&ed, 'a').as_deref(), Some("C-c fapple RET"));
    // A shorter match now ranks first for `ap`; the macro still takes apple.
    offered.lock().unwrap().insert(0, "apex");
    feed(&mut ed, "@a");
    ed.kmacro_finish();
    assert_eq!(*answers.lock().unwrap(), ["apple", "apple"]);
    // What was typed is kept when it is the answer itself.
    answers.lock().unwrap().clear();
    feed(&mut ed, "qb<C-c>fapricot\nq");
    assert_eq!(register(&ed, 'b').as_deref(), Some("C-c fapricot RET"));
    assert_eq!(*answers.lock().unwrap(), ["apricot"]);
}

/// `execute-kbd-macro` takes a string as keys, as Emacs's does; a macro's name only when
/// the Lisp says it is one (a symbol: the third argument true) (D14).
// spec: input/kmacro#R121
#[test]
fn execute_kbd_macro_takes_a_string_as_keys_even_when_a_macro_has_that_name() {
    let mut ed = emacs("", 0);
    let keys = edom_core::kmacro::parse_keys("x y").unwrap();
    ed.define_kbd_macro("ab", keys).unwrap();
    run(&mut ed, "execute-kbd-macro", vec![Value::Str("ab".into())]);
    ed.kmacro_finish();
    assert_eq!(ed.text(), "ab", "typed as keys");
    run(
        &mut ed,
        "execute-kbd-macro",
        vec![Value::Str("ab".into()), Value::Int(1), Value::Bool(true)],
    );
    ed.kmacro_finish();
    assert_eq!(ed.text(), "abxy", "played by name");
    let missing = run(
        &mut ed,
        "execute-kbd-macro",
        vec![
            Value::Str("nothing".into()),
            Value::Int(1),
            Value::Bool(true),
        ],
    );
    assert!(matches!(missing, KeyOutcome::Failed { .. }), "{missing:?}");
}

/// The `:` register holds only an ex line the owner typed: one a playback typed whose
/// command the owner then refused does not become it, so `@:` does not run it with no
/// question (spec/input/kmacro.md D15).
// spec: input/kmacro#R136
#[test]
fn a_refused_line_a_macro_typed_is_not_the_colon_register() {
    let mut ed = evil("abc", 0);
    feed(&mut ed, ":s/a/A/<RET>");
    assert_eq!(
        ed.evil_get_register(':').unwrap().as_deref(),
        Some("s/a/A/")
    );
    ed.evil_set_register('a', ":!echo hi\r").unwrap();
    feed(&mut ed, "@a");
    ed.kmacro_finish();
    let asked = ed.minibuffer().map(|m| m.prompt().to_owned());
    assert!(
        asked.as_deref().is_some_and(|q| q.contains("Run it?")),
        "{asked:?}"
    );
    feed(&mut ed, "n");
    assert!(!ed.executing_kbd_macro());
    assert_eq!(
        ed.evil_get_register(':').unwrap().as_deref(),
        Some("s/a/A/")
    );
}
