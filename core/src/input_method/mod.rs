//! Input methods: typing a key sequence such as `\to` to get `→`, as Emacs's quail does.
//! On wherever `set-input-method` or `C-\` (toggle-input-method) turns one on (in evil's
//! insert state, or always without evil): text buffers, minibuffer prompts, terminals and web
//! pages; a package may turn its own on (Agda's, in the buffers of Agda files).
//!
//! - **The methods** are defined ([`Editor::define_input_method`], decision 0152): a name, a
//!   title for the mode line, a line on what it is, the method it inherits from, and where its
//!   table comes from ([`InputSource`]). The core defines TeX ([`InputMethod::TEX`], the
//!   rules of Emacs's latin-ltx.el); a package defines its own (Agda's, which inherits TeX's).
//!   Each buffer has at most one on. `set-input-method` turns one on and makes it the default
//!   (`default-input-method`), which `C-\` toggles and the session keeps.
//! - **The tables** are prefix tries ([`InputTable`]) read at run time from what is installed
//!   (the Emacs's `latin-ltx.el`, the Agda's `agda-input.el`); nothing of them is in edom.
//!   Every method's is read on a thread of its own, a parent's before its children's, each
//!   source running its programs as the package that defined it. A source says what its table
//!   is built from (its stamp); the tables are cached in edom's Application Support directory
//!   (`NAME-input.tsv`, marked with the stamp and its parent's) when the host says where that
//!   is ([`Editor::set_input_method_cache_dir`]), and built again only when that changed.
//! - **Typing in a buffer.** A key that starts a sequence (`\`) is inserted and the sequence
//!   is pending: its keys stay in the buffer, underlined, and its translations (or, while it
//!   has none, those of the keys that can follow) are shown in a popup at it
//!   ([`crate::popup`], owner `input-method`). Each key that continues the sequence is
//!   inserted too. When the keys can go no further and have one translation, they are
//!   replaced by it; a key that does not continue them replaces them by the selected
//!   translation and is then typed as usual (so `\to` then space gives `→ `). With several
//!   translations, `C-f` or `<right>` and `C-b` or `<left>` select the next or previous, and
//!   a digit that does not continue the keys takes the translation of that number (`1` to
//!   `9`, `0` for the tenth) of the shown ten. Any other key (`RET`, `ESC`, a motion) first
//!   puts the selected translation in; `DEL` takes back the last key. The replacement is
//!   part of the typing's undo step. A minibuffer prompt is a buffer too: it starts with the
//!   method of the buffer it was opened from.
//! - **Typing into a terminal or a web page.** The keys are held in edom, not sent, while a
//!   sequence is pending (a detached sequence): the popup shows them at the terminal's
//!   cursor (a web page's view covers its window, so there the echo area shows them), and
//!   only what they resolve to is sent, as typed keys to the terminal's program and as
//!   typed text to the page's focused field. `DEL` takes back a key, `ESC` puts the
//!   selected translation in and goes no further; with nothing pending every key goes
//!   where it went before.
//!
//! See docs/design/decisions/agda.md.

mod names;
pub(crate) mod table;

/// The reader of Lisp data the tables are read with, for a package reading its own
/// (agda-input.el).
pub use table::{fingerprint, read_cache, write_cache};

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use edom_protocol::{BufferId, Effect, KeyChord, NamedKey, TxnSource, Value, WireError};

use crate::command::Command;
use crate::editor::{Editor, GLOBAL_LAYER};
use crate::evil::EvilState;
use crate::fs::FileAccess;
use crate::here;
use crate::minibuffer::{AfterPrompt, Candidate, Prompt, BAD_INPUT};
use crate::popup::{Popup, PopupRow};
use crate::process::{Principal, ProcessAccess, ProcessCommand};
use crate::ranges::RangeId;
pub use table::Pair;
pub use table::{InputTable, Lookup};

/// The layer of the keys that choose among translations; on in a buffer while a sequence is
/// pending there.
pub const INPUT_METHOD_LAYER: &str = "input-method";
/// Above evil's states and the completion keys, below the leader.
pub const INPUT_METHOD_PRECEDENCE: i32 = crate::evil::EVIL_STATE_PRECEDENCE + 60;
/// The owner of the range that underlines the pending keys.
pub const INPUT_METHOD_OWNER: &str = "input-method";
/// The face of that range.
pub const INPUT_PENDING_FACE: &str = "input-pending";
/// The owner of the popup that shows the translations ([`crate::popup`]).
pub const INPUT_METHOD_POPUP: &str = "input-method";
/// The command that toggles the input method (`C-\`).
pub const TOGGLE_INPUT_METHOD: &str = "toggle-input-method";
/// Translations shown, and chosen with a digit, at a time.
const PAGE: usize = 10;

/// An input method, by its name, as Emacs's `set-input-method` reads it: the core's TeX, or
/// one a package defines ([`Editor::define_input_method`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct InputMethod(&'static str);

impl InputMethod {
    /// The TeX method of Emacs (latin-ltx.el): its literal rules, and those it computes from
    /// Unicode character names (`\alpha`, `_1`) when the machine has the names.
    pub const TEX: InputMethod = InputMethod("TeX");

    /// The method named `name`: what [`InputMethodDef::name`] says.
    pub const fn new(name: &'static str) -> InputMethod {
        InputMethod(name)
    }

    /// Its name.
    pub fn name(self) -> &'static str {
        self.0
    }
}

/// Where a method's table comes from: made on the editor's thread when the tables are read,
/// and asked on the reading thread, as the package that defined the method (decision 0152).
pub trait InputSource: Send {
    /// What the table is built from (paths, sizes, fingerprints): a cached table with the
    /// same stamp (and its parent's) is used as it is. `Err` when the method has no table
    /// here (what it is read from is not installed), saying why.
    fn stamp(&mut self, load: &InputLoad<'_>) -> Result<String, String>;
    /// Where the table comes from (a file's path), once [`InputSource::stamp`] found it:
    /// what describe says, a cached table's as well.
    fn origin(&self) -> Option<String>;
    /// The table's pairs, each key with its translations in order of preference.
    fn build(&mut self, load: &InputLoad<'_>) -> Result<Vec<Pair>, String>;
}

/// Make a method's source, on the editor's thread (a package reads its settings here).
pub type SourceFn = Arc<dyn Fn(&Editor) -> Box<dyn InputSource> + Send + Sync>;

/// An input method's definition.
#[derive(Clone)]
pub struct InputMethodDef {
    pub name: &'static str,
    /// What the mode line shows while it is on (Emacs's `current-input-method-title`).
    pub title: &'static str,
    /// What it is, in a line, for `set-input-method`'s candidates.
    pub about: &'static str,
    /// The method whose translations it takes in as well (its source asks for them with
    /// [`InputLoad::parent_pairs`]); its table is read first.
    pub parent: Option<&'static str>,
    /// Where its table comes from; `None` for one given ([`Editor::set_input_table_of`]).
    pub source: Option<SourceFn>,
}

impl InputMethodDef {
    pub fn new(name: &'static str, title: &'static str, about: &'static str) -> InputMethodDef {
        InputMethodDef {
            name,
            title,
            about,
            parent: None,
            source: None,
        }
    }

    pub fn parent(mut self, parent: &'static str) -> InputMethodDef {
        self.parent = Some(parent);
        self
    }

    pub fn source(mut self, source: SourceFn) -> InputMethodDef {
        self.source = Some(source);
        self
    }
}

/// What a source reads its table with, on the reading thread: the file system and the
/// process choke point, as the package that defined the method, and its parent's pairs.
pub struct InputLoad<'a> {
    processes: &'a ProcessAccess,
    files: &'a FileAccess,
    principal: Principal,
    parent: Option<(&'static str, &'a [Pair])>,
}

impl InputLoad<'_> {
    /// The file system choke point.
    pub fn files(&self) -> &FileAccess {
        self.files
    }

