//! Remote files, à la TRAMP (spec/platform/remote-files.md, decision 0167,
//! docs/design/remote-files.md): files on another machine named
//! `/ssh:USER@HOST#PORT:/path`, reached over the one `ssh HOST edom-ptyd --mux` per host
//! that remote terminals use too, through the agent's `files` service on the host.
//!
//! - [`name`]: the names ([`FileName`], [`RemoteName`]) and how a typed name is read.
//! - [`hub`]: the connections, one per identity, their states and their caches.
//! - `visit`: remote buffers: visiting, reading, saving, reverting, auto-save, watches.
//! - `dir`: remote directory listings for dired and file-name completion.
//! - `askpass`: ssh's questions, asked of the owner only for his own commands.
//! - `ops`: small file operations on a host for packages (a patch, a rebase list, `HEAD`).
//! - `exec`: programs on hosts, the process choke point's runner for a remote directory
//!   (phase 2, decision 0170), and the project roots the agent finds there.
//!
//! Nothing that talks to a host runs on the editor's thread (R124): threads do it and hand
//! closures back, which [`Editor::remote_poll`] runs.

pub mod name;

pub(crate) mod askpass;
pub(crate) mod dir;
pub(crate) mod exec;
pub(crate) mod hub;
pub(crate) mod ops;
pub(crate) mod visit;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_protocol::{BufferId, Effect, Value, WireError};

pub use hub::{ConnectSpec, ConnectionState, Opened, ResolveFn, TransportFn};
pub use name::{
    file_local_name, file_remote_p, printed_path, FileName, Hop, HopIdentity, Identity, LocalName,
    NameError, RemoteName, HOPS_MAX,
};
pub use ops::RemoteOpThen;
pub use visit::RemoteBufferState;

use crate::command::Command;
use crate::editor::Editor;
use crate::here;
use crate::minibuffer::{AfterPrompt, Candidate, Prompt};
use crate::package::SettingKind;

pub const TRAMP_DEFAULT_METHOD: &str = "tramp-default-method";
pub const TRAMP_DEFAULT_USER: &str = "tramp-default-user";
pub const REMOTE_FILE_NAME_INHIBIT_CACHE: &str = "remote-file-name-inhibit-cache";
pub const AUTO_REVERT_REMOTE_FILES: &str = "auto-revert-remote-files";
pub const TRAMP_CONNECTION_TIMEOUT: &str = "tramp-connection-timeout";
pub const TRAMP_USE_SSH_CONTROLMASTER_OPTIONS: &str = "tramp-use-ssh-controlmaster-options";
pub const TRAMP_REMOTE_PATH: &str = "tramp-remote-path";
/// The hook run after a connection is cleaned up, with its canonical prefix.
pub const TRAMP_CLEANUP_CONNECTION_HOOK: &str = "tramp-cleanup-connection-hook";
/// The buffer `list-remote-connections` shows.
pub const REMOTE_CONNECTIONS_BUFFER: &str = "*remote connections*";
/// How often connections are looked at to close those nothing uses (R26).
const IDLE_CHECK: Duration = Duration::from_secs(30);

/// The editor's side of remote files.
#[derive(Default)]
pub(crate) struct RemoteState {
    pub(crate) hub: hub::Hub,
    /// The remote buffers, by buffer.
    pub(crate) visits: HashMap<BufferId, visit::RemoteVisit>,
    /// Remote directory buffers (dired over the files service).
    pub(crate) dirs: HashMap<BufferId, dir::RemoteDir>,
    /// Listings for file-name prompts.
    pub(crate) listings: dir::Listings,
    /// ssh's questions waiting to be asked.
    pub(crate) questions: askpass::Questions,
    /// Project roots found on hosts this run (R86), by canonical directory and the
    /// markers looked for ([`root_key`]).
    pub(crate) roots: HashMap<String, Option<RemoteName>>,
    /// What waits for a root being looked for, by the same key (R125): one lookup each.
    pub(crate) root_waiters: HashMap<String, Vec<RootThen>>,
    /// Bumped by every request whose answer must be the latest of its buffer.
    pub(crate) next_token: u64,
    pub(crate) last_idle_check: Option<Instant>,
    /// Hosts reached by files this run, for completion and the session's hosts.
    pub(crate) hosts: Vec<String>,
    /// Recovered text waiting for its buffer's text to come (R74), by buffer.
    pub(crate) recover: HashMap<BufferId, String>,
    /// Buffers whose look for a watch event is in flight, and whether events came since
    /// (R136).
    pub(crate) looks: HashMap<BufferId, bool>,
    /// Connections whose watch events were dropped, and when the second they were dropped
    /// in ends: their watches are looked at then (R187).
    pub(crate) dropped_due: HashMap<Identity, Instant>,
    /// Buffers whose watch overflowed, and when each is looked at next: every
    /// `auto-revert-interval`, at least 5 s (R80, R187).
    pub(crate) overflowed: HashMap<BufferId, Instant>,
}

impl Editor {
    // ----- the hub ---------------------------------------------------------------------

