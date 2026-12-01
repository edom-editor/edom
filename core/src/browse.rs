//! Browsing: pages fetched from `file:`, `http:` and `https:` URLs, shown as rendered
//! documents in read-only buffers. HTML and CSS only; no scripts run.
//!
//! A page is a buffer with a rendered form ([`Editor::attach_document`]): the parsed elements
//! hang under the buffer's `document` element with authority [`Authority::Mirrored`], and the
//! buffer's text is their projection, so point, motions, search and selection work on it.
//! The buffer also has a [`Page`]: its URL, title, history and what is loading.
//!
//! **Nothing here blocks the editor's thread.** [`Editor::browse`] starts a thread that
//! fetches through the network choke point ([`crate::net`]) and returns at once; the buffer
//! shows that it is loading. The same thread then does everything whose cost grows with the
//! page: it decodes the body, parses it, builds the page's nodes with the ids they will have
//! in the tree ([`crate::Fragment`]), projects them to text and builds the rope of that
//! text. It puts the result in an inbox and calls the waker
//! ([`Editor::set_background_waker`]); the host then calls [`Editor::poll_background`] on
//! the editor's thread, which attaches the page: a pointer per node and a few assignments.
//! A result nobody is waiting for any more (the load was cancelled, or the buffer has gone
//! on to another URL) is dropped, on another thread again if it is large. So is the page
//! that a new one replaces.
//!
//! The parser is not in the core: the engine installs one ([`PageParser`]). Without one,
//! HTML is shown as its source.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use edom_protocol::{BufferId, Effect, Value, WireError};
use url::Url;

use crate::command::Command;
use crate::command::Invocation;
use crate::editor::RenderedForm;
use crate::editor::{Editor, GLOBAL_LAYER};
use crate::focus::{LINK_LAYER, PAGE_EMACS_LAYER, PAGE_LAYER, PAGE_NORMAL_LAYER};
use crate::here;
use crate::link_check::{self, LinkFrom};
use crate::minibuffer::{AfterPrompt, Candidate, Prompt, PromptAction, BAD_INPUT};
use crate::net::{decode_body, media_type, Fetcher, NetError, Request, Response};
use crate::tree::{Authority, NodeId, NodeIds, NodeSpec, Role};

/// Error kind for a page that cannot be fetched or shown.
pub const PAGE_ERROR: &str = "page-error";
/// Error kind for a page command in a buffer that shows no page.
pub const NOT_A_PAGE: &str = "not-a-page";

/// A page's body may be at most this long (8 MiB, the limit for opening a file).
pub const DEFAULT_MAX_PAGE_SIZE: u64 = crate::files::DEFAULT_MAX_FILE_SIZE;
/// A stylesheet may be at most this long.
pub const MAX_STYLESHEET_SIZE: u64 = 1024 * 1024;
/// At most this many external stylesheets of a page are fetched.
pub const MAX_STYLESHEETS: usize = 16;
/// How long a fetch may take.
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(30);

/// Turns the source of an HTML document into a description of its element tree. The engine
/// installs one ([`Editor::set_page_parser`]); the core has no HTML parser of its own.
pub trait PageParser: Send + Sync {
    fn parse_html(&self, source: &str) -> NodeSpec;
}

/// Called from a background thread when [`Editor::poll_background`] has something to do. It
/// must be cheap and must not block.
pub type BackgroundWaker = Arc<dyn Fn() + Send + Sync>;

/// What a buffer that shows a page knows about it.
#[derive(Debug, Clone)]
pub struct Page {
    pub(crate) url: Url,
    /// The URL the shown document was committed from, as edom knows it and not as the
    /// page says: WebKit's committed URL for a web view's page (its navigation delegate's
    /// `didCommitNavigation`), the response's URL for a page edom fetched. What a `page`
    /// grant is checked against (spec/web/browser-security.md#R55); `None` until a document
    /// is shown. A script's `pushState` and its `meta` report change `url`, never this.
    pub(crate) committed: Option<Url>,
    pub(crate) title: Option<String>,
    /// The URLs visited in this buffer, oldest first, and which of them is shown. For a
    /// page the host's web view shows this is a copy of the view's own history.
    pub(crate) history: Vec<Url>,
    pub(crate) at: usize,
    /// The URL being fetched for this buffer, if one is.
    pub(crate) loading: Option<Url>,
    /// Whether anything has been shown yet.
    pub(crate) loaded: bool,
    /// Counts the pages shown in this buffer, so late stylesheets of an earlier page are
    /// recognised.
    pub(crate) serial: u64,
    /// The host's web view shows the page ([`crate::web`]); nothing is fetched here.
    pub(crate) web: bool,
    /// Counts the stylesheets that have arrived for the page shown.
    style_rev: u64,
    source: String,
}

impl Page {
    /// The URL of the page shown, or of the first page being fetched.
    pub fn url(&self) -> &str {
        self.url.as_str()
    }

    /// The page's `<title>`, if it has one.
    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    /// The URL being fetched for this buffer, if one is.
    pub fn loading(&self) -> Option<&str> {
        self.loading.as_ref().map(Url::as_str)
    }

    /// The URLs visited in this buffer, oldest first.
    pub fn history(&self) -> Vec<&str> {
        self.history.iter().map(Url::as_str).collect()
    }

    /// Which entry of [`Page::history`] is shown.
    pub fn history_index(&self) -> usize {
        self.at
    }

    /// Changes whenever the stylesheets a renderer should apply have changed: another page,
    /// or an external stylesheet of this one arriving.
    pub fn style_revision(&self) -> (u64, u64) {
        (self.serial, self.style_rev)
    }

    /// The decoded text the page was parsed from.
    pub fn source(&self) -> &str {
        &self.source
    }
}

/// How a navigation relates to the buffer's history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Visit {
    /// A new entry after the current one; what was ahead is dropped.
    Push,
    /// The current entry again.
    Reload,
    /// The entry at this index.
    Entry(usize),
}

#[derive(Debug, Clone)]
enum LoadKind {
    Page { visit: Visit },
    Stylesheet { link: NodeId, serial: u64 },
}

#[derive(Debug, Clone)]
struct Load {
    buffer: BufferId,
    url: Url,
    kind: LoadKind,
}

/// A page ready to be attached: everything about a response that takes time to work out,
/// worked out where it was fetched.
struct Prepared {
    /// Where the body came from, with the fragment that was asked for.
    url: Url,
    form: RenderedForm,
    title: Option<String>,
    /// The `link` elements that name stylesheets, and the sheets' URLs.
    stylesheets: Vec<(NodeId, Url)>,
    /// The element the URL's fragment names.
    target: Option<NodeId>,
    source: String,
    lossy: bool,
}

/// What a fetch thread hands back.
enum Arrival {
    Page(Result<Box<Prepared>, WireError>),
    /// The text of a stylesheet, as a text leaf to hang under its `link` element.
    Stylesheet(Result<RenderedForm, NetError>),
}

