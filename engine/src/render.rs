//! The renderer: parley lays text out, vello draws it on the GPU through wgpu (Metal).
//!
//! Two paths share the scene-building code:
//!
//! - **Window:** [`Renderer::render_to_surface`] draws to a [`WindowSurface`] and presents it.
//!   Nothing is read back.
//! - **Offscreen:** [`Renderer::render`] draws to a texture and reads the pixels back into a
//!   [`Frame`]. This is for tests and the bench; the readback is not part of the window path.
//!   [`Renderer::submit_offscreen`], [`Renderer::wait_for_gpu`] and [`Renderer::read_back`] are
//!   the same frame in three steps, so the bench can time submission on its own.
//!
//! [`RenderTimings`] splits each frame into scene building (CPU), GPU work and readback, so the
//! bench can report them separately. See docs/design/decisions/shell.md.

use std::time::{Duration, Instant};

use edom_core::{BufferId, Editor, NodeId, Position, Tree, WhichKey, WindowId};
use edom_terminal::GridSnapshot;
use vello::wgpu;
use vello::Scene;

use crate::damage::{hash_between, Mark, PaintRegion, RegionKey};
use crate::glyphs::{GlyphAtlasInfo, TextPass};
use crate::gpu::{FrameParts, Gpu, PresentMode, RenderError, WindowSurface};
use crate::modeline::ModeLinePart;
use crate::popup::PopupRects;
use crate::termgrid::{AtlasInfo, ScaledGrids, TerminalPane};
use crate::view::{FrameStats, Hit, ModeLine, PromptRects, Rect, Theme, View, WorkspaceMark};
use crate::windows::{PageSurface, WindowFrame};
use crate::Frame;

/// Where the time of the last frame went. Fields that do not apply to the path taken are zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RenderTimings {
    /// CPU: text layout (parley) and vello scene encoding. Both paths.
    pub scene: Duration,
    /// Lines that had to be shaped for this frame; the rest came from the cache.
    pub lines_shaped: u64,
    /// CPU: vello resolving the scene and submitting its GPU work. Both paths.
    pub submit: Duration,
    /// Offscreen only: waiting for the GPU to finish the submitted work.
    pub gpu: Duration,
    /// Offscreen only: copying the texture to a buffer, mapping it and converting it into the
    /// [`Frame`]. A bench and test artefact; the window path has no readback.
    pub readback: Duration,
    /// Window only: acquiring the next drawable. Blocks under vsync when frames are produced
    /// faster than the display shows them.
    pub acquire: Duration,
    /// Window only: blitting to the drawable and handing it to the window system.
    pub present: Duration,
}

impl RenderTimings {
    /// The CPU time the frame cost before the GPU took over: `scene + submit`.
    pub fn cpu(&self) -> Duration {
        self.scene + self.submit
    }

    /// Everything, including readback where there was one.
    pub fn total(&self) -> Duration {
        self.scene + self.submit + self.gpu + self.readback + self.acquire + self.present
    }
}

/// What makes a layer drawn for a frame useless for another: the editor's frame, the size,
/// the scale and the background (EN-0022).
fn frame_key(view: &View, width: u32, height: u32) -> (u64, u32, u32, u32, u32) {
    (
        view.frame_id(),
        width,
        height,
        view.scale_factor().to_bits(),
        crate::glyphs::pack(view.background()),
    )
}

/// Draws the editor's windows with their cursors and mode lines, and the echo area.
pub struct Renderer {
    /// The view of the frame being drawn now ([`Renderer::use_frame`]).
    view: View,
    /// The views of the editor's other frames (WIN-0018): each keeps its own element tree,
    /// styles, boxes and per-window state between frames. The GPU, the scene and the
    /// terminal grids are shared; the grids have a glyph atlas per display scale.
    parked: Vec<View>,
    /// The font as last set, for the views of frames made later.
    font: Option<(Option<String>, u16, u16)>,
    gpu: Gpu,
    scene: Scene,
    timings: RenderTimings,
    /// Size of the offscreen frame last drawn or submitted: what [`Renderer::read_back`] reads.
    /// `None` before the first one and after a submission that failed.
    submitted: Option<(u32, u32)>,
    /// Terminal grids, their glyph atlases (one per scale) and the passes that draw them.
    grids: ScaledGrids,
    /// The windows' text: its glyph atlas and the pass that draws it (EN-0021).
    text: TextPass,
    /// The parts of the last scene built, for what vello must draw again (EN-0022).
    regions: Vec<PaintRegion>,
    /// The GPU's device generation the passes' objects were made for (R70).
    gpu_generation: u64,
}

impl Default for Renderer {
    fn default() -> Renderer {
        Renderer::new()
    }
}

impl Renderer {
    /// A renderer at scale factor 1.
    ///
    /// # Panics
    ///
    /// Panics if there is no usable GPU. Use [`Renderer::try_new`] to handle that.
    pub fn new() -> Renderer {
        match Renderer::try_new() {
            Ok(renderer) => renderer,
            Err(error) => panic!(
                "petra: cannot create a renderer: {error}. Rendering needs a GPU with \
                 compute shader support (Metal on macOS); use Renderer::try_new to handle this."
            ),
        }
    }

    /// A renderer at scale factor 1, or [`RenderError::NoAdapter`] if there is no usable GPU.
    pub fn try_new() -> Result<Renderer, RenderError> {
        Ok(Renderer {
            view: View::new(1.0),
            parked: Vec::new(),
            font: None,
            gpu: Gpu::new()?,
            scene: Scene::new(),
            timings: RenderTimings::default(),
            submitted: None,
            grids: ScaledGrids::new(),
            text: TextPass::new(),
            regions: Vec::new(),
            gpu_generation: 0,
        })
    }

    /// About how many bytes of GPU buffer the last scene built takes once vello has resolved
    /// it; a frame over half the device's largest buffer is drawn empty.
    pub fn scene_bytes(&self) -> u64 {
        crate::gpu::scene_bytes(&self.scene)
    }

    /// Name of the GPU adapter in use.
    pub fn adapter_name(&self) -> String {
        self.gpu.adapter_name()
    }

    pub fn scale_factor(&self) -> f32 {
        self.view.scale_factor()
    }

    /// The editor's frame (OS window) the renderer draws now: the first is 1.
    pub fn frame(&self) -> edom_core::FrameId {
        self.view.frame_id()
    }

    /// Draw `frame` from now on: its own view comes in, made with the settings of the one
    /// drawn so far the first time (WIN-0018). Everything that reports on the last frame
    /// (`window_frames`, `cursor_rect`, `hit`, ...) is then about that frame's. Cheap when it
    /// is the frame already.
    pub fn use_frame(&mut self, frame: edom_core::FrameId) {
        if self.view.frame_id() == frame {
            return;
        }
        let next = match self.parked.iter().position(|v| v.frame_id() == frame) {
            Some(i) => self.parked.swap_remove(i),
            None => {
                let font = self
                    .font
                    .as_ref()
                    .map(|(family, weight, spacing)| (family.as_deref(), *weight, *spacing));
                self.view.sibling(frame, font)
            }
        };
        let old = std::mem::replace(&mut self.view, next);
        self.parked.push(old);
        self.retain_terminal_scales();
    }

    /// Keep the terminal atlases of the scales some frame is drawn at.
    fn retain_terminal_scales(&mut self) {
        let scales: Vec<f32> = std::iter::once(&self.view)
            .chain(&self.parked)
            .map(View::scale_factor)
            .collect();
        self.grids.retain(&scales);
    }

    /// Drop the view of a frame that has gone. The frame drawn now is not dropped.
    pub fn forget_frame(&mut self, frame: edom_core::FrameId) {
        self.parked.retain(|v| v.frame_id() != frame);
        self.retain_terminal_scales();
    }

    /// The frames the renderer has views of: the one drawn now first.
    pub fn frames(&self) -> Vec<edom_core::FrameId> {
        std::iter::once(&self.view)
            .chain(&self.parked)
            .map(View::frame_id)
            .collect()
    }

    /// The windows `frame`'s last frame drew ([`Renderer::window_frames`] of any frame).
    pub fn frame_window_frames(&self, frame: edom_core::FrameId) -> &[WindowFrame] {
        std::iter::once(&self.view)
            .chain(&self.parked)
            .find(|v| v.frame_id() == frame)
            .map_or(&[], |v| v.window_frames())
    }

    /// The terminal panes `frame`'s last frame drew.
    pub fn frame_terminal_panes(&self, frame: edom_core::FrameId) -> &[TerminalPane] {
        std::iter::once(&self.view)
            .chain(&self.parked)
            .find(|v| v.frame_id() == frame)
            .map_or(&[], |v| v.terminal_panes())
    }

    /// Do `f` to every frame's view: a setting all frames share.
    fn each_view(&mut self, mut f: impl FnMut(&mut View)) {
        f(&mut self.view);
        self.parked.iter_mut().for_each(f);
    }

    /// Set the display scale factor (2.0 on Retina displays). Cached layouts are dropped.
    pub fn set_scale_factor(&mut self, scale: f32) {
        self.view.set_scale_factor(scale);
        self.retain_terminal_scales();
    }

    /// Font size in points.
    pub fn font_size(&self) -> f32 {
        self.view.font_size()
    }

    pub fn set_font_size(&mut self, points: f32) {
        self.each_view(|v| v.set_font_size(points));
    }

    pub fn theme(&self) -> Theme {
        self.view.theme()
    }

    pub fn set_theme(&mut self, theme: Theme) {
        self.each_view(|v| v.set_theme(theme.clone()));
    }

