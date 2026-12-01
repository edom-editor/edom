//! Handles on directories (spec/security/broker.md#R80, principals P8): a directory
//! granted to a principal is opened once, and every access below it is made relative to
//! what was opened, name by name, never following a symbolic link. A path checked against
//! the grant is then the path used, whatever is swapped in under it meanwhile (principals
//! D6, D38, R32, R67), and nothing outside the directory is reached through a name inside
//! it.
//!
//! On the operating system's file system ([`super::RealFs`]) a handle holds the
//! directory's descriptor ([`edom_terminal::dirfd::DirFd`]); on another (the in-memory one
//! of tests) it holds the directory's path and refuses a link at any name on the way, which
//! such a file system cannot swap behind the check.

use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use super::{DirEntry, FileAccess, FsError, FsErrorKind};

/// A path below a handle: its names, none of them `.`, `..` or empty. The empty one is the
/// handle's directory itself.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RelPath(Vec<OsString>);

impl RelPath {
    /// `path`, which must be relative and name no `..`.
    pub fn new(path: &Path) -> Result<RelPath, FsError> {
        let mut names = Vec::new();
        for component in path.components() {
            match component {
                Component::Normal(name) => names.push(name.to_owned()),
                Component::CurDir => {}
                _ => {
                    return Err(FsError::new(
                        FsErrorKind::PermissionDenied,
                        format!("{} leaves its directory", path.display()),
                    ))
                }
            }
        }
        Ok(RelPath(names))
    }

    /// Whether it is the handle's directory itself.
    pub fn is_root(&self) -> bool {
        self.0.is_empty()
    }

    /// As a relative path.
    pub fn to_path(&self) -> PathBuf {
        self.0.iter().collect()
    }

    fn split_last(&self) -> Option<(&[OsString], &OsStr)> {
        self.0
            .split_last()
            .map(|(last, rest)| (rest, last.as_os_str()))
    }
}

/// A directory opened once, and the accesses made below it. Cheap to clone: every copy is
/// the one opened directory.
#[derive(Clone)]
pub struct DirHandle {
    root: PathBuf,
    inner: Arc<Inner>,
    /// Set when the grant that holds it is taken back: every copy then refuses, the
    /// copies a job took before included (spec/security/broker.md#R87).
    closed: Arc<std::sync::atomic::AtomicBool>,
}

enum Inner {
    #[cfg(unix)]
    Fd(edom_terminal::dirfd::DirFd),
    Path(FileAccess),
}

impl std::fmt::Debug for DirHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let how = match &*self.inner {
            #[cfg(unix)]
            Inner::Fd(_) => "descriptor",
            Inner::Path(_) => "path",
        };
        f.debug_struct("DirHandle")
            .field("root", &self.root)
            .field("by", &how)
            .finish()
    }
}

fn link_error(path: &Path) -> FsError {
    FsError::new(
        FsErrorKind::NotAFile,
        format!(
            "{} is a symbolic link, which is not followed below a granted directory",
            path.display()
        ),
    )
}

impl FileAccess {
    /// Open the directory at `path` once, links in `path` itself resolved, as a handle
    /// every later access below it is made through (spec/security/broker.md#R80).
    pub fn open_dir_handle(&self, path: &Path) -> Result<DirHandle, FsError> {
        self.check(super::Access::List, path)?;
        let root = self.fs.canonicalize(path)?;
        #[cfg(unix)]
        if self.fs.has_descriptors() {
            let fd =
                edom_terminal::dirfd::DirFd::open(&root).map_err(|e| FsError::io(&e, &root))?;
            return Ok(DirHandle {
                root,
                inner: Arc::new(Inner::Fd(fd)),
                closed: Arc::default(),
            });
        }
        Ok(DirHandle {
            root,
            inner: Arc::new(Inner::Path(self.clone())),
            closed: Arc::default(),
        })
    }
}

#[cfg(unix)]
use edom_terminal::dirfd::{DirFd, EntryKind};

impl DirHandle {
    /// The directory it was opened at, links resolved: what grants compare.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Whether `other` is the same opened directory.
    pub fn same(&self, other: &DirHandle) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    /// The path `rel` names, for messages.
    pub fn shown(&self, rel: &RelPath) -> PathBuf {
        self.root.join(rel.to_path())
    }

