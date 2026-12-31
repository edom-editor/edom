//! A terminal session: the terminal state, the program on its pty, and the threads that
//! connect them (docs/design/decisions/terminal.md, TERM-0003 and TERM-0007 stage 1).
//!
//! ```text
//! reader thread:  read(output, 64 KiB) -> lock state -> feed -> replies to the writer
//!                 -> now and then: look at the render state, follow rows into the
//!                    scrollback, build changed rows -> lock published -> merge -> wake
//! writer thread:  keys, pastes, replies -> write(input); resizes; a late resync
//! editor thread:  take_update: lock published -> share changed rows -> unlock
//! ```
//!
//! Nothing the editor's thread calls waits for the program or for the reader: the
//! published state has its own lock, held by the reader only while it merges a finished
//! copy, and by the editor while it copies the rows that changed. The reader parses each
//! chunk before it reads the next, so a program that writes faster than that blocks in
//! `write` (the kernel's pty buffer is full) and nothing grows: back-pressure. While the
//! output keeps coming, the reader looks at the render state at most every
//! [`PUBLISH_INTERVAL`]; between looks it only parses.
//!
//! **The scrollback as text.** Rows that scroll off the top of the primary screen are
//! followed by their identity (the render state's row ids): the rows of the last look that
//! are gone from the top went into the scrollback, and their text is known from that look.
//! When more scrolled by between two looks than the screen holds (a flood), the scrollback
//! is taken again as a whole from the library's formatter once the flood pauses
//! ([`RESYNC_QUIET`]); until then the lines a look could not follow are missing. The
//! editor is then sent only what it lacks: the session remembers a hash of each line it
//! sent, and the lines the editor has that begin the new scrollback are kept (TERM-0049).
//!
//! **Rows are built once.** A look builds each changed row once and the session's two
//! copies and the editor's grid share it ([`Grid::rows`] are `Arc`s): merging a look and
//! taking an update move pointers, not cells.

use std::collections::{HashMap, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::grid::{Grid, GridRow};
use crate::pty::{Pty, PtyControl, PtySize, Signal};
use crate::sys::{encode_focus, encode_paste, KeyEncoder, KeyInput, RowId};
use crate::{Attention, Colors, Error, PromptEvent, RowPrompt, Screen, Space, Terminal};

/// How much the reader reads, and parses under the lock, at a time.
pub const READ_CHUNK: usize = 64 * 1024;
/// While output keeps coming, the reader looks at the screen at most this often.
pub const PUBLISH_INTERVAL: Duration = Duration::from_millis(8);
/// A program's synchronized-output hold (mode 2026) is honoured for at most this long.
pub const HOLD_LIMIT: Duration = Duration::from_secs(1);
/// The whole scrollback is taken again at most this often.
pub const RESYNC_INTERVAL: Duration = Duration::from_millis(100);
/// ... and only once the output has paused this long, so that a flood that goes on costs
/// no resync, and the editor no replacement of its scrollback, until it stops.
pub const RESYNC_QUIET: Duration = Duration::from_millis(30);
/// While a session is watched for a secret read ([`Session::watch_secret`]), or one is
/// going on, its terminal's settings are looked at this often (spec/platform/terminals.md#R172).
pub const SECRET_POLL: Duration = Duration::from_millis(100);
/// Scrollback lines kept when nothing else is said.
pub const DEFAULT_SCROLLBACK_LINES: usize = 10_000;
/// The terminal's scrollback is also bounded in memory.
pub const DEFAULT_SCROLLBACK_BYTES: usize = 64 * 1024 * 1024;
/// Prompt events kept for the editor before the oldest are dropped.
const PROMPT_EVENTS_KEPT: usize = 1024;

/// Called from a session's threads when there is something new to take. It must be cheap
/// and must not block. A session calls it once until [`Session::take_update`] is called.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// What a session needs of the program besides its input and output.
pub trait Control: Send + Sync {
    fn resize(&self, size: PtySize) -> io::Result<()>;
    /// Signal the terminal's foreground process group.
    fn signal(&self, signal: Signal) -> io::Result<()>;
    /// Stop the program. Returns at once.
    fn kill(&self);
    /// Wait until the program has ended and reap it; its exit code, `None` for a signal.
    /// Blocks: called on the reader thread after the output ended.
    fn wait(&self) -> Option<i32>;
    /// The session is dropped: let go of the program. A program on a local pty is
    /// stopped ([`Control::kill`]); one that lives elsewhere (in the daemon of terminal
    /// sessions, TERM-0026) is left running and only the connection to it ends.
    fn release(&self) {
        self.kill();
    }
    /// Whether [`Control::release`] waits for the input sent before it (on the writer
    /// thread), rather than coming at once. A local program is stopped at once, even if
    /// it reads no input; keys typed just before a program in the daemon is let go
    /// still reach it.
    fn release_in_order(&self) -> bool {
        false
    }
    /// After the output ended: whether that was the connection to the program going
    /// rather than the program ending. Never for a local pty.
    fn lost(&self) -> bool {
        false
    }
    /// Whether the program reads a secret now: its terminal's echo is off with canonical
    /// input on ([`crate::reads_secret`]). `None` when that cannot be told. Called on the
    /// session's own threads, never the editor's: it may be a system call.
    fn reads_secret(&self) -> Option<bool> {
        None
    }
    /// The terminal's colours changed ([`Session::set_colors`]): a program that lives
    /// elsewhere is answered from there and is told too.
    fn colors(&self, _colors: &Colors) {}
    /// Whether the size is the program's side's to decide: a resize is only asked for
    /// ([`Control::resize`]), and the session's terminal takes the new size when the
    /// output stream says it was made ([`Control::take_resize`]), so that both terminals
    /// change size at the same point in the stream (the daemon's, TERM-0036).
    fn resizes_in_band(&self) -> bool {
        false
    }
    /// A size the other side applied at this point of the output: the reader resizes its
    /// terminal to it before it reads on. The output reader returns `Interrupted` when
    /// there is one.
    fn take_resize(&self) -> Option<PtySize> {
        None
    }
}

impl Control for PtyControl {
    fn resize(&self, size: PtySize) -> io::Result<()> {
        PtyControl::resize(self, size)
    }

    fn signal(&self, signal: Signal) -> io::Result<()> {
        PtyControl::signal(self, signal)
    }

    fn kill(&self) {
        PtyControl::kill(self);
    }

    fn wait(&self) -> Option<i32> {
        PtyControl::wait(self)
    }

    fn reads_secret(&self) -> Option<bool> {
        PtyControl::reads_secret(self)
    }
}

/// The program's side of a session.
pub struct SessionIo {
    /// What the program writes. Reading blocks; 0 or an error means it closed the pty.
    pub output: Box<dyn Read + Send>,
    /// The program's input.
    pub input: Box<dyn Write + Send>,
    pub control: Arc<dyn Control>,
}

#[derive(Debug, Clone)]
pub struct SessionOptions {
    pub cols: u16,
    pub rows: u16,
    /// Lines of scrollback kept as text and in the terminal.
    pub scrollback_lines: usize,
    pub scrollback_bytes: usize,
    /// Reported to programs that ask (XTGETTCAP `TN`); should match `TERM`.
    pub terminfo: String,
    /// The default colours and palette; the library's own (dark) without.
    pub colors: Option<Colors>,
    /// Whether the terminal answers the program's queries (cursor position, colours,
    /// device attributes). Off for a session whose program is answered elsewhere: in
    /// the daemon of terminal sessions, whose own terminal sees every byte first
    /// (TERM-0027).
    pub answer: bool,
}

impl Default for SessionOptions {
    fn default() -> SessionOptions {
        SessionOptions {
            cols: 80,
            rows: 24,
            scrollback_lines: DEFAULT_SCROLLBACK_LINES,
            scrollback_bytes: DEFAULT_SCROLLBACK_BYTES,
            terminfo: "xterm-256color".to_owned(),
            colors: None,
            answer: true,
        }
    }
}

/// A line that went into the scrollback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryLine {
    pub text: String,
    pub prompt: RowPrompt,
    /// The text runs on into the next line ([`GridRow::runs_on`]).
    pub runs_on: bool,
}

