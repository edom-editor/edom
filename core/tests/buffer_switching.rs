//! Which buffer a window shows when it steps to another or loses its buffer: next-buffer,
//! previous-buffer, quit-window and killed buffers, as Emacs's switch-to-prev-buffer and
//! switch-to-next-buffer pick it, passing over buffers another window shows
//! (switch-to-prev-buffer-skip). Explicit choices still reach those buffers. See
//! docs/design/decisions/windows.md, WIN-0023.

use edom_example_config as example_config;

use std::collections::BTreeSet;

use edom_core::{
    BufferId, Direction, Editor, KeyChord, KeyOutcome, KeySeq, Op, Tree, TxnSource, Value, WindowId,
};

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

fn ran(command: &str) -> KeyOutcome {
    KeyOutcome::Ran {
        command: command.to_owned(),
    }
}

fn buffer_with(ed: &mut Editor, name: &str) -> BufferId {
    let id = ed.create_buffer(name);
    let op = Op::Insert {
        pos: 0,
        text: name.to_owned(),
    };
    ed.apply_ops(id, &[op], TxnSource::Lisp, None).unwrap();
    id
}

fn check(ed: &Editor) {
    ed.check_window_invariants().unwrap();
}

/// An editor whose workspace has the buffers `names` and no other (the first *scratch* is
/// gone), the first shown in the one window.
fn with_buffers(evil: bool, names: &[&str]) -> (Editor, Vec<BufferId>) {
    let mut ed = example_config::editor();
    ed.set_evil(evil);
    let ids: Vec<BufferId> = names.iter().map(|n| buffer_with(&mut ed, n)).collect();
    ed.switch_to_buffer(ids[0]).unwrap();
    ed.remove_buffer(1).unwrap();
    check(&ed);
    (ed, ids)
}

/// Alpha, bravo, charlie and delta; the selected window shows alpha, a window to its
/// right bravo.
fn two_windows_four_buffers(evil: bool) -> (Editor, [BufferId; 4], WindowId, WindowId) {
    let (mut ed, ids) = with_buffers(evil, &["alpha", "bravo", "charlie", "delta"]);
    let wa = ed.selected_window();
    let wb = ed.split_window(wa, Direction::Right, None).unwrap();
    ed.set_window_buffer(wb, ids[1]).unwrap();
    assert_eq!(ed.selected_window(), wa);
    (ed, [ids[0], ids[1], ids[2], ids[3]], wa, wb)
}

fn run(ed: &mut Editor, command: &str) {
    assert_eq!(ed.run_command(command, None), ran(command));
}

// spec: core/windows#R19
#[test]
fn cmd_j_and_k_pass_over_the_buffer_the_other_window_shows() {
    let (mut ed, [a, b, c, d], wa, wb) = two_windows_four_buffers(true);
    let mut seen = BTreeSet::new();
    for _ in 0..7 {
        assert_eq!(keys(&mut ed, "s-j"), ran("next-buffer"));
        let shown = ed.current_buffer();
        assert_ne!(shown, b, "next-buffer showed the other window's buffer");
        assert_eq!(ed.window_buffer(wa), Some(shown));
        assert_eq!(ed.window_buffer(wb), Some(b));
        seen.insert(shown);
    }
    assert_eq!(seen, BTreeSet::from([a, c, d]), "it goes round the others");
    seen.clear();
    for _ in 0..7 {
        assert_eq!(keys(&mut ed, "s-k"), ran("previous-buffer"));
        assert_ne!(ed.current_buffer(), b);
        seen.insert(ed.current_buffer());
    }
    assert_eq!(seen, BTreeSet::from([a, c, d]));
    check(&ed);
}

// spec: core/windows#R19
#[test]
fn next_buffer_then_previous_buffer_comes_back() {
    let (mut ed, [a, _, c, _], _, _) = two_windows_four_buffers(false);
    run(&mut ed, "next-buffer");
    assert_eq!(ed.current_buffer(), c);
    assert_eq!(ed.message(), None, "the mode line names it");
    run(&mut ed, "previous-buffer");
    assert_eq!(ed.current_buffer(), a);
    // And the other way round.
    run(&mut ed, "previous-buffer");
    let back = ed.current_buffer();
    assert_ne!(back, a);
    run(&mut ed, "next-buffer");
    assert_eq!(ed.current_buffer(), a);
}

