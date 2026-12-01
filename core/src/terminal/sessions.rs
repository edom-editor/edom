//! Terminals whose programs live in the daemon of terminal sessions, `edom-ptyd`
//! (docs/design/decisions/terminal.md, TERM-0026 to TERM-0031; docs/terminal-sessions.md).
//!
//! The rest of the terminal code does not know the difference: a daemon terminal's
//! [`Session`] is started from a snapshot of the daemon's terminal and fed by its
//! stream. What differs is here: reaching the daemon, creating and attaching, what
//! closing the buffer does (detach or kill), the saved session's id, attaching again
//! after a lost connection, and `terminal-sessions`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use edom_protocol::{BufferId, WireError};
use edom_terminal::ptyd::client::AttachLink;
use edom_terminal::ptyd::{Client, SessionInfo, Spec};
use edom_terminal::{Grid, Session, SessionOptions};

use super::{reported_dir, terminal_error, TERMINAL_BUFFER, TERMINAL_TERM};
use crate::editor::Editor;
use crate::minibuffer::{AfterPrompt, Candidate, Prompt};
use crate::process::{Exit, ProcessCommand, ProcessError, ProcessHandle, ProcessSignal, PtyHandle};

/// How long the editor's thread waits for the daemon to name a terminal's foreground
/// program (ESC in insert state, TERM-0022); without an answer by then, none.
pub const FOREGROUND_WAIT: Duration = Duration::from_millis(100);

/// Where the daemon is and what starts it ([`Editor::set_ptyd`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PtydConfig {
    /// Its private directory: the socket and the lock.
    pub dir: PathBuf,
    /// The `edom-ptyd` executable, started there when no daemon answers.
    pub daemon: PathBuf,
}

/// What closing a terminal buffer does to a program that lives in the daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalClose {
    /// The program goes on; `terminal-sessions` attaches it again.
    Detach,
    /// The program is stopped.
    Kill,
}

#[derive(Default)]
pub(super) struct PtydState {
    config: Option<PtydConfig>,
    client: Option<Arc<Client>>,
    /// The daemon could not be reached: terminals are local until the setting changes.
    failed: bool,
}

/// A terminal buffer's session in the daemon.
pub(super) struct DaemonTerm {
    pub(super) id: String,
    /// The attached connection; `None` while a remote session is not attached (being
    /// reached, or its host unreachable).
    pub(super) link: Option<AttachLink>,
    pub(super) client: Arc<Client>,
    /// The host whose daemon it is, for a session on another machine (TERM-0041).
    pub(super) host: Option<String>,
    pub(super) state: LinkState,
    /// Counts the attempts to reach a remote session: what an older one brings back is
    /// let go.
    pub(super) token: u64,
    /// Tells the thread trying to reach it to stop.
    pub(super) cancel: Arc<std::sync::atomic::AtomicBool>,
}

/// How a terminal's connection to its daemon is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkState {
    Connected,
    /// Being reached: a new session, a restored one, or one whose connection dropped.
    Connecting,
    /// Not reached; `terminal-reconnect` tries again. Why, as ssh or the daemon said.
    Disconnected(String),
}

impl DaemonTerm {
    pub(super) fn local(id: &str, link: AttachLink, client: Arc<Client>) -> DaemonTerm {
        DaemonTerm {
            id: id.to_owned(),
            link: Some(link),
            client,
            host: None,
            state: LinkState::Connected,
            token: 0,
            cancel: Arc::default(),
        }
    }
}

/// The program's foreground, asked of the daemon; the rest goes through the session.
pub(super) struct DaemonPty {
    pub(super) client: Arc<Client>,
    pub(super) id: String,
}

impl ProcessHandle for DaemonPty {
    fn kill(&self) {
        let _ = self.client.kill(&self.id);
    }

    fn wait(&self) -> Exit {
        Exit::default()
    }
}

impl PtyHandle for DaemonPty {
    fn resize(&self, _cols: u16, _rows: u16) -> Result<(), ProcessError> {
        Ok(())
    }

    fn signal(&self, _signal: ProcessSignal) -> Result<(), ProcessError> {
        Ok(())
    }

    fn foreground(&self) -> Vec<String> {
        // Never a new ssh on the editor's thread for this.
        if !self.client.connected() {
            return Vec::new();
        }
        self.client
            .foreground(&self.id, FOREGROUND_WAIT)
            .unwrap_or_default()
    }
}

