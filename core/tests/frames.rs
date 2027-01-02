//! Frames: several OS windows of one editor (WIN-0018). One list of workspaces, each frame
//! showing one of them; cycling passes over those other frames show; the picker focuses the
//! frame that shows a workspace; closing a frame keeps its workspace; windmove goes from
//! frame to frame by their places on the screen; each frame has its own size; the session
//! keeps the frames.

use edom_example_config as example_config;

use std::sync::Arc;

use edom_core::{
    Direction, Editor, KeyOutcome, MemFs, NodeId, Op, SavedSession, ScreenRect, TxnSource, Value,
};

fn editor() -> Editor {
    let mut ed = example_config::editor();
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me");
    ed.set_file_system(fs);
    ed
}

fn run(ed: &mut Editor, command: &str) -> KeyOutcome {
    ed.run_command(command, None)
}

fn run_with(ed: &mut Editor, command: &str, arg: &str) -> KeyOutcome {
    ed.run_command_with_args(command, None, vec![Value::Str(arg.to_owned())])
}

fn ok(outcome: KeyOutcome) {
    assert!(
        !matches!(outcome, KeyOutcome::Failed { .. }),
        "the command failed: {outcome:?}"
    );
}

fn check(ed: &Editor) {
    ed.check_window_invariants().unwrap();
}

fn text_buffer(ed: &mut Editor, name: &str, text: &str) -> u64 {
    let id = ed.create_buffer(name);
    let op = Op::Insert {
        pos: 0,
        text: text.to_owned(),
    };
    ed.apply_ops(id, &[op], TxnSource::Lisp, None).unwrap();
    id
}

fn rect(x: i32, y: i32, width: u32, height: u32) -> ScreenRect {
    ScreenRect {
        x,
        y,
        width,
        height,
    }
}

fn name(ed: &Editor, workspace: NodeId) -> String {
    ed.workspace_name(workspace).unwrap().to_owned()
}

// spec: core/windows#R1
#[test]
fn a_new_editor_has_one_frame_showing_the_current_workspace() {
    let ed = editor();
    assert_eq!(ed.frames().len(), 1);
    let frame = ed.focused_frame();
    assert_eq!(ed.frame_workspace(frame), Some(ed.current_workspace()));
    check(&ed);
}

// spec: core/windows#R51
#[test]
fn make_frame_opens_a_new_workspace_on_the_current_buffer_and_focuses_it() {
    let mut ed = editor();
    let first_frame = ed.focused_frame();
    let first = ed.current_workspace();
    let notes = text_buffer(&mut ed, "notes", "hello");
    ed.switch_to_buffer(notes).unwrap();

    ok(run(&mut ed, "make-frame"));
    check(&ed);
    let frame = ed.focused_frame();
    assert_ne!(frame, first_frame);
    assert_eq!(ed.frames(), vec![first_frame, frame]);
    assert_eq!(
        ed.take_frame_focus(),
        Some(frame),
        "the host is asked to focus it"
    );
    let new = ed.current_workspace();
    assert_ne!(new, first);
    assert_eq!(ed.frame_workspace(frame), Some(new));
    assert_eq!(
        ed.workspace_index(new),
        Some(1),
        "beside the current one in the row"
    );
    // One window on the buffer, which stays in its workspace and is shown in both frames
    // (WIN-0020): the new workspace has it as a guest and a `*scratch*` of its own.
    assert_eq!(ed.window_count(), 1);
    assert_eq!(ed.current_buffer(), notes);
    assert_eq!(ed.buffer_workspace(notes), Some(first));
    assert_eq!(ed.workspace_guests(new), vec![notes]);
    let own: Vec<String> = ed
        .workspace_buffers(new)
        .iter()
        .map(|b| ed.buffer_name(*b).unwrap().to_owned())
        .collect();
    assert_eq!(own, ["*scratch*"]);
    assert_eq!(ed.frame_workspace(first_frame), Some(first));
    assert_eq!(ed.workspace_current_buffer(first), Some(notes));
}

