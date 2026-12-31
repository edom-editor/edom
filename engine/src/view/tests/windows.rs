//! CPU-side tests of drawing the editor's windows: the split tree as elements laid out by
//! Taffy, one view and one mode line per window, and what a frame costs with several.

use edom_core::{Axis, Direction, Op, TxnSource, WindowId};

use super::*;
use crate::windows::WindowFrame;

/// Four windows in a two by two arrangement, each on a buffer of its own, the top left one
/// selected. Returns the windows top left, bottom left, top right, bottom right.
fn two_by_two(editor: &mut Editor) -> [WindowId; 4] {
    let top_left = editor.selected_window();
    let top_right = editor
        .split_window(top_left, Direction::Right, None)
        .unwrap();
    let bottom_left = editor
        .split_window(top_left, Direction::Down, None)
        .unwrap();
    let bottom_right = editor
        .split_window(top_right, Direction::Down, None)
        .unwrap();
    for (window, name) in [
        (bottom_left, "bottom-left"),
        (top_right, "top-right"),
        (bottom_right, "bottom-right"),
    ] {
        let buffer = editor.create_buffer(name);
        editor
            .apply_ops(
                buffer,
                &[Op::Insert {
                    pos: 0,
                    text: format!("this is {name}\nsecond line\n"),
                }],
                TxnSource::Native,
                None,
            )
            .unwrap();
        editor.set_window_buffer(window, buffer).unwrap();
    }
    [top_left, bottom_left, top_right, bottom_right]
}

fn frame_of(view: &View, window: WindowId) -> WindowFrame {
    *view
        .window_frames()
        .iter()
        .find(|frame| frame.window == window)
        .expect("the window was drawn")
}

/// A buffer of `lines` lines made in one batch, shown in the selected window.
fn fill(editor: &mut Editor, lines: usize) {
    let text: String = (0..lines).map(|i| format!("line number {i}\n")).collect();
    let buffer = editor.current_buffer();
    editor
        .apply_ops(
            buffer,
            &[Op::Insert { pos: 0, text }],
            TxnSource::Native,
            None,
        )
        .unwrap();
    editor.set_point(buffer, 0).unwrap();
}

