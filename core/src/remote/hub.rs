//! The connections to hosts (spec/platform/remote-files.md §4.2): one per identity, shared
//! by every remote file, listing, watch and terminal of that host (R20), each with its
//! state (R24), its ssh process and mux, its files channel, its stat cache, its programs'
//! `PATH` and its `Which` answers (§4.11).
//!
//! Nothing here runs on the editor's thread but what is cheap (R124): a worker thread asks
//! a connection for its files channel ([`Connection::files`]), which connects first when
//! there is none (the first asker connects, the others wait for it, R20), and posts what
//! it found to the editor as a closure ([`Apply`]) that [`crate::Editor::remote_poll`]
//! runs.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use edom_terminal::ptyd::files::{FailKind, Stat, WatchEvent};
use edom_terminal::ptyd::files_client::{FilesClient, FilesError, Welcome};
use edom_terminal::ptyd::mux::{Mux, MuxStream, SERVICE_EXEC, SERVICE_FILES};
use edom_terminal::ptyd::{MuxSource, Pipe};

use super::name::{Hop, HopIdentity, Identity, DEFAULT_PORT};
use crate::editor::Editor;
use crate::process::{Principal, ProcessAccess, ProcessCommand};

/// What a thread hands the editor: run on its thread, in its poll.
pub type Apply = Box<dyn FnOnce(&mut Editor) + Send>;

/// After a failed attempt, requests fail at once for this long (R21).
pub const RETRY_FLOOR: Duration = Duration::from_secs(1);
/// The most watch events a connection hands the editor a second (R136).
const EVENTS_PER_SECOND: u32 = 10;
/// What a relay too old to know `--mux=N` prints on standard error, and nothing else
/// (R133): its usage.
const OLD_RELAY_SAYS: &str = "usage: edom-ptyd";
/// How soon a files channel is opened again on a live transport after it ended (R169).
const FILES_REOPEN_FLOOR: Duration = Duration::from_secs(1);
/// A connection nothing uses is closed after this long (R26).
pub const IDLE_CLOSE: Duration = Duration::from_secs(10 * 60);
/// The most connections at once (R131).
pub const CONNECTIONS_MAX: usize = 32;
/// How long ssh may take to exit once its input ended, before it is killed.
pub const SSH_GRACE: Duration = Duration::from_secs(2);
/// The most of `ssh -G`'s output read (R9).
const SSH_G_LIMIT: usize = 1 << 20;
/// The most entries of the stat cache per connection (R78).
pub const STAT_CACHE_MAX: usize = 100_000;
/// The principal ssh and `ssh -G` run as.
pub const REMOTE_PRINCIPAL: &str = "remote";

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A connection's state (R24).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionState {
    /// None yet, or cleaned up.
    Idle,
    /// ssh started and the relay not answered yet; `asking` while one of ssh's questions
    /// is open.
    Connecting { asking: bool },
    /// The versions of the mux and of the file service agreed.
    Ready { mux: u16, files: u16 },
    /// The relay never answered, speaks mux 1, or its file service refused every version:
    /// terminals may still work, files fail with why.
    NoAgent(String),
    /// The transport ended after `ready`.
    Lost(String),
    /// An attempt failed.
    Failed(String),
}

impl ConnectionState {
    /// How the mode line and `*remote connections*` say it.
    pub fn word(&self) -> &'static str {
        match self {
            ConnectionState::Idle => "idle",
            ConnectionState::Connecting { asking: false } => "connecting",
            ConnectionState::Connecting { asking: true } => "asking",
            ConnectionState::Ready { .. } => "ready",
            ConnectionState::NoAgent(_) => "no-agent",
            ConnectionState::Lost(_) => "lost",
            ConnectionState::Failed(_) => "failed",
        }
    }
}

/// What starting a transport gave: the byte stream to the relay, and a way to end it at
/// once (kill ssh) when an attempt takes too long (R14).
pub struct Opened {
    pub pipe: Pipe,
    pub kill: Arc<dyn Fn() + Send + Sync>,
}

/// What a transport is asked to reach.
#[derive(Debug, Clone)]
pub struct ConnectSpec {
    pub identity: Identity,
    /// The hops as named, for messages.
    pub hops: Vec<Hop>,
    /// A background connect: ssh asks nothing (R15).
    pub batch: bool,
    /// The ssh program, its arguments (R13) and the variables of R16.
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

/// Opens the transport of a connection: ssh through the choke point unless a test set its
/// own (an in-process host).
pub type TransportFn = Arc<dyn Fn(&ConnectSpec) -> io::Result<Opened> + Send + Sync>;
/// What `ssh -G` says of a hop (tests set their own).
pub type ResolveFn = Arc<dyn Fn(&Hop) -> Option<HopIdentity> + Send + Sync>;

/// What the hub is configured with: the terminals' ssh and remote command, the settings.
#[derive(Clone)]
pub(crate) struct Config {
    pub ssh: PathBuf,
    pub command: String,
    pub default_user: Option<String>,
    pub timeout: Duration,
    pub controlmaster: bool,
    pub processes: Option<ProcessAccess>,
    pub transport: Option<TransportFn>,
    pub resolver: Option<ResolveFn>,
    /// The local home: ssh runs there.
    pub home: Option<PathBuf>,
    /// `edom-askpass` beside edom's executable.
    pub askpass: Option<PathBuf>,
    /// A private directory for ssh's control sockets when edom adds its own options.
    pub control_dir: Option<PathBuf>,
    /// The local user's name, when `ssh -G` cannot say.
    pub local_user: String,
    /// `tramp-remote-path`: what programs on a host have as `PATH` (R93).
    pub remote_path: Vec<String>,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            ssh: PathBuf::from(edom_terminal::ptyd::remote::SSH),
            command: edom_terminal::ptyd::remote::REMOTE_COMMAND.to_owned(),
            default_user: None,
            timeout: Duration::from_secs(60),
            controlmaster: false,
            processes: None,
            transport: None,
            resolver: None,
            home: None,
            askpass: None,
            control_dir: None,
            local_user: std::env::var("USER").unwrap_or_default(),
            remote_path: vec![super::exec::TRAMP_DEFAULT_REMOTE_PATH.to_owned()],
        }
    }
}

/// A stat the cache keeps, and when it came (R77).
// Read only by `get`, which phase 2's callers (dired's marks, programs' lookups) use
// (spec D10).
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Clone)]
struct Cached {
    stat: Stat,
    at: Instant,
}

/// The stat cache of a connection: by path, oldest forgotten first (R78).
#[derive(Default)]
pub(crate) struct StatCache {
    map: HashMap<Vec<u8>, Cached>,
    order: VecDeque<Vec<u8>>,
}

impl StatCache {
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn get(&self, path: &[u8], ttl: Option<Duration>) -> Option<Stat> {
        let cached = self.map.get(path)?;
        match ttl {
            // `t`: never used.
            Some(ttl) if ttl.is_zero() => None,
            Some(ttl) if cached.at.elapsed() > ttl => None,
            _ => Some(cached.stat.clone()),
        }
    }

    pub(crate) fn put(&mut self, path: Vec<u8>, stat: Stat) {
        if self
            .map
            .insert(
                path.clone(),
                Cached {
                    stat,
                    at: Instant::now(),
                },
            )
            .is_none()
        {
            self.order.push_back(path);
        }
        while self.map.len() > STAT_CACHE_MAX {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.map.remove(&oldest);
        }
    }

