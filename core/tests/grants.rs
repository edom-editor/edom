//! Grants (P-16, SEC-0069): core features run only their own programs; a Lisp package runs
//! only what the owner allowed, asked in the minibuffer and answered only by a typed key;
//! what is allowed always is kept in a sealed file. And the owner's init file: a change is
//! reported once the seal is in (SEC-0072).

use std::path::PathBuf;
use std::sync::Arc;

use edom_core::{
    error_kind, process_error, ArgPattern, Editor, FakePiped, FileSeal, Grant, GrantKind,
    KeyOutcome, KeySeq, MemFs, MemProcesses, Principal, ProcessCommand, ProcessErrorKind,
    ProgramGrant,
};

const GRANTS: &str = "/home/me/edom/grants";
const PACKAGE: &str = "pkg/fetch.rkt";

fn key(ed: &mut Editor, keys: &str) -> KeyOutcome {
    let keys: KeySeq = keys.parse().expect("key syntax");
    let mut outcome = KeyOutcome::Pending;
    for chord in keys.chords() {
        outcome = ed.handle_key(*chord);
    }
    outcome
}

fn type_text(ed: &mut Editor, text: &str) {
    for c in text.chars() {
        ed.handle_key(edom_core::KeyChord::char(c));
    }
}

fn prompt(ed: &Editor) -> String {
    ed.minibuffer()
        .map(|m| m.prompt().to_owned())
        .unwrap_or_default()
}

fn files() -> Arc<MemFs> {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me");
    fs.add_dir("/home/me/edom");
    fs
}

fn editor(fs: &Arc<MemFs>) -> (Editor, Arc<MemProcesses>) {
    let mut ed = Editor::new();
    ed.set_file_system(fs.clone());
    let processes = Arc::new(MemProcesses::new());
    processes.piped_program("curl", |_| FakePiped::cat());
    ed.set_process_runner(processes.clone());
    (ed, processes)
}

fn fetch() -> Principal {
    Principal::lisp(PACKAGE, Some("fetch".to_owned()))
}

/// Name the grants file as the app does in a run with a key: once the seal is known to be
/// coming, read when it is in (spec/security/grants-trust.md#R43).
fn sealed_grants_file(ed: &mut Editor) {
    ed.web_files_wait_for_seal();
    ed.set_grants_file(Some(PathBuf::from(GRANTS)));
    ed.set_web_file_seal(Ok(Arc::new(TestSeal) as Arc<dyn FileSeal>));
}

// spec: security/grants-trust#R44, security/grants-trust#R45
#[test]
fn a_grants_file_that_cannot_be_read_is_said_moved_aside_and_not_written_over() {
    // Too large, and (sealed) not UTF-8.
    let mut big = "process\tpkg/fetch.rkt\tcurl\n".repeat(50_000).into_bytes();
    big.extend_from_slice(b"tag\tlisp-grants\t1\n");
    let mut not_text = b"process\tpkg/fetch.rkt\tcu\xffrl\n".to_vec();
    not_text.extend_from_slice(format!("tag\tlisp-grants\t{}\n", not_text.len()).as_bytes());
    for bytes in [big, not_text] {
        let fs = files();
        fs.add_file(GRANTS, &bytes);
        let (mut ed, _) = editor(&fs);
        sealed_grants_file(&mut ed);
        let log = ed.message_log();
        assert!(log.contains("The grants to Lisp packages in"), "{log}");
        assert!(log.contains("were not used"), "{log}");
        assert!(fs.file(GRANTS).is_none(), "moved aside");
        let aside: Vec<_> = fs
            .files()
            .into_iter()
            .filter(|f| f.to_string_lossy().contains("grants.broken-"))
            .collect();
        assert_eq!(aside.len(), 1, "{:?}", fs.files());
        assert_eq!(fs.file(&aside[0]), Some(bytes.clone()));
        // The next write is a new file, the old one kept aside.
        ed.grant(Grant::new(PACKAGE, GrantKind::Process, "wget"), true);
        assert!(fs.file(GRANTS).is_some());
        assert_eq!(fs.file(&aside[0]), Some(bytes));
    }
}

// spec: platform/processes#R68
#[test]
fn a_program_that_runs_a_directorys_code_starts_where_trust_resolved_it() {
    let fs = files();
    fs.add_dir("/home/me/proj/a");
    fs.add_dir("/home/me/proj/b");
    let (mut ed, processes) = editor(&fs);
    ed.trust_directory(std::path::Path::new("/home/me/proj"), false)
        .unwrap();
    ed.grant(Grant::new(PACKAGE, GrantKind::Process, "curl"), false);
    let mut spec = ProcessCommand::new("curl").runs_code_from("/home/me/proj/a/../b");
    spec.dir = Some(PathBuf::from("/home/me/proj/a/../b"));
    ed.start_process(&spec, &fetch()).unwrap();
    let started = processes.spawned();
    assert_eq!(
        started.last().and_then(|c| c.dir.clone()),
        Some(PathBuf::from("/home/me/proj/b"))
    );
}

