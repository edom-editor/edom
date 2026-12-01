//! The editor's side of SyncTeX ([`super::synctex`]) and of PDFs that follow their file
//! ([`super::reload`]): searches run on a thread of their own and come back through
//! [`Editor::poll_background`]; reloads are asked of the host.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use edom_protocol::{BufferId, Effect, WireError};

use super::reload::{PdfStamp, PdfWatch};
use super::synctex::{self, SyncError, SyncSource, SyncSpot};
use super::{pdf_error, require, PdfCommand, PdfDoc, PdfReveal, PdfSource, PDF_LAYER};
use crate::command::Command;
use crate::editor::Editor;
use crate::here;

/// What a SyncTeX search found, for the editor's thread.
#[derive(Debug)]
pub(crate) enum SyncDone {
    Backward {
        buffer: BufferId,
        serial: u64,
        result: Result<Option<SyncSource>, SyncError>,
    },
    Forward {
        buffer: BufferId,
        serial: u64,
        file: PathBuf,
        line: usize,
        result: Result<Option<SyncSpot>, SyncError>,
    },
}

/// Where the searches' threads leave what they found.
#[derive(Default, Clone)]
pub(crate) struct SyncInbox(Arc<Mutex<Vec<SyncDone>>>);

impl SyncInbox {
    fn push(&self, done: SyncDone) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(done);
    }

    fn take(&self) -> Vec<SyncDone> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// Put the PDF's cursor on the line SyncTeX found (`spot`, its page arrived), and have the
/// view show it.
pub(super) fn show_spot(doc: &mut PdfDoc, spot: SyncSpot) {
    let Some(height) = doc.text.page_height(spot.page) else {
        doc.reveal = PdfReveal::Page {
            page: spot.page,
            y: None,
        };
        return;
    };
    // SyncTeX measures down from the top; the page's own coordinates go up from the
    // bottom. The middle of the line's box, a point into it.
    let middle = height - (spot.y - spot.height / 2.0);
    let x = spot.x + 1.0;
    match doc.text.pos_at_point(spot.page, x, middle) {
        Some(pos) => {
            doc.cursor = pos;
            doc.goal_x = None;
            doc.visual = None;
            doc.reveal = PdfReveal::Cursor;
        }
        None => {
            doc.reveal = PdfReveal::Page {
                page: spot.page,
                y: Some(height - spot.y + spot.height + 12.0),
            };
        }
    }
}

impl Editor {
    // ----- following the file ----------------------------------------------------------------

    /// Whether PDF buffer `buffer` follows its file: it shows a file of the owner's, and
    /// `global-auto-revert-mode` or its own `auto-revert-mode` is on (R121).
    pub fn pdf_follows_file(&self, buffer: BufferId) -> bool {
        self.pdf
            .docs
            .get(&buffer)
            .is_some_and(|doc| matches!(doc.source, PdfSource::File(_)))
            && (self.global_auto_revert_mode() || self.auto_revert_mode(buffer))
    }

    /// Hand the watcher the PDFs to follow, if they changed.
    pub(super) fn pdf_reload_sync(&mut self) {
        let mut wanted: Vec<PdfWatch> = self
            .pdf_buffers()
            .into_iter()
            .filter(|b| self.pdf_follows_file(*b))
            .map(|b| {
                let doc = &self.pdf.docs[&b];
                PdfWatch::new(b, doc.source.path().to_owned(), doc.disk)
            })
            .collect();
        wanted.sort_by_key(|w| w.buffer);
        let mut now = self.pdf.reload.watched();
        now.sort_unstable();
        if now == wanted.iter().map(|w| w.buffer).collect::<Vec<_>>() && !self.pdf.reload_dirty {
            return;
        }
        self.pdf.reload_dirty = false;
        let files = self.broker.files().clone();
        let waker = self.broker.waker();
        self.pdf.reload.set(wanted, files, waker);
    }

