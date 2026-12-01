//! Downloads of the host's web views, and the next PDF a page shows (WV-0053).
//!
//! The host's view downloads a response it cannot show, or one sent as an attachment, to a
//! temporary file and reports it ([`WebEvent::Downloaded`](super::WebEvent::Downloaded)).
//! The editor moves it into the downloads directory ([`Editor::set_downloads_dir`], the
//! shell's `~/Downloads`), under a name of its own, and says so; with no directory set
//! (tests, scripts) the file is removed and the echo area says it was not kept.
//!
//! **Capturing a PDF.** A feature can ask for the next PDF a page shows
//! ([`Editor::web_capture_pdf`]): the host is told ([`WebCommand::CapturePdf`]) and
//! downloads the page's next PDF in its main frame instead of showing it. When it arrives
//! [`Editor::web_pdf_arrived`] hands it to whoever asked, once, and the page shows PDFs
//! again. That function is the one place a PDF that arrived for a page is offered, so that
//! another way of getting a page's PDF can hand it on the same way. `helia-fetch-pdf` uses
//! it for a paywalled paper (HEL-0013); `web-save-next-pdf` keeps the PDF in the downloads
//! directory.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use edom_protocol::{BufferId, Effect};

use crate::command::Command;
use crate::editor::Editor;
use crate::here;
use crate::minibuffer::{AfterPrompt, Prompt};

use super::WebCommand;

/// A download the host finished: a temporary file the editor now owns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebDownload {
    /// Where it came from, after redirects.
    pub url: Option<String>,
    /// The temporary file.
    pub path: PathBuf,
    /// The response's `Content-Type`.
    pub content_type: Option<String>,
    /// The name the server or the URL suggested.
    pub name: String,
    /// The page's URL when the download began, which its question names
    /// (spec/web/browser-security.md#R79); `None` if the host did not say.
    pub page: Option<String>,
}

impl WebDownload {
    /// Whether it says it is a PDF: its type, or its name when the type says nothing.
    pub fn looks_like_pdf(&self) -> bool {
        let media = crate::net::media_type(self.content_type.as_deref());
        match media.as_deref() {
            Some("application/pdf" | "application/x-pdf") => true,
            None | Some("application/octet-stream" | "binary/octet-stream") => {
                let named = |s: &str| s.to_ascii_lowercase().ends_with(".pdf");
                named(&self.name) || self.url.as_deref().is_some_and(named)
            }
            Some(_) => false,
        }
    }
}

/// A PDF that arrived for a page buffer: a file the receiver now owns (it moves or
/// removes it), and the address it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfArrived {
    pub buffer: BufferId,
    pub url: Option<String>,
    pub path: PathBuf,
}

type Capture = Box<dyn FnOnce(&mut Editor, PdfArrived) + Send + Sync>;

/// What is waiting for a page's next PDF.
struct Armed {
    /// What it is for, as the echo area says it.
    what: String,
    then: Capture,
}

/// A finished download whose place the owner has not chosen yet (Q4).
#[derive(Debug, Clone)]
struct Unplaced {
    /// The page it came from: each page has at most [`UNPLACED_PER_PAGE`] waiting.
    page: BufferId,
    /// Whether that page was private: what is said of it stays out of `*Messages*`
    /// (spec/web/browser-security.md#R28).
    private: bool,
    /// The host of the page it came from, as the question names it.
    from: String,
    /// The host's temporary file.
    path: PathBuf,
    /// Its cleaned name.
    name: String,
}

#[derive(Default)]
pub(crate) struct Downloads {
    dir: Option<PathBuf>,
    armed: HashMap<BufferId, Armed>,
    /// The pages whose PDF fetch for edom's view, or capture, was asked for while they were
    /// private: what its end says is a private page's, though the page is gone by then
    /// (spec/web/browser-security.md#R94).
    pub(super) pdf_private: std::collections::HashSet<BufferId>,
    /// Downloads waiting for the question where to save them, oldest first.
    unplaced: std::collections::VecDeque<Unplaced>,
    /// The one being asked about, and the serial of its prompt.
    asking: Option<(u64, Unplaced)>,
    /// Copies to another volume under way: the name each took and its partial copy
    /// (R195, R197).
    copying: Arc<Mutex<Vec<(PathBuf, PathBuf)>>>,
}

