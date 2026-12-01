use std::path::PathBuf;

use crate::model::{Group, Rust, Wire};
use crate::*;

fn root() -> PathBuf {
    edom_test_support::repo_root!()
}

/// The committed bindings are what the catalogue gives: `cargo run -p edom-catalogue`
/// writes them again.
// spec: packages/model#R2
#[test]
fn generated_files_are_current() {
    let root = root();
    let files = generate(&root).unwrap_or_else(|e| panic!("{e}"));
    assert!(files.len() > 10, "{} files", files.len());
    let stale = stale(&root, &files);
    assert!(
        stale.is_empty(),
        "generated files out of date with api/catalogue (run `cargo run -p edom-catalogue`): \
         {stale:?}"
    );
}

/// Every public method of `Ed` is generated from an operation or written by hand where an
/// operation's `(hand ..)` says, with the catalogue's signature; and an operation's `(hand
/// ..)` names a method that is there.
// spec: packages/model#R3
#[test]
fn every_method_of_ed_is_generated_or_named_by_an_operation() {
    let root = root();
    let catalogue = load(&root).unwrap();
    let problems = ed::conformance(&catalogue, &root.join("packages/api/src")).unwrap();
    assert!(problems.is_empty(), "{problems:#?}");
    let hand = ed::hand_methods(&root.join("packages/api/src")).unwrap();
    let forwarded = catalogue
        .operations()
        .filter(|op| matches!(op.rust, Rust::Forward { .. }))
        .count();
    assert!(
        hand.len() > 40 && forwarded > 150,
        "{} by hand, {forwarded} forwarded",
        hand.len()
    );
}

