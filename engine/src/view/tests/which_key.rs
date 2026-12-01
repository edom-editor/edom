//! CPU-side tests of the which-key panel: where it is, what it says, its pages, and what
//! showing and hiding it costs.

use edom_core::{Op, TxnSource};

use super::*;

/// The texts of the elements named `name` under the panel, in document order.
fn texts(view: &View, name: &str) -> Vec<String> {
    let tree = view.chrome();
    let panel = tree
        .descendants(Tree::ROOT)
        .into_iter()
        .find(|node| {
            tree.element(*node)
                .is_some_and(|e| e.local_name() == "whichkey")
        })
        .expect("the panel's element");
    tree.descendants(panel)
        .into_iter()
        .filter(|node| tree.element(*node).is_some_and(|e| e.local_name() == name))
        .map(|node| tree.text_content(node))
        .collect()
}

/// Show what the editor says can come next, as the engine does when the pause is over.
fn show(view: &mut View, editor: &Editor) {
    let which = editor.which_key();
    assert!(which.is_some(), "a key sequence is in progress");
    view.set_which_key(which);
}

// spec: engine/rendering#R14
#[test]
fn the_panel_lists_the_next_keys_in_columns_above_the_minibuffer() {
    let mut view = View::new(1.0);
    let (cell_w, line_h) = cell(&view);
    let mut editor = evil_editor_with("some text");
    build(&mut view, &editor, 1000, 600);
    assert_eq!(view.which_key_rect(), None);
    let rows_before = view.visible_rows();
    let mode_before = view.mode_line().unwrap().rect;

    keys(&mut editor, "SPC");
    show(&mut view, &editor);
    build(&mut view, &editor, 1000, 600);
    let panel = view.which_key_rect().expect("the panel is up");
    let echo = view.echo_rect().unwrap();
    let mode = view.mode_line().unwrap().rect;
    // Full width, between the windows and the echo line.
    assert_eq!((panel.x, panel.width), (0, 1000));
    assert_eq!(panel.y + panel.height, echo.y);
    assert_eq!(mode.y + mode.height, panel.y);
    assert!(mode.y < mode_before.y);
    // A heading and rows of entries: whole lines.
    let rows = panel.height / line_h;
    assert_eq!(panel.height, rows * line_h);
    assert!((2..=11).contains(&rows), "{rows} rows");
    assert_eq!(view.visible_rows(), rows_before - rows as usize);

    // The heading says what was typed; every entry of the editor's answer is listed, key
    // and description, prefixes marked with a plus and their group's name.
    let which = editor.which_key().unwrap();
    assert_eq!(texts(&view, "heading"), ["SPC"]);
    let cells = texts(&view, "cell");
    assert_eq!(cells.len(), 2 * which.entries.len(), "everything fits");
    assert_eq!(view.which_key_pages(), (0, 1));
    for entry in &which.entries {
        assert!(cells.contains(&entry.key_text), "{}", entry.key_text);
    }
    assert!(cells.contains(&"+Evil window".to_owned()), "{cells:?}");
    assert!(cells.contains(&"+Buffer".to_owned()), "{cells:?}");
    assert!(cells.contains(&"+prefix".to_owned()), "{cells:?}");
    // In columns: more than one, each of at most as many entries as there are rows, and
    // none wider than the panel.
    let tree = view.chrome();
    let groups: Vec<NodeId> = tree
        .descendants(Tree::ROOT)
        .into_iter()
        .filter(|node| {
            tree.element(*node)
                .is_some_and(|e| e.local_name() == "group")
        })
        .collect();
    assert!(groups.len() > 1, "{} columns", groups.len());
    let mut right_edge = None;
    for group in &groups {
        let rect = view.chrome_rect(*group).expect("drawn");
        assert!(rect.y > panel.y && rect.y + rect.height <= echo.y);
        assert!(rect.height <= (rows - 1) * line_h);
        if let Some(edge) = right_edge {
            assert!(rect.x >= edge + 2 * cell_w, "columns are apart");
        }
        right_edge = Some(rect.x + rect.width);
    }
    let right_edge = right_edge.unwrap();
    assert!(right_edge <= 1000);

    // The next prefix key: the heading has the keys and the group's name.
    keys(&mut editor, "w");
    show(&mut view, &editor);
    build(&mut view, &editor, 1000, 600);
    // The window map is long: at this size it has a second page, which the heading says.
    let (_, pages) = view.which_key_pages();
    let heading = match pages {
        1 => "SPC wEvil window".to_owned(),
        pages => format!("SPC wEvil window1/{pages}  C-h n, C-h p"),
    };
    assert_eq!(texts(&view, "heading"), [heading]);
    // Its commands are described by the first line of their docstrings, cut short when
    // long.
    let which = editor.which_key().unwrap();
    let first = &which.entries[0];
    assert!(!first.is_prefix());
    let cells = texts(&view, "cell");
    assert_eq!(cells[0], first.key_text);
    let shown: String = first.description().chars().take(26).collect();
    assert!(
        cells.iter().any(|cell| cell.starts_with(&shown)),
        "{cells:?}"
    );
    assert!(cells.iter().all(|cell| cell.chars().count() <= 27));

    // Taken away: the windows have their rows back.
    keys(&mut editor, "ESC");
    view.set_which_key(None);
    build(&mut view, &editor, 1000, 600);
    assert_eq!(view.which_key_rect(), None);
    assert_eq!(view.visible_rows(), rows_before);
    assert_eq!(view.mode_line().unwrap().rect, mode_before);
}

