//! Command-C, Command-V, Command-X and Command-A as macOS programs have them
//! (`core/src/command_keys.rs`): in normal, visual, insert and Emacs states, the minibuffer,
//! terminals and read-only buffers. No test touches the system pasteboard: what would
//! reach it is read from `Editor::clipboard_write`, what comes from it is given with
//! `Editor::clipboard_arrived`.

use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_core::{
    ClipboardWrite, Editor, EvilState, FakeTerminal, KeyChord, KeySeq, MemProcesses, Op, TxnSource,
    Value, NOTHING_SELECTED,
};

fn editor(text: &str, evil: bool) -> Editor {
    let mut ed = Editor::new();
    if !text.is_empty() {
        let insert = Op::Insert {
            pos: 0,
            text: text.to_owned(),
        };
        ed.apply_ops(1, &[insert], TxnSource::Native, None).unwrap();
    }
    ed.set_point(1, 0).unwrap();
    ed.set_evil(evil);
    ed
}

fn key(ed: &mut Editor, keys: &str) {
    let keys: KeySeq = keys.parse().expect("key syntax");
    for chord in keys.chords() {
        ed.handle_key(*chord);
    }
}

fn type_str(ed: &mut Editor, text: &str) {
    for c in text.chars() {
        ed.handle_key(KeyChord::char(c));
    }
}

fn written(ed: &mut Editor) -> Option<String> {
    ed.clipboard_write().map(|ClipboardWrite { text, .. }| text)
}

fn command(ed: &Editor, keys: &str) -> String {
    ed.describe_key(&keys.parse().unwrap())
        .unwrap_or_else(|| panic!("{keys} is unbound"))
        .command
}

#[test]
fn the_keys_are_bound_everywhere_in_text_buffers() {
    for evil in [false, true] {
        let mut ed = editor("text\n", evil);
        assert_eq!(command(&ed, "s-c"), "copy-selection");
        assert_eq!(command(&ed, "s-v"), "paste-clipboard");
        assert_eq!(command(&ed, "s-x"), "cut-selection");
        assert_eq!(command(&ed, "s-a"), "select-whole-buffer");
        assert_eq!(command(&ed, "M-x"), "execute-extended-command");
        if evil {
            for state in ["v", "ESC V", "ESC C-v", "ESC i"] {
                key(&mut ed, state);
                for (keys, name) in [
                    ("s-c", "copy-selection"),
                    ("s-v", "paste-clipboard"),
                    ("s-x", "cut-selection"),
                ] {
                    assert_eq!(command(&ed, keys), name, "{keys} after {state}");
                }
            }
        }
    }
}

#[test]
fn copy_in_visual_states_copies_and_leaves_visual_state() {
    let mut ed = editor("alpha beta\ngamma delta\n", true);
    key(&mut ed, "v e s-c");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert_eq!(ed.kill_ring().last().map(String::as_str), Some("alpha"));
    assert_eq!(written(&mut ed), Some("alpha".to_owned()));
    assert_eq!(ed.text(), "alpha beta\ngamma delta\n", "nothing was cut");

    key(&mut ed, "V j s-c");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert_eq!(
        written(&mut ed),
        Some("alpha beta\ngamma delta\n".to_owned())
    );

    key(&mut ed, "g g C-v j l s-c");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert_eq!(written(&mut ed), Some("al\nga".to_owned()));
}

#[test]
fn copy_with_nothing_selected_copies_nothing_and_says_so() {
    for evil in [false, true] {
        let mut ed = editor("alpha\n", evil);
        let ring = ed.kill_ring().len();
        key(&mut ed, "s-c");
        assert_eq!(ed.message(), Some(NOTHING_SELECTED));
        assert_eq!(ed.kill_ring().len(), ring, "not the whole line");
        assert_eq!(written(&mut ed), None);
    }
}

