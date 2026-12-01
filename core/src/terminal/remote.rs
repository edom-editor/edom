//! Terminals whose programs live in the daemon of another machine, reached through ssh
//! (docs/design/decisions/terminal.md, TERM-0035 to TERM-0041; docs/terminal-sessions.md).
//!
//! One `ssh HOST edom-ptyd --mux` per host carries every connection to that host's
//! daemon ([`edom_terminal::ptyd::mux`]), and its files too: it is the host's one
//! connection of [`crate::remote`] (spec/platform/remote-files.md#R20), started through the
//! process choke point, `/usr/bin/ssh` with no shell and in batch mode, the first time
//! something needs the host, and again when it went. Nothing that talks to another machine runs on the
//! editor's thread: creating, attaching, listing, killing and renaming are done on
//! threads of their own, whose answers [`Editor::remote_poll`] takes.
//!
//! A remote terminal's buffer exists from the start. Until its session is attached, and
//! whenever its connection is lost, it is a terminal with a session of its own that ended
//! at once and shows what is going on ("Connecting to devbox ..."); the mode line says
//! `connecting` or `disconnected`. A thread tries to attach it again, with backoff; when
//! it gives up, `terminal-reconnect` tries again.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use edom_protocol::{BufferId, WireError};
use edom_terminal::ptyd::client::Attachment;
use edom_terminal::ptyd::remote::{ssh_args, valid_host, REMOTE_COMMAND, SSH};
use edom_terminal::ptyd::{Client, Pipe, SessionInfo, Spec, Transport};
use edom_terminal::{Control, Grid, PtySize, Session, SessionIo, SessionOptions, Signal, Terminal};

use super::sessions::{describe, meta, meta_serial, DaemonPty, DaemonTerm, LinkState};
use super::{terminal_error, terminal_lang, TERMINAL_BUFFER, TERMINAL_TERM};
use crate::editor::Editor;
use crate::minibuffer::{AfterPrompt, Candidate, Prompt};
use crate::process::{Principal, ProcessCommand};

/// How many hosts of the history `terminal-sessions` asks, besides those connected.
pub const LISTED_HOSTS: usize = 8;
/// How many hosts the history keeps.
pub const HOST_HISTORY: usize = 20;
/// The waits between attempts to attach a remote session again, after the first at
/// once; then it gives up until `terminal-reconnect`.
pub const BACKOFF: [Duration; 8] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
    Duration::from_secs(16),
    Duration::from_secs(30),
    Duration::from_secs(30),
    Duration::from_secs(60),
];
/// How long an ssh whose input ended may take to exit before it is killed.
pub const SSH_GRACE: Duration = Duration::from_secs(2);
/// The longest `~/.ssh/config` (and each file it includes) read for host names.
const SSH_CONFIG_LIMIT: u64 = 1 << 20;

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What a thread brings back.
enum Arrival {
    /// A remote session attached, or why not.
    Attached {
        buffer: BufferId,
        token: u64,
        /// For a session this attempt created: the client that kills it when nobody takes
        /// it (the buffer went meanwhile).
        created: Option<Arc<Client>>,
        result: Result<(String, Box<Attachment>), Failure>,
    },
    /// A host's sessions, for the `terminal-sessions` prompt `serial`.
    Listed {
        serial: u64,
        host: String,
        result: Result<Vec<SessionInfo>, String>,
    },
    /// An attempt to attach failed; another follows after a while.
    Retrying {
        buffer: BufferId,
        token: u64,
        why: String,
    },
    /// Something to say.
    Said(String),
    /// A new name did not reach the session's host.
    NotRenamed {
        host: String,
        id: String,
        meta: String,
        why: String,
    },
}

enum Failure {
    /// The daemon has no such session (any more).
    Gone,
    /// The host or its daemon could not be reached.
    Unreachable(String),
    /// Not started: the directory its command line runs code from is not trusted where
    /// the host resolves it, or cannot be resolved (spec/platform/remote-files.md#R192).
    Refused(String),
}

/// What a `terminal-sessions` prompt shows of a host.
enum HostList {
    Asking,
    Listed(Vec<SessionInfo>),
    Failed(String),
}

struct Listing {
    serial: u64,
    local: Vec<SessionInfo>,
    hosts: Vec<(String, HostList)>,
}

/// The editor's side of remote sessions.
pub(super) struct RemoteState {
    /// The ssh run: `/usr/bin/ssh` unless set (tests set a stand-in).
    ssh: PathBuf,
    /// What runs on the other machine, `--mux` after it.
    command: String,
    clients: HashMap<String, Arc<Client>>,
    /// Hosts reached, most recent first.
    history: Vec<String>,
    inbox: Arc<Mutex<Vec<Arrival>>>,
    listing: Option<Listing>,
    /// Names given to remote sessions that their host may not have yet, by host and
    /// session id: a list read before the new name arrived shows it all the same, until a
    /// list shows the host has it (TERM-0046).
    renaming: HashMap<(String, String), String>,
}

impl Default for RemoteState {
    fn default() -> RemoteState {
        RemoteState {
            ssh: PathBuf::from(SSH),
            command: REMOTE_COMMAND.to_owned(),
            clients: HashMap::new(),
            history: Vec::new(),
            inbox: Arc::default(),
            listing: None,
            renaming: HashMap::new(),
        }
    }
}

/// The session of a remote terminal while it is not attached: it ended at once, and its
/// screen says why.
struct Offline;

impl Control for Offline {
    fn resize(&self, _size: PtySize) -> std::io::Result<()> {
        Ok(())
    }

    fn signal(&self, _signal: Signal) -> std::io::Result<()> {
        Ok(())
    }

    fn kill(&self) {}

    fn wait(&self) -> Option<i32> {
        None
    }

    fn release(&self) {}

    fn lost(&self) -> bool {
        true
    }
}

/// A name for the remote terminal of `host`: `*terminal devbox*`.
fn remote_base(host: &str) -> String {
    format!("*terminal {host}*")
}

/// The host part of `user@host`, as shown in the mode line.
fn host_name(host: &str) -> &str {
    host.rsplit_once('@').map_or(host, |(_, name)| name)
}

/// What a host's login shell is called to the process choke point (R176): its name there
/// is the host's to say.
const REMOTE_LOGIN_SHELL: &str = "$SHELL";

/// The directory of a terminal whose program lives in `host`'s daemon, as a remote name's
/// text (spec/platform/remote-files.md#R177): `dir` when it is a remote name on that host,
/// else the host's home. Never a path here. `None` for a host no remote name can name.
pub(super) fn remote_terminal_dir(host: &str, dir: &Path) -> Option<PathBuf> {
    let hop = terminal_hop(host)?;
    if let Some(Ok(crate::remote::FileName::Remote(name))) =
        dir.to_str().map(crate::remote::FileName::parse)
    {
        if name.hops.len() == 1 && name.hops[0].host == hop.host {
            return Some(dir.to_path_buf());
        }
    }
    let home = crate::remote::RemoteName {
        hops: vec![hop],
        local: crate::remote::LocalName::Home(PathBuf::new()),
    };
    Some(PathBuf::from(home.to_string()))
}

/// The directory an OSC 7 report `pwd` of a terminal on `host` names, now in `dir` (a
/// remote name's text): the reported path on the same host, as a remote name's text
/// (spec/platform/remote-files.md#R177). `None` for a report naming another host (a shell
/// reached by `ssh` from there), or one that does not parse: it is ignored. An empty host
/// and `localhost` are the host's own.
pub(super) fn remote_reported_dir(host: &str, dir: &Path, pwd: &str) -> Option<PathBuf> {
    let path = super::reported_dir(pwd)?;
    if !path.is_absolute() {
        return None;
    }
    let reported = match pwd.strip_prefix("file://") {
        Some(rest) => &rest[..rest.find('/')?],
        None => "",
    };
    let hop = terminal_hop(host)?;
    let own = reported.is_empty()
        || reported.eq_ignore_ascii_case("localhost")
        || same_host(reported, &hop.host);
    if !own {
        return None;
    }
    let crate::remote::FileName::Remote(name) =
        crate::remote::FileName::parse(remote_terminal_dir(host, dir)?.to_str()?).ok()?
    else {
        return None;
    };
    Some(PathBuf::from(name.with_local(path).to_string()))
}

