//! Windows and the which-key panel through the engine's public API, as a front end drives
//! them: keys with the time they arrived, frames, clicks, and the deadline a host is asked
//! to come back at. Time is given, never waited for. The tests are skipped, visibly, on a
//! machine with no usable GPU.

use edom_example_config as example_config;

use std::time::{Duration, Instant};

use petra::edom_core::{Direction, MemNet};
use petra::{
    Engine, Frame, KeyChord, KeySeq, Session, WebCommand, WebEvent, WebPhase, WindowFrame,
};

fn engine(name: &str) -> Option<Engine> {
    let mut session = Session::headless(edom_dist::editor());
    session.editor = example_config::editor();
    session
        .editor
        .set_fetcher(std::sync::Arc::new(MemNet::new()));
    session.editor.set_evil(true);
    match Engine::new(session) {
        Ok(mut engine) => {
            engine.resize(900, 600, 1.0);
            Some(engine)
        }
        Err(error) => {
            edom_test_support::skip("gpu", &format!("{name}: {error}"));
            None
        }
    }
}

fn chords(keys: &str) -> Vec<KeyChord> {
    let keys: KeySeq = keys.parse().expect("key syntax");
    keys.chords().to_vec()
}

/// Press `keys` at `at`.
fn keys_at(engine: &mut Engine, keys: &str, at: Instant) {
    for chord in chords(keys) {
        engine.key_at(chord, at);
    }
}

