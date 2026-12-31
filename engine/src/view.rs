//! Scene building: turns editor state into a vello scene. CPU only; no GPU types appear here.
//!
//! The window is a styled document. [`crate::chrome`] keeps a tree of elements in step with
//! the editor (the editor's windows with their mode lines, the which-key panel, the echo
//! area, the minibuffer and its candidates); `ui.css` styles it; [`crate::boxes`] lays it
//! out with Taffy and paints it. [`View`] runs that pipeline once per frame and does only
//! what changed: a frame in which the chrome shows the same as before restyles nothing and
//! lays out nothing.
//!
//! Text buffers are not laid out by the box tree. Each of the editor's windows has a `view`
//! element, which is one opaque box, and [`crate::leaf`] draws the visible lines of the
//! window's buffer into it, with the cursor at the window's point and, in the selected
//! window, the visual selection. The first line of a window is the core's
//! (`WindowView::top_line`); the view keeps the horizontal offset. It reads only the visible
//! lines from the buffer's rope, so building a scene does not get slower as the buffer
//! grows. The minibuffer's input is one more view, one line high and as wide as its text.
//!
//! Each window has a mode line under it, in the layout of the owner's doom-modeline
//! ([`ModeLineText`], [`crate::modeline`], decision 0021): the evil state's block, the
//! workspace and the buffer's place in it, the buffer, version control, the position, the
//! breadcrumbs, and diagnostics and the mode at the right end. The mode line of a window
//! that is not selected is dimmed. The row of
//! workspaces is at the end of the echo line ([`WorkspaceMark`]).
//!
//! While a prompt is active ([`Editor::minibuffer`]) the bottom line shows the prompt and its
//! input with the cursor in it, the matching candidates are listed in rows above it, and the
//! window the prompt was opened from keeps a hollow cursor, as the windows that are not
//! selected always have. All of this follows from the editor's state, so every front end
//! that builds a scene gets it.
//!
//! The cursor is a block, except in evil insert state, where it is a thin bar before the
//! character at point.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::time::Instant;

use std::sync::Arc;

use edom_core::edom_syntax::Face;
use edom_core::{
    BufferId, Editor, EvilState, FrameId, LineNumbers, Minibuffer, ModeLineJob, NodeId, Tree,
    WhichKey, WindowId, WindowLayout, WindowView,
};
use edom_core::{Palette, ThemeSpec};
use edom_style::{taffy, Origin, StyleEngine};
use vello::kurbo::{Affine, Rect as KurboRect};
use vello::peniko::{Color, Fill};
use vello::Scene;

use crate::bar::{page_bar, PageBar};
use crate::boxes::{BoxTree, LayoutStats};
use crate::chrome::{Chrome, ChromeFrame};
use crate::damage::{hash_between, Mark, PaintRegion, RegionKey};
use crate::document::{Documents, PageRequest};
use crate::glyphs::GlyphBatch;
use crate::leaf::{
    offset_at, one_line, one_line_width, one_line_x, paint_lines, paint_one_line, pixel_rect,
    pop_clip, push_clip, rect_at, rows_in, CursorShape, FaceColors, Gutter, LeafColors,
    LeafContext, LeafDrawn, LeafScroll, NumberDrawn, LONG_LINE,
};
use crate::modeline::ModeLinePart;
use crate::popup::{Anchor, PopupRects, PopupView};
use crate::scroll::Scroll;
use crate::termgrid::{GridInfo, Grids, PaneDraw, TerminalPane};
use crate::text::{Metrics, Text};
use crate::which_key::Shown;
use crate::windows::{PageSurface, WindowFrame};

/// Default font size in points (logical pixels).
pub const DEFAULT_FONT_SIZE: f32 = 14.0;

/// A theme as the renderer draws it (decisions 0019 and 0033): the editor's
/// [`ThemeSpec`], with the colours most of the drawing reads as fields. Colours are
/// `0x00RRGGBB`.
#[derive(Debug, Clone, PartialEq)]
pub struct Theme {
    pub background: u32,
    pub foreground: u32,
    /// The block cursor.
    pub cursor: u32,
    /// The character under the cursor.
    pub cursor_text: u32,
    /// Behind the visual selection.
    pub selection: u32,
    pub echo_background: u32,
    pub echo_foreground: u32,
    /// The colour of each syntax face, indexed by [`Face::index`] ([`Theme::face`]).
    pub syntax: [u32; Face::ALL.len()],
    /// The rest: every other colour, the faces' italic and bold, the terminal's colours,
    /// the leaf painter's choices and the theme's stylesheet.
    pub spec: Arc<ThemeSpec>,
}

impl Default for Theme {
    fn default() -> Theme {
        Theme::light()
    }
}

impl Theme {
    /// The theme of `spec`.
    pub fn from_spec(spec: Arc<ThemeSpec>) -> Theme {
        let p = spec.palette;
        Theme {
            background: p.background,
            foreground: p.foreground,
            cursor: p.cursor,
            cursor_text: p.cursor_text,
            selection: p.selection,
            echo_background: p.echo_background,
            echo_foreground: p.echo_foreground,
            syntax: spec.faces.map(|style| style.color),
            spec,
        }
    }

    /// A built-in theme by name.
    pub fn named(name: &str) -> Option<Theme> {
        edom_core::builtin_theme(name).map(Theme::from_spec)
    }

    /// The first light theme, black on white (`edom-light`). The same as [`Theme::default`].
    pub fn light() -> Theme {
        Theme::named(edom_core::DEFAULT_LIGHT_THEME).expect("built in")
    }

    /// The first dark theme (`edom-dark`): a rose-tinted near black with a pale pink text
    /// and a rose cursor (decision 0019).
    pub fn dark() -> Theme {
        Theme::named(edom_core::DEFAULT_DARK_THEME).expect("built in")
    }

    /// The theme's name.
    pub fn name(&self) -> &str {
        &self.spec.name
    }

    /// Every colour of the theme but the syntax faces'.
    pub fn palette(&self) -> &Palette {
        &self.spec.palette
    }

    /// Whether the background is dark (its luma under one half), which picks the shades of
    /// the colours derived from the theme.
    pub fn is_dark(&self) -> bool {
        is_dark(self.background)
    }

    /// The colour of a syntax face.
    pub fn face(&self, face: Face) -> u32 {
        self.syntax[face.index()]
    }

    /// Whether a syntax face is drawn in italic and in bold: the theme's choice, and with
    /// `italic_constructs` (modus-themes-italic-constructs) comments, docstrings and
    /// keywords in italic too.
    pub fn face_style(&self, face: Face, italic_constructs: bool) -> (bool, bool) {
        let style = self.spec.face(face);
        let construct = matches!(face, Face::Comment | Face::Docstring | Face::Keyword);
        (style.italic || (italic_constructs && construct), style.bold)
    }

    /// Behind the mode line of the selected window. Its text is in
    /// [`Theme::mode_line_foreground`].
    pub fn mode_line_background(&self) -> u32 {
        self.palette().mode_line_background
    }

    pub fn mode_line_foreground(&self) -> u32 {
        self.palette().mode_line_foreground
    }

    /// Behind the mode line of a window that is not selected.
    pub fn mode_line_inactive(&self) -> u32 {
        self.palette().mode_line_inactive
    }

    /// Text that recedes on the selected window's mode line: a page's subdomain and path.
    pub fn mode_line_dim(&self) -> u32 {
        self.palette().mode_line_dim
    }

    /// The evil state's block on the mode line in insert state, as the cursor's colour is
    /// the block in normal state.
    pub fn insert_state(&self) -> u32 {
        self.palette().insert_state
    }

    /// The block in visual state.
    pub fn visual_state(&self) -> u32 {
        self.palette().visual_state
    }

    /// A modified buffer's dot and the count of warnings.
    pub fn amber(&self) -> u32 {
        self.palette().amber
    }

    /// The count of errors on the mode line.
    pub fn error(&self) -> u32 {
        self.palette().error
    }

    /// Behind the workspace's name on the mode line.
    pub fn accent_tint(&self) -> u32 {
        self.palette().accent_tint
    }

    /// The workspace's name on [`Theme::accent_tint`].
    pub fn accent_text(&self) -> u32 {
        self.palette().accent_text
    }

    /// "not secure" on a page's mode line.
    pub fn warning(&self) -> u32 {
        self.palette().warning
    }
}

pub(crate) fn color(rgb: u32) -> Color {
    Color::from_rgb8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

/// At most this many workspaces are named in the row; the current one is among them.
pub const MAX_WORKSPACE_MARKS: usize = 9;

/// Where the last frame drew a prompt's candidates.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PromptRects {
    /// One rectangle per candidate row shown, as wide as the list, top to bottom.
    pub rows: Vec<Rect>,
    /// Which match the first row shows: an index into [`Minibuffer::matches`].
    pub first: usize,
    /// The row of the selected candidate: an index into `rows`.
    pub selected: Option<usize>,
    /// The hollow cursor in the window the prompt was opened from.
    pub inactive_cursor: Option<Rect>,
}

/// Where the last frame drew the mode line of the selected window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModeLine {
    /// The whole line: as wide as its window, under the window's text.
    pub rect: Rect,
}

/// A rectangle in frame pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    /// Whether the point (`x`, `y`) is inside.
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x as f32
            && y >= self.y as f32
            && x < (self.x + self.width) as f32
            && y < (self.y + self.height) as f32
    }
}

/// What building frames cost, in units of work rather than time: the counters the
/// performance budget is stated in. They add up until taken ([`crate::Renderer::take_stats`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FrameStats {
    /// Elements whose style was computed.
    pub restyled: u64,
    /// Boxes built or rebuilt, and inline text shaped, measured and laid out, in the
    /// window's own interface.
    pub layout: LayoutStats,
    /// The same for the pages in view, if any are.
    pub page: LayoutStats,
    /// Boxes of pages that were painted: those in view and the boxes around them.
    pub page_boxes_painted: u64,
    /// Lines of buffer text shaped by text leaves; the rest came from the line cache.
    pub lines_shaped: u64,
    /// What the terminal grid pass did.
    pub terminal: crate::termgrid::TerminalStats,
    /// What the text's glyph atlas and pass did (EN-0021).
    pub glyphs: crate::glyphs::GlyphStats,
}

/// Where a point in the frame landed ([`crate::Renderer::hit`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    /// In a view of a text leaf of the editor's tree: the leaf's node id (a buffer id) and
    /// the character offset under the point.
    Text { node: NodeId, offset: usize },
    /// In a document of the editor's tree shown in a window: the innermost element under
    /// the point and, over text, the text leaf and the character offset in it.
    Content {
        element: NodeId,
        text: Option<(NodeId, usize)>,
    },
    /// On the window's own interface: an element of the tree [`crate::Renderer::chrome`]
    /// returns.
    Chrome { element: NodeId },
}

/// The built-in stylesheet for the window.
const UI_CSS: &str = include_str!("ui.css");

/// A theme as a stylesheet: the custom properties `ui.css` reads its colours from, one per
/// colour of the palette (`--mode-line-background`, `--match`...), and after them the
/// theme's own rules (decision 0033).
fn theme_css(theme: &Theme) -> String {
    use std::fmt::Write as _;
    let hex = |rgb: u32| format!("#{:06x}", rgb & 0x00FF_FFFF);
    let palette = theme.palette();
    let mut css = String::with_capacity(2048 + theme.spec.css.len());
    css.push_str(":root {");
    for name in edom_core::COLOR_NAMES {
        // The fields a renderer's theme carries itself win over its palette's.
        let rgb = match *name {
            "background" => theme.background,
            "foreground" => theme.foreground,
            "cursor" => theme.cursor,
            "cursor-text" => theme.cursor_text,
            "selection" => theme.selection,
            "echo-background" => theme.echo_background,
            "echo-foreground" => theme.echo_foreground,
            name => palette.get(name).unwrap_or(theme.foreground),
        };
        let _ = write!(css, " --{name}: {};", hex(rgb));
    }
    let _ = write!(
        css,
        " --icon-code: {}; --icon-prose: {}; --icon-proof: {}; --icon-lisp: {}; }}",
        hex(theme.face(Face::Function)),
        hex(theme.face(Face::Type)),
        hex(theme.face(Face::Constant)),
        hex(theme.face(Face::Keyword)),
    );
    if !theme.spec.css.is_empty() {
        css.push('\n');
        css.push_str(&theme.spec.css);
    }
    css
}

/// A theme's colours for documents that bring no stylesheet (the reader's article, plain
/// HTML): none on a white background, where HTML's defaults are the theme's; otherwise its
/// text on its background, with links and the quieter parts in shades that read there.
pub(crate) fn page_css(theme: &Theme) -> Option<String> {
    if theme.background == 0x00FF_FFFF {
        return None;
    }
    let hex = |rgb: u32| format!("#{:06x}", rgb & 0x00FF_FFFF);
    let dim = hex(theme.palette().dim);
    Some(format!(
        "html {{ color: {}; background-color: {}; }} marker, img {{ color: {dim}; }} \
         a:link {{ color: {}; }}",
        hex(theme.foreground),
        hex(theme.background),
        hex(theme.palette().link),
    ))
}

fn peniko(c: [u8; 4]) -> Color {
    Color::from_rgba8(c[0], c[1], c[2], c[3])
}

/// What the view keeps for one of the editor's windows between frames.
#[derive(Debug, Clone, Copy, Default)]
struct WindowLeaf {
    /// The first line as last drawn and the horizontal offset.
    scroll: LeafScroll,
    /// The size its buffer's text was drawn at, as a factor of the frame's: the buffer's
    /// text scale (decision 0032). 0 before it was drawn, which is 1.
    zoom: f32,
    /// The scroll position in pixels, for a window of lines (EN-0006).
    smooth: Option<Scroll>,
    buffer: Option<BufferId>,
    /// The box the buffer's text was last drawn in, in frame pixels: right of
    /// visual-fill-column's margin and as wide as its column (EN-0008).
    area: Option<KurboRect>,
    /// How far right of the window's box that is, in pixels: the margin.
    margin: f32,
    /// In visual-line-mode, the first line drawn and the rows before it as counted then
    /// (EN-0008): rows of the lines above it counted since, in place of their estimates,
    /// move the scroll position in rows, and the pixel position moves with them.
    wrap_anchor: Option<(usize, usize)>,
    /// Whole lines that fitted.
    rows: usize,
    /// Whether the window showed a rendered page.
    page: bool,
    /// Whether the window's box was left to the host's web view.
    web: bool,
    /// Whether the window was in the last frame.
    shown: bool,
}

impl WindowLeaf {
    /// The zoom its text was drawn at: 1 before it was drawn.
    fn zoom(&self) -> f32 {
        if self.zoom > 0.0 {
            self.zoom
        } else {
            1.0
        }
    }
}

/// One window while a frame is built.
struct PaneFrame<'a> {
    window: &'a WindowView<'a>,
    /// The window's element and its mode line.
    element: NodeId,
    modeline: NodeId,
    /// The leaf box of the window's buffer.
    view: NodeId,
    /// Its content box: where the text goes.
    area: KurboRect,
    /// visual-fill-column's margin and column, in cells, when the text is drawn in a part
    /// of the box (EN-0008).
    text_columns: Option<(usize, usize)>,
    /// The line numbers left of the text (EN-0018).
    numbers: Option<LineNumbers>,
    /// Its border box: what the text is clipped to when there is more than one window.
    clip: KurboRect,
    /// The top element of the page the window shows, if it shows one.
    document: Option<NodeId>,
    /// The window's box is the host's: its web view shows the page there.
    web: bool,
    shape: CursorShape,
    drawn: LeafDrawn,
    /// A terminal grid is shown and something of the interface is drawn over it.
    overlaid: bool,
    /// The window's text is drawn from the glyph atlas: it is a buffer of lines and
    /// nothing of the interface is drawn over it (EN-0021).
    atlas: bool,
    /// The size of the buffer's text as a factor of the frame's (its text scale).
    zoom: f32,
}

/// The window: the chrome document, its styles and boxes, and the views of text leaves in it.
pub(crate) struct View {
    text: Text,
    font_size: f32,
    scale: f32,
    theme: Theme,
    /// Comments, docstrings and keywords in italic (decision 0032).
    italic_constructs: bool,
    /// The editor's faces as the theme draws them ([`View::set_face_table`]); the core's
    /// own until it gives them.
    face_table: Option<Arc<edom_core::FaceTable>>,
    /// The font the owner chose, as a stylesheet over the window: its family list and
    /// weight. Empty for the default.
    font_css: String,
    chrome: Chrome,
    styles: StyleEngine,
    boxes: BoxTree,
    /// What is kept per editor window: scroll offsets and where it was drawn.
    leaves: HashMap<WindowId, WindowLeaf>,
    /// The windows of the last frame, in the layout's order.
    frames: Vec<WindowFrame>,
    /// Windows whose size in lines and columns the editor does not know yet.
    sizes: Vec<(WindowId, usize, usize)>,
    /// Lines to scroll the pages of windows by at the next build.
    page_scrolls: Vec<(WindowId, i64)>,
    /// What the which-key panel shows, while it is up.
    which: Option<Shown>,
    which_serial: u64,
    /// The minibuffer's input as last measured: its buffer and revision.
    input_seen: Option<(BufferId, u64)>,
    colors: LeafColors,
    /// The colour the minibuffer's input is drawn in.
    input_color: Color,
    background: Color,
    /// Size of the last frame.
    frame: (f32, f32),
    /// Text rows of the selected window in the last frame.
    rows: usize,
    cursor: Option<Rect>,
    selection: Vec<Rect>,
    /// The line numbers the selected window drew, for the tests.
    #[cfg_attr(not(test), allow(dead_code))]
    numbers: Vec<NumberDrawn>,
    echo: Option<Rect>,
    prompt_rects: Option<PromptRects>,
    mode_line: Option<ModeLine>,
    stats: FrameStats,
    /// Documents of the editor's tree shown in windows, with their own styles and boxes.
    documents: Documents,
    /// Buffers shown as terminal grids, with what laying them out needs.
    terminals: HashMap<BufferId, GridInfo>,
    /// Pixels of a terminal's first row that are above its box: a view of it scrolled by
    /// pixels (EN-0006).
    terminal_offsets: HashMap<BufferId, f32>,
    /// The windows of the last frame that showed a terminal grid.
    terminal_panes: Vec<TerminalPane>,
    terminal_draws: Vec<PaneDraw>,
    /// Treat every terminal pane as overlaid, for tests of the overlay path.
    force_terminal_overlay: bool,
    /// Draw the text of windows from the glyph atlas (EN-0021); off, vello draws it all.
    glyph_atlas: bool,
    /// The glyphs and rectangles of the last frame's text for the atlas's pass.
    glyphs: GlyphBatch,
    /// The parts of the last frame's scene each row of a window's text, and the rest of
    /// each text leaf, encoded (EN-0022); the boxes keep their own.
    leaf_regions: Vec<PaintRegion>,
    /// Where in the scene the boxes' paint ended: what comes after (the popup) is a part
    /// of its own.
    after_boxes: Mark,
    /// The popup of candidates at point: its scroll position, and where it was drawn.
    popup: PopupView,
    popup_rects: Option<PopupRects>,
    /// The engine's notion of now, which glides are sampled at; `None`: no glides.
    clock: Option<Instant>,
    /// Whether the live cursor is drawn: `false` in a dark spell of the blinking cursor.
    cursor_lit: bool,
    /// When the next frame of a glide is due, after the last frame.
    glide_due: Option<Instant>,
    /// See [`View::mode_line_due`].
    mode_line_due: Option<Instant>,
    /// Where the top-left window's text starts from the top, in physical pixels, when that
    /// is more than the margin: clear of the host's window buttons (decision 0023).
    title_bar_inset: u32,
    /// The editor's frame this view draws (WIN-0018): the workspace it shows, and whether
    /// it has the keyboard. The first frame is 1.
    frame_id: FrameId,
}

