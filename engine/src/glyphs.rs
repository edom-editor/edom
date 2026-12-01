//! Buffer text drawn from a glyph atlas (EN-0021).
//!
//! vello draws a glyph as a path: every frame each glyph's outline is flattened, binned and
//! rasterised again on the GPU, which made a screen of text 2 to 5 ms of GPU time. Here the
//! text of a window's lines is drawn instead as one instanced quad per glyph, each sampling
//! the glyph's coverage from an atlas, in one render pass after vello's (and the terminal
//! grids') into the same texture. vello still draws everything else (backgrounds, the
//! selection, the interface, pages) and the glyphs the atlas cannot hold.
//!
//! - **While the view is built** ([`GlyphBatch`]): a leaf that nothing is drawn over sends
//!   its glyphs here instead of into vello's scene: a face, a glyph id, a position, a
//!   colour and a clip each, in the order they are painted. The cursor's block and bar and
//!   the solid underlines go in too, as rectangles, so that they stay above the text.
//! - **After the view is built** ([`TextPass::prepare`]): each glyph is looked up in the
//!   atlas by its face, its id and where in its pixel its origin falls (one of
//!   [`SUBPIXEL_BINS`] horizontal positions; vertically a hinted glyph is on a whole pixel).
//!   A glyph not seen before gets a slot and waits to be drawn into it. A glyph of a colour
//!   font (emoji), or one the atlas has no room for, is drawn by vello as before, appended
//!   to the scene.
//! - **On the GPU** ([`TextPass::encode`]): new glyphs are drawn by vello, white on
//!   transparent and at the same size, hinting and subpixel position as they would be in the
//!   frame, into a scratch texture and copied into their slots; then one draw call puts every
//!   quad on the frame, blending the text colour over what is there by the coverage.
//!
//! The coverage of a glyph in the atlas is what vello computes for the glyph at that
//! position in the frame, so the result is vello's but for the subpixel position, which is
//! rounded to a sixteenth of a pixel.

use std::borrow::Cow;
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hash, Hasher};
use std::sync::{Arc, OnceLock};

use vello::kurbo::{Affine, Rect as KurboRect};
use vello::peniko::{Color, Fill, FontData};
use vello::wgpu;
use vello::{AaConfig, Glyph, NormalizedCoord, RenderParams, Scene};

use crate::gpu::RenderError;

/// Horizontal positions a glyph is drawn at within a pixel.
pub(crate) const SUBPIXEL_BINS: u32 = 16;
/// Width of the atlas in pixels; it grows in height.
const ATLAS_WIDTH: u32 = 2048;
const ATLAS_INITIAL_HEIGHT: u32 = 512;
/// Largest atlas height before it is emptied and filled again.
const ATLAS_MAX_HEIGHT: u32 = 8192;
/// Bytes of one quad on the GPU: its rectangle, atlas position, colour, kind and clip.
const INSTANCE_BYTES: usize = 32;
/// Empty pixels round each slot, so that no glyph's antialiasing reaches its neighbour's.
const GUTTER: u32 = 1;
/// Glyphs drawn into the atlas in one frame at most (invariant 5): a frame that needs more
/// is drawn by vello, and the next frames draw the rest into the atlas.
const RASTER_BUDGET: usize = 512;
/// The largest slot either way, in pixels: a glyph larger is drawn by vello (R22).
const MAX_SLOT: f32 = 1024.0;
/// Frames drawn by vello after the pass failed on the GPU, before it is tried again.
const FAILED_FRAMES: u32 = 600;
/// What a quad is, in the top two bits of its clip word.
const KIND_GLYPH: u32 = 0;
const KIND_RECT: u32 = 1;
/// A glyph of a colour font: its colours come from the atlas.
const KIND_COLOR: u32 = 2;

/// What the atlas did, in units of work. Added up until taken
/// ([`crate::Renderer::take_stats`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GlyphStats {
    /// Glyph quads drawn by the pass.
    pub glyphs: u64,
    /// Rectangles drawn by the pass (cursors, underlines).
    pub rects: u64,
    /// Glyphs drawn into the atlas.
    pub rasterised: u64,
    /// Glyphs drawn by vello instead: of colour fonts, or with no room in the atlas.
    pub fallback: u64,
    /// Times the atlas grew.
    pub grown: u64,
    /// Times the atlas was full at its largest and was emptied.
    pub resets: u64,
    /// Times the atlas was full at its largest and its least lately used shelves emptied.
    pub evicted: u64,
}

impl std::ops::AddAssign for GlyphStats {
    fn add_assign(&mut self, other: GlyphStats) {
        self.glyphs += other.glyphs;
        self.rects += other.rects;
        self.rasterised += other.rasterised;
        self.fallback += other.fallback;
        self.grown += other.grown;
        self.resets += other.resets;
        self.evicted += other.evicted;
    }
}

/// A fast hasher for the atlas's small integer keys (FxHash's mix). The keys are not
/// chosen by anyone who could make them collide on purpose.
#[derive(Default)]
pub(crate) struct FastHasher(u64);

impl Hasher for FastHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.write_u64(u64::from(*byte));
        }
    }
    fn write_u8(&mut self, n: u8) {
        self.write_u64(u64::from(n));
    }
    fn write_u32(&mut self, n: u32) {
        self.write_u64(u64::from(n));
    }
    fn write_u64(&mut self, n: u64) {
        self.0 = (self.0.rotate_left(5) ^ n).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
}

type FastMap<K, V> = HashMap<K, V, BuildHasherDefault<FastHasher>>;

/// A font at a size with its variation coordinates: what a glyph id is drawn in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct FaceKey {
    data: u64,
    index: u32,
    size: u32,
    coords: u64,
}

/// Where a TrueType font's outlines are, for the bounds of a glyph.
#[derive(Debug, Clone, Copy)]
struct Outlines {
    loca: usize,
    loca_len: usize,
    glyf: usize,
    glyf_len: usize,
    long_offsets: bool,
    units_per_em: u16,
}

/// A face a run of a line is shaped in. Made once per face by [`crate::text::Text`] and
/// shared by the lines in it.
pub(crate) struct RunFace {
    pub font: FontData,
    pub size: f32,
    pub coords: Vec<NormalizedCoord>,
    pub key: FaceKey,
    /// Whether the font has colour glyphs: those are drawn by vello.
    pub color: bool,
    outlines: Option<Outlines>,
}