// spec: core/windows#R19
#[test]
fn previous_buffer_goes_back_through_what_this_window_showed() {
    let (mut ed, [a, b, c, d], wa, wb) = two_windows_four_buffers(false);
    // wa: alpha, charlie, delta. wb: alpha (it was split from wa), bravo.
    ed.switch_to_buffer(c).unwrap();
    ed.switch_to_buffer(d).unwrap();
    run(&mut ed, "previous-buffer");
    assert_eq!(ed.window_buffer(wa), Some(c));
    run(&mut ed, "previous-buffer");
    assert_eq!(ed.window_buffer(wa), Some(a));
    // Forward again, the way it came.
    run(&mut ed, "next-buffer");
    assert_eq!(ed.window_buffer(wa), Some(c));
    run(&mut ed, "next-buffer");
    assert_eq!(ed.window_buffer(wa), Some(d));

    // wb has a history of its own: it showed alpha, which no other window shows now.
    ed.select_window(wb).unwrap();
    run(&mut ed, "previous-buffer");
    assert_eq!(ed.window_buffer(wb), Some(a));
    assert_eq!(ed.window_buffer(wa), Some(d));

    // A buffer of the window's history that another window shows is passed over: wb
    // shows charlie, so wa goes back past it.
    ed.set_window_buffer(wb, c).unwrap();
    ed.select_window(wa).unwrap();
    ed.switch_to_buffer(b).unwrap();
    // wa's history: delta, charlie, alpha.
    run(&mut ed, "previous-buffer");
    assert_eq!(ed.window_buffer(wa), Some(d));
    run(&mut ed, "previous-buffer");
    assert_eq!(
        ed.window_buffer(wa),
        Some(a),
        "charlie, which wb shows, is passed over"
    );
    check(&ed);
}

// spec: core/windows#R19
#[test]
fn with_too_few_buffers_cycling_falls_back_to_one_another_window_shows() {
    // Two buffers in two windows: the only other buffer is the one wb shows.
    let (mut ed, ids) = with_buffers(false, &["alpha", "bravo"]);
    let (a, b) = (ids[0], ids[1]);
    let wa = ed.selected_window();
    let wb = ed.split_window(wa, Direction::Right, None).unwrap();
    ed.set_window_buffer(wb, b).unwrap();
    run(&mut ed, "next-buffer");
    assert_eq!(ed.window_buffer(wa), Some(b));
    run(&mut ed, "previous-buffer");
    assert_eq!(ed.window_buffer(wa), Some(a));
    run(&mut ed, "previous-buffer");
    assert_eq!(ed.window_buffer(wa), Some(b));

    // Two buffers, one window: they alternate.
    let (mut ed, ids) = with_buffers(false, &["alpha", "bravo"]);
    for expected in [ids[1], ids[0], ids[1]] {
        run(&mut ed, "next-buffer");
        assert_eq!(ed.current_buffer(), expected);
    }

    // One buffer: nothing to go to.
    let (mut ed, ids) = with_buffers(false, &["alpha"]);
    run(&mut ed, "next-buffer");
    assert_eq!(ed.current_buffer(), ids[0]);
    assert_eq!(ed.message(), Some("No next buffer"));
    run(&mut ed, "previous-buffer");
    assert_eq!(ed.message(), Some("No previous buffer"));
    check(&ed);
}

