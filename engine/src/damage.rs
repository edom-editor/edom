//! What changed on the frame since the last one, from what vello was asked to draw (EN-0022).
//!
//! vello draws a whole frame every time: with the text drawn from the glyph atlas
//! ([`crate::glyphs`]) that is still 2 to 3 ms of GPU time on an M1 Pro at 2400x1800 for a
//! frame of backgrounds, borders and mode lines, most of which did not change. So the
//! frame vello draws is kept (a layer under the text), and a frame redraws only the part
//! of it that changed.
//!
//! What changed is found from the scene itself, not from what the editor says changed:
//! while the interface's boxes are painted, the part of the scene each box encodes (its
//! background and borders; the inline text or the leaf in it) is hashed, and kept with the
//! rectangle it can draw in ([`PaintRegion`]). A region whose hash or rectangle differs
//! from the last frame's, or that is new or gone, is damage: the union of the old and new
//! rectangles. vello then draws the whole scene again, but into a texture the size of the
//! damage only, moved there, which is copied into the kept layer. What vello draws there
//! is what it would draw there in a whole frame: the same scene, moved by whole pixels.
//!
//! A frame of another size, scale or background, or of another of the editor's frames, is
//! drawn whole.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use edom_core::NodeId;
use vello::kurbo::Rect;

use crate::glyphs::FastHasher;
use vello::Scene;

/// Where each of the scene's streams had got to: the start or end of a part of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Mark {
    path_tags: usize,
    path_data: usize,
    draw_tags: usize,
    draw_data: usize,
    transforms: usize,
    styles: usize,
    glyphs: usize,
    glyph_runs: usize,
    color_stops: usize,
}

impl Mark {
    pub fn of(scene: &Scene) -> Mark {
        let e = scene.encoding();
        Mark {
            path_tags: e.path_tags.len(),
            path_data: e.path_data.len(),
            draw_tags: e.draw_tags.len(),
            draw_data: e.draw_data.len(),
            transforms: e.transforms.len(),
            styles: e.styles.len(),
            glyphs: e.resources.glyphs.len(),
            glyph_runs: e.resources.glyph_runs.len(),
            color_stops: e.resources.color_stops.len(),
        }
    }
}

/// Parts larger than this many elements of their streams are not hashed: such a part is
/// taken to have changed, every frame.
const HASH_LIMIT: usize = 1 << 22;

/// A hash of what `scene` encoded between `from` and `to`: its paths, draws, transforms,
/// styles, glyph runs (their faces, variation coordinates and styles) and glyphs. Two equal
/// hashes are the same drawing. A fast, non-cryptographic hash of the raw fields: nothing
/// here is chosen by someone who could make two drawings collide on purpose.
pub(crate) fn hash_between(scene: &Scene, from: Mark, to: Mark) -> u64 {
    use vello::peniko::Style;
    let e = scene.encoding();
    // Marks of another scene (one reset since) must not index past this one's streams.
    fn range(a: usize, b: usize, len: usize) -> std::ops::Range<usize> {
        a.min(len)..b.clamp(a.min(len), len)
    }
    let path_data = &e.path_data[range(from.path_data, to.path_data, e.path_data.len())];
    let glyphs = &e.resources.glyphs[range(from.glyphs, to.glyphs, e.resources.glyphs.len())];
    if path_data.len() + glyphs.len() > HASH_LIMIT {
        static UNIQUE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        return UNIQUE.fetch_add(1, std::sync::atomic::Ordering::Relaxed) | 1 << 63;
    }
    let mut h = FastHasher::default();
    for tag in &e.path_tags[range(from.path_tags, to.path_tags, e.path_tags.len())] {
        h.write_u8(tag.0);
    }
    for word in path_data {
        h.write_u32(*word);
    }
    for tag in &e.draw_tags[range(from.draw_tags, to.draw_tags, e.draw_tags.len())] {
        h.write_u32(tag.0);
    }
    for word in &e.draw_data[range(from.draw_data, to.draw_data, e.draw_data.len())] {
        h.write_u32(*word);
    }
    for t in &e.transforms[range(from.transforms, to.transforms, e.transforms.len())] {
        for v in t.matrix.iter().chain(&t.translation) {
            h.write_u32(v.to_bits());
        }
    }
    for st in &e.styles[range(from.styles, to.styles, e.styles.len())] {
        h.write_u32(st.flags_and_miter_limit);
        h.write_u32(st.line_width.to_bits());
    }
    for g in glyphs {
        h.write_u32(g.id);
        h.write_u32(g.x.to_bits());
        h.write_u32(g.y.to_bits());
    }
    let runs = range(from.glyph_runs, to.glyph_runs, e.resources.glyph_runs.len());
    for run in &e.resources.glyph_runs[runs] {
        h.write_u64(run.font.data.id());
        h.write_u32(run.font.index);
        h.write_u32(run.font_size.to_bits());
        for v in run
            .transform
            .matrix
            .iter()
            .chain(&run.transform.translation)
        {
            h.write_u32(v.to_bits());
        }
        h.write_u8(u8::from(run.hint));
        h.write_u64((run.glyphs.end - run.glyphs.start) as u64);
        let coords = &e.resources.normalized_coords;
        let span = range(
            run.normalized_coords.start,
            run.normalized_coords.end,
            coords.len(),
        );
        for c in &coords[span] {
            h.write_u32(*c as u16 as u32);
        }
        match &run.style {
            Style::Fill(fill) => {
                h.write_u8(0);
                std::mem::discriminant(fill).hash(&mut h);
            }
            Style::Stroke(stroke) => {
                h.write_u8(1);
                h.write_u64(stroke.width.to_bits());
                h.write_u64(stroke.miter_limit.to_bits());
                std::mem::discriminant(&stroke.join).hash(&mut h);
                std::mem::discriminant(&stroke.start_cap).hash(&mut h);
                std::mem::discriminant(&stroke.end_cap).hash(&mut h);
                h.write_u64(stroke.dash_offset.to_bits());
                for dash in stroke.dash_pattern.iter() {
                    h.write_u64(dash.to_bits());
                }
            }
        }
    }
    let stops = range(
        from.color_stops,
        to.color_stops,
        e.resources.color_stops.len(),
    );
    for stop in &e.resources.color_stops[stops] {
        h.write_u32(stop.offset.to_bits());
        std::mem::discriminant(&stop.color.cs).hash(&mut h);
        for c in stop.color.components {
            h.write_u32(c.to_bits());
        }
    }
    h.finish()
}

