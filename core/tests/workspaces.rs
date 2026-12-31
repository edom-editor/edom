//! Workspaces, driven through `Editor::handle_key`: the row, per-workspace buffers, undo,
//! and the workspace commands. See docs/design/decisions/workspaces.md.

use edom_example_config as example_config;

use std::sync::Arc;

use edom_core::{
    BufferId, Editor, Effect, EvilState, KeyChord, KeyOutcome, KeySeq, MemFs, NodeId, NodeKind, Op,
    Tree, TxnSource, Value, GLOBAL_LAYER, MINIBUFFER_ACTIVE, WORKSPACE_ERROR,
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

/// The current workspace's place in the row, from 0.
fn place(ed: &Editor) -> usize {
    ed.workspace_index(ed.current_workspace()).unwrap()
}

/// The texts of the candidates that match in the open prompt.
fn matches(ed: &Editor) -> Vec<String> {
    let minibuffer = ed.minibuffer().expect("a prompt is active");
    (0..minibuffer.matches().len())
        .map(|i| minibuffer.matched(i).unwrap().text.clone())
        .collect()
}

/// `C-x b`, type `name`, accept the input as typed.
fn switch_buffer(ed: &mut Editor, name: &str) {
    keys(ed, "C-x b");
    type_str(ed, name);
    keys(ed, "M-RET");
}

/// An editor with evil on, in normal state.
fn evil() -> Editor {
    let mut ed = example_config::editor();
    ed.set_evil(true);
    ed
}

/// An editor over an in-memory file system. Home is `/home/me`, the working directory is
/// `/home/me/proj`.
fn with_files() -> (Editor, Arc<MemFs>) {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me/proj");
    fs.add_file("/home/me/proj/notes.txt", "alpha\nbeta\n");
    fs.add_file("/home/me/proj/Makefile", "all:\n");
    let mut ed = example_config::editor();
    ed.set_file_system(fs.clone());
    (ed, fs)
}

/// `C-x C-f`, type `name` after the directory the prompt starts with, `RET`.
fn find(ed: &mut Editor, name: &str) -> KeyOutcome {
    assert_eq!(keys(ed, "C-x C-f"), ran("find-file"));
    type_str(ed, name);
    keys(ed, "RET")
}

// ----- the tree --------------------------------------------------------------------------------

// spec: core/windows#R1
#[test]
fn a_new_editor_has_one_workspace_holding_the_first_buffer() {
    let ed = example_config::editor();
    let home = ed.current_workspace();
    assert_eq!(ed.workspaces(), [home]);
    assert_eq!(ed.workspace_count(), 1);
    assert_eq!(ed.workspace_index(home), Some(0));
    assert_eq!(ed.workspace_name(home), Some("1"), "called by its number");
    assert!(!ed.workspace_is_named(home));

    // The workspace is a container under the root and the buffer is its child.
    let node = ed.tree().node(home).unwrap();
    assert!(matches!(node.kind(), NodeKind::Element(_)));
    assert_eq!(node.parent(), Some(Tree::ROOT));
    assert_eq!(node.name(), "1");
    assert_eq!(node.children(), [ed.buffer_document(1).unwrap()]);
    assert_eq!(ed.current_buffer(), 1, "the first buffer keeps id 1");
    assert_eq!(ed.buffer_workspace(1), Some(home));
    assert_eq!(ed.workspace_buffers(home), [1]);
    assert_eq!(ed.workspace_current_buffer(home), Some(1));
    assert_eq!(ed.workspace_index(99), None);
    assert_eq!(ed.workspace_name(1), None, "a buffer is not a workspace");
}

// spec: core/windows#R2
#[test]
fn the_minibuffer_stays_under_the_root_and_belongs_to_no_workspace() {
    let mut ed = example_config::editor();
    keys(&mut ed, "M-x");
    let minibuffer = ed.minibuffer_buffer().unwrap();
    assert_eq!(
        ed.tree()
            .node(ed.buffer_document(minibuffer).unwrap())
            .unwrap()
            .parent(),
        Some(Tree::ROOT)
    );
    assert_eq!(ed.buffer_workspace(minibuffer), None);
    assert_eq!(ed.workspace_buffers(ed.current_workspace()), [1]);
    assert_eq!(ed.recent_buffers(), [1]);
}

// ----- movement --------------------------------------------------------------------------------

// spec: core/windows#R9, core/windows#R10
#[test]
fn starter_scratch_survives_a_restore_and_a_split_until_its_last_view_is_replaced() {
    let mut ed = example_config::editor();
    keys(&mut ed, "s-L");
    let saved = edom_core::SavedSession::from_text(&ed.session().to_text()).unwrap();
    let mut ed = example_config::editor();
    assert!(ed.restore_session(&saved).is_empty());
    let scratch = ed.current_buffer();
    let split = ed
        .split_window(ed.selected_window(), edom_core::Direction::Right, None)
        .unwrap();
    let other = ed.create_buffer("working");
    ed.switch_to_buffer(other).unwrap();
    assert_eq!(ed.window_buffer(split), Some(scratch));
    ed.set_window_buffer(split, other).unwrap();
    assert!(ed.buffer(scratch).is_none());

    // A scratch that was edited, even back to empty, still has undo history.
    keys(&mut ed, "s-L");
    let scratch = ed.current_buffer();
    type_str(&mut ed, "x");
    keys(&mut ed, "C-/");
    assert!(ed.text().is_empty());
    switch_buffer(&mut ed, "another");
    assert!(ed.buffer(scratch).is_some());
}

// spec: core/windows#R9, core/windows#R10
#[test]
fn cmd_shift_l_and_h_make_workspaces_and_cmd_l_and_h_step_through_the_row() {
    let mut ed = example_config::editor();
    let home = ed.current_workspace();
    type_str(&mut ed, "home");

    assert_eq!(keys(&mut ed, "s-L"), ran("workspace-new"));
    let right = ed.current_workspace();
    assert_ne!(right, home);
    assert_eq!(place(&ed), 1);
    assert_eq!(ed.workspace_name(right), Some("2"));
    // The new workspace is a container under the root with a fresh, empty scratch buffer.
    let scratch = ed.current_buffer();
    assert_ne!(scratch, 1);
    assert_eq!(ed.buffer_name(scratch), Some("*scratch*"));
    assert_eq!(ed.text(), "");
    assert_eq!(ed.tree().node(right).unwrap().parent(), Some(Tree::ROOT));
    assert_eq!(
        ed.tree()
            .node(ed.buffer_document(scratch).unwrap())
            .unwrap()
            .parent(),
        Some(right)
    );
    assert_eq!(ed.workspace_buffers(right), [scratch]);
    assert_eq!(ed.workspaces(), [home, right]);
    type_str(&mut ed, "right");

    // Cmd+Shift+h makes one before the current one: between home and right.
    assert_eq!(keys(&mut ed, "s-H"), ran("workspace-new-left"));
    let middle = ed.current_workspace();
    assert_eq!(ed.workspaces(), [home, middle, right]);
    assert_eq!(place(&ed), 1);
    // The unnamed ones are called by their place, so right is 3 now.
    assert_eq!(ed.workspace_name(middle), Some("2"));
    assert_eq!(ed.workspace_name(right), Some("3"));
    type_str(&mut ed, "middle");

    assert_eq!(keys(&mut ed, "s-h"), ran("workspace-left"));
    assert_eq!(ed.current_workspace(), home);
    assert_eq!(ed.current_buffer(), 1);
    assert_eq!(ed.text(), "home");
    // Along the row and back: every workspace kept its text, and none was made.
    for (key, at, text) in [
        ("s-l", 1, "middle"),
        ("s-l", 2, "right"),
        ("s-h", 1, "middle"),
        ("s-h", 0, "home"),
    ] {
        assert_eq!(
            keys(&mut ed, key),
            ran(if key == "s-l" {
                "workspace-right"
            } else {
                "workspace-left"
            })
        );
        assert_eq!((place(&ed), ed.text().as_str()), (at, text), "{key}");
    }
    assert_eq!(ed.workspace_count(), 3);
}

// spec: core/windows#R12
#[test]
fn the_row_wraps_and_nothing_is_made_by_moving() {
    let mut ed = example_config::editor();
    let home = ed.current_workspace();
    let nodes = ed.tree().len();
    // One workspace: there is nowhere to go, and the keys say how to make one.
    assert_eq!(keys(&mut ed, "s-l"), ran("workspace-right"));
    assert_eq!(
        ed.message(),
        Some("No workspace to the right; workspace-new makes one")
    );
    assert_eq!(keys(&mut ed, "s-h"), ran("workspace-left"));
    assert_eq!(
        ed.message(),
        Some("No workspace to the left; workspace-new-left makes one")
    );
    assert_eq!(ed.workspaces(), [home]);
    assert_eq!(ed.tree().len(), nodes, "nothing was created");

    keys(&mut ed, "s-L");
    let right = ed.current_workspace();
    // At the right end: on to the first.
    keys(&mut ed, "s-l");
    assert_eq!(ed.current_workspace(), home);
    // At the left end: on to the last.
    keys(&mut ed, "s-h");
    assert_eq!(ed.current_workspace(), right);
    keys(&mut ed, "s-h");
    assert_eq!(ed.current_workspace(), home);
    assert_eq!(ed.workspace_count(), 2);
    assert_eq!(ed.step_workspace(5), Ok(Some(right)));
    assert_eq!(ed.step_workspace(2), Ok(Some(right)));
    assert_eq!(ed.step_workspace(i64::MIN), Ok(Some(right)));
    assert_eq!(ed.step_workspace(-1), Ok(Some(home)));
    assert_eq!(ed.workspace_count(), 2);
}

#[test]
fn a_workspace_stays_until_it_is_closed() {
    let mut ed = example_config::editor();
    let home = ed.current_workspace();
    // Made and left untouched: it stays. Workspaces exist because they were asked for.
    keys(&mut ed, "s-L");
    let made = ed.current_workspace();
    let scratch = ed.current_buffer();
    keys(&mut ed, "s-h");
    assert_eq!(ed.workspaces(), [home, made]);
    assert!(ed.buffer(scratch).is_some());
    // Typed in and undone back to nothing: it stays.
    keys(&mut ed, "s-l");
    type_str(&mut ed, "x");
    keys(&mut ed, "C-/ s-h s-l");
    assert_eq!(ed.current_workspace(), made);
    // The API makes one at any place of the row, without going there.
    let first = ed.create_workspace(0);
    let last = ed.create_workspace(99);
    assert_eq!(ed.workspaces(), [first, home, made, last]);
    assert_eq!(ed.current_workspace(), made);
    assert_eq!(ed.workspace_name(home), Some("2"));
    // Removal is a command.
    assert_eq!(
        ed.run_command("workspace-close", None),
        ran("workspace-close")
    );
    assert_eq!(ed.workspaces(), [first, home, last]);
    assert_eq!(ed.workspace_name(last), Some("3"));
}

// spec: core/windows#R12
#[test]
fn counts_step_several_places_or_not_at_all() {
    // Evil normal state: a typed count.
    let mut ed = evil();
    for _ in 0..4 {
        ed.create_workspace(99);
    }
    assert_eq!(keys(&mut ed, "3 s-l"), ran("workspace-right"));
    assert_eq!(place(&ed), 3);
    keys(&mut ed, "2 s-h");
    assert_eq!(place(&ed), 1);
    assert_eq!(ed.prefix_arg(), None, "the count was used up");
    // Past the end the count goes on from the other end: 1 + 9 is place 0 of 5.
    keys(&mut ed, "9 s-l");
    assert_eq!(place(&ed), 0);
    keys(&mut ed, "2 s-h");
    assert_eq!(place(&ed), 3);
    keys(&mut ed, "2 s-l");
    assert_eq!(place(&ed), 0);
    keys(&mut ed, "s-l");
    assert_eq!(place(&ed), 1);
    assert_eq!(ed.workspace_count(), 5);

    // Emacs: the prefix argument. A negative one goes the other way, zero stays. Insert
    // state is the buffer's, so it is entered again in each workspace arrived in.
    keys(&mut ed, "i");
    keys(&mut ed, "C-u 3 s-l");
    assert_eq!(place(&ed), 4);
    keys(&mut ed, "i");
    keys(&mut ed, "M-- 2 s-l");
    assert_eq!(place(&ed), 2);
    keys(&mut ed, "i");
    keys(&mut ed, "C-u 0 s-h");
    assert_eq!(place(&ed), 2);
}

#[test]
fn the_command_keys_work_in_every_evil_state_and_in_emacs_mode() {
    let mut ed = evil();
    for _ in 0..3 {
        ed.create_workspace(99);
    }
    for layer_state in ["normal", "insert", "visual"] {
        match layer_state {
            "insert" => {
                keys(&mut ed, "i");
            }
            "visual" => {
                keys(&mut ed, "i a b ESC v");
            }
            _ => {}
        }
        let description = ed.describe_key(&"s-l".parse().unwrap()).unwrap();
        assert_eq!(description.command, "workspace-right", "{layer_state}");
        assert_eq!(description.layer, GLOBAL_LAYER, "{layer_state}");
        let from = place(&ed);
        assert_eq!(
            keys(&mut ed, "s-l"),
            ran("workspace-right"),
            "{layer_state}"
        );
        assert_eq!(place(&ed), from + 1, "{layer_state}");
        keys(&mut ed, "ESC");
    }
    let mut ed = example_config::editor();
    assert_eq!(ed.evil_state(), None);
    for (key, command) in [
        ("s-L", "workspace-new"),
        ("s-H", "workspace-new-left"),
        ("s-h", "workspace-left"),
        ("s-l", "workspace-right"),
        ("s-j", "next-buffer"),
        ("s-k", "previous-buffer"),
    ] {
        assert_eq!(keys(&mut ed, key), ran(command));
    }
    assert_eq!((place(&ed), ed.workspace_count()), (1, 3));
}

// spec: core/windows#R19
#[test]
fn cmd_j_and_k_cycle_through_the_workspaces_buffers() {
    let mut ed = evil();
    switch_buffer(&mut ed, "a");
    switch_buffer(&mut ed, "b");
    keys(&mut ed, "ESC");
    let (a, b) = (ed.find_buffer("a").unwrap(), ed.find_buffer("b").unwrap());
    // Another workspace's buffers are not in the cycle.
    let other = ed.create_workspace(99);
    let foreign = ed.workspace_current_buffer(other).unwrap();
    // A prompt has been open, so the minibuffer's buffer exists; it is not in the cycle.
    assert!(ed.minibuffer_buffer().is_some());

    // In the order they were created, wrapping, whatever was used last.
    assert_eq!(ed.current_buffer(), b);
    let mut seen = Vec::new();
    for _ in 0..4 {
        assert_eq!(keys(&mut ed, "s-j"), ran("next-buffer"));
        seen.push(ed.current_buffer());
    }
    assert_eq!(seen, [1, a, b, 1]);
    assert_eq!(
        ed.message(),
        None,
        "the mode line names it; the echo line says nothing"
    );
    assert_eq!(keys(&mut ed, "s-k"), ran("previous-buffer"));
    assert_eq!(ed.current_buffer(), b);
    keys(&mut ed, "2 s-k");
    assert_eq!(ed.current_buffer(), 1);
    assert!(!seen.contains(&foreign));
    // Cycling does not reorder the list it cycles through; what was used last is its own
    // order.
    assert_eq!(ed.workspace_buffers(ed.current_workspace()), [1, a, b]);
    assert_eq!(ed.recent_buffers()[0], 1);

    // The buffer comes into the selected window; other windows keep theirs.
    let w1 = ed.selected_window();
    keys(&mut ed, "C-w v");
    let w2 = ed.selected_window();
    keys(&mut ed, "s-j");
    assert_eq!(
        (ed.window_buffer(w1), ed.window_buffer(w2)),
        (Some(1), Some(a))
    );
    // Insert state too, and while a prompt is open nothing is switched.
    keys(&mut ed, "i s-j");
    assert_eq!(ed.current_buffer(), b);
    keys(&mut ed, "ESC M-x");
    assert_eq!(failed_kind(&keys(&mut ed, "s-j")), MINIBUFFER_ACTIVE);
    keys(&mut ed, "C-g");
    assert_eq!(ed.current_buffer(), b);
}

// spec: core/windows#R15
#[test]
fn a_workspace_moves_along_the_row() {
    let mut ed = example_config::editor();
    let home = ed.current_workspace();
    let (b, c) = (ed.create_workspace(99), ed.create_workspace(99));
    ed.rename_workspace(c, "notes").unwrap();
    assert_eq!(
        ed.run_command("workspace-move-right", None),
        ran("workspace-move-right")
    );
    assert_eq!(ed.workspaces(), [b, home, c]);
    assert_eq!(ed.current_workspace(), home, "it is still the current one");
    assert_eq!(ed.message(), Some("Workspace 2 of 3"));
    assert_eq!(
        (
            ed.workspace_name(b),
            ed.workspace_name(home),
            ed.workspace_name(c)
        ),
        (Some("1"), Some("2"), Some("notes"))
    );
    ed.run_command("workspace-move-right", Some(7));
    assert_eq!(ed.workspaces(), [b, c, home], "it stops at the end");
    ed.run_command("workspace-move-left", Some(2));
    assert_eq!(ed.workspaces(), [home, b, c]);
    assert_eq!(ed.shift_workspace(99, 1).unwrap_err().kind, WORKSPACE_ERROR);
}

#[test]
fn describe_key_explains_the_workspace_keys() {
    let mut ed = evil();
    let description = ed.describe_key(&"s-h".parse().unwrap()).unwrap();
    assert_eq!(description.command, "workspace-left");
    assert_eq!(description.layer, GLOBAL_LAYER);
    let spec = description.spec.unwrap();
    assert_eq!(spec.effect, Effect::Local);
    assert!(spec.source.file.ends_with("workspace.rs"), "{spec:?}");
    assert!(spec.doc.contains("to the left of this one"), "{}", spec.doc);

    // From the keyboard, and the described key does not run.
    assert_eq!(keys(&mut ed, "SPC h k s-h"), ran("describe-key"));
    let message = ed.help_text().unwrap();
    for part in [
        "s-h runs the command workspace-left",
        "effect: local",
        "bound in global-map",
    ] {
        assert!(message.contains(part), "{message:?} lacks {part:?}");
    }
    assert_eq!(place(&ed), 0);
    assert_eq!(ed.workspace_count(), 1);

    for (key, command) in [
        ("s-j", "next-buffer"),
        ("s-k", "previous-buffer"),
        ("s-l", "workspace-right"),
        ("s-L", "workspace-new"),
        ("s-H", "workspace-new-left"),
        ("SPC TAB TAB", "workspace-switch"),
        ("SPC TAB n", "workspace-new"),
        ("SPC TAB d", "workspace-close"),
        ("SPC TAB k", "workspace-close"),
        ("SPC TAB r", "workspace-rename"),
        ("SPC TAB ]", "workspace-next"),
        ("SPC TAB [", "workspace-previous"),
        ("SPC TAB 1", "workspace-select"),
        ("SPC TAB 9", "workspace-select"),
        ("SPC TAB b", "switch-to-buffer"),
        ("SPC b B", "switch-to-buffer-any-workspace"),
        // s-q does nothing, as in the owner's ui.el (decision 0027).
        ("s-q", "ignore"),
        ("C-x C-c", "save-buffers-kill-terminal"),
    ] {
        let description = ed
            .describe_key(&key.parse().unwrap())
            .unwrap_or_else(|| panic!("{key}"));
        assert_eq!(description.command, command, "{key}");
        assert!(description.spec.is_some(), "{command} is defined");
    }
    for command in [
        "workspace-left",
        "workspace-right",
        "workspace-new-left",
        "workspace-move-left",
        "workspace-move-right",
        "next-buffer",
        "previous-buffer",
        "workspace-switch",
        "workspace-new",
        "workspace-close",
        "workspace-rename",
        "workspace-next",
        "workspace-previous",
        "workspace-select",
        "switch-to-buffer-any-workspace",
    ] {
        assert_eq!(ed.command(command).unwrap().effect, Effect::Local);
    }
    assert_eq!(
        ed.command("workspace-close-discard-changes")
            .unwrap()
            .effect,
        Effect::External
    );
}

// ----- buffers ---------------------------------------------------------------------------------

// spec: core/windows#R5
#[test]
fn each_workspace_has_its_own_current_buffer_and_buffer_order() {
    let mut ed = example_config::editor();
    let home = ed.current_workspace();
    switch_buffer(&mut ed, "a1");
    switch_buffer(&mut ed, "a2");
    let (a1, a2) = (ed.find_buffer("a1").unwrap(), ed.find_buffer("a2").unwrap());
    assert_eq!(ed.recent_buffers(), [a2, a1, 1]);

    keys(&mut ed, "s-L");
    let right = ed.current_workspace();
    let scratch = ed.current_buffer();
    switch_buffer(&mut ed, "b1");
    let b1 = ed.current_buffer();
    assert_eq!(ed.buffer_workspace(b1), Some(right));
    assert!(ed.buffer(scratch).is_none());
    assert_eq!(ed.recent_buffers(), [b1]);
    assert_eq!(ed.last_buffer(), None);
    assert_eq!(ed.workspace_buffers(right), [b1]);
    assert_eq!(ed.workspace_buffers(home), [1, a1, a2]);

    // Home shows what it showed, in the order it was used.
    keys(&mut ed, "s-h");
    assert_eq!(ed.current_buffer(), a2);
    assert_eq!(ed.recent_buffers(), [a2, a1, 1]);
    assert_eq!(ed.last_buffer(), Some(a1));
    switch_buffer(&mut ed, "a1");
    assert_eq!(ed.recent_buffers(), [a1, a2, 1]);

    // And so does the other one; home's switch did not disturb it.
    keys(&mut ed, "s-l");
    assert_eq!(ed.current_buffer(), b1);
    assert_eq!(ed.recent_buffers(), [b1]);
    assert_eq!(ed.workspace_current_buffer(home), Some(a1));
    assert_eq!(ed.workspace_current_buffer(right), Some(b1));

    // Point is the buffer's own, so it is where it was left.
    type_str(&mut ed, "text");
    keys(&mut ed, "C-b s-h s-l");
    assert_eq!((ed.text().as_str(), ed.point()), ("text", 3));
}

// spec: core/windows#R6
#[test]
fn buffer_commands_act_on_the_current_workspace() {
    let mut ed = evil();
    switch_buffer(&mut ed, "a1");
    keys(&mut ed, "ESC");
    keys(&mut ed, "s-L");
    let scratch = ed.current_buffer();
    switch_buffer(&mut ed, "b1");
    switch_buffer(&mut ed, "b2");
    let (b1, b2) = (ed.find_buffer("b1").unwrap(), ed.find_buffer("b2").unwrap());

    // switch-to-buffer offers this workspace's buffers only, by all three keys.
    for key in ["SPC ,", "SPC b b", "C-x b", "SPC TAB b"] {
        keys(&mut ed, key);
        assert_eq!(matches(&ed), ["b1", "b2"], "{key}");
        keys(&mut ed, "C-g");
    }
    // kill-buffer too.
    keys(&mut ed, "C-x k");
    assert_eq!(matches(&ed), ["b2", "b1"]);
    keys(&mut ed, "C-g");

    // next-buffer and previous-buffer cycle through them in creation order.
    assert_eq!(ed.current_buffer(), b2);
    let mut seen = Vec::new();
    for _ in 0..2 {
        assert_eq!(keys(&mut ed, "SPC b ]"), ran("next-buffer"));
        seen.push(ed.current_buffer());
    }
    assert_eq!(seen, [b1, b2]);
    assert_eq!(keys(&mut ed, "SPC b ["), ran("previous-buffer"));
    assert_eq!(ed.current_buffer(), b1);

    // SPC b l goes to the workspace's last buffer.
    keys(&mut ed, "SPC b l");
    assert_eq!(ed.current_buffer(), b2);
    keys(&mut ed, "SPC b l");
    assert_eq!(ed.current_buffer(), b1);

    // A name that only another workspace has makes a new buffer here.
    let a1 = ed.find_buffer("a1").unwrap();
    switch_buffer(&mut ed, "a1");
    let here = ed.current_buffer();
    assert_ne!(here, a1);
    assert_eq!(ed.buffer_workspace(here), Some(ed.current_workspace()));
    assert_eq!(ed.message(), Some("a1 (new buffer)"));
    assert_eq!(place(&ed), 1);

    // SPC x is this workspace's scratch.
    keys(&mut ed, "ESC");
    assert_eq!(keys(&mut ed, "SPC x"), ran("scratch-buffer"));
    assert_ne!(ed.current_buffer(), scratch);
    assert_eq!(ed.buffer_name(ed.current_buffer()), Some("*scratch*"));

    // A workspace with one buffer has no other buffer to go to.
    keys(&mut ed, "s-L");
    keys(&mut ed, "SPC b l");
    assert_eq!(ed.message(), Some("No other buffer"));
    let only = ed.current_buffer();
    keys(&mut ed, "SPC b ]");
    assert_eq!(ed.current_buffer(), only);
}

// spec: core/windows#R18
#[test]
fn a_buffer_of_any_workspace_is_reached_with_its_workspace_name() {
    let mut ed = evil();
    switch_buffer(&mut ed, "a1");
    keys(&mut ed, "ESC s-L");
    switch_buffer(&mut ed, "b1");
    keys(&mut ed, "ESC");
    let right = ed.current_workspace();
    ed.rename_workspace(right, "side").unwrap();
    let a1 = ed.find_buffer("a1").unwrap();

    assert_eq!(
        keys(&mut ed, "SPC b B"),
        ran("switch-to-buffer-any-workspace")
    );
    assert_eq!(
        ed.minibuffer().unwrap().prompt(),
        "Switch to buffer (any workspace): "
    );
    assert_eq!(matches(&ed), ["side/b1", "1/a1", "1/*scratch*"]);
    type_str(&mut ed, "a1");
    assert_eq!(keys(&mut ed, "RET"), ran("switch-to-buffer-any-workspace"));
    assert_eq!(place(&ed), 0);
    assert_eq!(ed.current_buffer(), a1);

    // The API does the same for any buffer id: the workspace follows the buffer.
    let b1 = ed.find_buffer("b1").unwrap();
    ed.switch_to_buffer(b1).unwrap();
    assert_eq!(ed.current_workspace(), right);
    assert_eq!(ed.workspace_current_buffer(right), Some(b1));
}

// spec: core/windows#R6
#[test]
fn find_file_goes_to_the_workspace_where_the_file_is_open() {
    let (mut ed, _fs) = with_files();
    let home = ed.current_workspace();
    assert_eq!(find(&mut ed, "notes.txt"), ran("find-file"));
    let notes = ed.current_buffer();
    assert_eq!(ed.buffer_workspace(notes), Some(home));

    // From a workspace that has something in it.
    keys(&mut ed, "s-L");
    type_str(&mut ed, "x");
    assert_eq!(find(&mut ed, "notes.txt"), ran("find-file"));
    assert_eq!(ed.current_workspace(), home);
    assert_eq!(ed.current_buffer(), notes);
    assert_eq!(ed.message(), Some("notes.txt is open in workspace 1"));
    assert_eq!(ed.buffers().len(), 4, "no second buffer for the file");
    assert_eq!(ed.workspace_count(), 2);

    // From a workspace nothing was done in, which stays: only closing removes one.
    keys(&mut ed, "s-l s-L");
    assert_eq!(find(&mut ed, "notes.txt"), ran("find-file"));
    assert_eq!(ed.current_buffer(), notes);
    assert_eq!(ed.workspace_count(), 3);

    // A file nobody has open is read into the current workspace.
    keys(&mut ed, "s-l");
    let right = ed.current_workspace();
    assert_eq!(find(&mut ed, "Makefile"), ran("find-file"));
    let makefile = ed.current_buffer();
    assert_eq!(ed.buffer_workspace(makefile), Some(right));
    assert_eq!(ed.text(), "all:\n");
    assert_eq!(ed.message(), None);
    // In the same workspace there is nothing to say either.
    keys(&mut ed, "C-x b RET");
    assert_eq!(find(&mut ed, "Makefile"), ran("find-file"));
    assert_eq!(ed.current_buffer(), makefile);
    assert_eq!(ed.message(), None);
}

// spec: core/windows#R19a
#[test]
fn killing_a_workspaces_last_buffer_leaves_a_scratch_buffer_in_it() {
    let (mut ed, _fs) = with_files();
    keys(&mut ed, "s-L");
    let right = ed.current_workspace();
    let scratch = ed.current_buffer();
    find(&mut ed, "notes.txt");
    let notes = ed.current_buffer();

    // The starter was replaced, so killing the file makes a fresh scratch here.
    assert_eq!(
        ed.run_command("kill-current-buffer", None),
        ran("kill-current-buffer")
    );
    assert!(ed.buffer(scratch).is_none());
    assert_eq!(ed.buffer_name(ed.current_buffer()), Some("*scratch*"));
    assert_eq!(ed.current_workspace(), right);
    assert!(ed.buffer(notes).is_none());

    // The last one: a new scratch, in this workspace.
    type_str(&mut ed, "text");
    ed.run_command("kill-current-buffer", None);
    let fresh = ed.current_buffer();
    assert_ne!(fresh, scratch);
    assert_eq!(ed.buffer_name(fresh), Some("*scratch*"));
    assert_eq!(ed.text(), "");
    assert_eq!(ed.current_workspace(), right);
    assert_eq!(ed.workspace_buffers(right), [fresh]);
    assert_eq!(ed.buffer(1).unwrap().text(), "", "home is untouched");

    // Killing the last buffer of a workspace that is not current: that workspace gets the
    // scratch and the current one stays as it is.
    type_str(&mut ed, "y");
    let home = ed.workspaces()[0];
    ed.remove_buffer(1).unwrap();
    assert_eq!(ed.current_workspace(), right);
    assert_eq!(ed.current_buffer(), fresh);
    let replacement = ed.workspace_current_buffer(home).unwrap();
    assert_eq!(ed.workspace_buffers(home), [replacement]);
    assert_eq!(ed.buffer_name(replacement), Some("*scratch*"));
    keys(&mut ed, "s-h");
    assert_eq!(ed.current_buffer(), replacement);
}

#[test]
fn buffers_outside_every_workspace_are_offered_in_all_of_them() {
    let mut ed = example_config::editor();
    let home = ed.current_workspace();
    let shared = ed.create_buffer_in(Tree::ROOT, "shared").unwrap();
    assert_eq!(ed.buffer_workspace(shared), None);
    assert_eq!(ed.recent_buffers(), [1, shared]);
    keys(&mut ed, "s-L");
    let scratch = ed.current_buffer();
    assert_eq!(ed.recent_buffers(), [scratch, shared]);

    // Showing it does not change the workspace.
    ed.switch_to_buffer(shared).unwrap();
    assert_eq!(place(&ed), 1);
    type_str(&mut ed, "s");
    keys(&mut ed, "s-h");
    assert_eq!(ed.current_workspace(), home);
    assert_eq!(ed.current_buffer(), 1);

    // When it is removed, the workspace that showed it falls back to its own buffer.
    ed.remove_buffer(shared).unwrap();
    keys(&mut ed, "s-l");
    assert_eq!(ed.current_buffer(), scratch);
}

// ----- the other workspace commands ------------------------------------------------------------

// spec: core/windows#R9, core/windows#R10
#[test]
fn workspace_new_goes_to_the_right_of_the_current_one() {
    let mut ed = evil();
    let home = ed.current_workspace();
    assert_eq!(keys(&mut ed, "SPC TAB n"), ran("workspace-new"));
    let first = ed.current_workspace();
    assert_eq!(ed.buffer_name(ed.current_buffer()), Some("*scratch*"));
    assert_eq!(ed.text(), "");
    keys(&mut ed, "s-h");
    // From home again: the new one goes between home and the one made before.
    keys(&mut ed, "SPC TAB n");
    let second = ed.current_workspace();
    assert_eq!(ed.workspaces(), [home, second, first]);
    keys(&mut ed, "s-l SPC TAB n");
    assert_eq!(place(&ed), 3, "after the last, at the end");
}

// spec: core/windows#R13, core/windows#R14
#[test]
fn next_previous_and_select_use_the_order_of_the_row() {
    let mut ed = evil();
    let home = ed.current_workspace();
    keys(&mut ed, "s-H i x ESC");
    let west = ed.current_workspace();
    keys(&mut ed, "s-l s-L i y ESC");
    let east = ed.current_workspace();
    // Made in the order home, west, east; the row is what counts.
    assert_eq!(ed.workspaces(), [west, home, east]);

    assert_eq!(keys(&mut ed, "SPC TAB ]"), ran("workspace-next"));
    assert_eq!(ed.current_workspace(), west, "these two wrap");
    keys(&mut ed, "SPC TAB ]");
    assert_eq!(ed.current_workspace(), home);
    assert_eq!(keys(&mut ed, "SPC TAB ["), ran("workspace-previous"));
    assert_eq!(ed.current_workspace(), west);
    keys(&mut ed, "SPC TAB [");
    assert_eq!(ed.current_workspace(), east);
    keys(&mut ed, "2 SPC TAB ]");
    assert_eq!(ed.current_workspace(), home);

    for (key, workspace) in [
        ("SPC TAB 1", west),
        ("SPC TAB 3", east),
        ("SPC TAB 2", home),
    ] {
        assert_eq!(keys(&mut ed, key), ran("workspace-select"), "{key}");
        assert_eq!(ed.current_workspace(), workspace, "{key}");
    }
    let outcome = keys(&mut ed, "SPC TAB 7");
    assert_eq!(failed_kind(&outcome), WORKSPACE_ERROR);
    assert_eq!(ed.message(), Some("workspace-error: No workspace 7"));
    assert_eq!(ed.current_workspace(), home);
    // By prefix argument, for use from M-x.
    ed.run_command("workspace-select", Some(1));
    assert_eq!(ed.current_workspace(), west);
}

// spec: core/windows#R16
#[test]
fn closing_a_workspace_removes_its_buffers_and_goes_to_the_last_used_one() {
    let mut ed = evil();
    let home = ed.current_workspace();
    keys(&mut ed, "s-L i r i g h t ESC");
    let right = ed.current_workspace();
    switch_buffer(&mut ed, "more");
    keys(&mut ed, "ESC");
    let gone = ed.workspace_buffers(right);
    assert_eq!(gone.len(), 2);
    keys(&mut ed, "s-L i x ESC");
    let below = ed.current_workspace();
    keys(&mut ed, "s-h");

    // Nothing in it has a file, so nothing is asked.
    assert_eq!(keys(&mut ed, "SPC TAB d"), ran("workspace-close"));
    assert!(ed.minibuffer().is_none());
    assert!(ed.tree().node(right).is_none());
    assert!(gone.iter().all(|id| ed.buffer(*id).is_none()));
    assert_eq!(ed.workspaces(), [home, below]);
    assert_eq!(ed.current_workspace(), below, "the one used before it");
    assert_eq!(ed.text(), "x");
    assert_eq!(ed.workspace_name(below), Some("2"), "it moved up a place");

    // SPC TAB k is the same command here.
    assert_eq!(keys(&mut ed, "SPC TAB k"), ran("workspace-close"));
    assert_eq!(ed.workspaces(), [home]);
    assert_eq!(ed.current_buffer(), 1);

    // The only workspace cannot be closed.
    let outcome = keys(&mut ed, "SPC TAB d");
    assert_eq!(failed_kind(&outcome), WORKSPACE_ERROR);
    assert_eq!(
        ed.message(),
        Some("workspace-error: Cannot close the only workspace")
    );
    assert_eq!(ed.workspaces(), [home]);
    assert_eq!(ed.close_workspace(99).unwrap_err().kind, WORKSPACE_ERROR);
}

// spec: core/windows#R16
#[test]
fn closing_a_workspace_with_unsaved_file_buffers_asks_first() {
    let (mut ed, fs) = with_files();
    let home = ed.current_workspace();
    keys(&mut ed, "s-L");
    let right = ed.current_workspace();
    find(&mut ed, "notes.txt");
    let notes = ed.current_buffer();
    type_str(&mut ed, "mine ");
    assert!(ed.buffer_modified(notes));

    assert_eq!(
        ed.run_command("workspace-close", None),
        ran("workspace-close")
    );
    assert_eq!(
        ed.minibuffer().unwrap().prompt(),
        "Workspace 2 has 1 buffer with unsaved changes; close anyway? (yes or no) "
    );
    // RET alone declines.
    keys(&mut ed, "RET");
    assert_eq!(ed.message(), Some("Cancelled"));
    assert_eq!(ed.current_workspace(), right);
    assert_eq!(ed.text(), "mine alpha\nbeta\n");

    // A yes removes it through the command that is declared external.
    ed.run_command("workspace-close", None);
    type_str(&mut ed, "yes");
    assert_eq!(keys(&mut ed, "RET"), ran("workspace-close-discard-changes"));
    assert!(ed.tree().node(right).is_none());
    assert!(ed.buffer(notes).is_none());
    assert_eq!(ed.current_workspace(), home);
    assert_eq!(ed.find_file_buffer("/home/me/proj/notes.txt"), None);
    assert_eq!(
        fs.file("/home/me/proj/notes.txt"),
        Some(b"alpha\nbeta\n".to_vec()),
        "nothing was written"
    );

    // Saved buffers do not hold a close up.
    keys(&mut ed, "s-L");
    find(&mut ed, "notes.txt");
    type_str(&mut ed, "kept ");
    keys(&mut ed, "C-x C-s");
    assert_eq!(
        ed.run_command("workspace-close", None),
        ran("workspace-close")
    );
    assert!(ed.minibuffer().is_none());
    assert_eq!(ed.workspaces(), [home]);
}

// spec: core/windows#R16
#[test]
fn removing_the_current_workspaces_node_keeps_the_editor_in_a_workspace() {
    let mut ed = example_config::editor();
    let home = ed.current_workspace();
    type_str(&mut ed, "text");
    // The node of the only workspace: a new one takes its place.
    ed.remove_node(home).unwrap();
    let fresh = ed.current_workspace();
    assert_ne!(fresh, home);
    assert_eq!(ed.workspaces(), [fresh]);
    assert_eq!(ed.workspace_index(fresh), Some(0));
    let scratch = ed.current_buffer();
    assert_eq!(ed.buffer_workspace(scratch), Some(fresh));
    assert_eq!(ed.text(), "");
    assert!(!ed.undo(), "the removed workspace's history went with it");
    type_str(&mut ed, "on");
    assert_eq!(ed.text(), "on");
    assert!(ed.undo());
}

// ----- the minibuffer --------------------------------------------------------------------------

// spec: core/windows#R8
#[test]
fn workspaces_cannot_be_switched_while_a_prompt_is_open() {
    let mut ed = evil();
    keys(&mut ed, "s-L i x ESC s-h");
    let home = ed.current_workspace();
    let nodes = ed.tree().len();

    keys(&mut ed, "M-x");
    let nodes_with_minibuffer = ed.tree().len();
    assert_eq!(nodes_with_minibuffer, nodes + 2);
    for key in ["s-l", "s-L", "s-H", "s-h"] {
        let outcome = keys(&mut ed, key);
        assert_eq!(failed_kind(&outcome), MINIBUFFER_ACTIVE, "{key}");
        assert_eq!(
            ed.message(),
            Some("minibuffer-active: Cannot switch workspaces while the minibuffer is active")
        );
    }
    let prompt = ed.minibuffer().expect("the prompt is still open");
    assert_eq!(prompt.origin(), 1);
    assert_eq!(ed.current_workspace(), home);
    assert_eq!(ed.workspace_count(), 2, "no workspace was created");
    assert_eq!(ed.tree().len(), nodes_with_minibuffer);
    let other = ed.workspaces()[1];
    assert_eq!(
        ed.switch_to_workspace(other).unwrap_err().kind,
        MINIBUFFER_ACTIVE
    );
    assert_eq!(ed.step_workspace(1).unwrap_err().kind, MINIBUFFER_ACTIVE);

    // The prompt still works, and afterwards so do the keys.
    keys(&mut ed, "C-g");
    assert_eq!(keys(&mut ed, "s-l"), ran("workspace-right"));
    assert_eq!(ed.text(), "x");
}

#[test]
fn closing_the_workspace_a_prompt_came_from_moves_the_prompt_to_the_next() {
    let mut ed = example_config::editor();
    let home = ed.current_workspace();
    keys(&mut ed, "s-L");
    type_str(&mut ed, "x");
    let right = ed.current_workspace();
    keys(&mut ed, "M-x");
    ed.close_workspace(right).unwrap();
    assert_eq!(ed.current_workspace(), home);
    assert_eq!(ed.minibuffer().unwrap().origin(), 1);
    keys(&mut ed, "C-g");
    assert_eq!(ed.current_buffer(), 1);
    type_str(&mut ed, "a");
    assert!(ed.undo(), "home's own history is the one in use");
    assert_eq!(ed.text(), "");
}

// ----- evil ------------------------------------------------------------------------------------

#[test]
fn the_evil_state_is_the_buffers_and_stays_behind_between_workspaces() {
    let mut ed = evil();
    keys(&mut ed, "i h o m e");
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    let home = ed.current_buffer();

    // Insert state stays with its buffer: the workspace arrived in is in normal state.
    keys(&mut ed, "s-L");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert_eq!(ed.evil_state_of(home), Some(EvilState::Insert));
    keys(&mut ed, "i r i g h t");
    assert_eq!(ed.text(), "right");
    keys(&mut ed, "ESC");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    // Back home the insert goes on.
    keys(&mut ed, "s-h");
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    keys(&mut ed, "!");
    assert_eq!(ed.text(), "home!");
    keys(&mut ed, "ESC 0");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));

    // A visual selection belongs to its buffer and is there on return.
    keys(&mut ed, "v l");
    let selection = ed.selection().expect("a selection");
    keys(&mut ed, "s-l");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert!(ed.selection().is_none());
    keys(&mut ed, "s-h");
    assert_eq!(ed.selection(), Some(selection));
    keys(&mut ed, "ESC s-l");

    // A pending operator is dropped by the move.
    keys(&mut ed, "d");
    assert_eq!(ed.evil_pending_operator(), Some("evil-delete"));
    keys(&mut ed, "s-h");
    assert_eq!(ed.evil_pending_operator(), None);
    assert_eq!((place(&ed), ed.text().as_str()), (0, "home!"));
}