    /// Run `command` as the method's package and return what it printed, if it succeeded.
    pub fn run_for_output(&self, command: &ProcessCommand) -> Result<Vec<u8>, String> {
        run_for_output(self.processes, command, &self.principal)
    }

    /// The parent method's name and pairs, in its order, if it has one and they could be
    /// read. Asked only when the table is built, not when it comes from the cache.
    pub fn parent_pairs(&self) -> Option<(&'static str, &[Pair])> {
        self.parent
    }
}

/// What reading the tables found, for each method: its table and where it came from, or
/// why there is none.
type Loaded = Vec<(InputMethod, Result<(InputTable, String), String>)>;

#[derive(Default)]
pub(crate) struct InputMethods {
    /// The methods defined, each with the package that defined it (`None`: the core's).
    defined: Vec<(Option<&'static str>, InputMethodDef)>,
    tables: HashMap<InputMethod, Arc<InputTable>>,
    /// Where each table came from, or why it could not be read, for describe.
    sources: HashMap<InputMethod, Result<String, String>>,
    /// A thread is reading the tables.
    loading: bool,
    /// The tables have been read (or reading failed) once.
    loaded: bool,
    /// Read the tables when an input method is first turned on. Off in a new editor
    /// (tests run no programs on their own); the app turns it on.
    autoload: bool,
    cache_dir: Option<PathBuf>,
    /// The buffers with an input method on, and which.
    on: HashMap<BufferId, InputMethod>,
    pending: Option<Pending>,
    inbox: Arc<Mutex<Option<Loaded>>>,
}

/// A key sequence being typed.
#[derive(Debug, Clone)]
struct Pending {
    buffer: BufferId,
    method: InputMethod,
    /// Where its first key is (in the buffer; 0 when detached).
    start: usize,
    keys: String,
    /// Which translation is selected.
    selected: usize,
    range: Option<RangeId>,
    /// The keys are held here, not in the buffer: a terminal's or a web page's, whose
    /// keys go elsewhere.
    detached: bool,
}

fn chord(key: &str) -> KeyChord {
    let seq: edom_protocol::KeySeq = key.parse().expect("key is valid");
    seq.chords()[0]
}

/// The keys a pending sequence keeps for itself (besides typing): they go on to the input
/// method's commands, or to the composing of a detached sequence.
const PENDING_KEYS: [&str; 5] = ["DEL", "C-f", "C-b", "<right>", "<left>"];

/// The chord that types `c`.
fn typed_chord(c: char) -> KeyChord {
    if c == ' ' {
        KeyChord::named(NamedKey::Space)
    } else {
        KeyChord::char(c)
    }
}

impl InputMethods {
    /// Drop the methods package `key` defined, and their tables.
    pub(crate) fn forget_package(&mut self, key: &str) {
        let gone: Vec<InputMethod> = self
            .defined
            .iter()
            .filter(|(owner, _)| *owner == Some(key))
            .map(|(_, def)| InputMethod(def.name))
            .collect();
        self.defined.retain(|(owner, _)| *owner != Some(key));
        for method in gone {
            self.tables.remove(&method);
            self.sources.remove(&method);
            self.on.retain(|_, m| *m != method);
        }
    }

    fn def(&self, method: InputMethod) -> Option<&InputMethodDef> {
        self.defined
            .iter()
            .map(|(_, def)| def)
            .find(|def| def.name == method.0)
    }
}

impl Editor {
    /// Define input method `def` for the package whose code runs now, or for the core: it
    /// goes when the package is disabled. One of the same name is replaced.
    pub fn define_input_method(&mut self, def: InputMethodDef) -> InputMethod {
        let owner = self.packages.recording();
        let method = InputMethod(def.name);
        self.input.defined.retain(|(_, d)| d.name != def.name);
        self.input.defined.push((owner, def));
        method
    }

    /// Every method defined: those packages define first (what `set-input-method` offers
    /// first, the owner's own), then the core's, each in the order defined.
    pub fn input_methods(&self) -> Vec<InputMethod> {
        let mut defined: Vec<&(Option<&'static str>, InputMethodDef)> =
            self.input.defined.iter().collect();
        defined.sort_by_key(|(owner, _)| owner.is_none());
        defined
            .into_iter()
            .map(|(_, def)| InputMethod(def.name))
            .collect()
    }

    /// The method named `name` (any case), if one is defined.
    pub fn input_method_named(&self, name: &str) -> Option<InputMethod> {
        let name = name.trim();
        self.input
            .defined
            .iter()
            .find(|(_, def)| def.name.eq_ignore_ascii_case(name))
            .map(|(_, def)| InputMethod(def.name))
    }

    /// What the mode line shows while `method` is on (`∏`, `\`); its name when it is not
    /// defined.
    pub fn input_method_title(&self, method: InputMethod) -> &'static str {
        self.input.def(method).map_or(method.0, |def| def.title)
    }

    /// Use `table` for `method` from now on, instead of reading one.
    pub fn set_input_table_of(&mut self, method: InputMethod, table: InputTable) {
        self.input.tables.insert(method, Arc::new(table));
        self.input.sources.insert(method, Ok("given".to_owned()));
    }

    /// `method`'s table, once read.
    pub fn input_table_of(&self, method: InputMethod) -> Option<&InputTable> {
        self.input.tables.get(&method).map(|t| &**t)
    }

    /// Where `method`'s table came from, or why it could not be read.
    pub fn input_table_source(&self, method: InputMethod) -> Option<&str> {
        match self.input.sources.get(&method)? {
            Ok(source) | Err(source) => Some(source),
        }
    }

    /// Whether the tables are being read.
    pub fn input_table_loading(&self) -> bool {
        self.input.loading
    }

    /// Read the defined methods' tables the first time an input method is turned on.
    pub fn set_input_method_autoload(&mut self, on: bool) {
        self.input.autoload = on;
    }

    /// Where the parsed tables are cached (edom's Application Support directory), or
    /// nowhere.
    pub fn set_input_method_cache_dir(&mut self, dir: Option<PathBuf>) {
        self.input.cache_dir = dir;
    }

    /// Turn `method` on in `buffer` (in place of the one that was on). Starts reading the
    /// tables if they are not read and autoload is on.
    pub fn activate_input_method(
        &mut self,
        buffer: BufferId,
        method: InputMethod,
    ) -> Result<(), WireError> {
        // A secret is typed as its keys: no input method turns them into something else
        // in a prompt that conceals what is typed (M2, round-3 audit).
        if self.buf(buffer)?.concealed {
            return Err(WireError::new(
                crate::minibuffer::BAD_INPUT,
                "No input method in a prompt for a secret",
            ));
        }
        if self.input.on.insert(buffer, method) != Some(method) {
            self.input_drop_pending_in(buffer);
        }
        if self.input.autoload {
            self.input_table_load();
        }
        Ok(())
    }

    /// Turn the input method of `buffer` off. A pending sequence there is left as typed.
    pub fn deactivate_input_method(&mut self, buffer: BufferId) {
        if self.input.on.remove(&buffer).is_some() {
            self.input_drop_pending_in(buffer);
        }
    }

    /// Whether an input method is on in `buffer`.
    pub fn input_method_on(&self, buffer: BufferId) -> bool {
        self.input.on.contains_key(&buffer)
    }

    /// The input method on in `buffer`, if any.
    pub fn input_method_of(&self, buffer: BufferId) -> Option<InputMethod> {
        self.input.on.get(&buffer).copied()
    }

