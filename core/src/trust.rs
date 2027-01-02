//! Workspace trust: code from a directory runs only once the owner has trusted that
//! directory (docs/design/decisions/security.md, SEC-0001 to SEC-0005).
//!
//! - **What needs it.** Every program that runs code a directory controls: language servers
//!   (rust-analyzer builds build scripts and proc macros, `lake serve` elaborates the
//!   lakefile), direnv (an `.envrc` is a shell script), jj and git (a repository's
//!   configuration can name programs: `core.fsmonitor`, filters, hooks), Agda (type checking
//!   runs the file's macros), helia (its build runs a project's code blocks; `sync.sh` is the
//!   project's own script). Such a command says so ([`ProcessCommand::runs_code_from`]) and the
//!   process choke point refuses it for a directory that is not trusted
//!   ([`crate::process`]); each feature also asks before it gets there.
//! - **Roots.** Trust is given to a directory and covers everything below it. Paths are
//!   compared after symbolic links are resolved, so a link into a trusted tree is trusted
//!   and a link out of it is not.
//! - **Kept** in a file, one directory per line ([`Editor::set_trust_file`]; the app's is
//!   `~/Library/Application Support/edom/trust`, mode 0600, sealed like the grants and
//!   read once the seal is in: SEC-0109). Nothing is trusted until the owner says so: the
//!   file is never seeded. A run without a file (tests, scripted runs) keeps what it is
//!   told in memory.
//! - **Asking.** A feature that needs trust for a directory that has none queues a
//!   question; the next time the editor is idle between commands it is asked in the
//!   minibuffer: "~/src/foo is not trusted: rust-analyzer would run its build scripts. Trust
//!   it?" with `no`, `yes` (kept) and `session` (until edom quits). Nothing waits for the
//!   answer. A question is asked once per directory and session: `no`, or leaving the
//!   prompt, is remembered until edom quits, and the features stay off there quietly.
//! - **One yes is every feature** (spec/security/grants-trust.md#R62). Trust is per
//!   directory, so the question says that trusting lets all of them run the directory's
//!   code, whatever reason asked; and a feature that first runs under that trust in a
//!   session, for a reason the owner was not asked about, says so once in the echo area.
//! - **Wide roots** (R63). A proposed root that is the home folder, above it, a whole disk,
//!   Downloads, Desktop, Documents or a temporary folder is named as such in the question,
//!   and `project` (trust only the nearest project, the default there) is offered; so it is
//!   when the root holds the asking file's project below it.
//! - **Later projects** (R64). The trust file keeps when each root was trusted. A project
//!   (a directory holding `.jj`, `.git` or a project marker) made below a root after that
//!   time, by its birth time, is not covered by it: it is asked about as a root of its own.
//! - **Only the owner.** `trust-directory` takes no arguments: it always asks in the
//!   minibuffer, so a Lisp command can at most put the question.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use edom_protocol::{BufferId, Effect, WireError};

use crate::command::Command;
use crate::editor::Editor;
use crate::files::PathCompletion;
use crate::fs::FileAccess;
use crate::here;
use crate::minibuffer::{AfterPrompt, Candidate, Prompt};

/// Error kind of a feature refused because its directory is not trusted.
pub const NOT_TRUSTED: &str = "not-trusted";

/// The longest trust file read.
const MAX_TRUST_FILE: u64 = 1 << 20;

/// The purpose of the trust file, in its seal.
pub(crate) const TRUST_PURPOSE: &str = "trusted-directories";

/// The first line of the trust file.
const TRUST_FILE_HEADER: &str = "# edom: directories whose code may run (trust-directory). One \
     absolute path per line, a tab, and when it was trusted (seconds since 1970, UTC).";

/// Wall time now, in seconds since the Unix epoch (UTC): when a root is trusted (R64).
fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Whether `dir` covers a directory: of the roots that cover it, the first that no project
/// made below it later keeps from it ([`Trust::cover`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Cover {
    /// Trusted, by this root.
    Trusted(PathBuf),
    /// Below `root`, but in `project`, which was made after `root` was trusted (R64).
    Newer { root: PathBuf, project: PathBuf },
    /// Below no root.
    Untrusted,
}

/// `path` with symbolic links resolved by `resolve`. A path that does not exist (yet) is
/// resolved as far as it exists, and the rest is added without `.` and `..`.
fn canonical_with(path: &Path, resolve: &dyn Fn(&Path) -> Option<PathBuf>) -> PathBuf {
    if let Some(real) = resolve(path) {
        return real;
    }
    let path = crate::fs::normalize(path);
    let mut rest = Vec::new();
    let mut at = path.as_path();
    while let Some(parent) = at.parent() {
        if let Some(name) = at.file_name() {
            rest.push(name.to_owned());
        }
        if let Some(real) = resolve(parent) {
            let mut out = real;
            for name in rest.iter().rev() {
                out.push(name);
            }
            return out;
        }
        at = parent;
    }
    path
}

/// `path` with symbolic links resolved on the system's file system
/// ([`Trust::allows`] resolves through the editor's).
pub fn canonical(path: &Path) -> PathBuf {
    canonical_with(path, &|p| std::fs::canonicalize(p).ok())
}

#[derive(Debug, Default)]
struct State {
    /// Trusted and kept in the trust file. Resolved paths.
    saved: Vec<PathBuf>,
    /// Trusted until edom quits.
    session: Vec<PathBuf>,
    /// Asked about and not trusted, this session.
    declined: Vec<PathBuf>,
    /// When each saved and session root was trusted, wall time in seconds (R64).
    since: HashMap<PathBuf, i64>,
    /// The Lisp packages whose programs may run a project's code wherever it is
    /// ([`TRUSTED_CODE_PACKAGES`], R65).
    packages: std::collections::BTreeSet<String>,
}

/// The directories the owner trusts. Cheap to clone: every copy is the same list, shared by
/// the process choke point on every thread.
#[derive(Clone, Default)]
pub struct Trust {
    state: Arc<Mutex<State>>,
    /// The file system paths are resolved on: the editor's ([`Editor::set_file_system`]),
    /// the system's until one is set.
    files: Arc<Mutex<Option<FileAccess>>>,
}

impl std::fmt::Debug for Trust {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Trust")
            .field("state", &self.lock())
            .finish()
    }
}

