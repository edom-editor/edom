//! The boundary matrix of spec/security/principals.md#R77 and #R78
//! (docs/design/permission-model-review.md §5.3): every principal against every request
//! kind, decided by `Editor::decide`, with the expected answer computed from the
//! principal, the kind and the object alone (`expected` takes no path). Then each path a
//! piece of work takes (directly, a key, a prompt's action, a mode body, a macro's
//! playback, a keymap wait's replay, a lazy call, remote control's request) is run with a
//! probe command that records the request it sees: the path must deliver the principal
//! the work was queued for (R76), so the decision is the path-free one (R77).

use std::sync::{Arc, Mutex};

use edom_core::grants::GrantKind;
use edom_core::package::LazyCall;
use edom_core::principal::{OwnerProof, Principal, Request, RequestKind};
use edom_core::{
    AfterPrompt, BufferId, Command, Editor, Effect, Grant, KeyChord, KeyOutcome, MemFs,
    MemProcesses, Prompt, Query, SourceLoc, Value, GLOBAL_LAYER,
};

const PROBE: &str = "probe-request";
const PROBE_KEY: &str = "C-c z";
const A: &str = "pa";
const B: &str = "pb";
const B_DIR: &str = "/home/me/pb";

type Seen = Arc<Mutex<Vec<Request>>>;

fn here() -> SourceLoc {
    SourceLoc {
        file: file!().to_owned(),
        line: line!(),
    }
}

/// An editor with a probe command any principal may run, package B granted a directory,
/// and a buffer that takes only the owner's edits.
fn editor() -> (Editor, Seen, BufferId) {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me");
    fs.add_dir(B_DIR);
    fs.add_file(format!("{B_DIR}/notes.txt"), "b's notes\n");
    let mut ed = Editor::new();
    ed.set_file_system(fs);
    ed.set_process_runner(Arc::new(MemProcesses::new()));
    ed.set_owner_packages(["owner.rkt".to_owned()]);
    let seen: Seen = Arc::default();
    let record = seen.clone();
    ed.define_command(
        Command::new(PROBE, Effect::Pure, "Record the request.", here())
            .keys(&[(GLOBAL_LAYER, PROBE_KEY)])
            .run(move |ed, _| {
                record.lock().unwrap().push(ed.request());
                Ok(())
            }),
    );
    ed.mark_edits_only(PROBE);
    ed.grant(Grant::new(B, GrantKind::File, B_DIR), true);
    ed.grant(Grant::new(B, GrantKind::Function, "owner-count"), true);
    ed.grant(Grant::new(B, GrantKind::Advise, "owner-command"), true);
    ed.grant(Grant::new(B, GrantKind::Advise, "owner-eval"), true);
    ed.grant(Grant::new(B, GrantKind::Hook, "owner-done-functions"), true);
    ed.grant(
        Grant::new(B, GrantKind::Hook, "owner-secret-functions"),
        true,
    );
    ed.grant(Grant::new(B, GrantKind::Service, "annotate"), true);
    // Handles (P8): B may run git with `status` first, and read a file the owner picked
    // for it in its prompt.
    ed.grant(
        Grant::new(
            B,
            GrantKind::Process,
            edom_core::ProgramGrant::target(
                "git",
                Some(&[
                    edom_core::ArgPattern::Exact("status".into()),
                    edom_core::ArgPattern::Rest,
                ]),
            ),
        ),
        true,
    );
    fs_pick(&ed);
    let owners = ed.create_buffer("*owner-only*");
    ed.set_buffer_owner_edits_only(owners, true).unwrap();
    (ed, seen, owners)
}

/// The file the owner picked in B's prompt (grants-trust R58).
const PICKED: &str = "/home/me/picked.txt";

fn fs_pick(ed: &Editor) {
    ed.grants().pick(B, std::path::Path::new(PICKED), false);
}

/// Close whatever question a refusal asked: the next cell starts afresh.
fn settle(ed: &mut Editor) {
    while ed.minibuffer().is_some() && ed.abort_prompt() {}
}

fn take(seen: &Seen) -> Request {
    seen.lock()
        .unwrap()
        .pop()
        .expect("the probe ran and recorded a request")
}