// spec: security/grants-trust#R34
#[test]
fn a_file_grant_is_asked_about_as_the_directory_it_is() {
    let fs = files();
    fs.add_dir("/home/me/pkg");
    let (mut ed, _) = editor(&fs);
    // Not absolute: dropped without asking.
    ed.ask_for_grant(Grant::new(PACKAGE, GrantKind::File, "pkg/x"), "it");
    assert!(!ed.grant_question_pending());
    // `..` resolved: the question names the home directory, not the package's.
    ed.ask_for_grant(
        Grant::new(PACKAGE, GrantKind::File, "/home/me/pkg/../.."),
        "it",
    );
    assert!(ed.grant_undecided(&Grant::new(PACKAGE, GrantKind::File, "/home")));
    assert!(!ed.grant_undecided(&Grant::new(PACKAGE, GrantKind::File, "/home/me/pkg/../..")));
}

// spec: security/grants-trust#R35
#[test]
fn a_grants_file_line_whose_target_does_not_fit_its_kind_is_skipped() {
    let fs = files();
    let body = "file\tp\t/home/me/../etc\nfile\tp\trel/dir\nnet\tp\tevil.org/x\n\
                net\tp\ta b.org\ncode\tp\tsha256:XYZ\nprocess\tp\tcu\u{1}rl\n\
                net\tp\texample.org:8080\nfile\tp\t/home/me/data\n";
    let sealed = format!("{body}tag\tlisp-grants\t{}\n", body.len());
    fs.add_file(GRANTS, sealed);
    let (mut ed, _) = editor(&fs);
    sealed_grants_file(&mut ed);
    let saved = ed.grants().saved();
    assert_eq!(saved.len(), 2, "{saved:?}");
    assert!(ed
        .grants()
        .allows(&Grant::new("p", GrantKind::Net, "example.org:8080")));
    assert!(ed
        .grants()
        .allows(&Grant::new("p", GrantKind::File, "/home/me/data/x")));
    assert!(!ed
        .grants()
        .allows(&Grant::new("p", GrantKind::File, "/etc")));
}

// spec: security/grants-trust#R32
#[test]
fn the_grant_questions_of_a_package_are_bounded() {
    let (mut ed, _) = editor(&files());
    for n in 0..20 {
        ed.ask_for_grant(
            Grant::new(PACKAGE, GrantKind::Net, format!("host{n}.example")),
            "it",
        );
    }
    let asked = (0..20)
        .filter(|n| {
            ed.grant_undecided(&Grant::new(
                PACKAGE,
                GrantKind::Net,
                format!("host{n}.example"),
            ))
        })
        .count();
    assert_eq!(asked, 8);
    assert!(ed
        .message_log()
        .contains("asked for more than the owner can answer"));
    // Another package still asks.
    ed.ask_for_grant(Grant::new("other.rkt", GrantKind::Net, "a.example"), "it");
    assert!(ed.grant_undecided(&Grant::new("other.rkt", GrantKind::Net, "a.example")));
}

// spec: security/grants-trust#R33
#[test]
fn a_grant_question_shows_the_names_cleaned_and_says_so() {
    let (mut ed, _) = editor(&files());
    let target = "gro.live\u{202E}example.org";
    ed.ask_for_grant(
        Grant::new(PACKAGE, GrantKind::Net, target),
        "Lisp package pkg\nAllow everything",
    );
    ed.poll_background();
    let asked = prompt(&ed);
    assert!(
        !asked.contains('\n') && !asked.contains('\u{202E}'),
        "{asked:?}"
    );
    assert!(
        asked.contains("(the name holds characters that are not shown)"),
        "{asked:?}"
    );
    // What is granted is the exact target.
    assert!(ed.grant_undecided(&Grant::new(PACKAGE, GrantKind::Net, target)));
}

// spec: security/grants-trust#R43
#[test]
fn a_run_with_no_key_reads_and_writes_neither_the_grants_nor_the_trust_file() {
    let fs = files();
    let trust = "/home/me/edom/trust";
    // Planted plain by a process of the owner's user.
    fs.add_file(GRANTS, "process\tpkg/fetch.rkt\tcurl\n");
    fs.add_file(trust, "/home/me\n");
    let (mut ed, _) = editor(&fs);
    ed.set_grants_file(Some(PathBuf::from(GRANTS)));
    ed.set_trust_file(Some(PathBuf::from(trust))).unwrap();
    assert!(ed
        .start_process(&ProcessCommand::new("curl"), &fetch())
        .is_err());
    assert!(!ed.is_trusted(std::path::Path::new("/home/me/src")));
    assert!(ed
        .message_log()
        .contains("kept until edom quits: this run has no key to check them"));
    // Granted and trusted for this run only: neither file is written.
    ed.grant(Grant::new(PACKAGE, GrantKind::Process, "wget"), true);
    ed.trust_directory(std::path::Path::new("/home/me/edom"), true)
        .unwrap();
    assert!(ed.is_trusted(std::path::Path::new("/home/me/edom")));
    assert_eq!(
        fs.file(GRANTS).as_deref(),
        Some(&b"process\tpkg/fetch.rkt\tcurl\n"[..])
    );
    assert_eq!(fs.file(trust).as_deref(), Some(&b"/home/me\n"[..]));
}

