//! Box-drawing and block-element characters (U+2500 to U+259F) drawn as geometry.
//!
//! A font's glyphs for these rarely fill their cell exactly, so lines drawn from them leave
//! gaps between rows or columns. Here each one is drawn from the cell's own size, with every
//! line that reaches an edge reaching it at full coverage and at the same place in every
//! cell, so neighbouring cells join. They are drawn once into the glyph atlas, in white,
//! and tinted like any glyph.

use vello::kurbo::{Affine, BezPath, Line, Point, Rect, Shape, Stroke};
use vello::peniko::{Color, Fill};
use vello::Scene;

/// Whether `ch` is drawn here rather than taken from a font.
pub(crate) fn is_sprite(ch: char) -> bool {
    matches!(u32::from(ch), 0x2500..=0x259F)
}

/// Weights of the four arms of the box-drawing characters U+2500 to U+254B and U+2550 to
/// U+256C, as up, right, down, left: 0 none, 1 light, 2 heavy, 3 double. Dashed lines
/// (U+2504 to U+250B) are drawn separately and have zeroes here.
const ARMS: [&str; 0x6D] = [
    // 2500
    "0101", "0202", "1010", "2020", "0000", "0000", "0000", "0000", // 2500-2507
    "0000", "0000", "0000", "0000", "0110", "0210", "0120", "0220", // 2508-250F
    "0011", "0012", "0021", "0022", "1100", "1200", "2100", "2200", // 2510-2517
    "1001", "1002", "2001", "2002", "1110", "1210", "2110", "1120", // 2518-251F
    "2120", "2210", "1220", "2220", "1011", "1012", "2011", "1021", // 2520-2527
    "2021", "2012", "1022", "2022", "0111", "0112", "0211", "0212", // 2528-252F
    "0121", "0122", "0221", "0222", "1101", "1102", "1201", "1202", // 2530-2537
    "2101", "2102", "2201", "2202", "1111", "1112", "1211", "1212", // 2538-253F
    "2111", "1121", "2121", "2112", "2211", "1122", "1221", "2212", // 2540-2547
    "1222", "2122", "2221", "2222", "0000", "0000", "0000", "0000", // 2548-254F
    "0303", "3030", "0310", "0130", "0330", "0013", "0031", "0033", // 2550-2557
    "1300", "3100", "3300", "1003", "3001", "3003", "1310", "3130", // 2558-255F
    "3330", "1013", "3031", "3033", "0313", "0131", "0333", "1303", // 2560-2567
    "3101", "3303", "1313", "3131", "3333", // 2568-256C
];

/// The cell's geometry for one sprite.
struct Cell {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    /// Thickness of a light line in whole pixels.
    light: f64,
}

impl Cell {
    fn thickness(&self, weight: u8) -> f64 {
        match weight {
            2 => self.light * 2.0,
            _ => self.light,
        }
    }

    /// Left (or top) edge of a vertical (or horizontal) line of thickness `t` centred in a
    /// cell `size` wide, on a whole pixel so that it is the same in every cell.
    fn centred(size: f64, t: f64) -> f64 {
        ((size - t) / 2.0).floor()
    }

    fn rect(&self, scene: &mut Scene, x0: f64, y0: f64, x1: f64, y1: f64, alpha: f32) {
        let rect = Rect::new(self.x + x0, self.y + y0, self.x + x1, self.y + y1);
        scene.fill(
            Fill::NonZero,
            Affine::IDENTITY,
            Color::new([1.0, 1.0, 1.0, alpha]),
            None,
            &rect,
        );
    }

    fn stroke(&self, scene: &mut Scene, path: &BezPath) {
        let moved = Affine::translate((self.x, self.y)) * path.clone();
        scene.stroke(
            &Stroke::new(self.light),
            Affine::IDENTITY,
            Color::WHITE,
            None,
            &moved,
        );
    }
}

