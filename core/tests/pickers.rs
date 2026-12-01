//! The pickers driven through `Editor::handle_key`: a project's files, searches across them,
//! a buffer's lines, recent files and projects. The file system is in memory and `rg` is a
//! scripted program, except where a test says it uses the real ones.
//!
//! The measurements at the end are ignored; run them with
//! `cargo test --release -p edom-core --test all -- --ignored --nocapture --test-threads=1 pickers::`.

use edom_example_config as example_config;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_core::evil::EVIL_LEADER_LAYER;
use edom_core::{
    take_work, BufferId, Candidate, Editor, Effect, FakeRun, KeyChord, KeyOutcome, KeySeq, MemFs,
    MemProcesses, ProcessCommand, ProcessErrorKind, ProcessRunner, Prompt, RealProcesses,
    SavedSession, GLOBAL_LAYER, PICKER_LIMIT, RECENT_FILES_MAX, SEARCH_DEBOUNCE, SEARCH_MIN_INPUT,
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

/// What the prompt offers, best first.
fn shown(ed: &Editor) -> Vec<String> {
    let minibuffer = ed.minibuffer().expect("a prompt is open");
    (0..minibuffer.matches().len())
        .map(|i| minibuffer.matched(i).unwrap().text.clone())
        .collect()
}

/// `(matched, total, running)` of the open picker.
fn counts(ed: &Editor) -> (usize, usize, bool) {
    let progress = ed.minibuffer().unwrap().progress().expect("a picker");
    (progress.matched, progress.total, progress.running)
}

fn note(ed: &Editor) -> Option<String> {
    ed.minibuffer().unwrap().progress().unwrap().note.clone()
}

/// Apply background work until `done`, as a host does when the waker fires.
fn wait_until(ed: &mut Editor, what: &str, done: impl Fn(&Editor) -> bool) {
    let started = Instant::now();
    loop {
        ed.poll_background();
        if done(ed) {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Empty the prompt's input.
fn clear(ed: &mut Editor) {
    let minibuffer = ed.minibuffer_buffer().expect("a prompt was opened");
    while ed.buffer(minibuffer).unwrap().len_chars() > 0 {
        keys(ed, "DEL");
    }
}

/// Wait until the open picker shows all there is for its input.
fn settle(ed: &mut Editor) {
    wait_until(ed, "the picker to settle", Editor::picker_settled);
}

const MAIN_RS: &str = "fn main() {\n    helper();\n}\n";
const LIB_RS: &str = "pub fn helper() {}\n// helper again\n";

/// An editor with evil on over an in-memory file system and scripted programs. The working
/// directory is the project `/home/me/proj`, a git repository.
fn editor() -> (Editor, Arc<MemFs>, Arc<MemProcesses>) {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me/proj");
    fs.add_dir("/home/me/proj/.git");
    fs.add_file("/home/me/proj/notes.txt", "alpha\nbeta\ngamma\n");
    fs.add_file("/home/me/proj/Makefile", "all:\n");
    fs.add_file("/home/me/proj/src/main.rs", MAIN_RS);
    fs.add_file("/home/me/proj/src/lib.rs", LIB_RS);
    let processes = Arc::new(MemProcesses::new());
    let mut ed = example_config::editor();
    ed.set_file_system(fs.clone());
    ed.set_process_runner(processes.clone());
    ed.set_evil(true);
    (ed, fs, processes)
}

/// An `rg` that lists `files` for `--files` and prints `matches` for a search.
fn fake_rg(processes: &MemProcesses, files: &'static str, matches: &'static str) {
    processes.program("rg", move |command| {
        if command.args.first().map(String::as_str) == Some("--files") {
            FakeRun::prints(files)
        } else {
            FakeRun::prints(matches)
        }
    });
}

const FILES: &str = "src/main.rs\nnotes.txt\nsrc/lib.rs\nMakefile\n";
const MATCHES: &str = "./src/main.rs\x002:5:    helper();\n\
                       ./src/lib.rs\x001:8:pub fn helper() {}\n\
                       ./src/lib.rs\x002:4:// helper again\n";

/// The pattern a search was started with: the argument before the directory.
fn pattern(command: &ProcessCommand) -> &str {
    &command.args[command.args.len() - 2]
}

fn file_of(ed: &Editor, buffer: BufferId) -> Option<String> {
    ed.buffer_file(buffer).map(|p| p.display().to_string())
}

// ----- projects --------------------------------------------------------------------------------

#[test]
fn a_project_is_the_nearest_jj_or_git_directory_or_else_a_marker() {
    let (mut ed, fs, _) = editor();
    fs.add_dir("/work/jj/.jj");
    fs.add_dir("/work/jj/.git");
    fs.add_file("/work/jj/crates/a/Cargo.toml", "");
    fs.add_file("/work/jj/crates/a/src/lib.rs", "");
    fs.add_file("/work/flake/flake.nix", "");
    fs.add_file("/work/flake/pkg/deep/x.nix", "");
    fs.add_file("/work/loose/dir/readme.txt", "");

    assert_eq!(
        ed.project_of("/work/jj/crates/a/src"),
        Some("/work/jj".into())
    );
    assert_eq!(
        ed.project_of("/work/flake/pkg/deep"),
        Some("/work/flake".into())
    );
    assert_eq!(ed.project_of("/work/loose/dir"), None);

    // A buffer without a file is in the project of the working directory.
    let scratch = ed.current_buffer();
    assert_eq!(ed.project_root(scratch), Path::new("/home/me/proj"));
    assert!(ed.known_projects().is_empty(), "nothing was opened yet");

    // Opening a file makes its project known; a file in no project is in its directory.
    let lib = ed.open_file("/work/jj/crates/a/src/lib.rs").unwrap();
    assert_eq!(ed.project_root(lib), Path::new("/work/jj"));
    let loose = ed.open_file("/work/loose/dir/readme.txt").unwrap();
    assert_eq!(ed.project_root(loose), Path::new("/work/loose/dir"));
    ed.open_file("/work/flake/pkg/deep/x.nix").unwrap();
    assert_eq!(
        ed.known_projects(),
        [Path::new("/work/flake"), Path::new("/work/jj")]
    );

    // Without a working directory in a project, a fileless buffer uses the directory.
    fs.set_current_dir("/work/loose");
    assert_eq!(ed.project_root(scratch), Path::new("/work/loose"));
}

#[test]
fn the_commands_have_their_keys_docs_and_effect_classes() {
    let (mut ed, _, _) = editor();
    for (key, command, effect) in [
        ("SPC SPC", "project-find-file", Effect::External),
        ("SPC p f", "project-find-file", Effect::External),
        ("SPC ?", "project-search", Effect::External),
        ("SPC s p", "project-search", Effect::External),
        ("SPC s d", "search-directory", Effect::External),
        ("SPC s s", "search-lines", Effect::Local),
        ("SPC s l", "search-lines", Effect::Local),
        ("SPC f r", "recent-files", Effect::External),
        ("SPC p p", "project-switch", Effect::External),
        ("SPC TAB p", "project-workspace", Effect::External),
    ] {
        let described = ed.describe_key(&key.parse().unwrap()).expect(key);
        assert_eq!(described.command, command, "{key}");
        assert_eq!(described.layer, EVIL_LEADER_LAYER, "{key}");
        let spec = described.spec.expect("the command is defined");
        assert_eq!(spec.effect, effect, "{key}");
        assert!(spec.source.file.ends_with("pickers/mod.rs"), "{spec:?}");
        assert!(!spec.doc.is_empty());
    }
    // The groups have the names the owner's configuration gives them.
    for (key, label) in [
        ("SPC s", "search"),
        ("SPC p", "Project"),
        ("SPC f", "File Management"),
    ] {
        assert_eq!(
            ed.prefix_label(EVIL_LEADER_LAYER, &key.parse().unwrap()),
            Some(label)
        );
    }
    // With evil off the Emacs-style keys do the same.
    ed.set_evil(false);
    for (key, command) in [
        ("C-x p f", "project-find-file"),
        ("C-x p g", "project-search"),
        ("M-s r", "project-search"),
        // consult-find in the owner's configuration (keys.md).
        ("M-s d", "project-find-file"),
        ("M-s l", "search-lines"),
        ("C-x C-r", "recent-files"),
        ("C-x p p", "project-switch"),
        ("C-x p w", "project-workspace"),
    ] {
        let described = ed.describe_key(&key.parse().unwrap()).expect(key);
        assert_eq!(described.command, command, "{key}");
        assert_eq!(described.layer, GLOBAL_LAYER, "{key}");
    }
}

// ----- the file finder -------------------------------------------------------------------------

#[test]
fn the_file_finder_lists_the_project_through_rg_and_opens_what_is_chosen() {
    let (mut ed, _, processes) = editor();
    fake_rg(&processes, FILES, "");
    let scratch = ed.current_buffer();

    assert_eq!(keys(&mut ed, "SPC SPC"), ran("project-find-file"));
    assert_eq!(ed.minibuffer().unwrap().prompt(), "Find file in proj: ");
    settle(&mut ed);
    assert_eq!(
        processes.spawned(),
        [ProcessCommand::new("rg")
            .arg("--files")
            .dir("/home/me/proj")]
    );
    // Relative to the project, in a fixed order whatever order rg found them in.
    assert_eq!(
        shown(&ed),
        ["Makefile", "notes.txt", "src/lib.rs", "src/main.rs"]
    );
    assert_eq!(counts(&ed), (4, 4, false));
    assert_eq!(ed.minibuffer().unwrap().selected(), Some(0));

    // Matching is the minibuffer's: components in any order, ignoring case.
    type_str(&mut ed, "RS src");
    settle(&mut ed);
    assert_eq!(shown(&ed), ["src/lib.rs", "src/main.rs"]);
    assert_eq!(counts(&ed), (2, 4, false));
    type_str(&mut ed, " ma");
    settle(&mut ed);
    assert_eq!(shown(&ed), ["src/main.rs"]);
    assert_eq!(processes.spawned().len(), 1, "typing does not list again");

    // Nothing matches: RET stays in the prompt.
    type_str(&mut ed, "zzz");
    settle(&mut ed);
    assert_eq!(counts(&ed), (0, 4, false));
    keys(&mut ed, "RET");
    assert!(ed.minibuffer().is_some());
    assert_eq!(ed.message(), Some("No match"));
    keys(&mut ed, "DEL DEL DEL");
    settle(&mut ed);

    keys(&mut ed, "RET");
    assert!(ed.minibuffer().is_none());
    let main = ed.current_buffer();
    assert_ne!(main, scratch);
    assert_eq!(
        file_of(&ed, main).as_deref(),
        Some("/home/me/proj/src/main.rs")
    );
    assert_eq!(ed.text(), MAIN_RS);
    assert_eq!(ed.recent_files(), [Path::new("/home/me/proj/src/main.rs")]);
    assert_eq!(ed.known_projects(), [Path::new("/home/me/proj")]);
    assert_eq!(processes.running(), 0);
    ed.check_window_invariants().unwrap();

    // From a file, the project is the file's.
    keys(&mut ed, "SPC p f");
    settle(&mut ed);
    assert_eq!(shown(&ed).len(), 4);
    keys(&mut ed, "C-g");
    assert!(ed.minibuffer().is_none());
    assert_eq!(ed.current_buffer(), main);
}

/// rg's files arrive in pieces, in whatever order it found them: the selection stays on
/// the first (best) candidate as they come, so RET before they all came takes the first,
/// not the file that happened to come first. A selection moved down keeps its candidate.
#[test]
fn the_first_candidate_stays_selected_while_files_arrive() {
    let (mut ed, _, processes) = editor();
    processes.program("rg", |_| {
        FakeRun::prints(FILES)
            .in_chunks_of(1)
            .slowly(Duration::from_millis(20))
    });
    keys(&mut ed, "SPC SPC");
    wait_until(&mut ed, "the first file", |ed| shown(ed).len() == 1);
    assert_eq!(shown(&ed), ["src/main.rs"]);
    assert_eq!(ed.minibuffer().unwrap().selected(), Some(0));
    settle(&mut ed);
    assert_eq!(shown(&ed)[0], "Makefile");
    assert_eq!(ed.minibuffer().unwrap().selected(), Some(0));
    keys(&mut ed, "C-g");
}

#[test]
fn cancelling_a_listing_kills_rg() {
    let (mut ed, _, processes) = editor();
    processes.program("rg", |_| FakeRun::prints("a\nb\n").held());
    keys(&mut ed, "SPC SPC");
    wait_until(&mut ed, "the first files", |ed| shown(ed).len() == 2);
    assert_eq!(counts(&ed), (2, 2, true), "rg has not ended");
    assert_eq!(processes.running(), 1);
    keys(&mut ed, "C-g");
    assert_eq!(
        (processes.kills(), processes.running()),
        (1, 0),
        "killed by the key that closed the prompt"
    );
    assert!(!ed.poll_background());
}

#[test]
fn without_rg_the_directory_is_walked_and_a_search_says_what_it_needs() {
    let (mut ed, fs, processes) = editor();
    fs.add_file("/home/me/proj/.git/HEAD", "ref");
    fs.add_file("/home/me/proj/.jj/repo/store", "");
    fs.add_file("/home/me/proj/target/debug/edom", "");
    fs.add_file("/home/me/proj/web/node_modules/left-pad/index.js", "");
    fs.add_file("/home/me/proj/web/app.js", "");
    fs.add_file("/home/me/proj/.envrc", "use flake");

    keys(&mut ed, "SPC SPC");
    settle(&mut ed);
    // The version control directories and the build directories are left out; ignore
    // files are not read, and hidden files are listed.
    assert_eq!(
        shown(&ed),
        [
            ".envrc",
            "Makefile",
            "notes.txt",
            "src/lib.rs",
            "src/main.rs",
            "web/app.js"
        ]
    );
    assert_eq!(counts(&ed), (6, 6, false));
    assert!(processes.spawned().is_empty());
    type_str(&mut ed, "app");
    settle(&mut ed);
    keys(&mut ed, "RET");
    assert_eq!(
        file_of(&ed, ed.current_buffer()).as_deref(),
        Some("/home/me/proj/web/app.js")
    );

    keys(&mut ed, "SPC ?");
    type_str(&mut ed, "helper");
    settle(&mut ed);
    assert_eq!(counts(&ed), (0, 0, false));
    assert_eq!(
        note(&ed).as_deref(),
        Some("Searching needs ripgrep: there is no rg on PATH")
    );
    keys(&mut ed, "C-g");
}

#[test]
fn a_listing_that_fails_says_why() {
    let (mut ed, _, processes) = editor();
    processes.program("rg", |_| {
        FakeRun::fails(2, "rg: ./x: Permission denied (os error 13)\n")
    });
    keys(&mut ed, "SPC SPC");
    settle(&mut ed);
    assert_eq!(
        note(&ed).as_deref(),
        Some("rg: ./x: Permission denied (os error 13)")
    );
    keys(&mut ed, "C-g");

    // A program that may not be run at all.
    processes.deny(true);
    keys(&mut ed, "SPC SPC");
    settle(&mut ed);
    assert_eq!(note(&ed).as_deref(), Some("Running rg is not allowed"));
    keys(&mut ed, "C-g");
}

// ----- searching -------------------------------------------------------------------------------

// spec: input/minibuffer#R34
#[test]
fn typing_kills_the_running_search_and_starts_the_next_after_the_debounce() {
    let (mut ed, _, processes) = editor();
    // A search that never ends by itself.
    processes.program("rg", |command| {
        FakeRun::prints(format!("./notes.txt\x001:1:{}\n", pattern(command))).held()
    });
    let debounce = Duration::from_millis(400);
    ed.set_search_debounce(debounce);

    keys(&mut ed, "SPC ?");
    assert_eq!(ed.minibuffer().unwrap().prompt(), "Search proj: ");
    settle(&mut ed);
    assert_eq!(
        note(&ed),
        Some(format!("Type {SEARCH_MIN_INPUT} characters to search"))
    );
    assert!(processes.spawned().is_empty());

    // Three keys in a row are one search, for the input as it is when it is left alone.
    let typed = Instant::now();
    type_str(&mut ed, "alp");
    wait_until(&mut ed, "the first match", |ed| !shown(ed).is_empty());
    assert!(typed.elapsed() >= debounce, "debounced");
    let spawned = processes.spawned();
    assert_eq!(spawned.len(), 1);
    assert_eq!(pattern(&spawned[0]), "alp");
    assert_eq!(spawned[0].dir.as_deref(), Some(Path::new("/home/me/proj")));
    assert_eq!(spawned[0].args.last().map(String::as_str), Some("./"));
    assert_eq!(shown(&ed), ["notes.txt:1: alp"]);
    assert_eq!(counts(&ed), (1, 1, true), "the search is still running");
    assert_eq!(processes.running(), 1);

    // The next key kills it at once; the new search starts when the debounce has passed.
    type_str(&mut ed, "h");
    assert_eq!((processes.kills(), processes.running()), (1, 0));
    assert_eq!(processes.spawned().len(), 1, "not started yet");
    type_str(&mut ed, "a");
    wait_until(&mut ed, "the second search", |ed| {
        shown(ed) == ["notes.txt:1: alpha"]
    });
    let spawned = processes.spawned();
    assert_eq!(spawned.len(), 2, "alph was never searched for");
    assert_eq!(pattern(&spawned[1]), "alpha");
    assert_eq!((processes.kills(), processes.running()), (1, 1));

    // Leaving the prompt kills the search that is running.
    keys(&mut ed, "C-g");
    assert_eq!((processes.kills(), processes.running()), (2, 0));

    // An input that is too short again stops the search and runs none.
    keys(&mut ed, "SPC s p");
    type_str(&mut ed, "bet");
    wait_until(&mut ed, "a match", |ed| !shown(ed).is_empty());
    keys(&mut ed, "DEL");
    settle(&mut ed);
    assert_eq!(counts(&ed), (0, 0, false));
    assert_eq!(processes.spawned().len(), 3);
    assert_eq!((processes.kills(), processes.running()), (3, 0));
    keys(&mut ed, "C-g");
}

#[test]
fn a_search_that_finds_nothing_or_cannot_run_says_so() {
    let (mut ed, _, processes) = editor();
    ed.set_search_debounce(Duration::ZERO);
    processes.program("rg", |command| match pattern(command) {
        "(((" => FakeRun::fails(
            2,
            "rg: regex parse error:\n    (((\n      ^\nerror: unclosed group\n",
        ),
        _ => FakeRun::fails(1, ""),
    });
    keys(&mut ed, "SPC ?");
    type_str(&mut ed, "nothing");
    settle(&mut ed);
    assert_eq!((counts(&ed), note(&ed)), ((0, 0, false), None));
    clear(&mut ed);
    type_str(&mut ed, "(((");
    settle(&mut ed);
    assert_eq!(note(&ed).as_deref(), Some("rg: unclosed group"));
    keys(&mut ed, "C-g");
}

#[test]
fn search_directory_searches_below_the_buffers_directory() {
    let (mut ed, _, processes) = editor();
    ed.set_search_debounce(Duration::ZERO);
    fake_rg(&processes, FILES, "./lib.rs\x002:4:// helper again\n");
    ed.open_file("/home/me/proj/src/main.rs").unwrap();
    assert_eq!(keys(&mut ed, "SPC s d"), ran("search-directory"));
    assert_eq!(ed.minibuffer().unwrap().prompt(), "Search src: ");
    type_str(&mut ed, "again");
    settle(&mut ed);
    assert_eq!(
        processes.spawned()[0].dir.as_deref(),
        Some(Path::new("/home/me/proj/src"))
    );
    assert_eq!(shown(&ed), ["lib.rs:2: // helper again"]);
    keys(&mut ed, "RET");
    assert_eq!(
        file_of(&ed, ed.current_buffer()).as_deref(),
        Some("/home/me/proj/src/lib.rs")
    );
    assert_eq!(ed.point(), LIB_RS.find("helper again").unwrap());
}

/// What `ed` shows and remembers, to compare before and after a prompt: its buffers (but
/// for the minibuffer), the order they were used in, and the selected window's buffer,
/// point and first line.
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

/// How many times `winner-undo` can go back.
fn window_history(ed: &mut Editor) -> usize {
    let mut steps = 0;
    while ed.winner_undo().is_ok() {
        steps += 1;
    }
    steps
}

// spec: input/minibuffer#R35
#[test]
fn a_preview_leaves_no_window_configuration_behind() {
    let scenario = |preview: bool| {
        let (mut ed, _, processes) = editor();
        ed.set_search_debounce(Duration::ZERO);
        fake_rg(&processes, FILES, MATCHES);
        ed.open_file("/home/me/proj/src/lib.rs").unwrap();
        keys(&mut ed, "l");
        ed.open_file("/home/me/proj/notes.txt").unwrap();
        keys(&mut ed, "l");
        if preview {
            keys(&mut ed, "SPC ?");
            type_str(&mut ed, "helper");
            settle(&mut ed);
            keys(&mut ed, "C-n C-n C-p");
            keys(&mut ed, "C-g");
        }
        keys(&mut ed, "l");
        window_history(&mut ed)
    };
    assert_eq!(scenario(false), 2);
    assert_eq!(scenario(true), 2);
}

// spec: input/minibuffer#R35
#[test]
fn moving_through_matches_previews_them_and_leaving_restores_what_was_shown() {
    let (mut ed, _, processes) = editor();
    ed.set_search_debounce(Duration::ZERO);
    fake_rg(&processes, FILES, MATCHES);
    // lib.rs is open but buried, with point somewhere; notes.txt is shown.
    let lib = ed.open_file("/home/me/proj/src/lib.rs").unwrap();
    ed.set_point(lib, 3).unwrap();
    let notes = ed.open_file("/home/me/proj/notes.txt").unwrap();
    ed.set_point(notes, 8).unwrap();
    let window = ed.selected_window();
    let before = view(&ed);
    let recent_files = ed.recent_files().to_vec();

    keys(&mut ed, "SPC ?");
    type_str(&mut ed, "helper");
    settle(&mut ed);
    assert_eq!(
        shown(&ed),
        [
            "src/main.rs:2: helper();",
            "src/lib.rs:1: pub fn helper() {}",
            "src/lib.rs:2: // helper again"
        ]
    );
    assert_eq!(counts(&ed), (3, 3, false));

    // The first match is shown in the window: a file no buffer visited, at the match.
    let main = ed
        .find_file_buffer("/home/me/proj/src/main.rs")
        .expect("visited for the preview");
    assert_eq!(ed.window_buffer(window), Some(main));
    assert_eq!(ed.main_buffer(), main);
    assert_eq!(
        ed.window_point(window),
        Some(MAIN_RS.find("helper").unwrap())
    );
    // The prompt still has the keys.
    assert_eq!(Some(ed.current_buffer()), ed.minibuffer_buffer());
    ed.check_window_invariants().unwrap();

    // The next match is in the buried buffer, the one after in the same buffer.
    keys(&mut ed, "C-n");
    assert_eq!(ed.window_buffer(window), Some(lib));
    assert_eq!(ed.window_point(window), Some(7));
    keys(&mut ed, "C-n");
    assert_eq!(ed.window_buffer(window), Some(lib));
    assert_eq!(
        ed.window_point(window),
        Some(LIB_RS.find("helper again").unwrap())
    );
    ed.check_window_invariants().unwrap();
    // In evil's normal state j and k move, and preview, too.
    keys(&mut ed, "ESC k k");
    assert_eq!(ed.window_buffer(window), Some(main));

    // Leaving puts everything back: the buffer shown, its point, the buried buffer's
    // point; the buffer made for the preview is gone; nothing was remembered.
    keys(&mut ed, "ESC");
    assert!(ed.minibuffer().is_none());
    assert_eq!(ed.current_buffer(), notes);
    assert_eq!(ed.point(), 8);
    assert_eq!(ed.buffer(lib).unwrap().point(), 3);
    assert_eq!(ed.find_file_buffer("/home/me/proj/src/main.rs"), None);
    assert_eq!(view(&ed), before);
    assert_eq!(ed.recent_files(), recent_files);
    ed.check_window_invariants().unwrap();
    assert_eq!(processes.running(), 0);

    // Accepting goes to the match for good, as if it had been opened from notes.txt.
    keys(&mut ed, "SPC ?");
    type_str(&mut ed, "helper");
    settle(&mut ed);
    keys(&mut ed, "C-n");
    assert_eq!(ed.window_buffer(window), Some(lib));
    assert_eq!(keys(&mut ed, "RET"), ran("exit-minibuffer"));
    assert_eq!(ed.current_buffer(), lib);
    assert_eq!(ed.point(), 7, "line 1, column 8");
    assert_eq!(ed.recent_buffers()[..2], [lib, notes]);
    assert_eq!(ed.last_buffer(), Some(notes));
    assert_eq!(
        ed.recent_files()[0],
        Path::new("/home/me/proj/src/lib.rs"),
        "opened for good"
    );
    assert_eq!(
        ed.find_file_buffer("/home/me/proj/src/main.rs"),
        None,
        "the other preview is gone"
    );
    assert_eq!(ed.buffer(notes).unwrap().point(), 8);
    ed.check_window_invariants().unwrap();

    // A match in a file nothing visited keeps the buffer the preview made.
    keys(&mut ed, "SPC ?");
    type_str(&mut ed, "helper");
    settle(&mut ed);
    keys(&mut ed, "RET");
    assert_eq!(
        file_of(&ed, ed.current_buffer()).as_deref(),
        Some("/home/me/proj/src/main.rs")
    );
    assert_eq!(ed.point(), MAIN_RS.find("helper").unwrap());
    ed.check_window_invariants().unwrap();
}

// spec: input/minibuffer#R35
#[test]
fn a_match_in_a_file_too_large_to_preview_is_still_opened() {
    let (mut ed, fs, processes) = editor();
    ed.set_search_debounce(Duration::ZERO);
    let mut big = "x\n".repeat(600_000);
    big.push_str("needle\n");
    fs.add_file("/home/me/proj/big.txt", &big);
    fake_rg(&processes, "", "./big.txt\x00600001:1:needle\n");
    let scratch = ed.current_buffer();
    keys(&mut ed, "SPC ?");
    type_str(&mut ed, "needle");
    settle(&mut ed);
    assert_eq!(shown(&ed), ["big.txt:600001: needle"]);
    assert_eq!(
        ed.main_buffer(),
        scratch,
        "not read while the prompt is open"
    );
    assert_eq!(ed.find_file_buffer("/home/me/proj/big.txt"), None);
    keys(&mut ed, "RET");
    assert_eq!(ed.point(), big.len() - "needle\n".len());
}

// ----- lines -----------------------------------------------------------------------------------

#[test]
fn searching_lines_previews_each_and_goes_to_the_one_chosen() {
    let (mut ed, fs, _) = editor();
    let text = "alpha\n\nbeta one\ngamma\nBETA two\n";
    fs.add_file("/home/me/proj/lines.txt", text);
    let buffer = ed.open_file("/home/me/proj/lines.txt").unwrap();
    let gamma = text.find("gamma").unwrap();
    ed.set_point(buffer, gamma + 2).unwrap();

    assert_eq!(keys(&mut ed, "SPC s s"), ran("search-lines"));
    settle(&mut ed);
    // From the line of point on and around; blank lines are left out.
    assert_eq!(
        shown(&ed),
        ["4: gamma", "5: BETA two", "1: alpha", "3: beta one"]
    );
    assert_eq!(counts(&ed), (4, 4, false));

    type_str(&mut ed, "beta");
    settle(&mut ed);
    assert_eq!(shown(&ed), ["5: BETA two", "3: beta one"]);
    assert_eq!(counts(&ed), (2, 4, false));
    // The text is matched, not the line numbers.
    assert_eq!(ed.main_buffer(), buffer);
    assert_eq!(
        ed.buffer(buffer).unwrap().point(),
        text.find("BETA").unwrap()
    );
    keys(&mut ed, "C-n");
    assert_eq!(
        ed.buffer(buffer).unwrap().point(),
        text.find("beta").unwrap()
    );
    type_str(&mut ed, " 3");
    settle(&mut ed);
    assert_eq!(counts(&ed), (0, 4, false));
    assert_eq!(
        ed.buffer(buffer).unwrap().point(),
        gamma + 2,
        "nothing selected: the place from before"
    );
    keys(&mut ed, "DEL DEL");
    settle(&mut ed);
    keys(&mut ed, "C-n");
    assert_eq!(
        ed.buffer(buffer).unwrap().point(),
        text.find("beta").unwrap()
    );

    // Leaving puts point back.
    keys(&mut ed, "C-g");
    assert_eq!(ed.current_buffer(), buffer);
    assert_eq!(ed.point(), gamma + 2);
    assert_eq!(ed.text(), text);

    // RET goes to the line.
    assert_eq!(keys(&mut ed, "SPC s l"), ran("search-lines"));
    type_str(&mut ed, "one");
    settle(&mut ed);
    keys(&mut ed, "RET");
    assert_eq!(ed.current_buffer(), buffer);
    assert_eq!(ed.point(), text.find("beta one").unwrap());
    ed.check_window_invariants().unwrap();
    // Nothing of this was an edit.
    assert!(!ed.buffer_modified(buffer));
    assert_eq!(ed.text(), text);
}

#[test]
fn a_far_line_is_scrolled_into_the_middle_of_the_window_and_back() {
    let (mut ed, fs, _) = editor();
    let text: String = (1..=500).map(|n| format!("line {n}\n")).collect();
    fs.add_file("/home/me/proj/long.txt", &text);
    let buffer = ed.open_file("/home/me/proj/long.txt").unwrap();
    let window = ed.selected_window();
    ed.set_window_size(window, 20, 80).unwrap();
    assert_eq!(ed.window_top_line(window), Some(0));

    keys(&mut ed, "SPC s s");
    type_str(&mut ed, "line 300");
    settle(&mut ed);
    assert_eq!(shown(&ed), ["300: line 300"]);
    assert_eq!(
        ed.window_top_line(window),
        Some(289),
        "line 300 in the middle"
    );
    keys(&mut ed, "C-g");
    assert_eq!(ed.window_top_line(window), Some(0));
    assert_eq!(ed.buffer(buffer).unwrap().point(), 0);
}

// ----- recent files and projects ---------------------------------------------------------------

#[test]
fn recent_files_are_kept_in_order_bounded_and_across_a_session() {
    let (mut ed, fs, _) = editor();
    for name in ["notes.txt", "src/main.rs", "src/lib.rs", "notes.txt"] {
        ed.open_file(format!("/home/me/proj/{name}")).unwrap();
    }
    let recent = [
        Path::new("/home/me/proj/notes.txt"),
        Path::new("/home/me/proj/src/lib.rs"),
        Path::new("/home/me/proj/src/main.rs"),
    ];
    assert_eq!(ed.recent_files(), recent);
    // Visiting without opening, as a preview does, is not remembered.
    ed.visit_file("/home/me/proj/Makefile").unwrap();
    assert_eq!(ed.recent_files(), recent);

    // The session carries the list and the projects, as text, to the next editor.
    let saved = ed.session().to_text();
    assert!(saved.contains("(recent-files"), "{saved}");
    assert!(saved.contains("(projects"), "{saved}");
    let session = SavedSession::from_text(&saved).unwrap();
    let mut next = example_config::editor();
    next.set_file_system(fs.clone());
    next.set_evil(true);
    assert!(next.restore_session(&session).is_empty());
    assert_eq!(next.recent_files(), recent);
    assert_eq!(next.known_projects(), [Path::new("/home/me/proj")]);

    // SPC f r offers them, most recent first, without the file being looked at.
    assert_eq!(
        file_of(&next, next.current_buffer()).as_deref(),
        Some("/home/me/proj/notes.txt")
    );
    assert_eq!(keys(&mut next, "SPC f r"), ran("recent-files"));
    assert_eq!(shown(&next), ["~/proj/src/lib.rs", "~/proj/src/main.rs"]);
    type_str(&mut next, "main");
    keys(&mut next, "RET");
    assert_eq!(
        file_of(&next, next.current_buffer()).as_deref(),
        Some("/home/me/proj/src/main.rs")
    );
    assert_eq!(next.recent_files()[0], recent[2]);

    // A file that has gone is dropped from the list when it is chosen.
    fs.remove("/home/me/proj/src/lib.rs");
    keys(&mut next, "SPC f r");
    type_str(&mut next, "lib");
    keys(&mut next, "RET");
    assert!(
        next.message()
            .is_some_and(|m| m.contains("~/proj/src/lib.rs is no longer there")),
        "{:?}",
        next.message()
    );
    assert_eq!(next.recent_files().len(), 2);

    // An old session without the lists loads, and the list is bounded.
    let old = SavedSession::from_text(
        "(edom-session (version 1) (current 0) (workspace (buffers (buffer (name \"a\") (text \"\") (point 0)))))",
    )
    .unwrap();
    assert!(old.recent_files.is_empty() && old.projects.is_empty());
    for n in 0..RECENT_FILES_MAX + 20 {
        next.open_file(format!("/tmp/many/{n}.txt")).unwrap();
    }
    assert_eq!(next.recent_files().len(), RECENT_FILES_MAX);
    assert_eq!(
        next.recent_files()[0],
        PathBuf::from(format!("/tmp/many/{}.txt", RECENT_FILES_MAX + 19))
    );
}

#[test]
fn switching_project_goes_straight_to_that_projects_files() {
    let (mut ed, fs, processes) = editor();
    fs.add_dir("/work/other/.jj");
    fs.add_file("/work/other/README.md", "# other\n");
    fs.add_file("/work/other/src/deep/mod.rs", "");
    processes.program("rg", |command| {
        FakeRun::prints(match command.dir.as_deref().and_then(Path::to_str) {
            Some("/work/other") => "README.md\nsrc/deep/mod.rs\n",
            _ => FILES,
        })
    });
    ed.open_file("/work/other/README.md").unwrap();
    ed.open_file("/home/me/proj/notes.txt").unwrap();
    assert_eq!(
        ed.known_projects(),
        [Path::new("/home/me/proj"), Path::new("/work/other")]
    );

    assert_eq!(keys(&mut ed, "SPC p p"), ran("project-switch"));
    assert_eq!(shown(&ed), ["~/proj", "/work/other"]);
    type_str(&mut ed, "other");
    keys(&mut ed, "RET");
    // The next prompt is the project's file finder.
    assert_eq!(ed.minibuffer().unwrap().prompt(), "Find file in other: ");
    settle(&mut ed);
    assert_eq!(shown(&ed), ["README.md", "src/deep/mod.rs"]);
    type_str(&mut ed, "mod");
    settle(&mut ed);
    keys(&mut ed, "RET");
    assert_eq!(
        file_of(&ed, ed.current_buffer()).as_deref(),
        Some("/work/other/src/deep/mod.rs")
    );
    assert_eq!(ed.known_projects()[0], Path::new("/work/other"));

    // A directory that is not in the list can be typed; one below a project means the
    // project. Something that is no directory is refused.
    keys(&mut ed, "SPC p p");
    type_str(&mut ed, "~/proj/src");
    keys(&mut ed, "M-RET");
    assert_eq!(ed.minibuffer().unwrap().prompt(), "Find file in proj: ");
    keys(&mut ed, "C-g");
    keys(&mut ed, "SPC p p");
    type_str(&mut ed, "/nowhere");
    keys(&mut ed, "M-RET");
    assert!(ed.minibuffer().is_none());
    assert!(
        ed.message()
            .is_some_and(|m| m.contains("/nowhere is not a directory")),
        "{:?}",
        ed.message()
    );
}

#[test]
fn a_project_is_opened_in_a_workspace_named_after_it() {
    let (mut ed, fs, processes) = editor();
    fs.add_dir("/work/other/.jj");
    fs.add_file("/work/other/README.md", "# other\n");
    fake_rg(&processes, "README.md\n", "");
    ed.remember_project("/work/other");
    let first = ed.current_workspace();

    assert_eq!(keys(&mut ed, "SPC TAB p"), ran("project-workspace"));
    assert_eq!(shown(&ed), ["/work/other"]);
    keys(&mut ed, "RET");
    // A workspace named after the project, current, with the project's file finder open.
    assert_eq!(ed.workspace_count(), 2);
    let workspace = ed.current_workspace();
    assert_ne!(workspace, first);
    assert_eq!(ed.workspace_name(workspace), Some("other"));
    assert_eq!(ed.workspace_index(workspace), Some(1));
    assert_eq!(ed.minibuffer().unwrap().prompt(), "Find file in other: ");
    settle(&mut ed);
    assert_eq!(
        processes.spawned()[0].dir.as_deref(),
        Some(Path::new("/work/other"))
    );
    keys(&mut ed, "RET");
    let readme = ed.current_buffer();
    assert_eq!(
        file_of(&ed, readme).as_deref(),
        Some("/work/other/README.md")
    );
    assert_eq!(ed.buffer_workspace(readme), Some(workspace));

    // A buffer without a file in that workspace belongs to the project.
    let scratch = ed.find_buffer("*scratch*").unwrap();
    let scratch_here = ed
        .workspace_buffers(workspace)
        .into_iter()
        .find(|b| ed.buffer_file(*b).is_none())
        .unwrap();
    assert_eq!(ed.project_root(scratch_here), Path::new("/work/other"));
    assert_eq!(ed.project_root(scratch), Path::new("/home/me/proj"));

    // From elsewhere the same command goes to the workspace there is.
    ed.switch_to_workspace(first).unwrap();
    keys(&mut ed, "SPC TAB p");
    keys(&mut ed, "RET");
    assert_eq!(ed.workspace_count(), 2);
    assert_eq!(ed.current_workspace(), workspace);
    assert_eq!(ed.minibuffer().unwrap().prompt(), "Find file in other: ");
    keys(&mut ed, "C-g");
    assert_eq!(ed.current_buffer(), readme);
    ed.check_window_invariants().unwrap();
}

// ----- the editor's thread ---------------------------------------------------------------------

// spec: input/minibuffer#R34
#[test]
fn a_slow_rg_does_not_hold_up_the_editor() {
    let (mut ed, _, processes) = editor();
    // 20,000 files in 200 pieces, 10 ms apart: two seconds.
    let listing: String = (0..20_000)
        .map(|n| format!("dir{}/file{n}.rs\n", n % 97))
        .collect();
    processes.program("rg", move |_| {
        FakeRun::prints(listing.clone())
            .in_chunks_of(100)
            .slowly(Duration::from_millis(10))
    });
    let (wake_tx, wake_rx) = std::sync::mpsc::channel();
    ed.set_background_waker(Arc::new(move || {
        let _ = wake_tx.send(());
    }));
    take_work();

    let started = Instant::now();
    assert_eq!(keys(&mut ed, "SPC SPC"), ran("project-find-file"));
    let opened = started.elapsed();
    assert!(
        opened < Duration::from_millis(100),
        "opening took {opened:?}"
    );

    // While rg is still printing, every key is handled at once: the keys come faster than
    // any matching could keep up with.
    let mut slowest = Duration::ZERO;
    let mut typed = 0usize;
    while started.elapsed() < Duration::from_millis(500) {
        let key = Instant::now();
        // 1, 12, 123, 1234, and back.
        match typed % 8 {
            0..=3 => ed.handle_key(KeyChord::char(char::from(b'1' + (typed % 8) as u8))),
            _ => keys(&mut ed, "DEL"),
        };
        ed.poll_background();
        slowest = slowest.max(key.elapsed());
        typed += 1;
        std::thread::sleep(Duration::from_micros(500));
    }
    edom_test_support::timing_assert!(typed > 50, "{typed} keys");
    edom_test_support::timing_assert!(
        slowest < Duration::from_millis(50),
        "slowest key {slowest:?}"
    );

    // When the typing stops, what has arrived so far is matched and shown, by another
    // thread, while rg goes on printing.
    clear(&mut ed);
    type_str(&mut ed, "file1");
    wait_until(&mut ed, "matches for the input", |ed| {
        shown(ed).first().is_some_and(|c| c.contains("file1"))
    });
    let (matched, total, running) = counts(&ed);
    assert!(running, "rg has not finished");
    assert!(0 < matched && matched < total && total < 20_000);
    assert!(wake_rx.try_recv().is_ok(), "the host was woken");
    // More arrives without a key.
    wait_until(&mut ed, "more files", |ed| counts(ed).1 > total);
    assert_eq!(
        take_work().candidates_matched,
        0,
        "the editor's thread matched nothing"
    );

    keys(&mut ed, "C-g");
    assert_eq!((processes.kills(), processes.running()), (1, 0));
}

// spec: input/minibuffer#R34
#[test]
fn only_the_best_candidates_are_handed_to_the_minibuffer() {
    let (mut ed, _, processes) = editor();
    let listing: String = (0..5000).map(|n| format!("f{n:04}\n")).collect();
    processes.program("rg", move |_| FakeRun::prints(listing.clone()));
    keys(&mut ed, "SPC SPC");
    settle(&mut ed);
    assert_eq!(counts(&ed), (5000, 5000, false));
    assert_eq!(shown(&ed).len(), PICKER_LIMIT);
    assert_eq!(shown(&ed)[0], "f0000");
    // The selection stays on its candidate when the list is narrowed around it.
    keys(&mut ed, "C-n C-n");
    assert_eq!(ed.minibuffer().unwrap().selected(), Some(2));
    type_str(&mut ed, "f49");
    settle(&mut ed);
    // 100 start with `f49`; the rest have a 4 and then a 9 (flex), and come after them.
    assert_eq!(counts(&ed), (383, 5000, false));
    assert_eq!(shown(&ed)[0], "f4900");
    assert_eq!(
        ed.minibuffer().unwrap().selected(),
        Some(0),
        "a new input selects the first"
    );
    // TAB does not put a candidate into the pattern.
    keys(&mut ed, "TAB");
    assert_eq!(ed.message(), Some("Nothing to complete here"));
    keys(&mut ed, "C-g");
}

// ----- the real rg -----------------------------------------------------------------------------

/// A directory under the system's temporary directory that is removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> TempDir {
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("edom-pickers-{}-{n}-{tag}", std::process::id()));
        std::fs::create_dir(&path).expect("a fresh temporary directory");
        // The system's temporary directory is reached through a link on macOS.
        TempDir(path.canonicalize().expect("the directory exists"))
    }

    fn file(&self, name: &str, text: &str) {
        let path = self.0.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Whether there is an `rg` to run. A test that needs one passes without it, saying so.
fn have_rg() -> bool {
    match RealProcesses.spawn(&ProcessCommand::new("rg").arg("--version")) {
        Ok(child) => {
            child.handle.wait();
            true
        }
        Err(error) => {
            assert_eq!(error.kind, ProcessErrorKind::NotFound, "{error}");
            edom_test_support::skip("rg", "there is no rg on PATH");
            false
        }
    }
}

#[test]
fn the_real_rg_lists_and_searches_a_directory() {
    if !have_rg() {
        return;
    }
    let dir = TempDir::new("real");
    dir.file(".git/HEAD", "ref: refs/heads/main\n");
    dir.file(".gitignore", "ignored.txt\nbuild/\n");
    dir.file("a.txt", "plain\n");
    dir.file("sub/b.rs", "// first\nfn needle() {}\n");
    dir.file("sub/with space.md", "a needle here\n");
    dir.file("ignored.txt", "needle\n");
    dir.file("build/out.o", "needle\n");
    dir.file(".config/hidden.toml", "needle = 1\n");
    dir.file(".git/needle", "needle\n");

    let mut ed = example_config::editor();
    ed.set_evil(true);
    ed.set_search_debounce(Duration::ZERO);
    let a = ed.open_file(dir.0.join("a.txt")).unwrap();
    assert_eq!(ed.project_root(a), dir.0);

    // Listing: what rg lists by default. Ignored and hidden files are left out.
    keys(&mut ed, "SPC SPC");
    settle(&mut ed);
    assert_eq!(shown(&ed), ["a.txt", "sub/b.rs", "sub/with space.md"]);
    assert_eq!(counts(&ed), (3, 3, false));
    type_str(&mut ed, "space");
    settle(&mut ed);
    keys(&mut ed, "RET");
    assert_eq!(ed.text(), "a needle here\n");

    // Searching: hidden files too, but not version control's, and not ignored ones.
    keys(&mut ed, "SPC ?");
    type_str(&mut ed, "needle");
    settle(&mut ed);
    let mut found = shown(&ed);
    found.sort();
    assert_eq!(
        found,
        [
            ".config/hidden.toml:1: needle = 1",
            "sub/b.rs:2: fn needle() {}",
            "sub/with space.md:1: a needle here"
        ]
    );
    assert_eq!(note(&ed), None);
    // Smart case: a capital makes the search case-sensitive.
    type_str(&mut ed, " Here");
    settle(&mut ed);
    assert_eq!(counts(&ed), (0, 0, false));
    clear(&mut ed);
    type_str(&mut ed, r"fn \w+\(");
    settle(&mut ed);
    assert_eq!(shown(&ed), ["sub/b.rs:2: fn needle() {}"]);
    keys(&mut ed, "RET");
    assert_eq!(
        ed.buffer_file(ed.current_buffer()),
        Some(dir.0.join("sub/b.rs").as_path())
    );
    assert_eq!(ed.point(), "// first\n".len());

    // A pattern rg cannot read is reported with rg's words.
    keys(&mut ed, "SPC ?");
    type_str(&mut ed, "(((");
    settle(&mut ed);
    assert!(
        note(&ed).is_some_and(|n| n.contains("unclosed group")),
        "{:?}",
        note(&ed)
    );
    keys(&mut ed, "C-g");
}

// ----- measurements ----------------------------------------------------------------------------

/// Have `ed` wake this thread when background work has something, and return what to wait
/// on: the measurements wait for the wake-up the way a host does, not by sleeping, because
/// a sleep of 1 ms takes 8 ms on a loaded machine.
fn woken(ed: &mut Editor) -> std::sync::mpsc::Receiver<()> {
    let (wake, woken) = std::sync::mpsc::channel();
    ed.set_background_waker(Arc::new(move || {
        let _ = wake.send(());
    }));
    woken
}

fn percentile(sorted: &[Duration], p: f64) -> Duration {
    sorted[((sorted.len() - 1) as f64 * p).round() as usize]
}

fn summary(mut times: Vec<Duration>) -> String {
    times.sort_unstable();
    format!(
        "n={} p50={:?} p99={:?} max={:?}",
        times.len(),
        percentile(&times, 0.5),
        percentile(&times, 0.99),
        times[times.len() - 1]
    )
}

/// The root of this repository.
fn repository() -> PathBuf {
    edom_test_support::repo_root!()
}

/// Type `text` into the open picker one key at a time, waiting for each key's results.
/// Returns the time each key took on this thread (the key itself and every
/// `poll_background` until its results were shown, each timed separately) and how long
/// after each key its results were on show.
fn type_measured(
    ed: &mut Editor,
    woken: &std::sync::mpsc::Receiver<()>,
    text: &str,
) -> (Vec<Duration>, Vec<Duration>, Vec<Duration>) {
    let (mut key_times, mut poll_times, mut result_times) = (Vec::new(), Vec::new(), Vec::new());
    for c in text.chars() {
        let key = Instant::now();
        ed.handle_key(KeyChord::char(c));
        key_times.push(key.elapsed());
        loop {
            let poll = Instant::now();
            let changed = ed.poll_background();
            if changed {
                poll_times.push(poll.elapsed());
            }
            if ed.picker_settled() {
                break;
            }
            let _ = woken.recv_timeout(Duration::from_millis(1));
        }
        result_times.push(key.elapsed());
    }
    (key_times, poll_times, result_times)
}

/// What the picker itself adds: a scripted `rg` that answers at once, so that the times are
/// the threads handing work to each other, the debounce, and this test's polling.
#[test]
#[ignore = "a measurement"]
fn measure_the_pickers_own_latency() {
    let (mut ed, _, processes) = editor();
    fake_rg(&processes, FILES, MATCHES);
    let woken = woken(&mut ed);
    let (mut list, mut first, mut all) = (Vec::new(), Vec::new(), Vec::new());
    for _ in 0..30 {
        let started = Instant::now();
        ed.find_project_file("/home/me/proj").unwrap();
        while !ed.picker_settled() {
            let _ = woken.recv_timeout(Duration::from_millis(1));
            ed.poll_background();
        }
        list.push(started.elapsed());
        ed.abort_prompt();

        ed.search_directory("/home/me/proj").unwrap();
        wait_until(&mut ed, "the prompt", |ed| ed.picker_settled());
        let started = Instant::now();
        type_str(&mut ed, "helper");
        loop {
            ed.poll_background();
            if first.len() == all.len() && !shown(&ed).is_empty() {
                first.push(started.elapsed());
            }
            if ed.picker_settled() {
                break;
            }
            let _ = woken.recv_timeout(Duration::from_millis(1));
        }
        all.push(started.elapsed());
        ed.abort_prompt();
    }
    println!("scripted rg: list 4 files, settled: {}", summary(list));
    println!(
        "scripted rg: search, first result (debounce {SEARCH_DEBOUNCE:?} included): {}",
        summary(first)
    );
    println!("scripted rg: search, settled: {}", summary(all));
}

#[test]
#[ignore = "a measurement; needs rg"]
fn measure_listing_and_searching_this_repository() {
    assert!(have_rg());
    let root = repository();
    let mut ed = example_config::editor();
    let woken = woken(&mut ed);
    for _ in 0..3 {
        let alone = Instant::now();
        let output = std::process::Command::new("rg")
            .arg("--files")
            .current_dir(&root)
            .output()
            .unwrap();
        println!(
            "rg --files by itself, output read to the end: {:?} ({} bytes)",
            alone.elapsed(),
            output.stdout.len()
        );
    }
    for run in 0..8 {
        let started = Instant::now();
        ed.find_project_file(&root).unwrap();
        let mut first = None;
        loop {
            ed.poll_background();
            if first.is_none() && !shown(&ed).is_empty() {
                first = Some(started.elapsed());
            }
            if ed.picker_settled() {
                break;
            }
            let _ = woken.recv_timeout(Duration::from_millis(1));
        }
        let done = started.elapsed();
        let (_, total, _) = counts(&ed);
        println!(
            "list this repository: run {run}: first files after {:?}, all {total} sorted \
             after {done:?}",
            first.unwrap_or_default()
        );
        ed.abort_prompt();
    }
    // The whole pattern is typed at once, so one search runs for it, when the debounce
    // has passed after the last key. The times are from before the first key; typing
    // takes microseconds.
    for pattern in ["Editor", "minibuffer_refresh", r"fn \w+_poll"] {
        let alone = Instant::now();
        let output = std::process::Command::new("rg")
            .args([
                "--line-number",
                "--column",
                "--hidden",
                "--regexp",
                pattern,
                "./",
            ])
            .current_dir(&root)
            .output()
            .unwrap();
        println!(
            "rg {pattern:?} by itself, output read to the end: {:?} ({} bytes)",
            alone.elapsed(),
            output.stdout.len()
        );
        for run in 0..5 {
            ed.search_directory(&root).unwrap();
            wait_until(&mut ed, "the prompt", |ed| ed.picker_settled());
            let started = Instant::now();
            type_str(&mut ed, pattern);
            let mut first = None;
            loop {
                ed.poll_background();
                if first.is_none() && !shown(&ed).is_empty() {
                    first = Some(started.elapsed());
                }
                if ed.picker_settled() {
                    break;
                }
                let _ = woken.recv_timeout(Duration::from_millis(1));
            }
            println!(
                "search {pattern:?}: run {run}: first result after {:?}, all {} after {:?} \
                 (debounce {SEARCH_DEBOUNCE:?} included)",
                first.unwrap_or_default(),
                counts(&ed).0,
                started.elapsed()
            );
            ed.abort_prompt();
        }
    }
}

#[test]
#[ignore = "a measurement; needs rg, makes 200,000 files"]
fn measure_two_hundred_thousand_files() {
    assert!(have_rg());
    let dir = TempDir::new("200k");
    let made = Instant::now();
    for d in 0..400 {
        let sub = dir.0.join(format!("crate{:03}/src/module{}", d, d % 7));
        std::fs::create_dir_all(&sub).unwrap();
        for f in 0..500 {
            std::fs::File::create(sub.join(format!("file_{f:03}_{}.rs", (d * f) % 113))).unwrap();
        }
    }
    println!("made 200,000 files in {:?}", made.elapsed());

    let mut ed = example_config::editor();
    let woken = woken(&mut ed);
    for _ in 0..3 {
        let alone = Instant::now();
        let output = std::process::Command::new("rg")
            .arg("--files")
            .current_dir(&dir.0)
            .output()
            .unwrap();
        println!(
            "rg --files by itself, output read to the end: {:?} ({} bytes)",
            alone.elapsed(),
            output.stdout.len()
        );
    }
    for run in 0..3 {
        take_work();
        let started = Instant::now();
        ed.find_project_file(&dir.0).unwrap();
        let opened = started.elapsed();
        let mut first = None;
        let mut polls = Vec::new();
        loop {
            let poll = Instant::now();
            if ed.poll_background() {
                polls.push(poll.elapsed());
            }
            if first.is_none() && !shown(&ed).is_empty() {
                first = Some(started.elapsed());
            }
            if ed.picker_settled() {
                break;
            }
            let _ = woken.recv_timeout(Duration::from_millis(1));
        }
        println!(
            "list 200k with rg: run {run}: command returned after {opened:?}, first files \
             after {:?}, all {} sorted after {:?}; poll_background while listing: {}",
            first.unwrap(),
            counts(&ed).1,
            started.elapsed(),
            summary(polls)
        );
        if run < 2 {
            let closing = Instant::now();
            ed.abort_prompt();
            println!("  closing the prompt took {:?}", closing.elapsed());
        }
    }

    // Typing into the prompt over 200,000 candidates.
    let (mut key_times, mut poll_times, mut result_times) = (Vec::new(), Vec::new(), Vec::new());
    for round in 0..10 {
        for text in ["crate123 file 07", "src mod3 rs 11", "c2/s/m/f"] {
            let (k, p, r) = type_measured(&mut ed, &woken, text);
            key_times.extend(k);
            poll_times.extend(p);
            result_times.extend(r);
            if round == 0 {
                println!("  {text:?}: {:?} match", counts(&ed).0);
            }
            for _ in 0..text.len() {
                let key = Instant::now();
                ed.handle_key("DEL".parse::<KeySeq>().unwrap().chords()[0]);
                key_times.push(key.elapsed());
            }
            let (k, p, r) = type_measured(&mut ed, &woken, " ");
            key_times.extend(k);
            poll_times.extend(p);
            result_times.extend(r);
            ed.handle_key("DEL".parse::<KeySeq>().unwrap().chords()[0]);
        }
    }
    println!(
        "filter 200k: handle_key on the editor's thread: {}",
        summary(key_times)
    );
    println!(
        "filter 200k: poll_background applying results: {}",
        summary(poll_times)
    );
    println!(
        "filter 200k: key to its results on show (worker): {}",
        summary(result_times)
    );
    assert_eq!(take_work().candidates_matched, 0);
    let closing = Instant::now();
    ed.abort_prompt();
    println!("closing the prompt took {:?}", closing.elapsed());

    // For comparison: the same candidates in an ordinary prompt, matched on this thread.
    let listing = std::process::Command::new("rg")
        .arg("--files")
        .current_dir(&dir.0)
        .output()
        .unwrap();
    let candidates: Vec<Candidate> = String::from_utf8_lossy(&listing.stdout)
        .lines()
        .map(Candidate::new)
        .collect();
    assert_eq!(candidates.len(), 200_000);
    ed.prompt(
        Prompt::call("Here: ", |_, _| Ok(edom_core::AfterPrompt::Done)).candidates(candidates),
    )
    .unwrap();
    let mut here = Vec::new();
    for c in "crate123 file 07".chars() {
        let key = Instant::now();
        ed.handle_key(KeyChord::char(c));
        here.push(key.elapsed());
    }
    println!(
        "filter 200k on the editor's thread instead: {}",
        summary(here)
    );
    assert!(take_work().candidates_matched > 0);
    ed.abort_prompt();

    // Listing the same tree without rg.
    let mut ed = example_config::editor();
    ed.set_process_runner(Arc::new(MemProcesses::new()));
    for run in 0..2 {
        let started = Instant::now();
        ed.find_project_file(&dir.0).unwrap();
        wait_until(&mut ed, "the walk", |ed| ed.picker_settled());
        println!(
            "list 200k by walking: run {run}: {} files after {:?}",
            counts(&ed).1,
            started.elapsed()
        );
        ed.abort_prompt();
    }
}