    /// Draw comments, docstrings and keywords in the font's italic or not (decision 0032).
    pub fn set_italic_constructs(&mut self, on: bool) {
        self.each_view(|v| v.set_italic_constructs(on));
    }

    /// Draw the faces the `face` property names as the editor's table says
    /// ([`edom_core::Editor::face_table`], decision 0149).
    pub fn set_face_table(&mut self, table: std::sync::Arc<edom_core::FaceTable>) {
        self.each_view(|v| v.set_face_table(table.clone()));
    }

    /// Draw in `family` (`None`: Menlo, else SF Mono or Monaco), at `weight`
    /// (400 regular), with `line_spacing` pixels at scale 1 between lines.
    pub fn set_font(&mut self, family: Option<&str>, weight: u16, line_spacing: u16) {
        self.font = Some((family.map(str::to_owned), weight, line_spacing));
        self.each_view(|v| v.set_font(family, weight, line_spacing));
    }

    /// How far from the top the top-left window's text starts, in physical pixels, to keep
    /// it clear of the host's window buttons; 0 for the usual margin.
    pub fn title_bar_inset(&self) -> u32 {
        self.view.title_bar_inset()
    }

    pub fn set_title_bar_inset(&mut self, pixels: u32) {
        self.view.set_title_bar_inset(pixels);
    }

    /// One character cell of the primary font in frame pixels, not rounded: (advance,
    /// line height).
    pub(crate) fn cell_exact(&self) -> (f32, f32) {
        let m = self.view.metrics();
        (m.cell_w, m.line_h)
    }

    /// Size of one character cell of the primary font in frame pixels, rounded:
    /// (advance, line height).
    pub fn cell_size(&self) -> (u32, u32) {
        let m = self.view.metrics();
        (m.cell_w.round() as u32, m.line_h as u32)
    }

    /// Where the last frame drew the cursor, clipped to the frame. `None` if it was not visible
    /// (no room for a text row) or nothing has been drawn yet.
    pub fn cursor_rect(&self) -> Option<Rect> {
        self.view.cursor_rect()
    }

    /// Where the last frame drew the echo area.
    pub fn echo_rect(&self) -> Option<Rect> {
        self.view.echo_rect()
    }

    /// Where the last frame drew the selection highlight: one rectangle per visible line.
    pub fn selection_rects(&self) -> &[Rect] {
        self.view.selection_rects()
    }

    /// Where the last frame drew a prompt's candidate rows. `None` when no prompt was active.
    pub fn prompt_rects(&self) -> Option<&PromptRects> {
        self.view.prompt_rects()
    }

    /// Where the last frame drew the mode line of the selected window. `None` when the
    /// frame had no room for mode lines. [`Renderer::window_frames`] has every window's.
    pub fn mode_line(&self) -> Option<&ModeLine> {
        self.view.mode_line()
    }

    /// Text rows that fitted in the selected window in the last frame.
    pub fn visible_rows(&self) -> usize {
        self.view.visible_rows()
    }

    /// Where the buffer of the selected window was in the last frame, in frame pixels: the
    /// box its text, its page or a host's web surface is shown in.
    pub fn main_area(&self) -> Option<Rect> {
        self.view.main_area()
    }

    /// The editor's windows as the last frame drew them, top left to bottom right: where
    /// each one's text and mode line are, how many lines and columns it shows and where
    /// its cursor is.
    pub fn window_frames(&self) -> &[WindowFrame] {
        self.view.window_frames()
    }

    /// The window whose area, mode line included, holds the point (`x`, `y`) of the last
    /// frame.
    pub fn window_at(&self, x: f32, y: f32) -> Option<WindowId> {
        self.view.window_at(x, y)
    }

    /// Every window that shows a rendered page: its id, its buffer, the box the page is
    /// drawn in (physical pixels of the frame) and whether the last frame drew it. For a
    /// host that puts a surface of its own over each page. Windows of workspaces that are
    /// not current stay listed, with `visible` false, until they are deleted; a window is
    /// listed once a frame has drawn it. Ordered by window id.
    pub fn page_surfaces(&self) -> Vec<PageSurface> {
        self.view.page_surfaces()
    }

    /// The row of workspaces at the end of the echo line, as the last frame drew it: empty
    /// unless it is shown, for a moment after the workspaces changed.
    pub fn workspace_marks(&self) -> Vec<WorkspaceMark> {
        self.view.workspace_marks()
    }

    /// The part of a mode line under (`x`, `y`) of the last frame: the window, the part,
    /// and the part's element of [`Renderer::chrome`].
    pub fn mode_line_part_at(&self, x: f32, y: f32) -> Option<(WindowId, ModeLinePart, NodeId)> {
        self.view.mode_line_part_at(x, y)
    }

    /// The mark of the row of workspaces under (`x`, `y`) of the last frame: the
    /// workspace's number in the row, counting from 1, and the mark's element.
    pub fn workspace_mark_at(&self, x: f32, y: f32) -> Option<(usize, NodeId)> {
        self.view.workspace_mark_at(x, y)
    }

    /// Where the last frame drew the parts of `window`'s mode line, one rectangle per
    /// element of a part shown (the name has its icon, its dot and its lock).
    pub fn mode_line_parts(&self, window: WindowId) -> Vec<(ModeLinePart, Rect)> {
        self.view.mode_line_parts(window)
    }

    /// Mark `element` of [`Renderer::chrome`] as under the pointer (the attribute
    /// `hover`), and no other. Returns whether that changed anything.
    pub fn set_hover(&mut self, element: Option<NodeId>) -> bool {
        self.view.set_hover(element)
    }

    /// Scroll the page that `window` shows by `lines` in the next frame (positive: towards
    /// the end). Windows on buffers of lines are scrolled by the editor
    /// (`WindowView::top_line`); for them this does nothing. [`crate::Engine`] passes on
    /// `Editor::take_window_scrolls` here.
    pub fn scroll_window(&mut self, window: WindowId, lines: i64) {
        // The page is in one frame's view; the others drop the request at their next build.
        self.each_view(|v| v.scroll_window(window, lines));
    }

    /// It is `now` for the frames that follow: the time glides are sampled at (EN-0006).
    /// Without it, a window's view moves to its new first line at once.
    pub fn set_clock(&mut self, now: std::time::Instant) {
        self.each_view(|v| v.set_clock(now));
    }

    /// When the next frame of a glide is due, if a window's view was gliding in the last
    /// frame. A host that drives a `Renderer` itself sets the clock and draws then.
    pub fn glide_due(&self) -> Option<std::time::Instant> {
        self.view.glide_due()
    }

    /// When the clock next changes what a mode line shows, as of the last frame: a
    /// terminal's running command ticks once a second, a job that cannot say how far it has
    /// come shimmers. A host that drives a `Renderer` itself sets the clock and draws then.
    pub fn mode_line_due(&self) -> Option<std::time::Instant> {
        self.view.mode_line_due()
    }

    /// Scroll `window`'s view by `pixels` (positive: towards the end) in a buffer of
    /// `lines` lines whose window starts at line `core_top` in the editor. Returns the
    /// line the editor's window is to start at now; `None` if the window has no pixel
    /// position (not drawn yet, a page, a terminal). See [`crate::Engine::wheel_at`].
    pub fn scroll_pixels(
        &mut self,
        window: WindowId,
        pixels: f32,
        lines: usize,
        core_top: usize,
    ) -> Option<usize> {
        self.view.scroll_pixels(window, pixels, lines, core_top)
    }

    /// Put `window`'s view at rest on `line`: the editor's window starts there.
    pub fn snap_scroll(&mut self, window: WindowId, line: usize) {
        self.each_view(|v| v.snap_scroll(window, line));
    }

    /// Where `window`'s view of lines was in the last frame, in pixels from the start of
    /// its buffer.
    pub fn scroll_y(&self, window: WindowId) -> Option<f32> {
        self.view.scroll_y(window)
    }

    /// Show `which` (the answer of `Editor::which_key`) in the which-key panel above the
    /// minibuffer from the next frame on, or with `None` take the panel away.
    /// [`crate::Engine`] does this after the pause the editor asks for; a host that drives
    /// a `Renderer` itself decides when.
    pub fn set_which_key(&mut self, which: Option<WhichKey>) {
        self.view.set_which_key(which);
    }

    /// What the which-key panel shows, if it is up.
    pub fn which_key(&self) -> Option<&WhichKey> {
        self.view.which_key()
    }

    /// The page of the which-key panel that the last frame showed, from 0, and how many
    /// pages there are at the frame's size.
    pub fn which_key_pages(&self) -> (usize, usize) {
        self.view.which_key_pages()
    }

    /// Turn the which-key panel `by` pages on (negative: back), going round at the ends.
    /// Returns whether there is more than one page.
    pub fn turn_which_key_page(&mut self, by: i64) -> bool {
        self.view.turn_which_key_page(by)
    }

    /// Where the last frame drew the popup of candidates at point (`Editor::popup`), if it
    /// drew one.
    pub fn popup_rects(&self) -> Option<&PopupRects> {
        self.view.popup_rects()
    }

    /// Where the last frame drew the which-key panel. `None` while it is hidden.
    pub fn which_key_rect(&self) -> Option<Rect> {
        self.view.which_key_rect()
    }

