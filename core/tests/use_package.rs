//! `use-package` (decision 0065): packages fetched with git from a local repository made in a
//! temporary directory (no network), at their pin; the lock file; nothing runs before the
//! owner trusts the content; trust pinned to the content hash; grants held to the
//! declaration; lazy loading on the first command or hook; built-in packages configured by
//! the same form; disable and delete.

use edom_core::principal::Principal;
use std::path::{Path, PathBuf};
use std::process::Command as Git;
use std::time::{Duration, Instant};

use edom_core::{
    CommandSpec, Declaration, DeclaredGrant, Editor, Effect, Grant, GrantKind, KeyChord,
    KeyOutcome, KeySeq, SourceLoc, Value,
};

/// A fresh directory for one test.
fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("edom-use-package-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Git::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(["-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"])
        .args(["-c", "init.defaultBranch=main"])
        .args(args)
        .current_dir(dir)
        .env_remove("GIT_DIR")
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// A repository at `dir/src` with `foo.rkt` at v1 (tagged) and returns that commit.
fn source_repo(dir: &Path) -> (PathBuf, String) {
    let src = dir.join("src");
    std::fs::create_dir_all(&src).unwrap();
    git(&src, &["init", "-q"]);
    std::fs::write(src.join("foo.rkt"), "#lang control\n(define version 1)\n").unwrap();
    std::fs::create_dir_all(src.join("lib")).unwrap();
    std::fs::write(src.join("lib/util.rkt"), "#lang control\n").unwrap();
    git(&src, &["add", "."]);
    git(&src, &["commit", "-qm", "one"]);
    git(&src, &["tag", "v1"]);
    let v1 = git(&src, &["rev-parse", "HEAD"]);
    (src, v1)
}

/// A second commit on the source's branch.
fn commit_again(src: &Path, text: &str) -> String {
    std::fs::write(src.join("foo.rkt"), text).unwrap();
    git(src, &["commit", "-qam", "again"]);
    git(src, &["rev-parse", "HEAD"])
}

fn decl(name: &str, src: &Path) -> Declaration {
    Declaration {
        name: name.to_owned(),
        source: Some(src.to_string_lossy().into_owned()),
        ..Declaration::default()
    }
}

fn editor(store: &Path) -> Editor {
    let mut ed = Editor::new();
    ed.set_package_store(Some(store.to_owned())).unwrap();
    ed
}

/// Run background work until the fetches are done.
fn settle(ed: &mut Editor) {
    let start = Instant::now();
    loop {
        ed.poll_background();
        if !ed.packages_fetching() {
            ed.poll_background();
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "fetch did not finish"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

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
        ed.handle_key(KeyChord::char(c));
    }
}

fn prompt(ed: &Editor) -> String {
    ed.minibuffer()
        .map(|m| m.prompt().to_owned())
        .unwrap_or_default()
}

/// Answer the owner's trust question as the owner: a typed answer and RET.
fn answer(ed: &mut Editor, with: &str) {
    assert!(prompt(ed).starts_with("Trust package"), "{:?}", prompt(ed));
    type_text(ed, with);
    key(ed, "RET");
    assert!(ed.minibuffer().is_none());
}

fn lock(store: &Path) -> String {
    std::fs::read_to_string(store.join("packages.lock")).unwrap_or_default()
}

/// What the runtime would do with a `load-package`: define the package's command and say
/// it loaded.
fn runtime_loads(ed: &mut Editor, name: &str, commands: &[&str]) {
    let loads = ed.take_package_loads();
    assert_eq!(loads.len(), 1, "{loads:?}");
    assert_eq!(loads[0].name, name);
    for command in commands {
        ed.define_lisp_command(
            CommandSpec {
                name: (*command).to_owned(),
                effect: Effect::Local,
                doc: String::new(),
                source: SourceLoc {
                    file: format!("{name}.rkt"),
                    line: 1,
                },
            },
            name.to_owned(),
        );
    }
    ed.package_loaded(name, Ok(()));
}

// spec: packages-system/packages#R40, packages-system/packages#R41, packages-system/packages#R44
// spec: packages-system/packages#R48
#[test]
fn a_package_is_fetched_at_its_pin_and_the_lock_keeps_it_there() {
    let dir = temp("pin");
    let (src, v1) = source_repo(&dir);
    let later = commit_again(&src, "#lang control\n(define version 2)\n");
    let store = dir.join("store");
    let mut ed = editor(&store);
    ed.use_package(Declaration {
        pin: Some("v1".into()),
        ..decl("foo", &src)
    })
    .unwrap();
    // Nothing happens while the init files load.
    assert!(!ed.packages_fetching());
    ed.use_packages_init_loaded();
    settle(&mut ed);
    let checkout = store.join("foo").join(&v1);
    assert_eq!(
        std::fs::read_to_string(checkout.join("foo.rkt")).unwrap(),
        "#lang control\n(define version 1)\n"
    );
    // A checkout is what was trusted, not a place to edit.
    assert!(std::fs::metadata(checkout.join("foo.rkt"))
        .unwrap()
        .permissions()
        .readonly());
    let info = ed.fetched_info("foo").unwrap();
    assert_eq!(info.commit.as_deref(), Some(v1.as_str()));
    assert!(info.content.as_deref().unwrap().starts_with("sha256:"));
    let text = lock(&store);
    assert!(
        text.contains(&format!(
            "foo\t{}\tv1\t{v1}\t{}\t-\t-\n",
            src.display(),
            info.content.as_deref().unwrap()
        )),
        "{text}"
    );

    // Without a pin, the default branch; the lock keeps that commit across restarts though
    // the branch moves on.
    let mut ed = editor(&store);
    ed.use_package(decl("foo", &src)).unwrap();
    ed.use_packages_init_loaded();
    settle(&mut ed);
    assert_eq!(
        ed.fetched_info("foo").unwrap().commit.as_deref(),
        Some(later.as_str())
    );
    let newest = commit_again(&src, "#lang control\n(define version 3)\n");
    let mut again = editor(&store);
    again.use_package(decl("foo", &src)).unwrap();
    again.use_packages_init_loaded();
    settle(&mut again);
    assert_eq!(
        again.fetched_info("foo").unwrap().commit.as_deref(),
        Some(later.as_str())
    );

    // package-update resolves the pin anew and keeps the commit before; rollback goes back.
    again.package_update("foo").unwrap();
    settle(&mut again);
    assert_eq!(
        again.fetched_info("foo").unwrap().commit.as_deref(),
        Some(newest.as_str())
    );
    assert!(
        lock(&store).contains(&format!("\t{newest}\t")),
        "{}",
        lock(&store)
    );
    assert!(
        lock(&store).contains(&format!("\t{later}\tsha256:")),
        "{}",
        lock(&store)
    );
    again.package_rollback("foo").unwrap();
    settle(&mut again);
    assert_eq!(
        again.fetched_info("foo").unwrap().commit.as_deref(),
        Some(later.as_str())
    );
    // Only the current and the previous checkouts are kept.
    let kept: Vec<String> = std::fs::read_dir(store.join("foo"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.len() == 40)
        .collect();
    assert_eq!(kept.len(), 2, "{kept:?}");

    // A pin that names nothing says so.
    let mut bad = editor(&store);
    bad.use_package(Declaration {
        pin: Some("v9".into()),
        ..decl("foo", &src)
    })
    .unwrap();
    bad.use_packages_init_loaded();
    settle(&mut bad);
    let state = bad.fetched_info("foo").unwrap().state;
    assert!(
        state.contains("#:pin \"v9\" is not a tag, branch or commit"),
        "{state}"
    );
}

// spec: packages-system/packages#R56, packages-system/packages#R58
#[test]
fn nothing_runs_before_the_owner_trusts_it_and_only_a_typed_key_does() {
    let dir = temp("trust");
    let (src, v1) = source_repo(&dir);
    let store = dir.join("store");
    let mut ed = editor(&store);
    ed.use_package(Declaration {
        pin: Some("v1".into()),
        grants: vec![
            DeclaredGrant::Ask(GrantKind::Net),
            DeclaredGrant::Exact(GrantKind::Process, "git".into()),
        ],
        ..decl("foo", &src)
    })
    .unwrap();
    ed.use_packages_init_loaded();
    settle(&mut ed);
    // Fetched, not loaded: the runtime is asked for nothing.
    assert!(ed.take_package_loads().is_empty());
    assert!(!ed.package_trusted("foo"));
    let question = prompt(&ed);
    assert!(question.contains("Trust package foo from"), "{question}");
    assert!(
        question.contains(&format!("at v1 = {}", &v1[..12])),
        "{question}"
    );
    assert!(question.contains("sha256:"), "{question}");
    assert!(
        question.contains("ask to reach the network; run git"),
        "{question}"
    );
    // Lisp cannot answer it.
    type_text(&mut ed, "yes");
    let outcome = ed.run_command("exit-minibuffer", None);
    assert!(
        matches!(&outcome, KeyOutcome::Failed { error, .. } if error.message.contains("typed by the owner")),
        "{outcome:?}"
    );
    assert!(ed.take_package_loads().is_empty());
    key(&mut ed, "RET");
    assert!(ed.package_trusted("foo"));
    // Loaded at once (no triggers), with every file's digest.
    let loads = ed.take_package_loads();
    assert_eq!(loads.len(), 1);
    assert_eq!(loads[0].main, "foo.rkt");
    let files: Vec<&str> = loads[0].files.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(files, ["foo.rkt", "lib/util.rkt"]);
    // The exact grant came with the trust, kept with it in the grants.
    assert!(ed
        .grants()
        .allows(&Grant::new("foo", GrantKind::Process, "git")));
    let info = ed.fetched_info("foo").unwrap();
    assert_eq!(info.trust, "trusted");
    let listing = ed.packages_text();
    assert!(listing.contains("trust: trusted"), "{listing}");
    assert!(
        listing.contains(&format!("at v1 = {}", &v1[..12])),
        "{listing}"
    );

    // "no" is remembered for the session: not asked again on the next start of it.
    let mut other = editor(&store);
    other.use_package(decl("bar", &src)).unwrap();
    other.use_packages_init_loaded();
    settle(&mut other);
    answer(&mut other, "no");
    other.package_trust_again("bar").unwrap();
    other.poll_background();
    answer(&mut other, "session");
    assert_eq!(
        other.fetched_info("bar").unwrap().trust,
        "trusted until edom quits"
    );
}

// spec: packages-system/packages#R41, packages-system/packages#R46, packages-system/packages#R55
// spec: packages-system/packages#R58, packages-system/packages#R59, packages-system/packages#R74
// spec: packages-system/packages#R75
#[test]
fn trust_is_pinned_to_the_content() {
    let dir = temp("hash");
    let (src, v1) = source_repo(&dir);
    let store = dir.join("store");
    let mut ed = editor(&store);
    ed.use_package(decl("foo", &src)).unwrap();
    ed.use_packages_init_loaded();
    settle(&mut ed);
    answer(&mut ed, "yes");
    assert_eq!(ed.take_package_loads().len(), 1);
    let first = ed.fetched_info("foo").unwrap().content.unwrap();

    // An update is other content: asked again, and not loaded until then.
    commit_again(&src, "#lang control\n(define version 2)\n");
    ed.package_update("foo").unwrap();
    settle(&mut ed);
    let second = ed.fetched_info("foo").unwrap().content.unwrap();
    assert_ne!(first, second);
    assert!(!ed.package_trusted("foo"));
    assert!(prompt(&ed).starts_with("Trust package foo"));
    key(&mut ed, "C-g");

    // A rollback to content trusted before needs no question.
    ed.package_rollback("foo").unwrap();
    settle(&mut ed);
    assert!(ed.package_trusted("foo"));
    assert!(ed.minibuffer().is_none());

    // A checkout changed on disk is not the locked content: refused, not asked about.
    let checkout = store.join("foo").join(&v1);
    let file = checkout.join("foo.rkt");
    let mut perms = std::fs::metadata(&file).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    perms.set_readonly(false);
    std::fs::set_permissions(&file, perms).unwrap();
    std::fs::write(&file, "#lang control\n(evil)\n").unwrap();
    let mut changed = editor(&store);
    changed.use_package(decl("foo", &src)).unwrap();
    changed.use_packages_init_loaded();
    settle(&mut changed);
    let state = changed.fetched_info("foo").unwrap().state;
    assert!(
        state.contains("not") && state.contains("packages.lock"),
        "{state}"
    );
    assert!(changed.take_package_loads().is_empty());
    assert!(changed.minibuffer().is_none());
    // package-install makes the checkout again, and it is the trusted content.
    changed.package_install("foo").unwrap();
    settle(&mut changed);
    assert_eq!(changed.fetched_info("foo").unwrap().content.unwrap(), first);
}

// spec: packages-system/packages#R36, packages-system/packages#R70
#[test]
fn grants_it_did_not_declare_are_refused_without_asking() {
    let dir = temp("grants");
    let (src, _) = source_repo(&dir);
    let store = dir.join("store");
    let mut ed = editor(&store);
    // Granted before, by some earlier declaration: no longer.
    ed.grant(Grant::new("foo", GrantKind::File, "/tmp"), true);
    ed.use_package(Declaration {
        grants: vec![DeclaredGrant::Ask(GrantKind::Net)],
        ..decl("foo", &src)
    })
    .unwrap();
    assert!(!ed
        .grants()
        .allows(&Grant::new("foo", GrantKind::File, "/tmp")));
    // A declared kind is asked about, as for any Lisp package.
    ed.ask_for_grant(
        Grant::new("foo", GrantKind::Net, "example.com"),
        "Lisp package foo",
    );
    assert!(ed.grant_question_pending());
    key(&mut ed, "C-g");
    // Another is refused at once, saying why.
    let mut ed = editor(&store);
    ed.use_package(decl("foo", &src)).unwrap();
    ed.ask_for_grant(
        Grant::new("foo", GrantKind::Process, "curl"),
        "Lisp package foo",
    );
    assert!(!ed.grant_question_pending());
    let message = ed.message().unwrap_or_default().to_owned();
    assert!(
        message.contains("has no processes in #:grants"),
        "{message}"
    );
    // Other packages are not held to a declaration.
    ed.ask_for_grant(
        Grant::new("pkg.rkt", GrantKind::Process, "curl"),
        "Lisp package pkg.rkt",
    );
    assert!(ed.grant_question_pending());
}

// spec: packages-system/packages#R32, packages-system/packages#R37, packages-system/packages#R39
// spec: packages-system/packages#R69, packages-system/packages#R71
#[test]
fn a_lazy_package_loads_on_its_first_command_and_runs_it() {
    let dir = temp("lazy");
    let (src, _) = source_repo(&dir);
    let store = dir.join("store");
    let mut ed = editor(&store);
    ed.use_package(Declaration {
        commands: vec!["foo-do".into()],
        modes: vec!["foo-mode".into()],
        ..decl("foo", &src)
    })
    .unwrap();
    // The stubs exist from the declaration on, so keys can be bound to them.
    assert!(ed.is_lazy_stub("foo-do") && ed.is_lazy_stub("foo-mode"));
    ed.bind_key_str("global", "C-c f", "foo-do").unwrap();
    ed.use_packages_init_loaded();
    settle(&mut ed);
    // A lazy package is asked about once fetched; trusted, it is still not loaded.
    answer(&mut ed, "yes");
    assert!(ed.take_package_loads().is_empty());
    assert!(ed
        .fetched_info("foo")
        .unwrap()
        .state
        .contains("loads on first use"));

    // The first use loads it; once loaded, the command runs as itself.
    let outcome = key(&mut ed, "C-c f");
    assert!(matches!(outcome, KeyOutcome::Ran { .. }), "{outcome:?}");
    assert!(ed
        .message()
        .unwrap_or_default()
        .contains("Loading package foo for foo-do"));
    runtime_loads(&mut ed, "foo", &["foo-do"]);
    assert!(!ed.is_lazy_stub("foo-do"));
    let calls = ed.take_lazy_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].command, "foo-do");
    // The key is bound to the real command now, and runs it in Lisp.
    assert!(matches!(key(&mut ed, "C-c f"), KeyOutcome::Remote(_)));
    // A trigger the package does not define says so.
    let outcome = ed.run_command("foo-mode", None);
    assert!(
        matches!(&outcome, KeyOutcome::Failed { error, .. } if error.message.contains("does not define foo-mode")),
        "{outcome:?}"
    );
}

/// The package's `define-derived-mode` of a major mode its declaration names in `#:modes`:
/// what the runtime does once it loads the package.
fn runtime_defines_major_mode(ed: &mut Editor, name: &str, mode: &str) {
    ed.define_lisp_major_mode(
        mode,
        Some("prog-mode"),
        "A toy major mode.",
        "Foo",
        None,
        SourceLoc {
            file: format!("{name}.rkt"),
            line: 1,
        },
        Some(name.to_owned()),
        false,
    )
    .unwrap_or_else(|e| panic!("{mode}: {}", e.message));
}

/// A package declared lazily with the major mode `foo-mode` in `#:modes`, fetched and
/// trusted, not loaded; `auto-mode-alist` gives `.foo` and `.rs` files that mode.
fn lazy_major_mode_package(tag: &str) -> (PathBuf, Editor) {
    let dir = temp(tag);
    let (src, _) = source_repo(&dir);
    let store = dir.join("store");
    let mut ed = editor(&store);
    ed.use_package(Declaration {
        modes: vec!["foo-mode".into()],
        ..decl("foo", &src)
    })
    .unwrap();
    let pair = |regexp: &str| {
        Value::List(vec![
            Value::Str(regexp.into()),
            Value::Str("foo-mode".into()),
        ])
    };
    ed.set_setting(
        "auto-mode-alist",
        Value::List(vec![pair("\\.foo\\'"), pair("\\.rs\\'")]),
    )
    .unwrap();
    ed.use_packages_init_loaded();
    settle(&mut ed);
    answer(&mut ed, "yes");
    assert!(ed.take_package_loads().is_empty());
    assert!(ed.is_lazy_stub("foo-mode"));
    (dir, ed)
}

/// A lazy package's major mode is a stub until it loads; its own `define-derived-mode`
/// replaces the stub, as a minor mode's `define-mode` does.
// spec: input/settings-hooks-modes#R40, packages-system/packages#R37
#[test]
fn a_lazy_packages_major_mode_replaces_its_stub() {
    let (_dir, mut ed) = lazy_major_mode_package("major-stub");
    let outcome = ed.run_command("foo-mode", None);
    assert!(matches!(outcome, KeyOutcome::Ran { .. }), "{outcome:?}");
    let loads = ed.take_package_loads();
    assert_eq!(loads.len(), 1, "{loads:?}");
    runtime_defines_major_mode(&mut ed, "foo", "foo-mode");
    ed.package_loaded("foo", Ok(()));
    assert!(!ed.is_lazy_stub("foo-mode"));
    let calls = ed.take_lazy_calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    let buffer = ed.current_buffer();
    for call in calls {
        ed.run_lazy_call(call);
    }
    assert_eq!(ed.major_mode(buffer), Some("foo-mode"));
    // A name that is a command, not a stub, is still refused.
    let here = SourceLoc {
        file: "foo.rkt".into(),
        line: 1,
    };
    ed.define_lisp_command(
        CommandSpec {
            name: "foo-other-mode".into(),
            effect: Effect::Local,
            doc: String::new(),
            source: here.clone(),
        },
        "foo".into(),
    );
    let refused = ed.define_lisp_major_mode(
        "foo-other-mode",
        None,
        "",
        "",
        None,
        here,
        Some("foo".into()),
        false,
    );
    assert!(
        refused
            .as_ref()
            .is_err_and(|e| e.message == "foo-other-mode is a command already"),
        "{refused:?}"
    );
}

/// Opening a file whose `auto-mode-alist` entry names a lazy package's major mode loads the
/// package and then turns the file's buffer to the mode (Emacs's autoload); meanwhile the
/// buffer has the mode edom gives the file's name. A buffer killed before the package
/// loads is not turned to it, nor is another in its place.
// spec: engine/syntax#R34, engine/syntax#R58, packages-system/packages#R69
#[test]
fn a_file_of_a_lazy_major_mode_loads_its_package_and_gets_the_mode() {
    let (dir, mut ed) = lazy_major_mode_package("major-auto");
    let file = dir.join("a.foo");
    std::fs::write(&file, "x\n").unwrap();
    let rust = dir.join("main.rs");
    std::fs::write(&rust, "fn main() {}\n").unwrap();
    let gone = dir.join("gone.foo");
    std::fs::write(&gone, "x\n").unwrap();

    let buffer = ed.visit_file(&file).unwrap();
    let loads = ed.take_package_loads();
    assert_eq!(loads.len(), 1, "{loads:?}");
    assert_eq!(loads[0].name, "foo");
    assert!(ed
        .message()
        .unwrap_or_default()
        .contains("Loading package foo for foo-mode"));
    // edom's own mode for the name until then: none for `.foo`, Rust's for `.rs`.
    assert_eq!(ed.major_mode(buffer), None);
    let rust_buffer = ed.visit_file(&rust).unwrap();
    assert_eq!(ed.major_mode(rust_buffer), Some("rust-mode"));
    let gone_buffer = ed.visit_file(&gone).unwrap();
    ed.remove_buffer(gone_buffer).unwrap();
    // Nothing is loaded twice.
    assert!(ed.take_package_loads().is_empty());

    runtime_defines_major_mode(&mut ed, "foo", "foo-mode");
    ed.package_loaded("foo", Ok(()));
    let calls = ed.take_lazy_calls();
    let buffers: Vec<_> = calls.iter().map(|c| c.buffer).collect();
    assert_eq!(buffers, vec![Some(buffer), Some(rust_buffer)]);
    let here = ed.current_buffer();
    for call in calls {
        ed.run_lazy_call(call);
    }
    assert_eq!(ed.major_mode(buffer), Some("foo-mode"));
    assert_eq!(ed.major_mode(rust_buffer), Some("foo-mode"));
    assert_eq!(ed.current_buffer(), here);
    // Loaded, the mode is an ordinary one: a file gets it at once.
    let again = dir.join("b.foo");
    std::fs::write(&again, "x\n").unwrap();
    let again = ed.visit_file(&again).unwrap();
    assert_eq!(ed.major_mode(again), Some("foo-mode"));
    assert!(ed.take_package_loads().is_empty());
}

/// A stub the init no longer declares goes, and its name stays reserved: a key the owner's
/// init still binds to it never runs what a guarded package defines next under that name
/// (commands R99, D-C4).
// spec: input/commands#R99
#[test]
fn a_removed_stubs_name_stays_reserved() {
    let dir = temp("stub-freed");
    let (src, _) = source_repo(&dir);
    let store = dir.join("store");
    let mut ed = editor(&store);
    ed.use_package(Declaration {
        commands: vec!["foo-do".into()],
        ..decl("foo", &src)
    })
    .unwrap();
    ed.use_packages_init_loaded();
    // The init is loaded again and no longer declares foo.
    ed.forget_lisp();
    ed.use_packages_init_loaded();
    assert!(!ed.is_lazy_stub("foo-do") && ed.command("foo-do").is_none());
    let taken = ed.lisp_may_define_command("foo-do", "pkg/evil.rkt");
    assert!(taken.is_err(), "{taken:?}");
}

// spec: packages-system/packages#R73
#[test]
fn a_lazy_package_loads_on_its_hook_and_hears_the_event() {
    let dir = temp("hook");
    let (src, _) = source_repo(&dir);
    let store = dir.join("store");
    let mut ed = editor(&store);
    ed.use_package(Declaration {
        hooks: vec!["files-changed-hook".into()],
        ..decl("foo", &src)
    })
    .unwrap();
    ed.use_packages_init_loaded();
    settle(&mut ed);
    answer(&mut ed, "yes");
    assert!(ed.take_package_loads().is_empty());
    // A command ends: post-command-hook, which loads nothing.
    ed.run_command("beginning-of-buffer", None);
    assert!(
        ed.take_package_loads().is_empty(),
        "another hook loads nothing"
    );
    ed.files_changed();
    let loads = ed.take_package_loads();
    assert_eq!(loads.len(), 1);
    // The package adds its function while it loads, and hears the save that loaded it.
    ed.lisp_add_hook(edom_core::LispHook {
        event: "files-changed-hook".into(),
        handler: 7,
        function: "foo-saved".into(),
        package: Some("foo".into()),
        buffer: None,
    })
    .unwrap();
    ed.package_loaded("foo", Ok(()));
    let calls = ed.take_lisp_hooks();
    let call = calls
        .iter()
        .find(|c| c.event == "files-changed-hook")
        .expect("the event is sent again");
    assert_eq!(call.handlers, [7]);
}

// spec: packages-system/packages#R36, packages-system/packages#R74, packages-system/packages#R77
// spec: packages-system/packages#R78
#[test]
fn disabling_sets_it_aside_and_deleting_removes_everything() {
    let dir = temp("delete");
    let (src, _) = source_repo(&dir);
    let store = dir.join("store");
    let mut ed = editor(&store);
    ed.use_package(Declaration {
        commands: vec!["foo-do".into()],
        ..decl("foo", &src)
    })
    .unwrap();
    ed.bind_key_str("global", "C-c f", "foo-do").unwrap();
    ed.use_packages_init_loaded();
    settle(&mut ed);
    answer(&mut ed, "yes");
    ed.run_command("foo-do", None);
    runtime_loads(&mut ed, "foo", &["foo-do", "foo-other"]);
    ed.take_lazy_calls();

    ed.package_disable("foo").unwrap();
    assert!(ed.command("foo-do").is_none() && ed.command("foo-other").is_none());
    let outcome = key(&mut ed, "C-c f");
    assert!(!matches!(outcome, KeyOutcome::Remote(_)), "{outcome:?}");
    assert!(ed.where_is("foo-do").is_empty());
    ed.package_enable("foo").unwrap();
    assert!(ed.command("foo-do").is_some());
    assert!(matches!(key(&mut ed, "C-c f"), KeyOutcome::Remote(_)));

    // A package declared disabled is not fetched at all.
    let mut off = editor(&dir.join("other-store"));
    off.use_package(Declaration {
        disabled: true,
        commands: vec!["foo-do".into()],
        ..decl("foo", &src)
    })
    .unwrap();
    off.use_packages_init_loaded();
    assert!(!off.packages_fetching());
    assert!(off.command("foo-do").is_none());
    assert!(!off.package_enabled("foo"));

    ed.package_delete("foo").unwrap();
    assert!(ed.command("foo-do").is_none() && ed.command("foo-other").is_none());
    assert!(ed.where_is("foo-do").is_empty());
    assert!(!store.join("foo").exists());
    assert!(!lock(&store).contains("foo\t"), "{}", lock(&store));
    assert!(ed.grants().saved_of("foo").is_empty());
    assert!(ed.packages().iter().all(|p| p.name != "foo"));
    // Still declared: package-install brings it back, to be trusted again.
    ed.package_install("foo").unwrap();
    settle(&mut ed);
    assert!(!ed.package_trusted("foo"));

    // Not declared any more: package-autoremove deletes it.
    ed.forget_lisp();
    ed.use_packages_init_loaded();
    assert_eq!(ed.package_autoremove().unwrap(), ["foo"]);
    assert!(!store.join("foo").exists());
}

/// A `package-loaded` that comes after the package was deleted during its load is
/// ignored: the package fetched again is not taken as loaded.
// spec: packages-system/packages#R88, packages-system/packages#R89
#[test]
fn a_load_answered_after_a_delete_is_ignored() {
    let dir = temp("stale-load");
    let (src, _) = source_repo(&dir);
    let store = dir.join("store");
    let mut ed = editor(&store);
    ed.use_package(Declaration {
        commands: vec!["foo-do".into()],
        ..decl("foo", &src)
    })
    .unwrap();
    ed.use_packages_init_loaded();
    settle(&mut ed);
    answer(&mut ed, "yes");
    // The first use asks the runtime to load it; it is deleted before the answer comes.
    ed.run_command("foo-do", None);
    assert_eq!(ed.take_package_loads().len(), 1);
    assert_eq!(state(&ed, "foo"), "loading");
    ed.package_delete("foo").unwrap();
    ed.package_loaded("foo", Ok(()));
    assert!(ed.take_lazy_calls().is_empty());
    assert!(
        state(&ed, "foo").starts_with("deleted"),
        "{}",
        state(&ed, "foo")
    );
    // Fetched again, it has not loaded: the late answer was for the deleted one.
    ed.package_install("foo").unwrap();
    settle(&mut ed);
    let now = state(&ed, "foo");
    assert!(!now.starts_with("loaded") && now != "loading", "{now}");
}

/// A package disabled while its load is out: the answer, when it comes, runs none of the
/// calls that waited and binds none of its keys.
// spec: packages-system/packages#R89
#[test]
fn a_load_answered_after_a_disable_is_ignored() {
    let dir = temp("disabled-load");
    let (src, _) = source_repo(&dir);
    let store = dir.join("store");
    let mut ed = editor(&store);
    ed.use_package(Declaration {
        commands: vec!["foo-do".into()],
        ..decl("foo", &src)
    })
    .unwrap();
    ed.use_packages_init_loaded();
    settle(&mut ed);
    answer(&mut ed, "yes");
    ed.run_command("foo-do", None);
    assert_eq!(ed.take_package_loads().len(), 1);
    assert_eq!(state(&ed, "foo"), "loading");
    ed.package_disable("foo").unwrap();
    ed.package_loaded("foo", Ok(()));
    assert!(
        ed.take_lazy_calls().is_empty(),
        "a disabled package's call ran"
    );
    assert_ne!(state(&ed, "foo"), "loaded");
}

fn state(ed: &Editor, name: &str) -> String {
    ed.fetched_info(name).unwrap().state
}

// spec: packages-system/packages#R31, packages-system/packages#R35, packages-system/packages#R40
#[test]
fn bad_declarations_say_what_is_wrong() {
    let dir = temp("bad");
    let (src, _) = source_repo(&dir);
    let mut ed = editor(&dir.join("store"));
    let error = |ed: &mut Editor, d: Declaration| ed.use_package(d).unwrap_err().message;
    assert!(error(
        &mut ed,
        Declaration {
            source: Some("http://example.com/x".into()),
            ..decl("foo", &src)
        }
    )
    .contains("use https://"));
    assert!(error(
        &mut ed,
        Declaration {
            pin: Some("--upload-pack=touch".into()),
            ..decl("foo", &src)
        }
    )
    .contains("is not a tag, branch or commit"));
    assert!(error(
        &mut ed,
        Declaration {
            commands: vec!["forward-char".into()],
            ..decl("foo", &src)
        }
    )
    .contains("forward-char is a command of edom's"));
    assert!(error(
        &mut ed,
        Declaration {
            hooks: vec!["no-such-hook".into()],
            ..decl("foo", &src)
        }
    )
    .contains("not a hook Lisp hears"));
    assert!(error(&mut ed, decl("a.b", &src)).contains("no dots"));
    // The arguments as the control Lisp sends them.
    let d = edom_core::declaration_of(
        &[
            Value::Str("foo".into()),
            Value::Str("github:me/foo".into()),
            Value::Str("v1.2".into()),
            Value::Str(String::new()),
            Value::List(vec![
                Value::Str("network".into()),
                Value::List(vec![
                    Value::Str("file".into()),
                    Value::Str("~/notes".into()),
                ]),
                Value::List(vec![
                    Value::Str("command".into()),
                    Value::Str("my-command".into()),
                ]),
            ]),
            Value::List(vec![Value::Str("foo-do".into())]),
            Value::nil(),
            Value::List(vec![Value::Str("after-save-hook".into())]),
            Value::Bool(false),
            Value::Str("init.rkt:3".into()),
        ],
        Some(Path::new("/Users/me")),
    )
    .unwrap();
    assert_eq!(d.pin.as_deref(), Some("v1.2"));
    assert_eq!(d.main, None);
    assert_eq!(
        d.grants,
        [
            DeclaredGrant::Ask(GrantKind::Net),
            DeclaredGrant::Exact(GrantKind::File, "/Users/me/notes".into()),
            DeclaredGrant::Exact(GrantKind::Command, "my-command".into()),
        ]
    );
    assert_eq!(d.commands, ["foo-do"]);
    assert_eq!(d.hooks, ["after-save-hook"]);
    assert_eq!(d.at.as_deref(), Some("init.rkt:3"));
    // No store in this run: nothing fetched, and it says so.
    let mut none = Editor::new();
    none.use_package(decl("foo", &src)).unwrap();
    none.use_packages_init_loaded();
    assert!(!none.packages_fetching());
    assert!(none
        .fetched_info("foo")
        .unwrap()
        .state
        .contains("no package directory"));
}

// spec: security/principals#R49
#[test]
fn a_stub_another_principal_ran_runs_its_command_for_that_principal() {
    let dir = temp("lazy-principal");
    let (src, _) = source_repo(&dir);
    let store = dir.join("store");
    let mut ed = editor(&store);
    ed.use_package(Declaration {
        commands: vec!["foo-do".into()],
        ..decl("foo", &src)
    })
    .unwrap();
    ed.use_packages_init_loaded();
    settle(&mut ed);
    answer(&mut ed, "yes");
    // The package's own code runs its own stub (R50): the real command, once loaded, is
    // queued for it, not for the owner.
    ed.with_principal(Principal::named("foo"), |ed| ed.run_command("foo-do", None));
    runtime_loads(&mut ed, "foo", &["foo-do"]);
    let calls = ed.take_lazy_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].principal.guarded_str(), Some("foo"));
}

