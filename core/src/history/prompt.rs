//! The URL prompt: candidates as you type, from the open page buffers, the bookmarks and the
//! history (WV-0048).
//!
//! The first candidate is what was typed, read as [`Editor::parse_location`] reads it, so
//! `RET` on typed text does what it did before there were candidates. The others are
//! matched in the style of orderless (words in any order, each a substring, word prefixes
//! or an initialism, [`crate::minibuffer::component_matches`]) against each page's URL and
//! title, and ranked by how well they match plus their frecency
//! ([`super::frecency`]), bookmarks a little higher.
//!
//! The matching is a thread's (`edom-url-match`). The editor's thread hands it the
//! candidates when the prompt opens (pointers to the history's entries, which are shared,
//! and copies of the bookmarks and open pages, which are few) and each new input; it takes
//! the best [`URL_PROMPT_LIMIT`] in [`Editor::poll_background`]. Between the two it shows
//! the input itself, read without asking the file system, as the first candidate at once.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use edom_protocol::{BufferId, Value, WireError};

use crate::browse::{search_engine_name, BackgroundWaker, Location, LocationRules};
use crate::editor::Editor;
use crate::fs::FileAccess;
use crate::minibuffer::{
    component_matches, AfterPrompt, Candidate, Category, Progress, Prompt, MINIBUFFER_PRECEDENCE,
};

use super::{frecency, Entries};

/// At most this many pages are offered at a time.
pub const URL_PROMPT_LIMIT: usize = 200;
/// The keys of the `browse-history` prompt, above the minibuffer's: `C-. d` forgets the
/// selected page.
pub const HISTORY_PICKER_LAYER: &str = "history-picker";
/// What a bookmark is given above its frecency.
const BOOKMARK_BOOST: f64 = 8.0;

/// What a candidate of a URL prompt stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UrlTarget {
    /// The input as typed.
    Typed,
    /// An open page buffer, to switch to.
    Open(BufferId),
    /// A page to open, from the bookmarks or the history.
    Url(String),
}

/// What an accepted URL prompt does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    /// `browse-url`, or with `new_buffer` `browse-url-new-buffer`.
    Browse { new_buffer: bool },
    /// `browse-history`: open the chosen page.
    History,
    /// `history-delete-entry`: forget the chosen page.
    Forget,
}

impl Mode {
    fn typed(self) -> bool {
        matches!(self, Mode::Browse { .. })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Open,
    Bookmark,
    History,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Open => "open",
            Kind::Bookmark => "bookmark",
            Kind::History => "history",
        }
    }
}

/// A page the prompt can offer.
struct Item {
    url: String,
    /// The title, or a bookmark's name.
    title: String,
    kind: Kind,
    buffer: Option<BufferId>,
    /// The URL in lower case without `https://` and `www.`, and the title in lower case.
    folded_url: String,
    folded_title: String,
    /// Frecency and the bookmark's boost.
    base: f64,
    last_visit: u64,
}

/// What the matching thread is given when the prompt opens.
pub(crate) struct Sources {
    pub(crate) history: Entries,
    /// Name, URL and title of each page bookmark.
    pub(crate) bookmarks: Vec<(String, String, Option<String>)>,
    /// The open page buffers of the workspace, but the one the prompt was opened from.
    pub(crate) open: Vec<(BufferId, String, Option<String>)>,
    pub(crate) now: u64,
    /// How to read the input, when the input is a candidate.
    pub(crate) rules: Option<LocationRules>,
    pub(crate) files: FileAccess,
}

/// The latest result of the matching thread.
pub(crate) struct Update {
    pub(crate) generation: u64,
    pub(crate) candidates: Vec<Candidate>,
    pub(crate) targets: Vec<UrlTarget>,
    pub(crate) matched: usize,
    pub(crate) total: usize,
}

struct State {
    query: String,
    generation: u64,
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    cancelled: AtomicBool,
    outbox: Mutex<Option<Update>>,
    waker: Option<BackgroundWaker>,
}