    /// Forget `path` and its directory (an edit edom made, a watch event).
    pub(crate) fn forget(&mut self, path: &[u8]) {
        self.map.remove(path);
        if let Some(at) = path.iter().rposition(|b| *b == b'/') {
            let dir = if at == 0 { &path[..1] } else { &path[..at] };
            self.map.remove(dir);
        }
    }

    pub(crate) fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.map.len()
    }
}

struct State {
    phase: ConnectionState,
    failed_at: Option<Instant>,
    mux: Option<Arc<Mux>>,
    files: Option<FilesClient>,
    welcome: Option<Welcome>,
    /// Bumped by every transport: a loss of an old one is not this one's.
    generation: u64,
    /// The kill of the attempt in progress.
    kill: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Whether `HOST's agent speaks files N` was said for this transport (R132).
    said_version: bool,
    /// When a files channel was last opened again on a live transport: at most one a
    /// second (R169).
    files_reopened_at: Option<Instant>,
}

/// One connection: an identity's ssh process, mux and files channel.
pub struct Connection {
    pub identity: Identity,
    /// The hops as first named, for ssh's command line and messages.
    hops: Vec<Hop>,
    state: Mutex<State>,
    cond: Condvar,
    hub: Weak<Inner>,
    pub(crate) cache: Mutex<StatCache>,
    last_used: Mutex<Instant>,
    /// Whether one of ssh's questions is open now (R14 does not count that time).
    asking: Arc<AtomicBool>,
    /// What watch ids are for: the editor's own keys.
    pub(crate) watches: Mutex<HashMap<u32, WatchFor>>,
    /// Watch events this second: when the second began, and how many came (R136).
    event_rate: Mutex<(Instant, u32)>,
    /// The watches whose events were dropped this second (R136): each is treated as
    /// overflowed once the second ends (R187).
    dropped: Mutex<std::collections::HashSet<u32>>,
    /// When the first of them was dropped: they are looked at a second after that at the
    /// latest, however events go on arriving (R195).
    dropped_at: Mutex<Option<Instant>>,
    /// Saves handed over, written in that order (R61), by one thread at a time.
    saves: Mutex<VecDeque<Box<dyn FnOnce() + Send>>>,
    saving: AtomicBool,
    /// Exec channels open now (R52).
    execs: AtomicUsize,
    /// The programs of the exec channels open now, by slot, for cleanup's question (R184).
    exec_names: Mutex<HashMap<u64, String>>,
    exec_next: std::sync::atomic::AtomicU64,
    /// The `PATH` of programs on the host for the `tramp-remote-path` it was made from,
    /// found once per transport (R93); `None` inside when the agent's own is meant.
    paths: Mutex<Option<(Vec<String>, Option<String>)>>,
    /// Whether a search for the `PATH` is under way: the others wait for its answer (R182).
    path_search: Mutex<bool>,
    path_cond: Condvar,
    /// What `Which` said of programs, by name, for this transport (R89).
    which: Mutex<HashMap<String, bool>>,
}

/// One of the [`EXEC_MAX`](edom_terminal::ptyd::exec::EXEC_MAX) programs a connection may
/// run at once, given back when dropped (R52).
pub(crate) struct ExecSlot(Arc<Connection>, u64);

impl Drop for ExecSlot {
    fn drop(&mut self) {
        lock(&self.0.exec_names).remove(&self.1);
        self.0.execs.fetch_sub(1, Ordering::AcqRel);
    }
}

/// What a watch watches, for its events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WatchFor {
    /// A remote buffer's file.
    File(Vec<u8>),
    /// A remote dired buffer's directory.
    Dir(Vec<u8>),
}

pub(crate) struct Inner {
    conns: Mutex<HashMap<Identity, Arc<Connection>>>,
    resolved: Mutex<HashMap<String, HopIdentity>>,
    pub(crate) config: Mutex<Config>,
    inbox: Mutex<Vec<Apply>>,
    waker: Mutex<Option<crate::BackgroundWaker>>,
}

/// The editor's connections, shared with the threads that use them. Cheap to clone.
#[derive(Clone)]
pub(crate) struct Hub {
    pub(crate) inner: Arc<Inner>,
}

impl Default for Hub {
    fn default() -> Hub {
        Hub {
            inner: Arc::new(Inner {
                conns: Mutex::new(HashMap::new()),
                resolved: Mutex::new(HashMap::new()),
                config: Mutex::new(Config::default()),
                inbox: Mutex::new(Vec::new()),
                waker: Mutex::new(None),
            }),
        }
    }
}

impl Inner {
    /// Hand `apply` to the editor, and wake it.
    pub(crate) fn post(&self, apply: Apply) {
        lock(&self.inbox).push(apply);
        let waker = lock(&self.waker).clone();
        if let Some(wake) = waker {
            wake();
        }
    }
}

impl Hub {
    pub(crate) fn config(&self) -> Config {
        lock(&self.inner.config).clone()
    }

    pub(crate) fn set_config(&self, change: impl FnOnce(&mut Config)) {
        change(&mut lock(&self.inner.config));
    }

    pub(crate) fn set_waker(&self, waker: Option<crate::BackgroundWaker>) {
        *lock(&self.inner.waker) = waker;
    }

    pub(crate) fn post(&self, apply: Apply) {
        self.inner.post(apply);
    }

    /// What threads handed over since the last call.
    pub(crate) fn take(&self) -> Vec<Apply> {
        std::mem::take(&mut *lock(&self.inner.inbox))
    }

    /// A hop's identity from what `ssh -G` said already this run (R9), if it was asked.
    pub(crate) fn known(&self, hop: &Hop) -> Option<HopIdentity> {
        if let (Some(user), Some(port)) = (&hop.user, hop.port) {
            return Some(HopIdentity {
                user: user.clone(),
                host: hop.host.clone(),
                port,
            });
        }
        lock(&self.inner.resolved).get(&hop.resolve_key()).cloned()
    }

    /// A hop's identity: what ssh will use for it (R9). Asks `ssh -G` the first time a hop
    /// text is seen this run: blocks, call it off the editor's thread.
    pub(crate) fn resolve(&self, hop: &Hop) -> HopIdentity {
        if let Some(known) = self.known(hop) {
            return known;
        }
        let config = self.config();
        let said = match &config.resolver {
            Some(resolver) => resolver(hop),
            None => ssh_g(&config, hop),
        };
        let identity = said.unwrap_or_else(|| HopIdentity {
            user: hop
                .user
                .clone()
                .or_else(|| config.default_user.clone())
                .unwrap_or_else(|| config.local_user.clone()),
            host: hop.host.clone(),
            port: hop.port.unwrap_or(DEFAULT_PORT),
        });
        // The hop's own user and port win over ssh's; tramp-default-user before ssh's.
        let identity = HopIdentity {
            user: hop
                .user
                .clone()
                .or_else(|| {
                    // tramp-default-user is the user of a hop without one, before ssh -G.
                    config.default_user.clone()
                })
                .unwrap_or(identity.user),
            host: hop.host.clone(),
            port: hop.port.unwrap_or(identity.port),
        };
        lock(&self.inner.resolved).insert(hop.resolve_key(), identity.clone());
        identity
    }

    /// The identity of `hops`, resolved (blocks: off the editor's thread).
    pub(crate) fn identity(&self, hops: &[Hop]) -> Identity {
        Identity {
            hops: hops.iter().map(|hop| self.resolve(hop)).collect(),
        }
    }

    /// The identity of `hops` from what is known already, if everything is.
    pub(crate) fn identity_known(&self, hops: &[Hop]) -> Option<Identity> {
        let hops: Option<Vec<HopIdentity>> = hops.iter().map(|hop| self.known(hop)).collect();
        hops.map(|hops| Identity { hops })
    }

