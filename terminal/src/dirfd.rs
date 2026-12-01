//! A directory held open by its descriptor, and the file operations made relative to it
//! without following a symbolic link at any name (spec/security/broker.md#R80): what the
//! core's handles on granted directories are built on (`core/src/fs/handle.rs`). A name is
//! one path component; the caller walks a path name by name with [`DirFd::open_dir`].
//!
//! Every open here is `O_NOFOLLOW` and `O_CLOEXEC`: a link at the name fails with `ELOOP`
//! rather than being followed, so a name checked under the directory is the name used,
//! whatever was swapped in since.

use std::ffi::OsStr;
use std::io;
use std::os::fd::{AsFd, OwnedFd};

use rustix::fs::{AtFlags, FileType, Mode, OFlags};

/// What [`DirFd::stat`] says of a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Dir,
    Link,
    /// A device, a socket, a FIFO.
    Other,
}

/// A directory, opened once, that the operations below are made relative to.
#[derive(Debug)]
pub struct DirFd {
    fd: OwnedFd,
}

/// Whether `error` is what an `O_NOFOLLOW` open of a symbolic link fails with.
pub fn is_link_error(error: &io::Error) -> bool {
    error.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error())
}

fn one_name(name: &OsStr) -> io::Result<&OsStr> {
    let bytes = name.as_encoded_bytes();
    if bytes.is_empty() || bytes == b"." || bytes == b".." || bytes.contains(&b'/') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not one file name",
        ));
    }
    Ok(name)
}