/// The modes that change what the editor sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modes {
    /// Mode 2004: pastes are bracketed.
    pub bracketed_paste: bool,
    /// Mode 1004: the program wants focus reports.
    pub focus_events: bool,
    /// A full-screen program is on the alternate screen.
    pub alternate_screen: bool,
    /// Which mouse events the program asked to be told of (modes 9, 1000, 1002, 1003).
    pub mouse: MouseTracking,
    /// How it wants them written (modes 1005, 1006, 1015, 1016).
    pub mouse_format: MouseFormat,
    /// Mode 1007: on the alternate screen, the wheel is sent as arrow keys when the
    /// program does not take mouse events (on unless the program turns it off).
    pub alternate_scroll: bool,
}

/// The mouse events a program takes: what the last of modes 9, 1000, 1002 and 1003 it set
/// says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MouseTracking {
    #[default]
    None,
    /// Mode 9: presses of the three buttons only; never the wheel.
    X10,
    /// Mode 1000: presses and releases, the wheel included.
    Normal,
    /// Mode 1002: also motion with a button down.
    Button,
    /// Mode 1003: all motion.
    Any,
}

/// How mouse events are written for a program.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MouseFormat {
    /// `CSI M` and three bytes, each 32 more than the value (columns and rows to 223).
    #[default]
    X10,
    /// Mode 1005: as X10, with columns and rows as UTF-8 characters.
    Utf8,
    /// Mode 1006: `CSI < button ; column ; row M`.
    Sgr,
    /// Mode 1015: `CSI button+32 ; column ; row M`.
    Urxvt,
    /// Mode 1016: as SGR, in pixels.
    SgrPixels,
}

impl Modes {
    /// What a turn of the wheel by one step writes to the program when it takes mouse
    /// events: button 64 (up) or 65 (down) pressed at cell (`col`, `row`), from 0, or at
    /// pixel (`px`, `py`) for mode 1016. Empty when the program takes no wheel events.
    pub fn encode_wheel(self, up: bool, col: u16, row: u16, (px, py): (u32, u32)) -> Vec<u8> {
        if matches!(self.mouse, MouseTracking::None | MouseTracking::X10) {
            return Vec::new();
        }
        let button: u32 = if up { 64 } else { 65 };
        let (x, y) = (u32::from(col) + 1, u32::from(row) + 1);
        match self.mouse_format {
            MouseFormat::Sgr => format!("\x1b[<{button};{x};{y}M").into_bytes(),
            MouseFormat::SgrPixels => format!("\x1b[<{button};{};{}M", px + 1, py + 1).into_bytes(),
            MouseFormat::Urxvt => format!("\x1b[{};{x};{y}M", button + 32).into_bytes(),
            MouseFormat::X10 => {
                let mut out = b"\x1b[M".to_vec();
                for value in [button, x, y] {
                    out.push(u8::try_from((value + 32).min(255)).unwrap_or(255));
                }
                out
            }
            MouseFormat::Utf8 => {
                let mut out = b"\x1b[M".to_vec();
                for value in [button, x, y] {
                    let c = char::from_u32((value + 32).min(2047)).unwrap_or(' ');
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                }
                out
            }
        }
    }
}

/// What changed since the last [`Session::take_update`].
#[derive(Debug, Clone, Default)]
pub struct Update {
    /// The grid's generation now.
    pub generation: u64,
    /// The viewport rows that changed, top to bottom; every row after `resized`.
    pub rows: Vec<u16>,
    /// The number of rows or columns changed.
    pub resized: bool,
    /// Lines that went into the scrollback, oldest first.
    pub history: Vec<HistoryLine>,
    /// The scrollback was taken again as a whole (or cleared): drop the lines kept so far
    /// before adding `history`.
    pub history_reset: bool,
    /// The scrollback was taken again and began with lines the editor has: after
    /// `history_reset` and before `history` is added, the newest this many lines kept so
    /// far are taken back (they were not what the scrollback has there)...
    pub history_retract: usize,
    /// ... and then only the newest this many of the lines kept are kept. `None` keeps
    /// them all.
    pub history_keep: Option<usize>,
    pub prompt_events: Vec<PromptEvent>,
    /// Bells and desktop notifications, in order.
    pub attention: Vec<Attention>,
    /// The title, when it changed.
    pub title: Option<String>,
    /// The working directory the shell reported (OSC 7), when it changed.
    pub pwd: Option<String>,
    pub modes: Modes,
    /// The program ended, with its exit code (`None` for a signal). Reported once.
    pub exited: Option<Option<i32>>,
    /// With `exited`: the connection to a program elsewhere went, and the program may
    /// still run ([`Control::lost`]).
    pub lost: bool,
}

