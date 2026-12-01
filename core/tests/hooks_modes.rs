//! Hooks and minor modes as Emacs's, in the core (decisions 0121 to 0125): a command runs in
//! a buffer keys do not act on, made current for it; Lisp's post-command-hook does not hear
//! what Lisp runs; a hook names its buffer; a minor mode's body is due when it is toggled,
//! its on and off hooks follow; its keymap has layers for the input states above the major
//! mode's; Emacs's names of keymaps name layers.

use edom_core::package::LispHook;
use edom_core::principal::Principal;
use edom_core::{BindingTarget, Editor, Effect, KeyOutcome, KeySeq, SourceLoc, Value};

fn press(ed: &mut Editor, keys: &str) {
    let keys: KeySeq = keys.parse().unwrap();
    for chord in keys.chords() {
        ed.handle_key(*chord);
    }
}

fn binding(ed: &Editor, key: &str) -> Option<String> {
    let keys: KeySeq = key.parse().unwrap();
    match ed.key_bindings(&keys).into_iter().next()?.target {
        BindingTarget::Command(command) => Some(command),
        _ => None,
    }
}

fn at() -> SourceLoc {
    SourceLoc {
        file: "init.rkt".into(),
        line: 3,
    }
}

fn listen(ed: &mut Editor, event: &str, handler: i64) {
    ed.lisp_add_hook(LispHook {
        handler,
        event: event.into(),
        function: format!("f{handler}"),
        package: None,
        buffer: None,
    })
    .unwrap();
}

/// A Lisp minor mode with layer `layer`, no body.
fn lisp_mode(ed: &mut Editor, name: &str, layer: Option<&str>, body: bool) {
    ed.define_lisp_mode(
        name,
        "A toy.",
        false,
        None,
        layer,
        at(),
        Some("init.rkt".into()),
        body,
        false,
    )
    .unwrap();
}

// spec: input/settings-hooks-modes#R23
#[test]
fn a_command_runs_in_a_buffer_keys_do_not_act_on_and_the_old_one_is_current_again() {
    let mut ed = Editor::new();
    let here = ed.current_buffer();
    let other = ed.create_buffer("other");
    assert_eq!(ed.current_buffer(), here);
    let ran = ed.run_command_for_invoke_as(
        7,
        ("a hook", Effect::External),
        other,
        "display-line-numbers-mode",
        Some(1),
        Vec::new(),
        false,
    );
    assert!(ran.is_ok(), "{ran:?}");
    assert_eq!(ed.mode_on("display-line-numbers-mode", other), Some(true));
    assert_eq!(ed.mode_on("display-line-numbers-mode", here), Some(false));
    assert_eq!(
        ed.current_buffer(),
        here,
        "the buffer keys act on is current again"
    );
    // Not while a prompt is open: the minibuffer stays current.
    ed.run_command("execute-extended-command", None);
    assert!(ed.minibuffer().is_some());
    let refused = ed.run_command_for_invoke_as(
        8,
        ("a hook", Effect::External),
        other,
        "display-line-numbers-mode",
        Some(0),
        Vec::new(),
        false,
    );
    assert_eq!(
        refused.unwrap_err().kind,
        edom_core::error_kind::NOT_CURRENT
    );
}

// spec: input/settings-hooks-modes#R25
#[test]
fn lisp_post_command_hook_hears_the_owners_commands_not_what_lisp_runs() {
    let mut ed = Editor::new();
    listen(&mut ed, "post-command-hook", 1);
    ed.take_lisp_hooks();
    ed.run_command("forward-char", None);
    assert_eq!(ed.take_lisp_hooks().len(), 1, "a command the owner ran");
    let b = ed.current_buffer();
    ed.run_command_for_invoke_as(
        9,
        ("a hook", Effect::External),
        b,
        "forward-char",
        None,
        Vec::new(),
        false,
    )
    .unwrap();
    assert!(
        ed.take_lisp_hooks().is_empty(),
        "a command a Lisp command or a hook runs is part of it"
    );
    ed.lisp_command_ended();
    let calls = ed.take_lisp_hooks();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].event, "post-command-hook");
    assert_eq!(
        calls[0].buffer, b,
        "a hook that names no buffer: the current one"
    );
}

