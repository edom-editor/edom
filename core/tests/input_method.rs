//! Input methods everywhere the owner types (docs/design/decisions/agda.md, AGDA-0009 to
//! AGDA-0012): `set-input-method` and `toggle-input-method` with a default the session
//! keeps; prompts that start with the method of the buffer they were opened from;
//! terminals and web pages, where the keys of a sequence are composed in edom and only what
//! they become is sent. The tables are given here; the installed ones are read in
//! `agda.rs`.

use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_core::{
    BufferId, Editor, EvilState, FakeTerminal, InputMethod, InputTable, KeyChord, KeySeq, MemNet,
    MemProcesses, SavedSession, Value, WebCommand, WebEvent, WebPhase, INPUT_METHOD_POPUP,
};

fn keys(ed: &mut Editor, seq: &str) {
    let seq: KeySeq = seq.parse().unwrap();
    for chord in seq.chords() {
        ed.handle_key(*chord);
    }
}

fn type_str(ed: &mut Editor, text: &str) {
    for c in text.chars() {
        ed.handle_key(KeyChord::char(c));
    }
}

fn chord(text: &str) -> KeyChord {
    text.parse().expect("a chord")
}

fn agda() -> InputTable {
    InputTable::from_pairs([
        ("\\to", vec!["→"]),
        ("\\top", vec!["⊤"]),
        ("\\bN", vec!["ℕ"]),
        ("\\r", vec!["→", "⇒", "⇛"]),
        ("\\==", vec!["≡"]),
        ("\\==n", vec!["≢"]),
    ])
}

fn tex() -> InputTable {
    InputTable::from_pairs([("\\to", vec!["→"]), ("\\alpha", vec!["α"])])
}

/// A method of the tests' own, as a package defines one (decision 0152): Agda's name and
/// title, its table given.
const AGDA: InputMethod = InputMethod::new("Agda");

/// `ed` with the tests' Agda method defined.
fn with_agda(mut ed: Editor) -> Editor {
    ed.define_input_method(edom_core::InputMethodDef::new(
        "Agda",
        "\u{220F}",
        "The tests'.",
    ));
    ed
}

fn editor() -> Editor {
    let mut ed = with_agda(Editor::new());
    ed.set_input_table_of(AGDA, agda());
    ed.set_input_table_of(InputMethod::TEX, tex());
    ed
}

fn input(ed: &Editor) -> String {
    let prompt = ed.minibuffer().expect("a prompt is open");
    ed.buffer(prompt.buffer()).unwrap().text()
}

#[test]
fn set_input_method_reads_a_method_and_makes_it_the_default_for_c_backslash() {
    let mut ed = editor();
    let buffer = ed.current_buffer();
    assert_eq!(ed.default_input_method(), None);
    // No default yet: C-\ asks, as set-input-method does.
    keys(&mut ed, "C-\\");
    let prompt = ed.minibuffer().expect("C-\\ asks for a method");
    assert!(prompt.prompt().starts_with("Select input method"));
    let offered: Vec<&str> = prompt
        .candidates()
        .iter()
        .map(|c| c.text.as_str())
        .collect();
    // In the order defined: the core's TeX, then the tests' (a package's would come first).
    assert_eq!(offered, ["TeX", "Agda"]);
    type_str(&mut ed, "TeX");
    keys(&mut ed, "RET");
    assert!(ed.minibuffer().is_none());
    assert_eq!(ed.input_method_of(buffer), Some(InputMethod::TEX));
    assert_eq!(ed.default_input_method(), Some(InputMethod::TEX));
    type_str(&mut ed, "\\alpha");
    assert_eq!(ed.text(), "α");
    // C-\ toggles the default, without asking.
    keys(&mut ed, "C-\\");
    assert_eq!(ed.input_method_of(buffer), None);
    assert_eq!(ed.message(), Some("TeX input method off"));
    type_str(&mut ed, "\\to");
    assert_eq!(ed.text(), "α\\to");
    keys(&mut ed, "C-\\");
    assert_eq!(ed.input_method_of(buffer), Some(InputMethod::TEX));
    // C-u C-\ asks, and what it chooses is the default from then on.
    keys(&mut ed, "C-u C-\\");
    assert!(ed.minibuffer().is_some());
    type_str(&mut ed, "agda");
    keys(&mut ed, "RET");
    assert_eq!(ed.input_method_of(buffer), Some(AGDA));
    assert_eq!(ed.default_input_method(), Some(AGDA));
    // C-x RET C-\ is set-input-method; RET takes the default, offered first.
    keys(&mut ed, "C-\\ C-x RET C-\\");
    let prompt = ed.minibuffer().unwrap();
    assert_eq!(prompt.prompt(), "Select input method (default Agda): ");
    assert_eq!(prompt.candidates()[0].text, "Agda");
    keys(&mut ed, "RET");
    assert_eq!(ed.input_method_of(buffer), Some(AGDA));
    assert_eq!(ed.message(), Some("Agda input method on (∏)"));
    // From Lisp, by name.
    ed.run_command_with_args("set-input-method", None, vec![Value::Str("TeX".into())]);
    assert_eq!(ed.input_method_of(buffer), Some(InputMethod::TEX));
    ed.run_command_with_args("set-input-method", None, vec![Value::Str("Latin".into())]);
    assert_eq!(ed.input_method_of(buffer), Some(InputMethod::TEX));
    assert!(ed
        .message()
        .unwrap()
        .contains("No input method named Latin"));
}