    /// The method `toggle-input-method` turns on (`default-input-method`).
    pub fn default_input_method(&self) -> Option<InputMethod> {
        self.setting_str_in(DEFAULT_INPUT_METHOD, None)
            .and_then(|name| self.input_method_named(&name))
    }

    /// Set the method `toggle-input-method` turns on. Kept in the session.
    pub fn set_default_input_method(&mut self, method: Option<InputMethod>) {
        if self.default_input_method() != method {
            let value = method.map_or_else(Value::nil, |m| Value::Str(m.name().to_owned()));
            let _ = self.set_setting(DEFAULT_INPUT_METHOD, value);
        }
    }

    /// `to` gets the input method of `from` (or none): a prompt opened from `from`.
    /// `buffer` (a prompt for a secret) has no input method, and nothing pending.
    pub(crate) fn input_method_none(&mut self, buffer: BufferId) {
        self.input_drop_pending_in(buffer);
        self.input.on.remove(&buffer);
    }

    pub(crate) fn input_method_inherit(&mut self, from: BufferId, to: BufferId) {
        self.input_drop_pending_in(to);
        match self.input.on.get(&from).copied() {
            Some(method) => {
                self.input.on.insert(to, method);
            }
            None => {
                self.input.on.remove(&to);
            }
        }
    }

    /// The keys being typed and the translations they have so far, if a sequence is
    /// pending.
    pub fn input_method_pending(&self) -> Option<(&str, Vec<String>)> {
        let pending = self.input.pending.as_ref()?;
        let table = self.input.tables.get(&pending.method)?;
        let translations = table
            .lookup(&pending.keys)
            .map(|l| l.translations.to_vec())
            .unwrap_or_default();
        Some((&pending.keys, translations))
    }

    /// What the echo area shows for a sequence pending on a web page, whose view covers
    /// the window: the keys and the translations of the popup (quail's guidance).
    pub fn input_method_guidance(&self) -> Option<String> {
        let pending = self.input.pending.as_ref()?;
        if !pending.detached || !self.is_web_page(pending.buffer) {
            return None;
        }
        let popup = self.popup_of(INPUT_METHOD_POPUP)?;
        let mut out = format!(
            "{} {}",
            self.input_method_title(pending.method),
            pending.keys
        );
        for (i, row) in popup.rows.iter().enumerate() {
            out.push_str(if i == 0 { "  " } else { " " });
            let several = popup.rows.len() > 1;
            let mark = if several && popup.selected == Some(i) {
                "*"
            } else {
                ""
            };
            let note = row.annotation.split_whitespace().next().unwrap_or("");
            out.push_str(&format!("{mark}{note}.{}", row.text));
        }
        Some(out)
    }

    /// Start reading every defined method's table that is not read yet, on a thread of
    /// their own, unless they are being read: each source is made here, as its package, and
    /// asked there, a parent's before its children's.
    pub fn input_table_load(&mut self) {
        if self.input.loading {
            return;
        }
        let mut jobs: Vec<Job> = Vec::new();
        for (owner, def) in self.input.defined.clone() {
            let method = InputMethod(def.name);
            if self.input.tables.contains_key(&method) {
                continue;
            }
            let Some(make) = def.source.clone() else {
                continue;
            };
            let source = match owner {
                Some(package) => self.run_registered(package, |ed| make(ed)),
                None => make(self),
            };
            let principal = Principal::Core(owner.unwrap_or(crate::grants::INPUT_METHOD));
            jobs.push(Job {
                method,
                parent: def.parent.map(InputMethod),
                source,
                principal,
            });
        }
        if jobs.is_empty() {
            return;
        }
        // Parents first: a method whose parent is read here waits for it.
        jobs.sort_by_key(|job| job.parent.is_some());
        self.input.loading = true;
        let access = self.broker.processes().clone();
        let files = self.broker.files().clone();
        let cache = self.input.cache_dir.clone();
        let inbox = self.input.inbox.clone();
        let waker = self.broker.waker();
        let spawned = std::thread::Builder::new()
            .name("edom-input-table".to_owned())
            .spawn(move || {
                let loaded = load_tables(jobs, &access, &files, cache.as_deref());
                *inbox.lock().unwrap_or_else(PoisonError::into_inner) = Some(loaded);
                if let Some(wake) = waker {
                    wake();
                }
            });
        if spawned.is_err() {
            self.input.loading = false;
        }
    }

    /// Take the tables a reading thread has finished. Returns whether they arrived.
    pub(crate) fn input_method_poll(&mut self) -> bool {
        let Some(loaded) = self
            .input
            .inbox
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        else {
            return false;
        };
        self.input.loading = false;
        self.input.loaded = true;
        for (method, result) in loaded {
            match result {
                Ok((table, source)) => {
                    self.input
                        .tables
                        .entry(method)
                        .or_insert_with(|| Arc::new(table));
                    self.input.sources.entry(method).or_insert(Ok(source));
                }
                Err(why) => {
                    self.input.sources.insert(method, Err(why));
                }
            }
        }
        true
    }

    /// A prompt closed: its minibuffer's method and pending keys go with it.
    pub(crate) fn input_method_leave(&mut self, buffer: BufferId) {
        self.input_drop_pending_in(buffer);
        self.input.on.remove(&buffer);
    }

    pub(crate) fn input_method_forget(&mut self, buffer: BufferId) {
        self.input.on.remove(&buffer);
        if self
            .input
            .pending
            .as_ref()
            .is_some_and(|p| p.buffer == buffer)
        {
            self.input.pending = None;
        }
    }

    /// The table typing in `buffer` goes through now, if it does: a method is on there,
    /// its table is read, and evil (if on) is in insert state.
    fn input_method_table(&self, buffer: BufferId) -> Option<(InputMethod, Arc<InputTable>)> {
        let method = *self.input.on.get(&buffer)?;
        let table = self.input.tables.get(&method)?.clone();
        matches!(self.evil_state_of(buffer), None | Some(EvilState::Insert))
            .then_some((method, table))
    }

    /// The pending sequence, if it still matches the buffer: point right after its keys,
    /// which are still there. Otherwise it is dropped (its keys stay as typed). A detached
    /// sequence always matches.
    fn input_pending_valid(&mut self) -> Option<Pending> {
        let pending = self.input.pending.clone()?;
        if pending.detached {
            return Some(pending);
        }
        let ok = self.buffer(pending.buffer).is_some_and(|leaf| {
            let end = pending.start + pending.keys.chars().count();
            leaf.point() == end
                && leaf
                    .substring(pending.start, end)
                    .is_ok_and(|text| text == pending.keys)
        });
        if ok {
            return Some(pending);
        }
        // `DEL` took back keys: follow it while what is left is still a start of the keys.
        if let Some(leaf) = self.buffer(pending.buffer) {
            let point = leaf.point();
            if point > pending.start && point < pending.start + pending.keys.chars().count() {
                let left = leaf.substring(pending.start, point).unwrap_or_default();
                if pending.keys.starts_with(&left) {
                    let mut shorter = pending;
                    shorter.keys = left;
                    shorter.selected = 0;
                    self.input.pending = Some(shorter.clone());
                    self.input_pending_mark();
                    self.input_show_pending();
                    return Some(shorter);
                }
            }
        }
        self.input_drop_pending();
        None
    }

    /// Forget the pending sequence, leaving its keys as typed (in its buffer; a detached
    /// sequence's keys are dropped).
    fn input_drop_pending(&mut self) {
        if let Some(pending) = self.input.pending.take() {
            if let Some(range) = pending.range {
                self.remove_range(pending.buffer, range);
            }
            if !pending.detached {
                let _ = self.set_layer_enabled_in(INPUT_METHOD_LAYER, pending.buffer, false);
            }
            self.set_popup(INPUT_METHOD_POPUP, None);
        }
    }

