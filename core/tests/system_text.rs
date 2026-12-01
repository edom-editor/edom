//! Text macOS types other than as key events: Dictation, the Character Viewer's emoji,
//! the accent menu of a held letter (spec/input/keymaps.md#R104, #R106 to #R110). What the
//! front end gets from `NSTextInputClient` is driven here with no window: the committed
//! text and the marked text, and the keys the editor hands back are fed as the shell feeds
//! them.

use edom_core::{
    Editor, KeyChord, NamedKey, Op, SystemTextOutcome, TxnSource, SYSTEM_TEXT_REFUSED,
};

/// An editor in evil's normal state whose buffer holds `text`, point at its end.
fn evil(text: &str) -> Editor {
    let mut ed = Editor::new();
    if !text.is_empty() {
        let insert = Op::Insert {
            pos: 0,
            text: text.to_owned(),
        };
        ed.apply_ops(1, &[insert], TxnSource::Native, None).unwrap();
    }
    ed.set_point(1, text.chars().count()).unwrap();
    ed.set_evil(true);
    ed
}

fn text(ed: &Editor) -> String {
    ed.buffer(ed.current_buffer()).unwrap().text()
}

/// Commit `typed` and feed the keys handed back, as the shell does.
fn commit(ed: &mut Editor, typed: &str) -> SystemTextOutcome {
    let outcome = ed.system_text(typed);
    if let SystemTextOutcome::Keys(keys) = &outcome {
        for key in keys {
            ed.handle_key(*key);
        }
    }
    outcome
}

/// In normal state text is never read as commands: an emoji, or dictated "dd", is refused
/// with a word and the buffer is as it was.
// spec: input/keymaps#R104, input/keymaps#R106, input/keymaps#R108
#[test]
fn in_normal_state_system_text_is_refused_not_run() {
    let mut ed = evil("one\ntwo");
    assert!(!ed.system_text_taken());
    assert_eq!(commit(&mut ed, "dd"), SystemTextOutcome::Refused);
    assert_eq!(text(&ed), "one\ntwo");
    assert_eq!(ed.message(), Some(SYSTEM_TEXT_REFUSED));
    assert_eq!(commit(&mut ed, "😀"), SystemTextOutcome::Refused);
    assert_eq!(text(&ed), "one\ntwo");
}

/// In insert state the text is typed: an emoji, an accented letter, a dictated line with
/// its line break; a control character other than a line break or a tab is dropped.
// spec: input/keymaps#R104, input/keymaps#R106, input/keymaps#R107
#[test]
fn in_insert_state_system_text_is_typed() {
    let mut ed = evil("");
    ed.handle_key(KeyChord::char('i'));
    assert!(ed.system_text_taken());
    let SystemTextOutcome::Keys(keys) = commit(&mut ed, "😀 é") else {
        panic!("not typed");
    };
    assert_eq!(
        keys,
        [
            KeyChord::char('😀'),
            KeyChord::named(NamedKey::Space),
            KeyChord::char('é')
        ]
    );
    commit(&mut ed, "\u{7}new line\nnext");
    assert_eq!(text(&ed), "😀 énew line\nnext");
    // The same with evil off, and in a prompt's buffer.
    let mut ed = Editor::new();
    assert!(ed.system_text_taken());
    commit(&mut ed, "naïve");
    assert_eq!(text(&ed), "naïve");
}

/// The accent menu of a held letter: the letter was typed when its key went down, the
/// menu takes it as the marked text, and the accent chosen replaces it.
// spec: input/keymaps#R109
#[test]
fn the_accent_chosen_for_a_held_letter_replaces_the_letter() {
    let mut ed = evil("caf");
    ed.handle_key(KeyChord::char('a'));
    ed.set_point(1, 3).unwrap();
    ed.handle_key(KeyChord::char('e'));
    assert_eq!(text(&ed), "cafe");
    ed.system_preedit("e", Some('e'));
    assert_eq!(ed.system_preedit_text(), Some("e"));
    assert_eq!(ed.message(), Some("Composing: e"));
    ed.system_preedit("", None);
    commit(&mut ed, "é");
    assert_eq!(text(&ed), "café");
    assert_eq!(ed.system_preedit_text(), None);
    assert_ne!(ed.message(), Some("Composing: e"));
}

/// Marked text that does not start over the held letter (dictation, an input method)
/// replaces nothing: the commit is only inserted.
// spec: input/keymaps#R109
#[test]
fn a_composition_not_over_the_held_letter_replaces_nothing() {
    let mut ed = evil("");
    ed.handle_key(KeyChord::char('i'));
    ed.handle_key(KeyChord::char('e'));
    // Nothing held: dictation's words as they are heard.
    ed.system_preedit("hello", None);
    ed.system_preedit("hello world", None);
    assert_eq!(ed.message(), Some("Composing: hello world"));
    commit(&mut ed, "hello world");
    assert_eq!(text(&ed), "ehello world");
    // A held key whose letter is not the one before point.
    ed.system_preedit("a", Some('a'));
    commit(&mut ed, "á");
    assert_eq!(text(&ed), "ehello worldá");
}

/// Commit `typed` and feed the keys handed back as the shell does, asking before each key
/// after the first whether the text may go on (spec/input/keymaps.md#R112).
fn commit_checked(ed: &mut Editor, typed: &str) -> SystemTextOutcome {
    let outcome = ed.system_text(typed);
    if let SystemTextOutcome::Keys(keys) = &outcome {
        for (n, key) in keys.iter().enumerate() {
            if n > 0 && !ed.system_text_may_go_on(keys.len() - n) {
                break;
            }
            ed.handle_key(*key);
        }
        ed.system_text_done();
    }
    outcome
}