impl RunFace {
    pub fn new(font: &FontData, size: f32, coords: &[NormalizedCoord]) -> RunFace {
        let mut hasher = FastHasher::default();
        coords.hash(&mut hasher);
        let data = font.data.data();
        RunFace {
            font: font.clone(),
            size,
            coords: coords.to_vec(),
            key: FaceKey {
                data: font.data.id(),
                index: font.index,
                size: size.to_bits(),
                coords: hasher.finish(),
            },
            color: crate::termgrid::has_color_tables(data, font.index),
            // A variable font's outlines move with its coordinates; its stored bounds are of
            // the default instance only.
            outlines: if coords.iter().all(|c| *c == 0) {
                outlines(data, font.index)
            } else {
                None
            },
        }
    }

    pub fn key(&self) -> FaceKey {
        self.key
    }

    /// The bounds of glyph `id`'s ink in pixels, x right and y down from its origin on the
    /// baseline, from the font's own table of them; `None` for a font without one (CFF
    /// outlines) or a glyph with no entry.
    fn bounds(&self, data: &[u8], id: u32) -> Option<(f32, f32, f32, f32)> {
        let o = self.outlines?;
        let id = usize::try_from(id).ok()?;
        // Every offset is checked: the tables are the font's word, not ours.
        let at = |i: usize| -> Option<usize> {
            let width = if o.long_offsets { 4 } else { 2 };
            let rel = i.checked_mul(width)?;
            (rel.checked_add(width)? <= o.loca_len).then_some(())?;
            let p = o.loca.checked_add(rel)?;
            let bytes = data.get(p..p.checked_add(width)?)?;
            Some(if o.long_offsets {
                u32::from_be_bytes(bytes.try_into().ok()?) as usize
            } else {
                2 * usize::from(u16::from_be_bytes(bytes.try_into().ok()?))
            })
        };
        let (start, end) = (at(id)?, at(id.checked_add(1)?)?);
        if end <= start {
            // No outline at all (a space): nothing to draw.
            return Some((0.0, 0.0, 0.0, 0.0));
        }
        if end > o.glyf_len || end - start < 10 {
            return None;
        }
        let p = o.glyf.checked_add(start)?;
        let i16_at = |q: usize| -> Option<f32> {
            let q = p.checked_add(q)?;
            Some(f32::from(i16::from_be_bytes(
                data.get(q..q.checked_add(2)?)?.try_into().ok()?,
            )))
        };
        let (x_min, y_min, x_max, y_max) = (i16_at(2)?, i16_at(4)?, i16_at(6)?, i16_at(8)?);
        let scale = self.size / f32::from(o.units_per_em.max(1));
        Some((x_min * scale, -y_max * scale, x_max * scale, -y_min * scale))
    }
}

/// The `glyf` and `loca` tables of an OpenType font (or font `index` of a collection).
fn outlines(data: &[u8], index: u32) -> Option<Outlines> {
    let u32_at = |at: usize| -> Option<u32> {
        Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?))
    };
    let u16_at = |at: usize| -> Option<u16> {
        Some(u16::from_be_bytes(data.get(at..at + 2)?.try_into().ok()?))
    };
    let mut start = 0usize;
    if data.get(0..4) == Some(b"ttcf") {
        start = u32_at(12 + 4 * index as usize)? as usize;
    }
    let tables = u16_at(start + 4)?;
    let mut found: [Option<(usize, usize)>; 3] = [None; 3];
    for i in 0..usize::from(tables) {
        let at = start + 12 + 16 * i;
        let which = match data.get(at..at + 4)? {
            b"head" => 0,
            b"loca" => 1,
            b"glyf" => 2,
            _ => continue,
        };
        found[which] = Some((u32_at(at + 8)? as usize, u32_at(at + 12)? as usize));
    }
    let [Some(head), Some(loca), Some(glyf)] = found else {
        return None;
    };
    let within =
        |(at, len): (usize, usize)| at.checked_add(len).is_some_and(|end| end <= data.len());
    if head.1 < 54 || !within(head) || !within(loca) || !within(glyf) {
        return None;
    }
    Some(Outlines {
        loca: loca.0,
        loca_len: loca.1,
        glyf: glyf.0,
        glyf_len: glyf.1,
        long_offsets: u16_at(head.0 + 50)? != 0,
        units_per_em: u16_at(head.0 + 18)?,
    })
}

/// One glyph of a shaped line, relative to the line's origin on its baseline.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct LineGlyph {
    /// Index into [`LineGlyphs::faces`].
    pub face: u16,
    pub id: u32,
    pub x: f32,
    pub y: f32,
    pub advance: f32,
    /// RGBA8, red in the low byte; 0 for the colour the line is drawn in.
    pub color: u32,
}

/// The glyphs of a shaped line, kept with the line by [`crate::text::Text`].
#[derive(Default)]
pub(crate) struct LineGlyphs {
    pub faces: Vec<Arc<RunFace>>,
    pub glyphs: Vec<LineGlyph>,
}

/// RGBA8 of `color`, red in the low byte, as vello quantises a solid brush.
pub(crate) fn pack(color: Color) -> u32 {
    let c = color.to_rgba8();
    u32::from(c.r) | u32::from(c.g) << 8 | u32::from(c.b) << 16 | u32::from(c.a) << 24
}

/// What the pass draws, in paint order.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Item {
    /// A glyph of `face` (an index into the batch's faces) with its origin at `x`, `y`.
    Glyph {
        face: u32,
        id: u32,
        x: f32,
        y: f32,
        advance: f32,
        color: u32,
        clip: u32,
    },
    /// A filled rectangle, antialiased at fractional edges as vello's area coverage is.
    Rect {
        rect: [f32; 4],
        color: u32,
        clip: u32,
    },
}

/// The glyphs and rectangles a frame's text leaves send to the pass, as the view paints
/// them. Made again every frame.
#[derive(Default)]
pub(crate) struct GlyphBatch {
    faces: Vec<Arc<RunFace>>,
    /// The batch's index of a face, by the face's address.
    face_index: FastMap<usize, u32>,
    /// Clip rectangles in frame pixels, `x0, y0, x1, y1`; the first is the whole frame.
    clips: Vec<[f32; 4]>,
    /// The clips pushed and not yet popped, innermost last, as indices into `clips`.
    stack: Vec<u32>,
    items: Vec<Item>,
}

impl GlyphBatch {
    /// Start a frame `width` x `height`.
    pub fn begin(&mut self, width: f32, height: f32) {
        self.faces.clear();
        self.face_index.clear();
        self.clips.clear();
        self.clips.push([0.0, 0.0, width, height]);
        self.stack.clear();
        self.items.clear();
    }