    /// Forget the pending sequence if it is `buffer`'s.
    fn input_drop_pending_in(&mut self, buffer: BufferId) {
        if self
            .input
            .pending
            .as_ref()
            .is_some_and(|p| p.buffer == buffer)
        {
            self.input_drop_pending();
        }
    }

    /// Underline the pending keys.
    fn input_pending_mark(&mut self) {
        let Some(pending) = self.input.pending.as_mut() else {
            return;
        };
        if pending.detached {
            return;
        }
        let (buffer, start, end) = (
            pending.buffer,
            pending.start,
            pending.start + pending.keys.chars().count(),
        );
        let old = pending.range.take();
        if let Some(old) = old {
            self.remove_range(buffer, old);
        }
        let range = self
            .add_range(
                buffer,
                start,
                end,
                INPUT_METHOD_OWNER,
                Some(INPUT_PENDING_FACE),
                Value::nil(),
            )
            .ok();
        if let Some(pending) = self.input.pending.as_mut() {
            pending.range = range;
        }
    }

    /// Show what the pending keys can become in the popup at them: their translations, ten
    /// at a time, numbered for the digits, the selected one highlighted; or, while they
    /// have none, the translations of the keys one longer, with those keys. A detached
    /// sequence's popup carries its keys, which are nowhere else to be seen.
    fn input_show_pending(&mut self) {
        let Some(pending) = &self.input.pending else {
            return;
        };
        let Some(table) = self.input.tables.get(&pending.method) else {
            return;
        };
        let Some(lookup) = table.lookup(&pending.keys) else {
            return;
        };
        let (rows, selected) = if lookup.translations.is_empty() {
            let rows: Vec<PopupRow> = table
                .next_chars(&pending.keys)
                .into_iter()
                .filter_map(|c| {
                    let mut longer = pending.keys.clone();
                    longer.push(c);
                    let first = table.lookup(&longer)?.translations.first()?.clone();
                    let note = match single_char_name(&first) {
                        Some(name) => format!("{longer}  {name}"),
                        None => longer,
                    };
                    Some(PopupRow::new(first).annotation(note))
                })
                .take(PAGE)
                .collect();
            (rows, None)
        } else {
            let all = lookup.translations;
            let selected = pending.selected.min(all.len() - 1);
            let page = selected / PAGE;
            let pages = all.len().div_ceil(PAGE);
            let rows = all
                .iter()
                .enumerate()
                .skip(page * PAGE)
                .take(PAGE)
                .map(|(i, t)| {
                    let number = (i % PAGE + 1) % PAGE;
                    let mut note = if pages > 1 {
                        format!("{number}  {}/{pages}", page + 1)
                    } else {
                        number.to_string()
                    };
                    if let Some(name) = single_char_name(t) {
                        note.push_str("  ");
                        note.push_str(&name);
                    }
                    PopupRow::new(t.clone()).annotation(note)
                })
                .collect();
            (rows, Some(selected % PAGE))
        };
        let mut popup = Popup::new(pending.buffer, pending.start, rows).with_selected(selected);
        if pending.detached {
            popup = popup.with_preedit(pending.keys.clone());
        }
        self.set_popup(INPUT_METHOD_POPUP, Some(popup));
    }

    /// Replace the pending keys by their selected translation, if they have one, and end
    /// the sequence. Returns whether they had one. A detached sequence sends what it
    /// resolved to: the translation, or the keys as typed.
    fn input_commit(&mut self, pending: &Pending) -> bool {
        let translation = self.input.tables.get(&pending.method).and_then(|table| {
            let all = table.lookup(&pending.keys)?.translations;
            all.get(pending.selected.min(all.len().checked_sub(1)?))
                .cloned()
        });
        self.input_drop_pending();
        if pending.detached {
            let text = translation.as_deref().unwrap_or(&pending.keys);
            self.input_send(pending.buffer, text);
            return translation.is_some();
        }
        let Some(translation) = translation else {
            return false;
        };
        let (start, end) = (pending.start, pending.start + pending.keys.chars().count());
        let n = translation.chars().count();
        let result = self.edit(pending.buffer, TxnSource::User, None, |rec| {
            rec.delete(start, end)?;
            rec.insert(start, &translation)?;
            rec.set_point(start + n)
        });
        result.is_ok()
    }

    /// Send `text` where a detached sequence's keys go: to a terminal's program as typed
    /// keys, to a web page's focused field as typed text.
    fn input_send(&mut self, buffer: BufferId, text: &str) {
        if self.is_terminal(buffer) {
            for c in text.chars() {
                let _ = self.terminal_send_key(buffer, typed_chord(c));
            }
        } else if self.is_web_page(buffer) {
            self.web_type_text(buffer, text);
        }
    }

    /// Put in the selected translation of a pending sequence before a key that is not
    /// typing runs. Called for every key.
    pub(crate) fn input_method_before_key(&mut self, chord: KeyChord) {
        let Some(pending) = &self.input.pending else {
            return;
        };
        if pending.detached {
            // The keys a detached sequence composes with reach it through the command
            // they resolve to (terminal-pass-key, web-pass-key, the ESC of either); any
            // other key, or a key that goes elsewhere now, ends the sequence first.
            let buffer = pending.buffer;
            let here = self.current_buffer() == buffer
                && (self.terminal_has_keys(buffer) || self.web_has_keys(buffer));
            let composes = chord.text().is_some()
                || chord == self::chord("ESC")
                || PENDING_KEYS.iter().any(|key| self::chord(key) == chord);
            if here && composes {
                return;
            }
            let pending = pending.clone();
            self.input_commit(&pending);
            return;
        }
        if chord.text().is_some() || PENDING_KEYS.iter().any(|key| self::chord(key) == chord) {
            return;
        }
        if let Some(pending) = self.input_pending_valid() {
            // Part of the typing's undo step: the visit to insert state, or the run of
            // typed characters.
            let outside = self.active_group;
            self.active_group = self.held_group.or(self.amalgam.map(|(group, _)| group));
            self.input_commit(&pending);
            self.active_group = outside;
        }
    }

    /// Whether a key press of `chord` on the page of `buffer` is the input method's: a
    /// method is on and a sequence is pending there, or `chord` starts one. A host asks
    /// this (through [`Editor::web_key_goes_to_page`]) before it gives a key to the page.
    pub(crate) fn input_method_wants_key(&self, buffer: BufferId, chord: KeyChord) -> bool {
        let Some(method) = self.input.on.get(&buffer) else {
            return false;
        };
        let Some(table) = self.input.tables.get(method) else {
            return false;
        };
        if self
            .input
            .pending
            .as_ref()
            .is_some_and(|p| p.detached && p.buffer == buffer)
        {
            return true;
        }
        chord.text().is_some_and(|c| {
            let mut key = [0; 4];
            table.lookup(c.encode_utf8(&mut key)).is_some()
        })
    }