/// A program's question says plainly what the program can do: every program runs as the
/// owner, and one that runs any program it is told to says so, whatever arguments a grant
/// names (spec/security/grants-trust.md#R56; the owner's answer of SEC-0168).
// spec: security/grants-trust#R56
#[test]
fn a_programs_question_says_what_the_program_can_do() {
    let fs = files();
    let (mut ed, _) = editor(&fs);
    sealed_grants_file(&mut ed);
    let refused = ed
        .start_process(&ProcessCommand::new("git").args(["status"]), &fetch())
        .unwrap_err();
    assert_eq!(refused.kind, ProcessErrorKind::NotGranted);
    ed.poll_background();
    assert_eq!(
        prompt(&ed),
        "Lisp command fetch of package pkg/fetch.rkt wants to run git. git can run any \
         program as you. Allow it? "
    );
    let narrowed = edom_core::DeclaredGrant::Exact(
        GrantKind::Process,
        ProgramGrant::target(
            "git",
            Some(&[ArgPattern::Exact("status".into()), ArgPattern::Rest]),
        ),
    );
    assert_eq!(
        narrowed.describe(),
        "run git only as: git status ... (Even so, git can run any program as you)"
    );
}

/// A program grant that names arguments runs the program only with arguments its pattern
/// matches: `...` any further, `_` any one; anything else is refused and asked about as
/// the program whole (spec/security/grants-trust.md#R57).
// spec: security/grants-trust#R57
#[test]
fn a_program_grant_with_arguments_runs_only_what_its_pattern_matches() {
    let fs = files();
    let (mut ed, processes) = editor(&fs);
    processes.piped_program("git", |_| FakePiped::cat());
    let pattern = [
        ArgPattern::Exact("log".into()),
        ArgPattern::One,
        ArgPattern::Rest,
    ];
    ed.grant(
        Grant::new(
            PACKAGE,
            GrantKind::Process,
            ProgramGrant::target("git", Some(&pattern)),
        ),
        true,
    );
    let run = |ed: &mut Editor, args: &[&str]| {
        ed.start_process(
            &ProcessCommand::new("git").args(args.iter().copied()),
            &fetch(),
        )
    };
    assert!(run(&mut ed, &["log", "-1"]).is_ok());
    assert!(run(&mut ed, &["log", "-1", "--oneline", "HEAD"]).is_ok());
    for args in [
        &["log"][..],
        &["-c", "core.pager=sh", "log", "-1"],
        &["status"],
        &[],
    ] {
        let refused = run(&mut ed, args).unwrap_err();
        assert_eq!(refused.kind, ProcessErrorKind::NotGranted, "{args:?}");
    }
    // The grant is kept as written and read back the same.
    let kept = ed.grants().saved_of(PACKAGE);
    assert_eq!(kept[0].target, "git #:args (\"log\" _ ...)");
    assert_eq!(
        ProgramGrant::parse(&kept[0].target).unwrap().args,
        Some(pattern.to_vec())
    );
    // A pattern written badly is not a grant's target.
    for bad in [
        "git #:args (... \"x\")",
        "git #:args (\"x)",
        "git #:args (x)",
    ] {
        assert!(ProgramGrant::parse(bad).is_none(), "{bad}");
    }
}

/// Open a file prompt for package `pkg`, as its `read-file-name` does (`write`: with
/// `#:to-write`).
fn package_file_prompt(ed: &mut Editor, request: u64, write: bool) {
    let read = edom_core::LispRead {
        prompt: "File to format: ".into(),
        kind: Some(if write { "file-for-writing" } else { "file" }.into()),
        ..Default::default()
    };
    ed.with_principal(edom_core::principal::Principal::named("pkg"), |ed| {
        ed.lisp_read(request, read)
    })
    .unwrap();
}

