//! The editor server: programs in edom's terminals open files in edom (TERM-0025).
//!
//! Emacs has `emacsclient` and with-editor; edom has `edom-edit`, a small client that the
//! terminals name in `EDITOR` and `VISUAL` ([`Editor::set_terminal_editor`]). A program
//! that runs `$EDITOR FILE` (Claude Code's `C-g`, `git commit`, `crontab -e`) starts the
//! client, which connects to the Unix socket this module listens on
//! ([`Editor::start_edit_server`]), asks for the files, and waits. The files are shown in
//! the window that shows the terminal the client was started from (else the selected
//! window), and the client is answered when each buffer is finished:
//!
//! - `C-c C-c` (any state) or `Z Z` (normal state): save if modified, done;
//! - `C-c C-k` or `Z Q`: cancelled, nothing saved; the client exits with status 1;
//! - killing the buffer any other way: done, as emacsclient's `server-kill-buffer`.
//!
//! The buffer goes afterwards if the server made it (a buffer already visiting the file
//! stays), and the window shows the terminal again.
//!
//! **Another launch of edom.** Only one edom runs per user (decision 0036): a second
//! launch hands its files and URLs to the running one over this socket and exits. Its
//! request is `{"open": {"files": ["/abs"], "urls": ["https://..."]}}` (either list may
//! be empty: then it only asks to come to the front), and `"frame": true` when it asks for
//! another frame first (`edom-shell --new-frame`, WIN-0019), answered `{"ok": true}` as soon as
//! the editor has it. The files are opened as `find-file` opens them, the URLs as
//! `browse-url-new-buffer` does, and [`Editor::take_raise_request`] tells the front end
//! to bring its window to the front.
//!
//! **The token.** Every request carries `"token"`, the server's (new each start, in
//! [`EDIT_SERVER_TOKEN`] beside the socket and `EDOM_EDIT_TOKEN` in edom's terminals);
//! without it nothing is done. What the server opens is held as remote control's `open`
//! holds it until the owner acts (SEC-0111).
//!
//! **The wire.** One JSON line from the client: `{"token": "...", "files": [{"path":
//! "/abs", "line": N}], "terminal": SERIAL}` (`line` and `terminal` optional); one JSON line back when every
//! file is finished: `{"ok": true}` or `{"ok": false, "message": "..."}`. The socket is
//! reached through [`crate::net::NetAccess`]'s socket check, the capability seam for local
//! sockets. Reading and waiting happen on threads of their own; the editor's thread only
//! takes requests in [`Editor::poll_background`] and answers through a channel.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};

use edom_protocol::{BufferId, Effect, WireError};

use crate::browse::BackgroundWaker;
use crate::command::Command;
use crate::editor::Editor;
use crate::evil::EvilState;
use crate::focus::NODE_PRECEDENCE;
use crate::here;

/// The context layer of a buffer a client waits for, in any state.
pub const EDIT_CLIENT_LAYER: &str = "edit-client";
/// Its layer in evil's normal state.
pub const EDIT_CLIENT_NORMAL_LAYER: &str = "edit-client/normal";
/// Error kind for the server.
pub const EDIT_SERVER_ERROR: &str = "edit-server-error";
/// The longest request read (security plan P-12): a longer one is refused.
pub const EDIT_REQUEST_LIMIT: usize = 64 * 1024;
/// How many clients may be connected at once; one more is refused at once.
pub const EDIT_CLIENT_LIMIT: usize = 8;
/// The most files and URLs one request may name; a request naming more is refused whole
/// (spec/platform/remote-control.md#R107).
pub const EDIT_ITEM_LIMIT: usize = 64;
/// The file beside the socket that holds the server's token (0600, new each start), as
/// remote control's `ctl.token` (SEC-0111).
pub const EDIT_SERVER_TOKEN: &str = "edit.token";

/// Where the token of the server listening on `socket` is kept.
pub fn edit_server_token_file(socket: &Path) -> PathBuf {
    socket.with_file_name(EDIT_SERVER_TOKEN)
}

/// The token of the server listening on `socket`, read from its file: `None` when there
/// is none, or the file is not a plain file of this user's that only this user may read
/// (a link is not followed).
pub fn read_edit_server_token(socket: &Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let file = edit_server_token_file(socket);
    let meta = std::fs::symlink_metadata(&file).ok()?;
    if !meta.is_file() || meta.mode() & 0o077 != 0 || meta.uid() != edom_terminal::current_uid() {
        return None;
    }
    // At most one byte past the longest token is read (spec/shell/app#R102).
    let mut token = String::new();
    std::fs::File::open(&file)
        .ok()?
        .take(129)
        .read_to_string(&mut token)
        .ok()?;
    let token = token.trim();
    (!token.is_empty() && token.len() <= 128).then(|| token.to_owned())
}

