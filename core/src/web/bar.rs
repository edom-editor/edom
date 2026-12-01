//! What the mode line of a page says about it, the browser bar (P-02), and HTTPS first
//! (P-03): `docs/design/decisions/webview.md`, WV-0026.
//!
//! The engine draws the bar; here is what it reads: how the page arrived
//! ([`Editor::page_security`]), how far it has loaded ([`Editor::page_progress`]) and
//! whether its history goes back or forward ([`Editor::page_can_go`]). The host reports the
//! first two as [`WebEvent::Security`](super::WebEvent::Security) and
//! [`WebEvent::Progress`](super::WebEvent::Progress).
//!
//! **HTTPS first, HTTPS-only.** A navigation of a web view's main frame to `http:` on a
//! public host name is refused and the same address is loaded over `https:` instead; if
//! that fails, the owner is asked in the minibuffer whether to load it over plain `http:`
//! (decision 0190), and only his yes loads it: the host is then remembered for the rest of
//! the run, in that profile, and the bar says "not secure". A private page is never loaded
//! over `http:`. A host name typed without a scheme ([`Editor::browse`]) gets the same:
//! `https:` first, the question if that fails. Addresses (`127.0.0.1`), single labels
//! (`localhost`, `printer`), `.local` and `.localhost` names and explicit ports are not
//! upgraded: they are rarely served over TLS and are not a network attacker's; a local one
//! typed without a scheme falls back to `http:` without a question.

use edom_protocol::{BufferId, Effect, WireError};
use url::Url;

use crate::command::Command;
use crate::editor::Editor;
use crate::focus::{PAGE_EMACS_LAYER, PAGE_NORMAL_LAYER};
use crate::here;
use crate::minibuffer::{AfterPrompt, Candidate, Prompt};

use super::{web_error, WebCommand};

/// How the document a page shows arrived, for the indicator at the start of the bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PageSecurity {
    /// Over `https:`, the server's certificate trusted (by WebKit, or by the editor's own
    /// fetcher, both of which refuse a certificate they do not trust), and for a web view
    /// every resource of the page over a secure connection too.
    Secure,
    /// Over `https:`, but the web view saw content of the page come over plain HTTP.
    Mixed,
    /// Over `https:` to a local host whose certificate the owner pinned (SEC-0076): not a
    /// certificate WebKit trusts, so not the padlock (spec/web/browser-security.md#R14).
    Pinned,
    /// Over `http:`: anyone on the way could read and change it.
    NotSecure,
    /// From this machine: `file:`, `about:`, `data:`. Nothing to say.
    Local,
    /// Over `https:`, and the view has not said yet how (the document has not arrived).
    Unknown,
}

/// Whether `url`, an `http:` URL, is upgraded to `https:` first: a public host name on the
/// default port.
pub(super) fn upgradable(url: &Url) -> bool {
    // The owner's home stack (private addresses, `.local`, `.home.arpa`, Tailscale's
    // `.ts.net`) keeps plain `http:` (crate::net::is_local_host).
    url.domain().is_some() && url.port().is_none() && !crate::net::is_local_url(url)
}

impl Editor {
    /// The URL whose origin `buffer`'s document belongs to, for what the owner is shown
    /// of it (spec/web/browser-security.md#R13): a `blob:` URL's inner origin, and for an
    /// `about:` document in a window a page opened, the opener's page; else the page's
    /// own URL. `None` if the buffer shows no page.
    pub fn page_shown_url(&self, buffer: BufferId) -> Option<Url> {
        let page = self.page(buffer)?;
        let url = &page.url;
        match url.scheme() {
            "blob" => Url::parse(url.path())
                .ok()
                .filter(|inner| inner.host().is_some())
                .or_else(|| Some(url.clone())),
            "about" => self
                .browser
                .web
                .pages
                .get(&buffer)
                .and_then(|web| web.opener)
                .filter(|opener| *opener != buffer)
                .and_then(|opener| self.page(opener))
                .map(|opener| opener.url.clone())
                .filter(|u| u.host().is_some())
                .or_else(|| Some(url.clone())),
            _ => Some(url.clone()),
        }
    }

