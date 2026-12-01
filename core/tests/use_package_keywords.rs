//! use-package's other keywords and what a package manager needs besides (decisions 0080 to
//! 0084), against git repositories made in temporary directories (no network): `#:bind`
//! loading a package from a key, `#:hook` pairs, `#:after`, `#:load-path`, dependencies
//! from a package's manifest (fetched, trusted in one question, loaded first, cycles and old
//! versions refused, kept by `package-autoremove`), a fetch that takes too long (a slow git
//! through the process runner), a failed update that leaves the package as it was and a
//! rollback after it, progress in the echo area, and a call not run late.

use std::path::{Path, PathBuf};
use std::process::Command as Git;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_core::{
    Bind, BindTarget, Child, CommandSpec, Declaration, Editor, Effect, FakeRun, Grant, GrantKind,
    KeyChord, KeyOutcome, KeySeq, MemProcesses, ProcessCommand, ProcessError, ProcessRunner,
    RealProcesses, SourceLoc, Value,
};

fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("edom-use-pkg-kw-{}-{tag}", std::process::id()));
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

/// A repository `dir/NAME` whose `NAME.rkt` holds `text`; returns it and its commit.
fn repo(dir: &Path, name: &str, text: &str) -> (PathBuf, String) {
    let src = dir.join(name);
    std::fs::create_dir_all(&src).unwrap();
    git(&src, &["init", "-q"]);
    std::fs::write(src.join(format!("{name}.rkt")), text).unwrap();
    git(&src, &["add", "."]);
    git(&src, &["commit", "-qm", "one"]);
    let commit = git(&src, &["rev-parse", "HEAD"]);
    (src, commit)
}

fn commit_again(src: &Path, name: &str, text: &str) -> String {
    std::fs::write(src.join(format!("{name}.rkt")), text).unwrap();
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
    // The init file is the owner's, as a fake peer's packages are; use-package's are not.
    ed.set_every_package_owner_for_tests();
    ed.set_package_store(Some(store.to_owned())).unwrap();
    ed
}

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

fn prompt(ed: &Editor) -> String {
    ed.minibuffer()
        .map(|m| m.prompt().to_owned())
        .unwrap_or_default()
}

fn answer(ed: &mut Editor, with: &str) {
    assert!(prompt(ed).starts_with("Trust package"), "{:?}", prompt(ed));
    for c in with.chars() {
        ed.handle_key(KeyChord::char(c));
    }
    key(ed, "RET");
    assert!(ed.minibuffer().is_none());
}

/// Let what a package not trusted yet names be fetched (SEC-0095): asked before any of it.
fn allow_fetch(ed: &mut Editor) {
    let question = prompt(ed);
    assert!(
        question.starts_with("Package ") && question.contains("names packages to fetch"),
        "{question:?}"
    );
    for c in "yes".chars() {
        ed.handle_key(KeyChord::char(c));
    }
    key(ed, "RET");
    assert!(ed.minibuffer().is_none());
}

