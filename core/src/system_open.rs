//! Links and files other applications ask edom to open (WV-0057, SEC-0079): a link clicked
//! in Mail with edom the default web browser, a file opened with edom from the Finder.
//!
//! The front end receives them (macOS's `GURL` and `odoc` Apple events) and hands them over
//! with [`Editor::open_from_system`]. What comes is untrusted input:
//!
//! - **URLs:** only `http:` and `https:`, opened as `browse-url-new-buffer` opens them, in
//!   a new page buffer of the default profile, shown. Anything else (`javascript:`,
//!   `data:`, `file:`, another application's scheme) is refused and the echo area says so;
//!   files come as files, not as `file:` URLs.
//! - **Files:** absolute paths, opened as `find-file` opens them (a PDF in a PDF buffer, a
//!   directory in dired).
//! - **Bursts:** more than [`SYSTEM_OPEN_BURST`] items within [`SYSTEM_OPEN_WINDOW`] are
//!   not opened without asking. The question is asked once for all of them; what comes
//!   while it is open joins it. No: none of them is opened.
//! - **A prompt open:** nothing is opened under it; what came waits and is opened (or
//!   asked about) once the prompt is gone ([`Editor::system_open_poll`]).
//!
//! The front end is asked to bring the window forward (as for another launch of edom,
//! decision 0036) whenever something is accepted.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use edom_protocol::WireError;

use crate::editor::Editor;
use crate::minibuffer::{AfterPrompt, Candidate, Prompt};

/// How many items may open from other applications within [`SYSTEM_OPEN_WINDOW`] without
/// a question.
pub const SYSTEM_OPEN_BURST: usize = 5;
/// The window of time over which [`SYSTEM_OPEN_BURST`] is counted.
pub const SYSTEM_OPEN_WINDOW: Duration = Duration::from_secs(10);
/// The longest URL taken.
const URL_LIMIT: usize = 64 * 1024;
/// The most items kept waiting; more are dropped and said to be.
const WAITING_LIMIT: usize = 1024;

/// What another application asked to open.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemOpen {
    /// URLs as they came, of any scheme: only `http:` and `https:` are opened.
    pub urls: Vec<String>,
    /// Files: only absolute paths are opened.
    pub files: Vec<PathBuf>,
}

#[derive(Debug, Clone)]
enum Item {
    Page(String),
    File(PathBuf),
}

#[derive(Default)]
pub(crate) struct SystemOpenState {
    /// When items were last opened, oldest first, within the window.
    recent: VecDeque<Instant>,
    /// Accepted, not yet opened: under a prompt, or the question about them is open.
    waiting: Vec<Item>,
    /// The question about a burst is open.
    asking: bool,
    /// Items dropped since the last message for being over [`WAITING_LIMIT`].
    dropped: usize,
}

/// Whether `url` is one to open in a page, and if not why.
fn check_url(url: &str) -> Result<(), String> {
    if url.len() > URL_LIMIT {
        return Err(format!("a URL longer than {} KiB", URL_LIMIT / 1024));
    }
    let parsed = url::Url::parse(url).map_err(|_| format!("{}: not a URL", shown(url)))?;
    match parsed.scheme() {
        "http" | "https" => Ok(()),
        scheme => Err(format!(
            "{}: only http and https addresses open in pages, not {scheme}:",
            shown(url)
        )),
    }
}

/// `text` cut short for the echo area.
fn shown(text: &str) -> String {
    const MOST: usize = 80;
    match text.char_indices().nth(MOST) {
        Some((at, _)) => format!("{}...", &text[..at]),
        None => text.to_owned(),
    }
}