// spec: core/windows#R36
#[test]
fn both_frames_show_the_buffer_each_with_its_own_point() {
    let mut ed = editor();
    let notes = text_buffer(&mut ed, "notes", "hello\nworld\n");
    ed.switch_to_buffer(notes).unwrap();
    ed.set_point(notes, 2).unwrap();
    ok(run(&mut ed, "make-frame"));
    let second = ed.focused_frame();
    let new = ed.current_workspace();
    assert_eq!(
        ed.buffer(notes).unwrap().point(),
        2,
        "it starts where it was"
    );
    ed.set_point(notes, 8).unwrap();
    // An edit in one frame is seen in the other: one buffer.
    let insert = Op::Insert {
        pos: 0,
        text: ">".to_owned(),
    };
    ed.apply_ops(notes, &[insert], TxnSource::Lisp, None)
        .unwrap();
    check(&ed);
    ed.focus_frame(1).unwrap();
    assert_eq!(ed.current_buffer(), notes);
    assert_eq!(
        ed.buffer(notes).unwrap().point(),
        3,
        "the first frame's point"
    );
    assert_eq!(ed.text(), ">hello\nworld\n");
    ed.focus_frame(second).unwrap();
    assert_eq!(ed.current_buffer(), notes);
    assert_eq!(
        ed.buffer(notes).unwrap().point(),
        9,
        "the new frame's point"
    );
    // Going to the buffer from the new frame stays in it.
    ed.switch_to_buffer(notes).unwrap();
    assert_eq!(ed.focused_frame(), second);
    assert_eq!(ed.current_workspace(), new);
    // Away and back again, through the buffer list.
    let scratch = ed.workspace_buffers(new)[0];
    ed.switch_to_buffer(scratch).unwrap();
    assert!(ed.recent_buffers().contains(&notes));
    ed.switch_to_buffer(notes).unwrap();
    assert_eq!(ed.focused_frame(), second);
    check(&ed);
}

// spec: core/windows#R45
#[test]
fn killing_a_buffer_two_frames_show_leaves_each_its_next() {
    let mut ed = editor();
    let notes = text_buffer(&mut ed, "notes", "hello");
    ed.switch_to_buffer(notes).unwrap();
    ok(run(&mut ed, "make-frame"));
    let new = ed.current_workspace();
    ed.remove_node(notes).unwrap();
    check(&ed);
    assert!(ed.workspace_guests(new).is_empty());
    assert_ne!(ed.current_buffer(), notes);
    let first = ed.frame_workspace(1).unwrap();
    assert_ne!(ed.workspace_current_buffer(first), Some(notes));
}

// spec: core/windows#R17
#[test]
fn a_guest_moved_to_its_workspace_is_its_own() {
    let mut ed = editor();
    let notes = text_buffer(&mut ed, "notes", "hello");
    ed.switch_to_buffer(notes).unwrap();
    ok(run(&mut ed, "make-frame"));
    let new = ed.current_workspace();
    ed.move_buffer_to_workspace(notes, new).unwrap();
    assert!(ed.workspace_guests(new).is_empty());
    assert_eq!(ed.buffer_workspace(notes), Some(new));
    check(&ed);
}

// spec: core/windows#R51
#[test]
fn a_new_frame_opens_offset_from_the_focused_one() {
    let mut ed = editor();
    ok(run(&mut ed, "make-frame"));
    assert_eq!(
        ed.frame_screen_rect(ed.focused_frame()),
        None,
        "nowhere known yet"
    );
    ed.set_frame_screen_rect(1, rect(100, 50, 800, 600));
    ed.focus_frame(1).unwrap();
    ok(run(&mut ed, "make-frame"));
    let third = ed.focused_frame();
    let cascade = edom_core::FRAME_CASCADE;
    assert_eq!(cascade, 30);
    assert_eq!(
        ed.frame_screen_rect(third),
        Some(rect(100 + cascade, 50 + cascade, 800, 600))
    );
}

// spec: core/windows#R56, core/windows#R58
#[test]
fn the_session_keeps_a_buffer_two_frames_show() {
    let mut ed = editor();
    let notes = text_buffer(&mut ed, "notes", "hello\nworld\n");
    ed.switch_to_buffer(notes).unwrap();
    ed.set_point(notes, 1).unwrap();
    ok(run(&mut ed, "make-frame"));
    ed.set_point(notes, 7).unwrap();
    let session = ed.session();
    assert_eq!(session.workspaces[1].guests, vec![(0, 1)]);
    let text = session.to_text();
    assert!(text.contains("(guests (0 1))"), "{text}");
    let back = SavedSession::from_text(&text).unwrap();
    assert_eq!(back, session);

    let mut restored = editor();
    restored.restore_session(&back);
    check(&restored);
    assert_eq!(restored.frames().len(), 2);
    // The new frame had the keyboard: it is the first frame now, and the other shows the
    // workspace that owns the buffer.
    let other = restored.frames()[1];
    let (a, b) = (
        restored.workspaces()[0],
        restored.frame_workspace(1).unwrap(),
    );
    assert_eq!(restored.workspace_index(b), Some(1));
    assert_eq!(restored.frame_workspace(other), Some(a));
    let shown = restored.workspace_current_buffer(a).unwrap();
    assert_eq!(restored.buffer_name(shown), Some("notes"));
    assert_eq!(restored.workspace_current_buffer(b), Some(shown));
    assert_eq!(restored.workspace_guests(b), vec![shown]);
    assert_eq!(restored.buffer_workspace(shown), Some(a));
    // Each frame's point came back.
    assert_eq!(restored.buffer(shown).unwrap().point(), 7);
    restored.focus_frame(other).unwrap();
    assert_eq!(restored.buffer(shown).unwrap().point(), 1);
    restored.focus_frame(1).unwrap();
    // The same again (the frames are listed focused first now).
    assert_eq!(restored.session().workspaces, session.workspaces);
}