    /// The connection of `identity`, made (idle) the first time; `None` when
    /// [`CONNECTIONS_MAX`] are open already (R131).
    pub(crate) fn connection(&self, identity: &Identity, hops: &[Hop]) -> Option<Arc<Connection>> {
        let mut conns = lock(&self.inner.conns);
        if let Some(conn) = conns.get(identity) {
            return Some(conn.clone());
        }
        let open = conns.values().filter(|c| c.holds_transport()).count();
        if open >= CONNECTIONS_MAX {
            return None;
        }
        let conn = Arc::new(Connection {
            identity: identity.clone(),
            hops: hops.to_vec(),
            state: Mutex::new(State {
                phase: ConnectionState::Idle,
                failed_at: None,
                mux: None,
                files: None,
                welcome: None,
                generation: 0,
                kill: None,
                said_version: false,
                files_reopened_at: None,
            }),
            cond: Condvar::new(),
            hub: Arc::downgrade(&self.inner),
            cache: Mutex::new(StatCache::default()),
            last_used: Mutex::new(Instant::now()),
            asking: Arc::new(AtomicBool::new(false)),
            watches: Mutex::new(HashMap::new()),
            event_rate: Mutex::new((Instant::now(), 0)),
            dropped: Mutex::new(std::collections::HashSet::new()),
            dropped_at: Mutex::new(None),
            saves: Mutex::new(VecDeque::new()),
            saving: AtomicBool::new(false),
            execs: AtomicUsize::new(0),
            exec_names: Mutex::new(HashMap::new()),
            exec_next: std::sync::atomic::AtomicU64::new(0),
            paths: Mutex::new(None),
            path_search: Mutex::new(false),
            path_cond: Condvar::new(),
            which: Mutex::new(HashMap::new()),
        });
        conns.insert(identity.clone(), conn.clone());
        Some(conn)
    }

    /// The connection of `identity` if there is one.
    pub(crate) fn existing(&self, identity: &Identity) -> Option<Arc<Connection>> {
        lock(&self.inner.conns).get(identity).cloned()
    }

    /// Every connection, by its identity's order.
    pub(crate) fn all(&self) -> Vec<Arc<Connection>> {
        let mut all: Vec<Arc<Connection>> = lock(&self.inner.conns).values().cloned().collect();
        all.sort_by(|a, b| a.identity.cmp(&b.identity));
        all
    }

    /// Forget what `ssh -G` said of `hops` (a cleanup, R27).
    pub(crate) fn forget_resolved(&self, hops: &[Hop]) {
        let mut resolved = lock(&self.inner.resolved);
        for hop in hops {
            resolved.remove(&hop.resolve_key());
        }
    }

    /// Drop every connection (the ssh program or the remote command changed).
    pub(crate) fn drop_all(&self) {
        let conns: Vec<Arc<Connection>> = lock(&self.inner.conns).drain().map(|(_, c)| c).collect();
        for conn in conns {
            conn.close("closed");
        }
        lock(&self.inner.resolved).clear();
    }
}

/// `ssh -G` of a hop, through the choke point (R9): its `user` and `port`.
fn ssh_g(config: &Config, hop: &Hop) -> Option<HopIdentity> {
    use std::io::Read;
    let processes = config.processes.as_ref()?;
    let mut args = vec!["-G".to_owned()];
    if let Some(user) = &hop.user {
        args.push("-l".into());
        args.push(user.clone());
    }
    if let Some(port) = hop.port {
        args.push("-p".into());
        args.push(port.to_string());
    }
    args.push("--".into());
    args.push(
        hop.host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_owned(),
    );
    let mut command = ProcessCommand::new(config.ssh.to_string_lossy()).args(args);
    if let Some(home) = &config.home {
        command = command.dir(home);
    }
    let child = processes
        .spawn_as(&command, &Principal::Core(REMOTE_PRINCIPAL))
        .ok()?;
    let mut out = Vec::new();
    let _ = child.output.take(SSH_G_LIMIT as u64).read_to_end(&mut out);
    let exit = child.handle.wait();
    if exit.code != Some(0) {
        return None;
    }
    parse_ssh_g(&String::from_utf8_lossy(&out), &hop.host)
}

/// The `user` and `port` lines of `ssh -G`'s output.
pub(crate) fn parse_ssh_g(text: &str, host: &str) -> Option<HopIdentity> {
    let mut user = None;
    let mut port = None;
    for line in text.lines() {
        let mut words = line.split_whitespace();
        match (words.next(), words.next()) {
            (Some("user"), Some(value)) if user.is_none() => user = Some(value.to_owned()),
            (Some("port"), Some(value)) if port.is_none() => port = value.parse::<u16>().ok(),
            _ => {}
        }
    }
    let user = user.filter(|u| !u.is_empty() && !u.starts_with('-'))?;
    Some(HopIdentity {
        user,
        host: host.to_owned(),
        port: port.unwrap_or(DEFAULT_PORT),
    })
}

/// ssh's arguments for `identity` (R13): no terminal, no escape, its timeouts, batch
/// mode for a background connect, the jump hops, the user and port, then the host after
/// `--` and the remote command.
pub(crate) fn ssh_args(
    identity: &Identity,
    command: &str,
    batch: bool,
    controlmaster: Option<&std::path::Path>,
) -> Result<Vec<String>, String> {
    let mut args: Vec<String> = [
        "-T",
        "-e",
        "none",
        "-o",
        "ConnectTimeout=10",
        "-o",
        "ServerAliveInterval=15",
        "-o",
        "ServerAliveCountMax=3",
    ]
    .map(str::to_owned)
    .to_vec();
    if batch {
        args.push("-o".into());
        args.push("BatchMode=yes".into());
    }
    if let Some(dir) = controlmaster {
        args.push("-o".into());
        args.push("ControlMaster=auto".into());
        args.push("-o".into());
        args.push(format!("ControlPath={}/%C", dir.display()));
        args.push("-o".into());
        args.push("ControlPersist=no".into());
    }
    let (last, jumps) = identity.hops.split_last().ok_or("no hop")?;
    let check = |host: &str| {
        let bare = host.trim_start_matches('[').trim_end_matches(']');
        edom_terminal::ptyd::remote::valid_host(host) && !bare.is_empty()
    };
    if !jumps.is_empty() {
        for hop in jumps {
            if !check(&hop.host) {
                return Err(format!("Not a host name: {:?}", hop.host));
            }
        }
        args.push("-J".into());
        args.push(
            jumps
                .iter()
                .map(HopIdentity::jump)
                .collect::<Vec<_>>()
                .join(","),
        );
    }
    if !check(&last.host) {
        return Err(format!("Not a host name: {:?}", last.host));
    }
    args.push("-l".into());
    args.push(last.user.clone());
    if last.port != DEFAULT_PORT {
        args.push("-p".into());
        args.push(last.port.to_string());
    }
    args.push("--".into());
    args.push(
        last.host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_owned(),
    );
    // The highest mux version this edom reads: a relay writes no higher (R133).
    args.push(format!("{command} {MUX_FLAG}"));
    Ok(args)
}

/// What the editor asks a relay for: mux 2 at most (R133).
const MUX_FLAG: &str = "--mux=2";
/// What a relay too old to know [`MUX_FLAG`] is asked once more.
const MUX_FLAG_OLD: &str = "--mux";

