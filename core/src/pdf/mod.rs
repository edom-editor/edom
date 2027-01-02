//! PDF buffers: a document shown by the host's PDF view (PDFKit on macOS), with a cursor
//! and a selection of edom's over its text (`docs/design/decisions/webview.md`, WV-0054).
//!
//! A PDF buffer is read-only. Its document is a file: one the owner opened (`find-file`,
//! dired, bookmarks, anything that visits a path ending in `.pdf`), or one a web page
//! navigated to, which the host downloaded with the page's cookies into a private
//! temporary file ([`Editor::pdf_arrived`]); that file goes when the buffer does.
//!
//! The core does not know what a PDF view is. As with web pages it talks to the host in
//! two queues:
//!
//! - [`PdfCommand`]s the host takes with [`Editor::take_pdf_commands`]: open a file in a
//!   view, show the cursor, the selection and the matches, scroll, zoom, close.
//! - [`PdfEvent`]s the host reports with [`Editor::pdf_event`]: the page count and outline,
//!   each page's text with the box of every character ([`PdfPageText`]), what is in view,
//!   clicks.
//!
//! The motions, the selection, copying and search work on that text in the core
//! ([`text::PdfText`]), so they are tested without a window. The buffer's own text is the
//! document's text, page after page, for a window that shows the buffer without the view
//! and for a host without one.
//!
//! **The hook point for a PDF that arrives from the web** ([`Editor::on_next_pdf`]): a
//! one-shot hook on a page buffer is given the [`PdfArrival`] (the page, the URL, the
//! downloaded file and the page's profile) before the PDF buffer is made, and says
//! whether the PDF is still to be shown.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use edom_protocol::{BufferId, Effect, Value, WireError};

use crate::command::Command;
use crate::command::Invocation;
use crate::editor::Editor;
use crate::evil::EvilState;
use crate::here;
use crate::minibuffer::{AfterPrompt, Candidate, Prompt, PromptAction, BAD_INPUT};

mod reload;
mod sync;
pub mod synctex;
pub mod text;

pub use reload::{
    PDF_RELOAD_INTERVAL, PDF_RELOAD_QUIET_NS, PDF_RELOAD_READ_MAX, PDF_RELOAD_SETTLE_NS,
};
pub use synctex::{SyncSource, SyncSpot};
use text::Cell;
pub use text::{
    PdfLink, PdfLinkTarget, PdfOutlineItem, PdfPageText, PdfPos, PdfRange, PdfRect, PdfText,
    PdfViewport, PdfVisual,
};

/// The context layer of a PDF buffer, in every input state.
pub const PDF_LAYER: &str = "pdf";
/// The PDF layer of evil's normal state.
pub const PDF_NORMAL_LAYER: &str = "pdf/normal";
/// The PDF layer of evil's visual state.
pub const PDF_VISUAL_LAYER: &str = "pdf/visual";
/// The PDF layer when evil is off.
pub const PDF_EMACS_LAYER: &str = "pdf/emacs";
/// Error kind of a PDF command used outside a PDF buffer, or of a PDF that cannot be read.
pub const PDF_ERROR: &str = "pdf-error";
/// The most PDF buffers made from one page's PDFs alive at once (spec/web/pdf.md#R112).
pub const PDFS_PER_PAGE: usize = 8;

/// The zoom steps, in percent.
const ZOOM_STEPS: [u32; 14] = [
    25, 33, 50, 67, 80, 90, 100, 110, 125, 150, 175, 200, 300, 400,
];
/// Lines a screen is taken to have before the host has said what is in view.
const SCREEN_LINES: usize = 40;
/// At most this many matches of a search are highlighted.
const MATCHES_MAX: usize = 2000;

/// How much of the view's height `j` and `k` scroll an image by.
const IMAGE_LINE_SCREENS: f64 = 0.1;

/// Whether `path` names a PDF by its extension.
pub fn is_pdf_path(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
}

/// The extensions of the image formats macOS decodes (WV-0077). SVG is not among them: it
/// is text, and opens as text.
const IMAGE_EXTENSIONS: &[&str] = &[
    "png", "apng", "jpg", "jpeg", "jpe", "jfif", "gif", "webp", "heic", "heif", "avif", "tif",
    "tiff", "bmp", "ico", "icns", "jp2", "j2k", "jxl", "tga", "psd",
];

/// Whether `path` names an image by its extension. An image is shown by a PDF buffer, as a
/// document of one page without text (WV-0077).
pub fn is_image_path(path: &Path) -> bool {
    path.extension().is_some_and(|ext| {
        IMAGE_EXTENSIONS
            .iter()
            .any(|known| ext.eq_ignore_ascii_case(known))
    })
}

/// What a PDF buffer's document is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PdfSource {
    /// A file of the owner's.
    File(PathBuf),
    /// A file the host downloaded for a web page: private, temporary, removed with the
    /// buffer.
    Download {
        url: String,
        path: PathBuf,
        /// The page buffer the PDF was navigated to from, which back returns to.
        page: Option<BufferId>,
        profile: String,
    },
}

impl PdfSource {
    /// Whether the document is an image file of the owner's. A download is always a PDF.
    pub(crate) fn is_image(&self) -> bool {
        matches!(self, PdfSource::File(path) if is_image_path(path))
    }

    pub fn path(&self) -> &Path {
        match self {
            PdfSource::File(path) | PdfSource::Download { path, .. } => path,
        }
    }
}

/// A PDF that a web page navigated to, downloaded ([`Editor::on_next_pdf`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfArrival {
    /// The page buffer whose navigation it was.
    pub page: BufferId,
    pub url: String,
    /// The downloaded file: private to this user (0600), removed when the PDF buffer is
    /// killed, or by the host if no buffer is made. A hook that keeps the PDF copies it.
    pub path: PathBuf,
    /// The profile of the page ([`crate::WEB_PROFILES`]).
    pub profile: String,
}

/// What a hook on an arriving PDF wants done with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PdfArrivalOutcome {
    /// Show it in a PDF buffer, as without the hook.
    Show,
    /// The hook took it; show nothing. The downloaded file is removed.
    Taken,
}

type PdfHook = Box<dyn FnOnce(&mut Editor, &PdfArrival) -> PdfArrivalOutcome + Send + Sync>;

/// Where the host is to scroll the view to with a [`PdfCommand::Show`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PdfReveal {
    /// Leave the view where it is.
    Nothing,
    /// Scroll as little as makes the cursor seen.
    Cursor,
    /// Put this height of this page at the top of the view (the page's top without one).
    Page { page: usize, y: Option<f32> },
}

/// Colours of the view: the theme's, as `0xRRGGBB`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PdfStyle {
    /// Show pages inverted, with hues kept, as pdf-tools' midnight mode does.
    pub midnight: bool,
    pub cursor: u32,
    pub selection: u32,
    pub matched: u32,
    pub background: u32,
}

/// What the editor asks of the host's PDF views. Taken with [`Editor::take_pdf_commands`].
#[derive(Debug, Clone, PartialEq)]
pub enum PdfCommand {
    /// Make a view for `buffer` showing the PDF file at `path`, and report its pages.
    Open {
        buffer: BufferId,
        path: PathBuf,
    },
    /// The buffer is gone: destroy its view, and remove `delete`, a downloaded file.
    Close {
        buffer: BufferId,
        delete: Option<PathBuf>,
    },
    /// Show the cursor at a character (none before the text has arrived), the selection,
    /// and the matches of the search, and scroll as `reveal` says.
    Show {
        buffer: BufferId,
        cursor: Option<PdfPos>,
        selection: Vec<PdfRange>,
        matches: Vec<PdfRange>,
        reveal: PdfReveal,
    },
    /// Scroll by `screens` of the view's height (negative: up).
    Scroll {
        buffer: BufferId,
        screens: f64,
    },
    /// Show pages at `percent` of their size, or as wide as the view (`None`).
    Zoom {
        buffer: BufferId,
        percent: Option<u32>,
    },
    /// Pages one after another (continuous) or one at a time.
    Layout {
        buffer: BufferId,
        continuous: bool,
    },
    Style {
        buffer: BufferId,
        style: PdfStyle,
    },
    /// The file at `path` was rewritten: show the new document in the view in place of the
    /// old, on the same page, at the same place and zoom, and report it as `Opened` and its
    /// pages again (R122). If the new file cannot be read, keep showing the old document
    /// and report `Failed`.
    Reload {
        buffer: BufferId,
        path: PathBuf,
    },
}

/// What a host reports about the view of a PDF buffer ([`Editor::pdf_event`]).
#[derive(Debug, Clone, PartialEq)]
pub enum PdfEvent {
    /// The document is open: its pages (their text follows, one [`PdfEvent::Page`] each),
    /// its outline and its title.
    Opened {
        pages: usize,
        outline: Vec<PdfOutlineItem>,
        title: Option<String>,
    },
    Page {
        index: usize,
        text: PdfPageText,
    },
    /// The file is no PDF the host can read.
    Failed {
        message: String,
    },
    /// What is in view, after scrolling or zooming.
    Viewport(PdfViewport),
    /// The size the view shows pages at, in percent (it changes when fitting to width).
    Scale(u32),
    /// A click on the page at this point: the cursor goes there.
    Click {
        page: usize,
        x: f32,
        y: f32,
    },
    /// Text was selected with the mouse, from `start` to `end` (both in): the selection
    /// becomes edom's, in visual state.
    Selected {
        start: PdfPos,
        end: PdfPos,
    },
    /// A click on a link to outside the document. Links inside it the view follows itself.
    Link {
        url: String,
    },
    /// A click with the Command key held on the page at this point: the cursor goes there,
    /// and the source line that made it is visited (SyncTeX's backward search, R125).
    SyncClick {
        page: usize,
        x: f32,
        y: f32,
    },
}

