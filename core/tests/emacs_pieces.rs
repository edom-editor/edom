//! Advice on commands (decision 0060), major modes (0061) and local hooks (0062), in the
//! core alone: what the core keeps, decides and says; tests/integration/tests/emacs_pieces.rs
//! runs them through the real Lisp.

use edom_core::principal::Principal;
use std::sync::Arc;

use edom_core::package::LispManifest;
use edom_core::{
    AdviceHow, AdviceKind, Editor, KeyOutcome, LispAdvice, LispHook, MajorMode, MemFs, PackageKind,
    SourceLoc, Value,
};

fn here() -> SourceLoc {
    SourceLoc {
        file: "toy.rkt".into(),
        line: 1,
    }
}

fn advice(handler: i64, name: &str, how: AdviceHow, package: Option<&str>) -> LispAdvice {
    LispAdvice {
        handler,
        name: name.into(),
        kind: AdviceKind::Command,
        how,
        function: format!("f{handler}"),
        package: package.map(str::to_owned),
        depth: 0,
        label: None,
        source: None,
    }
}

/// Emacs's `depth` (decision 0077): the lowest is outermost; of one depth the newest is.
// spec: input/settings-hooks-modes#R51, input/settings-hooks-modes#R52
#[test]
fn advice_runs_outermost_by_depth_then_newest() {
    let mut ed = Editor::new();
    for (handler, depth) in [(1, 0), (2, 0), (3, -100), (4, 50)] {
        ed.lisp_advise(LispAdvice {
            depth,
            ..advice(handler, "forward-char", AdviceHow::BeforeWhile, None)
        })
        .unwrap();
    }
    assert_eq!(ed.command_advice("forward-char"), vec![3, 2, 1, 4]);
    assert_eq!(
        AdviceHow::parse(":filter-return"),
        Some(AdviceHow::FilterReturn)
    );
    assert_eq!(AdviceHow::FilterArgs.as_str(), "filter-args");
    assert_eq!(
        AdviceHow::parse(":after-until"),
        Some(AdviceHow::AfterUntil)
    );
}

fn lisp_package(ed: &mut Editor, name: &str, source: &str) {
    ed.define_lisp_package(LispManifest {
        name: name.into(),
        kind: PackageKind::Lisp,
        version: "1".into(),
        summary: String::new(),
        depends: Vec::new(),
        source: source.into(),
    })
    .unwrap();
}

fn editor_with_files(files: &[(&str, &str)]) -> Editor {
    let fs = MemFs::new();
    for (path, text) in files {
        fs.add_file(path, text);
    }
    let mut ed = Editor::new();
    ed.set_file_system(Arc::new(fs));
    ed
}

// ----- advice ----------------------------------------------------------------------------

// spec: input/settings-hooks-modes#R51, input/settings-hooks-modes#R52
#[test]
fn an_advised_native_command_is_handed_to_the_lisp_with_its_advice_newest_first() {
    let mut ed = Editor::new();
    assert!(matches!(
        ed.run_command("forward-char", None),
        KeyOutcome::Ran { .. }
    ));
    ed.lisp_advise(advice(1, "forward-char", AdviceHow::Around, None))
        .unwrap();
    ed.lisp_advise(advice(2, "forward-char", AdviceHow::Before, None))
        .unwrap();
    match ed.run_command("forward-char", Some(3)) {
        KeyOutcome::Remote(invocation) => {
            assert_eq!(invocation.command, "forward-char");
            assert_eq!(invocation.advice, vec![2, 1]);
            assert_eq!(invocation.prefix_arg, Some(3));
        }
        other => panic!("{other:?}"),
    }
    // Run as it is defined (the innermost advice's `original`, or no Lisp to run it in).
    assert!(matches!(
        ed.run_command_unadvised("forward-char", None, Vec::new()),
        KeyOutcome::Ran { .. }
    ));
    // Taken back.
    assert!(ed.lisp_unadvise(1));
    assert!(ed.lisp_unadvise(2));
    assert!(!ed.lisp_unadvise(2));
    assert!(matches!(
        ed.run_command("forward-char", None),
        KeyOutcome::Ran { .. }
    ));
}