    /// Stop every copy of this handle working: its grant was taken back (R87).
    pub fn close(&self) {
        self.closed.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Refuse an access through a handle whose grant was taken back.
    fn open_still(&self) -> Result<(), FsError> {
        match self.closed.load(std::sync::atomic::Ordering::SeqCst) {
            true => Err(FsError::new(
                FsErrorKind::PermissionDenied,
                format!("{}: its grant was taken back", self.root.display()),
            )),
            false => Ok(()),
        }
    }

    #[cfg(unix)]
    fn fd_error(&self, error: &std::io::Error, at: &Path) -> FsError {
        if edom_terminal::dirfd::is_link_error(error) {
            return link_error(at);
        }
        FsError::io(error, at)
    }

    /// The directory `names` below the handle's, each opened without following a link.
    #[cfg(unix)]
    fn walk(&self, fd: &DirFd, names: &[OsString]) -> Result<DirFd, FsError> {
        let mut at = self.root.clone();
        let mut dir = fd.duplicate().map_err(|e| FsError::io(&e, &at))?;
        for name in names {
            at.push(name);
            dir = match dir.open_dir(name) {
                Ok(next) => next,
                Err(error) => {
                    // ENOTDIR for a link to a directory on some systems.
                    if matches!(dir.stat(name), Ok((EntryKind::Link, _))) {
                        return Err(link_error(&at));
                    }
                    return Err(self.fd_error(&error, &at));
                }
            };
        }
        Ok(dir)
    }

    /// The directory holding `rel`'s last name, and that name.
    #[cfg(unix)]
    fn parent<'r>(&self, fd: &DirFd, rel: &'r RelPath) -> Result<(DirFd, &'r OsStr), FsError> {
        let Some((names, last)) = rel.split_last() else {
            return Err(FsError::at(FsErrorKind::IsADirectory, &self.root));
        };
        Ok((self.walk(fd, names)?, last))
    }

    /// The path `rel` names below a handle that holds a path, a link at any name on the
    /// way, or at the name itself unless `last_may_link`, refused.
    fn path_of(
        &self,
        files: &FileAccess,
        rel: &RelPath,
        last_may_link: bool,
    ) -> Result<PathBuf, FsError> {
        let mut at = self.root.clone();
        let count = rel.0.len();
        for (i, name) in rel.0.iter().enumerate() {
            at.push(name);
            if (i + 1 < count || !last_may_link) && files.is_symlink(&at) {
                return Err(link_error(&at));
            }
        }
        Ok(at)
    }

    /// The whole content of the regular file `rel`, at most `max_len` bytes
    /// ([`FsErrorKind::TooLarge`] past it).
    pub fn read(&self, rel: &RelPath, max_len: u64) -> Result<Vec<u8>, FsError> {
        self.open_still()?;
        let shown = self.shown(rel);
        match &*self.inner {
            #[cfg(unix)]
            Inner::Fd(fd) => {
                let (dir, name) = self.parent(fd, rel)?;
                let file = dir.open_read(name).map_err(|e| self.fd_error(&e, &shown))?;
                super::read_opened(file, &shown, max_len)
            }
            Inner::Path(files) => files.read_no_follow(&self.path_of(files, rel, false)?, max_len),
        }
    }

    /// Replace the content of `rel` with `bytes`, or make it: through a temporary file
    /// beside it and a rename, so a link at the name is replaced and never written through.
    /// An existing file keeps its permission bits.
    pub fn write(&self, rel: &RelPath, bytes: &[u8]) -> Result<(), FsError> {
        self.open_still()?;
        let shown = self.shown(rel);
        match &*self.inner {
            #[cfg(unix)]
            Inner::Fd(fd) => {
                use std::os::unix::fs::PermissionsExt;
                let (dir, name) = self.parent(fd, rel)?;
                let mode = match dir.stat(name) {
                    Ok((EntryKind::File, mode)) => Some(mode),
                    Ok((EntryKind::Dir, _)) => {
                        return Err(FsError::at(FsErrorKind::IsADirectory, &shown))
                    }
                    _ => None,
                };
                let temp = temp_beside(name);
                let mut file = dir
                    .create_new(&temp, 0o666)
                    .map_err(|e| self.fd_error(&e, &shown))?;
                let written = (|| {
                    if let Some(mode) = mode {
                        file.set_permissions(std::fs::Permissions::from_mode(mode))?;
                    }
                    file.write_all(bytes)?;
                    file.sync_all()?;
                    dir.rename(&temp, &dir, name, true)
                })();
                if let Err(error) = written {
                    let _ = dir.remove_file(&temp);
                    return Err(self.fd_error(&error, &shown));
                }
                let _ = dir.sync();
                Ok(())
            }
            Inner::Path(files) => files.write_atomic_here(&self.path_of(files, rel, true)?, bytes),
        }
    }

