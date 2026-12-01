//! Evil state belongs to the buffer (docs/design/decisions/evil.md, EV-0011): each buffer has its
//! own state and visual anchor, what is in flight does not travel, and what is the editor's
//! (the last find, the last change, the kill ring) does.

use edom_example_config as example_config;

use edom_core::evil::{EVIL_INSERT_LAYER, EVIL_NORMAL_LAYER, EVIL_VISUAL_LAYER};
use edom_core::{
    BufferId, Direction, Editor, EvilState, KeyChord, KeyOutcome, KeySeq, MemNet, Op, TxnSource,
    WebEvent, WebPhase,
};

const VISUAL: EvilState = EvilState::Visual { linewise: false };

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

fn fill(ed: &mut Editor, buffer: BufferId, text: &str) {
    let insert = Op::Insert {
        pos: 0,
        text: text.to_owned(),
    };
    ed.apply_ops(buffer, &[insert], TxnSource::Native, None)
        .unwrap();
    ed.set_point(buffer, 0).unwrap();
}

fn text(ed: &Editor, buffer: BufferId) -> String {
    ed.buffer(buffer).unwrap().text()
}

/// An editor with evil on and two buffers of one workspace holding `a` and `b`, the first
/// one current, both in normal state with point at 0.
fn two(a: &str, b: &str) -> (Editor, BufferId, BufferId) {
    let mut ed = example_config::editor();
    let first = ed.current_buffer();
    let second = ed.create_buffer("second");
    fill(&mut ed, first, a);
    fill(&mut ed, second, b);
    ed.set_evil(true);
    (ed, first, second)
}

fn go(ed: &mut Editor, buffer: BufferId) {
    ed.switch_to_buffer(buffer).unwrap();
}

/// The state layer that is on in the current buffer.
fn state_layer(ed: &Editor) -> &'static str {
    let on: Vec<&'static str> = [EVIL_NORMAL_LAYER, EVIL_INSERT_LAYER, EVIL_VISUAL_LAYER]
        .into_iter()
        .filter(|layer| ed.layer_is_active(layer, ed.current_buffer()))
        .collect();
    assert_eq!(on.len(), 1, "{on:?}");
    on[0]
}

// spec: input/evil#R3, input/evil#R8
#[test]
fn each_buffer_has_its_own_state_and_a_new_one_starts_in_normal_state() {
    let (mut ed, a, b) = two("alpha", "beta");
    keys(&mut ed, "i");
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));

    // The other buffer has not been seen: normal state, and the keys are normal state's.
    go(&mut ed, b);
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert_eq!(ed.evil_state_of(a), Some(EvilState::Insert));
    assert_eq!(ed.evil_state_of(b), Some(EvilState::Normal));
    assert_eq!(state_layer(&ed), EVIL_NORMAL_LAYER);
    assert_eq!(keys(&mut ed, "x"), ran("evil-delete-char"));
    assert_eq!(text(&ed, b), "eta");

    // Back in the first one insert state is still on.
    go(&mut ed, a);
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    assert_eq!(ed.evil_state_of(b), Some(EvilState::Normal));
    assert_eq!(state_layer(&ed), EVIL_INSERT_LAYER);
    type_str(&mut ed, "x");
    assert_eq!(text(&ed, a), "xalpha");

    // The same with the keys that change buffer, from either state.
    assert_eq!(keys(&mut ed, "s-j"), ran("next-buffer"));
    assert_eq!(ed.current_buffer(), b);
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert_eq!(keys(&mut ed, "s-k"), ran("previous-buffer"));
    assert_eq!(ed.current_buffer(), a);
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));

    // A buffer made later starts in normal state as well.
    let c = ed.create_buffer("third");
    assert_eq!(ed.evil_state_of(c), Some(EvilState::Normal));
    go(&mut ed, c);
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert_eq!(state_layer(&ed), EVIL_NORMAL_LAYER);

    // With evil off no buffer has a state.
    ed.set_evil(false);
    assert_eq!(ed.evil_state_of(a), None);
}

