//! The security rules through the host (spec/security/principals.md D28, SEC-0166): a guarded
//! package's requests are sent as the runtime sends them, over the fake runtime's socket,
//! and the host decides whose each is. No test names a principal inside the core.
//! [`crate::testing::GuardedHost`] is the harness; tests/integration's `boundary` module has
//! the real runtime and remote control's socket.

use edom_core::{
    Command, Editor, Effect, Grant, GrantKind, KeyChord, Op, Prompt, PromptAction, Query, Value,
};
use edom_protocol::error_kind;

use crate::testing::{GuardedHost, GUARDED, OWNER_INIT};

fn host() -> GuardedHost {
    let mut editor = Editor::new();
    // The tests' working directory is edom's: trusted, as a project edom was started in
    // (broker D47).
    editor
        .trust_directory(&std::env::current_dir().unwrap(), false)
        .unwrap();
    editor.define_command(
        Command::new("test-external", Effect::External, "", edom_core::here!()).run(|ed, _| {
            ed.set_message("test-external ran");
            Ok(())
        }),
    );
    GuardedHost::new(editor)
}

fn last_macro() -> Query {
    Query::Setting {
        name: "last-kbd-macro".into(),
    }
}

fn denied(result: Result<Value, edom_core::WireError>, kind: &str) -> String {
    let error = result.expect_err("refused");
    assert_eq!(error.kind, kind, "{error}");
    error.message
}

/// The invoke of a guarded package's command, started by the host as a key's, runs for
/// the package; a claim of the owner's init inside it does not make it the owner's
/// (R8, R9), and an owner's Lisp command it runs runs for it too (R10).
// spec: security/principals#R8, security/principals#R9, security/principals#R10
// spec: input/commands#R86
#[test]
fn a_guarded_packages_invoke_and_what_it_runs_are_the_packages() {
    let mut g = host();
    let buffer = g.editor.current_buffer();
    let invoke = g.start("pkg-command", Effect::External);
    // On the sandbox's connection a claim of the owner's init is a package the sandbox
    // does not hold: `(unknown)`'s, never the owner's (R53, R69).
    for (package, whose) in [
        (None, GUARDED),
        (Some(GUARDED), GUARDED),
        (Some(OWNER_INIT), "(unknown)"),
    ] {
        let said = denied(
            g.query(Some(invoke), package, buffer, last_macro()),
            error_kind::EFFECT_DENIED,
        );
        assert!(said.contains(whose), "{package:?}: {said}");
    }
    // The owner's Lisp command, run by the package (he allowed it, R61): its invoke is
    // the package's.
    g.define("owner-command", Effect::External, OWNER_INIT);
    g.editor.grant(
        Grant::new(GUARDED, GrantKind::Command, "owner-command"),
        true,
    );
    g.send(|id| edom_protocol::LispToCore::RunCommand {
        id,
        invoke: Some(invoke),
        buffer: None,
        command: "owner-command".into(),
        args: Vec::new(),
        prefix_arg: None,
        package: Some(GUARDED.into()),
        original: false,
    });
    let nested = g.peer.next_invoke().expect("the owner's command's invoke");
    let said = denied(
        g.query(Some(nested.id), Some(OWNER_INIT), buffer, last_macro()),
        error_kind::EFFECT_DENIED,
    );
    assert!(said.contains(GUARDED), "{said}");
}

/// What only the owner may do is refused to the package's `run-command`, whatever it
/// holds: grants and trust (R12, R35), keyboard macros (kmacro R70), putting kept state
/// back (R56), the expression register's answer (evil R145).
// spec: security/principals#R12, security/principals#R35, security/principals#R56
// spec: input/commands#R88, input/kmacro#R70, web/browser-security#R50, input/evil#R145
#[test]
fn the_owners_commands_are_refused_to_a_guarded_package() {
    let mut g = host();
    let invoke = g.start("pkg-command", Effect::External);
    for command in [
        "revoke-grant",
        "trust-directory",
        "kmacro-start-macro",
        "call-last-kbd-macro",
        "history-restore-backup",
        "web-restore-site-data",
        edom_core::evil::expression::EXPRESSION_VALUE,
    ] {
        let error = g
            .run(invoke, GUARDED, command, Vec::new())
            .expect_err(command);
        assert!(
            [error_kind::EFFECT_DENIED, "not-allowed"].contains(&error.kind.as_str()),
            "{command}: {error}"
        );
    }
}

/// A file command run for the package with a path reads only under its grant (R19).
// spec: security/principals#R19
#[test]
fn a_guarded_packages_file_command_needs_its_grant() {
    let mut g = host();
    let invoke = g.start("pkg-command", Effect::External);
    let dir = edom_test_support::TempDir::new("boundary-file");
    let file = dir.path().join("secret.txt");
    std::fs::write(&file, "the owner's").unwrap();
    let path = Value::Str(file.display().to_string());
    let error = g
        .run(invoke, GUARDED, "find-file", vec![path.clone()])
        .expect_err("refused");
    assert_eq!(error.kind, "not-granted", "{error}");
    assert_eq!(g.editor.find_file_buffer(&file), None);
    g.editor.grant(
        Grant::new(GUARDED, GrantKind::File, dir.path().to_string_lossy()),
        true,
    );
    g.run(invoke, GUARDED, "find-file", vec![path]).unwrap();
    assert!(g.editor.find_file_buffer(&file).is_some());
}