impl Arrival {
    /// How many nodes dropping this frees.
    fn nodes(&self) -> usize {
        match self {
            Arrival::Page(Ok(prepared)) => prepared.form.len(),
            _ => 0,
        }
    }
}

type Inbox = Arc<Mutex<Vec<(u64, Arrival)>>>;

/// A page's thread parses and builds recursively, as deep as the page nests.
const PAGE_THREAD_STACK: usize = 32 * 1024 * 1024;

pub(crate) struct Browser {
    parser: Option<Arc<dyn PageParser>>,
    pub(crate) pages: HashMap<BufferId, Page>,
    /// The fetches whose results are still wanted, by id.
    loads: HashMap<u64, Load>,
    next_load: u64,
    inbox: Inbox,
    max_page_size: u64,
    /// The pages the host's web views show.
    pub(crate) web: crate::web::WebPages,
    /// The profile of each page, and which profiles are saved.
    pub(crate) profiles: crate::web_profile::WebProfiles,
}

/// The search engine words go to unless the init file sets another.
pub const DEFAULT_SEARCH_ENGINE: &str = "https://duckduckgo.com/?q=%s";

/// The setting.
pub const SEARCH_ENGINE: &str = "search-engine";

/// The template must be an `http(s)` URL.
fn check_search_engine(ed: &mut Editor, _: Option<BufferId>) -> Result<(), WireError> {
    let template = ed.search_engine();
    let probe = template.replace("%s", "edom");
    match Url::parse(&probe) {
        Ok(url) if matches!(url.scheme(), "https" | "http") => Ok(()),
        _ => Err(WireError::new(
            BAD_INPUT,
            format!("{template} is not an http(s) URL"),
        )),
    }
}

impl Browser {
    pub(crate) fn new() -> Browser {
        Browser {
            parser: None,
            pages: HashMap::new(),
            loads: HashMap::new(),
            next_load: 1,
            inbox: Arc::default(),
            max_page_size: DEFAULT_MAX_PAGE_SIZE,
            web: crate::web::WebPages::default(),
            profiles: crate::web_profile::WebProfiles::default(),
        }
    }

    pub(crate) fn forget(&mut self, buffer: BufferId) {
        self.pages.remove(&buffer);
        self.loads.retain(|_, load| load.buffer != buffer);
        self.web.forget(buffer);
    }
}

/// What a string typed at a URL prompt names ([`Editor::parse_location`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Location {
    /// A bookmark's keyword, with the words after it in its URL.
    Keyword { keyword: String, url: Url },
    /// An `http:`, `https:` or `file:` URL as typed.
    Url(Url),
    /// A file's path.
    File(Url),
    /// A host name, with `https://` put in front.
    Host(Url),
    /// Words for the search engine.
    Search(Url),
}

impl Location {
    pub(crate) fn into_url(self) -> Url {
        match self {
            Location::Keyword { url, .. }
            | Location::Url(url)
            | Location::File(url)
            | Location::Host(url)
            | Location::Search(url) => url,
        }
    }
}

/// What reading a location depends on, taken from the editor so that a location can be
/// read on another thread ([`Editor::location_rules`]).
#[derive(Debug, Clone)]
pub(crate) struct LocationRules {
    /// The bookmarks' keywords and their URLs.
    pub(crate) keywords: Vec<(String, String)>,
    pub(crate) search_engine: String,
    /// What a relative path is relative to.
    pub(crate) dir: std::path::PathBuf,
    pub(crate) home: Option<std::path::PathBuf>,
}

impl LocationRules {
    /// See [`Editor::parse_location`]. `exists` says whether a file is there.
    pub(crate) fn parse(
        &self,
        input: &str,
        exists: &dyn Fn(&std::path::Path) -> bool,
    ) -> Result<Location, WireError> {
        let input = input.trim();
        if input.is_empty() {
            return Err(WireError::new(BAD_INPUT, "No URL given"));
        }
        // A bookmark's keyword, and words for its `%s` (decision 0025).
        if let Some((keyword, url)) = keyword_url(&self.keywords, input) {
            return Url::parse(&url)
                .map(|url| Location::Keyword { keyword, url })
                .map_err(|error| page_error(format!("{url} is not a URL: {error}")));
        }
        if let Ok(url) = Url::parse(input) {
            if matches!(url.scheme(), "http" | "https" | "file") {
                return Ok(Location::Url(url));
            }
            if input.contains("://") {
                return Err(page_error(format!(
                    "Cannot open {input}: no support for {}: URLs",
                    url.scheme()
                )));
            }
        }
        let path = crate::files::expand_path_in(self.home.as_deref(), input, &self.dir);
        let pathlike = ["/", "~", "./", "../"]
            .iter()
            .any(|prefix| input.starts_with(prefix));
        if pathlike || exists(&path) {
            return Url::from_file_path(&path)
                .map(Location::File)
                .map_err(|()| page_error(format!("{} is not an absolute path", path.display())));
        }
        // Words, or one word that cannot be a host (no dot, no port, not `localhost`), are
        // a search.
        let host_like =
            input.contains('.') || input.contains(':') || input.eq_ignore_ascii_case("localhost");
        if input.contains(char::is_whitespace) || !host_like {
            return search_url_with(&self.search_engine, input).map(Location::Search);
        }
        Url::parse(&format!("https://{input}"))
            .map(Location::Host)
            .map_err(|error| page_error(format!("{input} is not a URL: {error}")))
    }
}

/// The URL of `template` (a search engine: `%s` where the query goes) for `query`.
pub(crate) fn search_url_with(template: &str, query: &str) -> Result<Url, WireError> {
    let encoded: String = url::form_urlencoded::byte_serialize(query.trim().as_bytes()).collect();
    let url = if template.contains("%s") {
        template.replace("%s", &encoded)
    } else {
        format!("{template}{encoded}")
    };
    Url::parse(&url).map_err(|error| page_error(format!("Bad search engine {template}: {error}")))
}

/// A search engine's name as a person says it: `Startpage` for
/// `https://www.startpage.com/search?q=%s`.
pub(crate) fn search_engine_name(template: &str) -> String {
    let host = Url::parse(&template.replace("%s", "edom"))
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .unwrap_or_default();
    let labels: Vec<&str> = host.split('.').collect();
    let name = match labels.len() {
        0 | 1 => host.as_str(),
        n => labels[n - 2],
    };
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => "the search engine".to_owned(),
    }
}

fn page_error(message: impl Into<String>) -> WireError {
    WireError::new(PAGE_ERROR, message)
}

fn element(name: &str, children: Vec<NodeSpec>) -> NodeSpec {
    NodeSpec::Element {
        name: name.to_owned(),
        attrs: Vec::new(),
        children,
    }
}

/// A document that shows `text` as it is, in a `pre`.
fn plain_document(text: &str) -> NodeSpec {
    element(
        "html",
        vec![element(
            "body",
            vec![element("pre", vec![NodeSpec::Text(text.to_owned())])],
        )],
    )
}