    /// The names in the directory `rel`, at most `max`.
    pub fn list(&self, rel: &RelPath, max: usize) -> Result<Vec<DirEntry>, FsError> {
        self.open_still()?;
        let shown = self.shown(rel);
        match &*self.inner {
            #[cfg(unix)]
            Inner::Fd(fd) => {
                let dir = self.walk(fd, &rel.0)?;
                let names = dir.list(max).map_err(|e| self.fd_error(&e, &shown))?;
                crate::work::count(|w| w.dir_entries_listed += names.len() as u64);
                Ok(names
                    .into_iter()
                    .map(|(name, is_dir)| DirEntry { name, is_dir })
                    .collect())
            }
            Inner::Path(files) => files.list(&self.path_of(files, rel, false)?, max),
        }
    }

    /// Whether anything is at `rel`, a link included.
    pub fn exists(&self, rel: &RelPath) -> bool {
        if self.open_still().is_err() {
            return false;
        }
        match &*self.inner {
            #[cfg(unix)]
            Inner::Fd(fd) => match rel.split_last() {
                None => true,
                Some((names, last)) => self.walk(fd, names).is_ok_and(|dir| dir.stat(last).is_ok()),
            },
            Inner::Path(files) => self
                .path_of(files, rel, true)
                .is_ok_and(|path| files.link_metadata(&path).is_ok()),
        }
    }

    /// Remove the name `rel`: a link itself, never what it points to; not a directory.
    pub fn remove_file(&self, rel: &RelPath) -> Result<(), FsError> {
        self.open_still()?;
        let shown = self.shown(rel);
        match &*self.inner {
            #[cfg(unix)]
            Inner::Fd(fd) => {
                let (dir, name) = self.parent(fd, rel)?;
                if matches!(dir.stat(name), Ok((EntryKind::Dir, _))) {
                    return Err(FsError::at(FsErrorKind::IsADirectory, &shown));
                }
                dir.remove_file(name).map_err(|e| FsError::io(&e, &shown))
            }
            Inner::Path(files) => files.remove_file(&self.path_of(files, rel, true)?),
        }
    }

    /// Make the directory `rel`, and with `parents` the directories above it that are
    /// missing.
    pub fn create_dir(&self, rel: &RelPath, parents: bool) -> Result<(), FsError> {
        self.open_still()?;
        let shown = self.shown(rel);
        match &*self.inner {
            #[cfg(unix)]
            Inner::Fd(fd) => {
                if !parents {
                    let (dir, name) = self.parent(fd, rel)?;
                    return dir.create_dir(name).map_err(|e| FsError::io(&e, &shown));
                }
                let mut at = self.root.clone();
                let mut dir = fd.duplicate().map_err(|e| FsError::io(&e, &at))?;
                for name in &rel.0 {
                    at.push(name);
                    if let Err(error) = dir.create_dir(name) {
                        if error.kind() != std::io::ErrorKind::AlreadyExists {
                            return Err(FsError::io(&error, &at));
                        }
                    }
                    dir = match dir.open_dir(name) {
                        Ok(next) => next,
                        Err(error) => {
                            if matches!(dir.stat(name), Ok((EntryKind::Link, _))) {
                                return Err(link_error(&at));
                            }
                            return Err(self.fd_error(&error, &at));
                        }
                    };
                }
                Ok(())
            }
            Inner::Path(files) => {
                let path = self.path_of(files, rel, false)?;
                match parents {
                    true => files.create_dir_all(&path),
                    false => files.create_dir(&path),
                }
            }
        }
    }