// spec: input/settings-hooks-modes#R56, input/settings-hooks-modes#R58
#[test]
fn advice_of_a_disabled_package_does_not_run_and_reload_forgets_it_all() {
    let mut ed = Editor::new();
    ed.set_every_package_owner_for_tests();
    lisp_package(&mut ed, "toy", "pkg/toy.rkt");
    ed.lisp_advise(advice(
        1,
        "forward-char",
        AdviceHow::Around,
        Some("pkg/toy.rkt"),
    ))
    .unwrap();
    ed.lisp_advise(LispAdvice {
        kind: AdviceKind::Function,
        ..advice(2, "toy-helper", AdviceHow::After, Some("pkg/toy.rkt"))
    })
    .unwrap();
    assert_eq!(ed.command_advice("forward-char"), vec![1]);
    assert_eq!(ed.take_advice_state(), Some(vec![]));
    assert_eq!(ed.take_advice_state(), None, "told once until it changes");

    ed.package_disable("toy").unwrap();
    assert!(ed.command_advice("forward-char").is_empty());
    assert_eq!(ed.inactive_advice(), vec![1, 2]);
    assert_eq!(ed.take_advice_state(), Some(vec![1, 2]));
    let page = ed.describe_command_page("forward-char").unwrap();
    assert!(
        page.text()
            .contains(":around f1 (pkg/toy.rkt), its package disabled"),
        "{}",
        page.text()
    );
    ed.package_enable("toy").unwrap();
    assert_eq!(ed.command_advice("forward-char"), vec![1]);

    ed.forget_lisp();
    assert!(ed.advice_of("forward-char").is_empty());
    assert!(ed.advice_of("toy-helper").is_empty());
}

// spec: input/settings-hooks-modes#R50
#[test]
fn keyboard_quit_cannot_be_advised() {
    let mut ed = Editor::new();
    let refused = ed
        .lisp_advise(advice(1, "keyboard-quit", AdviceHow::Override, None))
        .unwrap_err();
    assert!(refused.message.contains("cannot be advised"), "{refused}");
}

// spec: input/settings-hooks-modes#R50
#[test]
fn a_command_not_defined_yet_may_be_advised() {
    let mut ed = Editor::new();
    ed.lisp_advise(advice(1, "later-command", AdviceHow::Around, None))
        .unwrap();
    assert_eq!(ed.command_advice("later-command"), vec![1]);
}

// ----- major modes -----------------------------------------------------------------------

// spec: engine/syntax#R32, engine/syntax#R33, input/settings-hooks-modes#R42
// spec: input/settings-hooks-modes#R43
#[test]
fn files_get_their_languages_modes_with_parents_and_the_mode_line_is_unchanged() {
    let mut ed = editor_with_files(&[
        ("/p/main.rs", "fn main() {}\n"),
        ("/p/README.md", "# Hi\n"),
        ("/p/notes.txt", "plain\n"),
    ]);
    let rust = ed.visit_file("/p/main.rs").unwrap();
    let markdown = ed.visit_file("/p/README.md").unwrap();
    let plain = ed.visit_file("/p/notes.txt").unwrap();
    assert_eq!(
        ed.major_mode_chain(rust),
        vec!["rust-mode", "prog-mode", "fundamental-mode"]
    );
    assert_eq!(
        ed.major_mode_chain(markdown),
        vec!["markdown-mode", "text-mode", "fundamental-mode"]
    );
    assert!(ed.derived_mode_p(rust, "prog-mode"));
    assert!(!ed.derived_mode_p(rust, "text-mode"));
    assert_eq!(
        ed.major_mode(plain),
        Some("text-mode"),
        "no language, but text"
    );
    assert_eq!(ed.buffer_mode_name(rust), "Rust");
    assert_eq!(ed.buffer_mode_name(plain), "Text");
    assert_eq!(
        ed.buffer_language(rust),
        Some(edom_core::edom_syntax::Language::Rust)
    );
}

