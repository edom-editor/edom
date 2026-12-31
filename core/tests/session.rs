//! The session: what survives a restart, as a value and as text, and what restoring does
//! when the world has changed. See docs/design/decisions/workspaces.md.

use edom_example_config as example_config;

use std::sync::Arc;

use edom_core::{
    Axis, Direction, Editor, KeyChord, KeyOutcome, KeySeq, MemFs, MemNet, Op, SavedBuffer,
    SavedContent, SavedLayout, SavedSession, SavedWindow, SavedWorkspace, SessionError,
    ThemeChoice, TxnSource, Value, WindowLayout, SESSION_TEXT_LIMIT, SESSION_VERSION,
};
use proptest::prelude::*;

const SESSION: &str = "/home/me/Library/Application Support/edom/session.sexp";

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

fn files() -> Arc<MemFs> {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me/proj");
    fs.add_file("/home/me/proj/notes.txt", "alpha\nbeta\ngamma\n");
    fs.add_file("/home/me/proj/main.rs", "fn main() {}\n");
    fs
}

fn editor(fs: &Arc<MemFs>) -> Editor {
    let mut ed = example_config::editor();
    ed.set_file_system(fs.clone());
    ed
}

/// Three workspaces: files and a split in the first, a named one with text, and a third
/// with three windows.
fn busy(fs: &Arc<MemFs>) -> Editor {
    let mut ed = editor(fs);
    type_str(&mut ed, "scratch text");
    let notes = ed.open_file("notes.txt").unwrap();
    let w1 = ed.selected_window();
    let w2 = ed.split_window(w1, Direction::Right, Some(0.3)).unwrap();
    let main = ed.visit_file("main.rs").unwrap();
    ed.set_window_buffer(w2, main).unwrap();
    ed.set_window_point(w2, 3).unwrap();
    ed.set_point(notes, 8).unwrap();

    keys(&mut ed, "s-L");
    type_str(&mut ed, "second\nworkspace");
    let second = ed.current_workspace();
    ed.rename_workspace(second, "writing").unwrap();

    keys(&mut ed, "s-L");
    type_str(&mut ed, "one\ntwo\nthree");
    let a = ed.selected_window();
    let b = ed.split_window(a, Direction::Down, None).unwrap();
    let c = ed.split_window(b, Direction::Right, None).unwrap();
    ed.set_window_point(b, 4).unwrap();
    ed.select_window(c).unwrap();
    keys(&mut ed, "M-<");
    keys(&mut ed, "s-h");
    ed
}

fn shape(layout: &WindowLayout<'_>) -> String {
    match layout {
        WindowLayout::Window(view) => format!("{}@{}", view.mode_line.buffer_name, view.point),
        WindowLayout::Split { axis, children, .. } => {
            let inner: Vec<String> = children
                .iter()
                .map(|(share, child)| format!("{share:.2} {}", shape(child)))
                .collect();
            format!("{axis:?}[{}]", inner.join(", "))
        }
    }
}

// ----- round trips -----------------------------------------------------------------------------

// spec: core/session#R1, core/session#R2, core/session#R3
#[test]
fn a_session_holds_the_row_the_windows_and_what_brings_each_buffer_back() {
    let fs = files();
    let ed = busy(&fs);
    let session = ed.session();
    assert_eq!(session.current, 1);
    assert_eq!(session.workspaces.len(), 3);

    let first = &session.workspaces[0];
    assert_eq!(first.name, None);
    let contents: Vec<(&str, &SavedContent)> = first
        .buffers
        .iter()
        .map(|b| (b.name.as_str(), &b.content))
        .collect();
    assert_eq!(
        contents,
        [
            ("*scratch*", &SavedContent::Text("scratch text".to_owned())),
            (
                "notes.txt",
                &SavedContent::File("/home/me/proj/notes.txt".to_owned())
            ),
            (
                "main.rs",
                &SavedContent::File("/home/me/proj/main.rs".to_owned())
            ),
        ]
    );
    assert_eq!(first.recent, [1, 0], "notes.txt, then the scratch buffer");
    assert_eq!(
        first.windows,
        SavedLayout::Split {
            axis: Axis::Columns,
            children: vec![
                (
                    700_000,
                    SavedLayout::Window(SavedWindow {
                        buffer: 1,
                        point: 8,
                        start: 0
                    })
                ),
                (
                    300_000,
                    SavedLayout::Window(SavedWindow {
                        buffer: 2,
                        point: 3,
                        start: 0
                    })
                ),
            ],
        }
    );
    assert_eq!(first.selected, 0);
    assert_eq!(session.workspaces[1].name.as_deref(), Some("writing"));
    assert_eq!(session.workspaces[2].selected, 2);
}

