//! Evil (vim-style modal editing) driven through `Editor::handle_key`.

use edom_example_config as example_config;

use edom_core::evil::{
    EVIL_INSERT_LAYER, EVIL_LEADER_LAYER, EVIL_MOTION_LAYER, EVIL_NORMAL_LAYER,
    EVIL_OPERATOR_LAYER, EVIL_VISUAL_LAYER,
};
use edom_core::{
    CommandSpec, Editor, Effect, EvilState, Handler, KeyChord, KeyOutcome, KeySeq, Op, Requests,
    SourceLoc, TxnSource, GLOBAL_LAYER,
};
use proptest::prelude::*;

const EVIL_LAYERS: [&str; 6] = [
    EVIL_MOTION_LAYER,
    EVIL_NORMAL_LAYER,
    EVIL_VISUAL_LAYER,
    EVIL_OPERATOR_LAYER,
    EVIL_INSERT_LAYER,
    EVIL_LEADER_LAYER,
];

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

/// Parse test key notation: each character is a key, a space is `SPC`, and `<...>` holds a
/// chord in protocol syntax (`<ESC>`, `<C-r>`, `<next>`). `<lt>` is the `<` key.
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

fn seq(text: &str) -> KeySeq {
    text.parse().unwrap()
}

/// Run `keys` on `text` with point at `point`; the resulting text and point.
fn run(text: &str, point: usize, keys: &str) -> (String, usize) {
    let mut ed = evil(text, point);
    feed(&mut ed, keys);
    ed.buffer(1).unwrap().check_invariants().unwrap();
    (ed.text(), ed.point())
}

/// Check a table of `(text, point, keys, expected text, expected point)`.
fn check(cases: &[(&str, usize, &str, &str, usize)]) {
    for (text, point, keys, want_text, want_point) in cases {
        let got = run(text, *point, keys);
        assert_eq!(
            (got.0.as_str(), got.1),
            (*want_text, *want_point),
            "{keys:?} on {text:?} at {point}"
        );
    }
}

/// Check where motions lead: `(text, point, keys, expected point)`. The text must not change.
fn check_motions(cases: &[(&str, usize, &str, usize)]) {
    for (text, point, keys, want) in cases {
        let got = run(text, *point, keys);
        assert_eq!(got.0, *text, "{keys:?} changed {text:?}");
        assert_eq!(got.1, *want, "{keys:?} on {text:?} at {point}");
    }
}

// ----- opt-in ------------------------------------------------------------------------------

// spec: input/evil#R1
#[test]
fn a_new_editor_has_evil_off() {
    let mut ed = Editor::new();
    assert_eq!(ed.evil_state(), None);
    assert!(!ed.evil_enabled());
    // Evil's layers and commands are defined from the start, its layers enabled nowhere,
    // so that evil-mode can turn it on at any time (decision 0143, EV-0030).
    assert!(EVIL_LAYERS.iter().all(|layer| ed.has_layer(layer)));
    let layers = ed.layers();
    assert!(EVIL_LAYERS.iter().all(|layer| layers
        .iter()
        .any(|l| l.name == *layer && !l.everywhere && l.buffers.is_empty())));
    assert!(ed.command("evil-delete").is_some());
    assert!(ed.command("evil-mode").is_some());
    feed(&mut ed, "dd");
    assert_eq!(ed.text(), "dd");
    assert_eq!(ed.selection(), None);
    assert_eq!(ed.keys_in_progress(), []);
}

// spec: input/evil#R1
#[test]
fn evil_can_be_turned_on_and_off() {
    let mut ed = evil("abc", 0);
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    feed(&mut ed, "x");
    assert_eq!(ed.text(), "bc");

    ed.set_evil(false);
    assert_eq!(ed.evil_state(), None);
    assert!(EVIL_LAYERS
        .iter()
        .all(|layer| !ed.layer_is_active(layer, 1)));
    feed(&mut ed, "x");
    assert_eq!(ed.text(), "xbc");
    // Emacs bindings are back, C-u included.
    assert_eq!(
        ed.describe_key(&seq("C-u")).unwrap().command,
        "universal-argument"
    );

    // Turning it on again enters normal state even from the middle of an insert.
    ed.set_evil(true);
    feed(&mut ed, "i");
    ed.set_evil(true);
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
}

// ----- states and layers -------------------------------------------------------------------

fn active(ed: &Editor) -> Vec<&'static str> {
    EVIL_LAYERS
        .into_iter()
        .filter(|layer| ed.layer_is_active(layer, 1))
        .collect()
}

// spec: input/evil#R1, input/keymaps#R36
#[test]
fn each_state_enables_its_layers() {
    let mut ed = evil("one two\nthree", 0);
    let normal = [EVIL_MOTION_LAYER, EVIL_NORMAL_LAYER, EVIL_LEADER_LAYER];
    assert_eq!(active(&ed), normal);

    feed(&mut ed, "i");
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    assert_eq!(active(&ed), [EVIL_INSERT_LAYER]);
    feed(&mut ed, "<ESC>");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert_eq!(active(&ed), normal);

    feed(&mut ed, "v");
    assert_eq!(ed.evil_state(), Some(EvilState::Visual { linewise: false }));
    assert_eq!(
        active(&ed),
        [EVIL_MOTION_LAYER, EVIL_VISUAL_LAYER, EVIL_LEADER_LAYER]
    );
    feed(&mut ed, "V");
    assert_eq!(ed.evil_state(), Some(EvilState::Visual { linewise: true }));
    feed(&mut ed, "V");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    feed(&mut ed, "Vv");
    assert_eq!(ed.evil_state(), Some(EvilState::Visual { linewise: false }));
    feed(&mut ed, "v");
    assert_eq!(active(&ed), normal);

    // An operator waits for its motion in the operator-pending layer, in normal state.
    feed(&mut ed, "d");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert_eq!(ed.evil_pending_operator(), Some("evil-delete"));
    assert_eq!(active(&ed), [EVIL_MOTION_LAYER, EVIL_OPERATOR_LAYER]);
    feed(&mut ed, "w");
    assert_eq!(ed.evil_pending_operator(), None);
    assert_eq!(active(&ed), normal);

    // The layers sit above the buffer layer and below the prefix-argument layer.
    let layers = ed.layers();
    let at = |name: &str| layers.iter().find(|l| l.name == name).unwrap().precedence;
    assert!(at(EVIL_LEADER_LAYER) > at(EVIL_NORMAL_LAYER));
    assert!(at(EVIL_NORMAL_LAYER) > at(EVIL_MOTION_LAYER));
    assert!(at(EVIL_MOTION_LAYER) > at("buffer:1"));
    assert!(at(EVIL_LEADER_LAYER) < at("universal-argument"));
}

// spec: input/evil#R4
#[test]
fn escape_returns_to_normal_and_cancels_pending_keys() {
    let mut ed = evil("one two", 0);
    // A pending operator.
    feed(&mut ed, "d<ESC>");
    assert_eq!(ed.evil_pending_operator(), None);
    feed(&mut ed, "w");
    assert_eq!((ed.text().as_str(), ed.point()), ("one two", 4));
    // A count.
    feed(&mut ed, "3<ESC>x");
    assert_eq!(ed.text(), "one wo");
    // A key waiting for its character.
    feed(&mut ed, "0f<ESC>w");
    assert_eq!(ed.point(), 4);
    feed(&mut ed, "r<ESC>");
    assert_eq!(ed.text(), "one wo");
    // An unfinished key sequence: ESC drops it and is not reported as undefined.
    assert_eq!(feed(&mut ed, " h"), KeyOutcome::Pending);
    assert_eq!(
        feed(&mut ed, "<ESC>"),
        KeyOutcome::Ran {
            command: "evil-normal-state".into()
        }
    );
    assert!(ed.pending_keys().is_empty() && ed.keys_in_progress().is_empty());
    // Visual state.
    feed(&mut ed, "vl<ESC>");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert_eq!(ed.selection(), None);
    // describe-key in progress.
    feed(&mut ed, " hk<ESC>");
    feed(&mut ed, "x");
    assert_eq!(ed.text(), "one w");
}

// spec: input/evil#R4
#[test]
fn leaving_insert_state_does_not_move_the_cursor_back() {
    // evil-move-cursor-back nil: point stays where it was typed to.
    check(&[
        ("abc", 1, "iX<ESC>", "aXbc", 2),
        ("abc", 1, "i<ESC>", "abc", 1),
        ("abc", 1, "i<ESC>i<ESC>", "abc", 1),
        // At the end of a line there is no character to sit on, so point steps onto the last.
        ("abc", 0, "AX<ESC>", "abcX", 3),
        ("", 0, "i<ESC>", "", 0),
    ]);
}