    /// How the document `buffer` shows arrived; `None` if the buffer shows no page. A
    /// `blob:` or opened `about:` document is judged by the origin it belongs to (R13).
    pub fn page_security(&self, buffer: BufferId) -> Option<PageSecurity> {
        let page = self.page(buffer)?;
        let shown = self.page_shown_url(buffer)?;
        // An opened `about:blank` is the opener's: its indicator is the opener's.
        let judged = if page.url.scheme() == "about" && shown.scheme() != "about" {
            self.browser
                .web
                .pages
                .get(&buffer)
                .and_then(|web| web.opener)
                .unwrap_or(buffer)
        } else {
            buffer
        };
        Some(match shown.scheme() {
            "http" => PageSecurity::NotSecure,
            "https" => match self.browser.web.pages.get(&judged) {
                // The editor's own fetcher (rustls through ureq) fails closed.
                None if page.loaded => PageSecurity::Secure,
                None => PageSecurity::Unknown,
                Some(web) => match &web.security {
                    Some((true, Some(_))) if self.page_pinned(judged, &shown) => {
                        PageSecurity::Pinned
                    }
                    Some((true, Some(_))) => PageSecurity::Secure,
                    Some((false, _)) => PageSecurity::Mixed,
                    Some((true, None)) | None => PageSecurity::Unknown,
                },
            },
            _ => PageSecurity::Local,
        })
    }

    /// Whether the certificate of `url`'s host is one the owner pinned in `buffer`'s
    /// profile (SEC-0076): only a local host's can be.
    fn page_pinned(&self, buffer: BufferId, url: &Url) -> bool {
        url.host_str().is_some_and(|host| {
            self.web_certificate_pin(self.web_profile(buffer), host)
                .is_some()
        })
    }

    /// The subject of each certificate the server of `buffer`'s web page presented, leaf
    /// first, as the host's view reported them. `None` for a page that did not come over
    /// TLS, or whose view has not said.
    pub fn web_certificates(&self, buffer: BufferId) -> Option<&[String]> {
        let web = self.browser.web.pages.get(&buffer)?;
        web.security.as_ref()?.1.as_deref()
    }

    /// How far the load of `buffer`'s page has come, while one is under way: `Some` of the
    /// view's estimate in thousandths, or `Some(None)` for a page the editor fetches
    /// itself, which has no estimate. `None` when nothing is loading.
    #[allow(clippy::option_option)]
    pub fn page_progress(&self, buffer: BufferId) -> Option<Option<u16>> {
        let page = self.page(buffer)?;
        page.loading.as_ref()?;
        Some(self.browser.web.pages.get(&buffer).map(|web| web.progress))
    }

    /// Whether `buffer`'s page has somewhere to go back to and somewhere to go forward to
    /// in its history.
    pub fn page_can_go(&self, buffer: BufferId) -> Option<(bool, bool)> {
        let page = self.page(buffer)?;
        Some((page.at > 0, page.at + 1 < page.history.len()))
    }

    /// A new document arrived in the web view of `buffer`, from `url`.
    pub(super) fn web_committed(&mut self, buffer: BufferId, url: &Url) {
        if url.scheme() == "https" {
            self.web_note_https(buffer, url);
        }
        let Some(web) = self.browser.web.pages.get_mut(&buffer) else {
            return;
        };
        web.security = None;
        web.reopen_on_fallback = false;
        if url.scheme() == "https"
            && web
                .fallback
                .as_ref()
                .is_some_and(|fallback| fallback.host_str() == url.host_str())
        {
            web.fallback = None;
        }
    }

    /// Load `fallback`, an `http:` URL, in `buffer`'s view if the `https:` URL it was just
    /// sent to fails ([`Editor::browse`] of a host name typed without a scheme).
    pub(crate) fn web_set_fallback(&mut self, buffer: BufferId, fallback: Url) {
        if let Some(web) = self.browser.web.pages.get_mut(&buffer) {
            web.fallback = Some(fallback);
            web.reopen_on_fallback = false;
        }
    }

