//! The agent's `files` service: what `edom-ptyd --mux` on a host does on a files channel
//! (spec/platform/remote-files.md §4.4, decision 0167). It runs as the ssh user, needs no
//! token (ssh's login is the door, R31), keeps nothing on disk but a write's temporary file
//! while the write lasts (R40), and is a thin layer over POSIX: stat, realpath, list,
//! read, an atomic write, mkdir, remove, rename, copy, chmod, watch, the project root, a
//! program's path and a file's hash.
//!
//! Each request runs on a thread of its own, at most [`REQUESTS_MAX`] at once, so that a
//! slow one (a large read, a stat on a hung mount) holds back only itself. Answers of
//! different requests may interleave; the frames of one answer come in order (R38).
//! Watches are polled once a second ([`AgentOptions::poll`]): the service needs no kernel
//! facility, and polling is what R43 asks of an agent without one.
//!
//! Tests run it on a directory of theirs ([`AgentOptions::root`]): every path the editor
//! names is taken under that directory here, so a test's host is a temporary directory.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::files::{
    content_hash, read_frame, valid_path, write_frame, Answer, Entry, EntryMeta, FailKind, Kind,
    Precondition, Request, Stat, WatchEvent, WriteMode, CHUNK_MAX, FILES_FRAME_LIMIT,
    FILES_VERSION_MAX, FILES_VERSION_MIN, MARKERS_MAX, MARKER_MAX_BYTES, REQUESTS_MAX, WATCHES_MAX,
};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How the service is run.
#[derive(Debug, Clone)]
pub struct AgentOptions {
    /// Take every path under this directory (tests). `None`: paths are this machine's.
    pub root: Option<PathBuf>,
    /// The home answered in `Welcome`, as a host path; `None` is `$HOME` (R46).
    pub home: Option<PathBuf>,
    /// How often watched files are looked at (at least 100 ms).
    pub poll: Duration,
    /// The environment the exec service's programs start in and `Getenv` reads (tests set
    /// one); `None` is the agent's own (R49, R173).
    pub env: Option<Vec<(String, String)>>,
}

impl AgentOptions {
    /// The environment programs on this host start in (R49), and what `Getenv` answers.
    pub fn environment(&self) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
        match &self.env {
            Some(env) => env
                .iter()
                .map(|(name, value)| (name.into(), value.into()))
                .collect(),
            None => std::env::vars_os().collect(),
        }
    }
}

impl Default for AgentOptions {
    fn default() -> AgentOptions {
        AgentOptions {
            root: None,
            home: None,
            poll: Duration::from_secs(1),
            env: None,
        }
    }
}

/// A write between its `WriteBegin` and its end.
struct Writing {
    temp: PathBuf,
    target: PathBuf,
    file: std::fs::File,
    precondition: Precondition,
}

/// A watched file and what it was when last looked at.
struct Watching {
    real: PathBuf,
    seen: Option<Looked>,
}

struct Agent {
    out: Mutex<Box<dyn Write + Send>>,
    options: AgentOptions,
    /// Requests in flight, by id, with whether they were cancelled.
    inflight: Mutex<HashMap<u32, Arc<AtomicBool>>>,
    writes: Mutex<HashMap<u32, Writing>>,
    watches: Mutex<HashMap<u32, Watching>>,
    watcher: AtomicBool,
    stopped: AtomicBool,
}

fn now_ns() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_nanos()).ok())
        .unwrap_or(0)
}

fn mtime_ns(meta: &std::fs::Metadata) -> i64 {
    meta.mtime()
        .saturating_mul(1_000_000_000)
        .saturating_add(meta.mtime_nsec())
}

fn kind_of(meta: &std::fs::Metadata) -> Kind {
    let t = meta.file_type();
    if t.is_symlink() {
        Kind::Link
    } else if t.is_file() {
        Kind::File
    } else if t.is_dir() {
        Kind::Dir
    } else {
        Kind::Other
    }
}

fn stat_of(meta: &std::fs::Metadata, link_target: Vec<u8>) -> Stat {
    Stat {
        kind: kind_of(meta),
        len: meta.len(),
        mode: meta.mode() & 0o7777,
        links: meta.nlink(),
        uid: meta.uid(),
        gid: meta.gid(),
        mtime_ns: mtime_ns(meta),
        host_time_ns: now_ns(),
        link_target,
    }
}

/// Why a request failed: its kind and the message.
type Failure = (FailKind, String);

fn io_fail(error: &io::Error) -> Failure {
    (FailKind::of(error), error.to_string())
}

fn not_absolute() -> Failure {
    (FailKind::Other, "not an absolute path".to_owned())
}

/// The next temporary file's number, across every files channel of this process: two
/// channels saving one file never pick one name (R144).
static TEMP_NEXT: AtomicU64 = AtomicU64::new(0);

/// Serve one files channel: `input` and `output` are its two directions. Returns when the
/// input ends (or breaks); every write not committed then is removed (R40).
pub fn serve(input: Box<dyn Read + Send>, output: Box<dyn Write + Send>, options: AgentOptions) {
    let agent = Arc::new(Agent {
        out: Mutex::new(output),
        options,
        inflight: Mutex::new(HashMap::new()),
        writes: Mutex::new(HashMap::new()),
        watches: Mutex::new(HashMap::new()),
        watcher: AtomicBool::new(false),
        stopped: AtomicBool::new(false),
    });
    let mut input = input;
    if agent.greet(&mut input) {
        while let Ok(Some(body)) = read_frame(&mut input) {
            // A frame that is not a request ends the channel (R34).
            let Ok(request) = Request::decode(&body) else {
                break;
            };
            agent.take(request);
        }
    }
    agent.stopped.store(true, Ordering::Release);
    // What was being written goes: the target stays as it was (R40).
    let writes: Vec<Writing> = lock(&agent.writes).drain().map(|(_, w)| w).collect();
    for write in writes {
        drop(write.file);
        let _ = std::fs::remove_file(&write.temp);
    }
    for cancelled in lock(&agent.inflight).values() {
        cancelled.store(true, Ordering::Release);
    }
}