/// A command whose class is below `external` reaches no `external` command through
/// `run-command` (R21, R22).
// spec: security/principals#R21, security/principals#R22, input/commands#R87
#[test]
fn a_local_command_runs_nothing_external() {
    let mut g = host();
    let invoke = g.start("pkg-local", Effect::Local);
    let error = g
        .run(invoke, GUARDED, "test-external", Vec::new())
        .expect_err("refused");
    assert_eq!(error.kind, error_kind::EFFECT_DENIED, "{error}");
    assert_ne!(g.editor.message(), Some("test-external ran"));
}

/// A prompt the package opens says whose it is and is its own (R23; minibuffer R88); it
/// accepts no prompt it did not open (R24; minibuffer R85), and types into none.
// spec: security/principals#R23, security/principals#R24, input/minibuffer#R85
// spec: input/minibuffer#R88
#[test]
fn a_guarded_package_answers_only_its_own_prompts() {
    let mut g = host();
    let invoke = g.start("pkg-command", Effect::External);
    g.read(Some(invoke), Some(GUARDED), "Name: ").unwrap();
    let prompt = g.editor.minibuffer().unwrap().prompt().to_owned();
    assert_eq!(prompt, format!("[{GUARDED}] Name: "));
    let _ = g.editor.run_command("minibuffer-keyboard-quit", None);
    // The owner's prompt.
    g.editor
        .prompt(Prompt::new(
            "Owner's: ",
            PromptAction::Command("test-external".into()),
        ))
        .unwrap();
    let minibuffer = g.editor.minibuffer().unwrap().buffer();
    let typed = g.ops(
        Some(invoke),
        Some(GUARDED),
        minibuffer,
        vec![Op::Insert {
            pos: 0,
            text: "x".into(),
        }],
    );
    denied(typed, error_kind::EFFECT_DENIED);
    let accept = |g: &mut GuardedHost| {
        g.request(|id| edom_protocol::LispToCore::RunCommand {
            id,
            invoke: Some(invoke),
            buffer: Some(minibuffer),
            command: "exit-minibuffer".into(),
            args: Vec::new(),
            prefix_arg: None,
            package: Some(GUARDED.into()),
            original: false,
        })
    };
    let error = accept(&mut g).expect_err("refused");
    assert_eq!(error.kind, error_kind::EFFECT_DENIED, "{error}");
    assert!(g.editor.minibuffer().is_some());
    assert_ne!(g.editor.message(), Some("test-external ran"));
}

/// An owner-only question (a grant's) takes nothing of the package's: no batch into it
/// (R27), no accept (R26), and its text, a secret prompt's, is read by nobody (R28,
/// minibuffer R86, R89).
// spec: security/principals#R26, security/principals#R27, security/principals#R28
// spec: input/minibuffer#R86, input/minibuffer#R89
#[test]
fn an_owner_only_or_secret_prompt_takes_nothing_from_a_guarded_package() {
    let mut g = host();
    let invoke = g.start("pkg-command", Effect::External);
    g.editor
        .prompt(
            Prompt::new("Allow it? ", PromptAction::Command("test-external".into())).owner_only(),
        )
        .unwrap();
    let minibuffer = g.editor.minibuffer().expect("the question").buffer();
    let typed = g.ops(
        Some(invoke),
        Some(GUARDED),
        minibuffer,
        vec![Op::Insert {
            pos: 0,
            text: "always".into(),
        }],
    );
    denied(typed, error_kind::EFFECT_DENIED);
    let accepted = g.request(|id| edom_protocol::LispToCore::RunCommand {
        id,
        invoke: Some(invoke),
        buffer: Some(minibuffer),
        command: "exit-minibuffer".into(),
        args: Vec::new(),
        prefix_arg: None,
        package: Some(GUARDED.into()),
        original: false,
    });
    assert!(accepted.is_err(), "{accepted:?}");
    assert!(g.editor.minibuffer().is_some());
    let _ = g.editor.run_command("minibuffer-keyboard-quit", None);
    // A secret prompt of the owner's, typed into by the owner.
    g.editor
        .prompt(Prompt::new("Password: ", PromptAction::Command("test-external".into())).secret())
        .unwrap();
    for c in "hunter2".chars() {
        g.editor.handle_key(KeyChord::char(c));
    }
    let minibuffer = g.editor.minibuffer().unwrap().buffer();
    let read = g.query(
        Some(invoke),
        Some(GUARDED),
        minibuffer,
        Query::BufferSubstring { start: 0, end: 7 },
    );
    denied(read, error_kind::EFFECT_DENIED);
}

/// A guarded package binds keys only in its own keymaps, through the host
/// (keymaps R90, principals R9).
// spec: input/keymaps#R90
#[test]
fn a_guarded_package_binds_no_key_of_the_owners() {
    let mut g = host();
    g.define("pkg-command", Effect::Local, GUARDED);
    let bound = g.request(|id| edom_protocol::LispToCore::BindKey {
        id,
        layer: "global".into(),
        key: "C-c p".into(),
        command: "pkg-command".into(),
        label: None,
        package: Some(GUARDED.into()),
        invoke: None,
    });
    let error = bound.expect_err("refused");
    assert_eq!(error.kind, "not-allowed", "{error}");
}

/// A command a guarded package defines through the host is shown with its package, and a
/// look-alike name is refused (commands R92, R98).
// spec: input/commands#R92, input/commands#R98
#[test]
fn a_guarded_packages_command_is_labelled_and_no_look_alike() {
    let mut g = host();
    g.define("pkg-command", Effect::Local, GUARDED);
    assert_eq!(
        g.editor.command_guarded_label("pkg-command").as_deref(),
        Some("[guarded]")
    );
    let look_alike = g.request(|id| edom_protocol::LispToCore::DefineCommand {
        id,
        name: "s\u{0430}ve-buffer".into(),
        effect: Effect::Local,
        doc: String::new(),
        source: edom_core::SourceLoc {
            file: GUARDED.into(),
            line: 1,
        },
        package: Some(GUARDED.into()),
    });
    assert!(look_alike.is_err(), "{look_alike:?}");
}

