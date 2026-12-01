//! `.` as Vim's: each case is the text and point before, the keys (a change, then `.`
//! or `N.`), and the text and point after. The expected results are Vim 9's, from
//! `vim -u NONE -N -es` with `shiftwidth=4 expandtab` and the keys fed with
//! `feedkeys(KEYS, "xt")` (positions in characters from the buffer's start), with one
//! change for the owner's `evil-move-cursor-back nil` (EV-0006, spec/input/evil.md#R4):
//! leaving insert state leaves the cursor where it was (`InsertLeavePre` notes the column,
//! `InsertLeave` puts it back, onto the line's last character when it is past it).

use edom_core::principal::Principal;
use edom_example_config as example_config;

use edom_core::kmacro::KmacroFed;
use edom_core::{
    CommandSpec, Editor, Effect, Handler, KeyChord, KeyOutcome, Op, SourceLoc, TxnSource,
    GLOBAL_LAYER,
};

/// An editor in evil normal state whose buffer holds `text`, with point at `point`.
fn evil(text: &str, point: usize) -> Editor {
    let mut ed = example_config::editor();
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

/// Test key notation: each character is a key, `<...>` a chord in protocol syntax
/// (`<ESC>`, `<C-v>`, `<CR>` for `RET`, `<DEL>`), `<lt>` the `<` key.
fn chords(keys: &str) -> Vec<KeyChord> {
    let mut out = Vec::new();
    let mut rest = keys;
    while let Some(c) = rest.chars().next() {
        if c == '<' {
            if let Some(close) = rest.find('>') {
                let inner = &rest[1..close];
                let chord = match inner {
                    "lt" => Some(KeyChord::char('<')),
                    "CR" => "RET".parse().ok(),
                    _ => inner
                        .parse()
                        .ok()
                        .or_else(|| format!("<{inner}>").parse().ok()),
                };
                if let Some(chord) = chord {
                    out.push(chord);
                    rest = &rest[close + 1..];
                    continue;
                }
            }
        }
        out.push(KeyChord::char(c));
        rest = &rest[c.len_utf8()..];
    }
    out
}

fn feed(ed: &mut Editor, keys: &str) {
    for chord in chords(keys) {
        ed.handle_key(chord);
    }
}

/// Run every case and fail once, listing each case whose result is not Vim's.
fn check(cases: &[(&str, usize, &str, &str, usize)]) {
    let mut wrong = Vec::new();
    for (text, point, keys, want_text, want_point) in cases {
        let mut ed = evil(text, *point);
        feed(&mut ed, keys);
        let got = (ed.text(), ed.point());
        if (got.0.as_str(), got.1) != (*want_text, *want_point) {
            wrong.push(format!(
                "{keys:?} on {text:?} at {point}: got {:?} at {}, Vim gives {want_text:?} at {want_point}",
                got.0, got.1
            ));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {} cases differ from Vim:\n{}",
        wrong.len(),
        cases.len(),
        wrong.join("\n")
    );
}

/// Normal-state changes: operators with motions and text objects, single-key edits, puts with registers, shifts, case operators, the insert commands and `R`.
// spec: input/evil#R80, input/evil#R81, input/evil#R130
#[test]
fn operators_motions_and_text_objects() {
    check(&[
        ("one two three four five", 0, "dw.", "three four five", 0),
        (
            "one two three four five six seven",
            0,
            "d2w.",
            "five six seven",
            0,
        ),
        (
            "one two three four five six seven",
            0,
            "d2w3.",
            "six seven",
            0,
        ),
        (
            "one two three four five six seven",
            0,
            "2dw3.",
            "six seven",
            0,
        ),
        ("one two three four five six seven", 0, "3dw.", "seven", 0),
        ("one two three", 0, "ciwfoo<ESC>w.", "foo foo three", 7),
        ("one two three", 0, "cwX<ESC>w.", "X X three", 3),
        ("one two three four", 0, "c2wX<ESC>w.", "X X", 2),
        ("a,b,c,d", 0, "df,.", "c,d", 0),
        ("a,b,c,d,e,f", 0, "dt,l.", ",,c,d,e,f", 1),
        ("one two three", 0, "de.", " three", 0),
        ("a\nb\nc\nd\ne\nf\ng", 0, "dd.", "c\nd\ne\nf\ng", 0),
        ("a\nb\nc\nd\ne\nf\ng", 0, "2dd.", "e\nf\ng", 0),
        ("a\nb\nc\nd\ne\nf\ng", 0, "2dd3.", "f\ng", 0),
        ("a\nb\nc\nd\ne\nf\ng", 0, "dj.", "e\nf\ng", 0),
        ("abcdefgh", 0, "x.", "cdefgh", 0),
        ("abcdefgh", 4, "X.", "abefgh", 2),
        ("abcdefghijkl", 0, "3x.", "ghijkl", 0),
        ("abcdefghijkl", 0, "x5.", "ghijkl", 0),
        ("abcdefghijkl", 6, "2X.", "abghijkl", 2),
        ("abcdefgh", 0, "rzl.", "zzcdefgh", 1),
        ("abcdefghij", 0, "3rz4l.", "zzzdefzzzj", 8),
        ("abcdefgh", 0, "~.", "ABcdefgh", 2),
        ("abcdefgh", 0, "3~.", "ABCDEFgh", 6),
        ("a\nb\nc\nd\ne\nf", 0, "J.", "a b c\nd\ne\nf", 3),
        ("a\nb\nc\nd\ne\nf", 0, "3J.", "a b c d e\nf", 7),
        ("one\ntwo", 0, "yyp.", "one\none\none\ntwo", 8),
        ("one two", 0, "yiwP.", "ononeeone two", 4),
        ("one two", 0, "yiw$p.", "one twooneone", 12),
        ("one two", 0, "yiw2p.", "ooneoneoneonene two", 12),
        (
            "one\ntwo\nthree",
            0,
            "\"ayyj\"ap.",
            "one\ntwo\none\none\nthree",
            12,
        ),
        ("one two", 0, "\"ayiww\"aP.", "one ononeetwo", 8),
        ("a\nb\nc\nd", 0, ">>j.", "    a\n    b\nc\nd", 10),
        ("a\nb\nc\nd", 0, "2>>jj.", "    a\n    b\n    c\n    d", 16),
        ("a\nb\nc\nd", 0, ">j.", "        a\n        b\nc\nd", 8),
        ("        a\nb", 0, "<lt><lt>.", "a\nb", 0),
        ("one two three", 0, "gUiww.", "ONE TWO three", 4),
        ("one two three", 0, "gUww.", "ONE TWO three", 4),
        ("one\ntwo\nthree", 0, "gUUj.", "ONE\nTWO\nthree", 4),
        ("one\ntwo\nthree", 0, "g~~j.", "ONE\nTWO\nthree", 4),
        ("ONE TWO", 0, "guiww.", "one two", 4),
        ("one\ntwo\nthree", 0, "ccX<ESC>j.", "X\nX\nthree", 2),
        ("one two\nthree four", 4, "CX<ESC>j.", "one X\nthreX", 10),
        ("one two\nthree four", 4, "Dj.", "one \nthr", 7),
        ("abcdef", 0, "sX<ESC>l.", "XbXdef", 3),
        ("abcdefgh", 0, "2sX<ESC>l.", "XcXfgh", 3),
        ("one\ntwo\nthree", 0, "SX<ESC>j.", "X\nX\nthree", 2),
        ("one\ntwo", 0, "oX<ESC>.", "one\nX\nX\ntwo", 6),
        ("one\ntwo", 0, "OX<ESC>.", "X\nX\none\ntwo", 0),
        ("abc", 0, "aX<ESC>.", "aXbXc", 4),
        ("abc\ndef", 0, "AX<ESC>j.", "abcX\ndefX", 8),
        ("abc\n  def", 0, "IX<ESC>j.", "Xabc\n  Xdef", 8),
        ("abc", 1, "iX<ESC>.", "aXXbc", 3),
        ("abcdefgh", 0, "Rxy<ESC>l.", "xycxyfgh", 5),
        ("abcdefgh", 0, "2Rxy<ESC>l.", "xyxyexyxy", 8),
        ("ab", 0, "Rxyz<ESC>0.", "xyz", 2),
    ]);
}

/// Counts: a count to `.` replaces the original command's whole count; a count on an insert command repeats the text, and `.` repeats that.
// spec: input/evil#R81, input/evil#R129
#[test]
fn counts_replace_the_whole_count_and_repeat_inserts() {
    check(&[
        ("abc", 0, "3ix<ESC>", "xxxabc", 3),
        ("abc", 0, "3ix<ESC>.", "xxxxxxabc", 6),
        ("abc", 0, "3ix<ESC>2.", "xxxxxabc", 5),
        ("abc", 0, "ix<ESC>4.", "xxxxxabc", 5),
        ("abc", 0, "3ax<ESC>.", "axxxbxxxc", 8),
        ("abc\ndef", 0, "3Ax<ESC>j.", "abcxxx\ndefxxx", 12),
        ("abc\ndef", 0, "2Ix<ESC>j.", "xxabc\nxxdef", 8),
        ("abc", 0, "2ox<ESC>.", "abc\nx\nx\nx\nx", 10),
        ("abc", 0, "2Ox<ESC>.", "x\nx\nx\nx\nabc", 4),
        ("abc", 0, "2ixy<ESC>.", "xyxyxyxyabc", 8),
        ("abc", 0, "3ia<CR>b<ESC>", "a\nba\nba\nbabc", 9),
    ]);
}

/// Insert-state edits: `DEL`, `C-w`, `C-u` are typed again; `C-r` inserts the text it inserted then, not what the register holds now.
// spec: input/evil#R132, input/evil#R136
#[test]
fn insert_state_edits_repeat_the_text_inserted() {
    check(&[
        ("abc", 0, "ifoo<C-w>bar<ESC>.", "barbarabc", 6),
        ("abc", 0, "iab<DEL>c<ESC>.", "acacabc", 4),
        // C-u in insert state is universal-argument, as evil's is (evil-want-C-u-delete
        // nil): x is typed four times, and the keys again by `.`.
        ("abc", 0, "ifoo<C-u>x<ESC>.", "fooxxxxfooxxxxabc", 14),
        ("one two", 0, "yiwA <C-r>\"<ESC>.", "one two one one", 14),
        (
            "one two",
            0,
            "\"ayiwA <C-r>a<ESC>0\"ayl$.",
            "one two one one",
            14,
        ),
        (
            "one two",
            0,
            "\"ayiwA <C-r>a<ESC>\"byiw\"Ayiw.",
            "one two one one",
            14,
        ),
    ]);
}

/// Visual changes repeat over the same extent from point: as many lines, as many characters on a line, a block of the same size.
// spec: input/evil#R131, input/evil#R137
#[test]
fn visual_changes_repeat_over_the_same_extent() {
    check(&[
        (
            "one two three\nfour five six\nseven eight nine",
            0,
            "Vjd.",
            "",
            0,
        ),
        ("a\nb\nc\nd\ne\nf\ng", 0, "Vjdj.", "c\nf\ng", 2),
        (
            "a\nb\nc\nd\ne\nf\ng",
            0,
            "Vjj>.",
            "        a\n        b\n        c\nd\ne\nf\ng",
            8,
        ),
        (
            "a\nb\nc\nd\ne\nf\ng",
            0,
            "Vj>.",
            "        a\n        b\nc\nd\ne\nf\ng",
            8,
        ),
        (
            "a\nb\nc\nd\ne\nf\ng",
            0,
            "Vj>j.",
            "    a\n        b\n    c\nd\ne\nf\ng",
            14,
        ),
        ("abcdefghij", 0, "vlld.", "ghij", 0),
        ("abcdefghij", 0, "vllUl.", "ABCDefghij", 1),
        ("one two three four", 0, "veUww.", "ONE two THRee four", 8),
        ("one two three four", 0, "vecX<ESC>w.", "X X three four", 3),
        (
            "abcd\nefgh\nijkl\nmnop",
            0,
            "vjU.",
            "ABCD\nEfgh\nijkl\nmnop",
            0,
        ),
        (
            "abcd\nefgh\nijkl\nmnop",
            0,
            "vjUj.",
            "ABCD\nEFGH\nIjkl\nmnop",
            5,
        ),
        (
            "abcdef\nabcdef\nabcdef\nabcdef",
            0,
            "vjlx2j.",
            "cdef\nabcdef\ncdef",
            12,
        ),
        // A block insert leaves point after the text on the first line (evil's), not at the
        // block's corner as Vim's: `0` puts it where Vim's is before `.`, and after it point
        // is again after the text.
        (
            "abcd\nefgh\nijkl\nmnop",
            0,
            "<C-v>jIfoo<ESC>jj0.",
            "fooabcd\nfooefgh\nfooijkl\nfoomnop",
            19,
        ),
        (
            "abcd\nefgh\nijkl\nmnop",
            0,
            "<C-v>jAfoo<ESC>jj0.",
            "afoobcd\nefoofgh\nifoojkl\nmfoonop",
            20,
        ),
        (
            "abcd\nefgh\nijkl\nmnop",
            0,
            "<C-v>jldjj.",
            "cd\ngh\nkl\nop",
            6,
        ),
        (
            "abcd\nefgh\nijkl\nmnop",
            0,
            "<C-v>jlcX<ESC>jj0.",
            "Xcd\nXgh\nXkl\nXop",
            9,
        ),
        (
            "abcd\nefgh\nijkl\nmnop",
            0,
            "<C-v>jlUjj0.",
            "ABcd\nEFgh\nIJkl\nMNop",
            10,
        ),
        (
            "abcd\nefgh\nijkl\nmnop",
            0,
            "<C-v>jrxjj.",
            "xbcd\nxfgh\nxjkl\nxnop",
            10,
        ),
        ("abcdefghij", 0, "vlrxw.", "xxcdefghix", 9),
        ("abcdefghij", 0, "vl~l.", "AbCdefghij", 1),
        ("a\nb\nc\nd\ne\nf", 0, "VjJj.", "a b\nc d\ne\nf", 5),
    ]);
}

/// `.` in a macro (`q`/`@`) and under `:normal`.
// spec: input/evil#R135
#[test]
fn dot_in_macros_and_normal() {
    check(&[
        ("abcdefgh", 0, "qaxq@a.", "defgh", 0),
        ("abcdefgh", 0, "x:normal .<CR>", "cdefgh", 0),
        (
            "one two three four",
            0,
            "dw:normal x<CR>.",
            "o three four",
            0,
        ),
        (
            "one two three four five six",
            0,
            "dw:normal 2.<CR>",
            "four five six",
            0,
        ),
        (
            "a\nb\nc\nd\ne",
            0,
            "A!<ESC>:2,4normal .<CR>",
            "a!\nb!\nc!\nd!\ne",
            10,
        ),
        ("a b c d e f", 0, "qadwq2.", "d e f", 0),
        ("abcdefgh", 0, "xqa.q@a", "defgh", 0),
        ("abcdefgh", 0, "qa2xq@a3.", "h", 0),
    ]);
}

/// A yank in insert state (`C-y`, Emacs's) is repeated as the text it put, as Vim repeats
/// `C-r`'s: not what the kill ring holds by the time of `.` (`yl` changed it). A command
/// declared `Change` (a completion's acceptance) is repeated the same way, and one
/// declared `Ignore` is left out of the change.
// spec: input/evil#R132
#[test]
fn yanks_and_completions_in_insert_state_repeat_their_text() {
    check(&[
        ("one two", 0, "yiwA <C-y><ESC>0yl$.", "one two one one", 14),
        // The count goes to `A`: the text three times.
        (
            "one two",
            0,
            "yiwA <C-y><ESC>0yl$3.",
            "one two one one one one",
            22,
        ),
    ]);
    let mut ed = evil("ab", 0);
    // A completion that puts the word "complete" over the letters before point.
    ed.define_command(
        edom_core::Command::new(
            "test-complete",
            Effect::Reversible,
            "Complete the word before point.",
            edom_core::here!(),
        )
        .run(|ed, inv| {
            let point = ed.point();
            let text = ed.text();
            let start = text[..point].rfind(' ').map_or(0, |i| i + 1);
            ed.apply_ops(
                inv.buffer,
                &[
                    Op::Delete {
                        start: start as u64,
                        end: point as u64,
                    },
                    Op::Insert {
                        pos: start as u64,
                        text: if ed.text().contains("complete") {
                            "other".into()
                        } else {
                            "complete".into()
                        },
                    },
                ],
                TxnSource::Native,
                None,
            )?;
            Ok(())
        }),
    );
    ed.define_command(
        edom_core::Command::new(
            "test-ask",
            Effect::External,
            "Ask a server for completions.",
            edom_core::here!(),
        )
        .run(|_, _| Ok(())),
    );
    ed.bind_key_str(GLOBAL_LAYER, "C-c c", "test-complete")
        .unwrap();
    ed.bind_key_str(GLOBAL_LAYER, "C-c a", "test-ask").unwrap();
    ed.evil_declare_repeat("test-complete", edom_core::evil::RepeatType::Change);
    ed.evil_declare_repeat("test-ask", edom_core::evil::RepeatType::Ignore);
    feed(&mut ed, "A co<C-c>a<C-c>c<ESC>");
    assert_eq!(ed.text(), "ab complete");
    // Typed again, the completion would put "other"; `.` puts what it put then.
    feed(&mut ed, "0.");
    assert_eq!(ed.text(), "ab complete complete");
}

/// A command that asks for a text and inserts it at point of buffer 1; `secret` asks as
/// for a password.
fn asking_command(ed: &mut Editor, name: &str, key: &str, secret: bool) {
    ed.define_command(
        edom_core::Command::new(
            name,
            Effect::Reversible,
            "Ask and insert.",
            edom_core::here!(),
        )
        .run(move |ed, _| {
            let prompt = edom_core::Prompt::call("Text: ", |ed, answer| {
                let pos = ed.buffer(1).map_or(0, |b| b.point()) as u64;
                ed.apply_ops(
                    1,
                    &[Op::Insert {
                        pos,
                        text: answer.to_owned(),
                    }],
                    TxnSource::Native,
                    None,
                )?;
                Ok(edom_core::AfterPrompt::Done)
            });
            ed.prompt(if secret { prompt.secret() } else { prompt })
        }),
    );
    ed.bind_key_str(GLOBAL_LAYER, key, name).unwrap();
}

/// What a unit typed into a prompt its own key opened is typed again by `.`: the answer
/// recorded is the one given. Not into a password prompt: that unit is not repeated.
// spec: input/evil#R134
#[test]
fn a_prompt_the_change_opened_is_answered_again() {
    let mut ed = evil("ab", 0);
    asking_command(&mut ed, "test-ask-insert", "C-c t", false);
    asking_command(&mut ed, "test-ask-secret", "C-c s", true);
    feed(&mut ed, "<C-c>tfoo<CR>");
    assert_eq!(ed.text(), "fooab");
    feed(&mut ed, "$.");
    assert_eq!(ed.text(), "fooafoob");
    assert!(ed.minibuffer().is_none());
    feed(&mut ed, "x0<C-c>shush<CR>");
    assert_eq!(ed.text(), "hushfooafoo");
    // `.` is still the x.
    feed(&mut ed, "$.");
    assert_eq!(ed.text(), "hushfooafo");
}

/// A Lisp command `name` on `key`, as the runtime defines one.
fn lisp_command(ed: &mut Editor, name: &str, key: &str, effect: Effect) {
    ed.define_command_with(
        CommandSpec {
            name: name.to_owned(),
            effect,
            doc: "A Lisp command.".to_owned(),
            source: SourceLoc {
                file: "init.rkt".to_owned(),
                line: 1,
            },
        },
        Handler::Remote,
    );
    ed.bind_key_str(GLOBAL_LAYER, key, name).unwrap();
}

/// What the Lisp runtime does for `upcase-word` (invoke `id`): the word at point in upper
/// case, point after it.
fn upcase_word(ed: &mut Editor, id: u64) {
    let chars: Vec<char> = ed.text().chars().collect();
    let point = ed.point();
    let mut end = point;
    while end < chars.len() && chars[end].is_alphanumeric() {
        end += 1;
    }
    let word: String = chars[point..end].iter().collect();
    let ops = [
        Op::Delete {
            start: point as u64,
            end: end as u64,
        },
        Op::Insert {
            pos: point as u64,
            text: word.to_uppercase(),
        },
        Op::SetPoint { pos: end as u64 },
    ];
    ed.apply_ops(1, &ops, TxnSource::Lisp, Some(id)).unwrap();
}

/// Type `keys` as the session does: a key that runs a Lisp command has it run (by
/// `upcase_word`), and the keys a keyboard macro or `.` plays are typed after it, each
/// Lisp command they run run before the next key. Returns the prefix arguments the Lisp
/// commands were given.
fn session_feed(ed: &mut Editor, keys: &str, next_id: &mut u64) -> Vec<Option<i64>> {
    let mut prefixes = Vec::new();
    let mut run = |ed: &mut Editor, outcome: KeyOutcome| {
        if let KeyOutcome::Remote(invocation) = outcome {
            *next_id += 1;
            ed.evil_lisp_invoked(*next_id);
            prefixes.push(invocation.prefix_arg);
            upcase_word(ed, *next_id);
        }
    };
    for chord in chords(keys) {
        let outcome = ed.handle_key(chord);
        run(ed, outcome);
        while let Some((chord, from_macro)) = ed.kmacro_next_key() {
            let outcome = ed.handle_key(chord);
            run(ed, outcome);
            if from_macro {
                ed.kmacro_after_key(KmacroFed::Done);
            }
        }
    }
    prefixes
}

/// A change that ran a Lisp command is repeated: its keys are played as a keyboard macro
/// the session drives, the Lisp command run again with `.`'s count.
// spec: input/evil#R133
#[test]
fn a_change_that_ran_a_lisp_command_is_repeated() {
    let mut ed = evil("one two three four", 0);
    ed.set_kmacro_driver(true);
    lisp_command(&mut ed, "upcase-word", "C-c u", Effect::Reversible);
    let mut id = 0;
    session_feed(&mut ed, "<C-c>uw", &mut id);
    assert_eq!(ed.text(), "ONE two three four");
    assert_eq!(session_feed(&mut ed, ".", &mut id), vec![None]);
    assert_eq!(ed.text(), "ONE TWO three four");
    // A count to `.` is the Lisp command's prefix argument.
    assert_eq!(session_feed(&mut ed, "w3.", &mut id), vec![Some(3)]);
    assert_eq!(ed.text(), "ONE TWO THREE four");
    // The keys around it are typed again too.
    let mut ed = evil("ab cd\nef gh", 0);
    ed.set_kmacro_driver(true);
    lisp_command(&mut ed, "upcase-word", "C-c u", Effect::Reversible);
    session_feed(&mut ed, "A x<ESC>0<C-c>u", &mut id);
    assert_eq!(ed.text(), "AB cd x\nef gh");
    session_feed(&mut ed, "j0.", &mut id);
    assert_eq!(ed.text(), "AB cd x\nEF gh");
}

/// A Lisp command that edits nothing (a motion) leaves the last change as it was; an
/// external one is never repeated, even when it edits (R80).
// spec: input/evil#R80, input/evil#R81, input/evil#R133
#[test]
fn a_lisp_command_that_edits_nothing_or_acts_outside_is_not_the_last_change() {
    let mut ed = evil("abcdef", 0);
    lisp_command(&mut ed, "lisp-motion", "C-c m", Effect::Local);
    lisp_command(&mut ed, "lisp-external", "C-c e", Effect::External);
    feed(&mut ed, "x");
    feed(&mut ed, "<C-c>m");
    ed.evil_lisp_invoked(7);
    assert_eq!(ed.evil_last_change_keys(), Some((None, chords("x"))));
    feed(&mut ed, "<C-c>e");
    ed.evil_lisp_invoked(8);
    ed.apply_ops(
        1,
        &[Op::Insert {
            pos: 0,
            text: "Z".into(),
        }],
        TxnSource::Lisp,
        Some(8),
    )
    .unwrap();
    assert_eq!(ed.evil_last_change_keys(), Some((None, chords("x"))));
}

/// `.` types its keys again where it is typed, where they may now run a command that acts
/// outside the buffer: the replay stops before it, and what the keys before it did stays.
// spec: input/evil#R138
#[test]
fn an_inline_dot_stops_before_a_key_that_now_runs_an_external_command() {
    let mut ed = evil("ab", 0);
    ed.define_command(
        edom_core::Command::new("test-mark", Effect::Local, "Insert M.", edom_core::here!()).run(
            |ed, _| {
                let pos = ed.buffer(1).map_or(0, |b| b.point()) as u64;
                let insert = Op::Insert {
                    pos,
                    text: "M".to_owned(),
                };
                ed.apply_ops(1, &[insert], TxnSource::Native, None)?;
                Ok(())
            },
        ),
    );
    ed.define_command(
        edom_core::Command::new(
            "test-outside",
            Effect::External,
            "Act outside the buffer.",
            edom_core::here!(),
        )
        .run(|ed, _| {
            let insert = Op::Insert {
                pos: 0,
                text: "!".to_owned(),
            };
            ed.apply_ops(1, &[insert], TxnSource::Native, None)?;
            Ok(())
        }),
    );
    ed.bind_key_str(GLOBAL_LAYER, "C-c z", "test-mark").unwrap();
    feed(&mut ed, "Ax<C-c>zy<ESC>");
    assert_eq!(ed.text(), "abxMy");
    // The same keys now run an external command.
    ed.bind_key_str(GLOBAL_LAYER, "C-c z", "test-outside")
        .unwrap();
    feed(&mut ed, "0.");
    assert!(!ed.text().contains('!'), "{}", ed.text());
    // The keys before it stay (`A` and `x`); the `y` after it is not typed.
    assert_eq!(ed.text(), "abxMyx");
    let message = ed.message().unwrap_or_default().to_owned();
    assert!(
        message.starts_with("The repeat stopped at key 4 (z): it would run test-outside"),
        "{message}"
    );
    assert_eq!(ed.evil_state(), Some(edom_core::EvilState::Normal));
    // One undo takes the replay back.
    feed(&mut ed, "u");
    assert_eq!(ed.text(), "abxMy");
}

/// `DEL` in replace state with a huge count puts back what was typed over and moves point
/// back to the buffer's start at most, at once: the count costs nothing (R141).
// spec: input/evil#R141
#[test]
fn a_huge_count_on_del_in_replace_state_returns_at_once() {
    let mut ed = evil("abcdef", 2);
    feed(&mut ed, "Rxy");
    assert_eq!(ed.text(), "abxyef");
    let started = std::time::Instant::now();
    let outcome = ed.run_command("delete-backward-char", Some(999_999_999_999));
    assert!(!matches!(outcome, KeyOutcome::Failed { .. }), "{outcome:?}");
    assert!(started.elapsed() < std::time::Duration::from_secs(1));
    // What was typed over is back, and point went back to the start, no further.
    assert_eq!(ed.text(), "abcdef");
    assert_eq!(ed.point(), 0);
    // A small count puts back that many, as before.
    let mut ed = evil("abcdef", 2);
    feed(&mut ed, "Rxyz");
    ed.run_command("delete-backward-char", Some(2));
    assert_eq!(ed.text(), "abxdef");
    assert_eq!(ed.point(), 3);
}

/// `.` of a change that ran a Lisp command plays a keyboard macro: typed for another
/// principal, it is refused as every macro is, and nothing is scheduled to type the change
/// as the owner (kmacro D2).
// spec: input/kmacro#R123, input/evil#R143
#[test]
fn a_dot_typed_for_another_principal_plays_no_macro() {
    let mut ed = evil("one two three", 0);
    ed.set_kmacro_driver(true);
    lisp_command(&mut ed, "upcase-word", "C-c u", Effect::Reversible);
    let mut id = 0;
    session_feed(&mut ed, "<C-c>uw", &mut id);
    assert_eq!(ed.text(), "ONE two three");
    // The owner granted remote control `.` itself: still no macro is played for it.
    ed.grant(
        edom_core::Grant::new(
            "remote-control",
            edom_core::GrantKind::Command,
            "evil-repeat",
        ),
        true,
    );
    let client = Principal::named("remote-control");
    ed.with_principal(client, |ed| {
        ed.handle_key(KeyChord::char('.'));
    });
    assert!(!ed.executing_kbd_macro(), "no playback was scheduled");
    assert_eq!(ed.kmacro_next_key(), None);
    assert_eq!(ed.text(), "ONE two three");
    let message = ed.message().unwrap_or_default().to_owned();
    assert!(message.contains("only the owner"), "{message}");
    // The owner's own `.` still plays it.
    session_feed(&mut ed, ".", &mut id);
    assert_eq!(ed.text(), "ONE TWO three");
}

/// A guarded package's Lisp command is never part of a change `.` repeats, even when it
/// edits and is declared local: `.` would run it as the owner's keys (R133's guarded
/// clause).
// spec: input/evil#R133
#[test]
fn a_guarded_packages_lisp_command_is_not_the_last_change() {
    let mut ed = evil("abcdef", 0);
    ed.set_owner_packages(["init.rkt".to_owned()]);
    ed.define_lisp_command(
        CommandSpec {
            name: "pkg-edit".to_owned(),
            effect: Effect::Local,
            doc: "A guarded package's command.".to_owned(),
            source: SourceLoc {
                file: "pkg.rkt".to_owned(),
                line: 1,
            },
        },
        "pkg.rkt".to_owned(),
    );
    ed.bind_key_str(GLOBAL_LAYER, "C-c g", "pkg-edit").unwrap();
    assert!(ed.command_guarded_label("pkg-edit").is_some(), "guarded");
    feed(&mut ed, "x");
    feed(&mut ed, "<C-c>g");
    ed.evil_lisp_invoked(8);
    ed.apply_ops(
        1,
        &[Op::Insert {
            pos: 0,
            text: "Z".into(),
        }],
        TxnSource::Lisp,
        Some(8),
    )
    .unwrap();
    assert_eq!(ed.evil_last_change_keys(), Some((None, chords("x"))));
    // The owner's own command of the same class is repeated.
    lisp_command(&mut ed, "owner-edit", "C-c o", Effect::Local);
    feed(&mut ed, "<C-c>o");
    ed.evil_lisp_invoked(9);
    ed.apply_ops(
        1,
        &[Op::Insert {
            pos: 0,
            text: "Y".into(),
        }],
        TxnSource::Lisp,
        Some(9),
    )
    .unwrap();
    assert_eq!(ed.evil_last_change_keys(), Some((None, chords("<C-c>o"))));
}

/// A unit's Lisp command's edits are those of the invoke started for that key's command:
/// a timer's invoke started first is not it, and after the runtime is dropped the new
/// runtime's ids, which begin again, match nothing (R142).
// spec: input/evil#R142
#[test]
fn only_the_keys_own_invoke_makes_a_unit_the_last_change() {
    let insert = |ed: &mut Editor, text: &str, id: u64| {
        ed.apply_ops(
            1,
            &[Op::Insert {
                pos: 0,
                text: text.into(),
            }],
            TxnSource::Lisp,
            Some(id),
        )
        .unwrap();
    };
    let mut ed = evil("abcdef", 0);
    lisp_command(&mut ed, "lisp-edit", "C-c e", Effect::Local);
    feed(&mut ed, "x");
    feed(&mut ed, "<C-c>e");
    // A timer's invoke is started first and edits: not the key's.
    ed.evil_lisp_invoked_for(7, "timer-function");
    insert(&mut ed, "T", 7);
    assert_eq!(ed.evil_last_change_keys(), Some((None, chords("x"))));
    // The key's own invoke is taken, but the runtime is dropped before it edits.
    ed.evil_lisp_invoked_for(8, "lisp-edit");
    ed.evil_lisp_gone();
    // A new runtime's invoke 8 is another command's.
    insert(&mut ed, "N", 8);
    assert_eq!(ed.evil_last_change_keys(), Some((None, chords("x"))));
    // Without either, the key's own invoke makes it the last change.
    feed(&mut ed, "<C-c>e");
    ed.evil_lisp_invoked_for(9, "lisp-edit");
    insert(&mut ed, "K", 9);
    assert_eq!(ed.evil_last_change_keys(), Some((None, chords("<C-c>e"))));
}