/// Whether host names `a` and `b` name one host as an OSC 7 report is read (R194): an
/// address (IPv4, IPv6, with or without brackets) only whole, a DNS name by its first label
/// against a DNS name's (`devbox` and `devbox.corp.example`), ignoring case.
fn same_host(a: &str, b: &str) -> bool {
    let address = |name: &str| {
        let bare = name
            .strip_prefix('[')
            .and_then(|n| n.strip_suffix(']'))
            .unwrap_or(name);
        bare.parse::<std::net::IpAddr>().ok()
    };
    match (address(a), address(b)) {
        (Some(a), Some(b)) => a == b,
        (None, None) => {
            let first = |name: &str| name.split('.').next().unwrap_or(name).to_ascii_lowercase();
            first(a) == first(b)
        }
        _ => false,
    }
}

/// What a remote terminal's client opens its channels on: the host's one connection
/// (spec/platform/remote-files.md#R20). Its identity is resolved (`ssh -G`) on the
/// client's thread the first time.
struct SharedConnection {
    hub: crate::remote::hub::Hub,
    hops: Vec<crate::remote::Hop>,
}

impl edom_terminal::ptyd::MuxSource for SharedConnection {
    fn mux(&self) -> std::io::Result<Arc<edom_terminal::ptyd::Mux>> {
        let identity = self.hub.identity(&self.hops);
        let conn = self.hub.connection(&identity, &self.hops).ok_or_else(|| {
            std::io::Error::other("Too many hosts are connected (M-x tramp-cleanup-connection)")
        })?;
        edom_terminal::ptyd::MuxSource::mux(&*conn)
    }

    fn current(&self) -> Option<Arc<edom_terminal::ptyd::Mux>> {
        let identity = self.hub.identity_known(&self.hops)?;
        edom_terminal::ptyd::MuxSource::current(&*self.hub.existing(&identity)?)
    }
}

/// The hop a terminal's host names (`devbox`, `me@devbox`), when it is one a remote file
/// name could name; `None` for another (it then gets an ssh of its own).
fn terminal_hop(host: &str) -> Option<crate::remote::Hop> {
    match crate::remote::FileName::parse(&format!("/ssh:{host}:/")).ok()? {
        crate::remote::FileName::Remote(name) if name.hops.len() == 1 => {
            name.hops.into_iter().next()
        }
        _ => None,
    }
}

/// The `Host` names of `~/.ssh/config` and the files it includes, without patterns, in
/// the order written, read through `files`: what a thread reads for completion
/// (spec/platform/remote-files.md#R85, terminals R100).
pub(crate) fn read_ssh_config_hosts(files: &crate::fs::FileAccess) -> Vec<String> {
    fn read(
        files: &crate::fs::FileAccess,
        path: &Path,
        home: &Path,
        depth: usize,
        hosts: &mut Vec<String>,
    ) {
        if depth > 4 {
            return;
        }
        let Ok(bytes) = files.read(path, SSH_CONFIG_LIMIT) else {
            return;
        };
        let text = String::from_utf8_lossy(&bytes);
        let (found, includes) = parse_ssh_config(&text);
        hosts.extend(found);
        for include in includes {
            let include = match include.strip_prefix("~/") {
                Some(rest) => home.join(rest),
                None if include.starts_with('/') => PathBuf::from(include),
                None => home.join(".ssh").join(include),
            };
            let name = include
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let matched: Vec<PathBuf> = if name.contains(['*', '?']) {
                let Some(dir) = include.parent() else {
                    continue;
                };
                let Ok(entries) = files.list(dir, 1000) else {
                    continue;
                };
                let mut list: Vec<PathBuf> = entries
                    .into_iter()
                    .filter(|entry| glob_match(&name, &entry.name))
                    .map(|entry| dir.join(&entry.name))
                    .collect();
                list.sort();
                list
            } else {
                vec![include]
            };
            for file in matched {
                read(files, &file, home, depth + 1, hosts);
            }
        }
    }
    let Some(home) = files.home_dir() else {
        return Vec::new();
    };
    let mut hosts = Vec::new();
    read(files, &home.join(".ssh/config"), &home, 0, &mut hosts);
    let mut seen = std::collections::HashSet::new();
    hosts.retain(|host| seen.insert(host.clone()));
    hosts
}

impl Editor {
    // ----- settings ------------------------------------------------------------------------

    /// The ssh the terminals and remote files run.
    pub(crate) fn terminals_remote_ssh(&self) -> PathBuf {
        self.terminals.remote.ssh.clone()
    }

    /// The ssh edom runs to reach other machines (`/usr/bin/ssh` unless set; the tests'
    /// stand-in otherwise).
    pub fn set_terminal_remote_ssh(&mut self, ssh: impl Into<PathBuf>) {
        self.terminals.remote.ssh = ssh.into();
        self.terminals.remote.clients.clear();
        self.remote.hub.drop_all();
    }

    /// The command run on the other machine, as one string for the remote user's shell,
    /// `--mux` after it: `edom-ptyd` unless set, or a path where it is not on `PATH`.
    pub fn set_terminal_remote_command(&mut self, command: impl Into<String>) {
        self.terminals.remote.command = command.into();
        self.terminals.remote.clients.clear();
        self.remote.hub.drop_all();
    }

    pub fn terminal_remote_command(&self) -> &str {
        &self.terminals.remote.command
    }

    /// The hosts `terminal-remote` reached, most recent first: kept in the saved session.
    pub fn terminal_remote_history(&self) -> &[String] {
        &self.terminals.remote.history
    }

    /// Set the hosts reached before, most recent first (a restored session does).
    pub fn set_terminal_remote_history(&mut self, hosts: Vec<String>) {
        let mut hosts: Vec<String> = hosts.into_iter().filter(|h| valid_host(h)).collect();
        hosts.dedup();
        hosts.truncate(HOST_HISTORY);
        self.terminals.remote.history = hosts;
    }

    /// Take `host` out of the hosts reached before, so that `terminal-sessions` and
    /// `terminal-remote` stop offering it (TERM-0048). Its connection is closed too, unless a
    /// terminal buffer still uses it. Fails for a host that is not listed.
    pub fn terminal_forget_host(&mut self, host: &str) -> Result<(), WireError> {
        let listed = self.terminals.remote.history.iter().any(|h| h == host)
            || self.terminals.remote.clients.contains_key(host);
        if !listed {
            return Err(terminal_error(format!(
                "{host} is not a host edom remembers"
            )));
        }
        self.terminals.remote.history.retain(|h| h != host);
        let in_use = self
            .terminals
            .map
            .values()
            .any(|t| t.daemon.as_ref().and_then(|d| d.host.as_deref()) == Some(host));
        if !in_use {
            self.terminals.remote.clients.remove(host);
        }
        self.note_session_change();
        self.set_message(format!("Forgot {host}"));
        Ok(())
    }

    fn remember_host(&mut self, host: &str) {
        let history = &mut self.terminals.remote.history;
        history.retain(|h| h != host);
        history.insert(0, host.to_owned());
        history.truncate(HOST_HISTORY);
        self.note_session_change();
    }

    // ----- hosts ---------------------------------------------------------------------------

    /// The `Host` names of `~/.ssh/config` and the files it includes, without patterns,
    /// in the order written. Read only.
    pub fn ssh_config_hosts(&self) -> Vec<String> {
        read_ssh_config_hosts(self.broker.files())
    }