/// Whether `path` is at or below one of `roots`, by components. A remote root covers only
/// remote names of its identity below its local name; a local root never covers a remote
/// name, and a remote root never a local path (spec/platform/remote-files.md#R111).
fn under(path: &Path, roots: &[PathBuf]) -> bool {
    match remote_of(path) {
        Some(name) => roots
            .iter()
            .filter_map(|root| remote_of(root))
            .any(|root| root.covers(&name)),
        None => roots
            .iter()
            .filter(|root| !crate::remote::path_looks_remote(root))
            .any(|root| path.starts_with(root)),
    }
}

/// The remote name `path`'s text is, if it is one.
fn remote_of(path: &Path) -> Option<crate::remote::RemoteName> {
    if !crate::remote::path_looks_remote(path) {
        return None;
    }
    match crate::remote::FileName::parse(path.to_str()?).ok()? {
        crate::remote::FileName::Remote(name) => Some(name),
        crate::remote::FileName::Local(_) => None,
    }
}

impl Trust {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Resolve paths on `files` from now on.
    pub(crate) fn set_files(&self, files: FileAccess) {
        *self.files.lock().unwrap_or_else(PoisonError::into_inner) = Some(files);
    }

    /// `path` resolved ([`canonical`]) on the editor's file system.
    pub fn resolve(&self, path: &Path) -> PathBuf {
        // A remote directory is resolved on its host, never here (R111, R112).
        if crate::remote::path_looks_remote(path) {
            return remote_of(path).map_or_else(
                || path.to_path_buf(),
                |name| PathBuf::from(name.to_string()),
            );
        }
        let files = self
            .files
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        match files {
            Some(files) => canonical_with(path, &|p| files.canonicalize(p).ok()),
            None => canonical(path),
        }
    }

    /// Whether code from `dir` may run: `dir` is at or below a trusted directory, and in no
    /// project made below it after it was trusted (R64). A relative path is never trusted.
    pub fn allows(&self, dir: &Path) -> bool {
        if !dir.is_absolute() {
            return false;
        }
        matches!(self.cover(&self.resolve(dir)), Cover::Trusted(_))
    }

    /// Whether the owner lets `package`'s programs run code from any directory (R65).
    pub(crate) fn package_allowed(&self, package: &str) -> bool {
        self.lock().packages.contains(package)
    }

    /// What covers the resolved `dir` (see [`Cover`]).
    pub(crate) fn cover(&self, dir: &Path) -> Cover {
        // The roots are copied out: the look at the disk is not made under the lock.
        let roots: Vec<(PathBuf, Option<i64>)> = {
            let state = self.lock();
            state
                .saved
                .iter()
                .chain(state.session.iter())
                .filter(|root| under(dir, std::slice::from_ref(root)))
                .map(|root| (root.clone(), state.since.get(root).copied()))
                .collect()
        };
        let mut newer = None;
        for (root, since) in roots {
            match since.and_then(|since| self.newer_project(dir, &root, since)) {
                None => return Cover::Trusted(root),
                Some(project) => {
                    if newer.is_none() {
                        newer = Some(Cover::Newer { root, project });
                    }
                }
            }
        }
        newer.unwrap_or(Cover::Untrusted)
    }

    /// The metadata of `path` on the editor's file system (the system's until one is set).
    fn stat(&self, path: &Path) -> Option<crate::fs::Metadata> {
        let files = self
            .files
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        match files {
            Some(files) => files.metadata(path).ok(),
            None => crate::fs::FileSystem::metadata(&crate::fs::RealFs, path).ok(),
        }
    }

    /// Whether `dir` holds `.jj`, `.git` or a project marker (`Cargo.toml`, ...): a project
    /// of its own (R63, R64).
    pub(crate) fn is_project(&self, dir: &Path) -> bool {
        if crate::remote::path_looks_remote(dir) {
            return false;
        }
        crate::pickers::PROJECT_VCS
            .iter()
            .chain(crate::pickers::PROJECT_MARKERS.iter())
            .any(|name| self.stat(&dir.join(name)).is_some())
    }

    /// The outermost project below `root` (not `root` itself) and at or above the resolved
    /// `dir` whose directory was made after `since` (its birth time; one the file system
    /// does not keep is taken as older), if any (R64).
    fn newer_project(&self, dir: &Path, root: &Path, since: i64) -> Option<PathBuf> {
        if crate::remote::path_looks_remote(dir) {
            return None;
        }
        let mut found = None;
        for at in dir.ancestors() {
            if at == root || !at.starts_with(root) {
                break;
            }
            let made_later = self
                .stat(at)
                .and_then(|meta| meta.created)
                .is_some_and(|born| born > since);
            if made_later && self.is_project(at) {
                found = Some(at.to_owned());
            }
        }
        found
    }

    /// The trusted directories, resolved, each with whether it is kept in the trust file.
    pub fn roots(&self) -> Vec<(PathBuf, bool)> {
        let state = self.lock();
        let mut roots: Vec<(PathBuf, bool)> = state
            .saved
            .iter()
            .map(|r| (r.clone(), true))
            .chain(state.session.iter().map(|r| (r.clone(), false)))
            .collect();
        roots.sort();
        roots
    }

    /// Trust `dir` (resolved), kept in the file if `save` and its name can be kept there
    /// ([`keepable`]; else until edom quits). Returns the resolved directory.
    fn add(&self, dir: &Path, save: bool) -> PathBuf {
        let dir = self.resolve(dir);
        let save = save && keepable(&dir);
        let mut state = self.lock();
        state.declined.retain(|d| !d.starts_with(&dir));
        state.session.retain(|d| *d != dir);
        state.saved.retain(|d| *d != dir);
        // Trusted now: what is below it now is covered, what is made later is asked about.
        state.since.insert(dir.clone(), now_secs());
        if save {
            state.saved.push(dir.clone());
        } else {
            state.session.push(dir.clone());
        }
        dir
    }

    /// Stop trusting `dir` itself (not a directory above it). Whether it was trusted.
    fn remove(&self, dir: &Path) -> bool {
        let dir = self.resolve(dir);
        let mut state = self.lock();
        let before = state.saved.len() + state.session.len();
        state.saved.retain(|d| *d != dir);
        state.session.retain(|d| *d != dir);
        state.since.remove(&dir);
        before != state.saved.len() + state.session.len()
    }

    /// Whether the owner was asked about `dir`, or a directory above it, this session and did
    /// not trust it.
    pub fn declined(&self, dir: &Path) -> bool {
        under(&self.resolve(dir), &self.lock().declined)
    }

