//! Advice, major modes, local hooks and other buffers from Lisp (decisions 0060 to 0063),
//! end to end with the real Racket runtime and `fixtures/emacs-pieces.rkt`, loaded as an init
//! file that declares itself a package.

use std::time::Duration;

use edom_core::{AdviceKind, Op, TxnSource, Value};
use edom_integration::{press, press_lisp, repo_root, undo, TempDir};
use edom_lisp_host::{HostConfig, Session};

const FILE: &str = "tests/integration/fixtures/emacs-pieces.rkt";

fn config() -> HostConfig {
    let root = repo_root();
    let mut config = HostConfig::new(&root);
    config.invoke_budget = Duration::from_secs(30);
    // An init file, which may set auto-mode-alist as it loads; a package may not.
    config.init_files.push(root.join(FILE));
    config
}

fn session() -> Session {
    let mut s = Session::with_lisp(&config(), edom_dist::editor()).expect(
        "the Lisp runtime starts (run inside `nix develop`, after `just build-lisp` and \
         `just fetch-elisp`)",
    );
    s.pump();
    s
}

fn insert(s: &mut Session, text: &str) {
    let buffer = s.editor.current_buffer();
    insert_in(s, buffer, text);
}

fn insert_in(s: &mut Session, buffer: u64, text: &str) {
    let op = Op::Insert {
        pos: 0,
        text: text.to_owned(),
    };
    s.editor
        .apply_batch(buffer, &[op], TxnSource::Native, None, None)
        .unwrap();
}

