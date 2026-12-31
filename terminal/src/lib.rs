//! Terminal state from libghostty-vt, and a pty to run a program in, behind a safe interface.
//!
//! A [`Terminal`] is a grid of cells with a cursor, a scrollback and the modes a program
//! sets. It is fed the bytes a program writes ([`Terminal::feed`]) and is then asked what
//! is on it: cells with their styles ([`Terminal::cell`]), rows ([`Terminal::row`]), the
//! cursor, which rows changed since the last look ([`Terminal::take_dirty`]), what the
//! program wants written back ([`Terminal::take_replies`]) and the shell's prompt marks
//! ([`Terminal::take_prompt_events`]). It draws nothing and knows nothing of the editor.
//!
//! A [`Pty`] runs a program on a pseudo-terminal: the program's output is read from it and
//! fed to a `Terminal`, keys are written to it.
//!
//! A [`Session`] puts the two together with a thread that reads and parses the program's
//! output and one that writes to its input, and hands out plain-data copies of what
//! changed ([`Grid`], [`Session::take_update`]) without making its caller wait for either.
//!
//! [`ptyd`] keeps sessions in a daemon, `edom-ptyd`, so that their programs outlive the
//! editor (TERM-0026).
//!
//! All calls into the C library, and the one call between `fork` and `exec`, are in `sys`,
//! the only module of the crate where `unsafe` is allowed
//! (docs/design/decisions/terminal.md, TERM-0006).

#[cfg(unix)]
pub mod dirfd;
mod grid;
#[cfg(unix)]
mod pty;
#[cfg(unix)]
pub mod ptyd;
#[cfg(unix)]
mod session;
mod shape_request;
pub mod snapshot;
#[allow(unsafe_code)]
mod sys;

// Two colour types: the session's grid (`GridRgb`) and the renderer's snapshot (`Rgb`).
pub use grid::{Colors, CursorStyle, Grid, GridCell, GridCursor, GridRow, Link, Rgb as GridRgb};
#[cfg(unix)]
pub use pty::{reads_secret, secret_modes, Foreground, Pty, PtyControl, PtySize, Signal};
#[cfg(unix)]
pub use session::{
    Control, HistoryLine, Modes, MouseFormat, MouseTracking, Session, SessionIo, SessionOptions,
    SessionStats, Update, Waker, DEFAULT_SCROLLBACK_BYTES, DEFAULT_SCROLLBACK_LINES, HOLD_LIMIT,
    PUBLISH_INTERVAL, READ_CHUNK, RESYNC_INTERVAL, RESYNC_QUIET,
};
pub use snapshot::{is_wide as is_wide_char, GridSnapshot, Palette, Rgb};
#[cfg(unix)]
pub use sys::{
    close_inherited_on_exec, detach_from_terminal, on_quit_signals, peer_pid, peer_uid, QuitSignal,
};
#[doc(hidden)]
pub use sys::{declared_session_sizes, declared_sizes};
pub use sys::{
    encode_focus, encode_paste, library_version, login_shell, type_layouts_json, Frame, FrameRow,
    KeyCode, KeyEncoder, KeyInput, RowId, Terminal,
};
// For directory listings (the core's dired): the user and group databases and local time.
pub use sys::{group_name, local_time, user_name, LocalTime};
// For saves and copies that keep what a file carries (spec/core/files.md#R88).
pub use sys::{continuous_clock_ns, copy_extended_attributes, extended_attribute_names};

/// The real user id of this process: whose files and sockets edom trusts (the init file,
/// helia's sockets, SEC-0072 and SEC-0074).
#[cfg(unix)]
pub fn current_uid() -> u32 {
    rustix::process::getuid().as_raw()
}

/// The pause after failed `accept`s of a listener's loop: out of descriptors (`EMFILE`)
/// an accept fails at once, again and again, and a loop that goes straight on spins a core
/// (spec/security/broker.md#R61, spec/platform/terminals.md#R165). Each failure in a row
/// (other than `EINTR` and `EWOULDBLOCK`, tried again at once) doubles the pause, from
/// 100 ms to at most 1 s; a success starts it again.
#[derive(Debug, Default)]
pub struct AcceptBackoff {
    failures: u32,
}