    /// Compose `chord` typed into the terminal or web page of `buffer` through its input
    /// method. `None` when the method has nothing to do with it and the key goes on as
    /// usual (after a pending sequence was sent, if the key ended it).
    pub(crate) fn input_method_compose(
        &mut self,
        buffer: BufferId,
        chord: KeyChord,
    ) -> Option<Result<(), WireError>> {
        let method = *self.input.on.get(&buffer)?;
        let table = self.input.tables.get(&method)?.clone();
        let pending = self
            .input
            .pending
            .clone()
            .filter(|p| p.detached && p.buffer == buffer);
        if let Some(mut current) = pending {
            if chord == self::chord("DEL") {
                current.keys.pop();
                current.selected = 0;
                if current.keys.is_empty() {
                    self.input_drop_pending();
                } else {
                    self.input.pending = Some(current);
                    self.input_show_pending();
                }
                return Some(Ok(()));
            }
            if chord == self::chord("C-f") || chord == self::chord("<right>") {
                return Some(self.input_select(1));
            }
            if chord == self::chord("C-b") || chord == self::chord("<left>") {
                return Some(self.input_select(-1));
            }
            if chord == self::chord("ESC") {
                self.input_commit(&current);
                return Some(Ok(()));
            }
            let Some(c) = chord.text() else {
                self.input_commit(&current);
                return None;
            };
            let mut longer = current.keys.clone();
            longer.push(c);
            if table.lookup(&longer).is_some() {
                current.keys = longer;
                current.selected = 0;
                self.input_pending_continue(current, &table);
                return Some(Ok(()));
            }
            if self.input_choose_by_digit(&mut current, c, &table) {
                return Some(Ok(()));
            }
            self.input_commit(&current);
        }
        let c = chord.text()?;
        table.lookup(c.encode_utf8(&mut [0; 4]))?;
        let fresh = Pending {
            buffer,
            method,
            start: 0,
            keys: c.to_string(),
            selected: 0,
            range: None,
            detached: true,
        };
        self.input_pending_continue(fresh, &table);
        Some(Ok(()))
    }

    /// A digit that does not continue the keys chooses among their translations, when
    /// they have several. Returns whether it chose (and committed).
    fn input_choose_by_digit(
        &mut self,
        current: &mut Pending,
        c: char,
        table: &InputTable,
    ) -> bool {
        let candidates = table
            .lookup(&current.keys)
            .map_or(0, |l| l.translations.len());
        if let (Some(digit), true) = (c.to_digit(10), candidates >= 2) {
            let on_page = (digit as usize + PAGE - 1) % PAGE;
            let chosen = current.selected / PAGE * PAGE + on_page;
            if chosen < candidates {
                current.selected = chosen;
                self.input_commit(current);
                return true;
            }
        }
        false
    }

    /// Type `c` in `buffer` through the input method, if it is active there. `None` when
    /// it is not, and the character is to be inserted as usual.
    pub(crate) fn input_method_insert(
        &mut self,
        buffer: BufferId,
        c: char,
        count: usize,
    ) -> Option<Result<(), WireError>> {
        let (method, table) = self.input_method_table(buffer)?;
        let mut pending = self.input_pending_valid();
        if pending
            .as_ref()
            .is_some_and(|p| p.buffer != buffer || p.detached)
        {
            pending = None;
            self.input_drop_pending();
        }
        if count != 1 {
            if let Some(pending) = &pending {
                self.input_commit(pending);
            }
            return None;
        }
        if let Some(mut current) = pending {
            let mut longer = current.keys.clone();
            longer.push(c);
            if table.lookup(&longer).is_some() {
                if let Err(error) = self.insert_text_at_point(buffer, c) {
                    return Some(Err(error));
                }
                current.keys = longer;
                current.selected = 0;
                self.input_pending_continue(current, &table);
                return Some(Ok(()));
            }
            if self.input_choose_by_digit(&mut current, c, &table) {
                return Some(Ok(()));
            }
            self.input_commit(&current);
        }
        // A fresh sequence, if `c` starts one.
        table.lookup(c.encode_utf8(&mut [0; 4]))?;
        let start = self.buffer(buffer)?.point();
        if let Err(error) = self.insert_text_at_point(buffer, c) {
            return Some(Err(error));
        }
        let fresh = Pending {
            buffer,
            method,
            start,
            keys: c.to_string(),
            selected: 0,
            range: None,
            detached: false,
        };
        self.input_pending_continue(fresh, &table);
        Some(Ok(()))
    }

    /// The sequence now has these keys: put them in if they can go no further and have one
    /// translation, else keep them pending and show what they can become.
    fn input_pending_continue(&mut self, pending: Pending, table: &InputTable) {
        let lookup = table.lookup(&pending.keys);
        let done = lookup.is_some_and(|l| !l.continues && l.translations.len() == 1);
        if !pending.detached {
            let _ = self.set_layer_enabled_in(INPUT_METHOD_LAYER, pending.buffer, true);
        }
        self.input.pending = Some(pending.clone());
        if done {
            self.input_commit(&pending);
        } else {
            self.input_pending_mark();
            self.input_show_pending();
        }
    }

    fn insert_text_at_point(&mut self, buffer: BufferId, c: char) -> Result<(), WireError> {
        self.edit(buffer, TxnSource::User, None, |rec| {
            let point = rec.buffer().point();
            rec.insert(point, c.encode_utf8(&mut [0; 4]))?;
            rec.set_point(point + 1)
        })
        .map(|_| ())
    }

    /// Select the next (`step` 1) or previous (-1) translation of the pending keys.
    fn input_select(&mut self, step: isize) -> Result<(), WireError> {
        let Some(mut pending) = self.input_pending_valid() else {
            return Ok(());
        };
        let n = self
            .input
            .tables
            .get(&pending.method)
            .and_then(|t| t.lookup(&pending.keys))
            .map_or(0, |l| l.translations.len());
        if n == 0 {
            return Ok(());
        }
        pending.selected = (pending.selected as isize + step).rem_euclid(n as isize) as usize;
        self.input.pending = Some(pending);
        self.input_show_pending();
        Ok(())
    }

    /// Turn `method` on in `buffer` and make it the default, saying so; or say why it
    /// cannot type anything.
    fn input_method_set(&mut self, buffer: BufferId, method: InputMethod) -> Result<(), WireError> {
        self.input_method_may_type(buffer)?;
        self.activate_input_method(buffer, method)?;
        self.set_default_input_method(Some(method));
        self.input_method_say(method);
        Ok(())
    }

    /// Refuse an input method in a buffer nothing is typed into: one that is read-only
    /// (`*Messages*`, a help buffer), unless it is a terminal's or a web page's, whose keys
    /// go to the program or the page.
    fn input_method_may_type(&self, buffer: BufferId) -> Result<(), WireError> {
        let read_only = self.buf(buffer)?.is_read_only();
        if read_only && !self.is_terminal(buffer) && !self.is_web_page(buffer) {
            return Err(WireError::new(
                BAD_INPUT,
                "Nothing is typed in this buffer: it is read-only",
            ));
        }
        Ok(())
    }

    fn input_method_say(&mut self, method: InputMethod) {
        let missing = self.input.loaded && !self.input.tables.contains_key(&method);
        let message = match (missing, self.input.sources.get(&method)) {
            (true, Some(Err(why))) => format!(
                "{} input method on, but its table could not be read: {why}",
                method.name()
            ),
            (true, _) => format!("{} input method on, but it has no table", method.name()),
            (false, _) => format!(
                "{} input method on ({})",
                method.name(),
                self.input_method_title(method)
            ),
        };
        self.set_message(message);
    }

