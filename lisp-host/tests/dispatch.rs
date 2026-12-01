//! Every request a Lisp runtime sends reaches the core through the generated binding,
//! `edom_api::host::dispatch` (spec/packages/model.md#R87, decision 0189): the host makes a
//! request type of `edom_api::dispatch::request` for each, and calls no method of the core
//! itself but those that say for whom and whether it serves a request, or that send the
//! core's side of the protocol.

use std::collections::{BTreeMap, BTreeSet};

use edom_api::dispatch::OPERATIONS;
use edom_test_support::facade::outside_tests;

fn root() -> std::path::PathBuf {
    edom_test_support::repo_root!()
}

/// The code of the file that serves a runtime's requests, without its tests.
fn host_code() -> String {
    let text = std::fs::read_to_string(root().join("lisp-host/src/host.rs")).expect("host.rs");
    outside_tests(&text).join("\n")
}

/// The messages of the protocol a runtime sends that are no operation of the catalogue:
/// the handshake, the chain of the next request and the runtime's own measurements.
const PLUMBING: &[&str] = &["hello", "ready", "chain", "gc-pause", "query"];

/// The methods of the core the host calls itself, and why: none of them is what a request
/// asks the core to do.
const ALLOWED: &[(&str, &str)] = &[
    // For whom a request is made, and in which state of the core it is served.
    (
        "with_chain",
        "the principal and chain a request is dispatched as (principals R57, R66)",
    ),
    (
        "with_principal",
        "the principal a prompt is opened for (SEC-0091)",
    ),
    (
        "set_hook_cause",
        "how deep the hook runs a request causes are (model R64)",
    ),
    (
        "change_summaries_len",
        "after-change-functions' own edits are not reported to them",
    ),
    (
        "truncate_change_summaries",
        "after-change-functions' own edits are not reported to them",
    ),
    // Reads that decide whether, and for whom, a request is served.
    (
        "command_kind",
        "a run-command's depth and an init file's native command",
    ),
    (
        "command_package",
        "the package an owner's command starts a program for",
    ),
    (
        "command",
        "the effect class a command declared, its invokes held to it",
    ),
    (
        "function_info",
        "whether advice would run in the runtime that adds it",
    ),
    (
        "is_lazy_stub",
        "a use-package stub its own package replaces",
    ),
    (
        "lisp_may_define_command",
        "a guarded package defines no command but its own",
    ),
    (
        "guarded_face_problem",
        "a guarded package's face is its own and readable",
    ),
    (
        "package_may_bind",
        "a guarded package binds only in its own keymaps",
    ),
    (
        "is_owner_package",
        "only the owner's init files run commands while loading",
    ),
    (
        "principal_of_package",
        "the principal a package's request is made for",
    ),
    ("lisp_mode_package", "the package a mode's body runs as"),
    (
        "has_lisp_hooks",
        "whether the host still keeps transaction summaries",
    ),
    (
        "lisp_hook_handlers_in",
        "the handlers an after-change run is sent to",
    ),
    (
        "library_approved",
        "only an approved library loads in the owner's runtime",
    ),
    (
        "grants",
        "the grants a brokered file or page request is checked against",
    ),
    (
        "grant_undecided",
        "remote control's eval waits for the owner's answer",
    ),
    (
        "decide",
        "process-start decided for the request before the program starts (R83)",
    ),
    (
        "broker",
        "a brokered file request is made by the host's worker under the broker",
    ),
    // What a run-command is answered with.
    (
        "last_command_value",
        "a native command's value, run-command's answer",
    ),
    (
        "command_result",
        "the buffer's revision and prompt, run-command's answer",
    ),
    // The core's side of the protocol: invokes, answers, loads and the handshake.
    ("buffer", "the buffer an invoke is sent with"),
    ("current_buffer", "the buffer an invoke is sent with"),
    ("focus", "the focus an invoke is sent with"),
    ("principal", "who an invoke of a native call starts as"),
    (
        "evil_lisp_invoked_for",
        "evil's repeat of the command an invoke runs",
    ),
    (
        "take_function_calls",
        "the native calls of this runtime's functions, sent as invokes",
    ),
    (
        "function_answered",
        "a native call answered when its invoke ends",
    ),
    (
        "lisp_command_ended",
        "a Lisp command a key ran has ended: post-command-hook runs",
    ),
    (
        "lisp_read_withdraw",
        "a prompt whose invoke has ended is closed",
    ),
    (
        "lisp_reads_gone_between",
        "the prompts of a runtime that ended are closed",
    ),
    (
        "lisp_runtime_gone",
        "what the core kept for a runtime that ended goes",
    ),
    (
        "lisp_runtime_gone_below",
        "what the core kept for a runtime that ended goes",
    ),
    (
        "lisp_functions_gone",
        "the functions of a runtime that ended go",
    ),
    (
        "take_package_loads",
        "the packages the core asks a runtime to load",
    ),
    (
        "use_packages_init_loaded",
        "the init files have loaded: use-package goes on",
    ),
    (
        "init_settings_loaded",
        "the init files have loaded: their settings are kept",
    ),
    (
        "set_owner_packages",
        "the owner's init files, as the handshake names them",
    ),
    (
        "add_owner_library",
        "an approved library is the owner's from now on (R72)",
    ),
    (
        "set_every_package_owner_for_tests",
        "a host over a test's stream",
    ),
];