/// The most characters of a download's name its question shows (R65).
const DOWNLOAD_NAME_SHOWN: usize = 60;

/// The most downloads that wait for the owner's answer; a later one is not kept.
const UNPLACED_MAX: usize = 32;

/// The most of them that come from one page, so that a page that downloads in a loop never
/// takes another page's place (spec/web/browser-security.md#R45).
const UNPLACED_PER_PAGE: usize = 3;

impl Downloads {
    pub(crate) fn forget(&mut self, buffer: BufferId) {
        self.armed.remove(&buffer);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A name for a file in a directory: no path separators, not hidden, not empty.
pub(crate) fn clean_name(name: &str) -> String {
    let name: String = name
        .chars()
        // Format characters (bidirectional overrides such as U+202E, zero widths) would
        // make `exe.pdf` of `fdp.exe` in a listing (SEC-0087).
        .filter(|c| !crate::unicode::hides_text(*c))
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '\0') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    // No name that hides itself (` .bashrc`, `. .profile`): leading dots and spaces go.
    let name = name
        .trim_start_matches(|c: char| c == '.' || c.is_whitespace())
        .trim_end();
    if name.is_empty() {
        "download".to_owned()
    } else {
        fit_name(name, DOWNLOAD_NAME_BYTES)
    }
}

/// The longest download name, in bytes (a file name may have 255).
pub const DOWNLOAD_NAME_BYTES: usize = 240;

/// `name` cut to `max` bytes at a character's end, its extension kept.
fn fit_name(name: &str, max: usize) -> String {
    if name.len() <= max {
        return name.to_owned();
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && ext.len() <= 16 => (stem, format!(".{ext}")),
        _ => (name, String::new()),
    };
    let room = max.saturating_sub(ext.len());
    let mut cut = room.min(stem.len());
    while !stem.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}{ext}", &stem[..cut])
}

impl Editor {
    /// Where downloads of web pages are kept (`~/Downloads` in the app). `None`, the
    /// default, keeps none.
    pub fn set_downloads_dir(&mut self, dir: Option<PathBuf>) {
        self.browser.web.downloads.dir = dir;
    }

    pub fn downloads_dir(&self) -> Option<&Path> {
        self.browser.web.downloads.dir.as_deref()
    }

    /// Ask for the next PDF web page `buffer` shows: it is downloaded instead of shown and
    /// handed to `then` once. `what` says what for. Replaces what waited for the page.
    pub fn web_capture_pdf(
        &mut self,
        buffer: BufferId,
        what: impl Into<String>,
        then: impl FnOnce(&mut Editor, PdfArrived) + Send + Sync + 'static,
    ) {
        self.web_note_pdf_privacy(buffer);
        self.browser.web.downloads.armed.insert(
            buffer,
            Armed {
                what: what.into(),
                then: Box::new(then),
            },
        );
        self.web_command(WebCommand::CapturePdf { buffer, on: true });
    }

    /// Stop waiting for page `buffer`'s next PDF; what it waited for, if anything.
    /// Note whether page `buffer` is private as its PDF fetch starts (R94).
    pub(super) fn web_note_pdf_privacy(&mut self, buffer: BufferId) {
        if self.is_web_page(buffer) && self.web_profile(buffer) == crate::PRIVATE_PROFILE {
            self.browser.web.downloads.pdf_private.insert(buffer);
        }
    }

    pub fn web_capture_pdf_cancel(&mut self, buffer: BufferId) -> Option<String> {
        let armed = self.browser.web.downloads.armed.remove(&buffer)?;
        self.web_command(WebCommand::CapturePdf { buffer, on: false });
        Some(armed.what)
    }

    /// What page `buffer`'s next PDF is for, if something waits for it.
    pub fn web_capturing_pdf(&self, buffer: BufferId) -> Option<&str> {
        self.browser
            .web
            .downloads
            .armed
            .get(&buffer)
            .map(|a| a.what.as_str())
    }

