//! What protocol version 3 asks of the core (docs/reference/protocol.md §7, docs/design/decisions/protocol-3.md):
//! a command run for a Lisp invocation, a buffer made from Lisp, the list of buffers, and
//! the `elements` query.

use edom_core::{
    error_kind, take_work, BufferId, CommandSpec, Editor, Effect, ElementMatch, Handler, NodeSpec,
    Op, Query, SourceLoc, TxnSource, Value, WireError, ELEMENTS_MAX, ELEMENTS_VISIT_MAX,
    MINIBUFFER_ACTIVE,
};

fn el(name: &str, attrs: &[(&str, &str)], children: Vec<NodeSpec>) -> NodeSpec {
    NodeSpec::Element {
        name: name.to_owned(),
        attrs: attrs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect(),
        children,
    }
}

fn text(content: &str) -> NodeSpec {
    NodeSpec::Text(content.to_owned())
}

/// A buffer that shows `body` as a rendered page.
fn page(ed: &mut Editor, body: NodeSpec) -> BufferId {
    let buffer = ed.create_buffer("page");
    ed.attach_document(buffer, &body).unwrap();
    buffer
}

fn guide() -> NodeSpec {
    el(
        "body",
        &[],
        vec![
            el(
                "h1",
                &[("id", "top"), ("class", "title")],
                vec![text("Guide")],
            ),
            el(
                "p",
                &[],
                vec![
                    text("Intro with a "),
                    el("a", &[("href", "https://e.x/a")], vec![text("link")]),
                    text("."),
                ],
            ),
            el(
                "section",
                &[],
                vec![
                    el("h2", &[("id", "install")], vec![text("Install")]),
                    el("p", &[], vec![text("Run it.")]),
                    el("button", &[], vec![text("Go")]),
                ],
            ),
            el("h2", &[("hidden", "")], vec![text("Unseen")]),
            el("div", &[("role", "heading")], vec![text("Use")]),
        ],
    )
}

fn list(value: &Value) -> &[Value] {
    match value {
        Value::List(items) => items,
        other => panic!("not a list: {other:?}"),
    }
}

fn int(value: &Value) -> u64 {
    match value {
        Value::Int(n) => u64::try_from(*n).unwrap(),
        other => panic!("not an integer: {other:?}"),
    }
}

fn string(value: &Value) -> &str {
    match value {
        Value::Str(s) => s,
        other => panic!("not a string: {other:?}"),
    }
}

/// One item of an `elements` answer.
#[derive(Debug, PartialEq, Eq)]
struct Item {
    id: u64,
    tag: String,
    role: Option<String>,
    start: Option<u64>,
    attrs: Vec<(String, String)>,
}

/// An `elements` answer: the items and the cursor to go on with.
fn elements(
    ed: &mut Editor,
    buffer: BufferId,
    root: Option<u64>,
    matching: ElementMatch,
    attrs: &[&str],
    limit: u64,
    after: Option<u64>,
) -> Result<(Vec<Item>, Option<u64>), WireError> {
    let answer = ed.query(
        buffer,
        &Query::Elements {
            root,
            matching,
            attrs: attrs.iter().map(|name| (*name).to_owned()).collect(),
            limit,
            after,
        },
    )?;
    let [items, next] = list(&answer) else {
        panic!("{answer:?}");
    };
    let items = list(items)
        .iter()
        .map(|item| {
            let [id, tag, role, start, attrs] = list(item) else {
                panic!("{item:?}");
            };
            Item {
                id: int(id),
                tag: string(tag).to_owned(),
                role: (!role.is_nil()).then(|| string(role).to_owned()),
                start: (!start.is_nil()).then(|| int(start)),
                attrs: list(attrs)
                    .iter()
                    .map(|pair| match list(pair) {
                        [name, value] => (string(name).to_owned(), string(value).to_owned()),
                        other => panic!("{other:?}"),
                    })
                    .collect(),
            }
        })
        .collect();
    Ok((items, (!next.is_nil()).then(|| int(next))))
}

fn roles(names: &[&str]) -> ElementMatch {
    ElementMatch::Role(names.iter().map(|name| (*name).to_owned()).collect())
}

