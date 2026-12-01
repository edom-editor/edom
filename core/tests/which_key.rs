//! Which-key: the keys that can come next, driven through `Editor::handle_key`.

use std::collections::BTreeSet;

use edom_core::evil::{EVIL_LEADER_LAYER, EVIL_MOTION_LAYER, EVIL_OPERATOR_LAYER};
use edom_core::{
    buffer_layer, error_kind, CommandSpec, Editor, Effect, Handler, KeyChord, KeyOutcome, KeySeq,
    NamedKey, Op, SourceLoc, TxnSource, WhichKey, WhichKeyEntry, WhichKeySettings, WhichKeyTarget,
    WhichKeyTrigger, DEFAULT_LAYER, DEFAULT_PREFIX_LABEL, GLOBAL_LAYER, WHICH_KEY_MODE,
    WHICH_KEY_SHOW,
};

const TEXT: &str = "one two three\nfour five six\nseven eight nine\n";

fn with_text(evil: bool) -> Editor {
    let mut ed = Editor::new();
    let insert = Op::Insert {
        pos: 0,
        text: TEXT.to_owned(),
    };
    ed.apply_ops(1, &[insert], TxnSource::Native, None).unwrap();
    ed.set_point(1, 5).unwrap();
    ed.set_evil(evil);
    ed
}

fn evil() -> Editor {
    with_text(true)
}

fn emacs() -> Editor {
    with_text(false)
}

/// Evil, with layers above and below the leader that shadow and extend it, a buffer-local
/// binding, and a Lisp command.
fn layered() -> Editor {
    let mut ed = evil();
    ed.define_layer("mode", 320);
    ed.set_layer_enabled("mode", true).unwrap();
    for (layer, key, command) in [
        // Shadows a leader command, and is not defined.
        ("mode", "SPC b d", "mode-kill"),
        // A command above shadows the leader's prefix.
        ("mode", "SPC h", "mode-help"),
        // A prefix above shadows the leader's command, and adds a level.
        ("mode", "SPC x y z", "mode-deep"),
        // Reachable through the leader's prefix though only a lower layer binds it.
        (GLOBAL_LAYER, "SPC b Z", "undo"),
        // Shadowed by the leader.
        (GLOBAL_LAYER, "SPC b l", "redo"),
        (GLOBAL_LAYER, "SPC j j", "lisp-thing"),
        (GLOBAL_LAYER, "C-x ESC", "redo"),
    ] {
        ed.bind_key_str(layer, key, command).unwrap();
    }
    ed.bind_key_str(&buffer_layer(1), "C-x y", "yank").unwrap();
    ed.define_command_with(
        CommandSpec {
            name: "lisp-thing".to_owned(),
            effect: Effect::External,
            doc: "Do a thing in Lisp.\nAt length.".to_owned(),
            source: SourceLoc {
                file: "lisp/examples/commands.rkt".to_owned(),
                line: 1,
            },
        },
        Handler::Remote,
    );
    ed
}

fn seq(keys: &str) -> KeySeq {
    keys.parse().unwrap()
}

fn feed(ed: &mut Editor, keys: &str) -> KeyOutcome {
    let mut last = KeyOutcome::Pending;
    for chord in seq(keys).chords() {
        last = ed.handle_key(*chord);
    }
    last
}

fn after(setup: fn() -> Editor, prefix: &str) -> Editor {
    let mut ed = setup();
    feed(&mut ed, prefix);
    ed
}

fn entry<'a>(which: &'a WhichKey, key: &str) -> &'a WhichKeyEntry {
    which
        .entries
        .iter()
        .find(|e| e.key_text == key)
        .unwrap_or_else(|| panic!("no entry {key} after {}", which.prefix_text))
}

fn keys_of(which: &WhichKey) -> Vec<&str> {
    which.entries.iter().map(|e| e.key_text.as_str()).collect()
}

/// The command a key ran, whoever implements it and whether or not it succeeded.
fn ran(outcome: &KeyOutcome) -> Option<&str> {
    match outcome {
        KeyOutcome::Ran { command } | KeyOutcome::Failed { command, .. } => Some(command),
        KeyOutcome::Remote(invocation) => Some(&invocation.command),
        KeyOutcome::Pending | KeyOutcome::Unbound(_) => None,
    }
}

