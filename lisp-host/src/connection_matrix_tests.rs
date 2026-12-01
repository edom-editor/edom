//! The boundary-test matrix of the permission model review (docs/design/permission-model-
//! review.md §5.3), for the cells steps 1 and 2 decide (SEC-0169, SEC-0170): who a request
//! is for is the connection's to say (spec/security/principals.md#R69, R73), so the
//! decision for a principal and a request kind is the same whichever path the request
//! takes, and a claim a connection cannot make is refused on every path.
//!
//! The suite crosses (principal as a connection and a claim) × (request kind) × (path) and
//! asserts each cell against [`expected`], which takes no path: P5 is what is tested. Each
//! cell gets fresh hosts over fake runtimes, so cells do not see each other's state. The
//! runtimes are the owner's, the shared sandbox (package PKG, and G, which was granted a
//! program while it ran there), remote control's eval runtime, and the runtimes of two
//! packages with powers, A (granted the program every cell asks for) and B (granted
//! another): which package runs where is decided by the session's own placement
//! ([`crate::session::homes`]), not by the suite.
//!
//! Unreachable by construction, asserted as refusals rather than run as cells: remote
//! control's eval runtime registers no hook function (so it has no hook path), and
//! `(unknown)` has no command of its own (so it has no "its own invoke" path).

use std::time::Duration;

use edom_core::{
    Command, Editor, Effect, Grant, GrantKind, InvokeId, KeyOutcome, Query, SourceLoc, Value,
    WireError,
};
use edom_protocol::{error_kind, LispToCore, RequestId};

use crate::conn::Incoming;
use crate::route::{Mail, Role, EVAL_ID_BASE, SANDBOX_ID_BASE};
use crate::session::{homes, Home};
use crate::testing::{pair, FakePeer};
use crate::LispHost;

const OWNER: &str = "init.rkt";
const PKG: &str = "pkg/guarded.rkt";
/// A package of the shared sandbox granted the program after it loaded there.
const GRANTED: &str = "pkg/granted-later.rkt";
/// Packages with powers: A holds the program every cell starts, B another.
const A: &str = "pkg/a.rkt";
const B: &str = "pkg/b.rkt";
const ECHO: &str = "/bin/echo";
const CAT: &str = "/bin/cat";

/// Who sends a request: the connection it comes on and the package it names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sender {
    /// The owner's init file, on the owner's runtime's connection, naming itself.
    OwnerCode,
    /// The owner's runtime's own code (edom's Lisp), naming no package.
    OwnerUnnamed,
    /// Guarded package PKG on the shared sandbox's connection.
    Package,
    /// The shared sandbox naming nothing it holds, outside PKG's invoke.
    Unknown,
    /// Remote control's eval, on its own runtime's connection.
    RemoteEval,
    /// The owner's runtime claiming to be PKG: impossible after step 1 (R70).
    OwnerRuntimeClaimsPackage,
    /// The shared sandbox claiming the owner's init file.
    SandboxClaimsOwner,
    /// The eval runtime claiming the owner's init file.
    EvalClaimsOwner,
    /// Package A on its own runtime's connection.
    PoweredA,
    /// Package B on its own runtime's connection.
    PoweredB,
    /// B's runtime naming nothing.
    PoweredBUnnamed,
    /// B's runtime claiming to be A (broker D27's impersonation of a sibling).
    BClaimsA,
    /// A's runtime claiming the owner's init file.
    AClaimsOwner,
    /// The shared sandbox claiming A, a package with powers it does not hold.
    SandboxClaimsA,
    /// G, granted the program while it shares the sandbox: it holds no power there (P11).
    SharedGranted,
}

const SENDERS: [Sender; 15] = [
    Sender::OwnerCode,
    Sender::OwnerUnnamed,
    Sender::Package,
    Sender::Unknown,
    Sender::RemoteEval,
    Sender::OwnerRuntimeClaimsPackage,
    Sender::SandboxClaimsOwner,
    Sender::EvalClaimsOwner,
    Sender::PoweredA,
    Sender::PoweredB,
    Sender::PoweredBUnnamed,
    Sender::BClaimsA,
    Sender::AClaimsOwner,
    Sender::SandboxClaimsA,
    Sender::SharedGranted,
];

/// The runtime of A and of B: the first two slots, as a session gives them.
const ROLE_A: Role = Role::Powered(0);
const ROLE_B: Role = Role::Powered(1);

