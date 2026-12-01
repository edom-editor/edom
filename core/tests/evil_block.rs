//! Visual block (`C-v`) and the visual-state commands on every kind of selection: case,
//! replace, shift, insert and append, the other corner, paste over (EV-0018).

use edom_core::{Editor, EvilState, KeyChord, KeyOutcome, KeySeq, Op, TxnSource};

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

/// Each character is a key; `<...>` holds a chord (`<ESC>`, `<C-v>`).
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
        out.push(KeyChord::char(c));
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

fn run(text: &str, point: usize, keys: &str) -> Editor {
    let mut ed = evil(text, point);
    feed(&mut ed, keys);
    ed
}

// spec: input/evil#R40, input/evil#R42
#[test]
fn c_v_enters_visual_block_and_says_so() {
    let mut ed = evil("abcd\nefgh\nijkl", 1);
    feed(&mut ed, "<C-v>");
    assert_eq!(ed.evil_state(), Some(EvilState::VisualBlock));
    let seq: KeySeq = "C-v".parse().unwrap();
    assert_eq!(ed.describe_key(&seq).unwrap().command, "evil-visual-block");
    feed(&mut ed, "jl");
    let selection = ed.selection().unwrap();
    let block = selection.block.expect("a block");
    assert_eq!(
        (block.first, block.last, block.left, block.right),
        (0, 1, 1, 3)
    );
    // The parts of each line it covers.
    assert_eq!(selection.on_line(0, 0, 4), Some((1, 3, false)));
    assert_eq!(selection.on_line(1, 5, 4), Some((6, 8, false)));
    assert_eq!(selection.on_line(2, 10, 4), None);
    // C-v again leaves it; v switches to characterwise.
    feed(&mut ed, "v");
    assert_eq!(ed.evil_state(), Some(EvilState::Visual { linewise: false }));
    feed(&mut ed, "<C-v><C-v>");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
}

// spec: input/evil#R40, input/evil#R42
#[test]
fn a_block_is_deleted_yanked_and_pasted_as_a_block() {
    let mut ed = run("abcd\nefgh\nijkl", 1, "<C-v>jld");
    assert_eq!(ed.text(), "ad\neh\nijkl");
    assert_eq!(ed.point(), 1);
    // `p` puts it back as a block after point's column.
    feed(&mut ed, "p");
    assert_eq!(ed.text(), "adbc\nehfg\nijkl");
    // `P` on the last line makes the lines it needs.
    let mut ed = run("abcd\nefgh", 1, "<C-v>jly");
    assert_eq!(ed.text(), "abcd\nefgh");
    assert_eq!(ed.point(), 1);
    feed(&mut ed, "jP");
    assert_eq!(ed.text(), "abcd\nebcfgh\n fg");
    // `x` deletes too, and undo brings the block back in one step.
    let mut ed = run("abcd\nefgh", 0, "<C-v>jx");
    assert_eq!(ed.text(), "bcd\nfgh");
    feed(&mut ed, "u");
    assert_eq!(ed.text(), "abcd\nefgh");
}

// spec: input/evil#R40, input/evil#R42
#[test]
fn a_block_skips_lines_that_do_not_reach_it_and_dollar_runs_to_every_end() {
    let ed = run("abcd\na\nabcd", 2, "<C-v>jjd");
    assert_eq!(ed.text(), "abd\na\nabd");
    let ed = run("abcd\nab\nabcdef", 1, "<C-v>jj$d");
    assert_eq!(ed.text(), "a\na\na");
    // $ shows in the selection: the block's right edge is the end of every line.
    let mut ed = evil("abcd\nab", 1);
    feed(&mut ed, "<C-v>j$");
    assert!(ed.selection().unwrap().block.unwrap().to_line_ends());
}

// spec: input/evil#R44
#[test]
fn block_insert_goes_to_every_line_that_reaches_the_block() {
    let mut ed = run("abcd\na\nabcd", 2, "<C-v>jjIX<ESC>");
    assert_eq!(ed.text(), "abXcd\na\nabXcd");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    // One undo step.
    feed(&mut ed, "u");
    assert_eq!(ed.text(), "abcd\na\nabcd");
    // A line that ends at the column is typed on at its end (evil's
    // `evil-insert-skip-empty-lines` compares the end's column with `>=`).
    let ed = run("abcd\nab\nabcd", 2, "<C-v>jjIX<ESC>");
    assert_eq!(ed.text(), "abXcd\nabX\nabXcd");
    // The keys are typed again on each line, a line break among them (evil's).
    let ed = run("abcd\nabcd", 1, "<C-v>jIx<RET>y<ESC>");
    assert_eq!(ed.text(), "ax\nybcd\nax\nybcd");
}