// spec: input/evil#R6
#[test]
fn unbound_printable_keys_do_not_insert_outside_insert_state() {
    let mut ed = evil("abc", 0);
    for keys in ["ü", "Q", "é", "vü", "<ESC>dü"] {
        let outcome = feed(&mut ed, keys);
        assert!(matches!(outcome, KeyOutcome::Unbound(_)), "{keys}");
        assert_eq!(ed.text(), "abc", "{keys}");
        assert!(ed.message().unwrap().ends_with("is undefined"));
    }
    feed(&mut ed, "<ESC>");
    assert_eq!(ed.describe_key(&seq("ü")), None);
    assert!(ed.key_bindings(&seq("ü")).is_empty());
    // An undefined key drops a pending operator.
    assert_eq!(ed.evil_pending_operator(), None);
    feed(&mut ed, "x");
    assert_eq!(ed.text(), "bc");

    // In insert state the same keys type themselves.
    feed(&mut ed, "iz<ESC>");
    assert_eq!(ed.text(), "zbc");
    feed(&mut ed, "i");
    assert_eq!(
        ed.describe_key(&seq("z")).unwrap().command,
        "self-insert-command"
    );
}

// ----- motions -----------------------------------------------------------------------------

// spec: input/evil#R10, input/evil#R12
#[test]
fn character_and_line_motions_take_counts() {
    check_motions(&[
        ("hello", 0, "l", 1),
        ("hello", 0, "3l", 3),
        ("hello", 0, "9l", 4),
        ("hello", 3, "h", 2),
        ("hello", 3, "2h", 1),
        ("hello", 3, "9h", 0),
        ("hello", 0, "<right><right><left>", 1),
        ("ab\ncd\nef", 0, "j", 3),
        ("ab\ncd\nef", 0, "2j", 6),
        ("ab\ncd\nef", 0, "9j", 6),
        ("ab\ncd\nef", 7, "k", 4),
        ("ab\ncd\nef", 7, "2k", 1),
        ("ab\ncd\nef", 7, "99999999999k", 1),
        ("ab\ncd\nef", 1, "<down><down><up>", 4),
        // The column is remembered across a short line.
        ("abcd\nx\nabcd", 3, "jj", 10),
        ("abcd\nx\nabcd", 3, "j", 5),
        ("abcd\n\nabcd", 3, "jj", 9),
        // RET and DEL move; they do not edit outside insert state.
        ("ab\n  cd\nef", 1, "<RET>", 5),
        ("ab\n  cd\nef", 1, "2<RET>", 8),
        ("ab\n  cd\nef", 8, "<RET>", 8),
        ("ab\n  cd\nef", 6, "<DEL>", 5),
        ("ab\n  cd\nef", 3, "<DEL>", 3),
        // Lines do not wrap.
        ("ab\ncd", 1, "l", 1),
        ("ab\ncd", 3, "h", 3),
    ]);
}

// spec: input/evil#R15
#[test]
fn word_motions() {
    check_motions(&[
        ("foo bar baz", 0, "w", 4),
        ("foo bar baz", 0, "2w", 8),
        ("foo bar baz", 0, "9w", 10),
        ("foo bar baz", 0, "e", 2),
        ("foo bar baz", 0, "2e", 6),
        ("foo bar baz", 8, "b", 4),
        ("foo bar baz", 8, "2b", 0),
        ("foo bar baz", 8, "9b", 0),
        ("foo.bar baz", 0, "w", 3),
        ("foo.bar baz", 0, "W", 8),
        ("foo.bar baz", 0, "E", 6),
        ("foo.bar baz", 10, "B", 8),
        ("foo.bar baz", 10, "2B", 0),
        ("one\n\ntwo", 0, "w", 4),
        ("one\n\ntwo", 0, "2w", 5),
        ("one\n  two", 0, "w", 6),
        ("one\n  two", 6, "b", 0),
    ]);
}

// spec: input/evil#R15
#[test]
fn line_and_buffer_motions() {
    check_motions(&[
        ("  ab cd", 5, "0", 0),
        ("  ab cd", 5, "^", 2),
        ("  ab cd", 3, "$", 6),
        ("ab\ncd\nef", 0, "2$", 4),
        ("ab\ncd\nef", 0, "<end>", 1),
        ("ab\ncd\nef", 4, "<home>", 3),
        // After `$` vertical motions stay at line ends.
        ("ab\nlonger\nx", 0, "$j", 8),
        ("ab\nlonger\nx", 0, "$jj", 10),
        ("ab\ncd\nef", 0, "G", 6),
        ("ab\ncd\nef", 7, "gg", 0),
        ("ab\ncd\nef", 0, "2G", 3),
        ("ab\ncd\nef", 7, "2gg", 3),
        ("ab\ncd\nef", 0, "99G", 6),
        ("ab\n  cd", 0, "G", 5),
        // 0 is a motion on its own and a digit inside a count.
        ("abcdefghijklmnop", 5, "0", 0),
        ("abcdefghijklmnop", 0, "10l", 10),
        ("abcdefghijklmnop", 0, "10l0", 0),
        ("a\n\nb\n\nc", 0, "}", 2),
        ("a\n\nb\n\nc", 0, "2}", 5),
        ("a\n\nb\n\nc", 0, "9}", 6),
        ("a\n\nb\n\nc", 6, "{", 5),
        ("a\n\nb\n\nc", 6, "2{", 2),
        ("a\n\nb\n\nc", 6, "9{", 0),
    ]);
}

// spec: input/evil#R15, input/evil#R17
#[test]
fn find_motions_read_a_character() {
    check_motions(&[
        ("a,b,c", 0, "f,", 1),
        ("a,b,c", 0, "2f,", 3),
        ("a,b,c", 0, "3f,", 0),
        ("a,b,c", 0, "fz", 0),
        ("a,b,c", 0, "t,", 0),
        ("a,b,c", 0, "2t,", 2),
        ("a,b,c", 4, "F,", 3),
        ("a,b,c", 4, "2F,", 1),
        ("a,b,c", 4, "T,", 4),
        ("a,b,c", 4, "2T,", 2),
        ("a,b,c", 0, "f,;", 3),
        ("a,b,c", 0, "f,;,", 1),
        ("a,b,c", 0, "t,;", 2),
        ("a,b,c", 4, "F,;", 1),
        ("a,b,c", 4, "F,;,", 3),
        ("a,b,c,d", 0, "f,2;", 5),
        // Nothing to repeat yet.
        ("a,b,c", 0, ";", 0),
        // The character can be one that is otherwise a command, or a space.
        ("a d x", 0, "fd", 2),
        ("a d x", 0, "2f ", 3),
        ("a\nb,c", 0, "f,", 0),
    ]);
    let mut ed = evil("a,b", 0);
    feed(&mut ed, "f");
    let description = ed.describe_key(&seq(",")).unwrap();
    assert_eq!(description.command, "evil-char-argument");
    assert_eq!(description.layer, "evil-read-char");
    assert_eq!(
        feed(&mut ed, ","),
        KeyOutcome::Ran {
            command: "evil-char-argument".into()
        }
    );
    assert_eq!(ed.point(), 1);
}

// spec: input/evil#R15
#[test]
fn percent_jumps_between_brackets() {
    check_motions(&[
        ("(a[b]c)", 0, "%", 6),
        ("(a[b]c)", 6, "%", 0),
        ("(a[b]c)", 1, "%", 4),
        ("(a[b]c)", 4, "%", 2),
        ("x {\n  y\n}", 0, "%", 8),
        ("no brackets", 3, "%", 3),
        ("(unclosed", 0, "%", 0),
    ]);
}

// spec: input/evil#R70
#[test]
fn scrolling_moves_point_and_the_windows_first_line() {
    let text: String = (0..40).map(|i| format!("line {i}\n")).collect();
    let mut ed = evil(&text, 2);
    let window = ed.selected_window();
    ed.set_window_size(window, 10, 80).unwrap();
    let line = |ed: &Editor| {
        let buf = ed.buffer(1).unwrap();
        buf.line_of(buf.point())
    };
    // How far the window's first line has moved since the last look.
    let top = std::cell::Cell::new(0i64);
    let scrolled = |ed: &mut Editor| {
        let now = ed.window_top_line(window).unwrap() as i64;
        now - top.replace(now)
    };

    feed(&mut ed, "<C-d>");
    assert_eq!((line(&ed), scrolled(&mut ed)), (5, 5));
    assert_eq!(ed.point() - ed.buffer(1).unwrap().line_start(5), 2);
    feed(&mut ed, "<C-d><C-d>");
    assert_eq!((line(&ed), scrolled(&mut ed)), (15, 10));
    // C-u scrolls in evil states; it is not the universal argument there.
    feed(&mut ed, "<C-u>");
    assert_eq!((line(&ed), scrolled(&mut ed)), (10, -5));
    assert_eq!(ed.prefix_arg(), None);
    feed(&mut ed, "3<C-d>");
    assert_eq!((line(&ed), scrolled(&mut ed)), (13, 3));
    feed(&mut ed, "<next><next>");
    assert_eq!((line(&ed), scrolled(&mut ed)), (15, 2));
    feed(&mut ed, "<prior><prior><prior>");
    assert_eq!((line(&ed), scrolled(&mut ed)), (12, -3));
    feed(&mut ed, "gg<C-u>");
    assert_eq!(line(&ed), 0);
    // Nothing is left over once taken.
    ed.take_requests();
    assert_eq!(ed.take_requests(), Requests::default());
    // Scrolling extends a selection and drops a pending operator.
    feed(&mut ed, "V<C-d>");
    assert_eq!(ed.selection().unwrap().end, 6 * 7 - 1);
    feed(&mut ed, "<ESC>d<C-d>");
    assert_eq!(ed.text(), text);
    assert_eq!(ed.evil_pending_operator(), None);
}

