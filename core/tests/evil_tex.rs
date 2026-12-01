//! evil-tex in LaTeX buffers, driven through `Editor::handle_key`: the text objects, the
//! toggles after `mt`, `]]` and `[[`, `M-n`, and the surround pairs. See EV-0028 to EV-0030
//! in docs/design/decisions/evil.md.

use std::sync::Arc;

use edom_core::edom_syntax::Language;
use edom_core::{Editor, EvilState, KeyChord, MemFs, Op, TxnSource};

const CURSOR: char = '|';

fn unmark(marked: &str) -> (String, usize) {
    let at = marked
        .find(CURSOR)
        .unwrap_or_else(|| panic!("no cursor in {marked:?}"));
    let text = format!("{}{}", &marked[..at], &marked[at + 1..]);
    (text, marked[..at].chars().count())
}

fn mark(text: &str, point: usize) -> String {
    let mut out: String = text.chars().take(point).collect();
    out.push(CURSOR);
    out.extend(text.chars().skip(point));
    out
}

/// An editor in evil normal state whose buffer is LaTeX and holds `marked`.
fn latex(marked: &str) -> Editor {
    let (text, point) = unmark(marked);
    let mut ed = Editor::new();
    ed.apply_ops(1, &[Op::Insert { pos: 0, text }], TxnSource::Native, None)
        .unwrap();
    ed.set_point(1, point).unwrap();
    ed.set_buffer_language(1, Some(Language::Latex)).unwrap();
    ed.set_evil(true);
    ed
}

/// Keys: each character is a key, a newline is `RET`, `<ESC>` and `<M-n>` are chords.
fn feed(ed: &mut Editor, keys: &str) {
    let mut rest = keys;
    while let Some(c) = rest.chars().next() {
        if c == '<' {
            if let Some(close) = rest.find('>') {
                if let Ok(chord) = rest[1..close].parse::<KeyChord>() {
                    ed.handle_key(chord);
                    rest = &rest[close + 1..];
                    continue;
                }
            }
        }
        let chord = match c {
            '\n' => "RET".parse().unwrap(),
            c => KeyChord::char(c),
        };
        ed.handle_key(chord);
        rest = &rest[c.len_utf8()..];
    }
}

fn check(cases: &[(&str, &str, &str)]) {
    for (before, keys, want) in cases {
        let mut ed = latex(before);
        feed(&mut ed, keys);
        assert_eq!(
            mark(&ed.text(), ed.point()),
            *want,
            "{keys:?} on {before:?}"
        );
        assert_eq!(
            ed.evil_state(),
            Some(EvilState::Normal),
            "{keys:?} on {before:?}"
        );
        assert_eq!(ed.evil_pending_operator(), None, "{keys:?} on {before:?}");
    }
}

#[test]
fn text_objects_with_operators() {
    check(&[
        ("a $x^|2$ b", "dim", "a $|$ b"),
        ("a \\(x|\\) b", "dam", "a | b"),
        (
            "\\begin{x}\n  o|ld\n\\end{x}",
            "ciexy<ESC>",
            "\\begin{x}\n  x|y\n\\end{x}",
        ),
        ("\\begin{x}\n  o|ld\n\\end{x}\nz", "dae", "|\nz"),
        ("\\textbf{bo|ld}", "dic", "\\textbf{|}"),
        ("x \\textbf{bo|ld} y", "dac", "x | y"),
        ("x_{i|j}", "di_", "x_{|}"),
        ("e^|2 + 1", "da^", "e| + 1"),
        ("\\left( a |\\right)", "did", "\\left(|\\right)"),
        ("\\left( a |\\right) b", "dad", "| b"),
        ("say ``h|i''", "diQ", "say ``|''"),
        ("say `h|i'", "daq", "say| "),
        (
            "\\section{A}\nt|ext\n\\section{B}\nmore\n",
            "daS",
            "|\\section{B}\nmore\n",
        ),
        // Visual state selects the object.
        ("a $x^|2$ b", "vimd", "a $|$ b"),
    ]);
}

#[test]
fn sections_and_braces_move_point() {
    check(&[
        (
            "|\\section{A}\nx\n\\subsection{B}\ny\n",
            "]]",
            "\\section{A}\nx\n|\\subsection{B}\ny\n",
        ),
        (
            "\\section{A}\nx\n\\section{B}\ny|\n",
            "[[",
            "\\section{A}\nx\n|\\section{B}\ny\n",
        ),
        (
            "\\section{A}\nx\n\\section{B}\ny|\n",
            "2[[",
            "|\\section{A}\nx\n\\section{B}\ny\n",
        ),
        ("|\\section{A}\nx\n\\section{B}\n", "d]]", "|\\section{B}\n"),
        ("\\frac{a|}{b}", "<M-n>", "\\frac{a}{b|}"),
    ]);
}

