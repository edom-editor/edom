//! The terminal grid: a dedicated wgpu pass that draws a terminal's cells as one instanced
//! quad each, sampling a glyph atlas (docs/design/decisions/terminal.md, TERM-0015 to TERM-0019).
//!
//! The work is split by where it runs and when:
//!
//! - **Per snapshot** ([`Grids::set_grid`], CPU): the snapshot's dirty rows are copied into
//!   the grid's own copy and marked for rebuilding. Nothing else.
//! - **Per frame, CPU** ([`Grids::prepare`]): for the grids a window shows, each row marked
//!   for rebuilding is turned into cell instances (20 bytes a cell). A cell's glyph is
//!   looked up by its text and style: an array for ASCII, a hash map for the rest. A miss
//!   shapes the cell alone with parley (no ligatures), with the buffers' font stack and its
//!   fallback, and reserves a slot in the atlas. A row's instances are hashed; a row whose
//!   hash is already on the GPU at the place it is to be drawn is not uploaded. When most
//!   rows moved by the same number of lines (a scroll) the ring of rows on the GPU is turned
//!   instead, so only the new rows are uploaded.
//! - **Per frame, GPU** ([`Grids::encode`]): new glyphs are drawn by vello into a scratch
//!   texture, all in one scene, and copied into the atlas; changed rows are written to the
//!   instance buffers; then one render pass draws every pane, a draw call each, into the
//!   texture vello has just drawn the frame into, before it is presented.
//!
//! A frame that shows no terminal does none of this.

mod sprites;

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::OnceLock;

use edom_core::{BufferId, WindowId};
use edom_terminal::snapshot::{Cell, CursorShape, GridSnapshot, Rgb, UnderlineStyle};
use parley::{FontContext, FontFamily, FontStyle, FontWeight, LayoutContext, StyleProperty};
use vello::kurbo::{Affine, Rect as KurboRect};
use vello::peniko::{Color, Fill, FontData};
use vello::wgpu;
use vello::{AaConfig, Glyph, RenderParams, Scene};

use crate::gpu::RenderError;
use crate::text::Text;
use crate::view::{Rect, Theme};

/// Bytes of one cell instance: glyph, foreground, background, flags, underline colour.
const CELL_BYTES: usize = 20;
/// `glyph` of a cell with nothing to draw but its background.
const NO_GLYPH: u32 = u32::MAX;
/// Width of the atlas in pixels; it grows in height.
const ATLAS_WIDTH: u32 = 2048;
const ATLAS_INITIAL_HEIGHT: u32 = 512;
/// Largest atlas height before it is emptied and filled again.
const ATLAS_MAX_HEIGHT: u32 = 8192;

/// What the terminal pass did, in units of work. Added up until taken
/// ([`crate::Renderer::take_stats`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TerminalStats {
    /// Rows whose cell instances were built again from the snapshot.
    pub rows_built: u64,
    /// Rows written to a GPU instance buffer.
    pub rows_uploaded: u64,
    /// Cells whose glyph was not cached and was shaped.
    pub glyphs_shaped: u64,
    /// Glyphs drawn into the atlas.
    pub glyphs_rasterised: u64,
    /// Times the atlas grew.
    pub atlas_grown: u64,
    /// Times the atlas was full at its largest and was emptied.
    pub atlas_resets: u64,
    /// Scrolls recognised: rows kept on the GPU and the ring turned.
    pub scrolls: u64,
    /// Panes drawn.
    pub panes: u64,
    /// Panes drawn under something of the interface (the slower way, see `lay_out_pane`).
    pub overlaid: u64,
}

impl std::ops::AddAssign for TerminalStats {
    fn add_assign(&mut self, other: TerminalStats) {
        self.rows_built += other.rows_built;
        self.rows_uploaded += other.rows_uploaded;
        self.glyphs_shaped += other.glyphs_shaped;
        self.glyphs_rasterised += other.glyphs_rasterised;
        self.atlas_grown += other.atlas_grown;
        self.atlas_resets += other.atlas_resets;
        self.scrolls += other.scrolls;
        self.panes += other.panes;
        self.overlaid += other.overlaid;
    }
}

/// The glyph atlas as it stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AtlasInfo {
    pub width: u32,
    pub height: u32,
    /// Glyphs and sprites in it.
    pub glyphs: usize,
}

/// A window that showed a terminal grid in the last frame. See
/// [`crate::Renderer::terminal_panes`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalPane {
    pub window: WindowId,
    pub buffer: BufferId,
    /// The box the terminal is shown in (the window's buffer area), in frame pixels.
    pub rect: Rect,
    /// Where the grid was drawn: from the box's top-left corner, as many cells as the grid
    /// has, cut to the box. Empty when nothing of it was visible.
    pub grid: Rect,
    /// Whole cells that fit in `rect`: the size to give the terminal (and its pty) so that
    /// it fills the window.
    pub cols: u16,
    pub rows: u16,
    /// Where the cursor was drawn, if it was.
    pub cursor: Option<Rect>,
}

/// What the view needs to know of a grid to lay a pane out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GridInfo {
    pub cols: u16,
    pub rows: u16,
    pub default_bg: Rgb,
    /// Column, row and width in cells of the cursor, and its shape, if it is in view.
    pub cursor: Option<(u16, u16, u16, CursorShape)>,
}

/// One pane to draw this frame, as the view laid it out.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PaneDraw {
    pub window: WindowId,
    pub buffer: BufferId,
    /// Top-left of the grid in frame pixels, on whole pixels.
    pub origin: (f32, f32),
    /// The part of the frame the pane may draw in.
    pub scissor: Rect,
    /// Column, row, width and shape of the cursor to draw, if any.
    pub cursor: Option<(u16, u16, u16, CursorShape)>,
    /// Draw under what vello drew (something is drawn over the pane) rather than over it.
    pub under: bool,
}

