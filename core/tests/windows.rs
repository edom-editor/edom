//! Windows, driven through `Editor::handle_key` and the window API: splits, per-window point
//! and scroll, selection by geometry, the owner's keys, and how windows meet buffers, the
//! minibuffer, workspaces, evil and undo. See docs/design/decisions/windows.md.

use edom_example_config as example_config;

use std::sync::Arc;

use edom_core::evil::{EVIL_LEADER_LAYER, EVIL_MOTION_LAYER};
use edom_core::{
    Axis, BufferId, CommandSpec, Direction, Editor, Effect, EvilState, Handler, KeyChord,
    KeyOutcome, KeySeq, MemFs, NodeId, NodeSpec, Op, Rect, SourceLoc, TxnSource, WindowId,
    WindowLayout, GLOBAL_LAYER, MINIBUFFER_ACTIVE, WINDOW_ERROR,
};
use proptest::prelude::*;

fn type_str(ed: &mut Editor, text: &str) {
    for c in text.chars() {
        ed.handle_key(KeyChord::char(c));
    }
}

fn keys(ed: &mut Editor, seq: &str) -> KeyOutcome {
    let seq: KeySeq = seq.parse().unwrap();
    let mut last = KeyOutcome::Pending;
    for chord in seq.chords() {
        last = ed.handle_key(*chord);
    }
    last
}

fn ran(command: &str) -> KeyOutcome {
    KeyOutcome::Ran {
        command: command.to_owned(),
    }
}

fn failed_kind(outcome: &KeyOutcome) -> &str {
    match outcome {
        KeyOutcome::Failed { error, .. } => &error.kind,
        other => panic!("expected a failure, got {other:?}"),
    }
}

