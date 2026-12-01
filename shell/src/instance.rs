//! One edom per user (decision 0036).
//!
//! Two windows of edom would share the session file, the cookie jars (whose rollback
//! counter could make one set the other's jar aside), the bookmarks, the grants and the
//! undo histories, each overwriting what the other wrote. So the owner's real run takes an
//! exclusive `flock` on `instance.lock` in edom's Application Support directory (0600, in
//! the 0700 directory) before it touches anything, and holds it until it exits; the lock
//! goes with the process, so a crash leaves nothing to clean up.
//!
//! The holder writes the path of its editor server's socket into the lock file once the
//! server listens ([`InstanceLock::set_socket`]). A second launch that cannot take the lock
//! reads that path and hands its files and URLs to the running edom over the socket
//! ([`petra::edom_core::forward_to_running`]), which opens them and comes to the front,
//! and exits 0 without having touched any state. If the running edom goes away meanwhile,
//! the second launch takes the lock and starts as the first.
//!
//! Scripted, measured and timed runs, and runs given their own `--session-file` or
//! `--web-dir`, take no lock unless `--instance-lock` names one: they keep their state
//! elsewhere (`main.rs`, `Args::instance_lock`).

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use petra::edom_core::{forward_to_running_within, Forwarded, FORWARD_TIMEOUT};

/// The lock file's name, in edom's Application Support directory.
pub const LOCK_NAME: &str = "instance.lock";

/// Where the owner's real run takes the lock instead of Application Support, for tests
/// that check that other runs leave it alone.
pub const LOCK_ENV: &str = "EDOM_INSTANCE_LOCK";

/// How often a second launch looks again while the first one starts its server.
const RETRY: Duration = Duration::from_millis(50);

/// The lock, held while this edom runs.
#[derive(Debug)]
pub struct InstanceLock {
    file: File,
    path: PathBuf,
}

impl InstanceLock {
    /// Say where this edom's editor server listens, for a second launch to find.
    pub fn set_socket(&mut self, socket: &Path) -> std::io::Result<()> {
        self.file.set_len(0)?;
        self.file.seek(SeekFrom::Start(0))?;
        self.file
            .write_all(format!("{}\n", socket.display()).as_bytes())?;
        self.file.sync_data()
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// What [`claim`] found.
#[derive(Debug)]
pub enum Claim {
    /// This is the only edom: go on, holding the lock.
    First(InstanceLock),
    /// Another edom runs and took the request.
    Forwarded,
    /// The lock file cannot be made or locked (the reason): go on without it, as edom
    /// did before there was a lock, rather than not start at all.
    Unlocked(String),
}

/// Open (or make) the lock file at `path`, private, in a private directory: never through
/// a link at its last component, and only a regular file of the user's; one that others
/// may read or write is made 0600 (spec/shell/app#R103). Taking the lock empties the file,
/// so a link another user planted (in a directory named by `--instance-lock`) would empty
/// a file of the owner's.
fn open_lock(path: &Path) -> std::io::Result<File> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
    if let Some(dir) = path.parent() {
        if !dir.exists() {
            std::fs::DirBuilder::new()
                .mode(0o700)
                .recursive(true)
                .create(dir)?;
        }
    }
    let refused = |why: &str| {
        std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("{} is {why}", path.display()),
        )
    };
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(crate::panics::O_NOFOLLOW)
        .open(path)
        .map_err(|error| match error.raw_os_error() {
            Some(code) if crate::panics::ELOOP.contains(&code) => refused("a link"),
            _ => error,
        })?;
    let meta = file.metadata()?;
    if !meta.file_type().is_file() {
        return Err(refused("not a regular file"));
    }
    if meta.uid() != petra::edom_terminal::current_uid() {
        return Err(refused("another user's"));
    }
    if meta.mode() & 0o077 != 0 {
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(file)
}

/// Take the lock if nobody holds it. A lock taken is emptied: the socket written there by
/// an edom that has ended is stale.
fn try_take(file: &File) -> std::io::Result<bool> {
    match file.try_lock() {
        Ok(()) => {
            file.set_len(0)?;
            Ok(true)
        }
        Err(std::fs::TryLockError::WouldBlock) => Ok(false),
        Err(std::fs::TryLockError::Error(error)) => Err(error),
    }
}

/// The most of the lock file a second launch reads (R84).
const LOCK_READ_LIMIT: u64 = 4096;

// See spec/shell/app#R84.
/// The socket the holder wrote, if it has written one yet: the first line of at most
/// [`LOCK_READ_LIMIT`] bytes of the file, when it is an absolute path.
fn socket_of(file: &mut File) -> Option<PathBuf> {
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(0)).ok()?;
    Read::by_ref(file)
        .take(LOCK_READ_LIMIT)
        .read_to_end(&mut bytes)
        .ok()?;
    socket_in(&bytes)
}

