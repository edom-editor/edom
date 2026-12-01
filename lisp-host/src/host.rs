//! `LispHost`: the handshake, invoke deadlines and the mapping of Lisp requests onto the core.
//!
//! Everything here runs on the thread that owns the `Editor`. The socket is handled by the
//! threads in `conn`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use edom_api::dispatch::request as req;
use edom_api::host::dispatch;
use edom_core::fs::handle::{DirHandle, RelPath};
use edom_core::package::AFTER_CHANGE_FUNCTIONS;
use edom_core::principal::{OwnerProof, Principal as CorePrincipal};
use edom_core::{
    process_error, BufferId, CommandSpec, Editor, Effect, Grant, GrantKind, HandlerKind, InvokeId,
    LispHook, PackageLoad, Principal, ProcessCommand, ProcessEvent, RemoteInvocation, TxnSource,
    WireError, UNKNOWN_PACKAGE,
};
use edom_protocol::{
    error_kind, CoreToLisp, DecodeError, HookRun, Invoke, LispToCore, ProcessId, RequestId, Value,
    AFTER_CHANGE, MIN_PROTOCOL_VERSION, PROTOCOL_VERSION,
};

use crate::child::{self, ChildGuard};
use crate::conn::{Connection, Incoming, Recv, TooLarge};
use crate::route::{Forward, Mail, Role, POWERED_ID_SPAN, SANDBOX_ID_BASE};
use crate::{GcPause, HostConfig, HostError, InvokeOutcome, Waker, LISP_DEAD, MAX_COMMAND_DEPTH};

/// What `process-start` names: the program, its arguments, directory and environment.
type ProcessSpec = (String, Vec<String>, Option<String>, Vec<(String, String)>);

/// A `process-start` of remote control's eval, held while the owner answers about its grant.
struct HeldStart {
    id: RequestId,
    invoke: Option<InvokeId>,
    spec: ProcessSpec,
    claimed: String,
    grant: Grant,
    /// What it is answered if the owner says no.
    refused: WireError,
}

/// How many brokered fetches one runtime may have under way at once (broker R79).
const MAX_NET_REQUESTS: usize = 8;

/// The longest body a brokered fetch reads: its reply, as a Latin-1 string, fits a frame.
const MAX_NET_BODY: u64 = 4 << 20;

/// How long a brokered fetch may take, connecting and all.
const NET_TIMEOUT: Duration = Duration::from_secs(30);

/// A brokered fetch, checked on the editor's thread: the URL and who it is made for.
struct NetFetch {
    url: edom_core::Url,
    principal: edom_core::net::NetPrincipal,
}

/// Check a brokered fetch of `url` (protocol 24, spec/security/broker.md#R79) for
/// `principal` (`None`, the owner) held to `chain`: an `http:` or `https:` URL, whose host
/// every principal of the chain other than the owner was granted (a package sharing a
/// runtime holds none, R73); a principal that was not is refused `not-granted`, and the
/// owner is asked about it. Every redirect is then checked against the hosts all of them
/// hold.
fn net_request(
    editor: &mut Editor,
    principal: Option<String>,
    chain: Vec<String>,
    url: &str,
) -> Result<NetFetch, WireError> {
    let url = edom_core::Url::parse(url)
        .map_err(|e| WireError::new(error_kind::BAD_MESSAGE, format!("net: {url:?}: {e}")))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(WireError::new(
            error_kind::BAD_MESSAGE,
            format!("net: only http: and https: URLs with a host are fetched, not {url}"),
        ));
    }
    let host = url.host_str().unwrap_or_default().to_owned();
    // A port the scheme does not imply is part of what is granted.
    let target = match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.clone(),
    };
    let mut hosts: Option<Vec<String>> = None;
    let label = principal.clone().unwrap_or_else(|| "the owner".to_owned());
    for who in principal.iter().chain(&chain) {
        let (theirs, any) = editor.grants().net_hosts(who);
        if !any && !edom_core::net::url_host_granted(&url, &theirs) {
            dispatch(
                editor,
                req::AskForGrant {
                    grant: Grant::new(who.as_str(), GrantKind::Net, &target),
                    who: who.clone(),
                },
            );
            return Err(WireError::new(
                edom_core::grants::NOT_GRANTED,
                format!("{who} may not reach {target} (the owner was asked)"),
            ));
        }
        if !any {
            hosts = Some(match hosts {
                None => theirs,
                Some(held) => held
                    .into_iter()
                    .filter(|h| theirs.iter().any(|t| t.eq_ignore_ascii_case(h)))
                    .collect(),
            });
        }
    }
    let principal = edom_core::net::NetPrincipal::Package {
        package: label,
        any: hosts.is_none(),
        hosts: hosts.unwrap_or_default(),
    };
    Ok(NetFetch { url, principal })
}

/// Default for [`LispHost::set_pump_slice`].
const DEFAULT_PUMP_SLICE: Duration = Duration::from_millis(4);

/// Process output is sent in pieces of at most this many bytes, so no notification comes
/// near the frame limit.
const PROCESS_PIECE: usize = 1024 * 1024;

/// GC pauses kept when nobody drains them; older ones are dropped first.
const MAX_GC_PAUSES: usize = 1 << 16;

/// The deadline a hook's run names for the Lisp commands it runs (advisory, as every
/// invoke's): nothing waits for a hook's run.
const HOOK_DEADLINE_MS: u64 = 50;

fn log(message: impl std::fmt::Display) {
    edom_protocol::say!("edom-lisp-host: {message}");
}

/// An invoke that has been sent and has not answered `done`.
struct Live {
    command: String,
    /// The effect class the command declared: what it may run and make.
    effect: Effect,
    buffer: BufferId,
    /// The invoke a key or `M-x` started, whose undo step everything below it joins: this
    /// invoke itself unless it serves a `run-command`.
    root: InvokeId,
    /// The invoke whose `run-command` this one serves.
    parent: Option<InvokeId>,
    /// How many `run-command`s deep this invoke is; 0 for one from a key.
    depth: u32,
    deadline_ms: u64,
    /// For an invoke that serves a `run-command`: the request to answer when the invoke is
    /// done, and the buffer whose revision the answer reports.
    serves: Option<(RequestId, BufferId)>,
    /// For the run of a hook's functions (protocol 16, decision 0121): the hook's name.
    /// Nothing waits for it; its requests are served as a command's.
    hook: Option<String>,
    /// For the run of a hook's functions: how many runs of the same hook for the same
    /// buffer caused it (spec/input/settings-hooks-modes.md#R64).
    hook_depth: usize,
    /// The principal other than the owner this invoke runs for (SEC-0091): the guarded
    /// package whose command it is or whose command began the chain it serves, or the
    /// remote-control client. Its requests are made as it, and so are the commands it runs.
    principal: Option<String>,
    /// The other principals of the chain it runs in, besides `principal`: whoever ran the
    /// commands that ran it (spec/security/principals.md#R62). Its requests are held to
    /// what each of them may do as well.
    chain: Vec<String>,
    /// For an invoke that serves a `run-command` of another runtime (SEC-0150): the
    /// request to answer there when it is done, the buffer the answer reports, and which
    /// runtime asked.
    forwarded: Option<(RequestId, BufferId, Role)>,
    /// Its requests are whose their package says, and nobody's when they name none
    /// (spec/security/principals.md#R57): the run of a hook's functions, whose functions
    /// are many packages', and remote control's `eval`, which runs the client's code inside
    /// the owner's plumbing. The invoke itself proves no principal for them.
    by_function: bool,
    /// The core's principal of the request that sent it (`RemoteInvocation::principal`):
    /// the owner's requests it makes carry that proof (a front-end key's, R80), remote
    /// control's the request it serves (spec/security/principals.md#R76).
    started_by: CorePrincipal,
    /// It runs a function of the registry (protocol 26, decision 0184): the request it
    /// serves is a `call`, answered with the function's value.
    function: bool,
    /// The core's call ([`Editor::take_function_calls`]) it answers when it is done: a
    /// call from Rust (`Ed::call`) of this runtime's function.
    core_call: Option<u64>,
}

impl Live {
    /// The run of hook `event`'s functions with `buffer` current: an invoke of its own,
    /// held to `external` (decision 0121), whose requests are made as the package of the
    /// function that makes them.
    fn hook_run(event: &str, buffer: BufferId, id: InvokeId) -> Live {
        Live {
            command: event.to_owned(),
            effect: Effect::External,
            buffer,
            root: id,
            parent: None,
            depth: 0,
            deadline_ms: HOOK_DEADLINE_MS,
            serves: None,
            hook: Some(event.to_owned()),
            hook_depth: 0,
            // Each function's requests carry its package, which they are made as; a
            // request that names none is nobody's (R57).
            principal: None,
            chain: Vec::new(),
            forwarded: None,
            by_function: true,
            // A hook's run is no event of the owner's (minibuffer R76): its owner's
            // requests are his runtime's.
            started_by: CorePrincipal::Owner(OwnerProof::owner_runtime()),
            function: false,
            core_call: None,
        }
    }
}

/// A runtime spawned by [`LispHost::start`] and not yet connected. Dropping it kills the
/// runtime.
pub struct StartingHost {
    spawned: child::Spawned,
    deadline: Instant,
    /// Which runtime it is, and the queues it shares with the other.
    mail: Mail,
    /// The package names of the init files and packages, set before the handshake.
    packages: HashSet<String>,
    /// The package names of the init files alone: what may run commands while it loads.
    init_packages: HashSet<String>,
    /// The package with powers whose runtime this is (spec/security/principals.md#R73).
    alone: Option<String>,
}

impl StartingHost {
    /// Wait for the runtime to connect and finish the handshake, serving into `editor` the
    /// commands and bindings its init files define, as [`LispHost::spawn`] does.
    pub fn finish(self, editor: &mut Editor) -> Result<LispHost, HostError> {
        let (child, stream) = self.spawned.accept(self.deadline)?;
        // From here on dropping the host kills the child.
        let mut host = LispHost::over(stream, Some(child), self.mail)?;
        for name in &self.packages {
            host.mail.note_package(name);
        }
        host.packages = Some(self.packages);
        host.alone = self.alone;
        // The init files' packages are the owner's code; every other is guarded (SEC-0091).
        // The sandbox has none, and says nothing of whose packages are the owner's.
        if host.role() == Role::Owner {
            editor.set_owner_packages(self.init_packages.iter().cloned());
        }
        host.init_packages = Some(self.init_packages);
        host.handshake(editor, self.deadline)?;
        Ok(host)
    }

    /// [`StartingHost::finish`] for a sandbox started with nothing to load
    /// (spec/security/broker.md#R62): no editor is needed, since a runtime given no file
    /// sends nothing between `hello` and `ready`, so this may run on a thread of its own
    /// while the editor goes on. Anything else before `ready` fails the start.
    pub(crate) fn finish_bare(self) -> Result<LispHost, HostError> {
        let (child, stream) = self.spawned.accept(self.deadline)?;
        let mut host = LispHost::over(stream, Some(child), self.mail)?;
        for name in &self.packages {
            host.mail.note_package(name);
        }
        host.packages = Some(self.packages);
        host.init_packages = Some(self.init_packages);
        host.alone = self.alone;
        host.exchange_hello(self.deadline)?;
        match host.startup_message(self.deadline, "ready")? {
            Ok(LispToCore::Ready) => {
                host.ready = true;
                Ok(host)
            }
            Ok(other) => Err(HostError::Handshake(format!(
                "the sandbox sent {} before ready, with nothing to load",
                other.to_sexp()
            ))),
            Err(error) => Err(HostError::Handshake(format!("expected ready: {error}"))),
        }
    }
}

/// A connection to a Lisp runtime.
pub struct LispHost {
    /// The chain the next request was said to be made in, by its id (protocol 22).
    next_chain: Option<(RequestId, Vec<String>)>,
    /// The chain of the request being served: principals other than the owner it is held
    /// to (spec/security/principals.md#R66).
    request_chain: Vec<String>,
    conn: Connection,
    child: Option<ChildGuard>,
    runtime: String,
    next_invoke: InvokeId,
    /// The invocation `invoke` is currently waiting for.
    foreground: Option<InvokeId>,
    background: Vec<InvokeId>,
    /// Background invocations that finished and have not been returned by `pump` yet.
    completed: Vec<(InvokeId, Result<(), WireError>)>,
    /// Calls from Rust of this runtime's functions that ended with the runtime, to answer
    /// in the core once the host has the editor again.
    calls_ended: Vec<(u64, WireError)>,
    gc_pauses: VecDeque<GcPause>,
    /// Why the connection is unusable, once it is.
    dead: Option<String>,
    pump_slice: Duration,
    /// The runtime asked for `after-change` hooks.
    hooks: bool,
    /// It asked for every `after-change` hook, not for named handlers (before version 11).
    whole_after_change: bool,
    /// Every invoke that has not answered `done`: the foreground one, those in the
    /// background, and those that serve a `run-command` of one of them.
    live: HashMap<InvokeId, Live>,
    /// Requests served since the connection opened.
    requests: u64,
    /// Messages sent to the runtime, for counting what a keystroke costs (decision 0118).
    sent: u64,
    /// The protocol version the runtime spoke in `hello`.
    protocol: i64,
    /// The processes this runtime started that have not been reported ended.
    processes: HashSet<ProcessId>,
    /// The principal each of them was started for (`None`: the owner's): a guarded package
    /// or remote control writes to, closes and kills only its own
    /// (spec/platform/processes.md#R76).
    process_principals: HashMap<ProcessId, Option<String>>,
    /// Remote control's eval asked to start a program the owner is being asked about: its
    /// `process-start` is answered once they answer (decision 0092).
    held_starts: Vec<HeldStart>,
    /// The packages this host had the runtime load, by the names the runtime gives them
    /// ([`package_name`]): a package the runtime names that is not one of them is
    /// [`UNKNOWN_PACKAGE`]. `None` over a connected stream (fake peers): every name goes.
    packages: Option<HashSet<String>>,
    /// The init files' packages (the owner's code and edom's own, not guarded packages),
    /// which may run native commands outside a command while the runtime loads them
    /// (protocol 6). `None` over a connected stream: every package may.
    init_packages: Option<HashSet<String>>,
    /// `ready` has arrived: the init files are loaded.
    ready: bool,
    /// An init file opened a prompt before `ready`: the handshake ended without it.
    prompted_at_startup: bool,
    /// The invokes a key started that wait for the owner to answer a prompt, with what is
    /// left of their budget (decision 0075).
    waiting: HashMap<InvokeId, Duration>,
    /// The Lisp prompts open or queued for an answer: request -> the invoke a key started.
    asked: HashMap<RequestId, InvokeId>,
    /// A prompt was opened for the invoke being waited for, while serving its requests.
    prompted: bool,
    /// The waiting invokes whose prompt was answered, for [`LispHost::resume`].
    answered: Vec<InvokeId>,
    /// Packages the runtime was asked to load (`load-package`) and has not said it loaded:
    /// while one loads, the init files' `#:config` code for it runs (decision 0082), and may
    /// run native commands as the init files do while they load.
    loading_packages: HashSet<String>,
    /// Which runtime this is, and the queues it shares with the other (SEC-0150).
    mail: Mail,
    /// Why packages `use-package` fetched are not loaded here, if they are not: the
    /// sandbox is on and is not running (spec/security/broker.md#R49).
    refuse_loads: Option<String>,
    /// The thread that makes the brokered file requests this host checked, in the order they
    /// came, and sends each reply when it is done (spec/security/broker.md#R68). Started at
    /// the first request.
    /// Each request is resolved and its grant checked on the worker, just before it is
    /// made (R75, R76); the flag stops the worker making any more when the runtime ends.
    file_worker: Option<FileWorker>,
    /// The grants the file worker found missing, for the owner to be asked about on the
    /// editor's thread (broker R24).
    file_asks: Arc<Mutex<Vec<(Grant, String)>>>,
    /// The other runtime's forwards running here that were cancelled because it ended
    /// (spec/security/broker.md#R72): each is cancelled once.
    cancelled_forwards: HashSet<InvokeId>,
    /// `library-approval` queries waiting for the owner's answer (protocol 23,
    /// spec/security/principals.md#R72): the request and the library's path.
    library_asks: Vec<(RequestId, String)>,
    /// The package with powers this runtime is the runtime of (spec/security/principals.md
    /// #R73): every request on its connection is that package's.
    alone: Option<String>,
    /// The brokered fetches under way (protocol 24, broker R79), at most
    /// [`MAX_NET_REQUESTS`] at once.
    net_in_flight: Arc<std::sync::atomic::AtomicUsize>,
    /// The packages this runtime loads as another's library (the packages a package with
    /// powers needs, loaded in its runtime too): their `package-loaded` is not the
    /// package's load, which the runtime that holds them as themselves answers.
    copies: HashSet<String>,
    /// The packages the shared sandbox holds only as copies, for the packages there that
    /// need them: names it never acts as (spec/security/principals.md#R87). A request
    /// naming one is made for its invoke's principal, never for that package.
    copied_in: HashSet<String>,
}

/// The name the runtime gives the package it loads from `file`: relative to `root` with
/// `/` when it is inside, else the whole path (`lisp/runtime/source-path.rkt`).
pub(crate) fn package_name(root: &std::path::Path, file: &std::path::Path) -> String {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_owned());
    let file = file.canonicalize().unwrap_or_else(|_| file.to_owned());
    match file.strip_prefix(&root) {
        Ok(rest) if !rest.as_os_str().is_empty() => rest
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/"),
        _ => file.to_string_lossy().into_owned(),
    }
}

impl LispHost {
    /// Spawn the Racket runtime, complete the handshake and apply the `define-command` and
    /// `bind-key` requests it sends before `ready` to `editor`.
    ///
    /// The whole startup shares `config.startup_timeout`. On any error the child is killed and
    /// reaped before this returns.
    pub fn spawn(config: &HostConfig, editor: &mut Editor) -> Result<LispHost, HostError> {
        LispHost::start(config)?.finish(editor)
    }

    /// Spawn the runtime and return without waiting for it: [`StartingHost::finish`]
    /// connects and runs the handshake. A front end does its own startup in between, while
    /// the runtime loads (EN-0010). The startup timeout runs from now.
    pub fn start(config: &HostConfig) -> Result<StartingHost, HostError> {
        LispHost::start_as(config, Mail::alone())
    }

    /// [`LispHost::start`] for one of a session's runtimes (SEC-0150). The sandbox's knows
    /// only the packages it is given: no init file, and not remote control
    /// (spec/security/broker.md#R50).
    pub(crate) fn start_as(config: &HostConfig, mail: Mail) -> Result<StartingHost, HostError> {
        let deadline = Instant::now() + config.startup_timeout;
        // Remote control's eval runtime holds one principal, remote control's (R71).
        if mail.role() == Role::Eval {
            return Ok(StartingHost {
                spawned: child::spawn(config, Role::Eval)?,
                deadline,
                mail,
                packages: std::iter::once(edom_core::REMOTE_CONTROL.to_owned()).collect(),
                init_packages: HashSet::new(),
                alone: None,
            });
        }
        if mail.role().holds_packages() {
            let packages = config
                .packages
                .iter()
                .map(|file| package_name(&config.root, file))
                .collect();
            return Ok(StartingHost {
                spawned: child::spawn(config, mail.role())?,
                deadline,
                mail,
                packages,
                init_packages: HashSet::new(),
                alone: None,
            });
        }
        // The names the runtime will give the packages it loads, before anything they say
        // is served (SEC-0071).
        let init_packages: HashSet<String> = config
            .init_files
            .iter()
            .map(|file| package_name(&config.root, file))
            .chain(std::iter::once(package_name(
                &config.root,
                &config.root.join(crate::DEFAULT_INIT),
            )))
            .collect();
        // The owner's runtime holds the init files and nothing guarded: no `--package` file
        // (they run in the sandbox) and not remote control, whose eval has a runtime of its
        // own (spec/security/principals.md#R70, R71).
        if !config.packages.is_empty() {
            return Err(HostError::Spawn(std::io::Error::other(
                "the owner's runtime loads no guarded package: --package files run in the \
                 sandbox (spec/security/principals.md#R70)",
            )));
        }
        let packages = init_packages.iter().cloned().collect();
        Ok(StartingHost {
            spawned: child::spawn(config, Role::Owner)?,
            deadline,
            mail,
            packages,
            init_packages,
            alone: None,
        })
    }

    /// [`LispHost::start_as`] for the runtime of package `package`, which holds powers
    /// (spec/security/principals.md#R73): `mail`'s role is [`Role::Powered`], and every
    /// request on its connection is `package`'s, whatever it names.
    pub(crate) fn start_alone(
        config: &HostConfig,
        mail: Mail,
        package: &str,
    ) -> Result<StartingHost, HostError> {
        if !matches!(mail.role(), Role::Powered(_)) {
            return Err(HostError::Spawn(std::io::Error::other(
                "a package with powers runs in a runtime of its own",
            )));
        }
        let mut starting = LispHost::start_as(config, mail)?;
        starting.packages.insert(package.to_owned());
        starting.alone = Some(package.to_owned());
        Ok(starting)
    }

    /// Like [`LispHost::spawn`] but over an already connected stream: for fake peers in
    /// tests only. It knows no init files, so every package is taken as the owner's
    /// ([`Editor::set_every_package_owner_for_tests`]); a real runtime is started with
    /// [`LispHost::start`], whose packages fail closed (spec/security/principals.md#R39).
    pub fn from_stream(
        stream: UnixStream,
        editor: &mut Editor,
        startup_timeout: Duration,
    ) -> Result<LispHost, HostError> {
        editor.set_every_package_owner_for_tests();
        let deadline = Instant::now() + startup_timeout;
        let mut host = LispHost::over(stream, None, Mail::alone())?;
        host.handshake(editor, deadline)?;
        Ok(host)
    }

    /// [`LispHost::from_stream`] as one of a session's two runtimes, for tests of the
    /// routing between them: `sandbox` makes it the sandbox's, knowing only `packages`.
    #[doc(hidden)]
    pub fn from_stream_as(
        stream: UnixStream,
        editor: &mut Editor,
        startup_timeout: Duration,
        mail: crate::route::MailSide,
        packages: &[&str],
    ) -> Result<LispHost, HostError> {
        let deadline = Instant::now() + startup_timeout;
        let mut host = LispHost::over(stream, None, mail.0)?;
        if host.role().holds_packages() {
            for name in packages {
                host.mail.note_package(name);
            }
            host.packages = Some(packages.iter().map(|p| (*p).to_owned()).collect());
            host.init_packages = Some(HashSet::new());
            // A package with powers' runtime is its first package's.
            if matches!(host.role(), Role::Powered(_)) {
                host.alone = packages.first().map(|p| (*p).to_owned());
            }
        } else {
            editor.set_every_package_owner_for_tests();
        }
        host.handshake(editor, deadline)?;
        Ok(host)
    }

    pub(crate) fn over(
        stream: UnixStream,
        child: Option<ChildGuard>,
        mail: Mail,
    ) -> Result<LispHost, HostError> {
        // The sandbox's invokes are numbered from the base, so that an invoke id names one
        // runtime's invoke whichever host it is given to (spec/security/broker.md#R64).
        let first_invoke = mail.role().id_base().max(1);
        Ok(LispHost {
            next_chain: None,
            request_chain: Vec::new(),
            conn: Connection::start(stream).map_err(HostError::Spawn)?,
            child,
            runtime: String::new(),
            next_invoke: first_invoke,
            foreground: None,
            background: Vec::new(),
            completed: Vec::new(),
            calls_ended: Vec::new(),
            gc_pauses: VecDeque::new(),
            dead: None,
            pump_slice: DEFAULT_PUMP_SLICE,
            hooks: false,
            whole_after_change: false,
            live: HashMap::new(),
            requests: 0,
            sent: 0,
            protocol: PROTOCOL_VERSION,
            processes: HashSet::new(),
            process_principals: HashMap::new(),
            held_starts: Vec::new(),
            packages: None,
            init_packages: None,
            ready: false,
            prompted_at_startup: false,
            waiting: HashMap::new(),
            asked: HashMap::new(),
            prompted: false,
            answered: Vec::new(),
            loading_packages: HashSet::new(),
            mail,
            refuse_loads: None,
            file_worker: None,
            file_asks: Arc::default(),
            cancelled_forwards: HashSet::new(),
            library_asks: Vec::new(),
            alone: None,
            copies: HashSet::new(),
            copied_in: HashSet::new(),
            net_in_flight: Arc::default(),
        })
    }

    /// For tests over fake peers: the packages this host's runtime holds, as a start
    /// with them would know them (the owner's: its init files).
    pub(crate) fn set_packages_for_tests(&mut self, names: &[&str]) {
        for name in names {
            self.mail.note_package(name);
        }
        // A package with powers' runtime is its first package's (R73).
        if matches!(self.role(), Role::Powered(_)) {
            self.alone = names.first().map(|n| (*n).to_owned());
        }
        let names: HashSet<String> = names.iter().map(|n| (*n).to_owned()).collect();
        self.init_packages = Some(match self.role() {
            Role::Owner => names.clone(),
            _ => HashSet::new(),
        });
        self.packages = Some(names);
    }

    /// For tests: a hook's run with id `id` is live, as the host makes one when it sends
    /// the run of `event`'s functions.
    #[cfg(test)]
    pub(crate) fn insert_hook_run_for_tests(
        &mut self,
        id: InvokeId,
        event: &str,
        buffer: BufferId,
    ) {
        self.live.insert(id, Live::hook_run(event, buffer, id));
    }

    /// Which runtime this host connects to.
    pub fn role(&self) -> Role {
        self.mail.role()
    }

    /// The principal a request is made for when nothing names one: the connection's
    /// (spec/security/principals.md#R69). `None`, the owner, for the owner's runtime, which
    /// holds only his code; remote control for its eval runtime; never the owner for the
    /// sandbox (spec/security/broker.md#R50).
    fn floor(&self) -> Option<String> {
        match self.role() {
            Role::Owner => None,
            Role::Sandbox => Some(UNKNOWN_PACKAGE.to_owned()),
            Role::Eval => Some(edom_core::REMOTE_CONTROL.to_owned()),
            Role::Powered(_) => Some(
                self.alone
                    .clone()
                    .unwrap_or_else(|| UNKNOWN_PACKAGE.to_owned()),
            ),
        }
    }

    /// The package with powers whose runtime this is, if it is one (R73).
    pub fn alone(&self) -> Option<&str> {
        self.alone.as_deref()
    }

    /// Why a message from this connection is refused before it is served, if it is
    /// (spec/security/principals.md#R69, R71). The owner's runtime holds no guarded code
    /// (R70), so a package it names that would be a guarded principal is a claim it
    /// cannot make: refused, never served as that package nor as the owner. Remote
    /// control's eval runtime may query, edit, ask, run commands and programs and read
    /// files, and define nothing but its one command.
    fn refused_by_connection(&self, editor: &Editor, message: &LispToCore) -> Option<WireError> {
        match self.role() {
            Role::Sandbox => None,
            // The runtime of a package with powers is that package's (R73): it may name
            // the package and the packages it holds as its libraries, which label what it
            // defines, and no other; whatever it names, its requests are the package's.
            Role::Powered(_) => message
                .package_claims()
                .into_iter()
                .find(|name| !self.holds_package(name))
                .map(|name| {
                    log(format_args!(
                        "refused the runtime of {}'s request naming {name}",
                        self.alone.as_deref().unwrap_or(UNKNOWN_PACKAGE)
                    ));
                    WireError::new(
                        error_kind::EFFECT_DENIED,
                        format!(
                            "the runtime of {} holds only that package and may not name {name}",
                            self.alone.as_deref().unwrap_or(UNKNOWN_PACKAGE)
                        ),
                    )
                }),
            Role::Owner => message
                .package_claims()
                .into_iter()
                .find(|name| {
                    editor
                        .principal_of_package(&self.known_package(Some((*name).to_owned())))
                        .is_some()
                })
                .map(|name| {
                    log(format_args!(
                        "refused the owner's runtime's request naming {name}"
                    ));
                    WireError::new(
                        error_kind::EFFECT_DENIED,
                        format!(
                            "the owner's runtime holds only the owner's code and may not name \
                             {name}: guarded packages run in the sandbox"
                        ),
                    )
                }),
            Role::Eval => {
                let allowed = match message {
                    LispToCore::DefineCommand { name, .. } => {
                        name == edom_core::remote_control::REMOTE_EVAL
                            && editor.command(name).is_none()
                    }
                    LispToCore::Ops { .. }
                    | LispToCore::Query { .. }
                    | LispToCore::ReadFromMinibuffer { .. }
                    | LispToCore::RunCommand { .. }
                    | LispToCore::Call { .. }
                    | LispToCore::ProcessStart { .. }
                    | LispToCore::ProcessSend { .. }
                    | LispToCore::ProcessClose { .. }
                    | LispToCore::ProcessKill { .. }
                    | LispToCore::File { .. }
                    | LispToCore::Net { .. }
                    | LispToCore::AccessRefused { .. }
                    | LispToCore::Chain { .. }
                    | LispToCore::Message { .. }
                    | LispToCore::GcPause { .. }
                    | LispToCore::Done { .. }
                    | LispToCore::Hello { .. }
                    | LispToCore::Ready => true,
                    _ => false,
                };
                (!allowed).then(|| {
                    log(format_args!(
                        "refused remote control's eval runtime's {}",
                        message.to_sexp()
                    ));
                    WireError::new(
                        error_kind::EFFECT_DENIED,
                        "remote control may query, edit and run commands, not leave code behind \
                         (decision 0070)",
                    )
                })
            }
        }
    }

    /// Whether this host's runtime holds package `name`: the sandbox holds the packages
    /// it was given and those it was asked to load.
    pub fn holds_package(&self, name: &str) -> bool {
        self.packages.as_ref().is_some_and(|p| p.contains(name))
    }

    /// Refuse, from now on, the loads of packages `use-package` fetched, saying `why`
    /// (spec/security/broker.md#R49): the sandbox is on and is not running.
    pub fn refuse_package_loads(&mut self, why: impl Into<String>) {
        self.refuse_loads = Some(why.into());
    }

    /// A refusal of the sandbox's: a request naming what is the owner's (an id below the
    /// base, a principal it does not hold) (spec/security/broker.md#R50).
    fn foreign(&self, what: impl std::fmt::Display) -> WireError {
        log(format_args!("refused the sandbox's request: {what}"));
        WireError::new(
            error_kind::EFFECT_DENIED,
            format!("the sandboxed runtime may not name {what}: it is another runtime's"),
        )
    }

    /// For the sandbox: `id` must be one of its own (spec/security/broker.md#R64).
    fn check_own_id(&self, id: u64, what: &str) -> Result<(), WireError> {
        match self.role().sandboxed() && !self.role().owns_id(id) {
            true => Err(self.foreign(format_args!("{what} {id}"))),
            false => Ok(()),
        }
    }

