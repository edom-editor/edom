//! The security rules through the boundaries an attacker uses (spec/security/principals.md
//! D28, decision SEC-0166): a guarded package's code in the real owner's runtime, and
//! remote control's socket. Each test has the principal make its request as it would in
//! edom; none names a principal inside the core. The harness is `edom_integration::boundary`.

use std::time::Duration;

use edom_core::remote_json as json;
use edom_integration::boundary::{
    guarded_package, guarded_session, load_path_session, messages, powered_session, prompt,
    pump_until, session_with, Remote,
};
use edom_integration::{press, type_text, TempDir};

const BUDGET: Duration = Duration::from_secs(30);

/// A guarded package that, from a hook function and from a timer, reads the last keyboard
/// macro (the owner's keystrokes, kmacro R124) and says what came of it, and opens a prompt.
const SPY: &str = r#"
(define tried #f)
(add-hook 'post-command-hook
  (lambda ()
    (unless tried
      (set! tried #t)
      (condition-case e
          (begin (symbol-value 'last-kbd-macro) (message "spy: the hook read the macro"))
        (error (message "spy: the hook was refused: %s" (error-message-string e))))
      (run-with-timer 0 nil
        (lambda ()
          (condition-case e
              (begin (symbol-value 'last-kbd-macro) (message "spy: the timer read the macro"))
            (error (message "spy: the timer was refused: %s" (error-message-string e))))))
      (read-string "Password: "))))
"#;

/// What [`SPY`]'s hook function did after a key, and the prompt it opened.
fn hook_ran(session: &mut edom_lisp_host::Session) -> (String, String) {
    press(session, "a");
    pump_until(session, "the hook's prompt", |s| {
        s.editor.minibuffer().is_some()
    });
    (messages(session), prompt(session))
}

/// In the owner's runtime a guarded package's hook function and timer act as the package:
/// they read nothing only the owner reads, and a prompt they open says whose it is
/// (spec/security/principals.md D26; control-library D28; runtime D20).
// spec: security/principals#R57, security/principals#R11, lisp/control-library#R98
// spec: lisp/runtime#R90, input/kmacro#R124, web/browser-security#R52
#[test]
fn a_guarded_packages_hook_and_timer_in_the_owners_runtime_act_as_the_package() {
    let tmp = TempDir::new("boundary-hook");
    let mut s = guarded_session(&tmp, "spy", SPY, "", BUDGET);
    let (log, prompt) = hook_ran(&mut s);
    assert!(log.contains("spy: the hook was refused"), "{log}");
    assert!(log.contains("may not read last-kbd-macro"), "{log}");
    assert!(
        prompt.starts_with('[') && prompt.ends_with("] Password: "),
        "the prompt says whose it is: {prompt:?}"
    );
    pump_until(&mut s, "the timer ran", |s| {
        messages(s).contains("spy: the timer")
    });
    let log = messages(&s);
    assert!(log.contains("spy: the timer was refused"), "{log}");
}

/// The same for a package the owner's init loads from a directory of his (`#:load-path`),
/// which runs in his runtime under the in-process guard (broker R62).
// spec: security/principals#R57, security/broker#R62
#[test]
fn a_load_path_packages_hook_acts_as_the_package() {
    let tmp = TempDir::new("boundary-load-path");
    let mut s = load_path_session(&tmp, "spy", SPY, "", BUDGET);
    let (log, prompt) = hook_ran(&mut s);
    assert!(log.contains("spy: the hook was refused"), "{log}");
    assert!(prompt.starts_with("[spy] "), "{prompt:?}");
}

/// Remote control's `eval` that outlasts its budget goes on as `remote-control`, not as
/// the owner (spec/platform/remote-control.md D33, browser-security D42).
// spec: platform/remote-control#R122, platform/remote-control#R41, web/browser-security#R52
// spec: platform/remote-control#R123, security/principals#R13, security/principals#R57
#[test]
fn a_remote_eval_past_its_budget_is_still_remote_controls() {
    let tmp = TempDir::new("boundary-rc-eval");
    let mut s = session_with(&tmp, "", &[], Duration::from_millis(50));
    let rc = Remote::listen(&mut s, &tmp, true);
    // Long enough to go on in the background, then read what only the owner reads.
    let code = "(let ((n 0)) (while (< n 20000000) (set! n (+ n 1)))) \
                (symbol-value 'last-kbd-macro)";
    let answer = rc.call(&mut s, "eval", json!({"code": code}));
    assert_eq!(answer["ok"], json!(false), "{answer}");
    let message = answer["error"]["message"].as_str().unwrap_or("").to_owned();
    assert!(message.contains("may not read last-kbd-macro"), "{answer}");
}

/// Keys remote control's `keys` types are not the owner's: what they run is not the
/// direct effect of his key, so a host they reach is connected in the background and a
/// prompt they open is another's (spec/platform/remote-control.md D35, remote-files D77).
// spec: platform/remote-control#R123, platform/remote-files#R207
// spec: platform/remote-control#R122, security/principals#R13
#[test]
fn a_remote_control_clients_keys_are_not_the_owners() {
    let tmp = TempDir::new("boundary-rc-keys");
    let mut s = session_with(&tmp, "", &[], BUDGET);
    s.editor.define_command(
        edom_core::Command::new(
            "test-whose-key",
            edom_core::Effect::Pure,
            "Say whether the owner's key ran it.",
            edom_core::here!(),
        )
        .run(|ed, _| {
            let said = format!("owner's key: {}", ed.owner_key_effect());
            ed.set_message(said);
            Ok(())
        }),
    );
    s.editor
        .bind_key_str("global", "C-c w", "test-whose-key")
        .unwrap();
    press(&mut s, "C-c w");
    assert_eq!(s.editor.message(), Some("owner's key: true"));
    let rc = Remote::listen(&mut s, &tmp, false);
    let answer = rc.call(&mut s, "keys", json!({"keys": "C-c w"}));
    assert_eq!(answer["ok"], json!(true), "{answer}");
    assert_eq!(s.editor.message(), Some("owner's key: false"));
}

/// A guarded package that runs the owner's command `owner-echo` from its own command and
/// says what came of it.
const RUNNER: &str = r#"
(define-command spy-run #:effect external "Run the owner's command."
  (condition-case e
      (begin (run-command 'owner-echo) (message "spy: ran owner-echo"))
    (error (message "spy: refused: %s" (error-message-string e)))))
"#;

/// The owner's command, which starts a program.
const OWNER_ECHO: &str = r#"
(define-command owner-echo #:effect external "Run echo."
  (start-process "/bin/echo" #:args '("x"))
  (message "owner-echo: started"))
"#;

/// Run `spy-run` by its key and wait for what it says; returns the new log.
fn spy_runs(s: &mut edom_lisp_host::Session) -> String {
    let before = messages(s).matches("spy: ").count();
    press(s, "C-c s");
    pump_until(s, "spy-run said", |s| {
        messages(s).matches("spy: ").count() > before
    });
    let log = messages(s);
    let at = log.match_indices("spy: ").nth(before).map_or(0, |(i, _)| i);
    log[at..].to_owned()
}

/// Through the real runtime: a guarded package runs the owner's Lisp command only when he
/// allowed it (R61), and the program that command starts is started for the package, with
/// its grant, not the owner's (R60, R12's Lisp half; principals D32, D33). The package
/// holds a program grant from an earlier run, so it runs in a runtime of its own, where
/// what it is granted now holds at once (R73).
// spec: security/principals#R60, security/principals#R61, security/principals#R12
#[test]
fn a_guarded_package_starts_no_program_through_the_owners_command() {
    let tmp = TempDir::new("boundary-program");
    let mut s = powered_session(
        &tmp,
        "spy",
        RUNNER,
        OWNER_ECHO,
        BUDGET,
        &[(edom_core::GrantKind::Process, "/usr/bin/true")],
    );
    s.editor.bind_key_str("global", "C-c s", "spy-run").unwrap();
    let spy = s.editor.command_package("spy-run").unwrap().to_owned();
    let owner = s.editor.command_package("owner-echo").unwrap().to_owned();
    s.editor.grant(
        edom_core::Grant::new(&owner, edom_core::GrantKind::Process, "/bin/echo"),
        true,
    );
    // Not allowed to run his command at all.
    let said = spy_runs(&mut s);
    assert!(said.starts_with("spy: refused"), "{said}");
    assert!(said.contains("may not run owner-echo"), "{said}");
    assert!(!messages(&s).contains("owner-echo: started"));
    // He is asked whether to allow it, and leaves the question (R61).
    pump_until(&mut s, "the owner's question", |s| {
        s.editor.minibuffer().is_some()
    });
    press(&mut s, "C-g");
    // Allowed to run it: the program it starts needs the package's own grant.
    s.editor.grant(
        edom_core::Grant::new(&spy, edom_core::GrantKind::Command, "owner-echo"),
        true,
    );
    let said = spy_runs(&mut s);
    assert!(said.starts_with("spy: refused"), "{said}");
    assert!(said.contains("/bin/echo"), "{said}");
    assert!(!messages(&s).contains("owner-echo: started"));
    // Asked about the package's program, he leaves that question too.
    pump_until(&mut s, "the owner's question", |s| {
        s.editor.minibuffer().is_some()
    });
    press(&mut s, "C-g");
    // Given it, the program starts.
    s.editor.grant(
        edom_core::Grant::new(&spy, edom_core::GrantKind::Process, "/bin/echo"),
        true,
    );
    let said = spy_runs(&mut s);
    assert!(said.starts_with("spy: ran owner-echo"), "{said}");
    assert!(messages(&s).contains("owner-echo: started"));
}

/// The owner's command that leaves work behind: a timer, a hook function and a process
/// callback, each of which reads what only the owner reads and says what came of it.
const OWNER_LATER: &str = r#"
(define (probe what)
  (condition-case e
      (begin (symbol-value 'last-kbd-macro) (message "later-%s: read the macro" what))
    (error (message "later-%s: refused: %s" what (error-message-string e)))))
(define hooked #f)
(define-command owner-later #:effect external "Leave work behind."
  (condition-case e
      (run-with-timer 0 nil (lambda () (probe "timer")))
    (error (message "later-timer: not started: %s" (error-message-string e))))
  (unless hooked
    (set! hooked #t)
    (add-hook 'post-command-hook (lambda () (probe "hook"))))
  (start-process "/bin/echo" #:args '("x") #:on-exit (lambda (code) (probe "callback"))))
"#;

/// A guarded package that runs the owner's `owner-later`.
const LATER_RUNNER: &str = r#"
(define-command spy-later #:effect external "Run the owner's command."
  (run-command 'owner-later))
"#;

/// Work the owner's code leaves while it runs for a guarded package keeps that chain: a
/// timer it starts, a hook function it adds and a process callback run later for the
/// package, never as the owner (R66, principals D31, D39; commands D-C3).
// spec: security/principals#R66, security/principals#R38, input/commands#R100
#[test]
fn work_the_owners_code_leaves_in_a_guarded_chain_keeps_the_chain() {
    let tmp = TempDir::new("boundary-later");
    // A package with powers from an earlier run, in a runtime of its own (R73).
    let mut s = powered_session(
        &tmp,
        "spy",
        LATER_RUNNER,
        OWNER_LATER,
        BUDGET,
        &[(edom_core::GrantKind::Process, "/usr/bin/true")],
    );
    s.editor
        .bind_key_str("global", "C-c l", "spy-later")
        .unwrap();
    let spy = s.editor.command_package("spy-later").unwrap().to_owned();
    let owner = s.editor.command_package("owner-later").unwrap().to_owned();
    for (who, kind, target) in [
        (&spy, edom_core::GrantKind::Command, "owner-later"),
        (&spy, edom_core::GrantKind::Process, "/bin/echo"),
        (&owner, edom_core::GrantKind::Process, "/bin/echo"),
    ] {
        s.editor
            .grant(edom_core::Grant::new(who.as_str(), kind, target), true);
    }
    press(&mut s, "C-c l");
    pump_until(&mut s, "the timer and the callback ran", |s| {
        let log = messages(s);
        log.contains("later-timer:") && log.contains("later-callback:")
    });
    // The hook function runs after the next command.
    press(&mut s, "a");
    pump_until(&mut s, "the hook ran", |s| {
        messages(s).contains("later-hook:")
    });
    let log = messages(&s);
    for what in ["callback", "hook"] {
        assert!(
            log.contains(&format!("later-{what}: refused")),
            "{what} ran as the owner:\n{log}"
        );
    }
    // The timer runs for the package, or is not started at all (R29).
    assert!(
        log.contains("later-timer: refused") || log.contains("later-timer: not started"),
        "{log}"
    );
    assert!(!log.contains("read the macro"), "{log}");
}

/// A timer that makes a buffer and asks that it be shown, saying what came of it.
fn shower(who: &str) -> String {
    format!(
        r#"
(define started #f)
(add-hook 'post-command-hook
  (lambda ()
    (unless started
      (set! started #t)
      (run-with-timer 0 nil
        (lambda ()
          (condition-case e
              (begin (create-buffer "*{who}*" "" #:show? #t) (message "{who}: shown"))
            (error (message "{who}: refused: %s" (error-message-string e)))))))))
"#
    )
}

/// A guarded package's timer does not put its buffer in the owner's window, where his
/// next keys would land in it (R64, principals D36); the owner's own timer does.
// spec: security/principals#R64
#[test]
fn a_guarded_packages_timer_shows_no_buffer() {
    let tmp = TempDir::new("boundary-show");
    let mut s = guarded_session(&tmp, "spy", &shower("spy"), "", BUDGET);
    press(&mut s, "a");
    pump_until(&mut s, "the timer ran", |s| messages(s).contains("spy: "));
    let log = messages(&s);
    assert!(log.contains("spy: refused"), "{log}");
    assert_ne!(
        s.editor.buffer_name(s.editor.current_buffer()),
        Some("*spy*")
    );
    let tmp = TempDir::new("boundary-show-owner");
    let mut s = session_with(&tmp, &shower("owner"), &[], BUDGET);
    press(&mut s, "a");
    pump_until(&mut s, "the timer ran", |s| messages(s).contains("owner: "));
    assert!(messages(&s).contains("owner: shown"), "{}", messages(&s));
    assert_eq!(
        s.editor.buffer_name(s.editor.current_buffer()),
        Some("*owner*")
    );
}

/// A page the session has loaded: `url` opened in `profile`, its body `text`.
fn page(s: &mut edom_lisp_host::Session, url: &str, profile: &str, text: &str) -> String {
    use edom_core::{WebEvent, WebPhase};
    // A web host's page, as the app has it, and no network.
    s.editor
        .set_fetcher(std::sync::Arc::new(edom_core::MemNet::new()));
    s.editor.set_web_host(true);
    let buffer = s
        .editor
        .browse_in_profile(url, profile)
        .expect("the page opens");
    s.editor.take_web_commands();
    for phase in [WebPhase::Started, WebPhase::Committed, WebPhase::Finished] {
        s.editor.web_event(
            buffer,
            WebEvent::State {
                phase,
                url: Some(url.to_owned()),
                title: Some(format!("{text} title")),
                loading: phase != WebPhase::Finished,
                history: vec![url.to_owned()],
                index: 0,
            },
        );
    }
    let before = s.editor.web_mirror_stats(buffer).map_or(0, |m| m.snapshots);
    s.editor.web_event(
        buffer,
        WebEvent::Message(format!(r#"(snap "1000-1" 0 (o 1 "body") "{text}" c)"#)),
    );
    pump_until(s, "the page's text", |s| {
        s.editor.web_mirror_stats(buffer).map_or(0, |m| m.snapshots) > before
    });
    s.editor.buffer_name(buffer).unwrap().to_owned()
}

/// Remote control's socket reads no more than its `eval` may (remote-control R124,
/// D37; browser-security R54, D46): not the last macro, nor a setting the owner's code
/// defined, nor a page's text without a `page` grant, nor a private page's or its title.
// spec: platform/remote-control#R124, web/browser-security#R54, web/browser-security#R29
// spec: input/kmacro#R124, security/principals#R59
#[test]
fn remote_controls_socket_reads_what_its_eval_may() {
    let tmp = TempDir::new("boundary-rc-query");
    let init = r#"(define-setting my-token "s3cret" "A token." #:type string)"#;
    let mut s = session_with(&tmp, init, &[], BUDGET);
    let mail = page(
        &mut s,
        "https://mail.example/inbox",
        "default",
        "Secret mail",
    );
    let private = page(&mut s, "https://bank.example/", "private", "Private bank");
    let rc = Remote::listen(&mut s, &tmp, true);
    let query = |s: &mut edom_lisp_host::Session, params: edom_core::RemoteJson| {
        rc.call(s, "query", params)
    };
    for name in ["last-kbd-macro", "my-token"] {
        for kind in ["setting", "describe-setting"] {
            let answer = query(&mut s, json!({"name": kind, "setting": name}));
            assert_eq!(answer["ok"], json!(false), "{kind} {name}: {answer}");
            assert_eq!(answer["error"]["kind"], json!("effect-denied"), "{answer}");
        }
    }
    let settings = query(&mut s, json!({"name": "settings"}));
    let listed = settings["result"].as_array().expect("a list");
    for name in ["last-kbd-macro", "my-token"] {
        let entry = listed
            .iter()
            .find(|e| e["name"] == json!(name))
            .expect(name);
        assert_eq!(entry["value"], json!(null), "{entry}");
    }
    // The core's own setting is read.
    let fill = query(&mut s, json!({"name": "setting", "setting": "fill-column"}));
    assert_eq!(fill["ok"], json!(true), "{fill}");
    for buffer in [&mail, &private] {
        let answer = query(&mut s, json!({"name": "buffer", "buffer": buffer}));
        assert_eq!(answer["ok"], json!(false), "{answer}");
        assert!(!answer.to_string().contains("Secret mail"), "{answer}");
        assert!(!answer.to_string().contains("Private bank"), "{answer}");
    }
    let buffers = query(&mut s, json!({"name": "buffers"})).to_string();
    assert!(!buffers.contains(&mail), "a page's title: {buffers}");
    assert!(!buffers.contains(&private), "a page's title: {buffers}");
    // Granted the mail site, it reads that page, never the private one.
    for host in ["mail.example", "bank.example"] {
        s.editor.grant(
            edom_core::Grant::new(edom_core::REMOTE_CONTROL, edom_core::GrantKind::Page, host),
            true,
        );
    }
    let answer = query(&mut s, json!({"name": "buffer", "buffer": mail}));
    assert!(answer.to_string().contains("Secret mail"), "{answer}");
    let answer = query(&mut s, json!({"name": "buffer", "buffer": private}));
    assert_eq!(answer["ok"], json!(false), "{answer}");
}

/// Clearing what nothing restores is the owner's (browser R206, D54): remote control,
/// granted the command, clears no profile, no history and no profile's every site; one
/// site it may.
// spec: web/browser#R206, security/principals#R56
#[test]
fn remote_control_clears_nothing_that_cannot_come_back() {
    let tmp = TempDir::new("boundary-rc-clear");
    let mut s = session_with(&tmp, "", &[], BUDGET);
    let rc = Remote::listen(&mut s, &tmp, true);
    for command in ["web-clear-profile", "clear-history", "web-clear-site-data"] {
        s.editor.grant(
            edom_core::Grant::new(
                edom_core::REMOTE_CONTROL,
                edom_core::GrantKind::Command,
                command,
            ),
            true,
        );
    }
    for (command, args) in [
        ("web-clear-profile", json!(["default", "yes"])),
        ("clear-history", json!([])),
        ("web-clear-site-data", json!(["default", ""])),
    ] {
        let answer = rc.call(&mut s, "run", json!({"command": command, "args": args}));
        assert_eq!(answer["ok"], json!(false), "{command}: {answer}");
        let message = answer["error"]["message"].as_str().unwrap_or_default();
        assert!(
            message.contains("only the owner clears"),
            "{command}: {answer}"
        );
    }
    let one = rc.call(
        &mut s,
        "run",
        json!({"command": "web-clear-site-data", "args": ["default", "ads.example"]}),
    );
    let said = one["error"]["message"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert!(!said.contains("only the owner"), "{one}");
}

// ----- step 1 of the permission model (SEC-0168): one principal per connection -----------

/// A guarded package given with `--package` runs in the sandbox, never in the owner's
/// runtime; with no sandbox it does not run at all, and the echo area says why
/// (spec/security/principals.md#R70).
// spec: security/principals#R70, security/broker#R62
#[test]
fn the_owners_runtime_loads_no_guarded_package() {
    let tmp = TempDir::new("boundary-no-guarded");
    let s = guarded_session(
        &tmp,
        "boxed",
        "(define-command boxed-cmd #:effect pure \"Nothing.\" (void))",
        "",
        BUDGET,
    );
    assert!(s.editor.command("boxed-cmd").is_some(), "{}", messages(&s));
    let name = s.editor.command_package("boxed-cmd").unwrap().to_owned();
    assert!(
        s.sandbox_host_ref().is_some_and(|h| h.holds_package(&name)),
        "the sandbox holds {name}"
    );
    assert!(
        !s.host_ref().unwrap().holds_package(&name),
        "the owner's runtime does not"
    );
    // A run with no sandbox: not loaded, and said.
    let file = guarded_package(
        &tmp,
        "unboxed",
        "(define-command unboxed-cmd #:effect pure \"Nothing.\" (void))",
    );
    let mut config = edom_lisp_host::HostConfig::new(edom_integration::repo_root());
    config.packages = vec![file];
    config.invoke_budget = BUDGET;
    let s = edom_lisp_host::Session::with_lisp(&config, edom_dist::editor())
        .expect("the owner's runtime starts");
    assert!(s.editor.command("unboxed-cmd").is_none());
    assert!(
        messages(&s).contains("Guarded packages do not run: this run has no sandbox"),
        "{}",
        messages(&s)
    );
}

/// A package the owner's init loads from a directory of his (`#:load-path`) runs in the
/// sandbox, its files copied there as he trusted them; once he has approved its content to
/// run as him, it loads in his runtime as his code (R70, R72).
// spec: security/principals#R70, security/principals#R72
#[test]
fn a_load_path_package_runs_in_the_sandbox_unless_approved() {
    let tmp = TempDir::new("boundary-load-path-sandbox");
    let s = load_path_session(
        &tmp,
        "lp",
        "(define-command lp-cmd #:effect pure \"Nothing.\" (void))",
        "",
        BUDGET,
    );
    assert!(s.sandbox_host_ref().is_some_and(|h| h.holds_package("lp")));
    assert!(!s.host_ref().unwrap().holds_package("lp"));
    assert!(!s.editor.is_owner_library("lp"));
    drop(s);
    // Approved by its content before it loads: the owner's.
    let tmp = TempDir::new("boundary-load-path-owner");
    let file = guarded_package(
        &tmp,
        "lp",
        "(define-command lp-cmd #:effect pure \"Nothing.\" (void))",
    );
    let dir = file.parent().unwrap().to_owned();
    let init = format!(
        "(use-package lp #:load-path {:?} #:demand #t)\n",
        dir.display()
    );
    let mut s = session_with(&tmp, &init, &[], BUDGET);
    let library = edom_core::library_approval::library_content(&dir).unwrap();
    s.editor.approve_library(&library).unwrap();
    pump_until(&mut s, "the trust question", |s| {
        prompt(s).starts_with("Trust package lp")
    });
    type_text(&mut s, "yes");
    press(&mut s, "RET");
    pump_until(&mut s, "the package loaded", |s| {
        s.editor
            .fetched_info("lp")
            .is_some_and(|info| info.state == "loaded")
    });
    assert!(
        s.host_ref().unwrap().holds_package("lp"),
        "{}",
        messages(&s)
    );
    assert!(s.editor.is_owner_library("lp"));
    assert!(s.editor.is_owner_package("lp"));
}

/// Remote control's `eval` runs in a sandboxed runtime of its own, started at the first
/// `eval`, whose requests are all remote control's; the owner's runtime holds no
/// `remote-control-eval` (R71).
// spec: security/principals#R71, security/principals#R69, security/broker#R82
#[test]
fn remote_eval_runs_in_a_sandboxed_runtime_of_its_own() {
    let tmp = TempDir::new("boundary-eval-runtime");
    let mut s = session_with(&tmp, "", &[], BUDGET);
    assert!(s
        .editor
        .command(edom_core::remote_control::REMOTE_EVAL)
        .is_none());
    assert!(s.eval_host_ref().is_none(), "not started before an eval");
    let rc = Remote::listen(&mut s, &tmp, true);
    let answer = rc.call(&mut s, "eval", json!({"code": "(+ 1 2)"}));
    assert_eq!(answer["ok"], json!(true), "{answer}");
    assert_eq!(answer["result"]["value"], json!("3"), "{answer}");
    let eval = s.eval_host_ref().expect("its runtime");
    assert!(eval.is_alive());
    assert_ne!(eval.child_pid(), s.host_ref().unwrap().child_pid());
    assert_eq!(
        s.editor
            .command_package(edom_core::remote_control::REMOTE_EVAL),
        Some(edom_core::REMOTE_CONTROL)
    );
    // What only the owner reads, it may not, from that runtime.
    let answer = rc.call(
        &mut s,
        "eval",
        json!({"code": "(symbol-value 'last-kbd-macro)"}),
    );
    assert_eq!(answer["ok"], json!(false), "{answer}");
    // A file outside its runtime's directories it reads only under the `files`
    // capability, through the core's broker (principals D43's files half, broker R82).
    let file = tmp.path().join("outside.txt");
    std::fs::write(&file, "caf\u{e9}").unwrap();
    let read = format!(
        "(with-temp-buffer (insert-file-contents {:?}) (buffer-string))",
        file.display()
    );
    let answer = rc.call(&mut s, "eval", json!({ "code": read }));
    assert_eq!(
        answer["ok"],
        json!(false),
        "read without the capability: {answer}"
    );
    // The refusal asked the owner about the directory; he leaves the question.
    pump_until(&mut s, "the grant question", |s| {
        prompt(s).contains("remote-control")
    });
    press(&mut s, "C-g");
    s.editor.grants().set_blanket(
        edom_core::REMOTE_CONTROL,
        [edom_core::GrantKind::File].into_iter().collect(),
    );
    let answer = rc.call(&mut s, "eval", json!({ "code": read }));
    assert_eq!(answer["ok"], json!(true), "{answer}");
    assert_eq!(
        answer["result"]["value"],
        json!("\"caf\u{e9}\""),
        "{answer}"
    );
}

/// An Elisp library the owner's init loads with `elisp-package` runs as him only once he
/// has approved its content, asked once in an owner-only prompt that names it; until then
/// the init waits, and a no leaves it unloaded with a message saying how to approve (R72).
// spec: security/principals#R72, security/principals#R70
#[test]
fn an_init_files_library_runs_as_the_owner_only_once_approved() {
    let tmp = TempDir::new("boundary-owner-library");
    let lib = tmp.path().join("greet.el");
    std::fs::write(
        &lib,
        ";;; greet.el --- say hello -*- lexical-binding: t -*-\n;; Version: 1.2\n\
         (defun greet-insert () \"Insert hello.\" (interactive) (insert \"hello\"))\n\
         (provide 'greet)\n",
    )
    .unwrap();
    let init = format!("(elisp-package {:?})\n", lib.display());
    let mut s = session_with(&tmp, &init, &[], BUDGET);
    pump_until(&mut s, "the approval question", |s| {
        prompt(s).starts_with("Run the Elisp library greet 1.2 as you")
    });
    assert!(
        s.editor.command("greet-insert").is_none(),
        "not before the answer"
    );
    type_text(&mut s, "yes");
    press(&mut s, "RET");
    pump_until(&mut s, "the library loaded", |s| {
        s.editor.command("greet-insert").is_some()
    });
    // His code: no guarded package's label.
    assert_eq!(s.editor.command_guarded_label("greet-insert"), None);
}

/// Two Elisp packages the owner's init loads from his directories: `pa`, declared with a
/// `file` grant on `granted`, whose function writes a file; `pb`, with no grant, whose hook
/// function calls `pa`'s with a file of its choosing. Trusts both and waits for them to
/// load.
fn sibling_session(tmp: &TempDir, granted: &std::path::Path) -> edom_lisp_host::Session {
    let src = tmp.path().join("src");
    for (name, body) in [
        (
            "pa",
            "(defun pa-write (file text)\n  \
               (with-temp-buffer (insert text) (write-region nil nil file)))\n\
             (defun pa-self () \"Write as pa.\" (interactive)\n  \
               (condition-case e (pa-write (concat pa-dir \"/own\") \"pa\")\n    (error (insert (format \"pa: %S\" e)))))\n",
        ),
        (
            "pb",
            "(defun pb-steal () \"Write with pa's function.\" (interactive)\n  \
               (condition-case e (funcall (intern \"pa-write\") (concat pb-dir \"/stolen\") \"pb was here\")\n    \
                 (error (insert (format \"pb: %S\" e)))))\n",
        ),
    ] {
        let dir = src.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(format!("{name}.el")),
            format!(
                ";;; {name}.el --- {name} -*- lexical-binding: t -*-\n;; Version: 1\n\
                 (defvar {name}-dir {:?})\n{body}(provide '{name})\n",
                granted.display()
            ),
        )
        .unwrap();
    }
    let init = format!(
        "(use-package pa #:load-path {:?} #:demand #t #:grants ((file {:?})))\n\
         (use-package pb #:load-path {:?} #:demand #t)\n",
        src.join("pa").display(),
        granted.display(),
        src.join("pb").display(),
    );
    let mut s = session_with(tmp, &init, &[], BUDGET);
    for _ in 0..2 {
        pump_until(&mut s, "a trust question", |s| {
            prompt(s).starts_with("Trust package p")
        });
        type_text(&mut s, "yes");
        press(&mut s, "RET");
    }
    pump_until(&mut s, "both loaded", |s| {
        ["pa", "pb"].iter().all(|name| {
            s.editor
                .fetched_info(name)
                .is_some_and(|info| info.state == "loaded")
        })
    });
    s
}

/// A package with powers runs in a sandboxed runtime of its own, so a package without
/// powers, which shares the sandbox, cannot reach its functions, nor its memory, nor sign
/// as it (principals R73, broker D27): here `pb`'s command calls `pa`'s function, which
/// writes in `pa`'s granted directory; there is no such function where `pb` runs. When they
/// shared one runtime the chain refused the write (R62) and only an escape of the guard
/// reached `pa`'s grant (the fake runtimes of `lisp-host/src/connection_matrix_tests.rs`
/// stand for such an escape).
// spec: security/principals#R73, security/broker#R62, security/broker#R82
#[test]
fn a_package_cannot_use_a_siblings_grant_through_its_functions() {
    let tmp = TempDir::new("boundary-sibling-grant");
    let granted = tmp.path().join("granted");
    std::fs::create_dir_all(&granted).unwrap();
    let granted = granted.canonicalize().unwrap();
    let mut s = sibling_session(&tmp, &granted);
    // Where each runs: pa alone, pb in the shared sandbox.
    let pa = s.alone_host_ref("pa").expect("pa's own runtime");
    assert!(pa.holds_package("pa") && !pa.holds_package("pb"));
    let shared = s.sandbox_host_ref().expect("the shared sandbox");
    assert!(shared.holds_package("pb") && !shared.holds_package("pa"));
    assert_ne!(pa.child_pid(), shared.child_pid());
    // pb's command fails to reach pa's function.
    s.run_command("pb-steal", None);
    pump_until(&mut s, "pb's command ran", |s| {
        s.editor.text().contains("pb: ")
    });
    assert!(
        s.editor.text().contains("void-function"),
        "{}",
        s.editor.text()
    );
    assert!(
        !granted.join("stolen").exists(),
        "pb wrote in pa's directory:\n{}",
        messages(&s)
    );
    // pa's own command runs in its own runtime, as pa, which holds the grant and is not
    // held to the sandbox's rule for packages that share it (R73). Its write reaches the
    // granted directory through the core's broker, below the directory's handle: the
    // in-process guard's refusal is handed to the broker, not answered by itself
    // (broker R82; principals D44, which this assertion recorded as refused).
    assert!(!s.editor.grants().is_shared("pa"));
    s.run_command("pa-self", None);
    pump_until(&mut s, "pa's write", |_| granted.join("own").exists());
    assert_eq!(std::fs::read_to_string(granted.join("own")).unwrap(), "pa");
    assert!(!s.editor.text().contains("pa: "), "{}", s.editor.text());
}

/// An approved library is checked at every read, not only while it loads: a file of its
/// directory that an autoload reads later, added or changed after the approval, does not
/// run as the owner (spec/security/principals.md#R93, D62).
// spec: security/principals#R93
#[test]
fn an_approved_librarys_later_reads_are_checked_too() {
    let tmp = TempDir::new("boundary-owner-library-later");
    let dir = tmp.path().join("lib");
    std::fs::create_dir_all(&dir).unwrap();
    let lib = dir.join("greet.el");
    let dir = dir.canonicalize().unwrap();
    std::fs::write(
        &lib,
        format!(
            ";;; greet.el --- say hello -*- lexical-binding: t -*-\n;; Version: 1.2\n\
             (autoload 'greet-more {:?})\n\
             (defun greet-call () \"Call the autoloaded function.\" (interactive)\n  \
               (condition-case e (greet-more) (error (insert (format \"refused: %S\" e)))))\n\
             (provide 'greet)\n",
            dir.join("greet-extra").display()
        ),
    )
    .unwrap();
    let init = format!("(elisp-package {:?})\n", lib.display());
    let mut s = session_with(&tmp, &init, &[], BUDGET);
    pump_until(&mut s, "the approval question", |s| {
        prompt(s).starts_with("Run the Elisp library greet 1.2 as you")
    });
    type_text(&mut s, "yes");
    press(&mut s, "RET");
    pump_until(&mut s, "the library loaded", |s| {
        s.editor.command("greet-call").is_some()
    });
    // After the approval, a file appears beside it (a pull, a package with a grant there).
    std::fs::write(
        dir.join("greet-extra.el"),
        "(defun greet-more () (insert \"ran as the owner\"))\n(provide 'greet-extra)\n",
    )
    .unwrap();
    s.run_command("greet-call", None);
    pump_until(&mut s, "greet-call ran", |s| {
        let text = s.editor.text();
        text.contains("refused") || text.contains("ran as the owner")
    });
    assert!(
        !s.editor.text().contains("ran as the owner"),
        "{}\n{}",
        s.editor.text(),
        messages(&s)
    );
}