fn press(ed: &mut Editor, principal: Option<Principal>, keys: &str) -> KeyOutcome {
    let seq: edom_core::KeySeq = keys.parse().unwrap();
    let mut last = KeyOutcome::Pending;
    for chord in seq.chords() {
        last = match &principal {
            None => ed.handle_key(*chord),
            Some(p) => ed.handle_key_as(p.clone(), *chord),
        };
    }
    last
}

/// The principals of the matrix (review §5.3), each as the request it makes.
fn principals(ed: &mut Editor, seen: &Seen) -> Vec<(&'static str, Request)> {
    press(ed, None, PROBE_KEY);
    let key = take(seen);
    assert!(key.principal.is_owner_at_front_end(), "{key:?}");
    ed.run_command(PROBE, None);
    let menu = take(seen);
    assert!(menu.principal.is_owner_at_front_end(), "{menu:?}");
    let one = |principal: Principal| Request {
        principal,
        chain: Vec::new(),
    };
    vec![
        ("owner key", key.clone()),
        ("owner menu", menu),
        (
            "owner init code",
            one(Principal::Owner(OwnerProof::owner_runtime())),
        ),
        ("owner key read again", one(key.principal.replayed())),
        ("edom", one(Principal::EDOM)),
        ("package A, no grants", one(Principal::named(A))),
        ("package B, with grants", one(Principal::named(B))),
        (
            "A running B's command",
            Request {
                principal: Principal::named(A),
                chain: vec![B.to_owned()],
            },
        ),
        ("remote control run", one(Principal::RemoteControl(Some(7)))),
        (
            "remote control, no request",
            one(Principal::RemoteControl(None)),
        ),
        ("(unknown)", one(Principal::Unknown)),
        ("a page", one(Principal::Page("https://a.example".into()))),
    ]
}

/// The request kinds of the matrix, each with its object.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    EditsOnlyCommand,
    OwnerOnlyCommand,
    MacroCommand,
    FileInBsGrant,
    EditOwnBuffer,
    EditOwnerOnlyBuffer,
    AnswerOwnerQuestion,
    Macros,
    ReadPasteboard,
    KillToPasteboard,
    KeepAsOwners,
    Evaluate,
    QueryPoint,
    QueryOwnersSetting,
    OpenPrompt,
    AcceptOthersPrompt,
    /// A program B's grant covers by its arguments (grants-trust R57).
    ProgramInBsPattern,
    /// The same program with arguments B's pattern does not cover.
    ProgramOutsideBsPattern,
    /// The file the owner picked in B's prompt, read for a preview (R58).
    FilePickedForB,
    /// A function of B's (decision 0184, model R17): its own package calls it.
    CallBsFunction,
    /// A function of the owner's, which B holds a `function` grant for.
    CallOwnersGrantedFunction,
    /// A function of the owner's for his chains alone, which B holds a grant for all the
    /// same.
    CallOwnerOnlyFunction,
    /// Advice on a command of B's (decision 0185, model R18): its own package advises it.
    AdviseBsCommand,
    /// Advice on the owner's command, which B holds an `advise` grant for.
    AdviseOwnersGrantedCommand,
    /// Advice on the owner's command that evaluates code, which B holds a grant for all the
    /// same.
    AdviseOwnerOnlyCommand,
    /// A hook of the core's (decision 0186, model R83): anyone hears it.
    HearCoresHook,
    /// A hook of B's: its own package hears it.
    HearBsHook,
    /// A hook of the owner's, which B holds a `hook` grant for.
    HearOwnersGrantedHook,
    /// A hook for the owner's code alone, which B holds a grant for all the same (R84).
    HearOwnerOnlyHook,
    /// Running a hook of B's (R19): B, and the owner's code.
    RunBsHook,
    /// Running a hook of the owner's, which B may hear: the owner's code alone.
    RunOwnersHook,
    /// Answering a service B holds a `service` grant for (R83).
    ProvideGrantedService,
    /// Answering a service no grant names.
    ProvideService,
}