/// What a view draws of the editor: the workspace of its frame, and whether that frame is
/// the focused one, which alone has a live cursor, the prompt, the which-key panel and the
/// popup (WIN-0018).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Target {
    pub workspace: NodeId,
    pub focused: bool,
}

/// What the view of `frame` draws. A frame the editor does not have (a renderer driven
/// without frames, or one about to be closed) draws the current workspace as focused.
pub(crate) fn target_of(editor: &Editor, frame: FrameId) -> Target {
    match editor.frame_workspace(frame) {
        Some(workspace) => Target {
            workspace,
            focused: editor.focused_frame() == frame,
        },
        None => Target {
            workspace: editor.current_workspace(),
            focused: true,
        },
    }
}

/// The windows a view of `target` draws: its workspace's, with none selected in a frame
/// that does not have the keyboard.
pub(crate) fn target_layout(editor: &Editor, target: Target) -> WindowLayout<'_> {
    fn unselect(layout: &mut WindowLayout<'_>) {
        match layout {
            WindowLayout::Window(view) => view.selected = false,
            WindowLayout::Split { children, .. } => {
                children.iter_mut().for_each(|child| unselect(&mut child.1));
            }
        }
    }
    let mut layout = editor
        .workspace_window_layout(target.workspace)
        .unwrap_or_else(|| editor.window_layout());
    if !target.focused {
        unselect(&mut layout);
    }
    layout
}

pub(crate) use edom_core::is_dark;

fn to_pixels(frame: (f32, f32), r: KurboRect) -> Option<Rect> {
    pixel_rect(
        frame,
        r.x0 as f32,
        r.y0 as f32,
        r.width() as f32,
        r.height() as f32,
    )
}

impl View {
    pub fn new(scale: f32) -> View {
        let scale = sanitize(scale, 1.0, 0.25, 16.0);
        let theme = Theme::default();
        let mut styles = StyleEngine::new(1024.0, 768.0);
        styles.add_stylesheet(UI_CSS, Origin::UserAgent);
        styles.add_stylesheet(&theme_css(&theme), Origin::Author);
        let foreground = color(theme.foreground);
        View {
            text: Text::new(DEFAULT_FONT_SIZE, scale, foreground),
            font_size: DEFAULT_FONT_SIZE,
            scale,
            italic_constructs: true,
            face_table: None,
            font_css: String::new(),
            chrome: Chrome::new(),
            styles,
            boxes: {
                let mut boxes = BoxTree::new(Some("view"), true);
                boxes.record_regions();
                boxes
            },
            leaves: HashMap::new(),
            frames: Vec::new(),
            sizes: Vec::new(),
            page_scrolls: Vec::new(),
            which: None,
            which_serial: 0,
            input_seen: None,
            colors: LeafColors {
                text: foreground,
                cursor: color(theme.cursor),
                cursor_text: color(theme.cursor_text),
                selection: color(theme.selection),
                faces: FaceColors::from_theme(&theme),
            },
            input_color: color(theme.echo_foreground),
            background: color(theme.background),
            theme,
            frame: (0.0, 0.0),
            rows: 0,
            cursor: None,
            selection: Vec::new(),
            numbers: Vec::new(),
            echo: None,
            prompt_rects: None,
            mode_line: None,
            stats: FrameStats::default(),
            documents: Documents::default(),
            terminals: HashMap::new(),
            terminal_offsets: HashMap::new(),
            terminal_panes: Vec::new(),
            terminal_draws: Vec::new(),
            force_terminal_overlay: false,
            glyph_atlas: glyph_atlas_default(),
            glyphs: GlyphBatch::default(),
            leaf_regions: Vec::new(),
            after_boxes: Mark::default(),
            popup: PopupView::default(),
            popup_rects: None,
            clock: None,
            cursor_lit: true,
            glide_due: None,
            mode_line_due: None,
            title_bar_inset: 0,
            frame_id: 1,
        }
    }

    /// The frame this view draws.
    pub fn frame_id(&self) -> FrameId {
        self.frame_id
    }

    /// A view of another frame with this one's settings: scale, font, theme, terminals.
    /// What it draws, it builds itself.
    pub fn sibling(&self, frame: FrameId, font: Option<(Option<&str>, u16, u16)>) -> View {
        let mut view = View::new(self.scale);
        view.frame_id = frame;
        view.set_font_size(self.font_size);
        view.set_theme(self.theme.clone());
        view.set_italic_constructs(self.italic_constructs);
        if let Some(table) = &self.face_table {
            view.set_face_table(table.clone());
        }
        if let Some((family, weight, spacing)) = font {
            view.set_font(family, weight, spacing);
        }
        view.terminals = self.terminals.clone();
        view.terminal_offsets = self.terminal_offsets.clone();
        view.force_terminal_overlay = self.force_terminal_overlay;
        view.glyph_atlas = self.glyph_atlas;
        view.clock = self.clock;
        view.cursor_lit = self.cursor_lit;
        view
    }

    /// Draw the text of windows from the glyph atlas, or with vello (EN-0021).
    pub fn set_glyph_atlas(&mut self, on: bool) {
        self.glyph_atlas = on;
    }

    /// The glyphs of the last frame for the atlas's pass.
    pub fn glyph_batch(&self) -> &GlyphBatch {
        &self.glyphs
    }

    /// The parts of the last frame's scene, box by box and row by row (EN-0022).
    pub fn paint_regions(&self) -> impl Iterator<Item = &PaintRegion> {
        self.boxes.regions().iter().chain(&self.leaf_regions)
    }

    /// The size of the last frame built, in pixels.
    pub fn frame_size(&self) -> (u32, u32) {
        (self.frame.0 as u32, self.frame.1 as u32)
    }

    /// Where in the last frame's scene the boxes' paint ended.
    pub fn after_boxes(&self) -> Mark {
        self.after_boxes
    }

    pub fn title_bar_inset(&self) -> u32 {
        self.title_bar_inset
    }

    pub fn set_title_bar_inset(&mut self, pixels: u32) {
        self.title_bar_inset = pixels;
    }

    /// Whether the live cursor (the selected window's, or the prompt's) is drawn in the
    /// frames that follow; a hollow cursor always is (spec/engine/rendering#R90).
    pub fn set_cursor_lit(&mut self, lit: bool) {
        self.cursor_lit = lit;
    }

    /// It is `now` for the frames that follow: what glides are sampled at.
    pub fn set_clock(&mut self, now: Instant) {
        self.clock = Some(self.clock.map_or(now, |clock| clock.max(now)));
    }

    /// When the next frame of a glide is due: one frame after the last frame's sample, while
    /// a window glides.
    pub fn glide_due(&self) -> Option<Instant> {
        self.glide_due
    }

    /// When the clock next changes what a mode line shows, as of the last frame: the next
    /// second of a terminal's running command, the next step of a job's shimmer.
    pub fn mode_line_due(&self) -> Option<Instant> {
        self.mode_line_due
    }

    /// Scroll the view of `window` by `pixels` (positive: towards the end) from where it is
    /// shown, within a buffer of `lines` lines; the core's first line is `core_top`. Returns
    /// the first line the core is to have now, or `None` if the window does not show lines
    /// with a pixel position (not drawn yet, a page, a terminal).
    pub fn scroll_pixels(
        &mut self,
        window: WindowId,
        pixels: f32,
        lines: usize,
        core_top: usize,
    ) -> Option<usize> {
        let zoom = self.leaves.get(&window).map_or(1.0, WindowLeaf::zoom);
        self.text.set_zoom(zoom);
        let line_h = self.text.metrics().line_h;
        self.text.set_zoom(1.0);
        let now = self.clock;
        let leaf = self.leaves.get_mut(&window)?;
        let smooth = leaf.smooth.as_mut()?;
        if let Some(now) = now {
            smooth.follow(core_top, line_h, leaf.rows, now);
            smooth.advance(now);
        }
        let max = lines.saturating_sub(1) as f32 * line_h;
        Some(smooth.by_pixels(pixels, max))
    }

    /// The core could not put `window`'s first line where [`View::scroll_pixels`] asked:
    /// rest on `line`.
    pub fn snap_scroll(&mut self, window: WindowId, line: usize) {
        if let Some(smooth) = self.window_scroll_mut(window) {
            smooth.snap(line);
        }
    }

    pub(crate) fn window_scroll_mut(&mut self, window: WindowId) -> Option<&mut Scroll> {
        self.leaves.get_mut(&window)?.smooth.as_mut()
    }

    /// Where `window`'s view was in the last frame, in pixels from the start of its buffer.
    pub fn scroll_y(&self, window: WindowId) -> Option<f32> {
        let leaf = self.leaves.get(&window)?;
        leaf.smooth.map(|smooth| smooth.y())
    }

    /// Treat every terminal pane as if something were drawn over it (tests).
    #[cfg(test)]
    pub fn force_terminal_overlay(&mut self, on: bool) {
        self.force_terminal_overlay = on;
    }

    /// Show `buffer` as a terminal grid laid out by `info`, or with `None` as text again.
    pub fn set_terminal(&mut self, buffer: BufferId, info: Option<GridInfo>) {
        match info {
            Some(info) => self.terminals.insert(buffer, info),
            None => {
                self.terminal_offsets.remove(&buffer);
                self.terminals.remove(&buffer)
            }
        };
    }

    /// Draw terminal `buffer`'s grid `pixels` up: that many pixels of its first row are
    /// above the box, and its last row is cut at the bottom.
    pub fn set_terminal_offset(&mut self, buffer: BufferId, pixels: f32) {
        if pixels > 0.0 {
            self.terminal_offsets.insert(buffer, pixels);
        } else {
            self.terminal_offsets.remove(&buffer);
        }
    }

    /// The windows of the last frame that showed a terminal grid.
    pub fn terminal_panes(&self) -> &[TerminalPane] {
        &self.terminal_panes
    }

    /// A terminal cell in frame pixels: the advance of the buffers' font rounded to a whole
    /// pixel, and the line height.
    pub fn terminal_cell(&self) -> (u32, u32) {
        let m = self.text.metrics();
        (m.cell_w.round().max(1.0) as u32, m.line_h.max(1.0) as u32)
    }

    /// Bring the terminal grids of the last frame's panes up to date (CPU only).
    pub fn prepare_terminals(&mut self, grids: &mut Grids) {
        let cell = self.terminal_cell();
        let baseline = self.text.metrics().baseline;
        let theme = &self.theme;
        grids.prepare(&self.terminal_draws, &mut self.text, theme, cell, baseline);
    }

    fn reconfigure(&mut self) {
        let foreground = self.text.foreground();
        self.text.configure(self.font_size, self.scale, foreground);
    }

    pub fn scale_factor(&self) -> f32 {
        self.scale
    }

    pub fn set_scale_factor(&mut self, scale: f32) {
        let scale = sanitize(scale, 1.0, 0.25, 16.0);
        if scale != self.scale {
            self.scale = scale;
            self.reconfigure();
        }
    }

    pub fn font_size(&self) -> f32 {
        self.font_size
    }

    pub fn set_font_size(&mut self, points: f32) {
        let points = sanitize(points, DEFAULT_FONT_SIZE, 4.0, 200.0);
        if points != self.font_size {
            self.font_size = points;
            self.reconfigure();
        }
    }

    pub fn theme(&self) -> Theme {
        self.theme.clone()
    }

    /// The faces of `theme`: the editor's table once it gave one, else the core's.
    fn face_colors(&self, theme: &Theme, italic_constructs: bool) -> FaceColors {
        let table = self.face_table.clone().unwrap_or_else(|| {
            Arc::new(edom_core::FaceTable::core(&theme.spec, italic_constructs))
        });
        FaceColors::with(theme, italic_constructs, table)
    }

    /// Draw the `face` property's names as `table` says: the editor's faces in the theme
    /// it draws (decision 0149). The same table again changes nothing.
    pub fn set_face_table(&mut self, table: Arc<edom_core::FaceTable>) {
        if self
            .face_table
            .as_ref()
            .is_some_and(|known| Arc::ptr_eq(known, &table))
        {
            return;
        }
        self.colors.faces.named = table.clone();
        self.face_table = Some(table);
    }

    /// Draw comments, docstrings and keywords in italic or not.
    pub fn set_italic_constructs(&mut self, on: bool) {
        if on != self.italic_constructs {
            self.italic_constructs = on;
            self.colors.faces = self.face_colors(&self.theme, on);
        }
    }

    /// Draw in `family` (`None`: Menlo, else SF Mono or Monaco), at `weight`, with
    /// `spacing` pixels (at scale 1) added between lines (decision 0032).
    pub fn set_font(&mut self, family: Option<&str>, weight: u16, spacing: u16) {
        let css = match (family, weight) {
            (None, 400) => String::new(),
            _ => format!(
                "window {{ font-family: {}; font-weight: {weight}; }}",
                crate::text::family_list(family)
            ),
        };
        self.text
            .set_weight_and_spacing(f32::from(weight), f32::from(spacing));
        if css != self.font_css {
            self.font_css = css;
            if family.is_none() {
                // Nothing in the sheets names a family any more: back to the built-in one.
                self.text.set_family(crate::text::FONT_STACK);
            }
            self.author_sheets();
        }
    }

    /// The author sheets: the theme's, then the font's.
    fn author_sheets(&mut self) {
        self.styles.clear_stylesheets(Origin::Author);
        self.styles
            .add_stylesheet(&theme_css(&self.theme), Origin::Author);
        if !self.font_css.is_empty() {
            self.styles.add_stylesheet(&self.font_css, Origin::Author);
        }
    }

    /// Replace the theme: the author stylesheet that sets the colour properties.
    pub fn set_theme(&mut self, theme: Theme) {
        if theme != self.theme {
            self.colors.faces = self.face_colors(&theme, self.italic_constructs);
            self.documents.set_theme_sheet(page_css(&theme));
            self.theme = theme;
            self.author_sheets();
        }
    }

    /// The window's background colour, as last styled.
    pub fn background(&self) -> Color {
        self.background
    }

    pub fn metrics(&self) -> Metrics {
        self.text.metrics()
    }

    #[cfg(test)]
    fn pad(&self) -> f32 {
        (4.0 * self.scale).round()
    }

    pub fn cursor_rect(&self) -> Option<Rect> {
        self.cursor
    }

    pub fn echo_rect(&self) -> Option<Rect> {
        self.echo
    }

    /// The line numbers the last frame drew in the selected window.
    #[cfg(test)]
    pub(crate) fn line_numbers_drawn(&self) -> &[NumberDrawn] {
        &self.numbers
    }

    /// Where the last frame drew the selection highlight: one rectangle per visible line.
    pub fn selection_rects(&self) -> &[Rect] {
        &self.selection
    }

    /// Where the last frame drew the prompt's candidates. `None` when no prompt was active.
    pub fn prompt_rects(&self) -> Option<&PromptRects> {
        self.prompt_rects.as_ref()
    }

    /// Where the last frame drew the selected window's mode line. `None` when there was no
    /// room for mode lines.
    pub fn mode_line(&self) -> Option<&ModeLine> {
        self.mode_line.as_ref()
    }

    /// Text rows that fitted in the selected window in the last frame.
    pub fn visible_rows(&self) -> usize {
        self.rows
    }

    /// Where the buffer of the selected window was in the last frame, in frame pixels: the
    /// box its text, its page or a host's web surface is shown in.
    pub fn main_area(&self) -> Option<Rect> {
        self.frames
            .iter()
            .find(|frame| frame.selected)
            .and_then(|frame| frame.text)
    }

    /// The editor's windows as the last frame drew them, in the layout's order.
    pub fn window_frames(&self) -> &[WindowFrame] {
        &self.frames
    }

    /// The window whose area, mode line included, holds the point (`x`, `y`) of the last
    /// frame.
    pub fn window_at(&self, x: f32, y: f32) -> Option<WindowId> {
        self.frames
            .iter()
            .find(|frame| frame.rect.contains(x, y))
            .map(|frame| frame.window)
    }

    /// Every window that shows a rendered page and that a frame has drawn, with the box
    /// the page was drawn in, ordered by window id.
    pub fn page_surfaces(&self) -> Vec<PageSurface> {
        let mut surfaces: Vec<PageSurface> = self
            .leaves
            .iter()
            .filter(|(_, leaf)| leaf.page)
            .filter_map(|(window, leaf)| {
                let rect = to_pixels(self.frame, leaf.area?);
                Some(PageSurface {
                    window: *window,
                    buffer: leaf.buffer?,
                    rect: rect.unwrap_or(Rect {
                        x: 0,
                        y: 0,
                        width: 0,
                        height: 0,
                    }),
                    visible: leaf.shown && rect.is_some(),
                })
            })
            .collect();
        surfaces.sort_by_key(|surface| surface.window);
        surfaces
    }

    /// The sizes in lines and columns that the last frame found for windows and the editor
    /// does not have: what to tell it with `Editor::set_window_size`.
    pub fn take_window_sizes(&mut self) -> Vec<(WindowId, usize, usize)> {
        std::mem::take(&mut self.sizes)
    }

    /// For each window whose page was scrolled since the last call, the first text in
    /// view: a text leaf and an offset in it.
    pub fn take_page_starts(&mut self) -> Vec<(WindowId, NodeId, usize)> {
        self.documents.take_starts()
    }

    /// Scroll the page that `window` shows by `lines` at the next build (positive: towards
    /// the end). A window on a buffer of lines is scrolled by the editor; this does nothing
    /// for it.
    pub fn scroll_window(&mut self, window: WindowId, lines: i64) {
        match self.page_scrolls.iter_mut().find(|entry| entry.0 == window) {
            Some(entry) => entry.1 = entry.1.saturating_add(lines),
            None => self.page_scrolls.push((window, lines)),
        }
    }

    /// Show the keys that can come next in the which-key panel, or with `None` take the
    /// panel away.
    pub fn set_which_key(&mut self, which: Option<WhichKey>) {
        if which.is_none() && self.which.is_none() {
            return;
        }
        self.which_serial += 1;
        self.which = which.map(|which| Shown::new(which, self.which_serial));
    }

    /// What the which-key panel shows, if it is up.
    pub fn which_key(&self) -> Option<&WhichKey> {
        self.which.as_ref().map(|shown| &shown.which)
    }

    /// The page of the which-key panel in the last frame and the number of pages.
    pub fn which_key_pages(&self) -> (usize, usize) {
        match &self.which {
            Some(_) => self.chrome.which.at,
            None => (0, 1),
        }
    }

    /// Turn the which-key panel `by` pages on, going round at the ends. Returns whether
    /// there was a page to turn to.
    pub fn turn_which_key_page(&mut self, by: i64) -> bool {
        let (_, pages) = self.which_key_pages();
        let Some(shown) = self.which.as_mut().filter(|_| pages > 1) else {
            return false;
        };
        // From the page asked for, which a frame may not have shown yet.
        let page = shown.page.min(pages - 1);
        shown.page = (page as i64 + by).rem_euclid(pages as i64) as usize;
        true
    }

