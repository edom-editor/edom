//! Ranges that move with edits (overlay-like), through edits from any source and undo.

use edom_core::{Editor, Op, TxnSource, Value};

fn insert(ed: &mut Editor, pos: u64, text: &str) {
    let buffer = ed.current_buffer();
    ed.apply_ops(
        buffer,
        &[Op::Insert {
            pos,
            text: text.to_owned(),
        }],
        TxnSource::Lisp,
        None,
    )
    .unwrap();
}

fn delete(ed: &mut Editor, start: u64, end: u64) {
    let buffer = ed.current_buffer();
    ed.apply_ops(buffer, &[Op::Delete { start, end }], TxnSource::Lisp, None)
        .unwrap();
}

fn spans(ed: &Editor) -> Vec<(usize, usize)> {
    ed.ranges(ed.current_buffer())
        .iter()
        .map(|r| (r.start, r.end))
        .collect()
}

// spec: core/text#R20, core/text#R21, core/text#R22
#[test]
fn ranges_follow_insertions_and_deletions_and_undo() {
    let mut ed = Editor::new();
    let buffer = ed.current_buffer();
    insert(&mut ed, 0, "hello world");
    let word = ed
        .add_range(buffer, 6, 11, "test", Some("error"), Value::Str("w".into()))
        .unwrap();
    ed.add_range(buffer, 0, 5, "other", None, Value::nil())
        .unwrap();
    // Before it and at its start: moved. Inside: grown. At its end: outside.
    insert(&mut ed, 0, ">");
    assert_eq!(spans(&ed), [(7, 12), (1, 6)]);
    insert(&mut ed, 7, "big ");
    assert_eq!(spans(&ed), [(11, 16), (1, 6)]);
    insert(&mut ed, 13, "--");
    assert_eq!(spans(&ed), [(11, 18), (1, 6)]);
    insert(&mut ed, 18, "!");
    assert_eq!(spans(&ed), [(11, 18), (1, 6)]);
    assert_eq!(ed.text(), ">hello big wo--rld!");
    // A deletion across its start cuts it; one covering it leaves it empty where it was.
    delete(&mut ed, 9, 13);
    assert_eq!(spans(&ed), [(9, 14), (1, 6)]);
    assert_eq!(ed.ranges_at(buffer, 9)[0].face.as_deref(), Some("error"));
    delete(&mut ed, 8, 15);
    assert_eq!(spans(&ed)[0], (8, 8));
    assert_eq!(ed.ranges_at(buffer, 8).len(), 1);
    // Undo puts the text back; text put at an empty range is inserted before it.
    assert!(ed.undo());
    assert_eq!(ed.text(), ">hello bi--rld!");
    assert_eq!(spans(&ed)[0], (15, 15));
    ed.clear_ranges(buffer, "other");
    assert_eq!(spans(&ed), [(15, 15)]);
    assert!(ed.remove_range(buffer, word));
    assert!(ed.ranges(buffer).is_empty());
    ed.tree()
        .buffer(buffer)
        .unwrap()
        .check_invariants()
        .unwrap();
}

// ----- hardening (spec/core/text.md R68, R73, R78 to R80) ------------------------------------

// spec: core/text#R73
#[test]
fn a_rolled_back_batch_leaves_every_range_where_it_was() {
    let mut ed = Editor::new();
    let buffer = ed.current_buffer();
    insert(&mut ed, 0, "hello world");
    ed.add_range(buffer, 6, 11, "test", Some("error"), Value::nil())
        .unwrap();
    ed.add_range(buffer, 0, 0, "test", None, Value::nil())
        .unwrap();
    // The deletion moves both ranges; the failing insertion takes the batch back.
    let failed = ed.apply_ops(
        buffer,
        &[
            Op::Delete { start: 0, end: 11 },
            Op::Insert {
                pos: 99,
                text: "x".into(),
            },
        ],
        TxnSource::Lisp,
        None,
    );
    assert!(failed.is_err());
    assert_eq!(ed.buffer(buffer).unwrap().text(), "hello world");
    assert_eq!(spans(&ed), [(6, 11), (0, 0)]);
}