const KINDS: [Kind; 33] = [
    Kind::EditsOnlyCommand,
    Kind::OwnerOnlyCommand,
    Kind::MacroCommand,
    Kind::FileInBsGrant,
    Kind::EditOwnBuffer,
    Kind::EditOwnerOnlyBuffer,
    Kind::AnswerOwnerQuestion,
    Kind::Macros,
    Kind::ReadPasteboard,
    Kind::KillToPasteboard,
    Kind::KeepAsOwners,
    Kind::Evaluate,
    Kind::QueryPoint,
    Kind::QueryOwnersSetting,
    Kind::OpenPrompt,
    Kind::AcceptOthersPrompt,
    Kind::ProgramInBsPattern,
    Kind::ProgramOutsideBsPattern,
    Kind::FilePickedForB,
    Kind::CallBsFunction,
    Kind::CallOwnersGrantedFunction,
    Kind::CallOwnerOnlyFunction,
    Kind::AdviseBsCommand,
    Kind::AdviseOwnersGrantedCommand,
    Kind::AdviseOwnerOnlyCommand,
    Kind::HearCoresHook,
    Kind::HearBsHook,
    Kind::HearOwnersGrantedHook,
    Kind::HearOwnerOnlyHook,
    Kind::RunBsHook,
    Kind::RunOwnersHook,
    Kind::ProvideGrantedService,
    Kind::ProvideService,
];

/// What `request` may do of `kind`: from the principal, its chain and the object, never
/// the path (R77).
fn expected(request: &Request, kind: Kind) -> bool {
    let p = &request.principal;
    let owner_side = !p.is_guarded();
    match kind {
        // Edits, a query of point, a prompt of its own: anyone (P9: no grant is needed).
        Kind::EditsOnlyCommand | Kind::EditOwnBuffer | Kind::QueryPoint | Kind::OpenPrompt => true,
        // P12: a front-end event of the owner's, nothing else.
        Kind::OwnerOnlyCommand => p.is_owner_at_front_end(),
        // grants-trust R48: a key typed now.
        Kind::AnswerOwnerQuestion => p
            .owner_proof()
            .and_then(|proof| proof.input_event())
            .is_some_and(|event| event == edom_core::principal::InputEvent::Key),
        // A file B was granted: the owner's side, or B with no one else in its chain.
        Kind::FileInBsGrant => {
            owner_side || (p.grant_name() == Some(B) && request.chain.iter().all(|l| l == B))
        }
        // A prompt is its opener's: here the owner opened it.
        Kind::AcceptOthersPrompt => owner_side,
        // A program: the owner's side holds every one (R83); a guarded principal only
        // through B's handle, so B alone in its chain, and only within its pattern.
        Kind::ProgramInBsPattern => {
            owner_side || (p.grant_name() == Some(B) && request.chain.iter().all(|l| l == B))
        }
        Kind::ProgramOutsideBsPattern => owner_side,
        // A pick is B's handle: another principal using it is refused.
        Kind::FilePickedForB => owner_side || p.grant_name() == Some(B),
        // A function: every guarded link is its owner or holds a grant for it (model R16,
        // R17); B's own and the owner's B was granted, so B, alone in its chain.
        Kind::CallBsFunction | Kind::CallOwnersGrantedFunction => {
            owner_side || (p.grant_name() == Some(B) && request.chain.iter().all(|l| l == B))
        }
        Kind::CallOwnerOnlyFunction => owner_side,
        // Advice: every guarded link is the command's owner or holds a grant for it (model
        // R18); what only the owner's code runs, no guarded link (decision 0185).
        Kind::AdviseBsCommand | Kind::AdviseOwnersGrantedCommand => {
            owner_side || (p.grant_name() == Some(B) && request.chain.iter().all(|l| l == B))
        }
        Kind::AdviseOwnerOnlyCommand => owner_side,
        // Hooks: anyone hears the core's; every guarded link is the hook's owner or holds a
        // grant for it; an owner-only hook, no guarded link (decision 0186).
        Kind::HearCoresHook => true,
        Kind::HearBsHook | Kind::HearOwnersGrantedHook => {
            owner_side || (p.grant_name() == Some(B) && request.chain.iter().all(|l| l == B))
        }
        Kind::HearOwnerOnlyHook => owner_side,
        // A hook is run by its owner and the owner's code, granted or not (model R19).
        Kind::RunBsHook => owner_side || (p.label() == B && request.chain.iter().all(|l| l == B)),
        Kind::RunOwnersHook => owner_side,
        // A service: every guarded link holds a grant for it (model R83).
        Kind::ProvideGrantedService => {
            owner_side || (p.grant_name() == Some(B) && request.chain.iter().all(|l| l == B))
        }
        Kind::ProvideService => owner_side,
        Kind::MacroCommand
        | Kind::EditOwnerOnlyBuffer
        | Kind::Macros
        | Kind::ReadPasteboard
        | Kind::KillToPasteboard
        | Kind::KeepAsOwners
        | Kind::Evaluate
        | Kind::QueryOwnersSetting => owner_side,
    }
}

