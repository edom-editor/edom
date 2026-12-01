//! Protocol version 2 end to end: a command defined in the control Lisp edits the tree
//! through the real Racket runtime, and undo reverts it.

use edom_core::{Effect, HandlerKind, NodeSpec, Position, TxnSource, PAGE_LAYER};
use edom_integration::{lisp_session, press, press_lisp, undo};
use edom_lisp_host::{InvokeOutcome, SessionOutcome};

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

fn page() -> NodeSpec {
    element(
        "html",
        &[],
        vec![element(
            "body",
            &[],
            vec![
                element("h1", &[], vec![text("Title")]),
                element(
                    "p",
                    &[("id", "ad")],
                    vec![
                        text("buy "),
                        element("a", &[("href", "x"), ("id", "link")], vec![text("this")]),
                    ],
                ),
                element("p", &[("id", "keep")], vec![text("kept")]),
            ],
        )],
    )
}

#[test]
fn a_lisp_command_edits_the_tree_and_undo_reverts_it() {
    let mut session = lisp_session();
    let editor = &mut session.editor;
    let spec = editor.command("zap-element").expect("defined by the init");
    // External: on a live web page undo does not put the element back (SEC-0075).
    assert_eq!(spec.effect, Effect::External);
    assert!(spec.source.file.ends_with("lisp/init/page-commands.rkt"));
    assert_eq!(
        editor.command_kind("zap-element"),
        Some(HandlerKind::Remote)
    );

    let buffer = editor.current_buffer();
    let html = editor.attach_document(buffer, &page()).unwrap();
    editor.set_buffer_read_only(buffer, true).unwrap();
    assert_eq!(editor.text(), "Title\nbuy this\nkept");
    let ad = editor.tree().element_by_id(html, "ad").unwrap();
    let link = editor.tree().element_by_id(html, "link").unwrap();
    let link_text = editor.tree().node(link).unwrap().children()[0];

    // The key is bound in the `page` layer, which the focus brings; describe-key says so.
    editor.set_position(Position::new(link_text, 2)).unwrap();
    let description = editor.describe_key(&"C-c z".parse().unwrap()).unwrap();
    assert_eq!(description.command, "zap-element");
    assert_eq!(description.layer, PAGE_LAYER);

    let logged = session.editor.log().len();
    press_lisp(&mut session, "C-c z");
    let editor = &mut session.editor;
    assert!(editor.tree().node(ad).is_none(), "the paragraph is gone");
    assert_eq!(editor.text(), "Title\nkept");
    let new = &editor.log()[logged..];
    assert_eq!(new.len(), 1, "one transaction");
    assert_eq!(new[0].source, TxnSource::Lisp);
    assert!(new[0].changes.iter().all(|c| c.is_tree_change()));

    undo(&mut session, 1);
    let editor = &mut session.editor;
    assert_eq!(editor.text(), "Title\nbuy this\nkept");
    assert_eq!(
        editor.tree().element_by_id(html, "ad"),
        Some(ad),
        "the same node is back"
    );
    assert!(editor.redo());
    assert_eq!(editor.text(), "Title\nkept");

    // In a plain buffer the key is not bound: the layer comes with the page.
    let plain = session.editor.create_buffer("plain");
    session.editor.switch_to_buffer(plain).unwrap();
    assert!(matches!(
        press(&mut session, "C-c z"),
        SessionOutcome::Core(edom_core::KeyOutcome::Unbound(_))
    ));
    // Run by name there, the command reports that there is nothing to remove.
    match session.run_command("zap-element", None) {
        SessionOutcome::Lisp {
            outcome: InvokeOutcome::Failed(error),
            ..
        } => {
            assert_eq!(error.kind, "control-error");
            assert!(error.message.contains("no block element"), "{error}");
        }
        other => panic!("{other:?}"),
    }
}