// spec: core/windows#R12
#[test]
fn cycling_passes_over_the_workspaces_other_frames_show() {
    let mut ed = editor();
    let a = ed.current_workspace();
    let b = ed.create_workspace(1);
    let c = ed.create_workspace(2);
    // Frame 2 shows a new workspace at place 1: a, x, b, c.
    ok(run(&mut ed, "make-frame"));
    let other = ed.focused_frame();
    let x = ed.current_workspace();
    assert_eq!(ed.workspaces(), vec![a, x, b, c]);
    // Back in the first frame, x is not stepped to.
    ed.focus_frame(1).unwrap();
    assert_eq!(ed.current_workspace(), a);
    ok(run(&mut ed, "workspace-next"));
    assert_eq!(ed.current_workspace(), b);
    ok(run(&mut ed, "workspace-previous"));
    assert_eq!(ed.current_workspace(), a);
    ok(run(&mut ed, "workspace-previous"));
    assert_eq!(ed.current_workspace(), c, "wrapping, past x");
    // s-h and s-l (workspace-left and -right) too.
    ok(run(&mut ed, "workspace-left"));
    assert_eq!(ed.current_workspace(), b);
    ok(run(&mut ed, "workspace-left"));
    assert_eq!(ed.current_workspace(), a, "x is passed over");
    assert_eq!(
        ed.frame_workspace(other),
        Some(x),
        "the other frame keeps x"
    );
    check(&ed);

    // In the other frame only x and the workspaces the first frame does not show.
    ed.focus_frame(other).unwrap();
    ok(run(&mut ed, "workspace-next"));
    assert_eq!(ed.current_workspace(), b);
    check(&ed);
}

// spec: core/windows#R13, core/windows#R14
#[test]
fn cycling_with_no_workspace_free_says_so() {
    let mut ed = editor();
    let a = ed.current_workspace();
    ok(run(&mut ed, "make-frame"));
    let x = ed.current_workspace();
    ok(run(&mut ed, "workspace-next"));
    assert_eq!(ed.current_workspace(), x);
    assert_eq!(
        ed.message(),
        Some("No other workspace that no other frame shows")
    );
    assert_eq!(ed.frame_workspace(1), Some(a));
    check(&ed);
}

// spec: core/windows#R14a
#[test]
fn the_picker_focuses_the_frame_that_shows_a_workspace() {
    let mut ed = editor();
    let a = ed.current_workspace();
    let free = ed.create_workspace(1);
    ok(run(&mut ed, "make-frame"));
    let other = ed.focused_frame();
    let x = ed.current_workspace();
    ed.take_frame_focus();

    // From the first frame, choosing x focuses the frame that shows it.
    ed.focus_frame(1).unwrap();
    let x_name = name(&ed, x);
    ok(run_with(&mut ed, "workspace-switch", &x_name));
    assert_eq!(ed.focused_frame(), other);
    assert_eq!(ed.take_frame_focus(), Some(other));
    assert_eq!(ed.current_workspace(), x);
    assert_eq!(
        ed.frame_workspace(1),
        Some(a),
        "the first frame keeps its own"
    );

    // A workspace no frame shows is shown in the frame that has the keyboard.
    let free_name = name(&ed, free);
    ok(run_with(&mut ed, "workspace-switch", &free_name));
    assert_eq!(ed.focused_frame(), other);
    assert_eq!(ed.take_frame_focus(), None);
    assert_eq!(ed.frame_workspace(other), Some(free));
    assert_eq!(ed.workspace_frame(x), None, "x is shown by no frame now");
    check(&ed);
}