#[derive(Debug)]
struct PdfDoc {
    source: PdfSource,
    text: PdfText,
    /// The host has opened the document.
    opened: bool,
    failed: Option<String>,
    title: Option<String>,
    outline: Vec<PdfOutlineItem>,
    cursor: PdfPos,
    /// Where `j` and `k` keep the cursor across.
    goal_x: Option<f32>,
    /// The fixed end of the selection, and how it selects. Only while the buffer is in
    /// visual state (with evil), or until it is copied (without).
    visual: Option<(PdfPos, PdfVisual)>,
    matches: Vec<PdfRange>,
    viewport: Option<PdfViewport>,
    /// The page buffer whose page sent this PDF, for the bound on them (R112).
    from_page: Option<BufferId>,
    /// `None`: as wide as the view.
    zoom: Option<u32>,
    /// What the view said it shows pages at.
    scale: Option<u32>,
    /// The owner asked for the view's width: an image is then enlarged to it (R129).
    fit_asked: bool,
    continuous: bool,
    /// What [`PdfCommand::Show`] is to reveal when it is next sent.
    reveal: PdfReveal,
    style: Option<PdfStyle>,
    /// The file as the view last read it (a `File` source): what a change is seen against
    /// (R121).
    disk: Option<reload::PdfStamp>,
    /// The file changed while the view was still opening it: reload once it is open.
    reload_wanted: bool,
    /// Reloads asked of the host and not answered yet (R122).
    reloading: u32,
    /// Where the cursor was when the document was reloaded: put back once its page of the
    /// new document has arrived.
    reload_cursor: Option<PdfPos>,
    /// A forward search's place, shown once its page has arrived (R126).
    pending_spot: Option<SyncSpot>,
    /// Which SyncTeX search is the latest: what an earlier one finds is dropped.
    sync_serial: u64,
}

/// The editor's PDF buffers.
#[derive(Default)]
pub(crate) struct Pdfs {
    docs: HashMap<BufferId, PdfDoc>,
    commands: Vec<PdfCommand>,
    /// Buffers whose view is to be shown again ([`PdfCommand::Show`]).
    dirty: HashSet<BufferId>,
    /// One-shot hooks for the next PDF of a page buffer.
    hooks: Vec<(BufferId, PdfHook)>,
    last_search: Option<(String, bool)>,
    /// `None`: midnight mode follows the theme (on with a dark one).
    midnight: Option<bool>,
    /// The watcher of the PDFs that follow their file (R121).
    reload: reload::PdfReload,
    /// The watcher's list is to be handed over again.
    reload_dirty: bool,
    /// What the SyncTeX searches' threads found.
    sync: sync::SyncInbox,
    /// The PDF buffer and place last Command-clicked (R125).
    last_sync_click: Option<(BufferId, usize, f32, f32)>,
}

impl std::fmt::Debug for Pdfs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pdfs")
            .field("docs", &self.docs)
            .field("commands", &self.commands)
            .field("hooks", &self.hooks.len())
            .finish_non_exhaustive()
    }
}

/// The most characters of an outline's or the document's title kept (R80).
const TITLE_SHOWN: usize = 200;

/// The most characters of text a PDF chose (a link, a path, the host's message) shown in
/// the echo area or a question (R99).
const SHOWN_MAX: usize = 2000;

/// The longest PDF search pattern, in characters (R83).
pub const SEARCH_MAX: usize = 1000;

fn pdf_error(message: impl Into<String>) -> WireError {
    WireError::new(PDF_ERROR, message)
}

/// What a PDF buffer reports of itself ([`Editor::pdf_info`]).
#[derive(Debug, Clone, PartialEq)]
pub struct PdfInfo {
    pub source: PdfSource,
    pub pages: usize,
    /// Pages whose text has arrived.
    pub pages_arrived: usize,
    /// The page shown at the top of the view (or the cursor's), from 0.
    pub page: usize,
    pub cursor: PdfPos,
    /// The selection's text, in visual state.
    pub selection: Option<String>,
    pub zoom: Option<u32>,
    pub scale: Option<u32>,
    pub continuous: bool,
    pub opened: bool,
    pub failed: Option<String>,
    pub matches: usize,
    /// A forward search's place waits for its page (or for a reload) to arrive (R126).
    pub sync_pending: bool,
    /// Reloads asked of the view and not answered yet (R122).
    pub reloading: u32,
}

impl Editor {
    // ----- the buffers ---------------------------------------------------------------------

    /// Whether `buffer` is a PDF buffer.
    pub fn is_pdf(&self, buffer: BufferId) -> bool {
        self.pdf.docs.contains_key(&buffer)
    }

    /// The PDF buffers, in order of their ids.
    pub fn pdf_buffers(&self) -> Vec<BufferId> {
        let mut buffers: Vec<BufferId> = self.pdf.docs.keys().copied().collect();
        buffers.sort_unstable();
        buffers
    }

    /// The buffers a host shows in a native view of its own: web pages and PDFs.
    pub fn native_surfaces(&self) -> Vec<BufferId> {
        let mut all = self.web_pages();
        all.extend(self.pdf.docs.keys().copied());
        all.sort_unstable();
        all
    }

    /// Where a PDF buffer is and what it shows.
    pub fn pdf_info(&self, buffer: BufferId) -> Option<PdfInfo> {
        let doc = self.pdf.docs.get(&buffer)?;
        let selection = self
            .pdf_selection(buffer)
            .map(|ranges| doc.text.text_of(&ranges));
        Some(PdfInfo {
            source: doc.source.clone(),
            pages: doc.text.page_count(),
            pages_arrived: doc.text.pages_arrived(),
            page: doc.viewport.map_or(doc.cursor.page, |view| view.top_page),
            cursor: doc.cursor,
            selection,
            zoom: doc.zoom,
            scale: doc.scale,
            continuous: doc.continuous,
            opened: doc.opened,
            failed: doc.failed.clone(),
            matches: doc.matches.len(),
            sync_pending: doc.pending_spot.is_some(),
            reloading: doc.reloading,
        })
    }

    /// The character under the cursor of a PDF buffer.
    pub fn pdf_cursor_char(&self, buffer: BufferId) -> Option<char> {
        let doc = self.pdf.docs.get(&buffer)?;
        doc.text.char_at(doc.cursor)
    }

    /// The mode line's position of a PDF buffer: `12/48`, the page in view and how many.
    pub fn pdf_mode_line(&self, buffer: BufferId) -> Option<String> {
        let info = self.pdf_info(buffer)?;
        if !info.opened {
            return Some(if info.failed.is_some() {
                "unreadable".to_owned()
            } else {
                "opening".to_owned()
            });
        }
        Some(format!("{}/{}", info.page + 1, info.pages))
    }

    /// The zoom of a PDF buffer for the mode line: what the view shows pages at, with
    /// `fit` when it fits them to its width.
    pub fn pdf_zoom_line(&self, buffer: BufferId) -> Option<String> {
        let doc = self.pdf.docs.get(&buffer)?;
        Some(match (doc.zoom, doc.scale) {
            (None, Some(scale)) => format!("fit {scale}%"),
            (None, None) => "fit".to_owned(),
            (Some(zoom), _) => format!("{zoom}%"),
        })
    }

    /// The owner's PDF or image `buffer` shows. A download has none: its file is private,
    /// temporary and removed with the buffer.
    pub(crate) fn pdf_file(&self, buffer: BufferId) -> Option<&Path> {
        match &self.pdf.docs.get(&buffer)?.source {
            PdfSource::File(path) => Some(path),
            PdfSource::Download { .. } => None,
        }
    }

    /// The directory of [`Editor::pdf_file`].
    pub(crate) fn pdf_directory(&self, buffer: BufferId) -> Option<PathBuf> {
        self.pdf_file(buffer)?.parent().map(Path::to_owned)
    }

    /// Whether a PDF buffer shows the file at `path`.
    pub(crate) fn is_pdf_file_open(&self, path: &Path) -> bool {
        self.pdf
            .docs
            .values()
            .any(|doc| doc.source == PdfSource::File(path.to_owned()))
    }

    /// An ex command line in a PDF buffer, if it is one of a PDF's own: a page number goes
    /// to that page, `:w FILE` writes a copy of the PDF.
    pub(crate) fn pdf_ex(&mut self, buffer: BufferId, line: &str) -> Option<Result<(), WireError>> {
        let line = line.trim();
        if let Ok(page) = line.parse::<i64>() {
            return Some(self.pdf_goto_page(buffer, page));
        }
        if line == "$" {
            let pages = self.pdf_info(buffer).map_or(1, |info| info.pages) as i64;
            return Some(self.pdf_goto_page(buffer, pages));
        }
        let (name, arg) = line.split_once(' ').unwrap_or((line, ""));
        let bang = name.ends_with('!');
        let name = name.trim_end_matches('!');
        if matches!(name, "w" | "write" | "sav" | "saveas") {
            let arg = arg.trim();
            if arg.is_empty() {
                return Some(Err(pdf_error(
                    "A PDF is not written to its own file; :w FILE writes a copy",
                )));
            }
            let dir = self.default_directory(buffer);
            let path = self.expand_path(arg, &dir);
            return Some(self.pdf_save_as(buffer, &path, bang));
        }
        None
    }

    /// Open the PDF file at `path` (absolute) in a new PDF buffer of `workspace`, or find
    /// the buffer that shows it. The buffer does not become current.
    pub(crate) fn pdf_visit(
        &mut self,
        workspace: crate::NodeId,
        path: &Path,
    ) -> Result<BufferId, WireError> {
        if let Some((id, _)) = self
            .pdf
            .docs
            .iter()
            .find(|(_, doc)| doc.source == PdfSource::File(path.to_owned()))
        {
            return Ok(*id);
        }
        let shown = self.abbreviate_path(path);
        let disk = match self.broker.files().metadata(path) {
            Ok(meta) if meta.kind == crate::fs::FileKind::File => reload::PdfStamp::of(&meta),
            Ok(_) => return Err(pdf_error(format!("{shown} is not a regular file"))),
            Err(error) => return Err(pdf_error(error.message)),
        };
        let name = path
            .file_name()
            .map_or_else(|| "PDF".to_owned(), |n| n.to_string_lossy().into_owned());
        let id = self.pdf_buffer(workspace, &name, PdfSource::File(path.to_owned()))?;
        if let Some(doc) = self.pdf.docs.get_mut(&id) {
            doc.disk = Some(disk);
        }
        self.pdf.reload_dirty = true;
        // The watcher starts now: a host polls only when something wakes it (R121).
        self.pdf_reload_sync();
        Ok(id)
    }

