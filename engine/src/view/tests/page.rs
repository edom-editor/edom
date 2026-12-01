//! CPU-side tests of drawing a large page: what a frame costs while the page is laid out
//! and after.

use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_core::MemNet;

use super::*;

pub(crate) const LARGE: &str = "http://site.test/large";

/// A page of `paragraphs` paragraphs with a link in each: at 5,000, 720 KB of source, 25,005
/// nodes and 538,889 characters of text.
pub(crate) fn large_page(paragraphs: usize) -> String {
    let mut source = String::from("<html><head><title>Large</title></head><body>");
    for i in 0..paragraphs {
        source.push_str(&format!(
            "<p id=p{i}>Paragraph {i} has <a href=\"/p/{i}\">a link</a> and some more text \
             to make it a line or two long when it is laid out in a window.</p>"
        ));
    }
    source.push_str("</body></html>");
    source
}

/// Wait for the page being fetched to be applied.
pub(crate) fn settle(editor: &mut Editor) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        editor.poll_background();
        if editor.pending_loads() == 0 {
            return;
        }
        assert!(Instant::now() < deadline, "loads never finished");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// An editor in evil's normal state showing a page of `paragraphs` paragraphs.
pub(crate) fn editor_with_page(paragraphs: usize) -> Editor {
    let net = Arc::new(MemNet::new());
    net.serve(LARGE, "text/html", large_page(paragraphs));
    let mut editor = Editor::new();
    crate::html::install_commands(&mut editor);
    editor.set_fetcher(net);
    editor.set_evil(true);
    editor.browse(LARGE).unwrap();
    settle(&mut editor);
    editor
}

/// Invariant 5 on the render path, in counts: a large page is laid out a budget's worth a
/// frame, each frame shows what there is so far, and keys are served between the frames.
/// Before, the first frame of this page shaped all 5,000 paragraphs (130 ms in a release
/// build) and every later frame painted all of them (2.4 ms).
#[test]
fn a_large_page_is_laid_out_over_many_frames_with_keys_served_between() {
    use crate::document::PAGE_BUDGET;
    // A paragraph is finished once begun; the longest here is under 120 bytes.
    let per_frame = (PAGE_BUDGET + 120) as u64;

    let mut editor = editor_with_page(5000);
    let buffer = editor.current_buffer();
    let mut view = View::new(1.0);
    build(&mut view, &editor, 1000, 800);
    let first = view.take_stats();
    assert!(
        first.restyled > 10_000,
        "styled in the first frame: {first:?}"
    );
    assert!(first.page.bytes_shaped <= per_frame, "{first:?}");
    assert!(first.page.inline_shaped < 60, "{first:?}");
    assert!(first.page_boxes_painted < 60, "what is in view: {first:?}");
    assert!(view.page_incomplete(), "another frame is due");
    let mut cursor = view
        .cursor_rect()
        .expect("the top of the page is shown at once");

    let mut frames = 1;
    let mut shaped = first.page.bytes_shaped;
    while view.page_incomplete() {
        // A key between two frames is handled at once and the next frame shows it.
        let before = editor.point();
        keys(&mut editor, "w");
        assert!(editor.point() > before);
        build(&mut view, &editor, 1000, 800);
        let stats = view.take_stats();
        assert_eq!(stats.restyled, 0);
        assert!(stats.page.bytes_shaped <= per_frame, "{stats:?}");
        assert!(stats.page.bytes_shaped > 0, "{stats:?}");
        assert!(stats.page_boxes_painted < 60, "{stats:?}");
        let moved = view.cursor_rect().expect("the cursor is in what is built");
        assert_ne!(moved, cursor);
        cursor = moved;
        shaped += stats.page.bytes_shaped;
        frames += 1;
    }
    // All of it was shaped, once: the page's text without the 4,999 line breaks.
    assert_eq!(shaped, 538_889 - 4_999);
    assert!((100..200).contains(&frames), "{frames}");

    // Finished: a frame with nothing new builds nothing and paints what is in view.
    build(&mut view, &editor, 1000, 800);
    let stats = view.take_stats();
    assert_eq!(stats.page, LayoutStats::default());
    assert_eq!(stats.restyled, 0);
    assert!((10..60).contains(&stats.page_boxes_painted), "{stats:?}");
    // So does a frame at the end of the page.
    keys(&mut editor, "G");
    build(&mut view, &editor, 1000, 800);
    let stats = view.take_stats();
    assert_eq!(stats.page, LayoutStats::default());
    assert!((10..60).contains(&stats.page_boxes_painted), "{stats:?}");
    let end = view.cursor_rect().expect("the end of the page is in view");
    assert!(end.y > 400, "{end:?}");

    // The page is replaced: its boxes are freed a few hundred a frame while the new
    // page's are built, and the top of the new page is on screen from the first frame.
    editor.page_reload(buffer).unwrap();
    settle(&mut editor);
    let mut freed = 0;
    let mut frames = 0;
    loop {
        build(&mut view, &editor, 1000, 800);
        let stats = view.take_stats();
        assert!(stats.page.boxes_freed <= 256, "{stats:?}");
        assert!(stats.page.bytes_shaped <= per_frame, "{stats:?}");
        assert!(view.cursor_rect().is_some());
        freed += stats.page.boxes_freed;
        frames += 1;
        if !view.page_incomplete() {
            break;
        }
    }
    // 5,000 paragraphs, `body`, `html` and the viewport.
    assert_eq!(freed, 5003);
    assert!((100..200).contains(&frames), "{frames}");
}

