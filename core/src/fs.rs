//! File access: the one place the core touches a file system.
//!
//! [`FileSystem`] is the set of primitives the editor needs. [`RealFs`] implements them with
//! `std::fs`; [`MemFs`] keeps files in memory for tests. The editor never calls a
//! `FileSystem` directly: every access goes through [`FileAccess`], which is where a
//! capability check belongs (docs/architecture.md's invariant "One capability system"). That check
//! allows every access: a guarded principal's files are checked before it gets here, by
//! the commands it may run (spec/security/principals.md R19) and by the runtime's guard.
//! See docs/design/decisions/files.md.

pub mod handle;

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Why a file operation failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FsErrorKind {
    NotFound,
    PermissionDenied,
    IsADirectory,
    NotADirectory,
    AlreadyExists,
    /// The file is longer than the caller's limit.
    TooLarge,
    /// Neither a regular file nor a directory (a device, a socket).
    NotAFile,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsError {
    pub kind: FsErrorKind,
    pub message: String,
}

impl FsError {
    pub fn new(kind: FsErrorKind, message: impl Into<String>) -> FsError {
        FsError {
            kind,
            message: message.into(),
        }
    }

    fn at(kind: FsErrorKind, path: &Path) -> FsError {
        let what = match kind {
            FsErrorKind::NotFound => "No such file or directory",
            FsErrorKind::PermissionDenied => "Permission denied",
            FsErrorKind::IsADirectory => "Is a directory",
            FsErrorKind::NotADirectory => "Not a directory",
            FsErrorKind::AlreadyExists => "File exists",
            FsErrorKind::TooLarge => "File too large",
            FsErrorKind::NotAFile => "Not a regular file",
            FsErrorKind::Other => "I/O error",
        };
        FsError::new(kind, format!("{what}: {}", path.display()))
    }

    fn io(error: &std::io::Error, path: &Path) -> FsError {
        use std::io::ErrorKind as K;
        let kind = match error.kind() {
            K::NotFound => FsErrorKind::NotFound,
            K::PermissionDenied => FsErrorKind::PermissionDenied,
            K::AlreadyExists => FsErrorKind::AlreadyExists,
            K::IsADirectory => FsErrorKind::IsADirectory,
            K::NotADirectory => FsErrorKind::NotADirectory,
            _ => FsErrorKind::Other,
        };
        // EPERM, not EACCES: macOS's privacy rules (Downloads, Documents, Desktop, other
        // apps' data) refused, not the file's mode.
        if error.raw_os_error() == Some(1) {
            return FsError::new(
                FsErrorKind::PermissionDenied,
                format!(
                    "macOS does not let edom read {}: allow edom under System Settings > \
                     Privacy & Security > Files and Folders",
                    path.display()
                ),
            );
        }
        match kind {
            FsErrorKind::Other => FsError::new(kind, format!("{error}: {}", path.display())),
            kind => FsError::at(kind, path),
        }
    }
}

impl std::fmt::Display for FsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for FsError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    File,
    Dir,
    /// A device, socket or anything else that is not to be read as a file.
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Metadata {
    pub kind: FileKind,
    /// Length in bytes.
    pub len: u64,
    /// Unix permission bits, where the platform has them.
    pub mode: Option<u32>,
    /// The number of names the file has (hard links), where the platform says.
    pub links: Option<u64>,
    /// The owner's user and group ids, where the platform has them.
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    /// When the content was last modified, in seconds since the Unix epoch.
    pub modified: Option<i64>,
    /// The same, in nanoseconds since the Unix epoch, as finely as the file system keeps
    /// it: what tells that a file changed on disk (FILES-0016).
    pub modified_ns: Option<i64>,
    /// When the file was made (its birth time, `st_birthtime`), in seconds since the Unix
    /// epoch, where the file system keeps one: what tells a project put under a trusted
    /// directory after it was trusted (spec/security/grants-trust.md#R64).
    pub created: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntry {
    pub name: String,
    /// Whether the entry is a directory, following symbolic links.
    pub is_dir: bool,
}

/// The file operations the editor uses. Paths are absolute.
pub trait FileSystem: Send + Sync {
    /// Kind, length and permissions, following symbolic links.
    fn metadata(&self, path: &Path) -> Result<Metadata, FsError>;

    /// The whole content of a regular file. Fails with [`FsErrorKind::TooLarge`] instead of
    /// reading more than `max_len` bytes.
    fn read(&self, path: &Path, max_len: u64) -> Result<Vec<u8>, FsError>;

    /// At most the first `max_len` bytes of a regular file, all of it if it is shorter: a
    /// header read without the rest. The default reads the whole file within `max_len`,
    /// so a longer one fails with [`FsErrorKind::TooLarge`].
    fn read_prefix(&self, path: &Path, max_len: u64) -> Result<Vec<u8>, FsError> {
        self.read(path, max_len)
    }

    /// [`FileSystem::read`], failing when the last component of `path` is a symbolic link:
    /// opened once without following it, and read from what was opened, so that a path
    /// checked before is the file read (spec/security/principals.md#R67). A file system
    /// without links reads as [`FileSystem::read`] does.
    fn read_no_follow(&self, path: &Path, max_len: u64) -> Result<Vec<u8>, FsError> {
        self.read(path, max_len)
    }

    /// The entries of a directory, without `.` and `..`, in no particular order. Reads at
    /// most `max_entries`. Entries whose names are not valid UTF-8 are left out.
    fn read_dir(&self, path: &Path, max_entries: usize) -> Result<Vec<DirEntry>, FsError>;

    /// The first `max_entries` entries of a directory by name (the byte order of their
    /// UTF-8 names), sorted, and whether it has more. Entries whose names are not valid
    /// UTF-8 are left out. This default reads them all; [`RealFs`] keeps no more than
    /// `max_entries` at once.
    fn read_dir_first_by_name(
        &self,
        path: &Path,
        max_entries: usize,
    ) -> Result<(Vec<DirEntry>, bool), FsError> {
        let mut entries = self.read_dir(path, usize::MAX)?;
        entries.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        let more = entries.len() > max_entries;
        entries.truncate(max_entries);
        Ok((entries, more))
    }

    /// The path with symbolic links resolved. The file must exist.
    fn canonicalize(&self, path: &Path) -> Result<PathBuf, FsError>;

    /// Create a file that must not exist yet, write `bytes`, give it permission bits `mode`
    /// if given, and flush it to stable storage.
    fn create_new(&self, path: &Path, bytes: &[u8], mode: Option<u32>) -> Result<(), FsError>;

    /// Rename a file or directory, replacing a file at `to` atomically if there is one. The
    /// two may be in different directories of one volume.
    fn rename(&self, from: &Path, to: &Path) -> Result<(), FsError>;

    fn remove_file(&self, path: &Path) -> Result<(), FsError>;

    /// Flush a directory's entries to stable storage.
    fn sync_dir(&self, path: &Path) -> Result<(), FsError>;

    fn home_dir(&self) -> Option<PathBuf>;

    fn current_dir(&self) -> Option<PathBuf>;

    /// Create one directory, which must not exist yet. A file system that does not say how
    /// refuses.
    fn create_dir(&self, path: &Path) -> Result<(), FsError> {
        Err(refused(path, "creates no directories"))
    }

    /// Remove an empty directory. A file system that does not say how refuses.
    fn remove_dir(&self, path: &Path) -> Result<(), FsError> {
        Err(refused(path, "removes no directories"))
    }

    /// Copy the regular file `from` to `to`, which must not exist yet, with its permission
    /// bits. By default read whole and written with [`FileSystem::create_new`].
    fn copy_file(&self, from: &Path, to: &Path) -> Result<(), FsError> {
        let mode = self.metadata(from)?.mode;
        let bytes = self.read(from, u64::MAX)?;
        self.create_new(to, &bytes, mode)
    }

    /// [`FileSystem::copy_file`] with the permission bits `mode` (the source's when
    /// `None`), and flushed to disk: the copy that replaces a file
    /// ([`FileAccess::replace_with_copy`]). By default read whole and written with
    /// [`FileSystem::create_new`], which flushes.
    fn copy_file_with_mode(
        &self,
        from: &Path,
        to: &Path,
        mode: Option<u32>,
    ) -> Result<(), FsError> {
        let mode = mode.or(self.metadata(from)?.mode);
        let bytes = self.read(from, u64::MAX)?;
        self.create_new(to, &bytes, mode)
    }

    /// Whether `path` is a symbolic link (which [`FileSystem::metadata`] follows). A file
    /// system without links says no.
    fn is_symlink(&self, _path: &Path) -> bool {
        false
    }

    /// Kind, length and permissions of `path` itself: a link's own, not followed (`lstat`),
    /// its kind [`FileKind::Other`]. A file system without links answers as
    /// [`FileSystem::metadata`] does.
    fn link_metadata(&self, path: &Path) -> Result<Metadata, FsError> {
        self.metadata(path)
    }

    /// Make `to` a link with the target of the link `from`, which is not followed. A file
    /// system without links has none to copy.
    fn copy_link(&self, from: &Path, _to: &Path) -> Result<(), FsError> {
        Err(FsError::at(FsErrorKind::NotAFile, from))
    }

    /// Remove `path`, and everything in it if it is a directory, never following a link:
    /// one found, or put in place of a directory while it is removed, is removed itself
    /// (spec/security/broker.md#R54). The default walks the tree by name, which a file
    /// system without links cannot get wrong.
    fn remove_tree(&self, path: &Path) -> Result<(), FsError> {
        let is_dir =
            !self.is_symlink(path) && self.metadata(path).is_ok_and(|m| m.kind == FileKind::Dir);
        if !is_dir {
            return self.remove_file(path);
        }
        for entry in self.read_dir(path, usize::MAX)? {
            self.remove_tree(&path.join(&entry.name))?;
        }
        self.remove_dir(path)
    }

    /// The name of the user with id `uid`, as `ls -l` shows owners. A file system that does
    /// not say knows none, and the id is shown.
    fn user_name(&self, _uid: u32) -> Option<String> {
        None
    }

    /// The name of the group with id `gid`, as for [`FileSystem::user_name`].
    fn group_name(&self, _gid: u32) -> Option<String> {
        None
    }

    /// The time now on the file system's clock, in nanoseconds since the Unix epoch: what
    /// a modification time is compared with to tell whether a write in the same tick could
    /// go unseen (FILES-0016). The system's clock unless the file system says otherwise.
    fn now_ns(&self) -> i64 {
        system_now_ns()
    }

    /// Create a directory and the directories above it that are missing. A file system
    /// that does not say how refuses.
    fn create_dir_all(&self, path: &Path) -> Result<(), FsError> {
        Err(FsError::new(
            FsErrorKind::Other,
            format!(
                "{}: this file system creates no directories",
                path.display()
            ),
        ))
    }

    /// [`FileSystem::create_dir_all`] with the directories made the owner's alone (0700):
    /// edom's data (spec/core/session.md#R53). A file system without modes makes them as
    /// it makes any.
    fn create_private_dir_all(&self, path: &Path) -> Result<(), FsError> {
        self.create_dir_all(path)
    }

    /// Make the one directory `path`, the owner's alone (0700), failing with
    /// [`FsErrorKind::AlreadyExists`] when anything is at the name, a link included: a
    /// directory made this way is the caller's. A file system without modes makes it as
    /// [`FileSystem::create_dir`] does.
    fn create_private_dir(&self, path: &Path) -> Result<(), FsError> {
        self.create_dir(path)
    }

    /// Give `to` what `from` carries besides its bytes and mode: its extended attributes
    /// (Finder tags, the text encoding, the quarantine) and its group, as far as the owner
    /// may set them (spec/core/files.md#R88). By default there is nothing to carry.
    fn copy_metadata(&self, _from: &Path, _to: &Path) -> Result<(), FsError> {
        Ok(())
    }

    /// The names of `path`'s extended attributes; none by default.
    fn extended_attributes(&self, _path: &Path) -> Vec<String> {
        Vec::new()
    }

    /// Replace the content of the existing file at `path` with `bytes` in place, keeping
    /// the file (its other hard links see the new text), and flush it. By default the
    /// file is written whole by [`FileSystem::create_new`]'s path: a file system without
    /// links has nothing to keep.
    fn write_in_place(&self, path: &Path, bytes: &[u8]) -> Result<(), FsError> {
        let mode = self.metadata(path)?.mode;
        self.remove_file(path)?;
        self.create_new(path, bytes, mode)
    }

    /// Whether its paths are the operating system's, so that a directory can be held open
    /// by its descriptor ([`handle::DirHandle`]). Others hold a path.
    fn has_descriptors(&self) -> bool {
        false
    }
}

/// Whether linking a file in failed because the volume has no hard links (or will not link
/// across it): `ENOTSUP`, `EOPNOTSUPP`, `EPERM` (FAT), `EXDEV`, `EMLINK`.
fn links_unsupported(error: &std::io::Error) -> bool {
    #[cfg(target_os = "macos")]
    const CODES: [i32; 5] = [45, 102, 1, 18, 31];
    #[cfg(not(target_os = "macos"))]
    const CODES: [i32; 5] = [95, 95, 1, 18, 31];
    error.kind() == std::io::ErrorKind::Unsupported
        || error
            .raw_os_error()
            .is_some_and(|code| CODES.contains(&code))
}

/// Copy the flushed temporary file `temp` to the new file `to`: made with `O_EXCL`, so
/// nothing at the name is replaced or followed, written and flushed. A copy that fails
/// part way is removed.
fn copy_exclusive(temp: &Path, to: &Path) -> std::io::Result<()> {
    let mut source = std::fs::File::open(temp)?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        options.mode(source.metadata()?.permissions().mode() & 0o7777);
    }
    let mut target = options.open(to)?;
    let written = std::io::copy(&mut source, &mut target).and_then(|_| target.sync_all());
    // What `fcopyfile` gave the temporary file (the quarantine among it) goes with it,
    // where the volume takes extended attributes.
    if written.is_ok() {
        let _ = edom_terminal::copy_extended_attributes(temp, to);
    }
    if written.is_err() {
        drop(target);
        let _ = std::fs::remove_file(to);
    }
    written
}

/// The system's clock in nanoseconds since the Unix epoch (0 before it).
fn system_now_ns() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_nanos()).unwrap_or(i64::MAX))
}