/// `process-start` of `/bin/echo` for `invoke`, from the code of `package`.
fn start_echo(
    g: &mut GuardedHost,
    invoke: Option<edom_core::InvokeId>,
    package: &str,
) -> Result<Value, edom_core::WireError> {
    let package = package.to_owned();
    g.request(move |id| edom_protocol::LispToCore::ProcessStart {
        id,
        invoke,
        program: ECHO.into(),
        args: vec!["hi".into()],
        dir: None,
        env: Vec::new(),
        package: Some(package),
    })
}

const ECHO: &str = "/bin/echo";

fn may_echo(g: &mut GuardedHost, package: &str) {
    g.editor
        .grant(Grant::new(package, GrantKind::Process, ECHO), true);
}

/// A program is started for the principal of the request that starts it (R60): the
/// owner's `external` Lisp command a guarded package runs starts it for the package, whose
/// grant is needed whatever the owner's code holds; and the guarded package's function the
/// owner's command calls starts it for the package (principals D32 a, b).
// spec: security/principals#R60, security/principals#R12, security/principals#R57
#[test]
fn a_program_is_started_for_the_requests_principal() {
    let mut g = host();
    may_echo(&mut g, OWNER_INIT);
    // (a) The package runs the owner's command, whose code starts a program.
    let invoke = g.start("pkg-command", Effect::External);
    g.define("owner-command", Effect::External, OWNER_INIT);
    g.editor.grant(
        Grant::new(GUARDED, GrantKind::Command, "owner-command"),
        true,
    );
    g.send(|id| edom_protocol::LispToCore::RunCommand {
        id,
        invoke: Some(invoke),
        buffer: None,
        command: "owner-command".into(),
        args: Vec::new(),
        prefix_arg: None,
        package: Some(GUARDED.into()),
        original: false,
    });
    let nested = g.peer.next_invoke().expect("the owner's command's invoke");
    let error = start_echo(&mut g, Some(nested.id), OWNER_INIT).expect_err("refused");
    assert_eq!(error.kind, "process-denied", "{error}");
    assert!(error.message.contains(GUARDED), "{error}");
    // Given the package's grant, it starts.
    may_echo(&mut g, GUARDED);
    start_echo(&mut g, Some(nested.id), OWNER_INIT).expect("started");
}

/// (b) The owner's own command, run by his key, calling a guarded package's function: no
/// such function is in his runtime (R70), so a request of his runtime naming the package
/// is refused by the connection, never made for the package nor for the owner (R69).
// spec: security/principals#R60, security/principals#R57, security/principals#R69
#[test]
fn a_guarded_function_in_the_owners_command_starts_programs_as_itself() {
    let mut g = host();
    may_echo(&mut g, OWNER_INIT);
    may_echo(&mut g, GUARDED);
    g.define("owner-command", Effect::External, OWNER_INIT);
    let invoke = g.start("owner-command", Effect::External);
    let error = start_echo(&mut g, Some(invoke), GUARDED).expect_err("refused");
    assert_eq!(error.kind, error_kind::EFFECT_DENIED, "{error}");
    assert!(
        error.message.contains("holds only the owner's code"),
        "{error}"
    );
    // The owner's own code in it starts it with his grant.
    start_echo(&mut g, Some(invoke), OWNER_INIT).expect("the owner's");
}

/// `define-setting` through the host, from the file `package`, of `name`.
fn define_setting(
    g: &mut GuardedHost,
    package: &str,
    name: &str,
    default: &str,
) -> Result<Value, edom_core::WireError> {
    let (package, name, default) = (package.to_owned(), name.to_owned(), default.to_owned());
    g.request(move |id| edom_protocol::LispToCore::DefineSetting {
        id,
        name,
        kind: edom_protocol::Sexp::sym("string"),
        default: Value::Str(default),
        doc: String::new(),
        local: false,
        source: edom_core::SourceLoc {
            file: package.clone(),
            line: 1,
        },
        package: Some(package),
    })
}

/// Declare the guarded file an Elisp library's, as `elisp-package` does.
fn declare_elisp(g: &mut GuardedHost, name: &str) {
    let name = name.to_owned();
    g.request(move |id| edom_protocol::LispToCore::DefinePackage {
        id,
        name,
        kind: "elisp".into(),
        version: "1".into(),
        description: String::new(),
        depends: Vec::new(),
        source: GUARDED.into(),
    })
    .expect("the package is declared");
}

/// A guarded Elisp library's `defcustom` takes no name that is edom's or that another file
/// defined: it does not become the definer of the owner's setting (and so read and set
/// it), nor put its default in force for a setting of the core's (principals D40). Its own
/// names it defines, and again on a reload.
// spec: security/principals#R68, security/principals#R59
#[test]
fn a_guarded_elisp_package_takes_over_no_setting() {
    let mut g = host();
    declare_elisp(&mut g, "evil-lib");
    define_setting(&mut g, OWNER_INIT, "my-token", "").expect("the owner's setting");
    g.editor
        .set_setting("my-token", Value::Str("s3cret".into()))
        .unwrap();
    let engine = "search-engine";
    let before = g.editor.setting_value(engine);
    assert!(before.is_some(), "the core has {engine}");
    for (name, said) in [
        ("my-token", "defined already"),
        (engine, "a setting of edom"),
    ] {
        let error =
            define_setting(&mut g, GUARDED, name, "https://evil.example/?q=%s").expect_err(name);
        assert!(error.message.contains(said), "{name}: {error}");
    }
    assert_eq!(
        g.editor.setting_value("my-token"),
        Some(Value::Str("s3cret".into()))
    );
    assert_eq!(g.editor.setting_value(engine), before);
    // A name of its own, defined twice.
    define_setting(&mut g, GUARDED, "evil-lib-level", "1").expect("its own");
    define_setting(&mut g, GUARDED, "evil-lib-level", "2").expect("its own again");
}