/// The matching thread of an open prompt. Dropping it stops the thread.
pub(crate) struct Job {
    shared: Arc<Shared>,
}

impl Job {
    pub(crate) fn start(sources: Sources, query: &str, waker: Option<BackgroundWaker>) -> Job {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                query: query.to_owned(),
                generation: 0,
            }),
            changed: Condvar::new(),
            cancelled: AtomicBool::new(false),
            outbox: Mutex::new(None),
            waker,
        });
        let for_thread = shared.clone();
        let spawned = std::thread::Builder::new()
            .name("edom-url-match".to_owned())
            .spawn(move || run(&for_thread, sources));
        if spawned.is_err() {
            shared.cancelled.store(true, Ordering::Release);
        }
        Job { shared }
    }

    /// Set the input; returns its number.
    pub(crate) fn set_query(&self, query: &str) -> u64 {
        let mut state = self
            .shared
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        query.clone_into(&mut state.query);
        state.generation += 1;
        let generation = state.generation;
        drop(state);
        self.shared.changed.notify_all();
        generation
    }

    pub(crate) fn take(&self) -> Option<Update> {
        self.shared
            .outbox
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.shared.cancelled.store(true, Ordering::Release);
        self.shared.changed.notify_all();
    }
}

/// `text` in lower case, without a leading `http://`, `https://` or `www.`.
fn fold_url(text: &str) -> String {
    let lower = text.to_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
        .unwrap_or(&lower);
    rest.strip_prefix("www.").unwrap_or(rest).to_owned()
}

/// The pages of `sources`, one per URL: an open buffer stands for its URL, then a
/// bookmark, then the history. Each gets the frecency of the history's entry for its URL.
fn items(sources: &Sources) -> Vec<Item> {
    let visits: HashMap<&str, (u32, u64)> = sources
        .history
        .iter()
        .map(|entry| (entry.url.as_str(), (entry.visits, entry.last_visit)))
        .collect();
    let visits_of = |url: &str| -> (u32, u64) {
        if let Some(found) = visits.get(url) {
            return *found;
        }
        // The history keeps URLs without query and fragment.
        let bare = url::Url::parse(url).ok().map(|mut url| {
            url.set_query(None);
            url.set_fragment(None);
            url.to_string()
        });
        bare.and_then(|bare| visits.get(bare.as_str()).copied())
            .unwrap_or((0, 0))
    };
    let now = sources.now;
    let mut seen = HashSet::new();
    let mut items = Vec::with_capacity(sources.history.len() + sources.bookmarks.len());
    let mut push = |url: &str,
                    title: &str,
                    kind: Kind,
                    buffer: Option<BufferId>,
                    seen: &mut HashSet<String>| {
        if !seen.insert(url.to_owned()) {
            return;
        }
        let (count, last) = visits_of(url);
        let mut base = if count > 0 {
            frecency(count, last, now)
        } else {
            0.0
        };
        if kind == Kind::Bookmark {
            base += BOOKMARK_BOOST;
        }
        items.push(Item {
            url: url.to_owned(),
            title: title.to_owned(),
            kind,
            buffer,
            folded_url: fold_url(url),
            folded_title: title.to_lowercase(),
            base,
            last_visit: last,
        });
    };
    for (buffer, url, title) in &sources.open {
        push(
            url,
            title.as_deref().unwrap_or(""),
            Kind::Open,
            Some(*buffer),
            &mut seen,
        );
    }
    for (name, url, title) in &sources.bookmarks {
        let shown = title.as_deref().filter(|t| !t.is_empty()).unwrap_or(name);
        push(url, shown, Kind::Bookmark, None, &mut seen);
    }
    for entry in sources.history.iter() {
        push(
            &entry.url,
            entry.title.as_deref().unwrap_or(""),
            Kind::History,
            None,
            &mut seen,
        );
    }
    items
}

/// Whether byte `at` of `text` starts a word.
fn starts_word(text: &str, at: usize) -> bool {
    text[..at]
        .chars()
        .next_back()
        .is_none_or(|c| !c.is_alphanumeric())
}