    /// The pages whose next PDF something waits for.
    pub fn web_capturing_pages(&self) -> Vec<BufferId> {
        let mut pages: Vec<BufferId> = self.browser.web.downloads.armed.keys().copied().collect();
        pages.sort_unstable();
        pages
    }

    /// A PDF arrived for page `arrived.buffer`: hand it to what waited for it, which then
    /// owns the file. Returns false, leaving the file to the caller, when nothing did.
    pub fn web_pdf_arrived(&mut self, arrived: PdfArrived) -> bool {
        let Some(armed) = self.browser.web.downloads.armed.remove(&arrived.buffer) else {
            return false;
        };
        self.web_command(WebCommand::CapturePdf {
            buffer: arrived.buffer,
            on: false,
        });
        (armed.then)(self, arrived);
        true
    }

    /// The host finished a download for page `buffer`.
    pub(crate) fn web_downloaded(&mut self, buffer: BufferId, download: WebDownload) {
        if download.looks_like_pdf()
            && self.web_pdf_arrived(PdfArrived {
                buffer,
                url: download.url.clone(),
                path: download.path.clone(),
            })
        {
            return;
        }
        let name = clean_name(&download.name);
        // With no downloads directory (tests, scripts) nothing is kept, as before.
        if self.browser.web.downloads.dir.is_none() {
            self.web_keep_download(&download.path, &name);
            return;
        }
        // See spec/web/browser-security#R24.
        // Every download asks where to save it (the owner's decision, Q4).
        // The page it began on, not the one shown when it ended (R79); a file of another
        // site is said as well.
        let began = download
            .page
            .as_deref()
            .and_then(|page| url::Url::parse(page).ok())
            .filter(|u| u.host_str().is_some())
            .or_else(|| self.page_shown_url(buffer));
        let page_host = began.as_ref().and_then(|u| u.host_str().map(str::to_owned));
        let file_host = download
            .url
            .as_deref()
            .and_then(|u| url::Url::parse(u).ok())
            .and_then(|u| u.host_str().map(str::to_owned));
        let from = match (page_host, file_host) {
            (Some(page), Some(file)) if !file.eq_ignore_ascii_case(&page) => {
                format!("{page} (file from {file})")
            }
            (Some(page), _) => page,
            (None, Some(file)) => file,
            (None, None) => "a page".to_owned(),
        };
        let private = self.web_profile(buffer) == crate::PRIVATE_PROFILE;
        let files = self.broker.files().clone();
        let downloads = &mut self.browser.web.downloads;
        let of_page = downloads
            .unplaced
            .iter()
            .chain(downloads.asking.as_ref().map(|(_, u)| u))
            .filter(|u| u.page == buffer)
            .count();
        if downloads.unplaced.len() >= UNPLACED_MAX || of_page >= UNPLACED_PER_PAGE {
            let _ = files.remove_file(&download.path);
            remove_temp_dir(&files, &download.path);
            self.privately_if(private, |ed| {
                ed.set_message(format!(
                    "{name} was not kept: too many downloads wait for an answer"
                ));
            });
            return;
        }
        downloads.unplaced.push_back(Unplaced {
            page: buffer,
            private,
            from,
            path: download.path,
            name,
        });
        self.web_downloads_ask_next();
    }

    /// How many finished downloads wait for the question where to keep them, the one being
    /// asked about included: what a quit would lose (spec/web/browser.md#R193).
    /// Downloads being copied to another volume now: what a quit would lose
    /// (spec/web/browser.md#R197).
    pub(crate) fn web_downloads_copying(&self) -> usize {
        lock(&self.browser.web.downloads.copying).len()
    }

    /// A quit goes on while downloads are being copied: the empty files holding their
    /// names and their partial copies go; each download stays where R196 keeps it
    /// (spec/web/browser.md#R197).
    pub(crate) fn web_downloads_abandon_copies(&mut self) {
        let files = self.broker.files().clone();
        for (target, part) in lock(&self.browser.web.downloads.copying).drain(..) {
            let _ = files.remove_file(&part);
            if files.metadata(&target).is_ok_and(|m| m.len == 0) {
                let _ = files.remove_file(&target);
            }
        }
    }