    /// Where the last frame drew the which-key panel.
    pub fn which_key_rect(&self) -> Option<Rect> {
        self.which.as_ref()?;
        self.chrome_rect(self.chrome.which.element)
    }

    /// The marks of the row of workspaces and which is the current one, for tests.
    #[cfg(test)]
    pub fn strip_texts(&self) -> Vec<(String, bool)> {
        self.chrome.strip_texts()
    }

    /// The candidate rows' texts and which is drawn selected, for tests.
    #[cfg(test)]
    pub fn row_texts(&self) -> Vec<(String, bool)> {
        self.chrome.row_texts()
    }

    /// Lines of buffer text shaped since the last call.
    pub fn take_shaped(&mut self) -> u64 {
        let shaped = self.text.take_shaped();
        self.stats.lines_shaped += shaped;
        shaped
    }

    /// The work counters since the last call.
    pub fn take_stats(&mut self) -> FrameStats {
        self.take_shaped();
        std::mem::take(&mut self.stats)
    }

    /// Where the point of a window's page should move to because the view was scrolled
    /// away from it: the window, a text leaf and an offset. The engine applies it after
    /// the frame.
    pub fn take_page_drag(&mut self) -> Option<(WindowId, NodeId, usize)> {
        self.documents.take_drag()
    }

    /// Whether a page in view is still being laid out: the frame just built shows what
    /// there is of it so far, and another frame is due.
    pub fn page_incomplete(&self) -> bool {
        self.documents.incomplete()
    }

    /// Forget everything kept per window (scroll offsets, the layouts of pages) and take
    /// the which-key panel away.
    pub fn reset_scroll(&mut self) {
        self.leaves.clear();
        self.page_scrolls.clear();
        self.documents.reset();
        self.chrome.windows.invalidate();
        self.chrome.forget_row();
        self.set_which_key(None);
    }

    /// The part of a mode line under (`x`, `y`) of the last frame: the window, the part,
    /// and the part's element (for [`View::set_hover`]).
    pub fn mode_line_part_at(&self, x: f32, y: f32) -> Option<(WindowId, ModeLinePart, NodeId)> {
        let hit = self.boxes.hit(x, y)?;
        self.chrome
            .windows
            .mode_line_part(&self.chrome.tree, hit.element)
    }

    /// Where the last frame drew the parts of `window`'s mode line: one rectangle per
    /// element of a part shown.
    pub fn mode_line_parts(&self, window: WindowId) -> Vec<(ModeLinePart, Rect)> {
        self.chrome
            .windows
            .mode_line_parts(window)
            .into_iter()
            .filter_map(|(part, element)| Some((part, self.chrome_rect(element)?)))
            .filter(|(_, rect)| rect.width > 0)
            .collect()
    }

    /// Give `element` of the chrome (a part of a mode line or a mark of the row) the
    /// attribute `hover`, and take it from the one that had it. Returns whether that
    /// changed anything, for a frame to be drawn.
    pub fn set_hover(&mut self, element: Option<NodeId>) -> bool {
        self.chrome.set_hover(element)
    }

    /// The window's own interface as a tree of elements.
    pub fn chrome(&self) -> &Tree {
        &self.chrome.tree
    }

    /// The border box of an element of the chrome tree in the last frame.
    pub fn chrome_rect(&self, element: NodeId) -> Option<Rect> {
        to_pixels(self.frame, self.boxes.rect_of(element)?)
    }

    /// Where the last frame drew over the windows: the box of a prompt or a list, and the
    /// which-key panel.
    pub fn over_windows(&self) -> [Option<Rect>; 2] {
        let panel = self.chrome.which.over_windows();
        [self.chrome.float(), panel].map(|element| {
            self.chrome_rect(element?)
                .filter(|rect| rect.width > 0 && rect.height > 0)
        })
    }

    /// Read what the leaf painter needs out of the chrome's computed styles.
    fn read_styles(&mut self) {
        let view = self.chrome.windows.panes().first().map(|pane| pane.view);
        if let Some(view) = view.and_then(|view| self.styles.style(view)) {
            self.colors.text = peniko(view.color);
            self.colors.cursor = peniko(view.caret_color);
            let family = view.font_family.clone();
            self.text.set_family(&family);
            self.text.set_foreground(self.colors.text);
        }
        if let Some(theme) = self.styles.style(self.chrome.theme) {
            self.colors.selection = peniko(theme.background);
            self.colors.cursor_text = peniko(theme.color);
        }
        if let Some(input) = self.styles.style(self.chrome.line) {
            self.input_color = peniko(input.color);
        }
        if let Some(window) = self.styles.style(self.chrome.window) {
            self.background = peniko(window.background);
        }
    }

    /// Replace the contents of `scene` with a drawing of `editor` for a `width` x `height`
    /// frame. The background is not drawn; the caller clears to [`View::background`].
    pub fn build(&mut self, editor: &Editor, width: u32, height: u32, scene: &mut Scene) {
        scene.reset();
        self.after_boxes = Mark::of(scene);
        self.text.begin_frame();
        self.documents.begin_frame();
        self.cursor = None;
        self.selection.clear();
        self.echo = None;
        self.prompt_rects = None;
        self.mode_line = None;
        self.popup_rects = None;
        self.rows = 0;
        self.glide_due = None;
        self.mode_line_due = None;
        self.frames.clear();
        self.sizes.clear();
        self.terminal_panes.clear();
        self.terminal_draws.clear();
        for leaf in self.leaves.values_mut() {
            leaf.shown = false;
        }
        let (w, h) = (width as f32, height as f32);
        self.glyphs.begin(w, h);
        self.leaf_regions.clear();
        if width == 0 || height == 0 {
            return;
        }
        self.frame = (w, h);
        let target = target_of(editor, self.frame_id);
        let layout = target_layout(editor, target);
        let windows = layout.windows();

        // 1. The chrome document follows the editor; styles follow the chrome document.
        // Twice at most: the first styles may name another font, which changes the metrics
        // the document is sized by.
        let mut chrome_frame = ChromeFrame::default();
        let mut full = false;
        for _ in 0..2 {
            let m = self.text.metrics();
            let font_px = self.font_size * self.scale;
            self.chrome.clock = self.clock;
            self.chrome.corner = self.title_bar_inset as f32;
            chrome_frame = self.chrome.sync(
                editor,
                target,
                &layout,
                &windows,
                // The which-key panel is the focused frame's.
                self.which.as_ref().filter(|_| target.focused),
                w,
                h,
                m,
                font_px,
                self.scale,
            );
            self.mode_line_due = chrome_frame.mode_line_due;
            let restyle = self.styles.update(&self.chrome.tree, self.chrome.window);
            self.stats.restyled += restyle.restyled as u64;
            full |= restyle.full;
            if restyle.restyled > 0 {
                self.read_styles();
            }
            if self.text.metrics() == m {
                break;
            }
        }

        // 2. Boxes follow the styles and the document; layout runs if anything changed.
        self.boxes.update(
            &self.chrome.tree,
            &self.styles,
            self.chrome.window,
            full,
            &mut self.text,
        );
        // The prompt is in the focused frame.
        let prompt = editor.minibuffer().filter(|_| target.focused);
        let input = prompt.and_then(|p| editor.buffer(p.buffer()));
        // The input's box is as wide as its text: measure it again when the text changed.
        let input_now = input.map(|b| (b.id(), b.rev()));
        if input_now != self.input_seen {
            self.input_seen = input_now;
            self.boxes.leaf_changed(self.chrome.input);
        }
        let metrics = self.text.metrics();
        let line_h = metrics.line_h;
        let input_node = self.chrome.input;
        {
            let text = &mut self.text;
            self.boxes
                .layout(w, Some(h), &mut |node, known, _available| {
                    if node != input_node {
                        return taffy::Size::ZERO;
                    }
                    let wanted = input.map_or(0.0, |buffer| one_line_width(text, buffer));
                    taffy::Size {
                        width: known.width.unwrap_or(wanted),
                        height: known.height.unwrap_or(line_h),
                    }
                });
        }

        // 3. The windows: where each one's buffer goes, how many lines and columns that
        // is, and for a window that shows a page, the page styled and laid out for it.
        let input_shape = match editor.evil_state() {
            Some(EvilState::Insert) => CursorShape::Bar,
            _ => CursorShape::Block,
        };
        if self.leaves.len() > windows.len() {
            // Windows of other workspaces keep what they had; deleted ones do not.
            self.leaves
                .retain(|window, _| editor.window_buffer(*window).is_some());
            self.documents
                .retain(|window| editor.window_buffer(window).is_some());
        }
        let scrolls = std::mem::take(&mut self.page_scrolls);
        // A page that the host's web view shows is not drawn here: the box of one window
        // is left empty and the host puts the web view there (`Engine::web_surfaces`). A
        // web view is in one place, so when several windows show the page it is the
        // selected one, or else the first; the others draw the page's mirror themselves.
        let web_host = editor.web_host();
        let web_window = |buffer: BufferId| -> Option<WindowId> {
            if !web_host || !(editor.is_web_page(buffer) || editor.is_pdf(buffer)) {
                return None;
            }
            let mut showing = windows.iter().filter(|window| window.buffer == buffer);
            let first = showing.next()?;
            Some(showing.find(|window| window.selected).unwrap_or(first).id)
        };
        let mut panes: Vec<PaneFrame<'_>> = Vec::with_capacity(windows.len());
        for (pane, window) in self
            .chrome
            .windows
            .panes()
            .iter()
            .zip(windows.iter().copied())
        {
            let (Some(area), Some(clip)) = (
                self.boxes.content_rect_of(pane.view),
                self.boxes.rect_of(pane.view),
            ) else {
                continue;
            };
            let web = web_window(window.buffer) == Some(window.id);
            let document = match web {
                true => None,
                false => document_of(editor, window.buffer),
            };
            // A buffer of lines is drawn at its own text scale; pages and terminals at the
            // frame's.
            let zoom =
                match document.is_none() && !web && !self.terminals.contains_key(&window.buffer) {
                    true => edom_core::text_scale_factor(window.text_scale),
                    false => 1.0,
                };
            self.text.set_zoom(zoom);
            let metrics = self.text.metrics();
            let line_h = metrics.line_h;
            let rows = rows_in(&self.text, area.height() as f32);
            let columns = (area.width().max(0.0) as f32 / metrics.cell_w).floor() as usize;
            self.text.set_zoom(1.0);
            // An estimate that happens to be right is told too: until the editor has a
            // size it estimates from the last size told, which may be another window's.
            if !window.sized || (rows.max(1), columns.max(1)) != (window.lines, window.columns) {
                self.sizes.push((window.id, rows, columns));
            }
            let leaf = self.leaves.entry(window.id).or_default();
            leaf.zoom = zoom;
            if leaf.buffer != Some(window.buffer) {
                leaf.scroll = LeafScroll::default();
                leaf.smooth = None;
                leaf.buffer = Some(window.buffer);
            }
            leaf.scroll.top_line = window.top_line;
            // A window of lines is drawn from its pixel position, which follows the core's
            // first line (gliding there when a command moved it) or the trackpad. In
            // visual-line-mode the position counts screen rows (EN-0007).
            let lines_view =
                document.is_none() && !web && !self.terminals.contains_key(&window.buffer);
            let wrap = window.wrap.filter(|_| lines_view);
            if leaf.scroll.wrap != wrap {
                // Rows and lines, or rows at another width: not the same position.
                leaf.smooth = None;
                leaf.scroll.wrap = wrap;
                leaf.wrap_anchor = None;
            }
            if let (Some(width), Some(buffer), Some((line, before)), Some(smooth)) = (
                wrap,
                editor.buffer(window.buffer),
                leaf.wrap_anchor,
                leaf.smooth.as_mut(),
            ) {
                let now = buffer.wrap_rows_before(line, width);
                if now != before {
                    smooth.shift(now as i64 - before as i64);
                }
            }
            let (first, offset) = match lines_view {
                true => {
                    let smooth = leaf
                        .smooth
                        .get_or_insert_with(|| Scroll::at_line(window.scroll_row, line_h));
                    match self.clock {
                        Some(now) => {
                            smooth.follow(window.scroll_row, line_h, rows, now);
                            if let Some(due) = smooth.advance(now) {
                                self.glide_due = Some(self.glide_due.map_or(due, |at| at.min(due)));
                            }
                        }
                        None => smooth.snap(window.scroll_row),
                    }
                    smooth.shown()
                }
                false => {
                    leaf.smooth = None;
                    (window.top_line, 0.0)
                }
            };
            let (first, first_row) = match (wrap, editor.buffer(window.buffer)) {
                (Some(width), Some(buffer)) => {
                    let at = buffer.wrap_line_at_row(first, width);
                    leaf.wrap_anchor = Some((at.0, buffer.wrap_rows_before(at.0, width)));
                    at
                }
                _ => (first, 0),
            };
            (leaf.scroll.first, leaf.scroll.offset) = (first, offset);
            leaf.scroll.first_row = first_row;
            let numbers = window.line_numbers.filter(|_| lines_view);
            let gutter = numbers.map_or(0, |n| n.gutter());
            let text_columns = wrap
                .filter(|wrap| window.margin > 0 || *wrap + gutter < window.columns)
                .map(|wrap| (window.margin, wrap));
            let text = text_area(area, gutter, text_columns, metrics.cell_w);
            leaf.area = Some(text);
            leaf.margin = (text.x0 - area.x0) as f32;
            leaf.rows = rows;
            leaf.page = document.is_some();
            leaf.web = web;
            leaf.shown = true;
            if let Some(root) = document {
                let lines = scrolls
                    .iter()
                    .find(|entry| entry.0 == window.id)
                    .map_or(0, |entry| entry.1);
                let request = PageRequest {
                    window: window.id,
                    buffer: window.buffer,
                    root,
                    area,
                    scale: self.scale,
                    lines,
                    line_h,
                    point: window.point,
                    selected: window.selected,
                };
                self.stats.restyled += self.documents.prepare(editor, &request, &mut self.text);
            }
            // The cursor keys go to is in the selected window, unless a prompt is open,
            // when it is in the minibuffer. Every other window shows where its point is.
            let state = editor.evil_state_of(window.buffer);
            let shape = match (window.selected && prompt.is_none(), state) {
                (false, _) => CursorShape::Hollow,
                (true, Some(EvilState::Insert)) => CursorShape::Bar,
                (true, _) => CursorShape::Block,
            };
            let overlaid = self.terminals.contains_key(&window.buffer)
                && (self.force_terminal_overlay
                    || (window.selected
                        && target.focused
                        && editor.popup().is_some_and(|p| p.buffer == window.buffer))
                    || drawn_over(
                        &self.chrome.tree,
                        &self.boxes,
                        pane.view,
                        area.intersect(clip),
                    ));
            // Text drawn after vello's scene must have nothing of the scene over it: a
            // popup in the focused frame may be over any window.
            let atlas = self.glyph_atlas
                && lines_view
                && !(target.focused && editor.popup().is_some())
                && !drawn_over(
                    &self.chrome.tree,
                    &self.boxes,
                    pane.view,
                    area.intersect(clip),
                );
            panes.push(PaneFrame {
                window,
                element: pane.element,
                modeline: pane.modeline,
                view: pane.view,
                area,
                text_columns,
                numbers,
                clip,
                document,
                web,
                shape,
                drawn: LeafDrawn::default(),
                overlaid,
                atlas,
                zoom,
            });
        }

        // 4. Paint. Leaves are painted by the callback: the view of each window's buffer
        // (or page) and the minibuffer's input.
        let mut input_cursor = None;
        let terminal_cell = self.terminal_cell();
        {
            let View {
                cursor_lit,
                boxes,
                styles,
                text,
                leaves,
                colors,
                input_color,
                scale,
                documents,
                terminals,
                terminal_offsets,
                terminal_panes,
                terminal_draws,
                glyphs,
                leaf_regions,
                ..
            } = self;
            // One window has the frame to itself. Several are cut off at their edges.
            let clipped = panes.len() > 1;
            boxes.paint(styles, scene, (0.0, 0.0), None, &mut |node, area, scene| {
                let mut cx = LeafContext {
                    text,
                    colors: colors.clone(),
                    scale: *scale,
                    frame: (w, h),
                    glyphs: None,
                    regions: None,
                    vello_clips: Vec::new(),
                    cursor_lit: *cursor_lit,
                };
                if node == input_node {
                    if let Some(buffer) = input {
                        cx.colors.text = *input_color;
                        input_cursor = paint_one_line(&mut cx, buffer, input_shape, area, scene);
                    }
                    return false;
                }
                let Some(pane) = panes.iter_mut().find(|pane| pane.view == node) else {
                    return false;
                };
                let window = pane.window;
                if let Some(info) = terminals.get(&window.buffer) {
                    // A terminal: the grid pass draws it into the hole this leaves.
                    let focused = window.selected && prompt.is_none();
                    let (shown, draw) = crate::termgrid::lay_out_pane(
                        scene,
                        window.id,
                        window.buffer,
                        area,
                        pane.clip,
                        cx.frame,
                        terminal_cell,
                        info,
                        terminal_offsets.get(&window.buffer).copied().unwrap_or(0.0),
                        focused,
                        cx.cursor_lit,
                        pane.overlaid,
                    );
                    pane.drawn.rows = usize::from(shown.rows);
                    pane.drawn.cursor = shown.cursor;
                    terminal_panes.push(shown);
                    terminal_draws.push(draw);
                    return false;
                }
                if pane.web {
                    pane.drawn.rows = rows_in(cx.text, area.height() as f32);
                    return false;
                }
                if pane.document.is_some() {
                    pane.drawn.rows = rows_in(cx.text, area.height() as f32);
                    let drawn = documents.paint(window.id, area, scene, cx.colors, pane.shape);
                    pane.drawn.cursor = drawn.cursor.and_then(|r| to_pixels(cx.frame, r));
                    pane.drawn.selection = drawn
                        .selection
                        .into_iter()
                        .filter_map(|r| to_pixels(cx.frame, r))
                        .collect();
                    return false;
                }
                let (Some(buffer), Some(leaf)) =
                    (editor.buffer(window.buffer), leaves.get_mut(&window.id))
                else {
                    return false;
                };
                // The buffer's selection, in every window that shows the buffer: from the
                // buffer's anchor to this window's point.
                let selection = editor.selection_in(window.buffer, window.point);
                if pane.atlas {
                    cx.glyphs = Some(&mut *glyphs);
                }
                // Each row a part of its own, so that what changes in one row is all that
                // is drawn again (EN-0022).
                let start = Mark::of(scene);
                cx.regions = Some((&mut *leaf_regions, window.id));
                if clipped {
                    push_clip(&mut cx, scene, &pane.clip);
                }
                cx.text.set_zoom(pane.zoom);
                let cell_w = cx.text.metrics().cell_w;
                let gutter_cells = pane.numbers.map_or(0, |n| n.gutter());
                let text = text_area(area, gutter_cells, pane.text_columns, cell_w);
                let gutter_x = text.x0 - f64::from(gutter_cells as f32 * cell_w);
                let gutter = pane.numbers.map(|numbers| Gutter {
                    numbers,
                    x: gutter_x as f32,
                });
                if let (Some(margin), Some(_)) = (cx.colors.faces.margin, pane.text_columns) {
                    // visual-fill-column's margins in the theme's colour, as the edges of a
                    // page; the line numbers are on the page, left of the text.
                    for side in [
                        KurboRect::new(area.x0, area.y0, gutter_x.max(area.x0), area.y1),
                        KurboRect::new(text.x1, area.y0, area.x1, area.y1),
                    ] {
                        if side.width() > 0.5 {
                            scene.fill(Fill::NonZero, Affine::IDENTITY, margin, None, &side);
                        }
                    }
                }
                pane.drawn = paint_lines(
                    &mut cx,
                    &mut leaf.scroll,
                    buffer,
                    window.point,
                    selection,
                    Some(pane.shape),
                    text,
                    gutter,
                    scene,
                );
                cx.text.set_zoom(1.0);
                if clipped {
                    pop_clip(&mut cx, scene);
                }
                let end = Mark::of(scene);
                let hash = match pane.drawn.rows_span {
                    Some((first, last)) => {
                        hash_between(scene, start, first)
                            ^ hash_between(scene, last, end).rotate_left(1)
                    }
                    None => hash_between(scene, start, end),
                };
                leaf_regions.push(PaintRegion {
                    key: RegionKey::Leaf(window.id),
                    rect: KurboRect::new(0.0, pane.clip.y0 - 8.0, f64::from(w), pane.clip.y1 + 8.0),
                    hash,
                });
                true
            });
        }
        self.after_boxes = Mark::of(scene);
        self.stats.layout += self.boxes.take_stats();
        self.stats.page += self.documents.take_stats();
        self.stats.page_boxes_painted += self.documents.take_painted();

        // 5. Where things went, for the front end and the tests.
        let mut selected_cursor = None;
        for pane in &mut panes {
            let window = pane.window;
            let rect = self.chrome_rect(pane.element);
            if window.selected {
                self.rows = pane.drawn.rows;
                self.selection = std::mem::take(&mut pane.drawn.selection);
                self.numbers = std::mem::take(&mut pane.drawn.numbers);
                selected_cursor = pane.drawn.cursor;
                if chrome_frame.mode_line {
                    self.mode_line = self
                        .chrome_rect(pane.modeline)
                        .map(|rect| ModeLine { rect });
                }
            }
            let Some(rect) = rect else {
                continue;
            };
            self.frames.push(WindowFrame {
                window: window.id,
                buffer: window.buffer,
                selected: window.selected,
                rect,
                text: to_pixels(self.frame, pane.area),
                mode_line: chrome_frame
                    .mode_line
                    .then(|| self.chrome_rect(pane.modeline))
                    .flatten(),
                lines: pane.drawn.rows,
                columns: (pane.area.width().max(0.0) as f32 / (metrics.cell_w * pane.zoom)).floor()
                    as usize,
                top_line: self
                    .leaves
                    .get(&window.id)
                    .map_or(window.top_line, |leaf| leaf.scroll.top_line),
                cursor: pane.drawn.cursor,
                page: pane.document.is_some(),
                web: pane.web,
            });
        }
        self.cursor = match prompt {
            // The active cursor is the one in the prompt line.
            Some(_) => input_cursor,
            None => selected_cursor,
        };
        self.echo = self.chrome_rect(self.chrome.line);

        // 6. The popup of candidates at point, over everything else in its window: in the
        // focused frame.
        if target.focused {
            self.paint_popup(editor, &panes, input_cursor, scene);
        }
        if prompt.is_some() {
            let list = self.chrome_rect(self.chrome.candidates());
            let rows = (0..chrome_frame.shown)
                .filter_map(|row| self.chrome_rect(self.chrome.row_cell(row)?))
                .map(|cell| Rect {
                    x: list.map_or(0, |list| list.x),
                    width: list.map_or(width, |list| list.width),
                    ..cell
                })
                .collect();
            self.prompt_rects = Some(PromptRects {
                rows,
                first: chrome_frame.first,
                selected: chrome_frame.selected,
                inactive_cursor: selected_cursor,
            });
        }
    }