fn evil() -> Editor {
    let mut ed = example_config::editor();
    ed.set_evil(true);
    ed
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

fn rect(ed: &Editor, window: WindowId) -> Rect {
    ed.window_rect(window).unwrap()
}

fn insert(ed: &mut Editor, buffer: BufferId, pos: usize, text: &str) {
    let op = Op::Insert {
        pos: pos as u64,
        text: text.to_owned(),
    };
    ed.apply_ops(buffer, &[op], TxnSource::Lisp, None).unwrap();
}

/// A buffer named `name` in the current workspace holding `text`.
fn buffer_with(ed: &mut Editor, name: &str, text: &str) -> BufferId {
    let id = ed.create_buffer(name);
    insert(ed, id, 0, text);
    id
}

fn lines(n: usize) -> String {
    (0..n).map(|i| format!("line {i}\n")).collect()
}

/// `[w1 | [w2 / w3]]`: the first window on the left at full height, two on the right.
fn three(ed: &mut Editor) -> (WindowId, WindowId, WindowId) {
    let w1 = ed.selected_window();
    let w2 = ed.split_window(w1, Direction::Right, None).unwrap();
    let w3 = ed.split_window(w2, Direction::Down, None).unwrap();
    (w1, w2, w3)
}

/// A second workspace, not made current.
fn second_workspace(ed: &mut Editor) -> NodeId {
    ed.create_workspace(1)
}

fn check(ed: &Editor) {
    ed.check_window_invariants().unwrap();
}

// ----- one window ------------------------------------------------------------------------------

// spec: core/windows#R1
#[test]
fn a_new_editor_has_one_window_that_shows_the_current_buffer() {
    let mut ed = example_config::editor();
    let window = ed.selected_window();
    assert_eq!(ed.windows(), vec![window]);
    assert_eq!(ed.window_count(), 1);
    assert_eq!(ed.window_buffer(window), Some(ed.current_buffer()));
    assert_eq!(ed.window_workspace(window), Some(ed.current_workspace()));
    assert_eq!(rect(&ed, window), Rect::UNIT);
    type_str(&mut ed, "abc\nde");
    assert_eq!(ed.window_point(window), Some(6));
    let WindowLayout::Window(view) = ed.window_layout() else {
        panic!("one window is a leaf")
    };
    assert!(view.selected);
    assert_eq!((view.id, view.buffer, view.point), (window, 1, 6));
    assert_eq!((view.top_line, view.start), (0, 0));
    assert_eq!((view.lines, view.columns), (24, 80));
    assert_eq!(view.mode_line.buffer_name, "*scratch*");
    assert_eq!((view.mode_line.line, view.mode_line.column), (2, 2));
    assert!(view.mode_line.modified && !view.mode_line.rendered);
    check(&ed);
}

// ----- splitting -------------------------------------------------------------------------------

// spec: core/windows#R22, core/windows#R23
#[test]
fn evil_splits_select_the_new_window_and_balance() {
    let mut ed = evil();
    let w1 = ed.selected_window();
    assert_eq!(keys(&mut ed, "C-w v"), ran("evil-window-vsplit"));
    let w2 = ed.selected_window();
    assert_ne!(w1, w2);
    // evil-vsplit-window-right: the new window is on the right.
    assert_eq!(ed.windows(), vec![w1, w2]);
    assert_eq!(ed.window_buffer(w2), ed.window_buffer(w1));
    assert!(close(rect(&ed, w1).width, 0.5) && close(rect(&ed, w2).x, 0.5));

    // A second split of the right half: evil balances the three.
    keys(&mut ed, "SPC w v");
    let w3 = ed.selected_window();
    assert_eq!(ed.windows(), vec![w1, w2, w3]);
    for window in [w1, w2, w3] {
        assert!(close(rect(&ed, window).width, 1.0 / 3.0));
    }

    // evil-split-window-below: the new window is below.
    assert_eq!(keys(&mut ed, "C-w s"), ran("evil-window-split"));
    let w4 = ed.selected_window();
    assert_eq!(ed.windows(), vec![w1, w2, w3, w4]);
    assert!(close(rect(&ed, w4).y, 0.5) && close(rect(&ed, w3).height, 0.5));
    assert!(close(rect(&ed, w1).height, 1.0));
    check(&ed);
}

// spec: core/windows#R22, core/windows#R23
#[test]
fn a_count_is_the_new_windows_size_and_nothing_is_balanced() {
    let mut ed = evil();
    let w1 = ed.selected_window();
    // The window area is 24 lines until a host says otherwise.
    keys(&mut ed, "8 C-w s");
    let w2 = ed.selected_window();
    assert!(close(rect(&ed, w2).height, 8.0 / 24.0));
    assert!(close(rect(&ed, w1).height, 16.0 / 24.0));
    assert_eq!(ed.window_size(w2), Some((8, 80)));
    // 20 of the new window's 80 columns.
    keys(&mut ed, "2 0 C-w v");
    let w3 = ed.selected_window();
    assert!(close(rect(&ed, w3).width, 0.25));
    assert!(close(rect(&ed, w2).width, 0.75));
    check(&ed);
}

// spec: core/windows#R22, core/windows#R23
#[test]
fn the_emacs_keys_split_without_selecting() {
    let mut ed = example_config::editor();
    let w1 = ed.selected_window();
    assert_eq!(keys(&mut ed, "C-x 2"), ran("split-window-below"));
    assert_eq!(keys(&mut ed, "C-x 3"), ran("split-window-right"));
    assert_eq!(ed.selected_window(), w1);
    let all = ed.windows();
    assert_eq!(all.len(), 3);
    assert!(close(rect(&ed, w1).width, 0.5) && close(rect(&ed, w1).height, 0.5));
    assert_eq!(keys(&mut ed, "C-x o"), ran("other-window"));
    assert_eq!(ed.selected_window(), all[1]);
    keys(&mut ed, "C-u - 1 C-x o");
    assert_eq!(ed.selected_window(), w1);
    assert_eq!(keys(&mut ed, "C-x 0"), ran("delete-window"));
    assert_eq!(ed.window_count(), 2);
    assert_eq!(keys(&mut ed, "C-x 1"), ran("delete-other-windows"));
    assert_eq!(ed.window_count(), 1);
    assert_eq!(failed_kind(&keys(&mut ed, "C-x 0")), WINDOW_ERROR);
    check(&ed);
}

// spec: core/windows#R21
#[test]
fn a_window_too_small_is_not_split() {
    let mut ed = example_config::editor();
    let mut window = ed.selected_window();
    let mut made = 0;
    loop {
        match ed.split_window(window, Direction::Right, None) {
            Ok(new) => {
                window = new;
                made += 1;
            }
            Err(error) => {
                assert_eq!(error.kind, WINDOW_ERROR);
                assert_eq!(error.message, "Window too small for splitting");
                break;
            }
        }
        assert!(made < 64, "splitting must stop");
    }
    assert!(made >= 3);
    check(&ed);
}

// ----- point -----------------------------------------------------------------------------------

// spec: core/text#R14, core/windows#R36
#[test]
fn two_windows_on_one_buffer_have_their_own_points() {
    let mut ed = example_config::editor();
    type_str(&mut ed, "hello world");
    let w1 = ed.selected_window();
    keys(&mut ed, "C-x 2");
    let w2 = ed.windows()[1];
    assert_eq!(ed.window_point(w2), Some(11), "a split copies point");

    keys(&mut ed, "M-<");
    assert_eq!(
        (ed.window_point(w1), ed.window_point(w2)),
        (Some(0), Some(11))
    );
    // Text typed before the other window's point moves it along.
    type_str(&mut ed, "ab");
    assert_eq!(
        (ed.window_point(w1), ed.window_point(w2)),
        (Some(2), Some(13))
    );

    // Selecting swaps: the buffer's point is the selected window's.
    keys(&mut ed, "C-x o");
    assert_eq!(ed.selected_window(), w2);
    assert_eq!(ed.point(), 13);
    assert_eq!(ed.window_point(w1), Some(2));
    type_str(&mut ed, "!");
    assert_eq!(ed.text(), "abhello world!");
    assert_eq!(
        (ed.window_point(w1), ed.window_point(w2)),
        (Some(2), Some(14))
    );

    // Text typed exactly at another window's point leaves that point before it.
    keys(&mut ed, "C-x o");
    ed.set_point(1, 14).unwrap();
    type_str(&mut ed, "x");
    assert_eq!(
        (ed.window_point(w1), ed.window_point(w2)),
        (Some(15), Some(14))
    );

    // A deletion around a point leaves it at the start of the deletion.
    ed.apply_ops(
        1,
        &[Op::Delete { start: 3, end: 15 }],
        TxnSource::Lisp,
        None,
    )
    .unwrap();
    assert_eq!(
        (ed.window_point(w1), ed.window_point(w2)),
        (Some(3), Some(3))
    );
    ed.set_window_point(w2, 1).unwrap();
    assert_eq!((ed.point(), ed.window_point(w2)), (3, Some(1)));
    assert!(ed.set_window_point(w2, 99).is_err());
    check(&ed);
}

// spec: core/text#R14, core/windows#R36
#[test]
fn a_failed_batch_leaves_the_other_windows_points_alone() {
    let mut ed = example_config::editor();
    type_str(&mut ed, "0123456789");
    let w1 = ed.selected_window();
    let w2 = ed.split_window(w1, Direction::Down, None).unwrap();
    ed.set_window_point(w2, 5).unwrap();
    let ops = [
        Op::Delete { start: 2, end: 8 },
        Op::Delete { start: 0, end: 99 },
    ];
    assert!(ed.apply_ops(1, &ops, TxnSource::Lisp, None).is_err());
    assert_eq!(ed.text(), "0123456789");
    assert_eq!(ed.window_point(w2), Some(5));
}

// spec: core/text#R14, core/windows#R36
#[test]
fn undo_moves_the_selected_windows_point_and_keeps_the_others_valid() {
    let mut ed = example_config::editor();
    type_str(&mut ed, "one two");
    let w1 = ed.selected_window();
    let w2 = ed.split_window(w1, Direction::Right, None).unwrap();
    ed.select_window(w2).unwrap();
    keys(&mut ed, "M-<");
    type_str(&mut ed, "zero ");
    assert_eq!(
        (ed.window_point(w1), ed.window_point(w2)),
        (Some(12), Some(5))
    );
    for _ in 0..5 {
        keys(&mut ed, "C-/");
    }
    assert_eq!(ed.text(), "one two");
    assert_eq!(
        (ed.window_point(w1), ed.window_point(w2)),
        (Some(7), Some(0))
    );
    // Undo past what the other window's point stands on.
    for _ in 0..7 {
        keys(&mut ed, "C-/");
    }
    assert_eq!(ed.text(), "");
    assert_eq!(
        (ed.window_point(w1), ed.window_point(w2)),
        (Some(0), Some(0))
    );
    check(&ed);
}

// spec: core/windows#R7
#[test]
fn a_lisp_invocation_names_the_selected_windows_buffer_and_point() {
    let mut ed = example_config::editor();
    ed.define_command_with(
        CommandSpec {
            name: "upcase-word".into(),
            effect: Effect::Reversible,
            doc: String::new(),
            source: SourceLoc {
                file: "lisp/examples/commands.rkt".into(),
                line: 1,
            },
        },
        Handler::Remote,
    );
    ed.bind_key_str(GLOBAL_LAYER, "C-c u", "upcase-word")
        .unwrap();
    type_str(&mut ed, "alpha beta");
    let w1 = ed.selected_window();
    let w2 = ed.split_window(w1, Direction::Right, None).unwrap();
    let other = buffer_with(&mut ed, "other", "xyz");
    ed.set_window_buffer(w2, other).unwrap();
    ed.set_window_point(w2, 2).unwrap();
    let context = |ed: &mut Editor| match keys(ed, "C-c u") {
        KeyOutcome::Remote(inv) => (inv.buffer, inv.point, inv.point_max),
        outcome => panic!("{outcome:?}"),
    };
    assert_eq!(context(&mut ed), (1, 10, 10));
    ed.select_window(w2).unwrap();
    assert_eq!(context(&mut ed), (other, 2, 3));
    // The same buffer in both: the invocation carries the selected window's point.
    ed.set_window_buffer(w1, other).unwrap();
    ed.set_window_point(w1, 0).unwrap();
    assert_eq!(context(&mut ed), (other, 2, 3));
    ed.select_window(w1).unwrap();
    assert_eq!(context(&mut ed), (other, 0, 3));
    check(&ed);
}

// ----- selecting -------------------------------------------------------------------------------

// spec: core/windows#R32, core/windows#R33, core/windows#R34
#[test]
fn meta_h_j_k_l_select_by_geometry_at_the_cursors_height() {
    let mut ed = evil();
    insert(&mut ed, 1, 0, &lines(40));
    ed.set_point(1, 0).unwrap();
    let (w1, w2, w3) = three(&mut ed);

    // The cursor is on the first of w1's 24 lines: level with the upper window.
    assert_eq!(ed.window_in_direction(w1, Direction::Right), Some(w2));
    assert_eq!(keys(&mut ed, "M-l"), ran("evil-window-right"));
    assert_eq!(ed.selected_window(), w2);
    assert_eq!(keys(&mut ed, "M-j"), ran("evil-window-down"));
    assert_eq!(ed.selected_window(), w3);
    assert_eq!(keys(&mut ed, "M-h"), ran("evil-window-left"));
    assert_eq!(ed.selected_window(), w1);

    // On line 20 of 24 the cursor is level with the lower window.
    keys(&mut ed, "2 0 j");
    assert_eq!(ed.window_in_direction(w1, Direction::Right), Some(w3));
    keys(&mut ed, "M-l");
    assert_eq!(ed.selected_window(), w3);
    assert_eq!(keys(&mut ed, "M-k"), ran("evil-window-up"));
    assert_eq!(ed.selected_window(), w2);

    // The edge of the window area: an error, and nothing moves.
    let outcome = keys(&mut ed, "M-k");
    assert_eq!(failed_kind(&outcome), WINDOW_ERROR);
    assert_eq!(
        ed.message(),
        Some("window-error: No window up from selected window")
    );
    assert_eq!(failed_kind(&keys(&mut ed, "M-l")), WINDOW_ERROR);
    assert_eq!(ed.selected_window(), w2);
    // The same commands under their Emacs names, for evil off.
    assert_eq!(ed.run_command("windmove-down", None), ran("windmove-down"));
    assert_eq!(ed.selected_window(), w3);
    check(&ed);
}

// spec: core/windows#R32, core/windows#R33, core/windows#R34
#[test]
fn moving_up_and_down_goes_by_the_cursors_column() {
    let mut ed = example_config::editor();
    insert(&mut ed, 1, 0, &"x".repeat(70));
    // `[[w1 | w2] / w3]`: two on top, one below at full width.
    let w3 = ed.selected_window();
    let w1 = ed.split_window(w3, Direction::Up, None).unwrap();
    let w2 = ed.split_window(w1, Direction::Right, None).unwrap();
    assert_eq!(ed.windows(), vec![w1, w2, w3]);
    ed.set_point(1, 5).unwrap();
    assert_eq!(ed.window_in_direction(w3, Direction::Up), Some(w1));
    ed.set_point(1, 60).unwrap();
    assert_eq!(ed.window_in_direction(w3, Direction::Up), Some(w2));
    assert_eq!(ed.window_in_direction(w1, Direction::Down), Some(w3));
    assert_eq!(ed.window_in_direction(w2, Direction::Left), Some(w1));
    assert_eq!(ed.window_in_direction(w3, Direction::Down), None);
}

#[test]
fn meta_h_j_k_l_are_window_keys_outside_insert_state_only() {
    let mut ed = evil();
    let w1 = ed.selected_window();
    let w2 = ed.split_window(w1, Direction::Right, None).unwrap();
    keys(&mut ed, "M-l");
    assert_eq!(ed.selected_window(), w2);
    // The state is the buffer's: two windows on one buffer share the visual state.
    type_str(&mut ed, "v");
    assert!(ed.selection().is_some());
    assert_eq!(keys(&mut ed, "M-h"), ran("evil-window-left"));
    assert_eq!(ed.evil_state(), Some(EvilState::Visual { linewise: false }));
    assert!(ed.selection().is_some());
    assert_eq!(ed.selected_window(), w1);
    keys(&mut ed, "ESC");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    // A pending operator is dropped.
    type_str(&mut ed, "d");
    assert_eq!(ed.evil_pending_operator(), Some("evil-delete"));
    keys(&mut ed, "M-l");
    assert_eq!(ed.evil_pending_operator(), None);
    assert_eq!(ed.selected_window(), w2);

    // M-h is a command in normal state; C-h is the help prefix again (it was the window key
    // until 2026-11-16), and C-k is no longer a window key.
    let description = ed.describe_key(&"M-h".parse().unwrap()).unwrap();
    assert_eq!(description.command, "evil-window-left");
    assert_eq!(
        ed.describe_key(&"C-h k".parse().unwrap()).unwrap().command,
        "describe-key"
    );
    assert_ne!(
        ed.describe_key(&"C-k".parse().unwrap()).map(|d| d.command),
        Some("evil-window-up".to_owned())
    );

    // Insert state keeps what the keys did, and the windows stay as they are.
    keys(&mut ed, "i");
    type_str(&mut ed, "ab");
    keys(&mut ed, "M-h");
    assert_eq!(ed.selected_window(), w2);
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));

    // Evil off: M-h/j/k are bound to nothing; M-l is Emacs's downcase-word.
    let mut ed = example_config::editor();
    ed.split_window(ed.selected_window(), Direction::Right, None)
        .unwrap();
    let selected = ed.selected_window();
    assert_eq!(
        ed.describe_key(&"M-l".parse().unwrap()).map(|d| d.command),
        Some("downcase-word".to_owned())
    );
    for key in ["M-h", "M-j", "M-k"] {
        assert!(
            matches!(keys(&mut ed, key), KeyOutcome::Unbound(_)),
            "{key}"
        );
        assert!(ed.key_bindings(&key.parse().unwrap()).is_empty(), "{key}");
    }
    assert_eq!(ed.selected_window(), selected);
}