// ----- undo ------------------------------------------------------------------------------------

#[test]
fn undo_only_affects_the_current_workspace() {
    let mut ed = example_config::editor();
    type_str(&mut ed, "aaa");
    keys(&mut ed, "s-L");
    type_str(&mut ed, "bbb");
    keys(&mut ed, "s-h");
    let home_buffer = ed.current_buffer();

    // The newest edit of the editor is in the other workspace; undo here takes home's.
    keys(&mut ed, "C-/");
    assert_eq!(ed.text(), "aa");
    keys(&mut ed, "s-l");
    assert_eq!(ed.text(), "bbb", "untouched by the other workspace's undo");
    let right_buffer = ed.current_buffer();

    keys(&mut ed, "C-/ C-/");
    assert_eq!(ed.text(), "b");
    assert_eq!(ed.buffer(home_buffer).unwrap().text(), "aa");
    keys(&mut ed, "C-?");
    assert_eq!(ed.text(), "bb");

    // Each workspace redoes its own steps.
    keys(&mut ed, "s-h C-?");
    assert_eq!(ed.text(), "aaa");
    assert_eq!(ed.buffer(right_buffer).unwrap().text(), "bb");
    keys(&mut ed, "C-?");
    assert_eq!(ed.message(), Some("No further redo information"));

    // Undo runs out at the workspace's own first edit.
    keys(&mut ed, "C-/ C-/ C-/");
    assert_eq!(ed.text(), "");
    keys(&mut ed, "C-/");
    assert_eq!(ed.message(), Some("No further undo information"));
    assert_eq!(ed.buffer(right_buffer).unwrap().text(), "bb");

    // A workspace nothing was done in has nothing to undo.
    keys(&mut ed, "s-L");
    keys(&mut ed, "C-/");
    assert_eq!(ed.message(), Some("No further undo information"));
    assert_eq!(ed.buffer(right_buffer).unwrap().text(), "bb");

    // There is still one log, holding every workspace's transactions in order.
    let buffers: Vec<BufferId> = ed.log().iter().map(|txn| txn.buffer).collect();
    assert!(buffers.contains(&home_buffer) && buffers.contains(&right_buffer));
    assert!(ed.log().windows(2).all(|pair| pair[0].id + 1 == pair[1].id));
}