// ----- entering insert state ---------------------------------------------------------------

#[test]
fn insert_commands_place_point() {
    check(&[
        ("abc", 1, "iX<ESC>", "aXbc", 2),
        ("abc", 1, "aX<ESC>", "abXc", 3),
        ("abc", 2, "aX<ESC>", "abcX", 3),
        ("  abc", 4, "IX<ESC>", "  Xabc", 3),
        ("abc", 0, "AX<ESC>", "abcX", 3),
        ("ab\ncd", 0, "oX<ESC>", "ab\nX\ncd", 3),
        ("ab\ncd", 4, "oX<ESC>", "ab\ncd\nX", 6),
        ("ab\ncd", 4, "OX<ESC>", "ab\nX\ncd", 3),
        ("ab\ncd", 1, "OX<ESC>", "X\nab\ncd", 0),
        ("", 0, "ihi<ESC>", "hi", 1),
        ("", 0, "ahi<ESC>", "hi", 1),
        ("", 0, "ohi<ESC>", "\nhi", 2),
        ("", 0, "Ohi<ESC>", "hi\n", 1),
        ("ab", 0, "ix\ny<ESC>", "x\nyab", 3),
    ]);
}

// spec: input/evil#R6, input/keymaps#R33
#[test]
fn insert_state_keeps_the_emacs_and_lisp_bindings() {
    let mut ed = evil("one two", 0);
    remote(&mut ed, "upcase-word", "C-c u");
    feed(&mut ed, "i<C-e>!<C-a>?<C-f><C-d>");
    assert_eq!(ed.text(), "?oe two!");
    // C-u is the universal argument in insert state.
    feed(&mut ed, "<C-u>3x");
    assert_eq!(ed.text(), "?oxxxe two!");
    feed(&mut ed, "<C-k>");
    assert_eq!(ed.text(), "?oxxx");
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    assert!(matches!(feed(&mut ed, "<C-c>u"), KeyOutcome::Remote(_)));

    // The same keys reach the Lisp command from normal and visual state.
    feed(&mut ed, "<ESC>");
    for keys in ["<C-c>u", "v<C-c>u"] {
        match feed(&mut ed, keys) {
            KeyOutcome::Remote(invocation) => assert_eq!(invocation.command, "upcase-word"),
            other => panic!("{keys}: {other:?}"),
        }
    }
    let description = ed.describe_key(&seq("C-c u")).unwrap();
    assert_eq!(description.layer, GLOBAL_LAYER);
}

fn remote(ed: &mut Editor, name: &str, key: &str) {
    ed.define_command_with(
        CommandSpec {
            name: name.to_owned(),
            effect: Effect::Reversible,
            doc: "A Lisp command.".to_owned(),
            source: SourceLoc {
                file: "lisp/examples/commands.rkt".to_owned(),
                line: 4,
            },
        },
        Handler::Remote,
    );
    ed.bind_key_str(GLOBAL_LAYER, key, name).unwrap();
}

// ----- edits -------------------------------------------------------------------------------

// spec: input/evil#R30, input/evil#R31
#[test]
fn single_key_edits() {
    check(&[
        ("abc", 0, "x", "bc", 0),
        ("abc", 0, "2x", "c", 0),
        ("abc", 0, "9x", "", 0),
        ("abc", 2, "x", "ab", 1),
        ("abc", 1, "<delete>", "ac", 1),
        ("ab\ncd", 1, "9x", "a\ncd", 0),
        ("", 0, "x", "", 0),
        ("abc", 2, "X", "ac", 1),
        ("abc", 2, "9X", "c", 0),
        ("abc", 0, "X", "abc", 0),
        ("abc", 0, "rz", "zbc", 0),
        ("abc", 0, "2rz", "zzc", 1),
        ("abc", 0, "9rz", "abc", 0),
        ("abc", 1, "rr", "arc", 1),
        ("", 0, "rz", "", 0),
        ("abc def", 2, "D", "ab", 1),
        ("abc\ndef\nghi", 1, "2D", "a\nghi", 0),
        ("abc def", 2, "CX<ESC>", "abX", 2),
        ("abc def", 2, "sX<ESC>", "abX def", 3),
        ("abc def", 0, "3sX<ESC>", "X def", 1),
        ("ab\ncd", 3, "SX<ESC>", "ab\nX", 3),
        ("abc", 0, "~", "Abc", 1),
        ("abc", 0, "3~", "ABC", 2),
        ("aB", 0, "9~", "Ab", 1),
        ("ß", 0, "~", "SS", 1),
    ]);
}

// spec: input/evil#R30, input/evil#R31
#[test]
fn join_lines() {
    check(&[
        ("a\n  b\nc", 0, "J", "a b\nc", 1),
        ("a\n  b\nc", 0, "3J", "a b c", 3),
        ("a\n  b\nc", 0, "9J", "a b c", 3),
        ("a\nb", 2, "J", "a\nb", 2),
        ("a\n\nb", 0, "J", "a\nb", 0),
        ("\nb", 0, "J", "b", 0),
        ("f(a\n)", 0, "J", "f(a)", 3),
        ("a \nb", 0, "J", "a b", 2),
        ("", 0, "J", "", 0),
    ]);
}

// spec: input/evil#R11, input/evil#R13
#[test]
fn line_operators() {
    check(&[
        ("a\nb\nc", 0, "dd", "b\nc", 0),
        ("a\nb\nc", 0, "2dd", "c", 0),
        ("a\nb\nc", 0, "d2d", "c", 0),
        ("a\nb\nc", 0, "9dd", "", 0),
        ("a\nb\nc", 4, "dd", "a\nb", 2),
        ("a\nb\nc", 2, "dd", "a\nc", 2),
        ("a\n  b\nc", 0, "dd", "  b\nc", 2),
        ("only", 2, "dd", "", 0),
        ("", 0, "dd", "", 0),
        ("a\n", 2, "dd", "a", 0),
        ("a\nb\nc", 2, "ccX<ESC>", "a\nX\nc", 2),
        ("a\nb\nc", 0, "2ccX<ESC>", "X\nc", 0),
        ("a\nb\nc", 0, "9ccX<ESC>", "X", 0),
        ("", 0, "ccX<ESC>", "X", 0),
        ("a\nb", 0, "yyp", "a\na\nb", 2),
        ("a\nb", 0, "yyP", "a\na\nb", 0),
        ("a\nb", 2, "yyp", "a\nb\nb", 4),
        ("a\nb", 0, "yy3p", "a\na\na\na\nb", 2),
        ("a\nb", 0, "Yjp", "a\nb\na", 4),
        ("a\nb\nc", 0, "2yyGp", "a\nb\nc\na\nb", 6),
        ("a\n  b", 2, "ddP", "  b\na", 2),
        ("a\nb\nc", 0, "ddp", "b\na\nc", 2),
        ("x", 0, "ddp", "\nx", 1),
        // A different operator key drops the pending one.
        ("a\nb", 0, "dc", "a\nb", 0),
        ("a\nb", 0, "dcx", "\nb", 0),
        ("a\nb", 0, "yd", "a\nb", 0),
    ]);
}

/// Evil's words take `_` (Vim's `iskeyword`); Emacs's `M-f` stops before it, `_` being a
/// symbol character there. Each follows its model.
// spec: input/evil#R85
#[test]
fn evils_words_take_underscores_and_emacs_words_do_not() {
    check_motions(&[("foo_bar baz", 0, "w", 8), ("foo_bar baz", 0, "e", 6)]);
    let mut ed = Editor::new();
    let insert = Op::Insert {
        pos: 0,
        text: "foo_bar baz".to_owned(),
    };
    ed.apply_ops(1, &[insert], TxnSource::Native, None).unwrap();
    ed.set_point(1, 0).unwrap();
    ed.handle_key("M-f".parse().unwrap());
    assert_eq!(ed.point(), 3);
}

/// `gu`, `gU` and `g~` are operators, as Vim's: on what a motion or text object covers,
/// on lines when their last key is typed again, and repeated by `.`. Point goes to the
/// start of what they changed.
// spec: input/evil#R83
#[test]
fn case_operators() {
    check(&[
        ("Hello World", 0, "guw", "hello World", 0),
        ("Hello World", 0, "gUiw", "HELLO World", 0),
        ("abc", 1, "gU$", "aBC", 1),
        ("Hello World", 6, "g~~", "hELLO wORLD", 0),
        ("ab\ncd", 0, "gUU", "AB\ncd", 0),
        ("ab\ncd", 0, "gUj", "AB\nCD", 0),
        ("AB\nCD", 0, "gugu", "ab\nCD", 0),
        ("AB\nCD", 0, "2guu", "ab\ncd", 0),
        ("abc def", 0, "g~ww.", "ABC DEF", 4),
        // Another operator's key drops the pending one.
        ("ab", 0, "du", "ab", 0),
    ]);
}

