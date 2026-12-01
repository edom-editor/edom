//! Vim's registers in evil (spec/input/evil.md R110 to R139, EV-0034): one store for text
//! and keyboard macros, driven through `Editor::handle_key`.

use edom_core::evil::registers::{RegisterKind, RegisterText, REGISTER_ERROR};
use edom_core::principal::Principal;
use edom_core::{
    error_kind, AfterPrompt, Editor, KeyChord, KeyOutcome, Op, Prompt, TxnSource, Value,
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

/// Test key notation: each character is a key, `<...>` a chord by name (`<ESC>`, `<C-r>`);
/// `<lt>` is `<`.
fn chords(keys: &str) -> Vec<KeyChord> {
    let mut out = Vec::new();
    let mut rest = keys;
    while let Some(c) = rest.chars().next() {
        if c == '<' {
            if let Some(close) = rest.find('>') {
                let inner = &rest[1..close];
                let chord = if inner == "lt" {
                    Some(KeyChord::char('<'))
                } else {
                    inner
                        .parse()
                        .ok()
                        .or_else(|| format!("<{inner}>").parse().ok())
                };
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

/// Register `name`'s text, if it holds any.
fn reg(ed: &mut Editor, name: char) -> Option<String> {
    ed.evil_get_register(name).unwrap()
}

fn reg_kind(ed: &mut Editor, name: char) -> Option<RegisterKind> {
    ed.evil_register(name).unwrap().map(|r| r.kind)
}

fn unnamed(ed: &Editor) -> Option<String> {
    ed.kill_ring().last().cloned()
}

fn failed_kind(outcome: KeyOutcome) -> String {
    match outcome {
        KeyOutcome::Failed { error, .. } => error.kind,
        other => panic!("not a failure: {other:?}"),
    }
}

// spec: input/evil#R110, input/evil#R112, input/evil#R113
#[test]
fn yanks_and_deletes_fill_vims_registers() {
    let mut ed = evil("one two\nthree\nfour\nfive", 0);
    feed(&mut ed, "yw");
    assert_eq!(reg(&mut ed, '0').as_deref(), Some("one "));
    assert_eq!(reg(&mut ed, '"').as_deref(), Some("one "));
    assert_eq!(reg_kind(&mut ed, '0'), Some(RegisterKind::Chars));
    // A delete within a line is a small delete: `-`, not `1`.
    feed(&mut ed, "dw");
    assert_eq!(reg(&mut ed, '-').as_deref(), Some("one "));
    assert_eq!(reg(&mut ed, '1'), None);
    assert_eq!(unnamed(&ed).as_deref(), Some("one "));
    // Lines go to 1, and the older ones move up.
    feed(&mut ed, "dd");
    assert_eq!(reg(&mut ed, '1').as_deref(), Some("two\n"));
    assert_eq!(reg_kind(&mut ed, '1'), Some(RegisterKind::Lines));
    feed(&mut ed, "dd");
    assert_eq!(reg(&mut ed, '1').as_deref(), Some("three\n"));
    assert_eq!(reg(&mut ed, '2').as_deref(), Some("two\n"));
    // The yank stays in 0 through the deletes.
    assert_eq!(reg(&mut ed, '0').as_deref(), Some("one "));
    feed(&mut ed, "\"0P");
    assert_eq!(ed.text(), "one four\nfive");
    feed(&mut ed, "\"2p");
    assert_eq!(ed.text(), "one four\ntwo\nfive");
}

// spec: input/evil#R113
#[test]
fn numbered_registers_shift_to_nine_and_some_motions_always_fill_one() {
    let lines: Vec<String> = (0..11).map(|n| format!("l{n}")).collect();
    let mut ed = evil(&lines.join("\n"), 0);
    for _ in 0..10 {
        feed(&mut ed, "dd");
    }
    assert_eq!(reg(&mut ed, '1').as_deref(), Some("l9\n"));
    assert_eq!(reg(&mut ed, '5').as_deref(), Some("l5\n"));
    assert_eq!(reg(&mut ed, '9').as_deref(), Some("l1\n"));
    // `d%` within a line fills 1 and `-` both, as Vim's.
    let mut ed = evil("x (a) y", 2);
    feed(&mut ed, "d%");
    assert_eq!(ed.text(), "x  y");
    assert_eq!(reg(&mut ed, '1').as_deref(), Some("(a)"));
    assert_eq!(reg(&mut ed, '-').as_deref(), Some("(a)"));
}

// spec: input/evil#R111, input/evil#R112, input/evil#R114, input/evil#R115
#[test]
fn named_registers_append_and_the_black_hole_keeps_nothing() {
    let mut ed = evil("alpha\nbeta\ngamma", 0);
    feed(&mut ed, "\"ayy");
    assert_eq!(reg(&mut ed, 'a').as_deref(), Some("alpha\n"));
    assert_eq!(reg_kind(&mut ed, 'a'), Some(RegisterKind::Lines));
    // The unnamed register follows; 0 takes only yanks made without a name.
    assert_eq!(unnamed(&ed).as_deref(), Some("alpha\n"));
    assert_eq!(reg(&mut ed, '0'), None);
    feed(&mut ed, "j\"Ayy");
    assert_eq!(reg(&mut ed, 'a').as_deref(), Some("alpha\nbeta\n"));
    assert_eq!(unnamed(&ed).as_deref(), Some("alpha\nbeta\n"));
    // Characters appended to lines are a line of their own.
    feed(&mut ed, "j\"Ayw");
    assert_eq!(reg(&mut ed, 'a').as_deref(), Some("alpha\nbeta\ngamma\n"));
    // The black hole: nothing stored, the unnamed register as it was.
    let before = unnamed(&ed);
    feed(&mut ed, "\"_dd");
    assert_eq!(ed.text(), "alpha\nbeta");
    assert_eq!(unnamed(&ed), before);
    assert_eq!(reg(&mut ed, '1'), None);
    feed(&mut ed, "gg\"ap");
    assert_eq!(ed.text(), "alpha\nalpha\nbeta\ngamma\nbeta");
    // Characters to characters run on.
    let mut ed = evil("one two", 0);
    feed(&mut ed, "\"byiww\"Byiw");
    assert_eq!(reg(&mut ed, 'b').as_deref(), Some("onetwo"));
    assert_eq!(reg(&mut ed, 'B').as_deref(), Some("onetwo"));
}

// spec: input/evil#R111
#[test]
fn a_count_may_come_before_or_after_the_register_and_the_name_is_for_one_command() {
    let mut ed = evil("a\nb\nc\nd", 0);
    feed(&mut ed, "2\"ayy");
    assert_eq!(reg(&mut ed, 'a').as_deref(), Some("a\nb\n"));
    feed(&mut ed, "\"b3yy");
    assert_eq!(reg(&mut ed, 'b').as_deref(), Some("a\nb\nc\n"));
    // A command that does not use the register lets it go: `yy` after `"cj` is unnamed.
    feed(&mut ed, "\"cjyy");
    assert_eq!(reg(&mut ed, 'c'), None);
    assert_eq!(reg(&mut ed, '0').as_deref(), Some("b\n"));
    // ESC drops it too.
    feed(&mut ed, "\"d<ESC>yy");
    assert_eq!(reg(&mut ed, 'd'), None);
}

// spec: input/evil#R111, input/evil#R116, input/evil#R118
#[test]
fn bad_names_read_only_registers_and_empty_registers_fail_or_say_so() {
    let mut ed = evil("abc", 0);
    assert_eq!(failed_kind(feed(&mut ed, "\"!")), REGISTER_ERROR);
    assert_eq!(
        ed.message(),
        Some("register-error: Invalid register name: !")
    );
    // The expression register needs the control Lisp, which this editor has not
    // (tests/evil_expression.rs has the rest).
    assert_eq!(failed_kind(feed(&mut ed, "\"=")), "no-lisp");
    assert!(ed.message().unwrap().contains("expression register"));
    // Writing a read-only register fails before anything is deleted.
    assert_eq!(failed_kind(feed(&mut ed, "\".dd")), REGISTER_ERROR);
    assert_eq!(
        ed.message(),
        Some("register-error: Register . is read-only")
    );
    assert_eq!(ed.text(), "abc");
    assert_eq!(failed_kind(feed(&mut ed, "\":x")), REGISTER_ERROR);
    assert_eq!(ed.text(), "abc");
    // An empty register puts nothing and says so.
    feed(&mut ed, "\"qp");
    assert_eq!(ed.text(), "abc");
    assert_eq!(ed.message(), Some("Nothing in register q"));
}

// spec: input/evil#R116
#[test]
fn the_read_only_registers_hold_the_last_insert_ex_line_search_and_buffers() {
    let mut ed = evil("x", 0);
    feed(&mut ed, "ahelp<DEL>lo<ESC>");
    assert_eq!(reg(&mut ed, '.').as_deref(), Some("hello"));
    feed(&mut ed, "\".p");
    assert_eq!(ed.text(), "xhellohello");
    // The last ex line typed at `:`.
    feed(&mut ed, ":s/h/H/\n");
    assert_eq!(ed.text(), "xHellohello");
    assert_eq!(reg(&mut ed, ':').as_deref(), Some("s/h/H/"));
    // The last search.
    feed(&mut ed, "/llo\n");
    assert_eq!(reg(&mut ed, '/').as_deref(), Some("llo"));
    // No file: `%` is empty. `#` is the buffer before.
    assert_eq!(reg(&mut ed, '%'), None);
    let first = ed.current_buffer();
    let other = ed.create_buffer("other");
    ed.switch_to_buffer(other).unwrap();
    ed.switch_to_buffer(first).unwrap();
    assert_eq!(reg(&mut ed, '#').as_deref(), Some("other"));
}

// spec: input/evil#R118
#[test]
fn visual_paste_from_a_register_leaves_the_replaced_text_unnamed() {
    let mut ed = evil("one two", 0);
    feed(&mut ed, "\"ayiwwviw\"ap");
    assert_eq!(ed.text(), "one one");
    assert_eq!(reg(&mut ed, 'a').as_deref(), Some("one"));
    // evil-kill-on-visual-paste: what was replaced is the unnamed register.
    assert_eq!(unnamed(&ed).as_deref(), Some("two"));
}

// spec: input/evil#R117
#[test]
fn plus_and_star_are_the_pasteboard_for_the_owner() {
    let mut ed = evil("word rest", 0);
    // What the front end said the pasteboard holds.
    ed.clipboard_arrived("from app".to_owned());
    feed(&mut ed, "\"+P");
    assert_eq!(ed.text(), "from appword rest");
    feed(&mut ed, "u");
    // `"+yiw` puts the word on the pasteboard; `*` is the same register.
    feed(&mut ed, "\"+yiw");
    let written = ed.clipboard_write().expect("written");
    assert_eq!(written.text, "word");
    assert_eq!(reg(&mut ed, '*').as_deref(), Some("word"));
    // Named explicitly, a delete reaches the pasteboard even while only yanks do.
    ed.set_clipboard_yanks_only(Some(true));
    feed(&mut ed, "\"+dw");
    assert_eq!(
        ed.clipboard_write().map(|w| w.text).as_deref(),
        Some("word ")
    );
    feed(&mut ed, "dw");
    assert_eq!(ed.clipboard_write(), None);
    // A password manager's item is put once and never typed as keys.
    let mut ed = evil("abc", 0);
    ed.clipboard_arrived_marked("hunter2".to_owned(), true);
    assert_eq!(failed_kind(feed(&mut ed, "@+")), REGISTER_ERROR);
    assert_eq!(ed.text(), "abc");
    feed(&mut ed, "\"+P");
    assert_eq!(ed.text(), "hunter2abc");
    feed(&mut ed, "\"+P");
    assert_eq!(ed.text(), "hunter2abc");
    assert_eq!(ed.message(), Some("Nothing in register +"));
}

// spec: input/evil#R119
#[test]
fn registers_lists_what_each_register_holds() {
    let mut ed = evil("alpha\nbeta", 0);
    feed(&mut ed, "\"ayyjyw");
    ed.evil_ex_execute("registers").unwrap();
    let listing = ed.message().unwrap().to_owned();
    assert!(listing.starts_with("Type Name Content\n"), "{listing}");
    assert!(listing.contains("  c  \"\"   beta"), "{listing}");
    assert!(listing.contains("  c  \"0   beta"), "{listing}");
    assert!(listing.contains("  l  \"a   alpha^J"), "{listing}");
    ed.evil_ex_execute("display a").unwrap();
    let only = ed.message().unwrap().to_owned();
    assert_eq!(only, "Type Name Content\n  l  \"a   alpha^J");
    let mut fresh = evil("", 0);
    assert!(fresh.evil_ex_execute("reg").is_err());
}

// spec: input/evil#R120
#[test]
fn c_r_inserts_a_register_in_insert_state_and_in_a_prompt() {
    let mut ed = evil("foo bar", 0);
    feed(&mut ed, "\"ayiwA <C-r>a<ESC>");
    assert_eq!(ed.text(), "foo bar foo");
    // What C-r put is part of the insert, for `.`.
    assert_eq!(reg(&mut ed, '.').as_deref(), Some(" foo"));
    // In the ex line: the register, then the word at point of the buffer below.
    feed(&mut ed, "0w:<C-r>a <C-r><C-w>");
    let prompt = ed.minibuffer_buffer().expect("the ex line is open");
    assert_eq!(ed.buffer(prompt).unwrap().text(), "foo bar");
    feed(&mut ed, "<C-g>");
    // Lines go into a prompt without their last line break.
    feed(&mut ed, "\"lyy:<C-r>l");
    let prompt = ed.minibuffer_buffer().unwrap();
    assert_eq!(ed.buffer(prompt).unwrap().text(), "foo bar foo");
    feed(&mut ed, "<C-g>");
    // A name that is no register fails; an empty one says so.
    assert_eq!(failed_kind(feed(&mut ed, "i<C-r>!")), REGISTER_ERROR);
    feed(&mut ed, "<C-r>z");
    assert_eq!(ed.message(), Some("Nothing in register z"));
}

// spec: input/evil#R121, input/kmacro#R10, input/kmacro#R14
#[test]
fn a_recorded_macro_is_text_that_can_be_put_edited_and_yanked_back() {
    let mut ed = evil("a b c d e f g\n", 0);
    feed(&mut ed, "qadwq");
    assert_eq!(ed.text(), "b c d e f g\n");
    assert_eq!(reg(&mut ed, 'a').as_deref(), Some("dw"));
    // Put it on a line of its own and edit it.
    feed(&mut ed, "o<ESC>\"ap");
    assert_eq!(ed.text(), "b c d e f g\ndw\n");
    feed(&mut ed, "0i2<ESC>");
    assert_eq!(ed.text(), "b c d e f g\n2dw\n");
    // Yank it back into a; delete the line into the black hole.
    feed(&mut ed, "0\"ay$\"_ddgg");
    assert_eq!(reg(&mut ed, 'a').as_deref(), Some("2dw"));
    assert_eq!(ed.text(), "b c d e f g\n");
    feed(&mut ed, "@a");
    assert_eq!(ed.text(), "d e f g\n");
    // Special keys are written in Vim's notation, and read back.
    feed(&mut ed, "qbA!<ESC>q");
    assert_eq!(reg(&mut ed, 'b').as_deref(), Some("A!<Esc>"));
    feed(&mut ed, "@b");
    assert_eq!(ed.text(), "d e f g!!\n");
    // `"ayy` makes the register lines: its line break is typed as RET.
    let mut ed = evil("x\nab\ncd\n", 0);
    feed(&mut ed, "\"ayy");
    feed(&mut ed, "j@a");
    assert_eq!(ed.text(), "x\nb\ncd\n");
}

// spec: input/evil#R121
#[test]
fn any_register_plays_as_keys() {
    let mut ed = evil("xxabc", 0);
    feed(&mut ed, "yl");
    assert_eq!(reg(&mut ed, '0').as_deref(), Some("x"));
    feed(&mut ed, "@0");
    assert_eq!(ed.text(), "xabc");
    feed(&mut ed, "@\"");
    assert_eq!(ed.text(), "abc");
    ed.clipboard_arrived("$x".to_owned());
    feed(&mut ed, "@+");
    assert_eq!(ed.text(), "ab");
    // `@@` plays the register played last.
    ed.evil_set_register('q', "0x").unwrap();
    feed(&mut ed, "@q");
    assert_eq!(ed.text(), "b");
}

// spec: input/evil#R121, input/kmacro#R25, input/kmacro#R40
#[test]
fn a_register_that_types_an_unbound_key_or_too_many_stops_or_fails() {
    let mut ed = evil("abc", 0);
    ed.evil_set_register('a', "x<C-c>Zx").unwrap();
    feed(&mut ed, "@a");
    assert_eq!(ed.text(), "bc");
    let message = ed.message().unwrap_or_default().to_owned();
    assert!(message.contains("C-c Z is undefined"), "{message}");
    ed.evil_set_register('b', &"x".repeat(100_001)).unwrap();
    let outcome = feed(&mut ed, "@b");
    assert_eq!(failed_kind(outcome), "kmacro-error");
    assert_eq!(ed.text(), "bc");
}

// spec: input/evil#R122, input/kmacro#R14
#[test]
fn at_colon_repeats_the_last_ex_line_and_at_at_repeats_that() {
    let mut fresh = evil("abc", 0);
    assert_eq!(failed_kind(feed(&mut fresh, "@:")), REGISTER_ERROR);
    assert_eq!(
        fresh.message(),
        Some("register-error: No previous command line")
    );
    let mut ed = evil("aaa\naaa\naaa", 0);
    feed(&mut ed, ":s/a/b/\n");
    assert_eq!(ed.text(), "baa\naaa\naaa");
    feed(&mut ed, "j@:");
    assert_eq!(ed.text(), "baa\nbaa\naaa");
    feed(&mut ed, "@@");
    assert_eq!(ed.text(), "baa\nbba\naaa");
    feed(&mut ed, "j2@:");
    assert_eq!(ed.text(), "baa\nbba\nbba");
}

// spec: input/evil#R123
#[test]
fn ex_put_delete_and_yank_take_a_register() {
    let mut ed = evil("one\ntwo\nthree\nfour", 0);
    ed.evil_ex_execute("y a").unwrap();
    assert_eq!(reg(&mut ed, 'a').as_deref(), Some("one\n"));
    ed.evil_ex_execute("2y A 2").unwrap();
    assert_eq!(reg(&mut ed, 'a').as_deref(), Some("one\ntwo\nthree\n"));
    ed.evil_ex_execute("4d b").unwrap();
    assert_eq!(reg(&mut ed, 'b').as_deref(), Some("four\n"));
    assert_eq!(ed.text(), "one\ntwo\nthree");
    ed.evil_ex_execute("1put b").unwrap();
    assert_eq!(ed.text(), "one\nfour\ntwo\nthree");
    assert!(ed.evil_ex_execute("put z").is_err());
    assert_eq!(ed.text(), "one\nfour\ntwo\nthree");
}

// spec: input/evil#R124, input/evil#R117
#[test]
fn only_the_owners_commands_write_registers_and_read_the_pasteboard() {
    let mut ed = evil("mine\ntheirs\n", 0);
    feed(&mut ed, "yy");
    let principal = Principal::named("remote-control");
    // A client cannot name a register...
    let named = ed.with_principal(principal.clone(), |ed| feed(ed, "\""));
    assert_eq!(failed_kind(named), error_kind::EFFECT_DENIED);
    // ... and its deletes go to the kill ring alone: never to 1, never played by `@"`.
    ed.with_principal(principal.clone(), |ed| {
        feed(ed, "jdd");
    });
    assert_eq!(unnamed(&ed).as_deref(), Some("theirs\n"));
    assert_eq!(reg(&mut ed, '1'), None);
    assert_eq!(reg(&mut ed, '0').as_deref(), Some("mine\n"));
    assert_eq!(failed_kind(feed(&mut ed, "@\"")), REGISTER_ERROR);
    // The pasteboard registers are the owner's.
    ed.clipboard_arrived("owner's".to_owned());
    let read = ed.with_principal(principal, |ed| ed.evil_get_register('+'));
    assert_eq!(read.unwrap_err().kind, error_kind::EFFECT_DENIED);
}

// spec: input/evil#R128
#[test]
fn a_secret_never_enters_a_register() {
    let mut ed = evil("ok", 0);
    feed(&mut ed, "iok<ESC>");
    ed.prompt(Prompt::call("Password: ", |_, _| Ok(AfterPrompt::Done)).secret())
        .unwrap();
    feed(&mut ed, "hunter2<ESC>\"ayy\"byiwyy0D");
    assert_eq!(reg(&mut ed, 'a'), None);
    assert_eq!(reg(&mut ed, 'b'), None);
    assert_eq!(reg(&mut ed, '.').as_deref(), Some("ok"));
    for name in ['"', '0', '1', '-'] {
        assert!(
            !reg(&mut ed, name).unwrap_or_default().contains("hunter"),
            "{name}"
        );
    }
}

// spec: input/evil#R125, input/evil#R127
#[test]
fn lisp_sets_registers_within_the_bound() {
    let mut ed = evil("", 0);
    let ran = ed.run_command_with_args(
        "evil-set-register",
        None,
        vec![Value::Str("a".to_owned()), Value::Str("line\n".to_owned())],
    );
    assert!(matches!(ran, KeyOutcome::Ran { .. }), "{ran:?}");
    assert_eq!(
        ed.evil_register('a').unwrap(),
        Some(RegisterText {
            text: "line\n".to_owned(),
            kind: RegisterKind::Lines
        })
    );
    assert!(ed.evil_set_register('.', "x").is_err());
    let big = "y".repeat((64 << 20) + 10);
    ed.evil_set_register('c', &big).unwrap();
    assert_eq!(reg(&mut ed, 'c').map(|t| t.len()), Some(64 << 20));
}

/// How many times `needle` is in the buffer.
fn count_in(ed: &Editor, needle: &str) -> usize {
    ed.text().matches(needle).count()
}

// spec: input/evil#R139
#[test]
fn a_password_put_in_insert_state_is_kept_by_neither_dot_nor_the_dot_register() {
    // `C-r +` of a password manager's item, after some typing.
    let mut ed = evil("abc", 0);
    feed(&mut ed, "iok<ESC>");
    assert_eq!(reg(&mut ed, '.').as_deref(), Some("ok"));
    ed.clipboard_arrived_marked("hunter2".to_owned(), true);
    feed(&mut ed, "ax<C-r>+<ESC>");
    assert_eq!(count_in(&ed, "hunter2"), 1, "{}", ed.text());
    // The `.` register keeps none of that visit.
    assert!(!reg(&mut ed, '.').unwrap_or_default().contains("hunter2"));
    // `.` types the keys again: `+` holds nothing now, so no second password.
    feed(&mut ed, "$.");
    assert_eq!(count_in(&ed, "hunter2"), 1, "{}", ed.text());
    // `@.` and `".p` and `C-r .` do not bring it back.
    let _ = feed(&mut ed, "@.");
    let _ = feed(&mut ed, "\".p");
    let _ = feed(&mut ed, "a<C-r>.<ESC>");
    assert_eq!(count_in(&ed, "hunter2"), 1, "{}", ed.text());
    // `:registers` does not show it.
    ed.evil_ex_execute("registers").unwrap();
    assert!(!ed.message().unwrap_or_default().contains("hunter2"));

    // `C-y` in insert state of the item: `.` yanks what the kill ring holds then.
    let mut ed = evil("one ", 0);
    feed(&mut ed, "yiw");
    ed.clipboard_arrived_marked("s3cret".to_owned(), true);
    feed(&mut ed, "A<C-y><ESC>");
    assert_eq!(ed.text(), "one s3cret");
    feed(&mut ed, ".");
    assert_eq!(count_in(&ed, "s3cret"), 1, "{}", ed.text());
    assert!(ed.text().ends_with("one"), "{}", ed.text());

    // An unmarked item is still made again by `.`, as Vim's inserted text is.
    let mut ed = evil("", 0);
    ed.clipboard_arrived("plain".to_owned());
    feed(&mut ed, "a<C-r>+<ESC>.");
    assert_eq!(count_in(&ed, "plain"), 2, "{}", ed.text());
}

// spec: input/evil#R140
#[test]
fn plus_forgets_a_password_once_it_is_put_buried_or_cleared() {
    // Put by `p`: `"+p` does not put it again.
    let mut ed = evil("abc", 0);
    ed.clipboard_arrived_marked("hunter2".to_owned(), true);
    feed(&mut ed, "P");
    assert_eq!(ed.text(), "hunter2abc");
    feed(&mut ed, "\"+P");
    assert_eq!(count_in(&ed, "hunter2"), 1, "{}", ed.text());
    assert_eq!(ed.message(), Some("Nothing in register +"));
    assert_eq!(reg(&mut ed, '+'), None);

    // Buried by another kill.
    let mut ed = evil("one two", 0);
    ed.clipboard_arrived_marked("hunter2".to_owned(), true);
    feed(&mut ed, "dw\"*P");
    assert_eq!(count_in(&ed, "hunter2"), 0, "{}", ed.text());

    // The pasteboard emptied (the password manager's clear): gone from `+` and the ring.
    let mut ed = evil("abc", 0);
    feed(&mut ed, "yl");
    ed.clipboard_arrived_marked("hunter2".to_owned(), true);
    ed.clipboard_arrived(String::new());
    feed(&mut ed, "\"+P");
    assert_eq!(count_in(&ed, "hunter2"), 0, "{}", ed.text());
    assert!(!ed.kill_ring().iter().any(|kill| kill == "hunter2"));
    feed(&mut ed, "P");
    assert_eq!(count_in(&ed, "hunter2"), 0, "{}", ed.text());

    // A second marked item arriving replaces the first, and is itself readable.
    let mut ed = evil("", 0);
    ed.clipboard_arrived_marked("first".to_owned(), true);
    ed.clipboard_arrived_marked("second".to_owned(), true);
    feed(&mut ed, "\"+P");
    assert_eq!(ed.text(), "second");

    // An unmarked item stays in `+` after a put.
    let mut ed = evil("", 0);
    ed.clipboard_arrived("plain".to_owned());
    feed(&mut ed, "P\"+p");
    assert_eq!(ed.text(), "plainplain");
    ed.clipboard_arrived(String::new());
    assert_eq!(reg(&mut ed, '+').as_deref(), Some("plain"));
}
