//! Tree edits (insert, remove and move a node, set an attribute) are transactions in the one
//! log and are undone and redone like text edits.

use edom_core::{
    Authority, Change, Editor, KeyChord, NodeId, Role, Tree, TreeChange, TxnKind, CANNOT_REMOVE,
    NOT_AN_ELEMENT, NOT_A_CONTAINER, UNKNOWN_NODE,
};

/// An editor with an empty `article` element in the current workspace.
fn editor_with_article() -> (Editor, NodeId) {
    let mut ed = Editor::new();
    let workspace = ed.current_workspace();
    let article = ed
        .insert_element(workspace, usize::MAX, "article", &[("id", "a")])
        .unwrap();
    (ed, article)
}

// spec: core/tree#R12, core/tree#R35
#[test]
fn inserting_an_element_is_a_transaction_that_undo_and_redo_replay_with_the_same_id() {
    let (mut ed, article) = editor_with_article();
    let workspace = ed.current_workspace();
    let logged = ed.log().len();

    let p = ed
        .insert_element(article, 0, "p", &[("class", "lead")])
        .unwrap();
    let words = ed.insert_text_node(p, 0, "hello").unwrap();
    assert_eq!(ed.log().len(), logged + 2);
    assert_eq!(
        ed.log()[logged].changes,
        [Change::InsertNode {
            node: p,
            parent: article,
            index: 0
        }]
    );
    assert!(ed.log()[logged].changes[0].is_tree_change());
    assert_eq!(ed.tree().node(article).unwrap().children(), [p]);
    assert_eq!(ed.tree().element(p).unwrap().attr("class"), Some("lead"));
    assert_eq!(ed.tree().text_content(article), "hello");
    assert_eq!(ed.tree().node(p).unwrap().authority(), Authority::Owned);
    // Inline text is a text leaf but not a buffer.
    assert!(ed.buffer(words).is_some());
    assert!(!ed.buffers().contains(&words));
    assert_eq!(ed.buffer_workspace(p), Some(workspace));

    // Undo takes the nodes out, newest first; redo puts the same nodes back.
    assert!(ed.undo());
    assert!(ed.tree().node(words).is_none());
    assert!(ed.tree().node(p).is_some());
    assert!(ed.undo());
    assert!(ed.tree().node(p).is_none());
    assert_eq!(
        ed.tree().node(article).unwrap().children(),
        [] as [NodeId; 0]
    );
    assert!(matches!(
        ed.log().last().unwrap().kind,
        TxnKind::Undo { of } if of == logged
    ));
    assert!(ed.redo());
    assert!(ed.redo());
    assert_eq!(ed.tree().node(article).unwrap().children(), [p]);
    assert_eq!(ed.tree().node(p).unwrap().children(), [words]);
    assert_eq!(ed.tree().text_content(article), "hello");
    assert_eq!(ed.tree().element(p).unwrap().attr("class"), Some("lead"));
}

// spec: core/tree#R21, core/tree#R27, core/tree#R35
#[test]
fn removing_a_subtree_is_undone_in_place() {
    let (mut ed, article) = editor_with_article();
    let first = ed.insert_element(article, 0, "p", &[]).unwrap();
    let middle = ed.insert_element(article, 1, "div", &[]).unwrap();
    let last = ed.insert_element(article, 2, "p", &[]).unwrap();
    let inner = ed.insert_element(middle, 0, "span", &[]).unwrap();
    let words = ed.insert_text_node(inner, 0, "text").unwrap();
    let nodes = ed.tree().len();

    ed.remove_subtree(middle).unwrap();
    assert_eq!(ed.tree().len(), nodes - 3);
    assert_eq!(ed.tree().node(article).unwrap().children(), [first, last]);
    for gone in [middle, inner, words] {
        assert!(ed.tree().node(gone).is_none());
    }
    assert_eq!(ed.remove_subtree(middle).unwrap_err().kind, UNKNOWN_NODE);

    assert!(ed.undo());
    assert_eq!(ed.tree().len(), nodes);
    assert_eq!(
        ed.tree().node(article).unwrap().children(),
        [first, middle, last]
    );
    assert_eq!(ed.tree().node(words).unwrap().parent(), Some(inner));
    assert_eq!(ed.tree().text_content(middle), "text");
    assert!(ed.redo());
    assert_eq!(ed.tree().node(article).unwrap().children(), [first, last]);
}