// spec: engine/syntax#R34, engine/syntax#R36, input/keymaps#R17, input/keymaps#R29
// spec: input/settings-hooks-modes#R42, input/settings-hooks-modes#R43
#[test]
fn a_mode_derives_its_language_layers_and_hooks_from_its_parents() {
    let mut ed = editor_with_files(&[("/p/a.toy", "x\n")]);
    ed.define_major_mode(
        MajorMode::new("toy-mode", "Toys.", here())
            .parent("markdown-mode")
            .layer("toy-map"),
    )
    .unwrap();
    ed.define_major_mode(
        MajorMode::new("toy-child-mode", "Small toys.", here())
            .parent("toy-mode")
            .layer("toy-child-map")
            .mode_name("Child"),
    )
    .unwrap();
    for (handler, event) in [
        (1, "text-mode-hook"),
        (2, "toy-mode-hook"),
        (3, "toy-child-mode-hook"),
        (4, "after-change-major-mode-hook"),
    ] {
        ed.lisp_add_hook(LispHook {
            handler,
            event: event.into(),
            function: format!("f{handler}"),
            package: None,
            buffer: None,
        })
        .unwrap();
    }
    let buffer = ed.visit_file("/p/a.toy").unwrap();
    assert_eq!(
        ed.major_mode(buffer),
        None,
        "auto-mode-alist does not name it yet"
    );
    ed.set_setting(
        "auto-mode-alist",
        Value::List(vec![Value::List(vec![
            Value::Str("\\.toy\\'".into()),
            Value::Str("toy-child-mode".into()),
        ])]),
    )
    .unwrap();
    let buffer = {
        ed.remove_buffer(buffer).unwrap();
        ed.take_lisp_hooks();
        ed.visit_file("/p/a.toy").unwrap()
    };
    assert_eq!(
        ed.major_mode_chain(buffer),
        vec![
            "toy-child-mode",
            "toy-mode",
            "markdown-mode",
            "text-mode",
            "fundamental-mode"
        ]
    );
    assert_eq!(ed.buffer_mode_name(buffer), "Child");
    assert_eq!(
        ed.buffer_language(buffer),
        Some(edom_core::edom_syntax::Language::Markdown),
        "the nearest language in the chain"
    );
    assert!(ed.layer_is_active("toy-map", buffer));
    assert!(ed.layer_is_active("toy-child-map", buffer));
    // The parents' hooks first, then the mode's, then after-change-major-mode-hook.
    let fired: Vec<String> = ed.take_lisp_hooks().into_iter().map(|c| c.event).collect();
    let order: Vec<&str> = fired
        .iter()
        .map(String::as_str)
        .filter(|e| e.ends_with("-mode-hook") || *e == "after-change-major-mode-hook")
        .collect();
    assert_eq!(
        order,
        vec![
            "text-mode-hook",
            "toy-mode-hook",
            "toy-child-mode-hook",
            "after-change-major-mode-hook"
        ]
    );

    // The mode's command turns a buffer to it; the other mode's layers go.
    ed.switch_to_buffer(buffer).unwrap();
    assert!(matches!(
        ed.run_command("toy-mode", None),
        KeyOutcome::Ran { .. }
    ));
    assert_eq!(ed.major_mode(buffer), Some("toy-mode"));
    assert!(ed.layer_is_active("toy-map", buffer));
    assert!(!ed.layer_is_active("toy-child-map", buffer));
    let page = ed.describe_mode_page(buffer);
    assert!(
        page.text().contains(
            "Major mode toy-mode, derived from markdown-mode, text-mode and fundamental-mode."
        ),
        "{}",
        page.text()
    );
}