fn plural(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

impl Editor {
    /// Open what another application asked for (see the module documentation). `now` is
    /// when it arrived, for counting bursts.
    pub fn open_from_system(&mut self, request: SystemOpen, now: Instant) {
        let mut refused = Vec::new();
        let mut items = Vec::new();
        for url in request.urls {
            match check_url(&url) {
                Ok(()) => items.push(Item::Page(url)),
                Err(why) => refused.push(why),
            }
        }
        for path in request.files {
            if path.is_absolute() {
                items.push(Item::File(path));
            } else {
                refused.push(format!("{}: not an absolute path", path.display()));
            }
        }
        let state = &mut self.system_open;
        let room = WAITING_LIMIT.saturating_sub(state.waiting.len());
        if items.len() > room {
            state.dropped += items.len() - room;
            items.truncate(room);
        }
        state.waiting.extend(items);
        if let Some(why) = refused.last() {
            let more = refused.len() - 1;
            self.set_message(format!(
                "Refused to open for another application: {why}{}",
                if more == 0 {
                    String::new()
                } else {
                    format!(" (and {more} more)")
                }
            ));
        }
        let waiting = self.system_open.waiting.len();
        if waiting > 0 && !self.system_open.asking && self.minibuffer().is_some() {
            self.set_message(format!(
                "Another application asked to open {waiting} item{}: they open when the \
                 prompt is answered",
                plural(waiting)
            ));
            return;
        }
        self.system_open_poll(now);
    }

    /// Open what other applications asked for and waited: called after each request,
    /// and by the front end after the editor handled input (a prompt that held them back
    /// may be gone). Returns whether anything changed.
    pub fn system_open_poll(&mut self, now: Instant) -> bool {
        if self.system_open.asking {
            if self.minibuffer().is_some() {
                return false;
            }
            // The question went without an answer (C-g): as no.
            self.system_open_declined();
            return true;
        }
        let waiting = self.system_open.waiting.len();
        if waiting == 0 {
            return false;
        }
        if self.minibuffer().is_some() {
            return false;
        }
        let state = &mut self.system_open;
        while state
            .recent
            .front()
            .is_some_and(|at| now.saturating_duration_since(*at) >= SYSTEM_OPEN_WINDOW)
        {
            state.recent.pop_front();
        }
        if state.recent.len() + waiting <= SYSTEM_OPEN_BURST {
            self.system_open_now(now);
            return true;
        }
        state.asking = true;
        self.edit_server_request_raise();
        let asked = self.prompt(
            Prompt::call(
                format!(
                    "Other applications asked to open {waiting} pages and files at once. \
                     Open them? (yes or no) "
                ),
                move |ed, answer| {
                    if answer == "yes" {
                        ed.system_open.asking = false;
                        ed.system_open_now(Instant::now());
                    } else {
                        ed.system_open_declined();
                    }
                    Ok(AfterPrompt::Done)
                },
            )
            .candidates(vec![Candidate::new("no"), Candidate::new("yes")])
            .require_match(true),
        );
        if let Err(error) = asked {
            self.system_open.asking = false;
            self.system_open_declined();
            self.set_message(error.message);
        }
        true
    }

    /// The question about a burst was answered no, or dismissed: nothing waiting opens.
    fn system_open_declined(&mut self) {
        let state = &mut self.system_open;
        state.asking = false;
        let gone = std::mem::take(&mut state.waiting).len() + std::mem::take(&mut state.dropped);
        self.set_message(format!(
            "Did not open {gone} item{} for other applications",
            plural(gone)
        ));
    }

    /// Open every item waiting, the last one shown, and come forward.
    fn system_open_now(&mut self, now: Instant) {
        let items = std::mem::take(&mut self.system_open.waiting);
        let dropped = std::mem::take(&mut self.system_open.dropped);
        let mut opened = 0;
        let mut failed: Option<String> = None;
        for item in &items {
            self.system_open.recent.push_back(now);
            let result = match item {
                Item::Page(url) => self.system_open_page(url),
                Item::File(path) => self.open_file(path).map(|_| ()),
            };
            match result {
                Ok(()) => opened += 1,
                Err(error) => failed = Some(error.message),
            }
        }
        // Only the window of time matters, and a burst refused never got here.
        let keep = SYSTEM_OPEN_BURST.max(1) * 4;
        while self.system_open.recent.len() > keep {
            self.system_open.recent.pop_front();
        }
        self.edit_server_request_raise();
        let mut message = match failed {
            Some(why) => why,
            None if items.is_empty() => return,
            None if opened == 1 => match &items[0] {
                // Without a user name or password (browser-security R68, R12).
                Item::Page(url) => format!(
                    "Opened {} for another application",
                    shown(&crate::web::shown_url(url))
                ),
                Item::File(_) => "Opened 1 file for another application".to_owned(),
            },
            None => format!("Opened {opened} items for other applications"),
        };
        if dropped > 0 {
            message.push_str(&format!(" ({dropped} more were dropped)"));
        }
        self.set_message(message);
    }

    /// Open `url` in a new page buffer of the default profile, and show it.
    fn system_open_page(&mut self, url: &str) -> Result<(), WireError> {
        let buffer = self.browse_in_new_buffer(url, crate::web_profile::DEFAULT_PROFILE)?;
        self.switch_to_buffer(buffer)
    }

    /// Whether items from other applications wait (under a prompt, or for the answer to
    /// the question about a burst).
    pub fn system_open_waiting(&self) -> usize {
        self.system_open.waiting.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_http_and_https_urls_open_in_pages() {
        assert!(check_url("https://example.com/a?b#c").is_ok());
        assert!(check_url("HTTP://example.com").is_ok());
        for bad in [
            "javascript:alert(1)",
            "data:text/html,<script>alert(1)</script>",
            "file:///etc/passwd",
            "ftp://example.com/",
            "mailto:me@example.com",
            "x-apple-helpviewer://a",
            "not a url",
            "",
        ] {
            assert!(check_url(bad).is_err(), "{bad}");
        }
        let long = format!("https://example.com/{}", "a".repeat(URL_LIMIT));
        assert!(check_url(&long).is_err());
        assert_eq!(shown(&"é".repeat(100)).chars().count(), 83);
    }
}