/// The editor's words about a session, kept in the daemon: the terminal's serial and the
/// buffer's name without its title.
pub(super) fn meta(serial: u64, base: &str) -> String {
    format!("serial {serial}\nbase {base}")
}

pub(super) fn meta_field<'a>(meta: &'a str, key: &str) -> Option<&'a str> {
    meta.lines()
        .find_map(|line| line.strip_prefix(key)?.strip_prefix(' '))
}

/// The base name a session's meta names its buffer by, cleaned as a name others choose
/// is (SEC-0101): the daemon, or a remote host's, sends it, so format and control
/// characters go and it is at most 200 characters. `None` when nothing is left.
pub(crate) fn meta_base(meta: &str) -> Option<String> {
    let base = crate::unicode::shown_name(meta_field(meta, "base")?, crate::web::TITLE_CHARS_MAX);
    (!base.is_empty()).then_some(base)
}

/// `text` from a session's info (its title, notice, program, directory) as shown in
/// `terminal-sessions` (SEC-0101).
fn shown(text: &str) -> String {
    crate::unicode::shown_name(text, crate::web::TITLE_CHARS_MAX)
}

pub(super) fn meta_serial(meta: &str) -> Option<u64> {
    meta_field(meta, "serial")?.parse().ok()
}

pub(super) fn ptyd_error(what: &str, error: &std::io::Error) -> WireError {
    terminal_error(format!("Terminal sessions: {what}: {error}"))
}

/// How long ago `then` (seconds since 1970) was, shortly: `12s`, `5m`, `3h`, `2d`.
fn ago(then: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let secs = now.saturating_sub(then);
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m", secs / 60),
        3600..86400 => format!("{}h", secs / 3600),
        _ => format!("{}d", secs / 86400),
    }
}

/// A session's line in `terminal-sessions`: its name, what runs, where, its size, how
/// long ago it last wrote, and whether it waits for the owner or ended.
pub(super) fn describe(info: &SessionInfo) -> String {
    let name = meta_base(&info.meta).filter(|base| base != TERMINAL_BUFFER);
    let title = shown(&info.title);
    let what = if title.is_empty() {
        shown(
            &std::path::Path::new(&info.program)
                .file_name()
                .map_or(info.program.clone(), |name| {
                    name.to_string_lossy().into_owned()
                }),
        )
    } else {
        title
    };
    let dir = shown(
        &reported_dir(&info.pwd)
            .map(|dir| dir.display().to_string())
            .unwrap_or_else(|| info.dir.clone()),
    );
    let mut text = match name {
        Some(name) => format!("{name}  {what}  {dir}  {}x{}", info.cols, info.rows),
        None => format!("{what}  {dir}  {}x{}", info.cols, info.rows),
    };
    if info.active > 0 {
        text.push_str(&format!("  active {} ago", ago(info.active)));
    }
    if info.notice_at > 0 {
        text.push_str(&format!("  (waiting: {})", shown(&info.notice)));
    } else if info.bell_at > 0 {
        text.push_str("  (rang)");
    }
    match info.exited {
        Some(Some(code)) => text.push_str(&format!("  (exited with code {code})")),
        Some(None) => text.push_str("  (killed)"),
        None if info.attached => text.push_str("  (attached elsewhere)"),
        None => {}
    }
    text
}

impl Editor {
    // ----- settings ------------------------------------------------------------------------

    /// Create terminals in the daemon of terminal sessions described by `config` (started
    /// there when none answers), so that their programs outlive the editor; `None`, the
    /// default, keeps every terminal's program in this process. Terminals opened before
    /// are not moved.
    pub fn set_ptyd(&mut self, config: Option<PtydConfig>) {
        self.terminals.ptyd = PtydState {
            config,
            client: None,
            failed: false,
        };
    }

    pub fn ptyd(&self) -> Option<&PtydConfig> {
        self.terminals.ptyd.config.as_ref()
    }

    /// Whether closing a terminal buffer whose program lives in the daemon asks whether
    /// to detach or to kill it (off unless set; the shell turns it on).
    pub fn set_terminal_close_asks(&mut self, on: bool) {
        self.terminals.close_asks = on;
    }

    pub fn terminal_close_asks(&self) -> bool {
        self.terminals.close_asks
    }

