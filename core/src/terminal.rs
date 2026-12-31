//! Terminals: buffers whose text is what a program on a pseudo-terminal shows
//! (docs/design/decisions/terminal.md, TERM-0007 stages 2 and 4 to 7).
//!
//! [`Editor::open_terminal`] starts the shell through the process choke point
//! ([`crate::process`], `spawn_pty`, under its capability check) and gives it a
//! [`edom_terminal::Session`]: libghostty-vt's state, a reader thread that parses the
//! program's output and a writer thread that feeds its input. The buffer's text is the
//! terminal's scrollback followed by its screen, one line per row, mirrored into the tree
//! outside the undo log, the way a web page's mirror is ([`crate::web`]): the buffer is
//! read-only to edits, and each [`Editor::poll_background`] replaces only the rows that
//! changed and appends the lines that scrolled off. The scrollback kept is bounded
//! ([`Editor::set_terminal_scrollback`]).
//!
//! **What a renderer reads.** [`Editor::terminal_grid`] is the plain-data copy of the
//! visible rows, cells and cursor, with a generation per row; it is the copy the last poll
//! took, so reading it never waits for anything.
//!
//! **Keys.** While the terminal has the keyboard (evil's insert state in a terminal
//! buffer, or with evil off unless `terminal-normal-state` was run) only the layer
//! [`TERMINAL_INSERT_LAYER`] is consulted, and every other key resolves to
//! [`TERMINAL_PASS_KEY`], which encodes it with libghostty's key encoder (legacy or Kitty,
//! as the program asked) and sends it, so `describe-key` says where each key goes. ESC
//! goes to the program while a full-screen program is on the alternate screen, and leaves
//! insert state otherwise; `C-c C-n` always leaves it.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_protocol::{BufferId, Effect, Key, KeyChord, NamedKey, Value, WireError};
use edom_terminal::{
    Colors, Grid, GridCursor, GridRgb, KeyCode, KeyInput, Modes, RowPrompt, Session, SessionIo,
    SessionOptions, Update,
};

use crate::command::Command;
use crate::editor::Editor;
use crate::evil::EvilState;
use crate::focus::NODE_PRECEDENCE;
use crate::here;
use crate::keymap::{BindingTarget, KeyBinding, Lookup};
use crate::minibuffer::{AfterPrompt, Candidate, Prompt, PromptAction, BAD_INPUT};
use crate::process::{ProcessCommand, ProcessSignal, PtyHandle};
use crate::window::Direction;

mod remote;
mod sessions;
pub(crate) use remote::read_ssh_config_hosts;
pub use sessions::{LinkState, PtydConfig, TerminalClose, FOREGROUND_WAIT};

/// The context layer of a terminal buffer, in any input state.
pub const TERMINAL_LAYER: &str = "terminal";
/// The terminal layer of evil's normal state: the scrollback as text.
pub const TERMINAL_NORMAL_LAYER: &str = "terminal/normal";
/// The terminal layer of evil's visual state.
pub const TERMINAL_VISUAL_LAYER: &str = "terminal/visual";
/// The terminal layer when evil is off and the terminal does not have the keyboard.
pub const TERMINAL_EMACS_LAYER: &str = "terminal/emacs";
/// The keys edom keeps while the terminal has the keyboard. Every other key goes to the
/// program.
pub const TERMINAL_INSERT_LAYER: &str = "terminal/insert";
/// Precedence of the terminal layers: above evil's layers and the leader.
pub const TERMINAL_PRECEDENCE: i32 = NODE_PRECEDENCE + 10;
/// The command a key resolves to when it belongs to the program.
pub const TERMINAL_PASS_KEY: &str = "terminal-pass-key";
/// Error kind for a terminal that cannot be started, or a command that needs one.
pub const TERMINAL_ERROR: &str = "terminal-error";
/// What programs are told the terminal is (`TERM`).
pub const TERMINAL_TERM: &str = "xterm-256color";
/// The name of the default terminal buffer.
pub const TERMINAL_BUFFER: &str = "*terminal*";
/// The buffer `terminal-run` runs a command line in unless given another name.
pub const TERMINAL_RUN_BUFFER: &str = "*terminal-run*";
/// Scrollback lines a terminal buffer keeps unless set otherwise.
pub const TERMINAL_SCROLLBACK_LINES: usize = edom_terminal::DEFAULT_SCROLLBACK_LINES;
/// Lines that start an input prompt for the prompt jumps on `C-n` and `C-p`, besides the
/// shell's marks: `^ ?[>❯] `, which also finds the prompts of programs
/// such as Claude Code.
const PROMPT_MARKERS: [&str; 2] = ["> ", "❯ "];

/// The setting naming the programs whose ESC leaves insert state even on the alternate
/// screen: programs that read their own line and take the keyboard for themselves, and
/// whose own ESC (interrupt) is reached with ESC from normal state (TERM-0022). Empty
/// unless set: which programs these are is the user's configuration (TERM-0053).
pub const TERMINAL_ESCAPE_PROGRAMS: &str = "terminal-escape-programs";

/// Where ESC goes in insert state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Escape {
    /// To the program while it is on the alternate screen, unless the program in the
    /// foreground is one of the escape programs; else back to normal state.
    Auto,
    /// Always to the program.
    Program,
}

/// What a terminal buffer's mirror has cost so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TerminalStats {
    /// Updates applied to the buffer.
    pub updates: u64,
    /// Rows of the screen replaced in the buffer.
    pub rows_mirrored: u64,
    /// Lines added to the scrollback part of the buffer.
    pub history_lines: u64,
    /// Times the scrollback part was replaced as a whole.
    pub history_resets: u64,
    /// Time spent applying updates on the editor's thread: the copy from the session and
    /// the edits of the buffer.
    pub last_apply: Duration,
    pub max_apply: Duration,
    pub total_apply: Duration,
}

/// One terminal buffer.
struct TermBuf {
    session: Session,
    /// The pty's handle, to ask which program is in its foreground.
    pty: Arc<dyn PtyHandle>,
    /// Which terminal this is to its programs (`EDOM_TERMINAL`): how `edom-edit` says
    /// where it was started.
    serial: u64,
    grid: Grid,
    /// The prompt marks of the scrollback lines in the buffer, oldest first; its length is
    /// the number of those lines.
    history: VecDeque<RowPrompt>,
    /// Rows of the screen mirrored after the scrollback.
    screen_rows: usize,
    /// The name without the title.
    base: String,
    title: String,
    /// The working directory: where it started, then what the shell reports (OSC 7).
    dir: PathBuf,
    exited: Option<Option<i32>>,
    escape: Escape,
    modes: Modes,
    /// Set by [`Editor::set_terminal_size`]: wins over the size estimated from windows
    /// until the window layout changes.
    explicit: Option<(u16, u16, u64)>,
    /// With evil off: whether the program has the keyboard.
    typing: bool,
    /// Whether the program was last told it has the focus.
    focused: bool,
    /// The exit code of the last command the shell reported ending (OSC 133 `D`), and the
    /// command line if the shell sent it.
    last_command: Option<(Option<String>, Option<i32>)>,
    /// The command line of the command running now, if the shell sent it.
    running: Option<String>,
    /// When the command running now started (OSC 133 `C`), while it runs.
    running_since: Option<Instant>,
    /// The host the shell's last OSC 7 report named, when it is not this machine: a shell
    /// on another machine (after `ssh`).
    remote_host: Option<String>,
    /// While the program has the keyboard on the primary screen: the line the wheel
    /// scrolled the view back to, through the scrollback. A key for the program ends it.
    peek: Option<usize>,
    /// Since when its program has been waiting for the owner: it rang the bell while a
    /// program that reads its own line (one of the escape programs) was in
    /// the foreground, or asked for a desktop notification (OSC 9, OSC 777). Until a key
    /// goes to it.
    waiting: Option<Instant>,
    stats: TerminalStats,
    /// The session in the daemon, when the program lives there (TERM-0026).
    daemon: Option<sessions::DaemonTerm>,
    /// What closing the buffer was decided to do to such a program; the default
    /// ([`Editor::set_terminal_close_default`]) when nothing was.
    close: Option<TerminalClose>,
    /// Keep the buffer when the program exits ([`Editor::open_terminal_running`]).
    keep_on_exit: bool,
    /// The command line `terminal-run` gave it, if it was.
    command_line: Option<String>,
}

pub(crate) struct Terminals {
    map: HashMap<BufferId, TermBuf>,
    scrollback: usize,
    shell: Option<String>,
    pass_key: Arc<str>,
    colors: Colors,
    /// Whether a terminal's buffer goes when its program exits by itself.
    kill_on_exit: bool,
    /// The serial the next terminal gets (`EDOM_TERMINAL`).
    next_serial: u64,
    /// Terminals whose shell said a command ended, for the packages to hear of
    /// ([`crate::package::event::TerminalCommandEnd`]).
    ended: Vec<BufferId>,
    /// The daemon of terminal sessions (TERM-0031).
    ptyd: sessions::PtydState,
    /// Daemons on other machines (TERM-0035 to TERM-0041).
    remote: remote::RemoteState,
    close_asks: bool,
    close_default: TerminalClose,
    /// The terminal whose settings are looked at every 100 ms for a password read: the
    /// one the focused window shows ([`Editor::terminal_watch_secret`]).
    secret_watched: Option<BufferId>,
}

impl Default for Terminals {
    fn default() -> Terminals {
        Terminals {
            map: HashMap::new(),
            scrollback: TERMINAL_SCROLLBACK_LINES,
            shell: None,
            pass_key: Arc::from(TERMINAL_PASS_KEY),
            colors: default_terminal_colors(),
            kill_on_exit: true,
            next_serial: 1,
            ended: Vec::new(),
            ptyd: sessions::PtydState::default(),
            remote: remote::RemoteState::default(),
            close_asks: false,
            close_default: TerminalClose::Kill,
            secret_watched: None,
        }
    }
}

/// The locale programs in a terminal are given: the editor's own `LANG`, or UTF-8 English
/// when it has none, as an application opened from the Finder has none. Without it a
/// shell counts the bytes of a prompt such as `❯ ` as columns and its line editor draws
/// in the wrong places (Terminal.app sets it the same way).
fn terminal_lang() -> String {
    std::env::var("LANG")
        .ok()
        .filter(|lang| !lang.is_empty())
        .unwrap_or_else(|| "en_US.UTF-8".to_owned())
}

/// The colours terminals use until a front end gives its theme's
/// ([`Editor::set_terminal_colors`]): the default light theme's foreground, background and
/// cursor, and sixteen colours chosen to be read on white (xterm's yellow, white and bright
/// colours are not).
pub fn default_terminal_colors() -> Colors {
    let rgb = |v: u32| GridRgb((v >> 16) as u8, (v >> 8) as u8, v as u8);
    Colors {
        foreground: rgb(0x20_2020),
        background: rgb(0xFF_FFFF),
        cursor: rgb(0x2F_6FDE),
        ansi: crate::theme::LIGHT_TERMINAL.map(rgb),
    }
}

/// `command` (the shell `shell`) with the environment that sends `$EDITOR` to edom
/// (TERM-0025): `EDITOR`, `VISUAL` and `EDOM_EDITOR` name the client, `EDOM_EDIT_SOCKET`
/// the server; a zsh is also started with `ZDOTDIR` at the shim, which sets `EDITOR`
/// again after each of the user's startup files, the user's own `ZDOTDIR` (if edom has
/// one) passed on as `EDOM_USER_ZDOTDIR`.
fn terminal_editor_env(
    command: ProcessCommand,
    shell: &str,
    editor: &crate::edit_server::TerminalEditor,
    token: Option<&str>,
) -> ProcessCommand {
    let client = editor.client.to_string_lossy().into_owned();
    let mut command = command
        .env("EDITOR", client.clone())
        .env("VISUAL", client.clone())
        .env("EDOM_EDITOR", client)
        .env(
            "EDOM_EDIT_SOCKET",
            editor.socket.to_string_lossy().into_owned(),
        );
    // The server's token (SEC-0111); a shell that outlives this edom (`edom-ptyd`) has an
    // older one, and `edom-edit` then reads the one beside the socket.
    if let Some(token) = token {
        command = command.env("EDOM_EDIT_TOKEN", token.to_owned());
    }
    let zsh = std::path::Path::new(shell)
        .file_name()
        .is_some_and(|name| name == "zsh");
    // The shim is written again if it has gone (macOS clears old files under `$TMPDIR`);
    // one that cannot be leaves zsh to the user's files without it.
    let shim = editor
        .zsh_shim
        .as_ref()
        .filter(|shim| zsh && crate::edit_server::write_zsh_shim(shim).is_ok());
    if let Some(shim) = shim {
        if let Some(user) = std::env::var_os("ZDOTDIR") {
            command = command.env("EDOM_USER_ZDOTDIR", user.to_string_lossy().into_owned());
        }
        command = command.env("ZDOTDIR", shim.to_string_lossy().into_owned());
    }
    command
}

/// The colours terminals use on the dark theme: its text, background and cursor, and
/// sixteen colours that read on the dark background (every one but black and bright black
/// at 4.5:1 or more; bright black, which programs use for what is to recede, at 3:1). A
/// program that asks for the background (OSC 11, as `vim` and `delta` do) is answered with
/// a dark one and picks its dark colours.
pub fn dark_terminal_colors() -> Colors {
    let rgb = |v: u32| GridRgb((v >> 16) as u8, (v >> 8) as u8, v as u8);
    Colors {
        foreground: rgb(0xED_DDE0),
        background: rgb(0x1C_1417),
        cursor: rgb(0xF0_8CAE),
        ansi: crate::theme::DARK_TERMINAL.map(rgb),
    }
}

fn terminal_error(message: impl Into<String>) -> WireError {
    WireError::new(TERMINAL_ERROR, message)
}

/// A program on a terminal as the session sees it.
struct Control(Arc<dyn PtyHandle>);

impl edom_terminal::Control for Control {
    fn resize(&self, size: edom_terminal::PtySize) -> std::io::Result<()> {
        self.0
            .resize(size.cols, size.rows)
            .map_err(|error| std::io::Error::other(error.message))
    }

    fn signal(&self, signal: edom_terminal::Signal) -> std::io::Result<()> {
        let signal = match signal {
            edom_terminal::Signal::Interrupt => ProcessSignal::Interrupt,
            edom_terminal::Signal::Terminate => ProcessSignal::Terminate,
            edom_terminal::Signal::Hangup => ProcessSignal::Hangup,
            edom_terminal::Signal::Kill => ProcessSignal::Kill,
        };
        self.0
            .signal(signal)
            .map_err(|error| std::io::Error::other(error.message))
    }

    fn kill(&self) {
        self.0.kill();
    }

    fn wait(&self) -> Option<i32> {
        self.0.wait().code
    }

    fn reads_secret(&self) -> Option<bool> {
        self.0.reads_secret()
    }
}

/// A key chord as a key press for the program.
fn key_input(chord: KeyChord) -> Option<KeyInput> {
    let code = match chord.key {
        Key::Char(c) => KeyCode::Char(c),
        Key::Named(named) => match named {
            NamedKey::Return => KeyCode::Enter,
            NamedKey::Tab => KeyCode::Tab,
            NamedKey::Space => KeyCode::Space,
            NamedKey::Escape => KeyCode::Escape,
            NamedKey::Backspace => KeyCode::Backspace,
            NamedKey::Delete => KeyCode::Delete,
            NamedKey::Left => KeyCode::Left,
            NamedKey::Right => KeyCode::Right,
            NamedKey::Up => KeyCode::Up,
            NamedKey::Down => KeyCode::Down,
            NamedKey::Home => KeyCode::Home,
            NamedKey::End => KeyCode::End,
            NamedKey::PageUp => KeyCode::PageUp,
            NamedKey::PageDown => KeyCode::PageDown,
            NamedKey::F(n) => KeyCode::F(n),
        },
    };
    Some(KeyInput {
        code,
        ctrl: chord.mods.ctrl,
        alt: chord.mods.meta,
        shift: chord.mods.shift,
        super_: chord.mods.super_,
    })
}