    pub(crate) fn web_downloads_waiting(&self) -> usize {
        let downloads = &self.browser.web.downloads;
        downloads.unplaced.len() + usize::from(downloads.asking.is_some())
    }

    /// Ask where to save the next download that waits, if no prompt is open.
    fn web_downloads_ask_next(&mut self) {
        if self.minibuffer().is_some() || self.browser.web.downloads.asking.is_some() {
            return;
        }
        let Some(unplaced) = self.browser.web.downloads.unplaced.pop_front() else {
            return;
        };
        let Some(dir) = self.browser.web.downloads.dir.clone() else {
            self.web_download_not_kept(&unplaced);
            return;
        };
        let initial = format!(
            "{}/{}",
            self.abbreviate_path(&dir).trim_end_matches('/'),
            unplaced.name
        );
        // The page's host first, and the name the server chose cut after it, its runs of
        // spaces as one: a name cannot say it comes from another site (R65). The input
        // holds the whole name.
        let words: Vec<&str> = unplaced.name.split_whitespace().collect();
        let shown = crate::unicode::shown_name(&words.join(" "), DOWNLOAD_NAME_SHOWN);
        let question = format!("From {}, save {shown} to: ", unplaced.from);
        let answering = unplaced.clone();
        let completion_dir = dir.clone();
        let prompt = Prompt::call(question, move |ed, typed| {
            let private = answering.private;
            ed.privately_if(private, |ed| {
                ed.web_download_answered(&answering, typed, &dir)
            })
        })
        .keep_order()
        .completion(crate::files::PathCompletion {
            dir: completion_dir,
        })
        .initial_input(initial)
        .owner_only();
        match self.prompt(prompt) {
            Ok(()) => {
                let serial = self.minibuffer().map_or(0, |active| active.serial());
                self.browser.web.downloads.asking = Some((serial, unplaced));
            }
            Err(_) => self.browser.web.downloads.unplaced.push_front(unplaced),
        }
    }

    /// After a command: a download whose question was left unanswered is not kept, and
    /// the next one is asked about.
    pub(crate) fn web_downloads_after_command(&mut self) {
        if self.minibuffer.accepted.is_some() {
            return;
        }
        let serial = self.minibuffer().map(|active| active.serial());
        let left = matches!(
            &self.browser.web.downloads.asking,
            Some((asked, _)) if serial != Some(*asked)
        );
        if left {
            if let Some((_, unplaced)) = self.browser.web.downloads.asking.take() {
                let private = unplaced.private;
                self.privately_if(private, |ed| ed.web_download_not_kept(&unplaced));
            }
        }
        self.web_downloads_ask_next();
    }

    /// The owner answered where to save `answering` with `typed`.
    fn web_download_answered(
        &mut self,
        answering: &Unplaced,
        typed: &str,
        dir: &Path,
    ) -> Result<AfterPrompt, crate::WireError> {
        let ed = self;
        ed.browser.web.downloads.asking = None;
        let typed = typed.trim();
        if typed.is_empty() {
            ed.web_download_not_kept(answering);
            return Ok(AfterPrompt::Done);
        }
        let mut target = ed.expand_path(typed, dir);
        let files = ed.broker.files().clone();
        if files
            .metadata(&target)
            .is_ok_and(|m| m.kind == crate::fs::FileKind::Dir)
        {
            target = target.join(&answering.name);
        }
        let (Some(parent), Some(name)) = (
            target.parent().map(Path::to_path_buf),
            target.file_name().map(|n| clean_name(&n.to_string_lossy())),
        ) else {
            ed.web_download_not_kept(answering);
            return Ok(AfterPrompt::Done);
        };
        ed.web_keep_download_in(&answering.path, &parent, &name);
        Ok(AfterPrompt::Done)
    }

