//! The buffer-as-document measurements.
//!
//! A. Naive: the whole text is DOM text in a `<pre>`, with styled `<span>`s, and goes through
//!    the engine's own inline layout (Blitz: Stylo, then one parley layout of everything).
//! B. Virtualised leaf: the engine sees one replaced-like box; the leaf (rope + spans) lays out
//!    and draws only the lines in view. Under Blitz the leaf is a custom widget on a `<canvas>`,
//!    painted either by the widget (through anyrender) or by edom over the engine's output.
//! C. In between: heading + paragraph + an editable preformatted block (a leaf in flow) +
//!    paragraph, with a character keystroke and a newline keystroke in the block.
//! D. Baseline: the same leaf painted straight into a vello scene with no document at all.
//!
//! Usage: `buffer_bench [naive|leaf|between|direct|all] [--lines N] [--keys N]`.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::time::Instant;

use anyrender_vello::VelloScenePainter;
use blitz_dom::{BaseDocument, NodeId};
use style_spike::blitz_support::{
    attach_leaf, document, paint_into, paint_with_overlay, LeafState,
};
use style_spike::gpu::Gpu;
use style_spike::leaf::{
    add_demo_spans, generate_text, key_position, LeafPainter, TextLeaf, View,
};
use style_spike::stats::{load_average, ms, Samples};
use vello::kurbo::Affine;
use vello::peniko::Color;

const WIDTH: u32 = 1000;
const HEIGHT: u32 = 1042;
const FONT_SIZE: f32 = 14.0;

fn out_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("out")
}

fn render_png(scene: &vello::Scene, name: &str) {
    let Some(mut gpu) = Gpu::new() else {
        println!("  (no GPU adapter: {name} not rendered)");
        return;
    };
    let frame = gpu.render(scene, Color::WHITE, WIDTH, HEIGHT);
    // A second frame, so the timing is not the pipeline warm-up.
    let frame2 = gpu.render(scene, Color::WHITE, WIDTH, HEIGHT);
    frame.write_png(&out_dir().join(name));
    println!(
        "  wrote out/{name} ({} non-background pixels); vello submit {:.2} ms, gpu + readback {:.2} ms",
        frame.non_background_pixels(),
        ms(frame2.submit),
        ms(frame2.gpu_and_readback)
    );
}

// ----- A: naive ---------------------------------------------------------------------------

/// The whole buffer as DOM: `<pre>` with text nodes and a few `<span>`s near the middle.
fn naive(lines: usize, keys: usize) {
    println!("\n== A. naive: {lines} lines as DOM text in <pre>, through Blitz inline layout ==");
    let text = generate_text(lines);
    let mid = lines / 2;
    let mut html = String::with_capacity(text.len() + 1024);
    html.push_str(
        "<!doctype html><html><head><style>html,body{margin:0} \
         pre{margin:0;font:14px Menlo,monospace;line-height:17px} \
         .k{color:#a020a0;font-weight:bold} .c{color:#408040;background:#e8f4e8}</style></head>\
         <body><pre id=\"buf\">",
    );
    for (i, line) in text.lines().enumerate() {
        if i >= mid && i < mid + 18 && (i - mid) % 3 == 0 {
            // `    let value...` with `let` and the trailing comment in spans.
            html.push_str("    <span class=\"k\">let</span>");
            html.push_str(&line[7..53]);
            html.push_str("<span class=\"c\">");
            html.push_str(&line[53..]);
            html.push_str("</span>\n");
        } else {
            html.push_str(line);
            html.push('\n');
        }
    }
    html.push_str("</pre></body></html>");
    println!("  html: {:.2} MB", html.len() as f64 / 1e6);

    let start = Instant::now();
    let mut doc = document(&html, WIDTH, HEIGHT);
    println!("  parse into DOM            {:>10.2} ms", ms(start.elapsed()));
    let start = Instant::now();
    doc.resolve(0.0);
    println!("  first resolve (style+layout) {:>7.2} ms", ms(start.elapsed()));

    let pre = doc.get_element_by_id("buf").expect("pre");
    let rect = doc.get_client_bounding_rect(pre).expect("rect");
    println!(
        "  <pre> box: {:.0} x {:.0} px, {} child nodes",
        rect.width,
        rect.height,
        doc.get_node(pre).expect("node").children.len()
    );
    // Scroll so the middle of the buffer is in view.
    doc.set_viewport_scroll(blitz_dom::Point {
        x: 0.0,
        y: rect.height / 2.0,
    });
    let mut scene = vello::Scene::new();
    let start = Instant::now();
    paint_into(&mut doc, &mut scene, WIDTH, HEIGHT);
    println!("  first paint to vello scene {:>9.2} ms", ms(start.elapsed()));
    if lines <= 1000 || std::env::var_os("RENDER_NAIVE").is_some() {
        render_png(&scene, &format!("naive-{lines}.png"));
    } else {
        // blitz-paint emits every line of the <pre>, in view or not, and at 10,000 lines
        // vello's GPU buffers pass wgpu's binding size limit (see the write-up). Set
        // RENDER_NAIVE=1 to see the panic.
        println!("  (not rendered: the scene holds all {lines} lines)");
    }

    // A keystroke: one character into the first (large) text node, near the middle of the
    // buffer. The DOM API takes the whole new string; there is no splice.
    let first_text = doc.get_node(pre).expect("node").children[0];
    let mut content = doc
        .get_node(first_text)
        .and_then(|n| n.text_data())
        .expect("text node")
        .content
        .to_string();
    let at = content.len() - 30;
    let (mut set, mut resolve, mut paint, mut total) =
        (Samples::new(), Samples::new(), Samples::new(), Samples::new());
    for _ in 0..keys {
        content.insert(at, 'x');
        let start = Instant::now();
        set.time(|| doc.mutate().set_node_text(first_text, &content));
        resolve.time(|| doc.resolve(0.0));
        paint.time(|| {
            scene.reset();
            paint_into(&mut doc, &mut scene, WIDTH, HEIGHT);
        });
        total.push(start.elapsed());
    }
    set.report("  keystroke: set_node_text (whole string)");
    resolve.report("  keystroke: resolve (restyle + relayout)");
    paint.report("  keystroke: paint to vello scene");
    total.report("  keystroke: total");
}

