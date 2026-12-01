//! Who started a page's navigation, and what a page-started one may reach
//! (spec/web/browser-security.md#R21).
//!
//! The host's views do not say who started a navigation, so the core keeps it: a load it
//! sent itself ([`WebCommand::Open`], back and forward, a reload) is the owner's, and the
//! first navigation of the page's main frame after it is taken as that load. Any other
//! navigation of a main frame is the page's: a link, a form, a script, a redirect, a
//! window it opens.
//!
//! A page-started main-frame navigation from a page whose host is not local to a local
//! host (`crate::net::is_local_host`) is refused and the owner asked; a yes tells the
//! document that asked to go there, as its own navigation (R80), and lets that origin open
//! that origin in that profile for the run (R81). WebKit
//! has no Private Network Access and the local network guard (SEC-0070) blocks only
//! subresources and frames, so without this a public page would reach the home network
//! and edom's own servers with top-level requests.

use edom_protocol::BufferId;
use url::Url;

use crate::editor::Editor;
use crate::minibuffer::{AfterPrompt, Candidate, Prompt};

use super::WebCommand;

/// A load the core sent a page's view, which its next main-frame navigation is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum OwnerLoad {
    /// [`WebCommand::Open`] of this URL.
    Url(Url),
    /// Back, forward or a reload: the entry of the view's own history it goes to (every
    /// entry, when which one is not known). A navigation of another origin is not it,
    /// though the view went there within a document and decided nothing (R67).
    History(Vec<Url>),
}

/// Whether the view's navigation to `url` is the load `owner` sent: the same origin.
fn is_owners(owner: &OwnerLoad, url: &Url) -> bool {
    match owner {
        OwnerLoad::History(entries) => entries.iter().any(|e| e.origin() == url.origin()),
        OwnerLoad::Url(sent) => sent.origin() == url.origin(),
    }
}

/// What a yes to the network question opens (R21, R66, R80, R100).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Opens {
    /// The page's own navigation, in its view.
    Here,
    /// A window the page opens.
    Window,
    /// A link the owner opens in a buffer of its own, shown or not.
    Buffer { show: bool },
}

/// Who started a main-frame navigation the policy let through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Started {
    /// A load the core sent: the owner's.
    Owner,
    /// The page's, from the page at this URL (if it is known).
    Page(Option<Url>),
}

fn is_local(url: &Url) -> bool {
    url.host()
        .is_some_and(|host| crate::net::is_local_host(&host))
}

impl Editor {
    /// The core sent `command` to the host: a load of its own marks the page's next
    /// main-frame navigation as the owner's.
    pub(super) fn web_note_owner_load(&mut self, command: &WebCommand) {
        let (buffer, load) = match command {
            WebCommand::Open { buffer, url, .. } => match Url::parse(url) {
                Ok(url) => (*buffer, OwnerLoad::Url(url)),
                Err(_) => return,
            },
            WebCommand::Go { buffer, steps } => {
                let entries = self.page(*buffer).map_or_else(Vec::new, |page| {
                    let at = self
                        .browser
                        .web
                        .pages
                        .get(buffer)
                        .map_or(page.at, |web| web.view_at);
                    let target = at as i64 + steps;
                    usize::try_from(target)
                        .ok()
                        .and_then(|target| page.history.get(target))
                        .map_or_else(|| page.history.clone(), |entry| vec![entry.clone()])
                });
                (*buffer, OwnerLoad::History(entries))
            }
            WebCommand::Reload { buffer } | WebCommand::ReloadFromOrigin { buffer } => {
                let entries = self
                    .page(*buffer)
                    .map(|page| vec![page.url.clone()])
                    .unwrap_or_default();
                (*buffer, OwnerLoad::History(entries))
            }
            _ => return,
        };
        if let Some(web) = self.browser.web.pages.get_mut(&buffer) {
            web.owner_load = Some(load);
        }
    }

    /// Where a navigation of `buffer`'s main frame comes from: the URL it is on its way to
    /// (a redirect comes from there), the document it shows, or, for a window with
    /// neither, the page that opened it.
    fn web_navigation_source(&self, buffer: BufferId) -> Option<Url> {
        let web = self.browser.web.pages.get(&buffer)?;
        // A `blob:` document comes from its inner origin (R13, R60).
        // The document WebKit committed, never an address the page's script reported
        // (R82): a script that says its `about:blank` is the router would make every
        // host on the owner's network its neighbour.
        let shown = |b: BufferId| {
            self.page(b)
                .filter(|p| p.loaded)
                .and_then(|p| p.committed.clone())
                .map(|u| match u.scheme() {
                    "blob" => Url::parse(u.path()).unwrap_or_else(|_| u.clone()),
                    _ => u,
                })
                .filter(|u| u.host().is_some())
        };
        web.provisional
            .clone()
            .filter(|u| u.host().is_some())
            .or_else(|| shown(buffer))
            .or_else(|| web.opener.and_then(shown))
    }

