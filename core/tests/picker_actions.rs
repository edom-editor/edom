//! Previews in the file pickers, imenu, and actions on candidates (embark), driven through
//! `Editor::handle_key` over an in-memory file system and a scripted `rg`. The helpers are
//! those of tests/pickers.rs.

use edom_core::principal::Principal;
use edom_example_config as example_config;

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_core::evil::EVIL_LEADER_LAYER;
use edom_core::{
    BufferId, Editor, Effect, FakeRun, KeyChord, KeyOutcome, KeySeq, MemFs, MemProcesses, NodeSpec,
    EXPORT_LAYER, GLOBAL_LAYER, MINIBUFFER_LAYER, NO_DEFINITIONS,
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

fn ran(command: &str) -> KeyOutcome {
    KeyOutcome::Ran {
        command: command.to_owned(),
    }
}

fn shown(ed: &Editor) -> Vec<String> {
    let minibuffer = ed.minibuffer().expect("a prompt is open");
    (0..minibuffer.matches().len())
        .map(|i| minibuffer.matched(i).unwrap().text.clone())
        .collect()
}

fn selected(ed: &Editor) -> Option<String> {
    ed.minibuffer()?
        .selected_candidate()
        .map(|c| c.text.clone())
}

fn settle(ed: &mut Editor) {
    let started = Instant::now();
    loop {
        ed.poll_background();
        if ed.picker_settled() {
            return;
        }
        assert!(started.elapsed() < Duration::from_secs(30), "timed out");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn clear(ed: &mut Editor) {
    let minibuffer = ed.minibuffer_buffer().expect("a prompt was opened");
    while ed.buffer(minibuffer).unwrap().len_chars() > 0 {
        keys(ed, "DEL");
    }
}

fn file_of(ed: &Editor, buffer: BufferId) -> Option<String> {
    ed.buffer_file(buffer).map(|p| p.display().to_string())
}

/// The buffers there are, the minibuffer aside, and what the selected window shows.
fn view(ed: &Editor) -> (Vec<BufferId>, Vec<BufferId>, BufferId, usize, Option<usize>) {
    let window = ed.selected_window();
    let mut buffers = ed.buffers();
    buffers.retain(|b| Some(*b) != ed.minibuffer_buffer());
    (
        buffers,
        ed.recent_buffers(),
        ed.window_buffer(window).unwrap(),
        ed.window_point(window).unwrap(),
        ed.window_start(window),
    )
}

const MAIN_RS: &str = "fn main() {\n    helper();\n}\n";
const LIB_RS: &str = "pub fn helper() {}\n// helper again\n";
const DEFS_RS: &str = "\
pub struct Item;

impl Item {
    pub fn new() -> Item {
        Item
    }
}

fn helper() {}
";

fn editor() -> (Editor, Arc<MemFs>, Arc<MemProcesses>) {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me/proj");
    fs.add_dir("/home/me/proj/.git");
    fs.add_file("/home/me/proj/notes.txt", "alpha\nbeta\ngamma\n");
    fs.add_file("/home/me/proj/Makefile", "all:\n");
    fs.add_file("/home/me/proj/src/main.rs", MAIN_RS);
    fs.add_file("/home/me/proj/src/lib.rs", LIB_RS);
    fs.add_file("/home/me/proj/src/defs.rs", DEFS_RS);
    let processes = Arc::new(MemProcesses::new());
    let mut ed = example_config::editor();
    ed.set_file_system(fs.clone());
    ed.set_process_runner(processes.clone());
    ed.set_evil(true);
    ed.set_search_debounce(Duration::ZERO);
    processes.program("rg", move |command| {
        if command.args.first().map(String::as_str) == Some("--files") {
            FakeRun::prints("src/main.rs\nnotes.txt\nsrc/lib.rs\nMakefile\n")
        } else {
            FakeRun::prints(
                "./src/main.rs\x002:5:    helper();\n\
                 ./src/lib.rs\x001:8:pub fn helper() {}\n\
                 ./src/lib.rs\x002:4:// helper again\n",
            )
        }
    });
    (ed, fs, processes)
}

// ----- previews --------------------------------------------------------------------------------

// spec: input/minibuffer#R35
#[test]
fn the_file_finder_previews_the_selected_file_and_leaving_puts_it_back() {
    let (mut ed, _, _) = editor();
    let notes = ed.open_file("/home/me/proj/notes.txt").unwrap();
    ed.set_point(notes, 8).unwrap();
    keys(&mut ed, "SPC b l");
    let window = ed.selected_window();
    let before = view(&ed);
    let recent = ed.recent_files().to_vec();

    keys(&mut ed, "SPC SPC");
    type_str(&mut ed, "make");
    settle(&mut ed);
    assert_eq!(selected(&ed).as_deref(), Some("Makefile"));
    // A file no buffer visits is read for the preview and shown from its top.
    let make = ed
        .find_file_buffer("/home/me/proj/Makefile")
        .expect("visited for the preview");
    assert_eq!(ed.window_buffer(window), Some(make));
    assert_eq!(ed.window_point(window), Some(0));
    assert_eq!(Some(ed.current_buffer()), ed.minibuffer_buffer());
    ed.check_window_invariants().unwrap();
    // A file a buffer visits is shown at that buffer's point.
    clear(&mut ed);
    type_str(&mut ed, "notes");
    settle(&mut ed);
    assert_eq!(ed.window_buffer(window), Some(notes));
    assert_eq!(ed.window_point(window), Some(8));

    // Leaving puts back what was shown and removes what the preview made.
    keys(&mut ed, "C-g");
    assert!(ed.minibuffer().is_none());
    assert_eq!(view(&ed), before);
    assert_eq!(ed.find_file_buffer("/home/me/proj/Makefile"), None);
    assert_eq!(ed.recent_files(), recent);
    ed.check_window_invariants().unwrap();

    // Choosing keeps the buffer the preview made and nothing else.
    keys(&mut ed, "SPC SPC");
    type_str(&mut ed, "make");
    settle(&mut ed);
    type_str(&mut ed, " ");
    clear(&mut ed);
    type_str(&mut ed, "src main");
    settle(&mut ed);
    assert_eq!(keys(&mut ed, "RET"), ran("exit-minibuffer"));
    let main = ed.current_buffer();
    assert_eq!(
        file_of(&ed, main).as_deref(),
        Some("/home/me/proj/src/main.rs")
    );
    assert_eq!(ed.text(), MAIN_RS);
    assert_eq!(ed.find_file_buffer("/home/me/proj/Makefile"), None);
    assert_eq!(ed.recent_files()[0], Path::new("/home/me/proj/src/main.rs"));
    ed.check_window_invariants().unwrap();
}

#[test]
fn recent_files_and_find_file_preview_the_selected_file() {
    let (mut ed, _, _) = editor();
    let main = ed.open_file("/home/me/proj/src/main.rs").unwrap();
    ed.remove_buffer(main).unwrap();
    let lib = ed.open_file("/home/me/proj/src/lib.rs").unwrap();
    ed.set_point(lib, 4).unwrap();
    let notes = ed.open_file("/home/me/proj/notes.txt").unwrap();
    let window = ed.selected_window();
    let before = view(&ed);

    assert_eq!(keys(&mut ed, "SPC f r"), ran("recent-files"));
    assert_eq!(shown(&ed), ["~/proj/src/lib.rs", "~/proj/src/main.rs"]);
    assert_eq!(ed.window_buffer(window), Some(lib));
    assert_eq!(ed.window_point(window), Some(4));
    keys(&mut ed, "C-n");
    let previewed = ed
        .find_file_buffer("/home/me/proj/src/main.rs")
        .expect("read for the preview");
    assert_eq!(ed.window_buffer(window), Some(previewed));
    keys(&mut ed, "C-g");
    assert_eq!(view(&ed), before);
    assert_eq!(ed.buffer(lib).unwrap().point(), 4);

    // Accepting opens the file in the buffer the preview made; no other is left.
    keys(&mut ed, "SPC f r C-n RET");
    let opened = ed.current_buffer();
    assert_eq!(
        file_of(&ed, opened).as_deref(),
        Some("/home/me/proj/src/main.rs")
    );
    let mut expected = before.0.clone();
    expected.push(opened);
    expected.sort_unstable();
    let mut now = view(&ed).0;
    now.sort_unstable();
    assert_eq!(now, expected);
    ed.check_window_invariants().unwrap();

    // find-file previews too, once the input selects a file.
    keys(&mut ed, "SPC b l");
    assert_eq!(ed.current_buffer(), notes);
    let before = view(&ed);
    assert_eq!(keys(&mut ed, "SPC ."), ran("find-file"));
    assert_eq!(
        ed.window_buffer(window),
        Some(notes),
        "the directory: nothing"
    );
    type_str(&mut ed, "Make");
    let make = ed
        .find_file_buffer("/home/me/proj/Makefile")
        .expect("read for the preview");
    assert_eq!(ed.window_buffer(window), Some(make));
    keys(&mut ed, "C-g");
    assert_eq!(view(&ed), before);
    assert_eq!(ed.find_file_buffer("/home/me/proj/Makefile"), None);
}

// ----- imenu -----------------------------------------------------------------------------------

#[test]
fn imenu_lists_the_definitions_previews_them_and_goes_to_the_one_chosen() {
    let (mut ed, _, _) = editor();
    for (key, layer) in [("SPC s i", EVIL_LEADER_LAYER), ("M-g i", GLOBAL_LAYER)] {
        let described = ed.describe_key(&key.parse().unwrap()).expect(key);
        assert_eq!(described.command, "imenu");
        assert_eq!(described.layer, layer);
        assert_eq!(described.spec.unwrap().effect, Effect::Local);
    }
    let defs = ed.open_file("/home/me/proj/src/defs.rs").unwrap();
    let line = |n: usize| ed.buffer(defs).unwrap().line_start(n);
    let (helper, new) = (line(8), line(3));

    assert_eq!(keys(&mut ed, "SPC s i"), ran("imenu"));
    settle(&mut ed);
    assert_eq!(
        shown(&ed),
        [
            "struct Item",
            "impl Item",
            "impl Item / fn new",
            "fn helper"
        ]
    );
    type_str(&mut ed, "item new");
    settle(&mut ed);
    assert_eq!(shown(&ed), ["impl Item / fn new"]);
    assert_eq!(ed.buffer(defs).unwrap().point(), new, "previewed");
    keys(&mut ed, "C-g");
    assert_eq!(ed.point(), 0);

    keys(&mut ed, "SPC s i");
    type_str(&mut ed, "help");
    settle(&mut ed);
    keys(&mut ed, "RET");
    assert_eq!(ed.current_buffer(), defs);
    assert_eq!(ed.point(), helper);
    assert!(!ed.buffer_modified(defs));

    // A file of a language without rules has nothing to list.
    ed.open_file("/home/me/proj/notes.txt").unwrap();
    assert_eq!(keys(&mut ed, "SPC s i"), ran("imenu"));
    assert!(ed.minibuffer().is_none());
    assert_eq!(
        ed.message(),
        Some("No definitions to list in this kind of buffer")
    );
}

#[test]
fn imenu_says_when_a_file_has_no_definitions() {
    let (mut ed, fs, _) = editor();
    fs.add_file("/home/me/proj/empty.rs", "// nothing\n");
    ed.open_file("/home/me/proj/empty.rs").unwrap();
    keys(&mut ed, "SPC s i");
    settle(&mut ed);
    assert!(shown(&ed).is_empty());
    let progress = ed.minibuffer().unwrap().progress().unwrap();
    assert_eq!(progress.note.as_deref(), Some(NO_DEFINITIONS));
}

fn el(name: &str, children: Vec<NodeSpec>) -> NodeSpec {
    NodeSpec::Element {
        name: name.to_owned(),
        attrs: Vec::new(),
        children,
    }
}

fn text(content: &str) -> NodeSpec {
    NodeSpec::Text(content.to_owned())
}

#[test]
fn imenu_on_a_page_lists_its_headings() {
    let (mut ed, _, _) = editor();
    let page = ed.create_buffer("page");
    let body = el(
        "body",
        vec![
            el("h1", vec![text("Guide")]),
            el("p", vec![text("Intro.")]),
            el("h2", vec![text("Install")]),
            el("p", vec![text("Run it.")]),
            el("h1", vec![text("Use")]),
        ],
    );
    ed.attach_document(page, &body).unwrap();
    ed.switch_to_buffer(page).unwrap();
    keys(&mut ed, "SPC s i");
    settle(&mut ed);
    assert_eq!(shown(&ed), ["Guide", "Guide / Install", "Use"]);
    type_str(&mut ed, "inst");
    settle(&mut ed);
    keys(&mut ed, "RET");
    assert_eq!(ed.current_buffer(), page);
    let at = ed.text().find("Install").unwrap();
    assert_eq!(ed.point(), at);
}

// ----- embark ----------------------------------------------------------------------------------

// spec: input/minibuffer#R62
#[test]
fn the_actions_are_keys_after_c_dot_in_the_minibuffer() {
    let (ed, _, _) = editor();
    for (key, command) in [
        ("C-. o", "embark-other-window"),
        ("C-. w", "embark-copy"),
        ("C-. k", "embark-kill-buffer"),
        ("C-. E", "embark-export"),
        ("C-c C-e", "embark-export"),
        ("C-;", "exit-minibuffer"),
    ] {
        let bindings = ed.layer_bindings(MINIBUFFER_LAYER).unwrap();
        assert!(
            bindings
                .iter()
                .any(|(k, c)| k.to_string() == key && c == command),
            "{key}"
        );
    }
    assert_eq!(
        ed.prefix_label(MINIBUFFER_LAYER, &"C-.".parse().unwrap()),
        Some("Act")
    );
}

// spec: input/minibuffer#R62
#[test]
fn a_file_is_copied_or_opened_in_another_window() {
    let (mut ed, _, _) = editor();
    let notes = ed.open_file("/home/me/proj/notes.txt").unwrap();

    keys(&mut ed, "SPC SPC");
    type_str(&mut ed, "lib");
    settle(&mut ed);
    assert_eq!(keys(&mut ed, "C-. w"), ran("embark-copy"));
    assert!(ed.minibuffer().is_none());
    assert_eq!(ed.kill_ring().last().unwrap(), "/home/me/proj/src/lib.rs");
    assert_eq!(ed.current_buffer(), notes);
    assert_eq!(ed.find_file_buffer("/home/me/proj/src/lib.rs"), None);

    keys(&mut ed, "SPC SPC");
    type_str(&mut ed, "lib");
    settle(&mut ed);
    assert_eq!(keys(&mut ed, "C-. o"), ran("embark-other-window"));
    assert!(ed.minibuffer().is_none());
    assert_eq!(ed.window_count(), 2);
    assert_eq!(
        file_of(&ed, ed.current_buffer()).as_deref(),
        Some("/home/me/proj/src/lib.rs")
    );
    let others: Vec<_> = ed
        .windows()
        .into_iter()
        .filter(|w| *w != ed.selected_window())
        .collect();
    assert_eq!(ed.window_buffer(others[0]), Some(notes));
    ed.check_window_invariants().unwrap();

    // A file from find-file, and an action that is not for the candidate.
    keys(&mut ed, "SPC .");
    clear(&mut ed);
    type_str(&mut ed, "~/proj/Make");
    keys(&mut ed, "C-. w");
    assert_eq!(ed.kill_ring().last().unwrap(), "/home/me/proj/Makefile");
    keys(&mut ed, "SPC .");
    clear(&mut ed);
    type_str(&mut ed, "~/proj/Make");
    assert!(matches!(keys(&mut ed, "C-. k"), KeyOutcome::Failed { .. }));
    assert!(ed.minibuffer().is_some(), "a refused action stays");
    keys(&mut ed, "C-g");
}

// spec: input/minibuffer#R62
#[test]
fn a_buffer_is_killed_from_the_buffer_switcher() {
    let (mut ed, _, _) = editor();
    let lib = ed.open_file("/home/me/proj/src/lib.rs").unwrap();
    ed.open_file("/home/me/proj/notes.txt").unwrap();
    keys(&mut ed, "SPC ,");
    type_str(&mut ed, "lib.rs");
    assert_eq!(keys(&mut ed, "C-. k"), ran("embark-kill-buffer"));
    assert!(ed.minibuffer().is_none());
    assert!(ed.buffer(lib).is_none());
    ed.check_window_invariants().unwrap();
}

// spec: input/minibuffer#R60, input/minibuffer#R61
#[test]
fn search_results_are_exported_to_a_buffer_where_ret_goes_to_each() {
    let (mut ed, _, _) = editor();
    let notes = ed.open_file("/home/me/proj/notes.txt").unwrap();
    keys(&mut ed, "SPC ?");
    type_str(&mut ed, "helper");
    settle(&mut ed);
    assert_eq!(keys(&mut ed, "C-. E"), ran("embark-export"));
    assert!(ed.minibuffer().is_none());
    let export = ed.current_buffer();
    assert_eq!(ed.buffer_name(export), Some("*Embark Export: helper*"));
    // Each match as `file:line:` and its line as the file has it, as grep prints them.
    assert_eq!(
        ed.text(),
        "Search proj helper\n\
         src/main.rs:2:    helper();\n\
         src/lib.rs:1:pub fn helper() {}\n\
         src/lib.rs:2:// helper again\n"
    );
    assert!(ed.context_layers(export).iter().any(|l| l == EXPORT_LAYER));
    // The preview's buffers are gone; the list is not a file and cannot be edited.
    assert_eq!(ed.find_file_buffer("/home/me/proj/src/main.rs"), None);
    assert!(ed.buffer_file(export).is_none());
    keys(&mut ed, "x");
    assert_eq!(ed.text().lines().count(), 4);

    // RET on a match opens it in another window at the match.
    let third = ed.buffer(export).unwrap().line_start(2);
    ed.set_point(export, third).unwrap();
    assert_eq!(keys(&mut ed, "RET"), ran("export-goto"));
    assert_eq!(ed.window_count(), 2);
    assert_eq!(
        file_of(&ed, ed.current_buffer()).as_deref(),
        Some("/home/me/proj/src/lib.rs")
    );
    assert_eq!(ed.point(), 7);
    ed.check_window_invariants().unwrap();
    let _ = notes;

    // Lines are exported as the prompt matched them, and lead to the line.
    let lines = ed.open_file("/home/me/proj/notes.txt").unwrap();
    keys(&mut ed, "SPC s s");
    type_str(&mut ed, "a");
    settle(&mut ed);
    keys(&mut ed, "C-. E");
    assert_eq!(ed.text(), "Go to line a\n1:alpha\n2:beta\n3:gamma\n");
    let export = ed.current_buffer();
    let last = ed.buffer(export).unwrap().line_start(3);
    ed.set_point(export, last).unwrap();
    keys(&mut ed, "RET");
    assert_eq!(ed.current_buffer(), lines);
    assert_eq!(ed.point(), "alpha\nbeta\n".len());

    // Nothing to export is refused, and the prompt stays.
    keys(&mut ed, "SPC s s");
    type_str(&mut ed, "zzzz");
    settle(&mut ed);
    assert!(matches!(
        keys(&mut ed, "C-c C-e"),
        KeyOutcome::Failed { .. }
    ));
    assert!(ed.minibuffer().is_some());
    keys(&mut ed, "C-g");
}

// spec: input/minibuffer#R60, input/minibuffer#R61
#[test]
fn c_c_c_e_exports_a_files_prompt_as_it_shows_it_and_ret_visits_a_file() {
    let (mut ed, _, _) = editor();
    keys(&mut ed, "SPC SPC");
    type_str(&mut ed, "rs");
    settle(&mut ed);
    let shown_now = shown(&ed);
    assert_eq!(keys(&mut ed, "C-c C-e"), ran("embark-export"));
    let export = ed.current_buffer();
    let lines: Vec<String> = ed.text().lines().skip(1).map(str::to_owned).collect();
    assert_eq!(
        lines, shown_now,
        "exactly what the prompt showed, in its order"
    );
    let second = ed.buffer(export).unwrap().line_start(2);
    ed.set_point(export, second).unwrap();
    assert_eq!(keys(&mut ed, "RET"), ran("export-goto"));
    assert_eq!(
        file_of(&ed, ed.current_buffer()).as_deref(),
        Some(format!("/home/me/proj/{}", shown_now[1]).as_str())
    );
}

// spec: input/minibuffer#R60, input/minibuffer#R61
#[test]
fn other_lists_export_too_and_ret_runs_the_prompts_action() {
    let (mut ed, _, _) = editor();
    let main = ed.open_file("/home/me/proj/src/main.rs").unwrap();
    // Buffers: RET switches.
    ed.open_file("/home/me/proj/notes.txt").unwrap();
    keys(&mut ed, "SPC ,");
    type_str(&mut ed, "main");
    keys(&mut ed, "C-c C-e");
    let export = ed.current_buffer();
    assert_eq!(ed.text(), "Switch to buffer main\nmain.rs\n");
    let line = ed.buffer(export).unwrap().line_start(1);
    ed.set_point(export, line).unwrap();
    keys(&mut ed, "RET");
    assert_eq!(ed.current_buffer(), main);
    // Commands: RET runs M-x's action, the command.
    keys(&mut ed, "M-x");
    type_str(&mut ed, "end-of-buffer");
    keys(&mut ed, "C-c C-e");
    let export = ed.current_buffer();
    assert!(
        ed.text().starts_with("M-x end-of-buffer\nend-of-buffer\n"),
        "{}",
        ed.text()
    );
    let line = ed.buffer(export).unwrap().line_start(1);
    ed.set_point(export, line).unwrap();
    assert_eq!(keys(&mut ed, "RET"), ran("end-of-buffer"));
    assert_eq!(ed.point(), ed.buffer(export).unwrap().len_chars());
}

// spec: input/minibuffer#R60, input/minibuffer#R61
#[test]
fn g_r_runs_an_exported_search_again() {
    let (mut ed, fs, processes) = editor();
    keys(&mut ed, "SPC ?");
    type_str(&mut ed, "helper");
    settle(&mut ed);
    keys(&mut ed, "C-c C-e");
    let export = ed.current_buffer();
    assert_eq!(ed.text().lines().count(), 4);
    // The files change, and the search finds something else now.
    fs.add_file("/home/me/proj/src/lib.rs", "pub fn helper() {}\n");
    processes.program("rg", |command| {
        assert_eq!(
            command.args[command.args.len() - 2],
            "helper",
            "the same input"
        );
        FakeRun::prints("./src/lib.rs\x001:8:pub fn helper() {}\n")
    });
    assert_eq!(keys(&mut ed, "g r"), ran("export-refresh"));
    let started = Instant::now();
    while ed.text().lines().count() != 2 {
        assert!(started.elapsed() < Duration::from_secs(30), "timed out");
        std::thread::sleep(Duration::from_millis(1));
        ed.poll_background();
    }
    assert_eq!(ed.current_buffer(), export);
    assert_eq!(
        ed.text(),
        "Search proj helper\nsrc/lib.rs:1:pub fn helper() {}\n"
    );
    let line = ed.buffer(export).unwrap().line_start(1);
    ed.set_point(export, line).unwrap();
    keys(&mut ed, "RET");
    assert_eq!(
        file_of(&ed, ed.current_buffer()).as_deref(),
        Some("/home/me/proj/src/lib.rs")
    );
    // A list that is not a search is not run again.
    keys(&mut ed, "SPC s s");
    type_str(&mut ed, "helper");
    settle(&mut ed);
    keys(&mut ed, "C-c C-e");
    assert!(matches!(keys(&mut ed, "g r"), KeyOutcome::Failed { .. }));
}

// spec: input/minibuffer#R62
#[test]
fn a_project_file_can_be_opened_in_another_window() {
    let (mut ed, _, _) = editor();
    let notes = ed.open_file("/home/me/proj/notes.txt").unwrap();
    assert_eq!(
        keys(&mut ed, "SPC S-SPC"),
        ran("project-find-file-other-window")
    );
    type_str(&mut ed, "lib");
    settle(&mut ed);
    keys(&mut ed, "RET");
    assert_eq!(ed.window_count(), 2);
    assert_eq!(
        file_of(&ed, ed.current_buffer()).as_deref(),
        Some("/home/me/proj/src/lib.rs")
    );
    let other = ed
        .windows()
        .into_iter()
        .find(|w| *w != ed.selected_window())
        .unwrap();
    assert_eq!(ed.window_buffer(other), Some(notes));
    ed.check_window_invariants().unwrap();
}

// spec: input/minibuffer#R62
#[test]
fn a_file_is_deleted_after_a_yes_and_renamed_with_its_buffer() {
    let (mut ed, fs, _) = editor();
    ed.open_file("/home/me/proj/notes.txt").unwrap();
    keys(&mut ed, "SPC SPC");
    type_str(&mut ed, "make");
    settle(&mut ed);
    assert_eq!(keys(&mut ed, "C-. d"), ran("embark-delete-file"));
    assert_eq!(
        ed.minibuffer().unwrap().prompt(),
        "Delete ~/proj/Makefile? (yes or no) "
    );
    type_str(&mut ed, "yes");
    keys(&mut ed, "RET");
    assert!(fs.file("/home/me/proj/Makefile").is_none());
    assert_eq!(ed.find_file_buffer("/home/me/proj/Makefile"), None);

    let lib = ed.open_file("/home/me/proj/src/lib.rs").unwrap();
    ed.open_file("/home/me/proj/notes.txt").unwrap();
    keys(&mut ed, "SPC SPC");
    type_str(&mut ed, "lib");
    settle(&mut ed);
    assert_eq!(keys(&mut ed, "C-. r"), ran("embark-rename-file"));
    // The new name is read as a file name: it completes and is annotated.
    assert_eq!(
        ed.minibuffer().unwrap().category().map(|c| c.name()),
        Some("file")
    );
    clear(&mut ed);
    type_str(&mut ed, "~/proj/src/core.rs");
    keys(&mut ed, "RET");
    assert!(fs.file("/home/me/proj/src/lib.rs").is_none());
    assert_eq!(
        fs.file("/home/me/proj/src/core.rs").as_deref(),
        Some(LIB_RS.as_bytes())
    );
    assert_eq!(
        file_of(&ed, lib).as_deref(),
        Some("/home/me/proj/src/core.rs")
    );
    // Not for a buffer.
    keys(&mut ed, "SPC ,");
    type_str(&mut ed, "notes");
    assert!(matches!(keys(&mut ed, "C-. d"), KeyOutcome::Failed { .. }));
    keys(&mut ed, "C-g");
}

/// The exported candidates of a prompt another principal opened run its action for that
/// principal, never for the owner whose RET picks the line (minibuffer R101, D-M4).
// spec: input/minibuffer#R101, security/principals#R25
#[test]
fn an_exported_line_of_anothers_prompt_runs_its_action_for_the_opener() {
    use edom_core::{AfterPrompt, Candidate, Prompt};
    let (mut ed, _, _) = editor();
    let ran_for: Arc<std::sync::Mutex<Option<Option<String>>>> = Arc::default();
    let record = ran_for.clone();
    let prompt = Prompt::call("Pick: ", move |ed, _| {
        *record.lock().unwrap() = Some(ed.principal().guarded_name());
        Ok(AfterPrompt::Done)
    })
    .candidates(vec![Candidate::new("alpha"), Candidate::new("beta")]);
    ed.with_principal(Principal::named("pkg"), |ed| ed.prompt(prompt))
        .unwrap();
    assert_eq!(keys(&mut ed, "C-. E"), ran("embark-export"));
    let export = ed.current_buffer();
    let line = ed.text().lines().position(|l| l.contains("alpha")).unwrap();
    let at = ed.buffer(export).unwrap().line_start(line);
    ed.set_point(export, at).unwrap();
    keys(&mut ed, "RET");
    assert_eq!(
        *ran_for.lock().unwrap(),
        Some(Some("pkg".to_owned())),
        "the action ran for the owner"
    );
}

/// The exported candidates of a prompt opened in a chain (P's, while P ran for Q) run its
/// action in that chain, held to Q as well as P, as answering it would
/// (spec/security/principals.md#R88, D55).
// spec: security/principals#R88, input/minibuffer#R101
#[test]
fn an_exported_line_of_a_prompt_opened_in_a_chain_runs_in_that_chain() {
    use edom_core::{AfterPrompt, Candidate, Prompt};
    let (mut ed, _, _) = editor();
    let ran_in: Arc<std::sync::Mutex<Option<Vec<String>>>> = Arc::default();
    let record = ran_in.clone();
    let prompt = Prompt::call("Pick: ", move |ed, _| {
        *record.lock().unwrap() = Some(ed.request().chain);
        Ok(AfterPrompt::Done)
    })
    .candidates(vec![Candidate::new("alpha"), Candidate::new("beta")]);
    ed.with_chain(Principal::named("pkg"), vec!["q".to_owned()], |ed| {
        ed.prompt(prompt)
    })
    .unwrap();
    assert_eq!(keys(&mut ed, "C-. E"), ran("embark-export"));
    let export = ed.current_buffer();
    let line = ed.text().lines().position(|l| l.contains("alpha")).unwrap();
    let at = ed.buffer(export).unwrap().line_start(line);
    ed.set_point(export, at).unwrap();
    keys(&mut ed, "RET");
    let chain = ran_in.lock().unwrap().clone().expect("the action ran");
    assert!(
        chain.iter().any(|link| link == "q"),
        "the action ran outside Q's chain: {chain:?}"
    );
}