fn tags(names: &[&str]) -> ElementMatch {
    ElementMatch::Tag(names.iter().map(|name| (*name).to_owned()).collect())
}

// spec: core/tree#R43
#[test]
fn elements_by_role_come_in_document_order_with_name_attributes_and_text_position() {
    let mut ed = Editor::new();
    let buffer = page(&mut ed, guide());
    let content = ed.buffer(buffer).unwrap().text();
    assert_eq!(
        content,
        "Guide\nIntro with a link.\nInstall\nRun it.\nGo\nUse"
    );
    let at = |needle: &str| Some(content.find(needle).unwrap() as u64);

    // No root: the buffer's document.
    let (items, next) = elements(
        &mut ed,
        buffer,
        None,
        roles(&["heading"]),
        &["id", "class", "nope"],
        100,
        None,
    )
    .unwrap();
    assert_eq!(next, None);
    let seen: Vec<_> = items
        .iter()
        .map(|item| (item.tag.as_str(), item.role.as_deref(), item.start))
        .collect();
    assert_eq!(
        seen,
        [
            ("h1", Some("heading"), at("Guide")),
            ("h2", Some("heading"), at("Install")),
            // Hidden: it has no text in the buffer.
            ("h2", Some("heading"), None),
            // A role attribute counts like a name that implies the role.
            ("div", Some("heading"), at("Use")),
        ]
    );
    // Only the attributes asked for, and only those the element has.
    assert_eq!(
        items[0].attrs,
        [
            ("id".to_owned(), "top".to_owned()),
            ("class".to_owned(), "title".to_owned())
        ]
    );
    assert_eq!(items[1].attrs, [("id".to_owned(), "install".to_owned())]);
    assert!(items[2].attrs.is_empty());
    // The ids are node ids.
    assert_eq!(ed.tree().element_by_id(0, "install"), Some(items[1].id));

    // Several roles at once, and by local name.
    let (items, _) = elements(
        &mut ed,
        buffer,
        None,
        roles(&["link", "button"]),
        &["href"],
        100,
        None,
    )
    .unwrap();
    let seen: Vec<_> = items
        .iter()
        .map(|item| (item.tag.as_str(), item.start))
        .collect();
    assert_eq!(seen, [("a", at("link")), ("button", at("Go"))]);
    assert_eq!(
        items[0].attrs,
        [("href".to_owned(), "https://e.x/a".to_owned())]
    );
    let (items, _) = elements(&mut ed, buffer, None, tags(&["h2", "p"]), &[], 100, None).unwrap();
    let seen: Vec<_> = items.iter().map(|item| item.tag.as_str()).collect();
    assert_eq!(seen, ["p", "h2", "p", "h2"]);
    assert_eq!(items[0].role, None);

    // Below a node: its descendants only, the node itself not among them.
    let section = elements(&mut ed, buffer, None, tags(&["section"]), &[], 1, None)
        .unwrap()
        .0[0]
        .id;
    let (items, next) = elements(
        &mut ed,
        buffer,
        Some(section),
        tags(&["section", "h2", "button"]),
        &[],
        100,
        None,
    )
    .unwrap();
    let seen: Vec<_> = items.iter().map(|item| item.tag.as_str()).collect();
    assert_eq!((seen.as_slice(), next), (["h2", "button"].as_slice(), None));
}

