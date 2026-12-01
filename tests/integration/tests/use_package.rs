//! `use-package` end to end with the real Racket runtime (decision 0065, protocol 12): an
//! init file declares a package of a local git repository made in a temporary directory (no
//! network), at a pinned tag, loaded on its first command, with a `#:custom` setting. It is
//! fetched once the init has loaded, nothing of it runs until the owner's typed answer
//! trusts it, and its first command loads it in the runtime, which checks every file's
//! digest, and then runs.

use std::path::Path;
use std::process::Command as Git;
use std::time::{Duration, Instant};

use edom_integration::{press, repo_root, type_text, TempDir};
use edom_lisp_host::{HostConfig, Session};

fn git(dir: &Path, args: &[&str]) {
    let out = Git::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(["-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"])
        .args(["-c", "init.defaultBranch=main"])
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

const PACKAGE: &str = r#"#lang control
(define-package foo #:version "1.0" #:description "A package fetched by use-package")
(define-setting level 1 "How much foo-do says.")
(define-command foo-do #:effect reversible
  "Insert foo's level."
  (insert (string-append "foo " (number->string level))))
"#;

/// Pump until `done` holds, or panic after a while.
fn pump_until(s: &mut Session, what: &str, done: impl Fn(&Session) -> bool) {
    let start = Instant::now();
    while !done(s) {
        s.pump();
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "never: {what}\ntext: {:?}\n{}",
            s.editor.text(),
            messages(s)
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// What `*Messages*` holds.
fn messages(s: &Session) -> String {
    s.editor.message_log()
}

fn prompt(s: &Session) -> String {
    s.editor
        .minibuffer()
        .map(|m| m.prompt().to_owned())
        .unwrap_or_default()
}

// spec: packages-system/packages#R21
#[test]
fn a_package_is_fetched_trusted_and_loaded_on_its_first_command() {
    let dir = TempDir::new("use-package");
    let src = dir.path().join("src");
    std::fs::create_dir(&src).unwrap();
    git(&src, &["init", "-q"]);
    std::fs::write(src.join("foo.rkt"), PACKAGE).unwrap();
    git(&src, &["add", "."]);
    git(&src, &["commit", "-qm", "one"]);
    git(&src, &["tag", "v1"]);
    // A later commit the pin keeps out.
    std::fs::write(src.join("foo.rkt"), PACKAGE.replace("foo ", "later ")).unwrap();
    git(&src, &["commit", "-qam", "two"]);

    let init = dir.path().join("init.rkt");
    std::fs::write(
        &init,
        format!(
            "#lang control\n\
             (use-package foo #:source {:?} #:pin \"v1\" #:commands (foo-do)\n\
               #:custom (foo-level 3))\n\
             (keymap-set global-map \"C-c f\" foo-do)\n",
            src.display()
        ),
    )
    .unwrap();
    let mut config = HostConfig::new(repo_root());
    config.invoke_budget = Duration::from_secs(30);
    config.init_files = vec![init];
    // A package of the store runs only in the sandbox (spec/security/principals.md#R70).
    config.sandbox = Some(edom_integration::test_sandbox(
        "use-package",
        &[dir.path().join("store")],
    ));
    let mut editor = edom_dist::editor();
    editor
        .set_package_store(Some(dir.path().join("store")))
        .unwrap();
    let mut s = Session::start_lisp(&config)
        .and_then(|starting| starting.finish(editor))
        .expect("the Lisp runtime starts (run inside `nix develop`)");

    // Fetched once the init has loaded, then the owner is asked.
    pump_until(&mut s, "the trust question", |s| {
        prompt(s).starts_with("Trust package foo")
    });
    let question = prompt(&s);
    assert!(question.contains("at v1 = "), "{question}");
    let info = s.editor.fetched_info("foo").unwrap();
    assert!(!s.editor.package_trusted("foo"));
    // Before the answer, its command does nothing but wait.
    assert!(info.state.contains("loads on first use"), "{info:?}");
    type_text(&mut s, "yes");
    press(&mut s, "RET");
    assert!(s.editor.package_trusted("foo"));
    assert_eq!(s.editor.text(), "");

    // The first use loads it, then runs the command as itself, with the #:custom value.
    press(&mut s, "C-c f");
    pump_until(&mut s, "foo-do ran", |s| s.editor.text() == "foo 3");
    let p = s
        .editor
        .packages()
        .into_iter()
        .find(|p| p.name == "foo")
        .unwrap();
    assert_eq!(p.version, "1.0");
    assert_eq!(p.summary, "A package fetched by use-package");
    assert_eq!(p.commands, ["foo-do"]);
    assert_eq!(p.fetched.unwrap().state, "loaded");
    // Loading asked the broker for nothing the package did not declare.
    let logged = messages(&s);
    assert!(!logged.contains("may not"), "{logged}");
    // From now on the key runs the Lisp command directly.
    press(&mut s, "C-c f");
    pump_until(&mut s, "foo-do ran again", |s| {
        s.editor.text() == "foo 3foo 3"
    });
    let lock = std::fs::read_to_string(dir.path().join("store/packages.lock")).unwrap();
    assert!(lock.contains("foo\t"), "{lock}");

    // reload-init: declared again, trusted already, loaded again on its first use.
    s.editor.forget_lisp();
    s.restart_lisp(&config).unwrap();
    assert!(s.editor.is_lazy_stub("foo-do"));
    pump_until(&mut s, "checked again", |s| {
        !s.editor.packages_fetching() && s.editor.package_trusted("foo")
    });
    assert!(s.editor.minibuffer().is_none());
    press(&mut s, "C-c f");
    pump_until(&mut s, "foo-do after reload", |s| {
        s.editor.text().ends_with("foo 3foo 3foo 3")
    });
    let logged = messages(&s);
    assert!(!logged.contains("may not"), "after reload-init: {logged}");
}

const DEP: &str = r#"#lang control
(define-package dep #:version "2.1")
(define-command dep-do #:effect reversible "Insert dep." (insert "dep"))
"#;

/// `bar` needs `dep`, which its manifest says where to fetch.
fn bar_package(dep: &Path) -> String {
    format!(
        "#lang control\n\
         (define-package bar #:version \"1.0\" #:depends ((dep \"2.0\" #:source {:?})))\n\
         (define-setting level 1 \"How much bar-do says.\")\n\
         (define-command bar-do #:effect reversible \"Insert bar's level.\"\n\
           (insert (string-append \"bar \" (number->string level))))\n",
        dep.display()
    )
}

// spec: packages-system/packages#R30, packages-system/packages#R63
#[test]
fn a_bound_key_loads_a_package_after_its_dependency_and_its_config_runs() {
    deps_and_config(false);
}

/// The same with the sandbox of guarded packages: bar and dep load there, and bar's
/// `#:config`, which the owner's runtime holds, runs once the sandbox says bar loaded
/// (protocol 20's `run-config`, SEC-0150).
// spec: security/broker#R62, security/broker#R63
#[test]
fn a_fetched_package_loads_in_the_sandbox_and_its_config_runs_in_the_owners_runtime() {
    if !edom_lisp_host::sandbox::available() {
        edom_test_support::skip("sandbox", "/usr/bin/sandbox-exec is missing or refuses");
        return;
    }
    deps_and_config(true);
}

fn deps_and_config(sandboxed: bool) {
    let dir = TempDir::new(if sandboxed {
        "use-package-sbx"
    } else {
        "use-package-deps"
    });
    let repo = |name: &str, text: &str| {
        let src = dir.path().join(name);
        std::fs::create_dir(&src).unwrap();
        git(&src, &["init", "-q"]);
        std::fs::write(src.join(format!("{name}.rkt")), text).unwrap();
        git(&src, &["add", "."]);
        git(&src, &["commit", "-qm", "one"]);
        src
    };
    let dep = repo("dep", DEP);
    let bar = repo("bar", &bar_package(&dep));
    let init = dir.path().join("init.rkt");
    std::fs::write(
        &init,
        format!(
            "#lang control\n\
             (use-package bar #:source {:?}\n\
               #:bind ((\"C-c b\" . bar-do))\n\
               #:init (message \"bar's init ran\")\n\
               #:config (setopt bar-level 7))\n",
            bar.display()
        ),
    )
    .unwrap();
    let mut config = HostConfig::new(repo_root());
    config.invoke_budget = Duration::from_secs(30);
    config.init_files = vec![init];
    let store = dir.path().join("store");
    std::fs::create_dir_all(&store).unwrap();
    // A package of the store runs only in the sandbox (spec/security/principals.md#R70).
    config.sandbox = Some(edom_integration::test_sandbox(
        "deps",
        std::slice::from_ref(&store),
    ));
    let mut editor = edom_dist::editor();
    editor.set_package_store(Some(store)).unwrap();
    let mut s = Session::start_lisp(&config)
        .and_then(|starting| starting.finish(editor))
        .expect("the Lisp runtime starts (run inside `nix develop`)");
    if sandboxed {
        // Nothing to run in it yet: no sandbox process (R62).
        assert_eq!(s.sandbox_state(), &edom_lisp_host::SandboxState::Idle);
        assert!(s.sandbox_host_ref().is_none());
    }

    // What bar's manifest names is fetched only once the owner says so (SEC-0095).
    pump_until(&mut s, "the fetch question", |s| {
        prompt(s).starts_with("Package bar (not trusted yet) names packages to fetch")
    });
    assert!(prompt(&s).contains("dep from"), "{}", prompt(&s));
    type_text(&mut s, "yes");
    press(&mut s, "RET");
    // One question for bar and the dependency it brings.
    pump_until(&mut s, "the trust question", |s| {
        prompt(s).starts_with("Trust package bar")
    });
    let question = prompt(&s);
    assert!(
        question.contains("the packages it needs: dep from"),
        "{question}"
    );
    type_text(&mut s, "yes");
    press(&mut s, "RET");
    assert!(s.editor.package_trusted("bar") && s.editor.package_trusted("dep"));
    assert!(s.editor.minibuffer().is_none());

    // The key loads dep, then bar, whose #:config sets its level, then runs bar-do.
    press(&mut s, "C-c b");
    pump_until(&mut s, "bar-do ran", |s| s.editor.text() == "bar 7");
    let state = |s: &Session, name: &str| s.editor.fetched_info(name).unwrap().state;
    assert_eq!(state(&s, "dep"), "loaded");
    assert_eq!(state(&s, "bar"), "loaded");
    let dep_info = s
        .editor
        .packages()
        .into_iter()
        .find(|p| p.name == "dep")
        .unwrap();
    assert_eq!(dep_info.version, "2.1");
    assert_eq!(dep_info.commands, ["dep-do"]);
    let logged = messages(&s);
    assert!(!logged.contains("may not"), "{logged}");
    if sandboxed {
        // The first package's load started it, and it holds bar.
        assert_eq!(s.sandbox_state(), &edom_lisp_host::SandboxState::Running);
        // bar-do is the sandbox's command, and the owner's runtime never loaded bar.
        assert!(s.sandbox_host_ref().is_some_and(|h| h.holds_package("bar")));
        assert!(!s.host_ref().is_some_and(|h| h.holds_package("bar")));
    }
}

/// The owner's init file declares the package, as in the app: the runtime then guards the
/// owner's directory too (decision 0035), and loading the store package must ask the
/// broker for nothing it did not declare.
// spec: packages-system/packages#R70
#[test]
fn a_package_the_owners_init_declares_loads_without_a_grant_refusal() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new("use-package-owner");
    let src = dir.path().join("src");
    std::fs::create_dir(&src).unwrap();
    git(&src, &["init", "-q"]);
    std::fs::write(src.join("foo.rkt"), PACKAGE).unwrap();
    git(&src, &["add", "."]);
    git(&src, &["commit", "-qm", "one"]);
    let home = dir.path().join("home");
    let edom = home.join(".edom");
    std::fs::create_dir_all(&edom).unwrap();
    for d in [&home, &edom] {
        std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    std::fs::write(
        edom.join("init.rkt"),
        format!(
            "#lang control\n\
             (use-package foo #:source {:?} #:commands (foo-do))\n\
             (keymap-set global-map \"C-c f\" foo-do)\n",
            src.display()
        ),
    )
    .unwrap();
    let owner = edom_core::find_owner_init(&home, edom_core::current_uid())
        .expect("the init passes its checks")
        .expect("an init");
    // With the compiled forms of the owner's files kept, as the app keeps them (0052).
    let cache = edom_core::prepare_init_cache(&dir.path().join("cache"), edom_core::current_uid())
        .expect("a private cache");
    let mut config = HostConfig::new(repo_root())
        .with_owner_init(&owner)
        .with_owner_cache(Some(cache));
    config.invoke_budget = Duration::from_secs(30);
    // A package of the store runs only in the sandbox (spec/security/principals.md#R70).
    config.sandbox = Some(edom_integration::test_sandbox(
        "use-package",
        &[dir.path().join("store")],
    ));
    let mut editor = edom_dist::editor();
    editor
        .set_package_store(Some(dir.path().join("store")))
        .unwrap();
    let mut s = Session::start_lisp(&config)
        .and_then(|starting| starting.finish(editor))
        .expect("the Lisp runtime starts (run inside `nix develop`)");
    pump_until(&mut s, "the trust question", |s| {
        prompt(s).starts_with("Trust package foo")
    });
    type_text(&mut s, "yes");
    press(&mut s, "RET");
    press(&mut s, "C-c f");
    pump_until(&mut s, "foo-do ran", |s| s.editor.text() == "foo 1");
    let logged = messages(&s);
    assert!(!logged.contains("may not"), "{logged}");
    assert!(s.editor.minibuffer().is_none(), "{}", prompt(&s));
}
