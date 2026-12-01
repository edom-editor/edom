//! Packages in other languages (decision 0193, package model step 14): a package whose
//! manifest, `edom-package.sexp`, names a program as its runtime, loaded by the owner's
//! `use-package` from a directory of his, trusted by his typed answer, and run by the core
//! under Seatbelt as `Principal::Package(NAME)`. The program is `edom-test-runtime`
//! (`tests/integration/src/bin`), a client of the protocol written in Rust with `std` alone,
//! as a runtime in another language would be: it asks `api-info`, defines commands and
//! edits through transactions.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use edom_integration::boundary::{messages, prompt, pump_for, pump_until, session_with};
use edom_integration::{press, type_text, TempDir};
use edom_lisp_host::{SandboxState, Session};

/// The program, as Cargo built it.
const RUNTIME: &str = env!("CARGO_BIN_EXE_edom-test-runtime");

const BUDGET: Duration = Duration::from_secs(30);

/// Write package `name` into its own directory below `tmp`: `bin/run`, a copy of the test
/// runtime, and `edom-package.sexp` naming it with `args`, asking for no power. Returns the
/// directory.
fn program_package(tmp: &TempDir, name: &str, args: &[&str]) -> PathBuf {
    let dir = tmp.path().join("src").join(name);
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::copy(RUNTIME, dir.join("bin/run")).unwrap();
    let args: String = args.iter().map(|a| format!(" {a:?}")).collect();
    std::fs::write(
        dir.join("edom-package.sexp"),
        format!(
            ";; A package in another language: its program speaks edom's protocol.\n\
             (define-package {name}\n  #:version \"1.0\"\n  \
             #:description \"A program speaking the protocol\"\n  \
             #:runtime (program \"bin/run\"{args})\n  #:powers ())\n"
        ),
    )
    .unwrap();
    dir
}

/// A session whose owner's init declares the package in `dir` with `use-package NAME
/// #:load-path DIR #:demand #t`, once the owner has trusted it by typing `yes`; returns the
/// trust question too.
fn trusted(tmp: &TempDir, name: &str, dir: &Path) -> (Session, String) {
    let init = format!(
        "(use-package {name} #:load-path {:?} #:demand #t)\n",
        dir.display()
    );
    let mut s = session_with(tmp, &init, &[], BUDGET);
    pump_until(&mut s, "the trust question", |s| {
        prompt(s).starts_with(&format!("Trust package {name}"))
    });
    let question = prompt(&s);
    // Nothing of it runs before the owner says yes.
    assert!(s.alone_runtimes().is_empty(), "{:?}", s.alone_runtimes());
    type_text(&mut s, "yes");
    press(&mut s, "RET");
    assert!(s.editor.package_trusted(name), "{}", messages(&s));
    (s, question)
}

/// [`trusted`], then pumped until it has loaded.
fn loaded(tmp: &TempDir, name: &str, dir: &Path) -> (Session, String) {
    let (mut s, question) = trusted(tmp, name, dir);
    pump_until(&mut s, "the program loaded", |s| {
        s.editor
            .fetched_info(name)
            .is_some_and(|info| info.state == "loaded")
    });
    (s, question)
}

/// Run `command` in a buffer of its own and pump until its text holds `want`.
fn run_in_new_buffer(s: &mut Session, command: &str, want: &str) -> String {
    let buffer = s.editor.create_buffer(&format!("*{command}*"));
    s.editor.switch_to_buffer(buffer).unwrap();
    s.run_command(command, None);
    pump_until(s, &format!("{command} edited"), |s| {
        s.editor.text().contains(want)
    });
    s.editor.text()
}

fn skip_without_sandbox() -> bool {
    if !edom_lisp_host::sandbox::available() {
        edom_test_support::skip("sandbox", "/usr/bin/sandbox-exec is missing or refuses");
        return true;
    }
    false
}

