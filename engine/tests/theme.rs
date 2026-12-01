//! The dark theme end to end: the engine draws in the theme of the editor's appearance
//! (`load-theme`, or the system's), buffers and pages alike (decision 0019). Skipped,
//! visibly, on a machine with no usable GPU.

use std::sync::Arc;
use std::time::{Duration, Instant};

use petra::edom_core::{MemNet, Value};
use petra::edom_protocol::Op;
use petra::{Appearance, Editor, Engine, Frame, Renderer, Session, Theme, ThemeChoice};

fn engine(name: &str) -> Option<Engine> {
    match Renderer::try_new() {
        Ok(renderer) => {
            let mut engine =
                Engine::with_renderer(Session::headless(edom_dist::editor()), renderer);
            engine.resize(400, 160, 1.0);
            Some(engine)
        }
        Err(error) => {
            edom_test_support::skip("gpu", &format!("{name}: {error}"));
            None
        }
    }
}

/// Relative luminance in WCAG's sense, of a `0x00RRGGBB` pixel: the core's, the one
/// formula (faces-themes R67).
fn luminance(rgb: u32) -> f64 {
    petra::edom_core::luminance(rgb & 0x00FF_FFFF)
}

fn close(a: u32, b: u32) -> bool {
    (0..3).all(|i| ((a >> (8 * i)) & 0xFF).abs_diff((b >> (8 * i)) & 0xFF) <= 3)
}

/// The pixels of the top `rows` rows of the frame.
fn top(frame: &Frame, rows: u32) -> &[u32] {
    &frame.pixels[..(rows * frame.width) as usize]
}

fn insert(editor: &mut Editor, text: &str) {
    let buffer = editor.current_buffer();
    editor
        .apply_ops(
            buffer,
            &[Op::Insert {
                pos: 0,
                text: text.to_owned(),
            }],
            petra::edom_protocol::TxnSource::User,
            None,
        )
        .unwrap();
}

// spec: engine/faces-themes#R45
#[test]
fn a_buffer_in_the_dark_theme_is_light_text_on_a_dark_background() {
    let Some(mut engine) = engine("a_buffer_in_the_dark_theme_is_light_text_on_a_dark_background")
    else {
        return;
    };
    insert(engine.editor_mut(), "Hello, dark world\nsecond line");
    let mut frame = Frame::new(0, 0);
    engine.render_to_frame(&mut frame).unwrap();
    let light = Theme::light();
    // The top right corner is the background: the light theme's while the system is light.
    let corner = frame.pixels[frame.width as usize - 1];
    assert!(close(corner, light.background), "{corner:06x}");

    // Dark chosen: a frame is due, and it is drawn dark.
    engine
        .editor_mut()
        .run_command_with_args("load-theme", None, vec![Value::Str("dark".into())]);
    assert!(engine.needs_redraw());
    engine.render_to_frame(&mut frame).unwrap();
    let dark = Theme::dark();
    assert_eq!(engine.renderer().theme(), dark);
    let corner = frame.pixels[frame.width as usize - 1];
    assert!(close(corner, dark.background), "{corner:06x}");
    assert!(luminance(corner) < 0.02, "{corner:06x}");
    // The text of the first two lines: light ink on the dark background, and no pixel of
    // the light theme's.
    let lines = top(&frame, 34);
    let ink = lines.iter().filter(|p| luminance(**p) > 0.5).count();
    assert!(ink > 100, "{ink} light pixels of text");
    assert!(!lines.iter().any(|p| close(*p, light.background)));
    let backgrounds = lines.iter().filter(|p| close(**p, dark.background)).count();
    assert!(
        backgrounds > lines.len() / 2,
        "{backgrounds} of {}",
        lines.len()
    );
    // The echo area at the bottom is the dark echo background.
    let bottom = frame.pixels[frame.pixels.len() - 1];
    assert!(luminance(bottom) < 0.03, "{bottom:06x}");

    // Back to the system's appearance, which the front end says is dark: still dark.
    engine.editor_mut().set_theme_choice(ThemeChoice::Auto);
    engine.editor_mut().set_system_appearance(Appearance::Dark);
    engine.render_to_frame(&mut frame).unwrap();
    assert_eq!(engine.renderer().theme(), dark);
    // And light when the system turns light.
    engine.editor_mut().set_system_appearance(Appearance::Light);
    assert!(engine.needs_redraw());
    engine.render_to_frame(&mut frame).unwrap();
    assert_eq!(engine.renderer().theme(), light);
    let corner = frame.pixels[frame.width as usize - 1];
    assert!(close(corner, light.background), "{corner:06x}");
}

// spec: engine/faces-themes#R48
#[test]
fn a_page_without_a_stylesheet_takes_the_dark_theme_and_one_with_keeps_its_own() {
    let Some(mut engine) = engine("a_page_without_a_stylesheet_takes_the_dark_theme") else {
        return;
    };
    let net = Arc::new(MemNet::new());
    net.serve(
        "http://site.test/plain",
        "text/html",
        "<html><body><h1>Plain</h1><p>No stylesheet here, so the theme's colours.</p></body></html>",
    );
    net.serve(
        "http://site.test/styled",
        "text/html",
        "<html><head><style>html { background-color: #ffffee; color: #111111 }</style></head>\
         <body><h1>Styled</h1><p>Its own colours.</p></body></html>",
    );
    engine.editor_mut().set_fetcher(net);
    engine.editor_mut().set_theme_choice(ThemeChoice::Dark);
    let dark = Theme::dark();
    let mut frame = Frame::new(0, 0);
    for (url, background) in [
        ("http://site.test/plain", dark.background),
        ("http://site.test/styled", 0x00FF_FFEE),
    ] {
        engine.editor_mut().browse(url).unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        while engine.editor().pending_loads() > 0 {
            engine.pump();
            assert!(Instant::now() < deadline, "loads never finished");
            std::thread::sleep(Duration::from_millis(1));
        }
        engine.pump();
        for _ in 0..10 {
            engine.render_to_frame(&mut frame).unwrap();
            if !engine.needs_redraw() {
                break;
            }
        }
        // Well inside the page, right of its text.
        let pixel = frame.pixels[(60 * frame.width + frame.width - 20) as usize];
        assert!(close(pixel, background), "{url}: {pixel:06x}");
        let lines = top(&frame, 60);
        if background == dark.background {
            assert!(
                lines.iter().filter(|p| luminance(**p) > 0.5).count() > 100,
                "{url}"
            );
        }
    }
}
