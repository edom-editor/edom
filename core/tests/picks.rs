//! Lists offer what the owner picked most recently first (decisions 0049, 0200): the prompts
//! that name a list and those that have one by their category or history, file prompts,
//! the prompts that keep their order, `completions-sort`, and the file the picks are kept
//! in.

use std::sync::Arc;

use edom_core::{
    AfterPrompt, Candidate, Category, Editor, KeyOutcome, KeySeq, MemFs, Prompt, Value,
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

/// A prompt of `NAMES` made by `build` from a plain one.
fn ask_with(ed: &mut Editor, build: impl FnOnce(Prompt) -> Prompt) {
    let candidates = NAMES.iter().map(|n| Candidate::new(*n)).collect();
    let prompt = Prompt::call("Name: ", |_, _| Ok(AfterPrompt::Done))
        .candidates(candidates)
        .require_match(true);
    ed.prompt(build(prompt)).unwrap();
}

fn pick_with(ed: &mut Editor, input: &str, build: impl FnOnce(Prompt) -> Prompt) {
    ask_with(ed, build);
    type_str(ed, input);
    keys(ed, "RET");
    assert!(ed.minibuffer().is_none());
}

/// A prompt that names no list is ordered by its category's picks, or its history's; one that
/// keeps its order, or has neither, is not (decision 0200).
// spec: input/minibuffer#R102
#[test]
fn prompts_are_ordered_by_their_categorys_or_historys_picks_by_default() {
    let mut ed = Editor::new();
    let variables = |p: Prompt| p.category(Category::Variables);
    pick_with(&mut ed, "delta", variables);
    pick_with(&mut ed, "beta", variables);
    ask_with(&mut ed, variables);
    assert_eq!(shown(&ed), ["beta", "delta", "alpha", "gamma", "alphabet"]);
    ed.abort_prompt();
    // Faces are another list.
    ask_with(&mut ed, |p| p.category(Category::Faces));
    assert_eq!(shown(&ed), NAMES);
    ed.abort_prompt();

    let history = |p: Prompt| p.history("name-history");
    pick_with(&mut ed, "gamma", history);
    ask_with(&mut ed, history);
    assert_eq!(shown(&ed)[0], "gamma");
    ed.abort_prompt();

    // Kept order: neither its history nor its category reorders it.
    ask_with(&mut ed, |p| p.history("name-history").keep_order());
    assert_eq!(shown(&ed), NAMES);
    ed.abort_prompt();
    ask_with(&mut ed, |p| p.category(Category::Variables).keep_order());
    assert_eq!(shown(&ed), NAMES);
    ed.abort_prompt();
    // Neither a category nor a history: nothing to order by.
    ask(&mut ed, false);
    assert_eq!(shown(&ed), NAMES);
    ed.abort_prompt();
    // A list named and kept order: the picks first, then the list's own order.
    pick(&mut ed, "gamma");
    ask_with(&mut ed, |p| p.sorted_by_use("names").keep_order());
    assert_eq!(shown(&ed), ["gamma", "alpha", "beta", "delta", "alphabet"]);
    ed.abort_prompt();
}

/// A question only the owner answers is never ordered by picks, so the answer he gave last
/// is not first by habit; a secret is never remembered (decision 0200).
// spec: input/minibuffer#R103
#[test]
fn owner_only_questions_and_secrets_are_not_ordered_or_remembered() {
    let mut ed = Editor::new();
    let variables = |p: Prompt| p.category(Category::Variables);
    pick_with(&mut ed, "gamma", variables);
    ask_with(&mut ed, |p| p.category(Category::Variables).owner_only());
    assert_eq!(shown(&ed), NAMES);
    ed.abort_prompt();

    ed.prompt(
        Prompt::call("Password: ", |_, _| Ok(AfterPrompt::Done))
            .category(Category::Variables)
            .history("passwords")
            .sorted_by_use("passwords")
            .secret(),
    )
    .unwrap();
    type_str(&mut ed, "hunter2");
    keys(&mut ed, "RET");
    assert!(ed.minibuffer().is_none());
    assert!(ed.pick_order("passwords").is_empty());
    assert!(!ed.pick_order("variable").contains_key("hunter2"));
}

/// `completions-sort`: `historical` by default, `alphabetical`, or `nil` (`#f`) for the
/// score and the list's own order alone; the picks are remembered whatever it says.
// spec: input/minibuffer#R104
#[test]
fn completions_sort_says_how_lists_are_sorted() {
    let mut ed = Editor::new();
    assert_eq!(
        ed.setting_value("completions-sort"),
        Some(Value::Str("historical".into()))
    );
    ed.set_setting("completions-sort", Value::Bool(false))
        .unwrap();
    assert_eq!(ed.completions_sort(), edom_core::CompletionsSort::Nil);
    pick(&mut ed, "gamma");
    ask(&mut ed, true);
    assert_eq!(shown(&ed), NAMES);
    ed.abort_prompt();
    ed.set_setting("completions-sort", Value::Str("alphabetical".into()))
        .unwrap();
    ask(&mut ed, true);
    assert_eq!(shown(&ed), ["alpha", "alphabet", "beta", "delta", "gamma"]);
    ed.abort_prompt();
    // A list whose order means something keeps it.
    ask_with(&mut ed, |p| p.keep_order());
    assert_eq!(shown(&ed), NAMES);
    ed.abort_prompt();
    assert!(ed
        .set_setting("completions-sort", Value::Str("by-length".into()))
        .is_err());
    ed.set_setting("completions-sort", Value::Str("historical".into()))
        .unwrap();
    ask(&mut ed, true);
    assert_eq!(shown(&ed)[0], "gamma", "picked while nil, remembered");
    ed.abort_prompt();
}

/// A file prompt lists the files picked at file prompts and opened in its directory first,
/// most recent first, then the directory's order; entering a directory and `..` work as
/// before (decision 0200).
// spec: input/minibuffer#R105
#[test]
fn a_file_prompt_offers_the_files_opened_in_its_directory_first() {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me/src");
    for name in [
        "src/a.txt",
        "src/b.txt",
        "src/c.txt",
        "src/sub/d.txt",
        "top.txt",
    ] {
        fs.add_file(format!("/home/me/{name}"), "x");
    }
    let mut ed = Editor::new();
    ed.set_file_system(fs.clone());
    let find_file = |ed: &mut Editor| {
        keys(ed, "C-x C-f");
        assert!(ed.minibuffer().is_some());
    };
    find_file(&mut ed);
    assert_eq!(shown(&ed), ["a.txt", "b.txt", "c.txt", "sub/"]);
    assert_eq!(
        ed.minibuffer().unwrap().category().map(|c| c.name()),
        Some("file")
    );
    type_str(&mut ed, "c.txt");
    keys(&mut ed, "RET");
    assert!(ed.minibuffer().is_none());
    // Opened another way: it counts too, and is the most recent.
    ed.open_local_file("/home/me/src/b.txt").unwrap();
    find_file(&mut ed);
    assert_eq!(shown(&ed), ["b.txt", "c.txt", "a.txt", "sub/"]);
    // Nothing typed: the input is selected, as before.
    assert_eq!(ed.minibuffer().unwrap().selected(), None);
    // Among matches of one tier the recent come first.
    type_str(&mut ed, "txt");
    assert_eq!(shown(&ed), ["b.txt", "c.txt", "a.txt"]);
    ed.abort_prompt();
    // Another directory is not reordered by these, and `..` and directories still enter.
    find_file(&mut ed);
    type_str(&mut ed, "sub/");
    assert_eq!(shown(&ed), ["d.txt"]);
    keys(&mut ed, "DEL");
    type_str(&mut ed, "../");
    assert!(
        shown(&ed).contains(&"top.txt".to_owned()),
        "{:?}",
        shown(&ed)
    );
    ed.abort_prompt();
    // The picks keep absolute paths, whatever the input's form.
    let order = ed.pick_order("file");
    assert!(order.contains_key("/home/me/src/c.txt"), "{order:?}");
    assert!(order.contains_key("/home/me/src/b.txt"), "{order:?}");
}

/// Every prompt that completes paths is a file prompt, as read-file-name's are: its category
/// is `file` unless it says another (decision 0200).
// spec: input/minibuffer#R106
#[test]
fn a_prompt_that_completes_paths_is_a_file_prompt() {
    let mut ed = Editor::new();
    let dir = std::path::PathBuf::from("/tmp");
    ed.prompt(
        Prompt::call("Save to: ", |_, _| Ok(AfterPrompt::Done))
            .completion(edom_core::PathCompletion { dir: dir.clone() }),
    )
    .unwrap();
    assert_eq!(
        ed.minibuffer().unwrap().category(),
        Some(&Category::Files { dir: dir.clone() })
    );
    ed.abort_prompt();
    ed.prompt(
        Prompt::call("Project: ", |_, _| Ok(AfterPrompt::Done))
            .category(Category::Projects)
            .completion(edom_core::PathCompletion { dir }),
    )
    .unwrap();
    assert_eq!(
        ed.minibuffer().unwrap().category(),
        Some(&Category::Projects)
    );
    ed.abort_prompt();
}