    /// HTTPS first for a main-frame navigation of `buffer`'s view to `url`. Returns
    /// `Some(false)` if the navigation is refused because the `https:` URL is loaded in
    /// its place, `None` if it goes on to the usual checks. `redirect`: another navigation
    /// of the view's main frame was on its way when this one was decided (a server's
    /// redirect).
    ///
    /// Only the owner's own load is upgraded with a load of edom's (`WebCommand::Open`,
    /// which WebKit sends as the owner's: `Sec-Fetch-Site: none`, no `Referer`, the site's
    /// `SameSite=Strict` cookies). The upgrade of a page-started navigation is the page's
    /// own navigation (spec/web/browser-security.md#R19): the document that started it is
    /// told to replace its location with the `https:` URL, so WebKit sends it with the
    /// page as its initiator. What no document shown started (a redirect, the first
    /// navigation of a view with nothing committed) is upgraded by nobody: it goes on over
    /// `http:` as WebKit sends it, and in `private` is refused (R75). A page-started
    /// request that is not a `GET` is refused, never replayed as one. A document that
    /// sends no snapshot (WebKit's PDF, image and text documents) is waited for at most
    /// [`super::UPGRADE_WAIT`] after it committed; after that its navigations go on over
    /// `http:` as the page made them.
    pub(super) fn web_https_first(
        &mut self,
        buffer: BufferId,
        url: &Url,
        started: &super::nav::Started,
        method: &str,
        redirect: bool,
    ) -> Option<bool> {
        if url.scheme() != "http" {
            return None;
        }
        let host = url.host_str()?.to_ascii_lowercase();
        let profile = self.web_profile(buffer).to_owned();
        let committed = self
            .browser
            .pages
            .get(&buffer)
            .is_some_and(|page| page.committed.is_some());
        let private = self.web_profile(buffer) == "private";
        let now = (self.monotonic)();
        let web = &mut self.browser.web;
        let page = web.pages.get_mut(&buffer)?;
        // The `https:` page sent the view back to `http:` (a redirect), or this is the
        // fallback itself: the host does not do HTTPS. A local host goes on over `http:`;
        // a private page never does; anywhere else the owner is asked first (HTTPS-only,
        // decision 0190).
        if page
            .fallback
            .as_ref()
            .and_then(Url::host_str)
            .is_some_and(|fallback| fallback.eq_ignore_ascii_case(&host))
        {
            page.fallback = None;
            let by_page = std::mem::take(&mut page.fallback_by_page);
            let reopen = std::mem::take(&mut page.reopen_on_fallback);
            if crate::net::is_local_url(url) {
                web.http_hosts.insert((profile, host));
                return None;
            }
            let shown = super::shown_url(url.as_str());
            if private {
                self.set_message(format!(
                    "{shown} was not loaded: a private page is never loaded over http"
                ));
                return Some(false);
            }
            let https = super::shown_url(&url.as_str().replacen("http:", "https:", 1));
            self.web_ask_http(
                buffer,
                url.clone(),
                reopen,
                by_page,
                format!("{https} sent the page to {shown}"),
            );
            return Some(false);
        }
        if web.http_hosts.contains(&(profile, host)) || !upgradable(url) {
            return None;
        }
        let mut https = url.clone();
        https.set_scheme("https").ok()?;
        // See spec/web/browser-security#R19.
        if let super::nav::Started::Page(source) = started {
            if !method.eq_ignore_ascii_case("GET") {
                let origin = source
                    .as_ref()
                    .map_or_else(|| "A page".to_owned(), |s| s.origin().ascii_serialization());
                let shown = super::shown_url(url.as_str());
                self.set_message(format!(
                    "{origin} sent a form to {shown} over http: refused"
                ));
                return Some(false);
            }
            // No document shown started it: a server's redirect (of the owner's load or of
            // a page's), or the first navigation of a view with nothing committed (a link
            // opened in a buffer of its own, a window a page opened, an extension's tab).
            // Told to the document shown, it would be that site's own navigation, its
            // `Strict` cookies and all; loaded as edom's, the owner's. It goes as WebKit
            // sends it (R75); WebKit upgrades the hosts it knows, as in Safari.
            if redirect || !committed {
                if private {
                    let shown = super::shown_url(url.as_str());
                    let said = if redirect {
                        format!("A redirect to {shown} over http: refused")
                    } else if page.opener.is_some() {
                        format!("A private page's window may not go to {shown} over http: refused")
                    } else {
                        format!("A private page may not go to {shown} over http: refused")
                    };
                    self.set_message(said);
                    return Some(false);
                }
                return None;
            }
            let doc = page.doc.clone().filter(|_| page.current);
            if let Some(doc) = doc {
                page.fallback = Some(url.clone());
                page.reopen_on_fallback = false;
                page.fallback_by_page = true;
                let message = tell(&["replace", &doc, https.as_str()]);
                self.web_command(WebCommand::Tell { buffer, message });
                return Some(false);
            }
            // Never as edom's own load: a page chooses when its mirror is not current
            // (R61). A document not shown yet is told once its snapshot comes, if it comes
            // within UPGRADE_WAIT of its commit; one that has sent none for that long sends
            // none, and its navigation goes as the page made it.
            let silent = page
                .committed_at
                .is_none_or(|at| now.saturating_duration_since(at) >= super::UPGRADE_WAIT);
            if silent {
                if private {
                    let shown = super::shown_url(url.as_str());
                    self.set_message(format!(
                        "A private page may not go to {shown} over http: refused"
                    ));
                    return Some(false);
                }
                return None;
            }
            page.fallback = Some(url.clone());
            page.reopen_on_fallback = false;
            page.fallback_by_page = true;
            page.upgrade_waiting = Some((https, now));
            return Some(false);
        }
        page.fallback = Some(url.clone());
        page.reopen_on_fallback = false;
        page.fallback_by_page = false;
        let profile = self.web_profile(buffer).to_owned();
        self.web_command(WebCommand::Open {
            buffer,
            url: https.to_string(),
            profile,
        });
        Some(false)
    }