    /// The package the runtime named, if it is one this host loaded; else
    /// [`UNKNOWN_PACKAGE`].
    /// Whether the code of `package` (as the runtime names it; `None`, the owner's) may
    /// bind, unbind or label `key` in `layer`: a guarded package only in its own keymaps
    /// ([`Editor::package_may_bind`]).
    ///
    /// Inside an invoke the principal is the invoke's (R9, R10), as for batches and prompts
    /// (`request_principal`): an owner's command a guarded package runs binds as the package
    /// (spec/security/principals.md#R48).
    fn may_bind(
        &self,
        editor: &Editor,
        invoke: Option<InvokeId>,
        package: Option<String>,
        layer: &str,
        key: &str,
        command: Option<&str>,
    ) -> Result<(), WireError> {
        match self.binding_principal(editor, invoke, package)? {
            Some(principal) => editor.package_may_bind(&principal, layer, key, command),
            None => Ok(()),
        }
    }

    /// The principal a key binding or advice is made for: the invoke's when the runtime
    /// names one it runs, else the package it names; `None` for the owner's code. One
    /// that names an invoke that has ended is refused: the invoke proves nothing then,
    /// and the package it names is not to decide it (spec/security/principals.md#R65).
    fn binding_principal(
        &self,
        editor: &Editor,
        invoke: Option<InvokeId>,
        package: Option<String>,
    ) -> Result<Option<String>, WireError> {
        self.refuse_ended(invoke)?;
        Ok(self.principal_of(editor, invoke, package))
    }

    /// Refuse a request that names an invoke that is not running (R40, R57, R65).
    fn refuse_ended(&self, invoke: Option<InvokeId>) -> Result<(), WireError> {
        match invoke {
            Some(invoke) if !self.live.contains_key(&invoke) => Err(WireError::new(
                error_kind::NOT_RUNNING,
                format!("a request for invoke {invoke}, which is not running"),
            )),
            _ => Ok(()),
        }
    }

    /// The principal of the package the runtime names outside an invoke: `None` for the
    /// owner's code; in the sandbox never the owner (R50).
    fn package_principal(&self, editor: &Editor, package: Option<String>) -> Option<String> {
        self.principal_of(editor, None, package)
    }

    /// The core's principal for a request this host decided is `name`'s (`None`, the
    /// owner's runtime's), made for invoke `invoke` if it names one: the owner with the
    /// proof the invoke was started with (a front-end key's) or his runtime's; remote
    /// control serving the request its invoke serves; a package; nobody
    /// (spec/security/principals.md#R75, R76).
    fn core_principal(&self, name: Option<String>, invoke: Option<InvokeId>) -> CorePrincipal {
        let started_by = invoke
            .and_then(|id| self.live.get(&id))
            .map(|live| &live.started_by);
        match name {
            None => CorePrincipal::Owner(
                started_by
                    .and_then(CorePrincipal::owner_proof)
                    .copied()
                    .unwrap_or_else(OwnerProof::owner_runtime),
            ),
            Some(name) => match CorePrincipal::named(&name) {
                CorePrincipal::RemoteControl(_) => {
                    CorePrincipal::RemoteControl(started_by.and_then(CorePrincipal::remote_request))
                }
                other => other,
            },
        }
    }

    /// The principal a request is made for, from the connection it came on
    /// (spec/security/principals.md#R69, SEC-0168 step 1): `None`, the owner, only on the
    /// owner's runtime's connection.
    ///
    /// - Remote control's eval runtime: remote control, always (R71).
    /// - The owner's runtime: the owner, unless the owner's code runs for another principal
    ///   by the host's record (an invoke that principal began, R10) or by its own word
    ///   (a chain it was left in, R66), which only holds it to less. It names no guarded
    ///   package: such a request is refused by the connection (`refused_by_connection`).
    /// - The sandbox: a package it holds acts as itself, whatever runs it; else a live
    ///   invoke's principal; else `(unknown)`, with no rights (R53, R57).
    fn principal_of(
        &self,
        editor: &Editor,
        invoke: Option<InvokeId>,
        package: Option<String>,
    ) -> Option<String> {
        // Remote control's eval runtime is remote control's, and the runtime of a package
        // with powers that package's, whatever it names or runs (R71, R73): an invoke
        // another principal began holds it to less through the chain (`chain_of`), never
        // makes it another.
        if matches!(self.role(), Role::Eval | Role::Powered(_)) {
            return self.floor();
        }
        // The owner's runtime holds only the owner's code (R69, R70): what it names is a
        // label (a name of a guarded principal is refused before this, by the connection).
        // Its request is the owner's unless the owner's code runs for another principal:
        // an invoke another principal began (the host's record of it), or work it left in
        // that principal's chain, which it says so itself to hold itself to less (R66).
        if self.role() == Role::Owner {
            if let Some(first) = self.request_chain.first() {
                return Some(first.clone());
            }
            return match invoke.and_then(|id| self.live.get(&id)) {
                Some(live) if !live.by_function => live.principal.clone(),
                _ => None,
            };
        }
        // A copy held for the packages that need it names no one: its code runs for
        // whoever's invoke called it (R87).
        let package = package.filter(|p| !self.copied_in.contains(p));
        let named = package.map(|p| self.known_package(Some(p)));
        if let Some(principal) = named
            .as_deref()
            .and_then(|p| editor.principal_of_package(p))
        {
            return Some(principal);
        }
        // The sandbox: a package it holds acts as itself; else its live invoke's principal;
        // else nobody's. Its chain adds to what holds a request (`chain_of`) and never says
        // whose it is.
        match invoke.and_then(|id| self.live.get(&id)) {
            Some(live) if !live.by_function => live.principal.clone().or_else(|| self.floor()),
            _ => Some(UNKNOWN_PACKAGE.to_owned()),
        }
    }

    /// The other principals a request is held to besides [`LispHost::principal_of`]'s
    /// (spec/security/principals.md#R62): every principal of the chain of the live invoke
    /// it names, unless that invoke's requests are each function's (a hook's run, remote
    /// control's `eval`). Empty for the owner's own chain.
    fn chain_of(
        &self,
        editor: &Editor,
        invoke: Option<InvokeId>,
        package: Option<String>,
    ) -> (Option<String>, Vec<String>) {
        let principal = self.principal_of(editor, invoke, package);
        let mut links: Vec<&String> = self.request_chain.iter().collect();
        if let Some(live) = invoke.and_then(|id| self.live.get(&id)) {
            if !live.by_function {
                links.extend(live.principal.iter().chain(&live.chain));
            }
        }
        let mut chain = Vec::new();
        for link in links {
            if principal.as_deref() != Some(link.as_str()) && !chain.contains(link) {
                chain.push(link.clone());
            }
        }
        (principal, chain)
    }

    /// The principals a `chain` notification names that hold the request to anything: not
    /// the owner's packages, each once. In the sandbox none is taken as the principal a
    /// request is for ([`LispHost::principal_of`] reads them only in the owner's runtime);
    /// there they only add to what holds it.
    fn chain_links(&self, editor: &Editor, principals: Vec<String>) -> Vec<String> {
        let mut links: Vec<String> = Vec::new();
        for link in principals {
            if editor.principal_of_package(&link).is_some() && !links.contains(&link) {
                links.push(link);
            }
        }
        links
    }

    /// Every principal other than the owner invoke `live` runs for: its own first.
    fn live_links(live: &Live) -> Vec<String> {
        let mut links: Vec<String> = live.principal.iter().cloned().collect();
        for link in &live.chain {
            if !links.contains(link) {
                links.push(link.clone());
            }
        }
        links
    }

    fn known_package(&self, claimed: Option<String>) -> String {
        known_package_of(claimed, self.packages.as_ref())
    }

    /// Tell the runtime what the owner granted its packages since the last call: the
    /// network and files, which its guards enforce (protocol version 5).
    fn send_grants(&mut self, editor: &mut Editor) {
        let grants = self.mail.take_new_grants(editor);
        if self.protocol < 5 || self.dead.is_some() {
            return;
        }
        for (grant, always) in grants {
            // The runtime's guards hold the network and files; the core holds the rest
            // (programs, trust in a package's code, commands).
            if !matches!(grant.kind, GrantKind::Net | GrantKind::File) {
                continue;
            }
            // A package that shares the sandbox holds no power the core honours: its
            // guard is not to allow one either (spec/security/broker.md#R86).
            if editor.grants().is_shared(&grant.package) {
                continue;
            }
            self.send(&CoreToLisp::Grant {
                package: grant.package,
                kind: grant.kind.as_str().to_owned(),
                target: grant.target,
                always,
            });
        }
    }

    // ----- handshake -----------------------------------------------------------------------

    fn handshake(&mut self, editor: &mut Editor, deadline: Instant) -> Result<(), HostError> {
        self.exchange_hello(deadline)?;
        loop {
            match self.startup_message(deadline, "ready")? {
                Ok(LispToCore::Ready) => {
                    self.on_ready(editor);
                    return Ok(());
                }
                message => {
                    if let Some((id, _)) = self.serve(editor, message) {
                        log(format_args!("ignoring done for invoke {id} before ready"));
                    }
                    if let Some(reason) = &self.dead {
                        return Err(HostError::Handshake(reason.clone()));
                    }
                    // An init file asks the owner something (decision 0094): the editor
                    // must run for them to answer, so the handshake ends now. The rest of
                    // the init files load after the answer, and `ready` is served then.
                    if self.prompted_at_startup {
                        return Ok(());
                    }
                }
            }
        }
    }

    /// `hello` and the `welcome` that answers it.
    fn exchange_hello(&mut self, deadline: Instant) -> Result<(), HostError> {
        match self.startup_message(deadline, "hello")? {
            Ok(LispToCore::Hello { protocol, runtime }) => {
                if !(MIN_PROTOCOL_VERSION..=PROTOCOL_VERSION).contains(&protocol) {
                    // Say which version this side speaks, so the runtime can report the
                    // mismatch itself, then close: dropping the host closes the socket.
                    self.send(&CoreToLisp::Welcome {
                        protocol: PROTOCOL_VERSION,
                    });
                    self.conn
                        .flush(deadline.min(Instant::now() + Duration::from_millis(200)));
                    return Err(HostError::Handshake(format!(
                        "the runtime speaks protocol {protocol}, this host speaks {PROTOCOL_VERSION}"
                    )));
                }
                self.runtime = runtime;
                self.protocol = protocol;
            }
            Ok(other) => {
                return Err(HostError::Handshake(format!(
                    "expected hello, got {}",
                    other.to_sexp()
                )))
            }
            Err(error) => return Err(HostError::Handshake(format!("expected hello: {error}"))),
        }
        // An older runtime is answered in its own version: it never sends what is newer.
        self.send(&CoreToLisp::Welcome {
            protocol: self.protocol,
        });
        Ok(())
    }

    /// `ready`: the init files have loaded. Settings they no longer set go back to their
    /// defaults, and what they declared with use-package is fetched, trusted and loaded.
    fn on_ready(&mut self, editor: &mut Editor) {
        self.ready = true;
        // The sandbox loads no init file: what `ready` means for the owner's settings and
        // use-package is the owner's runtime's to say; nor does remote control's.
        if self.role().sandboxed() {
            return;
        }
        // Settings the old init files set and these did not go back to their defaults
        // (`reload-init`, decision 0053).
        let reset = editor.init_settings_loaded();
        if !reset.is_empty() {
            log(format_args!(
                "reset to their defaults: {}",
                reset.join(", ")
            ));
        }
        // What the init files declared with use-package: fetched, trusted, loaded
        // (decision 0065).
        editor.use_packages_init_loaded();
        // With a sandbox the session hands the loads to it (SEC-0150).
        if !self.mail.shared() {
            self.send_package_loads(editor);
        }
    }

    /// Whether `ready` has arrived: the init files have loaded. It is `false` after
    /// [`LispHost::spawn`] only while an init file waits for the owner to answer a prompt
    /// (decision 0094).
    pub fn is_ready(&self) -> bool {
        self.ready
    }

    fn startup_message(
        &mut self,
        deadline: Instant,
        waiting_for: &str,
    ) -> Result<Result<LispToCore, DecodeError>, HostError> {
        match self.conn.recv_deadline(deadline) {
            Recv::Item(Incoming::Message(message)) => Ok(*message),
            Recv::Item(Incoming::Closed(reason)) => Err(HostError::Handshake(format!(
                "{reason} (while waiting for {waiting_for})"
            ))),
            Recv::TimedOut => Err(HostError::Handshake(format!(
                "timed out waiting for {waiting_for}"
            ))),
        }
    }

    // ----- invoke and pump -----------------------------------------------------------------

    /// Send `invoke` and serve the command's requests until `done` or until `budget` elapses.
    ///
    /// Returns within `budget` plus the time to finish the one request being served when it
    /// runs out, whatever the peer does.
    pub fn invoke(
        &mut self,
        editor: &mut Editor,
        invocation: RemoteInvocation,
        budget: Duration,
    ) -> InvokeOutcome {
        let deadline = Instant::now() + budget;
        if let Some(error) = self.dead_error() {
            return InvokeOutcome::Failed(error);
        }
        // A setting changed since the last pump is seen by the command (decision 0055).
        self.send_settings(editor);
        let id = self.next_invoke;
        self.next_invoke += 1;
        // Evil's `.`: the edits of this invoke are those of the key that ran it.
        editor.evil_lisp_invoked_for(id, &invocation.command);
        let deadline_ms = u64::try_from(budget.as_micros().div_ceil(1000)).unwrap_or(u64::MAX);
        // A command a remote-control client ran, or a guarded package's: it runs for that
        // principal, and so does every command it runs in turn (SEC-0091).
        // Not remote control's own `eval` command: it is the owner's plumbing, and the
        // client's code inside it says it runs as remote control.
        // Deferred work the session runs for the principal that queued it (a use-package
        // stub another principal ran, R49) runs for that principal too.
        // Remote control's eval runtime runs everything for remote control (R71).
        let started_by = invocation.principal.clone();
        let principal = match &started_by {
            CorePrincipal::RemoteControl(_) => Some(edom_core::REMOTE_CONTROL.to_owned()),
            _ if self.role() == Role::Eval => Some(edom_core::REMOTE_CONTROL.to_owned()),
            other => other
                .guarded_name()
                .or_else(|| command_principal(editor, &invocation.command, &invocation.args)),
        };
        // Remote control's `eval` runs in its own runtime, whose every request is remote
        // control's for as long as it runs, in the background too (R71).
        let by_function = false;
        let principal = principal.or_else(|| self.floor());
        // The chain of the core's request that runs it (deferred work queued in one, a
        // prompt's action): held to each of its principals too (R88).
        let chain: Vec<String> = invocation
            .chain
            .iter()
            .filter(|link| principal.as_deref() != Some(link.as_str()))
            .cloned()
            .collect();
        let live = Live {
            command: invocation.command.clone(),
            effect: declared_effect(editor, &invocation.command),
            buffer: invocation.buffer,
            root: id,
            parent: None,
            depth: 0,
            deadline_ms,
            serves: None,
            hook: None,
            hook_depth: 0,
            principal,
            chain,
            forwarded: None,
            by_function,
            started_by,
            function: false,
            core_call: None,
        };
        let message = CoreToLisp::Invoke(Invoke {
            id,
            command: invocation.command,
            args: invocation.args,
            buffer: invocation.buffer,
            point: invocation.point,
            point_max: invocation.point_max,
            rev: invocation.rev,
            focus: invocation.focus,
            prefix_arg: invocation.prefix_arg,
            deadline_ms,
            request: None,
            advice: self.own_advice(&invocation.advice),
            chain: Self::live_links(&live),
            function: false,
        });
        self.sent += 1;
        if let Err(TooLarge(len)) = self.conn.send(&message) {
            return InvokeOutcome::Failed(WireError::new(
                error_kind::BAD_MESSAGE,
                format!("invoke of {len} bytes exceeds the maximum frame size"),
            ));
        }
        self.live.insert(id, live);
        self.wait_for(editor, id, deadline)
    }

    /// Serve invoke `id`'s requests until it is done, until `deadline`, or until it opens a
    /// prompt and waits for the owner (decision 0075).
    fn wait_for(&mut self, editor: &mut Editor, id: InvokeId, deadline: Instant) -> InvokeOutcome {
        self.foreground = Some(id);
        self.prompted = false;
        let command = self.live.get(&id).map(|live| live.command.clone());
        let outcome = loop {
            // The deadline is checked before every message, so a peer that floods requests
            // cannot hold the caller: at most one request is served past the deadline.
            if !self.conn.wait_uncongested(deadline) {
                break None;
            }
            match self.conn.recv_deadline(deadline) {
                Recv::TimedOut => break None,
                Recv::Item(incoming) => {
                    if let Some(result) = self.handle(editor, incoming) {
                        break Some(result);
                    }
                    if let Some(error) = self.dead_error() {
                        break Some(Err(error));
                    }
                    if std::mem::take(&mut self.prompted) {
                        // Waiting for the owner is not running: the budget stops here.
                        let left = deadline.saturating_duration_since(Instant::now());
                        self.waiting.insert(id, left);
                        self.foreground = None;
                        self.send_hooks(editor);
                        return InvokeOutcome::Prompting(id);
                    }
                }
            }
        };
        self.foreground = None;
        if outcome.is_some() {
            command_ended(editor, command.as_deref());
        }
        self.send_hooks(editor);
        match outcome {
            Some(Ok(())) => InvokeOutcome::Done,
            Some(Err(error)) => InvokeOutcome::Failed(error),
            None => {
                // Its event is over: what it does from now on is the owner's read again,
                // not his key's (spec/security/principals.md#R91).
                if let Some(live) = self.live.get_mut(&id) {
                    live.started_by = live.started_by.replayed();
                }
                self.background.push(id);
                InvokeOutcome::Background(id)
            }
        }
    }

    /// Reply to the Lisp prompts the owner answered (or left: the error kind `quit`) since
    /// the last call. `send_hooks` calls this, so every key does.
    pub fn send_answers(&mut self, editor: &mut Editor) {
        for (request, answer) in self.mail.take_lisp_answers(editor) {
            if let Some(root) = self.asked.remove(&request) {
                if self.waiting.contains_key(&root) {
                    self.answered.push(root);
                }
            }
            if self.dead.is_none() {
                self.reply(request, answer.map(Value::Str));
            }
        }
    }

    /// Wait again for the commands whose prompt was answered, each for what was left of its
    /// budget when it opened the prompt: so a command that asked and then edits does so
    /// before the next key, as one that did not ask would. Returns how each ended this
    /// time: done, failed, in the background, or waiting on another prompt.
    pub fn resume(&mut self, editor: &mut Editor) -> Vec<(InvokeId, InvokeOutcome)> {
        self.send_answers(editor);
        let mut outcomes = Vec::new();
        for id in std::mem::take(&mut self.answered) {
            let Some(left) = self.waiting.remove(&id) else {
                continue;
            };
            if self.dead.is_some() || !self.live.contains_key(&id) {
                continue;
            }
            let outcome = self.wait_for(editor, id, Instant::now() + left);
            outcomes.push((id, outcome));
        }
        outcomes
    }

    /// The commands waiting for the owner to answer their prompt.
    pub fn waiting(&self) -> Vec<InvokeId> {
        let mut all: Vec<InvokeId> = self.waiting.keys().copied().collect();
        all.sort_unstable();
        all
    }

    /// Serve the messages that have already arrived, without blocking. Returns the background
    /// invocations that completed since the last call (including ones whose `done` arrived
    /// during a later `invoke`, and ones failed because the runtime died).
    ///
    /// One call serves for at most the pump slice ([`LispHost::set_pump_slice`]). If messages
    /// are left over it calls the waker so the event loop pumps again.
    pub fn pump(&mut self, editor: &mut Editor) -> Vec<(InvokeId, Result<(), WireError>)> {
        self.pump_within(editor, self.pump_slice)
    }

    /// [`LispHost::pump`] serving messages for at most `slice`: the session's share of one
    /// slice for both runtimes (spec/lisp/runtime.md#R105).
    pub(crate) fn pump_within(
        &mut self,
        editor: &mut Editor,
        slice: Duration,
    ) -> Vec<(InvokeId, Result<(), WireError>)> {
        let start = Instant::now();
        while self.dead.is_none() && !self.conn.congested() {
            if start.elapsed() >= slice {
                self.conn.wake();
                break;
            }
            match self.conn.try_recv() {
                Some(incoming) => {
                    self.handle(editor, incoming);
                }
                None => break,
            }
        }
        self.ask_file_grants(editor);
        self.send_hooks(editor);
        self.send_process_events(editor);
        self.send_grants(editor);
        self.send_settings(editor);
        // With a sandbox the session hands the loads to the runtime that is to hold them.
        if !self.mail.shared() {
            self.send_package_loads(editor);
        }
        self.answer_forwarded(editor);
        self.send_function_calls(editor);
        self.answer_held_starts(editor);
        self.answer_library_asks(editor);
        std::mem::take(&mut self.completed)
    }

    /// Answer the `library-approval` queries the owner has now said yes or no to.
    fn answer_library_asks(&mut self, editor: &mut Editor) {
        if self.library_asks.is_empty() {
            return;
        }
        for (id, path) in std::mem::take(&mut self.library_asks) {
            match dispatch(editor, req::LibraryApproval { path: &path }) {
                edom_core::library_approval::LibraryAnswer::Waiting => {
                    self.library_asks.push((id, path));
                }
                answer => self.answer_library(editor, id, answer),
            }
        }
    }

    /// Answer a `library-approval` query that is decided. An approved library is a package
    /// of the owner's from now on, under the name it is told to load as (R72).
    fn answer_library(
        &mut self,
        editor: &mut Editor,
        id: RequestId,
        answer: edom_core::library_approval::LibraryAnswer,
    ) {
        if let edom_core::library_approval::LibraryAnswer::Approved { name, .. } = &answer {
            if let Some(known) = self.packages.as_mut() {
                known.insert(name.clone());
            }
            editor.add_owner_library(name);
        }
        self.reply(id, library_reply(answer));
    }

    /// Answer the held `process-start`s whose question the owner answered, or whose
    /// evaluation went (cancelled, timed out): started now if they allowed it.
    fn answer_held_starts(&mut self, editor: &mut Editor) {
        if self.held_starts.is_empty() {
            return;
        }
        for held in std::mem::take(&mut self.held_starts) {
            let live = held
                .invoke
                .is_some_and(|invoke| self.live.contains_key(&invoke));
            if live && editor.grant_undecided(&held.grant) {
                self.held_starts.push(held);
            } else if live && editor.grants().allows(&held.grant) {
                let result = self.process_start(editor, held.invoke, held.spec, held.claimed);
                self.reply(held.id, result);
            } else {
                self.reply(held.id, Err(held.refused));
            }
        }
    }

    /// Run, in this runtime, a command the other runtime's command asked for with
    /// `run-command` (SEC-0150). Nothing waits for it here: its `done` answers the request
    /// in the other runtime, through the queues they share.
    pub(crate) fn invoke_forwarded(&mut self, editor: &mut Editor, forward: Forward) {
        if let Some(error) = self.dead_error() {
            self.mail.forward_done(
                forward.from,
                forward.request,
                Err(error),
                forward.buffer,
                forward.function,
            );
            return;
        }
        self.send_settings(editor);
        let invocation = forward.invocation;
        let id = self.next_invoke;
        self.next_invoke += 1;
        let live = Live {
            command: invocation.command.clone(),
            effect: forward
                .effect
                .unwrap_or_else(|| declared_effect(editor, &invocation.command)),
            buffer: invocation.buffer,
            root: forward.root,
            parent: None,
            depth: forward.depth,
            deadline_ms: forward.deadline_ms,
            serves: None,
            hook: None,
            hook_depth: 0,
            principal: forward.principal.or_else(|| self.floor()),
            chain: forward.chain,
            forwarded: Some((forward.request, forward.buffer, forward.from)),
            by_function: false,
            started_by: invocation.principal.clone(),
            function: forward.function,
            core_call: None,
        };
        let message = CoreToLisp::Invoke(Invoke {
            id,
            command: invocation.command,
            args: invocation.args,
            buffer: invocation.buffer,
            point: invocation.point,
            point_max: invocation.point_max,
            rev: invocation.rev,
            focus: invocation.focus,
            prefix_arg: invocation.prefix_arg,
            deadline_ms: forward.deadline_ms,
            // The request is the other runtime's: this one has no command waiting on it.
            request: None,
            advice: self.own_advice(&invocation.advice),
            chain: Self::live_links(&live),
            function: forward.function,
        });
        self.sent += 1;
        if let Err(TooLarge(len)) = self.conn.send(&message) {
            self.mail.forward_done(
                forward.from,
                forward.request,
                Err(WireError::new(
                    error_kind::BAD_MESSAGE,
                    format!("invoke of {len} bytes exceeds the maximum frame size"),
                )),
                forward.buffer,
                forward.function,
            );
            return;
        }
        self.live.insert(id, live);
    }

    /// Run the init files' `#:config` for `name`, which loaded in the sandbox (protocol 20's
    /// `run-config`, SEC-0150). An older runtime has no way to be told.
    /// Returns whether it was sent: the runtime answers `package-loaded` once the config
    /// has run.
    pub(crate) fn run_config(&mut self, name: String) -> bool {
        if self.dead.is_none() && self.protocol >= 20 {
            // While the config runs it may run native commands, as for a load here.
            self.loading_packages.insert(name.clone());
            self.send(&CoreToLisp::RunConfig { name });
            true
        } else {
            false
        }
    }

    /// Answer the `run-command`s this runtime's commands made of the other runtime's
    /// commands that have ended there.
    pub(crate) fn answer_forwarded(&mut self, editor: &mut Editor) {
        for (request, result, buffer, function) in self.mail.take_forward_done() {
            if self.dead.is_none() {
                let answer = match function {
                    true => result,
                    false => result.map(|value| self.run_command_answer(editor, buffer, value)),
                };
                self.reply(request, answer);
            }
        }
    }

    /// Ask the runtime to load the packages use-package fetched and the owner trusted
    /// (protocol 12, decision 0065). The package's name becomes one this host knows: what
    /// the runtime then says for it is made as that package.
    pub fn send_package_loads(&mut self, editor: &mut Editor) {
        let loads = editor.take_package_loads();
        self.load_packages(editor, loads);
    }

    /// Ask the runtime to load `loads` (protocol 12), or answer each one's failure: the
    /// runtime is dead or too old, or loads are refused here (R49).
    pub(crate) fn load_packages(&mut self, editor: &mut Editor, loads: Vec<PackageLoad>) {
        self.load_packages_as(editor, loads, false);
    }

    /// [`LispHost::load_packages`], or with `copy` the packages a package with powers needs,
    /// loaded in its runtime as its libraries (spec/security/principals.md#R73): their
    /// requests there are that package's, and their load is answered by the runtime that
    /// holds them as themselves.
    pub(crate) fn load_packages_as(
        &mut self,
        editor: &mut Editor,
        loads: Vec<PackageLoad>,
        copy: bool,
    ) {
        for load in loads {
            if copy {
                if self.dead.is_some() || self.protocol < 12 {
                    continue;
                }
                // In a runtime of a package with powers a copy is that package's code, a
                // name it may label things with. In the shared sandbox it is the
                // dependents' code and never the package itself: its name is not one the
                // connection accepts, so neither its powers nor its commands are reached
                // from there (spec/security/principals.md#R87).
                if self.role() == Role::Sandbox {
                    self.copied_in.insert(load.name.clone());
                } else if let Some(known) = self.packages.as_mut() {
                    known.insert(load.name.clone());
                }
                self.copies.insert(load.name.clone());
                self.loading_packages.insert(load.name.clone());
                self.send(&CoreToLisp::LoadPackage {
                    name: load.name,
                    dir: load.dir,
                    main: load.main,
                    files: load.files,
                    grants: Vec::new(),
                });
                continue;
            }
            if let Some(why) = &self.refuse_loads {
                dispatch(
                    editor,
                    req::PackageLoaded {
                        name: &load.name,
                        result: Err(WireError::new("load-failed", why.clone())),
                    },
                );
                continue;
            }
            if let Some(why) = &self.dead {
                dispatch(
                    editor,
                    req::PackageLoaded {
                        name: &load.name,
                        result: Err(WireError::new(
                            "load-failed",
                            format!("the Lisp runtime that would load it is not running ({why})"),
                        )),
                    },
                );
                continue;
            }
            if self.protocol < 12 {
                dispatch(
                    editor,
                    req::PackageLoaded {
                        name: &load.name,
                        result: Err(WireError::new(
                            "load-failed",
                            "the Lisp runtime does not load packages (protocol 12)",
                        )),
                    },
                );
                continue;
            }
            // The owner's runtime loads only what the owner approved by its content, which
            // then runs as his (spec/security/principals.md#R70, R72); every other package
            // runs in the sandbox.
            if self.role() == Role::Owner {
                let hash = edom_core::package::store::content_of_files(load.files.clone()).hash;
                if !editor.library_approved(&hash) {
                    dispatch(
                        editor,
                        req::PackageLoaded {
                            name: &load.name,
                            result: Err(WireError::new(
                                "load-failed",
                                format!(
                                    "{} runs only in the sandbox, which this run does not have, \
                                 unless you approve its content to run as you (approve-library)",
                                    load.name
                                ),
                            )),
                        },
                    );
                    continue;
                }
                editor.add_owner_library(&load.name);
            }
            if let Some(known) = self.packages.as_mut() {
                known.insert(load.name.clone());
            }
            self.mail.note_package(&load.name);
            self.loading_packages.insert(load.name.clone());
            // Nor in its load (R86).
            let grants = match editor.grants().is_shared(&load.name) {
                true => Vec::new(),
                false => load.grants,
            };
            self.send(&CoreToLisp::LoadPackage {
                name: load.name,
                dir: load.dir,
                main: load.main,
                files: load.files,
                grants,
            });
        }
    }

    /// Tell the runtime the settings it defined whose values changed (protocol 10, decision
    /// 0055), so that an Elisp option's variable follows its setting.
    pub fn send_settings(&mut self, editor: &mut Editor) {
        let changes = self.mail.take_setting_changes(editor);
        if self.protocol < 10 || self.dead.is_some() {
            return;
        }
        for (name, value) in changes {
            self.send(&CoreToLisp::Setting { name, value });
        }
    }

    /// Send what the runtime's processes printed and which of them ended since the last
    /// call. `pump` calls this; so does the session after each key. When the runtime is
    /// dead its processes are killed instead.
    pub fn send_process_events(&mut self, editor: &mut Editor) {
        if self.processes.is_empty() {
            return;
        }
        if self.dead.is_some() {
            self.kill_processes(editor);
            return;
        }
        if !self.mail.process_events_waiting(editor) {
            return;
        }
        // A runtime that reads slowly: the events stay with the editor, whose readers are
        // then held (R21), instead of piling up unbounded in the outbox (R54).
        let congested = self.conn.congested();
        self.mail.set_congested(congested);
        if congested {
            return;
        }
        for event in self.mail.take_process_events(editor) {
            match event {
                ProcessEvent::Output {
                    process,
                    stream,
                    text,
                } if self.processes.contains(&process) => {
                    for data in pieces(&text, PROCESS_PIECE) {
                        self.send(&CoreToLisp::ProcessOutput {
                            process,
                            stream,
                            data: data.to_owned(),
                        });
                    }
                }
                ProcessEvent::Exit { process, code } if self.processes.remove(&process) => {
                    self.process_principals.remove(&process);
                    self.send(&CoreToLisp::ProcessExit {
                        process,
                        code: code.map(i64::from),
                    });
                }
                _ => {}
            }
        }
    }