// spec: core/windows#R53
#[test]
fn closing_a_frame_keeps_its_workspace_in_the_list() {
    let mut ed = editor();
    let a = ed.current_workspace();
    ok(run(&mut ed, "make-frame"));
    let other = ed.focused_frame();
    let x = ed.current_workspace();
    ed.take_frame_focus();

    ok(run(&mut ed, "delete-frame"));
    check(&ed);
    assert_eq!(ed.frames(), vec![1]);
    assert_eq!(ed.focused_frame(), 1);
    assert_eq!(ed.take_frame_focus(), Some(1));
    assert_eq!(ed.current_workspace(), a);
    assert_eq!(ed.workspaces(), vec![a, x], "x stays, shown by no frame");
    assert_eq!(ed.workspace_frame(x), None);
    assert!(ed.delete_frame(other).is_err(), "it is gone");

    // Now x is free to cycle to.
    ok(run(&mut ed, "workspace-next"));
    assert_eq!(ed.current_workspace(), x);
    check(&ed);
}

// spec: core/windows#R53, shell/app#R49
#[test]
fn closing_the_last_frame_quits() {
    let mut ed = editor();
    assert!(ed.delete_frame(1).is_err());
    ok(run(&mut ed, "delete-frame"));
    assert!(!ed.take_requests().quit, "it asks first");
    ed.handle_key(edom_core::KeyChord::char('y'));
    assert!(ed.take_requests().quit);
}

// spec: core/windows#R53
#[test]
fn closing_a_frame_that_is_not_focused_keeps_the_keyboard_where_it_is() {
    let mut ed = editor();
    ok(run(&mut ed, "make-frame"));
    let other = ed.focused_frame();
    let x = ed.current_workspace();
    ed.take_frame_focus();
    ed.delete_frame(1).unwrap();
    assert_eq!(ed.frames(), vec![other]);
    assert_eq!(ed.current_workspace(), x);
    assert_eq!(ed.take_frame_focus(), None);
    check(&ed);
}

// spec: core/windows#R16
#[test]
fn closing_a_workspace_another_frame_shows_gives_that_frame_another() {
    let mut ed = editor();
    let a = ed.current_workspace();
    ok(run(&mut ed, "make-frame"));
    let other = ed.focused_frame();
    let x = ed.current_workspace();
    ed.focus_frame(1).unwrap();
    // No workspace is free: closing x makes a fresh one for the other frame.
    ed.close_workspace(x).unwrap();
    check(&ed);
    let fresh = ed.frame_workspace(other).unwrap();
    assert!(fresh != a && fresh != x);
    assert_eq!(ed.current_workspace(), a);
    assert_eq!(ed.focused_frame(), 1);

    // With one free, that one.
    let free = ed.create_workspace(5);
    ed.close_workspace(fresh).unwrap();
    assert_eq!(ed.frame_workspace(other), Some(free));
    check(&ed);

    // Closing the focused frame's workspace: the most recent one no other frame shows.
    let spare = ed.create_workspace(0);
    ed.close_workspace(a).unwrap();
    assert_eq!(ed.current_workspace(), spare);
    assert_eq!(ed.frame_workspace(other), Some(free));
    check(&ed);
}

// spec: core/windows#R49, core/windows#R50
#[test]
fn the_host_focusing_a_frame_makes_its_workspace_current() {
    let mut ed = editor();
    let a = ed.current_workspace();
    ok(run(&mut ed, "make-frame"));
    let x = ed.current_workspace();
    let shown = ed.current_buffer();
    ed.focus_frame(1).unwrap();
    assert_eq!(ed.current_workspace(), a);
    let other = ed.frames()[1];
    ed.focus_frame(other).unwrap();
    assert_eq!(ed.current_workspace(), x);
    assert_eq!(ed.current_buffer(), shown);
    // Not while a prompt is open.
    ok(run(&mut ed, "workspace-switch"));
    assert!(ed.focus_frame(1).is_err());
    assert_eq!(ed.focused_frame(), other);
    check(&ed);
}