// spec: core/tree#R43
#[test]
fn elements_refuses_what_it_cannot_answer_and_a_plain_buffer_has_none() {
    let mut ed = Editor::new();
    let buffer = page(&mut ed, guide());
    let kind = |result: Result<(Vec<Item>, Option<u64>), WireError>| result.unwrap_err().kind;
    assert_eq!(
        kind(elements(
            &mut ed,
            buffer,
            None,
            roles(&["wizard"]),
            &[],
            10,
            None
        )),
        error_kind::BAD_MESSAGE
    );
    assert_eq!(
        kind(elements(
            &mut ed,
            buffer,
            Some(99_999),
            roles(&["link"]),
            &[],
            10,
            None
        )),
        error_kind::UNKNOWN_NODE
    );
    assert_eq!(
        kind(elements(
            &mut ed,
            buffer,
            None,
            roles(&["link"]),
            &[],
            10,
            Some(99_999)
        )),
        error_kind::UNKNOWN_NODE
    );
    assert_eq!(
        kind(elements(
            &mut ed,
            99_999,
            None,
            roles(&["link"]),
            &[],
            10,
            None
        )),
        error_kind::UNKNOWN_BUFFER
    );
    // A cursor that is not below the root.
    let section = elements(&mut ed, buffer, None, tags(&["section"]), &[], 1, None)
        .unwrap()
        .0[0]
        .id;
    let h1 = ed.tree().element_by_id(0, "top").unwrap();
    assert_eq!(
        kind(elements(
            &mut ed,
            buffer,
            Some(section),
            tags(&["p"]),
            &[],
            10,
            Some(h1)
        )),
        error_kind::OUT_OF_RANGE
    );

    // A buffer of plain text: a document with one leaf, and no element below it.
    let plain = ed.current_buffer();
    assert_eq!(
        elements(&mut ed, plain, None, roles(&["heading"]), &[], 10, None).unwrap(),
        (Vec::new(), None)
    );
    // Asked about a page through another buffer, the elements are found and have no place
    // in that buffer's text.
    let document = ed.buffer_document(buffer).unwrap();
    let (items, _) =
        elements(&mut ed, plain, Some(document), tags(&["h1"]), &[], 10, None).unwrap();
    assert_eq!((items.len(), items[0].start), (1, None));
}

// spec: core/tree#R43
#[test]
fn a_limit_and_a_cursor_page_through_the_elements() {
    let mut ed = Editor::new();
    let buffer = page(&mut ed, guide());
    let all = elements(
        &mut ed,
        buffer,
        None,
        tags(&["h1", "h2", "p", "a"]),
        &[],
        100,
        None,
    )
    .unwrap()
    .0;
    assert_eq!(all.len(), 6);

    for limit in [1, 2, 4] {
        let mut paged = Vec::new();
        let mut after = None;
        let mut queries = 0;
        loop {
            let (items, next) = elements(
                &mut ed,
                buffer,
                None,
                tags(&["h1", "h2", "p", "a"]),
                &[],
                limit,
                after,
            )
            .unwrap();
            assert!(items.len() as u64 <= limit);
            paged.extend(items);
            queries += 1;
            assert!(queries < 20, "the cursor does not advance");
            match next {
                Some(node) => after = Some(node),
                None => break,
            }
        }
        assert_eq!(paged, all, "limit {limit}");
    }
    // A limit of 0 is taken as 1; a cursor at the root starts over.
    let document = ed.buffer_document(buffer).unwrap();
    let (items, next) = elements(
        &mut ed,
        buffer,
        None,
        tags(&["h1", "h2"]),
        &[],
        0,
        Some(document),
    )
    .unwrap();
    assert_eq!(items, all[..1]);
    assert!(next.is_some());
}

// spec: core/tree#R43
#[test]
fn a_page_of_a_hundred_thousand_nodes_is_answered_in_bounded_slices() {
    // 40,000 paragraphs of one text leaf each, a heading before every 100th, an anchor in
    // every one: more than 120,000 nodes.
    let paragraphs = 40_000;
    let mut children = Vec::new();
    for n in 0..paragraphs {
        if n % 100 == 0 {
            children.push(el("h2", &[], vec![text(&format!("Part {n}"))]));
        }
        children.push(el(
            "p",
            &[],
            vec![el("a", &[("href", "x")], vec![text("item")])],
        ));
    }
    let mut ed = Editor::new();
    let buffer = page(&mut ed, el("body", &[], children));
    assert!(ed.tree().len() > 120_000);

    // Many matches: the limit bounds the reply, whatever was asked for.
    take_work();
    let (links, next) = elements(
        &mut ed,
        buffer,
        None,
        roles(&["link"]),
        &["href"],
        1_000_000,
        None,
    )
    .unwrap();
    assert_eq!(links.len(), ELEMENTS_MAX);
    assert!(next.is_some());
    assert!(take_work().nodes_walked < 10 * ELEMENTS_MAX as u64);

    // Few matches: the walk stops after a bounded number of nodes and hands back a cursor,
    // so no one query visits the whole page. All of them together find every heading once.
    let mut headings = Vec::new();
    let mut after = None;
    let mut queries = 0;
    loop {
        take_work();
        let (items, next) =
            elements(&mut ed, buffer, None, roles(&["heading"]), &[], 1000, after).unwrap();
        let walked = take_work().nodes_walked;
        assert!(
            walked <= ELEMENTS_VISIT_MAX as u64 + 8,
            "one query walked {walked} nodes"
        );
        headings.extend(items);
        queries += 1;
        match next {
            Some(node) => after = Some(node),
            None => break,
        }
    }
    assert_eq!(headings.len(), paragraphs / 100);
    assert!((3..=4).contains(&queries), "{queries} queries");
    let starts: Vec<_> = headings.iter().map(|item| item.start.unwrap()).collect();
    assert!(starts.windows(2).all(|pair| pair[0] < pair[1]));
    let content = ed.buffer(buffer).unwrap().text();
    let last = headings.last().unwrap().start.unwrap() as usize;
    assert!(content
        .chars()
        .skip(last)
        .collect::<String>()
        .starts_with("Part 39900"));
}

