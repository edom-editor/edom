//! Emacs's keys without evil (decisions 0140-0146): the mark and the region, the editing
//! keys, query-replace, `evil-mode` at run time, the leader settings and the keys left to
//! the user. Headless: keys typed into a fresh editor, the text and the region asserted.

use edom_core::{Editor, KeyChord, KeyOutcome, KeySeq, Op, Query, TxnSource, Value};

fn keys(ed: &mut Editor, keys: &str) -> KeyOutcome {
    let seq: KeySeq = keys.parse().unwrap();
    let mut last = KeyOutcome::Pending;
    for chord in seq.chords() {
        last = ed.handle_key(*chord);
    }
    last
}

fn type_str(ed: &mut Editor, text: &str) {
    for c in text.chars() {
        let chord = match c {
            '\n' => "RET".parse::<KeySeq>().unwrap().chords()[0],
            ' ' => "SPC".parse::<KeySeq>().unwrap().chords()[0],
            c => KeyChord::char(c),
        };
        ed.handle_key(chord);
    }
}

fn ran(command: &str) -> KeyOutcome {
    KeyOutcome::Ran {
        command: command.to_owned(),
    }
}

/// An editor without evil whose buffer holds `text`, point at `point`.
fn emacs(text: &str, point: usize) -> Editor {
    let mut ed = Editor::new();
    type_str(&mut ed, text);
    let buffer = ed.current_buffer();
    ed.set_point(buffer, point).unwrap();
    ed
}

fn point(ed: &Editor) -> usize {
    ed.point()
}

fn kill(ed: &Editor) -> Option<&str> {
    ed.kill_ring().last().map(String::as_str)
}

fn region(ed: &Editor) -> Option<(usize, usize)> {
    ed.selection()
        .filter(|s| s.region)
        .map(|s| (s.start, s.end))
}

// ----- words -------------------------------------------------------------------------------

// spec: input/emacs-editing#R30
#[test]
fn word_motions_go_over_words_as_emacs_does() {
    let mut ed = emacs("foo_bar, baz qux", 0);
    assert_eq!(keys(&mut ed, "M-f"), ran("forward-word"));
    assert_eq!(point(&ed), 3);
    keys(&mut ed, "M-f");
    assert_eq!(point(&ed), 7);
    keys(&mut ed, "C-u 2 M-f");
    assert_eq!(point(&ed), 16);
    keys(&mut ed, "M-b");
    assert_eq!(point(&ed), 13);
    keys(&mut ed, "M-- M-f");
    assert_eq!(point(&ed), 9);
}

// spec: input/emacs-editing#R23, input/emacs-editing#R28
#[test]
fn killing_words_in_a_row_makes_one_kill() {
    let mut ed = emacs("one two three four", 0);
    keys(&mut ed, "M-d M-d");
    assert_eq!(ed.text(), " three four");
    assert_eq!(kill(&ed), Some("one two"));
    keys(&mut ed, "M->");
    keys(&mut ed, "M-DEL");
    assert_eq!(ed.text(), " three ");
    assert_eq!(kill(&ed), Some("four"), "a new kill after another command");
    keys(&mut ed, "M-DEL");
    assert_eq!(kill(&ed), Some("three four"), "a backward kill goes before");
    keys(&mut ed, "C-a C-y");
    assert_eq!(ed.text(), "three four ");
    // C-w in evil's insert state deletes the word before point, as in Vim.
    let mut ed = emacs("alpha beta", 10);
    ed.set_evil(true);
    keys(&mut ed, "A");
    assert_eq!(keys(&mut ed, "C-w"), ran("evil-delete-backward-word"));
    assert_eq!(ed.text(), "alpha ");
}

// spec: input/emacs-editing#R22, input/emacs-editing#R28
#[test]
fn kill_line_kills_the_rest_the_line_break_or_n_lines() {
    let mut ed = emacs("one\ntwo\nthree\nfour", 1);
    assert_eq!(keys(&mut ed, "C-k"), ran("kill-line"));
    assert_eq!(ed.text(), "o\ntwo\nthree\nfour");
    keys(&mut ed, "C-k");
    assert_eq!(
        ed.text(),
        "otwo\nthree\nfour",
        "at the line's end, its line break"
    );
    assert_eq!(kill(&ed), Some("ne\n"), "kills in a row make one");
    // N lines on from point, line breaks and all.
    keys(&mut ed, "C-a C-u 2 C-k");
    assert_eq!(ed.text(), "four");
    assert_eq!(kill(&ed), Some("otwo\nthree\n"));
    // At the buffer's end there is nothing to kill.
    keys(&mut ed, "C-e");
    keys(&mut ed, "C-k");
    assert_eq!(ed.message(), Some("End of buffer"));
    assert_eq!(ed.text(), "four");

    // 0: back to the line's start.
    let mut ed = emacs("alpha beta", 6);
    keys(&mut ed, "C-u 0 C-k");
    assert_eq!(ed.text(), "beta");
    assert_eq!(kill(&ed), Some("alpha "));
    assert_eq!(point(&ed), 0);

    // Negative: back to the start of the line N up, joined before the kill before it.
    let mut ed = emacs("a\nb\nc", 5);
    keys(&mut ed, "M-- C-k");
    assert_eq!(ed.text(), "a\n");
    assert_eq!(kill(&ed), Some("b\nc"));
    keys(&mut ed, "M-- C-k");
    assert_eq!(ed.text(), "");
    assert_eq!(kill(&ed), Some("a\nb\nc"));
}