    /// The file of PDF buffer `buffer` was seen rewritten and whole (`stamp`): show the new
    /// one (R122).
    fn pdf_file_changed(&mut self, buffer: BufferId, stamp: PdfStamp) -> bool {
        let Some(doc) = self.pdf.docs.get_mut(&buffer) else {
            return false;
        };
        let PdfSource::File(path) = &doc.source else {
            return false;
        };
        let path = path.clone();
        doc.disk = Some(stamp);
        if !doc.opened {
            if doc.failed.take().is_some() {
                // It could not be read: the new file is opened as the first was (R123).
                self.pdf.commands.push(PdfCommand::Open { buffer, path });
                return true;
            }
            // Still opening: reload once it is open.
            doc.reload_wanted = true;
            return false;
        }
        doc.reloading += 1;
        self.pdf.commands.push(PdfCommand::Reload { buffer, path });
        true
    }

    /// `revert-buffer` of a PDF buffer: show what its file is now, whatever the watcher
    /// has seen (R122).
    pub(crate) fn pdf_revert(&mut self, buffer: BufferId) -> Result<(), WireError> {
        let doc = self.pdf_doc(buffer)?;
        let PdfSource::File(path) = doc.source.clone() else {
            return Err(pdf_error(
                "A PDF from a web page is not read again; reload the page for a new one",
            ));
        };
        let stamp = self
            .broker
            .files()
            .metadata(&path)
            .map_err(|e| pdf_error(e.message))?;
        let stamp = PdfStamp::of(&stamp);
        self.pdf.reload.seen(buffer, Some(stamp));
        self.pdf_file_changed(buffer, stamp);
        Ok(())
    }

    /// Look at every followed PDF now, on this thread, and reload those that changed and
    /// have settled, as the watcher and [`Editor::poll_background`] do between them. For
    /// tests, and for a host that wants an answer at once. Returns whether any was.
    pub fn pdf_check_files_now(&mut self) -> bool {
        self.pdf_reload_sync();
        let found = self.pdf.reload.look_now(self.broker.files());
        let mut changed = false;
        for (buffer, stamp) in found {
            changed |= self.pdf_file_changed(buffer, stamp);
        }
        changed
    }

    /// What the watcher and the searches' threads brought. Called from
    /// [`Editor::poll_background`]; returns whether anything shown changed.
    pub(crate) fn pdf_poll(&mut self) -> bool {
        let mut changed = false;
        for (buffer, stamp) in self.pdf.reload.take_found() {
            changed |= self.pdf_file_changed(buffer, stamp);
        }
        for done in self.pdf.sync.take() {
            changed |= self.pdf_sync_done(done);
        }
        self.pdf_reload_sync();
        changed
    }

    // ----- SyncTeX ---------------------------------------------------------------------------

    /// The PDF file of `buffer` and the SyncTeX file beside it.
    fn pdf_synctex(&self, buffer: BufferId) -> Result<(PathBuf, PathBuf), WireError> {
        let doc = self
            .pdf
            .docs
            .get(&buffer)
            .ok_or_else(|| pdf_error("This buffer does not show a PDF"))?;
        let PdfSource::File(pdf) = &doc.source else {
            return Err(pdf_error("A PDF from a web page has no SyncTeX file"));
        };
        let synctex = synctex::synctex_beside(self.broker.files(), pdf).ok_or_else(|| {
            let name = pdf.file_name().unwrap_or_default().to_string_lossy();
            pdf_error(format!(
                "No SyncTeX file beside {name}: compile it with -synctex=1"
            ))
        })?;
        Ok((pdf.clone(), synctex))
    }

    /// Run `search` on the SyncTeX file of `buffer`'s PDF on a thread of its own; what it
    /// finds comes back through [`Editor::poll_background`].
    fn pdf_sync_spawn(
        &mut self,
        buffer: BufferId,
        search: impl FnOnce(&[u8], &Path, u64, &crate::fs::FileAccess) -> SyncDone + Send + 'static,
        failed: impl FnOnce(SyncError, u64) -> SyncDone + Send + 'static,
    ) -> Result<(), WireError> {
        let (_, synctex) = self.pdf_synctex(buffer)?;
        let doc = self.pdf_doc(buffer)?;
        doc.sync_serial += 1;
        let serial = doc.sync_serial;
        let files = self.broker.files().clone();
        let inbox = self.pdf.sync.clone();
        let waker = self.broker.waker();
        std::thread::Builder::new()
            .name("edom-synctex".into())
            .spawn(move || {
                let base = synctex.parent().unwrap_or(Path::new("/")).to_owned();
                let done = match synctex::read_synctex(&files, &synctex) {
                    Ok(bytes) => search(&bytes, &base, serial, &files),
                    Err(error) => failed(error, serial),
                };
                inbox.push(done);
                if let Some(wake) = waker {
                    wake();
                }
            })
            .map(|_| ())
            .map_err(|e| pdf_error(format!("Cannot start the SyncTeX search: {e}")))
    }