/// Which part of the frame a region is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum RegionKey {
    /// A box's shadow, background and borders, by its element or, for an anonymous box,
    /// its index in the box tree.
    Decoration(Option<NodeId>, usize),
    /// What is in a box: its inline text, or what its leaf painted.
    Content(Option<NodeId>, usize),
    /// What was drawn after the boxes: the popup, glyphs the atlas does not hold.
    After,
    /// A row of a window's text, by the window and the row from the top.
    Row(edom_core::WindowId, usize),
    /// What a window's text leaf drew that is in none of its rows.
    Leaf(edom_core::WindowId),
}

/// A part of the scene: where it can draw and a hash of what it drew.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PaintRegion {
    pub key: RegionKey,
    pub rect: Rect,
    pub hash: u64,
}

/// What a frame must draw again of the layer vello draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Damage {
    /// Nothing: the layer is the frame's.
    None,
    /// This rectangle, in whole pixels: `x, y, width, height`.
    Rect(u32, u32, u32, u32),
    /// All of it.
    Full,
}

/// What a layer was last drawn from: the frame and its regions.
#[derive(Default)]
pub(crate) struct Drawn {
    /// The editor's frame, the size, the scale and the background: another of any is a
    /// whole new layer.
    frame: Option<(u64, u32, u32, u32, u32)>,
    regions: HashMap<RegionKey, (Rect, u64)>,
}

impl Drawn {
    /// What of a layer last drawn as `self` must be drawn again for a frame of `regions`,
    /// and remember them as what it is drawn from now. `frame` is the editor's frame, the
    /// size, the scale's bits and the background.
    pub fn damage(&mut self, frame: (u64, u32, u32, u32, u32), regions: &[PaintRegion]) -> Damage {
        let (width, height) = (frame.1, frame.2);
        let whole = self.frame != Some(frame);
        self.frame = Some(frame);
        let mut seen: HashMap<RegionKey, (Rect, u64)> = HashMap::with_capacity(regions.len());
        let mut dirty: Option<Rect> = None;
        let mut add = |rect: Rect| {
            if rect.width() > 0.0 && rect.height() > 0.0 {
                dirty = Some(dirty.map_or(rect, |d| d.union(rect)));
            }
        };
        // A rectangle that is not a number (a layout gone wrong) cannot be compared or
        // unioned: the whole frame is drawn.
        let unknown = regions.iter().any(|r| {
            ![r.rect.x0, r.rect.y0, r.rect.x1, r.rect.y1]
                .iter()
                .all(|v| v.is_finite())
        });
        for region in regions {
            // A key seen twice in a frame (it should not be) makes both its rectangles
            // damage.
            if let Some((rect, _)) = seen.insert(region.key, (region.rect, region.hash)) {
                add(rect);
                add(region.rect);
            }
        }
        if !whole {
            for (key, (rect, hash)) in &seen {
                match self.regions.get(key) {
                    Some((old, old_hash)) if old == rect && old_hash == hash => {}
                    Some((old, _)) => {
                        add(*old);
                        add(*rect);
                    }
                    None => add(*rect),
                }
            }
            for (key, (old, _)) in &self.regions {
                if !seen.contains_key(key) {
                    add(*old);
                }
            }
        }
        self.regions = seen;
        if unknown {
            // Nothing to compare the next frame with either.
            self.forget();
            return Damage::Full;
        }
        if whole {
            return Damage::Full;
        }
        let Some(dirty) = dirty else {
            return Damage::None;
        };
        // Whole pixels, a pixel more each way for antialiasing, inside the frame.
        // The corner on vello's 16-pixel tile grid: the moved scene then falls on the tiles as
        // the whole one does.
        let x0 = ((dirty.x0.floor() - 1.0).max(0.0) as u32) / 16 * 16;
        let y0 = ((dirty.y0.floor() - 1.0).max(0.0) as u32) / 16 * 16;
        let x1 = ((dirty.x1.ceil() + 1.0).max(0.0) as u32).min(width);
        let y1 = ((dirty.y1.ceil() + 1.0).max(0.0) as u32).min(height);
        if x1 <= x0 || y1 <= y0 {
            return Damage::None;
        }
        // Most of the frame: draw it whole, which costs no copy.
        if u64::from(x1 - x0) * u64::from(y1 - y0) * 4 > u64::from(width) * u64::from(height) * 3 {
            return Damage::Full;
        }
        Damage::Rect(x0, y0, x1 - x0, y1 - y0)
    }

