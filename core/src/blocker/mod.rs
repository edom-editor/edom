//! The ad and tracker blocker for pages a host's web view shows
//! (`docs/design/decisions/blocker.md`).
//!
//! Blocking is done by the web view itself: the host compiles rule lists
//! (`WKContentRuleList` on macOS) and the web view applies them to every request with no
//! call back into this process. What the core does:
//!
//! - **Lists.** Filter lists in Adblock Plus syntax ([`DEFAULT_BLOCKER_LISTS`], or the set
//!   given with [`Editor::set_blocker_lists`]) are fetched through the network choke point
//!   ([`crate::net`]) into the blocker's directory ([`Editor::set_blocker_dir`]), through
//!   the file-system choke point ([`crate::fs`]). A list is fetched again when its copy is
//!   older than [`BLOCKER_MAX_AGE`]; if that fails the old copy stays in use.
//! - **Conversion.** [`convert`] turns the lists into rule-list JSON.
//! - **The host.** The rule lists go to the host as [`WebCommand::SetRuleLists`]; the host
//!   answers each with [`Editor::web_rule_list_event`]. Before a view navigates its main
//!   frame the host asks [`Editor::blocker_applies`], which is false when the blocker is
//!   off or the site is on the allowlist, and attaches the lists to the view or not.
//!
//! **Nothing here waits.** Fetching, reading and writing files, and converting happen on
//! the thread `edom-blocker`; the editor's thread sends it jobs and takes its results in
//! [`Editor::poll_background`]. The one exception is the blocker's settings file, a few
//! hundred bytes read once when the directory is set.

pub mod convert;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use edom_protocol::{Effect, Sexp, Value, WireError};
use url::Url;

use crate::browse::BackgroundWaker;
use crate::command::Command;
use crate::command::Invocation;
use crate::editor::Editor;
use crate::fs::FileAccess;
use crate::here;
use crate::minibuffer::{Prompt, PromptAction, BAD_INPUT};
use crate::net::{decode_body, NetAccess, Request};
use crate::web::{WebCommand, WEB_EMACS_LAYER, WEB_NORMAL_LAYER};

pub use convert::{
    convert, Conversion, FilterSource, RuleList, SourceStats, CONVERTER_VERSION,
    DEFAULT_RULES_PER_LIST, RULE_LIST_PREFIX, WEBKIT_MAX_RULES,
};

/// The error kind of the blocker's commands.
pub const BLOCKER_ERROR: &str = "blocker-error";

/// The lists a new installation uses: EasyList, EasyPrivacy, Peter Lowe's ad and tracking
/// server list in Adblock Plus format, and uBlock Origin's own filters, privacy and badware
/// lists. None of them is part of this repository; they are fetched when the blocker first
/// runs.
pub const DEFAULT_BLOCKER_LISTS: [&str; 6] = [
    "https://easylist.to/easylist/easylist.txt",
    "https://easylist.to/easylist/easyprivacy.txt",
    "https://pgl.yoyo.org/adservers/serverlist.php?hostformat=adblockplus&showintro=1&mimetype=plaintext",
    "https://ublockorigin.github.io/uAssets/filters/filters.txt",
    "https://ublockorigin.github.io/uAssets/filters/privacy.txt",
    "https://ublockorigin.github.io/uAssets/filters/badware.txt",
];

/// A list's copy on disk is fetched again when it is older than this.
pub const BLOCKER_MAX_AGE: Duration = Duration::from_secs(4 * 24 * 60 * 60);

/// After a fetch has failed, the lists are looked at again when a page is opened this
/// much later.
pub const BLOCKER_RETRY: Duration = Duration::from_secs(10 * 60);

/// A list longer than this is not fetched.
pub const BLOCKER_MAX_LIST_SIZE: u64 = 64 * 1024 * 1024;

/// How long a list's server gets.
pub const BLOCKER_FETCH_TIMEOUT: Duration = Duration::from_secs(60);

/// The name of the settings file in the blocker's directory.
const STATE_FILE: &str = "state.sexp";
const STATE_VERSION: i64 = 1;
/// The buffer `blocker-status` writes its report to.
pub const BLOCKER_BUFFER: &str = "*blocker*";

/// What the host says about a rule list it was given ([`Editor::web_rule_list_event`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleListEvent {
    /// The list is attached to the views. `cached` says the host had it compiled already;
    /// `took` is how long looking it up or compiling it took.
    Ready {
        cached: bool,
        took: Duration,
    },
    Failed {
        message: String,
    },
}

/// Where a rule list is on its way into the host's web views.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleListState {
    /// Sent to the host, which has not answered.
    Compiling,
    Ready {
        cached: bool,
        took: Duration,
    },
    Failed(String),
}

/// One rule list the host was given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockerRuleList {
    pub id: String,
    pub rules: usize,
    pub json_bytes: usize,
    pub state: RuleListState,
}

/// One filter list.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BlockerList {
    pub url: String,
    /// When the copy in use was fetched, in seconds since 1970.
    pub fetched_at: Option<u64>,
    /// Why the last fetch failed, if it did. The old copy, if there is one, is in use.
    pub error: Option<String>,
    /// What the conversion made of it. `None` until it has been converted, and when there
    /// is no copy.
    pub stats: Option<SourceStats>,
}

