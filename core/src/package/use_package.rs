//! `use-package`: Lisp packages fetched from git, pinned, locked, trusted by their content
//! and loaded lazily (decision 0065).
//!
//! The owner's init declares each package with `(use-package NAME ...)`, which the control
//! Lisp sends here as the native command `use-package-declare`. A declaration without
//! `#:source` names a package edom has already (a native one, or a Lisp package loaded some
//! other way): it enables it if it is off (a package off by default, decision 0128),
//! disables it with `#:disabled #t`, and its `#:custom` settings are `setopt`s, so one form
//! serves for every package. A declaration with `#:source` is a package of the
//! store ([`super::store`]):
//!
//! 1. **Fetched** once the init files have loaded, on a worker thread, into the store at
//!    the commit the lock file records for the same source and pin, or else at the pin
//!    resolved anew; its content hash must be the lock's. A run without a store fetches
//!    nothing and says so.
//! 2. **Trusted** before anything of it runs: trust is the grant [`GrantKind::Code`] of its
//!    content hash, kept in the sealed grants file like every grant, asked in an owner-only
//!    question that names the package, its source, its commit and hash, and the grants it
//!    asks for. Another hash (an update) is another grant, so it is asked again.
//! 3. **Loaded** by the runtime as a guarded package named NAME (protocol 12's
//!    `load-package`), which checks every file it reads against the digests sent. With
//!    `#:commands`, `#:modes` or `#:hook` it is loaded at the first use of one of them: stub
//!    commands stand in for the commands and modes, and the first run of a hook counts; the
//!    command or the event is run or sent again once the package has loaded. Without
//!    triggers it is loaded at once.
//! 4. **Held** to its `#:grants`: a kind of grant it did not declare is refused without a
//!    question ([`crate::grants::Grants::set_declared`]); grants it names exactly are given
//!    with the trust.
//!
//! Disabling a package sets its commands (stubs too), keys, settings and hooks aside, as for
//! any Lisp package (decision 0050); `package-delete` removes them and its files, lock entry
//! and grants.
//!
//! Decisions 0080 to 0084 added Emacs's other keywords and what a package manager needs
//! besides:
//!
//! - **`#:bind`** (`:bind`, `:bind*`, `:map`): keys bound at the declaration to the
//!   package's commands, which are stubs until it loads, so a key loads it. A key in a layer
//!   that does not exist yet (a mode's, which the package defines) is bound once it loads.
//! - **`#:hook`** pairs (`(HOOK . FN)`, `((H1 H2) . FN)`): the hook runs the package's
//!   command FN, a mode turned on, loading the package first.
//! - **`#:after`**: a package that would load at once waits for others (`(:all ...)`,
//!   `(:any ...)`) to have loaded.
//! - **`#:load-path`**: a local directory, read as it is, trusted by its content hash.
//! - **Dependencies**: a package's `define-package #:depends`, read as text before anything
//!   of it runs, names the packages it needs, with versions and sources; they are fetched,
//!   trusted in one question with it, loaded before it, and cycles are refused.
//! - **Fetches** are held to `package-fetch-timeout`, tell their steps in the echo area, and
//!   a failed update leaves the package as it was.
//! - **A late call**: a command whose package loaded after the owner went on to another
//!   command is not run late; the echo area says to run it again.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use edom_protocol::{BufferId, Effect, Value, WireError};

use super::lisp::LispManifest;
use super::powers::Power;
use super::store::{self, Content, FetchJob, Fetched, Locked, Manifest, Source};
use super::PackageKind;
use crate::command::{Command, CommandSpec, DefinedCommand, Handler, Invocation};
use crate::editor::Editor;
use crate::grants::{Grant, GrantKind};
use crate::here;
use crate::minibuffer::{AfterPrompt, Candidate, Prompt, BAD_INPUT};

/// Error kind of a `use-package` declaration or a package of the store that cannot be had.
pub const USE_PACKAGE_ERROR: &str = "use-package-error";

/// The layer `#:bind*` binds in (bind-key's `override-global-map`): above the modes' and
/// the buffers' layers, below evil's states, enabled everywhere.
pub const OVERRIDE_GLOBAL_LAYER: &str = "override-global-map";
/// Its precedence.
pub const OVERRIDE_GLOBAL_PRECEDENCE: i32 = 150;

/// The setting that bounds each run of git a fetch makes, in seconds.
pub const FETCH_TIMEOUT: &str = "package-fetch-timeout";
/// Its default.
pub const DEFAULT_FETCH_TIMEOUT: i64 = 120;

/// The setting that says where Elisp libraries a `Package-Requires:` names come from, as
/// `(NAME SOURCE [PIN])` (decision 0104): straight.el's recipes, written as `#:source`.
pub const PACKAGE_RECIPES: &str = "package-recipes";

/// The features elisp-lite provides itself: a `Package-Requires:` naming one needs nothing
/// fetched. Checked against elisp-lite by `lisp/elisp-lite/tests/builtin-features-test.rkt`.
const ELISP_BUILTIN_FEATURES: &str = include_str!("../../../lisp/elisp-lite/builtin-features.txt");

/// Whether elisp-lite has the feature `name` built in.
pub fn elisp_builtin(name: &str) -> bool {
    ELISP_BUILTIN_FEATURES
        .lines()
        .map(str::trim)
        .any(|line| !line.starts_with('#') && line == name)
}

/// `#:after`: what must have loaded first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum After {
    Package(String),
    /// `(:all ...)`, and a plain list.
    All(Vec<After>),
    /// `(:any ...)`.
    Any(Vec<After>),
}

impl After {
    fn names(&self, out: &mut Vec<String>) {
        match self {
            After::Package(n) => out.push(n.clone()),
            After::All(xs) | After::Any(xs) => xs.iter().for_each(|x| x.names(out)),
        }
    }

    /// As use-package writes it: `bar`, `(:all bar baz)`, `(:any bar baz)`.
    pub fn describe(&self) -> String {
        let list = |word: &str, xs: &[After]| {
            let inner: Vec<String> = xs.iter().map(After::describe).collect();
            format!("({word} {})", inner.join(" "))
        };
        match self {
            After::Package(n) => n.clone(),
            After::All(xs) => list(":all", xs),
            After::Any(xs) => list(":any", xs),
        }
    }
}

/// A key `#:bind` or `#:bind-keymap` binds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bind {
    /// The layer: `global`, a mode's, or [`OVERRIDE_GLOBAL_LAYER`] for `#:bind*`.
    pub layer: String,
    /// The key, or a remapping (`"<remap> <kill-line>"`, decision 0100).
    pub key: String,
    /// The command, or for a keymap the layer the key is bound to.
    pub command: String,
    pub target: BindTarget,
}

/// What a [`Bind`] binds its key to (decision 0100).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum BindTarget {
    /// A command of the package (`#:bind`): a stub until it loads.
    #[default]
    Command,
    /// A keymap the package makes (`#:bind-keymap`): typing the key loads the package,
    /// and the keys are read again in the keymap once it has.
    Keymap,
    /// A prefix map the declaration makes (bind-key's `:prefix-map`, `:prefix`), with the
    /// which-key name `:menu-name` gives it; the declaration's keys after it bind in it.
    PrefixMap(Option<String>),
}

/// A grant a declaration asks for (`#:grants`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum DeclaredGrant {
    /// It may ask for grants of this kind (`network`, `processes`, `files`): the owner is
    /// asked when it wants one, as for any Lisp package.
    Ask(GrantKind),
    /// It is given this one with the owner's trust (`(process "git")`).
    Exact(GrantKind, String),
}

impl DeclaredGrant {
    fn kind(&self) -> GrantKind {
        match self {
            DeclaredGrant::Ask(kind) | DeclaredGrant::Exact(kind, _) => *kind,
        }
    }

    /// As `#:grants` writes it: `network`, `(process "git")`.
    pub fn written(&self) -> String {
        match self {
            DeclaredGrant::Ask(kind) => grant_word(*kind).to_owned(),
            DeclaredGrant::Exact(kind, target) => Power::Grant(*kind, target.clone()).written(),
        }
    }

    /// For questions and `list-packages`: "run git (git can run any program as you)",
    /// "ask to reach the network". A program says what it can do (grants-trust R56).
    pub fn describe(&self) -> String {
        match self {
            DeclaredGrant::Exact(GrantKind::Process, target) => format!(
                "{} ({})",
                GrantKind::Process.wants(target),
                crate::grants::program_note(target).trim_end_matches('.')
            ),
            DeclaredGrant::Exact(kind, target) => kind.wants(target),
            DeclaredGrant::Ask(GrantKind::Process) => "ask to run programs".to_owned(),
            DeclaredGrant::Ask(GrantKind::Net) => "ask to reach the network".to_owned(),
            DeclaredGrant::Ask(GrantKind::File) => "ask to use files".to_owned(),
            DeclaredGrant::Ask(GrantKind::Code) => "run code".to_owned(),
            DeclaredGrant::Ask(GrantKind::Command) => "ask to run external commands".to_owned(),
            DeclaredGrant::Ask(GrantKind::Page) => "ask to read web pages".to_owned(),
            DeclaredGrant::Ask(GrantKind::Function) => {
                "ask to call other packages' functions".to_owned()
            }
            DeclaredGrant::Ask(GrantKind::Advise) => {
                "ask to advise other packages' commands and functions".to_owned()
            }
            DeclaredGrant::Ask(GrantKind::Hook) => "ask to hear other packages' hooks".to_owned(),
            DeclaredGrant::Ask(GrantKind::Service) => "ask to answer edom's services".to_owned(),
        }
    }
}

/// The word `#:grants` names a kind with.
pub fn grant_word(kind: GrantKind) -> &'static str {
    match kind {
        GrantKind::Process => "processes",
        GrantKind::Net => "network",
        GrantKind::File => "files",
        GrantKind::Code => "code",
        GrantKind::Command => "commands",
        GrantKind::Page => "pages",
        GrantKind::Function => "functions",
        GrantKind::Advise => "advice",
        GrantKind::Hook => "hooks",
        GrantKind::Service => "services",
    }
}

/// One `(use-package NAME ...)`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Declaration {
    pub name: String,
    /// `#:source`; `None` for a package edom has already.
    pub source: Option<String>,
    /// `#:pin`: a tag, a branch or a commit; the default branch without one.
    pub pin: Option<String>,
    /// `#:main`: the file to load.
    pub main: Option<String>,
    pub grants: Vec<DeclaredGrant>,
    /// `#:commands`, `#:modes`, `#:hook`: what loads it.
    pub commands: Vec<String>,
    pub modes: Vec<String>,
    pub hooks: Vec<String>,
    /// `#:hook` pairs: the hook, and the package's command it runs (a mode, turned on).
    pub hook_fns: Vec<(String, String)>,
    /// `#:bind`: keys bound to its commands.
    pub binds: Vec<Bind>,
    /// `#:after`.
    pub after: Option<After>,
    /// `#:load-path`: a local directory, in place of `#:source`.
    pub load_path: Option<String>,
    pub disabled: bool,
    /// `FILE:LINE` of the form.
    pub at: Option<String>,
    /// `#:demand #t`: loaded at once, whatever would load it later.
    pub demand: bool,
    /// `#:defer #t`: loaded only by what `#:commands`, `#:hook` or `#:bind` names.
    pub defer: bool,
}

impl Declaration {
    /// Whether the package waits for its first use: with `#:defer`, or with something to
    /// load it later and no `#:demand`, as use-package decides.
    pub fn lazy(&self) -> bool {
        if self.demand {
            return false;
        }
        self.defer
            || !(self.commands.is_empty()
                && self.modes.is_empty()
                && self.hooks.is_empty()
                && self.hook_fns.is_empty()
                && self.binds.is_empty())
    }

    /// The commands that load it: `#:commands`, `#:modes`, those `#:bind` binds and those
    /// `#:hook` runs, each once.
    fn triggers(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let all = self
            .commands
            .iter()
            .chain(&self.modes)
            .chain(
                self.binds
                    .iter()
                    .filter(|b| b.target == BindTarget::Command)
                    .map(|b| &b.command),
            )
            .chain(self.hook_fns.iter().map(|(_, f)| f));
        for c in all {
            if !out.contains(c) {
                out.push(c.clone());
            }
        }
        out
    }

    /// Whether it is fetched or read (`#:source`, `#:load-path`), rather than edom's own.
    fn of_store(&self) -> bool {
        self.source.is_some() || self.load_path.is_some()
    }
}

/// Where a declared package of the store is.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Phase {
    /// Declared; nothing asked of the store yet.
    Waiting,
    Fetching,
    /// Its checkout is here and checked ([`UsePackages::installed`]).
    Ready,
    Failed(String),
    /// Deleted by `package-delete`: not fetched again until `package-install` or
    /// `reload-init`.
    Deleted,
}

/// Whether the runtime has loaded a package of the store.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Load {
    No,
    Loading,
    Loaded,
    Failed(String),
}

/// A checkout of the store, checked this run.
#[derive(Debug, Clone)]
struct Installed {
    commit: String,
    dir: PathBuf,
    content: Content,
    /// What its main file says of it, or why it could not be read.
    manifest: Result<Manifest, String>,
}

/// A command run before its package had loaded, to run once it has, or one a hook runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LazyCall {
    pub command: String,
    pub args: Vec<Value>,
    pub prefix_arg: Option<i64>,
    /// The buffer to run it in (a hook's); the current one if `None`.
    pub buffer: Option<BufferId>,
    /// The owner's command count when they ran it; `None` for a hook's call, which always
    /// runs.
    pub serial: Option<u64>,
    /// The principal that ran the stub, read again (a guarded package, remote control,
    /// the owner's key no longer typed now): the real command runs for it
    /// (spec/security/principals.md#R49, R76).
    pub principal: crate::principal::Principal,
    /// The other principals of the chain the stub ran in: the real command is held to
    /// them too (R88).
    pub chain: Vec<String>,
}

struct Declared {
    decl: Declaration,
    source: Source,
    /// `#:load-path`: its directory, read as it is.
    local: Option<PathBuf>,
    /// The owner's init declared it; otherwise it is only a dependency of `needed_by`.
    owner: bool,
    /// The declared packages that need it.
    needed_by: BTreeSet<String>,
    phase: Phase,
    load: Load,
    /// Why it cannot load: a dependency missing, failed, too old, or a cycle.
    blocked: Option<String>,
    /// The last update or rollback failed: it stays at what it had.
    update_failed: Option<String>,
    /// Calls of its stubs, and events of its hooks, waiting for it to load.
    calls: Vec<LazyCall>,
    events: Vec<(String, Vec<Value>)>,
    /// `#:bind` keys in layers that come with it, bound once it has loaded.
    pending_binds: Vec<Bind>,
    /// A trigger fired: load it when it can be.
    wanted: bool,
    /// Its source is what another package's manifest named, not the owner (SEC-0095): it
    /// is fetched without ssh and without the owner's git configuration.
    from_manifest: bool,
}

/// At most this many dependencies in one package's manifest (SEC-0095).
const MAX_DEPENDENCIES: usize = 32;

/// At most this many packages between one the owner declared and a dependency fetched
/// for it (SEC-0095).
const MAX_DEPENDENCY_DEPTH: usize = 8;