// spec: core/windows#R45
#[test]
fn killing_a_buffer_shows_one_no_other_window_shows() {
    let (mut ed, [a, b, c, d], wa, wb) = two_windows_four_buffers(true);
    run(&mut ed, "kill-current-buffer");
    assert!(ed.buffer(a).is_none());
    let shown = ed.window_buffer(wa).unwrap();
    assert!(
        shown == c || shown == d,
        "killing alpha showed {shown}, not charlie or delta"
    );
    assert_eq!(ed.current_buffer(), shown);
    assert_eq!(ed.window_buffer(wb), Some(b));
    check(&ed);

    // :bd does the same.
    keys(&mut ed, ":");
    type_str(&mut ed, "bd");
    keys(&mut ed, "RET");
    assert!(ed.buffer(shown).is_none());
    let next = ed.window_buffer(wa).unwrap();
    assert!(next == c || next == d);
    assert_ne!(next, shown);
    assert_eq!(ed.window_buffer(wb), Some(b));
    check(&ed);
}

// spec: core/windows#R45
#[test]
fn killing_a_buffer_goes_back_through_the_windows_history_past_shown_buffers() {
    let (mut ed, [a, b, c, d], wa, wb) = two_windows_four_buffers(false);
    // wa: alpha, charlie, delta; wb shows charlie.
    ed.switch_to_buffer(c).unwrap();
    ed.switch_to_buffer(d).unwrap();
    ed.set_window_buffer(wb, c).unwrap();
    run(&mut ed, "kill-current-buffer");
    assert!(ed.buffer(d).is_none());
    assert_eq!(
        ed.window_buffer(wa),
        Some(a),
        "charlie is shown in wb, so alpha"
    );
    assert_eq!(ed.window_buffer(wb), Some(c));
    // Bravo is the last not shown; killing alpha goes there.
    run(&mut ed, "kill-current-buffer");
    assert_eq!(ed.window_buffer(wa), Some(b));
    check(&ed);
}

// spec: core/windows#R45
#[test]
fn killing_one_of_two_buffers_in_two_windows_shows_the_other() {
    let (mut ed, ids) = with_buffers(false, &["alpha", "bravo"]);
    let (a, b) = (ids[0], ids[1]);
    let wa = ed.selected_window();
    let wb = ed.split_window(wa, Direction::Right, None).unwrap();
    ed.set_window_buffer(wb, b).unwrap();
    run(&mut ed, "kill-current-buffer");
    assert!(ed.buffer(a).is_none());
    assert_eq!(ed.window_buffer(wa), Some(b));
    assert_eq!(ed.window_buffer(wb), Some(b));
    assert_eq!(ed.window_count(), 2, "no window is deleted");
    check(&ed);
}

// spec: core/windows#R45
#[test]
fn a_killed_buffer_in_two_windows_leaves_each_a_different_buffer_when_it_can() {
    let (mut ed, [a, ..], wa, wb) = two_windows_four_buffers(false);
    ed.set_window_buffer(wb, a).unwrap();
    run(&mut ed, "kill-current-buffer");
    let (x, y) = (ed.window_buffer(wa).unwrap(), ed.window_buffer(wb).unwrap());
    assert_ne!(x, y, "both windows took the same buffer");
    check(&ed);
}

// spec: core/windows#R39
#[test]
fn quit_window_passes_over_a_buffer_another_window_shows() {
    let (mut ed, [a, _, c, d], wa, wb) = two_windows_four_buffers(false);
    ed.switch_to_buffer(c).unwrap();
    ed.switch_to_buffer(d).unwrap();
    ed.set_window_buffer(wb, c).unwrap();
    ed.quit_window().unwrap();
    assert_eq!(ed.window_buffer(wa), Some(a));
    assert!(ed.buffer(d).is_some(), "quit-window keeps the buffer");
}

