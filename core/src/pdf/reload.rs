//! PDF buffers that follow their file (spec/web/pdf.md R5, revised, and R121 to R123): when a
//! program rewrites the PDF a buffer shows (latexmk, typst, make, anything), the buffer
//! shows the new one, on the page and at the zoom it was at.
//!
//! A thread of its own looks at each watched PDF every [`PDF_RELOAD_INTERVAL`] with one
//! `stat`. A change is taken only once the file has settled: the same size and time on two
//! looks at least [`PDF_RELOAD_QUIET_NS`] apart, its time that long ago, and its bytes a
//! whole PDF (`%PDF-` at the start, `%%EOF` in its last 2 KiB). A writer that writes the
//! file in place (pdfTeX) is waited for; one that writes another file and renames it over
//! (latexmk's `-pvc` with some engines, typst) is seen as a change when the rename is done;
//! the file missing for a moment between is not a change. What it finds goes to the
//! editor's thread through the waker, which asks the host to reload the view
//! ([`super::PdfCommand::Reload`]).

use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use edom_protocol::BufferId;

use crate::browse::BackgroundWaker;
use crate::fs::{FileAccess, FileKind, Metadata};

/// How often the watched PDFs are looked at.
pub const PDF_RELOAD_INTERVAL: Duration = Duration::from_millis(250);
/// How long a PDF must stay as it is before it is taken as written: 250 ms.
pub const PDF_RELOAD_QUIET_NS: i64 = 250_000_000;
/// PDFs up to this size are read to check that they are whole: 256 MiB. A larger one is
/// taken once it has stayed as it is for [`PDF_RELOAD_SETTLE_NS`].
pub const PDF_RELOAD_READ_MAX: u64 = 256 << 20;
/// How long a PDF too large to read must stay as it is: one second.
pub const PDF_RELOAD_SETTLE_NS: i64 = 1_000_000_000;
/// The end of a whole PDF is looked for in its last this many bytes.
const PDF_TAIL: usize = 2048;

/// What a PDF file was when it was looked at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PdfStamp {
    mtime_ns: Option<i64>,
    len: u64,
}

impl PdfStamp {
    pub(crate) fn of(metadata: &Metadata) -> PdfStamp {
        PdfStamp {
            mtime_ns: metadata.modified_ns,
            len: metadata.len,
        }
    }
}

/// One watched PDF.
#[derive(Debug, Clone)]
pub(crate) struct PdfWatch {
    pub(crate) buffer: BufferId,
    pub(crate) path: PathBuf,
    /// What the buffer shows: the file as it was opened or last reloaded.
    pub(crate) seen: Option<PdfStamp>,
    /// A change seen, and when it was first seen as it is now (the files' clock).
    pending: Option<(PdfStamp, i64)>,
}

impl PdfWatch {
    pub(crate) fn new(buffer: BufferId, path: PathBuf, seen: Option<PdfStamp>) -> PdfWatch {
        PdfWatch {
            buffer,
            path,
            seen,
            pending: None,
        }
    }
}

/// Whether the PDF at `path`, `len` bytes long, is whole: it starts as a PDF does and ends
/// with `%%EOF` (and perhaps a line end or a little trailing junk). An image that has
/// settled is taken as whole: its formats have no common end to look for.
fn whole(files: &FileAccess, path: &std::path::Path, len: u64) -> bool {
    if len > PDF_RELOAD_READ_MAX || super::is_image_path(path) {
        return true;
    }
    let Ok(bytes) = files.read(path, PDF_RELOAD_READ_MAX) else {
        return false;
    };
    let tail = &bytes[bytes.len().saturating_sub(PDF_TAIL)..];
    bytes.starts_with(b"%PDF-") && tail.windows(5).any(|w| w == b"%%EOF")
}

/// Look at `watch` at `now` (the files' clock): the new stamp when the file has changed
/// from what the buffer shows and has settled. Updates the watch's `pending` and `seen`.
pub(crate) fn look(files: &FileAccess, watch: &mut PdfWatch, now: i64) -> Option<PdfStamp> {
    let metadata = match files.metadata(&watch.path) {
        Ok(metadata) if metadata.kind == FileKind::File => metadata,
        // Gone (perhaps for a moment, between a write and a rename), or not a file: what
        // the buffer shows stays, and nothing is pending.
        _ => {
            watch.pending = None;
            return None;
        }
    };
    let stamp = PdfStamp::of(&metadata);
    if Some(stamp) == watch.seen {
        watch.pending = None;
        return None;
    }
    match watch.pending {
        Some((pending, since)) if pending == stamp => {
            let quiet = now.saturating_sub(since) >= PDF_RELOAD_QUIET_NS;
            let age = metadata.modified_ns.map(|t| now.saturating_sub(t));
            let old = age.is_none_or(|age| age >= PDF_RELOAD_QUIET_NS);
            let settled = metadata.len <= PDF_RELOAD_READ_MAX
                || age.is_none_or(|age| age >= PDF_RELOAD_SETTLE_NS);
            if quiet && old && settled && whole(files, &watch.path, metadata.len) {
                watch.seen = Some(stamp);
                watch.pending = None;
                return Some(stamp);
            }
            None
        }
        _ => {
            watch.pending = Some((stamp, now));
            None
        }
    }
}