    /// What closing such a buffer does without asking, and the first answer offered when
    /// it asks ([`TerminalClose::Kill`] unless set).
    pub fn set_terminal_close_default(&mut self, close: TerminalClose) {
        self.terminals.close_default = close;
    }

    pub fn terminal_close_default(&self) -> TerminalClose {
        self.terminals.close_default
    }

    // ----- the daemon ----------------------------------------------------------------------

    /// The daemon, reached (and started) the first time it is needed. `None` when it is
    /// off or could not be reached; the second says why, once.
    pub(super) fn ptyd_client(&mut self) -> Option<Arc<Client>> {
        if let Some(client) = &self.terminals.ptyd.client {
            return Some(client.clone());
        }
        let config = self.terminals.ptyd.config.clone()?;
        if self.terminals.ptyd.failed {
            return None;
        }
        match Client::connect_or_start(&config.dir, &config.daemon, None) {
            Ok(client) => Some(self.ptyd_connected(client)),
            Err(error) => {
                self.terminals.ptyd.failed = true;
                self.set_message(format!(
                    "Terminal sessions are off (terminals end with edom): {error}"
                ));
                None
            }
        }
    }

    /// The daemon if one runs, without starting one.
    fn ptyd_running(&mut self) -> Option<Arc<Client>> {
        if let Some(client) = &self.terminals.ptyd.client {
            return Some(client.clone());
        }
        let config = self.terminals.ptyd.config.clone()?;
        Client::connect(&config.dir)
            .ok()
            .map(|client| self.ptyd_connected(client))
    }

    fn ptyd_connected(&mut self, client: Client) -> Arc<Client> {
        let client = Arc::new(client);
        // New serials start past those of the sessions there, which may be attached
        // again (TERM-0031).
        if let Ok(sessions) = client.list() {
            let past = sessions
                .iter()
                .filter_map(|s| meta_serial(&s.meta))
                .max()
                .map_or(0, |serial| serial + 1);
            self.terminals.next_serial = self.terminals.next_serial.max(past);
        }
        self.terminals.ptyd.client = Some(client.clone());
        client
    }

    /// Start `command` (built and checked as for a local pty) in a new session of the
    /// daemon and attach to it.
    pub(super) fn ptyd_create(
        &mut self,
        client: &Arc<Client>,
        command: &ProcessCommand,
        (cols, rows): (u16, u16),
        base: &str,
        serial: u64,
    ) -> Result<(Session, Arc<dyn PtyHandle>, DaemonTerm), WireError> {
        let command = self
            .broker
            .processes()
            .prepare_pty(command)
            .map_err(|error| terminal_error(error.message))?;
        // The program's whole environment: the editor's, as a local pty inherits it,
        // changed as the command says.
        let mut env: BTreeMap<String, String> = std::env::vars_os()
            .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
            .collect();
        for name in &command.unset {
            env.remove(name);
        }
        env.extend(command.env.iter().cloned());
        let spec = Spec {
            program: command.program.clone(),
            args: command.args.clone(),
            dir: command
                .dir
                .as_ref()
                .map(|dir| dir.to_string_lossy().into_owned()),
            env: env.into_iter().collect(),
            cols,
            rows,
            scrollback_lines: u32::try_from(self.terminals.scrollback).unwrap_or(u32::MAX),
            terminfo: TERMINAL_TERM.to_owned(),
            colors: Some(self.terminals.colors.clone()),
            meta: meta(serial, base),
        };
        let id = client
            .create(&spec)
            .map_err(|error| ptyd_error("cannot start a terminal", &error))?;
        match self.ptyd_attach(client, &id, (cols, rows)) {
            Ok((session, pty, daemon, _)) => Ok((session, pty, daemon)),
            Err(error) => {
                // Not left running where nothing shows it.
                let _ = client.kill(&id);
                Err(error)
            }
        }
    }

