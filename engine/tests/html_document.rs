//! An HTML page as content: `view-html` loads `tests/pages/sample.html` into the editor's
//! tree and the renderer shows it through the same style, layout and paint pipeline as the
//! window's own interface. Rendered offscreen; skipped without a GPU.

use petra::edom_core::{Role, READ_ONLY};
use petra::{install_commands, view_html, Editor, Frame, Hit, KeyChord, Renderer, VIEW_HTML};

fn page_path() -> String {
    format!(
        "{}/tests/pages/sample.html",
        edom_test_support::manifest_dir!().display()
    )
}

fn channels(pixel: u32) -> [i32; 3] {
    [16, 8, 0].map(|shift| ((pixel >> shift) & 0xFF) as i32)
}

fn close(a: u32, b: u32) -> bool {
    channels(a)
        .iter()
        .zip(channels(b))
        .all(|(x, y)| (x - y).abs() <= 2)
}

fn pixel(frame: &Frame, x: f32, y: f32) -> u32 {
    frame.pixels[(y as u32 * frame.width + x as u32) as usize]
}

#[test]
fn the_page_becomes_nodes_of_the_tree_under_a_read_only_buffer() {
    let mut editor = Editor::new();
    install_commands(&mut editor);
    assert!(editor.command(VIEW_HTML).is_some());
    let buffers_before = editor.buffers().len();
    let logged = editor.log().len();
    let buffer = view_html(&mut editor, &page_path()).unwrap();
    assert_eq!(editor.current_buffer(), buffer);
    // The buffer is named after the page's title and shows a page, not a file.
    assert_eq!(editor.buffer_name(buffer), Some("edom test page"));
    assert!(editor
        .page(buffer)
        .unwrap()
        .url()
        .ends_with("/pages/sample.html"));
    assert_eq!(editor.buffer_file(buffer), None);
    // The buffer holds the page's text projection; the page hangs next to it under the
    // document element.
    assert!(editor.text().starts_with("A static page\n"));
    assert!(!editor.text().contains('<'));
    let document = editor.buffer_document(buffer).unwrap();
    let tree = editor.tree();
    let children = tree.node(document).unwrap().children();
    assert_eq!(children.len(), 2);
    assert_eq!(children[0], buffer);
    let html = children[1];
    assert_eq!(tree.element(html).unwrap().local_name(), "html");

    let link = tree.element_by_id(html, "link").expect("the link");
    assert_eq!(tree.node(link).unwrap().role(), Some(Role::Link));
    assert_eq!(
        tree.element(link).unwrap().attr("href"),
        Some("https://example.org/")
    );
    let title = tree.element_by_id(html, "title").unwrap();
    assert_eq!(tree.node(title).unwrap().role(), Some(Role::Heading));
    assert_eq!(tree.text_content(title), "A static page");
    assert!(tree
        .text_content(tree.element_by_id(html, "para").unwrap())
        .contains("link to somewhere"));
    // The page's text is inline text, not more buffers, and loading logged nothing.
    assert_eq!(editor.buffers().len(), buffers_before + 1);
    assert_eq!(editor.log().len(), logged);

    // Read-only: typing changes nothing.
    let source = editor.text();
    editor.handle_key(KeyChord::char('x'));
    assert_eq!(editor.text(), source);
    assert!(editor.buffer(buffer).unwrap().is_read_only());
    let error = editor
        .apply_ops(
            buffer,
            &[petra::edom_protocol::Op::Insert {
                pos: 0,
                text: "x".into(),
            }],
            petra::edom_protocol::TxnSource::Native,
            None,
        )
        .unwrap_err();
    assert_eq!(error.kind, READ_ONLY);

    // Viewing it again parses again and replaces the page; killing the buffer takes the
    // page with it.
    let nodes = editor.tree().len();
    assert_eq!(view_html(&mut editor, &page_path()).unwrap(), buffer);
    assert_eq!(editor.tree().len(), nodes);
    assert!(editor.tree().node(link).is_none(), "new nodes, new ids");
    editor.remove_buffer(buffer).unwrap();
    assert!(editor.tree().node(document).is_none());
}