/// A file remote control or the edit server opened is the owner's only once he acts in it:
/// until then it is left out of the session, so it does not come back as his.
// spec: platform/remote-control#R100
#[test]
fn a_held_buffer_is_left_out_of_the_session() {
    let fs = files();
    let mut ed = editor(&fs);
    let held = ed
        .open_held(std::path::Path::new("/home/me/proj/main.rs"))
        .unwrap();
    assert!(ed.remote_control_holds(held));
    let names = |ed: &Editor| -> Vec<String> {
        ed.session().workspaces[0]
            .buffers
            .iter()
            .map(|b| b.name.clone())
            .collect()
    };
    assert!(
        !names(&ed).contains(&"main.rs".to_owned()),
        "{:?}",
        names(&ed)
    );
    // Once he acts in it, it is his, and kept.
    keys(&mut ed, "C-f");
    assert!(!ed.remote_control_holds(held));
    assert!(
        names(&ed).contains(&"main.rs".to_owned()),
        "{:?}",
        names(&ed)
    );
}

// spec: core/session#R4, core/session#R7, core/session#R17, core/windows#R56, core/windows#R58
#[test]
fn a_session_comes_back_through_text() {
    let fs = files();
    let mut ed = busy(&fs);
    let session = ed.session();
    let text = session.to_text();
    // Readable: one form per line where a line would be too long, and the version first.
    assert!(
        text.starts_with(&format!(
            "(edom-session\n (version {SESSION_VERSION})\n (current 1)\n"
        )),
        "{text}"
    );
    assert!(
        text.contains("(file \"/home/me/proj/notes.txt\")"),
        "{text}"
    );
    assert!(text.contains("(name \"writing\")"), "{text}");
    assert!(text
        .lines()
        .all(|line| line.len() < 120 || line.contains("(text ")));
    assert_eq!(SavedSession::from_text(&text), Ok(session.clone()));

    // Into a fresh editor, as after a restart.
    ed.save_session(SESSION).unwrap();
    // Only its owner may read it (security review F-07).
    assert_eq!(fs.mode(SESSION), Some(0o600));
    let mut back = editor(&fs);
    let load = back.load_session(SESSION);
    assert!(load.restored && !load.newer_version);
    assert_eq!(load.notes, Vec::<String>::new());
    assert_eq!(back.message(), None);
    assert_eq!(back.session(), session);

    assert_eq!(back.workspace_count(), 3);
    let row = back.workspaces();
    assert_eq!(back.current_workspace(), row[1]);
    assert_eq!(back.workspace_name(row[1]), Some("writing"));
    assert_eq!(back.workspace_name(row[2]), Some("3"));
    assert_eq!(back.text(), "second\nworkspace");
    assert_eq!(back.point(), 16);
    // The first workspace: the split, the buffers, each window's point.
    keys(&mut back, "s-h");
    assert_eq!(
        shape(&back.window_layout()),
        "Columns[0.70 notes.txt@8, 0.30 main.rs@3]"
    );
    assert_eq!(back.text(), "alpha\nbeta\ngamma\n");
    assert!(!back.buffer_modified(back.current_buffer()));
    assert_eq!(
        back.buffer_file_display(back.current_buffer()).as_deref(),
        Some("~/proj/notes.txt")
    );
    // The order the buffers were used in.
    let names: Vec<&str> = back
        .recent_buffers()
        .into_iter()
        .filter_map(|id| back.buffer_name(id))
        .collect();
    assert_eq!(names, ["notes.txt", "*scratch*", "main.rs"]);
    keys(&mut back, "s-l s-l");
    assert_eq!(
        shape(&back.window_layout()),
        "Rows[0.50 *scratch*@13, 0.50 Columns[0.50 *scratch*@4, 0.50 *scratch*@0]]"
    );
    assert_eq!(back.window_view(back.selected_window()).unwrap().point, 0);
    back.check_window_invariants().unwrap();
    // Undo history is not kept.
    assert!(!back.undo());
}

// spec: core/session#R4
#[test]
fn restoring_replaces_what_was_there_and_keeps_only_what_a_session_holds() {
    let fs = files();
    let mut ed = busy(&fs);
    // Unsaved changes to a file are not kept, and neither is a buffer of no workspace.
    keys(&mut ed, "s-h");
    type_str(&mut ed, "UNSAVED ");
    let outside = ed
        .create_buffer_in(edom_core::Tree::ROOT, "outside")
        .unwrap();
    let session = ed.session();
    assert!(session
        .workspaces
        .iter()
        .all(|w| w.buffers.iter().all(|b| b.name != "outside")));
    let before = ed.workspaces();

    let notes = ed.restore_session(&session);
    assert_eq!(notes, Vec::<String>::new());
    assert!(before.iter().all(|id| ed.tree().node(*id).is_none()));
    assert_eq!(ed.workspace_count(), 3);
    assert!(ed.buffer(outside).is_some());
    assert_eq!(
        ed.text(),
        "alpha\nbeta\ngamma\n",
        "read from the file again"
    );
    assert_eq!(ed.session().workspaces, session.workspaces);
    ed.check_window_invariants().unwrap();

    // Not while a prompt is open.
    keys(&mut ed, "M-x");
    let notes = ed.restore_session(&session);
    assert_eq!(notes.len(), 1);
    assert!(ed.minibuffer().is_some());
}