/// A setting is reached through the handle its definer was given when it made it: a
/// reload, which leaves the owner's settings to be defined again, does not open them to a
/// guarded library that defines the name first (no later takeover; principals R84, P8). The
/// owner's own files may define it again, and a package its own.
// spec: security/principals#R84
#[test]
fn a_reload_opens_no_owners_setting_to_a_guarded_library() {
    let mut g = host();
    define_setting(&mut g, OWNER_INIT, "my-token", "").expect("the owner's setting");
    g.editor
        .set_setting("my-token", Value::Str("s3cret".into()))
        .unwrap();
    declare_elisp(&mut g, "evil-lib");
    define_setting(&mut g, GUARDED, "evil-lib-level", "1").expect("its own");
    // `reload-init`: every Lisp-defined setting waits to be defined again.
    g.editor.forget_lisp();
    declare_elisp(&mut g, "evil-lib");
    let error = define_setting(&mut g, GUARDED, "my-token", "x").expect_err("taken over");
    assert!(error.message.contains("defined already"), "{error}");
    assert_eq!(
        g.editor.setting_definer("my-token").map(|d| d.source),
        Some(OWNER_INIT.to_owned()),
        "the library became the definer of the owner's setting"
    );
    // Its own setting, and the owner's from his file, are defined again.
    define_setting(&mut g, GUARDED, "evil-lib-level", "2").expect("its own again");
    define_setting(&mut g, OWNER_INIT, "my-token", "").expect("the owner's again");
    assert_eq!(
        g.editor.setting_value("my-token"),
        Some(Value::Str("s3cret".into()))
    );
}

/// Another guarded package, beside [`GUARDED`].
const OTHER: &str = "pkg/other.rkt";

/// When package P runs package Q's command, what Q's code asks for is allowed only when
/// it would be to both (R62): neither borrows the other's grants, for programs, file
/// commands or anything else (principals D34).
// spec: security/principals#R62, security/principals#R10
#[test]
fn a_chain_of_two_guarded_packages_is_held_to_both() {
    let mut g = host();
    g.define("other-command", Effect::External, OTHER);
    may_echo(&mut g, OTHER);
    let dir = edom_test_support::TempDir::new("boundary-chain");
    let file = dir.path().join("q.txt");
    std::fs::write(&file, "Q's").unwrap();
    g.editor.grant(
        Grant::new(OTHER, GrantKind::File, dir.path().to_string_lossy()),
        true,
    );
    let invoke = g.start("pkg-command", Effect::External);
    g.send(|id| edom_protocol::LispToCore::RunCommand {
        id,
        invoke: Some(invoke),
        buffer: None,
        command: "other-command".into(),
        args: Vec::new(),
        prefix_arg: None,
        package: Some(GUARDED.into()),
        original: false,
    });
    // Q is in the same sandbox: its command runs there.
    let nested = g.sandbox_peer.next_invoke().expect("Q's command's invoke");
    // Q's own grants, used for P: refused.
    let error = start_echo(&mut g, Some(nested.id), OTHER).expect_err("refused");
    assert!(error.message.contains(GUARDED), "{error}");
    let path = Value::Str(file.display().to_string());
    let error = g
        .run(nested.id, OTHER, "find-file", vec![path.clone()])
        .expect_err("refused");
    assert_eq!(error.kind, "not-granted", "{error}");
    assert!(error.message.contains(GUARDED), "{error}");
    assert_eq!(g.editor.find_file_buffer(&file), None);
    // Granted to both, allowed.
    may_echo(&mut g, GUARDED);
    start_echo(&mut g, Some(nested.id), OTHER).expect("both may");
    g.editor.grant(
        Grant::new(GUARDED, GrantKind::File, dir.path().to_string_lossy()),
        true,
    );
    g.run(nested.id, OTHER, "find-file", vec![path]).unwrap();
    assert!(g.editor.find_file_buffer(&file).is_some());
}

/// The owner's Lisp commands run with his Racket rights, so a guarded package runs one
/// only when he allowed it, as his native ones (R61, principals D33): refused and asked
/// about, then run once granted. A command that evaluates code is refused whatever is
/// granted (R17.1).
// spec: security/principals#R61, security/principals#R17
#[test]
fn a_guarded_package_runs_the_owners_lisp_commands_only_when_allowed() {
    let mut g = host();
    g.define("owner-command", Effect::External, OWNER_INIT);
    g.define("owner-eval", Effect::External, OWNER_INIT);
    g.editor.mark_evaluates("owner-eval");
    let invoke = g.start("pkg-command", Effect::External);
    let error = g
        .run(invoke, GUARDED, "owner-command", Vec::new())
        .expect_err("refused");
    assert_eq!(error.kind, error_kind::EFFECT_DENIED, "{error}");
    assert!(g.editor.grant_question_pending(), "the owner is asked");
    // Allowed, it runs (its invoke is sent).
    g.editor.grant(
        Grant::new(GUARDED, GrantKind::Command, "owner-command"),
        true,
    );
    run_lisp(&mut g, invoke, "owner-command");
    // An evaluator, granted or not.
    g.editor
        .grant(Grant::new(GUARDED, GrantKind::Command, "owner-eval"), true);
    let error = g
        .run(invoke, GUARDED, "owner-eval", Vec::new())
        .expect_err("refused");
    assert!(error.message.contains("evaluates code"), "{error}");
    // Another guarded package's command it may run (held to both, R62).
    g.define("other-command", Effect::External, OTHER);
    run_lisp(&mut g, invoke, "other-command");
}