// spec: input/settings-hooks-modes#R40
#[test]
fn a_mode_needs_a_parent_that_is_one_and_cannot_derive_from_itself() {
    let mut ed = Editor::new();
    let no_parent = ed
        .define_major_mode(MajorMode::new("toy-mode", "x", here()).parent("nope-mode"))
        .unwrap_err();
    assert!(
        no_parent.message.contains("not a major mode"),
        "{no_parent}"
    );
    ed.define_major_mode(MajorMode::new("a-mode", "x", here()))
        .unwrap();
    ed.define_major_mode(MajorMode::new("b-mode", "x", here()).parent("a-mode"))
        .unwrap();
    let cycle = ed
        .define_major_mode(MajorMode::new("a-mode", "x", here()).parent("b-mode"))
        .unwrap_err();
    assert!(cycle.message.contains("derives from a-mode"), "{cycle}");
    let taken = ed
        .define_major_mode(MajorMode::new("auto-fill-mode", "x", here()))
        .unwrap_err();
    assert!(taken.message.contains("command already"), "{taken}");
    let builtin = ed
        .define_lisp_major_mode(
            "text-mode",
            None,
            "x",
            "",
            None,
            here(),
            Some("t.rkt".into()),
            false,
        )
        .unwrap_err();
    assert!(builtin.message.contains("edom's mode"), "{builtin}");
}

// spec: engine/syntax#R37, engine/syntax#R42, input/settings-hooks-modes#R45
// spec: engine/syntax#R47
#[test]
fn auto_mode_alist_takes_pairs_of_a_regexp_and_a_mode() {
    let mut ed = Editor::new();
    let bad = ed
        .set_setting(
            "auto-mode-alist",
            Value::List(vec![Value::List(vec![
                Value::Str("\\(".into()),
                Value::Str("text-mode".into()),
            ])]),
        )
        .unwrap_err();
    assert!(bad.message.contains("auto-mode-alist"), "{bad}");
    assert!(ed
        .set_setting("auto-mode-alist", Value::List(vec![Value::Str("x".into())]))
        .is_err());
    assert_eq!(
        ed.setting_value("auto-mode-alist"),
        Some(Value::List(Vec::new()))
    );
}

/// `auto-mode-alist`'s regexps are matched against the file's whole path, as Emacs matches
/// them against the file name with its directory: a pair can name a directory.
// spec: input/settings-hooks-modes#R45, input/settings-hooks-modes#R61
#[test]
fn auto_mode_alist_matches_the_whole_path() {
    let mut ed = editor_with_files(&[("/p/notes/a.txt", "x\n"), ("/p/b.txt", "y\n")]);
    ed.set_setting(
        "auto-mode-alist",
        Value::List(vec![Value::List(vec![
            Value::Str("/notes/".into()),
            Value::Str("prog-mode".into()),
        ])]),
    )
    .unwrap();
    let in_notes = ed.visit_file("/p/notes/a.txt").unwrap();
    let elsewhere = ed.visit_file("/p/b.txt").unwrap();
    assert_eq!(ed.major_mode(in_notes), Some("prog-mode"));
    assert_eq!(ed.major_mode(elsewhere), Some("text-mode"));
}

// spec: input/settings-hooks-modes#R47
#[test]
fn a_lisp_mode_goes_at_reload_and_its_buffers_have_none() {
    let mut ed = Editor::new();
    ed.define_lisp_major_mode(
        "toy-mode",
        Some("text-mode"),
        "Toys.",
        "Toy",
        Some("toy-map"),
        here(),
        Some("toy.rkt".into()),
        false,
    )
    .unwrap();
    let buffer = ed.current_buffer();
    ed.set_major_mode(buffer, "toy-mode").unwrap();
    assert_eq!(ed.buffer_mode_name(buffer), "Toy");
    assert!(ed.layer_is_active("toy-map", buffer));
    ed.forget_lisp();
    assert!(!ed.is_major_mode("toy-mode"));
    assert!(ed.command("toy-mode").is_none());
    assert_eq!(ed.major_mode(buffer), None);
    assert!(!ed.layer_is_active("toy-map", buffer));
    assert!(ed.is_major_mode("text-mode"), "edom's modes stay");
}

// ----- local hooks -----------------------------------------------------------------------

