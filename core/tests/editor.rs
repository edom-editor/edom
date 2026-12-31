//! The editor through its public API: buffers, transactions, undo, keymaps, commands.

use std::sync::Arc;

use edom_core::{
    buffer_layer, error_kind, here, BindingTarget, Change, ChangeKind, CommandSpec, Editor, Effect,
    Handler, HandlerKind, Invocation, KeyChord, KeyOutcome, KeySeq, NodeKind, Op, Query, SourceLoc,
    Tree, TxnKind, TxnSource, TxnSummary, UndoTree, Value, WireError, BUFFER_PRECEDENCE,
    DEFAULT_LAYER, GLOBAL_LAYER, NOT_A_CONTAINER, UNIVERSAL_ARGUMENT_LAYER,
};

fn type_str(ed: &mut Editor, text: &str) {
    for c in text.chars() {
        let chord = match c {
            '\n' => "RET".parse().unwrap(),
            c => KeyChord::char(c),
        };
        ed.handle_key(chord);
    }
}

fn keys(ed: &mut Editor, seq: &str) -> KeyOutcome {
    let seq: KeySeq = seq.parse().unwrap();
    let mut last = KeyOutcome::Pending;
    for chord in seq.chords() {
        last = ed.handle_key(*chord);
    }
    last
}

fn seq(text: &str) -> KeySeq {
    text.parse().unwrap()
}

fn insert(pos: u64, text: &str) -> Op {
    Op::Insert {
        pos,
        text: text.into(),
    }
}

fn set_prop(start: u64, end: u64, name: &str, value: Value) -> Op {
    Op::SetProp {
        start,
        end,
        name: name.into(),
        value,
    }
}

fn define(
    ed: &mut Editor,
    name: &str,
    effect: Effect,
    run: impl Fn(&mut Editor, &Invocation) -> Result<(), WireError> + Send + Sync + 'static,
) {
    ed.define_command_with(
        CommandSpec {
            name: name.into(),
            effect,
            doc: format!("Test command {name}."),
            source: here!(),
        },
        Handler::Native(Arc::new(move |ed: &mut Editor, inv: &Invocation| {
            run(ed, inv).map(|()| Value::nil())
        })),
    );
}

fn remote(ed: &mut Editor, name: &str) {
    ed.define_command_with(
        CommandSpec {
            name: name.into(),
            effect: Effect::Reversible,
            doc: String::new(),
            source: SourceLoc {
                file: "lisp/examples/commands.rkt".into(),
                line: 3,
            },
        },
        Handler::Remote,
    );
}

// ----- tree and buffers --------------------------------------------------------------------

// spec: core/tree#R14, core/tree#R16
#[test]
fn buffers_are_text_nodes_of_one_tree() {
    let mut ed = Editor::new();
    assert_eq!(ed.current_buffer(), 1);
    assert_eq!(ed.buffer_name(1), Some("*scratch*"));

    // Node 3 is the first workspace (the first buffer and its document element are 1 and
    // 2). It holds the buffers, each a document element with its text leaf: the first one, created
    // before it, and those `create_buffer` adds.
    let workspace = ed.current_workspace();
    assert_eq!(workspace, 3);
    let notes = ed.create_buffer("notes");
    let group = ed.create_container(Tree::ROOT, "project").unwrap();
    let inner = ed.create_buffer_in(group, "main.rs").unwrap();
    assert_eq!((notes, group, inner), (4, 6, 7));
    assert_eq!(ed.buffers(), [1, 4, 7]);
    assert_eq!(ed.find_buffer("main.rs"), Some(7));
    assert_eq!(
        ed.find_buffer("project"),
        None,
        "a container is not a buffer"
    );
    assert_eq!(ed.buffer_name(group), None);

    let tree = ed.tree();
    assert_eq!(tree.root().children(), [workspace, group]);
    let document = |buffer| ed.buffer_document(buffer).unwrap();
    assert_eq!(
        tree.node(workspace).unwrap().children(),
        [document(1), document(notes)]
    );
    assert_eq!(tree.node(document(notes)).unwrap().children(), [notes]);
    assert!(matches!(
        tree.node(workspace).unwrap().kind(),
        NodeKind::Element(_)
    ));
    assert_eq!(tree.node(inner).unwrap().parent(), Some(document(inner)));
    assert!(matches!(
        tree.node(group).unwrap().kind(),
        NodeKind::Element(_)
    ));
    assert!(matches!(
        tree.node(inner).unwrap().kind(),
        NodeKind::Text(_)
    ));
    assert_eq!(tree.descendants(Tree::ROOT), [0, 3, 2, 1, 5, 4, 6, 8, 7]);

    // A text node takes no children; a container is not a buffer.
    assert_eq!(
        ed.create_buffer_in(notes, "x").unwrap_err().kind,
        NOT_A_CONTAINER
    );
    for id in [0, group, 99] {
        assert_eq!(
            ed.query(id, &Query::Point).unwrap_err().kind,
            error_kind::UNKNOWN_BUFFER
        );
        assert_eq!(
            ed.apply_ops(id, &[], TxnSource::Lisp, None)
                .unwrap_err()
                .kind,
            error_kind::UNKNOWN_BUFFER
        );
        assert_eq!(
            ed.switch_to_buffer(id).unwrap_err().kind,
            error_kind::UNKNOWN_BUFFER
        );
    }
}

// spec: core/transactions#R14
#[test]
fn keys_act_on_the_current_buffer() {
    let mut ed = Editor::new();
    let other = ed.create_buffer("other");
    type_str(&mut ed, "one");
    ed.switch_to_buffer(other).unwrap();
    type_str(&mut ed, "two");
    assert_eq!(ed.text(), "two");
    assert_eq!(ed.buffer(1).unwrap().text(), "one");
    assert_eq!(ed.query(other, &Query::PointMax), Ok(Value::Int(3)));

    // Each buffer has its own undo history over the one log (UT-0003): undo here reverts
    // this buffer's latest change, however recent the other buffer's is.
    ed.switch_to_buffer(1).unwrap();
    assert!(ed.undo());
    assert_eq!(ed.buffer(other).unwrap().text(), "two");
    assert_eq!(ed.text(), "on");
    ed.switch_to_buffer(other).unwrap();
    assert!(ed.undo());
    assert_eq!(ed.text(), "tw");
    assert_eq!(ed.buffer(1).unwrap().text(), "on");
}

// ----- transactions ------------------------------------------------------------------------

// spec: core/transactions#R1, core/transactions#R2, core/transactions#R6
#[test]
fn every_content_change_is_logged_with_its_source() {
    let mut ed = Editor::new();
    type_str(&mut ed, "ab");
    ed.apply_ops(
        1,
        &[insert(2, "c"), Op::Delete { start: 0, end: 1 }],
        TxnSource::Lisp,
        Some(9),
    )
    .unwrap();
    ed.apply_ops(1, &[insert(0, "n")], TxnSource::Native, None)
        .unwrap();
    // Moving point is a batch (it gets a revision) but not a logged content change.
    let rev = ed
        .apply_ops(1, &[Op::SetPoint { pos: 0 }], TxnSource::Lisp, None)
        .unwrap();
    assert_eq!(rev, 5);
    assert_eq!(ed.apply_ops(1, &[], TxnSource::Lisp, None), Ok(6));

    let log = ed.log();
    assert_eq!(log.len(), 4);
    assert_eq!(
        log.iter().map(|t| t.source).collect::<Vec<_>>(),
        [
            TxnSource::User,
            TxnSource::User,
            TxnSource::Lisp,
            TxnSource::Native
        ]
    );
    assert_eq!(log.iter().map(|t| t.rev).collect::<Vec<_>>(), [1, 2, 3, 4]);
    assert_eq!(log.iter().map(|t| t.id).collect::<Vec<_>>(), [0, 1, 2, 3]);
    assert_eq!(log[2].invoke, Some(9));
    assert_eq!(
        log[2].changes,
        [
            Change::Insert {
                pos: 2,
                text: "c".into()
            },
            Change::Delete {
                pos: 0,
                text: "a".into(),
                props: vec![]
            },
        ]
    );
    assert_eq!((log[2].point_before, log[2].point_after), (2, 2));
    assert!(log.iter().all(|t| t.kind == TxnKind::Edit));

    assert!(ed.undo());
    assert!(ed.redo());
    let log = ed.log();
    assert_eq!(log[4].kind, TxnKind::Undo { of: 3 });
    assert_eq!(log[5].kind, TxnKind::Redo { of: 3 });
    assert_eq!((log[4].rev, log[5].rev), (7, 8));
    assert_eq!(ed.buffer(1).unwrap().rev(), 8);
}