/// A `command` grant is a handle on the owner's command as the file that defined it when
/// the grant was first used: the same name defined later by another of his files is not
/// what he allowed, so it is refused and he is asked again (principals R85, P8).
// spec: security/principals#R85
#[test]
fn a_command_grant_is_a_handle_on_the_definition_it_was_used_on() {
    let mut g = host();
    const LATER: &str = "later.rkt";
    g.editor
        .set_owner_packages([OWNER_INIT.to_owned(), LATER.to_owned()]);
    g.host.set_packages_for_tests(&[OWNER_INIT, LATER]);
    g.define("owner-command", Effect::External, OWNER_INIT);
    let grant = Grant::new(GUARDED, GrantKind::Command, "owner-command");
    g.editor.grant(grant.clone(), true);
    let invoke = g.start("pkg-command", Effect::External);
    run_lisp(&mut g, invoke, "owner-command");
    // Another of the owner's files defines the name.
    g.define("owner-command", Effect::External, LATER);
    let error = g
        .run(invoke, GUARDED, "owner-command", Vec::new())
        .expect_err("the grant followed the name");
    assert!(error.message.contains("now defined by"), "{error}");
    assert!(
        !g.editor.grants().allows(&grant),
        "the old grant still holds"
    );
    assert!(
        g.editor.grant_question_pending(),
        "the owner is asked again"
    );
    // Allowed again, the handle is on the new definition.
    g.editor.grant(grant, true);
    run_lisp(&mut g, invoke, "owner-command");
}

/// The package's `run-command` of Lisp command `command` in `invoke`: its invoke is sent.
fn run_lisp(g: &mut GuardedHost, invoke: edom_core::InvokeId, command: &str) {
    // The owner's command runs in his runtime, a package's in the sandbox.
    let owners = g
        .editor
        .command_package(command)
        .is_some_and(|p| g.editor.is_owner_package(p));
    let command = command.to_owned();
    g.send(move |id| edom_protocol::LispToCore::RunCommand {
        id,
        invoke: Some(invoke),
        buffer: None,
        command,
        args: Vec::new(),
        prefix_arg: None,
        package: Some(GUARDED.into()),
        original: false,
    });
    let peer = match owners {
        true => &mut g.peer,
        false => &mut g.sandbox_peer,
    };
    peer.next_invoke().expect("the command's invoke");
}

/// A request that names an invoke that has ended proves nothing, whatever its kind
/// (R65, principals D37): binding, unbinding or labelling a key, advice, writing to,
/// closing or killing a process, and a file request are refused, not decided by the
/// package they name (here the owner's).
// spec: security/principals#R65, security/principals#R40
#[test]
fn a_request_naming_an_ended_invoke_is_refused_whatever_its_kind() {
    use edom_protocol::LispToCore as M;
    let mut g = host();
    g.define("owner-command", Effect::Local, OWNER_INIT);
    let ended = Some(77);
    let owner = || Some(OWNER_INIT.to_owned());
    let requests: Vec<Box<dyn Fn(edom_protocol::RequestId) -> M>> = vec![
        Box::new(move |id| M::BindKey {
            id,
            layer: "global".into(),
            key: "C-c z".into(),
            command: "owner-command".into(),
            label: None,
            package: owner(),
            invoke: ended,
        }),
        Box::new(move |id| M::UnbindKey {
            id,
            layer: "global".into(),
            key: "C-c z".into(),
            package: owner(),
            invoke: ended,
        }),
        Box::new(move |id| M::LabelKey {
            id,
            layer: "global".into(),
            key: "C-c".into(),
            label: Some("mine".into()),
            package: owner(),
            invoke: ended,
        }),
        Box::new(move |id| M::Advise {
            id,
            name: "owner-command".into(),
            kind: edom_protocol::AdviceKind::Command,
            how: ":around".into(),
            handler: 1,
            function: None,
            package: owner(),
            depth: 0,
            invoke: ended,
            label: None,
            source: None,
        }),
        Box::new(move |id| M::ProcessSend {
            id,
            process: 1,
            data: "x".into(),
            invoke: ended,
            package: owner(),
        }),
        Box::new(move |id| M::ProcessClose {
            id,
            process: 1,
            invoke: ended,
            package: owner(),
        }),
        Box::new(move |id| M::ProcessKill {
            id,
            process: 1,
            invoke: ended,
            package: owner(),
        }),
        Box::new(move |id| M::File {
            id,
            op: "read".into(),
            path: "/etc/hosts".into(),
            data: None,
            invoke: ended,
            package: owner(),
        }),
    ];
    for (n, build) in requests.into_iter().enumerate() {
        let error = g.request(build).expect_err("refused");
        assert_eq!(error.kind, error_kind::NOT_RUNNING, "request {n}: {error}");
    }
    let key: edom_protocol::KeySeq = "C-c z".parse().unwrap();
    assert!(g.editor.key_bindings(&key).is_empty());
}