#[test]
fn evil_u_and_redo_are_scoped_to_the_workspace_too() {
    let mut ed = evil();
    keys(&mut ed, "i o n e ESC");
    keys(&mut ed, "s-L i t w o ESC s-h");
    assert_eq!(keys(&mut ed, "u"), ran("evil-undo"));
    assert_eq!(ed.text(), "");
    keys(&mut ed, "u");
    assert_eq!(ed.message(), Some("No further undo information"));
    keys(&mut ed, "s-l");
    assert_eq!(ed.text(), "two");
    keys(&mut ed, "u");
    assert_eq!(ed.text(), "");
    keys(&mut ed, "C-r");
    assert_eq!(ed.text(), "two");
    keys(&mut ed, "s-h C-r");
    assert_eq!(ed.text(), "one");
}

#[test]
fn an_edit_to_a_buffer_of_another_workspace_joins_that_buffers_history() {
    let mut ed = example_config::editor();
    type_str(&mut ed, "home");
    keys(&mut ed, "s-L");
    type_str(&mut ed, "right");
    let steps = ed.undo_tree().len();

    // Something (a Lisp command, a host) edits home's buffer while the other is current.
    let insert = Op::Insert {
        pos: 0,
        text: ">> ".into(),
    };
    ed.apply_ops(1, &[insert], TxnSource::Lisp, None).unwrap();
    assert_eq!(ed.buffer(1).unwrap().text(), ">> home");
    assert_eq!(ed.undo_tree().len(), steps, "not a step of this buffer");

    keys(&mut ed, "C-/");
    assert_eq!(ed.text(), "righ");
    assert_eq!(ed.buffer(1).unwrap().text(), ">> home");
    keys(&mut ed, "s-h C-/");
    assert_eq!(ed.text(), "home", "it is home's newest step");
    keys(&mut ed, "C-/");
    assert_eq!(ed.text(), "hom");
}