    /// The owner chose not to keep `unplaced`: its temporary file goes.
    fn web_download_not_kept(&mut self, unplaced: &Unplaced) {
        let files = self.broker.files().clone();
        let _ = files.remove_file(&unplaced.path);
        remove_temp_dir(&files, &unplaced.path);
        self.set_message(format!("{} was not kept", unplaced.name));
    }

    /// Move the temporary file `path` into the downloads directory as `name` (or `name (2)`
    /// and so on when that is taken), and say where; with no directory, remove it.
    pub(crate) fn web_keep_download(&mut self, path: &Path, name: &str) {
        let files = self.broker.files().clone();
        let Some(dir) = self.browser.web.downloads.dir.clone() else {
            let _ = files.remove_file(path);
            remove_temp_dir(&files, path);
            self.set_message(format!(
                "{name} was downloaded but not kept: no downloads directory is set"
            ));
            return;
        };
        self.web_keep_download_in(path, &dir, name);
    }

    /// Move the temporary file `path` into `dir` as `name` (or `name (2)` and so on when
    /// that is taken: nothing is replaced), and say where.
    fn web_keep_download_in(&mut self, path: &Path, dir: &Path, name: &str) {
        // Said for a private page's download: what is said when the copy ends, after the
        // event, stays out of `*Messages*` too (R72).
        let private = self.messages_private();
        let files = self.broker.files().clone();
        let dir = dir.to_path_buf();
        // The name taken on another volume, to be copied onto off this thread (R195).
        let mut copy_to: Option<(PathBuf, PathBuf)> = None;
        let kept = files
            .create_dir_all(&dir)
            .map_err(|e| e.message)
            .and_then(|()| {
                // The name is taken first, exclusively, and the file moved onto it: a
                // file made there between the look and the move is never replaced.
                for _ in 0..16 {
                    let target = free_name(&files, &dir, name);
                    match files.create_new(&target, &[]) {
                        Ok(()) => {
                            return match files.rename(path, &target) {
                                Ok(()) => Ok(target),
                                // The downloads directory is on another volume: copied
                                // there with its quarantine, then the download removed
                                // (spec/web/browser.md#R191).
                                // The name stays taken until the copy is in place: the
                                // copy is made under a fresh name beside it and renamed
                                // over the empty file (D39).
                                Err(e) if e.message.contains("(os error 18)") => {
                                    let copy = dir.join(format!(
                                        ".{}.edom-{}.part",
                                        target
                                            .file_name()
                                            .map(|n| n.to_string_lossy().into_owned())
                                            .unwrap_or_default(),
                                        std::process::id()
                                    ));
                                    copy_to = Some((target.clone(), copy));
                                    Ok(target)
                                }
                                Err(e) => {
                                    let _ = files.remove_file(&target);
                                    Err(e.message)
                                }
                            };
                        }
                        Err(e) if e.kind == crate::fs::FsErrorKind::AlreadyExists => {}
                        Err(e) => return Err(e.message),
                    }
                }
                Err("no free name in the downloads directory".to_owned())
            });
        // Gigabytes to an external disk, or a volume that stopped answering: the copy is
        // made on a thread of its own, the name staying taken meanwhile (R195).
        if let (Ok(_), Some((target, copy))) = (&kept, copy_to) {
            let hub = self.remote.hub.clone();
            let (path, name) = (path.to_path_buf(), name.to_owned());
            let held_at = path.clone();
            let shown = self.abbreviate_path(&target);
            self.set_message(format!("Copying {name} to {shown}..."));
            let copying = self.browser.web.downloads.copying.clone();
            lock(&copying).push((target.clone(), copy.clone()));
            let (failed_files, failed_target, failed_copy) =
                (files.clone(), target.clone(), copy.clone());
            let started = std::thread::Builder::new()
                .name("edom-download-copy".to_owned())
                .spawn(move || {
                    let copied = files
                        .copy_keeping_attributes(&path, &copy)
                        .and_then(|()| files.rename(&copy, &target));
                    lock(&copying).retain(|(t, _)| *t != target);
                    let result = match copied {
                        Ok(()) => {
                            let _ = files.remove_file(&path);
                            remove_temp_dir(&files, &path);
                            Ok(target)
                        }
                        // The partial copy and the name go; the download stays where it
                        // is, to be kept by hand: it may be the answer to a form or a
                        // link that works once (R196).
                        Err(e) => {
                            let _ = files.remove_file(&copy);
                            let _ = files.remove_file(&target);
                            Err((e.message, path))
                        }
                    };
                    hub.post(Box::new(move |ed: &mut Editor| {
                        ed.privately_if(private, |ed| match result {
                            Ok(target) => {
                                let shown = ed.abbreviate_path(&target);
                                ed.set_message(format!("Downloaded {shown}"));
                            }
                            Err((message, kept)) => {
                                let kept = ed.abbreviate_path(&kept);
                                ed.set_message(format!(
                                    "{name} was downloaded but not kept: {message}; it is in {kept}"
                                ))
                            }
                        })
                    }));
                });
            if started.is_err() {
                lock(&self.browser.web.downloads.copying).retain(|(t, _)| *t != failed_target);
                let _ = failed_files.remove_file(&failed_copy);
                let _ = failed_files.remove_file(&failed_target);
                let kept = self.abbreviate_path(&held_at);
                self.set_message(format!(
                    "The download was not kept: no thread to copy it on; it is in {kept}"
                ));
            }
            return;
        }
        match kept {
            Ok(target) => {
                // Gone already after a rename.
                let _ = files.remove_file(path);
                remove_temp_dir(&files, path);
                let shown = self.abbreviate_path(&target);
                self.set_message(format!("Downloaded {shown}"));
            }
            Err(message) => {
                let _ = files.remove_file(path);
                remove_temp_dir(&files, path);
                self.set_message(format!("{name} was downloaded but not kept: {message}"));
            }
        }
    }