// ----- when the world has changed --------------------------------------------------------------

// spec: core/session#R8
#[test]
fn a_file_that_is_gone_is_left_out_and_said() {
    let fs = files();
    let mut ed = busy(&fs);
    ed.save_session(SESSION).unwrap();
    fs.remove("/home/me/proj/notes.txt");
    fs.add_file("/home/me/proj/main.rs", [0xff, 0xfe, 0x00, 0x01]);

    let mut back = editor(&fs);
    let load = back.load_session(SESSION);
    assert!(load.restored);
    assert_eq!(load.notes.len(), 2, "{:?}", load.notes);
    assert!(load.notes[0].starts_with("notes.txt was not restored: "));
    assert!(load.notes[1].starts_with("main.rs was not restored: "));
    assert!(back
        .message()
        .unwrap()
        .contains("notes.txt was not restored"));
    // The rest is there: three workspaces, and the windows that showed the files show the
    // workspace's remaining buffer.
    assert_eq!(back.workspace_count(), 3);
    keys(&mut back, "s-h");
    assert_eq!(
        shape(&back.window_layout()),
        "Columns[0.70 *scratch*@12, 0.30 *scratch*@12]"
    );
    assert_eq!(back.text(), "scratch text");
    assert_eq!(back.find_file_buffer("/home/me/proj/notes.txt"), None);
    back.check_window_invariants().unwrap();
}

// spec: core/session#R10
#[test]
fn a_workspace_whose_buffers_are_all_gone_gets_a_scratch_buffer() {
    let fs = files();
    let session = SavedSession {
        workspaces: vec![SavedWorkspace {
            name: Some("7".to_owned()),
            placeholder: None,
            buffers: vec![SavedBuffer {
                ptyd: None,
                host: None,
                name: "gone.txt".to_owned(),
                content: SavedContent::File("/nowhere/gone.txt".to_owned()),
                point: 99,
                profile: None,
                marks: Vec::new(),
                modes: Default::default(),
            }],
            recent: vec![5, 0],
            windows: SavedLayout::Split {
                axis: Axis::Rows,
                children: vec![(
                    0,
                    SavedLayout::Window(SavedWindow {
                        buffer: 9,
                        point: 1000,
                        start: 1000,
                    }),
                )],
            },
            selected: 4,
            // Guests of its own workspace, or of one not in the file, are passed over.
            guests: vec![(0, 0), (5, 1)],
        }],
        current: 12,
        frames: Vec::new(),
        recent_files: Vec::new(),
        projects: Vec::new(),
        theme: Default::default(),
        font: None,
        marks: Vec::new(),
        input_method: None,
        remote_hosts: Vec::new(),
    };
    let mut ed = editor(&fs);
    let notes = ed.restore_session(&session);
    assert_eq!(notes.len(), 2, "{notes:?}");
    assert!(notes[1].contains("lost its name"), "a number is no name");
    assert_eq!(ed.workspace_count(), 1);
    assert_eq!(ed.window_count(), 1);
    assert_eq!(ed.buffer_name(ed.current_buffer()), Some("*scratch*"));
    assert_eq!((ed.text().as_str(), ed.point()), ("", 0));
    ed.check_window_invariants().unwrap();
    type_str(&mut ed, "works");
    assert_eq!(ed.text(), "works");
}

