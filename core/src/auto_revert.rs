//! Files that change on disk: Emacs's auto-revert and its protection against simultaneous
//! editing (docs/design/decisions/files.md, FILES-0016).
//!
//! The editor keeps, for each buffer that visits a file, a [`Stamp`] of the file as it was
//! when it was read or saved (`visited`) and as it was last seen (`seen`): its modification
//! time, its length and, for a file of at most [`HASH_LIMIT`] bytes, a hash of its bytes.
//!
//! - **The watcher** is a thread of its own. Every `auto-revert-interval` it looks at each
//!   watched file with one `stat`, and reads it only when the stat differs from what was
//!   seen, or while the stamp is *racy*: taken within [`RACY_NS`] of the file's modification
//!   time, so that a write in the same tick of a coarse clock would leave the stat as it
//!   was. A racy stamp is checked by its hash until the file's time is older than that. What
//!   it finds goes to the editor through the front end's waker, and the editor's thread
//!   applies it in [`Editor::poll_background`]. Nothing is read on the editor's thread but
//!   what a revert puts into the buffer, and the thread runs only once there is a waker.
//! - **An unmodified buffer** whose file changed is reverted the way `revert-buffer` does it:
//!   one transaction of source `disk` in the undo log, point and the windows' places kept.
//! - **A modified buffer** is left as it is. The first command that would edit it
//!   (one of effect `reversible`) asks "NAME changed on disk; really edit the buffer?
//!   (y, n, r)" as Emacs's `ask-user-about-supersession-threat` does: `y` runs the command,
//!   `n` does not, `r` reverts the buffer from the file. Saving over a file changed since it
//!   was read asks "NAME has changed since visited or saved. Save anyway?".
//! - **A file deleted** leaves its buffer as it is, says `deleted` in the mode line, and is
//!   written again by the next save. A file that comes back is a file that changed.
//!
//! - **A file a package keeps in step itself** (helia's sync replica,
//!   [`service::WatchesFile`]) is watched the same way, whatever the modes, but never
//!   reverted, held or asked about: what the watcher finds goes to the package, as the
//!   event [`event::FileChangedOnDisk`] with the bytes read (decision 0196).
//!
//! Pages, terminals and PDFs visit no file and are not watched.
//!
//! [`service::WatchesFile`]: crate::package::service::WatchesFile
//! [`event::FileChangedOnDisk`]: crate::package::event::FileChangedOnDisk

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use edom_protocol::{BufferId, Effect, Value, WireError};

use crate::browse::BackgroundWaker;
use crate::editor::{Editor, KeyOutcome};
use crate::fs::{FileAccess, FileKind, FsErrorKind, Metadata};
use crate::here;
use crate::minibuffer::BAD_INPUT;
use crate::mode::Mode;
use crate::mode_line::{ModeLineSegment, SegmentPlace, SegmentText};
use crate::package::SettingKind;
use crate::KeyChord;

/// The buffer's minor mode: revert it when its file changes on disk.
pub const AUTO_REVERT_MODE: &str = "auto-revert-mode";
/// The global mode: revert every buffer that visits a file. On by default.
pub const GLOBAL_AUTO_REVERT_MODE: &str = "global-auto-revert-mode";
/// The setting: how often the files are looked at, in seconds.
pub const AUTO_REVERT_INTERVAL: &str = "auto-revert-interval";
/// The setting: whether the global mode also lists directory buffers (dired) again when
/// their directory changes. Off by default, as in Emacs.
pub const GLOBAL_AUTO_REVERT_NON_FILE_BUFFERS: &str = "global-auto-revert-non-file-buffers";
/// What the first edit of a buffer whose file changed asks, by Emacs's name for it.
pub const SUPERSESSION_QUESTION: &str = "ask-user-about-supersession-threat";

/// How often the files are looked at unless `auto-revert-interval` says otherwise. Emacs's
/// default is 5 seconds, because there each check runs on the one thread; here it is a
/// `stat` per file on a thread of its own (FILES-0016).
pub const DEFAULT_AUTO_REVERT_INTERVAL: Duration = Duration::from_secs(1);
/// The shortest interval: a smaller setting is this.
pub const MIN_AUTO_REVERT_INTERVAL: Duration = Duration::from_millis(100);
/// Files of at most this many bytes are hashed when they are read or written, so that a
/// change the stat does not show is still seen, and a file touched but not changed is not
/// reverted. Larger files are compared by their stat alone.
pub const HASH_LIMIT: u64 = 1024 * 1024;
/// A stamp taken within this long of the file's modification time is racy: a write in
/// the same tick could leave the stat unchanged. Two seconds covers file systems that keep
/// whole seconds (HFS+, FAT, many network file systems).
pub const RACY_NS: i64 = 2_000_000_000;

/// A fast hash of a file's bytes, to tell two contents apart (not against an adversary):
/// eight bytes at a time, rotated, xored and multiplied, as FxHash does.
pub(crate) fn content_hash(bytes: &[u8]) -> u64 {
    const K: u64 = 0x517c_c1b7_2722_0a95;
    let mut hash = bytes.len() as u64;
    let (words, rest) = bytes.as_chunks::<8>();
    for word in words {
        hash = (hash.rotate_left(5) ^ u64::from_le_bytes(*word)).wrapping_mul(K);
    }
    for byte in rest {
        hash = (hash.rotate_left(5) ^ u64::from(*byte)).wrapping_mul(K);
    }
    hash
}