/// Lay out a window that shows a terminal grid and leave its place in vello's scene for
/// the pass. The part of the window's box the grid does not cover is filled with the grid's
/// default background.
///
/// What happens where the grid goes depends on `overlaid`: whether something of the
/// window's interface (a panel, a popup) is drawn over the pane.
///
/// - Not overlaid, the common case: vello draws nothing there, and the pass draws the grid
///   over what vello left, replacing it. This costs vello nothing.
/// - Overlaid: vello erases the grid's rectangle to transparent (destination-out), and the
///   pass draws under what is there, so what the scene draws after the pane stays above
///   the grid. vello pays for a blended layer over the whole grid (about 2 ms of GPU time
///   for a 200x60 grid at scale 2 on an M1 Pro, `docs/design/measurements.md`), so this is only
///   done when needed.
///
/// `offset` pixels of the first row are above the box (a view scrolled by pixels,
/// EN-0006): the grid is drawn that far up and cut at the box's edges by the scissor, so a
/// pixel's scroll changes only the uniform.
#[allow(clippy::too_many_arguments)]
pub(crate) fn lay_out_pane(
    scene: &mut Scene,
    window: WindowId,
    buffer: BufferId,
    area: KurboRect,
    clip: KurboRect,
    frame: (f32, f32),
    cell: (u32, u32),
    info: &GridInfo,
    offset: f32,
    focused: bool,
    lit: bool,
    overlaid: bool,
) -> (TerminalPane, PaneDraw) {
    use vello::kurbo::{BezPath, Shape};
    use vello::peniko::{BlendMode, Compose, Mix};
    let (cw, ch) = (f64::from(cell.0.max(1)), f64::from(cell.1.max(1)));
    let shown = area.intersect(clip);
    let origin = (area.x0.round(), (area.y0 - f64::from(offset)).round());
    let grid = KurboRect::new(
        origin.0,
        origin.1,
        origin.0 + cw * f64::from(info.cols),
        origin.1 + ch * f64::from(info.rows),
    )
    .intersect(shown);
    let to_rect = |r: KurboRect| {
        crate::leaf::pixel_rect(
            frame,
            r.x0 as f32,
            r.y0 as f32,
            r.width().max(0.0) as f32,
            r.height().max(0.0) as f32,
        )
    };
    let empty = Rect {
        x: 0,
        y: 0,
        width: 0,
        height: 0,
    };
    let scissor = to_rect(grid).unwrap_or(empty);
    let drawn = KurboRect::new(
        f64::from(scissor.x),
        f64::from(scissor.y),
        f64::from(scissor.x + scissor.width),
        f64::from(scissor.y + scissor.height),
    );
    // The window's box around the grid: the box with the grid cut out (even-odd).
    let bg = info.default_bg;
    let mut around = BezPath::new();
    around.extend(shown.path_elements(0.1));
    if scissor.width > 0 && scissor.height > 0 {
        around.extend(drawn.path_elements(0.1));
    }
    scene.fill(
        Fill::EvenOdd,
        Affine::IDENTITY,
        Color::from_rgb8(bg.r, bg.g, bg.b),
        None,
        &around,
    );
    if overlaid && scissor.width > 0 && scissor.height > 0 {
        // Destination-out with an opaque fill: what is under the grid is erased, and
        // nothing outside it (vello applies `Clear` to every tile the layer touches).
        scene.push_layer(
            Fill::NonZero,
            BlendMode::new(Mix::Normal, Compose::DestOut),
            1.0,
            Affine::IDENTITY,
            &drawn,
        );
        scene.fill(Fill::NonZero, Affine::IDENTITY, Color::BLACK, None, &drawn);
        scene.pop_layer();
    }
    let cursor = info.cursor.map(|(col, row, span, shape)| {
        let shape = if focused {
            shape
        } else {
            CursorShape::HollowBlock
        };
        (col, row, span, shape)
    });
    let cursor_rect = cursor.and_then(|(col, row, span, _)| {
        let x = origin.0 + cw * f64::from(col);
        let y = origin.1 + ch * f64::from(row);
        to_rect(KurboRect::new(x, y, x + cw * f64::from(span), y + ch).intersect(grid))
    });
    // A dark spell of the blinking cursor draws no live cursor; its place is still
    // reported (spec/engine/rendering#R90).
    let cursor = cursor.filter(|_| lit || !focused);
    let fit = |size: f64, cell: f64| (size.max(0.0) / cell).floor().min(f64::from(u16::MAX)) as u16;
    let pane = TerminalPane {
        window,
        buffer,
        rect: to_rect(area).unwrap_or(empty),
        grid: scissor,
        cols: fit(area.width(), cw),
        rows: fit(area.height(), ch),
        cursor: cursor_rect,
    };
    let draw = PaneDraw {
        window,
        buffer,
        origin: (origin.0 as f32, origin.1 as f32),
        scissor,
        cursor,
        under: overlaid,
    };
    (pane, draw)
}

/// The pixel geometry glyphs are rasterised at. A change empties the atlas.
#[derive(Debug, Clone, PartialEq)]
struct GridMetrics {
    cell_w: u32,
    cell_h: u32,
    baseline: f32,
    font_px: f32,
    family: String,
}

/// Where a glyph is in the atlas and whether it carries its own colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Slot {
    xy: u32,
    color: bool,
}

/// What a cell's glyph is looked up by.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum GlyphKey {
    Char(char, u8),
    Cluster(Box<str>, u8),
    /// A box-drawing or block character, the same in every style.
    Sprite(char),
}

/// A glyph waiting to be drawn into the atlas.
struct Pending {
    x: u32,
    y: u32,
    span: u32,
    draw: SpriteDraw,
}

enum SpriteDraw {
    Glyphs { runs: Vec<Run>, offset: f32 },
    Box(char),
}

struct Run {
    font: FontData,
    size: f32,
    coords: Vec<vello::NormalizedCoord>,
    glyphs: Vec<Glyph>,
    skew: Option<f32>,
}

/// The CPU side of the atlas: which glyph is where, and where the next one goes.
struct Glyphs {
    /// Glyphs of the ASCII characters, per style (bold, italic): 128 * 4 entries, `None`
    /// for not looked up yet.
    ascii: Vec<Option<Option<Slot>>>,
    map: HashMap<GlyphKey, Option<Slot>>,
    /// Whether a font has colour glyphs, by its data's id and index.
    color_fonts: HashMap<(u64, u32), bool>,
    pending: Vec<Pending>,
    /// Next free slot, in cells.
    next: (u32, u32),
    count: usize,
    width: u32,
    height: u32,
    /// The height the atlas texture on the GPU should have.
    max_height: u32,
}

impl Glyphs {
    fn new() -> Glyphs {
        Glyphs {
            ascii: vec![None; 128 * 4],
            map: HashMap::new(),
            color_fonts: HashMap::new(),
            pending: Vec::new(),
            next: (0, 0),
            count: 0,
            width: ATLAS_WIDTH,
            height: ATLAS_INITIAL_HEIGHT,
            max_height: ATLAS_MAX_HEIGHT,
        }
    }

    /// Forget every glyph; the texture keeps its size and is drawn over.
    fn clear(&mut self) {
        self.ascii.fill(None);
        self.map.clear();
        self.pending.clear();
        self.next = (0, 0);
        self.count = 0;
    }