/// Every chord bound anywhere in any layer.
fn all_chords(ed: &Editor) -> BTreeSet<KeyChord> {
    ed.layers()
        .iter()
        .flat_map(|layer| ed.layer_bindings(&layer.name).unwrap())
        .flat_map(|(keys, _)| keys.chords().to_vec())
        .collect()
}

/// The number of commands that can be reached from the sequence in progress, found by
/// pressing the keys.
fn reachable(setup: fn() -> Editor, prefix: &str) -> usize {
    let which = after(setup, prefix).which_key().unwrap();
    which
        .entries
        .iter()
        .map(|e| match e.target {
            WhichKeyTarget::Command { .. } => 1,
            WhichKeyTarget::Prefix { .. } => reachable(setup, &format!("{prefix} {}", e.key_text)),
        })
        .sum()
}

/// The contract: after `prefix`, every listed key does what its entry says, and (where the
/// list claims to be complete) no key that is not listed does anything.
fn check(setup: fn() -> Editor, prefix: &str, complete: bool) -> WhichKey {
    let ed = after(setup, prefix);
    let which = ed
        .which_key()
        .unwrap_or_else(|| panic!("nothing after {prefix}"));
    assert!(!which.entries.is_empty(), "{prefix}");
    let pending: Vec<KeyChord> = ed.pending_keys().to_vec();
    for e in &which.entries {
        let at = format!("{prefix} {}", e.key_text);
        let mut ed = after(setup, prefix);
        // What describe-key says about the whole sequence agrees.
        let mut whole = pending.clone();
        whole.push(e.key);
        let described = ed.describe_key(&KeySeq::new(whole).unwrap());
        let outcome = ed.handle_key(e.key);
        match &e.target {
            WhichKeyTarget::Command { name, doc, effect } => {
                assert_eq!(ran(&outcome), Some(name.as_str()), "{at}: {outcome:?}");
                let described = described.unwrap_or_else(|| panic!("{at} is not described"));
                assert_eq!(
                    (&described.command, &described.layer),
                    (name, &e.layer),
                    "{at}"
                );
                let spec = ed.command(name);
                assert_eq!(*effect, spec.map(|s| s.effect), "{at}");
                assert_eq!(
                    doc,
                    spec.map_or("", |s| s.doc.lines().next().unwrap_or("")),
                    "{at}"
                );
                assert!(!doc.contains('\n'));
            }
            WhichKeyTarget::Prefix { bindings, .. } => {
                assert_eq!(outcome, KeyOutcome::Pending, "{at}");
                assert!(described.is_none(), "{at}");
                assert_eq!(*bindings, reachable(setup, &at), "{at}");
                assert!(ed.which_key().is_some(), "{at}");
            }
        }
    }
    if complete {
        let listed: BTreeSet<KeyChord> = which.entries.iter().map(|e| e.key).collect();
        for chord in all_chords(&ed) {
            if listed.contains(&chord) {
                continue;
            }
            let mut ed = after(setup, prefix);
            let outcome = ed.handle_key(chord);
            let fine = match &outcome {
                KeyOutcome::Unbound(_) => true,
                // The help key, which is not a binding of the prefix.
                other if chord == KeyChord::ctrl('h') => ran(other) == Some(WHICH_KEY_SHOW),
                // With evil on, ESC abandons the sequence and is a key of its own.
                _ => ed.evil_enabled() && chord == KeyChord::named(NamedKey::Escape),
            };
            assert!(fine, "{prefix} {chord} is not listed but gave {outcome:?}");
        }
    }
    which
}

// spec: input/keymaps#R63, input/keymaps#R64
#[test]
fn every_listed_key_does_what_its_entry_says() {
    let mut checked = 0;
    for prefix in [
        "SPC", "SPC b", "SPC h", "SPC TAB", "SPC s", "SPC f", "SPC q", "SPC p", "g", "d i", "c a",
        "3 SPC", "2 d i", "v SPC", "v g", // The window maps.
        "C-w", "SPC w", "v C-w",
    ] {
        checked += check(evil, prefix, true).entries.len();
    }
    for prefix in [
        "SPC", "SPC b", "SPC x", "SPC x y", "SPC j", "C-x", "v SPC b",
    ] {
        checked += check(layered, prefix, true).entries.len();
    }
    for prefix in ["C-h", "C-u C-h"] {
        checked += check(emacs, prefix, true).entries.len();
    }
    // After an operator the list is the keys of evil's layers, not every live key.
    for prefix in ["d", "c", "y", "3 d", "d 2"] {
        let which = check(evil, prefix, false);
        checked += which.entries.len();
        assert!(which
            .entries
            .iter()
            .all(|e| [EVIL_OPERATOR_LAYER, EVIL_MOTION_LAYER].contains(&e.layer.as_str())));
    }
    assert!(checked > 150, "{checked}");
}