fn refused(path: &Path, what: &str) -> FsError {
    FsError::new(
        FsErrorKind::Other,
        format!("{}: this file system {what}", path.display()),
    )
}

/// Resolve `.` and `..` in an absolute path without looking at the file system.
pub fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                // `..` at the root stays at the root.
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                }
            }
            other => out.push(other),
        }
    }
    out
}

// ----- the choke point -------------------------------------------------------------------------

/// What an access does, for the capability check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Access {
    /// Existence, kind, size, permissions, resolving links.
    Stat,
    Read,
    List,
    Write,
}

/// How many temporary names an atomic write tries before giving up.
const TEMP_ATTEMPTS: u32 = 16;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// The longest file name the file systems edom runs on take, in bytes (APFS, ext4).
const NAME_MAX_BYTES: usize = 255;

/// The temporary name an atomic write of `name` uses beside it: `.NAME.edom-PID-N.tmp`,
/// or, when that is longer than a file name may be, NAME cut at a character boundary and
/// a hash of the whole of it, so that every file that can be visited can be saved
/// (spec/core/files.md#R75).
fn temp_name(name: &str, pid: u32, n: u64) -> String {
    let suffix = format!(".edom-{pid}-{n}.tmp");
    let full = format!(".{name}{suffix}");
    if full.len() <= NAME_MAX_BYTES {
        return full;
    }
    let tag = format!("-{:016x}", crate::undo_history::fnv1a(name.as_bytes()));
    let room = NAME_MAX_BYTES.saturating_sub(1 + suffix.len() + tag.len());
    let mut cut = room.min(name.len());
    while !name.is_char_boundary(cut) {
        cut -= 1;
    }
    format!(".{}{tag}{suffix}", &name[..cut])
}

/// The editor's file access. Every file operation the core performs is a method here, and
/// each method asks [`FileAccess::check`] first.
#[derive(Clone)]
pub struct FileAccess {
    fs: Arc<dyn FileSystem>,
    /// The native package whose powers this copy is held to (decision 0187), if any:
    /// what [`crate::Editor`] lends a package's code.
    held: Option<Arc<crate::package::Held>>,
}

impl FileAccess {
    pub(crate) fn new(fs: Arc<dyn FileSystem>) -> FileAccess {
        FileAccess { fs, held: None }
    }

    /// The same file system, held to a native package's file powers (`None`: to nothing
    /// but the core's check), decision 0187. Its copies, on any thread, are held too.
    pub fn held_by(&self, held: Option<Arc<crate::package::Held>>) -> FileAccess {
        FileAccess {
            fs: self.fs.clone(),
            held,
        }
    }

    /// The native package this copy is held to, if any.
    pub fn held(&self) -> Option<&Arc<crate::package::Held>> {
        self.held.as_ref()
    }

    /// Access to the operating system's file system, for a host's own files (the session,
    /// the start marker): written as the core writes its own (SEC-0065).
    pub fn system() -> FileAccess {
        FileAccess::new(Arc::new(RealFs))
    }

    /// The capability check. A guarded principal's file grants are checked before its
    /// command runs (spec/security/principals.md R19); a principal's grant for `path` would
    /// be looked up here if one reached this far. A path whose text is a remote file name
    /// is refused: it names a file on another machine, never one here
    /// (spec/platform/remote-files.md#R8, R122).
    ///
    /// A copy lent to a native package's code is held to its manifest's file powers
    /// (decision 0187): reading, listing and metadata need a power at or above the path,
    /// writing one that writes.
    fn check(&self, access: Access, path: &Path) -> Result<(), FsError> {
        if crate::remote::path_looks_remote(path) {
            let shown = crate::unicode::shown_name(&path.to_string_lossy(), 200);
            return Err(FsError::new(
                FsErrorKind::Other,
                format!("{shown} is a file on another machine, not a path here"),
            ));
        }
        if let Some(held) = &self.held {
            held.file(path, access == Access::Write)
                .map_err(|why| FsError::new(FsErrorKind::PermissionDenied, why))?;
        }
        Ok(())
    }

    pub fn metadata(&self, path: &Path) -> Result<Metadata, FsError> {
        self.check(Access::Stat, path)?;
        self.fs.metadata(path)
    }

    /// The metadata of `path` itself, a link's own, not followed
    /// ([`FileSystem::link_metadata`]): what a listing shows, which must not look up
    /// where a link leads (an automounted `/net/HOST` blocks; spec/security/broker.md#R57).
    pub fn link_metadata(&self, path: &Path) -> Result<Metadata, FsError> {
        self.check(Access::Stat, path)?;
        self.fs.link_metadata(path)
    }

    pub fn canonicalize(&self, path: &Path) -> Result<PathBuf, FsError> {
        self.check(Access::Stat, path)?;
        self.fs.canonicalize(path)
    }

    pub fn read(&self, path: &Path, max_len: u64) -> Result<Vec<u8>, FsError> {
        self.check(Access::Read, path)?;
        self.fs.read(path, max_len)
    }

    /// [`FileSystem::read_no_follow`].
    pub fn read_no_follow(&self, path: &Path, max_len: u64) -> Result<Vec<u8>, FsError> {
        self.check(Access::Read, path)?;
        self.fs.read_no_follow(path, max_len)
    }

    /// At most the first `max_len` bytes of a regular file ([`FileSystem::read_prefix`]).
    pub fn read_prefix(&self, path: &Path, max_len: u64) -> Result<Vec<u8>, FsError> {
        self.check(Access::Read, path)?;
        self.fs.read_prefix(path, max_len)
    }

    pub fn list(&self, path: &Path, max_entries: usize) -> Result<Vec<DirEntry>, FsError> {
        self.check(Access::List, path)?;
        let entries = self.fs.read_dir(path, max_entries)?;
        crate::work::count(|w| w.dir_entries_listed += entries.len() as u64);
        Ok(entries)
    }

    /// The first `max_entries` entries of a directory by name, sorted, and whether it has
    /// more ([`FileSystem::read_dir_first_by_name`]).
    pub fn list_first_by_name(
        &self,
        path: &Path,
        max_entries: usize,
    ) -> Result<(Vec<DirEntry>, bool), FsError> {
        self.check(Access::List, path)?;
        let (entries, more) = self.fs.read_dir_first_by_name(path, max_entries)?;
        crate::work::count(|w| w.dir_entries_listed += entries.len() as u64);
        Ok((entries, more))
    }

    pub fn home_dir(&self) -> Option<PathBuf> {
        self.fs.home_dir()
    }

    /// The file system's clock ([`FileSystem::now_ns`]).
    pub fn now_ns(&self) -> i64 {
        self.fs.now_ns()
    }

    pub fn create_dir_all(&self, path: &Path) -> Result<(), FsError> {
        self.check(Access::Write, path)?;
        self.fs.create_dir_all(path)
    }

    /// Make the one directory `path`, which must not exist.
    pub fn create_dir(&self, path: &Path) -> Result<(), FsError> {
        self.check(Access::Write, path)?;
        self.fs.create_dir(path)
    }

    /// Remove the empty directory `path`.
    pub fn remove_dir(&self, path: &Path) -> Result<(), FsError> {
        self.check(Access::Write, path)?;
        self.fs.remove_dir(path)
    }

    /// [`FileAccess::create_dir_all`] for edom's own data: the directories made are the
    /// owner's alone (mode 0700), not made by the umask.
    pub fn create_private_dir_all(&self, path: &Path) -> Result<(), FsError> {
        self.check(Access::Write, path)?;
        self.fs.create_private_dir_all(path)
    }

    /// Make a new directory at `path` for the caller alone (mode 0700): it fails with
    /// [`FsErrorKind::AlreadyExists`] when the name is in use, so the directory made is
    /// the caller's, and nobody else can enter it from its first moment (a copy of a
    /// browser's profile, spec/packages/bookmark.md#R43).
    pub fn create_private_dir(&self, path: &Path) -> Result<(), FsError> {
        self.check(Access::Write, path)?;
        self.fs.create_private_dir(path)
    }

    pub(crate) fn current_dir(&self) -> Option<PathBuf> {
        self.fs.current_dir()
    }

    pub fn is_symlink(&self, path: &Path) -> bool {
        self.check(Access::Stat, path).is_ok() && self.fs.is_symlink(path)
    }

    pub fn user_name(&self, uid: u32) -> Option<String> {
        self.fs.user_name(uid)
    }

    pub fn group_name(&self, gid: u32) -> Option<String> {
        self.fs.group_name(gid)
    }

    pub fn remove_file(&self, path: &Path) -> Result<(), FsError> {
        self.check(Access::Write, path)?;
        self.fs.remove_file(path)
    }

    /// Rename `from` to `to`. Both are checked for writing.
    pub fn rename(&self, from: &Path, to: &Path) -> Result<(), FsError> {
        self.check(Access::Write, from)?;
        self.check(Access::Write, to)?;
        self.fs.rename(from, to)
    }

    /// Remove a file, a link (not what it points to), or a directory with everything in it.
    /// Stops at the first failure; what was removed before stays removed.
    pub fn remove_tree(&self, path: &Path) -> Result<(), FsError> {
        self.check(Access::Write, path)?;
        // Never through a link (spec/security/broker.md#R54).
        self.fs.remove_tree(path)
    }

    /// Copy a file, or a directory with everything in it, to `to`, which must not exist.
    /// The top is copied as what it is or points to; a link below it is copied as a link
    /// (never followed: it could lead out of the tree or back up it). Stops at the first
    /// failure; what was copied before stays (spec/security/broker.md#R54).
    pub fn copy_tree(&self, from: &Path, to: &Path) -> Result<(), FsError> {
        self.check(Access::Read, from)?;
        self.check(Access::Write, to)?;
        self.copy_below(from, to, true)
    }

    fn copy_below(&self, from: &Path, to: &Path, top: bool) -> Result<(), FsError> {
        if !top && self.fs.is_symlink(from) {
            return self.fs.copy_link(from, to);
        }
        let metadata = self.fs.metadata(from)?;
        match metadata.kind {
            FileKind::File => self.fs.copy_file(from, to),
            FileKind::Dir => {
                self.fs.create_dir(to)?;
                for entry in self.fs.read_dir(from, usize::MAX)? {
                    self.copy_below(&from.join(&entry.name), &to.join(&entry.name), false)?;
                }
                Ok(())
            }
            FileKind::Other => Err(FsError::at(FsErrorKind::NotAFile, from)),
        }
    }