    /// Drop the page navigations that waited for a snapshot longer than
    /// [`super::UPGRADE_WAIT`]: their document sends none (R75). Said, so that the owner
    /// knows why the link did nothing; followed again, it goes as the page made it.
    pub(super) fn web_upgrades_expire(&mut self) {
        let now = (self.monotonic)();
        let expired: Vec<(BufferId, Url)> = self
            .browser
            .web
            .pages
            .iter_mut()
            .filter_map(|(buffer, page)| {
                let late = page.upgrade_waiting.as_ref().is_some_and(|(_, at)| {
                    now.saturating_duration_since(*at) >= super::UPGRADE_WAIT
                });
                if !late {
                    return None;
                }
                // Said as the page made it, the `http:` URL.
                let made = page.fallback.take();
                page.fallback_by_page = false;
                page.upgrade_waiting
                    .take()
                    .map(|(url, _)| (*buffer, made.unwrap_or(url)))
            })
            .collect();
        for (buffer, url) in expired {
            let shown = super::shown_url(url.as_str());
            self.for_page(buffer, |ed| {
                ed.set_message(format!(
                    "The page's navigation to {shown} was dropped: its document never showed"
                ));
            });
        }
    }

    /// The salt of the HTTPS hosts' digests, made (16 random bytes) if there is none.
    fn https_salt(&mut self) -> String {
        if let Some(salt) = &self.browser.web.https_salt {
            return salt.clone();
        }
        use ring::rand::SecureRandom;
        let mut bytes = [0u8; 16];
        let _ = ring::rand::SystemRandom::new().fill(&mut bytes);
        let salt: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        self.browser.web.https_salt = Some(salt.clone());
        salt
    }

