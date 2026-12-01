//! Options 1 and 3 on the edom-shaped arena: `mini_demo hand` (hand-written CSS subset) or
//! `mini_demo stylo` (Stylo), both with Taffy layout, Parley text and vello painting from
//! `mini::boxes`. Renders the shared demo document to `out/option3-hand.png` or
//! `out/option1-stylo.png`, exercises hit testing and a mutation, then runs the keystroke
//! measurement with the virtualised text leaf.

use std::path::Path;
use std::time::Instant;

use style_spike::gpu::Gpu;
use style_spike::leaf::{
    add_demo_spans, generate_text, key_position, LeafPainter, TextLeaf, View,
};
use style_spike::mini::boxes::{BoxTree, Engine, Styles};
use style_spike::mini::dom::{Dom, Kind, NodeId};
use style_spike::mini::hand_css::Sheets;
use style_spike::mini::stylo_glue::StyloDoc;
use style_spike::stats::{load_average, ms, Samples};
use style_spike::DEMO_HTML;
use vello::kurbo::{Affine, Rect};
use vello::peniko::Color;
use vello::Scene;

/// The two style engines behind one interface.
enum Styler {
    Hand(Sheets),
    Stylo(Box<StyloDoc>),
}

impl Styler {
    fn new(which: &str, dom: &Dom, width: f32, height: f32) -> Styler {
        match which {
            "hand" => Styler::Hand(Sheets::from_dom(dom)),
            "stylo" => Styler::Stylo(Box::new(StyloDoc::new(dom, width, height))),
            other => panic!("unknown styler {other}"),
        }
    }

    /// Restyle what needs it and return the per-node styles and how many elements were styled.
    fn resolve(&mut self, dom: &Dom) -> (Styles, usize) {
        match self {
            Styler::Hand(sheets) => {
                let styles = sheets.resolve(dom);
                let n = styles.iter().flatten().count();
                (styles, n)
            }
            Styler::Stylo(doc) => {
                let n = doc.resolve(dom);
                (doc.styles(dom), n)
            }
        }
    }

    /// An element's `style` attribute changed.
    fn style_attribute_changed(&mut self, dom: &Dom, node: NodeId) {
        match self {
            Styler::Hand(_) => {}
            Styler::Stylo(doc) => doc.style_attribute_changed(dom, node),
        }
    }
}

fn body(dom: &Dom) -> NodeId {
    dom.by_tag("body")[0]
}

