//! Sharing what a buffer shows with the system's share sheet (WV-0056): AirDrop,
//! Messages, Mail, Notes and the rest that macOS offers.
//!
//! - **`share`** asks the host to open the system's share picker for what the current
//!   buffer shows; **`share-airdrop`** goes straight to AirDrop.
//! - **What is shared** ([`Editor::share_item`]): a web page's address (with its title as
//!   the subject); a PDF buffer's file, under a readable name (a PDF from the web is kept
//!   in a temporary file named for the host, so it is shared as the name the server gave
//!   it, or the last part of its address); the file a buffer visits, as saved. Anything
//!   else is refused and said.
//! - **The host** takes the [`ShareRequest`]s with [`Editor::take_share_requests`], shows
//!   the system's picker (or AirDrop's), makes a copy of a file under the name asked for
//!   when the file's own name differs, and says how it ended with
//!   [`Editor::share_finished`]. Without a host that can share
//!   ([`Editor::set_share_host`]) the commands say so and queue nothing.
//!
//! The commands are `external`: what they send leaves the machine. A Lisp command of a
//! weaker class may not run them (`run-command`, [`edom_protocol::Effect::permits`]), and
//! nothing leaves without the owner choosing where in the system's own window.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use edom_protocol::{BufferId, Effect, WireError};

use crate::command::Command;
use crate::editor::Editor;
use crate::here;
use crate::pdf::PdfSource;

/// Error kind of a share that cannot be made.
pub const SHARE_ERROR: &str = "share-error";

/// The name a PDF is shared under when nothing better is known.
const PDF_FALLBACK_NAME: &str = "document.pdf";
/// The longest file name a share is given, in bytes (APFS allows 255).
const NAME_MAX: usize = 200;

/// Where a share goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShareService {
    /// The system's share picker: the owner chooses (AirDrop, Messages, Mail, ...).
    Picker,
    /// AirDrop, without the picker.
    AirDrop,
}

/// What is shared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShareItem {
    /// A web address (`http:` or `https:`).
    Url(String),
    /// A local file, shared under `name`. When `path`'s own file name is not `name`, the
    /// host shares a copy named `name` and removes it when the share is over.
    File { path: PathBuf, name: String },
}

/// A share the host is to start ([`Editor::take_share_requests`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareRequest {
    /// Names the share in [`Editor::share_finished`].
    pub id: u64,
    /// The buffer whose content it is: the host anchors the picker at its window.
    pub buffer: BufferId,
    pub service: ShareService,
    pub item: ShareItem,
    /// A subject for services that take one (Mail): a page's title.
    pub subject: Option<String>,
}

/// How a share ended, as the host reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShareOutcome {
    /// Sent with the service of this name ("AirDrop", "Messages").
    Shared { service: String },
    /// The service could not send it.
    Failed(String),
    /// The owner closed the picker, or the service's window, without sending.
    Cancelled,
}

/// The shares asked for and not yet over.
#[derive(Debug, Default)]
pub(crate) struct Shares {
    host: bool,
    next: u64,
    requests: Vec<ShareRequest>,
    /// What each share sends, for the message when it ends.
    open: HashMap<u64, String>,
}

fn share_error(message: impl Into<String>) -> WireError {
    WireError::new(SHARE_ERROR, message)
}

/// `name` made fit to be a file's name: no `/`, `:` or control characters, no leading
/// dots, not empty, at most [`NAME_MAX`] bytes, ending in `.pdf` when `pdf`.
pub fn share_file_name(name: &str, pdf: bool) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '/' | ':' | '\\' => '-',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    let trimmed = cleaned.trim().trim_start_matches('.').trim();
    let mut name = if trimmed.is_empty() {
        if pdf {
            PDF_FALLBACK_NAME.to_owned()
        } else {
            "file".to_owned()
        }
    } else {
        trimmed.to_owned()
    };
    let has_pdf = Path::new(&name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"));
    let suffix = if pdf && !has_pdf { ".pdf" } else { "" };
    if name.len() + suffix.len() > NAME_MAX {
        // Keep the extension: cut the stem.
        let (stem, ext) = match name.rfind('.') {
            Some(dot) if dot > 0 && suffix.is_empty() => {
                (name[..dot].to_owned(), name[dot..].to_owned())
            }
            _ => (name.clone(), String::new()),
        };
        let room = NAME_MAX.saturating_sub(ext.len() + suffix.len());
        let mut cut = room.min(stem.len());
        while !stem.is_char_boundary(cut) {
            cut -= 1;
        }
        name = format!("{}{ext}", stem[..cut].trim_end());
    }
    name.push_str(suffix);
    name
}