// spec: core/windows#R30
#[test]
// spec: core/windows#R59
fn evil_moves_with_counts_cycles_and_jumps() {
    let mut ed = evil();
    let w1 = ed.selected_window();
    keys(&mut ed, "C-w v");
    keys(&mut ed, "C-w v");
    let all = ed.windows();
    let (w2, w3) = (all[1], all[2]);
    assert_eq!(ed.selected_window(), w3);
    assert_eq!(keys(&mut ed, "2 C-w h"), ran("evil-window-left"));
    assert_eq!(ed.selected_window(), w1);
    assert_eq!(keys(&mut ed, "C-w l"), ran("evil-window-right"));
    assert_eq!(ed.selected_window(), w2);
    // Three to the right of the middle one: it goes one and fails at the edge.
    assert_eq!(failed_kind(&keys(&mut ed, "3 SPC w l")), WINDOW_ERROR);
    assert_eq!(ed.selected_window(), w3);

    assert_eq!(keys(&mut ed, "C-w w"), ran("evil-window-next"));
    assert_eq!(ed.selected_window(), w1, "wraps");
    assert_eq!(keys(&mut ed, "C-w W"), ran("evil-window-prev"));
    assert_eq!(ed.selected_window(), w3);
    keys(&mut ed, "C-w C-w");
    assert_eq!(ed.selected_window(), w1);
    // With a count, the count-th window from the top left.
    keys(&mut ed, "2 C-w w");
    assert_eq!(ed.selected_window(), w2);
    keys(&mut ed, "3 C-w W");
    assert_eq!(ed.selected_window(), w3);
    // A count past the number of windows is the last one, as in evil.
    keys(&mut ed, "C-w t");
    keys(&mut ed, "5 C-w w");
    assert_eq!(ed.selected_window(), w3);
    keys(&mut ed, "4 C-w W");
    assert_eq!(ed.selected_window(), w3);
    assert_eq!(keys(&mut ed, "C-w t"), ran("evil-window-top-left"));
    assert_eq!(ed.selected_window(), w1);
    assert_eq!(keys(&mut ed, "C-w b"), ran("evil-window-bottom-right"));
    assert_eq!(ed.selected_window(), w3);
    assert_eq!(keys(&mut ed, "C-w p"), ran("evil-window-mru"));
    assert_eq!(ed.selected_window(), w1);
    keys(&mut ed, "C-w C-p");
    assert_eq!(ed.selected_window(), w3);
    check(&ed);
}

// ----- deleting, moving, resizing --------------------------------------------------------------

// spec: core/windows#R24
#[test]
fn deleting_a_window_gives_its_space_away_and_selects_the_last_used_one() {
    let mut ed = evil();
    let w1 = ed.selected_window();
    let w2 = ed.split_window(w1, Direction::Right, None).unwrap();
    let w3 = ed.split_window(w2, Direction::Right, None).unwrap();
    assert!(close(rect(&ed, w1).width, 0.5) && close(rect(&ed, w3).width, 0.25));

    // delete-window: the space goes to the neighbour.
    ed.select_window(w3).unwrap();
    ed.select_window(w1).unwrap();
    ed.delete_window(w1).unwrap();
    assert_eq!(
        ed.selected_window(),
        w3,
        "the most recently selected other window"
    );
    assert!(close(rect(&ed, w2).width, 0.75) && close(rect(&ed, w3).width, 0.25));

    // evil-window-delete balances what is left of the split.
    let w4 = ed.split_window(w3, Direction::Right, Some(0.2)).unwrap();
    assert!(close(rect(&ed, w4).width, 0.05));
    assert_eq!(keys(&mut ed, "C-w c"), ran("evil-window-delete"));
    assert_eq!(ed.windows(), vec![w2, w4]);
    assert!(close(rect(&ed, w2).width, 0.5) && close(rect(&ed, w4).width, 0.5));

    keys(&mut ed, "C-w v");
    assert_eq!(keys(&mut ed, "C-w o"), ran("delete-other-windows"));
    assert_eq!(ed.window_count(), 1);
    assert_eq!(rect(&ed, ed.selected_window()), Rect::UNIT);
    let outcome = keys(&mut ed, "C-w c");
    assert_eq!(failed_kind(&outcome), WINDOW_ERROR);
    assert_eq!(ed.buffers(), vec![1], "deleting windows removes no buffer");
    check(&ed);
}

// spec: core/windows#R24
#[test]
fn evil_quit_deletes_the_window_and_quits_from_the_last() {
    let mut ed = evil();
    keys(&mut ed, "C-w v");
    assert_eq!(keys(&mut ed, "C-w q"), ran("evil-quit"));
    assert_eq!(ed.window_count(), 1);
    assert!(!ed.take_requests().quit);
    // From the last it asks, though nothing would be lost: one key answers.
    for no in ["n", "C-g"] {
        keys(&mut ed, "C-w q");
        assert_eq!(ed.minibuffer().unwrap().prompt(), "Quit edom? (y or n) ");
        keys(&mut ed, no);
        assert!(
            ed.minibuffer().is_none() && !ed.take_requests().quit,
            "{no}"
        );
    }
    keys(&mut ed, "C-w q");
    assert!(!ed.take_requests().quit);
    keys(&mut ed, "y");
    assert!(ed.take_requests().quit);
    assert_eq!(ed.command("evil-quit").unwrap().effect, Effect::External);
}

// spec: core/windows#R26, core/windows#R35
#[test]
fn rotating_moves_the_windows_through_the_places() {
    let mut ed = evil();
    let a = buffer_with(&mut ed, "a", "a");
    let b = buffer_with(&mut ed, "b", "b");
    let (w1, w2, w3) = three(&mut ed);
    ed.set_window_buffer(w2, a).unwrap();
    ed.set_window_buffer(w3, b).unwrap();
    let places: Vec<Rect> = ed.windows().iter().map(|w| rect(&ed, *w)).collect();
    let shown = |ed: &Editor| -> Vec<BufferId> {
        ed.windows()
            .iter()
            .map(|w| ed.window_buffer(*w).unwrap())
            .collect()
    };
    assert_eq!(shown(&ed), vec![1, a, b]);

    assert_eq!(keys(&mut ed, "C-w r"), ran("evil-window-rotate-downwards"));
    assert_eq!(shown(&ed), vec![b, 1, a]);
    assert_eq!(ed.windows(), vec![w3, w1, w2]);
    // The selection goes with the content, and the places keep their sizes.
    assert_eq!(ed.selected_window(), w1);
    assert_eq!(rect(&ed, w1), places[1]);
    assert_eq!(keys(&mut ed, "C-w R"), ran("evil-window-rotate-upwards"));
    assert_eq!(shown(&ed), vec![1, a, b]);
    keys(&mut ed, "C-w C-r");
    keys(&mut ed, "C-w C-S-r");
    assert_eq!(ed.windows(), vec![w1, w2, w3]);
    let after: Vec<Rect> = ed.windows().iter().map(|w| rect(&ed, *w)).collect();
    assert_eq!(places, after);
    check(&ed);
}

// spec: core/windows#R26, core/windows#R35
#[test]
fn a_window_moves_to_an_edge_and_swaps_with_a_neighbour() {
    let mut ed = evil();
    let (w1, w2, w3) = three(&mut ed);
    ed.select_window(w3).unwrap();
    assert_eq!(keys(&mut ed, "C-w K"), ran("evil-window-move-very-top"));
    assert_eq!(ed.windows(), vec![w3, w1, w2]);
    assert_eq!(ed.selected_window(), w3);
    let top = rect(&ed, w3);
    assert!(close(top.width, 1.0) && close(top.height, 0.5) && close(top.y, 0.0));
    assert!(close(rect(&ed, w1).width, 0.5) && close(rect(&ed, w2).y, 0.5));

    assert_eq!(keys(&mut ed, "C-w L"), ran("evil-window-move-far-right"));
    assert_eq!(ed.windows(), vec![w1, w2, w3]);
    assert!(close(rect(&ed, w3).height, 1.0));
    keys(&mut ed, "C-w C-S-h");
    assert_eq!(ed.windows()[0], w3);
    keys(&mut ed, "C-w J");
    assert!(close(rect(&ed, w3).y + rect(&ed, w3).height, 1.0) && close(rect(&ed, w3).width, 1.0));

    // Now `[[w1 | w2] / w3]`. Swap w1 with its right neighbour.
    ed.select_window(w1).unwrap();
    assert_eq!(
        ed.run_command("windmove-swap-states-right", None),
        ran("windmove-swap-states-right")
    );
    assert_eq!(ed.windows(), vec![w2, w1, w3]);
    assert_eq!(ed.selected_window(), w1);
    assert_eq!(
        failed_kind(&ed.run_command("windmove-swap-states-right", None)),
        WINDOW_ERROR
    );
    check(&ed);
}

// spec: core/windows#R28
#[test]
fn windows_are_resized_in_lines_and_columns() {
    let mut ed = evil();
    let w1 = ed.selected_window();
    let w2 = ed.split_window(w1, Direction::Right, None).unwrap();
    // 40 of 80 columns each.
    assert_eq!(ed.window_size(w1), Some((24, 40)));
    assert_eq!(keys(&mut ed, "5 C-w >"), ran("evil-window-increase-width"));
    assert!(close(rect(&ed, w1).width, 45.0 / 80.0));
    assert_eq!(keys(&mut ed, "C-w <"), ran("evil-window-decrease-width"));
    assert!(close(rect(&ed, w1).width, 44.0 / 80.0));
    assert_eq!(keys(&mut ed, "2 0 C-w |"), ran("evil-window-set-width"));
    assert!(close(rect(&ed, w1).width, 0.25));
    // Without a count: as wide as it can be. The other keeps a minimum.
    keys(&mut ed, "C-w |");
    assert!(close(rect(&ed, w2).width, 0.04));
    assert_eq!(keys(&mut ed, "C-w ="), ran("balance-windows"));
    assert!(close(rect(&ed, w1).width, 0.5));

    // There is nothing above or below to take height from.
    assert_eq!(failed_kind(&keys(&mut ed, "C-w +")), WINDOW_ERROR);
    let w3 = ed.split_window(w1, Direction::Down, None).unwrap();
    assert_eq!(keys(&mut ed, "3 C-w +"), ran("evil-window-increase-height"));
    assert!(close(rect(&ed, w1).height, 15.0 / 24.0));
    assert_eq!(keys(&mut ed, "C-w -"), ran("evil-window-decrease-height"));
    assert!(close(rect(&ed, w1).height, 14.0 / 24.0));
    keys(&mut ed, "6 C-w _");
    assert!(close(rect(&ed, w1).height, 0.25));
    keys(&mut ed, "C-w C-_");
    assert!(close(rect(&ed, w3).height, 0.04));
    assert_eq!(
        ed.resize_window(w1, Axis::Rows, f64::NAN).unwrap_err().kind,
        WINDOW_ERROR
    );
    check(&ed);
}