// spec: input/evil#R3, input/evil#R8
#[test]
fn a_visual_selection_is_still_there_on_return() {
    let (mut ed, a, b) = two("one two three", "other");
    keys(&mut ed, "w v e");
    let selection = ed.selection().expect("a selection");
    assert_eq!((selection.anchor, selection.head), (4, 6));

    go(&mut ed, b);
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert_eq!(ed.selection(), None);
    assert_eq!(ed.evil_state_of(a), Some(VISUAL));
    // Whoever draws the first buffer can still ask for its selection.
    assert_eq!(ed.selection_in(a, 6), Some(selection));
    keys(&mut ed, "x");
    assert_eq!(text(&ed, b), "ther");

    go(&mut ed, a);
    assert_eq!(ed.evil_state(), Some(VISUAL));
    assert_eq!(state_layer(&ed), EVIL_VISUAL_LAYER);
    assert_eq!(ed.selection(), Some(selection));
    // And it is what an operator acts on.
    assert_eq!(keys(&mut ed, "d"), ran("evil-delete"));
    assert_eq!(text(&ed, a), "one  three");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));

    // Linewise too, across a key that changes buffer.
    keys(&mut ed, "V");
    keys(&mut ed, "s-j");
    assert_eq!(ed.current_buffer(), b);
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    keys(&mut ed, "s-k");
    assert_eq!(ed.evil_state(), Some(EvilState::Visual { linewise: true }));
}

// spec: input/evil#R3, input/evil#R8
#[test]
fn two_windows_on_one_buffer_share_the_state_and_the_head_is_the_selected_windows_point() {
    let (mut ed, a, _) = two("one two three\nfour", "other");
    let w1 = ed.selected_window();
    let w2 = ed.split_window(w1, Direction::Right, None).unwrap();
    ed.select_window(w2).unwrap();
    assert_eq!(ed.window_buffer(w2), Some(a));
    keys(&mut ed, "w w v");
    assert_eq!(ed.point(), 8);
    let here = ed.selection().expect("a selection");
    assert_eq!((here.anchor, here.head, here.start, here.end), (8, 8, 8, 9));

    // The other window shows the same buffer: still visual state, the same anchor, and
    // the other end is that window's point.
    ed.select_window(w1).unwrap();
    assert_eq!(ed.evil_state(), Some(VISUAL));
    assert_eq!(ed.point(), 0);
    let there = ed.selection().expect("a selection");
    assert_eq!(
        (there.anchor, there.head, there.start, there.end),
        (8, 0, 0, 9)
    );
    // Each window's view of the selection, as a front end asks for it.
    assert_eq!(
        ed.selection_in(a, ed.window_point(w1).unwrap()),
        Some(there)
    );
    assert_eq!(ed.selection_in(a, ed.window_point(w2).unwrap()), Some(here));
    // The window keys too.
    assert_eq!(keys(&mut ed, "M-l"), ran("evil-window-right"));
    assert_eq!(ed.selection(), Some(here));
    assert_eq!(keys(&mut ed, "M-h"), ran("evil-window-left"));
    assert_eq!(keys(&mut ed, "d"), ran("evil-delete"));
    // Characterwise: from the first window's point through the character under the anchor.
    assert_eq!(text(&ed, a), "hree\nfour");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));

    // Insert state is shared the same way.
    keys(&mut ed, "i");
    ed.select_window(w2).unwrap();
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    assert_eq!(state_layer(&ed), EVIL_INSERT_LAYER);
}