#[test]
fn copy_follows_the_clipboard_rules() {
    // A pasted password copied again is written concealed.
    let mut ed = editor("", true);
    ed.clipboard_arrived_marked("s3cret".to_owned(), true);
    key(&mut ed, "s-v");
    assert_eq!(ed.text(), "s3cret");
    key(&mut ed, "0 v $ s-c");
    assert_eq!(
        ed.clipboard_write(),
        Some(ClipboardWrite {
            text: "s3cret".to_owned(),
            concealed: true
        })
    );
    // With yanks only, a cut stays in edom and a copy reaches the pasteboard.
    let mut ed = editor("one two\n", true);
    ed.run_command_with_args(
        "set-clipboard-yanks-only",
        None,
        vec![Value::Str("yes".to_owned())],
    );
    key(&mut ed, "v e s-x");
    assert_eq!(ed.text(), " two\n");
    assert_eq!(ed.kill_ring().last().map(String::as_str), Some("one"));
    assert_eq!(written(&mut ed), None);
    key(&mut ed, "v l s-c");
    assert_eq!(written(&mut ed), Some(" t".to_owned()));
}

#[test]
fn paste_in_normal_state_goes_before_point() {
    let mut ed = editor("abc\n", true);
    key(&mut ed, "l");
    ed.clipboard_arrived("XY".to_owned());
    key(&mut ed, "s-v");
    assert_eq!(ed.text(), "aXYbc\n");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    // Lines copied with V go above the line, as P puts them.
    let mut ed2 = editor("one\ntwo\n", true);
    key(&mut ed2, "V s-c j s-v");
    assert_eq!(ed2.text(), "one\none\ntwo\n");
    // Undo takes the paste back.
    key(&mut ed2, "u");
    assert_eq!(ed2.text(), "one\ntwo\n");
}

#[test]
fn paste_in_visual_states_replaces_the_selection() {
    let mut ed = editor("alpha beta\n", true);
    ed.clipboard_arrived("NEW".to_owned());
    key(&mut ed, "v e s-v");
    assert_eq!(ed.text(), "NEW beta\n");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));

    let mut ed = editor("one\ntwo\nthree\n", true);
    ed.clipboard_arrived("X".to_owned());
    key(&mut ed, "j V s-v");
    assert_eq!(ed.text(), "one\nX\nthree\n");

    let mut ed = editor("ab\ncd\n", true);
    ed.clipboard_arrived("Z".to_owned());
    key(&mut ed, "C-v j s-v");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    // Text that was not copied as a block goes in once, as p puts it.
    assert_eq!(ed.text(), "Zb\nd\n");
    // A block copied with s-c goes in as a block.
    let mut ed = editor("ab\ncd\n", true);
    key(&mut ed, "C-v j s-c l C-v j s-v");
    assert_eq!(ed.text(), "aa\ncc\n");
}

#[test]
fn paste_in_insert_state_and_without_evil_goes_at_the_cursor() {
    let mut ed = editor("ab\n", true);
    ed.clipboard_arrived("XY".to_owned());
    key(&mut ed, "a s-v");
    assert_eq!(ed.text(), "aXYb\n");
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    type_str(&mut ed, "!");
    assert_eq!(ed.text(), "aXY!b\n", "the cursor is after the paste");
    // Lines go at the cursor too, not above the line.
    ed.clipboard_arrived("L\n".to_owned());
    key(&mut ed, "s-v");
    assert_eq!(ed.text(), "aXY!L\nb\n");

    let mut ed = editor("ab\n", false);
    ed.clipboard_arrived("XY".to_owned());
    key(&mut ed, "C-f s-v");
    assert_eq!(ed.text(), "aXYb\n");
    // Nothing to paste.
    let mut ed = editor("ab\n", false);
    key(&mut ed, "s-v");
    assert_eq!(ed.message(), Some("Nothing to paste"));
}