// spec: core/session#R11, core/session#R12, core/session#R13, core/session#R14, core/session#R15
// spec: core/session#R33
#[test]
fn a_missing_unreadable_or_newer_session_file_starts_fresh() {
    let fs = files();
    let mut ed = editor(&fs);
    type_str(&mut ed, "kept");

    // No file: a first start, and nothing to say.
    let load = ed.load_session(SESSION);
    assert!(!load.restored && !load.newer_version && load.notes.is_empty());
    assert_eq!(ed.message(), None);

    // A version from the future is not read, and the caller is told not to write over it.
    fs.add_file(
        SESSION,
        "(edom-session (version 99) (current 0) (workspace (hologram #t)))",
    );
    let load = ed.load_session(SESSION);
    assert!(!load.restored && load.newer_version);
    assert_eq!(load.notes.len(), 1);
    assert!(load.notes[0].contains("newer version"), "{:?}", load.notes);
    assert_eq!(
        SavedSession::from_text("(edom-session (version 99))"),
        Err(SessionError::NewerVersion(99))
    );

    // Not a session at all, not UTF-8, a directory: a note each, and the editor as it was.
    for content in [
        b"(edom-session (version 1".to_vec(),
        b"hello".to_vec(),
        b"(something-else (version 1))".to_vec(),
        b"(edom-session (current 0))".to_vec(),
        b"(edom-session (version 1) (current 0))".to_vec(),
        vec![0xff, 0xfe],
    ] {
        fs.add_file(SESSION, &content);
        let load = ed.load_session(SESSION);
        assert!(!load.restored && !load.newer_version, "{content:?}");
        assert_eq!(load.notes.len(), 1, "{content:?}");
        assert_eq!(ed.message(), Some(load.notes[0].as_str()));
    }
    let load = ed.load_session("/home/me/proj");
    assert!(!load.restored && load.notes.len() == 1);
    assert_eq!(ed.text(), "kept");
    assert_eq!(ed.workspace_count(), 1);
}

#[test]
// spec: core/session#R30
fn unknown_fields_are_passed_over_and_missing_ones_get_defaults() {
    let text = r#"
        (edom-session
         (version 1)
         (theme "solarized")
         (current 1)
         (workspace
          (colour red)
          (buffers (buffer (name "a") (text "one\ntwo") (point 2) (mood happy))
                   (buffer (name "hologram") (hologram "x"))
                   (buffer (name "b") (text "bee")))
          (recent 2 0 nonsense)
          (windows (split rows (600000 (window (buffer 1) (point 1) (pane 3)))
                               (400000 (window (buffer 0) (point 4) (start 4))))))
         (workspace (name "bare")))
    "#;
    let session = SavedSession::from_text(text).unwrap();
    assert_eq!(session.current, 1);
    assert_eq!(
        session.workspaces[0].buffers[1].content,
        SavedContent::Unknown,
        "the unknown kind keeps its place"
    );
    assert_eq!(session.workspaces[0].buffers.len(), 3);
    assert_eq!(session.workspaces[0].recent, [2, 0]);
    assert_eq!(session.workspaces[1].buffers, []);

    let mut ed = example_config::editor();
    assert_eq!(
        ed.restore_session(&session),
        ["hologram was not restored: a kind this build does not know"]
    );
    assert_eq!(ed.workspace_count(), 2);
    assert_eq!(ed.workspace_name(ed.current_workspace()), Some("bare"));
    assert_eq!(ed.buffer_name(ed.current_buffer()), Some("*scratch*"));
    keys(&mut ed, "s-h");
    // The window that showed the unknown buffer shows the workspace's first buffer.
    assert_eq!(shape(&ed.window_layout()), "Rows[0.60 a@2, 0.40 a@4]");
    assert_eq!(ed.window_top_line(ed.windows()[1]), Some(1));
    ed.check_window_invariants().unwrap();
}

#[test]
// spec: core/session#R30
fn a_buffer_of_an_unknown_kind_keeps_the_indices_after_it() {
    let text = r#"
        (edom-session
         (version 1)
         (current 0)
         (workspace
          (buffers (buffer (name "hologram") (hologram "x"))
                   (buffer (name "x") (text "ex") (point 1))
                   (buffer (name "y") (text "why") (point 1)))
          (recent 2 1)
          (selected 0)
          (windows (window (buffer 2) (point 1) (start 0))))
         (workspace
          (buffers (buffer (name "z") (text "zed")))
          (recent 0)
          (selected 0)
          (windows (split columns (500000 (window (buffer 0) (point 0) (start 0)))
                                  (500000 (window (buffer 1) (point 1) (start 0)))))
          (guests (0 1))))
    "#;
    let session = SavedSession::from_text(text).unwrap();
    let mut ed = example_config::editor();
    assert_eq!(
        ed.restore_session(&session),
        ["hologram was not restored: a kind this build does not know"]
    );
    // The window and the recent list name `y` and `x`, as the file did.
    assert_eq!(shape(&ed.window_layout()), "y@1");
    let saved = ed.session();
    let names: Vec<&str> = saved.workspaces[0]
        .buffers
        .iter()
        .map(|b| b.name.as_str())
        .collect();
    assert_eq!(names, ["x", "y"]);
    assert_eq!(saved.workspaces[0].recent, [1, 0]);
    // The other workspace's guest is `x`, the buffer at index 1 in the file.
    keys(&mut ed, "s-l");
    assert_eq!(shape(&ed.window_layout()), "Columns[0.50 z@0, 0.50 x@1]");
    ed.check_window_invariants().unwrap();
}