    /// A slot `span` cells wide, growing the atlas if it is full. `None` when it is full at
    /// its largest.
    fn allocate(
        &mut self,
        span: u32,
        metrics: &GridMetrics,
        stats: &mut TerminalStats,
    ) -> Option<(u32, u32)> {
        let columns = (self.width / metrics.cell_w).max(1);
        let (mut col, mut row) = self.next;
        if col + span > columns {
            col = 0;
            row += 1;
        }
        while (row + 1) * metrics.cell_h > self.height {
            if self.height * 2 > self.max_height {
                return None;
            }
            self.height *= 2;
            stats.atlas_grown += 1;
        }
        self.next = (col + span, row);
        self.count += 1;
        Some((col * metrics.cell_w, row * metrics.cell_h))
    }
}

/// The GPU side of one grid.
struct GridBuffer {
    buffer: wgpu::Buffer,
    /// Cells it holds.
    cells: usize,
    /// Counts up whenever `buffer` is replaced, so that bind groups follow.
    epoch: u64,
}

/// One terminal buffer's grid.
struct Grid {
    snapshot: GridSnapshot,
    /// Screen rows whose instances are to be built again.
    rebuild: Vec<bool>,
    /// Instances by screen row: `cols * rows * CELL_BYTES`.
    cpu: Vec<u8>,
    /// Hash of each screen row's instances.
    hashes: Vec<u64>,
    /// Hash of the instances in each slot of the GPU buffer; 0 for unknown.
    resident: Vec<u64>,
    /// The slot screen row 0 is in.
    base: u32,
    /// Slots to write and the screen row each gets, found by `prepare`.
    uploads: Vec<(u32, u32)>,
    gpu: Option<GridBuffer>,
}

impl Grid {
    fn new(snapshot: &GridSnapshot) -> Grid {
        let mut grid = Grid {
            snapshot: snapshot.clone(),
            rebuild: Vec::new(),
            cpu: Vec::new(),
            hashes: Vec::new(),
            resident: Vec::new(),
            base: 0,
            uploads: Vec::new(),
            gpu: None,
        };
        grid.reshape();
        grid
    }

    /// Size everything for the snapshot's dimensions, all rows to build and upload.
    fn reshape(&mut self) {
        let (cols, rows) = (
            usize::from(self.snapshot.cols),
            usize::from(self.snapshot.rows),
        );
        self.rebuild.clear();
        self.rebuild.resize(rows, true);
        self.cpu.clear();
        self.cpu.resize(cols * rows * CELL_BYTES, 0);
        self.hashes.clear();
        self.hashes.resize(rows, 0);
        self.resident.clear();
        self.resident.resize(rows, 0);
        self.base = 0;
        self.uploads.clear();
    }

    fn rebuild_all(&mut self) {
        self.rebuild.fill(true);
        self.resident.fill(0);
    }

    fn info(&self) -> GridInfo {
        let snapshot = &self.snapshot;
        GridInfo {
            cols: snapshot.cols,
            rows: snapshot.rows,
            default_bg: snapshot.default_bg,
            cursor: snapshot.cursor.filter(|c| c.visible).map(|c| {
                let wide = snapshot.cell(c.col, c.row).is_some_and(|cell| cell.wide);
                (c.col, c.row, if wide { 2 } else { 1 }, c.shape)
            }),
        }
    }
}

/// Colours the pass takes from the theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct GridColors {
    selection: Rgb,
    cursor: Rgb,
    cursor_text: Rgb,
}

/// Every terminal grid the renderer knows, the glyph atlas, and the GPU pass.
pub(crate) struct Grids {
    grids: HashMap<BufferId, Grid>,
    glyphs: Glyphs,
    layouts: LayoutContext<()>,
    metrics: Option<GridMetrics>,
    colors: GridColors,
    /// This frame's panes.
    panes: Vec<PaneDraw>,
    gpu: Option<PassGpu>,
    stats: TerminalStats,
    text: String,
    /// Pending glyphs were taken for an encoder not yet submitted: a panic left the atlas
    /// naming slots never drawn, so the next use forgets them (spec/engine/rendering.md#R88).
    unsubmitted: bool,
}

impl Default for Grids {
    fn default() -> Grids {
        Grids::new()
    }
}

impl Grids {
    pub fn new() -> Grids {
        let theme = Theme::default();
        Grids {
            grids: HashMap::new(),
            glyphs: Glyphs::new(),
            layouts: LayoutContext::new(),
            metrics: None,
            colors: GridColors {
                selection: Rgb::from_u32(theme.selection),
                cursor: Rgb::from_u32(theme.cursor),
                cursor_text: Rgb::from_u32(theme.cursor_text),
            },
            panes: Vec::new(),
            gpu: None,
            stats: TerminalStats::default(),
            text: String::new(),
            unsubmitted: false,
        }
    }

    /// Take a new snapshot of `buffer`'s grid. Only its dirty rows are copied when it
    /// follows the one taken before (the next generation, the same size); otherwise all of
    /// it. Returns what the view needs to lay the grid out.
    pub fn set_grid(&mut self, buffer: BufferId, snapshot: &GridSnapshot) -> GridInfo {
        self.forget_unsubmitted();
        let grid = match self.grids.get_mut(&buffer) {
            Some(grid) => grid,
            None => {
                let grid = Grid::new(snapshot);
                return self.grids.entry(buffer).or_insert(grid).info();
            }
        };
        let old = &grid.snapshot;
        let follows = snapshot.generation == old.generation + 1
            && (snapshot.cols, snapshot.rows) == (old.cols, old.rows)
            && (snapshot.default_fg, snapshot.default_bg) == (old.default_fg, old.default_bg)
            && snapshot.dirty_rows.len() == usize::from(snapshot.rows);
        if follows {
            let cols = usize::from(snapshot.cols);
            for row in snapshot.dirty() {
                let at = usize::from(row) * cols;
                grid.snapshot.cells[at..at + cols].clone_from_slice(&snapshot.cells[at..at + cols]);
                grid.rebuild[usize::from(row)] = true;
            }
            grid.snapshot.cursor = snapshot.cursor;
            grid.snapshot.generation = snapshot.generation;
            grid.snapshot.dirty_rows.clone_from(&snapshot.dirty_rows);
        } else {
            let reshape = (snapshot.cols, snapshot.rows) != (old.cols, old.rows);
            grid.snapshot.clone_from(snapshot);
            if reshape {
                grid.reshape();
            } else {
                // Same size: every row is built again, but rows that come out as they were
                // are not uploaded.
                grid.rebuild.fill(true);
            }
        }
        grid.info()
    }

    pub fn remove_grid(&mut self, buffer: BufferId) {
        self.grids.remove(&buffer);
    }

    /// The buffers that have a grid.
    pub fn buffers(&self) -> Vec<BufferId> {
        self.grids.keys().copied().collect()
    }