/// The name a PDF from the web is shared under. The host names its downloads
/// `<n>-<the name WebKit suggested>` (WV-0054); that suggested name (the server's, or the
/// last part of the address) is the readable one. Without it, the last part of the URL.
fn downloaded_pdf_name(url: &str, path: &Path) -> String {
    let own = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let suggested = match own.split_once('-') {
        Some((n, rest)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => rest,
        _ => own.as_str(),
    };
    let suggested = suggested.trim();
    if !suggested.is_empty() && !suggested.trim_start_matches('.').trim().is_empty() {
        return share_file_name(suggested, true);
    }
    let from_url = url::Url::parse(url)
        .ok()
        .and_then(|url| {
            url.path_segments()?
                .rev()
                .find(|segment| !segment.is_empty())
                .map(crate::pdf::percent_decode)
        })
        .unwrap_or_default();
    share_file_name(&from_url, true)
}

impl Editor {
    /// Say whether the host can show the system's share picker and AirDrop. Off by
    /// default: `share` then says it cannot share here.
    pub fn set_share_host(&mut self, on: bool) {
        self.shares.host = on;
    }

    /// What `share` would send for `buffer`, and the subject: a web page's address and
    /// title, a PDF's file under a readable name, the file a buffer visits. An error says
    /// why there is nothing.
    pub fn share_item(&self, buffer: BufferId) -> Result<(ShareItem, Option<String>), WireError> {
        let name = self.buffer_name(buffer).unwrap_or("this buffer").to_owned();
        if let Some(info) = self.pdf_info(buffer) {
            let item = match info.source {
                PdfSource::File(path) => {
                    let own = path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    ShareItem::File {
                        name: share_file_name(&own, !crate::pdf::is_image_path(&path)),
                        path,
                    }
                }
                PdfSource::Download { url, path, .. } => ShareItem::File {
                    name: downloaded_pdf_name(&url, &path),
                    path,
                },
            };
            return Ok((item, None));
        }
        if let Some(page) = self.page(buffer) {
            let url = page.url();
            let web = url::Url::parse(url)
                .ok()
                .is_some_and(|url| matches!(url.scheme(), "http" | "https"));
            if !web {
                return Err(share_error(format!(
                    "Only web addresses are shared, and this page is {url}"
                )));
            }
            let title = page
                .title()
                .map(str::trim)
                .filter(|title| !title.is_empty())
                .map(str::to_owned);
            return Ok((ShareItem::Url(url.to_owned()), title));
        }
        if let Some(path) = self.buffer_file(buffer) {
            let path = path.to_owned();
            let is_file = self
                .broker
                .files()
                .metadata(&path)
                .is_ok_and(|m| m.kind == crate::fs::FileKind::File);
            if !is_file {
                return Err(share_error(format!(
                    "{} is not saved yet: there is no file to share",
                    self.abbreviate_path(&path)
                )));
            }
            let own = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            return Ok((
                ShareItem::File {
                    name: share_file_name(&own, false),
                    path,
                },
                None,
            ));
        }
        Err(share_error(format!(
            "Nothing to share in {name}: only a web page, a PDF or a buffer visiting a file \
             can be shared"
        )))
    }

    /// Ask the host to share what `buffer` shows with `service`.
    pub fn share(&mut self, buffer: BufferId, service: ShareService) -> Result<(), WireError> {
        let (item, subject) = self.share_item(buffer)?;
        if !self.shares.host {
            return Err(share_error(
                "Sharing needs the share picker of edom's macOS window",
            ));
        }
        let what = match &item {
            ShareItem::Url(url) => url.clone(),
            ShareItem::File { name, .. } => name.clone(),
        };
        if let ShareItem::File { path, .. } = &item {
            if self.buffer_file(buffer) == Some(path.as_path()) && self.buffer_modified(buffer) {
                self.set_message(format!(
                    "{what} has unsaved changes: the file is shared as saved"
                ));
            }
        }
        self.shares.next += 1;
        let id = self.shares.next;
        self.shares.open.insert(id, what);
        self.shares.requests.push(ShareRequest {
            id,
            buffer,
            service,
            item,
            subject,
        });
        Ok(())
    }

    /// The shares asked for since the last call, in order.
    pub fn take_share_requests(&mut self) -> Vec<ShareRequest> {
        std::mem::take(&mut self.shares.requests)
    }

    /// The host says how share `id` ended.
    pub fn share_finished(&mut self, id: u64, outcome: ShareOutcome) {
        let Some(what) = self.shares.open.remove(&id) else {
            return;
        };
        match outcome {
            ShareOutcome::Shared { service } if service.is_empty() => {
                self.set_message(format!("Shared {what}"));
            }
            ShareOutcome::Shared { service } => {
                self.set_message(format!("Shared {what} with {service}"));
            }
            ShareOutcome::Failed(error) => {
                self.set_message(format!("Could not share {what}: {error}"));
            }
            ShareOutcome::Cancelled => self.set_message(format!("Did not share {what}")),
        }
    }
}

pub(crate) fn install(ed: &mut Editor) {
    ed.define_command(
        Command::new(
            "share",
            Effect::External,
            "Share what this buffer shows with the system's share picker (AirDrop, Messages, \
             Mail, Notes, ...): a web page's address, with its title as the subject; a PDF's \
             file, under its own name; the file a buffer visits, as saved.",
            here!(),
        )
        .run(|ed, inv| ed.share(inv.buffer, ShareService::Picker)),
    );
    ed.define_command(
        Command::new(
            "share-airdrop",
            Effect::External,
            "Send what this buffer shows by AirDrop, without the share picker: a web page's \
             address, a PDF's file, or the file a buffer visits, as share does.",
            here!(),
        )
        .run(|ed, inv| ed.share(inv.buffer, ShareService::AirDrop)),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_made_fit_for_a_file() {
        assert_eq!(share_file_name("a paper.pdf", true), "a paper.pdf");
        assert_eq!(share_file_name("a paper", true), "a paper.pdf");
        assert_eq!(share_file_name("A.PDF", true), "A.PDF");
        assert_eq!(share_file_name("../x/y", true), "-x-y.pdf");
        assert_eq!(share_file_name("..", true), "document.pdf");
        assert_eq!(share_file_name("", true), "document.pdf");
        assert_eq!(share_file_name("notes.txt", false), "notes.txt");
        assert_eq!(share_file_name("a\nb", false), "a b");
        let long = format!("{}.pdf", "é".repeat(300));
        let cut = share_file_name(&long, true);
        assert!(cut.len() <= NAME_MAX && cut.ends_with(".pdf"), "{cut}");
    }

    #[test]
    fn a_downloads_name_is_the_suggested_one() {
        let url = "https://journal.example/papers/a%20paper.pdf";
        assert_eq!(
            downloaded_pdf_name(url, Path::new("/tmp/edom-pdf-1/3-2401.12345v1.pdf")),
            "2401.12345v1.pdf"
        );
        assert_eq!(
            downloaded_pdf_name(url, Path::new("/tmp/edom-pdf-1/3-")),
            "a paper.pdf"
        );
        assert_eq!(
            downloaded_pdf_name("https://x.example/", Path::new("/tmp/edom-pdf-1/3-")),
            "document.pdf"
        );
        assert_eq!(
            downloaded_pdf_name(url, Path::new("/tmp/report-final.pdf")),
            "report-final.pdf"
        );
    }
}