    /// Bring the hub's configuration up to date with the settings and the editor's
    /// programs: cheap, done before each request is handed to a thread.
    pub(crate) fn remote_configure(&self) {
        let processes = self.broker.processes().clone();
        let home = self.broker.files().home_dir();
        let default_user = match self.setting_value(TRAMP_DEFAULT_USER) {
            Some(Value::Str(user)) if !user.is_empty() => Some(user),
            _ => None,
        };
        let timeout = match self.setting_value(TRAMP_CONNECTION_TIMEOUT) {
            Some(Value::Int(n)) if n > 0 => Duration::from_secs(n as u64),
            _ => Duration::from_secs(60),
        };
        let controlmaster = self.setting_bool(TRAMP_USE_SSH_CONTROLMASTER_OPTIONS);
        let remote_path = match self.setting_value(TRAMP_REMOTE_PATH) {
            Some(Value::List(items)) => items
                .into_iter()
                .filter_map(|item| match item {
                    Value::Str(text) => Some(text),
                    _ => None,
                })
                .collect(),
            _ => vec![exec::TRAMP_DEFAULT_REMOTE_PATH.to_owned()],
        };
        let control_dir = self.user_data_dir().map(|d| d.join("ssh-control"));
        let ssh = self.terminals_remote_ssh();
        let command = self.terminal_remote_command().to_owned();
        // ssh is the remote feature's own program, by the path set (R13, P-16).
        self.grants()
            .allow_core_path(hub::REMOTE_PRINCIPAL, &ssh.to_string_lossy());
        self.grants()
            .allow_core(hub::REMOTE_PRINCIPAL, &ssh.to_string_lossy());
        // The helper beside edom's executable, looked for once.
        let askpass = self.remote.hub.config().askpass.is_none().then(|| {
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(|dir| dir.join("edom-askpass")))
                .filter(|p| p.is_file())
        });
        self.remote.hub.set_config(|config| {
            config.processes = Some(processes);
            config.home = home;
            config.default_user = default_user;
            config.timeout = timeout;
            config.controlmaster = controlmaster;
            config.remote_path = remote_path;
            config.control_dir = control_dir;
            config.ssh = ssh;
            config.command = command;
            if let Some(found) = askpass {
                config.askpass = found;
            }
        });
    }

    /// Reach hosts through `transport` instead of ssh: tests' in-process hosts. `None`
    /// goes back to ssh.
    pub fn set_remote_transport(&mut self, transport: Option<TransportFn>) {
        self.remote.hub.drop_all();
        self.remote
            .hub
            .set_config(|config| config.transport = transport);
    }

    /// Answer `ssh -G` with `resolve` (tests).
    pub fn set_remote_resolver(&mut self, resolve: Option<ResolveFn>) {
        self.remote
            .hub
            .set_config(|config| config.resolver = resolve);
    }

    /// The askpass helper given to ssh for the owner's connects (tests point it at theirs).
    pub fn set_remote_askpass(&mut self, helper: Option<PathBuf>) {
        self.remote.hub.set_config(|config| config.askpass = helper);
    }

    /// Every connection and its state, by identity.
    pub fn remote_connections(&self) -> Vec<(Identity, ConnectionState)> {
        self.remote
            .hub
            .all()
            .into_iter()
            .map(|c| (c.identity.clone(), c.state()))
            .collect()
    }

    /// The state of the connection of `name`'s host, if there is one yet.
    pub fn remote_connection_state(&self, name: &RemoteName) -> Option<ConnectionState> {
        let identity = self.remote.hub.identity_known(&name.hops)?;
        self.remote.hub.existing(&identity).map(|c| c.state())
    }

    // ----- names -----------------------------------------------------------------------

    /// `tramp-default-method`: what `-` means (R2).
    pub fn tramp_default_method(&self) -> String {
        match self.setting_value(TRAMP_DEFAULT_METHOD) {
            Some(Value::Str(m)) if !m.is_empty() => m,
            _ => name::SSH.to_owned(),
        }
    }

    /// The remote name `path`'s text is, when it is one: what local file code must hand to
    /// the remote side instead of taking as a path (R8). A text that looks remote and is
    /// not a remote name edom takes is refused with why (R3).
    pub(crate) fn remote_target(&self, path: &Path) -> Result<Option<RemoteName>, WireError> {
        let Some(text) = path.to_str() else {
            return Ok(None);
        };
        if !FileName::looks_remote(text) {
            return Ok(None);
        }
        match self.parse_file_name(text)? {
            FileName::Remote(name) => Ok(Some(name)),
            FileName::Local(_) => Ok(None),
        }
    }

    /// Parse a file name where it enters edom (R8).
    pub fn parse_file_name(&self, text: &str) -> Result<FileName, WireError> {
        FileName::parse_with(text, &self.tramp_default_method())
            .map_err(|e| WireError::new(crate::FILE_ERROR, e.message))
    }

    /// What a string typed at a file prompt names (R5), relative to `dir`.
    pub fn expand_file_name(&self, input: &str, dir: &FileName) -> Result<FileName, WireError> {
        let home = self.broker.files().home_dir();
        name::expand(input, dir, home.as_deref(), &self.tramp_default_method())
            .map_err(|e| WireError::new(crate::FILE_ERROR, e.message))
    }

    /// The file `buffer` visits, as a [`FileName`]: local or remote (§3.5).
    pub fn buffer_file_name(&self, buffer: BufferId) -> Option<FileName> {
        if let Some(visit) = self.remote.visits.get(&buffer) {
            return Some(FileName::Remote(visit.name().clone()));
        }
        self.buffer_file(buffer)
            .map(|path| FileName::Local(path.to_path_buf()))
    }

    /// The default directory of `buffer` as a [`FileName`]: for a remote buffer the remote
    /// directory of its file, or the directory a remote dired buffer shows (R59).
    pub fn default_directory_name(&self, buffer: BufferId) -> FileName {
        if let Some(visit) = self.remote.visits.get(&buffer) {
            if let Some(dir) = visit.name().parent() {
                return FileName::Remote(dir);
            }
        }
        if let Some(dir) = self.remote.dirs.get(&buffer) {
            return FileName::Remote(dir.name.clone());
        }
        // A directory a feature keeps as a remote name's text (a version control view of a
        // repository on a host, a terminal of a host's): that host's (R59, R92). Nothing
        // else whose text looks remote names a host (R161): the working directory here,
        // a directory shown, `:cd`'s.
        let kept = self.buffer_file(buffer).is_none()
            && self.directory_shown(buffer).is_none()
            && !self.evil.ex.dirs.contains_key(&buffer);
        if kept {
            let feature = self
                .terminal_directory(buffer)
                .or_else(|| self.packages_default_directory(buffer));
            if let Some(dir) = feature.filter(|dir| path_looks_remote(dir)) {
                if let Some(Ok(FileName::Remote(name))) = dir.to_str().map(FileName::parse) {
                    return FileName::Remote(name);
                }
            }
        }
        FileName::Local(self.default_directory(buffer))
    }

    /// The directory a program started for `buffer` runs in, as the process choke point
    /// takes it: a local path, or the remote directory's canonical name as text, which
    /// makes it run on that host (R87, R96).
    pub fn process_directory(&self, buffer: BufferId) -> PathBuf {
        let dir = self.default_directory_name(buffer);
        if dir.is_remote() {
            // What a program on the host is started with comes from the settings now.
            self.remote_configure();
        }
        exec::process_dir(&dir)
    }

    // ----- project roots on hosts --------------------------------------------------------

    /// The root of `dir` for `markers` if it was found on its host already this run (R86):
    /// `Some(None)` when there is none.
    pub fn remote_root_known(
        &self,
        dir: &RemoteName,
        markers: &[&str],
    ) -> Option<Option<RemoteName>> {
        self.remote.roots.get(&root_key(dir, markers)).cloned()
    }

    /// The project of a remote directory as the pickers and the project commands take it:
    /// the nearest with `.jj` or `.git`, else with a project marker, as found on the host;
    /// the directory itself until the host has said (R86).
    pub fn remote_project_of(&self, dir: &RemoteName) -> RemoteName {
        let vcs = self.remote_root_known(dir, VC_MARKERS).flatten();
        let other = || {
            self.remote_root_known(dir, &crate::pickers::PROJECT_MARKERS[..])
                .flatten()
        };
        vcs.or_else(other).unwrap_or_else(|| dir.clone())
    }

    /// Ask `dir`'s host for the nearest directory at or above it holding one of
    /// `markers` (`ProjectRoot`, R44, R86), off the editor's thread, and call `then` with
    /// it in the poll; at once when it is known. One lookup per directory and markers runs
    /// at a time; at most [`ROOT_LOOKUPS_MAX`] at once (R136).
    pub fn remote_find_root(&mut self, dir: &RemoteName, markers: &[&str], then: RootThen) {
        self.remote_find_root_with(dir, markers, true, then)
    }

    /// [`Editor::remote_find_root`]; with `connect` false only on a connection that is
    /// ready: a look edom makes by itself (after a read) never makes one, so a cleanup is
    /// not undone by it (R27).
    fn remote_find_root_with(
        &mut self,
        dir: &RemoteName,
        markers: &[&str],
        connect: bool,
        then: RootThen,
    ) {
        let key = root_key(dir, markers);
        if let Some(found) = self.remote.roots.get(&key).cloned() {
            then(self, Ok(found));
            return;
        }
        if let Some(waiting) = self.remote.root_waiters.get_mut(&key) {
            waiting.push(then);
            return;
        }
        if self.remote.root_waiters.len() >= ROOT_LOOKUPS_MAX {
            then(
                self,
                Err(format!(
                    "{} project roots are being looked for already",
                    ROOT_LOOKUPS_MAX
                )),
            );
            return;
        }
        let Some(local) = dir
            .absolute()
            .map(Path::to_path_buf)
            .filter(|_| dir.is_canonical())
        else {
            then(
                self,
                Err(format!("{} is not known yet", self.shown_remote_name(dir))),
            );
            return;
        };
        self.remote.root_waiters.insert(key.clone(), vec![then]);
        self.remote_configure();
        let hub = self.remote.hub.clone();
        let name = dir.clone();
        let wanted: Vec<String> = markers.iter().map(|m| (*m).to_owned()).collect();
        let started = hub::spawn("root", {
            let hub = hub.clone();
            move || {
                let identity = hub.identity(&name.hops);
                let found = match hub.connection(&identity, &name.hops) {
                    None => Err(
                        "Too many hosts are connected (M-x tramp-cleanup-connection)".to_owned(),
                    ),
                    Some(conn) => match if connect {
                        conn.files(false)
                    } else {
                        conn.files_ready().ok_or_else(|| hub::NoFiles {
                            why: format!("{} is not connected", identity.host()),
                        })
                    } {
                        Err(no) => Err(no.why),
                        Ok(files) => {
                            let path = local.as_os_str().as_encoded_bytes().to_vec();
                            let markers: Vec<&str> = wanted.iter().map(String::as_str).collect();
                            match files.project_root(&path, &markers) {
                                // Taken only as a path on the same host, at or above the
                                // one asked (R119); it trusts nothing (R114).
                                Ok(Some(root)) => Ok(Some(name.with_local(PathBuf::from(
                                    String::from_utf8_lossy(&root).into_owned(),
                                )))),
                                Ok(None) => Ok(None),
                                Err(error) => Err(error.to_string()),
                            }
                        }
                    },
                };
                hub.post(Box::new(move |ed: &mut Editor| {
                    ed.remote_root_arrived(&key, &wanted, found);
                }));
            }
        });
        if !started {
            let key = root_key(dir, markers);
            let wanted: Vec<String> = markers.iter().map(|m| (*m).to_owned()).collect();
            self.remote_root_arrived(&key, &wanted, Err("no thread to ask".to_owned()));
        }
    }

    fn remote_root_arrived(
        &mut self,
        key: &str,
        markers: &[String],
        found: Result<Option<RemoteName>, String>,
    ) {
        let waiting = self.remote.root_waiters.remove(key).unwrap_or_default();
        if let Ok(found) = &found {
            self.remote.roots.insert(key.to_owned(), found.clone());
            // The root is its own root for the same markers.
            if let Some(root) = found {
                let markers: Vec<&str> = markers.iter().map(String::as_str).collect();
                self.remote
                    .roots
                    .insert(root_key(root, &markers), Some(root.clone()));
            }
        }
        for then in waiting {
            then(self, found.clone());
        }
    }

    /// Look for the roots of a remote file's directory (version control's and the
    /// project's) once its text came, so that the pickers, the mode line and version
    /// control find them without waiting (R86, R94).
    pub(crate) fn remote_look_for_roots(&mut self, dir: &RemoteName) {
        for markers in [
            VC_MARKERS,
            &[".git"][..],
            &[".jj"][..],
            &crate::pickers::PROJECT_MARKERS[..],
        ] {
            if self.remote_root_known(dir, markers).is_none() {
                self.remote_find_root_with(dir, markers, false, Box::new(|_, _| {}));
            }
        }
    }

    /// The directory here that `command` works in from `buffer`: refused in a remote
    /// buffer, whose directory is on its host, until programs on hosts are built (R163).
    /// Never the editor's working directory or the home here in its place.
    pub(crate) fn directory_here(
        &self,
        buffer: BufferId,
        command: &str,
    ) -> Result<PathBuf, WireError> {
        if let FileName::Remote(dir) = self.default_directory_name(buffer) {
            return Err(self.not_here_error(buffer, &dir, command));
        }
        Ok(self.default_directory(buffer))
    }

    /// R163's refusal of `command` in `buffer`, whose directory `dir` is on a host.
    pub(crate) fn not_here_error(
        &self,
        buffer: BufferId,
        dir: &RemoteName,
        command: &str,
    ) -> WireError {
        let name = crate::unicode::shown_name(self.buffer_name(buffer).unwrap_or(""), 200);
        let host = crate::unicode::shown_name(dir.host(), 200);
        WireError::new(
            crate::FILE_ERROR,
            format!(
                "{name} is on {host}: {command} works on this machine's files (programs on \
                 hosts come in a later edom)"
            ),
        )
    }

    /// Refuse `command` in `buffer` when it is a remote buffer (R163).
    pub(crate) fn refuse_in_remote_buffer(
        &self,
        buffer: BufferId,
        command: &str,
    ) -> Result<(), WireError> {
        self.directory_here(buffer, command).map(|_| ())
    }

    /// Whether `buffer` is a remote buffer (a file or a directory on a host).
    pub fn is_remote_buffer(&self, buffer: BufferId) -> bool {
        self.remote.visits.contains_key(&buffer) || self.remote.dirs.contains_key(&buffer)
    }

    /// A remote name as the owner is shown it (R11).
    pub fn shown_remote_name(&self, name: &RemoteName) -> String {
        let hub = &self.remote.hub;
        let home = name
            .identity()
            .or_else(|| hub.identity_known(&name.hops))
            .and_then(|id| hub.existing(&id))
            .and_then(|c| c.welcome())
            .map(|w| PathBuf::from(String::from_utf8_lossy(&w.home).into_owned()));
        name.shown_with(
            |hop| {
                // What ssh -G would choose: the user it said, unless the hop wrote another.
                let bare = Hop {
                    user: None,
                    ..hop.clone()
                };
                hub.known(&bare).map(|id| id.user)
            },
            home.as_deref(),
        )
    }

    /// The host part of a remote name as the mode line shows it: `@devbox`.
    pub(crate) fn shown_host(&self, name: &RemoteName) -> String {
        crate::unicode::shown_name(name.host(), 200)
    }

    // ----- the poll --------------------------------------------------------------------

    /// Run what the remote threads handed over, ask ssh's next question, read the remote
    /// buffers first shown, and close connections nothing uses (R26). From
    /// [`Editor::poll_background`].
    pub(crate) fn remote_files_poll(&mut self) -> bool {
        let applies = self.remote.hub.take();
        let mut changed = !applies.is_empty();
        for apply in applies {
            apply(self);
        }
        changed |= self.remote_read_shown();
        if !self.remote.questions.waiting.is_empty() {
            self.remote_ask_next();
            changed |= self.minibuffer().is_some();
        }
        changed |= self.remote_overflow_poll();
        let due = self
            .remote
            .last_idle_check
            .is_none_or(|at| at.elapsed() >= IDLE_CHECK);
        if due {
            self.remote.last_idle_check = Some(Instant::now());
            self.remote_close_idle();
        }
        changed
    }

    /// The watch events of `identity`'s connection were dropped in a second that ends
    /// at `due` (R187).
    pub(crate) fn remote_dropped_due(&mut self, identity: Identity, due: Instant) {
        self.remote.dropped_due.insert(identity, due);
    }

    /// When the next look for dropped or overflowed watches is due, for the front end to
    /// wake then (R187).
    pub(crate) fn remote_next_due(&self) -> Option<Instant> {
        let dropped = self.remote.dropped_due.values().min().copied();
        let overflowed = self.remote.overflowed.values().min().copied();
        dropped.into_iter().chain(overflowed).min()
    }

    /// Look at what is due: the watches whose events were dropped, once their second has
    /// ended, as overflowed; then the overflowed buffers every interval (R80, R187).
    fn remote_overflow_poll(&mut self) -> bool {
        let now = Instant::now();
        let due: Vec<Identity> = self
            .remote
            .dropped_due
            .iter()
            .filter(|(_, at)| **at <= now)
            .map(|(id, _)| id.clone())
            .collect();
        let mut looked = false;
        for identity in due {
            let Some(conn) = self.remote.hub.existing(&identity) else {
                self.remote.dropped_due.remove(&identity);
                continue;
            };
            match conn.take_dropped() {
                Some(targets) => {
                    self.remote.dropped_due.remove(&identity);
                    for target in targets {
                        looked = true;
                        self.remote_watch_event(
                            &identity,
                            &target,
                            edom_terminal::ptyd::files::WatchEvent::Overflow,
                        );
                    }
                }
                // A new second began meanwhile: its end is the one to wait for.
                None => {
                    self.remote
                        .dropped_due
                        .insert(identity, now + Duration::from_millis(100));
                }
            }
        }
        self.remote
            .overflowed
            .retain(|buffer, _| self.remote.visits.contains_key(buffer));
        let polls: Vec<BufferId> = self
            .remote
            .overflowed
            .iter()
            .filter(|(_, at)| **at <= now)
            .map(|(b, _)| *b)
            .collect();
        let every = self.auto_revert_interval().max(Duration::from_secs(5));
        for buffer in polls {
            self.remote.overflowed.insert(buffer, now + every);
            self.remote_look_for_watch(buffer);
            looked = true;
        }
        looked
    }

    /// Close the connections that carry no remote buffer, program, watch, terminal or
    /// request and have not been used for [`hub::IDLE_CLOSE`] (R26).
    fn remote_close_idle(&mut self) {
        for conn in self.remote.hub.all() {
            if !conn.holds_transport() || conn.idle_for() < hub::IDLE_CLOSE {
                continue;
            }
            let used = self.remote_buffers_of(&conn.identity).next().is_some()
                || conn.other_channels() > 0
                || conn.watch_count() > 0;
            if !used {
                if let Some(since) = Instant::now().checked_sub(hub::IDLE_CLOSE) {
                    conn.close_unused(since, "closed: nothing used it");
                }
            }
        }
    }

    /// Close the connection of `hops` once its terminals have let go (at most 5 s) if no
    /// remote buffer, watch or terminal uses it then: the last terminal of a host that
    /// visits no file there ends its ssh, as terminals R99 says.
    pub(crate) fn remote_close_when_unused(&self, hops: &[Hop]) {
        let Some(identity) = self.remote.hub.identity_known(hops) else {
            return;
        };
        let Some(conn) = self.remote.hub.existing(&identity) else {
            return;
        };
        let hub = self.remote.hub.clone();
        let since = Instant::now();
        hub::spawn("unused", move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            while conn.other_channels() > 0 && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            hub.post(Box::new(move |ed: &mut Editor| {
                let used = ed.remote_buffers_of(&conn.identity).next().is_some()
                    || conn.other_channels() > 0
                    || conn.watch_count() > 0;
                if !used {
                    conn.close_unused(since, "closed: nothing used it");
                }
            }));
        });
    }

    /// The remote buffers (files and directories) on `identity`.
    pub(crate) fn remote_buffers_of<'a>(
        &'a self,
        identity: &'a Identity,
    ) -> impl Iterator<Item = BufferId> + 'a {
        let files = self
            .remote
            .visits
            .iter()
            .filter(move |(_, v)| v.identity.as_ref() == Some(identity))
            .map(|(b, _)| *b);
        let dirs = self
            .remote
            .dirs
            .iter()
            .filter(move |(_, d)| d.identity.as_ref() == Some(identity))
            .map(|(b, _)| *b);
        files.chain(dirs)
    }

    /// A message from a thread, said as the editor says messages.
    pub(crate) fn remote_note(&mut self, message: String) {
        self.set_message(message);
    }

    /// A connection's state changed: the poll that ran this says something changed, so
    /// what shows it (the mode line) is drawn again.
    pub(crate) fn remote_state_changed(&mut self, _identity: &Identity) {}

    /// A connection became ready (again): watches are set again, every remote buffer of
    /// the host is looked at as the watcher would, and saves not confirmed are settled
    /// (R23).
    pub(crate) fn remote_connected(&mut self, identity: &Identity) {
        let host = identity.host().to_owned();
        if !self.remote.hosts.contains(&host) {
            self.remote.hosts.insert(0, host);
        }
        let buffers: Vec<BufferId> = self.remote_buffers_of(identity).collect();
        for buffer in buffers {
            self.remote_after_reconnect(buffer);
        }
    }

    /// The connection of `identity` was lost (R25): saves in flight are not confirmed,
    /// reads fail, and the mode line says so.
    /// A files channel of `identity` was opened again on its live transport (R135): its
    /// buffers' watches are set again and their files looked at, as after a reconnect.
    pub(crate) fn remote_files_reopened(&mut self, identity: &Identity) {
        let buffers: Vec<BufferId> = self.remote_buffers_of(identity).collect();
        for buffer in buffers {
            self.remote_after_reconnect(buffer);
        }
    }

    /// The files channel of `identity` ended on a live transport while it had watches:
    /// it is opened again on a thread, whether or not a request comes (R188).
    pub(crate) fn remote_files_reopen(&mut self, identity: &Identity) {
        if let Some(conn) = self.remote.hub.existing(identity) {
            hub::spawn("files-reopen", move || conn.reopen_files());
        }
    }

    pub(crate) fn remote_connection_lost(&mut self, identity: &Identity, why: &str) {
        let buffers: Vec<BufferId> = self.remote_buffers_of(identity).collect();
        for buffer in buffers {
            self.remote_buffer_lost(buffer, why);
        }
    }

    // ----- cleanup ---------------------------------------------------------------------

    /// The programs cleaning up `identity`'s connection ends (R184, R193): its exec
    /// channels'. A `terminal-run` session lives in the host's terminal daemon, which
    /// outlives the connection: it goes on, and is named after the cleanup instead.
    fn remote_programs(&self, identity: &Identity) -> Vec<String> {
        self.remote
            .hub
            .existing(identity)
            .map(|conn| conn.exec_programs())
            .unwrap_or_default()
    }

    /// R184's question about `programs` run for edom on `hosts`, or `None` when none runs.
    fn cleanup_question(hosts: &[String], programs: &[String]) -> Option<String> {
        if programs.is_empty() {
            return None;
        }
        let mut names: Vec<String> = Vec::new();
        for program in programs {
            let base = program.rsplit('/').next().unwrap_or(program);
            let name = crate::unicode::shown_name(base, 40);
            if !names.contains(&name) {
                names.push(name);
            }
        }
        let shown = match names.len() {
            0..=3 => names.join(", "),
            _ => format!("{}, ...", names[..3].join(", ")),
        };
        let hosts: Vec<String> = hosts
            .iter()
            .map(|h| crate::unicode::shown_name(h, 200))
            .collect();
        let (who, verb) = match hosts.len() {
            1 => (hosts[0].clone(), "runs"),
            _ => (hosts.join(" and "), "run"),
        };
        let n = programs.len();
        let noun = if n == 1 { "program" } else { "programs" };
        Some(format!(
            "{who} {verb} {n} {noun} for edom ({shown}); end them?"
        ))
    }

    /// `tramp-cleanup-connection` of `identity` (R27, R184): asks first when it runs
    /// programs for edom, and when a save to it is not confirmed.
    pub fn tramp_cleanup_connection(&mut self, identity: &Identity) -> Result<(), WireError> {
        let programs = self.remote_programs(identity);
        let host = identity.host().to_owned();
        if let Some(question) = Self::cleanup_question(&[host], &programs) {
            let identity = identity.clone();
            return self.confirm(&question, move |ed| {
                ed.remote_cleanup_saves(&identity)?;
                Ok(AfterPrompt::Done)
            });
        }
        self.remote_cleanup_saves(identity)
    }

    /// The rest of `tramp-cleanup-connection`: asks when a save is not confirmed (R27).
    fn remote_cleanup_saves(&mut self, identity: &Identity) -> Result<(), WireError> {
        let unconfirmed: Vec<String> = self
            .remote
            .visits
            .iter()
            .filter(|(_, v)| {
                v.identity.as_ref() == Some(identity)
                    && v.state == RemoteBufferState::SaveUnconfirmed
            })
            .filter_map(|(b, _)| self.buffer_name(*b).map(str::to_owned))
            .collect();
        if let Some(name) = unconfirmed.first() {
            let host = crate::unicode::shown_name(identity.host(), 200);
            let identity = identity.clone();
            return self.confirm(
                &format!("{host} has a save not confirmed ({name}); clean up anyway?"),
                move |ed| {
                    ed.remote_cleanup_now(&identity);
                    Ok(AfterPrompt::Done)
                },
            );
        }
        self.remote_cleanup_now(identity);
        Ok(())
    }

    fn remote_cleanup_now(&mut self, identity: &Identity) {
        let host = crate::unicode::shown_name(identity.host(), 200);
        if let Some(conn) = self.remote.hub.existing(identity) {
            let hops: Vec<Hop> = conn_hops(identity);
            self.remote.hub.forget_resolved(&hops);
            // Ending it waits for nothing: ssh's input ends and the kill is sent; reaping
            // ssh is the mux's close thread's.
            conn.close("cleaned up");
        }
        self.remote
            .roots
            .retain(|dir, _| !dir.starts_with(&identity.prefix()));
        self.remote
            .root_waiters
            .retain(|dir, _| !dir.starts_with(&identity.prefix()));
        self.remote.listings.forget_identity(identity);
        for visit in self.remote.visits.values_mut() {
            if visit.identity.as_ref() == Some(identity) {
                visit.watch = None;
            }
        }
        // What goes on in the host's terminal daemon is said (R193).
        let going_on = self.terminal_runs_on(identity);
        if going_on.is_empty() {
            self.set_message(format!("Cleaned up {host}"));
        } else {
            let mut names: Vec<String> = Vec::new();
            for line in &going_on {
                let name = crate::unicode::shown_name(line, 40);
                if !names.contains(&name) {
                    names.push(name);
                }
            }
            let shown = match names.len() {
                0..=3 => names.join(", "),
                _ => format!("{}, ...", names[..3].join(", ")),
            };
            let (n, noun) = match going_on.len() {
                1 => (1, "terminal goes"),
                n => (n, "terminals go"),
            };
            self.set_message(format!("Cleaned up {host}; {n} {noun} on there ({shown})"));
        }
        let prefix = identity.prefix();
        self.run_hook::<crate::package::event::TrampCleanupConnection>(
            vec![Value::Str(prefix.clone())],
            |ed, f| f(ed, &prefix),
        );
    }

    /// The connections cleanup offers: those connected, lost or failed, by shown prefix.
    fn cleanup_candidates(&self) -> Vec<(String, Identity)> {
        self.remote
            .hub
            .all()
            .into_iter()
            .filter(|c| c.state() != ConnectionState::Idle)
            .map(|c| (c.identity.prefix(), c.identity.clone()))
            .collect()
    }

    /// Show `*remote connections*`: each connection's prefix, state, versions, and what
    /// uses it.
    pub fn list_remote_connections(&mut self) -> Result<BufferId, WireError> {
        let mut text = String::from("Remote connections\n\n");
        let conns = self.remote.hub.all();
        if conns.is_empty() {
            text.push_str("  None.\n");
        }
        for conn in conns {
            let state = conn.state();
            let (mux, files) = match &state {
                ConnectionState::Ready { mux, files } => (mux.to_string(), files.to_string()),
                _ => ("-".to_owned(), "-".to_owned()),
            };
            let why = match &state {
                ConnectionState::NoAgent(why)
                | ConnectionState::Lost(why)
                | ConnectionState::Failed(why) => {
                    format!(" ({})", crate::unicode::shown_name(why, 200))
                }
                _ => String::new(),
            };
            let buffers: Vec<String> = self
                .remote_buffers_of(&conn.identity)
                .filter_map(|b| self.buffer_name(b).map(str::to_owned))
                .collect();
            text.push_str(&format!(
                "  {}  {}{why}\n    mux {mux}, files {files}; buffers: {}; terminals: {}; programs: {}; watches: {}\n",
                crate::unicode::shown_name(&conn.identity.prefix(), 200),
                state.word(),
                if buffers.is_empty() {
                    "none".to_owned()
                } else {
                    buffers.join(", ")
                },
                conn.other_channels().saturating_sub(conn.exec_count()),
                conn.exec_count(),
                conn.watch_count(),
            ));
        }
        let buffer = match self.find_buffer(REMOTE_CONNECTIONS_BUFFER) {
            Some(buffer) => buffer,
            None => self.create_text_node(self.workspace, REMOTE_CONNECTIONS_BUFFER, "")?,
        };
        if let Some(leaf) = self.buffer_raw_mut(buffer) {
            leaf.replace_all(&text);
        }
        self.note_buffer_text(buffer);
        self.forget_buffer_undo(buffer);
        self.set_buffer_read_only(buffer, true)?;
        self.switch_to_buffer(buffer)?;
        Ok(buffer)
    }
}