#[test]
fn cut_with_a_selection_and_nothing_without() {
    let mut ed = editor("alpha beta\ngamma\n", true);
    key(&mut ed, "v e s-x");
    assert_eq!(ed.text(), " beta\ngamma\n");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert_eq!(written(&mut ed), Some("alpha".to_owned()));
    key(&mut ed, "j V s-x");
    assert_eq!(ed.text(), " beta\n");
    assert_eq!(written(&mut ed), Some("gamma\n".to_owned()));
    key(&mut ed, "u u");
    assert_eq!(ed.text(), "alpha beta\ngamma\n");
    key(&mut ed, "g g C-v j l s-x");
    assert_eq!(ed.text(), "pha beta\nmma\n");

    // Nothing selected: nothing is cut and it says so, as macOS programs do, in normal and
    // insert state and without evil; no prompt opens.
    for (evil, before) in [(true, ""), (true, "i"), (false, "")] {
        let mut ed = editor("text\n", evil);
        if !before.is_empty() {
            key(&mut ed, before);
        }
        key(&mut ed, "s-x");
        assert!(ed.minibuffer().is_none(), "evil {evil}, {before:?}");
        assert_eq!(
            ed.message(),
            Some(NOTHING_SELECTED),
            "evil {evil}, {before:?}"
        );
        assert_eq!(ed.buffer(1).unwrap().text(), "text\n");
        assert_eq!(written(&mut ed), None);
    }
}

/// The old Command-X, M-x when nothing is selected, is a command of its own that an init
/// file binds: it cuts a selection and runs M-x, with the prefix argument, without one.
#[test]
fn cut_or_m_x_is_a_command_an_init_file_binds() {
    let mut ed = editor("alpha beta\n", true);
    assert!(ed
        .command("cut-selection-or-execute-extended-command")
        .is_some());
    ed.bind_key_str(
        edom_core::GLOBAL_LAYER,
        "s-x",
        "cut-selection-or-execute-extended-command",
    )
    .unwrap();
    key(&mut ed, "v e s-x");
    assert_eq!(ed.text(), " beta\n");
    assert_eq!(written(&mut ed), Some("alpha".to_owned()));
    key(&mut ed, "s-x");
    let prompt = ed.minibuffer().map(|m| m.prompt().to_owned());
    assert_eq!(prompt.as_deref(), Some("M-x "));
    key(&mut ed, "C-g");
    let mut ed = editor("text\n", false);
    ed.bind_key_str(
        edom_core::GLOBAL_LAYER,
        "s-x",
        "cut-selection-or-execute-extended-command",
    )
    .unwrap();
    key(&mut ed, "C-u 3 s-x");
    let prompt = ed.minibuffer().map(|m| m.prompt().to_owned());
    assert_eq!(prompt.as_deref(), Some("3 M-x "));
}

#[test]
fn read_only_buffers_are_copied_not_cut_and_not_pasted_into() {
    let mut ed = editor("fixed text\n", true);
    let buffer = ed.current_buffer();
    ed.set_buffer_read_only(buffer, true).unwrap();
    ed.clipboard_arrived("X".to_owned());
    key(&mut ed, "s-v");
    assert_eq!(ed.message(), Some("Buffer is read-only"));
    assert_eq!(ed.text(), "fixed text\n");
    key(&mut ed, "v e s-x");
    assert_eq!(ed.text(), "fixed text\n");
    assert_eq!(ed.message(), Some("Buffer is read-only: copied"));
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert_eq!(written(&mut ed), Some("fixed".to_owned()));
    key(&mut ed, "v e s-v");
    assert_eq!(ed.message(), Some("Buffer is read-only"));
    assert_eq!(ed.text(), "fixed text\n");
}

#[test]
fn select_all_is_linewise_visual_over_the_buffer() {
    let mut ed = editor("one\ntwo\nthree\n", true);
    key(&mut ed, "j l s-a");
    assert_eq!(ed.evil_state(), Some(EvilState::Visual { linewise: true }));
    key(&mut ed, "s-c");
    assert_eq!(written(&mut ed), Some("one\ntwo\nthree\n".to_owned()));
    key(&mut ed, "s-a s-x");
    assert_eq!(ed.text(), "");
    // Without evil the whole buffer is the region, as C-x h makes it (decision 0141).
    let mut ed = editor("one\n", false);
    key(&mut ed, "s-a");
    let region = ed.selection().expect("the region");
    assert!(region.region);
    assert_eq!((region.start, region.end), (0, 4));
}

