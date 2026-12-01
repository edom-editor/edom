//! The engine's side of the host interface for web surfaces (`docs/engine.md`): what a
//! front end with web views is told, played here by a test that has none. The tests are
//! skipped, visibly, on a machine with no usable GPU.

use edom_example_config as example_config;

use std::time::{Duration, Instant};

use petra::edom_core::MemNet;
use petra::{
    Engine, Frame, KeySeq, LayoutStats, Session, WebCommand, WebEvent, WebPhase, WebSurface,
};

const URL: &str = "https://example.test/page";
const SNAPSHOT: &str = r#"(snap "1000-1" 0 (o 1 "body") (o 2 "h1") "A heading" c (o 3 "p") "Mirrored text of the page." c (o 4 "a" "href" "https://example.test/next") "A link" c c)"#;

fn engine(name: &str) -> Option<Engine> {
    let mut session = Session::headless(edom_dist::editor());
    session.editor = example_config::editor();
    // Nothing here may reach the network.
    session
        .editor
        .set_fetcher(std::sync::Arc::new(MemNet::new()));
    session.editor.set_evil(true);
    match Engine::new(session) {
        Ok(mut engine) => {
            engine.resize(800, 600, 2.0);
            Some(engine)
        }
        Err(error) => {
            edom_test_support::skip("gpu", &format!("{name}: {error}"));
            None
        }
    }
}

fn keys(engine: &mut Engine, keys: &str) {
    let keys: KeySeq = keys.parse().expect("key syntax");
    for chord in keys.chords() {
        engine.key(*chord);
    }
}

fn frame(engine: &mut Engine) -> Frame {
    let mut frame = Frame::new(0, 0);
    engine.render_to_frame(&mut frame).expect("a frame");
    frame
}

/// Open `URL` as a host would see it and report the load.
fn open(engine: &mut Engine) -> u64 {
    let buffer = engine.editor_mut().browse(URL).expect("the page opens");
    assert_eq!(
        engine.take_web_commands(),
        [WebCommand::Open {
            buffer,
            url: URL.to_owned(),
            profile: "default".to_owned(),
        }]
    );
    for (phase, loading) in [(WebPhase::Committed, true), (WebPhase::Finished, false)] {
        engine.web_event(
            buffer,
            WebEvent::State {
                phase,
                url: Some(URL.to_owned()),
                title: Some("A page".to_owned()),
                loading,
                history: vec![URL.to_owned()],
                index: 0,
            },
        );
    }
    buffer
}