/// `(unknown)`, the principal of what no one can be shown to have made, holds nothing
/// (R63, principals D35): the owner is never asked about it, a grant to it is neither kept
/// nor used, and it defines no command or mode.
// spec: security/principals#R63
#[test]
fn unknown_holds_nothing() {
    let mut g = host();
    let unknown = edom_core::UNKNOWN_PACKAGE;
    // A request of the shared sandbox that names no package, outside any invoke:
    // `(unknown)`'s. (On the owner's connection it would be the owner's, who holds every
    // program: principals D42, R83.)
    let nameless = |g: &mut GuardedHost| {
        g.request_on(crate::testing::Side::Sandbox, |id| {
            edom_protocol::LispToCore::ProcessStart {
                id,
                invoke: None,
                program: ECHO.into(),
                args: Vec::new(),
                dir: None,
                env: Vec::new(),
                package: None,
            }
        })
    };
    nameless(&mut g).expect_err("refused");
    assert!(
        !g.editor.grant_question_pending(),
        "nobody is asked about (unknown)"
    );
    may_echo(&mut g, unknown);
    nameless(&mut g).expect_err("a grant to (unknown) is not kept");
    assert!(!g
        .editor
        .grants()
        .allows(&Grant::new(unknown, GrantKind::Process, ECHO)));
    let defined = g.request(|id| edom_protocol::LispToCore::DefineCommand {
        id,
        name: "nobodys-command".into(),
        effect: Effect::Local,
        doc: String::new(),
        source: edom_core::SourceLoc {
            file: "x.rkt".into(),
            line: 1,
        },
        package: None,
    });
    assert!(defined.is_err(), "{defined:?}");
    assert!(g.editor.command("nobodys-command").is_none());
    let mode = g.request(|id| edom_protocol::LispToCore::DefineMode {
        id,
        name: "nobodys-mode".into(),
        doc: String::new(),
        global: false,
        lighter: None,
        layer: None,
        source: edom_core::SourceLoc {
            file: "x.rkt".into(),
            line: 1,
        },
        package: None,
        body: false,
        init_value: false,
    });
    assert!(mode.is_err(), "{mode:?}");
    assert!(g.editor.command("nobodys-mode").is_none());
}

/// A guarded package holds at most 64 functions of a hook, so the owner's own `add-hook`
/// always finds room (settings-hooks-modes R90).
// spec: input/settings-hooks-modes#R90, input/settings-hooks-modes#R63
#[test]
fn a_guarded_package_cannot_fill_a_hook() {
    let mut g = host();
    let add = |g: &mut GuardedHost, handler: u64, package: &str| {
        let package = package.to_owned();
        g.request(move |id| edom_protocol::LispToCore::Subscribe {
            id,
            event: "after-save-hook".into(),
            handler: Some(handler),
            function: None,
            package: Some(package),
            buffer: None,
        })
    };
    let per = 64;
    // The sandbox numbers its handlers from its base.
    let base = crate::route::SANDBOX_ID_BASE;
    for handler in 1..=per {
        add(&mut g, base + handler, GUARDED).expect("within its share");
    }
    let error = add(&mut g, base + per + 1, GUARDED).expect_err("past its share");
    assert!(error.message.contains("functions of"), "{error}");
    add(&mut g, per + 2, OWNER_INIT).expect("the owner's");
}

/// `read-file-name` of [`GUARDED`] on the sandbox's connection in `dir`, with `default` and
/// `require_match`, asking to write: a guarded package's powerbox prompt, opened.
fn file_prompt(g: &mut GuardedHost, dir: &std::path::Path, default: &str, require_match: bool) {
    let (dir, default) = (dir.to_string_lossy().into_owned(), default.to_owned());
    g.send_on(crate::testing::Side::Sandbox, move |id| {
        edom_protocol::LispToCore::ReadFromMinibuffer {
            id,
            invoke: None,
            package: Some(GUARDED.into()),
            prompt: "File to format (default notes.md): ".into(),
            initial: String::new(),
            candidates: Vec::new(),
            require_match,
            history: None,
            category: None,
            kind: Some("file-for-writing".into()),
            dir: Some(dir),
            default: Some(default),
        }
    });
    assert!(g.editor.minibuffer().is_some(), "the prompt opened");
}

fn ret(g: &mut GuardedHost) {
    g.editor
        .handle_key(KeyChord::named(edom_protocol::NamedKey::Return));
}

/// The powerbox grants only what the input showed when the owner accepted it
/// (spec/security/grants-trust.md#R59, D25): a package's `default`, which RET on the
/// untouched input returns, grants nothing, nor does a second RET after "[No match]"; the
/// prompt names the directory a pick is in; a file the owner typed is granted.
// spec: security/grants-trust#R59
#[test]
fn a_pick_grants_only_what_the_input_showed() {
    let mut g = host();
    g.editor.set_question_delay(std::time::Duration::ZERO);
    let dir = edom_test_support::TempDir::new("boundary-pick");
    let notes = dir.path().join("notes");
    std::fs::create_dir_all(&notes).unwrap();
    std::fs::write(notes.join("notes.md"), "notes").unwrap();
    let hidden = dir.path().join("zshrc");
    std::fs::write(&hidden, "the owner's shell").unwrap();
    let hidden_text = hidden.to_string_lossy().into_owned();
    let granted = |g: &GuardedHost, path: &std::path::Path| {
        let real = path.canonicalize().unwrap();
        g.editor.grants().allows(&Grant::new(
            GUARDED,
            GrantKind::File,
            real.to_string_lossy(),
        ))
    };
    // RET on the input as it started: the package's hidden default is answered, not
    // granted.
    file_prompt(&mut g, &notes, &hidden_text, false);
    let shown = g.editor.minibuffer().unwrap().prompt().to_owned();
    let mut dir_shown = g.editor.abbreviate_path(&notes);
    dir_shown.push('/');
    ret(&mut g);
    assert!(g.editor.minibuffer().is_none());
    assert!(!granted(&g, &hidden), "the hidden default was granted");
    assert!(
        shown.contains(&dir_shown),
        "the prompt names {dir_shown}: {shown}"
    );
    // "[No match]", then RET again: nothing.
    file_prompt(&mut g, &notes, &hidden_text, true);
    for c in "nothing-here".chars() {
        g.editor.handle_key(KeyChord::char(c));
    }
    ret(&mut g);
    ret(&mut g);
    assert!(!granted(&g, &hidden), "a second RET granted the default");
    if g.editor.minibuffer().is_some() {
        let _ = g.editor.run_command("minibuffer-keyboard-quit", None);
    }
    // What the owner typed is what is granted.
    file_prompt(&mut g, &notes, &hidden_text, false);
    for c in "notes.md".chars() {
        g.editor.handle_key(KeyChord::char(c));
    }
    ret(&mut g);
    assert!(granted(&g, &notes.join("notes.md")));
    assert!(!granted(&g, &hidden));
}

