//! `yank-pop` after a yank (decision 0099), `special-mode`'s keys and the layers a major
//! mode has for each input state (decision 0096), describe-symbol's facets without the Lisp
//! (decision 0098), and the region and the readers' kinds in the core (decisions 0094, 0095).

use edom_core::{
    BindingTarget, Editor, KeyChord, KeySeq, LispRead, MemFs, Query, TxnSource, Value,
};

fn press(ed: &mut Editor, keys: &str) {
    let keys: KeySeq = keys.parse().unwrap();
    for chord in keys.chords() {
        ed.handle_key(*chord);
    }
}

fn type_text(ed: &mut Editor, text: &str) {
    for c in text.chars() {
        ed.handle_key(KeyChord::char(c));
    }
}

/// The command `key` runs in the current buffer, if it runs one.
fn binding(ed: &Editor, key: &str) -> Option<String> {
    let keys: KeySeq = key.parse().unwrap();
    match ed.key_bindings(&keys).into_iter().next()?.target {
        BindingTarget::Command(command) => Some(command),
        _ => None,
    }
}

fn text(ed: &Editor) -> String {
    ed.buffer(ed.current_buffer()).unwrap().text()
}

// ----- yank-pop -----------------------------------------------------------------------------

// spec: input/emacs-editing#R26
#[test]
fn yank_pop_after_a_yank_replaces_it_with_older_kills_going_round() {
    let mut ed = Editor::new();
    for kill in ["one", "two", "three"] {
        ed.kill_new(kill.to_owned());
    }
    press(&mut ed, "C-y");
    assert_eq!(text(&ed), "three");
    press(&mut ed, "M-y");
    assert_eq!(text(&ed), "two");
    press(&mut ed, "M-y");
    assert_eq!(text(&ed), "one");
    // Round to the newest again.
    press(&mut ed, "M-y");
    assert_eq!(text(&ed), "three");
    assert!(ed.minibuffer().is_none(), "no prompt after a yank");
    // A negative argument goes the other way.
    press(&mut ed, "C-u - 1 M-y");
    assert_eq!(text(&ed), "one");
    // Point is after the text put in, as after a yank.
    assert_eq!(ed.point(), 3);
    // Each yank-pop is an undo step of its own, back to the text before it.
    press(&mut ed, "C-/");
    assert_eq!(text(&ed), "three");
}

// spec: input/emacs-editing#R26, input/emacs-editing#R27
#[test]
fn yank_pop_after_anything_else_reads_from_the_kill_ring() {
    let mut ed = Editor::new();
    ed.kill_new("one".to_owned());
    ed.kill_new("two".to_owned());
    press(&mut ed, "C-y");
    type_text(&mut ed, "x");
    // Not right after the yank: Emacs 28's yank-pop reads an entry instead.
    press(&mut ed, "M-y");
    let prompt = ed.minibuffer().expect("the kill ring prompt");
    assert_eq!(prompt.prompt(), "Yank from kill ring: ");
    press(&mut ed, "C-g");
    // Nor when the yanked text was changed meanwhile by something else.
    let buffer = ed.current_buffer();
    ed.set_point(buffer, 0).unwrap();
    press(&mut ed, "C-y");
    let insert = edom_core::Op::Insert {
        pos: 0,
        text: ">".into(),
    };
    ed.apply_ops(buffer, &[insert], TxnSource::Native, None)
        .unwrap();
    press(&mut ed, "M-y");
    assert!(ed.minibuffer().is_some());
    assert!(ed.command("yank-from-kill-ring").is_some());
}

// ----- special-mode ---------------------------------------------------------------------------

