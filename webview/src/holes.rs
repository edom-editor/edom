//! What is left of a view with holes in it (spec/engine/faces-themes.md#R89).

/// The rectangles (x, y, width, height) that cover a view of `size` but for `holes`,
/// without overlapping.
pub(crate) fn around(size: [f64; 2], holes: &[[f64; 4]]) -> Vec<[f64; 4]> {
    let mut parts = vec![[0.0, 0.0, size[0], size[1]]];
    for hole in holes {
        parts = parts.into_iter().flat_map(|p| without(p, *hole)).collect();
    }
    parts
}

/// `part` without `hole`: the bands above and below it, and what is beside it.
fn without(part: [f64; 4], hole: [f64; 4]) -> Vec<[f64; 4]> {
    let [x0, y0] = [part[0], part[1]];
    let [x1, y1] = [x0 + part[2], y0 + part[3]];
    let [hx0, hy0] = [hole[0].clamp(x0, x1), hole[1].clamp(y0, y1)];
    let hx1 = (hole[0] + hole[2]).clamp(x0, x1);
    let hy1 = (hole[1] + hole[3]).clamp(y0, y1);
    if hx0 >= hx1 || hy0 >= hy1 {
        return vec![part];
    }
    [
        [x0, y0, x1 - x0, hy0 - y0],
        [x0, hy1, x1 - x0, y1 - hy1],
        [x0, hy0, hx0 - x0, hy1 - hy0],
        [hx1, hy0, x1 - hx1, hy1 - hy0],
    ]
    .into_iter()
    .filter(|r| r[2] > 0.0 && r[3] > 0.0)
    .collect()
}

#[cfg(test)]
mod tests {
    use super::around;

    // spec: engine/faces-themes#R89
    #[test]
    fn the_parts_cover_all_but_the_holes_once() {
        let size = [40.0, 30.0];
        let cases: [&[[f64; 4]]; 5] = [
            &[],
            &[[10.0, 5.0, 20.0, 10.0]],
            &[[-5.0, 20.0, 60.0, 20.0]],
            &[[10.0, 5.0, 20.0, 10.0], [15.0, 10.0, 25.0, 20.0]],
            &[[50.0, 5.0, 20.0, 10.0]],
        ];
        let within = |r: &[f64; 4], x: f64, y: f64| {
            x >= r[0] && x < r[0] + r[2] && y >= r[1] && y < r[1] + r[3]
        };
        for holes in cases {
            let parts = around(size, holes);
            for x in 0..40 {
                for y in 0..30 {
                    let (x, y) = (f64::from(x) + 0.5, f64::from(y) + 0.5);
                    let shown = parts.iter().filter(|p| within(p, x, y)).count();
                    let hole = holes.iter().any(|h| within(h, x, y));
                    assert_eq!(shown, usize::from(!hole), "{holes:?} at {x},{y}");
                }
            }
        }
    }
}