// spec: core/text#R78
#[test]
fn a_range_for_no_buffer_takes_no_id() {
    let mut ed = Editor::new();
    let buffer = ed.current_buffer();
    insert(&mut ed, 0, "abc");
    let first = ed
        .add_range(buffer, 0, 1, "test", None, Value::nil())
        .unwrap();
    assert!(ed
        .add_range(9999, 0, 1, "test", None, Value::nil())
        .is_err());
    let second = ed
        .add_range(buffer, 1, 2, "test", None, Value::nil())
        .unwrap();
    assert_eq!(second, first + 1);
}

fn overlay(ed: &mut Editor, command: &str, args: Vec<Value>) -> edom_core::KeyOutcome {
    ed.run_command_with_args(command, None, args)
}

// spec: core/text#R79
#[test]
fn setting_an_overlays_face_keeps_its_after_string_and_its_place() {
    let mut ed = Editor::new();
    insert(&mut ed, 0, "hello world");
    overlay(
        &mut ed,
        "overlay-make",
        vec![Value::Int(1), Value::Int(0), Value::Int(5)],
    );
    overlay(
        &mut ed,
        "overlay-make",
        vec![Value::Int(2), Value::Int(6), Value::Int(11)],
    );
    overlay(
        &mut ed,
        "overlay-after-string",
        vec![Value::Int(1), Value::Str("!".into())],
    );
    overlay(
        &mut ed,
        "overlay-face",
        vec![Value::Int(1), Value::Str("bold".into())],
    );
    let ranges = ed.ranges(ed.current_buffer());
    assert_eq!(ranges.len(), 2);
    assert_eq!((ranges[0].start, ranges[0].end), (0, 5));
    assert_eq!(ranges[0].face.as_deref(), Some("bold"));
    assert_eq!(ranges[0].after.as_deref(), Some("!"));
    // Moved (made again), it keeps both.
    overlay(
        &mut ed,
        "overlay-make",
        vec![Value::Int(1), Value::Int(1), Value::Int(3)],
    );
    let moved = ed
        .ranges(ed.current_buffer())
        .iter()
        .find(|r| (r.start, r.end) == (1, 3))
        .cloned()
        .unwrap();
    assert_eq!(moved.face.as_deref(), Some("bold"));
    assert_eq!(moved.after.as_deref(), Some("!"));
}

// spec: core/text#R68
#[test]
fn the_runtime_makes_at_most_65536_overlays() {
    let mut ed = Editor::new();
    insert(&mut ed, 0, "abc");
    for id in 0..65_536 {
        let made = overlay(
            &mut ed,
            "overlay-make",
            vec![Value::Int(id), Value::Int(0), Value::Int(1)],
        );
        assert!(
            matches!(made, edom_core::KeyOutcome::Ran { .. }),
            "{id}: {made:?}"
        );
    }
    let refused = overlay(
        &mut ed,
        "overlay-make",
        vec![Value::Int(65_536), Value::Int(0), Value::Int(1)],
    );
    match refused {
        edom_core::KeyOutcome::Failed { error, .. } => {
            assert_eq!(error.kind, "bad-input");
            assert_eq!(error.message, "too many overlays (65536)");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(ed.ranges(ed.current_buffer()).len(), 65_536);
    // Making an existing one again is always allowed.
    let again = overlay(
        &mut ed,
        "overlay-make",
        vec![Value::Int(7), Value::Int(1), Value::Int(2)],
    );
    assert!(
        matches!(again, edom_core::KeyOutcome::Ran { .. }),
        "{again:?}"
    );
}

// spec: core/text#R80
#[test]
fn count_lines_answers_from_the_line_index_as_emacs_counts() {
    let mut ed = Editor::new();
    let buffer = ed.current_buffer();
    insert(&mut ed, 0, "ab\ncd\n\nef\u{2028}g\rh");
    let count = |ed: &mut Editor, start: u64, end: u64| {
        ed.query_mut(buffer, &edom_core::Query::CountLines { start, end })
            .unwrap()
    };
    // Emacs: the line feeds between, plus one for a range not ending after a line feed;
    // U+2028 and a lone CR break no line (R9).
    assert_eq!(count(&mut ed, 0, 0), Value::Int(0));
    assert_eq!(count(&mut ed, 0, 3), Value::Int(1));
    assert_eq!(count(&mut ed, 0, 4), Value::Int(2));
    assert_eq!(count(&mut ed, 4, 0), Value::Int(2));
    assert_eq!(count(&mut ed, 0, 7), Value::Int(3));
    assert_eq!(count(&mut ed, 7, 13), Value::Int(1));
}