/// `pre-command-hook` runs before each command the owner runs, native handlers first, and
/// not for what a Lisp command or a hook runs.
// spec: input/settings-hooks-modes#R25a
#[test]
fn pre_command_hook_runs_before_the_owners_commands_not_what_lisp_runs() {
    let mut ed = Editor::new();
    listen(&mut ed, "pre-command-hook", 1);
    ed.take_lisp_hooks();
    ed.run_command("forward-char", None);
    let calls = ed.take_lisp_hooks();
    assert_eq!(calls.len(), 1, "a command the owner ran");
    assert_eq!(calls[0].event, "pre-command-hook");
    let b = ed.current_buffer();
    ed.run_command_for_invoke_as(
        9,
        ("a hook", Effect::External),
        b,
        "forward-char",
        None,
        Vec::new(),
        false,
    )
    .unwrap();
    assert!(
        ed.take_lisp_hooks().is_empty(),
        "a command a Lisp command or a hook runs is part of it"
    );
    assert!(edom_core::package::EVENTS
        .iter()
        .any(|e| e.name == "pre-command-hook" && e.lisp));
}

// spec: input/settings-hooks-modes#R21
#[test]
fn a_hook_names_the_buffer_it_is_of() {
    let mut ed = Editor::new();
    let other = ed.create_buffer("other");
    listen(&mut ed, "display-line-numbers-mode-hook", 2);
    listen(&mut ed, "display-line-numbers-mode-on-hook", 3);
    listen(&mut ed, "display-line-numbers-mode-off-hook", 4);
    ed.take_lisp_hooks();
    ed.set_mode("display-line-numbers-mode", other, true)
        .unwrap();
    let calls = ed.take_lisp_hooks();
    let events: Vec<(&str, u64)> = calls.iter().map(|c| (c.event.as_str(), c.buffer)).collect();
    assert_eq!(
        events,
        vec![
            ("display-line-numbers-mode-hook", other),
            ("display-line-numbers-mode-on-hook", other)
        ]
    );
    ed.set_mode("display-line-numbers-mode", other, false)
        .unwrap();
    let calls = ed.take_lisp_hooks();
    assert_eq!(calls[1].event, "display-line-numbers-mode-off-hook");
    assert!(ed.event("display-line-numbers-mode-on-hook").is_some());
}