    /// The client of `host`'s daemon, made (not connected) the first time.
    fn remote_client(&mut self, host: &str) -> Result<Arc<Client>, WireError> {
        if !valid_host(host) {
            return Err(terminal_error(format!("Not a host name: {host:?}")));
        }
        if let Some(client) = self.terminals.remote.clients.get(host) {
            return Ok(client.clone());
        }
        // The host's one connection, which carries its files too (remote-files R20).
        if let Some(hop) = terminal_hop(host) {
            self.remote_configure();
            let source = Arc::new(SharedConnection {
                hub: self.remote.hub.clone(),
                hops: vec![hop],
            });
            let client = Arc::new(Client::shared(source));
            self.terminals
                .remote
                .clients
                .insert(host.to_owned(), client.clone());
            return Ok(client);
        }
        let access = self.broker.processes().clone();
        let home = self.broker.files().home_dir();
        // The configured ssh is the terminals' own program (P-16, SEC-0069).
        let ssh = self.terminals.remote.ssh.to_string_lossy().into_owned();
        self.grants().allow_core(crate::grants::TERMINAL, &ssh);
        let mut command = ProcessCommand::new(self.terminals.remote.ssh.to_string_lossy())
            .args(ssh_args(host, &self.terminals.remote.command));
        if let Some(home) = home {
            command = command.dir(home);
        }
        let transport: Transport = Arc::new(move || {
            let child = access
                .spawn_piped(&command, &Principal::Core("terminal"))
                .map_err(|error| std::io::Error::other(error.message))?;
            let handle = child.handle;
            Ok(Pipe::from_child(
                child.stdout,
                child.stdin,
                child.stderr,
                Box::new(move || {
                    // Its input has ended: ssh sends what it has and exits. One that
                    // does not within SSH_GRACE is killed.
                    let killer = handle.clone();
                    let _ = std::thread::Builder::new()
                        .name("edom-ssh-grace".into())
                        .stack_size(64 * 1024)
                        .spawn(move || {
                            std::thread::sleep(SSH_GRACE);
                            killer.kill();
                        });
                    let _ = handle.wait();
                }),
            ))
        });
        let client = Arc::new(Client::remote(transport));
        self.terminals
            .remote
            .clients
            .insert(host.to_owned(), client.clone());
        Ok(client)
    }

    /// The hosts a remote terminal of this editor is on.
    fn remote_hosts_in_use(&self) -> Vec<String> {
        let mut hosts: Vec<String> = self
            .terminals
            .map
            .values()
            .filter_map(|term| term.daemon.as_ref()?.host.clone())
            .collect();
        hosts.sort();
        hosts.dedup();
        hosts
    }

    /// A remote terminal went: the ssh of its host ends when no other terminal uses it.
    pub(super) fn remote_forget(&mut self, host: &str) {
        if !self.remote_hosts_in_use().iter().any(|h| h == host) {
            if let Some(client) = self.terminals.remote.clients.get(host) {
                let client = client.clone();
                // Once the sessions let go (after the keys typed before), and off the
                // editor's thread: closing waits for ssh to be reaped.
                let _ = std::thread::Builder::new()
                    .name("edom-remote-close".into())
                    .spawn(move || client.disconnect_when_idle(Duration::from_secs(5)));
            }
            // The host's connection goes too once nothing else uses it (R99).
            if let Some(hop) = terminal_hop(host) {
                self.remote_close_when_unused(&[hop]);
            }
        }
    }

