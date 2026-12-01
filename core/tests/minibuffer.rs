//! The minibuffer driven through `Editor::handle_key`: prompts, completion, accepting and
//! aborting, and the commands that use it.

use std::sync::{Arc, Mutex};

use edom_core::evil::{EVIL_INSERT_LAYER, EVIL_LEADER_LAYER};
use edom_core::{
    here, AfterPrompt, Candidate, CommandSpec, CompletionSource, Editor, Effect, EvilState,
    Handler, Invocation, KeyChord, KeyOutcome, KeySeq, MemFs, NodeKind, Prompt, PromptAction,
    SourceLoc, Tree, TxnKind, Value, WireError, DEFAULT_LAYER, GLOBAL_LAYER, MINIBUFFER_ACTIVE,
    MINIBUFFER_EMACS_LAYER, MINIBUFFER_LAYER, MINIBUFFER_NAME, MINIBUFFER_NORMAL_LAYER,
    NO_MINIBUFFER,
};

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

fn seq(text: &str) -> KeySeq {
    text.parse().unwrap()
}

fn ran(command: &str) -> KeyOutcome {
    KeyOutcome::Ran {
        command: command.to_owned(),
    }
}

fn remote(ed: &mut Editor, name: &str) {
    ed.define_command_with(
        CommandSpec {
            name: name.into(),
            effect: Effect::Reversible,
            doc: "Upcase the word at point.".into(),
            source: SourceLoc {
                file: "lisp/examples/commands.rkt".into(),
                line: 12,
            },
        },
        Handler::Remote,
    );
}

/// An editor with evil on, in normal state, whose buffer holds `text`.
fn evil(text: &str) -> Editor {
    let mut ed = Editor::new();
    type_str(&mut ed, text);
    ed.set_evil(true);
    ed
}

/// The minibuffer's input.
fn input(ed: &Editor) -> String {
    let minibuffer = ed.minibuffer().expect("a prompt is active");
    ed.buffer(minibuffer.buffer()).unwrap().text()
}

/// The texts of the matching candidates, best first.
fn matches(ed: &Editor) -> Vec<String> {
    let minibuffer = ed.minibuffer().expect("a prompt is active");
    (0..minibuffer.matches().len())
        .map(|i| minibuffer.matched(i).unwrap().text.clone())
        .collect()
}

fn selected(ed: &Editor) -> Option<String> {
    ed.minibuffer()
        .expect("a prompt is active")
        .selected_candidate()
        .map(|c| c.text.clone())
}

/// A prompt over `candidates` that records what it is answered with.
fn recording_prompt(candidates: &[&str], require_match: bool) -> (Prompt, Arc<Mutex<Vec<String>>>) {
    let answers = Arc::new(Mutex::new(Vec::new()));
    let sink = answers.clone();
    let prompt = Prompt::call("Pick: ", move |_, answer| {
        sink.lock().unwrap().push(answer.to_owned());
        Ok(AfterPrompt::Done)
    })
    .candidates(candidates.iter().copied().map(Candidate::new).collect())
    .require_match(require_match);
    (prompt, answers)
}

// ----- the node and its layers -----------------------------------------------------------------

// spec: input/minibuffer#R2
#[test]
fn the_minibuffer_is_a_text_node_that_a_prompt_makes_current() {
    let mut ed = Editor::new();
    type_str(&mut ed, "main");
    assert_eq!(ed.minibuffer_buffer(), None, "created by the first prompt");
    assert!(ed.minibuffer().is_none());
    let nodes = ed.tree().len();

    assert_eq!(keys(&mut ed, "M-x"), ran("execute-extended-command"));
    let id = ed.minibuffer_buffer().expect("the node exists now");
    let minibuffer = ed.minibuffer().expect("a prompt is active");
    assert_eq!((minibuffer.buffer(), minibuffer.origin()), (id, 1));
    assert_eq!(minibuffer.prompt(), "M-x ");
    assert!(minibuffer.require_match());
    assert_eq!(ed.current_buffer(), id);
    assert_eq!(ed.main_buffer(), 1);

    // An ordinary buffer under the root (a document element and its text leaf), with its
    // own buffer layer like any buffer.
    let node = ed.tree().node(id).unwrap();
    assert_eq!(node.name(), MINIBUFFER_NAME);
    let document = ed.buffer_document(id).expect("its document element");
    assert_eq!(node.parent(), Some(document));
    assert_eq!(ed.tree().node(document).unwrap().parent(), Some(Tree::ROOT));
    assert!(matches!(node.kind(), NodeKind::Text(_)));
    assert_eq!(ed.tree().len(), nodes + 2);
    assert!(ed.has_layer(&edom_core::buffer_layer(id)));

    // Typing goes into it through the ordinary commands and the one log.
    let logged = ed.log().len();
    assert_eq!(keys(&mut ed, "u"), ran("self-insert-command"));
    assert_eq!(input(&ed), "u");
    assert_eq!(ed.text(), "u");
    assert_eq!(ed.log().len(), logged + 1);
    assert_eq!(ed.log()[logged].buffer, id);
    assert_eq!(ed.buffer(1).unwrap().text(), "main");

    // Aborting restores the buffer; the node stays and is reused.
    assert_eq!(keys(&mut ed, "C-g"), ran("minibuffer-keyboard-quit"));
    assert!(ed.minibuffer().is_none());
    assert_eq!((ed.current_buffer(), ed.main_buffer()), (1, 1));
    assert_eq!(ed.message(), Some("Quit"));
    keys(&mut ed, "M-x");
    assert_eq!(ed.minibuffer_buffer(), Some(id));
    assert_eq!(input(&ed), "", "the input starts empty again");
    assert_eq!(ed.tree().len(), nodes + 2);
}

// spec: input/minibuffer#R2
#[test]
fn the_minibuffer_layers_are_on_only_while_it_prompts() {
    let mut ed = Editor::new();
    let layers = ed.layers();
    let at = |name: &str| layers.iter().find(|l| l.name == name).unwrap().precedence;
    assert!(at(MINIBUFFER_LAYER) > at("buffer:1"));
    assert!(at(MINIBUFFER_LAYER) < at("universal-argument"));
    assert!(ed
        .layers()
        .iter()
        .all(|l| !l.everywhere || !l.name.starts_with("minibuffer")));

    keys(&mut ed, "M-x");
    let id = ed.minibuffer_buffer().unwrap();
    assert!(ed.layer_is_active(MINIBUFFER_LAYER, id));
    assert!(ed.layer_is_active(MINIBUFFER_EMACS_LAYER, id));
    assert!(!ed.layer_is_active(MINIBUFFER_NORMAL_LAYER, id));
    assert!(!ed.layer_is_active(MINIBUFFER_LAYER, 1));
    keys(&mut ed, "C-g");
    for layer in [
        MINIBUFFER_LAYER,
        MINIBUFFER_EMACS_LAYER,
        MINIBUFFER_NORMAL_LAYER,
    ] {
        assert!(!ed.layer_is_active(layer, id), "{layer}");
    }

    // With evil the layers sit above evil's, and the normal-state layer follows the state.
    ed.set_evil(true);
    let layers = ed.layers();
    let at = |name: &str| layers.iter().find(|l| l.name == name).unwrap().precedence;
    assert!(at(MINIBUFFER_LAYER) > at(EVIL_LEADER_LAYER));
    keys(&mut ed, "SPC :");
    assert!(ed.layer_is_active(MINIBUFFER_LAYER, id));
    assert!(!ed.layer_is_active(MINIBUFFER_EMACS_LAYER, id));
    assert!(!ed.layer_is_active(MINIBUFFER_NORMAL_LAYER, id));
    keys(&mut ed, "ESC");
    assert!(ed.layer_is_active(MINIBUFFER_NORMAL_LAYER, id));
    // An operator waiting for its motion takes j and k back.
    keys(&mut ed, "d");
    assert!(!ed.layer_is_active(MINIBUFFER_NORMAL_LAYER, id));
    keys(&mut ed, "ESC");
    assert!(ed.layer_is_active(MINIBUFFER_NORMAL_LAYER, id));
    keys(&mut ed, "i");
    assert!(!ed.layer_is_active(MINIBUFFER_NORMAL_LAYER, id));
    keys(&mut ed, "C-g");
    assert!(!ed.layer_is_active(MINIBUFFER_LAYER, id));
}

