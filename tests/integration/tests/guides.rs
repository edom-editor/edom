//! The guides (`docs/guide/`) checked against edom, so that they cannot rot.
//!
//! - Every code block of a guide tagged `racket` or `elisp` is, line for line, part of a
//!   fixture under `tests/integration/fixtures/guide/`, and every `rust` block part of the
//!   example package in `packages/tally/`, its tests, or this file. Every cell of a table column headed
//!   `edom` that is Lisp code (a code span starting with `(`) is in a fixture too. Blocks of
//!   other languages (`emacs-lisp`, `lua`, `sh`, `text`) are someone else's code or shell
//!   commands, and are not checked.
//! - The fixtures are loaded here, with the real Racket runtime, and what each guide says
//!   they do is checked. The key tables of the guides are checked in
//!   `core/tests/guide_keys.rs`, and the native package in `packages/api/tests/guide.rs`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use edom_core::{KeySeq, Value};
use edom_integration::{press, repo_root, type_text, TempDir};
use edom_lisp_host::{HostConfig, Session};

// ----- the guides' code --------------------------------------------------------------------

/// A fenced code block of a guide.
struct Block {
    file: String,
    line: usize,
    lang: String,
    text: String,
}

fn guide_files() -> Vec<PathBuf> {
    let dir = repo_root().join("docs/guide");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("docs/guide exists")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "md"))
        .collect();
    files.sort();
    files
}

fn blocks() -> Vec<Block> {
    let mut out = Vec::new();
    for path in guide_files() {
        let file = path.file_name().unwrap().to_string_lossy().into_owned();
        let text = std::fs::read_to_string(&path).unwrap();
        let mut open: Option<(usize, String, Vec<&str>)> = None;
        for (i, line) in text.lines().enumerate() {
            let fence = line.trim_start();
            match &mut open {
                None => {
                    if let Some(lang) = fence.strip_prefix("```") {
                        open = Some((i + 1, lang.trim().to_owned(), Vec::new()));
                    }
                }
                Some((start, lang, lines)) => {
                    if fence == "```" {
                        // Indented blocks (in a list) lose the list's indentation.
                        let indent = line.len() - fence.len();
                        let body: Vec<&str> = lines
                            .iter()
                            .map(|l| {
                                if l.len() >= indent {
                                    &l[indent..]
                                } else {
                                    l.trim_start()
                                }
                            })
                            .collect();
                        out.push(Block {
                            file: file.clone(),
                            line: *start,
                            lang: lang.clone(),
                            text: body.join("\n"),
                        });
                        open = None;
                    } else {
                        lines.push(line);
                    }
                }
            }
        }
        assert!(open.is_none(), "{file}: a code block is not closed");
    }
    out
}

/// Every file below `dir` whose extension is one of `exts`, read.
fn sources(dir: &Path, exts: &[&str]) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_owned()];
    while let Some(d) = stack.pop() {
        for entry in std::fs::read_dir(&d).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                if path.file_name().is_some_and(|n| n != "compiled") {
                    stack.push(path);
                }
            } else if path
                .extension()
                .is_some_and(|x| exts.iter().any(|e| x == *e))
            {
                let text = std::fs::read_to_string(&path).unwrap();
                out.push((path, text));
            }
        }
    }
    out
}

/// Lines with their trailing blanks taken off.
fn normal(text: &str) -> Vec<String> {
    text.lines().map(|l| l.trim_end().to_owned()).collect()
}

/// Whether `block`'s lines are consecutive lines of one of `files`.
fn found_in(block: &str, files: &[(PathBuf, String)]) -> bool {
    let want = normal(block);
    if want.is_empty() {
        return true;
    }
    files.iter().any(|(_, text)| {
        let have = normal(text);
        have.windows(want.len()).any(|w| w == want.as_slice())
    })
}

/// Whether `code` (one line) is part of a line of one of `files`.
fn span_found_in(code: &str, files: &[(PathBuf, String)]) -> bool {
    files.iter().any(|(_, text)| text.contains(code))
}

fn fixtures() -> PathBuf {
    repo_root().join("tests/integration/fixtures/guide")
}