// spec: core/windows#R87
#[test]
fn the_choices_made_by_hand_still_reach_a_buffer_another_window_shows() {
    let (mut ed, [_, b, _, _], wa, wb) = two_windows_four_buffers(true);
    // SPC b b lists bravo, and picking it shows it here too.
    keys(&mut ed, "SPC b b");
    let minibuffer = ed.minibuffer().expect("a prompt is open");
    let listed: Vec<String> = (0..minibuffer.matches().len())
        .map(|i| minibuffer.matched(i).unwrap().text.clone())
        .collect();
    assert!(listed.iter().any(|t| t == "bravo"), "{listed:?}");
    type_str(&mut ed, "bravo");
    keys(&mut ed, "RET");
    assert_eq!(ed.window_buffer(wa), Some(b));
    assert_eq!(ed.window_buffer(wb), Some(b));

    // C-x b and :b too.
    let (mut ed, [_, b, _, _], wa, _) = two_windows_four_buffers(true);
    keys(&mut ed, "C-x b");
    type_str(&mut ed, "bravo");
    keys(&mut ed, "RET");
    assert_eq!(ed.window_buffer(wa), Some(b));
    let (mut ed, [_, b, _, _], wa, _) = two_windows_four_buffers(true);
    keys(&mut ed, ":");
    type_str(&mut ed, "b bravo");
    keys(&mut ed, "RET");
    assert_eq!(ed.window_buffer(wa), Some(b));
    // And switch_to_buffer itself.
    let (mut ed, [_, b, _, _], wa, _) = two_windows_four_buffers(false);
    ed.switch_to_buffer(b).unwrap();
    assert_eq!(ed.window_buffer(wa), Some(b));
    check(&ed);
}

/// Alpha in the one window of the home workspace, then shared-1 and shared-2 (buffers of
/// no workspace) and charlie. A new frame's workspace shows shared-1; a workspace no frame
/// shows shows shared-2. The home frame has the keyboard again.
fn other_workspaces_show_shared_buffers(skip: Value) -> (Editor, [BufferId; 4]) {
    let mut ed = example_config::editor();
    let home = ed.current_workspace();
    let a = buffer_with(&mut ed, "alpha");
    let s1 = ed.create_buffer_in(Tree::ROOT, "shared-1").unwrap();
    let s2 = ed.create_buffer_in(Tree::ROOT, "shared-2").unwrap();
    let c = buffer_with(&mut ed, "charlie");
    ed.switch_to_buffer(a).unwrap();
    ed.remove_buffer(1).unwrap();
    let first = ed.focused_frame();
    ed.make_frame_showing(s1).unwrap();
    ed.focus_frame(first).unwrap();
    assert_eq!(ed.current_workspace(), home);
    let hidden = ed.create_workspace(ed.workspace_count());
    let window = ed.workspace_selected_window(hidden).unwrap();
    ed.set_window_buffer(window, s2).unwrap();
    assert_eq!(ed.window_buffer(window), Some(s2));
    assert_eq!(ed.current_buffer(), a);
    ed.set_setting("switch-to-prev-buffer-skip", skip).unwrap();
    check(&ed);
    (ed, [a, s1, s2, c])
}

// spec: core/windows#R19
#[test]
fn switch_to_prev_buffer_skip_takes_emacs_values() {
    // The default is this: only the workspace's own windows count.
    let ed = example_config::editor();
    assert_eq!(
        ed.setting_value("switch-to-prev-buffer-skip"),
        Some(Value::Str("this".to_owned()))
    );

    for (skip, expected) in [
        // nil and this: the other workspaces' windows do not count.
        (Value::Bool(false), 1),
        (Value::Str("this".to_owned()), 1),
        // visible: a window of a workspace a frame shows counts.
        (Value::Str("visible".to_owned()), 2),
        (Value::Int(0), 2),
        // t: every window counts.
        (Value::Bool(true), 3),
    ] {
        let (mut ed, ids) = other_workspaces_show_shared_buffers(skip.clone());
        run(&mut ed, "next-buffer");
        assert_eq!(ed.current_buffer(), ids[expected], "{skip:?}");
    }

    // nil passes over nothing: the other window's buffer is next.
    let (mut ed, [_, b, _, _], wa, _) = two_windows_four_buffers(false);
    ed.set_setting("switch-to-prev-buffer-skip", Value::Bool(false))
        .unwrap();
    run(&mut ed, "next-buffer");
    assert_eq!(ed.window_buffer(wa), Some(b));

    // Another number is refused.
    assert!(ed
        .set_setting("switch-to-prev-buffer-skip", Value::Int(3))
        .is_err());
    assert!(ed
        .set_setting(
            "switch-to-prev-buffer-skip",
            Value::Str("frames".to_owned())
        )
        .is_err());
}