// ----- run-command ---------------------------------------------------------------------------

const OUTER: &str = "outer";

fn insert(ed: &mut Editor, buffer: BufferId, invoke: u64, pos: u64, text: &str) {
    ed.apply_batch(
        buffer,
        &[Op::Insert {
            pos,
            text: text.to_owned(),
        }],
        TxnSource::Lisp,
        Some(invoke),
        None,
    )
    .unwrap();
}

#[test]
fn a_command_run_for_an_invoke_joins_that_invokes_undo_step() {
    let mut ed = Editor::new();
    let buffer = ed.current_buffer();
    for c in "ab".chars() {
        ed.handle_key(edom_core::KeyChord::char(c));
    }
    let steps = ed.undo_tree().len();

    // What a Lisp command does: a batch, a native command, another batch.
    insert(&mut ed, buffer, 7, 2, "c");
    let ran = ed.run_command_for_invoke(
        7,
        (OUTER, Effect::Reversible),
        buffer,
        "newline",
        Some(2),
        Vec::new(),
    );
    assert_eq!(ran, Ok(None));
    assert_eq!(ed.text(), "abc\n\n");
    insert(&mut ed, buffer, 7, 5, "d");
    assert_eq!(ed.text(), "abc\n\nd");
    assert_eq!(ed.undo_tree().len(), steps + 1, "one undo step");
    assert_eq!(
        ed.command_result(buffer),
        Value::List(vec![
            Value::Int(ed.buffer(buffer).unwrap().rev() as i64),
            Value::Bool(false)
        ])
    );

    assert!(ed.undo());
    assert_eq!(ed.text(), "ab");
    assert!(ed.redo());
    assert_eq!(ed.text(), "abc\n\nd");

    // A native command a key runs afterwards is a step of its own again.
    ed.handle_key("RET".parse::<edom_core::KeySeq>().unwrap().chords()[0]);
    assert_eq!(ed.undo_tree().len(), steps + 2);
    assert!(ed.undo());
    assert_eq!(ed.text(), "abc\n\nd");
}

#[test]
fn a_command_may_run_only_what_its_effect_class_permits() {
    let mut ed = Editor::new();
    let buffer = ed.current_buffer();
    ed.handle_key(edom_core::KeyChord::char('x'));
    let logged = ed.log().len();
    let run = |ed: &mut Editor, caller: Effect, name: &str| {
        ed.run_command_for_invoke(3, (OUTER, caller), buffer, name, None, Vec::new())
    };

    // newline is reversible, forward-char local, save-buffer external.
    for (caller, name) in [
        (Effect::Pure, "forward-char"),
        (Effect::Local, "newline"),
        (Effect::Reversible, "save-buffer"),
    ] {
        let error = run(&mut ed, caller, name).unwrap_err();
        assert_eq!(error.kind, error_kind::EFFECT_DENIED, "{caller} {name}");
        assert!(
            error.message.contains(OUTER) && error.message.contains(name),
            "{error}"
        );
    }
    assert_eq!((ed.text(), ed.log().len()), ("x".to_owned(), logged));

    // The same class and anything weaker are allowed.
    assert_eq!(run(&mut ed, Effect::Local, "backward-char"), Ok(None));
    assert_eq!(ed.point(), 0);
    assert_eq!(run(&mut ed, Effect::External, "forward-char"), Ok(None));
    assert_eq!(run(&mut ed, Effect::Reversible, "newline"), Ok(None));
    assert_eq!(ed.text(), "x\n");
}