    fn decline(&self, dir: &Path) {
        let dir = self.resolve(dir);
        let mut state = self.lock();
        if !state.declined.contains(&dir) {
            state.declined.push(dir);
        }
    }

    /// Take back the decline of `dir` itself: a project below it was trusted on its own, and
    /// the others below it are asked about again (R63's `project`).
    fn undecline(&self, dir: &Path) {
        let dir = self.resolve(dir);
        self.lock().declined.retain(|d| *d != dir);
    }

    /// What the trust file says.
    fn saved_text(&self) -> String {
        let state = self.lock();
        let mut text = String::from(TRUST_FILE_HEADER);
        text.push('\n');
        let mut saved = state.saved.clone();
        saved.sort();
        // Only names that read back as themselves, one per line (R36), each with when it
        // was trusted (R64): a keepable name holds no tab.
        for dir in saved.iter().filter(|dir| keepable(dir)) {
            let since = state.since.get(dir).copied().unwrap_or_else(now_secs);
            text.push_str(&format!("{}\t{since}\n", dir.to_string_lossy()));
        }
        text
    }

    /// The directories kept in the trust file, resolved.
    fn saved(&self) -> Vec<PathBuf> {
        self.lock().saved.clone()
    }

    /// Bring the file's `text`, as another edom may have written it since this one last
    /// read or wrote it (`baseline`), into what is kept: what this run trusted since then is
    /// added, what it stopped trusting is taken out, and the rest is the file's, so that a
    /// directory another run stopped trusting is not written back (spec/shell/app.md#R115,
    /// decision 0036).
    fn merge_saved(&self, text: &str, baseline: &[PathBuf]) {
        let disk = Trust::default();
        disk.load_text(text);
        let disk_since = disk.lock().since.clone();
        let disk = disk.saved();
        let mut state = self.lock();
        let added: Vec<PathBuf> = state
            .saved
            .iter()
            .filter(|dir| !baseline.contains(dir))
            .cloned()
            .collect();
        let removed: Vec<PathBuf> = baseline
            .iter()
            .filter(|dir| !state.saved.contains(dir))
            .cloned()
            .collect();
        let mut merged: Vec<PathBuf> = disk
            .into_iter()
            .filter(|dir| !removed.contains(dir) && !added.contains(dir))
            .collect();
        // The file's roots keep the file's times; what this run added, its own.
        for dir in &merged {
            if let Some(since) = disk_since.get(dir) {
                state.since.insert(dir.clone(), *since);
            }
        }
        merged.extend(added);
        // Kept in the file now: not also for the session only.
        state.session.retain(|dir| !merged.contains(dir));
        state.saved = merged;
    }

    /// Take the directories of a trust file's `text`, in place of those saved before. Lines
    /// that are empty, comments or not absolute paths are skipped, and so is a line whose
    /// time (after a tab) is not a number. Returns whether a line had no time: an older
    /// edom's, taken as trusted now, so that projects made under it from now on are asked
    /// about (R64); the file is then written again with the times.
    fn load_text(&self, text: &str) -> bool {
        let now = now_secs();
        let mut untimed = false;
        let mut saved = Vec::new();
        let mut since = HashMap::new();
        for line in text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
        {
            let (name, time) = match line.rsplit_once('\t') {
                Some((name, time)) => match time.trim().parse::<i64>() {
                    Ok(time) => (name.trim_end(), Some(time)),
                    Err(_) => continue,
                },
                None => (line, None),
            };
            let path = Path::new(name);
            if !path.is_absolute() {
                continue;
            }
            // A remote root by its canonical name; a line that looks remote and is not
            // one is skipped (spec/platform/remote-files.md#R113).
            if crate::remote::path_looks_remote(path)
                && !remote_of(path).is_some_and(|name| name.is_canonical())
            {
                continue;
            }
            // As written: it was resolved when it was trusted, and a link that stands at
            // it now does not carry the trust elsewhere (spec/security/grants-trust.md#R53).
            let path = crate::fs::normalize(path);
            untimed |= time.is_none();
            since.insert(path.clone(), time.unwrap_or(now));
            saved.push(path);
        }
        let mut state = self.lock();
        state.saved = saved;
        let session = state.session.clone();
        state.since.retain(|dir, _| session.contains(dir));
        state.since.extend(since);
        untimed
    }
}

/// Whether `dir`'s name can be kept in the trust file and read back as itself: valid UTF-8,
/// no control character (a line feed would make it two lines), no white space at its ends
/// (spec/security/grants-trust.md#R36).
pub(crate) fn keepable(dir: &Path) -> bool {
    dir.to_str()
        .is_some_and(|name| name.trim() == name && !name.chars().any(char::is_control))
}

/// At most this many trust questions wait, each with at most this many reasons
/// (spec/security/grants-trust.md#R32).
const TRUST_ASKS_MAX: usize = 64;
const TRUST_REASONS_MAX: usize = 8;

/// A question waiting to be asked.
#[derive(Debug, Clone)]
struct Ask {
    /// The directory the owner is asked to trust.
    root: PathBuf,
    /// What would run there, one phrase per feature.
    reasons: Vec<String>,
    /// The directory that asked, resolved.
    dir: PathBuf,
    /// The nearest project at or above `dir` and below `root`, if any (R63).
    project: Option<PathBuf>,
    /// The trusted root `root` is below, when `root` is a project made there later (R64).
    below: Option<PathBuf>,
}

/// How many (root, feature) pairs are told of once a session (R62); past it nothing more is
/// said.
const TOLD_MAX: usize = 256;

/// The feature a reason names: the words before " would " ("rust-analyzer" of
/// "rust-analyzer would run its build scripts and proc macros").
fn feature_of(reason: &str) -> &str {
    reason.split(" would ").next().unwrap_or(reason)
}

/// What the question says every feature trusting a directory lets run its code (R62).
const EVERY_FEATURE: &str = "Trusting it lets all of these run its code: language servers, \
     LaTeX builds, Agda, helia, git and jj, :! and terminal-run, and direnv once you allow it.";

/// The editor's side of trust: where it is kept, and the questions waiting.
#[derive(Debug, Default)]
pub(crate) struct TrustAsks {
    file: Option<PathBuf>,
    /// The file is not read yet: the host has yet to name it
    /// ([`Editor::wait_for_trust_file`]), or the seal it is read with is coming. Meanwhile
    /// nothing saved is trusted and no question about trust is asked.
    unread: bool,
    /// The file did not read and could not be moved aside: it is not written over.
    broken: bool,
    pending: Vec<Ask>,
    /// What the file held when this run last read or wrote it: a write keeps what another
    /// run changed in it since ([`Trust::merge_saved`]).
    baseline: Vec<PathBuf>,
    /// The features already said to run under each trusted root this session (R62): `None`
    /// is every feature (a root the host or a test trusted, with no owner to tell).
    told: Vec<(PathBuf, Option<String>)>,
}