/// A document that says a page could not be shown.
fn error_document(url: &Url, message: &str) -> NodeSpec {
    element(
        "html",
        vec![element(
            "body",
            vec![
                element(
                    "h1",
                    vec![NodeSpec::Text("This page did not load".to_owned())],
                ),
                element("p", vec![NodeSpec::Text(url.to_string())]),
                element("p", vec![NodeSpec::Text(message.to_owned())]),
            ],
        )],
    )
}

/// Turn a response into a page ready to attach: decode it, parse it, build its nodes with
/// ids from `ids`, project them. `fragment` is the place in the page that was asked for,
/// for a response whose URL names none. This is the expensive part of showing a page and
/// runs on the thread that fetched it.
fn prepare(
    mut response: Response,
    fragment: Option<&str>,
    parser: Option<&Arc<dyn PageParser>>,
    ids: &NodeIds,
) -> Result<Box<Prepared>, WireError> {
    // The place asked for comes with the page, wherever redirects led.
    if response.url.fragment().is_none() {
        response.url.set_fragment(fragment);
    }
    let content_type = response.content_type.as_deref();
    let media = media_type(content_type);
    let (text, lossy) = decode_body(&response.body, content_type);
    let html = match media.as_deref() {
        Some("text/html" | "application/xhtml+xml") => true,
        Some(other) if other.starts_with("text/") => false,
        None => looks_like_html(&text),
        Some(other) => {
            return Err(page_error(format!(
                "Cannot show {}: its type is {other}",
                response.url
            )));
        }
    };
    let content = match (parser, html) {
        (Some(parser), true) => parser.parse_html(&text),
        _ => plain_document(&text),
    };
    let form = RenderedForm::build(ids, content, Authority::Mirrored);
    let nodes = form.fragment();
    let title = nodes
        .iter()
        .find(|node| node.element().is_some_and(|e| e.local_name() == "title"))
        .map(|node| nodes.text_content(node.id()).trim().to_owned())
        .filter(|title| !title.is_empty());
    let remote = matches!(response.url.scheme(), "http" | "https");
    let stylesheets = nodes
        .iter()
        .filter_map(|node| {
            let link = node.element()?;
            let stylesheet = link.local_name() == "link"
                && link
                    .attr("rel")?
                    .split_ascii_whitespace()
                    .any(|rel| rel.eq_ignore_ascii_case("stylesheet"));
            let href = link.attr("href").filter(|href| !href.is_empty())?;
            stylesheet
                .then(|| response.url.join(href).ok())
                .flatten()
                // A page from the network may not read this machine's files (P-06).
                .filter(|url| !(remote && url.scheme() == "file"))
                .map(|url| (node.id(), url))
        })
        .take(MAX_STYLESHEETS)
        .collect();
    // A fragment names an element to start at.
    let target = response
        .url
        .fragment()
        .filter(|fragment| !fragment.is_empty())
        .and_then(|fragment| {
            nodes
                .iter()
                .find(|node| node.element().is_some_and(|e| e.id() == Some(fragment)))
        })
        .map(|node| node.id());
    Ok(Box::new(Prepared {
        url: response.url,
        form,
        title,
        stylesheets,
        target,
        source: text,
        lossy,
    }))
}

fn looks_like_html(text: &str) -> bool {
    let start: String = text
        .trim_start()
        .chars()
        .take(64)
        .collect::<String>()
        .to_ascii_lowercase();
    start.starts_with("<!doctype html") || start.starts_with("<html") || start.starts_with("<head")
}

impl Editor {
    // ----- configuration -------------------------------------------------------------------

    /// Replace the transport for `http:` and `https:` URLs (tests use [`crate::MemNet`]).
    pub fn set_fetcher(&mut self, fetcher: Arc<dyn Fetcher>) {
        self.broker.set_fetcher(fetcher);
    }

    /// Install the HTML parser pages are parsed with.
    pub fn set_page_parser(&mut self, parser: Arc<dyn PageParser>) {
        self.browser.parser = Some(parser);
    }

    /// Have `waker` called, from another thread, whenever [`Editor::poll_background`] has
    /// something to apply.
    pub fn set_background_waker(&mut self, waker: BackgroundWaker) {
        self.packages_waker(&waker);
        self.edit_server_set_waker(Some(waker.clone()));
        self.remote_control_set_waker(Some(waker.clone()));
        if let Some(saves) = &self.saves {
            saves.set_waker(waker.clone());
        }
        self.remote.hub.set_waker(Some(waker.clone()));
        self.broker.set_waker(waker);
    }

    /// The largest page body that is fetched, in bytes.
    pub fn max_page_size(&self) -> u64 {
        self.browser.max_page_size
    }

    pub fn set_max_page_size(&mut self, bytes: u64) {
        self.browser.max_page_size = bytes;
    }

    // ----- reading -------------------------------------------------------------------------

    /// The page `buffer` shows or is fetching, if it is a page buffer.
    pub fn page(&self, buffer: BufferId) -> Option<&Page> {
        self.browser.pages.get(&buffer)
    }

    /// How many fetches are under way whose results are still wanted.
    pub fn pending_loads(&self) -> usize {
        self.browser.loads.len()
    }

    /// The buffer that shows (or is fetching) `url`, if there is one.
    pub fn find_page_buffer(&self, url: &str) -> Option<BufferId> {
        let mut found: Vec<BufferId> = self
            .browser
            .pages
            .iter()
            .filter(|(_, page)| page.url.as_str() == url)
            .map(|(buffer, _)| *buffer)
            .collect();
        found.sort_unstable();
        found.first().copied()
    }

    // ----- URLs ----------------------------------------------------------------------------

    /// The URL a string typed by the user names. A bookmark's keyword, with words after it,
    /// is that bookmark's URL ([`Editor::bookmark_keyword_url`]). A `file:`, `http:` or
    /// `https:` URL is itself; a path (starting with `/`, `~`, `./` or `../`, or naming an existing file
    /// relative to the directory of `buffer`) is that file; anything else is taken for a
    /// host and gets `https://` in front.
    pub fn parse_location(&self, input: &str, buffer: BufferId) -> Result<Url, WireError> {
        let files = self.broker.files();
        self.location_rules(buffer)
            .parse(input, &|path| files.metadata(path).is_ok())
            .map(Location::into_url)
    }

    /// What [`Editor::parse_location`] goes by, for `buffer`: to read a location off the
    /// editor's thread.
    pub(crate) fn location_rules(&self, buffer: BufferId) -> LocationRules {
        LocationRules {
            keywords: self.url_keywords(),
            search_engine: self.search_engine(),
            dir: self.default_directory(buffer),
            home: self.broker.files().home_dir(),
        }
    }

    /// The search engine's URL for `query`.
    pub fn search_url(&self, query: &str) -> Result<Url, WireError> {
        search_url_with(&self.search_engine(), query)
    }