// ----- B: virtualised leaf under Blitz ------------------------------------------------------

const LEAF_HTML: &str = r#"<!doctype html>
<html><head><style>
  html, body { margin: 0; height: 100%; }
  body { display: flex; flex-direction: column; font: 13px Helvetica, sans-serif; }
  #buf { flex: 1; min-height: 0; width: 100%; display: block; }
  #modeline { height: 18px; padding: 2px 8px; background: #dcdce4; border-top: 1px solid #99a; }
</style></head>
<body><canvas id="buf"></canvas><div id="modeline">buffer.rs</div></body></html>"#;

/// Everything one keystroke run needs.
struct Fixture {
    doc: BaseDocument,
    state: Rc<RefCell<LeafState>>,
    node: NodeId,
    scene: vello::Scene,
    mid: usize,
}

impl Fixture {
    fn paint(&mut self) {
        self.scene.reset();
        if self.state.borrow().overlay {
            paint_with_overlay(
                &mut self.doc,
                &mut self.scene,
                WIDTH,
                HEIGHT,
                self.node,
                &self.state,
            );
        } else {
            paint_into(&mut self.doc, &mut self.scene, WIDTH, HEIGHT);
        }
    }

    /// `keys` keystrokes, each: edit the rope (and whatever `also` does to the document),
    /// resolve, paint. Reports the phases and the total.
    fn keystrokes(
        &mut self,
        title: &str,
        keys: usize,
        text: &str,
        mut also: impl FnMut(&mut BaseDocument, &Rc<RefCell<LeafState>>, usize),
    ) {
        let (mut edit, mut resolve, mut paint, mut total) =
            (Samples::new(), Samples::new(), Samples::new(), Samples::new());
        self.state.borrow_mut().painter.shaped = 0;
        for i in 0..keys {
            let start = Instant::now();
            edit.time(|| {
                {
                    let mut s = self.state.borrow_mut();
                    let pos = key_position(&s.leaf, self.mid, i);
                    s.leaf.insert(pos, text);
                    s.cursor = Some(pos + 1);
                }
                also(&mut self.doc, &self.state, i);
            });
            resolve.time(|| self.doc.resolve(0.0));
            paint.time(|| self.paint());
            total.push(start.elapsed());
        }
        println!(
            "  -- {title} ({:.2} lines shaped per key) --",
            self.state.borrow().painter.shaped as f64 / keys as f64
        );
        edit.report("    edit (rope insert, span shift, DOM mutation if any)");
        resolve.report("    doc.resolve()");
        paint.report("    paint whole document to vello scene");
        total.report("    total");
    }
}