    fn pdf_buffer(
        &mut self,
        workspace: crate::NodeId,
        name: &str,
        source: PdfSource,
    ) -> Result<BufferId, WireError> {
        let name = self.unique_buffer_name(name);
        let id = self.create_text_node(workspace, &name, "")?;
        self.set_buffer_read_only(id, true)?;
        let mode = if source.is_image() {
            crate::major_mode::IMAGE_MODE
        } else {
            crate::major_mode::PDF_MODE
        };
        self.give_major_mode(id, mode);
        let path = source.path().to_owned();
        self.pdf.docs.insert(
            id,
            PdfDoc {
                source,
                text: PdfText::new(0),
                opened: false,
                failed: None,
                title: None,
                outline: Vec::new(),
                cursor: PdfPos::default(),
                goal_x: None,
                visual: None,
                matches: Vec::new(),
                viewport: None,
                from_page: None,
                zoom: None,
                scale: None,
                fit_asked: false,
                continuous: true,
                reveal: PdfReveal::Nothing,
                style: None,
                disk: None,
                reload_wanted: false,
                reloading: 0,
                reload_cursor: None,
                pending_spot: None,
                sync_serial: 0,
            },
        );
        self.pdf
            .commands
            .push(PdfCommand::Open { buffer: id, path });
        Ok(id)
    }

    /// The buffer is gone.
    pub(crate) fn pdf_forget(&mut self, buffer: BufferId) {
        self.pdf.hooks.retain(|(page, _)| *page != buffer);
        let Some(doc) = self.pdf.docs.remove(&buffer) else {
            return;
        };
        self.pdf.dirty.remove(&buffer);
        self.pdf.reload_dirty = true;
        if self.pdf.last_sync_click.is_some_and(|(b, ..)| b == buffer) {
            self.pdf.last_sync_click = None;
        }
        let delete = match doc.source {
            PdfSource::Download { path, .. } => Some(path),
            PdfSource::File(_) => None,
        };
        self.pdf.commands.push(PdfCommand::Close { buffer, delete });
    }

    // ----- the host ------------------------------------------------------------------------

    /// What the editor has asked of the host's PDF views since the last call, in order.
    pub fn take_pdf_commands(&mut self) -> Vec<PdfCommand> {
        // The colours follow the theme, which may have changed.
        let theme = self.theme();
        let midnight = self.pdf.midnight.unwrap_or_else(|| theme.is_dark());
        let style = PdfStyle {
            midnight,
            cursor: theme.palette.cursor,
            selection: theme.palette.selection,
            matched: theme.palette.match_background,
            background: theme.palette.background,
        };
        for buffer in self.pdf_buffers() {
            let doc = self.pdf.docs.get_mut(&buffer).expect("listed");
            // A picture keeps its colours, whatever the theme (WV-0077).
            let style = PdfStyle {
                midnight: style.midnight && !doc.source.is_image(),
                ..style
            };
            if doc.style != Some(style) {
                doc.style = Some(style);
                self.pdf.commands.push(PdfCommand::Style { buffer, style });
            }
        }
        let mut dirty: Vec<BufferId> = self.pdf.dirty.drain().collect();
        dirty.sort_unstable();
        for buffer in dirty {
            let selection = self.pdf_selection(buffer).unwrap_or_default();
            let Some(doc) = self.pdf.docs.get_mut(&buffer) else {
                continue;
            };
            let cursor = (doc.text.line_count() > 0).then_some(doc.cursor);
            let reveal = std::mem::replace(&mut doc.reveal, PdfReveal::Nothing);
            self.pdf.commands.push(PdfCommand::Show {
                buffer,
                cursor,
                selection,
                matches: doc.matches.clone(),
                reveal,
            });
        }
        std::mem::take(&mut self.pdf.commands)
    }

    /// Report what the view of PDF buffer `buffer` did.
    pub fn pdf_event(&mut self, buffer: BufferId, event: PdfEvent) {
        let current = self.current_buffer() == buffer;
        let Some(doc) = self.pdf.docs.get_mut(&buffer) else {
            return;
        };
        // See spec/web/pdf#R77.
        // See spec/web/pdf#R85.
        // Only the host's first answer to `Open` counts; no page is taken before `Opened`
        // or after `Failed`.
        let settled = doc.opened || doc.failed.is_some();
        match &event {
            // The answer to a reload (R122).
            PdfEvent::Opened { .. } | PdfEvent::Failed { .. } if doc.reloading > 0 => {}
            PdfEvent::Opened { .. } | PdfEvent::Failed { .. } if settled => return,
            // While a reload is unanswered, pages are the old document's.
            PdfEvent::Page { .. } if !doc.opened || doc.reloading > 0 => return,
            _ => {}
        }
        match event {
            PdfEvent::Opened { .. } | PdfEvent::Failed { .. } if doc.reloading > 1 => {
                // A newer reload is coming; this answer is for a file already rewritten.
                doc.reloading -= 1;
            }
            PdfEvent::Failed { message } if doc.reloading > 0 => {
                // The view keeps showing the document it had (R122).
                doc.reloading -= 1;
                let message = crate::unicode::shown_name(&message, SHOWN_MAX);
                if current {
                    self.set_message(format!("Cannot reload the PDF: {message}"));
                }
            }
            PdfEvent::Opened {
                pages,
                mut outline,
                title,
            } if doc.reloading > 0 => {
                // The new document, in the view in place of the old: the cursor goes back
                // where it was once its page has arrived; the selection and the matches,
                // which were the old text's, go (R122).
                doc.reloading -= 1;
                doc.reload_cursor = Some(doc.cursor);
                doc.text = PdfText::new(pages);
                for item in &mut outline {
                    item.title = crate::unicode::shown_name(&item.title, TITLE_SHOWN);
                }
                doc.outline = outline;
                doc.title = title
                    .map(|title| crate::unicode::shown_name(&title, TITLE_SHOWN))
                    .filter(|title| !title.is_empty());
                doc.matches.clear();
                doc.goal_x = None;
                doc.sync_serial += 1;
                let selecting = doc.visual.take().is_some();
                self.pdf.dirty.insert(buffer);
                if selecting && current && self.evil_state().is_some_and(|s| s.is_visual()) {
                    self.evil_set_state(EvilState::Normal);
                }
            }
            PdfEvent::Opened {
                pages,
                mut outline,
                title,
            } => {
                doc.opened = true;
                doc.text = PdfText::new(pages);
                // Titles the PDF chooses, cleaned before they are kept: imenu's candidates
                // and the mode line never carry a bidirectional control or a line feed
                // (R80).
                for item in &mut outline {
                    item.title = crate::unicode::shown_name(&item.title, TITLE_SHOWN);
                }
                doc.outline = outline;
                doc.title = title
                    .map(|title| crate::unicode::shown_name(&title, TITLE_SHOWN))
                    .filter(|title| !title.is_empty());
                self.pdf.dirty.insert(buffer);
                // The file changed while it was being opened (R121).
                if std::mem::take(&mut doc.reload_wanted) {
                    if let PdfSource::File(path) = &doc.source {
                        doc.reloading += 1;
                        let path = path.clone();
                        self.pdf.commands.push(PdfCommand::Reload { buffer, path });
                    }
                }
            }
            PdfEvent::Page { index, text } => {
                let first = doc.text.line_count() == 0;
                doc.text.set_page(index, text);
                if let Some(was) = doc.reload_cursor {
                    // After a reload: the cursor where it was, once its page is here.
                    let complete = doc.text.pages_arrived() == doc.text.page_count();
                    if doc.text.has_page(was.page) || complete {
                        if let Some(cell) = doc.text.cell_of(was) {
                            doc.cursor = doc.text.pos_of(cell);
                        }
                        doc.reload_cursor = None;
                    }
                } else if first {
                    if let Some(cell) = doc.text.start(None) {
                        doc.cursor = doc.text.pos_of(cell);
                    }
                } else if let Some(cell) = doc.text.cell_of(doc.cursor) {
                    doc.cursor = doc.text.pos_of(cell);
                }
                // A forward search's place, once its page is here (R126).
                if let Some(spot) = doc.pending_spot {
                    if doc.reload_cursor.is_none() && doc.text.has_page(spot.page) {
                        doc.pending_spot = None;
                        sync::show_spot(doc, spot);
                    }
                }
                self.pdf.dirty.insert(buffer);
                if doc.text.pages_arrived() == doc.text.page_count() {
                    self.pdf_fill_text(buffer);
                }
            }
            PdfEvent::Failed { message } => {
                // The host's words, which may quote the PDF: cleaned (R99).
                let message = crate::unicode::shown_name(&message, SHOWN_MAX);
                doc.failed = Some(message.clone());
                let what = if doc.source.is_image() {
                    "image"
                } else {
                    "PDF"
                };
                if current {
                    self.set_message(format!("Cannot show the {what}: {message}"));
                }
            }
            PdfEvent::Viewport(view) => {
                doc.viewport = Some(view);
                // Scrolling the view takes the cursor along, as scrolling a window takes
                // point: it stays in view (but not in visual state, where the selection
                // would grow by itself, nor while a reload puts it back).
                if doc.visual.is_none() && doc.reload_cursor.is_none() {
                    if let (Some(cell), Some((first, last))) =
                        (doc.text.cell_of(doc.cursor), doc.text.visible_lines(&view))
                    {
                        let moved = if cell.line < first {
                            Some(doc.text.line_cell(first))
                        } else if cell.line > last {
                            Some(doc.text.line_cell(last))
                        } else {
                            None
                        };
                        if let Some(moved) = moved {
                            doc.cursor = doc.text.pos_of(moved);
                            doc.goal_x = None;
                            self.pdf.dirty.insert(buffer);
                        }
                    }
                }
            }
            PdfEvent::Scale(percent) => {
                doc.scale = Some(percent);
                // An image smaller than the view is shown at its size, not blown up.
                if doc.source.is_image() && doc.zoom.is_none() && !doc.fit_asked && percent > 100 {
                    doc.zoom = Some(100);
                    self.pdf.commands.push(PdfCommand::Zoom {
                        buffer,
                        percent: Some(100),
                    });
                }
            }
            PdfEvent::SyncClick { page, x, y } => {
                // As a click, then the source line of the place (R125).
                self.pdf_event(buffer, PdfEvent::Click { page, x, y });
                self.pdf.last_sync_click = Some((buffer, page, x, y));
                let _ =
                    self.run_command_with_args("pdf-sync-backward-search-mouse", None, Vec::new());
            }
            PdfEvent::Click { page, x, y } => {
                if let Some(pos) = doc.text.pos_at_point(page, x, y) {
                    doc.cursor = pos;
                    doc.goal_x = None;
                    self.pdf.dirty.insert(buffer);
                }
                if current
                    && matches!(
                        self.evil_state(),
                        Some(EvilState::Visual { .. }) | Some(EvilState::VisualBlock)
                    )
                {
                    self.evil_set_state(EvilState::Normal);
                }
                if let Some(doc) = self.pdf.docs.get_mut(&buffer) {
                    doc.visual = None;
                }
            }
            PdfEvent::Selected { start, end } => {
                doc.visual = Some((start, PdfVisual::Char));
                doc.cursor = end;
                doc.goal_x = None;
                self.pdf.dirty.insert(buffer);
                if current && self.evil_enabled() {
                    self.evil_cancel_pending();
                    self.evil_set_state(EvilState::Visual { linewise: false });
                }
            }
            PdfEvent::Link { url } => {
                // Checked as `RET` on the link is: against the text under the first link to
                // that URL, from the page in view (spec/web/pdf.md#R114).
                let from = doc.viewport.map_or(doc.cursor.page, |view| view.top_page);
                let text = doc.text.link_text_for_url(&url, from);
                if let Err(error) = self.pdf_follow_url(buffer, &url, text.as_deref()) {
                    self.set_message(error.message);
                }
            }
        }
    }