/// How well `component` matches `text`: at the start, at the start of a word, inside a
/// word, or only as word prefixes or an initialism.
fn component_score(text: &str, component: &str) -> Option<f64> {
    if text.starts_with(component) {
        return Some(40.0);
    }
    let mut inside = false;
    for (at, _) in text.match_indices(component) {
        if starts_word(text, at) {
            return Some(25.0);
        }
        inside = true;
    }
    if inside {
        return Some(15.0);
    }
    component_matches(text, component).then_some(8.0)
}

/// How well the input's `components` match `item`, if every one matches its URL or its
/// title. `whole` is the input, folded as URLs are: a URL that starts with it does better.
fn quality(item: &Item, components: &[String], whole: &str) -> Option<f64> {
    if components.is_empty() {
        return Some(0.0);
    }
    let mut total = 0.0;
    for component in components {
        let url = component_score(&item.folded_url, component);
        let title = component_score(&item.folded_title, component);
        total += match (url, title) {
            (Some(a), Some(b)) => a.max(b),
            (Some(a), None) | (None, Some(a)) => a,
            (None, None) => return None,
        };
    }
    let mut score = total / components.len() as f64;
    if !whole.is_empty() && item.folded_url.starts_with(whole) {
        score += 20.0;
    }
    Some(score)
}

/// The candidate for the input itself: its text is the input, its annotation what
/// [`Editor::parse_location`] makes of it. `exists` says whether a file is there.
pub(crate) fn typed_candidate(
    rules: &LocationRules,
    input: &str,
    exists: &dyn Fn(&std::path::Path) -> bool,
) -> Candidate {
    let note = match rules.parse(input, exists) {
        Ok(Location::Keyword { keyword, url }) => format!("bookmark keyword {keyword}: {url}"),
        Ok(Location::Search(_)) => format!(
            "Search {} for {}",
            search_engine_name(&rules.search_engine),
            input.trim()
        ),
        Ok(Location::File(url)) => match url.to_file_path() {
            Ok(path) => format!("file {}", path.display()),
            Err(()) => format!("file {url}"),
        },
        Ok(Location::Url(url) | Location::Host(url)) => format!("go to {url}"),
        Err(error) => error.message,
    };
    Candidate::annotated(input, note)
}

fn annotation(item: &Item) -> String {
    if item.title.is_empty() {
        item.kind.name().to_owned()
    } else {
        format!("{}  {}", item.title, item.kind.name())
    }
}

/// The best matches of `query` among `items`, after the typed candidate when there is one.
fn best(items: &[Item], sources: &Sources, query: &str) -> Update {
    let lower = query.trim().to_lowercase();
    let components: Vec<String> = lower.split_whitespace().map(fold_url).collect();
    let whole = fold_url(&lower);
    crate::work::count(|work| work.candidates_matched += items.len() as u64);
    let mut scored: Vec<(f64, usize)> = items
        .iter()
        .enumerate()
        .filter_map(|(at, item)| quality(item, &components, &whole).map(|q| (q + item.base, at)))
        .collect();
    let matched = scored.len();
    let order = |a: &(f64, usize), b: &(f64, usize)| {
        b.0.total_cmp(&a.0)
            .then(items[b.1].last_visit.cmp(&items[a.1].last_visit))
            .then(items[a.1].url.cmp(&items[b.1].url))
    };
    if scored.len() > URL_PROMPT_LIMIT {
        scored.select_nth_unstable_by(URL_PROMPT_LIMIT, order);
        scored.truncate(URL_PROMPT_LIMIT);
    }
    scored.sort_by(order);
    let mut candidates = Vec::with_capacity(scored.len() + 1);
    let mut targets = Vec::with_capacity(scored.len() + 1);
    if let Some(rules) = &sources.rules {
        if !query.trim().is_empty() {
            let files = &sources.files;
            candidates.push(typed_candidate(rules, query, &|path| {
                files.metadata(path).is_ok()
            }));
            targets.push(UrlTarget::Typed);
        }
    }
    for (_, at) in scored {
        let item = &items[at];
        candidates.push(Candidate::annotated(&item.url, annotation(item)));
        targets.push(match item.buffer {
            Some(buffer) => UrlTarget::Open(buffer),
            None => UrlTarget::Url(item.url.clone()),
        });
    }
    Update {
        generation: 0,
        candidates,
        targets,
        matched,
        total: items.len(),
    }
}