// spec: core/tree#R10, core/tree#R35, core/tree#R38
#[test]
fn moving_a_node_and_setting_attributes_are_undoable() {
    let (mut ed, article) = editor_with_article();
    let a = ed.insert_element(article, 0, "p", &[]).unwrap();
    let b = ed.insert_element(article, 1, "p", &[]).unwrap();
    let c = ed.insert_element(article, 2, "div", &[]).unwrap();

    ed.move_node(a, c, 0).unwrap();
    assert_eq!(ed.tree().node(article).unwrap().children(), [b, c]);
    assert_eq!(ed.tree().node(c).unwrap().children(), [a]);
    assert!(ed.undo());
    assert_eq!(ed.tree().node(article).unwrap().children(), [a, b, c]);
    assert!(ed.redo());
    assert_eq!(ed.tree().node(c).unwrap().children(), [a]);
    // A move to where the node already is logs nothing.
    let logged = ed.log().len();
    ed.move_node(a, c, 0).unwrap();
    assert_eq!(ed.log().len(), logged);

    ed.set_attribute(b, "class", Some("note")).unwrap();
    ed.set_attribute(b, "class", Some("note wide")).unwrap();
    ed.set_attribute(b, "role", Some("button")).unwrap();
    assert_eq!(ed.tree().node(b).unwrap().role(), Some(Role::Button));
    let logged = ed.log().len();
    ed.set_attribute(b, "role", Some("button")).unwrap();
    assert_eq!(ed.log().len(), logged, "no change, no transaction");
    ed.set_attribute(b, "role", None).unwrap();
    assert_eq!(ed.tree().node(b).unwrap().role(), None);

    assert!(ed.undo());
    assert_eq!(ed.tree().node(b).unwrap().role(), Some(Role::Button));
    assert!(ed.undo());
    assert!(ed.undo());
    assert_eq!(ed.tree().element(b).unwrap().attr("class"), Some("note"));
    assert!(ed.undo());
    assert_eq!(ed.tree().element(b).unwrap().attr("class"), None);
    assert!(ed.redo());
    assert_eq!(ed.tree().element(b).unwrap().attr("class"), Some("note"));
}

/// UT-0003: an edit of a node in a buffer's document is in that buffer's history; an edit of
/// a node of no buffer (here an element of the workspace's own) is in the history of the
/// buffer current in its workspace.
// spec: core/transactions#R14
#[test]
fn a_tree_edit_belongs_to_the_buffer_whose_document_holds_it() {
    let (mut ed, article) = editor_with_article();
    let home = ed.current_buffer();
    let other = ed.create_buffer("other");
    let document = ed.buffer_document(other).unwrap();
    let p = ed.insert_element(document, usize::MAX, "p", &[]).unwrap();
    let q = ed.insert_element(article, 0, "q", &[]).unwrap();

    // In the current buffer: the element of the workspace's own, then the article.
    assert!(ed.undo());
    assert!(ed.tree().node(q).is_none());
    assert!(ed.tree().node(p).is_some(), "the other buffer's");
    assert!(ed.undo());
    assert!(ed.tree().node(article).is_none());
    assert!(!ed.undo());
    assert!(ed.tree().node(p).is_some());

    ed.switch_to_buffer(other).unwrap();
    assert!(ed.undo());
    assert!(ed.tree().node(p).is_none());
    assert!(!ed.undo());
    assert!(ed.redo());
    assert!(ed.tree().node(p).is_some());
    ed.switch_to_buffer(home).unwrap();
    assert!(ed.redo());
    assert!(ed.tree().node(article).is_some());
}