    fn remote_post(&self) -> impl Fn(Arrival) + Send + Sync + 'static {
        let inbox = self.terminals.remote.inbox.clone();
        let waker = self.broker.waker();
        move |arrival| {
            lock(&inbox).push(arrival);
            if let Some(waker) = &waker {
                waker();
            }
        }
    }

    // ----- terminals -----------------------------------------------------------------------

    /// A session that ended at once and whose screen says `text`: what a remote terminal
    /// shows while it is not attached.
    fn offline_session(&self, (cols, rows): (u16, u16), text: &str) -> Result<Session, WireError> {
        let mut terminal = Terminal::new(cols.max(2), rows.max(1))
            .map_err(|error| terminal_error(format!("Cannot make a terminal: {error}")))?;
        terminal.feed(text.replace('\n', "\r\n").as_bytes());
        Session::start_restored(
            terminal,
            SessionIo {
                output: Box::new(std::io::empty()),
                input: Box::new(std::io::sink()),
                control: Arc::new(Offline),
            },
            SessionOptions {
                scrollback_lines: self.terminals.scrollback,
                terminfo: TERMINAL_TERM.to_owned(),
                colors: Some(self.terminals.colors.clone()),
                answer: false,
                ..SessionOptions::default()
            },
            self.broker.waker(),
        )
        .map_err(|error| terminal_error(format!("Cannot make a terminal: {error}")))
    }

    /// A remote terminal's buffer under `parent`, not attached yet.
    #[allow(clippy::too_many_arguments)]
    fn remote_terminal_buffer(
        &mut self,
        parent: crate::tree::NodeId,
        host: &str,
        base: String,
        id: String,
        serial: u64,
        dir: PathBuf,
        size: (u16, u16),
    ) -> Result<BufferId, WireError> {
        let client = self.remote_client(host)?;
        let session = self.offline_session(size, &format!("Connecting to {host} ..."))?;
        let pty = Arc::new(DaemonPty {
            client: client.clone(),
            id: id.clone(),
        });
        let daemon = DaemonTerm {
            id,
            link: None,
            client,
            host: Some(host.to_owned()),
            state: LinkState::Connecting,
            token: 0,
            cancel: Arc::default(),
        };
        // On the host, never here: its home when nothing else is known (R177).
        let dir = remote_terminal_dir(host, &dir)
            .ok_or_else(|| terminal_error(format!("Not a host name: {host:?}")))?;
        self.terminal_insert(parent, base, session, pty, serial, dir, Some(daemon))
    }

    /// R176: a login shell to be started in a host's daemon in `dir` (a remote name's
    /// text), running `command_line` when one is given, passes the process choke point as
    /// a terminal's shell here does: the code hold, the trust of `dir` for a command line,
    /// `Core("terminal")`, the on-behalf principal and the policy. Nothing is sent to the
    /// host when it is refused.
    fn remote_terminal_check(
        &self,
        dir: &Path,
        command_line: Option<&str>,
    ) -> Result<(), WireError> {
        // The host's login shell is the terminals' own program, as the shell here is.
        self.grants()
            .allow_core(crate::grants::TERMINAL, REMOTE_LOGIN_SHELL);
        let mut command = ProcessCommand::new(REMOTE_LOGIN_SHELL).arg("-l").dir(dir);
        if let Some(line) = command_line {
            command = command.arg("-c").arg(line).runs_code_from(dir);
        }
        self.broker
            .processes()
            .check(&command, &Principal::Core(crate::grants::TERMINAL))
            .map_err(|error| terminal_error(error.message))
    }

    /// `terminal-remote`: a new login shell in the daemon of `host`, in a new terminal
    /// buffer of the current workspace, which is returned at once; it is attached when
    /// ssh and the daemon have answered (off the editor's thread). It does not become
    /// current.
    pub fn open_remote_terminal(&mut self, host: &str) -> Result<BufferId, WireError> {
        let host = host.trim().to_owned();
        if !valid_host(&host) {
            return Err(terminal_error(format!("Not a host name: {host:?}")));
        }
        let home = remote_terminal_dir(&host, Path::new("~"))
            .ok_or_else(|| terminal_error(format!("Not a host name: {host:?}")))?;
        self.remote_terminal_check(&home, None)?;
        let client = self.remote_client(&host)?;
        self.remember_host(&host);
        let size = self.terminal_start_size();
        let serial = self.terminals.next_serial;
        self.terminals.next_serial += 1;
        let base = remote_base(&host);
        let dir = PathBuf::from("~");
        let buffer = self.remote_terminal_buffer(
            self.workspace,
            &host,
            base.clone(),
            String::new(),
            serial,
            dir,
            size,
        )?;
        // The remote user's login shell, at home, in their environment; the editor adds
        // only what describes the terminal.
        let spec = Spec {
            program: String::new(),
            args: vec!["-l".to_owned()],
            dir: None,
            env: vec![
                ("TERM".to_owned(), TERMINAL_TERM.to_owned()),
                ("COLORTERM".to_owned(), "truecolor".to_owned()),
                ("TERM_PROGRAM".to_owned(), "edom".to_owned()),
                ("LANG".to_owned(), terminal_lang()),
            ],
            cols: size.0,
            rows: size.1,
            scrollback_lines: u32::try_from(self.terminals.scrollback).unwrap_or(u32::MAX),
            terminfo: TERMINAL_TERM.to_owned(),
            colors: Some(self.terminals.colors.clone()),
            meta: meta(serial, &base),
        };
        let token = self.remote_next_token(buffer);
        let post = self.remote_post();
        let cancel = self.remote_cancel(buffer);
        std::thread::Builder::new()
            .name("edom-remote-create".into())
            .spawn(move || {
                let result = client
                    .create(&spec)
                    .map_err(|error| Failure::Unreachable(error.to_string()))
                    .and_then(|id| match client.attach(&id, size.0, size.1) {
                        Ok(attachment) => Ok((id, Box::new(attachment))),
                        Err(error) => {
                            let _ = client.kill(&id);
                            Err(Failure::Unreachable(error.to_string()))
                        }
                    });
                if let (Ok((id, attachment)), true) = (&result, cancel.load(Ordering::Acquire)) {
                    // The buffer went meanwhile (or another attempt replaced this one): so
                    // does the shell, which nobody has seen and nothing would attach.
                    attachment.link.detach();
                    let _ = client.kill(id);
                }
                post(Arrival::Attached {
                    buffer,
                    token,
                    created: Some(client),
                    result,
                });
            })
            .map_err(|error| terminal_error(format!("Cannot start a thread: {error}")))?;
        Ok(buffer)
    }

    /// A new terminal under `parent` in remote directory `dir` (a remote name's canonical
    /// text): a login shell of the host's daemon, created in that directory, running
    /// `command_line` when one is given (`terminal-run`), over the host's one connection
    /// (spec/platform/remote-files.md#R106, R20). Returned at once, attached off the
    /// editor's thread. Its directory is the remote one, so what runs from it runs there.
    pub(crate) fn open_remote_terminal_at(
        &mut self,
        parent: crate::tree::NodeId,
        dir: &Path,
        name: Option<&str>,
        size: (u16, u16),
        command_line: Option<&str>,
    ) -> Result<BufferId, WireError> {
        let text = dir.to_str().unwrap_or_default();
        let remote = match crate::remote::FileName::parse(text) {
            Ok(crate::remote::FileName::Remote(remote)) if remote.is_canonical() => remote,
            _ => {
                return Err(terminal_error(format!(
                    "{} is not known yet: a terminal opens there once the host has answered",
                    crate::unicode::shown_name(text, 200)
                )))
            }
        };
        // The terminals' hosts are `USER@HOST`: one hop on ssh's port.
        let (Some(hop), true) = (remote.hops.first(), remote.hops.len() == 1) else {
            return Err(terminal_error(format!(
                "A terminal on {} is not possible yet: terminals reach hosts without jump hosts",
                self.shown_remote_name(&remote)
            )));
        };
        if hop.port.is_some() {
            return Err(terminal_error(format!(
                "A terminal on {} is not possible yet: terminals reach hosts on ssh's port",
                self.shown_remote_name(&remote)
            )));
        }
        let host = hop.target();
        let local = remote
            .absolute()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.remote_terminal_check(dir, command_line)?;
        let client = self.remote_client(&host)?;
        self.remember_host(&host);
        let serial = self.terminals.next_serial;
        self.terminals.next_serial += 1;
        let base = name.map_or_else(|| remote_base(host_name(&host)), str::to_owned);
        let buffer = self.remote_terminal_buffer(
            parent,
            &host,
            base.clone(),
            String::new(),
            serial,
            dir.to_path_buf(),
            size,
        )?;
        let mut args = vec!["-l".to_owned()];
        if let Some(line) = command_line {
            args.push("-c".to_owned());
            args.push(line.to_owned());
        }
        let spec = Spec {
            program: String::new(),
            args,
            dir: Some(local),
            env: vec![
                ("TERM".to_owned(), TERMINAL_TERM.to_owned()),
                ("COLORTERM".to_owned(), "truecolor".to_owned()),
                ("TERM_PROGRAM".to_owned(), "edom".to_owned()),
                ("LANG".to_owned(), terminal_lang()),
            ],
            cols: size.0,
            rows: size.1,
            scrollback_lines: u32::try_from(self.terminals.scrollback).unwrap_or(u32::MAX),
            terminfo: TERMINAL_TERM.to_owned(),
            colors: Some(self.terminals.colors.clone()),
            meta: meta(serial, &base),
        };
        // A command line runs code from `dir`: the host resolves it, and the session starts
        // in what it resolves to, once that is trusted (R192).
        let code = command_line.map(|_| CodeDir {
            hub: self.remote.hub.clone(),
            trust: self.broker.processes().trust().clone(),
            dir: dir.to_path_buf(),
        });
        self.remote_create(buffer, client, spec, size, code)?;
        Ok(self.terminal_keep_when_run(buffer, command_line))
    }

    /// Create `spec`'s session in the daemon `client` reaches and attach it to `buffer`, off
    /// the editor's thread.
    fn remote_create(
        &mut self,
        buffer: BufferId,
        client: Arc<Client>,
        mut spec: Spec,
        size: (u16, u16),
        code: Option<CodeDir>,
    ) -> Result<(), WireError> {
        let token = self.remote_next_token(buffer);
        let post = self.remote_post();
        let cancel = self.remote_cancel(buffer);
        std::thread::Builder::new()
            .name("edom-remote-create".into())
            .spawn(move || {
                if let Some(code) = code {
                    let resolved = crate::remote::exec::trusted_code_dir(
                        &code.hub,
                        &code.trust,
                        &code.dir,
                        "the terminal's command line",
                    );
                    match resolved {
                        Ok(resolved) => {
                            spec.dir = resolved
                                .absolute()
                                .map(|p| p.to_string_lossy().into_owned());
                        }
                        Err(why) => {
                            post(Arrival::Attached {
                                buffer,
                                token,
                                created: Some(client),
                                result: Err(Failure::Refused(why)),
                            });
                            return;
                        }
                    }
                }
                let result = client
                    .create(&spec)
                    .map_err(|error| Failure::Unreachable(error.to_string()))
                    .and_then(|id| match client.attach(&id, size.0, size.1) {
                        Ok(attachment) => Ok((id, Box::new(attachment))),
                        Err(error) => {
                            let _ = client.kill(&id);
                            Err(Failure::Unreachable(error.to_string()))
                        }
                    });
                if let (Ok((id, attachment)), true) = (&result, cancel.load(Ordering::Acquire)) {
                    attachment.link.detach();
                    let _ = client.kill(id);
                }
                post(Arrival::Attached {
                    buffer,
                    token,
                    created: Some(client),
                    result,
                });
            })
            .map(|_| ())
            .map_err(|error| terminal_error(format!("Cannot start a thread: {error}")))
    }

    /// Attach session `id` of the daemon on `host` in a new terminal buffer under
    /// `parent`, named `name` (or as the daemon keeps it), returned at once and attached
    /// off the editor's thread; with `retry`, tried again with backoff while the host is
    /// unreachable.
    pub(crate) fn attach_remote_terminal_in(
        &mut self,
        parent: crate::tree::NodeId,
        host: &str,
        id: &str,
        name: Option<&str>,
        dir: Option<PathBuf>,
        retry: bool,
    ) -> Result<BufferId, WireError> {
        if let Some(buffer) = self.terminal_of_remote_session(host, id) {
            return Ok(buffer);
        }
        let size = self.terminal_start_size();
        let serial = self.terminals.next_serial;
        self.terminals.next_serial += 1;
        let base = name.map_or_else(|| remote_base(host), str::to_owned);
        let dir = dir.unwrap_or_else(|| PathBuf::from("~"));
        let buffer =
            self.remote_terminal_buffer(parent, host, base, id.to_owned(), serial, dir, size)?;
        self.remote_attach(buffer, retry);
        Ok(buffer)
    }

    /// Attach session `id` of `host` in a new terminal buffer of the current workspace.
    pub fn attach_remote_terminal_session(
        &mut self,
        host: &str,
        id: &str,
    ) -> Result<BufferId, WireError> {
        self.attach_remote_terminal_in(self.workspace, host, id, None, None, false)
    }

    fn remote_next_token(&mut self, buffer: BufferId) -> u64 {
        let Some(daemon) = self
            .terminals
            .map
            .get_mut(&buffer)
            .and_then(|t| t.daemon.as_mut())
        else {
            return 0;
        };
        daemon.cancel.store(true, Ordering::Release);
        daemon.cancel = Arc::default();
        daemon.token += 1;
        daemon.token
    }

    fn remote_cancel(&self, buffer: BufferId) -> Arc<AtomicBool> {
        self.terminals
            .map
            .get(&buffer)
            .and_then(|t| t.daemon.as_ref())
            .map(|d| d.cancel.clone())
            .unwrap_or_default()
    }

    /// Attach remote terminal `buffer`'s session on a thread: once, or with backoff while
    /// its host is unreachable.
    fn remote_attach(&mut self, buffer: BufferId, retry: bool) {
        let token = self.remote_next_token(buffer);
        let Some(term) = self.terminals.map.get_mut(&buffer) else {
            return;
        };
        let Some(daemon) = term.daemon.as_mut() else {
            return;
        };
        daemon.state = LinkState::Connecting;
        let (client, id, cancel) = (
            daemon.client.clone(),
            daemon.id.clone(),
            daemon.cancel.clone(),
        );
        let (cols, rows) = term.session.size();
        let post = self.remote_post();
        let spawned = std::thread::Builder::new()
            .name("edom-remote-attach".into())
            .spawn(move || {
                let waits = if retry { &BACKOFF[..] } else { &[] };
                let mut last = String::new();
                for wait in std::iter::once(Duration::ZERO).chain(waits.iter().copied()) {
                    let until = Instant::now() + wait;
                    while Instant::now() < until {
                        if cancel.load(Ordering::Acquire) {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(50).min(wait));
                    }
                    if cancel.load(Ordering::Acquire) {
                        return;
                    }
                    match client.attach(&id, cols, rows) {
                        Ok(attachment) => {
                            if cancel.load(Ordering::Acquire) {
                                attachment.link.detach();
                                return;
                            }
                            post(Arrival::Attached {
                                buffer,
                                token,
                                created: None,
                                result: Ok((id, Box::new(attachment))),
                            });
                            return;
                        }
                        Err(error) if error.to_string().starts_with("no session") => {
                            post(Arrival::Attached {
                                buffer,
                                token,
                                created: None,
                                result: Err(Failure::Gone),
                            });
                            return;
                        }
                        Err(error) => {
                            last = error.to_string();
                            if retry {
                                post(Arrival::Retrying {
                                    buffer,
                                    token,
                                    why: last.clone(),
                                });
                            }
                        }
                    }
                }
                post(Arrival::Attached {
                    buffer,
                    token,
                    created: None,
                    result: Err(Failure::Unreachable(last)),
                });
            });
        if spawned.is_err() {
            if let Some(daemon) = self
                .terminals
                .map
                .get_mut(&buffer)
                .and_then(|t| t.daemon.as_mut())
            {
                daemon.state = LinkState::Disconnected("no thread to reach it".into());
            }
        }
    }

    /// The connection of remote terminal `buffer` went, or its placeholder session ended
    /// (it never had one): attach it again with backoff, unless that is under way.
    /// Returns whether `buffer` is remote, so that its session's end is not its program's.
    pub(super) fn remote_lost(&mut self, buffer: BufferId) -> bool {
        let Some(daemon) = self
            .terminals
            .map
            .get_mut(&buffer)
            .and_then(|t| t.daemon.as_mut())
        else {
            return false;
        };
        if daemon.host.is_none() {
            return false;
        }
        if daemon.link.as_ref().is_some_and(|link| link.taken()) {
            // Another client has it: not taken back (TERM-0031).
            return false;
        }
        if daemon.state != LinkState::Connected {
            return true;
        }
        daemon.link = None;
        let host = daemon.host.clone().unwrap_or_default();
        let name = self.buffer_name(buffer).unwrap_or("").to_owned();
        self.set_message(format!(
            "{name}: the connection to {host} was lost; reconnecting"
        ));
        self.remote_attach(buffer, true);
        // `disconnected` in the mode line until it is attached again.
        if let Some(daemon) = self
            .terminals
            .map
            .get_mut(&buffer)
            .and_then(|t| t.daemon.as_mut())
        {
            daemon.state = LinkState::Disconnected("the connection was lost".into());
        }
        true
    }

    /// `terminal-reconnect`: try again to attach remote terminal `buffer`.
    pub fn terminal_reconnect(&mut self, buffer: BufferId) -> Result<(), WireError> {
        let Some(daemon) = self
            .terminals
            .map
            .get(&buffer)
            .and_then(|t| t.daemon.as_ref())
        else {
            return Err(terminal_error("Not a terminal on another machine"));
        };
        let Some(host) = daemon.host.clone() else {
            return Err(terminal_error("Not a terminal on another machine"));
        };
        if daemon.state == LinkState::Connected {
            self.set_message(format!("Connected to {host}"));
            return Ok(());
        }
        if daemon.id.is_empty() {
            return Err(terminal_error(format!(
                "Its shell on {host} was never started: terminal-remote starts one"
            )));
        }
        self.set_message(format!("Reconnecting to {host} ..."));
        self.remote_attach(buffer, true);
        Ok(())
    }

    /// How terminal `buffer`'s connection to its daemon is, for a remote one (the mode
    /// line's `connecting`, `disconnected`); `None` for a local terminal.
    pub fn terminal_link_state(&self, buffer: BufferId) -> Option<&LinkState> {
        let daemon = self.terminals.map.get(&buffer)?.daemon.as_ref()?;
        daemon.host.as_ref()?;
        Some(&daemon.state)
    }

    /// The host whose daemon terminal `buffer`'s session is in, for a remote one.
    pub fn terminal_daemon_host(&self, buffer: BufferId) -> Option<&str> {
        let daemon = self.terminals.map.get(&buffer)?.daemon.as_ref()?;
        daemon.host.as_deref().map(host_name)
    }

    /// The programs (each command line's first word) of the terminals `terminal-run`
    /// started on `identity`'s host as its user whose program still runs: what cleanup
    /// leaves running and names (spec/platform/remote-files.md#R193). A terminal's host
    /// whose identity is known is matched whole; otherwise by host name and by the user
    /// when it names one.
    pub(crate) fn terminal_runs_on(&self, identity: &crate::remote::Identity) -> Vec<String> {
        // Terminals reach hosts without jump hosts.
        let [last] = identity.hops.as_slice() else {
            return Vec::new();
        };
        self.terminals
            .map
            .values()
            .filter(|term| term.exited.is_none())
            .filter_map(|term| {
                let on = term.daemon.as_ref()?.host.as_deref()?;
                let line = term.command_line.as_deref()?;
                let hop = terminal_hop(on)?;
                let same = match self.remote.hub.identity_known(std::slice::from_ref(&hop)) {
                    Some(known) => known == *identity,
                    None => {
                        hop.host.eq_ignore_ascii_case(&last.host)
                            && hop.user.as_deref().is_none_or(|user| user == last.user)
                    }
                };
                same.then(|| line.split_whitespace().next().unwrap_or(line).to_owned())
            })
            .collect()
    }

    /// What brings terminal `buffer` back in a saved session besides its directory and
    /// session id: the host, for a remote one.
    pub(crate) fn terminal_saved_host(&self, buffer: BufferId) -> Option<String> {
        let term = self.terminals.map.get(&buffer)?;
        let daemon = term.daemon.as_ref()?;
        if term.exited.is_some() || daemon.id.is_empty() {
            return None;
        }
        daemon.host.clone()
    }

    // ----- what threads bring back ---------------------------------------------------------

    /// Take what the remote threads brought back. Called with the terminals' updates.
    pub(super) fn remote_poll(&mut self) -> bool {
        let arrivals = std::mem::take(&mut *lock(&self.terminals.remote.inbox));
        let changed = !arrivals.is_empty();
        for arrival in arrivals {
            match arrival {
                Arrival::Attached {
                    buffer,
                    token,
                    created,
                    result,
                } => self.remote_attached(buffer, token, created, result),
                Arrival::Listed {
                    serial,
                    host,
                    result,
                } => self.remote_listed(serial, &host, result),
                Arrival::Retrying { buffer, token, why } => {
                    self.remote_retrying(buffer, token, why)
                }
                Arrival::Said(message) => self.set_message(message),
                Arrival::NotRenamed {
                    host,
                    id,
                    meta,
                    why,
                } => {
                    let key = (host, id);
                    if self.terminals.remote.renaming.get(&key) == Some(&meta) {
                        self.terminals.remote.renaming.remove(&key);
                    }
                    self.set_message(format!(
                        "The new name is not kept on the other machine: {why}"
                    ));
                }
            }
        }
        changed
    }

    fn remote_attached(
        &mut self,
        buffer: BufferId,
        token: u64,
        created: Option<Arc<Client>>,
        result: Result<(String, Box<Attachment>), Failure>,
    ) {
        let current = self
            .terminals
            .map
            .get(&buffer)
            .and_then(|t| t.daemon.as_ref())
            .filter(|d| d.token == token)
            .map(|d| (d.client.clone(), d.host.clone().unwrap_or_default()));
        let Some((client, host)) = current else {
            // The buffer went, or another attempt replaced this one. A session this attempt
            // created is killed: nobody has seen it, and nothing would attach it (off this
            // thread, as everything that talks to another machine).
            if let Ok((id, attachment)) = result {
                attachment.link.detach();
                if let Some(client) = created {
                    let _ = std::thread::Builder::new()
                        .name("edom-remote-kill".into())
                        .spawn(move || {
                            let _ = client.kill(&id);
                        });
                }
            }
            return;
        };
        let name = self.buffer_name(buffer).unwrap_or("").to_owned();
        match result {
            Ok((id, attachment)) => {
                let Attachment {
                    info,
                    terminal,
                    io,
                    link,
                } = *attachment;
                let session = Session::start_restored(
                    terminal,
                    io,
                    SessionOptions {
                        scrollback_lines: self.terminals.scrollback,
                        terminfo: TERMINAL_TERM.to_owned(),
                        colors: Some(self.terminals.colors.clone()),
                        answer: false,
                        ..SessionOptions::default()
                    },
                    self.broker.waker(),
                );
                let session = match session {
                    Ok(session) => session,
                    Err(error) => {
                        link.detach();
                        self.remote_failed(buffer, &format!("cannot show it: {error}"));
                        return;
                    }
                };
                if let Some(serial) = meta_serial(&info.meta) {
                    self.terminals.next_serial = self.terminals.next_serial.max(serial + 1);
                }
                let Some(term) = self.terminals.map.get_mut(&buffer) else {
                    return;
                };
                let was = term.daemon.as_ref().map(|d| d.state.clone());
                term.session = session;
                term.pty = Arc::new(DaemonPty {
                    client,
                    id: id.clone(),
                });
                if let Some(serial) = meta_serial(&info.meta) {
                    term.serial = serial;
                }
                if let Some(base) = super::sessions::meta_base(&info.meta) {
                    term.base = base;
                }
                term.grid = Grid::default();
                term.history.clear();
                term.screen_rows = 0;
                term.exited = None;
                if let Some(dir) = super::reported_dir(&info.pwd) {
                    term.dir = dir;
                }
                if let Some(daemon) = term.daemon.as_mut() {
                    daemon.id = id;
                    daemon.link = Some(link);
                    daemon.state = LinkState::Connected;
                }
                if let Some(leaf) = self.tree.buffer_mut(buffer) {
                    let end = leaf.len_chars();
                    leaf.mirror_replace(0, end, "");
                }
                self.tree.note_text(buffer);
                // Named as the daemon keeps it (terminal-rename).
                let title = self
                    .terminals
                    .map
                    .get(&buffer)
                    .map(|t| t.title.clone())
                    .unwrap_or_default();
                self.terminal_set_title(buffer, title);
                self.terminal_note_attention(buffer, &info);
                self.note_session_change();
                if matches!(was, Some(LinkState::Disconnected(_)))
                    || self.current_buffer() == buffer
                {
                    self.set_message(format!("{name}: connected to {host}"));
                }
            }
            Err(Failure::Gone) => {
                if let Some(term) = self.terminals.map.get_mut(&buffer) {
                    term.exited = Some(None);
                    if let Some(daemon) = term.daemon.as_mut() {
                        daemon.state = LinkState::Disconnected("the session ended".into());
                    }
                }
                self.remote_say(buffer, &format!("[The session on {host} has ended]"));
                self.set_message(format!("{name}: the session on {host} has ended"));
            }
            Err(Failure::Unreachable(why)) => self.remote_failed(buffer, &why),
            Err(Failure::Refused(why)) => {
                let why = shown_why(&why);
                if let Some(term) = self.terminals.map.get_mut(&buffer) {
                    term.exited = Some(None);
                    if let Some(daemon) = term.daemon.as_mut() {
                        daemon.state = LinkState::Disconnected(why.clone());
                    }
                }
                self.remote_say(buffer, &format!("[Not started: {why}]"));
                self.set_message(format!("{name}: not started: {why}"));
            }
        }
    }

    /// Not reached this time: the mode line says `disconnected` until an attempt
    /// succeeds; the buffer says why the first time.
    fn remote_retrying(&mut self, buffer: BufferId, token: u64, why: String) {
        // What the daemon, the relay or ssh said, cleaned wherever it is shown (R134).
        let why = shown_why(&why);
        let Some(daemon) = self
            .terminals
            .map
            .get_mut(&buffer)
            .and_then(|t| t.daemon.as_mut())
            .filter(|d| d.token == token)
        else {
            return;
        };
        let first = daemon.state == LinkState::Connecting;
        let host = daemon.host.clone().unwrap_or_default();
        daemon.state = LinkState::Disconnected(why.clone());
        if first {
            self.remote_say(
                buffer,
                &format!("[{host}: {why}; trying again (terminal-reconnect tries now)]"),
            );
        }
    }

    fn remote_failed(&mut self, buffer: BufferId, why: &str) {
        let why = &shown_why(why);
        let Some(term) = self.terminals.map.get_mut(&buffer) else {
            return;
        };
        let Some(daemon) = term.daemon.as_mut() else {
            return;
        };
        let host = daemon.host.clone().unwrap_or_default();
        let never = daemon.id.is_empty();
        daemon.state = LinkState::Disconnected(why.to_owned());
        if never {
            // A new shell that never started: nothing to reconnect to.
            term.exited = Some(None);
        }
        let hint = if never {
            "terminal-remote tries again"
        } else {
            "terminal-reconnect tries again"
        };
        let mut text = format!("[{host}: {why}; {hint}]");
        if why.contains("Permission denied") || why.contains("Host key verification") {
            text.push_str(&format!(
                "\n[ssh {host} asks for something edom cannot answer: run `ssh {host}` once in \
                 a terminal, or add the key to the agent]"
            ));
        }
        self.remote_say(buffer, &text);
        let name = self.buffer_name(buffer).unwrap_or("").to_owned();
        self.set_message(format!("{name}: cannot reach {host}: {why}"));
    }

    /// Write a line of edom's own at the end of terminal `buffer`.
    fn remote_say(&mut self, buffer: BufferId, text: &str) {
        if let Some(leaf) = self.tree.buffer_mut(buffer) {
            let end = leaf.len_chars();
            leaf.mirror_replace(end, end, &format!("\n\n{text}"));
        }
        self.tree.note_text(buffer);
    }

    // ----- terminal-sessions ---------------------------------------------------------------

    /// `terminal-sessions`: this machine's sessions no buffer shows at once, and those of
    /// every host connected or in the history as their answers come (`@HOST` rows say
    /// which are still being asked and which cannot be reached). Then `attach` or `kill`.
    pub(super) fn terminal_sessions_prompt(&mut self) -> Result<(), WireError> {
        let local = if self.ptyd().is_some() {
            self.detached_terminal_sessions()
        } else {
            Vec::new()
        };
        let mut hosts: Vec<String> = self.terminals.remote.clients.keys().cloned().collect();
        hosts.sort();
        for host in self.terminals.remote.history.iter().take(LISTED_HOSTS) {
            if !hosts.contains(host) {
                hosts.push(host.clone());
            }
        }
        if self.ptyd().is_none() && hosts.is_empty() {
            return Err(terminal_error(
                "Terminal sessions are off: terminals run in edom (--no-ptyd)",
            ));
        }
        if local.is_empty() && hosts.is_empty() {
            self.set_message("No terminal session runs without a buffer");
            return Ok(());
        }
        let prompt = Prompt::call("Terminal session: ", |ed, choice| {
            ed.terminals.remote.listing = None;
            // A host's own line (asking, unreachable, or with no sessions): forget it or not.
            if let Some(host) = choice.strip_prefix('@') {
                let host = host.to_owned();
                let ask = Prompt::call(format!("Host {host}: "), move |ed, answer| {
                    match answer {
                        "forget" => ed.terminal_forget_host(&host)?,
                        _ => ed.set_message("Cancelled"),
                    }
                    Ok(AfterPrompt::Done)
                })
                .candidates(vec![Candidate::new("forget"), Candidate::new("keep")])
                .require_match(true);
                ed.prompt(ask)?;
                return Ok(AfterPrompt::Done);
            }
            let choice = choice.to_owned();
            let ask = Prompt::call(format!("Session {choice}: "), move |ed, answer| {
                let (id, host) = match choice.split_once('@') {
                    Some((id, host)) => (id.to_owned(), Some(host.to_owned())),
                    None => (choice.clone(), None),
                };
                match (answer, host) {
                    ("attach", None) => {
                        let buffer = ed.attach_terminal_session(&id)?;
                        ed.terminal_show(buffer)?;
                    }
                    ("attach", Some(host)) => {
                        let buffer = ed.attach_remote_terminal_session(&host, &id)?;
                        ed.terminal_show(buffer)?;
                    }
                    ("kill", None) => {
                        ed.kill_terminal_session(&id)?;
                        ed.set_message(format!("Killed terminal session {id}"));
                    }
                    ("kill", Some(host)) => ed.kill_remote_terminal_session(&host, &id)?,
                    _ => ed.set_message("Cancelled"),
                }
                Ok(AfterPrompt::Done)
            })
            .candidates(vec![Candidate::new("attach"), Candidate::new("kill")])
            .require_match(true);
            ed.prompt(ask)?;
            Ok(AfterPrompt::Done)
        })
        .candidates(Vec::new())
        .require_match(true);
        self.prompt(prompt)?;
        let Some(serial) = self.minibuffer().map(|m| m.serial()) else {
            return Ok(());
        };
        self.terminals.remote.listing = Some(Listing {
            serial,
            local,
            hosts: hosts
                .iter()
                .map(|h| (h.clone(), HostList::Asking))
                .collect(),
        });
        self.remote_show_listing();
        for host in hosts {
            let client = self.remote_client(&host)?;
            let post = self.remote_post();
            let _ = std::thread::Builder::new()
                .name("edom-remote-list".into())
                .spawn(move || {
                    let result = client.list().map_err(|error| error.to_string());
                    post(Arrival::Listed {
                        serial,
                        host,
                        result,
                    });
                });
        }
        Ok(())
    }

    fn remote_listed(&mut self, serial: u64, host: &str, result: Result<Vec<SessionInfo>, String>) {
        let Some(listing) = self.terminals.remote.listing.as_mut() else {
            return;
        };
        if listing.serial != serial {
            return;
        }
        let renaming = &mut self.terminals.remote.renaming;
        if let Some((_, list)) = listing.hosts.iter_mut().find(|(h, _)| h == host) {
            *list = match result {
                Ok(mut sessions) => {
                    // An id that is not one is not shown, saved or sent back (R133).
                    sessions.retain(|session| is_session_id(&session.id));
                    for session in &mut sessions {
                        let key = (host.to_owned(), session.id.clone());
                        match renaming.get(&key) {
                            // The host has the new name: nothing to stand in for any more.
                            Some(meta) if *meta == session.meta => {
                                renaming.remove(&key);
                            }
                            Some(meta) => session.meta.clone_from(meta),
                            None => {}
                        }
                    }
                    HostList::Listed(sessions)
                }
                Err(why) => HostList::Failed(shown_why(&why)),
            };
        }
        self.remote_show_listing();
    }

    /// Give the open `terminal-sessions` prompt its candidates as they are now.
    fn remote_show_listing(&mut self) {
        let Some(listing) = self.terminals.remote.listing.as_ref() else {
            return;
        };
        let mut candidates: Vec<Candidate> = listing
            .local
            .iter()
            .map(|info| Candidate {
                text: info.id.clone(),
                annotation: Some(describe(info)),
            })
            .collect();
        let mut asking = 0;
        for (host, list) in &listing.hosts {
            match list {
                HostList::Asking => {
                    asking += 1;
                    candidates.push(Candidate::annotated(format!("@{host}"), "asking ..."));
                }
                HostList::Failed(why) => {
                    candidates.push(Candidate::annotated(
                        format!("@{host}"),
                        format!("unreachable: {why}"),
                    ));
                }
                HostList::Listed(sessions) => {
                    for info in sessions {
                        if self.terminal_of_remote_session(host, &info.id).is_some() {
                            continue;
                        }
                        candidates.push(Candidate {
                            text: format!("{}@{host}", info.id),
                            annotation: Some(format!("{host}  {}", describe(info))),
                        });
                    }
                }
            }
        }
        let prompt = if asking > 0 {
            format!("Terminal session (asking {asking} host(s)): ")
        } else {
            "Terminal session: ".to_owned()
        };
        let folded = candidates.iter().map(|c| c.text.to_lowercase()).collect();
        let serial = listing.serial;
        if !self.minibuffer_replace_candidates(serial, prompt, candidates, folded) {
            self.terminals.remote.listing = None;
        }
    }

    /// Stop the program of session `id` on `host`, off the editor's thread.
    pub fn kill_remote_terminal_session(&mut self, host: &str, id: &str) -> Result<(), WireError> {
        let client = self.remote_client(host)?;
        let post = self.remote_post();
        let (host, id) = (host.to_owned(), id.to_owned());
        std::thread::Builder::new()
            .name("edom-remote-kill".into())
            .spawn(move || {
                let said = match client.kill(&id) {
                    Ok(()) => format!("Killed terminal session {id} on {host}"),
                    Err(error) => format!("Cannot kill {id} on {host}: {error}"),
                };
                post(Arrival::Said(said));
            })
            .map_err(|error| terminal_error(format!("Cannot start a thread: {error}")))?;
        Ok(())
    }

    // ----- terminal-remote and terminal-rename ------------------------------------------

    /// `terminal-remote`: ask for a host (those reached before first, then the `Host`
    /// entries of `~/.ssh/config`) and open a new shell there.
    pub(super) fn terminal_remote_prompt(&mut self) -> Result<(), WireError> {
        let mut hosts = self.terminals.remote.history.clone();
        for host in self.ssh_config_hosts() {
            if !hosts.contains(&host) {
                hosts.push(host);
            }
        }
        let candidates = hosts
            .into_iter()
            .map(|host| {
                let note = if self.terminals.remote.history.contains(&host) {
                    "reached before"
                } else {
                    "~/.ssh/config"
                };
                Candidate::annotated(host, note)
            })
            .collect();
        let prompt = Prompt::call("Terminal on host: ", |ed, host| {
            let host = host.trim();
            if host.is_empty() {
                ed.set_message("No host");
                return Ok(AfterPrompt::Done);
            }
            let buffer = ed.open_remote_terminal(host)?;
            ed.terminal_show(buffer)?;
            Ok(AfterPrompt::Done)
        })
        .candidates(candidates)
        .require_match(false)
        .sorted_by_use("terminal-hosts");
        self.prompt(prompt)
    }

    /// Rename terminal `buffer` to `name` (as `*NAME*` unless it has stars), here and,
    /// for a program in a daemon, in the daemon, so that session lists show it.
    pub fn rename_terminal(&mut self, buffer: BufferId, name: &str) -> Result<(), WireError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(terminal_error("A terminal needs a name"));
        }
        let base = if name.starts_with('*') && name.ends_with('*') && name.len() > 1 {
            name.to_owned()
        } else {
            format!("*{name}*")
        };
        let Some(term) = self.terminals.map.get_mut(&buffer) else {
            return Err(terminal_error("The current buffer is not a terminal"));
        };
        term.base.clone_from(&base);
        let title = term.title.clone();
        let serial = term.serial;
        let daemon = term
            .daemon
            .as_ref()
            .filter(|d| !d.id.is_empty())
            .map(|d| (d.client.clone(), d.id.clone(), d.host.clone()));
        self.terminal_set_title(buffer, title);
        self.note_session_change();
        if let Some((client, id, host)) = daemon {
            let meta = meta(serial, &base);
            if let Some(host) = host {
                self.terminals
                    .remote
                    .renaming
                    .insert((host.clone(), id.clone()), meta.clone());
                let post = self.remote_post();
                let _ = std::thread::Builder::new()
                    .name("edom-remote-rename".into())
                    .spawn(move || {
                        if let Err(error) = client.set_meta(&id, &meta) {
                            post(Arrival::NotRenamed {
                                host,
                                id,
                                meta,
                                why: error.to_string(),
                            });
                        }
                    });
            } else if let Err(error) = client.set_meta(&id, &meta) {
                self.set_message(format!("The new name is not kept in edom-ptyd: {error}"));
            }
        }
        Ok(())
    }

    pub(super) fn terminal_rename_prompt(&mut self, buffer: BufferId) -> Result<(), WireError> {
        let Some(term) = self.terminals.map.get(&buffer) else {
            return Err(terminal_error("The current buffer is not a terminal"));
        };
        let current = term.base.trim_matches('*').to_owned();
        let current = if term.base == TERMINAL_BUFFER {
            String::new()
        } else {
            current
        };
        let prompt = Prompt::call("Rename terminal: ", move |ed, name| {
            ed.rename_terminal(buffer, name)?;
            Ok(AfterPrompt::Done)
        })
        .initial_input(current);
        self.prompt(prompt)
    }
}