/// [`content_hash`] of `bytes` when there are at most [`HASH_LIMIT`] of them.
pub(crate) fn hash_if_small(bytes: &[u8]) -> Option<u64> {
    (bytes.len() as u64 <= HASH_LIMIT).then(|| content_hash(bytes))
}

/// What a file was at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stamp {
    mtime_ns: Option<i64>,
    len: u64,
    /// [`content_hash`] of its bytes, for a file of at most [`HASH_LIMIT`] bytes.
    hash: Option<u64>,
    /// Taken so soon after the file was written that a later write could keep the stat.
    racy: bool,
}

impl Stamp {
    fn of(metadata: &Metadata, hash: Option<u64>, now_ns: i64) -> Stamp {
        Stamp {
            mtime_ns: metadata.modified_ns,
            len: metadata.len,
            hash,
            racy: metadata
                .modified_ns
                .is_none_or(|t| now_ns.saturating_sub(t) < RACY_NS),
        }
    }

    /// Whether `metadata` shows the file as this stamp does.
    fn stat_same(&self, metadata: &Metadata) -> bool {
        self.mtime_ns == metadata.modified_ns && self.len == metadata.len
    }

    /// Whether the two are known to be the same content: by their hashes where both have
    /// one, else by their stats.
    fn same_content(&self, other: &Stamp) -> bool {
        match (self.hash, other.hash) {
            (Some(a), Some(b)) => a == b && self.len == other.len,
            _ => self.mtime_ns == other.mtime_ns && self.len == other.len,
        }
    }
}

/// How a visited file stands against its buffer, as the watcher last saw it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DiskState {
    /// The buffer is based on what is on disk.
    #[default]
    InStep,
    /// Someone else wrote the file since the buffer read or saved it, and the buffer was not
    /// reverted (it has unsaved changes, or the new content could not be read).
    Changed,
    /// The file is gone; the buffer keeps its text and the next save writes it again.
    Deleted,
}

/// What the editor knows of one buffer's file.
#[derive(Debug, Clone, Default)]
struct Tracked {
    /// The file when the buffer's text was read from it or written to it; `None` when it
    /// was not there (a new file).
    visited: Option<Stamp>,
    /// The file when the watcher last looked; `None` when it was not there.
    seen: Option<Stamp>,
    /// Which edition of `seen` the watcher is given: a finding about an older one is
    /// dropped (the buffer was saved or reverted meanwhile).
    gen: u64,
    state: DiskState,
    /// `y` was answered to the question about the change seen now.
    accepted: bool,
    /// The change seen now could not be read into the buffer: not tried again until the
    /// file changes again.
    unreadable: bool,
    /// The buffer shows a directory (dired), listed again when it changes.
    dir: bool,
    /// The watcher is to read the file again and say what it holds, changed or not: the
    /// buffer's changes were undone, and it is reverted to what the file holds now, read
    /// off the editor's thread (M6 of the round-3 audit).
    reread: bool,
}

/// One file or directory for the watcher.
#[derive(Debug, Clone)]
struct Watch {
    buffer: BufferId,
    path: PathBuf,
    seen: Option<Stamp>,
    gen: u64,
    dir: bool,
    /// The longest file that is read.
    max_len: u64,
    /// Read it and report it as changed whatever its stat says ([`Tracked::reread`]).
    reread: bool,
}

/// What the watcher found.
#[derive(Debug)]
enum Observed {
    /// The content is what was seen; the stamp is newer (touched, or no longer racy).
    Quiet(Stamp),
    /// The content changed: the new stamp and the bytes, if they could be read.
    Changed(Stamp, Option<Vec<u8>>),
    /// The file is not there any more.
    Gone,
}

/// What the editor shares with the watcher.
struct Shared {
    state: Mutex<SharedState>,
    wake: Condvar,
}

#[derive(Default)]
struct SharedState {
    watch: Vec<Watch>,
    files: Option<FileAccess>,
    found: Vec<(BufferId, u64, Observed)>,
    interval: Duration,
    /// Look now instead of at the end of the interval (the frame got the focus).
    soon: bool,
    stop: bool,
}

fn lock(shared: &Shared) -> MutexGuard<'_, SharedState> {
    shared.state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The editor's side: the modes, what each buffer's file was, the watcher's handle.
pub(crate) struct AutoRevert {
    global: bool,
    local: HashSet<BufferId>,
    tracked: HashMap<BufferId, Tracked>,
    next_gen: u64,
    /// The watcher's list is out of date.
    dirty: bool,
    shared: Arc<Shared>,
    started: bool,
}

impl Default for AutoRevert {
    fn default() -> AutoRevert {
        AutoRevert {
            global: true,
            local: HashSet::new(),
            tracked: HashMap::new(),
            next_gen: 0,
            dirty: true,
            shared: Arc::new(Shared {
                state: Mutex::new(SharedState {
                    interval: DEFAULT_AUTO_REVERT_INTERVAL,
                    ..SharedState::default()
                }),
                wake: Condvar::new(),
            }),
            started: false,
        }
    }
}

impl Drop for AutoRevert {
    fn drop(&mut self) {
        lock(&self.shared).stop = true;
        self.shared.wake.notify_all();
    }
}

impl AutoRevert {
    fn bump(&mut self, buffer: BufferId) {
        self.next_gen += 1;
        let gen = self.next_gen;
        if let Some(t) = self.tracked.get_mut(&buffer) {
            t.gen = gen;
        }
        self.dirty = true;
    }
}