// spec: input/settings-hooks-modes#R21
#[test]
fn a_local_hook_runs_first_for_its_buffer_only_and_goes_with_it() {
    let mut ed = Editor::new();
    let a = ed.create_buffer("a");
    let b = ed.create_buffer("b");
    let hook = |handler, buffer| LispHook {
        handler,
        event: "kill-buffer-hook".into(),
        function: format!("f{handler}"),
        package: None,
        buffer,
    };
    ed.lisp_add_hook(hook(1, None)).unwrap();
    ed.lisp_add_hook(hook(2, Some(a))).unwrap();
    assert_eq!(
        ed.lisp_hook_handlers_in("kill-buffer-hook", Some(a)),
        vec![2, 1]
    );
    assert_eq!(
        ed.lisp_hook_handlers_in("kill-buffer-hook", Some(b)),
        vec![1]
    );
    assert!(ed
        .hook_functions("kill-buffer-hook")
        .contains(&format!("f2 [local to buffer {a}]")));
    // A buffer that is not one cannot have a hook.
    assert!(ed.lisp_add_hook(hook(3, Some(9999))).is_err());

    ed.take_lisp_hooks();
    ed.remove_buffer(b).unwrap();
    ed.remove_buffer(a).unwrap();
    let calls = ed.take_lisp_hooks();
    let handlers: Vec<Vec<i64>> = calls.iter().map(|c| c.handlers.clone()).collect();
    assert_eq!(handlers, vec![vec![1], vec![2, 1]], "its own kill runs it");
    assert!(!ed
        .hook_functions("kill-buffer-hook")
        .iter()
        .any(|f| f.contains("local")));
}

/// A Lisp mode with a body (decision 0078): its command is reversible, and turning a buffer
/// to it hands the Lisp `run-mode-body` as the rest of the command.
// spec: input/settings-hooks-modes#R44
#[test]
fn a_lisp_mode_with_a_body_runs_it_as_part_of_its_command() {
    let mut ed = Editor::new();
    ed.define_lisp_major_mode(
        "toy-mode",
        Some("text-mode"),
        "Toys.",
        "Toy",
        None,
        here(),
        Some("toy.rkt".into()),
        true,
    )
    .unwrap();
    assert_eq!(
        ed.command("toy-mode").unwrap().effect,
        edom_core::Effect::Reversible
    );
    // Without a Lisp command of that name the core says the Lisp is needed.
    match ed.run_command("toy-mode", None) {
        edom_core::KeyOutcome::Failed { error, .. } => {
            assert!(error.message.contains("run-mode-body"), "{error}")
        }
        other => panic!("{other:?}"),
    }
    // Outside a command the body waits for the front end.
    let buffer = ed.current_buffer();
    ed.set_major_mode(buffer, "toy-mode").unwrap();
    assert_eq!(
        ed.take_mode_bodies(),
        vec![(
            vec![Value::Str("toy-mode".into()), Value::Int(buffer as i64)],
            edom_core::principal::Request {
                principal: Principal::EDOM,
                chain: Vec::new()
            }
        )]
    );
    assert!(ed.take_mode_bodies().is_empty());
}

// ----- modes of kinds of buffer, prose by mode, literate Agda ------------------------------