    /// The digest `host` is kept under: SHA-256 of the salt and the host, hex.
    fn https_digest(salt: &str, host: &str) -> String {
        let mut input = salt.as_bytes().to_vec();
        input.push(b'\n');
        input.extend_from_slice(host.to_ascii_lowercase().as_bytes());
        ring::digest::digest(&ring::digest::SHA256, &input)
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    /// Forget the hosts `profile` was seen over `https:` at: all of them, or `site` and
    /// the hosts below it that this run saw (spec/web/browser-security.md#R27).
    pub(crate) fn web_forget_https_hosts(&mut self, profile: &str, site: Option<&str>) {
        let before = self.browser.web.https_hosts.len();
        match site {
            None => self.browser.web.https_hosts.retain(|(p, _)| p != profile),
            Some(site) => {
                let salt = self.https_salt();
                let gone = Self::https_digest(&salt, site);
                self.browser
                    .web
                    .https_hosts
                    .retain(|(p, digest)| !(p == profile && *digest == gone));
            }
        }
        if self.browser.web.https_hosts.len() != before {
            self.save_https_hosts();
        }
    }

    /// Remember that `url`'s host served `buffer`'s profile over `https:` (SEC-0054).
    fn web_note_https(&mut self, buffer: BufferId, url: &Url) {
        let Some(host) = url.host_str() else {
            return;
        };
        let profile = self.web_profile(buffer).to_owned();
        let salt = self.https_salt();
        let entry = (profile.clone(), Self::https_digest(&salt, host));
        if self.browser.web.https_hosts.contains(&entry) {
            return;
        }
        self.browser.web.https_hosts.insert(entry);
        // A private page leaves nothing behind, and never falls back anyway.
        if profile != crate::PRIVATE_PROFILE {
            self.save_https_hosts();
        }
    }

    /// Whether `host` has served `profile` over `https:`, in this run or an earlier one.
    pub fn web_https_seen(&self, profile: &str, host: &str) -> bool {
        let Some(salt) = &self.browser.web.https_salt else {
            return false;
        };
        self.browser
            .web
            .https_hosts
            .contains(&(profile.to_owned(), Self::https_digest(salt, host)))
    }

    /// Keep the hosts seen over `https:` in `file`, and read those kept there. `None`
    /// keeps them for the run only.
    pub fn set_web_https_hosts_file(&mut self, file: Option<std::path::PathBuf>) {
        let result = file
            .as_ref()
            .map(|file| self.broker.files().read(file, HTTPS_FILE_MAX));
        let too_large = matches!(&result, Some(Err(e)) if e.kind == crate::FsErrorKind::TooLarge);
        let read = result
            .and_then(Result::ok)
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .unwrap_or_default();
        let mut lines = read.lines();
        let first = lines.next().unwrap_or("");
        // Another build's file (a newer version, or one this reader cannot take whole) is
        // left as it is, and the hosts kept for the run (spec/web/browser.md#R194).
        let newer = first
            .strip_prefix("edom-https-hosts ")
            .and_then(|rest| rest.split(' ').next())
            .and_then(|version| version.parse::<u32>().ok())
            .is_some_and(|version| version > 2);
        if newer || too_large {
            if let Some(file) = &file {
                self.set_message(format!(
                    "The hosts seen over https are kept for this run only: {} is another \
                     build's",
                    file.display()
                ));
            }
            self.browser.web.https_file = None;
            return;
        }
        let mut rewrite = false;
        if let Some(salt) = first
            .strip_prefix(HTTPS_MAGIC)
            .and_then(|rest| rest.strip_prefix(' '))
            .filter(|salt| salt.len() == 32 && salt.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            self.browser.web.https_salt = Some(salt.to_owned());
            for line in lines {
                if let Some((profile, digest)) = line.split_once('\t') {
                    self.browser
                        .web
                        .https_hosts
                        .insert((profile.to_owned(), digest.to_owned()));
                }
            }
        } else if first == HTTPS_MAGIC_1 {
            // The first form kept the hosts' names: kept now as digests, and written so.
            let salt = self.https_salt();
            for line in lines {
                if let Some((profile, host)) = line.split_once('\t') {
                    let digest = Self::https_digest(&salt, host);
                    self.browser
                        .web
                        .https_hosts
                        .insert((profile.to_owned(), digest));
                }
            }
            rewrite = true;
        }
        self.browser.web.https_file = file;
        if rewrite {
            self.save_https_hosts();
        }
    }

    fn save_https_hosts(&mut self) {
        let Some(file) = self.browser.web.https_file.clone() else {
            return;
        };
        let salt = self.https_salt();
        let mut text = format!("{HTTPS_MAGIC} {salt}\n");
        for (profile, digest) in &self.browser.web.https_hosts {
            if profile != crate::PRIVATE_PROFILE {
                let line = format!("{profile}\t{digest}\n");
                // Under the reader's bound, or the whole file would be read as none (R194).
                if (text.len() + line.len()) as u64 > HTTPS_FILE_MAX {
                    break;
                }
                text.push_str(&line);
            }
        }
        if let Err(error) = self
            .broker
            .files()
            .write_private_here(&file, text.as_bytes())
        {
            self.set_message(format!("The hosts seen over https were not saved: {error}"));
        }
    }

    /// Whether `host` was let over `http:` this run in the profile of `buffer`'s page.
    pub(super) fn web_http_host(&self, buffer: BufferId, host: &str) -> bool {
        let key = (
            self.web_profile(buffer).to_owned(),
            host.to_ascii_lowercase(),
        );
        self.browser.web.http_hosts.contains(&key)
    }

    /// The load of `buffer`'s view failed with `message`: if it was an `https:` attempt with an `http:` fallback, ask the owner
    /// whether to load that (HTTPS-only, decision 0190), unless the host has served this
    /// profile over `https:` before or the page is a private page (A-05, SEC-0054), which
    /// stop the load. A local host (an address, a local name, an explicit port typed
    /// without a scheme) falls back without a question after any failure. Returns whether
    /// the failure was the fallback's to handle.
    pub(super) fn web_fall_back(&mut self, buffer: BufferId, message: &str) -> bool {
        let profile = self.web_profile(buffer).to_owned();
        let web = &mut self.browser.web;
        let Some(fallback) = web.pages.get_mut(&buffer).and_then(|p| p.fallback.take()) else {
            return false;
        };
        // The owner's link opened as the page's (R100): its `http:` link is the owner's to
        // open again, not edom's to load.
        let reopen = web
            .pages
            .get_mut(&buffer)
            .is_some_and(|page| std::mem::take(&mut page.reopen_on_fallback));
        let host = fallback.host_str().unwrap_or("").to_ascii_lowercase();
        let mut https = fallback.clone();
        let _ = https.set_scheme("https");
        let why_not = if profile == crate::PRIVATE_PROFILE {
            Some("a private page is never loaded over http")
        } else if web.https_salt.as_deref().is_some_and(|salt| {
            web.https_hosts
                .contains(&(profile.clone(), Self::https_digest(salt, &host)))
        }) {
            Some("this host has served it over https before")
        } else {
            None
        };
        if let Some(why) = why_not {
            if let Some(page) = self.browser.pages.get_mut(&buffer) {
                page.loading = None;
            }
            if let Some(web) = self.browser.web.pages.get_mut(&buffer) {
                web.going_to = None;
            }
            // As R12 shows an address (R90).
            let https = super::shown_url(https.as_str());
            self.set_message(format!("{https} did not load ({message}); {why}"));
            return true;
        }
        let by_page = web
            .pages
            .get_mut(&buffer)
            .is_some_and(|page| std::mem::take(&mut page.fallback_by_page));
        let failure = format!(
            "{} did not load ({message})",
            super::shown_url(https.as_str())
        );
        // HTTPS-only: anything but a local host is the owner's to load over `http:`.
        if !crate::net::is_local_url(&fallback) {
            self.web_ask_http(buffer, fallback, reopen, by_page, failure);
            return true;
        }
        self.web_load_http(buffer, fallback, reopen, by_page, &failure);
        true
    }

    /// Ask the owner, in the minibuffer (spec/web/browser-security.md#R16), whether
    /// `fallback`, the `http:` URL of `buffer`'s page whose `https:` address failed
    /// (`failure` says how), is loaded over plain `http:` (HTTPS-only, decision 0190). The
    /// load stops meanwhile. A yes lets the host over `http:` in the page's profile for the
    /// rest of the run and loads `fallback` as [`Editor::web_load_http`] does, if the page
    /// has not started another load since; anything else loads nothing.
    fn web_ask_http(
        &mut self,
        buffer: BufferId,
        fallback: Url,
        reopen: bool,
        by_page: bool,
        failure: String,
    ) {
        if let Some(page) = self.browser.pages.get_mut(&buffer) {
            page.loading = None;
        }
        if let Some(web) = self.browser.web.pages.get_mut(&buffer) {
            web.going_to = None;
        }
        let profile = self.web_profile(buffer).to_owned();
        // In ASCII, as every host edom shows (spec/web/browser-security.md#R10).
        let host = fallback.host_str().unwrap_or("").to_ascii_lowercase();
        let question = format!("{host} has no secure connection; load it over plain http? (y/n) ");
        let refused = format!("{failure}; not loaded over http");
        let said = refused.clone();
        self.set_message(failure.clone());
        let prompt = Prompt::call(question, move |ed, typed| {
            if typed.trim() != "y" {
                ed.set_message(said.clone());
                return Ok(AfterPrompt::Done);
            }
            ed.browser
                .web
                .http_hosts
                .insert((profile.clone(), host.clone()));
            let idle = ed.is_web_page(buffer)
                && ed.web_profile(buffer) == profile
                && ed.page(buffer).is_some_and(|page| page.loading.is_none());
            if idle {
                ed.web_load_http(buffer, fallback.clone(), reopen, by_page, &failure);
            } else {
                ed.set_message(format!(
                    "{host} may be loaded over http for the rest of the run; the page has \
                     gone elsewhere since, so nothing was loaded"
                ));
            }
            Ok(AfterPrompt::Done)
        })
        .candidates(vec![
            Candidate::annotated("n", "do not load it"),
            Candidate::annotated(
                "y",
                "load it over http, which is not secure, and this host for the rest of the run",
            ),
        ])
        .require_match(true)
        .owner_only();
        if self.prompt(prompt).is_err() {
            self.set_message(refused);
        }
    }

    /// Load `fallback`, an `http:` URL the owner (or a local host's fallback) let through,
    /// in `buffer`'s view: as the page's own navigation when the page started it, else as
    /// edom's; the owner's link opened in a buffer of its own (R100) is left for him to
    /// open again.
    fn web_load_http(
        &mut self,
        buffer: BufferId,
        fallback: Url,
        reopen: bool,
        by_page: bool,
        failure: &str,
    ) {
        let profile = self.web_profile(buffer).to_owned();
        if let Some(host) = fallback.host_str() {
            self.browser
                .web
                .http_hosts
                .insert((profile, host.to_ascii_lowercase()));
        }
        if reopen {
            if let Some(page) = self.browser.pages.get_mut(&buffer) {
                page.loading = None;
            }
            self.set_message(format!(
                "{failure}; open the link again to load {} over http, which is not secure",
                super::shown_url(fallback.as_str())
            ));
            return;
        }
        let web = &self.browser.web;
        // A page's navigation falls back as the page's too: its document is still the one
        // that started it (a failed navigation leaves it shown).
        let (told, waiting) = web.pages.get(&buffer).map_or((None, false), |page| {
            (
                page.doc.clone().filter(|_| by_page && page.current),
                by_page && !page.current,
            )
        });
        if let Some(doc) = told {
            let message = tell(&["replace", &doc, fallback.as_str()]);
            self.web_command(WebCommand::Tell { buffer, message });
        } else if waiting {
            // The page's own navigation, while its mirror is not current: told to its
            // document once that is shown, never loaded as edom's own (R61).
            if let Some(page) = self.browser.web.pages.get_mut(&buffer) {
                page.upgrade_waiting = Some((fallback.clone(), (self.monotonic)()));
            }
        } else {
            let profile = self.web_profile(buffer).to_owned();
            self.web_command(WebCommand::Open {
                buffer,
                url: fallback.to_string(),
                profile,
            });
        }
        self.set_message(format!(
            "{failure}; loading {}, which is not secure",
            super::shown_url(fallback.as_str())
        ));
    }
}

/// A message for the page's script ([`WebCommand::Tell`]): a JSON array of strings.
pub(super) fn tell(parts: &[&str]) -> String {
    let mut out = String::from("[");
    for (n, part) in parts.iter().enumerate() {
        if n > 0 {
            out.push(',');
        }
        out.push('"');
        for c in part.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                c if (c as u32) < 0x20 || c == '\u{2028}' || c == '\u{2029}' => {
                    out.push_str(&format!("\\u{:04x}", c as u32));
                }
                c => out.push(c),
            }
        }
        out.push('"');
    }
    out.push(']');
    out
}