// spec: core/windows#R54
#[test]
fn windmove_goes_to_the_frame_that_way_at_the_window_by_its_near_edge() {
    let mut ed = editor();
    ed.set_evil(true);
    let left_frame = ed.focused_frame();
    let left_window = ed.selected_window();
    ok(run(&mut ed, "make-frame"));
    let right_frame = ed.focused_frame();
    // The right frame: [[top / bottom] | far], so its left edge has two windows.
    let top = ed.selected_window();
    let far = ed.split_window(top, Direction::Right, None).unwrap();
    let bottom = ed.split_window(top, Direction::Down, None).unwrap();
    ed.set_frame_screen_rect(left_frame, rect(0, 0, 1000, 800));
    ed.set_frame_screen_rect(right_frame, rect(1000, 0, 1000, 800));

    // From the left frame, with the cursor in the top half: the top window.
    ed.focus_frame(left_frame).unwrap();
    ok(run(&mut ed, "windmove-right"));
    assert_eq!(ed.focused_frame(), right_frame);
    assert_eq!(ed.selected_window(), top);
    assert_eq!(ed.take_frame_focus(), Some(right_frame));
    check(&ed);

    // Back left from the right frame's left column.
    ok(run(&mut ed, "windmove-left"));
    assert_eq!(ed.focused_frame(), left_frame);
    assert_eq!(ed.selected_window(), left_window);

    // With the cursor low in the left frame: the bottom window.
    let long: String = (0..40).map(|i| format!("line {i}\n")).collect();
    let buffer = text_buffer(&mut ed, "long", &long);
    ed.switch_to_buffer(buffer).unwrap();
    ed.set_window_size(left_window, 24, 80).unwrap();
    let low = ed.buffer(buffer).unwrap().line_start(20);
    ed.set_point(buffer, low).unwrap();
    ed.run_command("windmove-right", None);
    ed.windows_after_command();
    assert_eq!(ed.selected_window(), bottom);

    // Within a frame nothing changed: right from the bottom window is `far`.
    ok(run(&mut ed, "evil-window-right"));
    assert_eq!(ed.selected_window(), far);
    // Nothing further right: it fails, as at the edge of one frame.
    let outcome = run(&mut ed, "windmove-right");
    assert!(matches!(outcome, KeyOutcome::Failed { .. }), "{outcome:?}");
    // Nothing above either.
    let outcome = run(&mut ed, "windmove-up");
    assert!(matches!(outcome, KeyOutcome::Failed { .. }), "{outcome:?}");
    check(&ed);
}

// spec: core/windows#R54
#[test]
fn windmove_does_not_cross_to_a_frame_whose_place_is_unknown() {
    let mut ed = editor();
    ok(run(&mut ed, "make-frame"));
    ed.focus_frame(1).unwrap();
    let outcome = run(&mut ed, "windmove-right");
    assert!(matches!(outcome, KeyOutcome::Failed { .. }), "{outcome:?}");
    assert_eq!(ed.focused_frame(), 1);
}

// spec: core/windows#R54
#[test]
fn windmove_picks_the_nearest_frame_that_way_level_with_the_cursor() {
    let mut ed = editor();
    ok(run(&mut ed, "make-frame"));
    let below = ed.focused_frame();
    ed.focus_frame(1).unwrap();
    ok(run(&mut ed, "make-frame"));
    let beside_far = ed.focused_frame();
    ed.focus_frame(1).unwrap();
    ok(run(&mut ed, "make-frame"));
    let beside = ed.focused_frame();
    ed.set_frame_screen_rect(1, rect(0, 0, 800, 600));
    ed.set_frame_screen_rect(below, rect(0, 650, 800, 600));
    ed.set_frame_screen_rect(beside_far, rect(2000, 0, 800, 600));
    ed.set_frame_screen_rect(beside, rect(900, 0, 800, 600));
    ed.focus_frame(1).unwrap();
    ok(run(&mut ed, "windmove-right"));
    assert_eq!(ed.focused_frame(), beside);
    ok(run(&mut ed, "windmove-right"));
    assert_eq!(ed.focused_frame(), beside_far);
    ed.focus_frame(1).unwrap();
    ok(run(&mut ed, "windmove-down"));
    assert_eq!(ed.focused_frame(), below);
    ok(run(&mut ed, "windmove-up"));
    assert_eq!(ed.focused_frame(), 1);
}

// spec: core/windows#R40b, core/windows#R48
#[test]
fn each_frame_has_its_own_size() {
    let mut ed = editor();
    let small = ed.selected_window();
    ok(run(&mut ed, "make-frame"));
    let big_frame = ed.focused_frame();
    let big = ed.selected_window();
    let beside = ed.split_window(big, Direction::Right, None).unwrap();
    // The host reports the small frame's window and one window of the big one.
    ed.set_window_size(small, 20, 60).unwrap();
    ed.set_window_size(big, 50, 100).unwrap();
    assert_eq!(ed.frame_size(1), Some((20, 60)));
    assert_eq!(ed.frame_size(big_frame), Some((50, 200)));
    // The window not reported yet is estimated from its own frame's area.
    assert_eq!(ed.window_size(beside), Some((50, 100)));
    assert_eq!(ed.window_size(small), Some((20, 60)));
    // A split in the small frame is estimated from the small frame.
    ed.focus_frame(1).unwrap();
    let under = ed.split_window(small, Direction::Down, None).unwrap();
    assert_eq!(ed.window_size(under), Some((10, 60)));
    check(&ed);
}