// spec: input/settings-hooks-modes#R46
#[test]
fn prose_is_text_mode_and_its_derived_modes() {
    use edom_core::edom_syntax::Language;
    let mut ed = editor_with_files(&[
        ("/p/a.md", "# A\n"),
        ("/p/b.typ", "= B\n"),
        ("/p/c.hel", "= C\n"),
        ("/p/d.txt", "d\n"),
        ("/p/e.org", "* E\n"),
        ("/p/f.tex", "\\section{F}\n"),
        ("/p/g.rs", "fn g() {}\n"),
        ("/p/h.json", "{}\n"),
        ("/p/i", "no name\n"),
    ]);
    let prose = |ed: &mut Editor, path: &str| {
        let buffer = ed.visit_file(path).unwrap();
        (ed.is_prose(buffer), ed.visual_line_mode(buffer))
    };
    for path in [
        "/p/a.md", "/p/b.typ", "/p/c.hel", "/p/d.txt", "/p/e.org", "/p/f.tex",
    ] {
        assert_eq!(prose(&mut ed, path), (true, true), "{path}");
    }
    for path in ["/p/g.rs", "/p/h.json", "/p/i"] {
        assert_eq!(prose(&mut ed, path), (false, false), "{path}");
    }
    let org = ed.find_file_buffer("/p/e.org").unwrap();
    assert_eq!(ed.major_mode(org), Some("org-mode"));
    assert_eq!(ed.buffer_mode_name(org), "Org");
    // A mode of the owner's that derives from text-mode is prose; one that does not is not,
    // whatever the file's name.
    ed.define_major_mode(MajorMode::new("toy-mode", "Toys.", here()).parent("text-mode"))
        .unwrap();
    let rust = ed.find_file_buffer("/p/g.rs").unwrap();
    ed.set_major_mode(rust, "toy-mode").unwrap();
    assert!(ed.is_prose(rust));
    let markdown = ed.find_file_buffer("/p/a.md").unwrap();
    ed.set_major_mode(markdown, "prog-mode").unwrap();
    assert!(!ed.is_prose(markdown), "prog-mode is not prose");
    // A buffer of no mode in a prose language (an edit client's Markdown) is prose.
    let scratch = ed.create_buffer("*edit*");
    ed.set_buffer_language(scratch, Some(Language::Markdown))
        .unwrap();
    assert!(ed.is_prose(scratch));
}

// spec: engine/syntax#R35, engine/syntax#R36, input/settings-hooks-modes#R45
#[test]
fn a_literate_agda_file_is_in_agda2_mode_and_highlighted_as_its_text() {
    use edom_core::edom_syntax::Language;
    let mut ed = editor_with_files(&[
        (
            "/p/Cat.lagda.md",
            "# Cat\n\n```agda\nmodule Cat where\n```\n",
        ),
        (
            "/p/Fun.lagda.tex",
            "\\begin{code}\nmodule Fun where\n\\end{code}\n",
        ),
        (
            "/p/Old.lagda",
            "\\begin{code}\nmodule Old where\n\\end{code}\n",
        ),
        ("/p/Org.lagda.org", "* Org\n"),
        ("/p/Plain.agda", "module Plain where\n"),
    ]);
    let md = ed.visit_file("/p/Cat.lagda.md").unwrap();
    assert_eq!(ed.major_mode(md), Some("agda2-mode"));
    assert_eq!(ed.buffer_mode_name(md), "Agda");
    assert_eq!(ed.buffer_language(md), Some(Language::Markdown));
    assert!(ed.is_prose(md), "its text is Markdown");
    assert!(ed.derived_mode_p(md, "prog-mode"));
    let tex = ed.visit_file("/p/Fun.lagda.tex").unwrap();
    assert_eq!(
        (ed.major_mode(tex), ed.buffer_language(tex)),
        (Some("agda2-mode"), Some(Language::Latex))
    );
    let old = ed.visit_file("/p/Old.lagda").unwrap();
    assert_eq!(ed.buffer_language(old), Some(Language::Latex));
    let org = ed.visit_file("/p/Org.lagda.org").unwrap();
    assert_eq!(
        (ed.major_mode(org), ed.buffer_language(org)),
        (Some("agda2-mode"), None)
    );
    let plain = ed.visit_file("/p/Plain.agda").unwrap();
    assert_eq!(
        (ed.major_mode(plain), ed.buffer_language(plain)),
        (Some("agda2-mode"), Some(Language::Agda))
    );
    assert!(!ed.is_prose(plain));
    // M-x agda2-mode in the literate buffer keeps its file's language.
    ed.switch_to_buffer(md).unwrap();
    assert!(matches!(
        ed.run_command("agda2-mode", None),
        KeyOutcome::Ran { .. }
    ));
    assert_eq!(ed.buffer_language(md), Some(Language::Markdown));
}

