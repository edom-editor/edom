//! The browser bar in a page's mode line (WV-0026), without a GPU: what it says, its colours'
//! contrast, and what computing it costs.

use std::sync::Arc;

use edom_core::{MemNet, PageSecurity, WebEvent, WebPhase};

use super::*;

pub(crate) const PAGE: &str = "https://en.example.org/wiki/Some/Deep/Path/To/An/Article";

/// An editor in evil's normal state whose host shows web pages, with `url` open in a web
/// page and the view's first report played: committed, still loading at 400 thousandths.
pub(crate) fn web_editor(url: &str) -> (Editor, BufferId) {
    let mut editor = Editor::new();
    editor.set_fetcher(Arc::new(MemNet::new()));
    editor.set_web_host(true);
    editor.set_evil(true);
    let buffer = editor.browse(url).expect("the page opens");
    editor.take_web_commands();
    web_state(&mut editor, buffer, WebPhase::Committed, url, true);
    editor.web_event(buffer, WebEvent::Progress(400));
    (editor, buffer)
}

pub(crate) fn web_state(
    editor: &mut Editor,
    buffer: BufferId,
    phase: WebPhase,
    url: &str,
    loading: bool,
) {
    editor.web_event(
        buffer,
        WebEvent::State {
            phase,
            url: Some(url.to_owned()),
            title: Some("An Article".to_owned()),
            loading,
            history: vec![url.to_owned()],
            index: 0,
        },
    );
}

pub(crate) fn secure(editor: &mut Editor, buffer: BufferId, only_secure: bool) {
    editor.web_event(
        buffer,
        WebEvent::Security {
            only_secure,
            certificates: Some(vec!["en.example.org".to_owned(), "Example CA".to_owned()]),
        },
    );
}

#[test]
fn a_web_pages_mode_line_is_a_compact_browser_bar() {
    let (mut editor, buffer) = web_editor(PAGE);
    let text = mode_line_text(&editor);
    assert_eq!(text.left(), "N");
    assert_eq!(text.state, Some(StateBlock::Normal));
    assert_eq!((text.workspace.as_str(), text.place), ("1", Some((2, 2))));
    let bar = text.bar.expect("a bar");
    assert_eq!(bar.security, PageSecurity::Unknown);
    assert_eq!(
        (
            bar.subdomain.as_str(),
            bar.domain.as_str(),
            bar.path.as_str()
        ),
        ("en.", "example.org", "/wiki/\u{2026}/Article")
    );
    assert_eq!(bar.title, "An Article");
    assert_eq!(bar.progress, Some(400));
    assert_eq!(text.mode, "Web");

    secure(&mut editor, buffer, true);
    web_state(&mut editor, buffer, WebPhase::Finished, PAGE, false);
    let text = mode_line_text(&editor);
    let bar = text.bar.clone().unwrap();
    assert_eq!(bar.security, PageSecurity::Secure);
    assert_eq!(bar.progress, None);
    // No history to go through, no zoom: none of it is said.
    let right = text.right_text();
    assert!(
        !right.contains('\u{2039}') && !right.contains('%'),
        "{right}"
    );

    // Zoomed, with somewhere to go back to.
    keys(&mut editor, "+");
    let next = "https://en.example.org/";
    editor.web_event(
        buffer,
        WebEvent::State {
            phase: WebPhase::Finished,
            url: Some(next.to_owned()),
            title: None,
            loading: false,
            history: vec![PAGE.to_owned(), next.to_owned()],
            index: 1,
        },
    );
    let text = mode_line_text(&editor);
    let right = text.right_text();
    assert!(right.starts_with("\u{2039}  110%"), "{right}");
    assert_eq!(text.bar.unwrap().path, "");
    // A buffer that is no page has no bar.
    assert!(mode_line_text(&editor_with("text")).bar.is_none());
}