    /// Backward search: the source line that made the point (`x`, `y`) of page `page`
    /// (from 0) of PDF buffer `buffer`, in the page's coordinates (y up), opened in a
    /// window and selected, as pdf-tools' `pdf-sync-backward-search` does (R125).
    pub fn pdf_sync_backward(
        &mut self,
        buffer: BufferId,
        page: usize,
        x: f32,
        y: f32,
    ) -> Result<(), WireError> {
        let doc = self.pdf_doc(buffer)?;
        let Some(height) = doc.text.page_height(page) else {
            return Err(pdf_error("That page of the PDF has not been read yet"));
        };
        if !(x.is_finite() && y.is_finite()) {
            return Err(pdf_error("Not a place on the page"));
        }
        let (x, down) = (f64::from(x), f64::from(height - y));
        self.pdf_sync_spawn(
            buffer,
            move |bytes, base, serial, _| SyncDone::Backward {
                buffer,
                serial,
                result: synctex::backward(bytes, base, page, x, down),
            },
            move |error, serial| SyncDone::Backward {
                buffer,
                serial,
                result: Err(error),
            },
        )
    }

    /// Forward search: show line `line` (1-based) of source file `file` in PDF buffer
    /// `buffer`, its cursor on it, as pdf-tools' `pdf-sync-forward-search` does (R126).
    /// The buffer need not be shown; the place is kept until its page has arrived, and
    /// across a reload of the PDF.
    pub fn pdf_sync_forward(
        &mut self,
        buffer: BufferId,
        file: &Path,
        line: usize,
    ) -> Result<(), WireError> {
        require(self, buffer)?;
        let file = file.to_owned();
        let (searched, failed) = (file.clone(), file);
        self.pdf_sync_spawn(
            buffer,
            move |bytes, base, serial, files| {
                // Names that differ only by links are the same file.
                SyncDone::Forward {
                    buffer,
                    serial,
                    result: synctex::forward(bytes, base, &searched, line, Some(files)),
                    file: searched,
                    line,
                }
            },
            move |error, serial| SyncDone::Forward {
                buffer,
                serial,
                file: failed,
                line,
                result: Err(error),
            },
        )
    }

    /// Act on what a search found.
    fn pdf_sync_done(&mut self, done: SyncDone) -> bool {
        match done {
            SyncDone::Backward {
                buffer,
                serial,
                result,
            } => {
                if self.pdf.docs.get(&buffer).map(|d| d.sync_serial) != Some(serial) {
                    return false;
                }
                match result {
                    Ok(Some(source)) => {
                        if let Err(error) = self.pdf_sync_visit(&source) {
                            self.set_message(format!("SyncTeX: {}", error.message));
                        }
                    }
                    Ok(None) => self.set_message("SyncTeX: no line of the source is here"),
                    Err(error) => self.set_message(format!("SyncTeX: {error}")),
                }
                true
            }
            SyncDone::Forward {
                buffer,
                serial,
                file,
                line,
                result,
            } => {
                let Some(doc) = self.pdf.docs.get_mut(&buffer) else {
                    return false;
                };
                if doc.sync_serial != serial {
                    return false;
                }
                match result {
                    Ok(Some(spot)) if spot.page < doc.text.page_count() || !doc.opened => {
                        // Shown once its page has arrived, after any reload under way.
                        let waiting = doc.reloading > 0
                            || doc.reload_cursor.is_some()
                            || !doc.text.has_page(spot.page);
                        if waiting {
                            doc.pending_spot = Some(spot);
                        } else {
                            show_spot(doc, spot);
                        }
                        self.pdf.dirty.insert(buffer);
                        true
                    }
                    Ok(_) => {
                        let name = crate::unicode::shown_name(
                            &file.file_name().unwrap_or_default().to_string_lossy(),
                            200,
                        );
                        let pdf = self.buffer_name(buffer).unwrap_or("the PDF").to_owned();
                        self.set_message(format!("SyncTeX: {name}:{line} is not in {pdf}"));
                        true
                    }
                    Err(error) => {
                        self.set_message(format!("SyncTeX: {error}"));
                        true
                    }
                }
            }
        }
    }

