//! Protocol version 2 in the core: batches that edit the tree, node queries, base revisions
//! and what transactions report to hooks.

use edom_core::principal::Principal;
use edom_core::{
    error_kind, ChangeKind, Editor, NodeId, NodeRef, NodeSpec, Op, Query, TreeEdit, TxnSource,
    TxnSummary, Value, CANNOT_REMOVE, NOT_AN_ELEMENT,
};

fn element(name: &str, attrs: &[(&str, &str)], children: Vec<NodeSpec>) -> NodeSpec {
    NodeSpec::Element {
        name: name.to_owned(),
        attrs: attrs
            .iter()
            .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()))
            .collect(),
        children,
    }
}

fn text(text: &str) -> NodeSpec {
    NodeSpec::Text(text.to_owned())
}

/// An editor whose buffer shows "Title\none two" with `two` in a `b#bold`.
fn with_page() -> (Editor, u64, NodeId) {
    let mut ed = Editor::new();
    let buffer = ed.current_buffer();
    let page = element(
        "html",
        &[],
        vec![element(
            "body",
            &[("id", "body")],
            vec![
                element("h1", &[("id", "t")], vec![text("Title")]),
                element(
                    "p",
                    &[("id", "p")],
                    vec![
                        text("one "),
                        element("b", &[("id", "bold")], vec![text("two")]),
                    ],
                ),
            ],
        )],
    );
    let html = ed.attach_document(buffer, &page).unwrap();
    (ed, buffer, html)
}

fn by_id(ed: &Editor, root: NodeId, id: &str) -> NodeId {
    ed.tree().element_by_id(root, id).unwrap()
}