    /// Paint the editor's popup ([`Editor::popup`]) in the selected window if that shows
    /// the popup's buffer as text and its anchor is in view; at the cursor of a terminal
    /// it is for (an input method's keys typed into the program); or at its anchor in the
    /// prompt's input, over the windows. Never over a web page: the host's view covers it.
    fn paint_popup(
        &mut self,
        editor: &Editor,
        panes: &[PaneFrame<'_>],
        input_cursor: Option<Rect>,
        scene: &mut Scene,
    ) {
        let frame_box = KurboRect::new(0.0, 0.0, f64::from(self.frame.0), f64::from(self.frame.1));
        let shown = editor.popup().and_then(|popup| {
            let anchor = if editor.minibuffer().map(|m| m.buffer()) == Some(popup.buffer) {
                // The prompt's line is at the bottom: the popup goes above it.
                let cursor = input_cursor?;
                let buffer = editor.buffer(popup.buffer)?;
                let at = one_line_x(&mut self.text, buffer, popup.anchor);
                let point = one_line_x(&mut self.text, buffer, buffer.point());
                Anchor {
                    x: cursor.x as f32 - (point - at),
                    y: cursor.y as f32,
                    bounds: frame_box,
                }
            } else {
                let pane = panes
                    .iter()
                    .find(|pane| pane.window.selected && pane.window.buffer == popup.buffer)?;
                if pane.document.is_some() || pane.web {
                    return None;
                }
                if self.terminals.contains_key(&popup.buffer) {
                    let cursor = pane.drawn.cursor?;
                    Anchor {
                        x: cursor.x as f32,
                        y: cursor.y as f32,
                        bounds: pane.clip,
                    }
                } else {
                    let leaf = self.leaves.get(&pane.window.id)?;
                    let buffer = editor.buffer(popup.buffer)?;
                    let (x, y, _, _) = rect_at(
                        &mut self.text,
                        &leaf.scroll,
                        buffer,
                        leaf.rows,
                        popup.anchor,
                    )?;
                    let area = leaf.area.unwrap_or(pane.area);
                    Anchor {
                        x: area.x0 as f32 + x,
                        y: area.y0 as f32 + y,
                        bounds: pane.clip,
                    }
                }
            };
            self.popup.paint(
                &mut self.text,
                &self.theme,
                self.scale,
                self.frame,
                popup,
                &anchor,
                editor.popup_rows(),
                scene,
            )
        });
        if shown.is_none() {
            self.popup.hidden();
        }
        self.popup_rects = shown;
    }

    /// Where the last frame drew the popup of candidates at point, if it drew one.
    pub fn popup_rects(&self) -> Option<&PopupRects> {
        self.popup_rects.as_ref()
    }

    /// The selected window as the last frame drew it: its id, its buffer and what is kept
    /// for it.
    fn selected(&self) -> Option<(WindowId, BufferId, &WindowLeaf)> {
        let pane = self.chrome.windows.selected()?;
        let leaf = self.leaves.get(&pane.window)?;
        Some((pane.window, pane.buffer, leaf))
    }

    /// Point to node and text offset: what is under the point (`x`, `y`) of the last frame.
    pub fn hit(&mut self, editor: &Editor, x: f32, y: f32) -> Option<Hit> {
        let hit = self.boxes.hit(x, y)?;
        if !hit.leaf {
            return Some(Hit::Chrome {
                element: hit.element,
            });
        }
        if let Some(pane) = self.chrome.windows.pane_of_view(hit.element) {
            let leaf = self.leaves.get(&pane.window)?;
            if leaf.web {
                // The host's web view is there, and it gets its own clicks.
                return None;
            }
            if leaf.page {
                return self
                    .documents
                    .hit(pane.window, hit.local.0, hit.local.1)
                    .map(|hit| Hit::Content {
                        element: hit.element,
                        text: hit.text,
                    });
            }
            let buffer = editor.buffer(pane.buffer)?;
            // Left of the text, on its line number or in visual-fill-column's margin: the
            // first character shown on the row.
            self.text.set_zoom(leaf.zoom());
            let offset = offset_at(
                &mut self.text,
                &leaf.scroll,
                buffer,
                (hit.local.0 - leaf.margin).max(0.0),
                hit.local.1,
            );
            self.text.set_zoom(1.0);
            return Some(Hit::Text {
                node: pane.buffer,
                offset,
            });
        }
        if hit.element == self.chrome.input {
            let prompt = editor.minibuffer()?;
            let leaf = editor.buffer(prompt.buffer())?;
            // One line, not scrolled unless it overflows.
            let scroll = LeafScroll::default();
            let offset = offset_at(&mut self.text, &scroll, leaf, hit.local.0, 0.0);
            return Some(Hit::Text {
                node: prompt.buffer(),
                offset,
            });
        }
        Some(Hit::Chrome {
            element: hit.element,
        })
    }

    /// Node to rectangles: where element `node` of the document shown in the selected
    /// window was in the last frame, in frame pixels and not clipped: the border box of a
    /// block, or one rectangle per line of an inline element. Empty if it is not shown.
    pub fn element_rects(&self, node: NodeId) -> Vec<(f32, f32, f32, f32)> {
        let Some((window, _, leaf)) = self.selected() else {
            return Vec::new();
        };
        let Some(area) = leaf.area else {
            return Vec::new();
        };
        self.documents
            .rects_of(window, node)
            .into_iter()
            .map(|r| {
                (
                    (area.x0 + r.x0) as f32,
                    (area.y0 + r.y0) as f32,
                    r.width() as f32,
                    r.height() as f32,
                )
            })
            .collect()
    }

    /// Node and offset to rectangle: where character `offset` of text leaf `node` was in
    /// the selected window in the last frame, clipped to the frame. `None` if it is not on
    /// screen. For a buffer of lines the rectangle is the character's cell; for text of a
    /// document it is the caret.
    pub fn text_rect(&mut self, editor: &Editor, node: NodeId, offset: usize) -> Option<Rect> {
        let (window, buffer, leaf) = self.selected()?;
        let (area, scroll, rows) = (leaf.area?, leaf.scroll, leaf.rows);
        if leaf.page {
            let r = self.documents.caret_rect(window, node, offset)?;
            return pixel_rect(
                self.frame,
                (area.x0 + r.x0) as f32,
                (area.y0 + r.y0) as f32,
                r.width() as f32,
                r.height() as f32,
            );
        }
        if node != buffer {
            return None;
        }
        let zoom = self.leaves.get(&window).map_or(1.0, WindowLeaf::zoom);
        let leaf = editor.buffer(buffer)?;
        self.text.set_zoom(zoom);
        let rect = rect_at(&mut self.text, &scroll, leaf, rows, offset);
        self.text.set_zoom(1.0);
        let (x, y, width, height) = rect?;
        // Snapped as the cursor is drawn: its left edge, and its width, to whole pixels.
        pixel_rect(
            self.frame,
            (area.x0 as f32 + x).round(),
            area.y0 as f32 + y,
            width.round().max(1.0),
            height,
        )
    }

    #[cfg(test)]
    fn top_line(&self) -> usize {
        self.selected()
            .map_or(0, |(_, _, leaf)| leaf.scroll.top_line)
    }

    #[cfg(test)]
    fn scroll_x(&self) -> f32 {
        self.selected()
            .map_or(0.0, |(_, _, leaf)| leaf.scroll.scroll_x)
    }
}

/// The document shown in place of buffer `buffer`'s text, if it has one: a buffer whose
/// document element holds more than its text leaf is the source of a rendered document.
/// Whether an element of the interface other than `view` and its ancestors has a box that
/// overlaps `rect`: something that may be drawn over a terminal grid there. With elements
/// laid out in flow, as they all are today, nothing is.
fn drawn_over(tree: &Tree, boxes: &BoxTree, view: NodeId, rect: KurboRect) -> bool {
    let ancestors: Vec<NodeId> = tree.ancestors(view).map(|node| node.id()).collect();
    tree.iter().any(|node| {
        let id = node.id();
        !ancestors.contains(&id)
            && boxes.rect_of(id).is_some_and(|other| {
                let overlap = other.intersect(rect);
                overlap.width() > 0.5 && overlap.height() > 0.5
            })
    })
}

fn document_of(editor: &Editor, buffer: BufferId) -> Option<NodeId> {
    let document = editor.buffer_document(buffer)?;
    let node = editor.tree().node(document)?;
    node.children()
        .iter()
        .copied()
        .find(|child| editor.tree().element(*child).is_some())
}

/// Whether windows' text is drawn from the glyph atlas when nothing says otherwise: yes,
/// unless `EDOM_GLYPH_ATLAS=0` (to compare with vello's drawing of it, EN-0021).
/// The view's own unit tests look at what vello's scene holds, so they draw with vello;
/// the atlas is tested through the renderer (`tests/glyph_atlas.rs`).
fn glyph_atlas_default() -> bool {
    !cfg!(test) && std::env::var_os("EDOM_GLYPH_ATLAS").is_none_or(|v| v != "0")
}

fn sanitize(value: f32, default: f32, min: f32, max: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        default
    }
}

/// The echo area's text: the keys of an unfinished command if there are any (a key prefix, a
/// count, a pending operator), otherwise the first line of the editor's message. The evil
/// state is in the mode line.
#[cfg(test)]
pub(crate) fn echo_text(editor: &Editor) -> String {
    echo_note(editor)
}

/// The evil state as the block at the left edge of a mode line shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum StateBlock {
    Normal,
    Insert,
    Visual,
    VisualLine,
    VisualBlock,
}

impl StateBlock {
    fn of(state: EvilState) -> StateBlock {
        match state {
            EvilState::Normal => StateBlock::Normal,
            EvilState::Insert => StateBlock::Insert,
            EvilState::Visual { linewise: false } => StateBlock::Visual,
            EvilState::Visual { linewise: true } => StateBlock::VisualLine,
            EvilState::VisualBlock => StateBlock::VisualBlock,
        }
    }

    /// The state in a letter or two, for tests: the mode line draws an edge of colour.
    #[cfg(test)]
    pub fn label(self) -> &'static str {
        match self {
            StateBlock::Normal => "N",
            StateBlock::Insert => "I",
            StateBlock::Visual => "V",
            StateBlock::VisualLine => "VL",
            StateBlock::VisualBlock => "VB",
        }
    }

    /// Its class in `ui.css`, which picks its colour.
    pub fn class(self) -> &'static str {
        match self {
            StateBlock::Normal => "normal",
            StateBlock::Insert => "insert",
            StateBlock::Visual | StateBlock::VisualLine | StateBlock::VisualBlock => "visual",
        }
    }
}

/// The small picture before a buffer's name and its mode, drawn as boxes (`ui.css`): its
/// shape, and the colour of a file's by the kind of language.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Icon {
    /// `file`, `terminal`, `folder`, `web`, `branch` or `agda`.
    pub shape: &'static str,
    /// `code`, `prose`, `proof`, `lisp` or `plain`.
    pub tint: &'static str,
}

/// The icon of `buffer`, if it has one.
fn icon_of(editor: &Editor, buffer: BufferId) -> Option<Icon> {
    let shape = |shape| {
        Some(Icon {
            shape,
            tint: "plain",
        })
    };
    if editor.is_terminal(buffer) {
        return shape("terminal");
    }
    if editor.is_web_page(buffer) || editor.page(buffer).is_some() {
        return shape("web");
    }
    if editor.directory_shown(buffer).is_some() {
        return shape("folder");
    }
    if editor.is_pdf(buffer) {
        return Some(Icon {
            shape: "file",
            tint: "prose",
        });
    }
    if let Some(icon) = editor.buffer_icon(buffer) {
        return shape(icon);
    }
    editor.buffer_file(buffer)?;
    // Agda's buffers have its logo, the hen, in the colour of proofs.
    if editor.buffer_mode_name(buffer) == "Agda" {
        return Some(Icon {
            shape: "agda",
            tint: "proof",
        });
    }
    let tint = match editor.buffer_mode_name(buffer) {
        "Rust" | "Python" | "Shell" | "C" | "JavaScript" | "TypeScript" | "Haskell" | "TOML"
        | "JSON" | "YAML" | "HTML" | "CSS" => "code",
        "Typst" | "Markdown" | "Org" | "LaTeX" => "prose",
        "Agda" | "Lean 4" => "proof",
        "Emacs-Lisp" | "Racket" | "Scheme" | "Nix" => "lisp",
        _ => "plain",
    };
    Some(Icon {
        shape: "file",
        tint,
    })
}

/// The command running in a terminal: its name and when it started. The engine writes
/// the time it has run from its clock, so the mode line ticks without the text changing.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Running {
    /// The program's name, from the command line the shell sent (empty when it sent none).
    pub name: String,
    pub since: Instant,
}

/// What a window's mode line says, in the order of a doom-modeline configuration (
/// `workspace-name modals matches process buffer-info vcs remote-host buffer-position
/// selection-info` on the left; `misc-info minor-modes input-method buffer-encoding
/// major-mode check` on the right). Decision 0020; docs/design/decisions/pickers.md PICK-0013.
/// Compared each frame: only what changed is written into the chrome's tree.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub(crate) struct ModeLineText {
    /// The evil state of the window's buffer: nothing when evil is off.
    pub state: Option<StateBlock>,
    /// The current workspace's name (its number when it has none).
    pub workspace: String,
    pub icon: Option<Icon>,
    /// The buffer's name. Empty for a page, whose bar says what it is.
    pub name: String,
    pub modified: bool,
    /// Read-only, and not a page or a terminal (which are by nature).
    pub read_only: bool,
    /// The file's directory relative to its project (`core/src`), or with `~` for the home
    /// directory when it is in none; a terminal's working directory.
    pub dir: String,
    /// The host a terminal's shell is on, when that is another machine.
    pub host: Option<String>,
    /// The command running in a terminal.
    pub running: Option<Running>,
    /// The terminal's program is waiting for the owner (a bell from `claude` or
    /// `opencode`, a desktop notification), until a key goes to it.
    pub waiting: bool,
    /// Which match of the last search point is on: `/query 3/11`.
    pub matches: Option<String>,
    /// `line:column` of the window's point, the line counted from 1 and the column from 0;
    /// how far down the window is (`Top`, `Bot`, `All`, `42%`); in visual state the size
    /// of the selection (`12C`, `3L`, `40C 3L`).
    pub position: String,
    /// The named definitions around point, outermost first; `…` first when the outer ones
    /// did not fit.
    pub crumbs: Vec<String>,
    /// How many outer definitions the `…` stands for.
    pub crumbs_dropped: usize,
    /// A long job working for the buffer: its text, and the line along the top.
    pub job: Option<ModeLineJob>,
    /// The segments the core and the packages show (decision 0150), the left ones after
    /// the host and the right ones before caffeinate's part, each place in order.
    pub segments: Vec<Segment>,
    /// caffeinate keeps the Mac awake (decision 0038): `awake 1:23`, written from the
    /// engine's clock once a minute, in every window's mode line before the mode.
    pub awake: Option<edom_core::Caffeinated>,
    /// The kind of buffer, in the way of a major mode (`Rust`, `Terminal`, `Web`).
    pub mode: String,
    /// For a page, the browser bar after the buffer's place ([`crate::bar`]).
    pub bar: Option<PageBar>,
}