    /// Search with `template` from now on: an `http(s)` URL with `%s` where the query goes
    /// (without `%s`, the query is put at the end). The setting `search-engine`.
    pub fn set_search_engine(&mut self, template: &str) -> Result<(), WireError> {
        self.set_setting(SEARCH_ENGINE, Value::Str(template.to_owned()))
    }

    /// Where words typed as a URL are searched: the setting `search-engine`, a URL with
    /// `%s` for the query.
    pub fn search_engine(&self) -> String {
        self.setting_str_in(SEARCH_ENGINE, None)
            .unwrap_or_else(|| DEFAULT_SEARCH_ENGINE.to_owned())
    }

    // ----- navigation ----------------------------------------------------------------------

    /// Open what `location` names ([`Editor::parse_location`]) and make its buffer current.
    /// In a page buffer the page is replaced and the old one stays in the buffer's history;
    /// anywhere else a new buffer is made. Returns the buffer at once: the page arrives
    /// later, through [`Editor::poll_background`].
    pub fn browse(&mut self, location: &str) -> Result<BufferId, WireError> {
        let from = self.main_buffer();
        let url = self.parse_location(location, from)?;
        // A page of the host's web view and a page rendered here do not turn into each
        // other: a URL for the other kind gets a buffer of its own.
        let web = self.web_shows(&url);
        if web {
            self.broker
                .net()
                .allows(&url)
                .map_err(|error| page_error(error.message))?;
        }
        let same_kind = self
            .browser
            .pages
            .get(&from)
            .is_some_and(|page| page.web == web);
        let buffer = if same_kind {
            from
        } else {
            self.new_page_buffer(&url)?
        };
        // A location a prompt's answer gave that held a pasted password (a marked
        // pasteboard item) is not kept in the browsing history (minibuffer R99).
        if self.minibuffer.accepted_pasted_secret {
            self.browsing.unrecorded.insert(buffer);
        }
        if web {
            self.web_open(buffer, &url)?;
            // HTTPS first: a host name typed without a scheme is tried over https, and
            // if that fails over http, on the owner's yes unless the host is local
            // (P-03, decision 0190, `web/bar.rs`).
            let typed = location.trim();
            let schemeless = !typed
                .get(..6)
                .is_some_and(|start| start.eq_ignore_ascii_case("https:"));
            if url.scheme() == "https" && schemeless {
                let mut http = url.clone();
                if http.set_scheme("http").is_ok() {
                    self.web_set_fallback(buffer, http);
                }
            }
        } else {
            self.start_page_load(buffer, url, Visit::Push);
        }
        Ok(buffer)
    }

    /// A new, empty, read-only buffer in the current workspace that will show `url`, made
    /// current.
    pub(crate) fn new_page_buffer(&mut self, url: &Url) -> Result<BufferId, WireError> {
        let buffer = self.page_buffer_in(self.workspace, url.as_str(), url)?;
        self.switch_to_buffer(buffer)?;
        Ok(buffer)
    }

    /// Fetch the page of a buffer that a session brought back, for the first time.
    pub(crate) fn load_restored_page(&mut self, buffer: BufferId) {
        let Some(url) = self.browser.pages.get(&buffer).map(|page| page.url.clone()) else {
            return;
        };
        // With a host that shows web pages the page comes back in a web view, as
        // `browse-url` would open it. If that is refused the editor fetches it itself.
        if self.web_shows(&url) && self.web_open(buffer, &url).is_ok() {
            return;
        }
        self.start_page_load(buffer, url, Visit::Push);
    }

    /// A new, empty, read-only buffer named `name` in `workspace` that will show `url`.
    /// Nothing is fetched and the buffer is not made current.
    pub(crate) fn page_buffer_in(
        &mut self,
        workspace: NodeId,
        name: &str,
        url: &Url,
    ) -> Result<BufferId, WireError> {
        let buffer = self.create_text_node(workspace, name, "")?;
        self.set_buffer_read_only(buffer, true)?;
        // The mode of the view it will be shown in; loading gives it again where it differs.
        let mode = match self.web_shows(url) {
            true => crate::major_mode::WEB_MODE,
            false => crate::major_mode::EWW_MODE,
        };
        self.give_major_mode(buffer, mode);
        self.browser.pages.insert(
            buffer,
            Page {
                url: url.clone(),
                committed: None,
                title: None,
                history: Vec::new(),
                at: 0,
                loading: None,
                loaded: false,
                serial: 0,
                web: false,
                style_rev: 0,
                source: String::new(),
            },
        );
        Ok(buffer)
    }

    fn page_mut(&mut self, buffer: BufferId) -> Result<&mut Page, WireError> {
        let name = self.buffer_name(buffer).unwrap_or("").to_owned();
        self.browser
            .pages
            .get_mut(&buffer)
            .ok_or_else(|| WireError::new(NOT_A_PAGE, format!("Buffer {name} shows no page")))
    }

    /// Start fetching `url` for `buffer` on a background thread. An earlier fetch for the
    /// buffer is no longer waited for.
    fn start_page_load(&mut self, buffer: BufferId, url: Url, visit: Visit) {
        self.note_session_change();
        self.give_major_mode(buffer, crate::major_mode::EWW_MODE);
        self.cancel_loads(buffer);
        if let Some(page) = self.browser.pages.get_mut(&buffer) {
            page.loading = Some(url.clone());
        }
        self.set_message(format!(
            "Loading {}...",
            crate::web::shown_url(url.as_str())
        ));
        let max_len = self.browser.max_page_size;
        self.start_load(
            Load {
                buffer,
                url,
                kind: LoadKind::Page { visit },
            },
            max_len,
        );
    }