/// What the editor shares with the watcher.
#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

#[derive(Default)]
struct State {
    watch: Vec<PdfWatch>,
    files: Option<FileAccess>,
    found: Vec<(BufferId, PdfStamp)>,
    stop: bool,
}

fn lock(shared: &Shared) -> MutexGuard<'_, State> {
    shared.state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The editor's side of the watcher.
#[derive(Default)]
pub(crate) struct PdfReload {
    shared: Arc<Shared>,
    started: bool,
}

impl Drop for PdfReload {
    fn drop(&mut self) {
        lock(&self.shared).stop = true;
        self.shared.wake.notify_all();
    }
}

impl PdfReload {
    /// The buffers watched now.
    pub(crate) fn watched(&self) -> Vec<BufferId> {
        lock(&self.shared).watch.iter().map(|w| w.buffer).collect()
    }

    /// Watch exactly `wanted` (a buffer, its file and what it shows), keeping what is
    /// known of those watched already; start the thread when there is something to watch
    /// and a way to wake the editor.
    pub(crate) fn set(
        &mut self,
        wanted: Vec<PdfWatch>,
        files: FileAccess,
        waker: Option<BackgroundWaker>,
    ) {
        let empty = wanted.is_empty();
        {
            let mut state = lock(&self.shared);
            let old = std::mem::take(&mut state.watch);
            state.watch = wanted
                .into_iter()
                .map(|w| {
                    old.iter()
                        .find(|o| o.buffer == w.buffer && o.path == w.path)
                        .cloned()
                        .unwrap_or(w)
                })
                .collect();
            state.files = Some(files);
        }
        if !empty && !self.started {
            if let Some(waker) = waker {
                let shared = self.shared.clone();
                self.started = std::thread::Builder::new()
                    .name("edom-pdf-reload".into())
                    .spawn(move || watch(&shared, &waker))
                    .is_ok();
            }
        }
    }

    /// The buffer now shows what its file is (`stamp`): reloaded by the owner.
    pub(crate) fn seen(&self, buffer: BufferId, stamp: Option<PdfStamp>) {
        let mut state = lock(&self.shared);
        for w in state.watch.iter_mut().filter(|w| w.buffer == buffer) {
            w.seen = stamp;
            w.pending = None;
        }
    }

    /// What the thread found since the last call.
    pub(crate) fn take_found(&self) -> Vec<(BufferId, PdfStamp)> {
        std::mem::take(&mut lock(&self.shared).found)
    }

    /// Look at every watched PDF now, on this thread: for tests and a host that wants an
    /// answer at once.
    pub(crate) fn look_now(&self, files: &FileAccess) -> Vec<(BufferId, PdfStamp)> {
        let now = files.now_ns();
        let mut state = lock(&self.shared);
        let mut found = std::mem::take(&mut state.found);
        for w in &mut state.watch {
            if let Some(stamp) = look(files, w, now) {
                found.push((w.buffer, stamp));
            }
        }
        found
    }
}

/// The watcher's loop: every interval, look at every watched PDF, and hand the editor what
/// changed. Ends when the editor goes.
fn watch(shared: &Shared, waker: &BackgroundWaker) {
    let mut guard = lock(shared);
    loop {
        if guard.stop {
            return;
        }
        guard = shared
            .wake
            .wait_timeout(guard, PDF_RELOAD_INTERVAL)
            .unwrap_or_else(PoisonError::into_inner)
            .0;
        if guard.stop {
            return;
        }
        let (mut watch, files) = (guard.watch.clone(), guard.files.clone());
        drop(guard);
        let before: Vec<Option<PdfStamp>> = watch.iter().map(|w| w.seen).collect();
        let mut looked = Vec::new();
        if let Some(files) = files {
            let now = files.now_ns();
            for w in &mut watch {
                looked.push(look(&files, w, now));
            }
        }
        guard = lock(shared);
        // What was learnt goes back to the list, unless the editor changed that watch
        // meanwhile (a reload of its own, the buffer gone).
        let mut found = Vec::new();
        for ((after, seen), change) in watch.into_iter().zip(before).zip(looked) {
            if let Some(w) = guard
                .watch
                .iter_mut()
                .find(|w| w.buffer == after.buffer && w.path == after.path && w.seen == seen)
            {
                w.seen = after.seen;
                w.pending = after.pending;
                if let Some(stamp) = change {
                    found.push((w.buffer, stamp));
                }
            }
        }
        let any = !found.is_empty();
        guard.found.extend(found);
        if any {
            drop(guard);
            waker();
            guard = lock(shared);
        }
    }
}
