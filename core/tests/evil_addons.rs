//! The evil add-ons (surround, commentary, indent objects, align) driven through
//! `Editor::handle_key`. See EV-0012 to EV-0016 in docs/design/decisions/evil.md.

use std::sync::Arc;

use edom_core::evil::comment::{CommentSyntax, SET_COMMENT_SYNTAX};
use edom_core::evil::{
    EVIL_INSERT_LAYER, EVIL_MOTION_LAYER, EVIL_NORMAL_LAYER, EVIL_OPERATOR_LAYER, EVIL_VISUAL_LAYER,
};
use edom_core::{
    Editor, Effect, EvilState, KeyChord, KeyOutcome, KeySeq, MemFs, Op, TxnSource, Value,
    WhichKeyTarget,
};
use proptest::prelude::*;

/// Where the cursor is in a test's text.
const CURSOR: char = '|';

/// Split `marked` into the text and the position of the cursor marker in it.
fn unmark(marked: &str) -> (String, usize) {
    let at = marked
        .find(CURSOR)
        .unwrap_or_else(|| panic!("no cursor in {marked:?}"));
    let text = format!("{}{}", &marked[..at], &marked[at + 1..]);
    (text, marked[..at].chars().count())
}

/// `text` with the cursor marker at `point`.
fn mark(text: &str, point: usize) -> String {
    let mut out: String = text.chars().take(point).collect();
    out.push(CURSOR);
    out.extend(text.chars().skip(point));
    out
}

/// An editor in evil normal state whose buffer holds `marked` without its cursor marker,
/// with point where the marker was.
fn evil(marked: &str) -> Editor {
    let (text, point) = unmark(marked);
    let mut ed = Editor::new();
    if !text.is_empty() {
        let insert = Op::Insert { pos: 0, text };
        ed.apply_ops(1, &[insert], TxnSource::Native, None).unwrap();
    }
    ed.set_point(1, point).unwrap();
    ed.set_evil(true);
    ed
}

/// The same, in a buffer whose comments are Rust's.
fn rust(marked: &str) -> Editor {
    let mut ed = evil(marked);
    ed.set_comment_syntax(1, Some(CommentSyntax::line("//")));
    ed
}