// spec: input/settings-hooks-modes#R46
#[test]
fn the_buffers_edom_writes_have_special_modes_with_hooks() {
    let mut ed = Editor::new();
    for (handler, event) in [(1, "special-mode-hook"), (2, "help-mode-hook")] {
        ed.lisp_add_hook(LispHook {
            handler,
            event: event.into(),
            function: format!("f{handler}"),
            package: None,
            buffer: None,
        })
        .unwrap();
    }
    assert!(matches!(
        ed.run_command("describe-mode", None),
        KeyOutcome::Ran { .. }
    ));
    let help = ed
        .find_buffer("*Help*")
        .expect("describe-mode shows *Help*");
    assert_eq!(
        ed.major_mode_chain(help),
        vec!["help-mode", "special-mode", "fundamental-mode"]
    );
    assert_eq!(ed.buffer_mode_name(help), "Help");
    let fired: Vec<String> = ed.take_lisp_hooks().into_iter().map(|c| c.event).collect();
    let order: Vec<&str> = fired
        .iter()
        .map(String::as_str)
        .filter(|e| ["special-mode-hook", "help-mode-hook"].contains(e))
        .collect();
    assert_eq!(order, vec!["special-mode-hook", "help-mode-hook"]);

    let messages = ed.messages_buffer();
    assert_eq!(ed.major_mode(messages), Some("messages-buffer-mode"));
    assert!(ed.derived_mode_p(messages, "special-mode"));
    for (command, buffer, mode) in [
        ("list-packages", "*Packages*", "package-menu-mode"),
        ("list-settings", "*Settings*", "Custom-mode"),
    ] {
        assert!(
            matches!(ed.run_command(command, None), KeyOutcome::Ran { .. }),
            "{command}"
        );
        let id = ed.find_buffer(buffer).expect(buffer);
        assert_eq!(ed.major_mode(id), Some(mode), "{buffer}");
        assert!(ed.derived_mode_p(id, "special-mode"), "{buffer}");
        assert!(!ed.is_prose(id));
    }
    let packages = ed.find_buffer("*Packages*").unwrap();
    assert!(ed.derived_mode_p(packages, "tabulated-list-mode"));
}

// spec: engine/syntax#R34, engine/syntax#R35, engine/syntax#R41
#[test]
fn auto_mode_ignores_backup_suffixes_and_tries_again_ignoring_case() {
    let mut ed = editor_with_files(&[
        ("/p/a.notes~", "x\n"),
        ("/p/b.notes.~3~", "x\n"),
        ("/p/C.NOTES", "x\n"),
        ("/p/MAIN.RS", "fn main() {}\n"),
        ("/p/lib.rs~", "fn f() {}\n"),
    ]);
    ed.set_setting(
        "auto-mode-alist",
        Value::List(vec![Value::List(vec![
            Value::Str("\\.notes\\'".into()),
            Value::Str("org-mode".into()),
        ])]),
    )
    .unwrap();
    for file in ["/p/a.notes~", "/p/b.notes.~3~", "/p/C.NOTES"] {
        let buffer = ed.visit_file(file).unwrap();
        assert_eq!(ed.major_mode(buffer), Some("org-mode"), "{file}");
    }
    // edom's own table: the name as it is, then lowercased.
    let upper = ed.visit_file("/p/MAIN.RS").unwrap();
    assert_eq!(ed.major_mode(upper), Some("rust-mode"));
    assert_eq!(
        ed.buffer_language(upper),
        Some(edom_core::edom_syntax::Language::Rust)
    );
    let backup = ed.visit_file("/p/lib.rs~").unwrap();
    assert_eq!(ed.major_mode(backup), Some("rust-mode"));
}

// ----- bounds (spec/input/settings-hooks-modes.md R62 to R66) --------------------------------

fn lisp_major(
    ed: &mut Editor,
    name: &str,
    parent: Option<&str>,
) -> Result<(), edom_core::WireError> {
    ed.define_lisp_major_mode(
        name,
        parent,
        "A toy.",
        "",
        None,
        here(),
        Some("t.rkt".into()),
        false,
    )
}

