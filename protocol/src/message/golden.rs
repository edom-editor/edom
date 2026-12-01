//! The wire form of every query and operation, pinned: `protocol/tests/golden/operations.txt`
//! holds one message per line, as the Rust writer writes it, and
//! `lisp/runtime/tests/operations-golden-test.rkt` builds the same messages with the Racket
//! encoders and must write the same lines. The file was written before the catalogue
//! generated the codecs (decision 0183) and is never rewritten by a test: a change to it is a
//! change of the wire, which needs a protocol version.

use super::*;

/// One sample of every query, and of each optional argument both ways.
pub(super) fn query_samples() -> Vec<Query> {
    vec![
        Query::BufferSubstring { start: 3, end: 9 },
        Query::Point,
        Query::PointMax,
        Query::CharAfter { pos: 4 },
        Query::Rev,
        Query::TextProperty {
            pos: 2,
            name: "face".into(),
        },
        Query::Position,
        Query::PositionAt { pos: 5 },
        Query::OffsetOf {
            node: 14,
            offset: 3,
        },
        Query::Focus,
        Query::Document,
        Query::Node { node: 13 },
        Query::Text { node: 9 },
        Query::ElementById {
            root: 2,
            id: "main".into(),
        },
        Query::Buffers,
        Query::Packages,
        Query::Setting {
            name: "fill-column".into(),
        },
        Query::SettingType {
            name: "display-line-numbers-type".into(),
        },
        Query::MajorMode,
        Query::LibraryApproval {
            path: "/home/me/.edom/elisp/s.el".into(),
        },
        Query::Region,
        Query::Search {
            regexp: "tw\\(o\\)".into(),
            from: 0,
            bound: None,
            backward: false,
        },
        Query::Search {
            regexp: "two".into(),
            from: 17,
            bound: Some(3),
            backward: true,
        },
        Query::LookingAt {
            regexp: "on".into(),
            pos: 0,
        },
        Query::LookingBack {
            regexp: "e".into(),
            pos: 3,
            limit: 0,
        },
        Query::ForwardLine { pos: 4, n: -1 },
        Query::LineEnd { pos: 4 },
        Query::LineNumber { pos: 4 },
        Query::CountLines { start: 0, end: 8 },
        Query::Overlay { id: 3 },
        Query::Elements {
            root: None,
            matching: ElementMatch::Role(vec!["heading".into()]),
            attrs: vec!["id".into()],
            limit: 100,
            after: None,
        },
        Query::Elements {
            root: Some(9),
            matching: ElementMatch::Tag(vec!["a".into(), "button".into()]),
            attrs: Vec::new(),
            limit: 2,
            after: Some(31),
        },
    ]
}

/// One sample of every operation of an `ops` batch, and of each optional argument both ways.
pub(super) fn op_samples() -> Vec<Op> {
    vec![
        Op::Insert {
            pos: 0,
            text: "a \"word\"\n".into(),
        },
        Op::Delete { start: 8, end: 12 },
        Op::SetPoint { pos: 12 },
        Op::SetProp {
            start: 8,
            end: 12,
            name: "face".into(),
            value: Value::Str("bold".into()),
        },
        Op::SetProp {
            start: 8,
            end: 12,
            name: "face".into(),
            value: Value::nil(),
        },
        Op::SetPosition {
            node: NodeRef::Id(14),
            offset: 3,
        },
        Op::SetPosition {
            node: NodeRef::New(0),
            offset: 0,
        },
        Op::InsertNode {
            parent: NodeRef::Id(9),
            index: Some(0),
            content: NodeSpec::Element {
                name: "p".into(),
                attrs: vec![("class".into(), "note".into())],
                children: vec![
                    NodeSpec::Text("see ".into()),
                    NodeSpec::Element {
                        name: "b".into(),
                        attrs: Vec::new(),
                        children: vec![NodeSpec::Text("this".into())],
                    },
                ],
            },
        },
        Op::InsertNode {
            parent: NodeRef::New(0),
            index: None,
            content: NodeSpec::Text("tail".into()),
        },
        Op::RemoveNode {
            node: NodeRef::Id(15),
        },
        Op::MoveNode {
            node: NodeRef::Id(14),
            parent: NodeRef::New(0),
            index: None,
        },
        Op::MoveNode {
            node: NodeRef::New(1),
            parent: NodeRef::Id(2),
            index: Some(2),
        },
        Op::SetAttr {
            node: NodeRef::New(0),
            name: "id".into(),
            value: Some("n".into()),
        },
        Op::SetAttr {
            node: NodeRef::Id(16),
            name: "id".into(),
            value: None,
        },
    ]
}