    /// Remove the empty directory `rel`.
    pub fn remove_dir(&self, rel: &RelPath) -> Result<(), FsError> {
        self.open_still()?;
        let shown = self.shown(rel);
        match &*self.inner {
            #[cfg(unix)]
            Inner::Fd(fd) => {
                let (dir, name) = self.parent(fd, rel)?;
                dir.remove_dir(name).map_err(|e| FsError::io(&e, &shown))
            }
            Inner::Path(files) => files.remove_dir(&self.path_of(files, rel, true)?),
        }
    }

    /// Rename `rel` to `to_rel` below `to`, replacing what is there only when `replace`.
    pub fn rename(
        &self,
        rel: &RelPath,
        to: &DirHandle,
        to_rel: &RelPath,
        replace: bool,
    ) -> Result<(), FsError> {
        self.open_still()?;
        to.open_still()?;
        let shown = self.shown(rel);
        match (&*self.inner, &*to.inner) {
            #[cfg(unix)]
            (Inner::Fd(fd), Inner::Fd(to_fd)) => {
                let (dir, name) = self.parent(fd, rel)?;
                let (to_dir, to_name) = to.parent(to_fd, to_rel)?;
                dir.rename(name, &to_dir, to_name, replace)
                    .map_err(|e| FsError::io(&e, &shown))
            }
            (Inner::Path(files), Inner::Path(_)) => {
                let from = self.path_of(files, rel, true)?;
                let target = to.path_of(files, to_rel, true)?;
                if !replace && files.link_metadata(&target).is_ok() {
                    return Err(FsError::at(FsErrorKind::AlreadyExists, &target));
                }
                files.rename(&from, &target)
            }
            #[cfg(unix)]
            _ => Err(FsError::new(
                FsErrorKind::Other,
                format!("{}: not on the same file system", shown.display()),
            )),
        }
    }

    /// Copy the regular file `rel` to `to_rel` below `to`, with its permission bits,
    /// replacing what is there only when `replace`.
    pub fn copy(
        &self,
        rel: &RelPath,
        to: &DirHandle,
        to_rel: &RelPath,
        replace: bool,
    ) -> Result<(), FsError> {
        self.open_still()?;
        to.open_still()?;
        let shown = self.shown(rel);
        let to_shown = to.shown(to_rel);
        match (&*self.inner, &*to.inner) {
            #[cfg(unix)]
            (Inner::Fd(fd), Inner::Fd(to_fd)) => {
                use std::os::unix::fs::PermissionsExt;
                let (dir, name) = self.parent(fd, rel)?;
                let mut source = dir.open_read(name).map_err(|e| self.fd_error(&e, &shown))?;
                let metadata = source.metadata().map_err(|e| FsError::io(&e, &shown))?;
                if !metadata.is_file() {
                    return Err(FsError::at(FsErrorKind::NotAFile, &shown));
                }
                let mode = metadata.permissions().mode() & 0o7777;
                let (to_dir, to_name) = to.parent(to_fd, to_rel)?;
                let made: OsString = match replace {
                    true => temp_beside(to_name),
                    false => to_name.to_owned(),
                };
                let mut target = to_dir
                    .create_new(&made, mode)
                    .map_err(|e| to.fd_error(&e, &to_shown))?;
                let copied = (|| {
                    target.set_permissions(std::fs::Permissions::from_mode(mode))?;
                    std::io::copy(&mut (&mut source).take(u64::MAX), &mut target)?;
                    target.sync_all()?;
                    if replace {
                        to_dir.rename(&made, &to_dir, to_name, true)?;
                    }
                    Ok::<(), std::io::Error>(())
                })();
                if let Err(error) = copied {
                    let _ = to_dir.remove_file(&made);
                    return Err(FsError::io(&error, &to_shown));
                }
                let _ = to_dir.sync();
                Ok(())
            }
            (Inner::Path(files), Inner::Path(_)) => {
                let from = self.path_of(files, rel, false)?;
                let target = to.path_of(files, to_rel, true)?;
                let there = files.link_metadata(&target).is_ok();
                if there && !replace {
                    return Err(FsError::at(FsErrorKind::AlreadyExists, &target));
                }
                match there {
                    true => files.replace_with_copy(&from, &target),
                    false => files.copy_keeping_attributes(&from, &target),
                }
            }
            #[cfg(unix)]
            _ => Err(FsError::new(
                FsErrorKind::Other,
                format!("{}: not on the same file system", shown.display()),
            )),
        }
    }
}