/// The runtime loads `name` (it must be the one load asked for), defining `commands`.
fn runtime_loads(ed: &mut Editor, name: &str, commands: &[&str]) {
    let loads = ed.take_package_loads();
    assert_eq!(
        loads.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(),
        [name]
    );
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

fn state(ed: &Editor, name: &str) -> String {
    ed.fetched_info(name).unwrap().state
}

fn lock(store: &Path) -> String {
    std::fs::read_to_string(store.join("packages.lock")).unwrap_or_default()
}

// spec: packages-system/packages#R38, packages-system/packages#R69
#[test]
fn bind_keys_load_the_package_and_a_modes_layer_is_bound_once_it_has_loaded() {
    let dir = temp("bind");
    let (src, _) = repo(&dir, "foo", "#lang control\n");
    let store = dir.join("store");
    let mut ed = editor(&store);
    ed.use_package(Declaration {
        binds: vec![
            Bind {
                layer: "global".into(),
                key: "C-c f".into(),
                command: "foo-do".into(),
                target: BindTarget::Command,
            },
            Bind {
                layer: "foo-mode-map".into(),
                key: "C-c k".into(),
                command: "foo-kill".into(),
                target: BindTarget::Command,
            },
            Bind {
                layer: edom_core::OVERRIDE_GLOBAL_LAYER.into(),
                key: "C-c o".into(),
                command: "foo-other".into(),
                target: BindTarget::Command,
            },
        ],
        ..decl("foo", &src)
    })
    .unwrap();
    // Bound at the declaration, to stubs: #:bind is a trigger, so nothing loads yet.
    assert!(ed.is_lazy_stub("foo-do") && ed.is_lazy_stub("foo-kill"));
    assert_eq!(ed.where_is("foo-do").len(), 1);
    assert!(
        ed.where_is("foo-kill").is_empty(),
        "its layer is not here yet"
    );
    assert!(ed
        .layers()
        .iter()
        .any(|l| l.name == edom_core::OVERRIDE_GLOBAL_LAYER && l.everywhere));
    assert_eq!(ed.where_is("foo-other").len(), 1);
    ed.use_packages_init_loaded();
    settle(&mut ed);
    answer(&mut ed, "yes");
    assert!(ed.take_package_loads().is_empty());
    // The key loads it, and the command runs once it has.
    let outcome = key(&mut ed, "C-c f");
    assert!(matches!(outcome, KeyOutcome::Ran { .. }), "{outcome:?}");
    ed.define_layer("foo-mode-map", 100);
    runtime_loads(&mut ed, "foo", &["foo-do", "foo-kill", "foo-other"]);
    let calls = ed.take_lazy_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].command, "foo-do");
    // The mode's layer came with it: its key is bound now.
    let bound = ed.layer_bindings("foo-mode-map").unwrap();
    assert!(
        bound
            .iter()
            .any(|(k, c)| k.to_string() == "C-c k" && c == "foo-kill"),
        "{bound:?}"
    );
    // Keys that are not keys say so.
    let refused = ed
        .use_package(Declaration {
            binds: vec![Bind {
                layer: "global".into(),
                key: "".into(),
                command: "bar-do".into(),
                target: BindTarget::Command,
            }],
            ..decl("bar", &src)
        })
        .unwrap_err();
    assert!(refused.message.contains("#:bind"), "{refused}");
}

// spec: input/keymaps#R35, packages-system/packages#R72
#[test]
fn a_bind_keymap_key_loads_the_package_and_the_keys_are_read_in_its_keymap() {
    let dir = temp("bindkeymap");
    let (src, _) = repo(&dir, "foo", "#lang control\n");
    let store = dir.join("store");
    let mut ed = editor(&store);
    ed.use_package(Declaration {
        binds: vec![Bind {
            layer: "global".into(),
            key: "C-c p".into(),
            command: "foo-command-map".into(),
            target: BindTarget::Keymap,
        }],
        ..decl("foo", &src)
    })
    .unwrap();
    // A key to a keymap is a trigger too: nothing loads yet, and the key is a prefix.
    assert_eq!(
        ed.keymap_of_key("global", &"C-c p".parse().unwrap())
            .as_deref(),
        Some("foo-command-map")
    );
    ed.use_packages_init_loaded();
    settle(&mut ed);
    answer(&mut ed, "yes");
    assert!(ed.take_package_loads().is_empty());
    // Typing it loads the package; what is typed meanwhile waits.
    assert!(matches!(key(&mut ed, "C-c p"), KeyOutcome::Pending));
    assert!(matches!(key(&mut ed, "f"), KeyOutcome::Pending));
    assert!(ed.buffer(ed.current_buffer()).unwrap().text().is_empty());
    // The package makes its keymap and binds f in it; the keys are read again in it.
    ed.define_layer("foo-command-map", 0);
    ed.bind_key_str("foo-command-map", "f", "foo-find").unwrap();
    runtime_loads(&mut ed, "foo", &["foo-find"]);
    let again = ed.take_replay_keys();
    assert_eq!(again.len(), 3, "C-c p f");
    let mut last = KeyOutcome::Pending;
    for (chord, principal) in again {
        last = ed.handle_key_as(principal, chord);
    }
    match last {
        KeyOutcome::Remote(inv) => assert_eq!(inv.command, "foo-find"),
        other => panic!("{other:?}"),
    }
    // Loaded, the key is a prefix into the keymap as any other.
    match key(&mut ed, "C-c p f") {
        KeyOutcome::Remote(inv) => assert_eq!(inv.command, "foo-find"),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        ed.where_is("foo-find")
            .iter()
            .map(|(l, k)| format!("{l} {k}"))
            .collect::<Vec<_>>(),
        ["foo-command-map f", "global C-c p f"]
    );
}

