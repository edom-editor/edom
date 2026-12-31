//! Web pages shown by a host's web view, without a host: the test plays the host. It takes
//! the editor's commands, reports events and feeds the messages a page's script would post
//! (`core/src/web/edom.js`; the files in `tests/web/` were recorded from the real script
//! in a WKWebView by `shell/tests/web.rs`).

use edom_example_config as example_config;

use std::time::{Duration, Instant};

use edom_core::{
    Authority, BufferId, Editor, Effect, EvilState, KeyChord, KeyOutcome, KeySeq, MemNet, NodeId,
    Role, Value, WebCommand, WebEvent, WebPhase, WEB_ID_ATTR, WEB_INSERT_LAYER, WEB_NORMAL_LAYER,
    WEB_PASS_KEY,
};

const URL: &str = "https://example.test/start";

fn key(ed: &mut Editor, keys: &str) -> KeyOutcome {
    let keys: KeySeq = keys.parse().expect("key syntax");
    let mut outcome = KeyOutcome::Pending;
    for chord in keys.chords() {
        outcome = ed.handle_key(*chord);
    }
    outcome
}

fn chord(text: &str) -> KeyChord {
    text.parse().expect("a chord")
}

/// An editor whose host shows web pages and whose own network is empty, so that a fetch
/// by mistake fails instead of leaving the machine.
fn editor() -> Editor {
    let mut ed = example_config::editor();
    ed.set_fetcher(std::sync::Arc::new(MemNet::new()));
    ed.set_web_host(true);
    ed
}

/// Open `URL` and report the view's first load as a host would.
fn open(ed: &mut Editor) -> BufferId {
    let buffer = ed.browse(URL).expect("the page opens");
    assert_eq!(
        ed.take_web_commands(),
        [WebCommand::Open {
            buffer,
            url: URL.to_owned(),
            profile: "default".to_owned(),
        }]
    );
    state(ed, buffer, WebPhase::Started, URL, None, true, &[URL], 0);
    state(ed, buffer, WebPhase::Committed, URL, None, true, &[URL], 0);
    state(
        ed,
        buffer,
        WebPhase::Finished,
        URL,
        Some("Start"),
        false,
        &[URL],
        0,
    );
    buffer
}

#[allow(clippy::too_many_arguments)]
fn state(
    ed: &mut Editor,
    buffer: BufferId,
    phase: WebPhase,
    url: &str,
    title: Option<&str>,
    loading: bool,
    history: &[&str],
    index: usize,
) {
    ed.web_event(
        buffer,
        WebEvent::State {
            phase,
            url: Some(url.to_owned()),
            title: title.map(str::to_owned),
            loading,
            history: history.iter().map(|url| (*url).to_owned()).collect(),
            index,
        },
    );
}

