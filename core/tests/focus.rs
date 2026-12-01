//! Positions as `(node, offset)`, the focused node, and keymap lookup from the focus to the
//! root.

use edom_core::{
    role_layer, CommandSpec, Editor, Effect, Handler, KeyOutcome, KeySeq, NodeId, NodeSpec,
    Position, Role, NODE_PRECEDENCE, PAGE_LAYER,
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

/// "Title\none two three\nlast" with `two` a link and `last` a button.
fn page() -> NodeSpec {
    element(
        "html",
        &[],
        vec![
            element("head", &[], vec![element("title", &[], vec![text("T")])]),
            element(
                "body",
                &[],
                vec![
                    element("h1", &[], vec![text("Title")]),
                    element(
                        "p",
                        &[],
                        vec![
                            text("one "),
                            element("a", &[("href", "x"), ("id", "link")], vec![text("two")]),
                            text(" three"),
                        ],
                    ),
                    element("p", &[], vec![element("button", &[], vec![text("last")])]),
                ],
            ),
        ],
    )
}

fn with_page() -> (Editor, u64, NodeId) {
    let mut ed = Editor::new();
    let buffer = ed.current_buffer();
    let html = ed.attach_document(buffer, &page()).unwrap();
    ed.set_buffer_read_only(buffer, true).unwrap();
    (ed, buffer, html)
}

fn leaf(ed: &Editor, html: NodeId, content: &str) -> NodeId {
    ed.tree()
        .descendants(html)
        .into_iter()
        .find(|id| ed.tree().buffer(*id).is_some_and(|b| b.text() == content))
        .unwrap()
}

fn noop(ed: &mut Editor, name: &str) {
    ed.define_command_with(
        CommandSpec {
            name: name.to_owned(),
            effect: Effect::Local,
            doc: String::new(),
            source: edom_core::here!(),
        },
        Handler::Native(std::sync::Arc::new(|_, _| Ok(edom_core::Value::nil()))),
    );
}

fn seq(keys: &str) -> KeySeq {
    keys.parse().unwrap()
}

fn key(ed: &mut Editor, keys: &str) -> KeyOutcome {
    let mut outcome = KeyOutcome::Pending;
    for chord in seq(keys).chords() {
        outcome = ed.handle_key(*chord);
    }
    outcome
}

fn ran(outcome: &KeyOutcome) -> &str {
    match outcome {
        KeyOutcome::Ran { command } => command,
        other => panic!("{other:?}"),
    }
}

#[test]
fn in_a_plain_buffer_the_position_is_the_leaf_and_point() {
    let mut ed = Editor::new();
    let buffer = ed.current_buffer();
    key(&mut ed, "a b c");
    assert_eq!(ed.position(), Position::new(buffer, 3));
    assert_eq!(ed.focus(), buffer);
    assert!(!ed.is_rendered(buffer));
    assert!(ed.page_projection(buffer).is_none());
    ed.set_position(Position::new(buffer, 1)).unwrap();
    assert_eq!(ed.point(), 1);
    ed.set_position(Position::new(buffer, 99)).unwrap();
    assert_eq!(ed.point(), 3, "clamped to the leaf");
    assert_eq!(ed.buffer_of_node(buffer), Some(buffer));
    assert_eq!(
        ed.buffer_of_node(ed.buffer_document(buffer).unwrap()),
        Some(buffer)
    );
    assert_eq!(ed.buffer_of_node(ed.current_workspace()), None);
    assert!(ed
        .set_position(Position::new(ed.current_workspace(), 0))
        .is_err());
    // The projection of a plain buffer's document is its text.
    let document = ed.buffer_document(buffer).unwrap();
    assert_eq!(ed.projection(document).text(), "abc");
}

#[test]
fn on_a_page_point_moves_through_the_projection_and_names_a_node() {
    let (mut ed, buffer, html) = with_page();
    assert!(ed.is_rendered(buffer));
    assert_eq!(ed.text(), "Title\none two three\nlast");
    let (title, one, two) = (
        leaf(&ed, html, "Title"),
        leaf(&ed, html, "one "),
        leaf(&ed, html, "two"),
    );
    assert_eq!(ed.position(), Position::new(title, 0));
    assert_eq!(ed.focus(), title);

    // Native motions move point in the leaf, which is the projection.
    key(&mut ed, "C-n");
    assert_eq!(ed.position(), Position::new(one, 0));
    key(&mut ed, "C-f C-f C-f C-f C-f");
    assert_eq!(ed.position(), Position::new(two, 1));
    assert_eq!(ed.focus(), two);
    let link = ed.tree().element_by_id(html, "link").unwrap();
    assert_eq!(ed.focused(Role::Link), Some(link));
    assert_eq!(ed.focused(Role::Button), None);
    assert_eq!(ed.focused(Role::Document), ed.buffer_document(buffer));

    // And a tree position moves point.
    ed.set_position(Position::new(title, 3)).unwrap();
    assert_eq!(ed.point(), 3);
    assert_eq!(ed.offset_of(buffer, Position::new(two, 0)), Some(10));
    assert_eq!(ed.position_at(buffer, 10), Position::new(two, 0));
    assert_eq!(ed.buffer_of_node(two), Some(buffer));
    // Typing is refused; the page is not edited through its projection.
    key(&mut ed, "x");
    assert_eq!(ed.text(), "Title\none two three\nlast");
}

#[test]
fn a_focused_element_stays_focused_until_point_moves() {
    let (mut ed, buffer, html) = with_page();
    let link = ed.tree().element_by_id(html, "link").unwrap();
    ed.set_focus(link).unwrap();
    assert_eq!(ed.focus(), link);
    assert_eq!(ed.point(), 10, "point went to the start of the link's text");
    assert_eq!(ed.focus_in(buffer), link);
    key(&mut ed, "C-f");
    assert_eq!(ed.focus(), leaf(&ed, html, "two"));
    assert!(ed.set_focus(ed.current_workspace()).is_err());
    assert!(ed.set_focus(9999).is_err());
}

// spec: input/keymaps#R26, input/keymaps#R27
#[test]
fn lookup_walks_from_the_focus_to_the_root() {
    let (mut ed, buffer, html) = with_page();
    for name in ["follow", "press", "page-key", "global-key"] {
        noop(&mut ed, name);
    }
    let link_layer = role_layer(Role::Link);
    let button_layer = role_layer(Role::Button);
    assert_eq!(link_layer, "role:link");
    for layer in [link_layer.as_str(), button_layer.as_str(), PAGE_LAYER] {
        ed.define_layer(layer, NODE_PRECEDENCE);
    }
    ed.bind_key_str(&link_layer, "RET", "follow").unwrap();
    ed.bind_key_str(&button_layer, "RET", "press").unwrap();
    ed.bind_key_str(PAGE_LAYER, "RET", "page-key").unwrap();
    ed.bind_key_str(PAGE_LAYER, "<f5>", "page-key").unwrap();
    ed.bind_key_str("global", "<f5>", "global-key").unwrap();
    ed.bind_key_str("global", "<f6>", "global-key").unwrap();

    // On plain text of the page: the page's layer, which shadows the global one.
    assert_eq!(ran(&key(&mut ed, "RET")), "page-key");
    assert_eq!(ran(&key(&mut ed, "<f5>")), "page-key");
    assert_eq!(ran(&key(&mut ed, "<f6>")), "global-key");
    assert_eq!(ed.context_layers(buffer), ["page/emacs", PAGE_LAYER]);

    // In the link: the link's layer is nearer to the focus than the page's.
    let link = ed.tree().element_by_id(html, "link").unwrap();
    ed.set_focus(link).unwrap();
    assert_eq!(
        ed.context_layers(buffer),
        ["role:link", "page/emacs", PAGE_LAYER]
    );
    let description = ed.describe_key(&seq("RET")).unwrap();
    assert_eq!(description.command, "follow");
    assert_eq!(description.layer, "role:link");
    assert_eq!(description.spec.unwrap().effect, Effect::Local);
    assert_eq!(ran(&key(&mut ed, "RET")), "follow");
    let shadowed: Vec<String> = ed
        .key_bindings(&seq("RET"))
        .into_iter()
        .map(|b| b.layer)
        .collect();
    assert_eq!(shadowed[..2], ["role:link", PAGE_LAYER]);

    // In the button.
    let last = leaf(&ed, html, "last");
    ed.set_position(Position::new(last, 1)).unwrap();
    assert_eq!(ran(&key(&mut ed, "RET")), "press");

    // describe-key reads the same lookup.
    ed.set_focus(link).unwrap();
    key(&mut ed, "C-h k RET");
    let message = ed.help_text().unwrap();
    assert!(
        message.contains("RET runs the command follow")
            && message.contains("bound in role:link")
            && message.contains("Shadows page-key in eww-mode-map"),
        "{message}"
    );

    // A plain buffer has none of these layers.
    let plain = ed.create_buffer("plain");
    ed.switch_to_buffer(plain).unwrap();
    assert!(ed.context_layers(plain).is_empty());
    assert_eq!(ran(&key(&mut ed, "<f5>")), "global-key");
    assert_eq!(ran(&key(&mut ed, "RET")), "newline");
    assert_eq!(ed.text(), "\n");
}

// spec: input/keymaps#R26, input/keymaps#R27
#[test]
fn state_specific_context_layers_follow_the_input_state() {
    let (mut ed, buffer, _) = with_page();
    for name in ["normal-key", "emacs-key"] {
        noop(&mut ed, name);
    }
    ed.define_layer("page/normal", NODE_PRECEDENCE);
    ed.define_layer("page/emacs", NODE_PRECEDENCE);
    ed.bind_key_str("page/normal", "H", "normal-key").unwrap();
    ed.bind_key_str("page/emacs", "l", "emacs-key").unwrap();

    assert_eq!(ran(&key(&mut ed, "l")), "emacs-key");
    assert_eq!(ed.context_layers(buffer), ["page/emacs", "page"]);
    ed.set_evil(true);
    assert_eq!(ed.context_layers(buffer), ["page/normal", "page"]);
    assert_eq!(ran(&key(&mut ed, "H")), "normal-key");
    // `l` is evil's motion again, and it moves point on the page.
    assert_eq!(ran(&key(&mut ed, "l")), "evil-forward-char");
    assert_eq!(ed.point(), 1);
    // Evil's word motion crosses nodes without knowing about them.
    key(&mut ed, "w w");
    assert_eq!(ed.point(), 10);
    assert!(ed.focused(Role::Link).is_some());
}

#[test]
fn tree_edits_on_a_page_keep_the_projection_and_undo_restores_it() {
    let (mut ed, buffer, html) = with_page();
    let link = ed.tree().element_by_id(html, "link").unwrap();
    let revision = ed.buffer(buffer).unwrap().rev();
    ed.set_attribute(link, "class", Some("seen")).unwrap();
    assert_eq!(
        ed.buffer(buffer).unwrap().rev(),
        revision,
        "an attribute that is not content leaves the projection alone"
    );

    ed.set_attribute(link, "hidden", Some("")).unwrap();
    assert_eq!(ed.text(), "Title\none  three\nlast");
    assert!(ed.undo());
    assert_eq!(ed.text(), "Title\none two three\nlast");

    let p = ed.tree().node(link).unwrap().parent().unwrap();
    let added = ed.insert_text_node(p, usize::MAX, "!").unwrap();
    assert_eq!(ed.text(), "Title\none two three!\nlast");
    assert_eq!(ed.position_at(buffer, 19), Position::new(added, 0));
    ed.remove_subtree(link).unwrap();
    assert_eq!(ed.text(), "Title\none  three!\nlast");
    assert!(ed.undo() && ed.undo());
    assert_eq!(ed.text(), "Title\none two three\nlast");
    assert!(ed.redo());
    assert_eq!(ed.text(), "Title\none two three!\nlast");
    assert!(!ed.buffer(buffer).unwrap().is_modified());
}

// spec: core/tree#R40
#[test]
fn a_buffer_with_an_edit_history_cannot_take_a_rendered_form() {
    let mut ed = Editor::new();
    let buffer = ed.current_buffer();
    key(&mut ed, "a");
    assert_eq!(
        ed.attach_document(buffer, &page()).unwrap_err().kind,
        edom_core::EDITED
    );
    assert_eq!(ed.text(), "a");
}

#[test]
fn projections_are_cached_against_the_change_journal() {
    let (mut ed, buffer, html) = with_page();
    let other = ed.create_buffer("other");
    let body = ed.tree().node(html).unwrap().children()[1];
    let first = ed.projection(body).text().as_ptr();
    // Edits elsewhere do not rebuild it.
    ed.switch_to_buffer(other).unwrap();
    key(&mut ed, "x y z");
    assert_eq!(
        ed.projection(body).text().as_ptr(),
        first,
        "the same string"
    );
    // An edit inside does.
    let link = ed.tree().element_by_id(html, "link").unwrap();
    ed.remove_subtree(link).unwrap();
    assert_eq!(ed.projection(body).text(), "Title\none  three\nlast");
    let _ = buffer;
}