/// A piece of a segment of the mode line, as drawn ([`edom_core::ShownSegment`]).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Segment {
    /// The segment's name and which of its pieces this is, for a click.
    pub name: &'static str,
    pub index: u16,
    /// After the buffer's name and directory, rather than in the right end.
    pub left: bool,
    /// How long it stays in a narrow window: lower goes first.
    pub priority: i32,
    pub text: String,
    /// Its face's colour, `0xRRGGBB`, if its face has one.
    pub color: Option<u32>,
    /// Its face's background, italic and bold (decision 0149: a face is drawn whole).
    pub background: Option<u32>,
    pub italic: bool,
    pub bold: bool,
    /// An icon before the text: one `ui.css` draws.
    pub icon: Option<&'static str>,
}

impl ModeLineText {
    /// The text of the segment `name`'s first piece, if it shows one.
    #[cfg(test)]
    pub fn segment(&self, name: &str) -> Option<&str> {
        self.segments
            .iter()
            .find(|s| s.name == name)
            .map(|s| s.text.as_str())
    }

    /// The right end's segments, by name and text, in order.
    pub fn right(&self) -> Vec<(&'static str, String)> {
        self.segments
            .iter()
            .filter(|s| !s.left)
            .map(|s| (s.name, s.text.clone()))
            .collect()
    }

    /// The left end as plain text, for tests: the state, the buffer, its markers and its
    /// directory.
    #[cfg(test)]
    pub fn left(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if let Some(state) = self.state {
            parts.push(state.label().to_owned());
        }
        let mut name = self.name.clone();
        if self.modified {
            name.push_str(" [+]");
        }
        if self.read_only {
            name.push_str(" [RO]");
        }
        if !name.is_empty() {
            parts.push(name);
        }
        if !self.dir.is_empty() {
            parts.push(self.dir.clone());
        }
        parts.join("  ")
    }

    /// The right end as plain text, for tests: what [`ModeLineText::right`] has, then the
    /// mode.
    pub fn right_text(&self) -> String {
        let mut parts: Vec<String> = self.right().into_iter().map(|(_, text)| text).collect();
        if let Some(awake) = &self.awake {
            parts.push(crate::modeline::awake_text(awake, std::time::Instant::now()).0);
        }
        parts.push(self.mode.clone());
        parts.join("  ")
    }
}

/// The innermost crumbs that fit in `budget` characters, whole: outer ones are dropped and
/// stand as one `…`, so that a crumb is never cut in the middle of a glyph. The innermost
/// is kept even when alone it is wider.
pub(crate) fn fit_crumbs(crumbs: Vec<String>, budget: usize) -> Vec<String> {
    // Each crumb after the first costs its separator, ` › `.
    let width = |crumb: &String| crumb.chars().count() + 3;
    let mut used = 0;
    let mut keep = 0;
    for crumb in crumbs.iter().rev() {
        if keep > 0 && used + width(crumb) > budget {
            break;
        }
        used += width(crumb);
        keep += 1;
    }
    let dropped = crumbs.len() - keep;
    let mut kept: Vec<String> = crumbs.into_iter().skip(dropped).collect();
    if dropped > 0 {
        kept.insert(0, "\u{2026}".to_owned());
    }
    kept
}

/// Emacs's `%p`: where the window's first line is in the buffer.
fn scroll_position(top_line: usize, lines_shown: usize, lines: usize) -> String {
    let top = top_line == 0;
    let bottom = top_line + lines_shown >= lines;
    match (top, bottom) {
        (true, true) => "All".to_owned(),
        (true, false) => "Top".to_owned(),
        (false, true) => "Bot".to_owned(),
        (false, false) => {
            let above = lines.saturating_sub(lines_shown).max(1);
            format!("{}%", (top_line * 100 / above).min(99))
        }
    }
}

/// At most this many characters of a search's pattern on the mode line.
const PATTERN_MAX: usize = 24;

/// The directory of `buffer`'s file as its mode line shows it: relative to the file's
/// project, empty at the project's top; with `~` for the home directory outside one.
fn file_dir(editor: &Editor, buffer: BufferId) -> String {
    let Some(dir) = editor.buffer_file(buffer).and_then(std::path::Path::parent) else {
        return String::new();
    };
    match editor.buffer_project_dir(buffer) {
        Some(root) => match dir.strip_prefix(&root) {
            Ok(rest) => one_line(&rest.display().to_string()).into_owned(),
            Err(_) => one_line(&editor.abbreviate_path(dir)).into_owned(),
        },
        None => one_line(&editor.abbreviate_path(dir)).into_owned(),
    }
}

/// What the mode line of `window` says, fitted to the columns the editor knows it has.
pub(crate) fn window_mode_line_text(editor: &Editor, window: &WindowView<'_>) -> ModeLineText {
    window_mode_line_text_in(editor, window, window.columns)
}

/// What the mode line of `window` says in a window `columns` wide (`0`: all of it but
/// the breadcrumbs that do not fit in 40 cells; view/fit.rs).
pub(crate) fn window_mode_line_text_in(
    editor: &Editor,
    window: &WindowView<'_>,
    columns: usize,
) -> ModeLineText {
    let id = window.buffer;
    // The window's own workspace: another frame's window says the one it shows.
    let workspace = editor
        .window_workspace(window.id)
        .unwrap_or_else(|| editor.current_workspace());
    let mut text = ModeLineText {
        // The state is the buffer's, so every window says which state its buffer is in.
        state: editor.evil_state_of(id).map(StateBlock::of),
        workspace: editor
            .workspace_name(workspace)
            .map(|name| one_line(name).into_owned())
            .unwrap_or_default(),
        position: position_text(editor, window),
        mode: editor.buffer_mode_name(id).to_owned(),
        ..ModeLineText::default()
    };
    // A page: the bar says what it is, so the name (its title) is not repeated.
    text.bar = page_bar(editor, id);
    text.segments = segments(editor, id);
    if text.bar.is_some() {
        fit::fit_mode_line(&mut text, columns, Vec::new());
        return text;
    }
    text.icon = icon_of(editor, id);
    text.name = one_line(window.mode_line.buffer_name).into_owned();
    text.modified = window.mode_line.modified;
    // Pages and terminals are read-only by nature; saying so would say nothing.
    let terminal = editor.is_terminal(id);
    let page = editor.page(id).is_some() || editor.is_web_page(id) || editor.is_pdf(id);
    text.read_only = window.mode_line.read_only && !terminal && !page;
    let mut crumbs = Vec::new();
    if terminal {
        terminal_text(editor, id, &mut text);
    } else {
        text.dir = file_dir(editor, id);
        crumbs = editor.breadcrumbs(id, window.point);
    }
    if let Some(search) = editor.search_status(id, window.point) {
        let pattern: String = one_line(&search.pattern)
            .chars()
            .take(PATTERN_MAX)
            .collect();
        let total = match search.more {
            true => format!("{}+", search.total),
            false => search.total.to_string(),
        };
        text.matches = Some(match search.counted {
            true => format!("/{pattern} {}/{total}", search.index),
            false => format!("/{pattern}"),
        });
    }
    text.job = editor.buffer_job(id);
    text.awake = editor.caffeinated();
    fit::fit_mode_line(&mut text, columns, crumbs);
    text
}

/// A terminal's part: its working directory (from OSC 7), the host when it is remote, the
/// command running, and its last nonzero exit code.
fn terminal_text(editor: &Editor, id: BufferId, text: &mut ModeLineText) {
    text.host = editor
        .terminal_remote_host(id)
        .map(|host| one_line(host).into_owned());
    if let Some(dir) = editor.terminal_directory(id) {
        // On another machine `~` would be this one's home.
        text.dir = match text.host {
            Some(_) => dir.display().to_string(),
            None => editor.abbreviate_path(&dir),
        };
        text.dir = one_line(&text.dir).into_owned();
    }
    text.running = editor
        .terminal_running_command(id)
        .map(|(command, since)| Running {
            name: command
                .and_then(|line| line.split_whitespace().next())
                .map(|program| program.rsplit('/').next().unwrap_or(program).to_owned())
                .unwrap_or_default(),
            since,
        });
    text.waiting = editor.terminal_waiting(id).is_some();
}

/// The part of a window's content box `area` its text is drawn in: right of the column of
/// line numbers, `gutter` cells (EN-0018), and with visual-fill-column (`text_columns`, its
/// margin and column in cells) right of the margin and the numbers and as wide as the
/// column, else to the box's right edge (EN-0008).
fn text_area(
    area: KurboRect,
    gutter: usize,
    text_columns: Option<(usize, usize)>,
    cell_w: f32,
) -> KurboRect {
    let margin = text_columns.map_or(0, |(margin, _)| margin);
    let x0 = (area.x0 + f64::from((margin + gutter) as f32 * cell_w)).min(area.x1);
    let x1 = match text_columns {
        Some((_, columns)) => (x0 + f64::from(columns as f32 * cell_w)).min(area.x1),
        None => area.x1,
    };
    KurboRect::new(x0, area.y0, x1, area.y1)
}

/// `line:column`, the scroll position and the selection.
fn position_text(editor: &Editor, window: &WindowView<'_>) -> String {
    let id = window.buffer;
    // A PDF's place is its page: `12/48`, the page in view.
    if let Some(page) = editor.pdf_mode_line(id) {
        return page;
    }
    let mut position = format!("{}:{}", window.mode_line.line, window.mode_line.column);
    if let Some(buffer) = editor.buffer(id) {
        if editor.mode_line_percent_position() {
            position.push_str("  ");
            // Rows in visual-line-mode, where the window's first row and the rows of the
            // buffer are what scrolling moves through.
            position.push_str(&scroll_position(
                window.scroll_row,
                window.lines,
                window.scroll_rows.max(1),
            ));
        }
        if let Some(selection) = editor.selection_in(id, window.point) {
            let chars = selection.end.saturating_sub(selection.start);
            let first = buffer.line_of(selection.start);
            let last = buffer.line_of(selection.end.saturating_sub(1).max(selection.start));
            let lines = last - first + 1;
            position.push_str("  ");
            position.push_str(&if let Some(block) = selection.block {
                // Lines by columns, as evil shows a block.
                let columns = if block.to_line_ends() {
                    "$".to_owned()
                } else {
                    (block.right - block.left).to_string()
                };
                format!("{lines}x{columns}B")
            } else if selection.linewise {
                format!("{lines}L")
            } else if lines > 1 {
                format!("{chars}C {lines}L")
            } else {
                format!("{chars}C")
            });
        }
    }
    position
}

/// What the segments show in `id`'s mode line, each piece in its face.
fn segments(editor: &Editor, id: BufferId) -> Vec<Segment> {
    let shown = editor.mode_line_segments(id);
    if shown.is_empty() {
        return Vec::new();
    }
    let faces = editor.face_table();
    shown
        .into_iter()
        .map(|s| {
            let face = s
                .text
                .face
                .as_deref()
                .and_then(|face| faces.get(face))
                .copied()
                .unwrap_or_default();
            Segment {
                name: s.name,
                index: u16::try_from(s.index).unwrap_or(u16::MAX),
                left: s.place == edom_core::SegmentPlace::Left,
                priority: s.priority,
                text: one_line(&s.text.text).into_owned(),
                color: face.foreground,
                background: face.background,
                italic: face.italic,
                bold: face.bold,
                icon: s.text.icon,
            }
        })
        .collect()
}

/// What the mode line of the selected window says ([`crate::testing`] and the tests).
pub(crate) fn mode_line_text(editor: &Editor) -> ModeLineText {
    let window = editor
        .window_view(editor.selected_window())
        .expect("the selected window exists");
    window_mode_line_text(editor, &window)
}

/// One mark of the row of workspaces.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct RowMark {
    /// The workspace's name or its number; `…` for those the row has no room for.
    pub text: String,
    pub current: bool,
    /// A terminal of it is waiting for the owner.
    pub waiting: bool,
    /// Its number in the row, counting from 1 (`workspace-select`); `None` for `…`.
    pub number: Option<usize>,
}

/// The row of workspaces: for each one named, what its mark says and whether it is the
/// current one. Every workspace is named by its name, or by its number in the row when it
/// has none. When there are more than [`MAX_WORKSPACE_MARKS`], those nearest the current
/// one are named and `…` stands for the rest at either end.
#[cfg(test)]
pub(crate) fn workspace_row(editor: &Editor) -> Vec<RowMark> {
    workspace_row_for(editor, editor.current_workspace())
}

/// [`workspace_row`] with `current` marked as the current one: the workspace of the frame
/// it is drawn in.
pub(crate) fn workspace_row_for(editor: &Editor, current: NodeId) -> Vec<RowMark> {
    let more = || RowMark {
        text: "\u{2026}".to_owned(),
        current: false,
        waiting: false,
        number: None,
    };
    let workspaces = editor.workspaces();
    let here = workspaces.iter().position(|id| *id == current).unwrap_or(0);
    let count = workspaces.len();
    let (first, shown) = row_window(here, count);
    let mut row = Vec::with_capacity(shown + 2);
    if first > 0 {
        row.push(more());
    }
    for (index, id) in workspaces.iter().enumerate().skip(first).take(shown) {
        let name = match editor.workspace_name(*id) {
            Some(name) if !name.is_empty() => one_line(name).into_owned(),
            _ => (index + 1).to_string(),
        };
        row.push(RowMark {
            text: name,
            current: *id == current,
            waiting: editor.workspace_has_waiting_terminal(*id),
            number: Some(index + 1),
        });
    }
    if first + shown < count {
        row.push(more());
    }
    row
}

/// Which of `count` items a row shows around the one at `here`: the first, and how many.
fn row_window(here: usize, count: usize) -> (usize, usize) {
    let shown = count.min(MAX_WORKSPACE_MARKS);
    let first = here
        .saturating_sub(shown / 2)
        .min(count.saturating_sub(shown));
    (first, shown)
}

/// One line of the list shown for a moment after s-h, s-l, s-j or s-k (R88), drawn in the
/// rows a prompt's candidates take: a name, what is beside it, and whether it is the one
/// now current (drawn as the selected candidate is).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ListItem {
    pub text: String,
    pub annotation: String,
    pub current: bool,
}

/// The workspaces, for the list after s-h and s-l when `workspace-preview` is `list`: each by its name (its number when it has
/// none), with its number and how many buffers it has beside it; `current` is current.
pub(crate) fn workspace_list(editor: &Editor, current: NodeId) -> Vec<ListItem> {
    editor
        .workspaces()
        .into_iter()
        .enumerate()
        .map(|(index, id)| {
            let name = match editor.workspace_name(id) {
                Some(name) if !name.is_empty() => one_line(name).into_owned(),
                _ => (index + 1).to_string(),
            };
            let count = editor.buffer_cycle_in(id).len();
            let waiting = match editor.workspace_has_waiting_terminal(id) {
                true => "  \u{25CF} waiting",
                false => "",
            };
            let buffers = if count == 1 { "buffer" } else { "buffers" };
            ListItem {
                text: name,
                annotation: format!("{}  {count} {buffers}{waiting}", index + 1),
                current: id == current,
            }
        })
        .collect()
}

/// The buffers s-j and s-k step through in `workspace`, for the list after them: each by
/// its name, with its place (`2/5`) and its mode beside it; `buffer` is current.
pub(crate) fn buffer_list(editor: &Editor, workspace: NodeId, buffer: BufferId) -> Vec<ListItem> {
    let buffers = editor.buffer_cycle_in(workspace);
    let count = buffers.len();
    buffers
        .iter()
        .enumerate()
        .map(|(index, id)| {
            let waiting = match editor.is_terminal(*id) && editor.terminal_waiting(*id).is_some() {
                true => "  \u{25CF} waiting",
                false => "",
            };
            ListItem {
                text: one_line(editor.buffer_name(*id).unwrap_or_default()).into_owned(),
                annotation: format!(
                    "{}/{count}  {}{waiting}",
                    index + 1,
                    editor.buffer_mode_name(*id)
                ),
                current: *id == buffer,
            }
        })
        .collect()
}

/// Hash everything the frame shows of the editor's windows and workspaces, for the
/// engine's check of whether a frame is stale: which windows there are and how they are
/// laid out, and for each its buffer's text, its point, its first line and its mode line.
#[cfg(test)]
pub(crate) fn hash_windows(editor: &Editor, hasher: &mut impl Hasher) {
    let target = Target {
        workspace: editor.current_workspace(),
        focused: true,
    };
    hash_target(editor, target, hasher);
}

/// [`hash_windows`] for what the view of a frame draws.
pub(crate) fn hash_target(editor: &Editor, target: Target, hasher: &mut impl Hasher) {
    target.hash(hasher);
    editor.window_layout_revision().hash(hasher);
    for window in target_layout(editor, target).windows() {
        window.id.hash(hasher);
        window.buffer.hash(hasher);
        window.selected.hash(hasher);
        window.point.hash(hasher);
        window.top_line.hash(hasher);
        window.scroll_row.hash(hasher);
        window.wrap.hash(hasher);
        window.line_numbers.hash(hasher);
        if let Some(buffer) = editor.buffer(window.buffer) {
            buffer.rev().hash(hasher);
            buffer.len_chars().hash(hasher);
            // A tree a parse thread finished changes the colours, not the text.
            buffer.syntax().map(|s| s.generation()).hash(hasher);
        }
        editor
            .selection_in(window.buffer, window.point)
            .hash(hasher);
        // Before it is fitted: the fitting follows the window's size, which a frame finds out.
        window_mode_line_text_in(editor, window, 0).hash(hasher);
    }
    workspace_row_for(editor, target.workspace).hash(hasher);
    editor.popup_generation().hash(hasher);
    editor.popup().is_some().hash(hasher);
}

/// What a prompt line starts with: the selected match's number and the number of matches,
/// when the prompt completes, and the prompt string. A prompt whose candidates are found in
/// the background (a picker) shows how many match and, where that differs, out of how
/// many, with `…` after the count while more are being found.
pub(crate) fn prompt_prefix(prompt: &Minibuffer) -> String {
    let mut line = String::new();
    if let Some(progress) = prompt.progress() {
        line = match prompt.selected() {
            Some(selected) => format!("{}/{}", selected + 1, progress.matched),
            None => format!("*/{}", progress.matched),
        };
        if progress.total != progress.matched {
            line.push_str(&format!(" of {}", progress.total));
        }
        if progress.running {
            line.push('…');
        }
        line.push(' ');
    } else if !prompt.candidates().is_empty() {
        let total = prompt.matches().len();
        line = match prompt.selected() {
            Some(selected) => format!("{}/{total} ", selected + 1),
            None => format!("*/{total} "),
        };
    }
    line.push_str(&one_line(prompt.prompt()));
    line
}

/// `text` as the chrome draws a text edom's own code did not write: format characters
/// (`edom_core::unicode::hides_text`, the bidirectional controls among them) removed,
/// newline as `⏎` and every other control character as a space, so that a message, a label
/// or a candidate cannot reorder or hide what is around it (spec/engine/rendering.md#R85).
pub(crate) fn clean_chrome(text: &str) -> std::borrow::Cow<'_, str> {
    let changes = |c: char| c.is_control() || edom_core::unicode::hides_text(c);
    if !text.chars().any(changes) {
        return std::borrow::Cow::Borrowed(text);
    }
    std::borrow::Cow::Owned(
        text.chars()
            .filter(|c| !edom_core::unicode::hides_text(*c))
            .map(|c| match c {
                '\n' => '\u{23ce}',
                c if c.is_control() => ' ',
                c => c,
            })
            .collect(),
    )
}