    pub fn take_stats(&mut self) -> TerminalStats {
        std::mem::take(&mut self.stats)
    }

    pub fn atlas(&self) -> AtlasInfo {
        AtlasInfo {
            width: self.glyphs.width,
            height: self.glyphs.height,
            glyphs: self.glyphs.count,
        }
    }

    /// The CPU part of a frame: bring the instances of every grid in `panes` up to date
    /// and find what to upload. `text` is the buffers' font setup; `cell` the grid's cell
    /// size in whole pixels and `baseline` from a cell's top.
    pub fn prepare(
        &mut self,
        panes: &[PaneDraw],
        text: &mut Text,
        theme: &Theme,
        cell: (u32, u32),
        baseline: f32,
    ) {
        self.panes.clear();
        self.panes.extend_from_slice(panes);
        if panes.is_empty() {
            return;
        }
        let colors = GridColors {
            selection: Rgb::from_u32(theme.selection),
            cursor: Rgb::from_u32(theme.cursor),
            cursor_text: Rgb::from_u32(theme.cursor_text),
        };
        if colors != self.colors {
            self.colors = colors;
            for grid in self.grids.values_mut() {
                grid.rebuild.fill(true);
            }
        }
        let (fonts, family, font_px) = text.font_setup();
        let metrics = GridMetrics {
            cell_w: cell.0.max(1),
            cell_h: cell.1.max(1),
            baseline,
            font_px,
            family: family.to_owned(),
        };
        if self.metrics.as_ref() != Some(&metrics) {
            self.glyphs.clear();
            self.metrics = Some(metrics);
            for grid in self.grids.values_mut() {
                grid.rebuild_all();
            }
        }
        // Twice at most: a full atlas is emptied and the frame's grids built again.
        for _ in 0..2 {
            if self.build_rows(fonts, family) {
                break;
            }
            self.stats.atlas_resets += 1;
            self.glyphs.clear();
            for grid in self.grids.values_mut() {
                grid.rebuild_all();
            }
        }
        for buffer in panes.iter().map(|pane| pane.buffer) {
            if let Some(grid) = self.grids.get_mut(&buffer) {
                plan_uploads(grid, &mut self.stats);
            }
        }
    }

    /// Build the rows marked for rebuilding in every grid shown. False if the atlas ran
    /// out of room.
    fn build_rows(&mut self, fonts: &mut FontContext, family: &str) -> bool {
        let Grids {
            grids,
            glyphs,
            layouts,
            metrics,
            colors,
            panes,
            stats,
            text,
            ..
        } = self;
        let metrics = metrics.as_ref().expect("set in prepare");
        let mut lookup = Lookup {
            glyphs,
            layouts,
            fonts,
            family,
            metrics,
            stats,
            text,
            full: false,
        };
        for (i, pane) in panes.iter().enumerate() {
            if panes[..i].iter().any(|other| other.buffer == pane.buffer) {
                continue;
            }
            let Some(grid) = grids.get_mut(&pane.buffer) else {
                continue;
            };
            let cols = usize::from(grid.snapshot.cols);
            for row in 0..usize::from(grid.snapshot.rows) {
                if !grid.rebuild[row] {
                    continue;
                }
                let cells = &grid.snapshot.cells[row * cols..(row + 1) * cols];
                let out = &mut grid.cpu[row * cols * CELL_BYTES..(row + 1) * cols * CELL_BYTES];
                build_row(cells, out, colors, &mut lookup);
                if lookup.full {
                    return false;
                }
                grid.hashes[row] = hash_row(out);
                grid.rebuild[row] = false;
                lookup.stats.rows_built += 1;
            }
        }
        true
    }

    /// The GPU part of a frame: rasterise new glyphs, upload changed rows and draw every
    /// pane into `target`, which vello has drawn the frame into. Does nothing when no pane
    /// is shown.
    pub fn encode(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        vello: &mut vello::Renderer,
        target: &wgpu::TextureView,
        frame: (u32, u32),
    ) -> Result<(), RenderError> {
        if self.panes.is_empty() {
            return Ok(());
        }
        // As after a failed pass: a pass that panicked before its submission is recovered
        // from here if no grid was set since (R88).
        self.forget_unsubmitted();
        let Some(metrics) = self.metrics.clone() else {
            return Ok(());
        };
        // See spec/engine/rendering#R66.
        // The atlas grows no higher than the device allows, and one already higher fails
        // the frame rather than reach wgpu.
        let max = device.limits().max_texture_dimension_2d;
        self.glyphs.max_height = self.glyphs.max_height.min(max);
        if self.glyphs.height > max || self.glyphs.width > max {
            return Err(RenderError::Gpu(format!(
                "the terminal atlas of {}x{} exceeds the GPU's maximum texture size of {max}",
                self.glyphs.width, self.glyphs.height
            )));
        }
        let gpu = self.gpu.get_or_insert_with(|| PassGpu::new(device));
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("edom terminal"),
        });
        gpu.ensure_atlas(device, &mut encoder, self.glyphs.width, self.glyphs.height);
        // Until the submission below, the atlas's new slots and a grown atlas's copy are
        // only in this encoder (R88).
        self.unsubmitted = true;
        if !self.glyphs.pending.is_empty() {
            let pending = std::mem::take(&mut self.glyphs.pending);
            self.stats.glyphs_rasterised += pending.len() as u64;
            gpu.rasterise(device, queue, vello, &mut encoder, &pending, &metrics)?;
        }
        for (i, pane) in self.panes.iter().enumerate() {
            if self.panes[..i]
                .iter()
                .any(|other| other.buffer == pane.buffer)
            {
                continue;
            }
            if let Some(grid) = self.grids.get_mut(&pane.buffer) {
                upload(device, queue, grid, &mut self.stats);
            }
        }
        let theme = self.colors;
        let mut draws = Vec::with_capacity(self.panes.len());
        for pane in &self.panes {
            let Some(grid) = self.grids.get(&pane.buffer) else {
                continue;
            };
            let Some(buffer) = grid.gpu.as_ref() else {
                continue;
            };
            if pane.scissor.width == 0 || pane.scissor.height == 0 || grid.snapshot.cols == 0 {
                continue;
            }
            let uniform = pane_uniform(pane, grid, &metrics, frame, theme);
            let bind =
                gpu.pane_bind_group(device, queue, pane.window, pane.buffer, buffer, &uniform);
            let cells = u32::from(grid.snapshot.cols) * u32::from(grid.snapshot.rows);
            draws.push((bind, pane.scissor, cells, pane.under));
        }
        gpu.retain_panes(&self.panes);
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("edom terminal grid"),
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
            for (bind, scissor, cells, under) in &draws {
                pass.set_pipeline(match under {
                    true => &gpu.under,
                    false => &gpu.over,
                });
                pass.set_scissor_rect(scissor.x, scissor.y, scissor.width, scissor.height);
                pass.set_bind_group(0, bind, &[]);
                pass.draw(0..4, 0..*cells);
                self.stats.panes += 1;
                self.stats.overlaid += u64::from(*under);
            }
        }
        queue.submit([encoder.finish()]);
        self.unsubmitted = false;
        Ok(())
    }

    /// An earlier [`Grids::encode`] took pending glyphs and never submitted them (it
    /// panicked): every slot is forgotten and every grid rebuilt before one is named again
    /// (spec/engine/rendering.md#R88).
    fn forget_unsubmitted(&mut self) {
        if self.unsubmitted {
            self.drop_gpu();
        }
    }

    /// Forget everything on the GPU (the device changed).
    pub fn drop_gpu(&mut self) {
        self.unsubmitted = false;
        self.gpu = None;
        self.glyphs.clear();
        self.metrics = None;
        for grid in self.grids.values_mut() {
            grid.gpu = None;
            grid.rebuild_all();
        }
    }
}