#[test]
fn a_closed_workspace_takes_its_undo_history_with_it() {
    let mut ed = example_config::editor();
    type_str(&mut ed, "ab");
    keys(&mut ed, "s-L");
    type_str(&mut ed, "xy");
    let right = ed.current_workspace();
    let logged = ed.log().len();
    ed.close_workspace(right).unwrap();
    assert_eq!(ed.log().len(), logged, "the log keeps its transactions");
    assert_eq!(ed.text(), "ab");
    assert!(ed.undo());
    assert_eq!(ed.text(), "a");
    assert!(ed.undo());
    assert!(!ed.undo());

    // A new workspace in the same place starts with an empty history.
    keys(&mut ed, "s-L");
    assert_eq!(ed.undo_tree().len(), 1);
    assert!(!ed.undo());
}

#[test]
fn a_buffer_outside_the_workspaces_has_a_history_of_its_own() {
    let mut ed = example_config::editor();
    type_str(&mut ed, "ws");
    let shared = ed.create_buffer_in(Tree::ROOT, "shared").unwrap();
    ed.switch_to_buffer(shared).unwrap();
    type_str(&mut ed, "out");
    keys(&mut ed, "C-/");
    assert_eq!(ed.text(), "ou");
    keys(&mut ed, "C-/ C-/ C-/");
    assert_eq!(ed.text(), "");
    assert_eq!(ed.buffer(1).unwrap().text(), "ws");
    ed.switch_to_buffer(1).unwrap();
    keys(&mut ed, "C-/");
    assert_eq!(ed.text(), "w");
    assert_eq!(ed.buffer(shared).unwrap().text(), "");
}