    /// A download failed.
    pub(crate) fn web_download_failed(&mut self, url: Option<String>, message: &str) {
        self.set_message(match url {
            Some(url) => format!("Downloading {} failed: {message}", super::shown_url(&url)),
            None => format!("A download failed: {message}"),
        });
    }
}

/// `name` in `dir`, or `stem (2).ext` and so on, the first that does not exist; after
/// 10,000 of those, a name with the time in it, never one that exists (SEC-0087: the
/// first name was taken, and renaming onto it replaced a file).
fn free_name(files: &crate::fs::FileAccess, dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if files.metadata(&first).is_err() {
        return first;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, format!(".{ext}")),
        _ => (name, String::new()),
    };
    if let Some(free) = (2..10_000)
        .map(|n| dir.join(format!("{stem} ({n}){ext}")))
        .find(|p| files.metadata(p).is_err())
    {
        return free;
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    (0u32..)
        .map(|n| dir.join(format!("{stem} ({nanos}-{n}){ext}")))
        .find(|p| files.metadata(p).is_err())
        .unwrap_or_else(|| dir.join(format!("{stem} ({nanos}){ext}")))
}

/// The host puts each download in a directory of its own under `edom-downloads` in the
/// temporary directory: remove it once its file is gone.
pub fn remove_temp_dir(files: &crate::fs::FileAccess, path: &Path) {
    let Some(dir) = path.parent() else { return };
    let under = dir
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|n| n == "edom-downloads");
    if under && files.list(dir, 1).is_ok_and(|l| l.is_empty()) {
        let _ = files.remove_tree(dir);
    }
}

