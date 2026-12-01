//! Safari web extensions in web pages (`docs/design/decisions/webview.md`, WV-0035 to WV-0040).
//!
//! The host finds the Safari web extensions of the installed applications, checks their
//! code signatures and reports them with [`Editor::web_extensions_found`]. Nothing runs
//! until the owner enables one (`web-extension-enable`): the host reads it
//! ([`WebExtensionCommand::Open`]), the minibuffer says what it asks for, and only a `y`
//! typed by the owner grants it and starts it ([`WebExtensionCommand::Start`]). The
//! enabled set and every answer are kept per extension in the file
//! [`Editor::set_web_extensions_file`] names (`0600`), and the extensions start again in the
//! next run, if their signature is still valid and from the same team.
//!
//! **Where they run.** In the `default` profile, with storage that WebKit keeps between
//! runs. Never in `private` unless the owner allows one extension there
//! (`web-extension-private`), and then with storage in memory.
//!
//! **Tabs are page buffers.** The host makes every page view a tab of its profile's
//! extension controller. The core says which page is shown ([`WebExtensionCommand::Activate`])
//! and when a page's address, title or loading state changed
//! ([`WebExtensionCommand::TabChanged`]); a page that goes closes its tab. An extension's
//! new tab, new window or options page is a new page buffer ([`Editor::web_extension_event`]
//! with [`WebExtensionEvent::OpenTab`]); its own pages (`webkit-extension:`) are page
//! buffers too, shown by a web view the host makes from the extension's configuration and
//! never mirrored into the tree.
//!
//! **The popup.** `web-extension-popup` shows an extension's action popup over the page
//! ([`WebExtensionCommand::ShowPopup`]). It has the keyboard while it is shown and no prompt
//! is open; `ESC` takes it away (the layer [`WEB_EXTENSION_POPUP_LAYER`]).

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::PathBuf;

use edom_protocol::{BufferId, Effect, KeyChord, Value, WireError};
use url::Url;

use crate::command::Command;
use crate::editor::Editor;
use crate::here;
use crate::keymap::{BindingTarget, KeyBinding, Lookup};
use crate::minibuffer::{AfterPrompt, Candidate, Prompt, BAD_INPUT};
use crate::web_profile::{DEFAULT_PROFILE, PRIVATE_PROFILE};

use super::{seal, web_error, WebCommand, WEB_EMACS_LAYER, WEB_NORMAL_LAYER, WEB_PRECEDENCE};

/// The layer whose keys edom keeps while an extension's popup has the keyboard.
pub const WEB_EXTENSION_POPUP_LAYER: &str = "web-extension-popup";
/// The scheme of an extension's own pages.
pub const EXTENSION_SCHEME: &str = "webkit-extension";

/// The first line of the extensions file.
const MAGIC: &str = "edom-web-extensions 1";
/// What the extensions file holds, for the echo area.
const EXTENSIONS_WHAT: &str = "web extensions enabled and their grants";

/// A Safari web extension the host found in an installed application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebExtensionFound {
    /// Its bundle identifier: the extension's id everywhere in edom.
    pub id: String,
    /// The app extension bundle.
    pub path: PathBuf,
    pub name: String,
    /// The application it comes with.
    pub app: String,
    pub version: String,
    /// The team that signed it (`None`: signed ad hoc, which only test runs accept), or
    /// why its signature was refused.
    pub signature: Result<Option<String>, String>,
}

/// What an extension is and asks for, as WebKit read it ([`WebExtensionEvent::Opened`]).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WebExtensionManifest {
    pub name: String,
    pub version: String,
    /// API permissions.
    pub permissions: Vec<String>,
    /// Match patterns: host permissions and content scripts' matches.
    pub patterns: Vec<String>,
    /// It has a toolbar action, and so maybe a popup.
    pub action: bool,
    /// What WebKit found wrong with it.
    pub errors: Vec<String>,
    /// A fresh random identifier, for the base URL and the storage of an extension that is
    /// enabled for the first time.
    pub fresh_id: String,
}

/// What an extension is granted and denied when it starts.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WebExtensionGrants {
    /// Its base URL is `webkit-extension://<unique_id>/`; WebKit keeps its storage under it.
    pub unique_id: String,
    pub granted_permissions: Vec<String>,
    pub denied_permissions: Vec<String>,
    pub granted_patterns: Vec<String>,
    pub denied_patterns: Vec<String>,
}

/// What an extension asks for beyond its grants ([`WebExtensionEvent::Ask`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebExtensionQuestion {
    Permissions(Vec<String>),
    Urls(Vec<String>),
    Patterns(Vec<String>),
}

/// What an extension asks to do with a tab ([`WebExtensionEvent::Tab`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebExtensionTabAction {
    /// Show it.
    Activate,
    /// Close it: the buffer is killed.
    Close,
    /// Load `url` in it for extension `id` (`tabs.update`), if a new tab of the
    /// extension's could go there (spec/web/browser-security.md#R86).
    Load { id: String, url: String },
}

/// What the editor asks of the host's extension controllers
/// ([`WebCommand::Extension`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebExtensionCommand {
    /// Read the extension at `path`; answer with [`WebExtensionEvent::Opened`].
    Open { id: String, path: PathBuf },
    /// Load the extension, read already, in `profile`'s controller with `grants`; answer
    /// with [`WebExtensionEvent::Started`].
    Start {
        id: String,
        profile: String,
        grants: WebExtensionGrants,
    },
    /// Unload it from `profile`'s controller, or from all.
    Stop { id: String, profile: Option<String> },
    /// The answer to [`WebExtensionEvent::OpenTab`]: the page buffer made for it, whose
    /// view the host has made by now (its [`WebCommand::Open`] came first), or `None`.
    TabOpened {
        request: u64,
        buffer: Option<BufferId>,
    },
    /// The answer to [`WebExtensionEvent::Ask`]: what is allowed of what was asked for.
    Answer { request: u64, allowed: Vec<String> },
    /// The page of `buffer` is the one shown: its tab is the active tab.
    Activate { buffer: BufferId },
    /// The page of `buffer` has a new address, title or loading state.
    TabChanged {
        buffer: BufferId,
        url: bool,
        title: bool,
        loading: bool,
    },
    /// Show extension `id`'s popup for the page of `buffer`, with the keyboard.
    ShowPopup { id: String, buffer: BufferId },
    /// Take the popup away.
    ClosePopup,
}

/// What the host's extension controllers report ([`Editor::web_extension_event`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebExtensionEvent {
    Opened {
        id: String,
        result: Result<WebExtensionManifest, String>,
    },
    Started {
        id: String,
        profile: String,
        result: Result<(), String>,
    },
    /// `tabs.create`, `windows.create` or the options page: a new page, `url` (`None`
    /// for an empty one); the host waits for [`WebExtensionCommand::TabOpened`].
    OpenTab {
        request: u64,
        id: String,
        profile: String,
        url: Option<String>,
        active: bool,
    },
    Tab {
        buffer: BufferId,
        action: WebExtensionTabAction,
    },
    /// The extension asks for more; the host waits for [`WebExtensionCommand::Answer`].
    Ask {
        request: u64,
        id: String,
        profile: String,
        buffer: Option<BufferId>,
        question: WebExtensionQuestion,
    },
    Badge {
        id: String,
        profile: String,
        text: String,
    },
    /// `action.openPopup()`.
    PopupWanted { id: String, profile: String },
    /// The extension closed its popup.
    PopupClosed,
}

/// Where an extension is, as `web-extensions` says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebExtensionStatus {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    /// Allowed in private pages.
    pub private: bool,
    /// The team its signature names; empty for ad hoc.
    pub team: String,
    /// The profiles it runs in.
    pub running: Vec<String>,
    /// Why it does not run, if it should and does not.
    pub problem: Option<String>,
}

/// What is kept of an enabled extension.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Saved {
    /// The team that signed it when it was enabled; empty for ad hoc.
    team: String,
    unique: String,
    private: bool,
    granted_permissions: BTreeSet<String>,
    denied_permissions: BTreeSet<String>,
    granted_patterns: BTreeSet<String>,
    denied_patterns: BTreeSet<String>,
}

impl Saved {
    fn grants(&self) -> WebExtensionGrants {
        WebExtensionGrants {
            unique_id: self.unique.clone(),
            granted_permissions: self.granted_permissions.iter().cloned().collect(),
            denied_permissions: self.denied_permissions.iter().cloned().collect(),
            granted_patterns: self.granted_patterns.iter().cloned().collect(),
            denied_patterns: self.denied_patterns.iter().cloned().collect(),
        }
    }
}

/// A question for the owner, waiting or being asked.
#[derive(Debug, Clone)]
enum Question {
    /// Enable this extension, read and waiting: grant all it asks for?
    Enable { id: String },
    /// Let it run in private pages?
    Private { id: String },
    /// Let it read and change the pages of one site (`pattern`), or of every site?
    Site { id: String, pattern: String },
    /// It asks for more while it runs.
    More {
        request: u64,
        id: String,
        question: WebExtensionQuestion,
    },
}