#[test]
fn the_page_is_rendered_scrolls_and_can_be_hit() {
    let Ok(mut renderer) = Renderer::try_new() else {
        edom_test_support::skip(
            "gpu",
            "the_page_is_rendered_scrolls_and_can_be_hit: no usable GPU adapter",
        );
        return;
    };
    let mut editor = Editor::new();
    let buffer = view_html(&mut editor, &page_path()).unwrap();
    let html = editor
        .tree()
        .node(editor.buffer_document(buffer).unwrap())
        .unwrap()
        .children()[1];
    let by_id = |editor: &Editor, id: &str| editor.tree().element_by_id(html, id).unwrap();

    // The view's box is the frame less the margin of 4 pixels on the left, right and top:
    // an 800 pixel wide viewport for the page.
    let mut frame = Frame::new(808, 500);
    renderer.render(&editor, &mut frame);
    // Point is at the start of the page, and the cursor is drawn on its first character.
    let cursor = renderer.cursor_rect().expect("a page has a cursor");
    assert_eq!((cursor.x, cursor.y), (24, 24), "{cursor:?}");
    let rect = |renderer: &Renderer, editor: &Editor, id: &str| {
        let rects = renderer.element_rects(by_id(editor, id));
        assert_eq!(rects.len(), 1, "{id}: {rects:?}");
        rects[0]
    };
    let near = |a: f32, b: f32| (a - b).abs() < 0.2;
    // The geometry of the style spike's document, which this page shares the top of.
    let title = rect(&renderer, &editor, "title");
    assert!(
        near(title.0, 24.0) && near(title.1, 24.0) && near(title.2, 760.0) && near(title.3, 28.0),
        "{title:?}"
    );
    let card2 = rect(&renderer, &editor, "card2");
    assert!(
        near(card2.0, 229.0) && near(card2.1, 121.5) && near(card2.2, 350.0) && near(card2.3, 67.0),
        "{card2:?}"
    );
    assert!(renderer.element_rects(by_id(&editor, "hidden")).is_empty());

    // Pixels: the page's background, a card's background and border, text in the heading.
    assert!(close(pixel(&frame, 10.0, 10.0), 0x00F6_F6F2));
    assert!(close(
        pixel(&frame, card2.0 + 6.0, card2.1 + 6.0),
        0x00FD_F3E6
    ));
    assert!(close(
        pixel(&frame, card2.0 + 100.0, card2.1 + 1.0),
        0x00C8_9A6A
    ));
    let ink = (0..(title.2 as u32 / 2) * 28)
        .filter(|i| {
            let (x, y) = (title.0 as u32 + i / 28, title.1 as u32 + i % 28);
            !close(frame.pixels[(y * frame.width + x) as usize], 0x00F6_F6F2)
        })
        .count();
    assert!(ink > 200, "{ink} inked pixels in the heading");
    // The mode line and the echo area are still there, below the page.
    let mode = renderer.mode_line().expect("mode line").rect;
    assert!(close(
        pixel(&frame, 400.0, mode.y as f32 + 2.0),
        0x00D4_D4D4
    ));

    // A point on the link: the link element, the text leaf and an offset in it.
    let link = by_id(&editor, "link");
    let fragment = renderer.element_rects(link)[0];
    let at = (fragment.0 + fragment.2 / 2.0, fragment.1 + fragment.3 / 2.0);
    assert!(close(
        pixel(&frame, fragment.0 + 1.0, fragment.1 + 1.0),
        0x00F6_F6F2
    ));
    let Some(Hit::Content { element, text }) = renderer.hit(&editor, at.0, at.1) else {
        panic!("not on the page");
    };
    assert_eq!(element, link);
    let (leaf, offset) = text.expect("over text");
    assert_eq!(editor.tree().text_content(leaf), "link to somewhere");
    assert!((6..=11).contains(&offset), "offset {offset}");
    let caret = renderer
        .text_rect(&editor, leaf, offset)
        .expect("on screen");
    assert!((caret.x as f32 - at.0).abs() < 12.0, "{caret:?}");
    // On the mode line it is the chrome that is hit.
    assert!(matches!(
        renderer.hit(&editor, 400.0, mode.y as f32 + 2.0),
        Some(Hit::Chrome { .. })
    ));

    // Scrolling: the scroll commands ask for lines; the page moves by them.
    let (_, line_h) = renderer.cell_size();
    let window = editor.selected_window();
    renderer.scroll_window(window, 3);
    renderer.render(&editor, &mut frame);
    let moved = rect(&renderer, &editor, "card2");
    assert!(near(card2.1 - moved.1, 3.0 * line_h as f32), "{moved:?}");
    // Past the end it stops with the last element at the bottom of the view.
    renderer.scroll_window(window, 100_000);
    renderer.render(&editor, &mut frame);
    let end = rect(&renderer, &editor, "end");
    let bottom = end.1 + end.3;
    assert!(bottom <= mode.y as f32 + 0.5, "{end:?} above {mode:?}");
    assert!(bottom > mode.y as f32 - 60.0, "{end:?}");
    assert!(close(pixel(&frame, end.0 + 3.0, end.1 + 3.0), 0x00CC_3333));
    assert!(rect(&renderer, &editor, "title").1 < -500.0, "scrolled out");
    // And back to the top.
    renderer.scroll_window(window, -100_000);
    renderer.render(&editor, &mut frame);
    assert!(near(rect(&renderer, &editor, "card2").1, card2.1));

    // Nothing changed: the next frame restyles nothing and lays out nothing.
    renderer.take_stats();
    renderer.render(&editor, &mut frame);
    let stats = renderer.take_stats();
    assert_eq!((stats.restyled, stats.layout.boxes_built), (0, 0));

    // Back in an ordinary buffer there is a cursor again.
    let scratch = editor.find_buffer("*scratch*").unwrap();
    editor.switch_to_buffer(scratch).unwrap();
    renderer.render(&editor, &mut frame);
    assert!(renderer.cursor_rect().is_some());
}

#[test]
fn the_scroll_commands_reach_the_page_through_the_engine() {
    use petra::{Engine, Session};
    let Ok(renderer) = Renderer::try_new() else {
        edom_test_support::skip(
            "gpu",
            "the_scroll_commands_reach_the_page_through_the_engine: no GPU",
        );
        return;
    };
    let mut engine = Engine::with_renderer(Session::headless(edom_dist::editor()), renderer);
    engine.resize(808, 500, 1.0);
    let buffer = view_html(engine.editor_mut(), &page_path()).unwrap();
    let document = engine.editor().buffer_document(buffer).unwrap();
    let html = engine.editor().tree().node(document).unwrap().children()[1];
    let card = engine.editor().tree().element_by_id(html, "card2").unwrap();
    let mut frame = Frame::new(808, 500);
    engine.render_to_frame(&mut frame).unwrap();
    let before = engine.renderer().element_rects(card)[0];
    // The scroll commands are evil's: C-d moves half a page.
    engine.editor_mut().set_evil(true);
    engine.key("C-d".parse().unwrap());
    engine.render_to_frame(&mut frame).unwrap();
    let after = engine.renderer().element_rects(card)[0];
    assert!(after.1 < before.1 - 50.0, "{before:?} {after:?}");
}