// spec: packages/model#R3
#[test]
fn the_conformance_check_sees_a_method_the_catalogue_does_not_name() {
    let dir = std::env::temp_dir().join(format!("edom-catalogue-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("ed")).unwrap();
    std::fs::write(
        dir.join("ed/text.rs"),
        "impl Ed<'_> {\n    pub fn point(&self) -> usize {\n        0\n    }\n\n    \
         pub fn mark(\n        &self,\n        buffer: BufferId,\n    ) -> usize {\n        0\n    }\n\
         \n    pub(crate) fn hidden(&self) {}\n}\n",
    )
    .unwrap();
    let catalogue = Catalogue {
        groups: vec![Group::read(
            "text",
            "(section (doc \"# Text\"))\n\
             (operation point (doc \"Point.\") (effect pure) (decide none) (answer sync) (wire none)\n\
               (rust (hand \"ed/text.rs\" \"point\") (signature \"(&self) -> u64\")))\n\
             (operation gone (doc \"Gone.\") (effect pure) (decide none) (answer sync) (wire none)\n\
               (rust (hand \"ed/text.rs\" \"gone\") (signature \"(&self)\")))",
        )
        .unwrap()],
    };
    let problems = ed::conformance(&catalogue, &dir).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(
        problems,
        [
            "point: Ed::point is `(&self) -> usize`, the catalogue says `(&self) -> u64`",
            "Ed::mark (ed/text.rs) is in no operation of the catalogue",
            "gone: Ed::gone is not in ed/text.rs",
        ]
    );
}

/// Every operation on the wire is in each binding (the protocol's enums, the Racket
/// encoders, the reference) and has a golden wire form (R79); one left out of `Ed` says why.
// spec: packages/model#R4, packages/model#R79
#[test]
fn every_operation_is_in_every_binding_it_does_not_leave_out() {
    let root = root();
    let catalogue = load(&root).unwrap();
    let files = generate(&root).unwrap();
    let text = |path: &str| {
        files
            .iter()
            .find(|(p, _)| p == path)
            .map(|(_, t)| t.clone())
            .unwrap()
    };
    let rust = text("protocol/src/message/gen.rs");
    let racket = text("lisp/runtime/gen/ops.rkt");
    let reference = text("docs/reference/protocol.md");
    let golden =
        std::fs::read_to_string(root.join("protocol/tests/golden/operations.txt")).unwrap();
    let mut on_wire = 0;
    for op in catalogue.operations() {
        match op.wire {
            Wire::None | Wire::Request | Wire::Notification => continue,
            Wire::Query => {
                assert!(
                    racket.contains(&format!("'{} (list", op.name)),
                    "{}",
                    op.name
                );
                assert!(golden.contains(&format!("(get {}", op.name)), "{}", op.name);
                assert!(rust.contains(&format!("Query::{}", model::camel(&op.name))));
            }
            Wire::Op => {
                assert!(
                    racket.contains(&format!("(define (op-{} ", op.name)),
                    "{}",
                    op.name
                );
                assert!(
                    golden.contains(&format!("(list ({} ", op.name)),
                    "{}",
                    op.name
                );
                assert!(rust.contains(&format!("Op::{}", model::camel(&op.name))));
            }
        }
        on_wire += 1;
        assert!(
            reference.contains(&format!("| `({}", op.name)),
            "{}",
            op.name
        );
        assert!(
            matches!(&op.rust, Rust::None { reason } if !reason.is_empty())
                || op.rust.method().is_some()
        );
    }
    // Version 26 added the query `fboundp` (decision 0184), version 28 `hookp` (decision
    // 0186), version 29 `api-info` (decision 0193).
    assert_eq!(on_wire, 32 + 10, "today's queries and operations");
}

/// The reader holds each form to its fields.
// spec: packages/model#R1
#[test]
fn an_operation_says_everything_rule_one_asks() {
    let ok = "(section (doc \"# S\"))\n\
              (operation char-after (doc \"The character at POS.\")\n\
                (args (pos position)) (returns (or int nil))\n\
                (effect pure) (decide query) (answer sync) (wire query)\n\
                (rust none \"Ed::query\") (since 1))";
    let group = Group::read("text", ok).unwrap();
    let op = &group.sections[0].operations[0];
    assert_eq!(op.args[0].name, "pos");
    assert_eq!(op.returns.as_ref().unwrap().to_string(), "(or int nil)");
    for (bad, why) in [
        (ok.replace("(since 1)", ""), "since when"),
        (ok.replace("(decide query) ", ""), "no (decide"),
        (ok.replace("(effect pure)", "(effect loud)"), "effect loud"),
        (ok.replace("(wire query)", "(wire pigeon)"), "wire pigeon"),
        (
            ok.replace("(wire query)", "(wire request)"),
            "says how it is dispatched",
        ),
        (
            ok.replace("(since 1)", "(dispatch none \"\") (since 1)"),
            "says why",
        ),
        (ok.replace("position", "pos"), "not a type"),
        (ok.replace("\"Ed::query\"", "\"\""), "says why"),
        (
            ok.replace("(since 1)", "(since 1) (colour red)"),
            "unknown field colour",
        ),
        (
            ok.replace("(section (doc \"# S\"))", ""),
            "starts with its (section",
        ),
        (
            ok.replace("(doc \"The character at POS.\")", "(doc \"\")"),
            "line of text",
        ),
    ] {
        let err = Group::read("text", &bad).unwrap_err();
        assert!(err.contains(why), "{why}: {err}");
    }
    let twice = format!("{ok}\n{}", &ok[ok.find("(operation").unwrap()..]);
    let catalogue = Catalogue {
        groups: vec![Group::read("text", &twice).unwrap()],
    };
    assert!(catalogue.check().unwrap_err().contains("defined twice"));
}

#[test]
fn parameters_split_where_nothing_is_nested() {
    let (params, rest) = ed::parameters(
        "(&mut self, f: impl FnOnce(&mut Ed, u8) -> Result<(), E> + Send, m: Map<A, B>) -> X",
    )
    .unwrap();
    assert_eq!(
        params,
        [
            "&mut self",
            "f: impl FnOnce(&mut Ed, u8) -> Result<(), E> + Send",
            "m: Map<A, B>"
        ]
    );
    assert_eq!(rest, "-> X");
    assert_eq!(
        ed::normalize("(\n  &mut self,\n  buffer: BufferId,\n) -> u64"),
        "(&mut self, buffer: BufferId) -> u64"
    );
}

/// Every request and notification a runtime sends says how it reaches the core: the
/// bindings `edom_api::host::dispatch` serves it with, each written by hand where the
/// catalogue says and generated otherwise, or why none does; every query is served.
// spec: packages/model#R87
#[test]
fn every_request_is_dispatched_or_says_why() {
    let root = root();
    let catalogue = load(&root).unwrap();
    let problems = dispatch::conformance(&catalogue, &root.join("packages/api/src"));
    assert!(problems.is_empty(), "{problems:#?}");
    let served = dispatch::served(&catalogue);
    let mut requests = 0;
    for (op, bindings) in &served {
        match bindings {
            Ok(bindings) => assert!(!bindings.is_empty(), "{}", op.name),
            Err(reason) => {
                assert!(!reason.trim().is_empty(), "{}", op.name);
                assert_ne!(op.wire, Wire::Query, "{}", op.name);
            }
        }
        if matches!(op.wire, Wire::Request | Wire::Notification) {
            requests += 1;
        }
    }
    // The protocol's requests and notifications but the handshake, `chain` and `gc-pause`.
    assert_eq!(requests, 33, "today's requests and notifications");
    let generated = dispatch::generate(&catalogue).unwrap();
    for (op, bindings) in &served {
        for binding in bindings.iter().flatten() {
            let ty = model::camel(&binding.name);
            assert!(
                generated.contains(&format!("\"{ty}\"")),
                "{}: {ty}",
                op.name
            );
        }
    }
}

/// `(grants ..)` names kinds of grant, and an operation without one needs what its
/// `decide` implies (decision 0193).
// spec: packages/model#R88
#[test]
fn an_operations_grants_are_its_own_or_its_decides() {
    let form = |extra: &str| {
        format!(
            "(section (doc \"# S\"))\n\
             (operation run (doc \"Run.\") (returns value)\n\
               (effect external) (decide start-program) {extra} (answer sync) (wire request)\n\
               (rust none \"no\") (dispatch none \"no\") (since 4))"
        )
    };
    let group = Group::read("process", &form("")).unwrap();
    assert_eq!(group.sections[0].operations[0].grants(), ["process"]);
    let group = Group::read("process", &form("(grants)")).unwrap();
    assert!(group.sections[0].operations[0].grants().is_empty());
    let group = Group::read("process", &form("(grants file net)")).unwrap();
    assert_eq!(group.sections[0].operations[0].grants(), ["file", "net"]);
    let error = Group::read("process", &form("(grants owner)")).unwrap_err();
    assert!(error.contains("grants: owner"), "{error}");
}
