//! edom's own repeat for held keys outside insert state (EV-0017).

use std::time::Duration;

use edom_core::{Editor, KeyChord, KeyRepeat, KeySeq, Value, DEFAULT_KEY_REPEAT};

fn key(ed: &mut Editor, keys: &str) {
    for chord in keys.parse::<KeySeq>().unwrap().chords() {
        ed.handle_key(*chord);
    }
}

// spec: input/keymaps#R70
#[test]
fn edom_repeats_held_keys_outside_insert_state_only() {
    let mut ed = Editor::new();
    ed.set_evil(true);
    let j = KeyChord::char('j');
    assert!(!ed.repeats_held_key(j), "off until set");
    ed.set_key_repeat(Some(DEFAULT_KEY_REPEAT));
    assert!(ed.repeats_held_key(j), "normal state");
    key(&mut ed, "i");
    assert!(
        !ed.repeats_held_key(KeyChord::char('a')),
        "insert state: the system's"
    );
    key(&mut ed, "ESC v");
    assert!(ed.repeats_held_key(j), "visual state");
    key(&mut ed, "ESC M-x");
    assert!(!ed.repeats_held_key(j), "a prompt");
    key(&mut ed, "C-g");
    ed.set_evil(false);
    assert!(!ed.repeats_held_key(j), "without evil");
}

// spec: input/keymaps#R72, input/settings-hooks-modes#R6
#[test]
fn the_setting_comes_from_a_command_and_a_default_does_not_override_it() {
    let mut ed = Editor::new();
    ed.set_evil(true);
    ed.run_command_with_args(
        "set-key-repeat",
        None,
        vec![Value::Int(150), Value::Int(15)],
    );
    assert_eq!(ed.key_repeat(), Some(KeyRepeat::from_millis(150, 15)));
    ed.set_default_key_repeat(Some(DEFAULT_KEY_REPEAT));
    assert_eq!(
        ed.key_repeat(),
        Some(KeyRepeat::from_millis(150, 15)),
        "an init file wins"
    );
    ed.run_command_with_args("set-key-repeat", None, vec![Value::Str("off".to_owned())]);
    assert_eq!(ed.key_repeat(), None);
    ed.set_default_key_repeat(Some(DEFAULT_KEY_REPEAT));
    assert_eq!(ed.key_repeat(), None, "off was chosen");
    // An interval below one 120 Hz frame is raised to it.
    ed.set_key_repeat(Some(KeyRepeat::from_millis(100, 1)));
    assert_eq!(ed.key_repeat().unwrap().interval, Duration::from_millis(8));
    // A fresh editor takes the default.
    let mut fresh = Editor::new();
    fresh.set_default_key_repeat(Some(DEFAULT_KEY_REPEAT));
    assert_eq!(fresh.key_repeat(), Some(DEFAULT_KEY_REPEAT));
}

/// `set-key-repeat` reads numbers given as strings after trimming them; a negative or
/// non-numeric one is refused and the repeat stays.
// spec: input/keymaps#R72, input/keymaps#R76
#[test]
fn set_key_repeat_reads_trimmed_numeric_strings_and_refuses_negative_ones() {
    let mut ed = Editor::new();
    ed.set_evil(true);
    let strs = |a: &str, b: &str| vec![Value::Str(a.to_owned()), Value::Str(b.to_owned())];
    ed.run_command_with_args("set-key-repeat", None, strs(" 180", "20 "));
    assert_eq!(ed.key_repeat(), Some(KeyRepeat::from_millis(180, 20)));
    for (a, b) in [("-5", "20"), ("180", "fast"), ("1.5", "20")] {
        ed.run_command_with_args("set-key-repeat", None, strs(a, b));
        assert_eq!(
            ed.key_repeat(),
            Some(KeyRepeat::from_millis(180, 20)),
            "{a:?} {b:?} is refused"
        );
    }
    ed.run_command_with_args("set-key-repeat", None, vec![Value::Str(" off ".to_owned())]);
    assert_eq!(ed.key_repeat(), None, "off is matched after trimming");
}

/// A key whose press changed the state, opened or closed a prompt or changed the buffer
/// is not repeated (EV-0023): held `V` would toggle visual line state off and on, and the
/// `RET` that ran `:w` would go on moving point down, clearing "Wrote ...".
// spec: input/keymaps#R71
#[test]
fn a_key_that_changed_the_state_or_closed_a_prompt_is_not_repeated() {
    let mut ed = Editor::new();
    ed.set_evil(true);
    ed.set_key_repeat(Some(DEFAULT_KEY_REPEAT));
    ed.handle_key(KeyChord::char('a'));
    ed.handle_key("ESC".parse().unwrap());
    // As the shell asks: the context before the press, the answer after it.
    let press = |ed: &mut Editor, keys: &str| {
        let before = ed.repeat_context();
        let chord: KeyChord = keys.parse().unwrap();
        ed.handle_key(chord);
        ed.held_key_repeat(chord, before)
    };
    assert_eq!(press(&mut ed, "j"), Some(DEFAULT_KEY_REPEAT), "a motion");
    assert_eq!(press(&mut ed, "V"), None, "into visual line state");
    assert_eq!(
        press(&mut ed, "j"),
        Some(DEFAULT_KEY_REPEAT),
        "a motion in it"
    );
    assert_eq!(press(&mut ed, "V"), None, "out of it");
    assert_eq!(press(&mut ed, "C-v"), None, "into visual block");
    assert_eq!(press(&mut ed, "ESC"), None);
    assert_eq!(press(&mut ed, ":"), None, "a prompt opened");
    key(&mut ed, "n o h");
    assert_eq!(press(&mut ed, "RET"), None, "the prompt closed");
    // The context of the first press is what each repeat needs.
    let before = ed.repeat_context();
    key(&mut ed, "j");
    key(&mut ed, "v");
    assert_eq!(ed.held_key_repeat(KeyChord::char('j'), before), None);
}

// spec: input/keymaps#R82, shell/app#R98
#[test]
fn a_delay_or_interval_past_ten_seconds_is_refused() {
    let mut ed = Editor::new();
    ed.set_evil(true);
    ed.set_setting(
        "key-repeat",
        Value::List(vec![Value::Int(180), Value::Int(20)]),
    )
    .unwrap();
    // The ranges `--key-repeat` takes: a delay of 1 to 10,000 ms, an interval of 1 to
    // 1,000 ms; 0 is not raised to a minimum, it is refused.
    for (delay, interval) in [
        (10_001, 20),
        (180, 10_001),
        (180, 1_001),
        (0, 20),
        (180, 0),
        (i64::MAX, 20),
    ] {
        let error = ed
            .set_setting(
                "key-repeat",
                Value::List(vec![Value::Int(delay), Value::Int(interval)]),
            )
            .unwrap_err();
        assert_eq!(error.kind, "bad-input", "{delay} {interval}");
        assert_eq!(ed.key_repeat(), Some(KeyRepeat::from_millis(180, 20)));
    }
    let strs = vec![Value::Str("99999999".into()), Value::Str("20".into())];
    ed.run_command_with_args("set-key-repeat", None, strs);
    assert_eq!(ed.key_repeat(), Some(KeyRepeat::from_millis(180, 20)));
    // At the bound it is taken.
    ed.set_setting(
        "key-repeat",
        Value::List(vec![Value::Int(10_000), Value::Int(1_000)]),
    )
    .unwrap();
    assert_eq!(ed.key_repeat(), Some(KeyRepeat::from_millis(10_000, 1_000)));
}