/// A buffer shown beside another opens wide, however little it says yet.
// spec: lisp/control-library#R143
#[test]
fn a_buffer_shown_beside_another_opens_wide_whatever_it_says() {
    const AREA: usize = 200;
    let mut ed = evil();
    let base = ed.selected_window();
    let file = ed.window_buffer(base).unwrap();
    ed.set_window_size(base, 40, AREA).unwrap();
    let columns = |ed: &Editor, buffer| {
        let windows = ed.buffer_windows(buffer);
        assert_eq!(windows.len(), 1);
        (ed.window_rect(windows[0]).unwrap().width * AREA as f64).round() as usize
    };
    // As wide as it may get, with a line of a few characters.
    let info = buffer_with(&mut ed, "info", "Loading\n");
    ed.display_buffer_beside(info, file, false).unwrap();
    assert_eq!(columns(&ed, info), 80);
    ed.display_buffer_beside(info, file, false).unwrap();
    assert_eq!(columns(&ed, info), 80);
    // Beside a window that has half the area, half of that.
    let shown = ed.buffer_windows(info)[0];
    ed.delete_window(shown).unwrap();
    let other = ed.split_window(base, Direction::Right, None).unwrap();
    let scratch = buffer_with(&mut ed, "other", "");
    ed.set_window_buffer(other, scratch).unwrap();
    ed.display_buffer_beside(info, file, false).unwrap();
    assert_eq!((columns(&ed, info), columns(&ed, file)), (50, 50));
    assert_eq!(columns(&ed, scratch), 100);
}

/// `fit-window-to-buffer`: as wide as the widest line and a column, or as high as the
/// lines, between the bounds; along the axis of the window's split only.
// spec: core/windows#R86
#[test]
fn windows_are_fitted_to_their_buffers() {
    let mut ed = evil();
    let w1 = ed.selected_window();
    assert_eq!(ed.window_split_axis(w1), None);
    let w2 = ed.split_window(w1, Direction::Right, None).unwrap();
    assert_eq!(ed.window_split_axis(w2), Some(Axis::Columns));
    let fitted = buffer_with(&mut ed, "fitted", "abc\nabcdefghij\n");
    ed.set_window_buffer(w2, fitted).unwrap();
    // 80 columns, 24 lines: the widest line has 10 characters.
    assert_eq!(
        ed.fit_window_to_buffer(w2, Axis::Columns, 1, 80).ok(),
        Some(11)
    );
    assert_eq!(ed.window_size(w2), Some((24, 11)));
    assert!(close(rect(&ed, w2).width, 11.0 / 80.0));
    assert_eq!(
        ed.fit_window_to_buffer(w2, Axis::Columns, 20, 80).ok(),
        Some(20)
    );
    assert_eq!(
        ed.fit_window_to_buffer(w2, Axis::Columns, 1, 5).ok(),
        Some(5)
    );
    // Nothing above or below to take height from.
    assert_eq!(
        ed.fit_window_to_buffer(w2, Axis::Rows, 1, 24)
            .unwrap_err()
            .kind,
        WINDOW_ERROR
    );

    let w3 = ed.split_window(w2, Direction::Down, None).unwrap();
    assert_eq!(ed.window_split_axis(w3), Some(Axis::Rows));
    // Two lines: the final newline starts none.
    assert_eq!(ed.fit_window_to_buffer(w3, Axis::Rows, 1, 24).ok(), Some(2));
    assert!(close(rect(&ed, w3).height, 2.0 / 24.0));

    // The command fits the selected window along its split's axis.
    ed.select_window(w2).unwrap();
    assert_eq!(
        ed.run_command_with_args("fit-window-to-buffer", None, vec![]),
        ran("fit-window-to-buffer")
    );
    assert_eq!(ed.window_size(w2).map(|s| s.0), Some(2));
    ed.delete_other_windows(w2).unwrap();
    assert_eq!(
        failed_kind(&ed.run_command_with_args("fit-window-to-buffer", None, vec![])),
        WINDOW_ERROR
    );
    check(&ed);
}

// ----- buffers ---------------------------------------------------------------------------------

// spec: core/windows#R37
#[test]
fn switching_buffers_changes_the_selected_window_only() {
    let mut ed = evil();
    let a = buffer_with(&mut ed, "a", "aaa");
    let b = buffer_with(&mut ed, "b", "bbb");
    let w1 = ed.selected_window();
    ed.switch_to_buffer(a).unwrap();
    keys(&mut ed, "C-w v");
    let w2 = ed.selected_window();
    ed.switch_to_buffer(b).unwrap();
    assert_eq!(
        (ed.window_buffer(w1), ed.window_buffer(w2)),
        (Some(a), Some(b))
    );
    assert_eq!(ed.buffer_windows(a), vec![w1]);

    // SPC b l is the window's last buffer, not the workspace's.
    assert_eq!(
        keys(&mut ed, "SPC b l"),
        ran("evil-switch-to-windows-last-buffer")
    );
    assert_eq!(ed.window_buffer(w2), Some(a));
    keys(&mut ed, "C-w h");
    keys(&mut ed, "SPC b l");
    assert_eq!(
        ed.window_buffer(w1),
        Some(1),
        "w1 showed *scratch* before a"
    );
    assert_eq!(ed.window_buffer(w2), Some(a));
    // A buffer of another workspace cannot be put into a window here.
    let elsewhere = second_workspace(&mut ed);
    let foreign = ed.workspace_current_buffer(elsewhere).unwrap();
    assert_eq!(
        ed.set_window_buffer(w1, foreign).unwrap_err().kind,
        WINDOW_ERROR
    );
    check(&ed);
}

// spec: core/windows#R45
#[test]
fn killing_a_buffer_gives_every_window_that_showed_it_another() {
    let mut ed = example_config::editor();
    let a = buffer_with(&mut ed, "a", "aaa");
    let b = buffer_with(&mut ed, "b", "bbb");
    let w1 = ed.selected_window();
    ed.switch_to_buffer(b).unwrap();
    ed.switch_to_buffer(a).unwrap();
    // w2 has shown nothing but a; w3 showed *scratch* before.
    let w2 = ed.split_window(w1, Direction::Right, None).unwrap();
    let w3 = ed.split_window(w2, Direction::Down, None).unwrap();
    ed.set_window_buffer(w3, 1).unwrap();
    ed.set_window_buffer(w3, a).unwrap();
    assert_eq!(ed.buffer_windows(a), vec![w1, w2, w3]);

    assert_eq!(
        ed.run_command("kill-current-buffer", None),
        ran("kill-current-buffer")
    );
    assert!(ed.buffer_windows(a).is_empty());
    assert_eq!(ed.window_count(), 3, "no window is deleted");
    // The selected window goes back to what it showed before; the one that showed nothing
    // else takes the workspace's most recently used buffer no other window shows; the last
    // has only buffers another window shows left, and takes the first of its own history.
    assert_eq!(ed.window_buffer(w1), Some(b));
    assert_eq!(ed.window_buffer(w2), Some(1));
    assert_eq!(ed.window_buffer(w3), Some(1));
    assert_eq!(ed.current_buffer(), b);
    check(&ed);

    // The last buffers go: every window shows the new *scratch*.
    ed.remove_buffer(b).unwrap();
    check(&ed);
    ed.remove_buffer(1).unwrap();
    let scratch = ed.current_buffer();
    assert_eq!(ed.buffer_name(scratch), Some("*scratch*"));
    for window in [w1, w2, w3] {
        assert_eq!(ed.window_buffer(window), Some(scratch));
    }
    check(&ed);
}

// spec: core/windows#R38
#[test]
fn other_window_commands_use_another_window_or_make_one() {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me/proj");
    fs.add_file("/home/me/proj/notes.txt", "alpha\nbeta\n");
    let mut ed = evil();
    ed.set_file_system(fs);
    let w1 = ed.selected_window();

    // SPC > is find-file-other-window in the owner's keybinds.el.
    assert_eq!(keys(&mut ed, "SPC >"), ran("find-file-other-window"));
    type_str(&mut ed, "notes.txt");
    keys(&mut ed, "RET");
    assert_eq!(ed.window_count(), 2);
    let w2 = ed.selected_window();
    assert_ne!(w1, w2);
    assert_eq!(ed.buffer_name(ed.current_buffer()), Some("notes.txt"));
    assert_eq!(ed.window_buffer(w1), Some(1));
    // 24 lines, 80 columns: split-window-sensibly splits below.
    assert!(close(rect(&ed, w2).y, 0.5));

    // With two windows the other one is used.
    keys(&mut ed, "C-x 4 b");
    type_str(&mut ed, "notes");
    assert_eq!(keys(&mut ed, "RET"), ran("switch-to-buffer-other-window"));
    assert_eq!(ed.selected_window(), w1);
    assert_eq!(ed.window_count(), 2);
    assert_eq!(ed.buffer_windows(ed.current_buffer()), vec![w1, w2]);

    // A file that cannot be visited leaves the windows as they were. (A directory can be:
    // it opens in dired.)
    keys(&mut ed, "C-w o");
    keys(&mut ed, "C-x 4 f");
    type_str(&mut ed, "nowhere/");
    assert!(matches!(keys(&mut ed, "M-RET"), KeyOutcome::Failed { .. }));
    assert_eq!(ed.window_count(), 1);
    assert_eq!(ed.selected_window(), w1);

    assert_eq!(keys(&mut ed, "C-w n"), ran("evil-window-new"));
    assert_eq!(ed.window_count(), 2);
    assert_eq!(ed.buffer_name(ed.current_buffer()), Some("*new*"));
    assert_eq!(ed.text(), "");
    check(&ed);
}