#[test]
fn windows_on_different_buffers_each_show_their_buffers_state() {
    let (mut ed, a, b) = two("alpha", "beta gamma");
    let w1 = ed.selected_window();
    let w2 = ed.split_window(w1, Direction::Right, None).unwrap();
    ed.set_window_buffer(w2, b).unwrap();
    keys(&mut ed, "i");
    // Selecting the other window makes its buffer current, in its own state.
    ed.select_window(w2).unwrap();
    assert_eq!(ed.current_buffer(), b);
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert_eq!(state_layer(&ed), EVIL_NORMAL_LAYER);
    keys(&mut ed, "v e");
    let selection = ed.selection().expect("a selection");
    assert_eq!(keys(&mut ed, "M-h"), ran("evil-window-left"));
    assert_eq!(ed.current_buffer(), a);
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    assert_eq!(ed.evil_state_of(b), Some(VISUAL));
    assert_eq!(
        ed.selection_in(b, ed.window_point(w2).unwrap()),
        Some(selection)
    );
    // Insert state has no window keys: go back through the API.
    ed.select_window(w2).unwrap();
    assert_eq!(ed.selection(), Some(selection));

    // A window that is given another buffer is in that buffer's state.
    ed.set_window_buffer(w2, a).unwrap();
    assert_eq!(ed.current_buffer(), a);
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    assert_eq!(ed.evil_state_of(b), Some(VISUAL));
}

// spec: input/evil#R3, input/evil#R8
#[test]
fn what_is_in_flight_is_cancelled_when_the_current_buffer_changes() {
    // A pending operator.
    let (mut ed, a, b) = two("one two", "three four");
    keys(&mut ed, "d");
    assert_eq!(ed.evil_pending_operator(), Some("evil-delete"));
    go(&mut ed, b);
    assert_eq!(ed.evil_pending_operator(), None);
    assert!(ed.keys_in_progress().is_empty());
    assert_eq!(keys(&mut ed, "w"), ran("evil-forward-word-begin"));
    assert_eq!(
        (text(&ed, a), text(&ed, b)),
        ("one two".into(), "three four".into())
    );
    assert_eq!(state_layer(&ed), EVIL_NORMAL_LAYER);

    // A typed count.
    keys(&mut ed, "0 3");
    assert_eq!(ed.prefix_arg(), Some(3));
    go(&mut ed, a);
    assert_eq!(ed.prefix_arg(), None);
    assert!(ed.keys_in_progress().is_empty());
    keys(&mut ed, "x");
    assert_eq!(text(&ed, a), "ne two");

    // A pending character read: the next key is a command again, not the character.
    keys(&mut ed, "f");
    go(&mut ed, b);
    assert_eq!(keys(&mut ed, "x"), ran("evil-delete-char"));
    assert_eq!(text(&ed, b), "hree four");

    // The same when a key changes the buffer in the middle.
    keys(&mut ed, "d");
    assert_eq!(keys(&mut ed, "s-j"), ran("next-buffer"));
    assert_eq!(ed.current_buffer(), a);
    assert_eq!(ed.evil_pending_operator(), None);
    keys(&mut ed, "w");
    assert_eq!(text(&ed, a), "ne two");

    // Another window on the same buffer: the buffer stays current, the operator still
    // does not go along to the other window's point.
    let w1 = ed.selected_window();
    let w2 = ed.split_window(w1, Direction::Right, None).unwrap();
    keys(&mut ed, "2 d");
    ed.select_window(w2).unwrap();
    assert_eq!(ed.current_buffer(), a);
    assert_eq!(ed.evil_pending_operator(), None);
    assert_eq!(ed.prefix_arg(), None);
    keys(&mut ed, "w");
    assert_eq!(text(&ed, a), "ne two");
}

