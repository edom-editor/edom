use edom_core::{NodeId, Tree};

use crate::{Display, LineHeight, Origin, StyleEngine};

const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 128, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const BLACK: [u8; 4] = [0, 0, 0, 255];
const NONE: [u8; 4] = [0, 0, 0, 0];

/// A document:
///
/// ```text
/// body
///   div#a.card        "one"
///   div#b.card.wide
///     p               "two" span.hot "three"
///   div#c[data-kind=note]
/// ```
struct Doc {
    tree: Tree,
    body: NodeId,
    a: NodeId,
    b: NodeId,
    p: NodeId,
    span: NodeId,
    c: NodeId,
    one: NodeId,
}

fn doc() -> Doc {
    let mut tree = Tree::detached();
    let body = tree.append_element(Tree::ROOT, "body", &[]).unwrap();
    let a = tree
        .append_element(body, "div", &[("id", "a"), ("class", "card")])
        .unwrap();
    let one = tree.append_text(a, "one").unwrap();
    let b = tree
        .append_element(body, "div", &[("id", "b"), ("class", "card wide")])
        .unwrap();
    let p = tree.append_element(b, "p", &[]).unwrap();
    tree.append_text(p, "two").unwrap();
    let span = tree.append_element(p, "span", &[("class", "hot")]).unwrap();
    tree.append_text(span, "three").unwrap();
    let c = tree
        .append_element(body, "div", &[("id", "c"), ("data-kind", "note")])
        .unwrap();
    Doc {
        tree,
        body,
        a,
        b,
        p,
        span,
        c,
        one,
    }
}

fn engine(css: &str) -> StyleEngine {
    let mut engine = StyleEngine::new(800.0, 600.0);
    engine.add_stylesheet(
        "body, div, p { display: block } span { display: inline }",
        Origin::UserAgent,
    );
    engine.add_stylesheet(css, Origin::Author);
    engine
}

#[test]
fn selectors_match_by_name_class_id_attribute_and_position() {
    let d = doc();
    let mut e = engine(
        "div { color: red }
         .wide { color: green }
         #c { color: blue }
         [data-kind=note] { background-color: red }
         .card p > span.hot { background-color: blue }
         div:first-child { font-size: 20px }
         div + div { font-weight: 700 }",
    );
    let restyle = e.update(&d.tree, d.body);
    assert!(restyle.full);
    assert_eq!(restyle.restyled, 6);
    assert_eq!(e.restyled(), [d.body, d.a, d.b, d.p, d.span, d.c]);
    let style = |node| e.style(node).expect("styled");
    assert_eq!(style(d.a).color, RED);
    assert_eq!(style(d.b).color, GREEN);
    assert_eq!(style(d.c).color, BLUE);
    assert_eq!(style(d.c).background, RED);
    assert_eq!(style(d.span).background, BLUE);
    assert_eq!(style(d.a).font_size, 20.0);
    assert_eq!(style(d.b).font_size, 16.0);
    assert_eq!(
        (style(d.a).font_weight, style(d.b).font_weight),
        (400.0, 700.0)
    );
    assert_eq!(style(d.a).display, Display::Block);
    assert_eq!(style(d.span).display, Display::Inline);
    // Text leaves and nodes outside the document have no style.
    assert!(e.style(d.one).is_none());
    assert!(e.style(Tree::ROOT).is_none());
}

#[test]
fn the_cascade_orders_by_origin_specificity_and_source_order() {
    let mut d = doc();
    d.tree.set_attr(d.c, "style", Some("color: blue")).unwrap();
    let mut e = StyleEngine::new(800.0, 600.0);
    // An author rule beats a more specific user-agent rule.
    e.add_stylesheet("div#a.card { color: blue }", Origin::UserAgent);
    e.add_stylesheet(
        "div { color: red }
         .card { background-color: red }
         .card { background-color: blue }
         #b { background-color: rgb(0, 128, 0) }
         #c { color: red !important }
         p { color: red; color: green }",
        Origin::Author,
    );
    e.update(&d.tree, d.body);
    let style = |node| e.style(node).expect("styled");
    assert_eq!(style(d.a).color, RED);
    // Later rule of equal specificity; then an id beats a class.
    assert_eq!(style(d.a).background, BLUE);
    assert_eq!(style(d.b).background, GREEN);
    // An inline style beats a rule, and `!important` beats the inline style.
    assert_eq!(style(d.c).color, RED);
    assert_eq!(style(d.p).color, GREEN);
}