/// Parse test key notation: each character is a key, a newline is `RET`, and `<...>` holds
/// a chord in protocol syntax (`<ESC>`, `<DEL>`). `<lt>` is the `<` key, and so is a `<`
/// that does not start a chord.
fn chords(keys: &str) -> Vec<KeyChord> {
    let mut out = Vec::new();
    let mut rest = keys;
    while let Some(c) = rest.chars().next() {
        if c == '<' {
            if let Some(close) = rest.find('>') {
                let inner = &rest[1..close];
                let chord = match inner {
                    "lt" => Some(KeyChord::char('<')),
                    "ESC" | "DEL" | "RET" => inner.parse().ok(),
                    _ if inner.len() > 2 && inner.as_bytes()[1] == b'-' => inner.parse().ok(),
                    _ => None,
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

fn marked(ed: &Editor) -> String {
    mark(&ed.text(), ed.point())
}

/// Check a table of `(text with cursor, keys, expected text with cursor)` on editors made
/// by `setup`.
fn check_with(setup: fn(&str) -> Editor, cases: &[(&str, &str, &str)]) {
    for (before, keys, want) in cases {
        let mut ed = setup(before);
        feed(&mut ed, keys);
        ed.buffer(1).unwrap().check_invariants().unwrap();
        assert_eq!(marked(&ed), *want, "{keys:?} on {before:?}");
        assert_eq!(
            ed.evil_state(),
            Some(EvilState::Normal),
            "{keys:?} on {before:?}"
        );
        assert_eq!(ed.evil_pending_operator(), None, "{keys:?} on {before:?}");
    }
}

fn check(cases: &[(&str, &str, &str)]) {
    check_with(evil, cases);
}

/// Every case is one undo step: `u` gives the text back, and the undo tree grew by one.
fn check_one_undo_step(setup: fn(&str) -> Editor, cases: &[(&str, &str)]) {
    for (before, keys) in cases {
        let mut ed = setup(before);
        let (text, _) = unmark(before);
        let steps = ed.undo_tree().len();
        feed(&mut ed, keys);
        assert_ne!(ed.text(), text, "{keys:?} on {before:?} changed nothing");
        assert_eq!(
            ed.undo_tree().len(),
            steps + 1,
            "{keys:?} on {before:?} is not one step"
        );
        feed(&mut ed, "u");
        assert_eq!(ed.text(), text, "u after {keys:?} on {before:?}");
        feed(&mut ed, "<C-r>");
        assert_ne!(ed.text(), text, "C-r after {keys:?} on {before:?}");
    }
}

// ----- surround: adding --------------------------------------------------------------------

// spec: input/evil#R50
#[test]
fn ys_surrounds_with_every_kind_of_pair() {
    check(&[
        // Opening brackets put a space inside, closing ones and the aliases do not.
        ("|foo bar", "ysiw(", "|( foo ) bar"),
        ("|foo bar", "ysiw)", "|(foo) bar"),
        ("|foo bar", "ysiwb", "|(foo) bar"),
        ("|foo bar", "ysiw[", "|[ foo ] bar"),
        ("|foo bar", "ysiw]", "|[foo] bar"),
        ("|foo bar", "ysiw{", "|{ foo } bar"),
        ("|foo bar", "ysiw}", "|{foo} bar"),
        ("|foo bar", "ysiwB", "|{foo} bar"),
        ("|foo bar", "ysiw>", "|<foo> bar"),
        ("|foo bar", "ysiw#", "|#{foo} bar"),
        // Quotes, and any other character, surround with themselves.
        ("|foo bar", "ysiw\"", "|\"foo\" bar"),
        ("|foo bar", "ysiw'", "|'foo' bar"),
        ("|foo bar", "ysiw`", "|`foo` bar"),
        ("|foo bar", "ysiw*", "|*foo* bar"),
        ("|foo bar", "ysiw ", "| foo  bar"),
        ("|foo bar", "ysiw1", "|1foo1 bar"),
        ("|foo bar", "ysiw→", "|→foo→ bar"),
        // Point goes to the opening delimiter, wherever it was in the text.
        ("foo b|ar", "ysiw)", "foo |(bar)"),
        ("foo |bar", "ysaw]", "foo|[ bar]"),
    ]);
}

// spec: input/evil#R50
#[test]
fn ys_takes_motions_text_objects_and_counts() {
    check(&[
        // `ysw` is like `cw`: the word without the blanks after it.
        ("|foo bar", "ysw)", "|(foo) bar"),
        ("|foo bar baz", "ys2w)", "|(foo bar) baz"),
        ("|foo bar baz", "2ysw)", "|(foo bar) baz"),
        ("|foo bar", "ys$)", "|(foo bar)"),
        ("foo |bar baz", "yse\"", "foo |\"bar\" baz"),
        ("a |b, c", "ysf,)", "a |(b,) c"),
        ("a |b, c", "yst,)", "a |(b), c"),
        ("f(a|b)", "ysi))", "f(|(ab))"),
        ("f(a|b)", "ysa)]", "f|[(ab)]"),
        ("say \"h|i\" now", "ysi\")", "say \"|(hi)\" now"),
        ("|foo.bar baz", "ysiW)", "|(foo.bar) baz"),
        ("|foo.bar baz", "ys3iw)", "|(foo.bar) baz"),
        // No such object: nothing is read and nothing changes; the `)` is a key of its own.
        ("|foo", "ysi))", "|foo"),
    ]);
}

// spec: input/evil#R50
#[test]
fn yss_surrounds_the_line_and_linewise_motions_put_the_pair_on_lines_of_its_own() {
    check(&[
        // `yss` takes the lines from the first column to the end, as characters.
        ("fo|o bar", "yss)", "|(foo bar)"),
        ("  fo|o", "yss)", "|(  foo)"),
        ("|a\nb\nc", "2yss)", "|(a\nb)\nc"),
        ("|a\nb\nc", "ys2s)", "|(a\nb)\nc"),
        ("a\n|b", "9yss]", "a\n|[b]"),
        // A motion over several lines: each delimiter on a line of its own, at the
        // indentation of the first line, without the spaces of `(`.
        ("|a\nb\nc", "ysj)", "|(\na\nb\n)\nc"),
        ("  |a\n  b\nc", "ysj(", "  |(\n  a\n  b\n  )\nc"),
        ("a\n|b\nc", "ysk}", "|{\na\nb\n}\nc"),
        // The last line of the buffer has no line break: the closing line gets one.
        ("|a\nb", "ysj)", "|(\na\nb\n)\n"),
        ("|a\nb\n", "ysj)", "|(\na\nb\n)\n"),
        ("|a\nb\n\nc", "ysip)", "|(\na\nb\n)\n\nc"),
        // A motion that ends at the start of a line stops before the line break, and
        // counts as linewise when it starts in the indentation, as in evil.
        ("|a\nb\n\nc", "ys})", "|(\na\nb\n)\n\nc"),
        ("x |a\nb\n\nc", "ys})", "x |(a\nb)\n\nc"),
        ("a\n\n|b", "ys{]", "a\n|[]\nb"),
        ("|a\nb", "ysw)", "|(a)\nb"),
        // One line taken linewise: around its first and last non-blank characters.
        ("  fo|o bar  \n\nx", "ysip)", "  |(foo bar)  \n\nx"),
        ("x\n  fo|o\ny", "ysii]", "x\n  |[foo]\ny"),
    ]);
}

// spec: input/evil#R50
#[test]
fn capital_s_puts_the_delimiters_on_lines_of_their_own() {
    check(&[
        ("do |thing", "ySiw{", "do |{\nthing\n}"),
        ("  do |thing now", "ySiw)", "  do |(\n  thing\n  ) now"),
        ("  fo|o", "ySS)", "  |(\n  foo\n  )"),
        ("  fo|o", "ySs)", "  |(\n  foo\n  )"),
        ("|a\nb", "ySj)", "|(\na\nb\n)\n"),
        // `cS` and `dS` do nothing.
        ("(a|b)", "dS)", "(a|b)"),
        ("(a|b)", "cS)", "(a|b)"),
    ]);
}

// spec: input/evil#R50
#[test]
fn capital_s_in_visual_state_surrounds_the_selection() {
    check(&[
        ("f|oo bar", "veS)", "f|(oo) bar"),
        ("|foo bar", "vS(", "|( f )oo bar"),
        ("foo |bar", "v$S\"", "foo |\"bar\""),
        ("|foo bar", "viwS<em>", "|<em>foo</em> bar"),
        ("b|ar foo", "vbS]", "|[ba]r foo"),
        // A selection over lines, characterwise: right around the characters.
        ("a|b\ncd", "vjS)", "a|(b\ncd)"),
        // Linewise: the delimiters on lines of their own, even for one line.
        ("  |foo\nbar", "VS)", "  |(\n  foo\n  )\nbar"),
        ("|a\nb\nc", "VjS}", "|{\na\nb\n}\nc"),
        ("a\n|b", "VS(", "a\n|(\nb\n)\n"),
        ("|a\nb\n", "VjS]", "|[\na\nb\n]\n"),
        ("\t|a\n\tb", "VjS)", "\t|(\n\ta\n\tb\n\t)\n"),
        // `gS` does so for characters too.
        ("|foo bar", "vegS)", "|(\nfoo\n) bar"),
        ("  x |foo", "vegS{", "  x |{\n  foo\n  }"),
        // ESC instead of a character leaves everything alone.
        ("|foo bar", "veS<ESC>", "fo|o bar"),
    ]);
    // The selection is there until the character arrives.
    let mut ed = evil("|foo bar");
    feed(&mut ed, "veS");
    assert_eq!(ed.evil_state(), Some(EvilState::Visual { linewise: false }));
    assert!(ed.selection().is_some());
    feed(&mut ed, ")");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert_eq!(ed.selection(), None);
}

// spec: input/evil#R50
#[test]
fn tags_and_function_names_are_read_key_by_key() {
    check(&[
        // `<` and `t` read a tag; `>` ends it and so does RET.
        ("|foo bar", "ysiw<em>", "|<em>foo</em> bar"),
        ("|foo bar", "ysiwtem>", "|<em>foo</em> bar"),
        ("|foo bar", "ysiw<em\n", "|<em>foo</em> bar"),
        ("|foo bar", "ysiw<h1>", "|<h1>foo</h1> bar"),
        // Attributes go into the opening tag only.
        (
            "|foo bar",
            "ysiw<a href=\"x\">",
            "|<a href=\"x\">foo</a> bar",
        ),
        (
            "|foo",
            "ysiw<div class='a b'\n",
            "|<div class='a b'>foo</div>",
        ),
        // DEL takes a character back; taking back more than was typed gives up.
        ("|foo", "ysiw<ex<DEL>m>", "|<em>foo</em>"),
        ("|foo", "ysiw<e<DEL><DEL>", "|foo"),
        ("|foo", "ysiw<em<ESC>", "|foo"),
        ("|foo", "ysiw<>", "|<>foo</>"),
        // A linewise tag.
        ("|a\nb\nc", "ysj<ul>", "|<ul>\na\nb\n</ul>\nc"),
        ("|a\nb", "VS<p>", "|<p>\na\n</p>\nb"),
        // `f` reads a function name, ended by RET.
        ("|foo bar", "ysiwfprint\n", "|print(foo) bar"),
        ("|foo bar", "ysiwfa.b>c\n", "|a.b>c(foo) bar"),
        ("|foo bar", "ysiwf\n", "|(foo) bar"),
        ("|x", "ysiwfé日\n", "|é日(x)"),
    ]);
    // What has been typed of the tag is in the echo area.
    let mut ed = evil("|foo");
    feed(&mut ed, "ysiw<di");
    assert_eq!(ed.message(), Some("<di"));
    assert_eq!(ed.text(), "foo");
    assert_eq!(ed.keys_in_progress().len(), 7);
    feed(&mut ed, "v>");
    assert_eq!(ed.text(), "<div>foo</div>");
    assert!(ed.keys_in_progress().is_empty());
}

// ----- surround: deleting and changing -----------------------------------------------------

// spec: input/evil#R50
#[test]
fn ds_deletes_the_pair_around_point() {
    check(&[
        ("(f|oo)", "ds)", "|foo"),
        ("(f|oo)", "ds(", "|foo"),
        ("(f|oo)", "dsb", "|foo"),
        ("[f|oo]", "ds]", "|foo"),
        ("[f|oo]", "ds[", "|foo"),
        ("{f|oo}", "ds}", "|foo"),
        ("{f|oo}", "ds{", "|foo"),
        ("{f|oo}", "dsB", "|foo"),
        ("<f|oo>", "ds>", "|foo"),
        ("<f|oo>", "ds<lt>", "|foo"),
        ("\"f|oo\"", "ds\"", "|foo"),
        ("'f|oo'", "ds'", "|foo"),
        ("`f|oo`", "ds`", "|foo"),
        // An opening bracket takes the blanks inside along, a closing one leaves them.
        ("( f|oo )", "ds(", "|foo"),
        ("( f|oo )", "ds)", "| foo "),
        ("[  f|oo ]", "ds[", "|foo"),
        ("{\n  |a\n}", "ds{", "|a"),
        ("{\n  |a\n}", "ds}", "|\n  a\n"),
        // The innermost pair of that kind, from anywhere inside it, or on its ends.
        ("a (b |c) d", "ds)", "a |b c d"),
        ("((|a))", "ds)", "(|a)"),
        ("|(a)", "ds)", "|a"),
        ("(a|)", "ds)", "|a"),
        ("([|a])", "ds)", "|[a]"),
        ("f(a,\n  |b)", "ds)", "f|a,\n  b"),
        // A quoted string later on the line, like the quote text objects.
        ("|say \"hi\"", "ds\"", "say |hi"),
        ("(é|日)", "ds)", "|é日"),
        // Nothing of that kind around point.
        ("f|oo", "ds)", "f|oo"),
        ("(f|oo)", "ds]", "(f|oo)"),
        ("*f|oo*", "ds*", "*f|oo*"),
        ("|", "ds)", "|"),
    ]);
    let mut ed = evil("f|oo");
    feed(&mut ed, "ds)");
    assert_eq!(ed.message(), Some("No surrounding )"));
}

// spec: input/evil#R50
#[test]
fn dst_deletes_a_tag_pair() {
    check(&[
        ("<p>f|oo</p>", "dst", "|foo"),
        ("<p>foo<|/p>", "dst", "|foo"),
        ("<|p>foo</p>", "dst", "|foo"),
        ("<div><b>x|y</b></div>", "dst", "<div>|xy</div>"),
        ("<div>a |<b>xy</b></div>", "dst", "<div>a |xy</div>"),
        ("<div>|a <b>xy</b></div>", "dst", "|a <b>xy</b>"),
        // Tags of the same name nest.
        ("<i>a<i>b</i>|c</i>", "dst", "|a<i>b</i>c"),
        ("<a href=\"x>y\">|z</a>", "dst", "|z"),
        ("<ul>\n  <li>|a</li>\n</ul>", "dst", "<ul>\n  |a\n</ul>"),
        // A tag that closes itself is not a pair.
        ("<p>a<br/>|b</p>", "dst", "|a<br/>b"),
        ("a |b", "dst", "a |b"),
        ("<p>|a", "dst", "<p>|a"),
    ]);
}

// spec: input/evil#R50
#[test]
fn cs_changes_the_pair_around_point() {
    check(&[
        ("\"he|llo\"", "cs\"'", "|'hello'"),
        ("'he|llo'", "cs'`", "|`hello`"),
        ("(a|b)", "cs)]", "|[ab]"),
        ("(a|b)", "cs)[", "|[ ab ]"),
        ("(a|b)", "csb}", "|{ab}"),
        ("( a|b )", "cs(]", "|[ab]"),
        ("( a|b )", "cs)]", "|[ ab ]"),
        ("[a|b]", "cs])", "|(ab)"),
        ("{a|b}", "csB>", "|<ab>"),
        ("<a|b>", "cs>\"", "|\"ab\""),
        ("x (a|b) y", "cs)*", "x |*ab* y"),
        ("f(g(|x))", "cs)]", "f(g|[x])"),
        // To and from tags.
        ("\"a|b\"", "cs\"<em>", "|<em>ab</em>"),
        ("<p>a|b</p>", "cst\"", "|\"ab\""),
        ("<p>a|b</p>", "cst<div>", "|<div>ab</div>"),
        ("<p>a|b</p>", "cstth1>", "|<h1>ab</h1>"),
        // RET keeps the attributes of the tag that is replaced, `>` drops them.
        ("<a href=\"x\">a|b</a>", "cst<b\n", "|<b href=\"x\">ab</b>"),
        ("<a href=\"x\">a|b</a>", "cst<b>", "|<b>ab</b>"),
        ("(a|b)", "cs)<b\n", "|<b>ab</b>"),
        ("(a|b)", "cs)fsin\n", "|sin(ab)"),
        // `csw` surrounds the word.
        ("fo|o bar", "csw)", "|(foo) bar"),
        ("foo.b|ar baz", "csW]", "|[foo.bar] baz"),
        ("(é|日)", "cs)→", "|→é日→"),
        // No such pair: the second character is not read.
        ("(a|b)", "cs]", "(a|b)"),
        ("a|b", "cs\"'", "a|b"),
        // ESC before the new pair leaves everything alone.
        ("(a|b)", "cs)<ESC>", "(a|b)"),
    ]);
}

// ----- commentary --------------------------------------------------------------------------

// spec: input/evil#R51, input/evil#R54
#[test]
fn gcc_and_gc_with_a_motion_toggle_line_comments() {
    check_with(
        rust,
        &[
            ("|a\nb", "gcc", "|// a\nb"),
            ("|// a\nb", "gcc", "|a\nb"),
            ("a\n|b", "gcc", "a\n|// b"),
            // Point stays on its character.
            ("  fo|o", "gcc", "  // fo|o"),
            ("  // fo|o", "gcc", "  fo|o"),
            ("  /|/ foo", "gcc", "  |foo"),
            // Counts.
            ("|a\nb\nc", "2gcc", "|// a\n// b\nc"),
            ("|a\nb\nc", "gc2c", "|// a\n// b\nc"),
            ("a\n|b\nc", "9gcc", "a\n|// b\n// c"),
            ("|a\nb\nc", "gcgc", "|// a\nb\nc"),
            // Motions and text objects: always the whole lines they touch.
            ("|a\nb\nc", "gcj", "|// a\n// b\nc"),
            ("a\nb\n|c", "gck", "a\n// b\n|// c"),
            ("a\n|b\nc", "gcG", "a\n|// b\n// c"),
            ("a\nb\n|c", "gcgg", "// a\n// b\n|// c"),
            ("|a b\nc", "gcw", "|// a b\nc"),
            ("a |b\nc", "gc$", "// a |b\nc"),
            ("|a\nb\n\nc", "gcip", "|// a\n// b\n\nc"),
            ("|a\nb\n\nc", "gcap", "|// a\n// b\n\nc"),
            ("|a\nb\n\nc", "gc}", "|// a\n// b\n\nc"),
            ("x\n  |a\n  b\ny", "gcii", "x\n  |// a\n  // b\ny"),
            ("x\n  a|b\n  b\ny", "gcii", "x\n  // a|b\n  // b\ny"),
            ("f(|a,\n  b)", "gci)", "// f(|a,\n//   b)"),
        ],
    );
}

// spec: input/evil#R51, input/evil#R54
#[test]
fn comments_go_at_the_common_indentation_and_blank_lines_are_left() {
    check_with(
        rust,
        &[
            // Every line that is not blank is a comment: uncomment. Otherwise comment all.
            ("|// a\n// b", "gcj", "|a\nb"),
            ("|// a\nb", "gcj", "|// // a\n// b"),
            ("|a\n// b", "gcj", "|// a\n// // b"),
            ("|//a\n//  b\n///c", "gcG", "|a\n b\nc"),
            // The comments start in one column: the indentation the lines share.
            (
                "|    a\n  b\n      c",
                "gcG",
                "|  //   a\n  // b\n  //     c",
            ),
            (
                "|  //   a\n  // b\n  //     c",
                "gcG",
                "|    a\n  b\n      c",
            ),
            ("|\ta\n\t\tb", "gcG", "|\t// a\n\t// \tb"),
            ("|\ta\n  b", "gcG", "|// \ta\n//   b"),
            // Blank lines are skipped, and do not count for either question.
            ("|a\n\n  \nb", "gcG", "|// a\n\n  \n// b"),
            ("|// a\n\n  \n// b", "gcG", "|a\n\n  \nb"),
            ("a\n|\nb", "gcc", "a\n|\nb"),
            ("|  \n", "gcG", "|  \n"),
            // The edges of the buffer, and characters of several bytes.
            ("|", "gcc", "|"),
            ("a\n|b", "gcG", "a\n|// b"),
            ("a\n|b\n", "gcG", "a\n|// b\n"),
            ("|é日\nü", "gcj", "|// é日\n// ü"),
            ("// é|日", "gcc", "é|日"),
        ],
    );
}

// spec: input/evil#R51, input/evil#R54
#[test]
fn gc_in_visual_state_gy_and_the_line_command() {
    check_with(
        rust,
        &[
            ("|a\nb\nc", "Vjgc", "|// a\n// b\nc"),
            ("a\n|b\nc", "vgc", "a\n|// b\nc"),
            ("a|b\ncd\ne", "vjgc", "// a|b\n// cd\ne"),
            ("// a\n|// b", "Vkgc", "|a\nb"),
            ("x\n  |a\n  b\ny", "viigc", "x\n|  // a\n  // b\ny"),
            // `gy` copies first: `p` pastes what was there.
            ("|a\nb", "gyyp", "// a\n|a\nb"),
            ("|a\nb\nc", "gyjjp", "// a\n// b\n|a\nb\nc"),
            ("|a\nb", "Vgyjp", "// a\nb\n|a"),
            ("|a b", "gywP", "a| // a b"),
            // `s-/` is the line command.
            ("|a\nb", "<s-/>", "|// a\nb"),
            ("|a\nb\nc", "2<s-/>", "|// a\n// b\nc"),
            ("|a\nb\nc", "vj<s-/>", "|// a\n// b\nc"),
        ],
    );
    // In insert state too, where it does not leave the state.
    let mut ed = rust("|a");
    feed(&mut ed, "i<s-/>");
    assert_eq!(ed.text(), "// a");
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
}

// spec: input/evil#R51, input/evil#R54
#[test]
fn block_comments_wrap_each_line() {
    fn html(marked: &str) -> Editor {
        let mut ed = evil(marked);
        ed.set_comment_syntax(1, Some(CommentSyntax::block("<!--", "-->")));
        ed
    }
    fn lisp(marked: &str) -> Editor {
        let mut ed = evil(marked);
        ed.set_comment_syntax(1, CommentSyntax::for_extension("el"));
        ed
    }
    check_with(
        html,
        &[
            (
                "|a\n  b  \n\nc",
                "gcG",
                "|<!-- a -->\n<!--   b -->  \n\n<!-- c -->",
            ),
            (
                "|<!-- a -->\n<!--   b -->  \n\n<!-- c -->",
                "gcG",
                "|a\n  b  \n\nc",
            ),
            ("  <!-- |a -->", "gcc", "  |a"),
            ("<!-- |a", "gcc", "<!-- <!-- |a -->"),
        ],
    );
    check_with(
        lisp,
        &[
            ("|(a\n  b)", "gcj", "|;; (a\n;;   b)"),
            ("|; a\n;; b\n;;; c", "gcG", "|a\nb\nc"),
        ],
    );
}

// spec: input/evil#R51, input/evil#R54
#[test]
fn the_comment_syntax_comes_from_the_file_name_or_is_set() {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me");
    fs.add_file("/home/me/main.rs", "fn main() {}\n");
    fs.add_file("/home/me/init.el", "(a)\n");
    fs.add_file("/home/me/notes.txt", "plain\n");
    let mut ed = Editor::new();
    ed.set_file_system(fs);
    ed.set_evil(true);

    let main = ed.visit_file("/home/me/main.rs").unwrap();
    ed.switch_to_buffer(main).unwrap();
    assert_eq!(ed.comment_syntax(main), Some(CommentSyntax::line("//")));
    feed(&mut ed, "gcc");
    assert_eq!(ed.text(), "// fn main() {}\n");

    let init = ed.visit_file("/home/me/init.el").unwrap();
    ed.switch_to_buffer(init).unwrap();
    feed(&mut ed, "gcc");
    assert_eq!(ed.text(), ";; (a)\n");
    assert_eq!(ed.comment_syntax(init), Some(CommentSyntax::doubled(";")));

    // No known syntax: the echo area says so, nothing is guessed, and nothing is logged.
    let notes = ed.visit_file("/home/me/notes.txt").unwrap();
    ed.switch_to_buffer(notes).unwrap();
    assert_eq!(ed.comment_syntax(notes), None);
    let log = ed.log().len();
    assert!(matches!(feed(&mut ed, "gcc"), KeyOutcome::Ran { .. }));
    assert_eq!(ed.text(), "plain\n");
    assert_eq!(ed.log().len(), log);
    let message = ed.message().unwrap().to_owned();
    assert!(
        message.contains("No comment syntax") && message.contains(SET_COMMENT_SYNTAX),
        "{message}"
    );
    assert_eq!(ed.evil_pending_operator(), None);
    feed(&mut ed, "Vgc");
    assert_eq!(ed.text(), "plain\n");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));

    // A command sets it for the buffer: by extension, or as the comment's start and end.
    let arg = |text: &str| vec![Value::Str(text.to_owned())];
    ed.run_command_with_args(SET_COMMENT_SYNTAX, None, arg("py"));
    assert_eq!(ed.comment_syntax(notes), Some(CommentSyntax::line("#")));
    assert_eq!(ed.message(), Some("Comments start with #"));
    feed(&mut ed, "gcc");
    assert_eq!(ed.text(), "# plain\n");
    ed.run_command_with_args(SET_COMMENT_SYNTAX, None, arg("(* *)"));
    feed(&mut ed, "gcc");
    assert_eq!(ed.text(), "(* # plain *)\n");
    // What is set goes before the file name, for that buffer only, until it is unset.
    ed.switch_to_buffer(main).unwrap();
    ed.run_command_with_args(SET_COMMENT_SYNTAX, None, arg("REM"));
    assert_eq!(ed.comment_syntax(main), Some(CommentSyntax::line("REM")));
    assert_eq!(ed.comment_syntax(init), Some(CommentSyntax::doubled(";")));
    ed.run_command_with_args(SET_COMMENT_SYNTAX, None, arg(""));
    assert_eq!(ed.comment_syntax(main), Some(CommentSyntax::line("//")));

    // Without an argument the command asks in the minibuffer.
    ed.switch_to_buffer(notes).unwrap();
    ed.run_command(SET_COMMENT_SYNTAX, None);
    assert!(ed.minibuffer().is_some());
    feed(&mut ed, "--\n");
    assert!(ed.minibuffer().is_none());
    assert_eq!(ed.comment_syntax(notes), Some(CommentSyntax::line("--")));
    // Lisp sets it by running the command with an argument (`run-command`, protocol §7).
    let ran = ed.run_command_for_invoke(
        7,
        ("a-lisp-mode", Effect::Local),
        notes,
        SET_COMMENT_SYNTAX,
        None,
        arg("typ"),
    );
    assert_eq!(ran, Ok(None));
    assert_eq!(ed.comment_syntax(notes), Some(CommentSyntax::line("//")));
    // The Rust interface, and a removed buffer leaves nothing behind.
    ed.set_comment_syntax(notes, None);
    assert_eq!(ed.comment_syntax(notes), None);
    ed.set_comment_syntax(notes, Some(CommentSyntax::line("%")));
    ed.remove_buffer(notes).unwrap();
    assert_eq!(ed.comment_syntax(notes), None);
}

// ----- indent objects ----------------------------------------------------------------------

/// Lines 0 to 6: `a`, two lines at two columns, a blank line, a line at four, one at two, `f`.
const INDENTED: &str = "a\n  b\n  c\n\n    d\n  e\nf";

fn at_line(text: &str, line: usize) -> String {
    let start: usize = text
        .split('\n')
        .take(line)
        .map(|l| l.chars().count() + 1)
        .sum();
    let indent = text
        .split('\n')
        .nth(line)
        .unwrap()
        .chars()
        .take_while(|c| *c == ' ')
        .count();
    mark(text, start + indent)
}

// spec: input/evil#R25
#[test]
fn indent_objects_cover_the_block_and_the_lines_around_it() {
    let on_c = at_line(INDENTED, 2);
    let on_d = at_line(INDENTED, 4);
    let on_a = at_line(INDENTED, 0);
    check(&[
        // `ii`: same or deeper indentation, blank lines inside included.
        (&on_c, "dii", "a\n|f"),
        (&on_d, "dii", "a\n  b\n  c\n\n  |e\nf"),
        (&on_a, "dii", "|"),
        // `ai`: and the blank lines after the block, or else those before it.
        (&on_c, "dai", "a\n|f"),
        (&on_d, "dai", "a\n  b\n  c\n  |e\nf"),
        // `iI`: and the line above that is indented less, through blank lines.
        (&on_c, "diI", "|f"),
        (&on_d, "diI", "a\n  b\n  |e\nf"),
        (&on_d, "daI", "a\n  b\n  |e\nf"),
        // `iJ`: and the line below too.
        (&on_c, "diJ", "|"),
        (&on_d, "diJ", "a\n  b\n|f"),
        (&on_d, "daJ", "a\n  b\n|f"),
        // Other operators, and a count changes nothing.
        (&on_d, "yiIP", "a\n  b\n  |c\n\n    d\n  c\n\n    d\n  e\nf"),
        (&on_d, "3dii", "a\n  b\n  c\n\n  |e\nf"),
        (&on_c, "ciiX<ESC>", "a\n|X\nf"),
    ]);
}

// spec: input/evil#R25
#[test]
fn indent_objects_and_blank_lines() {
    check(&[
        // Blank lines after the block are not part of `ii`; `ai` takes them.
        ("x\n  |a\n  b\n\n\ny", "dii", "x\n|\n\ny"),
        ("x\n  |a\n  b\n\n\ny", "dai", "x\n|y"),
        // None after it: `ai` takes the blank lines before it.
        ("x\n\n\n  |a\n  b\ny", "dai", "x\n|y"),
        ("x\n\n\n  |a\n  b\ny", "dii", "x\n\n\n|y"),
        // Blank lines of any width inside the block belong to it.
        ("x\n  |a\n \n\t\n  b\ny", "dii", "x\n|y"),
        // The block starts at the first line indented exactly like the cursor's line.
        ("    deep\n  |a\n  b", "dii", "    |deep"),
        // `iI` reaches up through blank lines to the line that is indented less.
        ("x\n\n  |a\ny", "diI", "|y"),
        ("x\n\n  |a\n\ny", "diJ", "|"),
        ("x\n\n  |a\n\ny\n\nz", "daJ", "|z"),
        // On a blank line the block is everything from the first line at its column.
        ("  a\nb\n|\nc\n\n", "dii", "  a\n|\n"),
        // A final line break does not make a blank line after the block.
        ("a\n  |b\n  c\n", "dai", "a\n|"),
        ("a\n\n  |b\n  c\n", "dai", "a\n|"),
        // A tab is eight columns.
        ("\t|b\n        c\n  d", "dii", "  |d"),
        ("\t|b\n    c\n  d", "dii", "    |c\n  d"),
        // The edges of the buffer.
        ("|a\nb", "dii", "|"),
        ("a\n|b", "diJ", "|"),
        ("|", "dii", "|"),
        ("|é\n  日", "dii", "|"),
    ]);
}

// spec: input/evil#R25
#[test]
fn indent_objects_select_lines_in_visual_state() {
    let mut ed = evil(&at_line(INDENTED, 4));
    feed(&mut ed, "viI");
    assert_eq!(ed.evil_state(), Some(EvilState::Visual { linewise: true }));
    let selection = ed.selection().unwrap();
    assert_eq!(&ed.text()[selection.start..selection.end], "  c\n\n    d");
    feed(&mut ed, "aJ");
    let selection = ed.selection().unwrap();
    assert_eq!(
        &ed.text()[selection.start..selection.end],
        "  c\n\n    d\n  e"
    );
    feed(&mut ed, "d");
    assert_eq!(ed.text(), "a\n  b\nf");
    check(&[
        ("x\n  |a\n  b\ny", "viiS)", "x\n  |(\n  a\n  b\n  )\ny"),
        ("x\n  a\n  |b\ny", "Viid", "x\n|y"),
    ]);
}

// spec: input/evil#R20, input/evil#R21, input/evil#R22, input/evil#R23, input/evil#R24
#[test]
fn paragraph_and_tag_objects() {
    check(&[
        ("a\n|b\n\nc", "dip", "|\nc"),
        ("a\n|b\n\nc", "dap", "|c"),
        ("a\n\n|b\nc", "dap", "|a"),
        ("a\n|\n\nb\nc", "dip", "a\n|b\nc"),
        ("a\n|\n\nb\n\nc", "dap", "a\n|\nc"),
        ("|a\n\nb\n\nc", "d2ap", "|c"),
        ("|a\n\nb\n\nc", "d3ip", "|\nc"),
        ("|a\nb\n", "dap", "|"),
        ("<p>a| <b>x</b> c</p>", "dit", "<p>|</p>"),
        ("<p>a |<b>x</b> c</p>", "dit", "<p>a <b>|</b> c</p>"),
        ("<p>a <b>|x</b> c</p>", "dit", "<p>a <b>|</b> c</p>"),
        ("<p>a <b>|x</b> c</p>", "dat", "<p>a | c</p>"),
        ("<p>a|b</p>", "citX<ESC>", "<p>X|</p>"),
        ("a|b", "dit", "a|b"),
    ]);
}

// ----- align -------------------------------------------------------------------------------

// spec: input/evil#R52
#[test]
fn gl_puts_blanks_before_the_character() {
    check(&[
        ("|a = 1\nbbb = 2", "glip=", "|a   = 1\nbbb = 2"),
        ("|a=1\nbbb=2\n\nc=3", "glip=", "|a  =1\nbbb=2\n\nc=3"),
        ("|a=1\nbbb=2\n\ncc=3", "glG=", "|a  =1\nbbb=2\n\ncc =3"),
        ("a=1\n|bbb=2", "glk=", "a  =1\n|bbb=2"),
        ("|a=1\nbbb=2\nc=3", "glj=", "|a  =1\nbbb=2\nc=3"),
        ("|a=1\nbbb=2\nc=3", "gl2j=", "|a  =1\nbbb=2\nc  =3"),
        // Point stays on its character.
        ("a |= 1\nbbb = 2", "glip=", "a |  = 1\nbbb = 2"),
        ("a| = 1\nbbb = 2", "glip=", "a|   = 1\nbbb = 2"),
        ("a = 1\nbbb = |2", "glip=", "a   = 1\nbbb = |2"),
        // Runs of spaces before the character are cut to one, so aligning again shrinks.
        ("|a      = 1\nbb = 2", "glip=", "|a  = 1\nbb = 2"),
        // Every occurrence on a line is a column.
        ("|a,b,c\naaa,bbb,c", "glip,", "|a  ,b  ,c\naaa,bbb,c"),
        // A count: only that occurrence.
        ("|a,b,c\naaa,bbb,c", "1glip,", "|a  ,b,c\naaa,bbb,c"),
        ("|a,b,c\naaa,bbb,c", "2glip,", "|a,b    ,c\naaa,bbb,c"),
        ("|a,b,c\naaa,bbb,c", "9glip,", "|a,b,c\naaa,bbb,c"),
        // One line, lines without the character, and characters of several bytes.
        ("|a=1\nbbb=2", "gll=", "|a=1\nbbb=2"),
        ("|a=1\nbbb=2", "glgl=", "|a=1\nbbb=2"),
        ("|a=1\nxyz\nbbb=2", "glG=", "|a  =1\nxyz\nbbb=2"),
        ("|é → 1\nééé → 2", "glip→", "|é   → 1\nééé → 2"),
        ("|a=1\nbbb=2", "glip:", "|a=1\nbbb=2"),
        ("|", "glip=", "|"),
        // ESC instead of the character leaves everything alone.
        ("|a=1\nbbb=2", "glip<ESC>", "|a=1\nbbb=2"),
        // Visual state.
        ("|a=1\nbbb=2\nc=3", "Vjgl=", "|a  =1\nbbb=2\nc=3"),
        ("a=|1\nbbb=2\nc=3", "vjgl=", "a  =|1\nbbb=2\nc=3"),
    ]);
}

// spec: input/evil#R52
#[test]
fn capital_gl_puts_blanks_after_the_character() {
    check(&[
        ("|a, 1\nbbb, 2", "gLip,", "|a,   1\nbbb, 2"),
        ("|a,1,x\nbbb,22,y", "gLip,", "|a,  1, x\nbbb,22,y"),
        ("|a,     1\nbbb, 2", "gLip,", "|a,   1\nbbb, 2"),
        ("|a,1,x\nbbb,22,y", "1gLip,", "|a,  1,x\nbbb,22,y"),
        ("a, |1\nbbb, 2", "gLj,", "a,   |1\nbbb, 2"),
        ("|a:1\nbbb:2", "VjgL:", "|a:  1\nbbb:2"),
        // Nothing after the character: no blanks at the end of the line.
        ("|a,\nbbb, 2", "gLip,", "|a,\nbbb, 2"),
    ]);
}

// spec: input/evil#R52
#[test]
fn slash_reads_a_text_to_align_on() {
    check(&[
        ("|a := 1\nbbb := 2", "glip/:=\n", "|a   := 1\nbbb := 2"),
        ("|a := 1\nbbb := 2", "gLip/:=\n", "|a :=   1\nbbb := 2"),
        ("|a--1\nbbb--2", "glip/-x<DEL>-\n", "|a  --1\nbbb--2"),
        ("|a--1\nbbb--2", "glip/--<ESC>", "|a--1\nbbb--2"),
        // An empty answer is the last text, or `/` itself when there was none.
        ("|a/1\nbbb/2", "glip/\n", "|a  /1\nbbb/2"),
        (
            "|a := 1\nbbb := 2\n\nc := 1\ndddd := 2",
            "glip/:=\n}jglip/\n",
            "a   := 1\nbbb := 2\n\n|c    := 1\ndddd := 2",
        ),
        // The text is an Emacs regular expression, as in evil-lion (EV-0016).
        ("|a.1\nbbb.2\nxxxx", "glG/\\.\n", "|a  .1\nbbb.2\nxxxx"),
        (
            "|a := 1\nbbb = 2\ncc => 3",
            "glG/\\(:=\\|=>\\|=\\)\n",
            "|a   := 1\nbbb = 2\ncc  => 3",
        ),
        ("|x1 y\nxx22 y", "glip/[0-9]+\n", "|x 1 y\nxx22 y"),
        // A character typed after gl stands for itself.
        ("|a.1\nbbb.2", "glip.", "|a  .1\nbbb.2"),
        ("|a*1\nbbb*2", "glip/*\n", "|a  *1\nbbb*2"),
    ]);
    let mut ed = evil("|a=1\nbb=2");
    feed(&mut ed, "glip/=");
    assert_eq!(ed.message(), Some("Pattern [/]: ="));
    feed(&mut ed, "\n");
    feed(&mut ed, "glip/");
    assert_eq!(ed.message(), Some("Pattern [=]: "), "the last answer");
    feed(&mut ed, "[a\n");
    assert_eq!(ed.message(), Some("Invalid regexp: \"Unmatched [ or [^\""));
    assert_eq!(marked(&ed), "|a =1\nbb=2");
    // RET as the character asks for align.el's rules, which there are none of.
    let mut ed = evil("|a=1\nbb=2");
    feed(&mut ed, "glip\n");
    assert!(ed.message().unwrap().contains("not available"));
    assert_eq!(marked(&ed), "|a=1\nbb=2");
    assert!(ed.keys_in_progress().is_empty());
}

// ----- repeat, undo ------------------------------------------------------------------------

// spec: input/evil#R53
#[test]
fn dot_repeats_with_the_character_and_the_tag() {
    check(&[
        ("|foo bar", "ysiw)$.", "(foo) |(bar)"),
        ("|foo bar", "ysiw($.", "( foo ) |( bar )"),
        ("|a b c", "ysiw]fb.fc.", "[a] [b] |[c]"),
        ("|a\nb", "yss)j.", "(a)\n|(b)"),
        ("|a b c d", "ys2w)$.", "(a b) c |(d)"),
        ("|a b c d", "2ysw)$.", "(a b) c |(d)"),
        ("|a\nb\nc\nd", "ysj}jjjj.", "{\na\nb\n}\n|{\nc\nd\n}\n"),
        ("|a b", "ySiw)G.", "(\na\n|(\n)\n) b"),
        // Tags and function names are typed again, not asked for again.
        ("|foo bar", "ysiw<em>$.", "<em>foo</em> |<em>bar</em>"),
        ("|foo bar", "ysiwtb\n$.", "<b>foo</b> |<b>bar</b>"),
        (
            "|foo bar",
            "ysiw<a x=\"1\">$.",
            "<a x=\"1\">foo</a> |<a x=\"1\">bar</a>",
        ),
        ("|foo bar", "ysiw<ex<DEL>m>$.", "<em>foo</em> |<em>bar</em>"),
        ("|foo bar", "ysiwff\n$.", "f(foo) |f(bar)"),
        // Changing and deleting.
        ("|\"a\" \"b\"", "cs\"'$.", "'a' |'b'"),
        ("|(a) (b)", "cs)]$.", "[a] |[b]"),
        ("|(a) (b)", "ds)$.", "a |b"),
        ("|((a))", "ds)..", "|a"),
        (
            "<p>|a</p> <p>b</p>",
            "cst<div>$.",
            "<div>a</div> |<div>b</div>",
        ),
        ("<b>|a</b> <i>b</i>", "dst$.", "a |b"),
        (
            "<p id=\"1\">|a</p> <p id=\"2\">b</p>",
            "cst<q\n$.",
            "<q id=\"1\">a</q> |<q id=\"2\">b</q>",
        ),
        // Indent objects, like any text object.
        ("x\n  |a\ny\n  b\nz", "diij.", "x\ny\n|z"),
        // Align, with its character or its text.
        (
            "|a=1\nbbb=2\n\nc=1\ndddd=2",
            "glip=}j.",
            "a  =1\nbbb=2\n\n|c   =1\ndddd=2",
        ),
        (
            "|a,1\nbbb,2\n\nc,1\ndddd,2",
            "gLip,}j.",
            "a,  1\nbbb,2\n\n|c,   1\ndddd,2",
        ),
        (
            "|a::1\nbbb::2\n\nc::1\ndddd::2",
            "glip/::\n}j.",
            "a  ::1\nbbb::2\n\n|c   ::1\ndddd::2",
        ),
        (
            "|a,b,c\naa,bb,c\n\na,b,c\naaa,bbb,c",
            "1glip,}j.",
            "a ,b,c\naa,bb,c\n\n|a  ,b,c\naaa,bbb,c",
        ),
        // A count given to the repeat replaces the recorded one.
        ("|a b c d e f", "ys2w)$3.", "(a b) c d e |(f)"),
    ]);
    check_with(
        rust,
        &[
            ("|a\nb\nc", "gccj.", "// a\n|// b\nc"),
            ("|a\nb\nc\nd", "2gccjj.", "// a\n// b\n|// c\n// d"),
            ("|a\nb\nc\nd", "gccj3.", "// a\n|// b\n// c\n// d"),
            ("|a\nb\n\nc\nd", "gcip}j.", "// a\n// b\n\n|// c\n// d"),
            ("|a\nb", "gcc.", "|a\nb"),
            ("|a\nb\nc", "gcj.", "|a\nb\nc"),
            ("|a\nb\nc", "gcjj.", "// a\n|// // b\n// c"),
            // `gy` is not repeated (evil-commentary declares it so): `.` repeats the `x`.
            ("|ab\ncd", "xgyyj.", "// b\n|d"),
        ],
    );
}

// spec: input/evil#R53
#[test]
fn every_add_on_edit_is_one_undo_step() {
    check_one_undo_step(
        evil,
        &[
            ("|foo bar", "ysiw)"),
            ("|foo bar", "ysiw<em>"),
            ("|foo bar", "ysiwfprint\n"),
            ("|a\nb", "ysj)"),
            ("|a\nb", "VjS)"),
            ("|foo bar", "veS)"),
            ("|foo", "ySS)"),
            ("(a|b)", "ds)"),
            ("( a|b )", "ds("),
            ("<p>a|b</p>", "dst"),
            ("(a|b)", "cs)]"),
            ("<p x=\"1\">a|b</p>", "cst<div\n"),
            ("fo|o", "csw)"),
            ("|a=1\nbbb=2,2\ncc=3,3", "glip="),
            ("|a=1\nbbb=2,2\ncc=3,3", "gLG,"),
            ("|a := 1\nbbb := 2", "glip/:=\n"),
            ("|a=1\nbbb=2", "Vjgl="),
            ("x\n  |a\n\n  b\ny", "dii"),
            // A repeat is one step of its own.
        ],
    );
    check_one_undo_step(
        rust,
        &[
            ("|a\n  b\n\nc", "gcG"),
            ("|// a\n// b", "gcj"),
            ("|a\nb", "Vjgc"),
            ("|a\nb", "gyy"),
            ("|a\nb", "<s-/>"),
        ],
    );

    let mut ed = evil("|foo bar baz");
    feed(&mut ed, "ysiw<em>$");
    let steps = ed.undo_tree().len();
    feed(&mut ed, ".");
    assert_eq!(ed.text(), "<em>foo</em> bar <em>baz</em>");
    assert_eq!(ed.undo_tree().len(), steps + 1);
    feed(&mut ed, "u");
    assert_eq!(ed.text(), "<em>foo</em> bar baz");
    feed(&mut ed, "u");
    assert_eq!(ed.text(), "foo bar baz");
}

// spec: input/evil#R53
#[test]
fn visual_forms_are_repeated_over_as_much() {
    // A change made in visual state is repeated over the same extent from point (EV-0035).
    let mut ed = evil("|ab cd ef");
    feed(&mut ed, "x");
    feed(&mut ed, "viwS)");
    assert_eq!(ed.text(), "(b) cd ef");
    feed(&mut ed, "$.");
    assert_eq!(ed.text(), "(b) cd e(f)");
}

// ----- which-key, describe-key, per-buffer state -------------------------------------------

fn seq(text: &str) -> KeySeq {
    text.parse().unwrap()
}

#[test]
fn which_key_lists_the_add_on_keys_after_an_operator() {
    let after = |keys: &str| {
        let mut ed = evil("|foo");
        feed(&mut ed, keys);
        ed.which_key()
    };
    let command = |keys: &str, key: &str| -> Option<(String, String)> {
        let which = after(keys)?;
        let entry = which.entries.iter().find(|e| e.key_text == key)?;
        match &entry.target {
            WhichKeyTarget::Command { name, .. } => Some((name.clone(), entry.layer.clone())),
            WhichKeyTarget::Prefix { .. } => Some(("+prefix".to_owned(), entry.layer.clone())),
        }
    };
    let own = |name: &str, layer: &str| Some((name.to_owned(), layer.to_owned()));

    // After d, c and y: s and S, like their motions.
    for operator in ["d", "c", "y"] {
        assert_eq!(
            command(operator, "s"),
            own("evil-surround-edit", EVIL_OPERATOR_LAYER)
        );
        assert_eq!(
            command(operator, "S"),
            own("evil-Surround-edit", EVIL_OPERATOR_LAYER)
        );
    }
    // The objects, after the object prefixes.
    for (prefix, name) in [("di", "i"), ("ya", "a")] {
        for (key, object) in [
            ("i", format!("evil-indent-plus-{name}-indent")),
            ("I", format!("evil-indent-plus-{name}-indent-up")),
            ("J", format!("evil-indent-plus-{name}-indent-up-down")),
        ] {
            assert_eq!(command(prefix, key), own(&object, EVIL_OPERATOR_LAYER));
        }
    }
    assert_eq!(
        command("di", "p"),
        own("evil-inner-paragraph", EVIL_OPERATOR_LAYER)
    );
    assert_eq!(command("da", "t"), own("evil-a-tag", EVIL_OPERATOR_LAYER));

    // The new operators are listed after g, and list their motions when they wait.
    for (key, name) in [
        ("c", "evil-commentary"),
        ("y", "evil-commentary-yank"),
        ("l", "evil-lion-left"),
        ("L", "evil-lion-right"),
    ] {
        assert_eq!(command("g", key), own(name, EVIL_NORMAL_LAYER));
        let which = after(&format!("g{key}")).unwrap();
        assert_eq!(which.operator, Some(name));
        assert_eq!(which.prefix_text, format!("g {key}"));
        for motion in ["w", "j", "$", "i", "a", "g"] {
            assert!(
                which.entries.iter().any(|e| e.key_text == motion),
                "{motion} after g{key}"
            );
        }
        assert!(which
            .entries
            .iter()
            .all(|e| [EVIL_OPERATOR_LAYER, EVIL_MOTION_LAYER].contains(&e.layer.as_str())));
    }
    assert_eq!(command("gc", "c"), own("evil-change", EVIL_OPERATOR_LAYER));
    assert_eq!(
        command("gcg", "c"),
        own("evil-commentary", EVIL_OPERATOR_LAYER)
    );

    // ys waits for a motion like any operator; the character it reads then is not a key
    // sequence.
    let which = after("ys").unwrap();
    assert_eq!(which.operator, Some("evil-surround-region"));
    assert_eq!(which.prefix_text, "y s");
    assert_eq!(
        command("ys", "s"),
        own("evil-surround-edit", EVIL_OPERATOR_LAYER)
    );
    assert_eq!(
        command("ysi", "w"),
        own("evil-inner-word", EVIL_OPERATOR_LAYER)
    );
    assert_eq!(after("yS").unwrap().operator, Some("evil-Surround-region"));
    for reading in ["ysiw", "ds", "cs", "cs\"", "glip", "ysiw<e"] {
        let mut ed = evil("|\"foo\"");
        feed(&mut ed, reading);
        assert!(ed.which_key().is_none(), "{reading}");
        assert!(!ed.keys_in_progress().is_empty(), "{reading}");
    }
    // Visual state: S, and the operators after g.
    let mut ed = evil("|foo");
    feed(&mut ed, "vg");
    let which = ed.which_key().unwrap();
    for key in ["S", "c", "y", "l", "L"] {
        let entry = which.entries.iter().find(|e| e.key_text == key).unwrap();
        assert_eq!(entry.layer, EVIL_VISUAL_LAYER, "{key}");
    }
}

#[test]
fn describe_key_explains_the_add_on_keys() {
    let ed = evil("|foo");
    let describe = |keys: &str| {
        let d = ed
            .describe_key(&seq(keys))
            .unwrap_or_else(|| panic!("{keys}"));
        let spec = d.spec.unwrap_or_else(|| panic!("{keys}"));
        assert!(!spec.doc.is_empty(), "{keys}");
        assert!(
            spec.source.line > 0 && spec.source.file.contains("evil/"),
            "{keys}"
        );
        (d.command, d.layer, spec.effect)
    };
    let own = |command: &str, layer: &str, effect| (command.to_owned(), layer.to_owned(), effect);
    for (keys, command, layer, effect) in [
        (
            "y s",
            "evil-surround-edit",
            EVIL_OPERATOR_LAYER,
            Effect::Local,
        ),
        (
            "d s",
            "evil-surround-edit",
            EVIL_OPERATOR_LAYER,
            Effect::Local,
        ),
        (
            "c s",
            "evil-surround-edit",
            EVIL_OPERATOR_LAYER,
            Effect::Local,
        ),
        (
            "y S",
            "evil-Surround-edit",
            EVIL_OPERATOR_LAYER,
            Effect::Local,
        ),
        (
            "g c",
            "evil-commentary",
            EVIL_NORMAL_LAYER,
            Effect::Reversible,
        ),
        (
            "g y",
            "evil-commentary-yank",
            EVIL_NORMAL_LAYER,
            Effect::Reversible,
        ),
        ("g l", "evil-lion-left", EVIL_NORMAL_LAYER, Effect::Local),
        ("g L", "evil-lion-right", EVIL_NORMAL_LAYER, Effect::Local),
        (
            "s-/",
            "evil-commentary-line",
            EVIL_NORMAL_LAYER,
            Effect::Reversible,
        ),
        // Through the new operators, as through d.
        (
            "g c c",
            "evil-change",
            EVIL_OPERATOR_LAYER,
            Effect::Reversible,
        ),
        (
            "g c g c",
            "evil-commentary",
            EVIL_OPERATOR_LAYER,
            Effect::Reversible,
        ),
        (
            "g c i p",
            "evil-inner-paragraph",
            EVIL_OPERATOR_LAYER,
            Effect::Local,
        ),
        (
            "g l i p",
            "evil-inner-paragraph",
            EVIL_OPERATOR_LAYER,
            Effect::Local,
        ),
        (
            "d i i",
            "evil-indent-plus-i-indent",
            EVIL_OPERATOR_LAYER,
            Effect::Local,
        ),
        (
            "d a I",
            "evil-indent-plus-a-indent-up",
            EVIL_OPERATOR_LAYER,
            Effect::Local,
        ),
        (
            "y i J",
            "evil-indent-plus-i-indent-up-down",
            EVIL_OPERATOR_LAYER,
            Effect::Local,
        ),
        ("d a t", "evil-a-tag", EVIL_OPERATOR_LAYER, Effect::Local),
    ] {
        assert_eq!(describe(keys), own(command, layer, effect), "{keys}");
    }

    // Interactively, describe-key reads on after the new operators too.
    let mut ed = evil("|foo");
    feed(&mut ed, " hkgcc");
    let message = ed.help_text().unwrap();
    for part in [
        "g c c runs the command evil-change",
        "Completes the operator evil-commentary (effect: reversible)",
    ] {
        assert!(message.contains(part), "{part:?} missing from {message:?}");
    }
    assert_eq!(ed.text(), "foo");
    feed(&mut ed, " hkys");
    let message = ed.help_text().unwrap();
    for part in [
        "y s runs the command evil-surround-edit",
        "Completes the operator evil-yank",
        "evil/surround.rs:",
    ] {
        assert!(message.contains(part), "{part:?} missing from {message:?}");
    }

    // The character and the keys of a tag are evil-char-argument's.
    let mut ed = evil("|foo");
    feed(&mut ed, "ysiw");
    assert_eq!(
        ed.describe_key(&seq(")")).unwrap().command,
        "evil-char-argument"
    );
    feed(&mut ed, "<e");
    for key in ["m", "RET", "DEL"] {
        let described = ed.describe_key(&seq(key)).unwrap();
        assert_eq!(described.command, "evil-char-argument", "{key}");
        assert_eq!(described.layer, "evil-read-char", "{key}");
    }

    // In visual state.
    let mut ed = evil("|foo");
    feed(&mut ed, "v");
    for (keys, command) in [
        ("S", "evil-surround-region"),
        ("g S", "evil-Surround-region"),
        ("g c", "evil-commentary"),
        ("g l", "evil-lion-left"),
        ("i i", "evil-indent-plus-i-indent"),
    ] {
        let described = ed.describe_key(&seq(keys)).unwrap();
        assert_eq!(described.command, command, "{keys}");
        assert_eq!(described.layer, EVIL_VISUAL_LAYER, "{keys}");
    }
}

#[test]
fn every_add_on_command_is_documented_and_bound() {
    let ed = evil("|");
    let files = ["evil/surround.rs", "evil/comment.rs", "evil/align.rs"];
    let commands: Vec<_> = ed
        .commands()
        .into_iter()
        .filter(|spec| files.iter().any(|file| spec.source.file.ends_with(file)))
        .cloned()
        .collect();
    let mut names: Vec<&str> = commands.iter().map(|spec| spec.name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "evil-Surround-edit",
            "evil-Surround-region",
            "evil-commentary",
            "evil-commentary-line",
            "evil-commentary-yank",
            "evil-lion-left",
            "evil-lion-right",
            "evil-surround-edit",
            "evil-surround-region",
            "set-comment-syntax",
        ]
    );
    for spec in &commands {
        assert!(spec.doc.len() > 40, "{} has no docstring", spec.name);
        assert!(spec.source.line > 0);
        if spec.name != SET_COMMENT_SYNTAX {
            assert!(
                !ed.where_is(&spec.name).is_empty(),
                "{} is unbound",
                spec.name
            );
        }
    }
    for layer in [
        EVIL_MOTION_LAYER,
        EVIL_NORMAL_LAYER,
        EVIL_VISUAL_LAYER,
        EVIL_OPERATOR_LAYER,
        EVIL_INSERT_LAYER,
    ] {
        for (key, command) in ed.layer_bindings(layer).unwrap() {
            assert!(
                ed.command(&command).is_some(),
                "{layer}: {key} -> {command}"
            );
        }
    }
}

#[test]
fn what_is_pending_does_not_survive_a_buffer_change() {
    // EV-0011: an operator, a character read and a half-typed tag are the buffer's keys.
    for keys in [
        "ys", "ysiw", "ysiw<e", "ds", "cs", "cs)", "gc", "gl", "glip", "glip/x", "veS",
    ] {
        let mut ed = evil("|(foo) (bar)");
        let other = ed.create_buffer("other");
        ed.apply_ops(
            other,
            &[Op::Insert {
                pos: 0,
                text: "(x) y".into(),
            }],
            TxnSource::Native,
            None,
        )
        .unwrap();
        feed(&mut ed, keys);
        ed.switch_to_buffer(other).unwrap();
        assert_eq!(ed.evil_pending_operator(), None, "{keys}");
        assert!(ed.keys_in_progress().is_empty(), "{keys}");
        // The next keys are keys of their own in the buffer arrived in.
        feed(&mut ed, ")");
        feed(&mut ed, "]");
        feed(&mut ed, "\n");
        assert_eq!(ed.text(), "(x) y", "{keys}");
        ed.switch_to_buffer(1).unwrap();
        feed(&mut ed, ")");
        feed(&mut ed, "]");
        assert_eq!(ed.text(), "(foo) (bar)", "{keys}");
        // And nothing of it is the last change.
        feed(&mut ed, ".");
        assert_eq!(ed.text(), "(foo) (bar)", "{keys}");
    }
}

#[test]
fn a_large_buffer_is_not_scanned_for_a_small_edit() {
    // 100,000 lines: the edits below touch a few lines and must not walk the buffer.
    let line = "    let value = compute(argument, another);\n";
    let text = line.repeat(100_000);
    let mut ed = Editor::new();
    ed.apply_ops(1, &[Op::Insert { pos: 0, text }], TxnSource::Native, None)
        .unwrap();
    ed.set_point(1, line.len() * 50_000 + 8).unwrap();
    ed.set_evil(true);
    ed.set_comment_syntax(1, Some(CommentSyntax::line("//")));
    let start = std::time::Instant::now();
    for _ in 0..20 {
        feed(&mut ed, "gcc");
        feed(&mut ed, "gcc");
        feed(&mut ed, "ysiw)ds)");
        feed(&mut ed, "glj=");
        // No tag anywhere: the search gives up after a bounded distance.
        feed(&mut ed, "dst");
    }
    let per_key = start.elapsed() / (20 * 21);
    assert_eq!(ed.text().len(), line.len() * 100_000);
    // A generous bound for an unoptimised build; a scan of the buffer costs far more.
    assert!(
        per_key < std::time::Duration::from_millis(8),
        "{per_key:?} per key"
    );
}

// ----- properties --------------------------------------------------------------------------

fn addon_key() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec![
        "ys", "yS", "ds", "cs", "s", "S", "gc", "gcc", "gy", "gl", "gL", "ii", "ai", "iI", "aI",
        "iJ", "aJ", "ip", "ap", "it", "at", "iw", "i(", "a\"", ")", "(", "]", "\"", "<", ">", "t",
        "f", "b", "w", "glip/", "=", ",", "\n", "<DEL>", "<ESC>", "v", "V", "d", "c", "y", "j",
        "k", "l", "h", "$", "G", "gg", "2", "3", ".", "u", "<C-r>", "p", "x", "em", "i", "a", "o",
        "(a b)", "a = b,c", "<p>x</p>", "  ", "é日", "<s-/>", "// ",
    ])
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(300))]

    /// Commenting lines that have no comments and then toggling again gives the text back.
    // spec: input/evil#R51, input/evil#R54
    #[test]
    fn comment_then_uncomment_is_the_identity(
        lines in prop::collection::vec("[ \\ta-c(é]{0,6}", 1..6),
        block in any::<bool>(),
        from in 0usize..6,
    ) {
        let text = lines.join("\n");
        let mut ed = evil(&format!("{CURSOR}{text}"));
        let syntax = if block {
            CommentSyntax::block("<!--", "-->")
        } else {
            CommentSyntax::line("//")
        };
        ed.set_comment_syntax(1, Some(syntax));
        for _ in 0..from.min(lines.len() - 1) {
            feed(&mut ed, "j");
        }
        let point = ed.point();
        feed(&mut ed, "gcG");
        let commented = ed.text();
        feed(&mut ed, "gcG");
        prop_assert_eq!(ed.text(), text.clone(), "through {:?}", commented);
        // Point is back on its character too.
        prop_assert_eq!(ed.point(), point);
        // And undoing both steps passes through the same texts.
        if commented != text {
            feed(&mut ed, "u");
            prop_assert_eq!(ed.text(), commented);
            feed(&mut ed, "u");
            prop_assert_eq!(ed.text(), text);
        }
    }

    /// Surrounding something and deleting what surrounds it gives the text back.
    // spec: input/evil#R50
    #[test]
    fn add_then_delete_surround_is_the_identity(
        text in "[a-c .é\\n]{1,16}",
        at in 0usize..16,
        object in prop::sample::select(vec!["iw", "aw", "iW", "$", "l", "s"]),
        pair in prop::sample::select(vec![')', ']', '}', '>', 'b', 'B', '"', '\'', '`']),
    ) {
        let mut ed = evil(&format!("{CURSOR}{text}"));
        ed.set_point(1, at.min(text.chars().count())).unwrap();
        // Normal state puts point on a character before the first key.
        feed(&mut ed, "<ESC>");
        let point = ed.point();
        feed(&mut ed, &format!("ys{object}{pair}"));
        let surrounded = ed.text();
        if surrounded != text {
            prop_assert_eq!(surrounded.chars().count(), text.chars().count() + 2);
            feed(&mut ed, &format!("ds{pair}"));
            prop_assert_eq!(ed.text(), text.clone(), "through {:?}", surrounded);
            prop_assert!(ed.point() <= point);
            // Changing it to another pair and deleting that is the same.
            feed(&mut ed, &format!("ucs{pair}*"));
            prop_assert_eq!(ed.text().chars().count(), text.chars().count() + 2);
            feed(&mut ed, "uu");
            prop_assert_eq!(ed.text(), text);
        }
    }

    /// Whatever is typed, undoing everything returns to the empty buffer and redoing
    /// everything returns to the text there was, and normal state keeps its invariants.
    #[test]
    fn any_add_on_key_sequence_can_be_undone(keys in prop::collection::vec(addon_key(), 0..40)) {
        let mut ed = evil("|");
        ed.set_comment_syntax(1, Some(CommentSyntax::line("//")));
        for key in &keys {
            feed(&mut ed, key);
            // `SPC b k` (a space after `t`, then `b k`) kills the buffer.
            let Some(buf) = ed.buffer(1) else {
                return Err(TestCaseError::reject("the sequence killed the buffer"));
            };
            buf.check_invariants().map_err(TestCaseError::fail)?;
            // `/` in normal state is the search prompt: the keys after it go to the
            // minibuffer, which has its own history.
            if ed.minibuffer().is_some() {
                return Err(TestCaseError::reject("the sequence opened a prompt"));
            }
            // `SPC d` (a space after an operator, then `d`) is dired-jump: another buffer,
            // with an undo history of its own (UT-0003).
            if ed.current_buffer() != 1 {
                return Err(TestCaseError::reject("the sequence left the buffer"));
            }
            if ed.evil_state() != Some(EvilState::Insert) {
                let (point, line) = (buf.point(), buf.line_of(buf.point()));
                prop_assert!(
                    point < buf.line_end(line) || point == buf.line_start(line),
                    "point {} is past the end of line {} in {:?} after {:?}",
                    point, line, buf.text(), keys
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
}