    /// Attach to session `id` at `cols` by `rows`.
    pub(super) fn ptyd_attach(
        &mut self,
        client: &Arc<Client>,
        id: &str,
        (cols, rows): (u16, u16),
    ) -> Result<(Session, Arc<dyn PtyHandle>, DaemonTerm, SessionInfo), WireError> {
        let attachment = client
            .attach(id, cols, rows)
            .map_err(|error| ptyd_error(&format!("cannot attach {id}"), &error))?;
        let session = Session::start_restored(
            attachment.terminal,
            attachment.io,
            SessionOptions {
                scrollback_lines: self.terminals.scrollback,
                terminfo: TERMINAL_TERM.to_owned(),
                colors: Some(self.terminals.colors.clone()),
                answer: false,
                ..SessionOptions::default()
            },
            self.broker.waker(),
        )
        .map_err(|error| terminal_error(format!("Cannot attach {id}: {error}")))?;
        let pty: Arc<dyn PtyHandle> = Arc::new(DaemonPty {
            client: client.clone(),
            id: id.to_owned(),
        });
        let daemon = DaemonTerm::local(id, attachment.link, client.clone());
        Ok((session, pty, daemon, attachment.info))
    }

    /// Attach to session `id` of the daemon in a new terminal buffer under `parent` (the
    /// current workspace when `None`), named as it was. Its buffer comes back with the
    /// screen and scrollback the daemon kept; it does not become current.
    pub fn attach_terminal_session(&mut self, id: &str) -> Result<BufferId, WireError> {
        let size = self.terminal_start_size();
        self.attach_terminal_in(self.workspace, id, None, None, size)
    }

    pub(super) fn attach_terminal_in(
        &mut self,
        parent: crate::tree::NodeId,
        id: &str,
        name: Option<&str>,
        dir: Option<PathBuf>,
        size: (u16, u16),
    ) -> Result<BufferId, WireError> {
        if let Some(buffer) = self.terminal_of_session(id) {
            return Ok(buffer);
        }
        let client = self
            .ptyd_client()
            .ok_or_else(|| terminal_error("Terminal sessions are off"))?;
        let (session, pty, daemon, info) = self.ptyd_attach(&client, id, size)?;
        let serial = meta_serial(&info.meta).unwrap_or_else(|| {
            let serial = self.terminals.next_serial;
            self.terminals.next_serial += 1;
            serial
        });
        self.terminals.next_serial = self.terminals.next_serial.max(serial + 1);
        let base = name
            .map(str::to_owned)
            .or_else(|| meta_base(&info.meta))
            .unwrap_or_else(|| TERMINAL_BUFFER.to_owned());
        // Where the shell last said it is, else where the editor last knew it was (a
        // saved session), else where it started.
        let dir = reported_dir(&info.pwd)
            .or(dir)
            .unwrap_or_else(|| PathBuf::from(&info.dir));
        let buffer = self.terminal_insert(parent, base, session, pty, serial, dir, Some(daemon))?;
        self.terminal_note_attention(buffer, &info);
        Ok(buffer)
    }

    /// A session attached again rang the bell or asked for a notification while nobody
    /// was attached (TERM-0038): it waits for the owner, as if it had just now. A bell
    /// counts only from a program that reads its own line, as when attached.
    pub(super) fn terminal_note_attention(&mut self, buffer: BufferId, info: &SessionInfo) {
        let waits =
            info.notice_at > 0 || (info.bell_at > 0 && self.terminal_escape_program_runs(buffer));
        if waits {
            if let Some(term) = self.terminals.map.get_mut(&buffer) {
                term.waiting.get_or_insert_with(std::time::Instant::now);
            }
        }
    }

    /// The terminal buffer attached to session `id` of this machine's daemon.
    pub fn terminal_of_session(&self, id: &str) -> Option<BufferId> {
        self.terminals
            .map
            .iter()
            .find(|(_, term)| {
                term.daemon
                    .as_ref()
                    .is_some_and(|d| d.id == id && d.host.is_none())
            })
            .map(|(buffer, _)| *buffer)
    }

    /// The terminal buffer attached to session `id` of the daemon on `host`.
    pub fn terminal_of_remote_session(&self, host: &str, id: &str) -> Option<BufferId> {
        self.terminals
            .map
            .iter()
            .find(|(_, term)| {
                term.daemon
                    .as_ref()
                    .is_some_and(|d| d.id == id && d.host.as_deref() == Some(host))
            })
            .map(|(buffer, _)| *buffer)
    }

    /// The daemon session behind terminal `buffer`, if its program lives there.
    pub fn terminal_session_id(&self, buffer: BufferId) -> Option<&str> {
        self.terminals
            .map
            .get(&buffer)
            .and_then(|term| term.daemon.as_ref())
            .map(|daemon| daemon.id.as_str())
    }