    /// Replace the content of `path` with `bytes`, or create it, so that a reader sees
    /// either the old content or the new and never a part: write a temporary file in the
    /// same directory, flush it, rename it over the target, flush the directory. An existing
    /// file keeps its permission bits. A symbolic link is followed, so the file it points to
    /// is replaced and the link stays. On failure the temporary file is removed and the
    /// target is untouched.
    pub fn write_atomic(&self, path: &Path, bytes: &[u8]) -> Result<(), FsError> {
        self.write_atomic_mode(path, bytes, None)
    }

    /// Create `path` with `bytes`, failing with [`FsErrorKind::AlreadyExists`] if anything
    /// is there (`O_EXCL`): a name taken this way is the caller's.
    pub fn create_new(&self, path: &Path, bytes: &[u8]) -> Result<(), FsError> {
        self.check(Access::Write, path)?;
        self.fs.create_new(path, bytes, None)
    }

    /// [`FileAccess::write_atomic`] for a file only its owner may read or write (mode 0600,
    /// whatever the file had): the session and the undo histories (security review F-07,
    /// F-08).
    pub fn write_private(&self, path: &Path, bytes: &[u8]) -> Result<(), FsError> {
        self.write_atomic_mode(path, bytes, Some(0o600))
    }

    /// [`FileAccess::write_private`] for a file of edom's own (the session, the grants,
    /// the trusted directories, the caches): a link planted at its name is replaced by the
    /// rename, never written through; its directory may be a link
    /// (spec/core/session.md#R39).
    pub fn write_private_here(&self, path: &Path, bytes: &[u8]) -> Result<(), FsError> {
        let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
            return Err(FsError::at(FsErrorKind::IsADirectory, path));
        };
        let dir = self.fs.canonicalize(dir).unwrap_or_else(|_| dir.to_owned());
        self.write_atomic_at(&dir.join(name), bytes, Some(0o600), false)
    }

    /// [`FileAccess::write_atomic`] that never writes through a link at `path`'s name: the
    /// rename replaces whatever is there, a link planted meanwhile included, and the file it
    /// pointed to is left alone. Its directory may be a link. For files a feature writes in
    /// a directory another program may change (a repository's rebase list or
    /// `.gitignore`).
    pub fn write_atomic_here(&self, path: &Path, bytes: &[u8]) -> Result<(), FsError> {
        let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
            return Err(FsError::at(FsErrorKind::IsADirectory, path));
        };
        let dir = self.fs.canonicalize(dir).unwrap_or_else(|_| dir.to_owned());
        let target = dir.join(name);
        let mode = match self.fs.is_symlink(&target) {
            true => None,
            false => self.fs.metadata(&target).ok().and_then(|m| m.mode),
        };
        self.write_atomic_at(&target, bytes, mode, false)
    }

    fn write_atomic_mode(
        &self,
        path: &Path,
        bytes: &[u8],
        mode: Option<u32>,
    ) -> Result<(), FsError> {
        let target = self
            .fs
            .canonicalize(path)
            .unwrap_or_else(|_| path.to_owned());
        self.check(Access::Write, path)?;
        self.write_atomic_at(&target, bytes, mode, mode.is_none())
    }

    /// Write `bytes` to `target` through a temporary file beside it and a rename. The
    /// temporary file is given the old file's extended attributes and group first, so that
    /// the save keeps them (spec/core/files.md#R88). A file with several hard links is
    /// written in place instead, so that its other names see the new text, after its old
    /// content is kept in a flushed copy beside it, removed once the write is flushed: as
    /// Emacs's `backup-by-copying-when-linked` keeps the file. Only with `keep_links`: the
    /// owner's files; edom's own files, and those a feature writes where another program
    /// may plant a link, are always replaced, never written through.
    fn write_atomic_at(
        &self,
        target: &Path,
        bytes: &[u8],
        mode: Option<u32>,
        keep_links: bool,
    ) -> Result<(), FsError> {
        self.check(Access::Write, target)?;
        let target = target.to_owned();
        let old = self.fs.metadata(&target).ok();
        if keep_links
            && old
                .as_ref()
                .is_some_and(|m| m.kind == FileKind::File && m.links.is_some_and(|n| n > 1))
        {
            return self.write_linked(&target, bytes);
        }
        let mode = mode.or_else(|| old.as_ref().and_then(|m| m.mode));
        let (Some(dir), Some(name)) = (target.parent(), target.file_name()) else {
            return Err(FsError::at(FsErrorKind::IsADirectory, &target));
        };
        let name = name.to_string_lossy();
        let mut temp = None;
        for _ in 0..TEMP_ATTEMPTS {
            let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let candidate = dir.join(temp_name(&name, std::process::id(), n));
            match self.fs.create_new(&candidate, bytes, mode) {
                Ok(()) => {
                    temp = Some(candidate);
                    break;
                }
                // Someone else's file: leave it alone and try another name.
                Err(error) if error.kind == FsErrorKind::AlreadyExists => {}
                Err(error) => {
                    // The file may have been created before the write failed.
                    let _ = self.fs.remove_file(&candidate);
                    return Err(error);
                }
            }
        }
        let Some(temp) = temp else {
            return Err(FsError::new(
                FsErrorKind::AlreadyExists,
                format!("Cannot create a temporary file in {}", dir.display()),
            ));
        };
        if old.is_some() {
            // What it carried is kept where the owner may set it; what may not be set is
            // left, as `cp -p` leaves it.
            let _ = self.fs.copy_metadata(&target, &temp);
        }
        if let Err(error) = self.fs.rename(&temp, &target) {
            let _ = self.fs.remove_file(&temp);
            return Err(error);
        }
        // The new content is in place. A directory that cannot be flushed only weakens the
        // guarantee after a power loss, so that is not reported as a failed save.
        let _ = self.fs.sync_dir(dir);
        Ok(())
    }

    /// [`FileAccess::write_atomic_at`] for a file with several hard links: the old content
    /// is copied beside it and flushed (a crash during the write leaves it there), the file
    /// is written in place and flushed, and the copy removed.
    fn write_linked(&self, target: &Path, bytes: &[u8]) -> Result<(), FsError> {
        let (Some(dir), Some(name)) = (target.parent(), target.file_name()) else {
            return Err(FsError::at(FsErrorKind::IsADirectory, target));
        };
        let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let kept = dir.join(temp_name(
            &format!("{}~", name.to_string_lossy()),
            std::process::id(),
            n,
        ));
        self.fs.copy_file(target, &kept)?;
        let written = self.fs.write_in_place(target, bytes);
        if written.is_ok() {
            let _ = self.fs.remove_file(&kept);
        }
        written
    }

    /// Copy `from` to a new file `to` with what it carries ([`FileSystem::copy_metadata`]):
    /// a download kept on another volume. When `from` has the quarantine attribute and the
    /// copy could not be given it, the copy is removed and this fails
    /// (spec/web/browser.md#R191).
    pub fn copy_keeping_attributes(&self, from: &Path, to: &Path) -> Result<(), FsError> {
        self.check(Access::Read, from)?;
        self.check(Access::Write, to)?;
        self.fs.copy_file(from, to)?;
        let _ = self.fs.copy_metadata(from, to);
        const QUARANTINE: &str = "com.apple.quarantine";
        let quarantined = self
            .fs
            .extended_attributes(from)
            .iter()
            .any(|name| name == QUARANTINE);
        if quarantined
            && !self
                .fs
                .extended_attributes(to)
                .iter()
                .any(|name| name == QUARANTINE)
        {
            let _ = self.fs.remove_file(to);
            return Err(FsError::new(
                FsErrorKind::Other,
                format!(
                    "{} cannot carry the quarantine macOS checks before opening it",
                    to.display()
                ),
            ));
        }
        Ok(())
    }

    /// Replace the file at `path` with a copy of the regular file `from`, as
    /// [`FileAccess::write_atomic`] replaces one: the copy is made under a fresh name beside
    /// the target (never one that exists), takes the target's permission bits, is flushed,
    /// and is renamed over it; the directory is flushed. A symbolic link at `path` is
    /// followed, so the file it points to is replaced and the link stays. The copy is made
    /// by [`FileSystem::copy_file`], as every copy is. On failure the copy is removed and the
    /// target is untouched
    /// (spec/web/pdf.md#R71).
    pub fn replace_with_copy(&self, from: &Path, path: &Path) -> Result<(), FsError> {
        self.check(Access::Read, from)?;
        self.check(Access::Write, path)?;
        let target = self
            .fs
            .canonicalize(path)
            .unwrap_or_else(|_| path.to_owned());
        self.check(Access::Write, &target)?;
        let mode = self.fs.metadata(&target).ok().and_then(|m| m.mode);
        let (Some(dir), Some(name)) = (target.parent(), target.file_name()) else {
            return Err(FsError::at(FsErrorKind::IsADirectory, &target));
        };
        let name = name.to_string_lossy();
        let mut temp = None;
        for _ in 0..TEMP_ATTEMPTS {
            let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let candidate = dir.join(temp_name(&name, std::process::id(), n));
            if self.fs.metadata(&candidate).is_ok() || self.fs.is_symlink(&candidate) {
                continue;
            }
            match self.fs.copy_file_with_mode(from, &candidate, mode) {
                Ok(()) => {
                    temp = Some(candidate);
                    break;
                }
                Err(error) if error.kind == FsErrorKind::AlreadyExists => {}
                Err(error) => {
                    // A copy that failed part way leaves nothing behind.
                    let _ = self.fs.remove_file(&candidate);
                    return Err(error);
                }
            }
        }
        let Some(temp) = temp else {
            return Err(FsError::new(
                FsErrorKind::AlreadyExists,
                format!("Cannot create a temporary file in {}", dir.display()),
            ));
        };
        if let Err(error) = self.fs.rename(&temp, &target) {
            let _ = self.fs.remove_file(&temp);
            return Err(error);
        }
        let _ = self.fs.sync_dir(dir);
        Ok(())
    }

    /// Keep backups of `path` before it is written over with `new_len` bytes
    /// ([`keep_backups`], FILES-0017). Whether a backup was made.
    pub fn keep_backups(&self, path: &Path, new_len: u64) -> bool {
        if self.check(Access::Write, path).is_err() {
            return false;
        }
        keep_backups(&*self.fs, path, new_len, backup_key(&self.fs))
    }

    /// Move a file that could not be read or understood aside ([`move_aside_broken`]).
    pub fn move_aside_broken(&self, path: &Path) -> Result<PathBuf, FsError> {
        self.check(Access::Write, path)?;
        move_aside_broken(&*self.fs, path)
    }

    /// [`FileAccess::write_private`], keeping backups of what was there first
    /// ([`FileAccess::keep_backups`]): the files whose loss loses state no other file
    /// holds (the session, the bookmarks, the grants).
    pub fn write_private_kept(&self, path: &Path, bytes: &[u8]) -> Result<(), FsError> {
        self.keep_backups(path, bytes.len() as u64);
        self.write_private(path, bytes)
    }
}

// ----- backups (FILES-0017) ----------------------------------------------------------------------

/// How many backups of a kept file there are: `<file>.bak.1` (the newest) to `.bak.3`.
pub const BACKUPS: usize = 3;

/// The largest session file or backup read to be scrubbed of a page's user name and
/// password (spec/core/session.md#R65).
pub const SESSION_SCRUB_LIMIT: u64 = 64 * 1024 * 1024;

/// A backup is made at least this often while a file keeps being written (one hour).
const BACKUP_EVERY_NS: i64 = 3_600_000_000_000;

/// A write that shrinks a file of at least this many bytes to less than half is backed up
/// whenever it happens.
const SHRINK_FROM: u64 = 4096;

/// The `n`th backup of `path`: `<path>.bak.<n>`.
pub fn backup_path(path: &Path, n: usize) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".bak.{n}"));
    PathBuf::from(name)
}