// spec: input/keymaps#R35, packages-system/packages#R72
#[test]
fn keys_waiting_for_a_keymap_stop_at_c_g_and_at_a_question() {
    let dir = temp("keymapquit");
    let (src, _) = repo(&dir, "foo", "#lang control\n");
    let store = dir.join("store");
    let mut ed = editor(&store);
    ed.use_package(Declaration {
        binds: vec![Bind {
            layer: "global".into(),
            key: "C-c p".into(),
            command: "foo-command-map".into(),
            target: BindTarget::Keymap,
        }],
        ..decl("foo", &src)
    })
    .unwrap();
    ed.use_packages_init_loaded();
    settle(&mut ed);
    // Not trusted yet: the key asks, and the question takes the keys from there.
    if ed.minibuffer().is_some() {
        key(&mut ed, "C-g");
    }
    key(&mut ed, "C-c p");
    assert!(ed.pending_keys().is_empty());
    settle(&mut ed);
    assert!(prompt(&ed).starts_with("Trust package"), "{}", prompt(&ed));
    answer(&mut ed, "yes");
    // Loading: C-g stops the wait, and nothing is read again when it has loaded.
    let _ = ed.take_package_loads();
    ed.package_loaded("foo", Err(edom_core::WireError::new("x", "not yet")));
    let dir = temp("keymapquit2");
    let (src, _) = repo(&dir, "bar", "#lang control\n");
    ed.use_package(Declaration {
        binds: vec![Bind {
            layer: "global".into(),
            key: "C-c q".into(),
            command: "bar-map".into(),
            target: BindTarget::Keymap,
        }],
        ..decl("bar", &src)
    })
    .unwrap();
    settle(&mut ed);
    answer(&mut ed, "yes");
    assert!(matches!(key(&mut ed, "C-c q"), KeyOutcome::Pending));
    assert!(matches!(key(&mut ed, "C-g"), KeyOutcome::Ran { .. }));
    assert!(ed.pending_keys().is_empty());
    ed.define_layer("bar-map", 0);
    runtime_loads(&mut ed, "bar", &[]);
    assert!(ed.take_replay_keys().is_empty());
}

// spec: input/keymaps#R6, input/keymaps#R24, packages-system/packages#R38
#[test]
fn prefix_maps_and_remaps_of_a_declaration() {
    let dir = temp("prefixmap");
    let (src, _) = repo(&dir, "foo", "#lang control\n");
    let store = dir.join("store");
    let mut ed = editor(&store);
    ed.bind_key_str("global", "C-k", "kill-line").unwrap();
    ed.use_package(Declaration {
        binds: vec![
            // bind-key's :prefix-map foo-prefix-map :prefix "C-c f" :menu-name "Foo".
            Bind {
                layer: "global".into(),
                key: "C-c f".into(),
                command: "foo-prefix-map".into(),
                target: BindTarget::PrefixMap(Some("Foo".into())),
            },
            Bind {
                layer: "foo-prefix-map".into(),
                key: "d".into(),
                command: "foo-do".into(),
                target: BindTarget::Command,
            },
            // [remap kill-line].
            Bind {
                layer: "global".into(),
                key: "<remap> <kill-line>".into(),
                command: "foo-kill".into(),
                target: BindTarget::Command,
            },
        ],
        ..decl("foo", &src)
    })
    .unwrap();
    // The prefix map is there at once, enabled nowhere, its keys to stubs.
    assert!(ed.is_lazy_stub("foo-do") && ed.is_lazy_stub("foo-kill"));
    let layer = ed
        .layers()
        .into_iter()
        .find(|l| l.name == "foo-prefix-map")
        .expect("made");
    assert!(!layer.everywhere && layer.buffers.is_empty());
    assert_eq!(
        ed.describe_key(&"C-c f d".parse().unwrap())
            .map(|d| d.command),
        Some("foo-do".to_owned())
    );
    // The key that ran kill-line runs the package's command, and describe-key says why.
    let described = ed.describe_key(&"C-k".parse().unwrap()).expect("bound");
    assert_eq!(described.command, "foo-kill");
    assert_eq!(
        described.remapped_from,
        Some(("kill-line".to_owned(), "global-map".to_owned()))
    );
    assert!(
        described.to_string().contains("remapped from kill-line"),
        "{described}"
    );
    // A remapping of a keymap is refused.
    let refused = ed
        .use_package(Declaration {
            binds: vec![Bind {
                layer: "global".into(),
                key: "<remap> <kill-line>".into(),
                command: "bar-map".into(),
                target: BindTarget::Keymap,
            }],
            ..decl("bar", &src)
        })
        .unwrap_err();
    assert!(refused.message.contains("remaps"), "{refused}");
    // reload-init without the declaration takes the keys back.
    ed.forget_lisp();
    assert_eq!(ed.describe_key(&"C-c f d".parse().unwrap()), None);
    assert_eq!(
        ed.describe_key(&"C-k".parse().unwrap()).map(|d| d.command),
        Some("kill-line".to_owned())
    );
}