// spec: core/transactions#R3
#[test]
fn a_failing_batch_changes_nothing() {
    let mut ed = Editor::new();
    type_str(&mut ed, "hello");
    ed.apply_ops(
        1,
        &[
            set_prop(0, 5, "face", Value::Str("bold".into())),
            Op::SetPoint { pos: 2 },
        ],
        TxnSource::Lisp,
        None,
    )
    .unwrap();
    let rev = ed.buffer(1).unwrap().rev();
    let log_len = ed.log().len();
    let steps = ed.undo_tree().len();

    let bad_last: [Op; 4] = [
        insert(99, "x"),
        Op::Delete { start: 3, end: 2 },
        Op::SetPoint { pos: 6 },
        set_prop(4, 6, "face", Value::Int(1)),
    ];
    for bad in bad_last {
        let ops = [
            insert(0, "zz"),
            Op::Delete { start: 1, end: 4 },
            set_prop(0, 2, "face", Value::nil()),
            Op::SetPoint { pos: 0 },
            bad,
        ];
        let err = ed.apply_ops(1, &ops, TxnSource::Lisp, None).unwrap_err();
        assert_eq!(err.kind, error_kind::OUT_OF_RANGE);
        let buf = ed.buffer(1).unwrap();
        assert_eq!(
            (buf.text().as_str(), buf.point(), buf.rev()),
            ("hello", 2, rev)
        );
        assert_eq!(buf.prop_spans("face").len(), 1);
        assert_eq!(
            (
                buf.prop_spans("face")[0].start,
                buf.prop_spans("face")[0].end
            ),
            (0, 5)
        );
        assert_eq!((ed.log().len(), ed.undo_tree().len()), (log_len, steps));
    }
}

#[test]
fn operations_in_a_batch_see_earlier_ones() {
    let mut ed = Editor::new();
    ed.apply_ops(
        1,
        &[
            insert(0, "word"),
            Op::Delete { start: 0, end: 4 },
            insert(0, "WORD!"),
            set_prop(0, 4, "face", Value::Str("bold".into())),
            Op::SetPoint { pos: 4 },
        ],
        TxnSource::Lisp,
        None,
    )
    .unwrap();
    assert_eq!((ed.text().as_str(), ed.point()), ("WORD!", 4));
    assert_eq!(
        ed.buffer(1).unwrap().prop_at(3, "face"),
        Some(&Value::Str("bold".into()))
    );
    assert_eq!(ed.buffer(1).unwrap().prop_at(4, "face"), None);
    assert_eq!(ed.log().len(), 1, "one batch is one transaction");
    assert!(ed.undo());
    assert_eq!(ed.text(), "");
}

// spec: core/text#R19
#[test]
fn undo_restores_text_properties() {
    let mut ed = Editor::new();
    ed.apply_ops(1, &[insert(0, "hello world")], TxnSource::Lisp, None)
        .unwrap();
    let bold = Value::Str("bold".into());
    ed.apply_ops(
        1,
        &[set_prop(0, 5, "face", bold.clone())],
        TxnSource::Lisp,
        None,
    )
    .unwrap();
    ed.apply_ops(
        1,
        &[set_prop(6, 11, "face", bold.clone())],
        TxnSource::Lisp,
        None,
    )
    .unwrap();
    let spans = |ed: &Editor| -> Vec<(usize, usize)> {
        ed.buffer(1)
            .unwrap()
            .prop_spans("face")
            .iter()
            .map(|s| (s.start, s.end))
            .collect()
    };
    assert_eq!(spans(&ed), [(0, 5), (6, 11)]);

    // Deleting the gap merges the spans; undo splits them again.
    ed.apply_ops(1, &[Op::Delete { start: 3, end: 8 }], TxnSource::Lisp, None)
        .unwrap();
    assert_eq!(spans(&ed), [(0, 6)]);
    assert!(ed.undo());
    assert_eq!(spans(&ed), [(0, 5), (6, 11)]);
    assert!(ed.redo());
    assert_eq!(spans(&ed), [(0, 6)]);
    assert!(ed.undo());

    // Undoing a property change restores what it overwrote.
    ed.apply_ops(
        1,
        &[set_prop(2, 9, "face", Value::nil())],
        TxnSource::Lisp,
        None,
    )
    .unwrap();
    assert_eq!(spans(&ed), [(0, 2), (9, 11)]);
    assert!(ed.undo());
    assert_eq!(spans(&ed), [(0, 5), (6, 11)]);
    assert!(ed.undo() && ed.undo() && ed.undo());
    assert_eq!(ed.buffer(1).unwrap().prop_names().count(), 0);
    assert_eq!(ed.text(), "");
}

// spec: core/transactions#R11
#[test]
fn change_summaries_can_be_drained() {
    let mut ed = Editor::new();
    type_str(&mut ed, "a");
    assert!(ed.drain_changes().is_empty(), "tracking is off by default");

    ed.set_change_tracking(true);
    type_str(&mut ed, "b");
    ed.apply_ops(
        1,
        &[
            insert(0, "x"),
            Op::Delete { start: 1, end: 2 },
            Op::SetPoint { pos: 0 },
        ],
        TxnSource::Lisp,
        Some(4),
    )
    .unwrap();
    ed.apply_ops(1, &[Op::SetPoint { pos: 1 }], TxnSource::Lisp, None)
        .unwrap();
    keys(&mut ed, "C-f");
    assert!(ed.undo());
    let summary = |rev, source, kind, changes| TxnSummary {
        buffer: 1,
        rev,
        source,
        kind,
        changes,
        tree: Vec::new(),
    };
    assert_eq!(
        ed.drain_changes(),
        [
            summary(2, TxnSource::User, ChangeKind::Edit, 1),
            summary(3, TxnSource::Lisp, ChangeKind::Edit, 2),
            summary(6, TxnSource::Native, ChangeKind::Undo, 2),
        ]
    );
    assert!(ed.drain_changes().is_empty());
    assert_eq!(ed.buffer(1).unwrap().rev(), 6);

    ed.set_change_tracking(false);
    type_str(&mut ed, "c");
    assert!(ed.drain_changes().is_empty());
}

// ----- undo --------------------------------------------------------------------------------

// spec: core/transactions#R13, core/transactions#R16, core/transactions#R17, core/transactions#R18
// spec: core/transactions#R19
#[test]
fn undoing_then_editing_keeps_the_undone_branch() {
    let mut ed = Editor::new();
    type_str(&mut ed, "ab");
    keys(&mut ed, "C-/");
    type_str(&mut ed, "c");
    assert_eq!(ed.text(), "ac");
    assert!(!ed.redo(), "the new edit is the tip of its branch");

    assert!(ed.undo());
    assert_eq!(ed.text(), "a");
    let branches = ed.redo_branches().to_vec();
    assert_eq!(branches.len(), 2);
    assert_eq!(
        ed.undo_tree().redo_target(ed.undo_tree().current()),
        Some(branches[1])
    );

    // Redo follows the branch just left unless another is selected.
    assert!(ed.select_redo_branch(branches[0]));
    assert!(ed.redo());
    assert_eq!(ed.text(), "ab");
    assert!(ed.undo());
    assert!(ed.select_redo_branch(branches[1]));
    assert!(ed.redo());
    assert_eq!(ed.text(), "ac");
    assert!(
        !ed.select_redo_branch(branches[0]),
        "not a branch from here"
    );

    // Any step can be reached directly.
    assert!(ed.undo_goto(branches[0]));
    assert_eq!((ed.text().as_str(), ed.point()), ("ab", 2));
    assert!(ed.undo_goto(UndoTree::ROOT));
    assert_eq!(ed.text(), "");
    assert!(ed.undo_goto(branches[1]));
    assert_eq!(ed.text(), "ac");
    assert!(!ed.undo_goto(99));

    let tree = ed.undo_tree();
    assert_eq!(tree.len(), 4);
    assert_eq!(tree.path_from_root(branches[1]), [0, 1, branches[1]]);
    assert_eq!(tree.transactions(branches[0]).len(), 1);
}

#[test]
fn the_branch_command_cycles_redo_targets() {
    let mut ed = Editor::new();
    assert!(matches!(
        ed.run_command("undo-switch-branch", None),
        KeyOutcome::Ran { .. }
    ));
    assert_eq!(ed.message(), Some("No further redo information"));
    type_str(&mut ed, "a");
    keys(&mut ed, "C-/");
    type_str(&mut ed, "b");
    keys(&mut ed, "C-/");
    ed.run_command("undo-switch-branch", None);
    assert_eq!(ed.message(), Some("Redo branch 1 of 2"));
    keys(&mut ed, "C-?");
    assert_eq!(ed.text(), "a");
}

// spec: core/transactions#R15
#[test]
fn one_native_command_is_one_undo_step_in_each_buffer() {
    let mut ed = Editor::new();
    let other = ed.create_buffer("other");
    type_str(&mut ed, "x");
    define(&mut ed, "both", Effect::Reversible, move |ed, inv| {
        ed.apply_ops(inv.buffer, &[insert(0, "A")], TxnSource::Native, None)?;
        ed.apply_ops(other, &[insert(0, "B")], TxnSource::Native, None)?;
        ed.apply_ops(inv.buffer, &[insert(0, "C")], TxnSource::Native, None)?;
        Ok(())
    });
    ed.bind_key_str(GLOBAL_LAYER, "<f5>", "both").unwrap();
    assert!(matches!(keys(&mut ed, "<f5>"), KeyOutcome::Ran { .. }));
    assert_eq!(
        (
            ed.text().as_str(),
            ed.buffer(other).unwrap().text().as_str()
        ),
        ("CAx", "B")
    );
    assert_eq!(ed.log().len(), 4, "each batch is its own transaction");

    // The command is one step in each buffer's history, undone separately (UT-0003).
    keys(&mut ed, "C-/");
    assert_eq!(
        (
            ed.text().as_str(),
            ed.buffer(other).unwrap().text().as_str()
        ),
        ("x", "B")
    );
    assert_eq!(ed.point(), 1);
    keys(&mut ed, "C-?");
    assert_eq!(
        (
            ed.text().as_str(),
            ed.buffer(other).unwrap().text().as_str()
        ),
        ("CAx", "B")
    );
    let here = ed.current_buffer();
    ed.switch_to_buffer(other).unwrap();
    keys(&mut ed, "C-/");
    assert_eq!(
        (ed.buffer(here).unwrap().text().as_str(), ed.text().as_str()),
        ("CAx", "")
    );
    assert!(!ed.undo(), "the other buffer has no further history");
}

