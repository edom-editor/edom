//! Files: buffers that visit a file, and the commands that open, save, revert and kill them.
//!
//! All file access goes through [`crate::fs::FileAccess`]. See docs/design/decisions/files.md.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use edom_protocol::{BufferId, Effect, TxnSource, Value, WireError};

use crate::command::Command;
use crate::command::Invocation;
use crate::editor::{Editor, GLOBAL_LAYER};
use crate::evil::EVIL_LEADER_LAYER;
use crate::fs::{normalize, FileAccess, FileKind, FileSystem, FsError, FsErrorKind, Metadata};
use crate::here;
use crate::minibuffer::{
    AfterPrompt, Candidate, Category, CompletionSource, Prompt, PromptAction, BAD_INPUT,
};

/// Error kind: a file could not be read or written, or is not something to edit.
pub const FILE_ERROR: &str = "file-error";
/// Error kind: the buffer does not visit a file.
pub const NO_FILE: &str = "no-file";

/// Files longer than this are not opened unless [`Editor::set_max_file_size`] says
/// otherwise. A file is read and decoded on the calling thread, so this bounds how long a
/// load can hold up input (docs/design/decisions/files.md, FILES-0006).
pub const DEFAULT_MAX_FILE_SIZE: u64 = 8 * 1024 * 1024;

/// At most this many entries of a directory are offered as completions.
const MAX_DIR_ENTRIES: usize = 10_000;

/// A directory is listed on the editor's thread up to this many entries; one with more is
/// listed again, whole, on a thread of its own, and its first entries are offered until
/// that is done (decision 0116). Listing 10,000 entries took 7 ms on the editor's thread.
pub const SYNC_DIR_ENTRIES: usize = 1_000;

pub(crate) const KILL_DISCARD: &str = "kill-buffer-discard-changes";

/// How the lines of a file end on disk. In the buffer a line always ends with a line feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineEnding {
    /// `\n`. Also used for files that mix endings: their carriage returns stay in the text.
    Lf,
    /// `\r\n` on every line. Removed on load and put back on save.
    Crlf,
}

/// The file a buffer visits.
#[derive(Debug, Clone)]
pub(crate) struct FileInfo {
    /// Absolute, without `.` and `..`, as the user named it.
    path: PathBuf,
    /// `path` with symbolic links resolved, to recognise the same file under another name.
    canonical: PathBuf,
    line_ending: LineEnding,
    /// Whether the file existed when it was visited or has been written since.
    pub(crate) on_disk: bool,
}

/// A file read as buffer text, and what it was on disk when it was read.
pub(crate) struct Loaded {
    pub(crate) text: String,
    pub(crate) line_ending: LineEnding,
    pub(crate) metadata: Metadata,
    /// The hash of its bytes, when it is small enough to hash
    /// ([`crate::auto_revert::HASH_LIMIT`]).
    pub(crate) hash: Option<u64>,
}

/// What a write wrote.
pub(crate) struct Written {
    lines: usize,
    bytes: usize,
    /// The hash of the bytes, when they are few enough to hash.
    hash: Option<u64>,
}

/// What visiting a path did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Visited {
    /// A buffer was already visiting the file.
    Existing,
    Loaded,
    /// There is no such file; the buffer is empty and saving it creates the file.
    New,
}

/// [`Editor::expand_path`] with the home directory given, for work off the editor's thread.
pub(crate) fn expand_path_in(home: Option<&Path>, input: &str, dir: &Path) -> PathBuf {
    let mut text = input;
    if let Some(at) = text.rfind("//") {
        text = &text[at + 1..];
    }
    if let Some(at) = text.rfind("/~/") {
        text = &text[at + 1..];
    }
    let home = match text.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            home.map(|home| home.join(rest.trim_start_matches('/')))
        }
        _ => None,
    };
    let path = home.unwrap_or_else(|| PathBuf::from(text));
    match path.is_absolute() {
        true => normalize(&path),
        false => normalize(&dir.join(path)),
    }
}

fn file_error(error: &FsError) -> WireError {
    WireError::new(FILE_ERROR, error.message.clone())
}

fn no_file(name: &str) -> WireError {
    WireError::new(NO_FILE, format!("Buffer {name} is not visiting a file"))
}

/// The volume `path` is on, as the owner knows it: the name under `/Volumes`, iCloud Drive,
/// or the startup disk.
pub(crate) fn volume_of(path: &Path) -> String {
    let mut parts = path.components().skip(1);
    if let (Some(first), Some(second)) = (parts.next(), parts.next()) {
        if first.as_os_str() == "Volumes" {
            return second.as_os_str().to_string_lossy().into_owned();
        }
    }
    if path
        .to_string_lossy()
        .contains("/Library/Mobile Documents/")
    {
        return "iCloud Drive".to_owned();
    }
    "the startup disk".to_owned()
}

/// Turn the bytes of a file into buffer text. Only UTF-8 is read. A file in which every
/// line feed follows a carriage return has CRLF line endings, and the carriage returns are
/// left out of the text.
pub(crate) fn decode(bytes: Vec<u8>) -> Result<(String, LineEnding), String> {
    let text = String::from_utf8(bytes).map_err(|error| {
        format!(
            "not valid UTF-8 (first bad byte at offset {})",
            error.utf8_error().valid_up_to()
        )
    })?;
    let line_feeds = text.bytes().filter(|b| *b == b'\n').count();
    let crlf = text.matches("\r\n").count();
    if line_feeds > 0 && crlf == line_feeds {
        Ok((text.replace("\r\n", "\n"), LineEnding::Crlf))
    } else {
        Ok((text, LineEnding::Lf))
    }
}

/// The bytes a buffer is saved as: UTF-8, with the line endings the file had.
pub(crate) fn encode(rope: &ropey::Rope, line_ending: LineEnding) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(rope.len_bytes());
    for chunk in rope.chunks() {
        match line_ending {
            LineEnding::Lf => bytes.extend_from_slice(chunk.as_bytes()),
            LineEnding::Crlf => {
                for byte in chunk.bytes() {
                    if byte == b'\n' {
                        bytes.push(b'\r');
                    }
                    bytes.push(byte);
                }
            }
        }
    }
    bytes
}

/// The number of lines of a text, counting a last line with no line feed.
fn count_lines(rope: &ropey::Rope) -> usize {
    let breaks = rope.len_lines() - 1;
    let open = rope.len_chars() > 0 && rope.char(rope.len_chars() - 1) != '\n';
    breaks + usize::from(open)
}

/// Write `rope` to `path` atomically, in UTF-8 with `line_ending`: the part of a save that
/// may run on another thread (FILES-0020). The checks of the file come before.
pub(crate) fn write_rope_to(
    files: &FileAccess,
    rope: &ropey::Rope,
    path: &Path,
    line_ending: LineEnding,
) -> Result<Written, FsError> {
    let bytes = encode(rope, line_ending);
    files.write_atomic(path, &bytes)?;
    Ok(Written {
        lines: count_lines(rope),
        bytes: bytes.len(),
        hash: crate::auto_revert::hash_if_small(&bytes),
    })
}

pub(crate) fn mebibytes(bytes: u64) -> String {
    format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
}

/// The directories above a file, nearest first.
fn parents(path: &Path) -> Vec<String> {
    let mut names: Vec<String> = path
        .parent()
        .into_iter()
        .flat_map(Path::components)
        .filter_map(|c| match c {
            std::path::Component::Normal(name) => Some(cleaned_name(&name.to_string_lossy())),
            _ => None,
        })
        .collect();
    names.reverse();
    names
}

/// A file's or directory's name as a buffer name shows it: format characters removed and
/// control characters shown as spaces (`shown_name`, R67). A name that cleans to nothing
/// is shown as `?`.
fn cleaned_name(name: &str) -> String {
    let shown = crate::unicode::shown_name(name, usize::MAX);
    if shown.is_empty() {
        "?".to_owned()
    } else {
        shown
    }
}

/// Names for buffers that visit different files called `base`: `base<dir>`, with as many
/// directories as it takes to tell them all apart (`base<b/dir>`). `dirs` are each file's
/// directories, nearest first.
fn uniquify(base: &str, dirs: &[Vec<String>]) -> Vec<String> {
    let deepest = dirs.iter().map(Vec::len).max().unwrap_or(0).max(1);
    let mut names = Vec::new();
    for depth in 1..=deepest {
        names = dirs
            .iter()
            .map(|dir| {
                let mut tail: Vec<&str> = dir.iter().take(depth).map(String::as_str).collect();
                tail.reverse();
                match tail.is_empty() {
                    true => format!("{base}</>"),
                    false => format!("{base}<{}>", tail.join("/")),
                }
            })
            .collect();
        let mut sorted = names.clone();
        sorted.sort();
        sorted.dedup();
        if sorted.len() == names.len() {
            break;
        }
    }
    names
}

/// Completes a path: the candidates are the entries of the directory the input names so far.
pub struct PathCompletion {
    /// What a relative path is relative to.
    pub dir: PathBuf,
}

impl CompletionSource for PathCompletion {
    fn base_len(&self, input: &str) -> usize {
        // A remote name: after its hops while they are typed (R85), in what is left once
        // what precedes a `//` is dropped (R5).
        let start = crate::remote::name::typed_start(input);
        if let Some(at) = Editor::remote_base_len(&input[start..]) {
            return start + at;
        }
        input.rfind('/').map_or(0, |slash| slash + 1)
    }

    fn candidates(&self, editor: &Editor, base: &str) -> Vec<Candidate> {
        // A remote directory is listed on a thread (spec/platform/remote-files.md#R84).
        let typed = &base[crate::remote::name::typed_start(base)..];
        if crate::remote::FileName::looks_remote(typed) || Editor::remote_base_len(typed).is_some()
        {
            return editor.remote_completions_cached(typed);
        }
        let dir = editor.expand_path(base, &self.dir);
        if let Some(listed) = editor.dir_listings.take(&dir) {
            return listed;
        }
        let Some(first) = dir_candidates(editor.broker.files(), &dir, SYNC_DIR_ENTRIES) else {
            return Vec::new();
        };
        if first.len() >= SYNC_DIR_ENTRIES {
            // There may be more: all of them come from a thread, and the prompt asks again.
            editor
                .dir_listings
                .start(editor.broker.files(), dir, editor.broker.waker());
        }
        first
    }

    fn enters(&self, candidate: &str) -> bool {
        // A host (`devbox:`) is entered as a directory is.
        candidate.ends_with('/') || candidate.ends_with(':')
    }

    fn category(&self) -> Option<Category> {
        Some(Category::Files {
            dir: self.dir.clone(),
        })
    }
}

/// The entries of `dir`, at most `max` of them, as completion candidates, sorted, hidden
/// ones last. `None` when it cannot be listed.
fn dir_candidates(files: &FileAccess, dir: &Path, max: usize) -> Option<Vec<Candidate>> {
    let mut entries = files.list(dir, max).ok()?;
    // Hidden entries come after the others.
    entries.sort_by(|a, b| {
        (a.name.starts_with('.'), &a.name).cmp(&(b.name.starts_with('.'), &b.name))
    });
    // What is shown beside each (permissions, size, age) is the marginalia package's,
    // worked out for the entries shown only (decision 0058): nothing is read per entry here.
    Some(
        entries
            .into_iter()
            .map(|entry| match entry.is_dir {
                true => Candidate::new(format!("{}/", entry.name)),
                false => Candidate::new(entry.name),
            })
            .collect(),
    )
}