// spec: core/tree#R35
#[test]
fn tree_edits_and_text_edits_share_one_undo_history() {
    let (mut ed, article) = editor_with_article();
    ed.handle_key(KeyChord::char('x'));
    let p = ed.insert_element(article, 0, "p", &[]).unwrap();
    ed.handle_key(KeyChord::char('y'));
    assert_eq!(ed.text(), "xy");

    assert!(ed.undo());
    assert_eq!(ed.text(), "x");
    assert!(ed.tree().node(p).is_some());
    assert!(ed.undo());
    assert!(ed.tree().node(p).is_none());
    assert_eq!(ed.text(), "x");
    assert!(ed.undo());
    assert_eq!(ed.text(), "");
    assert!(ed.redo() && ed.redo() && ed.redo());
    assert_eq!(ed.text(), "xy");
    assert!(ed.tree().node(p).is_some());
}

// spec: core/tree#R36, core/tree#R37
#[test]
fn buffers_workspaces_and_the_root_are_not_edited_this_way() {
    let (mut ed, article) = editor_with_article();
    let workspace = ed.current_workspace();
    let scratch = ed.current_buffer();
    let document = ed.buffer_document(scratch).unwrap();
    let kind = |result: Result<(), edom_core::WireError>| result.unwrap_err().kind;

    assert_eq!(kind(ed.remove_subtree(Tree::ROOT)), CANNOT_REMOVE);
    assert_eq!(kind(ed.remove_subtree(workspace)), CANNOT_REMOVE);
    assert_eq!(kind(ed.remove_subtree(document)), CANNOT_REMOVE);
    assert_eq!(kind(ed.remove_subtree(scratch)), CANNOT_REMOVE);
    assert_eq!(kind(ed.move_node(document, article, 0)), CANNOT_REMOVE);
    assert_eq!(kind(ed.remove_subtree(999)), UNKNOWN_NODE);
    assert_eq!(kind(ed.move_node(article, article, 0)), NOT_A_CONTAINER);
    assert_eq!(
        kind(ed.set_attribute(scratch, "class", Some("x"))),
        NOT_AN_ELEMENT
    );
    // A second leaf in a buffer's document, or text straight under the root, would be a
    // buffer without the state a buffer has.
    assert_eq!(
        ed.insert_text_node(document, 1, "x").unwrap_err().kind,
        NOT_A_CONTAINER
    );
    assert_eq!(
        ed.insert_text_node(Tree::ROOT, 0, "x").unwrap_err().kind,
        NOT_A_CONTAINER
    );
    assert_eq!(
        ed.insert_element(scratch, 0, "p", &[]).unwrap_err().kind,
        NOT_A_CONTAINER
    );
}

// spec: core/tree#R39
#[test]
fn a_step_whose_nodes_are_gone_for_good_is_passed_over() {
    let mut ed = Editor::new();
    let group = ed.create_container(Tree::ROOT, "group").unwrap();
    let p = ed.insert_element(group, 0, "p", &[]).unwrap();
    ed.set_attribute(p, "class", Some("x")).unwrap();
    // Removing the container is not a transaction; the logged edits now name missing nodes.
    ed.remove_node(group).unwrap();
    assert!(!ed.undo());
    assert!(ed.tree().node(p).is_none());
}