// ----- quitting --------------------------------------------------------------------------------

#[test]
fn c_x_c_c_asks_to_quit_through_the_command_that_checks_for_unsaved_changes() {
    for evil_on in [false, true] {
        let (mut ed, _fs) = with_files();
        ed.set_evil(evil_on);
        assert_eq!(keys(&mut ed, "C-x C-c"), ran("save-buffers-kill-terminal"));
        assert!(ed.take_requests().quit);

        // With unsaved changes in a workspace that is not even current, it asks.
        find(&mut ed, "notes.txt");
        if evil_on {
            keys(&mut ed, "i");
        }
        type_str(&mut ed, "x");
        keys(&mut ed, "ESC s-L");
        assert_eq!(keys(&mut ed, "C-x C-c"), ran("save-buffers-kill-terminal"));
        assert!(!ed.take_requests().quit);
        assert_eq!(
            ed.minibuffer().unwrap().prompt(),
            "1 buffer has unsaved changes; quit anyway? (yes or no) "
        );
        type_str(&mut ed, "yes");
        keys(&mut ed, "RET");
        assert!(ed.take_requests().quit);
    }
}

// ----- invariants ------------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum Step {
    Move { key: &'static str, count: u8 },
    Type(char),
    Undo,
    Redo,
    NewBuffer(u8),
    KillBuffer,
    NextBuffer,
    New,
    Close,
    Next,
    Select(u8),
    Rename(u8),
    AnyBuffer(u8),
}