// spec: core/transactions#R12
#[test]
fn a_command_running_another_is_still_one_step() {
    let mut ed = Editor::new();
    define(&mut ed, "twice", Effect::Reversible, |ed, inv| {
        ed.apply_ops(inv.buffer, &[insert(0, "<")], TxnSource::Native, None)?;
        ed.run_command("newline", Some(2));
        ed.apply_ops(inv.buffer, &[insert(0, ">")], TxnSource::Native, None)?;
        Ok(())
    });
    ed.run_command("twice", None);
    assert_eq!(ed.text(), "><\n\n");
    assert!(ed.undo());
    assert_eq!(ed.text(), "");
    assert!(!ed.undo());
}

// spec: core/transactions#R12
#[test]
fn a_failed_native_command_keeps_the_batches_it_applied() {
    let mut ed = Editor::new();
    define(&mut ed, "half", Effect::Reversible, |ed, inv| {
        ed.apply_ops(inv.buffer, &[insert(0, "kept")], TxnSource::Native, None)?;
        ed.apply_ops(inv.buffer, &[insert(99, "lost")], TxnSource::Native, None)?;
        Ok(())
    });
    match ed.run_command("half", None) {
        KeyOutcome::Failed { command, error } => {
            assert_eq!(command, "half");
            assert_eq!(error.kind, error_kind::OUT_OF_RANGE);
        }
        other => panic!("unexpected {other:?}"),
    }
    assert!(ed.message().unwrap().contains("out-of-range"));
    assert_eq!(ed.text(), "kept");
    assert!(ed.undo());
    assert_eq!(ed.text(), "");
}

// spec: core/transactions#R12, core/transactions#R16, core/transactions#R17
#[test]
fn undo_reverts_user_native_and_lisp_edits_in_order() {
    let mut ed = Editor::new();
    type_str(&mut ed, "word");
    // A Lisp command sends two batches under one invoke id.
    ed.apply_ops(
        1,
        &[Op::Delete { start: 0, end: 4 }],
        TxnSource::Lisp,
        Some(1),
    )
    .unwrap();
    ed.apply_ops(1, &[insert(0, "WORD")], TxnSource::Lisp, Some(1))
        .unwrap();
    keys(&mut ed, "RET");
    ed.apply_ops(1, &[insert(5, "dash")], TxnSource::Lisp, Some(2))
        .unwrap();
    assert_eq!(ed.text(), "WORD\ndash");

    for expected in ["WORD\n", "WORD", "word", "wor"] {
        keys(&mut ed, "C-/");
        assert_eq!(ed.text(), expected);
    }
    for expected in ["word", "WORD", "WORD\n", "WORD\ndash"] {
        keys(&mut ed, "C-?");
        assert_eq!(ed.text(), expected);
    }
    assert_eq!(
        keys(&mut ed, "C-?"),
        KeyOutcome::Ran {
            command: "redo".into()
        }
    );
    assert_eq!(ed.message(), Some("No further redo information"));
}

// spec: core/transactions#R20
#[test]
fn typed_characters_amalgamate_only_when_asked() {
    let mut ed = Editor::new();
    assert!(!ed.amalgamate_inserts());
    type_str(&mut ed, "abc");
    assert!(ed.undo());
    assert_eq!(ed.text(), "ab", "by default each character is a step");

    let mut ed = Editor::new();
    ed.set_amalgamate_inserts(true);
    type_str(&mut ed, "hello world");
    keys(&mut ed, "DEL");
    type_str(&mut ed, "ds");
    keys(&mut ed, "C-b");
    type_str(&mut ed, "!");
    assert_eq!(ed.text(), "hello world!s");
    for expected in ["hello worlds", "hello worl", "hello world", ""] {
        assert!(ed.undo());
        assert_eq!(ed.text(), expected);
    }
    assert!(!ed.undo());

    // A run is cut after 20 characters.
    type_str(&mut ed, &"x".repeat(45));
    for expected in [40, 20, 0] {
        assert!(ed.undo());
        assert_eq!(ed.text().len(), expected);
    }

    // An edit from elsewhere in the middle of a run splits it.
    type_str(&mut ed, "ab");
    ed.apply_ops(1, &[insert(0, "L")], TxnSource::Lisp, Some(3))
        .unwrap();
    type_str(&mut ed, "cd");
    assert_eq!(ed.text(), "Labcd");
    for expected in ["Lab", "ab", ""] {
        assert!(ed.undo());
        assert_eq!(ed.text(), expected);
    }
}

// ----- keymaps -----------------------------------------------------------------------------

// spec: input/keymaps#R13, input/keymaps#R33, input/keymaps#R50, input/keymaps#R51
// spec: input/keymaps#R53
#[test]
fn a_buffer_layer_shadows_global_in_that_buffer_only() {
    let mut ed = Editor::new();
    let other = ed.create_buffer("other");
    define(&mut ed, "special", Effect::Pure, |ed, _| {
        ed.set_message("special ran");
        Ok(())
    });
    ed.bind_key_str(&buffer_layer(other), "C-f", "special")
        .unwrap();
    ed.bind_key_str(&buffer_layer(other), "a", "special")
        .unwrap();

    type_str(&mut ed, "a");
    assert_eq!(
        keys(&mut ed, "C-f"),
        KeyOutcome::Ran {
            command: "forward-char".into()
        }
    );
    let here = ed.describe_key(&seq("C-f")).unwrap();
    assert_eq!(
        (here.layer.as_str(), here.command.as_str()),
        (GLOBAL_LAYER, "forward-char")
    );
    assert_eq!(ed.key_bindings(&seq("C-f")).len(), 1);

    ed.switch_to_buffer(other).unwrap();
    assert_eq!(
        keys(&mut ed, "C-f"),
        KeyOutcome::Ran {
            command: "special".into()
        }
    );
    assert_eq!(
        keys(&mut ed, "a"),
        KeyOutcome::Ran {
            command: "special".into()
        }
    );
    assert_eq!(ed.text(), "", "a bound printable key does not self-insert");

    let there = ed.describe_key(&seq("C-f")).unwrap();
    assert_eq!(there.layer, buffer_layer(other));
    assert_eq!(there.command, "special");
    let spec = there.spec.unwrap();
    assert_eq!(spec.effect, Effect::Pure);
    assert_eq!(spec.doc, "Test command special.");
    assert!(spec.source.file.ends_with("editor.rs") && spec.source.line > 0);

    // What the winning binding hides, highest layer first.
    let bindings = ed.key_bindings(&seq("C-f"));
    assert_eq!(
        bindings
            .iter()
            .map(|b| (b.layer.as_str(), b.precedence, &b.target))
            .collect::<Vec<_>>(),
        [
            (
                buffer_layer(other).as_str(),
                BUFFER_PRECEDENCE,
                &BindingTarget::Command("special".into())
            ),
            (
                GLOBAL_LAYER,
                0,
                &BindingTarget::Command("forward-char".into())
            ),
        ]
    );
    let bindings = ed.key_bindings(&seq("a"));
    assert_eq!(bindings.len(), 2);
    assert_eq!(bindings[1].layer, DEFAULT_LAYER);
    assert_eq!(
        bindings[1].target,
        BindingTarget::Command("self-insert-command".into())
    );

    // describe-key from the keyboard reports the same, including the shadowed binding.
    keys(&mut ed, "C-h k C-f");
    let message = ed.help_text().unwrap();
    for part in [
        "C-f runs the command special",
        "effect: pure",
        "bound in buffer:4",
        "Test command special.",
        "Shadows forward-char in global-map.",
    ] {
        assert!(message.contains(part), "{message:?} lacks {part:?}");
    }

    // The other buffer's view is available without switching.
    let d = ed.describe_key_in(1, &seq("C-f")).unwrap();
    assert_eq!(d.command, "forward-char");
    assert_eq!(ed.key_bindings_in(1, &seq("C-f")).len(), 1);
}