fn not_trusted(message: impl Into<String>) -> WireError {
    WireError::new(NOT_TRUSTED, message)
}

/// The setting that names the Lisp packages trusted to run a project's code in any
/// directory (spec/security/grants-trust.md#R65).
pub const TRUSTED_CODE_PACKAGES: &str = "trusted-code-packages";

impl Editor {
    /// Whether [`TRUSTED_CODE_PACKAGES`] names `package`; the choke point is told what the
    /// setting says now.
    pub(crate) fn package_runs_code_anywhere(&self, package: &str) -> bool {
        let packages = match self.setting_value(TRUSTED_CODE_PACKAGES) {
            Some(edom_protocol::Value::List(items)) => items
                .into_iter()
                .filter_map(|v| match v {
                    edom_protocol::Value::Str(s) => Some(s),
                    _ => None,
                })
                .collect(),
            _ => std::collections::BTreeSet::new(),
        };
        let trusted = packages.contains(package);
        self.trust().lock().packages = packages;
        trusted
    }

    /// The directories the owner trusts.
    pub fn trust(&self) -> &Trust {
        self.broker.processes().trust()
    }

    /// Whether code from `dir` may run ([`Trust::allows`]).
    pub fn is_trusted(&self, dir: &Path) -> bool {
        self.trust().allows(dir)
    }

    /// The host will name the trust file ([`Editor::set_trust_file`]) once it knows whether
    /// the seal comes: until the file is read, nothing saved is trusted and no question
    /// about trust is asked (what asks meanwhile is asked once it is read, if it is still
    /// not trusted then).
    pub fn wait_for_trust_file(&mut self) {
        self.broker.trust_asks.unread = true;
    }

    /// Keep the trusted directories in `file` from now on, and read the ones it lists; `None`
    /// keeps them in memory only (the default). A missing file trusts nothing. In a run
    /// with a seal (SEC-0109) the file is sealed like the grants and read once the seal is
    /// here ([`Editor::set_web_file_seal`]); a file an older build wrote plain is taken
    /// once, sealed at once, and its directories are shown to the owner.
    pub fn set_trust_file(&mut self, file: Option<PathBuf>) -> Result<(), WireError> {
        self.broker.trust_asks.file = file.clone();
        if file.is_none() {
            self.broker.trust_asks.unread = false;
            return Ok(());
        }
        self.broker.trust_asks.unread = true;
        self.read_trust_file()
    }

    /// Read the trust file if it waited for the seal and the seal is settled.
    pub(crate) fn trust_file_unsealed(&mut self) {
        if let Err(error) = self.read_trust_file() {
            self.set_message(error.message);
        }
    }

    fn read_trust_file(&mut self) -> Result<(), WireError> {
        if !self.broker.trust_asks.unread || !self.web_seal_settled() {
            return Ok(());
        }
        if self.broker.trust_asks.file.is_none() {
            return Ok(());
        }
        self.broker.trust_asks.unread = false;
        // No key this run: the file is neither read nor written; what is trusted is kept
        // until edom quits (spec/security/grants-trust.md#R43).
        if self.owner_files_unsealed_off() {
            self.broker.trust_asks.file = None;
            return Ok(());
        }
        let Some(file) = self.broker.trust_asks.file.clone() else {
            return Ok(());
        };
        // What the host trusted meanwhile is kept, with what the file says.
        let meanwhile: Vec<PathBuf> = self
            .trust()
            .roots()
            .into_iter()
            .filter_map(|(root, saved)| saved.then_some(root))
            .collect();
        let read = self.read_sealed_once_plain(&file, TRUST_PURPOSE, MAX_TRUST_FILE);
        let mut reseal = !meanwhile.is_empty();
        let result = match read {
            Ok(Some((text, plain))) => {
                // A root kept with no time (an older edom's) is trusted from now (R64), and
                // the file is written with the times.
                if self.trust().load_text(&text) && self.web_seal_ready() {
                    reseal = true;
                }
                self.broker.trust_asks.baseline = self.trust().saved();
                if plain && self.web_seal_ready() {
                    reseal = true;
                    let roots: Vec<String> = self
                        .trust()
                        .roots()
                        .iter()
                        .map(|(root, _)| self.abbreviate_name(root))
                        .collect();
                    if !roots.is_empty() {
                        self.set_message(format!(
                            "The trusted directories in {} were kept plain by an older edom \
                             and are sealed now; check that each is yours \
                             (list-trusted-directories): {}",
                            self.abbreviate_name(&file),
                            roots.join(", ")
                        ));
                    }
                }
                Ok(())
            }
            // None yet: a sealed empty one is written at once, so that a plain file put
            // there later is never taken (it would be refused as untagged).
            Ok(None) => {
                self.trust().load_text("");
                self.broker.trust_asks.baseline.clear();
                reseal = self.web_seal_ready();
                Ok(())
            }
            Err(why) => {
                self.trust().load_text("");
                self.broker.trust_asks.baseline.clear();
                // Never written over (FILES-0017): moved aside, unless the key is only
                // missing this run, when it is left as it is and nothing is written.
                let aside = if self.web_seal_unavailable() {
                    String::new()
                } else {
                    match self.broker.files().move_aside_broken(&file) {
                        Ok(moved) => format!("; it was moved to {}", moved.display()),
                        Err(_) => {
                            self.broker.trust_asks.broken = true;
                            String::new()
                        }
                    }
                };
                Err(not_trusted(format!(
                    "Cannot read the trusted directories from {}: {why}{aside}; nothing is \
                     trusted until you trust it again (M-x trust-directory)",
                    file.display()
                )))
            }
        };
        for root in meanwhile {
            self.trust().add(&root, true);
        }
        if reseal {
            if let Err(error) = self.save_trust() {
                self.set_message(error.message);
            }
        }
        self.trust_changed();
        result
    }

    /// The file the trusted directories are kept in.
    pub fn trust_file(&self) -> Option<&Path> {
        self.broker.trust_asks.file.as_deref()
    }