/// Point may be put where the page has no boxes yet. The cursor appears there, and the
/// view goes there, when it has. A page that is not in view is not worked on.
#[test]
fn the_view_follows_point_into_a_part_laid_out_later() {
    let mut editor = editor_with_page(600);
    let mut view = View::new(1.0);
    build(&mut view, &editor, 1000, 800);
    assert!(view.page_incomplete());
    keys(&mut editor, "G");
    build(&mut view, &editor, 1000, 800);
    assert!(view.cursor_rect().is_none(), "nothing there yet");
    assert!(view.page_incomplete());

    // Another buffer in view: the page waits and asks for no frames.
    let page = editor.current_buffer();
    let scratch = editor.find_buffer("*scratch*").unwrap();
    editor.switch_to_buffer(scratch).unwrap();
    view.take_stats();
    for _ in 0..3 {
        build(&mut view, &editor, 1000, 800);
        assert!(!view.page_incomplete());
    }
    assert_eq!(view.take_stats().page, LayoutStats::default());
    editor.switch_to_buffer(page).unwrap();

    let mut frames = 0;
    loop {
        build(&mut view, &editor, 1000, 800);
        frames += 1;
        if !view.page_incomplete() {
            break;
        }
        assert!(view.cursor_rect().is_none());
    }
    assert!(frames > 5, "{frames}");
    let cursor = view.cursor_rect().expect("the view went to point");
    assert!(cursor.y > 400, "{cursor:?}");
    // And it stays there.
    build(&mut view, &editor, 1000, 800);
    assert_eq!(view.cursor_rect(), Some(cursor));
}

/// What frames of a large page cost. Run with
/// `cargo test --release -p petra --lib -- --ignored --nocapture frames_of_a_large_page`.
#[test]
#[ignore = "timing, not a correctness check"]
fn frames_of_a_large_page() {
    let mut editor = editor_with_page(5000);
    let mut view = View::new(1.0);
    let mut scene = Scene::new();
    let mut frame = |view: &mut View, editor: &Editor| {
        let start = Instant::now();
        view.build(editor, 1000, 1042, &mut scene);
        (start.elapsed(), view.take_stats())
    };
    // A frame of an empty buffer first, so that fonts and the chrome are not in the numbers.
    let plain = Editor::new();
    frame(&mut view, &plain);

    let (first, stats) = frame(&mut view, &editor);
    eprintln!("first frame of the page: {first:?}; {stats:?}");
    let mut rest = Vec::new();
    while view.page_incomplete() {
        rest.push(frame(&mut view, &editor).0);
    }
    rest.sort();
    eprintln!(
        "laid out after {} more frames, {:?} in all: median {:?}, nine in ten under {:?}, \
         longest {:?}",
        rest.len(),
        rest.iter().sum::<Duration>(),
        rest[rest.len() / 2],
        rest[rest.len() * 9 / 10],
        rest[rest.len() - 1]
    );

    let mut times = |what: &str, editor: &mut Editor, view: &mut View, key: &str, n: usize| {
        let mut all = Vec::new();
        for _ in 0..n {
            if !key.is_empty() {
                keys(editor, key);
            }
            all.push(frame(view, editor).0);
        }
        all.sort();
        eprintln!(
            "{what}: frame median {:?}, worst {:?} over {n}",
            all[n / 2],
            all[n - 1]
        );
    };
    times("nothing changed", &mut editor, &mut view, "", 200);
    times("after `w`", &mut editor, &mut view, "w", 200);
    times("after `TAB`", &mut editor, &mut view, "TAB", 200);
    times("after `C-d`", &mut editor, &mut view, "C-d", 100);
    times(
        "after `G` and `g g` in turn",
        &mut editor,
        &mut view,
        "G",
        1,
    );
    times("after `g g`", &mut editor, &mut view, "g g", 1);

    // A reload: the old page's styles and boxes go and the new page's come.
    let buffer = editor.current_buffer();
    editor.page_reload(buffer).unwrap();
    settle(&mut editor);
    let (first, _) = frame(&mut view, &editor);
    let mut rest = Vec::new();
    while view.page_incomplete() {
        rest.push(frame(&mut view, &editor).0);
    }
    rest.sort();
    eprintln!(
        "after a reload: first frame {first:?}, then {} frames: median {:?}, nine in ten \
         under {:?}, longest {:?}",
        rest.len(),
        rest[rest.len() / 2],
        rest[rest.len() * 9 / 10],
        rest[rest.len() - 1]
    );
}