#[test]
fn special_mode_has_emacs_keys_and_evil_normal_keys_that_its_derived_modes_get() {
    let mut ed = Editor::new();
    let messages = ed.messages_buffer();
    ed.switch_to_buffer(messages).unwrap();
    assert!(ed.derived_mode_p(messages, "special-mode"));
    // Emacs's special-mode-map, with evil off.
    for (key, command) in [
        ("q", "quit-window"),
        ("g", "revert-buffer"),
        ("SPC", "scroll-up-command"),
        ("<", "beginning-of-buffer"),
        ("h", "describe-mode"),
    ] {
        assert_eq!(
            binding(&ed, key).as_deref(),
            Some(command),
            "{key} in *Messages*"
        );
    }
    // In evil's normal state q quits rather than records a macro, g r reverts, and g g
    // still goes to the top.
    ed.set_evil(true);
    for (key, command) in [
        ("q", "quit-window"),
        ("g r", "revert-buffer"),
        ("g g", "evil-goto-first-line"),
    ] {
        assert_eq!(
            binding(&ed, key).as_deref(),
            Some(command),
            "{key} in normal state"
        );
    }
    // A plain buffer has none of these.
    let plain = ed.create_buffer("plain");
    ed.switch_to_buffer(plain).unwrap();
    assert_ne!(binding(&ed, "q").as_deref(), Some("quit-window"));
}

// spec: input/keymaps#R17, input/keymaps#R29
#[test]
fn a_modes_state_layers_are_on_with_it_and_its_own_win_over_its_parents() {
    let mut ed = Editor::new();
    ed.set_evil(true);
    ed.define_lisp_major_mode(
        "toy-mode",
        Some("special-mode"),
        "A toy.",
        "Toy",
        Some("toy-mode-map"),
        edom_core::SourceLoc {
            file: "toy.rkt".into(),
            line: 1,
        },
        None,
        false,
    )
    .unwrap();
    assert!(ed.has_layer("toy-mode-map/normal"));
    ed.bind_key_from_lisp("toy-mode-map/normal", "q", "ignore", None)
        .unwrap();
    let buffer = ed.create_buffer("toy");
    ed.switch_to_buffer(buffer).unwrap();
    ed.set_major_mode(buffer, "toy-mode").unwrap();
    assert_eq!(binding(&ed, "q").as_deref(), Some("ignore"));
    // Only in normal state: in insert state q is typed.
    press(&mut ed, "i");
    assert_ne!(binding(&ed, "q").as_deref(), Some("ignore"));
    press(&mut ed, "ESC");
    // Out of the mode, its layers go.
    ed.set_major_mode(buffer, "fundamental-mode").unwrap();
    assert!(!ed.layer_is_active("toy-mode-map/normal", buffer));
}

/// A derived mode's layers answer before its parent's whatever order the layers were
/// defined in, and the buffer's own layer before both.
// spec: input/keymaps#R29, input/keymaps#R73, input/settings-hooks-modes#R60
// spec: input/keymaps#R17
#[test]
fn a_derived_modes_keys_beat_its_parents_whatever_the_order_of_definition() {
    let mut ed = Editor::new();
    ed.set_evil(false);
    let at = || edom_core::SourceLoc {
        file: "toy.rkt".into(),
        line: 1,
    };
    let package = || Some("toy".to_owned());
    // The buffer and its own layer come first, so every mode layer below is newer.
    let buffer = ed.create_buffer("toy");
    ed.switch_to_buffer(buffer).unwrap();
    // The child's layer is defined before its parent's: the parent is defined without one,
    // then again with one.
    ed.define_lisp_major_mode(
        "toy-parent-mode",
        None,
        "P.",
        "P",
        None,
        at(),
        package(),
        false,
    )
    .unwrap();
    ed.define_lisp_major_mode(
        "toy-child-mode",
        Some("toy-parent-mode"),
        "C.",
        "C",
        Some("toy-child-mode-map"),
        at(),
        package(),
        false,
    )
    .unwrap();
    ed.define_lisp_major_mode(
        "toy-parent-mode",
        None,
        "P.",
        "P",
        Some("toy-parent-mode-map"),
        at(),
        package(),
        false,
    )
    .unwrap();
    ed.bind_key_from_lisp("toy-parent-mode-map", "C-c t", "forward-char", None)
        .unwrap();
    ed.bind_key_from_lisp("toy-child-mode-map", "C-c t", "backward-char", None)
        .unwrap();
    ed.bind_key_from_lisp("toy-parent-mode-map", "C-c p", "forward-char", None)
        .unwrap();
    ed.set_major_mode(buffer, "toy-child-mode").unwrap();
    assert!(ed.layer_is_active("toy-parent-mode-map", buffer));
    assert_eq!(binding(&ed, "C-c t").as_deref(), Some("backward-char"));
    // What only the parent binds still answers.
    assert_eq!(binding(&ed, "C-c p").as_deref(), Some("forward-char"));
    // The buffer's own layer, older than both, answers before them.
    let own = edom_core::buffer_layer(buffer);
    ed.bind_key_from_lisp(&own, "C-c t", "ignore", None)
        .unwrap();
    assert_eq!(binding(&ed, "C-c t").as_deref(), Some("ignore"));
}