/// The terminal grids drawn at each display scale the frames are at: a [`Grids`] each,
/// with its own glyph atlas and GPU pass, so that a terminal shown in a frame on a 1x
/// display and in one on a 2x display is drawn crisply in both, and drawing one does not
/// empty the other's atlas. Every snapshot goes to each scale's grids.
pub(crate) struct ScaledGrids {
    /// By the scale's bits.
    scales: Vec<(u32, Grids)>,
}

impl Default for ScaledGrids {
    fn default() -> ScaledGrids {
        ScaledGrids::new()
    }
}

impl ScaledGrids {
    pub fn new() -> ScaledGrids {
        ScaledGrids { scales: Vec::new() }
    }

    /// The grids drawn at `scale`, made with every terminal's latest snapshot the first time.
    pub fn at(&mut self, scale: f32) -> &mut Grids {
        let key = scale.to_bits();
        let at = match self.scales.iter().position(|(k, _)| *k == key) {
            Some(at) => at,
            None => {
                let mut grids = Grids::new();
                if let Some((_, other)) = self.scales.first() {
                    for (buffer, grid) in &other.grids {
                        grids.set_grid(*buffer, &grid.snapshot);
                    }
                }
                self.scales.push((key, grids));
                self.scales.len() - 1
            }
        };
        &mut self.scales[at].1
    }

    /// Keep only the grids of these scales, the ones frames are drawn at.
    pub fn retain(&mut self, scales: &[f32]) {
        let keep: Vec<u32> = scales.iter().map(|s| s.to_bits()).collect();
        if self.scales.len() > 1 {
            self.scales.retain(|(k, _)| keep.contains(k));
        }
    }

    /// The scales there are grids for.
    pub fn scales(&self) -> Vec<f32> {
        self.scales
            .iter()
            .map(|(k, _)| f32::from_bits(*k))
            .collect()
    }

    /// [`Grids::set_grid`] at every scale; a renderer with none yet makes those of scale 1.
    pub fn set_grid(&mut self, buffer: BufferId, snapshot: &GridSnapshot) -> GridInfo {
        if self.scales.is_empty() {
            self.at(1.0);
        }
        let mut info = None;
        for (_, grids) in &mut self.scales {
            info = Some(grids.set_grid(buffer, snapshot));
        }
        info.expect("there is a scale")
    }

    pub fn remove_grid(&mut self, buffer: BufferId) {
        for (_, grids) in &mut self.scales {
            grids.remove_grid(buffer);
        }
    }

    pub fn buffers(&self) -> Vec<BufferId> {
        self.scales
            .first()
            .map(|(_, grids)| grids.buffers())
            .unwrap_or_default()
    }

    /// Every scale's counts, added up.
    pub fn take_stats(&mut self) -> TerminalStats {
        let mut stats = TerminalStats::default();
        for (_, grids) in &mut self.scales {
            stats += grids.take_stats();
        }
        stats
    }

    /// The atlas of `scale`, empty if nothing was drawn at it.
    pub fn atlas(&self, scale: f32) -> AtlasInfo {
        let key = scale.to_bits();
        self.scales.iter().find(|(k, _)| *k == key).map_or(
            AtlasInfo {
                width: 0,
                height: 0,
                glyphs: 0,
            },
            |(_, grids)| grids.atlas(),
        )
    }

    pub fn drop_gpu(&mut self) {
        for (_, grids) in &mut self.scales {
            grids.drop_gpu();
        }
    }
}

/// What building a row needs to find glyphs.
struct Lookup<'a> {
    glyphs: &'a mut Glyphs,
    layouts: &'a mut LayoutContext<()>,
    fonts: &'a mut FontContext,
    family: &'a str,
    metrics: &'a GridMetrics,
    stats: &'a mut TerminalStats,
    text: &'a mut String,
    /// The atlas ran out of room.
    full: bool,
}