/// Send the events queued outside a command and serve what the runtime does with them,
/// until `done` says so (or 10 seconds pass).
fn settle(s: &mut Session, done: impl Fn(&Session) -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !done(s) && std::time::Instant::now() < deadline {
        s.send_events();
        s.pump();
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Run `name` as M-x does, and wait for it if it is the Lisp's.
fn run(s: &mut Session, name: &str) {
    s.run_command(name, None);
    s.pump();
}

// spec: input/settings-hooks-modes#R51, input/settings-hooks-modes#R52
#[test]
fn advice_runs_around_a_native_command_until_disabled_removed_or_reloaded() {
    let mut s = session();
    insert(&mut s, "abcdef");
    s.editor.set_point(s.editor.current_buffer(), 0).unwrap();
    press(&mut s, "C-f");
    assert_eq!(s.editor.point(), 2, ":around ran forward-char twice");

    let help = s.editor.describe_command_page("forward-char").unwrap();
    assert!(help.text().contains("Advice:"), "{}", help.text());
    assert!(
        help.text().contains(&format!(":around twice ({FILE})")),
        "{}",
        help.text()
    );

    // Not while its package is disabled.
    s.editor.package_disable("toy-pieces").unwrap();
    press(&mut s, "C-f");
    assert_eq!(s.editor.point(), 3);
    let help = s.editor.describe_command_page("forward-char").unwrap();
    assert!(
        help.text().contains("its package disabled"),
        "{}",
        help.text()
    );
    s.editor.package_enable("toy-pieces").unwrap();
    press(&mut s, "C-f");
    assert_eq!(s.editor.point(), 5);

    // reload-init drops it with the runtime, and the file adds it again.
    let again = config();
    s.set_reconfigure(Box::new(move |_| Ok(again.clone())));
    s.reload_init().unwrap();
    assert_eq!(s.editor.advice_of("forward-char").len(), 1);
    s.editor.set_point(s.editor.current_buffer(), 0).unwrap();
    press(&mut s, "C-f");
    assert_eq!(s.editor.point(), 2);

    // advice-remove.
    press_lisp(&mut s, "C-c a");
    assert!(s.editor.advice_of("forward-char").is_empty());
    press(&mut s, "C-f");
    assert_eq!(s.editor.point(), 3);
}

// spec: input/settings-hooks-modes#R54
#[test]
fn before_and_after_advice_on_a_lisp_command_are_one_undo_step_with_it() {
    let mut s = session();
    press_lisp(&mut s, "C-c 1");
    assert_eq!(s.editor.text(), "<hello>");
    undo(&mut s, 1);
    assert_eq!(
        s.editor.text(),
        "",
        "the command and its advice are one undo step"
    );
}

// spec: input/settings-hooks-modes#R54
#[test]
fn an_override_cannot_do_more_than_the_command_it_replaces() {
    let mut s = session();
    insert(&mut s, "ab");
    let outcome = press(&mut s, "C-b");
    assert_eq!(
        s.editor.text(),
        "ab",
        "backward-char is local: it may not edit"
    );
    let said = s.editor.message().unwrap_or_default().to_owned();
    assert!(said.contains("may not edit"), "{said} ({outcome:?})");
}

// spec: input/settings-hooks-modes#R53
#[test]
fn a_lisp_function_is_advised_where_it_is_called() {
    let mut s = session();
    press_lisp(&mut s, "C-c g");
    assert_eq!(s.editor.text(), "hi!");
    let advice = s.editor.advice_of("toy-greeting");
    assert_eq!(advice.len(), 1);
    assert_eq!(advice[0].kind, AdviceKind::Function);
}

// spec: input/settings-hooks-modes#R42, input/settings-hooks-modes#R43
#[test]
fn a_derived_mode_chains_to_its_parents_and_files_get_it_from_auto_mode_alist() {
    let mut s = session();
    let dir = TempDir::new("emacs-pieces");
    let file = dir.path().join("box.toy");
    std::fs::write(&file, "").unwrap();
    let buffer = s.editor.open_file(&file).unwrap();
    assert_eq!(s.editor.major_mode(buffer), Some("toy-mode"));
    assert_eq!(
        s.editor.major_mode_chain(buffer),
        vec!["toy-mode", "text-mode", "fundamental-mode"]
    );
    assert!(s.editor.derived_mode_p(buffer, "text-mode"));
    assert_eq!(s.editor.buffer_mode_name(buffer), "Toy");
    // The mode's body ran in the buffer, as a command (decision 0078): it set the
    // buffer's own fill-column.
    settle(&mut s, |s| !s.editor.text().is_empty());
    assert_eq!(s.editor.text(), "[toy]");
    assert_eq!(
        s.editor.setting_in("fill-column", buffer),
        Some(Value::Int(33))
    );
    assert_eq!(s.editor.setting_value("fill-column"), Some(Value::Int(70)));
    // Its layer is on here: C-c y runs toy-hello (and its advice).
    press_lisp(&mut s, "C-c y");
    assert_eq!(s.editor.text(), "[toy]<hello>");

    // The child mode: its parent's layer and body come with it.
    run(&mut s, "toy-child-mode");
    // Its parent's body runs again, as part of the command.
    settle(&mut s, |s| s.editor.text().matches("[toy]").count() == 2);
    assert_eq!(s.editor.text(), "[toy]<hello>[toy]");
    assert_eq!(
        s.editor.major_mode_chain(buffer),
        vec![
            "toy-child-mode",
            "toy-mode",
            "text-mode",
            "fundamental-mode"
        ]
    );
    assert_eq!(s.editor.buffer_mode_name(buffer), "Toy-Child");
    s.editor.set_point(buffer, 0).unwrap();
    press_lisp(&mut s, "C-c 2");
    assert!(
        s.editor.text().starts_with("toy-child-mode text-mode"),
        "{}",
        s.editor.text()
    );
    let help = s.editor.describe_mode_page(buffer);
    assert!(
        help.text().contains(
            "Major mode toy-child-mode, derived from toy-mode, text-mode and fundamental-mode."
        ),
        "{}",
        help.text()
    );

    // auto-mode-alist is a setting the init set: its place is recorded.
    assert_eq!(
        s.editor.setting_value("auto-mode-alist"),
        Some(Value::List(vec![Value::List(vec![
            Value::Str("\\.toy\\'".into()),
            Value::Str("toy-mode".into())
        ])]))
    );
    // A built-in language's mode is a parent the Lisp can name.
    let rust = dir.path().join("main.rs");
    std::fs::write(&rust, "fn main() {}\n").unwrap();
    let rust = s.editor.open_file(&rust).unwrap();
    assert_eq!(
        s.editor.major_mode_chain(rust),
        vec!["rust-mode", "prog-mode", "fundamental-mode"]
    );
}

// spec: input/settings-hooks-modes#R21
#[test]
fn a_local_hook_runs_for_its_buffer_only_and_goes_with_it() {
    let mut s = session();
    let watched = s.editor.create_buffer("watched");
    let other = s.editor.create_buffer("other");
    s.editor.switch_to_buffer(watched).unwrap();
    press_lisp(&mut s, "C-c w");
    let functions = s.editor.hook_functions("kill-buffer-hook");
    assert!(
        functions
            .iter()
            .any(|f| f.starts_with(&format!("note-kill [local to buffer {watched}]"))),
        "{functions:?}"
    );
    s.editor.remove_buffer(other).unwrap();
    s.pump();
    s.editor.remove_buffer(watched).unwrap();
    s.pump();
    assert!(
        !s.editor
            .hook_functions("kill-buffer-hook")
            .iter()
            .any(|f| f.contains("local to buffer")),
        "the local hook went with its buffer"
    );
    let scratch = s.editor.create_buffer("count");
    s.editor.switch_to_buffer(scratch).unwrap();
    press_lisp(&mut s, "C-c 3");
    assert_eq!(
        s.editor.text(),
        "1",
        "only the watched buffer's kill was noted"
    );
}

#[test]
fn with_current_buffer_edits_another_buffer_and_save_excursion_keeps_its_point() {
    let mut s = session();
    let here = s.editor.current_buffer();
    let log = s.editor.create_buffer("*toy-log*");
    insert_in(&mut s, log, "old\n");
    s.editor.set_point(log, 2).unwrap();
    s.editor.switch_to_buffer(here).unwrap();
    press_lisp(&mut s, "C-c 4");
    assert_eq!(s.editor.text(), "stamped");
    assert_eq!(s.editor.buffer(log).unwrap().text(), "stamp\nold\n");
    assert_eq!(
        s.editor.buffer(log).unwrap().point(),
        8,
        "point stayed on its character, after the text inserted before it"
    );
    assert_eq!(s.editor.current_buffer(), here, "the log was never shown");
}