    /// Whether the trusted directories are not read yet ([`Editor::wait_for_trust_file`]).
    pub fn trust_file_unread(&self) -> bool {
        self.broker.trust_asks.unread
    }

    fn save_trust(&mut self) -> Result<(), WireError> {
        let Some(file) = self.broker.trust_asks.file.clone() else {
            return Ok(());
        };
        // Written once the file is read, with what was trusted meanwhile.
        if self.broker.trust_asks.unread {
            return Ok(());
        }
        // A file that did not read and could not be moved aside is not written over.
        if self.broker.trust_asks.broken {
            return Err(not_trusted(format!(
                "Cannot write {}: it could not be read, and is kept as it is; trusted until \
                 edom quits",
                file.display()
            )));
        }
        // Another edom may have written the file since (two runs when the one-edom lock
        // could not be taken): what it changed is kept, not written over. A file that does
        // not read now is written as before.
        if self.web_seal_ready() {
            let baseline = self.broker.trust_asks.baseline.clone();
            if let Ok(text) = self.read_sealed_strict(&file, TRUST_PURPOSE, MAX_TRUST_FILE) {
                let sorted = |mut dirs: Vec<PathBuf>| {
                    dirs.sort();
                    dirs
                };
                let before = sorted(self.trust().saved());
                self.trust()
                    .merge_saved(text.as_deref().unwrap_or(""), &baseline);
                // What another run stopped trusting is not trusted here either: the
                // features running there are told.
                if sorted(self.trust().saved()) != before {
                    self.trust_changed();
                }
            }
        }
        let text = self.trust().saved_text();
        // With backups of what was there (FILES-0017).
        if self.web_seal_settled() {
            self.broker.files().keep_backups(&file, text.len() as u64);
        }
        self.write_sealed(&file, TRUST_PURPOSE, &text)
            .map_err(|why| not_trusted(format!("Cannot write {}: {why}", file.display())))?;
        self.broker.trust_asks.baseline = self.trust().saved();
        Ok(())
    }

    /// Trust `dir` and everything below it: kept in the trust file if `save`, else until
    /// edom quits. The features waiting for it start, and none says so (there is no owner to
    /// tell, R62). For the host and tests; the owner's way is the command
    /// `trust-directory`.
    pub fn trust_directory(&mut self, dir: &Path, save: bool) -> Result<PathBuf, WireError> {
        self.trust_root(dir, save, None)
    }

    /// [`Editor::trust_directory`], the features in `told` (each a reason's feature) taken
    /// as told already: the others say so in the echo area when they first run there
    /// (R62). `None` is every feature.
    fn trust_root(
        &mut self,
        dir: &Path,
        save: bool,
        told: Option<Vec<String>>,
    ) -> Result<PathBuf, WireError> {
        let dir = self.absolute(dir);
        let root = self.trust().add(&dir, save);
        // Before the features start, which say what they run.
        let told_list = &mut self.broker.trust_asks.told;
        match told {
            None if told_list.len() < TOLD_MAX => told_list.push((root.clone(), None)),
            None => {}
            Some(features) => {
                for feature in features {
                    if told_list.len() < TOLD_MAX {
                        told_list.push((root.clone(), Some(feature)));
                    }
                }
            }
        }
        if save {
            self.save_trust()?;
        }
        self.broker
            .trust_asks
            .pending
            .retain(|ask| !ask.root.starts_with(&root));
        self.trust_changed();
        Ok(root)
    }

    /// What the echo area says once `root` is trusted to be kept: that it is, or that its
    /// name cannot be kept and it is trusted until edom quits (R36); and, when `root` is
    /// not itself a project, what that covers (R64).
    fn trusted_message(&self, root: &Path) -> String {
        let shown = crate::unicode::shown_name(&self.abbreviate_name(root), 200);
        let mut message = if keepable(root) {
            format!("Trusted {shown}")
        } else {
            format!(
                "{shown} is trusted until edom quits: its name cannot be kept in the trust file"
            )
        };
        if !crate::remote::path_looks_remote(root) && !self.trust().is_project(root) {
            message.push_str(
                ". It is not one project: the projects in it now may run their code, and one \
                 put in it later is asked about first",
            );
        }
        message
    }

    /// Say once a session that `reason`'s feature runs under `root`'s trust, unless the
    /// owner was asked about it or it was said already (R62).
    fn tell_trusted(&mut self, root: &Path, reason: &str) {
        let feature = feature_of(reason);
        let told = &self.broker.trust_asks.told;
        let said = told
            .iter()
            .any(|(at, what)| at == root && (what.is_none() || what.as_deref() == Some(feature)));
        if said || told.len() >= TOLD_MAX {
            return;
        }
        self.broker
            .trust_asks
            .told
            .push((root.to_owned(), Some(feature.to_owned())));
        let shown = crate::unicode::shown_name(&self.abbreviate_name(root), 200);
        let what = crate::unicode::shown_name(&reason.replacen(" would ", " can ", 1), 200);
        self.set_message(format!("{shown} is trusted, so {what}"));
    }

    /// The nearest project at or above the resolved `dir` and below `root` (R63).
    fn nearest_project(&self, dir: &Path, root: &Path) -> Option<PathBuf> {
        if crate::remote::path_looks_remote(dir) {
            return None;
        }
        dir.ancestors()
            .take_while(|at| *at != root && at.starts_with(root))
            .find(|at| self.trust().is_project(at))
            .map(Path::to_owned)
    }