    /// The buffer's text is the document's: every page, a form feed between pages.
    fn pdf_fill_text(&mut self, buffer: BufferId) {
        let Some(doc) = self.pdf.docs.get(&buffer) else {
            return;
        };
        let mut out = String::new();
        for page in 0..doc.text.page_count() {
            if page > 0 {
                out.push_str("\n\u{c}\n");
            }
            let lines: Vec<String> = doc
                .text
                .lines()
                .iter()
                .filter(|line| line.page == page)
                .map(|line| doc.text.slice(page, line.start, line.end))
                .collect();
            out.push_str(&lines.join("\n"));
        }
        if let Some(leaf) = self.tree.buffer_mut(buffer) {
            leaf.replace_rope(ropey::Rope::from_str(&out));
        }
        self.tree.note_text(buffer);
    }

    // ----- PDFs from the web ---------------------------------------------------------------

    /// Have `hook` see the next PDF that web page `page` navigates to, once, before it is
    /// shown: for capturing it (as a helia entry's PDF, say). The hook says whether the PDF
    /// is still to be shown. A later hook for the same page replaces an earlier one; killing
    /// the page drops it.
    pub fn on_next_pdf(
        &mut self,
        page: BufferId,
        hook: impl FnOnce(&mut Editor, &PdfArrival) -> PdfArrivalOutcome + Send + Sync + 'static,
    ) {
        self.pdf.hooks.retain(|(at, _)| *at != page);
        self.pdf.hooks.push((page, Box::new(hook)));
    }

    /// Whether a hook waits for the next PDF of `page`.
    pub fn pdf_hook_waiting(&self, page: BufferId) -> bool {
        self.pdf.hooks.iter().any(|(at, _)| *at == page)
    }