impl AcceptBackoff {
    /// The longest pause.
    pub const MAX: std::time::Duration = std::time::Duration::from_secs(1);

    /// An accept failed with `error`: wait before the next, and say how long.
    pub fn failed(&mut self, error: &std::io::Error) -> std::time::Duration {
        use std::io::ErrorKind;
        if matches!(error.kind(), ErrorKind::Interrupted | ErrorKind::WouldBlock) {
            return std::time::Duration::ZERO;
        }
        let pause = self.pause();
        self.failures = self.failures.saturating_add(1);
        std::thread::sleep(pause);
        pause
    }

    /// The pause the next failure waits.
    pub fn pause(&self) -> std::time::Duration {
        let millis = 100u64.saturating_mul(1u64 << self.failures.min(10));
        std::time::Duration::from_millis(millis).min(Self::MAX)
    }

    /// An accept succeeded.
    pub fn succeeded(&mut self) {
        self.failures = 0;
    }
}

/// The soft limit of open files the process started with, and the one it has now, after
/// [`raise_open_file_limit`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileLimit {
    pub before: u64,
    pub now: u64,
}

/// `OPEN_MAX` of macOS: the most open files a process may ask for.
pub const OPEN_MAX: u64 = 10_240;

/// Raise the soft `RLIMIT_NOFILE` to the smaller of the hard limit and [`OPEN_MAX`]: an
/// app launchd starts gets 256 (spec/platform/processes.md#R78). Never lowers it.
#[cfg(unix)]
pub fn raise_open_file_limit() -> std::io::Result<FileLimit> {
    use rustix::process::{getrlimit, setrlimit, Resource};
    let limit = getrlimit(Resource::Nofile);
    let before = limit.current.unwrap_or(u64::MAX);
    let hard = limit.maximum.unwrap_or(u64::MAX);
    let want = hard.min(OPEN_MAX);
    if before >= want {
        return Ok(FileLimit {
            before,
            now: before,
        });
    }
    let mut raised = limit;
    raised.current = Some(want);
    setrlimit(Resource::Nofile, raised)?;
    Ok(FileLimit { before, now: want })
}

/// The soft limit of open files now, if there is one.
#[cfg(unix)]
pub fn open_file_limit() -> Option<u64> {
    rustix::process::getrlimit(rustix::process::Resource::Nofile).current
}

/// How many descriptors this process has open, counted in `/dev/fd` (macOS and Linux);
/// `None` when that cannot be read (the read itself needs one: then there are none left).
#[cfg(unix)]
pub fn open_descriptors() -> Option<u64> {
    let dir = if cfg!(target_os = "linux") {
        "/proc/self/fd"
    } else {
        "/dev/fd"
    };
    let entries = std::fs::read_dir(dir).ok()?;
    // Less the one the listing itself holds.
    Some((entries.count() as u64).saturating_sub(1))
}

/// Descriptors to keep free for saving, auto-saving, the session and a visit: a program,
/// a pty or a remote connection is not started with fewer left (R79).
pub const DESCRIPTORS_KEPT: u64 = 64;

/// Whether a program, a pty or a connection may be started: at least
/// [`DESCRIPTORS_KEPT`] descriptors would be left below the soft limit (R79). True when
/// the count cannot be had for another reason than running out.
#[cfg(unix)]
pub fn descriptors_to_spare() -> bool {
    let Some(limit) = open_file_limit() else {
        return true;
    };
    match open_descriptors() {
        Some(open) => limit.saturating_sub(open) >= DESCRIPTORS_KEPT,
        // `/dev/fd` could not be opened: most likely out of descriptors.
        None => false,
    }
}

/// What a start refused for want of descriptors says (spec/platform/processes.md#R79).
pub fn too_many_open_files(program: &str) -> String {
    format!(
        "edom has too many open files to start {program}: kill a process (list-processes) \
         or close a terminal"
    )
}

