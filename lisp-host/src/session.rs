//! `Session`: an editor together with its (optional) Lisp runtimes.
//!
//! A session runs the owner's runtime and, when [`HostConfig::sandbox`] is set, runtimes
//! confined by Seatbelt for the guarded packages the host loads: the `--package` files and
//! the packages `use-package` fetched (SEC-0150, spec/security/broker.md#R62). Packages
//! without powers share one; each package with powers (a program, file, network or page
//! grant, or one declared) runs in one of its own, at most `sandbox-max-runtimes` at once
//! (spec/security/principals.md#R73, R74). Each is its own [`LispHost`]; invokes go to the
//! runtime that defined the command, hooks' runs and timers to the runtime whose handler
//! they name, process output to the one that started the process (`route`). A sandboxed
//! runtime is never replaced by an unsandboxed one (R49), and its end never ends another
//! (R65).

use std::collections::HashMap;
use std::sync::mpsc;
use std::time::Duration;

use edom_core::kmacro::KmacroFed;
use edom_core::principal::Principal;
use edom_core::{
    Editor, HandlerKind, InvokeId, KeyChord, KeyOutcome, PackageLoad, RemoteRan, RemoteWork,
    WireError,
};

use crate::route::{Mail, Role, MAX_POWERED_SLOTS};
pub use crate::sandboxed::SandboxState;
use crate::sandboxed::{alone_config, safe_name, sandbox_unavailable, Load, Sandboxed};
use crate::{HostConfig, HostError, InvokeOutcome, LispHost, StartingHost, Waker, NO_LISP};

/// How remote control's eval runtime is (spec/security/principals.md#R71).
/// Where a key the session feeds comes from (spec/security/grants-trust.md#R48).
enum KeyFrom {
    /// The front end's keyboard: the owner's key, read at the time given (now if none).
    FrontEnd(Option<std::time::Instant>),
    /// Another principal's, or one read again.
    As(Principal),
}

enum EvalState {
    /// This session cannot run one: it has no sandbox.
    Off,
    /// None runs: it starts at the first `eval` a client is allowed.
    Idle,
    /// Spawned, connecting on a thread of its own.
    Starting(mpsc::Receiver<Result<LispHost, HostError>>),
    /// It runs (in `Session::eval`).
    Running,
    /// It did not start, or ended: why. Not started again but by `restart-lisp`.
    Failed(String),
}

/// The runtimes being started.
struct Starting {
    owner: StartingHost,
    /// The `--package` files, placed once the editor is there to say which hold powers.
    files: Vec<std::path::PathBuf>,
    /// The root their package names are relative to.
    root: std::path::PathBuf,
    /// The directories the sandbox reads packages from (the store's).
    sandbox_reads: Vec<std::path::PathBuf>,
    /// How to start a sandboxed runtime: the sandbox's part of the configuration with no
    /// `--package` file. `None` without a sandbox.
    template: Option<HostConfig>,
    mail: Option<(Mail, Mail)>,
    /// `--package` files given to a session with no sandbox: they do not load (R70).
    refused: Vec<String>,
}

/// The owner's runtime's part of `config`: no `--package` file, which runs only in the
/// sandbox (spec/security/principals.md#R70), and no sandbox.
fn owner_config(config: &HostConfig) -> HostConfig {
    let mut owner = config.clone();
    owner.packages.clear();
    owner.sandbox = None;
    owner.program = None;
    owner
}

/// The sandbox's part of `config`: its `--package` files, which it may read, and nothing
/// of the owner's (no init file, no owner directory).
fn sandbox_config(config: &HostConfig) -> HostConfig {
    let mut sandboxed = config.clone();
    sandboxed.program = None;
    sandboxed.init_files.clear();
    sandboxed.owner_dir = None;
    sandboxed.owner_files.clear();
    sandboxed.owner_cache = None;
    if let Some(sb) = sandboxed.sandbox.as_mut() {
        add_package_reads(sb, &config.packages, home_dir().as_deref());
    }
    sandboxed
}

/// The directory a sandboxed runtime reads for `--package` file `package` (its own; the
/// package itself when it is a directory), or `None` when that directory is the owner's
/// home directory or above it: `edom --package ~/x.el` would open all of `~`, `~/.ssh`
/// among it, so it does not load (spec/security/broker.md#R85).
pub(crate) fn package_read_dir(
    package: &std::path::Path,
    home: Option<&std::path::Path>,
) -> Option<std::path::PathBuf> {
    let dir = if package.is_dir() {
        package.to_path_buf()
    } else {
        package.parent()?.to_path_buf()
    };
    match home {
        Some(home) if home.starts_with(&dir) => None,
        _ => Some(dir),
    }
}

/// The owner's home directory, as the sandbox's reads are checked against it.
pub(crate) fn home_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("HOME").map(std::path::PathBuf::from)
}

/// Let a sandboxed runtime read the directories of its own `--package` files, and of no
/// other runtime's (spec/security/broker.md#R85).
pub(crate) fn add_package_reads(
    sb: &mut crate::sandbox::Sandbox,
    packages: &[std::path::PathBuf],
    home: Option<&std::path::Path>,
) {
    for package in packages {
        if let Some(dir) = package_read_dir(package, home) {
            if !sb.read_dirs.iter().any(|d| dir.starts_with(d)) {
                sb.read_dirs.push(dir);
            }
        }
    }
}

/// The configuration every sandboxed runtime starts from: the sandbox's, with no
/// `--package` file of any runtime in it (spec/security/broker.md#R85).
fn template_config(config: &HostConfig) -> HostConfig {
    sandbox_config(&HostConfig {
        packages: Vec::new(),
        ..config.clone()
    })
}

/// Spawn the owner's runtime without waiting for it. No sandboxed runtime starts here:
/// which `--package` file holds powers, and so where it runs, is the editor's to say, and
/// they start once the owner's runtime is up ([`finish_runtimes`]); with none, none starts
/// (spec/security/broker.md#R62).
fn start_runtimes(config: &HostConfig) -> Result<Starting, HostError> {
    let root = config.root.clone();
    if config.sandbox.is_none() {
        return Ok(Starting {
            owner: LispHost::start(&owner_config(config))?,
            files: Vec::new(),
            root,
            sandbox_reads: Vec::new(),
            template: None,
            mail: None,
            refused: config
                .packages
                .iter()
                .map(|p| crate::host::package_name(&config.root, p))
                .collect(),
        });
    }
    let (owner_mail, sandbox_mail) = Mail::pair();
    let owner = LispHost::start_as(&owner_config(config), owner_mail.clone())?;
    // Nothing is kept for a runtime that is not there yet.
    sandbox_mail.leave();
    let template = template_config(config);
    Ok(Starting {
        owner,
        files: config.packages.clone(),
        root,
        sandbox_reads: config
            .sandbox
            .iter()
            .flat_map(|sb| sb.read_dirs.iter())
            .map(|d| d.canonicalize().unwrap_or_else(|_| d.clone()))
            .collect(),
        template: Some(template),
        mail: Some((owner_mail, sandbox_mail)),
        refused: Vec::new(),
    })
}

/// `load`'s files, as the owner trusted them, copied into `data/load-path/NAME`, a directory
/// the sandbox reads (its own): the load, naming that copy. Each file is checked against
/// its digest as it is copied; anything else in the copy's directory is removed first.
fn copy_for_sandbox(
    load: &edom_core::PackageLoad,
    data: &std::path::Path,
) -> Result<edom_core::PackageLoad, String> {
    copy_checked(load, &data.join("load-path").join(safe_name(&load.name)))
}