// spec: engine/rendering#R14
#[test]
fn a_split_layout_is_laid_out_from_the_shares_with_a_view_and_a_mode_line_per_window() {
    let mut view = View::new(1.0);
    let (_, line_h) = cell(&view);
    let cell_w = view.metrics().cell_w;
    let pad = view.pad() as u32;
    let mut editor = editor_with("top left");
    let [top_left, bottom_left, top_right, bottom_right] = two_by_two(&mut editor);
    sized(&mut view, &mut editor, 801, 600);
    build(&mut view, &editor, 801, 600);

    // In the layout's order: the left column from the top, then the right column.
    let order: Vec<WindowId> = view.window_frames().iter().map(|f| f.window).collect();
    assert_eq!(order, [top_left, bottom_left, top_right, bottom_right]);
    let echo = view.echo_rect().unwrap();
    let [a, b, c, d] = [top_left, bottom_left, top_right, bottom_right].map(|w| frame_of(&view, w));

    // Two columns of equal width with a line of one pixel between them, each column two
    // windows of equal height, filling everything above the echo line.
    assert_eq!((a.rect.x, a.rect.y), (0, 0));
    assert_eq!(a.rect.width, 400);
    assert_eq!(c.rect.x, 401, "one pixel of divider");
    assert_eq!(c.rect.x + c.rect.width, 801);
    assert_eq!((b.rect.x, b.rect.width), (a.rect.x, a.rect.width));
    assert_eq!((d.rect.x, d.rect.width), (c.rect.x, c.rect.width));
    assert_eq!(a.rect.y + a.rect.height, b.rect.y);
    assert_eq!(b.rect.y + b.rect.height, echo.y);
    assert_eq!(d.rect.y + d.rect.height, echo.y);
    assert!(a.rect.height.abs_diff(b.rect.height) <= 1, "{a:?} {b:?}");
    assert_eq!((c.rect.y, c.rect.height), (a.rect.y, a.rect.height));

    // Each window: its text inside the padding, its mode line under it, as wide as it is.
    for frame in [a, b, c, d] {
        let text = frame.text.expect("text");
        let mode = frame.mode_line.expect("a mode line");
        assert_eq!((text.x, text.y), (frame.rect.x + pad, frame.rect.y + pad));
        assert_eq!(text.width, frame.rect.width - 2 * pad);
        assert_eq!((mode.x, mode.width), (frame.rect.x, frame.rect.width));
        assert_eq!(
            mode.height,
            crate::chrome::mode_line_height(line_h as f32) as u32
        );
        assert_eq!(mode.y + mode.height, frame.rect.y + frame.rect.height);
        assert_eq!(text.y + text.height, mode.y);
        assert_eq!(frame.lines, (text.height / line_h) as usize);
        assert_eq!(frame.columns, (text.width as f32 / cell_w) as usize);
        assert!(!frame.page);
        // The editor was told, so scrolling by half a window and moving by geometry are
        // about what is on screen.
        assert_eq!(
            editor.window_size(frame.window),
            Some((frame.lines, frame.columns))
        );
    }

    // The cursor keys go to is in the selected window; the others show where their
    // points are, each inside its own text.
    assert!(a.selected && !b.selected && !c.selected && !d.selected);
    assert_eq!(view.cursor_rect(), a.cursor);
    assert_eq!(view.mode_line().map(|line| line.rect), a.mode_line);
    for frame in [a, b, c, d] {
        let cursor = frame.cursor.expect("every window shows its point");
        let text = frame.text.unwrap();
        assert!(cursor.x >= text.x && cursor.y >= text.y, "{frame:?}");
        assert!(
            cursor.y + cursor.height <= text.y + text.height,
            "{frame:?}"
        );
    }
    // The other windows are at the end of their buffers, on the third line.
    assert_eq!(
        (b.cursor.unwrap().x, b.cursor.unwrap().y),
        (pad, b.rect.y + pad + 2 * line_h)
    );

    // The elements are a tree of flex containers that carry the shares.
    let names = |view: &View, parent: NodeId| -> Vec<String> {
        let tree = view.chrome();
        tree.node(parent)
            .unwrap()
            .children()
            .iter()
            .filter_map(|child| tree.element(*child))
            .map(|element| match element.attr("class") {
                Some(class) => format!("{}.{class}", element.local_name()),
                None => element.local_name().to_owned(),
            })
            .collect()
    };
    let child = |view: &View, parent: NodeId| view.chrome().node(parent).unwrap().children()[0];
    let main = view
        .chrome()
        .descendants(Tree::ROOT)
        .into_iter()
        .find(|node| {
            let element = view.chrome().element(*node);
            element.is_some_and(|e| e.local_name() == "main")
        })
        .unwrap();
    assert_eq!(names(&view, main), ["split.columns"]);
    let columns = child(&view, main);
    assert_eq!(
        names(&view, columns),
        ["split.rows", "divider", "split.rows"]
    );
    let left = child(&view, columns);
    assert_eq!(names(&view, left), ["pane.corner", "pane"]);
    let pane = child(&view, left);
    assert_eq!(names(&view, pane), ["view", "modeline"]);
    assert_eq!(
        view.chrome().element(left).unwrap().attr("style"),
        Some("flex: 500000 1 0px")
    );

    // A window made wider: the shares change, the elements stay, and the sizes follow.
    editor.resize_window(top_left, Axis::Columns, 0.25).unwrap();
    sized(&mut view, &mut editor, 801, 600);
    let wide = frame_of(&view, top_left);
    assert_eq!(wide.rect.width, 600);
    assert_eq!(frame_of(&view, top_right).rect.x, 601);
    assert_eq!(child(&view, main), columns, "the same elements");
    assert_eq!(
        view.chrome().element(left).unwrap().attr("style"),
        Some("flex: 750000 1 0px")
    );
    assert_eq!(
        editor.window_size(top_left).map(|size| size.1),
        Some(wide.columns)
    );

    // One window again: one pane directly in the window area.
    editor.delete_other_windows(top_left).unwrap();
    build(&mut view, &editor, 801, 600);
    assert_eq!(view.window_frames().len(), 1);
    assert_eq!(frame_of(&view, top_left).rect.width, 801);
    assert_eq!(names(&view, main), ["pane.corner"]);
}

