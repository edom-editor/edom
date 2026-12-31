//! `*Help*` and `list-settings` (decision 0055): the describe commands write to a read-only
//! help buffer in another window, whose links `RET` follows and which `q` quits;
//! `describe-key-briefly` answers in one line; `*Settings*` sets a setting for the session
//! and copies its `setopt` form.

use edom_core::{Editor, KeyChord, KeyOutcome, KeySeq, Value, HELP_BUFFER, SETTINGS_BUFFER};

fn keys(ed: &mut Editor, seq: &str) -> KeyOutcome {
    let seq: KeySeq = seq.parse().unwrap();
    let mut last = KeyOutcome::Pending;
    for chord in seq.chords() {
        last = ed.handle_key(*chord);
    }
    last
}

fn type_str(ed: &mut Editor, text: &str) {
    for c in text.chars() {
        ed.handle_key(KeyChord::char(c));
    }
}

/// Put point of `buffer` at the start of the first line holding `text`.
fn point_at(ed: &mut Editor, buffer: u64, text: &str) {
    let all = ed.buffer(buffer).unwrap().text();
    let at = all
        .find(text)
        .unwrap_or_else(|| panic!("{text:?} in {all}"));
    let chars = all[..at].chars().count();
    ed.set_point(buffer, chars).unwrap();
}

// spec: input/keymaps#R50, input/keymaps#R51
#[test]
fn describe_key_shows_help_in_another_window_whose_links_are_followed_and_q_quits() {
    let mut ed = Editor::new();
    let start = ed.current_buffer();
    keys(&mut ed, "C-h k C-f");
    assert_eq!(
        ed.message(),
        None,
        "the answer is in *Help*, not the echo area"
    );
    let help = ed.help_text().unwrap();
    for part in [
        "C-f runs the command forward-char (effect: local), bound in global-map",
        "Command: forward-char\n",
        "Effect: local\n",
        "Source: core/src/",
    ] {
        assert!(help.contains(part), "{part:?} in {help}");
    }
    // Another window shows it; the selected one stays.
    assert_eq!(ed.window_count(), 2);
    assert_eq!(ed.current_buffer(), start);
    let help_buffer = ed.find_buffer(HELP_BUFFER).unwrap();
    assert!(ed.buffer(help_buffer).unwrap().is_read_only());

    // In *Help*: RET on the command describes it.
    keys(&mut ed, "C-x o");
    assert_eq!(ed.current_buffer(), help_buffer);
    point_at(&mut ed, help_buffer, "Command: ");
    keys(&mut ed, "RET");
    assert!(ed
        .help_text()
        .unwrap()
        .starts_with("forward-char is a native command (effect: local)"));
    assert_eq!(ed.window_count(), 2, "the same window shows it again");
    // RET on the source opens the file at its line, in the other window.
    point_at(&mut ed, help_buffer, "Source: ");
    keys(&mut ed, "RET");
    let file = ed.buffer_file(ed.current_buffer()).unwrap().to_owned();
    assert!(file.ends_with("core/src/editor.rs"), "{file:?}");
    assert!(ed.text()[..].contains("forward-char"));

    // q in *Help* deletes the window made for it.
    let window = ed
        .windows()
        .into_iter()
        .find(|w| ed.window_buffer(*w) == Some(help_buffer))
        .unwrap();
    ed.select_window(window).unwrap();
    keys(&mut ed, "q");
    assert_eq!(ed.window_count(), 1);
}

// spec: input/keymaps#R52
#[test]
fn describe_key_briefly_answers_in_one_line() {
    let mut ed = Editor::new();
    assert_eq!(
        keys(&mut ed, "C-h c C-f"),
        KeyOutcome::Ran {
            command: "describe-key-briefly".into()
        }
    );
    assert_eq!(ed.message(), Some("C-f runs the command forward-char"));
    assert_eq!(ed.help_text(), None);
    assert_eq!(ed.window_count(), 1);
    keys(&mut ed, "C-h c <f9>");
    assert_eq!(ed.message(), Some("<f9> is undefined"));
}

#[test]
fn help_window_select_selects_the_help_window() {
    let mut ed = Editor::new();
    ed.set_setting("help-window-select", Value::Bool(true))
        .unwrap();
    keys(&mut ed, "C-h f");
    type_str(&mut ed, "forward-char");
    keys(&mut ed, "RET");
    assert_eq!(ed.current_buffer(), ed.find_buffer(HELP_BUFFER).unwrap());
    keys(&mut ed, "q");
    assert_eq!(ed.window_count(), 1);
}

