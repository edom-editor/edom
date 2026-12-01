//! Hooks and minor modes as Emacs's (decisions 0121 to 0126), end to end with the real
//! Racket runtime and `fixtures/hooks-modes.rkt`, loaded as an init file: a hook's functions
//! run with its buffer current and may edit and run commands (a command named in a hook
//! runs as one), post-command-hook does not hear what they run, a minor mode's body runs in
//! the command that toggles it, its hooks and `:after-hook` follow, its keymap has a layer
//! for each evil state above evil's keys, Emacs's names of keymaps bind, and a refused
//! registration is said in *Messages* with its file and line.

use std::time::{Duration, Instant};

use edom_core::{KeySeq, Value};
use edom_integration::{press, press_lisp, repo_root, type_text, undo, TempDir};
use edom_lisp_host::{HostConfig, Session};

const FILE: &str = "tests/integration/fixtures/hooks-modes.rkt";

fn session() -> Session {
    let root = repo_root();
    let mut config = HostConfig::new(&root);
    config.invoke_budget = Duration::from_secs(30);
    config
        .init_files
        .push(root.join(edom_lisp_host::DEFAULT_INIT));
    config.init_files.push(root.join(FILE));
    let mut s = Session::with_lisp(&config, edom_dist::editor()).expect(
        "the Lisp runtime starts (run inside `nix develop`, after `just build-lisp` and \
         `just fetch-elisp`)",
    );
    s.pump();
    s
}

/// Send the events queued outside a command and serve what the runtime does with them,
/// until `done` holds; panic after 20 seconds.
fn settle(s: &mut Session, what: &str, done: impl Fn(&Session) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done(s) {
        assert!(
            Instant::now() < deadline,
            "never: {what}\n{}",
            s.editor.message_log()
        );
        s.send_events();
        s.pump();
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Serve the runtime for a while, so that what would happen has happened.
fn idle(s: &mut Session) {
    let until = Instant::now() + Duration::from_millis(300);
    while Instant::now() < until {
        s.send_events();
        s.pump();
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn text_of(s: &Session, buffer: u64) -> String {
    s.editor.buffer(buffer).unwrap().text()
}

fn bound(s: &Session, key: &str) -> Option<String> {
    let key: KeySeq = key.parse().unwrap();
    s.editor.describe_key(&key).map(|d| d.command)
}

// spec: input/commands#R14, input/commands#R61, input/settings-hooks-modes#R23, lisp/runtime#R41
#[test]
fn a_hooks_functions_have_its_buffer_current_edit_it_and_run_commands() {
    let mut s = session();
    let dir = TempDir::new("hooks-modes");
    let file = dir.path().join("plan.txt");
    std::fs::write(&file, "one\n").unwrap();
    let scratch = s.editor.current_buffer();
    let buffer = s.editor.open_file(&file).unwrap();
    assert_eq!(s.editor.major_mode(buffer), Some("text-mode"));
    // find-file-hook's function read the buffer's name and edited it.
    settle(&mut s, "find-file-hook's function", |s| {
        text_of(s, buffer).starts_with('[')
    });
    assert_eq!(text_of(&s, buffer), "[plan.txt]\none\n");
    // text-mode-hook ran display-line-numbers-mode, a command named in it, in that buffer:
    // turned on, as a mode is from a hook.
    settle(
        &mut s,
        "display-line-numbers-mode from text-mode-hook",
        |s| s.editor.mode_on("display-line-numbers-mode", buffer) == Some(true),
    );
    assert_eq!(
        s.editor.mode_on("display-line-numbers-mode", scratch),
        Some(false),
        "only in the hook's buffer"
    );
    // The hook's edit is one undo step of its own.
    s.editor.switch_to_buffer(buffer).unwrap();
    undo(&mut s, 1);
    assert_eq!(text_of(&s, buffer), "one\n");
    // describe-variable names the command among the hook's functions.
    assert!(s
        .editor
        .hook_functions("text-mode-hook")
        .iter()
        .any(|f| f.starts_with("display-line-numbers-mode")));
}

// spec: input/commands#R40, input/commands#R41, input/settings-hooks-modes#R25, lisp/runtime#R25
#[test]
fn post_command_hook_runs_once_a_command_and_not_for_what_its_functions_run() {
    let mut s = session();
    idle(&mut s);
    // One native command: the hook's function runs once, and the command it runs
    // (`ignore`) does not run the hook again.
    type_text(&mut s, "a");
    idle(&mut s);
    press_lisp(&mut s, "C-c s");
    let first: String = s.editor.text().chars().skip(1).collect();
    // The Lisp command a key ran is one command more, counted when it has ended.
    idle(&mut s);
    press_lisp(&mut s, "C-c s");
    let both: String = s.editor.text().chars().skip(1).collect();
    let n: u32 = first.parse().unwrap_or_else(|_| panic!("{first:?}"));
    assert!(n < 10, "the hook did not loop: {n}");
    assert_eq!(
        both,
        format!("{n}{}", n + 1),
        "C-c s itself was one command"
    );
}

// spec: input/settings-hooks-modes#R35
#[test]
fn a_minor_modes_body_runs_in_its_command_then_its_hooks_and_after_hook() {
    let mut s = session();
    let b = s.editor.current_buffer();
    s.run_command("tidy-mode", None);
    settle(&mut s, "the body", |s| s.editor.text() == "~");
    assert_eq!(s.editor.mode_on("tidy-mode", b), Some(true));
    // It set the buffer's own value.
    assert_eq!(s.editor.setting_in("fill-column", b), Some(Value::Int(40)));
    // It edited in the mode command's undo step.
    s.run_command("tidy-mode", None);
    settle(&mut s, "off", |s| {
        s.editor.mode_on("tidy-mode", b) == Some(false)
    });
    idle(&mut s);
    s.editor.set_point(b, 1).unwrap();
    press_lisp(&mut s, "C-c e");
    assert_eq!(
        s.editor.text(),
        "~(body on on-hook after body off off-hook after)"
    );
    assert_ne!(
        s.editor.setting_in("fill-column", b),
        Some(Value::Int(40)),
        "setq-local to '() gave the global value back"
    );
    // The lighter, and the command is reversible since the body may edit.
    let spec = s.editor.command("tidy-mode").unwrap();
    assert_eq!(spec.effect, edom_core::Effect::Reversible);
}

// spec: input/keymaps#R18
#[test]
fn a_minor_modes_keymap_has_layers_for_evils_states_above_evils_keys() {
    let mut s = session();
    let b = s.editor.current_buffer();
    s.editor.set_evil(true);
    assert_ne!(bound(&s, "g j").as_deref(), Some("tidy-mark"));
    s.run_command("tidy-mode", None);
    settle(&mut s, "on", |s| {
        s.editor.mode_on("tidy-mode", b) == Some(true)
    });
    assert_eq!(bound(&s, "g j").as_deref(), Some("tidy-mark"));
    assert_eq!(bound(&s, "g k").as_deref(), Some("tidy-mark"));
    s.editor.set_evil(false);
    assert_eq!(bound(&s, "C-c m").as_deref(), Some("tidy-mark"));
    assert_ne!(bound(&s, "g j").as_deref(), Some("tidy-mark"));
    // A global mode on from the start, its keymap filled from a list of bindings.
    assert_eq!(s.editor.mode_on("tidy-global-mode", b), Some(true));
    assert_eq!(bound(&s, "C-c g").as_deref(), Some("tidy-mark"));
    press(&mut s, "C-g");
}