/// The directory an OSC 7 report names: `file://host/path`, percent-encoded, or a path.
fn reported_dir(pwd: &str) -> Option<PathBuf> {
    // A directory is a path of at most PATH_MAX, nothing a program can hide text in
    // (SEC-0101).
    if pwd.len() > 4096 {
        return None;
    }
    let path = match pwd.strip_prefix("file://") {
        Some(rest) => &rest[rest.find('/')?..],
        None if pwd.starts_with('/') => pwd,
        None => return None,
    };
    let bytes = path.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        // On bytes: the two after `%` may start a character of several (A-04).
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = |b: u8| char::from(b).to_digit(16);
            if let (Some(high), Some(low)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                decoded.push((high * 16 + low) as u8);
                i += 3;
                continue;
            }
        }
        decoded.push(bytes[i]);
        i += 1;
    }
    Some(PathBuf::from(String::from_utf8(decoded).ok()?))
}

/// The host an OSC 7 report names (`file://host/path`), if it names one.
fn reported_host(pwd: &str) -> Option<String> {
    let rest = pwd.strip_prefix("file://")?;
    let host = &rest[..rest.find('/')?];
    // A host name: letters, digits, `-` and `.`, at most 253 (SEC-0101).
    let name_like = host.len() <= 253
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'));
    (!host.is_empty() && name_like).then(|| host.to_owned())
}

/// This machine's host name, asked once.
fn local_host() -> Option<&'static str> {
    static HOST: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    HOST.get_or_init(edom_terminal::host_name).as_deref()
}

/// Whether `host`, from an OSC 7 report, is this machine: `localhost`, or its host name
/// with or without the domain (`mac`, `mac.local`), in any case.
fn is_local_host(host: &str) -> bool {
    same_host(host, local_host())
}

fn same_host(host: &str, local: Option<&str>) -> bool {
    let short = |name: &str| name.split('.').next().unwrap_or(name).to_ascii_lowercase();
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    // Not knowing this machine's name, a report names a remote host only when it says so
    // as plainly as can be: never.
    local.is_none_or(|local| short(host) == short(local))
}

/// The text a row is mirrored as: without trailing blanks, except up to the cursor when the
/// cursor is on it (so that point can stand where the cursor is, after a prompt's space).
fn mirror_line(row: &edom_terminal::GridRow, cursor: Option<usize>) -> &str {
    let line = row.line();
    let Some(x) = cursor else {
        return line;
    };
    let upto = row
        .cells
        .get(x)
        .map_or(row.text.len(), |cell| cell.start as usize);
    if upto > line.len() {
        row.text.get(..upto).unwrap_or(line)
    } else {
        line
    }
}

/// The character offset in `row`'s line of cell column `x`.
fn cell_to_char(row: &edom_terminal::GridRow, x: usize) -> usize {
    let line = mirror_line(row, Some(x));
    match row.cells.get(x) {
        Some(cell) => {
            let start = (cell.start as usize).min(line.len());
            line[..start].chars().count()
        }
        None => line.chars().count(),
    }
}

/// The cell column of character offset `c` in `row`'s line.
fn char_to_cell(row: &edom_terminal::GridRow, c: usize) -> usize {
    let line = row.line();
    let byte = line.char_indices().nth(c).map_or(line.len(), |(at, _)| at);
    row.cells
        .iter()
        .position(|cell| {
            cell.start as usize >= byte && cell.width != edom_terminal::Width::SpacerTail
        })
        .unwrap_or(row.cells.len())
}

/// The cell column of character `c` of `row`, counted in [`GridRow::text`] (which has one
/// entry per column but the tails of wide characters, so the mirror's line is a prefix of
/// it): the column past the last when `c` is past the end.
fn column_of_char(row: &edom_terminal::GridRow, c: usize) -> usize {
    let Some((byte, _)) = row.text.char_indices().nth(c) else {
        return row.cells.len();
    };
    row.cells
        .iter()
        .position(|cell| {
            cell.start as usize >= byte && cell.width != edom_terminal::Width::SpacerTail
        })
        .unwrap_or(row.cells.len())
}

/// Whether what `row` shows after column `x` is a shell's suggestion rather than typed
/// input: every character there is faint or in bright black or a grey of the palette, as
/// zsh-autosuggestions and fish draw them. A right arrow at the end of the input would
/// accept it, so the input ends at the cursor.
fn suggestion_after(row: &edom_terminal::GridRow, x: usize) -> bool {
    use edom_terminal::Color;
    let mut any = false;
    for (i, cell) in row.cells.iter().enumerate().skip(x) {
        if row.cell_text(i).trim().is_empty() {
            continue;
        }
        any = true;
        let dim = cell.style.faint || matches!(cell.style.fg, Color::Palette(8 | 237..=250));
        if !dim {
            return false;
        }
    }
    any
}

/// A row of `cols` cells showing `line` in the default colours: a scrollback line, which
/// the mirror keeps as text only.
fn text_row(line: &str, cols: usize, generation: u64) -> edom_terminal::GridRow {
    use edom_terminal::{GridCell, Width};
    let mut row = edom_terminal::GridRow {
        generation,
        ..edom_terminal::GridRow::default()
    };
    for ch in line.chars() {
        let wide = edom_terminal::is_wide_char(ch);
        let width = if wide { 2 } else { 1 };
        if row.cells.len() + width > cols {
            break;
        }
        let start = row.text.len() as u32;
        row.text.push(ch);
        row.cells.push(GridCell {
            start,
            len: ch.len_utf8() as u16,
            width: if wide { Width::Wide } else { Width::Narrow },
            ..GridCell::default()
        });
        if wide {
            row.cells.push(GridCell {
                start: row.text.len() as u32,
                width: Width::SpacerTail,
                ..GridCell::default()
            });
        }
    }
    while row.cells.len() < cols {
        let start = row.text.len() as u32;
        row.text.push(' ');
        row.cells.push(GridCell {
            start,
            ..GridCell::default()
        });
    }
    row
}

/// The shell's input line ([`Editor::terminal_input`]): characters of buffer line `line`.
#[derive(Debug, Clone, Copy)]
struct InputLine {
    line: usize,
    start: Option<usize>,
    end: usize,
    cursor: usize,
}

/// Where a terminal's `i`, `a`, `I`, `A` put the shell's cursor.
#[derive(Debug, Clone, Copy)]
enum InsertAt {
    Point,
    After,
    Start,
    End,
}

/// What a window on a terminal shows while the program does not have the keyboard
/// ([`Editor::terminal_view`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalView {
    /// The rows from line `top` of the buffer on: rows of the screen as the program drew
    /// them, scrollback lines (text only) in the default colours. The cursor is point, as
    /// a block.
    pub grid: Grid,
    /// The buffer's line shown in the first row.
    pub top: usize,
    /// The visual selection: row, first cell, cell past the last.
    pub selected: Vec<(u16, u16, u16)>,
}

/// At most this many characters of a program's title in its terminal's buffer name, and a `…`.
pub(crate) const TERMINAL_NAME_TITLE_CHARS: usize = 32;

impl Editor {
    /// The last command the shell of terminal `buffer` reported finishing (OSC 133 `D`):
    /// its command line if the shell sent one, and its exit code if it sent one. `None`
    /// before the first, or for a shell that sends no marks.
    pub fn terminal_last_command(&self, buffer: BufferId) -> Option<(Option<&str>, Option<i32>)> {
        let (command, code) = self.terminals.map.get(&buffer)?.last_command.as_ref()?;
        Some((command.as_deref(), *code))
    }

    /// The command running in terminal `buffer` now, by the shell's marks (OSC 133 `C`):
    /// its command line if the shell sent one, and when it started. `None` while the shell
    /// waits at its prompt, and for a shell that sends no marks.
    pub fn terminal_running_command(&self, buffer: BufferId) -> Option<(Option<&str>, Instant)> {
        let term = self.terminals.map.get(&buffer)?;
        if term.exited.is_some() {
            return None;
        }
        Some((term.running.as_deref(), term.running_since?))
    }

    /// The host the shell of terminal `buffer` last reported being on (OSC 7), when that
    /// is another machine than this one; else, for a terminal whose program lives in the
    /// daemon of another machine, that machine (TERM-0041).
    pub fn terminal_remote_host(&self, buffer: BufferId) -> Option<&str> {
        let term = self.terminals.map.get(&buffer)?;
        term.remote_host
            .as_deref()
            .or_else(|| self.terminal_daemon_host(buffer))
    }

    /// Whether terminal `buffer` is shown as its buffer rather than as the live program:
    /// its program does not have the keyboard (normal or visual state; with evil off,
    /// after `terminal-normal-state`), or has exited. Then a window shows point and the
    /// selection over the scrollback and the screen ([`Editor::terminal_view`]).
    pub fn terminal_shows_buffer(&self, buffer: BufferId) -> bool {
        self.terminal_shows_buffer_by_state(buffer)
            || self
                .terminals
                .map
                .get(&buffer)
                .is_some_and(|term| term.peek.is_some())
    }

    /// [`Editor::terminal_shows_buffer`] by the input state alone: not while the wheel
    /// scrolled a terminal whose program has the keyboard.
    fn terminal_shows_buffer_by_state(&self, buffer: BufferId) -> bool {
        let Some(term) = self.terminals.map.get(&buffer) else {
            return false;
        };
        if term.exited.is_some() {
            return true;
        }
        match self.evil_state_of(buffer) {
            Some(state) => state != EvilState::Insert,
            None => !term.typing,
        }
    }

    /// The rows a window on terminal `buffer` shows while [`Editor::terminal_shows_buffer`]:
    /// as many as the screen has, from line `top` (the live screen when `None`), moved as
    /// little as keeps point in them and no further down than the live screen.
    pub fn terminal_view(&self, buffer: BufferId, top: Option<usize>) -> Option<TerminalView> {
        self.terminal_view_rows(buffer, top, 0)
    }

    /// [`Editor::terminal_view`] with `extra` rows more below the screen's: what a view
    /// scrolled by pixels shows at its bottom edge, cut there (EN-0006). Where the view
    /// starts is decided by the screen's rows alone.
    pub fn terminal_view_rows(
        &self,
        buffer: BufferId,
        top: Option<usize>,
        extra: usize,
    ) -> Option<TerminalView> {
        let term = self.terminals.map.get(&buffer)?;
        let leaf = self.buffer(buffer)?;
        let rows = term.grid.rows.len().max(1);
        let cols = usize::from(term.grid.cols.max(1));
        let history = term.history.len();
        let point = leaf.point();
        let point_line = leaf.line_of(point);
        let lines = leaf.len_lines();
        let peek = term
            .peek
            .filter(|_| !self.terminal_shows_buffer_by_state(buffer));
        let mut top = peek.or(top).unwrap_or(history);
        if let Some(peek) = peek {
            // Scrolled back by the wheel while the program has the keyboard: the view
            // stays where it was put; point (the program's cursor) is drawn if in it.
            top = peek.min(history);
        } else {
            if point_line < top {
                top = point_line;
            } else if point_line >= top + rows {
                top = point_line + 1 - rows;
            }
            top = top.min(history.max((point_line + 1).saturating_sub(rows)));
        }
        let generation = term.grid.generation.max(1);
        let mut grid = Grid {
            cols: term.grid.cols,
            rows: Vec::with_capacity(rows),
            cursor: GridCursor::default(),
            generation,
            foreground: term.grid.foreground,
            background: term.grid.background,
            alternate_screen: term.grid.alternate_screen,
        };
        let drawn = rows + extra;
        for line in top..top + drawn {
            let screen = line
                .checked_sub(history)
                .filter(|y| *y < term.screen_rows)
                .and_then(|y| term.grid.rows.get(y));
            // A row of the screen is shared, not copied: its generation, newer than 0,
            // has it drawn as the others are.
            let row = match screen {
                Some(row) => Arc::clone(row),
                None if line < lines => {
                    let text: String = leaf.rope().line(line).chars().collect();
                    let row = text_row(text.trim_end_matches(['\n', '\r']), cols, generation);
                    Arc::new(row)
                }
                None => Arc::new(text_row("", cols, generation)),
            };
            grid.rows.push(row);
        }
        let at = |pos: usize| {
            let line = leaf.line_of(pos);
            let r = line.checked_sub(top).filter(|r| *r < drawn)?;
            let column = column_of_char(&grid.rows[r], pos - leaf.line_start(line));
            Some((r, column))
        };
        if let Some((r, x)) = at(point) {
            grid.cursor = GridCursor {
                x: x.min(cols - 1) as u16,
                y: r as u16,
                in_viewport: true,
                visible: true,
                ..GridCursor::default()
            };
        }
        let mut selected = Vec::new();
        if let Some(selection) = self.selection_in(buffer, point) {
            let (first, last) = (leaf.line_of(selection.start), leaf.line_of(selection.end));
            for line in first.max(top)..=last.min(top + drawn - 1) {
                let r = line - top;
                let row = &grid.rows[r];
                let (from, to) = if let Some(block) = selection.block {
                    // A block over the scrollback: the same columns on every row.
                    let start = leaf.line_start(line);
                    let len = leaf.line_end(line) - start;
                    match block.columns(len) {
                        Some((from, to)) => (column_of_char(row, from), column_of_char(row, to)),
                        None => (0, 0),
                    }
                } else if selection.linewise {
                    (0, cols)
                } else {
                    let start = leaf.line_start(line);
                    let begin = if line == first {
                        selection.start - start
                    } else {
                        0
                    };
                    let end = if line == last {
                        column_of_char(row, selection.end - start)
                    } else {
                        // To the end of the line and its newline.
                        column_of_char(row, leaf.line_end(line) - start) + 1
                    };
                    (column_of_char(row, begin), end)
                };
                let (from, to) = (from.min(cols), to.min(cols));
                if from < to {
                    selected.push((r as u16, from as u16, to as u16));
                }
            }
        }
        Some(TerminalView {
            grid,
            top,
            selected,
        })
    }
}

impl Editor {
    // ----- settings ------------------------------------------------------------------------

    /// The program new terminals run: the account's login shell, else `$SHELL`, else
    /// `/bin/zsh`, unless set here.
    pub fn set_terminal_shell(&mut self, program: impl Into<String>) {
        let program = program.into();
        self.grants().allow_core(crate::grants::TERMINAL, &program);
        self.terminals.shell = Some(program);
    }

    /// The program new terminals run.
    pub fn terminal_shell(&self) -> String {
        self.terminals.shell.clone().unwrap_or_else(|| {
            edom_terminal::login_shell()
                .or_else(|| std::env::var("SHELL").ok())
                .filter(|shell| !shell.is_empty())
                .unwrap_or_else(|| "/bin/zsh".to_owned())
        })
    }

    /// The colours terminals use where programs ask for none, and their palette: a
    /// front end's theme. Applied to the running terminals as well.
    pub fn set_terminal_colors(&mut self, colors: Colors) {
        if self.terminals.colors == colors {
            return;
        }
        for term in self.terminals.map.values() {
            term.session.set_colors(colors.clone());
        }
        self.terminals.colors = colors;
    }

    pub fn terminal_colors(&self) -> &Colors {
        &self.terminals.colors
    }

    /// How many lines of scrollback new terminals keep ([`TERMINAL_SCROLLBACK_LINES`]
    /// unless set).
    pub fn set_terminal_scrollback(&mut self, lines: usize) {
        self.terminals.scrollback = lines.max(1);
    }

    pub fn terminal_scrollback(&self) -> usize {
        self.terminals.scrollback
    }