/// Directories of more than [`SYNC_DIR_ENTRIES`] entries being listed on threads for a
/// prompt, and those listed (decision 0116). Shared with the threads; the editor's side
/// takes what they listed when it polls.
#[derive(Default)]
pub(crate) struct DirListings {
    state: Arc<Mutex<ListingState>>,
}

#[derive(Default)]
struct ListingState {
    /// Being listed.
    running: Vec<PathBuf>,
    /// Listed, not yet taken by the prompt.
    done: Vec<(PathBuf, Vec<Candidate>)>,
    /// A listing finished since the editor last polled.
    arrived: bool,
}

fn lock_listings(state: &Mutex<ListingState>) -> MutexGuard<'_, ListingState> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl DirListings {
    /// The listing of `dir` a thread finished, if there is one; it is taken.
    fn take(&self, dir: &Path) -> Option<Vec<Candidate>> {
        let mut state = lock_listings(&self.state);
        let at = state.done.iter().position(|(d, _)| d == dir)?;
        Some(state.done.swap_remove(at).1)
    }

    /// List `dir` whole on a thread, unless one is at it already.
    fn start(&self, files: &FileAccess, dir: PathBuf, waker: Option<crate::BackgroundWaker>) {
        {
            let mut state = lock_listings(&self.state);
            if state.running.contains(&dir) {
                return;
            }
            state.running.push(dir.clone());
        }
        let shared = self.state.clone();
        let files = files.clone();
        let spawned = std::thread::Builder::new()
            .name("edom-list-dir".into())
            .spawn(move || {
                let listed = dir_candidates(&files, &dir, MAX_DIR_ENTRIES).unwrap_or_default();
                {
                    let mut state = lock_listings(&shared);
                    state.running.retain(|d| *d != dir);
                    state.done.retain(|(d, _)| *d != dir);
                    state.done.push((dir, listed));
                    state.arrived = true;
                }
                if let Some(wake) = waker {
                    wake();
                }
            });
        if spawned.is_err() {
            // No thread: the first entries are what the prompt offers.
            lock_listings(&self.state).running.clear();
        }
    }

    /// Whether a listing finished since the last call. With no prompt open the listings
    /// no prompt took are forgotten.
    fn poll(&self, prompt_open: bool) -> bool {
        let mut state = lock_listings(&self.state);
        if !prompt_open {
            state.done.clear();
        }
        std::mem::take(&mut state.arrived)
    }

    fn listing(&self) -> bool {
        !lock_listings(&self.state).running.is_empty()
    }
}

/// A buffer's text and whether it was modified, kept to put back ([`Editor::restore_text`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextSnapshot {
    pub text: String,
    pub modified: bool,
}

impl Editor {
    /// Hand the open prompt the directories threads have listed for it: its source is
    /// asked again. Called from [`Editor::poll_background`]. Returns whether it changed.
    pub(crate) fn dir_listings_poll(&mut self) -> bool {
        let open = self.minibuffer().is_some();
        if !self.dir_listings.poll(open) || !open {
            return false;
        }
        self.minibuffer_source_changed()
    }

    /// Whether a directory is being listed for a prompt on a thread (decision 0116).
    pub fn dir_listing_running(&self) -> bool {
        self.dir_listings.listing()
    }

    // ----- the file system -----------------------------------------------------------------

    /// Use `fs` for every file access from now on. A new editor uses [`crate::RealFs`].
    pub fn set_file_system(&mut self, fs: Arc<dyn FileSystem>) {
        // `file:` URLs and trust's paths are resolved through the same file system.
        self.broker.set_file_system(fs);
        self.auto_revert_file_system_changed();
        // The native packages' `~/` powers name its home (decision 0187).
        self.refresh_all_powers();
        // The save writer writes through the file system it was started with.
        if self.saves.is_some() {
            self.set_save_writer(false);
            self.set_save_writer(true);
        }
    }

    /// The longest file, in bytes, that will be opened.
    pub fn max_file_size(&self) -> u64 {
        self.max_file_size
    }

    pub fn set_max_file_size(&mut self, bytes: u64) {
        self.max_file_size = bytes;
    }

    // ----- what a buffer visits ------------------------------------------------------------

    /// The file a buffer visits, as an absolute path.
    pub fn buffer_file(&self, id: BufferId) -> Option<&Path> {
        self.visits.get(&id).map(|info| info.path.as_path())
    }

    /// The file a buffer visits with its links resolved, as found when it was visited or
    /// last saved: what the auto-save and history names hash, read without touching the
    /// file system, so that a volume that stopped answering cannot hold the editor's
    /// thread at an auto-save (spec/core/files.md#R94).
    pub(crate) fn buffer_canonical_file(&self, id: BufferId) -> Option<&Path> {
        self.visits.get(&id).map(|info| info.canonical.as_path())
    }

    /// The file a buffer visits as it is shown to the user: the home directory is written
    /// `~`.
    pub fn buffer_file_display(&self, id: BufferId) -> Option<String> {
        self.buffer_file(id).map(|path| self.abbreviate_path(path))
    }

    /// The line endings a visiting buffer is saved with.
    pub fn buffer_line_ending(&self, id: BufferId) -> Option<LineEnding> {
        self.visits.get(&id).map(|info| info.line_ending)
    }

    /// Whether a buffer's content differs from its file (or, for a buffer with no file, from
    /// what it was created with). See [`crate::Buffer::is_modified`].
    pub fn buffer_modified(&self, id: BufferId) -> bool {
        self.buffer(id).is_some_and(crate::Buffer::is_modified)
    }

    /// The buffer that visits `path`, by whatever name the file is reached.
    pub fn find_file_buffer(&self, path: impl AsRef<Path>) -> Option<BufferId> {
        let canonical = self.canonical_of(&self.absolute(path.as_ref()));
        self.visiting(&canonical)
    }

    fn visiting(&self, canonical: &Path) -> Option<BufferId> {
        let mut ids: Vec<BufferId> = self
            .visits
            .iter()
            .filter(|(_, info)| info.canonical == canonical)
            .map(|(id, _)| *id)
            .collect();
        ids.sort_unstable();
        ids.first().copied()
    }

    /// The buffers that visit the file by the name `path` (absolute), in creation order.
    pub(crate) fn buffers_visiting_path(&self, path: &Path) -> Vec<BufferId> {
        let mut ids: Vec<BufferId> = self
            .visits
            .iter()
            .filter(|(_, info)| info.path == path)
            .map(|(id, _)| *id)
            .collect();
        ids.sort_unstable();
        ids
    }

    /// Name `buffer`'s text unsaved work though it visits no file (a commit message being
    /// written), or stop: while it is modified, `kill-buffer`, closing its workspace and
    /// quitting ask about it as about a file's buffer (spec/core/files.md#R83). The flag
    /// goes with the buffer.
    pub fn set_buffer_unsaved_work(&mut self, buffer: BufferId, on: bool) -> Result<(), WireError> {
        self.buf(buffer)?;
        if let Some(buf) = self.tree.buffer_mut(buffer) {
            buf.unsaved_work = on;
        }
        Ok(())
    }

    /// Whether removing `buffer` would lose work: it is modified and visits a file, or a
    /// package named it unsaved work ([`Editor::set_buffer_unsaved_work`]).
    pub fn holds_unsaved_work(&self, buffer: BufferId) -> bool {
        self.buffer(buffer).is_some_and(|b| {
            b.is_modified()
                && (b.unsaved_work
                    || self.buffer_file(buffer).is_some()
                    || self
                        .remote
                        .visits
                        .get(&buffer)
                        .is_some_and(|v| v.state.editable()))
        })
    }

    /// The buffers whose removal would lose work ([`Editor::holds_unsaved_work`]), in
    /// creation order: what the question before quitting counts.
    pub fn unsaved_work_buffers(&self) -> Vec<BufferId> {
        let mut ids: Vec<BufferId> = self
            .buffers()
            .into_iter()
            .filter(|id| self.holds_unsaved_work(*id))
            .collect();
        ids.sort_unstable();
        ids
    }

    /// The visiting buffers with unsaved changes, in creation order.
    pub fn modified_file_buffers(&self) -> Vec<BufferId> {
        let mut ids: Vec<BufferId> = self
            .visits
            .keys()
            .copied()
            .filter(|id| self.buffer_modified(*id))
            .collect();
        ids.sort_unstable();
        ids
    }

    /// The directory relative paths are resolved against in `buffer`: the directory of its
    /// file (of the PDF or image it shows, too), a terminal's, a version control view's repository (as magit's
    /// `default-directory`), or the process's working directory.
    pub fn default_directory(&self, buffer: BufferId) -> PathBuf {
        if let Some(dir) = self.directory_shown(buffer) {
            return dir;
        }
        // `:cd` set one.
        if let Some(dir) = self.evil.ex.dirs.get(&buffer) {
            return dir.clone();
        }
        self.buffer_file(buffer)
            .and_then(Path::parent)
            .map(Path::to_owned)
            .or_else(|| self.pdf_directory(buffer))
            .or_else(|| self.terminal_directory(buffer))
            .or_else(|| self.packages_default_directory(buffer))
            .or_else(|| self.working_directory())
            .or_else(|| self.broker.files().home_dir())
            .unwrap_or_else(|| PathBuf::from("/"))
    }

    /// The process's working directory, unless it is `/`: an application opened from the
    /// Finder or the Dock starts there, and the home directory is the useful place then.
    fn working_directory(&self) -> Option<PathBuf> {
        self.broker
            .files()
            .current_dir()
            .filter(|dir| dir.parent().is_some())
    }

    pub(crate) fn absolute(&self, path: &Path) -> PathBuf {
        if path.is_absolute() {
            return normalize(path);
        }
        let dir = self
            .broker
            .files()
            .current_dir()
            .unwrap_or_else(|| PathBuf::from("/"));
        normalize(&dir.join(path))
    }

    /// The path a string typed at a file prompt names. `~` is the home directory, a relative
    /// path is relative to `dir`, and, as in Emacs, whatever precedes a `//` or a `/~/` is
    /// ignored.
    pub fn expand_path(&self, input: &str, dir: &Path) -> PathBuf {
        expand_path_in(self.broker.files().home_dir().as_deref(), input, dir)
    }

    /// A name as shown in prompts and messages where a feature keeps a remote name as text
    /// (a remote root, a remote terminal's directory): such a name as remote names are
    /// shown (R11); anything else as [`Editor::abbreviate_path`].
    pub fn abbreviate_name(&self, path: &Path) -> String {
        if crate::remote::path_looks_remote(path) {
            if let Some(Ok(crate::remote::FileName::Remote(name))) =
                path.to_str().map(crate::remote::FileName::parse)
            {
                return self.shown_remote_name(&name);
            }
        }
        self.abbreviate_path(path)
    }