/// `load`'s files, as the owner trusted them, copied into `dest`, each checked against its
/// digest as it is copied, anything else there removed first: the load, naming that copy.
fn copy_checked(
    load: &edom_core::PackageLoad,
    dest: &std::path::Path,
) -> Result<edom_core::PackageLoad, String> {
    let dest = dest.to_path_buf();
    if dest.exists() {
        std::fs::remove_dir_all(&dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    }
    let from = std::path::Path::new(&load.dir);
    for (rel, sha) in &load.files {
        if rel
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
        {
            return Err(format!("{rel:?} is not a file name of the package"));
        }
        let bytes = std::fs::read(from.join(rel)).map_err(|e| format!("{rel}: {e}"))?;
        if edom_core::sha256_hex(&bytes) != *sha {
            return Err(format!("{rel} changed after you trusted it"));
        }
        let to = dest.join(rel);
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        std::fs::write(&to, &bytes).map_err(|e| format!("{}: {e}", to.display()))?;
    }
    std::fs::create_dir_all(&dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    Ok(edom_core::PackageLoad {
        dir: dest.to_string_lossy().into_owned(),
        ..load.clone()
    })
}

/// Where a load goes: the shared sandbox, the runtime of a package with powers, or the
/// owner's runtime (a library he approved).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Home {
    Owner,
    Shared,
    Alone(String),
}

/// The runtimes that hold package `name` (spec/security/principals.md#R73): its own, if
/// it holds powers; the shared sandbox, if it holds none and the owner declared it or
/// something there needs it; and, as their library, the runtime of every package with
/// powers that needs it, directly or through others. The first is where it is itself.
pub(crate) fn homes(editor: &Editor, name: &str, approved: bool) -> Vec<Home> {
    // A package in another language is its own program, in a runtime of its own: never the
    // owner's, never the shared sandbox, and no other package's library (model R89).
    if editor.package_runtime(name).is_some() {
        return vec![Home::Alone(name.to_owned())];
    }
    fn walk(editor: &Editor, name: &str, seen: &mut Vec<String>, out: &mut Vec<Home>) {
        if seen.iter().any(|s| s == name) {
            return;
        }
        seen.push(name.to_owned());
        // A program package that needs a Lisp package does not hold it as a library: it
        // reaches it through the core, by name.
        if seen.len() > 1 && editor.package_runtime(name).is_some() {
            return;
        }
        let (needed_by, owners) = editor.package_needed_by(name);
        let home = if editor.grants().holds_power(name) {
            Some(Home::Alone(name.to_owned()))
        } else if owners || needed_by.is_empty() {
            Some(Home::Shared)
        } else {
            None
        };
        if let Some(home) = home {
            if !out.contains(&home) {
                out.push(home);
            }
        }
        for dependent in needed_by {
            walk(editor, &dependent, seen, out);
        }
    }
    let mut out = Vec::new();
    walk(editor, name, &mut Vec::new(), &mut out);
    if approved {
        // A library the owner approved runs as him; a package with powers that needs it
        // has its copy, as its own code.
        out.retain(|home| matches!(home, Home::Alone(_)));
        out.insert(0, Home::Owner);
    }
    if out.is_empty() {
        out.push(Home::Shared);
    }
    // Where it is itself: its own runtime, else the shared sandbox, else the first that
    // needs it.
    if let Some(at) = out
        .iter()
        .position(|h| *h == Home::Alone(name.to_owned()))
        .or_else(|| out.iter().position(|h| *h == Home::Shared))
    {
        let first = out.remove(at);
        out.insert(0, first);
    }
    out
}

/// The runtimes started, for a session.
struct Runtimes {
    owner: LispHost,
    shared: Sandboxed,
    alone: Vec<Sandboxed>,
    next_slot: u32,
    sandbox_reads: Vec<std::path::PathBuf>,
    template: Option<HostConfig>,
    mail: Option<Mail>,
}

/// Wait for the owner's runtime to connect and load its init files, then place the
/// `--package` files: those whose package holds powers each in a runtime of its own, the
/// others in the shared sandbox (R73). Those runtimes are spawned now and finished later
/// (R62); one that cannot be spawned is said (R49).
fn finish_runtimes(starting: Starting, editor: &mut Editor) -> Result<Runtimes, HostError> {
    let Starting {
        owner,
        files,
        root,
        sandbox_reads,
        template,
        mail,
        refused,
    } = starting;
    let owner = owner.finish(editor)?;
    // Guarded code never runs in the owner's runtime (R70): with no sandbox it does not run.
    if !refused.is_empty() {
        editor.set_message(format!(
            "Guarded packages do not run: this run has no sandbox, and edom never runs them in \
             your own runtime ({} not loaded)",
            refused.join(", ")
        ));
    }
    let (Some(template), Some((owner_mail, sandbox_mail))) = (template, mail) else {
        return Ok(Runtimes {
            owner,
            shared: Sandboxed::off(),
            alone: Vec::new(),
            next_slot: 0,
            sandbox_reads,
            template: None,
            mail: None,
        });
    };
    // A file whose directory is the home directory or above does not load: the runtime
    // would read all of it (R85).
    let home = home_dir();
    let (files, unreadable): (Vec<_>, Vec<_>) = files
        .into_iter()
        .partition(|file| package_read_dir(file, home.as_deref()).is_some());
    if !unreadable.is_empty() {
        editor.set_message(format!(
            "{} not loaded: a sandboxed runtime reads a package's whole directory, and this \
             one is your home directory or above it; put the file in a directory of its own",
            unreadable
                .iter()
                .map(|f| crate::host::package_name(&root, f))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let (powered, shared_files): (Vec<_>, Vec<_>) = files.into_iter().partition(|file| {
        editor
            .grants()
            .holds_power(&crate::host::package_name(&root, file))
    });
    let mut shared_config = sandbox_config(&HostConfig {
        packages: shared_files.clone(),
        ..template.clone()
    });
    shared_config.init_files.clear();
    let shared_names: Vec<String> = shared_files
        .iter()
        .map(|f| crate::host::package_name(&root, f))
        .collect();
    for name in &shared_names {
        editor.grants().set_shared(name, true);
    }
    let mut shared = Sandboxed::idle(
        Role::Sandbox,
        None,
        sandbox_mail,
        shared_config,
        shared_names,
    );
    if shared.wanted() {
        shared.spawn(editor);
    }
    let mut runtimes = Runtimes {
        owner,
        shared,
        alone: Vec::new(),
        next_slot: 0,
        sandbox_reads,
        template: Some(template),
        mail: Some(owner_mail),
    };
    for file in powered {
        let name = crate::host::package_name(&root, &file);
        editor.grants().set_shared(&name, false);
        let Some(slot) = next_slot(&mut runtimes.next_slot) else {
            editor.set_message(format!(
                "{name} does not run: this session started too many runtimes; restart edom"
            ));
            continue;
        };
        let (Some(template), Some(mail)) = (&runtimes.template, &runtimes.mail) else {
            continue;
        };
        let config = alone_config(template, &name, vec![file]);
        runtimes.alone.push(Sandboxed::idle(
            Role::Powered(slot),
            Some(name.clone()),
            mail.side(Role::Powered(slot)),
            config,
            vec![name],
        ));
    }
    start_alone_within_cap(&mut runtimes.alone, editor);
    Ok(runtimes)
}

/// The next slot for a runtime of a package with powers, never given before in the session.
fn next_slot(next: &mut u32) -> Option<u32> {
    let slot = *next;
    if slot >= MAX_POWERED_SLOTS {
        return None;
    }
    *next += 1;
    Some(slot)
}

/// Start the runtimes of packages with powers that wait to, as far as
/// `sandbox-max-runtimes` allows; say once of each that waits why it waits (R74).
fn start_alone_within_cap(alone: &mut [Sandboxed], editor: &mut Editor) {
    let cap = editor.sandbox_max_runtimes();
    let mut live = alone.iter().filter(|a| a.live()).count();
    for runtime in alone.iter_mut() {
        if runtime.state != SandboxState::Idle || !runtime.wanted() {
            continue;
        }
        if live < cap {
            runtime.spawn(editor);
            if runtime.live() {
                live += 1;
            }
        } else if !runtime.said_waiting {
            runtime.said_waiting = true;
            editor.set_message(format!(
                "{} waits to load: {cap} packages with powers already run in runtimes of their \
                 own (sandbox-max-runtimes); it starts when one ends or the setting is raised",
                runtime.package.as_deref().unwrap_or("a package")
            ));
        }
    }
}

/// A session whose Lisp runtimes are starting ([`Session::start_lisp`]).
pub struct StartingSession {
    starting: Starting,
    budget: Duration,
}

impl StartingSession {
    /// Wait for the owner's runtime to connect and load its init files into `editor`,
    /// which the caller made with its packages (the composition root: the shell, a test,
    /// the bench), and make the session. What the init files do while they load (a theme
    /// of the owner's directory) sees that setup; once they have, `after-init-hook` runs.
    /// The sandboxed runtimes of `--package` files are waited for at the first key or
    /// pump, so not before the first frame (R62); [`Session::settle_sandbox`] waits for
    /// them at once.
    pub fn finish(self, mut editor: Editor) -> Result<Session, HostError> {
        let runtimes = finish_runtimes(self.starting, &mut editor)?;
        editor.run_after_init();
        let mut session = Session::headless_parts(editor, self.budget);
        session.install(runtimes);
        Ok(session)
    }
}

/// What `reload-init` calls to know how to start the runtime again: it finds and checks
/// the init files afresh, tells the editor what it found (messages, the digest), and
/// returns the configuration, or why there is none (decision 0035).
pub type Reconfigure = Box<dyn FnMut(&mut Editor) -> Result<HostConfig, String>>;

/// An editor together with its (optional) Lisp host: the unit the shell, the bench and the
/// integration tests drive.
pub struct Session {
    pub editor: Editor,
    host: Option<LispHost>,
    budget: Duration,
    /// Command names of the invocations running in the background, for messages.
    running: HashMap<InvokeId, String>,
    /// How `reload-init` starts the runtime again; `None` where nobody said.
    reconfigure: Option<Reconfigure>,
    /// The Lisp commands run for remote-control requests that went on in the background,
    /// by invoke id: the request each answers (decision 0070).
    remote: HashMap<InvokeId, u64>,
    /// The sandboxed runtime the guarded packages without powers share (SEC-0150). A dead
    /// one is kept, so that its commands fail as a dead runtime's do.
    shared: Sandboxed,
    /// The sandboxed runtimes of packages with powers, one each (R73), in the order they
    /// were asked for; a dead one is kept as the shared one is.
    alone: Vec<Sandboxed>,
    /// The next slot for such a runtime: never given twice in a session.
    next_slot: u32,
    /// The owner's side of the queues the runtimes share, when there are several.
    mail: Option<Mail>,
    /// The directories the sandbox reads packages from: a package `use-package` loads from
    /// one of them (the store's) is read where it is; one from elsewhere (`#:load-path`)
    /// is copied into its runtime's own directory first.
    sandbox_reads: Vec<std::path::PathBuf>,
    /// How to start a sandboxed runtime (R62).
    sandbox_template: Option<HostConfig>,
    /// The event loop's waker, given to a runtime that starts later.
    waker: Option<Waker>,
    /// Remote control's eval runtime, while it runs (spec/security/principals.md#R71).
    eval: Option<LispHost>,
    eval_state: EvalState,
    /// The `eval` requests that wait for that runtime to start.
    eval_waiting: Vec<RemoteWork>,
    /// Loads of packages that wait for the approvals file to be read (R72).
    loads_waiting_approvals: Vec<edom_core::PackageLoad>,
}

/// The connected host of runtime `role`, borrowed apart from the editor.
macro_rules! host_of {
    ($session:expr, $role:expr) => {{
        let role: Role = $role;
        match role {
            Role::Owner => $session.host.as_mut(),
            Role::Sandbox => $session.shared.host.as_mut(),
            Role::Eval => $session.eval.as_mut(),
            Role::Powered(_) => $session
                .alone
                .iter_mut()
                .find(|a| a.role == role)
                .and_then(|a| a.host.as_mut()),
        }
    }};
}

/// Every connected host of a session's runtimes, besides the editor, borrowed apart.
macro_rules! hosts {
    ($session:expr) => {
        $session
            .host
            .iter_mut()
            .chain($session.shared.host.iter_mut())
            .chain($session.eval.iter_mut())
            .chain($session.alone.iter_mut().filter_map(|a| a.host.as_mut()))
    };
}

impl Session {
    /// A session of `editor` with no Lisp runtime. Native commands work; Lisp commands
    /// fail. There are no init files, so `after-init-hook` runs at once.
    pub fn headless(mut editor: Editor) -> Session {
        editor.run_after_init();
        // The session types a playing keyboard macro's keys, Lisp commands and all.
        editor.set_kmacro_driver(true);
        Session::with_host_parts(editor, None, Duration::from_millis(4))
    }

    /// A session of `editor` with a freshly spawned Lisp runtime, once it has loaded the
    /// init files.
    /// The sandboxed runtimes of `--package` files are waited for too, before this returns.
    pub fn with_lisp(config: &HostConfig, editor: Editor) -> Result<Session, HostError> {
        let mut session = Session::start_lisp(config)?.finish(editor)?;
        session.settle_sandbox();
        Ok(session)
    }

    /// Spawn the Lisp runtime and return at once: [`StartingSession::finish`] waits for it
    /// and makes the session. What the caller does in between (making the renderer)
    /// overlaps the runtime's own startup (EN-0010).
    pub fn start_lisp(config: &HostConfig) -> Result<StartingSession, HostError> {
        Ok(StartingSession {
            starting: start_runtimes(config)?,
            budget: config.invoke_budget,
        })
    }

    /// A session of `editor` with no host yet (the runtimes' start fills it in).
    fn headless_parts(editor: Editor, budget: Duration) -> Session {
        let mut session = Session::with_host_parts(editor, None, budget);
        session.budget = budget;
        session
    }

    /// A session over an existing host (fake peers in tests).
    pub fn with_host(editor: Editor, host: LispHost, budget: Duration) -> Session {
        Session::with_host_parts(editor, Some(host), budget)
    }

    fn with_host_parts(mut editor: Editor, host: Option<LispHost>, budget: Duration) -> Session {
        editor.set_kmacro_driver(true);
        Session {
            editor,
            host,
            budget,
            running: HashMap::new(),
            reconfigure: None,
            remote: HashMap::new(),
            shared: Sandboxed::off(),
            alone: Vec::new(),
            next_slot: 0,
            mail: None,
            sandbox_reads: Vec::new(),
            sandbox_template: None,
            waker: None,
            eval: None,
            eval_state: EvalState::Off,
            eval_waiting: Vec::new(),
            loads_waiting_approvals: Vec::new(),
        }
    }

    /// A session over two hosts (fake peers in tests of the routing between runtimes):
    /// `owner` and `sandbox` made with [`LispHost::from_stream_as`] over the two sides of
    /// one [`crate::route::mail_pair`], of which `owner_mail` is the owner's.
    #[doc(hidden)]
    pub fn with_hosts(
        editor: Editor,
        owner: LispHost,
        sandbox: LispHost,
        owner_mail: crate::route::MailSide,
        budget: Duration,
    ) -> Session {
        let mut session = Session::with_host(editor, owner, budget);
        session.shared = Sandboxed::running(Role::Sandbox, None, sandbox);
        session.mail = Some(owner_mail.0);
        session
    }

    /// [`Session::with_hosts`] with runtimes of packages with powers besides, each made
    /// over a side of the same queues ([`crate::route::MailSide::side`]) naming its package
    /// first.
    #[doc(hidden)]
    pub fn with_alone_hosts(
        editor: Editor,
        owner: LispHost,
        sandbox: LispHost,
        alone: Vec<LispHost>,
        owner_mail: crate::route::MailSide,
        budget: Duration,
    ) -> Session {
        let mut session = Session::with_hosts(editor, owner, sandbox, owner_mail, budget);
        for host in alone {
            let role = host.role();
            if let Role::Powered(slot) = role {
                session.next_slot = session.next_slot.max(slot + 1);
            }
            let package = host.alone().map(str::to_owned);
            session.alone.push(Sandboxed::running(role, package, host));
        }
        session
    }

    /// Take the runtimes just started (R62).
    fn install(&mut self, runtimes: Runtimes) {
        self.host = Some(runtimes.owner);
        self.shared = runtimes.shared;
        self.alone = runtimes.alone;
        self.next_slot = self.next_slot.max(runtimes.next_slot);
        self.sandbox_reads = runtimes.sandbox_reads;
        self.sandbox_template = runtimes.template;
        // Remote control's eval may start, sandboxed, where the guarded packages' runtime
        // may (R71).
        self.eval_state = match &self.sandbox_template {
            Some(_) => EvalState::Idle,
            None => EvalState::Off,
        };
        self.editor
            .set_remote_eval_runtime(self.sandbox_template.is_some());
        self.mail = runtimes.mail;
        self.route_package_loads();
    }

    /// Give the event loop's waker to every runtime, those that start later included.
    pub fn set_lisp_waker(&mut self, waker: Waker) {
        for host in hosts!(self) {
            host.set_waker(waker.clone());
        }
        self.waker = Some(waker);
    }

    /// Wait for the sandboxed runtimes spawned with `--package` files, and take them into
    /// the session: at the first key or pump (after the first frame, R62), or at once when
    /// a caller asks. A failed start is said, and its packages do not load (R49).
    pub fn settle_sandbox(&mut self) {
        let waker = self.waker.as_ref();
        self.shared.settle(&mut self.editor, waker);
        for runtime in &mut self.alone {
            runtime.settle(&mut self.editor, waker);
        }
    }

    /// Take the sandboxed runtimes that started on a thread of their own, once ready.
    fn poll_sandbox(&mut self) {
        let waker = self.waker.as_ref();
        self.shared.poll(&mut self.editor, waker);
        for runtime in &mut self.alone {
            runtime.poll(&mut self.editor, waker);
        }
    }

    /// The shared sandboxed runtime of guarded packages, if the session has one (SEC-0150).
    pub fn sandbox_host(&mut self) -> Option<&mut LispHost> {
        self.shared.host.as_mut()
    }

    /// The shared sandboxed runtime, to look at.
    pub fn sandbox_host_ref(&self) -> Option<&LispHost> {
        self.shared.host.as_ref()
    }

    /// How the shared sandbox of guarded packages is.
    pub fn sandbox_state(&self) -> &SandboxState {
        &self.shared.state
    }

    /// The runtime of package `package`, which holds powers, if one was asked for (R73).
    pub fn alone_host_ref(&self, package: &str) -> Option<&LispHost> {
        self.alone
            .iter()
            .find(|a| a.package.as_deref() == Some(package))
            .and_then(|a| a.host.as_ref())
    }

    /// The runtimes of packages with powers: each package and how its runtime is (R73).
    pub fn alone_runtimes(&self) -> Vec<(String, SandboxState)> {
        self.alone
            .iter()
            .map(|a| (a.package.clone().unwrap_or_default(), a.state.clone()))
            .collect()
    }

    /// The runtime that runs `command` (with `args`): the one that defined it.
    fn role_for(&self, command: &str, args: &[edom_core::Value]) -> Role {
        match &self.mail {
            None => Role::Owner,
            Some(mail) => mail.runtime_of(&self.editor, command, args),
        }
    }

    /// The runtime of package `package`, which holds powers: the one asked for already, or
    /// a new one, idle until it is started (R73).
    fn alone_for(&mut self, package: &str) -> Option<usize> {
        if let Some(at) = self
            .alone
            .iter()
            .position(|a| a.package.as_deref() == Some(package))
        {
            return Some(at);
        }
        let (Some(template), Some(mail)) = (self.sandbox_template.as_ref(), self.mail.as_ref())
        else {
            return None;
        };
        let Some(slot) = next_slot(&mut self.next_slot) else {
            self.editor.set_message(format!(
                "{package} does not run: this session started too many runtimes; restart edom"
            ));
            return None;
        };
        let config = alone_config(template, package, Vec::new());
        let role = Role::Powered(slot);
        self.alone.push(Sandboxed::idle(
            role,
            Some(package.to_owned()),
            mail.side(role),
            config,
            Vec::new(),
        ));
        Some(self.alone.len() - 1)
    }

    /// The data directory of the runtime a load goes to, where a `#:load-path` package's
    /// files are copied.
    fn data_dir_of(&self, home: &Home) -> Option<std::path::PathBuf> {
        let config = match home {
            Home::Owner => return None,
            Home::Shared => self.sandbox_template.as_ref(),
            Home::Alone(package) => self
                .alone
                .iter()
                .find(|a| a.package.as_deref() == Some(package.as_str()))
                .and_then(|a| a.config.as_ref()),
        };
        config
            .and_then(|c| c.sandbox.as_ref())
            .map(|sb| sb.data_dir.clone())
    }

    /// Hand the loads of packages `use-package` fetched to the runtimes that hold them
    /// (SEC-0150, R73): a library the owner approved to his runtime; a package with
    /// powers to a runtime of its own, started for it; the others to the shared sandbox;
    /// and the packages a package with powers needs to its runtime too, as its libraries.
    /// A runtime that is not running answers that they do not load (R49). With one
    /// runtime, its host takes them itself.
    fn route_package_loads(&mut self) {
        if self.mail.is_none() {
            return;
        }
        let mut taken = std::mem::take(&mut self.loads_waiting_approvals);
        taken.extend(self.editor.take_package_loads());
        // Whether a package's content is approved to run as the owner is in the approvals
        // file: until it is read, the loads wait (R72).
        if !self.editor.library_approvals_read() {
            self.loads_waiting_approvals = taken;
            return;
        }
        let mut owners: Vec<PackageLoad> = Vec::new();
        let mut shared: Vec<Load> = Vec::new();
        let mut alone: Vec<(String, Load)> = Vec::new();
        for load in taken {
            // A package in another language: its program, in a runtime of its own, started
            // for it from a checked copy of its files (decision 0193).
            if load.runtime.is_some() {
                self.editor.grants().set_shared(&load.name, false);
                match self.program_runtime_for(&load) {
                    Ok(copied) => alone.push((load.name.clone(), (copied, false))),
                    Err(why) => self.editor.package_loaded(
                        &load.name,
                        Err(WireError::new(
                            "load-failed",
                            format!("{} does not run: {why}", load.name),
                        )),
                    ),
                }
                continue;
            }
            // A package whose content the owner approved loads in his runtime, as his code;
            // every other in a sandboxed runtime, never in his (principals R70).
            let hash = edom_core::package::store::content_of_files(load.files.clone()).hash;
            let approved = self.editor.library_approved(&hash);
            let homes = homes(&self.editor, &load.name, approved);
            for (at, home) in homes.into_iter().enumerate() {
                let copy = at > 0;
                match &home {
                    Home::Owner => owners.push(load.clone()),
                    Home::Shared | Home::Alone(_) => {
                        if !copy {
                            self.editor
                                .grants()
                                .set_shared(&load.name, home == Home::Shared);
                        }
                        if let Home::Alone(package) = &home {
                            if self.alone_for(package).is_none() {
                                if !copy {
                                    self.editor.package_loaded(
                                        &load.name,
                                        Err(WireError::new(
                                            "load-failed",
                                            format!("{package} has no runtime to run in"),
                                        )),
                                    );
                                }
                                continue;
                            }
                        }
                        // A `#:load-path` package's directory is not one a sandboxed runtime
                        // reads: its files, as the owner trusted them, are copied into that
                        // runtime's own directory first.
                        let Some(load) = self.readable_load(&load, &home, copy) else {
                            continue;
                        };
                        match home {
                            Home::Shared => shared.push((load, copy)),
                            Home::Alone(package) => alone.push((package, (load, copy))),
                            Home::Owner => {}
                        }
                    }
                }
            }
        }
        if !owners.is_empty() {
            if let Some(host) = self.host.as_mut() {
                host.load_packages(&mut self.editor, owners);
            }
        }
        if self.shared.load(&mut self.editor, shared) {
            self.shared.spawn(&mut self.editor);
        }
        for (package, load) in alone {
            if let Some(at) = self.alone_for(&package) {
                self.alone[at].load(&mut self.editor, vec![load]);
            }
        }
        start_alone_within_cap(&mut self.alone, &mut self.editor);
    }

    /// Make the runtime of package `load`, whose manifest names a program (decision 0193):
    /// its files, as the owner trusted them, copied and checked into a directory beside its
    /// data directory that only the core writes, and a runtime that starts that copy of the
    /// program under its profile when there is room (principals R74). The load, naming the
    /// copy. A runtime of it started already in this session is not started again but by
    /// `restart-lisp` (broker R65).
    fn program_runtime_for(&mut self, load: &PackageLoad) -> Result<PackageLoad, String> {
        let Some(runtime) = load.runtime.clone() else {
            return Err("its manifest names no program".to_owned());
        };
        let name = load.name.as_str();
        if let Some(at) = self
            .alone
            .iter()
            .position(|a| a.package.as_deref() == Some(name))
        {
            if self.alone[at].state != SandboxState::Idle || self.alone[at].host.is_some() {
                return Err(
                    "its runtime was started already; restart-lisp starts it again".to_owned(),
                );
            }
            self.alone.remove(at);
        }
        let (Some(template), Some(mail)) = (self.sandbox_template.as_ref(), self.mail.as_ref())
        else {
            return Err(
                "this run has no sandbox, and a package's program runs only in one".to_owned(),
            );
        };
        if let Some(why) = sandbox_unavailable() {
            return Err(why);
        }
        if !load.files.iter().any(|(path, _)| *path == runtime.program) {
            return Err(format!(
                "its program {} is not one of its files",
                runtime.program
            ));
        }
        let mut config = alone_config(template, name, Vec::new());
        let Some(sb) = config.sandbox.as_mut() else {
            return Err("this run has no sandbox".to_owned());
        };
        let mut code_name = sb.data_dir.as_os_str().to_owned();
        code_name.push("-code");
        let code_dir = std::path::PathBuf::from(code_name);
        let copied = copy_checked(load, &code_dir)?;
        let program = code_dir.join(&runtime.program);
        for (rel, _) in &load.files {
            let mode = if *rel == runtime.program {
                0o500
            } else {
                0o400
            };
            let file = code_dir.join(rel);
            std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(mode))
                .map_err(|e| format!("{}: {e}", file.display()))?;
        }
        // Its interpreter as the copy names it: the bytes the owner trusted.
        let mut head = Vec::new();
        std::io::Read::read_to_end(
            &mut std::io::Read::take(
                std::fs::File::open(&program).map_err(|e| format!("{}: {e}", program.display()))?,
                512,
            ),
            &mut head,
        )
        .map_err(|e| format!("{}: {e}", program.display()))?;
        let interpreter =
            edom_core::package::store::shebang_interpreter(&head)?.map(std::path::PathBuf::from);
        // Only the copy is checked: an interpreter among the package's own files, where they
        // lie, would run bytes nobody checked.
        if let Some(interpreter) = &interpreter {
            let real = interpreter
                .canonicalize()
                .unwrap_or_else(|_| interpreter.clone());
            let dir = std::path::Path::new(&load.dir);
            let dir = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
            if real.starts_with(&dir) || real.starts_with(&code_dir) {
                return Err(format!(
                    "its #! line names {}, a file of its own: name that program as its \
                     runtime instead",
                    interpreter.display()
                ));
            }
        }
        // It reads its own files and nothing of the store's or another package's.
        sb.read_dirs = vec![code_dir.clone()];
        config.startup_timeout = config.startup_timeout.min(crate::child::PROGRAM_STARTUP);
        config.program = Some(crate::sandbox::ProgramLaunch {
            program,
            interpreter,
            args: runtime.args.clone(),
            code_dir,
        });
        let Some(slot) = next_slot(&mut self.next_slot) else {
            return Err("this session started too many runtimes; restart edom".to_owned());
        };
        let role = Role::Powered(slot);
        self.alone.push(Sandboxed::idle(
            role,
            Some(name.to_owned()),
            mail.side(role),
            config,
            Vec::new(),
        ));
        Ok(copied)
    }

    /// `load` as the runtime `home` reads it: as it is from the store's directories, else
    /// copied into that runtime's own directory; `None` (and its failure said, unless it is
    /// a copy) when it cannot be.
    fn readable_load(
        &mut self,
        load: &PackageLoad,
        home: &Home,
        copy: bool,
    ) -> Option<PackageLoad> {
        let dir = std::path::Path::new(&load.dir);
        let dir = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
        if self.sandbox_reads.iter().any(|read| dir.starts_with(read)) {
            return Some(load.clone());
        }
        match self
            .data_dir_of(home)
            .map(|data| copy_for_sandbox(load, &data))
        {
            Some(Ok(copied)) => Some(copied),
            Some(Err(why)) => {
                if !copy {
                    self.editor.package_loaded(
                        &load.name,
                        Err(WireError::new(
                            "load-failed",
                            format!("{} cannot be given to the sandbox: {why}", load.name),
                        )),
                    );
                }
                None
            }
            None => Some(load.clone()),
        }
    }

    /// Send each runtime the `run-command`s of another's commands that named one of its
    /// own (SEC-0150), and answer those whose command ended.
    fn serve_forwards(&mut self) {
        let Some(mail) = self.mail.clone() else {
            return;
        };
        for forward in mail.take_forwards() {
            let editor = &mut self.editor;
            match host_of!(self, forward.to) {
                Some(host) => host.invoke_forwarded(editor, forward),
                None => mail.forward_done(
                    forward.from,
                    forward.request,
                    Err(WireError::new(
                        crate::LISP_DEAD,
                        "the runtime that defined the command is not running",
                    )),
                    forward.buffer,
                    forward.function,
                ),
            }
        }
        let editor = &mut self.editor;
        for host in hosts!(self) {
            host.answer_forwarded(editor);
        }
        // The packages the sandboxed runtimes loaded: their `#:config` is in the owner's
        // runtime. It is said loaded once the config has run, as with one runtime.
        for name in mail.take_sandbox_loaded() {
            let sent = self
                .host
                .as_mut()
                .is_some_and(|owner| owner.run_config(name.clone()));
            if !sent {
                self.editor.package_loaded(&name, Ok(()));
            }
        }
    }

    /// A sandboxed runtime has just been found dead: say so once, and route nothing more
    /// to it (R65). The owner's runtime goes on; nothing restarts it but `restart-lisp` and
    /// `reload-init`. A runtime of a package with powers that ends leaves room for one
    /// that waits (R74).
    fn notice_sandbox_end(&mut self) {
        let mail = self.mail.clone();
        self.shared.notice_end(&mut self.editor, mail.as_ref());
        let mut ended = false;
        for runtime in &mut self.alone {
            ended |= runtime.notice_end(&mut self.editor, mail.as_ref());
        }
        if ended {
            start_alone_within_cap(&mut self.alone, &mut self.editor);
        }
    }

    /// A runtime that has ended leaves nothing running in the others in its name: what it
    /// asked them to run is cancelled there (spec/security/broker.md#R72).
    fn cancel_orphaned_forwards(&mut self) {
        let dead: Vec<Role> = {
            let mut dead = Vec::new();
            if self.host.as_ref().is_some_and(|h| !h.is_alive()) {
                dead.push(Role::Owner);
            }
            if self.shared.host.as_ref().is_some_and(|h| !h.is_alive()) {
                dead.push(Role::Sandbox);
            }
            if self.eval.as_ref().is_some_and(|h| !h.is_alive()) {
                dead.push(Role::Eval);
            }
            for runtime in &self.alone {
                if runtime.host.as_ref().is_some_and(|h| !h.is_alive()) {
                    dead.push(runtime.role);
                }
            }
            dead
        };
        if dead.is_empty() {
            return;
        }
        for host in hosts!(self) {
            if host.is_alive() {
                for role in &dead {
                    host.cancel_forwards(*role);
                }
            }
        }
    }

    /// Drop every runtime (killing them and the programs they ran) before new ones start.
    fn drop_runtimes(&mut self) {
        // A keyboard macro waiting for one of their commands would wait for ever
        // (spec/input/kmacro.md#R130).
        self.editor.kmacro_lisp_gone();
        // Nor may `.` match a new runtime's invoke ids, which begin again
        // (spec/input/evil.md#R142).
        self.editor.evil_lisp_gone();
        let editor = &mut self.editor;
        for host in hosts!(self) {
            host.kill_processes(editor);
        }
        self.eval = None;
        self.eval_state = EvalState::Off;
        self.fail_eval_waiting("the Lisp runtimes were restarted");
        self.host = None;
        // A start under way is dropped: its process is killed with it.
        self.shared = Sandboxed::off();
        self.alone.clear();
        self.mail = None;
        self.sandbox_reads.clear();
        self.sandbox_template = None;
    }

    /// Say how `reload-init` finds the init files again ([`Reconfigure`]).
    pub fn set_reconfigure(&mut self, reconfigure: Reconfigure) {
        self.reconfigure = Some(reconfigure);
    }

    /// Load the init files again, as `reload-init` asks (decision 0035): find and check
    /// them, forget what the old runtime defined and bound (the keymaps go back to edom's
    /// own), and start a fresh runtime that loads them. On error edom keeps running
    /// without Lisp, with its own keys, and *Messages* says why. Returns how long it took.
    pub fn reload_init(&mut self) -> Result<Duration, String> {
        let started = std::time::Instant::now();
        let Some(reconfigure) = self.reconfigure.as_mut() else {
            let why = "reload-init: this session has no init files to load".to_owned();
            self.editor.set_message(why.clone());
            return Err(why);
        };
        let config = reconfigure(&mut self.editor);
        // Whatever comes next, nothing the old runtimes defined or bound stays.
        self.drop_runtimes();
        self.running.clear();
        self.forget_remote();
        self.editor.forget_lisp();
        let config = match config {
            Ok(config) => config,
            Err(why) => {
                self.editor.init_settings_loaded();
                self.editor.set_message(why.clone());
                return Err(why);
            }
        };
        match self.spawn_lisp(&config) {
            Ok(()) => {
                let took = started.elapsed();
                self.editor.set_message(format!(
                    "Init files loaded again in {} ms",
                    took.as_millis()
                ));
                Ok(took)
            }
            Err(error) => {
                // No init file set anything: what the old ones set goes back.
                self.editor.init_settings_loaded();
                let why = format!("reload-init: {error}; running without Lisp");
                self.editor.set_message(why.clone());
                Err(why)
            }
        }
    }

    /// Run `reload-init` if a command asked for it.
    fn reload_if_asked(&mut self) {
        if self.editor.take_reload_init() {
            let _ = self.reload_init();
        }
    }

    /// Send the runtime the events queued since the last key or command: hooks fired by
    /// calls into the editor from Rust (a file visited, a buffer killed), and process
    /// events. Keys and commands do this themselves.
    pub fn send_events(&mut self) {
        self.run_mode_bodies();
        self.send_runtime_events();
    }

    /// Each runtime's hooks' runs and processes' events, then the loads and `run-command`s
    /// that go from one runtime to the other.
    fn send_runtime_events(&mut self) {
        self.poll_sandbox();
        let editor = &mut self.editor;
        for host in hosts!(self) {
            host.send_hooks(editor);
            host.send_process_events(editor);
        }
        self.route_package_loads();
        self.serve_forwards();
    }

    pub fn host(&mut self) -> Option<&mut LispHost> {
        self.host.as_mut()
    }

    /// The Lisp host, to look at.
    pub fn host_ref(&self) -> Option<&LispHost> {
        self.host.as_ref()
    }

    /// Whether a Lisp runtime is attached and its connection is open.
    pub fn lisp_alive(&self) -> bool {
        self.host.as_ref().is_some_and(LispHost::is_alive)
    }

    /// Replace the runtime (dead or not) with a freshly spawned one. The editor keeps its
    /// buffers and undo history; as `reload-init` does, it forgets what the old runtime
    /// defined and bound (the keymaps go back to edom's own), and the new runtime's init
    /// files define their commands again (decision E11). Background invocations of the old
    /// runtime are abandoned.
    ///
    /// On error the session is left without a runtime, and the settings the old init files
    /// set go back to their defaults.
    pub fn restart_lisp(&mut self, config: &HostConfig) -> Result<(), HostError> {
        // Drop the old hosts first: this kills their children, and the programs they ran,
        // before the new ones start.
        self.drop_runtimes();
        self.running.clear();
        self.forget_remote();
        self.editor.forget_lisp();
        let spawned = self.spawn_lisp(config);
        if spawned.is_err() {
            self.editor.init_settings_loaded();
        }
        spawned
    }

    /// Spawn and hand-shake a runtime for a session that has none.
    fn spawn_lisp(&mut self, config: &HostConfig) -> Result<(), HostError> {
        let starting = start_runtimes(config)?;
        let runtimes = finish_runtimes(starting, &mut self.editor)?;
        self.install(runtimes);
        self.budget = config.invoke_budget;
        // As at the start (`with_lisp`): the `--package` files are in the sandbox, whose
        // registrations are there when the runtimes are back.
        self.settle_sandbox();
        Ok(())
    }

    /// Feed one key chord. Lisp commands are dispatched to the host within the invoke budget.
    /// A keyboard macro the key starts plays after it, a slice at a time
    /// ([`Session::play_macro`]).
    pub fn key(&mut self, chord: KeyChord) -> SessionOutcome {
        let outcome = self.key_once(chord, KeyFrom::FrontEnd(None));
        self.play_macro();
        outcome
    }

    /// [`Session::key`] for a key the front end read at `at`: its proof keeps that time,
    /// by which a question it might answer is timed (spec/security/principals.md#R89).
    pub fn key_at(&mut self, chord: KeyChord, at: std::time::Instant) -> SessionOutcome {
        let outcome = self.key_once(chord, KeyFrom::FrontEnd(Some(at)));
        self.play_macro();
        outcome
    }

    /// Feed one key chord of `principal`'s, not the front end's: one remote control's
    /// `keys` feeds, one read again (spec/security/grants-trust.md#R48).
    pub fn key_as(&mut self, principal: Principal, chord: KeyChord) -> SessionOutcome {
        let outcome = self.key_once(chord, KeyFrom::As(principal));
        self.play_macro();
        outcome
    }

    /// Type the keys of the keyboard macro that plays, for a slice of time, and then the
    /// keys the owner typed while it played (spec/input/kmacro.md#R20, R45). A Lisp
    /// command a key runs goes to the runtime as for a typed key; one that goes on in the
    /// background makes the playback wait for it ([`Session::pump`]).
    pub fn play_macro(&mut self) {
        while let Some((chord, principal, from_macro)) = self.editor.kmacro_next_key_of() {
            let outcome = self.key_once(chord, KeyFrom::As(principal));
            if !from_macro {
                continue;
            }
            let fed = match outcome {
                SessionOutcome::Core(outcome) => KmacroFed::of_core(&outcome),
                SessionOutcome::Lisp { outcome, .. } => match outcome {
                    InvokeOutcome::Done | InvokeOutcome::Prompting(_) => KmacroFed::Done,
                    InvokeOutcome::Failed(error) => KmacroFed::Failed(error),
                    InvokeOutcome::Background(id) => KmacroFed::Waiting(id),
                },
            };
            self.editor.kmacro_after_key(fed);
        }
        self.editor.kmacro_settle();
    }

    fn key_once(&mut self, chord: KeyChord, from: KeyFrom) -> SessionOutcome {
        self.settle_sandbox();
        // The key's command, the Lisp command it invokes and those whose prompt it answered
        // are its direct effect: a prompt they open takes the keys typed next. Hooks, mode
        // bodies and the rest are not (spec/input/minibuffer.md#R76).
        // A key remote control's `keys` typed is not the owner's (remote-control R123):
        // a connection it makes is a background one and a prompt it opens is another's.
        let owners = match &from {
            KeyFrom::FrontEnd(_) => true,
            KeyFrom::As(principal) => principal.is_owner(),
        };
        let was = self.editor.set_owner_key_effect(owners);
        let outcome = self.dispatch(chord, from);
        self.reload_if_asked();
        // `keyboard-quit` asks commands that overran their budget to stop, in each runtime.
        if self.editor.take_cancel() {
            for host in hosts!(self) {
                if host.role() != Role::Eval {
                    host.cancel_background();
                }
            }
        }
        self.resume_prompted();
        self.editor.set_owner_key_effect(was);
        self.after_command();
        outcome
    }

    /// After a key or a command: the Lisp commands whose prompt it answered go on (decision
    /// 0075), the mode bodies no command ran run (decision 0078), and the runtime hears the
    /// hooks and the processes' output.
    fn after_command(&mut self) {
        self.resume_prompted();
        self.run_mode_bodies();
        self.send_runtime_events();
    }

    /// Reply to the prompts the owner answered and wait for the commands that asked, as
    /// for a command a key runs.
    fn resume_prompted(&mut self) {
        let mut resumed = Vec::new();
        let editor = &mut self.editor;
        for host in hosts!(self) {
            if host.role() != Role::Eval {
                resumed.extend(host.resume(editor));
            }
        }
        for (id, outcome) in resumed {
            let command = self
                .running
                .get(&id)
                .cloned()
                .unwrap_or_else(|| "a Lisp command".to_owned());
            match outcome {
                InvokeOutcome::Done => {
                    self.running.remove(&id);
                }
                InvokeOutcome::Failed(error) => {
                    self.running.remove(&id);
                    self.editor.set_message(failure_message(&error));
                }
                InvokeOutcome::Background(_) => {
                    self.editor.set_message(still_running(&command));
                }
                InvokeOutcome::Prompting(_) => {}
            }
        }
    }

    /// Run `run-mode-body` for the buffers given a Lisp mode outside a command.
    fn run_mode_bodies(&mut self) {
        for (args, request) in self.editor.take_mode_bodies() {
            // For whoever gave the buffer its mode, in the chain it acted in, as the rest
            // of its work (R49.4, R76, R88).
            let outcome = self
                .editor
                .with_chain(request.principal, request.chain, |ed| {
                    ed.run_command_with_args(edom_core::major_mode::RUN_MODE_BODY, None, args)
                });
            self.finish(outcome);
        }
    }

    /// Ask the Lisp runtime to stop the commands running in the background. Each answers
    /// through [`Session::pump`] with the error kind `cancelled` unless it finished first.
    /// Returns how many were asked.
    pub fn cancel_background(&mut self) -> usize {
        hosts!(self)
            .filter(|host| host.role() != Role::Eval)
            .map(LispHost::cancel_background)
            .sum()
    }

    /// Run a command by name, as `M-x` would. A Lisp command is dispatched to the host
    /// within the invoke budget, like one run from a key.
    pub fn run_command(&mut self, name: &str, prefix_arg: Option<i64>) -> SessionOutcome {
        self.settle_sandbox();
        let outcome = self.editor.run_command(name, prefix_arg);
        let outcome = self.finish(outcome);
        self.reload_if_asked();
        self.after_command();
        self.play_macro();
        outcome
    }

    /// [`Session::run_command`] with arguments, as `run-command` gives them.
    pub fn run_command_with_args(
        &mut self,
        name: &str,
        args: Vec<edom_core::Value>,
    ) -> SessionOutcome {
        self.settle_sandbox();
        let outcome = self.editor.run_command_with_args(name, None, args);
        let outcome = self.finish(outcome);
        self.reload_if_asked();
        self.after_command();
        self.play_macro();
        outcome
    }

    fn dispatch(&mut self, chord: KeyChord, from: KeyFrom) -> SessionOutcome {
        // A Lisp command the key runs carries the key's principal to the host
        // (`RemoteInvocation::principal`, R76).
        let outcome = match from {
            KeyFrom::FrontEnd(None) => self.editor.handle_key(chord),
            KeyFrom::FrontEnd(Some(at)) => self.editor.handle_key_read_at(chord, at),
            KeyFrom::As(principal) => self.editor.handle_key_as(principal, chord),
        };
        self.finish(outcome)
    }

    /// Hand a command the core could not run itself to the Lisp host.
    fn finish(&mut self, outcome: KeyOutcome) -> SessionOutcome {
        match outcome {
            KeyOutcome::Remote(invocation)
                if !invocation.advice.is_empty()
                    && !self.lisp_alive()
                    && self.editor.command_kind(&invocation.command)
                        == Some(HandlerKind::Native) =>
            {
                // No Lisp to run the advice in: the native command runs as it is defined.
                let outcome = self.editor.run_command_unadvised(
                    &invocation.command,
                    invocation.prefix_arg,
                    invocation.args,
                );
                SessionOutcome::Core(outcome)
            }
            KeyOutcome::Remote(invocation) => {
                let command = invocation.command.clone();
                // The runtime that defined the command runs it (SEC-0150).
                let role = self.role_for(&invocation.command, &invocation.args);
                let host = host_of!(self, role);
                let outcome = match host {
                    Some(host) => host.invoke(&mut self.editor, invocation, self.budget),
                    None => InvokeOutcome::Failed(WireError::new(
                        NO_LISP,
                        format!("{command} needs the Lisp runtime, which is not running"),
                    )),
                };
                match &outcome {
                    InvokeOutcome::Done => {}
                    InvokeOutcome::Failed(error) => self.editor.set_message(failure_message(error)),
                    InvokeOutcome::Background(id) => {
                        self.running.insert(*id, command.clone());
                        self.editor.set_message(still_running(&command));
                    }
                    // It waits for the owner's answer; the prompt says what it asks.
                    InvokeOutcome::Prompting(id) => {
                        self.running.insert(*id, command.clone());
                    }
                }
                SessionOutcome::Lisp { command, outcome }
            }
            other => SessionOutcome::Core(other),
        }
    }

    /// Serve pending Lisp messages without blocking. Call between frames. Returns the
    /// background invocations that completed; a failed one also sets the editor message.
    pub fn pump(&mut self) -> Vec<(InvokeId, Result<(), WireError>)> {
        self.settle_sandbox();
        self.poll_sandbox();
        // Pages and stylesheets that fetch threads have finished with.
        self.editor.poll_background();
        // The Lisp's timers that are due run as hooks' runs do (decision 0139).
        self.editor.run_due_timers(std::time::Instant::now());
        self.reload_if_asked();
        self.serve_remote_control();
        self.run_mode_bodies();
        if self.host.is_none() {
            self.play_macro();
            return Vec::new();
        }
        let mut completed = Vec::new();
        let editor = &mut self.editor;
        // One slice for both runtimes, the sandbox's share at most half of it
        // (spec/lisp/runtime.md#R105).
        let started = std::time::Instant::now();
        let slice = self
            .host
            .as_ref()
            .map_or(Duration::ZERO, LispHost::pump_slice);
        if let Some(host) = self.host.as_mut() {
            completed.extend(host.pump_within(editor, slice));
        }
        // Every sandboxed runtime has a share of what is left, at most half the slice.
        for host in self
            .shared
            .host
            .iter_mut()
            .chain(self.eval.iter_mut())
            .chain(self.alone.iter_mut().filter_map(|a| a.host.as_mut()))
        {
            let share = (slice / 2).min(slice.saturating_sub(started.elapsed()));
            completed.extend(host.pump_within(editor, share));
        }
        self.poll_eval();
        self.notice_sandbox_end();
        self.cancel_orphaned_forwards();
        self.route_package_loads();
        // `sandbox-max-runtimes` may have been raised: what waits for room may start.
        start_alone_within_cap(&mut self.alone, &mut self.editor);
        self.serve_forwards();
        self.run_lazy_calls();
        let mut answered = false;
        for (id, result) in &completed {
            if let Some(serial) = self.remote.remove(id) {
                let ran = match result {
                    Ok(()) => RemoteRan::Done,
                    Err(error) => RemoteRan::Failed(error.clone()),
                };
                self.editor.remote_control_ran(serial, ran);
                answered = true;
                continue;
            }
            let command = self.running.remove(id);
            let command = command.as_deref().unwrap_or("a Lisp command");
            match result {
                Err(error) if error.kind == edom_core::QUIT => self.editor.set_message("Quit"),
                Err(error) => self
                    .editor
                    .set_message(format!("{command} failed in the background: {error}")),
                // Replace the "still running" notice unless something newer is showing.
                Ok(()) if self.editor.message() == Some(still_running(command).as_str()) => {
                    self.editor.set_message(format!("{command} finished"));
                }
                Ok(()) => {}
            }
        }
        if answered {
            self.serve_remote_control();
        }
        // A keyboard macro that waited for one of them goes on; one between slices too.
        for (id, result) in &completed {
            self.editor.kmacro_lisp_done(*id, result.clone());
        }
        self.play_macro();
        completed
    }

    /// Run the commands that waited for their package to load (use-package's
    /// `#:commands`, decision 0065), and those a `#:hook` pair runs (decision 0081), as
    /// `M-x` would.
    fn run_lazy_calls(&mut self) {
        for call in self.editor.take_lazy_calls() {
            // For the principal that ran its stub, as far as the Lisp command it hands on
            // (spec/security/principals.md#R49): never as the owner.
            let principal = call.principal.clone();
            let was = self.editor.set_acting_principal(principal);
            let outcome = self.editor.run_lazy_call(call);
            self.finish(outcome);
            self.editor.set_acting_principal(was);
        }
        // Keys that waited for a package's keymap (`#:bind-keymap`, decision 0100): the
        // owner's, read again, which end no remote-control hold (R114).
        for (chord, principal) in self.editor.take_replay_keys() {
            let was = self.editor.set_running_deferred(true);
            self.key_as(principal, chord);
            self.editor.set_running_deferred(was);
        }
    }

    /// The Lisp commands of remote-control requests are gone with their runtime.
    fn forget_remote(&mut self) {
        for (_, serial) in std::mem::take(&mut self.remote) {
            self.editor.remote_control_ran(
                serial,
                RemoteRan::Failed(WireError::new(
                    crate::LISP_DEAD,
                    "the Lisp runtime was restarted",
                )),
            );
        }
    }

    /// Do what remote-control clients asked (decision 0070): the core answers queries and
    /// asks the owner; the session runs the commands and keys, a Lisp command through the
    /// host, as `M-x` and a typed key would.
    pub fn serve_remote_control(&mut self) {
        while let Some(work) = self.editor.remote_control_next() {
            // Remote control's `eval` runs in a runtime of its own, started for it (R71).
            let work = match work {
                RemoteWork::Command { ref name, .. }
                    if name == edom_core::remote_control::REMOTE_EVAL =>
                {
                    match self.eval_ready(work) {
                        Some(work) => work,
                        None => continue,
                    }
                }
                work => work,
            };
            self.run_remote_work(work);
        }
    }

    /// Run one piece of remote control's work.
    fn run_remote_work(&mut self, work: RemoteWork) {
        match work {
            RemoteWork::Command {
                serial,
                name,
                args,
                prefix,
            } => {
                // Remote control serving this request, carried with its work (R81, D12).
                let before = self.editor.remote_control_serve(serial);
                let outcome = self.editor.run_command_with_args(&name, prefix, args);
                let outcome = self.finish(outcome);
                self.editor.remote_control_serve_end(before);
                self.reload_if_asked();
                self.after_command();
                let ran = match outcome {
                    SessionOutcome::Core(KeyOutcome::Failed { error, .. })
                    | SessionOutcome::Lisp {
                        outcome: InvokeOutcome::Failed(error),
                        ..
                    } => RemoteRan::Failed(error),
                    SessionOutcome::Lisp {
                        outcome: InvokeOutcome::Background(id),
                        ..
                    } => {
                        // Not one of the owner's: its "still running" is not said.
                        self.running.remove(&id);
                        self.remote.insert(id, serial);
                        RemoteRan::Background
                    }
                    _ => RemoteRan::Done,
                };
                self.editor.remote_control_ran(serial, ran);
            }
            RemoteWork::Key { serial, chord } => {
                let before = self.editor.remote_control_serve(serial);
                let principal = self.editor.principal().clone();
                let outcome = self.key_as(principal, chord);
                self.editor.remote_control_serve_end(before);
                let result = match outcome {
                    SessionOutcome::Core(KeyOutcome::Failed { error, .. })
                    | SessionOutcome::Lisp {
                        outcome: InvokeOutcome::Failed(error),
                        ..
                    } => Err(error),
                    _ => Ok(()),
                };
                self.editor.remote_control_key_fed(serial, result);
            }
            RemoteWork::Cancel { serial } => {
                let id = self
                    .remote
                    .iter()
                    .find(|(_, s)| **s == serial)
                    .map(|(id, _)| *id);
                if let Some(id) = id {
                    self.remote.remove(&id);
                    // Invoke ids at each base and above are that runtime's (R64).
                    if let Some(host) = host_of!(self, Role::of_id(id)) {
                        host.cancel(id);
                    }
                }
            }
        }
    }

    /// Remote control's eval runtime, if one runs (spec/security/principals.md#R71).
    pub fn eval_host_ref(&self) -> Option<&LispHost> {
        self.eval.as_ref()
    }

    /// `work`, an `eval`, if its runtime is ready to run it now; else it waits for the
    /// runtime, which is started for it, or is refused when there can be none.
    fn eval_ready(&mut self, work: RemoteWork) -> Option<RemoteWork> {
        let defined = self.eval.as_ref().is_some_and(LispHost::is_alive)
            && self
                .editor
                .command(edom_core::remote_control::REMOTE_EVAL)
                .is_some();
        match &self.eval_state {
            EvalState::Running if defined => Some(work),
            EvalState::Running | EvalState::Starting(_) => {
                self.eval_waiting.push(work);
                None
            }
            EvalState::Idle => {
                self.eval_waiting.push(work);
                self.start_eval();
                None
            }
            EvalState::Off => {
                self.refuse_eval(work, "this run has no sandbox to run it in");
                None
            }
            EvalState::Failed(why) => {
                let why = why.clone();
                self.refuse_eval(work, &why);
                None
            }
        }
    }

    fn refuse_eval(&mut self, work: RemoteWork, why: &str) {
        if let RemoteWork::Command { serial, .. } = work {
            self.editor.remote_control_ran(
                serial,
                RemoteRan::Failed(WireError::new(
                    NO_LISP,
                    format!("eval runs in a sandboxed runtime of its own, which cannot run: {why}"),
                )),
            );
        }
    }

    fn fail_eval_waiting(&mut self, why: &str) {
        for work in std::mem::take(&mut self.eval_waiting) {
            self.refuse_eval(work, why);
        }
    }

    /// Spawn remote control's eval runtime: sandboxed as the guarded packages' runtime is,
    /// loading nothing but its own module, connected on a thread of its own (R71).
    fn start_eval(&mut self) {
        let (Some(template), Some(mail)) = (self.sandbox_template.clone(), self.mail.clone())
        else {
            self.eval_state = EvalState::Failed("this run has no sandbox".to_owned());
            self.fail_eval_waiting("this run has no sandbox");
            return;
        };
        if let Some(why) = sandbox_unavailable() {
            self.eval_state = EvalState::Failed(why.clone());
            self.fail_eval_waiting(&why);
            return;
        }
        let mail = mail.side(Role::Eval);
        mail.join();
        let mut config = template;
        config.packages.clear();
        config.init_files.clear();
        // A directory of its own beside the sandbox's, and nothing of the store to read.
        if let Some(sb) = config.sandbox.as_mut() {
            let name = sb
                .data_dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "sandbox".to_owned());
            sb.data_dir = sb.data_dir.with_file_name(format!("{name}-remote-eval"));
            sb.temp_dir = sb.data_dir.join("tmp");
            sb.read_dirs.clear();
        }
        match LispHost::start_as(&config, mail.clone()) {
            Err(error) => {
                mail.leave();
                let why = error.to_string();
                self.eval_state = EvalState::Failed(why.clone());
                self.fail_eval_waiting(&why);
            }
            Ok(starting) => {
                let (send, ready) = mpsc::channel();
                let spawned = std::thread::Builder::new()
                    .name("edom-eval-start".to_owned())
                    .spawn(move || {
                        let _ = send.send(starting.finish_bare());
                    });
                match spawned {
                    Ok(_) => self.eval_state = EvalState::Starting(ready),
                    Err(error) => {
                        mail.leave();
                        let why = error.to_string();
                        self.eval_state = EvalState::Failed(why.clone());
                        self.fail_eval_waiting(&why);
                    }
                }
            }
        }
    }

    /// Take the eval runtime once it has started, run the `eval`s that waited once it has
    /// defined its command, and notice its end.
    fn poll_eval(&mut self) {
        if let EvalState::Starting(ready) = &self.eval_state {
            let got = match ready.try_recv() {
                Ok(got) => Some(got),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some(Err(HostError::Handshake(
                    "the eval runtime's start ended without a word".to_owned(),
                ))),
            };
            match got {
                None => {}
                Some(Ok(mut host)) => {
                    if let Some(waker) = &self.waker {
                        host.set_waker(waker.clone());
                    }
                    self.eval = Some(host);
                    self.eval_state = EvalState::Running;
                }
                Some(Err(error)) => {
                    if let Some(mail) = &self.mail {
                        mail.leave_role(Role::Eval);
                    }
                    let why = error.to_string();
                    self.eval_state = EvalState::Failed(why.clone());
                    self.fail_eval_waiting(&why);
                }
            }
        }
        if matches!(self.eval_state, EvalState::Running)
            && !self.eval.as_ref().is_some_and(LispHost::is_alive)
        {
            let why = self
                .eval
                .as_ref()
                .and_then(LispHost::death_reason)
                .unwrap_or("its connection closed")
                .to_owned();
            if let Some(mail) = &self.mail {
                mail.leave_role(Role::Eval);
            }
            self.eval_state = EvalState::Failed(why.clone());
            self.fail_eval_waiting(&why);
            return;
        }
        let defined = self
            .editor
            .command(edom_core::remote_control::REMOTE_EVAL)
            .is_some();
        if matches!(self.eval_state, EvalState::Running) && defined && !self.eval_waiting.is_empty()
        {
            for work in std::mem::take(&mut self.eval_waiting) {
                self.run_remote_work(work);
            }
        }
    }

    /// The commands running in the background, by invoke id.
    pub fn background_commands(&self) -> Vec<(InvokeId, String)> {
        let mut commands: Vec<_> = self
            .running
            .iter()
            .map(|(id, command)| (*id, command.clone()))
            .collect();
        commands.sort();
        commands
    }
}

/// What the echo area says of a command that failed: Emacs's "Quit" for one the owner quit
/// at its prompt.
fn failure_message(error: &WireError) -> String {
    match error.kind == edom_core::QUIT {
        true => "Quit".to_owned(),
        false => error.to_string(),
    }
}

fn still_running(command: &str) -> String {
    format!("{command} is still running in the background")
}

/// Result of [`Session::key`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionOutcome {
    /// Handled entirely by the core.
    Core(KeyOutcome),
    /// Dispatched to the Lisp runtime.
    Lisp {
        command: String,
        outcome: InvokeOutcome,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::route::SANDBOX_ID_BASE;

    /// A package without powers shares the sandbox; granted one while it runs there, it
    /// holds none there and is said to move, and its next load is in a runtime of its own
    /// (principals R73). An approved library runs as the owner.
    // spec: security/principals#R73
    /// A sandboxed runtime reads its own `--package` files, not the directories they lie
    /// in, and no other runtime's: `--package ~/x.el` opens neither `~` to the shared
    /// sandbox nor to the runtime of a package with powers (spec/security/broker.md#R85,
    /// D41).
    // spec: security/broker#R85
    #[test]
    fn a_runtime_reads_only_its_own_package_files() {
        let home = std::path::PathBuf::from("/Users/someone");
        let shared_file = home.join("a/x.el");
        let powered_file = home.join("b/y.el");
        let in_home = home.join("z.el");
        let config = HostConfig {
            packages: vec![shared_file.clone(), powered_file.clone(), in_home.clone()],
            sandbox: Some(crate::sandbox::Sandbox::new("/tmp/edom-sandbox-test")),
            ..HostConfig::new("/edom")
        };
        let reads = |c: &HostConfig| c.sandbox.as_ref().unwrap().read_dirs.clone();
        // No runtime's reads are every runtime's.
        let template = template_config(&config);
        assert!(reads(&template).is_empty(), "{:?}", reads(&template));
        let mut shared = template.clone();
        add_package_reads(
            shared.sandbox.as_mut().unwrap(),
            std::slice::from_ref(&shared_file),
            Some(&home),
        );
        assert_eq!(reads(&shared), vec![home.join("a")]);
        let alone = alone_config(&template, "y.el", vec![powered_file.clone()]);
        assert!(
            !reads(&alone).contains(&home.join("a")),
            "{:?}",
            reads(&alone)
        );
        // A file in the home directory opens none of it.
        assert_eq!(package_read_dir(&in_home, Some(&home)), None);
        assert_eq!(
            package_read_dir(&home.join("z"), Some(&home.join("z/w"))),
            None
        );
        assert_eq!(
            package_read_dir(&shared_file, Some(&home)),
            Some(home.join("a"))
        );
    }

    #[test]
    fn a_package_granted_a_power_loads_alone_next_time() {
        let mut editor = Editor::new();
        assert_eq!(homes(&editor, "p", false), vec![Home::Shared]);
        editor.grants().set_shared("p", true);
        let git = edom_core::Grant::new("p", edom_core::GrantKind::Process, "git");
        editor.grant(git.clone(), true);
        assert!(!editor.grants().allows(&git));
        assert!(
            editor
                .message()
                .is_some_and(|m| m.contains("moves to a sandboxed runtime of its own")),
            "{:?}",
            editor.message()
        );
        assert_eq!(homes(&editor, "p", false), vec![Home::Alone("p".into())]);
        editor.grants().set_shared("p", false);
        assert!(editor.grants().allows(&git));
        assert_eq!(homes(&editor, "q", true), vec![Home::Owner]);
    }

    #[test]
    fn headless_session_types_through_the_core() {
        let mut session = Session::headless(Editor::new());
        for c in "ok".chars() {
            session.key(KeyChord::char(c));
        }
        assert_eq!(session.editor.text(), "ok");
    }

    /// The session's one slice bounds both runtimes' serving: the sandbox gets no slice of
    /// its own (spec/lisp/runtime.md#R105).
    // spec: lisp/runtime#R105
    #[test]
    fn one_pump_slice_bounds_both_runtimes() {
        use crate::testing::pair;
        use edom_protocol::{LispToCore, Query};
        let (owner_end, _owner_peer) = pair().unwrap();
        let (sandbox_end, mut sandbox_peer) = pair().unwrap();
        let (owner_mail, sandbox_mail) = Mail::pair();
        let mut owner = LispHost::over(owner_end, None, owner_mail.clone()).unwrap();
        let sandbox = LispHost::over(sandbox_end, None, sandbox_mail).unwrap();
        // No time at all to serve in.
        owner.set_pump_slice(Duration::ZERO);
        let mut session = Session::with_hosts(
            Editor::new(),
            owner,
            sandbox,
            crate::route::MailSide(owner_mail),
            Duration::from_millis(4),
        );
        for id in 1..=20 {
            sandbox_peer
                .send(&LispToCore::Query {
                    package: None,
                    id: SANDBOX_ID_BASE + id,
                    buffer: 1,
                    query: Query::Point,
                    invoke: None,
                })
                .unwrap();
        }
        std::thread::sleep(Duration::from_millis(200));
        session.pump();
        let served = session.sandbox_host_ref().unwrap().requests_served();
        assert_eq!(
            served, 0,
            "the sandbox served {served} requests in its own slice"
        );
    }
}