/// Listen on a new Unix socket at `path` that is the owner's alone (mode 0600) from the
/// moment it can be reached, whatever the umask: it is bound in a fresh directory of mode
/// 0700 beside `path`, made 0600 there, and only then renamed to `path` (SEC-0097). A
/// listener follows its socket through a rename. `path` must not exist.
#[cfg(unix)]
pub fn bind_private_socket(
    path: &std::path::Path,
) -> std::io::Result<std::os::unix::net::UnixListener> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."));
    let mut made = None;
    for _ in 0..16 {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        // Short: a socket's path is at most 104 bytes on macOS.
        let dir = parent.join(format!(".b{}-{n}", std::process::id()));
        match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => {
                made = Some(dir);
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    let dir = made.ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "cannot make a private directory to bind the socket in",
        )
    })?;
    let bound = dir.join("s");
    let result: std::io::Result<std::os::unix::net::UnixListener> = (|| {
        let listener = std::os::unix::net::UnixListener::bind(&bound)?;
        std::fs::set_permissions(&bound, std::fs::Permissions::from_mode(0o600))?;
        std::fs::rename(&bound, path)?;
        Ok(listener)
    })();
    let _ = std::fs::remove_file(&bound);
    let _ = std::fs::remove_dir(&dir);
    result
}

/// Send `SIGKILL` to the process group `leader` leads: a child started with
/// [`detach_from_terminal`] leads a session and a group of its own, so this reaches what
/// it started too (a shell's `sleep`), which would otherwise keep its pipes open after it
/// is gone. Returns at once; a group that is gone already is not an error.
#[cfg(unix)]
pub fn kill_process_group(leader: u32) {
    // Never 0 (the caller's own group) or 1 (`kill(-1)` is every process there is).
    let Some(raw) = i32::try_from(leader).ok().filter(|raw| *raw > 1) else {
        return;
    };
    if let Some(group) = rustix::process::Pid::from_raw(raw) {
        let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
    }
}

/// Send `signal` to the process group `leader` leads (the exec service's `Signal`,
/// spec/platform/remote-files.md#R50, and its hangup when the link drops, R51). Returns
/// at once; a group that is gone already is not an error.
#[cfg(unix)]
pub fn signal_process_group(leader: u32, signal: Signal) {
    // Never 0 (the caller's own group) or 1 (`kill(-1)` is every process there is).
    let Some(raw) = i32::try_from(leader).ok().filter(|raw| *raw > 1) else {
        return;
    };
    if let Some(group) = rustix::process::Pid::from_raw(raw) {
        let _ = rustix::process::kill_process_group(group, signal.raw());
    }
}

/// Ask the process group `leader` leads to end, as a terminal's hangup or `kill` does
/// (`SIGTERM`): a program may clean up first (git removes its `index.lock`).
pub fn terminate_process_group(leader: u32) {
    // Never 0 (the caller's own group) or 1 (`kill(-1)` is every process there is).
    let Some(raw) = i32::try_from(leader).ok().filter(|raw| *raw > 1) else {
        return;
    };
    if let Some(group) = rustix::process::Pid::from_raw(raw) {
        let _ = rustix::process::kill_process_group(group, rustix::process::Signal::TERM);
        let _ = rustix::process::kill_process(group, rustix::process::Signal::TERM);
    }
}

/// This machine's host name (`uname -n`, as `gethostname` says it): what a shell on it
/// names in its OSC 7 reports, so that a report naming another host is from a remote
/// shell. `None` if it is empty or not UTF-8.
#[cfg(unix)]
pub fn host_name() -> Option<String> {
    let name = rustix::system::uname();
    let name = name.nodename().to_str().ok()?;
    (!name.is_empty()).then(|| name.to_owned())
}

#[cfg(not(unix))]
pub fn host_name() -> Option<String> {
    None
}

/// Open `path` for reading so that what is there cannot hold the caller up: the open does
/// not wait (`O_NONBLOCK`, so a FIFO with no writer or a device opens at once), the file is
/// closed on exec and never becomes the controlling terminal, and a regular file is made
/// blocking again for the read. The caller looks at what it opened (`fstat`, through
/// [`std::fs::File::metadata`]) and refuses what is not a regular file. The editor's
/// reads go through this (`RealFs::read`; M6 of the round-3 audit).
#[cfg(unix)]
pub fn open_for_reading(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    open_reading_with(path, rustix::fs::OFlags::empty())
}

