//! Geometry, hit testing and incremental update of the box tree, on the document the style
//! spike rendered under Blitz, under Stylo on its own arena and under a hand-written CSS
//! subset (`experiments/style-spike/src/lib.rs`, `DEMO_HTML`). The numbers asserted here are
//! the ones all three produced there (`experiments/style-spike/results/mini_stylo.txt`).

use edom_core::{NodeId, Tree};
use edom_style::{taffy, Origin, StyleEngine};
use vello::kurbo::Rect;
use vello::peniko::Color;
use vello::Scene;

use super::{BoxTree, LayoutStats};
use crate::document::HTML_CSS;
use crate::text::Text;

const DEMO_CSS: &str = "
  body { margin: 0; font-family: Helvetica, Arial, sans-serif; font-size: 15px; color: #222; background: #f6f6f2; }
  .page { padding: 20px; }
  h1 { font-size: 28px; margin: 0 0 12px 0; color: #223; }
  p { margin: 0 0 14px 0; line-height: 1.45; }
  a { color: #0a58ca; }
  .row { display: flex; gap: 14px; margin-bottom: 16px; }
  .card { flex: 1; padding: 12px 14px; border: 2px solid #8a94c8; background: #eceffd; border-radius: 8px; }
  .card.warm { border-color: #c89a6a; background: #fdf3e6; flex: 2; }
  .card .title { font-weight: bold; margin-bottom: 6px; }
  .outer { border: 1px solid #999; padding: 10px; background: #fff; }
  .inner { border: 1px dashed #c33; padding: 8px; margin-top: 8px; background: #fff5f5; }
  code { font-family: Menlo, monospace; background: #e8e8e8; padding: 1px 4px; }
";

struct Demo {
    tree: Tree,
    body: NodeId,
    title: NodeId,
    title_text: NodeId,
    para: NodeId,
    link: NodeId,
    link_text: NodeId,
    cards: [NodeId; 3],
    row: NodeId,
    outer: NodeId,
    inner: NodeId,
    styles: StyleEngine,
    boxes: BoxTree,
    text: Text,
}

fn element(tree: &mut Tree, parent: NodeId, name: &str, attrs: &[(&str, &str)]) -> NodeId {
    tree.append_element(parent, name, attrs).unwrap()
}

/// The spike's demo document, built by hand, laid out in an 800 x 420 viewport.
fn demo() -> Demo {
    let mut tree = Tree::detached();
    let t = &mut tree;
    let body = element(t, Tree::ROOT, "body", &[]);
    let page = element(t, body, "div", &[("class", "page")]);
    let title = element(t, page, "h1", &[("id", "title")]);
    let title_text = t.append_text(title, "Styled tree spike").unwrap();
    let para = element(t, page, "p", &[("id", "para")]);
    t.append_text(para, "A paragraph with a ").unwrap();
    let link = element(
        t,
        para,
        "a",
        &[("id", "link"), ("href", "https://example.org/")],
    );
    let link_text = t.append_text(link, "link to somewhere").unwrap();
    t.append_text(para, ",\n  an inline ").unwrap();
    let bold = element(t, para, "b", &[("id", "bold")]);
    t.append_text(bold, "bold span").unwrap();
    t.append_text(
        para,
        ", and enough text that it has to wrap onto a second line in\n  an 800 pixel wide \
         viewport, so inline layout does real work.",
    )
    .unwrap();
    let row = element(t, page, "div", &[("class", "row")]);
    let card = |t: &mut Tree, id: &str, class: &str, title: &str, rest: &[&str]| {
        let card = element(t, row, "div", &[("class", class), ("id", id)]);
        let heading = element(t, card, "div", &[("class", "title")]);
        t.append_text(heading, title).unwrap();
        for (index, piece) in rest.iter().enumerate() {
            if index == 1 {
                let code = element(t, card, "code", &[]);
                t.append_text(code, piece).unwrap();
            } else {
                t.append_text(card, piece).unwrap();
            }
        }
        card
    };
    let cards = [
        card(
            t,
            "card1",
            "card",
            "Flex item one",
            &["flex: 1, padding, border, background."],
        ),
        card(
            t,
            "card2",
            "card warm",
            "Flex item two",
            &["flex: 2 with a ", "code", " span."],
        ),
        card(t, "card3", "card", "Flex item three", &["Same row."]),
    ];
    let outer = element(t, page, "div", &[("class", "outer"), ("id", "outer")]);
    t.append_text(outer, "Outer div\n    ").unwrap();
    let inner = element(t, outer, "div", &[("class", "inner"), ("id", "inner")]);
    t.append_text(inner, "Nested div with its own border and padding.")
        .unwrap();

    let mut styles = StyleEngine::new(800.0, 420.0);
    styles.add_stylesheet(HTML_CSS, Origin::UserAgent);
    styles.add_stylesheet(DEMO_CSS, Origin::Author);
    let mut demo = Demo {
        tree,
        body,
        title,
        title_text,
        para,
        link,
        link_text,
        cards,
        row,
        outer,
        inner,
        styles,
        boxes: BoxTree::new(None, false),
        text: Text::new(14.0, 1.0, Color::BLACK),
    };
    demo.update();
    demo
}

impl Demo {
    /// Style, build boxes and lay out. Returns (elements restyled, layout counters).
    fn update(&mut self) -> (usize, LayoutStats) {
        let restyle = self.styles.update(&self.tree, self.body);
        self.boxes.update(
            &self.tree,
            &self.styles,
            self.body,
            restyle.full,
            &mut self.text,
        );
        self.boxes
            .layout(800.0, Some(420.0), &mut |_, _, _| taffy::Size::ZERO);
        (restyle.restyled, self.boxes.take_stats())
    }

    fn rect(&self, node: NodeId) -> (f64, f64, f64, f64) {
        let r = self.boxes.rect_of(node).expect("the element has a box");
        (r.x0, r.y0, r.width(), r.height())
    }
}

fn close(actual: (f64, f64, f64, f64), expected: (f64, f64, f64, f64)) -> bool {
    let d = |a: f64, b: f64| (a - b).abs() <= 0.11;
    d(actual.0, expected.0)
        && d(actual.1, expected.1)
        && d(actual.2, expected.2)
        && d(actual.3, expected.3)
}

#[test]
fn the_demo_document_has_the_geometry_the_spike_measured() {
    let d = demo();
    let expected = [
        (d.title, (20.0, 20.0, 760.0, 28.0)),
        (d.para, (20.0, 60.0, 760.0, 43.5)),
        (d.cards[0], (20.0, 117.5, 191.0, 79.0)),
        (d.cards[1], (225.0, 117.5, 350.0, 79.0)),
        (d.cards[2], (589.0, 117.5, 191.0, 79.0)),
        (d.outer, (20.0, 212.5, 760.0, 78.0)),
        (d.inner, (31.0, 246.5, 738.0, 33.0)),
    ];
    for (node, want) in expected {
        let got = d.rect(node);
        assert!(close(got, want), "node {node}: {got:?}, expected {want:?}");
    }
    // The body is as wide as the viewport and as high as its content.
    let body = d.rect(d.body);
    assert!(close(body, (0.0, 0.0, 800.0, 310.5)), "{body:?}");
    assert!(close(d.rect(d.row), (20.0, 117.5, 760.0, 79.0)));
    // The content box is inside border and padding.
    let content = d.boxes.content_rect_of(d.cards[1]).unwrap();
    assert!((content.x0 - (225.0 + 2.0 + 14.0)).abs() < 0.11);
    assert!((content.width() - (350.0 - 2.0 * 16.0)).abs() < 0.11);
    // An inline element is where its text is: one fragment on the paragraph's first line.
    let fragments = d.boxes.inline_rects(d.link);
    assert_eq!(fragments.len(), 1);
    let link = fragments[0];
    // The spike had x 149.3, y 60.0, w 120.9, h 22.0 (15px * 1.45 = 21.75 for the line).
    assert!((link.x0 - 149.3).abs() < 1.0, "{link:?}");
    assert!((link.width() - 120.9).abs() < 1.0, "{link:?}");
    assert!((link.y0 - 60.0).abs() < 0.6 && (link.height() - 21.75).abs() < 0.6);
}

#[test]
fn a_point_maps_to_an_element_and_a_text_offset_and_back() {
    let d = demo();
    let link = d.boxes.inline_rects(d.link)[0];
    let centre = link.center();
    let hit = d
        .boxes
        .hit(centre.x as f32, centre.y as f32)
        .expect("inside the document");
    assert_eq!(hit.element, d.link);
    assert!(!hit.leaf);
    let (node, offset) = hit.text.expect("over text");
    assert_eq!(node, d.link_text);
    // "link to somewhere" has 17 characters; the centre is about half way.
    assert!((7..=10).contains(&offset), "offset {offset}");

    // And back: the caret for that offset is inside the link, near the point.
    let caret = d.boxes.caret_rect(node, offset).expect("laid out");
    assert!(caret.x0 >= link.x0 - 0.5 && caret.x1 <= link.x1 + 1.5);
    assert!((caret.x0 - centre.x).abs() < 10.0, "{caret:?}");
    assert!((caret.y0 - link.y0).abs() < 0.6);
    // Offsets grow from left to right, from the start of the link to its end.
    let start = d.boxes.caret_rect(node, 0).unwrap();
    let end = d.boxes.caret_rect(node, 17).unwrap();
    assert!((start.x0 - link.x0).abs() < 0.6, "{start:?} {link:?}");
    assert!((end.x0 - link.x1).abs() < 1.5, "{end:?} {link:?}");

    // The heading: a block with text directly in it.
    let hit = d.boxes.hit(30.0, 30.0).unwrap();
    assert_eq!(hit.element, d.title);
    assert_eq!(hit.text.map(|(node, _)| node), Some(d.title_text));
    // Padding of a card: the card, no text.
    let hit = d.boxes.hit(230.0, 121.0).unwrap();
    assert_eq!((hit.element, hit.text), (d.cards[1], None));
    assert!((hit.local.0 - 5.0).abs() < 0.11 && (hit.local.1 - 3.5).abs() < 0.11);
    // The gap between two cards belongs to the row.
    let hit = d.boxes.hit(218.0, 150.0).unwrap();
    assert_eq!(hit.element, d.row);
    // Outside the document.
    assert_eq!(d.boxes.hit(900.0, 10.0), None);
    assert_eq!(d.boxes.hit(10.0, 400.0), None, "below the body");
}

#[test]
fn a_change_rebuilds_and_lays_out_only_what_it_touches() {
    let mut d = demo();
    // Nothing changed: no restyle, no box, no layout pass.
    assert_eq!(d.update(), (0, LayoutStats::default()));

    // The spike's mutation: new heading text and a larger font through the style attribute.
    d.tree.set_text(
        d.title_text,
        "Styled tree spike (mutated through DocumentMutator)",
    );
    d.tree
        .set_attr(d.title, "style", Some("font-size: 40px"))
        .unwrap();
    let (restyled, stats) = d.update();
    assert_eq!(restyled, 1, "the heading");
    assert_eq!(stats.boxes_built, 1);
    assert_eq!(stats.inline_shaped, 1);
    assert_eq!(stats.layouts, 1);
    // The heading now wraps onto two lines of 40px, and everything below moved down.
    assert!(close(d.rect(d.title), (20.0, 20.0, 760.0, 80.0)));
    let card2 = d.rect(d.cards[1]);
    assert!(close(card2, (225.0, 169.5, 350.0, 79.0)), "{card2:?}");

    // A text change alone: one inline box, no restyle.
    d.tree.set_text(d.link_text, "a link");
    let (restyled, stats) = d.update();
    assert_eq!(restyled, 0);
    assert_eq!((stats.boxes_built, stats.inline_shaped), (1, 1));
    assert!(d.boxes.inline_rects(d.link)[0].width() < 60.0);

    // A new card: the row's content is built again, the three old cards keep their boxes.
    let card = element(&mut d.tree, d.row, "div", &[("class", "card")]);
    d.tree.append_text(card, "Four").unwrap();
    let (restyled, stats) = d.update();
    assert_eq!(restyled, 1);
    assert_eq!(stats.boxes_built, 2, "the row and the new card");
    assert_eq!(stats.inline_shaped, 1);
    let widths: Vec<f64> = d.cards.iter().map(|c| d.rect(*c).2).collect();
    assert!(widths[0] < 191.0 && widths[1] < 350.0, "{widths:?}");
    assert!(d.rect(card).0 > d.rect(d.cards[2]).0);

    // Hiding the row: its boxes go, and what was below moves up.
    let outer_before = d.rect(d.outer).1;
    let row_height = d.rect(d.row).3;
    d.tree
        .set_attr(d.row, "style", Some("display: none"))
        .unwrap();
    d.update();
    assert!(d.boxes.rect_of(d.row).is_none());
    assert!(d.boxes.rect_of(d.cards[0]).is_none());
    assert!((outer_before - d.rect(d.outer).1 - (row_height + 16.0)).abs() < 0.11);
    // And showing it again brings them back.
    d.tree.set_attr(d.row, "style", None).unwrap();
    d.update();
    assert!(d.boxes.rect_of(d.cards[0]).is_some());
    assert!((d.rect(d.outer).1 - outer_before).abs() < 0.11);

    // Removing an element.
    d.tree.remove(d.para).unwrap();
    let (restyled, _) = d.update();
    assert_eq!(restyled, 0);
    assert!(d.boxes.rect_of(d.para).is_none());
    assert!(d.boxes.caret_rect(d.link_text, 0).is_none());
}

/// A document of `count` paragraphs in two sections, styled and with an empty box tree
/// that has `budget`.
fn paragraphs(count: usize, budget: Option<usize>) -> (Tree, NodeId, StyleEngine, BoxTree) {
    let mut tree = Tree::detached();
    let body = element(&mut tree, Tree::ROOT, "body", &[]);
    for half in 0..2 {
        let section = element(&mut tree, body, "section", &[]);
        for i in 0..count / 2 {
            let p = element(&mut tree, section, "p", &[]);
            // 40 bytes of text each.
            tree.append_text(p, &format!("{:<40}", format!("paragraph {half} {i}")))
                .unwrap();
        }
        tree.append_text(body, " ").unwrap();
    }
    let mut styles = StyleEngine::new(400.0, 300.0);
    styles.add_stylesheet(HTML_CSS, Origin::UserAgent);
    styles.add_stylesheet(
        "body { margin: 0 } p { margin: 0; line-height: 20px; white-space: pre }",
        Origin::Author,
    );
    let mut boxes = BoxTree::new(None, false);
    boxes.set_budget(budget);
    (tree, body, styles, boxes)
}

/// The paragraphs that have boxes, as (section, index in it).
fn built(tree: &Tree, body: NodeId, boxes: &BoxTree) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for (s, section) in tree.node(body).unwrap().children().iter().enumerate() {
        let Some(section) = tree.node(*section).filter(|n| n.element().is_some()) else {
            continue;
        };
        for (i, p) in section.children().iter().enumerate() {
            if boxes.rect_of(*p).is_some() {
                out.push((s / 2, i));
            }
        }
    }
    out
}

#[test]
fn a_budget_spreads_building_over_updates_in_document_order() {
    let (tree, body, mut styles, mut boxes) = paragraphs(100, Some(400));
    let mut text = Text::new(14.0, 1.0, Color::BLACK);
    let mut update = |tree: &Tree, styles: &mut StyleEngine, boxes: &mut BoxTree| {
        let restyle = styles.update(tree, body);
        boxes.update(tree, styles, body, restyle.full, &mut text);
        boxes.layout(400.0, None, &mut |_, _, _| taffy::Size::ZERO);
        boxes.take_stats()
    };

    // Each update shapes ten paragraphs of 40 bytes, the first ten first.
    let stats = update(&tree, &mut styles, &mut boxes);
    assert_eq!((stats.inline_shaped, stats.bytes_shaped), (10, 400));
    assert!(boxes.incomplete());
    let first: Vec<(usize, usize)> = (0..10).map(|i| (0, i)).collect();
    assert_eq!(built(&tree, body, &boxes), first);
    assert_eq!(boxes.content_height(), 200.0, "what there is is laid out");
    let mut updates = 1;
    let mut last = 10;
    while boxes.incomplete() {
        let stats = update(&tree, &mut styles, &mut boxes);
        // Ten paragraphs, or at the very end the space after the last section, which is
        // shaped and makes no box.
        assert!(
            stats.bytes_shaped == 400 || stats.bytes_shaped == 0,
            "{stats:?}"
        );
        updates += 1;
        let now = built(&tree, body, &boxes);
        assert_eq!(now.len() as u64, last as u64 + stats.bytes_shaped / 40);
        // In order: the first section is finished before the second begins.
        let expected: Vec<(usize, usize)> = (0..now.len()).map(|i| (i / 50, i % 50)).collect();
        assert_eq!(now, expected);
        last = now.len();
    }
    assert_eq!((updates, last), (11, 100));
    assert_eq!(boxes.content_height(), 2000.0);
    // Done: an update with nothing new does nothing.
    assert_eq!(
        update(&tree, &mut styles, &mut boxes),
        LayoutStats::default()
    );

    // The same document built at once is laid out the same.
    let (tree2, body2, mut styles2, mut whole) = paragraphs(100, None);
    let restyle = styles2.update(&tree2, body2);
    whole.update(&tree2, &styles2, body2, restyle.full, &mut text);
    whole.layout(400.0, None, &mut |_, _, _| taffy::Size::ZERO);
    assert!(!whole.incomplete());
    assert_eq!(whole.take_stats().bytes_shaped, 4000);
    let rects = |tree: &Tree, body: NodeId, boxes: &BoxTree| -> Vec<Rect> {
        tree.descendants(body)
            .into_iter()
            .filter_map(|node| boxes.rect_of(node))
            .collect()
    };
    assert_eq!(rects(&tree, body, &boxes), rects(&tree2, body2, &whole));
    assert_eq!(rects(&tree, body, &boxes).len(), 103);

    // A change while the document is half built: the boxes there are kept, the new
    // paragraph is in its place, and building goes on to the end.
    let (mut tree, body, mut styles, mut boxes) = paragraphs(100, Some(400));
    let mut update = |tree: &Tree, styles: &mut StyleEngine, boxes: &mut BoxTree| {
        let restyle = styles.update(tree, body);
        boxes.update(tree, styles, body, restyle.full, &mut text);
        boxes.layout(400.0, None, &mut |_, _, _| taffy::Size::ZERO);
        boxes.take_stats()
    };
    for _ in 0..3 {
        update(&tree, &mut styles, &mut boxes);
    }
    assert_eq!(built(&tree, body, &boxes).len(), 30);
    let section = tree.node(body).unwrap().children()[0];
    let paragraph = tree.node(section).unwrap().children()[5];
    let added = tree.insert_element(section, 2, "p", &[]).unwrap();
    tree.append_text(added, "added").unwrap();
    tree.remove(paragraph).unwrap();
    let hidden = tree.node(section).unwrap().children()[40];
    tree.set_attr(hidden, "style", Some("display: none"))
        .unwrap();
    let mut updates = 0;
    loop {
        let stats = update(&tree, &mut styles, &mut boxes);
        assert!(stats.bytes_shaped <= 400 + 5, "{stats:?}");
        updates += 1;
        if !boxes.incomplete() {
            break;
        }
    }
    assert!(updates >= 7, "{updates}");
    assert!(boxes.rect_of(paragraph).is_none() && boxes.rect_of(hidden).is_none());
    assert_eq!(boxes.rect_of(added).unwrap().y0, 40.0);
    assert_eq!(boxes.content_height(), 99.0 * 20.0);
    // Every paragraph that is displayed has its box, each below the one before.
    let mut y = -1.0;
    let mut count = 0;
    for node in tree.descendants(body) {
        let is_p = tree.element(node).is_some_and(|e| e.local_name() == "p");
        if is_p && node != hidden {
            let rect = boxes.rect_of(node).expect("a box for every paragraph");
            assert!(rect.y0 > y, "{rect:?} after {y}");
            y = rect.y0;
            count += 1;
        }
    }
    assert_eq!(count, 99);

    // Another document in the same tree: the old boxes are freed a few at a time.
    let (tree3, body3, mut styles3, _) = paragraphs(1000, None);
    let mut freed = 0;
    let mut updates = 0;
    loop {
        let restyle = styles3.update(&tree3, body3);
        boxes.update(&tree3, &styles3, body3, restyle.full, &mut text);
        let stats = boxes.take_stats();
        assert!(stats.boxes_freed <= 256, "{stats:?}");
        freed += stats.boxes_freed;
        updates += 1;
        if !boxes.unfinished() {
            break;
        }
    }
    // 99 paragraphs, two sections, the body and the viewport.
    assert_eq!(freed, 103);
    assert_eq!(
        updates, 101,
        "1,000 paragraphs, ten an update, and the space at the end"
    );
}

#[test]
fn painting_skips_what_is_out_of_view() {
    let (tree, body, mut styles, mut boxes) = paragraphs(1000, None);
    let mut text = Text::new(14.0, 1.0, Color::BLACK);
    let restyle = styles.update(&tree, body);
    boxes.update(&tree, &styles, body, restyle.full, &mut text);
    boxes.layout(400.0, None, &mut |_, _, _| taffy::Size::ZERO);
    assert_eq!(boxes.content_height(), 20_000.0);

    let mut all = Scene::new();
    boxes.paint(&styles, &mut all, (0.0, 0.0), None, &mut |_, _, _| false);
    // The viewport, the body, two sections and the paragraphs.
    assert_eq!(boxes.painted(), 1004);
    let runs_of_all = all.encoding().resources.glyph_runs.len();
    assert_eq!(runs_of_all, 1000);

    // Scrolled 12,000 px down, 300 px in view: fifteen paragraphs and the two that touch
    // the edges, in the second section.
    let mut part = Scene::new();
    let visible = Rect::new(0.0, 0.0, 400.0, 300.0);
    boxes.paint(
        &styles,
        &mut part,
        (0.0, -12_000.0),
        Some(visible),
        &mut |_, _, _| false,
    );
    assert_eq!(boxes.painted(), 3 + 17);
    assert_eq!(part.encoding().resources.glyph_runs.len(), 17);

    // Content that sticks out of its box is painted though the box is out of view.
    let mut tree = Tree::detached();
    let root = element(&mut tree, Tree::ROOT, "body", &[]);
    let short = element(&mut tree, root, "div", &[("style", "height: 10px")]);
    let tall = element(&mut tree, short, "p", &[("style", "height: 500px")]);
    tree.append_text(tall, "sticks out").unwrap();
    let mut styles = StyleEngine::new(400.0, 300.0);
    styles.add_stylesheet(HTML_CSS, Origin::UserAgent);
    styles.add_stylesheet("body, p { margin: 0 }", Origin::Author);
    let mut boxes = BoxTree::new(None, false);
    let restyle = styles.update(&tree, root);
    boxes.update(&tree, &styles, root, restyle.full, &mut text);
    boxes.layout(400.0, None, &mut |_, _, _| taffy::Size::ZERO);
    let mut scene = Scene::new();
    boxes.paint(
        &styles,
        &mut scene,
        (0.0, -100.0),
        Some(visible),
        &mut |_, _, _| false,
    );
    assert_eq!(
        boxes.painted(),
        4,
        "the paragraph is in view; its parent's box is not"
    );
}

#[test]
fn painting_draws_backgrounds_borders_text_and_calls_for_leaves() {
    let mut d = demo();
    let mut scene = Scene::new();
    let mut leaves = Vec::new();
    d.boxes.paint(
        &d.styles,
        &mut scene,
        (0.0, 0.0),
        None,
        &mut |node, _, _| {
            leaves.push(node);
            false
        },
    );
    assert!(leaves.is_empty(), "no leaf boxes in this document");
    let encoding = scene.encoding();
    // Seven inline boxes with text; some have more than one glyph run.
    assert!(encoding.resources.glyph_runs.len() >= 9);
    assert!(encoding.n_paths > 20, "{} paths", encoding.n_paths);

    // A leaf: an element the box tree does not look into.
    let mut tree = Tree::detached();
    let root = element(&mut tree, Tree::ROOT, "body", &[]);
    let leaf = element(&mut tree, root, "view", &[]);
    tree.append_text(leaf, "not laid out by the box tree")
        .unwrap();
    let mut styles = StyleEngine::new(400.0, 300.0);
    styles.add_stylesheet(
        "body { display: flex; flex-direction: column; height: 100%; padding: 5px;
                box-sizing: border-box }
         view { display: block; flex: 1 1 0; border: 1px solid black }",
        Origin::Author,
    );
    let mut boxes = BoxTree::new(Some("view"), true);
    let restyle = styles.update(&tree, root);
    boxes.update(&tree, &styles, root, restyle.full, &mut d.text);
    boxes.layout(400.0, Some(300.0), &mut |_, _, _| taffy::Size::ZERO);
    assert_eq!(boxes.take_stats().inline_shaped, 0);
    let mut painted: Vec<(NodeId, Rect)> = Vec::new();
    boxes.paint(
        &styles,
        &mut scene,
        (0.0, 0.0),
        None,
        &mut |node, area, _| {
            painted.push((node, area));
            false
        },
    );
    assert_eq!(painted, [(leaf, Rect::new(6.0, 6.0, 394.0, 294.0))]);
    let hit = boxes.hit(16.0, 26.0).unwrap();
    assert!(hit.leaf);
    assert_eq!((hit.element, hit.local), (leaf, (10.0, 20.0)));
}

// spec: engine/faces-themes#R89
#[test]
fn a_box_after_an_empty_text_is_drawn_in_its_own_place() {
    let mut text = Text::new(14.0, 1.0, Color::BLACK);
    let mut draw = |empty: bool| {
        let mut scene = Scene::new();
        let at = vello::kurbo::Affine::translate((40.0, 60.0));
        let line = text.styled_fragment("text", &[], Color::BLACK);
        let nothing = Scene::new();
        let square = Rect::new(0.0, 0.0, 10.0, 10.0);
        let fill = |scene: &mut Scene| {
            let identity = vello::kurbo::Affine::IDENTITY;
            scene.fill(
                vello::peniko::Fill::NonZero,
                identity,
                Color::BLACK,
                None,
                &square,
            );
        };
        fill(&mut scene);
        crate::text::append(&mut scene, line, at);
        if empty {
            crate::text::append(&mut scene, &nothing, at);
        }
        fill(&mut scene);
        let encoding = scene.encoding();
        (encoding.path_tags.clone(), encoding.transforms.clone())
    };
    // An empty fragment leaves nothing behind: the second square has its transform still.
    let (with, without) = (draw(true), draw(false));
    assert_eq!(with.0.len(), without.0.len());
    assert_eq!(with.1, without.1);
}