/// The default transport: ssh through the choke point as `Core("remote")`, no shell, in
/// the home directory, its environment the editor's and R16's variables (R13).
fn ssh_transport(config: &Config, spec: &ConnectSpec) -> io::Result<Opened> {
    let processes = config
        .processes
        .as_ref()
        .ok_or_else(|| io::Error::other("no way to start programs"))?;
    let mut command = ProcessCommand::new(spec.program.clone()).args(spec.args.clone());
    if let Some(home) = &config.home {
        command = command.dir(home);
    }
    for (name, value) in &spec.env {
        command = command.env(name.clone(), value.clone());
    }
    let child = processes
        .spawn_piped(&command, &Principal::Core(REMOTE_PRINCIPAL))
        .map_err(|error| io::Error::other(error.message))?;
    let handle = child.handle;
    let killer = handle.clone();
    let pipe = Pipe::from_child(
        child.stdout,
        child.stdin,
        child.stderr,
        Box::new(move || {
            // Its input has ended: ssh sends what it has and exits; killed after the grace.
            let late = handle.clone();
            let _ = std::thread::Builder::new()
                .name("edom-ssh-grace".into())
                .stack_size(64 * 1024)
                .spawn(move || {
                    std::thread::sleep(SSH_GRACE);
                    late.kill();
                });
            let _ = handle.wait();
        }),
    );
    Ok(Opened {
        pipe,
        kill: Arc::new(move || killer.kill()),
    })
}

/// Why a connection cannot give a files channel: said as is, with whether it is a lost
/// connection (a request in flight then did not finish) or the host never answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NoFiles {
    pub why: String,
}

impl Connection {
    /// The host for messages.
    pub fn host(&self) -> &str {
        self.identity.host()
    }

    /// Run `job` (a save) after every save handed over before it, on a thread (R61).
    pub(crate) fn queue(self: Arc<Self>, job: Box<dyn FnOnce() + Send>) {
        lock(&self.saves).push_back(job);
        if self.saving.swap(true, Ordering::AcqRel) {
            return;
        }
        let me = self.clone();
        let started = spawn("save", move || loop {
            let next = lock(&me.saves).pop_front();
            if let Some(job) = next {
                job();
                continue;
            }
            me.saving.store(false, Ordering::Release);
            // One handed over between the look and the store is taken by whoever wins.
            if lock(&me.saves).is_empty() || me.saving.swap(true, Ordering::AcqRel) {
                return;
            }
        });
        if !started {
            self.saving.store(false, Ordering::Release);
            // No thread: written here, in order, rather than lost.
            loop {
                let next = lock(&self.saves).pop_front();
                match next {
                    Some(job) => job(),
                    None => break,
                }
            }
        }
    }

    pub fn state(&self) -> ConnectionState {
        lock(&self.state).phase.clone()
    }

    /// The agent's hello, once ready.
    pub fn welcome(&self) -> Option<Welcome> {
        lock(&self.state).welcome.clone()
    }

    pub(crate) fn touch(&self) {
        *lock(&self.last_used) = Instant::now();
    }

    pub(crate) fn idle_for(&self) -> Duration {
        lock(&self.last_used).elapsed()
    }

    /// Whether it holds an ssh process now.
    pub(crate) fn holds_transport(&self) -> bool {
        lock(&self.state).mux.as_ref().is_some_and(|m| m.alive())
    }

    /// Channels open on it besides its files channel: terminals.
    pub(crate) fn other_channels(&self) -> usize {
        let state = lock(&self.state);
        let files = usize::from(state.files.as_ref().is_some_and(FilesClient::alive));
        state
            .mux
            .as_ref()
            .filter(|m| m.alive())
            .map_or(0, |m| m.channels().saturating_sub(files))
    }

    pub(crate) fn watch_count(&self) -> usize {
        lock(&self.watches).len()
    }

    /// The files channel, connecting first if there is none (R20 to R22): an owner's
    /// connect may ask ssh's questions and tries again at once after a failure; a
    /// background one is in batch mode. Blocks: off the editor's thread.
    pub(crate) fn files(self: &Arc<Self>, owner: bool) -> Result<FilesClient, NoFiles> {
        self.touch();
        let mut state = lock(&self.state);
        // A request starts at most one attempt by itself; when it fails the request fails
        // with its reason (R160).
        let mut attempted = false;
        loop {
            match &state.phase {
                ConnectionState::Ready { .. } => {
                    if let Some(files) = state.files.as_ref().filter(|f| f.alive()) {
                        return Ok(files.clone());
                    }
                    // The files channel went and the transport lives: open it again, at
                    // most once a second, leaving the transport and its terminals be
                    // (R135, R169).
                    if state.mux.as_ref().is_some_and(|m| m.alive()) {
                        if state
                            .files_reopened_at
                            .is_some_and(|at| at.elapsed() < FILES_REOPEN_FLOOR)
                        {
                            return Err(NoFiles {
                                why: format!(
                                    "{}: the files channel ended; it is opened again in a second",
                                    self.host()
                                ),
                            });
                        }
                        state.files_reopened_at = Some(Instant::now());
                        let mux = state.mux.clone().expect("alive");
                        let generation = state.generation;
                        drop(state);
                        let opened = self.open_files(&mux, generation);
                        state = lock(&self.state);
                        match opened {
                            Ok((files, welcome)) => {
                                state.files = Some(files.clone());
                                state.welcome = Some(welcome);
                                drop(state);
                                // Its watches are set again on the new channel (R23's steps,
                                // without a reconnect).
                                if let Some(hub) = self.hub.upgrade() {
                                    let identity = self.identity.clone();
                                    hub.post(Box::new(move |ed: &mut Editor| {
                                        ed.remote_files_reopened(&identity)
                                    }));
                                }
                                return Ok(files);
                            }
                            Err(why) => return Err(NoFiles { why }),
                        }
                    }
                    state.phase =
                        ConnectionState::Lost(format!("{}: the connection was lost", self.host()));
                }
                ConnectionState::Connecting { .. } => {
                    // Another thread connects: wait for it (R20).
                    state = self
                        .cond
                        .wait_timeout(state, Duration::from_millis(200))
                        .unwrap_or_else(PoisonError::into_inner)
                        .0;
                }
                ConnectionState::NoAgent(why) => {
                    if state.mux.as_ref().is_some_and(|m| m.alive()) {
                        return Err(NoFiles { why: why.clone() });
                    }
                    let why = why.clone();
                    state.phase = ConnectionState::Lost(why);
                }
                ConnectionState::Failed(why) => {
                    let recent = state.failed_at.is_some_and(|at| at.elapsed() < RETRY_FLOOR);
                    if attempted || (recent && !owner) {
                        return Err(NoFiles { why: why.clone() });
                    }
                    attempted = true;
                    drop(state);
                    self.connect(owner);
                    state = lock(&self.state);
                }
                ConnectionState::Idle | ConnectionState::Lost(_) => {
                    if attempted {
                        let why = match &state.phase {
                            ConnectionState::Lost(why) => why.clone(),
                            _ => format!("{}: not connected", self.host()),
                        };
                        return Err(NoFiles { why });
                    }
                    attempted = true;
                    drop(state);
                    self.connect(owner);
                    state = lock(&self.state);
                }
            }
        }
    }

    /// The files channel if the connection is ready now; never connects. What watches,
    /// unwatches and the settling of a save use: they follow a connection, they do not make
    /// one (a cleanup is not undone by a watch set just before it).
    pub(crate) fn files_ready(&self) -> Option<FilesClient> {
        let state = lock(&self.state);
        match state.phase {
            ConnectionState::Ready { .. } => state.files.clone().filter(FilesClient::alive),
            _ => None,
        }
    }