// spec: input/evil#R80, input/evil#R81
#[test]
fn the_last_find_the_last_change_and_the_kill_ring_are_the_editors() {
    // `.` repeats in whichever buffer is current, also after coming back.
    let (mut ed, a, b) = two("abcdef", "uvwxyz");
    keys(&mut ed, "x");
    go(&mut ed, b);
    assert_eq!(keys(&mut ed, "."), ran("evil-repeat"));
    assert_eq!(text(&ed, b), "vwxyz");
    go(&mut ed, a);
    keys(&mut ed, ".");
    assert_eq!(text(&ed, a), "cdef");
    // With a count, through the keys that change buffer.
    keys(&mut ed, "s-j 2 .");
    assert_eq!(text(&ed, b), "xyz");
    keys(&mut ed, "s-k .");
    assert_eq!(text(&ed, a), "ef");

    // `;` repeats a find made in another buffer.
    let (mut ed, _, b) = two("a-b-c", "x.y-z");
    keys(&mut ed, "f -");
    assert_eq!(ed.point(), 1);
    go(&mut ed, b);
    assert_eq!(keys(&mut ed, ";"), ran("evil-repeat-find-char"));
    assert_eq!(ed.point(), 3);

    // What is yanked in one buffer is pasted in another, linewise as it was yanked.
    let (mut ed, _, b) = two("line\nmore", "here");
    keys(&mut ed, "y y");
    go(&mut ed, b);
    keys(&mut ed, "p");
    assert_eq!(text(&ed, b), "here\nline");
}

// spec: input/evil#R80, input/evil#R81
#[test]
fn an_insert_that_was_left_is_not_what_dot_repeats() {
    for by_key in [false, true] {
        let (mut ed, a, b) = two("abcdef", "uvwxyz");
        keys(&mut ed, "x");
        assert_eq!(text(&ed, a), "bcdef");
        keys(&mut ed, "i z");
        if by_key {
            keys(&mut ed, "s-j");
        } else {
            go(&mut ed, b);
        }
        assert_eq!(ed.current_buffer(), b);
        assert!(ed.keys_in_progress().is_empty());
        // The unfinished insert is not a change yet: `.` is still the `x`.
        keys(&mut ed, ".");
        assert_eq!(text(&ed, b), "vwxyz", "by key: {by_key}");

        // Finishing the insert after coming back does not make half of it the change.
        if by_key {
            keys(&mut ed, "s-k");
        } else {
            go(&mut ed, a);
        }
        assert_eq!(ed.evil_state(), Some(EvilState::Insert));
        keys(&mut ed, "q ESC");
        assert_eq!(text(&ed, a), "zqbcdef");
        keys(&mut ed, ".");
        assert_eq!(text(&ed, a), "zqcdef", "by key: {by_key}");
    }
}

// spec: core/transactions#R20a, input/evil#R7
#[test]
fn undo_steps_do_not_span_a_visit_elsewhere() {
    for by_key in [false, true] {
        let (mut ed, a, b) = two("", "other");
        keys(&mut ed, "i");
        type_str(&mut ed, "abc");
        if by_key {
            keys(&mut ed, "s-j");
        } else {
            go(&mut ed, b);
        }
        assert_eq!(ed.current_buffer(), b);
        if by_key {
            keys(&mut ed, "s-k");
        } else {
            go(&mut ed, a);
        }
        assert_eq!(ed.evil_state(), Some(EvilState::Insert));
        type_str(&mut ed, "def");
        keys(&mut ed, "ESC");
        assert_eq!(text(&ed, a), "abcdef");

        // What was typed after the return is one step, what was typed before another.
        assert_eq!(keys(&mut ed, "u"), ran("evil-undo"));
        assert_eq!(text(&ed, a), "abc", "by key: {by_key}");
        keys(&mut ed, "u");
        assert_eq!(text(&ed, a), "", "by key: {by_key}");
        keys(&mut ed, "C-r");
        assert_eq!(text(&ed, a), "abc");
        keys(&mut ed, "C-r");
        assert_eq!(text(&ed, a), "abcdef");
    }

    // An edit made elsewhere in between is in the other buffer's history (UT-0003): undo
    // here passes it by, and undo there takes it back.
    let (mut ed, a, b) = two("", "other");
    keys(&mut ed, "i");
    type_str(&mut ed, "abc");
    go(&mut ed, b);
    keys(&mut ed, "x");
    go(&mut ed, a);
    type_str(&mut ed, "def");
    keys(&mut ed, "ESC");
    for expected in [("abc", "ther"), ("", "ther")] {
        keys(&mut ed, "u");
        assert_eq!((text(&ed, a).as_str(), text(&ed, b).as_str()), expected);
    }
    go(&mut ed, b);
    keys(&mut ed, "u");
    assert_eq!(
        (text(&ed, a).as_str(), text(&ed, b).as_str()),
        ("", "other")
    );

    // Leaving in insert state and typing in a second buffer in insert state: two steps.
    let (mut ed, a, b) = two("", "");
    keys(&mut ed, "i");
    type_str(&mut ed, "one");
    go(&mut ed, b);
    keys(&mut ed, "i");
    type_str(&mut ed, "two");
    go(&mut ed, a);
    go(&mut ed, b);
    type_str(&mut ed, "!");
    keys(&mut ed, "ESC");
    assert_eq!(text(&ed, b), "two!");
    keys(&mut ed, "u");
    assert_eq!(
        (text(&ed, a).as_str(), text(&ed, b).as_str()),
        ("one", "two")
    );
    keys(&mut ed, "u");
    assert_eq!((text(&ed, a).as_str(), text(&ed, b).as_str()), ("one", ""));
    keys(&mut ed, "u");
    assert_eq!(
        (text(&ed, a).as_str(), text(&ed, b).as_str()),
        ("one", ""),
        "the other buffer's step is not in this buffer's history"
    );
    go(&mut ed, a);
    assert_eq!(ed.evil_state(), Some(EvilState::Insert), "as it was left");
    keys(&mut ed, "ESC u");
    assert_eq!((text(&ed, a).as_str(), text(&ed, b).as_str()), ("", ""));
}