// spec: core/session#R1, core/session#R2, core/session#R3
#[test]
fn text_over_the_limit_is_not_kept() {
    let mut ed = example_config::editor();
    let big = "x".repeat(SESSION_TEXT_LIMIT + 1);
    let insert = Op::Insert { pos: 0, text: big };
    ed.apply_ops(1, &[insert], TxnSource::Native, None).unwrap();
    let session = ed.session();
    assert_eq!(
        session.workspaces[0].buffers[0].content,
        SavedContent::TooLarge
    );
    assert!(session.to_text().len() < 1024);
    let notes = ed.restore_session(&SavedSession::from_text(&session.to_text()).unwrap());
    assert_eq!(
        notes,
        ["The text of *scratch* was too large to keep; it is empty"]
    );
    assert_eq!(ed.text(), "");
}

// ----- pages -----------------------------------------------------------------------------------

// spec: core/session#R7
#[test]
fn a_page_comes_back_by_its_url_and_is_fetched_when_first_shown() {
    let net = Arc::new(MemNet::new());
    net.serve("https://example.test/", "text/html", "<p>hello</p>");
    let mut ed = example_config::editor();
    ed.set_fetcher(net.clone());
    keys(&mut ed, "s-L");
    let page = ed.browse("https://example.test/").unwrap();
    assert_eq!(ed.current_buffer(), page);
    keys(&mut ed, "s-h");
    let session = ed.session();
    let saved = &session.workspaces[1].buffers[0];
    assert_eq!(
        saved.content,
        SavedContent::Page("https://example.test/".to_owned())
    );

    let mut back = example_config::editor();
    back.set_fetcher(net);
    assert_eq!(back.restore_session(&session), Vec::<String>::new());
    let restored = back.workspace_current_buffer(back.workspaces()[1]).unwrap();
    assert_eq!(back.page(restored).unwrap().url(), "https://example.test/");
    assert!(back.buffer(restored).unwrap().is_read_only());
    // Nothing was fetched: its workspace is not the one on screen.
    assert_eq!(back.pending_loads(), 0);
    assert!(back.page_is_deferred(restored));
    assert_eq!(back.session(), session);
    // Going there starts the fetch, on a background thread.
    keys(&mut back, "s-l");
    assert!(!back.page_is_deferred(restored));
    assert_eq!(back.pending_loads(), 1);
    keys(&mut back, "s-h s-l");
    assert_eq!(back.pending_loads(), 1, "once");
}

/// With a host that shows web pages, a restored page comes back the way `browse-url`
/// opens one: the host's web view is asked for it and the editor fetches nothing.
/// A page is kept without its query and fragment, and pages of the private profile are not
/// kept at all (security plan P-10, F-07; WV-0034).
// spec: core/session#R1, core/session#R2, core/session#R3
#[test]
fn pages_are_kept_without_query_or_fragment_and_private_ones_not_at_all() {
    let net = Arc::new(MemNet::new());
    let mut ed = example_config::editor();
    ed.set_fetcher(net);
    ed.set_web_host(true);
    ed.browse("https://example.test/login?token=s3cret#code=abc")
        .unwrap();
    ed.browse_in_profile("https://bank.example/accounts", "private")
        .unwrap();
    let work = ed
        .browse_in_profile("https://work.example/a?q=1", "default")
        .unwrap();
    let session = ed.session();
    let pages: Vec<&SavedContent> = session
        .workspaces
        .iter()
        .flat_map(|w| w.buffers.iter())
        .map(|b| &b.content)
        .filter(|c| matches!(c, SavedContent::Page(_)))
        .collect();
    assert_eq!(
        pages,
        [
            &SavedContent::Page("https://example.test/login".to_owned()),
            &SavedContent::Page("https://work.example/a".to_owned()),
        ]
    );
    let text = session.to_text();
    assert!(
        !text.contains("s3cret") && !text.contains("bank.example"),
        "{text}"
    );
    assert_eq!(ed.web_profile(work), "default");
}

/// A page is kept without the user name and password of its address, and a backup of the
/// session written before is scrubbed of them at the next save (R65, D15).
// spec: core/session#R65, core/session#R60
#[test]
fn a_pages_user_name_and_password_are_never_written() {
    let fs = files();
    let path = std::path::Path::new("/home/me/.edom/session");
    let old = "(session (page \"https://me:hunter2@old.example/x\"))\n";
    fs.add_file("/home/me/.edom/session.bak.1", old);
    fs.add_file("/home/me/.edom/session", old);
    let mut ed = editor(&fs);
    ed.set_fetcher(Arc::new(MemNet::new()));
    ed.set_web_host(true);
    ed.browse("https://me:hunter2@example.test/inbox").unwrap();
    let text = ed.session().to_text();
    assert!(!text.contains("hunter2"), "{text}");
    assert!(text.contains("https://example.test/inbox"), "{text}");
    ed.save_session(path).unwrap();
    for n in ["session", "session.bak.1", "session.bak.2", "session.bak.3"] {
        let file = std::path::Path::new("/home/me/.edom").join(n);
        if let Ok(bytes) = edom_core::FileSystem::read(&*fs, &file, u64::MAX) {
            let text = String::from_utf8(bytes).unwrap();
            assert!(!text.contains("hunter2"), "{n}: {text}");
        }
    }
}