/// The whole path: the trust question names the program; once trusted, the core starts it
/// in a runtime of its own, never the owner's or the shared sandbox; it asks `api-info`,
/// defines a command, and that command edits the buffer through one transaction, which
/// undo takes back. Its commands are the package's.
// spec: packages-system/packages#R122, packages-system/packages#R123, packages/model#R89, packages/model#R88, packages/model#R25
#[test]
fn a_program_runtime_asks_api_info_defines_a_command_and_edits_through_a_transaction() {
    if skip_without_sandbox() {
        return;
    }
    let tmp = TempDir::new("runtimes-path");
    let dir = program_package(&tmp, "toyprog", &[]);
    let (mut s, question) = loaded(&tmp, "toyprog", &dir);
    assert!(
        question.contains("a program (bin/run) in a sandbox of its own"),
        "{question}"
    );
    assert!(
        question.contains("nothing beyond its own directory"),
        "{question}"
    );
    // A runtime of its own, running; neither the owner's nor the shared one holds it.
    assert_eq!(
        s.alone_runtimes(),
        vec![("toyprog".to_owned(), SandboxState::Running)]
    );
    let host = s.alone_host_ref("toyprog").expect("its runtime");
    assert!(host.holds_package("toyprog"));
    assert!(!s.host_ref().unwrap().holds_package("toyprog"));
    assert!(s
        .sandbox_host_ref()
        .is_none_or(|h| !h.holds_package("toyprog")));
    let p = s
        .editor
        .packages()
        .into_iter()
        .find(|p| p.name == "toyprog")
        .unwrap();
    assert_eq!(p.kind, edom_core::PackageKind::Program);
    assert!(p.commands.contains(&"prog-insert".to_owned()), "{p:?}");
    assert_eq!(
        s.editor.command_package("prog-insert"),
        Some("toyprog"),
        "its commands are the package's"
    );

    // api-info answered it, and its command edits through the core's transactions.
    let text = run_in_new_buffer(&mut s, "prog-insert", "hello from a program");
    let count = edom_protocol::api_info::operations().len();
    assert_eq!(
        text,
        format!("hello from a program ({count} operations)"),
        "{}",
        messages(&s)
    );
    press(&mut s, "C-/");
    assert_eq!(s.editor.text(), "", "one undo step takes it back");
}

/// What its manifest does not grant is refused at the core's choke points, with no question
/// to the owner: a program, a file, a host, a key in a keymap not its own, and naming
/// another package (one principal per connection).
// spec: packages-system/packages#R123, packages/model#R89, packages/model#R25, security/broker#R90
#[test]
fn a_program_runtime_is_refused_what_its_manifest_does_not_grant() {
    if skip_without_sandbox() {
        return;
    }
    let tmp = TempDir::new("runtimes-refused");
    let dir = program_package(&tmp, "refprog", &[]);
    let (mut s, _) = loaded(&tmp, "refprog", &dir);
    let text = run_in_new_buffer(&mut s, "prog-refused", "claim:");
    assert_eq!(
        text,
        "process:process-denied file:not-granted net:not-granted bind:not-allowed \
         claim:effect-denied",
        "{}",
        messages(&s)
    );
    // Asked nothing: a package that asks for no power is refused every kind without a
    // question (packages-system R118).
    assert_eq!(prompt(&s), "");
    assert!(s.editor.command("prog-as-owner").is_none());
}

/// The program itself reaches nothing of the machine: no file outside its directories, no
/// home, no network, no other program; its environment is the sandbox's list and its own
/// `TMPDIR`; it inherited no descriptor but its standard streams.
// spec: security/broker#R89, security/broker#R93, packages/model#R25, packages/model#R89
#[test]
fn the_program_is_confined_by_seatbelt_and_inherits_nothing() {
    if skip_without_sandbox() {
        return;
    }
    // The program it tries to run is there: refused, not missing.
    assert!(Path::new("/bin/echo").is_file());
    let tmp = TempDir::new("runtimes-probe");
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let outside = outside.canonicalize().unwrap();
    // The owner's home as the test has it (the program's HOME may be the sandbox's own).
    let home = std::env::var("HOME").unwrap_or_else(|_| "/Users".to_owned());
    let dir = program_package(
        &tmp,
        "probeprog",
        &[
            "--probe-dir",
            outside.to_str().unwrap(),
            "--probe-home",
            &home,
        ],
    );
    let (mut s, _) = loaded(&tmp, "probeprog", &dir);
    let text = run_in_new_buffer(&mut s, "prog-probe", "fds:");
    assert_eq!(
        text,
        "read:denied home:denied net:denied unix:denied exec:denied write:denied stat:denied \
         homestat:denied tmp:ok env:ok fds:none",
        "{}",
        messages(&s)
    );
    assert!(!outside.join("escaped").exists());
}