    /// What the question says of `root` when it is wider than a project (R63): the home
    /// folder, above it, a whole disk, Downloads, Desktop, Documents or a temporary folder.
    fn wide_root(&self, root: &Path) -> Option<&'static str> {
        if crate::remote::path_looks_remote(root) {
            return None;
        }
        if root == Path::new("/") {
            return Some("is the whole disk");
        }
        if root.parent() == Some(Path::new("/Volumes")) {
            return Some("is a whole disk");
        }
        if let Some(home) = self.broker.files().home_dir() {
            let home = self.trust().resolve(&home);
            if root == home {
                return Some("is your home folder");
            }
            if home.starts_with(root) {
                return Some("holds your home folder");
            }
            for (name, what) in [
                ("Downloads", "is your downloads folder"),
                ("Desktop", "is your desktop"),
                ("Documents", "is your documents folder"),
            ] {
                if root == home.join(name) {
                    return Some(what);
                }
            }
        }
        let temporary = [
            std::env::temp_dir(),
            PathBuf::from("/tmp"),
            PathBuf::from("/private/tmp"),
            PathBuf::from("/var/tmp"),
            PathBuf::from("/private/var/tmp"),
        ];
        if temporary
            .iter()
            .any(|dir| root == dir || root == self.trust().resolve(dir))
        {
            return Some("is a temporary folder");
        }
        None
    }

    /// Stop trusting `dir`. Whether it was trusted. The features that run code there are
    /// told (`trust-changed-hook`), and stop what they run there (the language servers,
    /// spec/packages/lsp.md R38).
    pub fn untrust_directory(&mut self, dir: &Path) -> Result<bool, WireError> {
        if self.broker.trust_asks.unread {
            return Err(not_trusted(
                "The trusted directories are not read yet (the key that seals them is \
                 being read); try again in a moment",
            ));
        }
        let dir = self.absolute(dir);
        let removed = self.trust().remove(&dir);
        if removed {
            // Told before the file is written, which may fail: the trust is gone either way.
            self.trust_changed();
            self.save_trust()?;
        }
        Ok(removed)
    }

    /// The directory to propose trusting for `dir`: its project, or itself.
    pub(crate) fn trust_root_for(&self, dir: &Path) -> PathBuf {
        // A remote directory's project is found on its host: until then, itself (R112).
        if crate::remote::path_looks_remote(dir) {
            return dir.to_owned();
        }
        self.project_of(dir)
            .filter(|root| dir.starts_with(root))
            .unwrap_or_else(|| dir.to_owned())
    }

    /// Whether code from `dir` may run. If not, and the owner has not been asked this
    /// session, ask whether to trust `dir`'s project, saying that `reason` would run there
    /// ("rust-analyzer would run its build scripts"). Never waits for the answer.
    pub fn trusted_or_ask(&mut self, dir: &Path, reason: &str) -> bool {
        if !dir.is_absolute() {
            return false;
        }
        let resolved = self.trust().resolve(dir);
        let newer = match self.trust().cover(&resolved) {
            Cover::Trusted(root) => {
                self.tell_trusted(&root, reason);
                return true;
            }
            Cover::Newer { root, project } => Some((root, project)),
            Cover::Untrusted => None,
        };
        if self.trust().declined(dir) {
            return false;
        }
        // A project made below a trusted root after it was trusted is asked about as a root
        // of its own (R64).
        let (root, below) = match newer {
            Some((parent, project)) => (project, Some(parent)),
            None => (self.trust().resolve(&self.trust_root_for(dir)), None),
        };
        if let Some(ask) = self
            .broker
            .trust_asks
            .pending
            .iter_mut()
            .find(|ask| resolved.starts_with(&ask.root))
        {
            // At most 8 reasons a question (R32).
            if !ask.reasons.iter().any(|r| r == reason) && ask.reasons.len() < TRUST_REASONS_MAX {
                ask.reasons.push(reason.to_owned());
            }
            return false;
        }
        // At most 64 roots wait: past that nothing more is queued (R32).
        if self.broker.trust_asks.pending.len() >= TRUST_ASKS_MAX {
            return false;
        }
        let project = self.nearest_project(&resolved, &root);
        self.broker.trust_asks.pending.push(Ask {
            root,
            reasons: vec![reason.to_owned()],
            dir: resolved,
            project,
            below,
        });
        false
    }

    /// The error a feature refused for want of trust in `dir` answers with.
    pub fn untrusted_error(&self, dir: &Path, what: &str) -> WireError {
        not_trusted(format!(
            "{} is not trusted, so {what} does not run there (M-x trust-directory)",
            self.abbreviate_name(dir)
        ))
    }

    /// Whether a question about trust waits to be asked.
    pub fn trust_question_pending(&self) -> bool {
        !self.broker.trust_asks.pending.is_empty()
            || self.packages_question_pending()
            || self.package_trust_pending()
            || self.library_question_pending()
            || self.package_fetch_pending()
            || self.grant_question_pending()
            || self.web_certificate_question_pending()
    }

    /// Ask the first waiting question, about trust or else about a grant
    /// ([`crate::grants`]), if no prompt is open and no key sequence is half typed. Called
    /// between commands and after background work.
    pub(crate) fn trust_ask_next(&mut self) {
        // Nothing is asked before the trusted directories are read: the answer may be in
        // them.
        if self.broker.trust_asks.unread {
            return;
        }
        if self.broker.trust_asks.pending.is_empty() {
            self.packages_ask_next();
            self.package_fetch_ask_next();
            self.package_trust_ask_next();
            self.library_approval_ask_next();
            self.grants_ask_next();
            self.web_certificate_ask_next();
            return;
        }
        if self.minibuffer().is_some() || !self.pending_keys().is_empty() {
            return;
        }
        let ask = self.broker.trust_asks.pending.remove(0);
        if self.is_trusted(&ask.root) {
            return;
        }
        // Asked once: leaving the prompt is a no, until edom quits.
        self.trust().decline(&ask.root);
        // The root and the reasons shown cleaned and cut (R33).
        let abbreviated = self.abbreviate_name(&ask.root);
        let mut shown = crate::unicode::shown_name(&abbreviated, 200);
        if shown != abbreviated {
            shown.push_str(" (the name holds characters that are not shown)");
        }
        let reasons: Vec<String> = ask
            .reasons
            .iter()
            .map(|reason| crate::unicode::shown_name(reason, 200))
            .collect();
        let shown_of =
            |ed: &Editor, dir: &Path| crate::unicode::shown_name(&ed.abbreviate_name(dir), 200);
        let mut question = format!("{shown} is not trusted: {}.", reasons.join("; "));
        // A project made below a trusted root later (R64).
        if let Some(parent) = &ask.below {
            question.push_str(&format!(
                " It was made in {} after you trusted that, so it is asked about on its own.",
                shown_of(self, parent)
            ));
        }
        // A root wider than the project (R63): said, and the project alone offered, as the
        // first answer when the root is the home folder or the like.
        let wide = self.wide_root(&ask.root);
        let nearer = match wide {
            Some(_) => ask
                .project
                .clone()
                .or_else(|| (ask.dir != ask.root).then(|| ask.dir.clone()))
                // Never another wide one (`~/Downloads` itself).
                .filter(|nearer| self.wide_root(nearer).is_none()),
            None => ask.project.clone(),
        };
        match wide {
            Some(what) => question.push_str(&format!(
                " {shown} {what}: trusting it trusts every project in it."
            )),
            None if nearer.is_some() => {
                question.push_str(" Trusting it trusts every project in it.");
            }
            None => {}
        }
        if let Some(nearer) = &nearer {
            question.push_str(&format!(" project trusts only {}.", shown_of(self, nearer)));
        }
        // One yes is every feature (R62).
        question.push(' ');
        question.push_str(EVERY_FEATURE);
        question.push_str(" Trust it? ");
        let features: Vec<String> = ask
            .reasons
            .iter()
            .map(|reason| feature_of(reason).to_owned())
            .collect();
        let root = ask.root.clone();
        let only = nearer.clone();
        let prompt = Prompt::call(question, move |ed, answer| {
            let shown = ed.abbreviate_name(&root);
            match (answer, &only) {
                ("yes", _) => {
                    let root = ed.trust_root(&root, true, Some(features.clone()))?;
                    let message = ed.trusted_message(&root);
                    ed.set_message(message);
                }
                ("session", _) => {
                    ed.trust_root(&root, false, Some(features.clone()))?;
                    ed.set_message(format!("Trusted {shown} until edom quits"));
                }
                ("project", Some(project)) => {
                    // The others below the root are asked about again, each on its own.
                    ed.trust().undecline(&root);
                    let project = ed.trust_root(project, true, Some(features.clone()))?;
                    let message = ed.trusted_message(&project);
                    ed.set_message(message);
                }
                _ => {
                    ed.set_message(format!("{shown} stays untrusted until edom quits"));
                    ed.packages_trust_declined(&root);
                }
            }
            Ok(AfterPrompt::Done)
        });
        let mut candidates = vec![
            Candidate::annotated("no", "run nothing from it this session"),
            Candidate::annotated("yes", "trust it from now on"),
            Candidate::annotated("session", "trust it until edom quits"),
        ];
        if let Some(nearer) = &nearer {
            let candidate = Candidate::annotated(
                "project",
                format!("trust only {} from now on", shown_of(self, nearer)),
            );
            if wide.is_some() {
                candidates.insert(0, candidate);
            } else {
                candidates.push(candidate);
            }
        }
        let prompt = prompt
            .candidates(candidates)
            .keep_order()
            .require_match(true)
            // Only a key he types answers it, and not one typed as it appeared (SEC-0086).
            .owner_only();
        if self.prompt(prompt).is_err() {
            self.broker.trust_asks.pending.insert(0, ask);
        }
    }

    /// Something became trusted, or stopped being: start what waited for it, stop what
    /// runs where trust is gone.
    fn trust_changed(&mut self) {
        self.packages_trust_changed();
    }

    /// `trust-directory`: ask for a directory, starting at the current buffer's project.
    fn prompt_trust_directory(&mut self, buffer: BufferId) -> Result<(), WireError> {
        let root = self.project_root(buffer);
        let mut initial = self.abbreviate_name(&root);
        if !initial.ends_with('/') {
            initial.push('/');
        }
        let dir = self.default_directory(buffer);
        let completion = PathCompletion { dir: dir.clone() };
        let prompt = Prompt::call("Trust directory: ", move |ed, answer| {
            if answer.trim().is_empty() {
                return Err(not_trusted("No directory given"));
            }
            let path = ed.expand_path(answer, &dir);
            let is_dir = ed
                .broker
                .files()
                .metadata(&path)
                .is_ok_and(|m| m.kind == crate::fs::FileKind::Dir);
            if !is_dir {
                return Err(not_trusted(format!(
                    "{} is not a directory",
                    ed.abbreviate_name(&path)
                )));
            }
            let root = ed.trust_root(&path, true, Some(Vec::new()))?;
            let message = ed.trusted_message(&root);
            ed.set_message(message);
            Ok(AfterPrompt::Done)
        })
        .keep_order()
        .completion(completion)
        .initial_input(initial)
        // Only a key the owner typed answers it (spec/security/grants-trust.md#R37).
        .owner_only();
        self.prompt(prompt)
    }

    fn prompt_untrust_directory(&mut self) -> Result<(), WireError> {
        let roots = self.trust().roots();
        if roots.is_empty() {
            return Err(not_trusted("No directory is trusted"));
        }
        let candidates = roots
            .iter()
            .map(|(root, saved)| {
                Candidate::annotated(
                    root.to_string_lossy(),
                    if *saved { "kept" } else { "until edom quits" },
                )
            })
            .collect();
        let prompt = Prompt::call("Stop trusting directory: ", |ed, answer| {
            let path = PathBuf::from(answer);
            let shown = ed.abbreviate_name(&path);
            if ed.untrust_directory(&path)? {
                ed.set_message(format!("{shown} is not trusted any more"));
            } else {
                ed.set_message(format!("{shown} was not trusted"));
            }
            Ok(AfterPrompt::Done)
        })
        .candidates(candidates)
        .require_match(true)
        .owner_only();
        self.prompt(prompt)
    }

    /// `list-trusted-directories`: the trusted directories in the buffer
    /// `*trusted directories*`.
    fn list_trusted_directories(&mut self) -> Result<(), WireError> {
        let roots = self.trust().roots();
        let mut text = String::new();
        match self.trust_file() {
            Some(file) => text.push_str(&format!("Kept in {}\n\n", self.abbreviate_name(file))),
            None => text.push_str("Kept in memory only\n\n"),
        }
        if roots.is_empty() {
            text.push_str("No directory is trusted.\n");
        }
        for (root, saved) in roots {
            text.push_str(&self.abbreviate_name(&root));
            if !saved {
                text.push_str("  (until edom quits)");
            }
            text.push('\n');
        }
        const NAME: &str = "*trusted directories*";
        let existing = self.find_buffer(NAME);
        let id = match existing {
            Some(id) => id,
            None => {
                let id = self.create_text_node(self.workspace, NAME, "")?;
                self.set_buffer_read_only(id, true)?;
                id
            }
        };
        if let Some(leaf) = self.tree.buffer_mut(id) {
            leaf.replace_all(&text);
            leaf.set_point(0);
        }
        self.tree.note_text(id);
        self.switch_to_buffer(id)
    }
}

