//! `auto-fill-mode`, `fill-paragraph` and evil's `gq` and `gw` (EV-0022).

use edom_example_config as example_config;

use edom_core::evil::comment::CommentSyntax;
use edom_core::{Editor, KeyChord, KeyOutcome, Op, TxnSource, DEFAULT_FILL_COLUMN};

fn editor(text: &str, point: usize, evil: bool) -> Editor {
    let mut ed = example_config::editor();
    if !text.is_empty() {
        let insert = Op::Insert {
            pos: 0,
            text: text.to_owned(),
        };
        ed.apply_ops(1, &[insert], TxnSource::Native, None).unwrap();
    }
    ed.set_point(1, point).unwrap();
    ed.set_evil(evil);
    ed
}

fn chords(keys: &str) -> Vec<KeyChord> {
    let mut out = Vec::new();
    let mut rest = keys;
    while let Some(c) = rest.chars().next() {
        if c == '<' {
            if let Some(close) = rest.find('>') {
                if let Ok(chord) = rest[1..close].parse::<KeyChord>() {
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

fn text(ed: &Editor) -> String {
    ed.buffer(1).unwrap().text()
}

fn point(ed: &Editor) -> usize {
    ed.buffer(1).unwrap().point()
}

// spec: input/emacs-editing#R78
#[test]
fn fill_paragraph_with_a_prefix_argument_justifies() {
    let mut ed = editor("one two three four five six", 0, false);
    ed.set_fill_column(1, Some(14));
    ed.run_command("fill-paragraph", Some(4));
    // Every line but the last reaches the column.
    assert_eq!(text(&ed), "one  two three\nfour five six");
    let mut ed = editor("one two three four five six", 0, false);
    ed.set_fill_column(1, Some(14));
    ed.run_command("fill-paragraph", None);
    assert_eq!(text(&ed), "one two three\nfour five six");
}

// spec: input/emacs-editing#R60
#[test]
fn the_fill_column_is_seventy_until_set() {
    let mut ed = editor("abc", 2, false);
    assert_eq!(ed.fill_column(1), DEFAULT_FILL_COLUMN);
    assert_eq!(DEFAULT_FILL_COLUMN, 70);
    // C-x f with a prefix argument, then without: the column of point.
    feed(&mut ed, "<C-u>40<C-x>f");
    assert_eq!(ed.fill_column(1), 40);
    assert_eq!(ed.message(), Some("Fill column set to 40 (was 70)"));
    feed(&mut ed, "<C-x>f");
    assert_eq!(ed.fill_column(1), 2);
    // A column that is not positive is refused, as bad input.
    match ed.run_command("set-fill-column", Some(0)) {
        KeyOutcome::Failed { error, .. } => {
            assert_eq!(error.kind, "bad-input");
            assert_eq!(error.message, "Invalid fill column");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(ed.fill_column(1), 2);
}

// spec: input/emacs-editing#R60
#[test]
fn set_fill_column_refuses_a_column_below_one_with_bad_input() {
    let mut ed = editor("abc", 2, false);
    for n in [0, -3] {
        match ed.run_command("set-fill-column", Some(n)) {
            KeyOutcome::Failed { error, .. } => {
                assert_eq!(error.kind, "bad-input");
                assert_eq!(error.message, "Invalid fill column");
            }
            other => panic!("set-fill-column {n}: {other:?}"),
        }
        assert_eq!(ed.fill_column(1), DEFAULT_FILL_COLUMN);
    }
}

// spec: input/emacs-editing#R68
#[test]
fn typing_a_space_past_the_fill_column_breaks_the_line() {
    let mut ed = editor("", 0, true);
    ed.set_fill_column(1, Some(20));
    feed(&mut ed, "<SPC>ctf");
    assert!(ed.auto_fill(1));
    assert_eq!(
        ed.message(),
        Some("Auto-Fill mode enabled in current buffer")
    );
    feed(&mut ed, "ithe quick brown fox jumps over the lazy dog ");
    assert_eq!(text(&ed), "the quick brown fox\njumps over the lazy\ndog ");
    assert_eq!(point(&ed), text(&ed).chars().count());
    // A word typed without a space after it waits for the space.
    feed(&mut ed, "andthenaverylongword");
    assert!(text(&ed).ends_with("dog andthenaverylongword"));
    feed(&mut ed, " x");
    assert!(text(&ed).ends_with("dog\nandthenaverylongword x"));
    // Evil's undo step is the whole visit to insert state, breaks and all.
    feed(&mut ed, "<ESC>u");
    assert_eq!(text(&ed), "");
}

// spec: input/emacs-editing#R68
#[test]
fn a_break_keeps_the_indentation_and_the_comment_start() {
    let mut ed = editor("", 0, true);
    ed.set_comment_syntax(1, Some(CommentSyntax::line("//")));
    ed.set_auto_fill(1, true);
    ed.set_fill_column(1, Some(25));
    feed(&mut ed, "i    // one two three four five six ");
    assert_eq!(text(&ed), "    // one two three four\n    // five six ");
    // A newline fills the line it ends.
    let mut ed = editor("", 0, true);
    ed.set_comment_syntax(1, Some(CommentSyntax::line("//")));
    ed.set_auto_fill(1, true);
    ed.set_fill_column(1, Some(25));
    feed(&mut ed, "i// alpha beta gamma delta epsilon<RET>");
    assert_eq!(text(&ed), "// alpha beta gamma delta\n// epsilon\n");
}

// spec: input/emacs-editing#R68
#[test]
fn markdown_list_items_continue_under_their_text() {
    let fs = std::sync::Arc::new(edom_core::MemFs::new());
    fs.set_current_dir("/n");
    fs.add_file("/n/list.md", "");
    let mut ed = example_config::editor();
    ed.set_file_system(fs);
    let id = ed.open_file("/n/list.md").unwrap();
    assert!(ed.auto_fill(id), "Markdown starts with auto-fill-mode");
    ed.set_fill_column(id, Some(16));
    ed.set_evil(true);
    feed(&mut ed, "i- one two three four ");
    assert_eq!(ed.buffer(id).unwrap().text(), "- one two three\n  four ");
}

// spec: input/emacs-editing#R68
#[test]
fn in_emacs_one_undo_takes_back_the_space_and_its_break() {
    let mut ed = editor("aaa bbb ccc", 11, false);
    ed.set_auto_fill(1, true);
    ed.set_fill_column(1, Some(8));
    feed(&mut ed, " ");
    assert_eq!(text(&ed), "aaa bbb\nccc ");
    feed(&mut ed, "<C-/>");
    assert_eq!(text(&ed), "aaa bbb ccc");
}

// spec: input/emacs-editing#R68
#[test]
fn off_nothing_breaks() {
    let mut ed = editor("", 0, true);
    ed.set_fill_column(1, Some(5));
    feed(&mut ed, "iaaa bbb ccc ");
    assert_eq!(text(&ed), "aaa bbb ccc ");
}

const PARAGRAPHS: &str = "one two three four five six seven\neight\n\nnine ten eleven twelve";

// spec: input/emacs-editing#R62, input/emacs-editing#R63, input/emacs-editing#R64
#[test]
fn fill_paragraph_fills_the_paragraph_at_point_and_keeps_point_on_its_text() {
    let mut ed = editor(PARAGRAPHS, 14, false);
    ed.set_fill_column(1, Some(15));
    assert_eq!(ed.buffer(1).unwrap().char_at(14), Some('f'));
    feed(&mut ed, "<M-q>");
    assert_eq!(
        text(&ed),
        "one two three\nfour five six\nseven eight\n\nnine ten eleven twelve"
    );
    assert_eq!(ed.buffer(1).unwrap().char_at(point(&ed)), Some('f'));
    assert_eq!(point(&ed), 14);
    // On a blank line nothing happens.
    ed.set_point(1, 40).unwrap();
    feed(&mut ed, "<M-q>");
    assert!(text(&ed).ends_with("\n\nnine ten eleven twelve"));
}

// spec: input/emacs-editing#R62, input/emacs-editing#R63, input/emacs-editing#R64
#[test]
fn fill_paragraph_keeps_a_comment_start_and_joins_short_lines() {
    let text_in = "  ;; a b\n  ;; c d e f g h\n(code)";
    let mut ed = editor(text_in, 0, false);
    ed.set_comment_syntax(1, Some(CommentSyntax::line(";")));
    ed.set_fill_column(1, Some(14));
    feed(&mut ed, "<M-q>");
    assert_eq!(text(&ed), "  ;; a b c d e\n  ;; f g h\n(code)");
}

#[test]
fn gq_fills_what_a_motion_covers_and_moves_to_its_last_line() {
    let mut ed = editor(PARAGRAPHS, 0, true);
    ed.set_fill_column(1, Some(15));
    feed(&mut ed, "gqip");
    assert_eq!(
        text(&ed),
        "one two three\nfour five six\nseven eight\n\nnine ten eleven twelve"
    );
    assert_eq!(point(&ed), 28, "the first non-blank of `seven eight`");
    // `gqq` fills one line, and `u` takes the fill back as one step.
    feed(&mut ed, "Ggqq");
    assert!(text(&ed).ends_with("\n\nnine ten eleven\ntwelve"));
    feed(&mut ed, "u");
    assert!(text(&ed).ends_with("\n\nnine ten eleven twelve"));
}

#[test]
fn gw_keeps_point_on_its_text_and_gww_is_the_current_line() {
    let mut ed = editor(PARAGRAPHS, 14, true);
    ed.set_fill_column(1, Some(15));
    feed(&mut ed, "gwap");
    assert_eq!(ed.buffer(1).unwrap().char_at(point(&ed)), Some('f'));
    assert_eq!(point(&ed), 14);
    let mut ed = editor("aaa bbb ccc ddd\nnext", 0, true);
    ed.set_fill_column(1, Some(8));
    feed(&mut ed, "gww");
    assert_eq!(text(&ed), "aaa bbb\nccc ddd\nnext");
    assert_eq!(point(&ed), 0);
}

#[test]
fn visual_gq_fills_the_selected_lines() {
    let mut ed = editor("a b c d\ne f\ng", 0, true);
    ed.set_fill_column(1, Some(3));
    feed(&mut ed, "Vjgq");
    assert_eq!(text(&ed), "a b\nc d\ne f\ng");
}

/// A file of `name` with `text` in a fresh editor with evil, opened.
fn open_prose(name: &str, text: &str) -> (Editor, edom_core::BufferId) {
    let fs = std::sync::Arc::new(edom_core::MemFs::new());
    fs.set_current_dir("/n");
    fs.add_file(format!("/n/{name}"), text);
    let mut ed = example_config::editor();
    ed.set_file_system(fs);
    let id = ed.open_file(format!("/n/{name}")).unwrap();
    ed.set_evil(true);
    (ed, id)
}

// spec: input/emacs-editing#R68
#[test]
fn auto_fill_is_on_in_every_prose_buffer() {
    for name in ["a.md", "a.hel", "a.typ", "a.txt", "a.fx"] {
        let (ed, id) = open_prose(name, "");
        assert!(ed.auto_fill(id), "{name}");
    }
    let (ed, id) = open_prose("a.rs", "");
    assert!(!ed.auto_fill(id));
}

// spec: input/emacs-editing#R61
#[test]
fn typst_code_is_never_a_fill_prefix() {
    // `#` starts code in Typst, not a comment: a line starting with it is filled as text.
    let (mut ed, id) = open_prose("e.hel", "");
    ed.set_fill_column(id, Some(30));
    feed(
        &mut ed,
        "i#link(\"https://example.com\")[a site] and more words here ",
    );
    let text = ed.buffer(id).unwrap().text();
    assert!(!text.contains("##"), "{text}");
    assert_eq!(
        text,
        "#link(\"https://example.com\")[a\nsite] and more words here "
    );
    // fill-paragraph joins and breaks the same way.
    let (mut ed, id) = open_prose("f.hel", "#helia.link(\"x\")[one]\n#emph[two] three\n");
    ed.set_fill_column(id, Some(70));
    feed(&mut ed, "gqip");
    let text = ed.buffer(id).unwrap().text();
    assert_eq!(text, "#helia.link(\"x\")[one] #emph[two] three\n");
    // A `//` comment is still one.
    let (mut ed, id) = open_prose("g.typ", "");
    ed.set_fill_column(id, Some(20));
    feed(&mut ed, "i// one two three four five ");
    assert_eq!(
        ed.buffer(id).unwrap().text(),
        "// one two three\n// four five "
    );
}

#[test]
fn auto_fill_inside_a_helia_header_keeps_its_indentation() {
    let (mut ed, id) = open_prose("h.hel", "#helia.meta(\n  title: [],\n)\n");
    ed.set_fill_column(id, Some(30));
    // Into the title's brackets.
    ed.set_point(id, "#helia.meta(\n  title: [".chars().count())
        .unwrap();
    feed(&mut ed, "iA rather long title for an entry ");
    let text = ed.buffer(id).unwrap().text();
    assert!(
        !text.contains('#') || text.matches('#').count() == 1,
        "{text}"
    );
    assert_eq!(
        text,
        "#helia.meta(\n  title: [A rather long title\n  for an entry ],\n)\n"
    );
}

const TWO: &str = "one two\nthree four\n\nfive six\nseven eight\n\nnine ten\neleven\n";

// spec: input/emacs-editing#R66, input/emacs-editing#R67
#[test]
fn fill_paragraph_with_a_selection_fills_every_paragraph_it_touches() {
    let mut ed = editor(TWO, 3, true);
    // From the first paragraph into the second (charwise): both, whole.
    feed(&mut ed, "vjjj<s-f>");
    assert_eq!(
        text(&ed),
        "one two three four\n\nfive six seven eight\n\nnine ten\neleven\n"
    );
    assert_eq!(ed.evil_state(), Some(edom_core::EvilState::Normal));
    // One undo step.
    feed(&mut ed, "u");
    assert_eq!(text(&ed), TWO);
    // Without a selection, only the paragraph at point.
    ed.set_point(1, TWO.find("five").unwrap()).unwrap();
    feed(&mut ed, "<s-f>");
    assert_eq!(
        text(&ed),
        "one two\nthree four\n\nfive six seven eight\n\nnine ten\neleven\n"
    );
    // fill-region, linewise.
    let mut ed = editor(TWO, 0, true);
    feed(&mut ed, "Vj");
    ed.run_command("fill-region", None);
    assert_eq!(
        text(&ed),
        "one two three four\n\nfive six\nseven eight\n\nnine ten\neleven\n"
    );
    assert_eq!(ed.evil_state(), Some(edom_core::EvilState::Normal));
}

/// `gq` with a linewise motion (`j`, `k`, a count, `G`) fills the lines it spans as one
/// region, as evil does: `gqj` joins the current and the next line as `gqip` would.
#[test]
fn gq_with_a_linewise_motion_fills_every_line_it_spans() {
    let start = "one two\nthree four\nfive six\nseven\n\nafter";
    let mut ed = editor(start, 0, true);
    feed(&mut ed, "gqj");
    assert_eq!(text(&ed), "one two three four\nfive six\nseven\n\nafter");
    assert_eq!(point(&ed), 0, "on the last line filled, which is the first");

    let mut ed = editor(start, 9, true);
    feed(&mut ed, "gqk");
    assert_eq!(text(&ed), "one two three four\nfive six\nseven\n\nafter");

    let mut ed = editor(start, 0, true);
    feed(&mut ed, "gq2j");
    assert_eq!(text(&ed), "one two three four five six\nseven\n\nafter");

    let mut ed = editor(start, 0, true);
    feed(&mut ed, "2gqj");
    assert_eq!(text(&ed), "one two three four five six\nseven\n\nafter");

    // `G` spans to the last line: the paragraphs are filled each on their own.
    let mut ed = editor(start, 0, true);
    feed(&mut ed, "gqG");
    assert_eq!(text(&ed), "one two three four five six seven\n\nafter");
    assert_eq!(point(&ed), text(&ed).len() - "after".len());

    // `gw` too, with point kept on its text.
    let mut ed = editor(start, 4, true);
    feed(&mut ed, "gwj");
    assert_eq!(text(&ed), "one two three four\nfive six\nseven\n\nafter");
    assert_eq!(point(&ed), 4);
}

/// In a prose buffer (`visual-line-mode`, where `j` and `k` move by screen rows) the
/// operators still take `j` and `k` as buffer lines, linewise (EV-0021, amended).
#[test]
fn gq_with_j_and_k_fills_buffer_lines_in_visual_line_mode() {
    let start = "one two\nthree four\nfive six\nseven\n\nafter";
    let (mut ed, id) = open_prose("a.md", start);
    assert!(ed.visual_line_mode(id));
    let text = |ed: &Editor| ed.buffer(id).unwrap().text();
    feed(&mut ed, "gqj");
    assert_eq!(text(&ed), "one two three four\nfive six\nseven\n\nafter");
    feed(&mut ed, "u");
    assert_eq!(text(&ed), start);
    ed.set_point(id, 9).unwrap();
    feed(&mut ed, "gqk");
    assert_eq!(text(&ed), "one two three four\nfive six\nseven\n\nafter");
    feed(&mut ed, "u");
    ed.set_point(id, 0).unwrap();
    feed(&mut ed, "gq2j");
    assert_eq!(text(&ed), "one two three four five six\nseven\n\nafter");
    feed(&mut ed, "u");
    ed.set_point(id, 0).unwrap();
    feed(&mut ed, "gqG");
    assert_eq!(text(&ed), "one two three four five six seven\n\nafter");
    // `dj` deletes both lines, as everywhere else.
    feed(&mut ed, "u");
    ed.set_point(id, 0).unwrap();
    feed(&mut ed, "dj");
    assert_eq!(text(&ed), "five six\nseven\n\nafter");
    // Outside an operator `j` still moves by screen rows (here a row is a line).
    assert_eq!(
        ed.describe_key_in(id, &"j".parse::<edom_core::KeySeq>().unwrap())
            .map(|d| d.command),
        Some("evil-next-visual-line".to_owned())
    );
}