/// What a session has done so far.
#[derive(Debug, Clone, Copy, Default)]
pub struct SessionStats {
    pub bytes: u64,
    pub chunks: u64,
    /// Looks at the screen that reached the published copy.
    pub publishes: u64,
    /// Times the whole scrollback was taken again.
    pub resyncs: u64,
    /// The longest time the reader held the terminal's lock for one chunk (parse and,
    /// when due, the look at the screen and the merge).
    pub max_chunk_hold: Duration,
    /// The longest resync.
    pub max_resync: Duration,
    /// The terminal's memory when last measured (at a resync, or every 64 looks).
    pub terminal_bytes: u64,
    /// Lines waiting for the editor.
    pub history_waiting: usize,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The reader's side: the terminal and what the last look saw.
struct State {
    terminal: Terminal,
    /// The rows of the last look, with their ids.
    rows: Vec<Arc<GridRow>>,
    ids: Vec<RowId>,
    screen: Screen,
    scrollback: usize,
    /// More scrolled by than a look could follow: the scrollback is to be taken again.
    gap: bool,
    /// The generation of the last look; the published grid's.
    generation: u64,
    /// A hash of each line of the scrollback the editor has or is sent ([`line_hash`]),
    /// oldest first, at most `scrollback_lines`: what a resync compares the scrollback
    /// with, so that the editor is sent only the lines it lacks.
    sent: VecDeque<u64>,
    last_resync: Option<Instant>,
    last_look: Instant,
    /// When the last output arrived.
    last_output: Instant,
    held_since: Option<Instant>,
    /// Every row is to be copied at the next look (after a resize).
    all: bool,
    title: String,
    pwd: String,
    prompts: Vec<PromptEvent>,
    attention: Vec<Attention>,
    looks: u64,
}

/// The editor's side: the latest copy, and what the editor has not taken yet.
struct Published {
    grid: Grid,
    taken: u64,
    resized: bool,
    history: VecDeque<HistoryLine>,
    history_reset: bool,
    /// [`Update::history_retract`] and [`Update::history_keep`] of the lines the editor
    /// took before `history`.
    history_retract: usize,
    history_keep: Option<usize>,
    prompts: Vec<PromptEvent>,
    attention: Vec<Attention>,
    title: Option<String>,
    pwd: Option<String>,
    modes: Modes,
    encoder: KeyEncoder,
    exited: Option<Option<i32>>,
    lost: bool,
    ended: bool,
    stats: SessionStats,
}

struct Shared {
    state: Mutex<State>,
    published: Mutex<Published>,
    wake_pending: AtomicBool,
    waker: Option<Waker>,
    /// The reader left a gap that the writer thread is to resync after the interval.
    resync_due: AtomicBool,
    /// Output came in since the last look: the writer thread looks when the interval is
    /// up, unless the reader looked first.
    look_due: AtomicBool,
    scrollback_lines: usize,
    answer: bool,
    /// The program read a secret at the last look at the terminal's settings.
    secret: AtomicBool,
    /// The editor wants the settings looked at every [`SECRET_POLL`] (the focused
    /// terminal's).
    watched: AtomicBool,
    /// When the settings were last looked at.
    secret_checked: Mutex<Option<Instant>>,
}

impl Shared {
    /// Look at whether the program reads a secret, and wake the editor when that changed.
    fn check_secret(&self, control: &dyn Control) {
        *lock(&self.secret_checked) = Some(Instant::now());
        let now = control.reads_secret().unwrap_or(false);
        if self.secret.swap(now, Ordering::AcqRel) != now {
            self.wake();
        }
    }

    /// Whether the writer thread is to look at the settings every [`SECRET_POLL`].
    fn polls_secret(&self) -> bool {
        self.watched.load(Ordering::Acquire) || self.secret.load(Ordering::Acquire)
    }

    fn wake(&self) {
        if !self.wake_pending.swap(true, Ordering::AcqRel) {
            if let Some(waker) = &self.waker {
                waker();
            }
        }
    }
}

enum Message {
    Bytes(Vec<u8>),
    Resize(PtySize),
    Colors(Colors),
    /// Look at the clock: a resync may be due.
    Tick,
    /// The session was dropped: let go of the program after what came before.
    Release,
}

/// A program on a pty and the terminal it writes to.
pub struct Session {
    shared: Arc<Shared>,
    messages: Sender<Message>,
    control: Arc<dyn Control>,
    size: Mutex<(u16, u16)>,
}

impl Session {
    /// Start `command` on a new pty and a session for it.
    pub fn spawn(
        command: std::process::Command,
        options: SessionOptions,
        waker: Option<Waker>,
    ) -> io::Result<Session> {
        let pty = Pty::spawn(command, PtySize::cells(options.cols, options.rows))?;
        let (output, input, control) = pty.into_parts()?;
        Session::start(
            SessionIo {
                output: Box::new(output),
                input: Box::new(input),
                control: Arc::new(control),
            },
            options,
            waker,
        )
        .map_err(|error| io::Error::other(error.to_string()))
    }

    /// A session for a program that is already running: its threads start here.
    pub fn start(
        io: SessionIo,
        options: SessionOptions,
        waker: Option<Waker>,
    ) -> Result<Session, Error> {
        let terminal = Terminal::new(options.cols.max(1), options.rows.max(1))?;
        Session::start_with(terminal, io, options, waker)
    }

    /// A session that goes on from `terminal` as it is: one brought back from a snapshot
    /// ([`Terminal::restore`]) of a program that runs elsewhere, whose further output
    /// `io` gives. Its screen and scrollback are in the first update. The size is the
    /// terminal's; `options.cols` and `rows` are not used.
    pub fn start_restored(
        terminal: Terminal,
        io: SessionIo,
        options: SessionOptions,
        waker: Option<Waker>,
    ) -> Result<Session, Error> {
        let (cols, rows) = terminal.size();
        Session::start_with(
            terminal,
            io,
            SessionOptions {
                cols,
                rows,
                ..options
            },
            waker,
        )
    }