/// What later versions added, numbered after the first lines so that those keep theirs:
/// version 26's query and requests (decision 0184), version 27's advice (decision 0185),
/// version 28's hooks and services (decision 0186), version 29's `api-info` (decision 0193).
fn later_samples(first: u64) -> Vec<LispToCore> {
    vec![
        LispToCore::Query {
            id: first,
            buffer: 7,
            query: Query::Fboundp {
                name: "magit-get-current-branch".into(),
            },
            invoke: None,
            package: None,
        },
        LispToCore::DefineFunction {
            id: first + 1,
            name: "toy-greet".into(),
            doc: "Greet NAME.".into(),
            source: SourceLoc {
                file: "/home/me/toy.rkt".into(),
                line: 4,
            },
            effect: Effect::Reversible,
            package: Some("/home/me/toy.rkt".into()),
        },
        LispToCore::Call {
            id: first + 2,
            invoke: Some(9),
            function: "toy-greet".into(),
            args: vec![Value::Str("Ada".into()), Value::Int(2)],
            package: None,
        },
        LispToCore::Call {
            id: first + 3,
            invoke: None,
            function: "edom-tally-count".into(),
            args: Vec::new(),
            package: Some("/home/me/.edom/init.rkt".into()),
        },
        LispToCore::Done {
            id: 9,
            result: Ok(Value::List(vec![
                Value::Str("hi".into()),
                Value::Bool(true),
            ])),
        },
        LispToCore::Done {
            id: 10,
            result: Ok(Value::nil()),
        },
        // Version 27 (decision 0185): advice's label and source; without them as before.
        LispToCore::Advise {
            id: first + 4,
            name: "forward-char".into(),
            kind: crate::AdviceKind::Command,
            how: "around".into(),
            handler: 7,
            function: Some("twice".into()),
            package: Some("/home/me/init.rkt".into()),
            depth: -50,
            invoke: None,
            label: Some("loud".into()),
            source: Some("/home/me/init.rkt:4".into()),
        },
        LispToCore::Advise {
            id: first + 5,
            name: "toy-helper".into(),
            kind: crate::AdviceKind::Function,
            how: "before".into(),
            handler: 8,
            function: None,
            package: None,
            depth: 0,
            invoke: None,
            label: None,
            source: None,
        },
        // Version 28 (package model step 8): hooks of the registry and services from Lisp.
        LispToCore::Query {
            id: first + 6,
            buffer: 7,
            query: Query::Hookp {
                name: "tally-counted-functions".into(),
            },
            invoke: None,
            package: None,
        },
        LispToCore::DefineHook {
            id: first + 7,
            name: "toy-done-functions".into(),
            doc: "Run when toy is done, with what it did.".into(),
            args: vec!["what".into()],
            owner_only: false,
            package: Some("/home/me/toy.rkt".into()),
        },
        LispToCore::DefineHook {
            id: first + 8,
            name: "owner-secret-functions".into(),
            doc: "Only for the owner.".into(),
            args: Vec::new(),
            owner_only: true,
            package: None,
        },
        LispToCore::RunHook {
            id: first + 9,
            invoke: Some(9),
            name: "toy-done-functions".into(),
            args: vec![Value::Str("ping".into())],
            package: Some("/home/me/toy.rkt".into()),
        },
        LispToCore::ProvideService {
            id: first + 10,
            service: "annotate".into(),
            function: "toy-annotate".into(),
            package: Some("/home/me/toy.rkt".into()),
        },
        LispToCore::ServiceSet {
            id: first + 11,
            invoke: None,
            service: "mode-name".into(),
            buffer: Some(3),
            value: Value::Str("Toy".into()),
            package: None,
        },
        LispToCore::ServiceSet {
            id: first + 12,
            invoke: Some(9),
            service: "url-keywords".into(),
            buffer: None,
            value: Value::List(vec![Value::List(vec![
                Value::Str("ow".into()),
                Value::Str("https://owl.example/?q=%s".into()),
            ])]),
            package: Some("/home/me/toy.rkt".into()),
        },
        // Version 29 (decision 0193): the catalogue as data.
        LispToCore::Query {
            id: first + 13,
            buffer: 7,
            query: Query::ApiInfo,
            invoke: None,
            package: None,
        },
    ]
}

/// The messages of the golden file: each query in a `query` of buffer 7 and each operation
/// alone in an `ops` batch of buffer 7, numbered from 1 in that order; then the
/// [`later_samples`].
fn messages() -> Vec<LispToCore> {
    let queries = query_samples().into_iter().map(|query| (Some(query), None));
    let ops = op_samples().into_iter().map(|op| (None, Some(op)));
    let first: Vec<LispToCore> = queries
        .chain(ops)
        .zip(1..)
        .map(|((query, op), id)| match (query, op) {
            (Some(query), _) => LispToCore::Query {
                id,
                buffer: 7,
                query,
                invoke: None,
                package: None,
            },
            (_, op) => LispToCore::Ops {
                id,
                invoke: None,
                buffer: 7,
                base: None,
                ops: op.into_iter().collect(),
                package: None,
            },
        })
        .collect();
    let next = first.len() as u64 + 1;
    first.into_iter().chain(later_samples(next)).collect()
}

// spec: packages/model#R79
#[test]
fn every_query_and_operation_keeps_its_wire_form() {
    let path = edom_test_support::manifest_dir!().join("tests/golden/operations.txt");
    let want: String = messages()
        .iter()
        .map(|m| format!("{}\n", m.to_sexp()))
        .collect();
    let have = std::fs::read_to_string(&path).expect("protocol/tests/golden/operations.txt");
    assert_eq!(have, want, "the wire form of a query or operation changed");
    for (line, message) in have.lines().zip(messages()) {
        let datum = Sexp::parse(line).unwrap();
        assert_eq!(LispToCore::from_sexp(&datum).unwrap(), message, "{line}");
    }
}