/// The methods the host calls on the core's editor (`editor.NAME(` or `ed.NAME(`, across
/// lines), with how often.
fn core_calls(code: &str) -> BTreeMap<String, usize> {
    let mut calls = BTreeMap::new();
    let bytes = code.as_bytes();
    for receiver in ["editor", "ed"] {
        for (i, _) in code.match_indices(receiver) {
            let before = code[..i].chars().next_back();
            if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                continue;
            }
            let mut j = i + receiver.len();
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if bytes.get(j) != Some(&b'.') {
                continue;
            }
            j += 1;
            let start = j;
            while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                j += 1;
            }
            let name = &code[start..j];
            let rest = code[j..].trim_start();
            if !name.is_empty() && (rest.starts_with('(') || rest.starts_with("::<")) {
                *calls.entry(name.to_owned()).or_insert(0) += 1;
            }
        }
    }
    calls
}

/// Every message a runtime sends is an operation the generated binding serves, or says why
/// none does, or is the protocol's own; and the host makes each request type of the
/// binding, so each reaches the core through `dispatch`.
// spec: packages/model#R87
#[test]
fn every_request_the_host_serves_goes_through_dispatch() {
    let message = std::fs::read_to_string(root().join("protocol/src/message.rs")).unwrap();
    let tags: BTreeSet<&str> = message
        .match_indices("\" => LispToCore::")
        .map(|(i, _)| {
            let start = message[..i].rfind('"').unwrap() + 1;
            &message[start..i]
        })
        .collect();
    assert!(tags.len() > 30, "{tags:?}");
    let served: BTreeMap<&str, _> = OPERATIONS.iter().map(|op| (op.operation, op)).collect();
    for tag in &tags {
        if PLUMBING.contains(tag) {
            continue;
        }
        let op = served
            .get(tag)
            .unwrap_or_else(|| panic!("{tag} is no operation of the catalogue"));
        assert!(
            op.wire == "request" || op.wire == "notification",
            "{tag} is a {}",
            op.wire
        );
        assert!(
            !op.types.is_empty() || op.unserved.is_some_and(|why| !why.is_empty()),
            "{tag} is served by nothing and says not why"
        );
    }
    let code = host_code();
    let types: BTreeSet<&str> = OPERATIONS.iter().flat_map(|op| op.types).copied().collect();
    assert!(types.len() > 30, "{types:?}");
    for ty in types {
        assert!(
            code.contains(&format!("req::{ty} {{")),
            "the host never makes the request type {ty}"
        );
    }
    // Every query of the catalogue is a get of the `query` message, served as one.
    assert!(OPERATIONS
        .iter()
        .filter(|op| op.wire == "query")
        .all(|op| !op.types.is_empty()));
}

/// The host calls no method of the core but through `dispatch`, outside the list of what
/// says for whom and whether it serves a request; and each of that list it still calls.
// spec: packages/model#R87
#[test]
fn the_host_calls_the_core_only_through_dispatch_or_says_why() {
    let calls = core_calls(&host_code());
    let allowed: BTreeMap<&str, &str> = ALLOWED.iter().copied().collect();
    let unexplained: Vec<&String> = calls
        .keys()
        .filter(|name| !allowed.contains_key(name.as_str()))
        .collect();
    assert!(
        unexplained.is_empty(),
        "lisp-host/src/host.rs calls the core's {unexplained:?} itself: serve the request \
         through edom_api::host::dispatch (add its binding to api/catalogue), or say why here"
    );
    let unused: Vec<&&str> = allowed
        .keys()
        .filter(|name| !calls.contains_key(**name))
        .collect();
    assert!(
        unused.is_empty(),
        "allowed and no longer called: {unused:?}"
    );
}

/// The scan sees a call split across lines and a call through a closure's `ed`.
#[test]
fn the_scan_sees_calls_across_lines() {
    let calls = core_calls(
        "let a = editor\n    .lisp_advise(x);\nf(|ed| ed.query_mut(b));\nreaded.push(1);\nself.editor_x.y();",
    );
    assert_eq!(
        calls.keys().map(String::as_str).collect::<Vec<_>>(),
        ["lisp_advise", "query_mut"]
    );
}