// spec: input/keymaps#R11, input/keymaps#R12, input/keymaps#R14, input/keymaps#R53
#[test]
fn layers_are_created_at_runtime_with_explicit_precedence() {
    let mut ed = Editor::new();
    for (name, _) in [("low", ()), ("high", ())] {
        define(&mut ed, name, Effect::Pure, |_, _| Ok(()));
    }
    ed.define_layer("mode", 50);
    ed.define_layer("override", 500);
    assert!(ed.has_layer("mode") && !ed.has_layer("nope"));
    ed.bind_key_str("mode", "C-f", "low").unwrap();
    ed.bind_key_str("override", "C-f", "high").unwrap();

    // A new layer is inactive until enabled.
    assert_eq!(
        ed.describe_key(&seq("C-f")).unwrap().command,
        "forward-char"
    );
    ed.set_layer_enabled("mode", true).unwrap();
    assert_eq!(ed.describe_key(&seq("C-f")).unwrap().command, "low");
    ed.set_layer_enabled_in("override", 1, true).unwrap();
    assert!(ed.layer_is_active("override", 1));
    assert_eq!(ed.describe_key(&seq("C-f")).unwrap().layer, "override");
    assert_eq!(
        ed.key_bindings(&seq("C-f"))
            .iter()
            .map(|b| b.layer.as_str())
            .collect::<Vec<_>>(),
        ["override", "mode", GLOBAL_LAYER]
    );

    // Precedence is the number, not creation order: the buffer layer (100) sits between.
    ed.bind_key_str(&buffer_layer(1), "C-f", "undo").unwrap();
    assert_eq!(
        ed.key_bindings(&seq("C-f"))
            .iter()
            .map(|b| b.layer.as_str())
            .collect::<Vec<_>>(),
        ["override", "buffer:1", "mode", GLOBAL_LAYER]
    );
    ed.define_layer("mode", 200);
    assert_eq!(ed.key_bindings(&seq("C-f"))[1].layer, "mode");

    ed.set_layer_enabled_in("override", 1, false).unwrap();
    ed.set_layer_enabled("mode", false).unwrap();
    assert_eq!(ed.describe_key(&seq("C-f")).unwrap().command, "undo");
    assert!(ed.unbind_key(&buffer_layer(1), &seq("C-f")).unwrap());
    assert_eq!(
        ed.describe_key(&seq("C-f")).unwrap().command,
        "forward-char"
    );

    // The minibuffer's layers are covered in tests/minibuffer.rs, the layers that nodes
    // bring (`page`, `role:link`) in tests/focus.rs, those of web pages in tests/web.rs, PDF buffers' in tests/pdf.rs,
    // those of terminals in tests/terminal.rs, dired's in packages/dired/tests/dired.rs,
    // the undo tree's in tests/undo_tree.rs, the version control layers in tests/vc.rs, the editor
    // server's in tests/edit_server.rs, the bookmark list's in tests/bookmarks.rs, the
    // visual-line-mode layers in tests/visual_line.rs.
    let names: Vec<_> = ed
        .layers()
        .into_iter()
        .map(|l| l.name)
        .filter(|name| {
            !name.starts_with("minibuffer")
                && !name.starts_with("page")
                && !name.starts_with("pdf")
                && !name.starts_with("web")
                && !name.contains(':')
                && !name.starts_with("terminal")
                && !name.starts_with("dired")
                // Remote directory buffers' layers (spec/platform/remote-files.md#R83).
                && !name.starts_with("remote-dired")
                && !name.starts_with("undo-tree")
                && !name.starts_with("export")
                && !name.starts_with("help-mode")
                && !name.starts_with("special-mode-map")
                && !name.starts_with("settings-list")
                && !name.starts_with("vc")
                && !name.starts_with("jj")
                && !name.starts_with("magit")
                && !name.starts_with("git-rebase")
                && !name.starts_with("lsp")
                && !name.starts_with("helia")
                && !name.starts_with("agda")
                && name != "input-method"
                // Completion at point's keys: lsp's completion tests.
                && name != "completion"
                && !name.starts_with("edit-client")
                && !name.starts_with("bookmarks")
                && !name.starts_with("history")
                && !name.starts_with("visual-line")
                && !name.starts_with("evil-")
                && name != "y-or-n-p-map"
                // A keyboard macro's edit buffer: tests/kmacro.rs.
                && !name.starts_with("edmacro")
                // query-replace's answers: tests/emacs_keys.rs.
                && name != "query-replace-map"
                // Location lists' keys: tests/integration/tests/lisp_builds.rs.
                && !name.starts_with("compilation-mode-map")
                || name.starts_with("buffer:")
        })
        .collect();
    assert_eq!(
        names,
        [
            UNIVERSAL_ARGUMENT_LAYER,
            "override",
            "mode",
            "buffer:1",
            GLOBAL_LAYER
        ]
    );
    for err in [
        ed.set_layer_enabled("nope", true).unwrap_err(),
        ed.set_layer_enabled_in("nope", 1, true).unwrap_err(),
        ed.bind_key_str("nope", "a", "x").unwrap_err(),
        ed.unbind_key("nope", &seq("a")).unwrap_err(),
    ] {
        assert_eq!(err.kind, error_kind::UNKNOWN_LAYER);
    }
    assert_eq!(
        ed.set_layer_enabled_in("mode", 42, true).unwrap_err().kind,
        error_kind::UNKNOWN_BUFFER
    );
}