    /// Tell the editor what the last frame found out, which building a frame cannot do
    /// because it only reads the editor: how many lines and columns each window shows
    /// (`Editor::set_window_size`), where each scrolled page now starts
    /// (`Editor::set_window_start`), and where the point of a page that was scrolled away
    /// from under it moves to. [`crate::Engine`] calls this after every frame. A host that
    /// drives a `Renderer` itself calls it after drawing and draws again if it returns
    /// true: something on screen is out of date (a window's first line, the cursor).
    pub fn after_frame(&mut self, editor: &mut Editor) -> bool {
        let mut stale = false;
        for (window, lines, columns) in self.view.take_window_sizes() {
            let before = (editor.window_top_line(window), editor.window_wrap(window));
            if editor.set_window_size(window, lines, columns).is_ok() {
                // A wrapped buffer drawn at the width the editor had wraps again at this one.
                stale |= (editor.window_top_line(window), editor.window_wrap(window)) != before;
            }
        }
        for (window, node, offset) in self.view.take_page_starts() {
            let start = editor
                .window_buffer(window)
                .and_then(|buffer| editor.offset_of(buffer, Position::new(node, offset)));
            if let Some(start) = start {
                let _ = editor.set_window_start(window, start);
            }
        }
        if let Some((window, node, offset)) = self.view.take_page_drag() {
            // Only the selected window's point is the buffer's point.
            stale |= window == editor.selected_window()
                && editor.set_position(Position::new(node, offset)).is_ok();
        }
        stale
    }

    /// Whether a page in view is still being laid out. A large page is laid out over
    /// several frames, each showing what there is so far; while this is true the frame just
    /// drawn is not the last word and another should follow. [`crate::Engine`] asks for it
    /// through [`crate::Engine::needs_redraw`].
    pub fn page_incomplete(&self) -> bool {
        self.view.page_incomplete()
    }

    /// Forget everything kept per window (scroll offsets, the layouts of pages) and take
    /// the which-key panel away, as if no frame had been drawn.
    pub fn reset_scroll(&mut self) {
        self.view.reset_scroll();
    }

    /// The window's own interface as a tree of elements: the buffer area, the mode line, the
    /// echo area, the minibuffer and its candidates, as the last frame built them. It is
    /// styled by the built-in stylesheet and is not part of the editor's content tree.
    pub fn chrome(&self) -> &Tree {
        self.view.chrome()
    }

    /// Where the last frame drew an element of [`Renderer::chrome`]: its border box, clipped
    /// to the frame. `None` if it has no box (it is not displayed) or lies outside the frame.
    pub fn chrome_rect(&self, element: NodeId) -> Option<Rect> {
        self.view.chrome_rect(element)
    }

    /// Point to node and text offset: what was under the point (`x`, `y`) of the last frame,
    /// in frame pixels.
    pub fn hit(&mut self, editor: &Editor, x: f32, y: f32) -> Option<Hit> {
        self.view.hit(editor, x, y)
    }

    /// Node and offset to rectangle: where the last frame drew character `offset` of text
    /// leaf `node` of the editor's tree in the selected window, clipped to the frame. `None`
    /// if it is not on screen.
    pub fn text_rect(&mut self, editor: &Editor, node: NodeId, offset: usize) -> Option<Rect> {
        self.view.text_rect(editor, node, offset)
    }

    /// Node to rectangles: where the last frame drew element `node` of the document shown
    /// in the selected window, as (x, y, width, height) in frame pixels, not clipped.
    /// A block has one rectangle, its border box; an inline element has one per line it
    /// is on. Empty if the element is not displayed or no document is shown.
    pub fn element_rects(&self, node: NodeId) -> Vec<(f32, f32, f32, f32)> {
        self.view.element_rects(node)
    }

    /// What the frames built since the last call cost in units of work: elements restyled,
    /// boxes rebuilt and laid out, lines shaped.
    pub fn take_stats(&mut self) -> FrameStats {
        let mut stats = self.view.take_stats();
        stats.terminal = self.grids.take_stats();
        stats.glyphs = self.text.take_stats();
        stats
    }

    /// Draw the windows' text from the glyph atlas (the default) or, off, with vello as
    /// everything else is (EN-0021). For comparing the two.
    pub fn set_glyph_atlas(&mut self, on: bool) {
        self.each_view(|view| view.set_glyph_atlas(on));
    }

    /// What the last frame had vello draw of the frame it keeps (EN-0022): `None` for
    /// nothing, the rectangle `x, y, width, height` it drew again, or the whole frame
    /// (`Some` of its size).
    pub fn last_damage(&self) -> Option<(u32, u32, u32, u32)> {
        match self.gpu.last_damage() {
            crate::damage::Damage::None => None,
            crate::damage::Damage::Rect(x, y, w, h) => Some((x, y, w, h)),
            crate::damage::Damage::Full => {
                let (w, h) = self.view.frame_size();
                Some((0, 0, w, h))
            }
        }
    }

    /// Have vello draw only what changed of each frame (the default), or every frame
    /// whole, as before EN-0022. For comparing the two.
    pub fn set_damage(&mut self, on: bool) {
        self.gpu.set_damage(on);
    }

    /// The text's glyph atlas as it stands.
    pub fn glyph_atlas(&self) -> GlyphAtlasInfo {
        self.text.info()
    }

    /// Timings of the most recent frame, whichever path drew it.
    pub fn last_timings(&self) -> RenderTimings {
        self.timings
    }

    /// Do only the CPU part of a frame: lay out the visible text and encode the scene. Returns
    /// the time it took. Nothing is drawn; this is for measuring layout on its own.
    pub fn build_scene(&mut self, editor: &Editor, width: u32, height: u32) -> Duration {
        let start = Instant::now();
        self.view.build(editor, width, height, &mut self.scene);
        // The terminal grids shown: their changed rows turned into cell instances.
        let scale = self.view.scale_factor();
        self.view.prepare_terminals(self.grids.at(scale));
        // The windows' text: glyphs found in the atlas, those it cannot hold to vello.
        self.text.prepare(self.view.glyph_batch(), &mut self.scene);
        // The scene's parts: the boxes', the rows', and what came after them.
        self.regions.clear();
        self.regions.extend(self.view.paint_regions().copied());
        let (after, end) = (self.view.after_boxes(), Mark::of(&self.scene));
        if after != end {
            self.regions.push(PaintRegion {
                key: RegionKey::After,
                rect: vello::kurbo::Rect::new(0.0, 0.0, f64::from(width), f64::from(height)),
                hash: hash_between(&self.scene, after, end),
            });
        }
        let scene = start.elapsed();
        self.timings = RenderTimings {
            scene,
            lines_shaped: self.view.take_shaped(),
            ..RenderTimings::default()
        };
        scene
    }

    /// Render `editor` into `frame`, overwriting every pixel: an offscreen GPU render followed
    /// by a readback. [`Renderer::last_timings`] has the cost split.
    ///
    /// # Panics
    ///
    /// Panics if the GPU reports an error or the frame exceeds the maximum texture size. Use
    /// [`Renderer::try_render`] to handle those.
    pub fn render(&mut self, editor: &Editor, frame: &mut Frame) {
        if let Err(error) = self.try_render(editor, frame) {
            panic!("petra: offscreen render failed: {error}");
        }
    }

    /// Like [`Renderer::render`], returning the timings or the error.
    pub fn try_render(
        &mut self,
        editor: &Editor,
        frame: &mut Frame,
    ) -> Result<RenderTimings, RenderError> {
        let len = frame.width as usize * frame.height as usize;
        if frame.pixels.len() != len {
            frame.pixels.resize(len, 0);
        }
        self.build_scene(editor, frame.width, frame.height);
        if len == 0 {
            self.submitted = Some((frame.width, frame.height));
            return Ok(self.timings);
        }
        self.submitted = None;
        self.ready_gpu()?;
        let background = self.view.background();
        let scale = self.view.scale_factor();
        let gpu = self
            .gpu
            .render_offscreen(
                &self.scene,
                background,
                frame.width,
                frame.height,
                &mut frame.pixels,
                self.grids.at(scale),
                &mut self.text,
                &FrameParts {
                    key: frame_key(&self.view, frame.width, frame.height),
                    regions: &self.regions,
                },
            )
            .inspect_err(|_| self.gpu.note_failure())?;
        self.submitted = Some((frame.width, frame.height));
        self.timings.submit = gpu.submit;
        self.timings.gpu = gpu.gpu;
        self.timings.readback = gpu.readback;
        Ok(self.timings)
    }

    /// The part of an offscreen frame that the thread handling input pays for: build the scene
    /// for a `width` x `height` frame, have vello resolve it and submit its GPU work, and
    /// return without waiting for the GPU. The timings have `scene`, `lines_shaped` and
    /// `submit`; the rest are zero.
    ///
    /// The GPU is still drawing the frame when this returns. [`Renderer::wait_for_gpu`] blocks
    /// until it has finished and [`Renderer::read_back`] copies the pixels out. Call
    /// `wait_for_gpu` between frames so that submitted work does not queue up on the GPU.
    pub fn submit_offscreen(
        &mut self,
        editor: &Editor,
        width: u32,
        height: u32,
    ) -> Result<RenderTimings, RenderError> {
        self.build_scene(editor, width, height);
        if width == 0 || height == 0 {
            self.submitted = Some((width, height));
            return Ok(self.timings);
        }
        // Until the submission succeeds there is no frame of this size to read back.
        self.submitted = None;
        self.ready_gpu()?;
        let background = self.view.background();
        let scale = self.view.scale_factor();
        self.timings.submit = self
            .gpu
            .submit_offscreen(
                &self.scene,
                background,
                width,
                height,
                self.grids.at(scale),
                &mut self.text,
                &FrameParts {
                    key: frame_key(&self.view, width, height),
                    regions: &self.regions,
                },
            )
            .inspect_err(|_| self.gpu.note_failure())?;
        self.submitted = Some((width, height));
        Ok(self.timings)
    }