/// [`open_for_reading`], failing when the last component of `path` is a symbolic link
/// (`O_NOFOLLOW`): what was checked is what is read, though a link be swapped in after the
/// check (spec/security/principals.md#R67).
pub fn open_for_reading_no_follow(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    open_reading_with(path, rustix::fs::OFlags::NOFOLLOW)
}

fn open_reading_with(
    path: &std::path::Path,
    more: rustix::fs::OFlags,
) -> std::io::Result<std::fs::File> {
    use rustix::fs::{fcntl_getfl, fcntl_setfl, openat, Mode, OFlags, CWD};
    let fd = openat(
        CWD,
        path,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY | more,
        Mode::empty(),
    )?;
    let file = std::fs::File::from(fd);
    if file.metadata()?.is_file() {
        let flags = fcntl_getfl(&file)?;
        fcntl_setfl(&file, flags.difference(OFlags::NONBLOCK))?;
    }
    Ok(file)
}

/// Why a terminal could not be made or changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    OutOfMemory,
    /// An argument the library refused, such as a size of zero.
    InvalidValue,
    /// Any other result code of the library.
    Other(i32),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::OutOfMemory => f.write_str("libghostty-vt: out of memory"),
            Error::InvalidValue => f.write_str("libghostty-vt: invalid value"),
            Error::Other(code) => write!(f, "libghostty-vt: result {code}"),
        }
    }
}

impl std::error::Error for Error {}

/// Which rows a `y` counts from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Space {
    /// The rows a program can address: the bottom of the screen.
    Active,
    /// The rows shown, which differ from the active ones when scrolled back.
    Viewport,
    /// Everything: scrollback first, then the active rows. Finding a row costs a walk of
    /// the scrollback.
    Screen,
    /// The scrollback alone.
    History,
}

/// A cell position: column `x` and row `y`, both from 0, in `space`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Point {
    pub space: Space,
    pub x: u16,
    pub y: u32,
}

impl Point {
    pub fn active(x: u16, y: u32) -> Point {
        Point {
            space: Space::Active,
            x,
            y,
        }
    }

    pub fn screen(x: u16, y: u32) -> Point {
        Point {
            space: Space::Screen,
            x,
            y,
        }
    }
}

/// A colour as the program gave it. Palette entries are not resolved here: the palette is
/// the editor's theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Color {
    /// None set: the terminal's default foreground or background.
    #[default]
    Default,
    /// One of the 256 palette entries.
    Palette(u8),
    Rgb(u8, u8, u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Underline {
    #[default]
    None,
    Single,
    Double,
    Curly,
    Dotted,
    Dashed,
}

/// How a cell is to be drawn (SGR attributes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Style {
    pub fg: Color,
    pub bg: Color,
    /// `Default` means the colour of the text.
    pub underline_color: Color,
    pub bold: bool,
    pub italic: bool,
    pub faint: bool,
    pub blink: bool,
    pub inverse: bool,
    pub invisible: bool,
    pub strikethrough: bool,
    pub overline: bool,
    pub underline: Underline,
}

/// How many columns a cell's character takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Width {
    #[default]
    Narrow,
    /// The first of two columns of a wide character.
    Wide,
    /// The second column of a wide character; it has no text.
    SpacerTail,
    /// The last column of a row, left empty because a wide character did not fit.
    SpacerHead,
}

/// What a cell's text is, by the shell's prompt marks (OSC 133).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Semantic {
    /// A command's output, and everything when the shell sends no marks.
    #[default]
    Output,
    /// What the user typed at a prompt.
    Input,
    /// The prompt.
    Prompt,
}

/// One cell.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Cell {
    /// The character with its combining marks; empty for a blank cell.
    pub text: String,
    pub width: Width,
    pub style: Style,
    pub semantic: Semantic,
    /// Whether the cell is part of a hyperlink (OSC 8); [`Terminal::hyperlink`] gives it.
    pub hyperlink: bool,
}

/// Whether a row starts a prompt (OSC 133).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RowPrompt {
    #[default]
    None,
    Prompt,
    /// A further line of a prompt that spans several.
    Continuation,
}