/// Draw until nothing is due.
fn settle(engine: &mut Engine) -> Frame {
    let mut frame = Frame::new(0, 0);
    engine.render_to_frame(&mut frame).expect("a frame");
    let mut frames = 1;
    while engine.needs_redraw() {
        engine.render_to_frame(&mut frame).expect("a frame");
        frames += 1;
        assert!(frames < 20, "the frames do not settle");
    }
    frame
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

// spec: engine/rendering#R5
#[test]
fn the_which_key_panel_comes_after_the_pause_and_goes_with_the_sequence() {
    let Some(mut engine) = engine("the_which_key_panel_comes_after_the_pause") else {
        return;
    };
    let t0 = Instant::now();
    settle(&mut engine);
    assert_eq!(engine.next_deadline(), None);

    // Typing and single keys ask for nothing: no deadline, and the list of keys is never
    // computed.
    keys_at(&mut engine, "i h e l l o ESC 0 w", t0);
    assert_eq!(engine.next_deadline(), None);
    assert_eq!(engine.editor().which_key_computations(), 0);

    // A prefix key: the host is asked to come back when the pause is over.
    keys_at(&mut engine, "SPC", t0 + ms(1000));
    assert_eq!(engine.next_deadline(), Some(t0 + ms(1300)));
    assert!(!engine.which_key_visible());
    settle(&mut engine);
    let rows = engine.renderer().visible_rows();
    // Coming back early does nothing.
    assert!(!engine.tick(t0 + ms(1299)));
    assert!(!engine.which_key_visible());
    assert_eq!(engine.next_deadline(), Some(t0 + ms(1300)));
    assert_eq!(engine.editor().which_key_computations(), 0);
    // On time: the panel is shown, and a frame is due.
    assert!(engine.tick(t0 + ms(1300)));
    assert!(engine.which_key_visible());
    assert_eq!(engine.next_deadline(), None);
    assert_eq!(engine.editor().which_key_computations(), 1);
    settle(&mut engine);
    let panel = engine.renderer().which_key_rect().expect("the panel");
    let echo = engine.renderer().echo_rect().unwrap();
    assert_eq!(panel.y + panel.height, echo.y);
    assert!(engine.renderer().visible_rows() < rows);
    assert_eq!(engine.renderer().which_key().unwrap().prefix_text, "SPC");
    // Coming back again does nothing more.
    assert!(!engine.tick(t0 + ms(5000)));
    assert_eq!(engine.editor().which_key_computations(), 1);

    // The next prefix key while the panel is up: it follows at once, with no pause.
    keys_at(&mut engine, "w", t0 + ms(6000));
    assert!(engine.which_key_visible());
    assert_eq!(engine.next_deadline(), None);
    assert_eq!(engine.renderer().which_key().unwrap().prefix_text, "SPC w");
    assert_eq!(engine.editor().which_key_computations(), 2);
    settle(&mut engine);

    // The key that ends the sequence takes the panel away: here it splits the window.
    keys_at(&mut engine, "v", t0 + ms(6100));
    assert!(!engine.which_key_visible());
    assert_eq!(engine.next_deadline(), None);
    settle(&mut engine);
    assert_eq!(engine.renderer().which_key_rect(), None);
    assert_eq!(engine.renderer().window_frames().len(), 2);
    assert_eq!(engine.renderer().visible_rows(), rows);

    // A sequence finished before the pause is over never shows a panel, and the deadline
    // is dropped with it.
    keys_at(&mut engine, "SPC", t0 + ms(7000));
    assert_eq!(engine.next_deadline(), Some(t0 + ms(7300)));
    keys_at(&mut engine, "w", t0 + ms(7100));
    assert_eq!(
        engine.next_deadline(),
        Some(t0 + ms(7400)),
        "it starts again"
    );
    keys_at(&mut engine, "h", t0 + ms(7200));
    assert_eq!(engine.next_deadline(), None);
    settle(&mut engine);
    assert!(!engine.tick(t0 + ms(7400)));
    assert!(!engine.which_key_visible());
    assert_eq!(engine.editor().which_key_computations(), 2);
}

#[test]
fn after_c_h_the_keys_n_and_p_turn_the_pages_of_the_panel() {
    let Some(mut engine) = engine("after_c_h_the_keys_n_and_p_turn_the_pages") else {
        return;
    };
    // A small frame, so that the leader's keys take several pages.
    engine.resize(360, 260, 1.0);
    let t0 = Instant::now();
    settle(&mut engine);

    // `C-h` after a prefix shows the panel at once.
    keys_at(&mut engine, "SPC C-h", t0);
    assert!(engine.which_key_visible());
    assert_eq!(engine.next_deadline(), None);
    settle(&mut engine);
    let (page, pages) = engine.renderer().which_key_pages();
    assert_eq!(page, 0);
    assert!(pages > 1, "{pages} pages");
    assert_eq!(engine.editor().keys_in_progress(), chords("SPC"));

    // `n` and `p` turn the page and leave the sequence as it is.
    keys_at(&mut engine, "n", t0 + ms(100));
    settle(&mut engine);
    assert_eq!(engine.renderer().which_key_pages(), (1, pages));
    assert_eq!(engine.editor().keys_in_progress(), chords("SPC"));
    keys_at(&mut engine, "p p", t0 + ms(200));
    settle(&mut engine);
    assert_eq!(engine.renderer().which_key_pages(), (pages - 1, pages));
    assert_eq!(engine.editor().which_key_computations(), 1);

    // Any other key is the sequence's: `b` goes on to the buffer keys, and from there `n`
    // is a key like any other again.
    keys_at(&mut engine, "b", t0 + ms(300));
    assert_eq!(engine.editor().keys_in_progress(), chords("SPC b"));
    assert!(engine.which_key_visible(), "the panel follows");
    settle(&mut engine);
    keys_at(&mut engine, "ESC", t0 + ms(400));
    assert!(!engine.which_key_visible());

    // A panel that came by itself after the pause has not been asked for: there `n` is
    // the next key of the sequence (`SPC n` is a prefix of the leader).
    keys_at(&mut engine, "SPC", t0 + ms(1000));
    engine.tick(t0 + ms(1300));
    assert!(engine.which_key_visible());
    settle(&mut engine);
    assert!(engine.renderer().which_key_pages().1 > 1);
    keys_at(&mut engine, "n", t0 + ms(1400));
    assert_ne!(engine.editor().keys_in_progress(), chords("SPC"));

    // With room for everything there is no page to turn: after `C-h`, `n` is the
    // sequence's too.
    keys_at(&mut engine, "ESC ESC", t0 + ms(1500));
    engine.resize(1600, 900, 1.0);
    settle(&mut engine);
    keys_at(&mut engine, "SPC C-h", t0 + ms(2000));
    settle(&mut engine);
    assert_eq!(engine.renderer().which_key_pages(), (0, 1));
    keys_at(&mut engine, "n", t0 + ms(2100));
    assert_ne!(engine.editor().keys_in_progress(), chords("SPC"));
}

fn frame_of(engine: &Engine, window: u64) -> WindowFrame {
    *engine
        .renderer()
        .window_frames()
        .iter()
        .find(|frame| frame.window == window)
        .expect("the window was drawn")
}

#[test]
fn a_click_selects_the_window_under_it_and_the_editor_knows_every_windows_size() {
    let Some(mut engine) = engine("a_click_selects_the_window_under_it") else {
        return;
    };
    let t0 = Instant::now();
    keys_at(&mut engine, "i o n e RET t w o RET t h r e e ESC", t0);
    keys_at(&mut engine, "C-w v", t0);
    settle(&mut engine);
    let [left, right] = [engine.editor().windows()[0], engine.editor().windows()[1]];
    assert_eq!(engine.editor().selected_window(), right);
    // After the frames the editor has each window's size in lines and columns.
    for window in [left, right] {
        let frame = frame_of(&engine, window);
        assert!(frame.lines > 10 && frame.columns > 20, "{frame:?}");
        assert_eq!(
            engine.editor().window_size(window),
            Some((frame.lines, frame.columns))
        );
    }

    // A click on the first line of the left window: it is selected, and point is where
    // the click was.
    let text = frame_of(&engine, left).text.unwrap();
    let (cell_w, line_h) = engine.renderer().cell_size();
    let x = (text.x + 2 * cell_w) as f32 + 2.0;
    engine.click(x, text.y as f32 + 2.0);
    assert_eq!(engine.editor().selected_window(), left);
    assert_eq!(engine.editor().point(), 2);
    assert!(engine.needs_redraw());
    settle(&mut engine);
    assert_eq!(
        engine.renderer().cursor_rect(),
        frame_of(&engine, left).cursor
    );
    // The right window's point is where it was.
    assert_eq!(engine.editor().window_point(right), Some(12));

    // A click on a mode line, between its parts, selects its window and moves no point.
    // (A click on a part runs its command: tests/mode_line_clicks.rs.)
    let mode = frame_of(&engine, right).mode_line.unwrap();
    let position = engine
        .renderer()
        .mode_line_parts(right)
        .into_iter()
        .find(|(part, _)| *part == petra::ModeLinePart::Position)
        .expect("the position is drawn")
        .1;
    let between = (position.x + position.width) as f32 + 3.0;
    assert_eq!(engine.click_command_at(between, mode.y as f32 + 2.0), None);
    engine.click(between, mode.y as f32 + 2.0);
    assert_eq!(engine.editor().selected_window(), right);
    assert_eq!(engine.editor().point(), 12);
    assert_eq!(engine.editor().window_point(left), Some(2));

    // In the selected window a click only moves point.
    let text = frame_of(&engine, right).text.unwrap();
    engine.click(text.x as f32 + 2.0, (text.y + line_h) as f32 + 2.0);
    assert_eq!(engine.editor().selected_window(), right);
    assert_eq!(engine.editor().point(), 4);

    // While a prompt is open a click selects nothing.
    keys_at(&mut engine, "SPC :", t0);
    let text = frame_of(&engine, left).text.unwrap();
    engine.click(text.x as f32 + 2.0, text.y as f32 + 2.0);
    assert_eq!(engine.editor().selected_window(), right);
}

const URL: &str = "https://example.test/page";
const SNAPSHOT: &str = r#"(snap "1000-1" 0 (o 1 "body") (o 2 "h1") "A heading" c (o 3 "p") "Mirrored text of the page." c c)"#;

/// Open `URL` as a host's web view would report it, with its mirror.
fn open(engine: &mut Engine) -> u64 {
    let buffer = engine.editor_mut().browse(URL).expect("the page opens");
    assert!(matches!(
        engine.take_web_commands()[..],
        [WebCommand::Open { .. }]
    ));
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
    buffer
}

/// A web view is in one place. Of the windows that show a page, the selected one (or else
/// the first) is left to the host's web view, and the others draw the page's mirror.
#[test]
fn a_web_surface_is_in_the_window_that_shows_its_page() {
    let Some(mut engine) = engine("a_web_surface_is_in_the_window_that_shows_its_page") else {
        return;
    };
    engine.set_web_host(true);
    let t0 = Instant::now();
    let scratch = engine.editor().current_buffer();
    // The page on the right, the scratch buffer on the left.
    let left = engine.editor().selected_window();
    let right = engine
        .editor_mut()
        .split_window(left, Direction::Right, None)
        .unwrap();
    engine.editor_mut().select_window(right).unwrap();
    let page = open(&mut engine);
    assert_eq!(engine.editor().window_buffer(right), Some(page));
    assert_eq!(engine.editor().window_buffer(left), Some(scratch));
    let background = settle(&mut engine);

    let surface = engine.web_surfaces()[0];
    let frame = frame_of(&engine, right);
    assert_eq!((surface.buffer, surface.window), (page, right));
    assert!(surface.visible && frame.web && !frame.page);
    assert_eq!(Some(surface.rect), frame.text);
    assert!(
        surface.rect.x > 440 && surface.rect.width < 460,
        "{surface:?}"
    );
    // The box is left empty for the web view: nothing but background in it.
    let rect = surface.rect;
    let window_background = background.pixels[(rect.y * background.width + rect.x) as usize];
    for y in (rect.y..rect.y + rect.height).step_by(7) {
        for x in (rect.x..rect.x + rect.width).step_by(5) {
            let pixel = background.pixels[(y * background.width + x) as usize];
            assert_eq!(pixel, window_background, "at {x},{y}");
        }
    }

    // `M-h` from the page in normal state is edom's: it selects the window to the left.
    // The surface stays where its page is, and without the keyboard.
    assert_eq!(engine.web_key_goes_to_page("M-h".parse().unwrap()), None);
    keys_at(&mut engine, "M-h", t0);
    assert_eq!(engine.editor().selected_window(), left);
    settle(&mut engine);
    let surface = engine.web_surfaces()[0];
    assert_eq!((surface.window, surface.visible), (right, true));
    assert!(!surface.has_keys);
    // And `M-l` goes back to it.
    keys_at(&mut engine, "M-l", t0);
    assert_eq!(engine.editor().selected_window(), right);

    // The keyboard follows the selected window: in insert state on the page, keys go to
    // the page; from the other window they never do.
    keys_at(&mut engine, "i", t0);
    assert!(engine.web_surfaces()[0].has_keys);
    assert_eq!(
        engine.web_key_goes_to_page("C-l".parse().unwrap()),
        Some(page),
        "in insert state the page has C-l"
    );
    assert_eq!(engine.web_key_goes_to_page("s-h".parse().unwrap()), None);
    assert_eq!(engine.web_key_goes_to_page("M-h".parse().unwrap()), None);
    keys_at(&mut engine, "M-h", t0);
    assert_eq!(engine.editor().selected_window(), left);
    assert!(!engine.web_surfaces()[0].has_keys);
    assert_eq!(engine.web_key_goes_to_page("a".parse().unwrap()), None);

    // The page shown in the selected window while the other shows it: it moves to the
    // selected window, and the other shows another buffer, not the page's mirror
    // (WIN-0017).
    engine.editor_mut().set_window_buffer(left, page).unwrap();
    settle(&mut engine);
    assert_eq!(engine.editor().selected_window(), left);
    assert_ne!(engine.editor().window_buffer(right), Some(page));
    let surface = engine.web_surfaces()[0];
    assert_eq!((surface.window, surface.visible), (left, true));
    let (a, b) = (frame_of(&engine, left), frame_of(&engine, right));
    assert!(a.web && !a.page, "{a:?}");
    assert!(!b.web && !b.page, "no mirror is drawn: {b:?}");
    assert_eq!(Some(surface.rect), a.text);
    // Selecting the other window leaves the web view where its page is.
    keys_at(&mut engine, "M-l", t0);
    settle(&mut engine);
    let surface = engine.web_surfaces()[0];
    assert_eq!(surface.window, left);
    assert!(frame_of(&engine, left).web && !frame_of(&engine, right).page);

    // In another workspace the surface is kept, hidden. (The page is still in insert state:
    // `M-h` above left it without leaving insert, so ESC first.)
    keys_at(&mut engine, "ESC s-L", t0);
    settle(&mut engine);
    let surface = engine.web_surfaces()[0];
    assert!(!surface.visible);
    assert_eq!(surface.buffer, page);
    keys_at(&mut engine, "s-h", t0);
    settle(&mut engine);
    assert!(engine.web_surfaces()[0].visible);
}

/// Dragging over text with the main button held selects it as `v` would, and `y` copies
/// it (EN-0019). A click leaves the selection.
#[test]
fn dragging_over_text_selects_it_in_visual_state_and_y_copies_it() {
    let Some(mut engine) = engine("dragging_over_text_selects_it") else {
        return;
    };
    let t0 = Instant::now();
    keys_at(&mut engine, "i h e l l o SPC w o r l d ESC", t0);
    settle(&mut engine);
    // Where the characters are, from the cursor at the first and the last ("d", column
    // 10): an advance is not a whole number of pixels.
    keys_at(&mut engine, "0", t0);
    settle(&mut engine);
    let first = engine.renderer().cursor_rect().unwrap();
    keys_at(&mut engine, "$", t0);
    settle(&mut engine);
    let last = engine.renderer().cursor_rect().unwrap();
    let advance = (last.x - first.x) as f32 / 10.0;
    let at = |column: u32| {
        (
            first.x as f32 + (column as f32 + 0.5) * advance,
            first.y as f32 + first.height as f32 / 2.0,
        )
    };

    // A press on the "w" moves point; nothing is selected yet.
    let (x, y) = at(6);
    engine.click_at(x, y, t0);
    assert_eq!(engine.editor().point(), 6);
    assert!(!engine.editor().evil_state().unwrap().is_visual());
    // Moving on the same character selects nothing.
    assert!(!engine.text_drag_to(x + 1.0, y, t0));
    // Dragging to the "l" of "world" selects "worl", inclusive as visual state is.
    let (x, y) = at(9);
    assert!(engine.text_drag_to(x, y, t0));
    engine.text_drag_release();
    assert_eq!(
        engine.editor().evil_state(),
        Some(petra::EvilState::Visual { linewise: false })
    );
    keys_at(&mut engine, "y", t0);
    assert!(!engine.editor().evil_state().unwrap().is_visual());
    assert_eq!(
        engine.editor().kill_ring().first().map(String::as_str),
        Some("worl")
    );

    // After the release, moving the pointer selects nothing more.
    let (x, y) = at(1);
    assert!(!engine.text_drag_to(x, y, t0));

    // A drag, then a click: the click leaves visual state and only moves point.
    let (x, y) = at(0);
    engine.click_at(x, y, t0);
    let (x2, y2) = at(4);
    assert!(engine.text_drag_to(x2, y2, t0));
    engine.text_drag_release();
    assert!(engine.editor().evil_state().unwrap().is_visual());
    engine.click_at(x, y, t0);
    assert!(!engine.editor().evil_state().unwrap().is_visual());
    assert_eq!(engine.editor().point(), 0);
}