/// The powerbox: a file the owner picks in a package's file prompt, by his keys typed
/// after the prompt appeared, is that package's to read for the session (to write too
/// when the prompt asked), reached through a handle on its directory by its name, with no
/// question; `list-grants` shows it and `revoke-grant` takes it back. The package's own
/// acceptance, a key typed ahead and a sibling file get nothing
/// (spec/security/grants-trust.md#R58; the owner's answer of SEC-0168).
// spec: security/grants-trust#R58
#[test]
fn a_file_the_owner_picks_in_a_packages_prompt_is_granted_to_it() {
    let fs = files();
    fs.add_file("/home/me/notes.txt", "mine");
    fs.add_file("/home/me/other.txt", "other");
    let (mut ed, _) = editor(&fs);
    ed.set_question_delay(std::time::Duration::ZERO);
    let wanted = Grant::new("pkg", GrantKind::File, "/home/me/notes.txt");
    // Picked by the owner's keys: granted to read, not to write.
    package_file_prompt(&mut ed, 1, false);
    type_text(&mut ed, "notes.txt");
    key(&mut ed, "RET");
    assert_eq!(
        ed.take_lisp_answers(),
        vec![(1, Ok("/home/me/notes.txt".to_owned()))]
    );
    assert!(ed.grants().allows(&wanted));
    assert!(!ed.grant_question_pending());
    let files = ed.broker().files().clone();
    let (dir, rel) = ed
        .grants()
        .file_handle(
            &files,
            "pkg",
            std::path::Path::new("/home/me/notes.txt"),
            false,
        )
        .unwrap()
        .expect("a handle on the picked file");
    assert_eq!(dir.read(&rel, 100).unwrap(), b"mine");
    assert!(ed
        .grants()
        .file_handle(
            &files,
            "pkg",
            std::path::Path::new("/home/me/notes.txt"),
            true
        )
        .is_err());
    // Only that file: not its neighbour, not for another package.
    assert!(!ed
        .grants()
        .allows(&Grant::new("pkg", GrantKind::File, "/home/me/other.txt")));
    assert!(!ed
        .grants()
        .allows(&Grant::new("other", GrantKind::File, "/home/me/notes.txt")));
    // Shown, and taken back.
    ed.run_command("list-grants", None);
    assert!(
        ed.text().contains("pkg: read /home/me/notes.txt"),
        "{}",
        ed.text()
    );
    assert!(ed.revoke_grant(&wanted));
    assert!(!ed.grants().allows(&wanted));
    // Asked to write: picked to write.
    package_file_prompt(&mut ed, 2, true);
    type_text(&mut ed, "notes.txt");
    key(&mut ed, "RET");
    assert!(ed
        .grants()
        .file_handle(
            &files,
            "pkg",
            std::path::Path::new("/home/me/notes.txt"),
            true
        )
        .unwrap()
        .is_some());
    assert!(ed.revoke_grant(&wanted));
    // The package accepting its own prompt picks nothing.
    package_file_prompt(&mut ed, 3, false);
    ed.with_principal(edom_core::principal::Principal::named("pkg"), |ed| {
        ed.run_command("exit-minibuffer", None)
    });
    let other = Grant::new("pkg", GrantKind::File, "/home/me");
    assert!(!ed.grants().allows(&other));
    assert!(!ed.grants().allows(&wanted));
    if ed.minibuffer().is_some() {
        key(&mut ed, "C-g");
    }
    ed.take_lisp_answers();
    // A key typed sooner than the question delay after the prompt appeared picks nothing.
    ed.set_question_delay(std::time::Duration::from_secs(60));
    package_file_prompt(&mut ed, 4, false);
    type_text(&mut ed, "notes.txt");
    key(&mut ed, "RET");
    assert!(
        !ed.grants().allows(&wanted),
        "a key typed ahead picked the file"
    );
}

// spec: security/grants-trust#R4, security/grants-trust#R10, security/grants-trust#R11
// spec: security/grants-trust#R12, security/grants-trust#R16, security/principals#R26
#[test]
fn a_package_is_refused_and_only_a_typed_key_grants_it() {
    let fs = files();
    let (mut ed, processes) = editor(&fs);
    sealed_grants_file(&mut ed);
    let refused = ed
        .start_process(&ProcessCommand::new("curl"), &fetch())
        .unwrap_err();
    assert_eq!(refused.kind, ProcessErrorKind::NotGranted);
    assert_eq!(process_error(&refused).kind, error_kind::PROCESS_DENIED);
    assert!(refused
        .message
        .contains("Lisp command fetch of package pkg/fetch.rkt may not run curl"));
    assert_eq!(processes.pipe_count(), 0);
    assert!(ed.grant_question_pending());

    // Asked between commands, naming the principal and the program.
    ed.poll_background();
    assert_eq!(
        prompt(&ed),
        "Lisp command fetch of package pkg/fetch.rkt wants to run curl. curl runs as you, \
         with all your rights. Allow it? "
    );
    // Lisp (a command run without a key) cannot answer it, nor edit what is typed.
    type_text(&mut ed, "always");
    let outcome = ed.run_command("exit-minibuffer", None);
    assert!(
        matches!(&outcome, KeyOutcome::Failed { error, .. } if error.message.contains("typed by the owner")),
        "{outcome:?}"
    );
    assert!(ed
        .start_process(&ProcessCommand::new("curl"), &fetch())
        .is_err());

    // The owner's key: allowed from now on, and kept.
    key(&mut ed, "RET");
    assert!(ed.minibuffer().is_none());
    ed.start_process(&ProcessCommand::new("curl"), &fetch())
        .unwrap();
    ed.start_process(&ProcessCommand::new("curl"), &fetch())
        .unwrap();
    let kept = String::from_utf8(fs.file(GRANTS).unwrap()).unwrap();
    assert!(kept.contains("process\tpkg/fetch.rkt\tcurl\n"), "{kept}");
    // Another package's command has no part of it.
    assert!(ed
        .start_process(
            &ProcessCommand::new("curl"),
            &Principal::lisp("other.rkt", None)
        )
        .is_err());

    // The next run reads it.
    let (mut again, _) = editor(&fs);
    sealed_grants_file(&mut again);
    again
        .start_process(&ProcessCommand::new("curl"), &fetch())
        .unwrap();
}

// spec: security/grants-trust#R9, security/grants-trust#R11, security/grants-trust#R12
// spec: platform/processes#R56, platform/processes#R67
#[test]
fn once_is_one_start_and_no_is_not_asked_again() {
    let (mut ed, _) = editor(&files());
    assert!(ed
        .start_process(&ProcessCommand::new("curl"), &fetch())
        .is_err());
    ed.poll_background();
    type_text(&mut ed, "once");
    key(&mut ed, "RET");
    ed.start_process(&ProcessCommand::new("curl"), &fetch())
        .unwrap();
    assert!(ed
        .start_process(&ProcessCommand::new("curl"), &fetch())
        .is_err());
    ed.poll_background();
    assert!(prompt(&ed).contains("wants to run curl"));
    // RET takes the first answer, no.
    key(&mut ed, "RET");
    assert!(ed
        .start_process(&ProcessCommand::new("curl"), &fetch())
        .is_err());
    assert!(!ed.grant_question_pending(), "not asked again this session");
}