// spec: core/tree#R32, core/tree#R34
#[test]
fn every_change_reaches_the_journal_a_style_engine_reads() {
    let (mut ed, article) = editor_with_article();
    let seq = ed.tree().change_seq();
    let p = ed.insert_element(article, 0, "p", &[]).unwrap();
    ed.set_attribute(p, "class", Some("x")).unwrap();
    ed.handle_key(KeyChord::char('x'));
    ed.undo();
    let scratch = ed.current_buffer();
    let changes: Vec<TreeChange> = ed.tree().changes_since(seq).unwrap().cloned().collect();
    assert_eq!(
        changes,
        [
            TreeChange::Inserted {
                node: p,
                parent: article
            },
            TreeChange::Attr {
                node: p,
                name: "class".to_owned(),
                old: None
            },
            TreeChange::Text { node: scratch },
            TreeChange::Text { node: scratch },
        ]
    );
}

/// A batch is held to the effect class of its command (P-18): below `reversible` it may
/// not edit, and `pure` may not even move point. A refused batch does nothing.
// spec: core/tree#R41
#[test]
fn a_batch_is_held_to_its_commands_effect_class() {
    use edom_core::{error_kind, Effect, NodeRef, NodeSpec, Op, TxnSource};
    let mut ed = Editor::new();
    let buffer = ed.current_buffer();
    ed.apply_ops(
        buffer,
        &[Op::Insert {
            pos: 0,
            text: "abc".to_owned(),
        }],
        TxnSource::User,
        None,
    )
    .unwrap();
    let logged = ed.log().len();
    let insert = Op::Insert {
        pos: 1,
        text: "x".to_owned(),
    };
    let node = Op::InsertNode {
        parent: NodeRef::Id(buffer),
        index: None,
        content: NodeSpec::Text("y".to_owned()),
    };
    for (ops, effect, what) in [
        (
            vec![insert.clone()],
            Effect::Local,
            "edit, which is reversible",
        ),
        (
            vec![Op::SetPoint { pos: 1 }, insert.clone()],
            Effect::Pure,
            "move point, which is local",
        ),
        (vec![Op::SetPoint { pos: 2 }, node], Effect::Local, "edit"),
    ] {
        let error = ed
            .apply_batch_as(("peek", effect), buffer, &ops, TxnSource::Lisp, None, None)
            .unwrap_err();
        assert_eq!(error.kind, error_kind::EFFECT_DENIED, "{ops:?}");
        assert!(error.message.contains(what), "{error}");
    }
    assert_eq!(ed.text(), "abc");
    assert_eq!(ed.point(), 3);
    assert_eq!(ed.log().len(), logged);
    // A local command moves point; a reversible one edits.
    ed.apply_batch_as(
        ("move", Effect::Local),
        buffer,
        &[Op::SetPoint { pos: 1 }],
        TxnSource::Lisp,
        None,
        None,
    )
    .unwrap();
    assert_eq!(ed.point(), 1);
    ed.apply_batch_as(
        ("edit", Effect::Reversible),
        buffer,
        &[insert],
        TxnSource::Lisp,
        None,
        None,
    )
    .unwrap();
    assert_eq!(ed.text(), "axbc");
}

#[test]
// spec: core/tree#R47
fn nodes_detached_by_steps_that_were_trimmed_are_freed() {
    use edom_core::{Op, TxnSource, Value};
    let (mut ed, article) = editor_with_article();
    ed.set_setting("undo-limit", Value::Int(1000)).unwrap();
    ed.set_setting("undo-strong-limit", Value::Int(1500))
        .unwrap();
    let p = ed.insert_element(article, 0, "p", &[]).unwrap();
    ed.remove_subtree(p).unwrap();
    assert!(ed.tree().is_detached(p), "kept for undo");
    // Edits enough to trim the oldest steps, the removal among them.
    let buffer = ed.current_buffer();
    for _ in 0..20 {
        ed.apply_ops(
            buffer,
            &[Op::Insert {
                pos: 0,
                text: "x".repeat(100),
            }],
            TxnSource::Native,
            None,
        )
        .unwrap();
    }
    assert!(!ed.tree().is_detached(p), "no step can bring it back");
    assert!(ed.tree().node(p).is_none());
    assert!(ed.tree().node(article).is_some());
}