// spec: input/keymaps#R56, input/keymaps#R75
#[test]
fn describe_mode_lists_the_layers() {
    let mut ed = Editor::new();
    keys(&mut ed, "C-h m");
    let help = ed.help_text().unwrap();
    assert!(help.contains("Keys from the keymaps"), "{help}");
}

/// describe-mode lists the layers lookup consults in the current input state: a mode's
/// normal-state layer in normal state, not its insert-state one.
// spec: input/keymaps#R56, input/keymaps#R75
#[test]
fn describe_mode_lists_the_layers_of_the_current_state_only() {
    let mut ed = Editor::new();
    ed.set_evil(true);
    ed.define_lisp_major_mode(
        "toy-mode",
        None,
        "A toy.",
        "Toy",
        Some("toy-layer"),
        edom_core::SourceLoc {
            file: "toy.rkt".into(),
            line: 1,
        },
        Some("toy".to_owned()),
        false,
    )
    .unwrap();
    ed.bind_key_from_lisp("toy-layer/normal", "q", "ignore", None)
        .unwrap();
    ed.bind_key_from_lisp("toy-layer/insert", "C-q", "ignore", None)
        .unwrap();
    let buffer = ed.create_buffer("toy");
    ed.switch_to_buffer(buffer).unwrap();
    ed.set_major_mode(buffer, "toy-mode").unwrap();
    let described = ed.describe_mode_page(buffer);
    let page = described.text();
    let normal = ed.layer_display_name("toy-layer/normal");
    let insert = ed.layer_display_name("toy-layer/insert");
    assert!(page.contains(&normal), "{page}");
    assert!(!page.contains(&insert), "{page}");
}

// spec: input/settings-hooks-modes#R9
#[test]
fn list_settings_sets_for_the_session_and_copies_the_setopt_form() {
    let mut ed = Editor::new();
    ed.run_command("list-settings", None);
    let list = ed.find_buffer(SETTINGS_BUFFER).unwrap();
    assert_eq!(ed.current_buffer(), list);
    let text = ed.settings_list_text().unwrap();
    assert!(text.contains("\nedom\n  "), "{text}");
    assert!(text.contains("fill-column"), "{text}");
    assert!(text.contains("The column lines are filled at"), "{text}");
    // Package settings come after the core's, by package.
    assert!(text.find("\nedom\n").unwrap() < text.find("\nenvrc\n").unwrap_or(usize::MAX));

    // RET reads a new value, typed, and sets it as a command for the session.
    point_at(&mut ed, list, "  fill-column ");
    keys(&mut ed, "RET");
    assert_eq!(ed.minibuffer().unwrap().prompt(), "Set fill-column (int): ");
    keys(&mut ed, "C-a C-k");
    type_str(&mut ed, "72");
    keys(&mut ed, "RET");
    assert_eq!(ed.setting_value("fill-column"), Some(Value::Int(72)));
    assert_eq!(
        ed.setting_origin("", "fill-column"),
        Some(edom_core::SettingOrigin::Command)
    );
    assert!(ed.settings_list_text().unwrap().contains("= 72"));
    assert_eq!(ed.current_buffer(), list);

    // A value of the wrong type is refused, and the value stays.
    point_at(&mut ed, list, "  fill-column ");
    keys(&mut ed, "RET");
    keys(&mut ed, "C-a C-k");
    type_str(&mut ed, "\"wide\"");
    keys(&mut ed, "RET");
    assert_eq!(ed.setting_value("fill-column"), Some(Value::Int(72)));
    keys(&mut ed, "C-g");

    // w copies the form for the init files; nothing is written.
    point_at(&mut ed, list, "  fill-column ");
    keys(&mut ed, "w");
    assert_eq!(
        ed.kill_ring().last().map(String::as_str),
        Some("(setopt fill-column 72)")
    );
    point_at(&mut ed, list, "  theme-cycle ");
    keys(&mut ed, "w");
    assert!(ed
        .kill_ring()
        .last()
        .unwrap()
        .starts_with("(setopt theme-cycle '(\""));
}

