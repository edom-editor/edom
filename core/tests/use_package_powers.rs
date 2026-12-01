//! One manifest for Lisp and Elisp packages (decision 0187, spec/packages-system/packages.md
//! R117 to R119, spec/packages/model.md R20, R21): `define-package`'s `#:powers`, an Elisp
//! library's `Edom-Powers:` header and a recipe's powers say what a package asks for,
//! read as text before any of it runs; the owner's trust grants them; `use-package`'s
//! `#:grants` only narrows them; `;;;###autoload` cookies and `#:exports` are commands that
//! load it.

use std::path::{Path, PathBuf};
use std::process::Command as Git;
use std::time::{Duration, Instant};

use edom_core::{Declaration, DeclaredGrant, Editor, Grant, GrantKind, KeyChord, KeySeq, Value};

fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("edom-powers-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
}

fn git(dir: &Path, args: &[&str]) {
    let out = Git::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .current_dir(dir)
        .env_remove("GIT_DIR")
        .output()
        .expect("git runs");
    assert!(out.status.success(), "git {args:?}");
}

/// A repository holding `file` with `text`.
fn repo(dir: &Path, file: &str, text: &str) -> PathBuf {
    let src = dir.join("src");
    std::fs::create_dir_all(&src).unwrap();
    git(&src, &["init", "-q"]);
    std::fs::write(src.join(file), text).unwrap();
    git(&src, &["add", "."]);
    git(&src, &["commit", "-qm", "one"]);
    src
}

fn decl(name: &str, src: &Path, grants: Vec<DeclaredGrant>) -> Declaration {
    Declaration {
        name: name.to_owned(),
        source: Some(src.to_string_lossy().into_owned()),
        grants,
        ..Declaration::default()
    }
}