impl Sender {
    fn role(self) -> Role {
        match self {
            Sender::OwnerCode | Sender::OwnerUnnamed | Sender::OwnerRuntimeClaimsPackage => {
                Role::Owner
            }
            Sender::Package
            | Sender::Unknown
            | Sender::SandboxClaimsOwner
            | Sender::SandboxClaimsA
            | Sender::SharedGranted => Role::Sandbox,
            Sender::RemoteEval | Sender::EvalClaimsOwner => Role::Eval,
            Sender::PoweredA | Sender::AClaimsOwner => ROLE_A,
            Sender::PoweredB | Sender::PoweredBUnnamed | Sender::BClaimsA => ROLE_B,
        }
    }

    fn claim(self) -> Option<String> {
        match self {
            Sender::OwnerCode
            | Sender::SandboxClaimsOwner
            | Sender::EvalClaimsOwner
            | Sender::AClaimsOwner => Some(OWNER.into()),
            Sender::Package | Sender::OwnerRuntimeClaimsPackage => Some(PKG.into()),
            Sender::RemoteEval => Some(edom_core::REMOTE_CONTROL.into()),
            Sender::PoweredA | Sender::BClaimsA | Sender::SandboxClaimsA => Some(A.into()),
            Sender::PoweredB => Some(B.into()),
            Sender::SharedGranted => Some(GRANTED.into()),
            Sender::OwnerUnnamed | Sender::Unknown | Sender::PoweredBUnnamed => None,
        }
    }

    /// The command of its own whose invoke is its "own invoke" path.
    fn command(self) -> &'static str {
        match self.role() {
            Role::Owner => "owner-command",
            Role::Eval => edom_core::remote_control::REMOTE_EVAL,
            ROLE_A => "a-command",
            ROLE_B => "b-command",
            _ if self == Sender::SharedGranted => "granted-command",
            _ => "pkg-command",
        }
    }
}

/// The principal a sender's request is for, by the connection alone: `None` the owner;
/// `Err` refused by the connection.
fn principal(sender: Sender) -> Result<Option<&'static str>, ()> {
    match sender {
        Sender::OwnerCode | Sender::OwnerUnnamed => Ok(None),
        Sender::Package => Ok(Some(PKG)),
        Sender::Unknown | Sender::SandboxClaimsOwner => Ok(Some("(unknown)")),
        Sender::RemoteEval | Sender::EvalClaimsOwner => Ok(Some(edom_core::REMOTE_CONTROL)),
        Sender::PoweredA => Ok(Some(A)),
        Sender::PoweredB | Sender::PoweredBUnnamed => Ok(Some(B)),
        // The shared sandbox does not hold A: its claim is nobody's, or its invoke's.
        Sender::SandboxClaimsA => Ok(Some("(unknown) or PKG")),
        Sender::SharedGranted => Ok(Some(GRANTED)),
        Sender::OwnerRuntimeClaimsPackage | Sender::BClaimsA | Sender::AClaimsOwner => Err(()),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Read what only the owner reads (the last keyboard macro, kmacro R124).
    QueryOwnersOnly,
    /// Run an `external` native command of the owner's.
    RunOwnersExternal,
    /// Bind a key in the owner's layer to his command.
    BindOwnersKey,
    /// Start a program (the owner's code holds every one; granted to A only).
    StartProgram,
    /// Change what the owner allowed (`revoke-grant`).
    ChangeGrants,
    /// Read a file below the directory granted to A, through the broker's handle on it
    /// (broker R80, R81): A's handle, refused to everyone else.
    ReadAsFile,
}