/// The host names and the `Include`d files of an ssh configuration's text. Patterns
/// (`*`, `?`, `!`) are left out: they name no host to offer.
pub(crate) fn parse_ssh_config(text: &str) -> (Vec<String>, Vec<String>) {
    let mut hosts = Vec::new();
    let mut includes = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        // `Keyword value`, or `Keyword=value`.
        let (keyword, rest) = match line.split_once(|c: char| c.is_whitespace() || c == '=') {
            Some((keyword, rest)) => (keyword, rest.trim_start_matches([' ', '\t', '='])),
            None => continue,
        };
        let words = rest
            .split_whitespace()
            .map(|word| word.trim_matches('"'))
            .filter(|word| !word.is_empty());
        if keyword.eq_ignore_ascii_case("host") {
            hosts.extend(
                words
                    .filter(|word| !word.contains(['*', '?', '!']) && valid_host(word))
                    .map(str::to_owned),
            );
        } else if keyword.eq_ignore_ascii_case("include") {
            includes.extend(words.map(str::to_owned));
        }
    }
    (hosts, includes)
}

/// `*` and `?` in `pattern` against `name`.
fn glob_match(pattern: &str, name: &str) -> bool {
    fn go(p: &[char], n: &[char]) -> bool {
        match (p.first(), n.first()) {
            (None, None) => true,
            (Some('*'), _) => go(&p[1..], n) || (!n.is_empty() && go(p, &n[1..])),
            (Some('?'), Some(_)) => go(&p[1..], &n[1..]),
            (Some(a), Some(b)) if a == b => go(&p[1..], &n[1..]),
            _ => false,
        }
    }
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();
    !name.starts_with('.') && go(&p, &n)
}