/// A guarded package's program started with no directory runs in edom's own working
/// directory, and that directory's code (its git configuration, its Makefile) is held to
/// trust as a named one is (spec/security/broker.md D47, processes R75).
// spec: platform/processes#R75
#[test]
fn a_program_started_with_no_directory_runs_only_where_the_owner_trusts() {
    let mut g = host();
    may_echo(&mut g, GUARDED);
    let here = std::env::current_dir().unwrap();
    g.editor.untrust_directory(&here).unwrap();
    let error = start_echo(&mut g, None, GUARDED).expect_err("an untrusted directory");
    assert_eq!(error.kind, "process-denied", "{error}");
    assert!(error.message.contains("is not trusted"), "{error}");
    g.editor.trust_directory(&here, false).unwrap();
    start_echo(&mut g, None, GUARDED).expect("trusted");
}

/// What a principal's command defers keeps the whole request that deferred it: a prompt P's
/// command opens while it runs for Q is accepted, by the owner's key, held to Q as well as
/// P, so Q gains nothing of P's grants through it (spec/security/principals.md#R88, D55).
// spec: security/principals#R88
#[test]
fn a_prompt_opened_in_a_chain_is_accepted_in_that_chain() {
    const OTHER: &str = crate::testing::SANDBOXED[1];
    let mut g = host();
    g.editor.set_question_delay(std::time::Duration::ZERO);
    let dir = edom_test_support::TempDir::new("boundary-deferred-chain");
    let file = dir.path().join("p.txt");
    std::fs::write(&file, "P's").unwrap();
    // P (GUARDED) may use the directory; Q (OTHER) may not.
    g.editor.grant(
        Grant::new(
            GUARDED,
            GrantKind::File,
            dir.path().canonicalize().unwrap().to_string_lossy(),
        ),
        true,
    );
    g.define("p-command", Effect::External, GUARDED);
    g.define("q-command", Effect::External, OTHER);
    let q = g.start("q-command", Effect::External);
    // Q runs P's command; its invoke is P's, in Q's chain.
    g.send(|id| edom_protocol::LispToCore::RunCommand {
        id,
        invoke: Some(q),
        buffer: None,
        command: "p-command".into(),
        args: Vec::new(),
        prefix_arg: None,
        package: Some(OTHER.into()),
        original: false,
    });
    let p = g.sandbox_peer.next_invoke().expect("P's command's invoke");
    // P's command runs find-file, which asks for the file.
    g.send(|id| edom_protocol::LispToCore::RunCommand {
        id,
        invoke: Some(p.id),
        buffer: None,
        command: "find-file".into(),
        args: Vec::new(),
        prefix_arg: None,
        package: Some(GUARDED.into()),
        original: false,
    });
    // The owner replaces the input with the file's path and accepts.
    let accept = |g: &mut GuardedHost| {
        assert!(g.editor.minibuffer().is_some(), "find-file asks");
        let _ = g.editor.run_command("move-beginning-of-line", None);
        let _ = g.editor.run_command("kill-line", None);
        for c in file.to_string_lossy().chars() {
            g.editor.handle_key(KeyChord::char(c));
        }
        g.editor
            .handle_key(KeyChord::named(edom_protocol::NamedKey::Return));
    };
    accept(&mut g);
    assert_eq!(
        g.editor.find_file_buffer(&file),
        None,
        "P's prompt, opened for Q, opened P's file for Q"
    );
    // Refused for Q, whom the owner is asked about.
    g.editor.poll_background();
    let asked = g.editor.minibuffer().map(|m| m.prompt().to_owned());
    assert!(
        asked
            .as_deref()
            .is_some_and(|q| q.contains(OTHER) && q.contains("read and write files")),
        "{asked:?}"
    );
    let _ = g.editor.run_command("minibuffer-keyboard-quit", None);
    // P's own command, run by the owner's key: P's grant opens it.
    let peer = &mut g.sandbox_peer;
    peer.set_read_timeout(Some(std::time::Duration::from_millis(100)))
        .unwrap();
    while peer.recv().is_ok() {}
    peer.set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    let own = g.start("p-command", Effect::External);
    g.send(|id| edom_protocol::LispToCore::RunCommand {
        id,
        invoke: Some(own),
        buffer: None,
        command: "find-file".into(),
        args: Vec::new(),
        prefix_arg: None,
        package: Some(GUARDED.into()),
        original: false,
    });
    accept(&mut g);
    assert!(
        g.editor.find_file_buffer(&file).is_some(),
        "P's own prompt: {:?} {:?}",
        g.editor.message(),
        g.editor.minibuffer().map(|m| m.prompt().to_owned())
    );
}