    /// A local path as shown in prompts and messages: the home directory is written `~`,
    /// and one whose text would be taken for a remote name is quoted, `/:PATH`
    /// (spec/platform/remote-files.md#R190, R6).
    pub fn abbreviate_path(&self, path: &Path) -> String {
        if crate::remote::path_looks_remote(path) {
            return format!("/:{}", path.display());
        }
        if let Some(rest) = self
            .broker
            .files()
            .home_dir()
            .and_then(|home| path.strip_prefix(home).ok().map(Path::to_owned))
        {
            return match rest.as_os_str().is_empty() {
                true => "~".to_owned(),
                false => format!("~/{}", rest.display()),
            };
        }
        path.display().to_string()
    }

    /// `path` with links resolved. For a file that does not exist yet, its directory is
    /// resolved instead.
    pub(crate) fn canonical_of(&self, path: &Path) -> PathBuf {
        if let Ok(canonical) = self.broker.files().canonicalize(path) {
            return canonical;
        }
        match (path.parent(), path.file_name()) {
            (Some(parent), Some(name)) => match self.broker.files().canonicalize(parent) {
                Ok(parent) => parent.join(name),
                Err(_) => path.to_owned(),
            },
            _ => path.to_owned(),
        }
    }

    /// Give every visiting buffer its name: the file's name, or `name<dir>` where two
    /// buffers visit files with the same name or another buffer has that name.
    pub(crate) fn refresh_buffer_names(&mut self) {
        self.note_session_change();
        let mut groups: BTreeMap<String, Vec<BufferId>> = BTreeMap::new();
        for (id, info) in &self.visits {
            let name = info
                .path
                .file_name()
                .map(|n| cleaned_name(&n.to_string_lossy()))
                .unwrap_or_default();
            groups.entry(name).or_default().push(*id);
        }
        for (base, mut ids) in groups {
            ids.sort_unstable();
            let taken = self.tree().iter().any(|node| {
                self.tree().is_buffer(node.id()) && node.name() == base && !ids.contains(&node.id())
            });
            let names = if ids.len() == 1 && !taken {
                vec![base]
            } else {
                let dirs: Vec<Vec<String>> = ids
                    .iter()
                    .map(|id| parents(&self.visits[id].path))
                    .collect();
                uniquify(&base, &dirs)
            };
            for (id, name) in ids.into_iter().zip(names) {
                if self.buffer_name(id) != Some(name.as_str()) {
                    self.rename_node(id, &name);
                }
            }
        }
    }

    /// The file at `from`, or a directory and what is in it, is now at `to`: the buffers
    /// visiting it visit it there, with their saved undo histories, their language and
    /// their language server document; the recent files follow.
    pub fn files_moved(&mut self, from: &Path, to: &Path) {
        let mut moved = Vec::new();
        for (id, info) in &mut self.visits {
            if let Ok(rest) = info.path.strip_prefix(from) {
                let new = match rest.as_os_str().is_empty() {
                    true => to.to_owned(),
                    false => to.join(rest),
                };
                let old = std::mem::replace(&mut info.path, new);
                moved.push((*id, old, info.path.clone()));
            }
        }
        self.recent_files_moved(from, to);
        // The watcher looks at the new paths; a rename keeps what the file was.
        self.auto_revert_paths_changed();
        moved.sort_unstable_by_key(|(id, _, _)| *id);
        for (id, old, new) in &moved {
            // This run's auto-save under the old path goes, and the next one is written
            // under the new (R77).
            self.auto_save_forget_at(*id, old, false);
            self.undo_history_moved(old, new);
            // The history on disk is the file's; an unmodified buffer's own tree may hold
            // more (steps undone past the save), and it is what the file now has.
            if !self.buffer_modified(*id) {
                self.save_undo_history(*id);
            }
            self.set_language_for_path(*id, new);
            self.packages_file_moved(*id);
        }
        if !moved.is_empty() {
            let paths: Vec<(BufferId, PathBuf)> = self
                .visits
                .iter()
                .map(|(id, info)| (*id, info.path.clone()))
                .collect();
            for (id, path) in paths {
                let canonical = self.canonical_of(&path);
                if let Some(info) = self.visits.get_mut(&id) {
                    info.canonical = canonical;
                }
            }
            self.refresh_buffer_names();
        }
    }

    // ----- visiting ------------------------------------------------------------------------

    /// Read the file at `path` as buffer text, refusing what cannot be edited: a directory,
    /// a file over the size limit, a file that is not UTF-8.
    fn load(&self, path: &Path) -> Result<(String, LineEnding), WireError> {
        self.load_stamped(path)
            .map(|loaded| (loaded.text, loaded.line_ending))
    }

    /// [`Editor::load`], with what the file was when it was read: its metadata and, for a
    /// file small enough, the hash of its bytes (FILES-0016).
    pub(crate) fn load_stamped(&self, path: &Path) -> Result<Loaded, WireError> {
        let shown = self.abbreviate_path(path);
        let metadata = self
            .broker
            .files()
            .metadata(path)
            .map_err(|e| file_error(&e))?;
        match metadata.kind {
            FileKind::File => {}
            FileKind::Dir => {
                return Err(WireError::new(
                    FILE_ERROR,
                    format!("{shown} is a directory"),
                ));
            }
            FileKind::Other => {
                return Err(WireError::new(
                    FILE_ERROR,
                    format!("{shown} is not a regular file"),
                ));
            }
        }
        let too_large = |len: Option<u64>| {
            let size = len.map_or_else(String::new, |len| format!(" is {} and", mebibytes(len)));
            WireError::new(
                FILE_ERROR,
                format!(
                    "{shown}{size} exceeds the limit of {} for opening a file",
                    mebibytes(self.max_file_size)
                ),
            )
        };
        if metadata.len > self.max_file_size {
            return Err(too_large(Some(metadata.len)));
        }
        // A file read for a principal other than the owner after a check of its path
        // follows no link put in its place since (spec/security/principals.md#R67).
        let read = match self.read_no_follow {
            true => self.broker.files().read_no_follow(path, self.max_file_size),
            false => self.broker.files().read(path, self.max_file_size),
        };
        let bytes = read.map_err(|error| match error.kind {
            // The file grew after it was measured.
            FsErrorKind::TooLarge => too_large(None),
            _ => file_error(&error),
        })?;
        let hash = crate::auto_revert::hash_if_small(&bytes);
        let (text, line_ending) =
            decode(bytes).map_err(|why| WireError::new(FILE_ERROR, format!("{shown} is {why}")))?;
        Ok(Loaded {
            text,
            line_ending,
            metadata,
            hash,
        })
    }

    fn visit_path(&mut self, path: &Path) -> Result<(BufferId, Visited), WireError> {
        self.visit_path_in(self.workspace, path, true)
    }

    /// Bring back a buffer of a session: read the file at `path` into a new buffer of
    /// `workspace`. Unlike visiting, a file that is not there is an error, and so is a file
    /// a buffer already visits.
    pub(crate) fn restore_file_buffer(
        &mut self,
        workspace: crate::NodeId,
        path: &Path,
    ) -> Result<BufferId, WireError> {
        let absolute = self.absolute(path);
        if let Err(error) = self.broker.files().metadata(&absolute) {
            return Err(file_error(&error));
        }
        // The workspace is not registered yet: its histories are read once it is.
        match self.visit_path_in(workspace, path, false)? {
            (id, Visited::Loaded) => Ok(id),
            (_, Visited::Existing) => Err(WireError::new(
                FILE_ERROR,
                "a buffer visits the file already",
            )),
            (id, Visited::New) => {
                let _ = self.remove_buffer(id);
                Err(WireError::new(FILE_ERROR, "the file is not there"))
            }
        }
    }