// ----- the minibuffer --------------------------------------------------------------------------

#[test]
// spec: core/windows#R31, core/windows#R60
fn window_commands_are_refused_while_a_prompt_is_open() {
    let mut ed = evil();
    let w1 = ed.selected_window();
    let w2 = ed.split_window(w1, Direction::Right, Some(0.25)).unwrap();
    keys(&mut ed, "C-x b");
    assert!(ed.minibuffer().is_some());
    assert_eq!(ed.selected_window(), w1, "the window the prompt came from");

    // Normal state in the minibuffer: the window keys reach their commands, which refuse.
    keys(&mut ed, "ESC");
    for key in [
        "M-l", "C-w l", "C-w v", "C-w c", "C-w o", "C-w r", "C-w u", "SPC w s", "SPC w w",
    ] {
        assert_eq!(failed_kind(&keys(&mut ed, key)), MINIBUFFER_ACTIVE, "{key}");
    }
    assert!(ed.minibuffer().is_some(), "the prompt stays open");
    assert_eq!((ed.selected_window(), ed.window_count()), (w1, 2));
    assert_eq!(
        ed.split_window(w1, Direction::Down, None).unwrap_err().kind,
        MINIBUFFER_ACTIVE
    );
    assert_eq!(ed.select_window(w2).unwrap_err().kind, MINIBUFFER_ACTIVE);
    // Sizes may change under a prompt, as in Emacs.
    assert_eq!(keys(&mut ed, "C-w ="), ran("balance-windows"));
    assert!(close(rect(&ed, w2).width, 0.5));
    // And so may the mouse's: dragging a border, double-clicking it.
    ed.set_window_edge(w1, Axis::Columns, 0.3, 0.0).unwrap();
    assert!(close(rect(&ed, w2).width, 0.7));
    ed.balance_window_edge(w1, Axis::Columns).unwrap();
    assert!(close(rect(&ed, w2).width, 0.5));
    // The layout the front end reads still shows the windows, w1 selected.
    assert_eq!(ed.window_layout().windows().len(), 2);
    keys(&mut ed, "C-g");
    assert!(ed.minibuffer().is_none());
    assert_eq!(ed.current_buffer(), 1);
    check(&ed);
}

// spec: core/windows#R45
#[test]
fn killing_the_buffer_under_a_prompt_fixes_every_window() {
    let mut ed = example_config::editor();
    let a = buffer_with(&mut ed, "a", "aaa");
    ed.switch_to_buffer(a).unwrap();
    let w1 = ed.selected_window();
    let w2 = ed.split_window(w1, Direction::Right, None).unwrap();
    keys(&mut ed, "C-x b");
    ed.remove_buffer(a).unwrap();
    assert_eq!(ed.main_buffer(), 1);
    assert_eq!(
        (ed.window_buffer(w1), ed.window_buffer(w2)),
        (Some(1), Some(1))
    );
    keys(&mut ed, "C-g");
    assert_eq!(ed.current_buffer(), 1);
    check(&ed);
}

// ----- describe-key and the key table ----------------------------------------------------------

#[test]
fn describe_key_explains_the_window_keys() {
    let mut ed = evil();
    for (key, layer, command) in [
        ("C-w v", EVIL_MOTION_LAYER, "evil-window-vsplit"),
        ("SPC w v", EVIL_LEADER_LAYER, "evil-window-vsplit"),
        ("C-w C-w", EVIL_MOTION_LAYER, "evil-window-next"),
        ("SPC w u", EVIL_LEADER_LAYER, "winner-undo"),
        ("C-w U", EVIL_MOTION_LAYER, "winner-redo"),
        ("C-w C-S-h", EVIL_MOTION_LAYER, "evil-window-move-far-left"),
        ("M-h", EVIL_MOTION_LAYER, "evil-window-left"),
        ("M-l", EVIL_MOTION_LAYER, "evil-window-right"),
        ("C-x 2", GLOBAL_LAYER, "split-window-below"),
        ("SPC >", EVIL_LEADER_LAYER, "find-file-other-window"),
    ] {
        let description = ed
            .describe_key(&key.parse().unwrap())
            .unwrap_or_else(|| panic!("{key}"));
        assert_eq!(description.command, command, "{key}");
        assert_eq!(description.layer, layer, "{key}");
        let spec = description.spec.expect("defined");
        assert!(spec.source.file.ends_with("window/commands.rs"));
        assert!(!spec.doc.is_empty());
    }
    // Interactively.
    keys(&mut ed, "SPC h k");
    assert_eq!(keys(&mut ed, "C-w s"), ran("describe-key"));
    let message = ed.help_text().unwrap();
    assert!(
        message.contains("C-w s runs the command evil-window-split (effect: local)"),
        "{message}"
    );
    // The window *Help* is shown in, and nothing else: the described key did not run.
    assert_eq!(ed.window_count(), 2, "the described key did not run");
    ed.delete_other_windows(ed.selected_window()).unwrap();

    // C-w is the window map in normal and visual state and deletes a word in insert state,
    // as in evil.
    assert_eq!(keys(&mut ed, "C-w"), KeyOutcome::Pending);
    keys(&mut ed, "ESC");
    keys(&mut ed, "i");
    assert_eq!(keys(&mut ed, "C-w"), ran("evil-delete-backward-word"));
}

#[test]
fn the_window_map_is_evils_with_the_owners_winner_keys() {
    let ed = evil();
    // evil-maps.el of evil 1.15.0, without C-f (ffap-other-window), plus u and U.
    let expected = [
        "+", "-", "<", "=", ">", "C-H", "C-J", "C-K", "C-L", "C-R", "C-S", "C-W", "C-_", "C-b",
        "C-c", "C-n", "C-o", "C-p", "C-r", "C-s", "C-t", "C-v", "C-w", "H", "J", "K", "L", "R",
        "S", "U", "W", "_", "b", "c", "h", "j", "k", "l", "n", "o", "p", "q", "r", "s", "t", "u",
        "v", "w", "|",
    ];
    // One keymap, evil's evil-window-map, under C-w and SPC w (decision 0145).
    for (layer, prefix) in [(EVIL_MOTION_LAYER, "C-w"), (EVIL_LEADER_LAYER, "SPC w")] {
        assert!(ed
            .layer_keymaps(layer)
            .unwrap()
            .iter()
            .any(|(key, map)| key.to_string() == prefix && map == "evil-window-map"));
    }
    {
        let (layer, prefix) = ("evil-window-map", "");
        let bindings = ed.layer_bindings(layer).unwrap();
        let mut bound: Vec<(String, String)> = bindings
            .iter()
            .filter_map(|(key, command)| {
                let key = key.to_string();
                key.strip_prefix(prefix)
                    .map(|rest| (rest.to_owned(), command.clone()))
            })
            .collect();
        bound.sort();
        let names: Vec<&str> = bound.iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(names, expected, "{layer}");
        for (key, command) in &bound {
            let spec = ed
                .command(command)
                .unwrap_or_else(|| panic!("{key}: {command}"));
            assert!(!spec.doc.is_empty());
        }
    }
    // Reachable from M-x: every window command is a named command.
    for name in [
        "evil-window-split",
        "evil-window-vsplit",
        "evil-window-delete",
        "delete-other-windows",
        "evil-window-left",
        "evil-window-next",
        "evil-window-rotate-downwards",
        "evil-window-move-far-left",
        "windmove-swap-states-left",
        "balance-windows",
        "evil-window-increase-height",
        "winner-undo",
        "enlarge-window-horizontally",
    ] {
        assert_eq!(ed.command(name).unwrap().effect, Effect::Local, "{name}");
    }
}

// ----- window configurations -------------------------------------------------------------------

// spec: core/windows#R41, core/windows#R42, core/windows#R43
#[test]
fn winner_undo_restores_window_configurations_and_text_undo_does_not() {
    let mut ed = evil();
    let a = buffer_with(&mut ed, "a", "aaa");
    let w1 = ed.selected_window();
    keys(&mut ed, "i");
    type_str(&mut ed, "text");
    keys(&mut ed, "ESC");
    let logged = ed.log().len();

    keys(&mut ed, "C-w v");
    let w2 = ed.selected_window();
    keys(&mut ed, "C-w s");
    assert_eq!(
        ed.log().len(),
        logged,
        "layout changes are not transactions"
    );
    keys(&mut ed, "C-x b");
    type_str(&mut ed, "a");
    keys(&mut ed, "RET");
    assert_eq!(ed.window_count(), 3);
    assert_eq!(ed.current_buffer(), a);

    // Text undo leaves the windows alone.
    keys(&mut ed, "C-w t");
    keys(&mut ed, "u");
    assert_eq!(ed.buffer(1).unwrap().text(), "");
    assert_eq!(ed.window_count(), 3);
    keys(&mut ed, "C-r");
    assert_eq!(ed.buffer(1).unwrap().text(), "text");
    let logged = ed.log().len();

    // Each command that changed the configuration is one step.
    assert_eq!(keys(&mut ed, "C-w u"), ran("winner-undo"));
    assert_eq!(ed.window_count(), 3);
    assert!(
        ed.buffer_windows(a).is_empty(),
        "the buffer switch is undone"
    );
    keys(&mut ed, "C-w u");
    assert_eq!(ed.windows(), vec![w1, w2]);
    assert!(close(rect(&ed, w1).width, 0.5));
    keys(&mut ed, "SPC w u");
    assert_eq!(ed.windows(), vec![w1]);
    assert_eq!(failed_kind(&keys(&mut ed, "C-w u")), WINDOW_ERROR);
    assert_eq!(ed.buffer(1).unwrap().text(), "text", "no text was touched");

    assert_eq!(keys(&mut ed, "C-w U"), ran("winner-redo"));
    assert_eq!(ed.windows(), vec![w1, w2]);
    keys(&mut ed, "C-w U");
    keys(&mut ed, "C-w U");
    assert_eq!(ed.window_count(), 3);
    assert_eq!(ed.buffer_windows(a).len(), 1);
    assert_eq!(failed_kind(&keys(&mut ed, "C-w U")), WINDOW_ERROR);
    check(&ed);

    // A configuration whose buffer is gone comes back without that window.
    ed.remove_buffer(a).unwrap();
    assert_eq!(ed.window_count(), 3);
    keys(&mut ed, "C-w u");
    assert_eq!(ed.windows(), vec![w1, w2]);
    check(&ed);
    // A new change after going back drops what could be redone.
    keys(&mut ed, "C-w o");
    assert_eq!(failed_kind(&keys(&mut ed, "C-w U")), WINDOW_ERROR);
    keys(&mut ed, "C-w u");
    assert_eq!(ed.window_count(), 2);
    assert_eq!(ed.log().len(), logged, "no window command touched the log");
    check(&ed);
}