/// The part of a message the echo line draws: its first line, and at most one character
/// more than [`LONG_LINE`] of it (so that [`cut_chrome`] still ends it in an ellipsis),
/// found without reading the rest. A message may be as long as a wire frame (16 MiB);
/// what is drawn, and so what the fingerprint hashes, is bounded (R86).
pub(crate) fn shown_message(message: &str) -> &str {
    let mut end = message.len();
    for (n, (at, c)) in message.char_indices().enumerate() {
        if c == '\n' || n > LONG_LINE {
            end = at;
            break;
        }
    }
    message[..end].trim_end_matches('\r')
}

/// `text` cut to at most [`LONG_LINE`] characters, ending in an ellipsis when cut: what any
/// text of the chrome is shaped from (R76).
pub(crate) fn cut_chrome(text: &str) -> String {
    match text.char_indices().nth(LONG_LINE) {
        None => text.to_owned(),
        Some(_) => {
            let end = text
                .char_indices()
                .nth(LONG_LINE - 1)
                .map_or(text.len(), |(byte, _)| byte);
            let mut cut = text[..end].to_owned();
            cut.push('\u{2026}');
            cut
        }
    }
}

/// Set the text of a part of the chrome (the mode line's parts, the prompt, candidates and
/// their annotations), cut at [`LONG_LINE`] characters (R76): a segment, a badge, a
/// buffer's name or a candidate of any length is shaped as at most that.
pub(crate) fn set_chrome_text(tree: &mut Tree, node: NodeId, text: &str) -> bool {
    if text.len() <= LONG_LINE {
        return tree.set_text(node, text);
    }
    tree.set_text(node, &cut_chrome(text))
}

/// The keys of an unfinished command if there are any, otherwise the first line of the
/// editor's message.
pub(crate) fn echo_note(editor: &Editor) -> String {
    // An input method's keys typed into a web page, whose view covers the window.
    if let Some(guidance) = editor.input_method_guidance() {
        return guidance;
    }
    let pending = editor.keys_in_progress();
    if pending.is_empty() {
        let message = editor.message().unwrap_or("");
        // See spec/engine/rendering#R76, #R85, #R86.
        return cut_chrome(&clean_chrome(shown_message(message)));
    }
    let mut text = String::new();
    for chord in pending {
        text.push_str(&chord.to_string());
        text.push(' ');
    }
    text.push('-');
    text
}