    fn start_load(&mut self, load: Load, max_len: u64) {
        let id = self.browser.next_load;
        self.browser.next_load += 1;
        // A fragment names a place in the page; it is not part of what is fetched.
        let mut url = load.url.clone();
        url.set_fragment(None);
        let request = Request {
            url,
            max_len,
            timeout: FETCH_TIMEOUT,
        };
        let is_page = matches!(load.kind, LoadKind::Page { .. });
        // A page is the owner's; a stylesheet is its page's, which may not reach a file or,
        // from a public page, the local network (P-17).
        let principal = if is_page {
            crate::net::NetPrincipal::Owner
        } else {
            match self.browser.pages.get(&load.buffer) {
                Some(page) => crate::net::NetPrincipal::Subresource {
                    page: page.url.clone(),
                },
                None => crate::net::NetPrincipal::Core("browse"),
            }
        };
        let fragment = load.url.fragment().map(str::to_owned);
        self.browser.loads.insert(id, load);
        let net = self.broker.net().clone();
        let inbox = self.browser.inbox.clone();
        let waker = self.broker.waker();
        let parser = self.browser.parser.clone();
        let ids = self.tree.ids();
        let spawned = std::thread::Builder::new()
            .name("edom-fetch".to_owned())
            .stack_size(if is_page {
                PAGE_THREAD_STACK
            } else {
                256 * 1024
            })
            .spawn(move || {
                let result = net.fetch_as(&request, &principal);
                // Everything that takes time is done here, not where the result is applied.
                let arrival = if is_page {
                    Arrival::Page(result.map_err(|error| page_error(error.message)).and_then(
                        |response| prepare(response, fragment.as_deref(), parser.as_ref(), &ids),
                    ))
                } else {
                    Arrival::Stylesheet(result.map(|response| {
                        let (css, _) =
                            decode_body(&response.body, response.content_type.as_deref());
                        RenderedForm::build(&ids, NodeSpec::Text(css), Authority::Mirrored)
                    }))
                };
                inbox
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push((id, arrival));
                if let Some(waker) = waker {
                    waker();
                }
            });
        if let Err(error) = spawned {
            let message = format!("Cannot start a fetch: {error}");
            let arrival = if is_page {
                Arrival::Page(Err(page_error(message)))
            } else {
                Arrival::Stylesheet(Err(NetError::new(
                    crate::net::NetErrorKind::Failed,
                    message,
                )))
            };
            self.browser
                .inbox
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((id, arrival));
        }
    }

    /// Stop waiting for whatever is being fetched for `buffer`. The fetches themselves run
    /// to their end or their timeout on their threads; their results are dropped. Returns
    /// whether anything was being fetched.
    pub fn cancel_loads(&mut self, buffer: BufferId) -> bool {
        let before = self.browser.loads.len();
        self.browser.loads.retain(|_, load| load.buffer != buffer);
        let mut stopped = self.browser.loads.len() != before;
        if let Some(page) = self.browser.pages.get_mut(&buffer) {
            if page.web && page.loading.is_some() {
                // The view is told to stop; it reports back what it then shows.
                stopped = true;
                self.browser
                    .web
                    .push(crate::web::WebCommand::Stop { buffer });
            }
            page.loading = None;
        }
        stopped
    }