/// The question before the first edit of a buffer whose file changed, and the command it
/// held back.
#[derive(Debug, Clone)]
pub(crate) struct Threat {
    buffer: BufferId,
    command: String,
    prefix_arg: Option<i64>,
    last_key: Option<KeyChord>,
    args: Vec<Value>,
}

/// Look at one file. `None` when there is nothing to say.
fn observe(files: &FileAccess, watch: &Watch, now_ns: i64) -> Option<Observed> {
    let metadata = match files.metadata(&watch.path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind == FsErrorKind::NotFound => {
            return watch.seen.is_some().then_some(Observed::Gone);
        }
        // Not readable now (permissions, a volume away): nothing to say.
        Err(_) => return None,
    };
    if watch.dir {
        if metadata.kind != FileKind::Dir {
            return None;
        }
        return match watch.seen {
            Some(seen) if seen.stat_same(&metadata) => None,
            _ => Some(Observed::Changed(Stamp::of(&metadata, None, now_ns), None)),
        };
    }
    if metadata.kind != FileKind::File {
        return None;
    }
    let read = || files.read(&watch.path, watch.max_len).ok();
    if watch.reread {
        let bytes = read();
        let hash = bytes.as_deref().and_then(hash_if_small);
        return Some(Observed::Changed(Stamp::of(&metadata, hash, now_ns), bytes));
    }
    let Some(seen) = watch.seen else {
        // It has come into being (again).
        let bytes = read();
        let hash = bytes.as_deref().and_then(hash_if_small);
        return Some(Observed::Changed(Stamp::of(&metadata, hash, now_ns), bytes));
    };
    if seen.stat_same(&metadata) {
        if !seen.racy {
            return None;
        }
        // Seen in the tick it was written in: its content says whether it changed since.
        let settled = metadata
            .modified_ns
            .is_some_and(|t| now_ns.saturating_sub(t) >= RACY_NS);
        if let (Some(hash), true) = (seen.hash, metadata.len <= HASH_LIMIT) {
            let bytes = read()?;
            let now_hash = content_hash(&bytes);
            if now_hash != hash {
                return Some(Observed::Changed(
                    Stamp::of(&metadata, Some(now_hash), now_ns),
                    Some(bytes),
                ));
            }
        }
        return settled.then_some(Observed::Quiet(Stamp {
            racy: false,
            ..seen
        }));
    }
    let bytes = read();
    let hash = bytes.as_deref().and_then(hash_if_small);
    let stamp = Stamp::of(&metadata, hash, now_ns);
    if hash.is_some() && hash == seen.hash && stamp.len == seen.len {
        return Some(Observed::Quiet(stamp));
    }
    Some(Observed::Changed(stamp, bytes))
}

fn observe_all(files: &FileAccess, watch: &[Watch]) -> Vec<(BufferId, u64, Observed)> {
    let now = files.now_ns();
    watch
        .iter()
        .filter_map(|w| observe(files, w, now).map(|o| (w.buffer, w.gen, o)))
        .collect()
}

/// The watcher: every interval, look at every file of the list, and hand the editor what
/// changed. Ends when the editor goes.
fn watch_files(shared: &Shared, waker: &BackgroundWaker) {
    let mut guard = lock(shared);
    loop {
        if guard.stop {
            return;
        }
        if !guard.soon {
            let interval = guard.interval;
            guard = shared
                .wake
                .wait_timeout(guard, interval)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
            if guard.stop {
                return;
            }
        }
        guard.soon = false;
        let (watch, files) = (guard.watch.clone(), guard.files.clone());
        drop(guard);
        let found = match files {
            Some(files) if !watch.is_empty() => observe_all(&files, &watch),
            _ => Vec::new(),
        };
        let any = !found.is_empty();
        guard = lock(shared);
        guard.found.extend(found);
        if any {
            drop(guard);
            waker();
            guard = lock(shared);
        }
    }
}