    fn start_with(
        mut terminal: Terminal,
        io: SessionIo,
        options: SessionOptions,
        waker: Option<Waker>,
    ) -> Result<Session, Error> {
        terminal.set_scrollback_limit(options.scrollback_lines, options.scrollback_bytes)?;
        terminal.set_terminfo_name(&options.terminfo)?;
        if let Some(colors) = &options.colors {
            terminal.set_colors(colors)?;
        }
        let mut encoder = KeyEncoder::new()?;
        encoder.sync(&terminal);
        let state = State {
            terminal,
            rows: Vec::new(),
            ids: Vec::new(),
            screen: Screen::Primary,
            scrollback: 0,
            gap: false,
            generation: 0,
            sent: VecDeque::new(),
            last_resync: None,
            last_look: Instant::now(),
            last_output: Instant::now(),
            held_since: None,
            all: true,
            title: String::new(),
            pwd: String::new(),
            prompts: Vec::new(),
            attention: Vec::new(),
            looks: 0,
        };
        let published = Published {
            grid: Grid::default(),
            taken: 0,
            resized: false,
            history: VecDeque::new(),
            history_reset: false,
            history_retract: 0,
            history_keep: None,
            prompts: Vec::new(),
            attention: Vec::new(),
            title: None,
            pwd: None,
            modes: Modes::default(),
            encoder,
            exited: None,
            lost: false,
            ended: false,
            stats: SessionStats::default(),
        };
        let shared = Arc::new(Shared {
            state: Mutex::new(state),
            published: Mutex::new(published),
            wake_pending: AtomicBool::new(false),
            waker,
            resync_due: AtomicBool::new(false),
            look_due: AtomicBool::new(false),
            scrollback_lines: options.scrollback_lines,
            answer: options.answer,
            secret: AtomicBool::new(false),
            watched: AtomicBool::new(false),
            secret_checked: Mutex::new(None),
        });
        // The first look, so that the grid has its rows before any output. A restored
        // terminal has a scrollback already: it is taken as text, at once on the primary
        // screen and once the program is back there otherwise.
        {
            let mut state = lock(&shared.state);
            look(&shared, &mut state, true);
            if state.terminal.scrollback_rows() > 0 {
                if state.screen == Screen::Primary {
                    resync(&shared, &mut state);
                } else {
                    state.gap = true;
                    shared.resync_due.store(true, Ordering::Release);
                }
            }
        }
        let (messages, inbox) = channel::<Message>();
        let SessionIo {
            output,
            input,
            control,
        } = io;
        {
            let shared = shared.clone();
            let control = control.clone();
            let replies = messages.clone();
            std::thread::Builder::new()
                .name("edom-term-read".to_owned())
                .stack_size(256 * 1024)
                .spawn(move || read_loop(&shared, output, &replies, control.as_ref()))
                .map_err(|_| Error::OutOfMemory)?;
        }
        {
            let shared = shared.clone();
            let control = control.clone();
            std::thread::Builder::new()
                .name("edom-term-write".to_owned())
                .stack_size(256 * 1024)
                .spawn(move || write_loop(&shared, input, &inbox, control.as_ref()))
                .map_err(|_| Error::OutOfMemory)?;
        }
        Ok(Session {
            shared,
            messages,
            control,
            size: Mutex::new((options.cols.max(1), options.rows.max(1))),
        })
    }

    /// Put the rows that changed into `grid`, which holds what earlier calls put there
    /// (start with an empty one), and say what else happened. Returns `None` when nothing
    /// did. The rows are shared with the session, not copied. Never waits for the
    /// program; it may wait for the reader to finish merging one look, which moves
    /// pointers to rows.
    pub fn take_update(&self, grid: &mut Grid) -> Option<Update> {
        self.shared.wake_pending.store(false, Ordering::Release);
        let mut out = lock(&self.shared.published);
        let exited = if out.ended { out.exited.take() } else { None };
        let nothing = out.grid.generation == out.taken
            && out.history.is_empty()
            && !out.history_reset
            && out.history_retract == 0
            && out.history_keep.is_none()
            && out.prompts.is_empty()
            && out.attention.is_empty()
            && out.title.is_none()
            && out.pwd.is_none()
            && exited.is_none();
        if nothing {
            return None;
        }
        let resized = std::mem::take(&mut out.resized)
            || grid.rows.len() != out.grid.rows.len()
            || grid.cols != out.grid.cols;
        // The rows are shared, not copied: the editor's grid points at the rows the look
        // built.
        let mut rows = Vec::new();
        if resized {
            grid.rows.clone_from(&out.grid.rows);
            rows.extend(0..grid.rows.len() as u16);
        } else {
            for (y, row) in out.grid.rows.iter().enumerate() {
                if row.generation > out.taken {
                    grid.rows[y] = Arc::clone(row);
                    rows.push(y as u16);
                }
            }
        }
        grid.cols = out.grid.cols;
        grid.cursor = out.grid.cursor;
        grid.generation = out.grid.generation;
        grid.foreground = out.grid.foreground;
        grid.background = out.grid.background;
        grid.alternate_screen = out.grid.alternate_screen;
        out.taken = out.grid.generation;
        out.stats.history_waiting = 0;
        Some(Update {
            generation: out.grid.generation,
            rows,
            resized,
            history: out.history.drain(..).collect(),
            history_reset: std::mem::take(&mut out.history_reset),
            history_retract: std::mem::take(&mut out.history_retract),
            history_keep: out.history_keep.take(),
            prompt_events: std::mem::take(&mut out.prompts),
            attention: std::mem::take(&mut out.attention),
            title: out.title.take(),
            pwd: out.pwd.take(),
            modes: out.modes,
            lost: exited.is_some() && out.lost,
            exited,
        })
    }

    /// Whether there is something for [`Session::take_update`]: the waker was called and
    /// nobody took it yet.
    pub fn has_update(&self) -> bool {
        self.shared.wake_pending.load(Ordering::Acquire)
    }

    /// Send bytes to the program's input, as they are. Does not wait.
    pub fn write(&self, bytes: Vec<u8>) {
        if !bytes.is_empty() {
            let _ = self.messages.send(Message::Bytes(bytes));
        }
    }

    /// Send a key press, encoded by the modes the program set. Returns the bytes sent.
    pub fn key(&self, key: &KeyInput) -> Vec<u8> {
        let bytes = lock(&self.shared.published).encoder.encode(key);
        self.write(bytes.clone());
        bytes
    }

    /// Send pasted text, bracketed if the program asked for that.
    pub fn paste(&self, text: &str) {
        let bracketed = lock(&self.shared.published).modes.bracketed_paste;
        self.write(encode_paste(text, bracketed));
    }

    /// Report a focus change, if the program asked for focus reports.
    pub fn focus(&self, gained: bool) {
        if lock(&self.shared.published).modes.focus_events {
            self.write(encode_focus(gained));
        }
    }

    /// Whether the program read a secret (echo off, canonical input on) when its
    /// terminal's settings were last looked at: after each chunk of output, and every
    /// [`SECRET_POLL`] while the session is watched or a secret is being read. Reads a
    /// flag; never a system call on the caller's thread.
    pub fn reads_secret(&self) -> bool {
        self.shared.secret.load(Ordering::Acquire)
    }

    /// Have the terminal's settings looked at every [`SECRET_POLL`] (`true`, for the
    /// terminal that has the keyboard), or only after output and while a secret is read.
    /// A change of [`Session::reads_secret`] wakes the editor.
    pub fn watch_secret(&self, on: bool) {
        if self.shared.watched.swap(on, Ordering::AcqRel) != on && on {
            let _ = self.messages.send(Message::Tick);
        }
    }

    /// The modes as of the last look.
    pub fn modes(&self) -> Modes {
        lock(&self.shared.published).modes
    }