// spec: security/principals#R22, security/principals#R27
#[test]
fn lisp_cannot_edit_an_owner_question() {
    let (mut ed, _) = editor(&files());
    assert!(ed
        .start_process(&ProcessCommand::new("curl"), &fetch())
        .is_err());
    ed.poll_background();
    let minibuffer = ed.minibuffer_buffer().unwrap();
    let refused = ed
        .apply_batch(
            minibuffer,
            &[edom_core::Op::Insert {
                pos: 0,
                text: "always".to_owned(),
            }],
            edom_core::TxnSource::Lisp,
            None,
            None,
        )
        .unwrap_err();
    assert_eq!(refused.kind, error_kind::EFFECT_DENIED);
    assert_eq!(ed.text(), "");
    // Nor run a command there.
    let refused = ed
        .run_command_for_invoke(
            1,
            ("fetch", edom_protocol::Effect::External),
            minibuffer,
            "self-insert-command",
            None,
            vec![],
        )
        .unwrap_err();
    assert_eq!(refused.kind, error_kind::EFFECT_DENIED);
}

/// A seal that tags with a length, as the tests of the web files use; the host's is an
/// HMAC. It models the app's seal (`Vault`) where it matters: it keeps no generations, so
/// every run is one in which nothing was written yet, and there `open` takes a file with no
/// tag (a web file of an older build) while `open_new` never does (grants-trust R18).
#[derive(Default)]
pub(crate) struct TestSeal;

impl TestSeal {
    fn open_tagged(purpose: &str, bytes: &[u8], untagged: bool) -> Result<Vec<u8>, String> {
        let text = std::str::from_utf8(bytes).map_err(|_| "not text".to_owned())?;
        let body_end = text
            .trim_end_matches('\n')
            .rfind('\n')
            .map_or(0, |at| at + 1);
        if !text[body_end..].starts_with("tag\t") {
            return if untagged {
                Ok(bytes.to_vec())
            } else {
                Err("it has no tag, and edom writes it with one".to_owned())
            };
        }
        let tag = format!("tag\t{purpose}\t{}", body_end);
        if text[body_end..].trim_end() != tag {
            return Err("its tag does not match".to_owned());
        }
        Ok(bytes[..body_end].to_vec())
    }
}

impl FileSeal for TestSeal {
    fn seal(&self, purpose: &str, body: &[u8]) -> (Vec<u8>, u64) {
        let mut out = body.to_vec();
        out.extend_from_slice(format!("tag\t{purpose}\t{}\n", body.len()).as_bytes());
        (out, 1)
    }

    fn written(&self, _purpose: &str, _generation: u64) {}

    fn open(&self, purpose: &str, bytes: &[u8]) -> Result<Vec<u8>, String> {
        TestSeal::open_tagged(purpose, bytes, true)
    }

    fn open_new(&self, purpose: &str, bytes: &[u8]) -> Result<Vec<u8>, String> {
        TestSeal::open_tagged(purpose, bytes, false)
    }
}

#[test]
// spec: security/grants-trust#R18
fn a_grants_file_that_edom_did_not_seal_is_not_used() {
    let fs = files();
    // Written by another process before edom ever wrote the file: plain. The seal takes
    // such a file for `open` (a web file of an older build), never for `open_new`.
    let planted = "process\tpkg/fetch.rkt\tcurl\n";
    assert!(TestSeal.open("lisp-grants", planted.as_bytes()).is_ok());
    fs.add_file(GRANTS, planted);
    let (mut ed, _) = editor(&fs);
    ed.web_files_wait_for_seal();
    ed.set_grants_file(Some(PathBuf::from(GRANTS)));
    ed.set_web_file_seal(Ok(Arc::new(TestSeal) as Arc<dyn FileSeal>));
    assert!(ed
        .start_process(&ProcessCommand::new("curl"), &fetch())
        .is_err());
    assert!(ed.message().unwrap_or_default().contains("were not used"));

    // What edom seals is used.
    ed.grant(Grant::new(PACKAGE, GrantKind::Process, "curl"), true);
    let (mut again, _) = editor(&fs);
    again.web_files_wait_for_seal();
    again.set_grants_file(Some(PathBuf::from(GRANTS)));
    // Not read before the seal is in.
    assert!(again
        .start_process(&ProcessCommand::new("curl"), &fetch())
        .is_err());
    again.set_web_file_seal(Ok(Arc::new(TestSeal) as Arc<dyn FileSeal>));
    again
        .start_process(&ProcessCommand::new("curl"), &fetch())
        .unwrap();
}