// spec: input/evil#R44, input/evil#R157, input/evil#R159
#[test]
fn deleting_before_the_column_deletes_on_every_line() {
    // The owner's case: two characters of indentation deleted before the column.
    let mut ed = run("    a\n    b\n    c", 4, "<C-v>jjI<DEL><DEL><ESC>");
    assert_eq!(ed.text(), "  a\n  b\n  c");
    feed(&mut ed, "u");
    assert_eq!(ed.text(), "    a\n    b\n    c", "one undo step");
    // Deleting and then typing.
    let ed = run("    a\n    b", 4, "<C-v>jI<DEL><DEL>-*<ESC>");
    assert_eq!(ed.text(), "  -*a\n  -*b");
    // C-w deletes on each line the word it deletes there.
    let ed = run("x foo|a\ny barbaz|b", 5, "<C-v>jI<C-w><ESC>");
    assert_eq!(ed.text(), "x |a\ny baz|b");
    // A line too short for the column is left alone; a tab is one column.
    let ed = run("\t\ta\n\t\n\t\tb", 2, "<C-v>jjI<DEL><ESC>");
    assert_eq!(ed.text(), "\ta\n\t\n\tb");
}

// spec: input/evil#R44, input/evil#R157, input/evil#R159
#[test]
fn block_insert_with_a_count_and_dollar_append_and_dot() {
    // `2I`: twice on each line.
    let ed = run("ab\nab", 1, "<C-v>j2Ix<ESC>");
    assert_eq!(ed.text(), "axxb\naxxb");
    // `A` after `$`: at each end, deleting before it too.
    let ed = run("ab;\nabcd;\na;", 0, "<C-v>jj$A<DEL>!<ESC>");
    assert_eq!(ed.text(), "ab!\nabcd!\na!");
    // `.` repeats the whole insert, deletion included, from point.
    let mut ed = run("  a\n  b\n  c\n  d", 2, "<C-v>jI<DEL>-<ESC>");
    assert_eq!(ed.text(), " -a\n -b\n  c\n  d");
    feed(&mut ed, "jj0ll.");
    assert_eq!(ed.text(), " -a\n -b\n -c\n -d");
    feed(&mut ed, "u");
    assert_eq!(
        ed.text(),
        " -a\n -b\n  c\n  d",
        "the repeat is one undo step"
    );
}

// spec: input/evil#R44, input/evil#R157, input/evil#R159, input/evil#R160
#[test]
fn linewise_insert_deletes_indentation_on_every_line() {
    let mut ed = run("    a\n  b\n      c", 0, "VjjI<DEL><DEL><ESC>");
    assert_eq!(ed.text(), "  a\nb\n    c");
    feed(&mut ed, "u");
    assert_eq!(ed.text(), "    a\n  b\n      c");
    // A linewise selection whose last line is empty reaches it.
    let ed = run("a\nb\n", 0, "VjjA;<ESC>");
    assert_eq!(ed.text(), "a;\nb;\n;");
}

// spec: input/evil#R158
#[test]
fn an_insert_that_ran_a_lisp_command_copies_what_it_did() {
    use edom_core::{CommandSpec, Effect, Handler, SourceLoc};
    let mut ed = evil("  ab\n  ab\n  ab", 2);
    ed.define_command_with(
        CommandSpec {
            name: "lisp-insert".into(),
            effect: Effect::Reversible,
            doc: String::new(),
            source: SourceLoc {
                file: "lisp/examples/commands.rkt".into(),
                line: 1,
            },
        },
        Handler::Remote,
    );
    ed.bind_key_str("evil-insert", "C-c l", "lisp-insert")
        .unwrap();
    feed(&mut ed, "<C-v>jjI<DEL>x");
    assert!(matches!(feed(&mut ed, "<C-c>l"), KeyOutcome::Remote(_)));
    // What the Lisp command did, as its ops arrive.
    let point = ed.point() as u64;
    let ops = [
        Op::Insert {
            pos: point,
            text: "ZZ".into(),
        },
        Op::SetPoint { pos: point + 2 },
    ];
    ed.apply_ops(1, &ops, TxnSource::Lisp, None).unwrap();
    feed(&mut ed, "<ESC>");
    assert_eq!(ed.text(), " xZZab\n xZZab\n xZZab");
}

// spec: input/evil#R44
#[test]
fn block_append_fills_short_lines_and_after_dollar_appends_at_each_end() {
    let ed = run("abcd\nab\nabcd", 1, "<C-v>ljjAX<ESC>");
    assert_eq!(ed.text(), "abcXd\nab X\nabcXd");
    let ed = run("ab\nabcd\na", 0, "<C-v>jj$A;<ESC>");
    assert_eq!(ed.text(), "ab;\nabcd;\na;");
    // The first line short too.
    let ed = run("a\nabcd", 0, "<C-v>jlllAX<ESC>");
    assert_eq!(ed.text(), "a   X\nabcdX");
}