/// How soon after `web-extension-popup` an extension's own popup may come (R179).
const POPUP_ASKED_WITHIN: std::time::Duration = std::time::Duration::from_secs(1);
/// How often an extension's refused popup is said (R179).
const POPUP_REFUSED_QUIET: std::time::Duration = std::time::Duration::from_secs(10);

/// The extensions, what is known about them, and the questions for the owner.
#[derive(Debug, Default)]
pub(crate) struct WebExtensions {
    /// The host hosts extensions ([`Editor::set_web_extension_host`]).
    host: bool,
    found: Vec<WebExtensionFound>,
    saved: BTreeMap<String, Saved>,
    file: Option<PathBuf>,
    manifests: HashMap<String, WebExtensionManifest>,
    /// Asked to be read and not answered yet.
    opening: BTreeSet<String>,
    /// Being enabled: start once read and granted.
    enabling: BTreeSet<String>,
    /// (id, profile) started, or why not.
    running: BTreeMap<(String, String), Result<(), String>>,
    /// Why an enabled extension is not loaded this run.
    refused: BTreeMap<String, String>,
    queue: VecDeque<Question>,
    asking: Option<(Question, u64)>,
    /// What each tab was last said to show: URL, title, loading.
    told: HashMap<BufferId, (String, Option<String>, bool)>,
    /// The page whose tab was last made active.
    active: Option<BufferId>,
    /// Pages of an extension's own (`webkit-extension:`), by the extension's id.
    pages: HashMap<BufferId, String>,
    /// The popup shown: extension and page.
    popup: Option<(String, BufferId)>,
    /// When the owner last asked for a popup (`web-extension-popup`): one an extension
    /// opens itself is shown only within a second of it (spec/web/browser.md#R179).
    popup_asked: Option<std::time::Instant>,
    /// When each extension was last told its own popup was refused.
    popup_refused_said: HashMap<String, std::time::Instant>,
    /// Badge texts by (id, profile).
    badges: BTreeMap<(String, String), String>,
    /// When each extension last queued a question and opened a page, within the last
    /// 10 s, and whether a refusal was said in that window (R158, R159).
    asked: HashMap<String, Rate>,
    opened: HashMap<String, Rate>,
}

/// The last events of one extension within [`EXT_WINDOW`], and whether a refusal was said
/// since the window was last clear.
#[derive(Debug, Default)]
struct Rate {
    at: VecDeque<std::time::Instant>,
    said: bool,
}

impl Rate {
    /// Whether another event may happen now, at most `max` in the window; records it if so.
    fn take(&mut self, now: std::time::Instant, max: usize) -> bool {
        while self
            .at
            .front()
            .is_some_and(|t| now.duration_since(*t) >= EXT_WINDOW)
        {
            self.at.pop_front();
        }
        if self.at.is_empty() {
            self.said = false;
        }
        if self.at.len() >= max {
            return false;
        }
        self.at.push_back(now);
        true
    }

    /// Whether to say the refusal now: once a window.
    fn say(&mut self) -> bool {
        !std::mem::replace(&mut self.said, true)
    }
}

/// The window of an extension's rates (R158, R159).
const EXT_WINDOW: std::time::Duration = std::time::Duration::from_secs(10);
/// The most questions one extension has queued, and asks in [`EXT_WINDOW`] (R158).
const EXT_QUEUED_MAX: usize = 3;
const EXT_ASKS_MAX: usize = 5;
/// The most pages one extension opens in [`EXT_WINDOW`] (R159).
const EXT_OPENS_MAX: usize = 10;

fn parse_saved(text: &str) -> BTreeMap<String, Saved> {
    let mut lines = text.lines();
    if lines.next() != Some(MAGIC) {
        return BTreeMap::new();
    }
    let mut saved: BTreeMap<String, Saved> = BTreeMap::new();
    for line in lines {
        let fields: Vec<&str> = line.split('\t').collect();
        match fields.as_slice() {
            ["extension", id, team, unique, private]
                if !id.is_empty()
                    && !unique.is_empty()
                    && unique.chars().all(|c| c.is_ascii_hexdigit() || c == '-') =>
            {
                saved.insert(
                    (*id).to_owned(),
                    Saved {
                        team: (*team).to_owned(),
                        unique: (*unique).to_owned(),
                        private: *private == "private",
                        ..Saved::default()
                    },
                );
            }
            [answer @ ("grant" | "deny"), id, kind @ ("permission" | "pattern"), what]
                if !what.is_empty() =>
            {
                let Some(entry) = saved.get_mut(*id) else {
                    continue;
                };
                let set = match (*answer, *kind) {
                    ("grant", "permission") => &mut entry.granted_permissions,
                    ("deny", "permission") => &mut entry.denied_permissions,
                    ("grant", _) => &mut entry.granted_patterns,
                    _ => &mut entry.denied_patterns,
                };
                set.insert((*what).to_owned());
            }
            _ => {}
        }
    }
    saved
}

fn saved_text(saved: &BTreeMap<String, Saved>) -> String {
    let mut text = format!("{MAGIC}\n");
    for (id, entry) in saved {
        let private = if entry.private { "private" } else { "-" };
        text.push_str(&format!(
            "extension\t{id}\t{}\t{}\t{private}\n",
            entry.team, entry.unique
        ));
        for (answer, kind, set) in [
            ("grant", "permission", &entry.granted_permissions),
            ("deny", "permission", &entry.denied_permissions),
            ("grant", "pattern", &entry.granted_patterns),
            ("deny", "pattern", &entry.denied_patterns),
        ] {
            for what in set {
                if !what.contains(['\t', '\n']) {
                    text.push_str(&format!("{answer}\t{id}\t{kind}\t{what}\n"));
                }
            }
        }
    }
    text
}

/// An extension's or its bundle's name as every message shows it (spec/web/browser-
/// security.md#R64, #R88): its author's choice, cut and cleaned so that what follows it is
/// seen.
fn shown_extension_name(name: &str) -> String {
    crate::unicode::shown_name(name, EXTENSION_NAME_MAX)
}

/// A list in words, at most `limit` of it.
fn listed(items: &[String], limit: usize) -> String {
    let mut shown: Vec<&str> = items.iter().take(limit).map(String::as_str).collect();
    let more = items.len().saturating_sub(limit);
    let more_text = format!("and {more} more");
    if more > 0 {
        shown.push(&more_text);
    }
    shown.join(", ")
}

/// A pattern as the owner reads it: one whose host is `*` is every site (of its scheme),
/// and the rest cleaned and cut (spec/web/browser-security.md#R87).
fn pattern_words(pattern: &str) -> String {
    if every_site(pattern) {
        return match pattern.split_once("://").map(|(scheme, _)| scheme) {
            Some("https") => "every site over https".to_owned(),
            Some("http") => "every site over http".to_owned(),
            _ => "every site".to_owned(),
        };
    }
    crate::unicode::shown_name(pattern, 60)
}

/// Whether `pattern` matches every host: `<all_urls>`, or a host of `*`.
fn every_site(pattern: &str) -> bool {
    pattern == "<all_urls>"
        || pattern
            .split_once("://")
            .is_some_and(|(_, rest)| rest.split('/').next() == Some("*"))
}

/// Whether `pattern`'s host has a wildcard (`*` or `*.`).
fn wildcard(pattern: &str) -> bool {
    every_site(pattern)
        || pattern
            .split_once("://")
            .is_some_and(|(_, rest)| rest.split('/').next().is_some_and(|h| h.starts_with('*')))
}

/// The patterns a question names, as the owner reads them: every site first, then the
/// other wildcards, then named hosts; only named hosts may be left to `and N more`
/// (R87). Returns the words and how many of them must be shown.
fn patterns_listed(patterns: &[String]) -> (Vec<String>, usize) {
    let mut sorted: Vec<&String> = patterns.iter().collect();
    sorted.sort_by_key(|p| (!every_site(p), !wildcard(p)));
    let must = sorted.iter().filter(|p| wildcard(p)).count();
    let mut words: Vec<String> = Vec::new();
    for pattern in sorted {
        let word = pattern_words(pattern);
        if !words.contains(&word) {
            words.push(word);
        }
    }
    (words, must)
}

/// The permissions a question never leaves to `and N more` (R87).
const LOUD_PERMISSIONS: &[&str] = &[
    "tabs",
    "cookies",
    "webRequest",
    "webNavigation",
    "scripting",
    "nativeMessaging",
];

/// [`listed`], showing the first `must` items whatever the limit.
fn listed_at_least(items: &[String], must: usize, limit: usize) -> String {
    listed(items, limit.max(must))
}

/// Permissions as a question lists them: the loud ones first and always shown.
fn permissions_listed(permissions: &[String], limit: usize) -> String {
    let mut sorted: Vec<String> = permissions.to_vec();
    // In their order when all are shown; the loud ones first when some are not.
    if sorted.len() > limit {
        sorted.sort_by_key(|p| !LOUD_PERMISSIONS.contains(&p.as_str()));
    }
    let must = sorted
        .iter()
        .filter(|p| LOUD_PERMISSIONS.contains(&p.as_str()))
        .count();
    let shown: Vec<String> = sorted
        .iter()
        .map(|p| crate::unicode::shown_name(p, 60))
        .collect();
    listed_at_least(&shown, must, limit)
}