/// Whether `id` is a session id as a daemon makes them: 1 to 64 bytes of ASCII hex digits
/// and `-` (R133).
pub(crate) fn is_session_id(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

/// What a daemon, a relay or ssh said, as edom shows it: cleaned as a name is, at most 200
/// characters (R134).
/// Where a `terminal-run` session on a host runs code from, to be resolved there before it
/// is created (R192).
struct CodeDir {
    hub: crate::remote::hub::Hub,
    trust: crate::trust::Trust,
    dir: PathBuf,
}

fn shown_why(why: &str) -> String {
    crate::unicode::shown_name(why, 200)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A session id is hex digits and `-`; what a daemon, relay or ssh says is cleaned
    /// before it is shown.
    // spec: platform/terminals#R133, platform/terminals#R134
    #[test]
    fn session_ids_and_what_a_daemon_says_are_held_to_their_form() {
        assert!(is_session_id("3f2a-01"));
        for bad in ["", "x", "3f2a\n", "../a", &"a".repeat(65), "a\u{202E}b"] {
            assert!(!is_session_id(bad), "{bad:?}");
        }
        assert_eq!(shown_why("refused\u{202E}\nforged"), "refused forged");
        assert!(shown_why(&"x".repeat(500)).chars().count() <= 201);
    }

    // spec: platform/terminals#R100
    #[test]
    fn hosts_and_includes_of_an_ssh_config() {
        let text = "\
# mine
Host devbox  build.example.org
  HostName 10.0.0.2
Host *.internal !secret
host=pi
Include config.d/* ~/other
Match host foo
  User me
";
        let (hosts, includes) = parse_ssh_config(text);
        assert_eq!(hosts, ["devbox", "build.example.org", "pi"]);
        assert_eq!(includes, ["config.d/*", "~/other"]);
    }

    // spec: platform/terminals#R100
    #[test]
    fn globs_match_as_ssh_includes_do() {
        assert!(glob_match("*", "work"));
        assert!(glob_match("*.conf", "a.conf"));
        assert!(!glob_match("*.conf", "a.conf~"));
        assert!(glob_match("h?st", "host"));
        assert!(!glob_match("*", ".hidden"));
    }

    // spec: platform/terminals#R100
    #[test]
    fn a_remote_terminal_is_named_after_its_host() {
        assert_eq!(remote_base("me@devbox"), "*terminal me@devbox*");
        assert_eq!(host_name("me@devbox"), "devbox");
        assert_eq!(host_name("devbox"), "devbox");
    }

    /// An OSC 7 report names the terminal's own host by a DNS name's first label against
    /// a DNS name's, and by an address only whole (R194, D72).
    // spec: platform/remote-files#R194
    #[test]
    fn a_reported_host_is_the_terminals_own_by_name_or_whole_address() {
        let dir = Path::new("/ssh:me@10.0.0.5:/srv");
        let at = |pwd: &str| remote_reported_dir("me@10.0.0.5", dir, pwd);
        assert!(at("file://10.0.0.5/srv/app")
            .is_some_and(|d| d.to_string_lossy().ends_with("10.0.0.5:/srv/app")));
        assert_eq!(at("file://10.0.0.6/srv"), None);
        assert_eq!(at("file://10.9.9.9/srv"), None);
        assert_eq!(at("file://10/srv"), None);
        assert_eq!(at("file://10.example/srv"), None);
        assert!(at("file:///srv").is_some());
        assert!(at("file://localhost/srv").is_some());
        // DNS names: the first labels, whatever the domain.
        let dir = Path::new("/ssh:me@devbox:/srv");
        let at = |pwd: &str| remote_reported_dir("me@devbox", dir, pwd);
        assert!(at("file://devbox.corp.example/srv").is_some());
        assert!(at("file://DEVBOX/srv").is_some());
        assert_eq!(at("file://other/srv"), None);
        // IPv6 addresses whole, with or without brackets.
        assert!(same_host("[fe80::1]", "fe80::1"));
        assert!(!same_host("fe80::1", "fe80::2"));
        assert!(!same_host("10.0.0.5", "10"));
        assert!(same_host("web.a.example", "web"));
    }
}