    /// The host downloaded a PDF that web page `page` navigated to (its main frame's
    /// response was a PDF) into the private file `path`. The page stays where it was. A
    /// hook of [`Editor::on_next_pdf`] sees it first; then a PDF buffer shows it in place
    /// of the page, in every window that showed the page, and back (`C-o`) returns to the
    /// page. A page that had shown nothing (the PDF was its first navigation) is killed.
    /// Returns the PDF buffer, or `None` if no buffer was made (and the host is told to
    /// remove the file).
    pub fn pdf_arrived(&mut self, page: BufferId, url: &str, path: PathBuf) -> Option<BufferId> {
        // See spec/web/pdf#R90.
        // A page that went meanwhile has no profile to give the PDF: its file is removed
        // and no buffer made, so a private page's PDF never opens as the default
        // profile's.
        if !self.is_web_page(page) {
            self.pdf.hooks.retain(|(at, _)| *at != page);
            self.pdf.commands.push(PdfCommand::Close {
                buffer: 0,
                delete: Some(path),
            });
            return None;
        }
        // At most PDFS_PER_PAGE buffers from one page's PDFs are alive at once: a page no
        // window shows can send its main frame to PDF after PDF (spec/web/pdf.md#R112).
        let alive = self
            .pdf
            .docs
            .values()
            .filter(|doc| doc.from_page == Some(page))
            .count();
        if alive >= PDFS_PER_PAGE {
            let name = self.buffer_name(page).unwrap_or("").to_owned();
            self.set_message(format!("Too many PDFs from {name}"));
            self.pdf.commands.push(PdfCommand::Close {
                buffer: 0,
                delete: Some(path),
            });
            return None;
        }
        let profile = self.web_profile(page).to_owned();
        let arrival = PdfArrival {
            page,
            url: url.to_owned(),
            path: path.clone(),
            profile: profile.clone(),
        };
        if let Some(n) = self.pdf.hooks.iter().position(|(at, _)| *at == page) {
            let (_, hook) = self.pdf.hooks.remove(n);
            if hook(self, &arrival) == PdfArrivalOutcome::Taken {
                self.pdf.commands.push(PdfCommand::Close {
                    buffer: 0,
                    delete: Some(path),
                });
                return None;
            }
        }
        let workspace = self.buffer_workspace(page).unwrap_or(self.workspace);
        let name = url::Url::parse(url)
            .ok()
            .and_then(|url| {
                url.path_segments()?
                    .rev()
                    .find(|segment| !segment.is_empty())
                    .map(percent_decode)
            })
            // A name a page chooses is cleaned as a title is (SEC-0101).
            .map(|name| crate::unicode::shown_name(&name, 200))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "document.pdf".to_owned());
        let empty = self.page(page).is_none_or(|p| p.history().is_empty());
        let source = PdfSource::Download {
            url: url.to_owned(),
            path: path.clone(),
            page: (!empty).then_some(page),
            profile,
        };
        let buffer = match self.pdf_buffer(workspace, &name, source) {
            Ok(buffer) => buffer,
            Err(error) => {
                self.set_message(error.message);
                self.pdf.commands.push(PdfCommand::Close {
                    buffer: 0,
                    delete: Some(path),
                });
                return None;
            }
        };
        if let Some(doc) = self.pdf.docs.get_mut(&buffer) {
            doc.from_page = Some(page);
        }
        for window in self.buffer_windows(page) {
            let _ = self.set_window_buffer(window, buffer);
        }
        if empty && self.buffer_windows(page).is_empty() {
            let _ = self.remove_buffer(page);
        }
        Some(buffer)
    }

    /// Back from a PDF a page navigated to: the page again, in the windows that show the
    /// PDF, and the PDF buffer killed.
    fn pdf_back(&mut self, buffer: BufferId) -> Result<(), WireError> {
        let page = match self.pdf.docs.get(&buffer).map(|doc| &doc.source) {
            Some(PdfSource::Download {
                page: Some(page), ..
            }) if self.buf(*page).is_ok() => *page,
            Some(_) => return Err(pdf_error("No earlier page in this buffer")),
            None => return Err(pdf_error("This buffer does not show a PDF")),
        };
        for window in self.buffer_windows(buffer) {
            self.set_window_buffer(window, page)?;
        }
        self.remove_buffer(buffer)
    }

    // ----- the cursor and the selection ----------------------------------------------------

    /// The runs of characters selected in PDF buffer `buffer`, if it is in visual state.
    pub fn pdf_selection(&self, buffer: BufferId) -> Option<Vec<PdfRange>> {
        let doc = self.pdf.docs.get(&buffer)?;
        let (anchor, how) = self.pdf_visual(buffer)?;
        let anchor = doc.text.cell_of(anchor)?;
        let cursor = doc.text.cell_of(doc.cursor)?;
        Some(doc.text.selection(anchor, cursor, how))
    }

    /// The selection's fixed end and kind, while it lasts: with evil, as long as the buffer
    /// is in visual state.
    fn pdf_visual(&self, buffer: BufferId) -> Option<(PdfPos, PdfVisual)> {
        let doc = self.pdf.docs.get(&buffer)?;
        let visual = doc.visual?;
        if self.evil_enabled() {
            let state = self.evil_state_of(buffer)?;
            if !state.is_visual() {
                return None;
            }
        }
        Some(visual)
    }

    fn pdf_doc(&mut self, buffer: BufferId) -> Result<&mut PdfDoc, WireError> {
        self.pdf
            .docs
            .get_mut(&buffer)
            .ok_or_else(|| pdf_error("This buffer does not show a PDF"))
    }

    /// Move the cursor of `buffer` with `motion`, which is given the text, the cursor's
    /// cell, the count and the column to keep; the view follows the cursor.
    fn pdf_motion(
        &mut self,
        buffer: BufferId,
        keep_column: bool,
        motion: impl FnOnce(&PdfText, Cell, Option<&PdfViewport>, f32) -> Option<Cell>,
    ) -> Result<(), WireError> {
        let doc = self.pdf_doc(buffer)?;
        let Some(cell) = doc.text.cell_of(doc.cursor) else {
            return Err(pdf_error(if doc.opened {
                "This PDF has no text"
            } else {
                "The PDF is not open yet"
            }));
        };
        let x = doc.goal_x.unwrap_or_else(|| doc.text.x_of(cell));
        if let Some(to) = motion(&doc.text, cell, doc.viewport.as_ref(), x) {
            doc.cursor = doc.text.pos_of(to);
            doc.goal_x = keep_column.then_some(x);
            doc.reveal = PdfReveal::Cursor;
            self.pdf.dirty.insert(buffer);
        }
        Ok(())
    }

    fn pdf_start_visual(&mut self, buffer: BufferId, how: PdfVisual) -> Result<(), WireError> {
        let current = self.pdf_visual(buffer);
        let doc = self.pdf_doc(buffer)?;
        if doc.text.line_count() == 0 {
            return Err(pdf_error("This PDF has no text to select"));
        }
        let anchor = match current {
            // `v` in charwise visual state leaves it; `V` in it changes to linewise.
            Some((_, was)) if was == how => {
                return self.pdf_end_visual(buffer);
            }
            Some((anchor, _)) => anchor,
            None => doc.cursor,
        };
        doc.visual = Some((anchor, how));
        self.pdf.dirty.insert(buffer);
        if self.evil_enabled() && self.current_buffer() == buffer {
            self.evil_cancel_pending();
            self.evil_set_state(match how {
                PdfVisual::Char => EvilState::Visual { linewise: false },
                PdfVisual::Line => EvilState::Visual { linewise: true },
                PdfVisual::Block => EvilState::VisualBlock,
            });
        }
        Ok(())
    }

    fn pdf_end_visual(&mut self, buffer: BufferId) -> Result<(), WireError> {
        let doc = self.pdf_doc(buffer)?;
        doc.visual = None;
        self.pdf.dirty.insert(buffer);
        if self.current_buffer() == buffer && self.evil_state().is_some_and(|s| s.is_visual()) {
            self.evil_set_state(EvilState::Normal);
        }
        Ok(())
    }

    /// Copy the selection to the kill ring (and so to the clipboard, as copies go) and
    /// leave visual state.
    fn pdf_copy(&mut self, buffer: BufferId) -> Result<(), WireError> {
        let Some(ranges) = self.pdf_selection(buffer) else {
            return Err(pdf_error("Nothing is selected"));
        };
        let text = self.pdf_doc(buffer)?.text.text_of(&ranges);
        self.pdf_end_visual(buffer)?;
        if text.is_empty() {
            self.set_message("Nothing is selected");
            return Ok(());
        }
        let chars = text.chars().count();
        self.kill_ring.push(text);
        self.set_message(format!(
            "Copied {chars} character{}",
            if chars == 1 { "" } else { "s" }
        ));
        Ok(())
    }

    fn pdf_exchange(&mut self, buffer: BufferId) -> Result<(), WireError> {
        let Some((anchor, how)) = self.pdf_visual(buffer) else {
            return Ok(());
        };
        let doc = self.pdf_doc(buffer)?;
        doc.visual = Some((doc.cursor, how));
        doc.cursor = anchor;
        doc.goal_x = None;
        doc.reveal = PdfReveal::Cursor;
        self.pdf.dirty.insert(buffer);
        Ok(())
    }

    // ----- search --------------------------------------------------------------------------

    /// Search for `pattern` from the cursor, forward or back; all matches are highlighted
    /// and the cursor goes to the one found.
    fn pdf_search(
        &mut self,
        buffer: BufferId,
        pattern: &str,
        backward: bool,
        count: usize,
    ) -> Result<(), WireError> {
        // A search's cost grows with the pattern: it is bounded, and a longer one records
        // nothing (R83).
        if pattern.chars().count() > SEARCH_MAX {
            return Err(pdf_error(format!(
                "A PDF search is at most {SEARCH_MAX} characters"
            )));
        }
        self.pdf.last_search = Some((pattern.to_owned(), backward));
        let doc = self.pdf_doc(buffer)?;
        let found = doc.text.find_all(pattern, MATCHES_MAX);
        doc.matches = found
            .iter()
            .flat_map(|(start, end)| doc.text.selection(*start, *end, PdfVisual::Char))
            .collect();
        self.pdf.dirty.insert(buffer);
        let doc = self.pdf_doc(buffer)?;
        if found.is_empty() {
            return Err(pdf_error(format!("Not found: {pattern}")));
        }
        let Some(here) = doc.text.cell_of(doc.cursor) else {
            return Ok(());
        };
        let mut at = here;
        // After the first step the matches come round every `found.len()` steps, so a
        // count past that takes no longer than one round (spec/input/commands.md#R79).
        let count = count.max(1);
        let mut wrapped = count > found.len();
        let steps = if wrapped {
            1 + (count - 1) % found.len()
        } else {
            count
        };
        for _ in 0..steps {
            let next = if backward {
                found.iter().rev().find(|(start, _)| *start < at)
            } else {
                found.iter().find(|(start, _)| *start > at)
            };
            at = match next {
                Some((start, _)) => *start,
                None => {
                    wrapped = true;
                    if backward {
                        found.last().expect("not empty").0
                    } else {
                        found[0].0
                    }
                }
            };
        }
        doc.cursor = doc.text.pos_of(at);
        doc.goal_x = None;
        doc.reveal = PdfReveal::Cursor;
        let n = found
            .iter()
            .position(|(start, _)| *start == at)
            .unwrap_or(0)
            + 1;
        let total = found.len();
        self.set_message(if wrapped {
            format!("{pattern}: {n} of {total} (search wrapped)")
        } else {
            format!("{pattern}: {n} of {total}")
        });
        Ok(())
    }

    // ----- pages and links -----------------------------------------------------------------

    /// Go to page `page` (from 1): the cursor to its first line and the page to the top.
    pub fn pdf_goto_page(&mut self, buffer: BufferId, page: i64) -> Result<(), WireError> {
        let doc = self.pdf_doc(buffer)?;
        let pages = doc.text.page_count();
        if pages == 0 {
            return Err(pdf_error("The PDF is not open yet"));
        }
        let index = (page.max(1) as usize).min(pages) - 1;
        if let Some(cell) = doc.text.start(Some(index)) {
            doc.cursor = doc.text.pos_of(cell);
        }
        doc.goal_x = None;
        doc.reveal = PdfReveal::Page {
            page: index,
            y: None,
        };
        self.pdf.dirty.insert(buffer);
        Ok(())
    }

    /// Go to a place in the document: a height of a page.
    /// A page index the document does not have (an outline entry or a link of a crafted
    /// PDF) moves nothing and reveals nothing (spec/web/pdf.md#R108).
    fn pdf_goto_place(
        &mut self,
        buffer: BufferId,
        page: usize,
        y: Option<f32>,
    ) -> Result<(), WireError> {
        let doc = self.pdf_doc(buffer)?;
        if page >= doc.text.page_count() {
            return Err(pdf_error("That place is not in the PDF"));
        }
        if let Some(cell) = doc.text.line_at(page, y) {
            doc.cursor = doc.text.pos_of(cell);
        }
        doc.goal_x = None;
        doc.reveal = PdfReveal::Page { page, y };
        self.pdf.dirty.insert(buffer);
        Ok(())
    }

    /// Follow the link under the cursor.
    fn pdf_follow_link(&mut self, buffer: BufferId) -> Result<(), WireError> {
        let doc = self.pdf_doc(buffer)?;
        let Some(cell) = doc.text.cell_of(doc.cursor) else {
            return Err(pdf_error("No link here"));
        };
        let Some((link, text)) = doc.text.link_at(cell) else {
            return Err(pdf_error("No link here"));
        };
        match link.target {
            PdfLinkTarget::Page { page, y } => self.pdf_goto_place(buffer, page, y),
            PdfLinkTarget::Url(url) => self.pdf_follow_url(buffer, &url, Some(&text)),
        }
    }

    /// Follow a link of a PDF to `url`, which shows `text`: a web address opens in a new
    /// page buffer (in the profile of the page the PDF came from), after saying where it
    /// goes; one whose text names another host, and a file, are asked about first (P-07).
    fn pdf_follow_url(
        &mut self,
        buffer: BufferId,
        url: &str,
        text: Option<&str>,
    ) -> Result<(), WireError> {
        // What the PDF chose is shown cleaned and cut (R99).
        let shown_url = crate::unicode::shown_name(url, SHOWN_MAX);
        let Ok(target) = url::Url::parse(url) else {
            return Err(pdf_error(format!("Not an address: {shown_url}")));
        };
        let profile = match self.pdf.docs.get(&buffer).map(|doc| &doc.source) {
            Some(PdfSource::Download { profile, .. }) => profile.clone(),
            _ => crate::web_profile::DEFAULT_PROFILE.to_owned(),
        };
        match target.scheme() {
            "http" | "https" => {}
            "file" => {
                let Ok(path) = target.to_file_path() else {
                    return Err(pdf_error(format!("Not a file: {shown_url}")));
                };
                let shown = crate::unicode::shown_name(&self.abbreviate_path(&path), SHOWN_MAX);
                return self.confirm(
                    &format!("The PDF's link opens the file {shown} on this machine. Open it?"),
                    // A file here, whatever its text: `file:///ssh:host:/x` names no host
                    // (spec/web/browser-security.md#R83, spec/core/remote-files.md#R161).
                    move |ed| {
                        ed.open_local_file(&path)?;
                        Ok(AfterPrompt::Done)
                    },
                );
            }
            other => {
                return Err(pdf_error(format!(
                    "Not following a {}: link of a PDF: {shown_url}",
                    crate::unicode::shown_name(other, 64)
                )))
            }
        }
        let url = target.to_string();
        let open = move |ed: &mut Editor| -> Result<AfterPrompt, WireError> {
            let new = ed.browse_in_new_buffer(&url, &profile)?;
            ed.switch_to_buffer(new)?;
            ed.set_message(format!("Opened {}", crate::web::shown_url(&url)));
            Ok(AfterPrompt::Done)
        };
        // A link to the local network (the router, a printer, a local server) is asked about
        // as a page's is (spec/web/browser-security.md#R66), unless the PDF itself came from
        // there: a PDF from Downloads or a mail is a page from outside.
        let local = |url: &url::Url| url.host().is_some_and(|h| crate::net::is_local_host(&h));
        let from_local = match self.pdf.docs.get(&buffer).map(|doc| &doc.source) {
            Some(PdfSource::Download { url, .. }) => url::Url::parse(url).is_ok_and(|u| local(&u)),
            _ => false,
        };
        if local(&target) && !from_local {
            let shown = crate::web::shown_url(target.as_str());
            let prompt = Prompt::call(
                format!("The PDF's link opens {shown} on your network: y / n "),
                move |ed, typed| {
                    if typed.trim() != "y" {
                        ed.set_message("Not followed");
                        return Ok(AfterPrompt::Done);
                    }
                    open(ed)
                },
            )
            .candidates(vec![
                Candidate::annotated("n", "refuse"),
                Candidate::annotated("y", "open it"),
            ])
            .require_match(true)
            // Only a key the owner types answers it, as the page's (R21).
            .owner_only();
            return self.prompt(prompt);
        }
        // A link whose text is not known (a click with no arrived page showing it) is asked
        // about: a click never opens what `RET` on it would have asked about (R114).
        let doubt = match text {
            Some(text) => {
                crate::link_check::doubt(text, &target, crate::link_check::LinkFrom::Terminal)
            }
            None => Some("the link's text is not known".to_owned()),
        };
        match doubt {
            Some(why) => self.confirm(
                &format!("Follow {}? ({why})", crate::web::shown_url(target.as_str())),
                open,
            ),
            None => open(self).map(|_| ()),
        }
    }

    // ----- viewing -------------------------------------------------------------------------

    fn pdf_zoom(&mut self, buffer: BufferId, step: i32) -> Result<(), WireError> {
        let doc = self.pdf_doc(buffer)?;
        let now = doc.zoom.or(doc.scale).unwrap_or(100);
        let zoom = if step > 0 {
            ZOOM_STEPS.iter().copied().find(|z| *z > now).unwrap_or(400)
        } else {
            ZOOM_STEPS
                .iter()
                .rev()
                .copied()
                .find(|z| *z < now)
                .unwrap_or(25)
        };
        doc.zoom = Some(zoom);
        doc.reveal = PdfReveal::Cursor;
        self.pdf.dirty.insert(buffer);
        self.pdf.commands.push(PdfCommand::Zoom {
            buffer,
            percent: Some(zoom),
        });
        self.set_message(format!("Zoom {zoom}%"));
        Ok(())
    }

    fn pdf_fit_width(&mut self, buffer: BufferId) -> Result<(), WireError> {
        let doc = self.pdf_doc(buffer)?;
        doc.zoom = None;
        doc.fit_asked = true;
        doc.reveal = PdfReveal::Cursor;
        self.pdf.dirty.insert(buffer);
        self.pdf.commands.push(PdfCommand::Zoom {
            buffer,
            percent: None,
        });
        Ok(())
    }

    /// Scroll by `screens` and take the cursor as many lines along as that is.
    fn pdf_scroll(&mut self, buffer: BufferId, screens: f64) -> Result<(), WireError> {
        let doc = self.pdf_doc(buffer)?;
        let lines = doc
            .viewport
            .as_ref()
            .and_then(|view| doc.text.visible_lines(view))
            .map_or(SCREEN_LINES, |(first, last)| last - first + 1);
        #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
        let step = (lines as f64 * screens).round() as i64;
        let step = if step == 0 {
            screens.signum() as i64
        } else {
            step
        };
        if let Some(cell) = doc.text.cell_of(doc.cursor) {
            let x = doc.goal_x.unwrap_or_else(|| doc.text.x_of(cell));
            let to = doc.text.line_move(cell, step, x);
            doc.cursor = doc.text.pos_of(to);
            doc.goal_x = Some(x);
            self.pdf.dirty.insert(buffer);
        }
        self.pdf
            .commands
            .push(PdfCommand::Scroll { buffer, screens });
        Ok(())
    }

    fn pdf_toggle_continuous(&mut self, buffer: BufferId) -> Result<(), WireError> {
        let doc = self.pdf_doc(buffer)?;
        doc.continuous = !doc.continuous;
        let continuous = doc.continuous;
        doc.reveal = PdfReveal::Cursor;
        self.pdf.dirty.insert(buffer);
        self.pdf
            .commands
            .push(PdfCommand::Layout { buffer, continuous });
        self.set_message(if continuous {
            "Pages one after another"
        } else {
            "One page at a time"
        });
        Ok(())
    }

    /// Turn midnight mode (pages inverted, hues kept) on or off for every PDF, or back to
    /// following the theme with `None`.
    pub fn set_pdf_midnight(&mut self, on: Option<bool>) {
        self.pdf.midnight = on;
    }

    /// Whether PDFs are shown in midnight mode now.
    pub fn pdf_midnight(&self) -> bool {
        self.pdf.midnight.unwrap_or_else(|| self.theme().is_dark())
    }

    /// Copy the PDF's file to `path` (`:w file`, `pdf-save-as`). A downloaded PDF is kept
    /// only this way. A file already at `path` is replaced only with `replace` (`:w!`, or a
    /// yes to `pdf-save-as`'s question); a directory's file named for the buffer never is.
    pub fn pdf_save_as(
        &mut self,
        buffer: BufferId,
        path: &Path,
        replace: bool,
    ) -> Result<(), WireError> {
        let from = self.pdf_doc(buffer)?.source.path().to_owned();
        let path = self.absolute(path);
        let path = if self
            .broker
            .files()
            .metadata(&path)
            .is_ok_and(|m| m.kind == crate::fs::FileKind::Dir)
        {
            // The buffer's name is the page's, so a page's to choose: cleaned as a
            // download's (no `.zshrc`, nothing hidden), and never over a file (SEC-0101).
            let name =
                crate::web::clean_download_name(self.buffer_name(buffer).unwrap_or("document.pdf"));
            let target = path.join(name);
            if self.broker.files().metadata(&target).is_ok() {
                return Err(pdf_error(format!(
                    "{} exists; give the file's whole name to replace it",
                    self.abbreviate_path(&target)
                )));
            }
            target
        } else {
            path
        };
        if path == from {
            return Err(pdf_error("That is the PDF's own file"));
        }
        let shown = self.abbreviate_path(&path);
        let files = self.broker.files();
        match files.metadata(&path) {
            Ok(m) if m.kind != crate::fs::FileKind::File => {
                return Err(pdf_error(format!("{shown} is not a regular file")));
            }
            Ok(_) if !replace => return Err(pdf_error("File exists (add ! to override)")),
            // Replaced whole or not at all, as saving a file replaces it (R71): copied
            // beside it under a fresh name by the file system's one copy,
            // with the target's permission bits, flushed and renamed over the file a link
            // there points to.
            Ok(_) => files
                .replace_with_copy(&from, &path)
                .map_err(|error| pdf_error(error.message))?,
            Err(_) => files
                .copy_tree(&from, &path)
                .map_err(|error| pdf_error(error.message))?,
        }
        self.set_message(format!("Wrote {shown}"));
        Ok(())
    }

    /// The outline of the PDF, as `imenu` offers it.
    pub(crate) fn pdf_imenu(&mut self, buffer: BufferId) -> Result<(), WireError> {
        let doc = self.pdf_doc(buffer)?;
        if doc.outline.is_empty() {
            self.set_message("This PDF has no outline");
            return Ok(());
        }
        let mut nest = crate::pickers::outline::Nest::default();
        let mut places: Vec<(String, usize, Option<f32>)> = Vec::new();
        // Two entries with the same nested label are told apart by a number, so that
        // each goes to its own place (R51).
        let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        for item in &doc.outline {
            let mut label = nest.place(item.depth, item.title.trim().to_owned());
            let times = seen.entry(label.clone()).or_insert(0);
            *times += 1;
            if *times > 1 {
                label = format!("{label} ({times})");
            }
            places.push((label, item.page, item.y));
        }
        let candidates = places
            .iter()
            .map(|(label, page, _)| {
                Candidate::annotated(label.clone(), format!("p. {}", page.saturating_add(1)))
            })
            .collect();
        let prompt = Prompt::call("Go to heading: ", move |ed, answer| {
            if let Some((_, page, y)) = places.iter().find(|(label, _, _)| label == answer) {
                ed.pdf_goto_place(buffer, *page, *y)?;
            }
            Ok(AfterPrompt::Done)
        })
        .candidates(candidates)
        .require_match(true)
        .keep_order();
        self.prompt(prompt)
    }
}