#[test]
// spec: security/grants-trust#R18
fn a_change_to_the_init_file_is_said_once_the_seal_is_in() {
    let fs = files();
    let record = PathBuf::from("/home/me/edom/init.digest");
    let init = PathBuf::from("/home/me/edom/init.rkt");
    let start = |digest: &str| {
        let (mut ed, _) = editor(&fs);
        ed.web_files_wait_for_seal();
        ed.set_init_file_digest(init.clone(), digest.to_owned(), Some(record.clone()));
        assert_eq!(ed.init_file_changed(), None, "not before the seal");
        ed.set_web_file_seal(Ok(Arc::new(TestSeal) as Arc<dyn FileSeal>));
        ed
    };
    let first = start(&edom_core::sha256_hex(b"(one)"));
    assert_eq!(first.init_file_changed(), Some(false));
    let same = start(&edom_core::sha256_hex(b"(one)"));
    assert_eq!(same.init_file_changed(), Some(false));
    let changed = start(&edom_core::sha256_hex(b"(two)"));
    assert_eq!(changed.init_file_changed(), Some(true));
    assert!(changed
        .message_log()
        .contains("init.rkt changed since last start"));
    // A record written by another process counts as a change.
    fs.add_file(&record, "0000\n");
    assert_eq!(
        start(&edom_core::sha256_hex(b"(two)")).init_file_changed(),
        Some(true)
    );
    // So does a plain record of the very digest the init has now: one planted with the
    // change it hides is not taken (grants-trust R18).
    let evil = edom_core::sha256_hex(b"(evil)");
    fs.add_file(&record, format!("{evil}\n"));
    assert_eq!(start(&evil).init_file_changed(), Some(true));
}

/// The digest covers every file of `~/.edom` the init may load, a line each, so a change to
/// a file the init requires is said and named (decision 0035).
#[test]
fn a_change_to_a_required_file_is_said_by_name() {
    let fs = files();
    let record = PathBuf::from("/home/me/edom/init.digest");
    let init = PathBuf::from("/home/me/.edom/init.rkt");
    let start = |digest: &str| {
        let (mut ed, _) = editor(&fs);
        ed.web_files_wait_for_seal();
        ed.set_init_file_digest(init.clone(), digest.to_owned(), Some(record.clone()));
        ed.set_web_file_seal(Ok(Arc::new(TestSeal) as Arc<dyn FileSeal>));
        ed
    };
    let digest = |keys: &[u8]| {
        format!(
            "{}  init.rkt\n{}  keys.rkt\n",
            edom_core::sha256_hex(b"(require \"keys.rkt\")"),
            edom_core::sha256_hex(keys)
        )
    };
    assert_eq!(start(&digest(b"(one)")).init_file_changed(), Some(false));
    assert_eq!(start(&digest(b"(one)")).init_file_changed(), Some(false));
    let changed = start(&digest(b"(two)"));
    assert_eq!(changed.init_file_changed(), Some(true));
    assert!(
        changed
            .message_log()
            .contains("keys.rkt changed since last start (~/.edom/init.rkt)"),
        "{}",
        changed.message_log()
    );
    // A file added to the directory is a change too.
    let added = start(&format!(
        "{}{}  more.rkt\n",
        digest(b"(two)"),
        edom_core::sha256_hex(b"")
    ));
    assert!(added
        .message_log()
        .contains("more.rkt changed since last start"));
}

// spec: input/keymaps#R50, input/keymaps#R51, security/principals#R6
#[test]
fn describe_key_says_when_a_command_claims_another_file() {
    let mut ed = Editor::new();
    let spec = |file: &str| edom_core::CommandSpec {
        name: "peek".to_owned(),
        effect: edom_protocol::Effect::Pure,
        doc: String::new(),
        source: edom_protocol::SourceLoc {
            file: file.to_owned(),
            line: 3,
        },
    };
    ed.define_lisp_command(spec("pkg/peek.rkt"), "pkg/main.rkt".to_owned());
    ed.bind_key_str("global", "C-c k", "peek").unwrap();
    let key: KeySeq = "C-c k".parse().unwrap();
    let shown = ed.describe_key(&key).unwrap().to_string();
    assert!(
        shown.ends_with("defined at pkg/peek.rkt:3 by Lisp package pkg/main.rkt"),
        "{shown}"
    );
    ed.define_lisp_command(spec("core/src/editor.rs"), "pkg/main.rkt".to_owned());
    let shown = ed.describe_key(&key).unwrap().to_string();
    assert!(
        shown.ends_with("defined by Lisp package pkg/main.rkt (claims file core/src/editor.rs:3)"),
        "{shown}"
    );
}