// spec: core/windows#R56, core/windows#R58
#[test]
fn the_session_keeps_the_frames() {
    let mut ed = editor();
    let a = ed.current_workspace();
    let spare = ed.create_workspace(1);
    ed.rename_workspace(spare, "spare").unwrap();
    ok(run(&mut ed, "make-frame"));
    let other = ed.focused_frame();
    ed.set_frame_screen_rect(1, rect(10, 20, 800, 600));
    ed.set_frame_screen_rect(other, rect(900, 20, 700, 500));
    ed.focus_frame(1).unwrap();
    let session = ed.session();
    assert_eq!(session.frames.len(), 2);
    let text = session.to_text();
    assert!(text.contains("(frames"), "{text}");
    let back = SavedSession::from_text(&text).unwrap();
    assert_eq!(back, session);

    let mut restored = editor();
    restored.restore_session(&back);
    check(&restored);
    let frames = restored.frames();
    assert_eq!(frames.len(), 2);
    assert_eq!(
        frames[0], 1,
        "the focused frame keeps the host's first window"
    );
    assert_eq!(restored.focused_frame(), 1);
    assert_eq!(restored.frame_screen_rect(1), Some(rect(10, 20, 800, 600)));
    assert_eq!(
        restored.frame_screen_rect(frames[1]),
        Some(rect(900, 20, 700, 500))
    );
    let names: Vec<String> = frames
        .iter()
        .map(|f| name(&restored, restored.frame_workspace(*f).unwrap()))
        .collect();
    assert_eq!(names, vec!["1", "2"]);
    assert_eq!(restored.workspace_count(), 3);
    assert_eq!(restored.session(), session);
    let _ = a;
}

// spec: core/windows#R56, core/windows#R58
#[test]
fn a_session_without_frames_comes_back_in_one_frame() {
    let mut ed = editor();
    ed.create_workspace(1);
    ok(run(&mut ed, "make-frame"));
    let mut session = ed.session();
    session.frames.clear();
    let text = session.to_text();
    assert!(!text.contains("(frames"), "{text}");
    let back = SavedSession::from_text(&text).unwrap();
    assert!(back.frames.is_empty());

    let mut restored = editor();
    restored.restore_session(&back);
    check(&restored);
    assert_eq!(restored.frames(), vec![1]);
    assert_eq!(restored.workspace_count(), 3);
    assert_eq!(
        restored.workspace_index(restored.current_workspace()),
        Some(session.current)
    );
}

// spec: core/windows#R56, core/windows#R58
#[test]
fn a_restored_frame_whose_workspace_is_gone_shows_a_free_one() {
    let mut ed = editor();
    ed.create_workspace(1);
    ok(run(&mut ed, "make-frame"));
    let mut session = ed.session();
    // The second frame names a workspace that is not in the file, the third repeats one.
    session.frames[1].workspace = 17;
    session.frames.push(session.frames[0].clone());
    let mut restored = editor();
    restored.restore_session(&session);
    check(&restored);
    assert_eq!(restored.frames().len(), 3);
    assert!(restored.workspace_count() >= 3);
}

// spec: core/windows#R52
#[test]
fn the_c_x_5_keys_are_emacss_frame_commands() {
    let mut ed = Editor::new();
    for (key, command) in [
        ("C-x 5 2", "make-frame"),
        ("C-x 5 0", "delete-frame"),
        ("C-x 5 o", "other-frame"),
        ("C-x 5 f", "find-file-other-frame"),
        ("C-x 5 C-f", "find-file-other-frame"),
        ("C-x 5 b", "switch-to-buffer-other-frame"),
    ] {
        let seq: edom_core::KeySeq = key.parse().unwrap();
        assert_eq!(
            ed.describe_key(&seq).map(|d| d.command).as_deref(),
            Some(command),
            "{key}"
        );
    }
    // other-frame with one frame does nothing; with three it goes round, both ways.
    ok(run(&mut ed, "other-frame"));
    let first = ed.focused_frame();
    let second = ed.make_frame().unwrap();
    let third = ed.make_frame().unwrap();
    assert_eq!(ed.focused_frame(), third);
    ed.take_frame_focus();
    ok(run(&mut ed, "other-frame"));
    assert_eq!(ed.focused_frame(), first);
    assert_eq!(
        ed.take_frame_focus(),
        Some(first),
        "the host brings it forward"
    );
    assert_eq!(ed.frame_workspace(first), Some(ed.current_workspace()));
    ok(ed.run_command("other-frame", Some(-1)));
    assert_eq!(ed.focused_frame(), third);
    ok(ed.run_command("other-frame", Some(2)));
    assert_eq!(ed.focused_frame(), second);
    check(&ed);
}