// ----- scrolling -------------------------------------------------------------------------------

// spec: core/windows#R40
#[test]
fn each_window_scrolls_on_its_own_and_keeps_its_point_in_view() {
    let mut ed = example_config::editor();
    insert(&mut ed, 1, 0, &lines(100));
    ed.set_point(1, 0).unwrap();
    let w1 = ed.selected_window();
    ed.set_window_size(w1, 10, 80).unwrap();
    assert_eq!(ed.window_size(w1), Some((10, 80)));
    assert_eq!(ed.window_top_line(w1), Some(0));

    keys(&mut ed, "C-u 5 0 C-n");
    assert_eq!(
        ed.window_top_line(w1),
        Some(41),
        "point on the last line shown"
    );
    // Moving back inside the lines shown does not scroll.
    keys(&mut ed, "C-u 5 C-p");
    assert_eq!(ed.window_top_line(w1), Some(41));
    assert_eq!(
        ed.window_start(w1),
        Some(ed.buffer(1).unwrap().line_start(41))
    );
    keys(&mut ed, "C-u 1 0 C-p");
    assert_eq!(ed.window_top_line(w1), Some(35));

    // A split copies the scroll position; from then on each window has its own.
    let w2 = ed.split_window(w1, Direction::Right, None).unwrap();
    ed.set_window_size(w1, 10, 40).unwrap();
    ed.set_window_size(w2, 10, 40).unwrap();
    assert_eq!(ed.window_top_line(w2), Some(35));
    ed.select_window(w2).unwrap();
    keys(&mut ed, "M-<");
    assert_eq!(
        (ed.window_top_line(w1), ed.window_top_line(w2)),
        (Some(35), Some(0))
    );

    // Lines inserted above a window's first line do not move what it shows.
    insert(&mut ed, 1, 0, "new\nnew\n");
    assert_eq!(ed.window_top_line(w1), Some(37));
    let view = ed.window_view(w1).unwrap();
    assert_eq!(
        (view.top_line, view.lines, view.mode_line.line),
        (37, 10, 38)
    );

    // A scroll request scrolls the selected window, here, and only it.
    ed.set_point(1, ed.buffer(1).unwrap().line_start(5))
        .unwrap();
    ed.request_scroll(3);
    assert_eq!(
        (ed.window_top_line(w1), ed.window_top_line(w2)),
        (Some(37), Some(3))
    );
    assert_eq!(ed.take_window_scrolls(), vec![]);
    // Scrolled past point, the window comes back as far as point.
    ed.request_scroll(10);
    assert_eq!(ed.window_top_line(w2), Some(5));
    ed.set_window_start(w1, ed.buffer(1).unwrap().line_start(60) + 2)
        .unwrap();
    assert_eq!(
        ed.window_top_line(w1),
        Some(37),
        "back to where its point is"
    );
    check(&ed);
}

// spec: core/windows#R40
#[test]
fn evil_scrolling_moves_the_selected_windows_view_with_point() {
    let mut ed = evil();
    insert(&mut ed, 1, 0, &lines(100));
    ed.set_point(1, 0).unwrap();
    let w1 = ed.selected_window();
    ed.set_window_size(w1, 10, 80).unwrap();
    keys(&mut ed, "C-d");
    assert_eq!(ed.window_top_line(w1), Some(5));
    assert_eq!(ed.window_view(w1).unwrap().mode_line.line, 6);
    keys(&mut ed, "C-u");
    assert_eq!(ed.window_top_line(w1), Some(0));
    // A buffer of lines is scrolled here: nothing is left for a front end to do.
    assert!(ed.take_window_scrolls().is_empty());
}

// spec: core/windows#R40
#[test]
fn j_and_k_scroll_only_after_crossing_the_visible_edge() {
    let mut ed = evil();
    insert(&mut ed, 1, 0, &lines(10));
    ed.set_point(1, 0).unwrap();
    let window = ed.selected_window();
    ed.set_window_size(window, 3, 80).unwrap();
    for (motion, top) in [
        ("2 j", 0),
        ("j", 1),
        ("j", 2),
        ("2 k", 2),
        ("k", 1),
        ("k", 0),
    ] {
        keys(&mut ed, motion);
        assert_eq!(ed.window_top_line(window), Some(top), "{motion}");
    }
}

// spec: core/windows#R40a
#[test]
// spec: core/windows#R61
fn a_rendered_pages_scroll_requests_go_to_the_front_end_by_window() {
    let mut ed = example_config::editor();
    let page = ed.create_buffer("page");
    let content = NodeSpec::Element {
        name: "div".to_owned(),
        attrs: Vec::new(),
        children: vec![NodeSpec::Text("one two three".to_owned())],
    };
    ed.attach_document(page, &content).unwrap();
    let w1 = ed.selected_window();
    let w2 = ed.split_window(w1, Direction::Right, None).unwrap();
    ed.set_window_buffer(w2, page).unwrap();
    ed.select_window(w2).unwrap();
    assert!(ed.window_view(w2).unwrap().mode_line.rendered);
    ed.request_scroll(3);
    ed.request_scroll(2);
    assert_eq!(ed.take_window_scrolls(), vec![(w2, 5)]);
    assert_eq!(ed.take_window_scrolls(), vec![]);
    // The wheel's lines too.
    assert!(ed.scroll_window_lines(w2, 4));
    assert_eq!(ed.take_window_scrolls(), vec![(w2, 4)]);
    // A deleted window's requests go with it.
    ed.request_scroll(1);
    ed.delete_window(w2).unwrap();
    assert_eq!(ed.take_window_scrolls(), vec![]);
    check(&ed);
}

// ----- the layout a front end reads ------------------------------------------------------------

// spec: core/windows#R40c
#[test]
fn the_layout_is_a_tree_of_splits_with_shares_and_views() {
    let mut ed = example_config::editor();
    type_str(&mut ed, "ab\ncd");
    let (w1, w2, w3) = three(&mut ed);
    ed.set_window_point(w2, 1).unwrap();
    let revision = ed.window_layout_revision();
    let layout = ed.window_layout();
    let WindowLayout::Split {
        axis: Axis::Columns,
        rect: whole,
        children,
    } = &layout
    else {
        panic!("{layout:?}")
    };
    assert_eq!(*whole, Rect::UNIT);
    assert_eq!(children.len(), 2);
    assert!(close(children[0].0, 0.5) && close(children[1].0, 0.5));
    let WindowLayout::Window(left) = &children[0].1 else {
        panic!("a window on the left")
    };
    assert_eq!((left.id, left.selected, left.point), (w1, true, 5));
    let WindowLayout::Split {
        axis: Axis::Rows,
        rect: right,
        children: stacked,
    } = &children[1].1
    else {
        panic!("rows on the right")
    };
    assert!(close(right.x, 0.5) && close(right.height, 1.0));
    assert_eq!(stacked.len(), 2);

    let views = layout.windows();
    let ids: Vec<WindowId> = views.iter().map(|v| v.id).collect();
    assert_eq!(ids, vec![w1, w2, w3]);
    assert_eq!(views.iter().filter(|v| v.selected).count(), 1);
    assert_eq!(
        (
            views[1].point,
            views[1].mode_line.line,
            views[1].mode_line.column
        ),
        (1, 1, 1)
    );
    assert_eq!(
        (
            views[2].point,
            views[2].mode_line.line,
            views[2].mode_line.column
        ),
        (5, 2, 2)
    );
    assert_eq!(views[2].rect, rect(&ed, w3));
    assert_eq!((views[2].lines, views[2].columns), (12, 40));
    assert_eq!(ed.window_view(w3).as_ref(), Some(views[2]));

    // Typing and moving point do not change the revision; layout changes do.
    type_str(&mut ed, "x");
    keys(&mut ed, "C-b");
    assert_eq!(ed.window_layout_revision(), revision);
    ed.select_window(w3).unwrap();
    let selected = ed.window_layout_revision();
    assert!(selected > revision);
    ed.resize_window(w1, Axis::Columns, 0.1).unwrap();
    assert!(ed.window_layout_revision() > selected);
    assert_eq!(ed.window_view(99), None);
}

// ----- workspaces ------------------------------------------------------------------------------