impl Agent {
    fn send(&self, answer: &Answer) -> bool {
        if self.stopped.load(Ordering::Acquire) {
            return false;
        }
        let body = answer.encode();
        let mut out = lock(&self.out);
        if write_frame(&mut *out, &body).is_err() {
            self.stopped.store(true, Ordering::Release);
            return false;
        }
        true
    }

    /// The hello: answered `Welcome` in the highest version both speak, or `Refused`.
    fn greet(&self, input: &mut Box<dyn Read + Send>) -> bool {
        let Ok(Some(body)) = read_frame(input) else {
            return false;
        };
        let Ok(Request::Hello { low, high }) = Request::decode(&body) else {
            self.send(&Answer::Refused {
                message: "a files channel starts with a hello".to_owned(),
            });
            return false;
        };
        let version = high.min(FILES_VERSION_MAX);
        if version < low.max(FILES_VERSION_MIN) {
            self.send(&Answer::Refused {
                message: format!(
                    "edom-ptyd's file service speaks versions {FILES_VERSION_MIN} to \
                     {FILES_VERSION_MAX}"
                ),
            });
            return false;
        }
        let home = self
            .options
            .home
            .clone()
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
            .filter(|h| h.is_absolute())
            .unwrap_or_else(|| PathBuf::from("/"));
        self.send(&Answer::Welcome {
            version,
            agent: env!("CARGO_PKG_VERSION").to_owned(),
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            home: home.as_os_str().as_encoded_bytes().to_vec(),
            uid: rustix::process::getuid().as_raw(),
            host_time_ns: now_ns(),
        })
    }

    /// The path here that host path `path` names, if it is one the agent acts on (R37).
    fn real(&self, path: &[u8]) -> Result<PathBuf, Failure> {
        if !valid_path(path) {
            return Err(not_absolute());
        }
        let text = std::str::from_utf8(path).map_err(|_| not_absolute())?;
        Ok(match &self.options.root {
            Some(root) => {
                let rest = text.trim_start_matches('/');
                if rest.is_empty() {
                    root.clone()
                } else {
                    root.join(rest)
                }
            }
            None => PathBuf::from(text),
        })
    }

    /// The host path of `real`, a path here.
    fn host(&self, real: &Path) -> Option<Vec<u8>> {
        let path = match &self.options.root {
            Some(root) => {
                let root = std::fs::canonicalize(root).unwrap_or_else(|_| root.clone());
                let rest = real.strip_prefix(&root).ok()?;
                Path::new("/").join(rest)
            }
            None => real.to_path_buf(),
        };
        Some(path.as_os_str().as_encoded_bytes().to_vec())
    }

    fn fail(&self, id: u32, (kind, message): Failure) {
        self.send(&Answer::Fail { id, kind, message });
    }

    /// The request is over: its id may be used again.
    fn finish(&self, id: u32) {
        lock(&self.inflight).remove(&id);
    }

    /// Take one request: the parts of a write here, everything else on a thread.
    fn take(self: &Arc<Self>, request: Request) {
        match request {
            Request::Hello { .. } => {}
            Request::WriteChunk { id, bytes } => {
                let mut writes = lock(&self.writes);
                let Some(write) = writes.get_mut(&id) else {
                    return;
                };
                if let Err(error) = write.file.write_all(&bytes) {
                    let write = writes.remove(&id).expect("looked up");
                    drop(writes);
                    drop(write.file);
                    let _ = std::fs::remove_file(&write.temp);
                    self.fail(id, io_fail(&error));
                    self.finish(id);
                }
            }
            Request::WriteAbort { id } => {
                let write = lock(&self.writes).remove(&id);
                if let Some(write) = write {
                    drop(write.file);
                    let _ = std::fs::remove_file(&write.temp);
                    self.send(&Answer::Done { id });
                    self.finish(id);
                }
            }
            Request::WriteCommit { id, len, hash } => {
                let Some(write) = lock(&self.writes).remove(&id) else {
                    return;
                };
                let agent = self.clone();
                self.spawn(move || {
                    match agent.commit(write, len, hash) {
                        Ok(stat) => agent.send(&Answer::Written { id, stat }),
                        Err(failure) => {
                            agent.fail(id, failure);
                            true
                        }
                    };
                    agent.finish(id);
                });
            }
            Request::Cancel { id, target } => {
                if let Some(cancelled) = lock(&self.inflight).get(&target) {
                    cancelled.store(true, Ordering::Release);
                }
                // A write is aborted as by `WriteAbort` (R47).
                if let Some(write) = lock(&self.writes).remove(&target) {
                    drop(write.file);
                    let _ = std::fs::remove_file(&write.temp);
                    self.fail(target, (FailKind::Cancelled, "cancelled".to_owned()));
                    self.finish(target);
                }
                self.send(&Answer::Done { id });
            }
            request => {
                let Some(id) = request.id() else {
                    return;
                };
                let cancelled = Arc::new(AtomicBool::new(false));
                {
                    let mut inflight = lock(&self.inflight);
                    if inflight.contains_key(&id) {
                        drop(inflight);
                        self.fail(id, (FailKind::Other, "a request id in use".to_owned()));
                        return;
                    }
                    if inflight.len() >= REQUESTS_MAX {
                        drop(inflight);
                        self.fail(id, (FailKind::Other, "too many requests".to_owned()));
                        return;
                    }
                    inflight.insert(id, cancelled.clone());
                }
                let agent = self.clone();
                self.spawn(move || {
                    let keep = agent.run(request, &cancelled);
                    if !keep {
                        agent.finish(id);
                    }
                });
            }
        }
    }

    fn spawn(&self, work: impl FnOnce() + Send + 'static) {
        let spawned = std::thread::Builder::new()
            .name("edom-files".into())
            .stack_size(256 * 1024)
            .spawn(work);
        if spawned.is_err() {
            // No thread: the channel ends rather than leave a request unanswered.
            self.stopped.store(true, Ordering::Release);
        }
    }