    /// The navigation policy's check of a main frame's navigation to `url`
    /// (spec/web/browser-security.md#R21): `None` refuses it, and the owner is asked;
    /// otherwise who started it. `new_window`: a window the page opens. An allowed
    /// navigation that is not a new window is where the next one comes from until a
    /// document commits.
    pub(super) fn web_navigation_reach(
        &mut self,
        buffer: BufferId,
        url: &Url,
        new_window: bool,
    ) -> Option<Started> {
        let owners = if new_window {
            false
        } else {
            let web = self.browser.web.pages.get_mut(&buffer)?;
            web.owner_load
                .take()
                .is_some_and(|owner| is_owners(&owner, url))
        };
        let source = self.web_navigation_source(buffer);
        let allowed = owners
            || !matches!(url.scheme(), "http" | "https" | "ws" | "wss")
            || !is_local(url)
            || source.as_ref().is_some_and(is_local)
            || source.as_ref().is_some_and(|source| {
                self.browser.web.local_allowed.contains(&(
                    self.web_profile(buffer).to_owned(),
                    source.origin().ascii_serialization(),
                    url.origin().ascii_serialization(),
                ))
            });
        if !allowed {
            match source {
                Some(source) => {
                    let opens = if new_window {
                        Opens::Window
                    } else {
                        Opens::Here
                    };
                    self.web_ask_local(buffer, &source, url, opens);
                }
                // A document with no address of its own (a tab an extension opened blank,
                // a frame's `about:`) is no local page: refused, not asked (R60).
                None => self.set_message(format!(
                    "Refused a navigation to {} on your network from a page with no address",
                    super::shown_url(url.as_str())
                )),
            }
            return None;
        }
        if !new_window && matches!(url.scheme(), "http" | "https") {
            if let Some(web) = self.browser.web.pages.get_mut(&buffer) {
                web.provisional = Some(url.clone());
            }
        }
        Some(if owners {
            Started::Owner
        } else {
            Started::Page(source)
        })
    }

    /// Whether a link of page `buffer` that the owner opens in a buffer of its own
    /// (Command-click, `F`; `show`: the buffer is shown) may go to `url`: one on the
    /// owner's network from a page that is not is a window that page opens there, asked
    /// about as R21 asks (R66). `false`: the question is open, and its `y` opens the
    /// buffer, as the page's (R100).
    pub(crate) fn web_new_buffer_reach(&mut self, buffer: BufferId, url: &str, show: bool) -> bool {
        let Ok(url) = Url::parse(url) else {
            return true;
        };
        if !matches!(url.scheme(), "http" | "https") || !is_local(&url) {
            return true;
        }
        let Some(source) = self.web_navigation_source(buffer).filter(|s| !is_local(s)) else {
            return true;
        };
        let allowed = self.browser.web.local_allowed.contains(&(
            self.web_profile(buffer).to_owned(),
            source.origin().ascii_serialization(),
            url.origin().ascii_serialization(),
        ));
        if !allowed {
            self.web_ask_local(buffer, &source, &url, Opens::Buffer { show });
        }
        allowed
    }