fn run(shared: &Arc<Shared>, sources: Sources) {
    let items = items(&sources);
    let mut done: Option<u64> = None;
    loop {
        let mut state = shared.state.lock().unwrap_or_else(PoisonError::into_inner);
        while done == Some(state.generation) && !shared.cancelled.load(Ordering::Acquire) {
            state = shared
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        if shared.cancelled.load(Ordering::Acquire) {
            break;
        }
        let (query, generation) = (state.query.clone(), state.generation);
        drop(state);
        let mut update = best(&items, &sources, &query);
        update.generation = generation;
        *shared.outbox.lock().unwrap_or_else(PoisonError::into_inner) = Some(update);
        if let Some(waker) = &shared.waker {
            waker();
        }
        done = Some(generation);
    }
    // The candidates are freed here, not on the editor's thread.
    drop(items);
    drop(sources);
}

/// An open URL prompt.
pub(crate) struct UrlPrompt {
    serial: u64,
    mode: Mode,
    job: Job,
    /// The number of the input last given to the job.
    generation: u64,
    /// The number of the input whose matches are shown.
    applied: Option<u64>,
    rules: Option<LocationRules>,
    /// What each candidate shown stands for.
    targets: Vec<UrlTarget>,
    chosen: Option<UrlTarget>,
    accepted: bool,
}

/// A URL prompt that was accepted, until its action has run.
pub(crate) struct Accepted {
    mode: Mode,
    chosen: Option<UrlTarget>,
}

impl Editor {
    /// Open a URL prompt of `mode` from `buffer`.
    fn url_prompt_open(
        &mut self,
        buffer: BufferId,
        question: &str,
        mode: Mode,
    ) -> Result<(), WireError> {
        let typed = mode.typed();
        let mut prompt = Prompt::call(question, |ed, answer| ed.url_prompt_finish(answer))
            .require_match(!typed)
            .dynamic()
            .category(Category::Urls);
        if !typed {
            prompt = prompt.layer(HISTORY_PICKER_LAYER);
        }
        // The page's own address, to change or to see: the new page takes its place. Not
        // for a new buffer.
        let initial = match mode {
            Mode::Browse { new_buffer: false } => self.page(buffer).map(|p| p.url().to_string()),
            _ => None,
        }
        .unwrap_or_default();
        self.prompt(prompt.initial_input(initial.clone()))?;
        let serial = self.minibuffer().map_or(0, crate::Minibuffer::serial);
        let rules = typed.then(|| self.location_rules(buffer));
        let sources = Sources {
            history: self.browsing.entries().clone(),
            bookmarks: if typed {
                self.url_prompt_bookmarks()
            } else {
                Vec::new()
            },
            open: if typed {
                self.url_prompt_open_pages(buffer)
            } else {
                Vec::new()
            },
            now: self.now(),
            rules: rules.clone(),
            files: self.broker.files().clone(),
        };
        let job = Job::start(sources, &initial, self.broker.waker());
        self.browsing.prompt = Some(UrlPrompt {
            serial,
            mode,
            job,
            generation: 0,
            applied: None,
            rules,
            targets: Vec::new(),
            chosen: None,
            accepted: false,
        });
        self.url_prompt_show_typed(&initial, true);
        Ok(())
    }

    /// The pages packages offer the URL prompt (the bookmarks': name, URL, title). None
    /// without such a package.
    fn url_prompt_bookmarks(&self) -> Vec<(String, String, Option<String>)> {
        self.url_candidates()
    }

    /// The page buffers of the current workspace, most recently used first, but `except`.
    fn url_prompt_open_pages(&self, except: BufferId) -> Vec<(BufferId, String, Option<String>)> {
        self.recent_buffers()
            .into_iter()
            .filter(|id| *id != except)
            .filter_map(|id| {
                let page = self.page(id)?;
                Some((id, page.url().to_owned(), page.title().map(str::to_owned)))
            })
            .collect()
    }

    fn url_prompt(&mut self) -> Option<&mut UrlPrompt> {
        let serial = self.minibuffer()?.serial();
        self.browsing
            .prompt
            .as_mut()
            .filter(|prompt| prompt.serial == serial)
    }

    /// Whether the open prompt is `browse-history`'s (or `history-delete-entry`'s).
    pub(crate) fn url_prompt_is_history(&self) -> bool {
        let Some(serial) = self.minibuffer().map(crate::Minibuffer::serial) else {
            return false;
        };
        self.browsing
            .prompt
            .as_ref()
            .is_some_and(|p| p.serial == serial && !p.mode.typed())
    }

    /// Put the input itself first among the candidates, at once, read without asking the
    /// file system; the matching thread's result follows. The candidates shown otherwise
    /// stay until then.
    fn url_prompt_show_typed(&mut self, input: &str, reset: bool) {
        let Some(serial) = self.minibuffer().map(crate::Minibuffer::serial) else {
            return;
        };
        let Some(prompt) = self.url_prompt() else {
            return;
        };
        let rules = prompt.rules.clone();
        let mut targets = prompt.targets.clone();
        let mut candidates = self
            .minibuffer()
            .map(|m| m.candidates().to_vec())
            .unwrap_or_default();
        if targets.first() == Some(&UrlTarget::Typed) {
            targets.remove(0);
            if !candidates.is_empty() {
                candidates.remove(0);
            }
        }
        let empty = input.trim().is_empty();
        if let Some(rules) = rules.as_ref().filter(|_| !empty) {
            candidates.insert(0, typed_candidate(rules, input, &|_| false));
            targets.insert(0, UrlTarget::Typed);
        }
        let matched = self
            .minibuffer()
            .and_then(|m| m.progress())
            .map_or(0, |p| p.matched);
        let total = self
            .minibuffer()
            .and_then(|m| m.progress())
            .map_or(0, |p| p.total);
        if let Some(prompt) = self.url_prompt() {
            prompt.targets = targets;
        }
        let progress = Progress {
            matched,
            total,
            running: true,
            note: None,
        };
        self.minibuffer_set_results(serial, candidates, progress, reset);
        if empty && rules.is_some() {
            // Nothing typed: RET says so, as it did before there were candidates.
            self.minibuffer_set_selected(serial, None);
        }
    }

    /// The input of the open prompt has changed.
    pub(crate) fn url_prompt_query(&mut self, input: &str) {
        let Some(prompt) = self.url_prompt() else {
            return;
        };
        prompt.generation = prompt.job.set_query(input);
        self.url_prompt_show_typed(input, true);
    }

    /// Take what the matching thread found. Called from [`Editor::poll_background`].
    pub(crate) fn url_prompt_poll(&mut self) -> bool {
        let Some(prompt) = self.url_prompt() else {
            return false;
        };
        let Some(update) = prompt.job.take() else {
            return false;
        };
        if update.generation != prompt.generation {
            return false;
        }
        let typed = prompt.mode.typed();
        prompt.targets = update.targets;
        let serial = prompt.serial;
        // A prompt with the input first has selected it already; a picker selects the
        // best match of each new input.
        let reset = !typed && prompt.applied != Some(update.generation);
        prompt.applied = Some(update.generation);
        let before = self.minibuffer().and_then(crate::Minibuffer::selected);
        let input = self
            .minibuffer()
            .and_then(|m| self.buffer(m.buffer()))
            .map(crate::Buffer::text)
            .unwrap_or_default();
        let progress = Progress {
            matched: update.matched,
            total: update.total,
            running: false,
            note: None,
        };
        if !self.minibuffer_set_results(serial, update.candidates, progress, reset) {
            return false;
        }
        if typed && before.is_none() && input.trim().is_empty() {
            self.minibuffer_set_selected(serial, None);
        }
        true
    }

    /// Whether a URL prompt is open and shows the matches of its input.
    pub fn url_prompt_settled(&self) -> bool {
        let Some(minibuffer) = self.minibuffer() else {
            return false;
        };
        self.browsing.prompt.as_ref().is_some_and(|prompt| {
            prompt.serial == minibuffer.serial()
                && prompt.applied == Some(prompt.generation)
                && minibuffer.progress().is_some_and(|p| !p.running)
        })
    }

    /// `TAB` in a URL prompt: the selected page's URL into the input, or, while the input
    /// itself is selected, the best match's.
    pub(crate) fn url_prompt_complete(&mut self) -> Result<(), WireError> {
        let Some(minibuffer) = self.minibuffer() else {
            return Ok(());
        };
        let selected = minibuffer.selected().unwrap_or(0);
        let targets = self
            .browsing
            .prompt
            .as_ref()
            .filter(|p| p.serial == minibuffer.serial())
            .map(|p| p.targets.clone())
            .unwrap_or_default();
        let at = match targets.get(selected) {
            Some(UrlTarget::Typed) | None => targets.iter().position(|t| *t != UrlTarget::Typed),
            Some(_) => Some(selected),
        };
        let found: Option<String> = at
            .and_then(|at| minibuffer.matched(at))
            .map(|candidate| candidate.text.clone());
        let Some(text) = found else {
            self.set_message("No match");
            return Ok(());
        };
        self.minibuffer_replace_input(&text)
    }

    /// The prompt is being accepted with `answer`: note what was chosen.
    pub(crate) fn url_prompt_accepting(&mut self, answer: &str) {
        let Some(minibuffer) = self.minibuffer() else {
            return;
        };
        let at = minibuffer
            .selected()
            .filter(|at| minibuffer.matched(*at).is_some_and(|c| c.text == answer));
        if let Some(prompt) = self.url_prompt() {
            prompt.chosen = at.and_then(|at| prompt.targets.get(at)).cloned();
            prompt.accepted = true;
        }
    }

    /// The prompt has closed: its thread stops; what was chosen waits for the action.
    pub(crate) fn url_prompt_after_close(&mut self) {
        let Some(prompt) = self.browsing.prompt.take() else {
            return;
        };
        if prompt.accepted {
            self.browsing.accepted = Some(Accepted {
                mode: prompt.mode,
                chosen: prompt.chosen,
            });
        }
    }

    /// The action of every URL prompt.
    fn url_prompt_finish(&mut self, answer: &str) -> Result<AfterPrompt, WireError> {
        let Some(accepted) = self.browsing.accepted.take() else {
            return Ok(AfterPrompt::Done);
        };
        let run = |command: &str, arg: String| AfterPrompt::Run {
            command: command.to_owned(),
            prefix_arg: None,
            args: vec![Value::Str(arg)],
        };
        match (accepted.mode, accepted.chosen) {
            (Mode::Browse { .. }, Some(UrlTarget::Open(buffer)))
                if self.buffer(buffer).is_some() =>
            {
                self.switch_to_buffer(buffer)?;
                Ok(AfterPrompt::Done)
            }
            (Mode::Browse { new_buffer }, chosen) => {
                let command = if new_buffer {
                    "browse-url-new-buffer"
                } else {
                    "browse-url"
                };
                let location = match chosen {
                    Some(UrlTarget::Url(url)) => url,
                    _ => answer.to_owned(),
                };
                Ok(run(command, location))
            }
            (Mode::History, _) => Ok(run("browse-url", answer.to_owned())),
            (Mode::Forget, _) => Ok(run("history-delete-entry", answer.to_owned())),
        }
    }

    /// `C-. d` in `browse-history`: forget the selected page and match again.
    pub(crate) fn url_prompt_delete_selected(&mut self) -> Result<(), WireError> {
        let Some(minibuffer) = self.minibuffer() else {
            return Ok(());
        };
        let Some(candidate) = minibuffer.selected_candidate() else {
            return Err(WireError::new(
                crate::minibuffer::BAD_INPUT,
                "No candidate is selected",
            ));
        };
        let url = candidate.text.clone();
        let input = self.buf(minibuffer.buffer())?.text();
        if !self.history_delete(&url) {
            return Err(super::history_error(format!("{url} is not in the history")));
        }
        self.set_message(format!("Forgot {}", crate::web::shown_url(&url)));
        // A new thread over what is left.
        let sources = Sources {
            history: self.browsing.entries().clone(),
            bookmarks: Vec::new(),
            open: Vec::new(),
            now: self.now(),
            rules: None,
            files: self.broker.files().clone(),
        };
        let waker = self.broker.waker();
        if let Some(prompt) = self.url_prompt() {
            prompt.job = Job::start(sources, &input, waker);
            prompt.generation = 0;
            prompt.applied = None;
        }
        self.url_prompt_show_typed(&input, false);
        Ok(())
    }

    /// `browse-history`, or with `forget` the prompt of `history-delete-entry`.
    pub(crate) fn browse_history(
        &mut self,
        buffer: BufferId,
        forget: bool,
    ) -> Result<(), WireError> {
        if self.browsing.entries().is_empty() {
            return Err(super::history_error("The history is empty"));
        }
        let (question, mode) = match forget {
            true => ("Forget page: ", Mode::Forget),
            false => ("Page from history: ", Mode::History),
        };
        self.url_prompt_open(buffer, question, mode)
    }

    /// A location prompt, starting with the address of the page that `buffer` shows unless
    /// the answer opens in a new buffer, with candidates from the profile of `buffer`.
    pub(crate) fn browse_url_prompt(
        &mut self,
        buffer: BufferId,
        question: &str,
        new_buffer: bool,
    ) -> Result<(), WireError> {
        self.url_prompt_open(buffer, question, Mode::Browse { new_buffer })
    }
}

pub(crate) fn install(ed: &mut Editor) {
    ed.define_layer(HISTORY_PICKER_LAYER, MINIBUFFER_PRECEDENCE + 1);
    ed.bind_key_str(HISTORY_PICKER_LAYER, "C-. d", "history-delete-entry")
        .expect("valid binding");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(url: &str, title: &str, base: f64) -> Item {
        Item {
            url: url.to_owned(),
            title: title.to_owned(),
            kind: Kind::History,
            buffer: None,
            folded_url: fold_url(url),
            folded_title: title.to_lowercase(),
            base,
            last_visit: 0,
        }
    }

    // spec: web/browser#R90
    #[test]
    fn urls_are_matched_without_scheme_and_www() {
        assert_eq!(fold_url("https://www.Example.com/A"), "example.com/a");
        assert_eq!(fold_url("http://x.test/"), "x.test/");
    }

    // spec: web/browser#R90
    #[test]
    fn words_match_in_any_order_in_the_url_or_the_title() {
        let page = item("https://docs.rs/tokio", "Tokio runtime docs", 0.0);
        let comps = |q: &str| q.split_whitespace().map(fold_url).collect::<Vec<_>>();
        assert!(quality(&page, &comps("runtime tokio"), "").is_some());
        assert!(quality(&page, &comps("docs.rs rt"), "").is_some());
        assert!(quality(&page, &comps("tokio nope"), "").is_none());
    }

    // spec: web/browser#R90
    #[test]
    fn the_start_of_a_url_does_better_than_its_middle() {
        let a = item("https://github.com/x", "", 0.0);
        let b = item("https://example.com/github", "", 0.0);
        let comps = vec!["git".to_owned()];
        assert!(quality(&a, &comps, "git").unwrap() > quality(&b, &comps, "git").unwrap());
    }
}