// ----- completion ------------------------------------------------------------------------------

// spec: input/minibuffer#R12, input/minibuffer#R13
#[test]
fn typing_filters_and_ranks_the_candidates() {
    let mut ed = Editor::new();
    let (prompt, _) = recording_prompt(
        &[
            "undo-switch-branch",
            "switch-to-buffer",
            "undo",
            "redo",
            "Buffer-Menu",
        ],
        true,
    );
    ed.prompt(prompt).unwrap();
    assert_eq!(matches(&ed).len(), 5, "everything matches the empty input");
    assert_eq!(selected(&ed).as_deref(), Some("undo-switch-branch"));

    type_str(&mut ed, "undo");
    assert_eq!(matches(&ed), ["undo", "undo-switch-branch"], "exact first");
    assert_eq!(selected(&ed).as_deref(), Some("undo"));

    // Deleting widens the list again; components match in any order, ignoring case.
    keys(&mut ed, "DEL DEL DEL DEL");
    assert_eq!(matches(&ed).len(), 5);
    type_str(&mut ed, "BUF sw");
    assert_eq!(matches(&ed), ["switch-to-buffer"]);
    keys(&mut ed, "C-a C-k");
    type_str(&mut ed, "buf");
    assert_eq!(
        matches(&ed),
        ["Buffer-Menu", "switch-to-buffer"],
        "prefix first"
    );
    keys(&mut ed, "C-a C-k");
    type_str(&mut ed, "stb");
    assert_eq!(
        matches(&ed),
        ["switch-to-buffer", "undo-switch-branch"],
        "an initialism, then a flex match"
    );
    type_str(&mut ed, "zz");
    assert!(matches(&ed).is_empty());
    assert_eq!(ed.minibuffer().unwrap().selected(), None);
}

// spec: input/minibuffer#R14, input/minibuffer#R15
#[test]
fn selection_moves_with_the_emacs_keys_and_wraps() {
    let mut ed = Editor::new();
    let (prompt, answers) = recording_prompt(&["one", "two", "three"], true);
    ed.prompt(prompt).unwrap();
    assert_eq!(selected(&ed).as_deref(), Some("one"));
    assert_eq!(keys(&mut ed, "C-n"), ran("minibuffer-next-candidate"));
    assert_eq!(selected(&ed).as_deref(), Some("two"));
    keys(&mut ed, "<down>");
    assert_eq!(selected(&ed).as_deref(), Some("three"));
    keys(&mut ed, "C-n");
    assert_eq!(selected(&ed).as_deref(), Some("one"), "wraps");
    assert_eq!(keys(&mut ed, "C-p"), ran("minibuffer-previous-candidate"));
    assert_eq!(selected(&ed).as_deref(), Some("three"));
    keys(&mut ed, "<up>");
    assert_eq!(selected(&ed).as_deref(), Some("two"));
    // A prefix argument moves that many places.
    keys(&mut ed, "C-u 2 C-n");
    assert_eq!(selected(&ed).as_deref(), Some("one"));
    assert_eq!(input(&ed), "", "the digit was the argument, not input");

    // Typing resets the selection to the best match.
    keys(&mut ed, "C-n");
    type_str(&mut ed, "t");
    assert_eq!(matches(&ed), ["two", "three"]);
    assert_eq!(selected(&ed).as_deref(), Some("two"));
    keys(&mut ed, "C-n");
    assert_eq!(keys(&mut ed, "RET"), ran("exit-minibuffer"));
    assert_eq!(*answers.lock().unwrap(), ["three"]);
    assert!(ed.minibuffer().is_none());
}

// spec: input/minibuffer#R23
#[test]
fn tab_completes_the_input_to_the_selected_candidate() {
    let mut ed = Editor::new();
    let (prompt, answers) = recording_prompt(&["alpha", "alphabet", "beta"], true);
    ed.prompt(prompt).unwrap();
    type_str(&mut ed, "al");
    keys(&mut ed, "C-n");
    assert_eq!(keys(&mut ed, "TAB"), ran("minibuffer-complete"));
    assert_eq!(input(&ed), "alphabet");
    assert_eq!(ed.point(), 8);
    assert_eq!(matches(&ed), ["alphabet"]);
    // The completion is an edit like any other: undo inside the prompt takes it back.
    keys(&mut ed, "C-/");
    assert_eq!(input(&ed), "al");
    keys(&mut ed, "TAB");
    assert_eq!(input(&ed), "alpha");
    assert_eq!(matches(&ed), ["alpha", "alphabet"]);
    keys(&mut ed, "RET");
    assert_eq!(*answers.lock().unwrap(), ["alpha"]);

    // Nothing to complete to.
    let (prompt, _) = recording_prompt(&["alpha"], true);
    ed.prompt(prompt).unwrap();
    type_str(&mut ed, "x");
    keys(&mut ed, "TAB");
    assert_eq!(input(&ed), "x");
    assert_eq!(ed.message(), Some("No match"));
}

// spec: input/minibuffer#R20
#[test]
fn a_required_match_rejects_input_that_matches_nothing() {
    let mut ed = Editor::new();
    let (prompt, answers) = recording_prompt(&["alpha", "beta"], true);
    ed.prompt(prompt).unwrap();
    type_str(&mut ed, "gamma");
    assert_eq!(keys(&mut ed, "RET"), ran("exit-minibuffer"));
    assert!(ed.minibuffer().is_some(), "the prompt stays open");
    assert_eq!(ed.message(), Some("No match"));
    assert_eq!(keys(&mut ed, "M-RET"), ran("exit-minibuffer-with-input"));
    assert!(ed.minibuffer().is_some());
    assert!(answers.lock().unwrap().is_empty());
    assert_eq!(input(&ed), "gamma", "the input is kept for correcting");

    // Without the requirement the same input is accepted as typed.
    keys(&mut ed, "C-g");
    let (prompt, answers) = recording_prompt(&["alpha", "beta"], false);
    ed.prompt(prompt).unwrap();
    type_str(&mut ed, "gamma");
    keys(&mut ed, "RET");
    assert_eq!(*answers.lock().unwrap(), ["gamma"]);

    // RET takes the selected candidate; M-RET, or selecting the input, takes the input.
    for (keys_to_accept, expected) in [("RET", "alpha"), ("M-RET", "al"), ("C-p RET", "al")] {
        let (prompt, answers) = recording_prompt(&["alpha", "beta"], false);
        ed.prompt(prompt).unwrap();
        type_str(&mut ed, "al");
        keys(&mut ed, keys_to_accept);
        assert_eq!(*answers.lock().unwrap(), [expected], "{keys_to_accept}");
    }
}