/// `>` and `<` are operators on lines in normal state, as Vim's: `>>` the current line (a
/// count that many lines), `>{motion}` the lines the motion touches, each shifted once by
/// the shift width; blank lines are not shifted right; `<` removes at most that many blanks.
// spec: input/evil#R71, input/evil#R84
#[test]
fn shift_operators() {
    check(&[
        ("a\nb", 0, ">>", "    a\nb", 4),
        ("a\nb", 0, ">j", "    a\n    b", 4),
        ("a\nb\nc", 0, "2>>", "    a\n    b\nc", 4),
        ("a\n\nb", 0, ">G", "    a\n\n    b", 4),
        ("    a\nb", 0, "<lt><lt>", "a\nb", 0),
        ("  a", 0, "<lt><lt>", "a", 0),
        ("      a\n  b", 0, "<lt>j", "  a\nb", 2),
        ("a\nb", 0, ">>j.", "    a\n    b", 10),
    ]);
}

// spec: input/evil#R30, input/evil#R31
#[test]
fn paste_puts_characters_after_or_before_point() {
    check(&[
        ("abc", 0, "xp", "bac", 1),
        ("abc", 0, "xP", "abc", 0),
        ("abc", 0, "x3p", "baaac", 3),
        ("abc def", 0, "dw$p", "defabc ", 6),
        ("abc def", 0, "yw$p", "abc defabc ", 10),
        ("ab\ncd", 0, "vjdp", "dab\nc", 1),
        // Nothing has been stored yet.
        ("abc", 0, "p", "abc", 0),
        ("", 0, "P", "", 0),
    ]);
    let mut ed = evil("", 0);
    feed(&mut ed, "p");
    assert_eq!(ed.message(), Some("Nothing to paste"));
}

// spec: input/evil#R30, input/evil#R31
#[test]
fn the_register_is_the_kill_ring() {
    let mut ed = evil("one two\nthree", 0);
    feed(&mut ed, "dw");
    assert_eq!(ed.kill_ring().last().map(String::as_str), Some("one "));
    feed(&mut ed, "yy");
    assert_eq!(ed.kill_ring().last().map(String::as_str), Some("two\n"));
    // What Emacs kills in insert state is what p pastes, characterwise.
    feed(&mut ed, "ji<C-k><ESC>");
    assert_eq!(ed.text(), "two\n");
    feed(&mut ed, "p");
    assert_eq!(ed.text(), "two\nthree");
    // And what evil yanks is what C-y yanks.
    feed(&mut ed, "ggyiwA <C-y><ESC>");
    assert_eq!(ed.text(), "two two\nthree");
}

// ----- operators with motions --------------------------------------------------------------

// spec: input/evil#R10, input/evil#R12
#[test]
fn delete_with_motions_and_counts() {
    check(&[
        ("foo bar baz", 0, "dw", "bar baz", 0),
        ("foo bar baz", 0, "d2w", "baz", 0),
        ("foo bar baz", 0, "2dw", "baz", 0),
        ("foo bar baz qux quux", 0, "2d2w", "quux", 0),
        ("foo bar baz", 0, "9dw", "", 0),
        ("foo bar baz", 0, "d10w", "", 0),
        ("foo bar", 4, "dw", "foo ", 3),
        // dw on the last word of a line does not join the next line.
        ("foo bar\nbaz", 4, "dw", "foo \nbaz", 3),
        ("foo bar\n  baz", 4, "dw", "foo \n  baz", 3),
        ("foo bar\nbaz qux", 4, "d2w", "foo qux", 4),
        ("foo.bar baz", 0, "dW", "baz", 0),
        ("foo bar", 0, "de", " bar", 0),
        ("foo bar", 0, "d2e", "", 0),
        ("foo.bar baz", 0, "dE", " baz", 0),
        ("foo bar", 4, "d$", "foo ", 3),
        ("foo bar", 4, "d0", "bar", 0),
        ("  foo bar", 6, "d^", "  bar", 2),
        ("foo bar", 4, "db", "bar", 0),
        ("foo bar baz", 8, "d2b", "baz", 0),
        ("foo.bar baz", 8, "dB", "baz", 0),
        ("hello", 1, "dl", "hllo", 1),
        ("hello", 1, "d2l", "hlo", 1),
        ("hello", 3, "dh", "helo", 2),
        ("hello", 3, "d9h", "lo", 0),
        ("hello", 0, "dh", "hello", 0),
        ("a\nb\nc\nd", 0, "dj", "c\nd", 0),
        ("a\nb\nc\nd", 0, "d<RET>", "c\nd", 0),
        ("abc", 2, "d<DEL>", "ac", 1),
        ("a\nb\nc\nd", 6, "dk", "a\nb", 2),
        ("a\nb\nc\nd", 0, "d2j", "d", 0),
        ("a\nb\nc\nd", 0, "d9j", "", 0),
        ("a\nb\nc\nd", 6, "dj", "a\nb\nc\nd", 6),
        ("a\nb\nc\nd", 0, "dk", "a\nb\nc\nd", 0),
        ("a\nb\nc\nd", 2, "dG", "a", 0),
        ("a\nb\nc\nd", 4, "dgg", "d", 0),
        ("a\nb\nc\nd", 0, "d3G", "d", 0),
        ("a\nb\nc\nd", 6, "d2gg", "a", 0),
        ("a\n\nb\n\nc", 0, "d}", "\nb\n\nc", 0),
        ("a\n\nb\n\nc", 6, "d{", "a\n\nb\nc", 5),
        ("(ab)c", 0, "d%", "c", 0),
        ("(ab)c", 3, "d%", "c", 0),
    ]);
}

// spec: input/evil#R17
#[test]
fn delete_with_find_motions() {
    check(&[
        ("a,b,c", 0, "df,", "b,c", 0),
        ("a,b,c", 0, "dt,", ",b,c", 0),
        ("a,b,c", 0, "d2f,", "c", 0),
        ("a,b,c", 0, "2df,", "c", 0),
        ("a,b,c", 4, "dF,", "a,bc", 3),
        ("a,b,c", 4, "dT,", "a,b,c", 4),
        ("a,b,c", 4, "d2T,", "a,c", 2),
        ("a,b,c", 0, "dfz", "a,b,c", 0),
        ("a,b,c,d", 0, "f,d;", "ac,d", 1),
        ("a,b,c,d", 6, "F,d;", "a,b,d", 3),
        ("a,b,c,d", 6, "F,d,", "a,b,c,d", 5),
        // A failed find drops the operator: the next key is a plain command again.
        ("a,b,c", 0, "dfzx", ",b,c", 0),
    ]);
}

// spec: input/evil#R11, input/evil#R13
#[test]
fn change_and_yank_with_motions() {
    check(&[
        ("foo bar", 0, "cwX<ESC>", "X bar", 1),
        ("foo bar baz", 0, "c2wX<ESC>", "X baz", 1),
        ("foo  bar", 3, "cwX<ESC>", "fooXbar", 4),
        ("a b", 0, "cwX<ESC>", "X b", 1),
        ("foo bar", 4, "cwX<ESC>", "foo X", 4),
        ("foo bar", 0, "ceX<ESC>", "X bar", 1),
        ("foo bar", 4, "c$X<ESC>", "foo X", 4),
        ("foo bar", 4, "cbX<ESC>", "Xbar", 1),
        ("a\nb\nc", 0, "cjX<ESC>", "X\nc", 0),
        ("a,b", 0, "cf,X<ESC>", "Xb", 1),
        // A change of nothing still enters insert state.
        ("abc", 0, "chX<ESC>", "Xabc", 1),
        // Yanking moves to the start of the range and changes nothing.
        ("foo bar", 4, "yb", "foo bar", 0),
        ("foo bar", 0, "yw", "foo bar", 0),
        ("foo bar", 0, "ywP", "foo foo bar", 3),
        ("foo bar", 0, "y$P", "foo barfoo bar", 6),
        ("a\nb\nc", 4, "yk", "a\nb\nc", 2),
        ("a\nb\nc", 0, "yjP", "a\nb\na\nb\nc", 0),
    ]);
}