/// How the terminals' programs reach the editor server ([`Editor::set_terminal_editor`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalEditor {
    /// The client: what `EDITOR`, `VISUAL` and `EDOM_EDITOR` name. Its path should have
    /// no spaces, since programs split `EDITOR` on them.
    pub client: PathBuf,
    /// The server's socket, given to the client as `EDOM_EDIT_SOCKET`.
    pub socket: PathBuf,
    /// A directory holding [`ZSH_SHIM`]'s files: when the shell is zsh, it is started with
    /// `ZDOTDIR` there, so that `EDITOR` is set again after the user's own `.zshenv`
    /// (which may set it, as home-manager's session variables do). `None` leaves zsh alone.
    pub zsh_shim: Option<PathBuf>,
}

/// The startup files of the zsh shim (TERM-0025): one `.zshenv`, as Ghostty's shell
/// integration does it. zsh reads it first (from `ZDOTDIR`, which edom points here); it
/// puts `ZDOTDIR` back as the user had it (`EDOM_USER_ZDOTDIR` when edom had one, else
/// unset), so that zsh reads the user's own `.zprofile`, `.zshrc` and `.zlogin` and a zsh
/// started inside the terminal reads only the user's files; sources the user's `.zshenv`;
/// and sets `EDITOR` and `VISUAL` to `EDOM_EDITOR` again, over what that set (the owner's
/// home-manager session variables). An interactive shell also sets them once more before
/// its first prompt (a `precmd` hook that removes itself), over what `.zshrc` set. An
/// interactive shell reports its working directory (OSC 7, `file://HOST/PATH` with the path
/// percent-encoded) before each prompt and after each `cd`, as Ghostty's shell integration
/// does, so the terminal's directory follows it (terminals R39).
pub const ZSH_SHIM: [(&str, &str); 1] = [(
    ".zshenv",
    r#"# edom's zsh shim (docs/design/decisions/terminal.md, TERM-0025). Written by edom; changes
# are lost. The user's ZDOTDIR again, the user's .zshenv, then EDITOR as edom set it.
if [[ -n ${EDOM_USER_ZDOTDIR+x} ]]; then ZDOTDIR=$EDOM_USER_ZDOTDIR; else unset ZDOTDIR; fi
unset EDOM_USER_ZDOTDIR
[[ -r ${ZDOTDIR:-$HOME}/.zshenv ]] && source ${ZDOTDIR:-$HOME}/.zshenv
if [[ -n ${EDOM_EDITOR-} ]]; then
  export EDITOR=$EDOM_EDITOR VISUAL=$EDOM_EDITOR
  if [[ -o interactive ]]; then
    _edom_editor() {
      export EDITOR=$EDOM_EDITOR VISUAL=$EDOM_EDITOR
      autoload -Uz edit-command-line
      zle -N edit-command-line
      bindkey -M emacs '^G' edit-command-line
      bindkey -M viins '^G' edit-command-line
      bindkey -M vicmd '^G' edit-command-line
      precmd_functions=(${precmd_functions:#_edom_editor})
      unfunction _edom_editor
    }
    precmd_functions+=(_edom_editor)
  fi
fi
if [[ -o interactive ]]; then
  _edom_osc7() {
    emulate -L zsh
    local LC_ALL=C url= c i
    for (( i = 1; i <= ${#PWD}; i++ )); do
      c=${PWD[i]}
      case $c in
        [-/:_.~[:alnum:]]) url+=$c ;;
        *) url+=$(printf '%%%02X' "'$c") ;;
      esac
    done
    printf '\e]7;file://%s%s\a' "${HOST}" "$url"
  }
  chpwd_functions+=(_edom_osc7)
  precmd_functions+=(_edom_osc7)
fi
"#,
)];

/// Make the zsh shim's directory `dir` (mode 0700) and write [`ZSH_SHIM`]'s files there,
/// keeping each that is already as it should be. Called when the editor server starts and
/// again before each zsh is started with `ZDOTDIR` at the shim: macOS removes old files
/// under `$TMPDIR`, and a zsh whose `ZDOTDIR` holds no `.zshenv` reads none of the user's
/// startup files.
pub fn write_zsh_shim(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(dir)?;
    for (name, text) in ZSH_SHIM {
        let path = dir.join(name);
        if std::fs::read(&path).ok().as_deref() != Some(text.as_bytes()) {
            std::fs::write(&path, text)?;
        }
    }
    Ok(())
}

/// How a client's wait ended.
type Answer = Result<(), String>;

/// One file a client asked for.
#[derive(Debug, Clone)]
struct WantedFile {
    path: PathBuf,
    line: Option<usize>,
}

/// What another launch of edom asked of this one (decision 0036).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Forwarded {
    /// Absolute paths of files to open.
    pub files: Vec<PathBuf>,
    /// `http:` and `https:` URLs to open in pages.
    pub urls: Vec<String>,
    /// Open another frame first (`edom-shell --new-frame`, WIN-0019), as `emacsclient -c`
    /// does; what is asked for opens there.
    pub frame: bool,
}

impl Forwarded {
    /// The request line for the edit server's socket, with the server's `token`.
    pub fn to_request_line(&self, token: &str) -> String {
        let files: Vec<String> = self
            .files
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        let mut open = serde_json::json!({"files": files, "urls": self.urls});
        if self.frame {
            open["frame"] = serde_json::Value::Bool(true);
        }
        let request = serde_json::json!({ "open": open, "token": token });
        format!("{request}\n")
    }
}

/// How long [`forward_to_running`] waits for the running edom's answer.
pub const FORWARD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Hand `request` to the edom whose editor server listens on `socket`, and wait for it to
/// take it. Used by a second launch of edom (decision 0036). The token is read from beside
/// the socket ([`read_edit_server_token`]).
pub fn forward_to_running(socket: &Path, request: &Forwarded) -> Result<(), String> {
    forward_to_running_within(socket, request, FORWARD_TIMEOUT)
}

/// [`forward_to_running`], waiting at most `left` for each read and write: a second
/// launch that retries gives each attempt the time it has left, not a fresh
/// [`FORWARD_TIMEOUT`] (spec/shell/app#R102).
pub fn forward_to_running_within(
    socket: &Path,
    request: &Forwarded,
    left: std::time::Duration,
) -> Result<(), String> {
    // A timeout of zero is no timeout to the socket.
    let left = left.max(std::time::Duration::from_millis(1));
    let token = read_edit_server_token(socket).ok_or_else(|| {
        format!(
            "no token of the edom at {} (or not one only you may read)",
            socket.display()
        )
    })?;
    let mut stream = UnixStream::connect(socket)
        .map_err(|error| format!("cannot reach {}: {error}", socket.display()))?;
    let _ = stream.set_read_timeout(Some(left));
    let _ = stream.set_write_timeout(Some(left));
    stream
        .write_all(request.to_request_line(&token).as_bytes())
        .map_err(|error| format!("cannot send the request: {error}"))?;
    let mut line = String::new();
    BufReader::new(stream.take(EDIT_REQUEST_LIMIT as u64))
        .read_line(&mut line)
        .map_err(|error| format!("no answer: {error}"))?;
    let answer: serde_json::Value =
        serde_json::from_str(line.trim()).map_err(|error| format!("bad answer: {error}"))?;
    if answer.get("ok").and_then(serde_json::Value::as_bool) == Some(true) {
        Ok(())
    } else {
        Err(answer
            .get("message")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("refused")
            .to_owned())
    }
}

/// What a client asked for.
enum Asked {
    /// Files to edit for a program, answered when they are finished.
    Edit {
        files: Vec<WantedFile>,
        terminal: Option<u64>,
    },
    /// Another launch's files and URLs, answered at once.
    Open(Forwarded),
}

/// What the listener's threads hand the editor's thread.
struct Request {
    files: Vec<WantedFile>,
    terminal: Option<u64>,
    answer: Sender<Answer>,
}

/// A client waiting for its buffers.
struct Waiting {
    answer: Sender<Answer>,
    /// Buffers not finished yet.
    left: usize,
    cancelled: bool,
}

/// A buffer a client waits for.
#[derive(Debug, Clone, Copy)]
struct ClientBuffer {
    request: u64,
    /// Whether the server made the buffer (so it goes when finished).
    made: bool,
    /// The terminal the client runs in, shown again when the buffer is finished.
    terminal: Option<BufferId>,
}

#[derive(Default)]
pub(crate) struct EditServer {
    socket: Option<PathBuf>,
    inbox: Arc<Mutex<Vec<Request>>>,
    waker: Arc<Mutex<Option<BackgroundWaker>>>,
    next: u64,
    waiting: HashMap<u64, Waiting>,
    buffers: HashMap<BufferId, ClientBuffer>,
    /// What other launches of edom asked, not yet done.
    forwarded: Arc<Mutex<Vec<Forwarded>>>,
    /// Another launch asked for the window to come to the front.
    raise: bool,
    /// How the terminals reach the server.
    pub(crate) terminal_editor: Option<TerminalEditor>,
    /// The token a client must send, once the server listens.
    pub(crate) token: Option<String>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn server_error(message: impl Into<String>) -> WireError {
    WireError::new(EDIT_SERVER_ERROR, message)
}

/// Write `answer` to a client, as one JSON line.
fn reply(stream: &mut UnixStream, answer: Answer) {
    let reply = match answer {
        Ok(()) => serde_json::json!({"ok": true}),
        Err(message) => serde_json::json!({"ok": false, "message": message}),
    };
    let _ = stream.write_all(format!("{reply}\n").as_bytes());
    let _ = stream.flush();
}

/// Read one request from a client, hand it over, wait for the answer and write it. A
/// request longer than [`EDIT_REQUEST_LIMIT`] is refused without being read further.
fn serve(
    stream: UnixStream,
    token: &str,
    inbox: &Mutex<Vec<Request>>,
    forwarded: &Mutex<Vec<Forwarded>>,
    waker: &Mutex<Option<BackgroundWaker>>,
) {
    // A client that connects and says nothing gives up its place after a while.
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(10)));
    let Ok(reader) = stream.try_clone() else {
        return;
    };
    let mut bytes = Vec::new();
    let limit = EDIT_REQUEST_LIMIT as u64 + 1;
    if BufReader::new(reader.take(limit))
        .read_until(b'\n', &mut bytes)
        .is_err()
    {
        return;
    }
    let mut stream = stream;
    if bytes.len() > EDIT_REQUEST_LIMIT {
        reply(
            &mut stream,
            Err(format!(
                "request refused: longer than {} KiB",
                EDIT_REQUEST_LIMIT / 1024
            )),
        );
        return;
    }
    let line = String::from_utf8_lossy(&bytes);
    let answer = match parse_request(&line, token) {
        Ok(Asked::Open(request)) => {
            lock(forwarded).push(request);
            if let Some(wake) = lock(waker).clone() {
                wake();
            }
            Ok(())
        }
        Ok(Asked::Edit { files, terminal }) => {
            let (sender, receiver): (Sender<Answer>, Receiver<Answer>) = channel();
            lock(inbox).push(Request {
                files,
                terminal,
                answer: sender,
            });
            if let Some(wake) = lock(waker).clone() {
                wake();
            }
            // The editor drops the sender if it goes away first.
            receiver
                .recv()
                .unwrap_or_else(|_| Err("edom quit before the file was finished".to_owned()))
        }
        Err(message) => Err(message),
    };
    reply(&mut stream, answer);
}

/// Counts a client as connected while it lives.
struct Connected(Arc<AtomicUsize>);

impl Drop for Connected {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Another launch's request: absolute paths and `http:`/`https:` URLs only.
fn parse_open(open: &serde_json::Value) -> Result<Forwarded, String> {
    let strings = |key: &str| -> Result<Vec<String>, String> {
        match open.get(key) {
            None => Ok(Vec::new()),
            Some(list) => list
                .as_array()
                .ok_or_else(|| format!("bad request: {key} is not a list"))?
                .iter()
                .map(|item| {
                    item.as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| format!("bad request: an item of {key} is not a string"))
                })
                .collect(),
        }
    };
    let files = strings("files")?
        .into_iter()
        .map(|path| {
            let path = PathBuf::from(path);
            if path.is_absolute() {
                Ok(path)
            } else {
                Err(format!("bad request: {} is not absolute", path.display()))
            }
        })
        .collect::<Result<Vec<_>, String>>()?;
    let urls = strings("urls")?;
    if files.len() + urls.len() > EDIT_ITEM_LIMIT {
        return Err(format!(
            "bad request: more than {EDIT_ITEM_LIMIT} files and URLs"
        ));
    }
    for url in &urls {
        let lower = url.to_ascii_lowercase();
        if !(lower.starts_with("https://") || lower.starts_with("http://")) {
            return Err(format!("bad request: {url} is not an http(s) URL"));
        }
    }
    let frame = match open.get("frame") {
        None => false,
        Some(frame) => frame
            .as_bool()
            .ok_or_else(|| "bad request: frame is not a boolean".to_owned())?,
    };
    Ok(Forwarded { files, urls, frame })
}

fn parse_request(line: &str, token: &str) -> Result<Asked, String> {
    let value: serde_json::Value =
        serde_json::from_str(line.trim()).map_err(|error| format!("bad request: {error}"))?;
    // Only a client that was given the token, or may read it (SEC-0111).
    let given = value.get("token").and_then(serde_json::Value::as_str);
    if !given.is_some_and(|given| {
        crate::remote_control::constant_time_eq(given.as_bytes(), token.as_bytes())
    }) {
        return Err("refused: no token, or not this edom's".to_owned());
    }
    if let Some(open) = value.get("open") {
        return parse_open(open).map(Asked::Open);
    }
    let files = value
        .get("files")
        .and_then(serde_json::Value::as_array)
        .ok_or("bad request: no files")?
        .iter()
        .map(|file| {
            let path = file
                .get("path")
                .and_then(serde_json::Value::as_str)
                .ok_or("bad request: a file without a path")?;
            let path = PathBuf::from(path);
            if !path.is_absolute() {
                return Err(format!("bad request: {} is not absolute", path.display()));
            }
            let line = file
                .get("line")
                .and_then(serde_json::Value::as_u64)
                .and_then(|line| usize::try_from(line).ok());
            Ok(WantedFile { path, line })
        })
        .collect::<Result<Vec<_>, String>>()?;
    if files.is_empty() {
        return Err("bad request: no files".to_owned());
    }
    if files.len() > EDIT_ITEM_LIMIT {
        return Err(format!("bad request: more than {EDIT_ITEM_LIMIT} files"));
    }
    let terminal = value.get("terminal").and_then(serde_json::Value::as_u64);
    Ok(Asked::Edit { files, terminal })
}

impl Editor {
    /// Listen on the Unix socket at `path` for `edom-edit` (an old socket there that
    /// nobody answers on is replaced). Off until called: the host starts it; tests and
    /// benches start their own, or none. Returns at once; a thread accepts clients.
    pub fn start_edit_server(&mut self, path: impl AsRef<Path>) -> Result<(), WireError> {
        let path = path.as_ref().to_owned();
        let listener = self
            .broker
            .net()
            .listen_socket(&path)
            .map_err(|error| server_error(error.message))?;
        // A new token each start, for edom's terminals (EDOM_EDIT_TOKEN) and beside the
        // socket for the other clients (SEC-0111).
        let token = crate::remote_control::new_token().map_err(|e| server_error(e.message))?;
        crate::remote_control::write_token(&edit_server_token_file(&path), &token).map_err(
            |error| {
                let _ = std::fs::remove_file(&path);
                server_error(format!("Cannot write the edit server's token: {error}"))
            },
        )?;
        self.edit_server.token = Some(token.clone());
        let token = Arc::new(token);
        *lock(&self.edit_server.waker) = self.broker.waker();
        let inbox = self.edit_server.inbox.clone();
        let forwarded = self.edit_server.forwarded.clone();
        let waker = self.edit_server.waker.clone();
        let connected = Arc::new(AtomicUsize::new(0));
        let own = edom_terminal::current_uid();
        std::thread::Builder::new()
            .name("edom-edit-server".to_owned())
            .spawn(move || {
                // A failed accept waits before the next (spec/security/broker.md#R61).
                let mut backoff = edom_terminal::AcceptBackoff::default();
                for stream in listener.incoming() {
                    let mut stream = match stream {
                        Ok(stream) => {
                            backoff.succeeded();
                            stream
                        }
                        Err(error) => {
                            backoff.failed(&error);
                            continue;
                        }
                    };
                    // Only the owner's own programs (SEC-0097): another user cannot open
                    // files in edom through a socket left reachable.
                    if let Err(why) =
                        crate::remote_control::peer_verdict(edom_terminal::peer_uid(&stream), own)
                    {
                        reply(&mut stream, Err(format!("refused: {why}")));
                        continue;
                    }
                    // A few clients at a time: each one is a thread that waits.
                    if connected.fetch_add(1, Ordering::SeqCst) >= EDIT_CLIENT_LIMIT {
                        connected.fetch_sub(1, Ordering::SeqCst);
                        reply(
                            &mut stream,
                            Err(format!(
                                "refused: {EDIT_CLIENT_LIMIT} clients are waiting already"
                            )),
                        );
                        continue;
                    }
                    let guard = Connected(connected.clone());
                    let (inbox, forwarded, waker, token) = (
                        inbox.clone(),
                        forwarded.clone(),
                        waker.clone(),
                        token.clone(),
                    );
                    let _ = std::thread::Builder::new()
                        .name("edom-edit-client".to_owned())
                        .stack_size(128 * 1024)
                        .spawn(move || {
                            let _guard = guard;
                            serve(stream, &token, &inbox, &forwarded, &waker);
                        });
                }
            })
            .map_err(|error| server_error(format!("Cannot start a thread: {error}")))?;
        self.edit_server.socket = Some(path);
        Ok(())
    }

    /// The socket the editor server listens on, once started.
    pub fn edit_server_socket(&self) -> Option<&Path> {
        self.edit_server.socket.as_deref()
    }

    /// The token the editor server wants, once started: given to edom's terminals as
    /// `EDOM_EDIT_TOKEN`.
    pub fn edit_server_token(&self) -> Option<&str> {
        self.edit_server.token.as_deref()
    }

    /// Give every terminal started from now on `EDITOR`, `VISUAL` and `EDOM_EDITOR` naming
    /// `editor.client`, `EDOM_EDIT_SOCKET` and `EDOM_TERMINAL` (which terminal it is), and
    /// for zsh the shim that keeps them past the user's startup files. `None` (the
    /// default) leaves the environment as it is.
    pub fn set_terminal_editor(&mut self, editor: Option<TerminalEditor>) {
        self.edit_server.terminal_editor = editor;
    }

    /// Whether a client waits for `buffer` to be finished.
    pub fn is_edit_client_buffer(&self, buffer: BufferId) -> bool {
        self.edit_server.buffers.contains_key(&buffer)
    }

    /// The waker changed: the listener's threads call the new one. A request that came
    /// before there was a waker (the front end sets it once its event loop exists, after
    /// the server started) would wait for something else to wake the editor: it is woken
    /// for at once.
    pub(crate) fn edit_server_set_waker(&self, waker: Option<BackgroundWaker>) {
        *lock(&self.edit_server.waker) = waker.clone();
        let waiting = !lock(&self.edit_server.inbox).is_empty()
            || !lock(&self.edit_server.forwarded).is_empty();
        if let Some(wake) = waker.filter(|_| waiting) {
            wake();
        }
    }

    /// Show the files clients asked for. Called by [`Editor::poll_background`].
    pub(crate) fn edit_server_poll(&mut self) -> bool {
        let requests = std::mem::take(&mut *lock(&self.edit_server.inbox));
        let forwarded = std::mem::take(&mut *lock(&self.edit_server.forwarded));
        let changed = !requests.is_empty() || !forwarded.is_empty();
        for request in requests {
            self.edit_server_open(request);
        }
        for request in forwarded {
            self.open_forwarded(request);
        }
        changed
    }

    /// Open what another launch of edom asked for and ask the front end to bring the
    /// window to the front (decision 0036). Nothing is opened while a prompt is open:
    /// the window still comes forward, and the message says what was left.
    pub fn open_forwarded(&mut self, request: Forwarded) {
        self.edit_server.raise = true;
        if request.frame {
            if self.minibuffer().is_some() {
                self.set_message(
                    "Another launch of edom asked for a frame: answer the prompt first",
                );
                return;
            }
            if let Err(error) = self.make_frame() {
                self.set_message(error.message);
                return;
            }
        }
        let asked = request.files.len() + request.urls.len();
        if asked == 0 {
            return;
        }
        if self.minibuffer().is_some() {
            self.set_message(format!(
                "Another launch of edom asked to open {asked} item{}: answer the prompt first",
                if asked == 1 { "" } else { "s" }
            ));
            return;
        }
        let mut failed = None;
        // As remote control's `open` (SEC-0111): what any process of the owner's may ask
        // runs nothing of a project's until the owner acts in edom.
        for path in &request.files {
            if let Err(error) = self.open_held(path) {
                failed = Some(error.message);
            }
        }
        // Not the owner's act: what is held stays held (R98.3).
        let forwarding = std::mem::replace(&mut self.remote_control.forwarding, true);
        for url in &request.urls {
            let opened = self.run_command_with_args(
                "browse-url-new-buffer",
                None,
                vec![edom_protocol::Value::Str(url.clone())],
            );
            if let crate::editor::KeyOutcome::Failed { error, .. } = opened {
                failed = Some(error.message);
            }
        }
        self.remote_control.forwarding = forwarding;
        match failed {
            Some(message) => self.set_message(message),
            None => self.set_message(format!(
                "Opened {asked} item{} for another launch of edom",
                if asked == 1 { "" } else { "s" }
            )),
        }
    }

    /// Whether another launch of edom asked for the window to come to the front since the
    /// last call. The front end activates the application when it is.
    pub fn take_raise_request(&mut self) -> bool {
        std::mem::take(&mut self.edit_server.raise)
    }

    /// Ask the front end to bring the window forward, as another launch does: another
    /// application handed edom something to open (WV-0057).
    pub(crate) fn edit_server_request_raise(&mut self) {
        self.edit_server.raise = true;
    }

    fn edit_server_open(&mut self, request: Request) {
        // A terminal program's request: edom's own visit of what it names, held, for
        // nobody that typed it (spec/security/principals.md#R76).
        let edit_server = crate::principal::Principal::Core("edit-server");
        self.with_principal(edit_server, |ed| ed.edit_server_open_now(request));
    }

    fn edit_server_open_now(&mut self, request: Request) {
        let id = self.edit_server.next;
        self.edit_server.next += 1;
        let terminal = request
            .terminal
            .and_then(|serial| self.terminal_with_serial(serial));
        // The window that shows the terminal, else the selected one.
        let window = terminal
            .and_then(|term| {
                self.windows()
                    .into_iter()
                    .find(|w| self.window_buffer(*w) == Some(term))
            })
            .unwrap_or_else(|| self.selected_window());
        if self.minibuffer().is_none() && window != self.selected_window() {
            let _ = self.select_window(window);
        }
        let mut opened = Vec::new();
        for file in &request.files {
            let existed = self.find_file_buffer(&file.path).is_some();
            // Held as remote control's `open` holds (SEC-0111) until the owner acts in it.
            match self.visit_held(&file.path) {
                Ok(buffer) => {
                    if let Some(line) = file.line {
                        if let Some(leaf) = self.buffer(buffer) {
                            let last = leaf.len_lines().saturating_sub(1);
                            let pos = leaf.line_start(line.saturating_sub(1).min(last));
                            let _ = self.set_point(buffer, pos);
                        }
                    }
                    opened.push((buffer, !existed));
                }
                Err(error) => {
                    for (buffer, made) in opened {
                        if made {
                            let _ = self.remove_buffer(buffer);
                        }
                    }
                    let _ = request.answer.send(Err(error.message.clone()));
                    self.set_message(error.message);
                    return;
                }
            }
        }
        self.edit_server.waiting.insert(
            id,
            Waiting {
                answer: request.answer,
                left: opened.len(),
                cancelled: false,
            },
        );
        for &(buffer, _) in &opened {
            self.edit_server_modes(buffer);
        }
        for &(buffer, made) in &opened {
            self.edit_server.buffers.insert(
                buffer,
                ClientBuffer {
                    request: id,
                    made,
                    terminal,
                },
            );
        }
        // The first file is shown; the others wait their turn.
        if let Some(&(first, _)) = opened.first() {
            let _ = self.switch_to_buffer(first);
            if self.evil_enabled() {
                self.evil_set_state_of(first, EvilState::Normal);
            }
            // Say which file a program asked for: any program of the owner's can ask.
            let shown = self.buffer_file(first).map_or_else(
                || self.buffer_name(first).unwrap_or("").to_owned(),
                |path| self.abbreviate_path(path),
            );
            // A path the program chose, on one line (remote-control R105).
            let mut shown = crate::remote_control::one_line(&shown);
            if opened.len() > 1 {
                shown.push_str(&format!(" and {} more", opened.len() - 1));
            }
            self.set_message(format!(
                "Editing {shown} for a program: C-c C-c or Z Z when done, C-c C-k or Z Q \
                 cancels"
            ));
        }
    }

    /// The modes of a buffer opened for a client (decision 0046). Prose for a person to
    /// write (Claude Code's `C-g` prompt, `claude-prompt-<id>.md` in the temporary
    /// directory, or any file of no known code language) is put in Markdown, with the input
    /// method `edit-server-input-method` names (decision 0152) and auto-fill on. A commit
    /// message (`COMMIT_EDITMSG`) gets that input method and keeps the mode it has, Markdown
    /// when it has none. A code file is left as it opened.
    fn edit_server_modes(&mut self, buffer: BufferId) {
        let name = self
            .buffer_file(buffer)
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_owned();
        let language = self.buffer_language(buffer);
        let commit = name == "COMMIT_EDITMSG";
        let prose = matches!(language, None | Some(edom_syntax::Language::Markdown));
        if !commit && !prose {
            return;
        }
        if language.is_none() {
            let _ = self.set_buffer_language(buffer, Some(edom_syntax::Language::Markdown));
        }
        let method = self
            .setting_str_in(EDIT_SERVER_INPUT_METHOD, None)
            .and_then(|name| self.input_method_named(&name));
        if let Some(method) = method {
            let _ = self.activate_input_method(buffer, method);
        }
        if !commit {
            self.set_auto_fill(buffer, true);
        }
    }

    /// Finish client buffer `buffer`: answered done (or cancelled), then the buffer goes
    /// if the server made it, and the window shows the next buffer the client waits for
    /// or its terminal.
    fn edit_server_finish(&mut self, buffer: BufferId, cancel: bool) -> Result<(), WireError> {
        let client = *self
            .edit_server
            .buffers
            .get(&buffer)
            .ok_or_else(|| server_error("No client waits for this buffer"))?;
        if !cancel && self.buffer_modified(buffer) {
            self.save_buffer(buffer)?;
        }
        self.edit_server_done(buffer, cancel);
        let next = self
            .edit_server
            .buffers
            .iter()
            .find(|(_, other)| other.request == client.request)
            .map(|(b, _)| *b);
        let show = next.or(client.terminal.filter(|t| self.buffer(*t).is_some()));
        if self.current_buffer() == buffer {
            if let Some(show) = show {
                self.switch_to_buffer(show)?;
            }
        }
        if client.made {
            self.remove_buffer(buffer)?;
        }
        self.set_message(if cancel { "Cancelled" } else { "Done" });
        Ok(())
    }

    /// Mark `buffer` finished for its client and answer the client when it was the last.
    fn edit_server_done(&mut self, buffer: BufferId, cancel: bool) {
        let Some(client) = self.edit_server.buffers.remove(&buffer) else {
            return;
        };
        let Some(waiting) = self.edit_server.waiting.get_mut(&client.request) else {
            return;
        };
        waiting.left = waiting.left.saturating_sub(1);
        waiting.cancelled |= cancel;
        if waiting.left == 0 {
            let waiting = self
                .edit_server
                .waiting
                .remove(&client.request)
                .expect("just found");
            let _ = waiting.answer.send(if waiting.cancelled {
                Err("cancelled".to_owned())
            } else {
                Ok(())
            });
        }
    }

    /// A buffer is gone: a client that waited for it is done with it.
    pub(crate) fn edit_server_forget(&mut self, buffer: BufferId) {
        if self.edit_server.buffers.contains_key(&buffer) {
            self.edit_server_done(buffer, false);
        }
    }
}

/// The setting naming the input method of prose and commit messages opened for a client.
pub const EDIT_SERVER_INPUT_METHOD: &str = "edit-server-input-method";

pub(crate) fn install(ed: &mut Editor) {
    use Effect::Local;
    ed.define_core_setting(
        crate::settings::spec(
            EDIT_SERVER_INPUT_METHOD,
            crate::package::SettingKind::Str,
            edom_protocol::Value::nil(),
            "The input method turned on in prose and commit messages a program opens with \
             edom-edit ($EDITOR): a method's name (TeX, Agda), or unset for none.",
        ),
        None,
    );
    ed.define_layer(EDIT_CLIENT_LAYER, NODE_PRECEDENCE);
    ed.define_layer(EDIT_CLIENT_NORMAL_LAYER, NODE_PRECEDENCE);
    ed.define_command(
        Command::new(
            "server-edit",
            Local,
            "Finish the buffer a program in a terminal waits for (edom-edit, as $EDITOR): save \
             it if it was changed, tell the program, and show the terminal again (with-editor's \
             C-c C-c).",
            here!(),
        )
        .keys(&[
            (EDIT_CLIENT_LAYER, "C-c C-c"),
            (EDIT_CLIENT_NORMAL_LAYER, "Z Z"),
        ])
        .run(|ed, inv| ed.edit_server_finish(inv.buffer, false)),
    );
    ed.define_command(
        Command::new(
            "server-edit-abort",
            Local,
            "Leave the buffer a program in a terminal waits for without saving: the program is \
             told the edit was cancelled (edom-edit exits with status 1), as with-editor's \
             C-c C-k.",
            here!(),
        )
        .keys(&[
            (EDIT_CLIENT_LAYER, "C-c C-k"),
            (EDIT_CLIENT_NORMAL_LAYER, "Z Q"),
        ])
        .run(|ed, inv| ed.edit_server_finish(inv.buffer, true)),
    );
}