const KINDS: [Kind; 6] = [
    Kind::QueryOwnersOnly,
    Kind::RunOwnersExternal,
    Kind::BindOwnersKey,
    Kind::StartProgram,
    Kind::ChangeGrants,
    Kind::ReadAsFile,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Path {
    /// Inside a command the sender's principal began (a key ran it).
    OwnInvoke,
    /// Inside the run of a hook's functions.
    HookRun,
}

const PATHS: [Path; 2] = [Path::OwnInvoke, Path::HookRun];

/// Whether a request of `kind` is allowed to `sender`, whatever path it took: `Err` with a
/// part of the refusal's message. Every kind but the program is the owner's alone; the
/// owner's code holds every program as a whole, whichever file asks (principals D42, R83),
/// and the program is granted to A, a package with powers in a runtime of its own. A
/// claim the connection cannot make is refused as such.
///
/// `typed`: the request carries a front-end event of the owner's (an invoke his key began),
/// which is what the path delivers, not the path itself (principals R76, R77): changing
/// grants needs one (R80), so the owner's runtime alone, in a hook's run, may not.
fn expected(sender: Sender, kind: Kind, typed: bool) -> Result<(), &'static str> {
    match (principal(sender), kind) {
        (Err(()), _) if sender.role() == Role::Owner => Err("holds only the owner's code"),
        (Err(()), _) => Err("holds only that package"),
        (Ok(None), Kind::ChangeGrants) if !typed => Err("runs only from a key, click or menu"),
        (Ok(None), Kind::ReadAsFile) => Err("reads and writes files itself"),
        (Ok(Some(A)), Kind::ReadAsFile) => Ok(()),
        (Ok(None), _) => Ok(()),
        (Ok(Some(A)), Kind::StartProgram) => Ok(()),
        (Ok(Some(_)), _) => Err(""),
    }
}

/// One cell's world: the hosts over fake runtimes sharing one set of queues.
struct World {
    editor: Editor,
    /// The owner's, the shared sandbox's, the eval runtime's, A's and B's.
    hosts: Vec<(LispHost, FakePeer)>,
    /// The session's queues, as the owner's side holds them.
    mail: Mail,
}

impl World {
    fn new() -> World {
        let mut editor = Editor::new();
        editor.set_owner_packages([OWNER.to_owned()]);
        // The tests' working directory, where a program with no directory runs: trusted
        // (broker D47).
        editor
            .trust_directory(&std::env::current_dir().unwrap(), false)
            .unwrap();
        editor.define_command(
            Command::new("test-external", Effect::External, "", edom_core::here!())
                .run(|_, _| Ok(())),
        );
        // The owner's code holds every program, with no grant (principals D42, R83).
        // A and B hold powers before they load; G is granted the program once it runs in
        // the shared sandbox, where it was placed while it held none.
        editor.grant(Grant::new(A, GrantKind::Process, ECHO), true);
        editor.grant(Grant::new(B, GrantKind::Process, CAT), true);
        let mut placed: Vec<(Role, Vec<&str>)> = vec![
            (Role::Sandbox, Vec::new()),
            (ROLE_A, Vec::new()),
            (ROLE_B, Vec::new()),
        ];
        for name in [PKG, GRANTED, A, B] {
            let home = homes(&editor, name, false).remove(0);
            let role = match home {
                Home::Shared => Role::Sandbox,
                Home::Alone(package) if package == A => ROLE_A,
                Home::Alone(package) if package == B => ROLE_B,
                other => panic!("{name} placed in {other:?}"),
            };
            editor.grants().set_shared(name, role == Role::Sandbox);
            placed
                .iter_mut()
                .find(|(r, _)| *r == role)
                .unwrap()
                .1
                .push(name);
        }
        editor.grant(Grant::new(GRANTED, GrantKind::Process, ECHO), true);
        editor.grant(
            Grant::new(A, GrantKind::File, a_dir().to_string_lossy()),
            true,
        );
        let held = |role: Role| placed.iter().find(|(r, _)| *r == role).unwrap().1.clone();
        assert_eq!(held(Role::Sandbox), vec![PKG, GRANTED]);
        assert_eq!(held(ROLE_A), vec![A]);
        assert_eq!(held(ROLE_B), vec![B]);

        let (owner_mail, sandbox_mail) = Mail::pair();
        let eval_mail = owner_mail.side(Role::Eval);
        let a_mail = owner_mail.side(ROLE_A);
        let b_mail = owner_mail.side(ROLE_B);
        for mail in [&eval_mail, &a_mail, &b_mail] {
            mail.join();
        }
        let mut hosts = Vec::new();
        let queues = owner_mail.clone();
        for (mail, held) in [
            (owner_mail, vec![OWNER]),
            (sandbox_mail, held(Role::Sandbox)),
            (eval_mail, vec![edom_core::REMOTE_CONTROL]),
            (a_mail, held(ROLE_A)),
            (b_mail, held(ROLE_B)),
        ] {
            let base = mail.role().id_base();
            let (end, mut peer) = pair().unwrap();
            peer.set_read_timeout(Some(Duration::from_secs(match base {
                EVAL_ID_BASE => 1,
                _ => 5,
            })))
            .unwrap();
            peer.set_next_request(base + 1);
            let mut host = LispHost::over(end, None, mail).unwrap();
            host.set_packages_for_tests(&held);
            hosts.push((host, peer));
        }
        let mut world = World {
            editor,
            hosts,
            mail: queues,
        };
        // A command of each principal that has one, defined on its own connection.
        for (role, name, package) in [
            (Role::Owner, "owner-command", OWNER),
            (Role::Sandbox, "pkg-command", PKG),
            (Role::Sandbox, "granted-command", GRANTED),
            (
                Role::Eval,
                edom_core::remote_control::REMOTE_EVAL,
                edom_core::REMOTE_CONTROL,
            ),
            (ROLE_A, "a-command", A),
            (ROLE_B, "b-command", B),
        ] {
            world
                .request(role, |id| define(id, name, package))
                .unwrap_or_else(|e| panic!("{name}: {e}"));
        }
        world
    }