fn step() -> impl Strategy<Value = Step> {
    let key = prop_oneof![
        Just("s-h"),
        Just("s-l"),
        Just("s-j"),
        Just("s-k"),
        Just("s-H"),
        Just("s-L"),
    ];
    prop_oneof![
        6 => (key, 1u8..3).prop_map(|(key, count)| Step::Move { key, count }),
        6 => prop_oneof![Just('a'), Just('b'), Just('\n')].prop_map(Step::Type),
        3 => Just(Step::Undo),
        2 => Just(Step::Redo),
        2 => (0u8..3).prop_map(Step::NewBuffer),
        2 => Just(Step::KillBuffer),
        1 => Just(Step::NextBuffer),
        1 => Just(Step::New),
        1 => Just(Step::Close),
        1 => Just(Step::Next),
        1 => (1u8..5).prop_map(Step::Select),
        1 => (0u8..3).prop_map(Step::Rename),
        1 => any::<u8>().prop_map(Step::AnyBuffer),
    ]
}

/// Every buffer but the minibuffer, with its text.
fn texts(ed: &Editor) -> Vec<(BufferId, String)> {
    ed.buffers()
        .into_iter()
        .filter(|id| Some(*id) != ed.minibuffer_buffer())
        .map(|id| (id, ed.buffer(id).unwrap().text()))
        .collect()
}