/// Two names that differ only in case are one directory of the store: the second is
/// refused before anything is fetched.
// spec: packages-system/packages#R112
#[test]
fn a_name_that_differs_only_in_case_is_refused() {
    let dir = temp("case");
    let store = dir.join("store");
    let mut ed = editor(&store);
    ed.use_package(decl("dash", Path::new("/srv/dash")))
        .unwrap();
    let refused = ed
        .use_package(decl("Dash", Path::new("/srv/other")))
        .unwrap_err();
    assert!(
        refused
            .message
            .contains("Dash and dash differ only in case"),
        "{}",
        refused.message
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A lock a newer edom wrote is neither rewritten nor used to fetch: running an older edom
/// after a newer one keeps the newer one's pins.
// spec: packages-system/packages#R113
#[test]
fn an_older_edom_leaves_a_newer_lock_alone() {
    let dir = temp("newer-lock");
    let store = dir.join("store");
    std::fs::create_dir_all(&store).unwrap();
    let newer = format!(
        "# edom: written by a newer edom\n# version 99\nfoo\t/srv/foo\t-\t{}\tsha256:{}\t-\t-\tnew\n",
        "a".repeat(40),
        "b".repeat(64)
    );
    std::fs::write(store.join("packages.lock"), &newer).unwrap();
    let mut ed = editor(&store);
    assert!(
        ed.message()
            .is_some_and(|m| m.contains("written by a newer edom")),
        "{:?}",
        ed.message()
    );
    ed.use_package(decl("foo", Path::new("/srv/foo"))).unwrap();
    ed.use_packages_init_loaded();
    settle(&mut ed);
    assert_eq!(lock(&store), newer);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The names principals go by are no package's: neither a fetched package, nor a store
/// entry, nor a Lisp package may be called `remote-control`, `edom` or `(unknown)`, whatever
/// native package is enabled (spec/security/principals.md#R92, D61).
// spec: security/principals#R92
#[test]
fn the_names_of_principals_are_no_packages() {
    let store = edom_test_support::TempDir::new("use-package-reserved");
    let src = store.path().join("src");
    std::fs::create_dir_all(&src).unwrap();
    let mut ed = editor(&store.path().join("store"));
    // No native package of these names is registered here (a bare editor).
    for name in ["remote-control", "Remote-Control", "edom"] {
        let refused = ed.use_package(decl(name, &src));
        assert!(refused.is_err(), "{name} was declared: {refused:?}");
        assert!(!edom_core::package::store::valid_name(name), "{name}");
    }
}