// ----- describe-symbol -------------------------------------------------------------------------

#[test]
fn describe_symbol_shows_a_command_and_its_setting_both() {
    let mut ed = Editor::new();
    // auto-fill-mode is a command and a setting (a minor mode).
    ed.run_command_with_args(
        "describe-symbol",
        None,
        vec![Value::Str("auto-fill-mode".into())],
    );
    let help = ed.help_text().expect("*Help*");
    assert!(
        help.contains("auto-fill-mode is a native command"),
        "{help}"
    );
    assert!(
        help.contains("─".repeat(20).as_str()),
        "a rule between: {help}"
    );
    let rule = help.find('─').unwrap();
    assert!(
        help[rule..].contains("auto-fill-mode"),
        "the setting after the rule: {help}"
    );
}

// ----- the region and the readers ---------------------------------------------------------------

// spec: input/emacs-editing#R12
#[test]
fn the_region_is_the_visual_selection() {
    let mut ed = Editor::new();
    let buffer = ed.current_buffer();
    type_text(&mut ed, "hello world");
    ed.set_evil(true);
    ed.set_point(buffer, 0).unwrap();
    assert_eq!(ed.query(buffer, &Query::Region).unwrap(), Value::nil());
    press(&mut ed, "v e");
    assert_eq!(
        ed.query(buffer, &Query::Region).unwrap(),
        Value::List(vec![Value::Int(0), Value::Int(5)])
    );
}

// spec: input/minibuffer#R45
#[test]
fn a_char_read_answers_with_the_first_character_typed() {
    let mut ed = Editor::new();
    ed.lisp_read(
        7,
        LispRead {
            prompt: "Key: ".into(),
            kind: Some("char".into()),
            ..LispRead::default()
        },
    )
    .unwrap();
    type_text(&mut ed, "x");
    assert!(ed.minibuffer().is_none(), "the one key answers");
    assert_eq!(ed.take_lisp_answers(), vec![(7, Ok("x".to_owned()))]);
}

// spec: input/minibuffer#R30, input/minibuffer#R43
#[test]
fn a_secret_read_keeps_no_history() {
    let mut ed = Editor::new();
    ed.lisp_read(
        3,
        LispRead {
            prompt: "Password: ".into(),
            history: Some("passwords".into()),
            kind: Some("secret".into()),
            ..LispRead::default()
        },
    )
    .unwrap();
    type_text(&mut ed, "hunter2");
    press(&mut ed, "RET");
    assert_eq!(ed.take_lisp_answers(), vec![(3, Ok("hunter2".to_owned()))]);
    assert!(ed.prompt_history("passwords").is_empty());
}