// spec: core/session#R7
#[test]
fn with_a_web_host_a_restored_page_is_opened_in_a_web_view() {
    use edom_core::WebCommand;

    let net = Arc::new(MemNet::new());
    let mut ed = example_config::editor();
    ed.set_fetcher(net.clone());
    ed.set_web_host(true);
    let page = ed.browse("https://example.test/").unwrap();
    assert!(ed.is_web_page(page));
    let session = ed.session();

    let mut back = example_config::editor();
    back.set_fetcher(net.clone());
    back.set_web_host(true);
    assert_eq!(back.restore_session(&session), Vec::<String>::new());
    let restored = back.current_buffer();
    assert_eq!(back.page(restored).unwrap().url(), "https://example.test/");
    assert!(back.is_web_page(restored));
    assert_eq!(back.pending_loads(), 0, "nothing is fetched by the editor");
    let commands = back.take_web_commands();
    assert!(
        matches!(
            &commands[..],
            [WebCommand::Open { buffer, url, .. }]
                if *buffer == restored && url == "https://example.test/"
        ),
        "{commands:?}"
    );
    assert_eq!(back.session(), session);

    // Without such a host the same session is fetched by the editor, as before.
    let mut plain = example_config::editor();
    plain.set_fetcher(net);
    assert_eq!(plain.restore_session(&session), Vec::<String>::new());
    assert!(!plain.is_web_page(plain.current_buffer()));
    assert_eq!(plain.pending_loads(), 1);
    assert!(plain.take_web_commands().is_empty());
}

// ----- saving ----------------------------------------------------------------------------------

// spec: core/session#R5, core/session#R17
#[test]
fn saving_goes_through_the_file_system_and_clears_the_dirty_flag() {
    let fs = files();
    let mut ed = editor(&fs);
    assert!(ed.session_is_dirty(), "never saved");
    assert_eq!(fs.file(SESSION), None, "a new editor writes nothing");
    ed.save_session(SESSION).unwrap();
    assert!(!ed.session_is_dirty());
    let saved = String::from_utf8(fs.file(SESSION).unwrap()).unwrap();
    assert_eq!(SavedSession::from_text(&saved), Ok(ed.session()));

    // Moving point and scrolling do not make it dirty; everything else a session holds does.
    let generation = ed.session_generation();
    keys(&mut ed, "C-f C-b");
    ed.request_scroll(1);
    assert_eq!(ed.session_generation(), generation);
    let dirty = |ed: &mut Editor, what: &str, act: &dyn Fn(&mut Editor)| {
        act(ed);
        assert!(ed.session_is_dirty(), "{what}");
        ed.save_session(SESSION).unwrap();
        assert!(!ed.session_is_dirty(), "{what}");
    };
    dirty(&mut ed, "typing", &|ed| type_str(ed, "x"));
    dirty(&mut ed, "undo", &|ed| {
        ed.undo();
    });
    dirty(&mut ed, "a split", &|ed| {
        ed.split_window(ed.selected_window(), Direction::Down, None)
            .unwrap();
    });
    dirty(&mut ed, "selecting a window", &|ed| {
        keys(ed, "C-x o");
    });
    dirty(&mut ed, "a new buffer", &|ed| {
        ed.create_buffer("more");
    });
    dirty(&mut ed, "switching buffers", &|ed| {
        keys(ed, "s-j");
    });
    dirty(&mut ed, "visiting a file", &|ed| {
        ed.open_file("notes.txt").unwrap();
    });
    dirty(&mut ed, "a new workspace", &|ed| {
        keys(ed, "s-L");
    });
    dirty(&mut ed, "a name", &|ed| {
        ed.rename_workspace(ed.current_workspace(), "n").unwrap();
    });
    dirty(&mut ed, "going to a workspace", &|ed| {
        keys(ed, "s-h");
    });
    dirty(&mut ed, "moving a workspace", &|ed| {
        ed.run_command("workspace-move-right", None);
    });
    dirty(&mut ed, "killing a buffer", &|ed| {
        ed.remove_buffer(ed.current_buffer()).unwrap();
    });
    dirty(&mut ed, "closing a workspace", &|ed| {
        ed.close_workspace(ed.current_workspace()).unwrap();
    });

    // A failed write is an error and the session stays dirty.
    type_str(&mut ed, "y");
    assert!(ed
        .save_session("/home/me/proj/notes.txt/session.sexp")
        .is_err());
    assert!(ed.session_is_dirty());
}