#[test]
fn toggles_after_m_t_and_marks_after_m() {
    check(&[
        ("(a |+ b)", "mtd", "\\left(a |+ b\\right)"),
        ("\\left(a |+ b\\right)", "mtd", "(a |+ b)"),
        (
            "\\begin{equation}\n|x\n\\end{equation}",
            "mte",
            "\\begin{equation*}\n|x\n\\end{equation*}",
        ),
        ("so \\(|x\\) is", "mtm", "so \\[|x\\] is"),
        ("\\sec|tion{A}", "mtc", "\\sec|tion*{A}"),
    ]);
    // Any other character after m sets that mark, as evil's m.
    let mut ed = latex("ab|c");
    feed(&mut ed, "ma0`a");
    assert_eq!(ed.evil_mark(1, 'a'), Some((1, 2)));
    assert_eq!(ed.point(), 2);
    // u takes a toggle back in one step.
    let mut ed = latex("(a |+ b)");
    feed(&mut ed, "mtdu");
    assert_eq!(ed.text(), "(a + b)");
}

#[test]
fn surround_knows_latex_pairs() {
    check(&[
        ("a w|ord b", "ysiwm", "a |\\(word\\) b"),
        ("a w|ord b", "ysiwM", "a |\\[word\\] b"),
        ("a w|ord b", "ysiw^", "a |^{word} b"),
        ("a w|ord b", "ysiwQ", "a |``word'' b"),
        (
            "a w|ord b",
            "ysiwee",
            "a |\\begin{equation}\nword\n\\end{equation} b",
        ),
        (
            "a w|ord b",
            "ysiwetd",
            "a |\\begin{definition}\nword\n\\end{definition} b",
        ),
        (
            "a w|ord b",
            "ysiwexfoo\n",
            "a |\\begin{foo}\nword\n\\end{foo} b",
        ),
        ("a w|ord b", "ysiwctextbf\n", "a |\\textbf{word} b"),
        ("a w|ord b", "ysiwdp", "a |\\left(word\\right) b"),
        ("a w|ord b", "ysiw;b", "a |\\textbf{word} b"),
        ("$w|ord$", "ysiw;b", "$|\\mathbf{word}$"),
        ("a \\(x|\\) b", "dsm", "a |x b"),
        ("\\begin{x}\n  y|\n\\end{x}", "dse", "|y"),
        ("\\textbf{x|}", "dsc", "|x"),
        ("a \\(|x\\) b", "csmM", "a |\\[x\\] b"),
        ("\\textbf{|x}", "csccmathbf\n", "|\\mathbf{x}"),
        ("\\eps|ilon x", "csccdelta\n", "|\\delta x"),
        // The usual pairs still work.
        ("(a|)", "ds(", "|a"),
    ]);
}

// spec: engine/syntax#R40
#[test]
fn latex_files_get_evil_tex_and_its_keys_say_so() {
    let fs = MemFs::new();
    fs.add_file("/p/paper.tex", "\\section{A}\n");
    fs.add_file("/p/notes.md", "x\n");
    let mut ed = Editor::new();
    ed.set_file_system(Arc::new(fs));
    ed.set_evil(true);
    let tex = ed.visit_file("/p/paper.tex").unwrap();
    let md = ed.visit_file("/p/notes.md").unwrap();
    assert!(ed.evil_tex_mode(tex));
    assert!(!ed.evil_tex_mode(md));
    let describe = |ed: &Editor, buffer, key: &str| {
        ed.describe_key_in(buffer, &key.parse().unwrap())
            .map(|d| d.command)
    };
    assert_eq!(
        describe(&ed, tex, "m").as_deref(),
        Some("evil-tex-set-marker-or-toggle")
    );
    assert_eq!(describe(&ed, md, "m").as_deref(), Some("evil-set-marker"));
    assert_eq!(
        describe(&ed, tex, "] ]").as_deref(),
        Some("evil-tex-go-forward-section")
    );
    assert_eq!(
        describe(&ed, tex, "d i e").as_deref(),
        Some("evil-tex-inner-env")
    );
    assert_eq!(describe(&ed, md, "d i e"), None);
    // Turning LaTeX off takes the mode with it.
    ed.set_buffer_language(tex, None).unwrap();
    assert!(!ed.evil_tex_mode(tex));
}