    /// A new exec channel for one program (R48), and the files channel of the same
    /// transport, connecting first if there is none (a background connect, R15): at most
    /// [`EXEC_MAX`](edom_terminal::ptyd::exec::EXEC_MAX) at once (R52). Blocks: off the
    /// editor's thread.
    pub(crate) fn exec_channel(
        self: &Arc<Self>,
        program: &str,
    ) -> Result<(MuxStream, FilesClient, ExecSlot), String> {
        let files = self.files(false).map_err(|no| no.why)?;
        let mux = lock(&self.state)
            .mux
            .clone()
            .filter(|m| m.alive())
            .ok_or_else(|| format!("{}: the connection was lost", self.host()))?;
        let max = edom_terminal::ptyd::exec::EXEC_MAX;
        if self.execs.fetch_add(1, Ordering::AcqRel) >= max {
            self.execs.fetch_sub(1, Ordering::AcqRel);
            return Err(format!(
                "{} runs {max} programs for edom already",
                crate::unicode::shown_name(self.host(), 200)
            ));
        }
        let id = self.exec_next.fetch_add(1, Ordering::Relaxed);
        lock(&self.exec_names).insert(id, program.to_owned());
        let slot = ExecSlot(self.clone(), id);
        let channel = mux.open_service(SERVICE_EXEC).map_err(|error| {
            format!(
                "{} cannot run programs for edom: {error}",
                crate::unicode::shown_name(self.host(), 200)
            )
        })?;
        Ok((channel, files, slot))
    }

    /// Programs running on the host now.
    pub(crate) fn exec_count(&self) -> usize {
        self.execs.load(Ordering::Acquire)
    }

    /// The names of the programs running on the host for edom now, in the order started.
    pub(crate) fn exec_programs(&self) -> Vec<String> {
        let names = lock(&self.exec_names);
        let mut ids: Vec<&u64> = names.keys().collect();
        ids.sort();
        ids.into_iter().map(|id| names[id].clone()).collect()
    }

    /// The `PATH` of programs on the host, if it was found for `items` on this transport.
    pub(crate) fn path_known(&self, items: &[String]) -> Option<Option<String>> {
        lock(&self.paths)
            .as_ref()
            .filter(|(made_of, _)| made_of.as_slice() == items)
            .map(|(_, path)| path.clone())
    }

    pub(crate) fn path_found(&self, items: &[String], path: Option<String>) {
        *lock(&self.paths) = Some((items.to_vec(), path));
    }