// spec: input/settings-hooks-modes#R92
#[test]
fn customize_set_variable_reads_a_name_then_a_value_from_anywhere() {
    let mut ed = Editor::new();
    let start = ed.current_buffer();
    keys(&mut ed, "M-x");
    type_str(&mut ed, "customize-set-variable");
    keys(&mut ed, "RET");
    assert_eq!(ed.minibuffer().unwrap().prompt(), "Set setting: ");
    type_str(&mut ed, "fill-column");
    keys(&mut ed, "RET");
    // The value prompt is the one *Settings* opens: typed, with the value now to edit.
    assert_eq!(ed.minibuffer().unwrap().prompt(), "Set fill-column (int): ");
    keys(&mut ed, "C-a C-k");
    type_str(&mut ed, "66");
    keys(&mut ed, "RET");
    assert_eq!(ed.setting_value("fill-column"), Some(Value::Int(66)));
    assert_eq!(
        ed.setting_origin("", "fill-column"),
        Some(edom_core::SettingOrigin::Command)
    );
    assert_eq!(ed.current_buffer(), start);
    assert!(ed.minibuffer().is_none());

    // A boolean offers its two values; set-variable is the same command.
    keys(&mut ed, "M-x");
    type_str(&mut ed, "set-variable");
    keys(&mut ed, "RET");
    type_str(&mut ed, "help-window-select");
    keys(&mut ed, "RET");
    type_str(&mut ed, "#t");
    keys(&mut ed, "RET");
    assert_eq!(
        ed.setting_value("help-window-select"),
        Some(Value::Bool(true))
    );

    // A name that is no setting is not accepted.
    keys(&mut ed, "M-x");
    type_str(&mut ed, "customize-set-variable");
    keys(&mut ed, "RET");
    type_str(&mut ed, "no-such-setting-at-all");
    keys(&mut ed, "RET");
    assert_eq!(ed.minibuffer().unwrap().prompt(), "Set setting: ");
    keys(&mut ed, "C-g");

    // From Lisp, with the name and the value: set at once, checked against the type.
    ed.run_command_with_args(
        "customize-set-variable",
        None,
        vec![Value::Str("fill-column".into()), Value::Int(80)],
    );
    assert_eq!(ed.setting_value("fill-column"), Some(Value::Int(80)));
    ed.run_command_with_args(
        "customize-set-variable",
        None,
        vec![Value::Str("fill-column".into()), Value::Str("wide".into())],
    );
    assert_eq!(ed.setting_value("fill-column"), Some(Value::Int(80)));
}

// spec: input/settings-hooks-modes#R92
#[test]
fn customize_variable_shows_settings_at_the_line_of_the_setting() {
    let mut ed = Editor::new();
    ed.run_command_with_args(
        "customize-variable",
        None,
        vec![Value::Str("fill-column".into())],
    );
    let list = ed.find_buffer(SETTINGS_BUFFER).unwrap();
    assert_eq!(ed.current_buffer(), list);
    let buffer = ed.buffer(list).unwrap();
    let line = buffer.line_of(buffer.point());
    let text = ed.settings_list_text().unwrap();
    assert!(
        text.lines()
            .nth(line)
            .unwrap()
            .starts_with("  fill-column "),
        "{}",
        text.lines().nth(line).unwrap()
    );
    // RET there sets it, as anywhere in the list.
    keys(&mut ed, "RET");
    assert_eq!(ed.minibuffer().unwrap().prompt(), "Set fill-column (int): ");
    keys(&mut ed, "C-g");
    // customize is list-settings.
    ed.run_command("customize", None);
    assert_eq!(ed.current_buffer(), list);
}

// spec: input/settings-hooks-modes#R20, input/settings-hooks-modes#R27
// spec: input/settings-hooks-modes#R28
#[test]
fn describe_variable_shows_a_hook_its_arguments_and_what_runs_on_it() {
    use edom_core::package::LispHook;
    let mut ed = Editor::new();
    ed.lisp_add_hook(LispHook {
        handler: 1,
        event: "after-save-hook".into(),
        function: "note-saved".into(),
        package: Some("init.rkt".into()),
        buffer: None,
    })
    .unwrap();
    ed.run_command_with_args(
        "describe-variable",
        None,
        vec![Value::Str("after-save-hook".into())],
    );
    let text = ed.help_text().expect("*Help*");
    assert!(
        text.starts_with("after-save-hook is a hook of edom."),
        "{text}"
    );
    assert!(text.contains("called with: buffer"), "{text}");
    assert!(text.contains("Value: note-saved (init.rkt)"), "{text}");
    assert!(text.contains("(add-hook 'after-save-hook f)"), "{text}");
    ed.run_command_with_args(
        "describe-variable",
        None,
        vec![Value::Str("background-poll-hook".into())],
    );
    let text = ed.help_text().expect("*Help*");
    assert!(text.contains("Only native packages hear it"), "{text}");
}