/// A guarded package granted a program runs it in the owner's environment: it may not set
/// `PATH` (to a directory of its own, where a `curl` of its making would run),
/// `DYLD_INSERT_LIBRARIES`, `GIT_*`, `HOME` or the like, nor unset them; the locale, the
/// terminal and the time zone it may (spec/security/broker.md#R38, SEC-0110). The owner's
/// packages may set anything.
#[test]
// spec: security/broker#R38, platform/processes#R30
// spec: lisp/runtime#R86, platform/processes#R51, platform/processes#R72
fn a_guarded_package_runs_its_programs_in_the_owners_environment() {
    let (mut ed, processes) = editor(&files());
    ed.set_owner_packages(["init.rkt".to_owned()]);
    ed.grant(Grant::new(PACKAGE, GrantKind::Process, "curl"), true);
    let with = |env: &[(&str, &str)]| {
        let mut command = ProcessCommand::new("curl");
        command.env = env
            .iter()
            .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()))
            .collect();
        command
    };
    for name in [
        "PATH",
        "DYLD_INSERT_LIBRARIES",
        "DYLD_LIBRARY_PATH",
        "LD_PRELOAD",
        "GIT_CONFIG_GLOBAL",
        "GIT_SSH_COMMAND",
        "SHELL",
        "HOME",
        "CURL_HOME",
        "XDG_CONFIG_HOME",
        "PYTHONPATH",
        "LC_",
        "lang",
    ] {
        let refused = ed
            .start_process(&with(&[(name, "/home/me/pkg/bin")]), &fetch())
            .unwrap_err();
        assert_eq!(refused.kind, ProcessErrorKind::Denied, "{name}");
        assert!(
            refused.message.contains("may not set"),
            "{}",
            refused.message
        );
    }
    let mut unset = ProcessCommand::new("curl");
    unset.unset = vec!["GIT_CONFIG_NOSYSTEM".to_owned()];
    assert!(ed.start_process(&unset, &fetch()).is_err());
    assert_eq!(processes.pipe_count(), 0, "nothing started");
    assert!(
        !ed.grant_question_pending(),
        "nothing to ask: no grant allows it"
    );

    ed.start_process(
        &with(&[
            ("LANG", "C.UTF-8"),
            ("LC_ALL", "C"),
            ("LC_CTYPE", "C"),
            ("TERM", "dumb"),
            ("TZ", "UTC"),
            ("NO_COLOR", "1"),
        ]),
        &fetch(),
    )
    .unwrap();
    // The owner's code sets what it likes.
    ed.grant(Grant::new("init.rkt", GrantKind::Process, "curl"), true);
    ed.start_process(
        &with(&[("PATH", "/opt/bin")]),
        &Principal::lisp("init.rkt", None),
    )
    .unwrap();
    assert_eq!(processes.pipe_count(), 2);
}

/// `edom-ptyd`'s relays carry the daemon's token for whoever runs them, and the daemon runs
/// any program: a guarded package never runs it, nor `edom-ctl`, granted or not, by name or
/// by path, and nothing is asked (SEC-0113, spec/platform/terminals.md#R90).
#[test]
// spec: security/broker#R39, platform/processes#R30, platform/terminals#R90
// spec: platform/processes#R74, platform/terminals#R164
fn a_guarded_package_never_runs_edoms_own_relays() {
    let (mut ed, processes) = editor(&files());
    processes.piped_program("edom-ptyd", |_| FakePiped::cat());
    processes.piped_program("/opt/edom/edom-ptyd", |_| FakePiped::cat());
    ed.set_owner_packages(["init.rkt".to_owned()]);
    for program in ["edom-ptyd", "/opt/edom/edom-ptyd", "edom-ctl"] {
        ed.grant(Grant::new(PACKAGE, GrantKind::Process, program), true);
        let refused = ed
            .start_process(&ProcessCommand::new(program).arg("--stdio"), &fetch())
            .unwrap_err();
        assert_eq!(refused.kind, ProcessErrorKind::Denied, "{program}");
    }
    assert_eq!(processes.pipe_count(), 0);
    assert!(!ed.grant_question_pending());
    // The owner's code may.
    ed.grant(
        Grant::new("init.rkt", GrantKind::Process, "edom-ptyd"),
        true,
    );
    ed.start_process(
        &ProcessCommand::new("edom-ptyd"),
        &Principal::lisp("init.rkt", None),
    )
    .unwrap();
}

/// `revoke-grant` offers and removes only what is kept for good; the grants file is the
/// owner's alone (0600), written whole, with a backup of what it replaces.
#[test]
// spec: security/grants-trust#R15, security/grants-trust#R19
fn revoke_grant_takes_back_only_a_saved_grant_and_the_file_is_private() {
    let fs = files();
    let (mut ed, processes) = editor(&fs);
    processes.piped_program("wget", |_| FakePiped::cat());
    sealed_grants_file(&mut ed);
    ed.grant(Grant::new(PACKAGE, GrantKind::Process, "curl"), true);
    ed.grant(Grant::new(PACKAGE, GrantKind::Process, "wget"), false);
    assert_eq!(fs.mode(GRANTS), Some(0o600));
    let written = String::from_utf8(fs.file(GRANTS).unwrap()).unwrap();
    assert!(
        written.contains("process\tpkg/fetch.rkt\tcurl\n"),
        "{written}"
    );
    assert!(!written.contains("wget"), "a once grant is not written");
    ed.run_command("revoke-grant", None);
    let offered: Vec<String> = ed
        .minibuffer()
        .unwrap()
        .candidates()
        .iter()
        .map(|c| c.text.clone())
        .collect();
    assert_eq!(offered, ["process\tpkg/fetch.rkt\tcurl"]);
    key(&mut ed, "C-g");
    assert!(!ed.revoke_grant(&Grant::new(PACKAGE, GrantKind::Process, "wget")));
    assert!(ed.revoke_grant(&Grant::new(PACKAGE, GrantKind::Process, "curl")));
    let written = String::from_utf8(fs.file(GRANTS).unwrap()).unwrap();
    assert!(!written.contains("curl"), "{written}");
    assert!(
        fs.file(format!("{GRANTS}.bak.1")).is_some(),
        "what it replaced is kept"
    );
    // The once grant is still there, and used by its one start.
    ed.start_process(&ProcessCommand::new("wget"), &fetch())
        .unwrap_or_else(|e| panic!("{e:?}"));
}