// spec: core/windows#R55
#[test]
fn switch_to_buffer_and_find_file_other_frame_show_it_in_a_new_frame() {
    let mut ed = example_config::editor();
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me");
    fs.add_file("/home/me/notes.txt", "notes\n");
    ed.set_file_system(fs);
    let other = text_buffer(&mut ed, "other", "other text\n");
    let start = ed.current_buffer();
    ok(run_with(&mut ed, "switch-to-buffer-other-frame", "other"));
    assert_eq!(ed.frames().len(), 2);
    assert_eq!(ed.current_buffer(), other);
    let first = ed.frames()[0];
    let first_workspace = ed.frame_workspace(first).unwrap();
    assert_eq!(
        ed.workspace_current_buffer(first_workspace),
        Some(start),
        "the frame it was asked from keeps its buffer"
    );
    check(&ed);

    ok(run_with(&mut ed, "find-file-other-frame", "~/notes.txt"));
    assert_eq!(ed.frames().len(), 3);
    let notes = ed.current_buffer();
    assert_eq!(ed.buffer_name(notes), Some("notes.txt"));
    assert_eq!(
        ed.frame_workspace(ed.focused_frame()),
        Some(ed.current_workspace())
    );
    // A file a buffer visits already is shown, not read again.
    ok(run_with(&mut ed, "find-file-other-frame", "~/notes.txt"));
    assert_eq!(ed.frames().len(), 4);
    assert_eq!(ed.current_buffer(), notes);
    check(&ed);
}

// spec: core/windows#R71
#[test]
fn other_frame_with_a_huge_count_goes_round_without_overflowing() {
    let mut ed = editor();
    ok(run(&mut ed, "make-frame"));
    ok(run(&mut ed, "make-frame"));
    let frames = ed.frames();
    assert_eq!(frames.len(), 3);
    // The last frame is focused: at + n overflowed an i64 here.
    assert_eq!(ed.focused_frame(), frames[2]);
    ed.other_frame(i64::MAX).unwrap();
    // 2^63 - 1 is 1 more than a multiple of 3: the frame after the last is the first.
    assert_eq!(ed.focused_frame(), frames[0]);
    ed.other_frame(i64::MIN).unwrap();
    check(&ed);
    ok(ed.run_command("other-frame", Some(i64::MAX)));
    ok(ed.run_command("other-frame", Some(i64::MIN)));
    check(&ed);
}

// spec: core/windows#R69, core/session#R7
#[test]
fn a_session_makes_at_most_one_frame_per_workspace() {
    let mut ed = editor();
    ed.create_workspace(1);
    let mut session = ed.session();
    assert_eq!(session.workspaces.len(), 2);
    // A planted session: ten thousand frames, all naming workspaces that are gone or shown.
    let frame = session.frames[0].clone();
    session.frames = (0..10_000)
        .map(|i| {
            let mut f = frame.clone();
            f.workspace = if i % 2 == 0 { 0 } else { 99 + i };
            f
        })
        .collect();
    let mut restored = editor();
    restored.restore_session(&session);
    check(&restored);
    assert!(restored.frames().len() <= restored.workspace_count());
    assert!(restored.frames().len() <= 2, "{}", restored.frames().len());
}

// spec: core/windows#R66, core/windows#R67
#[test]
fn restored_windows_are_each_at_least_the_smallest_share() {
    use edom_core::{Axis, SavedLayout, SavedWindow};
    let ed = editor();
    let mut session = ed.session();
    let window = |_| {
        (
            1,
            SavedLayout::Window(SavedWindow {
                buffer: 0,
                point: 0,
                start: 0,
            }),
        )
    };
    // A thousand windows side by side, each a millionth wide, and in the middle one a split
    // of a thousand rows; the selected window is the last.
    let mut columns: Vec<(u32, SavedLayout)> = (0..1000).map(window).collect();
    columns[500] = (
        500_000,
        SavedLayout::Split {
            axis: Axis::Rows,
            children: (0..1000).map(window).collect(),
        },
    );
    session.workspaces[0].windows = SavedLayout::Split {
        axis: Axis::Columns,
        children: columns,
    };
    session.workspaces[0].selected = 1998;
    let mut restored = editor();
    restored.restore_session(&session);
    check(&restored);
    let windows = restored.windows();
    assert!(windows.len() <= 625, "{}", windows.len());
    for id in &windows {
        let rect = restored.window_rect(*id).unwrap();
        assert!(
            rect.width >= 0.04 - 1e-9 && rect.height >= 0.04 - 1e-9,
            "{rect:?}"
        );
    }
    // The selected window was kept: the last column.
    let selected = restored.window_rect(restored.selected_window()).unwrap();
    assert!(
        (selected.x + selected.width - 1.0).abs() < 1e-9,
        "{selected:?}"
    );
}