/// An editor that declared `decl`, with its package fetched.
fn fetched(dir: &Path, decl: Declaration, recipes: Option<Value>) -> Editor {
    let mut ed = Editor::new();
    ed.set_package_store(Some(dir.join("store"))).unwrap();
    if let Some(recipes) = recipes {
        ed.set_setting("package-recipes", recipes).unwrap();
    }
    ed.use_package(decl).unwrap();
    ed.use_packages_init_loaded();
    let start = Instant::now();
    loop {
        ed.poll_background();
        if !ed.packages_fetching() {
            ed.poll_background();
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "fetch did not finish"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    ed
}

fn prompt(ed: &Editor) -> String {
    ed.minibuffer()
        .map(|m| m.prompt().to_owned())
        .unwrap_or_default()
}

fn answer_yes(ed: &mut Editor) {
    assert!(prompt(ed).starts_with("Trust package"), "{:?}", prompt(ed));
    for c in "yes".chars() {
        ed.handle_key(KeyChord::char(c));
    }
    let ret: KeySeq = "RET".parse().unwrap();
    for chord in ret.chords() {
        ed.handle_key(*chord);
    }
}

fn granted(ed: &Editor, kind: GrantKind, target: &str) -> bool {
    ed.grants().allows(&Grant::new("foo", kind, target))
}

const CONTROL: &str = "#lang control\n\
    (define-package foo #:version \"1\"\n  \
      #:powers ((process \"git\") (net \"example.com\") (file \"/srv/notes\" read)))\n";

// spec: packages-system/packages#R117, packages/model#R20
#[test]
fn the_trust_question_asks_for_what_the_manifest_asks_for_and_yes_grants_it() {
    let dir = temp("manifest");
    let src = repo(&dir, "foo.rkt", CONTROL);
    let mut ed = fetched(&dir, decl("foo", &src, Vec::new()), None);
    let question = prompt(&ed);
    assert!(
        question.contains(
            "which asks to: run git (git can run any program as you); reach example.com on \
             the network; read and write files in /srv/notes?"
        ),
        "{question}"
    );
    assert!(!question.contains("declared by you"), "{question}");
    answer_yes(&mut ed);
    assert!(granted(&ed, GrantKind::Process, "git"));
    assert!(granted(&ed, GrantKind::Net, "example.com"));
    assert!(granted(&ed, GrantKind::File, "/srv/notes/a"));
}

// spec: packages-system/packages#R117, packages/model#R21
#[test]
fn grants_narrow_what_the_manifest_asks_for_and_never_widen_it() {
    let dir = temp("narrow");
    let src = repo(&dir, "foo.rkt", CONTROL);
    let git = DeclaredGrant::Exact(GrantKind::Process, "git".into());
    let mut ed = fetched(&dir, decl("foo", &src, vec![git]), None);
    let question = prompt(&ed);
    assert!(
        question.contains("which asks to: run git (git can run any program as you)?"),
        "{question}"
    );
    answer_yes(&mut ed);
    assert!(granted(&ed, GrantKind::Process, "git"));
    // What #:grants left out is not given, and not asked for later: its kind is not held.
    assert!(!granted(&ed, GrantKind::Net, "example.com"));
    assert!(!ed.grants().declares("foo", GrantKind::Net));

    // A grant the manifest does not ask for blocks the package, asking nothing.
    let dir = temp("widen");
    let src = repo(&dir, "foo.rkt", CONTROL);
    let curl = DeclaredGrant::Exact(GrantKind::Process, "curl".into());
    let mut ed = fetched(&dir, decl("foo", &src, vec![curl]), None);
    assert!(ed.minibuffer().is_none(), "{:?}", prompt(&ed));
    let message = ed.message().unwrap_or_default().to_owned();
    assert!(
        message.contains(
            "use-package foo: #:grants names (process \"curl\"), which its manifest does not \
             ask for"
        ),
        "{message}"
    );
    assert!(ed.take_package_loads().is_empty());
    assert!(!granted(&ed, GrantKind::Process, "curl"));
    // So does a network grant beyond the hosts it names.
    let dir = temp("widen-net");
    let src = repo(&dir, "foo.rkt", CONTROL);
    let net = DeclaredGrant::Ask(GrantKind::Net);
    let ed = fetched(&dir, decl("foo", &src, vec![net]), None);
    assert!(ed.minibuffer().is_none(), "{:?}", prompt(&ed));
}

// spec: packages-system/packages#R117
#[test]
fn a_package_that_asks_for_nothing_takes_its_grants_from_the_owner_and_says_so() {
    let dir = temp("owner");
    let src = repo(&dir, "foo.rkt", "#lang control\n(define-package foo)\n");
    let git = DeclaredGrant::Exact(GrantKind::Process, "git".into());
    let mut ed = fetched(&dir, decl("foo", &src, vec![git]), None);
    let question = prompt(&ed);
    assert!(
        question.contains("run git (git can run any program as you) (declared by you)"),
        "{question}"
    );
    answer_yes(&mut ed);
    assert!(granted(&ed, GrantKind::Process, "git"));
}

// spec: packages-system/packages#R118, packages/model#R21
#[test]
fn an_elisp_package_without_edom_powers_gets_nothing_beyond_the_default() {
    let dir = temp("elisp-none");
    let src = repo(
        &dir,
        "foo.el",
        ";;; foo.el --- a library -*- lexical-binding: t -*-\n;; Version: 1.0\n\
         (defun foo-x () 1)\n(provide 'foo)\n",
    );
    let mut ed = fetched(&dir, decl("foo", &src, Vec::new()), None);
    let question = prompt(&ed);
    assert!(
        question.contains("which asks to: nothing beyond its own directory"),
        "{question}"
    );
    answer_yes(&mut ed);
    for kind in [GrantKind::Process, GrantKind::Net, GrantKind::File] {
        assert!(!ed.grants().declares("foo", kind), "{kind:?}");
    }
    // A program it wants is refused at once, with no question.
    ed.ask_for_grant(
        Grant::new("foo", GrantKind::Process, "curl"),
        "Lisp package foo",
    );
    assert!(!ed.grant_question_pending());
}

// spec: packages-system/packages#R118, packages-system/packages#R119
#[test]
fn an_elisp_header_or_a_recipe_says_what_it_asks_for_and_cookies_what_loads_it() {
    let dir = temp("elisp-header");
    let src = repo(
        &dir,
        "foo.el",
        ";;; foo.el --- a library -*- lexical-binding: t -*-\n\
         ;; Version: 1.0\n\
         ;; Edom-Powers: ((process \"direnv\") (file \"/srv/env\" read))\n\
         ;;;###autoload\n(defun foo-hello ()\n  \"Say hello.\"\n  (interactive)\n  1)\n\
         ;;;###autoload\n(defun foo-helper ()\n  2)\n\
         ;;;###autoload\n(define-minor-mode foo-mode \"A mode.\")\n(provide 'foo)\n",
    );
    let ed = fetched(
        &dir,
        Declaration {
            defer: true,
            ..decl("foo", &src, Vec::new())
        },
        None,
    );
    let question = prompt(&ed);
    assert!(
        question.contains(
            "run direnv (direnv can run any program as you); read and write files in /srv/env"
        ),
        "{question}"
    );
    // The cookies' commands load it; a function that is not a command does not.
    assert!(ed.is_lazy_stub("foo-hello"));
    assert!(ed.is_lazy_stub("foo-mode"));
    assert!(!ed.is_lazy_stub("foo-helper"));

    // Without a header, the owner's recipe for it says.
    let dir = temp("elisp-recipe");
    let src = repo(&dir, "foo.el", ";;; foo.el --- a library\n(provide 'foo)\n");
    let recipe = Value::List(vec![Value::List(vec![
        Value::Str("foo".into()),
        Value::Str(src.to_string_lossy().into_owned()),
        Value::List(vec![Value::List(vec![
            Value::Str("process".into()),
            Value::Str("rg".into()),
        ])]),
    ])]);
    let ed = fetched(&dir, decl("foo", &src, Vec::new()), Some(recipe));
    let question = prompt(&ed);
    assert!(question.contains("which asks to: run rg"), "{question}");

    // A header it cannot read blocks it: it would be trusted for what it does not get.
    let dir = temp("elisp-bad");
    let src = repo(
        &dir,
        "foo.el",
        ";;; foo.el --- a library\n;; Edom-Powers: ((rocket \"moon\"))\n(provide 'foo)\n",
    );
    let ed = fetched(&dir, decl("foo", &src, Vec::new()), None);
    assert!(ed.minibuffer().is_none(), "{:?}", prompt(&ed));
    let message = ed.message().unwrap_or_default().to_owned();
    assert!(message.contains("Edom-Powers:"), "{message}");
}