#[test]
fn inherited_properties_inherit_and_others_do_not() {
    let d = doc();
    let mut e = engine(
        "#b { color: green; background-color: blue; font-size: 20px; line-height: 1.5;
              font-family: Menlo, monospace; white-space: pre; padding-left: 7px }
         span { font-size: 2em }",
    );
    e.update(&d.tree, d.body);
    let style = |node| e.style(node).expect("styled");
    assert_eq!(style(d.p).color, GREEN);
    assert_eq!(style(d.span).color, GREEN);
    assert_eq!(style(d.p).background, NONE);
    assert_eq!(style(d.p).font_size, 20.0);
    assert_eq!(style(d.span).font_size, 40.0);
    assert_eq!(style(d.span).line_height, LineHeight::Number(1.5));
    assert_eq!(style(d.span).font_family, "Menlo, monospace");
    assert!(!style(d.span).collapse_white_space && !style(d.span).wrap);
    assert!(style(d.a).collapse_white_space && style(d.a).wrap);
    assert_eq!(style(d.a).color, BLACK);
    let padding = |node: NodeId| e.style(node).unwrap().layout.padding.left;
    assert_eq!(padding(d.b), taffy::LengthPercentage::length(7.0));
    assert_eq!(padding(d.p), taffy::LengthPercentage::length(0.0));
}

#[test]
fn custom_properties_resolve_through_var_and_calc() {
    let d = doc();
    let mut e = engine(
        ":root { --accent: rgb(0, 128, 0); --pad: 4px; --line: 18px }
         #b { --accent: blue }
         .card { color: var(--accent); height: calc(var(--line) + var(--pad)) }
         #c { color: var(--missing, red); width: calc(2 * var(--pad)) }",
    );
    e.update(&d.tree, d.body);
    let style = |node| e.style(node).expect("styled");
    assert_eq!(style(d.a).color, GREEN);
    assert_eq!(style(d.b).color, BLUE);
    assert_eq!(style(d.c).color, RED);
    assert_eq!(
        style(d.a).layout.size.height,
        taffy::Dimension::length(22.0)
    );
    assert_eq!(style(d.c).layout.size.width, taffy::Dimension::length(8.0));
}

#[test]
fn display_none_hides_the_subtree_from_styling() {
    let d = doc();
    let mut e = engine("#b { display: none }");
    let restyle = e.update(&d.tree, d.body);
    assert_eq!(restyle.restyled, 4, "body, a, b and c; not p or span");
    assert_eq!(e.style(d.b).unwrap().display, Display::None);
    assert!(e.style(d.p).is_none());
    assert!(e.style(d.span).is_none());
}

#[test]
fn a_document_can_be_a_subtree() {
    let d = doc();
    let mut e = engine(":root { color: green } div { color: red } p { color: inherit }");
    let restyle = e.update(&d.tree, d.b);
    // `#b` is the root here: `:root` applies to it (and is more specific than `div`), and
    // nothing outside is styled.
    assert_eq!(restyle.restyled, 3);
    assert_eq!(e.style(d.b).unwrap().color, GREEN);
    assert!(e.style(d.a).is_none());
    assert!(e.style(d.body).is_none());
    let mut e = engine(":root { color: green } p { color: inherit }");
    e.update(&d.tree, d.b);
    assert_eq!(e.style(d.p).unwrap().color, GREEN);
}

#[test]
fn nothing_changed_costs_nothing() {
    let mut d = doc();
    let mut e = engine("div { color: red }");
    e.update(&d.tree, d.body);
    let restyle = e.update(&d.tree, d.body);
    assert_eq!((restyle.restyled, restyle.full), (0, false));
    assert!(e.restyled().is_empty());
    // Text changes are not style changes.
    assert!(d.tree.set_text(d.one, "changed"));
    assert_eq!(e.update(&d.tree, d.body).restyled, 0);
    assert_eq!(e.style(d.a).unwrap().color, RED);
}

#[test]
fn a_style_attribute_change_restyles_exactly_that_element() {
    let mut d = doc();
    let mut e = engine("div { color: red }");
    e.update(&d.tree, d.body);
    d.tree
        .set_attr(d.a, "style", Some("background-color: blue"))
        .unwrap();
    let restyle = e.update(&d.tree, d.body);
    assert!(!restyle.full);
    assert_eq!(e.restyled(), [d.a]);
    assert_eq!(e.style(d.a).unwrap().background, BLUE);
    // Removing it again.
    d.tree.set_attr(d.a, "style", None).unwrap();
    e.update(&d.tree, d.body);
    assert_eq!(e.restyled(), [d.a]);
    assert_eq!(e.style(d.a).unwrap().background, NONE);
}