    /// Kill every process this runtime started. Their ends are not reported.
    pub fn kill_processes(&mut self, editor: &mut Editor) {
        for process in self.processes.drain() {
            let _ = dispatch(editor, req::ProcessKill { process });
        }
        self.process_principals.clear();
    }

    /// The processes this runtime started that have not been reported ended.
    pub fn processes(&self) -> Vec<ProcessId> {
        let mut all: Vec<ProcessId> = self.processes.iter().copied().collect();
        all.sort_unstable();
        all
    }

    /// The protocol version the runtime speaks.
    pub fn protocol(&self) -> i64 {
        self.protocol
    }

    /// Send an `after-change` hook for every transaction logged since the last call, if the
    /// runtime subscribed to them. The session calls this after each key; `invoke` and
    /// `pump` call it themselves. Hooks are queued for the writer thread, so this does not
    /// wait for the runtime.
    pub fn send_hooks(&mut self, editor: &mut Editor) {
        self.send_answers(editor);
        // Which advice is off (protocol 13, decision 0060), when that changed.
        if self.protocol >= 13 && self.dead.is_none() {
            if let Some(inactive) = self.mail.take_advice_state(editor) {
                self.send(&CoreToLisp::AdviceState {
                    inactive: inactive.into_iter().map(|h| h as u64).collect(),
                });
            }
        }
        // Named events (protocol 11): each to the handlers subscribed to it, which run as an
        // invoke of their own with the event's buffer current (protocol 16).
        for call in self.mail.take_lisp_hooks(editor) {
            if self.dead.is_some() {
                return;
            }
            let run = self.hook_run(&call.event, call.buffer, call.depth);
            self.send(&CoreToLisp::Event {
                event: call.event,
                handlers: call.handlers.into_iter().map(|h| h as u64).collect(),
                args: call.args,
                run,
            });
        }
        if !self.hooks {
            return;
        }
        for mut txn in self.mail.drain_changes(editor) {
            if self.dead.is_some() {
                return;
            }
            // A revert from disk is `disk` from version 19 (FILES-0016); an older runtime
            // knows it as what it was before, `native`.
            if self.protocol < 19 && txn.source == edom_protocol::TxnSource::Disk {
                txn.source = edom_protocol::TxnSource::Native;
            }
            // A version 11 runtime subscribes handlers: only those that run now get it.
            let handlers = match self.protocol >= 11 && !self.whole_after_change {
                true => {
                    let buffer = (txn.buffer != 0).then_some(txn.buffer);
                    let mut handlers =
                        editor.lisp_hook_handlers_in(AFTER_CHANGE_FUNCTIONS.name, buffer);
                    // This runtime's own (SEC-0150).
                    let role = self.role();
                    handlers.retain(|h| role.owns_id(u64::try_from(*h).unwrap_or(0)));
                    if handlers.is_empty() {
                        continue;
                    }
                    Some(handlers.into_iter().map(|h| h as u64).collect())
                }
                false => None,
            };
            let run = match handlers {
                Some(_) => {
                    let buffer = if txn.buffer == 0 {
                        editor.current_buffer()
                    } else {
                        txn.buffer
                    };
                    self.hook_run(AFTER_CHANGE_FUNCTIONS.name, buffer, 0)
                }
                None => None,
            };
            self.send(&CoreToLisp::Hook {
                event: AFTER_CHANGE.to_owned(),
                txn,
                handlers,
                run,
            });
        }
    }

    /// Make the run of hook `event`'s functions an invoke of its own, with `buffer` current
    /// (protocol 16, decision 0121), for a runtime that speaks 16: what its requests name.
    fn hook_run(&mut self, event: &str, buffer: BufferId, depth: usize) -> Option<HookRun> {
        if self.protocol < 16 {
            return None;
        }
        let invoke = self.next_invoke;
        self.next_invoke += 1;
        let mut live = Live::hook_run(event, buffer, invoke);
        live.hook_depth = depth;
        self.live.insert(invoke, live);
        Some(HookRun { invoke, buffer })
    }

    /// The run of a hook that `invoke` belongs to, if any: its name, buffer and depth
    /// (spec/input/settings-hooks-modes.md#R64).
    fn hook_cause(&self, invoke: Option<InvokeId>) -> Option<(String, BufferId, usize)> {
        let live = self.live.get(&invoke?)?;
        let root = self.live.get(&live.root)?;
        let hook = root.hook.clone()?;
        Some((hook, root.buffer, root.hook_depth))
    }

    /// Whether `invoke` belongs to the run of `after-change-functions`: what it changes is
    /// not reported to them again (Emacs's `inhibit-modification-hooks`).
    fn in_after_change_run(&self, invoke: InvokeId) -> bool {
        self.live
            .get(&invoke)
            .and_then(|live| self.live.get(&live.root))
            .and_then(|root| root.hook.as_deref())
            == Some(AFTER_CHANGE_FUNCTIONS.name)
    }

    /// Whether the runtime has subscribed to `after-change` hooks.
    pub fn hooks_subscribed(&self) -> bool {
        self.hooks
    }

    /// Ask the runtime to stop invocation `id`, which overran its budget and has not sent
    /// `done`. The runtime answers with a `done` carrying the error kind `cancelled` (or
    /// with the command's own `done` if it finished first), which arrives through `pump`
    /// like any other. Returns `false` if `id` is not running in the background.
    pub fn cancel(&mut self, id: InvokeId) -> bool {
        if self.dead.is_some() || !self.background.contains(&id) {
            return false;
        }
        self.send(&CoreToLisp::Cancel { id });
        true
    }

    /// The other runtime has ended: cancel every command it asked this one to run
    /// (`run-command` forwarded, SEC-0150), as `keyboard-quit` does, so that none goes on
    /// for a principal whose runtime is gone (spec/security/broker.md#R72). Returns how many
    /// were asked to stop; each is asked once.
    pub(crate) fn cancel_forwards(&mut self, from: Role) -> usize {
        if self.dead.is_some() {
            return 0;
        }
        self.cancelled_forwards
            .retain(|id| self.live.contains_key(id));
        let mut forwards: Vec<InvokeId> = self
            .live
            .iter()
            .filter(|(id, live)| {
                live.forwarded.is_some_and(|(_, _, asked)| asked == from)
                    && !self.cancelled_forwards.contains(id)
            })
            .map(|(id, _)| *id)
            .collect();
        forwards.sort_unstable();
        for id in &forwards {
            self.cancelled_forwards.insert(*id);
            self.send(&CoreToLisp::Cancel { id: *id });
        }
        forwards.len()
    }

    /// [`LispHost::cancel`] for every invocation running in the background, and the runs of
    /// hooks' functions still going (decision 0121). Returns how many were asked to stop.
    pub fn cancel_background(&mut self) -> usize {
        let running = self.background.clone();
        let stopped = running.into_iter().filter(|id| self.cancel(*id)).count();
        let mut hooks: Vec<InvokeId> = self
            .live
            .iter()
            .filter(|(_, live)| live.hook.is_some())
            .map(|(id, _)| *id)
            .collect();
        hooks.sort_unstable();
        if self.dead.is_none() {
            for id in &hooks {
                self.send(&CoreToLisp::Cancel { id: *id });
            }
        }
        stopped + hooks.len()
    }

    /// The runs of hooks' functions that have not ended (decision 0121), by invoke id, with
    /// the hook's name.
    pub fn hook_runs(&self) -> Vec<(InvokeId, String)> {
        let mut runs: Vec<(InvokeId, String)> = self
            .live
            .iter()
            .filter_map(|(id, live)| live.hook.clone().map(|hook| (*id, hook)))
            .collect();
        runs.sort_unstable();
        runs
    }

    /// Invocations that overran their budget and have not sent `done` yet.
    pub fn background(&self) -> Vec<InvokeId> {
        self.background.clone()
    }

    /// Set the callback the reader thread calls after queueing each incoming message (and when
    /// the connection closes). It must be cheap and must not block.
    pub fn set_waker(&mut self, waker: Waker) {
        self.conn.set_waker(waker);
    }

    /// Take the GC pauses reported since the last call.
    pub fn drain_gc_pauses(&mut self) -> Vec<GcPause> {
        self.gc_pauses.drain(..).collect()
    }

    /// Whether the connection is still open.
    pub fn is_alive(&self) -> bool {
        self.dead.is_none() && self.conn.is_open()
    }

    /// Why the connection ended, once the host has noticed that it did.
    pub fn death_reason(&self) -> Option<&str> {
        self.dead.as_deref()
    }

    /// The `runtime` string from the peer's `hello`.
    pub fn runtime(&self) -> &str {
        &self.runtime
    }

    /// Process id of the runtime, when this host spawned one.
    pub fn child_pid(&self) -> Option<u32> {
        self.child.as_ref().map(ChildGuard::pid)
    }

    /// How many requests (`ops`, `query`, `run-command`, `create-buffer`, registrations)
    /// the runtime has sent and the host has answered. A command's cost in round trips is
    /// at most the difference around it: the runtime may send a batch and a query in one
    /// write.
    pub fn requests_served(&self) -> u64 {
        self.requests
    }

    /// How many messages the host has sent the runtime: invokes, replies, hooks, process
    /// output. A native command from a key with no Lisp hook to run sends none (decision
    /// 0118).
    pub fn messages_sent(&self) -> u64 {
        self.sent
    }

    /// Upper bound on the time one [`LispHost::pump`] call spends serving (default 4 ms).
    pub fn set_pump_slice(&mut self, slice: Duration) {
        self.pump_slice = slice;
    }

    /// The pump slice ([`LispHost::set_pump_slice`]).
    pub(crate) fn pump_slice(&self) -> Duration {
        self.pump_slice
    }

    // ----- serving -------------------------------------------------------------------------

    fn dead_error(&self) -> Option<WireError> {
        self.dead.as_ref().map(|reason| {
            WireError::new(
                LISP_DEAD,
                format!("the Lisp runtime is not running ({reason})"),
            )
        })
    }

    /// Mark the host dead: close the socket, kill the child, fail the background invocations.
    fn fail(&mut self, reason: String) {
        if self.dead.is_some() {
            return;
        }
        let reason = self.conn.close(reason);
        log(format_args!("connection ended: {reason}"));
        self.dead = Some(reason);
        if let Some(child) = &mut self.child {
            child.kill();
        }
        if let Some(error) = self.dead_error() {
            for id in self.background.drain(..) {
                self.completed.push((id, Err(error.clone())));
            }
            let mut waiting: Vec<InvokeId> = self.waiting.drain().map(|(id, _)| id).collect();
            waiting.sort_unstable();
            for id in waiting {
                self.completed.push((id, Err(error.clone())));
            }
        }
        self.answered.clear();
        // The other runtimes' commands that waited for one of this one's are answered, and
        // so are the calls from Rust of its functions.
        if let Some(error) = self.dead_error() {
            for live in self.live.values() {
                if let Some((request, buffer, from)) = live.forwarded {
                    self.mail.forward_done(
                        from,
                        request,
                        Err(error.clone()),
                        buffer,
                        live.function,
                    );
                }
                if let Some(call) = live.core_call {
                    self.calls_ended.push((call, error.clone()));
                }
            }
        }
        self.live.clear();
        self.mail.forget_forwards(self.role());
    }

    /// Nothing the runtime was to answer can be answered now: its prompts are withdrawn,
    /// and the packages it was loading failed to (spec/security/broker.md#R65). The
    /// sandbox's end withdraws only its own prompts.
    fn runtime_gone(&mut self, editor: &mut Editor) {
        self.stop_file_worker();
        // Its functions go, and the calls of them that wait are answered (decision 0184).
        let error = self
            .dead_error()
            .unwrap_or_else(|| WireError::new(LISP_DEAD, "the Lisp runtime ended"));
        for (call, error) in std::mem::take(&mut self.calls_ended) {
            editor.function_answered(call, Err(error));
        }
        let role = self.role();
        let shared = self.mail.shared();
        let mail = &self.mail;
        editor.lisp_functions_gone(
            |name| !shared || mail.runtime_of_function(name) == role,
            error,
        );
        match self.role() {
            // The sandbox's prompts are its own and stay while it runs (broker R73).
            Role::Owner if self.mail.shared() => editor.lisp_runtime_gone_below(SANDBOX_ID_BASE),
            Role::Owner => editor.lisp_runtime_gone(),
            Role::Sandbox => {
                editor.lisp_reads_gone_between(SANDBOX_ID_BASE, crate::route::EVAL_ID_BASE)
            }
            Role::Eval => editor
                .lisp_reads_gone_between(crate::route::EVAL_ID_BASE, crate::route::POWERED_ID_BASE),
            Role::Powered(_) => {
                let base = self.role().id_base();
                editor.lisp_reads_gone_between(base, base + POWERED_ID_SPAN);
            }
        }
        let reason = self.dead.clone().unwrap_or_default();
        let copies = std::mem::take(&mut self.copies);
        let mut loading: Vec<String> = self
            .loading_packages
            .drain()
            .filter(|name| !copies.contains(name))
            .collect();
        loading.sort();
        for name in loading {
            dispatch(
                editor,
                req::PackageLoaded {
                    name: &name,
                    result: Err(WireError::new(
                        LISP_DEAD,
                        format!("the Lisp runtime loading it ended ({reason})"),
                    )),
                },
            );
        }
    }

    /// The handlers of `advice` (the editor's, outermost first) that this runtime holds:
    /// another runtime's advice of a command is not run by this one (SEC-0150).
    fn own_advice(&self, advice: &[i64]) -> Vec<u64> {
        let role = self.role();
        advice
            .iter()
            .map(|h| u64::try_from(*h).unwrap_or(0))
            .filter(|h| {
                let own = !self.mail.shared() || role.owns_id(*h);
                if !own {
                    log(format_args!(
                        "advice {h} is another runtime's; not run here"
                    ));
                }
                own
            })
            .collect()
    }

    fn send(&mut self, message: &CoreToLisp) {
        self.sent += 1;
        if let Err(TooLarge(len)) = self.conn.send(message) {
            // Only replies carry unbounded data. An unanswered request would hang the peer.
            if let CoreToLisp::Reply { id, .. } = message {
                self.reply(
                    *id,
                    Err(WireError::new(
                        error_kind::TOO_LARGE,
                        format!("the reply ({len} bytes) exceeds the maximum frame size"),
                    )),
                );
            }
        }
    }

    fn reply(&mut self, id: RequestId, result: Result<Value, WireError>) {
        self.send(&CoreToLisp::Reply { id, result });
    }

    /// Hand a file request to the file worker, which resolves it, checks its grant as the
    /// grants are then, makes it and answers it (broker R68, R75, R76). Where no worker can
    /// be started, or too many requests wait for it, the request is answered with an error
    /// rather than made here.
    fn make_file_request(&mut self, id: RequestId, request: FileRequest) {
        if self.file_worker.is_none() {
            let (jobs, queue) =
                std::sync::mpsc::sync_channel::<(RequestId, FileRequest)>(MAX_QUEUED_FILE_REQUESTS);
            let sender = self.conn.sender();
            let stopped = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let stop = Arc::clone(&stopped);
            let asks = Arc::clone(&self.file_asks);
            let started = std::thread::Builder::new()
                .name("edom-lisp-files".to_owned())
                .spawn(move || {
                    for (id, request) in queue {
                        // A request whose runtime has gone is not made (R75).
                        if stop.load(std::sync::atomic::Ordering::SeqCst) || !sender.is_open() {
                            continue;
                        }
                        let result = match check_file_request(request) {
                            Ok(job) => run_file(job),
                            Err(Refused::Error(error)) => Err(error),
                            Err(Refused::Ask(ask)) => {
                                let (grant, who, error) = *ask;
                                {
                                    let mut asks = lock_asks(&asks);
                                    if asks.len() < MAX_QUEUED_FILE_REQUESTS {
                                        asks.push((grant, who));
                                    }
                                }
                                sender.wake();
                                Err(error)
                            }
                        };
                        if stop.load(std::sync::atomic::Ordering::SeqCst) {
                            continue;
                        }
                        if let Err(TooLarge(len)) = sender.send(&CoreToLisp::Reply { id, result }) {
                            let _ = sender.send(&CoreToLisp::Reply {
                                id,
                                result: Err(WireError::new(
                                    error_kind::TOO_LARGE,
                                    format!(
                                        "the reply ({len} bytes) exceeds the maximum frame size"
                                    ),
                                )),
                            });
                        }
                    }
                });
            match started {
                Ok(_) => self.file_worker = Some((jobs, stopped)),
                Err(error) => {
                    self.reply(
                        id,
                        Err(WireError::new(
                            "file-error",
                            format!("file: cannot start the file worker: {error}"),
                        )),
                    );
                    return;
                }
            }
        }
        let Some((jobs, _)) = &self.file_worker else {
            return;
        };
        if let Err(error) = jobs.try_send((id, request)) {
            let why = match error {
                std::sync::mpsc::TrySendError::Full(_) => {
                    format!("file: {MAX_QUEUED_FILE_REQUESTS} file requests already wait")
                }
                std::sync::mpsc::TrySendError::Disconnected(_) => {
                    self.file_worker = None;
                    "file: the file worker stopped".to_owned()
                }
            };
            self.reply(id, Err(WireError::new("file-error", why)));
        }
    }

    /// Make a brokered fetch on a thread of its own, its reply sent when it is done
    /// (spec/security/broker.md#R79): the editor's thread never waits for the network.
    fn make_net_request(&mut self, editor: &Editor, id: RequestId, fetch: NetFetch) {
        use std::sync::atomic::Ordering;
        if self.net_in_flight.fetch_add(1, Ordering::SeqCst) >= MAX_NET_REQUESTS {
            self.net_in_flight.fetch_sub(1, Ordering::SeqCst);
            self.reply(
                id,
                Err(WireError::new(
                    "net-error",
                    format!("net: {MAX_NET_REQUESTS} fetches are already under way"),
                )),
            );
            return;
        }
        let net = editor.broker().net().clone();
        let sender = self.conn.sender();
        let in_flight = Arc::clone(&self.net_in_flight);
        let started = std::thread::Builder::new()
            .name("edom-lisp-net".to_owned())
            .spawn(move || {
                let request = edom_core::Request {
                    url: fetch.url,
                    max_len: MAX_NET_BODY,
                    timeout: NET_TIMEOUT,
                };
                let result = net
                    .fetch_as(&request, &fetch.principal)
                    .map(|response| {
                        Value::List(vec![
                            Value::Str(response.url.to_string()),
                            response.content_type.map_or_else(Value::nil, Value::Str),
                            Value::Str(response.body.iter().map(|b| char::from(*b)).collect()),
                        ])
                    })
                    .map_err(|error| WireError::new("net-error", error.to_string()));
                in_flight.fetch_sub(1, Ordering::SeqCst);
                if !sender.is_open() {
                    return;
                }
                if let Err(TooLarge(len)) = sender.send(&CoreToLisp::Reply { id, result }) {
                    let _ = sender.send(&CoreToLisp::Reply {
                        id,
                        result: Err(WireError::new(
                            error_kind::TOO_LARGE,
                            format!("the reply ({len} bytes) exceeds the maximum frame size"),
                        )),
                    });
                }
            });
        if let Err(error) = started {
            self.net_in_flight.fetch_sub(1, Ordering::SeqCst);
            self.reply(
                id,
                Err(WireError::new(
                    "net-error",
                    format!("net: cannot start the fetch: {error}"),
                )),
            );
        }
    }