pub(crate) fn install(ed: &mut Editor) {
    ed.define_command(
        Command::new(
            "web-pdf-open",
            Effect::External,
            "Open the PDF this page shows in edom's own PDF view, with its keys, search and \
             text. A page's PDF is shown by WebKit's viewer, in WebKit's sandbox, until this \
             is asked for.",
            here!(),
        )
        .keys(&[
            (super::WEB_NORMAL_LAYER, "g P"),
            (super::WEB_EMACS_LAYER, "C-c C-d"),
        ])
        .run(|ed, inv| {
            // See spec/web/browser-security#R22.
            super::require_web(ed, inv.buffer)?;
            let url = ed
                .page(inv.buffer)
                .map(|p| p.url().to_owned())
                .filter(|u| !u.is_empty())
                .ok_or_else(|| super::web_error("The page has no address yet"))?;
            ed.web_note_pdf_privacy(inv.buffer);
            ed.web_command(WebCommand::OpenPdf {
                buffer: inv.buffer,
                url: url.clone(),
            });
            let shown = super::shown_url(&url);
            ed.set_message(format!("Opening {shown} in edom's PDF view"));
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "web-save-next-pdf",
            Effect::External,
            "Keep the next PDF this page shows in the downloads directory instead of showing it. \
             Run again before it comes to show PDFs again.",
            here!(),
        )
        .run(|ed, inv| {
            super::require_web(ed, inv.buffer)?;
            if ed.web_capture_pdf_cancel(inv.buffer).is_some() {
                ed.set_message("The page shows PDFs again");
                return Ok(());
            }
            ed.web_capture_pdf(inv.buffer, "the downloads directory", |ed, arrived| {
                let name = arrived
                    .url
                    .as_deref()
                    .and_then(|u| url::Url::parse(u).ok())
                    .and_then(|u| {
                        u.path_segments()
                            .and_then(|mut s| s.next_back().map(str::to_owned))
                    })
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| "download.pdf".to_owned());
                let mut name = clean_name(&name);
                if !name.to_ascii_lowercase().ends_with(".pdf") {
                    name.push_str(".pdf");
                }
                ed.web_keep_download(&arrived.path, &name);
            });
            ed.set_message(
                "The next PDF this page shows goes to the downloads directory \
                 (web-save-next-pdf again to cancel)",
            );
            Ok(())
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SEC-0087: with `name` and `name (2)` to `name (9999)` all taken, the name is a new
    /// one, not the first (which renaming would have replaced).
    // spec: web/browser#R103
    #[test]
    fn a_free_name_is_never_one_that_exists() {
        let fs = crate::fs::MemFs::new();
        for n in 2..10_000 {
            fs.add_file(format!("/d/a ({n}).txt"), "");
        }
        fs.add_file("/d/a.txt", "taken");
        let files = crate::fs::FileAccess::new(std::sync::Arc::new(fs));
        let free = free_name(&files, Path::new("/d"), "a.txt");
        assert!(files.metadata(&free).is_err(), "{free:?}");
        assert_ne!(free, Path::new("/d/a.txt"));
        assert!(free.to_string_lossy().ends_with(".txt"), "{free:?}");
    }

    // spec: web/browser#R103
    #[test]
    fn names_are_kept_inside_the_directory() {
        assert_eq!(clean_name("../../etc/passwd"), "_.._etc_passwd");
        // SEC-0087: a right-to-left override would show `invoice\u{202E}fdp.exe` as
        // `invoiceexe.pdf`.
        assert_eq!(clean_name("invoice\u{202E}fdp.exe"), "invoicefdp.exe");
        assert_eq!(clean_name("a\u{200B}b\u{2066}c\u{FEFF}.txt"), "abc.txt");
        assert_eq!(clean_name("\u{202E}\u{200F}"), "download");
        assert_eq!(clean_name(".hidden"), "hidden");
        assert_eq!(clean_name("  "), "download");
        assert_eq!(clean_name("paper.pdf"), "paper.pdf");
    }

    // spec: web/browser#R100, web/browser#R101, web/browser#R102, web/browser#R104
    #[test]
    fn a_download_says_whether_it_is_a_pdf() {
        let d = |ct: Option<&str>, name: &str| WebDownload {
            page: None,
            url: Some("https://x.org/get?id=1".to_owned()),
            path: PathBuf::from("/tmp/x"),
            content_type: ct.map(str::to_owned),
            name: name.to_owned(),
        };
        assert!(d(Some("application/pdf"), "x").looks_like_pdf());
        assert!(d(Some("application/octet-stream"), "a.PDF").looks_like_pdf());
        assert!(d(None, "a.pdf").looks_like_pdf());
        assert!(!d(Some("text/html"), "a.pdf").looks_like_pdf());
        assert!(!d(Some("application/zip"), "a.zip").looks_like_pdf());
    }
}