// spec: packages-system/packages#R53, security/grants-trust#R30
#[test]
fn a_load_path_is_read_as_it_is_and_trusted_by_its_content() {
    let dir = temp("loadpath");
    let local = dir.join("work");
    std::fs::create_dir_all(&local).unwrap();
    std::fs::write(local.join("foo.rkt"), "#lang control\n(define v 1)\n").unwrap();
    let store = dir.join("store");
    let mut ed = editor(&store);
    ed.use_package(Declaration {
        name: "foo".into(),
        load_path: Some(local.to_string_lossy().into_owned()),
        ..Declaration::default()
    })
    .unwrap();
    ed.use_packages_init_loaded();
    settle(&mut ed);
    let question = prompt(&ed);
    assert!(
        question.contains("from the directory")
            && question.contains("A change to its files asks again"),
        "{question}"
    );
    answer(&mut ed, "yes");
    let loads = ed.take_package_loads();
    assert_eq!(loads.len(), 1);
    assert_eq!(Path::new(&loads[0].dir), local);
    assert_eq!(loads[0].files.len(), 1);
    let info = ed.fetched_info("foo").unwrap();
    assert_eq!(info.commit.as_deref(), Some("local"));
    // No git, no lock, no versions.
    assert!(!lock(&store).contains("foo\t"));
    assert!(ed
        .package_rollback("foo")
        .unwrap_err()
        .message
        .contains("no versions"));
    assert!(ed.packages_text().contains("(a local directory)"));

    // Trust is pinned to the content: unchanged, no question at the next start; changed,
    // asked again.
    let mut again = editor(&store);
    again.grant(
        Grant::new("foo", GrantKind::Code, info.content.clone().unwrap()),
        true,
    );
    again
        .use_package(Declaration {
            name: "foo".into(),
            load_path: Some(local.to_string_lossy().into_owned()),
            ..Declaration::default()
        })
        .unwrap();
    again.use_packages_init_loaded();
    settle(&mut again);
    assert!(again.package_trusted("foo"));
    std::fs::write(local.join("foo.rkt"), "#lang control\n(define v 2)\n").unwrap();
    again.package_update("foo").unwrap();
    settle(&mut again);
    assert!(!again.package_trusted("foo"));
    assert!(prompt(&again).starts_with("Trust package foo"));

    // Both or neither.
    let refused = ed
        .use_package(Declaration {
            source: Some("github:me/foo".into()),
            load_path: Some("/tmp".into()),
            ..decl("foo", &local)
        })
        .unwrap_err();
    assert!(refused.message.contains("give one"), "{refused}");
}

/// foo needs bar, which its manifest says where to fetch.
fn dependency_repos(dir: &Path, bar_version: &str) -> (PathBuf, PathBuf) {
    let (bar_src, _) = repo(
        dir,
        "bar",
        &format!("#lang control\n(define-package bar #:version \"{bar_version}\")\n"),
    );
    let (foo_src, _) = repo(
        dir,
        "foo",
        &format!(
            "#lang control\n(define-package foo #:version \"1.0\"\n  #:depends ((bar \"1.2\" #:source \"{}\")))\n",
            bar_src.display()
        ),
    );
    (foo_src, bar_src)
}