// spec: input/keymaps#R32, input/keymaps#R34
#[test]
fn prefix_keys_work_across_layers() {
    let mut ed = Editor::new();
    remote(&mut ed, "upcase-word");
    remote(&mut ed, "mode-thing");
    ed.bind_key_str(GLOBAL_LAYER, "C-c u", "upcase-word")
        .unwrap();
    ed.define_layer("mode", 50);
    ed.set_layer_enabled("mode", true).unwrap();
    ed.bind_key_str("mode", "C-c m", "mode-thing").unwrap();

    assert_eq!(ed.describe_key(&seq("C-c")), None, "a prefix runs nothing");
    assert_eq!(
        ed.key_bindings(&seq("C-c"))
            .iter()
            .map(|b| &b.target)
            .collect::<Vec<_>>(),
        [&BindingTarget::Prefix, &BindingTarget::Prefix]
    );
    assert_eq!(keys(&mut ed, "C-c"), KeyOutcome::Pending);
    assert_eq!(ed.pending_keys(), [KeyChord::ctrl('c')]);
    assert!(matches!(keys(&mut ed, "u"), KeyOutcome::Remote(inv) if inv.command == "upcase-word"));
    assert!(ed.pending_keys().is_empty());
    assert!(
        matches!(keys(&mut ed, "C-c m"), KeyOutcome::Remote(inv) if inv.command == "mode-thing")
    );

    // An unbound continuation reports the whole sequence and types nothing.
    match keys(&mut ed, "C-c z") {
        KeyOutcome::Unbound(k) => assert_eq!(k.to_string(), "C-c z"),
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(ed.message(), Some("C-c z is undefined"));
    assert_eq!(ed.text(), "");

    // A command in a higher layer shadows the whole prefix below it.
    ed.bind_key_str(&buffer_layer(1), "C-c", "undo").unwrap();
    assert_eq!(
        keys(&mut ed, "C-c"),
        KeyOutcome::Ran {
            command: "undo".into()
        }
    );
    keys(&mut ed, "C-h k C-c");
    assert!(ed
        .help_text()
        .unwrap()
        .contains("Shadows a prefix in mode."));

    // describe-key reads a whole sequence before reporting.
    ed.unbind_key(&buffer_layer(1), &seq("C-c")).unwrap();
    assert_eq!(keys(&mut ed, "C-h k C-c"), KeyOutcome::Pending);
    assert_eq!(
        keys(&mut ed, "u"),
        KeyOutcome::Ran {
            command: "describe-key".into()
        }
    );
    let message = ed.help_text().unwrap();
    assert!(
        message.contains("C-c u runs the command upcase-word")
            && message.contains("lisp/examples/commands.rkt:3"),
        "{message}"
    );
    keys(&mut ed, "C-h k <f9>");
    assert_eq!(ed.message(), Some("<f9> is undefined"));
}

// spec: input/commands#R1, input/commands#R3, input/keymaps#R21
#[test]
fn bindings_resolve_at_lookup_time() {
    let mut ed = Editor::new();
    ed.bind_key_str(GLOBAL_LAYER, "<f6>", "later").unwrap();
    let d = ed.describe_key(&seq("<f6>")).unwrap();
    assert_eq!((d.command.as_str(), d.spec.as_ref()), ("later", None));
    assert!(d.to_string().contains("not defined"));
    match keys(&mut ed, "<f6>") {
        KeyOutcome::Failed { error, .. } => assert_eq!(error.kind, error_kind::UNKNOWN_COMMAND),
        other => panic!("unexpected {other:?}"),
    }
    remote(&mut ed, "later");
    assert!(matches!(keys(&mut ed, "<f6>"), KeyOutcome::Remote(_)));
    // Redefining replaces the handler behind the same binding.
    define(&mut ed, "later", Effect::Local, |ed, _| {
        ed.set_message("native now");
        Ok(())
    });
    assert_eq!(
        keys(&mut ed, "<f6>"),
        KeyOutcome::Ran {
            command: "later".into()
        }
    );
    assert_eq!(ed.message(), Some("native now"));
    assert_eq!(
        ed.where_is("later"),
        [(GLOBAL_LAYER.to_owned(), seq("<f6>"))]
    );
}

/// `C-c` and a letter are left to the user, as Emacs leaves them (decision 0146); the only
/// other key under `C-c` that is on everywhere is the leader's, `C-c SPC` (decision 0142).
/// A mode layer may bind `C-c` and a control character, as an Emacs major mode's map does:
/// edom-agda's test of the same name checks agda2-mode's keys (decision 0182).
// spec: input/keymaps#R42
#[test]
fn keys_reserved_for_lisp_commands_are_free() {
    let mut ed = edom_dist::editor();
    for name in ed.packages().into_iter().map(|p| p.name) {
        ed.package_enable(&name).unwrap();
    }
    let letters = || {
        ('a'..='z')
            .chain('A'..='Z')
            .map(|c| format!("C-c {c}"))
            .collect::<Vec<_>>()
    };
    for key in letters() {
        assert!(ed.key_bindings(&seq(&key)).is_empty(), "{key} is bound");
    }
    let ctrl_c = seq("C-c").chords()[0];
    let space = seq("SPC").chords()[0];
    let under_c = |keys: &[KeyChord]| keys.first() == Some(&ctrl_c);
    for layer in ed.layers() {
        if layer.everywhere {
            assert!(
                !ed.layer_bindings(&layer.name)
                    .unwrap()
                    .iter()
                    .any(|(key, _)| under_c(key.chords())),
                "{} binds C-c everywhere",
                layer.name
            );
            assert!(
                ed.layer_keymaps(&layer.name)
                    .unwrap()
                    .iter()
                    .all(|(key, _)| !under_c(key.chords()) || key.chords() == [ctrl_c, space]),
                "{} binds a keymap under C-c everywhere",
                layer.name
            );
        }
    }
}

// ----- commands ----------------------------------------------------------------------------

#[test]
fn commands_are_listed_with_honest_effect_classes() {
    let mut ed = Editor::new();
    remote(&mut ed, "upcase-word");
    let specs = ed.commands();
    let names: Vec<_> = specs.iter().map(|s| s.name.as_str()).collect();
    let mut sorted = names.clone();
    sorted.sort_unstable();
    assert_eq!(names, sorted);

    let effect = |name: &str| ed.command(name).unwrap().effect;
    for name in [
        "self-insert-command",
        "newline",
        "delete-backward-char",
        "delete-char",
        "kill-line",
        "yank",
        "undo",
        "redo",
    ] {
        assert_eq!(effect(name), Effect::Reversible, "{name}");
    }
    for name in [
        "forward-char",
        "backward-char",
        "next-line",
        "previous-line",
        "move-beginning-of-line",
        "move-end-of-line",
        "beginning-of-buffer",
        "end-of-buffer",
        "keyboard-quit",
        "universal-argument",
        "digit-argument",
        "negative-argument",
        "undo-switch-branch",
    ] {
        assert_eq!(effect(name), Effect::Local, "{name}");
    }
    assert_eq!(effect("describe-key"), Effect::Pure);
    for spec in &specs {
        if spec.name != "upcase-word" {
            assert!(!spec.doc.is_empty(), "{} has no docstring", spec.name);
            let file = &spec.source.file;
            assert!(
                [
                    "editor.rs",
                    "auto_save.rs",
                    "session.rs",
                    "edit_server.rs",
                    "remote_control.rs",
                    "progress.rs",
                    "package/use_package.rs",
                    "remote/mod.rs",
                    "remote/dir.rs",
                    "indent.rs",
                    "list_rows.rs",
                    "major_mode.rs",
                    "settings.rs",
                    "lisp_text.rs",
                    "lisp_library.rs",
                    "timers.rs",
                    "eval.rs",
                    "help.rs",
                    "lisp_read.rs",
                    "init_file.rs",
                    "minibuffer.rs",
                    "savehist.rs",
                    "blink.rs",
                    "files.rs",
                    "auto_revert.rs",
                    "this_file.rs",
                    "workspace.rs",
                    "frame.rs",
                    "search.rs",
                    "browse.rs",
                    "window/commands.rs",
                    "web.rs",
                    "web/bar.rs",
                    "web/ask.rs",
                    "web/extensions.rs",
                    "web/field_edit.rs",
                    "web/download.rs",
                    "bookmarks/mod.rs",
                    "bookmarks/import.rs",
                    "bookmarks/export.rs",
                    "bookmarks/edit.rs",
                    "bookmarks/sync/mod.rs",
                    "history/mod.rs",
                    "web_profile.rs",
                    "trust.rs",
                    "library_approval.rs",
                    "package/mod.rs",
                    "grants.rs",
                    "undo_history.rs",
                    "mode_line.rs",
                    "misc_commands.rs",
                    "clipboard.rs",
                    "faces.rs",
                    "unicode.rs",
                    "command_keys.rs",
                    "caffeinate.rs",
                    "locations.rs",
                    "completion.rs",
                    "share.rs",
                    "which_key.rs",
                    "blocker/mod.rs",
                    "pickers/mod.rs",
                    "pickers/embark.rs",
                    "terminal.rs",
                    "pdf/mod.rs",
                    "pdf/sync.rs",
                    "undo_viz.rs",
                    "vc/mod.rs",
                    "vc/jj.rs",
                    "vc/git.rs",
                    "vc/jj_more.rs",
                    "vc/magit.rs",
                    "vc/blame.rs",
                    "vc/rebase.rs",
                    "vc/menus.rs",
                    "vc/process_log.rs",
                    "vc/src/lib.rs",
                    "vc/src/process_log.rs",
                    "majutsu/src/jj.rs",
                    "majutsu/src/jj_more.rs",
                    "majutsu/src/menus.rs",
                    "magit/src/git.rs",
                    "magit/src/magit.rs",
                    "magit/src/blame.rs",
                    "magit/src/rebase.rs",
                    "magit/src/menus.rs",
                    "transient.rs",
                    "lsp/mod.rs",
                    "key_repeat.rs",
                    "kmacro.rs",
                    "messages.rs",
                    "theme.rs",
                    "font.rs",
                    "theme/mod.rs",
                    "agda/mod.rs",
                    "input_method/mod.rs",
                    "fill.rs",
                    "wrap.rs",
                    "line_numbers.rs",
                    // Emacs's editing keys, the mark, replacing (decisions 0140-0144).
                    "simple.rs",
                    "region.rs",
                    "replace.rs",
                ]
                .iter()
                .any(|name| file.ends_with(name))
                    // Evil is defined from the start (decision 0143).
                    || file.contains("/evil/"),
                "{file}"
            );
        }
    }
    assert_eq!(ed.command_kind("undo"), Some(HandlerKind::Native));
    assert_eq!(ed.command_kind("upcase-word"), Some(HandlerKind::Remote));
    assert_eq!(ed.command_kind("nope"), None);
}

#[test]
fn local_and_pure_default_commands_leave_no_log_entries() {
    let mut ed = Editor::new();
    type_str(&mut ed, "ab\ncd");
    let logged = ed.log().len();
    for key in [
        "C-b", "C-f", "C-p", "C-n", "C-a", "C-e", "M-<", "M->", "C-g", "C-u", "C-g", "C-h k a",
    ] {
        keys(&mut ed, key);
    }
    assert_eq!(ed.log().len(), logged);
    assert_eq!(ed.text(), "ab\ncd");
}

#[test]
fn run_command_runs_by_name() {
    let mut ed = Editor::new();
    assert_eq!(
        ed.run_command("newline", Some(2)),
        KeyOutcome::Ran {
            command: "newline".into()
        }
    );
    assert_eq!(ed.text(), "\n\n");
    match ed.run_command("nope", None) {
        KeyOutcome::Failed { command, error } => {
            assert_eq!(
                (command.as_str(), error.kind.as_str()),
                ("nope", error_kind::UNKNOWN_COMMAND)
            );
        }
        other => panic!("unexpected {other:?}"),
    }
    // self-insert needs the key that ran it.
    assert!(matches!(
        ed.run_command("self-insert-command", None),
        KeyOutcome::Failed { error, .. } if error.kind == error_kind::BAD_KEY
    ));
    remote(&mut ed, "upcase-word");
    ed.set_point(1, 1).unwrap();
    match ed.run_command("upcase-word", Some(3)) {
        KeyOutcome::Remote(inv) => {
            assert_eq!((inv.buffer, inv.point, inv.prefix_arg), (1, 1, Some(3)));
            assert!(inv.args.is_empty());
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn line_commands_move_and_kill() {
    let mut ed = Editor::new();
    type_str(&mut ed, "first line\nab\nthird line");
    ed.set_point(1, 7).unwrap();
    keys(&mut ed, "C-n");
    assert_eq!(ed.point(), 13, "clamped to the end of the short line");
    keys(&mut ed, "C-n");
    assert_eq!(ed.point(), 21, "the goal column survives the short line");
    keys(&mut ed, "C-n");
    assert_eq!(ed.point(), 21, "no line below");
    keys(&mut ed, "C-p C-p");
    assert_eq!(ed.point(), 7);
    keys(&mut ed, "C-f C-n");
    assert_eq!(ed.point(), 13, "another command resets the goal column");
    keys(&mut ed, "C-p");
    assert_eq!(ed.point(), 8);

    keys(&mut ed, "C-e");
    assert_eq!(ed.point(), 10);
    keys(&mut ed, "C-a");
    assert_eq!(ed.point(), 0);
    keys(&mut ed, "M->");
    assert_eq!(ed.point(), 24);
    keys(&mut ed, "<home>");
    assert_eq!(ed.point(), 14);
    keys(&mut ed, "M-<");
    assert_eq!(ed.point(), 0);

    // Consecutive kills append; each is its own undo step.
    keys(&mut ed, "C-k C-k");
    assert_eq!(ed.text(), "ab\nthird line");
    assert_eq!(ed.kill_ring(), ["first line\n"]);
    keys(&mut ed, "C-d");
    keys(&mut ed, "C-k");
    assert_eq!(ed.kill_ring(), ["first line\n", "b"]);
    assert_eq!(ed.text(), "\nthird line");
    keys(&mut ed, "M-> C-y");
    assert_eq!(ed.text(), "\nthird lineb");
    keys(&mut ed, "C-k");
    assert_eq!(ed.message(), Some("End of buffer"));
    keys(&mut ed, "C-/ C-/ C-/ C-/ C-/");
    assert_eq!(ed.text(), "first line\nab\nthird line");

    let mut ed = Editor::new();
    keys(&mut ed, "C-y");
    assert_eq!(ed.message(), Some("Kill ring is empty"));
    keys(&mut ed, "DEL C-d C-b C-p");
    assert_eq!((ed.text().as_str(), ed.point()), ("", 0));
}

// ----- prefix argument ---------------------------------------------------------------------

// spec: input/commands#R20, input/commands#R21, input/commands#R22, input/commands#R23
#[test]
fn the_prefix_argument_reaches_the_next_command() {
    let mut ed = Editor::new();
    assert_eq!(ed.prefix_arg(), None);
    assert_eq!(
        keys(&mut ed, "C-u"),
        KeyOutcome::Ran {
            command: "universal-argument".into()
        }
    );
    assert_eq!(ed.prefix_arg(), Some(4));
    assert_eq!(ed.message(), Some("Prefix argument: 4"));
    keys(&mut ed, "a");
    assert_eq!(ed.text(), "aaaa");
    assert_eq!(ed.prefix_arg(), None, "used up");
    keys(&mut ed, "a");
    assert_eq!(ed.text(), "aaaaa");
    assert!(ed.undo() && ed.undo());
    assert_eq!(ed.text(), "", "a repeated insert is one step");

    keys(&mut ed, "C-u C-u");
    assert_eq!(ed.prefix_arg(), Some(16));
    keys(&mut ed, "x");
    assert_eq!(ed.text().len(), 16);

    // Digits after C-u are the number, not text.
    keys(&mut ed, "C-u 1 2");
    assert_eq!(ed.prefix_arg(), Some(12));
    assert!(ed.layer_is_active(UNIVERSAL_ARGUMENT_LAYER, 1));
    let d = ed.describe_key(&seq("5")).unwrap();
    assert_eq!(
        (d.layer.as_str(), d.command.as_str()),
        (UNIVERSAL_ARGUMENT_LAYER, "digit-argument")
    );
    assert_eq!(ed.key_bindings(&seq("5"))[1].layer, DEFAULT_LAYER);
    keys(&mut ed, "DEL");
    assert_eq!(ed.text().len(), 4);
    assert!(!ed.layer_is_active(UNIVERSAL_ARGUMENT_LAYER, 1));
    assert_eq!(
        ed.describe_key(&seq("5")).unwrap().command,
        "self-insert-command"
    );

    // C-u after digits ends the argument so a digit can be the command.
    keys(&mut ed, "M-< C-u 3 C-u 7");
    assert_eq!(ed.text(), "777xxxx");

    // M-digit starts an argument directly; - negates.
    keys(&mut ed, "M-2 C-f");
    assert_eq!(ed.point(), 5);
    keys(&mut ed, "C-u - 2 C-f");
    assert_eq!(ed.point(), 3);
    keys(&mut ed, "M-- C-f");
    assert_eq!(ed.point(), 2);
    keys(&mut ed, "C-u -");
    assert_eq!(ed.prefix_arg(), Some(-1));
    keys(&mut ed, "C-b");
    assert_eq!(ed.point(), 3);
    keys(&mut ed, "C-u 9 9 C-f");
    assert_eq!(ed.point(), 7, "movement clamps");
    keys(&mut ed, "C-u - 3 a");
    assert_eq!(ed.text(), "777xxxx", "a negative count inserts nothing");
}

// spec: input/commands#R20, input/commands#R21, input/commands#R22, input/commands#R23
// spec: input/commands#R24, input/commands#R50
#[test]
fn the_prefix_argument_is_handed_to_lisp_and_cancelled_by_quit() {
    let mut ed = Editor::new();
    remote(&mut ed, "upcase-word");
    ed.bind_key_str(GLOBAL_LAYER, "C-c u", "upcase-word")
        .unwrap();
    type_str(&mut ed, "ab");
    match keys(&mut ed, "C-u 3 C-c u") {
        KeyOutcome::Remote(inv) => {
            assert_eq!((inv.prefix_arg, inv.point, inv.buffer), (Some(3), 2, 1));
        }
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(ed.prefix_arg(), None);
    assert!(matches!(keys(&mut ed, "C-c u"), KeyOutcome::Remote(inv) if inv.prefix_arg.is_none()));

    keys(&mut ed, "C-u 5 C-g");
    assert_eq!((ed.prefix_arg(), ed.message()), (None, Some("Quit")));
    keys(&mut ed, "5");
    assert_eq!(ed.text(), "ab5");

    // An unbound key also drops the argument.
    keys(&mut ed, "C-u <f9>");
    assert_eq!(ed.prefix_arg(), None);
    keys(&mut ed, "z");
    assert_eq!(ed.text(), "ab5z");

    // Native commands see it in their invocation.
    define(&mut ed, "show", Effect::Pure, |ed, inv| {
        ed.set_message(format!(
            "{:?} {:?}",
            inv.prefix_arg,
            inv.last_key.map(|k| k.to_string())
        ));
        Ok(())
    });
    ed.bind_key_str(GLOBAL_LAYER, "<f7>", "show").unwrap();
    keys(&mut ed, "C-u C-u C-u <f7>");
    assert_eq!(ed.message(), Some(r#"Some(64) Some("<f7>")"#));
    keys(&mut ed, "<f7>");
    assert_eq!(ed.message(), Some(r#"None Some("<f7>")"#));
}

// ----- queries -----------------------------------------------------------------------------

#[test]
fn queries_follow_the_protocol() {
    let mut ed = Editor::new();
    ed.apply_ops(1, &[insert(0, "héllo\n")], TxnSource::Lisp, None)
        .unwrap();
    let q = |ed: &mut Editor, query| ed.query(1, &query);
    assert_eq!(
        q(&mut ed, Query::BufferSubstring { start: 0, end: 5 }),
        Ok(Value::Str("héllo".into()))
    );
    assert_eq!(
        q(&mut ed, Query::BufferSubstring { start: 6, end: 6 }),
        Ok(Value::Str(String::new()))
    );
    assert_eq!(q(&mut ed, Query::Point), Ok(Value::Int(6)));
    assert_eq!(q(&mut ed, Query::PointMax), Ok(Value::Int(6)));
    assert_eq!(
        q(&mut ed, Query::CharAfter { pos: 1 }),
        Ok(Value::Int(0xe9))
    );
    assert_eq!(q(&mut ed, Query::CharAfter { pos: 6 }), Ok(Value::nil()));
    for bad in [
        Query::BufferSubstring { start: 0, end: 7 },
        Query::BufferSubstring { start: 4, end: 3 },
        Query::CharAfter { pos: 7 },
        Query::CharAfter { pos: u64::MAX },
    ] {
        assert_eq!(q(&mut ed, bad).unwrap_err().kind, error_kind::OUT_OF_RANGE);
    }
}

// ----- cost --------------------------------------------------------------------------------

/// Prints the cost of a typed character in a large buffer. Run with
/// `cargo test -p edom-core --release --test all -- --ignored --nocapture editor::`.
#[test]
#[ignore = "timing, not a correctness check"]
fn self_insert_cost_in_a_large_buffer() {
    let mut ed = Editor::new();
    let line = "the quick brown fox jumps over the lazy dog\n";
    let big = line.repeat(10 * 1024 * 1024 / line.len());
    ed.apply_ops(1, &[insert(0, &big)], TxnSource::Native, None)
        .unwrap();
    ed.set_point(1, big.len() / 2).unwrap();
    let n = 100_000;
    let start = std::time::Instant::now();
    for i in 0..n {
        ed.handle_key(KeyChord::char(if i % 60 == 59 { 'x' } else { 'y' }));
    }
    let per_key = start.elapsed() / n;
    println!(
        "self-insert in a {} MiB buffer: {per_key:?} per key",
        big.len() >> 20
    );
    assert_eq!(ed.buffer(1).unwrap().len_chars(), big.len() + n as usize);
}

#[test]
fn the_editor_can_move_between_threads() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Editor>();
}

// ----- the command builder (decision 0059) -------------------------------------------------

// spec: input/commands#R2
#[test]
fn a_command_is_defined_with_the_builder_keys_and_all() {
    use edom_core::Command;
    let mut ed = Editor::new();
    ed.define_command(
        Command::new(
            "shout",
            Effect::Reversible,
            "Insert an exclamation mark.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-c !")])
        .keys(&[(GLOBAL_LAYER, "C-c 1")])
        .run(|ed, inv| {
            let pos = ed.point() as u64;
            ed.apply_ops(inv.buffer, &[insert(pos, "!")], TxnSource::User, None)?;
            Ok(())
        }),
    );
    let spec = ed.command("shout").expect("defined");
    assert_eq!(spec.effect, Effect::Reversible);
    assert_eq!(spec.doc, "Insert an exclamation mark.");
    assert_eq!(spec.source.file, "core/tests/editor.rs");
    assert_eq!(ed.command_kind("shout"), Some(HandlerKind::Native));
    keys(&mut ed, "C-c !");
    keys(&mut ed, "C-c 1");
    assert_eq!(ed.text(), "!!");
    let keys: Vec<KeySeq> = ed.where_is("shout").into_iter().map(|(_, k)| k).collect();
    assert_eq!(keys, vec![seq("C-c !"), seq("C-c 1")]);
    // Defined again, it is replaced.
    ed.define_command(Command::new("shout", Effect::Pure, "Nothing.", here!()).run(|_, _| Ok(())));
    assert_eq!(ed.command("shout").unwrap().effect, Effect::Pure);
}

/// A native command declared `pure` or `local` that logs a text edit is recorded as a
/// violation of its class; one declared `reversible` is not, and nor is a `local` command
/// for the edits of a `reversible` command it runs.
// spec: input/commands#R15, input/commands#R73
#[test]
fn a_native_commands_edits_are_held_to_its_declared_class() {
    use edom_core::Command;
    let mut ed = Editor::new();
    for (name, effect) in [
        ("bang-pure", Effect::Pure),
        ("bang-local", Effect::Local),
        ("bang", Effect::Reversible),
    ] {
        ed.define_command(
            Command::new(name, effect, "Insert !.", here!()).run(|ed, inv| {
                let pos = ed.point() as u64;
                ed.apply_ops(inv.buffer, &[insert(pos, "!")], TxnSource::User, None)?;
                Ok(())
            }),
        );
    }
    ed.define_command(
        Command::new("bang-through", Effect::Local, "Run bang.", here!()).run(|ed, _| {
            ed.run_command("bang", None);
            Ok(())
        }),
    );
    ed.run_command("bang", None);
    ed.run_command("bang-through", None);
    assert!(
        ed.effect_violations().is_empty(),
        "{:?}",
        ed.effect_violations()
    );
    ed.run_command("bang-pure", None);
    ed.run_command("bang-local", None);
    let buffer = ed.current_buffer();
    assert_eq!(
        ed.effect_violations(),
        [
            format!("bang-pure is declared pure and edited buffer {buffer}"),
            format!("bang-local is declared local and edited buffer {buffer}"),
        ]
    );
    // The edits stay: the check finds a wrong declaration, it does not undo it.
    assert_eq!(ed.text(), "!!!!");
}

/// An outermost command clears the message first; a command it runs does not, so what the
/// first said before running it stays.
// spec: input/commands#R32
#[test]
fn a_command_run_by_another_keeps_the_message() {
    use edom_core::Command;
    let mut ed = Editor::new();
    ed.define_command(Command::new("quiet", Effect::Pure, "Nothing.", here!()).run(|_, _| Ok(())));
    ed.define_command(
        Command::new("say-then-quiet", Effect::Pure, "Say, run quiet.", here!()).run(|ed, _| {
            ed.set_message("said");
            ed.run_command("quiet", None);
            Ok(())
        }),
    );
    ed.run_command("say-then-quiet", None);
    assert_eq!(ed.message(), Some("said"));
    ed.run_command("quiet", None);
    assert_eq!(ed.message(), None, "an outermost command clears it");
}

#[test]
#[should_panic(expected = "command idle has no .run(..)")]
fn a_command_without_run_is_a_mistake() {
    let mut ed = Editor::new();
    ed.define_command(edom_core::Command::new(
        "idle",
        Effect::Pure,
        "Nothing.",
        here!(),
    ));
}

/// The test's own monotonic clock: a fixed start and milliseconds added by the test.
static QUESTION_CLOCK_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
fn question_clock() -> std::time::Instant {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let start = *START.get_or_init(std::time::Instant::now);
    start
        + std::time::Duration::from_millis(
            QUESTION_CLOCK_MS.load(std::sync::atomic::Ordering::SeqCst),
        )
}

static OTHER_CLOCK_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
fn other_clock() -> std::time::Instant {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let start = *START.get_or_init(std::time::Instant::now);
    start
        + std::time::Duration::from_millis(OTHER_CLOCK_MS.load(std::sync::atomic::Ordering::SeqCst))
}

/// A prompt the owner's key did not open (a timer's, a hook's) ignores the keys typed as it
/// appears, and opening any prompt drops the keys of a sequence typed before it.
// spec: input/minibuffer#R76, input/minibuffer#R77, input/keymaps#R84
#[test]
fn a_prompt_the_owner_did_not_open_ignores_keys_typed_as_it_appears() {
    use edom_core::{AfterPrompt, Prompt};
    let mut ed = Editor::new();
    ed.set_monotonic_clock(other_clock);
    ed.set_question_delay(edom_core::QUESTION_DELAY);
    // Half a key sequence typed for the buffer.
    keys(&mut ed, "C-x");
    assert!(!ed.pending_keys().is_empty());
    // Opened outside any key of the owner's, as by a timer.
    ed.prompt(Prompt::call("Delete it? ", |ed, answer| {
        ed.set_message(format!("answered {answer}"));
        Ok(AfterPrompt::Done)
    }))
    .unwrap();
    assert!(ed.pending_keys().is_empty(), "the sequence is dropped");
    let input = |ed: &Editor| ed.buffer(ed.minibuffer().unwrap().buffer()).unwrap().text();
    type_str(&mut ed, "y\n");
    assert!(
        ed.minibuffer().is_some(),
        "keys typed as it appeared do not answer it"
    );
    assert_eq!(input(&ed), "");
    OTHER_CLOCK_MS.fetch_add(600, std::sync::atomic::Ordering::SeqCst);
    type_str(&mut ed, "y\n");
    assert!(ed.minibuffer().is_none());
    assert_eq!(ed.message(), Some("answered y"));
    // One the owner's key opens takes the next key at once.
    keys(&mut ed, "M-x");
    assert!(ed.minibuffer().is_some());
    type_str(&mut ed, "x");
    assert_eq!(input(&ed), "x");
}

static SEEN_CLOCK_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
fn seen_clock() -> std::time::Instant {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let start = *START.get_or_init(std::time::Instant::now);
    start
        + std::time::Duration::from_millis(SEEN_CLOCK_MS.load(std::sync::atomic::Ordering::SeqCst))
}

/// A question that opened while edom was in the background is first seen when the owner
/// comes back: the delay counts from then, so the keys he types on coming back do not
/// answer it.
// spec: input/keymaps#R102, security/grants-trust#R49
#[test]
fn the_typed_ahead_delay_counts_from_when_the_question_is_first_seen() {
    use edom_core::{AfterPrompt, Prompt};
    let mut ed = Editor::new();
    ed.set_monotonic_clock(seen_clock);
    ed.set_question_delay(edom_core::QUESTION_DELAY);
    ed.prompt(Prompt::call("Grant it? ", |ed, answer| {
        ed.set_message(format!("answered {answer}"));
        Ok(AfterPrompt::Done)
    }))
    .unwrap();
    // A minute in another application.
    SEEN_CLOCK_MS.fetch_add(60_000, std::sync::atomic::Ordering::SeqCst);
    // edom's window gets the keyboard again: the question is seen from now.
    ed.question_became_visible();
    type_str(&mut ed, "y\n");
    assert!(
        ed.minibuffer().is_some(),
        "the keys typed on coming back are ignored"
    );
    SEEN_CLOCK_MS.fetch_add(600, std::sync::atomic::Ordering::SeqCst);
    type_str(&mut ed, "y\n");
    assert!(ed.minibuffer().is_none());
    assert_eq!(ed.message(), Some("answered y"));
}

/// SEC-0086: keys typed as a question only the owner answers appears (here, trust in a
/// directory) do not answer it; once the delay has passed on the editor's clock, they do.
// spec: input/keymaps#R31, platform/remote-control#R30, security/grants-trust#R27
#[test]
fn keys_typed_as_a_security_question_appears_do_not_answer_it() {
    let mut ed = Editor::new();
    ed.set_monotonic_clock(question_clock);
    ed.set_question_delay(edom_core::QUESTION_DELAY);
    let dir = std::path::Path::new("/edom-question-delay-test/project");
    assert!(!ed.trusted_or_ask(dir, "a test would run its code"));
    // Asked between commands.
    keys(&mut ed, "C-g");
    let asked = ed.minibuffer().expect("the question is asked");
    assert!(asked.owner_only());
    assert!(asked.prompt().contains("not trusted"), "{}", asked.prompt());
    // Typed at once: ignored, the question stays, nothing is trusted.
    type_str(&mut ed, "yes\n");
    assert!(ed.minibuffer().is_some());
    let input = |ed: &Editor| ed.buffer(ed.minibuffer().unwrap().buffer()).unwrap().text();
    assert_eq!(input(&ed), "");
    assert!(!ed.is_trusted(dir));
    // Still within the delay.
    QUESTION_CLOCK_MS.fetch_add(400, std::sync::atomic::Ordering::SeqCst);
    type_str(&mut ed, "y");
    assert_eq!(input(&ed), "");
    // Past it, counted from the last key typed ahead (spec/web/browser-security.md#R92):
    // the owner's answer is taken.
    QUESTION_CLOCK_MS.fetch_add(600, std::sync::atomic::Ordering::SeqCst);
    type_str(&mut ed, "session\n");
    assert!(ed.minibuffer().is_none(), "{:?}", ed.message());
    assert!(ed.is_trusted(dir));
}

static STEADY_CLOCK_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
fn steady_clock() -> std::time::Instant {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    *START.get_or_init(std::time::Instant::now)
        + std::time::Duration::from_millis(
            STEADY_CLOCK_MS.load(std::sync::atomic::Ordering::SeqCst),
        )
}

/// A question's delay starts again at each key typed ahead of it: an owner who never
/// pauses never answers it with keys meant for what was there before, so that a page that
/// sees his typing cannot time a question just before an expected `y RET`
/// (spec/web/browser-security.md#R92).
// spec: web/browser-security#R92
#[test]
fn a_question_waits_for_the_owner_to_stop_typing() {
    let mut ed = Editor::new();
    ed.set_monotonic_clock(steady_clock);
    ed.set_question_delay(edom_core::QUESTION_DELAY);
    let dir = std::path::Path::new("/edom-steady-typing-test/project");
    assert!(!ed.trusted_or_ask(dir, "a test would run its code"));
    keys(&mut ed, "C-g");
    assert!(ed.minibuffer().is_some());
    // Typing on, a key every 300 ms, past the delay from the question's opening.
    for c in ["s", "e", "s", "s"] {
        STEADY_CLOCK_MS.fetch_add(300, std::sync::atomic::Ordering::SeqCst);
        type_str(&mut ed, c);
    }
    let input = |ed: &Editor| ed.buffer(ed.minibuffer().unwrap().buffer()).unwrap().text();
    assert_eq!(
        input(&ed),
        "",
        "keys typed on without a pause answered the question"
    );
    // A pause of the delay, then the answer.
    STEADY_CLOCK_MS.fetch_add(600, std::sync::atomic::Ordering::SeqCst);
    type_str(&mut ed, "session\n");
    assert!(ed.is_trusted(dir));
}

// ----- undo steps that no longer fit (spec/core/transactions.md R50) -----------------------

/// "abc" typed, then the text replaced outside the log: undo would remove "c" at 2 from a
/// buffer one character long.
fn text_changed_outside_the_log() -> Editor {
    let mut ed = Editor::new();
    type_str(&mut ed, "abc");
    ed.buffer_raw_mut(1).unwrap().replace_all("x");
    ed.note_buffer_text(1);
    ed
}

// spec: core/transactions#R50
#[test]
fn an_undo_that_no_longer_fits_is_refused_whole() {
    let mut ed = text_changed_outside_the_log();
    let current = ed.undo_tree().current();
    let point = ed.buffer(1).unwrap().point();
    assert!(!ed.undo());
    assert!(ed.undo_refused());
    assert_eq!(ed.buffer(1).unwrap().text(), "x");
    assert_eq!(ed.buffer(1).unwrap().point(), point);
    assert_eq!(ed.undo_tree().current(), current);
    assert_eq!(
        ed.message(),
        Some("Changes to be undone are not in the buffer")
    );
    // The command says so too, not "No further undo information".
    keys(&mut ed, "C-/");
    assert_eq!(
        ed.message(),
        Some("Changes to be undone are not in the buffer")
    );
    assert_eq!(ed.buffer(1).unwrap().text(), "x");
}

// spec: core/transactions#R50
#[test]
fn a_redo_or_a_goto_that_no_longer_fits_is_refused_whole() {
    let mut ed = Editor::new();
    type_str(&mut ed, "abc");
    let tip = ed.undo_tree().current();
    assert!(ed.undo());
    assert!(ed.undo());
    assert_eq!(ed.buffer(1).unwrap().text(), "a");
    // Redo would insert "b" at 1 into an empty buffer.
    ed.buffer_raw_mut(1).unwrap().replace_all("");
    ed.note_buffer_text(1);
    let current = ed.undo_tree().current();
    assert!(!ed.redo());
    assert!(ed.undo_refused());
    assert_eq!(ed.buffer(1).unwrap().text(), "");
    assert_eq!(ed.undo_tree().current(), current);
    assert!(!ed.undo_goto(tip));
    assert_eq!(ed.undo_tree().current(), current);
    assert_eq!(ed.buffer(1).unwrap().text(), "");
    // Text that is still there but not the step's is refused too: undoing "a" from "z".
    ed.buffer_raw_mut(1).unwrap().replace_all("z");
    assert!(!ed.undo());
    assert_eq!(ed.buffer(1).unwrap().text(), "z");
}

// spec: core/transactions#R50
#[test]
fn steps_that_still_fit_are_undone_after_an_outside_change() {
    let mut ed = Editor::new();
    type_str(&mut ed, "ab");
    // Text added after the step's changes leaves them where they were.
    ed.buffer_raw_mut(1).unwrap().splice_raw(2, 2, "!");
    assert!(ed.undo());
    assert!(!ed.undo_refused());
    assert_eq!(ed.buffer(1).unwrap().text(), "a!");
}

// ----- text made from a count (spec/core/text.md R66, spec/input/commands.md R78) ----------

// spec: core/text#R66, input/commands#R78
#[test]
fn a_count_too_large_to_insert_is_refused_before_anything_is_made() {
    let mut ed = Editor::new();
    type_str(&mut ed, "ab");
    let rev = ed.buffer(1).unwrap().rev();
    // 10 GB of `a`s.
    match keys(&mut ed, "C-u 9 9 9 9 9 9 9 9 9 9 a") {
        KeyOutcome::Failed { error, .. } => {
            assert_eq!(error.kind, "bad-input");
            assert_eq!(
                error.message,
                "9999999999 characters are too many to insert"
            );
        }
        other => panic!("{other:?}"),
    }
    for (command, count) in [
        ("newline", i64::MAX),
        ("just-one-space", 1 << 40),
        ("open-line", 1 << 27),
    ] {
        let outcome = ed.run_command(command, Some(count));
        assert!(
            matches!(&outcome, KeyOutcome::Failed { error, .. } if error.kind == "bad-input"),
            "{command}: {outcome:?}"
        );
    }
    assert_eq!(ed.buffer(1).unwrap().text(), "ab");
    assert_eq!(ed.buffer(1).unwrap().rev(), rev);
    // A count of none or less inserts nothing and is no error.
    assert!(matches!(
        ed.run_command("newline", Some(-3)),
        KeyOutcome::Ran { .. }
    ));
    assert_eq!(ed.buffer(1).unwrap().text(), "ab");
    // At the bound, the text is made: 64 MiB of one-byte characters.
    assert!(matches!(
        ed.run_command("open-line", Some(1 << 26)),
        KeyOutcome::Ran { .. }
    ));
    assert_eq!(ed.buffer(1).unwrap().len_chars(), 2 + (1 << 26));
}

// ----- pending keys and what happens under them (spec/input/keymaps.md R83, R84) ---------

// spec: input/keymaps#R83
#[test]
fn keys_pending_end_when_something_else_changes_the_buffer() {
    let mut ed = Editor::new();
    let other = ed.create_buffer("other");
    assert_eq!(keys(&mut ed, "C-x"), KeyOutcome::Pending);
    // A timer, a click or a remote open makes another buffer current.
    ed.switch_to_buffer(other).unwrap();
    assert!(ed.pending_keys().is_empty());
    // The next chord is its own: `b` types into the other buffer, not `C-x b`.
    keys(&mut ed, "b");
    assert_eq!(ed.buffer(other).unwrap().text(), "b");
    assert!(ed.minibuffer().is_none());
}

// spec: input/keymaps#R84
#[test]
fn a_prompt_opening_ends_the_keys_pending() {
    let mut ed = Editor::new();
    assert_eq!(keys(&mut ed, "C-x"), KeyOutcome::Pending);
    let action = edom_core::PromptAction::Command("forward-char".to_owned());
    ed.prompt(edom_core::Prompt::new("Name: ", action)).unwrap();
    assert!(ed.pending_keys().is_empty());
    // `C-f` is the prompt's (forward in its input), not `C-x C-f`.
    type_str(&mut ed, "ab");
    assert_eq!(
        ed.buffer(ed.minibuffer().unwrap().buffer()).unwrap().text(),
        "ab"
    );
    // describe-key's reading ends too.
    keys(&mut ed, "C-g");
    keys(&mut ed, "C-h k");
    ed.prompt(edom_core::Prompt::new(
        "Again: ",
        edom_core::PromptAction::Command("forward-char".to_owned()),
    ))
    .unwrap();
    type_str(&mut ed, "c");
    assert_eq!(
        ed.buffer(ed.minibuffer().unwrap().buffer()).unwrap().text(),
        "c"
    );
}

/// What the echo area says is cleaned and cut: a name from outside cannot reorder the
/// line, and a 16 MiB message does not stand whole.
// spec: engine/rendering#R85, engine/rendering#R86
#[test]
fn messages_are_cleaned_and_cut() {
    let mut ed = Editor::new();
    ed.set_message("Wrote invoice\u{202E}fdp.exe\r\u{1b}[2J\nline two\tend");
    assert_eq!(
        ed.message(),
        Some("Wrote invoicefdp.exe  [2J\nline two\tend")
    );
    ed.set_message("\u{e9}".repeat(1 << 20));
    let said = ed.message().unwrap();
    assert!(said.len() <= edom_core::MESSAGE_LIMIT + 3, "{}", said.len());
    assert!(said.ends_with('\u{2026}'));
}