    /// Visit `path` in a new buffer under `workspace`, or find the buffer that visits it.
    /// With `history`, the file's saved undo history is read into the buffer's tree.
    fn visit_path_in(
        &mut self,
        workspace: crate::NodeId,
        path: &Path,
        history: bool,
    ) -> Result<(BufferId, Visited), WireError> {
        let path = self.absolute(path);
        let canonical = self.canonical_of(&path);
        if let Some(id) = self.visiting(&canonical) {
            return Ok((id, Visited::Existing));
        }
        // A PDF is shown by a PDF buffer, not read as text (WV-0054). It visits no file:
        // nothing saves its text over the PDF. An image is shown the same way (WV-0077).
        let shown_as_pages = crate::pdf::is_pdf_path(&path) || crate::pdf::is_image_path(&path);
        if shown_as_pages && self.broker.files().metadata(&path).is_ok() {
            let existing = self.is_pdf_file_open(&canonical);
            let id = self.pdf_visit(workspace, &canonical)?;
            return Ok((
                id,
                if existing {
                    Visited::Existing
                } else {
                    Visited::Loaded
                },
            ));
        }
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            return Err(WireError::new(
                FILE_ERROR,
                format!("{} is a directory", path.display()),
            ));
        };
        let (text, line_ending, visited, stamp) = match self.broker.files().metadata(&path) {
            Err(error) if error.kind == FsErrorKind::NotFound => {
                (String::new(), LineEnding::Lf, Visited::New, None)
            }
            _ => {
                let loaded = self.load_stamped(&path)?;
                let stamp = Some((loaded.metadata, loaded.hash));
                (loaded.text, loaded.line_ending, Visited::Loaded, stamp)
            }
        };
        let id = self.create_text_node(workspace, &name, &text)?;
        self.set_language_for_path(id, &path);
        self.visits.insert(
            id,
            FileInfo {
                path,
                canonical,
                line_ending,
                on_disk: visited == Visited::Loaded,
            },
        );
        // What the file was when it was read, for auto-revert (FILES-0016).
        match stamp {
            Some((metadata, hash)) => self.file_stamped(id, &metadata, hash),
            None => self.file_stamped_absent(id),
        }
        self.refresh_buffer_names();
        self.text_modes_for_file(id);
        // Packages see the visit (helia: a file in a synced tree).
        self.packages_file_visited(id);
        if history && visited == Visited::Loaded && self.restore_undo_history(id) {
            self.set_message("Restored undo history");
        }
        self.say_link_out_of_directory(id);
        Ok((id, visited))
    }

    /// Say so when the file buffer `id` visits is, or passes through, a link whose target
    /// lies outside the directory its path names: saving writes there (R68).
    fn say_link_out_of_directory(&mut self, id: BufferId) {
        let Some(info) = self.visits.get(&id) else {
            return;
        };
        let (path, canonical) = (info.path.clone(), info.canonical.clone());
        let Some(dir) = path.parent() else {
            return;
        };
        let dir = self.canonical_of(dir);
        if canonical.starts_with(&dir) {
            return;
        }
        let shown = |p: &Path| crate::unicode::shown_name(&p.to_string_lossy(), 512);
        self.set_message(format!(
            "{} is a link to {}",
            shown(&path),
            shown(&canonical)
        ));
    }

    /// The buffer visiting the file at `path`, creating it in the current workspace if no
    /// buffer of any workspace visits the file yet. A relative path is relative to the
    /// working directory. A file that does not exist
    /// gets an empty buffer; saving it creates the file. The buffer does not become current.
    ///
    /// The file's text is what the buffer is created with: loading is not a transaction and
    /// undo does not go back past it.
    pub fn visit_file(&mut self, path: impl AsRef<Path>) -> Result<BufferId, WireError> {
        // A remote name is visited on its host, never taken as a path here (R8).
        if let Some(name) = self.remote_target(path.as_ref())? {
            return self.visit_remote_file(&name);
        }
        self.visit_local_file(path)
    }

    /// [`Editor::visit_file`] of a path here, whatever its text: a path a program reported
    /// (a package's, a language server's location) never names a host (remote-files R161,
    /// packages/api R46). One whose text looks remote names nothing here (remote-files D3).
    pub fn visit_local_file(&mut self, path: impl AsRef<Path>) -> Result<BufferId, WireError> {
        self.visit_path(path.as_ref()).map(|(id, _)| id)
    }

    /// [`Editor::visit_file`], and make the buffer current. If a buffer of another
    /// workspace visits the file, that workspace becomes current. This is what a host calls
    /// for a file named on the command line: the owner's own name, so a remote one is
    /// visited on its host.
    pub fn open_file(&mut self, path: impl AsRef<Path>) -> Result<BufferId, WireError> {
        if let Some(name) = self.remote_target(path.as_ref())? {
            // A name ending in `/` names a directory: it is listed (R83).
            if path.as_ref().to_str().is_some_and(|t| t.ends_with('/')) {
                return self.remote_dired(&name);
            }
            return self.open_remote_file(&name);
        }
        self.open_local_file(path)
    }

    /// [`Editor::open_file`] of a path here, never a host's name (as
    /// [`Editor::visit_local_file`]).
    pub fn open_local_file(&mut self, path: impl AsRef<Path>) -> Result<BufferId, WireError> {
        let absolute = self.absolute(path.as_ref());
        if self
            .broker
            .files()
            .metadata(&absolute)
            .is_ok_and(|m| m.kind == FileKind::Dir)
        {
            return self.open_directory(&absolute);
        }
        let id = self.visit_local_file(path)?;
        self.switch_to_buffer(id)?;
        self.note_file_opened(id);
        self.packages_file_opened(id);
        Ok(id)
    }

    /// The text of the file at `path` (relative to the working directory), read the way a
    /// visited file is: through the editor's file access, UTF-8 only, within the size
    /// limit, with CRLF line endings turned into LF. No buffer is made.
    pub fn read_file(&self, path: impl AsRef<Path>) -> Result<String, WireError> {
        // Reading a host's file waits on the network: never here, on the caller's thread
        // (spec/platform/remote-files.md#R60, D4).
        if let Some(name) = self.remote_target(path.as_ref())? {
            return Err(WireError::new(
                FILE_ERROR,
                format!(
                    "{} is on another machine: visit it to read it",
                    self.shown_remote_name(&name)
                ),
            ));
        }
        let path = self.absolute(path.as_ref());
        self.load(&path).map(|(text, _)| text)
    }

    /// A buffer that shows a rendered form holds that form's text projection, not a file's
    /// text: saving it would overwrite the file with the projection and reverting it would
    /// put the source where the projection belongs.
    fn check_not_rendered(&self, id: BufferId) -> Result<(), WireError> {
        if self.is_rendered(id) {
            return Err(WireError::new(
                FILE_ERROR,
                format!(
                    "Buffer {} shows a rendered page; its text is not a file's",
                    self.buffer_name(id).unwrap_or("")
                ),
            ));
        }
        Ok(())
    }

    // ----- saving --------------------------------------------------------------------------

    /// Write lines `first..=last` of `buffer` (all of it without `lines`) to `path`, which
    /// the buffer does not come to visit (`:w file` of a buffer that has a file). An
    /// existing file is replaced.
    pub(crate) fn write_copy(
        &mut self,
        buffer: BufferId,
        path: &Path,
        lines: Option<(usize, usize)>,
    ) -> Result<(), WireError> {
        self.check_not_rendered(buffer)?;
        // Not to be overtaken by a save being written (FILES-0020).
        self.saves_wait()?;
        let buf = self.buf(buffer)?;
        let rope = match lines {
            None => buf.rope().clone(),
            Some((first, last)) => {
                let last = last.min(buf.len_lines() - 1);
                let mut text = buf.substring(buf.line_start(first), buf.line_end(last))?;
                text.push('\n');
                ropey::Rope::from_str(&text)
            }
        };
        let line_ending = self.buffer_line_ending(buffer).unwrap_or(LineEnding::Lf);
        let written = self.write_rope(&rope, path, line_ending)?;
        self.wrote(path, &written);
        Ok(())
    }

    /// Write `buffer` to `path` and say what was written.
    fn write_out(
        &self,
        buffer: BufferId,
        path: &Path,
        line_ending: LineEnding,
    ) -> Result<Written, WireError> {
        let rope = self.buf(buffer)?.rope();
        self.write_rope(rope, path, line_ending)
    }

    fn write_rope(
        &self,
        rope: &ropey::Rope,
        path: &Path,
        line_ending: LineEnding,
    ) -> Result<Written, WireError> {
        self.check_writable(path)?;
        write_rope_to(self.broker.files(), rope, path, line_ending).map_err(|e| file_error(&e))
    }

    /// Whether `path` may be saved over: it is a regular file and not write-protected, or
    /// it is not there.
    fn check_writable(&self, path: &Path) -> Result<(), WireError> {
        let shown = self.abbreviate_path(path);
        match self.broker.files().metadata(path) {
            Ok(metadata) if metadata.kind != FileKind::File => {
                return Err(WireError::new(
                    FILE_ERROR,
                    format!("{shown} is not a regular file"),
                ));
            }
            // Renaming a new file over it would get around the protection.
            Ok(metadata) if metadata.mode.is_some_and(|mode| mode & 0o222 == 0) => {
                return Err(WireError::new(
                    FILE_ERROR,
                    format!("{shown} is write-protected"),
                ));
            }
            _ => {}
        }
        Ok(())
    }

    fn wrote(&mut self, path: &Path, written: &Written) {
        let shown = self.abbreviate_path(path);
        let (lines, bytes) = (written.lines, written.bytes);
        self.set_message(format!("Wrote {shown}: {lines} lines, {bytes} bytes"));
    }

    /// The file a buffer visits was just written, with bytes of hash `hash` when they are
    /// few enough to hash: what is on disk now is the buffer's, and the watcher does not
    /// take it for someone else's change (FILES-0016).
    fn stamp_written(&mut self, id: BufferId, path: &Path, hash: Option<u64>) {
        match self.broker.files().metadata(path) {
            Ok(metadata) => self.file_stamped(id, &metadata, hash),
            Err(_) => self.file_stamped_absent(id),
        }
    }

    /// Save a buffer to the file it visits: atomically, in UTF-8, with the line endings the
    /// file had. Nothing is written when the buffer has no unsaved changes and the file
    /// exists. Fails with [`NO_FILE`] for a buffer that visits no file. The file is written
    /// when this returns (unless it asks first); `save-buffer` and `:w` save in the
    /// background ([`Editor::save_buffer_in_background`]).
    pub fn save_buffer(&mut self, id: BufferId) -> Result<(), WireError> {
        self.save_buffer_with(id, false, true)
    }

    /// [`Editor::save_buffer`] for a caller that cannot wait for an answer (wgrep's
    /// write-back): where it would ask whether to write over a file changed on disk, it
    /// fails with [`FILE_ERROR`] `NAME has changed since visited or saved` and writes
    /// nothing, so `Ok` always means written (spec/core/files.md#R82).
    pub fn save_buffer_unasked(&mut self, id: BufferId) -> Result<(), WireError> {
        self.save_buffer_with(id, false, false)
    }

    /// [`Editor::save_buffer`], written by the save writer when there is one (FILES-0020):
    /// it returns once the text is handed over, and the buffer is marked saved when the
    /// file is written. The save commands of the keys.
    pub fn save_buffer_in_background(&mut self, id: BufferId) -> Result<(), WireError> {
        self.save_buffer_with(id, true, true)
    }

    fn save_buffer_with(
        &mut self,
        id: BufferId,
        background: bool,
        ask: bool,
    ) -> Result<(), WireError> {
        self.check_not_rendered(id)?;
        // A remote buffer is saved on its host, off this thread (R61, R70).
        if self.remote.visits.contains_key(&id) {
            return self.remote_save(id, ask);
        }
        let modified = self.buf(id)?.is_modified();
        let Some(info) = self.visits.get(&id).cloned() else {
            return Err(no_file(self.buffer_name(id).unwrap_or("")));
        };
        if !modified && info.on_disk {
            self.set_message("(No changes need to be saved)");
            return Ok(());
        }
        // Someone else wrote the file since it was read or saved: ask before writing over
        // it, as Emacs's basic-save-buffer does (FILES-0016). While a save of the buffer is
        // being written, the change is that save's (FILES-0020).
        if info.on_disk && !self.save_writing(id) && self.file_changed_since_visit(id) {
            let name = self.buffer_name(id).unwrap_or("").to_owned();
            // spec: core/files#R82
            if !ask {
                return Err(WireError::new(
                    FILE_ERROR,
                    format!("{name} has changed since visited or saved"),
                ));
            }
            return self.confirm(
                &format!("{name} has changed since visited or saved. Save anyway?"),
                move |ed| {
                    if background {
                        ed.write_visited_in_background(id)?;
                    } else {
                        ed.write_visited(id)?;
                    }
                    Ok(AfterPrompt::Done)
                },
            );
        }
        // A package may take the save over: a file of a synced helia tree is saved
        // through the device's replica, which merges it with the other devices' changes
        // and writes it (HEL-0014).
        if info.on_disk {
            if let Some(result) = self.packages_save(id) {
                return result;
            }
        }
        if background {
            self.write_visited_in_background(id)
        } else {
            self.write_visited(id)
        }
    }

    /// Write a visiting buffer to its file and mark it saved: [`Editor::save_buffer`]
    /// without its checks. Written on this thread, after any saves being written in the
    /// background, which must not overtake it.
    pub fn write_visited(&mut self, id: BufferId) -> Result<(), WireError> {
        // Never on this thread for a remote buffer: handed over (R70).
        if self.remote.visits.contains_key(&id) {
            return self.remote_save(id, false);
        }
        self.saves_wait()?;
        let Some(info) = self.visits.get(&id).cloned() else {
            return Err(no_file(self.buffer_name(id).unwrap_or("")));
        };
        let written = self.write_out(id, &info.path, info.line_ending)?;
        self.visited_written(id, &info.path, &written, None, None);
        Ok(())
    }

    /// [`Editor::write_visited`] by the save writer, when there is one ([`crate::saving`]):
    /// this returns once the text is handed over, and the buffer is marked saved when the
    /// write is done (FILES-0020).
    pub fn write_visited_in_background(&mut self, id: BufferId) -> Result<(), WireError> {
        if self.remote.visits.contains_key(&id) {
            return self.remote_save(id, true);
        }
        if self.saves.is_none() {
            return self.write_visited(id);
        }
        let Some(info) = self.visits.get(&id).cloned() else {
            return Err(no_file(self.buffer_name(id).unwrap_or("")));
        };
        self.check_writable(&info.path)?;
        let buf = self.buf(id)?;
        let job = crate::saving::SaveJob {
            buffer: id,
            path: info.path.clone(),
            rope: buf.rope().clone(),
            line_ending: info.line_ending,
            state: buf.content_state(),
        };
        let sent = self.saves.as_mut().map(|saves| saves.send(job));
        match sent {
            Some(Ok(())) => {
                let shown = self.abbreviate_path(&info.path);
                self.set_message(format!("Saving file {shown}..."));
                return Ok(());
            }
            Some(Err(crate::saving::Refused::Stuck)) => {
                // The last save of it does not finish: a second would race it (R86).
                self.say_saves_stuck(std::slice::from_ref(&info.path));
                let shown = self.abbreviate_path(&info.path);
                return Err(WireError::new(
                    FILE_ERROR,
                    format!("A save of {shown} is still being written"),
                ));
            }
            Some(Err(crate::saving::Refused::Gone)) | None => {}
        }
        // The thread is gone: what it was handed and never wrote is said failed (R74),
        // and this save is written here.
        if let Some(mut saves) = self.saves.take() {
            let lost = saves.take_done();
            self.saves_apply(lost);
        }
        self.write_visited(id)
    }

    /// `id`'s text was written to `path`, the file it visits: as of undo state `state` and
    /// with the file then as `metadata` when the save writer wrote it, else as of now.
    fn visited_written(
        &mut self,
        id: BufferId,
        path: &Path,
        written: &Written,
        state: Option<Option<usize>>,
        metadata: Option<Metadata>,
    ) {
        let canonical = self.canonical_of(path);
        if let Some(info) = self.visits.get_mut(&id) {
            info.on_disk = true;
            info.canonical = canonical;
        }
        match state {
            None => self.mark_saved(id),
            Some(state) => {
                if let Some(buf) = self.tree.buffer_mut(id) {
                    buf.set_saved_state(state);
                }
            }
        }
        // Saved: its auto-save file goes, an earlier run's too (FILES-0018).
        self.auto_save_forget(id, true);
        match metadata {
            Some(metadata) => self.file_stamped(id, &metadata, written.hash),
            None => self.stamp_written(id, path, written.hash),
        }
        // In a synced tree, what was written is what the file is now based on.
        self.packages_written(id);
        self.wrote(path, written);
        // An undo history is of the text it was written with: a buffer edited while its
        // save was being written has its history written by the next save.
        let as_written =
            state.is_none_or(|s| self.buffer(id).is_some_and(|b| b.content_state() == s));
        self.after_save_with(id, as_written);
    }

    // ----- the save writer (FILES-0020) ----------------------------------------------------

    /// Write saves on a thread of their own from now on ([`crate::saving`]), or, with
    /// `on` false, on the caller's thread again once those handed over are written. The
    /// owner's run does this; tests write on the caller's thread.
    pub fn set_save_writer(&mut self, on: bool) {
        if !on {
            if let Some(saves) = self.saves.take() {
                // A save that does not finish is left to the process's end: its buffer's
                // auto-save data stays (spec/core/files.md#R86).
                let done = saves.finish(crate::saving::SAVE_WAIT_LIMIT);
                self.saves_apply(done);
            }
            return;
        }
        if self.saves.is_none() {
            self.saves =
                crate::saving::SaveWriter::start(self.broker.files().clone(), self.broker.waker());
        }
    }

    /// Whether a save of `buffer` is being written.
    pub fn save_writing(&self, buffer: BufferId) -> bool {
        self.saves.as_ref().is_some_and(|s| s.writing(buffer))
    }

    /// Wait until the saves handed to the writer are written, and apply them: before a
    /// quit, and before a write on this thread, which must not be overtaken. The wait gives
    /// up after [`crate::saving::SAVE_WAIT_LIMIT`]: then `file-error` `A save of P is still
    /// being written`, said as `Saving NAME is stuck on VOLUME`, and the caller changes
    /// nothing.
    pub fn saves_wait(&mut self) -> Result<(), WireError> {
        let paths = match self.saves_wait_for() {
            Ok(()) => return Ok(()),
            Err(paths) => paths,
        };
        self.say_saves_stuck(&paths);
        let first = paths
            .first()
            .map(|path| self.abbreviate_path(path))
            .unwrap_or_default();
        Err(WireError::new(
            FILE_ERROR,
            format!("A save of {first} is still being written"),
        ))
    }

    /// [`Editor::saves_wait`]'s wait: the paths still being written when it gave up.
    fn saves_wait_for(&mut self) -> Result<(), Vec<PathBuf>> {
        let Some(saves) = self.saves.as_mut() else {
            return Ok(());
        };
        match saves.wait(crate::saving::SAVE_WAIT_LIMIT) {
            Ok(done) => {
                self.saves_apply(done);
                Ok(())
            }
            Err(still) => {
                self.saves_apply(still.done);
                Err(still.paths)
            }
        }
    }

    /// `Saving NAME is stuck on VOLUME` for each of `paths`, in the echo area; the lines.
    fn say_saves_stuck(&mut self, paths: &[PathBuf]) -> Vec<String> {
        let lines: Vec<String> = paths
            .iter()
            .map(|path| {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.display().to_string());
                format!("Saving {name} is stuck on {}", volume_of(path))
            })
            .collect();
        if !lines.is_empty() {
            self.set_message(lines.join("; "));
        }
        lines
    }

    /// The paths whose saves have taken longer than the wait's limit so far.
    pub fn saves_stuck(&self) -> Vec<PathBuf> {
        self.saves
            .as_ref()
            .map(|saves| saves.stuck_paths(std::time::Instant::now()))
            .unwrap_or_default()
    }

    /// Apply the saves the writer has written. From [`Editor::poll_background`].
    pub(crate) fn saves_poll(&mut self) -> bool {
        let Some(saves) = self.saves.as_mut() else {
            return false;
        };
        let done = saves.take_done();
        let any = !done.is_empty();
        self.saves_apply(done);
        any
    }

    fn saves_apply(&mut self, done: Vec<crate::saving::SaveDone>) {
        for crate::saving::SaveDone { job, result } in done {
            // Killed meanwhile, or visiting another file now: the file is written, and
            // nothing of the buffer's is about it.
            let still = self
                .visits
                .get(&job.buffer)
                .is_some_and(|info| info.path == job.path);
            match result {
                Ok(saved) if still => self.visited_written(
                    job.buffer,
                    &job.path,
                    &saved.written,
                    Some(job.state),
                    saved.metadata,
                ),
                Ok(saved) => self.wrote(&job.path, &saved.written),
                Err(error) => {
                    let shown = self.abbreviate_path(&job.path);
                    self.set_message(format!("Saving {shown} failed: {}", error.message));
                    // What is on disk now is not known: look again.
                    if still {
                        self.auto_revert_check_soon();
                    }
                }
            }
        }
    }

    /// What follows a buffer's file being written, by edom or by a sync replica.
    pub fn after_save(&mut self, id: BufferId) {
        self.after_save_with(id, true);
    }

    fn after_save_with(&mut self, id: BufferId, history: bool) {
        // A replica's write: what is on disk is what the buffer was saved as.
        self.file_written_elsewhere(id);
        if history {
            self.save_undo_history(id);
        }
        self.packages_after_save(id);
    }

    /// Save a buffer to `path` and make it visit that file from now on. An existing file is
    /// replaced. Fails if another buffer visits the file.
    pub fn write_file(&mut self, id: BufferId, path: impl AsRef<Path>) -> Result<(), WireError> {
        self.buf(id)?;
        self.check_not_rendered(id)?;
        // Written here, after the saves being written (FILES-0020).
        self.saves_wait()?;
        if self.minibuffer_buffer() == Some(id) {
            return Err(WireError::new(
                FILE_ERROR,
                "The minibuffer cannot visit a file",
            ));
        }
        if let Some(name) = self.remote_target(path.as_ref())? {
            return Err(WireError::new(
                FILE_ERROR,
                format!(
                    "Writing a buffer to {} comes in a later edom: visit it and save there",
                    self.shown_remote_name(&name)
                ),
            ));
        }
        let path = self.absolute(path.as_ref());
        if path.file_name().is_none() {
            return Err(WireError::new(
                FILE_ERROR,
                format!("{} is a directory", path.display()),
            ));
        }
        if let Some(other) = self.visiting(&self.canonical_of(&path)) {
            if other != id {
                return Err(WireError::new(
                    FILE_ERROR,
                    format!(
                        "Buffer {} is visiting {}",
                        self.buffer_name(other).unwrap_or(""),
                        self.abbreviate_path(&path)
                    ),
                ));
            }
        }
        let line_ending = self.buffer_line_ending(id).unwrap_or(LineEnding::Lf);
        let visited = self.buffer_file(id).map(Path::to_owned);
        let written = self.write_out(id, &path, line_ending)?;
        // A remote buffer written here visits only the file here from now on: its remote
        // visit, watch and auto-save state go (remote-files R165).
        self.remote_forget_buffer(id);
        self.set_language_for_path(id, &path);
        self.visits.insert(
            id,
            FileInfo {
                canonical: self.canonical_of(&path),
                path: path.clone(),
                line_ending,
                on_disk: true,
            },
        );
        self.mark_saved(id);
        self.auto_save_forget(id, true);
        self.stamp_written(id, &path, written.hash);
        self.refresh_buffer_names();
        self.wrote(&path, &written);
        self.save_undo_history(id);
        // It visits another file from now on: packages that keep something per file (a
        // synced helia tree, a language server's document) follow (R85).
        if visited.as_deref() != Some(path.as_path()) {
            self.packages_file_visited(id);
        }
        Ok(())
    }

    /// Replace a buffer's text with its file's, as one undoable transaction: undo brings
    /// back what the buffer held. Only the part that differs is replaced (FILES-0010), and
    /// point and the windows' places are kept (FILES-0016). Afterwards the buffer is
    /// unmodified. Auto-revert reverts by the same path ([`Editor::revert_to`]).
    pub fn revert_buffer(&mut self, id: BufferId) -> Result<(), WireError> {
        if let Some(done) = self.packages_revert(id) {
            return done;
        }
        // A page is fetched again, as eww's revert is eww-reload (decision 0096).
        if self.is_rendered(id) || self.is_web_page(id) {
            return self.page_reload(id);
        }
        // A PDF shows its file as it is now (spec/web/pdf.md#R122).
        if self.is_pdf(id) {
            return self.pdf_revert(id);
        }
        // A remote buffer is read again on its host; a remote directory listed again.
        if self.remote.visits.contains_key(&id) {
            return self.remote_revert(id);
        }
        if self.remote.dirs.contains_key(&id) {
            return self.remote_dired_refresh(id);
        }
        self.check_not_rendered(id)?;
        self.buf(id)?;
        let Some(path) = self.buffer_file(id).map(Path::to_owned) else {
            return Err(no_file(self.buffer_name(id).unwrap_or("")));
        };
        // What is read is what a save handed over wrote, not the file before it (R73).
        self.saves_wait()?;
        let loaded = self.load_stamped(&path)?;
        self.revert_to(id, loaded)?;
        let shown = self.abbreviate_path(&path);
        self.set_message(format!("Reverted buffer from {shown}"));
        Ok(())
    }

    /// Make `id`'s text what its file was read as (`loaded`), as one transaction whose
    /// source is [`TxnSource::Disk`], and the buffer unmodified and in step with the file.
    /// Returns whether the text changed. The undo history kept for the file is written
    /// again when it did, so that it describes the new text (UT-0002, FILES-0016).
    pub(crate) fn revert_to(&mut self, id: BufferId, loaded: Loaded) -> Result<bool, WireError> {
        let changed = self.revert_text(id, &loaded.text, loaded.line_ending)?;
        self.file_stamped(id, &loaded.metadata, loaded.hash);
        Ok(changed)
    }

    /// [`Editor::revert_to`] with text the watcher read, which `stamp` describes.
    pub(crate) fn revert_to_text(
        &mut self,
        id: BufferId,
        text: &str,
        line_ending: LineEnding,
        stamp: crate::auto_revert::Stamp,
    ) -> Result<bool, WireError> {
        let changed = self.revert_text(id, text, line_ending)?;
        self.file_in_step(id, Some(stamp));
        Ok(changed)
    }

    fn revert_text(
        &mut self,
        id: BufferId,
        text: &str,
        line_ending: LineEnding,
    ) -> Result<bool, WireError> {
        let changed = self.replace_text_keeping_places(id, text, TxnSource::Disk)?;
        if let Some(info) = self.visits.get_mut(&id) {
            info.line_ending = line_ending;
            info.on_disk = true;
        }
        self.mark_saved(id);
        self.auto_save_forget(id, false);
        if changed {
            self.save_undo_history(id);
        }
        Ok(changed)
    }

    /// What `buffer`'s text is now and whether it is modified: what [`Editor::restore_text`]
    /// puts back (spec/packages/model.md#R49).
    pub fn text_snapshot(&self, buffer: BufferId) -> Option<TextSnapshot> {
        let leaf = self.tree.buffer(buffer)?;
        Some(TextSnapshot {
            text: leaf.text(),
            modified: leaf.is_modified(),
        })
    }

    /// Put `buffer`'s text back as `snapshot` had it, as one transaction of `source` that
    /// replaces only the part that differs (Emacs's `replace-buffer-contents`), and mark it
    /// unmodified if it was then (R49): how a change across several buffers that failed in
    /// one is taken back from those it was made in.
    pub fn restore_text(
        &mut self,
        buffer: BufferId,
        snapshot: &TextSnapshot,
        source: TxnSource,
    ) -> Result<(), WireError> {
        self.replace_text_keeping_places(buffer, &snapshot.text, source)?;
        if !snapshot.modified {
            self.mark_saved(buffer);
        }
        Ok(())
    }

    /// Emacs's `replace-buffer-contents`: make `id`'s text `text` as one transaction of
    /// `source`, replacing only the part between the common prefix and suffix, the places
    /// in it kept as [`Editor::replace_text_keeping_places`] keeps them. Returns whether
    /// anything changed.
    pub fn replace_buffer_contents(
        &mut self,
        id: BufferId,
        text: &str,
        source: TxnSource,
    ) -> Result<bool, WireError> {
        self.replace_text_keeping_places(id, text, source)
    }

    /// Replace the text of `id` with `text` as one transaction of `source`: only the part
    /// between the common prefix and suffix. A place in the part kept stays at its text; a
    /// place in the part replaced (point, another window's point or first line) keeps its
    /// line and column, as near as the new text allows. Returns whether anything changed.
    pub(crate) fn replace_text_keeping_places(
        &mut self,
        id: BufferId,
        text: &str,
        source: TxnSource,
    ) -> Result<bool, WireError> {
        let buffer = self.buf(id)?;
        let rope = buffer.rope();
        let (old_len, new_len) = (rope.len_chars(), text.chars().count());
        let prefix = rope
            .chars()
            .zip(text.chars())
            .take_while(|(a, b)| a == b)
            .count();
        if prefix == old_len && prefix == new_len {
            return Ok(false);
        }
        let mut tail = rope.chars_at(old_len);
        let suffix = text
            .chars()
            .rev()
            .take(old_len.min(new_len) - prefix)
            .take_while(|c| tail.prev() == Some(*c))
            .count();
        let middle: String = text
            .chars()
            .skip(prefix)
            .take(new_len - prefix - suffix)
            .collect();
        let old_end = old_len - suffix;
        let new_rope = ropey::Rope::from_str(text);
        let place = |pos: usize| -> usize {
            if pos <= prefix {
                pos
            } else if pos >= old_end {
                pos + new_len - old_len
            } else {
                let line = rope.char_to_line(pos);
                let column = pos - rope.line_to_char(line);
                if line >= new_rope.len_lines() {
                    return new_len;
                }
                let start = new_rope.line_to_char(line);
                let line_text = new_rope.line(line);
                let mut width = line_text.len_chars();
                if line_text.chars().last() == Some('\n') {
                    width -= 1;
                }
                start + column.min(width)
            }
        };
        let point = place(buffer.point());
        let marks: Vec<_> = buffer
            .mark_positions()
            .into_iter()
            .map(|(mark, pos)| (mark, place(pos)))
            .collect();
        // Ranges (diagnostics, the Lisp's overlays) are kept, as the places are: one in the
        // part kept follows its text, one in the part replaced keeps its lines and columns
        // as near as the new text allows, instead of shrinking to where the part was
        // (spec/core/text.md#R7a).
        let ranges: Vec<(crate::ranges::RangeId, usize, usize)> = buffer
            .overlays()
            .ranges()
            .iter()
            .filter(|r| r.start < old_end && r.end > prefix)
            .map(|r| (r.id, place(r.start), place(r.end)))
            .collect();
        self.edit(id, source, None, |rec| {
            rec.delete(prefix, old_end)?;
            rec.insert(prefix, &middle)?;
            rec.set_point(point)
        })?;
        if let Some(leaf) = self.tree.buffer_mut(id) {
            for (mark, pos) in marks {
                leaf.set_mark(mark, pos);
            }
            leaf.overlays_mut().place(&ranges);
        }
        Ok(true)
    }

    // ----- what the commands do ------------------------------------------------------------

    /// Ask a yes-or-no question in the minibuffer and run `yes` if the answer is yes. `RET`
    /// on an empty input answers no.
    pub fn confirm(
        &mut self,
        question: &str,
        yes: impl Fn(&mut Editor) -> Result<AfterPrompt, WireError> + Send + Sync + 'static,
    ) -> Result<(), WireError> {
        let prompt = Prompt::call(format!("{question} (yes or no) "), move |ed, answer| {
            if answer == "yes" {
                yes(ed)
            } else {
                ed.set_message("Cancelled");
                Ok(AfterPrompt::Done)
            }
        });
        self.prompt(
            prompt
                .candidates(vec![Candidate::new("no"), Candidate::new("yes")])
                .require_match(true),
        )
    }

    /// Prompt for a path with completion and run `command` with the answer. The input
    /// starts as the directory of `buffer`.
    pub fn prompt_for_path(
        &mut self,
        prompt: &str,
        buffer: BufferId,
        command: &str,
    ) -> Result<(), WireError> {
        let dir = self.default_directory(buffer);
        let mut initial = match self.default_directory_name(buffer) {
            crate::remote::FileName::Remote(remote) => self.shown_remote_name(&remote),
            // A local directory whose text looks remote is written quoted, so that the
            // prompt never takes it as a host's name (remote-files R161, R6).
            crate::remote::FileName::Local(_) if crate::remote::path_looks_remote(&dir) => {
                format!("/:{}", dir.display())
            }
            crate::remote::FileName::Local(_) => self.abbreviate_path(&dir),
        };
        if !initial.ends_with('/') {
            initial.push('/');
        }
        // Visiting previews the file selected, as consult does; writing does not.
        let preview = matches!(command, "find-file" | "find-file-other-window");
        self.prompt(
            Prompt::new(prompt, PromptAction::Command(command.to_owned()))
                .keep_order()
                .completion(PathCompletion { dir: dir.clone() })
                .initial_input(initial)
                .category(Category::Files { dir })
                .preview(preview),
        )
    }

    /// The path `answer` names at a prompt opened from `buffer`.
    fn answered_path(&self, buffer: BufferId, answer: &str) -> Result<PathBuf, WireError> {
        if answer.is_empty() {
            return Err(WireError::new(BAD_INPUT, "Empty file name"));
        }
        let path = self.expand_path(answer, &self.default_directory(buffer));
        let is_dir = self
            .broker
            .files()
            .metadata(&path)
            .is_ok_and(|m| m.kind == FileKind::Dir);
        let shown = self.abbreviate_path(&path);
        if is_dir {
            return Err(WireError::new(
                FILE_ERROR,
                format!("{shown} is a directory"),
            ));
        }
        if answer.ends_with('/') {
            return Err(WireError::new(
                FILE_ERROR,
                format!("No such directory: {shown}"),
            ));
        }
        Ok(path)
    }

    fn find_file_named(&mut self, buffer: BufferId, answer: &str) -> Result<(), WireError> {
        // A remote name, typed or relative to a remote buffer's directory (R5).
        if !answer.is_empty() {
            let dir = self.default_directory_name(buffer);
            if let crate::remote::FileName::Remote(name) = self.expand_file_name(answer, &dir)? {
                if answer.ends_with('/') {
                    return self.remote_dired(&name).map(|_| ());
                }
                return self.open_remote_file(&name).map(|_| ());
            }
        }
        // A directory opens in dired (a package's directory buffer), as in Emacs.
        if !answer.is_empty() {
            let path = self.expand_path(answer, &self.default_directory(buffer));
            if self
                .broker
                .files()
                .metadata(&path)
                .is_ok_and(|m| m.kind == FileKind::Dir)
            {
                return self.open_directory(&path).map(|_| ());
            }
        }
        let path = self.answered_path(buffer, answer)?;
        let (id, visited) = self.visit_path(&path)?;
        let from = self.current_workspace();
        self.switch_to_buffer(id)?;
        self.note_file_opened(id);
        if visited == Visited::New {
            self.set_message("(New file)");
        }
        // A file is visited by one buffer, wherever it is: go to it instead of opening the
        // file a second time.
        let to = self.current_workspace();
        if to != from {
            let message = format!(
                "{} is open in workspace {}",
                self.buffer_name(id).unwrap_or(""),
                self.workspace_name(to).unwrap_or("")
            );
            self.set_message(message);
        }
        Ok(())
    }

    fn write_file_named(&mut self, buffer: BufferId, answer: &str) -> Result<(), WireError> {
        let path = self.answered_path(buffer, answer)?;
        let own = self.buffer_file(buffer) == Some(path.as_path());
        if !own && self.broker.files().metadata(&path).is_ok() {
            let question = format!("File {} exists; overwrite?", self.abbreviate_path(&path));
            return self.confirm(&question, move |ed| {
                ed.write_file(buffer, &path)?;
                Ok(AfterPrompt::Done)
            });
        }
        self.write_file(buffer, &path)
    }

    /// Remove a buffer, asking first if it visits a file and has unsaved changes.
    fn kill_buffer_asking(&mut self, id: BufferId) -> Result<(), WireError> {
        // A terminal whose program lives in the daemon: detach it or kill it?
        if let Some(asked) = self.terminal_close_asking(id) {
            return asked;
        }
        self.buf(id)?;
        // spec: core/files#R83
        if self.holds_unsaved_work(id) {
            let name = self.buffer_name(id).unwrap_or("").to_owned();
            return self.confirm(
                &format!("Buffer {name} modified; kill anyway?"),
                move |_| {
                    Ok(AfterPrompt::Run {
                        command: KILL_DISCARD.to_owned(),
                        prefix_arg: None,
                        args: vec![Value::Int(id as i64)],
                    })
                },
            );
        }
        self.remove_buffer(id)
    }
}