/// What `blocker-status` reports.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BlockerStatus {
    pub enabled: bool,
    /// Where the lists are kept. Without a directory the blocker does nothing.
    pub dir: Option<PathBuf>,
    /// Lists are being fetched or converted.
    pub working: bool,
    pub lists: Vec<BlockerList>,
    pub rule_lists: Vec<BlockerRuleList>,
    /// Sites the blocker is off for.
    pub allowed: Vec<String>,
    /// How long the last conversion took, on its thread.
    pub convert_time: Option<Duration>,
}

impl BlockerStatus {
    /// Whether every rule list is attached to the host's views.
    pub fn ready(&self) -> bool {
        !self.rule_lists.is_empty()
            && self
                .rule_lists
                .iter()
                .all(|list| matches!(list.state, RuleListState::Ready { .. }))
    }

    /// One line: `on, 4 lists, 81234 rules, compiled` and the like.
    pub fn line(&self) -> String {
        if self.dir.is_none() {
            return "off for this run (no directory for the lists)".to_owned();
        }
        if !self.enabled {
            return "off".to_owned();
        }
        let rules: usize = self.rule_lists.iter().map(|list| list.rules).sum();
        let have = self.lists.iter().filter(|l| l.stats.is_some()).count();
        let failed = self.rule_lists.iter().find_map(|list| match &list.state {
            RuleListState::Failed(message) => Some(message.as_str()),
            _ => None,
        });
        let state = if let Some(message) = failed {
            format!("the web view refused the rules: {message}")
        } else if self.working {
            "fetching and converting".to_owned()
        } else if self.rule_lists.is_empty() {
            "no rules".to_owned()
        } else if self.ready() {
            "compiled".to_owned()
        } else {
            "compiling".to_owned()
        };
        format!(
            "on, {have} of {} lists, {rules} rules, {state}",
            self.lists.len()
        )
    }
}

struct ListOutcome {
    url: String,
    /// Fetched in this run, at this time.
    fetched_now: Option<u64>,
    error: Option<String>,
    stats: Option<SourceStats>,
}

struct Outcome {
    generation: u64,
    lists: Vec<ListOutcome>,
    rule_lists: Vec<RuleList>,
    convert_time: Duration,
}

struct Refresh {
    generation: u64,
    dir: PathBuf,
    lists: Vec<String>,
    /// When each list's copy was fetched.
    fetched: HashMap<String, u64>,
    force: bool,
    max_age: Duration,
    rules_per_list: usize,
    net: NetAccess,
    files: FileAccess,
    waker: Option<BackgroundWaker>,
}

enum Job {
    Refresh(Box<Refresh>),
    /// Write the settings file.
    Save {
        path: PathBuf,
        text: String,
        files: FileAccess,
    },
}

type Inbox = Arc<Mutex<Vec<Outcome>>>;

pub(crate) struct Blocker {
    dir: Option<PathBuf>,
    enabled: bool,
    lists: Vec<String>,
    allowed: Vec<String>,
    fetched: HashMap<String, u64>,
    errors: HashMap<String, String>,
    stats: HashMap<String, SourceStats>,
    rule_lists: Vec<BlockerRuleList>,
    /// The ids of the rule lists that were last in force, as the settings file has them.
    /// The next run asks the host for these before it has converted anything.
    remembered: Vec<String>,
    convert_time: Option<Duration>,
    max_age: Duration,
    rules_per_list: usize,
    /// Counts refreshes: the result of an earlier one is not wanted.
    generation: u64,
    working: bool,
    /// When the lists were last looked at for being out of date.
    checked: Option<Instant>,
    /// Say in the echo area when the rules are in place: a command asked for them.
    announce: bool,
    worker: Option<Sender<Job>>,
    inbox: Inbox,
}

impl Default for Blocker {
    fn default() -> Blocker {
        Blocker {
            dir: None,
            enabled: true,
            lists: DEFAULT_BLOCKER_LISTS.map(str::to_owned).to_vec(),
            allowed: Vec::new(),
            fetched: HashMap::new(),
            errors: HashMap::new(),
            stats: HashMap::new(),
            rule_lists: Vec::new(),
            remembered: Vec::new(),
            convert_time: None,
            max_age: BLOCKER_MAX_AGE,
            rules_per_list: DEFAULT_RULES_PER_LIST,
            generation: 0,
            working: false,
            checked: None,
            announce: false,
            worker: None,
            inbox: Arc::default(),
        }
    }
}