    /// Change the size of the terminal and of the pty. Done on the writer thread; returns
    /// at once. The program is told with `SIGWINCH`.
    pub fn resize(&self, cols: u16, rows: u16) {
        let (cols, rows) = (cols.max(1), rows.max(1));
        let mut size = lock(&self.size);
        if *size == (cols, rows) {
            return;
        }
        *size = (cols, rows);
        let _ = self
            .messages
            .send(Message::Resize(PtySize::cells(cols, rows)));
    }

    /// Change the default colours and the palette. Done on the writer thread; every row
    /// is looked at again, so the next update carries the new colours.
    pub fn set_colors(&self, colors: Colors) {
        let _ = self.messages.send(Message::Colors(colors));
    }

    /// The size last asked for, columns and rows.
    pub fn size(&self) -> (u16, u16) {
        *lock(&self.size)
    }

    /// Signal what runs in the terminal now (its foreground process group).
    pub fn signal(&self, signal: Signal) -> io::Result<()> {
        self.control.signal(signal)
    }

    /// Stop the program. Its output ends and the session reports the exit.
    pub fn kill(&self) {
        self.control.kill();
    }

    /// Whether the program's output has ended and it was reaped.
    pub fn ended(&self) -> bool {
        lock(&self.shared.published).ended
    }

    pub fn stats(&self) -> SessionStats {
        let out = lock(&self.shared.published);
        let mut stats = out.stats;
        stats.history_waiting = out.history.len();
        stats
    }

    /// The address of the hyperlink at a cell of the whole screen (scrollback first), for
    /// a row that has scrolled out of the viewport. Takes the terminal's lock: for a
    /// command, not for every frame.
    pub fn hyperlink_in_screen(&self, x: u16, y: u32) -> Option<String> {
        lock(&self.shared.state)
            .terminal
            .hyperlink(crate::Point::screen(x, y))
    }