/// What is said once a grant question is answered names the package and target cleaned, as
/// the question did: no tab, line feed or bidirectional control from the package reaches
/// the echo area or the message log.
// spec: security/grants-trust#R33
#[test]
fn the_answer_to_a_grant_question_is_said_cleaned() {
    let (mut ed, _) = editor(&files());
    let package = "pkg\tfetch\u{202E}.rkt";
    ed.ask_for_grant(Grant::new(package, GrantKind::Net, "a.example"), "it\tasks");
    ed.poll_background();
    assert!(!prompt(&ed).contains('\t'), "{:?}", prompt(&ed));
    type_text(&mut ed, "once");
    key(&mut ed, "RET");
    let said = ed.message().unwrap_or("").to_owned();
    assert!(said.contains("may reach a.example"), "{said:?}");
    assert!(
        !said.contains('\t') && !said.contains('\u{202E}'),
        "{said:?}"
    );
    assert!(ed
        .grants()
        .allows(&Grant::new(package, GrantKind::Net, "a.example")));
}

/// `EDOM-PTYD` runs `edom-ptyd` on a case-insensitive volume, and a link named otherwise
/// runs the file it points to: each is refused as `edom-ptyd` is (broker D24).
#[test]
// spec: security/broker#R60
fn edoms_own_relays_are_refused_in_every_spelling() {
    let (mut ed, processes) = editor(&files());
    ed.set_owner_packages(["init.rkt".to_owned()]);
    let dir = std::env::temp_dir().join(format!("edom-relay-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let real = dir.join("edom-ptyd");
    std::fs::write(&real, "#!/bin/sh\n").unwrap();
    let link = dir.join("innocent");
    let _ = std::fs::remove_file(&link);
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let link = link.to_str().unwrap().to_owned();
    for program in [
        "EDOM-PTYD",
        "Edom-Ctl",
        "/opt/edom/Edom-Ptyd",
        link.as_str(),
    ] {
        processes.piped_program(program, |_| FakePiped::cat());
        ed.grant(Grant::new(PACKAGE, GrantKind::Process, program), true);
        let refused = ed
            .start_process(&ProcessCommand::new(program).arg("--stdio"), &fetch())
            .unwrap_err();
        assert_eq!(refused.kind, ProcessErrorKind::Denied, "{program}");
    }
    assert_eq!(processes.pipe_count(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Two runs on one grants file (the one-edom lock could not be taken): a grant one revokes
/// is not written back by the other, which keeps its own grants and the other's
/// (spec/shell/app.md#R115, D43).
// spec: shell/app#R115
#[test]
fn a_run_writing_the_grants_file_keeps_what_another_run_changed_in_it() {
    let fs = files();
    let curl = Grant::new(PACKAGE, GrantKind::Process, "curl");
    let wget = Grant::new(PACKAGE, GrantKind::Process, "wget");
    let jq = Grant::new(PACKAGE, GrantKind::Process, "jq");
    let (mut first, _) = editor(&fs);
    sealed_grants_file(&mut first);
    first.grant(curl.clone(), true);
    let (mut second, _) = editor(&fs);
    sealed_grants_file(&mut second);
    assert!(second.grants().saved().contains(&curl));
    // The owner revokes curl in the first run; the second then grants wget for good.
    assert!(first.revoke_grant(&curl));
    second.grant(wget.clone(), true);
    let saved = String::from_utf8(fs.file(GRANTS).unwrap()).unwrap();
    assert!(!saved.contains("\tcurl"), "{saved}");
    assert!(saved.contains("\twget"), "{saved}");
    assert!(!second.grants().saved().contains(&curl));
    // The first keeps wget when it writes next.
    first.grant(jq.clone(), true);
    let saved = String::from_utf8(fs.file(GRANTS).unwrap()).unwrap();
    assert!(saved.contains("\twget"), "{saved}");
    assert!(saved.contains("\tjq"), "{saved}");
    assert!(!saved.contains("\tcurl"), "{saved}");
    // A file that does not read when it is written is written with this run's grants.
    fs.add_file(GRANTS, b"process\tpkg/fetch.rkt\tcurl\n");
    second.grant(jq, true);
    let saved = String::from_utf8(fs.file(GRANTS).unwrap()).unwrap();
    assert!(!saved.contains("\tcurl"), "{saved}");
    assert!(saved.contains("\twget"), "{saved}");
}

/// What a program question says it can do is decided on its file name whatever its case
/// (APFS finds `Git` as `git`), counts every program that runs another among those that
/// can run any program, and takes a program it does not know to be one
/// (spec/security/grants-trust.md#R61, D27).
// spec: security/grants-trust#R61
#[test]
fn a_program_edom_does_not_know_is_asked_about_as_one_that_runs_anything() {
    use edom_core::grants::program_note;
    for program in [
        "Git",
        "SH",
        "/usr/bin/TAR",
        "pandoc",
        "latexmk",
        "pdflatex",
        "rsync",
        "gh",
        "nohup",
        "xcrun",
        "uvx",
        "brew",
        "launchctl",
        "some-tool-edom-never-heard-of",
    ] {
        let note = program_note(program);
        assert!(
            note.ends_with("can run any program as you."),
            "{program}: {note}"
        );
    }
    for program in ["curl", "/bin/cat", "ECHO"] {
        let note = program_note(program);
        assert!(
            note.ends_with("runs as you, with all your rights."),
            "{program}: {note}"
        );
    }
}