// spec: input/evil#R20, input/evil#R21, input/evil#R22, input/evil#R23, input/evil#R24
#[test]
fn operators_with_text_objects() {
    check(&[
        ("foo bar baz", 5, "diw", "foo  baz", 4),
        ("foo bar baz", 5, "daw", "foo baz", 4),
        ("foo bar baz", 9, "daw", "foo bar", 6),
        ("foo bar baz", 3, "diw", "foobar baz", 3),
        ("foo bar baz", 3, "daw", "foo baz", 3),
        ("foo bar baz", 0, "d2aw", "baz", 0),
        ("foo bar baz", 0, "2daw", "baz", 0),
        ("foo bar baz", 0, "d3iw", " baz", 0),
        ("foo.bar baz", 1, "diw", ".bar baz", 0),
        ("foo.bar baz", 1, "diW", " baz", 0),
        ("foo.bar baz", 1, "daW", "baz", 0),
        ("foo bar baz", 5, "ciwX<ESC>", "foo X baz", 5),
        ("foo bar baz", 5, "yiwP", "foo barbar baz", 6),
        ("", 0, "diw", "", 0),
        ("a\n\nb", 2, "daw", "a\n\nb", 2),
        ("f(a, b)", 3, "di(", "f()", 2),
        ("f(a, b)", 3, "di)", "f()", 2),
        ("f(a, b)", 3, "dib", "f()", 2),
        ("f(a, b)", 3, "da(", "f", 0),
        ("f(a, b)", 1, "di(", "f()", 2),
        ("f(a, b)", 6, "dab", "f", 0),
        ("f(a, (b))", 6, "d2i(", "f()", 2),
        ("f(a, b)", 0, "di(", "f(a, b)", 0),
        ("f(a, b)", 3, "ci(X<ESC>", "f(X)", 3),
        ("x[1] {y} <z>", 2, "di[", "x[] {y} <z>", 2),
        ("x[1] {y} <z>", 6, "da{", "x[1]  <z>", 5),
        ("x[1] {y} <z>", 6, "diB", "x[1] {} <z>", 6),
        ("x[1] {y} <z>", 10, "di<lt>", "x[1] {y} <>", 10),
        ("x[1] {y} <z>", 10, "da>", "x[1] {y} ", 8),
        ("say \"hi\" x", 6, "di\"", "say \"\" x", 5),
        ("say \"hi\" x", 6, "da\"", "say x", 4),
        ("say \"hi\" x", 0, "ci\"X<ESC>", "say \"X\" x", 6),
        ("a 'b' `c`", 3, "di'", "a '' `c`", 3),
        ("a 'b' `c`", 7, "da`", "a 'b'", 4),
        ("no quotes", 3, "di\"", "no quotes", 3),
    ]);
}

// spec: input/evil#R15
#[test]
fn multi_byte_characters_are_single_characters() {
    check(&[
        ("héé 日本 λx", 0, "dw", "日本 λx", 0),
        ("héé 日本 λx", 1, "x", "hé 日本 λx", 1),
        ("héé 日本 λx", 0, "$", "héé 日本 λx", 8),
        ("héé 日本 λx", 4, "diw", "héé  λx", 4),
        ("héé 日本 λx", 0, "fλ", "héé 日本 λx", 7),
        ("héé 日本 λx", 0, "dt日", "日本 λx", 0),
        ("héé 日本 λx", 4, "r字", "héé 字本 λx", 4),
        ("éa", 0, "~", "Éa", 1),
        ("日本", 0, "a語<ESC>", "日語本", 2),
        ("😀\n😀", 0, "yyp", "😀\n😀\n😀", 2),
        ("😀x", 0, "vd", "x", 0),
    ]);
}

// ----- visual state ------------------------------------------------------------------------

// spec: input/evil#R40, input/evil#R42
#[test]
fn visual_selections_follow_motions() {
    let mut ed = evil("hello world\nsecond line", 0);
    assert_eq!(ed.selection(), None);
    feed(&mut ed, "v");
    let selection = ed.selection().unwrap();
    assert_eq!(
        (selection.anchor, selection.head, selection.linewise),
        (0, 0, false)
    );
    assert_eq!((selection.start, selection.end), (0, 1));
    assert_eq!(selection.buffer, 1);

    feed(&mut ed, "e");
    assert_eq!(ed.selection().map(|s| (s.start, s.end)), Some((0, 5)));
    feed(&mut ed, "j");
    assert_eq!(ed.selection().map(|s| (s.start, s.end)), Some((0, 17)));
    // o swaps the ends, so motions move the other one.
    feed(&mut ed, "o");
    let selection = ed.selection().unwrap();
    assert_eq!((selection.anchor, selection.head), (16, 0));
    feed(&mut ed, "w");
    assert_eq!(ed.selection().map(|s| (s.start, s.end)), Some((6, 17)));
    // Moving past the anchor turns the selection around.
    feed(&mut ed, "G$");
    assert_eq!(ed.selection().map(|s| (s.start, s.end)), Some((16, 23)));

    // Linewise selections cover whole lines whatever the columns are.
    feed(&mut ed, "V");
    let selection = ed.selection().unwrap();
    assert!(selection.linewise);
    assert_eq!((selection.start, selection.end), (12, 23));
    feed(&mut ed, "k");
    assert_eq!(ed.selection().map(|s| (s.start, s.end)), Some((0, 23)));

    // Text objects select in visual state.
    feed(&mut ed, "<ESC>ggwviw");
    assert_eq!(ed.selection().map(|s| (s.start, s.end)), Some((6, 11)));
    feed(&mut ed, "<ESC>");
    assert_eq!(ed.selection(), None);
    assert_eq!(ed.text(), "hello world\nsecond line");
}

// spec: input/evil#R40, input/evil#R42
#[test]
fn visual_operators() {
    check(&[
        ("hello world", 0, "vld", "llo world", 0),
        ("hello world", 0, "vex", " world", 0),
        ("hello world", 0, "vd", "ello world", 0),
        ("hello world", 0, "v$d", "", 0),
        ("hello world", 3, "vhhd", "ho world", 1),
        ("hello world", 0, "veyP", "hellohello world", 4),
        ("hello world", 6, "vey0", "hello world", 0),
        ("hello world", 0, "vecX<ESC>", "X world", 1),
        ("hello world", 0, "vesX<ESC>", "X world", 1),
        ("hello world", 6, "viwd", "hello ", 5),
        ("hello world", 6, "vawd", "hello", 4),
        ("f(a, b)", 3, "vi(d", "f()", 2),
        ("hello world", 0, "vllohd", "lo world", 0),
        ("hello world", 0, "v2ed", "", 0),
        ("hello world", 0, "vfod", " world", 0),
        ("a\nb\nc", 0, "Vd", "b\nc", 0),
        ("a\nb\nc", 0, "Vjd", "c", 0),
        ("a\nb\nc", 4, "Vkd", "a", 0),
        ("a\nb\nc", 0, "VGd", "", 0),
        ("a\nb\nc", 2, "VyP", "a\nb\nb\nc", 2),
        ("a\nb\nc", 2, "VcX<ESC>", "a\nX\nc", 2),
        ("ab\ncd", 1, "vjd", "a", 0),
        ("", 0, "vd", "", 0),
        ("", 0, "Vd", "", 0),
        ("", 0, "vy", "", 0),
    ]);
    // Every operator leaves visual state.
    for keys in ["vd", "vy", "Vd", "Vy"] {
        let mut ed = evil("abc", 0);
        feed(&mut ed, keys);
        assert_eq!(ed.evil_state(), Some(EvilState::Normal), "{keys}");
    }
    let mut ed = evil("abc", 0);
    feed(&mut ed, "vc");
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
}

// ----- leader ------------------------------------------------------------------------------

#[test]
fn leader_buffer_commands() {
    let mut ed = evil("scratch text", 0);
    let notes = ed.create_buffer("notes");
    let third = ed.create_buffer("third");
    feed(&mut ed, " b]");
    assert_eq!(ed.current_buffer(), notes);
    assert_eq!(ed.message(), None, "the mode line names it");
    feed(&mut ed, " b] b]");
    assert_eq!(ed.current_buffer(), 1);
    feed(&mut ed, " b[");
    assert_eq!(ed.current_buffer(), third);
    // Keys act on the buffer switched to, in normal state.
    feed(&mut ed, "ihi<ESC>");
    assert_eq!(ed.buffer(third).unwrap().text(), "hi");
    feed(&mut ed, " x");
    assert_eq!(ed.current_buffer(), 1);
    assert_eq!(ed.text(), "scratch text");
    feed(&mut ed, " x");
    assert_eq!(ed.current_buffer(), 1);
    // Switching buffers ends a selection.
    feed(&mut ed, "vl b]");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert_eq!(ed.selection(), None);
}

// spec: input/evil#R72
#[test]
fn quit_is_a_request_to_the_host() {
    let mut ed = evil("", 0);
    assert_eq!(ed.take_requests(), Requests::default());
    assert_eq!(
        feed(&mut ed, " qq"),
        KeyOutcome::Ran {
            command: "save-buffers-kill-terminal".into()
        }
    );
    assert_eq!(
        ed.command("save-buffers-kill-terminal").unwrap().effect,
        Effect::External
    );
    feed(&mut ed, " qq");
    assert!(ed.take_requests().quit);
    assert!(!ed.take_requests().quit);
}

// ----- describe-key ------------------------------------------------------------------------