pub(crate) fn percent_decode(segment: &str) -> String {
    let bytes = segment.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(byte) = u8::from_str_radix(&segment[i + 1..i + 3], 16) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).replace(['/', '\0'], "_")
}

// ----- commands ------------------------------------------------------------------------------

fn count(inv: &Invocation) -> usize {
    inv.prefix_arg.unwrap_or(1).clamp(1, 100_000) as usize
}

fn require(ed: &Editor, buffer: BufferId) -> Result<(), WireError> {
    if ed.is_pdf(buffer) {
        Ok(())
    } else {
        Err(pdf_error("This buffer does not show a PDF"))
    }
}

/// A motion of the cursor: `(name, keys of normal and visual state, keys without evil,
/// whether it keeps the column, doc, the motion)`.
type Motion = fn(&PdfText, Cell, Option<&PdfViewport>, f32, &Invocation) -> Option<Cell>;

fn repeat(text: &PdfText, cell: Cell, n: usize, step: impl Fn(&PdfText, Cell) -> Cell) -> Cell {
    let mut at = cell;
    for _ in 0..n {
        let next = step(text, at);
        if next == at {
            break;
        }
        at = next;
    }
    at
}

fn visible(text: &PdfText, view: Option<&PdfViewport>) -> Option<(usize, usize)> {
    view.and_then(|view| text.visible_lines(view))
}