#[test]
fn run_command_refusals_and_failures_are_errors_and_a_lisp_command_is_handed_back() {
    let mut ed = Editor::new();
    let buffer = ed.current_buffer();
    let other = ed.create_buffer("other");
    let run = |ed: &mut Editor, buffer: BufferId, name: &str, args: Vec<Value>| {
        ed.run_command_for_invoke(3, (OUTER, Effect::External), buffer, name, None, args)
    };
    assert_eq!(
        run(&mut ed, buffer, "no-such-command", Vec::new())
            .unwrap_err()
            .kind,
        error_kind::UNKNOWN_COMMAND
    );
    // Another buffer is made current for the command, and the old one again after (decision
    // 0122).
    let here = ed.current_buffer();
    assert!(run(&mut ed, other, "newline", Vec::new()).is_ok());
    assert_eq!(ed.buffer(other).unwrap().text(), "\n");
    assert_eq!(ed.current_buffer(), here);
    assert_eq!(
        run(&mut ed, 99_999, "newline", Vec::new())
            .unwrap_err()
            .kind,
        error_kind::UNKNOWN_BUFFER
    );
    // The command's own failure is the error.
    let error = run(
        &mut ed,
        buffer,
        "kill-buffer",
        vec![Value::Str("nope".into())],
    )
    .unwrap_err();
    assert!(error.message.contains("No buffer named nope"), "{error}");

    // A command of the Lisp side is not run here: the caller dispatches it.
    ed.define_command_with(
        CommandSpec {
            name: "lispy".into(),
            effect: Effect::Reversible,
            doc: String::new(),
            source: SourceLoc {
                file: "x.rkt".into(),
                line: 1,
            },
        },
        Handler::Remote,
    );
    let invocation = run(&mut ed, buffer, "lispy", vec![Value::Int(4)])
        .unwrap()
        .expect("a remote invocation");
    assert_eq!(
        (
            invocation.command.as_str(),
            invocation.buffer,
            &invocation.args
        ),
        ("lispy", buffer, &vec![Value::Int(4)])
    );
}

#[test]
fn a_command_that_prompts_opens_its_prompt_and_returns_at_once() {
    let mut ed = Editor::new();
    let buffer = ed.current_buffer();
    let ran = ed.run_command_for_invoke(
        3,
        (OUTER, Effect::Local),
        buffer,
        "switch-to-buffer",
        None,
        Vec::new(),
    );
    assert_eq!(ran, Ok(None));
    let prompt = ed.minibuffer().expect("the prompt is open");
    assert_eq!(prompt.prompt(), "Switch to buffer: ");
    assert_eq!(
        ed.command_result(buffer),
        Value::List(vec![
            Value::Int(ed.buffer(buffer).unwrap().rev() as i64),
            Value::Bool(true)
        ])
    );
    // The minibuffer is current now, so the invocation's buffer is not.
    let again = ed.run_command_for_invoke(
        3,
        (OUTER, Effect::Local),
        buffer,
        "forward-char",
        None,
        Vec::new(),
    );
    assert_eq!(again.unwrap_err().kind, error_kind::NOT_CURRENT);
    // Accepting a prompt runs whatever the prompt is for, so it is held to the strongest
    // class: a local command cannot press RET in a prompt it did not answer for.
    let minibuffer = ed.current_buffer();
    let accept = ed.run_command_for_invoke(
        3,
        (OUTER, Effect::Reversible),
        minibuffer,
        "exit-minibuffer",
        None,
        Vec::new(),
    );
    assert_eq!(accept.unwrap_err().kind, error_kind::EFFECT_DENIED);
    assert!(ed.minibuffer().is_some());
    assert!(ed.abort_prompt());
    assert_eq!(ed.current_buffer(), buffer);
}

// ----- buffers -------------------------------------------------------------------------------