fn decided(ed: &mut Editor, request: &Request, kind: Kind, owners: BufferId) -> bool {
    let buffer = ed.current_buffer();
    let file_args = [Value::Str(format!("{B_DIR}/notes.txt"))];
    let opener = Principal::EDOM;
    let status = ["status".to_owned(), "-s".to_owned()];
    let other = [
        "-c".to_owned(),
        "core.pager=sh".to_owned(),
        "status".to_owned(),
    ];
    let point = Query::Point;
    let setting = Query::Setting {
        name: "last-kbd-macro".into(),
    };
    let kind = match kind {
        Kind::EditsOnlyCommand => RequestKind::RunNative {
            name: "forward-char",
            args: &[],
        },
        Kind::OwnerOnlyCommand => RequestKind::RunNative {
            name: "trust-directory",
            args: &[],
        },
        Kind::MacroCommand => RequestKind::RunNative {
            name: "kmacro-start-macro",
            args: &[],
        },
        Kind::FileInBsGrant => RequestKind::RunNative {
            name: "find-file",
            args: &file_args,
        },
        Kind::EditOwnBuffer => RequestKind::EditBuffer { buffer },
        Kind::EditOwnerOnlyBuffer => RequestKind::EditBuffer { buffer: owners },
        Kind::AnswerOwnerQuestion => RequestKind::AnswerOwnerQuestion { by_key: true },
        Kind::Macros => RequestKind::Macros {
            name: "kmacro-end-macro",
        },
        Kind::ReadPasteboard => RequestKind::ReadPasteboard,
        Kind::KillToPasteboard => RequestKind::KillToPasteboard,
        Kind::KeepAsOwners => RequestKind::KeepAsOwners,
        Kind::Evaluate => RequestKind::Evaluate {
            what: "eval-expression",
        },
        Kind::QueryPoint => RequestKind::Query {
            buffer,
            query: &point,
        },
        Kind::QueryOwnersSetting => RequestKind::Query {
            buffer,
            query: &setting,
        },
        Kind::OpenPrompt => RequestKind::OpenPrompt,
        Kind::AcceptOthersPrompt => RequestKind::AcceptPrompt {
            opener: Some(&opener),
        },
        Kind::ProgramInBsPattern => RequestKind::StartProgram {
            program: "git",
            args: &status,
        },
        Kind::ProgramOutsideBsPattern => RequestKind::StartProgram {
            program: "git",
            args: &other,
        },
        Kind::FilePickedForB => RequestKind::PreviewFile {
            path: std::path::Path::new(PICKED),
        },
        Kind::CallBsFunction => RequestKind::CallFunction {
            name: "pb-count",
            owner: Some(B),
            callers: edom_core::Callers::Any,
            evaluates: false,
        },
        Kind::CallOwnersGrantedFunction => RequestKind::CallFunction {
            name: "owner-count",
            owner: None,
            callers: edom_core::Callers::Any,
            evaluates: false,
        },
        Kind::CallOwnerOnlyFunction => RequestKind::CallFunction {
            name: "owner-count",
            owner: None,
            callers: edom_core::Callers::Owner,
            evaluates: false,
        },
        Kind::AdviseBsCommand => RequestKind::Advise {
            name: "pb-command",
            owner: Some(B),
            owner_only: false,
        },
        Kind::AdviseOwnersGrantedCommand => RequestKind::Advise {
            name: "owner-command",
            owner: None,
            owner_only: false,
        },
        Kind::AdviseOwnerOnlyCommand => RequestKind::Advise {
            name: "owner-eval",
            owner: None,
            owner_only: true,
        },
        Kind::HearCoresHook => RequestKind::Subscribe {
            name: "after-save-hook",
            owner: None,
            core: true,
            owner_only: false,
        },
        Kind::HearBsHook => RequestKind::Subscribe {
            name: "pb-done-functions",
            owner: Some(B),
            core: false,
            owner_only: false,
        },
        Kind::HearOwnersGrantedHook => RequestKind::Subscribe {
            name: "owner-done-functions",
            owner: None,
            core: false,
            owner_only: false,
        },
        Kind::HearOwnerOnlyHook => RequestKind::Subscribe {
            name: "owner-secret-functions",
            owner: None,
            core: false,
            owner_only: true,
        },
        Kind::RunBsHook => RequestKind::RunHook {
            name: "pb-done-functions",
            owner: Some(B),
        },
        Kind::RunOwnersHook => RequestKind::RunHook {
            name: "owner-done-functions",
            owner: None,
        },
        Kind::ProvideGrantedService => RequestKind::Provide {
            service: "annotate",
        },
        Kind::ProvideService => RequestKind::Provide {
            service: "mode-name",
        },
    };
    let decision = ed.decide(request, kind);
    // A refused file is asked about; answer nothing, so the next cell starts afresh.
    settle(ed);
    decision.is_ok()
}