// spec: input/settings-hooks-modes#R65
#[test]
fn a_command_takes_at_most_64_pieces_of_advice_and_a_chain_32_modes() {
    let mut ed = Editor::new();
    for handler in 0..64 {
        ed.lisp_advise(advice(handler, "forward-char", AdviceHow::Before, None))
            .unwrap();
    }
    let error = ed
        .lisp_advise(advice(64, "forward-char", AdviceHow::Before, None))
        .unwrap_err();
    assert_eq!(error.kind, "bad-input");
    assert_eq!(
        error.message,
        "forward-char has 64 pieces of advice already"
    );
    // The same piece again replaces itself, and another command has room.
    ed.lisp_advise(advice(3, "forward-char", AdviceHow::After, None))
        .unwrap();
    ed.lisp_advise(advice(65, "backward-char", AdviceHow::Before, None))
        .unwrap();
    // fundamental-mode and 31 below it make a chain of 32; one more is refused.
    let mut parent = "fundamental-mode".to_owned();
    for n in 1..32 {
        let name = format!("toy{n}-mode");
        lisp_major(&mut ed, &name, Some(&parent)).unwrap();
        parent = name;
    }
    let error = lisp_major(&mut ed, "toy32-mode", Some(&parent)).unwrap_err();
    assert_eq!(
        error.message,
        "toy32-mode derives through more than 32 modes"
    );
}

// spec: input/settings-hooks-modes#R66
#[test]
fn lisp_defines_at_most_1000_major_modes() {
    let mut ed = Editor::new();
    for n in 0..1000 {
        lisp_major(&mut ed, &format!("many{n}-mode"), None).unwrap();
    }
    let error = lisp_major(&mut ed, "one-more-mode", None).unwrap_err();
    assert_eq!(error.kind, "bad-input");
    assert!(error.message.contains("1000 major modes"), "{error:?}");
    // Defining one again is allowed.
    lisp_major(&mut ed, "many7-mode", None).unwrap();
}

// spec: input/settings-hooks-modes#R63
#[test]
fn a_hook_runs_at_most_256_functions_for_a_buffer() {
    let mut ed = Editor::new();
    let buffer = ed.current_buffer();
    let hook = |handler: i64, buffer: Option<u64>| LispHook {
        handler,
        event: "post-command-hook".into(),
        function: format!("f{handler}"),
        package: None,
        buffer,
    };
    for handler in 0..200 {
        ed.lisp_add_hook(hook(handler, None)).unwrap();
    }
    for handler in 200..256 {
        ed.lisp_add_hook(hook(handler, Some(buffer))).unwrap();
    }
    let error = ed.lisp_add_hook(hook(256, Some(buffer))).unwrap_err();
    assert_eq!(error.kind, "bad-input");
    assert_eq!(error.message, "post-command-hook has 256 functions already");
    // Nor a global one, which would run for that buffer too.
    assert!(ed.lisp_add_hook(hook(257, None)).is_err());
    // A function added again replaces itself.
    ed.lisp_add_hook(hook(5, None)).unwrap();
    assert_eq!(
        ed.lisp_hook_handlers_in("post-command-hook", Some(buffer))
            .len(),
        256
    );
}

// spec: input/settings-hooks-modes#R62
#[test]
fn a_settings_value_is_at_most_a_mebibyte_and_32_lists_deep() {
    let mut ed = Editor::new();
    ed.set_setting("fill-column", Value::Int(70)).unwrap();
    let huge = Value::Str("x".repeat(2 << 20));
    let error = ed.set_setting("fill-column", huge).unwrap_err();
    assert_eq!(error.kind, "bad-input");
    assert_eq!(error.message, "fill-column's value is too large");
    let mut deep = Value::Int(1);
    for _ in 0..40 {
        deep = Value::List(vec![deep]);
    }
    let error = ed.set_setting("fill-column", deep).unwrap_err();
    assert_eq!(error.message, "fill-column's value is too large");
    assert_eq!(ed.setting_value("fill-column"), Some(Value::Int(70)));
}