    fn clip(&self) -> u32 {
        self.stack.last().copied().unwrap_or(0)
    }

    /// Clip what follows to `rect` as well, until [`GlyphBatch::pop_clip`].
    pub fn push_clip(&mut self, rect: KurboRect) {
        let outer = self.clips[self.clip() as usize];
        let clip = [
            (rect.x0 as f32).max(outer[0]),
            (rect.y0 as f32).max(outer[1]),
            (rect.x1 as f32).min(outer[2]),
            (rect.y1 as f32).min(outer[3]),
        ];
        let index = match self.clips.iter().rposition(|c| *c == clip) {
            Some(index) => index as u32,
            None => {
                self.clips.push(clip);
                (self.clips.len() - 1) as u32
            }
        };
        self.stack.push(index);
    }

    pub fn pop_clip(&mut self) {
        self.stack.pop();
    }

    fn face(&mut self, face: &Arc<RunFace>) -> u32 {
        let address = Arc::as_ptr(face) as usize;
        if let Some(index) = self.face_index.get(&address) {
            return *index;
        }
        let index = self.faces.len() as u32;
        self.faces.push(face.clone());
        self.face_index.insert(address, index);
        index
    }

    /// The glyphs of a line with its origin at `origin` on the baseline, in `color` where
    /// the line has none of its own. Glyphs entirely outside the current clip are left out.
    pub fn line(&mut self, line: &LineGlyphs, origin: (f32, f32), color: Color) {
        if line.glyphs.is_empty() {
            return;
        }
        let clip = self.clip();
        let [cx0, cy0, cx1, cy1] = self.clips[clip as usize];
        if cx1 <= cx0 || cy1 <= cy0 {
            return;
        }
        let default = pack(color);
        let faces: Vec<u32> = line.faces.iter().map(|face| self.face(face)).collect();
        for glyph in &line.glyphs {
            let face = &line.faces[usize::from(glyph.face)];
            let x = origin.0 + glyph.x;
            // A hinted glyph's vertical position is rounded, as vello rounds it.
            let y = (origin.1 + glyph.y).round();
            let reach = face.size;
            if x + glyph.advance + reach < cx0
                || x - reach > cx1
                || y + reach < cy0
                || y - 2.0 * reach > cy1
            {
                continue;
            }
            self.items.push(Item::Glyph {
                face: faces[usize::from(glyph.face)],
                id: glyph.id,
                x,
                y,
                advance: glyph.advance,
                color: if glyph.color == 0 {
                    default
                } else {
                    glyph.color
                },
                clip,
            });
        }
    }

    /// A rectangle filled with `color`, over what came before.
    pub fn rect(&mut self, rect: KurboRect, color: Color) {
        self.items.push(Item::Rect {
            rect: [
                rect.x0 as f32,
                rect.y0 as f32,
                rect.x1 as f32,
                rect.y1 as f32,
            ],
            color: pack(color),
            clip: self.clip(),
        });
    }
}

/// Where a glyph is in the atlas and how it sits there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Slot {
    x: u16,
    y: u16,
    w: u16,
    h: u16,
    /// From the slot's top-left to the whole pixel the glyph's origin is in.
    left: u16,
    top: u16,
    /// A glyph of a colour font, drawn in its own colours.
    color: bool,
}

/// A glyph to draw into its slot.
struct Pending {
    slot: Slot,
    face: Arc<RunFace>,
    id: u32,
    bin: u8,
}

/// A row of slots of about one height.
struct Shelf {
    y: u32,
    height: u32,
    next: u32,
    /// The last frame a glyph of it was drawn ([`Atlas::frame`]).
    used: u64,
}

/// The CPU side of the atlas: which glyph is where, and where the next one goes.
struct Atlas {
    faces: FastMap<FaceKey, u32>,
    /// By face, glyph id and subpixel bin; `None` for a glyph with no ink, which is not
    /// drawn at all.
    slots: FastMap<(u32, u32, u8), Option<Slot>>,
    shelves: Vec<Shelf>,
    pending: Vec<Pending>,
    width: u32,
    height: u32,
    max_height: u32,
    /// A glyph found no room at the largest size: empty the atlas before the next frame.
    full: bool,
    glyphs: usize,
    /// Frames prepared, to tell the shelves drawn from lately ([`Atlas::evict`]).
    frame: u64,
}

impl Atlas {
    fn new() -> Atlas {
        Atlas {
            faces: FastMap::default(),
            slots: FastMap::default(),
            shelves: Vec::new(),
            pending: Vec::new(),
            width: ATLAS_WIDTH,
            height: ATLAS_INITIAL_HEIGHT,
            max_height: ATLAS_MAX_HEIGHT,
            full: false,
            glyphs: 0,
            frame: 0,
        }
    }

    /// Mark the shelf at `y` drawn from in this frame.
    fn touch(&mut self, y: u32) {
        let i = self.shelves.partition_point(|s| s.y <= y);
        if let Some(shelf) = i.checked_sub(1).and_then(|i| self.shelves.get_mut(i)) {
            shelf.used = self.frame;
        }
    }

    /// Full at its largest: empty the half of the shelves drawn from least lately, so that
    /// the glyphs in use stay (EN-0023). True when that freed some; false when every shelf
    /// was drawn from in the last frame, and the atlas is to be emptied.
    fn evict(&mut self) -> bool {
        let mut ages: Vec<u64> = self.shelves.iter().map(|s| s.used).collect();
        ages.sort_unstable();
        let Some(&cut) = ages.get(ages.len() / 2) else {
            return false;
        };
        // Not a shelf the last frame drew from: its quads would show other glyphs.
        let cut = cut.min(self.frame.saturating_sub(1));
        let old: Vec<(u32, u32)> = self
            .shelves
            .iter()
            .filter(|s| s.used < cut)
            .map(|s| (s.y, s.y + s.height))
            .collect();
        if old.is_empty() {
            return false;
        }
        self.slots.retain(|_, slot| {
            slot.is_none_or(|s| {
                let y = u32::from(s.y);
                !old.iter().any(|(a, b)| y >= *a && y < *b)
            })
        });
        for shelf in &mut self.shelves {
            if shelf.used < cut {
                shelf.next = 0;
            }
        }
        self.glyphs = self.slots.values().filter(|s| s.is_some()).count();
        self.pending.retain(|p| {
            let y = u32::from(p.slot.y);
            !old.iter().any(|(a, b)| y >= *a && y < *b)
        });
        self.full = false;
        true
    }