mod fit;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use edom_core::{KeyChord, NamedKey};

    // spec: engine/rendering#R85, engine/rendering#R86
    #[test]
    fn the_echo_line_is_cleaned_and_reads_only_what_it_draws() {
        assert_eq!(clean_chrome("plain"), "plain");
        assert_eq!(
            clean_chrome("Wrote \u{202e}txt.exe\u{2066}"),
            "Wrote txt.exe"
        );
        assert_eq!(clean_chrome("a\tb\nc"), "a b\u{23ce}c");
        let mut editor = Editor::new();
        editor.set_message("Wrote /tmp/\u{202e}fdp.exe\nsecond line");
        assert_eq!(echo_note(&editor), "Wrote /tmp/fdp.exe");
        // A message as long as a wire frame: only its drawn part is read.
        let long = "x".repeat(16 * 1024 * 1024);
        assert_eq!(shown_message(&long).chars().count(), LONG_LINE + 1);
        assert_eq!(shown_message("one\r\ntwo"), "one");
    }

    // spec: engine/rendering#R76
    #[test]
    fn the_chromes_texts_are_cut_at_long_line_characters() {
        assert_eq!(cut_chrome("short"), "short");
        let exact = "é".repeat(LONG_LINE);
        assert_eq!(cut_chrome(&exact), exact);
        let long = "é".repeat(LONG_LINE * 50);
        let cut = cut_chrome(&long);
        assert_eq!(cut.chars().count(), LONG_LINE);
        assert!(cut.ends_with('\u{2026}'));
        let mut editor = Editor::new();
        editor.set_message("m".repeat(5_000_000));
        assert_eq!(echo_note(&editor).chars().count(), LONG_LINE);
    }

    pub(crate) mod bar;
    mod line_numbers;
    mod mode_line;
    pub(crate) mod page;
    mod popup;
    pub(crate) mod prompt;
    mod theme;
    mod which_key;
    mod windows;
    mod wrap;

    /// An editor holding `text`, with the example keys (decision 0127).
    pub(crate) fn editor_with(text: &str) -> Editor {
        let mut editor = edom_example_config::editor();
        type_text(&mut editor, text);
        editor
    }

    pub(crate) fn type_text(editor: &mut Editor, text: &str) {
        for c in text.chars() {
            let chord = match c {
                '\n' => KeyChord::named(NamedKey::Return),
                c => KeyChord::char(c),
            };
            editor.handle_key(chord);
        }
    }

    fn build(view: &mut View, editor: &Editor, width: u32, height: u32) -> Scene {
        let mut scene = Scene::new();
        view.build(editor, width, height, &mut scene);
        scene
    }

    /// Build a frame and tell the editor how many lines and columns each window shows,
    /// as the engine does after every frame.
    pub(crate) fn sized(view: &mut View, editor: &mut Editor, width: u32, height: u32) {
        build(view, editor, width, height);
        for (window, lines, columns) in view.take_window_sizes() {
            editor.set_window_size(window, lines, columns).unwrap();
        }
    }

    /// Cursor rect after building a 400x200 frame.
    fn cursor_of(view: &mut View, editor: &Editor) -> Rect {
        build(view, editor, 400, 200);
        view.cursor_rect().expect("cursor visible")
    }

    fn cell(view: &View) -> (u32, u32) {
        let m = view.metrics();
        (m.cell_w.round() as u32, m.line_h as u32)
    }

    // spec: engine/rendering#R12
    #[test]
    fn metrics_are_sane_and_scale() {
        let one = View::new(1.0);
        let two = View::new(2.0);
        let (m1, m2) = (one.metrics(), two.metrics());
        assert!(m1.cell_w > 4.0 && m1.cell_w < 14.0, "{m1:?}");
        assert!(m1.line_h >= 14.0 && m1.line_h < 28.0, "{m1:?}");
        assert!(m1.baseline > 0.0 && m1.baseline < m1.line_h, "{m1:?}");
        assert!((m2.cell_w - 2.0 * m1.cell_w).abs() <= 1.0, "{m1:?} {m2:?}");
        assert!((m2.line_h - 2.0 * m1.line_h).abs() <= 2.0, "{m1:?} {m2:?}");

        let mut view = View::new(2.0);
        view.set_scale_factor(1.0);
        assert_eq!(view.metrics(), m1);
        view.set_scale_factor(f32::NAN);
        assert_eq!(view.scale_factor(), 1.0);
    }

    #[test]
    fn a_line_with_faces_is_drawn_in_runs() {
        let mut view = View::new(1.0);
        let plain = editor_with("+add this\nplain");
        let mut faced = editor_with("+add this\nplain");
        let buffer = faced.current_buffer();
        let face = |start, end, name: &str| edom_protocol::Op::SetProp {
            start,
            end,
            name: "face".to_owned(),
            value: edom_protocol::Value::Str(name.to_owned()),
        };
        let ops = [face(0, 4, "diff-added"), face(10, 15, "no-such-face")];
        faced
            .apply_ops(buffer, &ops, edom_protocol::TxnSource::Native, None)
            .unwrap();
        let runs = |scene: &Scene| scene.encoding().resources.glyph_runs.len();
        let plain_runs = runs(&build(&mut view, &plain, 400, 200));
        let faced_runs = runs(&build(&mut view, &faced, 400, 200));
        // The first line is drawn twice, once per run; a face without a colour changes
        // nothing.
        assert!(faced_runs > plain_runs, "{faced_runs} {plain_runs}");
    }

    #[test]
    fn empty_and_non_empty_buffers_build_different_scenes() {
        let mut view = View::new(1.0);
        let empty = build(&mut view, &Editor::new(), 400, 200);
        let text = build(&mut view, &editor_with("hello"), 400, 200);
        assert!(
            text.encoding().resources.glyph_runs.len()
                > empty.encoding().resources.glyph_runs.len()
        );
    }

    #[test]
    fn cursor_follows_point_on_one_line() {
        let mut view = View::new(1.0);
        let (cell_w, line_h) = cell(&view);
        let pad = view.pad() as u32;
        let mut editor = edom_example_config::editor();
        let at_start = cursor_of(&mut view, &editor);
        assert_eq!((at_start.x, at_start.y), (pad, pad));
        assert_eq!((at_start.width, at_start.height), (cell_w, line_h));

        type_text(&mut editor, "abc");
        let at_end = cursor_of(&mut view, &editor);
        assert!(at_end.x.abs_diff(pad + 3 * cell_w) <= 1, "{at_end:?}");
        assert_eq!(at_end.y, pad);

        editor.handle_key(KeyChord::ctrl('b'));
        let on_c = cursor_of(&mut view, &editor);
        assert!(on_c.x.abs_diff(pad + 2 * cell_w) <= 1, "{on_c:?}");
        assert!(on_c.width.abs_diff(cell_w) <= 1);
    }

    #[test]
    fn cursor_moves_down_on_newline() {
        let mut view = View::new(1.0);
        let (cell_w, line_h) = cell(&view);
        let pad = view.pad() as u32;
        let cursor = cursor_of(&mut view, &editor_with("one\ntwo\nx"));
        assert!(cursor.x.abs_diff(pad + cell_w) <= 1, "{cursor:?}");
        assert_eq!(cursor.y, pad + 2 * line_h);

        // A trailing newline puts the cursor at the start of an empty last line.
        let cursor = cursor_of(&mut view, &editor_with("one\n"));
        assert_eq!((cursor.x, cursor.y), (pad, pad + line_h));
    }

    // spec: engine/rendering#R37
    #[test]
    fn cursor_column_counts_characters_not_bytes() {
        let mut view = View::new(1.0);
        let (cell_w, _) = cell(&view);
        let pad = view.pad() as u32;

        let cursor = cursor_of(&mut view, &editor_with("héé"));
        assert!(cursor.x.abs_diff(pad + 3 * cell_w) <= 1, "{cursor:?}");

        // A combining mark does not advance.
        let cursor = cursor_of(&mut view, &editor_with("e\u{301}x"));
        assert!(cursor.x.abs_diff(pad + 2 * cell_w) <= 1, "{cursor:?}");

        // CJK comes from a fallback font and is wider than a Latin cell.
        let cursor = cursor_of(&mut view, &editor_with("日本"));
        assert!(cursor.x > pad + 2 * cell_w, "{cursor:?}");
    }

    // spec: engine/rendering#R37
    #[test]
    fn cursor_on_a_wide_character_is_as_wide_as_it() {
        let mut view = View::new(1.0);
        let (cell_w, _) = cell(&view);
        let mut editor = editor_with("日");
        editor.handle_key(KeyChord::ctrl('b'));
        let cursor = cursor_of(&mut view, &editor);
        assert!(cursor.width > cell_w, "{cursor:?}");
    }

    // spec: engine/rendering#R15
    #[test]
    fn echo_area_is_the_bottom_strip() {
        let mut view = View::new(1.0);
        let mut editor = editor_with("text");
        let quiet = build(&mut view, &editor, 400, 200);
        let echo = view.echo_rect().expect("echo area");
        assert_eq!((echo.x, echo.width), (0, 400));
        assert_eq!(echo.y + echo.height, 200);

        editor.set_message("Quit");
        let loud = build(&mut view, &editor, 400, 200);
        assert!(
            loud.encoding().resources.glyph_runs.len()
                > quiet.encoding().resources.glyph_runs.len()
        );
    }

    // spec: engine/rendering#R52
    #[test]
    fn echo_text_prefers_the_pending_prefix() {
        let mut editor = edom_example_config::editor();
        assert_eq!(echo_text(&editor), "");
        editor.set_message("first\nsecond");
        assert_eq!(echo_text(&editor), "first");
        editor.handle_key(KeyChord::ctrl('h'));
        assert_eq!(echo_text(&editor), "C-h -");
    }

    /// An editor with evil on, holding `text`, in normal state with point at the start.
    pub(crate) fn evil_editor_with(text: &str) -> Editor {
        let mut editor = editor_with(text);
        editor.set_evil(true);
        keys(&mut editor, "g g 0");
        editor
    }

    pub(crate) fn keys(editor: &mut Editor, keys: &str) {
        let keys: edom_core::KeySeq = keys.parse().expect("valid keys");
        for chord in keys.chords() {
            editor.handle_key(*chord);
        }
    }

    // spec: engine/rendering#R36
    #[test]
    fn cursor_is_a_block_in_normal_state_and_a_bar_in_insert_state() {
        for scale in [1.0, 2.0] {
            let mut view = View::new(scale);
            let (cell_w, line_h) = cell(&view);
            let mut editor = evil_editor_with("abc");
            keys(&mut editor, "l");
            let block = cursor_of(&mut view, &editor);
            assert!(block.width.abs_diff(cell_w) <= 1, "{block:?}");
            assert_eq!(block.height, line_h);

            // Insert state: a thin bar at the left edge of the same character.
            keys(&mut editor, "i");
            let bar = cursor_of(&mut view, &editor);
            assert_eq!(bar.width, (2.0 * scale) as u32);
            assert!(bar.width < cell_w / 2, "{bar:?}");
            assert_eq!((bar.x, bar.y, bar.height), (block.x, block.y, line_h));

            // The bar follows typing and sits after the last character at the end of a line.
            keys(&mut editor, "x C-e");
            let at_end = cursor_of(&mut view, &editor);
            assert_eq!(at_end.width, bar.width);
            assert!(at_end.x.abs_diff(bar.x + 3 * cell_w) <= 2, "{at_end:?}");

            // Back in normal state it is a block again, also in visual state.
            keys(&mut editor, "ESC");
            assert!(cursor_of(&mut view, &editor).width.abs_diff(cell_w) <= 1);
            keys(&mut editor, "v");
            assert!(cursor_of(&mut view, &editor).width.abs_diff(cell_w) <= 1);
        }
        // Without evil the cursor is the block it always was.
        let mut view = View::new(1.0);
        let (cell_w, _) = cell(&view);
        assert_eq!(cursor_of(&mut view, &editor_with("abc")).width, cell_w);
    }

    /// The evil state is in the mode line, so the echo area is free for messages.
    #[test]
    fn the_mode_line_shows_the_evil_state_and_the_echo_area_does_not() {
        let state = |editor: &Editor| {
            let state = mode_line_text(editor).state;
            state.map_or("", StateBlock::label).to_owned()
        };
        let mut editor = evil_editor_with("abc");
        assert_eq!(
            (state(&editor).as_str(), echo_text(&editor).as_str()),
            ("N", "")
        );
        keys(&mut editor, "i");
        assert_eq!(
            (state(&editor).as_str(), echo_text(&editor).as_str()),
            ("I", "")
        );
        keys(&mut editor, "x");
        assert_eq!(
            (state(&editor).as_str(), echo_text(&editor).as_str()),
            ("I", "")
        );
        // The echo area shows a pending prefix and messages while the state stays visible.
        keys(&mut editor, "C-h");
        assert_eq!(echo_text(&editor), "C-h -");
        keys(&mut editor, "C-g");
        assert_eq!(echo_text(&editor), "C-h C-g is undefined");
        keys(&mut editor, "C-g");
        assert_eq!(echo_text(&editor), "Quit");
        assert_eq!(state(&editor), "I");
        keys(&mut editor, "ESC");
        assert_eq!(
            (state(&editor).as_str(), echo_text(&editor).as_str()),
            ("N", "")
        );
        keys(&mut editor, "v");
        assert_eq!(
            (state(&editor).as_str(), echo_text(&editor).as_str()),
            ("V", "")
        );
        assert_eq!(mode_line_text(&editor).state.unwrap().class(), "visual");
        keys(&mut editor, "V");
        assert_eq!(
            (state(&editor).as_str(), echo_text(&editor).as_str()),
            ("VL", "")
        );
        keys(&mut editor, "ESC");
        assert_eq!(state(&editor), "N");
        // Without evil there is no state to show.
        let plain = editor_with("abc");
        assert_eq!(echo_text(&plain), "");
        assert_eq!(mode_line_text(&plain).left(), "*scratch* [+]");
        assert_eq!(mode_line_text(&plain).state, None);
    }

    /// What one mode line costs to compute: it is computed twice per window per frame
    /// (the staleness hash and the sync). Run with
    /// `cargo test -p petra --release measure_the_mode_line -- --ignored --nocapture`.
    #[test]
    #[ignore = "a measurement"]
    fn measure_the_mode_line_text() {
        use edom_core::MemFs;
        use std::sync::Arc;
        use std::time::Instant;

        let fs = Arc::new(MemFs::new());
        fs.set_home_dir("/home/me");
        fs.set_current_dir("/home/me/proj/src/deep/er");
        fs.add_dir("/home/me/proj/.git");
        let text: String = (0..100_000).map(|n| format!("let x{n} = {n};\n")).collect();
        fs.add_file("/home/me/proj/src/deep/er/main.rs", text.as_bytes());
        let mut editor = edom_example_config::editor();
        editor.set_file_system(fs);
        editor.set_evil(true);
        editor.open_file("main.rs").unwrap();
        keys(&mut editor, "5 0 0 0 0 G v 2 0 j");
        let window = editor.window_view(editor.selected_window()).unwrap();
        let mut samples = Vec::new();
        for _ in 0..20_000 {
            let started = Instant::now();
            std::hint::black_box(window_mode_line_text(&editor, &window));
            samples.push(started.elapsed().as_nanos() as u64);
        }
        samples.sort_unstable();
        let at = |q: f64| samples[((samples.len() - 1) as f64 * q) as usize] as f64 / 1000.0;
        eprintln!(
            "mode line text: p50 {:.2} us, p99 {:.2} us, max {:.2} us: {:?}",
            at(0.5),
            at(0.99),
            at(1.0),
            window_mode_line_text(&editor, &window)
        );
    }

    #[test]
    fn the_mode_line_has_the_project_the_kind_the_scroll_and_the_selection() {
        use edom_core::MemFs;
        use std::sync::Arc;

        let fs = Arc::new(MemFs::new());
        fs.set_home_dir("/home/me");
        fs.set_current_dir("/home/me/proj");
        fs.add_dir("/home/me/proj/.git");
        let long: String = (0..200).map(|n| format!("line {n}\n")).collect();
        fs.add_file("/home/me/proj/notes.typ", long.as_bytes());
        fs.add_file("/home/me/proj/dos.txt", "a\r\nb\r\n");
        let mut editor = edom_example_config::editor();
        editor.set_file_system(fs);
        editor.set_evil(true);
        editor.open_file("notes.typ").unwrap();
        let text = mode_line_text(&editor);
        // Typst is prose: it is wrapped (EN-0007) and filled (decision 0045). Jinx's lighter
        // is the edom-jinx package's, checked in a distribution (decision 0182).
        assert_eq!(text.right_text(), "Wrap  Fill  proj  Typst");
        assert!(text.position.ends_with("  Top"), "{}", text.position);
        keys(&mut editor, "G");
        assert!(mode_line_text(&editor).position.ends_with("  Bot"));
        // From the start of the first line to the second character of the second.
        keys(&mut editor, "g g v j l");
        assert!(
            mode_line_text(&editor).position.ends_with("  9C 2L"),
            "{}",
            mode_line_text(&editor).position
        );
        keys(&mut editor, "ESC V j j");
        assert!(mode_line_text(&editor).position.ends_with("  3L"));
        keys(&mut editor, "ESC");

        let dos = editor.open_file("dos.txt").unwrap();
        assert_eq!(
            mode_line_text(&editor).right_text(),
            "CRLF  Wrap  Fill  proj  Text"
        );
        editor.set_buffer_read_only(dos, true).unwrap();
        // At the top of its project: no directory.
        assert_eq!(mode_line_text(&editor).left(), "N  dos.txt [RO]");
    }

    #[test]
    fn the_mode_line_text_follows_the_buffer_its_file_and_point() {
        use edom_core::MemFs;
        use std::sync::Arc;

        let mut editor = edom_example_config::editor();
        let text = mode_line_text(&editor);
        assert_eq!(
            (text.left().as_str(), text.position.as_str()),
            ("*scratch*", "1:0  All")
        );
        type_text(&mut editor, "one\ntwo");
        let text = mode_line_text(&editor);
        assert_eq!(
            (text.left().as_str(), text.position.as_str()),
            ("*scratch* [+]", "2:3  All")
        );
        editor.handle_key(KeyChord::ctrl('b'));
        assert_eq!(mode_line_text(&editor).position, "2:2  All");
        assert_eq!(mode_line_text(&editor).right_text(), "Fundamental");
        // A minor mode's lighter (jinx's is edom-jinx's, checked in a distribution, decision
        // 0182).
        editor.run_command("auto-fill-mode", None);
        assert_eq!(mode_line_text(&editor).right_text(), "Fill  Fundamental");
        // mode-line-collapse-minor-modes hides the lighters behind one ellipsis.
        editor
            .set_setting(
                "mode-line-collapse-minor-modes",
                edom_core::Value::Bool(true),
            )
            .unwrap();
        assert_eq!(
            mode_line_text(&editor).right_text(),
            "\u{2026}  Fundamental"
        );
        editor
            .set_setting(
                "mode-line-collapse-minor-modes",
                edom_core::Value::Bool(false),
            )
            .unwrap();
        editor.run_command("auto-fill-mode", None);
        // The column counts characters.
        let wide = editor_with("日本é");
        assert_eq!(mode_line_text(&wide).position, "1:3  All");

        // A file: its name, and its path with the home directory as `~`.
        let fs = Arc::new(MemFs::new());
        fs.set_home_dir("/home/me");
        fs.set_current_dir("/home/me/proj");
        fs.add_file("/home/me/proj/src/main.rs", "fn main() {}\n");
        fs.add_file("/etc/hosts", "localhost\n");
        let mut editor = edom_example_config::editor();
        editor.set_file_system(fs);
        editor.set_evil(true);
        editor.open_file("src/main.rs").unwrap();
        let text = mode_line_text(&editor);
        // In no project: the directory with the home directory as `~`.
        assert_eq!(text.left(), "N  main.rs  ~/proj/src");
        assert_eq!(text.position, "1:0  All");
        assert_eq!(text.right_text(), "Rust", "no project: no .git, no marker");
        assert_eq!(
            text.icon,
            Some(Icon {
                shape: "file",
                tint: "code"
            })
        );
        // Agda's buffers have its hen (the agda package's mode is named `Agda`).
        editor
            .define_major_mode(
                edom_core::MajorMode::new(
                    "hen-mode",
                    "Agda's.",
                    edom_core::SourceLoc {
                        file: file!().into(),
                        line: line!(),
                    },
                )
                .mode_name("Agda"),
            )
            .unwrap();
        let buffer = editor.current_buffer();
        editor.set_major_mode(buffer, "hen-mode").unwrap();
        assert_eq!(
            mode_line_text(&editor).icon,
            Some(Icon {
                shape: "agda",
                tint: "proof"
            })
        );
        editor.set_major_mode(buffer, "rust-mode").unwrap();
        keys(&mut editor, "x");
        assert_eq!(mode_line_text(&editor).left(), "N  main.rs [+]  ~/proj/src");
        keys(&mut editor, "u");
        assert_eq!(
            mode_line_text(&editor).left(),
            "N  main.rs  ~/proj/src",
            "back to what the file holds"
        );
        editor.open_file("/etc/hosts").unwrap();
        assert_eq!(mode_line_text(&editor).left(), "N  hosts  /etc");

        // While a prompt is open the line is about the buffer it was opened from: its
        // state too, not the prompt's insert state.
        keys(&mut editor, "SPC :");
        type_text(&mut editor, "und");
        assert_eq!(editor.evil_state(), Some(EvilState::Insert));
        let text = mode_line_text(&editor);
        assert_eq!(text.left(), "N  hosts  /etc");
        assert_eq!(text.position, "1:0  All");
    }

    #[test]
    fn the_workspace_row_names_every_workspace_and_marks_the_current_one() {
        let row = |editor: &Editor| -> Vec<(String, bool)> {
            workspace_row(editor)
                .into_iter()
                .map(|mark| (mark.text, mark.current))
                .collect()
        };
        let mark = |text: &str, current: bool| (text.to_owned(), current);
        let mut editor = edom_example_config::editor();
        assert_eq!(row(&editor), [mark("1", true)]);
        // A new workspace to the right, and one more.
        keys(&mut editor, "s-L");
        assert_eq!(row(&editor), [mark("1", false), mark("2", true)]);
        type_text(&mut editor, "x");
        keys(&mut editor, "s-L");
        let workspace = editor.current_workspace();
        editor.rename_workspace(workspace, "notes").unwrap();
        assert_eq!(
            row(&editor),
            [mark("1", false), mark("2", false), mark("notes", true)]
        );
        // Stepping along the row moves the mark; the names stay.
        keys(&mut editor, "s-h s-h");
        assert_eq!(
            row(&editor),
            [mark("1", true), mark("2", false), mark("notes", false)]
        );
        assert_eq!(mode_line_text(&editor).left(), "*scratch*");

        // More workspaces than the row names: those around the current one, and a mark
        // for the rest at either end.
        for _ in 0..12 {
            keys(&mut editor, "s-L");
        }
        assert_eq!(editor.workspace_count(), 15);
        let names = |editor: &Editor| -> Vec<String> {
            row(editor).into_iter().map(|(name, _)| name).collect()
        };
        // Each was made after the one before, so the current one is the thirteenth, with
        // `2` and `notes` after it: the row ends with the last workspace.
        let here = editor.workspace_index(editor.current_workspace()).unwrap();
        assert_eq!(here, 12);
        let shown = row(&editor);
        assert_eq!(shown.len(), MAX_WORKSPACE_MARKS + 1, "{shown:?}");
        assert_eq!(shown.iter().filter(|(_, current)| *current).count(), 1);
        let current = shown.iter().find(|(_, current)| *current).unwrap();
        assert_eq!(current.0, "13");
        assert_eq!(names(&editor).first().unwrap(), "\u{2026}");
        assert_eq!(names(&editor).last().unwrap(), "notes");
        // In the middle of the row there is more on both sides.
        editor.switch_to_workspace(editor.workspaces()[7]).unwrap();
        let shown = names(&editor);
        assert_eq!(shown.len(), MAX_WORKSPACE_MARKS + 2, "{shown:?}");
        assert_eq!(shown[0], "\u{2026}");
        assert_eq!(shown[1 + MAX_WORKSPACE_MARKS / 2], "8");
        assert_eq!(shown.last().unwrap(), "\u{2026}");
        // At the left end nothing comes before.
        editor.switch_to_workspace(editor.workspaces()[0]).unwrap();
        assert_eq!(names(&editor).first().unwrap(), "1");
        assert_eq!(names(&editor).last().unwrap(), "\u{2026}");
        assert_eq!(names(&editor).len(), MAX_WORKSPACE_MARKS + 1);
    }

    fn mode_line_of(view: &mut View, editor: &Editor, width: u32, height: u32) -> ModeLine {
        build(view, editor, width, height);
        view.mode_line().expect("a mode line").clone()
    }

    // spec: engine/rendering#R15
    #[test]
    fn the_mode_line_is_one_line_above_the_echo_area() {
        for scale in [1.0, 2.0] {
            let mut view = View::new(scale);
            let (_, line_h) = cell(&view);
            let editor = editor_with("text");
            let line = mode_line_of(&mut view, &editor, 400, 200);
            let echo = view.echo_rect().unwrap();
            assert_eq!((line.rect.x, line.rect.width), (0, 400));
            // Taller than a line of text: a band (MODE_LINE_LINES).
            let mode_h = crate::chrome::mode_line_height(line_h as f32) as u32;
            assert_eq!(line.rect.height, mode_h);
            assert_eq!(line.rect.y + line.rect.height, echo.y);
            // The text rows end above it.
            let pad = view.pad() as u32;
            assert!(pad + view.visible_rows() as u32 * line_h <= line.rect.y);
            let cursor = view.cursor_rect().unwrap();
            assert!(cursor.y + cursor.height <= line.rect.y);
        }
    }

    // spec: engine/rendering#R15
    #[test]
    fn the_mode_line_gives_way_before_the_last_text_row_does() {
        let mut view = View::new(1.0);
        let (_, line_h) = cell(&view);
        let pad = view.pad() as u32;
        let editor = editor_with("text");
        let mode_h = crate::chrome::mode_line_height(line_h as f32) as u32;
        // The echo area and nearly room for a row and the mode line: the rows are for text.
        build(&mut view, &editor, 300, 2 * pad + 2 * line_h + mode_h - 1);
        assert_eq!(view.visible_rows(), 2);
        assert!(view.mode_line().is_none());
        // Room for the mode line, which is taller than a row.
        build(&mut view, &editor, 300, 2 * pad + 2 * line_h + mode_h);
        assert_eq!(view.visible_rows(), 1);
        assert!(view.mode_line().is_some());
        build(&mut view, &editor, 300, 2 * pad + 3 * line_h + mode_h);
        assert_eq!(view.visible_rows(), 2);
    }

    // spec: engine/rendering#R15
    #[test]
    fn the_mode_line_stays_above_a_prompts_candidates() {
        let mut view = View::new(1.0);
        let mut editor = editor_with("text");
        let before = mode_line_of(&mut view, &editor, 400, 400);
        let rows = view.visible_rows();
        editor.prompt(prompt::numbered_prompt(4)).unwrap();
        let during = mode_line_of(&mut view, &editor, 400, 400);
        let first_row = view.prompt_rects().unwrap().rows[0];
        assert_eq!(during.rect.y + during.rect.height, first_row.y);
        assert_eq!(during.rect.height, before.rect.height);
        assert_eq!(view.visible_rows(), rows - 4);
    }

    /// s-j and s-k list the workspace's buffers for a moment in the candidates' rows, the
    /// one shown selected and its place beside it; s-h and s-l show the workspaces side by
    /// side, or as `workspace-preview` says. The list goes when ROW_SHOWN has passed, and the engine is asked to come back then.
    // spec: engine/faces-themes#R88
    #[test]
    fn the_list_shows_for_a_moment_after_s_j_or_s_h() {
        use crate::chrome::ROW_SHOWN;
        use std::time::Duration;
        let mut view = View::new(1.0);
        let mut editor = edom_example_config::editor();
        editor.set_evil(true);
        editor.create_buffer("two");
        editor.create_buffer("three");
        let t0 = Instant::now();
        view.set_clock(t0);
        build(&mut view, &editor, 600, 400);
        assert!(view.row_texts().is_empty());
        let count = editor.buffer_cycle_in(editor.current_workspace()).len();
        keys(&mut editor, "s-j");
        let t1 = t0 + Duration::from_millis(100);
        view.set_clock(t1);
        build(&mut view, &editor, 600, 400);
        let rows = view.row_texts();
        assert_eq!(rows.len(), count, "{rows:?}");
        let selected: Vec<&str> = rows
            .iter()
            .filter(|(_, selected)| *selected)
            .map(|(text, _)| text.as_str())
            .collect();
        assert_eq!(
            selected,
            [editor.buffer_name(editor.current_buffer()).unwrap()]
        );
        assert_eq!(view.mode_line_due(), Some(t1 + ROW_SHOWN));
        view.set_clock(t1 + ROW_SHOWN);
        build(&mut view, &editor, 600, 400);
        assert!(view.row_texts().is_empty());
        // Moving between split windows that show other buffers brings nothing up: only the
        // commands of s-h, s-l, s-j and s-k do.
        keys(&mut editor, "C-w v");
        build(&mut view, &editor, 600, 400);
        keys(&mut editor, "s-j C-w w");
        view.set_clock(t1 + ROW_SHOWN * 3);
        build(&mut view, &editor, 600, 400);
        keys(&mut editor, "C-w w");
        build(&mut view, &editor, 600, 400);
        assert!(view.row_texts().is_empty(), "{:?}", view.row_texts());
        // Another workspace: the workspaces, the new one selected.
        keys(&mut editor, "s-L");
        let t2 = t1 + ROW_SHOWN * 3 + Duration::from_millis(100);
        view.set_clock(t2);
        build(&mut view, &editor, 600, 400);
        let first = [("1".to_owned(), true), ("2".to_owned(), false)];
        let second = [("1".to_owned(), false), ("2".to_owned(), true)];
        assert_eq!(view.strip_texts(), second);
        assert!(view.row_texts().is_empty(), "side by side, not listed");
        assert_eq!(view.mode_line_due(), Some(t2 + ROW_SHOWN));
        keys(&mut editor, "s-h");
        build(&mut view, &editor, 600, 400);
        assert_eq!(view.strip_texts(), first);
        view.set_clock(t2 + ROW_SHOWN);
        build(&mut view, &editor, 600, 400);
        assert!(view.strip_texts().is_empty());
        // The buffers' list takes the row's place at once.
        keys(&mut editor, "s-l");
        build(&mut view, &editor, 600, 400);
        assert_eq!(view.strip_texts(), second);
        keys(&mut editor, "s-j");
        build(&mut view, &editor, 600, 400);
        assert!(view.strip_texts().is_empty());
        assert!(!view.row_texts().is_empty());
        // `workspace-preview`: one under the other, or nothing.
        let set = |editor: &mut Editor, value: &str| {
            let value = edom_core::Value::Str(value.to_owned());
            editor.set_setting("workspace-preview", value)
        };
        set(&mut editor, "list").unwrap();
        keys(&mut editor, "s-h");
        build(&mut view, &editor, 600, 400);
        assert_eq!(view.row_texts(), first);
        assert!(view.strip_texts().is_empty());
        set(&mut editor, "none").unwrap();
        keys(&mut editor, "s-l");
        build(&mut view, &editor, 600, 400);
        assert!(view.row_texts().is_empty() && view.strip_texts().is_empty());
        assert!(set(&mut editor, "sideways").is_err());
    }

    // spec: engine/rendering#R8
    #[test]
    fn moving_point_touches_only_the_position_in_the_mode_line() {
        let mut view = View::new(1.0);
        let text: String = (0..12).map(|i| format!("line {i}\n")).collect();
        let mut editor = editor_with(&text);
        build(&mut view, &editor, 400, 800);
        view.take_stats();
        // Every line and column here is new to the mode line. Only the position's box is
        // touched: its text is shaped and measured again. Nothing is restyled and no buffer
        // line is shaped.
        for _ in 0..9 {
            editor.handle_key("C-p".parse().unwrap());
            editor.handle_key("C-e".parse().unwrap());
            build(&mut view, &editor, 400, 800);
            let stats = view.take_stats();
            assert_eq!(stats.lines_shaped, 0);
            assert_eq!(stats.restyled, 0);
            assert_eq!(stats.layout.boxes_built, 1, "the position");
            assert_eq!(stats.layout.inline_shaped, 1);
            // Only the changed box is asked for its size. Taffy asks a flex item up to three
            // times (its smallest and largest content size, then for good).
            assert!((1..=3).contains(&stats.layout.measured), "{stats:?}");
            assert_eq!(stats.layout.layouts, 1);
        }
        // A new workspace: the position and the workspace's pill change in the mode line,
        // and the dot of unsaved changes goes (the buffer there is unmodified and point is
        // at its start); the row of workspaces is shown for a moment: the row
        // and its two marks are styled.
        keys(&mut editor, "s-L");
        build(&mut view, &editor, 400, 800);
        let stats = view.take_stats();
        assert_eq!(
            stats.restyled, 4,
            "the row, its two marks and the dot: {stats:?}"
        );
        assert_eq!(
            stats.layout.inline_shaped, 4,
            "two texts of the mode line and the row's two marks: {stats:?}"
        );
        assert_eq!(stats.lines_shaped, 0, "an empty buffer");
        // A frame with nothing new does nothing.
        build(&mut view, &editor, 400, 800);
        assert_eq!(view.take_stats(), FrameStats::default());
    }

    /// The performance budget of the object model, in counts: what a keystroke may touch.
    // spec: engine/rendering#R8
    #[test]
    fn a_keystroke_restyles_nothing_and_lays_out_nothing_outside_what_changed() {
        let mut view = View::new(1.0);
        let text: String = (0..2000).map(|i| format!("line number {i}\n")).collect();
        let mut editor = editor_with(&text);
        keys(&mut editor, "C-p C-p C-e");
        build(&mut view, &editor, 800, 600);
        // The buffer became modified with the first character, long ago; the frame above
        // has seen everything but what the keys below change.
        view.take_stats();

        // Typing a character: the leaf shapes the one line that changed. The style engine
        // has nothing to do. The column in the mode line changes, so that one box is shaped
        // and measured again; no other box is built or measured.
        for c in ['a', 'b', 'c'] {
            editor.handle_key(KeyChord::char(c));
            build(&mut view, &editor, 800, 600);
            let stats = view.take_stats();
            assert_eq!(stats.restyled, 0, "typing restyles nothing");
            assert_eq!(stats.lines_shaped, 1, "the line typed in");
            assert_eq!(stats.layout.boxes_built, 1, "the position in the mode line");
            assert_eq!(stats.layout.inline_shaped, 1);
            assert!(
                (1..=3).contains(&stats.layout.measured),
                "only that box is measured"
            );
        }

        // A message: the echo area's text is one box.
        editor.set_message("Wrote /tmp/file");
        build(&mut view, &editor, 800, 600);
        let stats = view.take_stats();
        assert_eq!(stats.restyled, 0);
        assert_eq!(stats.lines_shaped, 0);
        assert_eq!(
            (stats.layout.boxes_built, stats.layout.inline_shaped),
            (1, 1)
        );

        // Moving to another line is the leaf's business alone, apart from the line number
        // in the mode line and the message, which a key clears.
        editor.handle_key("C-n".parse().unwrap());
        build(&mut view, &editor, 800, 600);
        let stats = view.take_stats();
        assert_eq!(stats.restyled, 0);
        assert_eq!(stats.layout.boxes_built, 2);

        // Nothing changed: no style, no boxes, no layout pass, no shaping.
        build(&mut view, &editor, 800, 600);
        assert_eq!(view.take_stats(), FrameStats::default());

        // Resizing lays out again but restyles nothing and shapes no text.
        build(&mut view, &editor, 900, 700);
        let stats = view.take_stats();
        assert_eq!((stats.restyled, stats.layout.inline_shaped), (0, 0));
        assert_eq!(stats.layout.layouts, 1);
    }

    #[test]
    fn the_default_theme_is_what_the_built_in_stylesheet_says() {
        // The theme a renderer starts with is an author sheet generated from `Theme`; the
        // built-in sheet carries the same colours as its defaults.
        let mut with = StyleEngine::new(100.0, 100.0);
        with.add_stylesheet(UI_CSS, Origin::UserAgent);
        with.add_stylesheet(&theme_css(&Theme::default()), Origin::Author);
        let mut without = StyleEngine::new(100.0, 100.0);
        without.add_stylesheet(UI_CSS, Origin::UserAgent);
        let mut chrome = Chrome::new();
        let m = Metrics {
            cell_w: 8.0,
            line_h: 17.0,
            baseline: 13.0,
        };
        let mut editor = edom_example_config::editor();
        editor.prompt(prompt::numbered_prompt(3)).unwrap();
        let layout = editor.window_layout();
        chrome.sync(
            &editor,
            target_of(&editor, 1),
            &layout,
            &layout.windows(),
            None,
            400.0,
            300.0,
            m,
            14.0,
            1.0,
        );
        with.update(&chrome.tree, chrome.window);
        without.update(&chrome.tree, chrome.window);
        let mut styled = 0;
        for node in chrome.tree.descendants(chrome.window) {
            assert_eq!(with.style(node), without.style(node), "node {node}");
            styled += usize::from(with.style(node).is_some());
        }
        assert!(styled > 20, "{styled} elements styled");
        // And a theme changes what is drawn with.
        let theme = Theme {
            cursor: 0x00AA_0000,
            ..Theme::default()
        };
        with.clear_stylesheets(Origin::Author);
        with.add_stylesheet(&theme_css(&theme), Origin::Author);
        with.update(&chrome.tree, chrome.window);
        assert_eq!(
            with.style(chrome.windows.panes()[0].view)
                .unwrap()
                .caret_color,
            [0xAA, 0, 0, 0xFF]
        );
    }

    #[test]
    fn a_point_maps_to_a_buffer_offset_and_back() {
        let mut view = View::new(1.0);
        let (_, line_h) = cell(&view);
        let cell_w = view.metrics().cell_w;
        let pad = view.pad() as u32;
        let editor = editor_with("first line\nsecond\n\nfourth line here");
        let buffer = editor.main_buffer();
        build(&mut view, &editor, 400, 200);
        let at = |view: &mut View, column: u32, row: u32| {
            let x = pad as f32 + (column as f32 + 0.5) * cell_w;
            let y = (pad + row * line_h) as f32 + line_h as f32 / 2.0;
            view.hit(&editor, x, y)
        };
        assert_eq!(
            at(&mut view, 0, 0),
            Some(Hit::Text {
                node: buffer,
                offset: 0
            })
        );
        assert_eq!(
            at(&mut view, 3, 1),
            Some(Hit::Text {
                node: buffer,
                offset: 14
            })
        );
        // Past the end of a line is the end of the line; an empty line is its start; below
        // the text is the end of the buffer.
        let offset_of = |hit| match hit {
            Some(Hit::Text { offset, .. }) => offset,
            other => panic!("{other:?}"),
        };
        assert_eq!(offset_of(at(&mut view, 30, 1)), 17);
        assert_eq!(offset_of(at(&mut view, 5, 2)), 18);
        assert_eq!(
            offset_of(at(&mut view, 0, 7)),
            editor.buffer(buffer).unwrap().len_chars()
        );

        // And back: the rectangle of an offset is the cell the point was in.
        for (column, row) in [(0, 0), (3, 1), (7, 3)] {
            let offset = offset_of(at(&mut view, column, row));
            let rect = view.text_rect(&editor, buffer, offset).expect("on screen");
            let x = pad as f32 + column as f32 * cell_w;
            assert!((rect.x as f32 - x).abs() <= 1.0, "{rect:?}");
            assert_eq!(rect.y, pad + row * line_h);
            assert_eq!(rect.height, line_h);
            let centre = (
                rect.x as f32 + rect.width as f32 / 2.0,
                rect.y as f32 + rect.height as f32 / 2.0,
            );
            assert_eq!(offset_of(view.hit(&editor, centre.0, centre.1)), offset);
        }
        // The cursor is where the offset of point is.
        let point = editor.buffer(buffer).unwrap().point();
        assert_eq!(view.text_rect(&editor, buffer, point), view.cursor_rect());

        // Points on the chrome land on its elements.
        let echo = view.echo_rect().unwrap();
        let hit = view.hit(&editor, 5.0, echo.y as f32 + 5.0);
        let Some(Hit::Chrome { element }) = hit else {
            panic!("{hit:?}");
        };
        let name = |view: &View, element| {
            let element = view.chrome().element(element).unwrap();
            element.local_name().to_owned()
        };
        assert!(["line", "span", "spacer"].contains(&name(&view, element).as_str()));
        let mode = view.mode_line().unwrap().rect;
        let Some(Hit::Chrome { element }) = view.hit(&editor, 10.0, mode.y as f32 + 2.0) else {
            panic!("not on the mode line");
        };
        // The mode line's padding at the left edge, or a part of it.
        assert!(
            ["modeline", "span", "state"].contains(&name(&view, element).as_str()),
            "{}",
            name(&view, element)
        );
        let modeline = view.chrome.windows.panes()[0].modeline;
        assert_eq!(view.chrome_rect(modeline), Some(mode));
        assert_eq!(view.hit(&editor, 1000.0, 10.0), None);
    }

    #[test]
    fn echo_text_shows_counts_and_pending_operators() {
        let mut editor = evil_editor_with("one two three");
        keys(&mut editor, "2");
        assert_eq!(echo_text(&editor), "2 -");
        keys(&mut editor, "d");
        assert_eq!(echo_text(&editor), "2 d -");
        keys(&mut editor, "i");
        assert_eq!(echo_text(&editor), "2 d i -");
        keys(&mut editor, "w");
        assert_eq!(echo_text(&editor), "");
        keys(&mut editor, "SPC h");
        assert_eq!(echo_text(&editor), "SPC h -");
        keys(&mut editor, "k");
        assert_eq!(echo_text(&editor), "Describe key:");
        keys(&mut editor, "d");
        assert_eq!(echo_text(&editor), "d -");
        keys(&mut editor, "d");
        // The answer is in *Help* (decision 0055); the echo area is clear.
        assert_eq!(echo_text(&editor), "");
        assert!(editor
            .help_text()
            .unwrap()
            .starts_with("d d runs the command evil-delete"));
        keys(&mut editor, "f");
        assert_eq!(echo_text(&editor), "f -");
        keys(&mut editor, "ESC");
        assert_eq!(echo_text(&editor), "");
    }

    // spec: engine/rendering#R38
    #[test]
    fn a_block_is_highlighted_as_a_rectangle() {
        let mut view = View::new(1.0);
        let (cell_w, line_h) = cell(&view);
        let pad = view.pad() as u32;
        let mut editor = evil_editor_with("hello\nab\nworld wide");
        // Columns 1 to 3 of three lines; the short middle line has columns 1 only.
        keys(&mut editor, "l C-v l l j j");
        build(&mut view, &editor, 400, 200);
        let rects = view.selection_rects().to_vec();
        assert_eq!(rects.len(), 3, "{rects:?}");
        for rect in &rects {
            assert!(rect.x.abs_diff(pad + cell_w) <= 1, "{rects:?}");
        }
        assert!(rects[0].width.abs_diff(3 * cell_w) <= 1, "{rects:?}");
        assert!(rects[1].width.abs_diff(cell_w) <= 1, "{rects:?}");
        assert!(rects[2].width.abs_diff(3 * cell_w) <= 1, "{rects:?}");
        assert_eq!(rects[2].y, pad + 2 * line_h);
        // After `$`, to every line's end.
        keys(&mut editor, "$");
        build(&mut view, &editor, 400, 200);
        let rects = view.selection_rects().to_vec();
        assert!(rects[2].width.abs_diff(9 * cell_w) <= 9, "{rects:?}");
        assert!(rects[0].width < rects[2].width, "{rects:?}");
        let position = mode_line_text(&editor).position;
        assert!(position.ends_with("  3x$B"), "{position}");
        keys(&mut editor, "h");
        let position = mode_line_text(&editor).position;
        assert!(position.ends_with("  3x8B"), "{position}");
    }

    // spec: engine/rendering#R38
    #[test]
    fn selection_is_highlighted_line_by_line() {
        let mut view = View::new(1.0);
        let (cell_w, line_h) = cell(&view);
        let pad = view.pad() as u32;
        let mut editor = evil_editor_with("hello\n\nworld wide");
        build(&mut view, &editor, 400, 200);
        assert!(view.selection_rects().is_empty());

        // Characterwise: from the anchor to the character under the cursor, inclusive.
        keys(&mut editor, "l v l l");
        build(&mut view, &editor, 400, 200);
        let rects = view.selection_rects().to_vec();
        assert_eq!(rects.len(), 1);
        assert!(rects[0].x.abs_diff(pad + cell_w) <= 1, "{rects:?}");
        assert!(rects[0].width.abs_diff(3 * cell_w) <= 1, "{rects:?}");
        assert_eq!((rects[0].y, rects[0].height), (pad, line_h));
        // The cursor block is inside the highlight, at its moving end.
        let cursor = view.cursor_rect().unwrap();
        assert!(cursor.x.abs_diff(pad + 3 * cell_w) <= 1, "{cursor:?}");

        // Across lines: the rest of the first line with its line break, the empty line, and
        // the start of the last.
        keys(&mut editor, "j j");
        build(&mut view, &editor, 400, 200);
        let rects = view.selection_rects().to_vec();
        assert_eq!(rects.len(), 3, "{rects:?}");
        assert!(rects[0].width.abs_diff(5 * cell_w) <= 3, "{rects:?}");
        assert_eq!((rects[1].x, rects[1].width), (pad, cell_w));
        assert_eq!(rects[1].y, pad + line_h);
        assert_eq!(rects[2].x, pad);
        assert!(rects[2].width.abs_diff(4 * cell_w) <= 3, "{rects:?}");

        // Linewise: whole lines from the left margin.
        keys(&mut editor, "V");
        build(&mut view, &editor, 400, 200);
        let rects = view.selection_rects().to_vec();
        assert_eq!(rects.len(), 3);
        assert!(rects.iter().all(|r| r.x == pad));
        assert!(rects[2].width >= 10 * cell_w, "{rects:?}");

        keys(&mut editor, "ESC");
        build(&mut view, &editor, 400, 200);
        assert!(view.selection_rects().is_empty());
    }

    /// Emacs's active region is drawn as the selection is (decision 0141): from the mark up
    /// to point, without the character after it, and gone when the mark is deactivated.
    // spec: engine/rendering#R38
    #[test]
    fn the_active_region_is_highlighted_without_evil() {
        let mut view = View::new(1.0);
        let (cell_w, line_h) = cell(&view);
        let pad = view.pad() as u32;
        let mut editor = editor_with("hello world");
        keys(&mut editor, "C-a C-f C-SPC M-f");
        build(&mut view, &editor, 400, 200);
        let rects = view.selection_rects().to_vec();
        assert_eq!(rects.len(), 1, "{rects:?}");
        assert!(rects[0].x.abs_diff(pad + cell_w) <= 1, "{rects:?}");
        assert!(rects[0].width.abs_diff(4 * cell_w) <= 3, "{rects:?}");
        assert_eq!((rects[0].y, rects[0].height), (pad, line_h));
        keys(&mut editor, "C-g");
        build(&mut view, &editor, 400, 200);
        assert!(view.selection_rects().is_empty());
    }

    // spec: engine/rendering#R38
    #[test]
    fn selection_highlight_follows_vertical_scrolling() {
        let mut view = View::new(1.0);
        let text: String = (0..100).map(|i| format!("line {i}\n")).collect();
        let mut editor = evil_editor_with(&text);
        keys(&mut editor, "5 0 G V j");
        build(&mut view, &editor, 300, 120);
        assert!(view.top_line() > 0);
        let rects = view.selection_rects().to_vec();
        assert_eq!(rects.len(), 2, "{rects:?}");
        let cursor = view.cursor_rect().unwrap();
        assert_eq!(rects[1].y, cursor.y);
        assert_eq!(rects[0].y + rects[0].height, rects[1].y);
        // Multi-byte text before and inside the selection.
        let mut editor = evil_editor_with("日本語 naïve\nλx");
        keys(&mut editor, "w v e");
        build(&mut view, &editor, 300, 120);
        let (cell_w, _) = cell(&view);
        let rects = view.selection_rects().to_vec();
        assert_eq!(rects.len(), 1);
        assert!(rects[0].width.abs_diff(5 * cell_w) <= 3, "{rects:?}");
    }

    #[test]
    fn scroll_requests_move_the_view_with_the_cursor() {
        let mut view = View::new(1.0);
        let text: String = (0..200).map(|i| format!("line {i}\n")).collect();
        let mut editor = evil_editor_with(&text);
        build(&mut view, &editor, 300, 120);
        let rows = view.visible_rows();
        assert!(rows >= 3, "{rows}");
        // The frame found out how many lines the window shows; the editor is told, as the
        // engine tells it after every frame.
        let window = editor.selected_window();
        let sizes = view.take_window_sizes();
        assert_eq!(sizes.len(), 1);
        assert_eq!((sizes[0].0, sizes[0].1), (window, rows));
        editor
            .set_window_size(window, sizes[0].1, sizes[0].2)
            .unwrap();
        build(&mut view, &editor, 300, 120);
        assert!(view.take_window_sizes().is_empty(), "told once");
        let cursor_row = |view: &View| view.cursor_rect().unwrap().y;
        let top_row = cursor_row(&view);

        // One line down: the cursor moves a line and so does the view, so the cursor stays
        // on the same screen row. The first line is the editor's; the view draws from it.
        keys(&mut editor, "<next>");
        build(&mut view, &editor, 300, 120);
        assert_eq!(view.top_line(), 1);
        assert_eq!(editor.window_top_line(window), Some(1));
        assert_eq!(cursor_row(&view), top_row);

        // Half a page down and back up.
        keys(&mut editor, "C-d");
        build(&mut view, &editor, 300, 120);
        assert_eq!(view.top_line(), 1 + rows / 2);
        assert_eq!(cursor_row(&view), top_row);
        keys(&mut editor, "C-u <prior>");
        build(&mut view, &editor, 300, 120);
        assert_eq!(view.top_line(), 0);
        assert_eq!(cursor_row(&view), top_row);

        // A scroll past either end stops there.
        editor.request_scroll(-50);
        build(&mut view, &editor, 300, 120);
        assert_eq!(view.top_line(), 0);
        editor.request_scroll(i64::MAX);
        editor.request_scroll(i64::MAX);
        build(&mut view, &editor, 300, 120);
        assert!(view.cursor_rect().is_some());
        assert_eq!(view.top_line(), 0, "the view still follows the cursor");
    }

    // spec: engine/rendering#R11
    #[test]
    fn zero_and_tiny_frames_do_not_panic() {
        let editor = editor_with("some text\nand more\n日本語 e\u{301}\t|");
        for scale in [1.0, 2.0] {
            let mut view = View::new(scale);
            for (width, height) in [(0, 0), (0, 10), (10, 0), (1, 1), (2, 3), (7, 5), (3, 200)] {
                build(&mut view, &editor, width, height);
            }
        }
    }

    #[test]
    fn non_ascii_and_control_characters_do_not_panic() {
        let text =
            "naïve café ∀x∈S λ→ 日本語 한국어 🙂👩‍👩‍👧 e\u{301}\u{200b} \u{7}\u{1b} \u{feff} \u{202e}שלום";
        let mut editor = editor_with(text);
        let mut view = View::new(1.0);
        // Build with point on every character in turn.
        for _ in 0..=text.chars().count() {
            build(&mut view, &editor, 240, 80);
            assert!(view.cursor_rect().is_some());
            editor.handle_key(KeyChord::ctrl('b'));
        }
    }

    // spec: engine/rendering#R39
    #[test]
    fn long_lines_scroll_horizontally_to_keep_the_cursor_visible() {
        let mut view = View::new(1.0);
        let pad = view.pad() as u32;
        let mut editor = editor_with(&"x".repeat(500));
        build(&mut view, &editor, 200, 80);
        let cursor = view.cursor_rect().expect("cursor visible");
        assert!(cursor.x + cursor.width <= 200 - pad + 1, "{cursor:?}");
        assert!(view.scroll_x() > 0.0);

        for _ in 0..500 {
            editor.handle_key(KeyChord::ctrl('b'));
        }
        build(&mut view, &editor, 200, 80);
        assert_eq!(view.scroll_x(), 0.0);
        assert_eq!(view.cursor_rect().unwrap().x, pad);
    }

    // spec: engine/rendering#R17
    #[test]
    fn many_lines_scroll_vertically_to_keep_the_cursor_visible() {
        let mut view = View::new(1.0);
        let pad = view.pad() as u32;
        let text: String = (0..200).map(|i| format!("line {i}\n")).collect();
        let mut editor = editor_with(&text);
        build(&mut view, &editor, 200, 120);
        let cursor = view.cursor_rect().expect("cursor visible");
        let echo = view.echo_rect().unwrap();
        assert!(cursor.y + cursor.height <= echo.y, "{cursor:?} {echo:?}");
        assert!(view.top_line() > 0);

        // Undo everything: point returns to the top and the view follows.
        while editor.undo() {}
        build(&mut view, &editor, 200, 120);
        assert_eq!(view.top_line(), 0);
        assert_eq!(view.cursor_rect().unwrap().y, pad);
    }

    // spec: engine/rendering#R8
    #[test]
    fn a_keystroke_shapes_only_the_line_it_changes() {
        let mut view = View::new(1.0);
        let text: String = (0..30).map(|i| format!("line number {i}\n")).collect();
        // The window's size is known to the editor before anything is typed, as in a
        // session: the first frame comes first.
        let mut editor = edom_example_config::editor();
        sized(&mut view, &mut editor, 400, 800);
        view.take_shaped();
        type_text(&mut editor, &text);
        type_text(&mut editor, "last");
        build(&mut view, &editor, 400, 800);
        assert!(view.take_shaped() >= 30);

        // Same state again: nothing to shape.
        build(&mut view, &editor, 400, 800);
        assert_eq!(view.take_shaped(), 0);

        // One more character: only the edited line is shaped.
        editor.handle_key(KeyChord::char('!'));
        build(&mut view, &editor, 400, 800);
        assert_eq!(view.take_shaped(), 1);

        // Moving the cursor shapes nothing.
        editor.handle_key(KeyChord::ctrl('b'));
        build(&mut view, &editor, 400, 800);
        assert_eq!(view.take_shaped(), 0);
    }

    // spec: engine/rendering#R9
    #[test]
    fn only_visible_lines_are_shaped() {
        let mut view = View::new(1.0);
        let text: String = (0..500).map(|i| format!("line {i}\n")).collect();
        let editor = editor_with(&text);
        build(&mut view, &editor, 400, 200);
        let rows = (200.0 / view.metrics().line_h) as u64;
        let shaped = view.take_shaped();
        // The first frame also shapes what the mode line is made of.
        assert!(shaped <= rows + 1, "{shaped} lines shaped for {rows} rows");
    }
}