    /// The daemon's sessions; empty when it is off or none runs (none is started).
    pub fn terminal_sessions(&mut self) -> Vec<SessionInfo> {
        self.ptyd_running()
            .and_then(|client| client.list().ok())
            .unwrap_or_default()
    }

    /// The daemon's sessions that no buffer of this editor shows.
    pub fn detached_terminal_sessions(&mut self) -> Vec<SessionInfo> {
        let mut sessions = self.terminal_sessions();
        sessions.retain(|info| self.terminal_of_session(&info.id).is_none());
        sessions
    }

    /// Stop the program of session `id` (its buffer, if one shows it, goes when the
    /// program has ended).
    pub fn kill_terminal_session(&mut self, id: &str) -> Result<(), WireError> {
        let client = self
            .ptyd_running()
            .ok_or_else(|| terminal_error("No terminal sessions run"))?;
        client
            .kill(id)
            .map_err(|error| ptyd_error(&format!("cannot kill {id}"), &error))
    }

    /// Remove terminal `buffer` and leave its program running in the daemon.
    pub fn detach_terminal(&mut self, buffer: BufferId) -> Result<(), WireError> {
        let Some(term) = self.terminals.map.get_mut(&buffer) else {
            return Err(terminal_error("The current buffer is not a terminal"));
        };
        if term.daemon.is_none() {
            return Err(terminal_error(
                "This terminal's program runs in edom: it cannot be detached",
            ));
        }
        term.close = Some(TerminalClose::Detach);
        let name = self.buffer_name(buffer).unwrap_or("").to_owned();
        self.remove_buffer(buffer)?;
        self.set_message(format!(
            "{name} detached; terminal-sessions (SPC t a) attaches it again"
        ));
        Ok(())
    }

    /// Closing terminal `buffer`: when its program lives in the daemon and runs, and the
    /// question is on, ask whether to detach or kill it. `None` when there is nothing to
    /// ask: the caller removes the buffer as usual.
    pub(crate) fn terminal_close_asking(
        &mut self,
        buffer: BufferId,
    ) -> Option<Result<(), WireError>> {
        let term = self.terminals.map.get(&buffer)?;
        if term.daemon.is_none() || term.exited.is_some() || !self.terminals.close_asks {
            return None;
        }
        let name = self.buffer_name(buffer).unwrap_or("").to_owned();
        let order = match self.terminals.close_default {
            TerminalClose::Detach => ["detach", "kill"],
            TerminalClose::Kill => ["kill", "detach"],
        };
        let prompt = Prompt::call(
            format!("Terminal {name}: detach (keep it running) or kill? "),
            move |ed, answer| {
                let close = match answer {
                    "detach" => TerminalClose::Detach,
                    "kill" => TerminalClose::Kill,
                    _ => {
                        ed.set_message("Cancelled");
                        return Ok(AfterPrompt::Done);
                    }
                };
                if close == TerminalClose::Detach {
                    ed.detach_terminal(buffer)?;
                } else {
                    if let Some(term) = ed.terminals.map.get_mut(&buffer) {
                        term.close = Some(close);
                    }
                    ed.remove_buffer(buffer)?;
                }
                Ok(AfterPrompt::Done)
            },
        )
        .candidates(order.into_iter().map(Candidate::new).collect())
        .require_match(true)
        .keep_order();
        Some(self.prompt(prompt))
    }

    /// The buffer is gone: stop or let go of the program, as decided.
    pub(super) fn terminal_let_go(&self, term: &super::TermBuf) {
        let close = term.close.unwrap_or(self.terminals.close_default);
        match &term.daemon {
            Some(daemon) => {
                daemon
                    .cancel
                    .store(true, std::sync::atomic::Ordering::Release);
                match (&daemon.link, close) {
                    // The session, dropped with the buffer, lets go of the connection
                    // after the keys typed before (Control::release_in_order): a detach
                    // sent from here could overtake them.
                    (Some(_), TerminalClose::Detach) => {}
                    (Some(link), TerminalClose::Kill) => {
                        term.session.kill();
                        link.detach();
                    }
                    (None, TerminalClose::Detach) => {}
                    // Not attached: killed by a request, off this thread for a remote one.
                    (None, TerminalClose::Kill) => {
                        let client = daemon.client.clone();
                        let id = daemon.id.clone();
                        let _ = std::thread::Builder::new()
                            .name("edom-remote-kill".into())
                            .spawn(move || {
                                let _ = client.kill(&id);
                            });
                    }
                }
            }
            None => term.session.kill(),
        }
    }