/// What is known of a row besides its cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Row {
    /// The line goes on in the next row (a soft wrap).
    pub wrap: bool,
    /// The row continues the previous one.
    pub wrap_continuation: bool,
    pub prompt: RowPrompt,
}

/// The primary screen (with scrollback) or the alternate one (full-screen programs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Primary,
    Alternate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    /// Column, from 0.
    pub x: u16,
    /// Row among the active rows, from 0.
    pub y: u16,
    pub visible: bool,
    /// The cursor is past the last column and the next character will wrap.
    pub pending_wrap: bool,
}

/// A step of a command that the shell reported (OSC 133).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptEvent {
    /// The shell began drawing a prompt (`A`).
    PromptStart,
    /// The prompt is drawn; what follows is typed by the user (`B`).
    InputStart,
    /// The command was submitted; what follows is its output (`C`). The command line, if
    /// the shell sent it.
    OutputStart { command: Option<String> },
    /// The command finished (`D`), with its exit code if the shell sent one.
    CommandEnd { exit_code: Option<i32> },
}

/// A program asked for the user's attention: a bell, or a desktop notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Attention {
    /// BEL (0x07).
    Bell,
    /// A desktop notification (OSC 9 or OSC 777): its title, empty when the sequence has
    /// none, and its body.
    Notification { title: String, body: String },
}

/// What changed since [`Terminal::take_dirty`] was last called.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Dirty {
    /// Everything is to be drawn again (a resize, a screen switch, a colour change).
    pub full: bool,
    /// The viewport rows that changed, top to bottom. With `full`, every row.
    pub rows: Vec<u16>,
}

#[cfg(all(test, unix))]
mod limit_tests {
    use super::*;

    // spec: security/broker#R61, platform/terminals#R165
    #[test]
    fn failed_accepts_back_off_from_100_ms_to_a_second() {
        let ms = std::time::Duration::from_millis;
        let emfile = std::io::Error::from_raw_os_error(24);
        let mut backoff = AcceptBackoff::default();
        assert_eq!(backoff.pause(), ms(100));
        assert_eq!(backoff.failed(&emfile), ms(100));
        assert_eq!(backoff.pause(), ms(200));
        // An interrupted accept is tried again at once, and does not count.
        let eintr = std::io::Error::from(std::io::ErrorKind::Interrupted);
        assert_eq!(backoff.failed(&eintr), std::time::Duration::ZERO);
        assert_eq!(backoff.pause(), ms(200));
        backoff.failures = 40;
        assert_eq!(backoff.pause(), AcceptBackoff::MAX);
        backoff.succeeded();
        assert_eq!(backoff.pause(), ms(100));
    }

    // spec: platform/processes#R78, platform/processes#R79, platform/terminals#R167
    #[test]
    fn the_open_file_limit_is_raised_and_leaves_room() {
        let limit = raise_open_file_limit().unwrap();
        assert!(limit.now >= limit.before);
        let hard = rustix::process::getrlimit(rustix::process::Resource::Nofile)
            .maximum
            .unwrap_or(u64::MAX);
        assert_eq!(limit.now, limit.before.max(hard.min(OPEN_MAX)));
        assert_eq!(open_file_limit(), Some(limit.now));
        assert!(open_descriptors().is_some_and(|n| n >= 3));
        assert!(descriptors_to_spare());
        assert!(too_many_open_files("git").contains("too many open files to start git"));
    }
}

#[cfg(all(test, unix))]
mod tests {
    /// A socket is 0600 from the moment it can be reached at its path, is reached there,
    /// and leaves nothing beside it (SEC-0097, spec/security/broker.md D3).
    #[test]
    // spec: security/broker#R10, platform/terminals#R64
    // spec: platform/terminals#R142
    fn a_private_socket_is_bound_beside_and_renamed_into_place() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("edom-bind-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.sock");
        let listener = super::bind_private_socket(&path).unwrap();
        let mode = std::fs::symlink_metadata(&path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        let _client = std::os::unix::net::UnixStream::connect(&path).unwrap();
        assert!(listener.accept().is_ok(), "the listener follows the rename");
        let names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["s.sock"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