/// Draw `ch` in white into the cell at (`x`, `y`) of `w` by `h` pixels; `span` is how many
/// cells wide the slot is (box characters take one). `light` is the thickness of a light
/// line.
pub(crate) fn draw(scene: &mut Scene, ch: char, x: f64, y: f64, w: f64, h: f64, light: f64) {
    let cell = Cell {
        x,
        y,
        w,
        h,
        light: light.max(1.0),
    };
    let code = u32::from(ch);
    match code {
        0x2500..=0x254B | 0x2550..=0x256C if arms(code).is_some() => {
            let arms = arms(code).expect("checked");
            lines(scene, &cell, arms);
        }
        0x2504..=0x250B | 0x254C..=0x254F => dashes(scene, &cell, code),
        0x256D..=0x2570 => arc(scene, &cell, code),
        0x2571..=0x2573 => diagonal(scene, &cell, code),
        0x2574..=0x257F => {
            // Half lines: (up, right, down, left).
            let arms: [u8; 4] = match code {
                0x2574 => [0, 0, 0, 1],
                0x2575 => [1, 0, 0, 0],
                0x2576 => [0, 1, 0, 0],
                0x2577 => [0, 0, 1, 0],
                0x2578 => [0, 0, 0, 2],
                0x2579 => [2, 0, 0, 0],
                0x257A => [0, 2, 0, 0],
                0x257B => [0, 0, 2, 0],
                0x257C => [0, 2, 0, 1],
                0x257D => [1, 0, 2, 0],
                0x257E => [0, 1, 0, 2],
                _ => [2, 0, 1, 0],
            };
            lines(scene, &cell, arms);
        }
        0x2580..=0x259F => block(scene, &cell, code),
        _ => {}
    }
}

fn arms(code: u32) -> Option<[u8; 4]> {
    let entry = ARMS.get((code - 0x2500) as usize)?;
    let digits: Vec<u8> = entry.bytes().map(|b| b - b'0').collect();
    let arms = [digits[0], digits[1], digits[2], digits[3]];
    (arms != [0; 4]).then_some(arms)
}

/// Lines from the centre to the edges of the cell, one per arm with a weight.
fn lines(scene: &mut Scene, cell: &Cell, [up, right, down, left]: [u8; 4]) {
    let (w, h) = (cell.w, cell.h);
    // Where the arms meet: horizontal arms reach across the vertical line, and the other
    // way round, so that a corner or a tee is filled.
    let vertical_t = cell.thickness(up.max(down));
    let horizontal_t = cell.thickness(left.max(right));
    let vx = Cell::centred(w, vertical_t);
    let hy = Cell::centred(h, horizontal_t);
    let has_vertical = up > 0 || down > 0;
    let has_horizontal = left > 0 || right > 0;
    let gap = cell.light;
    let arm = |scene: &mut Scene, weight: u8, horizontal: bool, toward_end: bool| {
        if weight == 0 {
            return;
        }
        let t = cell.thickness(weight);
        // The extent along the arm: from the far side of the crossing line to the edge.
        let (size, cross_at, cross_t, has_cross) = match horizontal {
            true => (w, vx, vertical_t, has_vertical),
            false => (h, hy, horizontal_t, has_horizontal),
        };
        let mid = Cell::centred(size, t);
        let (from, to) = match (toward_end, has_cross) {
            (true, true) => (cross_at, size),
            (true, false) => (mid, size),
            (false, true) => (0.0, cross_at + cross_t),
            (false, false) => (0.0, mid + t),
        };
        let other = match horizontal {
            true => h,
            false => w,
        };
        let offsets: &[f64] = match weight {
            3 => &[-gap, gap],
            _ => &[0.0],
        };
        for offset in offsets {
            let across = Cell::centred(other, t) + offset;
            match horizontal {
                true => cell.rect(scene, from, across, to, across + t, 1.0),
                false => cell.rect(scene, across, from, across + t, to, 1.0),
            }
        }
    };
    arm(scene, right, true, true);
    arm(scene, left, true, false);
    arm(scene, down, false, true);
    arm(scene, up, false, false);
}

fn dashes(scene: &mut Scene, cell: &Cell, code: u32) {
    // (segments, heavy, horizontal)
    let (segments, heavy, horizontal) = match code {
        0x2504 => (3, false, true),
        0x2505 => (3, true, true),
        0x2506 => (3, false, false),
        0x2507 => (3, true, false),
        0x2508 => (4, false, true),
        0x2509 => (4, true, true),
        0x250A => (4, false, false),
        0x250B => (4, true, false),
        0x254C => (2, false, true),
        0x254D => (2, true, true),
        0x254E => (2, false, false),
        _ => (2, true, false),
    };
    let t = cell.thickness(if heavy { 2 } else { 1 });
    let (along, across) = match horizontal {
        true => (cell.w, cell.h),
        false => (cell.h, cell.w),
    };
    let segment = along / f64::from(segments);
    let gap = (segment * 0.3).round().max(1.0);
    let at = Cell::centred(across, t);
    for i in 0..segments {
        let from = (f64::from(i) * segment + gap / 2.0).round();
        let to = (f64::from(i + 1) * segment - gap / 2.0).round();
        match horizontal {
            true => cell.rect(scene, from, at, to, at + t, 1.0),
            false => cell.rect(scene, at, from, at + t, to, 1.0),
        }
    }
}