    /// Run a request and answer it. Returns whether it stays in flight (a write that is
    /// `Ready`).
    fn run(self: &Arc<Self>, request: Request, cancelled: &AtomicBool) -> bool {
        let id = request.id().unwrap_or(0);
        let result: Result<Option<Answer>, Failure> = match request {
            Request::Stat { path, follow, .. } => self
                .stat(&path, follow)
                .map(|stat| Some(Answer::Stat { id, stat })),
            Request::Realpath { path, .. } => self
                .realpath(&path)
                .map(|(found, path)| Some(Answer::Path { id, found, path })),
            Request::List {
                path,
                max,
                metadata,
                ..
            } => self
                .list(id, &path, max, metadata, cancelled)
                .map(|()| None),
            Request::Read { path, max, .. } => self.read(id, &path, max, cancelled).map(|()| None),
            Request::WriteBegin {
                path,
                mode,
                precondition,
                ..
            } => match self.begin(&path, mode, precondition) {
                Ok(write) => {
                    lock(&self.writes).insert(id, write);
                    self.send(&Answer::Ready { id });
                    return true;
                }
                Err(failure) => Err(failure),
            },
            Request::Mkdir {
                path,
                parents,
                mode,
                ..
            } => self
                .mkdir(&path, parents, mode)
                .map(|()| Some(Answer::Done { id })),
            Request::Remove {
                path, recursive, ..
            } => self
                .remove(&path, recursive)
                .map(|()| Some(Answer::Done { id })),
            Request::Rename {
                from, to, replace, ..
            } => self
                .rename(&from, &to, replace)
                .map(|()| Some(Answer::Done { id })),
            Request::Copy {
                from,
                to,
                replace,
                recursive,
                ..
            } => self
                .copy(&from, &to, replace, recursive)
                .map(|()| Some(Answer::Done { id })),
            Request::Chmod { path, mode, .. } => self.real(&path).and_then(|real| {
                std::fs::set_permissions(&real, std::fs::Permissions::from_mode(mode))
                    .map(|()| Some(Answer::Done { id }))
                    .map_err(|e| io_fail(&e))
            }),
            Request::Watch { path, .. } => {
                self.watch(id, &path).map(|()| Some(Answer::Done { id }))
            }
            Request::Unwatch { watch, .. } => {
                lock(&self.watches).remove(&watch);
                Ok(Some(Answer::Done { id }))
            }
            Request::ProjectRoot { path, markers, .. } => self
                .project_root(&path, &markers)
                .map(|(found, path)| Some(Answer::Path { id, found, path })),
            Request::Which { program, path, .. } => Ok(Some(match self.which(&program, &path) {
                Some(path) => Answer::Path {
                    id,
                    found: true,
                    path,
                },
                None => Answer::Path {
                    id,
                    found: false,
                    path: Vec::new(),
                },
            })),
            Request::Getenv { name, .. } => {
                let value = self
                    .options
                    .environment()
                    .into_iter()
                    .find(|(n, _)| n.as_encoded_bytes() == name.as_slice())
                    .map(|(_, v)| v.as_encoded_bytes().to_vec());
                Ok(Some(Answer::Value {
                    id,
                    set: value.is_some(),
                    value: value.unwrap_or_default(),
                }))
            }
            Request::Hash { path, max, .. } => self.read_whole(&path, max).map(|(bytes, meta)| {
                Some(Answer::Hashed {
                    id,
                    len: bytes.len() as u64,
                    hash: content_hash(&bytes),
                    stat: stat_of(&meta, Vec::new()),
                })
            }),
            Request::Hello { .. }
            | Request::WriteChunk { .. }
            | Request::WriteCommit { .. }
            | Request::WriteAbort { .. }
            | Request::Cancel { .. } => Ok(None),
        };
        match result {
            Ok(Some(answer)) => {
                self.send(&answer);
            }
            Ok(None) => {}
            Err(failure) => self.fail(id, failure),
        }
        false
    }

