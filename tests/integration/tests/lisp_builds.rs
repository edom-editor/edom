//! The control Lisp's library for builds, location lists and a document's files (decision
//! 0191, spec/lisp/control-library.md R132 to R146), end to end: a package declared with
//! `use-package #:load-path`, trusted with a typed yes and loaded in its sandboxed runtime,
//! runs a fake program with `compilation-start` and hears its end, sets a location list the
//! core's `next-error` goes through, writes a list buffer whose `RET` visits a line's
//! location, reads a buffer's file-local variables and file, and maps an upstream setting
//! onto its own (`#:provides`, packages R120), and finds a program on exec-path (R147).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_core::{FakeRun, MemProcesses, Value};
use edom_integration::{press, repo_root, type_text, TempDir};
use edom_lisp_host::{HostConfig, Session};

const PACKAGE: &str = r#"#lang control
(define-package lb #:version "1.0" #:description "Builds and lists, for the tests"
  #:powers ((process "fake") files)
  #:provides ((tex #:functions (lb-master) #:settings ((TeX-colour lb-colour))) latex))

(define-setting colour 'red "A colour." #:type (choice red blue))

(define-command (lb-build name dir) #:effect external
  "Run fake in DIR into the buffer NAME and say how it ended."
  (compilation-start "fake" '("a" "b") #:name name #:directory dir
                     #:timeout 30 #:progress "Fake" #:streams 'output-then-error
                     #:on-exit (lambda (end)
                                 (message "ended: code %s cancelled %s"
                                          (plist-get end ':code) (plist-get end ':cancelled)))))
(define-command (lb-kill name) #:effect local "Stop NAME's run." (compilation-kill name))
(define-command (lb-show name) #:effect local "Show NAME's output."
  (display-buffer (compilation-show name)))
(define-command (lb-output name) #:effect local "Say what NAME's run printed."
  (message "output: %s" (string-trim (compilation-output name))))

(define-command (lb-locations a b) #:effect local
  "Make A's line 2 and B's line 1 the package's errors, and list them."
  (next-error-set-locations (list (list a 2 'error "first") (list b 1 'warning "second")))
  (pop-to-buffer (next-error-list-buffer "*lb*" 'lb-list-mode
                                         (list (list "a:2: first" 0) (list "b:1: second" 1)))))
(define-derived-mode lb-list-mode compilation-mode "LB" "A list of the tests'.")
(define-command lb-next #:effect local "The next location, or none."
  (message "next: %s" (next-error-next-location)))
(define-command lb-has #:effect pure "Whether the list is set."
  (message "has: %s" (next-error-locations-p)))

(define-command lb-locals #:effect local "Say what the buffer says of itself, and its file."
  (message "%S %S %S %S %S"
           (cdr (assoc 'TeX-master (file-local-variables-alist)))
           (cdr (assoc 'mode (file-local-variables-alist)))
           (file-name-nondirectory (buffer-file-name))
           (and (project-current) #t)
           (buffer-modified-p)))
(define-command (lb-find name) #:effect pure "Say where NAME is found on exec-path."
  (message "found: %S" (executable-find name)))
(define-command lb-live #:effect local "Ask, matching the candidates to the input here."
  (define ticking
    (run-with-timer 0.02 0.02
      (lambda ()
        (let ([typed (minibuffer-contents)])
          (when typed
            (minibuffer-set-candidates
             (list (list (string-append "zz " typed) "mine") "always")))))))
  (define answer (completing-read "Live: " '("first") nil t))
  (cancel-timer ticking)
  (message "live: %S" answer))
(define-command lb-peek #:effect local "Try for a prompt this package did not open."
  (run-with-timer 0.3 nil
    (lambda () (message "peek: %S %S" (minibuffer-contents) (minibuffer-set-candidates '("mine"))))))
(define-command lb-secret #:effect local "Try to read a password being typed."
  (run-with-timer 0.3 nil
    (lambda () (message "secret: %S %S" (minibuffer-contents) (minibuffer-set-candidates '("mine")))))
  (read-passwd "Word: "))
(define-command (lb-code dir) #:effect external "Run fake on the code of DIR."
  (trusted-or-ask dir "fake would run the tests' code" "fake")
  (compilation-start "fake" '("code") #:name "*code*" #:directory dir #:code-from dir
                     #:on-exit (lambda (end) (message "code: %s" (plist-get end ':code)))))
(define-command (lb-beside name other) #:effect local "Show NAME beside OTHER."
  (display-buffer name #:beside other))
(define-command lb-trust-me #:effect external "Try to trust itself."
  (setopt trusted-code-packages '("lb")))
(define-command (lb-trust dir) #:effect local "Ask about DIR's trust, failing with fake's refusal."
  (trusted-or-ask dir "fake would run the tests' code" "fake"))
"#;

/// Pump until `done`, or panic saying what never came.
fn until(s: &mut Session, what: &str, done: impl Fn(&Session) -> bool) {
    let start = Instant::now();
    while !done(s) {
        s.send_events();
        s.pump();
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "never: {what}\necho area: {:?}\n{}",
            s.editor.message(),
            s.editor.message_log()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn prompt(s: &Session) -> String {
    s.editor
        .minibuffer()
        .map(|m| m.prompt().to_owned())
        .unwrap_or_default()
}

/// An edom with the package `lb` loaded in its sandbox, a fake program, and a project in
/// `p/` whose files the package may use.
fn session(tag: &str) -> (Session, TempDir, PathBuf, Arc<MemProcesses>) {
    let dir = TempDir::new(tag);
    let p = dir.path().join("p");
    std::fs::create_dir_all(p.join(".git")).unwrap();
    let pkg = dir.path().join("pkg");
    std::fs::create_dir_all(&pkg).unwrap();
    std::fs::write(pkg.join("lb.rkt"), PACKAGE).unwrap();
    let store = dir.path().join("store");
    let init = dir.path().join("init.rkt");
    std::fs::write(
        &init,
        format!(
            "#lang control\n(use-package lb #:load-path {:?})\n",
            pkg.display()
        ),
    )
    .unwrap();
    let root = repo_root();
    let mut config = HostConfig::new(&root);
    config.invoke_budget = Duration::from_secs(30);
    config.init_files = vec![root.join(edom_lisp_host::DEFAULT_INIT), init];
    config.sandbox = Some(edom_integration::test_sandbox(
        "lisp-builds",
        &[store.clone(), pkg],
    ));
    let processes = Arc::new(MemProcesses::new());
    let mut editor = edom_dist::editor();
    editor.set_process_runner(processes.clone());
    editor.set_evil(true);
    editor.set_package_store(Some(store)).unwrap();
    editor.grant(
        edom_core::Grant::new("lb", edom_core::GrantKind::File, p.to_string_lossy()),
        true,
    );
    let mut s = Session::start_lisp(&config)
        .and_then(|starting| starting.finish(editor))
        .expect("the Lisp runtime starts (run inside `nix develop`)");
    until(&mut s, "the trust question", |s| {
        prompt(s).starts_with("Trust package lb")
    });
    type_text(&mut s, "yes");
    press(&mut s, "RET");
    until(&mut s, "lb loaded", |s| {
        s.editor.package_enabled("lb") && s.editor.command("lb-trust").is_some()
    });
    (s, dir, p, processes)
}

fn run(s: &mut Session, command: &str, args: Vec<Value>) -> Option<String> {
    let outcome = s.run_command_with_args(command, args);
    for _ in 0..10 {
        s.send_events();
        s.pump();
    }
    match outcome {
        edom_lisp_host::SessionOutcome::Lisp {
            outcome: edom_lisp_host::InvokeOutcome::Failed(e),
            ..
        } => Some(e.message),
        _ => None,
    }
}

fn str(s: &str) -> Value {
    Value::Str(s.to_owned())
}

fn message(s: &Session) -> String {
    s.editor.message().unwrap_or_default().to_owned()
}

// spec: lisp/control-library#R132, lisp/control-library#R133, lisp/control-library#R134
// spec: lisp/control-library#R140, lisp/control-library#R143, lisp/control-library#R146
#[test]
fn compilation_start_runs_a_program_into_its_buffer_and_ends_in_a_function() {
    let (mut s, _dir, p, processes) = session("lisp-builds-run");
    processes.program("fake", |_| FakeRun::prints("hello from fake\n"));
    let dir = str(&p.to_string_lossy());
    // The package's own program, in its directory: its end reaches its function.
    assert_eq!(
        run(&mut s, "lb-build", vec![str("*fake*"), dir.clone()]),
        None
    );
    until(&mut s, "the run's end", |s| {
        message(s).starts_with("ended:")
    });
    assert_eq!(message(&s), "ended: code 0 cancelled nil");
    assert_eq!(processes.spawned()[0].args, ["a", "b"]);
    // What it printed can be read as text, too.
    assert_eq!(run(&mut s, "lb-output", vec![str("*fake*")]), None);
    assert_eq!(message(&s), "output: hello from fake");
    assert_eq!(run(&mut s, "lb-show", vec![str("*fake*")]), None);
    let b = s.editor.find_buffer("*fake*").unwrap();
    assert!(s
        .editor
        .buffer(b)
        .unwrap()
        .text()
        .contains("hello from fake"));
    // Stopped, it says so.
    processes.program("fake", |_| FakeRun::prints("waiting\n").held());
    assert_eq!(run(&mut s, "lb-build", vec![str("*fake*"), dir]), None);
    let held = processes.clone();
    until(&mut s, "it runs", move |_| held.running() == 1);
    assert_eq!(run(&mut s, "lb-kill", vec![str("*fake*")]), None);
    until(&mut s, "the stop", |s| {
        message(s) == "ended: code nil cancelled t"
    });
    // Disabled, the package's run is stopped with it.
    assert_eq!(
        run(
            &mut s,
            "lb-build",
            vec![str("*fake*"), str(&p.to_string_lossy())]
        ),
        None
    );
    let held = processes.clone();
    until(&mut s, "it runs again", move |_| held.running() == 1);
    s.editor.package_disable("lb").unwrap();
    let held = processes.clone();
    until(&mut s, "the run is stopped", move |_| held.kills() == 2);
}

// spec: lisp/control-library#R135, lisp/control-library#R136, lisp/control-library#R137
// spec: lisp/control-library#R138, lisp/control-library#R143, lisp/control-library#R146
#[test]
fn a_packages_locations_are_next_errors_and_its_list_visits_them() {
    let (mut s, _dir, p, _) = session("lisp-builds-locations");
    let (a, b) = (p.join("a.txt"), p.join("b.txt"));
    std::fs::write(&a, "one\ntwo\nthree\n").unwrap();
    std::fs::write(&b, "uno\n").unwrap();
    assert_eq!(run(&mut s, "lb-has", vec![]), None);
    assert_eq!(message(&s), "has: nil");
    let args = vec![str(&a.to_string_lossy()), str(&b.to_string_lossy())];
    assert_eq!(run(&mut s, "lb-locations", args), None);
    let list = s.editor.find_buffer("*lb*").unwrap();
    assert_eq!(s.editor.current_buffer(), list);
    assert_eq!(s.editor.major_mode(list), Some("lb-list-mode"));
    // RET on the list's second line visits b.txt, the warning.
    press(&mut s, "j");
    press(&mut s, "RET");
    let current = s.editor.current_buffer();
    assert_eq!(s.editor.buffer_name(current), Some("b.txt"));
    assert_eq!(message(&s), "second");
    // With errors in the list, the next is none after the warning visited last.
    assert_eq!(run(&mut s, "lb-next", vec![]), None);
    assert_eq!(message(&s), "next: nil");
    // The core's next-error commands go through the package's list, the one set last.
    let empty = s.editor.create_buffer("*e*");
    s.editor.switch_to_buffer(empty).unwrap();
    s.run_command("first-error", None);
    let current = s.editor.current_buffer();
    assert_eq!(s.editor.buffer_name(current), Some("a.txt"));
    let leaf = s.editor.buffer(current).unwrap();
    assert_eq!(leaf.line_of(s.editor.point()), 1, "line 2");
    assert_eq!(run(&mut s, "lb-has", vec![]), None);
    assert_eq!(message(&s), "has: t");
}

// spec: lisp/control-library#R148
#[test]
fn a_package_gives_its_own_prompt_candidates_as_its_input_changes() {
    let (mut s, _dir, _, _) = session("lisp-builds-live");
    let shown = |s: &Session| -> Vec<String> {
        let prompt = s.editor.minibuffer().expect("the prompt");
        (0..prompt.matches().len())
            .map(|i| prompt.matched(i).unwrap().text.to_string())
            .collect()
    };
    s.run_command("lb-live", None);
    until(&mut s, "the prompt", |s| prompt(s).ends_with("Live: "));
    type_text(&mut s, "ab");
    // In the order given, and shown though "always" does not match the input.
    until(&mut s, "what the package makes of the input", |s| {
        shown(s) == ["zz ab", "always"]
    });
    type_text(&mut s, "c");
    until(&mut s, "the input's change", |s| shown(s)[0] == "zz abc");
    press(&mut s, "RET");
    until(&mut s, "the answer", |s| message(s) == "live: \"zz abc\"");
    // Another's prompt it neither reads nor changes, nor a password of its own.
    s.run_command("lb-peek", None);
    press(&mut s, "M-x");
    type_text(&mut s, "forw");
    let before = shown(&s);
    until(&mut s, "the try", |s| {
        s.editor.message_log().contains("peek: nil nil")
    });
    assert_eq!(shown(&s), before);
    press(&mut s, "C-g");
    s.run_command("lb-secret", None);
    until(&mut s, "the password prompt", |s| {
        prompt(s).ends_with("Word: ")
    });
    type_text(&mut s, "pw");
    until(&mut s, "the try", |s| {
        s.editor.message_log().contains("secret: nil nil")
    });
}

// spec: lisp/control-library#R139, lisp/control-library#R141, lisp/control-library#R142
#[test]
fn a_buffer_says_its_locals_its_file_and_its_project() {
    let (mut s, _dir, p, _) = session("lisp-builds-locals");
    let file = p.join("one.tex");
    std::fs::write(
        &file,
        "% -*- mode: latex -*-\nOne.\n%%% Local Variables:\n%%% TeX-master: \"../main\"\n%%% End:\n",
    )
    .unwrap();
    let b = s.editor.open_file(&file).unwrap();
    s.editor.switch_to_buffer(b).unwrap();
    assert_eq!(run(&mut s, "lb-locals", vec![]), None);
    assert_eq!(message(&s), "\"../main\" latex \"one.tex\" t nil");
    // Trust: asked, and refused at once with the core's error for fake.
    let other = s.editor.create_buffer("*o*");
    s.editor.switch_to_buffer(other).unwrap();
    let refused = run(&mut s, "lb-trust", vec![str(&p.to_string_lossy())]);
    assert_eq!(
        refused,
        Some(format!(
            "{} is not trusted, so fake does not run there (M-x trust-directory)",
            p.display()
        ))
    );
}

// spec: packages-system/packages#R120
#[test]
fn a_lisp_package_provides_a_feature_and_its_upstream_setting() {
    let (mut s, _dir, _p, _) = session("lisp-builds-provides");
    s.editor
        .package_set("", "TeX-colour", Value::Str("blue".into()))
        .unwrap();
    assert_eq!(
        s.editor.setting::<String>("lb-colour").as_deref(),
        Some("blue")
    );
    assert_eq!(s.editor.feature_provider("tex").as_deref(), Some("lb"));
    assert_eq!(s.editor.feature_provider("latex").as_deref(), Some("lb"));
    // No note that the upstream name is going: it is not a former name.
    assert!(!s.editor.message_log().contains("TeX-colour is now"));
}

// spec: lisp/control-library#R147, platform/processes#R87
#[test]
fn executable_find_answers_a_program_on_the_project_path_and_runs_nothing() {
    use std::os::unix::fs::PermissionsExt;
    let (mut s, dir, p, processes) = session("lisp-builds-find");
    // The project's environment puts its own tools first on PATH.
    let tools = dir.path().join("tools");
    std::fs::create_dir_all(&tools).unwrap();
    let tool = tools.join("edom-project-tool");
    std::fs::write(&tool, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    struct Env(String, PathBuf);
    impl edom_core::ProjectEnv for Env {
        fn env_for(
            &self,
            dir: &std::path::Path,
            _: Option<Duration>,
            _: &edom_core::ProcessAccess,
        ) -> Option<Arc<edom_core::EnvChanges>> {
            dir.starts_with(&self.1)
                .then(|| Arc::new(vec![("PATH".to_owned(), Some(self.0.clone()))]))
        }
        fn status(&self, _: &std::path::Path) -> Option<edom_core::ProjectEnvStatus> {
            None
        }
        fn loading(&self, _: &std::path::Path) -> bool {
            false
        }
    }
    s.editor
        .set_project_env_provider(Some(Arc::new(Env(tools.display().to_string(), p.clone()))));
    let file = p.join("one.txt");
    std::fs::write(&file, "one\n").unwrap();
    let b = s.editor.open_file(&file).unwrap();
    s.editor.switch_to_buffer(b).unwrap();
    assert_eq!(run(&mut s, "lb-find", vec![str("edom-project-tool")]), None);
    assert_eq!(
        message(&s),
        format!("found: {:?}", tool.display().to_string())
    );
    // Outside the project it is not on exec-path; a path is not a name.
    let other = s.editor.create_buffer("*o*");
    s.editor.switch_to_buffer(other).unwrap();
    assert_eq!(run(&mut s, "lb-find", vec![str("edom-project-tool")]), None);
    assert_eq!(message(&s), "found: nil");
    assert_eq!(
        run(&mut s, "lb-find", vec![str(&tool.display().to_string())]),
        None
    );
    assert_eq!(message(&s), "found: nil");
    // The guarded package found a program its powers do not name, and ran nothing.
    assert!(processes.spawned().is_empty());
}

// spec: security/grants-trust#R65
#[test]
fn a_package_trusted_everywhere_runs_code_unasked() {
    let (mut s, _dir, p, processes) = session("lisp-builds-trusted");
    processes.piped_program("fake", |_| {
        edom_core::FakePiped::new(|_| edom_core::FakePipeReply::default())
    });
    let dir = str(&p.to_string_lossy());
    let refused = run(&mut s, "lb-code", vec![dir.clone()]).expect("not trusted");
    assert!(refused.contains("is not trusted"), "{refused}");
    until(&mut s, "the question", |s| {
        prompt(s).contains("is not trusted")
    });
    press(&mut s, "C-g");
    // The package cannot give itself that.
    let refused = run(&mut s, "lb-trust-me", vec![]).expect("the owner's to set");
    assert!(refused.contains("only the owner sets"), "{refused}");
    assert!(processes.spawned().is_empty());
    let named = |names: &[&str]| Value::List(names.iter().map(|n| str(n)).collect());
    let setting = edom_core::TRUSTED_CODE_PACKAGES;
    s.editor.set_setting(setting, named(&["lb"])).unwrap();
    assert_eq!(run(&mut s, "lb-code", vec![dir.clone()]), None);
    until(&mut s, "the run's end", |s| message(s) == "code: 0");
    assert_eq!(processes.spawned()[0].args, ["code"]);
    assert!(
        !s.editor.is_trusted(&p),
        "the directory itself stays untrusted"
    );
    // Taken back, it is refused again.
    s.editor.set_setting(setting, named(&[])).unwrap();
    assert!(run(&mut s, "lb-code", vec![dir]).is_some());
    assert_eq!(processes.spawned().len(), 1);
}

// spec: lisp/control-library#R143
#[test]
fn a_buffer_is_shown_beside_another_in_that_ones_workspace() {
    let (mut s, _dir, _p, _processes) = session("lisp-builds-beside");
    let ed = &mut s.editor;
    let home = ed.current_workspace();
    let file = ed.create_buffer("file");
    ed.switch_to_buffer(file).unwrap();
    let window = ed.selected_window();
    ed.run_command("workspace-new", None);
    let away = ed.current_workspace();
    assert_ne!(home, away);
    let info = ed.create_buffer("info");
    ed.switch_to_buffer(info).unwrap();
    // From another workspace: nothing on screen changes but the window that showed it.
    let beside = vec![str("info"), str("file")];
    assert_eq!(run(&mut s, "lb-beside", beside.clone()), None);
    let ed = &mut s.editor;
    assert_eq!(ed.current_workspace(), away);
    assert_ne!(ed.current_buffer(), info);
    assert_eq!(ed.buffer_workspace(info), Some(home));
    let shown = ed.buffer_windows(info);
    assert_eq!(shown.len(), 1);
    assert_eq!(ed.window_workspace(shown[0]), Some(home));
    assert_eq!(
        ed.window_buffer(window),
        Some(file),
        "the file keeps its window"
    );
    // Again: the same window.
    assert_eq!(run(&mut s, "lb-beside", beside), None);
    assert_eq!(s.editor.buffer_windows(info), shown);
}