/// Feed a message of the page's script and wait until the mirror thread's work on it has
/// been applied: `done` says when.
fn message(ed: &mut Editor, buffer: BufferId, text: &str, done: impl Fn(&Editor) -> bool) {
    ed.web_event(buffer, WebEvent::Message(text.to_owned()));
    let start = Instant::now();
    loop {
        ed.poll_background();
        if done(ed) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the message was not applied: {text}\nstats {:?}, last error {:?}",
            ed.web_mirror_stats(buffer),
            ed.web_last_error(buffer)
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn snapshots(ed: &Editor, buffer: BufferId) -> u64 {
    ed.web_mirror_stats(buffer)
        .map_or(0, |stats| stats.snapshots)
}

fn patches(ed: &Editor, buffer: BufferId) -> u64 {
    ed.web_mirror_stats(buffer).map_or(0, |stats| stats.patches)
}

fn dropped(ed: &Editor, buffer: BufferId) -> u64 {
    ed.web_mirror_stats(buffer).map_or(0, |stats| stats.dropped)
}

const SNAPSHOT: &str = r#"(snap "1000-1" 0 (o 1 "body") (o 2 "h1") "Start" c (o 3 "nav" "aria-label" "Pages") (o 4 "a" "id" "next" "href" "https://example.test/next") "Next page" c " " (o 5 "a" "href" "https://example.test/other") "Other" c c (o 6 "p") "Some text." c (o 7 "ul" "id" "list") (o 8 "li") "one" c c (o 9 "form") (o 10 "input" "name" "q" "type" "text") c (o 11 "button") "Send" c c c)"#;

fn snapshot(ed: &mut Editor, buffer: BufferId) {
    let before = snapshots(ed, buffer);
    message(ed, buffer, SNAPSHOT, |ed| snapshots(ed, buffer) > before);
}

fn text(ed: &Editor, buffer: BufferId) -> String {
    ed.buffer(buffer).expect("the buffer").text()
}

/// The command `keys` would run in the current buffer.
fn described(ed: &Editor, keys: &str) -> String {
    ed.describe_key(&keys.parse().expect("key syntax"))
        .expect("the key is bound")
        .command
}

/// What the core told the page's script through its channel ([`WebCommand::Tell`]).
fn tells(commands: &[WebCommand]) -> Vec<&str> {
    commands
        .iter()
        .filter_map(|command| match command {
            WebCommand::Tell { message, .. } => Some(message.as_str()),
            _ => None,
        })
        .collect()
}

fn evals(commands: &[WebCommand]) -> Vec<&str> {
    commands
        .iter()
        .filter_map(|command| match command {
            WebCommand::Eval { script, .. } => Some(script.as_str()),
            _ => None,
        })
        .collect()
}

// ----- the host interface ------------------------------------------------------------------

// spec: web/browser#R1
#[test]
fn without_a_web_host_a_page_is_fetched_and_rendered_here() {
    let mut ed = example_config::editor();
    ed.set_fetcher(std::sync::Arc::new(MemNet::new()));
    let buffer = ed.browse(URL).unwrap();
    assert!(!ed.is_web_page(buffer));
    assert!(ed.take_web_commands().is_empty());
    assert_eq!(ed.pending_loads(), 1);
    assert!(!ed.page(buffer).unwrap().is_web());
}

// spec: web/browser#R1, web/browser#R2, web/browser#R3
#[test]
fn with_a_web_host_a_page_is_the_hosts_to_show() {
    let mut ed = editor();
    let buffer = open(&mut ed);
    assert!(ed.is_web_page(buffer));
    assert_eq!(ed.web_pages(), [buffer]);
    // Nothing was fetched here.
    assert_eq!(ed.pending_loads(), 0);
    let page = ed.page(buffer).unwrap();
    assert!(page.is_web());
    assert_eq!(page.url(), URL);
    assert_eq!(page.title(), Some("Start"));
    assert_eq!(page.loading(), None);
    assert_eq!(page.history(), [URL]);
    assert_eq!(ed.buffer_name(buffer), Some("Start"));
    assert_eq!(ed.current_buffer(), buffer);
    assert!(ed.buffer(buffer).unwrap().is_read_only());
}

// spec: web/browser#R1
#[test]
fn a_file_is_still_rendered_here_in_a_buffer_of_its_own() {
    let mut ed = editor();
    let web = open(&mut ed);
    let file = ed.browse("file:///nowhere/page.html").unwrap();
    assert_ne!(file, web);
    assert!(!ed.is_web_page(file));
    assert!(ed.take_web_commands().is_empty());
    // And from there a web URL goes back to a web page of its own, not into the file's
    // buffer.
    let other = ed.browse("https://example.test/again").unwrap();
    assert!(ed.is_web_page(other));
    assert_ne!(other, file);
}

// spec: web/browser#R5, web/browser#R6, web/browser#R8, web/browser#R9
#[test]
fn loading_shows_in_the_page_and_the_title_names_the_buffer() {
    let mut ed = editor();
    let buffer = ed.browse(URL).unwrap();
    assert_eq!(ed.page(buffer).unwrap().loading(), Some(URL));
    assert_eq!(ed.buffer_name(buffer), Some(URL));
    state(
        &mut ed,
        buffer,
        WebPhase::Committed,
        URL,
        None,
        true,
        &[URL],
        0,
    );
    assert_eq!(ed.page(buffer).unwrap().loading(), Some(URL));
    state(
        &mut ed,
        buffer,
        WebPhase::Finished,
        URL,
        Some(" A title "),
        false,
        &[URL],
        0,
    );
    assert_eq!(ed.page(buffer).unwrap().loading(), None);
    assert_eq!(ed.buffer_name(buffer), Some("A title"));
    assert_eq!(ed.message(), Some(&*format!("Loaded {URL}")));
    // A page that changes its title later says so through its script.
    message(
        &mut ed,
        buffer,
        r#"(meta "1000-1" "https://example.test/start#part" "Another title")"#,
        |ed| ed.buffer_name(buffer) == Some("Another title"),
    );
    assert_eq!(
        ed.page(buffer).unwrap().url(),
        "https://example.test/start#part"
    );
}

// spec: web/browser#R7
#[test]
fn the_views_history_is_the_history_and_back_and_forward_ask_the_view() {
    let mut ed = editor();
    ed.set_evil(true);
    let buffer = open(&mut ed);
    // No earlier page yet.
    assert!(matches!(key(&mut ed, "H"), KeyOutcome::Failed { .. }));
    assert!(ed.take_web_commands().is_empty());

    // The page navigates by itself (a click in it): the view reports its history.
    let next = "https://example.test/next";
    state(
        &mut ed,
        buffer,
        WebPhase::Committed,
        next,
        None,
        true,
        &[URL, next],
        1,
    );
    state(
        &mut ed,
        buffer,
        WebPhase::Finished,
        next,
        Some("Next"),
        false,
        &[URL, next],
        1,
    );
    let page = ed.page(buffer).unwrap();
    assert_eq!(page.history(), [URL, next]);
    assert_eq!(page.history_index(), 1);
    assert_eq!(page.url(), next);

    assert!(matches!(key(&mut ed, "H"), KeyOutcome::Ran { .. }));
    assert_eq!(
        ed.take_web_commands(),
        [WebCommand::Go { buffer, steps: -1 }]
    );
    assert_eq!(ed.page(buffer).unwrap().loading(), Some(URL));
    state(
        &mut ed,
        buffer,
        WebPhase::Finished,
        URL,
        Some("Start"),
        false,
        &[URL, next],
        0,
    );
    assert_eq!(ed.page(buffer).unwrap().history_index(), 0);

    key(&mut ed, "L");
    assert_eq!(
        ed.take_web_commands(),
        [WebCommand::Go { buffer, steps: 1 }]
    );
    state(
        &mut ed,
        buffer,
        WebPhase::Finished,
        next,
        Some("Next"),
        false,
        &[URL, next],
        1,
    );

    // `H H` typed before the view has moved: two entries back from where the view is,
    // whatever it says in between about where it still is.
    let third = "https://example.test/third";
    let all = [URL, next, third];
    let finished = WebPhase::Finished;
    state(
        &mut ed,
        buffer,
        finished,
        third,
        Some("Third"),
        false,
        &all,
        2,
    );
    key(&mut ed, "H");
    state(
        &mut ed,
        buffer,
        WebPhase::Started,
        third,
        None,
        true,
        &all,
        2,
    );
    assert_eq!(ed.page(buffer).unwrap().history_index(), 1);
    key(&mut ed, "H");
    assert_eq!(
        ed.take_web_commands(),
        [
            WebCommand::Go { buffer, steps: -1 },
            WebCommand::Go { buffer, steps: -2 }
        ]
    );
    assert_eq!(ed.page(buffer).unwrap().loading(), Some(URL));
    state(
        &mut ed,
        buffer,
        WebPhase::Committed,
        URL,
        None,
        true,
        &all,
        0,
    );
    state(
        &mut ed,
        buffer,
        finished,
        URL,
        Some("Start"),
        false,
        &all,
        0,
    );
    assert_eq!(ed.page(buffer).unwrap().history_index(), 0);
    key(&mut ed, "L");
    assert_eq!(
        ed.take_web_commands(),
        [WebCommand::Go { buffer, steps: 1 }]
    );
    state(
        &mut ed,
        buffer,
        finished,
        next,
        Some("Next"),
        false,
        &all,
        1,
    );

    key(&mut ed, "R");
    assert_eq!(ed.take_web_commands(), [WebCommand::Reload { buffer }]);
    // `C-g` stops a load, as for a page fetched here.
    key(&mut ed, "C-g");
    assert_eq!(ed.take_web_commands(), [WebCommand::Stop { buffer }]);
    assert_eq!(ed.page(buffer).unwrap().loading(), None);
}

#[test]
fn another_url_in_a_web_page_loads_in_the_same_view() {
    let mut ed = editor();
    let buffer = open(&mut ed);
    let again = ed.browse("example.test/again").unwrap();
    assert_eq!(again, buffer);
    assert_eq!(
        ed.take_web_commands(),
        [WebCommand::Open {
            buffer,
            url: "https://example.test/again".to_owned(),
            profile: "default".to_owned(),
        }]
    );
}

// spec: web/browser#R4
#[test]
fn killing_the_buffer_closes_the_view() {
    let mut ed = editor();
    let buffer = open(&mut ed);
    ed.remove_buffer(buffer).unwrap();
    assert_eq!(ed.take_web_commands(), [WebCommand::Close { buffer }]);
    assert!(ed.web_pages().is_empty());
    // A late word from the view is about nothing.
    ed.web_event(buffer, WebEvent::Message(SNAPSHOT.to_owned()));
    ed.poll_background();
}

// spec: web/browser#R11, web/browser-security#R30, web/browser-security#R31
#[test]
fn every_navigation_of_a_view_passes_the_check() {
    let mut ed = editor();
    let buffer = open(&mut ed);
    assert!(ed.web_navigation(buffer, "https://example.test/next", true, false));
    assert!(ed.web_navigation(buffer, "http://example.test/frame", false, false));
    assert!(ed.web_navigation(buffer, "about:blank", false, false));
    assert!(!ed.web_navigation(buffer, "mailto:someone@example.test", true, false));
    assert!(ed.message().unwrap().contains("no support for mailto"));
    assert!(!ed.web_navigation(buffer, "not a url", true, false));
    assert!(ed.take_web_commands().is_empty());
    // A link that asks for a new window is let through: the host makes the window's
    // view, and the page for it comes from `web_popup` (P-04). Nothing is loaded here.
    assert!(ed.web_navigation(buffer, "https://example.test/popup", true, true));
    assert!(ed.web_navigation(buffer, "about:blank", true, true));
    // Of `about:` URLs a new window may have only `about:blank` (WV-0032); a page or a
    // frame may go to the others.
    assert!(!ed.web_navigation(buffer, "about:srcdoc", true, true));
    assert!(!ed.web_navigation(buffer, "about:config", false, true));
    assert!(ed.web_navigation(buffer, "about:srcdoc", false, false));
    assert!(!ed.web_navigation(buffer, "data:text/html,x", true, true));
    assert!(!ed.web_navigation(buffer, "mailto:x@example.test", true, true));
    assert!(ed.take_web_commands().is_empty());
    // A buffer that is no web page is asked about nothing.
    assert!(!ed.web_navigation(1, "https://example.test/", true, false));
}

// ----- keys --------------------------------------------------------------------------------

#[test]
fn in_normal_state_edoms_keys_apply_on_a_web_page() {
    let mut ed = editor();
    ed.set_evil(true);
    let buffer = open(&mut ed);
    assert_eq!(ed.web_keys_owner(), None);
    for (keys, command, layer) in [
        ("j", "web-scroll-down", WEB_NORMAL_LAYER),
        ("k", "web-scroll-up", WEB_NORMAL_LAYER),
        ("g g", "web-scroll-top", WEB_NORMAL_LAYER),
        ("G", "web-scroll-bottom", WEB_NORMAL_LAYER),
        ("f", "web-hint", WEB_NORMAL_LAYER),
        ("/", "web-find", WEB_NORMAL_LAYER),
        ("n", "web-find-next", WEB_NORMAL_LAYER),
        ("i", "web-insert", WEB_NORMAL_LAYER),
        ("y y", "web-copy-url", WEB_NORMAL_LAYER),
        ("H", "browse-back", "page/normal"),
        ("L", "browse-forward", "page/normal"),
        ("R", "browse-reload", "page/normal"),
        ("o", "browse-url", "page/normal"),
        ("TAB", "next-link", "page"),
        ("s-l", "workspace-right", "global"),
        ("M-x", "execute-extended-command", "global"),
    ] {
        let described = ed
            .describe_key(&keys.parse().unwrap())
            .unwrap_or_else(|| panic!("{keys} is bound"));
        assert_eq!(described.command, command, "{keys}");
        assert_eq!(described.layer, layer, "{keys}");
        assert!(described.spec.is_some(), "{keys}");
    }
    // The page layers apply before the page has been mirrored: there is no moment in
    // which `j` moves an invisible cursor.
    assert!(ed
        .tree()
        .rendered_form(ed.buffer_document(buffer).unwrap())
        .is_none());
    // The leader still leads.
    assert!(ed.describe_key(&"SPC h k".parse().unwrap()).is_some());
}

// spec: web/browser#R60, web/browser#R74, web/browser#R75
#[test]
fn scrolling_commands_scroll_the_view() {
    let mut ed = editor();
    ed.set_evil(true);
    let buffer = open(&mut ed);
    let window = ed.selected_window();
    ed.set_window_size(window, 40, 80).unwrap();
    key(&mut ed, "j");
    key(&mut ed, "2 k");
    key(&mut ed, "C-d");
    key(&mut ed, "G");
    key(&mut ed, "g g");
    let commands = ed.take_web_commands();
    assert_eq!(
        evals(&commands),
        [
            "window.__edom && __edom.scrollLines(3, 40)",
            "window.__edom && __edom.scrollLines(-6, 40)",
            "window.__edom && __edom.scrollScreens(0.5)",
            "window.__edom && __edom.scrollTo(true)",
            "window.__edom && __edom.scrollTo(false)",
        ]
    );
    // Nothing is asked of a host's own view for a web page, and point stays put.
    assert!(ed.take_window_scrolls().is_empty());
    assert_eq!(ed.buffer(buffer).unwrap().point(), 0);
}

// spec: web/browser#R60
#[test]
fn with_key_releases_j_and_k_scroll_for_as_long_as_they_are_held() {
    let mut ed = editor();
    ed.set_evil(true);
    let buffer = open(&mut ed);
    ed.set_key_releases(true);
    let scrolls = |ed: &mut Editor| -> Vec<(bool, bool, bool)> {
        ed.take_web_commands()
            .into_iter()
            .filter_map(|command| match command {
                WebCommand::KeyScroll {
                    down,
                    pressed,
                    repeat,
                    ..
                } => Some((down, pressed, repeat)),
                WebCommand::Eval { script, .. } => panic!("a script was run: {script}"),
                _ => None,
            })
            .collect()
    };
    // Down, the keyboard repeating, up.
    key(&mut ed, "j");
    key(&mut ed, "j");
    ed.key_released(chord("j"));
    assert_eq!(
        scrolls(&mut ed),
        [
            (true, true, false),
            (true, true, true),
            (true, false, false)
        ]
    );
    // A release of a key that scrolls nothing is nothing.
    ed.key_released(chord("j"));
    ed.key_released(chord("x"));
    assert!(scrolls(&mut ed).is_empty());
    // Another key while one is held ends the scroll before it is handled.
    key(&mut ed, "k");
    key(&mut ed, "j");
    assert_eq!(
        scrolls(&mut ed),
        [
            (false, true, false),
            (false, false, false),
            (true, true, false)
        ]
    );
    // So does the window losing the keyboard.
    ed.keys_released();
    assert_eq!(scrolls(&mut ed), [(true, false, false)]);
    // With a count the page scrolls by lines, as it does for a host without releases.
    key(&mut ed, "4 j");
    assert_eq!(
        evals(&ed.take_web_commands()),
        ["window.__edom && __edom.scrollLines(12, 24)"]
    );
    // A buffer that goes away while its key is held asks nothing of a view that is gone.
    key(&mut ed, "j");
    ed.take_web_commands();
    ed.remove_buffer(buffer).unwrap();
    ed.key_released(chord("j"));
    assert!(ed
        .take_web_commands()
        .iter()
        .all(|command| !matches!(command, WebCommand::KeyScroll { .. })));
}

// spec: web/browser#R74, web/browser#R75
#[test]
fn d_and_u_scroll_half_a_screen_and_start_no_operator() {
    let mut ed = editor();
    ed.set_evil(true);
    let buffer = open(&mut ed);
    snapshot(&mut ed, buffer);
    ed.take_web_commands();
    key(&mut ed, "d");
    assert_eq!(ed.evil_pending_operator(), None);
    key(&mut ed, "3 u");
    key(&mut ed, "C-f");
    key(&mut ed, "C-b");
    assert_eq!(
        evals(&ed.take_web_commands()),
        [
            "window.__edom && __edom.scrollScreens(0.5)",
            "window.__edom && __edom.scrollScreens(-1.5)",
            "window.__edom && __edom.scrollScreens(0.9)",
            "window.__edom && __edom.scrollScreens(-0.9)",
        ]
    );
    assert_eq!(described(&ed, "d"), "web-scroll-half-down");
}

// spec: web/browser#R76
#[test]
fn zoom_is_the_page_buffers_and_is_asked_of_the_view() {
    let mut ed = editor();
    ed.set_evil(true);
    let buffer = open(&mut ed);
    assert_eq!(ed.web_zoom(buffer), Some(100));
    key(&mut ed, "+");
    key(&mut ed, "s-=");
    key(&mut ed, "-");
    key(&mut ed, "=");
    let zooms: Vec<u32> = ed
        .take_web_commands()
        .into_iter()
        .filter_map(|command| match command {
            WebCommand::Zoom { percent, .. } => Some(percent),
            _ => None,
        })
        .collect();
    assert_eq!(zooms, [110, 125, 110, 100]);
    assert_eq!(ed.web_zoom(buffer), Some(100));
    for _ in 0..40 {
        key(&mut ed, "-");
    }
    assert_eq!(ed.web_zoom(buffer), Some(edom_core::WEB_ZOOM_MIN));
    assert_eq!(ed.message(), Some("Zoom 30%"));
    // The page keeps the size keys while it has the keyboard.
    key(&mut ed, "i");
    assert_eq!(ed.web_key_goes_to_page(chord("s-=")), None);
}

// spec: web/browser#R77, web/browser#R79
#[test]
fn visual_state_on_a_web_page_moves_the_pages_selection() {
    let mut ed = editor();
    ed.set_evil(true);
    let buffer = open(&mut ed);
    snapshot(&mut ed, buffer);
    ed.take_web_commands();
    let point = ed.buffer(buffer).unwrap().point();

    key(&mut ed, "v");
    assert_eq!(ed.evil_state(), Some(EvilState::Visual { linewise: false }));
    assert!(!ed.web_hinting(), "the page has not said it has no cursor");
    key(&mut ed, "l");
    key(&mut ed, "3 w");
    key(&mut ed, "1 0 j");
    key(&mut ed, "0");
    key(&mut ed, "$");
    key(&mut ed, "g g");
    key(&mut ed, "G");
    key(&mut ed, "}");
    key(&mut ed, "o");
    assert_eq!(
        evals(&ed.take_web_commands()),
        [
            "window.__edom && __edom.visual(false)",
            "window.__edom && __edom.select('forward', 'character', 1)",
            "window.__edom && __edom.select('forward', 'word', 3)",
            "window.__edom && __edom.select('forward', 'line', 10)",
            "window.__edom && __edom.select('backward', 'lineboundary', 1)",
            "window.__edom && __edom.select('forward', 'lineboundary', 1)",
            "window.__edom && __edom.select('backward', 'documentboundary', 1)",
            "window.__edom && __edom.select('forward', 'documentboundary', 1)",
            "window.__edom && __edom.paragraph(true, 1, true)",
            "window.__edom && __edom.selectSwap()",
        ]
    );
    // The mirror's own point has not moved: the selection is the page's.
    assert_eq!(ed.buffer(buffer).unwrap().point(), point);
    assert_eq!(described(&ed, "j"), "web-select-next-line");

    // `y` asks the page for the text and leaves visual state; the answer is the kill.
    key(&mut ed, "y");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert_eq!(
        evals(&ed.take_web_commands()),
        ["window.__edom && __edom.selectYank()"]
    );
    let kills = ed.kill_ring().len();
    message(&mut ed, buffer, r#"(sel "1000-1" 1 "Some text.")"#, |ed| {
        ed.kill_ring().len() > kills
    });
    assert_eq!(
        ed.kill_ring().last().map(String::as_str),
        Some("Some text.")
    );
    assert_eq!(ed.message(), Some("Copied 10 characters"));

    // Linewise, and ESC leaves a caret behind.
    key(&mut ed, "V");
    assert_eq!(ed.evil_state(), Some(EvilState::Visual { linewise: true }));
    key(&mut ed, "j");
    key(&mut ed, "ESC");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert_eq!(
        evals(&ed.take_web_commands()),
        [
            "window.__edom && __edom.visual(true)",
            "window.__edom && __edom.select('forward', 'line', 1)",
            "window.__edom && __edom.selectEnd()",
        ]
    );
}

// spec: web/browser#R72, web/browser#R78
#[test]
fn without_a_cursor_in_view_visual_state_asks_where_with_marks() {
    let mut ed = editor();
    ed.set_evil(true);
    let buffer = open(&mut ed);
    snapshot(&mut ed, buffer);
    ed.take_web_commands();
    key(&mut ed, "V");
    assert!(matches!(ed.evil_state(), Some(EvilState::Visual { .. })));
    // The page answers that it has no cursor in view: back to normal state, and marks.
    message(&mut ed, buffer, r#"(sel "1000-1" 0 "line")"#, |ed| {
        ed.web_hinting()
    });
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert_eq!(
        evals(&ed.take_web_commands()),
        [
            "window.__edom && __edom.visual(true)",
            "window.__edom && __edom.marks()"
        ]
    );
    message(
        &mut ed,
        buffer,
        r#"(hints "1000-1" ("a" 0 "mark" "Start") ("s" 1 "mark" "Some text."))"#,
        |ed| ed.web_hints().is_some(),
    );
    key(&mut ed, "s");
    assert!(!ed.web_hinting());
    assert_eq!(ed.evil_state(), Some(EvilState::Visual { linewise: true }));
    assert_eq!(ed.message(), Some("Cursor at: Some text."));
    assert_eq!(
        evals(&ed.take_web_commands()),
        ["window.__edom && __edom.markChosen(\"1000-1\", 1, 2)"]
    );
}