    /// Ask for an input method with completion, the default first, and turn it on in
    /// `buffer` as the new default.
    fn input_method_read(&mut self, buffer: BufferId) -> Result<(), WireError> {
        self.input_method_may_type(buffer)?;
        let all = self.input_methods();
        let Some(default) = self.default_input_method().or_else(|| all.first().copied()) else {
            return Err(WireError::new(BAD_INPUT, "No input method is defined"));
        };
        let mut methods: Vec<InputMethod> = vec![default];
        methods.extend(all.into_iter().filter(|m| *m != default));
        let candidates = methods
            .iter()
            .map(|m| {
                let about = self.input.def(*m).map_or("", |def| def.about);
                Candidate::annotated(
                    m.name(),
                    format!("{}  {about}", self.input_method_title(*m)),
                )
            })
            .collect();
        let prompt = Prompt::call(
            format!("Select input method (default {}): ", default.name()),
            move |ed, answer| {
                let method = if answer.trim().is_empty() {
                    default
                } else {
                    ed.input_method_named(answer).ok_or_else(|| {
                        WireError::new(BAD_INPUT, format!("No input method named {answer}"))
                    })?
                };
                ed.input_method_set(buffer, method)?;
                Ok(AfterPrompt::Done)
            },
        )
        .candidates(candidates)
        .require_match(true)
        .history("input-method")
        .sorted_by_use("input-methods");
        self.prompt(prompt)
    }
}

/// The method named by the first argument of an invocation, if it has one.
fn method_arg(ed: &Editor, args: &[Value]) -> Result<Option<InputMethod>, WireError> {
    let Some(first) = args.first() else {
        return Ok(None);
    };
    let name = match first {
        Value::Str(s) => s.clone(),
        other => format!("{other:?}"),
    };
    ed.input_method_named(&name)
        .map(Some)
        .ok_or_else(|| WireError::new(BAD_INPUT, format!("No input method named {name}")))
}

// ----- reading the table -------------------------------------------------------------------------

/// How long a program a table is read from may run: one that hangs (`agda --emacs-mode
/// locate` on a broken install) is stopped, and the method says so, rather than holding
/// the reading thread for good (spec/input/minibuffer.md, input methods).
pub const INPUT_METHOD_RUN_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Run `command` as `principal` and return what it printed, if it succeeded within
/// [`INPUT_METHOD_RUN_LIMIT`] and 16 MiB of output.
fn run_for_output(
    access: &ProcessAccess,
    command: &ProcessCommand,
    principal: &Principal,
) -> Result<Vec<u8>, String> {
    run_for_output_within(access, command, principal, INPUT_METHOD_RUN_LIMIT)
}

fn run_for_output_within(
    access: &ProcessAccess,
    command: &ProcessCommand,
    principal: &Principal,
    limit: std::time::Duration,
) -> Result<Vec<u8>, String> {
    access.output_within(command, principal, limit)
}

/// The content of a gzip file (RFC 1952): its header skipped, its deflate stream inflated.
fn gunzip(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() < 18 || bytes[0] != 0x1f || bytes[1] != 0x8b || bytes[2] != 8 {
        return None;
    }
    let flags = bytes[3];
    let mut at = 10;
    if flags & 0x04 != 0 {
        let extra = usize::from(*bytes.get(at)?) | usize::from(*bytes.get(at + 1)?) << 8;
        at += 2 + extra;
    }
    for flag in [0x08, 0x10] {
        if flags & flag != 0 {
            at += bytes.get(at..)?.iter().position(|b| *b == 0)? + 1;
        }
    }
    if flags & 0x02 != 0 {
        at += 2;
    }
    miniz_oxide::inflate::decompress_to_vec_with_limit(bytes.get(at..)?, 16 * 1024 * 1024).ok()
}

/// `/nix/store/...-emacs-<version>` directories that `bytes` (a wrapper script or binary)
/// names.
fn store_paths_in(bytes: &[u8]) -> Vec<PathBuf> {
    let needle = b"/nix/store/";
    let mut out: Vec<PathBuf> = Vec::new();
    let mut at = 0;
    while let Some(found) = bytes[at..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|i| at + i)
    {
        let end = bytes[found..]
            .iter()
            .position(|b| !(b.is_ascii_alphanumeric() || b"/._+-".contains(b)))
            .map_or(bytes.len(), |i| found + i);
        if let Ok(text) = std::str::from_utf8(&bytes[found..end]) {
            // The store directory itself: `/nix/store/<hash>-<name>`.
            let dir: String = text.split('/').take(4).collect::<Vec<_>>().join("/");
            if dir.contains("-emacs-") && !dir.contains("with-packages") {
                let path = PathBuf::from(dir);
                if !out.contains(&path) {
                    out.push(path);
                }
            }
        }
        at = end.max(found + 1);
    }
    out
}

/// The TeX input method's table of the Emacs installed here, if one is: found from the
/// `emacs` on `PATH` (following a nix wrapper to the Emacs it runs) or Emacs.app.
fn find_latin_ltx(files: &FileAccess) -> Option<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    let path = std::env::var_os("PATH").unwrap_or_default();
    for dir in std::env::split_paths(&path) {
        let exe = dir.join("emacs");
        let Ok(real) = files.canonicalize(&exe) else {
            continue;
        };
        if let Some(root) = real.parent().and_then(Path::parent) {
            roots.push(root.to_owned());
        }
        // A wrapper (nix's emacs-with-packages: a binary that runs `.emacs-wrapped`, a
        // script that runs the real Emacs) names the Emacs it runs.
        let mut wrappers = vec![real.clone()];
        if let Some(bin) = real.parent() {
            wrappers.push(bin.join(".emacs-wrapped"));
        }
        for wrapper in wrappers {
            if let Ok(bytes) = files.read(&wrapper, 8 * 1024 * 1024) {
                for root in store_paths_in(&bytes) {
                    if !roots.contains(&root) {
                        roots.push(root);
                    }
                }
            }
        }
        break;
    }
    roots.push(PathBuf::from("/Applications/Emacs.app/Contents/Resources"));
    for root in roots {
        let mut lisp_dirs = vec![root.join("lisp")];
        if let Ok(versions) = files.list(&root.join("share/emacs"), 64) {
            for version in versions {
                lisp_dirs.push(root.join("share/emacs").join(&version.name).join("lisp"));
            }
        }
        for lisp in lisp_dirs {
            for name in ["latin-ltx.el", "latin-ltx.el.gz"] {
                let file = lisp.join("leim/quail").join(name);
                if files.metadata(&file).is_ok() {
                    return Some(file);
                }
            }
        }
    }
    None
}

/// One method to read: its source, its parent and the package it runs as.
struct Job {
    method: InputMethod,
    parent: Option<InputMethod>,
    source: Box<dyn InputSource>,
    principal: Principal,
}

/// The cache file of `method`'s table in the cache directory: `agda-input.tsv`.
fn cache_file(dir: &Path, method: InputMethod) -> PathBuf {
    dir.join(format!("{}-input.tsv", method.name().to_lowercase()))
}

