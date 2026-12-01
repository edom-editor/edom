//! Option 2 demo: an HTML + CSS document through blitz-html, blitz-dom (Stylo + Taffy + Parley)
//! and blitz-paint into a `vello::Scene`, rendered offscreen to `out/blitz-demo.png`.
//!
//! Also exercises the things edom needs from a DOM: hit testing, node rectangles, and a
//! mutation followed by an incremental resolve.

use std::path::Path;
use std::time::Instant;

use style_spike::blitz_support::{document, paint};
use style_spike::gpu::Gpu;
use style_spike::stats::ms;
use style_spike::DEMO_HTML;
use vello::peniko::Color;

fn main() {
    let (width, height) = (800u32, 420u32);

    let start = Instant::now();
    let mut doc = document(DEMO_HTML, width, height);
    let parse = start.elapsed();
    let start = Instant::now();
    doc.resolve(0.0);
    let resolve = start.elapsed();
    let start = Instant::now();
    let scene = paint(&mut doc, width, height);
    let paint_time = start.elapsed();
    println!(
        "parse {:.2} ms, first resolve (style + layout) {:.2} ms, paint to vello scene {:.2} ms",
        ms(parse),
        ms(resolve),
        ms(paint_time)
    );

    // Node rectangles: the reverse mapping (node to box).
    for id in ["title", "para", "link", "bold", "card1", "card2", "card3", "outer", "inner"] {
        let node = doc.get_element_by_id(id).expect("id");
        let r = doc.get_client_bounding_rect(node).expect("rect");
        println!(
            "  #{id:<6} node {:>6}  x {:>6.1} y {:>6.1} w {:>6.1} h {:>6.1}",
            node.to_string(),
            r.x,
            r.y,
            r.width,
            r.height
        );
    }

    // Hit testing: point to node, and point to (inline root, byte offset).
    let link = doc.get_element_by_id("link").expect("link");
    let r = doc.get_client_bounding_rect(link).expect("rect");
    let (x, y) = ((r.x + r.width / 2.0) as f32, (r.y + r.height / 2.0) as f32);
    let hit = doc.hit(x, y).expect("hit");
    println!(
        "hit({x:.0}, {y:.0}) -> node {} (link is {}), text position {:?}",
        hit.node_id,
        link,
        doc.find_text_position(x, y)
            ,
    );

    // A mutation through the DOM API, then an incremental resolve.
    let title = doc.get_element_by_id("title").expect("title");
    let title_text = doc.get_node(title).expect("node").children[0];
    let card2 = doc.get_element_by_id("card2").expect("card2");
    let before = doc.get_client_bounding_rect(card2).expect("rect").y;
    let start = Instant::now();
    {
        let mut m = doc.mutate();
        m.set_node_text(title_text, "Styled tree spike (mutated through DocumentMutator)");
        m.set_style_property(title, "font-size", "40px");
    }
    doc.resolve(0.0);
    let incremental = start.elapsed();
    let after = doc.get_client_bounding_rect(card2).expect("rect").y;
    println!(
        "mutation + incremental resolve {:.2} ms; #card2 moved from y {before:.1} to y {after:.1}",
        ms(incremental)
    );
    assert!(after > before, "the heading grew, so the row must move down");
    let scene_after = paint(&mut doc, width, height);

    let Some(mut gpu) = Gpu::new() else {
        println!("no GPU adapter: skipping the render");
        return;
    };
    println!("adapter: {}", gpu.adapter_name());
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("out");
    for (name, scene) in [("blitz-demo.png", &scene), ("blitz-demo-mutated.png", &scene_after)] {
        let frame = gpu.render(scene, Color::WHITE, width, height);
        frame.write_png(&out.join(name));
        println!(
            "wrote out/{name}: {} non-background pixels, vello submit {:.2} ms, gpu + readback {:.2} ms",
            frame.non_background_pixels(),
            ms(frame.submit),
            ms(frame.gpu_and_readback)
        );
    }
}
