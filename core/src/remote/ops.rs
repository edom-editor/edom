//! Small file operations on a host for packages (spec/platform/remote-files.md R196 to
//! R202): what a porcelain reads or writes as files in a repository on a host (a patch for
//! `git apply`, a rebase list, `HEAD`), through the agent's files service, each on a thread
//! of its own and answered on the editor's thread. A package never sees the files channel.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use edom_terminal::ptyd::files::{FailKind, Kind, Precondition, WriteMode};
use edom_terminal::ptyd::files_client::{FilesClient, FilesError};

use super::hub;
use super::RemoteName;
use crate::editor::Editor;
use crate::fs::{FileKind, FsError, FsErrorKind};

/// What a file operation on a host calls when it is done, on the editor's thread.
pub type RemoteOpThen<T> = Box<dyn FnOnce(&mut Editor, Result<T, FsError>) + Send + Sync>;

/// How many names [`Editor::remote_write_new_file`] tries before it gives up.
const NEW_NAME_TRIES: u32 = 16;

/// Bumped by every new file's name, with the time, so that two editors (or two runs) on
/// one host never pick the same one.
static NEXT_NEW: AtomicU64 = AtomicU64::new(0);

fn fs_error(error: FilesError, shown: &str) -> FsError {
    match error {
        FilesError::Fail { kind, message } => {
            let kind = match kind {
                FailKind::NotFound => FsErrorKind::NotFound,
                FailKind::PermissionDenied => FsErrorKind::PermissionDenied,
                FailKind::IsADirectory => FsErrorKind::IsADirectory,
                FailKind::NotADirectory => FsErrorKind::NotADirectory,
                FailKind::Exists | FailKind::Changed => FsErrorKind::AlreadyExists,
                FailKind::TooLarge => FsErrorKind::TooLarge,
                FailKind::NotAFile => FsErrorKind::NotAFile,
                FailKind::Cancelled | FailKind::Other => FsErrorKind::Other,
            };
            FsError::new(kind, format!("{shown}: {message}"))
        }
        FilesError::Lost(why) => FsError::new(FsErrorKind::Other, why),
    }
}

fn path_bytes(local: &Path) -> Vec<u8> {
    local.as_os_str().as_encoded_bytes().to_vec()
}