// spec: input/emacs-editing#R28
#[test]
fn a_kill_in_a_read_only_buffer_copies() {
    let mut ed = emacs("keep this", 0);
    let buffer = ed.current_buffer();
    ed.set_buffer_read_only(buffer, true).unwrap();
    keys(&mut ed, "C-k");
    assert_eq!(ed.text(), "keep this");
    assert_eq!(kill(&ed), Some("keep this"));
    assert_eq!(
        ed.message(),
        Some("Buffer is read-only; text copied to the kill ring")
    );
}

// spec: input/emacs-editing#R75
#[test]
fn kill_whole_line_kills_lines_with_their_breaks() {
    let mut ed = emacs("one\ntwo\nthree", 5);
    assert_eq!(
        ed.run_command("kill-whole-line", None),
        ran("kill-whole-line")
    );
    assert_eq!(ed.text(), "one\nthree");
    assert_eq!(kill(&ed), Some("two\n"));
    // On the last line the line break before it goes.
    ed.run_command("kill-whole-line", None);
    assert_eq!(ed.text(), "one");
    assert!(kill(&ed).unwrap().ends_with("\nthree"));

    let mut ed = emacs("ab\ncd", 4);
    ed.run_command("kill-whole-line", Some(0));
    assert_eq!(ed.text(), "ab\n", "0: the line's text only");

    let mut ed = emacs("a\nb\nc", 4);
    ed.run_command("kill-whole-line", Some(-1));
    assert_eq!(ed.text(), "a\nb", "negative: back to the line break before");
    assert_eq!(kill(&ed), Some("\nc"));
}

// spec: input/emacs-editing#R73
#[test]
fn the_kill_ring_keeps_at_most_kill_ring_max_entries() {
    let mut ed = emacs("", 0);
    assert_eq!(ed.setting_value("kill-ring-max"), Some(Value::Int(120)));
    for i in 0..130 {
        ed.kill_new(format!("kill {i}"));
    }
    assert_eq!(ed.kill_ring().len(), 120);
    assert_eq!(ed.kill_ring()[0], "kill 10", "the oldest go");
    ed.set_setting("kill-ring-max", Value::Int(3)).unwrap();
    assert_eq!(ed.kill_ring(), ["kill 127", "kill 128", "kill 129"]);
    ed.kill_new("newest".to_owned());
    assert_eq!(ed.kill_ring(), ["kill 128", "kill 129", "newest"]);
}

// spec: input/emacs-editing#R40, input/emacs-editing#R41
#[test]
fn case_commands_change_words_and_the_region() {
    let mut ed = emacs("hello wORLD again", 0);
    keys(&mut ed, "M-u");
    assert_eq!(ed.text(), "HELLO wORLD again");
    assert_eq!(point(&ed), 5);
    keys(&mut ed, "M-c");
    assert_eq!(ed.text(), "HELLO World again");
    keys(&mut ed, "M-l");
    assert_eq!(
        ed.text(),
        "HELLO World again",
        "nothing more on a lower-case word"
    );
    keys(&mut ed, "M-b M-b M-b M-l");
    assert_eq!(ed.text(), "hello World again");
    // A negative argument changes the words before point and leaves it.
    keys(&mut ed, "M-> M-- 2 M-u");
    assert_eq!(ed.text(), "hello WORLD AGAIN");
    assert_eq!(point(&ed), 17);
    keys(&mut ed, "C-a C-SPC M-f C-x C-l");
    assert_eq!(ed.text(), "hello WORLD AGAIN");
    keys(&mut ed, "C-SPC M-f C-x C-l");
    assert_eq!(ed.text(), "hello world AGAIN");
    keys(&mut ed, "C-SPC M-b C-x C-u");
    assert_eq!(ed.text(), "hello WORLD AGAIN");
}

// spec: input/emacs-editing#R43, input/emacs-editing#R44
#[test]
fn transposing_swaps_characters_and_words() {
    let mut ed = emacs("abc", 1);
    keys(&mut ed, "C-t");
    assert_eq!(ed.text(), "bac");
    assert_eq!(point(&ed), 2);
    // At the end of a line, the two characters before point.
    keys(&mut ed, "C-e C-t");
    assert_eq!(ed.text(), "bca");
    let mut ed = emacs("FOO, BAR baz", 2);
    keys(&mut ed, "M-t");
    assert_eq!(ed.text(), "BAR, FOO baz");
    assert_eq!(point(&ed), 8);
    let mut ed = emacs("one", 3);
    assert!(matches!(keys(&mut ed, "M-t"), KeyOutcome::Failed { .. }));
}

// spec: input/emacs-editing#R34, input/emacs-editing#R45, input/emacs-editing#R46
#[test]
fn whitespace_indentation_and_lines() {
    let mut ed = emacs("a   \t b", 3);
    keys(&mut ed, "M-SPC");
    assert_eq!(ed.text(), "a b");
    assert_eq!(point(&ed), 2);
    keys(&mut ed, "M-\\");
    assert_eq!(ed.text(), "ab");
    let mut ed = emacs("    indented", 10);
    keys(&mut ed, "M-m");
    assert_eq!(point(&ed), 4);
    keys(&mut ed, "C-o");
    assert_eq!(ed.text(), "    \nindented");
    assert_eq!(point(&ed), 4);
}