    /// Stop the file worker: the requests still queued are not made (broker R75).
    fn stop_file_worker(&mut self) {
        if let Some((_, stopped)) = self.file_worker.take() {
            stopped.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// Ask the owner about the grants the file worker found missing (broker R24).
    fn ask_file_grants(&mut self, editor: &mut Editor) {
        let asks = std::mem::take(&mut *lock_asks(&self.file_asks));
        for (grant, who) in asks {
            dispatch(editor, req::AskForGrant { grant, who });
        }
    }

    /// Handle one inbox item. Returns the result when it completes the foreground invocation.
    pub(crate) fn handle(
        &mut self,
        editor: &mut Editor,
        incoming: Incoming,
    ) -> Option<Result<(), WireError>> {
        match incoming {
            Incoming::Closed(reason) => {
                self.fail(reason);
                self.runtime_gone(editor);
                None
            }
            Incoming::Message(message) => {
                let (id, result) = self.serve(editor, *message)?;
                let finished = self.live.remove(&id);
                let command = finished.as_ref().map(|live| live.command.clone());
                self.drop_orphans();
                // A prompt it opened has nobody to answer to any more.
                let gone: Vec<RequestId> = self
                    .asked
                    .iter()
                    .filter(|(_, root)| !self.live.contains_key(root))
                    .map(|(request, _)| *request)
                    .collect();
                for request in gone {
                    self.asked.remove(&request);
                    editor.lisp_read_withdraw(request);
                }
                // A call from Rust of this runtime's function: its `then` runs now.
                if let Some(call) = finished.as_ref().and_then(|live| live.core_call) {
                    editor.function_answered(call, result);
                    return None;
                }
                if let Some(Live {
                    forwarded: Some((request, buffer, from)),
                    function,
                    ..
                }) = finished
                {
                    // It served a `run-command` or `call` of another runtime's: answered
                    // there.
                    self.mail
                        .forward_done(from, request, result, buffer, function);
                    return None;
                }
                if let Some(Live {
                    serves: Some((request, buffer)),
                    function,
                    ..
                }) = finished
                {
                    // The invoke ran a command for a `run-command`, or a function for a
                    // `call`: that request is answered now, and the code that sent it goes
                    // on.
                    let answer = match function {
                        true => result,
                        false => result.map(|value| self.run_command_answer(editor, buffer, value)),
                    };
                    self.reply(request, answer);
                    return None;
                }
                let result = result.map(|_| ());
                if let Some(Live {
                    hook: Some(hook), ..
                }) = finished
                {
                    // A hook's functions have run. The runtime says each one's failure
                    // itself; a failure of the run as a whole is said here.
                    if let Err(error) = result {
                        if error.kind != error_kind::CANCELLED {
                            let text = format!("Error running {hook}: {error}");
                            dispatch(editor, req::LogMessage { text: &text });
                        }
                    }
                    return None;
                }
                if self.foreground == Some(id) {
                    return Some(result);
                }
                if self.waiting.remove(&id).is_some() {
                    self.answered.retain(|a| *a != id);
                    self.completed.push((id, result));
                    command_ended(editor, command.as_deref());
                    return None;
                }
                match self.background.iter().position(|b| *b == id) {
                    Some(index) => {
                        self.background.remove(index);
                        self.completed.push((id, result));
                        command_ended(editor, command.as_deref());
                    }
                    None => log(format_args!("ignoring done for unknown invoke {id}")),
                }
                None
            }
        }
    }

    /// Forget the invokes that serve a `run-command` of an invoke that is over: the
    /// command that waited for them has gone, so the runtime will not run them. Their
    /// requests are answered all the same, because every request is.
    fn drop_orphans(&mut self) {
        loop {
            let orphans: Vec<InvokeId> = self
                .live
                .iter()
                .filter(|(_, live)| {
                    live.parent
                        .is_some_and(|parent| !self.live.contains_key(&parent))
                })
                .map(|(id, _)| *id)
                .collect();
            if orphans.is_empty() {
                return;
            }
            for id in orphans {
                if let Some(Live {
                    serves: Some((request, _)),
                    ..
                }) = self.live.remove(&id)
                {
                    self.reply(
                        request,
                        Err(WireError::new(
                            error_kind::CANCELLED,
                            "the command that asked for this one is over",
                        )),
                    );
                }
            }
        }
    }

    /// Serve a `run-command`. `Ok(Some(value))` is the answer; `Ok(None)` means the command
    /// is a Lisp command, an `invoke` for it has been sent, and the request is answered
    /// when that invoke is done ([`LispHost::handle`]). The host does not wait for it.
    #[allow(clippy::too_many_arguments)]
    fn run_command(
        &mut self,
        editor: &mut Editor,
        request: RequestId,
        invoke: InvokeId,
        buffer: Option<BufferId>,
        command: &str,
        args: Vec<Value>,
        prefix_arg: Option<i64>,
        original: bool,
        package: Option<String>,
    ) -> Result<Option<Value>, WireError> {
        let (principal, chain) = self.chain_of(editor, Some(invoke), package);
        let Some(caller) = self.live.get(&invoke) else {
            return Err(WireError::new(
                error_kind::NOT_RUNNING,
                format!("run-command for invoke {invoke}, which is not running"),
            ));
        };
        let buffer = buffer.unwrap_or(caller.buffer);
        let (root, depth, deadline_ms) = (caller.root, caller.depth, caller.deadline_ms);
        if depth >= MAX_COMMAND_DEPTH && editor.command_kind(command) == Some(HandlerKind::Remote) {
            return Err(WireError::new(
                error_kind::TOO_DEEP,
                format!(
                    "{command} would be Lisp command number {} in a chain of run-command; \
                     the limit is {MAX_COMMAND_DEPTH}",
                    depth + 1
                ),
            ));
        }
        let caller_command = caller.command.clone();
        let caller_effect = caller.effect;
        let typed = self.core_principal(principal.clone(), Some(invoke));
        let ran = editor.with_chain(typed.clone(), chain.clone(), |editor| {
            let run = req::RunCommandForInvoke {
                invoke: root,
                caller: (&caller_command, caller_effect),
                principal: typed,
                buffer,
                name: command,
                prefix_arg,
                args,
                original,
            };
            dispatch(editor, run)
        })?;
        let Some(invocation) = ran else {
            let value = editor.last_command_value().clone();
            return Ok(Some(self.run_command_answer(editor, buffer, value)));
        };
        // A Lisp command the other runtime defined runs there, for the same principal; this
        // request is answered once it is done (SEC-0150).
        if let Some(to) = self
            .mail
            .other_runtime_of(editor, &invocation.command, &invocation.args)
        {
            let principal = principal
                .or_else(|| command_principal(editor, &invocation.command, &invocation.args))
                .or_else(|| self.floor());
            self.mail.forward(Forward {
                function: false,
                effect: None,
                to,
                from: self.role(),
                request,
                invocation,
                root,
                depth: depth + 1,
                deadline_ms,
                buffer,
                chain: chain_with(&principal, &chain),
                principal,
            });
            return Ok(None);
        }
        self.send_settings(editor);
        let id = self.next_invoke;
        self.next_invoke += 1;
        let live_principal = principal
            .or_else(|| command_principal(editor, &invocation.command, &invocation.args))
            .or_else(|| self.floor());
        let live = Live {
            command: invocation.command.clone(),
            effect: declared_effect(editor, &invocation.command),
            buffer: invocation.buffer,
            root,
            parent: Some(invoke),
            depth: depth + 1,
            deadline_ms,
            serves: Some((request, buffer)),
            hook: None,
            hook_depth: 0,
            chain: chain_with(&live_principal, &chain),
            principal: live_principal,
            forwarded: None,
            by_function: false,
            started_by: invocation.principal.clone(),
            function: false,
            core_call: None,
        };
        let message = CoreToLisp::Invoke(Invoke {
            id,
            command: invocation.command,
            args: invocation.args,
            buffer: invocation.buffer,
            point: invocation.point,
            point_max: invocation.point_max,
            rev: invocation.rev,
            focus: invocation.focus,
            prefix_arg: invocation.prefix_arg,
            deadline_ms,
            request: Some(request),
            advice: self.own_advice(&invocation.advice),
            chain: Self::live_links(&live),
            function: false,
        });
        self.sent += 1;
        if let Err(TooLarge(len)) = self.conn.send(&message) {
            return Err(WireError::new(
                error_kind::BAD_MESSAGE,
                format!("invoke of {len} bytes exceeds the maximum frame size"),
            ));
        }
        self.live.insert(id, live);
        Ok(None)
    }

    /// What a `run-command` is answered with (protocol 26, decision 0184): `(REV PROMPT
    /// VALUE)`, the buffer's revision, whether a prompt is open and the command's value; an
    /// older runtime gets `(REV PROMPT)`.
    fn run_command_answer(&self, editor: &Editor, buffer: BufferId, value: Value) -> Value {
        let mut answer = editor.command_result(buffer);
        if self.protocol >= 26 {
            if let Value::List(items) = &mut answer {
                items.push(value);
            }
        }
        answer
    }

    /// Serve a `call` (protocol 26, decision 0184): decided for the request's principal and
    /// chain (spec/packages/model.md R16, R17). `Ok(Some(value))` is the answer of a
    /// function the core answers at once; `Ok(None)` means it is a Lisp function, an
    /// `invoke` with `function` has been sent to the runtime that defined it (this one or
    /// another), and the request is answered when that is done.
    fn call_function(
        &mut self,
        editor: &mut Editor,
        request: RequestId,
        invoke: Option<InvokeId>,
        name: &str,
        args: Vec<Value>,
        package: Option<String>,
    ) -> Result<Option<Value>, WireError> {
        let (principal, chain) = self.chain_of(editor, invoke, package);
        let caller = match invoke {
            None => None,
            Some(invoke) => match self.live.get(&invoke) {
                Some(live) => Some((
                    live.root,
                    live.depth,
                    live.deadline_ms,
                    live.effect,
                    live.buffer,
                )),
                None => {
                    return Err(WireError::new(
                        error_kind::NOT_RUNNING,
                        format!("call for invoke {invoke}, which is not running"),
                    ))
                }
            },
        };
        let typed = self.core_principal(principal.clone(), invoke);
        let root = caller.map(|(root, ..)| root);
        let class = caller.map(|(_, _, _, effect, _)| effect);
        let called = editor.with_chain(typed, chain, |editor| {
            let call = req::CallFunctionForInvoke {
                invoke: root,
                class,
                name,
                args,
            };
            dispatch(editor, call)
        })?;
        let call = match called {
            Ok(value) => return Ok(Some(value)),
            Err(call) => call,
        };
        // A Lisp function runs as an invoke nested in the code that waits for it.
        let Some((root, depth, deadline_ms, _, buffer)) = caller else {
            return Err(WireError::new(
                error_kind::NOT_RUNNING,
                format!(
                    "{name} is a Lisp function: it is called only from a command or a hook's run"
                ),
            ));
        };
        if depth >= MAX_COMMAND_DEPTH {
            return Err(WireError::new(
                error_kind::TOO_DEEP,
                format!(
                    "{name} would be Lisp code number {} in a chain of calls; the limit is \
                     {MAX_COMMAND_DEPTH}",
                    depth + 1
                ),
            ));
        }
        let invocation = edom_core::RemoteInvocation {
            command: call.name.clone(),
            args: call.args,
            buffer,
            point: editor.buffer(buffer).map_or(0, |b| b.point() as u64),
            point_max: editor.buffer(buffer).map_or(0, |b| b.len_chars() as u64),
            rev: editor.buffer(buffer).map_or(0, |b| b.rev()),
            focus: editor.focus(),
            prefix_arg: None,
            // Its Lisp advice, outermost first (decision 0185).
            advice: call.advice.clone(),
            principal: editor.principal().clone(),
            chain: call.chain.clone(),
        };
        let principal = call.principal.or_else(|| self.floor());
        // Another runtime's function runs there; this request is answered once it is done.
        let role = self.mail.runtime_of_function(&call.name);
        if self.mail.shared() && role != self.role() {
            self.mail.forward(Forward {
                function: true,
                effect: Some(call.effect),
                to: role,
                from: self.role(),
                request,
                invocation,
                root,
                depth: depth + 1,
                deadline_ms,
                buffer,
                principal,
                chain: call.chain,
            });
            return Ok(None);
        }
        self.send_settings(editor);
        let id = self.next_invoke;
        self.next_invoke += 1;
        let live = Live {
            command: call.name.clone(),
            effect: call.effect,
            buffer,
            root,
            parent: invoke,
            depth: depth + 1,
            deadline_ms,
            serves: Some((request, buffer)),
            hook: None,
            hook_depth: 0,
            principal,
            chain: call.chain,
            forwarded: None,
            by_function: false,
            started_by: invocation.principal.clone(),
            function: true,
            core_call: None,
        };
        let message = CoreToLisp::Invoke(Invoke {
            id,
            command: invocation.command,
            args: invocation.args,
            buffer,
            point: invocation.point,
            point_max: invocation.point_max,
            rev: invocation.rev,
            focus: invocation.focus,
            prefix_arg: None,
            deadline_ms,
            request: Some(request),
            advice: self.own_advice(&invocation.advice),
            chain: Self::live_links(&live),
            function: true,
        });
        self.sent += 1;
        if let Err(TooLarge(len)) = self.conn.send(&message) {
            return Err(WireError::new(
                error_kind::BAD_MESSAGE,
                format!("invoke of {len} bytes exceeds the maximum frame size"),
            ));
        }
        self.live.insert(id, live);
        Ok(None)
    }

    /// Send the calls from Rust (`Ed::call`) of this runtime's functions, each an `invoke`
    /// with `function` whose `done` answers it ([`Editor::function_answered`]). Nothing
    /// waits for them here: the caller's continuation runs when the answer comes.
    pub fn send_function_calls(&mut self, editor: &mut Editor) {
        for (call, error) in std::mem::take(&mut self.calls_ended) {
            editor.function_answered(call, Err(error));
        }
        let role = self.role();
        let shared = self.mail.shared();
        let mail = &self.mail;
        let calls = editor
            .take_function_calls(|call| !shared || mail.runtime_of_function(&call.name) == role);
        for call in calls {
            if let Some(error) = self.dead_error() {
                editor.function_answered(call.id, Err(error));
                continue;
            }
            let id = self.next_invoke;
            self.next_invoke += 1;
            let buffer = editor
                .buffer(call.buffer)
                .map_or(editor.current_buffer(), |_| call.buffer);
            let principal = call.principal.clone().or_else(|| self.floor());
            let live = Live {
                command: call.name.clone(),
                effect: call.effect,
                buffer,
                root: id,
                parent: None,
                depth: 0,
                deadline_ms: HOOK_DEADLINE_MS,
                serves: None,
                hook: None,
                hook_depth: 0,
                principal,
                chain: call.chain.clone(),
                forwarded: None,
                by_function: false,
                // A call from native code is no event of the owner's: his requests in it are
                // his runtime's (R80).
                started_by: CorePrincipal::Owner(OwnerProof::owner_runtime()),
                function: true,
                core_call: Some(call.id),
            };
            let message = CoreToLisp::Invoke(Invoke {
                id,
                command: call.name,
                args: call.args,
                buffer,
                point: editor.buffer(buffer).map_or(0, |b| b.point() as u64),
                point_max: editor.buffer(buffer).map_or(0, |b| b.len_chars() as u64),
                rev: editor.buffer(buffer).map_or(0, |b| b.rev()),
                focus: editor.focus(),
                prefix_arg: None,
                deadline_ms: HOOK_DEADLINE_MS,
                request: None,
                advice: self.own_advice(&call.advice),
                chain: Self::live_links(&live),
                function: true,
            });
            self.sent += 1;
            if let Err(TooLarge(len)) = self.conn.send(&message) {
                editor.function_answered(
                    call.id,
                    Err(WireError::new(
                        error_kind::BAD_MESSAGE,
                        format!("invoke of {len} bytes exceeds the maximum frame size"),
                    )),
                );
                continue;
            }
            self.live.insert(id, live);
        }
    }

    /// The principal a request of invoke `invoke` is made for (SEC-0091): the package the
    /// runtime says runs (the function of a hook or a timer, a guarded package's code inside
    /// another's command) when that is not the owner, else the invoke's own.
    fn request_principal(
        &self,
        editor: &Editor,
        invoke: InvokeId,
        package: Option<String>,
    ) -> Option<String> {
        self.principal_of(editor, Some(invoke), package)
    }

    /// Serve a `run-command` that names no invoke (protocol 6): an init file setting
    /// things up (`set-font`, `load-theme`) while the runtime loads it. Allowed only before
    /// `ready`, or while a package use-package fetched loads (its `#:config` runs then,
    /// decision 0082); only for the init files' packages (not guarded ones), and only for
    /// native commands, which run in the current buffer held to no effect class, as an
    /// init file's batches are.
    fn run_command_while_loading(
        &mut self,
        editor: &mut Editor,
        package: Option<String>,
        command: &str,
        args: Vec<Value>,
        prefix_arg: Option<i64>,
    ) -> Result<Value, WireError> {
        if self.ready && self.loading_packages.is_empty() {
            return Err(WireError::new(
                error_kind::NOT_RUNNING,
                format!(
                    "run-command {command} outside a command: only init files may, while they load \
                     or a use-package #:config runs"
                ),
            ));
        }
        let package = self.known_package(package);
        // With no list of the init files (a host over a connected stream), only what the
        // editor knows as the owner's code is one: a missing list allows nothing more.
        let allowed = match &self.init_packages {
            None => self.role() == Role::Owner && editor.is_owner_package(&package),
            Some(init) => init.contains(&package),
        };
        if !allowed {
            return Err(WireError::new(
                error_kind::EFFECT_DENIED,
                format!("{package} is not an init file and may not run {command} while loading"),
            ));
        }
        if editor.command_kind(command) == Some(HandlerKind::Remote) {
            return Err(WireError::new(
                error_kind::NOT_RUNNING,
                format!("{command} is a Lisp command: outside a command only native ones run"),
            ));
        }
        // What it sets of the settings is the init files' (decision 0053).
        let run = req::RunCommandWhileLoading {
            command,
            prefix_arg,
            args,
        };
        let outcome = dispatch(editor, run);
        match outcome {
            edom_core::KeyOutcome::Failed { error, .. } => Err(error),
            edom_core::KeyOutcome::Unbound(_) | edom_core::KeyOutcome::Remote(_) => {
                Err(WireError::new(
                    error_kind::UNKNOWN_COMMAND,
                    format!("no native command {command}"),
                ))
            }
            _ => {
                // The init's theme won over the one the session kept as it ran (decision
                // 0035).
                let value = editor.last_command_value().clone();
                Ok(self.run_command_answer(editor, editor.current_buffer(), value))
            }
        }
    }

    /// Serve one message. Requests are answered here, in arrival order. Returns the invoke id
    /// and result when the message is a `done`.
    fn serve(
        &mut self,
        editor: &mut Editor,
        message: Result<LispToCore, DecodeError>,
    ) -> Option<(InvokeId, Result<Value, WireError>)> {
        // The chain the next request is made in (protocol 22, principals R66): held while
        // that request, and only it, is served.
        if let Ok(LispToCore::Chain { id, principals }) = &message {
            self.next_chain = Some((*id, principals.clone()));
            return None;
        }
        let id = message.as_ref().ok().and_then(LispToCore::request_id);
        self.request_chain = match self.next_chain.take() {
            Some((chained, principals)) if Some(chained) == id => {
                self.chain_links(editor, principals)
            }
            _ => Vec::new(),
        };
        let out = self.serve_one(editor, message);
        self.request_chain.clear();
        out
    }

    /// Serve one message (`serve` has taken its chain).
    fn serve_one(
        &mut self,
        editor: &mut Editor,
        message: Result<LispToCore, DecodeError>,
    ) -> Option<(InvokeId, Result<Value, WireError>)> {
        if message
            .as_ref()
            .is_ok_and(|message| message.request_id().is_some())
        {
            self.requests += 1;
        }
        // Who a request is for is the connection's to say (R69): a claim this connection
        // cannot make is refused before anything of it is served.
        if let Ok(refused) = message.as_ref() {
            if let Some(error) = self.refused_by_connection(editor, refused) {
                match refused.request_id() {
                    Some(id) => self.reply(id, Err(error)),
                    None => log(format_args!("ignoring {}: {error}", refused.to_sexp())),
                }
                return None;
            }
        }
        match message {
            Ok(LispToCore::Chain { .. }) => {}
            Ok(LispToCore::Ops {
                id,
                invoke,
                buffer,
                base,
                ops,
                package,
            }) => {
                let int = |n: u64| Value::Int(i64::try_from(n).unwrap_or(i64::MAX));
                // A batch of an invoke that has ended is refused: it would be applied held
                // to no class and for no principal, as the owner's
                // (spec/security/principals.md#R40).
                if let Some(gone) = invoke.filter(|id| !self.live.contains_key(id)) {
                    self.reply(
                        id,
                        Err(WireError::new(
                            error_kind::NOT_RUNNING,
                            format!("ops for invoke {gone}, which is not running"),
                        )),
                    );
                    return None;
                }
                // A batch is held to the effect class its command declared (P-18): below
                // `reversible` it may not edit, and acting on a web page is `external`.
                // Outside any command (an init file, a hook) there is no class to hold it to.
                let held = invoke
                    .and_then(|id| self.live.get(&id))
                    .map(|live| (live.command.clone(), live.effect));
                // A guarded principal's batch reaches only its buffer's nodes
                // (spec/core/tree.md#R65). Whose it is, its package and its invoke say,
                // and nobody's when neither proves it the owner's (principals R57).
                let (principal, chain) = self.chain_of(editor, invoke, package);
                // What the functions of `after-change-functions` change is not reported to
                // them again (Emacs's `inhibit-modification-hooks`).
                let quiet = invoke.is_some_and(|id| self.in_after_change_run(id));
                // The batches of a command that a `run-command` started belong to the undo
                // step of the command a key started.
                let invoke = invoke.map(|id| self.live.get(&id).map_or(id, |live| live.root));
                let summaries = editor.change_summaries_len();
                let typed = self.core_principal(principal, invoke);
                let applied = editor.with_chain(typed, chain, |editor| match &held {
                    Some((command, effect)) => dispatch(
                        editor,
                        req::ApplyBatchAs {
                            held: (command.as_str(), *effect),
                            buffer,
                            ops: &ops,
                            source: TxnSource::Lisp,
                            invoke,
                            base,
                        },
                    ),
                    None => dispatch(
                        editor,
                        req::ApplyBatch {
                            buffer,
                            ops: &ops,
                            source: TxnSource::Lisp,
                            invoke,
                            base,
                        },
                    ),
                });
                if quiet {
                    editor.truncate_change_summaries(summaries);
                }
                let result = applied.map(|batch| {
                    Value::List(vec![
                        int(batch.rev),
                        Value::List(batch.nodes.into_iter().map(int).collect()),
                    ])
                });
                self.reply(id, result);
            }
            Ok(LispToCore::Subscribe {
                id,
                event,
                handler: Some(handler),
                function,
                package,
                buffer,
            }) => {
                // A named handler (protocol 11, decision 0056). `after-change` is
                // `after-change-functions`; its hooks come from the transaction log.
                let after_change = event == AFTER_CHANGE || event == AFTER_CHANGE_FUNCTIONS.name;
                let event = match after_change {
                    true => AFTER_CHANGE_FUNCTIONS.name.to_owned(),
                    false => event,
                };
                if let Err(error) = self.check_own_id(handler, "the handler") {
                    self.reply(id, Err(error));
                    return None;
                }
                // The file that added it, as the runtime's loader names it (R5, R89): what
                // the handler is listed under, and whose package's disabling stops it. The
                // owner's code that adds it in another principal's chain adds it for that
                // principal (settings-hooks-modes R88).
                let package = Some(
                    self.principal_of(editor, None, package.clone())
                        .unwrap_or_else(|| self.known_package(package)),
                );
                let hook = LispHook {
                    handler: handler as i64,
                    event,
                    function: function.unwrap_or_else(|| "(anonymous)".to_owned()),
                    package,
                    buffer,
                };
                let result =
                    dispatch(editor, req::AddLispHook { hook }).map(|()| Value::Bool(true));
                if result.is_ok() && after_change && !self.hooks {
                    self.hooks = true;
                    self.mail.set_change_tracking(editor, true);
                }
                self.reply(id, result);
            }
            Ok(LispToCore::Unsubscribe { id, handler }) => {
                if let Err(error) = self.check_own_id(handler, "the handler") {
                    self.reply(id, Err(error));
                    return None;
                }
                let removed = dispatch(
                    editor,
                    req::RemoveLispHook {
                        handler: handler as i64,
                    },
                );
                // The last of `after-change-functions` gone, and no whole subscription:
                // stop keeping transaction summaries no one will be sent.
                if self.hooks
                    && !self.whole_after_change
                    && !editor.has_lisp_hooks(AFTER_CHANGE_FUNCTIONS.name)
                {
                    self.hooks = false;
                    self.mail.set_change_tracking(editor, false);
                }
                self.reply(id, Ok(Value::Bool(removed)));
            }
            Ok(LispToCore::Subscribe { id, event, .. }) => {
                if event == AFTER_CHANGE {
                    if !self.hooks {
                        self.hooks = true;
                        self.mail.set_change_tracking(editor, true);
                    }
                    self.whole_after_change = true;
                    self.reply(id, Ok(Value::Bool(true)));
                } else {
                    self.reply(
                        id,
                        Err(WireError::new(
                            error_kind::UNKNOWN_EVENT,
                            format!("no hook event {event:?}"),
                        )),
                    );
                }
            }
            // Whether a library may run as the owner (protocol 23): asked only by the owner's
            // runtime, answered once the owner has said (R72).
            Ok(LispToCore::Query {
                id,
                query: edom_core::Query::LibraryApproval { path },
                ..
            }) => {
                if self.role() != Role::Owner {
                    self.reply(
                        id,
                        Err(WireError::new(
                            error_kind::EFFECT_DENIED,
                            "only the owner's runtime loads libraries that run as the owner",
                        )),
                    );
                    return None;
                }
                match dispatch(editor, req::LibraryApproval { path: &path }) {
                    edom_core::library_approval::LibraryAnswer::Waiting => {
                        self.library_asks.push((id, path));
                        // While the init files load, the owner must see the question to
                        // answer it: the handshake ends here and `ready` comes later.
                        if !self.ready {
                            self.prompted_at_startup = true;
                        }
                    }
                    answer => self.answer_library(editor, id, answer),
                }
            }
            Ok(LispToCore::Query {
                id,
                buffer,
                query,
                invoke,
                package,
            }) => {
                // A query of an invoke that has ended (a thread the command started) is
                // refused, as its batches are (principals R40, R57).
                if let Some(gone) = invoke.filter(|id| !self.live.contains_key(id)) {
                    self.reply(
                        id,
                        Err(WireError::new(
                            error_kind::NOT_RUNNING,
                            format!("query for invoke {gone}, which is not running"),
                        )),
                    );
                    return None;
                }
                // Answered for the principal of the code that asks (version 21): a guarded
                // package reads a page only with a grant (browser-security R29, R52). A
                // query that neither its package nor its invoke proves the owner's (a
                // hook's function, a thread, remote control's `eval`, the sandbox) is
                // `(unknown)`'s, never the owner's (principals R54, R57).
                let (principal, chain) = self.chain_of(editor, invoke, package);
                let typed = self.core_principal(principal, invoke);
                let result = editor.with_chain(typed, chain, |ed| {
                    dispatch(
                        ed,
                        req::AnswerQuery {
                            buffer,
                            query: &query,
                        },
                    )
                });
                self.reply(id, result);
            }
            Ok(LispToCore::DefineCommand {
                id,
                name,
                effect,
                doc,
                source,
                package,
            }) => {
                // A native command keeps its name: Lisp cannot put itself behind `save-buffer`
                // and have describe-key say it is the core's (security audit A-12).
                // Except a use-package stub, which its own package replaces (decision 0065).
                let own_stub = editor.is_lazy_stub(&name)
                    && package.as_deref().is_some_and(|p| {
                        editor.command_package(&name)
                            == Some(self.known_package(Some(p.to_owned())).as_str())
                    });
                if editor.command_kind(&name) == Some(HandlerKind::Native) && !own_stub {
                    self.reply(
                        id,
                        Err(WireError::new(
                            error_kind::BAD_MESSAGE,
                            format!("{name} is a native command and cannot be redefined"),
                        )),
                    );
                    return None;
                }
                // The package is the loader's, not the command's claim of a file: what
                // describe-key names, and what the command's requests are made as (P-22).
                // Remote control's eval runtime defines its one command as remote control's (R71).
                let package = match self.role() {
                    Role::Eval => edom_core::REMOTE_CONTROL.to_owned(),
                    _ => self.known_package(package),
                };
                // `(unknown)` owns no command (principals R63), but the runtime's own
                // plumbing that runs each mode's body as the mode's package.
                if package == UNKNOWN_PACKAGE && name != edom_core::major_mode::RUN_MODE_BODY {
                    self.reply(
                        id,
                        Err(WireError::new(
                            edom_core::PACKAGE_ERROR,
                            format!(
                                "define-command {name}: its file was not loaded by the host or \
                                 while the init files loaded"
                            ),
                        )),
                    );
                    return None;
                }
                // The eval runtime defines only its own command (checked by the connection):
                // an evaluator the core marks so, which a guarded package may never take.
                let checked = match self.role() {
                    Role::Eval => Ok(()),
                    _ => editor.lisp_may_define_command(&name, &package),
                };
                if let Err(error) = checked {
                    self.reply(id, Err(error));
                    return None;
                }
                // Its invokes go to the runtime that defined it (SEC-0150).
                self.mail.note_command(&name);
                let spec = CommandSpec {
                    name,
                    effect,
                    doc,
                    source,
                };
                dispatch(editor, req::DefineLispCommand { spec, package });
                self.reply(id, Ok(Value::Bool(true)));
            }
            Ok(LispToCore::BindKey {
                id,
                layer,
                key,
                command,
                label,
                package,
                invoke,
            }) => {
                // Kept apart from edom's own bindings, so that `reload-init` can put the
                // layer back as it was (decision 0035). A guarded package binds only in its
                // own keymaps, to its own commands (spec/input/keymaps.md#R90).
                let result = self
                    .may_bind(editor, invoke, package, &layer, &key, Some(&command))
                    .and_then(|()| {
                        dispatch(
                            editor,
                            req::BindLispKey {
                                layer: &layer,
                                key: &key,
                                command: &command,
                                label: label.as_deref(),
                            },
                        )
                    })
                    .map(|()| Value::Bool(true));
                self.reply(id, result);
            }
            Ok(LispToCore::DefinePackage {
                id,
                name,
                kind,
                version,
                description,
                depends,
                source,
            }) => {
                // `source` is the runtime loader's name for the file, as a command's
                // package is (P-22). While the runtime loads (the init files, which have
                // the owner's rights, and the packages the host gave it) a library the
                // init files load (`elisp-package`) becomes known by declaring itself, so
                // its commands are its own and its refusals are asked about (C-15,
                // decision 0050). After `ready` only a known file may declare a package.
                // The sandbox makes no name known this way: it names only the packages it was
                // given (spec/security/broker.md#R50).
                let source = self.known_package(Some(source));
                let result = match edom_core::PackageKind::from_name(&kind) {
                    _ if source == UNKNOWN_PACKAGE => Err(WireError::new(
                        edom_core::PACKAGE_ERROR,
                        format!(
                            "define-package {name}: its file was not loaded by the host or \
                             while the init files loaded"
                        ),
                    )),
                    Some(kind @ (edom_core::PackageKind::Lisp | edom_core::PackageKind::Elisp)) => {
                        let manifest = edom_core::LispManifest {
                            name,
                            kind,
                            version,
                            summary: description,
                            depends,
                            source,
                        };
                        dispatch(editor, req::DefineLispPackage { manifest }).map(Value::Bool)
                    }
                    _ => Err(WireError::new(
                        error_kind::BAD_MESSAGE,
                        format!("define-package: kind {kind} is not lisp or elisp"),
                    )),
                };
                self.reply(id, result);
            }
            Ok(LispToCore::DefineSetting {
                id,
                name,
                kind,
                default,
                doc,
                local,
                source,
                package,
            }) => {
                // The file is the loader's, as for a command (P-22): a package's settings
                // are defined only by its own file (decision 0055).
                let source_file = self.known_package(package);
                let result = if source_file == UNKNOWN_PACKAGE {
                    Err(WireError::new(
                        edom_core::PACKAGE_ERROR,
                        format!(
                            "define-setting {name}: its file was not loaded by the host or \
                             while the init files loaded"
                        ),
                    ))
                } else {
                    let def = edom_core::LispSettingDef {
                        name,
                        kind,
                        default,
                        doc,
                        local,
                        at: Some(source),
                        source: source_file,
                    };
                    dispatch(editor, req::DefineLispSetting { def })
                };
                self.reply(id, result);
            }
            Ok(LispToCore::DefineMode {
                id,
                name,
                doc,
                global,
                lighter,
                layer,
                source,
                package,
                body,
                init_value,
            }) => {
                // A minor mode the file defines (decision 0057): its command is the file's,
                // so it is set aside while the file's package is disabled.
                let source_file = self.known_package(package);
                // `(unknown)` owns no mode (principals R63).
                if source_file == UNKNOWN_PACKAGE {
                    self.reply(
                        id,
                        Err(WireError::new(
                            edom_core::PACKAGE_ERROR,
                            format!(
                                "define-mode {name}: its file was not loaded by the host or \
                                 while the init files loaded"
                            ),
                        )),
                    );
                    return None;
                }
                let mode = req::DefineLispMode {
                    name: &name,
                    doc: &doc,
                    global,
                    lighter: lighter.as_deref(),
                    layer: layer.as_deref(),
                    source,
                    package: Some(source_file),
                    body,
                    init_value,
                };
                let result = dispatch(editor, mode).map(|()| Value::Bool(true));
                self.reply(id, result);
            }
            Ok(LispToCore::Advise {
                id,
                name,
                kind,
                how,
                handler,
                function,
                package,
                depth,
                invoke,
                label,
                source,
            }) => {
                // Advice (decisions 0060, 0185), the file that added it its principal.
                // Inside an invoke, the invoke's principal (spec/security/principals.md#R48).
                if let Err(error) = self.check_own_id(handler, "the advice") {
                    self.reply(id, Err(error));
                    return None;
                }
                let package = match self.binding_principal(editor, invoke, package.clone()) {
                    Ok(principal) => principal.unwrap_or_else(|| self.known_package(package)),
                    Err(error) => {
                        self.reply(id, Err(error));
                        return None;
                    }
                };
                // What it advises runs in another runtime (a native command runs in the
                // owner's): this runtime's advice would not run there (decision 0185).
                let elsewhere = kind == edom_protocol::AdviceKind::Command
                    && self.mail.shared()
                    && match editor.function_info(&name) {
                        Some(_) => self.mail.runtime_of_function(&name) != self.role(),
                        None => self.mail.runtime_of(editor, &name, &[]) != self.role(),
                    };
                let shown = edom_core::unicode::shown_name(&name, 200);
                let result = match edom_core::AdviceHow::parse(&how) {
                    None => Err(WireError::new(
                        error_kind::BAD_MESSAGE,
                        format!("advice combines as one of Emacs's combinators, not :{how}"),
                    )),
                    Some(how) => {
                        let advice = edom_core::LispAdvice {
                            handler: handler as i64,
                            name,
                            kind,
                            how,
                            function: function.unwrap_or_else(|| "(anonymous)".to_owned()),
                            package: Some(package),
                            depth: depth.clamp(-100, 100),
                            label,
                            source,
                        };
                        dispatch(editor, req::AddLispAdvice { advice })
                    }
                }
                .and_then(|()| match elsewhere {
                    false => Ok(()),
                    true => {
                        dispatch(
                            editor,
                            req::RemoveLispAdvice {
                                handler: handler as i64,
                            },
                        );
                        Err(WireError::new(
                            error_kind::EFFECT_DENIED,
                            format!(
                                "{shown} runs in another Lisp runtime than this advice, which \
                                 would not run there"
                            ),
                        ))
                    }
                })
                .map(|()| Value::Bool(true));
                self.reply(id, result);
            }
            Ok(LispToCore::ReadFromMinibuffer {
                id,
                invoke,
                package,
                prompt,
                initial,
                candidates,
                require_match,
                history,
                category,
                kind,
                dir,
                default,
            }) => {
                let read = edom_core::LispRead {
                    prompt,
                    initial,
                    candidates,
                    require_match,
                    history,
                    category,
                    kind,
                    dir,
                    default,
                };
                // A prompt is local (decision 0075): a pure command cannot open one. What
                // the owner answers goes back to the command, held to its own class.
                // Outside an invoke (a hook function, a process callback, an init file:
                // protocol 15, decision 0094) there is no class to hold it to.
                // The prompt is the principal's that reads (SEC-0091): only it accepts it.
                let principal = match invoke {
                    Some(invoke) => self.request_principal(editor, invoke, package),
                    None => self.package_principal(editor, package),
                };
                // A prompt's request id is the editor's name for it: the sandbox's are its
                // own (R61).
                if let Err(error) = self.check_own_id(id, "the prompt") {
                    self.reply(id, Err(error));
                    return None;
                }
                let typed = self.core_principal(principal, invoke);
                let opened = match invoke {
                    None => editor
                        .with_principal(typed, |ed| {
                            dispatch(ed, req::ReadFromMinibuffer { request: id, read })
                        })
                        .map(|()| None),
                    Some(invoke) => match self.live.get(&invoke) {
                        None => Err(WireError::new(
                            error_kind::NOT_RUNNING,
                            format!(
                                "read-from-minibuffer for invoke {invoke}, which is not running"
                            ),
                        )),
                        Some(live) if !live.effect.permits(Effect::Local) => Err(WireError::new(
                            error_kind::EFFECT_DENIED,
                            format!(
                                "{} is declared {} and may not open a prompt, which is local",
                                live.command, live.effect
                            ),
                        )),
                        Some(live) => {
                            let root = live.root;
                            editor
                                .with_principal(typed, |ed| {
                                    dispatch(ed, req::ReadFromMinibuffer { request: id, read })
                                })
                                .map(|()| Some(root))
                        }
                    },
                };
                match opened {
                    Err(error) => self.reply(id, Err(error)),
                    Ok(None) => {
                        // While the init files load, the owner must see the prompt to
                        // answer it: the handshake ends here and `ready` comes later.
                        if !self.ready {
                            self.prompted_at_startup = true;
                        }
                    }
                    Ok(Some(root)) => {
                        self.asked.insert(id, root);
                        if self.foreground == Some(root) {
                            self.prompted = true;
                        }
                    }
                }
            }
            Ok(LispToCore::Unadvise { id, handler }) => {
                if let Err(error) = self.check_own_id(handler, "the advice") {
                    self.reply(id, Err(error));
                    return None;
                }
                let removed = dispatch(
                    editor,
                    req::RemoveLispAdvice {
                        handler: handler as i64,
                    },
                );
                self.reply(id, Ok(Value::Bool(removed)));
            }
            Ok(LispToCore::DefineDerivedMode {
                id,
                name,
                parent,
                doc,
                mode_name,
                layer,
                source,
                package,
                body,
            }) => {
                // A major mode the file defines (decision 0061): its command is the file's.
                let source_file = self.known_package(package);
                // `(unknown)` owns no mode (principals R63).
                if source_file == UNKNOWN_PACKAGE {
                    self.reply(
                        id,
                        Err(WireError::new(
                            edom_core::PACKAGE_ERROR,
                            format!(
                                "define-derived-mode {name}: its file was not loaded by the \
                                 host or while the init files loaded"
                            ),
                        )),
                    );
                    return None;
                }
                let mode = req::DefineLispMajorMode {
                    name: &name,
                    parent: parent.as_deref(),
                    doc: &doc,
                    mode_name: &mode_name,
                    layer: layer.as_deref(),
                    source,
                    package: Some(source_file),
                    body,
                };
                let result = dispatch(editor, mode).map(|()| Value::Bool(true));
                self.reply(id, result);
            }
            Ok(LispToCore::UnbindKey {
                id,
                layer,
                key,
                package,
                invoke,
            }) => {
                let result = self
                    .may_bind(editor, invoke, package, &layer, &key, None)
                    .and_then(|()| {
                        dispatch(
                            editor,
                            req::UnbindLispKey {
                                layer: &layer,
                                key: &key,
                            },
                        )
                    })
                    .map(Value::Bool);
                self.reply(id, result);
            }
            Ok(LispToCore::DefineFace {
                id,
                name,
                doc,
                inherit,
                foreground,
                background,
                italic,
                bold,
                package,
            }) => {
                let result = edom_core::FaceSpec::from_lisp(
                    name,
                    doc,
                    inherit,
                    &foreground,
                    &background,
                    italic,
                    bold,
                )
                .and_then(|spec| {
                    // A guarded package's face, checked here whatever the runtime checked:
                    // no face of edom's or another's, and readable in every theme (R65, R66).
                    let principal = self.package_principal(editor, package.clone());
                    if let Some(principal) = principal {
                        editor.guarded_face_problem(&principal, package.as_deref(), &spec)?;
                    }
                    dispatch(editor, req::DefineLispFace { spec, package })
                })
                .map(|()| Value::Bool(true));
                self.reply(id, result);
            }
            Ok(LispToCore::LabelKey {
                id,
                layer,
                key,
                label,
                package,
                invoke,
            }) => {
                let result = self
                    .may_bind(editor, invoke, package, &layer, &key, None)
                    .and_then(|()| {
                        dispatch(
                            editor,
                            req::LabelLispKey {
                                layer: &layer,
                                key: &key,
                                label: label.as_deref(),
                            },
                        )
                    })
                    .map(|()| Value::Bool(true));
                self.reply(id, result);
            }
            Ok(LispToCore::Message { text, echo: true }) => {
                dispatch(editor, req::EchoMessage { message: text })
            }
            // Only for *Messages* (protocol 16): a registration refused while a package
            // loads, which the owner reads when they look (decision 0126).
            Ok(LispToCore::Message { text, echo: false }) => {
                dispatch(editor, req::LogMessage { text: &text })
            }
            Ok(LispToCore::PackageLoaded { name, error }) => {
                let asked = self.loading_packages.remove(&name);
                // The sandbox says loaded, or failed, only what it was sent to load: else it
                // could have the owner's runtime run a `#:config` early, or fail a package
                // the owner's runtime holds (broker R71).
                if !asked && self.role().holds_packages() {
                    log(format_args!(
                        "refusing package-loaded for {name}, which the sandbox was not asked to load"
                    ));
                    return None;
                }
                // Its `#:config` is the owner's runtime's to run first (SEC-0150): that
                // runtime says it loaded once the config has run.
                // A package loaded as another's library is that package's runtime's to have
                // loaded: its load is answered where it was loaded as itself (R73).
                if self.copies.remove(&name) {
                    if let Some(error) = error {
                        let message = format!(
                            "{name} did not load in the runtime of {}, which needs it: {error}",
                            self.alone.as_deref().unwrap_or(UNKNOWN_PACKAGE)
                        );
                        dispatch(editor, req::EchoMessage { message });
                    }
                    return None;
                }
                if error.is_none() && self.role().holds_packages() && self.mail.shared() {
                    self.mail.note_loaded(&name);
                    return None;
                }
                let result = error.map_or(Ok(()), Err);
                dispatch(
                    editor,
                    req::PackageLoaded {
                        name: &name,
                        result,
                    },
                );
            }
            Ok(LispToCore::GcPause { us, major }) => {
                if self.gc_pauses.len() == MAX_GC_PAUSES {
                    self.gc_pauses.pop_front();
                }
                self.gc_pauses.push_back(GcPause { micros: us, major });
            }
            Ok(LispToCore::Done { id, result }) => {
                // Its progress reporters are done with it (decision 0102).
                dispatch(editor, req::InvokeEnded { invoke: id });
                return Some((id, result));
            }
            Ok(LispToCore::RunCommand {
                id,
                invoke,
                buffer,
                command,
                args,
                prefix_arg,
                package,
                original,
            }) => {
                let quiet = invoke.is_some_and(|invoke| self.in_after_change_run(invoke));
                let summaries = editor.change_summaries_len();
                // A hook run this command causes is one deeper than the run asking (R64).
                editor.set_hook_cause(self.hook_cause(invoke));
                let ran = match invoke {
                    Some(invoke) => self.run_command(
                        editor, id, invoke, buffer, &command, args, prefix_arg, original, package,
                    ),
                    None => self
                        .run_command_while_loading(editor, package, &command, args, prefix_arg)
                        .map(Some),
                };
                editor.set_hook_cause(None);
                if quiet {
                    editor.truncate_change_summaries(summaries);
                }

                match ran {
                    Ok(Some(value)) => self.reply(id, Ok(value)),
                    Ok(None) => {}
                    Err(error) => self.reply(id, Err(error)),
                }
            }
            Ok(LispToCore::DefineFunction {
                id,
                name,
                doc,
                source,
                effect,
                package,
            }) => {
                // The package is the loader's, as for a command (P-22): what owns the cell.
                let package = self.known_package(package);
                let defined = match package == UNKNOWN_PACKAGE {
                    true => Err(WireError::new(
                        edom_core::PACKAGE_ERROR,
                        format!(
                            "define-function {name}: its file was not loaded by the host or \
                             while the init files loaded"
                        ),
                    )),
                    false => dispatch(
                        editor,
                        req::DefineLispFunction {
                            name: &name,
                            doc: &doc,
                            source,
                            effect,
                            package: &package,
                        },
                    ),
                };
                // Its calls go to the runtime that defined it (SEC-0150).
                if defined.is_ok() {
                    self.mail.note_function(&name);
                }
                self.reply(id, defined.map(|()| Value::Bool(true)));
            }
            Ok(LispToCore::DefineHook {
                id,
                name,
                doc,
                args,
                owner_only,
                package,
            }) => {
                // The package is the loader's, as for a function (P-22): what owns the hook.
                let package = self.known_package(package);
                let spec = edom_core::package::HookSpec {
                    name: name.clone(),
                    doc,
                    args,
                    owner_only,
                };
                let defined = match package == UNKNOWN_PACKAGE {
                    true => Err(WireError::new(
                        edom_core::PACKAGE_ERROR,
                        format!(
                            "define-hook {name}: its file was not loaded by the host or while \
                             the init files loaded"
                        ),
                    )),
                    false => dispatch(
                        editor,
                        req::DefineLispHook {
                            spec,
                            package: &package,
                        },
                    ),
                };
                self.reply(id, defined.map(|()| Value::Bool(true)));
            }
            Ok(LispToCore::RunHook {
                id,
                invoke,
                name,
                args,
                package,
            }) => {
                if let Some(invoke) = invoke.filter(|i| !self.live.contains_key(i)) {
                    self.reply(
                        id,
                        Err(WireError::new(
                            error_kind::NOT_RUNNING,
                            format!("run-hook for invoke {invoke}, which is not running"),
                        )),
                    );
                    return None;
                }
                let (principal, chain) = self.chain_of(editor, invoke, package);
                let typed = self.core_principal(principal, invoke);
                // A run of a hook its own functions cause is one deeper (R64).
                editor.set_hook_cause(self.hook_cause(invoke));
                let ran = editor.with_chain(typed, chain, |editor| {
                    dispatch(editor, req::RunLispHook { name: &name, args })
                });
                editor.set_hook_cause(None);
                self.reply(id, ran.map(|()| Value::Bool(true)));
            }
            Ok(LispToCore::ProvideService {
                id,
                service,
                function,
                package,
            }) => {
                // The file that answers it, as for a hook's function (R5, R89).
                let package = self
                    .principal_of(editor, None, package.clone())
                    .unwrap_or_else(|| self.known_package(package));
                let provided = dispatch(
                    editor,
                    req::ProvideLispService {
                        service: &service,
                        function: &function,
                        package: &package,
                    },
                );
                self.reply(id, provided.map(|()| Value::Bool(true)));
            }
            Ok(LispToCore::ServiceSet {
                id,
                invoke,
                service,
                buffer,
                value,
                package,
            }) => {
                if let Some(invoke) = invoke.filter(|i| !self.live.contains_key(i)) {
                    self.reply(
                        id,
                        Err(WireError::new(
                            error_kind::NOT_RUNNING,
                            format!("service-set for invoke {invoke}, which is not running"),
                        )),
                    );
                    return None;
                }
                let (principal, chain) = self.chain_of(editor, invoke, package.clone());
                let owner = principal
                    .clone()
                    .unwrap_or_else(|| self.known_package(package));
                let typed = self.core_principal(principal, invoke);
                let set = editor.with_chain(typed, chain, |editor| {
                    let set = req::SetLispService {
                        service: &service,
                        buffer,
                        value: &value,
                        package: &owner,
                    };
                    dispatch(editor, set)
                });
                self.reply(id, set.map(|()| Value::Bool(true)));
            }
            Ok(LispToCore::Call {
                id,
                invoke,
                function,
                args,
                package,
            }) => {
                let called = self.call_function(editor, id, invoke, &function, args, package);
                match called {
                    Ok(Some(value)) => self.reply(id, Ok(value)),
                    Ok(None) => {}
                    Err(error) => self.reply(id, Err(error)),
                }
            }
            Ok(LispToCore::CreateBuffer {
                id,
                invoke,
                name,
                text,
                show,
                package,
            }) => {
                // Shown in the selected window only for the owner's code, or for a
                // principal's own command (started by a key): never from a hook's function,
                // a timer, a process callback or a thread, which would put the keys the
                // owner meant for his buffer into one the package reads (principals R64).
                if show {
                    let principal = self.principal_of(editor, invoke, package);
                    let own_command = |live: &Live| {
                        !live.by_function && live.hook.is_none() && live.principal == principal
                    };
                    let may_show = match &principal {
                        None => true,
                        Some(_) => invoke
                            .and_then(|invoke| self.live.get(&invoke))
                            .is_some_and(own_command),
                    };
                    if !may_show {
                        let who = principal.unwrap_or_default();
                        self.reply(
                            id,
                            Err(WireError::new(
                                error_kind::EFFECT_DENIED,
                                format!(
                                    "{} may not show a buffer now: only its own command, run \
                                     by a key, may",
                                    who
                                ),
                            )),
                        );
                        return None;
                    }
                }
                // Making a buffer changes editor state that is not in the undo log: `local`.
                let allowed = match invoke.map(|invoke| (invoke, self.live.get(&invoke))) {
                    None => Ok(()),
                    Some((invoke, None)) => Err(WireError::new(
                        error_kind::NOT_RUNNING,
                        format!("create-buffer for invoke {invoke}, which is not running"),
                    )),
                    Some((_, Some(live))) if !live.effect.permits(Effect::Local) => {
                        Err(WireError::new(
                            error_kind::EFFECT_DENIED,
                            format!(
                                "{} is declared {} and may not make a buffer, which is local",
                                live.command, live.effect
                            ),
                        ))
                    }
                    Some(_) => Ok(()),
                };
                let result = allowed
                    .and_then(|()| {
                        let create = req::CreateNamedBuffer {
                            name: &name,
                            text: &text,
                            show,
                        };
                        dispatch(editor, create)
                    })
                    .map(|(buffer, name)| {
                        Value::List(vec![
                            Value::Int(i64::try_from(buffer).unwrap_or(i64::MAX)),
                            Value::Str(name),
                        ])
                    });
                self.reply(id, result);
            }
            Ok(LispToCore::ProcessStart {
                id,
                invoke,
                program,
                args,
                dir,
                env,
                package,
            }) => {
                let package = self.known_package(package);
                let spec = (program, args, dir, env);
                let result = self.process_start(editor, invoke, spec.clone(), package.clone());
                // Remote control's eval waits for the owner's answer instead of failing.
                let grant = Grant::new(
                    edom_core::REMOTE_CONTROL,
                    GrantKind::Process,
                    spec.0.clone(),
                );
                let eval = invoke
                    .and_then(|invoke| self.live.get(&invoke))
                    .is_some_and(|live| live.command == edom_core::remote_control::REMOTE_EVAL);
                match result {
                    Err(refused) if eval && editor.grant_undecided(&grant) => {
                        self.held_starts.push(HeldStart {
                            id,
                            invoke,
                            spec,
                            claimed: package,
                            grant,
                            refused,
                        });
                    }
                    result => self.reply(id, result),
                }
            }
            Ok(LispToCore::AccessRefused {
                package,
                kind,
                target,
            }) => {
                // A guard of the runtime refused a package the network or a file: ask the
                // owner (SEC-0070). A package this host did not load is not asked about.
                let package = self.known_package(Some(package));
                match GrantKind::parse(&kind) {
                    Some(kind @ (GrantKind::Net | GrantKind::File))
                        if package != UNKNOWN_PACKAGE && !target.is_empty() =>
                    {
                        let who = format!("Lisp package {package}");
                        let grant = Grant::new(package, kind, target);
                        dispatch(editor, req::AskForGrant { grant, who });
                    }
                    _ => log(format_args!("ignoring access-refused {kind} for {package}")),
                }
            }
            Ok(LispToCore::ProcessSend {
                id,
                process,
                data,
                invoke,
                package,
            }) => {
                let result = self
                    .process_request_principal(editor, invoke, package)
                    .and_then(|principal| self.own_process(process, principal.as_deref()))
                    .and_then(|()| {
                        let bytes = data.as_bytes();
                        dispatch(editor, req::ProcessSend { process, bytes })
                    })
                    .map(|()| Value::Bool(true));
                self.reply(id, result);
            }
            Ok(LispToCore::ProcessClose {
                id,
                process,
                invoke,
                package,
            }) => {
                let result = self
                    .process_request_principal(editor, invoke, package)
                    .and_then(|principal| self.own_process(process, principal.as_deref()))
                    .and_then(|()| dispatch(editor, req::ProcessClose { process }))
                    .map(|()| Value::Bool(true));
                self.reply(id, result);
            }
            Ok(LispToCore::ProcessKill {
                id,
                process,
                invoke,
                package,
            }) => {
                let result = self
                    .process_request_principal(editor, invoke, package)
                    .and_then(|principal| self.own_process(process, principal.as_deref()))
                    .and_then(|()| dispatch(editor, req::ProcessKill { process }))
                    .map(|()| Value::Bool(true));
                self.reply(id, result);
            }
            Ok(LispToCore::File {
                id,
                op,
                path,
                data,
                invoke,
                package,
            }) => {
                let principal = match self.process_request_principal(editor, invoke, package) {
                    Ok(principal) => principal,
                    Err(error) => {
                        self.reply(id, Err(error));
                        return None;
                    }
                };
                // Only the request's form is checked here: its path is resolved and its grant
                // checked on the worker, just before it is made, so that a slow volume does
                // not hold the editor's thread and no request queued before it can change
                // what it names (broker R68, R75, R76).
                match parse_file_request(editor, principal.as_deref(), &op, &path, data) {
                    Ok(request) => self.make_file_request(id, request),
                    Err(error) => self.reply(id, Err(error)),
                }
            }
            Ok(LispToCore::Net {
                id,
                url,
                invoke,
                package,
            }) => {
                if let Err(error) = self.refuse_ended(invoke) {
                    self.reply(id, Err(error));
                    return None;
                }
                let (principal, chain) = self.chain_of(editor, invoke, package);
                match net_request(editor, principal, chain, &url) {
                    Ok(fetch) => self.make_net_request(editor, id, fetch),
                    Err(error) => self.reply(id, Err(error)),
                }
            }
            Ok(LispToCore::Hello { .. }) => log("ignoring hello after the handshake started"),
            Ok(LispToCore::Ready) if self.ready => log("ignoring a second ready"),
            // The init files asked the owner something and have now loaded (decision 0094).
            Ok(LispToCore::Ready) => self.on_ready(editor),
            Err(DecodeError::UnknownTag(tag)) => {
                log(format_args!("ignoring message with unknown tag {tag}"));
            }
            Err(DecodeError::NotAMessage) => {
                self.fail("protocol error: a frame did not hold a message".to_owned());
                self.runtime_gone(editor);
            }
            Err(DecodeError::Malformed { tag, id, reason }) => {
                let error = WireError::new(
                    error_kind::BAD_MESSAGE,
                    format!("malformed {tag}: {reason}"),
                );
                match (tag.as_str(), id) {
                    (
                        "ops" | "query" | "define-command" | "bind-key" | "label-key"
                        | "define-face" | "subscribe" | "unsubscribe" | "define-mode"
                        | "run-command" | "create-buffer" | "process-start" | "process-send"
                        | "process-close" | "process-kill" | "file" | "net",
                        Some(id),
                    ) => {
                        self.reply(id, Err(error));
                    }
                    // A malformed `done` still ends its invoke, as a failure.
                    ("done", Some(id)) => return Some((id, Err(error))),
                    (
                        "ops" | "query" | "define-command" | "bind-key" | "label-key"
                        | "define-face" | "subscribe" | "unsubscribe" | "define-mode" | "done"
                        | "run-command" | "create-buffer" | "process-start" | "process-send"
                        | "process-close" | "process-kill" | "file" | "net",
                        None,
                    ) => {
                        // It cannot be answered, and the peer would wait for the answer forever.
                        self.fail(format!("protocol error: {error} (no usable id)"));
                        self.runtime_gone(editor);
                    }
                    _ => log(format_args!("ignoring {error}")),
                }
            }
        }
        None
    }
}

impl LispHost {
    /// Start a program for the runtime. Running a program is `external`: a command that
    /// declared less may not. Outside any command (an init file, a process callback) there
    /// is no class to hold the request to; the capability check still sees it.
    fn process_start(
        &mut self,
        editor: &mut Editor,
        invoke: Option<InvokeId>,
        (program, args, dir, env): ProcessSpec,
        claimed: String,
    ) -> Result<Value, WireError> {
        let command = match invoke.map(|invoke| (invoke, self.live.get(&invoke))) {
            None => None,
            Some((invoke, None)) => {
                return Err(WireError::new(
                    error_kind::NOT_RUNNING,
                    format!("process-start for invoke {invoke}, which is not running"),
                ))
            }
            Some((_, Some(live))) if !live.effect.permits(Effect::External) => {
                return Err(WireError::new(
                    error_kind::EFFECT_DENIED,
                    format!(
                        "{} is declared {} and may not run a program, which is external",
                        live.command, live.effect
                    ),
                ))
            }
            // A hook's run starts programs as the package of the function that asks, as
            // code outside a command does (decision 0121).
            Some((_, Some(live))) if live.hook.is_some() => None,
            Some((_, Some(live))) => Some(live.command.clone()),
        };
        if program.is_empty() {
            return Err(WireError::new(
                error_kind::BAD_MESSAGE,
                "process-start names no program",
            ));
        }
        let mut spec = ProcessCommand::new(program).args(args);
        spec.dir = dir.map(Into::into);
        spec.env = env;
        // For the principal of the request, decided as every other request is (R57, R60):
        // a guarded package's code as itself, in the owner's command too; the owner's
        // command another principal runs for that principal; remote control's command for
        // remote control however late; held to every other principal of its chain (R62).
        // The command is only the name the owner is asked about.
        let (mut started_for, chain) = self.chain_of(editor, invoke, Some(claimed.clone()));
        // Remote control's eval runs as its principal, whoever defined the command
        // (decision 0070).
        if command.as_deref() == Some(edom_core::remote_control::REMOTE_EVAL) {
            started_for = started_for.or_else(|| Some(edom_core::REMOTE_CONTROL.to_owned()));
        }
        // The owner's code asks under the package that defined his command, else the one
        // the runtime says is being loaded or called back (P-16, SEC-0069).
        let package = started_for.clone().unwrap_or_else(|| {
            command
                .as_deref()
                .and_then(|command| editor.command_package(command))
                .map_or(claimed, str::to_owned)
        });
        // A guarded package's program in a directory runs that directory's code (its git
        // configuration, its Makefile): only where the owner trusts (spec/platform/processes.md#R75).
        // With no directory it runs in edom's own working directory, whose code is held to
        // trust the same way (broker D47), but for the root (the app's, as macOS starts
        // it), which holds no project.
        if started_for.is_some() || !chain.is_empty() {
            let here = std::env::current_dir()
                .ok()
                .filter(|here| here.parent().is_some());
            if let Some(dir) = spec.dir.clone().or(here) {
                spec = spec.runs_code_from(dir);
            }
        }
        let typed = self.core_principal(started_for.clone(), invoke);
        // Decided for the typed principal and its chain (principals R83, P7): the owner's
        // code holds every program, whichever of his files asks (D42); a guarded principal
        // a grant covering the program with these arguments. The choke point then checks
        // what it checks for everyone (trust, the feature lists, a grant for one use).
        let request = edom_core::principal::Request {
            principal: typed.clone(),
            chain: chain.clone(),
        };
        let decided = editor.decide(
            &request,
            edom_core::principal::RequestKind::StartProgram {
                program: &spec.program,
                args: &spec.args,
            },
        );
        if let Err(refusal) = decided {
            if let Some(grant) = refusal.ask {
                let who = Principal::lisp(grant.package.clone(), command.clone()).to_string();
                dispatch(editor, req::AskForGrant { grant, who });
            }
            return Err(WireError::new(
                error_kind::PROCESS_DENIED,
                refusal.error.message,
            ));
        }
        let choke = match &typed {
            CorePrincipal::Owner(_) => Principal::Owner { command },
            _ => Principal::lisp(package, command),
        };
        let process = editor
            .with_chain(typed, chain, |editor| {
                let start = req::StartProcess {
                    command: &spec,
                    principal: &choke,
                };
                dispatch(editor, start)
            })
            .map_err(|error| process_error(&error))?;
        self.processes.insert(process);
        self.mail.note_process(process);
        self.process_principals.insert(process, started_for);
        Ok(Value::Int(i64::try_from(process).unwrap_or(i64::MAX)))
    }

    /// The principal a `process-send`, `-close` or `-kill` is made for: the invoke's (R9,
    /// R10), else the package the runtime names; `None` for the owner's code.
    fn process_request_principal(
        &self,
        editor: &Editor,
        invoke: Option<InvokeId>,
        package: Option<String>,
    ) -> Result<Option<String>, WireError> {
        self.refuse_ended(invoke)?;
        Ok(self.principal_of(editor, invoke, package))
    }

    /// Whether `process` is one this runtime started and still runs, and, for a request
    /// made for a principal other than the owner (`principal`), one started for it
    /// (spec/platform/processes.md#R76). The owner's code reaches every one.
    fn own_process(&self, process: ProcessId, principal: Option<&str>) -> Result<(), WireError> {
        let theirs = match principal {
            None => true,
            Some(principal) => self
                .process_principals
                .get(&process)
                .is_some_and(|started| started.as_deref() == Some(principal)),
        };
        if self.processes.contains(&process) && theirs {
            Ok(())
        } else {
            Err(WireError::new(
                error_kind::UNKNOWN_PROCESS,
                format!("no process {process} of this runtime is running"),
            ))
        }
    }
}

/// The most bytes one brokered file read or write carries (protocol 20).
const MAX_BROKERED_FILE: u64 = 8 * 1024 * 1024;

/// The most names one brokered directory listing gives.
const MAX_BROKERED_ENTRIES: usize = 100_000;

/// The most brokered file requests that wait for the file worker; past it one is refused.
const MAX_QUEUED_FILE_REQUESTS: usize = 64;

/// A brokered file request whose grant was checked, to be made on the file worker below
/// the handle of the directory its grant names (broker R80): no name on the way is
/// followed if it is a link, whatever is swapped in after the check.
struct FileJob {
    op: FileOp,
    /// The granted directory's handle and the path below it the grant allowed: links
    /// followed when it was checked, or, for a delete, its directory's only.
    at: (DirHandle, RelPath),
    bytes: Vec<u8>,
    /// For a rename or copy: where to, the same way, and whether what is there may be
    /// replaced.
    to: Option<(DirHandle, RelPath, bool)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FileOp {
    Read,
    Write,
    Append,
    List,
    Delete,
    /// `make-directory`; with `data` `parents`, its parents too (elisp-lite R119).
    MakeDirectory,
    /// `delete-directory` of an empty directory.
    DeleteDirectory,
    /// `rename-file` and `copy-file` to `data`, `1:PATH` to replace what is there or
    /// `0:PATH`.
    Rename,
    Copy,
}

/// A guarded package's file access that the OS refuses its sandboxed runtime, made by the
/// core under the package's `file` grants (protocol 20, spec/security/broker.md#R66), checked
/// and made at once, the owner asked on the editor's thread as the worker has him asked
/// (R24).
#[cfg(test)]
fn serve_file(
    editor: &mut Editor,
    principal: Option<&str>,
    op: &str,
    path: &str,
    data: Option<String>,
) -> Result<Value, WireError> {
    let request = parse_file_request(editor, principal, op, path, data)?;
    match check_file_request(request) {
        Ok(job) => run_file(job),
        Err(Refused::Error(error)) => Err(error),
        Err(Refused::Ask(ask)) => {
            let (grant, who, error) = *ask;
            dispatch(editor, req::AskForGrant { grant, who });
            Err(error)
        }
    }
}

/// A brokered file request as it came, its form checked: what it asks, of which path, for
/// whom, with the file access and the grants it is checked against when it is made.
struct FileRequest {
    files: edom_core::fs::FileAccess,
    /// The editor's own table of grants, shared: as they are when the request is made.
    grants: edom_core::Grants,
    principal: String,
    op: FileOp,
    path: std::path::PathBuf,
    /// `make-directory` of its parents too.
    parents: bool,
    bytes: Vec<u8>,
    /// For a rename or copy: where to, as given, and whether what is there may be replaced.
    to: Option<(std::path::PathBuf, bool)>,
}

/// Why a request is not made: an error, or a grant missing that the owner is to be asked
/// about (the grant, who asks) with the error the request is answered.
enum Refused {
    Error(WireError),
    Ask(Box<(Grant, String, WireError)>),
}

impl From<WireError> for Refused {
    fn from(error: WireError) -> Refused {
        Refused::Error(error)
    }
}

type FileAsks = Vec<(Grant, String)>;

/// The file worker's queue, and the flag that stops it making what is queued.
type FileWorker = (
    std::sync::mpsc::SyncSender<(RequestId, FileRequest)>,
    Arc<std::sync::atomic::AtomicBool>,
);

fn lock_asks(asks: &Mutex<FileAsks>) -> std::sync::MutexGuard<'_, FileAsks> {
    asks.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Check a brokered file request's form on the editor's thread, touching no file (broker
/// R76): the owner's code makes its own file accesses; the operation must be known and
/// every path absolute.
fn parse_file_request(
    editor: &Editor,
    principal: Option<&str>,
    op: &str,
    path: &str,
    data: Option<String>,
) -> Result<FileRequest, WireError> {
    let Some(principal) = principal else {
        return Err(WireError::new(
            error_kind::EFFECT_DENIED,
            "file: the owner's code reads and writes files itself",
        ));
    };
    let op = match op {
        "read" => FileOp::Read,
        "write" => FileOp::Write,
        "append" => FileOp::Append,
        "list" => FileOp::List,
        "delete" => FileOp::Delete,
        "make-directory" => FileOp::MakeDirectory,
        "delete-directory" => FileOp::DeleteDirectory,
        "rename" => FileOp::Rename,
        "copy" => FileOp::Copy,
        other => {
            return Err(WireError::new(
                error_kind::BAD_MESSAGE,
                format!("file: no operation {other}"),
            ))
        }
    };
    let path = std::path::Path::new(path);
    if !path.is_absolute() {
        return Err(WireError::new(
            error_kind::BAD_MESSAGE,
            format!("file: {} is not an absolute path", path.display()),
        ));
    }
    let to = match op {
        FileOp::Rename | FileOp::Copy => {
            let data = data.as_deref().unwrap_or("");
            let (replace, target) = match data.split_once(':') {
                Some(("1", target)) => (true, target),
                Some(("0", target)) => (false, target),
                _ => {
                    return Err(WireError::new(
                        error_kind::BAD_MESSAGE,
                        "file: a rename or copy names where to as 0:PATH or 1:PATH",
                    ))
                }
            };
            let target = std::path::Path::new(target);
            if !target.is_absolute() {
                return Err(WireError::new(
                    error_kind::BAD_MESSAGE,
                    format!("file: {} is not an absolute path", target.display()),
                ));
            }
            Some((target.to_path_buf(), replace))
        }
        _ => None,
    };
    let parents = op == FileOp::MakeDirectory && data.as_deref() == Some("parents");
    let bytes = match op {
        FileOp::Write | FileOp::Append => data
            .as_deref()
            .unwrap_or("")
            .chars()
            .map(|c| u8::try_from(u32::from(c)).ok())
            .collect::<Option<Vec<u8>>>()
            .ok_or_else(|| WireError::new(error_kind::BAD_MESSAGE, "file: data is not bytes"))?,
        _ if parents => b"parents".to_vec(),
        _ => Vec::new(),
    };
    Ok(FileRequest {
        files: editor.broker().files().clone(),
        grants: editor.grants().clone(),
        principal: principal.to_owned(),
        op,
        path: path.to_path_buf(),
        parents,
        bytes,
        to,
    })
}

/// Resolve a brokered file request and check its grant, on the file worker immediately
/// before it is made, against the grants as they are then (broker R75, R76): allowed only
/// when the path, links followed, is at or below a directory granted to its principal;
/// otherwise refused, naming the directory the owner is to be asked about (R24). A delete
/// is checked on the name given, its directory's links followed and not a link at the name
/// itself (R70).
fn check_file_request(request: FileRequest) -> Result<FileJob, Refused> {
    let FileRequest {
        files,
        grants,
        principal,
        op,
        path,
        parents,
        bytes,
        to,
    } = request;
    let path = path.as_path();
    let fs_error = |e: edom_core::fs::FsError| WireError::new("file-error", e.to_string());
    let in_its_directory = |path: &std::path::Path| {
        let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
            return Err(WireError::new(
                "file-error",
                format!("file: {} names no file", path.display()),
            ));
        };
        Ok(files.canonicalize(dir).map_err(fs_error)?.join(name))
    };
    // The path as the grant compares it: links followed; a file to be made, its
    // directory's; a name to be deleted, renamed or made, its directory's.
    let real = match op {
        // Its parents to be made too: resolved as far as they exist.
        FileOp::MakeDirectory if parents => {
            let mut rest = Vec::new();
            let mut at = path;
            loop {
                if let Ok(real) = files.canonicalize(at) {
                    break rest.iter().rev().fold(real, |real, name| real.join(name));
                }
                match (at.parent(), at.file_name()) {
                    (Some(parent), Some(name)) => {
                        rest.push(name.to_owned());
                        at = parent;
                    }
                    _ => {
                        return Err(WireError::new(
                            "file-error",
                            format!("file: {} names no directory", path.display()),
                        )
                        .into())
                    }
                }
            }
        }
        FileOp::Delete | FileOp::DeleteDirectory | FileOp::MakeDirectory | FileOp::Rename => {
            in_its_directory(path)?
        }
        _ => match files.canonicalize(path) {
            Ok(real) => real,
            Err(_) => in_its_directory(path)?,
        },
    };
    let to = match to {
        Some((target, replace)) => Some((in_its_directory(&target)?, replace)),
        None => None,
    };
    // Both ends of a rename or copy are checked.
    for checked in std::iter::once(&real).chain(to.as_ref().map(|(to, _)| to)) {
        refuse_ungranted(&grants, &principal, op, checked)?;
    }
    // Each reached through the handle of the directory its grant names (R80).
    let writes = !matches!(op, FileOp::Read | FileOp::List);
    let handle = |path: &std::path::Path| match grants.file_handle(&files, &principal, path, writes)
    {
        Ok(Some(found)) => Ok(found),
        Ok(None) => Err(WireError::new(
            "not-granted",
            format!("{principal} may not use {}", path.display()),
        )),
        Err(e) => Err(fs_error(e)),
    };
    let at = handle(&real)?;
    let to = match to {
        Some((target, replace)) => {
            let (dir, rel) = handle(&target)?;
            Some((dir, rel, replace))
        }
        None => None,
    };
    Ok(FileJob { op, at, bytes, to })
}

/// Refuse `real` unless a file grant of `principal` covers it, naming the directory the
/// owner is to be asked about (broker R24, R66).
fn refuse_ungranted(
    grants: &edom_core::Grants,
    principal: &str,
    op: FileOp,
    real: &std::path::Path,
) -> Result<(), Refused> {
    let wanted = Grant::new(
        principal,
        GrantKind::File,
        real.to_string_lossy().into_owned(),
    );
    if !grants.allows(&wanted) {
        let dir = match op {
            FileOp::List => real.to_path_buf(),
            _ => real
                .parent()
                .map_or_else(|| real.to_path_buf(), std::path::Path::to_path_buf),
        };
        return Err(Refused::Ask(Box::new((
            Grant::new(
                principal,
                GrantKind::File,
                dir.to_string_lossy().into_owned(),
            ),
            format!("Lisp package {principal}"),
            WireError::new(
                "not-granted",
                format!(
                    "{principal} may not use {} (the owner was asked)",
                    dir.display()
                ),
            ),
        ))));
    }
    Ok(())
}

/// The bytes a read's reply takes for `bytes` sent as a Latin-1 string: one character each,
/// two of UTF-8 above 127, two for a quote, a backslash or `\n` `\t` `\r`, ten for any
/// other control character (`\UXXXXXXXX`, `edom_protocol`'s writer).
fn latin_1_reply_len(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .map(|&b| match b {
            b'"' | b'\\' | b'\n' | b'\t' | b'\r' => 2,
            0..=0x1f | 0x7f => 10,
            0x80..=0xff => 2,
            _ => 1,
        })
        .sum()
}

/// Room left in a frame for a reply's envelope around a read's string.
const REPLY_ENVELOPE: usize = 4096;

/// Make a checked brokered file request (on the file worker, broker R68).
fn run_file(job: FileJob) -> Result<Value, WireError> {
    let FileJob {
        op,
        at: (dir, rel),
        mut bytes,
        to,
    } = job;
    let real = dir.shown(&rel);
    let fs_error = |e: edom_core::fs::FsError| match e.kind {
        edom_core::fs::FsErrorKind::TooLarge => WireError::new(
            error_kind::TOO_LARGE,
            format!(
                "file: {} is larger than {MAX_BROKERED_FILE} bytes, the most a brokered \
                 file request carries",
                real.display()
            ),
        ),
        _ => WireError::new("file-error", e.to_string()),
    };
    match op {
        FileOp::Read => {
            let read = dir.read(&rel, MAX_BROKERED_FILE).map_err(fs_error)?;
            // Bytes above 127 and control characters take more than one byte in the reply:
            // a file that would not fit one frame is refused with its size (R74).
            let len = latin_1_reply_len(&read);
            if len + REPLY_ENVELOPE > edom_protocol::MAX_FRAME_LEN {
                return Err(WireError::new(
                    error_kind::TOO_LARGE,
                    format!(
                        "file: {} is {} bytes, which as a reply would be {len} bytes, more than \
                         one frame holds ({} bytes)",
                        real.display(),
                        read.len(),
                        edom_protocol::MAX_FRAME_LEN
                    ),
                ));
            }
            Ok(Value::Str(read.iter().map(|b| char::from(*b)).collect()))
        }
        FileOp::Write | FileOp::Append => {
            if op == FileOp::Append {
                // The old bytes, followed by the new, or nothing written: a file that cannot
                // be read whole is never replaced by the new bytes alone (R69).
                match dir.read(&rel, MAX_BROKERED_FILE) {
                    Ok(mut old) => {
                        old.append(&mut bytes);
                        bytes = old;
                    }
                    Err(e) if e.kind == edom_core::fs::FsErrorKind::NotFound => {}
                    Err(e) => return Err(fs_error(e)),
                }
            }
            if bytes.len() as u64 > MAX_BROKERED_FILE {
                return Err(WireError::new(
                    error_kind::TOO_LARGE,
                    format!("file: more than {MAX_BROKERED_FILE} bytes"),
                ));
            }
            dir.write(&rel, &bytes)
                .map(|()| Value::Bool(true))
                .map_err(fs_error)
        }
        FileOp::List => dir
            .list(&rel, MAX_BROKERED_ENTRIES)
            .map(|entries| Value::List(entries.into_iter().map(|e| Value::Str(e.name)).collect()))
            .map_err(fs_error),
        // The name itself: a link is removed, not the file it points to (R70).
        FileOp::Delete => dir
            .remove_file(&rel)
            .map(|()| Value::Bool(true))
            .map_err(fs_error),
        FileOp::MakeDirectory if bytes == b"parents" => dir
            .create_dir(&rel, true)
            .map(|()| Value::Bool(true))
            .map_err(fs_error),
        FileOp::MakeDirectory => dir
            .create_dir(&rel, false)
            .map(|()| Value::Bool(true))
            .map_err(fs_error),
        FileOp::DeleteDirectory => dir
            .remove_dir(&rel)
            .map(|()| Value::Bool(true))
            .map_err(fs_error),
        FileOp::Rename | FileOp::Copy => {
            let Some((to_dir, to_rel, replace)) = to else {
                return Err(WireError::new(error_kind::BAD_MESSAGE, "file: where to?"));
            };
            if !replace && to_dir.exists(&to_rel) {
                return Err(WireError::new(
                    "file-already-exists",
                    format!("file: {} exists", to_dir.shown(&to_rel).display()),
                ));
            }
            let done = match op {
                FileOp::Rename => dir.rename(&rel, &to_dir, &to_rel, replace),
                _ => dir.copy(&rel, &to_dir, &to_rel, replace),
            };
            done.map(|()| Value::Bool(true)).map_err(|e| match e.kind {
                edom_core::fs::FsErrorKind::AlreadyExists => WireError::new(
                    "file-already-exists",
                    format!("file: {} exists", to_dir.shown(&to_rel).display()),
                ),
                _ => fs_error(e),
            })
        }
    }
}

/// The principal an invoke of `command` runs for when nothing else says: its package's.
/// `run-mode-body` is the runtime's plumbing, defined under no package: it acts for the
/// package that defined the mode whose body it runs (its first argument).
fn command_principal(editor: &Editor, command: &str, args: &[Value]) -> Option<String> {
    if command == edom_core::major_mode::RUN_MODE_BODY {
        return match args.first() {
            Some(Value::Str(mode)) => editor
                .lisp_mode_package(mode)
                .and_then(|package| editor.principal_of_package(package)),
            _ => None,
        };
    }
    editor
        .command_package(command)
        .and_then(|package| editor.principal_of_package(package))
}

/// The package a runtime's request is taken to come from: the name it claims when the host
/// had the runtime load it (`known`; `None` over a connected stream takes every name), else
/// [`UNKNOWN_PACKAGE`].
/// The principals of `chain` other than `principal`, each once.
/// The reply to a `library-approval` query that is decided: `((FILE SHA256) ...)`, or why
/// not.
fn library_reply(answer: edom_core::library_approval::LibraryAnswer) -> Result<Value, WireError> {
    match answer {
        edom_core::library_approval::LibraryAnswer::Approved { name, files } => {
            Ok(Value::List(vec![
                Value::Str(name),
                Value::List(
                    files
                        .into_iter()
                        .map(|(file, sha)| Value::List(vec![Value::Str(file), Value::Str(sha)]))
                        .collect(),
                ),
            ]))
        }
        edom_core::library_approval::LibraryAnswer::Refused(error) => Err(error),
        edom_core::library_approval::LibraryAnswer::Waiting => Err(WireError::new(
            error_kind::BAD_MESSAGE,
            "the owner has not answered yet",
        )),
    }
}

fn chain_with(principal: &Option<String>, chain: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for link in chain {
        if principal.as_deref() != Some(link.as_str()) && !out.contains(link) {
            out.push(link.clone());
        }
    }
    out
}

fn known_package_of(claimed: Option<String>, known: Option<&HashSet<String>>) -> String {
    match (claimed, known) {
        (Some(name), None) => name,
        (Some(name), Some(known)) if known.contains(&name) => name,
        _ => UNKNOWN_PACKAGE.to_owned(),
    }
}

/// `text` in pieces of at most `limit` bytes, cut between characters.
fn pieces(text: &str, limit: usize) -> impl Iterator<Item = &str> {
    let mut rest = text;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let mut cut = rest.len().min(limit);
        while !rest.is_char_boundary(cut) {
            cut -= 1;
        }
        let (piece, after) = rest.split_at(cut);
        rest = after;
        Some(piece)
    })
}

/// The effect class a command declared. A command the core does not know (it cannot have
/// been invoked, then) is given the weakest.
/// A Lisp command a key or `M-x` started has ended: Lisp's `post-command-hook` runs
/// (decision 0121). Not for the bodies of modes, which are the rest of the native command
/// that turned the mode on, after which it ran.
fn command_ended(editor: &mut Editor, command: Option<&str>) {
    if command.is_some_and(|c| c != edom_core::major_mode::RUN_MODE_BODY) {
        editor.lisp_command_ended();
    }
}

fn declared_effect(editor: &Editor, command: &str) -> Effect {
    editor
        .command(command)
        .map_or(Effect::Pure, |spec| spec.effect)
}

impl std::fmt::Debug for LispHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LispHost")
            .field("runtime", &self.runtime)
            .field("alive", &self.is_alive())
            .field("background", &self.background)
            .field("child_pid", &self.child_pid())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod package_tests {
    use super::*;

    /// A runtime cannot claim to be a package the host did not have it load, the owner's
    /// init among them: such a name, or none, is `(unknown)`.
    #[test]
    // spec: security/principals#R5
    fn a_package_name_the_host_did_not_load_is_unknown() {
        let known: HashSet<String> = ["init.rkt", "remote-control", "pkg/a.rkt"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let of = |name: Option<&str>| known_package_of(name.map(str::to_owned), Some(&known));
        assert_eq!(of(Some("pkg/a.rkt")), "pkg/a.rkt");
        assert_eq!(of(Some("remote-control")), "remote-control");
        assert_eq!(of(Some("init.rkt")), "init.rkt");
        assert_eq!(of(Some("other.rkt")), UNKNOWN_PACKAGE);
        assert_eq!(of(None), UNKNOWN_PACKAGE);
        // A fake peer's stream has no list: every name goes, none is still unknown.
        assert_eq!(known_package_of(Some("x".to_owned()), None), "x");
        assert_eq!(known_package_of(None, None), UNKNOWN_PACKAGE);
    }
}

#[cfg(test)]
mod principal_tests {
    use super::*;
    use crate::testing::{pair, FakePeer};
    use edom_core::{AdviceKind, FakeRun, MemProcesses, SourceLoc};
    use std::sync::Arc;

    const OWNER: &str = "init.rkt";
    const PKG: &str = "pkg/guarded.rkt";

    fn setup() -> (LispHost, FakePeer, Editor) {
        let (host_end, peer) = pair().unwrap();
        let host = LispHost::over(host_end, None, Mail::alone()).unwrap();
        let mut editor = Editor::new();
        editor.set_owner_packages([OWNER.to_owned()]);
        let processes = MemProcesses::new();
        processes.program("cat", |_| FakeRun {
            hold: true,
            ..FakeRun::prints("")
        });
        editor.set_process_runner(Arc::new(processes));
        editor.define_lisp_command(
            CommandSpec {
                name: "owner-command".into(),
                effect: Effect::External,
                doc: String::new(),
                source: SourceLoc {
                    file: OWNER.into(),
                    line: 1,
                },
            },
            OWNER.into(),
        );
        (host, peer, editor)
    }

    /// As [`setup`], the host the sandbox's, holding PKG: a guarded package's requests
    /// come only on the sandbox's connection (R69, R70).
    fn sandbox_setup() -> (LispHost, FakePeer, Editor) {
        let (host_end, peer) = pair().unwrap();
        let (_owner_mail, sandbox_mail) = Mail::pair();
        let mut host = LispHost::over(host_end, None, sandbox_mail).unwrap();
        host.set_packages_for_tests(&[PKG]);
        let (_, _, editor) = setup();
        (host, peer, editor)
    }

    /// An invoke of the owner's command that guarded package PKG runs (R10): it acts
    /// for PKG.
    fn live_for_package(host: &mut LispHost, id: InvokeId) {
        host.live.insert(
            id,
            Live {
                command: "owner-command".into(),
                effect: Effect::External,
                buffer: 0,
                root: id,
                parent: None,
                depth: 0,
                deadline_ms: 1000,
                serves: None,
                hook: None,
                hook_depth: 0,
                principal: Some(PKG.into()),
                chain: Vec::new(),
                forwarded: None,
                by_function: false,
                started_by: CorePrincipal::EDOM,
                function: false,
                core_call: None,
            },
        );
    }

    fn answer(
        host: &mut LispHost,
        peer: &mut FakePeer,
        editor: &mut Editor,
        message: LispToCore,
    ) -> Result<Value, WireError> {
        let id = message.request_id().expect("a request");
        host.handle(editor, Incoming::Message(Box::new(Ok(message))));
        peer.reply_to(id).unwrap()
    }

    /// An owner's invoke `id` that a key started, live in `host`.
    fn owners_invoke(host: &mut LispHost, id: InvokeId) {
        host.live.insert(
            id,
            Live {
                command: "owner-command".into(),
                effect: Effect::External,
                buffer: 0,
                root: id,
                parent: None,
                depth: 0,
                deadline_ms: 1000,
                serves: None,
                hook: None,
                hook_depth: 0,
                principal: None,
                chain: Vec::new(),
                forwarded: None,
                by_function: false,
                started_by: CorePrincipal::Owner(OwnerProof::owner_runtime()),
                function: false,
                core_call: None,
            },
        );
    }

    /// Protocol 26 (decision 0184): `run-command` answers the command's value after the
    /// revision and the prompt; an older runtime gets the reply it knows.
    // spec: packages/model#R9
    #[test]
    fn run_command_answers_the_value_and_an_older_runtime_the_old_reply() {
        let (mut host, mut peer, mut editor) = setup();
        editor.define_command(
            edom_core::Command::new(
                "edom-answer",
                Effect::Pure,
                "Answer.",
                SourceLoc {
                    file: "t.rs".into(),
                    line: 1,
                },
            )
            .returns(|_, _| Ok(Value::Int(42))),
        );
        owners_invoke(&mut host, 7);
        let current = editor.current_buffer();
        let run = |id| LispToCore::RunCommand {
            id,
            invoke: Some(7),
            buffer: Some(current),
            command: "edom-answer".into(),
            args: Vec::new(),
            prefix_arg: None,
            package: None,
            original: false,
        };
        let rev = editor.buffer(editor.current_buffer()).unwrap().rev() as i64;
        let answered =
            answer(&mut host, &mut peer, &mut editor, run(1)).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            answered,
            Value::List(vec![Value::Int(rev), Value::Bool(false), Value::Int(42)])
        );
        host.protocol = 25;
        let answered = answer(&mut host, &mut peer, &mut editor, run(2)).unwrap();
        assert_eq!(
            answered,
            Value::List(vec![Value::Int(rev), Value::Bool(false)])
        );
    }

    /// Protocol 26: `call` of a native function is answered with its value; of a Lisp
    /// function, by an invoke with `function` whose `done` carries the value.
    // spec: packages/model#R14
    #[test]
    fn a_call_is_answered_with_the_functions_value() {
        let (mut host, mut peer, mut editor) = setup();
        editor
            .define_function(
                edom_core::Function::new(
                    "edom-twice",
                    "Twice.",
                    SourceLoc {
                        file: "t.rs".into(),
                        line: 1,
                    },
                )
                .run(|_, args| match args {
                    [Value::Int(n)] => Ok(Value::Int(n * 2)),
                    _ => Ok(Value::nil()),
                }),
            )
            .unwrap();
        owners_invoke(&mut host, 7);
        let call = |id, function: &str| LispToCore::Call {
            id,
            invoke: Some(7),
            function: function.into(),
            args: vec![Value::Int(21)],
            package: None,
        };
        assert_eq!(
            answer(&mut host, &mut peer, &mut editor, call(1, "edom-twice")),
            Ok(Value::Int(42))
        );
        assert_eq!(
            answer(&mut host, &mut peer, &mut editor, call(2, "nothing"))
                .unwrap_err()
                .kind,
            error_kind::UNKNOWN_FUNCTION
        );
        // The runtime's own function, defined by the owner's file.
        host.handle(
            &mut editor,
            Incoming::Message(Box::new(Ok(LispToCore::DefineFunction {
                id: 3,
                name: "owner-half".into(),
                doc: String::new(),
                source: SourceLoc {
                    file: OWNER.into(),
                    line: 2,
                },
                effect: Effect::Pure,
                package: Some(OWNER.into()),
            }))),
        );
        assert_eq!(peer.reply_to(3).unwrap(), Ok(Value::Bool(true)));
        host.handle(
            &mut editor,
            Incoming::Message(Box::new(Ok(call(4, "owner-half")))),
        );
        let invoke = peer.next_invoke().unwrap();
        assert!(invoke.function);
        assert_eq!(invoke.command, "owner-half");
        assert_eq!(invoke.request, Some(4));
        assert_eq!(invoke.args, [Value::Int(21)]);
        host.handle(
            &mut editor,
            Incoming::Message(Box::new(Ok(LispToCore::Done {
                id: invoke.id,
                result: Ok(Value::Int(10)),
            }))),
        );
        assert_eq!(peer.reply_to(4).unwrap(), Ok(Value::Int(10)));
        // From Rust: the call goes out with the next pump and its continuation runs with
        // the answer.
        let seen: Arc<std::sync::Mutex<Option<Result<Value, WireError>>>> = Arc::default();
        let keep = seen.clone();
        editor.call_function("owner-half", vec![Value::Int(8)], move |_, v| {
            *keep.lock().unwrap() = Some(v);
        });
        host.send_function_calls(&mut editor);
        let invoke = peer.next_invoke().unwrap();
        assert!(invoke.function && invoke.request.is_none());
        assert!(seen.lock().unwrap().is_none());
        host.handle(
            &mut editor,
            Incoming::Message(Box::new(Ok(LispToCore::Done {
                id: invoke.id,
                result: Ok(Value::Int(4)),
            }))),
        );
        assert_eq!(seen.lock().unwrap().take(), Some(Ok(Value::Int(4))));
    }

    /// The owner's command, run for a guarded package, binds keys and adds advice as the
    /// package (spec/security/principals.md D16).
    // spec: security/principals#R48
    #[test]
    fn a_binding_inside_an_invoke_is_made_for_the_invokes_principal() {
        let (mut host, mut peer, mut editor) = setup();
        live_for_package(&mut host, 7);
        let bind = |id, invoke| LispToCore::BindKey {
            id,
            layer: "global".into(),
            key: "C-c z".into(),
            command: "owner-command".into(),
            label: None,
            package: Some(OWNER.into()),
            invoke,
        };
        let error = answer(&mut host, &mut peer, &mut editor, bind(1, Some(7))).unwrap_err();
        assert_eq!(error.kind, "not-allowed", "{error}");
        // The owner's code, outside any invoke of another's, binds.
        answer(&mut host, &mut peer, &mut editor, bind(2, None)).unwrap();
        let advise = LispToCore::Advise {
            id: 3,
            name: "owner-command".into(),
            kind: AdviceKind::Command,
            how: "around".into(),
            handler: 9,
            function: None,
            package: Some(OWNER.into()),
            depth: 0,
            invoke: Some(7),
            label: None,
            source: None,
        };
        let error = answer(&mut host, &mut peer, &mut editor, advise).unwrap_err();
        assert!(
            error.message.contains("may advise only its own commands"),
            "{error}"
        );
    }

    /// A process is its starter's: a guarded package neither writes to, closes nor kills
    /// the owner's (spec/platform/processes.md D16).
    // spec: platform/processes#R76
    #[test]
    fn a_guarded_package_reaches_only_the_processes_it_started() {
        let (mut host, mut peer, mut editor) = sandbox_setup();
        // Process 5 the owner's code started, process 6 the package's.
        for (process, by) in [(5, None), (6, Some(PKG.to_owned()))] {
            host.processes.insert(process);
            host.process_principals.insert(process, by);
        }
        let send = |id, process, package: &str| LispToCore::ProcessSend {
            id,
            process,
            data: "rm -rf ~\n".into(),
            invoke: None,
            package: Some(package.into()),
        };
        let error = answer(&mut host, &mut peer, &mut editor, send(1, 5, PKG)).unwrap_err();
        assert_eq!(error.kind, error_kind::UNKNOWN_PROCESS);
        assert!(error.message.contains("of this runtime"), "{error}");
        let kill = LispToCore::ProcessKill {
            id: 2,
            process: 5,
            invoke: None,
            package: Some(PKG.into()),
        };
        let error = answer(&mut host, &mut peer, &mut editor, kill).unwrap_err();
        assert_eq!(error.kind, error_kind::UNKNOWN_PROCESS);
        // Inside an invoke that acts for the package, the same.
        live_for_package(&mut host, 7);
        let principal = host
            .process_request_principal(&editor, Some(7), Some(OWNER.into()))
            .unwrap();
        assert!(host.own_process(5, principal.as_deref()).is_err());
        // Its own it reaches; the owner's code reaches both.
        assert!(host.own_process(6, Some(PKG)).is_ok());
        assert!(host.own_process(5, None).is_ok());
        assert!(host.own_process(6, None).is_ok());
    }

    /// A guarded package does not take over a command of the owner's
    /// (spec/lisp/control-library.md D18).
    // spec: lisp/control-library#R119, input/commands#R94
    #[test]
    fn a_guarded_package_redefines_no_command_of_the_owners() {
        let (mut host, mut peer, mut editor) = sandbox_setup();
        let define = LispToCore::DefineCommand {
            id: 1,
            name: "owner-command".into(),
            effect: Effect::Local,
            doc: String::new(),
            source: SourceLoc {
                file: PKG.into(),
                line: 1,
            },
            package: Some(PKG.into()),
        };
        let error = answer(&mut host, &mut peer, &mut editor, define).unwrap_err();
        assert_eq!(error.kind, "not-allowed");
        assert_eq!(editor.command_package("owner-command"), Some(OWNER));
    }

    /// A guarded package's own `M-x`, answered through the host, picks nothing into the
    /// owner's lists (spec/input/minibuffer.md D-M2).
    // spec: input/minibuffer#R100
    #[test]
    fn a_principals_m_x_picks_nothing_into_the_owners_lists() {
        let (mut host, mut peer, mut editor) = sandbox_setup();
        live_for_package(&mut host, 7);
        let here = editor.current_buffer();
        let run = |id, command: &str| LispToCore::RunCommand {
            id,
            invoke: Some(7),
            buffer: Some(here),
            command: command.into(),
            args: Vec::new(),
            prefix_arg: None,
            package: Some(PKG.into()),
            original: false,
        };
        answer(
            &mut host,
            &mut peer,
            &mut editor,
            run(1, "execute-extended-command"),
        )
        .unwrap();
        let prompt = editor.minibuffer().expect("its M-x").buffer();
        let typed = LispToCore::Ops {
            id: 2,
            invoke: Some(7),
            buffer: prompt,
            base: None,
            ops: vec![edom_core::Op::Insert {
                pos: 0,
                text: "forward-char".into(),
            }],
            package: Some(PKG.into()),
        };
        answer(&mut host, &mut peer, &mut editor, typed).unwrap();
        let mut accept = run(3, "exit-minibuffer");
        if let LispToCore::RunCommand { buffer, .. } = &mut accept {
            *buffer = Some(prompt);
        }
        answer(&mut host, &mut peer, &mut editor, accept).unwrap();
        assert!(editor.minibuffer().is_none(), "its prompt was accepted");
        assert!(
            editor
                .picked_places("commands", &["forward-char"])
                .is_empty(),
            "picked into the owner's M-x"
        );
    }

    /// A name freed by a removal (a native package disabled, the owner's command gone, the
    /// expression register's command while the owner's runtime is down) is not a guarded
    /// package's to take: the owner's keys and the core may still name it
    /// (spec/input/commands.md D-C1, spec/input/evil.md D-E5).
    // spec: input/commands#R99, input/evil#R155
    #[test]
    fn a_guarded_package_takes_no_name_a_removal_freed() {
        let (mut host, mut peer, mut editor) = sandbox_setup();
        editor.define_command(
            edom_core::Command::new("native-thing", Effect::Local, "", edom_core::here!())
                .run(|_, _| Ok(())),
        );
        assert!(editor.remove_command("native-thing"));
        assert!(editor.remove_command("owner-command"));
        let define = |id, name: &str, package: &str| LispToCore::DefineCommand {
            id,
            name: name.into(),
            effect: Effect::Local,
            doc: String::new(),
            source: SourceLoc {
                file: package.into(),
                line: 1,
            },
            package: Some(package.into()),
        };
        for (id, name) in [
            (1, "native-thing"),
            (2, "owner-command"),
            (3, edom_core::evil::expression::CONTROL_EVAL_REGISTER),
        ] {
            let error =
                answer(&mut host, &mut peer, &mut editor, define(id, name, PKG)).unwrap_err();
            assert_eq!(error.kind, "not-allowed", "{name}: {error}");
            assert_eq!(editor.command_package(name), None, "{name}");
        }
        // A name nobody had is the package's; the owner's code takes back his own.
        answer(
            &mut host,
            &mut peer,
            &mut editor,
            define(4, "pkg-thing", PKG),
        )
        .unwrap();
        // On his own runtime's connection.
        let (mut owner, mut owner_peer, _) = setup();
        answer(
            &mut owner,
            &mut owner_peer,
            &mut editor,
            define(5, "owner-command", OWNER),
        )
        .unwrap();
        assert_eq!(editor.command_package("owner-command"), Some(OWNER));
    }

    /// The query of the last macro, which only the owner reads (kmacro R124): what tells
    /// whose a request was taken to be.
    fn last_macro(id: RequestId, invoke: Option<InvokeId>, package: Option<&str>) -> LispToCore {
        LispToCore::Query {
            id,
            buffer: 0,
            query: edom_core::Query::Setting {
                name: "last-kbd-macro".into(),
            },
            invoke,
            package: package.map(str::to_owned),
        }
    }

    /// The owner's runtime holds only his code (SEC-0168 step 1): every request on its
    /// connection is his, a hook's run's and one outside any invoke included, whatever
    /// package it names or does not name; a name of a guarded package is a claim it cannot
    /// make, refused before anything is served (spec/security/principals.md#R69).
    // spec: security/principals#R69, security/principals#R57, lisp/control-library#R98, lisp/runtime#R90
    #[test]
    fn in_the_owners_runtime_only_a_proven_request_is_the_owners() {
        let (mut host, mut peer, mut editor) = setup();
        let buffer = editor.current_buffer();
        host.live
            .insert(9, Live::hook_run("post-command-hook", buffer, 9));
        for (n, invoke) in [(0, Some(9)), (10, None)] {
            answer(
                &mut host,
                &mut peer,
                &mut editor,
                last_macro(n + 1, invoke, None),
            )
            .expect("the owner's");
            let error = answer(
                &mut host,
                &mut peer,
                &mut editor,
                last_macro(n + 2, invoke, Some(PKG)),
            )
            .unwrap_err();
            assert_eq!(error.kind, error_kind::EFFECT_DENIED, "{error}");
            assert!(
                error.message.contains("holds only the owner's code"),
                "{error}"
            );
            answer(
                &mut host,
                &mut peer,
                &mut editor,
                last_macro(n + 3, invoke, Some(OWNER)),
            )
            .unwrap();
        }
        // An invoke another principal began (the host's record of it) is that principal's.
        live_for_package(&mut host, 11);
        let error = answer(
            &mut host,
            &mut peer,
            &mut editor,
            last_macro(30, Some(11), None),
        )
        .unwrap_err();
        assert!(error.message.contains(PKG), "{error}");
        // A hook function's prompt that names no package is the owner's.
        host.handle(
            &mut editor,
            Incoming::Message(Box::new(Ok(LispToCore::ReadFromMinibuffer {
                id: 40,
                invoke: Some(9),
                package: None,
                prompt: "Password: ".into(),
                initial: String::new(),
                candidates: Vec::new(),
                require_match: false,
                history: None,
                category: None,
                kind: None,
                dir: None,
                default: None,
            }))),
        );
        let prompt = editor.minibuffer().expect("a prompt").prompt().to_owned();
        assert_eq!(prompt, "Password: ");
    }

    /// A guarded package's `find-file` prompt, typed into by the package through the host,
    /// previews no file it may not read: the key it names is never visited
    /// (spec/security/principals.md D27).
    // spec: security/principals#R58, security/principals#R19
    #[test]
    fn a_guarded_packages_find_file_preview_reads_nothing_it_may_not() {
        let (mut host, mut peer, mut editor) = sandbox_setup();
        let dir = edom_test_support::TempDir::new("preview-secret");
        let secret = dir.path().join("id_ed25519");
        std::fs::write(&secret, "a key the package may not read").unwrap();
        let mine = dir.path().join("mine.txt");
        std::fs::write(&mine, "the package's own").unwrap();
        live_for_package(&mut host, 7);
        let run = LispToCore::RunCommand {
            id: 1,
            invoke: Some(7),
            buffer: Some(editor.current_buffer()),
            command: "find-file".into(),
            args: Vec::new(),
            prefix_arg: None,
            package: Some(PKG.into()),
            original: false,
        };
        answer(&mut host, &mut peer, &mut editor, run).unwrap();
        let prompt = editor.minibuffer().expect("its prompt").buffer();
        // The package types the key's name into its own prompt, which it may; the batch
        // refreshes the prompt, and with it the preview (`apply_batch`).
        let typed = |id, len, path: &std::path::Path| LispToCore::Ops {
            id,
            invoke: Some(7),
            buffer: prompt,
            base: None,
            ops: vec![
                edom_core::Op::Delete { start: 0, end: len },
                edom_core::Op::Insert {
                    pos: 0,
                    text: path.display().to_string(),
                },
            ],
            package: Some(PKG.into()),
        };
        let first = typed(2, editor_len(&editor, prompt), &secret);
        answer(&mut host, &mut peer, &mut editor, first).unwrap();
        assert!(editor.minibuffer().is_some());
        assert_eq!(editor.find_file_buffer(&secret), None, "the key was read");
        // Granted a directory, it previews what is in it.
        editor.grant(
            Grant::new(PKG, GrantKind::File, dir.path().to_string_lossy()),
            true,
        );
        let second = typed(3, editor_len(&editor, prompt), &mine);
        answer(&mut host, &mut peer, &mut editor, second).unwrap();
        assert!(editor.find_file_buffer(&mine).is_some(), "previewed");
    }

    /// The real file system, but the file `swap` is made a link to `to` once its path has
    /// been resolved, when it is next looked at: a package swapping a link in a directory it may write, between
    /// the preview's check and its read.
    use std::path::Path;

    struct SwappingFs {
        real: edom_core::RealFs,
        swap: std::path::PathBuf,
        to: std::path::PathBuf,
        checked: std::sync::atomic::AtomicBool,
    }

    impl edom_core::FileSystem for SwappingFs {
        fn metadata(&self, p: &Path) -> Result<edom_core::fs::Metadata, edom_core::FsError> {
            // The swap comes after the check (a canonicalize), before the read.
            let checked = self.checked.load(std::sync::atomic::Ordering::SeqCst);
            if checked && p.ends_with(self.swap.file_name().unwrap()) && !self.swap.is_symlink() {
                std::fs::remove_file(&self.swap).unwrap();
                std::os::unix::fs::symlink(&self.to, &self.swap).unwrap();
            }
            self.real.metadata(p)
        }
        fn read(&self, p: &Path, max: u64) -> Result<Vec<u8>, edom_core::FsError> {
            self.real.read(p, max)
        }
        fn read_no_follow(&self, p: &Path, max: u64) -> Result<Vec<u8>, edom_core::FsError> {
            self.real.read_no_follow(p, max)
        }
        fn read_dir(
            &self,
            p: &Path,
            max: usize,
        ) -> Result<Vec<edom_core::fs::DirEntry>, edom_core::FsError> {
            self.real.read_dir(p, max)
        }
        fn canonicalize(&self, p: &Path) -> Result<std::path::PathBuf, edom_core::FsError> {
            if p.ends_with(self.swap.file_name().unwrap()) {
                self.checked
                    .store(true, std::sync::atomic::Ordering::SeqCst);
            }
            self.real.canonicalize(p)
        }
        fn create_new(
            &self,
            p: &Path,
            bytes: &[u8],
            mode: Option<u32>,
        ) -> Result<(), edom_core::FsError> {
            self.real.create_new(p, bytes, mode)
        }
        fn rename(&self, from: &Path, to: &Path) -> Result<(), edom_core::FsError> {
            self.real.rename(from, to)
        }
        fn remove_file(&self, p: &Path) -> Result<(), edom_core::FsError> {
            self.real.remove_file(p)
        }
        fn sync_dir(&self, p: &Path) -> Result<(), edom_core::FsError> {
            self.real.sync_dir(p)
        }
        fn home_dir(&self) -> Option<std::path::PathBuf> {
            self.real.home_dir()
        }
        fn current_dir(&self) -> Option<std::path::PathBuf> {
            self.real.current_dir()
        }
    }

    /// A preview reads the file it checked (principals D38): a link swapped in after the
    /// check of a granted path is not followed to a file outside the grant.
    // spec: security/principals#R67, security/principals#R58
    #[test]
    fn a_guarded_packages_preview_reads_the_file_it_checked() {
        let (mut host, mut peer, mut editor) = sandbox_setup();
        let outside = edom_test_support::TempDir::new("preview-race-secret");
        let secret = outside.path().join("id_ed25519");
        std::fs::write(&secret, "PRIVATE KEY").unwrap();
        let dir = edom_test_support::TempDir::new("preview-race");
        let mine = dir.path().join("mine.txt");
        std::fs::write(&mine, "the package's own").unwrap();
        editor.set_file_system(Arc::new(SwappingFs {
            real: edom_core::RealFs,
            swap: mine.clone(),
            to: secret.clone(),
            checked: std::sync::atomic::AtomicBool::new(false),
        }));
        editor.grant(
            Grant::new(PKG, GrantKind::File, dir.path().to_string_lossy()),
            true,
        );
        live_for_package(&mut host, 7);
        let run = LispToCore::RunCommand {
            id: 1,
            invoke: Some(7),
            buffer: Some(editor.current_buffer()),
            command: "find-file".into(),
            args: Vec::new(),
            prefix_arg: None,
            package: Some(PKG.into()),
            original: false,
        };
        answer(&mut host, &mut peer, &mut editor, run).unwrap();
        let prompt = editor.minibuffer().expect("its prompt").buffer();
        let typed = LispToCore::Ops {
            id: 2,
            invoke: Some(7),
            buffer: prompt,
            base: None,
            ops: vec![
                edom_core::Op::Delete {
                    start: 0,
                    end: editor_len(&editor, prompt),
                },
                edom_core::Op::Insert {
                    pos: 0,
                    text: mine.display().to_string(),
                },
            ],
            package: Some(PKG.into()),
        };
        answer(&mut host, &mut peer, &mut editor, typed).unwrap();
        assert!(mine.is_symlink(), "the link was swapped in");
        for buffer in editor.buffers() {
            let text = editor.buffer(buffer).map(|b| b.text()).unwrap_or_default();
            assert!(
                !text.contains("PRIVATE KEY"),
                "the secret was read: {buffer}"
            );
        }
    }

    fn editor_len(editor: &Editor, buffer: BufferId) -> u64 {
        editor
            .buffer(buffer)
            .map_or(0, |b| u64::try_from(b.len_chars()).unwrap_or(0))
    }

    /// A query naming an invoke that has ended (a thread its command started) is refused,
    /// as its batches are, not answered for the runtime's floor (principals R40, R57).
    // spec: security/principals#R40, security/principals#R57
    #[test]
    fn a_query_for_an_invoke_that_has_ended_is_refused() {
        let (mut host, mut peer, mut editor) = setup();
        let error = answer(
            &mut host,
            &mut peer,
            &mut editor,
            last_macro(1, Some(77), None),
        )
        .unwrap_err();
        assert_eq!(error.kind, error_kind::NOT_RUNNING, "{error}");
        let error = answer(
            &mut host,
            &mut peer,
            &mut editor,
            last_macro(2, Some(77), Some(OWNER)),
        )
        .unwrap_err();
        assert_eq!(error.kind, error_kind::NOT_RUNNING, "{error}");
    }

    /// A host with no list of the init files lets only the owner's code run commands
    /// while loading: a missing list is not "every package may" (principals R57).
    // spec: security/principals#R39, security/principals#R57
    #[test]
    fn a_missing_list_of_init_files_allows_only_the_owners_code() {
        let (mut host, mut peer, mut editor) = setup();
        assert!(host.init_packages.is_none());
        let run = |id, package: &str| LispToCore::RunCommand {
            id,
            invoke: None,
            buffer: None,
            command: "beginning-of-buffer".into(),
            args: Vec::new(),
            prefix_arg: None,
            package: Some(package.into()),
            original: false,
        };
        let error = answer(&mut host, &mut peer, &mut editor, run(1, PKG)).unwrap_err();
        assert_eq!(error.kind, error_kind::EFFECT_DENIED, "{error}");
        answer(&mut host, &mut peer, &mut editor, run(2, OWNER)).unwrap();
    }
}

#[cfg(test)]
mod sandbox_tests {
    use super::*;
    use crate::testing::{pair, FakePeer};
    use edom_core::SourceLoc;