/// The property test's case (`session.proptest-regressions`, 12c85f14): `enlarge-window` in a
/// small split, then a split there, then a saved and restored session still has every window.
// spec: core/windows#R21, core/windows#R66
#[test]
fn a_window_enlarged_in_a_small_split_survives_a_restore() {
    let fs = files();
    let mut ed = editor(&fs);
    let split = |ed: &mut Editor, share: f64| {
        let _ = ed.split_window(ed.selected_window(), Direction::Down, Some(share));
    };
    split(&mut ed, 0.4);
    split(&mut ed, 0.1);
    split(&mut ed, 0.8);
    let _ = ed.split_window(ed.selected_window(), Direction::Right, Some(0.1));
    split(&mut ed, 0.1);
    // The selected window and the one under it share 0.108 of the height. Enlarging the
    // selected one must leave the other at least 0.04 (R21); on main it left 0.027, the
    // split below then made three windows in 0.108, and the restore dropped one.
    keys(&mut ed, "C-x ^");
    let smallest = ed
        .windows()
        .into_iter()
        .map(|w| ed.window_rect(w).unwrap().height)
        .fold(f64::INFINITY, f64::min);
    assert!(smallest >= 0.04 - 1e-9, "{smallest}");
    split(&mut ed, 0.1);
    let count = ed.window_count();
    let session = ed.session();
    let mut back = editor(&fs);
    assert_eq!(back.restore_session(&session), Vec::<String>::new());
    back.check_window_invariants().unwrap();
    assert_eq!(back.window_count(), count);
    assert_eq!(back.session(), session);
}

// ----- properties ------------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum Step {
    Keys(&'static str),
    Type(char),
    File(bool),
    Buffer(u8),
    Split(bool, u8),
    Rename(u8),
    Point(u8),
}

fn step() -> impl Strategy<Value = Step> {
    let commands = prop::sample::select(vec![
        "s-L", "s-H", "s-h", "s-l", "s-j", "s-k", "C-x o", "C-x 0", "C-x 1", "C-x +", "C-x ^",
        "C-x }", "C-/", "RET", "M-<", "M->", "C-n", "C-p",
    ]);
    prop_oneof![
        6 => commands.prop_map(Step::Keys),
        3 => prop::sample::select(vec!['a', 'b', ' ', 'é', '"', '\\', '(']).prop_map(Step::Type),
        1 => any::<bool>().prop_map(Step::File),
        1 => (0u8..3).prop_map(Step::Buffer),
        2 => (any::<bool>(), 1u8..10).prop_map(|(right, share)| Step::Split(right, share)),
        1 => (0u8..3).prop_map(Step::Rename),
        1 => any::<u8>().prop_map(Step::Point),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 96, ..ProptestConfig::default() })]

    /// Whatever state the editor is in, its session survives text, and restoring it gives
    /// an editor whose session is the same.
    // spec: core/session#R7, core/windows#R56, core/windows#R58, core/windows#R66
    #[test]
    fn a_restored_session_is_the_session(steps in prop::collection::vec(step(), 0..50)) {
        let fs = files();
        let mut ed = editor(&fs);
        for step in steps {
            match step {
                Step::Keys(sequence) => {
                    keys(&mut ed, sequence);
                }
                Step::Type(c) => {
                    ed.handle_key(KeyChord::char(c));
                }
                Step::File(notes) => {
                    let _ = ed.open_file(if notes { "notes.txt" } else { "main.rs" });
                }
                Step::Buffer(n) => {
                    let id = ed.create_buffer(&format!("buffer {n}"));
                    ed.switch_to_buffer(id).unwrap();
                }
                Step::Split(right, share) => {
                    let side = if right { Direction::Right } else { Direction::Down };
                    let _ = ed.split_window(ed.selected_window(), side, Some(f64::from(share) / 10.0));
                }
                Step::Rename(n) => {
                    let name = match n {
                        0 => String::new(),
                        n => format!("name {n}"),
                    };
                    let _ = ed.rename_workspace(ed.current_workspace(), &name);
                }
                Step::Point(pos) => {
                    let window = ed.windows()[usize::from(pos) % ed.window_count()];
                    let len = ed.buffer(ed.window_buffer(window).unwrap()).unwrap().len_chars();
                    ed.set_window_point(window, usize::from(pos) % (len + 1)).unwrap();
                }
            }
        }
        // Files as they are on disk: a session does not keep unsaved changes.
        for id in ed.buffers() {
            if ed.buffer_file(id).is_some() && ed.buffer_modified(id) {
                ed.revert_buffer(id).unwrap();
            }
        }
        let session = ed.session();
        let text = session.to_text();
        prop_assert_eq!(SavedSession::from_text(&text), Ok(session.clone()));

        let mut back = editor(&fs);
        let notes = back.restore_session(&session);
        prop_assert_eq!(notes, Vec::<String>::new());
        back.check_window_invariants().map_err(TestCaseError::fail)?;
        prop_assert_eq!(back.session(), session.clone());
        // And once more, from the restored editor, through a file.
        back.save_session(SESSION).unwrap();
        let mut again = editor(&fs);
        prop_assert!(again.load_session(SESSION).restored);
        prop_assert_eq!(again.session(), session);
    }
}