// spec: core/windows#R5, core/windows#R56, core/windows#R58
#[test]
fn each_workspace_has_its_own_windows_and_gets_them_back() {
    let mut ed = evil();
    type_str(&mut ed, "ihello");
    keys(&mut ed, "ESC");
    let home = ed.current_workspace();
    keys(&mut ed, "C-w v");
    keys(&mut ed, "C-w s");
    let here = ed.windows();
    let selected = ed.selected_window();
    let layout = format!("{:?}", ed.window_layout());

    let other = second_workspace(&mut ed);
    ed.switch_to_workspace(other).unwrap();
    assert_eq!(ed.window_count(), 1);
    assert!(!here.contains(&ed.selected_window()));
    assert_eq!(ed.workspace_windows(home), here);
    keys(&mut ed, "C-w v");
    assert_eq!(ed.window_count(), 2);
    assert_eq!(ed.workspace_windows(home).len(), 3);

    ed.switch_to_workspace(home).unwrap();
    assert_eq!(ed.windows(), here);
    assert_eq!(ed.selected_window(), selected);
    assert_eq!(format!("{:?}", ed.window_layout()), layout);
    // Selecting a window of another workspace goes there.
    let away = ed.workspace_windows(other)[0];
    ed.select_window(away).unwrap();
    assert_eq!(ed.current_workspace(), other);
    assert_eq!(ed.selected_window(), away);
    // Closing a workspace takes its windows along.
    ed.close_workspace(other).unwrap();
    assert_eq!(ed.window_workspace(away), None);
    assert_eq!(ed.windows(), here);
    check(&ed);
}

// ----- properties ------------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum Edit {
    Split(usize, bool),
    Select(usize),
    Delete(usize),
    Type(char),
    Backspace,
    Goto(usize),
    Insert(usize, String),
    Remove(usize, usize),
    Rotate(bool),
    Move(usize),
}

fn edit() -> impl Strategy<Value = Edit> {
    prop_oneof![
        (0usize..8, any::<bool>()).prop_map(|(w, right)| Edit::Split(w, right)),
        (0usize..8).prop_map(Edit::Select),
        (0usize..8).prop_map(Edit::Delete),
        prop::sample::select(vec!['a', 'b', '\n']).prop_map(Edit::Type),
        Just(Edit::Backspace),
        (0usize..64).prop_map(Edit::Goto),
        (0usize..64, "[a-c\n]{1,4}").prop_map(|(at, text)| Edit::Insert(at, text)),
        (0usize..64, 0usize..6).prop_map(|(at, n)| Edit::Remove(at, n)),
        any::<bool>().prop_map(Edit::Rotate),
        (0usize..4).prop_map(Edit::Move),
    ]
}

proptest! {
    /// Windows on one buffer: every window's point follows the edits made from any other
    /// window the way a marker does, and the selected window's point is the buffer's.
    // spec: core/windows#R36
    #[test]
    fn window_points_follow_edits_like_markers(edits in prop::collection::vec(edit(), 1..80)) {
        let mut ed = example_config::editor();
        // The model: each window's point, by window id.
        let mut points: Vec<(WindowId, usize)> = vec![(ed.selected_window(), 0)];
        for step in edits {
            let selected = ed.selected_window();
            let len = ed.buffer(1).unwrap().len_chars();
            let at = |points: &[(WindowId, usize)], w: WindowId| {
                points.iter().find(|p| p.0 == w).unwrap().1
            };
            // An insertion of `n` characters at `pos`, or a deletion of `[pos, end)`.
            let inserted = |points: &mut Vec<(WindowId, usize)>, pos: usize, n: usize| {
                for (window, point) in points.iter_mut() {
                    // The selected window's point is the buffer's and advances; a mark
                    // stays before text inserted at it.
                    if pos < *point || (pos == *point && *window == selected) {
                        *point += n;
                    }
                }
            };
            let deleted = |points: &mut Vec<(WindowId, usize)>, pos: usize, end: usize| {
                for (_, point) in points.iter_mut() {
                    if *point >= end {
                        *point -= end - pos;
                    } else if *point > pos {
                        *point = pos;
                    }
                }
            };
            match step {
                Edit::Split(w, right) => {
                    let windows = ed.windows();
                    let target = windows[w % windows.len()];
                    let side = if right { Direction::Right } else { Direction::Down };
                    if let Ok(new) = ed.split_window(target, side, None) {
                        let point = at(&points, target);
                        points.push((new, point));
                    }
                }
                Edit::Select(w) => {
                    let windows = ed.windows();
                    ed.select_window(windows[w % windows.len()]).unwrap();
                }
                Edit::Delete(w) => {
                    let windows = ed.windows();
                    let target = windows[w % windows.len()];
                    if ed.delete_window(target).is_ok() {
                        points.retain(|p| p.0 != target);
                    }
                }
                Edit::Type(c) => {
                    let pos = at(&points, selected);
                    ed.handle_key(if c == '\n' { "RET".parse().unwrap() } else { KeyChord::char(c) });
                    inserted(&mut points, pos, 1);
                }
                Edit::Backspace => {
                    let pos = at(&points, selected);
                    keys(&mut ed, "DEL");
                    if pos > 0 {
                        deleted(&mut points, pos - 1, pos);
                    }
                }
                Edit::Goto(pos) => {
                    let pos = pos.min(len);
                    ed.set_point(1, pos).unwrap();
                    points.iter_mut().find(|p| p.0 == selected).unwrap().1 = pos;
                }
                Edit::Insert(pos, text) => {
                    let pos = pos.min(len);
                    insert(&mut ed, 1, pos, &text);
                    inserted(&mut points, pos, text.chars().count());
                }
                Edit::Remove(pos, n) => {
                    let pos = pos.min(len);
                    let end = (pos + n).min(len);
                    let op = Op::Delete { start: pos as u64, end: end as u64 };
                    ed.apply_ops(1, &[op], TxnSource::Lisp, None).unwrap();
                    deleted(&mut points, pos, end);
                }
                Edit::Rotate(forward) => ed.rotate_windows(forward).unwrap(),
                Edit::Move(side) => {
                    let side = [Direction::Left, Direction::Down, Direction::Up, Direction::Right][side];
                    ed.move_window_to_edge(ed.selected_window(), side).unwrap();
                }
            }
            ed.check_window_invariants().map_err(TestCaseError::fail)?;
            let len = ed.buffer(1).unwrap().len_chars();
            for (window, point) in &points {
                prop_assert_eq!(ed.window_point(*window), Some(*point), "window {}", window);
                prop_assert!(*point <= len);
            }
            prop_assert_eq!(ed.point(), at(&points, ed.selected_window()));
            prop_assert_eq!(points.len(), ed.window_count());
        }
    }
}