/// The string a command was given as its first argument, if any.
fn string_arg(inv: &Invocation) -> Result<Option<&str>, WireError> {
    match inv.args.first() {
        None => Ok(None),
        Some(Value::Str(text)) => Ok(Some(text)),
        Some(other) => Err(WireError::new(
            BAD_INPUT,
            format!("{} takes a string, not {other:?}", inv.command),
        )),
    }
}

/// Quit because the last window or frame was closed: that is easily done by mistake, so it
/// asks even when nothing would be lost. When something would, the question is
/// `save-buffers-kill-terminal`'s, and there is only that one.
pub(crate) fn quit_from_the_last(ed: &mut Editor) -> Result<(), WireError> {
    fn quit(ed: &mut Editor) -> Result<(), WireError> {
        match ed.run_command_with_args("save-buffers-kill-terminal", None, Vec::new()) {
            crate::editor::KeyOutcome::Failed { error, .. } => Err(error),
            _ => Ok(()),
        }
    }
    if !quit_losses(ed).is_empty() {
        return quit(ed);
    }
    let prompt = Prompt::call("Quit edom? (y or n) ", |ed, typed| {
        if typed.trim() == "y" {
            quit(ed)?;
        }
        Ok(AfterPrompt::Done)
    })
    .candidates(vec![Candidate::new("n"), Candidate::new("y")])
    .require_match(true)
    .layer(crate::lisp_read::Y_OR_N_P_MAP);
    ed.prompt(prompt)
}