    /// Apply what background work has finished since the last call: fetched pages are
    /// attached, stylesheets added. Call it on the editor's thread when the waker fires, or
    /// between frames. Returns whether anything was applied.
    ///
    /// The pages come parsed, built and projected from the threads that fetched them, so
    /// what this costs does not grow with the nodes of a page that arrives. A page that is
    /// replaced costs one walk over its nodes; they are freed on another thread.
    pub fn poll_background(&mut self) -> bool {
        let arrived = std::mem::take(
            &mut *self
                .browser
                .inbox
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        let mut changed = false;
        for (id, arrival) in arrived {
            // Not wanted any more: cancelled, superseded, or the buffer is gone.
            let Some(load) = self.browser.loads.remove(&id) else {
                crate::work::drop_elsewhere(arrival.nodes(), arrival);
                continue;
            };
            changed = true;
            match (load.kind, arrival) {
                (LoadKind::Page { visit }, Arrival::Page(result)) => {
                    self.page_arrived(load.buffer, &load.url, visit, result);
                }
                (LoadKind::Stylesheet { link, serial }, Arrival::Stylesheet(result)) => {
                    self.stylesheet_arrived(load.buffer, link, serial, result);
                }
                // A thread answers with what it was asked for.
                (LoadKind::Page { .. }, Arrival::Stylesheet(_))
                | (LoadKind::Stylesheet { .. }, Arrival::Page(_)) => {}
            }
        }
        // What the mirror thread has built of the host's web pages.
        changed |= self.web_poll();
        // What the blocker's thread has fetched and converted.
        changed |= self.blocker_poll();
        // What use-package's fetches have made (decision 0065).
        changed |= self.use_packages_poll();
        // What a picker's threads have listed, found and matched.
        changed |= self.pickers_poll();
        // What the searches exported lists run again have found.
        changed |= self.exports_poll();
        // What a URL prompt's thread has matched.
        changed |= self.url_prompt_poll();
        // The directories listed for a file name prompt.
        changed |= self.dir_listings_poll();
        // Visited files that changed on disk (FILES-0016).
        // Saves the save writer has written (FILES-0020), before what the watcher saw.
        changed |= self.saves_poll();
        // Auto-saves that failed are said (FILES R59).
        changed |= self.auto_save_poll();
        changed |= self.auto_revert_poll();
        // PDFs rewritten on disk, and what SyncTeX searches found (spec/web/pdf.md).
        changed |= self.pdf_poll();
        // What the threads that talk to hosts brought (spec/platform/remote-files.md).
        changed |= self.remote_files_poll();
        // What the terminals' programs have printed.
        changed |= self.terminals_poll();
        // Files programs in terminals asked edom-edit to open.
        changed |= self.edit_server_poll();
        // The trees that parse threads have finished.
        changed |= self.syntax_poll();
        // The input method's table, read from the installed Agda.
        changed |= self.input_method_poll();
        // What `:!` commands printed.
        changed |= self.evil_shell_poll();
        // What background jobs brought (spec/packages/model.md#R28), before the packages'
        // own polls, which may draw what a job's answer changed.
        changed |= self.jobs_poll();
        // What packages' threads brought: the project environments direnv has computed,
        // what the helia daemon, the helia CLI and the sync replica answered.
        changed |= self.packages_poll();
        // The candidates a prompt drew without their Lisp annotation are asked about, and
        // the answers that came are drawn (decision 0186).
        changed |= self.lisp_annotations_poll();
        // How caffeinate ended.
        changed |= self.caffeinate_poll();
        // A question about trust that a feature queued, once nothing else is asked.
        if self.trust_question_pending() && self.minibuffer().is_none() {
            self.trust_ask_next();
            changed |= self.minibuffer().is_some();
        }
        changed
    }

    fn page_arrived(
        &mut self,
        buffer: BufferId,
        url: &Url,
        visit: Visit,
        result: Result<Box<Prepared>, WireError>,
    ) {
        if self.tree.buffer(buffer).is_none() {
            if let Ok(prepared) = result {
                crate::work::drop_elsewhere(prepared.form.len(), prepared);
            }
            return;
        }
        if let Some(page) = self.browser.pages.get_mut(&buffer) {
            page.loading = None;
        }
        let shown = result.and_then(|prepared| self.show_prepared(buffer, *prepared, visit));
        if let Err(error) = shown {
            // A buffer with nothing in it yet shows the failure; a page stays as it is.
            let empty = self.page(buffer).is_some_and(|page| !page.loaded);
            if empty {
                let form = RenderedForm::build(
                    &self.tree.ids(),
                    error_document(url, &error.message),
                    Authority::Mirrored,
                );
                let _ = self.attach_rendered(buffer, form);
            }
            self.set_message(error.message);
        }
    }

    /// Show a response as the page of `buffer`, or of a new buffer made current when
    /// `buffer` is `None`: decode it, parse it, attach it and fetch its stylesheets. This is
    /// what a finished fetch ends in; a host that already has the bytes (a file it read
    /// itself) calls it directly.
    pub fn show_page(
        &mut self,
        buffer: Option<BufferId>,
        response: Response,
    ) -> Result<BufferId, WireError> {
        let buffer = match buffer {
            Some(buffer) => {
                self.page_mut(buffer)?;
                buffer
            }
            None => self.new_page_buffer(&response.url)?,
        };
        self.cancel_loads(buffer);
        // On the calling thread: the caller has the bytes and wants the page now.
        let prepared = prepare(
            response,
            None,
            self.browser.parser.as_ref(),
            &self.tree.ids(),
        )?;
        self.show_prepared(buffer, *prepared, Visit::Push)?;
        Ok(buffer)
    }

    /// Make a prepared page the page of `buffer`. Nothing here walks the page.
    fn show_prepared(
        &mut self,
        buffer: BufferId,
        prepared: Prepared,
        visit: Visit,
    ) -> Result<(), WireError> {
        let Prepared {
            url,
            form,
            title,
            stylesheets,
            target,
            source,
            lossy,
        } = prepared;
        let response_url = url;
        self.attach_rendered(buffer, form)?;
        let name = title.clone().unwrap_or_else(|| response_url.to_string());
        self.rename_node(buffer, &name);

        let page = self.page_mut(buffer)?;
        match visit {
            Visit::Push => {
                if page.loaded {
                    page.history.truncate(page.at + 1);
                }
                page.history.push(response_url.clone());
                page.at = page.history.len() - 1;
            }
            Visit::Reload => {
                if let Some(entry) = page.history.get_mut(page.at) {
                    *entry = response_url.clone();
                }
            }
            Visit::Entry(index) => page.at = index.min(page.history.len().saturating_sub(1)),
        }
        page.url = response_url.clone();
        page.committed = Some(response_url.clone());
        page.title = title;
        page.loaded = true;
        page.serial += 1;
        page.style_rev = 0;
        page.source = source;
        let serial = page.serial;
        self.history_visit(buffer);

        match target {
            Some(target) => self.set_focus(target)?,
            None => self.set_point(buffer, 0)?,
        }

        for (link, url) in stylesheets {
            self.start_load(
                Load {
                    buffer,
                    url,
                    kind: LoadKind::Stylesheet { link, serial },
                },
                MAX_STYLESHEET_SIZE,
            );
        }
        self.set_message(if lossy {
            format!("{response_url} is not valid UTF-8; the bytes that are not were replaced")
        } else {
            format!("Loaded {response_url}")
        });
        Ok(())
    }

    fn stylesheet_arrived(
        &mut self,
        buffer: BufferId,
        link: NodeId,
        serial: u64,
        result: Result<RenderedForm, NetError>,
    ) {
        let current = self.page(buffer).is_some_and(|page| page.serial == serial);
        if !current || self.tree.element(link).is_none() {
            return;
        }
        match result {
            Ok(sheet) => {
                // The sheet's text hangs under its `link` element, where a renderer finds
                // it in document order with the page's `style` elements. A `link` is never
                // shown, so the page's projection does not change and is not built again.
                if self
                    .tree
                    .graft(link, usize::MAX, sheet.into_fragment())
                    .is_ok()
                {
                    if let Some(page) = self.browser.pages.get_mut(&buffer) {
                        page.style_rev += 1;
                    }
                    if let Some(document) = self.tree.document_of(buffer) {
                        self.projections.mark_current(document, &self.tree);
                    }
                }
            }
            Err(error) => self.set_message(format!("Stylesheet not loaded: {}", error.message)),
        }
    }

    /// Go `steps` entries forward in the history of page buffer `buffer` (back if negative).
    pub fn page_history_go(&mut self, buffer: BufferId, steps: i64) -> Result<(), WireError> {
        let page = self.page_mut(buffer)?;
        let target = page.at as i64 + steps;
        if target < 0 || target >= page.history.len() as i64 {
            return Err(page_error(if steps < 0 {
                "No earlier page in this buffer"
            } else {
                "No later page in this buffer"
            }));
        }
        let url = page.history[target as usize].clone();
        if page.web {
            // The view goes through its own history; the navigation comes back through
            // `Editor::web_navigation` like any other.
            page.loading = Some(url);
            self.web_go(buffer, target as usize);
            return Ok(());
        }
        self.start_page_load(buffer, url, Visit::Entry(target as usize));
        Ok(())
    }

    /// Fetch the page of `buffer` again.
    pub fn page_reload(&mut self, buffer: BufferId) -> Result<(), WireError> {
        self.page_reload_from(buffer, false)
    }

    /// Fetch the page of `buffer` again; with `origin`, a web view loads it from the
    /// server without what it has cached. The editor's own fetches keep no cache.
    pub fn page_reload_from(&mut self, buffer: BufferId, origin: bool) -> Result<(), WireError> {
        let page = self.page_mut(buffer)?;
        let url = page.url.clone();
        if page.web {
            page.loading = Some(url);
            self.web_command(if origin {
                crate::web::WebCommand::ReloadFromOrigin { buffer }
            } else {
                crate::web::WebCommand::Reload { buffer }
            });
            return Ok(());
        }
        self.start_page_load(buffer, url, Visit::Reload);
        Ok(())
    }

    // ----- links ---------------------------------------------------------------------------

    /// Focus the `count`-th link after point in `buffer` (before point if negative),
    /// wrapping around the page. Returns the link.
    ///
    /// The links that have text, with where their text starts, are listed in the page's
    /// projection ([`crate::Projection::links`]), which the editor keeps current; this is a
    /// binary search in that list and visits no node of the page.
    pub fn focus_link(&mut self, buffer: BufferId, count: i64) -> Result<NodeId, WireError> {
        self.page_mut(buffer)?;
        let point = self.buf(buffer)?.point();
        let focused = self.focus_in(buffer);
        let links = self
            .page_projection(buffer)
            .map(crate::Projection::links)
            .unwrap_or_default();
        if links.is_empty() {
            return Err(page_error("This page has no links"));
        }
        // The links whose text starts at point (nested links start together).
        let before = links.partition_point(|(start, _)| *start < point);
        let through = links.partition_point(|(start, _)| *start <= point);
        // The link the cursor is on counts as the starting place, not as the next link.
        let here = (before..through).find(|index| {
            let node = links[*index].1;
            node == focused || self.tree.is_within(focused, node)
        });
        let len = links.len() as i64;
        let index = match here {
            Some(index) => index as i64 + count,
            None if count > 0 => through as i64 + count - 1,
            None => before as i64 + count,
        };
        let link = links[index.rem_euclid(len) as usize].1;
        self.set_focus(link)?;
        self.web_show_focus(link);
        Ok(link)
    }

    /// The URL a link element points to, resolved against the URL of the page it is in.
    pub fn link_target(&self, link: NodeId) -> Option<Url> {
        let href = self.tree.element(link)?.attr("href")?;
        let buffer = self.buffer_of_node(link)?;
        self.page(buffer)?.url.join(href.trim()).ok()
    }

    /// Follow link element `link`: a link to another place in the same page moves there,
    /// anything else is fetched into the link's buffer.
    pub fn follow_link(&mut self, link: NodeId) -> Result<(), WireError> {
        let buffer = self
            .buffer_of_node(link)
            .filter(|buffer| self.browser.pages.contains_key(buffer))
            .ok_or_else(|| WireError::new(NOT_A_PAGE, "The link is not in a page"))?;
        if self.is_web_page(buffer) {
            // The page follows its own link: scripts that handle the click run, and the
            // navigation comes back through `Editor::web_navigation`.
            return self.web_click(link);
        }
        let Some(url) = self.link_target(link) else {
            return Err(page_error("The link has no usable target"));
        };
        let page = self.page_mut(buffer)?;
        let mut here = page.url.clone();
        here.set_fragment(None);
        let mut there = url.clone();
        there.set_fragment(None);
        if here == there && url.fragment().is_some() {
            let fragment = url.fragment().unwrap_or("");
            let top = self
                .tree
                .document_of(buffer)
                .and_then(|document| self.tree.rendered_form(document));
            let target = top.and_then(|top| self.tree.element_by_id(top, fragment));
            return match target {
                Some(target) => self.set_focus(target),
                None => Err(page_error(format!("No element #{fragment} in this page"))),
            };
        }
        if !matches!(url.scheme(), "http" | "https" | "file") {
            return Err(page_error(format!(
                "Cannot open {}: no support for {}: URLs",
                crate::web::shown_url(url.as_str()),
                crate::unicode::shown_name(url.scheme(), 64)
            )));
        }
        // Say where it goes, and ask first if that is not where it says, or a file
        // from a page that is not one (P-06, P-07).
        let text = self.tree.text_content(link);
        let from = self.page(buffer).map(|page| page.url.clone());
        // A public page's link to the owner's network is the page's, asked about as a
        // window of that page there would be (spec/web/browser-security.md#R91, R66): the
        // owner chose the link, the page chose where it goes. Each is asked: edom's own
        // fetch keeps no cookies, but it is a `GET` the page chose to the router.
        let local = |url: &Url| {
            url.host()
                .is_some_and(|host| crate::net::is_local_host(&host))
        };
        if let Some(source) = from
            .as_ref()
            .filter(|from| from.host().is_some() && !local(from))
            .filter(|_| matches!(url.scheme(), "http" | "https") && local(&url))
        {
            let origin = source.origin().ascii_serialization();
            let shown = crate::web::shown_url(url.as_str());
            let refused = format!("Refused {origin}'s navigation to {shown} on your network");
            let said = refused.clone();
            let prompt = Prompt::call(
                format!("{origin} wants to open {shown} on your network: y / n "),
                move |ed, typed| {
                    if typed.trim() != "y" {
                        ed.set_message(said.clone());
                        return Ok(AfterPrompt::Done);
                    }
                    if ed.page(buffer).is_some() {
                        ed.start_page_load(buffer, url.clone(), Visit::Push);
                        ed.set_message(format!(
                            "Following {}",
                            crate::web::shown_url(url.as_str())
                        ));
                    }
                    Ok(AfterPrompt::Done)
                },
            )
            .candidates(vec![
                Candidate::annotated("n", "refuse"),
                Candidate::annotated("y", "follow it"),
            ])
            .require_match(true)
            // Only a key the owner types answers it, as the page's (R21).
            .owner_only();
            if self.prompt(prompt).is_err() {
                self.set_message(refused);
            }
            return Ok(());
        }
        let doubt = from
            .as_ref()
            .and_then(|from| link_check::doubt(&text, &url, LinkFrom::Page(from)));
        match doubt {
            None => {
                self.start_page_load(buffer, url.clone(), Visit::Push);
                self.set_message(format!("Following {}", crate::web::shown_url(url.as_str())));
                Ok(())
            }
            Some(why) => self.confirm(
                &format!("Open {}? {why}.", crate::web::shown_url(url.as_str())),
                move |ed| {
                    if ed.page(buffer).is_some() {
                        ed.start_page_load(buffer, url.clone(), Visit::Push);
                        ed.set_message(format!(
                            "Following {}",
                            crate::web::shown_url(url.as_str())
                        ));
                    }
                    Ok(AfterPrompt::Done)
                },
            ),
        }
    }
}

// ----- commands ----------------------------------------------------------------------------

fn count(inv: &Invocation) -> i64 {
    inv.prefix_arg.unwrap_or(1)
}

pub(crate) fn install(ed: &mut Editor) {
    ed.define_core_setting(
        crate::settings::spec(
            SEARCH_ENGINE,
            crate::package::SettingKind::Str,
            Value::Str(DEFAULT_SEARCH_ENGINE.to_owned()),
            "Where words typed as a URL are searched: an http(s) URL with %s where the query \
             goes, such as https://www.startpage.com/search?q=%s.",
        ),
        Some(check_search_engine),
    );
    use Effect::{External, Local};

    ed.define_command(
        Command::new(
            "browse-url",
            External,
            "Read a URL in the minibuffer and show the page: http:, https: or file:, a file \
             name, or a host name (https is assumed). In a page the new page replaces it and the \
             old one stays in the buffer's history; elsewhere a new buffer is made. The page is \
             fetched in the background. HTML and CSS only: no scripts run and no images load. \
             Given a URL as an argument, opens it without asking.",
            here!(),
        )
        .keys(&[
            (GLOBAL_LAYER, "C-x g"),
            (PAGE_NORMAL_LAYER, "o"),
            (PAGE_EMACS_LAYER, "G"),
        ])
        .run(|ed, inv| match inv.args.first() {
            Some(Value::Str(location)) => ed.browse(location).map(|_| ()),
            Some(other) => Err(WireError::new(
                BAD_INPUT,
                format!("browse-url takes a URL, not {other:?}"),
            )),
            None => {
                let current = ed
                    .page(inv.buffer)
                    .map(|page| page.url().to_owned())
                    .unwrap_or_default();
                ed.browse_url_prompt(inv.buffer, "URL: ", false, current)
            }
        }),
    );
    ed.define_command(
        Command::new(
            "web-search",
            External,
            "Search the web for words read in the minibuffer (the selection, if there is one, \
             to start with), with the search engine (DuckDuckGo unless `set-search-engine` says \
             otherwise). Given a string as an argument, searches for it without asking.",
            here!(),
        )
        .run(|ed, inv| match inv.args.first() {
            Some(Value::Str(query)) if !query.trim().is_empty() => {
                let url = ed.search_url(query)?;
                ed.browse(url.as_str()).map(|_| ())
            }
            Some(Value::Str(_)) => Ok(()),
            Some(other) => Err(WireError::new(
                BAD_INPUT,
                format!("web-search takes a string, not {other:?}"),
            )),
            None => {
                let initial = ed
                    .buffer(inv.buffer)
                    .zip(
                        ed.buffer(inv.buffer)
                            .and_then(|buffer| ed.selection_in(inv.buffer, buffer.point())),
                    )
                    .and_then(|(buffer, selection)| {
                        buffer.substring(selection.start, selection.end).ok()
                    })
                    .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
                    .unwrap_or_default();
                ed.prompt(
                    Prompt::new("Search: ", PromptAction::Command("web-search".to_owned()))
                        .initial_input(initial),
                )
            }
        }),
    );
    ed.define_command(
        Command::new(
            "set-search-engine",
            Local,
            "Search with another engine: a URL with %s where the query goes, such as \
             https://www.startpage.com/search?q=%s. The default is DuckDuckGo; an init file sets another \
             with (setopt search-engine TEMPLATE).",
            here!(),
        )
        .run(|ed, inv| match inv.args.first() {
            Some(Value::Str(template)) => ed.set_search_engine(template),
            _ => ed.prompt(
                Prompt::new(
                    "Search engine (%s is the query): ",
                    PromptAction::Command("set-search-engine".to_owned()),
                )
                .initial_input(ed.search_engine()),
            ),
        }),
    );
    ed.define_command(
        Command::new(
            "browse-url-new-buffer",
            External,
            "Read a URL or words in the minibuffer, as browse-url does (words are a search, a \
             bookmark keyword works), and open the page in a new page buffer, which is shown; \
             the page that was shown stays in its own buffer. In the current page's profile. \
             Given a URL as an argument, opens it without asking.",
            here!(),
        )
        .run(|ed, inv| match inv.args.first() {
            Some(Value::Str(location)) => {
                let url = ed.parse_location(location, inv.buffer)?;
                if !ed.web_shows(&url) {
                    // Files and pages edom renders itself open as browse-url opens them.
                    return ed.browse(url.as_str()).map(|_| ());
                }
                let profile = ed.web_profile(inv.buffer).to_owned();
                let buffer = ed.browse_in_new_buffer(url.as_str(), &profile)?;
                ed.switch_to_buffer(buffer)
            }
            Some(other) => Err(WireError::new(
                BAD_INPUT,
                format!("browse-url-new-buffer takes a URL, not {other:?}"),
            )),
            None => ed.browse_url_prompt(inv.buffer, "Open in a new buffer: ", true, String::new()),
        }),
    );
    ed.define_command(
        Command::new(
            "browse-back",
            External,
            "Go back to the page shown before this one in this buffer. It is fetched again.",
            here!(),
        )
        .keys(&[
            (PAGE_NORMAL_LAYER, "H"),
            (PAGE_NORMAL_LAYER, "C-o"),
            (PAGE_EMACS_LAYER, "l"),
            (PAGE_LAYER, "M-<left>"),
        ])
        .run(|ed, inv| ed.page_history_go(inv.buffer, -count(inv))),
    );
    ed.define_command(
        Command::new(
            "browse-forward",
            External,
            "Go forward again after going back in this buffer's history.",
            here!(),
        )
        .keys(&[
            (PAGE_NORMAL_LAYER, "L"),
            (PAGE_EMACS_LAYER, "r"),
            (PAGE_LAYER, "M-<right>"),
        ])
        .run(|ed, inv| ed.page_history_go(inv.buffer, count(inv))),
    );
    ed.define_command(
        Command::new(
            "browse-reload",
            External,
            "Fetch this page again. s-r (Command-R) and <f5> do it in every state, also while \
             a web page has the keyboard.",
            here!(),
        )
        .keys(&[
            (PAGE_NORMAL_LAYER, "R"),
            (PAGE_EMACS_LAYER, "g"),
            (PAGE_LAYER, "s-r"),
            (PAGE_LAYER, "<f5>"),
        ])
        .run(|ed, inv| ed.page_reload(inv.buffer)),
    );
    ed.define_command(
        Command::new(
            "browse-reload-from-origin",
            External,
            "Fetch this page again from its server, without what the web view has cached \
             (Command-Shift-R, as in Safari). A page the editor renders itself keeps no cache: \
             this is browse-reload there.",
            here!(),
        )
        .keys(&[(PAGE_LAYER, "s-R")])
        .run(|ed, inv| ed.page_reload_from(inv.buffer, true)),
    );
    ed.define_command(
        Command::new(
            "browse-stop",
            Local,
            "Stop waiting for the page this buffer is fetching. What is shown stays.",
            here!(),
        )
        .run(|ed, inv| {
            if ed.cancel_loads(inv.buffer) {
                ed.set_message("Stopped loading");
            } else {
                ed.set_message("Nothing is loading");
            }
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "next-link",
            Local,
            "Move to the next link of the page and focus it. With a count, the count-th.",
            here!(),
        )
        .keys(&[(PAGE_LAYER, "TAB")])
        .run(|ed, inv| {
            let link = ed.focus_link(inv.buffer, count(inv))?;
            echo_link(ed, link);
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "previous-link",
            Local,
            "Move to the previous link of the page and focus it. With a count, the count-th.",
            here!(),
        )
        .keys(&[(PAGE_LAYER, "S-TAB")])
        .run(|ed, inv| {
            let link = ed.focus_link(inv.buffer, -count(inv))?;
            echo_link(ed, link);
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "follow-link",
            External,
            "Open the link the cursor is in: fetch its page into this buffer, or move to the \
             place in this page it names.",
            here!(),
        )
        .keys(&[(LINK_LAYER, "RET")])
        .run(|ed, _| match ed.focused(Role::Link) {
            Some(link) => ed.follow_link(link),
            None => Err(page_error("There is no link here")),
        }),
    );
}

/// Say where a link leads.
fn echo_link(ed: &mut Editor, link: NodeId) {
    if let Some(url) = ed.link_target(link) {
        ed.set_message(url.to_string());
    }
}

/// The keyword `input` starts with, of `keywords` (keyword, URL), and the URL it names with
/// the words after it for its `%s` (decision 0025). The first keyword that fits wins. The
/// keywords are a package's (the bookmarks', [`crate::package::service::UrlKeywords`]).
pub fn keyword_url(keywords: &[(String, String)], input: &str) -> Option<(String, String)> {
    let input = input.trim();
    let (word, rest) = match input.split_once(char::is_whitespace) {
        Some((word, rest)) => (word, rest.trim()),
        None => (input, ""),
    };
    let (keyword, url) = keywords
        .iter()
        .find(|(keyword, _)| keyword.eq_ignore_ascii_case(word))?;
    let encoded: String = url::form_urlencoded::byte_serialize(rest.as_bytes()).collect();
    Some((
        keyword.clone(),
        url.replace("%s", &encoded).replace("%S", rest),
    ))
}