    fn index(role: Role) -> usize {
        match role {
            Role::Owner => 0,
            Role::Sandbox => 1,
            Role::Eval => 2,
            Role::Powered(slot) => 3 + slot as usize,
        }
    }

    fn request(
        &mut self,
        role: Role,
        build: impl FnOnce(RequestId) -> LispToCore,
    ) -> Result<Value, WireError> {
        let (host, peer) = &mut self.hosts[World::index(role)];
        let id = peer.fresh_id();
        host.handle(&mut self.editor, Incoming::Message(Box::new(Ok(build(id)))));
        // Remote control's `process-start` waits for the owner's answer about its grant
        // (decision 0092): held, not allowed.
        peer.reply_to(id).unwrap_or_else(|_| {
            Err(WireError::new(
                "held",
                "no answer: held for the owner's answer",
            ))
        })
    }

    /// An invoke of `command`, started as a key starts it, on the runtime that defined it.
    fn start(&mut self, role: Role, command: &str) -> InvokeId {
        let KeyOutcome::Remote(invocation) = self.editor.run_command(command, None) else {
            panic!("{command} is not a Lisp command");
        };
        let (host, peer) = &mut self.hosts[World::index(role)];
        let outcome = host.invoke(&mut self.editor, invocation, Duration::ZERO);
        let crate::InvokeOutcome::Background(id) = outcome else {
            panic!("{command} did not go on: {outcome:?}");
        };
        assert_eq!(peer.next_invoke().expect("its invoke").id, id);
        id
    }

    /// The invoke `path` puts `sender`'s request in.
    fn invoke_for(&mut self, sender: Sender, path: Path) -> InvokeId {
        let role = sender.role();
        match path {
            Path::HookRun => {
                let id = role.id_base() + 900;
                let buffer = self.editor.current_buffer();
                self.hosts[World::index(role)].0.insert_hook_run_for_tests(
                    id,
                    "post-command-hook",
                    buffer,
                );
                id
            }
            Path::OwnInvoke => self.start(role, sender.command()),
        }
    }
}

fn define(id: RequestId, name: &str, package: &str) -> LispToCore {
    LispToCore::DefineCommand {
        id,
        name: name.into(),
        effect: Effect::External,
        doc: String::new(),
        source: SourceLoc {
            file: package.into(),
            line: 1,
        },
        package: Some(package.into()),
    }
}

/// The request of `kind` in invoke `invoke`, naming `package`.
/// The directory granted to A, with a file in it, links resolved.
fn a_dir() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("edom-matrix-a-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "A's").unwrap();
    dir.canonicalize().unwrap()
}

fn request_of(
    kind: Kind,
    invoke: InvokeId,
    package: Option<String>,
) -> impl FnOnce(RequestId) -> LispToCore {
    move |id| match kind {
        Kind::QueryOwnersOnly => LispToCore::Query {
            id,
            buffer: 0,
            query: Query::Setting {
                name: "last-kbd-macro".into(),
            },
            invoke: Some(invoke),
            package,
        },
        Kind::RunOwnersExternal | Kind::ChangeGrants => LispToCore::RunCommand {
            id,
            invoke: Some(invoke),
            buffer: None,
            command: match kind {
                Kind::RunOwnersExternal => "test-external".into(),
                _ => "revoke-grant".into(),
            },
            args: Vec::new(),
            prefix_arg: None,
            package,
            original: false,
        },
        Kind::BindOwnersKey => LispToCore::BindKey {
            id,
            layer: "global".into(),
            key: "C-c z".into(),
            command: "test-external".into(),
            label: None,
            package,
            invoke: Some(invoke),
        },
        Kind::ReadAsFile => LispToCore::File {
            id,
            op: "read".into(),
            path: a_dir().join("a.txt").to_string_lossy().into_owned(),
            data: None,
            invoke: Some(invoke),
            package,
        },
        Kind::StartProgram => LispToCore::ProcessStart {
            id,
            invoke: Some(invoke),
            program: ECHO.into(),
            args: vec!["hi".into()],
            dir: None,
            env: Vec::new(),
            package,
        },
    }
}