/// The pattern that covers what a granted URL is: its scheme and host, any path.
fn url_pattern(url: &str) -> Option<String> {
    let parsed = Url::parse(url).ok()?;
    let host = parsed.host_str()?;
    Some(format!("{}://{host}/*", parsed.scheme()))
}

impl Editor {
    /// Say whether the host hosts Safari web extensions. Only then are the commands of
    /// [`WebExtensionCommand`] about tabs sent.
    pub fn set_web_extension_host(&mut self, on: bool) {
        self.browser.web.ext.host = on;
    }

    pub fn web_extension_host(&self) -> bool {
        self.browser.web.ext.host
    }

    /// Keep the enabled extensions and the answers about them in `file`, and read those
    /// kept there (sealed, SEC-0066: one that does not open is not used). `None` keeps them
    /// for the run only.
    pub fn set_web_extensions_file(&mut self, file: Option<PathBuf>) {
        let saved = file
            .as_ref()
            .and_then(|file| self.read_sealed(file, seal::EXTENSIONS, 1 << 20, EXTENSIONS_WHAT))
            .map(|text| parse_saved(&text))
            .unwrap_or_default();
        let ext = &mut self.browser.web.ext;
        ext.saved = saved;
        ext.file = file;
    }

    /// The seal came: read the file, keep what was enabled meanwhile as well (it is newer),
    /// write both, and start what was found.
    pub(super) fn web_extensions_file_unsealed(&mut self) {
        let Some(file) = self.browser.web.ext.file.clone() else {
            return;
        };
        let mut saved = self
            .read_sealed(&file, seal::EXTENSIONS, 1 << 20, EXTENSIONS_WHAT)
            .map(|text| parse_saved(&text))
            .unwrap_or_default();
        let meanwhile = std::mem::take(&mut self.browser.web.ext.saved);
        let changed = !meanwhile.is_empty();
        saved.extend(meanwhile);
        self.browser.web.ext.saved = saved;
        if changed {
            self.save_web_extensions();
        }
        if !self.browser.web.ext.found.is_empty() {
            self.web_extensions_load_enabled();
        }
    }

    fn save_web_extensions(&mut self) {
        let Some(file) = self.browser.web.ext.file.clone() else {
            return;
        };
        let text = saved_text(&self.browser.web.ext.saved);
        if let Err(error) = self.write_sealed(&file, seal::EXTENSIONS, &text) {
            self.set_message(format!("The web extensions were not saved: {error}"));
        }
    }

    fn ext_command(&mut self, command: WebExtensionCommand) {
        self.web_command(WebCommand::Extension(command));
    }

    /// The Safari web extensions the host found. Those the owner enabled are read again
    /// and started, if their signature is valid and from the team it was from when they
    /// were enabled.
    pub fn web_extensions_found(&mut self, found: Vec<WebExtensionFound>) {
        self.browser.web.ext.found = found;
        self.web_extensions_load_enabled();
    }

    /// Start the enabled extensions that were found and may be loaded.
    fn web_extensions_load_enabled(&mut self) {
        let enabled: Vec<String> = self.browser.web.ext.saved.keys().cloned().collect();
        for id in enabled {
            if let Err(why) = self.web_extension_loadable(&id) {
                self.browser.web.ext.refused.insert(id.clone(), why.clone());
                self.set_message(why);
                continue;
            }
            self.browser.web.ext.refused.remove(&id);
            self.web_extension_open(&id);
        }
    }

    fn found_extension(&self, id: &str) -> Option<&WebExtensionFound> {
        self.browser
            .web
            .ext
            .found
            .iter()
            .find(|found| found.id == id)
    }

    /// Whether an enabled extension may be loaded this run.
    fn web_extension_loadable(&self, id: &str) -> Result<(), String> {
        let Some(found) = self.found_extension(id) else {
            return Err(format!("{id} is enabled but no longer installed"));
        };
        let team = match &found.signature {
            Ok(team) => team.clone().unwrap_or_default(),
            Err(why) => {
                return Err(format!(
                    "{} is not loaded: {why}",
                    shown_extension_name(&found.name)
                ))
            }
        };
        let saved = self
            .browser
            .web
            .ext
            .saved
            .get(id)
            .map(|saved| saved.team.clone())
            .unwrap_or_default();
        if team != saved {
            return Err(format!(
                "{} is not loaded: it was signed by team {} when it was enabled and is \
                 signed by {} now; web-extension-enable enables it again",
                shown_extension_name(&found.name),
                if saved.is_empty() { "(ad hoc)" } else { &saved },
                if team.is_empty() { "(ad hoc)" } else { &team },
            ));
        }
        Ok(())
    }

    fn web_extension_open(&mut self, id: &str) {
        if self.browser.web.ext.manifests.contains_key(id) {
            self.web_extension_opened(id);
            return;
        }
        let Some(path) = self.found_extension(id).map(|found| found.path.clone()) else {
            return;
        };
        if self.browser.web.ext.opening.insert(id.to_owned()) {
            self.ext_command(WebExtensionCommand::Open {
                id: id.to_owned(),
                path,
            });
        }
    }

    /// An extension was read: start it if it is enabled, or ask about it if it is being.
    fn web_extension_opened(&mut self, id: &str) {
        if self.browser.web.ext.enabling.remove(id) {
            self.browser
                .web
                .ext
                .queue
                .push_back(Question::Enable { id: id.to_owned() });
            self.web_extension_ask_next();
            return;
        }
        if self.browser.web.ext.saved.contains_key(id) {
            self.web_extension_start(id);
        }
    }

    /// Start an enabled extension in the profiles it may run in.
    fn web_extension_start(&mut self, id: &str) {
        let Some(saved) = self.browser.web.ext.saved.get(id).cloned() else {
            return;
        };
        let mut profiles = vec![DEFAULT_PROFILE];
        if saved.private {
            profiles.push(PRIVATE_PROFILE);
        }
        for profile in profiles {
            let key = (id.to_owned(), profile.to_owned());
            if self.browser.web.ext.running.get(&key) == Some(&Ok(())) {
                continue;
            }
            self.browser
                .web
                .ext
                .running
                .insert(key, Err("starting".to_owned()));
            self.ext_command(WebExtensionCommand::Start {
                id: id.to_owned(),
                profile: profile.to_owned(),
                grants: saved.grants(),
            });
        }
    }

    /// The name the owner knows extension `id` by: its author's choice, so cut and without
    /// format characters, so that what the questions say after it is seen (R64).
    fn web_extension_name(&self, id: &str) -> String {
        let ext = &self.browser.web.ext;
        let name = ext
            .manifests
            .get(id)
            .map(|manifest| manifest.name.clone())
            .filter(|name| !name.is_empty())
            .or_else(|| self.found_extension(id).map(|found| found.name.clone()))
            .unwrap_or_else(|| id.to_owned());
        crate::unicode::shown_name(&name, EXTENSION_NAME_MAX)
    }