    /// Forget every glyph; the texture keeps its size and is drawn over.
    fn clear(&mut self) {
        self.faces.clear();
        self.slots.clear();
        self.shelves.clear();
        self.pending.clear();
        self.full = false;
        self.glyphs = 0;
    }

    fn face_id(&mut self, key: FaceKey) -> u32 {
        let next = self.faces.len() as u32;
        *self.faces.entry(key).or_insert(next)
    }

    /// Keep the atlas within the device's largest texture.
    fn clamp_to(&mut self, max_dimension: u32) {
        self.max_height = self
            .max_height
            .min(max_dimension)
            .max(ATLAS_INITIAL_HEIGHT.min(max_dimension));
        self.width = self.width.min(max_dimension);
        if self.height > self.max_height {
            self.full = true;
        }
    }

    /// Room for a `w` x `h` slot, growing the atlas if it is full. `None` when it is full
    /// at its largest.
    fn allocate(&mut self, w: u32, h: u32, stats: &mut GlyphStats) -> Option<(u32, u32)> {
        let (w, h) = (w + GUTTER, h + GUTTER);
        if w > self.width {
            return None;
        }
        // The lowest shelf that is tall enough but not much taller, with room left.
        let fits = self
            .shelves
            .iter_mut()
            .filter(|s| s.height >= h && s.height <= h + h / 4 + 2 && s.next + w <= self.width)
            .min_by_key(|s| s.height);
        if let Some(shelf) = fits {
            let at = (shelf.next, shelf.y);
            shelf.next += w;
            shelf.used = self.frame;
            return Some(at);
        }
        let y = self.shelves.last().map_or(0, |s| s.y + s.height);
        while y + h > self.height {
            if self.height * 2 > self.max_height {
                return None;
            }
            self.height *= 2;
            stats.grown += 1;
        }
        self.shelves.push(Shelf {
            y,
            height: h,
            next: w,
            used: self.frame,
        });
        Some((0, y))
    }

    /// The slot of glyph `id` of `face` with its origin `bin` sixteenths into a pixel,
    /// making one if there is none. `Err` when the atlas has no room for it, or it is too
    /// large for any.
    fn slot(
        &mut self,
        face_id: u32,
        face: &Arc<RunFace>,
        id: u32,
        bin: u8,
        advance: f32,
        stats: &mut GlyphStats,
    ) -> Result<Option<Slot>, NoSlot> {
        if let Some(slot) = self.slots.get(&(face_id, id, bin)).copied() {
            if let Some(s) = slot {
                self.touch(u32::from(s.y));
            }
            return Ok(slot);
        }
        let size = face.size;
        // The glyph's ink, from the font's bounds where it has them (two pixels more for
        // hinting and antialiasing), else from the size: generously round the advance.
        let (x0, y0, x1, y1) = match face.bounds(face.font.data.data(), id) {
            Some((0.0, 0.0, 0.0, 0.0)) => {
                self.slots.insert((face_id, id, bin), None);
                return Ok(None);
            }
            Some((x0, y0, x1, y1)) => (x0 - 2.0, y0 - 2.0, x1 + 3.0, y1 + 2.0),
            None => (
                -size * 0.5,
                -size * 1.25,
                advance.max(0.0) + size * 0.4 + 1.0,
                size * 0.5,
            ),
        };
        let left = (-x0).ceil().max(0.0);
        let top = (-y0).ceil().max(0.0);
        let w = (left + x1.ceil().max(0.0)).max(1.0);
        let h = (top + y1.ceil().max(0.0)).max(1.0);
        if w > MAX_SLOT || h > MAX_SLOT {
            return Err(NoSlot::TooLarge([-left, -top, w - left, h - top]));
        }
        let (w, h) = (w as u32, h as u32);
        if self.pending.len() >= RASTER_BUDGET {
            return Err(NoSlot::NoRoom);
        }
        let Some((x, y)) = self.allocate(w, h, stats) else {
            self.full = true;
            return Err(NoSlot::NoRoom);
        };
        let slot = Slot {
            x: x as u16,
            y: y as u16,
            w: w as u16,
            h: h as u16,
            left: left as u16,
            top: top as u16,
            color: face.color,
        };
        self.slots.insert((face_id, id, bin), Some(slot));
        self.pending.push(Pending {
            slot,
            face: face.clone(),
            id,
            bin,
        });
        self.glyphs += 1;
        Ok(Some(slot))
    }
}

/// The atlas info, for tests and the bench.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GlyphAtlasInfo {
    pub width: u32,
    pub height: u32,
    /// Glyphs in it.
    pub glyphs: usize,
}

/// The atlas, the frame's quads and the GPU pass that draws them.
pub(crate) struct TextPass {
    atlas: Atlas,
    /// The frame's quads, `INSTANCE_BYTES` each, and its clip rectangles.
    instances: Vec<u8>,
    clips: Vec<[f32; 4]>,
    stats: GlyphStats,
    gpu: Option<PassGpu>,
    /// Frames left that vello draws all of, after the pass failed on the GPU.
    failed: u32,
    /// A test's panic at the next submission.
    #[cfg(test)]
    panic_at_submit: bool,
}

impl Default for TextPass {
    fn default() -> TextPass {
        TextPass::new()
    }
}

impl TextPass {
    pub fn new() -> TextPass {
        TextPass {
            atlas: Atlas::new(),
            instances: Vec::new(),
            clips: Vec::new(),
            stats: GlyphStats::default(),
            gpu: None,
            failed: 0,
            #[cfg(test)]
            panic_at_submit: false,
        }
    }

    /// The pass failed on the GPU (out of memory, a limit): forget the atlas and what is on
    /// the GPU, whose slots may point at pixels never drawn, and have vello draw the text
    /// for a while.
    pub fn fail(&mut self) {
        self.gpu = None;
        self.atlas.clear();
        self.instances.clear();
        self.failed = FAILED_FRAMES;
    }

    /// Fill the atlas to its largest at once, for tests of a full atlas.
    #[cfg(test)]
    pub(crate) fn shrink_for_test(&mut self, max_height: u32) {
        self.atlas.max_height = max_height;
        self.atlas.height = self.atlas.height.min(max_height);
    }

    pub fn take_stats(&mut self) -> GlyphStats {
        std::mem::take(&mut self.stats)
    }

    pub fn info(&self) -> GlyphAtlasInfo {
        GlyphAtlasInfo {
            width: self.atlas.width,
            height: self.atlas.height,
            glyphs: self.atlas.glyphs,
        }
    }