#[derive(Debug, Clone)]
enum Step {
    Keys(&'static str),
    Buffer(usize),
    Kill(usize),
    Workspace(usize),
    Type(char),
}

fn step() -> impl Strategy<Value = Step> {
    let commands = prop::sample::select(vec![
        "C-w v", "C-w s", "C-w c", "C-w o", "C-w w", "C-w W", "C-w h", "C-w j", "C-w k", "C-w l",
        "C-w r", "C-w R", "C-w H", "C-w J", "C-w K", "C-w L", "C-w =", "C-w +", "C-w -", "C-w <",
        "C-w >", "C-w _", "C-w |", "C-w u", "C-w U", "C-w n", "C-w p", "C-w t", "C-w b", "M-h",
        "M-j", "M-k", "M-l", "u", "C-r", "SPC b l", "SPC b ]", "G", "g g", "C-d", "C-u", "d d",
        "v", "ESC", "C-x b", "C-g", "SPC b d",
    ]);
    prop_oneof![
        6 => commands.prop_map(Step::Keys),
        1 => (0usize..6).prop_map(Step::Buffer),
        1 => (0usize..6).prop_map(Step::Kill),
        1 => (0usize..3).prop_map(Step::Workspace),
        2 => prop::sample::select(vec!['o', 'x', 'p', 'j', 'k']).prop_map(Step::Type),
    ]
}

proptest! {
    /// Whatever is done, the windows stay consistent: the layouts tile the window area,
    /// every window shows a buffer of its workspace that exists, the selected window shows
    /// the current buffer and owns its point, and what the front end reads is in range.
    // spec: core/windows#R2, core/windows#R3, core/windows#R20, core/windows#R36, core/windows#R47
    #[test]
    fn windows_stay_consistent(steps in prop::collection::vec(step(), 1..70)) {
        let mut ed = evil();
        insert(&mut ed, 1, 0, &lines(30));
        let home = ed.current_workspace();
        let second = second_workspace(&mut ed);
        let spaces = [home, second];
        for step in steps {
            match step {
                Step::Keys(sequence) => {
                    keys(&mut ed, sequence);
                }
                Step::Type(c) => {
                    ed.handle_key(KeyChord::char(c));
                }
                Step::Buffer(n) => {
                    let name = format!("b{n}");
                    let id = match ed.find_buffer(&name) {
                        Some(id) => id,
                        None => buffer_with(&mut ed, &name, &lines(n * 7)),
                    };
                    let _ = ed.switch_to_buffer(id);
                }
                Step::Kill(n) => {
                    if let Some(id) = ed.find_buffer(&format!("b{n}")) {
                        ed.remove_buffer(id).unwrap();
                    }
                }
                Step::Workspace(n) => {
                    let _ = ed.switch_to_workspace(spaces[n % spaces.len()]);
                }
            }
            ed.check_window_invariants().map_err(TestCaseError::fail)?;
            let layout = ed.window_layout();
            let views = layout.windows();
            prop_assert_eq!(views.len(), ed.window_count());
            prop_assert_eq!(views.iter().filter(|v| v.selected).count(), 1);
            for view in views {
                let buffer = ed.buffer(view.buffer).expect("a shown buffer exists");
                prop_assert!(view.point <= buffer.len_chars());
                prop_assert!(view.top_line < buffer.len_lines());
                prop_assert_eq!(view.start, buffer.line_start(view.top_line));
                let line = buffer.line_of(view.point);
                prop_assert!(
                    view.top_line <= line && line < view.top_line + view.lines,
                    "point on line {} outside {}+{}", line, view.top_line, view.lines
                );
                prop_assert!(view.rect.width > 0.0 && view.rect.height > 0.0);
                if view.selected && ed.minibuffer().is_none() {
                    prop_assert_eq!(view.point, ed.point());
                    prop_assert_eq!(view.buffer, ed.current_buffer());
                }
            }
        }
    }
}

/// TERM-0024: the wheel and the trackpad scroll a window as in Emacs: the view moves, and
/// point only as far as keeps it in view, in its column.
// spec: core/windows#R40a
#[test]
fn the_wheel_scrolls_a_window_and_drags_point_along_only_when_it_would_leave() {
    let mut ed = example_config::editor();
    insert(&mut ed, 1, 0, &lines(100));
    ed.set_point(1, 3).unwrap();
    let w1 = ed.selected_window();
    ed.set_window_size(w1, 10, 80).unwrap();
    assert!(ed.scroll_window_lines(w1, 4));
    assert_eq!(ed.window_top_line(w1), Some(4));
    let leaf = ed.buffer(1).unwrap();
    assert_eq!(
        leaf.line_of(ed.point()),
        4,
        "point came along to the first line"
    );
    assert_eq!(ed.point() - leaf.line_start(4), 3, "in its column");
    // Back up: point stays where it is while it is in view.
    assert!(ed.scroll_window_lines(w1, -2));
    assert_eq!(ed.window_top_line(w1), Some(2));
    assert_eq!(ed.buffer(1).unwrap().line_of(ed.point()), 4);
    // Up past the start: as far as the first line, then nothing moves.
    assert!(ed.scroll_window_lines(w1, -50));
    assert_eq!(ed.window_top_line(w1), Some(0));
    assert!(!ed.scroll_window_lines(w1, -1));
    // Commands do not undo it.
    keys(&mut ed, "C-f");
    assert!(ed.scroll_window_lines(w1, 30));
    keys(&mut ed, "C-f");
    assert_eq!(ed.window_top_line(w1), Some(30));
}

/// M-h/j/k/l stay with edom while a page or a terminal's program has the keyboard (as
/// s-h/j/k/l do), so a window can be left without leaving insert state.
// spec: input/keymaps#R30
#[test]
fn meta_h_j_k_l_are_kept_by_the_terminal_and_page_insert_layers() {
    let ed = evil();
    for layer in [
        edom_core::TERMINAL_INSERT_LAYER,
        edom_core::WEB_INSERT_LAYER,
    ] {
        let bindings = ed.layer_bindings(layer).unwrap();
        for (key, command) in [
            ("M-h", "windmove-left"),
            ("M-j", "windmove-down"),
            ("M-k", "windmove-up"),
            ("M-l", "windmove-right"),
        ] {
            assert!(
                bindings
                    .iter()
                    .any(|(k, c)| k.to_string() == key && c == command),
                "{layer} {key}"
            );
        }
    }
}

// ----- dragging borders ------------------------------------------------------------------------

/// Run `name` with `args` as the engine does for a drag.
fn run_args(ed: &mut Editor, name: &str, args: Vec<edom_core::Value>) -> KeyOutcome {
    ed.run_command_with_args(name, None, args)
}

fn edge_args(window: WindowId, axis: &str, numbers: &[i64]) -> Vec<edom_core::Value> {
    use edom_core::Value;
    let mut args = vec![Value::Int(window as i64), Value::Str(axis.to_owned())];
    args.extend(numbers.iter().map(|n| Value::Int(*n)));
    args
}

// spec: core/windows#R29
#[test]
fn moving_an_edge_changes_the_two_sides_of_its_border_and_is_one_winner_step() {
    let mut ed = evil();
    let (w1, w2, w3) = three(&mut ed);
    assert!(close(ed.window_edge(w1, Axis::Columns).unwrap(), 0.5));
    assert!(close(ed.window_edge(w2, Axis::Rows).unwrap(), 0.5));
    assert_eq!(ed.window_edge(w2, Axis::Columns), None);
    assert_eq!(ed.window_edge(w1, Axis::Rows), None);
    let revision = ed.window_layout_revision();
    // The splits above were made without commands: a command ends, so winner has them.
    run_args(&mut ed, "balance-windows", vec![]);
    // A drag: many small moves, each a command.
    ed.set_window_drag(true);
    for millionths in [480_000, 420_000, 350_000, 300_000] {
        let args = edge_args(w1, "columns", &[millionths]);
        assert_eq!(
            run_args(&mut ed, "move-window-edge", args),
            ran("move-window-edge")
        );
    }
    ed.set_window_drag(false);
    check(&ed);
    assert!(ed.window_layout_revision() > revision);
    assert!(close(rect(&ed, w1).width, 0.3));
    assert!(close(rect(&ed, w2).width, 0.7) && close(rect(&ed, w3).width, 0.7));
    assert!(
        close(rect(&ed, w2).height, 0.5),
        "the other axis is left alone"
    );
    // The bottom edge of the upper right window: its mode line's border.
    run_args(
        &mut ed,
        "move-window-edge",
        edge_args(w2, "rows", &[200_000]),
    );
    assert!(close(rect(&ed, w2).height, 0.2) && close(rect(&ed, w3).y, 0.2));
    assert!(close(rect(&ed, w1).height, 1.0));
    // The session keeps the shares as it keeps splits.
    let saved = ed.session();
    let mut back = evil();
    back.restore_session(&saved);
    let windows = back.windows();
    assert!(close(back.window_rect(windows[0]).unwrap().width, 0.3));
    assert!(close(back.window_rect(windows[1]).unwrap().height, 0.2));
    // The edge of the window area cannot be dragged.
    let outcome = run_args(
        &mut ed,
        "move-window-edge",
        edge_args(w2, "columns", &[900_000]),
    );
    assert_eq!(failed_kind(&outcome), WINDOW_ERROR);
    // Each drag is one window configuration: winner-undo goes back over the row border,
    // then over the whole drag of the column border.
    assert_eq!(keys(&mut ed, "C-w u"), ran("winner-undo"));
    assert!(close(rect(&ed, w2).height, 0.5));
    assert!(close(rect(&ed, w1).width, 0.3));
    assert_eq!(keys(&mut ed, "C-w u"), ran("winner-undo"));
    assert!(close(rect(&ed, w1).width, 0.5));
}

// spec: core/windows#R29
#[test]
fn an_edge_keeps_every_window_at_its_minimum() {
    let mut ed = evil();
    let (w1, w2, w3) = three(&mut ed);
    // The caller's minimum: a fifth of the window area.
    run_args(
        &mut ed,
        "move-window-edge",
        edge_args(w2, "rows", &[0, 200_000]),
    );
    assert!(close(rect(&ed, w2).height, 0.2));
    run_args(
        &mut ed,
        "move-window-edge",
        edge_args(w2, "rows", &[1_000_000, 200_000]),
    );
    assert!(close(rect(&ed, w3).height, 0.2));
    // Without one, the core's own: no window goes to nothing.
    ed.set_window_edge(w1, Axis::Columns, -5.0, 0.0).unwrap();
    assert!(rect(&ed, w1).width > 0.01);
    ed.set_window_edge(w1, Axis::Columns, 5.0, f64::NAN)
        .unwrap();
    assert!(rect(&ed, w2).width > 0.01);
    check(&ed);
    // Bad arguments say so.
    for args in [
        vec![],
        edge_args(w1, "diagonal", &[1]),
        edge_args(w1, "columns", &[]),
        edge_args(w1, "columns", &[1, 2, 3]),
        edge_args(99, "columns", &[1]),
    ] {
        let outcome = run_args(&mut ed, "move-window-edge", args);
        assert!(matches!(outcome, KeyOutcome::Failed { .. }), "{outcome:?}");
    }
}

// spec: core/windows#R29
#[test]
fn balancing_at_an_edge_balances_the_split_that_owns_it() {
    let mut ed = evil();
    let (w1, w2, w3) = three(&mut ed);
    ed.set_window_edge(w1, Axis::Columns, 0.2, 0.0).unwrap();
    ed.set_window_edge(w2, Axis::Rows, 0.8, 0.0).unwrap();
    assert_eq!(
        run_args(
            &mut ed,
            "balance-window-edge",
            edge_args(w1, "columns", &[])
        ),
        ran("balance-window-edge")
    );
    assert!(close(rect(&ed, w1).width, 0.5));
    assert!(
        close(rect(&ed, w3).height, 0.2),
        "the split inside keeps its shares"
    );
    run_args(&mut ed, "balance-window-edge", edge_args(w2, "rows", &[]));
    assert!(close(rect(&ed, w3).height, 0.5));
    let outcome = run_args(&mut ed, "balance-window-edge", edge_args(w3, "rows", &[]));
    assert_eq!(failed_kind(&outcome), WINDOW_ERROR);
}

/// F11 and C-s-f ask the front end to take the frame into full screen or out of it, once per
/// press: two presses before the front end looks cancel out.
// spec: core/windows#R88
#[test]
fn toggle_frame_fullscreen_asks_the_front_end() {
    let mut ed = evil();
    ed.take_requests();
    assert_eq!(keys(&mut ed, "<f11>"), ran("toggle-frame-fullscreen"));
    assert!(ed.take_requests().fullscreen);
    assert!(!ed.take_requests().fullscreen, "taken once");
    assert_eq!(keys(&mut ed, "C-s-f"), ran("toggle-frame-fullscreen"));
    keys(&mut ed, "C-s-f");
    assert!(!ed.take_requests().fullscreen, "twice is no change");
}

/// workspace-next-buffer and workspace-previous-buffer step down and up the workspace's
/// buffers in the order its list shows, whatever the window showed before, wrapping.
// spec: core/windows#R89
#[test]
fn workspace_next_buffer_steps_down_the_list_in_order() {
    let mut ed = evil();
    let a = ed.create_buffer("a");
    let b = ed.create_buffer("b");
    let order = ed.buffer_cycle_in(ed.current_workspace());
    assert!(order.ends_with(&[a, b]), "{order:?}");
    // From b back to a by name, then down: the one after a, not the one shown before.
    ed.switch_to_buffer(b).unwrap();
    ed.switch_to_buffer(a).unwrap();
    ed.run_command("workspace-next-buffer", None);
    assert_eq!(ed.current_buffer(), b);
    ed.run_command("workspace-next-buffer", None);
    assert_eq!(ed.current_buffer(), order[0], "wraps to the first");
    ed.run_command("workspace-previous-buffer", None);
    assert_eq!(ed.current_buffer(), b, "and back to the last");
    ed.run_command("workspace-previous-buffer", Some(2));
    assert_eq!(ed.current_buffer(), order[order.len() - 3]);
}