impl Editor {
    /// Run `work` with the files channel of `name`'s host and `name`'s path there, on a
    /// thread, and `then` with what it gave on the editor's thread (R124). With `connect`
    /// false only on a connection that is up: what edom looks at by itself (the mode line)
    /// never connects (R27). A name that is not canonical yet fails at once.
    fn remote_files_op<T: Send + 'static>(
        &mut self,
        name: &RemoteName,
        connect: bool,
        work: impl FnOnce(&FilesClient, Vec<u8>, &str) -> Result<T, FsError> + Send + 'static,
        then: RemoteOpThen<T>,
    ) {
        let shown = self.shown_remote_name(name);
        let Some(local) = name
            .absolute()
            .filter(|_| name.is_canonical())
            .map(path_bytes)
        else {
            then(
                self,
                Err(FsError::new(
                    FsErrorKind::Other,
                    format!("{shown} is not known yet"),
                )),
            );
            return;
        };
        self.remote_configure();
        let owner = connect && self.owner_key_effect();
        let hub = self.remote.hub.clone();
        let hops = name.hops.clone();
        // `then` goes to the thread and comes back with the answer; kept here too in case
        // no thread can be started.
        let then = std::sync::Arc::new(std::sync::Mutex::new(Some(then)));
        let back = then.clone();
        let started = hub::spawn("file-op", {
            let hub = hub.clone();
            let shown = shown.clone();
            move || {
                let identity = hub.identity(&hops);
                let result = match hub.connection(&identity, &hops) {
                    None => Err(FsError::new(
                        FsErrorKind::Other,
                        "Too many hosts are connected (M-x tramp-cleanup-connection)",
                    )),
                    Some(conn) => {
                        let files = if connect {
                            conn.files(owner).map_err(|no| no.why)
                        } else {
                            conn.files_ready()
                                .ok_or_else(|| format!("{} is not connected", identity.host()))
                        };
                        match files {
                            Err(why) => Err(FsError::new(FsErrorKind::Other, why)),
                            Ok(files) => work(&files, local, &shown),
                        }
                    }
                };
                hub.post(Box::new(move |ed: &mut Editor| {
                    if let Some(then) = back.lock().ok().and_then(|mut t| t.take()) {
                        then(ed, result);
                    }
                }));
            }
        });
        if !started {
            if let Some(then) = then.lock().ok().and_then(|mut t| t.take()) {
                then(
                    self,
                    Err(FsError::new(
                        FsErrorKind::Other,
                        "no thread to ask the host",
                    )),
                );
            }
        }
    }

    /// What `name` is on its host, not following a link: `None` when there is nothing
    /// there; a link is [`FileKind::Other`] (R196).
    pub fn remote_file_kind(
        &mut self,
        name: &RemoteName,
        connect: bool,
        then: RemoteOpThen<Option<FileKind>>,
    ) {
        self.remote_files_op(
            name,
            connect,
            |files, path, shown| match files.stat(&path, false) {
                Ok(stat) => Ok(Some(match stat.kind {
                    Kind::File => FileKind::File,
                    Kind::Dir => FileKind::Dir,
                    Kind::Link | Kind::Other => FileKind::Other,
                })),
                Err(FilesError::Fail {
                    kind: FailKind::NotFound,
                    ..
                }) => Ok(None),
                Err(error) => Err(fs_error(error, shown)),
            },
            then,
        )
    }

    /// The bytes of file `name` on its host, at most `max`: `None` when there is no such
    /// file; past `max` it fails with [`FsErrorKind::TooLarge`] (R197).
    pub fn remote_read_small(
        &mut self,
        name: &RemoteName,
        max: u64,
        connect: bool,
        then: RemoteOpThen<Option<Vec<u8>>>,
    ) {
        self.remote_files_op(
            name,
            connect,
            move |files, path, shown| match files.read(&path, max) {
                Ok((_, bytes, _)) => Ok(Some(bytes)),
                Err(FilesError::Fail {
                    kind: FailKind::NotFound,
                    ..
                }) => Ok(None),
                Err(error) => Err(fs_error(error, shown)),
            },
            then,
        )
    }

    /// Write `bytes` to a new file in directory `dir` on its host, named
    /// `PREFIX-STAMP-N.SUFFIX` and created only if no file has that name (another name is
    /// tried then), only its owner may read it, written whole or not at all; its name
    /// when it is written (R198).
    pub fn remote_write_new_file(
        &mut self,
        dir: &RemoteName,
        prefix: &str,
        suffix: &str,
        bytes: Vec<u8>,
        then: RemoteOpThen<RemoteName>,
    ) {
        let dir_name = dir.clone();
        let (prefix, suffix) = (prefix.to_owned(), suffix.to_owned());
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64 & 0xffff_ffff);
        self.remote_files_op(
            dir,
            true,
            move |files, dir_path, shown| {
                let dir_path = String::from_utf8_lossy(&dir_path).into_owned();
                for _ in 0..NEW_NAME_TRIES {
                    let n = NEXT_NEW.fetch_add(1, Ordering::Relaxed);
                    let base = format!("{prefix}-{stamp:x}-{n}{suffix}");
                    let path = Path::new(&dir_path).join(&base);
                    match files.write(
                        &path_bytes(&path),
                        WriteMode::Private,
                        Precondition::Absent,
                        &bytes,
                        || {},
                    ) {
                        Ok(_) => return Ok(dir_name.join(&base)),
                        Err(failure) => match failure.error {
                            FilesError::Fail {
                                kind: FailKind::Changed | FailKind::Exists,
                                ..
                            } => continue,
                            error => return Err(fs_error(error, shown)),
                        },
                    }
                }
                Err(FsError::new(
                    FsErrorKind::AlreadyExists,
                    format!("No name for a new file is free in {shown}"),
                ))
            },
            then,
        )
    }

    /// Replace file `name` on its host with `bytes`, atomically (a temporary file beside
    /// it renamed over it, R40), keeping its mode. A link there is refused, not written
    /// through: what a repository holds may lead anywhere (R199).
    pub fn remote_write_file(&mut self, name: &RemoteName, bytes: Vec<u8>, then: RemoteOpThen<()>) {
        self.remote_files_op(
            name,
            true,
            move |files, path, shown| {
                match files.stat(&path, false) {
                    Ok(stat) if stat.kind == Kind::Link => {
                        return Err(FsError::new(
                            FsErrorKind::NotAFile,
                            format!("{shown} is a link; not written"),
                        ))
                    }
                    Ok(_)
                    | Err(FilesError::Fail {
                        kind: FailKind::NotFound,
                        ..
                    }) => {}
                    Err(error) => return Err(fs_error(error, shown)),
                }
                files
                    .write(&path, WriteMode::Target, Precondition::None, &bytes, || {})
                    .map(|_| ())
                    .map_err(|failure| fs_error(failure.error, shown))
            },
            then,
        )
    }

    /// Remove file `name` on its host (a link, never what it leads to, R41); one that is
    /// not there is not an error (R200).
    pub fn remote_remove_file(&mut self, name: &RemoteName, then: RemoteOpThen<()>) {
        self.remote_files_op(
            name,
            true,
            |files, path, shown| match files.remove(&path, false) {
                Ok(())
                | Err(FilesError::Fail {
                    kind: FailKind::NotFound,
                    ..
                }) => Ok(()),
                Err(error) => Err(fs_error(error, shown)),
            },
            then,
        )
    }
}