/// Whether writing `new_len` bytes over a file of `old_len` is backed up first: the first
/// write of the run, the first in an hour (`newest_age_ns`: how old the newest backup is,
/// `None` if there is none), and any write that leaves less than half of a file of some
/// size.
pub fn backup_due(
    old_len: u64,
    new_len: u64,
    first_this_run: bool,
    newest_age_ns: Option<i64>,
) -> bool {
    first_this_run
        || newest_age_ns.is_none_or(|age| age >= BACKUP_EVERY_NS)
        || (old_len >= SHRINK_FROM && new_len < old_len / 2)
}

/// The files backed up this run, by file system and path.
static BACKED_UP: std::sync::OnceLock<Mutex<std::collections::HashSet<(usize, PathBuf)>>> =
    std::sync::OnceLock::new();

/// What tells file systems apart in [`BACKED_UP`]: tests' in-memory ones share paths.
fn backup_key(fs: &Arc<dyn FileSystem>) -> usize {
    Arc::as_ptr(fs).cast::<()>() as usize
}

/// Before `path` is written over with `new_len` bytes, keep what it holds as
/// `<path>.bak.1`, the older backups moving to `.bak.2` and `.bak.3` (the oldest goes),
/// when [`backup_due`] says so. `key` tells file systems apart. Whether a backup was made;
/// nothing is made for a file that is not there. A failure is not the write's: it goes on.
pub fn keep_backups(fs: &dyn FileSystem, path: &Path, new_len: u64, key: usize) -> bool {
    let Ok(old) = fs.metadata(path) else {
        return false;
    };
    if old.kind != FileKind::File {
        return false;
    }
    let set = BACKED_UP.get_or_init(|| Mutex::new(std::collections::HashSet::new()));
    let entry = (key, path.to_owned());
    let first = set.lock().map_or(true, |set| !set.contains(&entry));
    let newest = fs
        .metadata(&backup_path(path, 1))
        .ok()
        .and_then(|m| m.modified_ns);
    // A `.bak.1` stamped later than now (a clock put back) is due, not young
    // (spec/core/session.md#R62).
    let now = fs.now_ns();
    let age = newest.map(|at| if at > now { i64::MAX } else { now - at });
    if !backup_due(old.len, new_len, first, age) {
        return false;
    }
    let _ = fs.remove_file(&backup_path(path, BACKUPS));
    for n in (1..BACKUPS).rev() {
        let _ = fs.rename(&backup_path(path, n), &backup_path(path, n + 1));
    }
    if fs.copy_file(path, &backup_path(path, 1)).is_err() {
        return false;
    }
    if let Ok(mut set) = set.lock() {
        set.insert(entry);
    }
    true
}

/// A file that could not be read or understood, moved aside as `<path>.broken-<time>`
/// (seconds since the Unix epoch) so that what is written next does not replace it
/// (FILES-0017). The new name, or why it could not be moved.
pub fn move_aside_broken(fs: &dyn FileSystem, path: &Path) -> Result<PathBuf, FsError> {
    let seconds = fs.now_ns() / 1_000_000_000;
    let aside = free_name(fs, path, &format!(".broken-{seconds}"));
    fs.rename(path, &aside)?;
    Ok(aside)
}

/// `path` with `suffix`, or with `suffix-2`, `-3`, ... when that name is taken, so that a
/// file moved or written aside never replaces another (spec/core/session.md#R41: two in
/// one second).
pub fn free_name(fs: &dyn FileSystem, path: &Path, suffix: &str) -> PathBuf {
    let named = |n: u32| {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        if n > 1 {
            name.push(format!("-{n}"));
        }
        PathBuf::from(name)
    };
    (1..u32::MAX)
        .map(named)
        .find(|candidate| fs.metadata(candidate).is_err() && !fs.is_symlink(candidate))
        .unwrap_or_else(|| named(u32::MAX))
}

// ----- the real file system --------------------------------------------------------------------

/// The operating system's file system, through `std::fs`.
#[derive(Debug, Clone, Copy, Default)]
pub struct RealFs;

#[cfg(unix)]
fn mode_of(metadata: &std::fs::Metadata) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    Some(metadata.permissions().mode() & 0o7777)
}

#[cfg(not(unix))]
fn mode_of(_metadata: &std::fs::Metadata) -> Option<u32> {
    None
}

/// The modification time in nanoseconds since the Unix epoch.
#[cfg(unix)]
fn modified_ns_of(metadata: &std::fs::Metadata) -> Option<i64> {
    use std::os::unix::fs::MetadataExt;
    metadata
        .mtime()
        .checked_mul(1_000_000_000)
        .and_then(|ns| ns.checked_add(metadata.mtime_nsec()))
}

#[cfg(not(unix))]
fn modified_ns_of(metadata: &std::fs::Metadata) -> Option<i64> {
    let since = metadata
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    i64::try_from(since.as_nanos()).ok()
}

/// When the file was made, in seconds since the Unix epoch, where the platform says.
fn created_of(metadata: &std::fs::Metadata) -> Option<i64> {
    let since = metadata
        .created()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    i64::try_from(since.as_secs()).ok()
}

/// The link count, owner, group and modification time `ls -l` shows.
#[cfg(unix)]
fn owner_of(metadata: &std::fs::Metadata) -> (Option<u64>, Option<u32>, Option<u32>, Option<i64>) {
    use std::os::unix::fs::MetadataExt;
    (
        Some(metadata.nlink()),
        Some(metadata.uid()),
        Some(metadata.gid()),
        Some(metadata.mtime()),
    )
}

#[cfg(not(unix))]
fn owner_of(_metadata: &std::fs::Metadata) -> (Option<u64>, Option<u32>, Option<u32>, Option<i64>) {
    (None, None, None, None)
}