/// What a quit would lose: unsaved changes to files, and the text of buffers without a file
/// too large for the session, which come back empty (FILES-0017).
fn quit_losses(ed: &mut Editor) -> Vec<String> {
    // Saves being written count once they are (FILES-0020); one that does not finish is
    // said, and the question still asked (R86): its auto-save data stays.
    let stuck = match ed.saves_wait_for() {
        Ok(()) => Vec::new(),
        Err(paths) => ed.say_saves_stuck(&paths),
    };
    // Files' buffers and the packages' unsaved work (R82).
    let unsaved = ed.unsaved_work_buffers().len();
    let large = ed.session_texts_too_large();
    let mut losses = stuck;
    match unsaved {
        0 => {}
        1 => losses.push("1 buffer has unsaved changes".to_owned()),
        n => losses.push(format!("{n} buffers have unsaved changes")),
    }
    // Downloads waiting for where to keep them are lost by a quit (spec/web/browser.md#R193).
    match ed.web_downloads_waiting() {
        0 => {}
        1 => losses.push("1 download waits for where to keep it".to_owned()),
        n => losses.push(format!("{n} downloads wait for where to keep them")),
    }
    // And those being copied to another volume (spec/web/browser.md#R197).
    let copying = ed.web_downloads_copying();
    match copying {
        0 => {}
        1 => losses.push("1 download is being copied".to_owned()),
        n => losses.push(format!("{n} downloads are being copied")),
    }
    if !large.is_empty() {
        let limit = crate::session::SESSION_TEXT_LIMIT / 1024;
        losses.push(match large.as_slice() {
            [one] => format!("{one} is over {limit} KiB and comes back empty"),
            many => format!(
                "{} are over {limit} KiB each and come back empty",
                many.join(", ")
            ),
        });
    }
    losses
}