fn arc(scene: &mut Scene, cell: &Cell, code: u32) {
    let t = cell.light;
    let cx = Cell::centred(cell.w, t) + t / 2.0;
    let cy = Cell::centred(cell.h, t) + t / 2.0;
    let r = (cell.w.min(cell.h) / 2.0)
        .min(cx)
        .min(cell.w - cx)
        .min(cy)
        .min(cell.h - cy);
    // From the vertical edge's end to the horizontal edge's end, through the centre.
    let (vy, hx) = match code {
        0x256D => (cell.h, cell.w), // down and right
        0x256E => (cell.h, 0.0),    // down and left
        0x256F => (0.0, 0.0),       // up and left
        _ => (0.0, cell.w),         // up and right
    };
    let dy = if vy > cy { 1.0 } else { -1.0 };
    let dx = if hx > cx { 1.0 } else { -1.0 };
    let mut path = BezPath::new();
    path.move_to(Point::new(cx, vy));
    path.line_to(Point::new(cx, cy + dy * r));
    path.quad_to(Point::new(cx, cy), Point::new(cx + dx * r, cy));
    path.line_to(Point::new(hx, cy));
    cell.stroke(scene, &path);
}

fn diagonal(scene: &mut Scene, cell: &Cell, code: u32) {
    let (w, h) = (cell.w, cell.h);
    let mut path = BezPath::new();
    if code == 0x2571 || code == 0x2573 {
        path.extend(Line::new((w, 0.0), (0.0, h)).path_elements(0.1));
    }
    if code == 0x2572 || code == 0x2573 {
        path.extend(Line::new((0.0, 0.0), (w, h)).path_elements(0.1));
    }
    cell.stroke(scene, &path);
}

fn block(scene: &mut Scene, cell: &Cell, code: u32) {
    let (w, h) = (cell.w, cell.h);
    let eighth_h = |n: u32| (h * f64::from(n) / 8.0).round();
    let eighth_w = |n: u32| (w * f64::from(n) / 8.0).round();
    match code {
        0x2580 => cell.rect(scene, 0.0, 0.0, w, eighth_h(4), 1.0),
        0x2581..=0x2588 => {
            let n = code - 0x2580;
            cell.rect(scene, 0.0, h - eighth_h(n), w, h, 1.0);
        }
        0x2589..=0x258F => {
            let n = 8 - (code - 0x2588);
            cell.rect(scene, 0.0, 0.0, eighth_w(n), h, 1.0);
        }
        0x2590 => cell.rect(scene, eighth_w(4), 0.0, w, h, 1.0),
        0x2591..=0x2593 => {
            let alpha = (code - 0x2590) as f32 * 0.25;
            cell.rect(scene, 0.0, 0.0, w, h, alpha);
        }
        0x2594 => cell.rect(scene, 0.0, 0.0, w, eighth_h(1), 1.0),
        0x2595 => cell.rect(scene, w - eighth_w(1), 0.0, w, h, 1.0),
        _ => {
            // Quadrants, as upper left, upper right, lower left, lower right.
            let quadrants: [bool; 4] = match code {
                0x2596 => [false, false, true, false],
                0x2597 => [false, false, false, true],
                0x2598 => [true, false, false, false],
                0x2599 => [true, false, true, true],
                0x259A => [true, false, false, true],
                0x259B => [true, true, true, false],
                0x259C => [true, true, false, true],
                0x259D => [false, true, false, false],
                0x259E => [false, true, true, false],
                _ => [false, true, true, true],
            };
            let (mx, my) = (eighth_w(4), eighth_h(4));
            let parts = [
                (0.0, 0.0, mx, my),
                (mx, 0.0, w, my),
                (0.0, my, mx, h),
                (mx, my, w, h),
            ];
            for (on, (x0, y0, x1, y1)) in quadrants.iter().zip(parts) {
                if *on {
                    cell.rect(scene, x0, y0, x1, y1, 1.0);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_arm_table_covers_the_ranges_it_claims() {
        assert_eq!(arms(0x2500), Some([0, 1, 0, 1]));
        assert_eq!(arms(0x253C), Some([1, 1, 1, 1]));
        assert_eq!(arms(0x254B), Some([2, 2, 2, 2]));
        assert_eq!(arms(0x2504), None, "dashed: drawn as dashes");
        assert_eq!(arms(0x2554), Some([0, 3, 3, 0]), "╔");
        assert_eq!(arms(0x256C), Some([3, 3, 3, 3]));
        assert_eq!(arms(0x256D), None);
        for code in 0x2500..=0x259F {
            assert!(is_sprite(char::from_u32(code).unwrap()));
        }
    }
}