/// A temporary name beside `name` for a write through a rename.
fn temp_beside(name: &OsStr) -> OsString {
    let n = super::TEMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    OsString::from(super::temp_name(
        &name.to_string_lossy(),
        std::process::id(),
        n,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("edom-handle-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    fn rel(path: &str) -> RelPath {
        RelPath::new(Path::new(path)).unwrap()
    }

    #[test]
    fn a_path_below_a_handle_names_no_parent() {
        assert!(RelPath::new(Path::new("a/../b")).is_err());
        assert!(RelPath::new(Path::new("/etc")).is_err());
        assert_eq!(rel("./a/b").to_path(), PathBuf::from("a/b"));
        assert!(rel("").is_root());
    }

    /// The directory is the one opened, whatever is renamed into its name later, and
    /// nothing below it is reached through a link (spec/security/broker.md#R80).
    // spec: security/broker#R80
    #[test]
    fn a_handle_reaches_only_below_the_directory_it_opened() {
        let dir = temp("below");
        let outside = temp("below-out");
        std::fs::write(outside.join("secret"), "secret").unwrap();
        std::fs::create_dir(dir.join("granted")).unwrap();
        std::fs::write(dir.join("granted/f"), "mine").unwrap();
        std::os::unix::fs::symlink(outside.join("secret"), dir.join("granted/l")).unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("granted/d")).unwrap();
        let files = FileAccess::system();
        let handle = files.open_dir_handle(&dir.join("granted")).unwrap();
        assert_eq!(handle.read(&rel("f"), 100).unwrap(), b"mine");
        let error = handle.read(&rel("l"), 100).unwrap_err();
        assert!(error.message.contains("link"), "{error}");
        let error = handle.read(&rel("d/secret"), 100).unwrap_err();
        assert!(error.message.contains("link"), "{error}");
        assert!(handle.write(&rel("d/new"), b"x").is_err());
        assert!(!outside.join("new").exists());
        // A write at a link's name replaces the link, not the file it named.
        handle.write(&rel("l"), b"over").unwrap();
        assert_eq!(
            std::fs::read_to_string(outside.join("secret")).unwrap(),
            "secret"
        );
        // The directory moved away and another put at its name: the handle is still on
        // the one it opened.
        std::fs::rename(dir.join("granted"), dir.join("moved")).unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("granted")).unwrap();
        assert_eq!(handle.read(&rel("f"), 100).unwrap(), b"mine");
        assert!(handle.read(&rel("secret"), 100).is_err());
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&outside);
    }

    // spec: security/broker#R80
    #[test]
    fn a_handle_makes_lists_renames_copies_and_removes() {
        let dir = temp("ops");
        let files = FileAccess::system();
        let handle = files.open_dir_handle(&dir).unwrap();
        handle.create_dir(&rel("a/b/c"), true).unwrap();
        assert!(dir.join("a/b/c").is_dir());
        handle.write(&rel("a/one"), b"one").unwrap();
        handle.write(&rel("a/two"), b"two").unwrap();
        assert_eq!(
            handle
                .rename(&rel("a/one"), &handle, &rel("a/two"), false)
                .unwrap_err()
                .kind,
            FsErrorKind::AlreadyExists
        );
        handle
            .copy(&rel("a/one"), &handle, &rel("a/three"), false)
            .unwrap();
        handle
            .copy(&rel("a/one"), &handle, &rel("a/two"), true)
            .unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("a/two")).unwrap(), "one");
        handle
            .rename(&rel("a/three"), &handle, &rel("a/b/four"), false)
            .unwrap();
        let mut names: Vec<String> = handle
            .list(&rel("a"), 10)
            .unwrap()
            .into_iter()
            .map(|e| e.name)
            .collect();
        names.sort();
        assert_eq!(names, ["b", "one", "two"]);
        assert!(handle.exists(&rel("a/b/four")));
        handle.remove_file(&rel("a/b/four")).unwrap();
        handle.remove_dir(&rel("a/b/c")).unwrap();
        assert!(handle.remove_file(&rel("a/b")).is_err());
        assert!(!handle.exists(&rel("a/b/c")));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