/// Ask before `verb` (quit, restart) what it would lose ([`quit_losses`]), and then `then`.
fn confirm_quit(
    ed: &mut Editor,
    verb: &'static str,
    then: fn(&mut Editor),
) -> Result<(), WireError> {
    let losses = quit_losses(ed);
    if losses.is_empty() {
        then(ed);
        return Ok(());
    }
    let question = format!("{}; {verb} anyway?", losses.join(", and "));
    ed.confirm(&question, move |ed| {
        ed.web_downloads_abandon_copies();
        then(ed);
        Ok(AfterPrompt::Done)
    })
}

/// How a quit edom did not start itself goes on ([`Editor::begin_system_quit`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemQuit {
    /// The quit is requested ([`Editor::quit_requested`]): nothing to ask.
    Now,
    /// The question about unsaved work is open; its yes requests the quit, its no or a
    /// cancel leaves the prompt closed with no quit requested.
    Asking,
}

impl Editor {
    /// A quit asked for from outside edom: by macOS (`ask`: a log out, a restart, the
    /// Dock's Quit, which a no may refuse; spec/shell/app.md#R106) or by a signal (no
    /// questions, R107). Every modified file buffer is auto-saved first, so that a question
    /// that times out, or a process ended after it, loses nothing typed. Then, with `ask`
    /// and unsaved work, save-buffers-kill-terminal's question is asked (a prompt that was
    /// open is closed first: the question is what the owner must see); otherwise the quit
    /// is requested.
    pub fn begin_system_quit(&mut self, ask: bool) -> SystemQuit {
        self.do_auto_save();
        if !ask {
            self.request_quit();
            return SystemQuit::Now;
        }
        self.abort_prompt();
        if confirm_quit(self, "quit", Editor::request_quit).is_err() {
            // The question could not be asked: the auto-saves keep what was typed.
            self.request_quit();
        }
        if !self.quit_requested() && self.minibuffer().is_some() {
            SystemQuit::Asking
        } else {
            self.request_quit();
            SystemQuit::Now
        }
    }

    /// Save every buffer with unsaved changes to its file, without the questions of
    /// `save-buffer`: `save-buffers-restart-edom` and degraded mode's `s`. A file that
    /// changed on disk since its buffer read or saved it is not written over, and counts as
    /// a failure, so that the owner decides (spec/shell/app.md#R99). Each is saved on its
    /// own, a bug in one included; what could not be saved is returned, one line each.
    pub fn save_all_file_buffers(&mut self) -> Vec<String> {
        let mut failed = Vec::new();
        for id in self.modified_file_buffers() {
            let name = self.buffer_name(id).unwrap_or("").to_owned();
            let saved = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.saves_wait()?;
                let on_disk = self.visits.get(&id).is_some_and(|info| info.on_disk);
                if on_disk && self.file_changed_since_visit(id) {
                    return Err(WireError::new(
                        BAD_INPUT,
                        "changed on disk since visited; not written over",
                    ));
                }
                self.write_visited(id)
            }));
            match saved {
                Ok(Ok(())) => {}
                Ok(Err(error)) => failed.push(format!("{name}: {}", error.message)),
                Err(_) => failed.push(format!("{name}: an internal error (logged)")),
            }
        }
        failed.extend(self.save_remote_buffers_waiting());
        failed
    }

    /// Hand every modified remote buffer's save to its host and wait at most 5 s for the
    /// answers (remote-files R70, R164): what is not saved then is said, each as a line.
    fn save_remote_buffers_waiting(&mut self) -> Vec<String> {
        let mut failed = Vec::new();
        let mut waiting = Vec::new();
        for id in self.modified_remote_buffers() {
            let name = self.buffer_name(id).unwrap_or("").to_owned();
            let saving =
                || self.remote_buffer_state(id) == Some(crate::remote::RemoteBufferState::Saving);
            if saving() {
                waiting.push(id);
                continue;
            }
            match self.remote_save(id, false) {
                Ok(()) => waiting.push(id),
                Err(error) => failed.push(format!("{name}: {}", error.message)),
            }
        }
        let deadline = std::time::Instant::now() + REMOTE_SAVE_WAIT;
        while waiting.iter().any(|id| {
            self.remote_buffer_state(*id) == Some(crate::remote::RemoteBufferState::Saving)
        }) && std::time::Instant::now() < deadline
        {
            self.poll_background();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        for id in waiting {
            if !self.buffer_modified(id) {
                continue;
            }
            let name = self.buffer_name(id).unwrap_or("").to_owned();
            let host = self
                .buffer_file_name(id)
                .and_then(|name| match name {
                    crate::remote::FileName::Remote(remote) => Some(remote.host().to_owned()),
                    crate::remote::FileName::Local(_) => None,
                })
                .map(|host| crate::unicode::shown_name(&host, 200))
                .unwrap_or_default();
            failed.push(format!(
                "{name}'s save to {host} is not confirmed (its text is in the auto-save file)"
            ));
        }
        failed
    }
}