/// The hops an identity was reached by, for forgetting what `ssh -G` said of them.
fn conn_hops(identity: &Identity) -> Vec<Hop> {
    identity
        .hops
        .iter()
        .map(|id| Hop {
            method: name::SSH.to_owned(),
            user: None,
            host: id.host.clone(),
            port: None,
        })
        .collect()
}

pub(crate) fn install(ed: &mut Editor) {
    use Effect::{External, Local};
    // Programs whose directory is on a host run there (R87).
    let runner: Arc<dyn crate::process::ProcessRunner> = Arc::new(exec::RemoteRunner::new(
        &ed.remote.hub,
        ed.broker.processes().trust().clone(),
    ));
    ed.broker.set_remote_runner(Some(runner));
    let setting = |name: &'static str, kind: SettingKind, default: Value, doc: &'static str| {
        crate::settings::spec(name, kind, default, doc).owner_only()
    };
    static SECONDS_OR_FLAG: [SettingKind; 2] = [SettingKind::Int, SettingKind::Bool];
    ed.define_core_setting(
        setting(
            TRAMP_DEFAULT_METHOD,
            SettingKind::Str,
            Value::Str("ssh".into()),
            "The method of a `-` hop in a remote file name (/-:HOST:/path). ssh, scp, sftp, \
             rsync and sshx all mean ssh in edom (spec/platform/remote-files.md#R2).",
        ),
        None,
    );
    ed.define_core_setting(
        setting(
            TRAMP_DEFAULT_USER,
            SettingKind::Str,
            Value::Str(String::new()),
            "The user of a hop without one, before what ssh -G says; empty: ssh's (R9).",
        ),
        None,
    );
    ed.define_core_setting(
        setting(
            REMOTE_FILE_NAME_INHIBIT_CACHE,
            SettingKind::Or(&SECONDS_OR_FLAG),
            Value::Int(10),
            "How many seconds a remote file's cached metadata is used (completion, dired's \
             marks): t never, nil until edom changes the file or its host says it changed \
             (R77).",
        ),
        None,
    );
    ed.define_core_setting(
        setting(
            AUTO_REVERT_REMOTE_FILES,
            SettingKind::Bool,
            Value::Bool(true),
            "When #t (the default), remote buffers are reverted when their files change: \
             the agent on the host watches them, so nothing goes over the network while they \
             do not change (R79).",
        ),
        None,
    );
    ed.define_core_setting(
        setting(
            TRAMP_CONNECTION_TIMEOUT,
            SettingKind::Int,
            Value::Int(60),
            "The longest a connection to a host may take, in seconds, not counting the time \
             one of ssh's questions is open (R14).",
        ),
        None,
    );
    ed.define_core_setting(
        setting(
            TRAMP_USE_SSH_CONTROLMASTER_OPTIONS,
            SettingKind::Bool,
            Value::Bool(false),
            "When #t, edom gives ssh ControlMaster options of its own; off by default, since \
             one ssh per host carries everything already and your ~/.ssh/config's master is \
             used as it is.",
        ),
        None,
    );
    static PATH_ITEM: SettingKind = SettingKind::Str;
    ed.define_core_setting(
        setting(
            TRAMP_REMOTE_PATH,
            SettingKind::ListOf(&PATH_ITEM),
            Value::List(vec![Value::Str("tramp-default-remote-path".into())]),
            "PATH of programs on a host (R93), in order: a string is a directory there, \
             tramp-default-remote-path the agent's own PATH, tramp-own-remote-path what the \
             host's login shell sets. Found once per connection.",
        ),
        None,
    );
    ed.define_command(
        Command::new(
            "tramp-cleanup-connection",
            External,
            "Clean up a connection to a host: end its ssh (programs on the host end with \
             it), forget its cached metadata and watches; its buffers stay and connect \
             again when next used (spec/platform/remote-files.md#R27).",
            here!(),
        )
        .run(|ed, inv| {
            let candidates = ed.cleanup_candidates();
            if let Some(Value::Str(prefix)) = inv.args.first() {
                let Some((_, identity)) = candidates.into_iter().find(|(p, _)| p == prefix) else {
                    return Err(WireError::new(
                        crate::FILE_ERROR,
                        format!("No connection {}", crate::unicode::shown_name(prefix, 200)),
                    ));
                };
                return ed.tramp_cleanup_connection(&identity);
            }
            if candidates.is_empty() {
                ed.set_message("No connection to clean up");
                return Ok(());
            }
            let list: Vec<Candidate> = candidates
                .iter()
                .map(|(p, _)| Candidate::new(crate::unicode::shown_name(p, 200)))
                .collect();
            let prompt = Prompt::call("Cleanup connection: ", move |ed, answer| {
                if let Some((_, identity)) = candidates
                    .iter()
                    .find(|(p, _)| crate::unicode::shown_name(p, 200) == answer)
                {
                    ed.tramp_cleanup_connection(identity)?;
                }
                Ok(AfterPrompt::Done)
            })
            .candidates(list)
            .require_match(true);
            ed.prompt(prompt)
        }),
    );
    ed.define_command(
        Command::new(
            "tramp-cleanup-this-connection",
            External,
            "Clean up the connection of the current buffer's default directory.",
            here!(),
        )
        .run(|ed, inv| {
            let FileName::Remote(dir) = ed.default_directory_name(inv.buffer) else {
                ed.set_message("Not a remote buffer");
                return Ok(());
            };
            let Some(identity) = ed.remote.hub.identity_known(&dir.hops) else {
                ed.set_message("Not a remote buffer");
                return Ok(());
            };
            ed.tramp_cleanup_connection(&identity)
        }),
    );
    ed.define_command(
        Command::new(
            "tramp-cleanup-all-connections",
            External,
            "Clean up every connection to a host.",
            here!(),
        )
        .run(|ed, _| {
            // One question for every connection that runs programs for edom (R184).
            let candidates = ed.cleanup_candidates();
            let mut hosts = Vec::new();
            let mut programs = Vec::new();
            for (_, identity) in &candidates {
                let running = ed.remote_programs(identity);
                if !running.is_empty() && !hosts.iter().any(|h| h == identity.host()) {
                    hosts.push(identity.host().to_owned());
                }
                programs.extend(running);
            }
            let all = move |ed: &mut Editor| {
                for (_, identity) in &candidates {
                    ed.remote_cleanup_now(identity);
                }
            };
            match Editor::cleanup_question(&hosts, &programs) {
                Some(question) => ed.confirm(&question, move |ed| {
                    all(ed);
                    Ok(AfterPrompt::Done)
                }),
                None => {
                    all(ed);
                    Ok(())
                }
            }
        }),
    );
    ed.define_command(
        Command::new(
            "list-remote-connections",
            Local,
            "Show *remote connections*: each connection to a host, its state, the versions \
             its agent speaks, and the buffers, terminals and watches on it.",
            here!(),
        )
        .run(|ed, _| ed.list_remote_connections().map(|_| ())),
    );
    dir::install(ed);
    // The mode line's `@devbox`, and the state while it is not loaded in step (R105).
    ed.define_mode_line_segment(crate::mode_line::ModeLineSegment::new(
        "remote",
        crate::mode_line::SegmentPlace::Right,
        5,
        40,
        Arc::new(|ed: &Editor, b: BufferId| ed.remote_mode_line(b)),
    ));
}

/// What waits for a project root on a host (R86, R125).
pub type RootThen = Box<dyn FnOnce(&mut Editor, Result<Option<RemoteName>, String>) + Send + Sync>;

/// The markers of a version control root, as local project detection looks for first.
pub const VC_MARKERS: &[&str] = &[".jj", ".git"];

/// The most project roots looked for on hosts at once (R136).
pub const ROOT_LOOKUPS_MAX: usize = 32;

/// The key a root on a host is kept by: the directory and the markers.
fn root_key(dir: &RemoteName, markers: &[&str]) -> String {
    format!("{dir}\n{}", markers.join("\n"))
}

/// Whether `path`'s text names a remote file: what local file access refuses (R8).
pub(crate) fn path_looks_remote(path: &Path) -> bool {
    path.to_str().is_some_and(FileName::looks_remote)
}
