//! Remote control (decision 0070, docs/reference/remote-control.md), end to end with the real Racket
//! runtime: a client on the socket, authenticated by the token, as the principal
//! `remote-control`. Off by default; queries and local commands work; external commands
//! wait for the owner; Lisp it sends runs under its own grants; everything is logged and
//! undone like any edit; the token is new at every start.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use edom_core::{
    remote_control_call, remote_control_send, remote_json as json, Command, Effect,
    RemoteJson as Json, Value, REMOTE_CONTROL_LOG, REMOTE_CONTROL_SOCKET, REMOTE_CONTROL_TOKEN,
};
use edom_integration::{lisp_session, press, type_text, undo, TempDir};
use edom_lisp_host::Session;

const WAIT: Duration = Duration::from_secs(60);

/// A session with Lisp, listening in a private directory below `tmp`, with reads on: the
/// API as it was up to version 3.
fn listening(tmp: &TempDir) -> (Session, PathBuf) {
    let (mut session, dir) = listening_actions_only(tmp);
    set_reads(&mut session, true);
    (session, dir)
}

/// A session with Lisp, listening in a private directory below `tmp`, as remote control is
/// by default: actions only (SEC-0104).
fn listening_actions_only(tmp: &TempDir) -> (Session, PathBuf) {
    let mut session = lisp_session();
    // Where remote control's programs with no directory run: trusted (broker D47).
    session
        .editor
        .trust_directory(&std::env::current_dir().unwrap(), false)
        .unwrap();
    let dir = tmp.path().join("c");
    session.editor.set_remote_control_dir(Some(dir.clone()));
    session
        .editor
        .set_setting("remote-control-mode", Value::Bool(true))
        .unwrap();
    assert!(session.editor.remote_control_socket().is_some());
    assert!(!session.editor.remote_control_reads(), "off by default");
    (session, dir)
}

/// The owner sets `remote-control-reads`.
fn set_reads(session: &mut Session, on: bool) {
    session
        .editor
        .package_set("remote-control", "reads", Value::Bool(on))
        .unwrap();
    assert_eq!(session.editor.remote_control_reads(), on);
}

/// Send a request on a thread and pump the session until it is answered.
fn call(session: &mut Session, dir: &Path, method: &str, params: Json) -> Json {
    let answer = start_request(dir, method, params);
    wait(session, &answer)
}

fn start_request(dir: &Path, method: &str, params: Json) -> Receiver<Result<Json, String>> {
    let (send, receive) = channel();
    let dir = dir.to_owned();
    let method = method.to_owned();
    std::thread::spawn(move || {
        let _ = send.send(remote_control_call(&dir, &method, params, WAIT));
    });
    receive
}