    /// Turn the frame's batch into quads: look each glyph up in the atlas, making slots
    /// for new ones. When a glyph does not go in (the atlas is full, or the frame has drawn
    /// its share of new glyphs), or the pass failed lately, the whole batch is appended to
    /// `scene` for vello instead, in order: drawn under the pass's rectangles, a glyph vello
    /// draws would be hidden by a selection or a cursor over it. A glyph larger than any slot
    /// ([`MAX_SLOT`]) goes to vello alone, with the rectangles painted under it ([`to_vello`]).
    pub fn prepare(&mut self, batch: &GlyphBatch, scene: &mut Scene) {
        self.atlas.frame += 1;
        if self.atlas.full {
            // The shelves not drawn from lately go first; all of it only when every shelf
            // was in the last frame (EN-0023).
            if self.atlas.evict() {
                self.stats.evicted += 1;
            } else {
                self.atlas.clear();
                self.stats.resets += 1;
            }
        }
        self.instances.clear();
        self.clips.clear();
        // See spec/engine/rendering#R32.
        // The frames after a failure are counted whether or not they have text.
        let failing = self.failed > 0;
        if failing {
            self.failed -= 1;
        }
        if batch.items.is_empty() {
            return;
        }
        if failing {
            self.stats.fallback += batch.items.len() as u64;
            draw_fallback(batch, &batch.items, scene);
            return;
        }
        self.clips.extend_from_slice(&batch.clips);
        let faces: Vec<u32> = batch
            .faces
            .iter()
            .map(|face| self.atlas.face_id(face.key))
            .collect();
        let mut overflow = false;
        let mut large = Vec::new();
        let (glyphs, rects) = self.push_items(batch, &faces, &[], &mut overflow, &mut large);
        if overflow {
            // The slots made this frame stay, to be drawn into the atlas; the frame is vello's.
            self.instances.clear();
            self.stats.fallback += batch.items.len() as u64;
            draw_fallback(batch, &batch.items, scene);
            return;
        }
        if large.is_empty() {
            self.stats.glyphs += glyphs;
            self.stats.rects += rects;
            return;
        }
        // A glyph too large for any slot is vello's, with what is painted under it before
        // it; the rest of the batch stays the pass's, so a huge text scale keeps the atlas.
        let moved = to_vello(&batch.items, &large);
        self.instances.clear();
        let (glyphs, rects) = self.push_items(batch, &faces, &moved, &mut overflow, &mut large);
        self.stats.glyphs += glyphs;
        self.stats.rects += rects;
        let items: Vec<Item> = batch
            .items
            .iter()
            .zip(&moved)
            .filter(|(_, moved)| **moved)
            .map(|(item, _)| *item)
            .collect();
        self.stats.fallback += items.len() as u64;
        draw_fallback(batch, &items, scene);
    }

    /// Push the quads of `batch`'s items (`faces` their faces' ids) but those `skip` marks:
    /// the glyphs and rectangles pushed. A glyph too large for a slot goes in `large` with
    /// its index and ink box; one with no room sets `overflow`.
    fn push_items(
        &mut self,
        batch: &GlyphBatch,
        faces: &[u32],
        skip: &[bool],
        overflow: &mut bool,
        large: &mut Vec<(usize, [f32; 4])>,
    ) -> (u64, u64) {
        let (mut glyphs, mut rects) = (0, 0);
        for (index, item) in batch.items.iter().enumerate() {
            if skip.get(index).copied().unwrap_or(false) {
                continue;
            }
            match *item {
                Item::Glyph {
                    face,
                    id,
                    x,
                    y,
                    advance,
                    color,
                    clip,
                } => {
                    let run = &batch.faces[face as usize];
                    let whole = x.floor();
                    let mut bin = ((x - whole) * SUBPIXEL_BINS as f32).round() as u32;
                    let mut px = whole;
                    if bin >= SUBPIXEL_BINS {
                        bin = 0;
                        px += 1.0;
                    }
                    match self.atlas.slot(
                        faces[face as usize],
                        run,
                        id,
                        bin as u8,
                        advance,
                        &mut self.stats,
                    ) {
                        Ok(Some(slot)) => {
                            let x0 = px - f32::from(slot.left);
                            let y0 = y - f32::from(slot.top);
                            push_instance(
                                &mut self.instances,
                                [x0, y0, x0 + f32::from(slot.w), y0 + f32::from(slot.h)],
                                u32::from(slot.x) | u32::from(slot.y) << 16,
                                color,
                                if slot.color { KIND_COLOR } else { KIND_GLYPH },
                                clip,
                            );
                            glyphs += 1;
                        }
                        Ok(None) => {}
                        Err(NoSlot::NoRoom) => *overflow = true,
                        Err(NoSlot::TooLarge([x0, y0, x1, y1])) => {
                            large.push((index, [px + x0, y + y0, px + x1, y + y1]));
                        }
                    }
                }
                Item::Rect { rect, color, clip } => {
                    push_instance(&mut self.instances, rect, 0, color, KIND_RECT, clip);
                    rects += 1;
                }
            }
        }
        (glyphs, rects)
    }