fn check_invariants(ed: &Editor) -> Result<(), TestCaseError> {
    let workspaces = ed.workspaces();
    prop_assert!(!workspaces.is_empty());
    prop_assert!(workspaces.contains(&ed.current_workspace()));
    prop_assert!(ed.minibuffer().is_none());

    // Places and names are unique, the unnamed are called by their place, and every
    // workspace is a container under the root.
    for (index, id) in workspaces.iter().enumerate() {
        prop_assert_eq!(ed.workspace_index(*id), Some(index));
        if !ed.workspace_is_named(*id) {
            let number = (index + 1).to_string();
            prop_assert_eq!(ed.workspace_name(*id), Some(number.as_str()));
        }
    }
    let mut names: Vec<&str> = workspaces
        .iter()
        .map(|id| ed.workspace_name(*id).unwrap())
        .collect();
    names.sort_unstable();
    names.dedup();
    prop_assert_eq!(names.len(), workspaces.len());
    for id in &workspaces {
        let node = ed.tree().node(*id).unwrap();
        prop_assert!(matches!(node.kind(), NodeKind::Element(_)));
        prop_assert_eq!(node.parent(), Some(Tree::ROOT));
    }
    let mut top: Vec<NodeId> = ed.tree().root().children().to_vec();
    top.sort_unstable();
    let mut expected = workspaces.clone();
    expected.extend(
        ed.minibuffer_buffer()
            .and_then(|buffer| ed.buffer_document(buffer)),
    );
    expected.sort_unstable();
    prop_assert_eq!(
        top,
        expected,
        "the root holds the workspaces and the minibuffer"
    );

    // Every buffer is in exactly one workspace.
    let mut seen: Vec<BufferId> = Vec::new();
    for id in &workspaces {
        let buffers = ed.workspace_buffers(*id);
        prop_assert!(!buffers.is_empty(), "workspace {} has no buffer", id);
        for buffer in &buffers {
            prop_assert_eq!(ed.buffer_workspace(*buffer), Some(*id));
            prop_assert!(
                !seen.contains(buffer),
                "buffer {} is in two workspaces",
                buffer
            );
        }
        // Its current buffer is one of its own.
        let current = ed.workspace_current_buffer(*id).unwrap();
        prop_assert!(buffers.contains(&current));
        seen.extend(buffers);
    }
    seen.sort_unstable();
    let all: Vec<BufferId> = texts(ed).into_iter().map(|(id, _)| id).collect();
    prop_assert_eq!(seen, all);

    // The current buffer is the current workspace's current buffer.
    let current = ed.current_buffer();
    prop_assert_eq!(ed.buffer_workspace(current), Some(ed.current_workspace()));
    prop_assert_eq!(
        ed.workspace_current_buffer(ed.current_workspace()),
        Some(current)
    );
    let mut recent = ed.recent_buffers();
    prop_assert_eq!(recent.first(), Some(&current));
    recent.sort_unstable();
    prop_assert_eq!(recent, ed.workspace_buffers(ed.current_workspace()));
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 96, ..ProptestConfig::default() })]

    /// Any sequence of steps along the row, edits, undo and buffer and workspace commands keeps every
    /// buffer in exactly one workspace and the current buffer in the current workspace, and
    /// the buffers partition the undo history (docs/design/decisions/undo-tree.md, UT-0003): typing,
    /// undo and redo never change a buffer other than the current one, of this workspace or
    /// another.
    // spec: core/transactions#R14, core/windows#R2, core/windows#R3, core/windows#R20
    // spec: core/windows#R36, core/windows#R47
    #[test]
    fn buffers_partition_the_history(steps in prop::collection::vec(step(), 1..60)) {
        let mut ed = evil();
        check_invariants(&ed)?;
        for step in steps {
            let workspace = ed.current_workspace();
            let current = ed.current_buffer();
            let before: Vec<(BufferId, String)> = texts(&ed)
                .into_iter()
                .filter(|(id, _)| *id != current)
                .collect();
            let mut edits = false;
            match &step {
                Step::Move { key, count } => {
                    keys(&mut ed, &format!("{count} {key}"));
                }
                Step::Type(c) => {
                    edits = true;
                    keys(&mut ed, "i");
                    let chord = match c {
                        '\n' => "RET".parse().unwrap(),
                        c => KeyChord::char(*c),
                    };
                    ed.handle_key(chord);
                    keys(&mut ed, "ESC");
                }
                Step::Undo => {
                    edits = true;
                    keys(&mut ed, "u");
                }
                Step::Redo => {
                    edits = true;
                    keys(&mut ed, "C-r");
                }
                Step::NewBuffer(n) => {
                    switch_buffer(&mut ed, &format!("buffer{n}"));
                    keys(&mut ed, "ESC");
                }
                Step::KillBuffer => {
                    keys(&mut ed, "SPC b d");
                }
                Step::NextBuffer => {
                    keys(&mut ed, "SPC b ]");
                }
                Step::New => {
                    keys(&mut ed, "SPC TAB n");
                }
                Step::Close => {
                    keys(&mut ed, "SPC TAB d");
                }
                Step::Next => {
                    keys(&mut ed, "SPC TAB ]");
                }
                Step::Select(n) => {
                    keys(&mut ed, &format!("SPC TAB {n}"));
                }
                Step::Rename(n) => {
                    let name = match n {
                        0 => String::new(),
                        n => format!("name{n}"),
                    };
                    ed.run_command_with_args("workspace-rename", None, vec![Value::Str(name)]);
                }
                Step::AnyBuffer(n) => {
                    let all = texts(&ed);
                    let (id, _) = all[*n as usize % all.len()];
                    ed.switch_to_buffer(id).unwrap();
                }
            }
            check_invariants(&ed)?;
            if edits {
                prop_assert_eq!(ed.current_workspace(), workspace);
                prop_assert_eq!(ed.current_buffer(), current);
                for (id, text) in before {
                    prop_assert_eq!(
                        ed.buffer(id).map(|b| b.text()),
                        Some(text),
                        "{:?} changed buffer {} that is not current",
                        step,
                        id
                    );
                }
            }
        }

        // Every buffer started empty, and its own history takes it back there without
        // touching the others.
        for (id, _) in texts(&ed) {
            ed.switch_to_buffer(id).unwrap();
            let others: Vec<(BufferId, String)> =
                texts(&ed).into_iter().filter(|(b, _)| *b != id).collect();
            while ed.undo() {}
            prop_assert_eq!(ed.text(), "", "buffer {} undone to its start", id);
            prop_assert_eq!(
                texts(&ed).into_iter().filter(|(b, _)| *b != id).collect::<Vec<_>>(),
                others
            );
        }
    }
}