#[test]
fn an_inherited_change_restyles_the_descendants_that_inherit() {
    let mut d = doc();
    let mut e = engine("");
    e.update(&d.tree, d.body);
    d.tree.set_attr(d.b, "style", Some("color: green")).unwrap();
    e.update(&d.tree, d.body);
    assert_eq!(e.restyled(), [d.b, d.p, d.span]);
    assert_eq!(e.style(d.span).unwrap().color, GREEN);
}

#[test]
fn a_class_change_restyles_exactly_the_elements_whose_matches_change() {
    let mut d = doc();
    let mut e = engine(
        ".selected { background-color: blue }
         .wide p { color: green }",
    );
    e.update(&d.tree, d.body);
    assert_eq!(e.style(d.p).unwrap().color, GREEN);

    // A class no descendant selector mentions: only the element itself.
    d.tree
        .set_attr(d.a, "class", Some("card selected"))
        .unwrap();
    e.update(&d.tree, d.body);
    assert_eq!(e.restyled(), [d.a]);
    assert_eq!(e.style(d.a).unwrap().background, BLUE);

    // A class a descendant selector depends on: the element's matches do not change, the
    // paragraph's do, and the span inherits from the paragraph.
    d.tree.set_attr(d.b, "class", Some("card")).unwrap();
    e.update(&d.tree, d.body);
    assert_eq!(e.restyled(), [d.p, d.span]);
    assert_eq!(e.style(d.p).unwrap().color, BLACK);

    // Two changes to one element between updates are one restyle against the first state.
    d.tree.set_attr(d.a, "class", Some("card")).unwrap();
    d.tree.set_attr(d.a, "id", Some("renamed")).unwrap();
    e.update(&d.tree, d.body);
    assert_eq!(e.restyled(), [d.a]);
    assert_eq!(e.style(d.a).unwrap().background, NONE);

    // A class that no rule mentions restyles nothing.
    d.tree
        .set_attr(d.a, "class", Some("card unheard-of"))
        .unwrap();
    assert_eq!(e.update(&d.tree, d.body).restyled, 0);
}

#[test]
fn an_attribute_change_follows_attribute_selectors() {
    let mut d = doc();
    let mut e = engine("[data-kind=note] { color: green } a:link { color: blue }");
    e.update(&d.tree, d.body);
    assert_eq!(e.style(d.c).unwrap().color, GREEN);
    d.tree.set_attr(d.c, "data-kind", Some("other")).unwrap();
    e.update(&d.tree, d.body);
    assert_eq!(e.restyled(), [d.c]);
    assert_eq!(e.style(d.c).unwrap().color, BLACK);
    d.tree.set_attr(d.c, "data-kind", Some("note")).unwrap();
    e.update(&d.tree, d.body);
    assert_eq!(e.style(d.c).unwrap().color, GREEN);
}

#[test]
fn inserted_elements_are_styled_and_removed_ones_forgotten() {
    let mut d = doc();
    let mut e = engine(".card { color: red } em { color: blue; display: inline }");
    e.update(&d.tree, d.body);

    let em = d.tree.append_element(d.a, "em", &[]).unwrap();
    d.tree.append_text(em, "new").unwrap();
    e.update(&d.tree, d.body);
    assert_eq!(e.restyled(), [em], "only the new element");
    assert_eq!(e.style(em).unwrap().color, BLUE);

    // An element created and given a class in one batch is styled once, with the class.
    let late = d.tree.append_element(d.body, "div", &[]).unwrap();
    d.tree.set_attr(late, "class", Some("card")).unwrap();
    e.update(&d.tree, d.body);
    assert_eq!(e.restyled(), [late]);
    assert_eq!(e.style(late).unwrap().color, RED);

    d.tree.remove(d.b).unwrap();
    assert_eq!(e.update(&d.tree, d.body).restyled, 0);
    assert!(e.style(d.b).is_none() && e.style(d.span).is_none());
    assert_eq!(e.style(d.a).unwrap().color, RED);

    // A node that came and went between updates leaves no trace.
    let gone = d.tree.append_element(d.body, "div", &[]).unwrap();
    d.tree.remove(gone).unwrap();
    assert_eq!(e.update(&d.tree, d.body).restyled, 0);
}