#[cfg(unix)]
fn set_mode(file: &std::fs::File, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    file.set_permissions(std::fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_mode(_file: &std::fs::File, _mode: u32) -> std::io::Result<()> {
    Ok(())
}

fn kind_of(metadata: &std::fs::Metadata) -> FileKind {
    if metadata.is_file() {
        FileKind::File
    } else if metadata.is_dir() {
        FileKind::Dir
    } else {
        FileKind::Other
    }
}

/// The whole of the regular file `file`, opened at `path`, within `max_len` bytes.
fn read_opened(file: std::fs::File, path: &Path, max_len: u64) -> Result<Vec<u8>, FsError> {
    use std::io::Read;
    let metadata = file.metadata().map_err(|e| FsError::io(&e, path))?;
    match kind_of(&metadata) {
        FileKind::File => {}
        FileKind::Dir => return Err(FsError::at(FsErrorKind::IsADirectory, path)),
        FileKind::Other => return Err(FsError::at(FsErrorKind::NotAFile, path)),
    }
    if metadata.len() > max_len {
        return Err(FsError::at(FsErrorKind::TooLarge, path));
    }
    let mut bytes = Vec::with_capacity(usize::try_from(metadata.len()).unwrap_or(0));
    // The file may grow between the check and the read: never take more than the limit.
    file.take(max_len.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| FsError::io(&e, path))?;
    if bytes.len() as u64 > max_len {
        return Err(FsError::at(FsErrorKind::TooLarge, path));
    }
    Ok(bytes)
}

impl FileSystem for RealFs {
    fn has_descriptors(&self) -> bool {
        true
    }

    fn create_dir_all(&self, path: &Path) -> Result<(), FsError> {
        std::fs::create_dir_all(path).map_err(|e| FsError::io(&e, path))
    }

    #[cfg(unix)]
    fn create_private_dir_all(&self, path: &Path) -> Result<(), FsError> {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)
            .map_err(|e| FsError::io(&e, path))
    }

    fn create_dir(&self, path: &Path) -> Result<(), FsError> {
        std::fs::create_dir(path).map_err(|e| FsError::io(&e, path))
    }

    fn create_private_dir(&self, path: &Path) -> Result<(), FsError> {
        use std::os::unix::fs::DirBuilderExt;
        // `mkdir` with the mode: no moment when another user could enter it, and it fails
        // on anything there (EEXIST), never following a link.
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(path)
            .map_err(|e| FsError::io(&e, path))
    }

    fn remove_dir(&self, path: &Path) -> Result<(), FsError> {
        std::fs::remove_dir(path).map_err(|e| FsError::io(&e, path))
    }

    fn copy_file(&self, from: &Path, to: &Path) -> Result<(), FsError> {
        // Written to a new temporary file beside `to` and flushed, then linked in at `to`
        // in one call, which neither replaces what is there nor follows a link put there:
        // `to` is whole or absent after a crash (spec/core/session.md#R40, #R57).
        let (Some(dir), Some(name)) = (to.parent(), to.file_name()) else {
            return Err(FsError::at(FsErrorKind::IsADirectory, to));
        };
        let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let temp = dir.join(temp_name(&name.to_string_lossy(), std::process::id(), n));
        let source = std::fs::File::open(from).map_err(|e| FsError::io(&e, from))?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            let mode = source
                .metadata()
                .map_err(|e| FsError::io(&e, from))?
                .permissions()
                .mode();
            options.mode(mode & 0o7777);
        }
        let target = options.open(&temp).map_err(|e| FsError::io(&e, &temp))?;
        #[cfg(unix)]
        {
            // The umask may have taken bits the source has.
            use std::os::unix::fs::PermissionsExt;
            if let Ok(metadata) = source.metadata() {
                let mode = metadata.permissions().mode() & 0o7777;
                let _ = target.set_permissions(std::fs::Permissions::from_mode(mode));
            }
        }
        // `std::fs::copy` onto the file just made: on macOS it is `fcopyfile` with
        // `COPYFILE_ALL`, which carries the extended attributes, a download's quarantine
        // among them (spec/web/pdf.md#R100); the name stays the one made with `O_EXCL`.
        drop(target);
        drop(source);
        let copied = std::fs::copy(from, &temp)
            .and_then(|_| {
                let target = std::fs::File::open(&temp)?;
                #[cfg(unix)]
                if let Ok(metadata) = std::fs::metadata(from) {
                    use std::os::unix::fs::PermissionsExt;
                    let mode = metadata.permissions().mode() & 0o7777;
                    target.set_permissions(std::fs::Permissions::from_mode(mode))?;
                }
                target.sync_all()
            })
            .and_then(|()| match std::fs::hard_link(&temp, to) {
                // exFAT and FAT drives and many SMB shares have no hard links: the target
                // is made new (O_EXCL) and written, still never replacing or following what
                // is at the name (spec/core/files.md#R91).
                Err(error) if links_unsupported(&error) => copy_exclusive(&temp, to),
                other => other,
            });
        let _ = std::fs::remove_file(&temp);
        copied.map_err(|error| FsError::io(&error, to))
    }

    fn copy_metadata(&self, from: &Path, to: &Path) -> Result<(), FsError> {
        edom_terminal::copy_extended_attributes(from, to).map_err(|e| FsError::io(&e, to))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let (Ok(old), Ok(new)) = (std::fs::metadata(from), std::fs::metadata(to)) else {
                return Ok(());
            };
            if old.gid() != new.gid() {
                // Only a group the owner is in may be given; otherwise it stays.
                let _ = std::os::unix::fs::chown(to, None, Some(old.gid()));
            }
        }
        Ok(())
    }

    fn extended_attributes(&self, path: &Path) -> Vec<String> {
        edom_terminal::extended_attribute_names(path).unwrap_or_default()
    }

    fn write_in_place(&self, path: &Path, bytes: &[u8]) -> Result<(), FsError> {
        use std::io::Write as _;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .open(path)
            .map_err(|e| FsError::io(&e, path))?;
        file.write_all(bytes)
            .and_then(|()| file.set_len(bytes.len() as u64))
            .and_then(|()| file.sync_all())
            .map_err(|e| FsError::io(&e, path))
    }

    fn copy_file_with_mode(
        &self,
        from: &Path,
        to: &Path,
        mode: Option<u32>,
    ) -> Result<(), FsError> {
        // The one copy of a file (`copy_file`: a new file, flushed, linked in without
        // following or replacing anything), with the bits asked for set after and flushed.
        self.copy_file(from, to)?;
        let io = |e: std::io::Error| FsError::io(&e, to);
        // Opened to read only: a file opened to write loses what its quarantine said of
        // where it came from (spec/web/pdf.md#R100). `fchmod` and `fsync` need no more.
        let file = std::fs::File::open(to).map_err(io)?;
        if let Some(mode) = mode {
            set_mode(&file, mode).map_err(io)?;
        }
        file.sync_all().map_err(io)
    }

    fn is_symlink(&self, path: &Path) -> bool {
        std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
    }

    fn link_metadata(&self, path: &Path) -> Result<Metadata, FsError> {
        let metadata = std::fs::symlink_metadata(path).map_err(|e| FsError::io(&e, path))?;
        let (links, uid, gid, modified) = owner_of(&metadata);
        Ok(Metadata {
            kind: kind_of(&metadata),
            len: metadata.len(),
            mode: mode_of(&metadata),
            links,
            uid,
            gid,
            modified,
            modified_ns: modified_ns_of(&metadata),
            created: created_of(&metadata),
        })
    }

    fn copy_link(&self, from: &Path, to: &Path) -> Result<(), FsError> {
        let target = std::fs::read_link(from).map_err(|e| FsError::io(&e, from))?;
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&target, to).map_err(|e| FsError::io(&e, to))
        }
        #[cfg(not(unix))]
        {
            let _ = target;
            Err(FsError::at(FsErrorKind::NotAFile, from))
        }
    }

    fn remove_tree(&self, path: &Path) -> Result<(), FsError> {
        let metadata = std::fs::symlink_metadata(path).map_err(|e| FsError::io(&e, path))?;
        if !metadata.is_dir() {
            return std::fs::remove_file(path).map_err(|e| FsError::io(&e, path));
        }
        // The standard library's walk opens each directory without following links
        // (`openat` with `O_NOFOLLOW`) and removes by descriptor, so a link swapped in
        // for a directory mid-delete is removed, not followed.
        std::fs::remove_dir_all(path).map_err(|e| FsError::io(&e, path))
    }

    fn user_name(&self, uid: u32) -> Option<String> {
        edom_terminal::user_name(uid)
    }

    fn group_name(&self, gid: u32) -> Option<String> {
        edom_terminal::group_name(gid)
    }

    fn metadata(&self, path: &Path) -> Result<Metadata, FsError> {
        let metadata = std::fs::metadata(path).map_err(|e| FsError::io(&e, path))?;
        let (links, uid, gid, modified) = owner_of(&metadata);
        Ok(Metadata {
            kind: kind_of(&metadata),
            len: metadata.len(),
            mode: mode_of(&metadata),
            links,
            uid,
            gid,
            modified,
            modified_ns: modified_ns_of(&metadata),
            created: created_of(&metadata),
        })
    }

    fn read(&self, path: &Path, max_len: u64) -> Result<Vec<u8>, FsError> {
        // Opened without waiting, then looked at: a FIFO or a device put where a file was
        // is refused instead of blocking the editor's thread (M6, round-3 audit).
        #[cfg(unix)]
        let file = edom_terminal::open_for_reading(path).map_err(|e| FsError::io(&e, path))?;
        #[cfg(not(unix))]
        let file = std::fs::File::open(path).map_err(|e| FsError::io(&e, path))?;
        read_opened(file, path, max_len)
    }

    fn read_no_follow(&self, path: &Path, max_len: u64) -> Result<Vec<u8>, FsError> {
        #[cfg(unix)]
        let file =
            edom_terminal::open_for_reading_no_follow(path).map_err(|e| FsError::io(&e, path))?;
        #[cfg(not(unix))]
        let file = std::fs::File::open(path).map_err(|e| FsError::io(&e, path))?;
        read_opened(file, path, max_len)
    }

    fn read_prefix(&self, path: &Path, max_len: u64) -> Result<Vec<u8>, FsError> {
        use std::io::Read;
        #[cfg(unix)]
        let file = edom_terminal::open_for_reading(path).map_err(|e| FsError::io(&e, path))?;
        #[cfg(not(unix))]
        let file = std::fs::File::open(path).map_err(|e| FsError::io(&e, path))?;
        let metadata = file.metadata().map_err(|e| FsError::io(&e, path))?;
        match kind_of(&metadata) {
            FileKind::File => {}
            FileKind::Dir => return Err(FsError::at(FsErrorKind::IsADirectory, path)),
            FileKind::Other => return Err(FsError::at(FsErrorKind::NotAFile, path)),
        }
        let mut bytes = Vec::new();
        file.take(max_len)
            .read_to_end(&mut bytes)
            .map_err(|e| FsError::io(&e, path))?;
        Ok(bytes)
    }

    fn read_dir(&self, path: &Path, max_entries: usize) -> Result<Vec<DirEntry>, FsError> {
        let entries = std::fs::read_dir(path).map_err(|e| FsError::io(&e, path))?;
        let mut out = Vec::new();
        for entry in entries.take(max_entries) {
            let Ok(entry) = entry else { continue };
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            // The entry's type comes with the listing. A link is not followed to see where
            // it leads: a link into `/net/HOST` would block here and tell HOST
            // (spec/security/broker.md#R57).
            let is_dir = match entry.file_type() {
                Ok(kind) if kind.is_symlink() => false,
                Ok(kind) => kind.is_dir(),
                Err(_) => false,
            };
            out.push(DirEntry { name, is_dir });
        }
        Ok(out)
    }

    fn read_dir_first_by_name(
        &self,
        path: &Path,
        max_entries: usize,
    ) -> Result<(Vec<DirEntry>, bool), FsError> {
        let entries = std::fs::read_dir(path).map_err(|e| FsError::io(&e, path))?;
        // The entries kept so far, the last by name on top: the one an earlier name drops.
        let mut kept: std::collections::BinaryHeap<(String, bool)> =
            std::collections::BinaryHeap::new();
        let mut more = false;
        for entry in entries {
            let Ok(entry) = entry else { continue };
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if kept.len() >= max_entries {
                more = true;
                match kept.peek() {
                    Some((last, _)) if name < *last => {}
                    _ => continue,
                }
            }
            let is_dir = match entry.file_type() {
                Ok(kind) if kind.is_symlink() => {
                    std::fs::metadata(entry.path()).is_ok_and(|m| m.is_dir())
                }
                Ok(kind) => kind.is_dir(),
                Err(_) => false,
            };
            kept.push((name, is_dir));
            if kept.len() > max_entries {
                kept.pop();
            }
        }
        let entries = kept
            .into_sorted_vec()
            .into_iter()
            .map(|(name, is_dir)| DirEntry { name, is_dir })
            .collect();
        Ok((entries, more))
    }

    fn canonicalize(&self, path: &Path) -> Result<PathBuf, FsError> {
        std::fs::canonicalize(path).map_err(|e| FsError::io(&e, path))
    }

    fn create_new(&self, path: &Path, bytes: &[u8], mode: Option<u32>) -> Result<(), FsError> {
        use std::io::Write;
        let io = |e: std::io::Error| FsError::io(&e, path);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(io)?;
        // The bits first, so that the bytes are never in a file anyone else may read.
        if let Some(mode) = mode {
            set_mode(&file, mode).map_err(io)?;
        }
        file.write_all(bytes).map_err(io)?;
        file.sync_all().map_err(io)
    }

    fn rename(&self, from: &Path, to: &Path) -> Result<(), FsError> {
        std::fs::rename(from, to).map_err(|e| FsError::io(&e, to))
    }

    fn remove_file(&self, path: &Path) -> Result<(), FsError> {
        std::fs::remove_file(path).map_err(|e| FsError::io(&e, path))
    }

    fn sync_dir(&self, path: &Path) -> Result<(), FsError> {
        std::fs::File::open(path)
            .and_then(|dir| dir.sync_all())
            .map_err(|e| FsError::io(&e, path))
    }

    fn home_dir(&self) -> Option<PathBuf> {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    }

    fn current_dir(&self) -> Option<PathBuf> {
        std::env::current_dir().ok()
    }
}

// ----- the in-memory file system ---------------------------------------------------------------

/// An operation of [`MemFs`] that can be made to fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemOp {
    Metadata,
    Read,
    ReadDir,
    CreateNew,
    Rename,
    RemoveFile,
    SyncDir,
    CreateDir,
    RemoveDir,
}

#[derive(Debug, Clone)]
enum MemNode {
    File { bytes: Vec<u8>, mode: u32 },
    Dir { mode: u32 },
}

#[derive(Debug, Default)]
struct MemState {
    nodes: BTreeMap<PathBuf, MemNode>,
    home: Option<PathBuf>,
    cwd: Option<PathBuf>,
    failing: Vec<(MemOp, FsErrorKind)>,
    /// `create_new` writes the file and then fails, like a disk that fills up.
    partial_writes: bool,
    /// The modification time every node reports, if any ([`MemFs::set_modified`]).
    modified: Option<i64>,
    /// Each node's modification time in nanoseconds, as [`Metadata::modified_ns`] reports
    /// it: the clock when the node was made or written, or its directory's entries changed.
    mtimes: BTreeMap<PathBuf, i64>,
    /// The clock, in nanoseconds since the Unix epoch ([`MemFs::now_ns`]).
    clock: i64,
    /// Whether a change leaves the clock where it is ([`MemFs::freeze_clock`]).
    frozen: bool,
    /// The birth times set ([`MemFs::set_created`]), in seconds; a node without one has
    /// none, as on a file system that keeps none.
    births: BTreeMap<PathBuf, i64>,
}

/// Where a [`MemFs`]'s clock starts: 2026-11-20, in nanoseconds since the Unix epoch.
pub const MEM_EPOCH_NS: i64 = 1_795_000_000 * 1_000_000_000;

/// How far a [`MemFs`]'s clock moves at each change, unless it is frozen: one millisecond.
pub const MEM_TICK_NS: i64 = 1_000_000;

/// The owner and group of every node of a [`MemFs`] (`me` and `staff`), and their names.
pub(crate) const MEM_UID: u32 = 501;
pub(crate) const MEM_GID: u32 = 20;
pub(crate) const MEM_USER: &str = "me";
pub(crate) const MEM_GROUP: &str = "staff";

impl MemState {
    /// `path` changed now, and so did its directory's entries.
    fn touch(&mut self, path: &Path) {
        if !self.frozen {
            self.clock += MEM_TICK_NS;
        }
        let now = self.clock;
        self.mtimes.insert(path.to_owned(), now);
        if let Some(parent) = path.parent() {
            if self.nodes.contains_key(parent) {
                self.mtimes.insert(parent.to_owned(), now);
            }
        }
    }

    /// `path` is gone: its directory's entries changed.
    fn untouch(&mut self, path: &Path) {
        self.mtimes.remove(path);
        if let Some(parent) = path.parent() {
            if self.nodes.contains_key(parent) {
                self.touch_only(parent);
            }
        }
    }

    fn touch_only(&mut self, path: &Path) {
        if !self.frozen {
            self.clock += MEM_TICK_NS;
        }
        let now = self.clock;
        self.mtimes.insert(path.to_owned(), now);
    }

    fn fail(&self, op: MemOp, path: &Path) -> Result<(), FsError> {
        match self.failing.iter().find(|(failing, _)| *failing == op) {
            Some((_, kind)) => Err(FsError::at(*kind, path)),
            None => Ok(()),
        }
    }

    fn node(&self, path: &Path) -> Result<&MemNode, FsError> {
        self.nodes
            .get(path)
            .ok_or_else(|| FsError::at(FsErrorKind::NotFound, path))
    }

    /// The directory that holds `path`, which must exist and have permission bit `bit`.
    fn parent_with(&self, path: &Path, bit: u32) -> Result<(), FsError> {
        let parent = path
            .parent()
            .ok_or_else(|| FsError::at(FsErrorKind::IsADirectory, path))?;
        match self.node(parent)? {
            MemNode::Dir { mode } if mode & bit != 0 => Ok(()),
            MemNode::Dir { .. } => Err(FsError::at(FsErrorKind::PermissionDenied, path)),
            MemNode::File { .. } => Err(FsError::at(FsErrorKind::NotADirectory, parent)),
        }
    }
}

/// A file system in memory, for tests. Files and directories carry Unix permission bits,
/// which are checked the way a non-root user would be checked (owner bits only). There are no
/// symbolic links. Every node belongs to user `me` (501) and group `staff` (20), and reports
/// the modification time [`MemFs::set_modified`] gave, if any. Any operation can be made to
/// fail with [`MemFs::fail`].
#[derive(Debug)]
pub struct MemFs {
    state: Mutex<MemState>,
}