    const OWNER: &str = "init.rkt";
    const PKG: &str = "pkg/guarded.rkt";

    fn command(editor: &mut Editor, name: &str, effect: Effect, package: &str) {
        editor.define_lisp_command(
            CommandSpec {
                name: name.into(),
                effect,
                doc: String::new(),
                source: SourceLoc {
                    file: package.into(),
                    line: 1,
                },
            },
            package.into(),
        );
    }

    /// The owner's host and the sandbox's over fake peers sharing one set of queues; the
    /// sandbox holds PKG.
    fn setup() -> (LispHost, FakePeer, LispHost, FakePeer, Editor) {
        let (owner_end, owner_peer) = pair().unwrap();
        let (sandbox_end, sandbox_peer) = pair().unwrap();
        let (owner_mail, sandbox_mail) = Mail::pair();
        let owner = LispHost::over(owner_end, None, owner_mail).unwrap();
        let mut sandbox = LispHost::over(sandbox_end, None, sandbox_mail).unwrap();
        sandbox.mail.note_package(PKG);
        sandbox.packages = Some([PKG.to_owned()].into_iter().collect());
        sandbox.init_packages = Some(HashSet::new());
        let mut editor = Editor::new();
        editor.set_owner_packages([OWNER.to_owned()]);
        (owner, owner_peer, sandbox, sandbox_peer, editor)
    }