// spec: packages-system/packages#R57, packages-system/packages#R62, packages-system/packages#R65
// spec: packages-system/packages#R67
#[test]
fn dependencies_are_fetched_trusted_in_one_question_and_loaded_first() {
    let dir = temp("deps");
    let (foo_src, _) = dependency_repos(&dir, "1.3");
    let store = dir.join("store");
    let mut ed = editor(&store);
    ed.use_package(decl("foo", &foo_src)).unwrap();
    ed.use_packages_init_loaded();
    settle(&mut ed);
    // Nothing foo's manifest names is fetched before the owner says so.
    assert!(!lock(&store).contains("bar\t"), "{}", lock(&store));
    assert!(prompt(&ed).contains("bar from"), "{}", prompt(&ed));
    allow_fetch(&mut ed);
    settle(&mut ed);
    settle(&mut ed);
    // bar was fetched for foo; one question names both.
    assert!(lock(&store).contains("bar\t"), "{}", lock(&store));
    let question = prompt(&ed);
    assert!(
        question.contains("Trust package foo from")
            && question.contains("the packages it needs: bar from"),
        "{question}"
    );
    answer(&mut ed, "yes");
    assert!(ed.package_trusted("foo") && ed.package_trusted("bar"));
    assert!(ed.minibuffer().is_none(), "asked once");
    // bar loads first; foo once it has.
    runtime_loads(&mut ed, "bar", &[]);
    runtime_loads(&mut ed, "foo", &[]);
    let info = ed.fetched_info("bar").unwrap();
    assert_eq!(info.needed_by, ["foo"]);
    assert_eq!(ed.fetched_info("foo").unwrap().needs, ["bar"]);
    let listing = ed.packages_text();
    assert!(listing.contains("needed by: foo"), "{listing}");

    // package-autoremove keeps what a declared package needs, and removes it with it.
    ed.forget_lisp();
    ed.use_package(decl("foo", &foo_src)).unwrap();
    ed.use_packages_init_loaded();
    assert!(ed.package_autoremove().unwrap().is_empty());
    assert!(store.join("bar").exists());
    settle(&mut ed);
    ed.forget_lisp();
    ed.use_packages_init_loaded();
    let mut gone = ed.package_autoremove().unwrap();
    gone.sort();
    assert_eq!(gone, ["bar", "foo"]);
}

/// A repository `dir/NAME` whose `NAME.el` holds `text`.
fn elisp_repo(dir: &Path, name: &str, text: &str) -> PathBuf {
    let src = dir.join(name);
    std::fs::create_dir_all(&src).unwrap();
    git(&src, &["init", "-q"]);
    std::fs::write(src.join(format!("{name}.el")), text).unwrap();
    git(&src, &["add", "."]);
    git(&src, &["commit", "-qm", "one"]);
    src
}

// spec: packages-system/packages#R62, packages-system/packages#R84
#[test]
fn an_elisp_librarys_package_requires_are_fetched_from_the_recipes_built_ins_left_out() {
    let dir = temp("requires");
    let dash = elisp_repo(
        &dir,
        "dash",
        ";;; dash.el --- lists -*- lexical-binding: t -*-\n;; Version: 2.19.1\n(provide 'dash)\n",
    );
    let foo = elisp_repo(
        &dir,
        "foo",
        ";;; foo.el --- a test library -*- lexical-binding: t -*-\n;; Version: 1.0\n\
         ;; Package-Requires: ((emacs \"27.1\") (cl-lib \"0.5\") (dash \"2.19\"))\n\
         (require 'dash)\n(provide 'foo)\n",
    );
    let store = dir.join("store");
    let mut ed = editor(&store);
    ed.set_setting(
        edom_core::PACKAGE_RECIPES,
        Value::List(vec![Value::List(vec![
            Value::Str("dash".into()),
            Value::Str(dash.to_string_lossy().into_owned()),
        ])]),
    )
    .unwrap();
    ed.use_package(Declaration {
        main: Some("foo.el".into()),
        ..decl("foo", &foo)
    })
    .unwrap();
    ed.use_packages_init_loaded();
    settle(&mut ed);
    settle(&mut ed);
    // dash came from the recipe, with a lock line; emacs and cl-lib are elisp-lite's.
    assert!(lock(&store).contains("dash\t"), "{}", lock(&store));
    assert!(ed.fetched_info("cl-lib").is_none() && ed.fetched_info("emacs").is_none());
    // dash was declared without #:main: once fetched, its dash.el makes it an Elisp package.
    let kind = |ed: &Editor, n: &str| {
        ed.packages()
            .into_iter()
            .find(|p| p.name == n)
            .map(|p| p.kind)
    };
    assert_eq!(kind(&ed, "dash"), Some(edom_core::PackageKind::Elisp));
    assert_eq!(kind(&ed, "foo"), Some(edom_core::PackageKind::Elisp));
    let question = prompt(&ed);
    assert!(
        question.contains("Trust package foo from")
            && question.contains("the packages it needs: dash from"),
        "{question}"
    );
    answer(&mut ed, "yes");
    assert!(ed.package_trusted("dash"));
    runtime_loads(&mut ed, "dash", &[]);
    runtime_loads(&mut ed, "foo", &[]);
    assert_eq!(ed.fetched_info("foo").unwrap().needs, ["dash"]);
    assert!(edom_core::elisp_builtin("cl-lib") && !edom_core::elisp_builtin("dash"));
}