    /// Take the one search for the `PATH` (R182): `true` when this thread is to search;
    /// `false` after another's search ended, or `within` passed waiting for it.
    pub(crate) fn path_search_begin(&self, within: Duration) -> bool {
        let deadline = Instant::now() + within;
        let mut searching = lock(&self.path_search);
        if !*searching {
            *searching = true;
            return true;
        }
        while *searching {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            searching = self
                .path_cond
                .wait_timeout(searching, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        false
    }

    /// The search for the `PATH` is over, its answer kept.
    pub(crate) fn path_search_end(&self) {
        *lock(&self.path_search) = false;
        self.path_cond.notify_all();
    }

    /// What `Which` said of `program` on this transport, if it was asked.
    pub(crate) fn which_known(&self, program: &str) -> Option<bool> {
        lock(&self.which).get(program).copied()
    }

    pub(crate) fn which_found(&self, program: &str, found: bool) {
        let mut which = lock(&self.which);
        // Bounded: a name per program a feature asks about.
        if which.len() < 1024 || which.contains_key(program) {
            which.insert(program.to_owned(), found);
        }
    }

    /// The mux, connecting if there is none, for a terminal (a background connect, as
    /// remote terminals always were, R22): it works whether files do or not.
    fn mux_for_terminal(self: &Arc<Self>) -> io::Result<Arc<Mux>> {
        self.touch();
        let mut state = lock(&self.state);
        loop {
            if let Some(mux) = state.mux.as_ref().filter(|m| m.alive()) {
                if !matches!(state.phase, ConnectionState::Connecting { .. }) {
                    return Ok(mux.clone());
                }
            }
            match &state.phase {
                ConnectionState::Connecting { .. } => {
                    state = self
                        .cond
                        .wait_timeout(state, Duration::from_millis(200))
                        .unwrap_or_else(PoisonError::into_inner)
                        .0;
                }
                ConnectionState::Failed(why)
                    if state.failed_at.is_some_and(|at| at.elapsed() < RETRY_FLOOR) =>
                {
                    return Err(io::Error::new(io::ErrorKind::NotConnected, why.clone()));
                }
                _ => {
                    drop(state);
                    self.connect(false);
                    state = lock(&self.state);
                    match (&state.phase, state.mux.as_ref().filter(|m| m.alive())) {
                        (ConnectionState::Connecting { .. }, _) => {}
                        (_, Some(mux)) => return Ok(mux.clone()),
                        (ConnectionState::Failed(why), None)
                        | (ConnectionState::NoAgent(why), None)
                        | (ConnectionState::Lost(why), None) => {
                            return Err(io::Error::new(io::ErrorKind::NotConnected, why.clone()))
                        }
                        _ => {
                            return Err(io::Error::new(
                                io::ErrorKind::NotConnected,
                                "the connection ended",
                            ))
                        }
                    }
                }
            }
        }
    }

    /// One attempt (R13 to R16, R28, R29, R32): ssh, the preamble, the files channel and
    /// its hello. Its outcome is the state; every waiter is woken.
    fn connect(self: &Arc<Self>, owner: bool) {
        let Some(hub) = self.hub.upgrade() else {
            return;
        };
        let config = lock(&hub.config).clone();
        let generation = {
            let mut state = lock(&self.state);
            if matches!(state.phase, ConnectionState::Connecting { .. }) {
                return;
            }
            // An old transport goes first: one ssh per identity.
            if let Some(old) = state.mux.take() {
                old.close();
            }
            state.files = None;
            state.welcome = None;
            state.said_version = false;
            state.generation += 1;
            // Another transport may be another agent, on a host whose programs changed.
            *lock(&self.paths) = None;
            lock(&self.which).clear();
            state.phase = ConnectionState::Connecting { asking: false };
            state.generation
        };
        hub.post(state_changed(self.identity.clone()));
        let host = self.host().to_owned();
        let outcome = self.attempt(&config, owner, generation);
        let mut state = lock(&self.state);
        state.kill = None;
        if state.generation != generation {
            return;
        }
        match outcome {
            Attempt::Ready {
                mux,
                files,
                welcome,
            } => {
                state.phase = ConnectionState::Ready {
                    mux: mux.version(),
                    files: welcome.version,
                };
                state.mux = Some(mux);
                state.files = Some(files);
                let said = !std::mem::replace(&mut state.said_version, true);
                let version = welcome.version;
                state.welcome = Some(welcome);
                state.failed_at = None;
                drop(state);
                self.cond.notify_all();
                let identity = self.identity.clone();
                hub.post(Box::new(move |ed: &mut Editor| {
                    if said {
                        // Once per connection, which version it speaks (R132).
                        ed.remote_note(format!("{host}'s agent speaks files {version}"));
                    }
                    ed.remote_connected(&identity);
                }));
            }
            Attempt::NoAgent { mux, why } => {
                state.phase = ConnectionState::NoAgent(why);
                state.mux = mux;
                drop(state);
                self.cond.notify_all();
                hub.post(state_changed(self.identity.clone()));
            }
            Attempt::Failed(why) => {
                state.phase = ConnectionState::Failed(why);
                state.failed_at = Some(Instant::now());
                drop(state);
                self.cond.notify_all();
                hub.post(state_changed(self.identity.clone()));
            }
        }
    }

    /// The mux of the ssh `opened` started: its preamble waited for within the attempt's
    /// clock, which stops while one of ssh's questions is open (R14). Whether the clock ran
    /// out.
    fn mux_of(&self, opened: Opened, config: &Config) -> (io::Result<Mux>, bool) {
        lock(&self.state).kill = Some(opened.kill.clone());
        let timed_out = Arc::new(AtomicBool::new(false));
        let done = Arc::new(AtomicBool::new(false));
        {
            let (asking, timed_out, done, kill) = (
                self.asking.clone(),
                timed_out.clone(),
                done.clone(),
                opened.kill.clone(),
            );
            let limit = config.timeout;
            let _ = std::thread::Builder::new()
                .name("edom-remote-clock".into())
                .stack_size(64 * 1024)
                .spawn(move || {
                    let mut spent = Duration::ZERO;
                    let step = Duration::from_millis(50);
                    while !done.load(Ordering::Acquire) {
                        std::thread::sleep(step);
                        if !asking.load(Ordering::Acquire) {
                            spent += step;
                        }
                        if spent >= limit {
                            timed_out.store(true, Ordering::Release);
                            kill();
                            break;
                        }
                    }
                });
        }
        // The clock above ends the wait; this bound is only a backstop.
        let mux = Mux::client(opened.pipe, Duration::from_secs(24 * 3600));
        done.store(true, Ordering::Release);
        (mux, timed_out.load(Ordering::Acquire))
    }

    fn attempt(self: &Arc<Self>, config: &Config, owner: bool, generation: u64) -> Attempt {
        let host = self.host().to_owned();
        let unreachable = |why: &str| Attempt::Failed(format!("{host} is unreachable: {why}"));
        // ssh's questions only for the owner's own command (R15, R16).
        let ask = if owner {
            match super::askpass::Server::start(self.clone(), self.asking.clone()) {
                Ok(server) => Some(server),
                Err(error) => return unreachable(&format!("cannot ask ssh's questions: {error}")),
            }
        } else {
            None
        };
        let mut env = Vec::new();
        if let (Some(server), Some(askpass)) = (&ask, &config.askpass) {
            env.push((
                "SSH_ASKPASS".to_owned(),
                askpass.to_string_lossy().into_owned(),
            ));
            env.push(("SSH_ASKPASS_REQUIRE".to_owned(), "force".to_owned()));
            env.push((
                "EDOM_ASKPASS_SOCKET".to_owned(),
                server.socket().to_string_lossy().into_owned(),
            ));
            env.push(("EDOM_ASKPASS_TOKEN".to_owned(), server.token().to_owned()));
        }
        // Without the helper there is nobody to answer: ssh asks nothing.
        let batch = !owner || config.askpass.is_none() || ask.is_none();
        let control = config
            .controlmaster
            .then_some(config.control_dir.as_deref())
            .flatten();
        let args = match ssh_args(&self.identity, &config.command, batch, control) {
            Ok(args) => args,
            Err(why) => return Attempt::Failed(why),
        };
        let mut spec = ConnectSpec {
            identity: self.identity.clone(),
            hops: self.hops.clone(),
            batch,
            program: config.ssh.to_string_lossy().into_owned(),
            args,
            env,
        };
        // A relay too old to know `--mux=2` prints its usage and says nothing: asked once
        // more with `--mux`, it speaks what it speaks (R133).
        let mut retried = false;
        let (mux, timed_out) = loop {
            let opened = match &config.transport {
                Some(transport) => transport(&spec),
                None => ssh_transport(config, &spec),
            };
            let opened = match opened {
                Ok(opened) => opened,
                Err(error) => return unreachable(&error.to_string()),
            };
            let (mux, timed_out) = self.mux_of(opened, config);
            // Only a relay that ran and said its usage, not a version, is asked again: ssh
            // failing, the login refused or no edom-ptyd there are not (R189). Each more
            // ssh is one more login, and with a password one more question.
            let old_relay =
                matches!(&mux, Err(error) if error.to_string().contains(OLD_RELAY_SAYS));
            if old_relay && !retried && !timed_out {
                retried = true;
                if let Some(last) = spec.args.last_mut() {
                    *last = format!("{} {MUX_FLAG_OLD}", config.command);
                }
                continue;
            }
            break (mux, timed_out);
        };
        drop(ask);
        let mux = match mux {
            Ok(mux) => Arc::new(mux),
            Err(_) if timed_out => {
                return unreachable(&format!("took longer than {} s", config.timeout.as_secs()))
            }
            Err(error) if error.to_string().contains("speaks mux") => {
                return Attempt::NoAgent {
                    mux: None,
                    why: format!("{host}'s {error}"),
                }
            }
            Err(error) if error.to_string().contains("did not answer") => {
                return Attempt::NoAgent {
                    mux: None,
                    why: format!("{host} has no edom agent (edom-ptyd): {error}"),
                }
            }
            Err(error) => return unreachable(&error.to_string()),
        };
        if mux.version() < 2 {
            return Attempt::NoAgent {
                mux: Some(mux),
                why: format!("{host}'s edom-ptyd is too old for files: it speaks mux 1"),
            };
        }
        match self.open_files(&mux, generation) {
            Ok((files, welcome)) => Attempt::Ready {
                mux,
                files,
                welcome,
            },
            Err(why) => Attempt::NoAgent {
                mux: Some(mux),
                why,
            },
        }
    }

    /// Open a files channel on `mux` and say hello (R32), with the home checked (R46).
    fn open_files(
        self: &Arc<Self>,
        mux: &Arc<Mux>,
        generation: u64,
    ) -> Result<(FilesClient, Welcome), String> {
        let host = self.host().to_owned();
        let channel = mux
            .open_service(SERVICE_FILES)
            .map_err(|error| format!("{host} has no edom agent (edom-ptyd): {error}"))?;
        let events = Arc::downgrade(self);
        let ended = Arc::downgrade(self);
        let client = FilesClient::start(
            Box::new(channel.clone()),
            Box::new(channel),
            &host,
            Box::new(move |watch, what| {
                if let Some(conn) = events.upgrade() {
                    conn.event(watch, what);
                }
            }),
            Box::new(move |why| {
                if let Some(conn) = ended.upgrade() {
                    conn.ended(generation, why);
                }
            }),
        );
        let client = match client {
            Ok(client) => client,
            Err(FilesError::Fail { message, .. }) => {
                // The agent refused every version this edom speaks (R32).
                let range = message
                    .rsplit_once("versions ")
                    .map_or(message.as_str(), |(_, r)| r)
                    .to_owned();
                return Err(format!(
                    "{host}'s agent speaks files {range}; this edom speaks {} to {}",
                    edom_terminal::ptyd::files::FILES_VERSION_MIN,
                    edom_terminal::ptyd::files::FILES_VERSION_MAX
                ));
            }
            Err(FilesError::Lost(why)) => {
                return Err(format!("{host} has no edom agent (edom-ptyd): {why}"));
            }
        };
        let welcome = client.welcome().clone();
        let home_ok = welcome.home.first() == Some(&b'/')
            && welcome.home.len() <= edom_terminal::ptyd::files::PATH_MAX_BYTES
            && edom_terminal::ptyd::files::valid_path(&welcome.home);
        if !home_ok {
            client.close("no home");
            return Err(format!("{host}'s agent has no home"));
        }
        Ok((client, welcome))
    }

    /// The files channel of transport `generation` ended (R25): unless it is gone
    /// already, the connection is lost, and the editor is told.
    fn ended(&self, generation: u64, why: String) {
        let mut state = lock(&self.state);
        if state.generation != generation {
            return;
        }
        let mux_alive = state.mux.as_ref().is_some_and(|m| m.alive());
        let why = state
            .mux
            .as_ref()
            .and_then(|m| m.why())
            .filter(|_| !mux_alive)
            .map(|said| format!("{}: the connection was lost ({said})", self.host()))
            .unwrap_or(why);
        // Only the transport's end loses the connection: a files channel that ended on a
        // live transport leaves it ready for its terminals (R135, R169).
        if matches!(state.phase, ConnectionState::Ready { .. }) && !mux_alive {
            state.phase = ConnectionState::Lost(why.clone());
        }
        state.files = None;
        drop(state);
        self.cond.notify_all();
        let watched = {
            let mut watches = lock(&self.watches);
            let watched = !watches.is_empty();
            watches.clear();
            watched
        };
        if let Some(hub) = self.hub.upgrade() {
            let identity = self.identity.clone();
            hub.post(Box::new(move |ed: &mut Editor| {
                ed.remote_connection_lost(&identity, &why);
                // The transport lives: a new files channel sets the watches again without
                // waiting for a request (R188).
                if mux_alive && watched {
                    ed.remote_files_reopen(&identity);
                }
            }));
        }
    }

    /// Open the files channel again on the live transport, as soon as R169's floor lets
    /// it (within a second); its watches are set again when it is (R188). Blocks: off the
    /// editor's thread.
    pub(crate) fn reopen_files(self: &Arc<Self>) {
        for _ in 0..3 {
            if self.files(false).is_ok() {
                return;
            }
            let alive = lock(&self.state).mux.as_ref().is_some_and(|m| m.alive());
            if !alive {
                return;
            }
            std::thread::sleep(FILES_REOPEN_FLOOR);
        }
    }

    /// What the watches whose events were dropped watch, once the second they were
    /// dropped in has ended or a second has passed since the first was dropped (R187,
    /// R195); `None` while neither has.
    pub(crate) fn take_dropped(&self) -> Option<Vec<WatchFor>> {
        let second_over = lock(&self.event_rate).0.elapsed() >= Duration::from_secs(1);
        let waited =
            lock(&self.dropped_at).is_some_and(|at| at.elapsed() >= Duration::from_secs(1));
        if !second_over && !waited {
            return None;
        }
        *lock(&self.dropped_at) = None;
        let ids: Vec<u32> = lock(&self.dropped).drain().collect();
        let watches = lock(&self.watches);
        let targets: Vec<WatchFor> = ids
            .iter()
            .filter_map(|id| watches.get(id).cloned())
            .collect();
        drop(watches);
        let mut cache = lock(&self.cache);
        for target in &targets {
            match target {
                WatchFor::File(p) | WatchFor::Dir(p) => cache.forget(p),
            }
        }
        Some(targets)
    }

    /// A watch said something: the stat cache forgets the file, and the editor looks.
    fn event(&self, watch: u32, what: WatchEvent) {
        let target = lock(&self.watches).get(&watch).cloned();
        let Some(target) = target else {
            return;
        };
        // R43's rate is not trusted: past 10 a second a connection events are dropped,
        // the first dropped going on as an overflow, so that the file is still looked at
        // (R136).
        let what = {
            let mut rate = lock(&self.event_rate);
            if rate.0.elapsed() >= Duration::from_secs(1) {
                *rate = (Instant::now(), 0);
            }
            rate.1 = rate.1.saturating_add(1);
            match rate.1 {
                n if n <= EVENTS_PER_SECOND => what,
                n if n == EVENTS_PER_SECOND + 1 => WatchEvent::Overflow,
                n => {
                    // Dropped, not forgotten: the watch is looked at once the second ends
                    // (R187). The editor is told once a second when that is.
                    lock(&self.dropped).insert(watch);
                    lock(&self.dropped_at).get_or_insert_with(Instant::now);
                    if n == EVENTS_PER_SECOND + 2 {
                        let due = rate.0 + Duration::from_secs(1);
                        if let Some(hub) = self.hub.upgrade() {
                            let identity = self.identity.clone();
                            hub.post(Box::new(move |ed: &mut Editor| {
                                ed.remote_dropped_due(identity, due);
                            }));
                        }
                    }
                    return;
                }
            }
        };
        let path = match &target {
            WatchFor::File(p) | WatchFor::Dir(p) => p.clone(),
        };
        lock(&self.cache).forget(&path);
        if let Some(hub) = self.hub.upgrade() {
            let identity = self.identity.clone();
            hub.post(Box::new(move |ed: &mut Editor| {
                ed.remote_watch_event(&identity, &target, what);
            }));
        }
    }

    /// [`Connection::close`] unless something used the connection after `since`: what a
    /// close for want of use does, so that a terminal attaching meanwhile keeps it. The look
    /// and the close are one step under the state's lock, which every use takes after it
    /// notes the use.
    pub(crate) fn close_unused(&self, since: Instant, why: &str) -> bool {
        {
            let state = lock(&self.state);
            if *lock(&self.last_used) > since {
                return false;
            }
            self.close_locked(state, why);
        }
        true
    }

    /// End the transport (R26, R27): ssh's input ends; programs on the host end with it.
    pub(crate) fn close(&self, why: &str) {
        let state = lock(&self.state);
        self.close_locked(state, why);
    }

    fn close_locked(&self, mut state: MutexGuard<'_, State>, why: &str) {
        // Taken out under the lock and ended after it: ending the files channel tells
        // `ended`, which takes the lock (of a generation that is gone by then).
        let (files, mux, kill) = {
            state.generation += 1;
            state.phase = ConnectionState::Idle;
            state.welcome = None;
            let taken = (state.files.take(), state.mux.take(), state.kill.take());
            drop(state);
            taken
        };
        if let Some(files) = files {
            files.close(why);
        }
        if let Some(mux) = mux {
            mux.close();
        }
        if let Some(kill) = kill {
            kill();
        }
        lock(&self.cache).clear();
        lock(&self.watches).clear();
        *lock(&self.paths) = None;
        lock(&self.which).clear();
        self.cond.notify_all();
    }

    /// A question of ssh's is open, or is not any more.
    pub(crate) fn set_asking(&self, on: bool) {
        self.asking.store(on, Ordering::Release);
        let mut state = lock(&self.state);
        if let ConnectionState::Connecting { asking } = &mut state.phase {
            *asking = on;
        }
        drop(state);
        if let Some(hub) = self.hub.upgrade() {
            hub.post(state_changed(self.identity.clone()));
        }
    }

    pub(crate) fn hub(&self) -> Option<Arc<Inner>> {
        self.hub.upgrade()
    }
}

impl MuxSource for Connection {
    fn mux(&self) -> io::Result<Arc<Mux>> {
        // `files` and `connect` take the connection by `Arc`: the hub holds it.
        let me = self
            .hub
            .upgrade()
            .and_then(|hub| lock(&hub.conns).get(&self.identity).cloned())
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "cleaned up"))?;
        me.mux_for_terminal()
    }