// spec: input/evil#R3, input/evil#R8
#[test]
fn a_prompt_has_its_own_state_and_the_buffer_below_keeps_its_own() {
    // Opened from insert state.
    let (mut ed, a, b) = two("", "other");
    keys(&mut ed, "i");
    type_str(&mut ed, "ab");
    keys(&mut ed, "M-x");
    let prompt = ed.minibuffer().expect("a prompt").buffer();
    assert_eq!(ed.current_buffer(), prompt);
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    assert_eq!(ed.evil_state_of(a), Some(EvilState::Insert));
    // The prompt goes to normal state; the buffer below does not.
    keys(&mut ed, "ESC");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert_eq!(ed.evil_state_of(prompt), Some(EvilState::Normal));
    assert_eq!(ed.evil_state_of(a), Some(EvilState::Insert));
    keys(&mut ed, "ESC");
    assert!(ed.minibuffer().is_none());
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    assert_eq!(state_layer(&ed), EVIL_INSERT_LAYER);
    // The prompt was left in normal state, and the next one still starts in insert state.
    keys(&mut ed, "M-x");
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    keys(&mut ed, "C-g");
    // A prompt is not a visit elsewhere: the insert goes on as one undo step.
    type_str(&mut ed, "c");
    keys(&mut ed, "ESC u");
    assert_eq!(text(&ed, a), "");

    // A prompt that ends in another buffer: that buffer is in its own state, and the one
    // left in insert state is still in it.
    keys(&mut ed, "i");
    type_str(&mut ed, "ab");
    keys(&mut ed, "C-x b");
    assert!(ed.minibuffer().is_some());
    type_str(&mut ed, "second");
    keys(&mut ed, "RET");
    assert_eq!(ed.current_buffer(), b);
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert_eq!(ed.evil_state_of(a), Some(EvilState::Insert));
    assert_eq!(state_layer(&ed), EVIL_NORMAL_LAYER);
    go(&mut ed, a);
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    type_str(&mut ed, "c");
    keys(&mut ed, "ESC u");
    assert_eq!(
        text(&ed, a),
        "ab",
        "the visit to the other buffer ended the step"
    );

    // Opened from visual state: the buffer below stays in visual state with its selection.
    let (mut ed, a, _) = two("one two", "other");
    keys(&mut ed, "v e");
    let selection = ed.selection().expect("a selection");
    keys(&mut ed, "SPC :");
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    assert_eq!(ed.selection(), None, "none in the minibuffer");
    assert_eq!(ed.evil_state_of(a), Some(VISUAL));
    assert_eq!(ed.selection_in(a, selection.head), Some(selection));
    keys(&mut ed, "C-g");
    assert_eq!(ed.evil_state(), Some(VISUAL));
    assert_eq!(ed.selection(), Some(selection));
    assert_eq!(state_layer(&ed), EVIL_VISUAL_LAYER);
    // A count or an operator typed before the prompt is gone after it.
    keys(&mut ed, "ESC d");
    let action = edom_core::PromptAction::Command("evil-forward-char".to_owned());
    ed.prompt(edom_core::Prompt::new("Name: ", action)).unwrap();
    keys(&mut ed, "C-g");
    assert_eq!(ed.evil_pending_operator(), None);
    assert_eq!(state_layer(&ed), EVIL_NORMAL_LAYER);
}