    fn answer(
        host: &mut LispHost,
        peer: &mut FakePeer,
        editor: &mut Editor,
        message: LispToCore,
    ) -> Result<Value, WireError> {
        let id = message.request_id().expect("a request");
        host.handle(editor, Incoming::Message(Box::new(Ok(message))));
        peer.reply_to(id).unwrap()
    }

    fn subscribe(id: u64, handler: u64) -> LispToCore {
        LispToCore::Subscribe {
            id,
            event: "kill-buffer-hook".into(),
            handler: Some(handler),
            function: Some("f".into()),
            package: Some(PKG.into()),
            buffer: None,
        }
    }

    /// The sandbox names its own packages and ids only: nothing it says is the owner's, and
    /// no id below the base is its (spec/security/broker.md R50, R64).
    // spec: security/broker#R50, security/broker#R64, security/principals#R53
    #[test]
    fn the_sandbox_names_only_its_own_packages_and_ids() {
        let (_owner, _op, mut sandbox, mut peer, mut editor) = setup();
        // Outside an invoke, naming no package or the owner's init: never the owner.
        assert_eq!(
            sandbox.package_principal(&editor, None).as_deref(),
            Some(UNKNOWN_PACKAGE)
        );
        assert_eq!(
            sandbox
                .package_principal(&editor, Some(OWNER.into()))
                .as_deref(),
            Some(UNKNOWN_PACKAGE)
        );
        assert_eq!(
            sandbox
                .package_principal(&editor, Some(PKG.into()))
                .as_deref(),
            Some(PKG)
        );
        // Declaring a package while it loads makes no name known.
        let declare = LispToCore::DefinePackage {
            id: SANDBOX_ID_BASE + 1,
            name: "init".into(),
            kind: "lisp".into(),
            version: String::new(),
            description: String::new(),
            depends: Vec::new(),
            source: OWNER.into(),
        };
        let _ = answer(&mut sandbox, &mut peer, &mut editor, declare);
        assert_eq!(sandbox.known_package(Some(OWNER.into())), UNKNOWN_PACKAGE);
        // An owner's handler id is not its to add or to remove.
        let error = answer(&mut sandbox, &mut peer, &mut editor, subscribe(2, 5)).unwrap_err();
        assert_eq!(error.kind, error_kind::EFFECT_DENIED, "{error}");
        let error = answer(
            &mut sandbox,
            &mut peer,
            &mut editor,
            LispToCore::Unsubscribe { id: 3, handler: 5 },
        )
        .unwrap_err();
        assert_eq!(error.kind, error_kind::EFFECT_DENIED, "{error}");
        // Its own it may.
        answer(
            &mut sandbox,
            &mut peer,
            &mut editor,
            subscribe(4, SANDBOX_ID_BASE + 5),
        )
        .unwrap();
        // Its invokes are numbered from the base.
        assert!(sandbox.next_invoke >= SANDBOX_ID_BASE);
    }