fn demo(which: &str, name: &str) {
    let (width, height) = (800u32, 420u32);
    let start = Instant::now();
    let mut dom = Dom::parse_html(DEMO_HTML);
    let parse = start.elapsed();
    let start = Instant::now();
    let mut styler = Styler::new(which, &dom, width as f32, height as f32);
    let setup = start.elapsed();
    let start = Instant::now();
    let (styles, styled) = styler.resolve(&dom);
    let style_time = start.elapsed();
    let mut engine = Engine::new();
    let start = Instant::now();
    let mut boxes = BoxTree::build(&dom, &styles, &mut engine, body(&dom));
    boxes.layout(width as f32, height as f32);
    let layout = start.elapsed();
    let start = Instant::now();
    let mut scene = Scene::new();
    boxes.paint(&styles, &mut scene, &mut |_, _, _| {});
    let paint = start.elapsed();
    println!(
        "parse {:.2} ms, sheets {:.2} ms, first style ({styled} elements) {:.2} ms, \
         boxes + layout ({} boxes) {:.2} ms, paint {:.2} ms",
        ms(parse),
        ms(setup),
        ms(style_time),
        boxes.box_count(),
        ms(layout),
        ms(paint)
    );

    for id in ["title", "para", "card1", "card2", "card3", "outer", "inner"] {
        let node = dom.by_id(id).expect("id");
        let r = boxes.rect_of(node).expect("rect");
        println!(
            "  #{id:<6} node {node:>3}  x {:>6.1} y {:>6.1} w {:>6.1} h {:>6.1}",
            r.x0,
            r.y0,
            r.width(),
            r.height()
        );
    }
    let link = dom.by_id("link").expect("link");
    let r = boxes.inline_rects(link)[0];
    println!(
        "  #link   node {link:>3}  x {:>6.1} y {:>6.1} w {:>6.1} h {:>6.1} (inline fragment)",
        r.x0,
        r.y0,
        r.width(),
        r.height()
    );
    let (x, y) = (r.center().x as f32, r.center().y as f32);
    let hit = boxes.hit(&styles, x, y).expect("hit");
    println!(
        "hit({x:.0}, {y:.0}) -> element {} (link is {link}), text {:?}",
        hit.element, hit.text
    );
    assert_eq!(hit.element, link);

    // A mutation: new heading text and a larger font through the style attribute.
    let title = dom.by_id("title").expect("title");
    let card2 = dom.by_id("card2").expect("card2");
    let before = boxes.rect_of(card2).expect("rect").y0;
    let start = Instant::now();
    let text_node = dom.node(title).children[0];
    dom.nodes[text_node as usize].kind = Kind::Text("Styled tree spike (mutated through DocumentMutator)".to_owned());
    dom.element_mut(title).set_attr("style", "font-size: 40px");
    styler.style_attribute_changed(&dom, title);
    let (styles, restyled) = styler.resolve(&dom);
    let restyle = start.elapsed();
    let start = Instant::now();
    let mut boxes = BoxTree::build(&dom, &styles, &mut engine, body(&dom));
    boxes.layout(width as f32, height as f32);
    let relayout = start.elapsed();
    let after = boxes.rect_of(card2).expect("rect").y0;
    println!(
        "mutation: restyle {:.3} ms ({restyled} elements restyled), rebuild boxes + layout {:.3} ms; \
         #card2 moved from y {before:.1} to y {after:.1}",
        ms(restyle),
        ms(relayout)
    );
    assert!(after > before);
    let mut scene_after = Scene::new();
    boxes.paint(&styles, &mut scene_after, &mut |_, _, _| {});

    let Some(mut gpu) = Gpu::new() else {
        println!("no GPU adapter: skipping the render");
        return;
    };
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("out");
    for (file, scene) in [
        (format!("{name}.png"), &scene),
        (format!("{name}-mutated.png"), &scene_after),
    ] {
        let frame = gpu.render(scene, Color::WHITE, width, height);
        frame.write_png(&out.join(&file));
        println!(
            "wrote out/{file}: {} non-background pixels",
            frame.non_background_pixels()
        );
    }
}

const LEAF_HTML: &str = r#"<!doctype html>
<html><head><style>
  html { height: 100%; }
  body { margin: 0; height: 100%; display: flex; flex-direction: column; font-size: 13px; }
  #buf { flex: 1; min-height: 0; }
  #modeline { height: 18px; padding: 2px 8px; background: #dcdce4; border-top: 1px solid #9999aa; }
</style></head>
<body><canvas id="buf"></canvas><div id="modeline">buffer.rs</div></body></html>"#;

fn draw(
    boxes: &BoxTree,
    styles: &Styles,
    scene: &mut Scene,
    text: &TextLeaf,
    painter: &mut LeafPainter,
    view: View,
    pos: usize,
) {
    scene.reset();
    boxes.paint(styles, scene, &mut |_, rect: Rect, scene: &mut Scene| {
        painter.paint_vello(
            text,
            scene,
            Affine::translate((rect.x0, rect.y0)),
            view,
            Some(pos),
        );
    });
}