// spec: engine/rendering#R53
#[test]
fn the_mode_line_of_a_window_that_is_not_selected_is_dimmed_and_shows_its_buffers_state() {
    let mut view = View::new(1.0);
    let mut editor = evil_editor_with("some text");
    keys(&mut editor, "C-w v");
    let [left, right] = [editor.windows()[0], editor.windows()[1]];
    assert_eq!(editor.selected_window(), right);
    // The editor is told how wide the windows are, as the engine tells it: the mode line
    // fits what it says to that (fit.rs).
    sized(&mut view, &mut editor, 900, 300);
    build(&mut view, &editor, 900, 300);
    let texts = |view: &View| -> Vec<(String, Option<String>)> {
        let tree = view.chrome();
        tree.descendants(Tree::ROOT)
            .into_iter()
            .filter(|node| {
                tree.element(*node)
                    .is_some_and(|e| e.local_name() == "modeline")
            })
            .map(|node| {
                let class = tree.element(node).unwrap().attr("class");
                (tree.text_content(node), class.map(str::to_owned))
            })
            .collect()
    };
    assert_eq!(
        texts(&view),
        [
            (
                "1*scratch*1:0  AllFundamental".to_owned(),
                Some("inactive".to_owned())
            ),
            ("1*scratch*1:0  AllFundamental".to_owned(), None),
        ]
    );
    // Selecting the other window moves the dimming and the cursor.
    let before = view.cursor_rect().unwrap();
    assert_eq!(Some(before), frame_of(&view, right).cursor);
    keys(&mut editor, "M-h");
    assert_eq!(editor.selected_window(), left);
    build(&mut view, &editor, 900, 300);
    assert_eq!(
        texts(&view),
        [
            ("1*scratch*1:0  AllFundamental".to_owned(), None),
            (
                "1*scratch*1:0  AllFundamental".to_owned(),
                Some("inactive".to_owned())
            ),
        ]
    );
    assert_eq!(view.cursor_rect(), frame_of(&view, left).cursor);
    assert!(view.cursor_rect().unwrap().x < before.x);

    // While a prompt is open the cursor is in the minibuffer, and the window it was
    // opened from keeps a hollow one where its point is.
    keys(&mut editor, "SPC :");
    build(&mut view, &editor, 900, 300);
    let echo = view.echo_rect().unwrap();
    assert!(view.cursor_rect().unwrap().y >= echo.y);
    assert_eq!(
        view.prompt_rects().unwrap().inactive_cursor,
        frame_of(&view, left).cursor
    );
}

/// The state in a mode line is the state of the buffer the window shows, and the cursor of
/// the selected window has the shape of its buffer's state.
#[test]
fn each_mode_line_shows_the_state_of_its_windows_buffer() {
    let mut view = View::new(1.0);
    let (cell_w, _) = cell(&view);
    let mut editor = evil_editor_with("some text");
    let left = editor.selected_window();
    let right = editor.split_window(left, Direction::Right, None).unwrap();
    let other = editor.create_buffer("other");
    editor
        .apply_ops(
            other,
            &[Op::Insert {
                pos: 0,
                text: "one two".to_owned(),
            }],
            TxnSource::Native,
            None,
        )
        .unwrap();
    editor.set_window_buffer(right, other).unwrap();
    let states = |view: &View| -> Vec<String> {
        let tree = view.chrome();
        tree.descendants(Tree::ROOT)
            .into_iter()
            .filter(|node| {
                tree.element(*node)
                    .is_some_and(|e| e.local_name() == "modeline")
            })
            .map(|node| {
                // The edge of the state is the first child: its class says which state,
                // its colour in ui.css.
                let state = tree.node(node).unwrap().children()[0];
                let element = tree.element(state).unwrap();
                assert_eq!(element.local_name(), "state");
                element.attr("class").unwrap_or_default().to_owned()
            })
            .collect()
    };
    build(&mut view, &editor, 800, 300);
    assert_eq!(states(&view), ["normal", "normal"]);

    // Insert state in the left window's buffer: only its mode line says so.
    keys(&mut editor, "i");
    build(&mut view, &editor, 800, 300);
    assert_eq!(states(&view), ["insert", "normal"]);
    assert_eq!(view.cursor_rect().unwrap().width, 2, "a bar");

    // The right window is selected: its buffer is in normal state and gets a block; the
    // left one still says INSERT.
    editor.select_window(right).unwrap();
    build(&mut view, &editor, 800, 300);
    assert_eq!(states(&view), ["insert", "normal"]);
    assert!(view.cursor_rect().unwrap().width.abs_diff(cell_w) <= 1);
    keys(&mut editor, "V");
    build(&mut view, &editor, 800, 300);
    assert_eq!(states(&view), ["insert", "visual"]);

    // Back in the left window: a bar again, and the right one stays in visual state.
    editor.select_window(left).unwrap();
    build(&mut view, &editor, 800, 300);
    assert_eq!(states(&view), ["insert", "visual"]);
    assert_eq!(view.cursor_rect().unwrap().width, 2, "a bar");

    // A prompt has its own state; the mode lines keep saying what their buffers are in.
    keys(&mut editor, "M-x");
    build(&mut view, &editor, 800, 300);
    assert_eq!(states(&view), ["insert", "visual"]);
    keys(&mut editor, "ESC");
    build(&mut view, &editor, 800, 300);
    assert_eq!(states(&view), ["insert", "visual"]);
}