pub(crate) fn install(ed: &mut Editor) {
    static PACKAGE: crate::package::SettingKind = crate::package::SettingKind::Str;
    ed.define_core_setting(
        crate::settings::spec(
            TRUSTED_CODE_PACKAGES,
            crate::package::SettingKind::ListOf(&PACKAGE),
            edom_protocol::Value::nil(),
            "Lisp packages whose programs may run a project's code in any directory, trusted \
             or not, so that they never ask (trust-directory): (setopt trusted-code-packages \
             '(\"edom-lamd\")). Such a package still runs only the programs it was granted. \
             Opening a stranger's project and running the package's commands there runs that \
             project's code.",
        )
        .owner_only(),
        None,
    );
    ed.define_command(
        Command::new(
            "trust-directory",
            Effect::External,
            "Trust a directory and everything below it, so that edom may run code from it: \
             language servers (rust-analyzer's build scripts and proc macros, lake's lakefile), \
             direnv's .envrc, jj and git with the repository's configuration, Agda, helia. Asks \
             for the directory, starting at the current project; kept in edom's trust file.",
            here!(),
        )
        .run(|ed, inv| ed.prompt_trust_directory(inv.buffer)),
    );
    ed.define_command(
        Command::new(
            "untrust-directory",
            Effect::External,
            "Stop trusting a directory chosen from the trusted ones. Programs already running \
             there keep running until they end.",
            here!(),
        )
        .run(|ed, _| ed.prompt_untrust_directory()),
    );
    ed.define_command(
        Command::new(
            "list-trusted-directories",
            Effect::Local,
            "Show the directories edom trusts to run code from, in *trusted directories*.",
            here!(),
        )
        .run(|ed, _| ed.list_trusted_directories()),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: security/grants-trust#R20, security/grants-trust#R22
    #[test]
    fn a_root_covers_what_is_below_it_and_nothing_beside_it() {
        let trust = Trust::default();
        assert!(!trust.allows(Path::new("/nowhere/a")));
        trust.add(Path::new("/nowhere/a"), true);
        assert!(trust.allows(Path::new("/nowhere/a")));
        assert!(trust.allows(Path::new("/nowhere/a/b/c")));
        assert!(trust.allows(Path::new("/nowhere/a/b/../c")));
        assert!(!trust.allows(Path::new("/nowhere/ab")));
        assert!(!trust.allows(Path::new("/nowhere/a/../b")));
        assert!(!trust.allows(Path::new("/nowhere")));
        assert!(
            !trust.allows(Path::new("a")),
            "relative paths are never trusted"
        );
        assert!(trust.remove(Path::new("/nowhere/a/")));
        assert!(!trust.allows(Path::new("/nowhere/a/b")));
    }

    // spec: security/grants-trust#R20
    #[test]
    fn symbolic_links_are_resolved_before_comparing() {
        let made = std::env::temp_dir().join(format!("edom-trust-{}", std::process::id()));
        std::fs::create_dir_all(&made).unwrap();
        let base = std::fs::canonicalize(&made).unwrap();
        let trusted = base.join("trusted");
        let other = base.join("other");
        std::fs::create_dir_all(trusted.join("sub")).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        std::os::unix::fs::symlink(&other, trusted.join("out")).unwrap();
        std::os::unix::fs::symlink(trusted.join("sub"), other.join("in")).unwrap();
        let trust = Trust::default();
        trust.add(&trusted, false);
        assert!(trust.allows(&trusted.join("sub")));
        assert!(
            !trust.allows(&trusted.join("out")),
            "a link out of a trusted tree"
        );
        assert!(
            trust.allows(&other.join("in")),
            "a link into a trusted tree"
        );
        assert!(trust.allows(&other.join("in/not-yet")));
        std::fs::remove_dir_all(&made).unwrap();
    }

    /// A saved root replaced by a link covers nothing, and the file keeps it as written
    /// (spec/security/grants-trust.md#R53).
    // spec: security/grants-trust#R53
    #[test]
    fn a_saved_root_replaced_by_a_link_trusts_nothing() {
        let made = std::env::temp_dir().join(format!("edom-trust-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&made);
        std::fs::create_dir_all(&made).unwrap();
        let base = std::fs::canonicalize(&made).unwrap();
        let project = base.join("proj");
        let elsewhere = base.join("downloads");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &project).unwrap();
        let trust = Trust::default();
        trust.load_text(&format!("# edom\n{}\n", project.display()));
        assert!(!trust.allows(&elsewhere), "the link carried the trust");
        assert!(!trust.allows(&project));
        assert!(trust
            .saved_text()
            .contains(&format!("{}\t", project.display())));
        assert!(!trust.saved_text().contains("downloads"));
        std::fs::remove_dir_all(&made).unwrap();
    }

    // spec: security/grants-trust#R25
    #[test]
    fn the_file_keeps_saved_roots_only() {
        let trust = Trust::default();
        trust.add(Path::new("/nowhere/kept"), true);
        trust.add(Path::new("/nowhere/session"), false);
        let text = trust.saved_text();
        assert!(text.starts_with("# edom"));
        assert!(text.contains("/nowhere/kept\t"));
        assert!(!text.contains("session"));
        let again = Trust::default();
        again.load_text(&format!("{text}\nrelative/path\n  \n# /nowhere/comment\n"));
        assert_eq!(again.roots(), vec![(PathBuf::from("/nowhere/kept"), true)]);
    }

    /// Each kept root has when it was trusted; a line of an older edom without one is taken
    /// as trusted now and said so (the file is then written again), and a line whose time
    /// is not a number is skipped (spec/security/grants-trust.md#R64).
    // spec: security/grants-trust#R64
    #[test]
    fn the_file_keeps_when_each_root_was_trusted() {
        let trust = Trust::default();
        assert!(!trust.load_text("# edom\n/nowhere/a\t1000\n/nowhere/b\tsoon\n"));
        assert_eq!(trust.roots(), vec![(PathBuf::from("/nowhere/a"), true)]);
        assert!(trust.saved_text().contains("/nowhere/a\t1000\n"));
        let before = now_secs();
        assert!(trust.load_text("/nowhere/old\n"), "an untimed line is said");
        let since = trust.lock().since.get(Path::new("/nowhere/old")).copied();
        assert!(since.is_some_and(|t| t >= before), "{since:?}");
        assert!(trust
            .saved_text()
            .contains(&format!("/nowhere/old\t{}", since.unwrap())));
    }

    // spec: security/grants-trust#R21
    #[test]
    fn declining_covers_below_and_trusting_clears_it() {
        let trust = Trust::default();
        trust.decline(Path::new("/nowhere/p"));
        assert!(trust.declined(Path::new("/nowhere/p/q")));
        assert!(!trust.declined(Path::new("/nowhere/x")));
        trust.add(Path::new("/nowhere/p"), false);
        assert!(!trust.declined(Path::new("/nowhere/p/q")));
    }
}