// spec: input/emacs-editing#R24
#[test]
fn zap_to_char_reads_a_character() {
    let mut ed = emacs("abc-def-ghi", 0);
    assert_eq!(keys(&mut ed, "M-z"), ran("zap-to-char"));
    assert_eq!(ed.message(), Some("Zap to char: "));
    assert_eq!(keys(&mut ed, "-"), ran("zap-to-char"));
    assert_eq!(ed.text(), "def-ghi");
    assert_eq!(kill(&ed), Some("abc-"));
    keys(&mut ed, "C-u 2 M-z -");
    assert_eq!(ed.text(), "def-ghi", "only one more: the search fails");
    keys(&mut ed, "M-z C-g");
    assert_eq!(ed.text(), "def-ghi");
    keys(&mut ed, "x");
    assert_eq!(ed.text(), "xdef-ghi", "the read was given up");
}

// spec: input/emacs-editing#R31, input/emacs-editing#R32, input/emacs-editing#R33
#[test]
fn paragraphs_and_sexps() {
    let mut ed = emacs("one\ntwo\n\nthree\n", 0);
    keys(&mut ed, "M-}");
    assert_eq!(point(&ed), 8);
    keys(&mut ed, "M-}");
    assert_eq!(point(&ed), 15);
    keys(&mut ed, "M-{");
    assert_eq!(point(&ed), 8);
    let mut ed = emacs("(a (b c)) \"s\" sym", 0);
    keys(&mut ed, "C-M-f");
    assert_eq!(point(&ed), 9);
    keys(&mut ed, "C-M-f C-M-f");
    assert_eq!(point(&ed), 17);
    keys(&mut ed, "C-M-b");
    assert_eq!(point(&ed), 14);
}

// spec: input/emacs-editing#R4
#[test]
fn the_mark_ring_keeps_sixteen_earlier_marks() {
    let mut ed = emacs(&"x".repeat(30), 0);
    let buffer = ed.current_buffer();
    for at in 0..20 {
        ed.set_point(buffer, at).unwrap();
        keys(&mut ed, "C-SPC");
    }
    assert_eq!(ed.mark(buffer), Some(19));
    let ring = ed.mark_ring(buffer);
    assert_eq!(ring.len(), 16, "{ring:?}");
    assert_eq!(ring[0], 18, "newest first; the oldest went");
}

// spec: input/emacs-editing#R72
#[test]
fn comment_dwim_without_a_comment_syntax_says_so() {
    let mut ed = emacs("abc", 0);
    keys(&mut ed, "M-;");
    assert_eq!(
        ed.message(),
        Some("No comment syntax is known for this buffer (set-comment-syntax sets one)")
    );
    assert_eq!(ed.text(), "abc");
}

// spec: input/emacs-editing#R33
#[test]
fn a_line_of_only_blanks_separates_paragraphs_in_emacs_not_in_evil() {
    // Inserted as it is: typed, RET could indent the line after the blank one.
    let mut ed = Editor::new();
    let insert = Op::Insert {
        pos: 0,
        text: "one\n  \ntwo".to_owned(),
    };
    ed.apply_ops(1, &[insert], TxnSource::Native, None).unwrap();
    ed.set_point(1, 0).unwrap();
    keys(&mut ed, "M-}");
    assert_eq!(point(&ed), 4, "the start of the blank line");
    keys(&mut ed, "M-}");
    assert_eq!(point(&ed), 10);
    keys(&mut ed, "M-{");
    assert_eq!(point(&ed), 4);
    // Vim's `}` stops at empty lines only: past the blank line, to the last character.
    let buffer = ed.current_buffer();
    ed.set_point(buffer, 0).unwrap();
    ed.set_evil(true);
    keys(&mut ed, "}");
    assert_eq!(point(&ed), 9);
}

// spec: input/emacs-editing#R70, input/emacs-editing#R71, input/emacs-editing#R72
#[test]
fn comment_dwim_comments_the_region_or_adds_a_comment() {
    let mut ed = emacs("let x = 1;\nlet y = 2;\n", 0);
    let buffer = ed.current_buffer();
    ed.set_comment_syntax(
        buffer,
        Some(edom_core::evil::comment::CommentSyntax::line("//")),
    );
    keys(&mut ed, "M-;");
    assert_eq!(ed.text(), "let x = 1; // \nlet y = 2;\n");
    assert_eq!(point(&ed), 14);
    keys(&mut ed, "C-x h M-;");
    assert_eq!(ed.text(), "// let x = 1; // \n// let y = 2;\n");
}

// ----- the mark and the region -------------------------------------------------------------