#[test]
fn every_code_block_of_the_guides_is_in_a_fixture() {
    let lisp = sources(&fixtures(), &["rkt", "el"]);
    let rust_dir = repo_root().join("packages/tally");
    let mut rust = if rust_dir.exists() {
        sources(&rust_dir, &["rs", "toml"])
    } else {
        Vec::new()
    };
    // Guide 5 shows how this file tests its package, guide 6 how guide.rs tests tally.
    for file in [
        "tests/integration/tests/guides.rs",
        "packages/api/tests/guide.rs",
    ] {
        let path = repo_root().join(file);
        let text = std::fs::read_to_string(&path).unwrap();
        rust.push((path, text));
    }
    let mut wrong = Vec::new();
    let mut checked = 0;
    for block in blocks() {
        let files = match block.lang.as_str() {
            "racket" | "elisp" => &lisp,
            "rust" | "toml" => &rust,
            "" => {
                wrong.push(format!(
                    "{}:{}: a block without a language",
                    block.file, block.line
                ));
                continue;
            }
            _ => continue,
        };
        checked += 1;
        if !found_in(&block.text, files) {
            wrong.push(format!(
                "{}:{}: this {} block is in no fixture:\n{}",
                block.file, block.line, block.lang, block.text
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
    assert!(checked > 20, "{checked} blocks checked");
}

/// The code spans of a cell: `` `(a)` and `(b)` `` is `(a)` and `(b)`.
fn spans(cell: &str) -> Vec<String> {
    cell.split('`')
        .enumerate()
        .filter(|(i, _)| i % 2 == 1)
        .map(|(_, s)| s.to_owned())
        .collect()
}

#[test]
fn every_lisp_cell_of_an_edom_column_is_in_a_fixture() {
    let lisp = sources(&fixtures(), &["rkt", "el"]);
    let mut wrong = Vec::new();
    let mut checked = 0;
    for path in guide_files() {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let text = std::fs::read_to_string(&path).unwrap();
        let mut column: Option<usize> = None;
        for (i, line) in text.lines().enumerate() {
            let Some(row) = line.strip_prefix('|') else {
                column = None;
                continue;
            };
            let cells: Vec<&str> = row
                .trim_end_matches('|')
                .split(" | ")
                .map(str::trim)
                .collect();
            if cells
                .iter()
                .all(|c| c.chars().all(|ch| ch == '-' || ch == ':' || ch == '|'))
            {
                continue;
            }
            match column {
                None => column = cells.iter().position(|c| *c == "edom"),
                Some(col) => {
                    let Some(cell) = cells.get(col) else {
                        continue;
                    };
                    for code in spans(cell).into_iter().filter(|c| c.starts_with('(')) {
                        checked += 1;
                        if !span_found_in(&code, &lisp) {
                            wrong.push(format!("{name}:{}: `{code}` is in no fixture", i + 1));
                        }
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert!(checked > 10, "{checked} cells checked");
}

// ----- sessions ----------------------------------------------------------------------------

fn start(config: &HostConfig, evil: bool) -> Session {
    let mut s = Session::with_lisp(config, edom_dist::editor()).expect(
        "the Lisp runtime starts (run inside `nix develop`, after `just build-lisp` and \
         `just fetch-elisp`)",
    );
    s.editor.set_evil(evil);
    s.pump();
    s
}

/// Serve the runtime until `done` holds; panic after 20 seconds.
fn settle(s: &mut Session, what: &str, done: impl Fn(&Session) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done(s) {
        assert!(Instant::now() < deadline, "never: {what}\n{}", messages(s));
        s.send_events();
        s.pump();
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn bound(s: &Session, key: &str) -> Option<String> {
    let key: KeySeq = key.parse().unwrap();
    s.editor.describe_key(&key).map(|d| d.command)
}

fn prompt(s: &Session) -> Option<String> {
    s.editor.minibuffer().map(|m| m.prompt().to_owned())
}

/// The prompt a guarded package opened, without the `[NAME] ` that says whose it is
/// (spec/lisp/control-library.md#R125); `None` when it is not labelled.
fn package_prompt(s: &Session) -> Option<String> {
    let shown = prompt(s)?;
    let rest = shown.strip_prefix('[')?;
    let (_, text) = rest.split_once("] ")?;
    Some(text.to_owned())
}

fn messages(s: &Session) -> String {
    s.editor.message_log()
}

// ----- 02: configuring edom ----------------------------------------------------------------

/// A session with edom's own Lisp and `files` (under the guide's fixtures) as init files.
fn session_with(files: &[&str], evil: bool) -> Session {
    let root = repo_root();
    let mut config = HostConfig::new(&root);
    config.invoke_budget = Duration::from_secs(30);
    config
        .init_files
        .push(root.join(edom_lisp_host::DEFAULT_INIT));
    for file in files {
        config.init_files.push(fixtures().join(file));
    }
    start(&config, evil)
}

/// Run `command` as M-x does: typed into its prompt.
fn mx(s: &mut Session, command: &str) {
    press(s, "M-x");
    type_text(s, command);
    press(s, "RET");
}

/// Answer the open prompt.
fn answer(s: &mut Session, text: &str) {
    assert!(prompt(s).is_some(), "a prompt is open");
    type_text(s, text);
    press(s, "RET");
}

// ----- 05: writing a package in Lisp -------------------------------------------------------

/// A session with the package jot loaded as a fetched package is: under the runtime's
/// guard.
fn jot_session() -> Session {
    let root = repo_root();
    let mut config = HostConfig::new(&root);
    config.invoke_budget = Duration::from_secs(30);
    config.packages = vec![fixtures().join("jot/jot.rkt")];
    // Guarded packages run only in the sandbox (spec/security/principals.md#R70).
    config.sandbox = Some(edom_integration::test_sandbox("jot", &[]));
    let mut s = start(&config, false);
    settle(&mut s, "jot is registered", |s| {
        s.editor.command("jot-insert").is_some()
    });
    s
}

fn text_of(s: &Session, buffer: u64) -> String {
    s.editor.buffer(buffer).unwrap().text()
}

#[test]
fn the_jot_package_does_what_the_guide_says() {
    let mut s = jot_session();
    let log = messages(&s);
    assert!(!log.contains("failed"), "{log}");
    let p = s
        .editor
        .packages()
        .into_iter()
        .find(|p| p.name == "jot")
        .expect("jot is a package");
    assert_eq!(p.version, "0.1");

    let dir = TempDir::new("guide-jot");
    let file = dir.path().join("plan.txt");
    std::fs::write(&file, "Plan\n").unwrap();
    let b = s.editor.open_file(&file).unwrap();
    s.editor.switch_to_buffer(b).unwrap();
    s.editor.set_point(b, 5).unwrap();

    // Its keys are on only in jot-mode.
    assert_eq!(bound(&s, "C-c j"), None);
    mx(&mut s, "jot-mode");
    settle(&mut s, "jot-mode on", |s| {
        s.editor.mode_on("jot-mode", b) == Some(true)
    });
    settle(&mut s, "the body ran", |s| {
        messages(s).contains("jot-mode is on")
    });
    assert_eq!(bound(&s, "C-c j").as_deref(), Some("jot-insert"));
    s.editor.set_evil(true);
    assert_eq!(bound(&s, "C-c j").as_deref(), Some("jot-insert"));
    assert_eq!(bound(&s, "g j").as_deref(), Some("jot-insert"));
    s.editor.set_evil(false);

    // #:interactive reads the text.
    press(&mut s, "C-c j");
    settle(&mut s, "the prompt", |s| {
        package_prompt(s).as_deref() == Some("Jot: ")
    });
    answer(&mut s, "buy milk");
    settle(&mut s, "the jot", |s| text_of(s, b) == "Plan\n- buy milk\n");

    // A tag read with completion, then the text.
    press(&mut s, "C-c t");
    settle(&mut s, "the tag", |s| {
        package_prompt(s).as_deref() == Some("Tag: ")
    });
    answer(&mut s, "idea");
    settle(&mut s, "the text", |s| {
        package_prompt(s).as_deref() == Some("Jot (idea): ")
    });
    answer(&mut s, "a tree");
    settle(&mut s, "the tagged jot", |s| {
        text_of(s, b).ends_with("- [idea] a tree\n")
    });

    // The setting, set by the owner, is read at once.
    s.editor
        .set_setting("jot-prefix", Value::Str("* ".into()))
        .unwrap();
    press(&mut s, "C-c j");
    settle(&mut s, "the prompt", |s| prompt(s).is_some());
    answer(&mut s, "starred");
    settle(&mut s, "the starred jot", |s| {
        text_of(s, b).ends_with("* starred\n")
    });
    s.editor
        .set_setting("jot-prefix", Value::Str("- ".into()))
        .unwrap();

    mx(&mut s, "jot-count");
    settle(&mut s, "the count", |s| messages(s).contains("2 jots"));

    // The hook, on a save.
    s.run_command("save-buffer", None);
    settle(&mut s, "the hook's report", |s| {
        messages(s).contains("2 jots in plan.txt")
    });

    // The advice is on its own command; edom's are not its to advise.
    assert_eq!(s.editor.advice_of("jot-clear").len(), 1);
    assert!(s.editor.advice_of("kill-current-buffer").is_empty());

    // jot-clear asks, then deletes the jots and keeps the rest.
    mx(&mut s, "jot-clear");
    settle(&mut s, "the question", |s| {
        package_prompt(s).is_some_and(|p| p.starts_with("Delete 2 jots? "))
    });
    press(&mut s, "y");
    settle(&mut s, "the jots are gone", |s| {
        !text_of(s, b).contains("- ")
    });
    assert!(
        text_of(&s, b).starts_with("Plan\n* starred"),
        "{}",
        text_of(&s, b)
    );
    // ... in one undo step.
    press(&mut s, "C-/");
    settle(&mut s, "undone", |s| text_of(s, b).contains("- buy milk"));

    // Disabled, the package takes its commands, keys and advice with it.
    s.editor.package_disable("jot").unwrap();
    assert!(s.editor.command("jot-insert").is_none());
    assert_eq!(bound(&s, "C-c j"), None);
    mx(&mut s, "kill-current-buffer");
    settle(&mut s, "killed without a question", |s| {
        s.editor.buffer(b).is_none()
    });
}

fn git(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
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

#[test]
fn the_published_jot_is_fetched_trusted_and_loaded_by_use_package() {
    // The repository: jot.rkt at its root, tagged v0.1.
    let dir = TempDir::new("guide-jot-publish");
    let repo = dir.path().join("jot");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    std::fs::copy(fixtures().join("jot/jot.rkt"), repo.join("jot.rkt")).unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "jot 0.1"]);
    git(&repo, &["tag", "v0.1"]);

    // The owner's declaration, as the guide writes it, from this repository.
    let declaration = std::fs::read_to_string(fixtures().join("jot-user.rkt"))
        .unwrap()
        .replace(
            "\"github:you/jot\"",
            &format!("{:?}", repo.display().to_string()),
        );
    let init = dir.path().join("init.rkt");
    std::fs::write(&init, declaration).unwrap();
    let mut config = HostConfig::new(repo_root());
    config.invoke_budget = Duration::from_secs(30);
    config.init_files = vec![repo_root().join(edom_lisp_host::DEFAULT_INIT), init];
    // A package of the store runs only in the sandbox (spec/security/principals.md#R70).
    config.sandbox = Some(edom_integration::test_sandbox(
        "jot-publish",
        &[dir.path().join("store")],
    ));
    let mut editor = edom_dist::editor();
    editor
        .set_package_store(Some(dir.path().join("store")))
        .unwrap();
    let mut s = Session::start_lisp(&config)
        .and_then(|starting| starting.finish(editor))
        .expect("the Lisp runtime starts (run inside `nix develop`)");

    settle(&mut s, "the trust question", |s| {
        prompt(s).is_some_and(|p| p.starts_with("Trust package jot"))
    });
    assert!(prompt(&s).unwrap().contains("at v0.1 = "));
    answer(&mut s, "yes");
    assert!(s.editor.package_trusted("jot"));
    assert!(s.editor.is_lazy_stub("jot-insert"));

    // The first command loads it and runs, with the #:custom prefix.
    s.editor
        .run_command_with_args("jot-insert", None, vec![Value::Str("first".into())]);
    settle(&mut s, "jot loaded and ran", |s| {
        s.editor.text() == "* first\n"
    });
    let p = s
        .editor
        .packages()
        .into_iter()
        .find(|p| p.name == "jot")
        .unwrap();
    assert_eq!(p.version, "0.1");
    assert_eq!(p.summary, "Quick notes in any buffer");
    let lock = std::fs::read_to_string(dir.path().join("store/packages.lock")).unwrap();
    assert!(lock.contains("jot\t"), "{lock}");
}

// ----- 07: trust and capabilities ----------------------------------------------------------

#[test]
fn a_program_from_the_init_file_runs_as_the_owners_and_settings_say_the_rest() {
    let mut s = session_with(&["trust.rkt"], false);
    let log = messages(&s);
    assert!(!log.contains("failed"), "{log}");
    assert_eq!(s.editor.setting::<bool>("remote-control-mode"), Some(true));
    // Actions only unless the init file says otherwise (SEC-0104).
    assert!(!s.editor.remote_control_reads());
    assert!(s.editor.fetched_info("notes-sync").is_some());

    // The owner's code holds every program: it runs, and nobody is asked (principals R83).
    mx(&mut s, "insert-date");
    settle(&mut s, "the date", |s| !s.editor.text().is_empty());
    assert!(prompt(&s).is_none(), "{:?}", prompt(&s));
    assert!(!s.editor.grant_question_pending());
}

// ----- 03 and 04: evil-mode and the leaders are settings -------------------------------------

#[test]
fn evil_mode_and_the_leaders_are_set_from_the_init_file() {
    // Started without evil; the file sets evil-mode itself, and its origin says so.
    let s = session_with(&["leaders.rkt"], false);
    let log = messages(&s);
    assert!(!log.contains("failed"), "{log}");
    assert_eq!(s.editor.setting::<bool>("evil-mode"), Some(false));
    assert_eq!(
        s.editor.setting::<String>("evil-leader-key").as_deref(),
        Some(",")
    );
    assert_eq!(
        s.editor
            .setting::<String>("evil-localleader-key")
            .as_deref(),
        Some("\\")
    );
}
