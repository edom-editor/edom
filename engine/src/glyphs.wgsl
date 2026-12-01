// Buffer text: one quad per glyph sampling its coverage from the atlas, and filled
// rectangles (cursors, underlines), in paint order over what vello drew. See
// engine/src/glyphs.rs and docs/design/decisions/engine.md (EN-0021).

struct Frame {
    // width, height in pixels
    size: vec4<f32>,
};

struct Quad {
    // x0, y0, x1, y1 in frame pixels. A glyph's is its slot, on whole pixels.
    rect: vec4<f32>,
    // Atlas position of the slot's top-left pixel, x | y << 16.
    uv: u32,
    // RGBA8, red in the low byte.
    color: u32,
    // The clip's index in the low 30 bits; the top two: 0 a glyph in the colour, 1 a filled
    // rectangle, 2 a glyph of a colour font in its own colours.
    kind_clip: u32,
    unused: u32,
};

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<storage, read> quads: array<Quad>;
@group(0) @binding(2) var<storage, read> clips: array<vec4<f32>>;
@group(0) @binding(3) var atlas: texture_2d<f32>;

struct Varyings {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) index: u32,
};

const CLIP: u32 = 0x3FFFFFFFu;
const RECT: u32 = 1u;
const COLOR: u32 = 2u;

@vertex
fn vs(@builtin(vertex_index) vertex: u32, @builtin(instance_index) index: u32) -> Varyings {
    let quad = quads[index];
    let clip = clips[quad.kind_clip & CLIP];
    let corner = vec2<f32>(f32(vertex & 1u), f32((vertex >> 1u) & 1u));
    // Whole pixels: those the rectangle touches, inside those the clip touches.
    let lo = max(floor(quad.rect.xy), floor(clip.xy));
    let hi = max(lo, min(ceil(quad.rect.zw), ceil(clip.zw)));
    let pixel = mix(lo, hi, corner);
    let size = frame.size.xy;
    var out: Varyings;
    out.position = vec4<f32>(pixel.x / size.x * 2.0 - 1.0, 1.0 - pixel.y / size.y * 2.0, 0.0, 1.0);
    out.index = index;
    return out;
}

// How much of the pixel centred at `p` the rectangle `r` covers: vello's area coverage of
// an axis-aligned rectangle.
fn cover(r: vec4<f32>, p: vec2<f32>) -> f32 {
    let span = clamp(min(p + 0.5, r.zw) - max(p - 0.5, r.xy), vec2<f32>(0.0), vec2<f32>(1.0));
    return span.x * span.y;
}

@fragment
fn fs(in: Varyings) -> @location(0) vec4<f32> {
    let quad = quads[in.index];
    let p = in.position.xy;
    var coverage = cover(clips[quad.kind_clip & CLIP], p);
    let kind = quad.kind_clip >> 30u;
    var ink = unpack4x8unorm(quad.color);
    if kind == RECT {
        coverage *= cover(quad.rect, p);
    } else {
        let local = vec2<i32>(floor(p - quad.rect.xy));
        let origin = vec2<i32>(i32(quad.uv & 0xFFFFu), i32(quad.uv >> 16u));
        let texel = textureLoad(atlas, origin + local, 0);
        coverage *= texel.a;
        if kind == COLOR {
            // vello's colours are not premultiplied (as the terminal grid reads them).
            ink = vec4<f32>(texel.rgb, 1.0);
        }
    }
    let alpha = ink.a * coverage;
    if alpha <= 0.0 {
        discard;
    }
    return vec4<f32>(ink.rgb, alpha);
}
