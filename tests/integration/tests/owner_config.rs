//! The owner's configuration in `~/.edom` (decision 0035), with the real Lisp runtime:
//! the init file and the files it requires are loaded, an error there is said with its
//! file and line and leaves edom's own keys, `reload-init` leaves no stale keys, and files
//! that were not checked are not loaded. Each test makes its own home directory; the real
//! `~/.edom` is never read.
//!
//! With `EDOM_OWNER_CONFIG` naming a configuration directory (one with an `init.rkt`),
//! `a_real_configuration_keeps_every_key_of_keys_md` copies it to a temporary home and
//! checks that it binds every key `docs/notes/owner-keys.md` lists and the example keys
//! (`edom_example_config`, decision 0127); without it that test is skipped.

#[path = "../../../core/tests/common/keys_md.rs"]
mod keys_md;

use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};

use std::time::{Duration, Instant};

use edom_core::evil::EVIL_LEADER_LAYER;
use edom_core::{current_uid, find_owner_init, KeySeq};
use edom_integration::{press, press_lisp, repo_root, type_text};
use edom_lisp_host::{HostConfig, Session};

/// A fresh directory standing for the home directory, removed when dropped.
struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Home {
        let dir = std::env::temp_dir().join(format!(
            "edom-owner-config-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        set_mode(&dir, 0o755);
        Home(dir)
    }

    /// Write `text` to `.edom/rel`, directories 0755, the file 0644.
    fn edom(&self, rel: &str, text: &str) {
        let path = self.0.join(".edom").join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        set_mode(path.parent().unwrap(), 0o755);
        set_mode(&self.0.join(".edom"), 0o755);
        std::fs::write(&path, text).unwrap();
        set_mode(&path, 0o644);
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn set_mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// How the shell starts the runtime: edom's own Lisp, then the owner's init if found.
fn config(home: &Path) -> HostConfig {
    let mut config = HostConfig::new(repo_root());
    config.invoke_budget = Duration::from_secs(30);
    match find_owner_init(home, current_uid()).expect("the configuration passes its checks") {
        Some(owner) => config.with_owner_init(&owner),
        None => config,
    }
}

fn session(home: &Path) -> Session {
    let mut session = Session::with_lisp(&config(home), edom_dist::editor()).expect(
        "the Lisp runtime starts (run inside `nix develop`, after `just build-lisp` and \
         `just fetch-elisp`)",
    );
    session.editor.set_evil(true);
    // reload-init finds the files again, as the shell's does.
    let home = home.to_owned();
    session.set_reconfigure(Box::new(move |_| Ok(config(&home))));
    session
}

fn command_at(session: &Session, layer: &str, key: &str) -> Option<String> {
    session
        .editor
        .layer_bindings(layer)
        .unwrap()
        .into_iter()
        .find(|(seq, _)| seq.to_string() == key)
        .map(|(_, command)| command)
}

fn bound(session: &Session, key: &str) -> Option<String> {
    let seq: KeySeq = key.parse().unwrap();
    session.editor.describe_key(&seq).map(|d| d.command)
}

const INIT: &str = r#"#lang control
(require "keys.rkt")
(define-command say-hello #:effect reversible "Insert hello." (insert "hello"))
(leader "z h" say-hello "Say hello")
(leader-group "z" "Mine")
(setopt search-engine "https://search.example/?q=%s")
(setopt candidate-rows 20)
(setopt popup-rows "30%")
"#;

const KEYS: &str = r#"#lang control
(leader "x" undo "Undo instead")
(define-keys global-map "s-h" workspace-left)
(evil-define-key 'insert vterm-mode-map "s-h" workspace-left)
"#;

#[test]
fn the_init_and_the_files_it_requires_are_loaded_and_set_things_up() {
    let home = Home::new("load");
    home.edom("init.rkt", INIT);
    home.edom("keys.rkt", KEYS);
    let started = Instant::now();
    let mut s = session(&home.0);
    eprintln!("runtime with the init: {:?}", started.elapsed());
    // keys.rkt's keys and init.rkt's, in the layers named.
    assert_eq!(bound(&s, "SPC x").as_deref(), Some("undo"));
    assert_eq!(
        command_at(&s, "terminal/insert", "s-h").as_deref(),
        Some("workspace-left")
    );
    assert_eq!(bound(&s, "SPC z h").as_deref(), Some("say-hello"));
    // which-key's labels, for the group and for the key.
    assert_eq!(
        s.editor
            .prefix_label(EVIL_LEADER_LAYER, &"SPC z".parse().unwrap()),
        Some("Mine")
    );
    press(&mut s, "SPC z");
    let which = s.editor.which_key().expect("a sequence is in progress");
    let entry = which.entries.iter().find(|e| e.key_text == "h").unwrap();
    assert_eq!(entry.description(), "Say hello");
    press(&mut s, "ESC");
    // A setting run while the init loaded.
    assert_eq!(s.editor.search_engine(), "https://search.example/?q=%s");
    // The lists' rows reach the core (decision 0047).
    assert_eq!(s.editor.candidate_rows(), edom_core::RowLimit::Rows(20));
    assert_eq!(s.editor.popup_rows(), edom_core::RowLimit::Percent(30));
    // The command defined there runs.
    press(&mut s, "i ESC");
    press_lisp(&mut s, "SPC z h");
    assert_eq!(s.editor.text(), "hello");
    // edom's own Lisp is still there.
    assert!(s.editor.command("zap-element").is_some());
}

// spec: lisp/runtime#R17
#[test]
fn an_error_in_the_init_is_said_with_its_file_and_line_and_edom_keeps_its_keys() {
    let home = Home::new("error");
    home.edom(
        "init.rkt",
        "#lang control\n(require \"keys.rkt\")\n(leader \"z z\" undo)\n",
    );
    home.edom(
        "keys.rkt",
        "#lang control\n(leader \"x\" undo)\n\n(car '())\n(leader \"q q\" undo)\n",
    );
    let s = session(&home.0);
    let log = s.editor.message_log();
    assert!(
        log.contains("init failed: keys.rkt:4:"),
        "*Messages* says where: {log}"
    );
    // What came before the error is bound; after it, and the rest of the init, is not.
    assert_eq!(bound(&s, "SPC x").as_deref(), Some("undo"));
    assert_eq!(
        bound(&s, "SPC q q").as_deref(),
        Some("save-buffers-kill-terminal")
    );
    assert_eq!(bound(&s, "SPC z z"), None);
    // edom's own keys and Lisp are intact.
    assert_eq!(bound(&s, "SPC SPC").as_deref(), Some("project-find-file"));
    assert!(s.editor.command("zap-element").is_some());
}

// spec: lisp/runtime#R17
#[test]
fn a_syntax_error_is_said_with_its_line_too() {
    let home = Home::new("syntax");
    home.edom(
        "init.rkt",
        "#lang control\n(leader \"x\" undo)\n(leader \"y\"\n",
    );
    let s = session(&home.0);
    let log = s.editor.message_log();
    assert!(log.contains("init failed: init.rkt:3"), "{log}");
    assert_eq!(bound(&s, "SPC x").as_deref(), Some("scratch-buffer"));
}

/// An init file of before `setopt` (decision 0054): the old setter is unbound (decision
/// 0137), said with its line.
#[test]
fn an_old_setter_is_an_error_with_its_line() {
    let home = Home::new("old-setter");
    home.edom(
        "init.rkt",
        "#lang control\n(leader \"x\" undo)\n(set-direnv #t)\n",
    );
    let s = session(&home.0);
    let log = s.editor.message_log();
    assert!(log.contains("init failed: init.rkt:3"), "{log}");
    assert!(log.contains("set-direnv: unbound identifier"), "{log}");
}

// spec: input/keymaps#R25, lisp/runtime#R52
// spec: lisp/runtime#R81
#[test]
fn reload_init_leaves_no_stale_keys_and_puts_edoms_back() {
    let home = Home::new("reload");
    home.edom("init.rkt", INIT);
    home.edom("keys.rkt", KEYS);
    let mut s = session(&home.0);
    assert_eq!(bound(&s, "SPC x").as_deref(), Some("undo"));
    assert_eq!(bound(&s, "SPC z h").as_deref(), Some("say-hello"));

    // The files are edited: SPC x is no longer rebound, SPC z h is gone, a key is new.
    home.edom(
        "init.rkt",
        "#lang control\n(require \"keys.rkt\")\n(leader \"z n\" undo \"New\")\n",
    );
    home.edom("keys.rkt", "#lang control\n");
    let started = Instant::now();
    s.run_command("reload-init", None);
    let took = started.elapsed();
    eprintln!("reload-init: {took:?}");
    assert!(s.lisp_alive(), "{:?}", s.editor.message());
    assert_eq!(
        bound(&s, "SPC x").as_deref(),
        Some("scratch-buffer"),
        "edom's default is back"
    );
    assert_eq!(bound(&s, "SPC z h"), None, "the old key is gone");
    assert!(s.editor.command("say-hello").is_none(), "and its command");
    assert_eq!(command_at(&s, "terminal/insert", "s-h"), None);
    assert_eq!(bound(&s, "SPC z n").as_deref(), Some("undo"));
    assert_eq!(
        s.editor
            .prefix_label(EVIL_LEADER_LAYER, &"SPC z".parse().unwrap()),
        None,
        "the old label is gone"
    );
    // edom's own Lisp came back with the new runtime.
    assert!(s.editor.command("zap-element").is_some());
}

/// `restart_lisp` forgets what the old runtime defined and bound, as `reload-init` does
/// (decision E11): a command only the old runtime defined is gone, not left to fail.
// spec: lisp/runtime#R51, lisp/runtime#R67
// spec: lisp/runtime#R80
#[test]
fn restart_lisp_forgets_what_only_the_old_runtime_defined() {
    let home = Home::new("restart");
    home.edom("init.rkt", INIT);
    home.edom("keys.rkt", KEYS);
    let mut s = session(&home.0);
    assert!(s.editor.command("say-hello").is_some());
    assert_eq!(bound(&s, "SPC z h").as_deref(), Some("say-hello"));

    home.edom("init.rkt", "#lang control\n(require \"keys.rkt\")\n");
    home.edom("keys.rkt", "#lang control\n");
    s.restart_lisp(&config(&home.0)).unwrap();
    assert!(s.lisp_alive(), "{:?}", s.editor.message());
    assert!(
        s.editor.command("say-hello").is_none(),
        "the old command is gone"
    );
    assert_eq!(bound(&s, "SPC z h"), None, "and its key");
    assert_eq!(bound(&s, "SPC x").as_deref(), Some("scratch-buffer"));
    // edom's own Lisp came back with the new runtime.
    assert!(s.editor.command("zap-element").is_some());
}

// spec: lisp/control-language#R82
#[test]
fn files_not_checked_or_outside_the_directory_are_not_loaded() {
    // A file of the directory that changed after the host checked it.
    let home = Home::new("changed");
    home.edom("init.rkt", "#lang control\n(require \"keys.rkt\")\n");
    home.edom("keys.rkt", "#lang control\n(leader \"x\" undo)\n");
    let config = config(&home.0);
    home.edom("keys.rkt", "#lang control\n(leader \"x\" kill-emacs)\n");
    let mut s = Session::with_lisp(&config, edom_dist::editor()).unwrap();
    s.editor.set_evil(true);
    assert!(
        s.editor
            .message_log()
            .contains("changed after it was checked"),
        "{}",
        s.editor.message_log()
    );
    assert_eq!(bound(&s, "SPC x").as_deref(), Some("scratch-buffer"));

    // A file outside the directory, required by path from a racket/base module.
    let home = Home::new("outside");
    std::fs::write(home.0.join("evil.rkt"), "#lang racket/base\n").unwrap();
    home.edom(
        "init.rkt",
        "#lang racket/base\n(require (file \"../evil.rkt\"))\n",
    );
    let s = Session::with_lisp(&config_for(&home.0), edom_dist::editor()).unwrap();
    assert!(
        s.editor.message_log().contains("may require files of"),
        "{}",
        s.editor.message_log()
    );

    // The control language takes only sibling files.
    let home = Home::new("dotdot");
    home.edom("init.rkt", "#lang control\n(require \"../x.rkt\")\n");
    let s = Session::with_lisp(&config_for(&home.0), edom_dist::editor()).unwrap();
    assert!(
        s.editor
            .message_log()
            .contains("require takes sibling .rkt files"),
        "{}",
        s.editor.message_log()
    );
}

fn config_for(home: &Path) -> HostConfig {
    config(home)
}

/// Run `eval-buffer` as `M-x` does and wait for the Lisp it hands on.
fn eval_buffer(s: &mut Session) {
    use edom_lisp_host::{InvokeOutcome, SessionOutcome};
    match s.run_command("eval-buffer", None) {
        SessionOutcome::Lisp {
            outcome: InvokeOutcome::Done,
            ..
        } => {}
        SessionOutcome::Lisp {
            outcome: InvokeOutcome::Background(id),
            ..
        } => {
            let deadline = Instant::now() + Duration::from_secs(30);
            while !s.pump().iter().any(|(done, r)| *done == id && r.is_ok()) {
                assert!(Instant::now() < deadline, "{:?}", s.editor.message());
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        other => panic!("eval-buffer: {other:?} {:?}", s.editor.message()),
    }
}

/// A file of the configuration directory is changed and evaluated: its keys and commands take
/// effect without a reload, as the init file's (decision 0040).
#[test]
fn a_file_of_the_directory_evaluated_takes_effect_as_the_init_file() {
    let home = Home::new("eval");
    home.edom("init.rkt", INIT);
    home.edom("keys.rkt", KEYS);
    let mut s = session(&home.0);
    assert_eq!(bound(&s, "SPC x").as_deref(), Some("undo"));

    s.editor.open_file(home.0.join(".edom/keys.rkt")).unwrap();
    press(&mut s, "G o");
    type_text(&mut s, "(leader \"x\" redo \"Redo instead\")");
    press(&mut s, "ESC");
    eval_buffer(&mut s);
    assert_eq!(
        s.editor.message(),
        Some("Evaluated 4 forms of keys.rkt"),
        "{}",
        s.editor.message_log()
    );
    assert_eq!(bound(&s, "SPC x").as_deref(), Some("redo"));

    // init.rkt: its require imports keys.rkt as it was loaded, without running it again,
    // and its command is defined again as the init file's.
    let loaded_as = s.editor.command_package("say-hello").map(str::to_owned);
    assert!(loaded_as
        .as_deref()
        .is_some_and(|p| p.ends_with("init.rkt")));
    s.editor.open_file(home.0.join(".edom/init.rkt")).unwrap();
    eval_buffer(&mut s);
    assert_eq!(bound(&s, "SPC x").as_deref(), Some("redo"));
    assert_eq!(
        s.editor.command_package("say-hello").map(str::to_owned),
        loaded_as
    );
}

#[test]
fn without_an_init_edom_has_its_minimal_defaults() {
    let home = Home::new("empty");
    let s = session(&home.0);
    for (key, command) in [
        ("SPC SPC", "project-find-file"),
        ("SPC .", "find-file"),
        ("SPC ,", "switch-to-buffer"),
        ("SPC b b", "switch-to-buffer"),
        ("SPC w v", "evil-window-vsplit"),
        ("SPC q q", "save-buffers-kill-terminal"),
        ("s-q", "save-buffers-kill-terminal"),
    ] {
        assert_eq!(bound(&s, key).as_deref(), Some(command), "{key}");
    }
    for key in ["SPC r f", "SPC t t", "SPC c n r", "s-h", "M-h", "<f5>"] {
        assert_eq!(bound(&s, key), None, "{key} is an init file's");
    }
}

/// Copy `from` to `to` with the modes the checks want: 0755 directories, 0644 files.
fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    set_mode(to, 0o755);
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') || name == "compiled" {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            copy_tree(&path, &to.join(&name));
        } else {
            std::fs::copy(&path, to.join(&name)).unwrap();
            set_mode(&to.join(&name), 0o644);
        }
    }
}

/// [`config`] with the compiled forms kept in `cache` (decision 0052), checked as the shell
/// checks it.
fn cached_config(home: &Path, cache: &Path) -> HostConfig {
    let cache = edom_core::prepare_init_cache(cache, current_uid()).unwrap();
    config(home).with_owner_cache(Some(cache))
}

/// The compiled files in `cache`, by name, with when each was written.
fn cached(cache: &Path) -> Vec<(String, std::time::SystemTime)> {
    let mut out: Vec<_> = std::fs::read_dir(cache)
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            (name, e.metadata().unwrap().modified().unwrap())
        })
        .collect();
    out.sort();
    out
}

const MACRO_INIT: &str = r#"#lang racket/base
(require runtime/api "greeting.rkt")
(show-message (greeting))
"#;

fn greeting(text: &str) -> String {
    format!("#lang racket/base\n(provide greeting)\n(define-syntax-rule (greeting) \"{text}\")\n")
}

/// The owner's files are compiled once and kept by their digests; a file that changed
/// after it was checked is refused, cache or not; checked again, it and the files that
/// expand its macros are compiled again, and what no file has as its key any more goes.
// spec: lisp/runtime#R92
#[test]
fn the_compiled_init_is_kept_by_digest_and_a_changed_file_never_runs_from_it() {
    let home = Home::new("cache");
    let cache = home.0.join("cache");
    home.edom("init.rkt", MACRO_INIT);
    home.edom("greeting.rkt", &greeting("hello one"));

    let s = Session::with_lisp(&cached_config(&home.0, &cache), edom_dist::editor()).unwrap();
    assert!(
        s.editor.message_log().contains("hello one"),
        "{}",
        s.editor.message_log()
    );
    let first = cached(&cache);
    assert_eq!(first.len(), 2, "{first:?}");
    assert!(
        first.iter().all(|(name, _)| name.ends_with(".zo")),
        "{first:?}"
    );
    let mode = std::fs::metadata(&cache).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    drop(s);

    // Again: from the cache, which is left as it was.
    let s = Session::with_lisp(&cached_config(&home.0, &cache), edom_dist::editor()).unwrap();
    assert!(
        s.editor.message_log().contains("hello one"),
        "{}",
        s.editor.message_log()
    );
    assert_eq!(cached(&cache), first);
    drop(s);

    // Changed after the check: refused, though the cache has what it compiled to before.
    let checked = cached_config(&home.0, &cache);
    home.edom("greeting.rkt", &greeting("hello two"));
    let s = Session::with_lisp(&checked, edom_dist::editor()).unwrap();
    let log = s.editor.message_log();
    assert!(log.contains("changed after it was checked"), "{log}");
    assert!(
        !log.contains("hello one") && !log.contains("hello two"),
        "{log}"
    );
    drop(s);

    // Checked again: the new macro is expanded into the init too.
    let s = Session::with_lisp(&cached_config(&home.0, &cache), edom_dist::editor()).unwrap();
    let log = s.editor.message_log();
    assert!(
        log.contains("hello two") && !log.contains("hello one"),
        "{log}"
    );
    let second = cached(&cache);
    assert_eq!(second.len(), 2, "{second:?}");
    assert!(
        second
            .iter()
            .all(|entry| !first.iter().any(|(n, _)| *n == entry.0)),
        "{first:?} {second:?}"
    );
}

/// A cache directory others could change is not used: nothing is kept there and the
/// files are compiled as before.
// spec: lisp/runtime#R92
#[test]
fn a_cache_directory_others_can_change_is_not_used() {
    let home = Home::new("open-cache");
    let cache = home.0.join("cache");
    std::fs::create_dir(&cache).unwrap();
    set_mode(&cache, 0o777);
    let refused = edom_core::prepare_init_cache(&cache, current_uid()).unwrap_err();
    assert!(
        refused.contains("can be changed by other users"),
        "{refused}"
    );
}

/// An interactive change survives `reload-init` when the init file no longer sets it.
// spec: input/settings-hooks-modes#R10, lisp/runtime#R52
#[test]
fn reload_init_keeps_a_setting_the_owner_changed_by_command() {
    use edom_core::Value;
    let home = Home::new("setopt-kept");
    home.edom("init.rkt", "#lang control\n(setopt line-spacing 2)\n");
    let mut s = session(&home.0);
    assert_eq!(s.editor.setting_value("line-spacing"), Some(Value::Int(2)));
    s.editor
        .run_command_with_args("set-line-spacing", None, vec![Value::Int(4)]);
    home.edom("init.rkt", "#lang control\n");
    s.run_command("reload-init", None);
    assert!(s.lisp_alive(), "{:?}", s.editor.message());
    assert_eq!(s.editor.setting_value("line-spacing"), Some(Value::Int(4)));
}

/// Block and linewise inserts with the Lisp runtime in the loop, as the app runs them: the
/// owner's configuration when `EDOM_OWNER_CONFIG` names one, else edom's own Lisp, a file
/// of each kind he edits, keys one at a time with the runtime pumped between them.
/// What is typed reaches every line, deletions before the column included (EV-0039).
// spec: input/evil#R157
#[test]
fn block_and_linewise_inserts_reach_every_line_with_the_runtime() {
    let home = Home::new("block-insert");
    if let Some(source) = std::env::var_os("EDOM_OWNER_CONFIG").map(PathBuf::from) {
        copy_tree(&source, &home.0.join("config/edom"));
        set_mode(&home.0.join("config"), 0o755);
        symlink(home.0.join("config/edom"), home.0.join(".edom")).unwrap();
    }
    let mut s = session(&home.0);
    let dir = home.0.join("files");
    std::fs::create_dir_all(&dir).unwrap();
    let cases: &[(&str, &str, &str)] = &[
        (
            "C-v j j I x y ESC",
            "abcd\nabcd\nabcd\n",
            "xyabcd\nxyabcd\nxyabcd\n",
        ),
        (
            "l C-v j j A x ESC",
            "abcd\nabcd\nabcd\n",
            "abxcd\nabxcd\nabxcd\n",
        ),
        ("C-v j j $ A ; ESC", "a\nbc\nd\n", "a;\nbc;\nd;\n"),
        ("V j j I - ESC", "  a\n  b\n  c\n", "  -a\n  -b\n  -c\n"),
        ("V j j A . ESC", "a\nb\nc\n", "a.\nb.\nc.\n"),
        (
            "4 l C-v j j I DEL DEL ESC",
            "    a\n    b\n    c\n",
            "  a\n  b\n  c\n",
        ),
        (
            "V j j I DEL DEL ESC",
            "    a\n    b\n    c\n",
            "  a\n  b\n  c\n",
        ),
    ];
    let mut failed = Vec::new();
    for ext in ["txt", "md", "rs", "typ", "el", "rkt"] {
        for (n, (keys, before, after)) in cases.iter().enumerate() {
            let path = dir.join(format!("case{n}.{ext}"));
            std::fs::write(&path, before).unwrap();
            // A question the configuration asked at start (or a file's mode asked).
            if let Some(m) = s.editor.minibuffer() {
                eprintln!("a prompt was open: {}", m.prompt());
                s.editor.abort_prompt();
            }
            let buffer = s.editor.open_file(&path).unwrap();
            for _ in 0..3 {
                s.pump();
            }
            s.editor.set_point(buffer, 0).unwrap();
            let seq: KeySeq = keys.parse().unwrap();
            for chord in seq.chords() {
                s.key(*chord);
                for _ in 0..3 {
                    s.pump();
                }
            }
            let text = s.editor.buffer(buffer).unwrap().text();
            if text != *after {
                failed.push(format!("{keys} in a .{ext} file: {text:?}, not {after:?}"));
            }
        }
    }
    assert!(
        failed.is_empty(),
        "{}\nmessages:\n{}",
        failed.join("\n"),
        s.editor.message_log()
    );
}