#[test]
fn the_minibuffer_copies_cuts_and_pastes_its_input() {
    let mut ed = editor("main\n", true);
    key(&mut ed, "SPC :");
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    let input = |ed: &Editor| {
        let minibuffer = ed.minibuffer().expect("a prompt is active");
        ed.buffer(minibuffer.buffer()).unwrap().text()
    };
    ed.clipboard_arrived("forward".to_owned());
    key(&mut ed, "s-v");
    assert_eq!(input(&ed), "forward");
    type_str(&mut ed, "-char");
    key(&mut ed, "ESC 0 v e s-c");
    assert_eq!(written(&mut ed), Some("forward".to_owned()));
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    key(&mut ed, "0 v e s-x");
    assert_eq!(input(&ed), "-char");
    assert_eq!(written(&mut ed), Some("forward".to_owned()));
    key(&mut ed, "s-c");
    assert_eq!(ed.message(), Some(NOTHING_SELECTED));
    assert!(ed.minibuffer().is_some());
}

// ----- terminals ---------------------------------------------------------------------------

fn terminal_editor() -> (Editor, Receiver<()>, Arc<MemProcesses>) {
    let mut ed = Editor::new();
    ed.set_evil(true);
    let (wake, woken) = channel();
    ed.set_background_waker(Arc::new(move || {
        let _ = wake.send(());
    }));
    let processes = Arc::new(MemProcesses::new());
    processes.pty_program("fake-sh", |_| FakeTerminal::shell("$ "));
    ed.set_process_runner(processes.clone());
    ed.set_terminal_shell("fake-sh");
    (ed, woken, processes)
}

const WAIT: Duration = Duration::from_secs(10);

fn until(ed: &mut Editor, woken: &Receiver<()>, done: impl Fn(&Editor) -> bool) -> bool {
    let started = Instant::now();
    loop {
        ed.poll_background();
        if done(ed) {
            return true;
        }
        if started.elapsed() > WAIT {
            return false;
        }
        let _ = woken.recv_timeout(Duration::from_millis(20));
    }
}

fn input_is(processes: &MemProcesses, bytes: &[u8]) -> bool {
    let started = Instant::now();
    while processes.tty_input(0) != bytes {
        if started.elapsed() > WAIT {
            eprintln!("received {:?}", processes.tty_input(0));
            return false;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    true
}

// spec: platform/terminals#R27
#[test]
fn terminals_copy_their_scrollback_and_paste_to_the_program() {
    let (mut ed, woken, processes) = terminal_editor();
    ed.run_command("terminal", None);
    let term = ed.current_buffer();
    assert!(ed.is_terminal(term), "{:?}", ed.message());
    assert!(until(&mut ed, &woken, |ed| ed
        .buffer(term)
        .unwrap()
        .text()
        .starts_with("$")));
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    assert_eq!(command(&ed, "s-v"), "terminal-paste");
    assert_eq!(command(&ed, "s-c"), "copy-selection");
    assert_eq!(command(&ed, "s-x"), "cut-selection");
    // Insert state has no selection.
    key(&mut ed, "s-c");
    assert_eq!(ed.message(), Some(NOTHING_SELECTED));

    // Normal state: the scrollback is text to select and copy, never cut.
    key(&mut ed, "C-c C-n");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert_eq!(command(&ed, "s-v"), "terminal-paste");
    key(&mut ed, "g g 0 v l s-c");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert_eq!(written(&mut ed), Some("$ ".to_owned()));
    let text = ed.buffer(term).unwrap().text();
    key(&mut ed, "g g 0 v s-x");
    assert_eq!(
        ed.message(),
        Some("Copied: a terminal's scrollback cannot be cut")
    );
    assert_eq!(ed.buffer(term).unwrap().text(), text);
    assert_eq!(written(&mut ed), Some("$".to_owned()));
    assert!(ed.minibuffer().is_none());

    // Pasting goes to the program and gives it the keyboard.
    ed.clipboard_arrived("echo hi".to_owned());
    key(&mut ed, "s-v");
    assert!(input_is(&processes, b"echo hi"));
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    // Several lines into a program that did not ask for bracketed pastes: asked first.
    ed.clipboard_arrived("echo one\necho two\n".to_owned());
    key(&mut ed, "s-v");
    let asked = ed
        .minibuffer()
        .map(|m| m.prompt().to_owned())
        .unwrap_or_default();
    assert!(asked.contains("Paste 2 lines"), "{asked}");
    key(&mut ed, "C-g");
}