/// Names under a directory, as a file prompt completes them: the base is the input up to
/// its last `/`, and a candidate's text is a name in it.
struct Dirs;

impl CompletionSource for Dirs {
    fn base_len(&self, input: &str) -> usize {
        input.rfind('/').map_or(0, |i| i + 1)
    }

    fn candidates(&self, _: &Editor, base: &str) -> Vec<Candidate> {
        match base {
            "" => vec![Candidate::new("src/")],
            "src/" => vec![Candidate::new("main.rs"), Candidate::new("lib.rs")],
            _ => Vec::new(),
        }
    }
}

// spec: input/minibuffer#R20, input/minibuffer#R21
#[test]
fn m_ret_with_a_required_match_takes_a_candidates_full_form() {
    let mut ed = Editor::new();
    let answers = Arc::new(Mutex::new(Vec::new()));
    let sink = answers.clone();
    let prompt = || {
        let sink = sink.clone();
        Prompt::call("File: ", move |_, answer| {
            sink.lock().unwrap().push(answer.to_owned());
            Ok(AfterPrompt::Done)
        })
        .completion(Dirs)
        .require_match(true)
    };
    // A text alone is not what a candidate stands for once there is a base.
    ed.prompt(prompt()).unwrap();
    type_str(&mut ed, "src/nope");
    assert_eq!(keys(&mut ed, "M-RET"), ran("exit-minibuffer-with-input"));
    assert_eq!(ed.message(), Some("No match"));
    assert!(ed.minibuffer().is_some());
    keys(&mut ed, "C-g");

    ed.prompt(prompt()).unwrap();
    type_str(&mut ed, "src/lib.rs");
    // An accepted prompt's action runs as `exit-minibuffer`.
    assert_eq!(keys(&mut ed, "M-RET"), ran("exit-minibuffer"));
    assert!(ed.minibuffer().is_none(), "{:?}", ed.message());
    assert_eq!(*answers.lock().unwrap(), ["src/lib.rs"]);
}

/// A prompt that keeps its answers in the history `history`.
fn ask_with_history(ed: &mut Editor, history: &str) {
    ed.prompt(Prompt::call("Say: ", |_, _| Ok(AfterPrompt::Done)).history(history))
        .unwrap();
}

/// Answer the open prompt with `text`.
fn answer(ed: &mut Editor, text: &str) {
    type_str(ed, text);
    keys(ed, "RET");
    assert!(ed.minibuffer().is_none());
}