fn field<'a>(node: &'a Value, key: &str) -> &'a Value {
    let Value::List(pairs) = node else {
        panic!("{node:?}")
    };
    pairs
        .iter()
        .find_map(|pair| match pair {
            Value::List(kv) if kv.first() == Some(&Value::Str(key.to_owned())) => kv.get(1),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no {key} in {node:?}"))
}

fn int(n: u64) -> Value {
    Value::Int(n as i64)
}

fn insert(parent: impl Into<NodeRef>, index: Option<u64>, content: NodeSpec) -> Op {
    Op::InsertNode {
        parent: parent.into(),
        index,
        content,
    }
}

// spec: core/transactions#R8, core/transactions#R9, core/tree#R41
#[test]
fn a_batch_edits_the_tree_as_one_transaction_and_undo_reverts_it() {
    let (mut ed, buffer, html) = with_page();
    let (body, p, bold) = (
        by_id(&ed, html, "body"),
        by_id(&ed, html, "p"),
        by_id(&ed, html, "bold"),
    );
    let logged = ed.log().len();
    let batch = ed
        .apply_batch(
            buffer,
            &[
                insert(
                    body,
                    Some(1),
                    element("p", &[("class", "note")], vec![text("note")]),
                ),
                insert(NodeRef::New(0), None, text("!")),
                Op::SetAttr {
                    node: NodeRef::New(0),
                    name: "id".into(),
                    value: Some("note".into()),
                },
                Op::MoveNode {
                    node: bold.into(),
                    parent: NodeRef::New(0),
                    index: Some(0),
                },
                Op::SetAttr {
                    node: p.into(),
                    name: "id".into(),
                    value: None,
                },
            ],
            TxnSource::Lisp,
            Some(7),
            None,
        )
        .unwrap();
    assert_eq!(ed.log().len(), logged + 1, "one transaction");
    assert_eq!(ed.log()[logged].changes.len(), 5);
    assert_eq!(ed.log()[logged].invoke, Some(7));
    assert_eq!(batch.nodes.len(), 2);
    let note = batch.nodes[0];
    assert_eq!(by_id(&ed, html, "note"), note);
    assert_eq!(ed.tree().node(bold).unwrap().parent(), Some(note));
    assert_eq!(ed.tree().element(p).unwrap().attr("id"), None);
    // The page's projection, which is the buffer's text, followed.
    assert_eq!(ed.text(), "Title\ntwonote!\none ");
    assert_eq!(batch.rev, ed.buffer(buffer).unwrap().rev());

    assert!(ed.undo());
    assert_eq!(ed.text(), "Title\none two");
    assert!(ed.tree().node(note).is_none());
    assert_eq!(ed.tree().node(bold).unwrap().parent(), Some(p));
    assert_eq!(ed.tree().element(p).unwrap().attr("id"), Some("p"));
    assert!(ed.redo());
    assert_eq!(ed.text(), "Title\ntwonote!\none ");
    assert_eq!(by_id(&ed, html, "note"), note, "the same node comes back");
}

// spec: core/transactions#R3, core/tree#R41
#[test]
fn a_failing_operation_takes_the_whole_batch_back() {
    let (mut ed, buffer, html) = with_page();
    let (body, bold) = (by_id(&ed, html, "body"), by_id(&ed, html, "bold"));
    let (nodes, logged, rev) = (
        ed.tree().len(),
        ed.log().len(),
        ed.buffer(buffer).unwrap().rev(),
    );
    let cases: Vec<(Vec<Op>, &str)> = vec![
        (
            vec![
                insert(body, None, element("p", &[], vec![text("x")])),
                Op::SetAttr {
                    node: bold.into(),
                    name: "class".into(),
                    value: Some("c".into()),
                },
                Op::RemoveNode { node: 9999.into() },
            ],
            error_kind::UNKNOWN_NODE,
        ),
        (
            vec![
                Op::RemoveNode { node: bold.into() },
                Op::SetAttr {
                    node: NodeRef::New(0),
                    name: "a".into(),
                    value: None,
                },
            ],
            error_kind::BAD_MESSAGE,
        ),
        (
            vec![
                Op::MoveNode {
                    node: bold.into(),
                    parent: body.into(),
                    index: Some(0),
                },
                Op::RemoveNode {
                    node: buffer.into(),
                },
            ],
            CANNOT_REMOVE,
        ),
        (
            vec![
                Op::SetAttr {
                    node: bold.into(),
                    name: "hidden".into(),
                    value: Some(String::new()),
                },
                Op::Insert {
                    pos: 0,
                    text: "x".into(),
                },
                Op::SetAttr {
                    node: ed.tree().node(bold).unwrap().children()[0].into(),
                    name: "a".into(),
                    value: Some("b".into()),
                },
            ],
            NOT_AN_ELEMENT,
        ),
    ];
    for (ops, kind) in cases {
        let error = ed
            .apply_batch(buffer, &ops, TxnSource::Lisp, None, None)
            .unwrap_err();
        assert_eq!(error.kind, kind, "{ops:?}");
        assert_eq!(ed.text(), "Title\none two", "{ops:?}");
        assert_eq!(ed.tree().len(), nodes, "{ops:?}");
        assert_eq!(ed.log().len(), logged);
        assert_eq!(ed.tree().element(bold).unwrap().attr("class"), None);
        assert_eq!(
            ed.tree().node(bold).unwrap().parent(),
            Some(by_id(&ed, html, "p"))
        );
    }
    assert!(ed.buffer(buffer).unwrap().rev() >= rev);
    assert!(!ed.undo(), "nothing to undo");
}

// spec: core/transactions#R8, core/transactions#R9
#[test]
fn text_and_tree_operations_share_a_transaction() {
    let mut ed = Editor::new();
    let buffer = ed.current_buffer();
    let workspace = ed.current_workspace();
    let logged = ed.log().len();
    let batch = ed
        .apply_batch(
            buffer,
            &[
                Op::Insert {
                    pos: 0,
                    text: "abc".into(),
                },
                insert(workspace, None, element("aside", &[], vec![text("n")])),
                Op::Delete { start: 0, end: 1 },
                Op::SetAttr {
                    node: NodeRef::New(0),
                    name: "class".into(),
                    value: Some("x".into()),
                },
                Op::SetPoint { pos: 1 },
            ],
            TxnSource::Lisp,
            None,
            None,
        )
        .unwrap();
    let aside = batch.nodes[0];
    assert_eq!(ed.log().len(), logged + 1);
    assert_eq!((ed.text().as_str(), ed.point()), ("bc", 1));
    assert_eq!(ed.tree().element(aside).unwrap().attr("class"), Some("x"));
    assert!(ed.buffer(buffer).unwrap().is_modified());

    assert!(ed.undo());
    assert_eq!((ed.text().as_str(), ed.point()), ("", 0));
    assert!(ed.tree().node(aside).is_none());
    assert!(!ed.buffer(buffer).unwrap().is_modified());
    assert!(ed.redo());
    assert_eq!((ed.text().as_str(), ed.point()), ("bc", 1));
    assert_eq!(ed.tree().element(aside).unwrap().attr("class"), Some("x"));
    assert!(!ed.undo() || ed.text().is_empty());
}

// spec: core/transactions#R4
#[test]
fn a_base_revision_that_is_no_longer_current_refuses_the_batch() {
    let mut ed = Editor::new();
    let buffer = ed.current_buffer();
    let op = |text: &str| {
        [Op::Insert {
            pos: 0,
            text: text.into(),
        }]
    };
    let rev = ed.buffer(buffer).unwrap().rev();
    let first = ed
        .apply_batch(buffer, &op("a"), TxnSource::Lisp, None, Some(rev))
        .unwrap();
    let error = ed
        .apply_batch(buffer, &op("b"), TxnSource::Lisp, None, Some(rev))
        .unwrap_err();
    assert_eq!(error.kind, error_kind::STALE);
    assert_eq!(ed.text(), "a");
    ed.apply_batch(buffer, &op("c"), TxnSource::Lisp, None, Some(first.rev))
        .unwrap();
    assert_eq!(ed.text(), "ca");
}

#[test]
fn positions_are_set_and_queried_as_node_and_offset() {
    let (mut ed, buffer, html) = with_page();
    let bold = by_id(&ed, html, "bold");
    let two = ed.tree().node(bold).unwrap().children()[0];
    ed.apply_batch(
        buffer,
        &[Op::SetPosition {
            node: two.into(),
            offset: 1,
        }],
        TxnSource::Lisp,
        None,
        None,
    )
    .unwrap();
    assert_eq!(ed.point(), 11);
    let pair = |node: u64, offset: u64| Value::List(vec![int(node), int(offset)]);
    assert_eq!(ed.query(buffer, &Query::Position), Ok(pair(two, 1)));
    assert_eq!(ed.query(buffer, &Query::Focus), Ok(int(two)));
    assert_eq!(
        ed.query(buffer, &Query::PositionAt { pos: 0 }),
        Ok(pair(
            ed.tree().node(by_id(&ed, html, "t")).unwrap().children()[0],
            0
        ))
    );
    assert_eq!(
        ed.query(
            buffer,
            &Query::OffsetOf {
                node: two,
                offset: 3
            }
        ),
        Ok(int(13))
    );
    assert_eq!(
        ed.query(
            buffer,
            &Query::OffsetOf {
                node: ed.current_workspace(),
                offset: 0
            }
        ),
        Ok(Value::nil())
    );
    let error = ed
        .apply_batch(
            buffer,
            &[Op::SetPosition {
                node: ed.current_workspace().into(),
                offset: 0,
            }],
            TxnSource::Lisp,
            None,
            None,
        )
        .unwrap_err();
    assert_eq!(error.kind, error_kind::UNKNOWN_NODE);
    // A position in a node the same batch inserted.
    let p = by_id(&ed, html, "p");
    ed.apply_batch(
        buffer,
        &[
            insert(p, None, text(" three")),
            Op::SetPosition {
                node: NodeRef::New(0),
                offset: 6,
            },
        ],
        TxnSource::Lisp,
        None,
        None,
    )
    .unwrap();
    assert_eq!(
        (ed.text().as_str(), ed.point()),
        ("Title\none two three", 19)
    );
}

// spec: core/tree#R8, core/tree#R18, core/tree#R42
#[test]
fn nodes_can_be_inspected() {
    let (mut ed, buffer, html) = with_page();
    let (bold, p) = (by_id(&ed, html, "bold"), by_id(&ed, html, "p"));
    let document = ed.buffer_document(buffer).unwrap();
    assert_eq!(ed.query(buffer, &Query::Document), Ok(int(document)));
    let node = ed.query(buffer, &Query::Node { node: p }).unwrap();
    assert_eq!(field(&node, "kind"), &Value::Str("element".into()));
    assert_eq!(field(&node, "tag"), &Value::Str("p".into()));
    assert_eq!(field(&node, "authority"), &Value::Str("owned".into()));
    assert_eq!(field(&node, "role"), &Value::nil());
    assert_eq!(field(&node, "parent"), &int(by_id(&ed, html, "body")));
    let Value::List(children) = field(&node, "children") else {
        panic!()
    };
    assert_eq!(children.len(), 2);
    assert_eq!(children[1], int(bold));
    assert_eq!(
        field(&node, "attrs"),
        &Value::List(vec![Value::List(vec![
            Value::Str("id".into()),
            Value::Str("p".into())
        ])])
    );
    let doc = ed.query(buffer, &Query::Node { node: document }).unwrap();
    assert_eq!(field(&doc, "role"), &Value::Str("document".into()));
    let leaf = ed.query(buffer, &Query::Node { node: buffer }).unwrap();
    assert_eq!(field(&leaf, "kind"), &Value::Str("text".into()));
    assert_eq!(field(&leaf, "buffer"), &Value::Bool(true));
    assert_eq!(field(&leaf, "length"), &Value::Int(13));

    assert_eq!(
        ed.query_mut(buffer, &Query::Text { node: p }),
        Ok(Value::Str("one two".into()))
    );
    assert_eq!(
        ed.query(buffer, &Query::Text { node: html }),
        Ok(Value::Str("Title\none two".into()))
    );
    assert_eq!(
        ed.query(
            buffer,
            &Query::ElementById {
                root: html,
                id: "bold".into()
            }
        ),
        Ok(int(bold))
    );
    assert_eq!(
        ed.query(
            buffer,
            &Query::ElementById {
                root: html,
                id: "nope".into()
            }
        ),
        Ok(Value::nil())
    );
    for query in [
        Query::Node { node: 9999 },
        Query::Text { node: 9999 },
        Query::ElementById {
            root: 9999,
            id: "x".into(),
        },
    ] {
        assert_eq!(
            ed.query(buffer, &query).unwrap_err().kind,
            error_kind::UNKNOWN_NODE
        );
    }
    assert_eq!(
        ed.query(buffer, &Query::Rev),
        Ok(int(ed.buffer(buffer).unwrap().rev()))
    );
}

#[test]
fn text_properties_can_be_queried() {
    let mut ed = Editor::new();
    let buffer = ed.current_buffer();
    ed.apply_ops(
        buffer,
        &[
            Op::Insert {
                pos: 0,
                text: "abcd".into(),
            },
            Op::SetProp {
                start: 1,
                end: 3,
                name: "face".into(),
                value: Value::Str("bold".into()),
            },
        ],
        TxnSource::Lisp,
        None,
    )
    .unwrap();
    let prop = |ed: &mut Editor, pos| {
        ed.query(
            buffer,
            &Query::TextProperty {
                pos,
                name: "face".into(),
            },
        )
    };
    assert_eq!(prop(&mut ed, 0), Ok(Value::nil()));
    assert_eq!(prop(&mut ed, 2), Ok(Value::Str("bold".into())));
    assert_eq!(prop(&mut ed, 4), Ok(Value::nil()));
    assert_eq!(prop(&mut ed, 5).unwrap_err().kind, error_kind::OUT_OF_RANGE);
}

// spec: core/transactions#R11
#[test]
fn tree_transactions_are_reported_with_their_changes() {
    let (mut ed, buffer, html) = with_page();
    let (bold, p, body) = (
        by_id(&ed, html, "bold"),
        by_id(&ed, html, "p"),
        by_id(&ed, html, "body"),
    );
    ed.set_change_tracking(true);
    ed.set_attribute(bold, "class", Some("x")).unwrap();
    let batch = ed
        .apply_batch(
            buffer,
            &[
                insert(body, None, element("p", &[], vec![])),
                Op::MoveNode {
                    node: bold.into(),
                    parent: NodeRef::New(0),
                    index: None,
                },
            ],
            TxnSource::Lisp,
            None,
            None,
        )
        .unwrap();
    let new = batch.nodes[0];
    assert!(ed.undo());
    let summaries = ed.drain_changes();
    let rev = ed.buffer(buffer).unwrap().rev();
    assert_eq!(summaries.len(), 3);
    assert_eq!(
        summaries[0],
        TxnSummary {
            buffer,
            rev: summaries[0].rev,
            source: TxnSource::Native,
            kind: ChangeKind::Edit,
            changes: 0,
            tree: vec![TreeEdit::Attr {
                node: bold,
                name: "class".into()
            }],
        }
    );
    assert_eq!(summaries[1].source, TxnSource::Lisp);
    assert_eq!(
        summaries[1].tree,
        [
            TreeEdit::Inserted {
                node: new,
                parent: body
            },
            TreeEdit::Moved {
                node: bold,
                parent: new
            }
        ]
    );
    assert_eq!(summaries[2].kind, ChangeKind::Undo);
    assert_eq!(summaries[2].rev, rev);
    assert_eq!(
        summaries[2].tree,
        [
            TreeEdit::Moved {
                node: bold,
                parent: p
            },
            TreeEdit::Removed {
                node: new,
                parent: body
            }
        ]
    );
    // A tree change outside every buffer's document names no buffer.
    let workspace = ed.current_workspace();
    let aside = ed
        .insert_element(workspace, usize::MAX, "aside", &[])
        .unwrap();
    let summaries = ed.drain_changes();
    assert_eq!(
        summaries,
        [TxnSummary {
            buffer: 0,
            rev: 0,
            source: TxnSource::Native,
            kind: ChangeKind::Edit,
            changes: 0,
            tree: vec![TreeEdit::Inserted {
                node: aside,
                parent: workspace
            }],
        }]
    );
}

#[test]
fn inline_text_of_a_page_can_be_edited_and_the_projection_follows() {
    let (mut ed, buffer, html) = with_page();
    let two = ed.tree().node(by_id(&ed, html, "bold")).unwrap().children()[0];
    ed.apply_batch(
        two,
        &[Op::Insert {
            pos: 3,
            text: "!!".into(),
        }],
        TxnSource::Lisp,
        None,
        None,
    )
    .unwrap();
    assert_eq!(ed.text(), "Title\none two!!");
    assert!(ed.undo());
    assert_eq!(ed.text(), "Title\none two");
    assert_eq!(ed.buffer(buffer).unwrap().len_chars(), 13);
}

// spec: core/tree#R58, core/tree#R59
#[test]
fn content_that_puts_text_under_a_document_element_is_refused_at_any_depth() {
    let (mut ed, buffer, html) = with_page();
    let body = by_id(&ed, html, "body");
    let buffers = ed.buffers().len();
    let logged = ed.log().len();
    let error = ed
        .apply_batch(
            buffer,
            &[
                insert(body, None, element("p", &[], vec![text("kept?")])),
                insert(
                    body,
                    None,
                    element("div", &[], vec![element("document", &[], vec![text("x")])]),
                ),
            ],
            TxnSource::Lisp,
            None,
            None,
        )
        .unwrap_err();
    assert_eq!(error.kind, "not-a-container");
    // The whole batch is taken back, and no buffer appeared.
    assert_eq!(ed.log().len(), logged);
    assert_eq!(ed.buffers().len(), buffers);
    assert_eq!(ed.tree().node(body).unwrap().children().len(), 2);
    // A `document` element whose text is deeper is allowed, and its text is inline.
    let batch = ed
        .apply_batch(
            buffer,
            &[insert(
                body,
                None,
                element(
                    "div",
                    &[],
                    vec![element(
                        "document",
                        &[],
                        vec![element("p", &[], vec![text("y")])],
                    )],
                ),
            )],
            TxnSource::Lisp,
            None,
            None,
        )
        .unwrap();
    let div = batch.nodes[0];
    let leaf = *ed.tree().descendants(div).last().unwrap();
    assert!(!ed.tree().is_buffer(leaf));
    assert_eq!(ed.buffers().len(), buffers);
}

/// No batch says which page element a node is: `edom-id` is refused by `set-attr` and in
/// inserted content, and the batch changes nothing.
// spec: core/tree#R68
#[test]
fn a_batch_never_sets_edom_id() {
    let (mut ed, buffer, html) = with_page();
    let bold = by_id(&ed, html, "bold");
    let logged = ed.log().len();
    for op in [
        Op::SetAttr {
            node: bold.into(),
            name: "edom-id".into(),
            value: Some("7".into()),
        },
        insert(
            bold,
            None,
            element("a", &[("edom-id", "7")], vec![text("x")]),
        ),
    ] {
        let error = ed
            .apply_batch(buffer, &[op], TxnSource::Lisp, None, None)
            .unwrap_err();
        assert_eq!(error.kind, error_kind::EFFECT_DENIED);
    }
    assert_eq!(ed.log().len(), logged);
}

/// A guarded principal's batch changes the nodes of the buffer it runs for, and nothing
/// else: not another buffer's page, nor the workspace elements.
// spec: core/tree#R65
#[test]
fn a_guarded_batch_reaches_only_its_buffers_nodes() {
    let (mut ed, buffer, html) = with_page();
    let p = by_id(&ed, html, "p");
    let other = ed.create_buffer("other");
    let workspace = ed.current_workspace();
    let set = |node: NodeId| Op::SetAttr {
        node: node.into(),
        name: "class".into(),
        value: Some("x".into()),
    };
    for (target, node) in [(other, p), (buffer, workspace)] {
        let refused = ed
            .with_principal(Principal::named("pkg"), |ed| {
                ed.apply_batch(target, &[set(node)], TxnSource::Lisp, None, None)
            })
            .unwrap_err();
        assert_eq!(refused.kind, error_kind::EFFECT_DENIED, "{refused}");
    }
    assert_eq!(ed.tree().element(p).unwrap().attr("class"), None);
    // Its own buffer's page it may change; the owner's batches reach anywhere.
    ed.with_principal(Principal::named("pkg"), |ed| {
        ed.apply_batch(buffer, &[set(p)], TxnSource::Lisp, None, None)
    })
    .unwrap();
    assert_eq!(ed.tree().element(p).unwrap().attr("class"), Some("x"));
    ed.apply_batch(other, &[set(p)], TxnSource::Lisp, None, None)
        .unwrap();
}