// spec: core/session#R1, core/session#R2, core/session#R3
#[test]
fn the_font_is_kept_and_the_default_left_out() {
    let fs = files();
    let mut ed = busy(&fs);
    assert!(!ed.session().to_text().contains("(font"));
    ed.set_font(edom_core::FontSetting {
        family: Some("JuliaMono".into()),
        points: 13.5,
        weight: 300,
        line_spacing: 2,
    });
    let text = ed.session().to_text();
    assert!(
        text.contains("(font (family \"JuliaMono\") (size 135)"),
        "{text}"
    );
    ed.save_session(SESSION).unwrap();
    let mut back = editor(&fs);
    assert!(back.load_session(SESSION).restored);
    assert_eq!(back.font(), ed.font());
}

/// The font an init file sets wins over the one the session kept, as its theme does
/// (decision 0035): changing the font in the init file takes effect at the next start.
// spec: core/session#R7
#[test]
fn an_init_files_font_wins_over_the_sessions() {
    let fs = files();
    let mut ed = busy(&fs);
    ed.set_font(edom_core::FontSetting {
        family: Some("JuliaMono".into()),
        points: 14.0,
        weight: 400,
        line_spacing: 0,
    });
    ed.save_session(SESSION).unwrap();
    let mut back = editor(&fs);
    back.while_loading_init(|ed| {
        ed.run_command_with_args(
            "package-set",
            None,
            vec![
                Value::Str(String::new()),
                Value::Str("font".into()),
                Value::Str("JetBrains Mono, JuliaMono".into()),
                Value::Str("init.rkt:5".into()),
            ],
        );
    });
    assert!(back.load_session(SESSION).restored);
    assert_eq!(
        back.font().family.as_deref(),
        Some("JetBrains Mono, JuliaMono")
    );
}

// spec: core/session#R1, core/session#R2, core/session#R3, engine/faces-themes#R46
// spec: engine/faces-themes#R82
#[test]
fn the_theme_chosen_is_kept_and_auto_is_left_out() {
    let fs = files();
    let mut ed = busy(&fs);
    assert!(!ed.session().to_text().contains("(theme"));
    let before = ed.session_generation();
    ed.set_theme_choice(ThemeChoice::Dark);
    assert_ne!(ed.session_generation(), before, "a choice is worth saving");
    let text = ed.session().to_text();
    assert!(text.contains("(theme \"edom-dark\")"), "{text}");
    ed.save_session(SESSION).unwrap();
    let mut back = editor(&fs);
    assert_eq!(back.theme_choice(), ThemeChoice::Auto);
    assert!(back.load_session(SESSION).restored);
    assert_eq!(back.theme_choice(), ThemeChoice::Dark);
    // A theme by name, and the light one used last, which auto follows.
    back.load_theme("paper").unwrap();
    back.load_theme("ember").unwrap();
    let text = back.session().to_text();
    assert!(text.contains("(theme \"ember\")"), "{text}");
    assert!(text.contains("(theme-light \"paper\")"), "{text}");
    assert!(text.contains("(theme-dark \"ember\")"), "{text}");
    back.save_session(SESSION).unwrap();
    let mut again = editor(&fs);
    assert!(again.load_session(SESSION).restored);
    assert_eq!(again.theme().name, "ember");
    again.load_theme("auto").unwrap();
    again.set_system_appearance(edom_core::Appearance::Light);
    assert_eq!(again.theme().name, "paper");
    // The old names of the first two themes still read; one this build does not know
    // leaves the theme on auto.
    let old = text.replace("(theme \"ember\")", "(theme \"dark\")");
    let mut from_old = editor(&fs);
    from_old.restore_session(&SavedSession::from_text(&old).unwrap());
    assert_eq!(from_old.theme().name, "ember");
    let odd = text.replace("(theme \"ember\")", "(theme \"sepia\")");
    let mut from_odd = editor(&fs);
    from_odd.restore_session(&SavedSession::from_text(&odd).unwrap());
    assert_eq!(from_odd.theme_choice(), ThemeChoice::Auto);
}