    /// Report what the host's extension controllers did.
    pub fn web_extension_event(&mut self, event: WebExtensionEvent) {
        match event {
            WebExtensionEvent::Opened { id, result } => {
                self.browser.web.ext.opening.remove(&id);
                match result {
                    Ok(manifest) => {
                        self.browser.web.ext.manifests.insert(id.clone(), manifest);
                        self.web_extension_opened(&id);
                    }
                    Err(why) => {
                        self.browser.web.ext.enabling.remove(&id);
                        let name = self.web_extension_name(&id);
                        let message = format!("{name} could not be read: {why}");
                        self.browser.web.ext.refused.insert(id, message.clone());
                        self.set_message(message);
                    }
                }
            }
            WebExtensionEvent::Started {
                id,
                profile,
                result,
            } => {
                let name = self.web_extension_name(&id);
                match &result {
                    Ok(()) => self.set_message(format!("{name} runs in the {profile} profile")),
                    Err(why) => self.set_message(format!("{name} did not start: {why}")),
                }
                self.browser.web.ext.running.insert((id, profile), result);
            }
            WebExtensionEvent::OpenTab {
                request,
                id,
                profile,
                url,
                active,
            } => {
                // At most 10 pages in 10 s (R159).
                let now = std::time::Instant::now();
                let rate = self.browser.web.ext.opened.entry(id.clone()).or_default();
                if !rate.take(now, EXT_OPENS_MAX) {
                    if rate.say() {
                        let name = crate::unicode::shown_name(&self.web_extension_name(&id), 200);
                        self.set_message(format!("{name} opened too many pages: refused"));
                    }
                    self.ext_command(WebExtensionCommand::TabOpened {
                        request,
                        buffer: None,
                    });
                    return;
                }
                let buffer =
                    match self.web_extension_open_tab(&id, &profile, url.as_deref(), active) {
                        Ok(buffer) => Some(buffer),
                        Err(error) => {
                            self.set_message(error.message);
                            None
                        }
                    };
                self.ext_command(WebExtensionCommand::TabOpened { request, buffer });
            }
            WebExtensionEvent::Tab { buffer, action } => {
                // Only pages, and never under an open prompt (R159).
                if !self.is_web_page(buffer) || self.minibuffer().is_some() {
                    return;
                }
                match action {
                    WebExtensionTabAction::Activate => {
                        let _ = self.switch_to_buffer(buffer);
                    }
                    WebExtensionTabAction::Close => {
                        let _ = self.remove_buffer(buffer);
                    }
                    WebExtensionTabAction::Load { id, url } => {
                        if let Err(error) = self.web_extension_load_tab(buffer, &id, &url) {
                            self.set_message(error.message);
                        }
                    }
                }
            }
            WebExtensionEvent::Ask {
                request,
                id,
                profile: _,
                buffer: _,
                question,
            } => self.web_extension_asked(request, id, question),
            WebExtensionEvent::Badge { id, profile, text } => {
                if text.is_empty() {
                    self.browser.web.ext.badges.remove(&(id, profile));
                } else {
                    // See spec/engine/faces-themes#R79.
                    // At most 1,024 characters of a badge are kept.
                    let text = match text.char_indices().nth(crate::mode_line::BADGE_KEPT) {
                        Some((cut, _)) => text[..cut].to_owned(),
                        None => text,
                    };
                    self.browser.web.ext.badges.insert((id, profile), text);
                }
            }
            WebExtensionEvent::PopupWanted { id, profile } => {
                // Only a popup the owner asked for takes the keyboard: one an extension
                // opens itself (`action.openPopup()`) while the owner types into a page is
                // refused, and said at most once in 10 s (spec/web/browser.md#R179).
                let now = (self.monotonic)();
                let asked = self
                    .browser
                    .web
                    .ext
                    .popup_asked
                    .is_some_and(|at| now.saturating_duration_since(at) <= POPUP_ASKED_WITHIN);
                if !asked {
                    let said = &mut self.browser.web.ext.popup_refused_said;
                    let quiet = said
                        .get(&id)
                        .is_none_or(|at| now.saturating_duration_since(*at) > POPUP_REFUSED_QUIET);
                    if quiet {
                        said.insert(id.clone(), now);
                        let name = self.web_extension_name(&id);
                        self.set_message(format!(
                            "{name} wanted to show its popup: refused (g p shows it)"
                        ));
                    }
                    return;
                }
                let buffer = self.main_buffer();
                if self.is_web_page(buffer) && self.web_profile(buffer) == profile {
                    self.web_extension_show_popup(&id, buffer);
                }
            }
            WebExtensionEvent::PopupClosed => self.browser.web.ext.popup = None,
        }
    }

    /// A new page buffer for an extension's tab, in `profile`, made current if `active`.
    fn web_extension_open_tab(
        &mut self,
        id: &str,
        profile: &str,
        url: Option<&str>,
        active: bool,
    ) -> Result<BufferId, WireError> {
        let running = self
            .browser
            .web
            .ext
            .running
            .get(&(id.to_owned(), profile.to_owned()));
        if running != Some(&Ok(())) {
            return Err(web_error(format!("{id} does not run in {profile}")));
        }
        let url = match url {
            Some(url) => Url::parse(url).map_err(|_| web_error(format!("{url} is not a URL")))?,
            None => Url::parse("about:blank").map_err(|_| web_error("no blank page"))?,
        };
        let own = self.web_extension_tab_may_load(id, &url)?;
        let workspace = self.workspace;
        let buffer = self.page_buffer_in(workspace, url.as_str(), &url)?;
        self.set_web_profile(buffer, profile);
        self.browser.web.pages.entry(buffer).or_default();
        self.give_major_mode(buffer, crate::major_mode::WEB_MODE);
        if let Some(page) = self.browser.pages.get_mut(&buffer) {
            page.web = true;
            page.loading = Some(url.clone());
        }
        if own {
            self.browser.web.ext.pages.insert(buffer, id.to_owned());
        }
        self.web_command(WebCommand::Open {
            buffer,
            url: url.to_string(),
            profile: profile.to_owned(),
        });
        if active {
            self.switch_to_buffer(buffer)?;
        }
        Ok(buffer)
    }

    /// Extension `id` loads `url` in its tab `buffer` (`tabs.update`): checked as a new
    /// tab of its own is (R60), whatever the tab shows, and loaded as edom's, never decided
    /// as the page's own navigation (spec/web/browser-security.md#R86).
    fn web_extension_load_tab(
        &mut self,
        buffer: BufferId,
        id: &str,
        url: &str,
    ) -> Result<(), WireError> {
        let profile = self.web_profile(buffer).to_owned();
        let running = self
            .browser
            .web
            .ext
            .running
            .get(&(id.to_owned(), profile.clone()));
        if running != Some(&Ok(())) {
            return Err(web_error(format!("{id} does not run in {profile}")));
        }
        let shown = super::shown_url(url);
        let url = Url::parse(url).map_err(|_| {
            web_error(format!(
                "{} asked to load {} in a tab, which is not a URL",
                self.web_extension_name(id),
                crate::unicode::shown_name(&shown, 200)
            ))
        })?;
        if self.web_extension_tab_may_load(id, &url)? {
            self.browser.web.ext.pages.insert(buffer, id.to_owned());
        }
        if let Some(page) = self.browser.pages.get_mut(&buffer) {
            page.loading = Some(url.clone());
        }
        self.web_command(WebCommand::Open {
            buffer,
            url: url.to_string(),
            profile,
        });
        Ok(())
    }

    /// Whether extension `id` may load `url` in a tab, new or its own (R60, R86): its own
    /// pages, `about:blank`, and `http:` and `https:` pages the network choke point allows,
    /// none of the owner's network unless the owner granted it that host by name. `Ok(true)`
    /// for one of its own pages.
    fn web_extension_tab_may_load(&self, id: &str, url: &Url) -> Result<bool, WireError> {
        let own = url.scheme() == EXTENSION_SCHEME;
        if own {
            let unique = self
                .browser
                .web
                .ext
                .saved
                .get(id)
                .map(|saved| saved.unique.clone());
            if unique.as_deref() != url.host_str() {
                return Err(web_error(format!(
                    "{} may open only its own pages, not {url}",
                    self.web_extension_name(id)
                )));
            }
        } else if matches!(url.scheme(), "http" | "https") {
            self.broker
                .net()
                .allows(url)
                .map_err(|error| web_error(error.message))?;
            // Not the owner's load: no host of the owner's network unless the owner granted
            // the extension that host by name (spec/web/browser-security.md#R60).
            let local = url
                .host()
                .is_some_and(|host| crate::net::is_local_host(&host));
            let granted = self.browser.web.ext.saved.get(id).is_some_and(|saved| {
                saved
                    .granted_patterns
                    .iter()
                    .any(|pattern| pattern_names_host(pattern, url))
            });
            if local && !granted {
                return Err(web_error(format!(
                    "{} may not open a page on your network: {}",
                    self.web_extension_name(id),
                    super::shown_url(url.as_str())
                )));
            }
        } else if url.as_str() != "about:blank" {
            return Err(web_error(format!(
                "Cannot open {} for an extension",
                crate::unicode::shown_name(&super::shown_url(url.as_str()), 200)
            )));
        }
        Ok(own)
    }

    /// The extension whose own page `buffer` shows, if it shows one.
    pub fn web_extension_page(&self, buffer: BufferId) -> Option<&str> {
        self.browser.web.ext.pages.get(&buffer).map(String::as_str)
    }

    /// Whether a navigation of a main frame of `buffer` to the extension page `url` may
    /// go: only an extension's own page, to its own pages.
    pub(crate) fn web_extension_navigation(&self, buffer: BufferId, url: &Url) -> bool {
        let Some(id) = self.web_extension_page(buffer) else {
            return false;
        };
        let unique = self
            .browser
            .web
            .ext
            .saved
            .get(id)
            .map(|saved| saved.unique.as_str());
        unique.is_some() && unique == url.host_str()
    }

    /// What `web-extensions` lists.
    pub fn web_extensions(&self) -> Vec<WebExtensionStatus> {
        let ext = &self.browser.web.ext;
        let mut ids: BTreeSet<String> = ext.found.iter().map(|found| found.id.clone()).collect();
        ids.extend(ext.saved.keys().cloned());
        ids.into_iter()
            .map(|id| {
                let found = self.found_extension(&id);
                let saved = ext.saved.get(&id);
                let running: Vec<String> = ext
                    .running
                    .iter()
                    .filter(|((ext_id, _), result)| *ext_id == id && result.is_ok())
                    .map(|((_, profile), _)| profile.clone())
                    .collect();
                let problem = ext.refused.get(&id).cloned().or_else(|| {
                    let failed = ext
                        .running
                        .iter()
                        .find(|((ext_id, _), result)| *ext_id == id && result.is_err())?;
                    failed.1.clone().err()
                });
                let problem = problem.or_else(|| match found.map(|found| &found.signature) {
                    Some(Err(why)) => Some(format!("refused: {why}")),
                    _ => None,
                });
                let team = match found.map(|found| &found.signature) {
                    Some(Ok(Some(team))) => team.clone(),
                    _ => saved.map(|saved| saved.team.clone()).unwrap_or_default(),
                };
                WebExtensionStatus {
                    name: self.web_extension_name(&id),
                    enabled: saved.is_some(),
                    private: saved.is_some_and(|saved| saved.private),
                    team,
                    running,
                    problem,
                    id,
                }
            })
            .collect()
    }