// spec: core/text#R15, core/text#R16, input/emacs-editing#R1, input/emacs-editing#R2
// spec: input/emacs-editing#R9, input/emacs-editing#R10, input/emacs-editing#R20
// spec: input/emacs-editing#R21
#[test]
fn the_region_is_between_point_and_the_mark() {
    let mut ed = emacs("hello world", 0);
    let buffer = ed.current_buffer();
    assert_eq!(region(&ed), None);
    assert_eq!(keys(&mut ed, "C-SPC"), ran("set-mark-command"));
    assert_eq!(ed.message(), Some("Mark set"));
    assert!(ed.mark_active(buffer));
    keys(&mut ed, "M-f");
    assert_eq!(region(&ed), Some((0, 5)));
    assert!(ed.use_region_p(buffer));
    // Lisp sees it as region-beginning and region-end do.
    assert_eq!(
        ed.query(buffer, &Query::Region).unwrap(),
        Value::List(vec![Value::Int(0), Value::Int(5)])
    );
    // M-w copies it and deactivates the mark.
    assert_eq!(keys(&mut ed, "M-w"), ran("kill-ring-save"));
    assert_eq!(kill(&ed), Some("hello"));
    assert_eq!(region(&ed), None);
    assert_eq!(ed.mark(buffer), Some(0));
    // C-w kills between point and the mark, active or not.
    keys(&mut ed, "C-w");
    assert_eq!(ed.text(), " world");
    assert_eq!(kill(&ed), Some("hello"));
    // C-g deactivates; C-SPC C-SPC sets the mark without activating it.
    keys(&mut ed, "C-SPC C-e");
    assert!(region(&ed).is_some());
    keys(&mut ed, "C-g");
    assert_eq!(region(&ed), None);
    keys(&mut ed, "C-SPC C-SPC");
    assert_eq!(ed.message(), Some("Mark deactivated"));
    assert!(!ed.mark_active(buffer));
    assert_eq!(ed.mark(buffer), Some(6));
    // An edit deactivates it.
    keys(&mut ed, "C-a C-SPC C-f");
    assert!(region(&ed).is_some());
    type_str(&mut ed, "x");
    assert_eq!(region(&ed), None);
    // Without a mark, C-w says so.
    let mut ed = emacs("abc", 0);
    match keys(&mut ed, "C-w") {
        KeyOutcome::Failed { error, .. } => assert!(error.message.contains("mark is not set")),
        other => panic!("{other:?}"),
    }
}

// spec: core/text#R15, input/emacs-editing#R5, input/emacs-editing#R6, input/emacs-editing#R7
#[test]
fn exchange_mark_whole_buffer_and_mark_word() {
    let mut ed = emacs("one two three", 4);
    let buffer = ed.current_buffer();
    keys(&mut ed, "C-SPC M-f");
    keys(&mut ed, "C-x C-x");
    assert_eq!(point(&ed), 4);
    assert_eq!(ed.mark(buffer), Some(7));
    assert_eq!(region(&ed), Some((4, 7)));
    keys(&mut ed, "C-g C-x C-x");
    assert_eq!(region(&ed), Some((4, 7)), "C-x C-x activates the mark");
    keys(&mut ed, "C-g C-u C-x C-x");
    assert_eq!(region(&ed), None, "with an argument it does not");
    keys(&mut ed, "C-x h");
    assert_eq!(region(&ed), Some((0, 13)));
    assert_eq!(point(&ed), 0);
    keys(&mut ed, "C-g M-@");
    assert_eq!(region(&ed), Some((0, 3)));
    keys(&mut ed, "M-@");
    assert_eq!(region(&ed), Some((0, 7)), "again: a word further");
    keys(&mut ed, "C-x h C-w");
    assert_eq!(ed.text(), "");
    assert_eq!(kill(&ed), Some("one two three"));
}

// spec: core/text#R15, input/emacs-editing#R3, input/emacs-editing#R4, input/emacs-editing#R25
#[test]
fn the_mark_ring_goes_back_through_earlier_marks() {
    let mut ed = emacs("a b c d e", 0);
    let buffer = ed.current_buffer();
    for at in [2, 4, 6] {
        ed.set_point(buffer, at).unwrap();
        keys(&mut ed, "C-SPC C-g");
    }
    ed.set_point(buffer, 8).unwrap();
    assert_eq!(ed.mark(buffer), Some(6));
    assert_eq!(ed.mark_ring(buffer), [4, 2]);
    keys(&mut ed, "C-u C-SPC");
    assert_eq!(point(&ed), 6);
    assert_eq!(ed.mark(buffer), Some(4));
    keys(&mut ed, "C-u C-SPC");
    assert_eq!(point(&ed), 4);
    keys(&mut ed, "C-u C-SPC");
    assert_eq!(point(&ed), 2);
    // A yank leaves the mark at its start: C-x C-x selects what it put in.
    let mut ed = emacs("x", 1);
    ed.kill_new("yanked".into());
    keys(&mut ed, "C-y C-x C-x");
    assert_eq!(region(&ed), Some((1, 7)));
}

// spec: core/text#R16, input/emacs-editing#R11
#[test]
fn transient_mark_mode_off_leaves_the_region_undrawn() {
    let mut ed = emacs("abc def", 0);
    keys(&mut ed, "C-SPC M-f");
    assert!(region(&ed).is_some());
    ed.run_command("transient-mark-mode", Some(0));
    assert_eq!(region(&ed), None);
    keys(&mut ed, "C-w");
    assert_eq!(ed.text(), " def", "the region commands still use the mark");
}

#[test]
fn command_c_and_x_act_on_the_region_without_evil() {
    let mut ed = emacs("copy me", 0);
    keys(&mut ed, "C-SPC C-e s-c");
    assert_eq!(kill(&ed), Some("copy me"));
    assert_eq!(region(&ed), None);
    keys(&mut ed, "s-a");
    assert_eq!(region(&ed), Some((0, 7)));
    keys(&mut ed, "s-x");
    assert_eq!(ed.text(), "");
}