    /// Rows in the terminal's scrollback now. Takes the terminal's lock.
    pub fn scrollback_rows(&self) -> usize {
        lock(&self.shared.state).terminal.scrollback_rows()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // The reader sees the end of the output and reaps the program (or, for a program
        // that lives elsewhere, the end of the connection); the writer ends with the
        // channel. Neither is waited for here.
        if !self.control.release_in_order() || self.messages.send(Message::Release).is_err() {
            self.control.release();
        }
    }
}

/// Look at the screen and merge what changed into the published copy. Called with the
/// terminal's lock held.
fn look(shared: &Shared, state: &mut State, all: bool) {
    let all = all || std::mem::take(&mut state.all);
    let frame = state.terminal.frame(all);
    let screen = state.terminal.screen();
    let scrollback = state.terminal.scrollback_rows();
    state.looks += 1;

    // Rows that went into the scrollback since the last look.
    let mut history: Vec<HistoryLine> = Vec::new();
    let mut reset = false;
    let following = screen == Screen::Primary
        && state.screen == Screen::Primary
        && !state.ids.is_empty()
        && frame.cols as usize == state.rows.first().map_or(0, |r| r.cells.len());
    if scrollback == 0 && state.scrollback > 0 {
        // The scrollback was erased (CSI 3 J, or a reset).
        reset = true;
        state.gap = false;
    } else if following {
        let old: HashMap<RowId, usize> = state
            .ids
            .iter()
            .enumerate()
            .map(|(i, id)| (*id, i))
            .collect();
        let shift = frame
            .rows
            .iter()
            .enumerate()
            .find_map(|(j, row)| old.get(&row.id).map(|&i| i as isize - j as isize));
        let grew = scrollback.saturating_sub(state.scrollback);
        match shift {
            Some(s) if s > 0 => {
                let s = s as usize;
                // Below the limit the scrollback grows by what went into it; a scroll
                // inside a scrolling region does not reach it.
                let near_limit = state.scrollback + s >= shared.scrollback_lines;
                let went = if scrollback < state.scrollback || near_limit {
                    s
                } else {
                    s.min(grew)
                };
                history.extend(state.rows.iter().take(went).map(|row| HistoryLine {
                    text: row.line().to_owned(),
                    prompt: row.prompt,
                    runs_on: row.runs_on(),
                }));
            }
            Some(_) => {}
            None if grew > 0 || scrollback < state.scrollback => {
                // Everything on the screen went, and more: follow up with a resync.
                history.extend(state.rows.iter().map(|row| HistoryLine {
                    text: row.line().to_owned(),
                    prompt: row.prompt,
                    runs_on: row.runs_on(),
                }));
                state.gap = true;
                shared.resync_due.store(true, Ordering::Release);
            }
            None => {}
        }
    }

    // What the editor is sent, as the next resync compares it.
    if reset {
        state.sent.clear();
    }
    state.sent.extend(history.iter().map(line_hash));
    let excess = state.sent.len().saturating_sub(shared.scrollback_lines);
    if excess > 0 {
        state.sent.drain(..excess);
    }

    // The rows as they are now, each built once, in this look's generation, and shared
    // from here on.
    let generation = state.generation + 1;
    state.generation = generation;
    let resized = frame.rows.len() != state.rows.len()
        || state.rows.first().map(|r| r.cells.len()) != Some(frame.cols as usize);
    if resized {
        let blank = Arc::new(GridRow {
            generation,
            ..GridRow::default()
        });
        state.rows = vec![blank; frame.rows.len()];
    }
    let mut changed: Vec<usize> = Vec::new();
    state.ids.clear();
    for (y, row) in frame.rows.into_iter().enumerate() {
        state.ids.push(row.id);
        if let Some(mut content) = row.row {
            content.generation = generation;
            state.rows[y] = Arc::new(content);
            changed.push(y);
        }
    }
    state.screen = screen;
    state.scrollback = scrollback;
    state.last_look = Instant::now();
    let title = state.terminal.title();
    let pwd = state.terminal.pwd();
    let title_changed = title != state.title;
    let pwd_changed = pwd != state.pwd;
    if title_changed {
        state.title.clone_from(&title);
    }
    if pwd_changed {
        state.pwd.clone_from(&pwd);
    }
    let terminal = &state.terminal;
    let mouse = if terminal.mode(1003, false) {
        MouseTracking::Any
    } else if terminal.mode(1002, false) {
        MouseTracking::Button
    } else if terminal.mode(1000, false) {
        MouseTracking::Normal
    } else if terminal.mode(9, false) {
        MouseTracking::X10
    } else {
        MouseTracking::None
    };
    let mouse_format = if terminal.mode(1016, false) {
        MouseFormat::SgrPixels
    } else if terminal.mode(1006, false) {
        MouseFormat::Sgr
    } else if terminal.mode(1015, false) {
        MouseFormat::Urxvt
    } else if terminal.mode(1005, false) {
        MouseFormat::Utf8
    } else {
        MouseFormat::X10
    };
    let modes = Modes {
        bracketed_paste: terminal.mode(2004, false),
        focus_events: terminal.mode(1004, false),
        alternate_screen: screen == Screen::Alternate,
        mouse,
        mouse_format,
        alternate_scroll: terminal.mode(1007, false),
    };
    let memory = (state.looks % 64 == 1).then(|| state.terminal.memory_bytes());
    let prompts = std::mem::take(&mut state.prompts);
    let attention = std::mem::take(&mut state.attention);

    let mut out = lock(&shared.published);
    out.grid.generation = generation;
    if resized || out.grid.rows.len() != state.rows.len() {
        out.grid.rows.clone_from(&state.rows);
        // Every row counts as changed now. Only a row this look did not read (which a
        // resize never leaves) is copied for that.
        for row in &mut out.grid.rows {
            if row.generation != generation {
                Arc::make_mut(row).generation = generation;
            }
        }
        out.resized = true;
    } else {
        for y in changed {
            out.grid.rows[y] = Arc::clone(&state.rows[y]);
        }
    }
    out.grid.cols = frame.cols;
    out.grid.cursor = frame.cursor;
    out.grid.foreground = frame.foreground;
    out.grid.background = frame.background;
    out.grid.alternate_screen = modes.alternate_screen;
    if reset {
        out.history.clear();
        out.history_reset = true;
        out.history_retract = 0;
        out.history_keep = None;
    }
    out.history.extend(history);
    let excess = out.history.len().saturating_sub(shared.scrollback_lines);
    if excess > 0 {
        out.history.drain(..excess);
    }
    out.prompts.extend(prompts);
    let excess = out.prompts.len().saturating_sub(PROMPT_EVENTS_KEPT);
    if excess > 0 {
        out.prompts.drain(..excess);
    }
    out.attention.extend(attention);
    let excess = out.attention.len().saturating_sub(PROMPT_EVENTS_KEPT);
    if excess > 0 {
        out.attention.drain(..excess);
    }
    if title_changed {
        out.title = Some(title);
    }
    if pwd_changed {
        out.pwd = Some(pwd);
    }
    out.modes = modes;
    out.encoder.sync(&state.terminal);
    out.stats.publishes += 1;
    if let Some(memory) = memory {
        out.stats.terminal_bytes = memory;
    }
    drop(out);
    shared.wake();
}

/// Take the whole scrollback again from the terminal, then look. Called with the
/// terminal's lock held, on the primary screen.
fn resync(shared: &Shared, state: &mut State) {
    let started = Instant::now();
    let rows = state.terminal.scrollback_rows();
    let text = state.terminal.plain_text();
    let keep = rows.min(shared.scrollback_lines);
    let mut lines: Vec<HistoryLine> = text
        .split('\n')
        .take(rows)
        .skip(rows - keep)
        .map(|line| HistoryLine {
            text: line.trim_end_matches(' ').to_owned(),
            prompt: RowPrompt::None,
            runs_on: false,
        })
        .collect();
    // Blank rows at the end of the scrollback leave no lines in the text.
    lines.resize(
        keep,
        HistoryLine {
            text: String::new(),
            prompt: RowPrompt::None,
            runs_on: false,
        },
    );
    let last_column = state.terminal.size().0.saturating_sub(1);
    for (i, line) in lines.iter_mut().enumerate() {
        let y = (rows - keep + i) as u32;
        if let Some(row) = state.terminal.row(Space::History, y) {
            line.prompt = row.prompt;
            // As `GridRow::runs_on` says of a row of the screen.
            line.runs_on = row.wrap
                && state
                    .terminal
                    .cell(crate::Point {
                        space: Space::History,
                        x: last_column,
                        y,
                    })
                    .is_some_and(|cell| {
                        cell.width != crate::Width::Narrow || !cell.text.trim().is_empty()
                    });
        }
    }
    state.gap = false;
    state.last_resync = Some(Instant::now());
    shared.resync_due.store(false, Ordering::Release);
    // What the editor has that begins the scrollback is kept; it is sent the rest.
    let hashes: Vec<u64> = lines.iter().map(line_hash).collect();
    let (dropped, kept) = align(&state.sent, &hashes);
    let retract = state.sent.len() - dropped - kept;
    {
        let mut out = lock(&shared.published);
        if kept == 0 {
            out.history.clear();
            out.history.extend(lines);
            out.history_reset = true;
            out.history_retract = 0;
            out.history_keep = None;
        } else if dropped > 0 || retract > 0 || kept < lines.len() {
            out.take_back(retract, kept);
            out.history.extend(lines.into_iter().skip(kept));
        }
        out.stats.resyncs += 1;
        out.stats.max_resync = out.stats.max_resync.max(started.elapsed());
        out.stats.terminal_bytes = state.terminal.memory_bytes();
    }
    state.sent = hashes.into();
    // The look that follows must not take the rows it sees leave as more history.
    state.ids.clear();
    look(shared, state, true);
}

/// What a resync compares lines by: their text and prompt mark.
fn line_hash(line: &HistoryLine) -> u64 {
    let mut hasher = DefaultHasher::new();
    line.text.hash(&mut hasher);
    let prompt: u8 = match line.prompt {
        RowPrompt::None => 0,
        RowPrompt::Prompt => 1,
        RowPrompt::Continuation => 2,
    };
    prompt.hash(&mut hasher);
    hasher.finish()
}

/// How the scrollback now (`new`) takes up from the lines the editor was sent (`old`):
/// `(dropped, kept)` such that the `kept` lines of `old` after its first `dropped` are the
/// first `kept` of `new`, with as many kept as are found. The editor then takes back the
/// lines of `old` after those, keeps the newest `kept`, and is sent the rest of `new`.
///
/// Only a `dropped` of at least `old.len() - new.len()` is looked at, so that what is
/// taken back is never more than what is sent: an editor that keeps fewer lines than the
/// session (its limit was lowered) then still ends with the newest lines of `new`. The
/// search gives up after a few times the lines' number of comparisons (a scrollback of
/// one line repeated); every answer is right, a later one only keeps more.
fn align(old: &VecDeque<u64>, new: &[u64]) -> (usize, usize) {
    let (s, l) = (old.len(), new.len());
    let mut best = (s, 0);
    let Some(&first) = new.first() else {
        return best;
    };
    let mut budget = 4 * (s + l) + 64;
    for dropped in s.saturating_sub(l)..s {
        let most = s - dropped;
        if most <= best.1 || budget == 0 {
            break;
        }
        budget -= 1;
        if old[dropped] != first {
            continue;
        }
        let most = most.min(l);
        let mut kept = 1;
        while kept < most && old[dropped + kept] == new[kept] {
            kept += 1;
        }
        budget = budget.saturating_sub(kept);
        if kept > best.1 {
            best = (dropped, kept);
        }
        if dropped + kept == s {
            // All the rest of `old` is kept: nothing later keeps more.
            break;
        }
    }
    best
}

impl Published {
    /// Before lines a resync sends: take back the newest `retract` lines the editor has
    /// or is sent, then keep the newest `keep` of those left ([`take_back`]).
    fn take_back(&mut self, retract: usize, keep: usize) {
        take_back(
            &mut self.history,
            (&mut self.history_retract, &mut self.history_keep),
            retract,
            keep,
        );
    }
}

/// Take back the newest `retract` of the lines the editor took and the lines `waiting`
/// for it, then keep the newest `keep` of those left. The lines still waiting are changed
/// here; what reaches the lines the editor took is added to what it is to do to them
/// first (`taken`: [`Update::history_retract`] and [`Update::history_keep`]).
fn take_back<T>(
    waiting: &mut VecDeque<T>,
    taken: (&mut usize, &mut Option<usize>),
    retract: usize,
    keep: usize,
) {
    let (taken_retract, taken_keep) = taken;
    let count = waiting.len();
    if retract <= count {
        waiting.truncate(count - retract);
    } else {
        // Taking back `more` after keeping `k` is taking them back first and keeping
        // `k - more`.
        let more = retract - count;
        waiting.clear();
        *taken_retract += more;
        *taken_keep = taken_keep.map(|k| k.saturating_sub(more));
    }
    let count = waiting.len();
    if count >= keep {
        waiting.drain(..count - keep);
        *taken_keep = Some(0);
    } else {
        let older = keep - count;
        *taken_keep = Some(taken_keep.map_or(older, |k| k.min(older)));
    }
}

fn resync_allowed(state: &State) -> bool {
    state.screen == Screen::Primary
        && state.last_output.elapsed() >= RESYNC_QUIET
        && state
            .last_resync
            .is_none_or(|at| at.elapsed() >= RESYNC_INTERVAL)
}

fn read_loop(
    shared: &Shared,
    mut output: Box<dyn Read + Send>,
    replies: &Sender<Message>,
    control: &dyn Control,
) {
    let mut buf = vec![0u8; READ_CHUNK];
    loop {
        let read = output.read(&mut buf);
        if let Some(size) = control.take_resize() {
            let mut state = lock(&shared.state);
            resize_terminal(shared, &mut state, size);
        }
        let n = match read {
            Ok(0) => break,
            Ok(n) => n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                // A daemon's word on a password read comes this way.
                shared.check_secret(control);
                continue;
            }
            // EIO: the program and everything it started closed the terminal.
            Err(_) => break,
        };
        let started = Instant::now();
        let mut state = lock(&shared.state);
        state.last_output = started;
        state.terminal.feed(&buf[..n]);
        let answer = state.terminal.take_replies();
        if !answer.is_empty() && shared.answer {
            let _ = replies.send(Message::Bytes(answer));
        }
        let prompts = state.terminal.take_prompt_events();
        let attention = state.terminal.take_attention();
        let had_prompts = !prompts.is_empty() || !attention.is_empty();
        state.prompts.extend(prompts);
        state.attention.extend(attention);
        let held = if state.terminal.render_held() {
            let since = *state.held_since.get_or_insert_with(Instant::now);
            since.elapsed() < HOLD_LIMIT
        } else {
            state.held_since = None;
            false
        };
        // Look at most every PUBLISH_INTERVAL. Output that comes sooner after a look is
        // shown by the writer thread when the interval is up, unless more output comes
        // first; so the last of a burst is never left unshown.
        let due = state.last_look.elapsed() >= PUBLISH_INTERVAL;
        if held {
            // The writer thread looks again when the hold has gone on too long.
            shared.look_due.store(true, Ordering::Release);
            let _ = replies.send(Message::Tick);
        } else if due || had_prompts {
            shared.look_due.store(false, Ordering::Release);
            look(shared, &mut state, false);
        } else if !shared.look_due.swap(true, Ordering::AcqRel) {
            let _ = replies.send(Message::Tick);
        }
        if state.gap {
            // The writer thread takes the scrollback again once the interval is up.
            shared.resync_due.store(true, Ordering::Release);
            let _ = replies.send(Message::Tick);
        }
        drop(state);
        control_secret_after_output(shared, control);
        let took = started.elapsed();
        let mut out = lock(&shared.published);
        out.stats.bytes += n as u64;
        out.stats.chunks += 1;
        out.stats.max_chunk_hold = out.stats.max_chunk_hold.max(took);
    }
    // The output ended: show the last of it, then reap the program.
    {
        let mut state = lock(&shared.state);
        state.held_since = None;
        if state.gap && state.screen == Screen::Primary {
            resync(shared, &mut state);
        } else {
            look(shared, &mut state, false);
        }
    }
    // A program that ended reads nothing.
    shared.secret.store(false, Ordering::Release);
    let code = control.wait();
    {
        let mut out = lock(&shared.published);
        out.exited = Some(code);
        out.lost = control.lost();
        out.ended = true;
    }
    shared.wake();
}