// spec: engine/rendering#R16
#[test]
fn entries_that_do_not_fit_are_on_pages() {
    let mut view = View::new(1.0);
    let (_, line_h) = cell(&view);
    let mut editor = evil_editor_with("text");
    keys(&mut editor, "SPC");
    let total = editor.which_key().unwrap().entries.len();
    show(&mut view, &editor);
    // A narrow, low window: a few rows of one or two columns.
    build(&mut view, &editor, 360, 260);
    let (page, pages) = view.which_key_pages();
    assert_eq!(page, 0);
    assert!(pages > 1, "{pages} pages");
    let heading = texts(&view, "heading");
    assert_eq!(heading, [format!("SPC1/{pages}  C-h n, C-h p")]);
    let first = texts(&view, "cell");
    assert!(first.len() < 2 * total);
    let panel = view.which_key_rect().unwrap();
    assert!(panel.height <= 5 * line_h, "{panel:?}");

    // Every entry is on exactly one page, in order.
    let mut seen = first.clone();
    for expected in 1..pages {
        assert!(view.turn_which_key_page(1));
        build(&mut view, &editor, 360, 260);
        assert_eq!(view.which_key_pages(), (expected, pages));
        let cells = texts(&view, "cell");
        assert_ne!(cells, first);
        seen.extend(cells);
    }
    assert_eq!(seen.len(), 2 * total);
    // Round to the first, and back to the last.
    assert!(view.turn_which_key_page(1));
    build(&mut view, &editor, 360, 260);
    assert_eq!(view.which_key_pages(), (0, pages));
    assert_eq!(texts(&view, "cell"), first);
    assert!(view.turn_which_key_page(-1));
    build(&mut view, &editor, 360, 260);
    assert_eq!(view.which_key_pages(), (pages - 1, pages));

    // A wider window has room for all of it: one page, and no page to turn to.
    build(&mut view, &editor, 1600, 900);
    assert_eq!(view.which_key_pages(), (0, 1));
    assert_eq!(texts(&view, "cell").len(), 2 * total);
    assert!(!view.turn_which_key_page(1));

    // A window too small for a panel shows none, and nothing breaks.
    build(&mut view, &editor, 300, 60);
    assert_eq!(view.which_key_rect(), None);
    assert!(view.cursor_rect().is_some());
}

/// The panel costs nothing while it is hidden, and showing it leaves the windows' text
/// alone: no element of a window is styled again and no buffer line is shaped.
// spec: engine/rendering#R16
#[test]
fn showing_the_panel_does_not_disturb_the_windows() {
    let mut view = View::new(1.0);
    let mut editor = edom_example_config::editor();
    editor.set_evil(true);
    let text: String = (0..100_000).map(|i| format!("line number {i}\n")).collect();
    let buffer = editor.current_buffer();
    editor
        .apply_ops(
            buffer,
            &[Op::Insert { pos: 0, text }],
            TxnSource::Native,
            None,
        )
        .unwrap();
    keys(&mut editor, "C-w v");
    sized(&mut view, &mut editor, 1000, 600);
    sized(&mut view, &mut editor, 1000, 600);
    view.take_stats();

    // Hidden: a frame with nothing new does nothing at all, and the editor is not asked
    // for the keys.
    build(&mut view, &editor, 1000, 600);
    assert_eq!(view.take_stats(), FrameStats::default());
    assert_eq!(editor.which_key_computations(), 0);

    // A prefix key: the echo line shows it. The panel is not up yet.
    keys(&mut editor, "SPC");
    build(&mut view, &editor, 1000, 600);
    let stats = view.take_stats();
    assert_eq!((stats.restyled, stats.lines_shaped), (0, 0));
    assert_eq!(stats.layout.boxes_built, 1, "the keys in the echo line");

    // Shown: the panel's elements are styled, once each, and their texts shaped. The
    // windows get less room, so there is a layout pass, but none of their elements is
    // styled, none of their boxes is built and no buffer line is shaped: the lines they
    // still show are the ones they showed.
    show(&mut view, &editor);
    build(&mut view, &editor, 1000, 600);
    let stats = view.take_stats();
    let tree = view.chrome();
    let panel = tree
        .descendants(Tree::ROOT)
        .into_iter()
        .find(|node| {
            tree.element(*node)
                .is_some_and(|e| e.local_name() == "whichkey")
        })
        .unwrap();
    let elements = 1 + tree
        .descendants(panel)
        .into_iter()
        .filter(|node| tree.element(*node).is_some())
        .count() as u64;
    assert!(
        stats.restyled <= elements && stats.restyled > elements / 2,
        "the panel and what is in it, {elements} elements: {stats:?}"
    );
    assert_eq!(stats.lines_shaped, 0, "{stats:?}");
    assert!(stats.layout.boxes_built <= elements, "{stats:?}");
    assert_eq!(stats.layout.layouts, 1);
    // The frame after it is free again.
    for (window, lines, columns) in view.take_window_sizes() {
        editor.set_window_size(window, lines, columns).unwrap();
    }
    build(&mut view, &editor, 1000, 600);
    assert_eq!(view.take_stats(), FrameStats::default());

    // Hidden again: one element changes class. What was in it is left as it is.
    keys(&mut editor, "ESC");
    view.set_which_key(None);
    build(&mut view, &editor, 1000, 600);
    let stats = view.take_stats();
    assert!(stats.restyled <= elements, "{stats:?}");
    assert_eq!(stats.lines_shaped, 0, "{stats:?}");
    assert_eq!(
        stats.layout.inline_shaped, 1,
        "the echo line is empty again"
    );
    build(&mut view, &editor, 1000, 600);
    view.take_window_sizes();
    assert_eq!(view.take_stats(), FrameStats::default());
}