#[test]
fn the_bars_colours_read_on_both_mode_lines_of_both_themes() {
    use super::theme::contrast;
    for theme in [Theme::light(), Theme::dark()] {
        for background in [theme.mode_line_background(), theme.mode_line_inactive()] {
            let warning = contrast(theme.warning(), background);
            assert!(warning >= 4.5, "{theme:?}: warning {warning:.2}");
            // The counts of errors and warnings (decision 0021).
            for (name, color) in [("error", theme.error()), ("amber", theme.amber())] {
                let c = contrast(color, background);
                assert!(c >= 4.5, "{theme:?}: {name} {c:.2}");
            }
        }
        let pill = contrast(theme.accent_text(), theme.accent_tint());
        assert!(pill >= 4.5, "{theme:?}: the workspace's pill {pill:.2}");
        for block in [theme.cursor, theme.insert_state(), theme.visual_state()] {
            let c = contrast(theme.cursor_text, block);
            assert!(c >= 4.5, "{theme:?}: a state block {block:06x} {c:.2}");
        }
        let dim = contrast(theme.mode_line_dim(), theme.mode_line_background());
        assert!(dim >= 3.0, "{theme:?}: dim {dim:.2}");
        let css = theme_css(&theme);
        assert!(css.contains("--warning: #") && css.contains("--mode-line-dim: #"));
    }
}

/// What the mode line of a web page costs to compute, while it loads (the bar's every
/// part set). Run with `cargo test -p petra --release measure_the_page_mode_line --
/// --ignored --nocapture`.
#[test]
#[ignore = "a measurement"]
fn measure_the_page_mode_line_text() {
    use std::time::Instant;
    let (mut editor, buffer) = web_editor(PAGE);
    secure(&mut editor, buffer, true);
    let window = editor.window_view(editor.selected_window()).unwrap();
    let mut samples = Vec::new();
    for _ in 0..20_000 {
        let started = Instant::now();
        std::hint::black_box(window_mode_line_text(&editor, &window));
        samples.push(started.elapsed().as_nanos() as u64);
    }
    samples.sort_unstable();
    let at = |q: f64| samples[((samples.len() - 1) as f64 * q) as usize] as f64 / 1000.0;
    eprintln!(
        "page mode line text:p50 {:.2} us, p99 {:.2} us, max {:.2} us: {:?}",
        at(0.5),
        at(0.99),
        at(1.0),
        window_mode_line_text(&editor, &window)
    );
}

/// What a frame costs on the CPU when only the progress line moved, against one in which
/// nothing changed. Run with `cargo test -p petra --release measure_a_progress_step --
/// --ignored --nocapture`.
#[test]
#[ignore = "a measurement"]
fn measure_a_progress_step() {
    use std::time::Instant;
    let (mut editor, buffer) = web_editor(PAGE);
    secure(&mut editor, buffer, true);
    let mut view = View::new(2.0);
    sized(&mut view, &mut editor, 1400, 800);
    view.take_stats();
    let mut frames = |editor: &mut Editor, step: bool| {
        let mut samples = Vec::new();
        for n in 0..2_000u16 {
            if step {
                editor.web_event(buffer, WebEvent::Progress(100 + n % 800));
            }
            let started = Instant::now();
            build(&mut view, editor, 1400, 800);
            samples.push(started.elapsed().as_nanos() as u64);
        }
        samples.sort_unstable();
        let stats = view.take_stats();
        let at = |q: f64| samples[((samples.len() - 1) as f64 * q) as usize] as f64 / 1000.0;
        (at(0.5), at(0.99), stats.restyled / 2_000)
    };
    let still = frames(&mut editor, false);
    let moving = frames(&mut editor, true);
    eprintln!(
        "frame, nothing changed: p50 {:.1} us, p99 {:.1} us, {} restyled a frame; \
         progress moved: p50 {:.1} us, p99 {:.1} us, {} restyled a frame",
        still.0, still.1, still.2, moving.0, moving.1, moving.2
    );
}