#[test]
fn describe_key_reports_evil_commands() {
    let mut ed = evil("one two", 0);
    for (key, command, layer, effect) in [
        (
            "x",
            "evil-delete-char",
            EVIL_NORMAL_LAYER,
            Effect::Reversible,
        ),
        (
            "w",
            "evil-forward-word-begin",
            EVIL_MOTION_LAYER,
            Effect::Local,
        ),
        (
            "g g",
            "evil-goto-first-line",
            EVIL_MOTION_LAYER,
            Effect::Local,
        ),
        ("d", "evil-delete", EVIL_NORMAL_LAYER, Effect::Reversible),
        ("y", "evil-yank", EVIL_NORMAL_LAYER, Effect::Local),
        ("i", "evil-insert", EVIL_NORMAL_LAYER, Effect::Local),
        ("u", "evil-undo", EVIL_NORMAL_LAYER, Effect::Reversible),
        ("ESC", "evil-normal-state", EVIL_MOTION_LAYER, Effect::Local),
        ("C-u", "evil-scroll-up", EVIL_MOTION_LAYER, Effect::Local),
        ("3", "digit-argument", EVIL_MOTION_LAYER, Effect::Local),
        // Sequences through an operator resolve in the layers that are on after it.
        (
            "d d",
            "evil-delete",
            EVIL_OPERATOR_LAYER,
            Effect::Reversible,
        ),
        (
            "c c",
            "evil-change",
            EVIL_OPERATOR_LAYER,
            Effect::Reversible,
        ),
        (
            "d w",
            "evil-forward-word-begin",
            EVIL_MOTION_LAYER,
            Effect::Local,
        ),
        (
            "d 3 w",
            "evil-forward-word-begin",
            EVIL_MOTION_LAYER,
            Effect::Local,
        ),
        (
            "d g g",
            "evil-goto-first-line",
            EVIL_MOTION_LAYER,
            Effect::Local,
        ),
        (
            "d i w",
            "evil-inner-word",
            EVIL_OPERATOR_LAYER,
            Effect::Local,
        ),
        ("y a (", "evil-a-paren", EVIL_OPERATOR_LAYER, Effect::Local),
        ("C-/", "undo", GLOBAL_LAYER, Effect::Reversible),
    ] {
        let description = ed
            .describe_key(&seq(key))
            .unwrap_or_else(|| panic!("{key}"));
        assert_eq!(description.command, command, "{key}");
        assert_eq!(description.layer, layer, "{key}");
        let spec = description.spec.unwrap_or_else(|| panic!("{key}"));
        assert_eq!(spec.effect, effect, "{key}");
        assert!(!spec.doc.is_empty(), "{key}");
        if command.starts_with("evil-") {
            assert!(spec.source.file.ends_with("evil/commands.rs"), "{key}");
            assert!(spec.source.line > 0);
        }
    }
    // Prefixes, undefined keys and keys the pending layers do not bind have no description.
    for key in ["g", "d i", "d x", "d SPC u", "z", "d 3"] {
        assert_eq!(ed.describe_key(&seq(key)), None, "{key}");
    }
    assert_eq!(ed.text(), "one two");

    // What a key does depends on the state.
    feed(&mut ed, "v");
    let in_visual = |ed: &Editor, key: &str| {
        let description = ed.describe_key(&seq(key)).unwrap();
        (description.command, description.layer)
    };
    assert_eq!(
        in_visual(&ed, "d"),
        ("evil-delete".into(), EVIL_VISUAL_LAYER.into())
    );
    assert_eq!(
        in_visual(&ed, "i w"),
        ("evil-inner-word".into(), EVIL_VISUAL_LAYER.into())
    );
    assert_eq!(ed.describe_key(&seq("d d")), None);
    feed(&mut ed, "<ESC>i");
    assert_eq!(
        in_visual(&ed, "ESC"),
        ("evil-normal-state".into(), EVIL_INSERT_LAYER.into())
    );
    assert_eq!(
        in_visual(&ed, "C-u"),
        ("universal-argument".into(), GLOBAL_LAYER.into())
    );
}

// spec: input/keymaps#R28, input/keymaps#R50, input/keymaps#R51
#[test]
fn interactive_describe_key_reads_through_operators() {
    let mut ed = evil("one two", 0);
    feed(&mut ed, " hk");
    assert_eq!(ed.message(), Some("Describe key:"));
    assert_eq!(feed(&mut ed, "d"), KeyOutcome::Pending);
    assert_eq!(
        feed(&mut ed, "d"),
        KeyOutcome::Ran {
            command: "describe-key".into()
        }
    );
    assert_eq!(ed.text(), "one two", "the described keys must not run");
    assert_eq!(ed.evil_pending_operator(), None);
    let message = ed.help_text().unwrap();
    for part in [
        "d d runs the command evil-delete",
        "effect: reversible",
        "bound in evil-operator-state-map",
        "evil/commands.rs:",
    ] {
        assert!(message.contains(part), "{part:?} missing from {message:?}");
    }

    feed(&mut ed, " hkdiw");
    let message = ed.help_text().unwrap();
    for part in [
        "d i w runs the command evil-inner-word",
        "Completes the operator evil-delete (effect: reversible)",
    ] {
        assert!(message.contains(part), "{part:?} missing from {message:?}");
    }

    feed(&mut ed, " hk hk");
    let message = ed.help_text().unwrap();
    assert!(
        message.contains("SPC h k runs the command describe-key (effect: pure)")
            && message.contains("bound in evil-leader"),
        "{message}"
    );

    feed(&mut ed, " hkü");
    assert_eq!(ed.message(), Some("ü is undefined"));
    feed(&mut ed, " hkdü");
    assert_eq!(ed.message(), Some("d ü is undefined"));
    feed(&mut ed, " hk<C-u>");
    let message = ed.help_text().unwrap();
    assert!(
        message.contains("evil-scroll-up")
            && message.contains("Shadows universal-argument in global-map"),
        "{message}"
    );
    assert_eq!(ed.text(), "one two");
    assert_eq!(ed.point(), 0);
}

// ----- pending keys ------------------------------------------------------------------------

#[test]
fn keys_in_progress_show_counts_operators_and_prefixes() {
    let mut ed = evil("one two three", 0);
    let shown = |ed: &Editor| {
        ed.keys_in_progress()
            .iter()
            .map(KeyChord::to_string)
            .collect::<Vec<_>>()
            .join(" ")
    };
    for (keys, want) in [
        ("2", "2"),
        ("d", "2 d"),
        ("3", "2 d 3"),
        ("<ESC>", ""),
        ("d", "d"),
        ("i", "d i"),
        ("w", ""),
        ("f", "f"),
        ("e", ""),
        (" ", "SPC"),
        ("h", "SPC h"),
        ("<ESC>", ""),
        ("g", "g"),
        ("g", ""),
        ("v", ""),
        ("2", "2"),
        ("l", ""),
        ("<ESC>", ""),
    ] {
        feed(&mut ed, keys);
        assert_eq!(shown(&ed), want, "after {keys:?}");
    }
    // In insert state only an unfinished key sequence is in progress.
    feed(&mut ed, "iab");
    assert_eq!(shown(&ed), "");
    feed(&mut ed, "<C-h>");
    assert_eq!(shown(&ed), "C-h");
}

// ----- undo --------------------------------------------------------------------------------

// spec: input/evil#R7
#[test]
fn a_visit_to_insert_state_is_one_undo_step() {
    for (text, point, keys) in [
        ("", 0, "ihello world<ESC>"),
        ("abc", 1, "ione\ntwo<DEL><DEL>x<ESC>"),
        ("abc", 1, "aXYZ<ESC>"),
        ("abc", 1, "AXYZ<ESC>"),
        ("  abc", 3, "IXYZ<ESC>"),
        ("abc\ndef", 1, "onew line<ESC>"),
        ("abc\ndef", 5, "Onew line<ESC>"),
        ("abc def", 0, "cwchanged<ESC>"),
        ("abc def", 0, "c$changed<ESC>"),
        ("abc\ndef", 0, "ccchanged<ESC>"),
        ("abc\ndef", 0, "cjchanged<ESC>"),
        ("abc def", 2, "Cchanged<ESC>"),
        ("abc def", 2, "schanged<ESC>"),
        ("abc def", 2, "Schanged<ESC>"),
        ("abc def", 4, "ciwchanged<ESC>"),
        ("abc def", 0, "vecchanged<ESC>"),
        ("abc\ndef", 0, "Vcchanged<ESC>"),
        // Moving around while inserting does not split the step.
        ("abc", 0, "ix<C-e>y<C-a>z<ESC>"),
    ] {
        let mut ed = evil(text, point);
        let steps = ed.undo_tree().len();
        feed(&mut ed, keys);
        assert_ne!(ed.text(), text, "{keys}");
        assert_eq!(ed.undo_tree().len(), steps + 1, "{keys}: one new step");
        let changed = ed.text();
        feed(&mut ed, "u");
        assert_eq!(ed.text(), text, "{keys}: one undo reverts it");
        feed(&mut ed, "<C-r>");
        assert_eq!(ed.text(), changed, "{keys}: one redo replays it");
    }
}