    /// The badge texts of the extensions that run in the profile of page `buffer`, as
    /// (name, text).
    pub fn web_extension_badges(&self, buffer: BufferId) -> Vec<(String, String)> {
        let profile = self.web_profile(buffer);
        self.browser
            .web
            .ext
            .badges
            .iter()
            .filter(|((_, place), _)| place == profile)
            .map(|((id, _), text)| (self.web_extension_name(id), text.clone()))
            .collect()
    }

    // ----- enabling and disabling ----------------------------------------------------------

    /// `web-extension-enable` chose `id`: read it, then ask the owner.
    fn web_extension_enable(&mut self, id: &str) -> Result<(), WireError> {
        let found = self
            .found_extension(id)
            .cloned()
            .ok_or_else(|| WireError::new(BAD_INPUT, format!("No web extension {id}")))?;
        if let Err(why) = &found.signature {
            return Err(web_error(format!(
                "{} is refused: {why}",
                shown_extension_name(&found.name)
            )));
        }
        if self.browser.web.ext.saved.contains_key(id) && self.web_extension_loadable(id).is_ok() {
            self.set_message(format!(
                "{} is enabled already",
                shown_extension_name(&found.name)
            ));
            return Ok(());
        }
        self.browser.web.ext.enabling.insert(id.to_owned());
        self.set_message(format!("Reading {}...", shown_extension_name(&found.name)));
        self.web_extension_open(id);
        Ok(())
    }

    fn web_extension_disable(&mut self, id: &str) -> Result<(), WireError> {
        if self.browser.web.ext.saved.remove(id).is_none() {
            return Err(WireError::new(BAD_INPUT, format!("{id} is not enabled")));
        }
        let name = self.web_extension_name(id);
        self.save_web_extensions();
        self.browser
            .web
            .ext
            .running
            .retain(|(ext_id, _), _| ext_id != id);
        self.browser.web.ext.refused.remove(id);
        if self
            .browser
            .web
            .ext
            .popup
            .as_ref()
            .is_some_and(|(shown, _)| shown == id)
        {
            self.browser.web.ext.popup = None;
        }
        self.ext_command(WebExtensionCommand::Stop {
            id: id.to_owned(),
            profile: None,
        });
        // Its own pages cannot be shown any more.
        let pages: Vec<BufferId> = self
            .browser
            .web
            .ext
            .pages
            .iter()
            .filter(|(_, ext_id)| *ext_id == id)
            .map(|(buffer, _)| *buffer)
            .collect();
        for buffer in pages {
            let _ = self.remove_buffer(buffer);
        }
        self.set_message(format!(
            "{name} is disabled; what it was granted is forgotten"
        ));
        Ok(())
    }

    fn web_extension_set_private(&mut self, id: &str, on: bool) {
        let name = self.web_extension_name(id);
        let Some(saved) = self.browser.web.ext.saved.get_mut(id) else {
            return;
        };
        saved.private = on;
        self.save_web_extensions();
        if on {
            self.set_message(format!(
                "{name} runs in private pages opened from now on, with storage in memory"
            ));
            self.web_extension_start(id);
        } else {
            self.browser
                .web
                .ext
                .running
                .remove(&(id.to_owned(), PRIVATE_PROFILE.to_owned()));
            self.ext_command(WebExtensionCommand::Stop {
                id: id.to_owned(),
                profile: Some(PRIVATE_PROFILE.to_owned()),
            });
            self.set_message(format!("{name} no longer runs in private pages"));
        }
    }

    // ----- questions for the owner ---------------------------------------------------------

    /// Queue `question` of extension `id`, or refuse it when the extension has 3 queued or
    /// has asked 5 in 10 s (R158).
    fn web_extension_queue(&mut self, request: u64, id: String, question: WebExtensionQuestion) {
        let queued = self
            .browser
            .web
            .ext
            .queue
            .iter()
            .filter(|q| matches!(q, Question::More { id: i, .. } if *i == id))
            .count();
        let now = std::time::Instant::now();
        let full = queued >= EXT_QUEUED_MAX;
        let rate = self.browser.web.ext.asked.entry(id.clone()).or_default();
        if full || !rate.take(now, EXT_ASKS_MAX) {
            if rate.say() {
                let name = crate::unicode::shown_name(&self.web_extension_name(&id), 200);
                self.set_message(format!("{name} asked too many questions: refused"));
            }
            self.ext_command(WebExtensionCommand::Answer {
                request,
                allowed: Vec::new(),
            });
            return;
        }
        self.browser.web.ext.queue.push_back(Question::More {
            request,
            id,
            question,
        });
        self.web_extension_ask_next();
    }

    fn web_extension_asked(&mut self, request: u64, id: String, question: WebExtensionQuestion) {
        // What the owner answered before is answered again without asking.
        let Some(saved) = self.browser.web.ext.saved.get(&id) else {
            self.ext_command(WebExtensionCommand::Answer {
                request,
                allowed: Vec::new(),
            });
            return;
        };
        let (items, granted, denied) = match &question {
            WebExtensionQuestion::Permissions(items) => (
                items.clone(),
                &saved.granted_permissions,
                &saved.denied_permissions,
            ),
            WebExtensionQuestion::Patterns(items) => (
                items.clone(),
                &saved.granted_patterns,
                &saved.denied_patterns,
            ),
            WebExtensionQuestion::Urls(items) => {
                let allowed: Vec<String> = items
                    .iter()
                    .filter(|url| {
                        url_pattern(url).is_some_and(|p| saved.granted_patterns.contains(&p))
                    })
                    .cloned()
                    .collect();
                let refused = items.iter().all(|url| {
                    allowed.contains(url)
                        || url_pattern(url).is_some_and(|p| saved.denied_patterns.contains(&p))
                });
                if refused {
                    self.ext_command(WebExtensionCommand::Answer { request, allowed });
                    return;
                }
                self.web_extension_queue(request, id, question);
                return;
            }
        };
        if items
            .iter()
            .all(|item| granted.contains(item) || denied.contains(item))
        {
            let allowed = items
                .into_iter()
                .filter(|item| granted.contains(item))
                .collect();
            self.ext_command(WebExtensionCommand::Answer { request, allowed });
            return;
        }
        self.web_extension_queue(request, id, question);
    }

    /// After a command: a question whose prompt was left is refused, and the next one is
    /// asked if the minibuffer is free.
    pub(crate) fn web_extension_ask_after_command(&mut self) {
        if self.minibuffer.accepted.is_some() {
            return;
        }
        let serial = self.minibuffer().map(|active| active.serial());
        let left = matches!(
            &self.browser.web.ext.asking,
            Some((_, asked)) if serial != Some(*asked)
        );
        if left {
            if let Some((question, _)) = self.browser.web.ext.asking.take() {
                self.web_extension_refused(&question);
            }
        }
        self.web_extension_ask_next();
    }

    fn web_extension_refused(&mut self, question: &Question) {
        match question {
            Question::Enable { id } => {
                let name = self.web_extension_name(id);
                self.set_message(format!("{name} is not enabled"));
            }
            Question::Private { .. } | Question::Site { .. } => {}
            Question::More { request, .. } => self.ext_command(WebExtensionCommand::Answer {
                request: *request,
                allowed: Vec::new(),
            }),
        }
    }

    fn web_extension_ask_next(&mut self) {
        if self.minibuffer().is_some() || self.browser.web.ext.asking.is_some() {
            return;
        }
        let Some(question) = self.browser.web.ext.queue.pop_front() else {
            return;
        };
        let prompt = self.web_extension_prompt(&question);
        match self.prompt(prompt) {
            Ok(()) => {
                let serial = self.minibuffer().map_or(0, |active| active.serial());
                self.browser.web.ext.asking = Some((question, serial));
            }
            Err(_) => self.web_extension_refused(&question),
        }
    }