    /// Copy the last offscreen frame into `frame`, which takes that frame's size, and return
    /// the time the copy took (also recorded as `readback` in [`Renderer::last_timings`]).
    /// Blocks until the GPU has finished the frame; call [`Renderer::wait_for_gpu`] first to
    /// keep that wait out of the returned time.
    ///
    /// An error if there is no offscreen frame: none was submitted, the last submission
    /// failed, or a window surface created since moved the renderer to another device.
    pub fn read_back(&mut self, frame: &mut Frame) -> Result<Duration, RenderError> {
        let nothing = || RenderError::Gpu("no offscreen frame to read back".to_owned());
        let (width, height) = self.submitted.ok_or_else(nothing)?;
        let len = width as usize * height as usize;
        if len > 0 && self.gpu.offscreen_size() != Some((width, height)) {
            return Err(nothing());
        }
        frame.width = width;
        frame.height = height;
        frame.pixels.resize(len, 0);
        let readback = if len == 0 {
            Duration::ZERO
        } else {
            self.gpu.read_offscreen(&mut frame.pixels)?
        };
        self.timings.readback = readback;
        Ok(readback)
    }

    /// Create a surface for a window: anything wgpu can make a surface from, which is any owned
    /// value that provides a raw window handle and a raw display handle (an
    /// `Arc<winit::window::Window>`, for one). `width` and `height` are the window's inner size
    /// in physical pixels.
    pub fn create_surface(
        &mut self,
        window: impl Into<wgpu::SurfaceTarget<'static>>,
        width: u32,
        height: u32,
        mode: PresentMode,
    ) -> Result<WindowSurface, RenderError> {
        let surface = self.gpu.create_surface(window, width, height, mode);
        self.follow_gpu();
        surface
    }

    // See spec/engine/rendering#R70.
    /// The passes' GPU objects and atlases, if they were made on a device the renderer no
    /// longer uses, are let go: the next frame makes them on the one it does.
    fn follow_gpu(&mut self) {
        if self.gpu.generation() != self.gpu_generation {
            self.grids.drop_gpu();
            self.text.drop_gpu();
            self.submitted = None;
            self.gpu_generation = self.gpu.generation();
        }
    }

    /// Before a frame: a lost device is said and let go, or one is found again
    /// ([`Gpu::recover`], R71), and what was made on another is dropped.
    fn ready_gpu(&mut self) -> Result<(), RenderError> {
        let ready = self.gpu.recover();
        self.follow_gpu();
        ready
    }

    /// For tests: lose the GPU's device, as a driver reset would.
    #[cfg(test)]
    pub(crate) fn lose_device(&self) {
        self.gpu.lose_device();
    }

    /// Present `surface`'s frames with `mode` from the next frame on (cheap when it is the
    /// mode already).
    pub fn set_present_mode(&mut self, surface: &mut WindowSurface, mode: PresentMode) {
        self.gpu.set_present_mode(surface, mode);
    }

    /// Resize a surface to the window's new inner size. A zero size is ignored.
    pub fn resize_surface(&mut self, surface: &mut WindowSurface, width: u32, height: u32) {
        self.gpu.resize_surface(surface, width, height);
    }

    /// Render `editor` to the window and present it. `Ok(None)` means the frame was skipped
    /// because the window cannot be drawn to right now (occluded or minimised).
    ///
    /// Returns once the frame has been handed to the window system; the GPU may still be
    /// working on it. [`Renderer::wait_for_gpu`] blocks until it is done.
    pub fn render_to_surface(
        &mut self,
        editor: &Editor,
        surface: &mut WindowSurface,
    ) -> Result<Option<RenderTimings>, RenderError> {
        self.ready_gpu()?;
        let (width, height) = surface.size();
        self.build_scene(editor, width, height);
        let background = self.view.background();
        let scale = self.view.scale_factor();
        let Some(gpu) = self
            .gpu
            .render_to_surface(
                &self.scene,
                background,
                surface,
                self.grids.at(scale),
                &mut self.text,
                &FrameParts {
                    key: frame_key(&self.view, width, height),
                    regions: &self.regions,
                },
            )
            .inspect_err(|_| self.gpu.note_failure())?
        else {
            return Ok(None);
        };
        self.timings.submit = gpu.submit;
        self.timings.acquire = gpu.acquire;
        self.timings.present = gpu.present;
        Ok(Some(self.timings))
    }

    /// Block until the GPU has finished all submitted work. The benches use this to learn when
    /// the pixels of a presented frame, or of one from [`Renderer::submit_offscreen`], were
    /// actually produced.
    pub fn wait_for_gpu(&mut self) -> Result<(), RenderError> {
        self.gpu.wait()
    }

    /// Show `buffer` as a terminal grid: every window on it draws `grid` with the terminal
    /// pass instead of the buffer's text, from the next frame on. Call again with each new
    /// snapshot. When `grid` is the next generation after the one given before and has the
    /// same size, only its dirty rows are copied and only rows that changed are uploaded;
    /// otherwise all of it is taken. (docs/engine.md, "Terminal grids")
    pub fn set_terminal_grid(&mut self, buffer: BufferId, grid: &GridSnapshot) {
        let info = self.grids.set_grid(buffer, grid);
        self.each_view(|v| v.set_terminal(buffer, Some(info)));
    }

    /// Draw terminal `buffer`'s grid `pixels` up, cut at its box: a view of it scrolled by
    /// pixels (EN-0006). The grid should then have a row more than fits whole. Only the
    /// pass's uniform changes; nothing is uploaded.
    pub fn set_terminal_offset(&mut self, buffer: BufferId, pixels: f32) {
        self.each_view(|v| v.set_terminal_offset(buffer, pixels));
    }

    /// Show `buffer` as text again and forget its grid.
    pub fn remove_terminal_grid(&mut self, buffer: BufferId) {
        self.grids.remove_grid(buffer);
        self.each_view(|v| v.set_terminal(buffer, None));
    }

    /// Forget every terminal grid; every buffer is shown as text again.
    pub fn clear_terminal_grids(&mut self) {
        for buffer in self.grids.buffers() {
            self.remove_terminal_grid(buffer);
        }
    }

    /// One terminal cell in frame pixels at the current font and scale: (width, height).
    /// A window `w` by `h` pixels holds `w / width` columns and `h / height` rows; this is
    /// what to size a terminal and its pty by. [`Renderer::terminal_panes`] has the result
    /// per window.
    pub fn terminal_cell_size(&self) -> (u32, u32) {
        self.view.terminal_cell()
    }

    /// The windows that showed a terminal grid in the last frame: where, and how many
    /// cells fit.
    pub fn terminal_panes(&self) -> &[TerminalPane] {
        self.view.terminal_panes()
    }

    /// The terminal pass's glyph atlas at the scale of the frame drawn now: its size and how
    /// many glyphs are in it.
    pub fn terminal_atlas(&self) -> AtlasInfo {
        self.grids.atlas(self.view.scale_factor())
    }

    /// The display scales the terminal grids have an atlas for: those of the frames drawn.
    pub fn terminal_atlas_scales(&self) -> Vec<f32> {
        self.grids.scales()
    }
}

#[cfg(test)]
mod tests {
    use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
    use std::sync::mpsc::{channel, Sender};
    use std::sync::{Mutex, OnceLock};

    use super::*;
    use crate::view::tests::{editor_with, evil_editor_with, keys, type_text};
    use edom_core::KeyChord;

    mod bar;
    mod prompt;

    type Job = Box<dyn FnOnce(&mut Renderer) + Send>;
    type Request = (Job, Sender<std::thread::Result<()>>);