fn blocker_error(message: impl Into<String>) -> WireError {
    WireError::new(BLOCKER_ERROR, message)
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// Where the copy of list `url` is kept below `dir`.
fn list_path(dir: &Path, url: &str) -> PathBuf {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in url.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    dir.join("lists").join(format!("{hash:016x}.txt"))
}

/// The site of `url` for the allowlist: its host, lower case, without a leading `www.`.
fn site_of(url: &str) -> Option<String> {
    let url = Url::parse(url).ok()?;
    let host = url.host_str()?.to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    (!host.is_empty()).then(|| host.to_owned())
}

/// Whether `host` is `site` or below it.
fn on_site(host: &str, site: &str) -> bool {
    host == site
        || (host.len() > site.len()
            && host.ends_with(site)
            && host.as_bytes()[host.len() - site.len() - 1] == b'.')
}

// ----- the worker ----------------------------------------------------------------------------

/// Fetch a filter list: where it came from, after redirects, and its text.
fn fetch_text(job: &Refresh, url: Url) -> Result<(Url, String), String> {
    let response = job
        .net
        .fetch_as(
            &Request {
                url: url.clone(),
                max_len: BLOCKER_MAX_LIST_SIZE,
                timeout: BLOCKER_FETCH_TIMEOUT,
            },
            &crate::net::NetPrincipal::Core("blocker"),
        )
        .map_err(|error| error.message)?;
    let (text, _) = decode_body(&response.body, response.content_type.as_deref());
    // An error page or a login page is not a filter list.
    let start = text.trim_start();
    if start.is_empty() || start.starts_with('<') {
        return Err(format!("{url} did not answer with a filter list"));
    }
    Ok((response.url, text))
}

/// Bring the copy of one list up to date and read it.
fn fetch_list(job: &Refresh, url: &str, at: u64) -> (ListOutcome, Option<String>) {
    let path = list_path(&job.dir, url);
    let have = job.files.metadata(&path).is_ok();
    let age = job.fetched.get(url).map(|then| at.saturating_sub(*then));
    let stale = job.force || !have || age.is_none_or(|age| age >= job.max_age.as_secs());
    let mut outcome = ListOutcome {
        url: url.to_owned(),
        fetched_now: None,
        error: None,
        stats: None,
    };
    if stale {
        let fetched = Url::parse(url)
            .map_err(|error| format!("{url} is not a URL: {error}"))
            .and_then(|url| fetch_text(job, url))
            .and_then(|(base, text)| {
                // The lists it includes are part of the list. Without one of them the
                // list is not complete and the old copy is the better one.
                let mut whole = text.clone();
                for name in convert::includes(&text) {
                    // Beside the list or below it, nothing else (SEC-0102): a `\` is a `/`
                    // to a URL, and `%2e%2e` is `..`.
                    let plain = !name.contains("..")
                        && !name.contains(':')
                        && !name.starts_with('/')
                        && !name.contains(['\\', '%', '?', '#']);
                    let dir = base
                        .path()
                        .rsplit_once('/')
                        .map_or("", |(dir, _)| dir)
                        .to_owned();
                    let included = base
                        .join(name)
                        .ok()
                        .filter(|_| plain)
                        .filter(|joined| {
                            joined.origin() == base.origin()
                                && joined.path().starts_with(&format!("{dir}/"))
                        })
                        .ok_or_else(|| format!("{url} includes {name}, which is not fetched"))?;
                    let (_, text) = fetch_text(job, included)?;
                    whole.push_str("\n! included: ");
                    whole.push_str(name);
                    whole.push('\n');
                    whole.push_str(&text);
                }
                Ok(whole)
            })
            .and_then(|text| {
                if let Some(parent) = path.parent() {
                    job.files
                        .create_dir_all(parent)
                        .map_err(|error| error.message)?;
                }
                job.files
                    .write_atomic(&path, text.as_bytes())
                    .map_err(|error| error.message)?;
                Ok(text)
            });
        match fetched {
            Ok(text) => {
                outcome.fetched_now = Some(at);
                return (outcome, Some(text));
            }
            Err(message) => outcome.error = Some(message),
        }
    }
    if !have {
        return (outcome, None);
    }
    match job.files.read(&path, BLOCKER_MAX_LIST_SIZE) {
        Ok(bytes) => {
            let text = String::from_utf8_lossy(&bytes).into_owned();
            (outcome, Some(text))
        }
        Err(error) => {
            outcome.error.get_or_insert(error.message);
            (outcome, None)
        }
    }
}

fn refresh(job: &Refresh) -> Outcome {
    let at = now();
    // One thread a list: a slow server does not hold up the others.
    let fetched: Vec<(ListOutcome, Option<String>)> = std::thread::scope(|scope| {
        let handles: Vec<_> = job
            .lists
            .iter()
            .map(|url| scope.spawn(move || fetch_list(job, url, at)))
            .collect();
        handles
            .into_iter()
            .zip(&job.lists)
            .map(|(handle, url)| {
                handle.join().unwrap_or_else(|_| {
                    (
                        ListOutcome {
                            url: url.clone(),
                            fetched_now: None,
                            error: Some("the fetch thread panicked".to_owned()),
                            stats: None,
                        },
                        None,
                    )
                })
            })
            .collect()
    });
    let started = Instant::now();
    let sources: Vec<FilterSource<'_>> = fetched
        .iter()
        .filter_map(|(outcome, text)| {
            Some(FilterSource {
                name: &outcome.url,
                text: text.as_deref()?,
            })
        })
        .collect();
    let conversion = convert(&sources, job.rules_per_list);
    let convert_time = started.elapsed();
    let mut stats: HashMap<String, SourceStats> = conversion
        .sources
        .into_iter()
        .map(|stats| (stats.name.clone(), stats))
        .collect();
    let lists = fetched
        .into_iter()
        .map(|(mut outcome, _)| {
            outcome.stats = stats.remove(&outcome.url);
            outcome
        })
        .collect();
    Outcome {
        generation: job.generation,
        lists,
        rule_lists: conversion.lists,
        convert_time,
    }
}

fn worker(inbox: Inbox) -> Option<Sender<Job>> {
    let (sender, jobs) = channel::<Job>();
    std::thread::Builder::new()
        .name("edom-blocker".to_owned())
        .spawn(move || {
            for job in jobs {
                match job {
                    Job::Refresh(job) => {
                        let outcome = refresh(&job);
                        inbox
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .push(outcome);
                        if let Some(waker) = &job.waker {
                            waker();
                        }
                    }
                    Job::Save { path, text, files } => {
                        if let Some(parent) = path.parent() {
                            let _ = files.create_dir_all(parent);
                        }
                        let _ = files.write_atomic(&path, text.as_bytes());
                    }
                }
            }
        })
        .ok()?;
    Some(sender)
}

// ----- the settings file ---------------------------------------------------------------------

fn strings(name: &str, items: &[String]) -> Sexp {
    Sexp::list(
        std::iter::once(Sexp::sym(name)).chain(items.iter().map(|item| Sexp::str(item.as_str()))),
    )
}

impl Blocker {
    fn state_text(&self) -> String {
        let mut fetched: Vec<(&String, &u64)> = self.fetched.iter().collect();
        fetched.sort();
        let fetched = Sexp::list(
            std::iter::once(Sexp::sym("fetched")).chain(fetched.iter().map(|(url, at)| {
                Sexp::list([
                    Sexp::str(url.as_str()),
                    Sexp::Int(i64::try_from(**at).unwrap_or(i64::MAX)),
                ])
            })),
        );
        let state = Sexp::list([
            Sexp::sym("blocker"),
            Sexp::list([Sexp::sym("version"), Sexp::Int(STATE_VERSION)]),
            Sexp::list([Sexp::sym("enabled"), Sexp::Bool(self.enabled)]),
            strings("lists", &self.lists),
            strings("allowed", &self.allowed),
            strings("rules", &self.remembered),
            fetched,
        ]);
        format!("{state}\n")
    }

    /// Take the settings a file holds. Anything not understood is left as it is.
    fn read_state(&mut self, text: &str) {
        let Ok(parsed) = Sexp::parse(text) else {
            return;
        };
        let Some([Sexp::Sym(tag), fields @ ..]) = parsed.as_list() else {
            return;
        };
        if tag != "blocker" {
            return;
        }
        let texts = |items: &[Sexp]| -> Vec<String> {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        };
        for field in fields {
            match field.as_list() {
                Some([Sexp::Sym(name), Sexp::Bool(on)]) if name == "enabled" => self.enabled = *on,
                Some([Sexp::Sym(name), items @ ..]) if name == "lists" => {
                    self.lists = texts(items);
                }
                Some([Sexp::Sym(name), items @ ..]) if name == "allowed" => {
                    self.allowed = texts(items);
                }
                Some([Sexp::Sym(name), items @ ..]) if name == "rules" => {
                    self.remembered = texts(items);
                }
                Some([Sexp::Sym(name), items @ ..]) if name == "fetched" => {
                    self.fetched = items
                        .iter()
                        .filter_map(|item| match item.as_list()? {
                            [Sexp::Str(url), Sexp::Int(at)] => {
                                Some((url.clone(), u64::try_from(*at).ok()?))
                            }
                            _ => None,
                        })
                        .collect();
                }
                _ => {}
            }
        }
    }

    fn send(&mut self, job: Job) {
        if self.worker.is_none() {
            self.worker = worker(self.inbox.clone());
        }
        if let Some(worker) = &self.worker {
            let _ = worker.send(job);
        }
    }
}

impl Editor {
    // ----- settings ------------------------------------------------------------------------

    /// Say where the blocker keeps its lists and settings (the shell:
    /// `~/Library/Application Support/edom/blocker`), or `None` to have no blocker in this
    /// run. The settings file is read here, and the lists are brought up to date and
    /// converted in the background if the host shows web pages ([`Editor::set_web_host`]
    /// comes first).
    pub fn set_blocker_dir(&mut self, dir: Option<PathBuf>) {
        self.blocker.generation += 1;
        self.blocker.dir = dir;
        if let Some(dir) = &self.blocker.dir {
            if let Ok(bytes) = self.broker.files().read(&dir.join(STATE_FILE), 1 << 20) {
                let text = String::from_utf8_lossy(&bytes).into_owned();
                self.blocker.read_state(&text);
            }
        }
        // The rule lists of the last run are most likely still the right ones, and the
        // host most likely still has them compiled: ask for them by id now, so that the
        // first pages are blocked. The conversion that follows replaces them if not.
        if self.blocker_active() && !self.blocker.remembered.is_empty() {
            let lists: Vec<RuleList> = self
                .blocker
                .remembered
                .iter()
                .map(|id| RuleList {
                    id: id.clone(),
                    json: String::new(),
                    rules: id
                        .rsplit('-')
                        .next()
                        .and_then(|count| count.parse().ok())
                        .unwrap_or(0),
                })
                .collect();
            self.blocker.rule_lists = lists
                .iter()
                .map(|list| BlockerRuleList {
                    id: list.id.clone(),
                    rules: list.rules,
                    json_bytes: 0,
                    state: RuleListState::Compiling,
                })
                .collect();
            self.web_command(WebCommand::SetRuleLists { lists });
        }
        self.blocker_refresh(false);
    }

    /// Whether the blocker is switched on. It blocks only if it also has a directory and
    /// a host with web views.
    pub fn blocker_enabled(&self) -> bool {
        self.blocker.enabled
    }

    /// Switch the blocker on or off for every site. Off, the host's views get no rules.
    pub fn set_blocker_enabled(&mut self, on: bool) {
        if self.blocker.enabled == on {
            return;
        }
        self.blocker.enabled = on;
        self.blocker_save();
        if on {
            self.blocker_refresh(false);
        } else {
            // What is being fetched or converted is not wanted any more.
            self.blocker.generation += 1;
            self.blocker.working = false;
            self.blocker.rule_lists.clear();
            self.blocker.announce = false;
            if self.web_host() {
                self.web_command(WebCommand::SetRuleLists { lists: Vec::new() });
            }
        }
    }

    /// The URLs of the filter lists in use.
    pub fn blocker_lists(&self) -> &[String] {
        &self.blocker.lists
    }

    /// Use these filter lists (`http:`, `https:` or `file:` URLs of lists in Adblock Plus
    /// syntax) from now on. They are fetched and converted in the background.
    pub fn set_blocker_lists(&mut self, lists: Vec<String>) -> Result<(), WireError> {
        for list in &lists {
            let ok =
                Url::parse(list).is_ok_and(|url| matches!(url.scheme(), "http" | "https" | "file"));
            if !ok {
                return Err(WireError::new(
                    BAD_INPUT,
                    format!("{list} is not an http:, https: or file: URL"),
                ));
            }
        }
        let mut unique = Vec::with_capacity(lists.len());
        for list in lists {
            if !unique.contains(&list) {
                unique.push(list);
            }
        }
        self.blocker.lists = unique;
        self.blocker_save();
        self.blocker_refresh(false);
        Ok(())
    }

    /// How old a list's copy may be before it is fetched again ([`BLOCKER_MAX_AGE`]).
    pub fn set_blocker_max_age(&mut self, age: Duration) {
        self.blocker.max_age = age;
    }

    /// The most rules written to one rule list ([`DEFAULT_RULES_PER_LIST`]).
    pub fn set_blocker_rules_per_list(&mut self, rules: usize) {
        self.blocker.rules_per_list = rules;
    }

    /// The sites the blocker is off for.
    pub fn blocker_allowed(&self) -> &[String] {
        &self.blocker.allowed
    }

    /// Put the site of `url` on the allowlist or take it off. Returns the site. Pages of
    /// the site that are open keep what they have until they are loaded again.
    pub fn set_blocker_allowed(&mut self, url: &str, allowed: bool) -> Result<String, WireError> {
        let site = site_of(url).ok_or_else(|| blocker_error(format!("{url} names no site")))?;
        let known = self.blocker.allowed.iter().position(|s| *s == site);
        match (known, allowed) {
            (None, true) => {
                self.blocker.allowed.push(site.clone());
                self.blocker.allowed.sort();
            }
            (Some(at), false) => {
                self.blocker.allowed.remove(at);
            }
            _ => return Ok(site),
        }
        self.blocker_save();
        Ok(site)
    }

    /// What a mode line says of the blocker for the web page of `buffer`: `blocking`,
    /// `blocker starting` (its rules are not in place yet), `blocker off here` (the site
    /// is on the allowlist) or `blocker off`. `None` for a buffer that is not a web page.
    /// Costs a look at the page's URL and the allowlist, nothing that grows with the rules.
    pub fn blocker_mode_line(&self, buffer: edom_protocol::BufferId) -> Option<&'static str> {
        if !self.is_web_page(buffer) {
            return None;
        }
        let url = self.page(buffer)?.url();
        if self.blocker.dir.is_none() || !self.blocker.enabled {
            return Some("blocker off");
        }
        if self.blocker_allows(url) {
            return Some("blocker off here");
        }
        let lists = &self.blocker.rule_lists;
        let ready = !lists.is_empty()
            && lists
                .iter()
                .all(|list| matches!(list.state, RuleListState::Ready { .. }));
        Some(if ready {
            "blocking"
        } else {
            "blocker starting"
        })
    }

    /// Whether the site of `url` is on the allowlist (itself or a domain above it).
    pub fn blocker_allows(&self, url: &str) -> bool {
        site_of(url)
            .is_some_and(|host| self.blocker.allowed.iter().any(|site| on_site(&host, site)))
    }

    /// Whether the blocker's rules apply to a page at `url`: the blocker is on, has its
    /// directory, and the site is not on the allowlist. A host asks this before a view
    /// navigates its main frame and attaches the rule lists to the view or detaches them.
    pub fn blocker_applies(&mut self, url: &str) -> bool {
        if self.blocker.dir.is_none() || !self.blocker.enabled {
            return false;
        }
        // Browsing is also when a long-running editor notices that its lists have aged,
        // and when it tries again for a list it could not fetch.
        let wait = if self.blocker.errors.is_empty() {
            self.blocker.max_age
        } else {
            self.blocker.max_age.min(BLOCKER_RETRY)
        };
        let due = self.blocker.checked.is_none_or(|at| at.elapsed() >= wait);
        if due && !self.blocker.working {
            self.blocker_refresh(false);
        }
        !self.blocker_allows(url)
    }

    // ----- work ----------------------------------------------------------------------------

    fn blocker_active(&self) -> bool {
        self.blocker.dir.is_some() && self.blocker.enabled && self.web_host()
    }

    fn blocker_save(&mut self) {
        let Some(dir) = self.blocker.dir.clone() else {
            return;
        };
        let job = Job::Save {
            path: dir.join(STATE_FILE),
            text: self.blocker.state_text(),
            files: self.broker.files().clone(),
        };
        self.blocker.send(job);
    }

    /// Bring the lists up to date (all of them if `force`, else those that are missing or
    /// old), convert them and hand the rules to the host. Returns at once; the work is
    /// done on the blocker's thread. Returns whether there was anything to start.
    pub fn blocker_refresh(&mut self, force: bool) -> bool {
        if !self.blocker_active() {
            return false;
        }
        let Some(dir) = self.blocker.dir.clone() else {
            return false;
        };
        self.blocker.generation += 1;
        self.blocker.working = true;
        self.blocker.checked = Some(Instant::now());
        let job = Job::Refresh(Box::new(Refresh {
            generation: self.blocker.generation,
            dir,
            lists: self.blocker.lists.clone(),
            fetched: self.blocker.fetched.clone(),
            force,
            max_age: self.blocker.max_age,
            rules_per_list: self.blocker.rules_per_list,
            net: self.broker.net().clone(),
            files: self.broker.files().clone(),
            waker: self.broker.waker(),
        }));
        self.blocker.send(job);
        true
    }

    /// Take what the blocker's thread has finished. Called from
    /// [`Editor::poll_background`]. Returns whether there was anything.
    pub(crate) fn blocker_poll(&mut self) -> bool {
        let arrived = std::mem::take(
            &mut *self
                .blocker
                .inbox
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        let mut changed = false;
        for outcome in arrived {
            if outcome.generation != self.blocker.generation || !self.blocker_active() {
                continue;
            }
            changed = true;
            self.blocker.working = false;
            self.blocker.convert_time = Some(outcome.convert_time);
            self.blocker.stats.clear();
            self.blocker.errors.clear();
            let mut fetched = false;
            for list in outcome.lists {
                if let Some(at) = list.fetched_now {
                    self.blocker.fetched.insert(list.url.clone(), at);
                    fetched = true;
                }
                if let Some(error) = list.error {
                    self.blocker.errors.insert(list.url.clone(), error);
                }
                if let Some(stats) = list.stats {
                    self.blocker.stats.insert(list.url, stats);
                }
            }
            if fetched {
                self.blocker_save();
            }
            // The host has these already if they are the ones it was last given, unless
            // it said it could not find or compile one.
            let same = outcome.rule_lists.len() == self.blocker.rule_lists.len()
                && outcome
                    .rule_lists
                    .iter()
                    .zip(&self.blocker.rule_lists)
                    .all(|(new, old)| {
                        new.id == old.id && !matches!(old.state, RuleListState::Failed(_))
                    });
            if same {
                self.blocker_announce();
                continue;
            }
            self.blocker.rule_lists = outcome
                .rule_lists
                .iter()
                .map(|list| BlockerRuleList {
                    id: list.id.clone(),
                    rules: list.rules,
                    json_bytes: list.json.len(),
                    state: RuleListState::Compiling,
                })
                .collect();
            self.web_command(WebCommand::SetRuleLists {
                lists: outcome.rule_lists,
            });
            if self.blocker.rule_lists.is_empty() {
                self.blocker_announce();
            }
        }
        changed
    }

    /// The host says what became of rule list `id` ([`WebCommand::SetRuleLists`]).
    pub fn web_rule_list_event(&mut self, id: &str, event: RuleListEvent) {
        let Some(list) = self.blocker.rule_lists.iter_mut().find(|l| l.id == id) else {
            return;
        };
        // The host was asked for the list by id alone and does not have it.
        let lost = list.json_bytes == 0 && matches!(event, RuleListEvent::Failed { .. });
        list.state = match event {
            RuleListEvent::Ready { cached, took } => RuleListState::Ready { cached, took },
            RuleListEvent::Failed { message } => RuleListState::Failed(message),
        };
        if lost && !self.blocker.working {
            // The conversion that would have brought the rules themselves is over, and
            // took them to be in place. Convert again.
            self.blocker_refresh(false);
        }
        let settled = self
            .blocker
            .rule_lists
            .iter()
            .all(|list| list.state != RuleListState::Compiling);
        if settled {
            let ids: Vec<String> = self
                .blocker
                .rule_lists
                .iter()
                .filter(|list| matches!(list.state, RuleListState::Ready { .. }))
                .map(|list| list.id.clone())
                .collect();
            if ids.len() == self.blocker.rule_lists.len() && ids != self.blocker.remembered {
                self.blocker.remembered = ids;
                self.blocker_save();
            }
            self.blocker_announce();
        }
    }

    /// Say where the blocker stands, if a command is waiting to hear.
    fn blocker_announce(&mut self) {
        if std::mem::take(&mut self.blocker.announce) {
            let line = self.blocker_status().line();
            self.set_message(format!("Blocker: {line}"));
        }
    }

    // ----- reading -------------------------------------------------------------------------

    pub fn blocker_status(&self) -> BlockerStatus {
        let blocker = &self.blocker;
        BlockerStatus {
            enabled: blocker.enabled,
            dir: blocker.dir.clone(),
            working: blocker.working,
            lists: blocker
                .lists
                .iter()
                .map(|url| BlockerList {
                    url: url.clone(),
                    fetched_at: blocker.fetched.get(url).copied(),
                    error: blocker.errors.get(url).cloned(),
                    stats: blocker.stats.get(url).cloned(),
                })
                .collect(),
            rule_lists: blocker.rule_lists.clone(),
            allowed: blocker.allowed.clone(),
            convert_time: blocker.convert_time,
        }
    }

    /// The blocker's state in full, for `blocker-status`: for the page of `buffer` whether
    /// the blocker applies to it, then the lists with when they were fetched and how many
    /// of their filters were converted and skipped, then the rule lists the host has.
    pub fn blocker_report(&self, buffer: edom_protocol::BufferId) -> String {
        use std::fmt::Write as _;
        let status = self.blocker_status();
        let mut out = format!("Blocker: {}\n", status.line());
        if let Some(page) = self.page(buffer).filter(|_| self.is_web_page(buffer)) {
            let url = page.url();
            let state = if status.dir.is_none() || !status.enabled {
                "not blocked: the blocker is off".to_owned()
            } else if self.blocker_allows(url) {
                "not blocked: the site is on the allowlist".to_owned()
            } else if status.ready() {
                "blocked".to_owned()
            } else {
                "not blocked yet: the rules are not in place".to_owned()
            };
            let _ = writeln!(out, "This page ({url}): {state}");
        }
        let _ = writeln!(
            out,
            "The web view does not count what it blocks, so there is no count here."
        );
        if !status.allowed.is_empty() {
            let _ = writeln!(out, "\nOff for: {}", status.allowed.join(", "));
        }
        let at = now();
        let _ = writeln!(out, "\nFilter lists:");
        for list in &status.lists {
            let _ = writeln!(out, "  {}", list.url);
            match list.fetched_at {
                Some(then) => {
                    let hours = at.saturating_sub(then) / 3600;
                    let _ = writeln!(
                        out,
                        "    fetched {} days {} hours ago",
                        hours / 24,
                        hours % 24
                    );
                }
                None => {
                    let _ = writeln!(out, "    not fetched");
                }
            }
            if let Some(error) = &list.error {
                let _ = writeln!(out, "    the last fetch failed: {error}");
            }
            if let Some(stats) = &list.stats {
                let _ = writeln!(
                    out,
                    "    {} filters: {} converted ({} blocking, {} hiding), {} skipped",
                    stats.filters,
                    stats.converted(),
                    stats.network,
                    stats.cosmetic,
                    stats.skipped_total()
                );
                for (reason, count) in &stats.skipped {
                    let _ = writeln!(out, "      {count:>7}  {reason}");
                }
            }
        }
        let _ = writeln!(out, "\nRule lists in the web view:");
        if status.rule_lists.is_empty() {
            let _ = writeln!(out, "  none");
        }
        for list in &status.rule_lists {
            let state = match &list.state {
                RuleListState::Compiling => "compiling".to_owned(),
                RuleListState::Ready { cached: true, took } => {
                    format!("ready (compiled earlier; found in {} ms)", took.as_millis())
                }
                RuleListState::Ready {
                    cached: false,
                    took,
                } => format!("ready (compiled in {} ms)", took.as_millis()),
                RuleListState::Failed(message) => format!("refused: {message}"),
            };
            let _ = writeln!(
                out,
                "  {}: {} rules, {} bytes of JSON, {state}",
                list.id, list.rules, list.json_bytes
            );
        }
        if let Some(took) = status.convert_time {
            let _ = writeln!(out, "\nConverted in {} ms.", took.as_millis());
        }
        out
    }
}

// ----- commands ------------------------------------------------------------------------------

fn page_url(ed: &Editor, inv: &Invocation) -> Result<String, WireError> {
    ed.page(inv.buffer)
        .filter(|_| ed.is_web_page(inv.buffer))
        .map(|page| page.url().to_owned())
        .ok_or_else(|| blocker_error("This buffer does not show a web page"))
}

fn need_dir(ed: &Editor) -> Result<(), WireError> {
    if ed.blocker.dir.is_some() {
        Ok(())
    } else {
        Err(blocker_error(
            "The blocker is off for this run (--no-blocker, or no directory for its lists)",
        ))
    }
}

pub(crate) fn install(ed: &mut Editor) {
    use Effect::{External, Local};

    ed.define_mode(
        crate::mode::Mode::new(
            "blocker-mode",
            "Turn the ad and tracker blocker on or off for every site. On, the filter lists \
             are fetched if their copies are missing or old, converted, and given to the web \
             views; pages already open are blocked from their next load.",
            here!(),
        )
        .global_state(
            |ed| ed.blocker_enabled(),
            |ed, on| {
                need_dir(ed)?;
                ed.blocker.announce = on;
                ed.set_blocker_enabled(on);
                Ok(())
            },
        )
        .effect(External)
        .keys(&[(WEB_EMACS_LAYER, "C-c C-b m")])
        .message(|_, _, on| {
            match on {
                true => "Blocker on: getting the rules ready",
                false => "Blocker off",
            }
            .to_owned()
        }),
    )
    .expect("blocker-mode is a mode");
    ed.define_command(
        Command::new(
            "blocker-toggle-site",
            External,
            "Turn the blocker off for the site of this web page, or on again, and reload the \
             page. The sites it is off for are remembered.",
            here!(),
        )
        .keys(&[(WEB_NORMAL_LAYER, "g b"), (WEB_EMACS_LAYER, "C-c C-b t")])
        .run(|ed, inv| {
            need_dir(ed)?;
            let url = page_url(ed, inv)?;
            let allow = !ed.blocker_allows(&url);
            let site = ed.set_blocker_allowed(&url, allow)?;
            if !allow && ed.blocker_allows(&url) {
                return Err(blocker_error(format!(
                    "The blocker is off for a domain above {site}; turn it on there"
                )));
            }
            ed.web_command(WebCommand::Reload { buffer: inv.buffer });
            ed.set_message(if allow {
                format!("Blocker off for {site}")
            } else {
                format!("Blocker on for {site}")
            });
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "blocker-update",
            External,
            "Fetch every filter list of the blocker now, whatever the age of its copy, convert \
             them and give the rules to the web views. A list that cannot be fetched keeps its \
             old copy.",
            here!(),
        )
        .keys(&[(WEB_EMACS_LAYER, "C-c C-b u")])
        .run(|ed, _| {
            need_dir(ed)?;
            if !ed.blocker_enabled() {
                return Err(blocker_error(
                    "The blocker is off (blocker-mode turns it on)",
                ));
            }
            ed.blocker.announce = true;
            if ed.blocker_refresh(true) {
                ed.set_message("Blocker: fetching the filter lists");
                Ok(())
            } else {
                ed.blocker.announce = false;
                Err(blocker_error("There are no web views to block in"))
            }
        }),
    );
    ed.define_command(
        Command::new(
            "blocker-status",
            Local,
            "Say whether the blocker is on and whether it applies to this page, and write a \
             report to the buffer *blocker*: the filter lists, when each was fetched, how many \
             of its filters were converted and how many skipped and why, and the rule lists the \
             web views have. The web view does not count what it blocks.",
            here!(),
        )
        .keys(&[(WEB_NORMAL_LAYER, "g B"), (WEB_EMACS_LAYER, "C-c C-b s")])
        .run(|ed, inv| {
            let report = ed.blocker_report(inv.buffer);
            let line = report.lines().take(2).collect::<Vec<_>>().join("; ");
            let buffer = match ed.find_buffer_here(BLOCKER_BUFFER) {
                Some(buffer) => buffer,
                None => ed.create_buffer(BLOCKER_BUFFER),
            };
            if let Some(leaf) = ed.tree.buffer_mut(buffer) {
                leaf.replace_all(&report);
            }
            ed.tree.note_text(buffer);
            ed.set_message(format!("{line} (more in {BLOCKER_BUFFER})"));
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "blocker-set-lists",
            External,
            "Set the filter lists of the blocker: URLs of lists in Adblock Plus syntax, as \
             arguments or, asked for, separated by spaces. The word default stands for the \
             lists a new installation uses. The lists are fetched and converted in the \
             background.",
            here!(),
        )
        .run(|ed, inv| {
            need_dir(ed)?;
            if inv.args.is_empty() {
                let current = ed.blocker_lists().join(" ");
                return ed.prompt(
                    Prompt::new("Filter lists: ", PromptAction::Command(inv.command.clone()))
                        .initial_input(current),
                );
            }
            let mut lists = Vec::new();
            for arg in &inv.args {
                let Value::Str(text) = arg else {
                    return Err(WireError::new(
                        BAD_INPUT,
                        format!("{} takes URLs, not {arg:?}", inv.command),
                    ));
                };
                for word in text.split_whitespace() {
                    if word == "default" {
                        lists.extend(DEFAULT_BLOCKER_LISTS.map(str::to_owned));
                    } else {
                        lists.push(word.to_owned());
                    }
                }
            }
            let count = lists.len();
            ed.blocker.announce = true;
            ed.set_blocker_lists(lists)?;
            ed.set_message(format!("Blocker: {count} filter lists"));
            Ok(())
        }),
    );
}