/// What a fetch was for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JobKind {
    /// To have the package: at the lock's commit, or at its pin when the lock has none.
    Ensure,
    /// `package-install`: as `Ensure`, with the checkout made again.
    Install,
    /// `package-update`: the pin resolved anew.
    Update,
    /// `package-rollback`: the commit before the last update.
    Rollback,
}

type JobResults = Arc<Mutex<Vec<(String, JobKind, Result<Fetched, String>)>>>;
/// Each running fetch's step, by package, as its thread told it.
type JobProgress = Arc<Mutex<BTreeMap<String, String>>>;

/// Where a package's dependencies are.
enum Closure {
    /// Some are still being fetched.
    Pending,
    /// One is missing, failed, too old, or they form a cycle.
    Blocked(String),
    /// All here: load them in this order, the package last.
    Ready(Vec<String>),
}

/// A package for the runtime to load (protocol 12's `load-package`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageLoad {
    pub name: String,
    pub dir: String,
    pub main: String,
    pub files: Vec<(String, String)>,
    /// The network and file grants it holds now, as `(kind target)`.
    pub grants: Vec<(String, String)>,
    /// The program that is its runtime, for a package in another language (decision
    /// 0193): it runs in a sandboxed runtime of its own, that program, never in a Lisp one.
    pub runtime: Option<store::ProgramRuntime>,
}

/// What `list-packages` says of a package of the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedInfo {
    /// `#:source` as written.
    pub source: String,
    pub pin: Option<String>,
    pub commit: Option<String>,
    pub content: Option<String>,
    /// `trusted`, `trusted until edom quits`, `not trusted (package-trust)`, or `not fetched`.
    pub trust: String,
    /// What it asks for, described.
    pub grants: Vec<String>,
    /// Its commands, modes and hooks that load it.
    pub triggers: Vec<String>,
    /// `loaded`, `not loaded`, `loading`, `fetching`, `failed: ...`.
    pub state: String,
    /// The packages of the store it needs, and those that need it.
    pub needs: Vec<String>,
    pub needed_by: Vec<String>,
    /// `#:after`, as written.
    pub after: Option<String>,
}

/// The editor's `use-package` state.
#[derive(Default)]
pub(crate) struct UsePackages {
    store: Option<PathBuf>,
    locks: BTreeMap<String, Locked>,
    /// The names a lock a newer edom wrote lists, when the store's lock is one: it is not
    /// rewritten and they are not fetched (spec/packages-system/packages.md#R113).
    newer_lock: Option<BTreeSet<String>>,
    /// Packages of the store the init declared, by name.
    declared: BTreeMap<String, Declared>,
    /// Declarations without a source.
    builtin: BTreeMap<String, Declaration>,
    /// Packages a declaration disabled (`#:disabled #t`): enabled again once no
    /// declaration disables them.
    disabled_by_declaration: BTreeSet<String>,
    /// The same, as the previous init files left it (`reload-init`).
    disabled_before: BTreeSet<String>,
    /// Native packages off when declared that a declaration enabled (decision 0128):
    /// disabled again once no declaration names them.
    enabled_by_declaration: BTreeSet<String>,
    /// The same, as the previous init files left it (`reload-init`).
    enabled_before: BTreeSet<String>,
    /// Stubs left by the previous init files, removed at `ready` unless declared again.
    stubs_before: BTreeSet<String>,
    installed: BTreeMap<String, Installed>,
    /// The init files have loaded: declarations act at once.
    init_done: bool,
    /// Stub command name -> its package.
    stubs: BTreeMap<String, String>,
    loads: Vec<PackageLoad>,
    calls_ready: Vec<LazyCall>,
    /// Packages whose trust waits to be asked.
    asks: Vec<String>,
    /// `(name, content)` the owner declined this session.
    declined: BTreeSet<(String, String)>,
    /// Packages not trusted yet whose manifests name dependencies to fetch: the owner is
    /// asked before anything is fetched for them (SEC-0095).
    fetch_asks: Vec<String>,
    /// `(name, content)` whose dependencies the owner let be fetched, or would not.
    fetch_allowed: BTreeSet<(String, String)>,
    fetch_declined: BTreeSet<(String, String)>,
    jobs: JobResults,
    running: usize,
    progress: JobProgress,
    /// The step last shown for each fetch.
    progress_shown: BTreeMap<String, String>,
    /// Commands the owner ran outside the minibuffer: a stub's call runs late only if
    /// none ran since.
    commands_seen: u64,
}

fn error(message: impl Into<String>) -> WireError {
    WireError::new(USE_PACKAGE_ERROR, message)
}

fn bad(message: impl Into<String>) -> WireError {
    WireError::new(BAD_INPUT, message)
}

fn short(commit: &str) -> &str {
    &commit[..commit.len().min(12)]
}