    /// One renderer for all GPU tests: creating a device and compiling vello's shaders takes
    /// long enough that doing it per test would dominate the run. A renderer cannot move
    /// between threads (its style engine and box tree are not `Send`), so it lives on a
    /// thread of its own and the tests send it their bodies. `None` if there is no GPU.
    fn worker() -> Option<&'static Mutex<Sender<Request>>> {
        static WORKER: OnceLock<Option<Mutex<Sender<Request>>>> = OnceLock::new();
        WORKER
            .get_or_init(|| {
                let (jobs, queue) = channel::<Request>();
                let (ready, is_ready) = channel();
                std::thread::spawn(move || {
                    let mut renderer = match Renderer::try_new() {
                        Ok(renderer) => renderer,
                        Err(error) => {
                            eprintln!("GPU tests will be skipped: {error}");
                            let _ = ready.send(false);
                            return;
                        }
                    };
                    let _ = ready.send(true);
                    for (job, reply) in queue {
                        renderer.set_scale_factor(1.0);
                        renderer.set_theme(Theme::default());
                        renderer.reset_scroll();
                        renderer.clear_terminal_grids();
                        let result = catch_unwind(AssertUnwindSafe(|| job(&mut renderer)));
                        let _ = reply.send(result);
                    }
                });
                is_ready.recv().unwrap_or(false).then(|| Mutex::new(jobs))
            })
            .as_ref()
    }

    /// The echo area of the last frame without the row of workspaces at its end: where
    /// messages and pending keys go.
    fn echo_before_the_row(renderer: &Renderer) -> Rect {
        let echo = renderer.echo_rect().expect("echo area");
        let row = renderer.workspace_marks();
        let end = row.first().map_or(echo.x + echo.width, |mark| mark.rect.x);
        Rect {
            width: end - echo.x,
            ..echo
        }
    }

    /// Run `test` with the shared renderer in its default state, or report it as skipped when
    /// there is no GPU. A panic in `test` is this test's panic.
    fn with_renderer(name: &str, test: impl FnOnce(&mut Renderer) + Send + 'static) {
        let Some(worker) = worker() else {
            edom_test_support::skip("gpu", &format!("{name}: no usable GPU adapter"));
            return;
        };
        let (reply, result) = channel();
        worker
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .send((Box::new(test), reply))
            .expect("the renderer thread is running");
        if let Err(panic) = result.recv().expect("the renderer thread answers") {
            resume_unwind(panic);
        }
    }

    fn draw(renderer: &mut Renderer, editor: &Editor, width: u32, height: u32) -> Frame {
        let mut frame = Frame::new(width, height);
        renderer.render(editor, &mut frame);
        frame
    }

    fn channels(pixel: u32) -> [i32; 3] {
        [16, 8, 0].map(|shift| ((pixel >> shift) & 0xFF) as i32)
    }

    /// Whether two colours are the same up to rounding on the GPU.
    fn close(a: u32, b: u32) -> bool {
        channels(a)
            .iter()
            .zip(channels(b))
            .all(|(x, y)| (x - y).abs() <= 2)
    }

    /// Pixels in `rect` that are (close to) `color`.
    fn count_in(frame: &Frame, rect: Rect, color: u32) -> usize {
        let mut n = 0;
        for y in rect.y..rect.y + rect.height {
            for x in rect.x..rect.x + rect.width {
                if close(frame.pixels[(y * frame.width + x) as usize], color) {
                    n += 1;
                }
            }
        }
        n
    }

    /// Pixels in `rect` that are not `color`.
    fn count_other(frame: &Frame, rect: Rect, color: u32) -> usize {
        (rect.width * rect.height) as usize - count_in(frame, rect, color)
    }

    fn area(rect: Rect) -> usize {
        (rect.width * rect.height) as usize
    }

    #[test]
    fn empty_and_non_empty_buffers_differ() {
        with_renderer("empty_and_non_empty_buffers_differ", |renderer| {
            let theme = Theme::default();
            let empty = draw(renderer, &Editor::new(), 320, 120);
            let first_cell = renderer.cursor_rect().expect("cursor in the first cell");
            let text = draw(renderer, &editor_with("hello"), 320, 120);
            assert_ne!(empty, text);
            // In the empty buffer the first cell is the cursor block.
            assert_eq!(count_other(&empty, first_cell, theme.cursor), 0);
            // With text it holds the "h": dark pixels on the background, no cursor colour.
            assert_eq!(count_in(&text, first_cell, theme.cursor), 0);
            let ink = count_other(&text, first_cell, theme.background);
            assert!(ink > 5 && ink < area(first_cell), "{ink} inked pixels");
        });
    }

    #[test]
    fn background_fills_the_frame_and_alpha_bits_are_clear() {
        with_renderer(
            "background_fills_the_frame_and_alpha_bits_are_clear",
            |renderer| {
                let theme = Theme::default();
                let mut frame = Frame::new(64, 48);
                frame.pixels.fill(0x00AB_CDEF);
                renderer.render(&Editor::new(), &mut frame);
                assert!(frame.pixels.iter().all(|p| *p != 0x00AB_CDEF));
                assert!(frame.pixels.iter().all(|p| p >> 24 == 0));
                // Top-right corner: nothing drawn there, so it is the background.
                assert!(close(frame.pixels[63], theme.background));
            },
        );
    }

    #[test]
    fn rendering_is_repeatable() {
        with_renderer("rendering_is_repeatable", |renderer| {
            let editor = editor_with("abc\ndef");
            let first = draw(renderer, &editor, 200, 100);
            draw(
                renderer,
                &editor_with("something else\n\nentirely"),
                200,
                100,
            );
            let again = draw(renderer, &editor, 200, 100);
            assert_eq!(first, again);
        });
    }

    // spec: engine/rendering#R37
    #[test]
    fn cursor_block_is_drawn_where_cursor_rect_says() {
        with_renderer("cursor_block_is_drawn_where_cursor_rect_says", |renderer| {
            let theme = Theme::default();
            let mut editor = editor_with("abc\nxy");

            // End of the second line: a solid block.
            let frame = draw(renderer, &editor, 320, 120);
            let at_end = renderer.cursor_rect().expect("cursor visible");
            let (_, line_h) = renderer.cell_size();
            assert!(at_end.y >= line_h, "second line: {at_end:?}");
            assert_eq!(count_other(&frame, at_end, theme.cursor), 0);

            // One left: the block is on the "y", which shows in the cursor's text colour.
            editor.handle_key(KeyChord::ctrl('b'));
            let frame = draw(renderer, &editor, 320, 120);
            let on_y = renderer.cursor_rect().expect("cursor visible");
            assert!(on_y.x < at_end.x);
            assert_eq!(count_in(&frame, at_end, theme.cursor), 0);
            let blue = count_in(&frame, on_y, theme.cursor);
            assert!(
                blue > area(on_y) / 2,
                "{blue} of {} in {on_y:?}",
                area(on_y)
            );
            assert!(count_in(&frame, on_y, theme.cursor_text) > 0);
            assert_eq!(count_in(&frame, on_y, theme.foreground), 0);
        });
    }

    // spec: engine/rendering#R52
    #[test]
    fn echo_area_shows_the_message() {
        with_renderer("echo_area_shows_the_message", |renderer| {
            let background = Theme::default().echo_background;
            let mut editor = editor_with("text");
            let quiet = draw(renderer, &editor, 320, 120);
            let echo = renderer.echo_rect().expect("echo area");
            assert_eq!(echo.y + echo.height, 120);
            // Nothing is in it but the row of workspaces at its end.
            let free = echo_before_the_row(renderer);
            assert!(free.width > 250, "{free:?}");
            assert_eq!(count_other(&quiet, free, background), 0);

            editor.set_message("Quit");
            let loud = draw(renderer, &editor, 320, 120);
            assert!(count_other(&loud, echo, background) > 10);
            // Only the echo area changed.
            let above = (echo.y * 320) as usize;
            assert_eq!(quiet.pixels[..above], loud.pixels[..above]);
        });
    }

    // spec: engine/rendering#R52
    #[test]
    fn echo_area_shows_the_pending_prefix() {
        with_renderer("echo_area_shows_the_pending_prefix", |renderer| {
            let mut editor = Editor::new();
            editor.handle_key(KeyChord::ctrl('h'));
            let frame = draw(renderer, &editor, 320, 120);
            let echo = renderer.echo_rect().unwrap();
            assert!(count_other(&frame, echo, Theme::default().echo_background) > 10);
        });
    }

    // spec: engine/rendering#R36
    #[test]
    fn insert_state_draws_a_bar_and_normal_state_a_block() {
        with_renderer(
            "insert_state_draws_a_bar_and_normal_state_a_block",
            |renderer| {
                let theme = Theme::default();
                let mut editor = evil_editor_with("abc");
                keys(&mut editor, "l");

                let frame = draw(renderer, &editor, 320, 120);
                let block = renderer.cursor_rect().expect("cursor visible");
                let (cell_w, _) = renderer.cell_size();
                assert!(block.width.abs_diff(cell_w) <= 1, "{block:?}");
                let blue = count_in(&frame, block, theme.cursor);
                assert!(blue > area(block) / 2, "{blue} of {}", area(block));
                assert!(count_in(&frame, block, theme.cursor_text) > 0);

                keys(&mut editor, "i");
                let frame = draw(renderer, &editor, 320, 120);
                let bar = renderer.cursor_rect().expect("cursor visible");
                assert_eq!((bar.x, bar.y, bar.height), (block.x, block.y, block.height));
                assert_eq!(bar.width, 2);
                assert_eq!(count_other(&frame, bar, theme.cursor), 0);
                // The rest of the cell shows the character in the normal text colour.
                let rest = Rect {
                    x: bar.x + bar.width + 1,
                    width: block.width - bar.width - 1,
                    ..block
                };
                assert_eq!(count_in(&frame, rest, theme.cursor), 0);
                assert!(count_other(&frame, rest, theme.background) > 0);

                keys(&mut editor, "ESC");
                let frame = draw(renderer, &editor, 320, 120);
                let again = renderer.cursor_rect().expect("cursor visible");
                assert_eq!(again, block);
                assert!(count_in(&frame, again, theme.cursor) > area(again) / 2);
            },
        );
    }

    /// The pixels of the rows `rect` covers, across the whole frame.
    fn rows_of(frame: &Frame, rect: Rect) -> Vec<u32> {
        let (from, to) = (rect.y * frame.width, (rect.y + rect.height) * frame.width);
        frame.pixels[from as usize..to as usize].to_vec()
    }

    #[test]
    fn mode_line_shows_the_evil_state_and_the_echo_area_stays_free() {
        with_renderer(
            "mode_line_shows_the_evil_state_and_the_echo_area_stays_free",
            |renderer| {
                let theme = Theme::default();
                let mut editor = evil_editor_with("text");
                let normal = draw(renderer, &editor, 480, 120);
                let line = renderer.mode_line().expect("mode line").rect;
                // The row of workspaces is at the end of the echo line; the rest is free.
                let echo = echo_before_the_row(renderer);
                assert_eq!(count_other(&normal, echo, theme.echo_background), 0);
                assert_eq!(line.y + line.height, echo.y);

                // Each state draws a different mode line and leaves the echo area empty.
                let mut seen = vec![rows_of(&normal, line)];
                for state in ["i", "ESC v", "V"] {
                    keys(&mut editor, state);
                    let frame = draw(renderer, &editor, 480, 120);
                    assert_eq!(
                        count_other(&frame, echo, theme.echo_background),
                        0,
                        "{state}"
                    );
                    let pixels = rows_of(&frame, line);
                    assert!(!seen.contains(&pixels), "{state}");
                    seen.push(pixels);
                }

                // A pending operator shows in the echo area like a pending prefix.
                keys(&mut editor, "ESC 2 d");
                let pending = draw(renderer, &editor, 480, 120);
                assert!(count_other(&pending, echo, theme.echo_background) > 10);

                keys(&mut editor, "ESC");
                let back = draw(renderer, &editor, 480, 120);
                assert_eq!(count_other(&back, echo, theme.echo_background), 0);
                assert_eq!(rows_of(&back, line), seen[0]);
            },
        );
    }

    #[test]
    fn mode_line_is_a_band_with_text_and_the_workspace_row_comes_when_they_change() {
        with_renderer(
            "mode_line_is_a_band_with_text_and_the_workspace_row_comes_when_they_change",
            |renderer| {
                let theme = Theme::default();
                let band = theme.mode_line_background();
                let mut editor = editor_with("text");
                let frame = draw(renderer, &editor, 480, 160);
                let mode_line = renderer.mode_line().expect("mode line").clone();
                let line = mode_line.rect;
                assert_eq!((line.x, line.width), (0, 480));
                // Mostly the band's colour, with ink on it, and no cursor colour.
                let band_pixels = count_in(&frame, line, band);
                assert!(
                    band_pixels > area(line) * 3 / 4,
                    "{band_pixels} of {}",
                    area(line)
                );
                let ink = count_in(&frame, line, theme.echo_foreground);
                assert!(ink > 20, "{ink} inked pixels");
                assert_eq!(count_in(&frame, line, theme.cursor), 0);
                // The mode line names the workspace, so the echo line has no row of them.
                assert!(renderer.workspace_marks().is_empty());
                // The band is not the text area's or the echo area's colour.
                assert_eq!(count_in(&frame, line, theme.background), 0);
                let above = Rect {
                    y: line.y - 1,
                    height: 1,
                    ..line
                };
                assert_eq!(count_other(&frame, above, theme.background), 0);

                // A second workspace to the right: for a moment the row is there, two marks,
                // the second one marked: its number on the cursor's colour. From there the
                // first is the plain one on the left.
                keys(&mut editor, "s-L");
                type_text(&mut editor, "more");
                let there = draw(renderer, &editor, 480, 160);
                let marks = renderer.workspace_marks();
                assert_eq!(marks.len(), 2);
                assert_eq!(count_in(&there, marks[0].rect, theme.cursor), 0);
                assert!(count_in(&there, marks[0].rect, theme.echo_background) > 0);
                let marked = count_in(&there, marks[1].rect, theme.cursor);
                assert!(marked > area(marks[1].rect) / 2);
                assert!(marked < area(marks[1].rect), "the number is written on it");
                keys(&mut editor, "s-h");
                let back = draw(renderer, &editor, 480, 160);
                let marks = renderer.workspace_marks();
                assert_eq!(count_in(&back, marks[1].rect, theme.cursor), 0);
                assert!(count_in(&back, marks[0].rect, theme.cursor) > area(marks[0].rect) / 2);
                // Only the echo line differs from the first frame, which had no row: same
                // buffer, same point, so the same text and the same mode line.
                assert_ne!(
                    rows_of(&back, echo_of(renderer)),
                    rows_of(&frame, echo_of(renderer))
                );
                let above_echo = ((line.y + line.height) * 480) as usize;
                assert_eq!(back.pixels[..above_echo], frame.pixels[..above_echo]);
            },
        );
    }

    fn echo_of(renderer: &Renderer) -> Rect {
        renderer.echo_rect().expect("echo area")
    }

    #[test]
    fn mode_line_follows_point_and_the_modified_flag() {
        with_renderer(
            "mode_line_follows_point_and_the_modified_flag",
            |renderer| {
                let mut editor = Editor::new();
                let clean = draw(renderer, &editor, 480, 160);
                let line = renderer.mode_line().expect("mode line").rect;
                editor.handle_key(KeyChord::char('a'));
                let typed = draw(renderer, &editor, 480, 160);
                assert_ne!(rows_of(&clean, line), rows_of(&typed, line));
                editor.handle_key(KeyChord::ctrl('b'));
                let moved = draw(renderer, &editor, 480, 160);
                assert_ne!(rows_of(&typed, line), rows_of(&moved, line));
                // Back to the unmodified buffer: the same line as at the start.
                editor.undo();
                let undone = draw(renderer, &editor, 480, 160);
                assert_eq!(rows_of(&clean, line), rows_of(&undone, line));

                // No room: no mode line, and nothing panics.
                draw(renderer, &editor, 480, 30);
                assert!(renderer.mode_line().is_none());
            },
        );
    }

    // spec: engine/rendering#R7
    #[test]
    fn the_popup_is_drawn_over_the_text_with_its_selected_row_highlighted() {
        with_renderer(
            "the_popup_is_drawn_over_the_text_with_its_selected_row_highlighted",
            |renderer| {
                use edom_core::{Popup, PopupKind, PopupRow};
                let theme = Theme::default();
                let mut editor = editor_with("pri\nsecond line\nthird line\nfourth\n");
                let buffer = editor.current_buffer();
                editor.set_point(buffer, 3).unwrap();
                let plain = draw(renderer, &editor, 480, 240);
                let rows: Vec<PopupRow> = ["print", "println", "printf_like"]
                    .iter()
                    .map(|label| {
                        PopupRow::new(*label)
                            .kind(Some(PopupKind::Function))
                            .annotation("macro")
                    })
                    .collect();
                editor.set_popup(
                    "test",
                    Some(Popup::new(buffer, 0, rows).with_selected(Some(1))),
                );
                let frame = draw(renderer, &editor, 480, 240);
                let rects = renderer.popup_rects().expect("drawn").clone();
                assert_eq!(rects.rows.len(), 3);
                // The selected row is the selection colour under its text.
                let selected = rects.rows[1];
                let highlighted = count_in(&frame, selected, theme.selection);
                assert!(
                    highlighted > area(selected) / 2,
                    "{highlighted} of {}",
                    area(selected)
                );
                assert_eq!(count_in(&frame, rects.rows[0], theme.selection), 0);
                // The text under the popup is covered; outside it nothing changed.
                assert_ne!(
                    count_other(&frame, rects.rows[0], theme.background),
                    count_other(&plain, rects.rows[0], theme.background)
                );
                let left_of = Rect {
                    x: 0,
                    y: 0,
                    width: 480,
                    height: rects.rect.y,
                };
                assert_eq!(
                    count_other(&frame, left_of, theme.background),
                    count_other(&plain, left_of, theme.background)
                );
                editor.set_popup("test", None);
                let gone = draw(renderer, &editor, 480, 240);
                assert!(renderer.popup_rects().is_none());
                assert_eq!(gone.pixels, plain.pixels);
            },
        );
    }

    // spec: engine/rendering#R38
    #[test]
    fn visual_selection_is_highlighted() {
        with_renderer("visual_selection_is_highlighted", |renderer| {
            let theme = Theme::default();
            let mut editor = evil_editor_with("hello world\nsecond");
            let plain = draw(renderer, &editor, 320, 120);
            assert!(renderer.selection_rects().is_empty());
            let everything = Rect {
                x: 0,
                y: 0,
                width: 320,
                height: 120,
            };
            assert_eq!(count_in(&plain, everything, theme.selection), 0);

            keys(&mut editor, "v e");
            let frame = draw(renderer, &editor, 320, 120);
            let rects = renderer.selection_rects().to_vec();
            assert_eq!(rects.len(), 1);
            let cursor = renderer.cursor_rect().expect("cursor visible");
            // The highlight minus the cursor block at its end: mostly the selection colour,
            // with the text drawn on top in the foreground colour.
            let body = Rect {
                width: cursor.x - rects[0].x,
                ..rects[0]
            };
            let highlighted = count_in(&frame, body, theme.selection);
            assert!(
                highlighted > area(body) / 2,
                "{highlighted} of {}",
                area(body)
            );
            assert_eq!(count_in(&frame, body, theme.background), 0);
            assert!(count_in(&frame, cursor, theme.cursor) > area(cursor) / 2);
            // Nothing outside the highlight has its colour.
            let total = count_in(&frame, everything, theme.selection);
            assert_eq!(total, count_in(&frame, rects[0], theme.selection));

            keys(&mut editor, "V j");
            draw(renderer, &editor, 320, 120);
            assert_eq!(renderer.selection_rects().len(), 2);

            keys(&mut editor, "ESC");
            let frame = draw(renderer, &editor, 320, 120);
            assert_eq!(count_in(&frame, everything, theme.selection), 0);
        });
    }

    /// The selection is the buffer's: every window that shows the buffer draws it, from
    /// the buffer's anchor to that window's own point, selected or not.
    // spec: engine/rendering#R38
    #[test]
    fn a_window_that_is_not_selected_draws_its_buffers_selection() {
        with_renderer(
            "a_window_that_is_not_selected_draws_its_buffers_selection",
            |renderer| {
                let theme = Theme::default();
                let mut editor = evil_editor_with("hello world\nsecond");
                let left = editor.selected_window();
                keys(&mut editor, "C-w v");
                let right = editor.selected_window();
                assert_ne!(left, right);
                let text_of = |renderer: &Renderer, window| {
                    renderer
                        .window_frames()
                        .iter()
                        .find(|frame| frame.window == window)
                        .and_then(|frame| frame.text)
                        .expect("the window was drawn")
                };
                let frame = draw(renderer, &editor, 640, 120);
                for window in [left, right] {
                    let text = text_of(renderer, window);
                    assert_eq!(count_in(&frame, text, theme.selection), 0);
                }

                // Two windows on one buffer: the right one selects `world`, the left one,
                // whose point is at the start, shows the selection from there to the anchor.
                keys(&mut editor, "w v e");
                let frame = draw(renderer, &editor, 640, 120);
                let in_left = count_in(&frame, text_of(renderer, left), theme.selection);
                let in_right = count_in(&frame, text_of(renderer, right), theme.selection);
                assert!(in_left > 0 && in_right > 0, "{in_left} {in_right}");

                // The left window shows another buffer, which is in normal state: nothing
                // is highlighted there. Selecting it leaves the first buffer in visual
                // state, and its window, now not the selected one, still shows that.
                let other = editor.create_buffer("other");
                editor.set_window_buffer(left, other).unwrap();
                editor.select_window(left).unwrap();
                assert_eq!(editor.selection(), None);
                let frame = draw(renderer, &editor, 640, 120);
                assert!(renderer.selection_rects().is_empty());
                assert_eq!(
                    count_in(&frame, text_of(renderer, left), theme.selection),
                    0
                );
                // At least as much as before: its cursor is hollow now and hides less.
                let still = count_in(&frame, text_of(renderer, right), theme.selection);
                assert!(still >= in_right, "{still} {in_right}");
            },
        );
    }

    // spec: engine/rendering#R11
    #[test]
    fn zero_and_tiny_frames_do_not_panic() {
        with_renderer("zero_and_tiny_frames_do_not_panic", |renderer| {
            let editor = editor_with("some text\nand more\n日本語 e\u{301}\t|");
            for scale in [1.0, 2.0] {
                renderer.set_scale_factor(scale);
                for (width, height) in [(0, 0), (0, 10), (10, 0), (1, 1), (2, 3), (7, 5), (3, 200)]
                {
                    let frame = draw(renderer, &editor, width, height);
                    assert_eq!(frame.pixels.len(), (width * height) as usize);
                }
            }
        });
    }

    // spec: engine/rendering#R33
    // spec: engine/rendering#R66
    #[test]
    fn mismatched_and_oversized_frames_are_handled() {
        with_renderer("mismatched_and_oversized_frames_are_handled", |renderer| {
            let mut frame = Frame::new(20, 20);
            frame.pixels.truncate(7);
            renderer.render(&Editor::new(), &mut frame);
            assert_eq!(frame.pixels.len(), 400);

            let mut huge = Frame {
                width: 100_000,
                height: 1,
                pixels: Vec::new(),
            };
            let error = renderer.try_render(&Editor::new(), &mut huge).unwrap_err();
            assert!(matches!(error, RenderError::TooLarge { .. }), "{error}");
        });
    }

    // spec: engine/rendering#R71
    #[test]
    fn a_lost_device_fails_a_frame_and_a_later_one_is_drawn_on_another() {
        with_renderer("a_lost_device_fails_a_frame", |_| {
            // A renderer of its own: the shared one is not lost for the other tests.
            let mut renderer = Renderer::try_new().expect("a second renderer");
            let editor = editor_with("hello\n");
            let before = draw(&mut renderer, &editor, 64, 32);
            renderer.lose_device();
            let _ = renderer.wait_for_gpu();
            let mut frame = Frame::new(64, 32);
            let mut failed = Vec::new();
            for _ in 0..4 {
                match renderer.try_render(&editor, &mut frame) {
                    Ok(_) => break,
                    Err(error) => failed.push(error.to_string()),
                }
            }
            assert!(!failed.is_empty(), "the frame after the loss fails");
            assert!(failed.len() < 4, "a later frame is drawn: {failed:?}");
            assert!(
                failed.iter().any(|why| why.contains("device lost")),
                "{failed:?}"
            );
            assert_eq!(frame.pixels, before.pixels);
        });
    }

    // spec: engine/rendering#R39
    #[test]
    fn non_ascii_and_long_lines_render() {
        with_renderer("non_ascii_and_long_lines_render", |renderer| {
            let theme = Theme::default();
            let mut editor = editor_with("naïve ∀x λ→ 日本語 🙂 e\u{301}\n");
            type_text(&mut editor, &"long ".repeat(200));
            let frame = draw(renderer, &editor, 240, 80);
            let cursor = renderer.cursor_rect().expect("cursor visible");
            assert!(cursor.x + cursor.width <= 240);
            assert_eq!(count_other(&frame, cursor, theme.cursor), 0);
        });
    }

    /// Pixels in `rect` within a few steps of `color` on every channel: the inside of
    /// glyph stems drawn in that colour, whatever the edges blend to.
    fn count_near(frame: &Frame, rect: Rect, color: u32) -> usize {
        let want = channels(color);
        let mut n = 0;
        for y in rect.y..(rect.y + rect.height).min(frame.height) {
            for x in rect.x..(rect.x + rect.width).min(frame.width) {
                let got = channels(frame.pixels[(y * frame.width + x) as usize]);
                n += usize::from(want.iter().zip(got).all(|(a, b)| (a - b).abs() <= 24));
            }
        }
        n
    }

    // spec: engine/rendering#R18, engine/syntax#R29
    #[test]
    fn keywords_are_drawn_in_the_keyword_colour() {
        with_renderer("keywords_are_drawn_in_the_keyword_colour", |renderer| {
            use edom_core::edom_syntax::{Face, Language};
            let theme = Theme::default();
            renderer.set_scale_factor(2.0);
            let mut editor = editor_with("fn main() {\n    let s = \"string\";\n}\n");
            let (width, height) = (600, 400);
            let whole = Rect {
                x: 0,
                y: 0,
                width,
                height,
            };
            let plain = draw(renderer, &editor, width, height);
            for face in [Face::Keyword, Face::Function, Face::String] {
                assert_eq!(count_near(&plain, whole, theme.face(face)), 0, "{face:?}");
            }
            let id = editor.current_buffer();
            editor
                .set_buffer_language(id, Some(Language::Rust))
                .unwrap();
            editor.finish_syntax();
            let lit = draw(renderer, &editor, width, height);
            // Characters `from..to` of a line, as the frame drew them.
            let line_start = |line: usize| editor.buffer(id).unwrap().line_start(line);
            let mut cells = |line: usize, from: usize, to: usize| {
                let a = renderer
                    .text_rect(&editor, id, line_start(line) + from)
                    .unwrap();
                let b = renderer
                    .text_rect(&editor, id, line_start(line) + to - 1)
                    .unwrap();
                Rect {
                    width: b.x + b.width - a.x,
                    ..a
                }
            };
            let (fn_, main, let_, s, string) = (
                cells(0, 0, 2),
                cells(0, 3, 7),
                cells(1, 4, 7),
                cells(1, 8, 9),
                cells(1, 13, 19),
            );
            let keyword = theme.face(Face::Keyword);
            assert!(count_near(&lit, fn_, keyword) > 10, "fn");
            assert!(count_near(&lit, let_, keyword) > 10, "let");
            assert_eq!(count_near(&lit, main, keyword), 0, "main");
            assert!(
                count_near(&lit, main, theme.face(Face::Function)) > 10,
                "main"
            );
            assert!(
                count_near(&lit, string, theme.face(Face::String)) > 10,
                "string"
            );
            // Plain text stays in the text colour: `s` is a variable.
            assert_eq!(count_near(&lit, s, keyword), 0, "s");
            assert!(count_near(&lit, s, theme.foreground) > 10, "s");
        });
    }

    // spec: engine/rendering#R40
    #[test]
    fn hidpi_draws_larger_glyphs() {
        with_renderer("hidpi_draws_larger_glyphs", |renderer| {
            let editor = editor_with("M");
            let background = Theme::default().background;
            let ink = |renderer: &mut Renderer, scale: f32| {
                renderer.set_scale_factor(scale);
                let frame = draw(renderer, &editor, 200, 200);
                let (cell_w, line_h) = renderer.cell_size();
                let pad = (4.0 * scale) as u32;
                let cell = Rect {
                    x: pad,
                    y: pad,
                    width: cell_w,
                    height: line_h,
                };
                count_other(&frame, cell, background)
            };
            let (one, two) = (ink(renderer, 1.0), ink(renderer, 2.0));
            assert!(two > 2 * one, "{one} inked pixels at 1x, {two} at 2x");
        });
    }

    #[test]
    fn timings_split_scene_gpu_and_readback() {
        with_renderer("timings_split_scene_gpu_and_readback", |renderer| {
            let mut editor = editor_with("one\ntwo\nthree");
            let mut frame = Frame::new(320, 200);
            let cold = renderer.try_render(&editor, &mut frame).expect("render");
            assert_eq!(cold, renderer.last_timings());
            assert!(cold.lines_shaped >= 3);
            assert!(cold.scene > Duration::ZERO);
            assert!(cold.submit > Duration::ZERO);
            assert!(cold.readback > Duration::ZERO);
            assert_eq!(
                (cold.acquire, cold.present),
                (Duration::ZERO, Duration::ZERO)
            );
            assert_eq!(cold.cpu(), cold.scene + cold.submit);
            assert_eq!(cold.total(), cold.cpu() + cold.gpu + cold.readback);

            editor.handle_key(KeyChord::char('!'));
            let warm = renderer.try_render(&editor, &mut frame).expect("render");
            assert_eq!(warm.lines_shaped, 1);

            // Scene building alone touches no GPU.
            let scene = renderer.build_scene(&editor, 320, 200);
            let only_scene = renderer.last_timings();
            assert_eq!(only_scene.scene, scene);
            assert_eq!(only_scene.lines_shaped, 0);
            assert_eq!(only_scene.total(), scene);
        });
    }

    /// Pixels of `a` and `b` that differ by more than `by` in a channel.
    fn differing(a: &Frame, b: &Frame, by: i32) -> usize {
        a.pixels
            .iter()
            .zip(&b.pixels)
            .filter(|(p, q)| {
                channels(**p)
                    .iter()
                    .zip(channels(**q))
                    .any(|(x, y)| (x - y).abs() > by)
            })
            .count()
    }

    /// Text and a selection, drawn by vello alone and through the atlas after `prime`.
    fn atlas_against_vello(
        renderer: &mut Renderer,
        prime: impl Fn(&mut Renderer),
    ) -> (Frame, Frame) {
        let mut editor = editor_with("one two three four\nfive six seven eight nine ten");
        let buffer = editor.current_buffer();
        editor.push_mark(buffer, 3, true);
        renderer.set_glyph_atlas(false);
        let vello = draw(renderer, &editor, 480, 160);
        renderer.set_glyph_atlas(true);
        prime(renderer);
        renderer.take_stats();
        let atlas = draw(renderer, &editor, 480, 160);
        (vello, atlas)
    }

    // spec: engine/rendering#R32
    // spec: engine/rendering#R72
    #[test]
    fn after_the_text_pass_fails_vello_draws_the_text() {
        with_renderer(
            "after_the_text_pass_fails_vello_draws_the_text",
            |renderer| {
                let (vello, frame) = atlas_against_vello(renderer, |r| r.text.fail());
                let stats = renderer.take_stats().glyphs;
                renderer.set_glyph_atlas(false);
                assert_eq!(stats.glyphs, 0, "{stats:?}");
                assert!(stats.fallback > 0, "{stats:?}");
                // The same text, selection and cursor, drawn by vello from the batch.
                let off = differing(&vello, &frame, 24);
                assert!(off < 40, "{off} pixels differ from vello's own frame");
            },
        );
    }

    // spec: engine/rendering#R72
    #[test]
    fn a_panic_before_the_text_pass_is_submitted_forgets_every_slot() {
        with_renderer(
            "a_panic_before_the_text_pass_is_submitted_forgets_every_slot",
            |renderer| {
                renderer.text = crate::glyphs::TextPass::new();
                renderer.set_glyph_atlas(true);
                renderer.text.panic_at_next_submit_for_test();
                let editor = editor_with("glyphs drawn into the atlas");
                let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    draw(renderer, &editor, 480, 160);
                }));
                assert!(panicked.is_err(), "the test's panic happened");
                // The rasters were in the encoder that was never submitted: no slot may
                // name them.
                assert_eq!(renderer.text.info().glyphs, 0);
                // The next frame draws them again.
                draw(renderer, &editor, 480, 160);
                assert!(renderer.text.info().glyphs > 0);
                renderer.text = crate::glyphs::TextPass::new();
                renderer.set_glyph_atlas(false);
            },
        );
    }

    // spec: engine/rendering#R22
    // spec: engine/rendering#R73
    #[test]
    fn a_full_atlas_has_vello_draw_the_frame_and_is_emptied() {
        with_renderer(
            "a_full_atlas_has_vello_draw_the_frame_and_is_emptied",
            |renderer| {
                // An atlas that holds a shelf of glyphs at most.
                renderer.text.drop_gpu();
                renderer.text.shrink_for_test(16);
                let (vello, frame) = atlas_against_vello(renderer, |_| {});
                let stats = renderer.take_stats().glyphs;
                assert!(stats.fallback > 0, "the frame was vello's: {stats:?}");
                assert_eq!(stats.glyphs, 0, "and none of it the atlas's: {stats:?}");
                let off = differing(&vello, &frame, 24);
                assert!(off < 40, "{off} pixels differ from vello's own frame");
                // The next frame starts the atlas again.
                let editor = editor_with("x");
                draw(renderer, &editor, 480, 160);
                assert!(renderer.take_stats().glyphs.resets > 0);
                renderer.text = crate::glyphs::TextPass::new();
                renderer.set_glyph_atlas(false);
            },
        );
    }

    // spec: engine/rendering#R11, engine/rendering#R33
    #[test]
    fn submit_wait_and_read_back_match_render() {
        with_renderer("submit_wait_and_read_back_match_render", |renderer| {
            let editor = editor_with("split\nframe");
            let whole = draw(renderer, &editor, 240, 96);
            // Draw something else so the offscreen texture no longer holds `whole`.
            draw(renderer, &editor_with("other"), 240, 96);

            let submitted = renderer.submit_offscreen(&editor, 240, 96).expect("submit");
            assert_eq!(submitted, renderer.last_timings());
            assert!(submitted.scene > Duration::ZERO);
            assert!(submitted.submit > Duration::ZERO);
            assert_eq!(
                (submitted.gpu, submitted.readback),
                (Duration::ZERO, Duration::ZERO)
            );
            assert_eq!(submitted.total(), submitted.cpu());

            renderer.wait_for_gpu().expect("wait");
            // The frame takes the submitted size whatever it was before.
            let mut frame = Frame::new(3, 5);
            let readback = renderer.read_back(&mut frame).expect("read back");
            assert!(readback > Duration::ZERO);
            assert_eq!(renderer.last_timings().readback, readback);
            assert_eq!(frame, whole);

            // Two submissions without a wait in between: the read-back is the later frame.
            renderer
                .submit_offscreen(&editor_with("other"), 240, 96)
                .expect("submit");
            renderer.submit_offscreen(&editor, 240, 96).expect("submit");
            let mut again = Frame::new(0, 0);
            renderer.read_back(&mut again).expect("read back");
            assert_eq!(again, whole);

            // A zero-sized frame has nothing to submit and reads back empty.
            let empty = renderer.submit_offscreen(&editor, 0, 40).expect("submit");
            assert_eq!(empty.submit, Duration::ZERO);
            let readback = renderer.read_back(&mut frame).expect("read back");
            assert_eq!(readback, Duration::ZERO);
            assert_eq!((frame.width, frame.height, frame.pixels.len()), (0, 40, 0));

            // A frame that could not be submitted leaves nothing to read back.
            let error = renderer.submit_offscreen(&editor, 100_000, 1).unwrap_err();
            assert!(matches!(error, RenderError::TooLarge { .. }), "{error}");
            assert!(renderer.read_back(&mut frame).is_err());
        });
    }

    /// What the scene draws after a terminal pane (a panel, a popup) is above the grid,
    /// though the grid's pass runs after vello: vello leaves the grid's pixels transparent
    /// and the pass draws under what is there.
    // spec: engine/rendering#R25
    #[test]
    fn what_the_scene_draws_over_a_terminal_stays_over_it() {
        with_renderer(
            "what_the_scene_draws_over_a_terminal_stays_over_it",
            |renderer| {
                use edom_terminal::Rgb;
                use vello::kurbo::{Affine, Rect as KurboRect};
                use vello::peniko::Fill;
                let editor = Editor::new();
                let buffer = editor.window_buffer(editor.selected_window()).unwrap();
                let red = Rgb::new(0xD0, 0x20, 0x20);
                let mut grid = GridSnapshot::new(30, 6, Rgb::new(0, 0, 0x40), red);
                grid.write(0, 0, "over and under", Rgb::new(255, 255, 255), red);
                renderer.set_terminal_grid(buffer, &grid);
                let (width, height) = (320, 160);
                // The scene below draws over the pane, which the view cannot know of.
                renderer.view.force_terminal_overlay(true);
                renderer.build_scene(&editor, width, height);
                let pane = renderer.terminal_panes()[0];
                // A green box over the middle of the grid, half transparent at its edge.
                let (x, y) = (f64::from(pane.grid.x) + 20.0, f64::from(pane.grid.y) + 10.0);
                let green = crate::view::color(0x0020_C040);
                renderer.scene.fill(
                    Fill::NonZero,
                    Affine::IDENTITY,
                    green,
                    None,
                    &KurboRect::new(x, y, x + 40.5, y + 30.0),
                );
                let mut pixels = vec![0u32; (width * height) as usize];
                let background = renderer.view.background();
                let scale = renderer.view.scale_factor();
                renderer
                    .gpu
                    .render_offscreen(
                        &renderer.scene,
                        background,
                        width,
                        height,
                        &mut pixels,
                        renderer.grids.at(scale),
                        &mut renderer.text,
                        // A frame of its own: the scene was changed after it was built.
                        &FrameParts {
                            key: (u64::MAX, width, height, 0, 0),
                            regions: &[],
                        },
                    )
                    .expect("render");
                let frame = Frame {
                    width,
                    height,
                    pixels,
                };
                let inside = Rect {
                    x: x as u32 + 2,
                    y: y as u32 + 2,
                    width: 30,
                    height: 20,
                };
                assert_eq!(count_in(&frame, inside, 0x0020_C040), area(inside));
                // Around it, the grid's background.
                let below = Rect {
                    y: y as u32 + 32,
                    height: 4,
                    ..inside
                };
                assert_eq!(count_in(&frame, below, red.to_u32()), area(below));
                // The box's half-covered right edge is a mix of the two, not black.
                let edge = frame.pixels[((y as u32 + 10) * width + x as u32 + 40) as usize];
                let [r, g, _] = channels(edge);
                assert!(r > 0x50 && g > 0x50, "{edge:06x}");
                renderer.remove_terminal_grid(buffer);
                renderer.view.force_terminal_overlay(false);
            },
        );
    }
}