// spec: input/minibuffer#R30, input/minibuffer#R71, input/minibuffer#R43
#[test]
fn savehist_mode_keeps_the_histories_across_runs() {
    let fs = Arc::new(MemFs::new());
    fs.add_dir("/state");
    let file = std::path::PathBuf::from("/state/minibuffer-history");
    let mut ed = Editor::new();
    ed.set_file_system(fs.clone());
    ed.set_savehist_file(Some(file.clone())).unwrap();
    ask_with_history(&mut ed, "words");
    answer(&mut ed, "before");
    ed.savehist_flush();
    assert!(
        fs.file(&file).is_none(),
        "off by default: nothing is written"
    );

    ed.set_setting("savehist-mode", Value::Bool(true)).unwrap();
    assert!(ed.savehist_mode());
    ask_with_history(&mut ed, "words");
    answer(&mut ed, "after");
    // A secret prompt keeps no history, whichever it was given first, so none reaches the
    // file.
    ed.prompt(
        Prompt::call("Password: ", |_, _| Ok(AfterPrompt::Done))
            .secret()
            .history("words"),
    )
    .unwrap();
    answer(&mut ed, "hunter2");
    ed.savehist_flush();
    let text = String::from_utf8(fs.file(&file).expect("written")).unwrap();
    assert!(
        text.contains(r#"(history "words" "before" "after")"#),
        "{text}"
    );
    assert!(!text.contains("hunter2"), "{text}");

    // The next run: what the file holds comes before what this run answered.
    let mut again = Editor::new();
    again.set_file_system(fs.clone());
    again.set_savehist_file(Some(file.clone())).unwrap();
    ask_with_history(&mut again, "words");
    answer(&mut again, "first");
    again
        .set_setting("savehist-mode", Value::Bool(true))
        .unwrap();
    assert_eq!(again.prompt_history("words"), ["before", "after", "first"]);
    ask_with_history(&mut again, "words");
    keys(&mut again, "M-p M-p");
    assert_eq!(input(&again), "after");
    again.abort_prompt();
    again.savehist_flush();

    // A file that cannot be read is neither read nor written over.
    fs.add_file(&file, b"(not histories)");
    let mut broken = Editor::new();
    broken.set_file_system(fs.clone());
    assert!(
        broken.set_savehist_file(Some(file.clone())).is_ok(),
        "off: not read"
    );
    broken
        .set_setting("savehist-mode", Value::Bool(true))
        .unwrap();
    assert!(
        broken.savehist_mode(),
        "the histories are still kept for the run"
    );
    ask_with_history(&mut broken, "words");
    answer(&mut broken, "lost");
    broken.savehist_flush();
    assert_eq!(fs.file(&file).unwrap(), b"(not histories)".to_vec());
}

// spec: input/minibuffer#R31
#[test]
fn the_ends_of_a_history_say_so_and_change_nothing() {
    let mut ed = Editor::new();
    ed.prompt(Prompt::call("Say: ", |_, _| Ok(AfterPrompt::Done)))
        .unwrap();
    type_str(&mut ed, "typed");
    keys(&mut ed, "M-p");
    assert_eq!(ed.message(), Some("No history"));
    assert_eq!(input(&ed), "typed");
    ed.abort_prompt();

    ask_with_history(&mut ed, "words");
    answer(&mut ed, "old");
    ask_with_history(&mut ed, "words");
    type_str(&mut ed, "new");
    keys(&mut ed, "M-p");
    assert_eq!(input(&ed), "old");
    keys(&mut ed, "M-p");
    assert_eq!(ed.message(), Some("No older input in the history"));
    assert_eq!(input(&ed), "old");
    keys(&mut ed, "M-n");
    assert_eq!(input(&ed), "new", "past the newest, the input typed");
    keys(&mut ed, "M-n");
    assert_eq!(ed.message(), Some("No newer input, and no default"));
    assert_eq!(input(&ed), "new");
}

// spec: input/minibuffer#R21
// spec: input/minibuffer#R20
#[test]
fn m_ret_takes_the_input_whatever_is_selected() {
    let mut ed = Editor::new();
    let (prompt, answers) = recording_prompt(&["alpha", "alphabet"], true);
    ed.prompt(prompt).unwrap();
    type_str(&mut ed, "alpha");
    keys(&mut ed, "C-n");
    assert_eq!(selected(&ed).as_deref(), Some("alphabet"));
    keys(&mut ed, "M-RET");
    assert_eq!(*answers.lock().unwrap(), ["alpha"]);
}

// spec: input/minibuffer#R20
#[test]
fn a_prompt_without_candidates_reads_any_string() {
    let mut ed = Editor::new();
    let (prompt, answers) = recording_prompt(&[], false);
    ed.prompt(prompt.initial_input("draft")).unwrap();
    assert_eq!(input(&ed), "draft");
    assert_eq!(ed.point(), 5);
    assert!(matches(&ed).is_empty());
    assert_eq!(ed.minibuffer().unwrap().selected(), None);
    // The selection keys have nothing to move over.
    keys(&mut ed, "C-n C-p TAB");
    assert_eq!(input(&ed), "draft");
    // The initial input is not an undo step of the prompt.
    keys(&mut ed, "C-/");
    assert_eq!(input(&ed), "draft");
    type_str(&mut ed, " two");
    keys(&mut ed, "RET");
    assert_eq!(*answers.lock().unwrap(), ["draft two"]);

    // An empty answer is an answer.
    let (prompt, answers) = recording_prompt(&[], false);
    ed.prompt(prompt).unwrap();
    keys(&mut ed, "RET");
    assert_eq!(*answers.lock().unwrap(), [""]);

    // Requiring a match with nothing to match can only be aborted.
    let (prompt, answers) = recording_prompt(&[], true);
    ed.prompt(prompt).unwrap();
    keys(&mut ed, "RET");
    assert!(ed.minibuffer().is_some());
    assert_eq!(ed.message(), Some("No match"));
    keys(&mut ed, "ESC");
    assert!(ed.minibuffer().is_none());
    assert!(answers.lock().unwrap().is_empty());
}

// spec: input/minibuffer#R12, input/minibuffer#R13
#[test]
fn non_ascii_input_filters_and_is_returned_intact() {
    let mut ed = Editor::new();
    let names = ["Notizen-Übersicht", "日本語 メモ", "naïve café"];
    let (prompt, answers) = recording_prompt(&names, false);
    ed.prompt(prompt).unwrap();
    type_str(&mut ed, "メモ 日本");
    assert_eq!(matches(&ed), ["日本語 メモ"]);
    keys(&mut ed, "TAB");
    assert_eq!(input(&ed), "日本語 メモ");
    assert_eq!(ed.point(), 6);
    keys(&mut ed, "RET");

    let (prompt, _) = recording_prompt(&names, false);
    let answers_2 = answers.clone();
    ed.prompt(prompt).unwrap();
    type_str(&mut ed, "ÜBER");
    assert_eq!(matches(&ed), ["Notizen-Übersicht"]);
    keys(&mut ed, "C-g");

    let (prompt, answers_3) = recording_prompt(&names, false);
    ed.prompt(prompt).unwrap();
    type_str(&mut ed, "λ→ e\u{301} 🙂");
    keys(&mut ed, "DEL");
    assert!(matches(&ed).is_empty());
    keys(&mut ed, "RET");
    assert_eq!(*answers_2.lock().unwrap(), ["日本語 メモ"]);
    assert_eq!(*answers_3.lock().unwrap(), ["λ→ e\u{301} "]);
}

// ----- accepting, aborting, nesting ------------------------------------------------------------

// spec: input/minibuffer#R22
#[test]
fn escape_and_c_g_abort_without_evil() {
    for abort in ["C-g", "ESC"] {
        let mut ed = Editor::new();
        type_str(&mut ed, "main");
        let (prompt, answers) = recording_prompt(&["a"], false);
        ed.prompt(prompt).unwrap();
        type_str(&mut ed, "typed");
        assert_eq!(
            keys(&mut ed, abort),
            ran("minibuffer-keyboard-quit"),
            "{abort}"
        );
        assert!(ed.minibuffer().is_none());
        assert_eq!(ed.current_buffer(), 1);
        assert_eq!((ed.text().as_str(), ed.point()), ("main", 4));
        assert!(answers.lock().unwrap().is_empty());
        // Keys act on the buffer again.
        assert_eq!(keys(&mut ed, "RET"), ran("newline"));
        assert_eq!(ed.text(), "main\n");
    }
}

// spec: input/minibuffer#R2
#[test]
fn with_evil_the_prompt_starts_in_insert_state_and_escape_aborts_from_normal_state() {
    let mut ed = evil("main");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert_eq!(keys(&mut ed, "SPC :"), ran("execute-extended-command"));
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    // j and k are text in insert state.
    type_str(&mut ed, "jk");
    assert_eq!(input(&ed), "jk");

    // The first ESC goes to normal state, as with evil-want-minibuffer.
    assert_eq!(keys(&mut ed, "ESC"), ran("evil-normal-state"));
    assert!(ed.minibuffer().is_some());
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    // Normal-state editing works on the input.
    keys(&mut ed, "x");
    assert_eq!(input(&ed), "j");
    keys(&mut ed, "x");
    assert_eq!(matches(&ed).len(), ed.commands().len());

    // The second ESC aborts and the buffer is back in the state it was in.
    assert_eq!(keys(&mut ed, "ESC"), ran("minibuffer-keyboard-quit"));
    assert!(ed.minibuffer().is_none());
    assert_eq!(ed.current_buffer(), 1);
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert_eq!(ed.text(), "main");

    // C-g aborts from either state.
    for before_abort in ["", "ESC"] {
        keys(&mut ed, "SPC :");
        if !before_abort.is_empty() {
            keys(&mut ed, before_abort);
        }
        assert_eq!(keys(&mut ed, "C-g"), ran("minibuffer-keyboard-quit"));
        assert!(ed.minibuffer().is_none());
        assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    }
    assert_eq!(keys(&mut ed, "x"), ran("evil-delete-char"));
    assert_eq!(ed.text(), "mai");
}

// spec: input/minibuffer#R14, input/minibuffer#R15
#[test]
fn j_and_k_move_the_selection_in_evil_normal_state() {
    let mut ed = evil("");
    let (prompt, answers) = recording_prompt(&["one", "two", "three"], true);
    ed.prompt(prompt).unwrap();
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    keys(&mut ed, "ESC");
    assert_eq!(keys(&mut ed, "j"), ran("minibuffer-next-candidate"));
    assert_eq!(selected(&ed).as_deref(), Some("two"));
    assert_eq!(keys(&mut ed, "k"), ran("minibuffer-previous-candidate"));
    assert_eq!(selected(&ed).as_deref(), Some("one"));
    keys(&mut ed, "k");
    assert_eq!(selected(&ed).as_deref(), Some("three"), "wraps");
    // A count, the arrow keys and C-n work here too.
    keys(&mut ed, "2 j");
    assert_eq!(selected(&ed).as_deref(), Some("two"));
    keys(&mut ed, "<down> C-n <up>");
    assert_eq!(selected(&ed).as_deref(), Some("three"));
    assert_eq!(input(&ed), "");
    // RET accepts from normal state.
    keys(&mut ed, "j");
    assert_eq!(keys(&mut ed, "RET"), ran("exit-minibuffer"));
    assert_eq!(*answers.lock().unwrap(), ["one"]);
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
}

// spec: input/minibuffer#R4
#[test]
fn closing_a_prompt_restores_the_buffer_and_the_evil_state() {
    // Opened from insert state: back in insert state, and typing goes on.
    let mut ed = evil("");
    keys(&mut ed, "i");
    type_str(&mut ed, "ab");
    keys(&mut ed, "M-x");
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    keys(&mut ed, "ESC");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    keys(&mut ed, "ESC");
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    assert_eq!(ed.current_buffer(), 1);
    type_str(&mut ed, "c");
    assert_eq!(ed.text(), "abc");
    // The visit to insert state is still one undo step.
    keys(&mut ed, "ESC u");
    assert_eq!(ed.text(), "");

    // Opened from visual state: the selection is still there.
    let mut ed = evil("one two");
    keys(&mut ed, "0 v e");
    let selection = ed.selection().expect("a selection");
    keys(&mut ed, "SPC :");
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    assert_eq!(ed.selection(), None, "none in the minibuffer");
    keys(&mut ed, "C-g");
    assert_eq!(ed.evil_state(), Some(EvilState::Visual { linewise: false }));
    assert_eq!(ed.selection(), Some(selection));

    // Accepting restores it as well, before the chosen command runs.
    let mut ed = evil("one two");
    keys(&mut ed, "$");
    assert_eq!(ed.point(), 6);
    keys(&mut ed, "SPC :");
    type_str(&mut ed, "evil-beginning-of-line");
    assert_eq!(keys(&mut ed, "RET"), ran("evil-beginning-of-line"));
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert_eq!((ed.current_buffer(), ed.point()), (1, 0));

    // Another buffer than the first.
    let mut ed = Editor::new();
    let notes = ed.create_buffer("notes");
    ed.switch_to_buffer(notes).unwrap();
    keys(&mut ed, "M-x C-g");
    assert_eq!(ed.current_buffer(), notes);
}

// spec: input/minibuffer#R1
#[test]
fn a_prompt_inside_a_prompt_is_rejected_with_a_message() {
    let mut ed = Editor::new();
    keys(&mut ed, "M-x");
    type_str(&mut ed, "und");
    let serial = ed.minibuffer().unwrap().serial();
    match keys(&mut ed, "M-x") {
        KeyOutcome::Failed { command, error } => {
            assert_eq!(command, "execute-extended-command");
            assert_eq!(error.kind, MINIBUFFER_ACTIVE);
        }
        other => panic!("unexpected {other:?}"),
    }
    assert!(ed.message().unwrap().contains("while in minibuffer"));
    // The first prompt is untouched.
    assert_eq!(ed.minibuffer().unwrap().serial(), serial);
    assert_eq!(input(&ed), "und");
    assert!(matches!(keys(&mut ed, "C-x b"), KeyOutcome::Failed { .. }));
    assert!(matches!(keys(&mut ed, "C-h f"), KeyOutcome::Failed { .. }));
    assert_eq!(input(&ed), "und");
    let (prompt, _) = recording_prompt(&[], false);
    assert_eq!(ed.prompt(prompt).unwrap_err().kind, MINIBUFFER_ACTIVE);

    // The same through the evil leader, from the minibuffer's normal state.
    let mut ed = evil("");
    keys(&mut ed, "SPC : ESC");
    assert!(matches!(keys(&mut ed, "SPC :"), KeyOutcome::Failed { .. }));
    assert!(ed.minibuffer().is_some());

    // The current buffer cannot be changed under a prompt either.
    assert_eq!(ed.switch_to_buffer(1).unwrap_err().kind, MINIBUFFER_ACTIVE);
    assert!(matches!(
        keys(&mut ed, "SPC b ]"),
        KeyOutcome::Failed { .. }
    ));
    assert_eq!(ed.current_buffer(), ed.minibuffer_buffer().unwrap());
    keys(&mut ed, "ESC");
    // And the minibuffer is never a buffer to switch to or cycle through.
    let id = ed.minibuffer_buffer().unwrap();
    assert_eq!(ed.switch_to_buffer(id).unwrap_err().kind, MINIBUFFER_ACTIVE);
    ed.create_buffer("notes");
    for _ in 0..4 {
        keys(&mut ed, "SPC b ]");
        assert_ne!(ed.current_buffer(), id);
    }
}

// spec: input/minibuffer#R25
#[test]
fn the_minibuffer_commands_fail_outside_a_prompt() {
    let mut ed = Editor::new();
    for command in [
        "exit-minibuffer",
        "exit-minibuffer-with-input",
        "minibuffer-keyboard-quit",
        "minibuffer-complete",
        "minibuffer-next-candidate",
        "minibuffer-previous-candidate",
    ] {
        match ed.run_command(command, None) {
            KeyOutcome::Failed { error, .. } => assert_eq!(error.kind, NO_MINIBUFFER, "{command}"),
            other => panic!("{command}: {other:?}"),
        }
    }
    assert!(!ed.abort_prompt());
}

// ----- undo ------------------------------------------------------------------------------------

// spec: input/minibuffer#R3
#[test]
fn minibuffer_edits_are_logged_but_never_in_the_buffers_undo_history() {
    let mut ed = Editor::new();
    type_str(&mut ed, "abc");
    let steps = ed.undo_tree().len();
    let step = ed.undo_tree().current();
    let logged = ed.log().len();

    keys(&mut ed, "M-x");
    let id = ed.minibuffer_buffer().unwrap();
    type_str(&mut ed, "xy");
    // Every edit of the input is a transaction in the one log.
    let new: Vec<_> = ed.log()[logged..].iter().collect();
    assert!(new.len() >= 2);
    assert!(new
        .iter()
        .all(|txn| txn.buffer == id && txn.kind == TxnKind::Edit));

    // Undo inside the prompt undoes minibuffer typing and stops there.
    keys(&mut ed, "C-/");
    assert_eq!(input(&ed), "x");
    keys(&mut ed, "C-/");
    assert_eq!(input(&ed), "");
    keys(&mut ed, "C-/");
    assert_eq!(ed.message(), Some("No further undo information"));
    assert_eq!(
        ed.buffer(1).unwrap().text(),
        "abc",
        "the buffer is out of its reach"
    );
    keys(&mut ed, "C-? C-?");
    assert_eq!(input(&ed), "xy");

    // After the prompt the buffer's history is exactly what it was.
    keys(&mut ed, "C-g");
    assert_eq!(
        (ed.undo_tree().len(), ed.undo_tree().current()),
        (steps, step)
    );
    assert!(ed.log().len() > logged);
    keys(&mut ed, "C-/");
    assert_eq!(ed.text(), "ab", "undo reverts the last edit of the buffer");
    keys(&mut ed, "C-?");
    assert_eq!(ed.text(), "abc");

    // Accepting keeps the histories apart too, and the chosen command is one step.
    keys(&mut ed, "M-x");
    type_str(&mut ed, "newline");
    assert_eq!(keys(&mut ed, "RET"), ran("newline"));
    assert_eq!(ed.text(), "abc\n");
    assert_eq!(ed.undo_tree().len(), steps + 1);
    keys(&mut ed, "C-/");
    assert_eq!(ed.text(), "abc");
    keys(&mut ed, "C-/");
    assert_eq!(ed.text(), "ab");
}

/// An edit of the buffer below made while a prompt is open (a Lisp command finishing, a
/// host) goes into that buffer's history, not the prompt's (UT-0003).
// spec: core/transactions#R14, input/minibuffer#R3
#[test]
fn an_edit_below_an_open_prompt_joins_the_buffers_history() {
    let mut ed = Editor::new();
    type_str(&mut ed, "abc");
    let below = ed.current_buffer();
    keys(&mut ed, "M-x");
    let insert = edom_core::Op::Insert {
        pos: 0,
        text: ">".into(),
    };
    ed.apply_ops(below, &[insert], edom_core::TxnSource::Lisp, None)
        .unwrap();
    keys(&mut ed, "C-/");
    assert_eq!(ed.message(), Some("No further undo information"));
    assert_eq!(ed.buffer(below).unwrap().text(), ">abc");
    keys(&mut ed, "C-g");
    keys(&mut ed, "C-/");
    assert_eq!(ed.text(), "abc");
    keys(&mut ed, "C-/");
    assert_eq!(ed.text(), "ab");
}

// spec: input/minibuffer#R3
#[test]
fn evil_u_after_a_prompt_undoes_the_buffer_not_the_prompt() {
    let mut ed = evil("");
    keys(&mut ed, "i");
    type_str(&mut ed, "one");
    keys(&mut ed, "ESC o");
    type_str(&mut ed, "two");
    keys(&mut ed, "ESC");
    assert_eq!(ed.text(), "one\ntwo");
    let steps = ed.undo_tree().len();

    // Type in a prompt, edit it in normal state, abort.
    keys(&mut ed, "SPC :");
    type_str(&mut ed, "typed");
    keys(&mut ed, "ESC x x ESC");
    assert!(ed.minibuffer().is_none());
    assert_eq!(ed.undo_tree().len(), steps);
    assert_eq!(keys(&mut ed, "u"), ran("evil-undo"));
    assert_eq!(ed.text(), "one");
    assert_eq!(keys(&mut ed, "C-r"), ran("evil-redo"));
    assert_eq!(ed.text(), "one\ntwo");

    // u inside the prompt's normal state undoes the prompt's typing as one step.
    keys(&mut ed, "SPC :");
    type_str(&mut ed, "typed");
    keys(&mut ed, "ESC u");
    assert_eq!(input(&ed), "");
    assert_eq!(ed.buffer(1).unwrap().text(), "one\ntwo");
    keys(&mut ed, "u");
    assert_eq!(ed.message(), Some("No further undo information"));
    keys(&mut ed, "ESC");

    // A prompt's keys are not a change that . repeats.
    keys(&mut ed, "g g x");
    assert_eq!(ed.text(), "ne\ntwo");
    keys(&mut ed, "SPC :");
    type_str(&mut ed, "evil-delete-char");
    assert_eq!(keys(&mut ed, "RET"), ran("evil-delete-char"));
    assert_eq!(ed.text(), "e\ntwo");
    keys(&mut ed, ".");
    assert_eq!(ed.text(), "\ntwo", "the x before the prompt is repeated");
    assert!(ed.minibuffer().is_none());
}

// spec: input/minibuffer#R4
#[test]
fn a_command_chosen_from_insert_state_joins_the_visit_to_insert_state() {
    let mut ed = evil("");
    keys(&mut ed, "i");
    type_str(&mut ed, "ab");
    keys(&mut ed, "M-x");
    type_str(&mut ed, "newline");
    assert_eq!(keys(&mut ed, "RET"), ran("newline"));
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    type_str(&mut ed, "c");
    keys(&mut ed, "ESC");
    assert_eq!(ed.text(), "ab\nc");
    keys(&mut ed, "u");
    assert_eq!(ed.text(), "");
}

// ----- describe-key ----------------------------------------------------------------------------

#[test]
fn describe_key_explains_the_minibuffer_keys() {
    let mut ed = Editor::new();
    let described = |ed: &Editor, key: &str| {
        let d = ed
            .describe_key(&seq(key))
            .unwrap_or_else(|| panic!("{key}"));
        assert!(d.spec.is_some(), "{key} runs a defined command");
        (d.command, d.layer)
    };
    let is = |command: &str, layer: &str| (command.to_owned(), layer.to_owned());
    assert_eq!(described(&ed, "RET"), is("newline", GLOBAL_LAYER));

    keys(&mut ed, "M-x");
    for (key, command, layer) in [
        ("RET", "exit-minibuffer", MINIBUFFER_LAYER),
        ("M-RET", "exit-minibuffer-with-input", MINIBUFFER_LAYER),
        ("TAB", "minibuffer-complete", MINIBUFFER_LAYER),
        ("C-n", "minibuffer-next-candidate", MINIBUFFER_LAYER),
        ("<down>", "minibuffer-next-candidate", MINIBUFFER_LAYER),
        ("C-p", "minibuffer-previous-candidate", MINIBUFFER_LAYER),
        ("<up>", "minibuffer-previous-candidate", MINIBUFFER_LAYER),
        ("C-g", "minibuffer-keyboard-quit", MINIBUFFER_LAYER),
        ("ESC", "minibuffer-keyboard-quit", MINIBUFFER_EMACS_LAYER),
        ("j", "self-insert-command", DEFAULT_LAYER),
        ("C-f", "forward-char", GLOBAL_LAYER),
    ] {
        assert_eq!(described(&ed, key), is(command, layer), "{key}");
    }
    let spec = ed.describe_key(&seq("RET")).unwrap().spec.unwrap();
    assert_eq!(spec.effect, Effect::Local);
    assert!(spec.source.file.ends_with("minibuffer.rs"));
    assert!(!spec.doc.is_empty());
    // What the minibuffer shadows is reported.
    let shadowed: Vec<_> = ed
        .key_bindings(&seq("RET"))
        .into_iter()
        .map(|b| b.layer)
        .collect();
    assert_eq!(shadowed, [MINIBUFFER_LAYER, GLOBAL_LAYER]);

    // Interactively: the described key does not run, and the prompt stays.
    keys(&mut ed, "C-h k");
    assert_eq!(keys(&mut ed, "RET"), ran("describe-key"));
    assert!(ed.minibuffer().is_some());
    let message = ed.help_text().unwrap();
    assert!(
        message.contains("RET runs the command exit-minibuffer")
            && message.contains("bound in minibuffer")
            && message.contains("Shadows newline in global-map"),
        "{message}"
    );
    keys(&mut ed, "C-g");
    assert_eq!(described(&ed, "RET"), is("newline", GLOBAL_LAYER));

    // With evil the answer depends on the state, as the keys do.
    let mut ed = evil("");
    keys(&mut ed, "SPC :");
    assert_eq!(
        described(&ed, "ESC"),
        is("evil-normal-state", EVIL_INSERT_LAYER)
    );
    assert_eq!(
        described(&ed, "j"),
        is("self-insert-command", DEFAULT_LAYER)
    );
    assert_eq!(
        described(&ed, "RET"),
        is("exit-minibuffer", MINIBUFFER_LAYER)
    );
    keys(&mut ed, "ESC");
    for (key, command, layer) in [
        ("ESC", "minibuffer-keyboard-quit", MINIBUFFER_NORMAL_LAYER),
        ("j", "minibuffer-next-candidate", MINIBUFFER_NORMAL_LAYER),
        (
            "k",
            "minibuffer-previous-candidate",
            MINIBUFFER_NORMAL_LAYER,
        ),
        ("RET", "exit-minibuffer", MINIBUFFER_LAYER),
        ("<down>", "minibuffer-next-candidate", MINIBUFFER_LAYER),
        ("d j", "evil-next-line", "evil-motion"),
    ] {
        assert_eq!(described(&ed, key), is(command, layer), "{key}");
    }
    keys(&mut ed, "SPC h k j");
    assert!(ed.minibuffer().is_some());
    let message = ed.message().unwrap();
    assert!(
        message.contains("j runs the command minibuffer-next-candidate")
            && message.contains("Shadows evil-next-line"),
        "{message}"
    );
}

// ----- the commands ----------------------------------------------------------------------------

// spec: input/minibuffer#R70
#[test]
fn m_x_passes_its_prefix_argument_on() {
    let mut ed = Editor::new();
    type_str(&mut ed, "abcdef");
    keys(&mut ed, "C-u 3 M-x");
    assert_eq!(ed.minibuffer().unwrap().prompt(), "3 M-x ");
    assert_eq!(
        ed.prefix_arg(),
        None,
        "typing in the prompt has no argument"
    );
    type_str(&mut ed, "backward-char");
    assert_eq!(keys(&mut ed, "RET"), ran("backward-char"));
    assert_eq!(ed.point(), 3);

    // With evil the count before the leader key is the argument.
    let mut ed = evil("abcdef");
    keys(&mut ed, "0 2 SPC :");
    type_str(&mut ed, "evil-forward-char");
    keys(&mut ed, "RET");
    assert_eq!(ed.point(), 2);
}

// spec: input/minibuffer#R70
#[test]
fn a_lisp_command_chosen_with_m_x_is_handed_back_as_a_remote_invocation() {
    let mut ed = Editor::new();
    remote(&mut ed, "upcase-word");
    type_str(&mut ed, "word");
    keys(&mut ed, "C-b M-x");
    type_str(&mut ed, "upc");
    assert_eq!(
        matches(&ed)[0],
        "upcase-word",
        "the prefix match before flex ones"
    );
    match keys(&mut ed, "RET") {
        KeyOutcome::Remote(invocation) => {
            assert_eq!(invocation.command, "upcase-word");
            assert_eq!((invocation.buffer, invocation.point), (1, 3));
            assert_eq!(invocation.prefix_arg, None);
            assert!(invocation.args.is_empty());
        }
        other => panic!("unexpected {other:?}"),
    }
    assert!(ed.minibuffer().is_none());
    assert_eq!(ed.current_buffer(), 1);

    // With a prefix argument, through the evil leader, accepted from normal state.
    let mut ed = evil("word");
    remote(&mut ed, "upcase-word");
    keys(&mut ed, "5 SPC :");
    type_str(&mut ed, "upcase");
    keys(&mut ed, "ESC");
    match keys(&mut ed, "RET") {
        KeyOutcome::Remote(invocation) => {
            assert_eq!(invocation.command, "upcase-word");
            assert_eq!(invocation.buffer, 1);
            assert_eq!(invocation.prefix_arg, Some(5));
        }
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert!(ed.keys_in_progress().is_empty());
}

// spec: input/commands#R70
#[test]
fn describe_command_reports_effect_source_keys_and_documentation() {
    let mut ed = Editor::new();
    remote(&mut ed, "upcase-word");
    ed.bind_key_str(GLOBAL_LAYER, "C-c u", "upcase-word")
        .unwrap();
    // C-h f is describe-function (decision 0079); without the Lisp it reads commands.
    assert_eq!(keys(&mut ed, "C-h f"), ran("describe-function"));
    assert_eq!(ed.minibuffer().unwrap().prompt(), "Describe function: ");
    type_str(&mut ed, "upcase");
    assert_eq!(keys(&mut ed, "RET"), ran("exit-minibuffer"));
    // In *Help*, with its source and keys (decision 0055).
    let help = ed.help_text().unwrap();
    assert!(
        help.starts_with(
            "upcase-word is a Lisp command (effect: reversible), defined at \
             lisp/examples/commands.rkt:12, bound to M-u (global-map), C-c u (global-map). Upcase \
             the word at point.\n"
        ),
        "{help}"
    );
    assert!(help.contains(
        "Source: lisp/examples/commands.rkt:12\nKeys: M-u (global-map) C-c u (global-map)"
    ));
    assert_eq!(ed.text(), "", "describing runs nothing");

    keys(&mut ed, "C-h f");
    type_str(&mut ed, "describe-key");
    keys(&mut ed, "RET");
    let message = ed.help_text().unwrap();
    assert!(
        message.starts_with("describe-key is a native command (effect: pure), defined at ")
            && message.contains("editor.rs:")
            && message.contains(
                "bound to SPC h k (evil-leader), C-h k (global-map). Read a key sequence and show \
                 in *Help*"
            ),
        "{message}"
    );
    keys(&mut ed, "C-h f");
    type_str(&mut ed, "self-insert");
    keys(&mut ed, "RET");
    assert!(ed.help_text().unwrap().contains("not bound to a key"));
    // Only a command can be described.
    keys(&mut ed, "C-h f");
    type_str(&mut ed, "no-such-command");
    keys(&mut ed, "RET");
    assert!(ed.minibuffer().is_some());
    assert_eq!(ed.message(), Some("No match"));
}

// spec: input/keymaps#R54, input/keymaps#R55
#[test]
fn where_is_reports_the_keys_of_a_command_in_every_layer() {
    let mut ed = evil("");
    assert_eq!(keys(&mut ed, "SPC h w"), ran("where-is"));
    assert_eq!(ed.minibuffer().unwrap().prompt(), "Where is command: ");
    type_str(&mut ed, "switch-to-buffer");
    keys(&mut ed, "RET");
    assert_eq!(
        ed.message(),
        Some(
            "switch-to-buffer is on SPC , (evil-leader), SPC b b (evil-leader), \
             C-x b (global-map)"
        )
    );
    keys(&mut ed, "i C-h w");
    type_str(&mut ed, "evil-char-argument");
    keys(&mut ed, "RET");
    assert_eq!(ed.message(), Some("evil-char-argument is not on any key"));
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    keys(&mut ed, "C-h w");
    type_str(&mut ed, "minibuffer-next");
    keys(&mut ed, "RET");
    assert_eq!(
        ed.message(),
        Some(
            "minibuffer-next-candidate is on j (minibuffer-normal), <down> (minibuffer), \
             C-n (minibuffer)"
        )
    );
}

#[test]
fn the_leader_keys_open_the_same_prompts() {
    let mut ed = evil("");
    for (leader, command) in [
        ("SPC :", "execute-extended-command"),
        ("SPC ,", "switch-to-buffer"),
        ("SPC b b", "switch-to-buffer"),
        ("SPC h f", "describe-function"),
        ("SPC h o", "describe-symbol"),
        ("SPC h w", "where-is"),
    ] {
        let described = ed.describe_key(&seq(leader)).unwrap();
        assert_eq!(
            (described.command.as_str(), described.layer.as_str()),
            (command, EVIL_LEADER_LAYER)
        );
        assert_eq!(keys(&mut ed, leader), ran(command), "{leader}");
        assert!(ed.minibuffer().is_some(), "{leader}");
        assert_eq!(ed.evil_state(), Some(EvilState::Insert));
        keys(&mut ed, "C-g");
    }
    // C-h is the help prefix in normal state again since the window keys moved to M-h/j/k/l.
    assert_eq!(
        ed.describe_key(&seq("C-h f")).map(|d| d.command),
        Some("describe-function".to_owned())
    );
    keys(&mut ed, "i");
    for (key, command) in [
        ("M-x", "execute-extended-command"),
        ("C-x b", "switch-to-buffer"),
        ("C-h f", "describe-function"),
        ("C-h o", "describe-symbol"),
        ("C-h w", "where-is"),
    ] {
        let described = ed.describe_key(&seq(key)).unwrap();
        assert_eq!(
            (described.command.as_str(), described.layer.as_str()),
            (command, GLOBAL_LAYER)
        );
        let spec = described.spec.unwrap();
        assert_eq!(spec.effect, Effect::Local);
        assert!(!spec.doc.is_empty());
        assert!(
            spec.source.file.ends_with("minibuffer.rs") || spec.source.file.ends_with("help.rs"),
            "{}",
            spec.source
        );
    }
}

// ----- the prompt API --------------------------------------------------------------------------

// spec: input/minibuffer#R5
#[test]
fn a_prompt_can_name_the_command_that_receives_the_answer() {
    let mut ed = Editor::new();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = seen.clone();
    ed.define_command_with(
        CommandSpec {
            name: "greet".into(),
            effect: Effect::Reversible,
            doc: String::new(),
            source: here!(),
        },
        Handler::Native(Arc::new(move |ed: &mut Editor, inv: &Invocation| {
            sink.lock().unwrap().push(inv.args.clone());
            let Some(Value::Str(name)) = inv.args.first() else {
                return Err(WireError::new("bad-input", "greet needs a name"));
            };
            let greeting = format!("hello {name}");
            for c in greeting.chars() {
                ed.handle_key(KeyChord::char(c));
            }
            Ok(Value::nil())
        })),
    );
    ed.prompt(Prompt::new("Name: ", PromptAction::Command("greet".into())))
        .unwrap();
    type_str(&mut ed, "Ada");
    assert_eq!(keys(&mut ed, "RET"), ran("greet"));
    assert_eq!(
        ed.text(),
        "hello Ada",
        "the command acted on the restored buffer"
    );
    assert_eq!(*seen.lock().unwrap(), [vec![Value::Str("Ada".into())]]);
    // The command's edits are one undo step of the buffer.
    keys(&mut ed, "C-/");
    assert_eq!(ed.text(), "");

    // A Lisp command gets the answer as the invocation's argument.
    remote(&mut ed, "lisp-greet");
    ed.prompt(Prompt::new(
        "Name: ",
        PromptAction::Command("lisp-greet".into()),
    ))
    .unwrap();
    type_str(&mut ed, "Bo");
    match keys(&mut ed, "RET") {
        KeyOutcome::Remote(invocation) => {
            assert_eq!(invocation.command, "lisp-greet");
            assert_eq!(invocation.args, [Value::Str("Bo".into())]);
            assert_eq!(invocation.buffer, 1);
        }
        other => panic!("unexpected {other:?}"),
    }

    // A command that does not exist fails after the prompt has closed.
    ed.prompt(Prompt::new("Name: ", PromptAction::Command("nope".into())))
        .unwrap();
    assert!(matches!(keys(&mut ed, "RET"), KeyOutcome::Failed { .. }));
    assert!(ed.minibuffer().is_none());

    // run_command_with_args is the same path without a prompt.
    ed.run_command_with_args("greet", None, vec![Value::Str("Cy".into())]);
    assert_eq!(ed.text(), "hello Cy");
}

// spec: input/minibuffer#R5
#[test]
fn a_prompt_closure_can_fail_edit_or_open_the_next_prompt() {
    let mut ed = Editor::new();
    ed.prompt(Prompt::call("Fail: ", |_, _| {
        Err(WireError::new("bad-input", "not like that"))
    }))
    .unwrap();
    match keys(&mut ed, "RET") {
        KeyOutcome::Failed { command, error } => {
            assert_eq!(
                (command.as_str(), error.kind.as_str()),
                ("exit-minibuffer", "bad-input")
            );
        }
        other => panic!("unexpected {other:?}"),
    }
    assert!(ed.minibuffer().is_none());
    assert_eq!(ed.message(), Some("bad-input: not like that"));

    // Two answers read one after the other.
    let (second, answers) = recording_prompt(&[], false);
    ed.prompt(Prompt::call("First: ", move |ed, first| {
        ed.prompt(second.clone().initial_input(format!("{first}+")))?;
        Ok(AfterPrompt::Done)
    }))
    .unwrap();
    let first = ed.minibuffer().unwrap().serial();
    type_str(&mut ed, "a");
    keys(&mut ed, "RET");
    let minibuffer = ed.minibuffer().expect("the second prompt");
    assert_eq!(minibuffer.prompt(), "Pick: ");
    assert_eq!(minibuffer.origin(), 1);
    assert_ne!(minibuffer.serial(), first);
    assert_eq!(input(&ed), "a+");
    type_str(&mut ed, "b");
    keys(&mut ed, "RET");
    assert_eq!(*answers.lock().unwrap(), ["a+b"]);
    assert_eq!(ed.current_buffer(), 1);

    // Input changed from outside a command (a batch of operations) is matched again.
    let (prompt, _) = recording_prompt(&["alpha", "beta"], true);
    ed.prompt(prompt).unwrap();
    let id = ed.minibuffer_buffer().unwrap();
    let insert = edom_core::Op::Insert {
        pos: 0,
        text: "be".into(),
    };
    ed.apply_ops(id, &[insert], edom_core::TxnSource::Lisp, None)
        .unwrap();
    assert_eq!(matches(&ed), ["beta"]);
    assert!(ed.abort_prompt());
    assert!(!ed.abort_prompt());
}