    /// The connection of terminal `buffer` went without its program ending. Attach again
    /// once if the daemon still has the session; otherwise the program is taken to have
    /// ended (the caller goes on to say so). Returns whether the update is done with.
    pub(super) fn terminal_lost(&mut self, buffer: BufferId) -> bool {
        let Some(term) = self.terminals.map.get_mut(&buffer) else {
            return false;
        };
        let Some(daemon) = term.daemon.take() else {
            return false;
        };
        if daemon.link.as_ref().is_some_and(AttachLink::taken) {
            // Another client attached: that one has it now. Not attached again here, or
            // two editors would take it from each other for ever.
            term.exited = Some(None);
            let name = self.buffer_name(buffer).unwrap_or("").to_owned();
            if let Some(leaf) = self.tree.buffer_mut(buffer) {
                let end = leaf.len_chars();
                leaf.mirror_replace(end, end, "\n\n[Attached by another client]");
            }
            self.tree.note_text(buffer);
            self.set_message(format!("{name}: attached by another client"));
            return true;
        }
        let size = term.session.size();
        let client = daemon.client.clone();
        match self.ptyd_attach(&client, &daemon.id, size) {
            Ok((session, pty, daemon, _)) => {
                let Some(term) = self.terminals.map.get_mut(&buffer) else {
                    return true;
                };
                term.session = session;
                term.pty = pty;
                term.daemon = Some(daemon);
                term.grid = Grid::default();
                term.history.clear();
                term.screen_rows = 0;
                if let Some(leaf) = self.tree.buffer_mut(buffer) {
                    let end = leaf.len_chars();
                    leaf.mirror_replace(0, end, "");
                }
                self.tree.note_text(buffer);
                true
            }
            Err(_) => false,
        }
    }

    /// After a saved session is restored: how many sessions of the daemon no buffer
    /// shows, said if there are any.
    pub(crate) fn terminal_note_detached(&mut self) -> Option<String> {
        self.terminals.ptyd.config.as_ref()?;
        let detached = self.detached_terminal_sessions().len();
        let what = match detached {
            0 => return None,
            1 => "1 terminal session runs".to_owned(),
            n => format!("{n} terminal sessions run"),
        };
        Some(format!(
            "{what} without a buffer: terminal-sessions (SPC t a) lists them"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a daemon (a remote host's too) says of a session is shown without format or
    /// control characters, at most 200 characters (SEC-0101, spec/platform/terminals.md
    /// D9): in the list, and as the buffer's name an attach gives.
    #[test]
    // spec: platform/terminals#R110, platform/terminals#R111
    fn what_a_daemon_says_of_a_session_is_cleaned() {
        let meta = meta(3, "*terminal\u{202E}exe.txt\u{7}*");
        assert_eq!(meta_base(&meta).as_deref(), Some("*terminalexe.txt *"));
        assert_eq!(meta_base("base \u{200B}\u{1b}"), None, "nothing left");
        let info = SessionInfo {
            meta: format!("base {}\n", "x".repeat(300)),
            title: "vim\u{202E}\u{1b}[2J".to_owned(),
            pwd: String::new(),
            dir: "/tmp\u{2066}".to_owned(),
            notice: "done\u{7}\u{200F}".to_owned(),
            notice_at: 1,
            ..SessionInfo::default()
        };
        let line = describe(&info);
        assert!(!line.chars().any(|c| c.is_control()), "{line:?}");
        assert!(!line.chars().any(crate::unicode::hides_text), "{line:?}");
        assert!(line.contains("vim [2J"), "{line}");
        assert!(line.contains("(waiting: done)"), "{line}");
        assert!(line.contains('\u{2026}'), "a long name is cut: {line}");
    }

    #[test]
    fn the_meta_keeps_serial_and_name() {
        let meta = meta(42, "*terminal edom*");
        assert_eq!(meta_serial(&meta), Some(42));
        assert_eq!(meta_field(&meta, "base"), Some("*terminal edom*"));
        assert_eq!(meta_serial("nothing"), None);
    }
}
