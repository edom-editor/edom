//! Lists offer what the owner picked recently and often first (decision 0049): the prompts
//! that opt in, the order with and without input, and the file the picks are kept in.

use std::sync::Arc;

use edom_core::{AfterPrompt, Candidate, Editor, KeyOutcome, KeySeq, MemFs, Prompt};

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
        let key = if c == ' ' {
            "SPC".to_owned()
        } else {
            c.to_string()
        };
        keys(ed, &key);
    }
}

const NAMES: [&str; 5] = ["alpha", "beta", "gamma", "delta", "alphabet"];

fn ask(ed: &mut Editor, remember: bool) {
    let candidates = NAMES.iter().map(|n| Candidate::new(*n)).collect();
    let mut prompt = Prompt::call("Name: ", |_, _| Ok(AfterPrompt::Done))
        .candidates(candidates)
        .require_match(true);
    if remember {
        prompt = prompt.sorted_by_use("names");
    }
    ed.prompt(prompt).unwrap();
}

fn shown(ed: &Editor) -> Vec<String> {
    let mini = ed.minibuffer().unwrap();
    (0..mini.matches().len())
        .map(|i| mini.matched(i).unwrap().text.clone())
        .collect()
}

fn pick(ed: &mut Editor, input: &str) {
    ask(ed, true);
    type_str(ed, input);
    keys(ed, "RET");
    assert!(ed.minibuffer().is_none());
}

// spec: input/minibuffer#R32
#[test]
fn a_prompt_that_opts_in_offers_its_picks_first() {
    let mut ed = Editor::new();
    pick(&mut ed, "delta");
    pick(&mut ed, "gamma");
    // No input: the most recent pick first, then the other, then the source's order.
    ask(&mut ed, true);
    assert_eq!(shown(&ed), ["gamma", "delta", "alpha", "beta", "alphabet"]);
    assert_eq!(
        ed.minibuffer().unwrap().selected_candidate().unwrap().text,
        "gamma",
        "the first row is selected"
    );
    // With input the tier comes first: `alpha` is a prefix match, the picks are not.
    type_str(&mut ed, "a");
    assert_eq!(shown(&ed)[0], "alpha");
    ed.abort_prompt();
    // Among matches of one tier the picks come first: `ta` is in `beta` and `delta`.
    ask(&mut ed, true);
    type_str(&mut ed, "ta");
    assert_eq!(shown(&ed), ["delta", "beta"]);
    ed.abort_prompt();
    // A prompt that does not opt in keeps the source's order.
    ask(&mut ed, false);
    assert_eq!(shown(&ed), NAMES);
    ed.abort_prompt();
}

// spec: input/minibuffer#R32
#[test]
fn m_x_offers_the_commands_run_last_first() {
    let mut ed = Editor::new();
    keys(&mut ed, "M-x");
    type_str(&mut ed, "where-is");
    keys(&mut ed, "RET");
    keys(&mut ed, "C-g");
    keys(&mut ed, "M-x");
    assert_eq!(
        ed.minibuffer().unwrap().selected_candidate().unwrap().text,
        "where-is"
    );
    ed.abort_prompt();
}

#[test]
fn the_picks_file_is_read_back_and_a_run_without_one_writes_nothing() {
    let fs = Arc::new(MemFs::new());
    fs.add_dir("/state");
    let file = std::path::PathBuf::from("/state/picks");
    let mut ed = Editor::new();
    ed.set_file_system(fs.clone());
    ed.set_picks_file(Some(file.clone())).unwrap();
    pick(&mut ed, "beta");
    ed.picks_flush();
    let text = String::from_utf8(fs.file(&file).expect("written")).unwrap();
    assert!(text.contains("(list \"names\" (\"beta\""), "{text}");

    let mut again = Editor::new();
    again.set_file_system(fs.clone());
    again.set_picks_file(Some(file.clone())).unwrap();
    ask(&mut again, true);
    assert_eq!(shown(&again)[0], "beta");
    again.abort_prompt();

    // A file that cannot be read is left as it is.
    fs.add_file(&file, b"(not picks)");
    let mut broken = Editor::new();
    broken.set_file_system(fs.clone());
    assert!(broken.set_picks_file(Some(file.clone())).is_err());
    pick(&mut broken, "gamma");
    broken.picks_flush();
    assert_eq!(fs.file(&file).unwrap(), b"(not picks)".to_vec());

    // Without a file nothing is written anywhere.
    let mut plain = Editor::new();
    let empty = Arc::new(MemFs::new());
    plain.set_file_system(empty.clone());
    pick(&mut plain, "beta");
    plain.picks_flush();
    assert!(empty.file(&file).is_none());
}