// ----- moving buffers between workspaces -------------------------------------------------------

// spec: core/windows#R17
#[test]
fn a_buffer_moves_to_another_workspace_and_the_window_shows_the_next() {
    let mut ed = evil();
    switch_buffer(&mut ed, "a1");
    keys(&mut ed, "ESC");
    switch_buffer(&mut ed, "a2");
    keys(&mut ed, "ESC");
    let home = ed.current_workspace();
    let a1 = ed.find_buffer("a1").unwrap();
    let a2 = ed.find_buffer("a2").unwrap();
    keys(&mut ed, "s-L");
    let side = ed.current_workspace();
    ed.rename_workspace(side, "side").unwrap();
    keys(&mut ed, "s-h");
    assert_eq!(ed.current_buffer(), a2);

    assert_eq!(keys(&mut ed, "SPC TAB m"), ran("workspace-move-buffer"));
    assert_eq!(
        ed.minibuffer().unwrap().prompt(),
        "Move buffer to workspace: "
    );
    // The workspace it is in is not offered.
    assert_eq!(matches(&ed), ["side"]);
    type_str(&mut ed, "side");
    keys(&mut ed, "RET");
    assert_eq!(ed.message(), Some("Moved a2 to workspace side"));
    assert_eq!(ed.buffer_workspace(a2), Some(side));
    // This workspace stays current and shows its next buffer.
    assert_eq!(ed.current_workspace(), home);
    assert_eq!(ed.current_buffer(), a1);
    assert!(!ed.workspace_buffers(home).contains(&a2));
    // There, it is the buffer shown.
    assert_eq!(ed.workspace_current_buffer(side), Some(a2));
    keys(&mut ed, "s-l");
    assert_eq!(ed.current_buffer(), a2);
    // Its undo history went with it.
    type_str(&mut ed, "ihello");
    keys(&mut ed, "ESC u");
    assert_eq!(ed.buffer(a2).unwrap().text(), "");

    // The session keeps it there.
    let session = ed.session();
    let names = |w: usize| -> Vec<String> {
        session.workspaces[w]
            .buffers
            .iter()
            .map(|b| b.name.clone())
            .collect()
    };
    assert_eq!(names(0), ["*scratch*", "a1"]);
    // In the order the buffers were made, as `s-j` and the mode line's place have them.
    assert_eq!(names(1), ["a2"]);
    let mut back = example_config::editor();
    back.restore_session(&session);
    let side = back.find_workspace("side").unwrap();
    let a2 = back.find_buffer("a2").unwrap();
    assert_eq!(back.buffer_workspace(a2), Some(side));
}

// spec: core/windows#R17
#[test]
fn moving_to_a_new_name_makes_the_workspace_and_a_last_buffer_leaves_a_scratch() {
    let mut ed = evil();
    let home = ed.current_workspace();
    let scratch = ed.current_buffer();
    assert_eq!(
        ed.run_command_with_args(
            "workspace-move-buffer",
            None,
            vec![Value::Str("notes".to_owned())]
        ),
        ran("workspace-move-buffer")
    );
    let notes = ed.find_workspace("notes").expect("made");
    assert_eq!(ed.workspace_count(), 2);
    assert_eq!(ed.workspace_index(notes), Some(1));
    assert_eq!(ed.buffer_workspace(scratch), Some(notes));
    assert_eq!(ed.current_workspace(), home);
    let left = ed.current_buffer();
    assert_ne!(left, scratch);
    assert_eq!(ed.buffer_name(left), Some("*scratch*"));
    assert_eq!(ed.buffer_workspace(left), Some(home));

    // Not to where it is, and not to a number no workspace has.
    let outcome = ed.run_command_with_args(
        "workspace-move-buffer",
        None,
        vec![Value::Str("1".to_owned())],
    );
    assert_eq!(failed_kind(&outcome), WORKSPACE_ERROR);
    let outcome = ed.run_command_with_args(
        "workspace-move-buffer",
        None,
        vec![Value::Str("7".to_owned())],
    );
    assert_eq!(failed_kind(&outcome), WORKSPACE_ERROR);
    assert_eq!(ed.workspace_count(), 2);
}

// spec: core/windows#R18
#[test]
fn a_prefix_brings_a_buffer_of_another_workspace_here() {
    let mut ed = evil();
    switch_buffer(&mut ed, "a1");
    keys(&mut ed, "ESC s-L");
    switch_buffer(&mut ed, "b1");
    keys(&mut ed, "ESC");
    let right = ed.current_workspace();
    ed.rename_workspace(right, "side").unwrap();
    keys(&mut ed, "s-h");
    let home = ed.current_workspace();
    let b1 = ed.find_buffer("b1").unwrap();

    assert_eq!(
        keys(&mut ed, "SPC u SPC b B"),
        ran("switch-to-buffer-any-workspace")
    );
    assert_eq!(
        ed.minibuffer().unwrap().prompt(),
        "Bring buffer here (any workspace): "
    );
    type_str(&mut ed, "side/b1");
    keys(&mut ed, "RET");
    assert_eq!(ed.current_workspace(), home);
    assert_eq!(ed.current_buffer(), b1);
    assert_eq!(ed.buffer_workspace(b1), Some(home));
    assert_ne!(ed.workspace_current_buffer(right), Some(b1));
    assert!(!ed.workspace_buffers(right).contains(&b1));

    // Without the prefix it still jumps.
    let a1 = ed.find_buffer("a1").unwrap();
    ed.move_buffer_to_workspace(a1, right).unwrap();
    keys(&mut ed, "SPC b B");
    type_str(&mut ed, "side/a1");
    keys(&mut ed, "RET");
    assert_eq!(ed.current_workspace(), right);
    assert_eq!(ed.current_buffer(), a1);
}