// spec: input/evil#R3, input/evil#R8
#[test]
fn removing_the_current_buffer_arrives_in_the_next_ones_own_state() {
    let (mut ed, a, b) = two("alpha", "beta");
    go(&mut ed, b);
    keys(&mut ed, "v");
    go(&mut ed, a);
    keys(&mut ed, "i");
    ed.remove_buffer(a).unwrap();
    assert_eq!(ed.current_buffer(), b);
    assert_eq!(ed.evil_state(), Some(VISUAL));
    assert_eq!(state_layer(&ed), EVIL_VISUAL_LAYER);
    // Killing it by key from visual state arrives in a buffer in normal state.
    keys(&mut ed, "SPC b d");
    assert_ne!(ed.current_buffer(), b);
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert_eq!(state_layer(&ed), EVIL_NORMAL_LAYER);
    assert_eq!(ed.selection(), None);
}

// ----- web pages -------------------------------------------------------------------------------

const URL: &str = "https://example.test/start";

fn page_state(ed: &mut Editor, buffer: BufferId, phase: WebPhase, loading: bool) {
    ed.web_event(
        buffer,
        WebEvent::State {
            phase,
            url: Some(URL.to_owned()),
            title: None,
            loading,
            history: vec![URL.to_owned()],
            index: 0,
        },
    );
}

/// "The page has the keyboard" is insert state in the page's buffer, so it is the page's
/// own: it stays behind when another buffer is current and is there on return.
#[test]
fn a_page_left_with_the_keyboard_has_it_again_on_return() {
    let mut ed = example_config::editor();
    ed.set_fetcher(std::sync::Arc::new(MemNet::new()));
    ed.set_web_host(true);
    ed.set_evil(true);
    let scratch = ed.current_buffer();
    let page = ed.browse(URL).expect("the page opens");
    page_state(&mut ed, page, WebPhase::Started, true);
    page_state(&mut ed, page, WebPhase::Committed, true);
    page_state(&mut ed, page, WebPhase::Finished, false);
    keys(&mut ed, "i");
    assert_eq!(ed.web_keys_owner(), Some(page));

    go(&mut ed, scratch);
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert_eq!(ed.web_keys_owner(), None);
    assert_eq!(ed.evil_state_of(page), Some(EvilState::Insert));
    go(&mut ed, page);
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    assert_eq!(ed.web_keys_owner(), Some(page));

    // A new document takes the keyboard back from the page, also while the page is not
    // the current buffer.
    go(&mut ed, scratch);
    page_state(&mut ed, page, WebPhase::Committed, true);
    assert_eq!(ed.evil_state_of(page), Some(EvilState::Normal));
    go(&mut ed, page);
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert_eq!(ed.web_keys_owner(), None);

    // And while a prompt is open over it.
    keys(&mut ed, "i");
    keys(&mut ed, "M-x");
    assert_eq!(ed.evil_state_of(page), Some(EvilState::Insert));
    page_state(&mut ed, page, WebPhase::Committed, true);
    keys(&mut ed, "C-g");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert_eq!(ed.web_keys_owner(), None);
}
