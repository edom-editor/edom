// The terminal grid: one quad per cell, background, glyph, decorations and cursor in one
// fragment. See engine/src/termgrid.rs and docs/design/decisions/terminal.md (TERM-0015).
//
// The grid is drawn after vello's frame into the same texture, under whatever vello drew
// over the pane: vello left the pane's pixels transparent, and the blend puts this pass
// beneath what is there (src * (1 - dst.a) + dst * dst.a).

struct Pane {
    // origin.x, origin.y (frame pixels, whole), cell width, cell height (whole pixels)
    origin_cell: vec4<f32>,
    // frame width, frame height, underline top, line thickness
    frame_deco: vec4<f32>,
    // strikethrough top, curly amplitude, cursor bar width, unused
    deco: vec4<f32>,
    // columns, rows, the slot that screen row 0 is in, unused
    grid: vec4<u32>,
    // cursor column, row, shape (0 none, 1 block, 2 bar, 3 underline, 4 hollow), width in cells
    cursor: vec4<u32>,
    cursor_color: vec4<f32>,
    cursor_text: vec4<f32>,
};

struct Cell {
    // Atlas position of the glyph's top-left pixel, x | y << 16; 0xFFFFFFFF: none.
    glyph: u32,
    // RGBA8, red in the low byte.
    fg: u32,
    bg: u32,
    // bit 0: colour glyph; bits 1-3: underline style; bit 4: strikethrough.
    flags: u32,
    underline: u32,
};

@group(0) @binding(0) var<uniform> pane: Pane;
@group(0) @binding(1) var<storage, read> cells: array<Cell>;
@group(0) @binding(2) var atlas: texture_2d<f32>;

struct Varyings {
    @builtin(position) position: vec4<f32>,
    // Position inside the cell, in pixels.
    @location(0) local: vec2<f32>,
    @location(1) @interpolate(flat) index: u32,
    // Column and screen row.
    @location(2) @interpolate(flat) place: vec2<u32>,
};

const NO_GLYPH: u32 = 0xFFFFFFFFu;

@vertex
fn vs(@builtin(vertex_index) vertex: u32, @builtin(instance_index) index: u32) -> Varyings {
    let cols = pane.grid.x;
    let rows = pane.grid.y;
    let slot = index / cols;
    let col = index % cols;
    // Slots form a ring: screen row 0 is in slot `grid.z`, so a scroll moves the ring's
    // start and keeps the rows that stayed where they were in memory.
    let row = (slot + rows - pane.grid.z) % rows;
    let corner = vec2<f32>(f32(vertex & 1u), f32((vertex >> 1u) & 1u));
    let cell = pane.origin_cell.zw;
    let pixel = pane.origin_cell.xy + (vec2<f32>(f32(col), f32(row)) + corner) * cell;
    let frame = pane.frame_deco.xy;
    var out: Varyings;
    out.position = vec4<f32>(pixel.x / frame.x * 2.0 - 1.0, 1.0 - pixel.y / frame.y * 2.0, 0.0, 1.0);
    out.local = corner * cell;
    out.index = index;
    out.place = vec2<u32>(col, row);
    return out;
}

fn rgba(packed: u32) -> vec4<f32> {
    return unpack4x8unorm(packed);
}

// Coverage of the underline of `style` at `p` (cell pixels); `gx` is x across the pane.
fn underline(style: u32, p: vec2<f32>, gx: f32) -> f32 {
    let top = pane.frame_deco.z;
    let t = pane.frame_deco.w;
    let ch = pane.origin_cell.w;
    let inside = select(0.0, 1.0, p.y >= top && p.y < top + t);
    switch style {
        case 1u: { return inside; }
        case 2u: {
            let second = min(top + 2.0 * t, ch - t);
            return max(inside, select(0.0, 1.0, p.y >= second && p.y < second + t));
        }
        case 3u: {
            // A sine wave with one period per cell, so that it joins across cells.
            let amplitude = pane.deco.y;
            let centre = top + amplitude;
            let wave = centre - amplitude * cos(6.2831853 * p.x / pane.origin_cell.z);
            return clamp(t * 0.5 + 0.5 - abs(p.y - wave), 0.0, 1.0);
        }
        case 4u: {
            let on = (u32(floor(gx / t)) & 1u) == 0u;
            return select(0.0, inside, on);
        }
        case 5u: {
            let period = 5.0 * t;
            let on = (gx - floor(gx / period) * period) < 3.0 * t;
            return select(0.0, inside, on);
        }
        default: { return 0.0; }
    }
}

// The cell drawn on `background` with its glyph and decorations in `ink`.
fn draw(cell: Cell, p: vec2<f32>, gx: f32, background: vec3<f32>, ink: vec3<f32>, underline_ink: vec3<f32>) -> vec3<f32> {
    var color = background;
    if cell.glyph != NO_GLYPH {
        let size = vec2<i32>(pane.origin_cell.zw);
        let at = clamp(vec2<i32>(floor(p)), vec2<i32>(0), size - vec2<i32>(1));
        let origin = vec2<i32>(i32(cell.glyph & 0xFFFFu), i32(cell.glyph >> 16u));
        let texel = textureLoad(atlas, origin + at, 0);
        if (cell.flags & 1u) != 0u {
            color = mix(color, texel.rgb, texel.a);
        } else {
            color = mix(color, ink, texel.a);
        }
    }
    let style = (cell.flags >> 1u) & 7u;
    if style != 0u {
        color = mix(color, underline_ink, underline(style, p, gx));
    }
    if (cell.flags & 16u) != 0u {
        let top = pane.deco.x;
        let t = pane.frame_deco.w;
        color = mix(color, ink, select(0.0, 1.0, p.y >= top && p.y < top + t));
    }
    return color;
}

@fragment
fn fs(in: Varyings) -> @location(0) vec4<f32> {
    let cell = cells[in.index];
    let p = in.local;
    let cw = pane.origin_cell.z;
    let ch = pane.origin_cell.w;
    let gx = f32(in.place.x) * cw + p.x;
    let fg = rgba(cell.fg).rgb;
    let bg = rgba(cell.bg).rgb;
    let underline_ink = rgba(cell.underline).rgb;

    let cursor = pane.cursor;
    let on_cursor = cursor.z != 0u && in.place.y == cursor.y && in.place.x >= cursor.x
        && in.place.x < cursor.x + cursor.w;
    if on_cursor && cursor.z == 1u {
        let text = pane.cursor_text.rgb;
        return vec4<f32>(draw(cell, p, gx, pane.cursor_color.rgb, text, text), 1.0);
    }
    var color = draw(cell, p, gx, bg, fg, underline_ink);
    if on_cursor {
        // Position inside the cursor, which may be two cells wide.
        let cx = f32(in.place.x - cursor.x) * cw + p.x;
        let width = f32(cursor.w) * cw;
        let bar = pane.deco.z;
        var covered = false;
        switch cursor.z {
            case 2u: { covered = cx < bar; }
            case 3u: { covered = p.y >= ch - bar; }
            case 4u: {
                let line = max(1.0, floor(bar / 2.0));
                covered = cx < line || cx >= width - line || p.y < line || p.y >= ch - line;
            }
            default: {}
        }
        if covered {
            color = pane.cursor_color.rgb;
        }
    }
    return vec4<f32>(color, 1.0);
}