fn leaf_under_blitz(lines: usize, keys: usize) {
    println!("\n== B. virtualised leaf: {lines} lines in a rope, one <canvas> box under Blitz ==");
    let text = generate_text(lines);
    println!("  text: {:.2} MB", text.len() as f64 / 1e6);

    let start = Instant::now();
    let mut leaf = TextLeaf::new(&text);
    let mid = lines / 2;
    add_demo_spans(&mut leaf, mid + 2);
    let state = LeafState::new(leaf, FONT_SIZE);
    println!("  build rope + spans + painter {:>7.2} ms", ms(start.elapsed()));

    let start = Instant::now();
    let mut doc: BaseDocument = document(LEAF_HTML, WIDTH, HEIGHT).into();
    let node = attach_leaf(&mut doc, "buf", &state);
    let modeline = doc.get_element_by_id("modeline").expect("modeline");
    let modeline_text = doc.get_node(modeline).expect("node").children[0];
    println!("  parse + attach leaf        {:>9.2} ms", ms(start.elapsed()));
    let start = Instant::now();
    doc.resolve(0.0);
    println!("  first resolve (style+layout) {:>7.2} ms", ms(start.elapsed()));

    let cursor = {
        let mut s = state.borrow_mut();
        s.first_line = mid;
        let pos = s.leaf.rope.line_to_char(mid + 10) + 20;
        s.cursor = Some(pos);
        pos
    };
    let mut fx = Fixture {
        doc,
        state: state.clone(),
        node,
        scene: vello::Scene::new(),
        mid,
    };
    let start = Instant::now();
    fx.paint();
    println!("  first paint to vello scene {:>9.2} ms", ms(start.elapsed()));
    let rect = fx.doc.get_client_bounding_rect(node).expect("rect");
    {
        let s = state.borrow();
        println!(
            "  leaf box {:.0} x {:.0} at ({:.0}, {:.0}); {} lines in view; {} lines shaped",
            rect.width,
            rect.height,
            rect.x,
            rect.y,
            s.view().lines,
            s.painter.shaped
        );
    }
    render_png(&fx.scene, "leaf-under-blitz.png");

    // Hit testing: the engine maps the point to the leaf node, the leaf maps it to an offset.
    // And back: offset to a rectangle in window coordinates.
    {
        let mut s = state.borrow_mut();
        let s = &mut *s;
        let view = s.view();
        let caret = s.painter.caret_rect(&s.leaf, view, cursor).expect("caret in view");
        let (px, py) = (
            rect.x as f32 + caret.x0 as f32 + 1.0,
            rect.y as f32 + caret.center().y as f32,
        );
        let hit = fx.doc.hit(px, py).expect("hit");
        let offset = s.painter.hit(&s.leaf, view, hit.x, hit.y);
        println!(
            "  caret for offset {cursor} is at window ({px:.1}, {py:.1}); hit there -> node {} \
             (leaf is {}), local ({:.1}, {:.1}) -> offset {offset}",
            hit.node_id, node, hit.x, hit.y
        );
        assert_eq!(hit.node_id, node);
        assert_eq!(offset, cursor);
    }

    let set_modeline = |doc: &mut BaseDocument, _: &Rc<RefCell<LeafState>>, i: usize| {
        doc.mutate()
            .set_node_text(modeline_text, &format!("buffer.rs  col {}", 20 + i % 40));
    };

    println!("  [leaf painted by the Blitz widget, through anyrender]");
    fx.keystrokes("key: one character, engine untouched", keys, "x", |_, _, _| {});
    fx.keystrokes(
        "key: one character, and the mode line's DOM text changes",
        keys,
        "y",
        set_modeline,
    );
    render_png(&fx.scene, "leaf-under-blitz-after-keys.png");

    println!("  [leaf painted by edom over the engine's output, cached vello fragments]");
    state.borrow_mut().overlay = true;
    fx.paint();
    fx.keystrokes("key: one character, engine untouched", keys, "x", |_, _, _| {});
    fx.keystrokes(
        "key: one character, and the mode line's DOM text changes",
        keys,
        "y",
        set_modeline,
    );
    render_png(&fx.scene, "leaf-overlay-after-keys.png");

    // Scrolling by a line: only the leaf's view state changes.
    let mut scroll = Samples::new();
    for _ in 0..keys.min(500) {
        scroll.time(|| {
            state.borrow_mut().first_line += 1;
            fx.doc.resolve(0.0);
            fx.paint();
        });
    }
    scroll.report("  scroll one line: resolve + paint (1 new line shaped)");

    // What the engine alone costs per frame here: the document with an empty leaf.
    let mut engine_only = Samples::new();
    for _ in 0..keys.min(500) {
        engine_only.time(|| {
            fx.doc.resolve(0.0);
            fx.scene.reset();
            paint_into(&mut fx.doc, &mut fx.scene, WIDTH, HEIGHT);
        });
    }
    engine_only.report("  engine only: resolve + paint, leaf drawing nothing");
}