/// [`socket_of`] for what was read.
fn socket_in(bytes: &[u8]) -> Option<PathBuf> {
    let line = bytes.split(|b| *b == b'\n').next()?;
    let line = std::str::from_utf8(line).ok()?.trim();
    let path = PathBuf::from(line);
    (!line.is_empty() && path.is_absolute()).then_some(path)
}

/// Take the lock at `path`, or hand `request` to the edom that holds it. Waits up to
/// [`FORWARD_TIMEOUT`] for a holder that is still starting to listen; takes the lock after
/// all if the holder ends meanwhile.
pub fn claim(path: &Path, request: &Forwarded) -> Result<Claim, String> {
    let mut file = match open_lock(path) {
        Ok(file) => file,
        Err(error) => return Ok(Claim::Unlocked(format!("{}: {error}", path.display()))),
    };
    let started = Instant::now();
    let mut last = String::from("the running edom has not said where it listens");
    loop {
        match try_take(&file) {
            Ok(true) => {
                return Ok(Claim::First(InstanceLock {
                    file,
                    path: path.to_owned(),
                }))
            }
            Ok(false) => {}
            Err(error) => return Ok(Claim::Unlocked(format!("{}: {error}", path.display()))),
        }
        // Every attempt waits only for the time left of the whole FORWARD_TIMEOUT, so a
        // holder that accepts and never answers keeps a second launch no longer than that
        // (spec/shell/app#R102).
        let left = FORWARD_TIMEOUT.saturating_sub(started.elapsed());
        if left.is_zero() {
            return Err(format!(
                "another edom is running but did not answer: {last}"
            ));
        }
        if let Some(socket) = socket_of(&mut file) {
            match forward_to_running_within(&socket, request, left) {
                Ok(()) => return Ok(Claim::Forwarded),
                Err(error) => last = error,
            }
        }
        std::thread::sleep(RETRY.min(FORWARD_TIMEOUT.saturating_sub(started.elapsed())));
    }
}

/// Whether a command-line argument is a URL to open in a page rather than a file.
pub fn is_url(arg: &str) -> bool {
    let lower = arg.get(..8).unwrap_or(arg).to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://")
}