    fn current(&self) -> Option<Arc<Mux>> {
        lock(&self.state).mux.clone()
    }
}

enum Attempt {
    Ready {
        mux: Arc<Mux>,
        files: FilesClient,
        welcome: Welcome,
    },
    NoAgent {
        mux: Option<Arc<Mux>>,
        why: String,
    },
    Failed(String),
}

fn state_changed(identity: Identity) -> Apply {
    Box::new(move |ed: &mut Editor| ed.remote_state_changed(&identity))
}

/// Why a remote request failed, as the editor says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RemoteError {
    /// The agent said no: its kind and message.
    Fail(FailKind, String),
    /// The connection is not there, or went while the request was out.
    Unreachable(String),
}

impl RemoteError {
    pub(crate) fn message(&self) -> &str {
        match self {
            RemoteError::Fail(_, message) | RemoteError::Unreachable(message) => message,
        }
    }
}

impl From<NoFiles> for RemoteError {
    fn from(no: NoFiles) -> RemoteError {
        RemoteError::Unreachable(no.why)
    }
}

impl From<FilesError> for RemoteError {
    fn from(error: FilesError) -> RemoteError {
        match error {
            FilesError::Fail { kind, message } => RemoteError::Fail(kind, message),
            FilesError::Lost(why) => RemoteError::Unreachable(why),
        }
    }
}