#[allow(clippy::too_many_lines, clippy::type_complexity)]
pub(crate) fn install(ed: &mut Editor) {
    use Effect::{External, Local};
    let precedence = crate::web::WEB_PRECEDENCE;
    for layer in [
        PDF_LAYER,
        PDF_NORMAL_LAYER,
        PDF_VISUAL_LAYER,
        PDF_EMACS_LAYER,
    ] {
        ed.define_layer(layer, precedence);
    }
    // pdf-tools's name of the keymap (decision 0125).
    ed.alias_layer("pdf-view-mode-map", PDF_LAYER);
    ed.alias_layer("image-mode-map", PDF_LAYER);
    sync::install(ed);
    const N: &str = PDF_NORMAL_LAYER;
    const V: &str = PDF_VISUAL_LAYER;
    const E: &str = PDF_EMACS_LAYER;
    let motions: &[(&str, &[&str], &[&str], bool, &str, Motion)] = &[
        (
            "pdf-forward-char",
            &["l", "<right>"],
            &["C-f", "<right>"],
            false,
            "Move the PDF's cursor a character right, or the count of them.",
            |t, c, _, _, inv| Some(t.right(c, count(inv))),
        ),
        (
            "pdf-backward-char",
            &["h", "<left>"],
            &["C-b", "<left>"],
            false,
            "Move the PDF's cursor a character left, or the count of them.",
            |t, c, _, _, inv| Some(t.left(c, count(inv))),
        ),
        (
            "pdf-next-line",
            &["j", "<down>"],
            &["C-n", "<down>"],
            true,
            "Move the PDF's cursor to the next line of text (in reading order), keeping its \
          place across; or the count of lines.",
            |t, c, _, x, inv| Some(t.line_move(c, count(inv) as i64, x)),
        ),
        (
            "pdf-previous-line",
            &["k", "<up>"],
            &["C-p", "<up>"],
            true,
            "Move the PDF's cursor to the line of text before, keeping its place across; or \
          the count of lines.",
            |t, c, _, x, inv| Some(t.line_move(c, -(count(inv) as i64), x)),
        ),
        (
            "pdf-forward-word",
            &["w"],
            &["M-f"],
            false,
            "Move the PDF's cursor to the start of the next word.",
            |t, c, _, _, inv| Some(repeat(t, c, count(inv), |t, c| t.word_forward(c, false))),
        ),
        (
            "pdf-forward-WORD",
            &["W"],
            &[],
            false,
            "Move the PDF's cursor to the start of the next blank-delimited word.",
            |t, c, _, _, inv| Some(repeat(t, c, count(inv), |t, c| t.word_forward(c, true))),
        ),
        (
            "pdf-backward-word",
            &["b"],
            &["M-b"],
            false,
            "Move the PDF's cursor to the start of the word, or of the one before.",
            |t, c, _, _, inv| Some(repeat(t, c, count(inv), |t, c| t.word_backward(c, false))),
        ),
        (
            "pdf-backward-WORD",
            &["B"],
            &[],
            false,
            "Move the PDF's cursor to the start of the blank-delimited word, or of the one \
          before.",
            |t, c, _, _, inv| Some(repeat(t, c, count(inv), |t, c| t.word_backward(c, true))),
        ),
        (
            "pdf-forward-word-end",
            &["e"],
            &[],
            false,
            "Move the PDF's cursor to the end of the word, or of the next one.",
            |t, c, _, _, inv| Some(repeat(t, c, count(inv), |t, c| t.word_end(c, false))),
        ),
        (
            "pdf-forward-WORD-end",
            &["E"],
            &[],
            false,
            "Move the PDF's cursor to the end of the blank-delimited word, or of the next one.",
            |t, c, _, _, inv| Some(repeat(t, c, count(inv), |t, c| t.word_end(c, true))),
        ),
        (
            "pdf-beginning-of-line",
            &["0", "<home>"],
            &["C-a", "<home>"],
            false,
            "Move the PDF's cursor to the start of the line.",
            |t, c, _, _, _| Some(t.line_first(c)),
        ),
        (
            "pdf-first-non-blank",
            &["^"],
            &[],
            false,
            "Move the PDF's cursor to the first non-blank character of the line.",
            |t, c, _, _, _| Some(t.line_first_non_blank(c)),
        ),
        (
            "pdf-end-of-line",
            &["$", "<end>"],
            &["C-e", "<end>"],
            false,
            "Move the PDF's cursor to the end of the line.",
            |t, c, _, _, _| Some(t.line_last(c)),
        ),
        (
            "pdf-goto-first",
            &["g g"],
            &["M-<"],
            false,
            "Move the PDF's cursor to the start of the document; with a count, to the start \
          of that page.",
            |t, _, _, _, inv| t.start(inv.prefix_arg.map(|p| (p.max(1) - 1) as usize)),
        ),
        (
            "pdf-goto-last",
            &["G"],
            &["M->"],
            false,
            "Move the PDF's cursor to the last line of the document; with a count, to the \
          start of that page.",
            |t, _, _, _, inv| match inv.prefix_arg {
                Some(p) => t.start(Some((p.max(1) - 1) as usize)),
                None => t.end(),
            },
        ),
        (
            "pdf-forward-paragraph",
            &["}"],
            &["M-}"],
            false,
            "Move the PDF's cursor to the start of the next paragraph; in visual state to the \
          end of this one, so that v } selects to the paragraph's end. Paragraphs are told \
          by the gaps between lines, an indented first line, a change of type size, or a \
          short line ending a sentence.",
            |t, c, _, _, inv| Some(repeat(t, c, count(inv), |t, c| t.para_forward(c))),
        ),
        (
            "pdf-backward-paragraph",
            &["{"],
            &["M-{"],
            false,
            "Move the PDF's cursor to the start of the paragraph, or of the one before.",
            |t, c, _, _, inv| Some(repeat(t, c, count(inv), |t, c| t.para_backward(c))),
        ),
        (
            "pdf-window-top",
            &["H"],
            &[],
            false,
            "Move the PDF's cursor to the first line in view, or the count-th.",
            |t, c, v, _, inv| match visible(t, v) {
                Some((first, last)) => Some(t.line_cell((first + count(inv) - 1).min(last))),
                None => Some(c),
            },
        ),
        (
            "pdf-window-middle",
            &["M"],
            &[],
            false,
            "Move the PDF's cursor to the middle line of those in view.",
            |t, c, v, _, _| match visible(t, v) {
                Some((first, last)) => Some(t.line_cell(first + (last - first) / 2)),
                None => Some(c),
            },
        ),
        (
            "pdf-window-bottom",
            &["L"],
            &[],
            false,
            "Move the PDF's cursor to the last line in view, or the count-th from the end.",
            |t, c, v, _, inv| match visible(t, v) {
                Some((first, last)) => {
                    Some(t.line_cell(last.saturating_sub(count(inv) - 1).max(first)))
                }
                None => Some(c),
            },
        ),
    ];
    for (name, keys, emacs, column, doc, motion) in motions {
        let motion = *motion;
        let mut bindings: Vec<(&str, &str)> = Vec::new();
        for key in *keys {
            bindings.push((N, key));
            bindings.push((V, key));
        }
        for key in *emacs {
            bindings.push((E, key));
        }
        let column = *column;
        let paragraph_end = *name == "pdf-forward-paragraph";
        let line_step = match *name {
            "pdf-next-line" => Some(1.0),
            "pdf-previous-line" => Some(-1.0),
            _ => None,
        };
        ed.define_command(
            Command::new(name.to_string(), Local, doc.to_string(), here!())
                .keys(&bindings)
                .run(move |ed, inv| {
                    require(ed, inv.buffer)?;
                    // An image has no lines: the line motions scroll it (WV-0077).
                    if let Some(down) = line_step {
                        if ed.pdf_doc(inv.buffer)?.source.is_image() {
                            #[allow(clippy::cast_precision_loss)]
                            let screens = down * IMAGE_LINE_SCREENS * count(inv) as f64;
                            return ed.pdf_scroll(inv.buffer, screens);
                        }
                    }
                    let in_visual = ed.pdf_visual(inv.buffer).is_some();
                    ed.pdf_motion(inv.buffer, column, |text, cell, view, x| {
                        if paragraph_end && in_visual {
                            return Some(repeat(text, cell, count(inv), |t, c| t.para_end(c)));
                        }
                        motion(text, cell, view, x, inv)
                    })
                }),
        );
    }
    for (name, screens, keys, emacs, doc) in [
        (
            "pdf-scroll-half-down",
            0.5,
            &["C-d"][..],
            &[][..],
            "Scroll the PDF down half a screen and the cursor as many lines; or the count \
          times that.",
        ),
        (
            "pdf-scroll-half-up",
            -0.5,
            &["C-u"][..],
            &[][..],
            "Scroll the PDF up half a screen and the cursor as many lines.",
        ),
        (
            "pdf-scroll-page-down",
            1.0,
            &["C-f", "<next>"][..],
            &["C-v", "<next>"][..],
            "Scroll the PDF down a screen and the cursor as many lines.",
        ),
        (
            "pdf-scroll-page-up",
            -1.0,
            &["C-b", "<prior>"][..],
            &["M-v", "<prior>"][..],
            "Scroll the PDF up a screen and the cursor as many lines.",
        ),
    ] {
        let mut bindings: Vec<(&str, &str)> = Vec::new();
        for key in keys {
            bindings.push((N, key));
            bindings.push((V, key));
        }
        for key in emacs {
            bindings.push((E, key));
        }
        ed.define_command(
            Command::new(name.to_string(), Local, doc.to_string(), here!())
                .keys(&bindings)
                .run(move |ed, inv| {
                    require(ed, inv.buffer)?;
                    #[allow(clippy::cast_precision_loss)]
                    ed.pdf_scroll(inv.buffer, screens * count(inv) as f64)
                }),
        );
    }
    ed.define_command(
        Command::new(
            "pdf-next-page",
            Local,
            "Go to the next page of the PDF, or the count-th after.",
            here!(),
        )
        .keys(&[(N, "J"), (E, "n")])
        .run(|ed, inv| {
            require(ed, inv.buffer)?;
            let page = ed.pdf_info(inv.buffer).map_or(0, |info| info.page) as i64;
            ed.pdf_goto_page(inv.buffer, page + 1 + count(inv) as i64)
        }),
    );
    ed.define_command(
        Command::new(
            "pdf-previous-page",
            Local,
            "Go to the page of the PDF before the one in view, or the count-th before.",
            here!(),
        )
        .keys(&[(N, "K"), (E, "p")])
        .run(|ed, inv| {
            require(ed, inv.buffer)?;
            let page = ed.pdf_info(inv.buffer).map_or(0, |info| info.page) as i64;
            ed.pdf_goto_page(inv.buffer, page + 1 - count(inv) as i64)
        }),
    );
    ed.define_command(
        Command::new(
            "pdf-goto-page",
            Local,
            "Read a page number and go to that page of the PDF (also :N, and N G).",
            here!(),
        )
        .keys(&[(N, "g p"), (E, "M-g g")])
        .run(|ed, inv| {
            require(ed, inv.buffer)?;
            let buffer = inv.buffer;
            match (inv.prefix_arg, inv.args.first()) {
                (_, Some(Value::Str(text))) => match text.trim().parse::<i64>() {
                    Ok(page) => ed.pdf_goto_page(buffer, page),
                    Err(_) => Err(WireError::new(
                        BAD_INPUT,
                        format!("Not a page number: {text}"),
                    )),
                },
                (Some(page), _) => ed.pdf_goto_page(buffer, page),
                (None, _) => ed.prompt(Prompt::new(
                    "Go to page: ",
                    PromptAction::Command("pdf-goto-page".to_owned()),
                )),
            }
        }),
    );
    for (name, how, keys, doc) in [
        (
            "pdf-visual",
            PdfVisual::Char,
            &[(N, "v"), (V, "v"), (E, "C-SPC")][..],
            "Select the PDF's text from the cursor, character by character: move with the \
          motions, y (or s-c) copies, o goes to the other end, ESC stops. v again stops.",
        ),
        (
            "pdf-visual-line",
            PdfVisual::Line,
            &[(N, "V"), (V, "V")][..],
            "Select the PDF's text by whole lines from the cursor's line.",
        ),
        (
            "pdf-visual-block",
            PdfVisual::Block,
            &[(N, "C-v"), (V, "C-v")][..],
            "Select a rectangle of the PDF's text: on every line from the fixed end's to the \
          cursor's, the characters between their places across.",
        ),
    ] {
        ed.define_command(Command::new(name, Local, doc, here!()).keys(keys).run(
            move |ed, inv| {
                require(ed, inv.buffer)?;
                ed.pdf_start_visual(inv.buffer, how)
            },
        ));
    }
    ed.define_command(
        Command::new(
            "pdf-visual-end",
            Local,
            "Stop selecting in the PDF.",
            here!(),
        )
        .keys(&[(V, "ESC"), (V, "C-g"), (E, "C-g")])
        .run(|ed, inv| {
            require(ed, inv.buffer)?;
            ed.pdf_end_visual(inv.buffer)
        }),
    );
    ed.define_command(
        Command::new(
            "pdf-copy",
            Local,
            "Copy the text selected in the PDF to the kill ring (and so to the clipboard) and \
             stop selecting.",
            here!(),
        )
        .keys(&[(V, "y"), (PDF_LAYER, "s-c"), (E, "M-w")])
        .run(|ed, inv| {
            require(ed, inv.buffer)?;
            ed.pdf_copy(inv.buffer)
        }),
    );
    ed.define_command(
        Command::new(
            "pdf-visual-exchange",
            Local,
            "Exchange the fixed end of the PDF's selection and the cursor.",
            here!(),
        )
        .keys(&[(V, "o"), (E, "C-x C-x")])
        .run(|ed, inv| {
            require(ed, inv.buffer)?;
            ed.pdf_exchange(inv.buffer)
        }),
    );
    for (name, backward, keys, prompt) in [
        (
            "pdf-search",
            false,
            &[(N, "/"), (V, "/"), (E, "C-s")][..],
            "PDF search: ",
        ),
        (
            "pdf-search-backward",
            true,
            &[(N, "?"), (V, "?"), (E, "C-r")][..],
            "PDF search backward: ",
        ),
    ] {
        let doc = format!(
            "Read a string and move the PDF's cursor to its {} occurrence, highlighting \
             every match. Case is ignored unless the string has a capital letter; lines \
             are read as joined by a space.",
            if backward { "previous" } else { "next" }
        );
        ed.define_command(Command::new(name, Local, &doc, here!()).keys(keys).run(
            move |ed, inv| {
                require(ed, inv.buffer)?;
                match inv.args.first() {
                    Some(Value::Str(text)) if !text.is_empty() => {
                        ed.pdf_search(inv.buffer, text, backward, count(inv))
                    }
                    Some(Value::Str(_)) => Ok(()),
                    Some(other) => Err(WireError::new(
                        BAD_INPUT,
                        format!("{} takes a string, not {other:?}", inv.command),
                    )),
                    None => {
                        // A private page's PDF searches leave no history (R118, P-10).
                        let private = matches!(
                            ed.pdf.docs.get(&inv.buffer).map(|doc| &doc.source),
                            Some(PdfSource::Download { profile, .. })
                                if profile == crate::PRIVATE_PROFILE
                        );
                        let asked = Prompt::new(prompt, PromptAction::Command(inv.command.clone()));
                        ed.prompt(if private {
                            asked
                        } else {
                            asked.history("pdf-search")
                        })
                    }
                }
            },
        ));
    }
    for (name, reverse, keys) in [
        ("pdf-search-next", false, &[(N, "n"), (V, "n")][..]),
        ("pdf-search-previous", true, &[(N, "N"), (V, "N")][..]),
    ] {
        let doc = if reverse {
            "Go to the match before of the PDF's last search (after, for a ? search)."
        } else {
            "Go to the next match of the PDF's last search (before, for a ? search)."
        };
        ed.define_command(Command::new(name, Local, doc, here!()).keys(keys).run(
            move |ed, inv| {
                require(ed, inv.buffer)?;
                let Some((pattern, backward)) = ed.pdf.last_search.clone() else {
                    return Err(pdf_error("Nothing has been searched for in a PDF yet"));
                };
                ed.pdf_search(inv.buffer, &pattern, backward != reverse, count(inv))?;
                ed.pdf.last_search = Some((pattern, backward));
                Ok(())
            },
        ));
    }
    ed.define_command(
        Command::new(
            "pdf-search-clear",
            Local,
            "Take the highlight off the PDF's matches.",
            here!(),
        )
        .keys(&[(N, "ESC")])
        .run(|ed, inv| {
            require(ed, inv.buffer)?;
            let doc = ed.pdf_doc(inv.buffer)?;
            if !doc.matches.is_empty() {
                doc.matches.clear();
                ed.pdf.dirty.insert(inv.buffer);
            }
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "pdf-zoom-in",
            Local,
            "Show the PDF's pages larger.",
            here!(),
        )
        .keys(&[(N, "+"), (PDF_LAYER, "s-=")])
        .run(|ed, inv| {
            require(ed, inv.buffer)?;
            ed.pdf_zoom(inv.buffer, 1)
        }),
    );
    ed.define_command(
        Command::new(
            "pdf-zoom-out",
            Local,
            "Show the PDF's pages smaller.",
            here!(),
        )
        .keys(&[(N, "-"), (PDF_LAYER, "s--")])
        .run(|ed, inv| {
            require(ed, inv.buffer)?;
            ed.pdf_zoom(inv.buffer, -1)
        }),
    );
    ed.define_command(
        Command::new(
            "pdf-fit-width",
            Local,
            "Show the PDF's pages as wide as the window, as a PDF opens.",
            here!(),
        )
        .keys(&[(N, "="), (PDF_LAYER, "s-0")])
        .run(|ed, inv| {
            require(ed, inv.buffer)?;
            ed.pdf_fit_width(inv.buffer)
        }),
    );
    ed.define_command(
        Command::new(
            "pdf-toggle-continuous",
            Local,
            "Show the PDF's pages one after another (continuous, as a PDF opens) or one at a \
             time.",
            here!(),
        )
        .keys(&[(N, "S")])
        .run(|ed, inv| {
            require(ed, inv.buffer)?;
            ed.pdf_toggle_continuous(inv.buffer)
        }),
    );
    ed.define_command(
        Command::new(
            "pdf-view-midnight-mode",
            Local,
            "Show PDFs inverted (dark pages, light text) with their hues kept, or as printed, \
             as pdf-tools' midnight mode does. Until this is used, PDFs follow the theme: \
             inverted with a dark theme. With a prefix argument, follow the theme again.",
            here!(),
        )
        .keys(&[(N, "g m"), (E, "C-c C-r m")])
        .run(|ed, inv| {
            if inv.prefix_arg.is_some() {
                ed.set_pdf_midnight(None);
                ed.set_message("PDFs follow the theme");
                return Ok(());
            }
            let on = !ed.pdf_midnight();
            ed.set_pdf_midnight(Some(on));
            ed.set_message(if on {
                "Midnight mode on"
            } else {
                "Midnight mode off"
            });
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "pdf-follow-link",
            External,
            "Follow the PDF's link under the cursor: a place in the document is scrolled to; a \
             web address opens in a new page buffer after the address is said (and asked \
             about when the link's text names another host); a file is asked about first.",
            here!(),
        )
        .keys(&[(N, "RET"), (E, "RET")])
        .run(|ed, inv| {
            require(ed, inv.buffer)?;
            ed.pdf_follow_link(inv.buffer)
        }),
    );
    ed.define_command(
        Command::new(
            "pdf-back",
            Local,
            "Back from a PDF a web page went to: the page again, and the PDF's buffer killed.",
            here!(),
        )
        .keys(&[(N, "C-o"), (PDF_LAYER, "M-<left>"), (E, "l")])
        .run(|ed, inv| {
            require(ed, inv.buffer)?;
            ed.pdf_back(inv.buffer)
        }),
    );
    ed.define_command(
        Command::new(
            "pdf-save-as",
            External,
            "Write a copy of the PDF's file to a file (also :w FILE). A PDF from the web is kept \
             only this way: its own file goes with the buffer.",
            here!(),
        )
        .run(|ed, inv| {
            require(ed, inv.buffer)?;
            match inv.args.first() {
                Some(Value::Str(path)) if !path.trim().is_empty() => {
                    let dir = ed.default_directory(inv.buffer);
                    let path = ed.expand_path(path.trim(), &dir);
                    if ed
                        .broker
                        .files()
                        .metadata(&path)
                        .is_ok_and(|m| m.kind == crate::fs::FileKind::File)
                    {
                        let buffer = inv.buffer;
                        let shown = ed.abbreviate_path(&path);
                        return ed.confirm(
                            &format!("File {shown} exists; overwrite?"),
                            move |ed| {
                                ed.pdf_save_as(buffer, &path, true)?;
                                Ok(AfterPrompt::Done)
                            },
                        );
                    }
                    ed.pdf_save_as(inv.buffer, &path, false)
                }
                _ => {
                    let dir = ed.default_directory(inv.buffer);
                    let mut initial = ed.abbreviate_path(&dir);
                    if !initial.ends_with('/') {
                        initial.push('/');
                    }
                    ed.prompt(
                        Prompt::new(
                            "Save PDF as: ",
                            PromptAction::Command("pdf-save-as".to_owned()),
                        )
                        .initial_input(initial)
                        .keep_order()
                        .completion(crate::files::PathCompletion { dir }),
                    )
                }
            }
        }),
    );
}