    /// The GPU part of a frame: draw new glyphs into the atlas, then every quad into
    /// `target`, which vello has drawn the frame into. Does nothing when there are none.
    pub fn encode(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        vello: &mut vello::Renderer,
        target: &wgpu::TextureView,
        frame: (u32, u32),
    ) -> Result<(), RenderError> {
        // Slots made in a frame vello drew are drawn into the atlas all the same.
        if self.instances.is_empty() && self.atlas.pending.is_empty() {
            return Ok(());
        }
        let limits = device.limits();
        self.atlas.clamp_to(limits.max_texture_dimension_2d);
        let largest = limits
            .max_storage_buffer_binding_size
            .min(limits.max_buffer_size);
        let needed = (self.instances.len().max(self.clips.len() * 16) as u64).next_power_of_two();
        if self.atlas.height > limits.max_texture_dimension_2d || needed > largest {
            return Err(RenderError::Gpu(format!(
                "the text pass needs an atlas {} high or {needed} bytes of quads, over the GPU's limits",
                self.atlas.height
            )));
        }
        let gpu = self.gpu.get_or_insert_with(|| PassGpu::new(device));
        // Until the encoder is submitted, a panic forgets every slot: the copy into a grown
        // atlas and the rasters of the pending glyphs are in it, and are lost with it.
        // See spec/engine/rendering#R72.
        let atlas = ForgetOnPanic(&mut self.atlas);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("edom text"),
        });
        gpu.ensure_atlas(device, &mut encoder, atlas.0.width, atlas.0.height);
        if !atlas.0.pending.is_empty() {
            // Taken now; if drawing them fails the caller fails the pass, which forgets
            // every slot, so none points at pixels that were never drawn.
            let pending = std::mem::take(&mut atlas.0.pending);
            self.stats.rasterised += pending.len() as u64;
            // vello's work for the scratch texture is submitted before the copies below.
            gpu.rasterise(device, queue, vello, &mut encoder, &pending)?;
        }
        if self.instances.is_empty() {
            #[cfg(test)]
            panic_before_submit(&mut self.panic_at_submit);
            queue.submit([encoder.finish()]);
            return Ok(());
        }
        gpu.upload(device, queue, &self.instances, &self.clips, frame);
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("edom text"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&gpu.pipeline);
            pass.set_bind_group(0, gpu.bind.as_ref().expect("made by upload"), &[]);
            let count = (self.instances.len() / INSTANCE_BYTES) as u32;
            pass.draw(0..4, 0..count);
        }
        #[cfg(test)]
        panic_before_submit(&mut self.panic_at_submit);
        queue.submit([encoder.finish()]);
        drop(atlas);
        Ok(())
    }

    /// Make the next [`TextPass::encode`] panic just before it submits its work.
    #[cfg(test)]
    pub(crate) fn panic_at_next_submit_for_test(&mut self) {
        self.panic_at_submit = true;
    }

    /// Forget everything on the GPU (the device changed).
    pub fn drop_gpu(&mut self) {
        self.gpu = None;
        self.atlas.clear();
    }
}

/// The panic [`TextPass::panic_at_next_submit_for_test`] asked for.
#[cfg(test)]
fn panic_before_submit(wanted: &mut bool) {
    if std::mem::take(wanted) {
        panic!("a panic before the text pass's submission (test)");
    }
}

/// While it lives, a panic forgets every slot of the atlas: the glyphs taken for drawing
/// into their slots may not have been, and no quad is to name those slots (R72).
struct ForgetOnPanic<'a>(&'a mut Atlas);

impl Drop for ForgetOnPanic<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.clear();
        }
    }
}

fn push_instance(out: &mut Vec<u8>, rect: [f32; 4], uv: u32, color: u32, kind: u32, clip: u32) {
    for v in rect {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&uv.to_le_bytes());
    out.extend_from_slice(&color.to_le_bytes());
    out.extend_from_slice(&(clip.min(0x3FFF_FFFF) | kind << 30).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
}

/// Why a glyph has no slot.
#[derive(Debug, Clone, Copy, PartialEq)]
enum NoSlot {
    /// Larger than [`MAX_SLOT`] either way: its ink box from its origin, never kept.
    TooLarge([f32; 4]),
    /// The atlas is full, or the frame has made its share of new slots.
    NoRoom,
}

/// Which of `items` vello draws when the glyphs `large` names (index, ink box) have no slot:
/// those glyphs, and every rectangle before one of them in paint order that overlaps its box,
/// so that what is painted under a glyph stays under it. The pass draws over vello's scene.
fn to_vello(items: &[Item], large: &[(usize, [f32; 4])]) -> Vec<bool> {
    let mut moved = vec![false; items.len()];
    for &(index, [x0, y0, x1, y1]) in large {
        moved[index] = true;
        for (i, item) in items[..index].iter().enumerate() {
            if let Item::Rect {
                rect: [a, b, c, d], ..
            } = *item
            {
                if a < x1 && c > x0 && b < y1 && d > y0 {
                    moved[i] = true;
                }
            }
        }
    }
    moved
}

/// Draw with vello the glyphs the atlas does not hold, over the scene, in their clips.
fn draw_fallback(batch: &GlyphBatch, items: &[Item], scene: &mut Scene) {
    let mut i = 0;
    while i < items.len() {
        let (face, color, clip) = match items[i] {
            Item::Glyph {
                face, color, clip, ..
            } => (face, color, clip),
            Item::Rect { rect, color, clip } => {
                let [r, g, b, a] = color.to_le_bytes();
                let clipped = clip != 0;
                if clipped {
                    let [x0, y0, x1, y1] = batch.clips[clip as usize];
                    let area =
                        KurboRect::new(f64::from(x0), f64::from(y0), f64::from(x1), f64::from(y1));
                    scene.push_clip_layer(Fill::NonZero, Affine::IDENTITY, &area);
                }
                let [x0, y0, x1, y1] = rect;
                scene.fill(
                    Fill::NonZero,
                    Affine::IDENTITY,
                    Color::from_rgba8(r, g, b, a),
                    None,
                    &KurboRect::new(f64::from(x0), f64::from(y0), f64::from(x1), f64::from(y1)),
                );
                if clipped {
                    scene.pop_layer();
                }
                i += 1;
                continue;
            }
        };
        let run_end = items[i..]
            .iter()
            .position(|item| {
                !matches!(*item, Item::Glyph { face: f, color: c, clip: k, .. }
                    if f == face && c == color && k == clip)
            })
            .map_or(items.len(), |n| i + n);
        let run = &batch.faces[face as usize];
        let [x0, y0, x1, y1] = batch.clips[clip as usize];
        let clipped = clip != 0;
        if clipped {
            let rect = KurboRect::new(f64::from(x0), f64::from(y0), f64::from(x1), f64::from(y1));
            scene.push_clip_layer(Fill::NonZero, Affine::IDENTITY, &rect);
        }
        let [r, g, b, a] = color.to_le_bytes();
        scene
            .draw_glyphs(&run.font)
            .font_size(run.size)
            .hint(true)
            .normalized_coords(&run.coords)
            .brush(Color::from_rgba8(r, g, b, a))
            .draw(
                Fill::NonZero,
                items[i..run_end].iter().filter_map(|item| match *item {
                    Item::Glyph { id, x, y, .. } => Some(Glyph { id, x, y }),
                    Item::Rect { .. } => None,
                }),
            );
        if clipped {
            scene.pop_layer();
        }
        i = run_end;
    }
}

/// The pass's GPU objects.
struct PassGpu {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    atlas: wgpu::Texture,
    atlas_view: wgpu::TextureView,
    scratch: Option<wgpu::Texture>,
    uniform: wgpu::Buffer,
    instances: Option<wgpu::Buffer>,
    clips: Option<wgpu::Buffer>,
    bind: Option<wgpu::BindGroup>,
    /// Whether `bind` is of the current atlas and buffers.
    bound: bool,
}

fn shader_source() -> &'static str {
    static SOURCE: OnceLock<&'static str> = OnceLock::new();
    SOURCE.get_or_init(|| include_str!("glyphs.wgsl"))
}

