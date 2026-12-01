//! Terminal sessions that outlive the editor: a daemon, `edom-ptyd`, owns the programs'
//! ptys and a libghostty terminal for each, and the editor is one client of it, as in
//! rex (docs/design/decisions/terminal.md, TERM-0026 to TERM-0033; docs/terminal-sessions.md).
//!
//! - [`server`]: the daemon ([`Server`]), run by the `edom-ptyd` binary or, in tests, on
//!   threads of the test.
//! - [`client`]: what the editor uses ([`Client`]): list, create, attach, kill; an
//!   attached session is a [`crate::Session`] fed by the daemon's stream, started from a
//!   snapshot of the daemon's terminal ([`crate::Session::start_restored`]).
//! - [`wire`]: the frames and messages between them.
//! - [`mux`]: many connections over one byte stream, for a daemon on another machine
//!   reached through ssh (`edom-ptyd --mux`, TERM-0035); since mux 2 each names its service.
//! - [`files`], [`agent`], [`files_client`]: the agent's file service that the relay serves
//!   on a host, its wire, and the editor's end (spec/platform/remote-files.md, decision
//!   0167).
//! - [`exec`], [`exec_client`]: the agent's exec service, one program on the host per
//!   channel, and the editor's end (decision 0170).
//!
//! The socket is `ptyd.sock` in a directory that only its user may enter, checked on
//! both sides; the daemon also asks the kernel who connected (`getpeereid`) and talks
//! only to its own user. Nothing is written to disk but the socket, a lock file and the
//! token a client must show (`ptyd.token`).

pub mod agent;
pub mod client;
pub mod exec;
pub mod exec_client;
pub mod files;
pub mod files_client;
pub mod mux;
pub mod remote;
pub mod server;
pub mod wire;

use std::io;
use std::path::{Path, PathBuf};

pub use client::{
    connect_checked, start_daemon, Attachment, Client, MuxSource, Transport, DAEMON_NAME,
};
pub use mux::Mux;
pub use mux::Pipe;
pub use server::{Server, ServerOptions, StartError};
pub use wire::{SessionInfo, Spec, PROTOCOL_VERSION};

/// The socket's name in the daemon's directory.
pub const SOCKET_NAME: &str = "ptyd.sock";
/// The lock a daemon holds for its life.
pub const LOCK_NAME: &str = "ptyd.lock";

/// The daemon's token, beside its socket, readable by its user only (SEC-0083).
pub const TOKEN_NAME: &str = "ptyd.token";

/// Make a new token for the daemon of `dir` (32 bytes of the system's generator, in hex)
/// and keep it in `dir/ptyd.token`, mode 0600, written whole or not at all.
pub fn write_token(dir: &Path) -> io::Result<String> {
    use std::io::{Read, Write};
    use std::os::unix::fs::OpenOptionsExt;
    let mut bytes = [0u8; 32];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let tmp = dir.join(format!("{TOKEN_NAME}.{}", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    file.write_all(token.as_bytes())?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&tmp, dir.join(TOKEN_NAME))?;
    Ok(token)
}

/// The token of the daemon of `dir`: a regular file of this user that nobody else may
/// read, not a link.
pub fn read_token(dir: &Path) -> io::Result<String> {
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let path = dir.join(TOKEN_NAME);
    // Opened without following a link and without waiting on a FIFO, then the open file
    // itself checked and read: no window between the look and the read (R138).
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(&path)
        .map_err(|error| match error.raw_os_error() {
            Some(code) if code == rustix::io::Errno::LOOP.raw_os_error() => {
                not_private(&path, "not a private file of this user")
            }
            _ => error,
        })?;
    let meta = file.metadata()?;
    if !meta.file_type().is_file()
        || meta.uid() != rustix::process::getuid().as_raw()
        || meta.mode() & 0o077 != 0
    {
        return Err(not_private(&path, "not a private file of this user"));
    }
    let mut bytes = Vec::new();
    file.take(TOKEN_LIMIT as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > TOKEN_LIMIT {
        return Err(not_private(&path, "longer than a token"));
    }
    let token = String::from_utf8(bytes)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "the token is not UTF-8"))?;
    Ok(token.trim().to_owned())
}

/// The longest token file read (R138).
const TOKEN_LIMIT: usize = 4096;

/// Where the owner's daemon lives: `~/Library/Application Support/edom/ptyd` on macOS,
/// beside the session file; elsewhere `$XDG_STATE_HOME/edom/ptyd`, by default
/// `~/.local/state/edom/ptyd` (not `$XDG_RUNTIME_DIR`, which goes when the last login of
/// the user ends, as an ssh connection that drops may be). `None` without a home.
pub fn default_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").filter(|home| !home.is_empty())?;
    if cfg!(target_os = "macos") {
        return Some(Path::new(&home).join("Library/Application Support/edom/ptyd"));
    }
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .unwrap_or_else(|| Path::new(&home).join(".local/state"));
    Some(state.join("edom/ptyd"))
}

fn not_private(dir: &Path, why: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("{} is not private ({why})", dir.display()),
    )
}

/// Make `dir` (and what is missing above it) with mode 0700, and check it: a directory,
/// not a link, of this user, that nobody else may enter.
pub fn private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    check_private(dir)
}

/// Whether `dir` is a directory, not a link, of this user, with no rights for others.
pub fn check_private(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::symlink_metadata(dir)?;
    if !meta.file_type().is_dir() {
        return Err(not_private(dir, "not a directory"));
    }
    if meta.uid() != rustix::process::getuid().as_raw() {
        return Err(not_private(dir, "another user's"));
    }
    if meta.mode() & 0o077 != 0 {
        return Err(not_private(dir, "others may enter it"));
    }
    Ok(())
}

/// Whether a process `pid` exists (a zombie included): what tests check to see that no
/// program they started is left.
pub fn process_exists(pid: u32) -> bool {
    rustix::process::Pid::from_raw(pid as i32)
        .is_some_and(|pid| rustix::process::test_kill_process(pid).is_ok())
}