// spec: input/evil#R7
#[test]
fn separate_visits_and_commands_are_separate_steps() {
    let mut ed = evil("", 0);
    feed(&mut ed, "ione<ESC>a two<ESC>othree<ESC>");
    assert_eq!(ed.text(), "one two\nthree");
    feed(&mut ed, "u");
    assert_eq!(ed.text(), "one two");
    feed(&mut ed, "u");
    assert_eq!(ed.text(), "one");
    feed(&mut ed, "u");
    assert_eq!(ed.text(), "");
    feed(&mut ed, "u");
    assert_eq!(ed.message(), Some("No further undo information"));
    feed(&mut ed, "3<C-r>");
    assert_eq!(ed.text(), "one two\nthree");
    feed(&mut ed, "<C-r>");
    assert_eq!(ed.message(), Some("No further redo information"));

    // Each normal-state edit is one step, whatever its count.
    feed(&mut ed, "ggxx3xdd");
    assert_eq!(ed.text(), "three");
    feed(&mut ed, "u");
    assert_eq!(ed.text(), "wo\nthree");
    feed(&mut ed, "u");
    assert_eq!(ed.text(), "e two\nthree");
    feed(&mut ed, "2u");
    assert_eq!(ed.text(), "one two\nthree");

    for (keys, changed) in [
        ("dw", "two\nthree"),
        ("yyp", "one two\none two\nthree"),
        ("J", "one two three"),
        ("rX", "Xne two\nthree"),
        ("3~", "ONE two\nthree"),
        ("d2j", ""),
        ("vjd", "hree"),
        ("daw", "two\nthree"),
    ] {
        let steps = ed.undo_tree().len();
        feed(&mut ed, keys);
        assert_eq!(ed.text(), changed, "{keys}");
        assert_eq!(ed.undo_tree().len(), steps + 1, "{keys}");
        feed(&mut ed, "u");
        assert_eq!(ed.text(), "one two\nthree", "{keys}");
        feed(&mut ed, "gg");
    }
    // Motions, yanks and state changes are not steps.
    let steps = ed.undo_tree().len();
    let logged = ed.log().len();
    feed(&mut ed, "wjkvly0yyi<ESC>fo;d<ESC>");
    assert_eq!((ed.undo_tree().len(), ed.log().len()), (steps, logged));
}

#[test]
fn undo_inside_insert_state_and_emacs_undo_still_work() {
    let mut ed = evil("", 0);
    feed(&mut ed, "iab<C-/>");
    assert_eq!(ed.text(), "", "the visit so far is one step");
    feed(&mut ed, "cd<ESC>");
    assert_eq!(ed.text(), "cd");
    feed(&mut ed, "u");
    assert_eq!(ed.text(), "");
    // The undone "ab" is still a branch of history.
    assert_eq!(ed.redo_branches().len(), 2);

    // Amalgamation of typed characters does not interfere with a held step.
    let mut ed = evil("", 0);
    ed.set_amalgamate_inserts(true);
    let typed = "x".repeat(50);
    feed(&mut ed, &format!("i{typed}<ESC>"));
    feed(&mut ed, "u");
    assert_eq!(ed.text(), "");
}

// spec: input/evil#R7
#[test]
fn lisp_edits_keep_their_own_undo_steps() {
    let lisp = |ed: &mut Editor, id: u64| {
        let len = ed.text().chars().count() as u64;
        let text = ed.text().to_uppercase();
        let ops = [
            Op::Delete { start: 0, end: len },
            Op::Insert { pos: 0, text },
        ];
        // Two batches of one invoke, as a Lisp command sends them.
        ed.apply_ops(1, &ops[..1], TxnSource::Lisp, Some(id))
            .unwrap();
        ed.apply_ops(1, &ops[1..], TxnSource::Lisp, Some(id))
            .unwrap();
    };

    // A Lisp command run from normal state sits between the surrounding steps.
    let mut ed = evil("", 0);
    feed(&mut ed, "iabc<ESC>");
    lisp(&mut ed, 1);
    feed(&mut ed, "x");
    assert_eq!(ed.text(), "AB");
    feed(&mut ed, "u");
    assert_eq!(ed.text(), "ABC");
    feed(&mut ed, "u");
    assert_eq!(ed.text(), "abc");
    feed(&mut ed, "u");
    assert_eq!(ed.text(), "");
    feed(&mut ed, "3<C-r>");
    assert_eq!(ed.text(), "AB");

    // One run in the middle of an insert splits the visit around it.
    let mut ed = evil("", 0);
    feed(&mut ed, "iabc");
    lisp(&mut ed, 2);
    feed(&mut ed, "def<ESC>");
    assert_eq!(ed.text(), "ABCdef");
    feed(&mut ed, "u");
    assert_eq!(ed.text(), "ABC");
    feed(&mut ed, "u");
    assert_eq!(ed.text(), "abc");
    feed(&mut ed, "u");
    assert_eq!(ed.text(), "");
}

// ----- repeat ------------------------------------------------------------------------------

// spec: input/evil#R80, input/evil#R81
#[test]
fn dot_repeats_the_last_change() {
    check(&[
        ("a b c d e", 0, "dw.", "c d e", 0),
        ("a b c d e", 0, "dw..", "d e", 0),
        ("abcdef", 0, "x..", "def", 0),
        ("abcdefgh", 0, "2x.", "efgh", 0),
        // A count given to the repeat replaces the recorded one.
        ("abcdefgh", 0, "2x3.", "fgh", 0),
        ("abcdefgh", 0, "x3.", "efgh", 0),
        ("abcdefgh", 0, "2x3..", "", 0),
        ("a\nb\nc\nd", 0, "dd.", "c\nd", 0),
        ("a\nb\nc\nd", 0, "ddj.", "b\nd", 2),
        ("abc", 1, "iX<ESC>.", "aXXbc", 3),
        ("abc\ndef", 0, "A!<ESC>j.", "abc!\ndef!", 8),
        ("abc\ndef", 0, "ox<ESC>.", "abc\nx\nx\ndef", 6),
        ("one two three", 0, "cwX<ESC>w.", "X X three", 3),
        ("one two three", 0, "ciwX<ESC>ww.", "X two X", 6),
        ("a,b,c,d", 0, "df,.", "c,d", 0),
        ("abc", 0, "rzl.", "zzc", 1),
        ("abc", 0, "~.", "ABc", 2),
        ("a\nb\nc", 0, "J.", "a b c", 3),
        ("a\nb", 0, "yyp.", "a\na\na\nb", 4),
        // Motions, yanks and undo are not changes.
        ("abcdef", 0, "xlyl.", "bdef", 1),
        ("abcdef", 0, "xu.", "bcdef", 0),
        // Nothing to repeat.
        ("abc", 0, ".", "abc", 0),
    ]);
    let mut ed = evil("abc", 0);
    feed(&mut ed, ".");
    assert_eq!(ed.message(), Some("Nothing to repeat"));
}

// spec: input/evil#R80, input/evil#R81
#[test]
fn a_repeat_is_one_undo_step() {
    let mut ed = evil("one two three", 0);
    feed(&mut ed, "cwlonger<ESC>w");
    let steps = ed.undo_tree().len();
    feed(&mut ed, ".");
    assert_eq!(ed.text(), "longer longer three");
    assert_eq!(ed.undo_tree().len(), steps + 1);
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    feed(&mut ed, "u");
    assert_eq!(ed.text(), "longer two three");
    feed(&mut ed, "u");
    assert_eq!(ed.text(), "one two three");

    // Typing after a repeat is not swallowed into the repeat's step.
    feed(&mut ed, "x.ia<ESC>");
    assert_eq!(ed.text(), "ae two three");
    feed(&mut ed, "u");
    assert_eq!(ed.text(), "e two three");
    feed(&mut ed, "u");
    assert_eq!(ed.text(), "ne two three");
}

// spec: input/evil#R80, input/evil#R81, input/evil#R131, input/evil#R133
#[test]
fn visual_and_lisp_changes_are_repeated() {
    let mut ed = evil("abcdef", 0);
    feed(&mut ed, "x");
    feed(&mut ed, "vld");
    assert_eq!(ed.text(), "def");
    // The repeat is of the visual delete, over as many characters (EV-0035).
    feed(&mut ed, ".");
    assert_eq!(ed.text(), "f");

    // A Lisp command that edits is the last change once its edits arrive.
    let mut ed = evil("abcdef", 0);
    feed(&mut ed, "x");
    remote(&mut ed, "upcase-word", "C-c u");
    assert!(matches!(feed(&mut ed, "<C-c>u"), KeyOutcome::Remote(_)));
    ed.evil_lisp_invoked(9);
    ed.apply_ops(
        1,
        &[Op::Insert {
            pos: 0,
            text: "Z".into(),
        }],
        TxnSource::Lisp,
        Some(9),
    )
    .unwrap();
    assert_eq!(ed.evil_last_change_keys(), Some((None, chords("<C-c>u"))));
    // Without a session nothing can run it: the replay stops there, saying why.
    feed(&mut ed, "0.");
    assert_eq!(ed.text(), "Zbcdef");
    assert!(
        ed.message().is_some_and(|m| m.contains("upcase-word")),
        "{:?}",
        ed.message()
    );
}

// ----- edge cases --------------------------------------------------------------------------