fn wait(session: &mut Session, answer: &Receiver<Result<Json, String>>) -> Json {
    let deadline = Instant::now() + WAIT;
    loop {
        session.pump();
        if let Ok(answer) = answer.try_recv() {
            return answer.expect("an answer");
        }
        assert!(Instant::now() < deadline, "no answer");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Pump until `done` holds.
fn pump_until(session: &mut Session, mut done: impl FnMut(&Session) -> bool) {
    let deadline = Instant::now() + WAIT;
    while !done(session) {
        session.pump();
        assert!(Instant::now() < deadline, "never happened");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn ok(answer: &Json) -> &Json {
    assert_eq!(answer["ok"], json!(true), "{answer}");
    &answer["result"]
}

fn error_kind(answer: &Json) -> String {
    assert_eq!(answer["ok"], json!(false), "{answer}");
    answer["error"]["kind"].as_str().unwrap_or("").to_owned()
}

fn scratch(session: &mut Session, text: &str) {
    let id = session.editor.create_buffer("*rc*");
    session.editor.switch_to_buffer(id).unwrap();
    type_text(session, text);
}

fn define_external(session: &mut Session) {
    session.editor.define_command(
        Command::new(
            "test-external",
            Effect::External,
            "An external command of the tests.",
            edom_core::here!(),
        )
        .run(|ed, _| {
            ed.set_message("test-external ran");
            Ok(())
        }),
    );
}

// spec: packages/remote-control#R1, packages/remote-control#R2, packages/remote-control#R3
// spec: packages/remote-control#R4, platform/remote-control#R1, platform/remote-control#R6
#[test]
fn off_by_default_nothing_listens() {
    let tmp = TempDir::new("rc-off");
    let dir = tmp.path().join("c");
    let mut session = Session::headless(edom_dist::editor());
    // The package is off by default (decision 0128), as an init file's
    // (use-package remote-control) turns it on; on, it does not listen until told to.
    assert!(!session.editor.package_enabled("remote-control"));
    session.editor.package_enable("remote-control").unwrap();
    session.editor.set_remote_control_dir(Some(dir.clone()));
    session.pump();
    assert_eq!(
        session.editor.setting_value("remote-control-mode"),
        Some(Value::Bool(false))
    );
    assert!(session.editor.remote_control_socket().is_none());
    assert!(!dir.join(REMOTE_CONTROL_SOCKET).exists());
    assert!(!dir.join(REMOTE_CONTROL_TOKEN).exists());
    // On, then off again: the socket and the token go.
    session
        .editor
        .set_setting("remote-control-mode", Value::Bool(true))
        .unwrap();
    assert!(dir.join(REMOTE_CONTROL_SOCKET).exists());
    session
        .editor
        .set_setting("remote-control-mode", Value::Bool(false))
        .unwrap();
    assert!(!dir.join(REMOTE_CONTROL_SOCKET).exists());
    assert!(!dir.join(REMOTE_CONTROL_TOKEN).exists());
    // Disabling the package stops it too.
    session
        .editor
        .set_setting("remote-control-mode", Value::Bool(true))
        .unwrap();
    session.editor.package_disable("remote-control").unwrap();
    assert!(session.editor.remote_control_socket().is_none());
}

// spec: platform/remote-control#R3, platform/remote-control#R5
#[test]
fn the_directory_and_token_are_private_and_the_token_changes_on_restart() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = TempDir::new("rc-tok");
    let dir = tmp.path().join("c");
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let token = |dir: &Path| std::fs::read_to_string(dir.join(REMOTE_CONTROL_TOKEN)).unwrap();
    let mut first = Session::headless(edom_dist::editor());
    // The package is off by default (decision 0128), as an init file's
    // (use-package remote-control) turns it on.
    first.editor.package_enable("remote-control").unwrap();
    first.editor.set_remote_control_dir(Some(dir.clone()));
    first
        .editor
        .set_setting("remote-control-mode", Value::Bool(true))
        .unwrap();
    assert_eq!(mode(&dir), 0o700);
    assert_eq!(mode(&dir.join(REMOTE_CONTROL_TOKEN)), 0o600);
    let one = token(&dir);
    assert_eq!(one.trim().len(), 64);
    drop(first);
    let mut second = Session::headless(edom_dist::editor());
    // The package is off by default (decision 0128), as an init file's
    // (use-package remote-control) turns it on.
    second.editor.package_enable("remote-control").unwrap();
    second.editor.set_remote_control_dir(Some(dir.clone()));
    second
        .editor
        .set_setting("remote-control-mode", Value::Bool(true))
        .unwrap();
    let two = token(&dir);
    assert_ne!(one, two, "a new token at every start");
    // The old token is refused.
    let line = json!({"id": 1, "token": one.trim(), "method": "version"}).to_string();
    let socket = dir.join(REMOTE_CONTROL_SOCKET);
    let (send, answer) = channel();
    std::thread::spawn(move || {
        let _ = send.send(remote_control_send(&socket, &line, WAIT));
    });
    let answer = wait(&mut second, &answer);
    assert_eq!(error_kind(&answer), "unauthorized");
    // A directory others may enter is refused.
    let open = tmp.path().join("open");
    std::fs::create_dir(&open).unwrap();
    std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut third = Session::headless(edom_dist::editor());
    // The package is off by default (decision 0128), as an init file's
    // (use-package remote-control) turns it on.
    third.editor.package_enable("remote-control").unwrap();
    third.editor.set_remote_control_dir(Some(open.clone()));
    let refused = third
        .editor
        .set_setting("remote-control-mode", Value::Bool(true));
    assert!(refused.is_err());
    assert!(!open.join(REMOTE_CONTROL_SOCKET).exists());
}

// spec: platform/remote-control#R12, platform/remote-control#R13, platform/remote-control#R14
// spec: platform/remote-control#R15
#[test]
fn a_bad_or_missing_token_is_refused_and_logged() {
    let tmp = TempDir::new("rc-bad");
    let mut session = Session::headless(edom_dist::editor());
    // The package is off by default (decision 0128), as an init file's
    // (use-package remote-control) turns it on.
    session.editor.package_enable("remote-control").unwrap();
    let dir = tmp.path().join("c");
    session.editor.set_remote_control_dir(Some(dir.clone()));
    session
        .editor
        .set_setting("remote-control-mode", Value::Bool(true))
        .unwrap();
    let socket = dir.join(REMOTE_CONTROL_SOCKET);
    for line in [
        r#"{"id":1,"method":"query","params":{"name":"buffers"}}"#.to_owned(),
        r#"{"id":2,"token":"0000","method":"query","params":{"name":"buffers"}}"#.to_owned(),
        format!(
            r#"{{"id":3,"token":"{}","method":"version"}}"#,
            "a".repeat(64)
        ),
    ] {
        let answer = remote_control_send(&socket, &line, WAIT).unwrap();
        assert_eq!(error_kind(&answer), "unauthorized", "{line}");
    }
    pump_until(&mut session, |s| {
        s.editor
            .remote_control_log_text()
            .matches("unauthorized")
            .count()
            == 3
    });
    let log = session.editor.remote_control_log_text();
    assert!(log.contains("query"), "{log}");
    assert!(
        !log.contains("0000"),
        "the token given is not logged: {log}"
    );
    // The right token is taken.
    let answer = call(&mut session, &dir, "version", json!({}));
    assert_eq!(ok(&answer)["api"], json!(edom_core::REMOTE_CONTROL_API));
}

// spec: platform/remote-control#R22, platform/remote-control#R28, platform/remote-control#R35
// spec: platform/remote-control#R50, platform/remote-control#R63
#[test]
fn queries_and_local_commands_work_and_are_undone_and_logged() {
    let tmp = TempDir::new("rc-run");
    let (mut session, dir) = listening(&tmp);
    scratch(&mut session, "hello world");
    let buffers = call(&mut session, &dir, "query", json!({"name": "buffers"}));
    let current: Vec<&Json> = ok(&buffers)
        .as_array()
        .unwrap()
        .iter()
        .filter(|b| b["current"] == json!(true))
        .collect();
    assert_eq!(current[0]["name"], json!("*rc*"));
    let buffer = call(&mut session, &dir, "query", json!({"name": "buffer"}));
    assert_eq!(ok(&buffer)["text"], json!("hello world"));
    assert_eq!(ok(&buffer)["point"], json!(11));
    let commands = call(&mut session, &dir, "query", json!({"name": "commands"}));
    assert!(ok(&commands)
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["name"] == json!("upcase-word-at-point") && c["effect"].is_string()));
    let setting = call(
        &mut session,
        &dir,
        "query",
        json!({"name": "setting", "setting": "remote-control-mode"}),
    );
    assert_eq!(ok(&setting)["value"], json!(true));
    for name in ["settings", "packages"] {
        let answer = call(&mut session, &dir, "query", json!({"name": name}));
        assert!(ok(&answer).is_array(), "{name}");
    }
    let key = call(
        &mut session,
        &dir,
        "query",
        json!({"name": "describe-key", "key": "C-c u"}),
    );
    assert_eq!(ok(&key)["command"], json!("upcase-word-at-point"));
    let unknown = call(&mut session, &dir, "query", json!({"name": "frob"}));
    assert_eq!(error_kind(&unknown), "unknown-query");

    // A native command, then a Lisp one, as M-x runs them.
    let ran = call(
        &mut session,
        &dir,
        "run",
        json!({"command": "backward-char", "prefix": 5}),
    );
    assert_eq!(ok(&ran)["buffer"], json!("*rc*"));
    let ran = call(
        &mut session,
        &dir,
        "run",
        json!({"command": "upcase-word-at-point"}),
    );
    ok(&ran);
    assert_eq!(session.editor.text(), "hello WORLD");
    // Keys, as typed.
    let typed = call(&mut session, &dir, "keys", json!({"keys": "C-e ! !"}));
    ok(&typed);
    assert_eq!(session.editor.text(), "hello WORLD!!");
    // The owner undoes what the client did, as any edit.
    // Each key typed is its own step, as in Emacs a command is.
    undo(&mut session, 2);
    assert_eq!(session.editor.text(), "hello WORLD");
    undo(&mut session, 1);
    assert_eq!(session.editor.text(), "hello world");

    let unknown = call(&mut session, &dir, "run", json!({"command": "no-such"}));
    assert_eq!(error_kind(&unknown), "unknown-command");
    // What evaluates as the owner is never run for a client.
    let eval = call(
        &mut session,
        &dir,
        "run",
        json!({"command": "eval-expression", "args": ["(+ 1 1)"]}),
    );
    assert_eq!(error_kind(&eval), "not-allowed");
    // By the command's property, not its name (SEC-0088): a command of any class that
    // evaluates what it is given.
    session.editor.define_command(
        Command::new(
            "test-evaluator",
            Effect::Local,
            "Evaluates what it is given, as the owner.",
            edom_core::here!(),
        )
        .evaluates()
        .run(|ed, _| {
            ed.set_message("test-evaluator ran");
            Ok(())
        }),
    );
    let evaluator = call(
        &mut session,
        &dir,
        "run",
        json!({"command": "test-evaluator"}),
    );
    assert_eq!(error_kind(&evaluator), "not-allowed");
    assert_ne!(session.editor.message(), Some("test-evaluator ran"));
    let log = session.editor.remote_control_log_text();
    for needle in [
        "query",
        "buffers",
        "run",
        "upcase-word-at-point",
        "keys",
        "(3 keys)",
        "not-allowed",
    ] {
        assert!(log.contains(needle), "{needle} in {log}");
    }
    // What was typed is not written down (SEC-0097).
    assert!(!log.contains("C-e ! !"), "{log}");
    assert!(session.editor.find_buffer(REMOTE_CONTROL_LOG).is_some());
}

/// Once the last window closed (the shell says so as it quits, or when no frame is left), a
/// question is refused `no-window` at once rather than waiting its 60 s (remote-control
/// R30).
#[test]
// spec: platform/remote-control#R30
fn a_question_after_the_last_window_closed_is_refused_at_once() {
    let tmp = TempDir::new("rc-down");
    let (mut session, dir) = listening(&tmp);
    define_external(&mut session);
    scratch(&mut session, "");
    session.editor.set_remote_control_window(true);
    session.editor.set_remote_control_window(false);
    let answer = call(
        &mut session,
        &dir,
        "run",
        json!({"command": "test-external"}),
    );
    assert_eq!(error_kind(&answer), "no-window");
    assert!(session.editor.minibuffer().is_none(), "nothing asked");
}

/// Through the socket: remote control's `command` grant, decided by `Editor::decide`, is a
/// handle on the command as the file that defined it when the grant was first used; the
/// same name another file defines later is not covered, and the request that runs it needs
/// the owner's yes (here refused at once: no window to ask in) (spec/platform/
/// remote-control.md#R127, D39; principals R90).
// spec: platform/remote-control#R127, security/principals#R90
#[test]
fn a_command_grant_is_a_handle_on_its_definition_through_the_socket() {
    let tmp = TempDir::new("rc-grant-handle");
    let (mut session, dir) = listening(&tmp);
    scratch(&mut session, "");
    session.editor.set_remote_control_window(true);
    session.editor.set_remote_control_window(false);
    let define = |session: &mut Session, file: &str| {
        session.editor.define_lisp_command(
            edom_core::CommandSpec {
                name: "rc-granted-cmd".into(),
                effect: Effect::External,
                doc: String::new(),
                source: edom_core::SourceLoc {
                    file: file.into(),
                    line: 1,
                },
            },
            file.into(),
        );
    };
    define(&mut session, "a.rkt");
    // Not granted: the owner would be asked.
    let asked = call(
        &mut session,
        &dir,
        "run",
        json!({"command": "rc-granted-cmd"}),
    );
    assert_eq!(error_kind(&asked), "no-window", "{asked}");
    session.editor.grant(
        edom_core::Grant::new(
            edom_core::REMOTE_CONTROL,
            edom_core::GrantKind::Command,
            "rc-granted-cmd",
        ),
        true,
    );
    // Granted: it is run, asking nobody (the runtime knows no such command, which is
    // another refusal than the owner's).
    let ran = call(
        &mut session,
        &dir,
        "run",
        json!({"command": "rc-granted-cmd"}),
    );
    assert_ne!(ran["error"]["kind"], json!("no-window"), "{ran}");
    // Another file defines the name: the grant does not follow it.
    define(&mut session, "b.rkt");
    let again = call(
        &mut session,
        &dir,
        "run",
        json!({"command": "rc-granted-cmd"}),
    );
    assert_eq!(error_kind(&again), "no-window", "{again}");
}

// spec: packages/remote-control#R5, platform/remote-control#R28, platform/remote-control#R30
// spec: platform/remote-control#R33, security/principals#R20
#[test]
fn an_external_command_waits_for_the_owner() {
    let tmp = TempDir::new("rc-ext");
    let (mut session, dir) = listening(&tmp);
    define_external(&mut session);
    scratch(&mut session, "");
    // No window: refused at once.
    let answer = call(
        &mut session,
        &dir,
        "run",
        json!({"command": "test-external"}),
    );
    assert_eq!(error_kind(&answer), "no-window");
    session.editor.set_remote_control_window(true);

    // Declined.
    let pending = start_request(&dir, "run", json!({"command": "test-external"}));
    pump_until(&mut session, |s| s.editor.minibuffer().is_some());
    let question = session.editor.minibuffer().unwrap().prompt().to_owned();
    assert!(question.contains("test-external"), "{question}");
    // Asked each time: no `always` (SEC-0086).
    let answers: Vec<String> = session
        .editor
        .minibuffer()
        .unwrap()
        .candidates()
        .iter()
        .map(|c| c.text.clone())
        .collect();
    assert_eq!(answers, ["no", "yes"]);
    // A client may not answer the owner's question.
    let busy = call(&mut session, &dir, "keys", json!({"keys": "y e s RET"}));
    assert_eq!(error_kind(&busy), "busy");
    type_text(&mut session, "no");
    press(&mut session, "RET");
    let answer = wait(&mut session, &pending);
    assert_eq!(error_kind(&answer), "declined");
    assert_ne!(session.editor.message(), Some("test-external ran"));

    // Allowed once.
    let pending = start_request(&dir, "run", json!({"command": "test-external"}));
    pump_until(&mut session, |s| s.editor.minibuffer().is_some());
    type_text(&mut session, "yes");
    press(&mut session, "RET");
    let answer = wait(&mut session, &pending);
    ok(&answer);
    assert_eq!(answer["result"]["message"], json!("test-external ran"));

    // Not answered in time.
    session
        .editor
        .set_remote_control_timeouts(Duration::from_millis(200), Duration::from_secs(60));
    let answer = call(
        &mut session,
        &dir,
        "run",
        json!({"command": "test-external"}),
    );
    assert_eq!(error_kind(&answer), "timeout");
    assert!(
        session.editor.minibuffer().is_none(),
        "the question is taken away"
    );

    // Granted: run without asking.
    session
        .editor
        .package_set(
            "remote-control",
            "grants",
            Value::List(vec![Value::Str("external".to_owned())]),
        )
        .unwrap();
    let answer = call(
        &mut session,
        &dir,
        "run",
        json!({"command": "test-external"}),
    );
    ok(&answer);
    // Keys that would run an external command are asked about too.
    session
        .editor
        .package_set("remote-control", "grants", Value::List(Vec::new()))
        .unwrap();
    session
        .editor
        .bind_key_str(edom_core::GLOBAL_LAYER, "C-c x", "test-external")
        .unwrap();
    let answer = call(&mut session, &dir, "keys", json!({"keys": "C-c x"}));
    assert_eq!(error_kind(&answer), "timeout");
    let log = session.editor.remote_control_log_text();
    assert!(log.contains("declined"), "{log}");
}

// spec: lisp/runtime#R24, packages/remote-control#R5, packages/remote-control#R8
// spec: platform/processes#R32, platform/processes#R34, platform/remote-control#R25
// spec: platform/remote-control#R36, platform/remote-control#R37, platform/remote-control#R38
// spec: platform/remote-control#R39, platform/remote-control#R40, platform/remote-control#R42
// spec: platform/remote-control#R43
// spec: lisp/control-language#R80, lisp/runtime#R89
#[test]
fn eval_runs_as_the_principal_under_its_grants_and_is_undone() {
    let tmp = TempDir::new("rc-eval");
    let (mut session, dir) = listening(&tmp);
    scratch(&mut session, "");
    let answer = call(&mut session, &dir, "eval", json!({"code": "(+ 40 2)"}));
    assert_eq!(ok(&answer)["value"], json!("42"));
    // Its edits are a transaction like any other.
    let answer = call(
        &mut session,
        &dir,
        "eval",
        json!({"code": "(insert \"hi\") (point)"}),
    );
    assert_eq!(
        ok(&answer)["value"],
        json!("3"),
        "positions are 1-based (decision 0130)"
    );
    assert_eq!(session.editor.text(), "hi");
    undo(&mut session, 1);
    assert_eq!(session.editor.text(), "");
    // An error says its line.
    let answer = call(&mut session, &dir, "eval", json!({"code": "1\n(car '())"}));
    assert_eq!(error_kind(&answer), "eval-error");
    assert!(answer["error"]["message"]
        .as_str()
        .unwrap()
        .starts_with("remote:2: car"));
    // Not the owner's rights: no program without the grant, though the owner may run it.
    // The owner is asked, as for a guarded package, and the request waits for their answer
    // (API 2); meanwhile other requests are refused busy.
    let start = "(start-process \"/bin/echo\" #:args '(\"x\"))";
    let pending = start_request(&dir, "eval", json!({"code": start}));
    pump_until(&mut session, |s| s.editor.minibuffer().is_some());
    let question = session.editor.minibuffer().unwrap().prompt().to_owned();
    assert!(
        question.contains("remote-control wants to run /bin/echo"),
        "{question}"
    );
    let busy = call(&mut session, &dir, "eval", json!({"code": "1"}));
    assert_eq!(error_kind(&busy), "busy");
    type_text(&mut session, "once");
    press(&mut session, "RET");
    let answer = wait(&mut session, &pending);
    ok(&answer);
    // Once is once; asked again, the owner says no and the request fails with the refusal.
    let pending = start_request(&dir, "eval", json!({"code": start}));
    pump_until(&mut session, |s| s.editor.minibuffer().is_some());
    type_text(&mut session, "no");
    press(&mut session, "RET");
    let again = wait(&mut session, &pending);
    assert!(
        again["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("package remote-control may not run /bin/echo"),
        "{again}"
    );
    // Nor an external command, nor a setting of its own (setopt is package-set).
    let answer = call(
        &mut session,
        &dir,
        "eval",
        json!({"code": "(run-command \"revoke-grant\")"}),
    );
    assert!(
        answer["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("reversible"),
        "{answer}"
    );
    let answer = call(
        &mut session,
        &dir,
        "eval",
        json!({"code": "(setopt remote-control-grants '(processes external))"}),
    );
    assert_eq!(answer["ok"], json!(false), "{answer}");
    assert!(session.editor.remote_control_capabilities().is_empty());
    // Nor keys that would stay.
    let answer = call(
        &mut session,
        &dir,
        "eval",
        json!({"code": "(keymap-set global-map \"C-c q\" \"revoke-grant\")"}),
    );
    assert!(answer["error"]["message"]
        .as_str()
        .unwrap_or("")
        .contains("may not bind keys"));
    // Granted processes, it may.
    session
        .editor
        .package_set(
            "remote-control",
            "grants",
            Value::List(vec![Value::Str("processes".to_owned())]),
        )
        .unwrap();
    let answer = call(&mut session, &dir, "eval", json!({"code": start}));
    ok(&answer);
    // eval-expression's way, the owner's, is never the client's.
    let log = session.editor.remote_control_log_text();
    // The log keeps its size, not the code (SEC-0097).
    assert!(
        log.contains("eval    (8 characters of code)  => ok"),
        "{log}"
    );
    assert!(!log.contains("(+ 40 2)"), "{log}");
}

/// A client that keeps its connection: requests sent as lines, answers and events read as
/// they come (API 2).
struct Client {
    stream: std::os::unix::net::UnixStream,
    lines: std::sync::mpsc::Receiver<Json>,
    token: String,
}

impl Client {
    fn connect(dir: &Path) -> Client {
        use std::io::BufRead;
        let token = std::fs::read_to_string(dir.join(REMOTE_CONTROL_TOKEN)).unwrap();
        let stream = std::os::unix::net::UnixStream::connect(dir.join(REMOTE_CONTROL_SOCKET))
            .expect("connect");
        let reader = std::io::BufReader::new(stream.try_clone().unwrap());
        let (send, lines) = channel();
        std::thread::spawn(move || {
            for line in reader.lines() {
                let Ok(line) = line else { return };
                let Ok(value) = line.parse::<Json>() else {
                    return;
                };
                if send.send(value).is_err() {
                    return;
                }
            }
        });
        Client {
            stream,
            lines,
            token: token.trim().to_owned(),
        }
    }

    fn send(&mut self, id: i64, method: &str, params: Json) {
        use std::io::Write;
        let line = json!({"id": id, "api": 2, "token": self.token, "method": method,
                          "params": params});
        writeln!(self.stream, "{line}").unwrap();
    }

    /// The next line, pumping the session while waiting.
    fn next(&self, session: &mut Session) -> Json {
        self.next_within(session, WAIT).expect("nothing came")
    }

    fn next_within(&self, session: &mut Session, wait: Duration) -> Option<Json> {
        let deadline = Instant::now() + wait;
        loop {
            session.pump();
            if let Ok(line) = self.lines.try_recv() {
                return Some(line);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Lines until one answers `id`; the events met on the way.
    fn answer(&self, session: &mut Session, id: i64) -> (Json, Vec<Json>) {
        let mut events = Vec::new();
        loop {
            let line = self.next(session);
            if line.get("event").is_some() {
                events.push(line);
            } else if line["id"] == json!(id) {
                return (line, events);
            } else {
                panic!("an answer out of order: {line}");
            }
        }
    }
}

// spec: platform/remote-control#R18
#[test]
fn a_request_beyond_the_64_waiting_is_answered_busy_at_once() {
    let tmp = TempDir::new("rc-busy");
    let (mut session, dir) = listening(&tmp);
    let mut client = Client::connect(&dir);
    for id in 1..=65 {
        client.send(id, "version", json!({}));
    }
    // Nothing is pumped: the first 64 wait for the editor, and the 65th is refused by the
    // listener at once, ahead of their answers.
    let first = client.lines.recv_timeout(WAIT).expect("an answer");
    assert_eq!(first["id"], json!(65), "{first}");
    assert_eq!(error_kind(&first), "busy");
    for id in 1..=64 {
        let line = client.next(&mut session);
        assert_eq!(line["id"], json!(id), "{line}");
        ok(&line);
    }
}

// spec: platform/remote-control#R79
#[test]
fn busy_answers_never_let_a_further_request_in() {
    let tmp = TempDir::new("rc-busy-count");
    let (mut session, dir) = listening(&tmp);
    let mut client = Client::connect(&dir);
    for id in 1..=70 {
        client.send(id, "version", json!({}));
    }
    // The listener's own `busy` answers do not take from the count: every request past
    // the 64th is refused, not only the first of them.
    for id in 65..=70 {
        let line = client.lines.recv_timeout(WAIT).expect("an answer");
        assert_eq!(line["id"], json!(id), "{line}");
        assert_eq!(error_kind(&line), "busy");
    }
    for id in 1..=64 {
        let line = client.next(&mut session);
        assert_eq!(line["id"], json!(id), "{line}");
        ok(&line);
    }
    // Once they are answered, requests are taken again.
    client.send(71, "version", json!({}));
    let line = client.next(&mut session);
    assert_eq!(line["id"], json!(71), "{line}");
    ok(&line);
}

// spec: platform/remote-control#R12, platform/remote-control#R13, platform/remote-control#R17
// spec: platform/remote-control#R26
#[test]
fn version_two_reads_ahead_answers_in_order_and_keeps_version_one() {
    let tmp = TempDir::new("rc-v2");
    let (mut session, dir) = listening(&tmp);
    let version = call(&mut session, &dir, "version", json!({}));
    assert_eq!(ok(&version)["api"], json!(4));
    assert_eq!(ok(&version)["api-min"], json!(1));
    assert!(ok(&version)["methods"]
        .as_array()
        .unwrap()
        .contains(&json!("subscribe")));
    // A version 1 request is answered as before; a later version is refused, clearly.
    let token = std::fs::read_to_string(dir.join(REMOTE_CONTROL_TOKEN)).unwrap();
    for (api, kind) in [
        (1, None),
        (3, None),
        (4, None),
        (5, Some("unsupported-api")),
    ] {
        let line = json!({"id": 1, "api": api, "token": token.trim(), "method": "version"});
        let socket = dir.join(REMOTE_CONTROL_SOCKET);
        let (send, answer) = channel();
        std::thread::spawn(move || {
            let _ = send.send(remote_control_send(&socket, &line.to_string(), WAIT));
        });
        let answer = wait(&mut session, &answer);
        match kind {
            None => assert_eq!(answer["ok"], json!(true), "{answer}"),
            Some(kind) => assert_eq!(error_kind(&answer), kind),
        }
    }
    // Three requests at once on one connection: answered in their order.
    scratch(&mut session, "abc");
    let mut client = Client::connect(&dir);
    client.send(1, "keys", json!({"keys": "!"}));
    client.send(2, "query", json!({"name": "buffer"}));
    client.send(3, "frob", json!({}));
    let (one, _) = client.answer(&mut session, 1);
    ok(&one);
    let (two, _) = client.answer(&mut session, 2);
    assert_eq!(ok(&two)["text"], json!("abc!"));
    let (three, _) = client.answer(&mut session, 3);
    assert_eq!(error_kind(&three), "unknown-method");
}

// spec: platform/remote-control#R19, platform/remote-control#R58, platform/remote-control#R59
// spec: platform/remote-control#R60
#[test]
fn a_waiting_request_is_cancelled_and_its_question_taken_away() {
    let tmp = TempDir::new("rc-cancel");
    let (mut session, dir) = listening(&tmp);
    define_external(&mut session);
    session.editor.set_remote_control_window(true);
    let mut client = Client::connect(&dir);
    client.send(1, "run", json!({"command": "test-external"}));
    pump_until(&mut session, |s| s.editor.minibuffer().is_some());
    client.send(2, "cancel", json!({"id": 1}));
    // The cancelled request is answered cancelled, the cancel says it found it.
    let mut answers = BTreeMap::new();
    while answers.len() < 2 {
        let line = client.next(&mut session);
        answers.insert(line["id"].as_i64().unwrap(), line);
    }
    assert_eq!(error_kind(&answers[&1]), "cancelled");
    assert_eq!(ok(&answers[&2])["cancelled"], json!(true));
    assert!(session.editor.minibuffer().is_none(), "the question went");
    assert_ne!(session.editor.message(), Some("test-external ran"));
    client.send(3, "cancel", json!({"id": 1}));
    let (gone, _) = client.answer(&mut session, 3);
    assert_eq!(ok(&gone)["cancelled"], json!(false));
}

// spec: platform/remote-control#R51, platform/remote-control#R52, platform/remote-control#R53
#[test]
fn subscribers_hear_edits_commands_messages_and_prompts() {
    let tmp = TempDir::new("rc-events");
    let (mut session, dir) = listening(&tmp);
    scratch(&mut session, "");
    let mut client = Client::connect(&dir);
    client.send(
        1,
        "subscribe",
        json!({"events": ["buffer-changed", "command", "message", "prompt"]}),
    );
    let (subscribed, _) = client.answer(&mut session, 1);
    assert_eq!(ok(&subscribed)["events"].as_array().unwrap().len(), 4);
    type_text(&mut session, "hi");
    session.editor.set_message("hello there");
    press(&mut session, "M-x");
    let mut seen: Vec<Json> = Vec::new();
    let has = |seen: &[Json], event: &str, f: &dyn Fn(&Json) -> bool| {
        seen.iter()
            .any(|e| e["event"] == json!(event) && f(&e["data"]))
    };
    let deadline = Instant::now() + WAIT;
    while !(has(&seen, "buffer-changed", &|d| d["buffer"] == json!("*rc*"))
        && has(&seen, "command", &|d| {
            d["command"] == json!("self-insert-command")
        })
        && has(&seen, "message", &|d| d["message"] == json!("hello there"))
        && has(&seen, "prompt", &|d| d["open"] == json!(true)))
    {
        assert!(Instant::now() < deadline, "events: {seen:?}");
        // Until the one deadline: on a loaded machine an event can be seconds coming.
        match client.next_within(
            &mut session,
            deadline.saturating_duration_since(Instant::now()),
        ) {
            Some(line) => seen.push(line),
            None => panic!("events: {seen:?}"),
        }
    }
    // Unsubscribed, nothing more comes but the answer.
    press(&mut session, "C-g");
    client.send(2, "unsubscribe", json!({}));
    let (none, _) = client.answer(&mut session, 2);
    assert_eq!(ok(&none)["events"], json!([]));
    type_text(&mut session, "x");
    client.send(3, "version", json!({}));
    let (_, events) = client.answer(&mut session, 3);
    assert!(events.is_empty(), "{events:?}");
}

/// A subscriber learns nothing of a secret being typed: no `buffer-changed` for the
/// concealed prompt, so neither its length nor the timing of its keys (R125, D38).
// spec: platform/remote-control#R125, input/minibuffer#R90
#[test]
fn subscribers_hear_nothing_of_a_secret_being_typed() {
    let tmp = TempDir::new("rc-secret-events");
    let (mut session, dir) = listening(&tmp);
    scratch(&mut session, "");
    let mut client = Client::connect(&dir);
    client.send(1, "subscribe", json!({"events": ["buffer-changed"]}));
    client.answer(&mut session, 1);
    session
        .editor
        .prompt(
            edom_core::Prompt::new(
                "Password: ",
                edom_core::PromptAction::Command("ignore".into()),
            )
            .secret(),
        )
        .unwrap();
    let prompt = session.editor.minibuffer().unwrap().buffer();
    // Told once as it opens is no secret; what follows each key would be.
    client.send(2, "version", json!({}));
    client.answer(&mut session, 2);
    type_text(&mut session, "hunter2");
    client.send(3, "version", json!({}));
    let (_, events) = client.answer(&mut session, 3);
    let told: Vec<&Json> = events
        .iter()
        .filter(|e| e["data"]["id"] == json!(prompt))
        .collect();
    assert!(told.is_empty(), "the secret's keys were told: {told:?}");
}

/// API 3 (decision 0103): events are numbered, and a buffer's change says the rev it went
/// from, so changes the editor saw together are one event and a client misses none.
// spec: platform/remote-control#R53, platform/remote-control#R56, platform/remote-control#R57
#[test]
fn buffer_changes_chain_from_rev_to_rev_and_events_are_numbered() {
    let tmp = TempDir::new("rc-seq");
    let (mut session, dir) = listening(&tmp);
    scratch(&mut session, "");
    let buffer = session.editor.current_buffer();
    let at_subscribe = session.editor.buffer(buffer).unwrap().rev();
    let mut client = Client::connect(&dir);
    client.send(1, "subscribe", json!({"events": ["buffer-changed"]}));
    client.answer(&mut session, 1);
    // One key, then two edits between two looks.
    type_text(&mut session, "a");
    for text in ["b", "c"] {
        let end = session.editor.buffer(buffer).unwrap().len_chars() as u64;
        session
            .editor
            .apply_ops(
                buffer,
                &[edom_core::Op::Insert {
                    pos: end,
                    text: text.to_owned(),
                }],
                edom_core::TxnSource::User,
                None,
            )
            .unwrap();
    }
    let now = session.editor.buffer(buffer).unwrap().rev();
    let mut changes: Vec<Json> = Vec::new();
    let deadline = Instant::now() + WAIT;
    while changes
        .last()
        .is_none_or(|c| c["data"]["rev"] != json!(now))
    {
        assert!(Instant::now() < deadline, "events: {changes:?}");
        if let Some(line) = client.next_within(&mut session, Duration::from_secs(2)) {
            if line["event"] == json!("buffer-changed") && line["data"]["id"] == json!(buffer) {
                changes.push(line);
            }
        }
    }
    // The first goes from the rev at the subscription; each goes on from the one before.
    assert_eq!(
        changes[0]["data"]["since"],
        json!(at_subscribe),
        "{changes:?}"
    );
    for pair in changes.windows(2) {
        assert_eq!(
            pair[1]["data"]["since"], pair[0]["data"]["rev"],
            "{changes:?}"
        );
        assert!(
            pair[1]["seq"].as_u64() > pair[0]["seq"].as_u64(),
            "{changes:?}"
        );
    }
    // The two edits between looks are one event of at least two revs.
    let last = &changes[changes.len() - 1]["data"];
    assert!(last["rev"].as_u64().unwrap() - last["since"].as_u64().unwrap() >= 2);
    assert_eq!(last["length"], json!(3));
    // version says 4, and the oldest it speaks.
    client.send(2, "version", json!({}));
    let (version, _) = client.answer(&mut session, 2);
    assert_eq!(ok(&version)["api"], json!(4));
    assert_eq!(ok(&version)["api-min"], json!(1));
}

// spec: platform/remote-control#R33, platform/remote-control#R35
// spec: platform/remote-control#R34
#[test]
fn keys_accept_a_prompt_they_opened_and_ask_about_what_it_runs() {
    let tmp = TempDir::new("rc-mx");
    let (mut session, dir) = listening(&tmp);
    define_external(&mut session);
    scratch(&mut session, "hello");
    // M-x with a local command: no question.
    let answer = call(
        &mut session,
        &dir,
        "keys",
        json!({"keys": "M-x u p c a s e - w o r d RET"}),
    );
    ok(&answer);
    assert!(session.editor.minibuffer().is_none());
    // M-x with an external command: asked once the prompt is gone, then run.
    session.editor.set_remote_control_window(true);
    let pending = start_request(
        &dir,
        "keys",
        json!({"keys": "M-x t e s t - e x t e r n a l RET"}),
    );
    pump_until(&mut session, |s| {
        s.editor
            .minibuffer()
            .is_some_and(|m| m.prompt().contains("Remote control wants"))
    });
    type_text(&mut session, "yes");
    press(&mut session, "RET");
    let answer = wait(&mut session, &pending);
    assert_eq!(
        ok(&answer)["message"],
        json!("test-external ran"),
        "{answer}"
    );
    // A prompt the client did not open is not its to type into or accept (SEC-0104).
    press(&mut session, "M-x");
    let answer = call(&mut session, &dir, "keys", json!({"keys": "RET"}));
    assert_eq!(error_kind(&answer), "busy");
}

/// A local command that fails with a message quoting what is in the buffer.
fn define_failing(session: &mut Session) {
    session.editor.define_command(
        Command::new(
            "test-failing",
            Effect::Pure,
            "Fails, saying what the buffer holds.",
            edom_core::here!(),
        )
        .run(|ed, _| {
            Err(edom_core::WireError::new(
                "search-failed",
                format!("not found in {}", ed.text()),
            ))
        }),
    );
}

/// SEC-0104: with `remote-control-reads` off, the default, nothing of edom's state goes
/// back: every query, eval and subscribe is refused, and run and keys say only whether
/// they did it.
// spec: packages/remote-control#R7, platform/remote-control#R21, platform/remote-control#R22
// spec: platform/remote-control#R23, platform/remote-control#R24, platform/remote-control#R26
// spec: platform/remote-control#R36, platform/remote-control#R37, platform/remote-control#R63
#[test]
fn actions_only_by_default_nothing_is_read_back() {
    let tmp = TempDir::new("rc-actions");
    let (mut session, dir) = listening_actions_only(&tmp);
    scratch(&mut session, "hunter2 is here");
    define_failing(&mut session);
    // version is answered, and says that reads are off and that open is there.
    let version = call(&mut session, &dir, "version", json!({}));
    assert_eq!(ok(&version)["api"], json!(4));
    assert_eq!(ok(&version)["reads"], json!(false));
    assert!(ok(&version)["methods"]
        .as_array()
        .unwrap()
        .contains(&json!("open")));
    // Every query, buffer names included.
    for (name, extra) in [
        ("buffers", json!({})),
        ("buffer", json!({})),
        ("buffer", json!({"buffer": "*rc*"})),
        ("settings", json!({})),
        ("setting", json!({"setting": "remote-control-reads"})),
        ("commands", json!({})),
        ("packages", json!({})),
        ("describe-key", json!({"key": "C-c u"})),
        ("describe-command", json!({"command": "undo"})),
        ("describe-setting", json!({"setting": "fill-column"})),
        ("frob", json!({})),
    ] {
        let mut params = extra;
        params["name"] = json!(name);
        let answer = call(&mut session, &dir, "query", params);
        assert_eq!(error_kind(&answer), "reads-off", "{name}: {answer}");
        assert!(!answer.to_string().contains("hunter2"), "{answer}");
    }
    // eval could read any buffer.
    let answer = call(
        &mut session,
        &dir,
        "eval",
        json!({"code": "(buffer-string)"}),
    );
    assert_eq!(error_kind(&answer), "reads-off");
    // Every event says something of edom's state.
    for events in [json!(null), json!(["command"]), json!(["buffer-changed"])] {
        let params = if events.is_null() {
            json!({})
        } else {
            json!({ "events": events })
        };
        let answer = call(&mut session, &dir, "subscribe", params);
        assert_eq!(error_kind(&answer), "reads-off", "{events}");
    }
    // run and keys act, and answer only that they did.
    session.editor.set_message("the echo area says hunter2");
    let ran = call(
        &mut session,
        &dir,
        "run",
        json!({"command": "backward-char", "prefix": 2}),
    );
    assert_eq!(ok(&ran), &json!({}), "{ran}");
    let typed = call(&mut session, &dir, "keys", json!({"keys": "C-e ! !"}));
    assert_eq!(ok(&typed), &json!({}), "{typed}");
    assert_eq!(session.editor.text(), "hunter2 is here!!");
    // A failure says its kind, not the command's message, which quoted the buffer.
    let failed = call(
        &mut session,
        &dir,
        "run",
        json!({"command": "test-failing"}),
    );
    assert_eq!(error_kind(&failed), "search-failed");
    assert!(!failed.to_string().contains("hunter2"), "{failed}");
    session
        .editor
        .bind_key_str(edom_core::GLOBAL_LAYER, "C-c f", "test-failing")
        .unwrap();
    let failed = call(&mut session, &dir, "keys", json!({"keys": "C-c f"}));
    assert_eq!(error_kind(&failed), "search-failed");
    assert!(!failed.to_string().contains("hunter2"), "{failed}");
    // The core's own refusals quote only what the client sent.
    let unknown = call(&mut session, &dir, "run", json!({"command": "no-such"}));
    assert_eq!(error_kind(&unknown), "unknown-command");
    // The owner's log keeps kinds and sizes, and the failure's message for him.
    let log = session.editor.remote_control_log_text();
    assert!(log.contains("query   buffers  => reads-off"), "{log}");
    assert!(log.contains("not found in hunter2"), "{log}");
    assert!(!log.contains("C-e ! !"), "{log}");

    // Reads on, as the owner sets them: the API as version 3 had it.
    set_reads(&mut session, true);
    let buffer = call(&mut session, &dir, "query", json!({"name": "buffer"}));
    assert_eq!(ok(&buffer)["text"], json!("hunter2 is here!!"));
    let answer = call(&mut session, &dir, "eval", json!({"code": "(+ 1 2)"}));
    assert_eq!(ok(&answer)["value"], json!("3"));
    session.editor.set_message("said");
    let ran = call(
        &mut session,
        &dir,
        "run",
        json!({"command": "forward-char"}),
    );
    assert_eq!(ok(&ran)["buffer"], json!("*rc*"));
    let failed = call(
        &mut session,
        &dir,
        "run",
        json!({"command": "test-failing"}),
    );
    assert!(
        failed.to_string().contains("not found in hunter2"),
        "{failed}"
    );
    let version = call(&mut session, &dir, "version", json!({}));
    assert_eq!(ok(&version)["reads"], json!(true));

    // Turned off again, the subscriptions made meanwhile end.
    let mut client = Client::connect(&dir);
    client.send(1, "subscribe", json!({"events": ["message"]}));
    let (subscribed, _) = client.answer(&mut session, 1);
    ok(&subscribed);
    set_reads(&mut session, false);
    session.pump();
    session.editor.set_message("after reads went off");
    client.send(2, "version", json!({}));
    let (_, events) = client.answer(&mut session, 2);
    assert!(
        !events.iter().any(|e| e.to_string().contains("after reads")),
        "{events:?}"
    );
}

/// SEC-0104: `remote-control-reads` is the owner's: no route of the client's sets it.
// spec: packages/remote-control#R8, packages/remote-control#R9, platform/remote-control#R25
#[test]
fn the_client_cannot_turn_reads_on() {
    let tmp = TempDir::new("rc-reads-own");
    let (mut session, dir) = listening_actions_only(&tmp);
    session.editor.set_remote_control_window(true);
    scratch(&mut session, "");
    for args in [
        json!(["remote-control", "reads", true]),
        json!(["", "remote-control-reads", true]),
    ] {
        let answer = call(
            &mut session,
            &dir,
            "run",
            json!({"command": "package-set", "args": args}),
        );
        // Refused at once, by its own name or by its full one: not asked about.
        assert_eq!(error_kind(&answer), "not-allowed", "{args}");
        assert!(session.editor.minibuffer().is_none());
        assert!(!session.editor.remote_control_reads(), "{args}");
    }
    // A buffer's own value is not a way either.
    let answer = call(
        &mut session,
        &dir,
        "run",
        json!({"command": "setq-local", "args": ["remote-control-reads", true]}),
    );
    assert_eq!(answer["ok"], json!(false), "{answer}");
    assert!(!session.editor.remote_control_reads());
    // Whatever command or prompt carries the value: what the client runs sets nothing of
    // remote control's (the origin is checked).
    let before = session.editor.remote_control_serve(0);
    let refused = session
        .editor
        .package_set("remote-control", "reads", Value::Bool(true));
    session.editor.remote_control_serve_end(before);
    assert!(refused.is_err());
    assert!(!session.editor.remote_control_reads());
    // The code it sends, once reads are on, neither.
    set_reads(&mut session, true);
    let answer = call(
        &mut session,
        &dir,
        "eval",
        json!({"code": "(setopt remote-control-reads #f)"}),
    );
    assert_eq!(answer["ok"], json!(false), "{answer}");
    assert!(session.editor.remote_control_reads());
    // The owner's command sets it.
    let _ = session.editor.run_command_with_args(
        "package-set",
        None,
        vec![
            Value::Str("remote-control".into()),
            Value::Str("reads".into()),
            Value::Bool(false),
        ],
    );
    assert!(!session.editor.remote_control_reads());
}

/// SEC-0104 (audit H2): what `open` makes runs nothing the owner did not start. Until he
/// runs a command in the buffer it is held (no find-file-hook, no language server, not a
/// recent file), and until his next command a program that runs a project's code is
/// refused at the choke point, whatever starts it.
// spec: platform/remote-control#R48, platform/remote-control#R49, security/broker#R11
#[test]
fn an_opened_file_starts_nothing_until_the_owner_acts() {
    let tmp = TempDir::new("rc-hold");
    let (mut session, dir) = listening_actions_only(&tmp);
    let project = tmp.path().join("project");
    std::fs::create_dir_all(project.join("src")).unwrap();
    let file = project.join("src/lib.rs");
    std::fs::write(&file, "fn main() {}\n").unwrap();
    let mine = project.join("mine.txt");
    std::fs::write(&mine, "the owner's\n").unwrap();
    let owners = session.editor.open_file(&mine).unwrap();
    let builds = edom_core::ProcessCommand::new("cargo").runs_code_from(&project);
    let held = |session: &Session| {
        session
            .editor
            .broker()
            .processes()
            .check(&builds, &edom_core::Principal::Core("lsp"))
            .is_err_and(|e| e.message.contains("remote control's open"))
    };
    assert!(!held(&session));

    let answer = call(
        &mut session,
        &dir,
        "open",
        json!({"path": file.to_str().unwrap()}),
    );
    ok(&answer);
    let opened = session.editor.current_buffer();
    assert!(session.editor.remote_control_holds(opened));
    assert!(held(&session), "project code waits for the owner");
    let recent = |session: &Session| {
        session
            .editor
            .recent_files()
            .iter()
            .any(|f| f.ends_with("src/lib.rs"))
    };
    assert!(!recent(&session), "not a recent file of his yet");
    // A command the client runs is not the owner acting.
    let ran = call(
        &mut session,
        &dir,
        "run",
        json!({"command": "forward-char"}),
    );
    ok(&ran);
    assert!(session.editor.remote_control_holds(opened));
    assert!(held(&session));
    // A file he had open already is his: only shown, not held.
    let answer = call(
        &mut session,
        &dir,
        "open",
        json!({"path": mine.to_str().unwrap()}),
    );
    ok(&answer);
    assert_eq!(session.editor.current_buffer(), owners);
    assert!(!session.editor.remote_control_holds(owners));
    // The owner goes back to it and acts there: it is as if he had opened it.
    session.editor.switch_to_buffer(opened).unwrap();
    let _ = session.editor.run_command("forward-char", None);
    assert!(!session.editor.remote_control_holds(opened));
    assert!(!held(&session));
    assert!(recent(&session));
}

/// SEC-0104 (audit H3): what a client kills stays in the kill ring; it never reaches the
/// pasteboard, which any program of the user's reads.
// spec: platform/remote-control#R29
#[test]
fn what_a_client_kills_stays_off_the_pasteboard() {
    let tmp = TempDir::new("rc-kill");
    let (mut session, dir) = listening_actions_only(&tmp);
    scratch(&mut session, "secret line\nsecond\n");
    // Nothing waits for the pasteboard before.
    while session.editor.clipboard_write().is_some() {}
    let ran = call(
        &mut session,
        &dir,
        "run",
        json!({"command": "beginning-of-buffer"}),
    );
    ok(&ran);
    // Killed, then made longer by a second kill.
    for _ in 0..2 {
        let ran = call(&mut session, &dir, "run", json!({"command": "kill-line"}));
        ok(&ran);
        assert_eq!(
            session.editor.clipboard_write(),
            None,
            "not on the pasteboard"
        );
    }
    assert_eq!(session.editor.text(), "second\n");
    // The owner's own kill reaches it, as before (unless only yanks do); his kill right
    // after the client's would make the client's longer, which stays off it.
    let _ = session.editor.run_command("beginning-of-buffer", None);
    let _ = session.editor.run_command("kill-line", None);
    let written = session.editor.clipboard_write();
    if !session.editor.clipboard_yanks_only() {
        assert_eq!(written.map(|w| w.text), Some("second".to_owned()));
    }
}

/// SEC-0104 (audit M3): a client types nothing into a prompt it did not open, the owner's
/// above all, where one RET of his would accept what it typed.
// spec: platform/remote-control#R28, platform/remote-control#R33
#[test]
fn a_client_does_not_type_into_the_owners_prompt() {
    let tmp = TempDir::new("rc-prompt");
    let (mut session, dir) = listening_actions_only(&tmp);
    scratch(&mut session, "text");
    press(&mut session, "M-x");
    let input = |s: &Session| {
        s.editor
            .minibuffer()
            .and_then(|m| s.editor.buffer(m.buffer()))
            .map(|b| b.text())
    };
    let before = input(&session);
    for (method, params) in [
        ("keys", json!({"keys": "d e l e t e"})),
        ("run", json!({"command": "forward-char"})),
    ] {
        let answer = call(&mut session, &dir, method, params.clone());
        assert_eq!(error_kind(&answer), "busy", "{method} {params}");
    }
    assert_eq!(
        input(&session),
        before,
        "the owner's input is as he left it"
    );
    // Its own prompt it may type into and accept.
    press(&mut session, "C-g");
    let answer = call(
        &mut session,
        &dir,
        "keys",
        json!({"keys": "M-x f o r w a r d - c h a r RET"}),
    );
    ok(&answer);
    assert!(session.editor.minibuffer().is_none());
}

/// The owner's yes approves the command, not the moment: a prompt he opens between his yes
/// and the take-up is not typed into or accepted for the client.
// spec: platform/remote-control#R92
#[test]
fn a_yes_does_not_skip_the_prompt_checks() {
    let tmp = TempDir::new("rc-yes-prompt");
    let (mut session, dir) = listening(&tmp);
    define_external(&mut session);
    scratch(&mut session, "");
    session.editor.set_remote_control_window(true);
    let pending = start_request(&dir, "run", json!({"command": "test-external"}));
    pump_until(&mut session, |s| s.editor.minibuffer().is_some());
    // Keys do not pump: the yes is given, and the owner opens M-x before the take-up.
    type_text(&mut session, "yes");
    press(&mut session, "RET");
    press(&mut session, "M-x");
    let answer = wait(&mut session, &pending);
    assert_eq!(error_kind(&answer), "busy", "{answer}");
    assert_ne!(session.editor.message(), Some("test-external ran"));
    assert!(
        session.editor.minibuffer().is_some(),
        "his M-x is open still"
    );
}

/// SEC-0104 (audit M5): the owner says which methods a client may use, and the server
/// holds it to them, whatever the client sends.
// spec: packages/remote-control#R6, packages/remote-control#R8, packages/remote-control#R9
// spec: platform/remote-control#R20, platform/remote-control#R26
#[test]
fn the_owner_scopes_the_methods() {
    let tmp = TempDir::new("rc-methods");
    let (mut session, dir) = listening(&tmp);
    scratch(&mut session, "x");
    let file = tmp.path().join("shown.txt");
    std::fs::write(&file, "shown\n").unwrap();
    session
        .editor
        .package_set(
            "remote-control",
            "methods",
            Value::List(vec![Value::Str("open".into())]),
        )
        .unwrap();
    for (method, params) in [
        ("run", json!({"command": "forward-char"})),
        ("keys", json!({"keys": "a"})),
        ("query", json!({"name": "buffers"})),
        ("eval", json!({"code": "1"})),
        ("subscribe", json!({})),
    ] {
        let answer = call(&mut session, &dir, method, params);
        assert_eq!(error_kind(&answer), "not-allowed", "{method}: {answer}");
        assert!(
            answer["error"]["message"]
                .as_str()
                .unwrap()
                .contains("remote-control-methods"),
            "{answer}"
        );
    }
    assert_eq!(session.editor.text(), "x");
    let version = call(&mut session, &dir, "version", json!({}));
    assert_eq!(ok(&version)["allowed"], json!(["open"]));
    let answer = call(
        &mut session,
        &dir,
        "open",
        json!({"path": file.to_str().unwrap()}),
    );
    ok(&answer);
    // Only the owner changes the scope.
    let before = session.editor.remote_control_serve(0);
    let widened = session
        .editor
        .package_set("remote-control", "methods", Value::nil());
    session.editor.remote_control_serve_end(before);
    assert!(widened.is_err());
    assert_eq!(session.editor.remote_control_methods(), ["open"]);
}

/// SEC-0104 (audit M4): why a file could not be opened (its encoding, its size, its kind)
/// is the file's: the client hears one message, the log keeps why.
// spec: platform/remote-control#R45, platform/remote-control#R47
#[test]
fn open_says_one_thing_whatever_failed() {
    let tmp = TempDir::new("rc-open-err");
    let (mut session, dir) = listening_actions_only(&tmp);
    let binary = tmp.path().join("binary.dat");
    std::fs::write(&binary, [0x66u8, 0x6f, 0xff, 0xfe, 0x00]).unwrap();
    let missing = tmp.path().join("missing.txt");
    let mut messages = Vec::new();
    for path in [&binary, &missing] {
        let answer = call(
            &mut session,
            &dir,
            "open",
            json!({"path": path.to_str().unwrap()}),
        );
        assert_eq!(error_kind(&answer), "file-error", "{answer}");
        let message = answer["error"]["message"].as_str().unwrap().to_owned();
        assert!(
            !message.contains("UTF-8") && !message.contains("byte"),
            "{message}"
        );
        messages.push(message.replace(path.to_str().unwrap(), "PATH"));
    }
    assert_eq!(messages[0], messages[1], "the same words for every failure");
    // A column past any line's end is clamped, not overflowed.
    let file = tmp.path().join("short.txt");
    std::fs::write(&file, "ab\n").unwrap();
    let answer = call(
        &mut session,
        &dir,
        "open",
        json!({"path": file.to_str().unwrap(), "line": 1, "column": u64::MAX}),
    );
    ok(&answer);
    let current = session.editor.current_buffer();
    assert_eq!(session.editor.buffer(current).unwrap().point(), 2);
}

/// A client can neither play nor record a keyboard macro, by command or by keys, even with
/// the owner's yes to the request (docs/spec/input/kmacro.md).
// spec: input/kmacro#R70
#[test]
fn a_client_cannot_play_or_record_a_keyboard_macro() {
    let tmp = TempDir::new("rc-kmacro");
    let (mut session, dir) = listening(&tmp);
    session.editor.set_evil(false);
    scratch(&mut session, "");
    press(&mut session, "C-x (");
    type_text(&mut session, "ab");
    press(&mut session, "C-x )");
    assert_eq!(session.editor.text(), "ab");
    session.editor.set_remote_control_window(true);
    let requests = [
        ("run", json!({"command": "kmacro-call-macro"})),
        ("run", json!({"command": "kmacro-start-macro"})),
        ("run", json!({"command": "execute-kbd-macro"})),
        ("keys", json!({"keys": "C-x e"})),
        ("keys", json!({"keys": "<f3>"})),
    ];
    for (method, params) in requests {
        let pending = start_request(&dir, method, params.clone());
        let deadline = Instant::now() + WAIT;
        let answer = loop {
            session.pump();
            if let Ok(answer) = pending.try_recv() {
                break answer.expect("an answer");
            }
            // The owner says yes when asked: the macro is still refused.
            if session.editor.minibuffer().is_some() {
                type_text(&mut session, "yes");
                press(&mut session, "RET");
            }
            assert!(Instant::now() < deadline, "no answer");
            std::thread::sleep(Duration::from_millis(2));
        };
        // A command is refused; keys may be answered with what they did ("is undefined").
        if method == "run" {
            assert_eq!(answer["ok"], json!(false), "{method} {params}: {answer}");
        }
        assert_eq!(session.editor.text(), "ab", "{method} {params}");
        assert!(!session.editor.defining_kbd_macro(), "{method} {params}");
        assert!(!session.editor.executing_kbd_macro(), "{method} {params}");
    }
}