impl DirFd {
    /// Open the directory at `path`, an absolute path with its links resolved, name by name
    /// from the root, following no link on the way or at the end: a link swapped in above
    /// the directory after its path was resolved is refused, not followed
    /// (spec/security/broker.md#R88).
    pub fn open(path: &std::path::Path) -> io::Result<DirFd> {
        if !path.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not an absolute path",
            ));
        }
        let mut dir = DirFd {
            fd: rustix::fs::openat(
                rustix::fs::CWD,
                "/",
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
            )?,
        };
        for part in path.components() {
            match part {
                std::path::Component::RootDir => {}
                std::path::Component::Normal(name) => dir = dir.open_dir(name)?,
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "a path with . or .. in it",
                    ))
                }
            }
        }
        Ok(dir)
    }

    /// The same directory, on a descriptor of its own.
    pub fn duplicate(&self) -> io::Result<DirFd> {
        let fd = rustix::fs::openat(
            &self.fd,
            ".",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        Ok(DirFd { fd })
    }

    /// The directory `name` in this one, not followed if it is a link.
    pub fn open_dir(&self, name: &OsStr) -> io::Result<DirFd> {
        let fd = rustix::fs::openat(
            &self.fd,
            one_name(name)?,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        Ok(DirFd { fd })
    }

    /// The file `name` opened for reading, not followed if it is a link, without waiting
    /// (a FIFO opens at once). The caller looks at what it opened.
    pub fn open_read(&self, name: &OsStr) -> io::Result<std::fs::File> {
        let fd = rustix::fs::openat(
            &self.fd,
            one_name(name)?,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY,
            Mode::empty(),
        )?;
        let file = std::fs::File::from(fd);
        let metadata = file.metadata()?;
        // A second name of a file is a way to it from elsewhere (a hard link made inside a
        // granted directory to a file outside it): not read (R88).
        if metadata.is_file() && std::os::unix::fs::MetadataExt::nlink(&metadata) > 1 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the file has more than one name (a hard link), and is not read through one",
            ));
        }
        if metadata.is_file() {
            let flags = rustix::fs::fcntl_getfl(&file)?;
            rustix::fs::fcntl_setfl(&file, flags.difference(OFlags::NONBLOCK))?;
        }
        Ok(file)
    }

    /// Make the file `name`, which must not exist (a link there included), for writing,
    /// with permission bits `mode` under the umask.
    pub fn create_new(&self, name: &OsStr, mode: u32) -> io::Result<std::fs::File> {
        let fd = rustix::fs::openat(
            &self.fd,
            one_name(name)?,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_bits_truncate(mode as _),
        )?;
        Ok(std::fs::File::from(fd))
    }

    /// What is at `name`, a link not followed, and its permission bits.
    pub fn stat(&self, name: &OsStr) -> io::Result<(EntryKind, u32)> {
        let stat = rustix::fs::statat(&self.fd, one_name(name)?, AtFlags::SYMLINK_NOFOLLOW)?;
        let kind = match FileType::from_raw_mode(stat.st_mode as _) {
            FileType::RegularFile => EntryKind::File,
            FileType::Directory => EntryKind::Dir,
            FileType::Symlink => EntryKind::Link,
            _ => EntryKind::Other,
        };
        Ok((kind, u32::from(stat.st_mode) & 0o7777))
    }

    /// Remove the name `name`: a link itself, never what it points to; not a directory.
    pub fn remove_file(&self, name: &OsStr) -> io::Result<()> {
        rustix::fs::unlinkat(&self.fd, one_name(name)?, AtFlags::empty())?;
        Ok(())
    }

    /// Remove the empty directory `name`.
    pub fn remove_dir(&self, name: &OsStr) -> io::Result<()> {
        rustix::fs::unlinkat(&self.fd, one_name(name)?, AtFlags::REMOVEDIR)?;
        Ok(())
    }

    /// Make the directory `name`.
    pub fn create_dir(&self, name: &OsStr) -> io::Result<()> {
        rustix::fs::mkdirat(&self.fd, one_name(name)?, Mode::from_bits_truncate(0o777))?;
        Ok(())
    }

    /// Rename `name` here to `to_name` in `to`, replacing what is there only when
    /// `replace` (a link there is replaced, never followed).
    pub fn rename(
        &self,
        name: &OsStr,
        to: &DirFd,
        to_name: &OsStr,
        replace: bool,
    ) -> io::Result<()> {
        let (name, to_name) = (one_name(name)?, one_name(to_name)?);
        if replace {
            rustix::fs::renameat(&self.fd, name, &to.fd, to_name)?;
        } else {
            rustix::fs::renameat_with(
                &self.fd,
                name,
                &to.fd,
                to_name,
                rustix::fs::RenameFlags::NOREPLACE,
            )?;
        }
        Ok(())
    }

    /// The names in this directory, without `.` and `..`, at most `max`, with whether each
    /// is a directory (a link is not). Names that are not UTF-8 are left out.
    pub fn list(&self, max: usize) -> io::Result<Vec<(String, bool)>> {
        let dir = rustix::fs::Dir::read_from(self.fd.as_fd())?;
        let mut out = Vec::new();
        for entry in dir {
            if out.len() >= max {
                break;
            }
            let entry = entry?;
            let Ok(name) = entry.file_name().to_str() else {
                continue;
            };
            if name == "." || name == ".." {
                continue;
            }
            out.push((name.to_owned(), entry.file_type() == FileType::Directory));
        }
        Ok(out)
    }

    /// Flush the directory's entries to stable storage.
    pub fn sync(&self) -> io::Result<()> {
        rustix::fs::fsync(&self.fd)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: security/broker#R80
    #[test]
    fn a_link_at_a_name_is_not_followed() {
        let dir = std::env::temp_dir().join(format!("edom-dirfd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("real")).unwrap();
        let dir = dir.canonicalize().unwrap();
        std::fs::write(dir.join("real/f"), "x").unwrap();
        std::os::unix::fs::symlink(dir.join("real"), dir.join("dirlink")).unwrap();
        std::os::unix::fs::symlink(dir.join("real/f"), dir.join("filelink")).unwrap();
        let fd = DirFd::open(&dir).unwrap();
        let error = fd.open_dir(OsStr::new("dirlink")).unwrap_err();
        assert!(
            is_link_error(&error) || error.raw_os_error() == Some(20),
            "{error}"
        );
        assert!(is_link_error(
            &fd.open_read(OsStr::new("filelink")).unwrap_err()
        ));
        assert_eq!(fd.stat(OsStr::new("filelink")).unwrap().0, EntryKind::Link);
        assert!(fd.open_dir(OsStr::new("..")).is_err());
        assert!(fd.open_read(OsStr::new("real/f")).is_err());
        let real = fd.open_dir(OsStr::new("real")).unwrap();
        assert!(real.open_read(OsStr::new("f")).is_ok());
        let mut names = fd.list(10).unwrap();
        names.sort();
        assert_eq!(
            names,
            vec![
                ("dirlink".to_owned(), false),
                ("filelink".to_owned(), false),
                ("real".to_owned(), true)
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A directory is opened name by name from the root, so a link on the way is not
    /// followed, and a file with more than one name is not read: a hard link inside a
    /// granted directory reaches a file outside it (spec/security/broker.md#R88, D46).
    // spec: security/broker#R88
    #[test]
    fn no_link_on_the_way_and_no_second_name_is_followed() {
        let dir = std::env::temp_dir().join(format!("edom-dirfd-way-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("real/inner")).unwrap();
        let dir = dir.canonicalize().unwrap();
        std::os::unix::fs::symlink(dir.join("real"), dir.join("way")).unwrap();
        assert!(DirFd::open(&dir.join("real/inner")).is_ok());
        let error = DirFd::open(&dir.join("way/inner")).expect_err("a link on the way");
        assert!(
            is_link_error(&error) || error.raw_os_error() == Some(20),
            "{error}"
        );
        assert!(DirFd::open(std::path::Path::new("relative")).is_err());
        std::fs::write(dir.join("outside"), "secret").unwrap();
        std::fs::hard_link(dir.join("outside"), dir.join("real/inside")).unwrap();
        let real = DirFd::open(&dir.join("real")).unwrap();
        let error = real
            .open_read(OsStr::new("inside"))
            .expect_err("a second name");
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}");
        std::fs::write(dir.join("real/own"), "mine").unwrap();
        assert!(real.open_read(OsStr::new("own")).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