/// Run `work` on a thread of its own, named for remote work (R124).
pub(crate) fn spawn(name: &str, work: impl FnOnce() + Send + 'static) -> bool {
    std::thread::Builder::new()
        .name(format!("edom-remote-{name}"))
        .stack_size(512 * 1024)
        .spawn(work)
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Events that never pause (a build writing into a watched directory) do not put off the
    /// look at the watches whose events were dropped: it comes within two seconds of the
    /// first drop, however each new second begins (R195, D73).
    // spec: platform/remote-files#R195
    #[test]
    fn dropped_watches_are_looked_at_within_two_seconds_under_steady_events() {
        let hub = Hub::default();
        let identity = Identity {
            hops: vec![HopIdentity {
                user: "me".into(),
                host: "devbox".into(),
                port: 22,
            }],
        };
        let hops = vec![Hop {
            method: "ssh".into(),
            user: Some("me".into()),
            host: "devbox".into(),
            port: None,
        }];
        let conn = hub.connection(&identity, &hops).unwrap();
        lock(&conn.watches).insert(7, WatchFor::File(b"/home/me/out".to_vec()));
        let started = Instant::now();
        let mut first_drop = None;
        let looked = loop {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "the dropped watch was never looked at"
            );
            conn.event(7, WatchEvent::Changed);
            if first_drop.is_none() && !lock(&conn.dropped).is_empty() {
                first_drop = Some(Instant::now());
            }
            // The editor looks just after each event, as often as it can.
            if let Some(targets) = conn.take_dropped() {
                if !targets.is_empty() {
                    break Instant::now();
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let first_drop = first_drop.expect("an event was dropped");
        assert!(
            looked.duration_since(first_drop) <= Duration::from_secs(2),
            "looked at {:?} after the drop",
            looked.duration_since(first_drop)
        );
    }

    // spec: platform/remote-files#R9
    #[test]
    fn ssh_g_says_the_user_and_port() {
        let text = "host devbox\nuser me\nhostname 10.0.0.2\nport 2222\nuser other\n";
        let id = parse_ssh_g(text, "devbox").unwrap();
        assert_eq!(id.user, "me");
        assert_eq!(id.port, 2222);
        assert_eq!(parse_ssh_g("port 22\n", "x"), None);
    }

    // spec: platform/remote-files#R13, platform/remote-files#R15
    #[test]
    fn ssh_runs_with_the_host_after_its_options_and_batch_only_in_the_background() {
        let identity = Identity {
            hops: vec![
                HopIdentity {
                    user: "me".into(),
                    host: "jump".into(),
                    port: 2200,
                },
                HopIdentity {
                    user: "me".into(),
                    host: "devbox".into(),
                    port: 22,
                },
            ],
        };
        let args = ssh_args(&identity, "edom-ptyd", true, None).unwrap();
        let at = args.iter().position(|a| a == "--").unwrap();
        assert_eq!(args[at + 1], "devbox");
        assert_eq!(args[at + 2], "edom-ptyd --mux=2");
        assert_eq!(args.len(), at + 3);
        assert!(args.windows(2).any(|w| w == ["-o", "BatchMode=yes"]));
        assert!(args.windows(2).any(|w| w == ["-J", "me@jump:2200"]));
        assert!(args.windows(2).any(|w| w == ["-l", "me"]));
        assert!(!args.iter().any(|a| a == "-p"));
        let owner = ssh_args(&identity, "edom-ptyd", false, None).unwrap();
        assert!(!owner.iter().any(|a| a.contains("BatchMode")));
        assert!(!owner.iter().any(|a| a.contains("ControlMaster")));
        let bad = Identity {
            hops: vec![HopIdentity {
                user: "me".into(),
                host: "a;b".into(),
                port: 22,
            }],
        };
        assert!(ssh_args(&bad, "edom-ptyd", true, None).is_err());
    }

    /// A host that sends watch events without end costs the editor a bounded number of
    /// items: at most 10 a second a connection, and one overflow for what was dropped.
    // spec: platform/remote-files#R136
    #[test]
    fn watch_events_are_bounded_at_the_editor() {
        let hub = Hub::default();
        let identity = Identity {
            hops: vec![HopIdentity {
                user: "me".into(),
                host: "flood".into(),
                port: 22,
            }],
        };
        let hops = vec![Hop {
            method: "ssh".into(),
            user: Some("me".into()),
            host: "flood".into(),
            port: None,
        }];
        let conn = hub.connection(&identity, &hops).unwrap();
        lock(&conn.watches).insert(7, WatchFor::File(b"/var/log/x".to_vec()));
        for _ in 0..100_000 {
            conn.event(7, WatchEvent::Changed);
        }
        let posted = hub.take().len();
        // Ten events, one overflow, and when to look at the watches dropped (R187).
        assert!(posted <= 12, "{posted} items for one second of events");
        assert!(posted >= 1, "the file is looked at");
        assert_eq!(conn.take_dropped(), None, "the second has not ended");
    }

    // spec: platform/remote-files#R77, platform/remote-files#R78
    #[test]
    fn the_stat_cache_is_timed_and_forgets_what_edom_changes() {
        let stat = Stat {
            kind: edom_terminal::ptyd::files::Kind::File,
            len: 1,
            mode: 0o644,
            links: 1,
            uid: 1,
            gid: 1,
            mtime_ns: 1,
            host_time_ns: 1,
            link_target: Vec::new(),
        };
        let mut cache = StatCache::default();
        cache.put(b"/a/b".to_vec(), stat.clone());
        cache.put(b"/a".to_vec(), stat.clone());
        assert!(cache.get(b"/a/b", Some(Duration::from_secs(10))).is_some());
        // `t`: never used.
        assert!(cache.get(b"/a/b", Some(Duration::ZERO)).is_none());
        // `nil`: until forgotten.
        assert!(cache.get(b"/a/b", None).is_some());
        cache.forget(b"/a/b");
        assert!(cache.get(b"/a/b", None).is_none());
        assert!(
            cache.get(b"/a", None).is_none(),
            "its directory is forgotten too"
        );
        for n in 0..(STAT_CACHE_MAX + 10) {
            cache.put(format!("/f{n}").into_bytes(), stat.clone());
        }
        assert_eq!(cache.len(), STAT_CACHE_MAX);
        assert!(cache.get(b"/f0", None).is_none(), "the oldest went first");
    }
}