    /// The programs whose ESC in insert state leaves insert state even while they are on
    /// the alternate screen (the setting [`TERMINAL_ESCAPE_PROGRAMS`], empty unless set),
    /// by the name of the program in the terminal's foreground. A nix wrapper's
    /// `.NAME-wrapped` or `.NAME-unwrapped` counts as NAME (Claude Code from nixpkgs runs
    /// as `.claude-unwrapped`).
    pub fn set_terminal_escape_programs<S: Into<String>>(
        &mut self,
        programs: impl IntoIterator<Item = S>,
    ) {
        let names = programs.into_iter().map(|p| Value::Str(p.into())).collect();
        self.set_setting(TERMINAL_ESCAPE_PROGRAMS, Value::List(names))
            .expect("terminal-escape-programs is a core setting");
    }

    pub fn terminal_escape_programs(&self) -> Vec<String> {
        match self.setting_value(TERMINAL_ESCAPE_PROGRAMS) {
            Some(Value::List(items)) => items
                .into_iter()
                .filter_map(|v| match v {
                    Value::Str(s) => Some(s),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    /// Whether a terminal's buffer is removed when its program exits by itself (`C-d`,
    /// `exit`): on unless set, as ghostel's `ghostel-kill-buffer-on-exit`. Its windows
    /// then show what they show after `kill-buffer`. Off, the buffer stays with `Process
    /// exited with code N` at its end until it is killed.
    pub fn set_terminal_kill_on_exit(&mut self, on: bool) {
        self.terminals.kill_on_exit = on;
    }

    pub fn terminal_kill_on_exit(&self) -> bool {
        self.terminals.kill_on_exit
    }

    /// The names of the program in the foreground of terminal `buffer`: what its shell
    /// runs now, or the shell (the kernel's name and the executable's file name). Empty
    /// for a buffer that is not a running terminal, or when it cannot be told.
    pub fn terminal_foreground(&self, buffer: BufferId) -> Vec<String> {
        match self.terminals.map.get(&buffer) {
            Some(term) if term.exited.is_none() => term.pty.foreground(),
            _ => Vec::new(),
        }
    }

    /// Whether the program in the foreground of terminal `buffer` is one of
    /// [`Editor::set_terminal_escape_programs`].
    pub fn terminal_escape_program_runs(&self, buffer: BufferId) -> bool {
        let names = self.terminal_foreground(buffer);
        self.terminal_escape_programs().iter().any(|program| {
            names.iter().any(|name| {
                name == program
                    || name.strip_prefix('.').is_some_and(|rest| {
                        rest.strip_suffix("-wrapped")
                            .or_else(|| rest.strip_suffix("-unwrapped"))
                            == Some(program.as_str())
                    })
            })
        })
    }

    /// Where ESC typed in insert state goes in terminal `buffer`: `true` for the program.
    fn terminal_escape_to_program(&self, buffer: BufferId) -> bool {
        let Some(term) = self.terminals.map.get(&buffer) else {
            return false;
        };
        match term.escape {
            Escape::Program => true,
            Escape::Auto => {
                term.modes.alternate_screen && !self.terminal_escape_program_runs(buffer)
            }
        }
    }

    // ----- starting and stopping -----------------------------------------------------------

    /// Start the shell on a terminal in `dir` (the current buffer's directory when `None`)
    /// in a new buffer named `name` (made unique; [`TERMINAL_BUFFER`] when `None`) in the
    /// current workspace, and return the buffer. It does not become current. The program
    /// is started through the process choke point.
    pub fn open_terminal(
        &mut self,
        dir: Option<PathBuf>,
        name: Option<&str>,
    ) -> Result<BufferId, WireError> {
        let size = self.terminal_start_size();
        self.open_terminal_in(self.workspace, dir, name, size, None)
    }

    /// Run `command_line` with the shell (`SHELL -l -c COMMAND_LINE`) on a terminal in
    /// `dir`, in a new buffer named `name` (made unique) in the current workspace, as
    /// [`Editor::open_terminal`] starts the shell: so a program that asks for a password
    /// (`sudo`) is answered in the terminal. The program runs code from `dir` and is refused
    /// unless `dir` is trusted. When it exits the buffer stays, with what it printed.
    pub fn open_terminal_running(
        &mut self,
        dir: PathBuf,
        name: &str,
        command_line: &str,
    ) -> Result<BufferId, WireError> {
        let size = self.terminal_start_size();
        self.open_terminal_in(
            self.workspace,
            Some(dir),
            Some(name),
            size,
            Some(command_line),
        )
    }

    /// `terminal-run`: run `command_line` with the shell on a terminal in `dir` (the current
    /// buffer's directory when `None`, `~/` expanded), in a buffer named `name`
    /// ([`TERMINAL_RUN_BUFFER`] when `None`), and show it, so a program that asks for a
    /// password (`sudo`) is answered there. The program runs code from `dir`: it must be
    /// trusted ([`crate::trust`]), or the user is asked and nothing runs. While a program
    /// started so in a buffer of that name still runs, it is shown again instead of
    /// starting another.
    pub fn terminal_run(
        &mut self,
        command_line: &str,
        dir: Option<&str>,
        name: Option<&str>,
    ) -> Result<BufferId, WireError> {
        let name = name
            .filter(|n| !n.is_empty())
            .unwrap_or(TERMINAL_RUN_BUFFER);
        if command_line.trim().is_empty() {
            return Err(terminal_error("terminal-run needs a command line"));
        }
        if let Some(running) = self.terminal_named(name) {
            if self.terminal_exit(running).is_none() {
                self.terminal_show(running)?;
                self.set_message(format!("{name} is still running"));
                return Ok(running);
            }
        }
        // In a buffer of a host's, on that host: a directory typed is read there (R96).
        let here = self.default_directory_name(self.current_buffer());
        let dir = match (dir.filter(|d| !d.is_empty()), &here) {
            (Some(dir), crate::remote::FileName::Remote(_)) => {
                crate::remote::exec::process_dir(&self.expand_file_name(dir, &here)?)
            }
            (Some(dir), crate::remote::FileName::Local(here)) => self.expand_path(dir, here),
            (None, _) => self.process_directory(self.current_buffer()),
        };
        let what = format!("terminal-run would run `{command_line}' there");
        if !self.trusted_or_ask(&dir, &what) {
            return Err(self.untrusted_error(&dir, "terminal-run"));
        }
        let buffer = self.open_terminal_running(dir, name, command_line)?;
        self.terminal_show(buffer)?;
        Ok(buffer)
    }

    /// [`Editor::open_terminal`] under `parent`, of `size` (columns, rows); the shell runs
    /// `command_line` and exits when it is given.
    fn open_terminal_in(
        &mut self,
        parent: crate::tree::NodeId,
        dir: Option<PathBuf>,
        name: Option<&str>,
        (cols, rows): (u16, u16),
        command_line: Option<&str>,
    ) -> Result<BufferId, WireError> {
        let dir = dir.unwrap_or_else(|| self.process_directory(self.current_buffer()));
        // A terminal in a directory on a host is a terminal of that host's daemon, started
        // there (spec/platform/remote-files.md#R106): never a shell here.
        if crate::remote::path_looks_remote(&dir) {
            return self.open_remote_terminal_at(parent, &dir, name, (cols, rows), command_line);
        }
        let shell = self.terminal_shell();
        // The account's login shell when none was set: the terminals may run it (P-16).
        self.grants().allow_core(crate::grants::TERMINAL, &shell);
        let serial = self.terminals.next_serial;
        self.terminals.next_serial += 1;
        let mut command = ProcessCommand::new(shell.clone())
            .arg("-l")
            .dir(&dir)
            .env("TERM", TERMINAL_TERM)
            .env("COLORTERM", "truecolor")
            .env("TERM_PROGRAM", "edom")
            .env("LANG", terminal_lang())
            .env("EDOM_TERMINAL", serial.to_string())
            .on_pty(cols, rows);
        if let Some(line) = command_line {
            command = command.arg("-c").arg(line).runs_code_from(&dir);
        }
        if let Some(editor) = self.edit_server.terminal_editor.clone() {
            let token = self.edit_server_token().map(str::to_owned);
            command = terminal_editor_env(command, &shell, &editor, token.as_deref());
        }
        let base = name.unwrap_or(TERMINAL_BUFFER).to_owned();
        // In the daemon when it is on and answers (TERM-0026), in this process otherwise.
        if let Some(client) = self.ptyd_client() {
            let (session, pty, daemon) =
                self.ptyd_create(&client, &command, (cols, rows), &base, serial)?;
            let buffer =
                self.terminal_insert(parent, base, session, pty, serial, dir, Some(daemon))?;
            return Ok(self.terminal_keep_when_run(buffer, command_line));
        }
        let child = self
            .broker
            .processes()
            .spawn_pty(&command)
            .map_err(|error| terminal_error(error.message))?;
        let pty = child.handle.clone();
        let session = Session::start(
            SessionIo {
                output: child.output,
                input: child.input,
                control: Arc::new(Control(child.handle)),
            },
            SessionOptions {
                cols,
                rows,
                scrollback_lines: self.terminals.scrollback,
                terminfo: TERMINAL_TERM.to_owned(),
                colors: Some(self.terminals.colors.clone()),
                ..SessionOptions::default()
            },
            self.broker.waker(),
        )
        .map_err(|error| terminal_error(format!("Cannot start a terminal: {error}")))?;
        let buffer = self.terminal_insert(parent, base, session, pty, serial, dir, None)?;
        Ok(self.terminal_keep_when_run(buffer, command_line))
    }

    /// A terminal that runs a command keeps its buffer when the command exits, whatever
    /// [`Editor::set_terminal_kill_on_exit`] says: what it printed is what was asked for.
    fn terminal_keep_when_run(&mut self, buffer: BufferId, command_line: Option<&str>) -> BufferId {
        if let (Some(term), Some(line)) = (self.terminals.map.get_mut(&buffer), command_line) {
            term.keep_on_exit = true;
            term.command_line = Some(line.to_owned());
        }
        buffer
    }

    /// A terminal buffer under `parent` for a started session, named after `base`.
    #[allow(clippy::too_many_arguments)]
    fn terminal_insert(
        &mut self,
        parent: crate::tree::NodeId,
        base: String,
        session: Session,
        pty: Arc<dyn PtyHandle>,
        serial: u64,
        dir: PathBuf,
        daemon: Option<sessions::DaemonTerm>,
    ) -> Result<BufferId, WireError> {
        let unique = self.terminal_unique_name(&base, None);
        let buffer = self.create_buffer_in(parent, &unique)?;
        if let Some(leaf) = self.tree.buffer_mut(buffer) {
            leaf.read_only = true;
        }
        self.give_major_mode(buffer, crate::major_mode::TERMINAL_MODE);
        self.terminals.map.insert(
            buffer,
            TermBuf {
                session,
                pty,
                serial,
                grid: Grid::default(),
                history: VecDeque::new(),
                screen_rows: 0,
                base,
                title: String::new(),
                dir,
                exited: None,
                escape: Escape::Auto,
                modes: Modes::default(),
                explicit: None,
                typing: true,
                focused: false,
                last_command: None,
                running: None,
                running_since: None,
                remote_host: None,
                peek: None,
                waiting: None,
                stats: TerminalStats::default(),
                daemon,
                close: None,
                keep_on_exit: false,
                command_line: None,
            },
        );
        if self.evil_enabled() {
            self.evil_set_state_of(buffer, EvilState::Insert);
        }
        Ok(buffer)
    }

    /// The terminal buffer whose programs were given `EDOM_TERMINAL=serial`.
    pub(crate) fn terminal_with_serial(&self, serial: u64) -> Option<BufferId> {
        self.terminals
            .map
            .iter()
            .find(|(_, term)| term.serial == serial)
            .map(|(buffer, _)| *buffer)
    }

    /// The size a new terminal starts with: the selected window's, in cells.
    fn terminal_start_size(&self) -> (u16, u16) {
        let (lines, columns) = self.window_size(self.selected_window()).unwrap_or((24, 80));
        (
            columns.clamp(2, usize::from(u16::MAX)) as u16,
            lines.clamp(1, usize::from(u16::MAX)) as u16,
        )
    }

    /// `base`, or `base<2>`, `base<3>`, ... : the first that no other buffer has.
    fn terminal_unique_name(&self, base: &str, except: Option<BufferId>) -> String {
        let taken = |name: &str| {
            self.tree.iter().any(|node| {
                self.tree.is_buffer(node.id()) && node.name() == name && Some(node.id()) != except
            })
        };
        crate::text::unique_name(base, taken)
    }

    /// The buffer is gone: stop its program, or, for one in the daemon, stop it or let
    /// it run, as closing decided ([`TerminalClose`]).
    pub(crate) fn terminals_forget(&mut self, buffer: BufferId) {
        if let Some(term) = self.terminals.map.remove(&buffer) {
            self.terminal_let_go(&term);
            let host = term.daemon.as_ref().and_then(|d| d.host.clone());
            crate::work::drop_elsewhere(term.history.len(), term);
            if let Some(host) = host {
                self.remote_forget(&host);
            }
        }
    }

    // ----- reading -------------------------------------------------------------------------

    // See spec/shell/app.md#R113 and spec/platform/terminals.md#R171.
    /// Whether the program of terminal `buffer` reads a secret now: its pty's echo is off
    /// with canonical input on, as `sudo`, `ssh` and `read -s` set it. As the session last
    /// looked (after output, and every 100 ms while watched or while a secret is read);
    /// never a system call here. `false` for a buffer that is no terminal, or whose program
    /// ended.
    pub fn terminal_reads_secret(&self, buffer: BufferId) -> bool {
        self.terminals
            .map
            .get(&buffer)
            .is_some_and(|term| term.exited.is_none() && term.session.reads_secret())
    }

    /// Have the terminal of `buffer` (the one the window with the keyboard shows; `None`
    /// for none) looked at every 100 ms for a password read, and no other.
    pub fn terminal_watch_secret(&mut self, buffer: Option<BufferId>) {
        let buffer = buffer.filter(|buffer| self.terminals.map.contains_key(buffer));
        if let Some(old) = self
            .terminals
            .secret_watched
            .take()
            .filter(|old| Some(*old) != buffer)
        {
            if let Some(term) = self.terminals.map.get(&old) {
                term.session.watch_secret(false);
            }
        }
        // Again each time: a session attached anew in the same buffer is watched too.
        if let Some(new) = buffer {
            if let Some(term) = self.terminals.map.get(&new) {
                term.session.watch_secret(true);
            }
        }
        self.terminals.secret_watched = buffer;
    }

    /// Whether `buffer` is a terminal.
    pub fn is_terminal(&self, buffer: BufferId) -> bool {
        self.terminals.map.contains_key(&buffer)
    }

    /// The terminal buffers, in order of their ids.
    pub fn terminals(&self) -> Vec<BufferId> {
        let mut ids: Vec<BufferId> = self.terminals.map.keys().copied().collect();
        ids.sort_unstable();
        ids
    }

    /// The visible grid of terminal `buffer` as of the last poll: rows with their cells,
    /// the cursor, the default colours, and a generation per row. A renderer redraws the
    /// rows whose generation is newer than the one it drew. Reading it waits for nothing.
    pub fn terminal_grid(&self, buffer: BufferId) -> Option<&Grid> {
        self.terminals.map.get(&buffer).map(|term| &term.grid)
    }

    /// The grid's generation: it grows with every change that reached the copy.
    pub fn terminal_generation(&self, buffer: BufferId) -> Option<u64> {
        self.terminal_grid(buffer).map(|grid| grid.generation)
    }

    /// The rows of terminal `buffer` that changed after generation `seen`, top to bottom.
    pub fn terminal_rows_changed_since(&self, buffer: BufferId, seen: u64) -> Vec<u16> {
        self.terminal_grid(buffer)
            .map(|grid| grid.rows_changed_since(seen).collect())
            .unwrap_or_default()
    }

    /// Where the program's cursor is and how it is to be drawn.
    pub fn terminal_cursor(&self, buffer: BufferId) -> Option<GridCursor> {
        self.terminal_grid(buffer).map(|grid| grid.cursor)
    }

    /// The modes of the program in terminal `buffer` (bracketed paste, focus reports, the
    /// alternate screen), as of the last poll.
    pub fn terminal_modes(&self, buffer: BufferId) -> Option<Modes> {
        self.terminals.map.get(&buffer).map(|term| term.modes)
    }

    /// Whether the program of terminal `buffer` has ended, and with which exit code.
    pub fn terminal_exit(&self, buffer: BufferId) -> Option<Option<i32>> {
        self.terminals.map.get(&buffer).and_then(|term| term.exited)
    }

    /// The title the program set (OSC 0 or 2).
    pub fn terminal_title(&self, buffer: BufferId) -> Option<&str> {
        self.terminals
            .map
            .get(&buffer)
            .map(|term| term.title.as_str())
    }

    /// The working directory of terminal `buffer`: where it started, or what the shell
    /// last reported (OSC 7). It is the buffer's [`Editor::default_directory`].
    pub fn terminal_directory(&self, buffer: BufferId) -> Option<PathBuf> {
        self.terminals.map.get(&buffer).map(|term| term.dir.clone())
    }

    /// What the mirror of terminal `buffer` has cost so far.
    pub fn terminal_stats(&self, buffer: BufferId) -> Option<TerminalStats> {
        self.terminals.map.get(&buffer).map(|term| term.stats)
    }

    /// What the session of terminal `buffer` has done so far.
    pub fn terminal_session_stats(&self, buffer: BufferId) -> Option<edom_terminal::SessionStats> {
        self.terminals
            .map
            .get(&buffer)
            .map(|term| term.session.stats())
    }

    /// The size of terminal `buffer` in cells, columns and rows, as last asked for.
    pub fn terminal_size(&self, buffer: BufferId) -> Option<(u16, u16)> {
        self.terminals
            .map
            .get(&buffer)
            .map(|term| term.session.size())
    }

    // ----- writing -------------------------------------------------------------------------

    /// Send bytes to the program of terminal `buffer`, as they are.
    pub fn terminal_send(&mut self, buffer: BufferId, bytes: &[u8]) -> Result<(), WireError> {
        self.terminal_unpeek(buffer);
        let term = self.live_terminal(buffer)?;
        term.session.write(bytes.to_vec());
        Ok(())
    }

    /// Send a key press, encoded as the program asked (legacy or the Kitty protocol).
    pub fn terminal_send_key(
        &mut self,
        buffer: BufferId,
        chord: KeyChord,
    ) -> Result<(), WireError> {
        self.terminal_unpeek(buffer);
        let term = self.live_terminal(buffer)?;
        if let Some(key) = key_input(chord) {
            term.session.key(&key);
        }
        Ok(())
    }

    /// Paste `text` into the program: bracketed when it asked for that (mode 2004).
    pub fn terminal_paste(&mut self, buffer: BufferId, text: &str) -> Result<(), WireError> {
        self.terminal_unpeek(buffer);
        let term = self.live_terminal(buffer)?;
        term.session.paste(text);
        Ok(())
    }

    /// Paste `text` into terminal `buffer`, unless it would run as typed: the program has
    /// not asked for bracketed pastes, and the text has a line break or an escape, so each
    /// line would reach the shell as a command of its own (A-15, SEC-0055). Then ask
    /// first. Returns whether it pasted now.
    pub fn terminal_paste_asking(
        &mut self,
        buffer: BufferId,
        text: String,
    ) -> Result<bool, WireError> {
        let bracketed = self
            .terminal_modes(buffer)
            .is_some_and(|modes| modes.bracketed_paste);
        if bracketed || !text.contains(['\n', '\r', '\x1b']) {
            self.terminal_paste(buffer, &text)?;
            return Ok(true);
        }
        let lines = text.lines().count().max(1);
        self.confirm(
            &format!(
                "Paste {lines} line{} that the program would run as typed?",
                if lines == 1 { "" } else { "s" }
            ),
            move |ed| {
                ed.terminal_paste(buffer, &text)?;
                Ok(AfterPrompt::Done)
            },
        )?;
        Ok(false)
    }

    /// The view goes back to the live screen: a key went to the program.
    /// It is no longer waiting for the owner either.
    fn terminal_unpeek(&mut self, buffer: BufferId) {
        if let Some(term) = self.terminals.map.get_mut(&buffer) {
            term.peek = None;
            term.waiting = None;
        }
    }

    /// Whether the program of terminal `buffer` is waiting for the owner, and since when:
    /// it rang the bell while one of the escape programs
    /// ([`Editor::set_terminal_escape_programs`]) was in the foreground, or asked for a
    /// desktop notification (OSC 9, OSC 777). It stops when a key goes to the terminal.
    pub fn terminal_waiting(&self, buffer: BufferId) -> Option<Instant> {
        self.terminals.map.get(&buffer)?.waiting
    }

    /// Whether any terminal of `workspace` is waiting for the owner
    /// ([`Editor::terminal_waiting`]).
    pub fn workspace_has_waiting_terminal(&self, workspace: crate::tree::NodeId) -> bool {
        self.terminals
            .map
            .values()
            .any(|term| term.waiting.is_some())
            && self
                .workspace_buffers(workspace)
                .into_iter()
                .any(|buffer| self.terminal_waiting(buffer).is_some())
    }

    /// A key was typed while terminal `buffer` is the current buffer: the owner is there,
    /// so it is not waiting any more.
    pub(crate) fn terminal_key_pressed(&mut self, buffer: BufferId) {
        if let Some(term) = self.terminals.map.get_mut(&buffer) {
            term.waiting = None;
        }
    }

    /// Whether the wheel scrolls a view of terminal `buffer` (its buffer shown, or the
    /// scrollback of a shell on the primary screen) rather than going to its program (which
    /// takes the mouse, or is on the alternate screen). If it does, the line of the buffer
    /// that the live screen starts at: how far down a view can go. A front end scrolls
    /// such a view by pixels and calls [`Editor::terminal_wheel`] for each whole line.
    pub fn terminal_wheel_view(&self, buffer: BufferId) -> Option<usize> {
        let term = self.terminals.map.get(&buffer)?;
        let history = term.history.len();
        if self.terminal_wheel_to_program(buffer) {
            return None;
        }
        if self.terminal_shows_buffer(buffer) {
            return Some(history);
        }
        let modes = term.session.modes();
        let takes_mouse = !modes.encode_wheel(true, 0, 0, (0, 0)).is_empty();
        (!takes_mouse && !modes.alternate_screen).then_some(history)
    }

    /// Whether the wheel goes to terminal `buffer`'s program even while its buffer is
    /// shown (normal state): a running program on the alternate screen has no scrollback
    /// to look at, and one that takes the mouse or asked for arrows (mode 1007) scrolls
    /// itself, as Claude Code's fullscreen mode and less do. As Ghostty and xterm do it.
    fn terminal_wheel_to_program(&self, buffer: BufferId) -> bool {
        let Some(term) = self.terminals.map.get(&buffer) else {
            return false;
        };
        if term.exited.is_some() {
            return false;
        }
        let modes = term.session.modes();
        let takes_mouse = !modes.encode_wheel(true, 0, 0, (0, 0)).is_empty();
        modes.alternate_screen && (takes_mouse || modes.alternate_scroll)
    }

    /// Walk the mirrored rows first. On the alternate screen, further rows may exist
    /// only inside the program, which exposes them through its wheel protocol.
    fn terminal_move_line(
        &mut self,
        inv: &crate::command::Invocation,
        down: bool,
    ) -> Result<(), WireError> {
        use crate::evil::{commands, motion::Motion};
        let buffer = inv.buffer;
        require_terminal(self, buffer)?;
        let motion = if down { Motion::Down } else { Motion::Up };
        let count = commands::count_of(inv);
        let leaf = self.buf(buffer)?;
        let line = leaf.line_of(leaf.point());
        let available = if down {
            leaf.len_lines() - 1 - line
        } else {
            line
        };
        let beyond = count.unwrap_or(1).saturating_sub(available);
        if beyond == 0 || !self.terminal_wheel_to_program(buffer) || self.main_buffer() != buffer {
            return commands::run_motion(self, buffer, motion, count);
        }
        if available > 0 {
            commands::run_motion(self, buffer, motion, Some(available))?;
        }
        let lines = i64::try_from(beyond).unwrap_or(i64::MAX);
        self.request_scroll(if down { lines } else { -lines });
        Ok(())
    }

    /// The mouse wheel or the trackpad turned by `lines` (positive: towards the end) over
    /// terminal `buffer`, at cell `cell` (column, row from 0) and pixel `pixel` of its
    /// grid, while a window showed it from line `top` ([`TerminalView::top`]; `None` for
    /// the live screen). As Ghostty and xterm do it:
    ///
    /// - shown as its buffer (normal or visual state, or the program exited): the view
    ///   moves through the scrollback and the screen, and point with it only as far as
    ///   keeps it in view, as in Emacs;
    /// - the program has the keyboard and takes mouse events (modes 1000, 1002, 1003):
    ///   each line is a press of button 64 or 65, written as it asked (SGR, X10, ...);
    /// - on the alternate screen otherwise: arrow keys up or down, unless the program
    ///   turned mode 1007 off, when nothing is sent;
    /// - on the primary screen: the view scrolls back through the scrollback, staying
    ///   there until a key goes to the program or it is scrolled down to the live screen.
    ///
    /// Returns the line the view should start at now, when it moved: what to pass to
    /// [`Editor::terminal_view`] next. `None` leaves the view as it is, or (after the
    /// view went back to the live screen) shows the live screen.
    pub fn terminal_wheel(
        &mut self,
        buffer: BufferId,
        lines: i64,
        cell: (u16, u16),
        pixel: (u32, u32),
        top: Option<usize>,
    ) -> Option<usize> {
        let term = self.terminals.map.get(&buffer)?;
        if lines == 0 {
            return None;
        }
        let history = term.history.len();
        let rows = term.grid.rows.len().max(1);
        if self.terminal_shows_buffer_by_state(buffer) && !self.terminal_wheel_to_program(buffer) {
            // From where the window was drawn: a scrolling command has already moved
            // point by the same lines, and following it first would move the view twice.
            let shown = match top {
                Some(top) => top.min(history),
                None => self.terminal_view(buffer, None)?.top,
            };
            let target = (shown as i64)
                .saturating_add(lines)
                .clamp(0, history as i64) as usize;
            let leaf = self.buffer(buffer)?;
            let point = leaf.point();
            let line = leaf.line_of(point);
            let column = point - leaf.line_start(line);
            let last = leaf.len_lines().saturating_sub(1);
            let keep = line.clamp(target, target + rows - 1).min(last);
            if keep != line {
                let pos = (leaf.line_start(keep) + column).min(leaf.line_end(keep));
                if let Some(leaf) = self.tree.buffer_mut(buffer) {
                    leaf.set_point(pos);
                }
            }
            return Some(target);
        }
        if let Some(peek) = term.peek {
            let target = (peek as i64).saturating_add(lines).max(0) as usize;
            let term = self.terminals.map.get_mut(&buffer)?;
            if target >= history {
                term.peek = None;
                return None;
            }
            term.peek = Some(target);
            return Some(target);
        }
        let modes = term.session.modes();
        let up = lines < 0;
        // A screenful at most per turn.
        let times = usize::try_from(lines.unsigned_abs())
            .unwrap_or(rows)
            .min(rows);
        let press = modes.encode_wheel(up, cell.0, cell.1, pixel);
        if !press.is_empty() {
            term.session.write(press.repeat(times));
            return None;
        }
        if modes.alternate_screen {
            if modes.alternate_scroll {
                let arrow = KeyChord::named(if up { NamedKey::Up } else { NamedKey::Down });
                for _ in 0..times {
                    let _ = self.terminal_send_key(buffer, arrow);
                }
            }
            return None;
        }
        if !up || history == 0 {
            return None;
        }
        let target = history.saturating_sub(times);
        self.terminals.map.get_mut(&buffer)?.peek = Some(target);
        Some(target)
    }

    /// Tell terminal `buffer` its size in cells, as the front end measured it from the
    /// window and the font. It holds until the windows are laid out differently; until
    /// then, and without a front end, the size is estimated from the windows that show
    /// the buffer.
    pub fn set_terminal_size(&mut self, buffer: BufferId, cols: u16, rows: u16) {
        let layout = self.window_layout_revision();
        if let Some(term) = self.terminals.map.get_mut(&buffer) {
            term.explicit = Some((cols.max(2), rows.max(1), layout));
            term.session.resize(cols.max(2), rows.max(1));
        }
    }

    fn live_terminal(&self, buffer: BufferId) -> Result<&TermBuf, WireError> {
        let term = self
            .terminals
            .map
            .get(&buffer)
            .ok_or_else(|| terminal_error(format!("buffer {buffer} is not a terminal")))?;
        if term.exited.is_some() {
            return Err(terminal_error("The terminal's program has exited"));
        }
        Ok(term)
    }

    /// Fit every terminal shown in a window to the smallest window showing it, unless a
    /// front end said its size since the layout last changed, and tell programs whether
    /// they have the focus. Runs after every command.
    pub(crate) fn terminals_fit_windows(&mut self) {
        if self.terminals.map.is_empty() {
            return;
        }
        let layout = self.window_layout_revision();
        let current = self.current_buffer();
        let buffers: Vec<BufferId> = self.terminals.map.keys().copied().collect();
        for buffer in buffers {
            let size = self
                .buffer_windows(buffer)
                .into_iter()
                .filter_map(|window| self.window_size(window))
                .reduce(|(l1, c1), (l2, c2)| (l1.min(l2), c1.min(c2)));
            let Some(term) = self.terminals.map.get_mut(&buffer) else {
                continue;
            };
            let focused = buffer == current;
            if focused != term.focused {
                term.focused = focused;
                term.session.focus(focused);
            }
            if term.explicit.is_some_and(|(_, _, at)| at == layout) {
                continue;
            }
            term.explicit = None;
            if let Some((lines, columns)) = size {
                let cols = columns.clamp(2, usize::from(u16::MAX)) as u16;
                let rows = lines.clamp(1, usize::from(u16::MAX)) as u16;
                term.session.resize(cols, rows);
            }
        }
    }

    // ----- the mirror ----------------------------------------------------------------------

    /// Apply what the terminals' sessions have to report. Called by
    /// [`Editor::poll_background`]; returns whether anything changed. What this costs
    /// grows with the rows that changed, not with the scrollback.
    pub(crate) fn terminals_poll(&mut self) -> bool {
        // What the threads that talk to other machines brought back.
        let mut changed = self.remote_poll();
        let buffers: Vec<BufferId> = self
            .terminals
            .map
            .iter()
            .filter(|(_, term)| term.session.has_update())
            .map(|(id, _)| *id)
            .collect();
        for buffer in buffers {
            changed |= self.terminal_take(buffer);
        }
        changed
    }

    /// Take and apply the update of one terminal.
    fn terminal_take(&mut self, buffer: BufferId) -> bool {
        let started = Instant::now();
        let Some(term) = self.terminals.map.get_mut(&buffer) else {
            return false;
        };
        let Some(update) = term.session.take_update(&mut term.grid) else {
            return false;
        };
        self.terminal_apply(buffer, update);
        for ended in std::mem::take(&mut self.terminals.ended) {
            self.packages_terminal_command_ended(ended);
        }
        if let Some(term) = self.terminals.map.get_mut(&buffer) {
            let took = started.elapsed();
            term.stats.updates += 1;
            term.stats.last_apply = took;
            term.stats.max_apply = term.stats.max_apply.max(took);
            term.stats.total_apply += took;
        }
        true
    }

    fn terminal_apply(&mut self, buffer: BufferId, mut update: Update) {
        // The connection to the daemon went, not the program: attach again. A remote
        // terminal keeps its buffer and screen meanwhile (TERM-0041).
        if update.lost && update.exited.is_some() {
            if self.remote_lost(buffer) {
                update.exited = None;
            } else if self.terminal_lost(buffer) {
                return;
            }
        }
        let follow = self.terminal_has_keys(buffer);
        // A bell counts only from a program that waits for its own line: a shell rings
        // for a completion that found nothing. Asking for the foreground costs a call
        // into the kernel, made only when something rang.
        let notified = update
            .attention
            .iter()
            .any(|a| matches!(a, edom_terminal::Attention::Notification { .. }));
        let rang = update
            .attention
            .iter()
            .any(|a| matches!(a, edom_terminal::Attention::Bell));
        let waits = notified || (rang && self.terminal_escape_program_runs(buffer));
        let cap = self.terminals.scrollback;
        let Some(term) = self.terminals.map.get_mut(&buffer) else {
            return;
        };
        let Some(leaf) = self.tree.buffer_mut(buffer) else {
            return;
        };
        term.modes = update.modes;
        if waits && term.waiting.is_none() {
            term.waiting = Some(Instant::now());
        }
        // A command that ended may have committed or switched branches: the packages hear
        // of it (the mode line's branch).
        let mut heads_stale = false;
        for event in &update.prompt_events {
            match event {
                edom_terminal::PromptEvent::OutputStart { command } => {
                    term.running = command.clone();
                    term.running_since = Some(Instant::now());
                }
                edom_terminal::PromptEvent::CommandEnd { exit_code } => {
                    term.last_command = Some((term.running.take(), *exit_code));
                    term.running_since = None;
                    heads_stale = true;
                }
                _ => {}
            }
        }
        if heads_stale {
            self.terminals.ended.push(buffer);
        }
        // The program ended earlier: nothing more is mirrored.
        if term.exited.is_some() {
            return;
        }
        let cursor = term.grid.cursor;
        let cursor_on = |y: usize| {
            (cursor.in_viewport && usize::from(cursor.y) == y).then_some(usize::from(cursor.x))
        };
        let history_start = |leaf: &crate::Buffer, lines: usize| {
            if lines == 0 {
                0
            } else {
                leaf.line_start(lines)
            }
        };

        // 1. The scrollback was taken again as a whole.
        if update.history_reset && !term.history.is_empty() {
            let end = history_start(leaf, term.history.len());
            leaf.mirror_replace(0, end, "");
            term.history.clear();
            term.stats.history_resets += 1;
        }
        // 1b. The scrollback was taken again and began with lines kept here: the newest
        // that were not what it has are taken back, and the oldest beyond it dropped.
        if update.history_retract > 0 || update.history_keep.is_some() {
            let len = term.history.len();
            let retract = update.history_retract.min(len);
            if retract > 0 {
                let start = history_start(leaf, len - retract);
                let end = history_start(leaf, len);
                leaf.mirror_replace(start, end, "");
                term.history.truncate(len - retract);
            }
            let len = term.history.len();
            let beyond = update.history_keep.and_then(|keep| len.checked_sub(keep));
            if let Some(drop) = beyond.filter(|drop| *drop > 0) {
                let end = history_start(leaf, drop);
                leaf.mirror_replace(0, end, "");
                term.history.drain(..drop);
            }
            term.stats.history_resets += 1;
        }
        // 2. A new size, or the first rows: the screen part as a whole.
        let mut rows = update.rows;
        if update.resized || term.screen_rows != term.grid.rows.len() {
            let start = history_start(leaf, term.history.len());
            let mut text = String::new();
            for (y, row) in term.grid.rows.iter().enumerate() {
                if y > 0 {
                    text.push('\n');
                }
                text.push_str(mirror_line(row, cursor_on(y)));
            }
            let end = leaf.len_chars();
            leaf.mirror_replace(start, end, &text);
            term.screen_rows = term.grid.rows.len();
            term.stats.rows_mirrored += term.screen_rows as u64;
            rows.clear();
        }
        // 3. Lines that went into the scrollback, before the screen.
        if !update.history.is_empty() {
            let start = history_start(leaf, term.history.len());
            let mut text = String::new();
            for line in &update.history {
                text.push_str(&line.text);
                text.push('\n');
                term.history.push_back(line.prompt);
            }
            leaf.mirror_replace(start, start, &text);
            term.stats.history_lines += update.history.len() as u64;
        }
        // 4. The oldest lines go beyond the limit.
        if term.history.len() > cap {
            let drop = term.history.len() - cap;
            let end = leaf.line_start(drop);
            leaf.mirror_replace(0, end, "");
            term.history.drain(..drop);
        }
        // 5. The rows that changed.
        let base = term.history.len();
        for y in rows {
            let y = usize::from(y);
            let Some(row) = term.grid.rows.get(y) else {
                continue;
            };
            let line = base + y;
            let (start, end) = (leaf.line_start(line), leaf.line_end(line));
            leaf.mirror_replace(start, end, mirror_line(row, cursor_on(y)));
            term.stats.rows_mirrored += 1;
        }
        // While the program has the keyboard, point is its cursor.
        if follow {
            let cursor = term.grid.cursor;
            let y = usize::from(cursor.y).min(term.screen_rows.saturating_sub(1));
            let line = base + y;
            let column = term
                .grid
                .rows
                .get(y)
                .map_or(0, |row| cell_to_char(row, usize::from(cursor.x)));
            let start = leaf.line_start(line);
            let pos = (start + column).min(leaf.line_end(line));
            leaf.set_point(pos);
        }
        // The program ended: say so at the end, and keep the buffer.
        if let Some(code) = update.exited {
            term.exited = Some(code);
            let what = match code {
                Some(code) => format!("\n\nProcess exited with code {code}"),
                None => "\n\nProcess was killed".to_owned(),
            };
            let end = leaf.len_chars();
            leaf.mirror_replace(end, end, &what);
        }
        let title = update.title;
        let daemon_host = term.daemon.as_ref().and_then(|d| d.host.clone());
        match (&update.pwd, daemon_host) {
            // A terminal on a host: its reports name paths there, never here; one naming
            // another host is ignored (remote-files R177).
            (Some(pwd), Some(host)) => {
                match remote::remote_reported_dir(&host, &term.dir, pwd) {
                    Some(dir) => {
                        term.dir = dir;
                        term.remote_host = None;
                    }
                    // Shown in the mode line as where the shell is, nothing more.
                    None => term.remote_host = reported_host(pwd),
                }
            }
            (Some(pwd), None) => {
                term.remote_host = reported_host(pwd).filter(|host| !is_local_host(host));
                // A program's output names no host: a path whose text looks remote is
                // not taken as a directory here, nor parsed as a host's (remote-files
                // R161).
                if let Some(dir) =
                    reported_dir(pwd).filter(|dir| !crate::remote::path_looks_remote(dir))
                {
                    term.dir = dir;
                }
            }
            (None, _) => {}
        }
        let exited = term.exited.is_some() && update.exited.is_some();
        let keep = term.keep_on_exit;
        self.tree.note_text(buffer);
        if let Some(title) = title {
            self.terminal_set_title(buffer, title);
        }
        if exited {
            let name = self.buffer_name(buffer).unwrap_or("").to_owned();
            self.set_message(format!("{name}: the program has exited"));
            if self.terminals.kill_on_exit && !keep {
                // As ghostel-kill-buffer-on-exit: the buffer goes with its program.
                let _ = self.remove_buffer(buffer);
                return;
            }
            if self.current_buffer() == buffer && self.evil_state() == Some(EvilState::Insert) {
                self.evil_set_state(EvilState::Normal);
            }
        }
    }

    /// The program set its title: it becomes part of the buffer's name.
    fn terminal_set_title(&mut self, buffer: BufferId, title: String) {
        // The program's title names the buffer: cut, without what disguises it (SEC-0101).
        let title = crate::unicode::shown_name(&title, crate::web::TITLE_CHARS_MAX);
        let Some(term) = self.terminals.map.get_mut(&buffer) else {
            return;
        };
        term.title.clone_from(&title);
        let base = term.base.trim_end_matches('*').to_owned();
        let wanted = if title.is_empty() {
            term.base.clone()
        } else {
            // The name says which terminal; the whole title is the switcher's (R38). An
            // agent's title is a sentence, too long for a mode line. A terminal edom named
            // (`*terminal*`, a project's `*terminal edom*`, a host's) is named by its title
            // alone: `*terminal: ` before every agent's title says nothing. One the owner
            // named keeps that name before the title.
            let short = crate::unicode::shown_name(&title, TERMINAL_NAME_TITLE_CHARS);
            match base.starts_with("*terminal") && !base.contains(": ") {
                true => short,
                false => format!("{base}: {short}*"),
            }
        };
        let name = self.terminal_unique_name(&wanted, Some(buffer));
        if self.buffer_name(buffer) != Some(name.as_str()) {
            self.rename_node(buffer, &name);
            self.note_session_change();
        }
    }

    // ----- who has the keyboard ------------------------------------------------------------

    /// The terminal that has the keyboard, if one has: the current buffer, when it is a
    /// terminal whose program runs, no prompt is open, and evil is in insert state (or
    /// evil is off and `terminal-normal-state` was not run).
    pub fn terminal_keys_owner(&self) -> Option<BufferId> {
        let buffer = self.current_buffer();
        self.terminal_has_keys(buffer).then_some(buffer)
    }

    pub(crate) fn terminal_has_keys(&self, buffer: BufferId) -> bool {
        let Some(term) = self.terminals.map.get(&buffer) else {
            return false;
        };
        if self.current_buffer() != buffer || self.minibuffer().is_some() || term.exited.is_some() {
            return false;
        }
        match self.evil_state() {
            Some(state) => state == EvilState::Insert,
            None => term.typing,
        }
    }

    /// Keymap lookup while the terminal of `buffer` has the keyboard: only
    /// [`TERMINAL_INSERT_LAYER`], and every other single key is the program's.
    pub(crate) fn terminal_lookup(&self, buffer: BufferId, keys: &[KeyChord]) -> Lookup<'_> {
        // The leader, `C-c SPC ...`, is a key of the layer bound to the leader map
        // (`evil-leader-alt-key`, decision 0142); an init file may bind others to keymaps
        // (`C-c w` to `evil-window-map`).
        let found = self.keymaps.lookup_ranked(buffer, keys, |layer, _| {
            (layer == TERMINAL_INSERT_LAYER).then_some(0)
        });
        match found {
            Lookup::Unbound if keys.len() == 1 => Lookup::Command {
                command: &self.terminals.pass_key,
                layer: TERMINAL_INSERT_LAYER,
                remapped_from: None,
            },
            found => found,
        }
    }

    /// What `describe-key` lists for `keys` while the terminal has the keyboard.
    pub(crate) fn terminal_key_bindings(
        &self,
        buffer: BufferId,
        keys: &[KeyChord],
    ) -> Vec<KeyBinding> {
        let target = match self.terminal_lookup(buffer, keys) {
            Lookup::Command { command, .. } => BindingTarget::Command(command.to_string()),
            Lookup::Prefix => BindingTarget::Prefix,
            Lookup::Unbound => return Vec::new(),
        };
        vec![KeyBinding {
            layer: TERMINAL_INSERT_LAYER.to_owned(),
            precedence: TERMINAL_PRECEDENCE,
            target,
        }]
    }

    /// The first chords of the keys edom keeps while a terminal has the keyboard.
    pub fn terminal_kept_keys(&self) -> Vec<KeyChord> {
        let mut kept: Vec<KeyChord> = self
            .layer_bindings(TERMINAL_INSERT_LAYER)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(keys, _)| keys.chords().first().copied())
            .collect();
        kept.sort_unstable();
        kept.dedup();
        kept
    }

    /// Give the keyboard to the program of `buffer`, with point at its cursor.
    fn terminal_enter(&mut self, buffer: BufferId) -> Result<(), WireError> {
        self.live_terminal(buffer)?;
        if let Some(term) = self.terminals.map.get_mut(&buffer) {
            term.typing = true;
        }
        if self.evil_enabled() && self.current_buffer() == buffer {
            self.evil_cancel_pending();
            self.evil_set_state(EvilState::Insert);
        }
        self.terminal_point_to_cursor(buffer);
        Ok(())
    }

    // ----- the command line, edited from normal state ----------------------------------
    //
    // As ghostel's evil package does it: an operator on the shell's input line is applied
    // by the shell's own line editor, driven with arrow keys and backspaces, and `i`, `a`,
    // `I`, `A` move the shell's cursor to where point is before giving it the keyboard.

    /// The shell's input line, when a shell is waiting at a prompt on the primary screen:
    /// its buffer line, where input starts (after the prompt, when the shell marks it or the
    /// line begins with a prompt marker), where it ends, and the cursor, as characters.
    fn terminal_input(&self, buffer: BufferId) -> Option<InputLine> {
        let term = self.terminals.map.get(&buffer)?;
        let grid = &term.grid;
        if term.exited.is_some() || grid.alternate_screen || !grid.cursor.in_viewport {
            return None;
        }
        let y = usize::from(grid.cursor.y);
        let row = grid.rows.get(y).filter(|_| y < term.screen_rows)?;
        let cursor = cell_to_char(row, usize::from(grid.cursor.x));
        let semantic =
            |kind: edom_terminal::Semantic| row.cells.iter().position(|cell| cell.semantic == kind);
        let start = if let Some(x) = semantic(edom_terminal::Semantic::Input) {
            Some(cell_to_char(row, x))
        } else if let Some(x) = row
            .cells
            .iter()
            .rposition(|cell| cell.semantic == edom_terminal::Semantic::Prompt)
        {
            Some(cell_to_char(row, x + 1))
        } else {
            let line = row.line();
            let rest = line.strip_prefix(' ').unwrap_or(line);
            let skip = line.chars().count() - rest.chars().count();
            PROMPT_MARKERS
                .iter()
                .find(|m| rest.starts_with(**m))
                .map(|m| skip + m.chars().count())
        };
        let end = if suggestion_after(row, usize::from(grid.cursor.x)) {
            cursor
        } else {
            row.line().chars().count().max(cursor)
        };
        Some(InputLine {
            line: term.history.len() + y,
            start: start.filter(|s| *s <= cursor),
            end,
            cursor,
        })
    }

    /// The characters `[start, end)` of terminal `buffer` (positions in the buffer), or the
    /// lines `first..=last` (`lines`), cut down to the shell's input, when the input line
    /// is among them; `None` when the range is not on the input line.
    pub(crate) fn terminal_input_range(
        &self,
        buffer: BufferId,
        range: (usize, usize),
        lines: bool,
    ) -> Option<(usize, usize)> {
        let input = self.terminal_input(buffer)?;
        let leaf = self.buffer(buffer)?;
        let line_start = leaf.line_start(input.line);
        let (from, to) = if lines {
            if !(range.0..=range.1).contains(&input.line) {
                return None;
            }
            (input.start.unwrap_or(0), input.end)
        } else {
            let (start, end) = range;
            let last = end.saturating_sub(1).max(start);
            if leaf.line_of(start) != input.line || leaf.line_of(last) != input.line {
                return None;
            }
            (start - line_start, end - line_start)
        };
        let from = from.max(input.start.unwrap_or(0));
        let to = to.min(input.end).max(from);
        Some((line_start + from, line_start + to))
    }

    /// Move the shell's cursor to buffer position `pos` on the input line (clamped to the
    /// input) with arrow keys. Returns where it was sent, or `None` with no input line.
    pub(crate) fn terminal_move_cursor(&mut self, buffer: BufferId, pos: usize) -> Option<usize> {
        let input = self.terminal_input(buffer)?;
        let line_start = self.buffer(buffer)?.line_start(input.line);
        let target = pos
            .saturating_sub(line_start)
            .clamp(input.start.unwrap_or(0), input.end);
        let code = if target > input.cursor {
            KeyCode::Right
        } else {
            KeyCode::Left
        };
        let term = self.terminals.map.get(&buffer)?;
        // `Session::key` writes each key as it encodes it.
        for _ in 0..target.abs_diff(input.cursor) {
            term.session.key(&KeyInput::plain(code));
        }
        Some(line_start + target)
    }

    /// A motion's target in terminal `buffer`, where the shell's input line changes it
    /// (as evil-ghostel's motions do): `^` goes to the start of the input, after the
    /// prompt; `j` and `RET` do not go below the input line; `G` without a count goes to
    /// the shell's cursor. Everywhere else, and in any other buffer, `target` as it is.
    pub(crate) fn terminal_motion(
        &self,
        buffer: BufferId,
        motion: crate::evil::motion::Motion,
        count: Option<usize>,
        pos: usize,
        target: Option<usize>,
    ) -> Option<usize> {
        use crate::evil::motion::Motion;
        let Some(input) = self
            .terminals
            .map
            .contains_key(&buffer)
            .then(|| self.terminal_input(buffer))
            .flatten()
        else {
            return target;
        };
        let Some(leaf) = self.buffer(buffer) else {
            return target;
        };
        let line_start = leaf.line_start(input.line);
        let here = leaf.line_of(pos);
        match motion {
            Motion::FirstNonBlank if here == input.line => match input.start {
                Some(start) => Some(line_start + start),
                None => target,
            },
            Motion::Down | Motion::DownFirstNonBlank if here <= input.line => {
                let target = target?;
                if leaf.line_of(target) <= input.line {
                    return Some(target);
                }
                let column = target - leaf.line_start(leaf.line_of(target));
                Some((line_start + column).min(line_start + input.end))
            }
            Motion::LastLine if count.is_none() => Some(line_start + input.cursor),
            _ => target,
        }
    }

    /// Delete `[start, end)` of the input line through the shell: the cursor to `end`, then
    /// as many backspaces as characters. Point goes to `start`.
    pub(crate) fn terminal_delete_input(
        &mut self,
        buffer: BufferId,
        start: usize,
        end: usize,
    ) -> Result<(), WireError> {
        if start < end && self.terminal_move_cursor(buffer, end).is_some() {
            let term = self.live_terminal(buffer)?;
            for _ in start..end {
                term.session.key(&KeyInput::plain(KeyCode::Backspace));
            }
        }
        if let Some(leaf) = self.tree.buffer_mut(buffer) {
            leaf.set_point(start);
        }
        Ok(())
    }

    /// Give the keyboard to the program of `buffer` with its cursor moved to `pos` when that
    /// is on the input line (clamped to the input); elsewhere point goes to the cursor.
    pub(crate) fn terminal_insert_at(
        &mut self,
        buffer: BufferId,
        pos: Option<usize>,
    ) -> Result<(), WireError> {
        let moved = pos.and_then(|pos| self.terminal_move_cursor(buffer, pos));
        self.terminal_enter(buffer)?;
        if let Some(pos) = moved {
            // The shell echoes the move a little later; point is already where it will be.
            if let Some(leaf) = self.tree.buffer_mut(buffer) {
                leaf.set_point(pos);
            }
        }
        Ok(())
    }

    /// Where `i`, `a`, `I` or `A` puts the shell's cursor: point, after point, the start or
    /// the end of the input; `None` when point is not on the input line.
    fn terminal_insert_target(&self, buffer: BufferId, how: InsertAt) -> Option<usize> {
        let input = self.terminal_input(buffer)?;
        let leaf = self.buffer(buffer)?;
        let point = leaf.point();
        if leaf.line_of(point) != input.line {
            return None;
        }
        let line_start = leaf.line_start(input.line);
        Some(match how {
            InsertAt::Point => point,
            InsertAt::After => (point + 1).min(line_start + input.end),
            InsertAt::Start => line_start + input.start.unwrap_or(0),
            InsertAt::End => line_start + input.end,
        })
    }

    /// Take the keyboard back from the program of `buffer`: normal state, or with evil
    /// off, the buffer's own keys.
    fn terminal_leave(&mut self, buffer: BufferId) {
        if let Some(term) = self.terminals.map.get_mut(&buffer) {
            term.typing = false;
            term.peek = None;
        }
        if self.evil_state_of(buffer) == Some(EvilState::Insert) {
            self.evil_set_state_of(buffer, EvilState::Normal);
        }
    }

    fn terminal_point_to_cursor(&mut self, buffer: BufferId) {
        let Some(term) = self.terminals.map.get(&buffer) else {
            return;
        };
        let Some(leaf) = self.tree.buffer(buffer) else {
            return;
        };
        let cursor = term.grid.cursor;
        let y = usize::from(cursor.y).min(term.screen_rows.saturating_sub(1));
        let line = term.history.len() + y;
        let column = term
            .grid
            .rows
            .get(y)
            .map_or(0, |row| cell_to_char(row, usize::from(cursor.x)));
        let pos = (leaf.line_start(line) + column).min(leaf.line_end(line));
        if let Some(leaf) = self.tree.buffer_mut(buffer) {
            leaf.set_point(pos);
        }
    }

    // ----- prompts, output, links ----------------------------------------------------------

    /// Whether line `line` of terminal buffer `buffer` starts a prompt, by the shell's
    /// marks (OSC 133).
    fn terminal_marked_prompt(&self, buffer: BufferId, line: usize) -> bool {
        let Some(term) = self.terminals.map.get(&buffer) else {
            return false;
        };
        let history = term.history.len();
        let prompt = if line < history {
            term.history[line]
        } else {
            term.grid
                .rows
                .get(line - history)
                .map_or(RowPrompt::None, |row| row.prompt)
        };
        prompt == RowPrompt::Prompt
    }

    /// The lines that start prompts: by the shell's marks, and with `markers` also those
    /// that begin with an input marker. Each with the position to land on.
    fn terminal_prompt_lines(&self, buffer: BufferId, markers: bool) -> Vec<(usize, usize)> {
        let Some(leaf) = self.buffer(buffer) else {
            return Vec::new();
        };
        let mut found = Vec::new();
        let lines = self
            .terminals
            .map
            .get(&buffer)
            .map_or(0, |term| term.history.len() + term.screen_rows)
            .min(leaf.len_lines());
        for line in 0..lines {
            let start = leaf.line_start(line);
            if self.terminal_marked_prompt(buffer, line) {
                found.push((line, start));
                continue;
            }
            if markers {
                let text: String = leaf.rope().line(line).chars().take(4).collect();
                let rest = text.strip_prefix(' ').unwrap_or(&text);
                let skip = text.chars().count() - rest.chars().count();
                if let Some(marker) = PROMPT_MARKERS.iter().find(|m| rest.starts_with(**m)) {
                    found.push((line, start + skip + marker.chars().count()));
                }
            }
        }
        found
    }

    /// Move point to the `count`th prompt after (`count` > 0) or before point.
    fn terminal_jump_prompt(
        &mut self,
        buffer: BufferId,
        count: i64,
        markers: bool,
    ) -> Result<(), WireError> {
        if !self.is_terminal(buffer) {
            return Err(terminal_error("Not a terminal"));
        }
        let point = self.buf(buffer)?.point();
        let here = self.buf(buffer)?.line_of(point);
        let prompts = self.terminal_prompt_lines(buffer, markers);
        let target = if count > 0 {
            prompts
                .iter()
                .filter(|(line, _)| *line > here)
                .nth(count as usize - 1)
        } else {
            prompts
                .iter()
                .rev()
                .filter(|(line, _)| *line < here)
                .nth(count.unsigned_abs() as usize - 1)
        };
        let Some(&(_, pos)) = target else {
            return Err(WireError::new(
                crate::search::SEARCH_FAILED,
                if count > 0 {
                    "No next prompt"
                } else {
                    "No previous prompt"
                },
            ));
        };
        if let Some(leaf) = self.tree.buffer_mut(buffer) {
            leaf.set_point(pos);
        }
        Ok(())
    }

    /// The output of the last command that has one: the lines between the last two
    /// prompts the shell marked, without the command lines and without blank lines at the
    /// end. With the program still running, from the last prompt to the end.
    pub fn terminal_last_output(&self, buffer: BufferId) -> Option<String> {
        let leaf = self.buffer(buffer)?;
        let term = self.terminals.map.get(&buffer)?;
        let total = (term.history.len() + term.screen_rows).min(leaf.len_lines());
        let prompts: Vec<usize> = (0..total)
            .filter(|&line| self.terminal_marked_prompt(buffer, line))
            .collect();
        let (from, to) = match prompts.as_slice() {
            [] => return None,
            [only] => (*only, total),
            [.., previous, last] => {
                // The cursor's row is the prompt waiting for the next command when the
                // last command has finished.
                let cursor_line = term.history.len() + usize::from(term.grid.cursor.y);
                if *last >= cursor_line {
                    (*previous, *last)
                } else {
                    (*last, total)
                }
            }
        };
        // The command line, and the rows of a prompt that spans several.
        let mut first = from + 1;
        while first < to {
            let history = term.history.len();
            let prompt = if first < history {
                term.history[first]
            } else {
                term.grid
                    .rows
                    .get(first - history)
                    .map_or(RowPrompt::None, |row| row.prompt)
            };
            if prompt != RowPrompt::Continuation {
                break;
            }
            first += 1;
        }
        let mut lines: Vec<String> = (first..to)
            .map(|line| {
                let start = leaf.line_start(line);
                let end = leaf.line_end(line);
                leaf.rope().slice(start..end).to_string()
            })
            .collect();
        while lines.last().is_some_and(|line| line.trim().is_empty()) {
            lines.pop();
        }
        Some(lines.join("\n"))
    }

    /// The address of the hyperlink (OSC 8) at `pos` of terminal `buffer`, if there is
    /// one there.
    pub fn terminal_link_at(&self, buffer: BufferId, pos: usize) -> Option<String> {
        let leaf = self.buffer(buffer)?;
        let term = self.terminals.map.get(&buffer)?;
        let line = leaf.line_of(pos);
        let column = pos - leaf.line_start(line);
        let history = term.history.len();
        if line >= history {
            let row = term.grid.rows.get(line - history)?;
            let x = char_to_cell(row, column);
            return row.link_at(x as u16).map(str::to_owned);
        }
        // A line of the scrollback: the terminal's own scrollback has the cells. Its
        // lines and the buffer's end together, at the screen.
        let rows = term.session.scrollback_rows();
        let y = (rows + line).checked_sub(history)?;
        term.session.hyperlink_in_screen(column as u16, y as u32)
    }

    /// The text a terminal shows for the hyperlink at `pos`: the characters of its line
    /// around `pos` that carry the same link. Empty if there is none.
    pub fn terminal_link_text_at(&self, buffer: BufferId, pos: usize) -> String {
        let Some(uri) = self.terminal_link_at(buffer, pos) else {
            return String::new();
        };
        let Some(leaf) = self.buffer(buffer) else {
            return String::new();
        };
        let line = leaf.line_of(pos);
        let start = leaf.line_start(line);
        let end = leaf.line_end(line);
        let text: Vec<char> = leaf
            .substring(start, end)
            .unwrap_or_default()
            .chars()
            .collect();
        let same = |column: usize| {
            self.terminal_link_at(buffer, start + column).as_deref() == Some(uri.as_str())
        };
        let at = pos - start;
        let mut first = at;
        while first > 0 && same(first - 1) {
            first -= 1;
        }
        let mut last = at;
        while last + 1 < text.len() && same(last + 1) {
            last += 1;
        }
        text.get(first..=last.min(text.len().saturating_sub(1)))
            .map(|chars| chars.iter().collect())
            .unwrap_or_default()
    }

    // ----- finding terminals ---------------------------------------------------------------

    /// The terminals of the current workspace whose program runs, in order of their ids.
    fn terminals_here(&self) -> Vec<BufferId> {
        let workspace = self.current_workspace();
        self.terminals()
            .into_iter()
            .filter(|id| {
                self.buffer_workspace(*id).is_none_or(|w| w == workspace)
                    && self.terminal_exit(*id).is_none()
            })
            .collect()
    }

    /// What terminal `buffer` was started as (`*terminal*`, a project's, a name the owner
    /// gave it): its name before a program's title, and what a session saves.
    pub(crate) fn terminal_base(&self, buffer: BufferId) -> Option<&str> {
        self.terminals
            .map
            .get(&buffer)
            .map(|term| term.base.as_str())
    }

    /// The terminal started as `base` in the current workspace, if it runs.
    pub(crate) fn terminal_named(&self, base: &str) -> Option<BufferId> {
        self.terminals_here().into_iter().find(|id| {
            self.terminals
                .map
                .get(id)
                .is_some_and(|term| term.base == base)
        })
    }

    /// Show terminal `buffer` in the selected window and give it the keyboard.
    pub(crate) fn terminal_show(&mut self, buffer: BufferId) -> Result<(), WireError> {
        self.switch_to_buffer(buffer)?;
        if self.terminal_exit(buffer).is_none() {
            self.terminal_enter(buffer)?;
        }
        Ok(())
    }

    /// The default terminal: the running `*terminal*` of the workspace, or a new one.
    fn terminal_default(&mut self) -> Result<(), WireError> {
        let buffer = match self.terminal_named(TERMINAL_BUFFER) {
            Some(buffer) => buffer,
            None => self.open_terminal(None, None)?,
        };
        self.terminal_show(buffer)
    }

    /// A new terminal, named `name` if given.
    fn terminal_new(&mut self, name: Option<&str>) -> Result<(), WireError> {
        let name = name
            .filter(|name| !name.is_empty())
            .map(|name| format!("*terminal: {name}*"));
        let buffer = self.open_terminal(None, name.as_deref())?;
        self.terminal_show(buffer)
    }

    /// Restore a terminal of a saved session: attached again to its session in the daemon
    /// when that still runs (`ptyd`, TERM-0031), else a new shell in the directory it was
    /// in.
    pub(crate) fn restore_terminal_buffer(
        &mut self,
        workspace: crate::tree::NodeId,
        name: &str,
        dir: &str,
        ptyd: Option<&str>,
        host: Option<&str>,
    ) -> Result<BufferId, String> {
        // A saved name is the base and, after `: `, the program's title (any base: a
        // project's terminal is `*terminal edom*`, one the owner named its own). Only the
        // base comes back; the title is set again by the program. Keeping the whole name
        // as the base made each restart add the title once more (TERM-0044).
        let base = saved_terminal_base(name);
        // On another machine: its buffer comes back at once, attached when the host
        // answers, and tried again with backoff while it does not (TERM-0041).
        if let (Some(id), Some(host)) = (ptyd, host) {
            return self
                .attach_remote_terminal_in(
                    workspace,
                    host,
                    id,
                    Some(&base),
                    Some(PathBuf::from(dir)),
                    true,
                )
                .map_err(|error| error.message);
        }
        if let Some(id) = ptyd {
            let session = self
                .terminal_sessions()
                .into_iter()
                .find(|info| info.id == id && info.exited.is_none() && !info.attached);
            if let Some(info) = session {
                // The daemon kept the base the terminal was made with: that is the one
                // to name it by, whatever the saved name grew into.
                let base = sessions::meta_base(&info.meta).unwrap_or_else(|| base.clone());
                let saved = Some(PathBuf::from(dir));
                if let Ok(buffer) =
                    self.attach_terminal_in(workspace, id, Some(&base), saved, (80, 24))
                {
                    return Ok(buffer);
                }
            }
        }
        // The windows are being rebuilt: start at the usual size, fitted after the next
        // command.
        self.open_terminal_in(
            workspace,
            Some(PathBuf::from(dir)),
            Some(&base),
            (80, 24),
            None,
        )
        .map_err(|error| error.message)
    }

    /// What brings terminal `buffer` back in a saved session: its directory.
    pub(crate) fn terminal_saved_dir(&self, buffer: BufferId) -> Option<String> {
        let term = self.terminals.map.get(&buffer)?;
        term.dir.to_str().map(str::to_owned)
    }

    /// The daemon session terminal `buffer` is attached to, for a saved session, while
    /// its program runs.
    pub(crate) fn terminal_saved_session(&self, buffer: BufferId) -> Option<String> {
        let term = self.terminals.map.get(&buffer)?;
        if term.exited.is_some() {
            return None;
        }
        term.daemon
            .as_ref()
            .map(|daemon| daemon.id.clone())
            .filter(|id| !id.is_empty())
    }
}

/// The base of a terminal's saved name: what is before the first `: ` (the program's
/// title follows it), closed with `*` again.
fn saved_terminal_base(name: &str) -> String {
    name.split_once(": ")
        .filter(|_| name.starts_with('*'))
        .map_or(name.to_owned(), |(base, _)| format!("{base}*"))
}

/// The buffer a terminal command acts on: the invoking buffer, which must be a terminal.
fn require_terminal(ed: &Editor, buffer: BufferId) -> Result<(), WireError> {
    if ed.is_terminal(buffer) {
        Ok(())
    } else {
        Err(terminal_error("The current buffer is not a terminal"))
    }
}

fn string_arg(inv: &crate::command::Invocation) -> Result<Option<&str>, WireError> {
    match inv.args.first() {
        None => Ok(None),
        Some(Value::Str(text)) => Ok(Some(text)),
        Some(other) => Err(WireError::new(
            BAD_INPUT,
            format!("{} takes a string, not {other:?}", inv.command),
        )),
    }
}

fn count(inv: &crate::command::Invocation) -> i64 {
    inv.prefix_arg.unwrap_or(1)
}

/// Define the terminal layers and commands and their keys.
pub(crate) fn install(ed: &mut Editor) {
    use Effect::{External, Local};

    for layer in [
        TERMINAL_LAYER,
        TERMINAL_NORMAL_LAYER,
        TERMINAL_VISUAL_LAYER,
        TERMINAL_EMACS_LAYER,
        TERMINAL_INSERT_LAYER,
    ] {
        ed.define_layer(layer, TERMINAL_PRECEDENCE);
    }
    // vterm's name of the keymap (decision 0125).
    ed.alias_layer("vterm-mode-map", TERMINAL_LAYER);

    ed.define_core_setting(
        crate::settings::spec(
            TERMINAL_ESCAPE_PROGRAMS,
            crate::package::SettingKind::ListOf(&crate::package::SettingKind::Str),
            Value::List(Vec::new()),
            "The programs whose ESC in a terminal's insert state leaves insert state even \
             while they are full-screen, by the name of the program in the foreground (a nix \
             wrapper's .NAME-unwrapped counts as NAME): programs that read their own line, \
             such as Claude Code, Codex and OpenCode, whose own ESC is then ESC in normal \
             state. A bell from one of them marks the terminal as waiting for you. \
             (setopt terminal-escape-programs '(\"claude\" \"codex\"))",
        ),
        None,
    );

    ed.define_command(
        Command::new(
            TERMINAL_PASS_KEY,
            External,
            "The key goes to the terminal's program: the terminal has the keyboard (insert state, \
             or evil is off), and only the keys bound in the layer terminal/insert stay with edom. \
             The key is encoded as the program asked: the legacy sequences, or the Kitty keyboard \
             protocol. With an input method on (C-\\) the keys of a sequence such as \\to are \
             composed in edom, shown at the cursor, and the program gets what they become.",
            here!(),
        )
        .run(|ed, inv| {
            require_terminal(ed, inv.buffer)?;
            let Some(chord) = inv.last_key else {
                return Ok(());
            };
            // The input method composes what it is given; the program gets the result.
            if let Some(composed) = ed.input_method_compose(inv.buffer, chord) {
                return composed;
            }
            ed.terminal_send_key(inv.buffer, chord)
        }),
    );
    ed.define_command(
        Command::new(
            "terminal-escape",
            External,
            "ESC in a terminal: while a full-screen program runs on the alternate screen (vim, \
             less) it goes to the program; otherwise, and always for the programs of \
             terminal-escape-programs (such as Claude Code), it leaves insert state for \
             the scrollback, where ESC goes to such a program. C-c C-r sends it to the program \
             always; C-c C-e sends one; C-c C-n always leaves.",
            here!(),
        )
        .keys(&[(TERMINAL_INSERT_LAYER, "ESC")])
        .run(|ed, inv| {
            require_terminal(ed, inv.buffer)?;
            // ESC first ends a sequence the input method is composing, and only that.
            let escape = KeyChord::named(NamedKey::Escape);
            if let Some(composed) = ed.input_method_compose(inv.buffer, escape) {
                return composed;
            }
            if ed.terminal_escape_to_program(inv.buffer) {
                ed.terminal_send_key(inv.buffer, KeyChord::named(NamedKey::Escape))
            } else {
                ed.terminal_leave(inv.buffer);
                Ok(())
            }
        }),
    );
    ed.define_command(
        Command::new(
            "terminal-send-escape",
            External,
            "Send ESC to the terminal's program, whatever ESC itself would do: Claude Code's \
             interrupt from insert state.",
            here!(),
        )
        .keys(&[(TERMINAL_INSERT_LAYER, "C-c C-e")])
        .run(|ed, inv| {
            require_terminal(ed, inv.buffer)?;
            ed.terminal_send_key(inv.buffer, KeyChord::named(NamedKey::Escape))
        }),
    );
    ed.define_command(
        Command::new(
            "terminal-normal-escape",
            External,
            "ESC in a terminal's normal state: with a count, cancel it as evil's ESC does; \
             otherwise, while a full-screen program or one of terminal-escape-programs \
             (such as Claude Code) runs, send ESC to it, so that ESC ESC from insert state \
             interrupts Claude Code. At a shell prompt nothing is sent: zsh would take the ESC \
             as Meta for the next key.",
            here!(),
        )
        .keys(&[(TERMINAL_NORMAL_LAYER, "ESC")])
        .run(|ed, inv| {
            require_terminal(ed, inv.buffer)?;
            let running = ed
                .terminals
                .map
                .get(&inv.buffer)
                .filter(|term| term.exited.is_none())
                .map(|term| term.modes.alternate_screen);
            let send = inv.prefix_arg.is_none()
                && running.is_some_and(|alternate| {
                    alternate || ed.terminal_escape_program_runs(inv.buffer)
                });
            ed.evil_cancel_pending();
            if send {
                ed.terminal_send_key(inv.buffer, KeyChord::named(NamedKey::Escape))
            } else {
                Ok(())
            }
        }),
    );
    ed.define_command(
        Command::new(
            "terminal-normal-state",
            Local,
            "Leave the terminal's insert state for the scrollback, whatever runs in it: normal \
             state with evil, the buffer's own keys without. i or a goes back to the program.",
            here!(),
        )
        .keys(
            // ghostel's evil package has C-c <escape>; with evil on, ESC abandons an unfinished
            // key sequence before it is looked up, so here it is C-c C-n.
            &[(TERMINAL_INSERT_LAYER, "C-c C-n")],
        )
        .run(|ed, inv| {
            require_terminal(ed, inv.buffer)?;
            ed.terminal_leave(inv.buffer);
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "terminal-toggle-send-escape",
            Local,
            "Toggle where ESC goes in this terminal's insert state: to the program always, or \
             (the default) to the program only while it is on the alternate screen.",
            here!(),
        )
        .keys(&[
            (TERMINAL_INSERT_LAYER, "C-c C-r"),
            (TERMINAL_LAYER, "C-c C-r"),
        ])
        .run(|ed, inv| {
            require_terminal(ed, inv.buffer)?;
            let Some(term) = ed.terminals.map.get_mut(&inv.buffer) else {
                return Ok(());
            };
            term.escape = match term.escape {
                Escape::Auto => Escape::Program,
                Escape::Program => Escape::Auto,
            };
            let message = match term.escape {
                Escape::Program => "ESC goes to the program; C-c C-n leaves insert state",
                Escape::Auto => "ESC goes to the program on the alternate screen only",
            };
            ed.set_message(message);
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "terminal-insert",
            External,
            "Give the keyboard back to the terminal's program. With point on the shell's input \
             line, the shell's cursor is moved to point first (by arrow keys); elsewhere point \
             goes to the cursor: the prompt, wherever point was in the scrollback.",
            here!(),
        )
        .keys(&[
            (TERMINAL_NORMAL_LAYER, "i"),
            (TERMINAL_EMACS_LAYER, "C-c C-k"),
        ])
        .run(|ed, inv| {
            require_terminal(ed, inv.buffer)?;
            let at = ed.terminal_insert_target(inv.buffer, InsertAt::Point);
            ed.terminal_insert_at(inv.buffer, at)
        }),
    );
    for (name, key, how, doc) in [
        ("terminal-append", "a", InsertAt::After, "after point"),
        (
            "terminal-insert-line",
            "I",
            InsertAt::Start,
            "to the start of the input, after the prompt",
        ),
        (
            "terminal-append-line",
            "A",
            InsertAt::End,
            "to the end of the input",
        ),
    ] {
        ed.define_command(
            Command::new(
                name,
                External,
                format!(
                    "Give the keyboard back to the terminal's program, its cursor moved {doc} \
                     when point is on the shell's input line; elsewhere point goes to the cursor."
                ),
                here!(),
            )
            .keys(&[(TERMINAL_NORMAL_LAYER, key)])
            .run(move |ed, inv| {
                require_terminal(ed, inv.buffer)?;
                let at = ed.terminal_insert_target(inv.buffer, how);
                ed.terminal_insert_at(inv.buffer, at)
            }),
        );
    }
    ed.define_command(
        Command::new(
            "terminal-undo",
            External,
            "Undo in the shell's line editor: sends C-_ (readline's and zsh's undo).",
            here!(),
        )
        .keys(&[(TERMINAL_NORMAL_LAYER, "u")])
        .run(|ed, inv| {
            require_terminal(ed, inv.buffer)?;
            ed.terminal_send(inv.buffer, &[0x1F])
        }),
    );
    ed.define_command(
        Command::new(
            "terminal-send-ctrl-c",
            External,
            "Send C-c to the terminal's program (C-c itself is the prefix of edom's terminal \
             keys).",
            here!(),
        )
        .keys(&[
            (TERMINAL_INSERT_LAYER, "C-c C-c"),
            (TERMINAL_LAYER, "C-c C-c"),
        ])
        .run(|ed, inv| {
            require_terminal(ed, inv.buffer)?;
            ed.terminal_send_key(inv.buffer, KeyChord::ctrl('c'))
        }),
    );
    ed.define_command(
        Command::new(
            "terminal-send-newline",
            External,
            "Send a literal newline (C-j) to the terminal's program: a new line in a multi-line \
             prompt (OpenCode, Claude Code) without submitting it.",
            here!(),
        )
        .keys(&[
            (TERMINAL_INSERT_LAYER, "S-RET"),
            (TERMINAL_INSERT_LAYER, "M-RET"),
        ])
        .run(|ed, inv| {
            require_terminal(ed, inv.buffer)?;
            ed.terminal_send(inv.buffer, b"\n")
        }),
    );
    ed.define_command(
        Command::new(
            "terminal-paste",
            External,
            "Paste the last kill into the terminal's program, bracketed if the program asked for \
             bracketed paste, and give it the keyboard.",
            here!(),
        )
        .keys(&[
            (TERMINAL_INSERT_LAYER, "s-v"),
            (TERMINAL_EMACS_LAYER, "C-y"),
        ])
        .run(|ed, inv| {
            require_terminal(ed, inv.buffer)?;
            let Some(text) = ed.take_yank() else {
                ed.set_message("Nothing to paste");
                return Ok(());
            };
            if ed.terminal_paste_asking(inv.buffer, text)? {
                ed.terminal_enter(inv.buffer)?;
            }
            Ok(())
        }),
    );
    for (name, key, how, doc) in [
        ("terminal-paste-after", "p", InsertAt::After, "after point"),
        ("terminal-paste-before", "P", InsertAt::Point, "at point"),
    ] {
        ed.define_command(
            Command::new(
                name,
                External,
                format!(
                    "Paste the last kill into the shell's input {doc} (the shell's cursor is \
                     moved there first when point is on the input line), staying in normal state."
                ),
                here!(),
            )
            .keys(&[(TERMINAL_NORMAL_LAYER, key)])
            .run(move |ed, inv| {
                require_terminal(ed, inv.buffer)?;
                let Some(text) = ed.take_yank() else {
                    ed.set_message("Nothing to paste");
                    return Ok(());
                };
                if let Some(at) = ed.terminal_insert_target(inv.buffer, how) {
                    ed.terminal_move_cursor(inv.buffer, at);
                }
                ed.terminal_paste_asking(inv.buffer, text).map(|_| ())
            }),
        );
    }
    ed.define_command(
        Command::new(
            "terminal-interrupt",
            External,
            "Send SIGINT to what runs in the terminal now (its foreground process group).",
            here!(),
        )
        .keys(&[(TERMINAL_LAYER, "C-c C-\\")])
        .run(|ed, inv| {
            require_terminal(ed, inv.buffer)?;
            let term = ed.live_terminal(inv.buffer)?;
            term.session
                .signal(edom_terminal::Signal::Interrupt)
                .map_err(|error| terminal_error(error.to_string()))
        }),
    );
    for (name, key, down) in [
        ("terminal-next-line", "j", true),
        ("terminal-previous-line", "k", false),
    ] {
        ed.define_command(
            Command::new(
                name,
                External,
                "Move a line in the terminal buffer. Past the edge of a fullscreen program, \
                 scroll its content as with the mouse wheel.",
                here!(),
            )
            .keys(&[(TERMINAL_NORMAL_LAYER, key)])
            .run(move |ed, inv| ed.terminal_move_line(inv, down)),
        );
    }
    ed.define_command(
        Command::new(
            "terminal-previous-prompt",
            Local,
            "Move to the previous shell prompt (count times): a row the shell marked as a prompt \
             (OSC 133), or a line that starts with > or ❯ (Claude Code, Pure).",
            here!(),
        )
        .keys(&[
            (TERMINAL_NORMAL_LAYER, "C-p"),
            (TERMINAL_NORMAL_LAYER, "C-k"),
            (TERMINAL_EMACS_LAYER, "C-c C-p"),
        ])
        .run(|ed, inv| ed.terminal_jump_prompt(inv.buffer, -count(inv).max(1), true)),
    );
    ed.define_command(
        Command::new(
            "terminal-next-prompt",
            Local,
            "Move to the next shell prompt (count times): a row the shell marked as a prompt \
             (OSC 133), or a line that starts with > or ❯ (Claude Code, Pure).",
            here!(),
        )
        .keys(&[
            (TERMINAL_NORMAL_LAYER, "C-n"),
            // C-j and C-k, as the section keys are in magit's and jj's buffers.
            (TERMINAL_NORMAL_LAYER, "C-j"),
            (TERMINAL_EMACS_LAYER, "C-c C-n"),
        ])
        .run(|ed, inv| ed.terminal_jump_prompt(inv.buffer, count(inv).max(1), true)),
    );
    ed.define_command(
        Command::new(
            "terminal-previous-marked-prompt",
            Local,
            "Move to the previous row the shell marked as a prompt (OSC 133), count times.",
            here!(),
        )
        .keys(&[
            (TERMINAL_NORMAL_LAYER, "[ ["),
            (TERMINAL_VISUAL_LAYER, "[ ["),
        ])
        .run(|ed, inv| ed.terminal_jump_prompt(inv.buffer, -count(inv).max(1), false)),
    );
    ed.define_command(
        Command::new(
            "terminal-next-marked-prompt",
            Local,
            "Move to the next row the shell marked as a prompt (OSC 133), count times.",
            here!(),
        )
        .keys(&[
            (TERMINAL_NORMAL_LAYER, "] ]"),
            (TERMINAL_VISUAL_LAYER, "] ]"),
        ])
        .run(|ed, inv| ed.terminal_jump_prompt(inv.buffer, count(inv).max(1), false)),
    );
    ed.define_command(
        Command::new(
            "terminal-yank-last-output",
            Local,
            "Copy the output of the last command to the kill ring: the lines between the last two \
             prompts the shell marked (OSC 133).",
            here!(),
        )
        .keys(&[(TERMINAL_NORMAL_LAYER, "g o"), (TERMINAL_LAYER, "C-c C-o")])
        .run(|ed, inv| {
            require_terminal(ed, inv.buffer)?;
            let Some(text) = ed.terminal_last_output(inv.buffer) else {
                return Err(terminal_error(
                    "No command output: the shell marks no prompts (OSC 133)",
                ));
            };
            let lines = if text.is_empty() {
                0
            } else {
                text.lines().count()
            };
            ed.kill_ring.push(text);
            ed.set_message(format!(
                "Copied {lines} line{} of output",
                if lines == 1 { "" } else { "s" }
            ));
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "terminal-follow-link",
            External,
            "Open the hyperlink (OSC 8) at point with browse-url.",
            here!(),
        )
        .keys(&[
            (TERMINAL_NORMAL_LAYER, "g x"),
            (TERMINAL_EMACS_LAYER, "C-c RET"),
        ])
        .run(|ed, inv| {
            require_terminal(ed, inv.buffer)?;
            let point = ed.buf(inv.buffer)?.point();
            let Some(uri) = ed.terminal_link_at(inv.buffer, point) else {
                return Err(terminal_error("No link at point"));
            };
            // Where it goes is said in full, and asked about first when the text the
            // program printed for it names another host, or it is a file (P-07).
            let text = ed.terminal_link_text_at(inv.buffer, point);
            let target = ed.parse_location(&uri, inv.buffer)?;
            match crate::link_check::doubt(&text, &target, crate::link_check::LinkFrom::Terminal) {
                None => {
                    // What browse-url does with a URL given to it.
                    ed.browse(&uri)?;
                    ed.set_message(format!(
                        "Following {}",
                        crate::web::shown_url(target.as_str())
                    ));
                    Ok(())
                }
                Some(why) => ed.confirm(
                    &format!("Open {}? {why}.", crate::web::shown_url(target.as_str())),
                    move |ed| {
                        ed.browse(&uri)?;
                        ed.set_message(format!(
                            "Following {}",
                            crate::web::shown_url(target.as_str())
                        ));
                        Ok(AfterPrompt::Done)
                    },
                ),
            }
        }),
    );

    // Starting, finding and stopping terminals: the owner's ghostel commands.
    ed.define_command(
        Command::new(
            "terminal",
            External,
            "Switch to the workspace's default terminal, *terminal*, starting the shell in it if \
             it is not running, and give it the keyboard.",
            here!(),
        )
        .run(|ed, _| ed.terminal_default()),
    );
    ed.define_command(
        Command::new(
            "terminal-new",
            External,
            "Start a new terminal and switch to it. With a prefix argument, read a name for it \
             first; given a name as an argument, use it.",
            here!(),
        )
        .keys(&[
            (TERMINAL_INSERT_LAYER, "C-c C-t"),
            (TERMINAL_LAYER, "C-c C-t"),
        ])
        .run(|ed, inv| match string_arg(inv)? {
            Some(name) => ed.terminal_new(Some(name)),
            None if inv.prefix_arg.is_some() => ed.prompt(Prompt::new(
                "Terminal name: ",
                PromptAction::Command("terminal-new".to_owned()),
            )),
            None => ed.terminal_new(None),
        }),
    );
    ed.define_command(
        Command::new(
            "terminal-other",
            External,
            "Switch to the next terminal of the workspace after this one, or start one if there \
             is none.",
            here!(),
        )
        .keys(&[
            (TERMINAL_INSERT_LAYER, "C-c C-f"),
            (TERMINAL_LAYER, "C-c C-f"),
        ])
        .run(|ed, inv| {
            let here = ed.terminals_here();
            let next = here
                .iter()
                .find(|id| **id > inv.buffer)
                .or_else(|| here.first())
                .copied()
                .filter(|id| *id != inv.buffer || here.len() == 1);
            match next {
                Some(next) if next == inv.buffer => {
                    ed.set_message("No other terminal");
                    ed.terminal_show(next)
                }
                Some(next) => ed.terminal_show(next),
                None => ed.terminal_default(),
            }
        }),
    );
    ed.define_command(
        Command::new(
            "terminal-project",
            External,
            "Switch to the terminal of the current project, starting the shell at the project's \
             root if there is none.",
            here!(),
        )
        .run(|ed, inv| {
            let root = ed.project_root(inv.buffer);
            let label = root.file_name().map_or_else(
                || root.display().to_string(),
                |name| name.to_string_lossy().into_owned(),
            );
            let base = format!("*terminal {label}*");
            let buffer = match ed.terminal_named(&base) {
                Some(buffer) => buffer,
                None => ed.open_terminal(Some(root), Some(&base))?,
            };
            ed.terminal_show(buffer)
        }),
    );
    ed.define_command(
        Command::new(
            "terminal-run",
            External,
            "Run a command line with the shell on a terminal and show it, so a program that \
             asks for a password (sudo) is answered there; the buffer stays with what it \
             printed. Reads the command line in the minibuffer; given arguments COMMAND-LINE \
             [DIRECTORY [BUFFER-NAME]], uses them. It runs in DIRECTORY (default: the current \
             buffer's), which must be trusted (trust-directory), in a buffer named BUFFER-NAME \
             (default: *terminal-run*); while a run in that buffer has not finished, this \
             shows it again.",
            here!(),
        )
        .run(|ed, inv| {
            let arg = |i: usize| match inv.args.get(i) {
                None => Ok(None),
                Some(Value::Str(text)) => Ok(Some(text.as_str())),
                Some(other) if other.is_nil() => Ok(None),
                Some(other) => Err(WireError::new(
                    BAD_INPUT,
                    format!("terminal-run takes strings, not {other:?}"),
                )),
            };
            match arg(0)? {
                Some(line) => ed.terminal_run(line, arg(1)?, arg(2)?).map(|_| ()),
                None => ed.prompt(Prompt::new(
                    "Run in terminal: ",
                    PromptAction::Command("terminal-run".to_owned()),
                )),
            }
        }),
    );
    for (name, side, doc, keys) in [
        (
            "terminal-split-below",
            Direction::Down,
            "Split the selected window below and show the default terminal in the new window. \
             With a prefix argument, a new terminal.",
            [
                (TERMINAL_INSERT_LAYER, "C-c C-s"),
                (TERMINAL_INSERT_LAYER, "C-c \""),
                (TERMINAL_LAYER, "C-c C-s"),
                (TERMINAL_LAYER, "C-c \""),
            ],
        ),
        (
            "terminal-split-right",
            Direction::Right,
            "Split the selected window to the right and show the default terminal in the new \
             window. With a prefix argument, a new terminal.",
            [
                (TERMINAL_INSERT_LAYER, "C-c C-v"),
                (TERMINAL_INSERT_LAYER, "C-c %"),
                (TERMINAL_LAYER, "C-c C-v"),
                (TERMINAL_LAYER, "C-c %"),
            ],
        ),
    ] {
        ed.define_command(Command::new(name, External, doc, here!()).keys(&keys).run(
            move |ed, inv| {
                let window = ed.split_window(ed.selected_window(), side, None)?;
                ed.select_window(window)?;
                if inv.prefix_arg.is_some() {
                    ed.terminal_new(None)
                } else {
                    ed.terminal_default()
                }
            },
        ));
    }
    ed.define_command(
        Command::new(
            "terminal-switch",
            External,
            "Read the name of a terminal of the workspace in the minibuffer and switch to it; a \
             name that is not one starts a new terminal by that name.",
            here!(),
        )
        .keys(&[
            (TERMINAL_INSERT_LAYER, "C-c C-b"),
            (TERMINAL_LAYER, "C-c C-b"),
        ])
        .run(|ed, inv| match string_arg(inv)? {
            Some(answer) => {
                let found = ed
                    .terminals_here()
                    .into_iter()
                    .find(|id| ed.buffer_name(*id) == Some(answer));
                match found {
                    Some(buffer) => ed.terminal_show(buffer),
                    None => ed.terminal_new(Some(answer)),
                }
            }
            None => {
                let candidates: Vec<Candidate> = ed
                    .terminals_here()
                    .into_iter()
                    .filter_map(|id| ed.buffer_name(id).map(Candidate::new))
                    .collect();
                ed.prompt(
                    Prompt::new(
                        "Terminal: ",
                        PromptAction::Command("terminal-switch".to_owned()),
                    )
                    .candidates(candidates)
                    .keep_order(),
                )
            }
        }),
    );
    ed.define_command(
        Command::new(
            "terminal-kill",
            External,
            "Kill the terminal's program and its buffer, without asking, also when the \
             program lives in the daemon of terminal sessions.",
            here!(),
        )
        .keys(&[
            (TERMINAL_INSERT_LAYER, "C-c C-q"),
            (TERMINAL_LAYER, "C-c C-q"),
        ])
        .run(|ed, inv| {
            require_terminal(ed, inv.buffer)?;
            if let Some(term) = ed.terminals.map.get_mut(&inv.buffer) {
                term.close = Some(TerminalClose::Kill);
            }
            ed.remove_buffer(inv.buffer)
        }),
    );
    ed.define_command(
        Command::new(
            "terminal-detach",
            External,
            "Remove the terminal's buffer and leave its program running in the daemon of \
             terminal sessions (edom-ptyd), with its screen and scrollback. terminal-sessions \
             attaches it again, as does the next start of edom when the session is saved. A \
             terminal whose program runs in edom (--no-ptyd) cannot be detached.",
            here!(),
        )
        .run(|ed, inv| {
            require_terminal(ed, inv.buffer)?;
            ed.detach_terminal(inv.buffer)
        }),
    );
    ed.define_command(
        Command::new(
            "terminal-sessions",
            External,
            "List the sessions that no buffer shows, of this machine's daemon of terminal \
             sessions and of the daemons of the hosts connected or reached lately (their name, \
             title or program, directory, size, last activity, whether they rang or ended; \
             remote ones as ID@HOST, listed as their hosts answer), and attach the one chosen \
             in a new terminal buffer, or kill it.",
            here!(),
        )
        .run(|ed, _| ed.terminal_sessions_prompt()),
    );
    ed.define_command(
        Command::new(
            "terminal-remote",
            External,
            "Start a login shell on another machine in a new terminal buffer: the host is read \
             with the hosts reached before and those of ~/.ssh/config offered. Its program \
             lives in edom-ptyd there, reached through `ssh HOST edom-ptyd --mux` (one ssh per \
             host, in batch mode: keys or the agent, never a password prompt), so it outlives \
             edom and a dropped connection. Given a host as an argument, use it.",
            here!(),
        )
        .run(|ed, inv| match string_arg(inv)? {
            Some(host) => {
                let buffer = ed.open_remote_terminal(host)?;
                ed.terminal_show(buffer)
            }
            None => ed.terminal_remote_prompt(),
        }),
    );
    ed.define_command(
        Command::new(
            "terminal-forget-host",
            Local,
            "Stop offering a host reached before in terminal-sessions and terminal-remote, \
             and close its connection unless a terminal buffer still uses it. The host is read \
             from those edom remembers; given as an argument, it is used.",
            here!(),
        )
        .run(|ed, inv| match string_arg(inv)? {
            Some(host) => ed.terminal_forget_host(host),
            None => {
                let hosts: Vec<Candidate> = ed
                    .terminal_remote_history()
                    .iter()
                    .map(|h| Candidate::new(h.as_str()))
                    .collect();
                if hosts.is_empty() {
                    return Err(terminal_error("edom remembers no host"));
                }
                let ask = Prompt::call("Forget host: ", |ed, host| {
                    ed.terminal_forget_host(host)?;
                    Ok(AfterPrompt::Done)
                })
                .candidates(hosts)
                .require_match(true);
                ed.prompt(ask)
            }
        }),
    );
    ed.define_command(
        Command::new(
            "terminal-reconnect",
            External,
            "Try again to attach a terminal on another machine whose connection was lost or \
             whose host could not be reached.",
            here!(),
        )
        .run(|ed, inv| {
            require_terminal(ed, inv.buffer)?;
            ed.terminal_reconnect(inv.buffer)
        }),
    );
    ed.define_command(
        Command::new(
            "terminal-rename",
            Local,
            "Rename the terminal: its buffer is named *NAME* (with the program's title after \
             it), and a terminal whose program lives in a daemon keeps the name there, so that \
             terminal-sessions and the next attach show it. Given a name as an argument, use \
             it.",
            here!(),
        )
        .run(|ed, inv| {
            require_terminal(ed, inv.buffer)?;
            match string_arg(inv)? {
                Some(name) => ed.rename_terminal(inv.buffer, name),
                None => ed.terminal_rename_prompt(inv.buffer),
            }
        }),
    );

    // Keys that stay with edom while the program has the keyboard, besides those above:
    // running a command by name (Command-X there is `cut-selection`'s, command_keys). An
    // init file binds more here (workspace, buffer and window keys, say; decision 0035).
    if ed.command("execute-extended-command").is_some() {
        ed.bind_key_str(TERMINAL_INSERT_LAYER, "M-x", "execute-extended-command")
            .expect("the layer is defined");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A restored terminal is named by its base alone, whatever its base, so a program's
    /// title is not added to the name once more at every restart (TERM-0044).
    // spec: platform/terminals#R114, platform/terminals#R115
    #[test]
    fn a_saved_name_gives_back_its_base() {
        assert_eq!(saved_terminal_base("*terminal: building*"), "*terminal*");
        assert_eq!(
            saved_terminal_base("*terminal edom: ✳ Plan*"),
            "*terminal edom*"
        );
        assert_eq!(
            saved_terminal_base("*edom: ✳ Plan: ✳ Plan: ◐ Plan*"),
            "*edom*"
        );
        assert_eq!(saved_terminal_base("*terminal*<2>"), "*terminal*<2>");
    }

    // spec: platform/terminals#R39
    #[test]
    fn reported_directories_are_paths() {
        assert_eq!(
            reported_dir("file://host.local/Users/me/My%20Code"),
            Some(PathBuf::from("/Users/me/My Code"))
        );
        assert_eq!(reported_dir("/tmp"), Some(PathBuf::from("/tmp")));
        assert_eq!(reported_dir("kitty-shell-cwd://x"), None);
        assert_eq!(reported_dir("file:///a%2"), Some(PathBuf::from("/a%2")));
        // A `%` before a character of several bytes is kept, not a crash (A-04).
        assert_eq!(reported_dir("/%a\u{e9}"), Some(PathBuf::from("/%a\u{e9}")));
        assert_eq!(
            reported_dir("/%\u{20ac}"),
            Some(PathBuf::from("/%\u{20ac}"))
        );
        assert_eq!(
            reported_dir("file://h/x%C3%A9"),
            Some(PathBuf::from("/x\u{e9}"))
        );
    }

    // spec: platform/terminals#R39
    #[test]
    fn reported_hosts_are_remote_unless_they_name_this_machine() {
        assert_eq!(
            reported_host("file://server/home/me"),
            Some("server".to_owned())
        );
        assert_eq!(reported_host("file:///tmp"), None);
        assert_eq!(reported_host("/tmp"), None);
        let here = Some("Mac.local");
        assert!(same_host("mac", here));
        assert!(same_host("MAC.local", here));
        assert!(same_host("localhost", here));
        assert!(!same_host("server", here));
        assert!(!same_host("server.example.org", here));
        assert!(
            same_host("server", None),
            "not knowing, nothing is called remote"
        );
    }

    // spec: platform/terminals#R21
    #[test]
    fn chords_become_key_presses() {
        let input = key_input(KeyChord::ctrl('a')).unwrap();
        assert_eq!(input.code, KeyCode::Char('a'));
        assert!(input.ctrl && !input.alt);
        let input = key_input(KeyChord::named(NamedKey::Return)).unwrap();
        assert_eq!(input.code, KeyCode::Enter);
    }
}