#[test]
fn nothing_panics_on_an_empty_buffer() {
    for keys in [
        "h",
        "j",
        "k",
        "l",
        "w",
        "b",
        "e",
        "W",
        "B",
        "E",
        "0",
        "^",
        "$",
        "gg",
        "G",
        "{",
        "}",
        "%",
        "fx",
        "Fx",
        "tx",
        "Tx",
        ";",
        ",",
        "x",
        "X",
        "rx",
        "J",
        "D",
        "dd",
        "yy",
        "p",
        "P",
        "u",
        "<C-r>",
        ".",
        "~",
        "dw",
        "db",
        "de",
        "d$",
        "dG",
        "dgg",
        "dj",
        "dk",
        "diw",
        "daw",
        "di(",
        "da\"",
        "yw",
        "v",
        "V",
        "vd",
        "Vd",
        "vy",
        "vo",
        "viw",
        "<C-d>",
        "<C-u>",
        "<M-j>",
        "<M-k>",
        "<next>",
        "<prior>",
        "99999999999999999999x",
        "5dd",
        "3J",
        "s<ESC>",
        "S<ESC>",
        "C<ESC>",
        "cc<ESC>",
        "cw<ESC>",
        "i<ESC>",
        "a<ESC>",
        "I<ESC>",
        "A<ESC>",
    ] {
        let (text, point) = run("", 0, keys);
        assert_eq!((text.as_str(), point), ("", 0), "{keys}");
    }
    for keys in ["o<ESC>", "O<ESC>"] {
        assert_eq!(run("", 0, keys).0, "\n", "{keys}");
    }
}

// spec: input/evil#R10, input/evil#R12
#[test]
fn counts_larger_than_the_buffer_are_clamped() {
    check(&[
        ("ab\ncd", 0, "999999j", "ab\ncd", 3),
        ("ab\ncd", 0, "999999w", "ab\ncd", 4),
        ("ab\ncd", 4, "999999b", "ab\ncd", 0),
        ("ab\ncd", 0, "999999e", "ab\ncd", 4),
        ("ab\ncd", 0, "999999G", "ab\ncd", 3),
        ("ab\ncd", 0, "999999x", "\ncd", 0),
        ("ab\ncd", 0, "999999dd", "", 0),
        ("ab\ncd", 0, "999999dw", "", 0),
        ("ab\ncd", 0, "d999999j", "", 0),
        ("ab\ncd", 0, "999999J", "ab cd", 2),
        ("ab\ncd", 0, "999999~", "AB\ncd", 1),
        ("ab\ncd", 0, "999999}", "ab\ncd", 4),
        ("ab\ncd", 0, "999999$", "ab\ncd", 4),
        ("ab\ncd", 0, "99999999999999999999999999l", "ab\ncd", 1),
    ]);
    // A huge count on paste is capped, not honoured.
    let (text, _) = run("ab", 0, "yl99999999999p");
    assert_eq!(text.len(), 10_002);
}

// spec: input/evil#R5
#[test]
fn point_stays_on_a_character_in_normal_state() {
    let mut ed = evil("ab\n\ncd", 0);
    for (keys, want) in [
        ("$", 1),
        ("j", 3),
        ("j", 5),
        ("x", 4),
        ("x", 4),
        ("k", 3),
        ("kA<ESC>", 1),
        ("i<C-e><ESC>", 1),
    ] {
        feed(&mut ed, keys);
        assert_eq!(ed.point(), want, "after {keys}");
    }
    // A command from outside evil can leave point after the line; the next key puts it back.
    ed.set_point(1, 2).unwrap();
    feed(&mut ed, "x");
    assert_eq!(ed.text(), "a\n\n");
}

// spec: input/evil#R15
#[test]
fn a_trailing_newline_makes_a_last_empty_line() {
    check(&[
        ("a\nb\n", 0, "G", "a\nb\n", 4),
        ("a\nb\n", 0, "Gdd", "a\nb", 2),
        ("a\nb\n", 0, "Gp", "a\nb\n", 4),
        ("a\nb\n", 0, "yyGp", "a\nb\n\na", 5),
        ("a\nb\n", 2, "dj", "a", 0),
        ("a\nb\n", 0, "dG", "", 0),
    ]);
}

// ----- properties --------------------------------------------------------------------------

fn any_key() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec![
        "h", "j", "k", "l", "w", "b", "e", "W", "B", "E", "0", "^", "$", "gg", "G", "{", "}", "%",
        "fa", "F ", "tb", "T(", ";", ",", "x", "X", "ra", "r(", "J", "D", "dd", "yy", "Y", "p",
        "P", "u", "<C-r>", ".", "~", "d", "c", "y", "iw", "aw", "i(", "a(", "i\"", "a\"", "v", "V",
        "o", "<ESC>", "i", "a", "I", "A", "O", "s", "S", "C", "2", "3", "0", " u", "<C-d>",
        "<C-u>", "<M-j>", "<M-k>", "<C-g>", "<C-k>", "<C-y>", "<C-/>", "<DEL>", "\n", "z", "(a b)",
        "\"x\"", "ab cd", " ", ")", "é日",
    ])
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(400))]

    /// Whatever is typed, undoing everything returns to the empty buffer and redoing
    /// everything returns to the text there was, and normal state keeps its invariants.
    #[test]
    fn any_key_sequence_can_be_undone(keys in prop::collection::vec(any_key(), 0..40)) {
        let mut ed = evil("", 0);
        for key in &keys {
            feed(&mut ed, key);
            // The leader reaches buffer commands (`SPC b d` kills the buffer). The property is
            // about one buffer's undo history, so a sequence that removes the buffer is not a
            // case of it.
            let Some(buf) = ed.buffer(1) else {
                return Err(TestCaseError::reject("the sequence killed the buffer"));
            };
            // Likewise a sequence that opens a prompt (`C-r` in insert state is the global
            // search): the keys after it go to the minibuffer, which has its own history.
            if ed.minibuffer().is_some() {
                return Err(TestCaseError::reject("the sequence opened a prompt"));
            }
            // And one that goes to another buffer (`SPC d` opens dired, whose `u` unmarks).
            if ed.current_buffer() != 1 {
                return Err(TestCaseError::reject("the sequence left the buffer"));
            }
            buf.check_invariants().map_err(TestCaseError::fail)?;
            prop_assert!(ed.undo_tree().len() <= ed.log().len() + 1);
            if ed.evil_state() != Some(EvilState::Insert) {
                let (point, line) = (buf.point(), buf.line_of(buf.point()));
                prop_assert!(
                    point < buf.line_end(line) || point == buf.line_start(line),
                    "point {point} is past the end of line {line} in {:?} after {keys:?}",
                    buf.text()
                );
            }
            if let Some(selection) = ed.selection() {
                prop_assert!(selection.start <= selection.end);
                prop_assert!(selection.end <= buf.len_chars());
            }
        }
        feed(&mut ed, "<ESC><ESC>");
        prop_assert_eq!(ed.evil_state(), Some(EvilState::Normal));
        prop_assert!(ed.keys_in_progress().is_empty());
        let text = ed.text();

        let steps = ed.undo_tree().len();
        let mut undone = 0;
        while ed.undo_tree().current() != 0 {
            feed(&mut ed, "u");
            undone += 1;
            prop_assert!(undone <= steps, "undo does not terminate");
        }
        prop_assert_eq!(ed.text(), "");
        for _ in 0..undone {
            feed(&mut ed, "<C-r>");
        }
        prop_assert_eq!(ed.text(), text);
    }

    /// With evil on, typing in insert state gives the same text as typing with evil off.
    // spec: input/evil#R6
    #[test]
    fn insert_state_types_like_emacs(text in "[a-c \\n]{0,20}") {
        let mut plain = example_config::editor();
        feed(&mut plain, &text);
        let mut ed = evil("", 0);
        feed(&mut ed, "i");
        feed(&mut ed, &text);
        prop_assert_eq!(ed.text(), plain.text());
        prop_assert_eq!(ed.point(), plain.point());
        feed(&mut ed, "<ESC>u");
        prop_assert_eq!(ed.text(), "");
    }
}

// spec: input/evil#R30, input/evil#R31
#[test]
fn text_from_the_system_clipboard_is_the_next_thing_pasted() {
    let mut ed = evil("one\ntwo\n", 0);
    // A linewise yank, then something is copied in another application.
    for chord in chords("yy") {
        ed.handle_key(chord);
    }
    ed.clipboard_arrived("X".to_owned());
    assert_eq!(ed.kill_ring().last().map(String::as_str), Some("X"));
    // It is pasted as characters, not as a line.
    for chord in chords("p") {
        ed.handle_key(chord);
    }
    assert_eq!(ed.text(), "oXne\ntwo\n");
    // Hearing of the same text again, or of nothing, adds no kill.
    let kills = ed.kill_ring().len();
    ed.clipboard_arrived("X".to_owned());
    ed.clipboard_arrived(String::new());
    assert_eq!(ed.kill_ring().len(), kills);
}

// spec: input/evil#R91
#[test]
fn a_huge_count_on_ap_stops_at_the_last_paragraph() {
    let text = "a\n\nb\n\nc\nd\n";
    let mut small = evil(text, 0);
    feed(&mut small, "9dap");
    // 10^11 iterations would hold the test for minutes; the count stops at the buffer's end.
    let mut huge = evil(text, 0);
    feed(&mut huge, "99999999999dap");
    assert_eq!(
        huge.buffer(1).unwrap().text(),
        small.buffer(1).unwrap().text()
    );
    let mut visual = evil(text, 0);
    feed(&mut visual, "v99999999999apd");
    assert_eq!(
        visual.buffer(1).unwrap().text(),
        small.buffer(1).unwrap().text()
    );
}