// spec: packages-system/packages#R64
#[test]
fn a_dependency_too_old_missing_or_in_a_cycle_is_refused_clearly() {
    let dir = temp("deps-bad");
    let (foo_src, _) = dependency_repos(&dir, "1.0");
    let store = dir.join("store");
    let mut ed = editor(&store);
    ed.use_package(decl("foo", &foo_src)).unwrap();
    ed.use_packages_init_loaded();
    settle(&mut ed);
    allow_fetch(&mut ed);
    settle(&mut ed);
    settle(&mut ed);
    let s = state(&ed, "foo");
    assert!(
        s.contains("foo needs bar 1.2 or later") && s.contains("is 1.0"),
        "{s}"
    );
    assert!(
        ed.minibuffer().is_none(),
        "nothing to trust while it cannot load"
    );
    assert!(ed.take_package_loads().is_empty());

    // Needed, with nowhere to fetch it from.
    let dir2 = temp("deps-missing");
    let (lone, _) = repo(
        &dir2,
        "lone",
        "#lang control\n(define-package lone #:depends (nowhere))\n",
    );
    let mut ed = editor(&dir2.join("store"));
    ed.use_package(decl("lone", &lone)).unwrap();
    ed.use_packages_init_loaded();
    settle(&mut ed);
    let s = state(&ed, "lone");
    assert!(
        s.contains("needs nowhere, which no use-package declares"),
        "{s}"
    );

    // A cycle: a needs b, b needs a.
    let dir3 = temp("deps-cycle");
    let b_path = dir3.join("b");
    let (a, _) = repo(
        &dir3,
        "a",
        &format!(
            "#lang control\n(define-package a #:depends ((b \"0\" #:source \"{}\")))\n",
            b_path.display()
        ),
    );
    let (_, _) = repo(
        &dir3,
        "b",
        &format!(
            "#lang control\n(define-package b #:depends ((a \"0\" #:source \"{}\")))\n",
            a.display()
        ),
    );
    let mut ed = editor(&dir3.join("store"));
    ed.use_package(decl("a", &a)).unwrap();
    ed.use_packages_init_loaded();
    settle(&mut ed);
    allow_fetch(&mut ed);
    settle(&mut ed);
    settle(&mut ed);
    let s = state(&ed, "a");
    assert!(s.contains("a -> b -> a") && s.contains("cycle"), "{s}");
    assert!(ed.minibuffer().is_none());
    assert!(ed.take_package_loads().is_empty());
}

/// Real git, but the runs whose arguments hold one of `slow` hang (until killed) while
/// `hang` is set.
struct SlowGit {
    real: RealProcesses,
    fake: MemProcesses,
    slow: Vec<&'static str>,
    hang: AtomicBool,
}