#[test]
fn the_default_is_an_option_for_init_files_and_the_session_keeps_it() {
    let mut ed = editor();
    ed.run_command_with_args(
        "set-default-input-method",
        None,
        vec![Value::Str("TeX".into())],
    );
    assert_eq!(ed.default_input_method(), Some(InputMethod::TEX));
    ed.run_command("set-default-input-method", None);
    assert_eq!(ed.message(), Some("Default input method: TeX (\\)"));
    let session = ed.session();
    assert_eq!(session.input_method.as_deref(), Some("TeX"));
    let text = session.to_text();
    assert!(text.contains("(input-method \"TeX\")"), "{text}");
    let back = SavedSession::from_text(&text).unwrap();
    assert_eq!(back, session);
    let mut later = editor();
    later.restore_session(&back);
    assert_eq!(later.default_input_method(), Some(InputMethod::TEX));
    // Restored, C-\ turns it on without asking.
    keys(&mut later, "C-\\");
    assert!(later.minibuffer().is_none());
    assert_eq!(
        later.input_method_of(later.current_buffer()),
        Some(InputMethod::TEX)
    );
    ed.run_command_with_args(
        "set-default-input-method",
        None,
        vec![Value::Str("none".into())],
    );
    assert_eq!(ed.default_input_method(), None);
    assert_eq!(ed.session().input_method, None);
    assert!(!ed.session().to_text().contains("input-method"));
}

#[test]
fn read_only_buffers_get_no_input_method() {
    let mut ed = editor();
    ed.set_default_input_method(Some(AGDA));
    let buffer = ed.current_buffer();
    ed.set_buffer_read_only(buffer, true).unwrap();
    keys(&mut ed, "C-\\");
    assert!(!ed.input_method_on(buffer));
    assert!(
        ed.message().unwrap().contains("read-only"),
        "{:?}",
        ed.message()
    );
}

#[test]
fn a_prompt_starts_with_the_method_of_its_buffer_and_c_backslash_is_the_prompts() {
    let mut ed = editor();
    let buffer = ed.current_buffer();
    ed.activate_input_method(buffer, AGDA).unwrap();
    keys(&mut ed, "M-x");
    let mini = ed.minibuffer().unwrap().buffer();
    assert_eq!(ed.input_method_of(mini), Some(AGDA));
    type_str(&mut ed, "a\\to");
    assert_eq!(input(&ed), "a\\to");
    // The popup is at the keys, in the prompt.
    let popup = ed.popup().expect("shown at the prompt");
    assert_eq!((popup.buffer, popup.anchor), (mini, 1));
    assert_eq!(popup.rows[0].text, "→");
    type_str(&mut ed, " ");
    assert_eq!(input(&ed), "a→ ");
    assert!(ed.popup_of(INPUT_METHOD_POPUP).is_none());
    // C-\ in the prompt turns the prompt's off, not the buffer's.
    keys(&mut ed, "C-\\");
    assert_eq!(ed.input_method_of(mini), None);
    assert!(ed.input_method_on(buffer));
    type_str(&mut ed, "\\to");
    assert_eq!(input(&ed), "a→ \\to");
    // Leaving the prompt with keys pending takes them and the popup away.
    keys(&mut ed, "C-\\");
    type_str(&mut ed, " \\r");
    assert!(ed.popup().is_some());
    keys(&mut ed, "C-g");
    assert!(ed.minibuffer().is_none());
    assert!(ed.popup_of(INPUT_METHOD_POPUP).is_none());
    assert!(ed.input_method_pending().is_none());
    assert_eq!(ed.input_method_of(buffer), Some(AGDA));
    assert_eq!(ed.input_method_of(mini), None);
    // A prompt from a buffer without one has none.
    ed.deactivate_input_method(buffer);
    keys(&mut ed, "M-x");
    assert_eq!(ed.input_method_of(mini), None);
    type_str(&mut ed, "\\to");
    assert_eq!(input(&ed), "\\to");
    keys(&mut ed, "C-g");
    // With evil, a prompt (in insert state) types through it too, and RET puts the
    // pending translation in before it accepts.
    let mut ed = editor();
    ed.set_evil(true);
    let buffer = ed.current_buffer();
    ed.activate_input_method(buffer, AGDA).unwrap();
    keys(&mut ed, "/");
    type_str(&mut ed, "\\bN");
    assert_eq!(input(&ed), "ℕ");
}