/// Read every job's table, a parent's before its children's: from the cache when it was
/// built from what the source's stamp (and its parent's) names, else built and cached.
fn load_tables(
    mut jobs: Vec<Job>,
    access: &ProcessAccess,
    files: &FileAccess,
    cache_dir: Option<&Path>,
) -> Loaded {
    let mut out: Loaded = Vec::new();
    // Each method's stamp and, once built, its pairs, for its children.
    let mut stamps: HashMap<InputMethod, String> = HashMap::new();
    let mut built: HashMap<InputMethod, Option<Vec<Pair>>> = HashMap::new();
    let mut origins: HashMap<InputMethod, String> = HashMap::new();
    for i in 0..jobs.len() {
        let method = jobs[i].method;
        let parent = jobs[i].parent;
        let mut load = InputLoad {
            processes: access,
            files,
            principal: jobs[i].principal.clone(),
            parent: None,
        };
        let stamp = match jobs[i].source.stamp(&load) {
            Ok(stamp) => stamp,
            Err(why) => {
                out.push((method, Err(why)));
                continue;
            }
        };
        let parent_stamp = parent.and_then(|p| stamps.get(&p).cloned());
        let full = match &parent_stamp {
            Some(p) => format!("{stamp} {p}"),
            None => stamp.clone(),
        };
        stamps.insert(method, full.clone());
        let file = cache_dir.map(|dir| cache_file(dir, method));
        let cached = file.as_ref().and_then(|file| {
            let bytes = files.read(file, 16 * 1024 * 1024).ok()?;
            table::read_cache(&String::from_utf8_lossy(&bytes), &full)
        });
        let origin = jobs[i].source.origin();
        if let Some(origin) = &origin {
            origins.insert(method, origin.clone());
        }
        let own = origin.unwrap_or_else(|| method.name().to_owned());
        let described = match parent.and_then(|p| origins.get(&p)) {
            Some(parent) => format!("{own} and {parent}"),
            None => own,
        };
        if let Some(table) = cached {
            out.push((method, Ok((table, format!("{described} (cached)")))));
            continue;
        }
        // The parent's pairs in its own order: built now if its table came from the cache.
        let parent_pairs: Option<(&'static str, Vec<Pair>)> = parent.and_then(|p| {
            let entry = built.entry(p).or_insert_with(|| {
                let job = jobs.iter_mut().find(|j| j.method == p)?;
                let load = InputLoad {
                    processes: access,
                    files,
                    principal: job.principal.clone(),
                    parent: None,
                };
                job.source.build(&load).ok()
            });
            entry.clone().map(|pairs| (p.name(), pairs))
        });
        load.parent = parent_pairs
            .as_ref()
            .map(|(n, pairs)| (*n, pairs.as_slice()));
        match jobs[i].source.build(&load) {
            Ok(pairs) => {
                let table = InputTable::from_pairs(pairs.iter().cloned());
                if let (Some(dir), Some(file)) = (cache_dir, &file) {
                    let _ = files.create_dir_all(dir);
                    let cache = table::write_cache(&full, &table);
                    let _ = files.write_private_here(file, cache.as_bytes());
                }
                built.insert(method, Some(pairs));
                if table.is_empty() {
                    out.push((method, Err(format!("No translations found in {described}"))));
                } else {
                    out.push((method, Ok((table, described))));
                }
            }
            Err(why) => out.push((method, Err(why))),
        }
    }
    out
}

/// The TeX method's source: latin-ltx.el of the Emacs installed here, with the rules it
/// computes from the machine's Unicode character names.
struct TexSource {
    path: Option<PathBuf>,
    names: Option<Vec<PathBuf>>,
}