// spec: input/keymaps#R63, input/keymaps#R64
#[test]
fn shadowing_is_the_lookups() {
    let ed = after(layered, "SPC");
    let which = ed.which_key().unwrap();
    // A command above the leader's prefix: the prefix is gone.
    let h = entry(&which, "h");
    assert_eq!(h.layer, "mode");
    assert_eq!(
        h.target,
        WhichKeyTarget::Command {
            name: "mode-help".to_owned(),
            doc: String::new(),
            effect: None,
        }
    );
    assert_eq!(h.description(), "mode-help");
    // A prefix above the leader's command.
    let x = entry(&which, "x");
    assert_eq!(
        (x.layer.as_str(), &x.target),
        (
            "mode",
            &WhichKeyTarget::Prefix {
                label: DEFAULT_PREFIX_LABEL.to_owned(),
                named: false,
                bindings: 1,
            }
        )
    );
    // A prefix only `global` has is listed with the leader's.
    let j = entry(&which, "j");
    assert_eq!(j.layer, GLOBAL_LAYER);
    assert!(j.is_prefix());

    let which = after(layered, "SPC b").which_key().unwrap();
    assert_eq!(entry(&which, "d").layer, "mode");
    assert_eq!(entry(&which, "Z").layer, GLOBAL_LAYER);
    let l = entry(&which, "l");
    assert_eq!(l.layer, EVIL_LEADER_LAYER);
    assert_eq!(
        l.target,
        WhichKeyTarget::Command {
            name: "evil-switch-to-windows-last-buffer".to_owned(),
            doc: "Switch to the buffer the selected window showed before this one, or else to the buffer that was current before this one in the current workspace."
                .to_owned(),
            effect: Some(Effect::Local),
        }
    );
    let which = after(layered, "SPC j").which_key().unwrap();
    let j = entry(&which, "j");
    assert_eq!(j.description(), "Do a thing in Lisp.");
    assert!(matches!(
        j.target,
        WhichKeyTarget::Command {
            effect: Some(Effect::External),
            ..
        }
    ));

    // The buffer's own layer takes part, and ESC after a prefix is unreachable with evil on.
    let which = after(layered, "C-x").which_key().unwrap();
    assert_eq!(entry(&which, "y").layer, buffer_layer(1));
    assert!(!keys_of(&which).contains(&"ESC"));
    let mut ed = layered();
    ed.set_evil(false);
    feed(&mut ed, "C-x");
    assert!(keys_of(&ed.which_key().unwrap()).contains(&"ESC"));
}

// spec: input/keymaps#R43
#[test]
fn the_leader_groups_have_edoms_names() {
    let which = after(evil, "SPC").which_key().unwrap();
    assert_eq!(which.prefix_text, "SPC");
    assert_eq!(which.prefix, seq("SPC").chords());
    assert_eq!(which.label, None);
    assert_eq!((which.operator, which.describing), (None, false));
    // edom's own names (decision 0035); an init file renames them.
    for (key, label) in [
        ("b", "buffer"),
        ("h", "help"),
        ("s", "search"),
        ("f", "file"),
        ("TAB", "workspace"),
        ("q", "quit"),
    ] {
        let e = entry(&which, key);
        assert_eq!(e.layer, EVIL_LEADER_LAYER);
        assert_eq!(e.description(), label);
        assert!(
            matches!(&e.target, WhichKeyTarget::Prefix { named: true, bindings, .. } if *bindings > 0)
        );
    }
    // A group nobody names.
    let mut ed = evil();
    ed.bind_key_str(EVIL_LEADER_LAYER, "SPC o x", "undo")
        .unwrap();
    feed(&mut ed, "SPC");
    let unnamed = ed.which_key().unwrap();
    assert_eq!(entry(&unnamed, "o").description(), DEFAULT_PREFIX_LABEL);
    let buffers = after(evil, "SPC b").which_key().unwrap();
    assert_eq!(buffers.prefix_text, "SPC b");
    assert_eq!(buffers.label.as_deref(), Some("buffer"));
    let WhichKeyTarget::Prefix { bindings, .. } = entry(&which, "b").target else {
        panic!("SPC b is a prefix");
    };
    assert_eq!(bindings, buffers.entries.len());
    let below = |ed: &Editor, prefix: &str| {
        ed.layer_bindings(EVIL_LEADER_LAYER)
            .unwrap()
            .iter()
            .filter(|(keys, _)| keys.to_string().starts_with(prefix))
            .count()
    };
    let ed = evil();
    assert_eq!(bindings, below(&ed, "SPC b "));
    // A group that has no bindings yet is named when it gets one.
    let mut ed = evil();
    ed.label_key_from_lisp(EVIL_LEADER_LAYER, "SPC r", Some("Notes"))
        .unwrap();
    ed.label_key_from_lisp(EVIL_LEADER_LAYER, "SPC r q", Some("Query"))
        .unwrap();
    assert_eq!(
        ed.prefix_label(EVIL_LEADER_LAYER, &seq("SPC r q")),
        Some("Query")
    );
    ed.bind_key_str(EVIL_LEADER_LAYER, "SPC r q t", "undo")
        .unwrap();
    feed(&mut ed, "SPC r");
    let notes = ed.which_key().unwrap();
    assert_eq!(notes.label.as_deref(), Some("Notes"));
    assert_eq!(entry(&notes, "q").description(), "Query");
}