fn write_loop(
    shared: &Shared,
    mut input: Box<dyn Write + Send>,
    inbox: &std::sync::mpsc::Receiver<Message>,
    control: &dyn Control,
) {
    let mut broken = false;
    loop {
        let deadline = next_deadline(shared);
        let message = if let Some(wait) = deadline {
            match inbox.recv_timeout(wait) {
                Ok(message) => Some(message),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        } else {
            match inbox.recv() {
                Ok(message) => Some(message),
                Err(_) => return,
            }
        };
        match message {
            Some(Message::Bytes(bytes)) => {
                // A program that stopped reading its input stops this thread here, and
                // only this thread.
                if !broken && (input.write_all(&bytes).is_err() || input.flush().is_err()) {
                    broken = true;
                }
            }
            Some(Message::Resize(size)) => {
                if control.resizes_in_band() {
                    // Asked for; the reader resizes when the answer comes in the stream.
                    let _ = control.resize(size);
                } else {
                    let mut state = lock(&shared.state);
                    resize_terminal(shared, &mut state, size);
                    let _ = control.resize(size);
                }
            }
            Some(Message::Colors(colors)) => {
                let mut state = lock(&shared.state);
                let _ = state.terminal.set_colors(&colors);
                control.colors(&colors);
                look(shared, &mut state, true);
            }
            Some(Message::Release) => {
                control.release();
                return;
            }
            Some(Message::Tick) | None => {}
        }
        if shared.polls_secret() && secret_poll_wait(shared).is_zero() {
            shared.check_secret(control);
        }
        if shared.look_due.load(Ordering::Acquire) || shared.resync_due.load(Ordering::Acquire) {
            let mut state = lock(&shared.state);
            if !state.gap {
                shared.resync_due.store(false, Ordering::Release);
            }
            let held = state.terminal.render_held()
                && state
                    .held_since
                    .is_some_and(|since| since.elapsed() < HOLD_LIMIT);
            let look_now = shared.look_due.load(Ordering::Acquire)
                && !held
                && state.last_look.elapsed() >= PUBLISH_INTERVAL;
            if state.gap && resync_allowed(&state) && !held {
                shared.look_due.store(false, Ordering::Release);
                resync(shared, &mut state);
            } else if look_now {
                shared.look_due.store(false, Ordering::Release);
                look(shared, &mut state, false);
            }
        }
    }
}

/// Resize the session's terminal and take its rows again.
fn resize_terminal(shared: &Shared, state: &mut State, size: PtySize) {
    let _ = state.terminal.resize(size.cols, size.rows, 0, 0);
    // Reflow moves rows between the screen and the scrollback.
    state.ids.clear();
    if state.screen == Screen::Primary && state.terminal.screen() == Screen::Primary {
        resync(shared, state);
    } else {
        look(shared, state, true);
    }
}

/// How long the writer thread may wait for a message before a look or a resync is due:
/// `None` when neither is.
fn next_deadline(shared: &Shared) -> Option<Duration> {
    let secret = shared.polls_secret().then(|| secret_poll_wait(shared));
    let others = output_deadline(shared);
    match (secret, others) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// How long until the terminal's settings are to be looked at again.
fn secret_poll_wait(shared: &Shared) -> Duration {
    lock(&shared.secret_checked).map_or(Duration::ZERO, |at| {
        SECRET_POLL.saturating_sub(at.elapsed())
    })
}

/// After a chunk of output: look at the terminal's settings, at most every
/// [`SECRET_POLL`] while output floods, so that a flood costs no system call per chunk.
fn control_secret_after_output(shared: &Shared, control: &dyn Control) {
    let due = lock(&shared.secret_checked).is_none_or(|at| at.elapsed() >= SECRET_POLL / 10);
    if due {
        shared.check_secret(control);
    }
}

/// The deadline of a look or a resync the output made due.
fn output_deadline(shared: &Shared) -> Option<Duration> {
    let look = shared.look_due.load(Ordering::Acquire);
    let resync = shared.resync_due.load(Ordering::Acquire);
    if !look && !resync {
        return None;
    }
    let state = lock(&shared.state);
    let mut wait = Duration::MAX;
    if look {
        let after_look = PUBLISH_INTERVAL.saturating_sub(state.last_look.elapsed());
        let after_hold = state
            .held_since
            .filter(|_| state.terminal.render_held())
            .map_or(Duration::ZERO, |since| {
                HOLD_LIMIT.saturating_sub(since.elapsed())
            });
        wait = wait.min(after_look.max(after_hold));
    }
    if resync && state.gap {
        let interval = state.last_resync.map_or(Duration::ZERO, |at| {
            RESYNC_INTERVAL.saturating_sub(at.elapsed())
        });
        let quiet = RESYNC_QUIET.saturating_sub(state.last_output.elapsed());
        wait = wait.min(interval.max(quiet));
    }
    Some(if wait == Duration::MAX {
        Duration::ZERO
    } else {
        wait
    })
}

#[cfg(test)]
mod tests {
    use super::{align, take_back};
    use std::collections::VecDeque;

    #[test]
    fn a_resync_keeps_the_lines_that_begin_the_scrollback() {
        let deque = |v: &[u64]| v.iter().copied().collect::<VecDeque<u64>>();
        // The editor has the start, then lines a flood left out.
        assert_eq!(align(&deque(&[1, 2, 3]), &[1, 2, 3, 4]), (0, 3));
        assert_eq!(align(&deque(&[1, 2, 3, 9, 9]), &[1, 2, 3, 4, 5, 6]), (0, 3));
        // The oldest went at the limit.
        assert_eq!(align(&deque(&[1, 2, 3, 4]), &[3, 4, 5]), (2, 2));
        // Nothing in common, nothing sent before, nothing now.
        assert_eq!(align(&deque(&[1, 2]), &[3, 4]), (2, 0));
        assert_eq!(align(&deque(&[]), &[3, 4]), (0, 0));
        assert_eq!(align(&deque(&[1, 2]), &[]), (2, 0));
        // Never more taken back than sent: from `old.len() - new.len()` on.
        assert_eq!(align(&deque(&[7, 7, 7]), &[7, 7]), (1, 2));
        assert_eq!(align(&deque(&[1, 2, 3, 4, 5]), &[1, 2]), (5, 0));
    }

    /// What the editor does with an update's history ([`super::Update`]).
    fn apply(lines: &mut Vec<u64>, retract: usize, keep: Option<usize>, added: &[u64]) {
        lines.truncate(lines.len().saturating_sub(retract));
        if let Some(keep) = keep {
            let excess = lines.len().saturating_sub(keep);
            lines.drain(..excess);
        }
        lines.extend_from_slice(added);
    }

    #[test]
    fn taking_back_lines_waiting_and_taken_is_taking_them_back_from_all() {
        for taken in 0..5u64 {
            for waiting in 0..5u64 {
                for (earlier_retract, earlier_keep) in [
                    (0, None),
                    (1, None),
                    (0, Some(2)),
                    (2, Some(1)),
                    (0, Some(0)),
                ] {
                    for retract in 0..=(taken + waiting) as usize {
                        for keep in 0..6 {
                            let editor: Vec<u64> = (0..taken).collect();
                            let queue: Vec<u64> = (100..100 + waiting).collect();
                            // Everything at once: the earlier edit, the waiting lines,
                            // then this one.
                            let mut expected = editor.clone();
                            apply(&mut expected, earlier_retract, earlier_keep, &queue);
                            apply(&mut expected, retract, Some(keep), &[]);
                            // Folded into what waits.
                            let mut deque: VecDeque<u64> = queue.iter().copied().collect();
                            let (mut r, mut k) = (earlier_retract, earlier_keep);
                            take_back(&mut deque, (&mut r, &mut k), retract, keep);
                            let mut got = editor;
                            let rest: Vec<u64> = deque.into_iter().collect();
                            apply(&mut got, r, k, &rest);
                            assert_eq!(
                                got, expected,
                                "taken {taken} waiting {waiting} earlier \
                                 ({earlier_retract}, {earlier_keep:?}) retract {retract} \
                                 keep {keep}"
                            );
                        }
                    }
                }
            }
        }
    }
}