fn atlas_texture(device: &wgpu::Device, width: u32, height: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("edom text atlas"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

/// Make `slot` a storage buffer of at least `bytes`, keeping the one there if it is large
/// enough. Whether a new one was made.
fn storage(
    device: &wgpu::Device,
    slot: &mut Option<wgpu::Buffer>,
    bytes: usize,
    label: &'static str,
) -> bool {
    if slot.as_ref().is_some_and(|b| b.size() as usize >= bytes) {
        return false;
    }
    let size = bytes.next_power_of_two().max(4096) as u64;
    *slot = Some(device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    }));
    true
}

impl PassGpu {
    fn new(device: &wgpu::Device) -> PassGpu {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("edom text"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(shader_source())),
        });
        let stages = wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT;
        let buffer = |binding: u32, ty: wgpu::BufferBindingType| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: stages,
            ty: wgpu::BindingType::Buffer {
                ty,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("edom text"),
            entries: &[
                buffer(0, wgpu::BufferBindingType::Uniform),
                buffer(1, wgpu::BufferBindingType::Storage { read_only: true }),
                buffer(2, wgpu::BufferBindingType::Storage { read_only: true }),
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("edom text"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        // The text colour over what is there by its coverage, as vello composes a solid
        // fill (its colours are not premultiplied).
        let blend = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::SrcAlpha,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
        };
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("edom text"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..wgpu::PrimitiveState::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: Some(blend),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let atlas = atlas_texture(device, ATLAS_WIDTH, ATLAS_INITIAL_HEIGHT);
        let atlas_view = atlas.create_view(&wgpu::TextureViewDescriptor::default());
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("edom text frame"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        PassGpu {
            pipeline,
            layout,
            atlas,
            atlas_view,
            scratch: None,
            uniform,
            instances: None,
            clips: None,
            bind: None,
            bound: false,
        }
    }

    /// Give the atlas texture the size the CPU side wants, keeping what is in it.
    fn ensure_atlas(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        width: u32,
        height: u32,
    ) {
        if (self.atlas.width(), self.atlas.height()) == (width, height) {
            return;
        }
        let atlas = atlas_texture(device, width, height);
        encoder.copy_texture_to_texture(
            self.atlas.as_image_copy(),
            atlas.as_image_copy(),
            wgpu::Extent3d {
                width: self.atlas.width().min(width),
                height: self.atlas.height().min(height),
                depth_or_array_layers: 1,
            },
        );
        self.atlas_view = atlas.create_view(&wgpu::TextureViewDescriptor::default());
        self.atlas = atlas;
        self.bound = false;
    }

    /// Write the quads, the clips and the frame size, and bind them.
    fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        instances: &[u8],
        clips: &[[f32; 4]],
        frame: (u32, u32),
    ) {
        let clip_bytes: Vec<u8> = clips
            .iter()
            .flat_map(|c| c.iter().flat_map(|v| v.to_le_bytes()))
            .collect();
        if storage(
            device,
            &mut self.instances,
            instances.len(),
            "edom text quads",
        ) {
            self.bound = false;
        }
        if storage(device, &mut self.clips, clip_bytes.len(), "edom text clips") {
            self.bound = false;
        }
        let (instance_buffer, clip_buffer) = (
            self.instances.as_ref().expect("made above"),
            self.clips.as_ref().expect("made above"),
        );
        queue.write_buffer(instance_buffer, 0, instances);
        queue.write_buffer(clip_buffer, 0, &clip_bytes);
        let mut size = [0u8; 16];
        size[..4].copy_from_slice(&(frame.0 as f32).to_le_bytes());
        size[4..8].copy_from_slice(&(frame.1 as f32).to_le_bytes());
        queue.write_buffer(&self.uniform, 0, &size);
        if !self.bound || self.bind.is_none() {
            self.bind = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("edom text"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.uniform.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: instance_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: clip_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(&self.atlas_view),
                    },
                ],
            }));
            self.bound = true;
        }
    }

    /// Draw the pending glyphs with vello into a scratch texture covering the rows of the
    /// atlas they go to, then copy each into its slot.
    fn rasterise(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        vello: &mut vello::Renderer,
        encoder: &mut wgpu::CommandEncoder,
        pending: &[Pending],
    ) -> Result<(), RenderError> {
        let top = pending
            .iter()
            .map(|p| u32::from(p.slot.y))
            .min()
            .unwrap_or(0);
        let bottom = pending
            .iter()
            .map(|p| u32::from(p.slot.y) + u32::from(p.slot.h))
            .max()
            .unwrap_or(0);
        let band = (bottom - top).div_ceil(256) * 256;
        let width = self.atlas.width();
        if self
            .scratch
            .as_ref()
            .is_none_or(|s| s.width() != width || s.height() < band)
        {
            self.scratch = Some(device.create_texture(&wgpu::TextureDescriptor {
                label: Some("edom text glyphs"),
                size: wgpu::Extent3d {
                    width,
                    height: band,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            }));
        }
        let scratch = self.scratch.as_ref().expect("made above");
        let mut scene = Scene::new();
        for glyph in pending {
            let s = glyph.slot;
            let (x, y) = (f64::from(s.x), f64::from(u32::from(s.y) - top));
            let rect = KurboRect::new(x, y, x + f64::from(s.w), y + f64::from(s.h));
            scene.push_clip_layer(Fill::NonZero, Affine::IDENTITY, &rect);
            // The origin where it is in the frame: `bin` sixteenths into the pixel `left`
            // across, on the baseline `top` down.
            let origin = Affine::translate((
                x + f64::from(s.left) + f64::from(glyph.bin) / f64::from(SUBPIXEL_BINS),
                y + f64::from(s.top),
            ));
            let face = &glyph.face;
            scene
                .draw_glyphs(&face.font)
                .font_size(face.size)
                .hint(true)
                .transform(origin)
                .normalized_coords(&face.coords)
                .brush(Color::WHITE)
                .draw(
                    Fill::NonZero,
                    std::iter::once(Glyph {
                        id: glyph.id,
                        x: 0.0,
                        y: 0.0,
                    }),
                );
            scene.pop_layer();
        }
        let view = scratch.create_view(&wgpu::TextureViewDescriptor::default());
        vello
            .render_to_texture(
                device,
                queue,
                &scene,
                &view,
                &RenderParams {
                    base_color: Color::TRANSPARENT,
                    width,
                    height: scratch.height(),
                    antialiasing_method: AaConfig::Area,
                },
            )
            .map_err(|e| RenderError::Gpu(e.to_string()))?;
        for glyph in pending {
            let s = glyph.slot;
            encoder.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: scratch,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: u32::from(s.x),
                        y: u32::from(s.y) - top,
                        z: 0,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyTextureInfo {
                    texture: &self.atlas,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: u32::from(s.x),
                        y: u32::from(s.y),
                        z: 0,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::Extent3d {
                    width: u32::from(s.w),
                    height: u32::from(s.h),
                    depth_or_array_layers: 1,
                },
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: engine/rendering#R32
    #[test]
    fn the_frames_after_a_failure_are_counted_with_or_without_text() {
        let mut pass = TextPass::new();
        pass.fail();
        let mut scene = Scene::new();
        for _ in 0..FAILED_FRAMES {
            pass.prepare(&GlyphBatch::default(), &mut scene);
        }
        assert_eq!(pass.failed, 0, "frames with no text count too");
    }

    // spec: engine/rendering#R23
    #[test]
    fn slots_share_shelves_of_about_their_height_and_the_atlas_grows() {
        let mut atlas = Atlas::new();
        let mut s = GlyphStats::default();
        let a = atlas.allocate(20, 40, &mut s).unwrap();
        let b = atlas.allocate(20, 38, &mut s).unwrap();
        assert_eq!(a, (0, 0));
        assert_eq!(b, (21, 0), "a slot of about the same height goes beside it");
        let c = atlas.allocate(20, 10, &mut s).unwrap();
        assert_eq!(c, (0, 41), "a much shorter one starts a shelf of its own");
        // Fill the atlas's height: it doubles.
        for _ in 0..20 {
            atlas.allocate(ATLAS_WIDTH - 1, 40, &mut s).unwrap();
        }
        assert!(atlas.height > ATLAS_INITIAL_HEIGHT);
        assert!(s.grown > 0);
    }

    // spec: engine/rendering#R23
    #[test]
    fn a_full_atlas_says_so_and_is_emptied() {
        let mut atlas = Atlas::new();
        atlas.max_height = ATLAS_INITIAL_HEIGHT;
        let mut s = GlyphStats::default();
        while atlas.allocate(ATLAS_WIDTH - 1, 100, &mut s).is_some() {}
        assert!(atlas.allocate(10, 100, &mut s).is_none());
        atlas.full = true;
        atlas.clear();
        assert!(!atlas.full);
        assert!(atlas.allocate(10, 100, &mut s).is_some());
    }

    // spec: engine/rendering#R23
    #[test]
    fn a_full_atlas_gives_up_the_shelves_drawn_from_least_lately() {
        let mut atlas = Atlas::new();
        atlas.max_height = ATLAS_INITIAL_HEIGHT;
        let mut s = GlyphStats::default();
        // Shelves filled in frames 1, 2, ...: the first ones are the oldest.
        while let Some((_, y)) = atlas.allocate(ATLAS_WIDTH - 1, 100, &mut s) {
            atlas.frame += 1;
            atlas.slots.insert(
                (0, y, 0),
                Some(Slot {
                    x: 0,
                    y: y as u16,
                    w: 10,
                    h: 10,
                    left: 0,
                    top: 0,
                    color: false,
                }),
            );
        }
        let shelves = atlas.shelves.len();
        assert!(shelves >= 4, "{shelves}");
        let newest = atlas.shelves.last().unwrap().y;
        atlas.full = true;
        atlas.frame += 1;
        assert!(atlas.evict());
        assert!(!atlas.full);
        // The newest shelf's glyph stays; the oldest's went, and its room is free again.
        assert!(atlas.slots.contains_key(&(0, newest, 0)));
        assert!(!atlas.slots.contains_key(&(0, 0, 0)));
        assert_eq!(atlas.allocate(ATLAS_WIDTH - 1, 100, &mut s), Some((0, 0)));
        // Every shelf drawn from in the last frame: nothing can go but all of it.
        for shelf in &mut atlas.shelves {
            shelf.used = atlas.frame;
        }
        atlas.frame += 1;
        assert!(!atlas.evict());
    }

    #[test]
    fn clips_nest_and_are_shared() {
        let mut batch = GlyphBatch::default();
        batch.begin(100.0, 50.0);
        assert_eq!(batch.clip(), 0);
        batch.push_clip(KurboRect::new(10.0, -5.0, 200.0, 20.0));
        assert_eq!(batch.clips[batch.clip() as usize], [10.0, 0.0, 100.0, 20.0]);
        batch.push_clip(KurboRect::new(0.0, 10.0, 50.0, 40.0));
        assert_eq!(batch.clips[batch.clip() as usize], [10.0, 10.0, 50.0, 20.0]);
        batch.pop_clip();
        batch.pop_clip();
        batch.push_clip(KurboRect::new(10.0, -5.0, 200.0, 20.0));
        assert_eq!(batch.clip(), 1, "the same rectangle is the same clip");
    }

    // spec: engine/rendering#R22
    // spec: engine/rendering#R73
    #[test]
    fn a_glyph_too_large_for_a_slot_takes_only_what_is_under_it_to_vello() {
        let rect = |x0, y0, x1, y1| Item::Rect {
            rect: [x0, y0, x1, y1],
            color: 0,
            clip: 0,
        };
        let glyph = |x| Item::Glyph {
            face: 0,
            id: 1,
            x,
            y: 100.0,
            advance: 10.0,
            color: 0,
            clip: 0,
        };
        let items = [
            rect(0.0, 0.0, 2000.0, 1500.0), // the row's selection, under the huge glyph
            glyph(10.0),
            rect(5000.0, 0.0, 5100.0, 50.0),   // elsewhere
            glyph(3000.0),                     // the huge one
            rect(3000.0, 0.0, 3002.0, 1500.0), // the cursor after it, over it
        ];
        let moved = to_vello(&items, &[(3, [2900.0, -1000.0, 4500.0, 600.0])]);
        assert_eq!(moved, [false, false, false, true, false]);
        let moved = to_vello(&items, &[(3, [0.0, -1000.0, 4500.0, 600.0])]);
        assert_eq!(moved, [true, false, false, true, false]);
        assert_eq!(to_vello(&items, &[]), [false; 5]);
    }

    #[test]
    fn colours_pack_red_first() {
        assert_eq!(pack(Color::from_rgba8(1, 2, 3, 4)), 0x0403_0201);
    }
}