    /// The prompt for `question`. Every one is answered from the keyboard only, so that
    /// nothing but the owner grants an extension anything (SEC-0059).
    fn web_extension_prompt(&self, question: &Question) -> Prompt {
        let done = |ed: &mut Editor| {
            ed.browser.web.ext.asking = None;
            ed.web_extension_ask_next();
        };
        let yes_no = vec![Candidate::new("n"), Candidate::new("y")];
        match question {
            Question::Enable { id } => {
                let manifest = self
                    .browser
                    .web
                    .ext
                    .manifests
                    .get(id)
                    .cloned()
                    .unwrap_or_default();
                let found = self.found_extension(id).cloned();
                let now = match found.as_ref().map(|found| &found.signature) {
                    Some(Ok(Some(team))) => team.clone(),
                    _ => String::new(),
                };
                let team = if now.is_empty() {
                    "signed ad hoc".to_owned()
                } else {
                    format!("signed by team {now}")
                };
                // Enabled before by another team: said, since it is another extension (R85).
                let team = match self.browser.web.ext.saved.get(id).map(|saved| &saved.team) {
                    Some(old) if *old != now => format!(
                        "now {team}, not {} as when you enabled it",
                        if old.is_empty() {
                            "signed ad hoc".to_owned()
                        } else {
                            old.clone()
                        }
                    ),
                    _ => team,
                };
                let name = self.web_extension_name(id);
                let permissions = if manifest.permissions.is_empty() {
                    "no permissions".to_owned()
                } else {
                    format!(
                        "permissions {}",
                        permissions_listed(&manifest.permissions, 12)
                    )
                };
                let (patterns, must) = patterns_listed(&manifest.patterns);
                let access = if patterns.is_empty() {
                    "no sites".to_owned()
                } else {
                    listed_at_least(&patterns, must, 6)
                };
                let id = id.clone();
                // Every site it asks for, or none until the owner allows each
                // (spec/web/browser-security.md Q6).
                let (ask, answers) = if manifest.patterns.is_empty() {
                    ("Grant all and enable it? (y or n) ", yes_no)
                } else {
                    (
                        "Grant all and enable it for those sites (y), only for the sites you \
                         allow one by one (s), or not (n)? ",
                        vec![
                            Candidate::new("n"),
                            Candidate::new("y"),
                            Candidate::new("s"),
                        ],
                    )
                };
                Prompt::call(
                    format!("{name} ({team}) asks for {permissions}; access to {access}. {ask}"),
                    move |ed, typed| {
                        match typed.trim() {
                            "y" => ed.web_extension_granted(&id, true),
                            "s" => {
                                ed.web_extension_granted(&id, false);
                                let name = ed.web_extension_name(&id);
                                ed.set_message(format!(
                                    "{name} is enabled for no site yet: \
                                     web-extension-allow-site allows it the page's"
                                ));
                            }
                            _ => {
                                let name = ed.web_extension_name(&id);
                                ed.set_message(format!("{name} is not enabled"));
                            }
                        }
                        done(ed);
                        Ok(AfterPrompt::Done)
                    },
                )
                .candidates(answers)
                .require_match(true)
                .owner_only()
            }
            Question::Private { id } => {
                let name = self.web_extension_name(id);
                let on = self
                    .browser
                    .web
                    .ext
                    .saved
                    .get(id)
                    .is_some_and(|saved| saved.private);
                let id = id.clone();
                let ask = if on {
                    format!("{name} runs in private pages. Stop that? (y or n) ")
                } else {
                    format!(
                        "Let {name} run in private pages too (it sees what you do there)? \
                         (y or n) "
                    )
                };
                Prompt::call(ask, move |ed, typed| {
                    if typed.trim() == "y" {
                        ed.web_extension_set_private(&id, !on);
                    }
                    done(ed);
                    Ok(AfterPrompt::Done)
                })
                .candidates(yes_no)
                .require_match(true)
                .owner_only()
            }
            Question::Site { id, pattern } => {
                let name = self.web_extension_name(id);
                let (id, pattern) = (id.clone(), pattern.clone());
                Prompt::call(
                    format!(
                        "Let {name} read and change the pages of {} (y), of every site it \
                         asks for (every), or of neither (n)? ",
                        pattern_words(&pattern)
                    ),
                    move |ed, typed| {
                        match typed.trim() {
                            "y" => ed.web_extension_allow_sites(&id, vec![pattern.clone()]),
                            "every" => {
                                let every = ed
                                    .browser
                                    .web
                                    .ext
                                    .manifests
                                    .get(&id)
                                    .map(|manifest| manifest.patterns.clone())
                                    .unwrap_or_default();
                                ed.web_extension_allow_sites(&id, every);
                            }
                            _ => {}
                        }
                        done(ed);
                        Ok(AfterPrompt::Done)
                    },
                )
                .candidates(vec![
                    Candidate::new("n"),
                    Candidate::new("y"),
                    Candidate::new("every"),
                ])
                .require_match(true)
                .owner_only()
            }
            Question::More {
                request,
                id,
                question,
            } => {
                let name = self.web_extension_name(id);
                // What a `y` grants, as R87 has it: a URL as the pattern a yes grants it
                // as, every site first, nothing loud hidden.
                let (what, shown) = match question {
                    WebExtensionQuestion::Permissions(items) => {
                        ("permissions", permissions_listed(items, 8))
                    }
                    WebExtensionQuestion::Urls(items) => {
                        let patterns: Vec<String> = items
                            .iter()
                            .map(|url| {
                                url_pattern(url)
                                    .unwrap_or_else(|| crate::unicode::shown_name(url, 60))
                            })
                            .collect();
                        let (words, must) = patterns_listed(&patterns);
                        ("access to", listed_at_least(&words, must, 8))
                    }
                    WebExtensionQuestion::Patterns(items) => {
                        let (words, must) = patterns_listed(items);
                        ("access to", listed_at_least(&words, must, 8))
                    }
                };
                let request = *request;
                let id = id.clone();
                let question = question.clone();
                Prompt::call(
                    format!("{name} asks for {what} {shown}: (y or n) "),
                    move |ed, typed| {
                        let yes = typed.trim() == "y";
                        ed.web_extension_remember(&id, &question, yes);
                        let allowed = match (&question, yes) {
                            (_, false) => Vec::new(),
                            (
                                WebExtensionQuestion::Permissions(items)
                                | WebExtensionQuestion::Urls(items)
                                | WebExtensionQuestion::Patterns(items),
                                true,
                            ) => items.clone(),
                        };
                        ed.ext_command(WebExtensionCommand::Answer { request, allowed });
                        done(ed);
                        Ok(AfterPrompt::Done)
                    },
                )
                .candidates(yes_no)
                .require_match(true)
                .owner_only()
            }
        }
    }

    /// The owner granted an extension being enabled what it asks for, its sites only with
    /// `every_site` (otherwise none until allowed one by one, Q6): keep it and start it.
    fn web_extension_granted(&mut self, id: &str, every_site: bool) {
        let manifest = self
            .browser
            .web
            .ext
            .manifests
            .get(id)
            .cloned()
            .unwrap_or_default();
        let team = match self.found_extension(id).map(|found| &found.signature) {
            Some(Ok(team)) => team.clone().unwrap_or_default(),
            _ => return,
        };
        let previous = self.browser.web.ext.saved.get(id).cloned();
        // Another team's extension is another extension, whatever its bundle's name: a
        // fresh identifier (WebKit keeps the old one's storage under the old one), off in
        // private pages until asked again, and no earlier answers
        // (spec/web/browser-security.md#R85).
        let same_team = previous.as_ref().is_some_and(|saved| saved.team == team);
        let unique = previous
            .as_ref()
            .filter(|_| same_team)
            .map(|saved| saved.unique.clone())
            .filter(|unique| !unique.is_empty())
            .unwrap_or_else(|| manifest.fresh_id.clone());
        let fresh_needed = previous.is_some() && !same_team;
        if fresh_needed
            && previous
                .as_ref()
                .is_some_and(|saved| saved.unique == unique)
        {
            self.set_message("The host gave the extension of another team its old identifier");
            return;
        }
        if unique.is_empty() {
            self.set_message("The host gave the extension no identifier");
            return;
        }
        let saved = Saved {
            team,
            unique,
            private: same_team && previous.as_ref().is_some_and(|saved| saved.private),
            granted_permissions: manifest.permissions.iter().cloned().collect(),
            granted_patterns: if every_site {
                manifest.patterns.iter().cloned().collect()
            } else {
                Default::default()
            },
            ..Saved::default()
        };
        self.browser.web.ext.saved.insert(id.to_owned(), saved);
        self.browser.web.ext.refused.remove(id);
        self.save_web_extensions();
        // A different signature than before: what was loaded goes first.
        if previous.is_some() {
            self.ext_command(WebExtensionCommand::Stop {
                id: id.to_owned(),
                profile: None,
            });
            self.browser
                .web
                .ext
                .running
                .retain(|(ext_id, _), _| ext_id != id);
        }
        self.web_extension_start(id);
    }

    /// The owner allows extension `id` the sites of `patterns`: kept, and the extension
    /// started again with them where it runs (spec/web/browser-security.md Q6).
    fn web_extension_allow_sites(&mut self, id: &str, patterns: Vec<String>) {
        let name = self.web_extension_name(id);
        let Some(saved) = self.browser.web.ext.saved.get_mut(id) else {
            return;
        };
        let words: Vec<String> = patterns.iter().map(|p| pattern_words(p)).collect();
        for pattern in patterns {
            saved.denied_patterns.remove(&pattern);
            saved.granted_patterns.insert(pattern);
        }
        self.save_web_extensions();
        self.ext_command(WebExtensionCommand::Stop {
            id: id.to_owned(),
            profile: None,
        });
        self.browser
            .web
            .ext
            .running
            .retain(|(ext_id, _), _| ext_id != id);
        self.web_extension_start(id);
        self.set_message(format!("{name} may read and change {}", listed(&words, 6)));
    }