// ----- query-replace -----------------------------------------------------------------------

// spec: input/emacs-editing#R50, input/emacs-editing#R53, input/emacs-editing#R54
// spec: input/emacs-editing#R57, input/emacs-editing#R58
#[test]
fn query_replace_asks_about_each_match() {
    let mut ed = emacs("foo bar foo baz foo qux foo", 0);
    assert_eq!(keys(&mut ed, "M-%"), ran("query-replace"));
    assert_eq!(ed.minibuffer().unwrap().prompt(), "Query replace: ");
    type_str(&mut ed, "foo");
    keys(&mut ed, "RET");
    assert_eq!(
        ed.minibuffer().unwrap().prompt(),
        "Query replace foo with: "
    );
    type_str(&mut ed, "X");
    keys(&mut ed, "RET");
    assert!(ed.query_replacing());
    assert_eq!(ed.query_replace_match(), Some((0, 3)));
    assert_eq!(point(&ed), 3);
    assert!(ed
        .message()
        .unwrap()
        .starts_with("Query replacing foo with X"));
    // y replaces, n skips, then ! replaces the rest.
    assert_eq!(keys(&mut ed, "y"), ran("query-replace-act"));
    assert_eq!(ed.text(), "X bar foo baz foo qux foo");
    assert_eq!(ed.query_replace_match(), Some((6, 9)));
    keys(&mut ed, "n");
    assert_eq!(ed.query_replace_match(), Some((14, 17)));
    keys(&mut ed, "!");
    assert_eq!(ed.text(), "X bar foo baz X qux X");
    assert!(!ed.query_replacing());
    assert_eq!(ed.message(), Some("Replaced 3 occurrences"));
    // One undo takes every replacement back.
    keys(&mut ed, "C-/");
    assert_eq!(ed.text(), "foo bar foo baz foo qux foo");
}

// spec: input/emacs-editing#R74
#[test]
fn a_prefix_argument_replaces_whole_words_only() {
    let mut ed = emacs("cat catalog cat-like bobcat cat", 0);
    keys(&mut ed, "C-u M-%");
    assert_eq!(ed.minibuffer().unwrap().prompt(), "Query replace word: ");
    type_str(&mut ed, "cat");
    keys(&mut ed, "RET");
    assert_eq!(
        ed.minibuffer().unwrap().prompt(),
        "Query replace word cat with: "
    );
    type_str(&mut ed, "dog");
    keys(&mut ed, "RET");
    assert!(ed
        .message()
        .unwrap()
        .starts_with("Query replacing word cat with dog"));
    keys(&mut ed, "!");
    assert_eq!(ed.text(), "dog catalog dog-like bobcat dog");
    assert_eq!(ed.message(), Some("Replaced 3 occurrences"));

    // replace-string too; without the argument every occurrence is replaced.
    let mut ed = emacs("cat catalog", 0);
    ed.run_command_with_args(
        "replace-string",
        Some(1),
        vec![Value::Str("cat".into()), Value::Str("dog".into())],
    );
    assert_eq!(ed.text(), "dog catalog");
    ed.set_point(ed.current_buffer(), 0).unwrap();
    ed.run_command_with_args(
        "replace-string",
        None,
        vec![Value::Str("cat".into()), Value::Str("dog".into())],
    );
    assert_eq!(ed.text(), "dog dogalog");
}

// spec: input/emacs-editing#R52, input/emacs-editing#R58, input/emacs-editing#R59
#[test]
fn a_region_scoped_replace_leaves_the_mark_at_the_regions_start() {
    let mut ed = emacs("x a a y a", 2);
    let buffer = ed.current_buffer();
    keys(&mut ed, "C-SPC");
    ed.set_point(buffer, 6).unwrap();
    keys(&mut ed, "M-%");
    type_str(&mut ed, "a");
    keys(&mut ed, "RET");
    type_str(&mut ed, "b");
    keys(&mut ed, "RET");
    assert_eq!(
        ed.query_replace_match(),
        Some((2, 3)),
        "the region's first match"
    );
    keys(&mut ed, "!");
    assert_eq!(ed.text(), "x b b y a", "only the region's");
    assert_eq!(ed.mark(buffer), Some(2), "where the scope started");

    // replace-string the same way.
    let mut ed = emacs("x a a y a", 2);
    keys(&mut ed, "C-SPC");
    ed.set_point(buffer, 6).unwrap();
    ed.run_command_with_args(
        "replace-string",
        None,
        vec![Value::Str("a".into()), Value::Str("b".into())],
    );
    assert_eq!(ed.text(), "x b b y a");
    assert_eq!(ed.mark(buffer), Some(2));
}

// spec: input/emacs-editing#R55, input/emacs-editing#R77
#[test]
fn c_g_stops_a_query_replace_and_says_quit() {
    let mut ed = emacs("a a a", 0);
    keys(&mut ed, "M-%");
    type_str(&mut ed, "a");
    keys(&mut ed, "RET");
    type_str(&mut ed, "b");
    keys(&mut ed, "RET");
    keys(&mut ed, "y");
    keys(&mut ed, "C-g");
    assert!(!ed.query_replacing());
    assert_eq!(ed.text(), "b a a", "what was replaced stays");
    assert_eq!(ed.message(), Some("Quit"), "as Emacs's quit says");
}