// spec: input/keymaps#R63, input/keymaps#R64
#[test]
fn prefixes_can_be_named_from_native_code() {
    let mut ed = emacs();
    ed.bind_key_str(GLOBAL_LAYER, "C-x 4 f", "find-file")
        .unwrap();
    assert_eq!(ed.prefix_label(GLOBAL_LAYER, &seq("C-x 4")), None);
    feed(&mut ed, "C-x");
    assert_eq!(
        entry(&ed.which_key().unwrap(), "4").description(),
        DEFAULT_PREFIX_LABEL
    );
    ed.set_prefix_label_str(GLOBAL_LAYER, "C-x 4", "other window")
        .unwrap();
    ed.set_prefix_label(GLOBAL_LAYER, &seq("C-x"), Some("ctl-x"))
        .unwrap();
    let which = ed.which_key().unwrap();
    assert_eq!(which.label.as_deref(), Some("ctl-x"));
    assert_eq!(
        entry(&which, "4").target,
        WhichKeyTarget::Prefix {
            label: "other window".to_owned(),
            named: true,
            // C-x 4 f, C-x 4 C-f, C-x 4 b and C-x 4 p f.
            bindings: 4,
        }
    );
    // Of two active layers that name a prefix, the one lookup prefers names it.
    ed.set_prefix_label_str(&buffer_layer(1), "C-x 4", "here")
        .unwrap();
    assert_eq!(entry(&ed.which_key().unwrap(), "4").description(), "here");
    ed.set_prefix_label(&buffer_layer(1), &seq("C-x 4"), None)
        .unwrap();
    assert_eq!(
        entry(&ed.which_key().unwrap(), "4").description(),
        "other window"
    );
    assert_eq!(
        ed.set_prefix_label_str("nope", "C-x", "x")
            .unwrap_err()
            .kind,
        error_kind::UNKNOWN_LAYER
    );
    assert_eq!(
        ed.set_prefix_label_str(GLOBAL_LAYER, "C-", "x")
            .unwrap_err()
            .kind,
        error_kind::BAD_KEY
    );
    assert_eq!(ed.prefix_label("nope", &seq("C-x")), None);
}

// spec: input/keymaps#R65
#[test]
fn entries_are_in_which_keys_key_order() {
    let mut ed = emacs();
    for key in [
        "a", "B", "1", "TAB", "SPC", "RET", "ESC", "DEL", "C-a", "M-a", "C-B", "<f10>", "<f2>",
        "<left>", "z", "-", "C-<f1>", "C-RET",
    ] {
        ed.bind_key_str(GLOBAL_LAYER, &format!("C-c {key}"), "undo")
            .unwrap();
    }
    feed(&mut ed, "C-c");
    let which = ed.which_key().unwrap();
    assert_eq!(
        keys_of(&which),
        [
            "DEL", "ESC", "RET", "SPC", "TAB", "-", "1", "B", "a", "z", "<f2>", "<f10>", "C-RET",
            "C-B", "C-a", "C-<f1>", "M-a", "<left>",
        ]
    );
    // Paging is a window on the entries.
    assert_eq!(which.entries.len(), 18);
    assert_eq!(which.page(0, 5), &which.entries[..5]);
    assert_eq!(which.page(15, 5), &which.entries[15..]);
    assert!(which.page(18, 5).is_empty() && which.page(99, usize::MAX).is_empty());
}