// spec: input/evil#R44
#[test]
fn change_on_a_block_types_on_every_line() {
    let mut ed = run("abcd\nefgh\nijkl", 1, "<C-v>ljjcZ<ESC>");
    assert_eq!(ed.text(), "aZd\neZh\niZl");
    feed(&mut ed, "u");
    assert_eq!(ed.text(), "abcd\nefgh\nijkl");
    // A line that ends before the block is left alone.
    let ed = run("abcd\nab\nabcd", 2, "<C-v>ljjcZ<ESC>");
    assert_eq!(ed.text(), "abZ\nab\nabZ");
}

// spec: input/evil#R43
#[test]
fn replace_and_case_act_on_the_block() {
    assert_eq!(run("abcd\nefgh", 1, "<C-v>jlrx").text(), "axxd\nexxh");
    assert_eq!(run("abcd\nefgh", 1, "<C-v>jlU").text(), "aBCd\neFGh");
    assert_eq!(run("ABCD\nEFGH", 1, "<C-v>jlu").text(), "AbcD\nEfgH");
    assert_eq!(run("aBcd\neFgh", 1, "<C-v>jl~").text(), "abCd\nefGh");
    // The same on characterwise and linewise selections.
    assert_eq!(run("hello world", 0, "veU").text(), "HELLO world");
    assert_eq!(run("ab\ncd", 0, "Vj~").text(), "AB\nCD");
    assert_eq!(run("ab\ncd", 0, "vjr-").text(), "--\n-d");
}

// spec: input/evil#R41
#[test]
fn o_and_capital_o_go_to_the_other_corners() {
    let mut ed = evil("abcd\nefgh\nijkl", 1);
    feed(&mut ed, "<C-v>jl");
    assert_eq!(ed.point(), 7);
    feed(&mut ed, "O");
    // Same line, other column.
    assert_eq!(ed.point(), 6);
    let block = ed.selection().unwrap().block.unwrap();
    assert_eq!(
        (block.first, block.last, block.left, block.right),
        (0, 1, 1, 3)
    );
    feed(&mut ed, "o");
    assert_eq!(ed.point(), 2);
    let block = ed.selection().unwrap().block.unwrap();
    assert_eq!(
        (block.first, block.last, block.left, block.right),
        (0, 1, 1, 3)
    );
}

// spec: input/evil#R43
#[test]
fn shifting_moves_lines_and_blocks_by_the_shift_width() {
    assert_eq!(run("a\nb\n", 0, "Vj>").text(), "    a\n    b\n");
    assert_eq!(run("        a\n  b", 0, "Vj<lt>").text(), "    a\nb");
    assert_eq!(run("a\nb", 0, "Vj2>").text(), "        a\n        b");
    // A block shifts from its left edge.
    assert_eq!(run("abcd\nefgh", 1, "<C-v>j>").text(), "a    bcd\ne    fgh");
    let mut ed = evil("a\nb", 0);
    ed.evil_ex_execute("set sw=2").unwrap();
    feed(&mut ed, "Vj>");
    assert_eq!(ed.text(), "  a\n  b");
}

// spec: input/evil#R44
#[test]
fn insert_and_append_on_lines_and_characters() {
    assert_eq!(run("  a\n  b", 0, "VjI-<ESC>").text(), "  -a\n  -b");
    assert_eq!(run("a\nbc", 0, "VjA;<ESC>").text(), "a;\nbc;");
    assert_eq!(run("hello world", 6, "veIx<ESC>").text(), "hello xworld");
    assert_eq!(run("hello world", 0, "veAx<ESC>").text(), "hellox world");
}

// spec: input/evil#R32
#[test]
fn visual_paste_replaces_the_selection() {
    let mut ed = run("one two", 0, "yiwwviwp");
    assert_eq!(ed.text(), "one one");
    // The register now holds what was replaced.
    feed(&mut ed, "0P");
    assert_eq!(ed.text(), "twoone one");
    // Lines over lines.
    let ed = run("a\nb\nc", 0, "yyjVp");
    assert_eq!(ed.text(), "a\na\nc");
    let ed = run("a\nb\nc", 0, "yyjjVp");
    assert_eq!(ed.text(), "a\nb\na");
    // A block over a block.
    let ed = run("ab\ncd\nxyz\nxyz", 0, "<C-v>jyjj<C-v>jp");
    assert_eq!(ed.text(), "ab\ncd\nayz\ncyz");
}

// spec: input/evil#R45, input/evil#R47
#[test]
fn the_selection_marks_are_set_when_a_block_is_left() {
    let mut ed = evil("abcd\nefgh", 1);
    feed(&mut ed, "<C-v>jl<ESC>");
    assert_eq!(ed.evil_mark(1, '<'), Some((1, 1)));
    assert_eq!(ed.evil_mark(1, '>'), Some((1, 7)));
}