// spec: input/emacs-editing#R76
#[test]
fn y_and_n_in_capitals_replace_the_rest_or_stop() {
    for (key, expected) in [("Y", "b b b"), ("N", "a a a")] {
        let mut ed = emacs("a a a", 0);
        keys(&mut ed, "M-%");
        type_str(&mut ed, "a");
        keys(&mut ed, "RET");
        type_str(&mut ed, "b");
        keys(&mut ed, "RET");
        assert!(ed.query_replacing());
        keys(&mut ed, key);
        assert!(!ed.query_replacing(), "{key}");
        assert_eq!(ed.text(), expected, "{key}");
    }
}

/// `,` replaces and stays on the match; `^` goes back to the match before, which answers
/// as it now stands: a replaced one is only gone on from.
// spec: input/emacs-editing#R54a
#[test]
fn query_replace_comma_stays_and_caret_goes_back() {
    let mut ed = emacs("a a a a", 0);
    ed.run_command_with_args(
        "query-replace",
        None,
        vec![Value::Str("a".into()), Value::Str("bb".into())],
    );
    assert_eq!(ed.query_replace_match(), Some((0, 1)));
    assert_eq!(keys(&mut ed, ","), ran("query-replace-act-and-show"));
    assert_eq!(ed.text(), "bb a a a");
    // It stays, showing the replacement; y then only goes on.
    assert_eq!(ed.query_replace_match(), Some((0, 2)));
    keys(&mut ed, "y");
    assert_eq!(ed.text(), "bb a a a");
    assert_eq!(ed.query_replace_match(), Some((3, 4)));
    keys(&mut ed, "n");
    assert_eq!(ed.query_replace_match(), Some((5, 6)));
    // Back to the skipped one, which y replaces; back again to the first, replaced.
    assert_eq!(keys(&mut ed, "^"), ran("query-replace-backup"));
    assert_eq!(ed.query_replace_match(), Some((3, 4)));
    assert_eq!(point(&ed), 4);
    keys(&mut ed, "^");
    assert_eq!(ed.query_replace_match(), Some((0, 2)));
    keys(&mut ed, "SPC");
    assert_eq!(
        ed.text(),
        "bb a a a",
        "a replaced match is not replaced again"
    );
    assert_eq!(ed.query_replace_match(), Some((3, 4)));
    keys(&mut ed, "y");
    assert_eq!(ed.text(), "bb bb a a");
    keys(&mut ed, "!");
    assert_eq!(ed.text(), "bb bb bb bb");
    assert_eq!(ed.message(), Some("Replaced 4 occurrences"));
    keys(&mut ed, "C-/");
    assert_eq!(ed.text(), "a a a a", "one undo step");
}

// spec: input/emacs-editing#R54, input/emacs-editing#R55
#[test]
fn query_replace_stops_on_q_dot_and_any_other_key() {
    let mut ed = emacs("a a a a", 0);
    keys(&mut ed, "M-%");
    type_str(&mut ed, "a");
    keys(&mut ed, "RET");
    type_str(&mut ed, "b");
    keys(&mut ed, "RET");
    keys(&mut ed, "SPC");
    keys(&mut ed, "DEL");
    assert_eq!(keys(&mut ed, "."), ran("query-replace-act-and-exit"));
    assert_eq!(ed.text(), "b a b a");
    assert!(!ed.query_replacing());
    // q stops, leaving point at the match.
    keys(&mut ed, "M-<");
    ed.run_command_with_args(
        "query-replace",
        None,
        vec![Value::Str("a".into()), Value::Str("c".into())],
    );
    assert_eq!(ed.query_replace_match(), Some((2, 3)));
    assert_eq!(keys(&mut ed, "q"), ran("query-replace-exit"));
    assert_eq!(ed.text(), "b a b a");
    assert_eq!(point(&ed), 3);
    // Any other key stops it and is read as usual.
    keys(&mut ed, "M-<");
    ed.run_command_with_args(
        "query-replace",
        None,
        vec![Value::Str("a".into()), Value::Str("c".into())],
    );
    assert_eq!(keys(&mut ed, "C-e"), ran("move-end-of-line"));
    assert!(!ed.query_replacing());
    assert_eq!(point(&ed), 7);
}

// spec: input/emacs-editing#R51, input/emacs-editing#R56, input/emacs-editing#R59
#[test]
fn query_replace_regexp_and_case() {
    let mut ed = emacs("key=value other=thing", 0);
    ed.run_command_with_args(
        "query-replace-regexp",
        None,
        vec![
            Value::Str("\\([a-z]+\\)=\\([a-z]+\\)".into()),
            Value::Str("\\2:\\1".into()),
        ],
    );
    keys(&mut ed, "!");
    assert_eq!(ed.text(), "value:key thing:other");
    // Lower-case text matches any case, and the replacement follows it.
    let mut ed = emacs("Foo foo FOO", 0);
    ed.run_command_with_args(
        "replace-string",
        None,
        vec![Value::Str("foo".into()), Value::Str("bar".into())],
    );
    assert_eq!(ed.text(), "Bar bar BAR");
    assert_eq!(ed.message(), Some("Replaced 3 occurrences"));
    // Only in the active region.
    let mut ed = emacs("x x x x", 2);
    keys(&mut ed, "C-SPC M-f M-f");
    ed.run_command_with_args(
        "replace-string",
        None,
        vec![Value::Str("x".into()), Value::Str("y".into())],
    );
    assert_eq!(ed.text(), "x y y x");
}