// spec: input/keymaps#R66
#[test]
fn typing_computes_nothing_and_leaves_the_generation_alone() {
    for evil_on in [false, true] {
        let mut ed = with_text(evil_on);
        let before = ed.which_key_status();
        assert_eq!(before.trigger, WhichKeyTrigger::Never);
        if evil_on {
            // Motions, a count, a find, an edit, then insert state.
            feed(&mut ed, "j w 3 l f e x i");
        }
        for c in "the quick brown fox\n".chars() {
            ed.handle_key(KeyChord::char(c));
        }
        feed(&mut ed, "DEL C-a C-e");
        assert!(ed.text().contains("the quick brown fo"));
        assert_eq!(ed.which_key_status(), before);
        assert_eq!(ed.which_key_computations(), 0);
        // Asking when nothing is in progress computes nothing either.
        assert_eq!(ed.which_key(), None);
        assert_eq!(ed.which_key_computations(), 0);
    }
    // A sequence in progress computes only when asked, once per question.
    let mut ed = evil();
    feed(&mut ed, "SPC b");
    assert_eq!(ed.which_key_computations(), 0);
    ed.which_key().unwrap();
    assert_eq!(ed.which_key_computations(), 1);
    feed(&mut ed, "]");
    assert_eq!(ed.which_key_computations(), 1);
}

// spec: input/keymaps#R60, input/keymaps#R61, input/keymaps#R62
#[test]
fn the_generation_changes_with_the_sequence() {
    let mut ed = evil();
    let delay = WhichKeyTrigger::AfterMs(300);
    assert_eq!(ed.which_key_settings(), WhichKeySettings::default());
    assert_eq!(
        ed.which_key_settings(),
        WhichKeySettings {
            enabled: true,
            idle_delay_ms: 300,
            show_operator_state: true,
        }
    );
    let mut seen = vec![ed.which_key_status().generation];
    let mut step = |ed: &mut Editor, keys: &str, changes: bool, trigger: WhichKeyTrigger| {
        feed(ed, keys);
        let status = ed.which_key_status();
        let last = *seen.last().unwrap();
        assert_eq!(status.generation != last, changes, "{keys}");
        assert!(status.generation >= last, "{keys}");
        assert_eq!(status.trigger, trigger, "{keys}");
        assert_eq!(
            ed.which_key().is_some(),
            trigger != WhichKeyTrigger::Never,
            "{keys}"
        );
        seen.push(status.generation);
    };
    step(&mut ed, "j", false, WhichKeyTrigger::Never);
    step(&mut ed, "SPC", true, delay);
    step(&mut ed, "b", true, delay);
    step(&mut ed, "]", true, WhichKeyTrigger::Never);
    step(&mut ed, "k", false, WhichKeyTrigger::Never);
    // An unbound key ends a sequence too.
    step(&mut ed, "SPC", true, delay);
    step(&mut ed, "C-t", true, WhichKeyTrigger::Never);
    // So does ESC.
    step(&mut ed, "g", true, delay);
    step(&mut ed, "ESC", true, WhichKeyTrigger::Never);
    // A count alone is not a sequence: any key may follow. With a prefix it is shown.
    step(&mut ed, "3", false, WhichKeyTrigger::Never);
    step(&mut ed, "SPC", true, delay);
    assert_eq!(ed.which_key().unwrap().prefix_text, "3 SPC");
    step(&mut ed, "ESC", true, WhichKeyTrigger::Never);
    // An operator waits for keys; the character of a find is not a key sequence.
    step(&mut ed, "d", true, delay);
    let which = ed.which_key().unwrap();
    assert_eq!(
        (which.prefix_text.as_str(), which.operator, &which.label),
        ("d", Some("evil-delete"), &None)
    );
    assert_eq!(entry(&which, "w").layer, EVIL_MOTION_LAYER);
    assert_eq!(entry(&which, "i").layer, EVIL_OPERATOR_LAYER);
    assert!(entry(&which, "i").is_prefix());
    step(&mut ed, "2", true, delay);
    assert_eq!(ed.which_key().unwrap().prefix_text, "d 2");
    step(&mut ed, "i", true, delay);
    let which = ed.which_key().unwrap();
    assert_eq!(which.prefix_text, "d 2 i");
    assert_eq!(which.prefix, seq("d 2 i").chords());
    assert!(which
        .entries
        .iter()
        .all(|e| e.layer == EVIL_OPERATOR_LAYER && !e.is_prefix()));
    step(&mut ed, "w", true, WhichKeyTrigger::Never);
    step(&mut ed, "d", true, delay);
    step(&mut ed, "f", true, WhichKeyTrigger::Never);
    step(&mut ed, "e", false, WhichKeyTrigger::Never);
    step(&mut ed, "f", false, WhichKeyTrigger::Never);
    step(&mut ed, "e", false, WhichKeyTrigger::Never);
    // Turning evil off in the middle of an operator ends the sequence.
    step(&mut ed, "d", true, delay);
    let before = ed.which_key_status().generation;
    ed.set_evil(false);
    assert_ne!(ed.which_key_status().generation, before);
    assert_eq!(ed.which_key_status().trigger, WhichKeyTrigger::Never);
    assert!(seen.windows(2).all(|pair| pair[0] <= pair[1]));
}