// spec: web/browser#R72, web/browser#R78
#[test]
fn m_puts_the_pages_cursor_at_a_mark_without_clicking_or_selecting() {
    let mut ed = editor();
    ed.set_evil(true);
    let buffer = open(&mut ed);
    snapshot(&mut ed, buffer);
    ed.take_web_commands();
    key(&mut ed, "m");
    assert!(ed.web_hinting());
    assert_eq!(described(&ed, "m"), "web-hint-key");
    message(
        &mut ed,
        buffer,
        r#"(hints "1000-1" ("a" 0 "mark" "Start") ("s" 1 "mark" "Some text."))"#,
        |ed| ed.web_hints().is_some(),
    );
    key(&mut ed, "a");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert_eq!(
        evals(&ed.take_web_commands()),
        [
            "window.__edom && __edom.marks()",
            "window.__edom && __edom.markChosen(\"1000-1\", 0, 0)"
        ]
    );
    // A page with no text in view says so with an empty answer.
    key(&mut ed, "m");
    message(&mut ed, buffer, r#"(hints "1000-1")"#, |ed| {
        !ed.web_hinting()
    });
    assert_eq!(ed.message(), Some("No text in view"));
    // ESC gives up, and the labels are taken away.
    key(&mut ed, "m");
    key(&mut ed, "ESC");
    assert!(!ed.web_hinting());
    assert!(tells(&ed.take_web_commands()).contains(&r#"["clearHints"]"#));
}

// spec: web/browser#R46, web/browser#R49, web/browser#R50, web/browser#R51, web/browser#R53
// spec: web/browser#R54, web/browser#R55, web/browser#R56, web/browser#R58, web/browser#R61
// spec: web/browser#R169
#[test]
fn insert_state_gives_the_keyboard_to_the_page_and_escape_takes_it_back() {
    let mut ed = editor();
    ed.set_evil(true);
    let buffer = open(&mut ed);
    key(&mut ed, "i");
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    assert_eq!(ed.web_keys_owner(), Some(buffer));

    // Every key but the ones bound in web/insert belongs to the page, and describe-key
    // says so.
    for keys in ["a", "j", "RET", "TAB", "C-a", "DEL", "/", "C-x", "s-u"] {
        let described = ed.describe_key(&keys.parse().unwrap()).unwrap();
        assert_eq!(described.command, WEB_PASS_KEY, "{keys}");
        assert_eq!(described.layer, WEB_INSERT_LAYER, "{keys}");
        assert_eq!(ed.web_key_goes_to_page(chord(keys)), Some(buffer), "{keys}");
    }
    for (keys, command) in [
        ("ESC", "web-normal"),
        ("s-c", "web-copy"),
        ("s-v", "web-paste"),
        ("s-h", "workspace-left"),
        ("s-l", "workspace-right"),
        ("M-x", "execute-extended-command"),
    ] {
        let described = ed.describe_key(&keys.parse().unwrap()).unwrap();
        assert_eq!(described.command, command, "{keys}");
        assert_eq!(described.layer, WEB_INSERT_LAYER, "{keys}");
        assert_eq!(ed.web_key_goes_to_page(chord(keys)), None, "{keys}");
    }
    let kept = ed.web_kept_keys();
    assert!(kept.contains(&chord("ESC")) && kept.contains(&chord("M-x")));
    // The shadow list of describe-key has the one layer that is consulted.
    assert_eq!(ed.key_bindings(&"a".parse().unwrap()).len(), 1);

    // A key that reaches the editor anyway (a host without a keyboard, a test) is typed
    // into the page's focused field.
    ed.take_web_commands();
    assert!(matches!(key(&mut ed, "a"), KeyOutcome::Ran { command } if command == WEB_PASS_KEY));
    assert_eq!(
        evals(&ed.take_web_commands()),
        [r#"window.__edom && __edom.type("a")"#]
    );
    // The page's text is not the buffer's to edit.
    assert_eq!(text(&ed, buffer), "");

    // ESC takes the keyboard back and only that: the page keeps its focus, so a menu or
    // a list of suggestions it shows stays open (WV-0062).
    key(&mut ed, "ESC");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert_eq!(ed.web_keys_owner(), None);
    assert!(
        ed.take_web_commands().is_empty(),
        "nothing sent to the page"
    );
    assert_eq!(ed.web_focus_kept(), Some(buffer));
    assert_eq!(ed.web_key_goes_to_page(chord("a")), None);
    assert_eq!(
        ed.describe_key(&"j".parse().unwrap()).unwrap().command,
        "web-scroll-down"
    );
    // ESC again, in normal state, is the page's.
    assert!(matches!(key(&mut ed, "ESC"), KeyOutcome::Ran { command } if command == "web-escape"));
    assert_eq!(
        ed.take_web_commands(),
        [WebCommand::Key {
            buffer,
            chord: chord("ESC")
        }]
    );
    assert_eq!(ed.web_focus_kept(), Some(buffer), "still the page's focus");
    // Scrolling with the arrow keys takes the focus out of the field first, so that the
    // keys do not move its caret.
    key(&mut ed, "j");
    assert_eq!(
        evals(&ed.take_web_commands()),
        [
            "window.__edom && __edom.blur()",
            "window.__edom && __edom.scrollLines(3, 24)"
        ]
    );
    assert_eq!(ed.web_focus_kept(), None);
    // Typing again gives the page the keyboard, in the field it kept.
    key(&mut ed, "i");
    assert_eq!(ed.web_keys_owner(), Some(buffer));
    assert_eq!(ed.web_focus_kept(), None);
}

/// The core has no HTML parser (the engine installs one), so here the reader is checked as
/// the HTML it writes; `engine/tests/web_surfaces.rs` checks the buffer it becomes.
// spec: web/browser#R113
#[test]
fn the_reader_writes_the_article_without_the_pages_navigation_and_forms() {
    let mut ed = editor();
    ed.set_evil(true);
    let buffer = open(&mut ed);
    // Nothing mirrored yet: nothing to read.
    assert_eq!(ed.web_reader_html(buffer), None);
    assert!(matches!(key(&mut ed, "g r"), KeyOutcome::Failed { .. }));
    snapshot(&mut ed, buffer);
    let html = ed.web_reader_html(buffer).expect("an article");
    assert!(html.contains("<title>Reader: Start</title>"), "{html}");
    assert!(html.contains("<p>Some text.</p>"), "{html}");
    assert!(html.contains("<ul><li>one</li></ul>"), "{html}");
    // The navigation, with its links, and the form are left out.
    assert!(!html.contains("Next page"), "{html}");
    assert!(!html.contains("Send"), "{html}");
    assert!(!html.contains("<form"), "{html}");
    assert_eq!(described(&ed, "g r"), "web-reader");

    // A page with an article is read as that article; links are made absolute and text
    // is escaped.
    message(
        &mut ed,
        buffer,
        r#"(snap "1000-2" 0 (o 1 "body") (o 2 "header") "Site name" c (o 3 "article") (o 4 "h2") "Story" c (o 5 "p") "a < b & c " (o 6 "a" "href" "/more?x=1&y=2") "more" c c c (o 7 "aside") "Related" c c)"#,
        |ed| text(ed, buffer).contains("Story"),
    );
    let html = ed.web_reader_html(buffer).expect("an article");
    assert!(html.contains("<h2>Story</h2>"), "{html}");
    assert!(html.contains("a &lt; b &amp; c "), "{html}");
    assert!(
        html.contains(r#"<a href="https://example.test/more?x=1&amp;y=2">more</a>"#),
        "{html}"
    );
    assert!(!html.contains("Site name"), "{html}");
    assert!(!html.contains("Related"), "{html}");
}

// spec: web/browser#R185
#[test]
fn the_reader_keeps_only_web_addresses_as_links() {
    let mut ed = editor();
    let buffer = open(&mut ed);
    message(
        &mut ed,
        buffer,
        r#"(snap "1000-1" 0 (o 1 "body") (o 2 "article") (o 3 "p") (o 4 "a" "href" "file:///etc/passwd") "file" c (o 5 "a" "href" "javascript:alert(1)") "script" c (o 6 "a" "href" "data:text/html,hi") "data" c (o 7 "a" "href" "http://site.test/") "web" c c c c)"#,
        |ed| text(ed, buffer).contains("web"),
    );
    let html = ed.web_reader_html(buffer).expect("an article");
    assert!(html.contains("<a>file</a>"), "{html}");
    assert!(html.contains("<a>script</a>"), "{html}");
    assert!(html.contains("<a>data</a>"), "{html}");
    assert!(
        html.contains(r#"<a href="http://site.test/">web</a>"#),
        "{html}"
    );
}

// spec: web/browser#R183
#[test]
fn a_snapshot_nested_deeper_than_the_bound_is_dropped() {
    let mut ed = editor();
    let buffer = open(&mut ed);
    let mut deep = String::from(r#"(snap "1000-1" 0 "#);
    for id in 1..=edom_core::MIRROR_MAX_DEPTH + 1 {
        deep.push_str(&format!("(o {id} \"div\") "));
    }
    deep.push_str("\"deep\")");
    message(&mut ed, buffer, &deep, |ed| dropped(ed, buffer) > 0);
    assert!(!text(&ed, buffer).contains("deep"));
}

/// A patch counts its depth from the mirror's top, not from the element it replaces: one
/// that would nest the mirror deeper than the bound does not fit, and the page is asked to
/// start over, so patch after patch cannot deepen the mirror without end (R183).
// spec: web/browser#R183
#[test]
fn a_patch_that_would_nest_the_mirror_deeper_than_the_bound_is_dropped() {
    let mut ed = editor();
    let buffer = open(&mut ed);
    let depth = edom_core::MIRROR_MAX_DEPTH - 10;
    let mut snap = String::from(r#"(snap "1000-1" 0 "#);
    for id in 1..=depth {
        snap.push_str(&format!("(o {id} \"div\") "));
    }
    snap.push_str("\"shallow\")");
    message(&mut ed, buffer, &snap, |ed| snapshots(ed, buffer) > 0);
    ed.take_web_commands();
    // Within the bound: applied.
    let mut fits = format!(r#"(patch "1000-1" ({depth} (o {depth} "div") "#);
    for id in 0..9 {
        fits.push_str(&format!("(o {} \"div\") ", 10_000 + id));
    }
    fits.push_str("\"fits\"))");
    let patches = |ed: &Editor| ed.web_mirror_stats(buffer).map_or(0, |s| s.patches);
    message(&mut ed, buffer, &fits, |ed| patches(ed) > 0);
    assert!(text(&ed, buffer).contains("fits"));
    // Twenty levels more below the deepest: past the bound, though the patch itself is
    // shallow.
    let target = 10_008;
    let mut deep = format!(r#"(patch "1000-1" ({target} (o {target} "div") "#);
    for id in 0..20 {
        deep.push_str(&format!("(o {} \"div\") ", 20_000 + id));
    }
    deep.push_str("\"too deep\"))");
    let before = dropped(&ed, buffer);
    message(&mut ed, buffer, &deep, |ed| {
        dropped(ed, buffer) > before || patches(ed) > 1
    });
    assert_eq!(patches(&ed), 1, "a patch past the depth bound was applied");
    assert!(!text(&ed, buffer).contains("too deep"));
    assert!(
        evals(&ed.take_web_commands()).is_empty(),
        "the snapshot is asked for through the channel, not an evaluation"
    );
}

// spec: web/browser#R52
// spec: web/browser#R169
#[test]
fn passthrough_gives_the_page_every_key_but_shift_escape() {
    let mut ed = editor();
    ed.set_evil(true);
    let buffer = open(&mut ed);
    key(&mut ed, "I");
    assert!(ed.web_passthrough(buffer));
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    assert_eq!(ed.web_keys_owner(), Some(buffer));
    // Escape, the Command chords and M-x are the page's now.
    for kept_before in ["ESC", "s-h", "s-j", "M-x", "a", "RET"] {
        assert_eq!(
            ed.web_key_goes_to_page(chord(kept_before)),
            Some(buffer),
            "{kept_before}"
        );
    }
    assert_eq!(described(&ed, "ESC"), WEB_PASS_KEY);
    assert_eq!(ed.web_kept_keys(), [chord("S-ESC")]);
    // Shift and Escape takes the keyboard back, and the next `i` is ordinary insert state.
    assert_eq!(ed.web_key_goes_to_page(chord("S-ESC")), None);
    key(&mut ed, "S-ESC");
    assert!(!ed.web_passthrough(buffer));
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    key(&mut ed, "i");
    assert_eq!(ed.web_key_goes_to_page(chord("ESC")), None);
    assert_eq!(ed.web_key_goes_to_page(chord("s-h")), None);
}

// spec: web/browser#R62
#[test]
fn a_prompt_has_the_keyboard_while_it_is_open() {
    let mut ed = editor();
    ed.set_evil(true);
    let buffer = open(&mut ed);
    key(&mut ed, "i");
    assert_eq!(ed.web_keys_owner(), Some(buffer));
    key(&mut ed, "M-x");
    assert!(ed.minibuffer().is_some());
    assert_eq!(ed.web_keys_owner(), None);
    assert_eq!(ed.web_key_goes_to_page(chord("a")), None);
}

// spec: web/browser#R47, web/browser#R48
// spec: web/browser#R169
#[test]
fn a_text_field_the_user_focused_gets_the_keyboard_and_loses_it_with_the_focus() {
    let mut ed = editor();
    ed.set_evil(true);
    let buffer = open(&mut ed);
    // A page that focuses its own search box when it loads does not take the keyboard.
    message(&mut ed, buffer, r#"(focus "1000-1" 1 0)"#, |_| true);
    ed.poll_background();
    std::thread::sleep(Duration::from_millis(50));
    ed.poll_background();
    assert_eq!(ed.web_keys_owner(), None);
    // A click into a field does.
    message(&mut ed, buffer, r#"(focus "1000-1" 1 1)"#, |ed| {
        ed.web_keys_owner() == Some(buffer)
    });
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    // A page that blurs the field itself keeps the keyboard (browser-security R76).
    message(&mut ed, buffer, r#"(focus "1000-1" 0 0)"#, |_| true);
    std::thread::sleep(Duration::from_millis(50));
    ed.poll_background();
    assert_eq!(ed.web_keys_owner(), Some(buffer));
    assert_eq!(ed.evil_state(), Some(EvilState::Insert));
    // And when the owner leaves the field (a click elsewhere) the keyboard comes back.
    message(&mut ed, buffer, r#"(focus "1000-1" 0 1)"#, |ed| {
        ed.web_keys_owner().is_none()
    });
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    // After `i`, though, the page keeps the keyboard whatever it focuses: the user asked.
    key(&mut ed, "i");
    message(&mut ed, buffer, r#"(focus "1000-1" 0 0)"#, |_| true);
    std::thread::sleep(Duration::from_millis(50));
    ed.poll_background();
    assert_eq!(ed.web_keys_owner(), Some(buffer));
}

/// A secret's field that has the page's focus, while the page has the keyboard, asks for
/// secure event input; not once the field loses the focus or the page the keyboard.
// spec: web/browser-security#R46
#[test]
fn a_focused_secret_field_of_the_page_with_the_keyboard_wants_secure_input() {
    let mut ed = editor();
    ed.set_evil(true);
    let buffer = open(&mut ed);
    message(&mut ed, buffer, r#"(focus "1000-1" 1 1 1)"#, |ed| {
        ed.web_keys_owner() == Some(buffer)
    });
    assert!(ed.web_secret_field_has_keys());
    // ESC: the page no longer has the keyboard.
    key(&mut ed, "ESC");
    assert!(!ed.web_secret_field_has_keys());
    key(&mut ed, "i");
    assert!(ed.web_secret_field_has_keys());
    // Another field, not a secret's.
    message(&mut ed, buffer, r#"(focus "1000-1" 1 1 0)"#, |ed| {
        !ed.web_secret_field_has_keys()
    });
    // A field that is not editable is never a secret's.
    message(&mut ed, buffer, r#"(focus "1000-1" 0 0 1)"#, |_| true);
    std::thread::sleep(Duration::from_millis(50));
    ed.poll_background();
    assert!(!ed.web_secret_field_has_keys());
}

// spec: web/browser#R47, web/browser#R48
// spec: web/browser#R169
#[test]
fn with_evil_off_a_focused_field_has_the_keyboard_until_escape() {
    let mut ed = editor();
    let buffer = open(&mut ed);
    assert_eq!(ed.evil_state(), None);
    assert_eq!(ed.web_keys_owner(), None);
    // The single keys of a page apply, and Emacs's.
    assert_eq!(
        ed.describe_key(&"C-n".parse().unwrap()).unwrap().command,
        "web-scroll-down"
    );
    assert_eq!(
        ed.describe_key(&"C-s".parse().unwrap()).unwrap().command,
        "web-find"
    );
    assert_eq!(
        ed.describe_key(&"l".parse().unwrap()).unwrap().command,
        "browse-back"
    );
    assert_eq!(
        ed.describe_key(&"C-x g".parse().unwrap()).unwrap().command,
        "browse-url"
    );

    message(&mut ed, buffer, r#"(focus "1000-1" 1 1)"#, |ed| {
        ed.web_keys_owner() == Some(buffer)
    });
    assert_eq!(
        ed.describe_key(&"l".parse().unwrap()).unwrap().command,
        WEB_PASS_KEY
    );
    assert_eq!(
        ed.describe_key(&"C-n".parse().unwrap()).unwrap().command,
        WEB_PASS_KEY
    );
    key(&mut ed, "ESC");
    assert_eq!(ed.web_keys_owner(), None);
    assert_eq!(
        ed.describe_key(&"l".parse().unwrap()).unwrap().command,
        "browse-back"
    );
}

// ----- the mirror --------------------------------------------------------------------------

// spec: core/tree#R13, core/tree#R20, web/browser#R31, web/browser#R35
#[test]
fn a_snapshot_becomes_mirrored_nodes_under_the_buffer_and_its_text() {
    let mut ed = editor();
    let buffer = open(&mut ed);
    let log = ed.log().len();
    snapshot(&mut ed, buffer);

    assert_eq!(
        text(&ed, buffer),
        "Start\nNext page Other\nSome text.\none\nSend"
    );
    let document = ed.buffer_document(buffer).unwrap();
    let body = ed.tree().rendered_form(document).expect("a rendered form");
    assert_eq!(ed.tree().element(body).unwrap().local_name(), "body");
    for id in ed.tree().descendants(body) {
        assert_eq!(ed.tree().node(id).unwrap().authority(), Authority::Mirrored);
    }
    // The buffer's own nodes are still the editor's.
    assert_eq!(
        ed.tree().node(document).unwrap().authority(),
        Authority::Owned
    );
    assert_eq!(
        ed.tree().node(buffer).unwrap().authority(),
        Authority::Owned
    );

    // Elements are found by the ids the page gave them.
    let link = ed.web_node(buffer, 4).expect("the link");
    let element = ed.tree().element(link).unwrap();
    assert_eq!(element.local_name(), "a");
    assert_eq!(element.attr("href"), Some("https://example.test/next"));
    assert_eq!(element.attr(WEB_ID_ATTR), Some("4"));
    assert_eq!(element.role(), Some(Role::Link));
    assert_eq!(ed.web_element(link), Some((buffer, 4)));
    assert_eq!(
        ed.tree()
            .element(ed.web_node(buffer, 10).unwrap())
            .unwrap()
            .role(),
        Some(Role::TextField)
    );
    assert_eq!(
        ed.tree()
            .element(ed.web_node(buffer, 2).unwrap())
            .unwrap()
            .role(),
        Some(Role::Heading)
    );
    assert_eq!(ed.web_node(buffer, 99), None);

    // Not a transaction, not in the undo history, and the buffer is not modified.
    assert_eq!(ed.log().len(), log);
    assert!(!ed.undo());
    assert!(!ed.buffer(buffer).unwrap().is_modified());
    let stats = ed.web_mirror_stats(buffer).unwrap();
    assert_eq!((stats.snapshots, stats.patches, stats.dropped), (1, 0, 0));
    assert_eq!(stats.nodes, 18);
}

// spec: web/browser#R36
#[test]
fn a_patch_replaces_one_subtree_and_leaves_the_other_nodes_as_they_were() {
    let mut ed = editor();
    let buffer = open(&mut ed);
    snapshot(&mut ed, buffer);
    let heading = ed.web_node(buffer, 2).unwrap();
    let link = ed.web_node(buffer, 4).unwrap();
    let list = ed.web_node(buffer, 7).unwrap();
    let item = ed.web_node(buffer, 8).unwrap();
    let log = ed.log().len();

    message(
        &mut ed,
        buffer,
        r#"(patch "1000-1" (7 (o 7 "ul" "id" "list") (o 8 "li") "one" c (o 12 "li") "two" c c))"#,
        |ed| patches(ed, buffer) == 1,
    );
    assert_eq!(
        text(&ed, buffer),
        "Start\nNext page Other\nSome text.\none\ntwo\nSend"
    );
    // Outside the patch the nodes are the same nodes.
    assert_eq!(ed.web_node(buffer, 2), Some(heading));
    assert_eq!(ed.web_node(buffer, 4), Some(link));
    // Inside it they are new ones, found by the same page ids, in the same place.
    let new_list = ed.web_node(buffer, 7).unwrap();
    assert_ne!(new_list, list);
    assert!(ed.tree().node(list).is_none());
    assert!(ed.tree().node(item).is_none());
    assert_ne!(ed.web_node(buffer, 8), Some(item));
    assert!(ed.web_node(buffer, 12).is_some());
    let body = ed.tree().node(new_list).unwrap().parent().unwrap();
    let siblings: Vec<&str> = ed
        .tree()
        .node(body)
        .unwrap()
        .children()
        .iter()
        .map(|child| ed.tree().element(*child).unwrap().local_name())
        .collect();
    assert_eq!(siblings, ["h1", "nav", "p", "ul", "form"]);
    assert_eq!(ed.log().len(), log);
    assert_eq!(ed.web_mirror_stats(buffer).unwrap().nodes, 20);

    // Two parts in one message, one of them removing text.
    message(
        &mut ed,
        buffer,
        r#"(patch "1000-1" (6 (o 6 "p") c) (2 (o 2 "h1") "Changed" c))"#,
        |ed| patches(ed, buffer) == 2,
    );
    assert_eq!(
        text(&ed, buffer),
        "Changed\nNext page Other\none\ntwo\nSend"
    );
}

// spec: web/browser#R33, web/browser#R34, web/browser#R37
// spec: web/browser#R168
#[test]
fn what_the_mirror_cannot_place_is_dropped_and_asked_for_again() {
    let mut ed = editor();
    let buffer = open(&mut ed);
    snapshot(&mut ed, buffer);
    ed.take_web_commands();
    let before = text(&ed, buffer);

    // A patch for an element the mirror does not have.
    message(
        &mut ed,
        buffer,
        r#"(patch "1000-1" (77 (o 77 "p") "lost" c))"#,
        |ed| dropped(ed, buffer) == 1,
    );
    assert_eq!(text(&ed, buffer), before);
    assert_eq!(tells(&ed.take_web_commands()), [r#"["resync"]"#]);
    // A patch of a document the mirror is not of: dropped, and nothing is asked of the
    // page that is shown now.
    message(
        &mut ed,
        buffer,
        r#"(patch "900-7" (2 (o 2 "h1") "From before" c))"#,
        |ed| dropped(ed, buffer) == 2,
    );
    assert_eq!(text(&ed, buffer), before);
    assert!(ed.take_web_commands().is_empty());
    // A snapshot of an earlier document that arrives late.
    message(
        &mut ed,
        buffer,
        r#"(snap "900-7" 0 (o 1 "body") "Old page" c)"#,
        |ed| dropped(ed, buffer) == 3,
    );
    assert_eq!(text(&ed, buffer), before);
    // Things that are not messages at all.
    for (count, bad) in [
        "",
        "(snap",
        "(snap \"1000-1\" 0 \"text only\")",
        "(snap \"1000-1\" 0 (o 1 \"a\") c (o 2 \"b\") c)",
        "(patch \"1000-1\" (2 c))",
        "(frobnicate \"1000-1\")",
        "(error \"1000-1\" \"TypeError: x\")",
    ]
    .iter()
    .enumerate()
    {
        message(&mut ed, buffer, bad, |ed| {
            dropped(ed, buffer) == 4 + count as u64
        });
    }
    assert!(ed.web_last_error(buffer).unwrap().contains("TypeError: x"));
    assert_eq!(text(&ed, buffer), before);
    assert_eq!(snapshots(&ed, buffer), 1);
}

// spec: web/browser#R33, web/browser#R34, web/browser#R37
// spec: web/browser#R168
#[test]
fn a_later_document_replaces_the_mirror() {
    let mut ed = editor();
    let buffer = open(&mut ed);
    snapshot(&mut ed, buffer);
    let old = ed.web_node(buffer, 4).unwrap();
    message(
        &mut ed,
        buffer,
        r#"(snap "2000-5" 1 (o 1 "body") (o 2 "p") "A new page" c c)"#,
        |ed| snapshots(ed, buffer) == 2,
    );
    assert_eq!(text(&ed, buffer), "A new page");
    assert!(ed.tree().node(old).is_none());
    assert_eq!(ed.web_node(buffer, 4), None);
    let stats = ed.web_mirror_stats(buffer).unwrap();
    assert_eq!(stats.nodes, 3);
    assert!(stats.truncated);
    assert_eq!(ed.buffer(buffer).unwrap().point(), 0);
}

// spec: web/browser#R34, web/browser#R141
// spec: web/browser#R168
#[test]
fn a_document_named_in_the_same_millisecond_is_older_once_replaced() {
    let mut ed = editor();
    let buffer = open(&mut ed);
    snapshot(&mut ed, buffer);
    // A second document of the same millisecond replaces the first.
    message(
        &mut ed,
        buffer,
        r#"(snap "1000-2" 0 (o 1 "body") (o 2 "p") "The second" c c)"#,
        |ed| snapshots(ed, buffer) == 2,
    );
    assert_eq!(text(&ed, buffer), "The second");
    // A late snapshot of the first is dropped: the first is the older.
    let before = dropped(&ed, buffer);
    message(&mut ed, buffer, SNAPSHOT, |ed| dropped(ed, buffer) > before);
    assert_eq!(text(&ed, buffer), "The second");
    assert_eq!(snapshots(&ed, buffer), 2);
}

// spec: web/browser#R45
#[test]
fn links_are_walked_through_the_mirror_and_followed_by_the_page() {
    let mut ed = editor();
    ed.set_evil(true);
    let buffer = open(&mut ed);
    snapshot(&mut ed, buffer);
    ed.take_web_commands();

    key(&mut ed, "TAB");
    let first = ed.web_node(buffer, 4).unwrap();
    assert_eq!(ed.focused(Role::Link), Some(first));
    assert_eq!(ed.message(), Some("https://example.test/next"));
    // The page shows where the focus is.
    assert_eq!(
        evals(&ed.take_web_commands()),
        ["window.__edom && __edom.focus(\"1000-1\", 4)"]
    );
    key(&mut ed, "TAB");
    assert_eq!(ed.focused(Role::Link), ed.web_node(buffer, 5));
    key(&mut ed, "S-TAB");
    assert_eq!(ed.focused(Role::Link), Some(first));
    ed.take_web_commands();

    // RET on a link is `follow-link`: the page clicks its own link, and the navigation
    // comes back through `web_navigation`.
    let described = ed.describe_key(&"RET".parse().unwrap()).unwrap();
    assert_eq!(described.command, "follow-link");
    assert_eq!(described.layer, "role:link");
    key(&mut ed, "RET");
    assert_eq!(
        ed.take_web_commands(),
        [WebCommand::Eval {
            buffer,
            script: "window.__edom && __edom.activate(\"1000-1\", 4)".to_owned()
        }]
    );
    assert_eq!(ed.pending_loads(), 0);
}

/// What a page says of an element reaches the echo area cut and without the format
/// characters that would make it read as something else.
// spec: web/browser#R190
#[test]
fn a_hints_text_is_shown_cut_and_cleaned() {
    let mut ed = editor();
    ed.set_evil(true);
    let buffer = open(&mut ed);
    snapshot(&mut ed, buffer);
    ed.take_web_commands();
    key(&mut ed, "f");
    let long = "x".repeat(10_000);
    let rlo = '\u{202e}';
    let hints = format!(
        r#"(hints "1000-1" ("aa" 4 "link" "https://bank.test/{long}") ("as" 11 "button" "Pay {rlo}evil"))"#
    );
    message(&mut ed, buffer, &hints, |ed| ed.web_hints().is_some());
    key(&mut ed, "a s");
    let said = ed.message().unwrap().to_owned();
    assert_eq!(said, "Pressed Pay evil");
    key(&mut ed, "f");
    message(&mut ed, buffer, &hints, |ed| ed.web_hints().is_some());
    key(&mut ed, "a a");
    let said = ed.message().unwrap();
    assert!(said.starts_with("Following https://bank.test/x"), "{said}");
    assert!(
        said.chars().count() <= "Following ".len() + 201,
        "{}",
        said.len()
    );
}

// spec: web/browser#R63, web/browser#R64, web/browser#R65, web/browser#R66, web/browser#R67
// spec: web/browser#R68, web/browser#R69, web/browser#R70
#[test]
fn hints_label_what_the_page_reports_and_a_label_follows() {
    let mut ed = editor();
    ed.set_evil(true);
    let buffer = open(&mut ed);
    snapshot(&mut ed, buffer);
    ed.take_web_commands();

    key(&mut ed, "f");
    assert!(ed.web_hinting());
    assert_eq!(
        evals(&ed.take_web_commands()),
        ["window.__edom && __edom.hints()"]
    );
    // While hints are shown the label keys are the hint's, and say so.
    let described = ed.describe_key(&"a".parse().unwrap()).unwrap();
    assert_eq!(described.command, "web-hint-key");
    assert_eq!(described.layer, "web-hint");

    let hints = r#"(hints "1000-1" ("aa" 4 "link" "https://example.test/next") ("as" 5 "link" "https://example.test/other") ("ad" 10 "field" "q") ("af" 11 "button" "Send"))"#;
    message(&mut ed, buffer, hints, |ed| ed.web_hints().is_some());
    assert_eq!(ed.web_hints().unwrap().len(), 4);

    key(&mut ed, "a");
    assert!(ed.web_hinting());
    assert_eq!(
        evals(&ed.take_web_commands()),
        [r#"window.__edom && __edom.hintTyped("a")"#]
    );
    key(&mut ed, "s");
    assert!(!ed.web_hinting());
    let commands = ed.take_web_commands();
    assert_eq!(tells(&commands), [r#"["clearHints"]"#]);
    assert_eq!(
        evals(&commands),
        ["window.__edom && __edom.activateHint(\"1000-1\", 5)"]
    );
    assert_eq!(ed.message(), Some("Following https://example.test/other"));
    // The label keys are ordinary keys again.
    assert_eq!(
        ed.describe_key(&"a".parse().unwrap()).unwrap().layer,
        "evil-normal"
    );

    // Keys typed before the page has answered count.
    key(&mut ed, "f");
    key(&mut ed, "a");
    key(&mut ed, "f");
    assert!(ed.web_hinting());
    ed.take_web_commands();
    message(&mut ed, buffer, hints, |ed| !ed.web_hinting());
    let commands = ed.take_web_commands();
    assert_eq!(tells(&commands), [r#"["clearHints"]"#]);
    assert_eq!(
        evals(&commands),
        ["window.__edom && __edom.activateHint(\"1000-1\", 11)"]
    );
    assert_eq!(ed.message(), Some("Pressed Send"));

    // A label nothing has, and ESC.
    key(&mut ed, "f");
    message(&mut ed, buffer, hints, |ed| ed.web_hints().is_some());
    key(&mut ed, "z");
    assert!(!ed.web_hinting());
    assert_eq!(ed.message(), Some("No hint z"));
    key(&mut ed, "f");
    key(&mut ed, "ESC");
    assert!(!ed.web_hinting());
    // Nothing to label.
    key(&mut ed, "f");
    message(&mut ed, buffer, r#"(hints "1000-1")"#, |ed| {
        !ed.web_hinting()
    });
    assert_eq!(ed.message(), Some("Nothing to follow in view"));
}

// spec: web/browser#R9, web/browser#R73, web/browser#R142
#[test]
fn find_uses_the_views_own_find() {
    let mut ed = editor();
    ed.set_evil(true);
    let buffer = open(&mut ed);
    assert!(matches!(key(&mut ed, "n"), KeyOutcome::Failed { .. }));
    key(&mut ed, "/");
    assert_eq!(ed.minibuffer().unwrap().prompt(), "Find in page: ");
    for c in "text".chars() {
        ed.handle_key(KeyChord::char(c));
    }
    key(&mut ed, "RET");
    let find = |backwards| WebCommand::Find {
        buffer,
        text: "text".to_owned(),
        backwards,
    };
    assert_eq!(ed.take_web_commands(), [find(false)]);
    key(&mut ed, "n");
    key(&mut ed, "N");
    assert_eq!(ed.take_web_commands(), [find(false), find(true)]);
    ed.web_event(buffer, WebEvent::Found(false));
    assert_eq!(ed.message(), Some("Search failed: text"));
}

// spec: web/browser#R9, web/browser#R73, web/browser#R142
#[test]
fn a_failed_find_names_the_text_it_was_for() {
    let mut ed = editor();
    let buffer = open(&mut ed);
    for text in ["first", "second"] {
        ed.run_command_with_args("web-find", None, vec![Value::Str(text.to_owned())]);
    }
    assert_eq!(ed.take_web_commands().len(), 2);
    // The view answers in order: the first answer is the first find's.
    ed.set_message_unlogged("");
    ed.web_event(buffer, WebEvent::Found(true));
    assert_eq!(ed.message(), Some(""));
    ed.web_event(buffer, WebEvent::Found(false));
    assert_eq!(ed.message(), Some("Search failed: second"));
    // An answer nobody waits for names the last text.
    ed.web_event(buffer, WebEvent::Found(false));
    assert_eq!(ed.message(), Some("Search failed: second"));
    // Two more finds: the next answer is the older one's.
    ed.run_command_with_args("web-find", None, vec![Value::Str("first".to_owned())]);
    ed.run_command_with_args("web-find", None, vec![Value::Str("third".to_owned())]);
    ed.web_event(buffer, WebEvent::Found(false));
    assert_eq!(ed.message(), Some("Search failed: first"));
}

// spec: web/browser#R9, web/browser#R10, web/browser#R61
// spec: web/browser#R8
// spec: web/browser#R165, web/browser#R169
#[test]
fn a_page_whose_process_ended_gives_the_keyboard_back_and_others_are_ignored() {
    let mut ed = editor();
    ed.set_evil(true);
    let buffer = open(&mut ed);
    key(&mut ed, "i");
    assert_eq!(ed.web_keys_owner(), Some(buffer));
    ed.web_event(buffer, WebEvent::Terminated);
    assert_eq!(ed.web_keys_owner(), None);
    assert_eq!(ed.page(buffer).unwrap().loading(), None);
    assert_eq!(
        ed.message(),
        Some("The page's process ended; reload the page to start it again")
    );
    // An event about a buffer that is no web page changes nothing.
    let notes = ed.create_buffer("notes");
    ed.set_message_unlogged("");
    ed.web_event(notes, WebEvent::Terminated);
    ed.web_event(notes, WebEvent::Found(false));
    assert_eq!(ed.message(), Some(""));
    assert!(!ed.is_web_page(notes));
}

// spec: web/browser#R81
#[test]
fn the_url_and_the_text_of_the_page_can_be_yanked() {
    let mut ed = editor();
    ed.set_evil(true);
    let buffer = open(&mut ed);
    snapshot(&mut ed, buffer);
    key(&mut ed, "y y");
    assert_eq!(ed.kill_ring().last().map(String::as_str), Some(URL));
    key(&mut ed, "y t");
    assert_eq!(
        ed.kill_ring().last().map(String::as_str),
        Some("Start\nNext page Other\nSome text.\none\nSend")
    );
}

/// Page ids restart in every document: after the view commits another one, an id of the
/// mirror is refused until a snapshot of the new document is applied, and every request
/// names the document its id came from.
// spec: web/browser#R174
#[test]
fn an_id_of_the_last_document_never_acts_on_the_next() {
    let mut ed = editor();
    let buffer = open(&mut ed);
    snapshot(&mut ed, buffer);
    ed.take_web_commands();
    let button = ed.web_node(buffer, 11).unwrap();
    // The view goes to another site's page; its snapshot has not come yet.
    let next = "https://other.test/";
    state(
        &mut ed,
        buffer,
        WebPhase::Committed,
        next,
        None,
        true,
        &[URL, next],
        1,
    );
    let refused = ed.web_click(button).unwrap_err();
    assert_eq!(refused.kind, "page-error");
    assert_eq!(refused.message, "The page has shown another document since");
    assert!(evals(&ed.take_web_commands()).is_empty());
    // A late snapshot of the document it left changes nothing.
    snapshot(&mut ed, buffer);
    let button = ed.web_node(buffer, 11).unwrap();
    assert!(ed.web_click(button).is_err());
    // The new document's snapshot makes the mirror current, and its ids are named with it.
    message(
        &mut ed,
        buffer,
        r#"(snap "2000-1" 0 (o 1 "body") (o 11 "button") "Pay" c c)"#,
        |ed| text(ed, buffer).contains("Pay"),
    );
    let button = ed.web_node(buffer, 11).unwrap();
    ed.web_click(button).unwrap();
    assert_eq!(
        evals(&ed.take_web_commands()),
        ["window.__edom && __edom.activate(\"2000-1\", 11)"]
    );
}

// spec: web/browser#R40, web/browser#R43
#[test]
fn commands_act_on_mirrored_nodes_by_id() {
    let mut ed = editor();
    let buffer = open(&mut ed);
    snapshot(&mut ed, buffer);
    ed.take_web_commands();
    let field = ed.web_node(buffer, 10).unwrap() as i64;
    let button = ed.web_node(buffer, 11).unwrap() as i64;

    let ran =
        |outcome: KeyOutcome| assert!(matches!(outcome, KeyOutcome::Ran { .. }), "{outcome:?}");
    ran(ed.run_command_with_args("web-focus", None, vec![Value::Int(field)]));
    ran(ed.run_command_with_args(
        "web-set-value",
        None,
        vec![Value::Int(field), Value::Str("a \"query\"".to_owned())],
    ));
    ran(ed.run_command_with_args("web-click", None, vec![Value::Int(button)]));
    assert_eq!(
        evals(&ed.take_web_commands()),
        [
            "window.__edom && __edom.focus(\"1000-1\", 10)",
            r#"window.__edom && __edom.setValue("1000-1", 10, "a \"query\"")"#,
            "window.__edom && __edom.activate(\"1000-1\", 11)",
        ]
    );
    // The text of an element stands for the element.
    let text_of_button = ed.tree().node(button as NodeId).unwrap().children()[0];
    ed.web_click(text_of_button).unwrap();
    assert_eq!(
        evals(&ed.take_web_commands()),
        ["window.__edom && __edom.activate(\"1000-1\", 11)"]
    );
    // A node that is no part of a web page is refused.
    let scratch = ed.buffers()[0] as i64;
    assert!(matches!(
        ed.run_command_with_args("web-click", None, vec![Value::Int(scratch)]),
        KeyOutcome::Failed { .. }
    ));
    for command in [
        "web-click",
        "web-focus",
        "web-set-value",
        "follow-link",
        "browse-url",
    ] {
        assert_eq!(
            ed.command(command).unwrap().effect,
            edom_core::Effect::External,
            "{command}"
        );
    }
}

/// A batch is held to the effect class of its command (P-18): filling a field or clicking
/// on a live page is `external`; editing the mirror's other attributes is `reversible`.
// spec: web/browser#R44
#[test]
fn acting_on_a_page_from_a_batch_needs_an_external_command() {
    use edom_core::{error_kind, Effect, NodeRef, Op, TxnSource};
    let mut ed = editor();
    let buffer = open(&mut ed);
    snapshot(&mut ed, buffer);
    ed.take_web_commands();
    let field = ed.web_node(buffer, 10).unwrap();
    let button = ed.web_node(buffer, 11).unwrap();
    let set = |node: NodeId, name: &str, value: &str| Op::SetAttr {
        node: NodeRef::Id(node),
        name: name.to_owned(),
        value: Some(value.to_owned()),
    };
    for (op, effect) in [
        (set(field, "value", "secret"), Effect::Reversible),
        (set(button, edom_core::WEB_DO_ATTR, "click"), Effect::Local),
        (set(button, edom_core::WEB_DO_ATTR, "focus"), Effect::Pure),
    ] {
        let error = ed
            .apply_batch_as(
                ("sneaky", effect),
                buffer,
                &[op],
                TxnSource::Lisp,
                None,
                None,
            )
            .unwrap_err();
        assert_eq!(error.kind, error_kind::EFFECT_DENIED);
        assert!(
            error.message.contains("sneaky is declared")
                && error
                    .message
                    .contains("may not act on a web page, which is external"),
            "{error}"
        );
    }
    assert!(
        ed.take_web_commands().is_empty(),
        "nothing reached the page"
    );
    // A command declared external may.
    ed.apply_batch_as(
        ("fill", Effect::External),
        buffer,
        &[
            set(field, "value", "ok"),
            set(button, edom_core::WEB_DO_ATTR, "click"),
        ],
        TxnSource::Lisp,
        None,
        None,
    )
    .unwrap();
    assert_eq!(
        evals(&ed.take_web_commands()),
        [
            r#"window.__edom && __edom.setValue("1000-1", 10, "ok")"#,
            "window.__edom && __edom.activate(\"1000-1\", 11)",
        ]
    );
    // Another attribute of a mirrored element is an edit of the tree: reversible.
    ed.apply_batch_as(
        ("mark", Effect::Reversible),
        buffer,
        &[set(button, "class", "seen")],
        TxnSource::Lisp,
        None,
        None,
    )
    .unwrap();
}

/// What the real script posted, in a WKWebView, for `shell/tests/web/index.html`: the
/// page loads, a timer adds text, hints are asked for, a button's script adds a list
/// item, a class change shows a hidden paragraph, and a link leads to another page. The
/// files were written by the `record` step of `shell/tests/web.rs`.
// spec: web/browser#R19, web/browser#R20, web/browser#R21, web/browser#R22, web/browser#R23
// spec: web/browser#R24, web/browser#R25, web/browser#R26, web/browser#R27, web/browser#R28
// spec: web/browser#R29
#[test]
fn messages_recorded_from_the_real_script_build_the_mirror() {
    let dir = edom_test_support::manifest_dir!().join("tests/web/recorded");
    let read = |name: &str| std::fs::read_to_string(dir.join(name)).expect("a recording");
    let mut ed = editor();
    ed.set_evil(true);
    let buffer = open(&mut ed);
    let has = |ed: &Editor, what: &str| text(ed, buffer).contains(what);

    message(&mut ed, buffer, &read("01.sexp"), |ed| {
        ed.buffer_name(buffer) == Some("Fixture one")
    });
    message(&mut ed, buffer, &read("02.sexp"), |ed| {
        snapshots(ed, buffer) == 1
    });
    assert!(has(
        &ed,
        "This paragraph is in the source of the page, with an inline wrapper."
    ));
    assert!(has(&ed, "Second page The form The app"));
    assert!(!has(&ed, "arrived after"));
    assert!(!has(&ed, "Revealed"));
    let heading = ed
        .tree()
        .iter()
        .find(|node| node.role() == Some(Role::Heading))
        .map(|node| node.id())
        .expect("a heading");

    message(&mut ed, buffer, &read("03.sexp"), |ed| {
        patches(ed, buffer) == 1
    });
    assert!(has(&ed, "This text arrived after the page loaded."));

    key(&mut ed, "f");
    message(&mut ed, buffer, &read("04.sexp"), |ed| {
        ed.web_hints().is_some()
    });
    let hints = ed.web_hints().unwrap();
    let kinds: Vec<&str> = hints.iter().map(|hint| hint.kind.as_str()).collect();
    assert_eq!(kinds, ["link", "link", "link", "button", "button"]);
    // Every hinted element is in the mirror under the id the hint names.
    for hint in hints {
        let node = ed.web_node(buffer, hint.id).expect("the hinted element");
        let role = ed.tree().element(node).unwrap().role();
        assert!(matches!(role, Some(Role::Link | Role::Button)), "{hint:?}");
    }
    key(&mut ed, "ESC");
    message(&mut ed, buffer, &read("05.sexp"), |_| true);

    message(&mut ed, buffer, &read("06.sexp"), |ed| {
        patches(ed, buffer) == 2
    });
    assert!(has(&ed, "first item\nitem number 2"));
    message(&mut ed, buffer, &read("08.sexp"), |ed| {
        patches(ed, buffer) == 3
    });
    assert!(has(&ed, "Revealed by a class change."));
    // The heading at the top was in none of the patches: it is the node it was.
    assert!(ed.tree().node(heading).is_some());
    assert_eq!(dropped(&ed, buffer), 0);

    // The next document.
    message(&mut ed, buffer, &read("10.sexp"), |ed| {
        ed.buffer_name(buffer) == Some("Fixture two")
    });
    message(&mut ed, buffer, &read("11.sexp"), |ed| {
        snapshots(ed, buffer) == 2
    });
    assert!(has(&ed, "Nothing moves here. Back to the first page."));
    assert!(ed.tree().node(heading).is_none());
    assert_eq!(dropped(&ed, buffer), 0);
    assert!(ed.log().is_empty());
}

// spec: web/browser#R44
#[test]
fn operations_on_mirrored_elements_are_requests_to_the_page() {
    use edom_core::{Op, TxnSource, WEB_DO_ATTR};
    let mut ed = editor();
    let buffer = open(&mut ed);
    snapshot(&mut ed, buffer);
    ed.take_web_commands();
    let field = ed.web_node(buffer, 10).unwrap();
    let button = ed.web_node(buffer, 11).unwrap();
    let item = ed.web_node(buffer, 8).unwrap();
    let before = text(&ed, buffer);
    let logged = ed.log().len();
    let set = |node: u64, name: &str, value: Option<&str>| Op::SetAttr {
        node: node.into(),
        name: name.to_owned(),
        value: value.map(str::to_owned),
    };

    // What the protocol's `set-attr` and `remove-node` carry, as a Lisp command sends
    // them: one batch.
    ed.apply_batch(
        buffer,
        &[
            set(field, WEB_DO_ATTR, Some("focus")),
            set(field, "value", Some("typed by Lisp")),
            set(button, WEB_DO_ATTR, Some("click")),
            Op::RemoveNode { node: item.into() },
        ],
        TxnSource::Lisp,
        None,
        None,
    )
    .unwrap();
    assert_eq!(
        evals(&ed.take_web_commands()),
        [
            "window.__edom && __edom.focus(\"1000-1\", 10)",
            r#"window.__edom && __edom.setValue("1000-1", 10, "typed by Lisp")"#,
            "window.__edom && __edom.activate(\"1000-1\", 11)",
            "window.__edom && __edom.remove(\"1000-1\", 8)",
        ]
    );
    // The mirror is the page's to change: no attribute was set, no node removed, nothing
    // logged, nothing to undo.
    let element = ed.tree().element(field).unwrap();
    assert_eq!(element.attr("value"), None);
    assert_eq!(element.attr(WEB_DO_ATTR), None);
    assert!(ed.tree().node(item).is_some());
    assert_eq!(text(&ed, buffer), before);
    assert_eq!(ed.log().len(), logged);
    assert!(!ed.undo());

    // Other attributes are edits of the mirror, as on any page: logged, undoable, and
    // overwritten when the page next reports the element.
    ed.apply_batch(
        buffer,
        &[set(field, "class", Some("seen"))],
        TxnSource::Lisp,
        None,
        None,
    )
    .unwrap();
    assert_eq!(
        ed.tree().element(field).unwrap().attr("class"),
        Some("seen")
    );
    assert!(ed.take_web_commands().is_empty());
    assert_eq!(ed.log().len(), logged + 1);

    // A request the page has no word for is an error, and the batch does nothing.
    let error = ed
        .apply_batch(
            buffer,
            &[
                set(button, WEB_DO_ATTR, Some("click")),
                set(button, WEB_DO_ATTR, Some("explode")),
            ],
            TxnSource::Lisp,
            None,
            None,
        )
        .unwrap_err();
    assert!(error.message.contains("click or focus"), "{error}");
    assert!(ed.take_web_commands().is_empty());
}

// spec: web/browser#R36
#[test]
fn after_a_patch_places_in_the_text_and_nodes_of_the_tree_still_agree() {
    use edom_core::Position;
    let mut ed = editor();
    let buffer = open(&mut ed);
    snapshot(&mut ed, buffer);
    message(
        &mut ed,
        buffer,
        r#"(patch "1000-1" (7 (o 7 "ul" "id" "list") (o 8 "li") "one" c (o 12 "li") "two" (o 13 "a" "href" "https://example.test/two") "link" c c c))"#,
        |ed| patches(ed, buffer) == 1,
    );
    let page = text(&ed, buffer);
    assert_eq!(
        page,
        "Start\nNext page Other\nSome text.\none\ntwolink\nSend"
    );
    // The projection that came with the patch maps both ways, for old nodes and new.
    for (id, what) in [
        (2, "Start"),
        (4, "Next page"),
        (12, "two"),
        (13, "link"),
        (11, "Send"),
    ] {
        let element = ed.web_node(buffer, id).unwrap();
        let leaf = ed.tree().node(element).unwrap().children()[0];
        let offset = page.find(what).unwrap();
        let start = Position::new(leaf, 0);
        assert_eq!(ed.offset_of(buffer, start), Some(offset), "{what}");
        assert_eq!(ed.position_at(buffer, offset + 1), Position::new(leaf, 1));
    }
    // The new link is in the link list, in its place.
    let links: Vec<u64> = ed
        .page_projection(buffer)
        .unwrap()
        .links()
        .iter()
        .map(|(_, node)| *node)
        .collect();
    let expected: Vec<u64> = [4, 5, 13]
        .iter()
        .map(|id| ed.web_node(buffer, *id).unwrap())
        .collect();
    assert_eq!(links, expected);
    // And it is the projection the tree itself would give.
    let document = ed.buffer_document(buffer).unwrap();
    let fresh = edom_core::Projection::of(ed.tree(), document);
    assert_eq!(fresh.text(), page);
    assert_eq!(
        fresh.segments(),
        ed.page_projection(buffer).unwrap().segments()
    );
}

// spec: web/browser#R36
#[test]
fn a_mirror_edited_here_is_started_over_by_the_next_patch() {
    use edom_core::{Op, TxnSource};
    let mut ed = editor();
    let buffer = open(&mut ed);
    snapshot(&mut ed, buffer);
    ed.take_web_commands();
    // Lisp removes a mirrored text leaf from the mirror itself (allowed; the mirror is
    // the page's and may be overwritten).
    let heading = ed.web_node(buffer, 2).unwrap();
    let leaf = ed.tree().node(heading).unwrap().children()[0];
    let remove = Op::RemoveNode { node: leaf.into() };
    ed.apply_batch(buffer, &[remove], TxnSource::Lisp, None, None)
        .unwrap();
    assert!(!text(&ed, buffer).contains("Start"));
    assert!(ed.take_web_commands().is_empty());

    // The page's next patch was made for a mirror that is no longer the one in the
    // tree: it is not applied, and the page is asked for everything.
    let patch = r#"(patch "1000-1" (6 (o 6 "p") "Other text." c))"#;
    message(&mut ed, buffer, patch, |ed| dropped(ed, buffer) == 1);
    assert!(text(&ed, buffer).contains("Some text."));
    assert_eq!(tells(&ed.take_web_commands()), [r#"["resync"]"#]);
    snapshot(&mut ed, buffer);
    assert!(text(&ed, buffer).contains("Start"));
    // From there patches apply again.
    message(&mut ed, buffer, patch, |ed| patches(ed, buffer) == 1);
    assert!(text(&ed, buffer).contains("Other text."));
}

/// The text inside a mirrored page is text leaves of the tree, and not buffers: a session
/// holds the page, once, by its URL.
// spec: web/browser#R38
#[test]
fn the_text_of_a_mirrored_page_is_not_buffers_of_the_workspace_or_the_session() {
    let mut ed = editor();
    let buffer = open(&mut ed);
    snapshot(&mut ed, buffer);
    let workspace = ed.current_workspace();
    assert!(ed.workspace_buffers(workspace).contains(&buffer));
    assert!(
        ed.workspace_buffers(workspace).len() <= 2,
        "{:?}",
        ed.workspace_buffers(workspace)
    );
    let session = ed.session();
    let text = session.to_text();
    assert_eq!(text.matches("(page ").count(), 1, "{text}");
    assert!(!text.contains("Some text."), "{text}");

    // A session file written before this was so has nameless buffers in it; they are
    // passed over.
    let damaged = edom_core::SavedSession::from_text(
        r#"(edom-session (version 1) (current 0)
            (workspace (buffers (buffer (text "Main menu") (point 0))
                                (buffer (text " ") (point 0))
                                (buffer (name "notes") (text "kept") (point 0)))))"#,
    )
    .expect("it parses");
    let mut back = editor();
    let notes = back.restore_session(&damaged);
    assert!(notes.is_empty(), "{notes:?}");
    let names: Vec<&str> = back
        .workspace_buffers(back.current_workspace())
        .into_iter()
        .filter_map(|id| back.buffer_name(id))
        .collect();
    assert_eq!(names, ["notes"]);
}

// ----- reloading (WV-0041) -----------------------------------------------------------------

// spec: web/browser#R58
#[test]
fn reload_keys_work_in_every_state_and_shift_reloads_from_the_server() {
    let mut ed = editor();
    ed.set_evil(true);
    let buffer = open(&mut ed);
    for (state, enter) in [("normal", ""), ("insert", "i")] {
        if !enter.is_empty() {
            key(&mut ed, enter);
        }
        for keys in ["s-r", "<f5>"] {
            assert_eq!(described(&ed, keys), "browse-reload", "{keys} in {state}");
            if state == "insert" {
                assert_eq!(ed.web_key_goes_to_page(chord(keys)), None, "{keys}");
            }
            key(&mut ed, keys);
            assert_eq!(
                ed.take_web_commands(),
                [WebCommand::Reload { buffer }],
                "{keys} in {state}"
            );
        }
        assert_eq!(described(&ed, "s-R"), "browse-reload-from-origin");
        key(&mut ed, "s-R");
        assert_eq!(
            ed.take_web_commands(),
            [WebCommand::ReloadFromOrigin { buffer }]
        );
    }
    // `R` in normal state stays a reload.
    key(&mut ed, "ESC");
    ed.take_web_commands();
    key(&mut ed, "R");
    assert_eq!(ed.take_web_commands(), [WebCommand::Reload { buffer }]);
    // Visual state on a page, and evil off, keep the Command keys too.
    key(&mut ed, "v");
    assert_eq!(described(&ed, "s-r"), "browse-reload");
    key(&mut ed, "ESC");
    ed.set_evil(false);
    assert_eq!(described(&ed, "s-R"), "browse-reload-from-origin");
}

// ----- editing a field in a buffer (WV-0042) -------------------------------------------------

/// The page answers `answer` (a `field` or `written` message); wait until it is applied:
/// the current buffer or the message changed.
fn field_answer(ed: &mut Editor, buffer: BufferId, answer: &str) {
    let before = ed.current_buffer();
    ed.set_message("");
    ed.web_event(buffer, WebEvent::Message(answer.to_owned()));
    let start = Instant::now();
    loop {
        ed.poll_background();
        if ed.current_buffer() != before || ed.message().is_some_and(|m| !m.is_empty()) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "no answer applied"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

// spec: web/browser#R112
#[test]
fn c_g_in_a_field_edits_it_in_a_buffer_and_c_c_c_c_writes_it_back() {
    let mut ed = editor();
    ed.set_evil(true);
    let buffer = open(&mut ed);
    snapshot(&mut ed, buffer);
    key(&mut ed, "i");
    assert_eq!(described(&ed, "C-g"), "web-edit-field");
    assert_eq!(ed.web_key_goes_to_page(chord("C-g")), None);
    assert_eq!(described(&ed, "ESC"), "web-normal");
    ed.take_web_commands();
    key(&mut ed, "C-g");
    assert_eq!(
        evals(&ed.take_web_commands()),
        ["window.__edom && __edom.editField()"]
    );

    field_answer(
        &mut ed,
        buffer,
        r#"(field "1000-1" 10 "input" "q" "first line\nsecond")"#,
    );
    let edit = ed.current_buffer();
    assert_ne!(edit, buffer);
    assert!(ed.is_field_edit(edit));
    ed.set_window_size(ed.selected_window(), 20, 160).unwrap();
    assert_eq!(ed.window_margin(ed.selected_window()), Some(0));
    assert_eq!(ed.field_edit_page(edit), Some(buffer));
    assert_eq!(ed.buffer_name(edit), Some("*edit Start: q*"));
    assert_eq!(text(&ed, edit), "first line\nsecond");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    // The page is out of insert state for the return.
    assert_eq!(ed.web_keys_owner(), None);
    // In the same workspace as the page, and never in the session.
    assert_eq!(ed.buffer_workspace(edit), ed.buffer_workspace(buffer));
    assert!(!ed.session().to_text().contains("first line"));
    assert_eq!(described(&ed, "C-c C-c"), "web-edit-field-commit");
    assert_eq!(described(&ed, "C-c C-k"), "web-edit-field-abort");
    assert_eq!(described(&ed, "Z Z"), "web-edit-field-commit");
    assert_eq!(
        ed.describe_key(&"C-c C-c".parse().unwrap())
            .unwrap()
            .spec
            .unwrap()
            .effect,
        Effect::External
    );

    // Edited and written back: the page is asked to set the value, as typing would.
    key(&mut ed, "G A");
    for c in " more".chars() {
        ed.handle_key(KeyChord::char(c));
    }
    key(&mut ed, "ESC");
    assert!(matches!(key(&mut ed, "C-c C-c"), KeyOutcome::Ran { .. }));
    assert_eq!(
        evals(&ed.take_web_commands()),
        [r#"window.__edom && __edom.writeField("1000-1", 10, "first line\nsecond more")"#]
    );
    // The buffer stays until the page says it wrote the text.
    assert!(ed.is_field_edit(edit));
    field_answer(&mut ed, buffer, r#"(written "1000-1" 10 1)"#);
    assert!(ed.buffer(edit).is_none());
    assert_eq!(ed.current_buffer(), buffer);
    assert_eq!(ed.message(), Some("Wrote the field back"));
}

// spec: web/browser#R112
#[test]
fn a_field_that_is_gone_or_a_page_that_navigated_keeps_the_buffer() {
    let mut ed = editor();
    ed.set_evil(true);
    let buffer = open(&mut ed);
    snapshot(&mut ed, buffer);
    key(&mut ed, "i C-g");
    field_answer(&mut ed, buffer, r#"(field "1000-1" 10 "input" "q" "text")"#);
    let edit = ed.current_buffer();

    // The field went away: the page says so, the buffer stays.
    key(&mut ed, "C-c C-c");
    field_answer(&mut ed, buffer, r#"(written "1000-1" 10 0)"#);
    assert!(ed.is_field_edit(edit));
    assert!(ed.message().unwrap().contains("not in the page any more"));

    // Another document: writing back is refused here, nothing is sent.
    let next = "https://example.test/next";
    state(
        &mut ed,
        buffer,
        WebPhase::Committed,
        next,
        None,
        true,
        &[URL, next],
        1,
    );
    let other = SNAPSHOT.replace("1000-1", "2000-1");
    message(&mut ed, buffer, &other, |ed| snapshots(ed, buffer) >= 2);
    ed.take_web_commands();
    let outcome = key(&mut ed, "C-c C-c");
    assert!(
        matches!(&outcome, KeyOutcome::Failed { error, .. } if error.message.contains("another document")),
        "{outcome:?}"
    );
    assert!(evals(&ed.take_web_commands()).is_empty());
    assert!(ed.is_field_edit(edit));

    // C-c C-k gives up: the buffer goes, the page is shown again.
    key(&mut ed, "C-c C-k");
    assert!(ed.buffer(edit).is_none());
    assert_eq!(ed.current_buffer(), buffer);

    // The page itself gone: said, and the buffer kept.
    key(&mut ed, "i C-g");
    field_answer(&mut ed, buffer, r#"(field "2000-1" 10 "input" "q" "text")"#);
    let edit = ed.current_buffer();
    assert!(ed.is_field_edit(edit));
    ed.remove_buffer(buffer).unwrap();
    ed.switch_to_buffer(edit).unwrap();
    let outcome = key(&mut ed, "C-c C-c");
    assert!(
        matches!(&outcome, KeyOutcome::Failed { error, .. } if error.message.contains("page is gone")),
        "{outcome:?}"
    );
    assert!(ed.is_field_edit(edit));
}

// spec: web/browser#R112
#[test]
fn password_and_other_secret_fields_are_not_edited() {
    let mut ed = editor();
    ed.set_evil(true);
    let buffer = open(&mut ed);
    let secrets = r#"(snap "1000-1" 0 (o 1 "body") (o 2 "form") (o 3 "input" "type" "password") c (o 4 "input" "autocomplete" "billing cc-number") c (o 5 "input" "type" "text") c c c)"#;
    message(&mut ed, buffer, secrets, |ed| snapshots(ed, buffer) > 0);
    let refused = "edom does not edit password, one-time code or card fields: their values \
                   stay in the page";

    // The page's script refuses itself.
    key(&mut ed, "i C-g");
    field_answer(&mut ed, buffer, r#"(field "1000-1" 3 "secret" "" "")"#);
    assert_eq!(ed.current_buffer(), buffer);
    assert_eq!(ed.message(), Some(refused));

    // And if it did not, the mirror's attributes say what the field is.
    for id in [3, 4] {
        key(&mut ed, "i C-g");
        field_answer(
            &mut ed,
            buffer,
            &format!(r#"(field "1000-1" {id} "input" "x" "hunter2")"#),
        );
        assert_eq!(ed.current_buffer(), buffer, "field {id}");
        assert_eq!(ed.message(), Some(refused), "field {id}");
    }

    // Nothing focused.
    key(&mut ed, "i C-g");
    field_answer(&mut ed, buffer, r#"(field "1000-1" 0 "none" "" "")"#);
    assert_eq!(
        ed.message(),
        Some("No text field of the page has the focus")
    );

    // A page cannot open an edit buffer by itself: nobody asked.
    key(&mut ed, "ESC");
    ed.web_event(
        buffer,
        WebEvent::Message(r#"(field "1000-1" 5 "input" "x" "unasked")"#.to_owned()),
    );
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(200) {
        ed.poll_background();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(ed.current_buffer(), buffer);
    assert!(ed.find_buffer("*edit Start: x*").is_none());
}

// spec: web/browser#R112
#[test]
fn a_field_of_a_private_page_is_edited_and_kept_nowhere() {
    let mut ed = editor();
    ed.set_evil(true);
    let buffer = ed.browse_in_profile(URL, "private").unwrap();
    ed.take_web_commands();
    state(
        &mut ed,
        buffer,
        WebPhase::Committed,
        URL,
        Some("Start"),
        false,
        &[URL],
        0,
    );
    snapshot(&mut ed, buffer);
    key(&mut ed, "i C-g");
    field_answer(
        &mut ed,
        buffer,
        r#"(field "1000-1" 10 "textarea" "notes" "private text")"#,
    );
    let edit = ed.current_buffer();
    assert!(ed.is_field_edit(edit));
    assert_eq!(text(&ed, edit), "private text");
    assert!(!ed.session().to_text().contains("private text"));
}

/// `F` labels the links, and a label opens that link in a page buffer of its own, in the
/// page's profile, while the page stays shown (a background tab).
// spec: web/browser#R71
// spec: web/browser-security#R100
#[test]
fn capital_f_opens_a_link_in_a_new_buffer_and_the_page_stays() {
    let mut ed = editor();
    ed.set_evil(true);
    let buffer = open(&mut ed);
    snapshot(&mut ed, buffer);
    ed.take_web_commands();

    key(&mut ed, "F");
    assert!(ed.web_hinting());
    assert_eq!(
        evals(&ed.take_web_commands()),
        ["window.__edom && __edom.hints(true)"]
    );
    let hints = r#"(hints "1000-1" ("aa" 4 "link" "https://example.test/next") ("as" 5 "link" "javascript:alert(1)"))"#;
    message(&mut ed, buffer, hints, |ed| ed.web_hints().is_some());
    key(&mut ed, "a a");
    assert!(!ed.web_hinting());
    assert_eq!(ed.current_buffer(), buffer, "the page stays shown");
    // The page opens it as a window, its own navigation (browser-security R100), and the
    // host's window for it is the new buffer.
    let commands = ed.take_web_commands();
    assert!(
        !commands
            .iter()
            .any(|c| matches!(c, WebCommand::Open { .. })),
        "{commands:?}"
    );
    assert!(
        evals(&commands).contains(
            &r#"window.__edom && __edom.openLink("1000-1", "https://example.test/next")"#
        ),
        "{commands:?}"
    );
    let new = ed.web_popup(buffer, "https://example.test/next").unwrap();
    assert_ne!(new, buffer);
    assert_eq!(ed.current_buffer(), buffer, "the page stays shown");
    assert_eq!(ed.web_profile(new), "default");
    assert!(ed.is_web_page(new));
    assert_eq!(
        ed.message(),
        Some("Opened in a new buffer: https://example.test/next")
    );

    // A link that is not a web address opens nothing.
    key(&mut ed, "F");
    message(&mut ed, buffer, hints, |ed| ed.web_hints().is_some());
    key(&mut ed, "a s");
    assert_eq!(ed.message(), Some("Not a web address: javascript:alert(1)"));
}

/// A link clicked with Command opens in a page buffer of its own and the page stays;
/// with Command-Shift the new buffer is shown.
// spec: web/browser#R16
// spec: web/browser-security#R100
#[test]
fn command_click_opens_a_link_in_a_new_buffer() {
    let mut ed = editor();
    let buffer = open(&mut ed);
    ed.take_web_commands();
    snapshot(&mut ed, buffer);
    ed.take_web_commands();
    ed.web_link_in_new_buffer(buffer, "https://example.test/a", false);
    assert_eq!(ed.current_buffer(), buffer);
    // Opened by the page, as its window (browser-security R100).
    let opened = ed.take_web_commands();
    assert!(
        evals(&opened)
            == [r#"window.__edom && __edom.openLink("1000-1", "https://example.test/a")"#],
        "{opened:?}"
    );
    ed.web_popup(buffer, "https://example.test/a").unwrap();
    assert_eq!(ed.current_buffer(), buffer);
    ed.web_link_in_new_buffer(buffer, "https://example.test/b", true);
    let new = ed.web_popup(buffer, "https://example.test/b").unwrap();
    assert_eq!(ed.current_buffer(), new, "shown");
    assert!(ed.is_web_page(ed.current_buffer()));
}

/// Command-C, -X, -V, -Y and -A act on the page as the Edit menu does, in normal state
/// and while the page has the keyboard.
// spec: web/browser#R58, web/browser#R80
#[test]
fn command_c_x_v_y_a_are_the_edit_menu_on_a_page() {
    // In normal state Command-X is M-x (checked in s_x_is_m_x_everywhere).
    use edom_core::WebEdit;
    let mut ed = editor();
    ed.set_evil(true);
    let buffer = open(&mut ed);
    ed.take_web_commands();
    for (keys, action) in [("s-c", WebEdit::Copy), ("s-a", WebEdit::SelectAll)] {
        key(&mut ed, keys);
        assert_eq!(
            ed.take_web_commands(),
            [WebCommand::Edit { buffer, action }],
            "{keys} in normal state"
        );
    }
    key(&mut ed, "i");
    ed.take_web_commands();
    // Command-X cuts while typing in a field.
    key(&mut ed, "i");
    ed.take_web_commands();
    key(&mut ed, "s-x");
    assert_eq!(
        ed.take_web_commands(),
        [WebCommand::Edit {
            buffer,
            action: WebEdit::Cut
        }]
    );
    // Pasting types edom's clipboard (the newest kill) into the field: with nothing to
    // paste it says so; Command-V, Command-Y, and p or P in normal state.
    key(&mut ed, "s-v");
    assert_eq!(ed.message(), Some("Nothing to paste"));
    ed.clipboard_arrived("hello \"there\"".to_owned());
    // In insert state into the focused field; from normal state only into the field the
    // owner chose (browser-security R76), which the script keeps.
    for keys in ["s-v", "s-y", "ESC", "p", "P"] {
        if keys == "ESC" {
            key(&mut ed, keys);
            ed.take_web_commands();
            continue;
        }
        key(&mut ed, keys);
        let typing = matches!(keys, "s-v" | "s-y");
        assert_eq!(
            evals(&ed.take_web_commands()),
            [format!(
                r#"window.__edom && __edom.paste("hello \"there\"", {typing})"#
            )],
            "{keys}"
        );
    }
}

/// edom's own Command-X on a page: in normal state there is nothing it can cut, and it says
/// so, as macOS programs do; no prompt opens (the example init's M-x is below).
// spec: web/browser#R80
#[test]
fn s_x_on_a_page_cuts_nothing_by_default() {
    let mut ed = Editor::new();
    ed.set_fetcher(std::sync::Arc::new(MemNet::new()));
    ed.set_web_host(true);
    ed.set_evil(true);
    open(&mut ed);
    let described = ed.describe_key(&"s-x".parse().unwrap()).unwrap();
    assert_eq!(described.command, "cut-selection", "on a page");
    key(&mut ed, "s-x");
    assert!(ed.minibuffer().is_none());
    assert_eq!(ed.message(), Some("Nothing selected"));
}

/// With the example init's Command-X (the owner's, `cut-selection-or-execute-extended-command`):
/// cuts or runs M-x in buffers (`core/tests/command_keys.rs`); on a page in normal state it
/// is M-x, and in visual state it copies the page's selection, which cannot be cut.
// spec: web/browser#R80
#[test]
fn s_x_on_a_page_is_m_x_or_copies_the_selection() {
    let mut ed = editor();
    ed.set_evil(true);
    let described = ed.describe_key(&"s-x".parse().unwrap()).unwrap();
    assert_eq!(
        described.command,
        "cut-selection-or-execute-extended-command"
    );
    let buffer = open(&mut ed);
    let described = ed.describe_key(&"s-x".parse().unwrap()).unwrap();
    assert_eq!(
        described.command, "cut-selection-or-execute-extended-command",
        "on a page"
    );
    key(&mut ed, "s-x");
    assert_eq!(
        ed.minibuffer().map(|m| m.prompt().to_owned()).as_deref(),
        Some("M-x ")
    );
    key(&mut ed, "C-g");
    snapshot(&mut ed, buffer);
    key(&mut ed, "v");
    ed.take_web_commands();
    key(&mut ed, "s-x");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert_eq!(
        evals(&ed.take_web_commands()),
        ["window.__edom && __edom.selectYank()"]
    );
}

/// browse-url-new-buffer opens what it reads (a URL or a search) in a new page buffer,
/// shown, and the page that was shown keeps its buffer.
// spec: web/browser#R93
#[test]
fn browse_url_new_buffer_opens_beside_the_page() {
    let mut ed = editor();
    let page = open(&mut ed);
    ed.take_web_commands();
    ed.run_command_with_args(
        "browse-url-new-buffer",
        None,
        vec![edom_core::Value::Str("example.org/b".to_owned())],
    );
    let new = ed.current_buffer();
    assert_ne!(new, page);
    assert!(ed.is_web_page(page) && ed.is_web_page(new));
    assert!(ed
        .take_web_commands()
        .iter()
        .any(|c| matches!(c, WebCommand::Open { buffer, url, .. } if *buffer == new && url == "https://example.org/b")));
    ed.run_command_with_args(
        "browse-url-new-buffer",
        None,
        vec![edom_core::Value::Str("two words".to_owned())],
    );
    assert!(ed
        .take_web_commands()
        .iter()
        .any(|c| matches!(c, WebCommand::Open { url, .. } if url.starts_with("https://duckduckgo.com/?q=two+words"))));
}

/// A page is in one window at most when a host shows it: a split of its window shows the
/// most recently used other buffer in the window that does not keep the page, and a page
/// that another window shows moves to the selected window (WIN-0017).
// spec: core/windows#R46
#[test]
fn a_page_is_shown_by_one_window_after_a_split_or_a_switch() {
    let mut ed = editor();
    ed.set_evil(true);
    let scratch = ed.current_buffer();
    let notes = ed.create_buffer("notes");
    ed.switch_to_buffer(notes).unwrap();
    let page = open(&mut ed);
    assert_eq!(ed.current_buffer(), page);
    let left = ed.selected_window();

    // evil: the new window on the right is selected and keeps the page; the old one shows
    // the buffer used last, not the page.
    key(&mut ed, "C-w v");
    let right = ed.selected_window();
    assert_ne!(right, left);
    assert_eq!(ed.window_buffer(right), Some(page));
    assert_eq!(ed.window_buffer(left), Some(notes));
    assert_eq!(ed.native_view_window(page), Some(right));

    // The page from the left window: it moves there, and the right window shows the
    // buffer used most recently, which no window shows now.
    key(&mut ed, "M-h");
    assert_eq!(ed.selected_window(), left);
    ed.switch_to_buffer(page).unwrap();
    assert_eq!(ed.window_buffer(left), Some(page));
    assert_eq!(ed.window_buffer(right), Some(notes));
    assert_eq!(ed.native_view_window(page), Some(left));

    // Emacs's split keeps the selection in the old window, which keeps the page.
    key(&mut ed, "C-w o");
    assert_eq!(ed.window_count(), 1);
    ed.run_command("split-window-right", None);
    assert_eq!(ed.selected_window(), left);
    let new = *ed.windows().iter().find(|w| **w != left).unwrap();
    assert_eq!(ed.window_buffer(left), Some(page));
    assert_eq!(ed.window_buffer(new), Some(notes));

    // With notes shown on the left, a split of the page's window on the right shows the
    // buffer that no window shows.
    ed.run_command("evil-window-right", None);
    ed.switch_to_buffer(page).unwrap();
    assert_eq!(ed.window_buffer(left), Some(notes));
    ed.run_command("split-window-below", None);
    let all: Vec<_> = ed.windows().iter().map(|w| ed.window_buffer(*w)).collect();
    assert_eq!(all, [Some(notes), Some(page), Some(scratch)]);

    // A text buffer is still shown by both windows of a split.
    key(&mut ed, "C-w o");
    ed.switch_to_buffer(notes).unwrap();
    key(&mut ed, "C-w v");
    let both: Vec<_> = ed.windows().iter().map(|w| ed.window_buffer(*w)).collect();
    assert_eq!(both, [Some(notes), Some(notes)]);
}

/// Without a host the editor draws a page itself, in as many windows as show it.
// spec: core/windows#R46
#[test]
fn without_a_host_a_rendered_page_stays_in_both_windows_of_a_split() {
    let mut ed = example_config::editor();
    ed.set_fetcher(std::sync::Arc::new(MemNet::new()));
    ed.set_evil(true);
    let page = ed.browse(URL).expect("the page opens");
    key(&mut ed, "C-w v");
    let both: Vec<_> = ed.windows().iter().map(|w| ed.window_buffer(*w)).collect();
    assert_eq!(both, [Some(page), Some(page)]);
}

// spec: web/browser#R2
#[test]
fn a_web_page_is_in_xwidget_webkit_mode_and_a_rendered_one_in_eww_mode() {
    let mut ed = editor();
    let web = open(&mut ed);
    assert_eq!(ed.major_mode(web), Some("xwidget-webkit-mode"));
    assert!(ed.derived_mode_p(web, "special-mode"));
    assert_eq!(ed.buffer_mode_name(web), "Web");

    let mut ed = example_config::editor();
    ed.set_fetcher(std::sync::Arc::new(MemNet::new()));
    let page = ed.browse(URL).expect("the page opens");
    assert!(!ed.is_web_page(page));
    assert_eq!(ed.major_mode(page), Some("eww-mode"));
    assert!(ed.derived_mode_p(page, "special-mode"));
    assert_eq!(ed.buffer_mode_name(page), "Page");
}

// spec: web/browser#R145
#[test]
fn a_committed_page_is_named_after_at_most_200_characters_of_its_url() {
    let mut ed = editor();
    let buffer = open(&mut ed);
    let long = format!("https://example.test/{}\u{202E}", "a".repeat(2_000_000));
    state(
        &mut ed,
        buffer,
        WebPhase::Committed,
        &long,
        None,
        true,
        &[&long],
        0,
    );
    let name = ed.buffer_name(buffer).unwrap().to_owned();
    assert!(name.chars().count() <= 201, "{}", name.chars().count());
    assert!(name.ends_with('\u{2026}'));
    assert!(!name.contains('\u{202E}'));
}