fn buffers(ed: &mut Editor) -> Vec<(u64, String)> {
    let current = ed.current_buffer();
    let answer = ed.query(current, &Query::Buffers).unwrap();
    list(&answer)
        .iter()
        .map(|pair| match list(pair) {
            [id, name] => (int(id), string(name).to_owned()),
            other => panic!("{other:?}"),
        })
        .collect()
}

#[test]
fn a_new_buffer_gets_a_name_of_its_own_and_its_text_and_can_be_shown() {
    let mut ed = Editor::new();
    let scratch = ed.current_buffer();
    let steps = ed.undo_tree().len();

    let (first, name) = ed
        .create_named_buffer("*outline*", "Guide\nUse\n", false)
        .unwrap();
    assert_eq!(name, "*outline*");
    assert_eq!(ed.buffer(first).unwrap().text(), "Guide\nUse\n");
    assert_eq!(ed.current_buffer(), scratch, "not shown unless asked");
    assert_eq!(ed.buffer_workspace(first), Some(ed.current_workspace()));
    assert!(ed.buffer_file(first).is_none());

    let (second, name) = ed.create_named_buffer("*outline*", "", true).unwrap();
    assert_eq!(name, "*outline*<2>");
    assert_eq!(ed.current_buffer(), second);
    assert_eq!(ed.window_buffer(ed.selected_window()), Some(second));
    let (third, name) = ed.create_named_buffer("*outline*", "", false).unwrap();
    assert_eq!(name, "*outline*<3>");
    assert_eq!(ed.unique_buffer_name("fresh"), "fresh");

    // Making a buffer is not a transaction.
    assert_eq!(ed.undo_tree().len(), steps);
    assert_eq!(
        buffers(&mut ed),
        [
            (scratch, "*scratch*".to_owned()),
            (first, "*outline*".to_owned()),
            (second, "*outline*<2>".to_owned()),
            (third, "*outline*<3>".to_owned()),
        ]
    );
    assert_eq!(
        ed.create_named_buffer("", "", false).unwrap_err().kind,
        error_kind::BAD_MESSAGE
    );

    // While a prompt is open a buffer cannot be shown, and then none is made; the
    // minibuffer is not in the list.
    ed.run_command("execute-extended-command", None);
    assert!(ed.minibuffer().is_some());
    let count = ed.buffers().len();
    assert_eq!(
        ed.create_named_buffer("late", "", true).unwrap_err().kind,
        MINIBUFFER_ACTIVE
    );
    assert_eq!(ed.buffers().len(), count);
    assert_eq!(buffers(&mut ed).len(), 4);
    ed.create_named_buffer("late", "", false).unwrap();
    assert_eq!(buffers(&mut ed).len(), 5);
}

#[test]
fn run_command_covers_switching_to_a_buffer_and_killing_one() {
    let mut ed = Editor::new();
    let scratch = ed.current_buffer();
    let (notes, _) = ed.create_named_buffer("notes", "n", false).unwrap();
    let run = |ed: &mut Editor, name: &str, args: Vec<Value>| {
        let buffer = ed.current_buffer();
        ed.run_command_for_invoke(3, (OUTER, Effect::Local), buffer, name, None, args)
    };

    // By id and by name, without a prompt.
    assert_eq!(
        run(&mut ed, "switch-to-buffer", vec![Value::Int(notes as i64)]),
        Ok(None)
    );
    assert_eq!(ed.current_buffer(), notes);
    assert!(ed.minibuffer().is_none());
    assert_eq!(
        run(
            &mut ed,
            "switch-to-buffer",
            vec![Value::Str("*scratch*".into())]
        ),
        Ok(None)
    );
    assert_eq!(ed.current_buffer(), scratch);
    assert_eq!(
        run(&mut ed, "switch-to-buffer", vec![Value::Int(99_999)])
            .unwrap_err()
            .kind,
        error_kind::UNKNOWN_BUFFER
    );
    assert!(run(&mut ed, "switch-to-buffer", vec![Value::Bool(true)]).is_err());

    // kill-buffer takes a name; a buffer that visits no file is removed without a question.
    assert_eq!(
        run(&mut ed, "kill-buffer", vec![Value::Str("notes".into())]),
        Ok(None)
    );
    assert!(ed.buffer(notes).is_none());
    assert!(ed.minibuffer().is_none());
}