    /// Open the source a backward search found, at its line (and column), in a window of
    /// its own beside the PDF, and select it.
    fn pdf_sync_visit(&mut self, source: &SyncSource) -> Result<(), WireError> {
        let path = &source.path;
        // What the SyncTeX file names is the project's: shown cleaned, opened only when it
        // is a file here (R128).
        let shown = crate::unicode::shown_name(&self.abbreviate_path(path), 2000);
        match self.broker.files().metadata(path) {
            Ok(meta) if meta.kind == crate::fs::FileKind::File => {}
            _ => return Err(pdf_error(format!("{shown} is not there"))),
        }
        let target = self.visit_local_file(path)?;
        let window = match self
            .buffer_windows(target)
            .into_iter()
            .find(|w| self.window_workspace(*w) == Some(self.current_workspace()))
        {
            Some(window) => window,
            None => {
                let (window, _) = self.other_window_for_display()?;
                self.set_window_buffer(window, target)?;
                window
            }
        };
        self.select_window(window)?;
        let leaf = self.buf(target)?;
        let line = source
            .line
            .saturating_sub(1)
            .min(leaf.len_lines().saturating_sub(1));
        let start = leaf.line_start(line);
        let end = leaf.line_start((line + 1).min(leaf.len_lines())).max(start);
        let pos = match source.column {
            Some(column) => (start + column.saturating_sub(1)).min(end),
            None => start,
        };
        self.set_point(target, pos)?;
        self.set_message(format!("SyncTeX: {shown}:{}", source.line));
        Ok(())
    }

    /// `pdf-sync-backward-search` at the PDF's cursor.
    fn pdf_sync_backward_at_cursor(&mut self, buffer: BufferId) -> Result<(), WireError> {
        let doc = self.pdf_doc(buffer)?;
        let Some(rect) = doc.text.box_at(doc.cursor).filter(|r| !r.is_empty()) else {
            return Err(pdf_error(if doc.opened {
                "This PDF has no text"
            } else {
                "The PDF is not open yet"
            }));
        };
        let page = doc.cursor.page;
        self.pdf_sync_backward(buffer, page, rect.center_x(), rect.center_y())
    }
}

/// The SyncTeX commands of PDF buffers.
pub(super) fn install(ed: &mut Editor) {
    use Effect::Local;
    ed.define_command(
        Command::new(
            "pdf-sync-backward-search",
            Local,
            "Visit the line of the source (TeX) that made the text at the PDF's cursor, \
             found in the SyncTeX file beside the PDF (NAME.synctex.gz).",
            here!(),
        )
        .keys(&[(super::PDF_NORMAL_LAYER, "g d"), (PDF_LAYER, "C-c C-g")])
        .run(|ed, inv| {
            require(ed, inv.buffer)?;
            ed.pdf_sync_backward_at_cursor(inv.buffer)
        }),
    );
    ed.define_command(
        Command::new(
            "pdf-sync-backward-search-mouse",
            Local,
            "Visit the line of the source (TeX) that made the place last Command-clicked in a \
             PDF, found in the SyncTeX file beside it.",
            here!(),
        )
        .run(|ed, _| {
            let Some((buffer, page, x, y)) = ed.pdf.last_sync_click else {
                return Err(pdf_error("No PDF has been Command-clicked"));
            };
            ed.pdf_sync_backward(buffer, page, x, y)
        }),
    );
}