#[test]
fn sibling_dependent_selectors_are_redone_when_children_change() {
    let mut d = doc();
    let mut e = engine("div:last-child { color: green } div + div { background-color: blue }");
    e.update(&d.tree, d.body);
    assert_eq!(e.style(d.c).unwrap().color, GREEN);
    assert_eq!(e.style(d.a).unwrap().background, NONE);

    let last = d.tree.append_element(d.body, "div", &[]).unwrap();
    e.update(&d.tree, d.body);
    assert_eq!(e.style(d.c).unwrap().color, BLACK);
    assert_eq!(e.style(last).unwrap().color, GREEN);

    let first = d.tree.insert_element(d.body, 0, "div", &[]).unwrap();
    e.update(&d.tree, d.body);
    assert_eq!(e.style(first).unwrap().background, NONE);
    assert_eq!(e.style(d.a).unwrap().background, BLUE);
}

#[test]
fn a_new_stylesheet_or_viewport_restyles_everything() {
    let d = doc();
    let mut e = engine("div { width: 50vw }");
    e.update(&d.tree, d.body);
    assert_eq!(
        e.style(d.a).unwrap().layout.size.width,
        taffy::Dimension::length(400.0)
    );
    e.set_viewport(800.0, 600.0);
    assert_eq!(e.update(&d.tree, d.body).restyled, 0, "same size");
    e.set_viewport(1000.0, 600.0);
    let restyle = e.update(&d.tree, d.body);
    assert!(restyle.full);
    assert_eq!(
        e.style(d.a).unwrap().layout.size.width,
        taffy::Dimension::length(500.0)
    );
    e.add_stylesheet("div { color: red }", Origin::Author);
    assert_eq!(e.update(&d.tree, d.body).restyled, 6);
    assert_eq!(e.style(d.a).unwrap().color, RED);
    e.clear_stylesheets(Origin::Author);
    e.update(&d.tree, d.body);
    assert_eq!(e.style(d.a).unwrap().color, BLACK);
    assert_eq!(
        e.style(d.a).unwrap().layout.size.width,
        taffy::Dimension::auto()
    );
}

#[test]
fn a_reader_that_fell_behind_the_journal_starts_over() {
    let mut d = doc();
    let mut e = engine(".x { color: red }");
    e.update(&d.tree, d.body);
    // More changes than the tree's journal keeps (16,384).
    for i in 0..20_000 {
        d.tree
            .set_attr(d.c, "data-kind", Some(&i.to_string()))
            .unwrap();
    }
    d.tree.set_attr(d.a, "class", Some("x")).unwrap();
    let restyle = e.update(&d.tree, d.body);
    assert!(restyle.full);
    assert_eq!(e.style(d.a).unwrap().color, RED);
}

/// Start-up cost: creating an engine, parsing a sheet, the first style of a small document.
/// `cargo test -p edom-style --release -- --ignored --nocapture startup`.
#[test]
#[ignore = "timing, not a correctness check"]
fn startup_cost() {
    use std::time::Instant;
    let d = doc();
    let css = ".card { color: red } #b p > span { background-color: blue }".repeat(20);
    for round in 0..3 {
        let start = Instant::now();
        let mut e = StyleEngine::new(800.0, 600.0);
        let created = start.elapsed();
        e.add_stylesheet(&css, Origin::Author);
        let parsed = start.elapsed();
        e.update(&d.tree, d.body);
        let styled = start.elapsed();
        println!(
            "round {round}: new {created:?}, parse {:?}, first style {:?}",
            parsed - created,
            styled - parsed
        );
    }
}

#[test]
fn a_box_shadow_is_read_and_the_inset_ones_left_out() {
    let d = doc();
    let mut e = engine(
        "#a { box-shadow: 2px 4px 10px 1px rgba(0, 0, 0, 0.5) }
         #b { box-shadow: inset 1px 1px 3px red, 0 0 6px blue }",
    );
    e.update(&d.tree, d.body);
    let a = e.style(d.a).expect("styled").shadow.expect("a shadow");
    assert_eq!((a.x, a.y, a.blur, a.spread), (2.0, 4.0, 10.0, 1.0));
    assert_eq!(a.color, [0, 0, 0, 128]);
    let b = e.style(d.b).expect("styled").shadow.expect("the outer one");
    assert_eq!((b.blur, b.color), (6.0, BLUE));
    assert_eq!(e.style(d.c).expect("styled").shadow, None);
}
