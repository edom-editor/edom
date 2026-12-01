//! Protocol version 4 end to end: a control-Lisp package starts `/bin/cat` through the
//! core's process choke point, writes to it, and its callbacks insert what cat prints into
//! the buffer, between commands (docs/design/decisions/process.md).

use std::time::{Duration, Instant};

use edom_core::error_kind;
use edom_integration::{press, press_lisp, repo_root};
use edom_lisp_host::{HostConfig, InvokeOutcome, Session, SessionOutcome};

/// The package of the fixture, as the runtime names it.
const PACKAGE: &str = "tests/integration/fixtures/processes.rkt";

/// A session in which the fixture may run `/bin/cat` (P-16: a Lisp package runs only what
/// the owner granted it).
fn session() -> Session {
    let mut session = ungranted();
    session.editor.grant(
        edom_core::Grant::new(PACKAGE, edom_core::GrantKind::Process, "/bin/cat"),
        true,
    );
    session
}

fn ungranted() -> Session {
    let root = repo_root();
    let mut config = HostConfig::new(&root);
    config.invoke_budget = Duration::from_secs(30);
    config.init_files = vec![
        root.join("lisp/init/main.rkt"),
        root.join("tests/integration/fixtures/processes.rkt"),
    ];
    Session::with_lisp(&config, edom_dist::editor()).expect(
        "the Lisp runtime starts (run inside `nix develop`, after `just build-lisp` and \
         `just fetch-elisp`)",
    )
}

/// Pump until the buffer holds `text`, or fail after ten seconds.
fn pump_until(session: &mut Session, text: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while session.editor.text() != text {
        assert!(
            Instant::now() < deadline,
            "waited for {text:?}, have {:?}",
            session.editor.text()
        );
        session.pump();
        std::thread::sleep(Duration::from_millis(5));
    }
}

// spec: platform/processes#R36, platform/processes#R38
#[test]
fn a_lisp_package_runs_cat_and_its_output_lands_in_the_buffer() {
    let mut session = session();
    assert_eq!(
        session.host().unwrap().protocol(),
        edom_protocol::PROTOCOL_VERSION
    );
    press_lisp(&mut session, "C-c p s");
    assert_eq!(session.host().unwrap().processes().len(), 1);
    press_lisp(&mut session, "C-c p w");
    pump_until(&mut session, "<hello><wörld>");
    press_lisp(&mut session, "C-c p c");
    pump_until(&mut session, "<hello><wörld>[exit]");
    assert!(session.host().unwrap().processes().is_empty());
    // Each callback's edit is an undo step of its own.
    edom_integration::undo(&mut session, 1);
    assert_eq!(session.editor.text(), "<hello><wörld>");
}

/// The fixture is an init file of the owner's: his code holds every program, whichever
/// file asks, with no grant and no question (principals D42, R83). A guarded package
/// without the grant is refused and the owner asked (`lisp-host`'s boundary tests,
/// `core/tests/grants.rs`).
// spec: platform/processes#R18, security/principals#R83
#[test]
fn the_owners_init_file_runs_a_program_with_no_grant() {
    let mut session = ungranted();
    match press(&mut session, "C-c p s") {
        SessionOutcome::Lisp {
            outcome: InvokeOutcome::Done,
            ..
        } => {}
        other => panic!("expected the command to run, got {other:?}"),
    }
    assert_eq!(session.host().unwrap().processes().len(), 1);
    assert!(!session.editor.grant_question_pending());
}

// spec: lisp/runtime#R7, lisp/runtime#R62, security/principals#R6
#[test]
fn describe_key_names_the_package_that_defined_a_command() {
    let mut session = session();
    let key: edom_core::KeySeq = "C-c p s".parse().unwrap();
    let described = session.editor.describe_key(&key).unwrap();
    assert_eq!(described.package.as_deref(), Some(PACKAGE));
    assert!(
        described
            .to_string()
            .ends_with(&format!("by Lisp package {PACKAGE}")),
        "{described}"
    );
    session.pump();
}

// spec: platform/processes#R31, security/principals#R15
#[test]
fn a_command_that_is_not_external_cannot_start_a_program() {
    let mut session = session();
    match press(&mut session, "C-c p x") {
        SessionOutcome::Lisp {
            outcome: InvokeOutcome::Failed(error),
            ..
        } => assert_eq!(error.kind, error_kind::EFFECT_DENIED),
        other => panic!("expected the command to fail, got {other:?}"),
    }
    assert!(session.host().unwrap().processes().is_empty());
}