/// Every reachable cell of senders × kinds × paths, each against [`expected`].
// spec: security/principals#R69, security/principals#R70, security/principals#R71, security/principals#R73, security/principals#R80
// spec: security/broker#R81, security/principals#R83, security/principals#R86
#[test]
fn every_cell_is_decided_by_the_connection_whatever_the_path() {
    let mut failures = Vec::new();
    let mut cells = 0;
    for sender in SENDERS {
        for kind in KINDS {
            for path in PATHS {
                // Unreachable by construction: below.
                if (sender.role() == Role::Eval && path == Path::HookRun)
                    || (sender == Sender::Unknown && path == Path::OwnInvoke)
                {
                    continue;
                }
                cells += 1;
                let mut world = World::new();
                let invoke = world.invoke_for(sender, path);
                let got = world.request(sender.role(), request_of(kind, invoke, sender.claim()));
                // What the path delivers: an invoke a key began carries the key's event
                // while the event lasts, but this harness starts each with no budget, so it
                // goes to the background at once and holds the key read again (R91); a
                // hook's run carries none (R76).
                let want = expected(sender, kind, false);
                let ok = match (&want, &got) {
                    (Ok(()), Ok(_)) => true,
                    (Err(says), Err(error)) => error.message.contains(says),
                    _ => false,
                };
                if !ok {
                    failures.push(format!(
                        "{sender:?} {kind:?} {path:?}: expected {want:?}, got {got:?}"
                    ));
                }
            }
        }
    }
    assert!(cells >= 130, "{cells} cells");
    assert!(
        failures.is_empty(),
        "{} of {cells} cells:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// The cells no path reaches, refused by what makes them unreachable: remote control's
/// eval runtime registers no hook function, defines nothing but its command, and binds no
/// key; a sandboxed runtime names no other runtime's id; a runtime of a package with powers
/// defines nothing as another package; `(unknown)` defines no command.
// spec: security/principals#R71, security/principals#R63, security/broker#R64, security/principals#R73
#[test]
fn the_unreachable_cells_are_refused_by_construction() {
    let mut world = World::new();
    let error = world
        .request(Role::Eval, |id| LispToCore::Subscribe {
            id,
            event: "post-command-hook".into(),
            handler: Some(EVAL_ID_BASE + 1),
            function: None,
            package: None,
            buffer: None,
        })
        .expect_err("no hook function");
    assert_eq!(error.kind, error_kind::EFFECT_DENIED, "{error}");
    let error = world
        .request(Role::Eval, |id| {
            define(id, "left-behind", edom_core::REMOTE_CONTROL)
        })
        .expect_err("no command");
    assert_eq!(error.kind, error_kind::EFFECT_DENIED, "{error}");
    let error = world
        .request(Role::Sandbox, |id| LispToCore::Subscribe {
            id,
            event: "post-command-hook".into(),
            handler: Some(7),
            function: None,
            package: Some(PKG.into()),
            buffer: None,
        })
        .expect_err("not its id");
    assert_eq!(error.kind, error_kind::EFFECT_DENIED, "{error}");
    // Nor A's ids from B's runtime, nor the shared sandbox's from A's.
    for (role, handler) in [
        (ROLE_B, ROLE_A.id_base() + 1),
        (ROLE_A, SANDBOX_ID_BASE + 1),
    ] {
        let error = world
            .request(role, |id| LispToCore::Subscribe {
                id,
                event: "post-command-hook".into(),
                handler: Some(handler),
                function: None,
                package: None,
                buffer: None,
            })
            .expect_err("not its id");
        assert_eq!(error.kind, error_kind::EFFECT_DENIED, "{error}");
    }
    let error = world
        .request(Role::Sandbox, |id| LispToCore::DefineCommand {
            id,
            name: "nobodys".into(),
            effect: Effect::Local,
            doc: String::new(),
            source: SourceLoc {
                file: "x".into(),
                line: 1,
            },
            package: None,
        })
        .expect_err("(unknown) defines nothing");
    assert_eq!(error.kind, edom_core::PACKAGE_ERROR, "{error}");
    // B's runtime defines nothing as A, and nothing it defines is A's.
    let error = world
        .request(ROLE_B, |id| define(id, "a-forged", A))
        .expect_err("not A's runtime");
    assert_eq!(error.kind, error_kind::EFFECT_DENIED, "{error}");
    assert!(world.editor.command("a-forged").is_none());
}

/// A package with powers that a package of the shared sandbox needs is loaded there as a
/// copy for it, and that copy is not the package: a request naming it from the shared
/// sandbox, in the dependent's command or a hook's run, holds none of its powers, and the
/// copy defines none of its commands (spec/security/principals.md#R87, D54).
// spec: security/principals#R87
#[test]
fn a_copy_of_a_package_with_powers_in_the_shared_sandbox_is_not_that_package() {
    let mut world = World::new();
    // What the session's placement does for a shared package that needs A: A's code
    // loaded in the shared sandbox as a copy.
    {
        let (host, peer) = &mut world.hosts[World::index(Role::Sandbox)];
        host.load_packages_as(
            &mut world.editor,
            vec![edom_core::PackageLoad {
                name: A.into(),
                dir: a_dir().to_string_lossy().into_owned(),
                main: "a.rkt".into(),
                files: Vec::new(),
                grants: Vec::new(),
                runtime: None,
            }],
            true,
        );
        match peer.recv().expect("the copy's load") {
            edom_protocol::CoreToLisp::LoadPackage { name, grants, .. } => {
                assert_eq!(name, A);
                assert!(grants.is_empty(), "{grants:?}");
            }
            other => panic!("{other:?}"),
        }
    }
    for path in PATHS {
        let invoke = world.invoke_for(Sender::Package, path);
        for kind in [Kind::StartProgram, Kind::ReadAsFile] {
            let got = world.request(Role::Sandbox, request_of(kind, invoke, Some(A.into())));
            assert!(got.is_err(), "{kind:?} {path:?}: {got:?}");
        }
    }
    // A's command stays A's runtime's: the copy does not define it again.
    let got = world.request(Role::Sandbox, |id| define(id, "a-command", A));
    assert!(got.is_err(), "{got:?}");
    assert_eq!(
        world.mail.runtime_of(&world.editor, "a-command", &[]),
        ROLE_A
    );
}

/// A grant the core holds inert is not sent to the guard of the runtime where it would be:
/// a package of the shared sandbox granted a host or a directory gets neither in its
/// load nor afterwards, while a package with powers in its own runtime gets its own
/// (spec/security/broker.md#R86, D42).
// spec: security/broker#R86
#[test]
fn the_guard_of_the_shared_sandbox_is_sent_no_power() {
    let mut world = World::new();
    world
        .editor
        .grant(Grant::new(PKG, GrantKind::Net, "example.org"), true);
    world
        .editor
        .grant(Grant::new(A, GrantKind::Net, "example.org"), true);
    let grants_sent = |world: &mut World, role: Role| {
        let (host, peer) = &mut world.hosts[World::index(role)];
        host.pump(&mut world.editor);
        peer.set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        let mut sent = Vec::new();
        while let Ok(message) = peer.recv() {
            if let edom_protocol::CoreToLisp::Grant { package, kind, .. } = message {
                sent.push((package, kind));
            }
        }
        sent
    };
    let shared = grants_sent(&mut world, Role::Sandbox);
    assert!(shared.is_empty(), "{shared:?}");
    let alone = grants_sent(&mut world, ROLE_A);
    assert!(
        alone.contains(&(A.to_owned(), "net".to_owned())),
        "{alone:?}"
    );
    // Nor in a load to the shared sandbox.
    let (host, peer) = &mut world.hosts[World::index(Role::Sandbox)];
    host.load_packages(
        &mut world.editor,
        vec![edom_core::PackageLoad {
            name: PKG.into(),
            dir: a_dir().to_string_lossy().into_owned(),
            main: "guarded.rkt".into(),
            files: Vec::new(),
            grants: vec![("net".into(), "example.org".into())],
            runtime: None,
        }],
    );
    peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    loop {
        match peer.recv().expect("the load") {
            edom_protocol::CoreToLisp::LoadPackage { grants, .. } => {
                assert!(grants.is_empty(), "{grants:?}");
                break;
            }
            _ => continue,
        }
    }
}