/// A program that floods the core with queries before reading any answer is held back by
/// the connection's bounded queues: the editor's thread never waits on it, every query is
/// answered, and the command ends.
// spec: security/broker#R91
#[test]
fn a_program_that_floods_its_connection_never_holds_up_the_editor() {
    if skip_without_sandbox() {
        return;
    }
    let tmp = TempDir::new("runtimes-flood");
    let dir = program_package(&tmp, "floodprog", &[]);
    let (mut s, _) = loaded(&tmp, "floodprog", &dir);
    let buffer = s.editor.create_buffer("*flood*");
    s.editor.switch_to_buffer(buffer).unwrap();
    s.run_command("prog-flood", None);
    let start = Instant::now();
    let mut longest = Duration::ZERO;
    while !s.editor.text().contains("flooded:") {
        let pumped = Instant::now();
        s.pump();
        longest = longest.max(pumped.elapsed());
        assert!(
            start.elapsed() < Duration::from_secs(120),
            "{}",
            messages(&s)
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(s.editor.text(), "flooded:20000");
    // The pump serves a slice and returns: generous for a loaded machine.
    assert!(longest < Duration::from_secs(2), "a pump took {longest:?}");
}

/// A program that exits stops its runtime alone: said once, its commands fail until
/// `restart-lisp`, nothing restarts it by itself, and the owner's runtime goes on.
// spec: security/broker#R92
#[test]
fn a_program_that_exits_stops_its_runtime_and_nothing_else() {
    if skip_without_sandbox() {
        return;
    }
    let tmp = TempDir::new("runtimes-exit");
    let dir = program_package(&tmp, "exitprog", &[]);
    let (mut s, _) = loaded(&tmp, "exitprog", &dir);
    s.run_command("prog-exit", None);
    pump_until(&mut s, "its runtime stopped", |s| {
        s.alone_runtimes()
            .iter()
            .any(|(_, state)| matches!(state, SandboxState::Stopped(_)))
    });
    pump_for(&mut s, Duration::from_millis(200));
    assert!(
        messages(&s).contains("The runtime of exitprog stopped"),
        "{}",
        messages(&s)
    );
    assert!(
        s.host_ref().unwrap().is_alive(),
        "the owner's runtime goes on"
    );
    // Its command no longer runs, and it is not started again.
    s.run_command("prog-insert", None);
    pump_for(&mut s, Duration::from_millis(200));
    assert_eq!(s.editor.text(), "");
    assert!(matches!(s.alone_runtimes()[0].1, SandboxState::Stopped(_)));
}

/// A program that never says `hello` is given up at its startup deadline, and one that
/// sends what is not a message is closed at once: either way the package does not load,
/// the owner is told why, and edom never runs it any other way.
// spec: security/broker#R92, packages-system/packages#R123
#[test]
fn a_program_that_is_silent_or_speaks_garbage_does_not_load() {
    if skip_without_sandbox() {
        return;
    }
    for (name, mode) in [("silentprog", "silent"), ("garbageprog", "garbage")] {
        let tmp = TempDir::new(&format!("runtimes-{mode}"));
        let dir = program_package(&tmp, name, &["--mode", mode]);
        let (mut s, _) = trusted(&tmp, name, &dir);
        pump_until(&mut s, "the load failed", |s| {
            s.editor
                .fetched_info(name)
                .is_some_and(|info| info.state.starts_with("failed"))
        });
        assert!(
            messages(&s).contains(&format!(
                "{name} does not run: its sandboxed runtime did not start"
            )),
            "{}",
            messages(&s)
        );
        assert!(matches!(
            s.alone_runtimes()[0].1,
            SandboxState::Unavailable(_)
        ));
        assert!(s.host_ref().unwrap().is_alive());
    }
}

/// The program that runs is the copy of the file the owner trusted: a change to it after
/// the trust is not run, and a package whose manifest names its program through `env` or
/// outside its directory is refused before any question.
// spec: packages-system/packages#R122, security/broker#R89
#[test]
fn only_the_trusted_bytes_run_and_a_bad_runtime_field_is_refused() {
    if skip_without_sandbox() {
        return;
    }
    // Changed between the trust question and the load: the copy is checked against the
    // digest the owner trusted, so the changed bytes never run.
    let tmp = TempDir::new("runtimes-changed");
    let dir = program_package(&tmp, "changedprog", &[]);
    let init = format!(
        "(use-package changedprog #:load-path {:?} #:demand #t)\n",
        dir.display()
    );
    let mut s = session_with(&tmp, &init, &[], BUDGET);
    pump_until(&mut s, "the trust question", |s| {
        prompt(s).starts_with("Trust package changedprog")
    });
    let mut bytes = std::fs::read(dir.join("bin/run")).unwrap();
    bytes.extend_from_slice(b"changed");
    std::fs::write(dir.join("bin/run"), bytes).unwrap();
    type_text(&mut s, "yes");
    press(&mut s, "RET");
    pump_until(&mut s, "the load refused or asked again", |s| {
        s.editor
            .fetched_info("changedprog")
            .is_some_and(|info| info.state.starts_with("failed"))
            || prompt(s).starts_with("Trust package changedprog")
    });
    if prompt(&s).is_empty() {
        assert!(
            messages(&s).contains("bin/run changed after you trusted it"),
            "{}",
            messages(&s)
        );
    }
    assert!(
        !s.alone_runtimes()
            .iter()
            .any(|(_, state)| *state == SandboxState::Running),
        "{:?}",
        s.alone_runtimes()
    );
    drop(s);

    let tmp = TempDir::new("runtimes-bad");
    for (runtime, why) in [
        ("(program \"../escape\")", "is not a file of the package"),
        ("(program \"/bin/sh\")", "is not a file of the package"),
        ("(program \"bin/missing\")", "bin/missing"),
        ("(lisp \"x\")", "#:runtime is (program FILE ARG ...)"),
    ] {
        let dir = tmp.path().join("bad");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("edom-package.sexp"),
            format!("(define-package bad #:version \"1\" #:runtime {runtime})\n"),
        )
        .unwrap();
        let error =
            edom_core::package::store::manifest_of(&dir, "edom-package.sexp").expect_err(runtime);
        assert!(error.contains(why), "{runtime}: {error}");
    }
    // A #! line through env finds its interpreter on PATH: refused.
    let dir = tmp.path().join("env");
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::write(dir.join("bin/run"), "#!/usr/bin/env python3\n").unwrap();
    std::fs::write(
        dir.join("edom-package.sexp"),
        "(define-package envprog #:runtime (program \"bin/run\"))\n",
    )
    .unwrap();
    let error = edom_core::package::store::manifest_of(&dir, "edom-package.sexp").unwrap_err();
    assert!(error.contains("finds the interpreter on PATH"), "{error}");
    // A Lisp file names no program.
    std::fs::write(
        dir.join("envprog.rkt"),
        "#lang control\n(define-package envprog #:runtime (program \"bin/run\"))\n",
    )
    .unwrap();
    let error = edom_core::package::store::manifest_of(&dir, "envprog.rkt").unwrap_err();
    assert!(error.contains("only in edom-package.sexp"), "{error}");
}

/// A script runs under the interpreter its `#!` line names, an absolute path: the trust
/// question names it, and the profile lets the program exec that interpreter and nothing
/// else. The interpreter here is the test runtime itself, which takes the script's path
/// as its first argument and ignores it.
// spec: packages-system/packages#R122, packages-system/packages#R123, security/broker#R89
#[test]
fn a_script_runs_under_the_interpreter_its_hash_bang_line_names() {
    if skip_without_sandbox() {
        return;
    }
    let tmp = TempDir::new("runtimes-script");
    let dir = program_package(&tmp, "scriptprog", &[]);
    let interpreter = Path::new(RUNTIME).canonicalize().unwrap();
    std::fs::write(
        dir.join("bin/run"),
        format!(
            "#!{}\n;; a script in a language of its own\n",
            interpreter.display()
        ),
    )
    .unwrap();
    let (mut s, question) = loaded(&tmp, "scriptprog", &dir);
    assert!(
        question.contains(&format!(
            "a program (bin/run run by {}) in a sandbox of its own",
            interpreter.display()
        )),
        "{question}"
    );
    let text = run_in_new_buffer(&mut s, "prog-insert", "hello from a program");
    assert!(text.starts_with("hello from a program ("), "{text}");
}

/// An interpreter among the package's own files, where they lie, would run bytes nobody
/// checked: refused, and the program never starts.
// spec: security/broker#R89
#[test]
fn an_interpreter_of_the_packages_own_is_refused() {
    if skip_without_sandbox() {
        return;
    }
    let tmp = TempDir::new("runtimes-own-interpreter");
    let dir = program_package(&tmp, "ownprog", &[]);
    std::fs::rename(dir.join("bin/run"), dir.join("bin/interp")).unwrap();
    let interp = dir.join("bin/interp").canonicalize().unwrap();
    std::fs::write(dir.join("bin/run"), format!("#!{}\n", interp.display())).unwrap();
    let (mut s, _) = trusted(&tmp, "ownprog", &dir);
    pump_until(&mut s, "the load refused", |s| {
        s.editor
            .fetched_info("ownprog")
            .is_some_and(|info| info.state.starts_with("failed"))
    });
    assert!(
        messages(&s).contains("a file of its own: name that program as its runtime instead"),
        "{}",
        messages(&s)
    );
    assert!(s.alone_runtimes().is_empty(), "{:?}", s.alone_runtimes());
}