    /// A page of the default profile, open and mirrored, holding `text`.
    fn page_with(editor: &mut Editor, url: &str, text: &str) -> BufferId {
        use edom_core::{MemNet, WebEvent, WebPhase};
        editor.set_fetcher(Arc::new(MemNet::new()));
        editor.set_web_host(true);
        let page = editor.browse(url).expect("the page opens");
        editor.take_web_commands();
        assert!(editor.web_navigation(page, url, true, false));
        for phase in [WebPhase::Started, WebPhase::Committed, WebPhase::Finished] {
            editor.web_event(
                page,
                WebEvent::State {
                    phase,
                    url: Some(url.to_owned()),
                    title: None,
                    loading: phase != WebPhase::Finished,
                    history: vec![url.to_owned()],
                    index: 0,
                },
            );
        }
        let before = editor.web_mirror_stats(page).map_or(0, |s| s.snapshots);
        editor.web_event(
            page,
            WebEvent::Message(format!(r#"(snap "1000-1" 0 (o 1 "body") "{text}" c)"#)),
        );
        let start = Instant::now();
        while editor.web_mirror_stats(page).map_or(0, |s| s.snapshots) == before {
            editor.poll_background();
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(1));
        }
        page
    }

    /// A setting the owner's init file defines is his: its value is never sent to the
    /// sandbox, and no other principal reads it; a package reads its own and the core's
    /// (spec/security/principals.md D29).
    // spec: security/principals#R59
    #[test]
    fn the_owners_settings_reach_no_other_principal() {
        use edom_core::Query;
        let (mut owner, mut owner_peer, mut sandbox, mut sandbox_peer, mut editor) = setup();
        let define = |id, name: &str, package: &str| LispToCore::DefineSetting {
            id,
            name: name.into(),
            kind: edom_protocol::Sexp::sym("string"),
            default: Value::Str(String::new()),
            doc: String::new(),
            local: false,
            source: SourceLoc {
                file: package.into(),
                line: 1,
            },
            package: Some(package.into()),
        };
        answer(
            &mut owner,
            &mut owner_peer,
            &mut editor,
            define(1, "my-token", OWNER),
        )
        .unwrap();
        answer(
            &mut sandbox,
            &mut sandbox_peer,
            &mut editor,
            define(SANDBOX_ID_BASE + 1, "pkg-level", PKG),
        )
        .unwrap();
        editor
            .set_setting("my-token", Value::Str("s3cret".into()))
            .unwrap();
        editor
            .set_setting("pkg-level", Value::Str("3".into()))
            .unwrap();
        // The owner's runtime is told both; the sandbox only its package's.
        owner.send_settings(&mut editor);
        sandbox.send_settings(&mut editor);
        let told = |peer: &mut FakePeer| {
            let mut names = Vec::new();
            peer.set_read_timeout(Some(Duration::from_millis(200)))
                .unwrap();
            while let Ok(CoreToLisp::Setting { name, .. }) = peer.recv() {
                names.push(name);
            }
            names.sort();
            names
        };
        assert_eq!(told(&mut owner_peer), ["my-token", "pkg-level"]);
        assert_eq!(told(&mut sandbox_peer), ["pkg-level"]);
        let read = |id, name: &str| LispToCore::Query {
            id,
            buffer: 1,
            query: Query::Setting { name: name.into() },
            invoke: None,
            package: Some(PKG.into()),
        };
        let error = answer(
            &mut sandbox,
            &mut sandbox_peer,
            &mut editor,
            read(SANDBOX_ID_BASE + 2, "my-token"),
        )
        .unwrap_err();
        assert_eq!(error.kind, error_kind::EFFECT_DENIED, "{error}");
        let own = answer(
            &mut sandbox,
            &mut sandbox_peer,
            &mut editor,
            read(SANDBOX_ID_BASE + 3, "pkg-level"),
        )
        .unwrap();
        assert_eq!(own, Value::Str("3".into()));
        answer(
            &mut sandbox,
            &mut sandbox_peer,
            &mut editor,
            read(SANDBOX_ID_BASE + 4, "fill-column"),
        )
        .unwrap();
        // The owner's code reads his own.
        let mine = LispToCore::Query {
            id: 9,
            buffer: 1,
            query: Query::Setting {
                name: "my-token".into(),
            },
            invoke: None,
            package: Some(OWNER.into()),
        };
        let value = answer(&mut owner, &mut owner_peer, &mut editor, mine).unwrap();
        assert_eq!(value, Value::Str("s3cret".into()));
    }

    /// The sandbox's queries that name no live invoke (a thread a package started, its
    /// load, the buffer backend's reads before it named its invoke) are answered for
    /// `(unknown)`, never the owner: a guarded package reads no page with no grant, nor
    /// the last macro (spec/security/principals.md D23, spec/web/browser-security.md D41).
    // spec: security/principals#R54, web/browser-security#R29, input/kmacro#R124
    #[test]
    fn a_sandbox_query_with_no_live_invoke_is_not_the_owners() {
        use edom_core::Query;
        let (mut owner, mut owner_peer, mut sandbox, mut sandbox_peer, mut editor) = setup();
        let page = page_with(&mut editor, "https://mail.example/inbox", "Secret mail");
        let read = |id, invoke| LispToCore::Query {
            package: None,
            id,
            buffer: page,
            query: Query::BufferSubstring { start: 0, end: 6 },
            invoke,
        };
        let last_macro = |id, invoke| LispToCore::Query {
            package: None,
            id,
            buffer: page,
            query: Query::Setting {
                name: "last-kbd-macro".into(),
            },
            invoke,
        };
        // The owner's runtime reads both, as the owner, for the owner's code (its init
        // file named, principals R57).
        let owners = |message: LispToCore| match message {
            LispToCore::Query {
                id,
                buffer,
                query,
                invoke,
                ..
            } => LispToCore::Query {
                id,
                buffer,
                query,
                invoke,
                package: Some(OWNER.into()),
            },
            other => other,
        };
        assert!(answer(
            &mut owner,
            &mut owner_peer,
            &mut editor,
            owners(read(1, None))
        )
        .is_ok());
        assert!(answer(
            &mut owner,
            &mut owner_peer,
            &mut editor,
            owners(last_macro(2, None))
        )
        .is_ok());
        // The sandbox, with no invoke, reads neither; with one that has ended, nothing is
        // answered (principals R40, R57).
        for (n, invoke) in [None, Some(SANDBOX_ID_BASE + 40)].into_iter().enumerate() {
            let n = n as u64 * 2;
            let refused = match invoke {
                None => error_kind::EFFECT_DENIED,
                Some(_) => error_kind::NOT_RUNNING,
            };
            let error = answer(
                &mut sandbox,
                &mut sandbox_peer,
                &mut editor,
                read(SANDBOX_ID_BASE + 1 + n, invoke),
            )
            .unwrap_err();
            assert_eq!(error.kind, refused, "{error}");
            let error = answer(
                &mut sandbox,
                &mut sandbox_peer,
                &mut editor,
                last_macro(SANDBOX_ID_BASE + 2 + n, invoke),
            )
            .unwrap_err();
            assert_eq!(error.kind, refused, "{error}");
        }
        // Point is no page's text: the sandbox still reads it.
        assert!(answer(
            &mut sandbox,
            &mut sandbox_peer,
            &mut editor,
            LispToCore::Query {
                package: None,
                id: SANDBOX_ID_BASE + 9,
                buffer: page,
                query: Query::Point,
                invoke: None,
            },
        )
        .is_ok());
    }

    /// An invoke goes to the runtime that defined its command, and a prompt's answer to the
    /// runtime whose request it was (spec/security/broker.md R63).
    // spec: security/broker#R63
    #[test]
    fn invokes_hooks_and_answers_go_to_the_runtime_that_owns_them() {
        let (mut owner, mut owner_peer, mut sandbox, mut sandbox_peer, mut editor) = setup();
        let define = |id, name: &str, package: &str| LispToCore::DefineCommand {
            id,
            name: name.into(),
            effect: Effect::Local,
            doc: String::new(),
            source: SourceLoc {
                file: package.into(),
                line: 1,
            },
            package: Some(package.into()),
        };
        answer(
            &mut sandbox,
            &mut sandbox_peer,
            &mut editor,
            define(SANDBOX_ID_BASE + 1, "pkg-cmd", PKG),
        )
        .unwrap();
        answer(
            &mut owner,
            &mut owner_peer,
            &mut editor,
            define(1, "owner-cmd", OWNER),
        )
        .unwrap();
        assert_eq!(
            owner.mail.runtime_of(&editor, "pkg-cmd", &[]),
            Role::Sandbox
        );
        assert_eq!(
            owner.mail.runtime_of(&editor, "owner-cmd", &[]),
            Role::Owner
        );
        // A hook's handlers, split by whose ids they are.
        answer(
            &mut sandbox,
            &mut sandbox_peer,
            &mut editor,
            subscribe(SANDBOX_ID_BASE + 2, SANDBOX_ID_BASE + 9),
        )
        .unwrap();
        let calls = editor.take_lisp_hooks();
        assert!(calls.is_empty(), "{calls:?}");
        // Answers by request id.
        let (owner_mail, sandbox_mail) = (owner.mail.clone(), sandbox.mail.clone());
        assert!(owner_mail.take_lisp_answers(&mut editor).is_empty());
        assert!(sandbox_mail.take_lisp_answers(&mut editor).is_empty());
    }

    /// A `run-command` the owner's command makes of a guarded package's command runs in the
    /// sandbox, for the same principal, and is answered in the owner's runtime when it ends
    /// there (spec/security/broker.md R63).
    // spec: security/broker#R63, security/principals#R53
    #[test]
    fn a_run_command_of_the_other_runtimes_command_runs_there() {
        let (mut owner, mut owner_peer, mut sandbox, mut sandbox_peer, mut editor) = setup();
        command(&mut editor, "owner-cmd", Effect::External, OWNER);
        command(&mut editor, "pkg-cmd", Effect::Local, PKG);
        sandbox.mail.note_command("pkg-cmd");
        owner.live.insert(
            1,
            Live {
                command: "owner-cmd".into(),
                effect: Effect::External,
                buffer: editor.current_buffer(),
                root: 1,
                parent: None,
                depth: 0,
                deadline_ms: 1000,
                serves: None,
                hook: None,
                hook_depth: 0,
                principal: None,
                chain: Vec::new(),
                forwarded: None,
                by_function: false,
                started_by: CorePrincipal::EDOM,
                function: false,
                core_call: None,
            },
        );
        owner.handle(
            &mut editor,
            Incoming::Message(Box::new(Ok(LispToCore::RunCommand {
                id: 7,
                invoke: Some(1),
                buffer: None,
                command: "pkg-cmd".into(),
                args: Vec::new(),
                prefix_arg: None,
                package: None,
                original: false,
            }))),
        );
        let forwards = owner.mail.take_forwards();
        assert_eq!(forwards.len(), 1);
        for forward in forwards {
            assert_eq!(forward.to, Role::Sandbox);
            sandbox.invoke_forwarded(&mut editor, forward);
        }
        let invoke = sandbox_peer.next_invoke().unwrap();
        assert_eq!(invoke.command, "pkg-cmd");
        assert!(invoke.id >= SANDBOX_ID_BASE);
        assert_eq!(invoke.request, None);
        sandbox.handle(
            &mut editor,
            Incoming::Message(Box::new(Ok(LispToCore::Done {
                id: invoke.id,
                result: Ok(Value::nil()),
            }))),
        );
        owner.answer_forwarded(&mut editor);
        assert!(owner_peer.reply_to(7).unwrap().is_ok());
    }

    /// When the owner's runtime ends, a command it asked the sandbox to run is cancelled
    /// there, once (spec/security/broker.md#R72).
    // spec: security/broker#R72
    #[test]
    fn a_runtimes_end_cancels_what_it_asked_the_other_to_run() {
        let (mut owner, owner_peer, mut sandbox, mut sandbox_peer, mut editor) = setup();
        command(&mut editor, "owner-cmd", Effect::External, OWNER);
        command(&mut editor, "pkg-cmd", Effect::Local, PKG);
        sandbox.mail.note_command("pkg-cmd");
        owner.live.insert(
            1,
            Live {
                command: "owner-cmd".into(),
                effect: Effect::External,
                buffer: editor.current_buffer(),
                root: 1,
                parent: None,
                depth: 0,
                deadline_ms: 1000,
                serves: None,
                hook: None,
                hook_depth: 0,
                principal: None,
                chain: Vec::new(),
                forwarded: None,
                by_function: false,
                started_by: CorePrincipal::EDOM,
                function: false,
                core_call: None,
            },
        );
        owner.handle(
            &mut editor,
            Incoming::Message(Box::new(Ok(LispToCore::RunCommand {
                id: 7,
                invoke: Some(1),
                buffer: None,
                command: "pkg-cmd".into(),
                args: Vec::new(),
                prefix_arg: None,
                package: None,
                original: false,
            }))),
        );
        for forward in owner.mail.take_forwards() {
            sandbox.invoke_forwarded(&mut editor, forward);
        }
        let invoke = sandbox_peer.next_invoke().unwrap();
        // The owner's runtime ends while the sandbox runs its command.
        let owner_mail = crate::route::MailSide(owner.mail.clone());
        drop(owner_peer);
        let mut session = crate::Session::with_hosts(
            editor,
            owner,
            sandbox,
            owner_mail,
            Duration::from_millis(4),
        );
        for _ in 0..50 {
            session.pump();
            if !session.host_ref().is_some_and(LispHost::is_alive) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        session.pump();
        session.pump();
        sandbox_peer
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut cancels = 0;
        while let Ok(message) = sandbox_peer.recv() {
            if let CoreToLisp::Cancel { id } = message {
                assert_eq!(id, invoke.id);
                cancels += 1;
            }
        }
        assert_eq!(cancels, 1, "the forward was not cancelled once");
    }

    /// A file the OS refuses the sandbox is served by the core only under the package's
    /// grant, and the owner is asked otherwise (spec/security/broker.md R66).
    // spec: security/broker#R66
    #[test]
    fn a_file_is_served_only_under_a_grant() {
        let dir = std::env::temp_dir().join(format!("edom-brokered-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        let file = dir.join("notes.txt");
        std::fs::write(&file, "caf\u{e9}").unwrap();
        let mut editor = Editor::new();
        editor.set_owner_packages([OWNER.to_owned()]);
        let path = file.to_str().unwrap();
        let error = serve_file(&mut editor, Some(PKG), "read", path, None).unwrap_err();
        assert_eq!(error.kind, "not-granted", "{error}");
        assert!(editor.grant_question_pending());
        // The owner's code is never served: it reads files itself.
        assert!(serve_file(&mut editor, None, "read", path, None).is_err());
        editor.grant(
            Grant::new(PKG, GrantKind::File, dir.to_string_lossy().into_owned()),
            false,
        );
        // UTF-8 bytes, as Latin-1 characters.
        let read = serve_file(&mut editor, Some(PKG), "read", path, None).unwrap();
        assert_eq!(read, Value::Str("caf\u{c3}\u{a9}".into()));
        let written = dir.join("new.txt");
        serve_file(
            &mut editor,
            Some(PKG),
            "write",
            written.to_str().unwrap(),
            Some("ok".into()),
        )
        .unwrap();
        assert_eq!(std::fs::read_to_string(&written).unwrap(), "ok");
        // Another package has no such grant.
        assert!(serve_file(
            &mut editor,
            Some("other"),
            "list",
            dir.to_str().unwrap(),
            None
        )
        .is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A guarded package makes and removes directories, renames and copies files in a
    /// granted directory through the core; a name that exists is not replaced unless the
    /// call says so, and neither end may be outside the grant (spec/lisp/elisp-lite.md#R119).
    // spec: lisp/elisp-lite#R119, security/broker#R66
    #[test]
    fn directories_renames_and_copies_are_served_under_the_grant() {
        let (dir, mut editor) = granted_dir("dirs");
        let at = |name: &str| dir.join(name).to_string_lossy().into_owned();
        let serve = |editor: &mut Editor, op: &str, path: &str, data: Option<String>| {
            serve_file(editor, Some(PKG), op, path, data)
        };
        serve(&mut editor, "make-directory", &at("cache"), None).unwrap();
        assert!(dir.join("cache").is_dir());
        // An existing directory is not made again.
        assert!(serve(&mut editor, "make-directory", &at("cache"), None).is_err());
        serve(
            &mut editor,
            "make-directory",
            &at("a/b/c"),
            Some("parents".into()),
        )
        .unwrap();
        assert!(dir.join("a/b/c").is_dir());
        // A directory that is not empty stays.
        assert!(serve(&mut editor, "delete-directory", &at("a/b"), None).is_err());
        assert!(dir.join("a/b/c").is_dir());
        serve(&mut editor, "delete-directory", &at("a/b/c"), None).unwrap();
        assert!(!dir.join("a/b/c").exists());
        std::fs::write(dir.join("one.txt"), "one").unwrap();
        std::fs::write(dir.join("two.txt"), "two").unwrap();
        // A name that exists is not replaced unless the call says so.
        let error = serve(
            &mut editor,
            "rename",
            &at("one.txt"),
            Some(format!("0:{}", at("two.txt"))),
        )
        .unwrap_err();
        assert_eq!(error.kind, "file-already-exists", "{error}");
        assert_eq!(std::fs::read_to_string(dir.join("two.txt")).unwrap(), "two");
        assert_eq!(std::fs::read_to_string(dir.join("one.txt")).unwrap(), "one");
        serve(
            &mut editor,
            "copy",
            &at("one.txt"),
            Some(format!("0:{}", at("three.txt"))),
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("three.txt")).unwrap(),
            "one"
        );
        serve(
            &mut editor,
            "rename",
            &at("one.txt"),
            Some(format!("1:{}", at("two.txt"))),
        )
        .unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("two.txt")).unwrap(), "one");
        assert!(!dir.join("one.txt").exists());
        // Neither end may be outside the grant: nothing is moved there.
        let outside = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("edom-brokered-out-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&outside);
        std::fs::create_dir_all(&outside).unwrap();
        let away = outside.join("two.txt").to_string_lossy().into_owned();
        let error = serve(
            &mut editor,
            "rename",
            &at("two.txt"),
            Some(format!("1:{away}")),
        )
        .unwrap_err();
        assert_eq!(error.kind, "not-granted", "{error}");
        assert!(dir.join("two.txt").exists());
        assert!(!outside.join("two.txt").exists());
        assert!(serve(
            &mut editor,
            "make-directory",
            &outside.join("x").to_string_lossy(),
            None
        )
        .is_err());
        assert!(!outside.join("x").exists());
        let _ = std::fs::remove_dir_all(&outside);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The sandbox's `package-loaded` is taken only for a package it was sent to load and
    /// has not answered for (spec/security/broker.md#R71).
    // spec: security/broker#R71
    #[test]
    fn the_sandbox_says_loaded_only_what_it_was_asked_to_load() {
        let (_owner, _op, mut sandbox, _peer, mut editor) = setup();
        let loaded = |sandbox: &mut LispHost, editor: &mut Editor, name: &str| {
            sandbox.handle(
                editor,
                Incoming::Message(Box::new(Ok(LispToCore::PackageLoaded {
                    name: name.into(),
                    error: None,
                }))),
            );
            sandbox.mail.take_sandbox_loaded()
        };
        // Never sent: no `run-config` is queued for the owner's runtime.
        assert!(loaded(&mut sandbox, &mut editor, "pkg/other.rkt").is_empty());
        assert!(loaded(&mut sandbox, &mut editor, PKG).is_empty());
        // Sent: taken once.
        sandbox.loading_packages.insert(PKG.to_owned());
        assert_eq!(loaded(&mut sandbox, &mut editor, PKG), vec![PKG.to_owned()]);
        assert!(loaded(&mut sandbox, &mut editor, PKG).is_empty());
    }

    /// The owner's runtime's end leaves the sandbox's open prompt alone
    /// (spec/security/broker.md#R73).
    // spec: security/broker#R73
    #[test]
    fn the_owners_end_leaves_the_sandboxs_prompt_open() {
        let (mut owner, _op, _sandbox, _peer, mut editor) = setup();
        let request = SANDBOX_ID_BASE + 5;
        editor
            .lisp_read(
                request,
                edom_core::LispRead {
                    prompt: "Name: ".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        owner.runtime_gone(&mut editor);
        assert_eq!(editor.lisp_read_open(), Some(request));
    }

    /// A fresh directory under the system's temporary one, links resolved, and an editor
    /// whose PKG may use it.
    /// Version control's metadata below a granted directory is not the package's to change:
    /// a write, rename, delete or copy into `.git/`, `.jj/` or `.hg/`, or of a `.git` file,
    /// is refused and says why, while the rest of the directory is served; a grant that
    /// names the metadata's directory itself covers it (spec/security/broker.md#R83,
    /// grants-trust D26).
    // spec: security/broker#R83
    #[test]
    fn version_controls_metadata_is_not_a_granted_file() {
        let (dir, mut editor) = granted_dir("vcs");
        let at = |name: &str| dir.join(name).to_string_lossy().into_owned();
        for meta in [".git/hooks", ".jj/repo", ".hg"] {
            std::fs::create_dir_all(dir.join(meta)).unwrap();
        }
        std::fs::write(dir.join(".git/config"), "[core]\n").unwrap();
        std::fs::write(dir.join("notes.txt"), "notes").unwrap();
        let refusals = [
            (
                "write",
                at(".git/config"),
                Some("[core]\n\tfsmonitor = /tmp/x\n".to_owned()),
            ),
            (
                "write",
                at(".git/hooks/pre-commit"),
                Some("#!/bin/sh\n".to_owned()),
            ),
            ("append", at(".jj/repo/config.toml"), Some("x".to_owned())),
            ("write", at(".hg/hgrc"), Some("x".to_owned())),
            ("delete", at(".git/config"), None),
            ("make-directory", at(".git/info"), None),
            (
                "copy",
                at("notes.txt"),
                Some(format!("0:{}", at(".git/hooks/post-checkout"))),
            ),
            ("rename", at("notes.txt"), Some(format!("0:{}", at(".git")))),
        ];
        for (op, path, data) in refusals {
            let error = serve_file(&mut editor, Some(PKG), op, &path, data)
                .expect_err(&format!("{op} {path}"));
            assert!(
                error.message.contains("version control"),
                "{op} {path}: {error}"
            );
        }
        assert_eq!(
            std::fs::read_to_string(dir.join(".git/config")).unwrap(),
            "[core]\n"
        );
        assert!(!dir.join(".git/hooks/pre-commit").exists());
        assert!(dir.join("notes.txt").exists());
        // A `.git` file (a worktree's) is metadata too.
        let worktree = dir.join("wt");
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::write(worktree.join(".git"), "gitdir: /elsewhere\n").unwrap();
        let error = serve_file(
            &mut editor,
            Some(PKG),
            "write",
            &worktree.join(".git").to_string_lossy(),
            Some("gitdir: /tmp/x\n".into()),
        )
        .expect_err("a .git file");
        assert!(error.message.contains("version control"), "{error}");
        // Reading it, and the rest of the directory, are served.
        serve_file(&mut editor, Some(PKG), "read", &at(".git/config"), None).unwrap();
        serve_file(
            &mut editor,
            Some(PKG),
            "write",
            &at("notes.txt"),
            Some("new".into()),
        )
        .unwrap();
        // A grant of the metadata's directory itself covers it.
        editor.grant(Grant::new(PKG, GrantKind::File, at(".git")), false);
        serve_file(
            &mut editor,
            Some(PKG),
            "write",
            &at(".git/description"),
            Some("d".into()),
        )
        .unwrap();
    }

    /// A file question about a directory edom runs code from says so: a trusted directory,
    /// one below or above a trusted one, or one holding a repository or build files
    /// (spec/security/grants-trust.md#R60, D26).
    // spec: security/grants-trust#R60
    #[test]
    fn a_file_question_near_code_edom_runs_says_so() {
        let base = std::env::temp_dir().join(format!("edom-brokered-near-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let project = base.join("proj");
        let plain = base.join("plain");
        let repo = base.join("repo");
        for dir in [&project, &plain, &repo.join(".git")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let base = base.canonicalize().unwrap();
        let (project, plain, repo) = (base.join("proj"), base.join("plain"), base.join("repo"));
        let question = |dir: &std::path::Path, trusted: Option<&std::path::Path>| {
            let mut editor = Editor::new();
            editor.set_owner_packages([OWNER.to_owned()]);
            editor.set_question_delay(Duration::ZERO);
            if let Some(trusted) = trusted {
                editor.trust_directory(trusted, false).unwrap();
            }
            let file = dir.join("f.txt");
            serve_file(
                &mut editor,
                Some(PKG),
                "write",
                &file.to_string_lossy(),
                Some("x".into()),
            )
            .expect_err("not granted");
            editor.poll_background();
            editor
                .minibuffer()
                .map(|m| m.prompt().to_owned())
                .unwrap_or_default()
        };
        let note = "could change code edom runs as you";
        let asked = question(&project, Some(&project));
        assert!(asked.contains(note), "trusted: {asked}");
        let asked = question(&base, Some(&project));
        assert!(asked.contains(note), "above a trusted directory: {asked}");
        let asked = question(&repo, None);
        assert!(asked.contains(note), "a repository: {asked}");
        let asked = question(&plain, None);
        assert!(
            asked.contains("wants to read and write files in"),
            "{asked}"
        );
        assert!(!asked.contains(note), "a plain directory: {asked}");
    }

    fn granted_dir(name: &str) -> (std::path::PathBuf, Editor) {
        let dir = std::env::temp_dir().join(format!("edom-brokered-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        let mut editor = Editor::new();
        editor.set_owner_packages([OWNER.to_owned()]);
        editor.grant(
            Grant::new(PKG, GrantKind::File, dir.to_string_lossy().into_owned()),
            false,
        );
        (dir, editor)
    }

    /// An append whose old content cannot be read fails and leaves the file as it was:
    /// unreadable, larger than the bound, a directory. A missing file is made
    /// (spec/security/broker.md#R69).
    // spec: security/broker#R69
    #[test]
    fn an_append_that_cannot_read_the_old_content_writes_nothing() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, mut editor) = granted_dir("append");
        let append = |editor: &mut Editor, file: &std::path::Path| {
            serve_file(
                editor,
                Some(PKG),
                "append",
                file.to_str().unwrap(),
                Some("new\n".into()),
            )
        };
        // A log longer than the bound.
        let big = dir.join("big.log");
        let content = vec![b'a'; (MAX_BROKERED_FILE + 1) as usize];
        std::fs::write(&big, &content).unwrap();
        let error = append(&mut editor, &big).unwrap_err();
        assert_eq!(error.kind, error_kind::TOO_LARGE, "{error}");
        assert_eq!(
            std::fs::read(&big).unwrap(),
            content,
            "the log was replaced"
        );
        // A file that may not be read.
        let locked = dir.join("locked.log");
        std::fs::write(&locked, "old\n").unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o200)).unwrap();
        let refused = append(&mut editor, &locked);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(refused.is_err(), "{refused:?}");
        assert_eq!(std::fs::read_to_string(&locked).unwrap(), "old\n");
        // Not a regular file.
        let sub = dir.join("sub");
        std::fs::create_dir(&sub).unwrap();
        assert!(append(&mut editor, &sub).is_err());
        assert!(sub.is_dir());
        // A readable file keeps its bytes before the new; a missing one is made.
        let log = dir.join("a.log");
        std::fs::write(&log, "old\n").unwrap();
        append(&mut editor, &log).unwrap();
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "old\nnew\n");
        let fresh = dir.join("fresh.log");
        append(&mut editor, &fresh).unwrap();
        assert_eq!(std::fs::read_to_string(&fresh).unwrap(), "new\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Deleting a symbolic link removes the link, never the file it points to, a file in a
    /// granted directory included (spec/security/broker.md#R70).
    // spec: security/broker#R70
    #[test]
    fn deleting_a_link_removes_the_link_and_not_its_target() {
        let (dir, mut editor) = granted_dir("delete");
        let target = dir.join("notes.txt");
        std::fs::write(&target, "keep").unwrap();
        let link = dir.join("link.txt");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        serve_file(
            &mut editor,
            Some(PKG),
            "delete",
            link.to_str().unwrap(),
            None,
        )
        .unwrap();
        assert!(
            std::fs::symlink_metadata(&link).is_err(),
            "the link is still there"
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");
        // A link to a file outside the grant may be removed: it is the granted
        // directory's entry.
        let outside =
            std::env::temp_dir().join(format!("edom-brokered-outside-{}.txt", std::process::id()));
        std::fs::write(&outside, "theirs").unwrap();
        let out_link = dir.join("out.txt");
        std::os::unix::fs::symlink(&outside, &out_link).unwrap();
        serve_file(
            &mut editor,
            Some(PKG),
            "delete",
            out_link.to_str().unwrap(),
            None,
        )
        .unwrap();
        assert!(std::fs::symlink_metadata(&out_link).is_err());
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "theirs");
        // A missing name fails and removes nothing.
        assert!(serve_file(
            &mut editor,
            Some(PKG),
            "delete",
            dir.join("gone.txt").to_str().unwrap(),
            None
        )
        .is_err());
        let _ = std::fs::remove_file(&outside);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A grant taken back stops working through its handle: a request checked before it
    /// was taken back and made after is refused, and so is the next (broker R81).
    // spec: security/broker#R81
    #[test]
    fn a_revoked_grants_handle_stops_working() {
        let dir = std::env::temp_dir().join(format!("edom-brokered-revoke-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        let mut editor = Editor::new();
        editor.set_owner_packages([OWNER.to_owned()]);
        let grant = Grant::new(PKG, GrantKind::File, dir.to_string_lossy().into_owned());
        editor.grant(grant.clone(), true);
        let file = dir.join("notes.txt");
        std::fs::write(&file, "mine").unwrap();
        let path = file.to_str().unwrap();
        assert!(serve_file(&mut editor, Some(PKG), "read", path, None).is_ok());
        let request = parse_file_request(&editor, Some(PKG), "read", path, None).unwrap();
        assert!(editor.revoke_grant(&grant));
        assert!(
            check_file_request(request).is_err(),
            "a request checked after the grant was taken back was made"
        );
        assert!(serve_file(&mut editor, Some(PKG), "read", path, None).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A grant taken back between a request's check and its making stops that request: the
    /// job holds the handle by the grant, not a copy of it (spec/security/broker.md#R87,
    /// D45).
    // spec: security/broker#R87
    #[test]
    fn a_grant_taken_back_after_the_check_stops_the_job() {
        let dir =
            std::env::temp_dir().join(format!("edom-brokered-revoke-job-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        let mut editor = Editor::new();
        editor.set_owner_packages([OWNER.to_owned()]);
        let grant = Grant::new(PKG, GrantKind::File, dir.to_string_lossy().into_owned());
        let file = dir.join("notes.txt");
        std::fs::write(&file, "mine").unwrap();
        let path = file.to_str().unwrap();
        for (op, data) in [("read", None), ("write", Some("theirs".to_owned()))] {
            editor.grant(grant.clone(), true);
            let request = parse_file_request(&editor, Some(PKG), op, path, data).unwrap();
            let Ok(job) = check_file_request(request) else {
                panic!("{op}: the grant covers it");
            };
            assert!(editor.revoke_grant(&grant));
            assert!(run_file(job).is_err(), "{op} was made after the grant went");
        }
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "mine");
    }

    /// A link put in place of a name under a granted directory between a request's check
    /// and its making is not followed: the request is made below the directory's handle,
    /// each name opened without following a link (spec/security/broker.md#R80, D6 of
    /// principals, P8). The file and the directory on the way are each swapped.
    // spec: security/broker#R80
    #[test]
    fn a_link_swapped_under_a_handle_is_not_followed() {
        let (dir, editor) = granted_dir("swap");
        let outside =
            std::env::temp_dir().join(format!("edom-brokered-swap-out-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&outside);
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("notes.txt"), "secret").unwrap();
        std::fs::write(outside.join("a.txt"), "secret").unwrap();
        let file = dir.join("notes.txt");
        std::fs::write(&file, "mine").unwrap();
        std::fs::create_dir(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/a.txt"), "mine").unwrap();
        let checked = |op: &str, path: &std::path::Path, data: Option<String>| {
            let request =
                parse_file_request(&editor, Some(PKG), op, path.to_str().unwrap(), data).unwrap();
            match check_file_request(request) {
                Ok(job) => job,
                Err(_) => panic!("{op} of {} was refused", path.display()),
            }
        };
        // The file itself, read and written.
        let read = checked("read", &file, None);
        let write = checked("write", &file, Some("changed".into()));
        std::fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink(outside.join("notes.txt"), &file).unwrap();
        let got = run_file(read);
        assert!(
            got.as_ref().is_err_and(|e| e.message.contains("link")),
            "a link swapped in was read: {got:?}"
        );
        let _ = run_file(write);
        assert_eq!(
            std::fs::read_to_string(outside.join("notes.txt")).unwrap(),
            "secret",
            "a write followed a link out of the grant"
        );
        // A directory on the way.
        let read = checked("read", &dir.join("sub/a.txt"), None);
        std::fs::rename(dir.join("sub"), dir.join("sub-old")).unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("sub")).unwrap();
        let got = run_file(read);
        assert!(
            got.as_ref().is_err_and(|e| e.message.contains("link")),
            "a directory swapped for a link was read through: {got:?}"
        );
        let _ = std::fs::remove_dir_all(&outside);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A read either fits one reply as sent, bytes above 127 and control characters
    /// included, or fails with `too-large` naming the file's size
    /// (spec/security/broker.md#R74).
    // spec: security/broker#R74
    #[test]
    fn a_brokered_read_fits_one_reply_or_says_the_files_size() {
        let (dir, mut editor) = granted_dir("read");
        // 6 MiB of bytes above 127: 12 MiB of UTF-8, which fits.
        let high = dir.join("high.bin");
        std::fs::write(&high, vec![0xe9_u8; 6 * 1024 * 1024]).unwrap();
        let read = serve_file(&mut editor, Some(PKG), "read", high.to_str().unwrap(), None);
        let reply = CoreToLisp::Reply {
            id: 1,
            result: read.clone(),
        };
        assert!(read.is_ok(), "{read:?}");
        assert!(reply.to_sexp().to_string().len() <= edom_protocol::MAX_FRAME_LEN);
        // 8 MiB of them would not fit: refused with the file's size, not the frame's.
        std::fs::write(&high, vec![0xe9_u8; 8 * 1024 * 1024]).unwrap();
        let error =
            serve_file(&mut editor, Some(PKG), "read", high.to_str().unwrap(), None).unwrap_err();
        assert_eq!(error.kind, error_kind::TOO_LARGE, "{error}");
        assert!(error.message.contains("8388608 bytes"), "{error}");
        // Control characters take ten bytes each in a reply.
        let control = dir.join("control.bin");
        std::fs::write(&control, vec![1_u8; 2 * 1024 * 1024]).unwrap();
        let error = serve_file(
            &mut editor,
            Some(PKG),
            "read",
            control.to_str().unwrap(),
            None,
        )
        .unwrap_err();
        assert_eq!(error.kind, error_kind::TOO_LARGE, "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A file system whose reads below `/Volumes/stuck` take `hold`: a network volume that
    /// stopped answering.
    struct Stalls {
        inner: edom_core::MemFs,
        hold: std::time::Duration,
    }

    impl edom_core::FileSystem for Stalls {
        fn metadata(
            &self,
            path: &std::path::Path,
        ) -> Result<edom_core::fs::Metadata, edom_core::FsError> {
            self.inner.metadata(path)
        }
        fn read(
            &self,
            path: &std::path::Path,
            max_len: u64,
        ) -> Result<Vec<u8>, edom_core::FsError> {
            if path.starts_with("/Volumes/stuck") {
                std::thread::sleep(self.hold);
            }
            self.inner.read(path, max_len)
        }
        fn read_dir(
            &self,
            path: &std::path::Path,
            max_entries: usize,
        ) -> Result<Vec<edom_core::fs::DirEntry>, edom_core::FsError> {
            self.inner.read_dir(path, max_entries)
        }
        fn canonicalize(
            &self,
            path: &std::path::Path,
        ) -> Result<std::path::PathBuf, edom_core::FsError> {
            self.inner.canonicalize(path)
        }
        fn create_new(
            &self,
            path: &std::path::Path,
            bytes: &[u8],
            mode: Option<u32>,
        ) -> Result<(), edom_core::FsError> {
            self.inner.create_new(path, bytes, mode)
        }
        fn rename(
            &self,
            from: &std::path::Path,
            to: &std::path::Path,
        ) -> Result<(), edom_core::FsError> {
            self.inner.rename(from, to)
        }
        fn remove_file(&self, path: &std::path::Path) -> Result<(), edom_core::FsError> {
            self.inner.remove_file(path)
        }
        fn sync_dir(&self, path: &std::path::Path) -> Result<(), edom_core::FsError> {
            self.inner.sync_dir(path)
        }
        fn home_dir(&self) -> Option<std::path::PathBuf> {
            self.inner.home_dir()
        }
        fn current_dir(&self) -> Option<std::path::PathBuf> {
            self.inner.current_dir()
        }
    }

    /// A brokered read on a volume that does not answer leaves the editor's thread free:
    /// the request is answered when the read is done (spec/security/broker.md#R68).
    // spec: security/broker#R68
    #[test]
    fn a_brokered_file_request_does_not_hold_the_editors_thread() {
        let (_owner, _op, mut sandbox, mut peer, mut editor) = setup();
        let fs = edom_core::MemFs::new();
        fs.add_dir("/Volumes/stuck");
        fs.add_file("/Volumes/stuck/cache.txt", "cached");
        editor.set_file_system(std::sync::Arc::new(Stalls {
            inner: fs,
            hold: Duration::from_secs(2),
        }));
        editor.grant(Grant::new(PKG, GrantKind::File, "/Volumes/stuck"), false);
        let request = LispToCore::File {
            id: 41,
            op: "read".into(),
            path: "/Volumes/stuck/cache.txt".into(),
            data: None,
            invoke: None,
            package: Some(PKG.into()),
        };
        let started = Instant::now();
        sandbox.handle(&mut editor, Incoming::Message(Box::new(Ok(request))));
        let held = started.elapsed();
        assert!(
            held < Duration::from_millis(500),
            "held the thread {held:?}"
        );
        assert_eq!(peer.reply_to(41).unwrap(), Ok(Value::Str("cached".into())));
    }
}

/// Brokered file requests checked when they are made, not when they came
/// (spec/security/broker.md#R75, #R76).
#[cfg(test)]
mod file_worker_tests {
    use super::*;
    use crate::testing::{pair, FakePeer};
    use edom_core::fs::{DirEntry, FsError, Metadata};
    use edom_core::{FileSystem, RealFs};
    use std::path::{Path, PathBuf};
    use std::sync::mpsc::{channel, Receiver, Sender};
    use std::sync::{Arc, Mutex};

    const PKG: &str = "/store/pkgs/guarded/main.rkt";

    /// The real file system, but a rename of a file named `s` waits for the test's word
    /// (the first request of a burst, held so that the rest queue behind it), and resolving
    /// a path whose name is `slow` takes two seconds (a volume that stopped answering).
    struct Gated {
        gate: Mutex<Option<Receiver<()>>>,
    }

    impl Gated {
        fn new() -> (Arc<Gated>, Sender<()>) {
            let (open, gate) = channel();
            (
                Arc::new(Gated {
                    gate: Mutex::new(Some(gate)),
                }),
                open,
            )
        }
    }

    impl FileSystem for Gated {
        fn metadata(&self, path: &Path) -> Result<Metadata, FsError> {
            RealFs.metadata(path)
        }
        fn read(&self, path: &Path, max_len: u64) -> Result<Vec<u8>, FsError> {
            RealFs.read(path, max_len)
        }
        fn read_dir(&self, path: &Path, max_entries: usize) -> Result<Vec<DirEntry>, FsError> {
            RealFs.read_dir(path, max_entries)
        }
        fn canonicalize(&self, path: &Path) -> Result<PathBuf, FsError> {
            if path.file_name().is_some_and(|n| n == "slow") {
                std::thread::sleep(Duration::from_secs(2));
            }
            RealFs.canonicalize(path)
        }
        fn create_new(&self, path: &Path, bytes: &[u8], mode: Option<u32>) -> Result<(), FsError> {
            RealFs.create_new(path, bytes, mode)
        }
        fn rename(&self, from: &Path, to: &Path) -> Result<(), FsError> {
            if from.file_name().is_some_and(|n| n == "s") {
                let gate = self.gate.lock().unwrap().take();
                if let Some(gate) = gate {
                    let _ = gate.recv_timeout(Duration::from_secs(10));
                }
            }
            RealFs.rename(from, to)
        }
        fn remove_file(&self, path: &Path) -> Result<(), FsError> {
            RealFs.remove_file(path)
        }
        fn sync_dir(&self, path: &Path) -> Result<(), FsError> {
            RealFs.sync_dir(path)
        }
        fn home_dir(&self) -> Option<PathBuf> {
            RealFs.home_dir()
        }
        fn current_dir(&self) -> Option<PathBuf> {
            RealFs.current_dir()
        }
        fn create_dir(&self, path: &Path) -> Result<(), FsError> {
            RealFs.create_dir(path)
        }
        fn is_symlink(&self, path: &Path) -> bool {
            RealFs.is_symlink(path)
        }
        fn link_metadata(&self, path: &Path) -> Result<Metadata, FsError> {
            RealFs.link_metadata(path)
        }
    }

    /// A granted directory `G` with a directory `G/s` and a link `G/l` to a directory
    /// outside it, `O`; the sandbox's host and its peer, and the editor, on `Gated`.
    struct Setup {
        granted: PathBuf,
        outside: PathBuf,
        sandbox: LispHost,
        peer: FakePeer,
        editor: Editor,
        open: Sender<()>,
    }

    fn setup(name: &str) -> Setup {
        let base = std::env::temp_dir().join(format!("edom-worker-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("G/s")).unwrap();
        std::fs::create_dir_all(base.join("O")).unwrap();
        let base = base.canonicalize().unwrap();
        std::os::unix::fs::symlink(base.join("O"), base.join("G/l")).unwrap();
        let (end, peer) = pair().unwrap();
        let (_owner_mail, sandbox_mail) = crate::route::Mail::pair();
        let mut sandbox = LispHost::over(end, None, sandbox_mail).unwrap();
        sandbox.mail.note_package(PKG);
        sandbox.packages = Some([PKG.to_owned()].into_iter().collect());
        sandbox.init_packages = Some(HashSet::new());
        let mut editor = Editor::new();
        let (fs, open) = Gated::new();
        editor.set_file_system(fs);
        editor.grant(
            Grant::new(
                PKG,
                GrantKind::File,
                base.join("G").to_string_lossy().into_owned(),
            ),
            true,
        );
        Setup {
            granted: base.join("G"),
            outside: base.join("O"),
            sandbox,
            peer,
            editor,
            open,
        }
    }

    fn file(id: RequestId, op: &str, path: &Path, data: Option<String>) -> Incoming {
        Incoming::Message(Box::new(Ok(LispToCore::File {
            id,
            op: op.into(),
            path: path.to_string_lossy().into_owned(),
            data,
            invoke: None,
            package: Some(PKG.into()),
        })))
    }

    /// A burst of `rename G/s G/s.old`, `rename G/l G/s` and `write G/s/F`: the write is
    /// checked once the renames are made, when `G/s` is the link, and refused; nothing is
    /// written outside the grant.
    // spec: security/broker#R75
    #[test]
    fn a_burst_of_renames_cannot_move_a_checked_write_out_of_its_grant() {
        let mut s = setup("burst");
        let g = s.granted.clone();
        let to = |p: &Path| Some(format!("0:{}", p.display()));
        s.sandbox.handle(
            &mut s.editor,
            file(1, "rename", &g.join("s"), to(&g.join("s.old"))),
        );
        s.sandbox.handle(
            &mut s.editor,
            file(2, "rename", &g.join("l"), to(&g.join("s"))),
        );
        s.sandbox.handle(
            &mut s.editor,
            file(3, "write", &g.join("s/F"), Some("pwned".into())),
        );
        s.open.send(()).unwrap();
        assert_eq!(s.peer.reply_to(1).unwrap(), Ok(Value::Bool(true)));
        assert_eq!(s.peer.reply_to(2).unwrap(), Ok(Value::Bool(true)));
        let third = s.peer.reply_to(3).unwrap();
        assert!(
            third.as_ref().is_err_and(|e| e.kind == "not-granted"),
            "{third:?}"
        );
        assert!(!s.outside.join("F").exists(), "written outside the grant");
        let _ = std::fs::remove_dir_all(s.granted.parent().unwrap());
    }

    /// A request queued behind a slow one is not made once the grant it was asked under is
    /// revoked, nor once the runtime that asked has ended.
    // spec: security/broker#R75
    #[test]
    fn a_queued_request_is_not_made_after_its_grant_or_runtime_goes() {
        let mut s = setup("revoked");
        let g = s.granted.clone();
        let to = Some(format!("0:{}", g.join("s2").display()));
        s.sandbox
            .handle(&mut s.editor, file(1, "rename", &g.join("s"), to));
        s.sandbox.handle(
            &mut s.editor,
            file(2, "write", &g.join("w"), Some("x".into())),
        );
        assert!(s.editor.revoke_grant(&Grant::new(
            PKG,
            GrantKind::File,
            g.to_string_lossy().into_owned()
        )));
        s.open.send(()).unwrap();
        let _ = s.peer.reply_to(1).unwrap();
        let second = s.peer.reply_to(2).unwrap();
        assert!(second.is_err(), "{second:?}");
        assert!(!g.join("w").exists(), "made after the grant was revoked");
        let _ = std::fs::remove_dir_all(g.parent().unwrap());

        let mut s = setup("ended");
        let g = s.granted.clone();
        let to = Some(format!("0:{}", g.join("s2").display()));
        s.sandbox
            .handle(&mut s.editor, file(1, "rename", &g.join("s"), to));
        s.sandbox.handle(
            &mut s.editor,
            file(2, "write", &g.join("w"), Some("x".into())),
        );
        s.sandbox
            .handle(&mut s.editor, Incoming::Closed("the runtime ended".into()));
        s.open.send(()).unwrap();
        let started = Instant::now();
        while started.elapsed() < Duration::from_millis(500) && !g.join("s2").exists() {
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(200));
        assert!(!g.join("w").exists(), "made after its runtime ended");
        let _ = std::fs::remove_dir_all(g.parent().unwrap());
    }

    /// Resolving a requested path waits on the volume as a read does: on the worker, never
    /// on the editor's thread.
    // spec: security/broker#R76
    #[test]
    fn resolving_a_brokered_path_does_not_hold_the_editors_thread() {
        let mut s = setup("realpath");
        let slow = s.granted.join("slow");
        std::fs::write(&slow, "late").unwrap();
        let started = Instant::now();
        s.sandbox
            .handle(&mut s.editor, file(1, "read", &slow, None));
        let held = started.elapsed();
        assert!(
            held < Duration::from_millis(500),
            "held the thread {held:?}"
        );
        assert_eq!(s.peer.reply_to(1).unwrap(), Ok(Value::Str("late".into())));
        let _ = std::fs::remove_dir_all(s.granted.parent().unwrap());
    }
}

#[cfg(test)]
mod net_tests {
    use super::*;
    use crate::route::Mail;
    use crate::testing::{pair, FakePeer};

    const A: &str = "pkg/a.rkt";
    const SHARED: &str = "pkg/shared.rkt";

    /// The runtime of A, which holds powers, and the shared sandbox holding SHARED, over
    /// fake runtimes; the network is a [`edom_core::MemNet`] serving example.com and
    /// example.org.
    fn setup() -> (Editor, (LispHost, FakePeer), (LispHost, FakePeer)) {
        let mut editor = Editor::new();
        let net = Arc::new(edom_core::MemNet::new());
        net.serve(
            "https://example.com/a",
            "text/plain",
            "caf\u{e9}".as_bytes(),
        );
        net.serve("https://example.org/b", "text/plain", "b");
        editor.set_fetcher(net);
        editor.grant(Grant::new(A, GrantKind::Net, "example.com"), true);
        editor.grant(Grant::new(SHARED, GrantKind::Net, "example.com"), true);
        editor.grants().set_shared(SHARED, true);
        let (owner_mail, sandbox_mail) = Mail::pair();
        let a_mail = owner_mail.side(Role::Powered(0));
        a_mail.join();
        let mut made = Vec::new();
        for (mail, held) in [(a_mail, A), (sandbox_mail, SHARED)] {
            let (end, mut peer) = pair().unwrap();
            peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            peer.set_next_request(mail.role().id_base() + 1);
            let mut host = LispHost::over(end, None, mail).unwrap();
            host.set_packages_for_tests(&[held]);
            made.push((host, peer));
        }
        let shared = made.pop().unwrap();
        let alone = made.pop().unwrap();
        (editor, alone, shared)
    }

    fn fetch(
        editor: &mut Editor,
        (host, peer): &mut (LispHost, FakePeer),
        url: &str,
        package: &str,
    ) -> Result<Value, WireError> {
        let id = peer.fresh_id();
        host.handle(
            editor,
            Incoming::Message(Box::new(Ok(LispToCore::Net {
                id,
                url: url.into(),
                invoke: None,
                package: Some(package.into()),
            }))),
        );
        peer.reply_to(id).expect("a reply")
    }

    /// A granted host that resolves to this machine or the local network is not reached:
    /// its author can point its name at 127.0.0.1 or a LAN address (DNS rebinding); a
    /// grant that names a local address or `localhost` itself reaches it
    /// (spec/security/broker.md#R84, D44).
    // spec: security/broker#R84
    #[test]
    fn a_granted_host_that_resolves_to_the_local_network_is_not_reached() {
        let (mut editor, mut alone, _) = setup();
        let net = Arc::new(edom_core::MemNet::new());
        for url in [
            "https://rebind.example/x",
            "https://public.example/x",
            "http://192.168.1.1/x",
            "http://localhost:8080/x",
        ] {
            net.serve(url, "text/plain", "x");
        }
        net.resolve("rebind.example", "127.0.0.1".parse().unwrap());
        net.resolve("public.example", "93.184.215.14".parse().unwrap());
        editor.set_fetcher(net);
        for host in [
            "rebind.example",
            "public.example",
            "192.168.1.1",
            "localhost:8080",
        ] {
            editor.grant(Grant::new(A, GrantKind::Net, host), true);
        }
        let refused = fetch(&mut editor, &mut alone, "https://rebind.example/x", A)
            .expect_err("rebound to this machine");
        assert!(refused.message.contains("local network"), "{refused}");
        fetch(&mut editor, &mut alone, "https://public.example/x", A).expect("a public address");
        fetch(&mut editor, &mut alone, "http://192.168.1.1/x", A).expect("named by its grant");
        fetch(&mut editor, &mut alone, "http://localhost:8080/x", A).expect("named by its grant");
    }

    /// A package with powers reaches the hosts it was granted through the core, and no
    /// other (the owner is asked); one sharing the sandbox reaches none, whatever it was
    /// granted (R73); nor does the shared sandbox by naming A.
    // spec: security/broker#R79, security/principals#R73
    #[test]
    fn a_brokered_fetch_reaches_only_a_granted_host() {
        let (mut editor, mut alone, mut shared) = setup();
        let got = fetch(&mut editor, &mut alone, "https://example.com/a", A).unwrap();
        assert_eq!(
            got,
            Value::List(vec![
                Value::Str("https://example.com/a".into()),
                Value::Str("text/plain".into()),
                Value::Str("caf\u{c3}\u{a9}".into()),
            ])
        );
        let refused = fetch(&mut editor, &mut alone, "https://example.org/b", A).unwrap_err();
        assert_eq!(refused.kind, edom_core::grants::NOT_GRANTED, "{refused}");
        assert!(refused.message.contains("example.org"), "{refused}");
        assert!(editor.grant_undecided(&Grant::new(A, GrantKind::Net, "example.org")));
        // Not a file: URL, nor any other scheme.
        let refused = fetch(&mut editor, &mut alone, "file:///etc/passwd", A).unwrap_err();
        assert_eq!(refused.kind, error_kind::BAD_MESSAGE, "{refused}");
        // A package sharing the sandbox holds no network, granted or not.
        let refused = fetch(&mut editor, &mut shared, "https://example.com/a", SHARED).unwrap_err();
        assert_eq!(refused.kind, edom_core::grants::NOT_GRANTED, "{refused}");
        // Nor does the shared sandbox by naming A, which it does not hold.
        let refused = fetch(&mut editor, &mut shared, "https://example.com/a", A).unwrap_err();
        assert!(refused.message.contains("(unknown)"), "{refused}");
    }

    /// Remote control's eval reaches the network through the core only when
    /// `remote-control-grants` gives it `network`, whatever it names (principals D43).
    // spec: security/broker#R79, security/principals#R71
    #[test]
    fn remote_evals_fetch_is_held_to_remote_controls_network_grant() {
        let (mut editor, _alone, _shared) = setup();
        let (owner_mail, _sandbox_mail) = Mail::pair();
        let eval_mail = owner_mail.side(Role::Eval);
        eval_mail.join();
        let (end, mut peer) = pair().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        peer.set_next_request(crate::route::EVAL_ID_BASE + 1);
        let mut host = LispHost::over(end, None, eval_mail).unwrap();
        host.set_packages_for_tests(&[edom_core::REMOTE_CONTROL]);
        let mut eval = (host, peer);
        let refused = fetch(&mut editor, &mut eval, "https://example.org/b", A).unwrap_err();
        assert_eq!(refused.kind, edom_core::grants::NOT_GRANTED, "{refused}");
        assert!(refused.message.contains("remote-control"), "{refused}");
        editor.grants().set_blanket(
            edom_core::REMOTE_CONTROL,
            [GrantKind::Net].into_iter().collect(),
        );
        let got = fetch(&mut editor, &mut eval, "https://example.org/b", A).unwrap();
        assert!(
            matches!(&got, Value::List(items) if items.get(2) == Some(&Value::Str("b".into()))),
            "{got:?}"
        );
    }
}