// ----- evil-mode ---------------------------------------------------------------------------

// spec: input/emacs-editing#R12, input/evil#R2
#[test]
fn evil_mode_turns_evil_on_and_off_at_run_time() {
    let mut ed = emacs("hello world", 0);
    assert!(!ed.evil_enabled());
    assert_eq!(ed.run_command("evil-mode", None), ran("evil-mode"));
    assert!(ed.evil_enabled());
    assert_eq!(ed.evil_state(), Some(edom_core::EvilState::Normal));
    keys(&mut ed, "v e");
    assert_eq!(
        ed.selection().map(|s| (s.start, s.end, s.region)),
        Some((0, 5, false))
    );
    // Off: the visual selection is the active region.
    ed.run_command("evil-mode", Some(-1));
    assert!(!ed.evil_enabled());
    assert_eq!(region(&ed), Some((0, 5)));
    type_str(&mut ed, "x");
    assert_eq!(ed.text(), "hellox world", "keys type without evil");
    // On again with an active region: visual state over it.
    keys(&mut ed, "C-a C-SPC M-f");
    ed.run_command("evil-mode", Some(1));
    assert_eq!(
        ed.evil_state(),
        Some(edom_core::EvilState::Visual { linewise: false })
    );
    assert_eq!(ed.selection().map(|s| (s.start, s.end)), Some((0, 6)));
    keys(&mut ed, "d");
    assert_eq!(ed.text(), " world");
    // A setting too, as Emacs's mode variables are.
    ed.set_setting("evil-mode", Value::Bool(false)).unwrap();
    assert!(!ed.evil_enabled());
    assert_eq!(ed.setting_value("evil-mode"), Some(Value::Bool(false)));
}

// ----- the leader --------------------------------------------------------------------------

// spec: input/keymaps#R39
#[test]
fn the_leader_is_under_c_c_space_without_evil() {
    let mut ed = emacs("", 0);
    let d = ed.describe_key(&"C-c SPC .".parse().unwrap()).unwrap();
    assert_eq!(
        (d.command.as_str(), d.layer.as_str()),
        ("find-file", "global")
    );
    assert_eq!(keys(&mut ed, "C-c SPC b"), KeyOutcome::Pending);
    let which = ed.which_key().expect("which-key after a prefix");
    assert!(which.entries.iter().any(|e| e.key_text == "b"));
    keys(&mut ed, "C-g");
    // Another key for it.
    ed.set_setting("evil-leader-alt-key", Value::Str("<f8>".into()))
        .unwrap();
    assert_eq!(ed.describe_key(&"C-c SPC .".parse().unwrap()), None);
    let d = ed.describe_key(&"<f8> .".parse().unwrap()).unwrap();
    assert_eq!(d.command, "find-file");
    assert!(ed
        .set_setting("evil-leader-alt-key", Value::Str("C-q C-".into()))
        .is_err());
}

// spec: input/keymaps#R37, input/keymaps#R38
#[test]
fn the_leader_key_can_be_another() {
    let mut ed = emacs("abc", 0);
    ed.set_evil(true);
    let describe =
        |ed: &Editor, key: &str| ed.describe_key(&key.parse().unwrap()).map(|d| d.command);
    assert_eq!(describe(&ed, "SPC ."), Some("find-file".into()));
    ed.set_setting("evil-leader-key", Value::Str(",".into()))
        .unwrap();
    assert_eq!(describe(&ed, ", ."), Some("find-file".into()));
    assert_eq!(describe(&ed, "SPC"), Some("evil-forward-char".into()));
    // Keys bound after SPC in the leader layer are the leader's, whatever its key.
    ed.bind_key_from_lisp("evil-leader", "SPC o x", "undo", None)
        .unwrap();
    assert_eq!(describe(&ed, ", o x"), Some("undo".into()));
    keys(&mut ed, "l , o x");
    assert_eq!(point(&ed), 1);
    ed.set_setting("evil-leader-key", Value::Str("SPC".into()))
        .unwrap();
    assert_eq!(describe(&ed, "SPC o x"), Some("undo".into()));
    assert_eq!(
        describe(&ed, ","),
        Some("evil-repeat-find-char-reverse".into())
    );
}

// spec: input/keymaps#R40, input/keymaps#R41
#[test]
fn a_modes_localleader_map_is_under_spc_m() {
    let mut ed = emacs("", 0);
    let buffer = ed.current_buffer();
    for (layer, precedence) in [("toy", 350), ("toy/normal", 350), ("toy/visual", 350)] {
        ed.define_layer(layer, precedence);
        ed.set_layer_enabled_in(layer, buffer, true).unwrap();
    }
    ed.alias_layer("toy-mode-map", "toy");
    ed.bind_key_from_lisp("toy-mode-map/localleader", "x", "undo", Some("Undo"))
        .unwrap();
    assert!(ed
        .localleader_layers()
        .contains(&"toy/localleader".to_owned()));
    let describe =
        |ed: &Editor, key: &str| ed.describe_key(&key.parse().unwrap()).map(|d| d.command);
    // Without evil, under C-c SPC m.
    assert_eq!(describe(&ed, "C-c SPC m x"), Some("undo".into()));
    ed.set_evil(true);
    assert_eq!(describe(&ed, "SPC m x"), Some("undo".into()));
    // The leader's own keys are still there.
    assert_eq!(describe(&ed, "SPC ."), Some("find-file".into()));
    keys(&mut ed, "SPC");
    let which = ed.which_key().expect("which-key after SPC");
    let m = which.entries.iter().find(|e| e.key_text == "m").expect("m");
    assert_eq!(m.description(), "Local leader");
    keys(&mut ed, "m");
    let which = ed.which_key().expect("which-key after SPC m");
    assert!(which.entries.iter().any(|e| e.key_text == "x"));
    keys(&mut ed, "ESC");
    ed.set_setting("evil-localleader-key", Value::Str(",".into()))
        .unwrap();
    assert_eq!(describe(&ed, ", x"), Some("undo".into()));
    assert_eq!(describe(&ed, "SPC m x"), None);
    // Elsewhere SPC m is the leader's again.
    let other = ed.create_buffer("other");
    ed.switch_to_buffer(other).unwrap();
    assert_eq!(
        describe(&ed, ","),
        Some("evil-repeat-find-char-reverse".into())
    );
}