    /// Open `url`, a link of page `buffer`, in a buffer of its own as the page's own
    /// navigation (spec/web/browser-security.md#R100): the document shown opens it as a
    /// window (`window.open(url, '_blank', 'noopener')` in edom's world, run as the
    /// owner's gesture, R7), so WebKit sends it as Safari sends a Command-click's tab, with
    /// the page as its initiator: cross-site where it is, the other site's `Strict`
    /// cookies left home, the page as its referrer. A load of edom's (`WebCommand::Open`)
    /// would be no site's, with every cookie: one click on a hostile link would forge a
    /// request. `owner`: `Some(show)` for the owner's link (Command-click, `F`), which
    /// [`Editor::web_popup`] takes as his, upgraded to `https:` first as his own loads
    /// are; `None` for a window the page asked for. Returns whether the page was told.
    pub(crate) fn web_open_as_page(
        &mut self,
        buffer: BufferId,
        url: &Url,
        owner: Option<bool>,
    ) -> bool {
        let shown =
            crate::unicode::shown_name(&super::shown_url(url.as_str()), super::PAGE_NAME_MAX);
        let doc = self
            .browser
            .web
            .pages
            .get(&buffer)
            .and_then(|web| web.doc.clone().filter(|_| web.current));
        let Some(doc) = doc.filter(|_| matches!(url.scheme(), "http" | "https")) else {
            // A document with no script of edom's (WebKit's PDF, image and text
            // documents) cannot open it as its own, and edom does not load it as its own.
            self.set_message(format!(
                "Cannot open {shown} in a buffer of its own from this document"
            ));
            return false;
        };
        let mut target = url.clone();
        let mut fallback = None;
        if owner.is_some()
            && url.scheme() == "http"
            && super::bar::upgradable(url)
            && !url
                .host_str()
                .is_some_and(|host| self.web_http_host(buffer, host))
        {
            let mut https = url.clone();
            if https.set_scheme("https").is_ok() {
                fallback = Some(url.clone());
                target = https;
            }
        }
        let now = (self.monotonic)();
        if let (Some(show), Some(web)) = (owner, self.browser.web.pages.get_mut(&buffer)) {
            web.owner_opens
                .retain(|open| now.saturating_duration_since(open.at) <= super::OWNER_OPEN_WAIT);
            // A page has at most R33's bound of them waiting.
            if web.owner_opens.len() >= super::NEW_BUFFERS_PER_WINDOW {
                web.owner_opens.pop_front();
            }
            web.owner_opens.push_back(super::OwnerOpen {
                url: target.clone(),
                show,
                fallback,
                at: now,
            });
        }
        self.web_eval(
            buffer,
            format!(
                "window.__edom && __edom.openLink({}, {})",
                super::js_string(&doc),
                super::js_string(target.as_str())
            ),
        );
        if owner.is_some() {
            self.set_message(format!("Opening {shown} in a new buffer"));
        }
        true
    }

    /// The page's document committed, or its navigation failed: the next navigation
    /// comes from what it shows.
    pub(super) fn web_navigation_settled(&mut self, buffer: BufferId) {
        if let Some(web) = self.browser.web.pages.get_mut(&buffer) {
            web.provisional = None;
        }
    }

    /// Ask the owner whether `source`'s page `buffer` may open `url` on the local network.
    fn web_ask_local(&mut self, buffer: BufferId, source: &Url, url: &Url, opens: Opens) {
        let origin = source.origin().ascii_serialization();
        let shown = super::shown_url(url.as_str());
        let question = format!("{origin} wants to open {shown} on your network: y / n ");
        let profile = self.web_profile(buffer).to_owned();
        // One origin, not every port and scheme of its host (R81).
        let host = url.origin().ascii_serialization();
        let target = url.clone();
        // The document that asked: a yes lets its own navigation go, once it is still the
        // one shown, and loads nothing as edom's (R80).
        let asked_by = self
            .browser
            .web
            .pages
            .get(&buffer)
            .and_then(|web| web.doc.clone().filter(|_| web.current));
        let serial = self.page(buffer).map_or(0, |page| page.serial);
        let refused = format!("Refused {origin}'s navigation to {shown} on your network");
        let said = refused.clone();
        let prompt = Prompt::call(question, move |ed, typed| {
            if typed.trim() != "y" {
                ed.set_message(said.clone());
                return Ok(AfterPrompt::Done);
            }
            ed.browser
                .web
                .local_allowed
                .insert((profile.clone(), origin.clone(), host.clone()));
            let still = ed.is_web_page(buffer)
                && ed.page(buffer).map_or(0, |page| page.serial) == serial
                && ed
                    .browser
                    .web
                    .pages
                    .get(&buffer)
                    .and_then(|web| web.doc.clone().filter(|_| web.current))
                    == asked_by;
            match (asked_by.as_deref().filter(|_| still), opens) {
                // The page's own navigation, as R61 tells a document: WebKit sends it with
                // the page as its initiator, not as the owner's load.
                (Some(doc), Opens::Here) => ed.web_tell(buffer, &["replace", doc, target.as_str()]),
                // A window, or the owner's link in a buffer of its own: the page opens it,
                // and WebKit sends it as the page's too (R100).
                (Some(_), Opens::Window) => {
                    ed.web_open_as_page(buffer, &target, None);
                }
                (Some(_), Opens::Buffer { show }) => {
                    ed.web_open_as_page(buffer, &target, Some(show));
                }
                (None, _) => ed.set_message(format!(
                    "{origin} may open {} for the rest of the run; the page that asked is gone, \
                     so nothing was opened",
                    super::shown_url(target.as_str())
                )),
            }
            Ok(AfterPrompt::Done)
        })
        .candidates(vec![
            Candidate::annotated("n", "refuse"),
            Candidate::annotated(
                "y",
                "open it, and let this site open this host for the rest of the run",
            ),
        ])
        .require_match(true)
        .owner_only();
        if self.prompt(prompt).is_err() {
            self.set_message(refused);
        }
    }
}