/// Feed the script's snapshot and pump until the mirror thread's work is in the tree.
fn mirror(engine: &mut Engine, buffer: u64) {
    engine.web_event(buffer, WebEvent::Message(SNAPSHOT.to_owned()));
    let start = Instant::now();
    while engine
        .editor()
        .web_mirror_stats(buffer)
        .is_none_or(|stats| stats.snapshots == 0)
    {
        engine.pump();
        assert!(start.elapsed() < Duration::from_secs(10), "no mirror");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn a_host_is_told_where_each_web_surface_belongs() {
    let Some(mut engine) = engine("a_host_is_told_where_each_web_surface_belongs") else {
        return;
    };
    engine.set_web_host(true);
    assert!(engine.web_surfaces().is_empty());
    let buffer = open(&mut engine);

    // Before a frame there is nowhere to put it.
    let [surface]: [WebSurface; 1] = engine.web_surfaces().try_into().unwrap();
    assert_eq!(
        (surface.id, surface.buffer, surface.window),
        (buffer, buffer, 0)
    );
    assert!(!surface.visible);

    frame(&mut engine);
    let [surface]: [WebSurface; 1] = engine.web_surfaces().try_into().unwrap();
    assert!(surface.visible);
    assert!(!surface.has_keys);
    // The view of the buffer: inside the frame, above the mode line and the echo area.
    let rect = surface.rect;
    let mode_line = engine.renderer().mode_line().expect("a mode line").rect;
    assert!(rect.width > 700 && rect.height > 400, "{rect:?}");
    assert!(rect.x + rect.width <= 800);
    assert!(
        rect.y + rect.height <= mode_line.y,
        "{rect:?} {mode_line:?}"
    );

    // A smaller window moves it.
    engine.resize(600, 400, 2.0);
    frame(&mut engine);
    let smaller = engine.web_surfaces()[0].rect;
    assert!(smaller.width < rect.width && smaller.height < rect.height);

    // The keyboard.
    keys(&mut engine, "i");
    assert!(engine.web_surfaces()[0].has_keys);
    assert_eq!(
        engine.web_key_goes_to_page("a".parse().unwrap()),
        Some(buffer)
    );
    assert_eq!(engine.web_key_goes_to_page("ESC".parse().unwrap()), None);
    keys(&mut engine, "ESC");
    assert!(!engine.web_surfaces()[0].has_keys);
    assert_eq!(engine.web_key_goes_to_page("a".parse().unwrap()), None);

    // Another buffer is shown: the surface stays, hidden. Back again: shown.
    keys(&mut engine, "s-L");
    frame(&mut engine);
    let [hidden]: [WebSurface; 1] = engine.web_surfaces().try_into().unwrap();
    assert!(!hidden.visible);
    assert_eq!(hidden.id, buffer);
    keys(&mut engine, "s-h");
    frame(&mut engine);
    assert!(engine.web_surfaces()[0].visible);

    // A second page is a second surface; only the one in view is shown.
    engine.editor_mut().switch_to_buffer(1).unwrap();
    let other = engine
        .editor_mut()
        .browse("https://example.test/other")
        .unwrap();
    assert_ne!(other, buffer);
    frame(&mut engine);
    let surfaces = engine.web_surfaces();
    assert_eq!(surfaces.len(), 2);
    let visible: Vec<u64> = surfaces
        .iter()
        .filter(|s| s.visible)
        .map(|s| s.id)
        .collect();
    assert_eq!(visible, [other]);

    // Killing a page's buffer takes its surface off the list and tells the host.
    engine.take_web_commands();
    engine.editor_mut().remove_buffer(other).unwrap();
    assert_eq!(
        engine.take_web_commands(),
        [WebCommand::Close { buffer: other }]
    );
    assert_eq!(engine.web_surfaces().len(), 1);
}

#[test]
fn the_engine_draws_nothing_where_the_hosts_web_view_goes() {
    let name = "the_engine_draws_nothing_where_the_hosts_web_view_goes";
    let Some(mut engine) = engine(name) else {
        return;
    };
    engine.set_web_host(true);
    let buffer = open(&mut engine);
    mirror(&mut engine, buffer);
    assert!(engine.needs_redraw(), "a mirror update is a change");
    engine.renderer_mut().take_stats();
    let drawn = frame(&mut engine);
    // The mirror is in the tree, but the page is the web view's to draw: no page box
    // was built, shaped or painted.
    let stats = engine.renderer_mut().take_stats();
    assert_eq!(stats.page, LayoutStats::default());
    assert_eq!(stats.page_boxes_painted, 0);
    assert!(engine
        .editor()
        .text()
        .contains("Mirrored text of the page."));
    // Its place is the background, edge to edge.
    let rect = engine.web_surfaces()[0].rect;
    let at = |x: u32, y: u32| drawn.pixels[(y * drawn.width + x) as usize];
    let corner = at(rect.x + 2, rect.y + 2);
    for (x, y) in [
        (rect.x + rect.width / 2, rect.y + rect.height / 2),
        (rect.x + rect.width - 3, rect.y + rect.height - 3),
        (rect.x + 40, rect.y + 20),
    ] {
        assert_eq!(at(x, y), corner, "at {x},{y}");
    }
    // The mode line names the page.
    assert_eq!(engine.editor().buffer_name(buffer), Some("A page"));
}

#[test]
fn without_a_web_host_the_same_mirror_would_be_drawn_by_the_engine() {
    // What a second window on a web page's buffer shows, and what any host without web
    // views shows: the tree is the same, so the built-in renderer can draw it.
    let name = "without_a_web_host_the_same_mirror_would_be_drawn_by_the_engine";
    let Some(mut engine) = engine(name) else {
        return;
    };
    engine.set_web_host(true);
    let buffer = open(&mut engine);
    mirror(&mut engine, buffer);
    // The host loses its web views (the stand-in for "this window has none").
    engine.set_web_host(false);
    engine.renderer_mut().take_stats();
    frame(&mut engine);
    let stats = engine.renderer_mut().take_stats();
    assert_ne!(
        stats.page,
        LayoutStats::default(),
        "the mirror was laid out"
    );
    assert!(stats.page_boxes_painted > 0);
}

// spec: web/browser#R114
#[test]
fn the_reader_is_the_article_in_a_buffer_the_engine_draws() {
    let Some(mut engine) = engine("the_reader_is_the_article_in_a_buffer_the_engine_draws") else {
        return;
    };
    engine.set_web_host(true);
    let page = open(&mut engine);
    mirror(&mut engine, page);
    engine.take_web_commands();

    keys(&mut engine, "g r");
    let reader = engine.editor().current_buffer();
    assert_ne!(reader, page);
    let editor = engine.editor();
    // A page of the editor's own, not one the host shows.
    assert!(editor.page(reader).is_some());
    assert!(!editor.is_web_page(reader));
    assert!(editor
        .buffer_name(reader)
        .is_some_and(|name| name.starts_with("Reader: ")));
    let text = editor.buffer(reader).expect("the buffer").text();
    assert!(text.contains("A heading"), "{text}");
    assert!(text.contains("Mirrored text of the page."), "{text}");
    assert!(text.contains("A link"), "{text}");
    // No web surface is asked for it, and the engine draws it.
    assert!(engine.take_web_commands().is_empty());
    let drawn = frame(&mut engine);
    assert!(drawn.width > 0);
    assert!(engine
        .web_surfaces()
        .iter()
        .all(|surface: &WebSurface| surface.buffer != reader || !surface.visible));
    // Its text is the editor's: point moves through it with the ordinary keys.
    let before = engine.editor().buffer(reader).unwrap().point();
    keys(&mut engine, "j j");
    assert_ne!(engine.editor().buffer(reader).unwrap().point(), before);
    // The web page is still there.
    assert!(engine.editor().is_web_page(page));
}

/// The box of `window` in the last frame.
fn text_box(engine: &Engine, window: u64) -> petra::Rect {
    engine
        .renderer()
        .window_frames()
        .iter()
        .find(|frame| frame.window == window)
        .and_then(|frame| frame.text)
        .expect("the window was drawn")
}

/// The which-key panel (or a prompt's candidates) takes the bottom of the window area for
/// a moment. A web view made shorter for it would lay its page out again, twice, for a
/// key sequence (WV-0023): the surface keeps its size and is cut off at its window's
/// shorter box instead. With two windows on top of each other both keep theirs.
#[test]
fn a_web_surface_keeps_its_size_while_the_which_key_panel_is_up() {
    let name = "a_web_surface_keeps_its_size_while_the_which_key_panel_is_up";
    let Some(mut engine) = engine(name) else {
        return;
    };
    engine.set_web_host(true);
    open(&mut engine);
    frame(&mut engine);
    let [rest]: [WebSurface; 1] = engine.web_surfaces().try_into().unwrap();
    assert!(rest.visible);
    assert_eq!(rest.clip, rest.rect);

    let t0 = Instant::now();
    engine.key_at("SPC".parse().unwrap(), t0);
    assert!(engine.tick(t0 + Duration::from_millis(5000)));
    assert!(engine.which_key_visible());
    frame(&mut engine);
    let shorter = text_box(&engine, rest.window);
    assert!(shorter.height < rest.rect.height, "{shorter:?}");
    let [up]: [WebSurface; 1] = engine.web_surfaces().try_into().unwrap();
    assert!(up.visible);
    assert_eq!(up.rect, rest.rect, "the page keeps its size");
    assert_eq!(up.clip, shorter, "and is shown in its window's box");

    // The panel goes: the surface is as it was.
    keys(&mut engine, "ESC");
    frame(&mut engine);
    let [after]: [WebSurface; 1] = engine.web_surfaces().try_into().unwrap();
    assert_eq!((after.rect, after.clip), (rest.rect, rest.rect));

    // A real change of size while the panel is up is followed: a window split under it.
    keys(&mut engine, "C-w s");
    frame(&mut engine);
    let [split]: [WebSurface; 1] = engine.web_surfaces().try_into().unwrap();
    assert!(split.rect.height < rest.rect.height * 2 / 3, "{split:?}");
    assert_eq!(split.clip, split.rect);
    let t1 = Instant::now();
    engine.key_at("SPC".parse().unwrap(), t1);
    assert!(engine.tick(t1 + Duration::from_millis(5000)));
    frame(&mut engine);
    let [up]: [WebSurface; 1] = engine.web_surfaces().try_into().unwrap();
    let shorter = text_box(&engine, up.window);
    assert!(shorter.height < split.rect.height);
    assert_eq!(
        (up.rect.width, up.rect.height),
        (split.rect.width, split.rect.height)
    );
    assert_eq!((up.rect.x, up.rect.y), (shorter.x, shorter.y));
    assert_eq!(up.clip, shorter);
}

/// A click on a page's web view, which the host reports because the view takes the click
/// itself, selects the window the view is in (WV-0061). A split of a page's window leaves
/// the page in one window (WIN-0017).
// spec: web/pdf#R66
#[test]
fn a_click_on_a_web_view_selects_its_window() {
    let Some(mut engine) = engine("a_click_on_a_web_view_selects_its_window") else {
        return;
    };
    engine.set_web_host(true);
    let first = open(&mut engine);
    keys(&mut engine, "C-w v");
    let right = engine.editor().selected_window();
    let left = engine
        .editor()
        .windows()
        .into_iter()
        .find(|w| *w != right)
        .unwrap();
    assert_eq!(engine.editor().window_buffer(right), Some(first));
    assert_ne!(engine.editor().window_buffer(left), Some(first));
    keys(&mut engine, "M-h");
    assert_eq!(engine.editor().selected_window(), left);
    let second = engine
        .editor_mut()
        .browse("https://example.test/other")
        .unwrap();
    frame(&mut engine);
    let surfaces = engine.web_surfaces();
    let window_of = |buffer| surfaces.iter().find(|s| s.buffer == buffer).unwrap();
    assert_eq!(window_of(first).window, right);
    assert_eq!(window_of(second).window, left);
    assert!(window_of(first).visible && window_of(second).visible);
    assert_eq!(engine.native_view_window(first), Some(right));
    assert_eq!(engine.native_view_window(second), Some(left));

    // A click on the page on the right: its window is selected, its page current.
    assert!(engine.native_view_clicked(first));
    assert_eq!(engine.editor().selected_window(), right);
    assert_eq!(engine.editor().current_buffer(), first);
    // Again: nothing changes.
    assert!(!engine.native_view_clicked(first));
    frame(&mut engine);
    assert!(engine.native_view_clicked(second));
    assert_eq!(engine.editor().selected_window(), left);

    // A page that no window shows has nowhere to be clicked.
    engine.editor_mut().switch_to_buffer(1).unwrap();
    frame(&mut engine);
    assert_eq!(engine.native_view_window(second), None);
    assert!(!engine.native_view_clicked(second));
}