fn string_arg(args: &[Value], i: usize) -> Option<String> {
    match args.get(i) {
        Some(Value::Str(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

fn strings_arg(args: &[Value], i: usize, what: &str) -> Result<Vec<String>, WireError> {
    match args.get(i) {
        None => Ok(Vec::new()),
        Some(v) if v.is_nil() => Ok(Vec::new()),
        Some(Value::List(items)) => items
            .iter()
            .map(|v| match v {
                Value::Str(s) if !s.is_empty() && !s.contains(char::is_whitespace) => Ok(s.clone()),
                other => Err(bad(format!("{what} takes names, not {other:?}"))),
            })
            .collect(),
        Some(other) => Err(bad(format!("{what} takes a list of names, not {other:?}"))),
    }
}

/// Read one `#:grants` entry: a word, or `(kind target)`, as a power is written
/// ([`Power::parse`]); a file grant reads and writes.
fn parse_grant(value: &Value, home: Option<&Path>) -> Result<DeclaredGrant, String> {
    Power::parse(value, home)
        .map_err(|why| why.replacen("a power is", "#:grants takes", 1))?
        .declared()
}

impl Editor {
    // ----- the store ----------------------------------------------------------------------

    /// Keep the packages `use-package` fetches in `dir` (`None`: fetch nothing), and read
    /// its lock file. The app's is `~/Library/Application Support/edom/packages`; never a
    /// directory of the owner's configuration.
    pub fn set_package_store(&mut self, dir: Option<PathBuf>) -> Result<(), WireError> {
        let state = &mut self.use_packages;
        state.locks.clear();
        state.installed.clear();
        state.store = None;
        state.newer_lock = None;
        let mut newer = false;
        if let Some(dir) = dir {
            std::fs::create_dir_all(&dir)
                .map_err(|e| error(format!("package store {}: {e}", dir.display())))?;
            let lock = dir.join(store::LOCK_FILE);
            if let Ok(text) = std::fs::read_to_string(&lock) {
                if store::lock_version(&text) > store::LOCK_VERSION {
                    state.newer_lock = Some(store::lock_names(&text));
                    newer = true;
                } else {
                    state.locks = store::parse_lock(&text);
                }
            }
            state.store = Some(dir);
        }
        if newer {
            self.set_message(
                "packages.lock was written by a newer edom; it is left as it is and its \
                 packages are not fetched",
            );
        }
        // Declarations that came before the store fetch now.
        if self.use_packages.init_done {
            let names: Vec<String> = self.use_packages.declared.keys().cloned().collect();
            for name in names {
                self.use_package_ensure(&name);
            }
        }
        Ok(())
    }

    /// The directory packages are fetched into, if this run has one.
    pub fn package_store(&self) -> Option<&Path> {
        self.use_packages.store.as_deref()
    }

    fn write_lock(&mut self) {
        let Some(dir) = self.use_packages.store.clone() else {
            return;
        };
        // A newer edom's lock is never written over (R113).
        if self.use_packages.newer_lock.is_some() {
            return;
        }
        let text = store::lock_text(&self.use_packages.locks);
        if let Err(why) = store::write_whole(&dir.join(store::LOCK_FILE), &text) {
            self.set_message(format!("packages.lock was not written: {why}"));
        }
    }

    // ----- declarations -------------------------------------------------------------------

    /// Take a `use-package` declaration (the native command `use-package-declare`). In an
    /// init file it acts once the init files have loaded; later, at once.
    pub fn use_package(&mut self, decl: Declaration) -> Result<(), WireError> {
        self.declare_use_package(decl, None)
    }

    /// The declaration `decl`, by the owner (`needed_by` `None`) or for a package's
    /// dependency (`Some(dependent)`).
    fn declare_use_package(
        &mut self,
        decl: Declaration,
        needed_by: Option<&str>,
    ) -> Result<(), WireError> {
        let mut decl = decl;
        // A native package's former name configures it (decision 0182); a declaration
        // that says where to fetch a package names that package.
        if !decl.of_store() {
            decl.name = self.package_current_name(&decl.name);
        }
        let name = decl.name.clone();
        let what = format!("use-package {name}");
        if !decl.of_store() {
            for (given, flag) in [
                (decl.pin.is_some(), "#:pin"),
                (decl.main.is_some(), "#:main"),
                (!decl.grants.is_empty(), "#:grants"),
                (
                    !(decl.commands.is_empty() && decl.modes.is_empty() && decl.hooks.is_empty()),
                    "#:commands, #:modes and a #:hook without a function",
                ),
                (decl.after.is_some(), "#:after"),
            ] {
                if given {
                    return Err(bad(format!(
                        "{what}: {flag} is for a package fetched from a #:source or read from a #:load-path"
                    )));
                }
            }
            return self.use_builtin_package(decl);
        }
        if decl.source.is_some() && decl.load_path.is_some() {
            return Err(bad(format!(
                "{what}: #:source and #:load-path both say where it is: give one"
            )));
        }
        if decl.load_path.is_some() && decl.pin.is_some() {
            return Err(bad(format!(
                "{what}: #:pin is for a #:source; a #:load-path is used as it is"
            )));
        }
        if !store::valid_name(&name) {
            return Err(bad(format!(
                "{what}: a fetched package's name is letters, digits, -, _ and + (no dots)"
            )));
        }
        // APFS finds `STORE/Dash` and `STORE/dash` as one directory: two names that differ
        // only in case are refused before anything is fetched or removed
        // (spec/packages-system/packages.md#R112).
        let other = self
            .use_packages
            .declared
            .keys()
            .chain(self.use_packages.locks.keys())
            .chain(self.use_packages.installed.keys())
            .find(|other| **other != name && other.eq_ignore_ascii_case(&name))
            .cloned();
        if let Some(other) = other {
            return Err(bad(format!(
                "{name} and {other} differ only in case; edom's store cannot hold both"
            )));
        }
        if self.is_native_package(&name) {
            return Err(bad(format!(
                "{what}: {name} is built into edom: drop #:source to configure it"
            )));
        }
        if let Some(pin) = &decl.pin {
            if !store::valid_pin(pin) {
                return Err(bad(format!(
                    "{what}: #:pin {pin:?} is not a tag, branch or commit"
                )));
            }
        }
        if let Some(main) = &decl.main {
            if main.starts_with('/') || main.split('/').any(|p| p == ".." || p.is_empty()) {
                return Err(bad(format!(
                    "{what}: #:main {main:?} is not a file in the package"
                )));
            }
        }
        let home = self.broker.files().home_dir();
        let (source, local) = match (&decl.source, &decl.load_path) {
            (Some(written), _) => (
                store::parse_source(written, home.as_deref())
                    .map_err(|why| bad(format!("{what}: {why}")))?,
                None,
            ),
            (None, Some(path)) => {
                let dir = match (path.strip_prefix("~/"), home.as_deref()) {
                    (Some(rest), Some(home)) => home.join(rest),
                    _ => PathBuf::from(path),
                };
                if !dir.is_absolute() {
                    return Err(bad(format!(
                        "{what}: #:load-path {path:?} is not an absolute directory (or ~/...)"
                    )));
                }
                (
                    Source {
                        written: path.clone(),
                        url: dir.to_string_lossy().into_owned(),
                    },
                    Some(dir),
                )
            }
            (None, None) => unreachable!("of_store"),
        };
        for command in decl.triggers() {
            let theirs = self
                .use_packages
                .stubs
                .get(&command)
                .is_some_and(|p| *p == name);
            let other = self
                .commands
                .get(&command)
                .is_some_and(|c| c.package.as_deref() != Some(name.as_str()));
            if other && !theirs {
                return Err(bad(format!(
                    "{what}: {command} is a command of edom's or of another package"
                )));
            }
        }
        self.check_hooks(&what, &decl)?;
        for after in decl.after.iter().flat_map(|a| {
            let mut names = Vec::new();
            a.names(&mut names);
            names
        }) {
            if after == name {
                return Err(bad(format!("{what}: #:after names {name} itself")));
            }
        }
        let binds = self.check_binds(&what, &decl.binds)?;
        if let Some(other) = self.packages.lisp.get(&name) {
            if other.manifest.source != name {
                return Err(error(format!(
                    "{what}: a Lisp package {name} is loaded already, from {}",
                    other.manifest.source
                )));
            }
        }
        // The kinds of grant it may have, from now on: its `#:grants`, or, once its
        // manifest is read, what that asks for (decision 0187).
        let kinds: BTreeSet<GrantKind> = decl.grants.iter().map(DeclaredGrant::kind).collect();
        self.grants().set_declared(&name, Some(kinds));
        let refresh_kinds = self.use_packages.installed.contains_key(&name);
        // The registry lists it from now on, disabled if the declaration says so.
        if decl.disabled {
            self.use_packages
                .disabled_by_declaration
                .insert(name.clone());
            if !self.packages.disabled.contains(&name) {
                self.packages.disabled.push(name.clone());
            }
        }
        let old = self.use_packages.declared.remove(&name);
        let same_source = old
            .as_ref()
            .is_some_and(|o| o.source == source && o.decl.pin == decl.pin && o.local == local);
        let main_el = match &decl.main {
            Some(m) => m.ends_with(".el"),
            None => false,
        };
        self.define_lisp_package(LispManifest {
            name: name.clone(),
            kind: match main_el {
                true => PackageKind::Elisp,
                false => PackageKind::Lisp,
            },
            version: decl.pin.clone().unwrap_or_else(|| "-".to_owned()),
            summary: match &local {
                Some(_) => format!("from the directory {}", source.written),
                None => format!("from {}", source.written),
            },
            depends: Vec::new(),
            source: name.clone(),
        })?;
        // Stubs for what loads it, except those its code defines already.
        for command in decl.triggers() {
            if self
                .commands
                .get(&command)
                .is_some_and(|c| !self.is_lazy_stub(&c.spec.name))
            {
                continue;
            }
            self.define_stub(&command, &name);
        }
        // Its keys, now where the layer is here; in a layer it brings, once it loads.
        let mut pending_binds = Vec::new();
        for bind in binds {
            if self.has_layer(&bind.layer) {
                self.use_package_bind(&bind)
                    .map_err(|e| bad(format!("{what}: #:bind {}: {}", bind.key, e.message)))?;
            } else {
                pending_binds.push(bind);
            }
        }
        let (load, calls, events, phase, mut dependents, owner_before) = match old {
            Some(o) if same_source => (o.load, o.calls, o.events, o.phase, o.needed_by, o.owner),
            // Another source: a load of the old one still out is not this declaration's
            // (R89), and what waited for it goes with it.
            Some(o) if o.load == Load::Loading => (
                Load::No,
                Vec::new(),
                Vec::new(),
                Phase::Waiting,
                o.needed_by,
                o.owner,
            ),
            Some(o) => (
                o.load,
                o.calls,
                o.events,
                Phase::Waiting,
                o.needed_by,
                o.owner,
            ),
            None => (
                Load::No,
                Vec::new(),
                Vec::new(),
                Phase::Waiting,
                BTreeSet::new(),
                false,
            ),
        };
        let phase = match phase {
            Phase::Failed(_) | Phase::Deleted => Phase::Waiting,
            p => p,
        };
        if let Some(dependent) = needed_by {
            dependents.insert(dependent.to_owned());
        }
        self.use_packages.declared.insert(
            name.clone(),
            Declared {
                decl,
                source,
                local,
                owner: needed_by.is_none() || owner_before,
                needed_by: dependents,
                phase,
                load,
                blocked: None,
                update_failed: None,
                calls,
                events,
                pending_binds,
                wanted: false,
                from_manifest: false,
            },
        );
        if refresh_kinds {
            self.refresh_declared_kinds(&name);
            self.define_export_stubs(&name);
        }
        if self.use_packages.init_done {
            self.use_package_ensure(&name);
        }
        Ok(())
    }

    // ----- features (design §8.7, decision 0191) --------------------------------------------

    /// The enabled Lisp package whose manifest maps upstream setting `name` onto one of its
    /// own (`#:provides`), and that own setting's name.
    pub(crate) fn lisp_upstream_setting(&self, name: &str) -> Option<(&str, &str)> {
        self.use_packages
            .installed
            .iter()
            .find_map(|(package, installed)| {
                let enabled = self.packages.lisp.get(package).is_some_and(|e| e.enabled);
                let manifest = installed.manifest.as_ref().ok().filter(|_| enabled)?;
                manifest.provides.iter().find_map(|feature| {
                    feature
                        .settings
                        .iter()
                        .find(|(upstream, _)| upstream == name)
                        .map(|(_, own)| (package.as_str(), own.as_str()))
                })
            })
    }

    /// The enabled Lisp package whose manifest provides `feature` (`#:provides`).
    pub(crate) fn lisp_feature_holder(&self, feature: &str) -> Option<String> {
        self.use_packages
            .installed
            .iter()
            .find(|(package, installed)| {
                self.packages.lisp.get(*package).is_some_and(|e| e.enabled)
                    && installed
                        .manifest
                        .as_ref()
                        .is_ok_and(|m| m.provides.iter().any(|f| f.name == feature))
            })
            .map(|(package, _)| package.clone())
    }

    // ----- powers (decision 0187) -----------------------------------------------------------

    /// What package `name`'s manifest asks for, its `~/` made the home: its main file's
    /// (`#:powers`, `Edom-Powers:`), else the owner's recipe for it; `None` when neither
    /// says (spec/packages-system/packages.md R117).
    fn manifest_powers(&self, name: &str) -> Option<Vec<Power>> {
        let home = self.broker.files().home_dir();
        self.use_packages
            .installed
            .get(name)
            .and_then(|i| i.manifest.as_ref().ok())
            .and_then(|m| m.powers.clone())
            .or_else(|| self.recipe_powers(name))
            .map(|powers| powers.iter().map(|p| p.at_home(home.as_deref())).collect())
    }

    /// What package `name` is given with the owner's trust, and whether the owner's
    /// `#:grants` alone says so (its manifest asks for nothing): the manifest's powers,
    /// narrowed to its `#:grants` when that names any (R117). A grant `#:grants` names that
    /// the manifest does not ask for is an error, which blocks the package.
    pub(crate) fn effective_grants(
        &self,
        name: &str,
    ) -> Result<(Vec<DeclaredGrant>, bool), String> {
        let Some(d) = self.use_packages.declared.get(name) else {
            return Ok((Vec::new(), true));
        };
        let Some(powers) = self.manifest_powers(name) else {
            return Ok((d.decl.grants.clone(), true));
        };
        if d.decl.grants.is_empty() {
            let grants = powers
                .iter()
                .map(Power::declared)
                .collect::<Result<Vec<_>, _>>()
                .map_err(|why| format!("its manifest: {why}"))?;
            return Ok((grants, false));
        }
        for grant in &d.decl.grants {
            if !powers.iter().any(|p| p.covers_declared(grant)) {
                let asks = match powers.is_empty() {
                    true => "nothing".to_owned(),
                    false => powers
                        .iter()
                        .map(Power::written)
                        .collect::<Vec<_>>()
                        .join(" "),
                };
                return Err(format!(
                    "#:grants names {}, which its manifest does not ask for: #:grants only \
                     narrows what a package asks for ({asks})",
                    grant.written()
                ));
            }
        }
        Ok((d.decl.grants.clone(), false))
    }

    /// Make a stub for each command and mode package `name`'s manifest exports (Emacs's
    /// autoloads: `#:exports`, `;;;###autoload` cookies) that no command has yet, while it
    /// is not loaded: running one loads it, as `#:commands` does (R119). Its laziness is
    /// still its declaration's (R39).
    fn define_export_stubs(&mut self, name: &str) {
        let Some(d) = self.use_packages.declared.get(name) else {
            return;
        };
        if d.decl.disabled || d.load == Load::Loaded {
            return;
        }
        let Some(exports) = self
            .use_packages
            .installed
            .get(name)
            .and_then(|i| i.manifest.as_ref().ok())
            .map(|m| m.exports.clone())
        else {
            return;
        };
        for command in exports.commands.iter().chain(&exports.modes) {
            if !self.commands.contains_key(command.as_str()) {
                self.define_stub(command, name);
            }
        }
    }

    /// Hold package `name` to the kinds of grant it is given ([`Editor::effective_grants`])
    /// now that its manifest is read.
    fn refresh_declared_kinds(&mut self, name: &str) {
        let kinds: BTreeSet<GrantKind> = match self.effective_grants(name) {
            Ok((grants, _)) => grants.iter().map(DeclaredGrant::kind).collect(),
            Err(_) => BTreeSet::new(),
        };
        self.grants().set_declared(name, Some(kinds));
    }

    /// The powers the owner's recipe for `name` names (`package-recipes`' list after the
    /// source and pin): a library that does not say what it needs.
    fn recipe_powers(&self, name: &str) -> Option<Vec<Power>> {
        let Some(Value::List(recipes)) = self.setting_value(PACKAGE_RECIPES) else {
            return None;
        };
        recipes.iter().find_map(|recipe| match recipe {
            Value::List(parts) => match parts.as_slice() {
                [Value::Str(n), Value::Str(_), rest @ ..] if n == name => {
                    rest.iter().find_map(|part| match part {
                        list @ Value::List(_) => Power::parse_list(list, None).ok(),
                        _ => None,
                    })
                }
                _ => None,
            },
            _ => None,
        })
    }

    /// `#:hook`: hooks Lisp hears, or a mode's.
    fn check_hooks(&self, what: &str, decl: &Declaration) -> Result<(), WireError> {
        for hook in decl
            .hooks
            .iter()
            .chain(decl.hook_fns.iter().map(|(h, _)| h))
        {
            let known = self.event(hook).is_some_and(|e| e.lisp);
            if !known && !hook.ends_with("-mode-hook") {
                return Err(bad(format!(
                    "{what}: #:hook {hook} is not a hook Lisp hears (describe-variable lists them)"
                )));
            }
        }
        Ok(())
    }

    /// Bind one key of a declaration, as the init file binds keys (so `reload-init`
    /// without the line takes it back): to a command, a remapping, or a layer. A prefix
    /// map the declaration names is made here, enabled nowhere.
    fn use_package_bind(&mut self, bind: &Bind) -> Result<(), WireError> {
        match &bind.target {
            BindTarget::Command => {
                self.bind_key_from_lisp(&bind.layer, &bind.key, &bind.command, None)
            }
            BindTarget::Keymap => {
                self.bind_keymap_from_lisp(&bind.layer, &bind.key, &bind.command, None)
            }
            BindTarget::PrefixMap(label) => {
                if !self.has_layer(&bind.command) {
                    self.define_layer(&bind.command, crate::keymap::GLOBAL_PRECEDENCE);
                }
                self.bind_keymap_from_lisp(&bind.layer, &bind.key, &bind.command, label.as_deref())
            }
        }
    }

    /// `#:bind`: keys edom can read, the override layer made when first named.
    fn check_binds(&mut self, what: &str, binds: &[Bind]) -> Result<Vec<Bind>, WireError> {
        for bind in binds {
            let target = crate::keymap::KeyTarget::parse(&bind.key)
                .map_err(|e| bad(format!("{what}: #:bind {:?}: {}", bind.key, e.message)))?;
            if bind.target != BindTarget::Command
                && matches!(target, crate::keymap::KeyTarget::Remap(_))
            {
                return Err(bad(format!(
                    "{what}: {} remaps a command, so it binds to a command, not to a keymap",
                    bind.key
                )));
            }
            if bind.layer == OVERRIDE_GLOBAL_LAYER && !self.has_layer(OVERRIDE_GLOBAL_LAYER) {
                self.define_layer(OVERRIDE_GLOBAL_LAYER, OVERRIDE_GLOBAL_PRECEDENCE);
                let _ = self.set_layer_enabled(OVERRIDE_GLOBAL_LAYER, true);
            }
        }
        Ok(binds.to_vec())
    }

    fn use_builtin_package(&mut self, decl: Declaration) -> Result<(), WireError> {
        let name = decl.name.clone();
        let what = format!("use-package {name}");
        self.check_hooks(&what, &decl)?;
        let binds = self.check_binds(&what, &decl.binds)?;
        if decl.disabled {
            self.package_disable(&name)
                .map_err(|e| error(format!("use-package {name}: {}", e.message)))?;
            self.use_packages
                .disabled_by_declaration
                .insert(name.clone());
        } else {
            if self.use_packages.disabled_by_declaration.remove(&name)
                || (self.use_packages.init_done && self.use_packages.disabled_before.remove(&name))
            {
                self.package_enable(&name)
                    .map_err(|e| error(format!("use-package {name}: {}", e.message)))?;
            } else if self.is_native_package(&name) && !self.package_enabled(&name) {
                // A package off by default (or by `package-disable`) is wanted: use-package
                // loads it, as in Emacs.
                self.package_enable(&name)
                    .map_err(|e| error(format!("use-package {name}: {}", e.message)))?;
                self.use_packages.enabled_before.remove(&name);
                self.use_packages
                    .enabled_by_declaration
                    .insert(name.clone());
            } else if self.use_packages.enabled_before.remove(&name) {
                // Enabled by the previous init files' declaration and declared again.
                self.use_packages
                    .enabled_by_declaration
                    .insert(name.clone());
            }
            for bind in binds {
                self.use_package_bind(&bind)
                    .map_err(|e| bad(format!("{what}: #:bind {}: {}", bind.key, e.message)))?;
            }
        }
        self.use_packages.builtin.insert(name, decl);
        Ok(())
    }

    /// Define the stub `command` of package `name`: running it loads the package.
    fn define_stub(&mut self, command: &str, name: &str) {
        let spec = CommandSpec {
            name: command.to_owned(),
            effect: Effect::External,
            doc: format!(
                "{command} is in the package {name}, which is not loaded yet: running it \
                 loads the package (fetching and asking for trust first if need be), then \
                 runs {command}."
            ),
            source: here!(),
        };
        let package = name.to_owned();
        let stub: crate::command::NativeFn = Arc::new(move |ed: &mut Editor, inv: &Invocation| {
            ed.run_stub(&package, inv).map(|()| Value::nil())
        });
        let command = DefinedCommand {
            spec,
            handler: Handler::Native(stub),
            package: Some(name.to_owned()),
        };
        self.use_packages
            .stubs
            .insert(command.spec.name.clone(), name.to_owned());
        if let Some(command) = self.lisp_keep_command(command) {
            self.commands.insert(command.spec.name.clone(), command);
        }
    }

    /// Whether `name` is a package of the store that the init declared: the runtime's name
    /// for the package it loaded for it.
    pub(crate) fn use_packages_declares(&self, name: &str) -> bool {
        self.use_packages.declared.contains_key(name)
    }

    /// The packages of the store the init declared, by name.
    pub(crate) fn use_packages_declared(&self) -> impl Iterator<Item = &str> {
        self.use_packages.declared.keys().map(String::as_str)
    }

    /// Whether `command` is a stub of a package not loaded yet.
    pub fn is_lazy_stub(&self, command: &str) -> bool {
        self.use_packages.stubs.contains_key(command)
            && self
                .commands
                .get(command)
                .is_none_or(|c| matches!(c.handler, Handler::Native(_)))
    }

    /// The command of a package's stub was defined for real: it is no stub any more.
    pub(crate) fn lazy_stub_replaced(&mut self, command: &str) {
        self.use_packages.stubs.remove(command);
    }

    /// Whether `mode` is the stub of a mode (`#:mode`, `#:modes`) that `auto-mode-alist`
    /// may give a file: its package is declared, on, and neither loaded nor failed.
    pub(crate) fn auto_mode_stub(&self, mode: &str) -> bool {
        if !self.commands.contains_key(mode) || !self.is_lazy_stub(mode) {
            return false;
        }
        let Some(name) = self.use_packages.stubs.get(mode) else {
            return false;
        };
        self.packages.enabled(name)
            && self
                .use_packages
                .declared
                .get(name)
                .is_some_and(|d| !d.decl.disabled && matches!(d.load, Load::No | Load::Loading))
    }

    /// `auto-mode-alist` gave the buffer `buffer` the stub `mode`: load its package, as
    /// running the stub would, and turn the buffer to the mode once it has loaded (Emacs's
    /// autoload of a mode function). The call waits for the package with the buffer, for
    /// nobody that typed it, as a `#:hook` pair's does.
    pub(crate) fn use_package_auto_mode(
        &mut self,
        buffer: BufferId,
        mode: &str,
    ) -> Result<(), WireError> {
        let Some(name) = self.use_packages.stubs.get(mode).cloned() else {
            return Ok(());
        };
        let call = LazyCall {
            command: mode.to_owned(),
            args: Vec::new(),
            prefix_arg: None,
            buffer: Some(buffer),
            serial: None,
            principal: crate::principal::Principal::Core("use-package"),
            chain: Vec::new(),
        };
        if let Some(d) = self.use_packages.declared.get_mut(&name) {
            d.calls
                .retain(|c| c.command != call.command || c.buffer != call.buffer);
            if d.calls.len() < 16 {
                d.calls.push(call);
            }
        }
        self.want_package(&name, mode)
    }

    /// Whether `name` is a package `use-package` fetches or reads (not one of edom's): code
    /// the owner trusted by its content, not code they wrote.
    pub(crate) fn use_package_is_declared(&self, name: &str) -> bool {
        self.use_packages.declared.contains_key(name)
    }

    /// What a stub does when it runs.
    fn run_stub(&mut self, name: &str, inv: &Invocation) -> Result<(), WireError> {
        let call = LazyCall {
            command: inv.command.clone(),
            args: inv.args.clone(),
            prefix_arg: inv.prefix_arg,
            buffer: None,
            serial: Some(self.use_packages.commands_seen),
            principal: self.acting.replayed(),
            chain: self.acting_chain.clone(),
        };
        let Some(d) = self.use_packages.declared.get_mut(name) else {
            return Err(error(format!(
                "{}: its package {name} is not declared",
                inv.command
            )));
        };
        d.calls.retain(|c| c.command != call.command);
        d.calls.push(call);
        self.want_package(name, &inv.command)
    }

    /// The keys `keys` went to the keymap `layer`, which is not there: if a declared
    /// package brings it (`#:bind-keymap`), load it as running one of its commands would,
    /// and say which package and whether it is on its way (fetching or loading), so that
    /// the keys wait and are read again once it has loaded ([`Editor::keymap_arrived`]).
    /// When it is not (its trust is asked about first) the keys are typed again after. A
    /// failure is said in the echo area.
    pub(crate) fn use_package_keymap_wanted(
        &mut self,
        layer: &str,
        keys: &edom_protocol::KeySeq,
    ) -> Option<(String, bool)> {
        let name = self
            .use_packages
            .declared
            .iter()
            .find(|(_, d)| {
                d.decl
                    .binds
                    .iter()
                    .any(|b| b.target == BindTarget::Keymap && b.command == layer)
            })
            .map(|(n, _)| n.clone())?;
        if self
            .use_packages
            .declared
            .get(&name)
            .is_some_and(|d| d.load == Load::Loaded)
        {
            self.set_message(format!(
                "package {name} has loaded but made no keymap {layer}"
            ));
            return None;
        }
        match self.want_package(&name, &keys.to_string()) {
            Ok(()) => {
                let coming = self.use_packages.declared.get(&name).is_some_and(|d| {
                    d.phase == Phase::Fetching
                        || (d.phase == Phase::Waiting && self.packages_fetching())
                        || d.load == Load::Loading
                });
                Some((name, coming))
            }
            Err(e) => {
                self.set_message(e.message);
                None
            }
        }
    }

    /// Package `name` is wanted for `what` (a command, a key): fetch it, ask for its trust
    /// or load it, as far as it has come. What waits for it was recorded by the caller.
    fn want_package(&mut self, name: &str, what: &str) -> Result<(), WireError> {
        let Some(d) = self.use_packages.declared.get_mut(name) else {
            return Err(error(format!("{what}: its package {name} is not declared")));
        };
        d.wanted = true;
        let command = what;
        match d.phase.clone() {
            Phase::Fetching => {
                self.set_message(format!("Fetching package {name} for {command}..."));
                return Ok(());
            }
            Phase::Failed(why) => {
                d.calls.clear();
                return Err(error(format!("{command}: package {name}: {why}")));
            }
            Phase::Waiting | Phase::Deleted => {
                d.phase = Phase::Waiting;
                if self.use_packages.store.is_none() {
                    d.calls.clear();
                    return Err(error(format!(
                        "{command}: package {name} is not fetched, and this run has no package directory"
                    )));
                }
                self.use_package_ensure(name);
                self.set_message(format!("Fetching package {name} for {command}..."));
                return Ok(());
            }
            Phase::Ready => {}
        }
        match d.load.clone() {
            Load::Loaded => {
                d.calls.clear();
                return Err(error(format!(
                    "package {name} has loaded but does not define {command}: check its #:commands"
                )));
            }
            Load::Failed(why) => {
                d.calls.clear();
                return Err(error(format!(
                    "{command}: package {name} failed to load: {why}"
                )));
            }
            Load::Loading => {
                self.set_message(format!("Loading package {name} for {command}..."));
                return Ok(());
            }
            Load::No => {}
        }
        if let Some(why) = d.blocked.clone() {
            d.calls.clear();
            return Err(error(format!("{command}: package {name}: {why}")));
        }
        let set = self.trust_set(name);
        if !set.is_empty() {
            // Running its command is the owner asking for it: ask again even if declined.
            for (n, content) in set {
                self.use_packages.declined.remove(&(n, content));
            }
            self.ask_package_trust(name);
            self.set_message(format!(
                "Package {name} is not trusted yet: answer the question to run {command}"
            ));
            return Ok(());
        }
        self.activate_package(name);
        self.set_message(format!("Loading package {name} for {command}..."));
        Ok(())
    }

    /// The init files have loaded (`ready`): act on what they declared.
    pub fn use_packages_init_loaded(&mut self) {
        self.use_packages.init_done = true;
        // Stubs of packages the init no longer declares go.
        let before = std::mem::take(&mut self.use_packages.stubs_before);
        for stub in before {
            let still = self.use_packages.stubs.contains_key(&stub);
            let native = self
                .commands
                .get(&stub)
                .is_some_and(|c| matches!(c.handler, Handler::Native(_)));
            if !still && native {
                // A key the owner's init binds outside the declaration may still name it:
                // it stays reserved, as every removed command of the owner's (commands
                // R99, D-C4).
                self.commands.remove(&stub);
                self.freed_names.insert(stub, "use-package".to_owned());
            }
        }
        // Packages a declaration disabled and none does now come back.
        let before = std::mem::take(&mut self.use_packages.disabled_before);
        for name in before {
            if self.use_packages.disabled_by_declaration.contains(&name) {
                continue;
            }
            self.packages.disabled.retain(|d| *d != name);
            if let Err(e) = self.package_enable(&name) {
                self.set_message(format!("use-package {name}: {}", e.message));
            }
        }
        // Packages a declaration enabled and none does now go off again.
        let before = std::mem::take(&mut self.use_packages.enabled_before);
        for name in before {
            if self.use_packages.enabled_by_declaration.contains(&name) {
                continue;
            }
            if let Err(e) = self.package_disable(&name) {
                self.set_message(format!("use-package {name}: {}", e.message));
            }
        }
        for (name, decl) in self.use_packages.builtin.clone() {
            let known = self.is_native_package(&name) || self.packages.lisp.contains_key(&name);
            if !known && !decl.disabled {
                self.set_message(format!(
                    "use-package {name}: edom has no package {name}, and no #:source says where to fetch it"
                ));
            }
        }
        let names: Vec<String> = self.use_packages.declared.keys().cloned().collect();
        for name in names {
            self.use_package_ensure(&name);
        }
    }

    /// `reload-init`: declarations go with the rest of Lisp; the new init declares again.
    pub(crate) fn use_packages_forget(&mut self) {
        let state = &mut self.use_packages;
        state.init_done = false;
        state.disabled_before = std::mem::take(&mut state.disabled_by_declaration);
        state.enabled_before = std::mem::take(&mut state.enabled_by_declaration);
        state.stubs_before = state.stubs.keys().cloned().collect();
        state.stubs.clear();
        state.builtin.clear();
        state.loads.clear();
        state.calls_ready.clear();
        state.asks.clear();
        // The new init declares again what it still uses; what it fetched stays installed,
        // and its trust is in the grants.
        let names: Vec<String> = state.declared.keys().cloned().collect();
        for name in names {
            self.grants().set_declared(&name, None);
        }
        self.use_packages.declared.clear();
    }

    // ----- fetching -----------------------------------------------------------------------

    /// Have package `name`: check its checkout, or fetch it, then trust and load it.
    fn use_package_ensure(&mut self, name: &str) {
        let Some(d) = self.use_packages.declared.get(name) else {
            return;
        };
        if d.decl.disabled || d.phase == Phase::Fetching || d.phase == Phase::Deleted {
            return;
        }
        if d.phase == Phase::Ready && self.use_packages.installed.contains_key(name) {
            self.activate_package(name);
            return;
        }
        // A front end may give the store after the init has loaded
        // ([`Editor::set_package_store`]); until then nothing is fetched.
        if self.use_packages.store.is_none() {
            return;
        }
        // A package a newer edom's lock pins is not moved to another commit (R113).
        if self
            .use_packages
            .newer_lock
            .as_ref()
            .is_some_and(|names| names.contains(&name.to_ascii_lowercase()))
        {
            return;
        }
        self.start_fetch(name, JobKind::Ensure);
    }

    fn start_fetch(&mut self, name: &str, kind: JobKind) {
        let timeout = self
            .setting_int_in(FETCH_TIMEOUT, None)
            .unwrap_or(DEFAULT_FETCH_TIMEOUT)
            .max(1);
        let timeout = std::time::Duration::from_secs(timeout.unsigned_abs());
        let waker = self.broker.waker();
        let (Some(store), Some(d)) = (
            self.use_packages.store.clone(),
            self.use_packages.declared.get_mut(name),
        ) else {
            return;
        };
        let lock = self.use_packages.locks.get(name);
        let locked_same = lock.filter(|l| l.source == d.source.url && l.pin == d.decl.pin);
        let exact = match kind {
            JobKind::Ensure | JobKind::Install => {
                locked_same.map(|l| (l.commit.clone(), l.content.clone()))
            }
            JobKind::Update => None,
            JobKind::Rollback => match lock.and_then(|l| l.previous.clone()) {
                Some(previous) => Some(previous),
                None => {
                    self.set_message(format!("package {name} has no version to roll back to"));
                    return;
                }
            },
        };
        if kind == JobKind::Install {
            if let Some((commit, _)) = &exact {
                let _ = store::remove_tree(&store.join(name).join(commit));
            }
        }
        d.phase = Phase::Fetching;
        let local = d.local.clone();
        let untrusted = d.from_manifest;
        let (source, pin) = (d.source.clone(), d.decl.pin.clone());
        // The mode line shows the fetch; C-g (when a command of the owner's started it) or
        // progress-cancel stops it (decision 0102).
        let reporter = self.make_progress_reporter(&format!("Package {name}: fetching"), None);
        let progress: store::Progress = {
            let map = self.use_packages.progress.clone();
            let name = name.to_owned();
            let waker = waker.clone();
            let reporter = reporter.clone();
            Arc::new(move |step: &str| {
                map.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(name.clone(), step.to_owned());
                reporter.set_message(format!("Package {name}: {step}"));
                if let Some(wake) = &waker {
                    wake();
                }
            })
        };
        let job = FetchJob {
            name: name.to_owned(),
            source,
            pin,
            exact,
            refresh: kind == JobKind::Update,
            timeout,
            progress,
            cancel: reporter.token().clone(),
            untrusted,
        };
        let access = self.broker.processes().clone();
        self.grants().allow_core(store::FEATURE, "git");
        let results = self.use_packages.jobs.clone();
        let progress_map = self.use_packages.progress.clone();
        self.use_packages.running += 1;
        let spawned = std::thread::Builder::new()
            .name(format!("use-package {name}"))
            .spawn(move || {
                // A panic is this fetch's failure: its result is still pushed, so `running`
                // goes down and the phase leaves `Fetching` (spec/packages-system/packages.md#R100).
                let result =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match &local {
                        Some(dir) => store::local_content(dir, &job.progress),
                        None => store::fetch(&access, &store, &job),
                    }))
                    .unwrap_or_else(|_| Err("an internal error (logged)".to_owned()));
                progress_map
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&job.name);
                reporter.done();
                results
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push((job.name.clone(), kind, result));
                if let Some(wake) = waker {
                    wake();
                }
            });
        if let Err(e) = spawned {
            self.use_packages.running -= 1;
            if let Some(d) = self.use_packages.declared.get_mut(name) {
                d.phase = Phase::Failed(format!("no thread to fetch it: {e}"));
            }
        }
    }

    /// Whether a fetch or a check of the store is running.
    pub fn packages_fetching(&self) -> bool {
        self.use_packages.running > 0
    }

    /// Take what the fetch threads finished (called with the other background work).
    pub(crate) fn use_packages_poll(&mut self) -> bool {
        let done = std::mem::take(
            &mut *self
                .use_packages
                .jobs
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        let mut changed = !done.is_empty();
        // Each fetch's step, in the echo area as it changes.
        let steps = self
            .use_packages
            .progress
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        self.use_packages
            .progress_shown
            .retain(|name, _| steps.contains_key(name));
        for (name, step) in steps {
            if self.use_packages.progress_shown.get(&name) != Some(&step) {
                self.set_message(format!("Package {name}: {step}..."));
                self.use_packages.progress_shown.insert(name, step);
                changed = true;
            }
        }
        for (name, kind, result) in done {
            self.use_packages.running = self.use_packages.running.saturating_sub(1);
            self.use_packages.progress_shown.remove(&name);
            self.fetch_done(&name, kind, result);
        }
        changed
    }

    /// The step a fetch of package `name` is at, while it runs.
    pub fn package_fetch_step(&self, name: &str) -> Option<String> {
        self.use_packages
            .progress
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(name)
            .cloned()
    }

    fn fetch_done(&mut self, name: &str, kind: JobKind, result: Result<Fetched, String>) {
        let had = self
            .use_packages
            .installed
            .get(name)
            .map(|i| i.commit.clone());
        let Some(d) = self.use_packages.declared.get_mut(name) else {
            return;
        };
        let local = d.local.is_some();
        let fetched = match result {
            Ok(fetched) => fetched,
            // An update or a rollback that fails leaves the package as it was.
            Err(why) if had.is_some() && matches!(kind, JobKind::Update | JobKind::Rollback) => {
                d.phase = Phase::Ready;
                d.update_failed = Some(why.clone());
                let had = had.unwrap_or_default();
                let at = match local {
                    true => "as it was".to_owned(),
                    false => format!("at {}", short(&had)),
                };
                let step = match kind {
                    JobKind::Rollback => "package-rollback",
                    _ => "package-update",
                };
                self.set_message(format!(
                    "use-package {name}: {step} failed: {why}; it stays {at}"
                ));
                return;
            }
            Err(why) => {
                d.phase = Phase::Failed(why.clone());
                d.calls.clear();
                if let Some(entry) = self.packages.lisp.get_mut(name) {
                    entry.error = Some(why.clone());
                }
                self.set_message(format!("use-package {name}: {why}"));
                return;
            }
        };
        d.phase = Phase::Ready;
        d.update_failed = None;
        let main = store::main_file(&fetched.content, name, d.decl.main.as_deref());
        // Without a main file it has nothing to say; loading it says what is missing.
        let manifest = match main {
            Ok(main) => store::manifest_of(&fetched.dir, &main),
            Err(_) => Ok(Manifest::default()),
        };
        if local {
            let message = match &had {
                None => Some(format!(
                    "Package {name} read from {}",
                    fetched.dir.display()
                )),
                Some(_) => Some(format!("Package {name} read again")),
            };
            self.use_packages.installed.insert(
                name.to_owned(),
                Installed {
                    commit: fetched.commit,
                    dir: fetched.dir,
                    content: fetched.content,
                    manifest,
                },
            );
            if let Some(message) = message.filter(|_| kind != JobKind::Ensure) {
                self.set_message(message);
            }
            self.installed_now(name);
            return;
        }
        let url = d.source.url.clone();
        let pin = d.decl.pin.clone();
        let old = self.use_packages.locks.get(name).cloned();
        let previous = match (&old, kind) {
            (Some(old), JobKind::Update | JobKind::Rollback) if old.commit != fetched.commit => {
                Some((old.commit.clone(), old.content.clone()))
            }
            (Some(old), _) if old.commit == fetched.commit => old.previous.clone(),
            _ => None,
        };
        let message = match (&old, kind) {
            (Some(old), JobKind::Update) if old.commit == fetched.commit => Some(format!(
                "Package {name} is up to date ({})",
                short(&fetched.commit)
            )),
            (Some(old), JobKind::Update | JobKind::Rollback) => Some(format!(
                "Package {name}: {} -> {}{}",
                short(&old.commit),
                short(&fetched.commit),
                match self.use_packages.declared.get(name).map(|d| &d.load) {
                    Some(Load::Loaded) => " (reload-init runs it)",
                    _ => "",
                }
            )),
            (_, JobKind::Install) | (None, _) => Some(format!(
                "Package {name} fetched at {}",
                short(&fetched.commit)
            )),
            _ => None,
        };
        self.use_packages.locks.insert(
            name.to_owned(),
            Locked {
                source: url,
                pin,
                commit: fetched.commit.clone(),
                content: fetched.content.hash.clone(),
                previous: previous.clone(),
                extra: self
                    .use_packages
                    .locks
                    .get(name)
                    .map(|l| l.extra.clone())
                    .unwrap_or_default(),
            },
        );
        self.write_lock();
        if let Some(store) = self.use_packages.store.clone() {
            let mut keep = vec![fetched.commit.as_str()];
            if let Some((c, _)) = &previous {
                keep.push(c.as_str());
            }
            let _ = store::prune(&store, name, &keep);
        }
        self.use_packages.installed.insert(
            name.to_owned(),
            Installed {
                commit: fetched.commit,
                dir: fetched.dir,
                content: fetched.content,
                manifest,
            },
        );
        if let Some(message) = message {
            self.set_message(message);
        }
        self.installed_now(name);
    }

    /// Package `name`'s files are here: its dependencies are declared, and it and the
    /// packages that need it go on.
    fn installed_now(&mut self, name: &str) {
        // Declared without `#:main`, its kind is known only now: the main file found.
        let elisp = self.is_elisp_package(name);
        let program = self.package_runtime(name).is_some();
        if let Some(entry) = self.packages.lisp.get_mut(name) {
            if elisp {
                entry.manifest.kind = PackageKind::Elisp;
            }
            if program {
                entry.manifest.kind = PackageKind::Program;
            } else if entry.manifest.kind == PackageKind::Program {
                entry.manifest.kind = PackageKind::Lisp;
            }
            if entry
                .error
                .as_deref()
                .is_some_and(|e| !e.starts_with("needs "))
            {
                entry.error = None;
            }
        }
        self.refresh_declared_kinds(name);
        self.define_export_stubs(name);
        self.declare_dependencies(name);
        self.activate_package(name);
        let dependents: Vec<String> = self
            .use_packages
            .declared
            .get(name)
            .map(|d| d.needed_by.iter().cloned().collect())
            .unwrap_or_default();
        for dependent in dependents {
            self.activate_package(&dependent);
        }
    }

    // ----- dependencies -------------------------------------------------------------------

    /// Declare the packages `name`'s manifest needs that no one declared and that it says
    /// where to fetch (`#:depends ((bar "1.2" #:source "..."))`), and note it as a package
    /// that needs those declared already.
    fn declare_dependencies(&mut self, name: &str) {
        let Some(Ok(manifest)) = self
            .use_packages
            .installed
            .get(name)
            .map(|i| i.manifest.clone())
        else {
            return;
        };
        let elisp = self.is_elisp_package(name);
        // What a package not trusted yet names is fetched only once the owner said so, and
        // never more than a few levels or a few dozen at once (SEC-0095).
        if manifest.depends.len() > MAX_DEPENDENCIES {
            if let Some(d) = self.use_packages.declared.get_mut(name) {
                d.blocked = Some(format!(
                    "its manifest names {} dependencies; at most {MAX_DEPENDENCIES} are fetched",
                    manifest.depends.len()
                ));
            }
            return;
        }
        let trusted = self.package_trusted(name);
        let content = self.installed_content(name).unwrap_or_default();
        let allowed = trusted
            || self
                .use_packages
                .fetch_allowed
                .contains(&(name.to_owned(), content.clone()));
        let depth = self.dependency_depth(name);
        let mut to_ask = Vec::new();
        for mut dep in manifest.depends {
            // An Elisp library's Package-Requires: (decision 0104): what elisp-lite has is
            // not fetched; the others come from the owner's recipes.
            if elisp && dep.source.is_none() && !self.use_packages.declared.contains_key(&dep.name)
            {
                if elisp_builtin(&dep.name) {
                    continue;
                }
                if let Some((source, pin)) = self.package_recipe(&dep.name) {
                    dep.source = Some(source);
                    dep.pin = dep.pin.or(pin);
                }
            }
            if dep.name == name {
                continue;
            }
            if let Some(d) = self.use_packages.declared.get_mut(&dep.name) {
                d.needed_by.insert(name.to_owned());
                continue;
            }
            if self.is_native_package(&dep.name) || self.packages.lisp.contains_key(&dep.name) {
                continue;
            }
            let Some(source) = dep.source.clone() else {
                continue;
            };
            let from_recipe = self
                .package_recipe(&dep.name)
                .is_some_and(|(recipe, _)| recipe == source);
            if !from_recipe {
                if depth >= MAX_DEPENDENCY_DEPTH {
                    if let Some(d) = self.use_packages.declared.get_mut(name) {
                        d.blocked = Some(format!(
                            "its dependency {} is more than {MAX_DEPENDENCY_DEPTH} packages deep",
                            dep.name
                        ));
                    }
                    continue;
                }
                if !allowed {
                    to_ask.push(format!("{} from {source}", dep.name));
                    continue;
                }
            }
            let decl = Declaration {
                name: dep.name.clone(),
                source: Some(source),
                pin: dep.pin.clone(),
                ..Declaration::default()
            };
            if let Err(e) = self.declare_use_package(decl, Some(name)) {
                if let Some(d) = self.use_packages.declared.get_mut(name) {
                    d.blocked = Some(format!("its dependency {}: {}", dep.name, e.message));
                }
            } else if !from_recipe {
                if let Some(d) = self.use_packages.declared.get_mut(&dep.name) {
                    d.from_manifest = !d.owner;
                }
            }
        }
        if !to_ask.is_empty() {
            let key = (name.to_owned(), content);
            if let Some(d) = self.use_packages.declared.get_mut(name) {
                d.blocked = Some(match self.use_packages.fetch_declined.contains(&key) {
                    true => "the owner would not fetch what its manifest names".to_owned(),
                    false => format!(
                        "waits for the owner to let its dependencies be fetched: {}",
                        to_ask.join("; ")
                    ),
                });
            }
            if !self.use_packages.fetch_declined.contains(&key)
                && !self.use_packages.fetch_asks.iter().any(|n| n == name)
            {
                self.use_packages.fetch_asks.push(name.to_owned());
            }
        }
    }

    /// How many packages lie between `name` and a package the owner declared: 0 for one
    /// the owner declared.
    fn dependency_depth(&self, name: &str) -> usize {
        let mut depth = 0;
        let mut at = vec![name.to_owned()];
        let mut seen = BTreeSet::new();
        while depth <= MAX_DEPENDENCY_DEPTH {
            if at
                .iter()
                .any(|n| self.use_packages.declared.get(n).is_none_or(|d| d.owner))
            {
                return depth;
            }
            at = at
                .iter()
                .filter_map(|n| self.use_packages.declared.get(n))
                .flat_map(|d| d.needed_by.iter().cloned())
                .filter(|n| seen.insert(n.clone()))
                .collect();
            if at.is_empty() {
                return depth;
            }
            depth += 1;
        }
        depth
    }

    /// Whether a question about fetching a package's dependencies waits to be asked.
    pub(crate) fn package_fetch_pending(&self) -> bool {
        !self.use_packages.fetch_asks.is_empty()
    }

    /// Ask the first waiting question about fetching what a package not trusted yet
    /// names (SEC-0095): its manifest's sources are its author's, not the owner's. Only a
    /// typed key answers it.
    pub(crate) fn package_fetch_ask_next(&mut self) {
        if self.use_packages.fetch_asks.is_empty()
            || self.minibuffer().is_some()
            || !self.pending_keys().is_empty()
        {
            return;
        }
        let name = self.use_packages.fetch_asks.remove(0);
        let Some(Ok(manifest)) = self
            .use_packages
            .installed
            .get(&name)
            .map(|i| i.manifest.clone())
        else {
            return;
        };
        let content = self.installed_content(&name).unwrap_or_default();
        let wanted: Vec<String> = manifest
            .depends
            .iter()
            .filter(|dep| !self.use_packages.declared.contains_key(&dep.name))
            .filter_map(|dep| {
                dep.source
                    .as_ref()
                    .map(|s| format!("{} from {s}", dep.name))
            })
            .collect();
        if wanted.is_empty() {
            return;
        }
        let question = format!(
            "Package {name} (not trusted yet) names packages to fetch: {}. Fetch them, to be asked whether to trust them all? ",
            wanted.join("; ")
        );
        let key = (name.clone(), content);
        let package = name.clone();
        let prompt = Prompt::call(question, move |ed, answer| {
            if answer == "yes" {
                ed.use_packages.fetch_allowed.insert(key.clone());
                if let Some(d) = ed.use_packages.declared.get_mut(&package) {
                    d.blocked = None;
                }
                ed.declare_dependencies(&package);
                ed.activate_package(&package);
            } else {
                ed.use_packages.fetch_declined.insert(key.clone());
                if let Some(d) = ed.use_packages.declared.get_mut(&package) {
                    d.blocked = Some("the owner would not fetch what its manifest names".into());
                }
                ed.set_message(format!(
                    "Package {package}: its dependencies were not fetched; it does not run"
                ));
            }
            Ok(AfterPrompt::Done)
        })
        .candidates(vec![
            Candidate::annotated("no", "fetch none of them; the package does not run"),
            Candidate::annotated("yes", "fetch them; trusting them is asked next"),
        ])
        .require_match(true)
        .owner_only();
        if self.prompt(prompt).is_err() {
            self.use_packages.fetch_asks.insert(0, name);
        }
    }

    /// Whether the store package `name` is an Elisp library (its main file is `.el`).
    /// The program package `name`'s manifest names as its runtime, if it is a package in
    /// another language (decision 0193): it runs in a sandboxed runtime of its own, never
    /// in a Lisp one, and is no other package's library.
    pub fn package_runtime(&self, name: &str) -> Option<store::ProgramRuntime> {
        self.use_packages
            .installed
            .get(name)
            .and_then(|i| i.manifest.as_ref().ok())
            .and_then(|m| m.runtime.clone())
    }

    fn is_elisp_package(&self, name: &str) -> bool {
        let Some(i) = self.use_packages.installed.get(name) else {
            return false;
        };
        self.use_packages
            .declared
            .get(name)
            .and_then(|d| store::main_file(&i.content, name, d.decl.main.as_deref()).ok())
            .is_some_and(|m| m.ends_with(".el"))
    }

    /// Where the owner's `package-recipes` says the Elisp library `name` comes from: its
    /// source and pin.
    fn package_recipe(&self, name: &str) -> Option<(String, Option<String>)> {
        let Some(Value::List(recipes)) = self.setting_value(PACKAGE_RECIPES) else {
            return None;
        };
        recipes.iter().find_map(|recipe| match recipe {
            Value::List(parts) => match parts.as_slice() {
                [Value::Str(n), Value::Str(source), rest @ ..] if n == name => {
                    let pin = match rest.first() {
                        Some(Value::Str(pin)) if !pin.is_empty() => Some(pin.clone()),
                        _ => None,
                    };
                    Some((source.clone(), pin))
                }
                _ => None,
            },
            _ => None,
        })
    }

    /// The store packages `name` needs, directly, with the version each must have: from
    /// its manifest. `Err` says what it needs that edom cannot have.
    fn direct_dependencies(&self, name: &str) -> Result<Vec<(String, Option<String>)>, String> {
        let Some(i) = self.use_packages.installed.get(name) else {
            return Ok(Vec::new());
        };
        let manifest = i
            .manifest
            .as_ref()
            .map_err(|why| format!("its manifest: {why}"))?;
        // `#:grants` naming what the manifest does not ask for (R117).
        self.effective_grants(name)?;
        let elisp = self
            .use_packages
            .declared
            .get(name)
            .and_then(|d| store::main_file(&i.content, name, d.decl.main.as_deref()).ok())
            .is_some_and(|m| m.ends_with(".el"));
        let mut out = Vec::new();
        for dep in &manifest.depends {
            if dep.name == name {
                continue;
            }
            if self.use_packages.declared.contains_key(&dep.name) {
                out.push((dep.name.clone(), dep.version.clone()));
                continue;
            }
            let have = if self.is_native_package(&dep.name) {
                Some(None)
            } else {
                self.packages
                    .lisp
                    .get(&dep.name)
                    .map(|e| Some(e.manifest.version.clone()))
            };
            match have {
                Some(version) => {
                    if let (Some(want), Some(version)) = (&dep.version, version) {
                        if !store::version_at_least(&version, want) {
                            return Err(format!(
                                "it needs {} {want} or later, and edom has {version}",
                                dep.name
                            ));
                        }
                    }
                }
                // What elisp-lite has built in needs nothing.
                None if elisp && elisp_builtin(&dep.name) => {}
                // Neither declared nor in the owner's recipes: elisp-lite's loader says
                // what is missing when the library requires it.
                None if elisp => {}
                None => {
                    return Err(format!(
                        "it needs {}, which no use-package declares and its #:depends gives \
                         no #:source for",
                        dep.name
                    ))
                }
            }
        }
        Ok(out)
    }

    /// The packages to load for `name`, its dependencies first and `name` last, once they are
    /// all here and fit.
    fn dependency_order(&self, name: &str) -> Closure {
        #[derive(PartialEq)]
        enum Mark {
            Open,
            Done,
        }
        fn visit(
            ed: &Editor,
            n: &str,
            marks: &mut BTreeMap<String, Mark>,
            path: &mut Vec<String>,
            order: &mut Vec<String>,
        ) -> Result<bool, String> {
            match marks.get(n) {
                Some(Mark::Done) => return Ok(true),
                Some(Mark::Open) => {
                    let from = path.iter().position(|p| p == n).unwrap_or(0);
                    let mut cycle: Vec<String> = path[from..].to_vec();
                    cycle.push(n.to_owned());
                    return Err(format!(
                        "packages {} need each other: a cycle, so none of them is loaded",
                        cycle.join(" -> ")
                    ));
                }
                None => {}
            }
            let Some(d) = ed.use_packages.declared.get(n) else {
                return Err(format!("{n} is not declared"));
            };
            let at_root = path.is_empty();
            if !at_root {
                if let Some(why) = &d.blocked {
                    return Err(format!("its dependency {n}: {why}"));
                }
                match &d.phase {
                    Phase::Failed(why) => return Err(format!("its dependency {n}: {why}")),
                    Phase::Deleted => {
                        return Err(format!("its dependency {n} was deleted (package-install)"))
                    }
                    _ if d.decl.disabled || !ed.packages.enabled(n) => {
                        return Err(format!("its dependency {n} is disabled"))
                    }
                    Phase::Ready if ed.use_packages.installed.contains_key(n) => {}
                    _ => return Ok(false),
                }
                if let Load::Failed(why) = &d.load {
                    return Err(format!("its dependency {n} failed to load: {why}"));
                }
            }
            marks.insert(n.to_owned(), Mark::Open);
            path.push(n.to_owned());
            let deps = ed.direct_dependencies(n).map_err(|why| match at_root {
                true => why,
                false => format!("its dependency {n}: {why}"),
            })?;
            let mut all_here = true;
            for (dep, want) in deps {
                if !visit(ed, &dep, marks, path, order)? {
                    all_here = false;
                    continue;
                }
                if let Some(want) = want {
                    let version = ed
                        .use_packages
                        .installed
                        .get(&dep)
                        .and_then(|i| i.manifest.as_ref().ok())
                        .and_then(|m| m.version.clone())
                        .unwrap_or_else(|| "0".to_owned());
                    if !store::version_at_least(&version, &want) {
                        let at = ed
                            .use_packages
                            .installed
                            .get(&dep)
                            .map(|i| short(&i.commit).to_owned())
                            .unwrap_or_default();
                        return Err(format!(
                            "{n} needs {dep} {want} or later; {dep} at {at} is {version}"
                        ));
                    }
                }
            }
            path.pop();
            marks.insert(n.to_owned(), Mark::Done);
            if all_here {
                order.push(n.to_owned());
            }
            Ok(all_here)
        }
        let mut order = Vec::new();
        match visit(
            self,
            name,
            &mut BTreeMap::new(),
            &mut Vec::new(),
            &mut order,
        ) {
            Err(why) => Closure::Blocked(why),
            Ok(false) => Closure::Pending,
            Ok(true) => Closure::Ready(order),
        }
    }

    fn installed_content(&self, name: &str) -> Option<String> {
        self.use_packages
            .installed
            .get(name)
            .map(|i| i.content.hash.clone())
    }

    // ----- trust --------------------------------------------------------------------------

    /// Whether the owner trusts package `name`'s code as it is in the store now.
    pub fn package_trusted(&self, name: &str) -> bool {
        self.installed_content(name).is_some_and(|hash| {
            self.grants()
                .allows(&Grant::new(name, GrantKind::Code, hash))
        })
    }

    /// The grants file is read (or there is none): trust can be told.
    fn grants_settled(&self) -> bool {
        !self.grant_asks_unread()
    }

    /// The grants were read: what waited for them goes on.
    pub(crate) fn use_packages_grants_read(&mut self) {
        let names: Vec<String> = self.use_packages.installed.keys().cloned().collect();
        for name in names {
            self.activate_package(&name);
        }
    }

    /// Package `name` is here: load it (its dependencies first) if they are all trusted
    /// and it is wanted, or ask for trust.
    fn activate_package(&mut self, name: &str) {
        let Some(d) = self.use_packages.declared.get(name) else {
            return;
        };
        if d.decl.disabled || !self.use_packages.installed.contains_key(name) {
            return;
        }
        // What its manifest names waits for the owner's yes to fetch it (SEC-0095).
        if !self.grants_settled() || self.use_packages.fetch_asks.iter().any(|n| n == name) {
            return;
        }
        // A package only something needs is asked about, and loaded, with what needs it.
        if !d.owner && !d.wanted {
            return;
        }
        let order = match self.dependency_order(name) {
            Closure::Pending => return,
            Closure::Blocked(why) => {
                let Some(d) = self.use_packages.declared.get_mut(name) else {
                    return;
                };
                if d.blocked.as_deref() != Some(why.as_str()) {
                    d.blocked = Some(why.clone());
                    d.calls.clear();
                    if let Some(entry) = self.packages.lisp.get_mut(name) {
                        entry.error = Some(why.clone());
                    }
                    self.set_message(format!("use-package {name}: {why}"));
                }
                return;
            }
            Closure::Ready(order) => order,
        };
        let Some(d) = self.use_packages.declared.get_mut(name) else {
            return;
        };
        if d.blocked.take().is_some() {
            if let Some(entry) = self.packages.lisp.get_mut(name) {
                entry.error = None;
            }
        }
        let Some(d) = self.use_packages.declared.get(name) else {
            return;
        };
        let after = d.decl.after.clone();
        let eager =
            (!d.decl.lazy() && after.as_ref().is_none_or(|a| self.after_done(a))) || d.wanted;
        if order.iter().any(|n| !self.package_trusted(n)) {
            // A lazy package is asked about once fetched, so that its first use runs it.
            self.ask_package_trust(name);
            return;
        }
        if eager {
            self.load_in_order(name, &order);
        }
    }

    /// Load the first of `order` not loaded yet; the next waits for it (`package-loaded`).
    fn load_in_order(&mut self, name: &str, order: &[String]) {
        for n in order {
            let Some(d) = self.use_packages.declared.get(n) else {
                return;
            };
            match &d.load {
                Load::Loaded => continue,
                Load::Loading => return,
                Load::Failed(why) if n != name => {
                    let why = format!("its dependency {n} failed to load: {why}");
                    if let Some(d) = self.use_packages.declared.get_mut(name) {
                        d.blocked = Some(why);
                        d.calls.clear();
                    }
                    return;
                }
                Load::Failed(_) => return,
                Load::No => {
                    self.request_package_load(n);
                    return;
                }
            }
        }
    }

    /// Whether what `#:after` names has loaded.
    fn after_done(&self, after: &After) -> bool {
        match after {
            After::Package(n) => self.package_is_loaded(n),
            After::All(xs) => xs.iter().all(|x| self.after_done(x)),
            After::Any(xs) => xs.iter().any(|x| self.after_done(x)),
        }
    }

    /// Whether package `name` has loaded: one of the store when the runtime said so, any
    /// other when it is enabled.
    fn package_is_loaded(&self, name: &str) -> bool {
        match self.use_packages.declared.get(name) {
            Some(d) => d.load == Load::Loaded && self.packages.enabled(name),
            None => self.packages.enabled(name),
        }
    }

    /// Queue the question whether to trust package `name`, unless declined this session.
    fn ask_package_trust(&mut self, name: &str) {
        let Some(content) = self.installed_content(name) else {
            return;
        };
        if self
            .use_packages
            .declined
            .contains(&(name.to_owned(), content))
            || self.use_packages.asks.iter().any(|n| n == name)
        {
            return;
        }
        self.use_packages.asks.push(name.to_owned());
    }

    /// Whether a question about a package's trust waits to be asked.
    pub(crate) fn package_trust_pending(&self) -> bool {
        !self.use_packages.asks.is_empty()
    }

    /// The packages one question about `name` asks to trust: it and its dependencies not
    /// trusted yet, `name` first, each with its content hash.
    fn trust_set(&self, name: &str) -> Vec<(String, String)> {
        let order = match self.dependency_order(name) {
            Closure::Ready(order) => order,
            _ => vec![name.to_owned()],
        };
        let mut set: Vec<(String, String)> = order
            .into_iter()
            .rev()
            .filter(|n| !self.package_trusted(n))
            .filter_map(|n| self.installed_content(&n).map(|c| (n, c)))
            .collect();
        if let Some(at) = set.iter().position(|(n, _)| n == name) {
            let first = set.remove(at);
            set.insert(0, first);
        }
        set
    }

    /// One package as the trust question names it: "foo from SOURCE at v1 = abc (sha256:...),
    /// which asks to: ...".
    fn trust_line(&self, name: &str) -> Option<String> {
        let d = self.use_packages.declared.get(name)?;
        let i = self.use_packages.installed.get(name)?;
        let at = match (&d.local, &d.decl.pin) {
            (Some(_), _) => String::new(),
            (None, Some(pin)) if !pin.starts_with(short(&i.commit)) => {
                format!(" at {pin} = {}", short(&i.commit))
            }
            (None, _) => format!(" at {}", short(&i.commit)),
        };
        let from = match &d.local {
            Some(_) => format!("the directory {}", d.source.written),
            None => d.source.written.clone(),
        };
        let (grants, by_owner) = self
            .effective_grants(name)
            .unwrap_or_else(|_| (d.decl.grants.clone(), true));
        let mut wants: Vec<String> = grants.iter().map(DeclaredGrant::describe).collect();
        if wants.is_empty() {
            wants.push("nothing beyond its own directory".to_owned());
        } else if by_owner {
            // Its manifest asks for nothing: the owner's #:grants said it (R117).
            if let Some(last) = wants.last_mut() {
                last.push_str(" (declared by you)");
            }
        }
        // A program runs as itself: the question names it, and its interpreter (R122).
        let runs = match i.manifest.as_ref().ok().and_then(|m| m.runtime.as_ref()) {
            Some(runtime) => match &runtime.interpreter {
                Some(interpreter) => format!(
                    ", a program ({} run by {interpreter}) in a sandbox of its own",
                    runtime.program
                ),
                None => format!(", a program ({}) in a sandbox of its own", runtime.program),
            },
            None => String::new(),
        };
        Some(format!(
            "{name} from {from}{at} ({}){runs}, which asks to: {}",
            store::short_hash(&i.content.hash),
            wants.join("; ")
        ))
    }

    /// The question about package `name`, as the owner sees it: it and the dependencies it
    /// brings that are not trusted yet, all at once.
    pub fn package_trust_question(&self, name: &str) -> Option<String> {
        let set = self.trust_set(name);
        let first = self.trust_line(name)?;
        let others: Vec<String> = set
            .iter()
            .filter(|(n, _)| n != name)
            .filter_map(|(n, _)| self.trust_line(n))
            .collect();
        let local = self
            .use_packages
            .declared
            .get(name)
            .is_some_and(|d| d.local.is_some());
        let again = match local {
            true => " A change to its files asks again.",
            false => "",
        };
        Some(match others.is_empty() {
            true => format!("Trust package {first}?{again} "),
            false => format!(
                "Trust package {first}, and the packages it needs: {}?{again} ",
                others.join("; ")
            ),
        })
    }

    /// Ask the first waiting question about a package's trust, if nothing else is asked.
    /// Only a typed key answers it.
    pub(crate) fn package_trust_ask_next(&mut self) {
        if self.use_packages.asks.is_empty()
            || self.minibuffer().is_some()
            || !self.pending_keys().is_empty()
        {
            return;
        }
        let name = self.use_packages.asks.remove(0);
        let set = self.trust_set(&name);
        if set.is_empty() {
            self.activate_package(&name);
            return;
        }
        let Some(question) = self.package_trust_question(&name) else {
            return;
        };
        // Asked once: leaving the prompt is a no, until edom quits.
        for (n, content) in &set {
            self.use_packages
                .declined
                .insert((n.clone(), content.clone()));
        }
        let package = name.clone();
        let asked = set.clone();
        let prompt = Prompt::call(question, move |ed, answer| {
            match answer {
                "yes" | "session" => {
                    for (n, content) in asked.iter().rev() {
                        ed.trust_package(n, content, answer == "yes");
                    }
                    let names: Vec<&str> = asked.iter().map(|(n, _)| n.as_str()).collect();
                    let names = names.join(", ");
                    ed.set_message(match answer {
                        "yes" => format!("Trusted package {names} (revoke-grant takes it back)"),
                        _ => format!("Trusted package {names} until edom quits"),
                    });
                }
                _ => {
                    if let Some(d) = ed.use_packages.declared.get_mut(&package) {
                        d.calls.clear();
                        d.events.clear();
                    }
                    ed.set_message(format!(
                        "Package {package} does not run; package-trust asks again"
                    ));
                }
            }
            Ok(AfterPrompt::Done)
        })
        .candidates(vec![
            Candidate::annotated("no", "run none of it; not asked again until edom quits"),
            Candidate::annotated("yes", "trust this content, kept in the grants file"),
            Candidate::annotated("session", "trust this content until edom quits"),
        ])
        .require_match(true)
        .owner_only();
        if self.prompt(prompt).is_err() {
            for (n, content) in &set {
                self.use_packages
                    .declined
                    .remove(&(n.clone(), content.clone()));
            }
            self.use_packages.asks.insert(0, name);
        }
    }

    /// Trust package `name`'s content `content` (kept for good if `always`), with the
    /// grants its declaration names exactly, and load it if it is wanted. The owner's way
    /// is the question; this is it for the host and tests.
    pub fn trust_package(&mut self, name: &str, content: &str, always: bool) {
        self.grant(Grant::new(name, GrantKind::Code, content), always);
        if let Ok((grants, _)) = self.effective_grants(name) {
            for g in grants {
                if let DeclaredGrant::Exact(kind, target) = g {
                    self.grant(Grant::new(name, kind, target), always);
                }
            }
        }
        self.activate_package(name);
        let dependents: Vec<String> = self
            .use_packages
            .declared
            .get(name)
            .map(|d| d.needed_by.iter().cloned().collect())
            .unwrap_or_default();
        for dependent in dependents {
            self.activate_package(&dependent);
        }
    }

    // ----- loading ------------------------------------------------------------------------

    fn request_package_load(&mut self, name: &str) {
        let enabled = self.packages.enabled(name);
        let Some(d) = self.use_packages.declared.get_mut(name) else {
            return;
        };
        if d.load != Load::No || !self.use_packages.init_done {
            return;
        }
        if !enabled {
            d.calls.clear();
            return;
        }
        let Some(i) = self.use_packages.installed.get(name) else {
            return;
        };
        let main = match store::main_file(&i.content, name, d.decl.main.as_deref()) {
            Ok(main) => main,
            Err(why) => {
                d.load = Load::Failed(why.clone());
                d.calls.clear();
                self.set_message(format!("package {name}: {why}"));
                return;
            }
        };
        d.load = Load::Loading;
        let load = PackageLoad {
            name: name.to_owned(),
            dir: i.dir.to_string_lossy().into_owned(),
            main,
            files: i.content.files.clone(),
            grants: Vec::new(),
            runtime: i.manifest.as_ref().ok().and_then(|m| m.runtime.clone()),
        };
        let grants = self
            .grants()
            .saved_of(name)
            .into_iter()
            .filter(|g| matches!(g.kind, GrantKind::Net | GrantKind::File))
            .filter(|g| self.grants().declares(name, g.kind))
            .map(|g| (g.kind.as_str().to_owned(), g.target))
            .collect();
        self.use_packages.loads.push(PackageLoad { grants, ..load });
    }

    /// The packages the runtime is to load, for the host (protocol 12).
    pub fn take_package_loads(&mut self) -> Vec<PackageLoad> {
        std::mem::take(&mut self.use_packages.loads)
    }

    /// The runtime loaded package `name` (`package-loaded`), or failed to: run what waited.
    /// Stop waiting for a load of `name` that is out (it was disabled, or declared again
    /// from another source): the calls and events that waited for it are dropped, and the
    /// load's answer is then ignored (R89).
    pub(crate) fn use_package_forget_load(&mut self, name: &str) {
        if let Some(d) = self.use_packages.declared.get_mut(name) {
            if d.load == Load::Loading {
                d.load = Load::No;
                d.calls.clear();
                d.events.clear();
            }
        }
    }

    pub fn package_loaded(&mut self, name: &str, result: Result<(), WireError>) {
        let Some(d) = self.use_packages.declared.get_mut(name) else {
            return;
        };
        // Only a load that is out is answered: one for a package deleted, disabled or
        // declared again meanwhile binds no key and runs no call
        // (spec/packages-system/packages.md#R89).
        if d.load != Load::Loading {
            self.log_message(&format!(
                "package {name}: a load answered after it was no longer waited for; ignored"
            ));
            return;
        }
        let calls = std::mem::take(&mut d.calls);
        let events = std::mem::take(&mut d.events);
        if let Err(e) = result {
            d.load = Load::Failed(e.message.clone());
            if let Some(entry) = self.packages.lisp.get_mut(name) {
                entry.error = Some(format!("failed to load: {}", e.message));
            }
            self.set_message(format!("package {name} failed to load: {}", e.message));
            self.keymap_arrived(name, false);
            self.activate_all();
            return;
        }
        d.load = Load::Loaded;
        // Keys in the layers it brought.
        for bind in std::mem::take(&mut d.pending_binds) {
            if !self.has_layer(&bind.layer) {
                self.set_message(format!(
                    "use-package {name}: #:bind {}: package {name} has loaded but made no layer {}",
                    bind.key, bind.layer
                ));
                continue;
            }
            if let Err(e) = self.use_package_bind(&bind) {
                self.set_message(format!(
                    "use-package {name}: #:bind {}: {}",
                    bind.key, e.message
                ));
            }
        }
        // Keys that waited for a keymap it brings (`#:bind-keymap`).
        self.keymap_arrived(name, true);
        let now = self.use_packages.commands_seen;
        for call in calls {
            // Its buffer was killed while the package loaded: it would run in another.
            if call.buffer.is_some_and(|b| self.buf(b).is_err()) {
                continue;
            }
            if self.is_lazy_stub(&call.command) {
                self.set_message(format!(
                    "package {name} has loaded but does not define {}: check its #:commands",
                    call.command
                ));
                continue;
            }
            // The owner went on to another command meanwhile: running this one now would
            // act where they no longer are.
            if call.serial.is_some_and(|serial| serial != now) {
                self.set_message(format!("{name} loaded; run {} again", call.command));
                continue;
            }
            self.use_packages.calls_ready.push(call);
        }
        for (event, args) in events {
            let handlers: Vec<i64> = self
                .packages
                .hooks
                .lisp
                .iter()
                .filter(|h| h.event == event && h.package.as_deref() == Some(name))
                .map(|h| h.handler)
                .collect();
            if !handlers.is_empty() {
                self.queue_lisp_call(event, handlers, args);
            }
        }
        // Its code, and anyone's, hears that it has loaded (Emacs's after-load-functions).
        self.run_hook::<crate::package::event::AfterLoad>(
            vec![Value::Str(name.to_owned())],
            |ed, f| f(ed, name),
        );
        // What needed it, or waited for it (`#:after`), goes on.
        self.activate_all();
    }

    fn activate_all(&mut self) {
        let names: Vec<String> = self.use_packages.declared.keys().cloned().collect();
        for name in names {
            self.activate_package(&name);
        }
    }

    /// Commands that ran before their package had loaded, to run now that it has, and
    /// those hooks run. The session runs them as `M-x` would ([`Editor::run_lazy_call`]).
    pub fn take_lazy_calls(&mut self) -> Vec<LazyCall> {
        std::mem::take(&mut self.use_packages.calls_ready)
    }

    /// Run `call` as `M-x` would, in its buffer if it names one that is still there, for
    /// the principal that ran its stub (R49): the session keeps that principal acting
    /// ([`Editor::set_acting_principal`]) until a Lisp command it hands on has started.
    pub fn run_lazy_call(&mut self, call: LazyCall) -> crate::KeyOutcome {
        let here = self.current_buffer();
        let there = call.buffer.filter(|b| *b != here && self.buf(*b).is_ok());
        if let Some(b) = there {
            self.set_current(b);
        }
        let was = self.set_running_deferred(true);
        let outcome = self.with_chain(call.principal, call.chain, |ed| {
            ed.run_command_with_args(&call.command, call.prefix_arg, call.args)
        });
        self.set_running_deferred(was);
        if there.is_some() && self.buf(here).is_ok() {
            self.set_current(here);
        }
        outcome
    }

    /// A command is about to run, outside the minibuffer: the owner has moved on from
    /// what ran before.
    pub(crate) fn use_packages_command_starts(&mut self) {
        self.use_packages.commands_seen += 1;
    }

    /// Event `event` ran with `args`: load the packages it is a trigger of (`#:hook`), and
    /// run the functions `#:hook` pairs give it.
    pub(crate) fn use_package_hook_fired(&mut self, event: &str, args: &[Value]) {
        if self.use_packages.declared.is_empty() && self.use_packages.builtin.is_empty() {
            return;
        }
        let pairs = |decl: &Declaration| -> Vec<String> {
            decl.hook_fns
                .iter()
                .filter(|(h, _)| h == event)
                .map(|(_, f)| f.clone())
                .collect()
        };
        let mut buffer = None;
        let mut call_of = |ed: &Editor, command: String| {
            let b = *buffer.get_or_insert_with(|| ed.event_buffer(event, args));
            LazyCall {
                prefix_arg: command.ends_with("-mode").then_some(1),
                command,
                args: Vec::new(),
                buffer: Some(b),
                serial: None,
                // A pair the owner's init file declared: edom runs it, for nobody
                // that typed it (R49's note).
                principal: crate::principal::Principal::Core("use-package"),
                chain: Vec::new(),
            }
        };
        // edom's own packages: their command runs now.
        let builtin: Vec<(String, Vec<String>)> = self
            .use_packages
            .builtin
            .iter()
            .filter(|(_, d)| !d.disabled)
            .map(|(n, d)| (n.clone(), pairs(d)))
            .filter(|(_, fns)| !fns.is_empty())
            .collect();
        for (name, fns) in builtin {
            if !self.packages.enabled(&name) {
                continue;
            }
            for f in fns {
                let call = call_of(self, f);
                self.use_packages.calls_ready.push(call);
            }
        }
        let names: Vec<(String, Vec<String>)> = self
            .use_packages
            .declared
            .iter()
            .filter(|(_, d)| {
                !d.decl.disabled
                    && (!pairs(&d.decl).is_empty()
                        || (d.load == Load::No && d.decl.hooks.iter().any(|h| h == event)))
            })
            .map(|(n, d)| (n.clone(), pairs(&d.decl)))
            .collect();
        for (name, fns) in names {
            if !self.packages.enabled(&name) {
                continue;
            }
            let calls: Vec<LazyCall> = fns.into_iter().map(|f| call_of(self, f)).collect();
            let Some(d) = self.use_packages.declared.get_mut(&name) else {
                continue;
            };
            if d.load == Load::Loaded {
                self.use_packages.calls_ready.extend(calls);
                continue;
            }
            d.wanted = true;
            for call in calls {
                if d.calls.len() < 16 {
                    d.calls.push(call);
                }
            }
            if d.decl.hooks.iter().any(|h| h == event) && d.events.len() < 16 {
                d.events.push((event.to_owned(), args.to_vec()));
            }
            self.activate_package(&name);
        }
    }

    /// The declared packages that need package `name`, and whether the owner's init
    /// declared it himself (else it is only their dependency): where the Lisp host loads
    /// it, beside what needs it (spec/security/principals.md#R73).
    pub fn package_needed_by(&self, name: &str) -> (Vec<String>, bool) {
        match self.use_packages.declared.get(name) {
            Some(d) => (d.needed_by.iter().cloned().collect(), d.owner),
            None => (Vec::new(), true),
        }
    }

    // ----- what list-packages says ---------------------------------------------------------

    /// What `list-packages` says of package `name` if `use-package` fetches it.
    pub fn fetched_info(&self, name: &str) -> Option<FetchedInfo> {
        let d = self.use_packages.declared.get(name)?;
        let i = self.use_packages.installed.get(name);
        let i_commit = i.map(|i| match d.local {
            Some(_) => store::LOCAL.to_owned(),
            None => i.commit.clone(),
        });
        let trust = match i {
            None => "not fetched".to_owned(),
            Some(i) => {
                let grant = Grant::new(name, GrantKind::Code, i.content.hash.clone());
                if self.grants().saved().contains(&grant) {
                    "trusted".to_owned()
                } else if self.grants().allows(&grant) {
                    "trusted until edom quits".to_owned()
                } else {
                    "not trusted (package-trust)".to_owned()
                }
            }
        };
        let state = match (&d.phase, &d.load) {
            (Phase::Fetching, _) => match self.package_fetch_step(name) {
                Some(step) => format!("fetching: {step}"),
                None => "fetching".to_owned(),
            },
            (_, Load::Loaded) if d.update_failed.is_some() => format!(
                "loaded; the last update failed: {}",
                d.update_failed.as_deref().unwrap_or_default()
            ),
            (Phase::Ready, Load::No) if d.blocked.is_some() => {
                format!("not loaded: {}", d.blocked.as_deref().unwrap_or_default())
            }
            (Phase::Failed(why), _) => format!("failed: {why}"),
            (Phase::Deleted, _) => "deleted (package-install fetches it again)".to_owned(),
            (_, Load::Loaded) => "loaded".to_owned(),
            (_, Load::Loading) => "loading".to_owned(),
            (_, Load::Failed(why)) => format!("failed to load: {why}"),
            (Phase::Waiting, _) if self.use_packages.store.is_none() => {
                "not fetched (this run has no package directory)".to_owned()
            }
            (Phase::Waiting, _) => "not fetched".to_owned(),
            (Phase::Ready, Load::No) if d.decl.lazy() => {
                "not loaded (loads on first use)".to_owned()
            }
            (Phase::Ready, Load::No) if !d.owner => {
                "not loaded (loads with what needs it)".to_owned()
            }
            (Phase::Ready, Load::No) => match &d.decl.after {
                Some(after) if !self.after_done(after) => {
                    format!("not loaded (waits for {} to load)", after.describe())
                }
                _ => "not loaded".to_owned(),
            },
        };
        let needs = self
            .direct_dependencies(name)
            .map(|deps| deps.into_iter().map(|(n, _)| n).collect())
            .unwrap_or_default();
        Some(FetchedInfo {
            source: d.source.written.clone(),
            pin: d.decl.pin.clone(),
            commit: i_commit,
            content: i.map(|i| i.content.hash.clone()),
            trust,
            grants: self
                .effective_grants(name)
                .map_or_else(|_| d.decl.grants.clone(), |(g, _)| g)
                .iter()
                .map(DeclaredGrant::describe)
                .collect(),
            triggers: d
                .decl
                .triggers()
                .into_iter()
                .chain(d.decl.hooks.iter().cloned())
                .chain(d.decl.hook_fns.iter().map(|(h, _)| h.clone()))
                .fold(Vec::new(), |mut out, t| {
                    if !out.contains(&t) {
                        out.push(t);
                    }
                    out
                }),
            state,
            needs,
            needed_by: d.needed_by.iter().cloned().collect(),
            after: d.decl.after.as_ref().map(After::describe),
        })
    }

    // ----- commands -----------------------------------------------------------------------

    fn declared_names(&self) -> Vec<String> {
        self.use_packages.declared.keys().cloned().collect()
    }

    fn prompt_for_declared(&mut self, prompt: &str, command: &str) -> Result<(), WireError> {
        let names = self.declared_names();
        if names.is_empty() {
            return Err(error(
                "No package is declared with use-package and a #:source",
            ));
        }
        self.prompt(
            Prompt::new(
                prompt,
                crate::minibuffer::PromptAction::Command(command.to_owned()),
            )
            .candidates(names.into_iter().map(Candidate::new).collect())
            .require_match(true)
            .category(crate::minibuffer::Category::Packages),
        )
    }

    fn declared_or_error(&self, name: &str) -> Result<(), WireError> {
        if self.use_packages.declared.contains_key(name) {
            return Ok(());
        }
        Err(error(format!(
            "{name} is not a package use-package fetches (declare it with #:source)"
        )))
    }

    /// `package-install`: fetch package `name` again at its lock's commit (or its pin), the
    /// checkout made anew.
    pub fn package_install(&mut self, name: &str) -> Result<(), WireError> {
        self.declared_or_error(name)?;
        if self.use_packages.store.is_none() {
            return Err(error("This run has no package directory"));
        }
        if let Some(d) = self.use_packages.declared.get_mut(name) {
            if d.phase == Phase::Fetching {
                return Ok(());
            }
            d.phase = Phase::Waiting;
        }
        self.use_packages.installed.remove(name);
        self.start_fetch(name, JobKind::Install);
        self.set_message(format!("Fetching package {name}..."));
        Ok(())
    }

    /// `package-update`: fetch package `name`'s source and resolve its pin anew. The new
    /// content is trusted again before it runs; `package-rollback` goes back.
    pub fn package_update(&mut self, name: &str) -> Result<(), WireError> {
        self.declared_or_error(name)?;
        if self.use_packages.store.is_none() {
            return Err(error("This run has no package directory"));
        }
        if self
            .use_packages
            .declared
            .get(name)
            .is_some_and(|d| d.phase == Phase::Fetching)
        {
            return Ok(());
        }
        self.start_fetch(name, JobKind::Update);
        self.set_message(format!("Updating package {name}..."));
        Ok(())
    }

    /// `package-rollback`: back to the commit package `name` had before its last update.
    pub fn package_rollback(&mut self, name: &str) -> Result<(), WireError> {
        self.declared_or_error(name)?;
        if self
            .use_packages
            .declared
            .get(name)
            .is_some_and(|d| d.local.is_some())
        {
            return Err(error(format!(
                "package {name} is a #:load-path directory, used as it is: it has no versions"
            )));
        }
        if self
            .use_packages
            .locks
            .get(name)
            .and_then(|l| l.previous.as_ref())
            .is_none()
        {
            return Err(error(format!(
                "package {name} has no version to roll back to"
            )));
        }
        self.start_fetch(name, JobKind::Rollback);
        Ok(())
    }

    /// `package-delete`: take back everything package `name` registered, remove its files,
    /// its lock entry and its grants. Its code stays in the runtime until `reload-init`
    /// (a Racket module cannot be unloaded), with nothing left to reach it.
    pub fn package_delete(&mut self, name: &str) -> Result<(), WireError> {
        let declared = self.use_packages.declared.contains_key(name);
        let locked = self.use_packages.locks.contains_key(name);
        if !declared && !locked {
            return Err(error(format!(
                "{name} is not a package use-package fetched"
            )));
        }
        if self.packages.enabled(name) {
            self.refuse_while_needed(name)?;
            self.lisp_package_disable(name);
        }
        self.forget_store_package(name);
        if let Some(d) = self.use_packages.declared.get_mut(name) {
            d.phase = Phase::Deleted;
            d.load = Load::No;
            d.calls.clear();
            d.events.clear();
        }
        self.set_message(match declared {
            true => format!(
                "Package {name} deleted; the init still declares it, so package-install or \
                 reload-init fetches it again"
            ),
            false => format!("Package {name} deleted"),
        });
        Ok(())
    }

    /// Remove what package `name` of the store left: commands, keys, settings and hooks,
    /// its registry entry, its files, lock entry and grants.
    fn forget_store_package(&mut self, name: &str) {
        let commands: Vec<String> = self
            .commands
            .iter()
            .filter(|(_, c)| c.package.as_deref() == Some(name))
            .map(|(n, _)| n.clone())
            .collect();
        for command in commands {
            for (layer, seq) in self.keymaps.where_is(&command) {
                let _ = self.keymaps.unbind(&layer, seq.chords());
                let _ = self.keymaps.set_label(&layer, seq.chords(), None);
            }
            self.commands.remove(&command);
        }
        self.use_packages.stubs.retain(|_, p| p != name);
        self.lisp_settings_keep_aside(name);
        self.packages.lisp.remove(name);
        self.packages
            .hooks
            .lisp
            .retain(|h| h.package.as_deref() != Some(name));
        self.packages.disabled.retain(|d| d != name);
        self.use_packages.installed.remove(name);
        if self.use_packages.locks.remove(name).is_some() {
            self.write_lock();
        }
        if let Some(store) = self.use_packages.store.clone() {
            if let Err(why) = store::prune(&store, name, &[]) {
                self.set_message(format!("package {name}: {why}"));
            }
        }
        for grant in self.grants().saved_of(name) {
            self.revoke_grant(&grant);
        }
        self.use_packages.declined.retain(|(n, _)| n != name);
    }

    /// `package-autoremove`: delete the packages of the store the init no longer
    /// declares. Returns their names.
    pub fn package_autoremove(&mut self) -> Result<Vec<String>, WireError> {
        if !self.use_packages.init_done {
            return Err(error("The init files have not loaded yet"));
        }
        let mut names: BTreeSet<String> = self.use_packages.locks.keys().cloned().collect();
        if let Some(store) = &self.use_packages.store {
            if let Ok(entries) = std::fs::read_dir(store) {
                for entry in entries.flatten() {
                    let file = entry.file_name().to_string_lossy().into_owned();
                    if store::valid_name(&file) && entry.path().is_dir() {
                        names.insert(file);
                    }
                }
            }
        }
        let keep = self.packages_kept(&names);
        let gone: Vec<String> = names.into_iter().filter(|n| !keep.contains(n)).collect();
        for name in &gone {
            self.forget_store_package(name);
            self.use_packages.declared.remove(name);
        }
        Ok(gone)
    }

    /// The packages of the store to keep: those the owner declares and, through their
    /// manifests, all they need among `stored`.
    fn packages_kept(&self, stored: &BTreeSet<String>) -> BTreeSet<String> {
        let mut keep: BTreeSet<String> = self
            .use_packages
            .declared
            .iter()
            .filter(|(_, d)| d.owner)
            .map(|(n, _)| n.clone())
            .collect();
        let mut queue: Vec<String> = keep.iter().cloned().collect();
        while let Some(n) = queue.pop() {
            for dep in self.stored_manifest(&n).depends {
                if stored.contains(&dep.name) && keep.insert(dep.name.clone()) {
                    queue.push(dep.name);
                }
            }
        }
        keep
    }

    /// Package `name`'s manifest as the store has it: its checkout this run, or the one
    /// its lock names. Empty when there is none or it cannot be read.
    fn stored_manifest(&self, name: &str) -> Manifest {
        if let Some(i) = self.use_packages.installed.get(name) {
            return i.manifest.clone().unwrap_or_default();
        }
        let (Some(store), Some(lock)) = (
            self.use_packages.store.as_ref(),
            self.use_packages.locks.get(name),
        ) else {
            return Manifest::default();
        };
        let dir = store.join(name).join(&lock.commit);
        let main = self
            .use_packages
            .declared
            .get(name)
            .and_then(|d| d.decl.main.clone());
        let main = main.or_else(|| {
            [
                format!("{name}.rkt"),
                "main.rkt".to_owned(),
                format!("{name}.el"),
            ]
            .into_iter()
            .find(|f| dir.join(f).is_file())
        });
        main.and_then(|m| store::manifest_of(&dir, &m).ok())
            .unwrap_or_default()
    }

    /// `package-trust`: ask again whether to trust package `name` as it is now.
    pub fn package_trust_again(&mut self, name: &str) -> Result<(), WireError> {
        self.declared_or_error(name)?;
        let Some(content) = self.installed_content(name) else {
            return Err(error(format!("package {name} is not fetched yet")));
        };
        if self.package_trusted(name) {
            self.set_message(format!("Package {name} is trusted already"));
            return Ok(());
        }
        self.use_packages
            .declined
            .remove(&(name.to_owned(), content));
        if let Some(d) = self.use_packages.declared.get_mut(name) {
            if !d.decl.lazy() {
                d.wanted = true;
            }
        }
        self.ask_package_trust(name);
        Ok(())
    }
}

/// The arguments of `use-package-declare`, as the control Lisp sends them: NAME, SOURCE,
/// PIN, MAIN (`""` for none), GRANTS, COMMANDS, MODES, HOOKS (lists), DISABLED, FILE:LINE,
/// then LOAD-PATH (`""` for none), AFTER and BINDS. A HOOKS entry is a hook's name (it
/// loads the package) or `(HOOK FUNCTION)`; AFTER is a name, `()`, or a list whose head may
/// be `:all` or `:any`; BINDS is a list of `(LAYER KEY COMMAND)`, `(LAYER KEY KEYMAP
/// "keymap")` (`#:bind-keymap`) and `(LAYER KEY MAP "prefix-map" LABEL)` (bind-key's
/// `:prefix-map`, LABEL `""` for none); then LOAD, `"demand"` (`#:demand #t`), `"defer"`
/// (`#:defer #t`) or `""`.
pub fn declaration_of(args: &[Value], home: Option<&Path>) -> Result<Declaration, WireError> {
    let name =
        string_arg(args, 0).ok_or_else(|| bad("use-package-declare takes a package name first"))?;
    let what = format!("use-package {name}");
    let grants = match args.get(4) {
        None => Vec::new(),
        Some(v) if v.is_nil() => Vec::new(),
        Some(Value::List(items)) => items
            .iter()
            .map(|g| parse_grant(g, home).map_err(|why| bad(format!("{what}: {why}"))))
            .collect::<Result<Vec<_>, _>>()?,
        Some(_) => return Err(bad(format!("{what}: #:grants takes a list"))),
    };
    let mut grants = grants;
    grants.sort();
    grants.dedup();
    let word = |v: &Value| match v {
        Value::Str(s) if !s.is_empty() && !s.contains(char::is_whitespace) => Some(s.clone()),
        _ => None,
    };
    let mut hooks = Vec::new();
    let mut hook_fns = Vec::new();
    match args.get(7) {
        None => {}
        Some(v) if v.is_nil() => {}
        Some(Value::List(items)) => {
            for item in items {
                match item {
                    Value::List(pair) if pair.len() == 2 => {
                        match (word(&pair[0]), word(&pair[1])) {
                            (Some(h), Some(f)) => hook_fns.push((h, f)),
                            _ => {
                                return Err(bad(format!("{what}: #:hook takes (HOOK . FUNCTION)")))
                            }
                        }
                    }
                    other => match word(other) {
                        Some(h) => hooks.push(h),
                        None => {
                            return Err(bad(format!(
                                "{what}: #:hook takes hooks and (HOOK . FUNCTION), not {other:?}"
                            )))
                        }
                    },
                }
            }
        }
        Some(_) => return Err(bad(format!("{what}: #:hook takes a list"))),
    }
    let after = match args.get(11) {
        None => None,
        Some(v) if v.is_nil() => None,
        Some(v) => Some(after_of(v).map_err(|why| bad(format!("{what}: #:after {why}")))?),
    };
    let binds = match args.get(12) {
        None => Vec::new(),
        Some(v) if v.is_nil() => Vec::new(),
        Some(Value::List(items)) => items
            .iter()
            .map(|b| {
                let syntax = || bad(format!("{what}: #:bind takes (\"KEY\" . COMMAND)"));
                let Value::List(parts) = b else {
                    return Err(syntax());
                };
                let target = match (parts.get(3), parts.get(4)) {
                    (None, None) => BindTarget::Command,
                    (Some(Value::Str(kind)), None) if kind == "keymap" => BindTarget::Keymap,
                    (Some(Value::Str(kind)), label) if kind == "prefix-map" => {
                        BindTarget::PrefixMap(match label {
                            Some(Value::Str(l)) if !l.is_empty() => Some(l.clone()),
                            _ => None,
                        })
                    }
                    _ => return Err(syntax()),
                };
                match (parts.len() >= 3, parts.first().and_then(word), parts.get(1)) {
                    (true, Some(layer), Some(Value::Str(key))) if !key.is_empty() => {
                        match word(&parts[2]) {
                            Some(command) => Ok(Bind {
                                layer,
                                key: key.clone(),
                                command,
                                target,
                            }),
                            None => Err(syntax()),
                        }
                    }
                    _ => Err(syntax()),
                }
            })
            .collect::<Result<Vec<_>, _>>()?,
        Some(_) => return Err(bad(format!("{what}: #:bind takes a list"))),
    };
    // LOAD: "demand", "defer" or "" (decision 0137).
    let (demand, defer) = match string_arg(args, 13).as_deref() {
        Some("demand") => (true, false),
        Some("defer") => (false, true),
        _ => (false, false),
    };
    Ok(Declaration {
        demand,
        defer,
        source: string_arg(args, 1),
        pin: string_arg(args, 2),
        main: string_arg(args, 3),
        grants,
        commands: strings_arg(args, 5, &format!("{what}: #:commands"))?,
        modes: strings_arg(args, 6, &format!("{what}: #:modes"))?,
        hooks,
        hook_fns,
        binds,
        after,
        load_path: string_arg(args, 10),
        disabled: matches!(args.get(8), Some(Value::Bool(true))),
        at: string_arg(args, 9),
        name,
    })
}

/// `#:after` as sent: a name; a list of them (all of them); `(":all" ...)`, `(":any" ...)`.
fn after_of(v: &Value) -> Result<After, String> {
    match v {
        Value::Str(s) if s.starts_with(':') => Err(format!("{s} heads a list: (:all a b)")),
        Value::Str(s) if !s.is_empty() && !s.contains(char::is_whitespace) => {
            Ok(After::Package(s.clone()))
        }
        Value::List(items) => {
            let (any, rest) = match items.first() {
                Some(Value::Str(s)) if s == ":any" => (true, &items[1..]),
                Some(Value::Str(s)) if s == ":all" => (false, &items[1..]),
                _ => (false, &items[..]),
            };
            if rest.is_empty() {
                return Err("names no package".to_owned());
            }
            let xs = rest.iter().map(after_of).collect::<Result<Vec<_>, _>>()?;
            Ok(match any {
                true => After::Any(xs),
                false => After::All(xs),
            })
        }
        other => Err(format!("takes package names, not {other:?}")),
    }
}

fn name_or_prompt(
    ed: &mut Editor,
    inv: &Invocation,
    prompt: &str,
) -> Result<Option<String>, WireError> {
    match inv.args.first() {
        Some(Value::Str(s)) if !s.is_empty() => Ok(Some(s.clone())),
        _ => {
            ed.prompt_for_declared(prompt, &inv.command)?;
            Ok(None)
        }
    }
}

pub(crate) fn install(ed: &mut Editor) {
    // ("NAME" "SOURCE" ["PIN"] [(POWER ...)]): strings, and the powers' list.
    static RECIPE: crate::package::SettingKind = crate::package::SettingKind::Any;
    static RECIPE_LIST: crate::package::SettingKind = crate::package::SettingKind::ListOf(&RECIPE);
    ed.define_core_setting(
        crate::settings::spec(
            PACKAGE_RECIPES,
            crate::package::SettingKind::ListOf(&RECIPE_LIST),
            Value::nil(),
            "Where the Elisp libraries a fetched Elisp package's Package-Requires: names come \
             from, each as (\"NAME\" \"SOURCE\" [\"PIN\"] [(POWER ...)]), SOURCE as \
             use-package's #:source and the powers what the library needs when its header \
             has no Edom-Powers: (setopt package-recipes '((\"dash\" \"github:magnars/dash.el\") \
             (\"envrc\" \"github:purcell/envrc\" \"\" ((process \"direnv\"))))). Such a library \
             is fetched with the package, trusted in its question and loaded first; one \
             elisp-lite has built in (cl-lib, subr-x, ...) is not.",
        ),
        None,
    );
    ed.define_core_setting(
        crate::settings::spec(
            FETCH_TIMEOUT,
            crate::package::SettingKind::Int,
            Value::Int(DEFAULT_FETCH_TIMEOUT),
            "Seconds each run of git may take when use-package fetches a package (clone, fetch, \
             checkout). Past it git is stopped and the fetch fails, saying so; the package \
             keeps the version it had.",
        ),
        None,
    );
    ed.define_command(
        Command::new(
            "use-package-declare",
            Effect::External,
            "What (use-package NAME ...) in the control Lisp runs: declare a package, to fetch \
         from its #:source, trust and load, or edom's own to configure (decision 0065). Its \
         arguments are the declaration's parts; write use-package rather than this.",
            here!(),
        )
        .run(|ed, inv| {
            let decl = declaration_of(&inv.args, ed.broker().files().home_dir().as_deref())?;
            ed.use_package(decl)
        }),
    );
    ed.define_command(
        Command::new(
            "package-install",
            Effect::External,
            "Fetch a package use-package declares again, at the commit packages.lock records (or \
         at its #:pin), its checkout made anew: what restores a checkout changed on disk.",
            here!(),
        )
        .run(
            |ed, inv| match name_or_prompt(ed, inv, "Install package: ")? {
                Some(name) => ed.package_install(&name),
                None => Ok(()),
            },
        ),
    );
    ed.define_command(
        Command::new(
            "package-update",
            Effect::External,
            "Fetch a package's source and resolve its #:pin anew (a branch moves on; a tag or \
         commit stays). New content asks for trust again before it runs; package-rollback \
         goes back to the version before.",
            here!(),
        )
        .run(
            |ed, inv| match name_or_prompt(ed, inv, "Update package: ")? {
                Some(name) => ed.package_update(&name),
                None => Ok(()),
            },
        ),
    );
    ed.define_command(
        Command::new(
            "package-update-all",
            Effect::External,
            "package-update every package use-package fetches.",
            here!(),
        )
        .run(|ed, _| {
            for name in ed.declared_names() {
                ed.package_update(&name)?;
            }
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "package-rollback",
            Effect::External,
            "Put a package back at the commit it had before its last package-update, as \
         packages.lock records it. Content trusted before needs no question.",
            here!(),
        )
        .run(
            |ed, inv| match name_or_prompt(ed, inv, "Roll back package: ")? {
                Some(name) => ed.package_rollback(&name),
                None => Ok(()),
            },
        ),
    );
    ed.define_command(
        Command::new(
            "package-delete",
            Effect::External,
            "Delete a package use-package fetched: its commands, keys, settings and hooks go, and \
         its files, its line of packages.lock and its grants. A package the init still \
         declares is fetched again by package-install or reload-init.",
            here!(),
        )
        .run(
            |ed, inv| match name_or_prompt(ed, inv, "Delete package: ")? {
                Some(name) => ed.package_delete(&name),
                None => Ok(()),
            },
        ),
    );
    ed.define_command(
        Command::new(
            "package-autoremove",
            Effect::External,
            "Delete every fetched package the init files no longer declare.",
            here!(),
        )
        .run(|ed, _| {
            let gone = ed.package_autoremove()?;
            ed.set_message(match gone.is_empty() {
                true => "No package to remove".to_owned(),
                false => format!("Removed {}", gone.join(", ")),
            });
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "package-trust",
            Effect::External,
            "Ask again whether to trust a package's code as it is in the store (after a no, or \
         after an update).",
            here!(),
        )
        .run(
            |ed, inv| match name_or_prompt(ed, inv, "Trust package: ")? {
                Some(name) => ed.package_trust_again(&name),
                None => Ok(()),
            },
        ),
    );
}