impl Lookup<'_> {
    fn slot(&mut self, cell: &Cell) -> Option<Slot> {
        if cell.invisible || cell.is_blank() {
            return None;
        }
        let style = u8::from(cell.bold) | u8::from(cell.italic) << 1;
        let span = if cell.wide { 2 } else { 1 };
        if cell.extra.is_none() && cell.ch.is_ascii() {
            let at = usize::from(cell.ch as u8) * 4 + usize::from(style);
            if let Some(found) = self.glyphs.ascii[at] {
                return found;
            }
            let found = self.make(GlyphKey::Char(cell.ch, style), cell, span);
            if !self.full {
                self.glyphs.ascii[at] = Some(found);
            }
            return found;
        }
        let key = match &cell.extra {
            None if sprites::is_sprite(cell.ch) => GlyphKey::Sprite(cell.ch),
            None => GlyphKey::Char(cell.ch, style | u8::from(cell.wide) << 2),
            Some(_) => {
                cell.text_into(self.text);
                GlyphKey::Cluster(self.text.as_str().into(), style | u8::from(cell.wide) << 2)
            }
        };
        if let Some(found) = self.glyphs.map.get(&key) {
            return *found;
        }
        let found = self.make(key.clone(), cell, span);
        if !self.full {
            self.glyphs.map.insert(key, found);
        }
        found
    }

    /// Shape the glyph of `key` and reserve its slot.
    fn make(&mut self, key: GlyphKey, cell: &Cell, span: u32) -> Option<Slot> {
        self.stats.glyphs_shaped += 1;
        let (draw, color) = match key {
            GlyphKey::Sprite(ch) => (SpriteDraw::Box(ch), false),
            _ => {
                cell.text_into(self.text);
                self.shape(cell.bold, cell.italic, span)?
            }
        };
        let Some((x, y)) = self.glyphs.allocate(span, self.metrics, self.stats) else {
            self.full = true;
            return None;
        };
        self.glyphs.pending.push(Pending { x, y, span, draw });
        Some(Slot {
            xy: x | y << 16,
            color,
        })
    }

    /// Shape the text in `self.text` alone, in the buffers' font stack, and say whether it
    /// came out in a colour font.
    fn shape(&mut self, bold: bool, italic: bool, span: u32) -> Option<(SpriteDraw, bool)> {
        let text = self.text.as_str();
        let mut builder = self.layouts.ranged_builder(self.fonts, text, 1.0, true);
        builder.push_default(StyleProperty::FontFamily(FontFamily::Source(
            Cow::Borrowed(self.family),
        )));
        builder.push_default(StyleProperty::FontSize(self.metrics.font_px));
        if bold {
            builder.push_default(StyleProperty::FontWeight(FontWeight::BOLD));
        }
        if italic {
            builder.push_default(StyleProperty::FontStyle(FontStyle::Italic));
        }
        let mut layout = builder.build(text);
        layout.break_all_lines(None);
        let mut runs = Vec::new();
        let mut advance = 0.0;
        let mut color = false;
        for line in layout.lines() {
            for item in line.items() {
                let parley::PositionedLayoutItem::GlyphRun(glyph_run) = item else {
                    continue;
                };
                let run = glyph_run.run();
                let font = run.font().clone();
                color |= *self
                    .glyphs
                    .color_fonts
                    .entry((font.data.id(), font.index))
                    .or_insert_with(|| has_color_tables(font.data.data(), font.index));
                let mut x = glyph_run.offset();
                let glyphs = glyph_run
                    .glyphs()
                    .map(|glyph| {
                        let positioned = Glyph {
                            id: glyph.id,
                            x: x + glyph.x,
                            y: glyph.y,
                        };
                        x += glyph.advance;
                        positioned
                    })
                    .collect::<Vec<_>>();
                advance = f32::max(advance, x);
                runs.push(Run {
                    font,
                    size: run.font_size(),
                    coords: run
                        .normalized_coords()
                        .iter()
                        .map(|c| c.to_bits())
                        .collect(),
                    glyphs,
                    skew: run.synthesis().skew(),
                });
            }
        }
        if runs.iter().all(|run| run.glyphs.is_empty()) {
            return None;
        }
        // Centred in its cells: a glyph a little wider or narrower than the cell (the
        // primary font's advance is not a whole pixel; a fallback font's is anything) is
        // cut evenly on both sides.
        let width = (span * self.metrics.cell_w) as f32;
        let offset = ((width - advance) / 2.0).round();
        Some((SpriteDraw::Glyphs { runs, offset }, color))
    }
}

/// Whether an OpenType font (or the font `index` of a collection) has colour glyph tables
/// (COLR, sbix, CBDT): emoji fonts. Read from the table directory; no parsing beyond it.
pub(crate) fn has_color_tables(data: &[u8], index: u32) -> bool {
    let u32_at = |at: usize| -> Option<u32> {
        data.get(at..at + 4)
            .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    };
    let u16_at = |at: usize| -> Option<u16> {
        data.get(at..at + 2)
            .map(|b| u16::from_be_bytes([b[0], b[1]]))
    };
    let mut start = 0usize;
    if data.get(0..4) == Some(b"ttcf") {
        let Some(offset) = u32_at(12 + 4 * index as usize) else {
            return false;
        };
        start = offset as usize;
    }
    let Some(tables) = u16_at(start + 4) else {
        return false;
    };
    (0..usize::from(tables)).any(|i| {
        let at = start + 12 + 16 * i;
        matches!(data.get(at..at + 4), Some(b"COLR" | b"sbix" | b"CBDT"))
    })
}

fn pack(rgb: Rgb) -> u32 {
    u32::from(rgb.r) | u32::from(rgb.g) << 8 | u32::from(rgb.b) << 16 | 0xFF << 24
}

fn mix(a: Rgb, b: Rgb) -> Rgb {
    let half = |x: u8, y: u8| ((u16::from(x) + u16::from(y)) / 2) as u8;
    Rgb::new(half(a.r, b.r), half(a.g, b.g), half(a.b, b.b))
}

/// Turn one row of cells into instances.
fn build_row(cells: &[Cell], out: &mut [u8], colors: &GridColors, lookup: &mut Lookup<'_>) {
    let cell_w = lookup.metrics.cell_w;
    let mut previous: Option<Slot> = None;
    let mut previous_fg = Rgb::default();
    for (cell, bytes) in cells.iter().zip(out.as_chunks_mut::<CELL_BYTES>().0) {
        let (mut fg, mut bg) = match cell.inverse {
            true => (cell.bg, cell.fg),
            false => (cell.fg, cell.bg),
        };
        if cell.faint {
            fg = mix(fg, bg);
        }
        if cell.selected {
            bg = colors.selection;
        }
        // The second half of a wide character shows the second half of its glyph.
        let slot = if cell.wide_spacer {
            if previous.is_some() {
                fg = previous_fg;
            }
            previous.map(|slot| Slot {
                xy: slot.xy + cell_w,
                ..slot
            })
        } else {
            lookup.slot(cell)
        };
        previous = if cell.wide { slot } else { None };
        previous_fg = fg;
        let underline = match cell.underline {
            UnderlineStyle::None => 0,
            UnderlineStyle::Single => 1,
            UnderlineStyle::Double => 2,
            UnderlineStyle::Curly => 3,
            UnderlineStyle::Dotted => 4,
            UnderlineStyle::Dashed => 5,
        };
        let flags = u32::from(slot.is_some_and(|slot| slot.color))
            | underline << 1
            | u32::from(cell.strikethrough) << 4;
        let words = [
            slot.map_or(NO_GLYPH, |slot| slot.xy),
            pack(fg),
            pack(bg),
            flags,
            pack(cell.underline_color.unwrap_or(fg)),
        ];
        for (word, at) in words.iter().zip(bytes.as_chunks_mut::<4>().0) {
            at.copy_from_slice(&word.to_le_bytes());
        }
    }
}