/// While a secret is typed the system's text is not taken: no composition is shown, and
/// Dictation or the Character Viewer types nothing into a password prompt
/// (spec/input/keymaps.md D-IME3).
// spec: input/keymaps#R111
#[test]
fn nothing_the_system_types_reaches_a_secret_prompt() {
    use edom_core::{AfterPrompt, Prompt};
    let mut ed = Editor::new();
    assert!(ed.system_text_taken());
    ed.prompt(Prompt::call("Password: ", |_, _| Ok(AfterPrompt::Done)).secret())
        .unwrap();
    assert!(!ed.system_text_taken(), "input methods are off");
    ed.system_preedit("hunter", None);
    assert_eq!(ed.system_preedit_text(), None);
    assert!(!ed.message().unwrap_or_default().contains("hunter"));
    assert_eq!(commit(&mut ed, "hunter2"), SystemTextOutcome::Refused);
    let prompt = ed.minibuffer().unwrap().buffer();
    assert_eq!(ed.buffer(prompt).unwrap().text(), "");
}

/// A dictated line break does not accept a prompt, and keys after the place the text was
/// typed into changed are dropped, saying how many (spec/input/keymaps.md D-IME4).
// spec: input/keymaps#R112
#[test]
fn one_commit_is_typed_into_one_place() {
    use edom_core::{AfterPrompt, Prompt};
    // A prompt: the text up to the line break, then nothing.
    let mut ed = evil("one");
    let accepted = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let seen = accepted.clone();
    ed.prompt(Prompt::call("Name: ", move |_, _| {
        seen.store(true, std::sync::atomic::Ordering::Relaxed);
        Ok(AfterPrompt::Done)
    }))
    .unwrap();
    commit_checked(&mut ed, "foo\nbar");
    assert!(
        !accepted.load(std::sync::atomic::Ordering::Relaxed),
        "the line break accepted the prompt"
    );
    let prompt = ed.minibuffer().unwrap().buffer();
    assert_eq!(ed.buffer(prompt).unwrap().text(), "foo");
    let said = ed.message().unwrap_or_default().to_owned();
    assert!(said.contains("not typed"), "{said}");
    // Insert state left, or another buffer selected, while the keys are typed: the rest
    // is not typed there.
    let mut ed = evil("one");
    ed.handle_key(KeyChord::char('i'));
    let SystemTextOutcome::Keys(keys) = ed.system_text("abc") else {
        panic!("not typed");
    };
    ed.handle_key(keys[0]);
    ed.handle_key(KeyChord::named(NamedKey::Escape));
    assert!(!ed.system_text_may_go_on(2));
    let said = ed.message().unwrap_or_default().to_owned();
    assert!(said.contains("2 characters"), "{said}");
    assert_eq!(text(&ed), "onae");
}

/// With evil off, a buffer whose letters are commands is not typed into: dictated `x` or
/// `k` runs nothing there (spec/input/keymaps.md D-IME5).
// spec: input/keymaps#R113
#[test]
fn system_text_does_not_run_letter_commands() {
    let mut ed = Editor::new();
    let buffer = ed.current_buffer();
    // A mode whose map binds letters, as dired's and magit's do.
    ed.define_layer("letters-mode-map", 100);
    ed.bind_key_str("letters-mode-map", "x", "kill-line")
        .unwrap();
    ed.bind_key_str("letters-mode-map", "k", "kill-line")
        .unwrap();
    ed.set_layer_enabled_in("letters-mode-map", buffer, true)
        .unwrap();
    ed.set_point(buffer, 0).unwrap();
    assert!(!ed.system_text_taken());
    assert_eq!(commit(&mut ed, "kx"), SystemTextOutcome::Refused);
    assert_eq!(ed.message(), Some(SYSTEM_TEXT_REFUSED));
    // A buffer whose letters insert still takes it.
    ed.set_layer_enabled_in("letters-mode-map", buffer, false)
        .unwrap();
    assert!(ed.system_text_taken());
    commit(&mut ed, "kx");
    assert_eq!(text(&ed), "kx");
}

/// Every character of a commit is checked, not only its letters: a mark bound to a
/// command in that buffer refuses the whole commit, and a line break where `RET` runs
/// something else is dropped, saying so (spec/input/keymaps.md D-IME7).
// spec: input/keymaps#R114
#[test]
fn system_text_runs_no_mark_or_line_break_command() {
    let mut ed = Editor::new();
    let buffer = ed.current_buffer();
    // A mode that binds `?` and `RET`, as a package's may, where letters insert.
    ed.define_layer("marks-mode-map", 100);
    ed.bind_key_str("marks-mode-map", "?", "kill-line").unwrap();
    ed.bind_key_str("marks-mode-map", "RET", "kill-line")
        .unwrap();
    ed.set_layer_enabled_in("marks-mode-map", buffer, true)
        .unwrap();
    assert!(ed.system_text_taken());
    assert_eq!(commit(&mut ed, "is it?"), SystemTextOutcome::Refused);
    assert_eq!(text(&ed), "");
    commit(&mut ed, "one\ntwo");
    ed.system_text_done();
    assert_eq!(text(&ed), "onetwo", "the line break ran nothing");
    let said = ed.message().unwrap_or_default().to_owned();
    assert!(said.contains("line break"), "{said}");
    // Where they insert, both are typed.
    ed.set_layer_enabled_in("marks-mode-map", buffer, false)
        .unwrap();
    commit(&mut ed, " ok?\nyes");
    assert_eq!(text(&ed), "onetwo ok?\nyes");
}