#[test]
fn the_same_buffer_in_two_windows_is_two_views_at_two_places() {
    let mut view = View::new(1.0);
    let (_, line_h) = cell(&view);
    let mut editor = edom_example_config::editor();
    editor.set_evil(true);
    fill(&mut editor, 500);
    let buffer = editor.current_buffer();
    sized(&mut view, &mut editor, 800, 300);
    keys(&mut editor, "C-w v");
    let [left, right] = [editor.windows()[0], editor.windows()[1]];
    sized(&mut view, &mut editor, 800, 300);
    // The new window is at the end of the buffer; the old one stays at the start.
    keys(&mut editor, "G");
    build(&mut view, &editor, 800, 300);
    let (a, b) = (frame_of(&view, left), frame_of(&view, right));
    assert_eq!((a.buffer, b.buffer), (buffer, buffer));
    assert_eq!(a.top_line, 0);
    assert_eq!(b.top_line + b.lines, 501);
    assert_eq!(a.cursor.unwrap().y, a.text.unwrap().y);
    assert_eq!(
        b.cursor.unwrap().y,
        b.text.unwrap().y + (b.lines as u32 - 1) * line_h
    );
    assert_eq!(view.top_line(), b.top_line, "the selected window's");

    // A point in each window maps to its own part of the buffer.
    let at = |view: &mut View, frame: &WindowFrame, row: u32| {
        let text = frame.text.unwrap();
        let (x, y) = (text.x as f32 + 2.0, (text.y + row * line_h) as f32 + 2.0);
        assert_eq!(view.window_at(x, y), Some(frame.window));
        match view.hit(&editor, x, y) {
            Some(Hit::Text { node, offset }) => {
                assert_eq!(node, buffer);
                editor.buffer(buffer).unwrap().line_of(offset)
            }
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(at(&mut view, &a, 2), 2);
    assert_eq!(at(&mut view, &b, 2), b.top_line + 2);
    // The mode line belongs to the window too.
    let mode = a.mode_line.unwrap();
    assert_eq!(
        view.window_at(mode.x as f32 + 3.0, mode.y as f32 + 3.0),
        Some(left)
    );

    // Lines typed above in the left window do not move what the right one shows: its
    // first line is a position in the text.
    let shown = |editor: &Editor, frame: &WindowFrame| {
        let leaf = editor.buffer(buffer).unwrap();
        let start = leaf.line_start(frame.top_line);
        leaf.rope()
            .slice(start..leaf.line_end(frame.top_line))
            .to_string()
    };
    let first = shown(&editor, &b);
    keys(&mut editor, "M-h O n e w ESC O n e w ESC");
    build(&mut view, &editor, 800, 300);
    let (a, b) = (frame_of(&view, left), frame_of(&view, right));
    assert_eq!(a.top_line, 0);
    assert_eq!(b.top_line + b.lines, 503);
    assert_eq!(shown(&editor, &b), first);

    // Scrolling the selected window leaves the other alone.
    keys(&mut editor, "C-d");
    build(&mut view, &editor, 800, 300);
    assert!(frame_of(&view, left).top_line > 0);
    assert_eq!(frame_of(&view, right).top_line, b.top_line);
}

/// The performance budget with several windows, in counts. One of four windows shows a
/// buffer of 100,000 lines.
#[test]
fn a_keystroke_in_one_of_four_windows_touches_only_what_it_changes() {
    let mut view = View::new(1.0);
    let mut editor = edom_example_config::editor();
    fill(&mut editor, 100_000);
    let buffer = editor.current_buffer();
    let [top_left, bottom_left, top_right, _] = two_by_two(&mut editor);
    let len = editor.buffer(buffer).unwrap().len_chars();
    editor.set_point(buffer, len / 2).unwrap();
    sized(&mut view, &mut editor, 1200, 800);
    sized(&mut view, &mut editor, 1200, 800);
    // The buffer becomes modified with the first character.
    editor.handle_key(KeyChord::char('x'));
    build(&mut view, &editor, 1200, 800);
    view.take_stats();
    assert_eq!(view.window_frames().len(), 4);

    // Typing: the leaf shapes the one line that changed. Nothing is restyled. The column
    // in the mode line of that window changes, so that one box is shaped and measured
    // again; no other box is built, in this window or in the other three.
    for c in ['a', 'b', 'c'] {
        editor.handle_key(KeyChord::char(c));
        build(&mut view, &editor, 1200, 800);
        let stats = view.take_stats();
        assert_eq!(stats.restyled, 0, "typing restyles nothing");
        assert_eq!(stats.lines_shaped, 1, "the line typed in");
        assert_eq!(stats.layout.boxes_built, 1, "the position in one mode line");
        assert_eq!(stats.layout.inline_shaped, 1);
        assert!(
            (1..=3).contains(&stats.layout.measured),
            "only that box is measured: {stats:?}"
        );
        assert_eq!(stats.layout.layouts, 1);
    }

    // Moving to another line: the position, and nothing else.
    editor.handle_key("C-n".parse().unwrap());
    build(&mut view, &editor, 1200, 800);
    let stats = view.take_stats();
    assert_eq!((stats.restyled, stats.lines_shaped), (0, 0));
    assert_eq!(stats.layout.boxes_built, 1);

    // Nothing changed: no style, no boxes, no layout pass, no shaping, four windows or one.
    build(&mut view, &editor, 1200, 800);
    assert_eq!(view.take_stats(), FrameStats::default());

    // Selecting another window: the two mode lines concerned change class, so they and
    // their parts (the hidden ones without their children, which are not styled while
    // hidden) are styled again, at most thirty elements each, and their shown texts are
    // shaped (decision 0021). No buffer line is shaped and no window is laid out again.
    editor.select_window(top_right).unwrap();
    build(&mut view, &editor, 1200, 800);
    let stats = view.take_stats();
    assert!(stats.restyled <= 60, "{stats:?}");
    assert_eq!(stats.lines_shaped, 0);
    assert!(stats.layout.boxes_built <= 24, "{stats:?}");
    assert!(stats.layout.inline_shaped <= 16, "{stats:?}");
    assert_eq!(stats.layout.layouts, 1);
    editor.select_window(top_left).unwrap();
    build(&mut view, &editor, 1200, 800);
    view.take_stats();

    // Changing a share: two flex factors change, so the two columns are styled again
    // with what inherits from them, at most every element of the window area (four
    // panes of five elements, two splits in a third, a divider). No text of the chrome
    // is shaped again and no buffer line: the wider window shows the lines it showed.
    editor.resize_window(top_left, Axis::Columns, 0.1).unwrap();
    build(&mut view, &editor, 1200, 800);
    let stats = view.take_stats();
    assert!(stats.restyled <= 24, "{stats:?}");
    assert_eq!(stats.layout.inline_shaped, 0, "{stats:?}");
    assert_eq!(stats.lines_shaped, 0, "{stats:?}");
    assert_eq!(stats.layout.layouts, 1);
    // And the frame after it does nothing.
    for (window, lines, columns) in view.take_window_sizes() {
        editor.set_window_size(window, lines, columns).unwrap();
    }
    build(&mut view, &editor, 1200, 800);
    assert_eq!(view.take_stats(), FrameStats::default());

    // A window made taller shows more lines: those are shaped, and no more than fit.
    let before = frame_of(&view, top_left).lines;
    editor.resize_window(top_left, Axis::Rows, 0.2).unwrap();
    build(&mut view, &editor, 1200, 800);
    let stats = view.take_stats();
    let after = frame_of(&view, top_left).lines;
    assert!(after > before);
    assert!(
        stats.lines_shaped <= (after - before) as u64,
        "{stats:?} for {} more lines",
        after - before
    );
    assert_eq!(stats.layout.inline_shaped, 0);

    // Typing in a small window beside the large buffer costs the same as anywhere.
    editor.select_window(bottom_left).unwrap();
    build(&mut view, &editor, 1200, 800);
    view.take_stats();
    editor.handle_key(KeyChord::char('!'));
    build(&mut view, &editor, 1200, 800);
    view.take_stats();
    editor.handle_key(KeyChord::char('?'));
    build(&mut view, &editor, 1200, 800);
    let stats = view.take_stats();
    assert_eq!((stats.restyled, stats.lines_shaped), (0, 1));
    assert_eq!(stats.layout.boxes_built, 1);
}

#[test]
fn a_page_beside_a_buffer_is_laid_out_for_its_window_and_each_window_has_its_own() {
    let mut editor = page::editor_with_page(40);
    let page_buffer = editor.current_buffer();
    let mut view = View::new(1.0);
    let (_, line_h) = cell(&view);
    // The page on the left, a text buffer on the right.
    let left = editor.selected_window();
    let right = editor.split_window(left, Direction::Right, None).unwrap();
    let notes = editor.create_buffer("notes");
    editor.set_window_buffer(right, notes).unwrap();
    sized(&mut view, &mut editor, 1000, 400);
    while view.page_incomplete() {
        build(&mut view, &editor, 1000, 400);
    }
    let (a, b) = (frame_of(&view, left), frame_of(&view, right));
    assert!(a.page && !b.page);
    // The host of a web view is told where the page is: the window's box without its
    // padding and its mode line.
    let surfaces = view.page_surfaces();
    assert_eq!(surfaces.len(), 1);
    assert_eq!(
        (surfaces[0].window, surfaces[0].buffer, surfaces[0].visible),
        (left, page_buffer, true)
    );
    assert_eq!(Some(surfaces[0].rect), a.text);
    // The page is laid out for the window's width: a paragraph ends inside the window.
    let first = editor
        .tree()
        .descendants(editor.buffer_document(page_buffer).unwrap())
        .into_iter()
        .find(|node| {
            editor
                .tree()
                .element(*node)
                .is_some_and(|e| e.attr("id") == Some("p0"))
        })
        .unwrap();
    let paragraph = view.element_rects(first)[0];
    let text = a.text.unwrap();
    assert!(paragraph.0 >= text.x as f32, "{paragraph:?}");
    assert!(
        paragraph.0 + paragraph.2 <= (text.x + text.width) as f32 + 0.5,
        "{paragraph:?} in {text:?}"
    );
    // A click on the page lands on the page's content, one on the buffer in its text.
    assert!(matches!(
        view.hit(&editor, text.x as f32 + 30.0, text.y as f32 + 30.0),
        Some(Hit::Content { .. })
    ));
    let other = b.text.unwrap();
    assert_eq!(
        view.hit(&editor, other.x as f32 + 3.0, other.y as f32 + 3.0),
        Some(Hit::Text {
            node: notes,
            offset: 0
        })
    );

    // The same page in the right window too: a second layout, with its own scroll.
    editor.set_window_buffer(right, page_buffer).unwrap();
    sized(&mut view, &mut editor, 1000, 400);
    while view.page_incomplete() {
        build(&mut view, &editor, 1000, 400);
    }
    let surfaces = view.page_surfaces();
    assert_eq!(
        surfaces.iter().map(|s| s.window).collect::<Vec<_>>(),
        [left, right]
    );
    // Where each page starts is told once.
    let starts = view.take_page_starts();
    assert_eq!(
        starts.iter().map(|s| s.0).collect::<Vec<_>>().len(),
        2,
        "{starts:?}"
    );
    assert!(view.take_page_starts().is_empty());
    view.scroll_window(right, 6);
    build(&mut view, &editor, 1000, 400);
    let starts = view.take_page_starts();
    assert_eq!(starts.len(), 1, "one window scrolled: {starts:?}");
    assert_eq!(starts[0].0, right);
    // The left window's page has not moved: its first paragraph is where it was.
    assert_eq!(view.element_rects(first)[0], paragraph);
    // The right window's has, by six lines: its cursor, left behind above, is not shown,
    // and point is asked to follow.
    let (window, _, _) = view.take_page_drag().expect("point was left behind");
    assert_eq!(window, right);
    let moved = frame_of(&view, right);
    assert!(moved.cursor.is_none_or(|c| c.y < moved.text.unwrap().y));
    let _ = line_h;

    // In another workspace the page's windows are not drawn but keep their place.
    edom_example_config::bind(&mut editor);
    keys(&mut editor, "s-L");
    build(&mut view, &editor, 1000, 400);
    let surfaces = view.page_surfaces();
    assert_eq!(surfaces.len(), 2);
    assert!(surfaces.iter().all(|surface| !surface.visible));
    assert!(!view.page_incomplete());
    // Back again the right window is where it was scrolled to.
    keys(&mut editor, "s-h");
    build(&mut view, &editor, 1000, 400);
    assert!(view.page_surfaces().iter().all(|surface| surface.visible));
    assert!(view.take_page_starts().is_empty(), "nothing scrolled");

    // A deleted window's page view goes with it.
    editor.delete_window(right).unwrap();
    build(&mut view, &editor, 1000, 400);
    assert_eq!(view.page_surfaces().len(), 1);
}