    /// Keep the owner's answer to what an extension asked for.
    fn web_extension_remember(&mut self, id: &str, question: &WebExtensionQuestion, yes: bool) {
        let Some(saved) = self.browser.web.ext.saved.get_mut(id) else {
            return;
        };
        let (items, granted, denied): (Vec<String>, _, _) = match question {
            WebExtensionQuestion::Permissions(items) => (
                items.clone(),
                &mut saved.granted_permissions,
                &mut saved.denied_permissions,
            ),
            WebExtensionQuestion::Patterns(items) => (
                items.clone(),
                &mut saved.granted_patterns,
                &mut saved.denied_patterns,
            ),
            WebExtensionQuestion::Urls(items) => (
                items.iter().filter_map(|url| url_pattern(url)).collect(),
                &mut saved.granted_patterns,
                &mut saved.denied_patterns,
            ),
        };
        for item in items {
            if yes {
                denied.remove(&item);
                granted.insert(item);
            } else {
                granted.remove(&item);
                denied.insert(item);
            }
        }
        self.save_web_extensions();
    }

    // ----- tabs ----------------------------------------------------------------------------

    /// Bring the host's tabs in line with the editor: called before the host takes its
    /// commands. The page shown is the active tab; a popup whose page is no longer shown
    /// goes.
    pub(crate) fn web_extensions_sync(&mut self) {
        if !self.browser.web.ext.host {
            return;
        }
        let pages = &self.browser.web.pages;
        let ext = &mut self.browser.web.ext;
        ext.told.retain(|buffer, _| pages.contains_key(buffer));
        ext.pages.retain(|buffer, _| pages.contains_key(buffer));
        if ext
            .active
            .is_some_and(|active| !pages.contains_key(&active))
        {
            ext.active = None;
        }
        let main = self.main_buffer();
        if let Some((_, buffer)) = self.browser.web.ext.popup.clone() {
            if buffer != main || !self.is_web_page(buffer) {
                self.browser.web.ext.popup = None;
                self.ext_command(WebExtensionCommand::ClosePopup);
            }
        }
        if !self.is_web_page(main) {
            return;
        }
        // A view made in this batch is a new tab: it is made active again once it is.
        let opened =
            self.browser.web.commands.iter().any(
                |command| matches!(command, WebCommand::Open { buffer, .. } if *buffer == main),
            );
        if self.browser.web.ext.active != Some(main) || opened {
            self.browser.web.ext.active = Some(main);
            self.ext_command(WebExtensionCommand::Activate { buffer: main });
        }
    }

    /// The page of `buffer` reported a state: tell the host if its address, title or
    /// loading state changed.
    pub(crate) fn web_extension_page_state(&mut self, buffer: BufferId) {
        if !self.browser.web.ext.host {
            return;
        }
        let Some(page) = self.page(buffer) else {
            return;
        };
        let now = (
            page.url().to_owned(),
            page.title().map(str::to_owned),
            page.loading().is_some(),
        );
        let before = self.browser.web.ext.told.insert(buffer, now.clone());
        let (url, title, loading) = match &before {
            Some(before) => (before.0 != now.0, before.1 != now.1, before.2 != now.2),
            None => (true, true, true),
        };
        if url || title || loading {
            self.ext_command(WebExtensionCommand::TabChanged {
                buffer,
                url,
                title,
                loading,
            });
        }
    }

    // ----- the popup -----------------------------------------------------------------------

    /// The popup shown: extension and page.
    pub fn web_extension_popup(&self) -> Option<(&str, BufferId)> {
        self.browser
            .web
            .ext
            .popup
            .as_ref()
            .map(|(id, buffer)| (id.as_str(), *buffer))
    }

    /// Whether the popup has the keyboard: it is shown over the page shown and no prompt
    /// is open.
    pub fn web_extension_popup_has_keys(&self) -> bool {
        self.browser
            .web
            .ext
            .popup
            .as_ref()
            .is_some_and(|(_, buffer)| *buffer == self.current_buffer())
            && self.minibuffer().is_none()
    }

    /// The keys edom keeps while the popup has the keyboard.
    pub fn web_extension_popup_kept_keys(&self) -> Vec<KeyChord> {
        let mut kept: Vec<KeyChord> = self
            .layer_bindings(WEB_EXTENSION_POPUP_LAYER)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(keys, _)| keys.chords().first().copied())
            .collect();
        kept.dedup();
        kept
    }

    /// Keymap lookup while the popup has the keyboard: its layer only.
    pub(crate) fn web_extension_popup_lookup(
        &self,
        buffer: BufferId,
        keys: &[KeyChord],
    ) -> Lookup<'_> {
        self.keymaps.lookup_ranked(buffer, keys, |layer, _| {
            (layer == WEB_EXTENSION_POPUP_LAYER).then_some(0)
        })
    }

    /// What `describe-key` lists for `keys` while the popup has the keyboard.
    pub(crate) fn web_extension_popup_bindings(
        &self,
        buffer: BufferId,
        keys: &[KeyChord],
    ) -> Vec<KeyBinding> {
        let target = match self.web_extension_popup_lookup(buffer, keys) {
            Lookup::Command { command, .. } => BindingTarget::Command(command.to_string()),
            Lookup::Prefix => BindingTarget::Prefix,
            Lookup::Unbound => return Vec::new(),
        };
        vec![KeyBinding {
            layer: WEB_EXTENSION_POPUP_LAYER.to_owned(),
            precedence: WEB_PRECEDENCE + 5,
            target,
        }]
    }

    fn web_extension_show_popup(&mut self, id: &str, buffer: BufferId) {
        self.browser.web.ext.popup = Some((id.to_owned(), buffer));
        self.ext_command(WebExtensionCommand::ShowPopup {
            id: id.to_owned(),
            buffer,
        });
        let name = self.web_extension_name(id);
        self.set_message(format!("{name} (ESC to close)"));
    }

    /// The extensions with an action that run where the page of `buffer` is.
    fn web_extension_actions(&self, buffer: BufferId) -> Vec<String> {
        let profile = self.web_profile(buffer).to_owned();
        let ext = &self.browser.web.ext;
        ext.running
            .iter()
            .filter(|((id, place), result)| {
                *place == profile
                    && result.is_ok()
                    && ext
                        .manifests
                        .get(id)
                        .is_some_and(|manifest| manifest.action)
            })
            .map(|((id, _), _)| id.clone())
            .collect()
    }

    fn web_extension_popup_command(&mut self) -> Result<(), WireError> {
        self.browser.web.ext.popup_asked = Some((self.monotonic)());
        let buffer = self.main_buffer();
        if !self.is_web_page(buffer) || self.web_extension_page(buffer).is_some() {
            return Err(web_error("An extension's popup is for a web page"));
        }
        let ids = self.web_extension_actions(buffer);
        match ids.as_slice() {
            [] => {
                let profile = self.web_profile(buffer);
                Err(web_error(format!(
                    "No extension with a popup runs in the {profile} profile"
                )))
            }
            [id] => {
                let id = id.clone();
                self.web_extension_show_popup(&id, buffer);
                Ok(())
            }
            _ => {
                // Told apart by identifier, as the other choosers are: a lookalike name
                // is not the extension it copies (R88).
                let names: Vec<(String, String)> = ids
                    .iter()
                    .map(|id| {
                        (
                            format!("{} ({id})", self.web_extension_name(id)),
                            id.clone(),
                        )
                    })
                    .collect();
                let candidates: Vec<Candidate> = names
                    .iter()
                    .map(|(name, _)| Candidate::new(name.clone()))
                    .collect();
                self.prompt(
                    Prompt::call("Popup of: ", move |ed, typed| {
                        let Some((_, id)) = names.iter().find(|(name, _)| name == typed.trim())
                        else {
                            return Err(WireError::new(BAD_INPUT, format!("No extension {typed}")));
                        };
                        if ed.main_buffer() == buffer {
                            ed.web_extension_show_popup(id, buffer);
                        }
                        Ok(AfterPrompt::Done)
                    })
                    .candidates(candidates)
                    .require_match(true),
                )
            }
        }
    }

    /// The candidates of the commands that choose an extension: id and how it is shown.
    fn web_extension_choices(&self, enabled: Option<bool>) -> Vec<(String, String)> {
        self.web_extensions()
            .into_iter()
            .filter(|status| enabled.is_none_or(|enabled| status.enabled == enabled))
            .map(|status| {
                (
                    status.id.clone(),
                    format!("{} ({})", status.name, status.id),
                )
            })
            .collect()
    }

    /// Prompt for one of `choices` and run `then` with its id.
    fn web_extension_choose(
        &mut self,
        prompt: &str,
        choices: Vec<(String, String)>,
        then: impl Fn(&mut Editor, &str) -> Result<(), WireError> + Send + Sync + 'static,
    ) -> Result<(), WireError> {
        let candidates: Vec<Candidate> = choices
            .iter()
            .map(|(_, shown)| Candidate::new(shown.clone()))
            .collect();
        self.prompt(
            Prompt::call(prompt, move |ed, typed| {
                let id = choices
                    .iter()
                    .find(|(_, shown)| shown == typed.trim())
                    .map(|(id, _)| id.clone())
                    .ok_or_else(|| WireError::new(BAD_INPUT, format!("No extension {typed}")))?;
                then(ed, &id).map(|()| AfterPrompt::Done)
            })
            .candidates(candidates)
            .require_match(true),
        )
    }
}