/// How long a quit's or a restart's save-all waits for remote saves (remote-files R70).
const REMOTE_SAVE_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Define the file and buffer commands and their Emacs keys.
pub(crate) fn install(ed: &mut Editor) {
    use Effect::{External, Local};

    // The core's: the places are the core's list, which the lsp package's `g d` and `M-.`
    // and Agda's fill, so going back works with either package on its own.
    ed.define_command(
        Command::new(
            "xref-go-back",
            External,
            "Go back to where point was before the last jump to a definition, by the language \
             server or by Agda; several jumps are gone back one at a time. Opens the file again \
             if its buffer was killed.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "M-,")])
        .run(|ed, _| ed.xref_go_back()),
    );
    ed.define_command(
        Command::new(
            "find-file",
            External,
            "Read a file name in the minibuffer, with completion, and switch to a buffer visiting \
             that file, reading it into the current workspace if no buffer visits it yet. If a \
             buffer of another workspace visits it, goes to that workspace. A file that does not \
             exist gets an empty buffer and is created when that is saved. Given a file name as \
             an argument, visits it without asking. Reads the file system.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-x C-f")])
        .run(|ed, inv| match string_arg(inv)? {
            Some(answer) => ed.find_file_named(inv.buffer, answer),
            None => ed.prompt_for_path("Find file: ", inv.buffer, "find-file"),
        }),
    );
    ed.define_command(
        Command::new(
            "save-buffer",
            External,
            "Save the buffer to its file if it has unsaved changes. The file is replaced \
             atomically and keeps its permissions and line endings. A buffer with no file asks for \
             one, as write-file does.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-x C-s")])
        .run(|ed, inv| {
            // A remote buffer visits its file on its host (remote-files R164).
            if ed.buffer_file_name(inv.buffer).is_none() {
                return ed.prompt_for_path("Write file: ", inv.buffer, "write-file");
            }
            ed.save_buffer_in_background(inv.buffer)
        }),
    );
    ed.define_command(
        Command::new(
            "write-file",
            External,
            "Read a file name in the minibuffer, save the buffer there and make it visit that \
             file. Asks before replacing an existing file. Given a file name as an argument, does \
             not read one.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-x C-w")])
        .run(|ed, inv| match string_arg(inv)? {
            Some(answer) => ed.write_file_named(inv.buffer, answer),
            None => ed.prompt_for_path("Write file: ", inv.buffer, "write-file"),
        }),
    );
    ed.define_command(
        Command::new(
            "revert-buffer",
            External,
            "Replace the buffer's text with its file's, without asking. This is one undo step, so \
             undo brings the discarded text back. Reads the file system.",
            here!(),
        )
        .run(|ed, inv| ed.revert_buffer(inv.buffer)),
    );
    ed.define_command(Command::new("kill-buffer", Local, "Read the name of a buffer of the current workspace in the minibuffer (the current \
         buffer by default) and remove that buffer. A buffer with unsaved changes to a file is removed only after a yes, by \
         kill-buffer-discard-changes. Removing a buffer cannot be undone.", here!()).keys(&[(GLOBAL_LAYER, "C-x k")]).run(|ed, inv| match string_arg(inv)? {
            Some(name) => {
                let id = match name {
                    "" => inv.buffer,
                    name => ed.find_buffer_here(name).ok_or_else(|| {
                        WireError::new(BAD_INPUT, format!("No buffer named {name}"))
                    })?,
                };
                ed.kill_buffer_asking(id)
            }
            None => {
                let candidates = ed.buffer_candidates(true);
                let action = PromptAction::Command("kill-buffer".to_owned());
                ed.prompt(
                    Prompt::new("Kill buffer: ", action)
                        .candidates(candidates)
                        .category(Category::Buffers)
                        .require_match(true)
                        .keep_order(),
                )
            }
        }));
    ed.define_command(
        Command::new(
            "kill-current-buffer",
            Local,
            "Remove the current buffer and switch to the workspace's most recently used other \
             one, or to a new *scratch* if it was the workspace's last. A buffer \
             with unsaved changes to a file is removed only after a yes, by \
             kill-buffer-discard-changes. Removing a buffer cannot be undone.",
            here!(),
        )
        .run(|ed, inv| ed.kill_buffer_asking(inv.buffer)),
    );
    ed.define_command(
        Command::new(
            KILL_DISCARD,
            External,
            "Remove a buffer (the current one, or the one whose id is given) without asking, \
             discarding any unsaved changes. This cannot be undone, which is why it is declared \
             external although no file changes.",
            here!(),
        )
        .run(|ed, inv| {
            let id = match inv.args.first() {
                None => inv.buffer,
                Some(Value::Int(id)) => BufferId::try_from(*id).unwrap_or(0),
                Some(other) => {
                    return Err(WireError::new(
                        BAD_INPUT,
                        format!("{KILL_DISCARD} takes a buffer id, not {other:?}"),
                    ));
                }
            };
            ed.remove_buffer(id)
        }),
    );
    ed.define_command(
        Command::new(
            "save-buffers-kill-terminal",
            External,
            "Quit the application. Asks first if a buffer has unsaved changes to its file; it \
             does not save them. C-x C-c and s-q (an init file may make s-q do nothing; \
             decision 0035).",
            here!(),
        )
        .run(|ed, _| confirm_quit(ed, "quit", Editor::request_quit)),
    );
    ed.define_command(
        Command::new(
            "restart-edom",
            External,
            "Quit edom and start it again, as save-buffers-kill-terminal quits: asks first if a \
             buffer has unsaved changes to its file. The session (buffers, windows, workspaces) \
             is saved and restored as at any quit, and the init files load afresh.",
            here!(),
        )
        .run(|ed, _| confirm_quit(ed, "restart", Editor::request_restart)),
    );
    ed.define_command(
        Command::new(
            "save-buffers-restart-edom",
            External,
            "Save every buffer with unsaved changes to its file without asking, then quit \
             edom and start it again: what edom offers after repeated internal errors \
             (SHELL-0002). A buffer that cannot be saved is said, and the restart waits for \
             another try.",
            here!(),
        )
        .run(|ed, _| {
            let failed = ed.save_all_file_buffers();
            if failed.is_empty() {
                ed.request_restart();
                return Ok(());
            }
            ed.set_message(format!("Not restarted; not saved: {}", failed.join("; ")));
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "copy-buffer-file-path",
            Local,
            "Put the absolute path of the buffer's file on the kill ring, or the buffer's \
             directory if it visits no file.",
            here!(),
        )
        .run(|ed, inv| {
            let path = match ed.buffer_file(inv.buffer) {
                Some(path) => path.to_owned(),
                None => ed.default_directory(inv.buffer),
            };
            let path = path.display().to_string();
            ed.set_message(format!("Copied: {path}"));
            ed.kill_ring.push(path);
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "copy-whole-buffer-to-clipboard",
            Local,
            "Put the whole text of the buffer on the kill ring and the system clipboard \
             (the owner's copy-whole-buffer-to-clipboard, SPC b y).",
            here!(),
        )
        .run(|ed, inv| {
            let text = ed.buf(inv.buffer)?.text();
            if text.is_empty() {
                ed.set_message("The buffer is empty");
                return Ok(());
            }
            let lines = text.lines().count();
            ed.kill_ring.push(text);
            ed.set_message(format!("Buffer copied to clipboard ({lines} lines)"));
            Ok(())
        }),
    );
}

/// edom's leader keys for files and buffers (decision 0035). Called when evil
/// defines its layers.
pub(crate) fn bind_leader(ed: &mut Editor) {
    for (key, command) in [
        ("SPC .", "find-file"),
        ("SPC b d", "kill-current-buffer"),
        ("SPC b k", "kill-current-buffer"),
        ("SPC b r", "revert-buffer"),
        ("SPC f s", "save-buffer"),
        ("SPC f S", "write-file"),
        ("SPC f y", "copy-buffer-file-path"),
        ("SPC f Y", "copy-file-to-clipboard"),
        ("SPC q q", "save-buffers-kill-terminal"),
    ] {
        ed.bind_key_str(EVIL_LEADER_LAYER, key, command)
            .expect("leader binding is valid");
    }
    crate::pickers::bind_leader(ed);
}

/// At most this many places are kept to go back to.
const JUMP_BACK_MAX: usize = 100;

impl Editor {
    /// Remember where point is in the current buffer's file, for `M-,` (xref-go-back)
    /// after a jump to a definition: the language server's, Agda's. Shared by them, as
    /// xref's marker stack is in Emacs. With evil on it is a jump too, so `C-o` comes back
    /// to it (evil R16).
    pub fn remember_jump(&mut self) {
        self.evil_push_jump();
        let buffer = self.current_buffer();
        if let (Some(path), Some(leaf)) = (
            self.buffer_file(buffer).map(Path::to_owned),
            self.buffer(buffer),
        ) {
            let point = leaf.point();
            self.jump_back.push((path, point));
            if self.jump_back.len() > JUMP_BACK_MAX {
                self.jump_back.remove(0);
            }
        }
    }

    /// The place [`Editor::remember_jump`] kept last, taken off the list.
    pub fn take_jump_back(&mut self) -> Option<(PathBuf, usize)> {
        self.jump_back.pop()
    }

    /// `xref-go-back` (`M-,`): go back to the place [`Editor::remember_jump`] kept last,
    /// before a jump to a definition, whichever package made the jump.
    pub fn xref_go_back(&mut self) -> Result<(), WireError> {
        let (path, point) = self
            .take_jump_back()
            .ok_or_else(|| WireError::new(XREF_ERROR, "Nowhere to go back to"))?;
        // A place a package kept (a language server's location): a path here (R161).
        let buffer = self.open_local_file(&path)?;
        let point = point.min(self.buf(buffer)?.len_chars());
        self.set_point(buffer, point)
    }
}

/// Error kind: `xref-go-back` has nowhere to go.
pub const XREF_ERROR: &str = "xref-error";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoding_refuses_bad_utf8_and_recognises_crlf() {
        assert_eq!(
            decode(b"a\nb\n".to_vec()),
            Ok(("a\nb\n".to_owned(), LineEnding::Lf))
        );
        assert_eq!(
            decode(b"a\r\nb\r\n".to_vec()),
            Ok(("a\nb\n".to_owned(), LineEnding::Crlf))
        );
        assert_eq!(
            decode(b"a\r\nb".to_vec()),
            Ok(("a\nb".to_owned(), LineEnding::Crlf))
        );
        // Mixed endings and lone carriage returns are kept as text.
        assert_eq!(
            decode(b"a\r\nb\n".to_vec()),
            Ok(("a\r\nb\n".to_owned(), LineEnding::Lf))
        );
        assert_eq!(
            decode(b"a\rb".to_vec()),
            Ok(("a\rb".to_owned(), LineEnding::Lf))
        );
        assert_eq!(decode(Vec::new()), Ok((String::new(), LineEnding::Lf)));
        let error = decode(b"ok\xff\xfe".to_vec()).unwrap_err();
        assert_eq!(error, "not valid UTF-8 (first bad byte at offset 2)");
    }

    #[test]
    fn encoding_inverts_decoding() {
        for bytes in [
            &b"a\r\nb\r\n"[..],
            b"a\r\nb",
            b"a\nb\n",
            b"a\r\nb\n",
            b"\r\r\n",
            b"",
            "\u{feff}λ\r\n".as_bytes(),
        ] {
            let (text, line_ending) = decode(bytes.to_vec()).unwrap();
            let rope = ropey::Rope::from_str(&text);
            assert_eq!(encode(&rope, line_ending), bytes, "{bytes:?}");
        }
    }

    #[test]
    fn lines_are_counted_like_wc_plus_an_open_last_line() {
        for (text, lines) in [("", 0), ("a", 1), ("a\n", 1), ("a\nb", 2), ("\n\n", 2)] {
            assert_eq!(count_lines(&ropey::Rope::from_str(text)), lines, "{text:?}");
        }
    }

    #[test]
    fn uniquify_uses_as_few_directories_as_tell_the_files_apart() {
        let dirs = |paths: &[&str]| -> Vec<Vec<String>> {
            paths.iter().map(|p| parents(Path::new(p))).collect()
        };
        assert_eq!(
            uniquify("m.rs", &dirs(&["/a/x/m.rs", "/a/y/m.rs"])),
            ["m.rs<x>", "m.rs<y>"]
        );
        assert_eq!(
            uniquify("m.rs", &dirs(&["/a/x/m.rs", "/b/x/m.rs", "/b/y/m.rs"])),
            ["m.rs<a/x>", "m.rs<b/x>", "m.rs<b/y>"]
        );
        assert_eq!(
            uniquify("m.rs", &dirs(&["/m.rs", "/x/m.rs"])),
            ["m.rs</>", "m.rs<x>"]
        );
        assert_eq!(uniquify("m.rs", &dirs(&["/x/m.rs"])), ["m.rs<x>"]);
    }
}