// ----- the keys left to the user -----------------------------------------------------------

/// No layer of a fresh edom, with every package compiled in enabled, binds `C-c` and a
/// letter: Emacs keeps those for its users (decision 0146).
// spec: input/keymaps#R42
#[test]
fn no_default_binds_c_c_and_a_letter() {
    let mut ed = edom_dist::editor();
    edom_example_config::enable_all_packages(&mut ed);
    let ctrl_c = KeyChord::ctrl('c');
    let mut found = Vec::new();
    for layer in ed.layers() {
        let mut keys: Vec<KeySeq> = ed
            .layer_bindings(&layer.name)
            .unwrap()
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        keys.extend(
            ed.layer_keymaps(&layer.name)
                .unwrap()
                .into_iter()
                .map(|(k, _)| k),
        );
        for key in keys {
            let chords = key.chords();
            let letter = chords.get(1).is_some_and(|c| {
                c.mods.is_empty()
                    && matches!(c.key, edom_core::Key::Char(ch) if ch.is_ascii_alphabetic())
            });
            if chords.first() == Some(&ctrl_c) && letter {
                found.push(format!("{key} in {}", layer.name));
            }
        }
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

// spec: input/emacs-editing#R86
#[test]
fn an_edit_from_elsewhere_ends_a_query_replace_before_its_next_answer() {
    let mut ed = emacs("foo bar foo", 0);
    keys(&mut ed, "M-%");
    type_str(&mut ed, "foo");
    keys(&mut ed, "RET");
    type_str(&mut ed, "X");
    keys(&mut ed, "RET");
    assert_eq!(ed.query_replace_match(), Some((0, 3)));
    // A Lisp command's batch puts text before the match: [0, 3) is "zzf" now.
    ed.apply_ops(
        1,
        &[Op::Insert {
            pos: 0,
            text: "zz".into(),
        }],
        TxnSource::Lisp,
        None,
    )
    .unwrap();
    assert_eq!(keys(&mut ed, "y"), ran("query-replace-act"));
    assert_eq!(ed.text(), "zzfoo bar foo", "nothing replaced");
    assert!(!ed.query_replacing());
    assert!(
        ed.message().unwrap().starts_with("Query replace ended"),
        "{:?}",
        ed.message()
    );
}

// spec: input/emacs-editing#R80, input/emacs-editing#R82
#[test]
fn kill_ring_max_and_fill_column_take_1_to_10000() {
    let mut ed = emacs("", 0);
    for (setting, bad) in [
        ("kill-ring-max", 0),
        ("kill-ring-max", 10_001),
        ("fill-column", 10_001),
        ("fill-column", 0),
    ] {
        let before = ed.setting_value(setting);
        let error = ed.set_setting(setting, Value::Int(bad)).unwrap_err();
        assert_eq!(error.kind, "bad-input", "{setting} {bad}");
        assert_eq!(ed.setting_value(setting), before);
    }
    ed.set_setting("kill-ring-max", Value::Int(10_000)).unwrap();
    ed.set_setting("fill-column", Value::Int(10_000)).unwrap();
    // set-fill-column with a larger prefix argument is refused too.
    let outcome = ed.run_command("set-fill-column", Some(1 << 40));
    assert!(matches!(outcome, KeyOutcome::Failed { .. }), "{outcome:?}");
}

// spec: input/emacs-editing#R80
#[test]
fn a_kill_ring_entry_keeps_at_most_64_mib_and_the_ring_256() {
    let mut ed = emacs("", 0);
    // An entry past 64 MiB is cut at a character's edge, and said.
    let big = "é".repeat((64 << 20) / 2 + 10);
    ed.kill_new(big);
    let kept = ed.kill_ring().last().unwrap().len();
    assert!(kept <= 64 << 20 && kept > (64 << 20) - 2, "{kept}");
    assert_eq!(
        ed.message(),
        Some("The kill was too large for the kill ring; it was cut")
    );
    // Five such entries pass 256 MiB in all: the oldest goes.
    for n in 0..4 {
        ed.kill_new(format!("{n}{}", "x".repeat((64 << 20) - 8)));
    }
    let total: usize = ed.kill_ring().iter().map(String::len).sum();
    assert!(total <= 256 << 20, "{total}");
    assert!(ed.kill_ring().last().unwrap().starts_with('3'));
}