    /// Forget what the layer was drawn from: the next frame draws it whole.
    pub fn forget(&mut self) {
        self.frame = None;
        self.regions.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region(key: usize, rect: Rect, hash: u64) -> PaintRegion {
        PaintRegion {
            key: RegionKey::Content(None, key),
            rect,
            hash,
        }
    }

    const FRAME: (u64, u32, u32, u32, u32) = (1, 400, 300, 0, 0);

    // spec: engine/rendering#R28
    #[test]
    fn the_first_frame_is_whole_and_an_unchanged_one_is_nothing() {
        let mut drawn = Drawn::default();
        let regions = [region(0, Rect::new(0.0, 0.0, 400.0, 20.0), 1)];
        assert_eq!(drawn.damage(FRAME, &regions), Damage::Full);
        assert_eq!(drawn.damage(FRAME, &regions), Damage::None);
        // Another size is a new layer.
        assert_eq!(drawn.damage((1, 401, 300, 0, 0), &regions), Damage::Full);
    }

    // spec: engine/rendering#R27
    #[test]
    fn a_changed_region_is_damage_and_a_moved_one_damages_both_places() {
        let mut drawn = Drawn::default();
        let a = Rect::new(10.0, 10.0, 50.0, 30.0);
        let b = Rect::new(10.0, 200.0, 50.0, 220.0);
        drawn.damage(FRAME, &[region(0, a, 1), region(1, b, 2)]);
        assert_eq!(
            drawn.damage(FRAME, &[region(0, a, 9), region(1, b, 2)]),
            Damage::Rect(0, 0, 51, 31)
        );
        let moved = Rect::new(10.0, 40.0, 50.0, 60.0);
        assert_eq!(
            drawn.damage(FRAME, &[region(0, moved, 9), region(1, b, 2)]),
            Damage::Rect(0, 0, 51, 61)
        );
        // Gone: its old place.
        assert_eq!(
            drawn.damage(FRAME, &[region(0, moved, 9)]),
            Damage::Rect(0, 192, 51, 29)
        );
        drawn.forget();
        assert_eq!(drawn.damage(FRAME, &[region(0, moved, 9)]), Damage::Full);
    }

    // spec: engine/rendering#R28
    #[test]
    fn a_rectangle_that_is_not_a_number_draws_the_whole_frame() {
        let mut drawn = Drawn::default();
        let a = Rect::new(10.0, 10.0, 50.0, 30.0);
        drawn.damage(FRAME, &[region(0, a, 1)]);
        let nan = Rect::new(f64::NAN, 10.0, 50.0, 30.0);
        assert_eq!(drawn.damage(FRAME, &[region(0, nan, 1)]), Damage::Full);
        let infinite = Rect::new(0.0, 0.0, f64::INFINITY, 30.0);
        assert_eq!(drawn.damage(FRAME, &[region(0, infinite, 1)]), Damage::Full);
        assert_eq!(drawn.damage(FRAME, &[region(0, a, 1)]), Damage::Full);
        assert_eq!(drawn.damage(FRAME, &[region(0, a, 1)]), Damage::None);
    }

    // spec: engine/rendering#R27
    #[test]
    fn hashes_follow_what_the_scene_encodes() {
        use vello::kurbo::Affine;
        use vello::peniko::{Color, Fill};
        let mut scene = Scene::new();
        let rect = Rect::new(0.0, 0.0, 10.0, 10.0);
        // The first fill also encodes the transform and style the later ones share.
        scene.fill(Fill::NonZero, Affine::IDENTITY, Color::BLACK, None, &rect);
        let at = |scene: &mut Scene, color: Color| {
            let from = Mark::of(scene);
            scene.fill(Fill::NonZero, Affine::IDENTITY, color, None, &rect);
            hash_between(scene, from, Mark::of(scene))
        };
        let red = at(&mut scene, Color::from_rgb8(255, 0, 0));
        let red_again = at(&mut scene, Color::from_rgb8(255, 0, 0));
        let blue = at(&mut scene, Color::from_rgb8(0, 0, 255));
        assert_eq!(red, red_again);
        assert_ne!(red, blue);
    }
}