/// A session saved before WIN-0024, where `enlarge-window` had left three windows in a
/// row 0.108 high: the restore keeps all seven windows, each at least 0.04, rather than
/// dropping the third.
// spec: core/windows#R66
#[test]
fn a_nested_split_saved_too_small_keeps_its_windows() {
    use edom_core::{Axis, SavedLayout, SavedWindow};
    let ed = editor();
    let mut session = ed.session();
    let window = |share: u32| {
        (
            share,
            SavedLayout::Window(SavedWindow {
                buffer: 0,
                point: 0,
                start: 0,
            }),
        )
    };
    let rows = SavedLayout::Split {
        axis: Axis::Rows,
        children: vec![window(379_630), window(370_370), window(250_000)],
    };
    let top = SavedLayout::Split {
        axis: Axis::Columns,
        children: vec![(900_000, rows), window(100_000)],
    };
    session.workspaces[0].windows = SavedLayout::Split {
        axis: Axis::Rows,
        children: vec![
            (108_000, top),
            window(432_000),
            window(60_000),
            window(400_000),
        ],
    };
    session.workspaces[0].selected = 0;
    let mut restored = editor();
    assert_eq!(restored.restore_session(&session), Vec::<String>::new());
    check(&restored);
    let windows = restored.windows();
    assert_eq!(windows.len(), 7);
    for id in &windows {
        let rect = restored.window_rect(*id).unwrap();
        assert!(
            rect.width >= 0.04 - 1e-9 && rect.height >= 0.04 - 1e-9,
            "{rect:?}"
        );
    }
}

// spec: core/windows#R73
#[test]
fn the_area_a_window_report_implies_is_capped() {
    let mut ed = editor();
    ok(run(&mut ed, "split-window-below"));
    let windows = ed.windows();
    // A report of millions of lines from a window half the area high.
    ed.set_window_size(windows[0], 5_000_000, 3_000_000)
        .unwrap();
    let (lines, columns) = ed.frame_size(ed.focused_frame()).unwrap();
    assert_eq!((lines, columns), (10_000, 10_000));
    // The other window's estimate follows the capped area.
    let (other_lines, other_columns) = ed.window_size(windows[1]).unwrap();
    assert!(other_lines <= 10_000 && other_columns <= 10_000);
}

// spec: core/session#R45
#[test]
fn at_most_32_frames_are_restored_and_the_rest_noted() {
    let mut ed = editor();
    for i in 1..40 {
        ed.create_workspace(i);
    }
    let mut session = ed.session();
    let frame = session.frames[0].clone();
    session.frames = (0..40)
        .map(|i| {
            let mut f = frame.clone();
            f.workspace = i;
            f
        })
        .collect();
    let mut restored = editor();
    let notes = restored.restore_session(&session);
    check(&restored);
    assert_eq!(restored.frames().len(), 32);
    assert!(
        notes.contains(&"8 frames of the session were not restored".to_owned()),
        "{notes:?}"
    );
}

// spec: core/session#R44
#[test]
fn restored_names_lose_control_characters_and_are_cut_to_300() {
    let ed = editor();
    let mut session = ed.session();
    let long = format!("a\nb\u{1b}[31m{}", "x".repeat(400));
    session.workspaces[0].buffers[0].name = long.clone();
    session.workspaces[0].name = Some(long);
    let back = SavedSession::from_text(&session.to_text()).unwrap();
    for name in [
        back.workspaces[0].buffers[0].name.clone(),
        back.workspaces[0].name.clone().unwrap(),
    ] {
        assert!(!name.chars().any(char::is_control), "{name:?}");
        assert_eq!(name.chars().count(), 300);
        assert!(name.starts_with("a b [31m"), "{name:?}");
    }
}

// spec: core/session#R56
#[test]
fn restored_names_lose_format_characters() {
    let ed = editor();
    let mut session = ed.session();
    session.workspaces[0].buffers[0].name = "invoice\u{202E}fdp.exe\u{200B}".to_owned();
    let back = SavedSession::from_text(&session.to_text()).unwrap();
    assert_eq!(back.workspaces[0].buffers[0].name, "invoicefdp.exe");
}

// spec: core/windows#R85
#[test]
fn make_frame_stops_at_thirty_two_frames() {
    let mut ed = editor();
    while ed.frames().len() < 32 {
        ed.make_frame().unwrap();
    }
    let refused = ed.make_frame().unwrap_err();
    assert_eq!(refused.message, "At most 32 frames");
    assert_eq!(ed.frames().len(), 32);
}