impl SlowGit {
    fn new(slow: &[&'static str]) -> Arc<SlowGit> {
        let fake = MemProcesses::new();
        fake.program("git", |_| FakeRun::prints("").held());
        Arc::new(SlowGit {
            real: RealProcesses,
            fake,
            slow: slow.to_vec(),
            hang: AtomicBool::new(true),
        })
    }
}

impl ProcessRunner for SlowGit {
    fn spawn(&self, command: &ProcessCommand) -> Result<Child, ProcessError> {
        let slow = command.program == "git"
            && self.hang.load(Ordering::SeqCst)
            && self
                .slow
                .iter()
                .any(|w| command.args.iter().any(|a| a == w));
        match slow {
            true => self.fake.spawn(command),
            false => self.real.spawn(command),
        }
    }
}

// spec: packages-system/packages#R43, packages-system/packages#R47
#[test]
fn a_fetch_that_hangs_is_stopped_and_says_so_with_its_progress_shown() {
    let dir = temp("timeout");
    let (src, _) = repo(&dir, "foo", "#lang control\n");
    let store = dir.join("store");
    let mut ed = editor(&store);
    let runner = SlowGit::new(&["clone"]);
    ed.set_process_runner(runner.clone());
    ed.set_setting(edom_core::PACKAGE_FETCH_TIMEOUT, Value::Int(1))
        .unwrap();
    ed.use_package(decl("foo", &src)).unwrap();
    ed.use_packages_init_loaded();
    // Its step shows while it runs.
    let start = Instant::now();
    let mut seen = false;
    while ed.packages_fetching() && start.elapsed() < Duration::from_secs(30) {
        ed.poll_background();
        seen |= ed
            .message()
            .unwrap_or_default()
            .contains("Package foo: cloning");
        seen |= state(&ed, "foo").contains("fetching: cloning");
        std::thread::sleep(Duration::from_millis(5));
    }
    settle(&mut ed);
    assert!(seen, "the step was shown");
    let s = state(&ed, "foo");
    assert!(
        s.contains("git clone took longer than 1 s and was stopped (package-fetch-timeout)"),
        "{s}"
    );
    assert!(!store.join("foo").join("git").exists());
    assert!(!store.join("foo").join("git.tmp").exists());
    // Not hanging any more: package-install fetches it.
    runner.hang.store(false, Ordering::SeqCst);
    ed.package_install("foo").unwrap();
    settle(&mut ed);
    assert!(ed.fetched_info("foo").unwrap().commit.is_some());
}

// spec: packages-system/packages#R43, packages-system/packages#R47
#[test]
fn a_fetch_shows_in_the_mode_line_and_progress_cancel_stops_it() {
    let dir = temp("cancel");
    let (src, _) = repo(&dir, "foo", "#lang control\n");
    let store = dir.join("store");
    let mut ed = editor(&store);
    let runner = SlowGit::new(&["clone"]);
    ed.set_process_runner(runner.clone());
    ed.use_package(decl("foo", &src)).unwrap();
    ed.use_packages_init_loaded();
    // The mode line's job segment says what it does (decision 0102).
    let start = Instant::now();
    loop {
        ed.poll_background();
        let job = ed.buffer_job(ed.current_buffer()).map(|j| j.text);
        if job
            .as_deref()
            .is_some_and(|t| t.contains("Package foo: cloning"))
        {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(30), "{job:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(ed.progress_reporters().len(), 1);
    // Started outside a command, C-g does not stop it; progress-cancel does.
    key(&mut ed, "C-g");
    assert!(!ed.progress_reporters()[0].cancelled);
    ed.run_command("progress-cancel", None);
    settle(&mut ed);
    let s = state(&ed, "foo");
    assert!(s.contains("git clone was cancelled"), "{s}");
    assert!(!store.join("foo").join("git").exists());
    assert!(ed.progress_reporters().is_empty());
    assert_eq!(ed.buffer_job(ed.current_buffer()), None);
    // Not hanging any more: package-install fetches it.
    ed.package_install("foo").unwrap();
    let start = Instant::now();
    while ed.progress_reporters().is_empty() && start.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(5));
    }
    runner.hang.store(false, Ordering::SeqCst);
    settle(&mut ed);
    assert!(ed.fetched_info("foo").unwrap().commit.is_some());
}

// spec: packages-system/packages#R45, packages-system/packages#R49, packages-system/packages#R76
#[test]
fn a_failed_update_leaves_the_package_as_it_was_and_rollback_still_works() {
    let dir = temp("update-fails");
    let (src, v1) = repo(&dir, "foo", "#lang control\n(define v 1)\n");
    let store = dir.join("store");
    let mut ed = editor(&store);
    let runner = SlowGit::new(&["fetch"]);
    runner.hang.store(false, Ordering::SeqCst);
    ed.set_process_runner(runner.clone());
    ed.set_setting(edom_core::PACKAGE_FETCH_TIMEOUT, Value::Int(1))
        .unwrap();
    ed.use_package(decl("foo", &src)).unwrap();
    ed.use_packages_init_loaded();
    settle(&mut ed);
    answer(&mut ed, "yes");
    runtime_loads(&mut ed, "foo", &[]);
    // An update to v2 works.
    let v2 = commit_again(&src, "foo", "#lang control\n(define v 2)\n");
    ed.package_update("foo").unwrap();
    settle(&mut ed);
    assert_eq!(
        ed.fetched_info("foo").unwrap().commit.as_deref(),
        Some(v2.as_str())
    );
    answer(&mut ed, "yes");
    let before = lock(&store);
    // The next one hangs: stopped, and foo stays at v2, loaded, its lock as it was.
    commit_again(&src, "foo", "#lang control\n(define v 3)\n");
    runner.hang.store(true, Ordering::SeqCst);
    ed.package_update("foo").unwrap();
    settle(&mut ed);
    let message = ed.message().unwrap_or_default().to_owned();
    assert!(
        message.contains("package-update failed: git fetch took longer than 1 s")
            && message.contains(&format!("it stays at {}", &v2[..12])),
        "{message}"
    );
    let info = ed.fetched_info("foo").unwrap();
    assert_eq!(info.commit.as_deref(), Some(v2.as_str()));
    assert!(
        info.state.contains("loaded; the last update failed"),
        "{}",
        info.state
    );
    assert_eq!(lock(&store), before);
    assert!(store.join("foo").join(&v2).exists());
    // Rollback after the failed update goes back to v1, trusted before.
    ed.package_rollback("foo").unwrap();
    settle(&mut ed);
    assert_eq!(
        ed.fetched_info("foo").unwrap().commit.as_deref(),
        Some(v1.as_str())
    );
    assert!(ed.package_trusted("foo"));
}

// spec: packages-system/packages#R69
#[test]
fn a_call_is_not_run_late_once_the_owner_has_moved_on() {
    let dir = temp("late");
    let (src, _) = repo(&dir, "foo", "#lang control\n");
    let store = dir.join("store");
    let mut ed = editor(&store);
    ed.use_package(Declaration {
        commands: vec!["foo-do".into()],
        ..decl("foo", &src)
    })
    .unwrap();
    ed.use_packages_init_loaded();
    // Run before the fetch is done.
    let outcome = ed.run_command("foo-do", None);
    assert!(matches!(outcome, KeyOutcome::Ran { .. }), "{outcome:?}");
    // The owner moves on.
    ed.run_command("beginning-of-buffer", None);
    settle(&mut ed);
    answer(&mut ed, "yes");
    runtime_loads(&mut ed, "foo", &["foo-do"]);
    assert!(ed.take_lazy_calls().is_empty());
    assert_eq!(ed.message(), Some("foo loaded; run foo-do again"));

    // Answering the trust question is not moving on: the call runs.
    let mut ed = editor(&dir.join("store2"));
    ed.use_package(Declaration {
        commands: vec!["foo-do".into()],
        ..decl("foo", &src)
    })
    .unwrap();
    ed.use_packages_init_loaded();
    ed.run_command("foo-do", None);
    settle(&mut ed);
    answer(&mut ed, "yes");
    runtime_loads(&mut ed, "foo", &["foo-do"]);
    assert_eq!(ed.take_lazy_calls().len(), 1);
}

/// An editor where `C-c p` waits for the keymap `foo-command-map` the package foo brings,
/// trusted and loading.
fn waiting_for_a_keymap(name: &str) -> Editor {
    let dir = temp(name);
    let (src, _) = repo(&dir, "foo", "#lang control\n");
    let store = dir.join("store");
    let mut ed = editor(&store);
    ed.use_package(Declaration {
        binds: vec![Bind {
            layer: "global".into(),
            key: "C-c p".into(),
            command: "foo-command-map".into(),
            target: BindTarget::Keymap,
        }],
        ..decl("foo", &src)
    })
    .unwrap();
    ed.use_packages_init_loaded();
    settle(&mut ed);
    answer(&mut ed, "yes");
    assert!(matches!(key(&mut ed, "C-c p"), KeyOutcome::Pending));
    ed
}

// spec: input/keymaps#R78
#[test]
fn keys_waiting_for_a_keymap_stop_at_64() {
    let mut ed = waiting_for_a_keymap("keymap64");
    for _ in 2..64 {
        assert!(matches!(key(&mut ed, "x"), KeyOutcome::Pending));
    }
    assert_eq!(ed.pending_keys().len(), 64);
    match key(&mut ed, "x") {
        KeyOutcome::Unbound(keys) => assert_eq!(keys.chords().len(), 65),
        other => panic!("{other:?}"),
    }
    assert!(ed.pending_keys().is_empty());
    assert!(ed.message().unwrap().ends_with("is undefined"));
    // The wait is over: a key is read as usual, and nothing is read again on loading.
    key(&mut ed, "a");
    assert_eq!(ed.buffer(ed.current_buffer()).unwrap().text(), "a");
    ed.define_layer("foo-command-map", 0);
    runtime_loads(&mut ed, "foo", &[]);
    assert!(ed.take_replay_keys().is_empty());
}

// spec: input/keymaps#R85
#[test]
fn keys_waiting_for_a_keymap_are_dropped_when_the_runtime_goes() {
    let mut ed = waiting_for_a_keymap("keymapgone");
    assert!(matches!(key(&mut ed, "f"), KeyOutcome::Pending));
    // The runtime died mid-load: nothing will report the load.
    ed.lisp_runtime_gone();
    assert!(ed.pending_keys().is_empty());
    key(&mut ed, "a");
    assert_eq!(ed.buffer(ed.current_buffer()).unwrap().text(), "a");
    // reload-init forgets the Lisp: the same.
    let mut ed = waiting_for_a_keymap("keymapreload");
    ed.forget_lisp();
    assert!(ed.pending_keys().is_empty());
    key(&mut ed, "b");
    assert_eq!(ed.buffer(ed.current_buffer()).unwrap().text(), "b");
}