/// What a second launch asks of the running edom: its file arguments made absolute
/// against `cwd`, and its URLs; and what it cannot ask, said as an error each. Without a
/// working directory (it cannot be read) a relative file is refused, not made absolute
/// against `/` (spec/shell/app#R97).
pub fn request_for(args: &[String], cwd: Option<&Path>) -> (Forwarded, Vec<String>) {
    let mut request = Forwarded::default();
    let mut refused = Vec::new();
    for arg in args {
        if is_url(arg) {
            request.urls.push(arg.clone());
        } else if Path::new(arg).is_absolute() {
            request.files.push(PathBuf::from(arg));
        } else if let Some(cwd) = cwd {
            request.files.push(cwd.join(arg));
        } else {
            refused.push(format!("{arg}: the working directory is unknown"));
        }
    }
    (request, refused)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("edom-inst-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    // spec: shell/app#R23
    #[test]
    fn the_first_claim_holds_the_lock_privately_and_the_next_waits_for_the_socket() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp("claim");
        let path = dir.join("edom").join(LOCK_NAME);
        let Ok(Claim::First(mut lock)) = claim(&path, &Forwarded::default()) else {
            panic!("the first claim takes the lock");
        };
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(path.parent().unwrap()), 0o700);
        // Held: another open of the file cannot take it.
        let other = open_lock(&path).unwrap();
        assert!(!try_take(&other).unwrap());
        // No server there: the second launch gives up, and says why.
        lock.set_socket(&dir.join("nobody.sock")).unwrap();
        let mut reader = open_lock(&path).unwrap();
        assert_eq!(socket_of(&mut reader), Some(dir.join("nobody.sock")));
        drop(lock);
        // Let go: the next claim takes it, and the stale socket is forgotten.
        let Ok(Claim::First(_lock)) = claim(&path, &Forwarded::default()) else {
            panic!("a lock let go is taken");
        };
        assert_eq!(socket_of(&mut reader), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // spec: shell/app#R84
    #[test]
    fn only_an_absolute_first_line_of_the_lock_file_is_a_socket() {
        assert_eq!(
            socket_in(b"/tmp/a/edit.sock\nmore"),
            Some(PathBuf::from("/tmp/a/edit.sock"))
        );
        assert_eq!(socket_in(b"edit.sock\n"), None, "relative");
        assert_eq!(socket_in(b"\n/tmp/a.sock"), None);
        assert_eq!(socket_in(b""), None);
        // At most 4 KiB is read: a first line longer than that is no path.
        let dir = temp("lock-read");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("lock");
        let mut long = b"/".to_vec();
        long.extend(std::iter::repeat_n(b'a', 10_000));
        std::fs::write(&path, &long).unwrap();
        let mut file = File::open(&path).unwrap();
        let socket = socket_of(&mut file).expect("the first 4 KiB as a path");
        assert_eq!(socket.as_os_str().len(), LOCK_READ_LIMIT as usize);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // spec: shell/app#R25
    #[test]
    fn arguments_are_files_made_absolute_or_urls() {
        let args = [
            "notes.txt".to_owned(),
            "/abs/x.rs".to_owned(),
            "https://example.com/".to_owned(),
            "HTTP://example.org".to_owned(),
        ];
        let (request, refused) = request_for(&args, Some(Path::new("/home/me")));
        assert!(refused.is_empty());
        assert_eq!(
            request.files,
            [
                PathBuf::from("/home/me/notes.txt"),
                PathBuf::from("/abs/x.rs")
            ]
        );
        assert_eq!(request.urls, ["https://example.com/", "HTTP://example.org"]);
        assert!(!is_url("httpfile"));
    }

    // spec: shell/app#R97
    #[test]
    fn without_a_working_directory_relative_files_are_refused_not_put_at_the_root() {
        let args = [
            "notes.txt".to_owned(),
            "/abs/x.rs".to_owned(),
            "https://example.com/".to_owned(),
        ];
        let (request, refused) = request_for(&args, None);
        assert_eq!(request.files, [PathBuf::from("/abs/x.rs")]);
        assert_eq!(request.urls, ["https://example.com/"]);
        assert_eq!(refused, ["notes.txt: the working directory is unknown"]);
    }

    // spec: shell/app#R103
    #[test]
    fn the_lock_is_never_taken_through_a_link_and_is_closed_to_others() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp("lock-link");
        std::fs::create_dir_all(&dir).unwrap();
        // A file of the owner's that a planted link would have emptied.
        let precious = dir.join("precious");
        std::fs::write(&precious, "keep me").unwrap();
        let path = dir.join(LOCK_NAME);
        std::os::unix::fs::symlink(&precious, &path).unwrap();
        let Ok(Claim::Unlocked(why)) = claim(&path, &Forwarded::default()) else {
            panic!("a link at the lock's name is not taken");
        };
        assert!(why.contains("a link"), "{why}");
        assert_eq!(std::fs::read_to_string(&precious).unwrap(), "keep me");
        // An existing lock others may read is made 0600.
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, "").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666)).unwrap();
        let Ok(Claim::First(_lock)) = claim(&path, &Forwarded::default()) else {
            panic!("a regular file of the owner's is taken");
        };
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // spec: shell/app#R102
    #[test]
    fn a_holder_that_never_answers_keeps_an_attempt_only_the_time_left() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp("silent");
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("edit.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let token = petra::edom_core::edit_server_token_file(&socket);
        std::fs::write(&token, "secret").unwrap();
        std::fs::set_permissions(&token, std::fs::Permissions::from_mode(0o600)).unwrap();
        // It accepts, and never says a word.
        let held = std::thread::spawn(move || listener.accept().map(|(stream, _)| stream));
        let started = Instant::now();
        let answer =
            forward_to_running_within(&socket, &Forwarded::default(), Duration::from_millis(300));
        assert!(answer.is_err(), "{answer:?}");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "{:?}",
            started.elapsed()
        );
        drop(held.join());
        // A token file of any length is read only so far.
        std::fs::write(&token, "x".repeat(1_000_000)).unwrap();
        assert_eq!(petra::edom_core::read_edit_server_token(&socket), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