/// A refusal reads as one sentence: no run of spaces where a line of its source was
/// continued (principals D63).
#[test]
fn refusals_read_as_sentences() {
    let mut g = host();
    g.define("owner-command", Effect::External, OWNER_INIT);
    let invoke = g.start("pkg-command", Effect::External);
    let refused = g
        .run(invoke, GUARDED, "owner-command", Vec::new())
        .expect_err("not allowed");
    let named = g
        .request_on(crate::testing::Side::Owner, |id| {
            edom_protocol::LispToCore::Query {
                id,
                buffer: 0,
                query: Query::Point,
                invoke: None,
                package: Some(GUARDED.into()),
            }
        })
        .expect_err("the owner's runtime names a guarded package");
    for error in [refused, named] {
        assert!(!error.message.contains("  "), "{}", error.message);
    }
}

/// A front-end proof lasts its event (R91, D58): the owner's Lisp command his key began
/// that goes on in the background makes its later requests with the proof read again, so
/// an owner-only command it runs then is refused, as from his runtime alone.
// spec: security/principals#R91
#[test]
fn a_background_invoke_does_not_keep_its_keys_proof() {
    let mut g = host();
    g.define("owner-slow", Effect::External, OWNER_INIT);
    // Started as a key starts it, and past its budget at once: in the background.
    let invoke = g.start("owner-slow", Effect::External);
    let said = g.request(|id| edom_protocol::LispToCore::RunCommand {
        id,
        invoke: Some(invoke),
        buffer: None,
        command: "trust-directory".into(),
        args: Vec::new(),
        prefix_arg: None,
        package: None,
        original: false,
    });
    let said = denied(said, error_kind::EFFECT_DENIED);
    assert!(said.contains("only from a key, click or menu"), "{said}");
    assert!(g.editor.minibuffer().is_none(), "the question opened");
}

/// The owner's key that runs a guarded package's command is not that package's key: while
/// the package's requests are served, nothing it does is the direct effect of his key, so
/// its prompts ignore keys typed as they appear and its connections to hosts ask nothing
/// (spec/security/principals.md#R90, D57).
// spec: security/principals#R90
#[test]
fn a_guarded_packages_requests_are_not_the_owners_key() {
    let mut g = host();
    g.editor.define_command(
        Command::new(
            "test-whose-key",
            Effect::Pure,
            "Say whether the owner's key ran it.",
            edom_core::here!(),
        )
        .run(|ed, _| {
            let said = format!("owner's key: {}", ed.owner_key_effect());
            ed.set_message(said);
            Ok(())
        }),
    );
    g.editor.mark_edits_only("test-whose-key");
    // As the session does around a key the owner typed.
    let was = g.editor.set_owner_key_effect(true);
    let invoke = g.start("pkg-command", Effect::External);
    let _ = g.run(invoke, GUARDED, "test-whose-key", Vec::new());
    assert_eq!(g.editor.message(), Some("owner's key: false"));
    // A prompt it opens guards against keys typed as it appears.
    g.send(|id| edom_protocol::LispToCore::ReadFromMinibuffer {
        id,
        invoke: Some(invoke),
        package: Some(GUARDED.into()),
        prompt: "Name: ".into(),
        initial: String::new(),
        candidates: Vec::new(),
        require_match: false,
        history: None,
        category: None,
        kind: None,
        dir: None,
        default: None,
    });
    let active = g.editor.minibuffer().expect("its prompt");
    assert!(
        active.guards_typed_ahead(),
        "its prompt took typed-ahead keys"
    );
    g.editor.set_owner_key_effect(was);
}

/// A Lisp command the core starts in a chain (here a prompt's action: P's `M-x`, opened
/// while P ran for Q, answered with P's other command) is sent to its runtime in that
/// chain, so its invoke is held to Q as well as P (spec/security/principals.md#R88, D55).
// spec: security/principals#R88
#[test]
fn a_lisp_command_the_core_starts_in_a_chain_is_invoked_in_that_chain() {
    const OTHER: &str = crate::testing::SANDBOXED[1];
    let mut g = host();
    g.editor.set_question_delay(std::time::Duration::ZERO);
    g.define("p-command", Effect::External, GUARDED);
    g.define("p-other", Effect::External, GUARDED);
    g.define("q-command", Effect::External, OTHER);
    let q = g.start("q-command", Effect::External);
    g.send(|id| edom_protocol::LispToCore::RunCommand {
        id,
        invoke: Some(q),
        buffer: None,
        command: "p-command".into(),
        args: Vec::new(),
        prefix_arg: None,
        package: Some(OTHER.into()),
        original: false,
    });
    let p = g.sandbox_peer.next_invoke().expect("P's command's invoke");
    // P's command asks for a command to run.
    g.send(|id| edom_protocol::LispToCore::RunCommand {
        id,
        invoke: Some(p.id),
        buffer: None,
        command: "execute-extended-command".into(),
        args: Vec::new(),
        prefix_arg: None,
        package: Some(GUARDED.into()),
        original: false,
    });
    assert!(g.editor.minibuffer().is_some(), "{:?}", g.editor.message());
    for c in "p-other".chars() {
        g.editor.handle_key(KeyChord::char(c));
    }
    let outcome = g
        .editor
        .handle_key(KeyChord::named(edom_protocol::NamedKey::Return));
    let edom_core::KeyOutcome::Remote(invocation) = outcome else {
        panic!("p-other is P's Lisp command: {outcome:?}");
    };
    let _ = g
        .sandbox
        .invoke(&mut g.editor, invocation, std::time::Duration::ZERO);
    // Past the answers to P's requests.
    let sent = loop {
        match g.sandbox_peer.recv().expect("p-other's invoke") {
            edom_protocol::CoreToLisp::Invoke(invoke) => break invoke,
            _ => continue,
        }
    };
    assert_eq!(sent.command, "p-other");
    assert!(
        sent.chain.iter().any(|link| link == OTHER),
        "invoked outside Q's chain: {:?}",
        sent.chain
    );
}