impl Default for MemFs {
    fn default() -> MemFs {
        MemFs::new()
    }
}

impl MemFs {
    /// An empty file system: just the root directory.
    pub fn new() -> MemFs {
        let mut state = MemState {
            clock: MEM_EPOCH_NS,
            ..MemState::default()
        };
        state
            .nodes
            .insert(PathBuf::from("/"), MemNode::Dir { mode: 0o755 });
        state.mtimes.insert(PathBuf::from("/"), MEM_EPOCH_NS);
        MemFs {
            state: Mutex::new(state),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, MemState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Create a directory and the directories above it.
    pub fn add_dir(&self, path: impl AsRef<Path>) {
        let path = normalize(path.as_ref());
        let mut state = self.state();
        let missing: Vec<PathBuf> = path
            .ancestors()
            .filter(|a| !state.nodes.contains_key(*a))
            .map(Path::to_owned)
            .collect();
        for ancestor in missing.into_iter().rev() {
            state
                .nodes
                .insert(ancestor.clone(), MemNode::Dir { mode: 0o755 });
            state.touch(&ancestor);
        }
    }

    /// Create or replace a file (mode 644) and create the directories above it.
    pub fn add_file(&self, path: impl AsRef<Path>, bytes: impl AsRef<[u8]>) {
        let path = normalize(path.as_ref());
        if let Some(parent) = path.parent() {
            self.add_dir(parent);
        }
        let mut state = self.state();
        state.nodes.insert(
            path.clone(),
            MemNode::File {
                bytes: bytes.as_ref().to_vec(),
                mode: 0o644,
            },
        );
        state.touch(&path);
    }

    /// The clock now, in nanoseconds since the Unix epoch. It starts at [`MEM_EPOCH_NS`]
    /// and moves [`MEM_TICK_NS`] at every change, unless frozen.
    pub fn now_ns(&self) -> i64 {
        self.state().clock
    }

    /// Move the clock on by `by`.
    pub fn advance(&self, by: std::time::Duration) {
        let by = i64::try_from(by.as_nanos()).unwrap_or(i64::MAX);
        let mut state = self.state();
        state.clock = state.clock.saturating_add(by);
    }

    /// Keep the clock where it is at changes (`true`), so that files written one after the
    /// other have the same modification time, as on a file system that keeps whole seconds;
    /// or let it move again.
    pub fn freeze_clock(&self, frozen: bool) {
        self.state().frozen = frozen;
    }

    /// Give the node at `path` the modification time `ns` (nanoseconds since the Unix
    /// epoch), as `touch -d` does. Returns whether it exists.
    pub fn set_modified_ns(&self, path: impl AsRef<Path>, ns: i64) -> bool {
        let path = normalize(path.as_ref());
        let mut state = self.state();
        if !state.nodes.contains_key(&path) {
            return false;
        }
        state.mtimes.insert(path, ns);
        true
    }

    /// Give a file or directory a birth time, in seconds since the Unix epoch
    /// ([`Metadata::created`]). Returns whether it exists.
    pub fn set_created(&self, path: impl AsRef<Path>, secs: i64) -> bool {
        let path = normalize(path.as_ref());
        let mut state = self.state();
        if !state.nodes.contains_key(&path) {
            return false;
        }
        state.births.insert(path, secs);
        true
    }

    /// Set the permission bits of a file or directory. Returns whether it exists.
    pub fn set_mode(&self, path: impl AsRef<Path>, new: u32) -> bool {
        match self.state().nodes.get_mut(&normalize(path.as_ref())) {
            Some(MemNode::File { mode, .. } | MemNode::Dir { mode }) => {
                *mode = new;
                true
            }
            None => false,
        }
    }

    /// Make every node report `secs` (seconds since the Unix epoch) as its modification
    /// time, or none.
    pub fn set_modified(&self, secs: Option<i64>) {
        self.state().modified = secs;
    }

    pub fn mode(&self, path: impl AsRef<Path>) -> Option<u32> {
        match self.state().nodes.get(&normalize(path.as_ref()))? {
            MemNode::File { mode, .. } | MemNode::Dir { mode } => Some(*mode),
        }
    }

    /// The content of a file.
    pub fn file(&self, path: impl AsRef<Path>) -> Option<Vec<u8>> {
        match self.state().nodes.get(&normalize(path.as_ref()))? {
            MemNode::File { bytes, .. } => Some(bytes.clone()),
            MemNode::Dir { .. } => None,
        }
    }

    /// Remove a file or an empty directory. Returns whether it existed.
    pub fn remove(&self, path: impl AsRef<Path>) -> bool {
        let path = normalize(path.as_ref());
        let mut state = self.state();
        let removed = state.nodes.remove(&path).is_some();
        if removed {
            state.untouch(&path);
        }
        removed
    }

    /// Every file, sorted by path.
    pub fn files(&self) -> Vec<PathBuf> {
        self.state()
            .nodes
            .iter()
            .filter(|(_, node)| matches!(node, MemNode::File { .. }))
            .map(|(path, _)| path.clone())
            .collect()
    }

    pub fn set_home_dir(&self, path: impl AsRef<Path>) {
        self.state().home = Some(normalize(path.as_ref()));
    }

    pub fn set_current_dir(&self, path: impl AsRef<Path>) {
        self.state().cwd = Some(normalize(path.as_ref()));
    }

    /// Make every later call of `op` fail with `kind`, until [`MemFs::clear_failures`].
    pub fn fail(&self, op: MemOp, kind: FsErrorKind) {
        self.state().failing.push((op, kind));
    }

    /// Make `create_new` leave the file behind and then fail, like a disk that fills up
    /// during the write.
    pub fn fail_after_partial_write(&self) {
        self.state().partial_writes = true;
    }

    pub fn clear_failures(&self) {
        let mut state = self.state();
        state.failing.clear();
        state.partial_writes = false;
    }
}

impl FileSystem for MemFs {
    fn create_dir_all(&self, path: &Path) -> Result<(), FsError> {
        self.add_dir(path);
        Ok(())
    }

    fn create_dir(&self, path: &Path) -> Result<(), FsError> {
        let mut state = self.state();
        state.fail(MemOp::CreateDir, path)?;
        state.parent_with(path, 0o200)?;
        if state.nodes.contains_key(path) {
            return Err(FsError::at(FsErrorKind::AlreadyExists, path));
        }
        state
            .nodes
            .insert(path.to_owned(), MemNode::Dir { mode: 0o755 });
        state.touch(path);
        Ok(())
    }

    fn remove_dir(&self, path: &Path) -> Result<(), FsError> {
        let mut state = self.state();
        state.fail(MemOp::RemoveDir, path)?;
        match state.node(path)? {
            MemNode::File { .. } => return Err(FsError::at(FsErrorKind::NotADirectory, path)),
            MemNode::Dir { .. } => {}
        }
        if state.nodes.keys().any(|child| child.parent() == Some(path)) {
            return Err(FsError::new(
                FsErrorKind::Other,
                format!("Directory not empty: {}", path.display()),
            ));
        }
        state.parent_with(path, 0o200)?;
        state.nodes.remove(path);
        state.untouch(path);
        Ok(())
    }

    fn metadata(&self, path: &Path) -> Result<Metadata, FsError> {
        let state = self.state();
        state.fail(MemOp::Metadata, path)?;
        let (kind, len, mode, links) = match state.node(path)? {
            MemNode::File { bytes, mode } => (FileKind::File, bytes.len() as u64, *mode, 1),
            MemNode::Dir { mode } => (FileKind::Dir, 0, *mode, 2),
        };
        Ok(Metadata {
            kind,
            len,
            mode: Some(mode),
            links: Some(links),
            uid: Some(MEM_UID),
            gid: Some(MEM_GID),
            modified: state.modified,
            modified_ns: state.mtimes.get(path).copied(),
            created: state.births.get(path).copied(),
        })
    }

    fn user_name(&self, uid: u32) -> Option<String> {
        (uid == MEM_UID).then(|| MEM_USER.to_owned())
    }

    fn group_name(&self, gid: u32) -> Option<String> {
        (gid == MEM_GID).then(|| MEM_GROUP.to_owned())
    }

    fn read(&self, path: &Path, max_len: u64) -> Result<Vec<u8>, FsError> {
        let state = self.state();
        state.fail(MemOp::Read, path)?;
        match state.node(path)? {
            MemNode::Dir { .. } => Err(FsError::at(FsErrorKind::IsADirectory, path)),
            MemNode::File { mode, .. } if mode & 0o400 == 0 => {
                Err(FsError::at(FsErrorKind::PermissionDenied, path))
            }
            MemNode::File { bytes, .. } if bytes.len() as u64 > max_len => {
                Err(FsError::at(FsErrorKind::TooLarge, path))
            }
            MemNode::File { bytes, .. } => Ok(bytes.clone()),
        }
    }

    fn read_prefix(&self, path: &Path, max_len: u64) -> Result<Vec<u8>, FsError> {
        let state = self.state();
        state.fail(MemOp::Read, path)?;
        match state.node(path)? {
            MemNode::Dir { .. } => Err(FsError::at(FsErrorKind::IsADirectory, path)),
            MemNode::File { mode, .. } if mode & 0o400 == 0 => {
                Err(FsError::at(FsErrorKind::PermissionDenied, path))
            }
            MemNode::File { bytes, .. } => {
                let end = usize::try_from(max_len)
                    .unwrap_or(usize::MAX)
                    .min(bytes.len());
                Ok(bytes[..end].to_vec())
            }
        }
    }

    fn read_dir(&self, path: &Path, max_entries: usize) -> Result<Vec<DirEntry>, FsError> {
        let state = self.state();
        state.fail(MemOp::ReadDir, path)?;
        match state.node(path)? {
            MemNode::File { .. } => return Err(FsError::at(FsErrorKind::NotADirectory, path)),
            MemNode::Dir { mode } if mode & 0o400 == 0 => {
                return Err(FsError::at(FsErrorKind::PermissionDenied, path));
            }
            MemNode::Dir { .. } => {}
        }
        Ok(state
            .nodes
            .iter()
            .filter(|(child, _)| child.parent() == Some(path))
            .filter_map(|(child, node)| {
                Some(DirEntry {
                    name: child.file_name()?.to_str()?.to_owned(),
                    is_dir: matches!(node, MemNode::Dir { .. }),
                })
            })
            .take(max_entries)
            .collect())
    }

    fn canonicalize(&self, path: &Path) -> Result<PathBuf, FsError> {
        let path = normalize(path);
        self.state().node(&path)?;
        Ok(path)
    }

    fn create_new(&self, path: &Path, bytes: &[u8], mode: Option<u32>) -> Result<(), FsError> {
        let mut state = self.state();
        state.fail(MemOp::CreateNew, path)?;
        state.parent_with(path, 0o200)?;
        if state.nodes.contains_key(path) {
            return Err(FsError::at(FsErrorKind::AlreadyExists, path));
        }
        let partial = state.partial_writes;
        let kept = if partial {
            bytes.len() / 2
        } else {
            bytes.len()
        };
        state.nodes.insert(
            path.to_owned(),
            MemNode::File {
                bytes: bytes[..kept].to_vec(),
                mode: mode.unwrap_or(0o644),
            },
        );
        state.touch(path);
        if partial {
            return Err(FsError::new(
                FsErrorKind::Other,
                format!("No space left on device: {}", path.display()),
            ));
        }
        Ok(())
    }

    fn rename(&self, from: &Path, to: &Path) -> Result<(), FsError> {
        let mut state = self.state();
        state.fail(MemOp::Rename, to)?;
        state.parent_with(to, 0o200)?;
        if matches!(state.nodes.get(to), Some(MemNode::Dir { .. })) {
            return Err(FsError::at(FsErrorKind::IsADirectory, to));
        }
        if to.starts_with(from) && to != from {
            return Err(FsError::new(
                FsErrorKind::Other,
                format!(
                    "Invalid argument: {} is inside {}",
                    to.display(),
                    from.display()
                ),
            ));
        }
        let node = state
            .nodes
            .remove(from)
            .ok_or_else(|| FsError::at(FsErrorKind::NotFound, from))?;
        // A directory takes what is in it along.
        let below: Vec<PathBuf> = state
            .nodes
            .keys()
            .filter(|path| path.starts_with(from))
            .cloned()
            .collect();
        for path in below {
            let moved = state.nodes.remove(&path).expect("just listed");
            let rest = path.strip_prefix(from).expect("just matched").to_owned();
            state.nodes.insert(to.join(&rest), moved);
            if let Some(mtime) = state.mtimes.remove(&path) {
                state.mtimes.insert(to.join(&rest), mtime);
            }
        }
        state.nodes.insert(to.to_owned(), node);
        // A rename keeps the node's own time and changes its directories'.
        let mtime = state.mtimes.remove(from);
        state.untouch(from);
        if let Some(parent) = to.parent() {
            state.touch_only(parent);
        }
        if let Some(mtime) = mtime {
            state.mtimes.insert(to.to_owned(), mtime);
        }
        Ok(())
    }

    fn remove_file(&self, path: &Path) -> Result<(), FsError> {
        let mut state = self.state();
        state.fail(MemOp::RemoveFile, path)?;
        match state.node(path)? {
            MemNode::Dir { .. } => Err(FsError::at(FsErrorKind::IsADirectory, path)),
            MemNode::File { .. } => {
                state.nodes.remove(path);
                state.untouch(path);
                Ok(())
            }
        }
    }

    fn sync_dir(&self, path: &Path) -> Result<(), FsError> {
        let state = self.state();
        state.fail(MemOp::SyncDir, path)?;
        state.node(path).map(|_| ())
    }

    fn home_dir(&self) -> Option<PathBuf> {
        self.state().home.clone()
    }

    fn current_dir(&self) -> Option<PathBuf> {
        self.state().cwd.clone()
    }

    fn now_ns(&self) -> i64 {
        self.state().clock
    }
}

#[cfg(test)]
mod tests {
    // spec: core/files#R75
    #[test]
    fn a_long_names_temporary_name_fits_the_name_limit() {
        assert_eq!(
            super::temp_name("notes.txt", 7, 3),
            ".notes.txt.edom-7-3.tmp"
        );
        let long = "\u{e9}".repeat(127);
        let other = format!("{}x", "\u{e9}".repeat(126));
        for name in [&long, &other] {
            assert!(name.len() <= 255);
            let temp = super::temp_name(name, u32::MAX, u64::MAX);
            assert!(temp.len() <= 255, "{} bytes", temp.len());
            assert!(temp.ends_with(&format!(".edom-{}-{}.tmp", u32::MAX, u64::MAX)));
        }
        assert_ne!(
            super::temp_name(&long, 1, 1),
            super::temp_name(&other, 1, 1)
        );
    }

    use super::*;

    // spec: core/files#R88
    #[test]
    fn a_save_keeps_hard_links_and_extended_attributes() {
        let dir = std::env::temp_dir().join(format!("edom-core-keep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let files = FileAccess::system();
        // Two names of one file: the save is seen through both.
        let file = dir.join("notes.txt");
        let other = dir.join("also-notes.txt");
        std::fs::write(&file, "old\n").unwrap();
        std::fs::hard_link(&file, &other).unwrap();
        files.write_atomic(&file, b"new\n").unwrap();
        assert_eq!(std::fs::read_to_string(&other).unwrap(), "new\n");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "new\n");
        let left: Vec<_> = std::fs::read_dir(&dir).unwrap().collect();
        assert_eq!(left.len(), 2, "the copy of the old content is gone");
        // A Finder tag (an extended attribute) is kept by a save that renames.
        #[cfg(target_os = "macos")]
        {
            let tagged = dir.join("tagged.txt");
            std::fs::write(&tagged, "old\n").unwrap();
            let set = std::process::Command::new("/usr/bin/xattr")
                .args(["-w", "org.edom.test", "kept"])
                .arg(&tagged)
                .status()
                .unwrap();
            assert!(set.success());
            files.write_atomic(&tagged, b"new\n").unwrap();
            assert_eq!(std::fs::read_to_string(&tagged).unwrap(), "new\n");
            assert!(edom_terminal::extended_attribute_names(&tagged)
                .unwrap()
                .contains(&"org.edom.test".to_owned()));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    // spec: core/files#R91
    #[test]
    fn the_copy_without_links_never_replaces_what_is_at_the_name() {
        let dir = std::env::temp_dir().join(format!("edom-core-excl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let temp = dir.join("temp");
        std::fs::write(&temp, "copy").unwrap();
        let to = dir.join("to");
        copy_exclusive(&temp, &to).unwrap();
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "copy");
        std::fs::write(&temp, "again").unwrap();
        assert!(copy_exclusive(&temp, &to).is_err());
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "copy");
        assert!(links_unsupported(&std::io::Error::from_raw_os_error(18)));
        assert!(!links_unsupported(&std::io::Error::from_raw_os_error(17)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // spec: core/files#R89
    #[test]
    fn a_copy_replaces_a_file_whose_name_is_near_the_limit() {
        let dir = std::env::temp_dir().join(format!("edom-core-longcopy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let from = dir.join("new.pdf");
        std::fs::write(&from, "new").unwrap();
        // 250 bytes: the file can exist, `.NAME.edom-PID-N.tmp` cannot.
        let name = format!("{}.pdf", "p".repeat(246));
        let target = dir.join(&name);
        std::fs::write(&target, "old").unwrap();
        FileAccess::system()
            .replace_with_copy(&from, &target)
            .unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A link planted at the name of one of edom's own files is replaced by the write, and
    /// what it pointed to is left as it was.
    // spec: core/session#R39
    #[test]
    fn a_link_at_a_private_files_name_is_replaced_not_followed() {
        let dir = std::env::temp_dir().join(format!("edom-core-plant-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let victim = dir.join("LaunchAgent.plist");
        std::fs::write(&victim, "the owner's").unwrap();
        let name = dir.join("session.sexp");
        std::os::unix::fs::symlink(&victim, &name).unwrap();
        FileAccess::system()
            .write_private_here(&name, b"(session)")
            .unwrap();
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "the owner's");
        assert!(!std::fs::symlink_metadata(&name)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(std::fs::read_to_string(&name).unwrap(), "(session)");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Links inside a tree are copied as links and removed as links: what they point to,
    /// outside the tree, is neither copied nor removed; a write that may not follow a link
    /// refuses one.
    // spec: security/broker#R54, security/broker#R55
    #[test]
    fn links_in_a_tree_are_copied_and_removed_as_links() {
        let dir = std::env::temp_dir().join(format!("edom-core-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let outside = dir.join("outside");
        let tree = dir.join("tree");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::create_dir_all(&tree).unwrap();
        std::fs::write(outside.join("keep"), "the owner's").unwrap();
        std::fs::write(tree.join("a"), "a").unwrap();
        std::os::unix::fs::symlink(&outside, tree.join("to-dir")).unwrap();
        std::os::unix::fs::symlink(outside.join("keep"), tree.join("to-file")).unwrap();
        let files = FileAccess::system();
        let copy = dir.join("copy");
        files.copy_tree(&tree, &copy).unwrap();
        for name in ["to-dir", "to-file"] {
            assert!(std::fs::symlink_metadata(copy.join(name))
                .unwrap()
                .file_type()
                .is_symlink());
        }
        assert_eq!(std::fs::read_to_string(copy.join("a")).unwrap(), "a");
        files.remove_tree(&copy).unwrap();
        files.remove_tree(&tree).unwrap();
        assert!(!tree.exists() && !copy.exists());
        assert_eq!(
            std::fs::read_to_string(outside.join("keep")).unwrap(),
            "the owner's"
        );
        // A write that may not follow a link replaces it, and what it led to stays.
        let link = dir.join("words");
        std::os::unix::fs::symlink(outside.join("keep"), &link).unwrap();
        files.write_atomic_here(&link, b"new").unwrap();
        assert!(!std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(std::fs::read_to_string(&link).unwrap(), "new");
        assert_eq!(
            std::fs::read_to_string(outside.join("keep")).unwrap(),
            "the owner's"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // spec: core/files#R1
    #[test]
    fn normalize_resolves_dots_without_leaving_the_root() {
        assert_eq!(normalize(Path::new("/a/./b/../c")), Path::new("/a/c"));
        assert_eq!(normalize(Path::new("/../../a")), Path::new("/a"));
        assert_eq!(normalize(Path::new("/a/b/")), Path::new("/a/b"));
        assert_eq!(normalize(Path::new("/")), Path::new("/"));
    }

    fn access(fs: &Arc<MemFs>) -> FileAccess {
        FileAccess::new(fs.clone())
    }

    // spec: core/session#R18
    #[test]
    fn kept_files_have_three_backups_made_once_a_run_an_hour_or_when_they_shrink() {
        let fs = Arc::new(MemFs::new());
        fs.add_dir("/support");
        let files = access(&fs);
        let path = Path::new("/support/session.sexp");
        // Nothing there: nothing to keep.
        files.write_private_kept(path, &[b'a'; 5000]).unwrap();
        assert!(fs.file(backup_path(path, 1)).is_none());
        // The first write over it this run keeps it.
        files.write_private_kept(path, &[b'b'; 5000]).unwrap();
        assert_eq!(fs.file(backup_path(path, 1)).unwrap(), vec![b'a'; 5000]);
        assert_eq!(fs.mode(backup_path(path, 1)), Some(0o600));
        // The next ones in the hour do not.
        files.write_private_kept(path, &[b'c'; 5000]).unwrap();
        assert_eq!(fs.file(backup_path(path, 1)).unwrap(), vec![b'a'; 5000]);
        // One that leaves less than half does, and the older backups move along.
        files.write_private_kept(path, &[b'd'; 100]).unwrap();
        assert_eq!(fs.file(backup_path(path, 1)).unwrap(), vec![b'c'; 5000]);
        assert_eq!(fs.file(backup_path(path, 2)).unwrap(), vec![b'a'; 5000]);
        // An hour on, the next write is kept too; the oldest of three goes.
        fs.advance(std::time::Duration::from_secs(3600));
        files.write_private_kept(path, &[b'e'; 100]).unwrap();
        fs.advance(std::time::Duration::from_secs(3600));
        files.write_private_kept(path, &[b'f'; 100]).unwrap();
        assert_eq!(fs.file(backup_path(path, 1)).unwrap(), vec![b'e'; 100]);
        assert_eq!(fs.file(backup_path(path, 2)).unwrap(), vec![b'd'; 100]);
        assert_eq!(fs.file(backup_path(path, 3)).unwrap(), vec![b'c'; 5000]);
        assert!(fs.file(backup_path(path, 4)).is_none());
        assert_eq!(fs.file(path).unwrap(), vec![b'f'; 100]);
    }

    // spec: core/session#R18
    #[test]
    fn backups_are_due_on_the_first_write_hourly_and_when_a_file_shrinks() {
        let hour = 3_600_000_000_000;
        assert!(backup_due(10, 10, true, Some(0)));
        assert!(backup_due(10, 10, false, None));
        assert!(!backup_due(10, 10, false, Some(hour - 1)));
        assert!(backup_due(10, 10, false, Some(hour)));
        assert!(backup_due(10_000, 4_999, false, Some(0)));
        assert!(!backup_due(10_000, 5_000, false, Some(0)));
        // Small files shrink without a backup.
        assert!(!backup_due(1_000, 1, false, Some(0)));
    }

    /// A FIFO put where a file was opens at once and is refused: it does not wait for a
    /// writer (M6, round-3 audit).
    // spec: core/files#R12
    #[cfg(unix)]
    #[test]
    fn a_fifo_is_refused_without_blocking() {
        let dir = std::env::temp_dir().join(format!("edom-core-fifo-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let fifo = dir.join("pipe");
        let _ = std::fs::remove_file(&fifo);
        let made = std::process::Command::new("mkfifo").arg(&fifo).status();
        if !made.is_ok_and(|status| status.success()) {
            eprintln!("SKIPPED a_fifo_is_refused_without_blocking: no mkfifo");
            return;
        }
        let (done, result) = std::sync::mpsc::channel();
        let path = fifo.clone();
        std::thread::spawn(move || {
            let _ = done.send(RealFs.read(&path, 1024).map(|_| ()).map_err(|e| e.kind));
        });
        let read = result
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("the read of a FIFO did not block");
        assert_eq!(read, Err(FsErrorKind::NotAFile));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A copy makes its name with `O_EXCL`: a link there (planted before or during the
    /// copy) is refused, never written through, and the copy keeps the source's mode.
    // spec: core/session#R40
    #[cfg(unix)]
    #[test]
    fn a_copy_never_writes_through_a_link_at_its_name() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("edom-core-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (from, to, victim) = (dir.join("a"), dir.join("a~"), dir.join("victim"));
        std::fs::write(&from, "new").unwrap();
        std::fs::set_permissions(&from, std::fs::Permissions::from_mode(0o640)).unwrap();
        std::fs::write(&victim, "kept").unwrap();
        std::os::unix::fs::symlink(&victim, &to).unwrap();
        let error = RealFs.copy_file(&from, &to).unwrap_err();
        assert_eq!(error.kind, FsErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "kept");
        std::fs::remove_file(&to).unwrap();
        RealFs.copy_file(&from, &to).unwrap();
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "new");
        let mode = std::fs::metadata(&to).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o640);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A copy keeps the source's extended attributes: a download's quarantine stays on a
    /// PDF copy the owner saves, made by `copy_file` or replacing a file
    /// (`replace_with_copy`).
    // spec: web/pdf#R100
    #[cfg(target_os = "macos")]
    #[test]
    fn a_copy_keeps_the_quarantine() {
        let dir = std::env::temp_dir().join(format!("edom-core-xattr-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let from = dir.join("paper.pdf");
        std::fs::write(&from, "%PDF-1.4").unwrap();
        let value = "0081;6740a1b2;edom;3F2504E0-4F89-41D3-9A0C-0305E82C3301";
        let set = std::process::Command::new("/usr/bin/xattr")
            .args(["-w", "com.apple.quarantine", value])
            .arg(&from)
            .status()
            .unwrap();
        assert!(set.success());
        let read = |path: &Path| {
            let out = std::process::Command::new("/usr/bin/xattr")
                .args(["-p", "com.apple.quarantine"])
                .arg(path)
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        };
        // macOS may stamp the copy's quarantine with a time and an agent of its own; what
        // Gatekeeper goes by, the flags and the download's UUID, stay.
        let quarantined = |text: String| {
            assert!(
                text.starts_with("0081;")
                    && text.ends_with(";3F2504E0-4F89-41D3-9A0C-0305E82C3301"),
                "{text:?}"
            );
        };
        let copy = dir.join("copy.pdf");
        RealFs.copy_file(&from, &copy).unwrap();
        quarantined(read(&copy));
        let replaced = dir.join("replaced.pdf");
        std::fs::write(&replaced, "old").unwrap();
        let files = FileAccess::new(std::sync::Arc::new(RealFs));
        files.replace_with_copy(&from, &replaced).unwrap();
        assert_eq!(std::fs::read_to_string(&replaced).unwrap(), "%PDF-1.4");
        quarantined(read(&replaced));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A private directory is made 0700 and only where nothing is: a name in use, a link
    /// to a directory included, is refused.
    // spec: packages/bookmark#R43
    #[cfg(unix)]
    #[test]
    fn a_private_directory_is_new_and_the_owners_alone() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("edom-core-pdir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let files = FileAccess::system();
        let made = dir.join("copy");
        files.create_private_dir(&made).unwrap();
        let mode = std::fs::metadata(&made).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        let again = files.create_private_dir(&made).unwrap_err();
        assert_eq!(again.kind, FsErrorKind::AlreadyExists);
        let link = dir.join("link");
        std::os::unix::fs::symlink(&made, &link).unwrap();
        let through = files.create_private_dir(&link).unwrap_err();
        assert_eq!(through.kind, FsErrorKind::AlreadyExists);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `write_atomic_here` replaces a link at its name instead of writing what it points
    /// to; a plain file keeps its mode.
    // spec: packages/vc#R51
    #[cfg(unix)]
    #[test]
    fn writing_here_replaces_a_link_and_never_writes_through_it() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("edom-core-here-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (name, victim) = (dir.join("git-rebase-todo"), dir.join("victim"));
        std::fs::write(&victim, "kept").unwrap();
        std::os::unix::fs::symlink(&victim, &name).unwrap();
        let files = FileAccess::system();
        files.write_atomic_here(&name, b"pick 1").unwrap();
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "kept");
        assert!(!files.is_symlink(&name));
        assert_eq!(std::fs::read_to_string(&name).unwrap(), "pick 1");
        std::fs::set_permissions(&name, std::fs::Permissions::from_mode(0o640)).unwrap();
        files.write_atomic_here(&name, b"pick 2").unwrap();
        let mode = std::fs::metadata(&name).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o640);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A directory listed by name keeps its first names, whatever order the file system
    /// gives them in, and says there were more (what dired truncates to).
    // spec: packages/dired#R7, packages/dired#R27
    #[test]
    fn the_first_entries_by_name_are_kept_and_more_is_said() {
        let dir = std::env::temp_dir().join(format!("edom-core-first-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("b-dir")).unwrap();
        for name in ["e", "a", "d", "c"] {
            std::fs::write(dir.join(name), "").unwrap();
        }
        let (entries, more) = RealFs.read_dir_first_by_name(&dir, 3).unwrap();
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["a", "b-dir", "c"]);
        assert!(more);
        assert!(entries[1].is_dir && !entries[0].is_dir);
        let (entries, more) = RealFs.read_dir_first_by_name(&dir, 5).unwrap();
        assert_eq!(entries.len(), 5);
        assert!(!more);
        let (entries, more) = RealFs.read_dir_first_by_name(&dir, 0).unwrap();
        assert!(entries.is_empty() && more);
        let _ = std::fs::remove_dir_all(&dir);
        // The trait's default, which MemFs uses, agrees.
        let fs = MemFs::new();
        for name in ["/m/e", "/m/a", "/m/c"] {
            fs.add_file(name, "");
        }
        let (entries, more) = fs.read_dir_first_by_name(Path::new("/m"), 2).unwrap();
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["a", "c"]);
        assert!(more);
    }

    // spec: core/session#R11, core/session#R12, core/session#R13, core/session#R14
    // spec: core/session#R15
    #[test]
    fn a_broken_file_is_moved_aside() {
        let fs = Arc::new(MemFs::new());
        fs.add_file("/support/session.sexp", "(not a session");
        let aside = move_aside_broken(&*fs, Path::new("/support/session.sexp")).unwrap();
        assert!(aside
            .to_string_lossy()
            .starts_with("/support/session.sexp.broken-"));
        assert!(fs.file("/support/session.sexp").is_none());
        assert_eq!(fs.file(&aside).unwrap(), b"(not a session");
    }

    // spec: core/session#R41
    #[test]
    fn two_files_moved_aside_in_one_second_keep_both() {
        let fs = Arc::new(MemFs::new());
        fs.add_file("/support/session.sexp", "first");
        let one = move_aside_broken(&*fs, Path::new("/support/session.sexp")).unwrap();
        fs.add_file("/support/session.sexp", "second");
        let two = move_aside_broken(&*fs, Path::new("/support/session.sexp")).unwrap();
        assert_ne!(one, two);
        assert!(two.to_string_lossy().ends_with("-2"), "{two:?}");
        assert_eq!(fs.file(&one).unwrap(), b"first");
        assert_eq!(fs.file(&two).unwrap(), b"second");
    }

    // spec: core/files#R13
    #[test]
    fn an_atomic_write_replaces_the_file_and_keeps_its_mode() {
        let fs = Arc::new(MemFs::new());
        fs.add_file("/d/a.txt", "old");
        fs.set_mode("/d/a.txt", 0o600);
        access(&fs)
            .write_atomic(Path::new("/d/a.txt"), b"new")
            .unwrap();
        assert_eq!(fs.file("/d/a.txt").unwrap(), b"new");
        assert_eq!(fs.mode("/d/a.txt"), Some(0o600));
        assert_eq!(fs.files(), [PathBuf::from("/d/a.txt")]);

        access(&fs)
            .write_atomic(Path::new("/d/b.txt"), b"made")
            .unwrap();
        assert_eq!(fs.file("/d/b.txt").unwrap(), b"made");
        assert_eq!(fs.mode("/d/b.txt"), Some(0o644));
    }

    // spec: core/files#R13
    #[test]
    fn a_failed_atomic_write_leaves_the_target_and_no_temporary_file() {
        let fs = Arc::new(MemFs::new());
        fs.add_file("/d/a.txt", "old");
        let only_target = [PathBuf::from("/d/a.txt")];

        // The rename fails after the temporary file was written.
        fs.fail(MemOp::Rename, FsErrorKind::PermissionDenied);
        let error = access(&fs)
            .write_atomic(Path::new("/d/a.txt"), b"new")
            .unwrap_err();
        assert_eq!(error.kind, FsErrorKind::PermissionDenied);
        assert_eq!(fs.file("/d/a.txt").unwrap(), b"old");
        assert_eq!(fs.files(), only_target);
        fs.clear_failures();

        // The write fails half way.
        fs.fail_after_partial_write();
        let error = access(&fs)
            .write_atomic(Path::new("/d/a.txt"), b"newer")
            .unwrap_err();
        assert_eq!(error.kind, FsErrorKind::Other);
        assert_eq!(fs.file("/d/a.txt").unwrap(), b"old");
        assert_eq!(fs.files(), only_target);
        fs.clear_failures();

        // The directory does not take new files.
        fs.set_mode("/d", 0o555);
        let error = access(&fs)
            .write_atomic(Path::new("/d/a.txt"), b"new")
            .unwrap_err();
        assert_eq!(error.kind, FsErrorKind::PermissionDenied);
        assert_eq!(fs.files(), only_target);

        // No such directory.
        let error = access(&fs)
            .write_atomic(Path::new("/none/a.txt"), b"new")
            .unwrap_err();
        assert_eq!(error.kind, FsErrorKind::NotFound);
    }

    // spec: core/files#R13
    #[test]
    fn a_directory_that_cannot_be_flushed_does_not_fail_the_write() {
        let fs = Arc::new(MemFs::new());
        fs.add_dir("/d");
        fs.fail(MemOp::SyncDir, FsErrorKind::Other);
        access(&fs)
            .write_atomic(Path::new("/d/a.txt"), b"x")
            .unwrap();
        assert_eq!(fs.file("/d/a.txt").unwrap(), b"x");
    }

    #[test]
    fn mem_fs_checks_kinds_and_permissions() {
        let fs = MemFs::new();
        fs.add_file("/d/a.txt", "abc");
        fs.add_dir("/d/sub");
        assert_eq!(fs.metadata(Path::new("/d/a.txt")).unwrap().len, 3);
        assert_eq!(fs.metadata(Path::new("/d")).unwrap().kind, FileKind::Dir);
        assert_eq!(
            fs.read(Path::new("/d"), 10).unwrap_err().kind,
            FsErrorKind::IsADirectory
        );
        assert_eq!(
            fs.read(Path::new("/d/a.txt"), 2).unwrap_err().kind,
            FsErrorKind::TooLarge
        );
        assert_eq!(
            fs.read(Path::new("/d/none"), 10).unwrap_err().kind,
            FsErrorKind::NotFound
        );
        fs.set_mode("/d/a.txt", 0o000);
        assert_eq!(
            fs.read(Path::new("/d/a.txt"), 10).unwrap_err().kind,
            FsErrorKind::PermissionDenied
        );
        let mut names: Vec<_> = fs
            .read_dir(Path::new("/d"), 10)
            .unwrap()
            .into_iter()
            .map(|e| (e.name, e.is_dir))
            .collect();
        names.sort();
        assert_eq!(
            names,
            [("a.txt".to_owned(), false), ("sub".to_owned(), true)]
        );
        assert_eq!(fs.read_dir(Path::new("/d"), 1).unwrap().len(), 1);
        assert_eq!(
            fs.read_dir(Path::new("/d/a.txt"), 10).unwrap_err().kind,
            FsErrorKind::NotADirectory
        );
    }
}