// spec: input/keymaps#R60, input/keymaps#R61, input/keymaps#R62
#[test]
fn settings_are_held_by_the_editor() {
    let mut ed = evil();
    let mut settings = ed.which_key_settings();
    settings.idle_delay_ms = 1000;
    settings.show_operator_state = false;
    let before = ed.which_key_status().generation;
    ed.set_which_key_settings(settings);
    assert_ne!(ed.which_key_status().generation, before);
    assert_eq!(ed.which_key_settings(), settings);
    feed(&mut ed, "SPC");
    assert_eq!(
        ed.which_key_status().trigger,
        WhichKeyTrigger::AfterMs(1000)
    );
    feed(&mut ed, "ESC");
    // Without operator state an operator alone is nothing, and its prefixes still are.
    let before = ed.which_key_status().generation;
    feed(&mut ed, "d");
    assert_eq!(ed.which_key(), None);
    assert_eq!(ed.which_key_status().generation, before);
    feed(&mut ed, "i");
    assert_eq!(ed.which_key().unwrap().prefix_text, "d i");
    feed(&mut ed, "w");
    assert_eq!(ed.which_key_status().trigger, WhichKeyTrigger::Never);

    // The toggle turns the timed panel off; the list can still be asked for.
    let before = ed.which_key_status().generation;
    assert_eq!(
        ran(&ed.run_command(WHICH_KEY_MODE, None)),
        Some(WHICH_KEY_MODE)
    );
    assert!(!ed.which_key_settings().enabled);
    assert_eq!(ed.message(), Some("Which-key off"));
    assert_ne!(ed.which_key_status().generation, before);
    feed(&mut ed, "SPC b");
    assert_eq!(ed.which_key_status().trigger, WhichKeyTrigger::Never);
    assert_eq!(ed.which_key().unwrap().prefix_text, "SPC b");
    feed(&mut ed, "C-h");
    assert_eq!(ed.which_key_status().trigger, WhichKeyTrigger::Now);
    feed(&mut ed, "ESC");
    ed.run_command(WHICH_KEY_MODE, None);
    assert!(ed.which_key_settings().enabled);
    assert_eq!(ed.message(), Some("Which-key on"));
    let spec = ed.command(WHICH_KEY_MODE).unwrap();
    assert_eq!(spec.effect, Effect::Local);
    assert!(spec.source.file.ends_with("which_key.rs"));
}