    fn stat(&self, path: &[u8], follow: bool) -> Result<Stat, Failure> {
        let real = self.real(path)?;
        let meta = if follow {
            std::fs::metadata(&real)
        } else {
            std::fs::symlink_metadata(&real)
        }
        .map_err(|e| io_fail(&e))?;
        let target = if meta.file_type().is_symlink() {
            std::fs::read_link(&real)
                .map(|t| t.as_os_str().as_encoded_bytes().to_vec())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        Ok(stat_of(&meta, target))
    }

    /// The path with links resolved; for a file that does not exist, its directory's
    /// resolved and its name after it (found), or the path as given (not found).
    fn realpath(&self, path: &[u8]) -> Result<(bool, Vec<u8>), Failure> {
        let real = self.real(path)?;
        let resolved = std::fs::canonicalize(&real).ok().or_else(|| {
            let parent = std::fs::canonicalize(real.parent()?).ok()?;
            Some(parent.join(real.file_name()?))
        });
        match resolved.and_then(|r| self.host(&r)) {
            Some(host) => Ok((true, host)),
            None => Ok((false, path.to_vec())),
        }
    }

    fn list(
        &self,
        id: u32,
        path: &[u8],
        max: u32,
        metadata: bool,
        cancelled: &AtomicBool,
    ) -> Result<(), Failure> {
        let real = self.real(path)?;
        let meta = std::fs::metadata(&real).map_err(|e| io_fail(&e))?;
        if !meta.is_dir() {
            return Err((FailKind::NotADirectory, "not a directory".to_owned()));
        }
        let reader = std::fs::read_dir(&real).map_err(|e| io_fail(&e))?;
        let mut users: HashMap<u32, Vec<u8>> = HashMap::new();
        let mut groups: HashMap<u32, Vec<u8>> = HashMap::new();
        let mut frame: Vec<Entry> = Vec::new();
        let mut size = 64;
        let mut count = 0u64;
        let mut more = false;
        for item in reader {
            if cancelled.load(Ordering::Acquire) {
                return Err((FailKind::Cancelled, "cancelled".to_owned()));
            }
            let Ok(item) = item else {
                continue;
            };
            let name = item.file_name().as_encoded_bytes().to_vec();
            if name == b"." || name == b".." {
                continue;
            }
            if count >= u64::from(max) {
                more = true;
                break;
            }
            let lmeta = std::fs::symlink_metadata(item.path()).ok();
            let is_link = lmeta.as_ref().is_some_and(|m| m.file_type().is_symlink());
            // A link is listed as what it leads to when it leads somewhere.
            let shown = if is_link {
                std::fs::metadata(item.path()).ok().or(lmeta)
            } else {
                lmeta
            };
            let kind = match (&shown, is_link) {
                (Some(m), true) if !m.file_type().is_symlink() => kind_of(m),
                (Some(_), true) | (None, true) => Kind::Link,
                (Some(m), false) => kind_of(m),
                (None, false) => Kind::Other,
            };
            let meta = if metadata {
                let m = std::fs::symlink_metadata(item.path()).ok();
                Some(match m {
                    Some(m) => EntryMeta {
                        len: m.len(),
                        mode: m.mode() & 0o7777,
                        links: m.nlink(),
                        owner: users
                            .entry(m.uid())
                            .or_insert_with(|| {
                                crate::user_name(m.uid())
                                    .unwrap_or_else(|| m.uid().to_string())
                                    .into_bytes()
                            })
                            .clone(),
                        group: groups
                            .entry(m.gid())
                            .or_insert_with(|| {
                                crate::group_name(m.gid())
                                    .unwrap_or_else(|| m.gid().to_string())
                                    .into_bytes()
                            })
                            .clone(),
                        mtime_ns: mtime_ns(&m),
                    },
                    None => EntryMeta {
                        len: 0,
                        mode: 0,
                        links: 0,
                        owner: b"?".to_vec(),
                        group: b"?".to_vec(),
                        mtime_ns: 0,
                    },
                })
            } else {
                None
            };
            let entry = Entry {
                name,
                kind,
                is_link,
                meta,
            };
            let entry_size = Answer::entry_size(&entry);
            if size + entry_size > FILES_FRAME_LIMIT && !frame.is_empty() {
                self.send(&Answer::Entries {
                    id,
                    more: true,
                    entries: std::mem::take(&mut frame),
                });
                size = 64;
            }
            size += entry_size;
            frame.push(entry);
            count += 1;
        }
        // A directory with more than the limit: every frame says more, and the answer
        // ends with the failure (R42).
        self.send(&Answer::Entries {
            id,
            more,
            entries: frame,
        });
        if more {
            return Err((FailKind::TooLarge, format!("more than {max} entries")));
        }
        Ok(())
    }

    /// A regular file's bytes, at most `max` of them, and its metadata as opened (R39).
    fn read_whole(&self, path: &[u8], max: u64) -> Result<(Vec<u8>, std::fs::Metadata), Failure> {
        let real = self.real(path)?;
        let file = crate::open_for_reading(&real).map_err(|e| io_fail(&e))?;
        let meta = file.metadata().map_err(|e| io_fail(&e))?;
        if meta.is_dir() {
            return Err((FailKind::IsADirectory, "is a directory".to_owned()));
        }
        if !meta.is_file() {
            return Err((FailKind::NotAFile, "not a regular file".to_owned()));
        }
        if meta.len() > max {
            return Err((FailKind::TooLarge, format!("longer than {max} bytes")));
        }
        let mut bytes = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
        file.take(max.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|e| io_fail(&e))?;
        if bytes.len() as u64 > max {
            return Err((FailKind::TooLarge, format!("longer than {max} bytes")));
        }
        Ok((bytes, meta))
    }

    fn read(&self, id: u32, path: &[u8], max: u64, cancelled: &AtomicBool) -> Result<(), Failure> {
        let (bytes, meta) = self.read_whole(path, max)?;
        if !self.send(&Answer::Opened {
            id,
            stat: stat_of(&meta, Vec::new()),
        }) {
            return Ok(());
        }
        for chunk in bytes.chunks(CHUNK_MAX) {
            if cancelled.load(Ordering::Acquire) {
                return Err((FailKind::Cancelled, "cancelled".to_owned()));
            }
            if !self.send(&Answer::Chunk {
                id,
                bytes: chunk.to_vec(),
            }) {
                return Ok(());
            }
        }
        self.send(&Answer::End {
            id,
            len: bytes.len() as u64,
            hash: content_hash(&bytes),
        });
        Ok(())
    }

    /// The temporary file of a write beside its target, links in the target resolved
    /// (R40).
    fn begin(
        &self,
        path: &[u8],
        mode: WriteMode,
        precondition: Precondition,
    ) -> Result<Writing, Failure> {
        let real = self.real(path)?;
        // A link is written through: its target is replaced, the link stays.
        let target = match std::fs::symlink_metadata(&real) {
            Ok(m) if m.file_type().is_symlink() => std::fs::canonicalize(&real).unwrap_or(real),
            _ => real,
        };
        let existing = std::fs::metadata(&target).ok();
        if let Some(m) = &existing {
            if m.is_dir() {
                return Err((FailKind::IsADirectory, "is a directory".to_owned()));
            }
            if !m.is_file() {
                return Err((FailKind::NotAFile, "not a regular file".to_owned()));
            }
        }
        let (Some(dir), Some(name)) = (target.parent(), target.file_name()) else {
            return Err(not_absolute());
        };
        let wanted = match mode {
            WriteMode::Target => existing.as_ref().map(|m| m.mode() & 0o7777),
            WriteMode::Private => Some(0o600),
            WriteMode::Given(m) => Some(m),
        };
        // Shared by every files channel of this relay process (R144).
        let n = TEMP_NEXT.fetch_add(1, Ordering::Relaxed);
        let temp = dir.join(format!(
            ".{}.edom-{}-{n}.tmp",
            name.to_string_lossy(),
            std::process::id()
        ));
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(wanted.unwrap_or(0o666))
            .open(&temp)
            .map_err(|e| io_fail(&e))?;
        // The mode exactly, whatever the umask, when one was asked or the target had one.
        if let Some(wanted) = wanted {
            if let Err(error) = file.set_permissions(std::fs::Permissions::from_mode(wanted)) {
                let _ = std::fs::remove_file(&temp);
                return Err(io_fail(&error));
            }
        }
        Ok(Writing {
            temp,
            target,
            file,
            precondition,
        })
    }

    /// Check what came, sync it, check the precondition, rename it over the target and sync
    /// the directory (R40). Any failure removes the temporary file.
    fn commit(&self, write: Writing, len: u64, hash: u64) -> Result<Stat, Failure> {
        let Writing {
            temp,
            target,
            file,
            precondition,
        } = write;
        // Sync the directory and say what the target is now.
        let finish = |target: &Path| -> Result<Stat, Failure> {
            // A directory that cannot be synced is not an error (R40).
            if let Some(dir) = target.parent() {
                if let Ok(dir) = std::fs::File::open(dir) {
                    let _ = dir.sync_all();
                }
            }
            let meta = std::fs::metadata(target).map_err(|e| io_fail(&e))?;
            Ok(stat_of(&meta, Vec::new()))
        };
        let result = (|| {
            file.sync_all().map_err(|e| io_fail(&e))?;
            drop(file);
            let written = std::fs::read(&temp).map_err(|e| io_fail(&e))?;
            if written.len() as u64 != len || content_hash(&written) != hash {
                return Err((FailKind::Other, "the bytes did not arrive whole".to_owned()));
            }
            let changed = || (FailKind::Changed, "changed since visited".to_owned());
            match precondition {
                Precondition::None => {}
                Precondition::Absent => {
                    if std::fs::symlink_metadata(&target).is_ok() {
                        return Err(changed());
                    }
                    // A link to the new name fails if anything took it since the look
                    // above: nothing is ever replaced (R193). A file system without hard
                    // links falls back to the rename.
                    match std::fs::hard_link(&temp, &target) {
                        Ok(()) => {
                            let _ = std::fs::remove_file(&temp);
                            return finish(&target);
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                            return Err(changed());
                        }
                        Err(_) => {}
                    }
                }
                Precondition::Stamp {
                    mtime_ns: want_mtime,
                    len: want_len,
                    hash: want_hash,
                } => {
                    let meta = std::fs::metadata(&target).map_err(|_| changed())?;
                    if mtime_ns(&meta) != want_mtime || meta.len() != want_len {
                        return Err(changed());
                    }
                    if let Some(want) = want_hash {
                        let now = std::fs::read(&target).map_err(|_| changed())?;
                        if content_hash(&now) != want {
                            return Err(changed());
                        }
                    }
                }
            }
            std::fs::rename(&temp, &target).map_err(|e| io_fail(&e))?;
            finish(&target)
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
        result
    }

    fn mkdir(&self, path: &[u8], parents: bool, mode: u32) -> Result<(), Failure> {
        let real = self.real(path)?;
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(parents);
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, mode);
        builder.create(&real).map_err(|e| io_fail(&e))
    }

    /// A link is removed, never what it leads to (R41).
    fn remove(&self, path: &[u8], recursive: bool) -> Result<(), Failure> {
        let real = self.real(path)?;
        if path == b"/" {
            return Err((FailKind::PermissionDenied, "not the root".to_owned()));
        }
        let meta = std::fs::symlink_metadata(&real).map_err(|e| io_fail(&e))?;
        let result = if meta.is_dir() {
            if recursive {
                // `remove_dir_all` removes links inside, not what they lead to.
                std::fs::remove_dir_all(&real)
            } else {
                std::fs::remove_dir(&real)
            }
        } else {
            std::fs::remove_file(&real)
        };
        result.map_err(|e| io_fail(&e))
    }

    fn rename(&self, from: &[u8], to: &[u8], replace: bool) -> Result<(), Failure> {
        let (from, to) = (self.real(from)?, self.real(to)?);
        if !replace && std::fs::symlink_metadata(&to).is_ok() {
            return Err((FailKind::Exists, "exists".to_owned()));
        }
        std::fs::rename(&from, &to).map_err(|e| io_fail(&e))
    }

    fn copy(&self, from: &[u8], to: &[u8], replace: bool, recursive: bool) -> Result<(), Failure> {
        let (from, to) = (self.real(from)?, self.real(to)?);
        if !replace && std::fs::symlink_metadata(&to).is_ok() {
            return Err((FailKind::Exists, "exists".to_owned()));
        }
        copy_below(&from, &to, recursive).map_err(|e| io_fail(&e))
    }

    fn watch(self: &Arc<Self>, id: u32, path: &[u8]) -> Result<(), Failure> {
        let real = self.real(path)?;
        {
            let mut watches = lock(&self.watches);
            if watches.len() >= WATCHES_MAX {
                return Err((
                    FailKind::TooLarge,
                    format!("more than {WATCHES_MAX} watches"),
                ));
            }
            let seen = look(&real);
            watches.insert(id, Watching { real, seen });
        }
        if !self.watcher.swap(true, Ordering::AcqRel) {
            let agent = self.clone();
            self.spawn(move || agent.poll_watches());
        }
        // The watch is not a request in flight once it is set.
        self.finish(id);
        Ok(())
    }

    /// Look at every watched file each [`AgentOptions::poll`], and say what changed: at
    /// most one event per watch per look, so never more than one per 100 ms (R43).
    fn poll_watches(&self) {
        let every = self.options.poll.max(Duration::from_millis(100));
        while !self.stopped.load(Ordering::Acquire) {
            std::thread::sleep(every);
            let looked: Vec<(u32, PathBuf, Option<Looked>)> = lock(&self.watches)
                .iter()
                .map(|(id, w)| (*id, w.real.clone(), w.seen))
                .collect();
            for (id, real, seen) in looked {
                let now = look(&real);
                if now == seen {
                    continue;
                }
                if let Some(w) = lock(&self.watches).get_mut(&id) {
                    w.seen = now;
                } else {
                    continue;
                }
                let what = match now {
                    Some(_) => WatchEvent::Changed,
                    None => WatchEvent::Removed,
                };
                self.send(&Answer::Event { watch: id, what });
            }
        }
    }

    /// The nearest directory at or above `path` holding one of `markers` (R44).
    fn project_root(&self, path: &[u8], markers: &[Vec<u8>]) -> Result<(bool, Vec<u8>), Failure> {
        if markers.len() > MARKERS_MAX
            || markers
                .iter()
                .any(|m| m.is_empty() || m.len() > MARKER_MAX_BYTES || m.contains(&b'/'))
        {
            return Err((FailKind::Other, "markers out of bounds".to_owned()));
        }
        let real = self.real(path)?;
        let start = match std::fs::metadata(&real) {
            Ok(m) if m.is_dir() => real.clone(),
            _ => real.parent().map(Path::to_path_buf).unwrap_or(real.clone()),
        };
        let top = self.options.root.clone();
        let mut dir = Some(start.as_path());
        while let Some(here) = dir {
            if top.as_deref().is_some_and(|top| !here.starts_with(top)) {
                break;
            }
            let holds = markers.iter().any(|m| {
                let name: &std::ffi::OsStr = std::os::unix::ffi::OsStrExt::from_bytes(m);
                std::fs::symlink_metadata(here.join(name)).is_ok()
            });
            if holds {
                if let Some(host) = self.host(here) {
                    return Ok((true, host));
                }
            }
            dir = here.parent();
        }
        Ok((false, Vec::new()))
    }

    /// The program's path as `execvp` would find it on `search` (relative entries
    /// skipped), or `None` (R45).
    fn which(&self, program: &[u8], search: &[u8]) -> Option<Vec<u8>> {
        let program = std::str::from_utf8(program).ok()?;
        if program.is_empty() || program.contains('\0') {
            return None;
        }
        let runnable = |real: &Path| {
            std::fs::metadata(real).is_ok_and(|m| m.is_file() && m.mode() & 0o111 != 0)
        };
        if program.contains('/') {
            let real = self.real(program.as_bytes()).ok()?;
            return runnable(&real).then(|| program.as_bytes().to_vec());
        }
        for dir in search.split(|b| *b == b':') {
            if dir.first() != Some(&b'/') {
                continue;
            }
            let mut candidate = dir.to_vec();
            if candidate.last() != Some(&b'/') {
                candidate.push(b'/');
            }
            candidate.extend_from_slice(program.as_bytes());
            let Ok(real) = self.real(&candidate) else {
                continue;
            };
            if runnable(&real) {
                return Some(candidate);
            }
        }
        None
    }
}

/// What a watch compares: modification time, length, inode and mode.
type Looked = (i64, u64, u64, u32);

/// What a watched file is now; `None` when it is not there.
fn look(real: &Path) -> Option<Looked> {
    let m = std::fs::metadata(real).ok()?;
    Some((mtime_ns(&m), m.len(), m.ino(), m.mode()))
}

/// Copy `from` to `to`: a file with its mode, a link as a link (R41), a directory and
/// what is in it with `recursive`.
fn copy_below(from: &Path, to: &Path, recursive: bool) -> io::Result<()> {
    let meta = std::fs::symlink_metadata(from)?;
    if meta.file_type().is_symlink() {
        let target = std::fs::read_link(from)?;
        let _ = std::fs::remove_file(to);
        return std::os::unix::fs::symlink(target, to);
    }
    if meta.is_dir() {
        if !recursive {
            return Err(io::Error::new(
                io::ErrorKind::IsADirectory,
                "is a directory",
            ));
        }
        std::fs::create_dir_all(to)?;
        std::fs::set_permissions(to, std::fs::Permissions::from_mode(meta.mode() & 0o7777))?;
        for item in std::fs::read_dir(from)? {
            let item = item?;
            copy_below(&item.path(), &to.join(item.file_name()), true)?;
        }
        return Ok(());
    }
    std::fs::copy(from, to).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;
    use std::sync::mpsc::{channel, Receiver};

    use super::super::files::{FILES_VERSION_MAX, PATH_MAX_BYTES};

    /// A test's host: a temporary directory served by the agent on threads, and the
    /// editor's end of the channel.
    struct Host {
        root: PathBuf,
        to: UnixStream,
        answers: Receiver<Answer>,
    }

    impl Host {
        fn start(name: &str) -> Host {
            let root =
                std::env::temp_dir().join(format!("edom-agent-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(root.join("home/me")).unwrap();
            Host::on(root)
        }

        /// Another files channel of this relay, on the same host.
        fn another(&self) -> Host {
            Host::on(self.root.clone())
        }

        fn on(root: PathBuf) -> Host {
            let (near, far) = UnixStream::pair().unwrap();
            let options = AgentOptions {
                root: Some(std::fs::canonicalize(&root).unwrap()),
                home: Some(PathBuf::from("/home/me")),
                poll: Duration::from_millis(100),
                env: Some(vec![("PATH".to_owned(), "/usr/bin:/bin".to_owned())]),
            };
            let input = far.try_clone().unwrap();
            std::thread::spawn(move || serve(Box::new(input), Box::new(far), options));
            let (send, answers) = channel();
            let mut from = near.try_clone().unwrap();
            std::thread::spawn(move || {
                while let Ok(Some(body)) = read_frame(&mut from) {
                    match Answer::decode(&body, |_| Some(true)) {
                        Ok(answer) => {
                            if send.send(answer).is_err() {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
            });
            let mut host = Host {
                root,
                to: near,
                answers,
            };
            host.send(&Request::Hello {
                low: 1,
                high: FILES_VERSION_MAX,
            });
            match host.next() {
                Answer::Welcome { version, home, .. } => {
                    assert_eq!(version, FILES_VERSION_MAX);
                    assert_eq!(home, b"/home/me");
                }
                other => panic!("{other:?}"),
            }
            host
        }

        fn send(&mut self, request: &Request) {
            write_frame(&mut self.to, &request.encode()).unwrap();
        }

        fn next(&self) -> Answer {
            self.answers
                .recv_timeout(Duration::from_secs(10))
                .expect("an answer")
        }

        fn file(&self, path: &str) -> PathBuf {
            self.root.join(path.trim_start_matches('/'))
        }
    }

    impl Drop for Host {
        fn drop(&mut self) {
            let _ = self.to.shutdown(std::net::Shutdown::Both);
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// Two files channels of one relay saving one file at once: each gets a temporary
    /// file of its own, so neither fails by a name collision (R144).
    // spec: platform/remote-files#R144
    #[test]
    fn two_channels_saving_one_file_take_different_temporary_names() {
        let mut a = Host::start("twochannels");
        std::fs::write(a.file("/home/me/f"), "x").unwrap();
        let mut b = a.another();
        let begin = Request::WriteBegin {
            id: 1,
            path: b"/home/me/f".to_vec(),
            mode: WriteMode::Target,
            precondition: Precondition::None,
        };
        a.send(&begin);
        assert!(matches!(a.next(), Answer::Ready { id: 1 }));
        b.send(&begin);
        let second = b.next();
        assert!(matches!(second, Answer::Ready { id: 1 }), "{second:?}");
    }

    // spec: platform/remote-files#R32, platform/remote-files#R46
    #[test]
    fn a_hello_outside_the_versions_is_refused_with_the_range() {
        let (near, far) = UnixStream::pair().unwrap();
        let input = far.try_clone().unwrap();
        std::thread::spawn(move || serve(Box::new(input), Box::new(far), AgentOptions::default()));
        let mut to = near.try_clone().unwrap();
        write_frame(&mut to, &Request::Hello { low: 7, high: 9 }.encode()).unwrap();
        let mut from = near;
        let body = read_frame(&mut from).unwrap().unwrap();
        match Answer::decode(&body, |_| None).unwrap() {
            Answer::Refused { message } => {
                assert!(message.contains("versions 1 to 2"), "{message}")
            }
            other => panic!("{other:?}"),
        }
    }

    // spec: platform/remote-files#R39, platform/remote-files#R40
    #[test]
    fn a_file_is_read_in_chunks_and_written_atomically_with_its_mode() {
        let mut host = Host::start("rw");
        let path = host.file("/home/me/a.txt");
        let big = vec![b'x'; CHUNK_MAX + 10];
        std::fs::write(&path, &big).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        host.send(&Request::Read {
            id: 1,
            path: b"/home/me/a.txt".to_vec(),
            max: 1 << 20,
        });
        let Answer::Opened { stat, .. } = host.next() else {
            panic!("no opened");
        };
        assert_eq!(stat.len, big.len() as u64);
        let mut got = Vec::new();
        loop {
            match host.next() {
                Answer::Chunk { bytes, .. } => {
                    assert!(bytes.len() <= CHUNK_MAX);
                    got.extend(bytes);
                }
                Answer::End { len, hash, .. } => {
                    assert_eq!(len, big.len() as u64);
                    assert_eq!(hash, content_hash(&big));
                    break;
                }
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(got, big);
        // Too large for the limit: refused before any byte.
        host.send(&Request::Read {
            id: 2,
            path: b"/home/me/a.txt".to_vec(),
            max: 10,
        });
        assert!(matches!(
            host.next(),
            Answer::Fail {
                kind: FailKind::TooLarge,
                ..
            }
        ));
        // A directory.
        host.send(&Request::Read {
            id: 3,
            path: b"/home/me".to_vec(),
            max: 10,
        });
        assert!(matches!(
            host.next(),
            Answer::Fail {
                kind: FailKind::IsADirectory,
                ..
            }
        ));
        // An atomic write, with the visited stamp as its precondition.
        let new = b"hello\n".to_vec();
        host.send(&Request::WriteBegin {
            id: 4,
            path: b"/home/me/a.txt".to_vec(),
            mode: WriteMode::Target,
            precondition: Precondition::Stamp {
                mtime_ns: stat.mtime_ns,
                len: stat.len,
                hash: Some(content_hash(&big)),
            },
        });
        assert_eq!(host.next(), Answer::Ready { id: 4 });
        // Not there yet: only the temporary file beside it.
        assert_eq!(std::fs::read(&path).unwrap(), big);
        let temps: Vec<_> = std::fs::read_dir(host.file("/home/me"))
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert_eq!(temps.len(), 1);
        host.send(&Request::WriteChunk {
            id: 4,
            bytes: new.clone(),
        });
        host.send(&Request::WriteCommit {
            id: 4,
            len: new.len() as u64,
            hash: content_hash(&new),
        });
        let Answer::Written { stat: after, .. } = host.next() else {
            panic!("not written");
        };
        assert_eq!(after.len, new.len() as u64);
        assert_eq!(std::fs::read(&path).unwrap(), new);
        assert_eq!(
            std::fs::metadata(&path).unwrap().mode() & 0o7777,
            0o640,
            "the target's mode is kept"
        );
        // A stale precondition: changed, and the file as it was.
        host.send(&Request::WriteBegin {
            id: 5,
            path: b"/home/me/a.txt".to_vec(),
            mode: WriteMode::Target,
            precondition: Precondition::Stamp {
                mtime_ns: stat.mtime_ns,
                len: stat.len,
                hash: None,
            },
        });
        assert_eq!(host.next(), Answer::Ready { id: 5 });
        host.send(&Request::WriteChunk {
            id: 5,
            bytes: b"lost".to_vec(),
        });
        host.send(&Request::WriteCommit {
            id: 5,
            len: 4,
            hash: content_hash(b"lost"),
        });
        assert!(matches!(
            host.next(),
            Answer::Fail {
                kind: FailKind::Changed,
                ..
            }
        ));
        assert_eq!(std::fs::read(&path).unwrap(), new);
        // Bytes that did not arrive whole.
        host.send(&Request::WriteBegin {
            id: 6,
            path: b"/home/me/b.txt".to_vec(),
            mode: WriteMode::Private,
            precondition: Precondition::Absent,
        });
        assert_eq!(host.next(), Answer::Ready { id: 6 });
        host.send(&Request::WriteChunk {
            id: 6,
            bytes: b"ab".to_vec(),
        });
        host.send(&Request::WriteCommit {
            id: 6,
            len: 3,
            hash: content_hash(b"abc"),
        });
        match host.next() {
            Answer::Fail { message, .. } => assert!(message.contains("whole"), "{message}"),
            other => panic!("{other:?}"),
        }
        assert!(!host.file("/home/me/b.txt").exists());
        let left: Vec<_> = std::fs::read_dir(host.file("/home/me"))
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(left.is_empty(), "temporary files left: {left:?}");
    }

    // spec: platform/remote-files#R40
    #[test]
    fn a_write_cut_off_by_the_end_of_the_channel_leaves_the_target_as_it_was() {
        let mut host = Host::start("cut");
        let path = host.file("/home/me/k");
        std::fs::write(&path, b"old").unwrap();
        host.send(&Request::WriteBegin {
            id: 1,
            path: b"/home/me/k".to_vec(),
            mode: WriteMode::Target,
            precondition: Precondition::None,
        });
        assert_eq!(host.next(), Answer::Ready { id: 1 });
        host.send(&Request::WriteChunk {
            id: 1,
            bytes: b"new".to_vec(),
        });
        let _ = host.to.shutdown(std::net::Shutdown::Both);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let temps = std::fs::read_dir(host.file("/home/me"))
                .unwrap()
                .filter_map(|e| e.ok())
                .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
                .count();
            if temps == 0 {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the temporary file stayed"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
    }

    // spec: platform/remote-files#R37, platform/remote-files#R38
    #[test]
    fn paths_that_are_not_absolute_and_clean_are_refused() {
        let mut host = Host::start("paths");
        for (id, path) in [
            (1, b"relative".to_vec()),
            (2, b"/home/../etc".to_vec()),
            (3, vec![b'/'; PATH_MAX_BYTES + 1]),
        ] {
            host.send(&Request::Stat {
                id,
                path,
                follow: true,
            });
            match host.next() {
                Answer::Fail { message, .. } => assert_eq!(message, "not an absolute path"),
                other => panic!("{other:?}"),
            }
        }
    }

    // spec: platform/remote-files#R41, platform/remote-files#R42
    #[test]
    fn listings_are_bounded_and_removal_does_not_follow_links() {
        let mut host = Host::start("list");
        let dir = host.file("/home/me/d");
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        for n in 0..5 {
            std::fs::write(dir.join(format!("f{n}")), b"x").unwrap();
        }
        let outside = host.file("/home/me/keep");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("precious"), b"!").unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("sub/link")).unwrap();
        host.send(&Request::List {
            id: 1,
            path: b"/home/me/d".to_vec(),
            max: 100,
            metadata: true,
        });
        let Answer::Entries { more, entries, .. } = host.next() else {
            panic!("no entries");
        };
        assert!(!more);
        let mut names: Vec<String> = entries
            .iter()
            .map(|e| String::from_utf8_lossy(&e.name).into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["f0", "f1", "f2", "f3", "f4", "sub"]);
        assert!(entries.iter().all(|e| e.meta.is_some()));
        // At most the limit, then the failure.
        host.send(&Request::List {
            id: 2,
            path: b"/home/me/d".to_vec(),
            max: 2,
            // The test's reader decodes every listing as one with metadata.
            metadata: true,
        });
        let Answer::Entries { more, entries, .. } = host.next() else {
            panic!("no entries");
        };
        assert!(more);
        assert_eq!(entries.len(), 2);
        match host.next() {
            Answer::Fail { kind, message, .. } => {
                assert_eq!(kind, FailKind::TooLarge);
                assert_eq!(message, "more than 2 entries");
            }
            other => panic!("{other:?}"),
        }
        host.send(&Request::Remove {
            id: 3,
            path: b"/home/me/d".to_vec(),
            recursive: true,
        });
        assert_eq!(host.next(), Answer::Done { id: 3 });
        assert!(!dir.exists());
        assert!(outside.join("precious").exists(), "a link was followed");
        // Rename without replace refuses an existing target.
        std::fs::write(host.file("/home/me/x"), b"1").unwrap();
        std::fs::write(host.file("/home/me/y"), b"2").unwrap();
        host.send(&Request::Rename {
            id: 4,
            from: b"/home/me/x".to_vec(),
            to: b"/home/me/y".to_vec(),
            replace: false,
        });
        assert!(matches!(
            host.next(),
            Answer::Fail {
                kind: FailKind::Exists,
                ..
            }
        ));
    }

    // spec: platform/remote-files#R43, platform/remote-files#R44, platform/remote-files#R45
    #[test]
    fn watches_project_roots_and_programs() {
        let mut host = Host::start("watch");
        std::fs::create_dir_all(host.file("/home/me/repo/.git")).unwrap();
        std::fs::create_dir_all(host.file("/home/me/repo/src")).unwrap();
        let file = host.file("/home/me/repo/src/main.rs");
        std::fs::write(&file, b"fn main() {}").unwrap();
        host.send(&Request::ProjectRoot {
            id: 1,
            path: b"/home/me/repo/src/main.rs".to_vec(),
            markers: vec![b".git".to_vec(), b".jj".to_vec()],
        });
        assert_eq!(
            host.next(),
            Answer::Path {
                id: 1,
                found: true,
                path: b"/home/me/repo".to_vec()
            }
        );
        host.send(&Request::ProjectRoot {
            id: 2,
            path: b"/home/me".to_vec(),
            markers: vec![b".git".to_vec()],
        });
        assert!(matches!(host.next(), Answer::Path { found: false, .. }));
        // A program on the given PATH, relative entries skipped.
        std::fs::create_dir_all(host.file("/usr/bin")).unwrap();
        let rg = host.file("/usr/bin/rg");
        std::fs::write(&rg, b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&rg, std::fs::Permissions::from_mode(0o755)).unwrap();
        host.send(&Request::Which {
            id: 3,
            program: b"rg".to_vec(),
            path: b"bin:/nowhere:/usr/bin".to_vec(),
        });
        assert_eq!(
            host.next(),
            Answer::Path {
                id: 3,
                found: true,
                path: b"/usr/bin/rg".to_vec()
            }
        );
        // A watch says when the file changes and when it goes.
        host.send(&Request::Watch {
            id: 4,
            path: b"/home/me/repo/src/main.rs".to_vec(),
        });
        assert_eq!(host.next(), Answer::Done { id: 4 });
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(&file, b"fn main() { changed() }").unwrap();
        assert_eq!(
            host.next(),
            Answer::Event {
                watch: 4,
                what: WatchEvent::Changed
            }
        );
        std::fs::remove_file(&file).unwrap();
        assert_eq!(
            host.next(),
            Answer::Event {
                watch: 4,
                what: WatchEvent::Removed
            }
        );
    }

    // spec: platform/remote-files#R47
    #[test]
    fn a_cancelled_write_is_aborted() {
        let mut host = Host::start("cancel");
        host.send(&Request::WriteBegin {
            id: 1,
            path: b"/home/me/c".to_vec(),
            mode: WriteMode::Target,
            precondition: Precondition::None,
        });
        assert_eq!(host.next(), Answer::Ready { id: 1 });
        host.send(&Request::Cancel { id: 2, target: 1 });
        let mut got = [host.next(), host.next()];
        got.sort_by_key(|a| a.id());
        assert!(matches!(
            got[0],
            Answer::Fail {
                id: 1,
                kind: FailKind::Cancelled,
                ..
            }
        ));
        assert_eq!(got[1], Answer::Done { id: 2 });
        assert!(!host.file("/home/me/c").exists());
    }
}