/// FNV-1a over a row's bytes, never 0 (0 stands for "unknown").
fn hash_row(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for chunk in bytes.as_chunks::<4>().0 {
        let word = u32::from_le_bytes(*chunk);
        hash = (hash ^ u64::from(word)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash | 1
}

/// Decide which slots to write: rows whose instances are not already on the GPU where they
/// are to be drawn. If most rows' contents are on the GPU a few slots away, the content
/// scrolled: the ring of slots is turned so those rows stay.
fn plan_uploads(grid: &mut Grid, stats: &mut TerminalStats) {
    grid.uploads.clear();
    let rows = grid.snapshot.rows as usize;
    if rows == 0 {
        return;
    }
    let slot_of = |base: u32, row: usize| ((row as u32 + base) % rows as u32) as usize;
    let stale: Vec<usize> = (0..rows)
        .filter(|&row| grid.resident[slot_of(grid.base, row)] != grid.hashes[row])
        .collect();
    if stale.is_empty() {
        return;
    }
    if stale.len() > 2 && rows > 2 {
        // Where each stale row's content is on the GPU now, if anywhere: vote for the
        // distance it moved.
        let mut at: HashMap<u64, usize> = HashMap::with_capacity(rows);
        for row in 0..rows {
            at.entry(grid.resident[slot_of(grid.base, row)])
                .or_insert(row);
        }
        let mut votes: HashMap<usize, usize> = HashMap::new();
        for &row in &stale {
            if let Some(&old) = at.get(&grid.hashes[row]) {
                if old != row {
                    *votes.entry((old + rows - row) % rows).or_default() += 1;
                }
            }
        }
        if let Some((shift, count)) = votes.into_iter().max_by_key(|(_, count)| *count) {
            let base = (grid.base + shift as u32) % rows as u32;
            let still_stale = (0..rows)
                .filter(|&row| grid.resident[slot_of(base, row)] != grid.hashes[row])
                .count();
            if count >= 2 && still_stale < stale.len() {
                grid.base = base;
                stats.scrolls += 1;
            }
        }
    }
    for row in 0..rows {
        let slot = slot_of(grid.base, row);
        if grid.resident[slot] != grid.hashes[row] {
            grid.uploads.push((slot as u32, row as u32));
        }
    }
}

/// Write the planned rows to the grid's GPU buffer, making the buffer if it is missing or
/// of the wrong size (then every row is written).
fn upload(device: &wgpu::Device, queue: &wgpu::Queue, grid: &mut Grid, stats: &mut TerminalStats) {
    let cols = usize::from(grid.snapshot.cols);
    let rows = usize::from(grid.snapshot.rows);
    let cells = (cols * rows).max(1);
    if grid.gpu.as_ref().is_none_or(|gpu| gpu.cells != cells) {
        // Unique across grids and their lifetimes: a bind group made for a buffer that is
        // gone must never look current.
        static EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let epoch = EPOCH.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        grid.gpu = Some(GridBuffer {
            buffer: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("edom terminal cells"),
                size: (cells * CELL_BYTES) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            cells,
            epoch,
        });
        grid.resident.fill(0);
        grid.uploads = (0..rows)
            .map(|row| (((row as u32 + grid.base) % rows.max(1) as u32), row as u32))
            .collect();
    }
    let buffer = &grid.gpu.as_ref().expect("made above").buffer;
    let row_bytes = cols * CELL_BYTES;
    for &(slot, row) in &grid.uploads {
        let (slot, row) = (slot as usize, row as usize);
        queue.write_buffer(
            buffer,
            (slot * row_bytes) as u64,
            &grid.cpu[row * row_bytes..(row + 1) * row_bytes],
        );
        grid.resident[slot] = grid.hashes[row];
        stats.rows_uploaded += 1;
    }
    grid.uploads.clear();
}

/// Bytes of the uniform block (`Pane` in the shader): seven vectors of four.
const UNIFORM_BYTES: usize = 7 * 16;

fn pane_uniform(
    pane: &PaneDraw,
    grid: &Grid,
    metrics: &GridMetrics,
    frame: (u32, u32),
    colors: GridColors,
) -> [u8; UNIFORM_BYTES] {
    let (cw, ch) = (metrics.cell_w as f32, metrics.cell_h as f32);
    // Lines in whole pixels, about a fourteenth of the font size: one pixel at 14 points
    // and scale 1, two at scale 2.
    let t = (metrics.font_px / 14.0).round().max(1.0);
    let underline = (metrics.baseline + t).min(ch - t);
    let strike = (metrics.baseline - (metrics.font_px * 0.3).round()).max(0.0);
    let bar = (2.0 * metrics.font_px / 14.0).round().max(1.0);
    let cursor = match pane.cursor {
        Some((col, row, span, shape)) => {
            let shape = match shape {
                CursorShape::Block => 1,
                CursorShape::Bar => 2,
                CursorShape::Underline => 3,
                CursorShape::HollowBlock => 4,
            };
            [u32::from(col), u32::from(row), shape, u32::from(span)]
        }
        None => [0; 4],
    };
    let color = |rgb: Rgb| {
        [
            f32::from(rgb.r) / 255.0,
            f32::from(rgb.g) / 255.0,
            f32::from(rgb.b) / 255.0,
            1.0,
        ]
    };
    let floats: [[f32; 4]; 3] = [
        [pane.origin.0, pane.origin.1, cw, ch],
        [frame.0 as f32, frame.1 as f32, underline, t],
        [strike, t, bar, 0.0],
    ];
    let words: [[u32; 4]; 2] = [
        [
            u32::from(grid.snapshot.cols),
            u32::from(grid.snapshot.rows),
            grid.base,
            0,
        ],
        cursor,
    ];
    let mut out = [0u8; UNIFORM_BYTES];
    let mut at = 0;
    let mut put = |bytes: [u8; 4]| {
        out[at..at + 4].copy_from_slice(&bytes);
        at += 4;
    };
    for v in floats {
        v.iter().for_each(|f| put(f.to_le_bytes()));
    }
    for v in words {
        v.iter().for_each(|u| put(u.to_le_bytes()));
    }
    for v in [color(colors.cursor), color(colors.cursor_text)] {
        v.iter().for_each(|f| put(f.to_le_bytes()));
    }
    out
}

/// The pass's GPU objects.
struct PassGpu {
    /// Draws the grid over what vello drew, replacing it.
    over: wgpu::RenderPipeline,
    /// Draws the grid under what vello drew, where vello left it transparent.
    under: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    atlas: wgpu::Texture,
    atlas_view: wgpu::TextureView,
    /// Counts up whenever the atlas texture is replaced.
    atlas_epoch: u64,
    scratch: Option<wgpu::Texture>,
    panes: HashMap<WindowId, PaneGpu>,
}

struct PaneGpu {
    uniform: wgpu::Buffer,
    bind: wgpu::BindGroup,
    /// What `bind` refers to: the terminal buffer, its GPU buffer's epoch, the atlas epoch.
    bound: (BufferId, u64, u64),
}

fn shader_source() -> &'static str {
    static SOURCE: OnceLock<&'static str> = OnceLock::new();
    SOURCE.get_or_init(|| include_str!("termgrid.wgsl"))
}

fn atlas_texture(device: &wgpu::Device, width: u32, height: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("edom terminal atlas"),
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

impl PassGpu {
    fn new(device: &wgpu::Device) -> PassGpu {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("edom terminal grid"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(shader_source())),
        });
        let stages = wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT;
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("edom terminal grid"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: stages,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: stages,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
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
            label: Some("edom terminal grid"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        // Under what vello drew: the pane's pixels are transparent there, and vello's
        // colours are not premultiplied, so src * (1 - dst.a) + dst * dst.a.
        let blend = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::OneMinusDstAlpha,
                dst_factor: wgpu::BlendFactor::DstAlpha,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::Zero,
                operation: wgpu::BlendOperation::Add,
            },
        };
        let pipeline = |blend: Option<wgpu::BlendState>| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("edom terminal grid"),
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
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let atlas = atlas_texture(device, ATLAS_WIDTH, ATLAS_INITIAL_HEIGHT);
        let atlas_view = atlas.create_view(&wgpu::TextureViewDescriptor::default());
        PassGpu {
            over: pipeline(None),
            under: pipeline(Some(blend)),
            layout,
            atlas,
            atlas_view,
            atlas_epoch: 0,
            scratch: None,
            panes: HashMap::new(),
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
        self.atlas_epoch += 1;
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
        metrics: &GridMetrics,
    ) -> Result<(), RenderError> {
        let top = pending.iter().map(|p| p.y).min().unwrap_or(0);
        let bottom = pending
            .iter()
            .map(|p| p.y + metrics.cell_h)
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
                label: Some("edom terminal glyphs"),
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
        let (cw, ch) = (f64::from(metrics.cell_w), f64::from(metrics.cell_h));
        let light = (f64::from(metrics.font_px) / 14.0).round().max(1.0);
        for glyph in pending {
            let x = f64::from(glyph.x);
            let y = f64::from(glyph.y - top);
            let w = cw * f64::from(glyph.span);
            let slot = KurboRect::new(x, y, x + w, y + ch);
            scene.push_clip_layer(Fill::NonZero, Affine::IDENTITY, &slot);
            match &glyph.draw {
                SpriteDraw::Box(c) => sprites::draw(&mut scene, *c, x, y, cw, ch, light),
                SpriteDraw::Glyphs { runs, offset } => {
                    let origin = Affine::translate((
                        x + f64::from(*offset),
                        y + f64::from(metrics.baseline),
                    ));
                    for run in runs {
                        let skew = run
                            .skew
                            .map(|angle| Affine::skew(f64::from(angle.to_radians().tan()), 0.0));
                        scene
                            .draw_glyphs(&run.font)
                            .font_size(run.size)
                            .hint(true)
                            .transform(origin)
                            .glyph_transform(skew)
                            .normalized_coords(&run.coords)
                            .brush(Color::WHITE)
                            .draw(Fill::NonZero, run.glyphs.iter().copied());
                    }
                }
            }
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
            encoder.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: scratch,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: glyph.x,
                        y: glyph.y - top,
                        z: 0,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyTextureInfo {
                    texture: &self.atlas,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: glyph.x,
                        y: glyph.y,
                        z: 0,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::Extent3d {
                    width: (metrics.cell_w * glyph.span).min(width - glyph.x),
                    height: metrics.cell_h,
                    depth_or_array_layers: 1,
                },
            );
        }
        Ok(())
    }

    /// The bind group of `window`'s pane, made again when what it refers to changed, with
    /// `uniform` written to its uniform buffer.
    fn pane_bind_group(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        window: WindowId,
        buffer: BufferId,
        grid: &GridBuffer,
        uniform: &[u8; UNIFORM_BYTES],
    ) -> wgpu::BindGroup {
        let bound = (buffer, grid.epoch, self.atlas_epoch);
        let make = |uniform: &wgpu::Buffer| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("edom terminal pane"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: uniform.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: grid.buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(&self.atlas_view),
                    },
                ],
            })
        };
        let pane = match self.panes.get_mut(&window) {
            Some(pane) => pane,
            None => {
                let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("edom terminal pane"),
                    size: UNIFORM_BYTES as u64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let bind = make(&buffer);
                self.panes.entry(window).or_insert(PaneGpu {
                    uniform: buffer,
                    bind,
                    bound,
                })
            }
        };
        // The same window may show another buffer's grid now: `bound` names the buffer.
        if pane.bound != bound {
            pane.bind = make(&pane.uniform);
            pane.bound = bound;
        }
        queue.write_buffer(&pane.uniform, 0, uniform);
        pane.bind.clone()
    }

    fn retain_panes(&mut self, panes: &[PaneDraw]) {
        self.panes
            .retain(|window, _| panes.iter().any(|pane| pane.window == *window));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scroll_by_one_line_uploads_one_row() {
        let fg = Rgb::new(0, 0, 0);
        let bg = Rgb::new(255, 255, 255);
        let snapshot = GridSnapshot::new(4, 5, fg, bg);
        let mut grid = Grid::new(&snapshot);
        let mut stats = TerminalStats::default();
        let fill = |grid: &mut Grid, lines: &[&str]| {
            for (row, line) in lines.iter().enumerate() {
                let bytes: Vec<u8> = line.bytes().cycle().take(4 * CELL_BYTES).collect();
                grid.cpu[row * 4 * CELL_BYTES..(row + 1) * 4 * CELL_BYTES].copy_from_slice(&bytes);
                grid.hashes[row] = hash_row(&bytes);
            }
        };
        fill(&mut grid, &["a", "b", "c", "d", "e"]);
        plan_uploads(&mut grid, &mut stats);
        assert_eq!(grid.uploads.len(), 5);
        for &(slot, row) in &grid.uploads {
            grid.resident[slot as usize] = grid.hashes[row as usize];
        }
        // One line scrolled off the top, one new one at the bottom.
        fill(&mut grid, &["b", "c", "d", "e", "f"]);
        plan_uploads(&mut grid, &mut stats);
        // The ring turned by one: screen row 4 is slot 0, where "a" was.
        assert_eq!(grid.base, 1);
        assert_eq!(grid.uploads, [(0, 4)]);
        assert_eq!(stats.scrolls, 1);
    }

    #[test]
    fn colour_tables_are_found_in_the_table_directory() {
        let mut font = vec![0u8; 12 + 32];
        font[4..6].copy_from_slice(&2u16.to_be_bytes());
        font[12..16].copy_from_slice(b"glyf");
        font[28..32].copy_from_slice(b"sbix");
        assert!(has_color_tables(&font, 0));
        font[28..32].copy_from_slice(b"loca");
        assert!(!has_color_tables(&font, 0));
        assert!(!has_color_tables(&[], 0));
    }
}