// spec: input/minibuffer#R44
#[test]
fn a_file_read_completes_paths_answers_absolute_ones_and_asks_again_without_a_match() {
    let fs = MemFs::new();
    fs.add_file("/work/notes.txt", "x");
    fs.add_dir("/work/sub");
    let mut ed = Editor::new();
    ed.set_file_system(std::sync::Arc::new(fs));
    let read = LispRead {
        prompt: "File: ".into(),
        dir: Some("/work".into()),
        default: Some("notes.txt".into()),
        require_match: true,
        kind: Some("file".into()),
        ..LispRead::default()
    };
    ed.lisp_read(1, read.clone()).unwrap();
    let input = |ed: &Editor| {
        let b = ed.minibuffer().unwrap().buffer();
        ed.buffer(b).unwrap().text()
    };
    assert_eq!(input(&ed), "/work/");
    // Left as it started: the default, in DIR.
    press(&mut ed, "RET");
    assert_eq!(
        ed.take_lisp_answers(),
        vec![(1, Ok("/work/notes.txt".to_owned()))]
    );
    // A file that is not there is refused, and asked again with what was typed.
    ed.lisp_read(2, read.clone()).unwrap();
    type_text(&mut ed, "nope");
    press(&mut ed, "RET");
    assert!(ed.take_lisp_answers().is_empty());
    assert_eq!(ed.message(), Some("[No match]"));
    assert_eq!(input(&ed), "/work/nope");
    for _ in 0.."nope".len() {
        press(&mut ed, "DEL");
    }
    type_text(&mut ed, "sub");
    // RET on a directory's candidate goes into it, as at any file prompt; RET again takes it.
    press(&mut ed, "RET");
    assert_eq!(input(&ed), "/work/sub/");
    press(&mut ed, "RET");
    assert_eq!(
        ed.take_lisp_answers(),
        vec![(2, Ok("/work/sub".to_owned()))]
    );
    // A directory read refuses a file.
    ed.lisp_read(
        4,
        LispRead {
            kind: Some("directory".into()),
            default: None,
            ..read
        },
    )
    .unwrap();
    type_text(&mut ed, "notes.txt");
    press(&mut ed, "RET");
    assert!(ed.take_lisp_answers().is_empty());
    assert!(ed.minibuffer().is_some());
}

// spec: input/minibuffer#R78, input/minibuffer#R79
#[test]
fn a_lisp_prompt_is_bounded_and_its_text_cleaned() {
    let mut ed = Editor::new();
    let many = LispRead {
        prompt: "Pick: ".into(),
        candidates: (0..100_001).map(|n| (n.to_string(), None)).collect(),
        ..LispRead::default()
    };
    let error = ed.lisp_read(1, many).unwrap_err();
    assert_eq!(error.kind, "bad-input");
    assert_eq!(error.message, "a prompt takes at most 100000 candidates");
    assert!(ed.minibuffer().is_none());
    let read = LispRead {
        prompt: format!("Pick\u{202E}\u{1b}[2J: {}", "p".repeat(600)),
        candidates: vec![("c".repeat(5000), Some(format!("note\n{}", "n".repeat(300))))],
        ..LispRead::default()
    };
    ed.lisp_read(2, read).unwrap();
    let active = ed.minibuffer().unwrap();
    assert!(
        active.prompt().starts_with("Pick[2J: "),
        "{:?}",
        active.prompt()
    );
    assert_eq!(active.prompt().chars().count(), 500);
}

// spec: input/minibuffer#R81, input/minibuffer#R82
#[test]
fn the_input_is_at_most_64_kib_and_a_long_answer_kept_in_no_history() {
    let mut ed = Editor::new();
    ed.lisp_read(
        1,
        LispRead {
            prompt: "Text: ".into(),
            history: Some("texts".into()),
            ..LispRead::default()
        },
    )
    .unwrap();
    let minibuffer = ed.minibuffer().unwrap().buffer();
    let error = ed
        .edit(minibuffer, edom_core::TxnSource::User, None, |rec| {
            rec.insert(0, &"x".repeat(70_000))
        })
        .unwrap_err();
    assert_eq!(error.kind, "bad-input");
    assert_eq!(ed.buffer(minibuffer).unwrap().text(), "");
    let long = "y".repeat(5000);
    type_text(&mut ed, &long);
    press(&mut ed, "RET");
    let answers = ed.take_lisp_answers();
    assert_eq!(answers.len(), 1);
    assert!(
        ed.prompt_history("texts").is_empty(),
        "an answer of 5000 characters"
    );
}