fn interval_of(value: Option<Value>) -> Option<Duration> {
    let secs = match value {
        Some(Value::Int(n)) => n as f64,
        Some(Value::Str(s)) => s.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    (secs.is_finite() && secs > 0.0).then(|| {
        Duration::from_secs_f64(secs.min(crate::timers::MAX_TIMER_SECONDS as f64))
            .max(MIN_AUTO_REVERT_INTERVAL)
    })
}

fn apply_interval(ed: &mut Editor, _: Option<BufferId>) -> Result<(), WireError> {
    let Some(interval) = interval_of(ed.setting_value(AUTO_REVERT_INTERVAL)) else {
        return Err(WireError::new(
            BAD_INPUT,
            "auto-revert-interval is a number of seconds above 0",
        ));
    };
    lock(&ed.auto_revert.shared).interval = interval;
    ed.auto_revert.shared.wake.notify_all();
    Ok(())
}

fn apply_non_file(ed: &mut Editor, _: Option<BufferId>) -> Result<(), WireError> {
    ed.auto_revert.dirty = true;
    Ok(())
}

fn question(name: &str) -> String {
    format!("{name} changed on disk; really edit the buffer? (y, n, r) ")
}

impl Editor {
    // ----- the modes ---------------------------------------------------------------------

    /// Whether `global-auto-revert-mode` is on: every buffer that visits a file is reverted
    /// when the file changes on disk. On in a new editor.
    pub fn global_auto_revert_mode(&self) -> bool {
        self.auto_revert.global
    }

    /// Turn `global-auto-revert-mode` on or off. Buffers in `auto-revert-mode` go on being
    /// reverted.
    pub fn set_global_auto_revert_mode(&mut self, on: bool) {
        self.auto_revert.global = on;
        self.auto_revert.dirty = true;
    }

    /// Whether `buffer` is in `auto-revert-mode` of its own.
    pub fn auto_revert_mode(&self, buffer: BufferId) -> bool {
        self.auto_revert.local.contains(&buffer)
    }

    /// Turn `auto-revert-mode` on or off in `buffer`.
    pub fn set_auto_revert_mode(&mut self, buffer: BufferId, on: bool) -> Result<(), WireError> {
        self.buf(buffer)?;
        match on {
            true => self.auto_revert.local.insert(buffer),
            false => self.auto_revert.local.remove(&buffer),
        };
        self.auto_revert.dirty = true;
        Ok(())
    }

    /// How often the watched files are looked at (`auto-revert-interval`).
    pub fn auto_revert_interval(&self) -> Duration {
        interval_of(self.setting_value(AUTO_REVERT_INTERVAL))
            .unwrap_or(DEFAULT_AUTO_REVERT_INTERVAL)
    }

    /// Whether `buffer` is reverted when what it shows changes on disk: it visits a file
    /// (or, with `global-auto-revert-non-file-buffers`, shows a directory), one of the
    /// modes is on for it, and no package keeps the file in step itself (that one's file is
    /// watched for the package, R98).
    pub fn auto_reverts(&self, buffer: BufferId) -> bool {
        let local = self.auto_revert.local.contains(&buffer);
        if !(local || self.auto_revert.global)
            || self.is_rendered(buffer)
            || self.packages_watches_file(buffer)
        {
            return false;
        }
        if self.visits.contains_key(&buffer) {
            return true;
        }
        (local || self.setting_bool(GLOBAL_AUTO_REVERT_NON_FILE_BUFFERS))
            && self.directory_shown(buffer).is_some()
    }

    /// How the file `buffer` visits stands against it, as last seen.
    pub fn buffer_disk_state(&self, buffer: BufferId) -> DiskState {
        self.auto_revert
            .tracked
            .get(&buffer)
            .map_or(DiskState::InStep, |t| t.state)
    }

    // ----- what the files were -----------------------------------------------------------

    fn stamp_of(&self, metadata: &Metadata, hash: Option<u64>) -> Stamp {
        Stamp::of(metadata, hash, self.broker.files().now_ns())
    }

    /// The buffer's text is what the file is now (`stamp`), or the file is not there
    /// (`None`): just read, written or reverted.
    pub(crate) fn file_in_step(&mut self, buffer: BufferId, stamp: Option<Stamp>) {
        let t = self.auto_revert.tracked.entry(buffer).or_default();
        t.visited = stamp;
        t.seen = stamp;
        t.state = DiskState::InStep;
        t.accepted = false;
        t.unreadable = false;
        t.reread = false;
        self.auto_revert.bump(buffer);
    }

    /// The buffer's text was read from, or written to, its file, which `metadata` describes
    /// now; `hash` is the hash of the bytes when they were few enough to hash.
    pub(crate) fn file_stamped(
        &mut self,
        buffer: BufferId,
        metadata: &Metadata,
        hash: Option<u64>,
    ) {
        let stamp = self.stamp_of(metadata, hash);
        self.file_in_step(buffer, Some(stamp));
    }

    /// The buffer visits a file that is not there yet.
    pub(crate) fn file_stamped_absent(&mut self, buffer: BufferId) {
        self.file_in_step(buffer, None);
    }

    /// Someone but edom wrote the buffer's text to its file (a sync replica, after a save
    /// it took over): what is on disk now is the buffer's.
    pub(crate) fn file_written_elsewhere(&mut self, buffer: BufferId) {
        let Some(path) = self.buffer_file(buffer).map(std::path::Path::to_owned) else {
            return;
        };
        let Ok(metadata) = self.broker.files().metadata(&path) else {
            return;
        };
        let known = self
            .auto_revert
            .tracked
            .get(&buffer)
            .and_then(|t| t.visited)
            .is_some_and(|v| v.stat_same(&metadata));
        if !known {
            self.file_stamped(buffer, &metadata, None);
        }
    }

    /// Files were renamed: the watcher looks at the buffers' new paths.
    pub(crate) fn auto_revert_paths_changed(&mut self) {
        self.auto_revert.dirty = true;
    }

    /// The file system changed: the watcher reaches files through the new one.
    pub(crate) fn auto_revert_file_system_changed(&mut self) {
        self.auto_revert.dirty = true;
    }

    /// `buffer` is gone.
    pub(crate) fn auto_revert_forget(&mut self, buffer: BufferId) {
        self.auto_revert.local.remove(&buffer);
        if self.auto_revert.tracked.remove(&buffer).is_some() {
            self.auto_revert.dirty = true;
        }
    }

    /// Whether the file `buffer` visits was written by someone else since the buffer read
    /// or saved it: its stat differs (and, for a small file, so do its bytes), or the
    /// stamp is racy and the bytes differ. A file that was not there, or is not now, is not
    /// a change to ask about: saving writes it.
    pub fn file_changed_since_visit(&self, buffer: BufferId) -> bool {
        if self.packages_watches_file(buffer) {
            return false;
        }
        let Some(visited) = self
            .auto_revert
            .tracked
            .get(&buffer)
            .and_then(|t| t.visited)
        else {
            return false;
        };
        let Some(path) = self.buffer_file(buffer) else {
            return false;
        };
        // Not there, or not a file now: the write says what is wrong.
        let Ok(metadata) = self.broker.files().metadata(path) else {
            return false;
        };
        if metadata.kind != FileKind::File {
            return false;
        }
        let same = visited.stat_same(&metadata);
        if same && !visited.racy {
            return false;
        }
        match visited.hash {
            Some(hash) if metadata.len <= HASH_LIMIT => self
                .broker
                .files()
                .read(path, HASH_LIMIT)
                .map_or(!same, |bytes| content_hash(&bytes) != hash),
            _ => !same,
        }
    }

    // ----- the watcher -------------------------------------------------------------------

    /// Hand the watcher the list of what to look at, if it changed, and start it once there
    /// is something to watch and a way to wake the editor.
    fn auto_revert_sync(&mut self) {
        if !self.auto_revert.dirty {
            return;
        }
        self.auto_revert.dirty = false;
        let max_len = self.max_file_size;
        let mut watch = Vec::new();
        let mut files: Vec<BufferId> = self.visits.keys().copied().collect();
        files.sort_unstable();
        for buffer in files {
            if !self.auto_reverts(buffer) && !self.packages_watches_file(buffer) {
                continue;
            }
            let (Some(t), Some(path)) = (
                self.auto_revert.tracked.get(&buffer),
                self.buffer_file(buffer),
            ) else {
                continue;
            };
            watch.push(Watch {
                buffer,
                path: path.to_owned(),
                seen: t.seen,
                gen: t.gen,
                dir: false,
                max_len,
                reread: t.reread,
            });
        }
        // Directory buffers, when they are reverted too (dired): their directory's stat.
        let dirs: Vec<(BufferId, PathBuf)> = self
            .buffers()
            .into_iter()
            .filter(|b| !self.visits.contains_key(b) && self.auto_reverts(*b))
            .filter_map(|b| Some((b, self.directory_shown(b)?)))
            .collect();
        for (buffer, path) in dirs {
            if !self.auto_revert.tracked.contains_key(&buffer) {
                let seen = self
                    .broker
                    .files()
                    .metadata(&path)
                    .ok()
                    .map(|m| self.stamp_of(&m, None));
                self.auto_revert.tracked.insert(
                    buffer,
                    Tracked {
                        visited: seen,
                        seen,
                        dir: true,
                        ..Tracked::default()
                    },
                );
                self.auto_revert.bump(buffer);
                self.auto_revert.dirty = false;
            }
            let t = &self.auto_revert.tracked[&buffer];
            watch.push(Watch {
                buffer,
                path,
                seen: t.seen,
                gen: t.gen,
                dir: true,
                max_len,
                reread: false,
            });
        }
        let files = self.broker.files().clone();
        let empty = watch.is_empty();
        {
            let mut shared = lock(&self.auto_revert.shared);
            shared.watch = watch;
            shared.files = Some(files);
        }
        if !empty && !self.auto_revert.started {
            self.auto_revert_start();
        }
    }

    fn auto_revert_start(&mut self) {
        let Some(waker) = self.broker.waker() else {
            return;
        };
        let interval = self.auto_revert_interval();
        lock(&self.auto_revert.shared).interval = interval;
        let shared = self.auto_revert.shared.clone();
        let spawned = std::thread::Builder::new()
            .name("edom-auto-revert".into())
            .spawn(move || watch_files(&shared, &waker));
        self.auto_revert.started = spawned.is_ok();
    }

    /// Have the watcher look now rather than at the end of its interval.
    pub(crate) fn auto_revert_check_soon(&mut self) {
        lock(&self.auto_revert.shared).soon = true;
        self.auto_revert.shared.wake.notify_all();
    }

    /// Take what the watcher found and act on it. Called from
    /// [`Editor::poll_background`]; returns whether anything shown changed.
    pub(crate) fn auto_revert_poll(&mut self) -> bool {
        // edom's own work, for nobody that asked (spec/security/principals.md#R76).
        let auto_revert = crate::principal::Principal::Core("auto-revert");
        self.with_principal(auto_revert, Editor::auto_revert_poll_now)
    }

    fn auto_revert_poll_now(&mut self) -> bool {
        let found = std::mem::take(&mut lock(&self.auto_revert.shared).found);
        let mut changed = false;
        for (buffer, gen, observed) in found {
            changed |= self.auto_revert_apply(buffer, gen, observed);
        }
        changed |= self.auto_revert_unmodified(false);
        self.auto_revert_sync();
        changed
    }

    /// Look at every watched file now, on this thread, and act on what changed, as the
    /// watcher and [`Editor::poll_background`] do between them. For tests, and for a host
    /// that wants an answer at once. Returns whether anything shown changed.
    pub fn auto_revert_check_now(&mut self) -> bool {
        let auto_revert = crate::principal::Principal::Core("auto-revert");
        self.with_principal(auto_revert, Editor::auto_revert_check_now_as)
    }

    fn auto_revert_check_now_as(&mut self) -> bool {
        self.auto_revert_sync();
        let watch = lock(&self.auto_revert.shared).watch.clone();
        let found = observe_all(self.broker.files(), &watch);
        let mut changed = false;
        for (buffer, gen, observed) in found {
            changed |= self.auto_revert_apply(buffer, gen, observed);
        }
        changed |= self.auto_revert_unmodified(true);
        self.auto_revert_sync();
        changed
    }

    fn auto_revert_apply(&mut self, buffer: BufferId, gen: u64, observed: Observed) -> bool {
        let Some(t) = self.auto_revert.tracked.get(&buffer).cloned() else {
            return false;
        };
        // About an older stamp (saved or reverted meanwhile).
        if t.gen != gen {
            return false;
        }
        // The package that keeps it in step takes what changed (R98).
        if !t.dir && self.packages_watches_file(buffer) {
            return self.auto_revert_to_package(buffer, observed);
        }
        // No longer watched.
        if !self.auto_reverts(buffer) {
            return false;
        }
        // A save of the buffer is being written: the change seen is that save, and its
        // stamp comes with its report (FILES-0020).
        if self.save_writing(buffer) {
            return false;
        }
        match observed {
            Observed::Quiet(stamp) => {
                let t = self
                    .auto_revert
                    .tracked
                    .get_mut(&buffer)
                    .expect("just read");
                if t.visited == t.seen {
                    t.visited = Some(stamp);
                }
                t.seen = Some(stamp);
                self.auto_revert.bump(buffer);
                false
            }
            Observed::Gone => {
                let t = self
                    .auto_revert
                    .tracked
                    .get_mut(&buffer)
                    .expect("just read");
                t.seen = None;
                t.state = DiskState::Deleted;
                t.accepted = false;
                self.auto_revert.bump(buffer);
                if let Some(info) = self.visits.get_mut(&buffer) {
                    info.on_disk = false;
                }
                true
            }
            Observed::Changed(stamp, bytes) if t.dir => {
                self.file_in_step(buffer, Some(stamp));
                let _ = bytes;
                // dired lists it again, keeping its marks.
                let _ = self.revert_buffer(buffer);
                true
            }
            Observed::Changed(stamp, bytes) => {
                if let Some(info) = self.visits.get_mut(&buffer) {
                    info.on_disk = true;
                }
                // What is there is the buffer's text after all: touched, written with the
                // same bytes, or put back after it was deleted.
                if t.visited.is_some_and(|v| v.same_content(&stamp)) {
                    let was = t.state;
                    let t = self
                        .auto_revert
                        .tracked
                        .get_mut(&buffer)
                        .expect("just read");
                    t.visited = Some(stamp);
                    t.seen = Some(stamp);
                    t.state = DiskState::InStep;
                    t.reread = false;
                    self.auto_revert.bump(buffer);
                    return was != DiskState::InStep;
                }
                {
                    let t = self
                        .auto_revert
                        .tracked
                        .get_mut(&buffer)
                        .expect("just read");
                    t.seen = Some(stamp);
                    t.state = DiskState::Changed;
                    t.accepted = false;
                    t.unreadable = false;
                    t.reread = false;
                }
                self.auto_revert.bump(buffer);
                if !self.buffer_modified(buffer) {
                    self.auto_revert_from(buffer, stamp, bytes);
                }
                true
            }
        }
    }

    /// Hand what the watcher found of the file of `buffer`, which a package keeps in step
    /// itself, to that package ([`crate::package::event::FileChangedOnDisk`]): the file is
    /// the buffer's from now on as far as auto-revert is concerned, so it is neither
    /// reverted nor asked about, and the same change is not handed over twice.
    fn auto_revert_to_package(&mut self, buffer: BufferId, observed: Observed) -> bool {
        let Some(t) = self.auto_revert.tracked.get_mut(&buffer) else {
            return false;
        };
        t.state = DiskState::InStep;
        t.accepted = false;
        t.unreadable = false;
        t.reread = false;
        let text = match observed {
            Observed::Quiet(stamp) => {
                t.visited = Some(stamp);
                t.seen = Some(stamp);
                self.auto_revert.bump(buffer);
                return false;
            }
            Observed::Gone => {
                // As for any buffer (R41): if the package lets go of it, it is a deleted
                // file's buffer.
                t.seen = None;
                t.state = DiskState::Deleted;
                if let Some(info) = self.visits.get_mut(&buffer) {
                    info.on_disk = false;
                }
                None
            }
            Observed::Changed(stamp, bytes) => {
                t.visited = Some(stamp);
                t.seen = Some(stamp);
                if let Some(info) = self.visits.get_mut(&buffer) {
                    info.on_disk = true;
                }
                match bytes {
                    Some(bytes) => Some(String::from_utf8_lossy(&bytes).into_owned()),
                    // Too large or not readable now: nothing to hand over until it changes.
                    None => {
                        self.auto_revert.bump(buffer);
                        return false;
                    }
                }
            }
        };
        self.auto_revert.bump(buffer);
        self.packages_file_changed(buffer, text.as_deref());
        true
    }

    /// Revert unmodified `buffer` to its file's `bytes`, which `stamp` describes.
    fn auto_revert_from(&mut self, buffer: BufferId, stamp: Stamp, bytes: Option<Vec<u8>>) {
        let name = self.buffer_name(buffer).unwrap_or("").to_owned();
        let decoded = match bytes {
            Some(bytes) => crate::files::decode(bytes),
            // Grown past the size limit: said as visiting says it (FILES R4).
            None if stamp.len > self.max_file_size => Err(format!(
                "it is {} and exceeds the limit of {} for opening a file",
                crate::files::mebibytes(stamp.len),
                crate::files::mebibytes(self.max_file_size)
            )),
            None => Err("too large or unreadable".to_owned()),
        };
        let result = decoded
            .map_err(|why| WireError::new(crate::FILE_ERROR, why))
            .and_then(|(text, line_ending)| self.revert_to_text(buffer, &text, line_ending, stamp));
        match result {
            Ok(true) => self.set_message(format!("Reverted buffer {name}")),
            Ok(false) => {}
            Err(error) => self.auto_revert_failed(buffer, &name, &error),
        }
    }

    fn auto_revert_failed(&mut self, buffer: BufferId, name: &str, error: &WireError) {
        if let Some(t) = self.auto_revert.tracked.get_mut(&buffer) {
            t.unreadable = true;
        }
        self.set_message(format!(
            "{name} changed on disk and was not read again: {}",
            error.message
        ));
    }

    /// A buffer whose file changed while it had unsaved changes, and has none now (they
    /// were undone): revert it, as Emacs's next check would. With `here` the file is read
    /// on this thread now ([`Editor::auto_revert_check_now`]); otherwise the watcher is
    /// asked to read it at once, and the revert follows its report, so that a file that
    /// is slow to read never holds up the editor's thread.
    fn auto_revert_unmodified(&mut self, here: bool) -> bool {
        let due: Vec<BufferId> = self
            .auto_revert
            .tracked
            .iter()
            .filter(|(_, t)| t.state == DiskState::Changed && !t.unreadable && !t.dir)
            .filter(|(_, t)| here || !t.reread)
            .map(|(b, _)| *b)
            .filter(|b| {
                !self.buffer_modified(*b) && self.auto_reverts(*b) && !self.save_writing(*b)
            })
            .collect();
        if !here {
            for buffer in &due {
                if let Some(t) = self.auto_revert.tracked.get_mut(buffer) {
                    t.reread = true;
                }
                self.auto_revert.bump(*buffer);
            }
            if !due.is_empty() {
                self.auto_revert_check_soon();
            }
            return false;
        }
        let mut changed = false;
        for buffer in due {
            let Some(path) = self.buffer_file(buffer).map(std::path::Path::to_owned) else {
                continue;
            };
            let name = self.buffer_name(buffer).unwrap_or("").to_owned();
            match self
                .load_stamped(&path)
                .and_then(|loaded| self.revert_to(buffer, loaded))
            {
                Ok(true) => self.set_message(format!("Reverted buffer {name}")),
                Ok(false) => {}
                Err(error) => self.auto_revert_failed(buffer, &name, &error),
            }
            changed = true;
        }
        changed
    }

    // ----- the question before an edit ---------------------------------------------------

    /// Whether command `name`, about to run in the current buffer, waits for the answer to
    /// "changed on disk; really edit?": it edits (effect `reversible`), the buffer's file
    /// changed since it was read, and nobody said yes to that change yet.
    pub(crate) fn supersession_blocks(&self, name: &str) -> bool {
        let buffer = self.current_buffer();
        self.auto_revert
            .tracked
            .get(&buffer)
            .is_some_and(|t| t.state == DiskState::Changed && !t.accepted && !t.dir)
            && self
                .command(name)
                .is_some_and(|spec| spec.effect == Effect::Reversible)
            && !self.packages_watches_file(buffer)
    }

    /// Hold command `name` back and ask about the change on disk; the next key answers.
    pub(crate) fn ask_supersession(
        &mut self,
        name: &str,
        prefix_arg: Option<i64>,
        last_key: Option<KeyChord>,
        args: Vec<Value>,
    ) -> KeyOutcome {
        let buffer = self.current_buffer();
        let shown = self.buffer_name(buffer).unwrap_or("").to_owned();
        self.readers.supersession = Some(Threat {
            buffer,
            command: name.to_owned(),
            prefix_arg,
            last_key,
            args,
        });
        self.set_message(question(&shown));
        KeyOutcome::Ran {
            command: SUPERSESSION_QUESTION.to_owned(),
        }
    }

    /// The key that answers the question: `y` edits anyway (the command held back runs), `n`
    /// leaves the buffer as it is, `r` reverts it from the file (undo brings the changes
    /// back), `C-g` gives up as `n` does; any other key asks again.
    pub(crate) fn supersession_key(
        &mut self,
        threat: Threat,
        chord: KeyChord,
    ) -> Option<KeyOutcome> {
        let asked = || KeyOutcome::Ran {
            command: SUPERSESSION_QUESTION.to_owned(),
        };
        match chord.text() {
            Some('y') => {
                if let Some(t) = self.auto_revert.tracked.get_mut(&threat.buffer) {
                    t.accepted = true;
                }
                Some(self.run_with(
                    &threat.command,
                    threat.prefix_arg,
                    threat.last_key,
                    threat.args,
                ))
            }
            Some('n') => {
                self.set_message("File changed on disk");
                Some(asked())
            }
            Some('r') => Some(self.run_with("revert-buffer", None, None, Vec::new())),
            _ if chord == KeyChord::ctrl('g') => {
                self.set_message("Quit");
                Some(asked())
            }
            _ => {
                let shown = self.buffer_name(threat.buffer).unwrap_or("").to_owned();
                self.set_message(format!("Please type y, n or r. {}", question(&shown)));
                self.readers.supersession = Some(threat);
                Some(asked())
            }
        }
    }
}

/// Define the modes, the settings and the mode line's mark of a deleted or changed file.
pub(crate) fn install(ed: &mut Editor) {
    ed.define_core_setting(
        crate::settings::spec(
            AUTO_REVERT_INTERVAL,
            SettingKind::Number,
            Value::Int(1),
            "How often, in seconds, the files of buffers in auto-revert-mode (or of every \
             buffer, with global-auto-revert-mode) are looked at for changes on disk. Each look \
             is one stat per file on a thread of its own; a file is read only when it changed. \
             1 unless set (Emacs's 5); at least 0.1.",
        ),
        Some(apply_interval),
    );
    ed.define_core_setting(
        crate::settings::spec(
            GLOBAL_AUTO_REVERT_NON_FILE_BUFFERS,
            SettingKind::Bool,
            Value::Bool(false),
            "When #t, global-auto-revert-mode also lists directory buffers (dired) again when \
             their directory changes on disk (an entry made, removed or renamed). Off by \
             default, as in Emacs.",
        ),
        Some(apply_non_file),
    );
    ed.define_mode(
        Mode::new(
            AUTO_REVERT_MODE,
            "Toggle auto-revert-mode in the current buffer: when its file changes on disk and \
             the buffer has no unsaved changes, its text is replaced with the file's, as one \
             undo step, keeping point. With unsaved changes the buffer is kept and the first \
             edit asks first. A deleted file leaves the buffer as it is. With a positive \
             prefix argument turn it on, with zero or a negative one off.",
            here!(),
        )
        .buffer_state(
            |ed, buffer| ed.auto_revert_mode(buffer),
            |ed, buffer, on| ed.set_auto_revert_mode(buffer, on),
        )
        .globalized(
            "Toggle global-auto-revert-mode: every buffer that visits a file is reverted when \
             the file changes on disk, as auto-revert-mode reverts one (directory buffers too \
             with global-auto-revert-non-file-buffers). Buffers that a package keeps in step \
             itself (helia's synced notes), pages, terminals and PDFs are left alone. On by \
             default. With a positive prefix argument turn it on, with zero or a negative one \
             off.",
            Editor::global_auto_revert_mode,
            |ed, on| {
                ed.set_global_auto_revert_mode(on);
                Ok(())
            },
        )
        .lighter(" ARev"),
    )
    .expect("auto-revert-mode is a mode");
    // The global mode is on in a new editor: describe-variable says so.
    if let Some(setting) = ed.settings.core.get_mut(GLOBAL_AUTO_REVERT_MODE) {
        setting.spec.default = Value::Bool(true);
    }
    ed.define_mode_line_segment(ModeLineSegment::new(
        "file-state",
        SegmentPlace::Right,
        5,
        100,
        Arc::new(|ed: &Editor, buffer| match ed.buffer_disk_state(buffer) {
            DiskState::InStep => Vec::new(),
            DiskState::Deleted => vec![SegmentText::new("deleted")
                .face("mode-line-error")
                .command("save-buffer")],
            DiskState::Changed => vec![SegmentText::new("changed on disk")
                .face("mode-line-warning")
                .command("revert-buffer")],
        }),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: core/files#R34, core/files#R35
    #[test]
    fn the_hash_tells_contents_apart() {
        assert_eq!(content_hash(b"abc"), content_hash(b"abc"));
        assert_ne!(content_hash(b"abc"), content_hash(b"abd"));
        assert_ne!(content_hash(b""), content_hash(b"\0"));
        assert_ne!(content_hash(b"12345678"), content_hash(b"12345679"));
        assert_ne!(content_hash(b"aaaaaaaab"), content_hash(b"aaaaaaaac"));
        assert!(hash_if_small(&vec![0; HASH_LIMIT as usize + 1]).is_none());
    }

    #[test]
    fn an_interval_is_seconds_above_zero() {
        assert_eq!(
            interval_of(Some(Value::Int(5))),
            Some(Duration::from_secs(5))
        );
        assert_eq!(
            interval_of(Some(Value::Str("0.5".into()))),
            Some(Duration::from_millis(500))
        );
        assert_eq!(
            interval_of(Some(Value::Str("0.01".into()))),
            Some(MIN_AUTO_REVERT_INTERVAL)
        );
        assert_eq!(interval_of(Some(Value::Int(0))), None);
        assert_eq!(interval_of(Some(Value::Int(-1))), None);
    }

    fn metadata(len: u64, mtime: i64) -> Metadata {
        Metadata {
            kind: FileKind::File,
            len,
            mode: Some(0o644),
            links: None,
            uid: None,
            gid: None,
            modified: None,
            modified_ns: Some(mtime),
            created: None,
        }
    }

    /// What hashing a file of [`HASH_LIMIT`] bytes costs. Recorded in
    /// docs/design/measurements.md.
    #[test]
    #[ignore = "a measurement: cargo test -p edom-core --lib -- --ignored --nocapture hashing"]
    fn measure_hashing_a_mebibyte() {
        let bytes: Vec<u8> = (0..HASH_LIMIT).map(|n| (n % 251) as u8).collect();
        let mut times: Vec<std::time::Duration> = (0..50)
            .map(|_| {
                let started = std::time::Instant::now();
                std::hint::black_box(content_hash(std::hint::black_box(&bytes)));
                started.elapsed()
            })
            .collect();
        times.sort();
        println!("hashing 1 MiB: median {:?}", times[times.len() / 2]);
    }

    // spec: core/files#R34, core/files#R35
    #[test]
    fn a_stamp_is_racy_within_two_seconds_of_the_write() {
        let m = metadata(3, 10 * RACY_NS);
        assert!(Stamp::of(&m, None, 10 * RACY_NS + 1).racy);
        assert!(!Stamp::of(&m, None, 11 * RACY_NS).racy);
        let mut no_time = m;
        no_time.modified_ns = None;
        assert!(
            Stamp::of(&no_time, None, 0).racy,
            "no time: only the content can say"
        );
    }
}