impl InputSource for TexSource {
    fn stamp(&mut self, load: &InputLoad<'_>) -> Result<String, String> {
        let files = load.files();
        self.path = find_latin_ltx(files);
        let len = self
            .path
            .as_ref()
            .and_then(|p| files.metadata(p).ok())
            .map_or(0, |m| m.len);
        // The character names the computed rules are made from, and their sizes.
        self.names = self.path.as_ref().and_then(|_| names::locate(files));
        let names = self.names.as_ref().map_or_else(
            || "-".to_owned(),
            |source| {
                source
                    .iter()
                    .map(|p| {
                        let len = files.metadata(p).map_or(0, |m| m.len);
                        format!("{} {len}", p.display())
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            },
        );
        let path = self
            .path
            .as_ref()
            .map_or_else(|| "-".to_owned(), |p| p.display().to_string());
        Ok(format!("tex {path} {len} names {names}"))
    }

    fn origin(&self) -> Option<String> {
        self.path.as_ref().map(|p| p.display().to_string())
    }

    fn build(&mut self, load: &InputLoad<'_>) -> Result<Vec<Pair>, String> {
        let files = load.files();
        let tex = self
            .path
            .as_ref()
            .ok_or_else(|| "no Emacs's latin-ltx.el was found to read it from".to_owned())?;
        let text = if tex.extension().is_some_and(|e| e == "gz") {
            files
                .read(tex, 8 * 1024 * 1024)
                .ok()
                .and_then(|bytes| gunzip(&bytes))
        } else {
            files.read(tex, 8 * 1024 * 1024).ok()
        }
        .ok_or_else(|| format!("Cannot read {}", tex.display()))?;
        let names = self
            .names
            .as_ref()
            .and_then(|source| names::read(files, source));
        Ok(table::read_latin_ltx(
            &String::from_utf8_lossy(&text),
            names.as_ref(),
        ))
    }
}

/// The setting.
pub const DEFAULT_INPUT_METHOD: &str = "default-input-method";

/// The name must be a method's; the session keeps it.
fn apply_default_input_method(ed: &mut Editor, _: Option<BufferId>) -> Result<(), WireError> {
    if let Some(name) = ed.setting_str_in(DEFAULT_INPUT_METHOD, None) {
        if ed.input_method_named(&name).is_none() {
            return Err(WireError::new(
                BAD_INPUT,
                format!("No input method named {name}"),
            ));
        }
    }
    ed.note_session_change();
    Ok(())
}

pub(crate) fn install(ed: &mut Editor) {
    ed.define_input_method(
        InputMethodDef::new(
            "TeX",
            "\\",
            "latin-ltx.el of the installed Emacs, with the rules it computes from Unicode \
             names (\\to →, \\alpha α, _1 ₁)",
        )
        .source(Arc::new(|_| {
            Box::new(TexSource {
                path: None,
                names: None,
            })
        })),
    );
    ed.define_core_setting(
        crate::settings::spec(
            DEFAULT_INPUT_METHOD,
            crate::package::SettingKind::Str,
            Value::nil(),
            "The input method C-\\ turns on (TeX, or one a package defines: Agda), as Emacs's \
             default-input-method; unset for none. set-input-method sets it too, and the \
             session keeps it.",
        ),
        Some(apply_default_input_method),
    );
    use Effect::Local;
    ed.define_layer(INPUT_METHOD_LAYER, INPUT_METHOD_PRECEDENCE);
    ed.define_command(
        Command::new(
            "set-input-method",
            Local,
            "Read an input method's name with completion (TeX: latin-ltx.el's \\to →; those \
             packages define), turn it on in this buffer and make it the default that C-\\ \
             toggles (default-input-method). With an argument (from Lisp), the method of that \
             name.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-x RET C-\\")])
        .run(|ed, inv| match method_arg(ed, &inv.args)? {
            Some(method) => ed.input_method_set(inv.buffer, method),
            None => ed.input_method_read(inv.buffer),
        }),
    );
    ed.define_command(
        Command::new(
            TOGGLE_INPUT_METHOD,
            Local,
            "Turn the input method of this buffer off, or turn the default one on \
             (default-input-method; asking for it, as set-input-method does, when there is \
             none). With C-u, ask for the method to turn on. In a prompt it is the prompt's own, \
             which starts as the buffer's it was opened from. A package may turn its own on \
             (Agda's, in the buffer of an Agda file).",
            here!(),
        )
        .keys(&[
            (GLOBAL_LAYER, "C-\\"),
            (crate::terminal::TERMINAL_INSERT_LAYER, "C-\\"),
            (crate::web::WEB_INSERT_LAYER, "C-\\"),
        ])
        .run(|ed, inv| {
            if inv.prefix_arg.is_some() {
                return ed.input_method_read(inv.buffer);
            }
            if let Some(method) = ed.input_method_of(inv.buffer) {
                ed.deactivate_input_method(inv.buffer);
                ed.set_message(format!("{} input method off", method.name()));
                return Ok(());
            }
            // In a prompt with no default: the method of the buffer it was opened from
            // (a prompt cannot open another to ask).
            let origin = ed
                .minibuffer()
                .filter(|m| m.buffer() == inv.buffer)
                .and_then(|m| ed.input_method_of(m.origin()));
            match ed.default_input_method().or(origin) {
                Some(method) => {
                    ed.input_method_may_type(inv.buffer)?;
                    ed.activate_input_method(inv.buffer, method)?;
                    ed.input_method_say(method);
                    Ok(())
                }
                None => ed.input_method_read(inv.buffer),
            }
        }),
    );
    ed.define_command(
        Command::new(
            "set-default-input-method",
            Local,
            "Set the input method C-\\ turns on (Emacs's default-input-method): \
             (run-command \"set-default-input-method\" \"TeX\") in an init file, \"none\" for \
             none. Without an argument, say which it is. set-input-method sets it too, and the \
             session keeps it.",
            here!(),
        )
        .run(|ed, inv| {
            let none = match inv.args.first() {
                Some(Value::Str(s)) => {
                    let s = s.trim();
                    s.is_empty() || s.eq_ignore_ascii_case("none") || s == "nil"
                }
                Some(value) => value.is_nil() || matches!(value, Value::Bool(false)),
                None => {
                    let text = match ed.default_input_method() {
                        Some(m) => format!(
                            "Default input method: {} ({})",
                            m.name(),
                            ed.input_method_title(m)
                        ),
                        None => "No default input method".to_owned(),
                    };
                    ed.set_message(text);
                    return Ok(());
                }
            };
            let method = if none {
                None
            } else {
                method_arg(ed, &inv.args)?
            };
            ed.set_default_input_method(method);
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "input-method-next-translation",
            Local,
            "Select the next translation of the keys being typed through the input method.",
            here!(),
        )
        .keys(&[(INPUT_METHOD_LAYER, "C-f"), (INPUT_METHOD_LAYER, "<right>")])
        .run(|ed, _| ed.input_select(1)),
    );
    ed.define_command(
        Command::new(
            "input-method-previous-translation",
            Local,
            "Select the previous translation of the keys being typed through the input method.",
            here!(),
        )
        .keys(&[(INPUT_METHOD_LAYER, "C-b"), (INPUT_METHOD_LAYER, "<left>")])
        .run(|ed, _| ed.input_select(-1)),
    );
}

/// The Unicode name of a translation that is one character, in lower case as the popup
/// shows it beside the translation (`greek small letter lamda`).
fn single_char_name(translation: &str) -> Option<String> {
    let mut chars = translation.chars();
    let c = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    crate::unicode::char_name(c).map(|name| name.to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A program a table is read from that hangs is stopped at the limit, and says so.
    // spec: packages/agda#R21
    #[test]
    fn a_program_that_hangs_is_stopped_at_the_limit() {
        let processes = Arc::new(crate::process::MemProcesses::new());
        processes.program("agda", |_| crate::process::FakeRun::prints("").held());
        let access = ProcessAccess::new(processes.clone());
        access.grants().allow_core("agda-test", "agda");
        let error = run_for_output_within(
            &access,
            &ProcessCommand::new("agda").args(["--emacs-mode", "locate"]),
            &Principal::Core("agda-test"),
            std::time::Duration::from_millis(50),
        )
        .unwrap_err();
        assert_eq!(
            error,
            "agda --emacs-mode locate took longer than 0 s and was stopped"
        );
        assert_eq!(processes.kills(), 1);
    }

    #[test]
    fn a_nix_wrapper_names_the_emacs_it_runs() {
        let wrapper = b"#!/bin/sh\nexec /nix/store/abc123-emacs-30.2/bin/emacs \
            --load /nix/store/def456-emacs-with-packages-30.2/site.el \"$@\"\n\0\x01";
        assert_eq!(
            store_paths_in(wrapper),
            vec![PathBuf::from("/nix/store/abc123-emacs-30.2")]
        );
    }

    #[test]
    fn methods_are_named_as_emacs_names_them() {
        let mut ed = Editor::new();
        assert_eq!(ed.input_method_named(" tex "), Some(InputMethod::TEX));
        assert_eq!(ed.input_method_named("latin-1"), None);
        assert_eq!(ed.input_method_title(InputMethod::TEX), "\\");
        let mine = ed.define_input_method(InputMethodDef::new("Mine", "M", "Mine."));
        assert_eq!(ed.input_method_named("mine"), Some(mine));
        assert_eq!(ed.input_methods(), [InputMethod::TEX, mine]);
    }

    /// A source of a test's: a fixed stamp, its own pairs, then its parent's with `!`
    /// before each key; it counts its builds.
    struct Counted {
        own: Vec<Pair>,
        builds: Arc<Mutex<usize>>,
    }

    impl InputSource for Counted {
        fn stamp(&mut self, _: &InputLoad<'_>) -> Result<String, String> {
            Ok(format!("{} pairs", self.own.len()))
        }

        fn origin(&self) -> Option<String> {
            Some(format!("{} pairs", self.own.len()))
        }

        fn build(&mut self, load: &InputLoad<'_>) -> Result<Vec<Pair>, String> {
            *self.builds.lock().unwrap() += 1;
            let mut out = self.own.clone();
            if let Some((_, parent)) = load.parent_pairs() {
                out.extend(parent.iter().map(|(k, t)| (format!("!{k}"), t.clone())));
            }
            Ok(out)
        }
    }

    /// The tables are read a parent before its child, the child given the parent's pairs,
    /// and cached: read again, nothing is built (decision 0152).
    #[test]
    // spec: core/session#R29, core/session#R32
    fn a_child_takes_its_parents_pairs_and_the_tables_are_cached() {
        let fs = Arc::new(crate::fs::MemFs::new());
        let files = FileAccess::new(fs.clone());
        let access = ProcessAccess::new(Arc::new(crate::process::MemProcesses::new()));
        let parent = Arc::new(Mutex::new(0));
        let child = Arc::new(Mutex::new(0));
        let jobs = || {
            vec![
                Job {
                    method: InputMethod::new("Child"),
                    parent: Some(InputMethod::new("Parent")),
                    source: Box::new(Counted {
                        own: vec![("c".into(), vec!["C".into()])],
                        builds: child.clone(),
                    }),
                    principal: Principal::Core("child"),
                },
                Job {
                    method: InputMethod::new("Parent"),
                    parent: None,
                    source: Box::new(Counted {
                        own: vec![("p".into(), vec!["P".into()])],
                        builds: parent.clone(),
                    }),
                    principal: Principal::Core("parent"),
                },
            ]
        };
        let mut sorted = jobs();
        sorted.sort_by_key(|job| job.parent.is_some());
        let cache = Path::new("/cache");
        let loaded = load_tables(sorted, &access, &files, Some(cache));
        let table = |loaded: &Loaded, name: &str| {
            loaded
                .iter()
                .find(|(m, _)| m.name() == name)
                .and_then(|(_, r)| r.as_ref().ok())
                .cloned()
                .unwrap()
        };
        let (child_table, source) = table(&loaded, "Child");
        assert_eq!(child_table.lookup("c").unwrap().translations, ["C"]);
        assert_eq!(child_table.lookup("!p").unwrap().translations, ["P"]);
        assert_eq!(source, "1 pairs and 1 pairs");
        assert_eq!((*parent.lock().unwrap(), *child.lock().unwrap()), (1, 1));
        assert!(files.metadata(&cache.join("child-input.tsv")).is_ok());
        assert_eq!(
            fs.mode(cache.join("child-input.tsv")),
            Some(0o600),
            "the owner's alone"
        );
        // Again: both from the cache, nothing built.
        let mut sorted = jobs();
        sorted.sort_by_key(|job| job.parent.is_some());
        let again = load_tables(sorted, &access, &files, Some(cache));
        assert_eq!(table(&again, "Child").0.pairs(), child_table.pairs());
        assert!(table(&again, "Child").1.ends_with("(cached)"));
        assert_eq!((*parent.lock().unwrap(), *child.lock().unwrap()), (1, 1));
    }
}