// ----- C: in between ------------------------------------------------------------------------

const BETWEEN_HTML: &str = r#"<!doctype html>
<html><head><style>
  body { margin: 0; padding: 24px; font: 15px Helvetica, sans-serif; color: #222; background: #fbfbf8; }
  h1 { font-size: 26px; margin: 0 0 10px 0; }
  p { margin: 0 0 12px 0; line-height: 1.4; }
  .code { border: 1px solid #b8b8c8; border-radius: 6px; background: #f1f1f6; padding: 10px; margin-bottom: 12px; }
  #block { display: block; width: 100%; }
  img { vertical-align: middle; width: 24px; height: 24px; background: #c66; }
</style></head>
<body>
  <h1 id="h">A document with an editable code block</h1>
  <p id="p1">A paragraph of ordinary text with an inline image <img id="img"> in it and a
  <a href="https://example.org/">link</a>. The block below is one text leaf: a rope with style
  spans, laid out and drawn by edom, in a box whose height the engine gets from CSS.</p>
  <div class="code"><canvas id="block"></canvas></div>
  <p id="p2">The paragraph after the block. It moves down when a line is added above.</p>
</body></html>"#;

fn between(keys: usize) {
    println!("\n== C. in between: heading + paragraph + editable block (40-line leaf) + paragraph ==");
    let mut leaf = TextLeaf::new(&generate_text(40));
    add_demo_spans(&mut leaf, 2);
    let state = LeafState::new(leaf, FONT_SIZE);
    let mut doc: BaseDocument = document(BETWEEN_HTML, WIDTH, HEIGHT).into();
    let block = attach_leaf(&mut doc, "block", &state);
    let p2 = doc.get_element_by_id("p2").expect("p2");
    let height = state.borrow().flow_height();
    doc.mutate()
        .set_style_property(block, "height", &format!("{height}px"));
    let start = Instant::now();
    doc.resolve(0.0);
    println!("  first resolve (style+layout) {:>7.2} ms", ms(start.elapsed()));
    let mut fx = Fixture {
        doc,
        state: state.clone(),
        node: block,
        scene: vello::Scene::new(),
        // `key_position` types on lines `mid + 5 ..`; keep them inside the 40-line block.
        mid: 0,
    };
    let cursor = state.borrow().leaf.rope.line_to_char(5) + 12;
    state.borrow_mut().cursor = Some(cursor);
    fx.paint();
    render_png(&fx.scene, "between.png");
    let r = fx.doc.get_client_bounding_rect(block).expect("rect");
    println!(
        "  block box {:.0} x {:.0} at ({:.0}, {:.0}); #p2 at y {:.1}",
        r.width,
        r.height,
        r.x,
        r.y,
        fx.doc.get_client_bounding_rect(p2).expect("rect").y
    );

    // `key_position` cycles through 50 lines; the block has 40, so use fewer keys per line
    // by typing on lines 5..35 only.
    let type_in_block = |fx: &mut Fixture, title: &str, keys: usize| {
        let (mut resolve, mut paint, mut total) = (Samples::new(), Samples::new(), Samples::new());
        for i in 0..keys {
            let start = Instant::now();
            {
                let mut s = fx.state.borrow_mut();
                let line = 5 + (i / 40) % 30;
                let pos = s.leaf.rope.line_to_char(line) + 12 + i % 40;
                s.leaf.insert(pos, "x");
                s.cursor = Some(pos + 1);
            }
            resolve.time(|| fx.doc.resolve(0.0));
            paint.time(|| fx.paint());
            total.push(start.elapsed());
        }
        println!("  -- {title} --");
        resolve.report("    doc.resolve() with nothing dirty");
        paint.report("    paint whole document to vello scene");
        total.report("    total (edit + resolve + paint)");
    };
    type_in_block(&mut fx, "key: one character in the block [widget paint]", keys);
    state.borrow_mut().overlay = true;
    fx.paint();
    type_in_block(&mut fx, "key: one character in the block [overlay paint]", keys);

    // A newline keystroke: the block grows by a line, so its CSS height changes and the
    // engine has to restyle that element and relayout what follows.
    let (mut resolve, mut paint, mut total) = (Samples::new(), Samples::new(), Samples::new());
    let before = fx.doc.get_client_bounding_rect(p2).expect("rect").y;
    let newlines = keys.min(200);
    for i in 0..newlines {
        let start = Instant::now();
        let height = {
            let mut s = state.borrow_mut();
            let pos = s.leaf.rope.line_to_char(5 + i) + 12;
            s.leaf.insert(pos, "\n");
            s.cursor = Some(pos + 1);
            s.flow_height()
        };
        fx.doc
            .mutate()
            .set_style_property(block, "height", &format!("{height}px"));
        resolve.time(|| fx.doc.resolve(0.0));
        paint.time(|| fx.paint());
        total.push(start.elapsed());
    }
    let after = fx.doc.get_client_bounding_rect(p2).expect("rect").y;
    let line_h = f64::from(state.borrow().painter.metrics().line_h);
    println!(
        "  -- key: a newline in the block [overlay paint] (#p2 moved {:.1} px = {:.2} lines per key) --",
        after - before,
        (after - before) / line_h / newlines as f64
    );
    assert!((after - before - line_h * newlines as f64).abs() < 1.0);
    resolve.report("    doc.resolve() (restyle block, relayout)");
    paint.report("    paint whole document to vello scene");
    total.report("    total (edit + set height + resolve + paint)");
}

// ----- D: the leaf with no document ---------------------------------------------------------

fn direct(lines: usize, keys: usize) {
    println!("\n== D. baseline: the same leaf painted straight into a vello scene, no document ==");
    let mut leaf = TextLeaf::new(&generate_text(lines));
    let mid = lines / 2;
    add_demo_spans(&mut leaf, mid + 2);
    let mut painter = LeafPainter::new(FONT_SIZE, [0x20, 0x20, 0x20, 0xff]);
    let view = View {
        first_line: mid,
        lines: 60,
    };
    let mut scene = vello::Scene::new();
    for fragments in [false, true] {
        let (mut edit, mut paint, mut total) = (Samples::new(), Samples::new(), Samples::new());
        for i in 0..keys + 1 {
            let start = Instant::now();
            let pos = key_position(&leaf, mid, i);
            let e = Instant::now();
            leaf.insert(pos, "x");
            let e = e.elapsed();
            let p = Instant::now();
            scene.reset();
            if fragments {
                painter.paint_vello(&leaf, &mut scene, Affine::IDENTITY, view, Some(pos + 1));
            } else {
                painter.paint(
                    &leaf,
                    &mut VelloScenePainter::new(&mut scene),
                    Affine::IDENTITY,
                    view,
                    Some(pos + 1),
                );
            }
            // The first frame of each mode fills the cache; leave it out.
            if i > 0 {
                edit.push(e);
                paint.push(p.elapsed());
                total.push(start.elapsed());
            }
        }
        println!(
            "  -- 60 lines in view, 1 line shaped per key, {} --",
            if fragments {
                "cached per-line vello fragments (as shell/src/text.rs)"
            } else {
                "every glyph run encoded again each frame"
            }
        );
        edit.report("    rope insert + span shift");
        paint.report("    paint to vello scene");
        total.report("    total");
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let which = args.first().map_or("all", String::as_str);
    let arg = |name: &str, default: usize| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .and_then(|v| v.parse().ok())
            .unwrap_or(default)
    };
    let lines = arg("--lines", 100_000);
    let keys = arg("--keys", 2000);
    println!(
        "buffer_bench {which}: lines {lines}, keys {keys}, {} build, load average {} at start",
        if cfg!(debug_assertions) { "debug" } else { "release" },
        load_average()
    );
    if matches!(which, "naive" | "all") {
        for n in [1_000, 10_000, lines] {
            if n <= lines {
                naive(n, if n >= 50_000 { 5 } else { 20 });
            }
        }
    }
    if matches!(which, "leaf" | "all") {
        leaf_under_blitz(lines, keys);
    }
    if matches!(which, "between" | "all") {
        between(keys);
    }
    if matches!(which, "direct" | "all") {
        direct(lines, keys);
    }
    println!("load average {} at end", load_average());
}