// spec: input/keymaps#R34, input/keymaps#R60, input/keymaps#R61, input/keymaps#R62
#[test]
fn help_after_a_prefix_shows_the_panel_and_the_sequence_goes_on() {
    let mut ed = layered();
    feed(&mut ed, "2 SPC j");
    let before = ed.which_key_status();
    assert_eq!(before.trigger, WhichKeyTrigger::AfterMs(300));
    let listed = ed.which_key().unwrap();
    assert_eq!(
        ed.handle_key(KeyChord::ctrl('h')),
        KeyOutcome::Ran {
            command: WHICH_KEY_SHOW.to_owned()
        }
    );
    let status = ed.which_key_status();
    assert_ne!(status.generation, before.generation);
    assert_eq!(status.trigger, WhichKeyTrigger::Now);
    // C-h was not part of the sequence.
    assert_eq!(ed.pending_keys(), seq("SPC j").chords());
    assert_eq!(ed.keys_in_progress(), seq("2 SPC j").chords());
    assert_eq!(ed.which_key().unwrap(), listed);
    // The count is still the command's.
    match ed.handle_key(KeyChord::char('j')) {
        KeyOutcome::Remote(invocation) => {
            assert_eq!(invocation.command, "lisp-thing");
            assert_eq!(invocation.prefix_arg, Some(2));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(ed.which_key_status().trigger, WhichKeyTrigger::Never);

    // Asking twice is fine, and the next prefix key waits for the pause again.
    feed(&mut ed, "SPC C-h C-h");
    assert_eq!(ed.which_key_status().trigger, WhichKeyTrigger::Now);
    feed(&mut ed, "b");
    assert_eq!(ed.which_key_status().trigger, WhichKeyTrigger::AfterMs(300));
    feed(&mut ed, "ESC");

    // Inside an operator: the operator stays, and `.` repeats the change without the C-h.
    let mut ed = evil();
    feed(&mut ed, "d i C-h");
    assert_eq!(ed.which_key_status().trigger, WhichKeyTrigger::Now);
    assert_eq!(ed.evil_pending_operator(), Some("evil-delete"));
    assert_eq!(ed.which_key().unwrap().prefix_text, "d i");
    feed(&mut ed, "w");
    assert_eq!(ed.text(), TEXT.replacen("two", "", 1));
    feed(&mut ed, "w .");
    assert_eq!(
        ed.text(),
        TEXT.replacen("two", "", 1).replacen("three", "", 1)
    );

    // A prefix that binds C-h itself keeps its binding.
    let mut ed = emacs();
    ed.bind_key_str(GLOBAL_LAYER, "C-c C-h", "undo").unwrap();
    assert_eq!(ran(&feed(&mut ed, "C-c C-h")), Some("undo"));
    // C-h alone is a prefix; after it, C-h shows what it binds.
    assert_eq!(feed(&mut ed, "C-h"), KeyOutcome::Pending);
    assert_eq!(ran(&feed(&mut ed, "C-h")), Some(WHICH_KEY_SHOW));
    assert_eq!(
        keys_of(&ed.which_key().unwrap()),
        ["c", "e", "f", "k", "m", "o", "v", "w"]
    );
    assert_eq!(ran(&feed(&mut ed, "k")), Some("describe-key"));
    feed(&mut ed, "C-g");
    // Other unbound keys after a prefix are still undefined, and the command says so when
    // nothing is in progress.
    assert!(matches!(feed(&mut ed, "C-c x"), KeyOutcome::Unbound(_)));
    ed.run_command(WHICH_KEY_SHOW, None);
    assert_eq!(ed.message(), Some("No key sequence in progress"));
    assert_eq!(ed.which_key_status().trigger, WhichKeyTrigger::Never);
}

#[test]
fn describe_key_explains_the_help_key_and_lists_while_it_reads() {
    let mut ed = evil();
    let described = ed.describe_key(&seq("SPC b C-h")).unwrap();
    assert_eq!(
        (described.command.as_str(), described.layer.as_str()),
        (WHICH_KEY_SHOW, DEFAULT_LAYER)
    );
    assert_eq!(described.spec.unwrap().effect, Effect::Pure);
    assert_eq!(ed.key_bindings(&seq("SPC b C-h")).len(), 1);
    assert!(ed.describe_key(&seq("SPC C-t")).is_none());
    assert!(ed.describe_key(&seq("j C-h")).is_none());

    // While describe-key reads, the prefix it has read so far is listed like any other.
    feed(&mut ed, "SPC h k");
    assert_eq!(ed.which_key(), None);
    feed(&mut ed, "SPC");
    let which = ed.which_key().unwrap();
    assert!(which.describing);
    assert_eq!(which.prefix_text, "SPC");
    assert_eq!(
        keys_of(&which),
        keys_of(&after(evil, "SPC").which_key().unwrap())
    );
    feed(&mut ed, "b C-h");
    let message = ed.help_text().unwrap();
    assert!(message.contains(WHICH_KEY_SHOW), "{message}");
    assert_eq!(ed.which_key(), None);
    // After an operator, describe-key reads on by evil's rules; nothing is listed.
    feed(&mut ed, "SPC h k d");
    assert_eq!(ed.which_key(), None);
    feed(&mut ed, "w");
    assert!(ed.help_text().unwrap().contains("evil-delete"));
}