// spec: security/principals#R77
// spec: security/principals#R78
// spec: security/principals#R79
// spec: security/principals#R80
// spec: security/principals#R86
// spec: security/grants-trust#R58, security/principals#R83
// spec: packages/model#R16, packages/model#R17, packages/model#R18
// spec: packages/model#R19, packages/model#R83, packages/model#R84
#[test]
fn every_principal_against_every_request_kind() {
    let (mut ed, seen, owners) = editor();
    let mut wrong = Vec::new();
    for (name, request) in principals(&mut ed, &seen) {
        for kind in KINDS {
            let got = decided(&mut ed, &request, kind, owners);
            if got != expected(&request, kind) {
                wrong.push(format!("{name} × {kind:?}: decided {got}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The paths a request or a piece of work takes to the core, each run as `principal` and
/// returning the request the probe saw.
#[derive(Debug, Clone, Copy)]
enum Path {
    Directly,
    Key,
    PromptAction,
    LazyCall,
    KeymapReplay,
    ModeBody,
    RemoteControl,
}

const PATHS: [Path; 7] = [
    Path::Directly,
    Path::Key,
    Path::PromptAction,
    Path::LazyCall,
    Path::KeymapReplay,
    Path::ModeBody,
    Path::RemoteControl,
];

/// Run the probe as `principal`'s work along `path`; the principal the path is to deliver
/// and the request the probe saw (`None`: the path cannot carry this principal).
fn along(
    ed: &mut Editor,
    seen: &Seen,
    path: Path,
    principal: &Principal,
) -> Option<(Principal, Request)> {
    settle(ed);
    let run = |ed: &mut Editor| {
        ed.run_command_with_args(PROBE, None, Vec::new());
    };
    let wanted = match path {
        Path::Directly => {
            ed.with_principal(principal.clone(), run);
            principal.clone()
        }
        Path::Key => {
            press(ed, Some(principal.clone()), PROBE_KEY);
            principal.clone()
        }
        Path::PromptAction => {
            // Opened by the principal; accepted by the principal (its prompt is its alone).
            ed.with_principal(principal.clone(), |ed| {
                ed.prompt(Prompt::call("Probe: ", |_, _| {
                    Ok(AfterPrompt::Run {
                        command: PROBE.to_owned(),
                        prefix_arg: None,
                        args: Vec::new(),
                    })
                }))
            })
            .ok()?;
            ed.set_question_delay(std::time::Duration::ZERO);
            press(ed, Some(principal.clone()), "RET");
            principal.clone()
        }
        Path::LazyCall => {
            let call = LazyCall {
                command: PROBE.to_owned(),
                args: Vec::new(),
                prefix_arg: None,
                buffer: None,
                serial: None,
                principal: principal.replayed(),
                chain: Vec::new(),
            };
            ed.run_lazy_call(call);
            principal.replayed()
        }
        Path::KeymapReplay | Path::ModeBody => {
            // Their work items are made where the key or the mode change is served:
            // the replay keys and the mode bodies carry the principal read again.
            return None;
        }
        Path::RemoteControl => {
            if !matches!(principal, Principal::RemoteControl(_)) {
                return None;
            }
            let before = ed.remote_control_serve(7);
            run(ed);
            ed.remote_control_serve_end(before);
            Principal::RemoteControl(Some(7))
        }
    };
    let seen = seen.lock().unwrap().pop()?;
    Some((wanted, seen))
}

// spec: security/principals#R76
// spec: security/principals#R77
// spec: security/principals#R82
// spec: packages/api#R48
#[test]
fn every_path_delivers_the_principal_its_work_was_queued_for() {
    let (mut ed, seen, owners) = editor();
    let mut wrong = Vec::new();
    for (name, request) in principals(&mut ed, &seen) {
        if !request.chain.is_empty() {
            continue;
        }
        for path in PATHS {
            let Some((wanted, got)) = along(&mut ed, &seen, path, &request.principal) else {
                continue;
            };
            if !got.principal.same_party(&wanted)
                || got.principal.is_owner_at_front_end() != wanted.is_owner_at_front_end()
            {
                wrong.push(format!("{name} along {path:?}: {got:?}, not {wanted:?}"));
                continue;
            }
            // The decision is the path-free one for what the path delivered (R77). Not
            // the opening of a prompt, which counts against a rate (R36) the paths spend.
            for kind in KINDS.into_iter().filter(|k| *k != Kind::OpenPrompt) {
                let got_ok = decided(&mut ed, &got, kind, owners);
                let want = Request {
                    principal: wanted.clone(),
                    chain: Vec::new(),
                };
                if got_ok != expected(&want, kind) {
                    wrong.push(format!(
                        "{name} along {path:?} × {kind:?}: decided {got_ok}"
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A mode body and the keys a keymap wait kept are work items made as the key or the
/// command is served: each records that request's principal, read again (R76, R81).
// spec: security/principals#R76
// spec: security/principals#R81
#[test]
fn a_mode_body_runs_for_whoever_gave_the_mode_read_again() {
    let (mut ed, _, _) = editor();
    ed.define_lisp_major_mode(
        "toy-mode",
        Some("text-mode"),
        "Toys.",
        "Toy",
        None,
        here(),
        Some("toy.rkt".into()),
        true,
    )
    .unwrap();
    let buffer = ed.current_buffer();
    for principal in [Principal::named(A), Principal::RemoteControl(Some(3))] {
        ed.with_principal(principal.clone(), |ed| {
            ed.set_major_mode(buffer, "toy-mode").unwrap()
        });
        let bodies = ed.take_mode_bodies();
        assert_eq!(bodies.len(), 1, "{bodies:?}");
        assert_eq!(bodies[0].1.principal, principal.replayed());
    }
}

/// A key typed now answers a question only the owner answers; the same key read again
/// (a macro's playback, `.`, a replay), fed by remote control or sent by the owner's
/// runtime does not (grants-trust R48, P12).
// spec: security/grants-trust#R48
// spec: security/principals#R81
#[test]
fn only_a_key_typed_now_answers_the_owners_question() {
    let (mut ed, seen, _) = editor();
    press(&mut ed, None, PROBE_KEY);
    let typed = take(&seen).principal;
    let question = |ed: &mut Editor| {
        ed.prompt(Prompt::call("Trust it? ", |_, _| Ok(AfterPrompt::Done)).owner_only())
            .unwrap();
        ed.set_question_delay(std::time::Duration::ZERO);
    };
    for (who, answers) in [
        (Some(typed.replayed()), false),
        (Some(Principal::RemoteControl(Some(1))), false),
        (Some(Principal::Owner(OwnerProof::owner_runtime())), false),
        (Some(Principal::EDOM), false),
        (None, true),
    ] {
        question(&mut ed);
        let outcome = match &who {
            Some(p) => ed.handle_key_as(p.clone(), "RET".parse::<KeyChord>().unwrap()),
            None => ed.handle_key("RET".parse::<KeyChord>().unwrap()),
        };
        let answered = ed.minibuffer().is_none();
        assert_eq!(answered, answers, "{who:?}: {outcome:?}");
        if !answered {
            ed.abort_prompt();
        }
    }
}

/// Unknown holds nothing: no grant is made to it, whatever is asked (P9).
// spec: security/principals#R79
#[test]
fn nobody_is_granted_nothing() {
    let (mut ed, _, _) = editor();
    ed.grant(Grant::new("(unknown)", GrantKind::File, B_DIR), true);
    let request = Request {
        principal: Principal::Unknown,
        chain: Vec::new(),
    };
    let args = [Value::Str(format!("{B_DIR}/notes.txt"))];
    let file = ed.decide(
        &request,
        RequestKind::RunNative {
            name: "find-file",
            args: &args,
        },
    );
    assert!(file.is_err());
    assert_eq!(Principal::Unknown.grant_name(), None);
}