/// The line `web-extensions` says for one extension.
fn status_line(status: &WebExtensionStatus) -> String {
    let team = if status.team.is_empty() {
        "ad hoc".to_owned()
    } else {
        format!("team {}", status.team)
    };
    let state = if !status.enabled {
        "disabled".to_owned()
    } else if status.running.is_empty() {
        "enabled, not running".to_owned()
    } else {
        format!("enabled, running in {}", status.running.join(" and "))
    };
    let private = if status.private {
        ", private pages too"
    } else {
        ""
    };
    let problem = status
        .problem
        .as_ref()
        .map(|problem| format!(" ({problem})"))
        .unwrap_or_default();
    format!(
        "{} [{}, {team}]: {state}{private}{problem}",
        status.name, status.id
    )
}

pub(crate) fn install(ed: &mut Editor) {
    ed.define_layer(WEB_EXTENSION_POPUP_LAYER, WEB_PRECEDENCE + 5);
    ed.define_command(
        Command::new(
            "web-extensions",
            Effect::Local,
            "Say which Safari web extensions the installed applications have, whether each is \
             enabled and where it runs, the team that signed it, and why one does not run.",
            here!(),
        )
        .run(|ed, _| {
            let all = ed.web_extensions();
            if all.is_empty() {
                ed.set_message("No Safari web extension found in /Applications or ~/Applications");
            } else {
                let lines: Vec<String> = all.iter().map(status_line).collect();
                ed.set_message(lines.join("\n"));
            }
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "web-extension-enable",
            Effect::External,
            "Enable a Safari web extension of an installed application, chosen with completion: \
             edom reads it, says what it asks for, and enables it and grants all that only if \
             you answer y from the keyboard. It runs in the default profile from then on, with \
             its storage kept between runs. Its code signature is checked first, and every \
             time edom starts.",
            here!(),
        )
        .run(|ed, _| {
            let choices: Vec<(String, String)> = ed
                .web_extensions()
                .into_iter()
                .filter(|status| !status.enabled || status.problem.is_some())
                .filter(|status| {
                    ed.found_extension(&status.id)
                        .is_some_and(|found| found.signature.is_ok())
                })
                .map(|status| {
                    (
                        status.id.clone(),
                        format!("{} ({})", status.name, status.id),
                    )
                })
                .collect();
            if choices.is_empty() {
                ed.set_message("No web extension to enable (web-extensions lists them)");
                return Ok(());
            }
            ed.web_extension_choose("Enable web extension: ", choices, |ed, id| {
                ed.web_extension_enable(id)
            })
        }),
    );
    ed.define_command(
        Command::new(
            "web-extension-disable",
            Effect::Local,
            "Disable an enabled web extension: it stops in every profile, its own pages close, \
             and what it was granted is forgotten.",
            here!(),
        )
        .run(|ed, inv| {
            if let Some(Value::Str(id)) = inv.args.first() {
                return ed.web_extension_disable(id);
            }
            let choices = ed.web_extension_choices(Some(true));
            if choices.is_empty() {
                ed.set_message("No web extension is enabled");
                return Ok(());
            }
            ed.web_extension_choose("Disable web extension: ", choices, |ed, id| {
                ed.web_extension_disable(id)
            })
        }),
    );
    ed.define_command(
        Command::new(
            "web-extension-private",
            Effect::External,
            "Let an enabled web extension run in private pages too, or stop it running there: \
             asks, and only a y from the keyboard changes it. Off by default; there it keeps its \
             storage in memory.",
            here!(),
        )
        .run(|ed, _| {
            let choices = ed.web_extension_choices(Some(true));
            if choices.is_empty() {
                ed.set_message("No web extension is enabled");
                return Ok(());
            }
            ed.web_extension_choose("In private pages: ", choices, |ed, id| {
                ed.browser
                    .web
                    .ext
                    .queue
                    .push_back(Question::Private { id: id.to_owned() });
                ed.web_extension_ask_next();
                Ok(())
            })
        }),
    );
    ed.define_command(
        Command::new(
            "web-extension-allow-site",
            Effect::External,
            "Let an enabled web extension read and change the pages of this page's site, or of \
             every site it asks for: asks, and only an answer from the keyboard allows it. An \
             extension enabled with s runs on no site until allowed one this way.",
            here!(),
        )
        .run(|ed, inv| {
            let url = ed
                .page(inv.buffer)
                .map(|page| page.url().to_owned())
                .ok_or_else(|| web_error("This buffer does not show a page"))?;
            let pattern = url_pattern(&url)
                .filter(|_| url.starts_with("https:") || url.starts_with("http:"))
                .ok_or_else(|| web_error(format!("{url} is not a site's page")))?;
            let choices = ed.web_extension_choices(Some(true));
            if choices.is_empty() {
                ed.set_message("No web extension is enabled");
                return Ok(());
            }
            ed.web_extension_choose("Allow on this site: ", choices, move |ed, id| {
                ed.browser.web.ext.queue.push_back(Question::Site {
                    id: id.to_owned(),
                    pattern: pattern.clone(),
                });
                ed.web_extension_ask_next();
                Ok(())
            })
        }),
    );
    ed.define_command(
        Command::new(
            "web-extension-popup",
            Effect::Local,
            "Show the popup of an extension that runs on this page (the one there is, or one \
             chosen), over the page; it has the keyboard until ESC.",
            here!(),
        )
        .keys(&[(WEB_NORMAL_LAYER, "g p"), (WEB_EMACS_LAYER, "C-c C-p")])
        .run(|ed, _| ed.web_extension_popup_command()),
    );
    ed.define_command(
        Command::new(
            "web-extension-popup-close",
            Effect::Local,
            "Take the extension's popup away; the keyboard goes back to edom.",
            here!(),
        )
        .keys(&[
            (WEB_EXTENSION_POPUP_LAYER, "ESC"),
            (WEB_EXTENSION_POPUP_LAYER, "C-g"),
        ])
        .run(|ed, _| {
            if ed.browser.web.ext.popup.take().is_some() {
                ed.ext_command(WebExtensionCommand::ClosePopup);
            }
            Ok(())
        }),
    );
}

/// The most characters of an extension's name its questions and messages show (R64).
const EXTENSION_NAME_MAX: usize = 40;

/// Whether the match pattern `pattern` names `url`'s host itself, not by a wildcard
/// (`*://192.168.1.1/*` names `http://192.168.1.1/`; `<all_urls>` and `*://*/*` name no
/// host).
fn pattern_names_host(pattern: &str, url: &Url) -> bool {
    let Some((_, rest)) = pattern.split_once("://") else {
        return false;
    };
    let host = rest.split('/').next().unwrap_or("");
    !host.contains('*')
        && url
            .host_str()
            .is_some_and(|wanted| wanted.eq_ignore_ascii_case(host))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only a pattern that names a host itself lets an extension's tab reach it on the
    /// owner's network (spec/web/browser-security.md#R60).
    // spec: web/browser-security#R60
    #[test]
    fn a_pattern_names_a_host_only_without_a_wildcard() {
        let router = Url::parse("http://192.168.1.1/admin").unwrap();
        assert!(pattern_names_host("*://192.168.1.1/*", &router));
        assert!(pattern_names_host("http://192.168.1.1/admin*", &router));
        for pattern in ["<all_urls>", "*://*/*", "*://*.1.1/*", "*://192.168.1.2/*"] {
            assert!(!pattern_names_host(pattern, &router), "{pattern}");
        }
    }

    #[test]
    fn the_file_keeps_extensions_and_answers_and_skips_bad_lines() {
        let mut saved = BTreeMap::new();
        let mut entry = Saved {
            team: "5P72E3GC48".to_owned(),
            unique: "0a1b-2c".to_owned(),
            private: true,
            ..Saved::default()
        };
        entry.granted_permissions.insert("tabs".to_owned());
        entry.denied_permissions.insert("history".to_owned());
        entry.granted_patterns.insert("<all_urls>".to_owned());
        saved.insert("com.example.ext".to_owned(), entry);
        let text = saved_text(&saved);
        assert!(text.starts_with(MAGIC));
        assert_eq!(parse_saved(&text), saved);
        let bad = format!(
            "{text}extension\tx\tteam\tnot hex!\t-\ngrant\tnobody\tpermission\ttabs\nnonsense\n"
        );
        assert_eq!(parse_saved(&bad), saved);
        assert!(parse_saved("extension\ta\tb\tc\t-\n").is_empty());
    }

    #[test]
    fn a_granted_url_is_kept_as_its_site() {
        assert_eq!(
            url_pattern("https://bank.example/login?x=1").as_deref(),
            Some("https://bank.example/*")
        );
        assert_eq!(url_pattern("not a url"), None);
    }
}