// ----- terminals ---------------------------------------------------------------------------

const WAIT: Duration = Duration::from_secs(10);

fn terminal_editor() -> (Editor, Receiver<()>, Arc<MemProcesses>, BufferId) {
    let mut ed = editor();
    ed.set_evil(true);
    let (wake, woken) = channel();
    ed.set_background_waker(Arc::new(move || {
        let _ = wake.send(());
    }));
    let processes = Arc::new(MemProcesses::new());
    processes.pty_program("fake-sh", |_| FakeTerminal::shell("$ "));
    ed.set_process_runner(processes.clone());
    ed.set_terminal_shell("fake-sh");
    ed.run_command("terminal", None);
    let term = ed.current_buffer();
    assert!(ed.is_terminal(term));
    let started = Instant::now();
    while !ed.buffer(term).unwrap().text().starts_with("$ ") {
        assert!(started.elapsed() < WAIT, "the shell's prompt");
        ed.poll_background();
        let _ = woken.recv_timeout(Duration::from_millis(20));
    }
    (ed, woken, processes, term)
}

/// Whether what the program received comes to be `bytes`.
fn input_is(processes: &MemProcesses, bytes: &[u8]) -> bool {
    let started = Instant::now();
    while processes.tty_input(0) != bytes {
        if started.elapsed() > WAIT {
            eprintln!(
                "received {:?}",
                String::from_utf8_lossy(&processes.tty_input(0))
            );
            return false;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    true
}

#[test]
fn a_terminal_gets_only_what_the_keys_become() {
    let (mut ed, _woken, processes, term) = terminal_editor();
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    ed.set_default_input_method(Some(AGDA));
    // C-\ stays with edom in the terminal's insert state.
    assert_eq!(
        ed.describe_key(&"C-\\".parse().unwrap()).unwrap().command,
        "toggle-input-method"
    );
    keys(&mut ed, "C-\\");
    assert_eq!(ed.input_method_of(term), Some(AGDA));
    type_str(&mut ed, "a\\to");
    // The keys are held: only `a` went, and the popup shows the keys at the cursor.
    assert!(input_is(&processes, b"a"));
    assert_eq!(ed.input_method_pending().unwrap().0, "\\to");
    let popup = ed.popup().expect("the popup in the terminal");
    assert_eq!(popup.buffer, term);
    assert_eq!(popup.preedit.as_deref(), Some("\\to"));
    assert_eq!(popup.rows[0].text, "→");
    // The buffer is the program's screen: the keys are not in it.
    assert!(!ed.buffer(term).unwrap().text().contains("\\to"));
    type_str(&mut ed, " ");
    assert!(input_is(&processes, "a→ ".as_bytes()));
    assert!(ed.popup_of(INPUT_METHOD_POPUP).is_none());
    // One that cannot go on is sent at once; a digit chooses.
    type_str(&mut ed, "\\bN\\r2");
    assert!(input_is(&processes, "a→ ℕ⇒".as_bytes()));
    // DEL takes back a pending key here; with nothing pending it is the program's.
    type_str(&mut ed, "\\==");
    keys(&mut ed, "DEL");
    assert_eq!(ed.input_method_pending().unwrap().0, "\\=");
    assert_eq!(ed.popup().unwrap().preedit.as_deref(), Some("\\="));
    type_str(&mut ed, "x");
    assert!(input_is(&processes, "a→ ℕ⇒\\=x".as_bytes()));
    keys(&mut ed, "DEL");
    assert!(input_is(&processes, "a→ ℕ⇒\\=x\x7f".as_bytes()));
    // ESC with a sequence pending puts its translation in and does nothing else.
    type_str(&mut ed, "\\r");
    keys(&mut ed, "C-f ESC");
    assert!(input_is(&processes, "a→ ℕ⇒\\=x\x7f⇒".as_bytes()));
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    // A key bound in the terminal's insert state ends the sequence first.
    type_str(&mut ed, "\\to");
    keys(&mut ed, "C-c C-n");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert!(input_is(&processes, "a→ ℕ⇒\\=x\x7f⇒→".as_bytes()));
    assert!(ed.input_method_pending().is_none());
    // With nothing pending ESC is ESC again: it leaves insert state (TERM-0021).
    keys(&mut ed, "i ESC");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    // Off, `\` is the program's.
    keys(&mut ed, "i C-\\");
    assert_eq!(ed.input_method_of(term), None);
    type_str(&mut ed, "\\");
    // After what `i` sent (the cursor moved to point).
    let started = Instant::now();
    while !processes.tty_input(0).ends_with(b"\x1b[D\\") {
        assert!(started.elapsed() < WAIT, "{:?}", processes.tty_input(0));
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(ed.input_method_pending().is_none());
}

// ----- web pages ---------------------------------------------------------------------------

const URL: &str = "https://example.test/start";

fn web_editor() -> (Editor, BufferId) {
    let mut ed = editor();
    ed.set_fetcher(Arc::new(MemNet::new()));
    ed.set_web_host(true);
    ed.set_evil(true);
    let buffer = ed.browse(URL).expect("the page opens");
    for (phase, loading) in [(WebPhase::Committed, true), (WebPhase::Finished, false)] {
        ed.web_event(
            buffer,
            WebEvent::State {
                phase,
                url: Some(URL.to_owned()),
                title: Some("Start".to_owned()),
                loading,
                history: vec![URL.to_owned()],
                index: 0,
            },
        );
    }
    ed.take_web_commands();
    (ed, buffer)
}

fn evals(ed: &mut Editor) -> Vec<String> {
    ed.take_web_commands()
        .into_iter()
        .filter_map(|command| match command {
            WebCommand::Eval { script, .. } => Some(script),
            _ => None,
        })
        .collect()
}

fn typed(text: &str) -> String {
    format!("window.__edom && __edom.type({text:?})")
}

#[test]
fn a_web_page_is_sent_what_the_keys_become_as_typed_text() {
    let (mut ed, page) = web_editor();
    keys(&mut ed, "i");
    assert_eq!(ed.web_keys_owner(), Some(page));
    // The host gives keys to the page until the method is on.
    assert_eq!(ed.web_key_goes_to_page(chord("\\")), Some(page));
    ed.set_default_input_method(Some(AGDA));
    keys(&mut ed, "C-\\");
    assert_eq!(ed.input_method_of(page), Some(AGDA));
    // Now a key that starts a sequence is the editor's; others are still the page's.
    assert_eq!(ed.web_key_goes_to_page(chord("\\")), None);
    assert_eq!(ed.web_key_goes_to_page(chord("a")), Some(page));
    type_str(&mut ed, "\\to");
    assert!(
        evals(&mut ed).is_empty(),
        "nothing is sent while keys are pending"
    );
    // While a sequence is pending every key comes to the editor.
    assert_eq!(ed.web_key_goes_to_page(chord("a")), None);
    assert_eq!(ed.web_key_goes_to_page(chord("RET")), None);
    // The page's view covers the window: the echo area shows the keys and translations.
    assert_eq!(ed.input_method_guidance().as_deref(), Some("∏ \\to  1.→"));
    type_str(&mut ed, " ");
    assert_eq!(evals(&mut ed), [typed("→"), typed(" ")]);
    assert_eq!(ed.input_method_guidance(), None);
    // Several, chosen with C-f; ESC puts the selected one in and keeps the keyboard.
    type_str(&mut ed, "\\r");
    keys(&mut ed, "C-f");
    assert!(ed.input_method_guidance().unwrap().contains("*2.⇒"));
    keys(&mut ed, "ESC");
    assert_eq!(evals(&mut ed), [typed("⇒")]);
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    // DEL takes back a key; keys that go nowhere are sent as typed.
    type_str(&mut ed, "\\==");
    keys(&mut ed, "DEL");
    type_str(&mut ed, "x");
    assert_eq!(evals(&mut ed), [typed("\\="), typed("x")]);
    // With nothing pending ESC takes the keyboard back as before.
    keys(&mut ed, "ESC");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert!(
        evals(&mut ed).is_empty(),
        "the page keeps its focus (WV-0062)"
    );
}

/// A prompt for a secret types its keys as they are: no input method, inherited or turned
/// on there, changes what is typed (M2, round-3 audit).
#[test]
fn a_prompt_for_a_secret_has_no_input_method() {
    let mut ed = editor();
    let buffer = ed.current_buffer();
    ed.activate_input_method(buffer, InputMethod::TEX).unwrap();
    ed.prompt(
        edom_core::Prompt::call("Password: ", |_, _| Ok(edom_core::AfterPrompt::Done)).secret(),
    )
    .unwrap();
    type_str(&mut ed, "\\alpha");
    assert_eq!(input(&ed), "\\alpha");
    let prompt = ed.minibuffer().unwrap().buffer();
    assert!(ed.activate_input_method(prompt, InputMethod::TEX).is_err());
    keys(&mut ed, "C-\\");
    type_str(&mut ed, "\\to");
    assert_eq!(input(&ed), "\\alpha\\to");
    // The buffer it was opened from keeps its own.
    keys(&mut ed, "C-g");
    assert_eq!(ed.input_method_of(buffer), Some(InputMethod::TEX));
}