/// The first line of the file of hosts seen over `https:`, before the salt.
const HTTPS_MAGIC: &str = "edom-https-hosts 2";

/// The longest HTTPS hosts file read, and written.
const HTTPS_FILE_MAX: u64 = 4 << 20;
/// The first line of the first form of the file, which kept the hosts' names.
const HTTPS_MAGIC_1: &str = "edom-https-hosts 1";

/// What the echo area says for `web-page-info`.
/// What `web-page-info` says of a private page (spec/web/browser-security.md#R28, Q7).
const PRIVATE_STORE_NOTE: &str = "private: its cookies and site data are shared with \
     this run's other private pages, and forgotten when edom quits";

fn page_info(ed: &Editor, buffer: BufferId) -> Result<String, WireError> {
    let Some(page) = ed.page(buffer) else {
        return Err(web_error("This buffer does not show a page"));
    };
    // See spec/web/browser-security#R12.
    // The full address, and a word when it carries a user name: never shown as its host.
    let mut info = page.url().to_owned();
    if super::url_has_userinfo(page.url()) {
        info.push_str(" (the address carries a user name)");
    }
    let how = match ed.page_security(buffer) {
        Some(PageSecurity::Pinned) => format!(
            "secure: certificate pinned by you for {}",
            page.url.host_str().unwrap_or("")
        ),
        Some(PageSecurity::Secure) => match ed.web_certificates(buffer) {
            Some([leaf, issuer, ..]) => format!("secure: certificate for {leaf} from {issuer}"),
            Some([leaf]) => format!("secure: certificate for {leaf}"),
            _ => "secure".to_owned(),
        },
        Some(PageSecurity::Mixed) => "parts of this page came over http: not secure".to_owned(),
        Some(PageSecurity::NotSecure) => "not secure: over http".to_owned(),
        Some(PageSecurity::Unknown) => "not loaded yet".to_owned(),
        Some(PageSecurity::Local) | None => String::new(),
    };
    if !how.is_empty() {
        info.push_str("  ");
        info.push_str(&how);
    }
    // See spec/web/browser-security#R28 (Q7): the private pages of a run share one store.
    if ed.is_web_page(buffer) && ed.web_profile(buffer) == crate::web_profile::PRIVATE_PROFILE {
        info.push_str(&format!("  {PRIVATE_STORE_NOTE}"));
    }
    // See spec/web/browser-security#R39.
    if ed.is_web_page(buffer) {
        if let Some(version) = &ed.browser.web.engine_version {
            info.push_str(&format!("  WebKit {version}"));
        }
    }
    Ok(info)
}

pub(super) fn install(ed: &mut Editor) {
    ed.define_command(
        Command::new(
            "web-page-info",
            Effect::Pure,
            "Show the full URL of the page in the echo area, and how it arrived: secure, with \
             the server's certificate and its issuer, or not secure.",
            here!(),
        )
        .keys(&[(PAGE_NORMAL_LAYER, "g l"), (PAGE_EMACS_LAYER, "C-c C-l")])
        .run(|ed, inv| {
            let info = page_info(ed, inv.buffer)?;
            ed.set_message(info);
            Ok(())
        }),
    );
}