// spec: input/settings-hooks-modes#R35, security/principals#R88
#[test]
fn a_minor_modes_body_is_the_rest_of_its_command() {
    let mut ed = Editor::new();
    // The runtime's command that runs bodies.
    ed.define_lisp_command(
        edom_core::CommandSpec {
            name: "run-mode-body".into(),
            effect: Effect::Reversible,
            doc: String::new(),
            source: at(),
        },
        "api.rkt".into(),
    );
    lisp_mode(&mut ed, "tidy-mode", None, true);
    assert_eq!(
        ed.command("tidy-mode").unwrap().effect,
        Effect::Reversible,
        "a body may edit"
    );
    assert!(ed.mode_has_lisp_body("tidy-mode"));
    // The command hands its body on to the runtime, with the mode and the buffer.
    let b = ed.current_buffer();
    match ed.run_command("tidy-mode", None) {
        KeyOutcome::Remote(invocation) => {
            assert_eq!(invocation.command, "run-mode-body");
            assert_eq!(
                invocation.args,
                vec![Value::Str("tidy-mode".into()), Value::Int(b as i64)]
            );
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(ed.mode_on("tidy-mode", b), Some(true));
    // Turned on outside a command, its body waits for the front end.
    ed.set_mode("tidy-mode", b, false).unwrap();
    assert_eq!(
        ed.take_mode_bodies(),
        vec![(
            vec![Value::Str("tidy-mode".into()), Value::Int(b as i64)],
            edom_core::principal::Request {
                principal: Principal::EDOM,
                chain: Vec::new()
            }
        )]
    );
    // Given it for another principal (remote control's `open`), its body runs for that
    // principal, not as its definer's (principals R49.4, D41).
    ed.with_principal(Principal::named("remote-control"), |ed| {
        ed.set_mode("tidy-mode", b, true).unwrap()
    });
    let bodies = ed.take_mode_bodies();
    assert_eq!(bodies.len(), 1, "{bodies:?}");
    assert_eq!(bodies[0].1.principal.guarded_str(), Some("remote-control"));
    // Given it while a package ran for another (P's code in Q's chain), its body runs in
    // that chain (principals R88, D55).
    ed.with_chain(Principal::named("p"), vec!["q".to_owned()], |ed| {
        ed.set_mode("tidy-mode", b, false).unwrap();
        ed.set_mode("tidy-mode", b, true).unwrap()
    });
    let bodies = ed.take_mode_bodies();
    assert_eq!(bodies.len(), 1, "{bodies:?}");
    assert_eq!(bodies[0].1.principal.guarded_str(), Some("p"));
    assert_eq!(bodies[0].1.chain, ["q"]);
}

// spec: input/settings-hooks-modes#R34
#[test]
fn a_global_mode_may_be_on_from_the_start_and_a_buffers_may_not() {
    let mut ed = Editor::new();
    ed.define_lisp_mode(
        "always-mode",
        "On.",
        true,
        None,
        Some("always-mode-map"),
        at(),
        Some("init.rkt".into()),
        false,
        true,
    )
    .unwrap();
    let b = ed.current_buffer();
    assert_eq!(ed.mode_on("always-mode", b), Some(true));
    assert!(ed.layer_is_active("always-mode-map", b));
    assert!(ed.take_mode_bodies().is_empty());
    let refused = ed.define_lisp_mode(
        "sometimes-mode",
        "No.",
        false,
        None,
        None,
        at(),
        Some("init.rkt".into()),
        false,
        true,
    );
    assert!(refused.is_err());
}

// spec: input/keymaps#R18
#[test]
fn a_minor_modes_keymap_beats_the_major_modes_and_its_state_layers_beat_evils() {
    let mut ed = Editor::new();
    ed.define_lisp_major_mode(
        "toy-mode",
        Some("text-mode"),
        "A toy.",
        "Toy",
        Some("toy-mode-map"),
        at(),
        None,
        false,
    )
    .unwrap();
    lisp_mode(&mut ed, "shout-mode", Some("shout-mode-map"), false);
    for state in ["normal", "visual", "insert", "operator", "emacs"] {
        assert!(ed.has_layer(&format!("shout-mode-map/{state}")), "{state}");
    }
    let b = ed.create_buffer("toy");
    ed.switch_to_buffer(b).unwrap();
    ed.set_major_mode(b, "toy-mode").unwrap();
    ed.bind_key_from_lisp("toy-mode-map", "C-c m", "major-thing", None)
        .unwrap();
    ed.bind_key_from_lisp("shout-mode-map", "C-c m", "minor-thing", None)
        .unwrap();
    ed.bind_key_from_lisp("shout-mode-map/normal", "g j", "minor-down", None)
        .unwrap();
    assert_eq!(binding(&ed, "C-c m").as_deref(), Some("major-thing"));
    ed.set_mode("shout-mode", b, true).unwrap();
    assert_eq!(
        binding(&ed, "C-c m").as_deref(),
        Some("minor-thing"),
        "minor-mode-map-alist is above the local map"
    );
    ed.set_evil(true);
    assert_eq!(binding(&ed, "g j").as_deref(), Some("minor-down"));
    press(&mut ed, "i");
    assert_ne!(
        binding(&ed, "g j").as_deref(),
        Some("minor-down"),
        "normal state only"
    );
    press(&mut ed, "ESC");
    ed.set_mode("shout-mode", b, false).unwrap();
    assert_ne!(binding(&ed, "g j").as_deref(), Some("minor-down"));
    assert!(!ed.layer_is_active("shout-mode-map/normal", b));
}

// spec: input/keymaps#R15, input/keymaps#R16
#[test]
fn emacs_names_of_keymaps_name_their_layers() {
    let mut ed = Editor::new();
    // A mode's keymap by Emacs's name, with its states.
    lisp_mode(&mut ed, "shout-mode", Some("shout"), false);
    assert_eq!(ed.resolve_layer("shout-mode-map"), "shout");
    assert_eq!(ed.resolve_layer("shout-mode-map/normal"), "shout/normal");
    ed.bind_key_from_lisp("shout-mode-map/normal", "g j", "down", None)
        .unwrap();
    let keys: Vec<String> = ed
        .layer_bindings("shout/normal")
        .unwrap()
        .into_iter()
        .map(|(k, c)| format!("{k} {c}"))
        .collect();
    assert_eq!(keys, vec!["g j down"]);
    // Emacs's and evil's names of the core's maps.
    assert_eq!(ed.resolve_layer("global-map"), "global");
    assert_eq!(ed.resolve_layer("evil-normal-state-map"), "evil-normal");
    assert_eq!(ed.resolve_layer("help-mode-map"), "help-mode");
    assert_eq!(ed.resolve_layer("vterm-mode-map/normal"), "terminal/normal");
    // A layer of the alias's own name wins over it.
    ed.define_layer("global-map", 0);
    assert_eq!(ed.resolve_layer("global-map"), "global-map");
    // An unknown name stays itself, and is refused where a layer must exist.
    assert!(ed
        .bind_key_from_lisp("no-such-mode-map", "C-c x", "x", None)
        .is_err());
}

// spec: input/settings-hooks-modes#R64
#[test]
fn a_mode_hook_that_turns_its_mode_on_again_runs_eight_deep_not_for_ever() {
    let mut ed = Editor::new();
    listen(&mut ed, "display-line-numbers-mode-hook", 1);
    ed.take_lisp_hooks();
    let buffer = ed.current_buffer();
    ed.run_command("display-line-numbers-mode", Some(1));
    // Play the host: each run's function is `(display-line-numbers-mode 1)`, run as a
    // request of that run, which runs the hook again (R32).
    let mut runs = 0;
    let mut calls = ed.take_lisp_hooks();
    while let Some(call) = calls.pop() {
        assert!(runs < 100, "the hook runs itself for ever");
        if call.event != "display-line-numbers-mode-hook" {
            continue;
        }
        runs += 1;
        assert_eq!(call.depth, runs - 1);
        ed.set_hook_cause(Some((call.event.clone(), call.buffer, call.depth)));
        let ran = ed.run_command_for_invoke_as(
            100 + runs as u64,
            ("a hook", Effect::External),
            buffer,
            "display-line-numbers-mode",
            Some(1),
            Vec::new(),
            false,
        );
        ed.set_hook_cause(None);
        assert!(ran.is_ok(), "{ran:?}");
        calls.extend(ed.take_lisp_hooks());
    }
    assert_eq!(runs, 8);
    // Said once, in the log (the mode's own message follows it in the echo area).
    let said = "Error in display-line-numbers-mode-hook: it runs itself more than 8 deep";
    assert_eq!(
        ed.message_log().matches(said).count(),
        1,
        "{}",
        ed.message_log()
    );
    // A run nothing of the hook's caused starts again at the top.
    ed.run_command("display-line-numbers-mode", Some(1));
    let fresh = ed.take_lisp_hooks();
    assert!(fresh.iter().any(|c| c.depth == 0));
}

// spec: input/settings-hooks-modes#R66
#[test]
fn lisp_defines_at_most_1000_minor_modes() {
    let mut ed = Editor::new();
    for n in 0..1000 {
        lisp_mode(&mut ed, &format!("many{n}-mode"), None, false);
    }
    let error = ed
        .define_lisp_mode(
            "one-more-mode",
            "A toy.",
            false,
            None,
            None,
            at(),
            Some("init.rkt".into()),
            false,
            false,
        )
        .unwrap_err();
    assert_eq!(error.kind, "bad-input");
    assert!(error.message.contains("1000 minor modes"), "{error:?}");
    // Defining one again is allowed.
    lisp_mode(&mut ed, "many7-mode", None, false);
}
