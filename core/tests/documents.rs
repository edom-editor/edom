//! A buffer can carry a rendered form (an element tree next to its text leaf) and can be
//! read-only.

use edom_core::{error_kind, Editor, KeyChord, NodeSpec, Op, TxnSource, NOT_AN_ELEMENT, READ_ONLY};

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

// spec: core/text#R5, core/text#R26, core/text#R27
#[test]
fn a_read_only_buffer_refuses_edits_and_lets_point_move() {
    let mut ed = Editor::new();
    let buffer = ed.current_buffer();
    for c in "abc".chars() {
        ed.handle_key(KeyChord::char(c));
    }
    let logged = ed.log().len();
    ed.set_buffer_read_only(buffer, true).unwrap();
    assert!(ed.buffer(buffer).unwrap().is_read_only());

    ed.handle_key(KeyChord::char('x'));
    assert_eq!(ed.text(), "abc");
    assert_eq!(ed.message(), Some("read-only: Buffer is read-only"));
    let insert = [Op::Insert {
        pos: 0,
        text: "x".into(),
    }];
    let error = ed
        .apply_ops(buffer, &insert, TxnSource::Lisp, None)
        .unwrap_err();
    assert_eq!(error.kind, READ_ONLY);
    let delete = [Op::SetPoint { pos: 1 }, Op::Delete { start: 0, end: 1 }];
    assert!(ed
        .apply_ops(buffer, &delete, TxnSource::Lisp, None)
        .is_err());
    assert_eq!((ed.text().as_str(), ed.point()), ("abc", 3), "rolled back");
    assert_eq!(ed.log().len(), logged);
    // Point moves, and edits that change nothing are not refused.
    ed.handle_key(KeyChord::ctrl('b'));
    assert_eq!(ed.point(), 2);
    ed.apply_ops(buffer, &[Op::SetPoint { pos: 0 }], TxnSource::Lisp, None)
        .unwrap();
    assert_eq!(ed.point(), 0);

    ed.set_buffer_read_only(buffer, false).unwrap();
    ed.handle_key(KeyChord::char('x'));
    assert_eq!(ed.text(), "xabc");
    assert_eq!(
        ed.set_buffer_read_only(999, true).unwrap_err().kind,
        error_kind::UNKNOWN_BUFFER
    );
}

// spec: core/tree#R13, core/tree#R40
#[test]
fn a_rendered_form_hangs_next_to_the_text_leaf_and_is_not_logged() {
    let mut ed = Editor::new();
    let buffer = ed.current_buffer();
    let document = ed.buffer_document(buffer).unwrap();
    let logged = ed.log().len();
    let page = element(
        "html",
        &[],
        vec![element(
            "body",
            &[("class", "page")],
            vec![
                element("h1", &[("id", "t")], vec![text("Title")]),
                element(
                    "p",
                    &[],
                    vec![text("one "), element("b", &[], vec![text("two")])],
                ),
            ],
        )],
    );
    let html = ed.attach_document(buffer, &page).unwrap();
    assert_eq!(ed.tree().node(document).unwrap().children(), [buffer, html]);
    assert_eq!(ed.tree().text_content(html), "Titleone two");
    let heading = ed.tree().element_by_id(html, "t").unwrap();
    assert_eq!(ed.tree().element(heading).unwrap().local_name(), "h1");
    assert_eq!(
        ed.log().len(),
        logged,
        "like loading a file: not a transaction"
    );
    // The page's text is not buffers, and the buffer is still the buffer.
    assert_eq!(ed.buffers(), [buffer]);
    assert_eq!(ed.buffer_workspace(heading), Some(ed.current_workspace()));
    // The buffer's text is the projection of the page.
    assert_eq!(ed.text(), "Title\none two");

    // The nodes are ordinary nodes: a tree edit below them is a transaction.
    ed.set_attribute(heading, "class", Some("big")).unwrap();
    assert!(ed.undo());
    assert_eq!(ed.tree().element(heading).unwrap().attr("class"), None);

    // A second rendered form replaces the first.
    let nodes = ed.tree().len();
    let other = ed
        .attach_document(buffer, &element("html", &[], vec![text("x")]))
        .unwrap();
    assert!(ed.tree().node(html).is_none() && ed.tree().node(heading).is_none());
    assert_eq!(
        ed.tree().node(document).unwrap().children(),
        [buffer, other]
    );
    assert_eq!(ed.tree().len(), nodes - 8 + 2);

    assert_eq!(
        ed.attach_document(buffer, &text("bare")).unwrap_err().kind,
        NOT_AN_ELEMENT
    );
    assert_eq!(
        ed.attach_document(document, &page).unwrap_err().kind,
        error_kind::UNKNOWN_BUFFER
    );
    // Removing the buffer removes its rendered form.
    let keep = ed.create_buffer("keep");
    ed.switch_to_buffer(keep).unwrap();
    ed.remove_buffer(buffer).unwrap();
    assert!(ed.tree().node(other).is_none());
}