/// The buffer-as-document case on the arena: the engine sees one leaf box.
fn leaf(which: &str, name: &str, lines: usize, keys: usize) {
    let (width, height) = (1000u32, 1042u32);
    println!("-- virtualised leaf ({lines} lines) as one box, styled by `{which}` --");
    let mut dom = Dom::parse_html(LEAF_HTML);
    let mut styler = Styler::new(which, &dom, width as f32, height as f32);
    let mut engine = Engine::new();
    let start = Instant::now();
    let (mut styles, _) = styler.resolve(&dom);
    let mut boxes = BoxTree::build(&dom, &styles, &mut engine, body(&dom));
    boxes.layout(width as f32, height as f32);
    println!(
        "  first style + boxes + layout {:.2} ms",
        ms(start.elapsed())
    );

    let mut text = TextLeaf::new(&generate_text(lines));
    let mid = lines / 2;
    add_demo_spans(&mut text, mid + 2);
    let mut painter = LeafPainter::new(14.0, [0x20, 0x20, 0x20, 0xff]);
    let pos = text.rope.line_to_char(mid + 10) + 20;
    let buf = dom.by_id("buf").expect("buf");
    let rect = boxes.rect_of(buf).expect("rect");
    let view = View {
        first_line: mid,
        lines: (rect.height() as f32 / painter.metrics().line_h).ceil() as usize,
    };
    println!(
        "  leaf box {:.0} x {:.0} at ({:.0}, {:.0}); {} lines in view",
        rect.width(),
        rect.height(),
        rect.x0,
        rect.y0,
        view.lines
    );

    let mut scene = Scene::new();
    draw(&boxes, &styles, &mut scene, &text, &mut painter, view, pos);

    // Point to offset through the engine and the leaf, and back.
    let caret = painter.caret_rect(&text, view, pos).expect("caret");
    let (px, py) = (
        (rect.x0 + caret.x0 + 1.0) as f32,
        (rect.y0 + caret.center().y) as f32,
    );
    let hit = boxes.hit(&styles, px, py).expect("hit");
    let offset = painter.hit(&text, view, hit.local.0, hit.local.1);
    println!(
        "  caret for offset {pos} is at ({px:.1}, {py:.1}); hit there -> element {} (leaf is {buf}) -> offset {offset}",
        hit.element
    );
    assert_eq!((hit.element, offset), (buf, pos));

    // Keystroke 1: a character; nothing the engine knows about changes, so only paint runs.
    let (mut paint, mut total) = (Samples::new(), Samples::new());
    for i in 0..keys {
        let start = Instant::now();
        let pos = key_position(&text, mid, i);
        text.insert(pos, "x");
        let pos = pos + 1;
        paint.time(|| draw(&boxes, &styles, &mut scene, &text, &mut painter, view, pos));
        total.push(start.elapsed());
    }
    paint.report("  key (char): paint boxes + leaf to vello scene");
    total.report("  key (char): total with rope insert");

    // Keystroke 2: the mode line's text changes too: restyle, rebuild boxes, relayout, paint.
    let modeline = dom.by_id("modeline").expect("modeline");
    let modeline_text = dom.node(modeline).children[0];
    let (mut style_t, mut layout_t, mut paint, mut total) = (
        Samples::new(),
        Samples::new(),
        Samples::new(),
        Samples::new(),
    );
    let mut restyled_total = 0;
    for i in 0..keys {
        let start = Instant::now();
        let pos = key_position(&text, mid, i);
        text.insert(pos, "y");
        let pos = pos + 1;
        dom.nodes[modeline_text as usize].kind =
            Kind::Text(format!("buffer.rs  col {}", 20 + i % 40));
        let restyled = style_t.time(|| {
            let (s, n) = styler.resolve(&dom);
            styles = s;
            n
        });
        restyled_total += restyled;
        layout_t.time(|| {
            boxes = BoxTree::build(&dom, &styles, &mut engine, body(&dom));
            boxes.layout(width as f32, height as f32);
        });
        paint.time(|| draw(&boxes, &styles, &mut scene, &text, &mut painter, view, pos));
        total.push(start.elapsed());
    }
    println!(
        "  key (char + mode line text): {:.1} elements restyled per key",
        restyled_total as f64 / keys as f64
    );
    style_t.report("  key (char + mode line): style");
    layout_t.report("  key (char + mode line): rebuild boxes + layout");
    paint.report("  key (char + mode line): paint");
    total.report("  key (char + mode line): total");

    if let Some(mut gpu) = Gpu::new() {
        let frame = gpu.render(&scene, Color::WHITE, width, height);
        let file = format!("{name}-leaf.png");
        frame.write_png(
            &Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("out")
                .join(&file),
        );
        println!(
            "  wrote out/{file}: {} non-background pixels",
            frame.non_background_pixels()
        );
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let which = args.first().map_or("hand", String::as_str);
    let arg = |name: &str, default: usize| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .and_then(|v| v.parse().ok())
            .unwrap_or(default)
    };
    let name = match which {
        "hand" => "option3-hand",
        _ => "option1-stylo",
    };
    println!(
        "mini_demo {which}: {} build, load average {}",
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        },
        load_average()
    );
    demo(which, name);
    leaf(which, name, arg("--lines", 100_000), arg("--keys", 2000));
}
