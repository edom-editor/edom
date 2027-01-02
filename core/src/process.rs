//! Child processes: the one place the core starts a program from.
//!
//! This is the sibling of [`crate::fs`] and [`crate::net`]. Everything the core runs goes
//! through [`ProcessAccess::spawn`], which asks [`ProcessAccess::check`] first: the code hold, the
//! trust of a directory whose code it runs, the principal's grant (a core feature's own
//! programs, a Lisp package's granted ones, [`crate::grants`]), the principal it acts for,
//! and the host's policy (spec/security/broker.md R11). A child reads and writes files on
//! its own: what it touches does not pass [`crate::fs`], so the grant to run it is the
//! only gate.
//!
//! Three ways to run a program, all through the one check:
//!
//! - [`ProcessRunner::spawn`]: read what it prints, nothing written to it (the pickers);
//! - [`ProcessRunner::spawn_pty`]: on a pseudo-terminal (the terminals);
//! - [`ProcessRunner::spawn_piped`]: standard input, output and error each a pipe, for
//!   long-running children that are written to and read from: language servers, and the
//!   processes Lisp packages start ([`crate::Editor::start_process`],
//!   `docs/design/decisions/process.md`).
//!
//! Every start names a [`Principal`], who asks, and is put to the [`ProcessPolicy`] the
//! host installed ([`crate::Editor::set_process_policy`]) as a request for effect class
//! `external`. Without a policy everything is allowed. Before the policy, a command that
//! runs code from a directory ([`ProcessCommand::runs_code_from`]: a language server, direnv,
//! jj and git, Agda, helia) is refused unless the owner has trusted that directory
//! ([`crate::trust`]).
//!
//! A command whose directory is a remote name (`/ssh:me@devbox:/home/me/repo`, as text)
//! runs on that host, through the exec service of its connection
//! ([`crate::remote`], spec/platform/remote-files.md#R87), after the same check; nothing
//! runs here for it, whatever runner is set (R12, R163).
//!
//! When a package gives project environments ([`ProjectEnv`]: the envrc package, from
//! direnv, decision 0039), every child is started in the environment of its directory. Children
//! without a pty are started in a session of their own, with no controlling terminal, so
//! that a passphrase prompt (ssh, git) fails at once instead of waiting on the terminal edom
//! was started from (`docs/design/decisions/process.md`, PROC-0005 and PROC-0006).
//!
//! Reading a child's output blocks, so it is done on a worker thread, never on the thread
//! that owns the editor. Starting and killing are system calls that return at once.
//! [`RealProcesses`] is `std::process`; [`MemProcesses`] plays scripted programs for tests
//! and can make them slow or leave them running.

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use edom_protocol::Effect;

mod bounded;
pub use bounded::{read_bounded, Fired, Run, RunOutput, Watchdog, DEFAULT_RUN_LIMIT};

/// What to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessCommand {
    /// The program: a name looked up on `PATH`, or a path.
    pub program: String,
    pub args: Vec<String>,
    /// The working directory; the editor's when `None`. A remote directory's canonical
    /// name (`/ssh:me@devbox:/home/me/repo`) makes the program run on that host
    /// (spec/platform/remote-files.md#R87).
    pub dir: Option<PathBuf>,
    /// Variables set in the program's environment, on top of the editor's.
    pub env: Vec<(String, String)>,
    /// Variables of the editor's environment the program does not get.
    pub unset: Vec<String>,
    /// Run it on a pseudo-terminal of this size ([`ProcessAccess::spawn_pty`]).
    pub pty: Option<TerminalSize>,
    /// The program runs code from this directory (a build script, an `.envrc`, a repository's
    /// configuration): it is started only if the owner has trusted the directory
    /// ([`crate::trust`]), and refused otherwise.
    pub code_from: Option<PathBuf>,
    /// Start it at once, with the project environment computed before if any, where it would
    /// wait for one still being computed ([`ProcessAccess::spawn_as`]).
    pub no_env_wait: bool,
}

impl ProcessCommand {
    pub fn new(program: impl Into<String>) -> ProcessCommand {
        ProcessCommand {
            program: program.into(),
            args: Vec::new(),
            dir: None,
            env: Vec::new(),
            unset: Vec::new(),
            pty: None,
            code_from: None,
            no_env_wait: false,
        }
    }

    /// Do not wait for the project environment: for a program that needs nothing of it, as a
    /// git that only reads.
    pub fn without_env_wait(mut self) -> ProcessCommand {
        self.no_env_wait = true;
        self
    }

    /// Say that the program runs code from `dir`: refused unless `dir` is trusted.
    pub fn runs_code_from(mut self, dir: impl Into<PathBuf>) -> ProcessCommand {
        self.code_from = Some(dir.into());
        self
    }

    pub fn arg(mut self, arg: impl Into<String>) -> ProcessCommand {
        self.args.push(arg.into());
        self
    }

    pub fn args<S: Into<String>>(mut self, args: impl IntoIterator<Item = S>) -> ProcessCommand {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    pub fn dir(mut self, dir: impl Into<PathBuf>) -> ProcessCommand {
        self.dir = Some(dir.into());
        self
    }

    /// Set `name` to `value` in the program's environment.
    pub fn env(mut self, name: impl Into<String>, value: impl Into<String>) -> ProcessCommand {
        self.env.push((name.into(), value.into()));
        self
    }

    /// Leave `name` out of the program's environment.
    pub fn env_remove(mut self, name: impl Into<String>) -> ProcessCommand {
        self.unset.push(name.into());
        self
    }

    /// Run the program on a pseudo-terminal of `cols` by `rows` cells.
    pub fn on_pty(mut self, cols: u16, rows: u16) -> ProcessCommand {
        self.pty = Some(TerminalSize { cols, rows });
        self
    }
}

/// The size of a pseudo-terminal in cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalSize {
    pub cols: u16,
    pub rows: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessErrorKind {
    /// There is no such program.
    NotFound,
    /// The capability check, or the system, refused to run it.
    Denied,
    /// The principal has no grant to run it ([`crate::grants`]): the owner may be asked.
    NotGranted,
    /// Anything else.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessError {
    pub kind: ProcessErrorKind,
    pub message: String,
}

impl ProcessError {
    pub fn new(kind: ProcessErrorKind, message: impl Into<String>) -> ProcessError {
        ProcessError {
            kind,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for ProcessError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ProcessError {}

/// How a child ended.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Exit {
    /// The exit status; `None` when a signal ended it, as [`ProcessHandle::kill`] does.
    pub code: Option<i32>,
    /// The start of what it wrote to standard error (at most [`STDERR_LIMIT`] bytes).
    pub stderr: String,
}

/// This much of a child's standard error is kept; the rest is read and dropped.
pub const STDERR_LIMIT: usize = 64 * 1024;

/// The side of a running child that can be shared between threads.
pub trait ProcessHandle: Send + Sync {
    /// Stop the child. Returns at once; killing a child that has ended does nothing. Its
    /// output then ends.
    fn kill(&self);

    /// Ask the child to end, as a terminal's `kill` would, and kill it if it has not
    /// ended within a grace: a git so stopped removes its `index.lock`
    /// (spec/packages/model.md#R86). Returns at once. A child that cannot be asked is
    /// killed, as [`ProcessHandle::kill`] does.
    fn end(&self) {
        self.kill();
    }

    /// Wait until the child has ended. Blocks: call it off the editor's thread, after its
    /// output has been read to the end.
    fn wait(&self) -> Exit;
}

/// A started child.
pub struct Child {
    /// What it prints to standard output. Reading blocks until there is something, and
    /// returns 0 when the child has closed its output or was killed.
    pub output: Box<dyn Read + Send>,
    pub handle: Arc<dyn ProcessHandle>,
}

/// What starts programs. Called from worker threads and from the editor's thread; `spawn`
/// must not wait for the child.
pub trait ProcessRunner: Send + Sync {
    fn spawn(&self, command: &ProcessCommand) -> Result<Child, ProcessError>;

    /// Start `command` on a pseudo-terminal of the size it names (an 80 by 24 one if it
    /// names none): its standard streams are the terminal, and it leads a session whose
    /// controlling terminal that is. A runner without terminals refuses.
    fn spawn_pty(&self, command: &ProcessCommand) -> Result<PtyChild, ProcessError> {
        Err(ProcessError::new(
            ProcessErrorKind::Failed,
            format!("Cannot run {} on a terminal here", command.program),
        ))
    }

    /// Start `command` with its standard input, output and error each a pipe. A runner
    /// without them refuses.
    fn spawn_piped(&self, command: &ProcessCommand) -> Result<PipedChild, ProcessError> {
        Err(ProcessError::new(
            ProcessErrorKind::Failed,
            format!("Cannot run {} with pipes here", command.program),
        ))
    }

    /// Whether `command`'s program would be found if it were started now, without starting
    /// it: on its `PATH` (absolute entries only, as `spawn` looks), or at the path it names
    /// (a relative one in the command's directory). `None` when the runner cannot tell. Nothing is run, so asking needs no grant; a
    /// feature uses it to say nothing about a program that is not there (LSP-0012).
    fn installed(&self, command: &ProcessCommand) -> Option<bool> {
        let _ = command;
        None
    }
}

/// A signal for what runs on a terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessSignal {
    Interrupt,
    Terminate,
    Hangup,
    Kill,
}

/// The side of a program on a terminal that can be shared between threads.
pub trait PtyHandle: ProcessHandle {
    /// Tell the program its terminal is now `cols` by `rows` (`SIGWINCH`).
    fn resize(&self, cols: u16, rows: u16) -> Result<(), ProcessError>;

    /// Send `signal` to the terminal's foreground process group.
    fn signal(&self, signal: ProcessSignal) -> Result<(), ProcessError>;

    /// The names of the program in the terminal's foreground (what the shell runs now, or
    /// the shell): the kernel's name for it and its executable's file name, which differ
    /// for a link. Empty when it cannot be told.
    fn foreground(&self) -> Vec<String> {
        Vec::new()
    }

    /// Whether the program reads a secret now: the terminal's echo off with canonical
    /// input on, as a password read sets it (spec/platform/terminals.md#R171). `None` when
    /// that cannot be told. A system call: for a session's own threads, not the editor's.
    fn reads_secret(&self) -> Option<bool> {
        None
    }
}

/// A program started on a pseudo-terminal.
pub struct PtyChild {
    /// What it writes to the terminal. Reading blocks until there is something, and
    /// returns 0 (or fails) when the program and everything it started have closed it.
    pub output: Box<dyn Read + Send>,
    /// Its input: keys, pasted text, the terminal's answers. Writing can block when the
    /// program does not read: write from a thread of its own.
    pub input: Box<dyn Write + Send>,
    pub handle: Arc<dyn PtyHandle>,
}

/// A program started with all three standard streams as pipes
/// ([`ProcessRunner::spawn_piped`]).
pub struct PipedChild {
    /// Its standard input. Writing can block when the program does not read: write from a
    /// thread of its own. Dropping it closes the program's input.
    pub stdin: Box<dyn Write + Send>,
    /// Its standard output. Reading blocks until there is something, and returns 0 when
    /// the program has closed it or was killed.
    pub stdout: Box<dyn Read + Send>,
    /// Its standard error, read the same way. [`Exit::stderr`] is empty for such a child.
    pub stderr: Box<dyn Read + Send>,
    pub handle: Arc<dyn ProcessHandle>,
}

/// Who asks to run a program: what the capability checks are told (docs/architecture.md's invariant
/// "One capability system", [`crate::grants`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Principal {
    /// The core, for one of its own features (`"pickers"`, `"terminal"`, `"lsp"`): it may
    /// run only the programs on that feature's list ([`crate::grants`]).
    Core(&'static str),
    /// A Lisp package ([`crate::grants::UNKNOWN_PACKAGE`] when the runtime did not say
    /// which), for the command that asked, or outside any command (an init file, a process
    /// callback) when `command` is `None`. It may run only what the owner granted it.
    Lisp {
        package: String,
        command: Option<String>,
    },
    /// The owner's own Lisp code (his runtime's connection, spec/security/principals.md
    /// P1), for `command` if one runs: it holds every program, as he does, and is held
    /// only to the trust check (principals D42, R83). Only the Lisp host names it, from
    /// a request [`crate::principal::Editor::decide`] found to be the owner's.
    Owner { command: Option<String> },
}

impl Principal {
    /// A Lisp package's principal, for `command` if one runs.
    pub fn lisp(package: impl Into<String>, command: Option<String>) -> Principal {
        Principal::Lisp {
            package: package.into(),
            command,
        }
    }
}

impl std::fmt::Display for Principal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Principal::Core(what) => write!(f, "the core ({what})"),
            Principal::Lisp {
                package,
                command: Some(command),
            } => write!(f, "Lisp command {command} of package {package}"),
            Principal::Lisp {
                package,
                command: None,
            } => write!(f, "Lisp package {package}"),
            Principal::Owner {
                command: Some(command),
            } => write!(f, "your command {command}"),
            Principal::Owner { command: None } => write!(f, "your Lisp code"),
        }
    }
}

/// What the capability check decides on.
#[derive(Debug, Clone, Copy)]
pub struct ProcessRequest<'a> {
    pub command: &'a ProcessCommand,
    pub principal: &'a Principal,
    /// Always [`Effect::External`]: a child acts outside the tree.
    pub effect: Effect,
}

/// The capability check for running programs: answers each [`ProcessRequest`] with `Ok`
/// or a refusal ([`ProcessErrorKind::Denied`]). Called on the thread that starts the
/// program, which may be a worker thread; it must not block.
pub type ProcessPolicy = Arc<dyn Fn(&ProcessRequest<'_>) -> Result<(), ProcessError> + Send + Sync>;

/// What a project environment says to change: each variable set to a value, or unset
/// (`None`).
pub type EnvChanges = Vec<(String, Option<String>)>;

/// The longest a program read off the editor's thread waits for its project's environment.
pub const PROJECT_ENV_WAIT: Duration = Duration::from_secs(60);

/// The state of a project's environment, for a mode line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectEnvStatus {
    /// It is being computed.
    Loading,
    /// Programs started there get it.
    Active,
    /// Computing it failed, with what was said: an error in the `.envrc`, a missing program.
    Failed(String),
    /// It is refused until it is allowed (`envrc-allow`): it is new or changed since it was
    /// allowed, or the owner denied it (`envrc-deny`, `denied`).
    Blocked { denied: bool },
    /// It is in a directory the owner has not trusted: nothing is run.
    Untrusted,
}

/// Project environments, given by a package (envrc, decision 0039): the process choke
/// point asks it for the environment of a child's directory.
pub trait ProjectEnv: Send + Sync {
    /// The environment of the project of `dir`, computing it (through `access`) if it is
    /// not known or out of date. With `wait`, waits that long at most; without, returns
    /// what was computed before, if anything.
    fn env_for(
        &self,
        dir: &Path,
        wait: Option<Duration>,
        access: &ProcessAccess,
    ) -> Option<Arc<EnvChanges>>;
    /// What the mode line says about `dir`. Starts nothing.
    fn status(&self, dir: &Path) -> Option<ProjectEnvStatus>;
    /// Whether the environment of `dir` is being computed.
    fn loading(&self, dir: &Path) -> bool;
}

/// `command` with `changes` applied under what the command sets and unsets itself.
pub fn apply_env(command: &ProcessCommand, changes: &EnvChanges) -> ProcessCommand {
    let own = |name: &str| {
        command.env.iter().any(|(set, _)| set == name) || command.unset.iter().any(|u| u == name)
    };
    let mut out = command.clone();
    out.env.clear();
    out.unset.clear();
    for (name, value) in changes.iter().filter(|(name, _)| !own(name)) {
        match value {
            Some(value) => out.env.push((name.clone(), value.clone())),
            None => out.unset.push(name.clone()),
        }
    }
    out.env.extend(command.env.iter().cloned());
    out.unset.extend(command.unset.iter().cloned());
    out
}

/// The core's way to start a program. Every child the core runs is started here, after
/// [`ProcessAccess::check`], in the environment of its project when a package gives one
/// ([`ProjectEnv`]). Packages get a copy to start their programs as their principal.
#[derive(Clone)]
pub struct ProcessAccess {
    runner: Arc<dyn ProcessRunner>,
    /// What runs a command whose directory is on a host (the remote files' exec service).
    remote: Option<Arc<dyn ProcessRunner>>,
    policy: Option<ProcessPolicy>,
    envs: Option<Arc<dyn ProjectEnv>>,
    /// The directories the owner trusts: a command that runs code from another is refused.
    trust: crate::trust::Trust,
    /// What each principal may run ([`crate::grants`]).
    grants: crate::grants::Grants,
    /// The principal other than the owner whose command runs now ([`ProcessAccess::set_on_behalf`]).
    on_behalf: Option<String>,
    /// The other principals of the chain it runs in, each of which must be allowed the
    /// program too ([`ProcessAccess::set_chain`], spec/security/principals.md#R62).
    chain: Vec<String>,
    /// Remote control opened a file and the owner has not acted since: a command that runs
    /// a project's code is refused, shared by every copy (SEC-0104).
    code_held: Arc<AtomicBool>,
}

impl ProcessAccess {
    /// Whether `command`'s program is there to start, without starting it
    /// ([`ProcessRunner::installed`]), on the `PATH` the command names or the editor's own;
    /// a project's environment (direnv) is not consulted. `None` when the runner cannot
    /// tell.
    pub fn installed(&self, command: &ProcessCommand) -> Option<bool> {
        match self.runner_for(command) {
            Ok(runner) => runner.installed(command),
            Err(_) => Some(false),
        }
    }

    /// Emacs's `exec-path`: the directories a program is looked for in, in order
    /// (spec/platform/processes.md R87). With `dir`, the absolute entries of the `PATH` a
    /// program started there now gets: its project's (direnv's, as [`ProjectEnv`] computed
    /// it before; nothing waits) when that sets `PATH`, else the editor's. Without, the
    /// editor's alone. Then [`INSTALL_DIRS`], which an application opened from the Finder
    /// lacks on its `PATH`. A directory on a host has none here.
    pub fn exec_path(&self, dir: Option<&Path>) -> Vec<PathBuf> {
        if dir.is_some_and(crate::remote::path_looks_remote) {
            return Vec::new();
        }
        let editor = || std::env::var_os("PATH");
        let path = match (dir, &self.envs) {
            (Some(dir), Some(envs)) => match envs.env_for(dir, None, &self.bare()) {
                Some(changes) => match changes.iter().rev().find(|(name, _)| name == "PATH") {
                    Some((_, value)) => value.as_ref().map(std::ffi::OsString::from),
                    None => editor(),
                },
                None => editor(),
            },
            _ => editor(),
        };
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let user = std::env::var("USER").ok();
        exec_path_from(path.as_deref(), home.as_deref(), user.as_deref())
    }

    /// Emacs's `executable-find`: the first executable regular file named `program` in
    /// [`ProcessAccess::exec_path`] of `dir`, as an absolute path. `program` is a name, not
    /// a path: one with a `/` (or empty, `.`, `..`) finds nothing. Nothing is run and no
    /// check applies: finding a program is not running it, which still goes through
    /// [`ProcessAccess::check`] and the principal's `process` power (R87).
    pub fn executable_find(&self, program: &str, dir: Option<&Path>) -> Option<PathBuf> {
        if !is_program_name(program) {
            return None;
        }
        self.exec_path(dir)
            .into_iter()
            .map(|d| d.join(program))
            .find(|p| is_executable_file(p))
    }

    /// The runner `command` starts with: the remote one for a directory on a host, which
    /// is refused when there is none; the local one otherwise.
    fn runner_for(
        &self,
        command: &ProcessCommand,
    ) -> Result<&Arc<dyn ProcessRunner>, ProcessError> {
        if !crate::remote::exec::is_remote(command) {
            return Ok(&self.runner);
        }
        self.remote.as_ref().ok_or_else(|| {
            ProcessError::new(
                ProcessErrorKind::Denied,
                format!(
                    "{} would run on another machine, and programs on hosts cannot run here",
                    command.program
                ),
            )
        })
    }

    /// Run commands whose directory is on a host through `runner` (the remote files').
    pub(crate) fn set_remote_runner(&mut self, runner: Option<Arc<dyn ProcessRunner>>) {
        self.remote = runner;
    }

    pub(crate) fn new(runner: Arc<dyn ProcessRunner>) -> ProcessAccess {
        ProcessAccess {
            runner,
            remote: None,
            policy: None,
            envs: None,
            trust: crate::trust::Trust::default(),
            grants: crate::grants::Grants::default(),
            on_behalf: None,
            chain: Vec::new(),
            code_held: Arc::new(AtomicBool::new(false)),
        }
    }

    /// The same check and environments in front of another runner.
    pub(crate) fn with_runner(&self, runner: Arc<dyn ProcessRunner>) -> ProcessAccess {
        ProcessAccess {
            runner,
            remote: self.remote.clone(),
            policy: self.policy.clone(),
            envs: self.envs.clone(),
            trust: self.trust.clone(),
            grants: self.grants.clone(),
            on_behalf: self.on_behalf.clone(),
            chain: self.chain.clone(),
            code_held: self.code_held.clone(),
        }
    }

    /// Say that what starts programs from now on does so for `principal` (a guarded
    /// package, remote control; `None`: the owner), and return whom it was for before.
    /// While it is set, every program, whichever feature starts it (the terminal's shell,
    /// `:!`, a build), needs that principal's process grant too (SEC-0091); copies made
    /// meanwhile (a worker's) keep it.
    pub(crate) fn set_on_behalf(&mut self, principal: Option<String>) -> Option<String> {
        std::mem::replace(&mut self.on_behalf, principal)
    }

    /// Say which other principals the chain that starts programs from now on runs in
    /// (spec/security/principals.md#R62), and return the ones before: each must be allowed
    /// every program too, as the one [`ProcessAccess::set_on_behalf`] names.
    pub(crate) fn set_chain(&mut self, chain: Vec<String>) -> Vec<String> {
        std::mem::replace(&mut self.chain, chain)
    }

    /// Hold, or no longer hold, every command that runs a project's code
    /// ([`ProcessCommand::runs_code_from`]), in every copy: from a remote-control `open`
    /// until the owner's next command (SEC-0104). What a package does for the buffer it
    /// opened waits for him ([`crate::Editor::remote_control_holds`]); this is the backstop
    /// for what does not ask.
    pub(crate) fn set_code_held(&self, held: bool) {
        self.code_held.store(held, Ordering::SeqCst);
    }

    pub(crate) fn set_policy(&mut self, policy: Option<ProcessPolicy>) {
        self.policy = policy;
    }

    /// Give every child the environment of its project from now on (`Some`), or none.
    pub(crate) fn set_project_envs(&mut self, envs: Option<Arc<dyn ProjectEnv>>) {
        self.envs = envs;
    }

    pub(crate) fn project_envs(&self) -> Option<&Arc<dyn ProjectEnv>> {
        self.envs.as_ref()
    }

    /// The same runner and check without the project environments: what direnv itself is
    /// run through.
    pub fn bare(&self) -> ProcessAccess {
        ProcessAccess {
            runner: self.runner.clone(),
            remote: self.remote.clone(),
            policy: self.policy.clone(),
            envs: None,
            trust: self.trust.clone(),
            grants: self.grants.clone(),
            on_behalf: self.on_behalf.clone(),
            chain: self.chain.clone(),
            code_held: self.code_held.clone(),
        }
    }

    /// The directories the owner trusts, shared by every copy.
    pub fn trust(&self) -> &crate::trust::Trust {
        &self.trust
    }

    /// What each principal may run, shared by every copy.
    pub(crate) fn grants(&self) -> &crate::grants::Grants {
        &self.grants
    }

    /// Whether the owner lets `principal` run code from any directory: a package they named
    /// (`trusted-code-packages`), with no other package behind the run (grants-trust R65).
    fn code_anywhere(&self, principal: &Principal) -> bool {
        let Principal::Lisp { package, .. } = principal else {
            return false;
        };
        self.trust.package_allowed(package)
            && self
                .on_behalf
                .iter()
                .chain(&self.chain)
                .all(|behalf| self.trust.package_allowed(behalf))
    }

    /// The capability check: a command that runs code from a directory the owner has not
    /// trusted is refused ([`ProcessCommand::code_from`]); then a principal may run only
    /// what is on its feature's list or what the owner granted it
    /// ([`crate::grants::Grants::check_process`]); then the host's policy, if it installed
    /// one.
    pub fn check(
        &self,
        command: &ProcessCommand,
        principal: &Principal,
    ) -> Result<(), ProcessError> {
        // Code from a host runs only on that host, and a program on a host runs only code
        // from there (R87, R111): one is never checked by the other's trust.
        let remote_dir = command
            .dir
            .as_deref()
            .is_some_and(crate::remote::path_looks_remote);
        if let Some(code) = &command.code_from {
            let remote_code = crate::remote::path_looks_remote(code);
            let host = |p: &Path| match p.to_str().map(crate::remote::FileName::parse) {
                Some(Ok(crate::remote::FileName::Remote(name))) => name.identity(),
                _ => None,
            };
            let same_host = || {
                let dir = command.dir.as_deref().and_then(host);
                dir.is_some() && dir == host(code)
            };
            if remote_code != remote_dir || (remote_dir && !same_host()) {
                return Err(ProcessError::new(
                    ProcessErrorKind::Denied,
                    format!(
                        "{} would run code from {} on another machine than its own",
                        command.program,
                        crate::unicode::shown_name(&code.to_string_lossy(), 200)
                    ),
                ));
            }
        }
        if let Some(dir) = &command.code_from {
            if self.code_held.load(Ordering::SeqCst) {
                return Err(ProcessError::new(
                    ProcessErrorKind::Denied,
                    format!(
                        "{} would run code from {} for remote control's open: it waits for \
                         your next command in edom",
                        command.program,
                        dir.display()
                    ),
                ));
            }
            if !self.trust.allows(dir) && !self.code_anywhere(principal) {
                return Err(ProcessError::new(
                    ProcessErrorKind::Denied,
                    format!(
                        "{} is not trusted: {} would run code from it (trust-directory)",
                        dir.display(),
                        command.program
                    ),
                ));
            }
        }
        self.grants.check_process(principal, command)?;
        for behalf in self.on_behalf.iter().chain(&self.chain) {
            let own = matches!(principal, Principal::Lisp { package, .. } if package == behalf);
            if !own
                && !self.grants.take(&crate::grants::Grant::new(
                    behalf.clone(),
                    crate::grants::GrantKind::Process,
                    crate::grants::ProgramGrant::run(&command.program, &command.args),
                ))
            {
                return Err(ProcessError::new(
                    ProcessErrorKind::NotGranted,
                    format!(
                        "{principal} may not run {} for {behalf}: the owner has not allowed {behalf} to run it (list-grants)",
                        command.program
                    ),
                ));
            }
        }
        match &self.policy {
            None => Ok(()),
            Some(policy) => policy(&ProcessRequest {
                command,
                principal,
                effect: Effect::External,
            }),
        }
    }

    /// `command` in the environment of the project of its directory (the editor's working
    /// directory when it names none): what direnv sets and unsets there, under what the
    /// command sets itself. `wait` is how long to wait for an environment still being
    /// computed; without waiting, a child started meanwhile gets the one computed before,
    /// if there is one.
    fn in_project(&self, command: &ProcessCommand, wait: Option<Duration>) -> ProcessCommand {
        let Some(envs) = &self.envs else {
            return command.clone();
        };
        // A host's project environments are its own (phase 3, R103): none is computed here
        // for a program on a host.
        if crate::remote::exec::is_remote(command) {
            return command.clone();
        }
        let wait = wait.filter(|_| !command.no_env_wait);
        let dir = command.dir.clone().or_else(|| std::env::current_dir().ok());
        match dir.and_then(|dir| envs.env_for(&dir, wait, &self.bare())) {
            Some(changes) => apply_env(command, &changes),
            None => command.clone(),
        }
    }

    /// Run `command` for `principal` and return what it printed, if it succeeded within
    /// `limit` and 16 MiB of output: a program that hangs is killed at the limit, and the
    /// error says so. Blocks until the program ends: call it off the editor's thread.
    pub fn output_within(
        &self,
        command: &ProcessCommand,
        principal: &Principal,
        limit: Duration,
    ) -> Result<Vec<u8>, String> {
        let run = Run::new(command.clone()).deadline(limit);
        let out = self.run_bounded(&run, principal).map_err(|e| e.message)?;
        if out.timed_out {
            return Err(format!(
                "{} {} took longer than {} s and was stopped",
                command.program,
                command.args.join(" "),
                limit.as_secs()
            ));
        }
        if let Some(error) = &out.read_error {
            return Err(format!(
                "Cannot read what {} printed: {error}",
                command.program
            ));
        }
        match out.code {
            Some(0) if !out.truncated => Ok(out.stdout),
            code => Err(format!(
                "{} {} failed ({:?}): {}",
                command.program,
                command.args.join(" "),
                if out.truncated { None } else { code },
                out.stderr.trim()
            )),
        }
    }

    /// Start `command` for `principal`, to read what it prints. Waits for the environment
    /// of its project ([`PROJECT_ENV_WAIT`] at most, and not at all for a command made
    /// [`ProcessCommand::without_env_wait`]): call it off the editor's thread.
    /// Does not wait for the program.
    pub fn spawn_as(
        &self,
        command: &ProcessCommand,
        principal: &Principal,
    ) -> Result<Child, ProcessError> {
        let command = self.in_project(command, Some(PROJECT_ENV_WAIT));
        self.check(&command, principal)?;
        self.runner_for(&command)?.spawn(&self.pinned(command))
    }

    /// Start `command` for the pickers ([`ProcessAccess::spawn_as`]).
    pub(crate) fn spawn(&self, command: &ProcessCommand) -> Result<Child, ProcessError> {
        self.spawn_as(command, &Principal::Core(crate::grants::PICKERS))
    }

    /// Start `command` on a pseudo-terminal for the terminals. Waits for nothing.
    pub(crate) fn spawn_pty(&self, command: &ProcessCommand) -> Result<PtyChild, ProcessError> {
        let command = self.in_project(command, None);
        self.check(&command, &Principal::Core(crate::grants::TERMINAL))?;
        let command = self.pinned(command);
        self.runner_for(&command)?.spawn_pty(&command)
    }

    /// `command` as [`ProcessAccess::spawn_pty`] would start it (in its project's
    /// environment), after the same check, for a terminal that the daemon of terminal
    /// sessions starts instead of this process (TERM-0031). Waits for nothing.
    pub(crate) fn prepare_pty(
        &self,
        command: &ProcessCommand,
    ) -> Result<ProcessCommand, ProcessError> {
        // The daemon here would start it here: a program on a host is never handed to it
        // (a terminal in a remote directory is the host's daemon's, R106).
        if crate::remote::exec::is_remote(command) {
            return Err(ProcessError::new(
                ProcessErrorKind::Denied,
                format!(
                    "{} would run on another machine: not in this machine's terminal daemon",
                    command.program
                ),
            ));
        }
        let command = self.in_project(command, None);
        self.check(&command, &Principal::Core(crate::grants::TERMINAL))?;
        Ok(self.pinned(command))
    }

    /// Start `command` with piped standard streams for `principal`. Waits for nothing.
    pub fn spawn_piped(
        &self,
        command: &ProcessCommand,
        principal: &Principal,
    ) -> Result<PipedChild, ProcessError> {
        let command = self.in_project(command, None);
        self.check(&command, principal)?;
        self.runner_for(&command)?
            .spawn_piped(&self.pinned(command))
    }

    /// `command`, checked, with the directory it runs code from as the trust check resolved
    /// it: a link changed after the check does not move the run (spec/platform/processes.md#R68).
    fn pinned(&self, mut command: ProcessCommand) -> ProcessCommand {
        // A host's directories are resolved there, never here (R111).
        if crate::remote::exec::is_remote(&command) {
            return command;
        }
        if let (Some(code), Some(dir)) = (&command.code_from, &command.dir) {
            if dir.starts_with(code)
                || self
                    .trust
                    .resolve(dir)
                    .starts_with(self.trust.resolve(code))
            {
                command.dir = Some(self.trust.resolve(dir));
            }
        }
        command
    }
}

/// The variables a guarded principal may set or unset for a program it runs: the locale,
/// the terminal type and size, the time zone, and colour off. None names a program, a
/// library, a configuration file or a directory looked in (SEC-0110).
pub fn guarded_may_set(name: &str) -> bool {
    matches!(
        name,
        "LANG" | "LC_ALL" | "TERM" | "TZ" | "COLUMNS" | "LINES" | "NO_COLOR"
    ) || name.strip_prefix("LC_").is_some_and(|rest| {
        !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')
    })
}

/// Refuse `command` for the guarded `principal` if it sets or unsets a variable other than
/// those of [`guarded_may_set`]: its program then runs in the owner's environment, and is
/// looked up on the owner's `PATH` (with the trusted project's changes, R13 of
/// spec/security/broker.md), never on one the package chose.
pub fn guarded_environment(
    command: &ProcessCommand,
    principal: &Principal,
) -> Result<(), ProcessError> {
    let named = command
        .env
        .iter()
        .map(|(name, _)| name.as_str())
        .chain(command.unset.iter().map(String::as_str));
    for name in named {
        if !guarded_may_set(name) {
            let shown: String = name.chars().take(64).filter(|c| !c.is_control()).collect();
            return Err(ProcessError::new(
                ProcessErrorKind::Denied,
                format!(
                    "{principal} may not set {shown} for {}: a package's programs run in \
                     your environment, and may change only LANG, LC_*, TERM, TZ, COLUMNS, \
                     LINES and NO_COLOR",
                    command.program
                ),
            ));
        }
    }
    Ok(())
}

/// Programs of edom's that a guarded principal never runs, granted or not: they hand over
/// the owner's power whole without saying so in the question's words. `edom-ptyd`'s
/// relays (`--stdio`, `--mux`) put the daemon's token in the hello they carry, and the
/// daemon's `Create` runs any program (SEC-0113); `edom-ctl` speaks remote control with its
/// token.
const OWNER_ONLY_PROGRAMS: &[&str] = &["edom-ptyd", "edom-ctl"];

/// Whether file name `name` is one of [`OWNER_ONLY_PROGRAMS`] in any spelling that names the
/// same file on macOS's case-insensitive volumes (spec/security/broker.md#R60). The names
/// are ASCII with no letter Unicode case folding maps another character to (no `k`, `s`,
/// `i`), so ASCII case is every spelling there is; normalization leaves ASCII as it is.
fn owner_only_name(name: &str) -> bool {
    OWNER_ONLY_PROGRAMS
        .iter()
        .any(|owner| owner.eq_ignore_ascii_case(name))
}

/// Refuse `command` for the guarded `principal` if its program is one of edom's own that
/// only the owner runs ([`OWNER_ONLY_PROGRAMS`]), by name or by path, in any case, and by
/// the name of the file a path resolves to (R60). Not asked about.
pub fn guarded_program(
    command: &ProcessCommand,
    principal: &Principal,
) -> Result<(), ProcessError> {
    let given = Path::new(&command.program);
    let name = given
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(&command.program);
    // A path given resolves, links followed, to the file that runs: its name decides too.
    let resolved = (given.components().count() > 1)
        .then(|| std::fs::canonicalize(given).ok())
        .flatten()
        .and_then(|real| real.file_name().and_then(|n| n.to_str()).map(str::to_owned));
    let owner_only = owner_only_name(name) || resolved.as_deref().is_some_and(owner_only_name);
    if owner_only {
        return Err(ProcessError::new(
            ProcessErrorKind::Denied,
            format!(
                "{principal} may not run {name}: it gives edom's own sessions and control, \
                 which only you run"
            ),
        ));
    }
    Ok(())
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// ----- the real thing --------------------------------------------------------------------------

/// Programs run with `std::process`: no standard input, standard output for the reader,
/// standard error kept for [`Exit::stderr`]. The program is looked up on the editor's `PATH`.
#[derive(Debug, Clone, Copy, Default)]
pub struct RealProcesses;

struct RealHandle {
    /// Shared with the reaper a drop starts for a child not dead yet (R62).
    child: Arc<Mutex<std::process::Child>>,
    /// Set, with `child` locked, once its status has been taken (it has been reaped): its
    /// id, and its group's, may then be another's.
    reaped: Arc<AtomicBool>,
    stderr: Arc<Mutex<Vec<u8>>>,
    drain: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl RealHandle {
    /// Kill the child and its process group (it leads one, [`detached`]), so that what it
    /// started and what holds its pipes ends too; not once it has been reaped, when its
    /// id may be another's.
    fn kill_all(&self) {
        let mut child = lock(&self.child);
        if running(&mut child, &self.reaped) {
            edom_terminal::kill_process_group(child.id());
        }
        // Fails only for a child that has been waited for.
        let _ = child.kill();
    }
}

/// Whether `child` is still running; its status taken (reaped) and `reaped` set if not.
/// Called with `child` locked.
fn running(child: &mut std::process::Child, reaped: &AtomicBool) -> bool {
    let running = matches!(child.try_wait(), Ok(None));
    if !running {
        reaped.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    running
}

impl ProcessHandle for RealHandle {
    fn kill(&self) {
        self.kill_all();
    }

    fn end(&self) {
        // Asked to end, as R84 asks a dropped child: its group gets `SIGTERM`, and
        // `SIGKILL` at the grace's end if the leader has not been reaped by then. Not
        // reaped here: the leader keeps its group's id from being anyone else's until
        // the group is killed (R85); `wait` takes its status.
        {
            let mut child = lock(&self.child);
            if !running(&mut child, &self.reaped) {
                return;
            }
            edom_terminal::terminate_process_group(child.id());
        }
        let (child, reaped) = (self.child.clone(), self.reaped.clone());
        let ending = move || {
            let started = std::time::Instant::now();
            while started.elapsed() < END_GRACE {
                if reaped.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let mut held = lock(&child);
            if !reaped.load(std::sync::atomic::Ordering::SeqCst) {
                edom_terminal::kill_process_group(held.id());
                let _ = held.kill();
            }
        };
        let started = std::thread::Builder::new()
            .name("edom-ender".to_owned())
            .stack_size(64 * 1024)
            .spawn(ending);
        if started.is_err() {
            // No thread to wait the grace on: killed now.
            self.kill_all();
        }
    }

    fn wait(&self) -> Exit {
        // `try_wait` in a loop, so that the lock is never held while waiting and `kill`
        // from another thread gets through.
        let mut pause = Duration::from_micros(200);
        let code = loop {
            let mut child = lock(&self.child);
            match child.try_wait() {
                Ok(Some(status)) => {
                    self.reaped.store(true, std::sync::atomic::Ordering::SeqCst);
                    break status.code();
                }
                Ok(None) => {}
                Err(_) => {
                    self.reaped.store(true, std::sync::atomic::Ordering::SeqCst);
                    break None;
                }
            }
            drop(child);
            std::thread::sleep(pause);
            pause = (pause * 2).min(Duration::from_millis(20));
        };
        if let Some(drain) = lock(&self.drain).take() {
            let _ = drain.join();
        }
        Exit {
            code,
            stderr: String::from_utf8_lossy(&lock(&self.stderr)).into_owned(),
        }
    }
}

/// How long a program asked to end (`SIGTERM`) has before it and its group are killed
/// (spec/platform/processes.md#R84).
const END_GRACE: Duration = Duration::from_secs(2);

/// The programs asked to end that have not ended or been killed yet.
static ENDING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Wait until every program a dropped handle asked to end has ended or been killed, at
/// most `max` (the quit's 2 s, R84): the threads that kill them die with the process.
pub fn wait_for_ending_programs(max: Duration) {
    let deadline = std::time::Instant::now() + max;
    while ENDING.load(std::sync::atomic::Ordering::SeqCst) > 0
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(5));
    }
}

impl Drop for RealHandle {
    fn drop(&mut self) {
        // Nobody can stop the child after this: do not leave it, or what it started,
        // running. It is asked to end first, as a terminal would, and killed with its
        // group if it has not within the grace (R84): a git step removes its lock.
        let alive = {
            let mut child = lock(&self.child);
            let alive = running(&mut child, &self.reaped);
            if alive {
                edom_terminal::terminate_process_group(child.id());
            }
            alive
        };
        if !alive {
            return;
        }
        // See spec/platform/processes#R62.
        // A child not dead yet is waited for off this thread, so it is never left a zombie.
        let (child, reaped) = (self.child.clone(), self.reaped.clone());
        ENDING.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let ending = move || {
            // The group is killed at the grace's end whether or not the leader ended at the
            // request, and the leader is not reaped before: its id is the group's, and an
            // unreaped leader keeps it from being anyone else's (R85). A member that
            // ignored the request ends here too.
            std::thread::sleep(END_GRACE);
            {
                let mut held = lock(&child);
                edom_terminal::kill_process_group(held.id());
                let _ = held.kill();
            }
            ENDING.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            let mut held = lock(&child);
            let _ = held.wait();
            reaped.store(true, std::sync::atomic::Ordering::SeqCst);
        };
        let started = std::thread::Builder::new()
            .name("edom-reaper".to_owned())
            .stack_size(64 * 1024)
            .spawn(ending);
        if started.is_err() {
            // No thread to wait the grace on: killed now, as before.
            ENDING.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            self.kill_all();
        }
    }
}

/// Where programs are installed on macOS besides the system's directories, looked in after
/// `PATH` by [`ProcessAccess::exec_path`]: an application opened from the Finder or the Dock
/// starts with launchd's bare `PATH`, without the owner's shell's (what Emacs users add
/// with exec-path-from-shell). `~` is the owner's home and `$USER` his name; the
/// per-user nix profile is left out without one.
pub const INSTALL_DIRS: &[&str] = &[
    "/run/current-system/sw/bin",
    "/etc/profiles/per-user/$USER/bin",
    "~/.nix-profile/bin",
    "/nix/var/nix/profiles/default/bin",
    "/opt/homebrew/bin",
    "/usr/local/bin",
    "~/.cargo/bin",
];

/// [`ProcessAccess::exec_path`] for `path` (a `PATH` value), `home` and `user`: the absolute
/// entries of `path`, then [`INSTALL_DIRS`], each once, in order.
pub fn exec_path_from(
    path: Option<&std::ffi::OsStr>,
    home: Option<&Path>,
    user: Option<&str>,
) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut add = |dir: PathBuf| {
        if dir.is_absolute() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    };
    for dir in path.map(std::env::split_paths).into_iter().flatten() {
        add(dir);
    }
    for dir in INSTALL_DIRS {
        if let Some(rest) = dir.strip_prefix("~/") {
            if let Some(home) = home {
                add(home.join(rest));
            }
        } else if dir.contains("$USER") {
            if let Some(user) = user.filter(|u| is_program_name(u)) {
                add(PathBuf::from(dir.replace("$USER", user)));
            }
        } else {
            add(PathBuf::from(dir));
        }
    }
    dirs
}

/// Whether `name` names a program and not a path: not empty, no `/`, not `.` or `..`.
fn is_program_name(name: &str) -> bool {
    !name.is_empty() && !name.contains('/') && !name.contains('\0') && name != "." && name != ".."
}

/// Whether `path` is a regular file (links followed) with an execute bit set.
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// The `PATH` `command` would run with, without its relative entries (`.`, `bin`, an empty
/// one), if it has any: such an entry names a directory relative to where the program runs,
/// so a program would be looked up in, say, an untrusted repository (SEC-0004). `None`
/// when nothing needs to change.
fn absolute_path_only(command: &ProcessCommand) -> Option<std::ffi::OsString> {
    // See spec/platform/processes#R1: an unset wins over a set, so nothing is set back.
    if command.unset.iter().any(|name| name == "PATH") {
        return None;
    }
    let path = match command.env.iter().rev().find(|(name, _)| name == "PATH") {
        Some((_, value)) => std::ffi::OsString::from(value),
        None => std::env::var_os("PATH")?,
    };
    let entries: Vec<PathBuf> = std::env::split_paths(&path).collect();
    if entries.iter().all(|entry| entry.is_absolute()) {
        return None;
    }
    std::env::join_paths(entries.into_iter().filter(|entry| entry.is_absolute())).ok()
}

/// The program, arguments, directory and environment of `command`.
fn std_command(command: &ProcessCommand) -> std::process::Command {
    std_command_in(command, &|name| std::env::var_os(name))
}

/// The locale a program is given when the editor's environment (`lookup`) sets none of
/// `LC_ALL`, `LC_CTYPE` and `LANG`, as an app opened from the Dock has none
/// (spec/platform/processes.md#R82).
fn default_lang(lookup: &dyn Fn(&str) -> Option<std::ffi::OsString>) -> Option<&'static str> {
    let set = |name: &str| lookup(name).is_some_and(|value| !value.is_empty());
    (!set("LC_ALL") && !set("LC_CTYPE") && !set("LANG")).then_some("en_US.UTF-8")
}

/// [`std_command`] in an editor whose environment `lookup` reads.
fn std_command_in(
    command: &ProcessCommand,
    lookup: &dyn Fn(&str) -> Option<std::ffi::OsString>,
) -> std::process::Command {
    let mut builder = std::process::Command::new(&command.program);
    builder.args(&command.args);
    if let Some(dir) = &command.dir {
        builder.current_dir(dir);
    }
    // Before the command's own variables, which may change it.
    if let Some(lang) = default_lang(lookup) {
        builder.env("LANG", lang);
    }
    builder.envs(command.env.iter().map(|(name, value)| (name, value)));
    for name in &command.unset {
        builder.env_remove(name);
    }
    // Set here, the program is also looked up on this `PATH`.
    if let Some(path) = absolute_path_only(command) {
        builder.env("PATH", path);
    }
    builder
}

/// A child without a pty: in a session of its own with no controlling terminal, so that
/// nothing it runs can ask for a passphrase on the terminal edom was started from and wait
/// there for ever (ssh, git). git is also told not to prompt on a terminal, unless the
/// editor's environment or `command` says otherwise. Programs named by `SSH_ASKPASS` or
/// `GIT_ASKPASS` are left to work as configured (`docs/design/decisions/process.md`, PROC-0006).
fn detached(command: &ProcessCommand) -> std::process::Command {
    let mut builder = std_command(command);
    let named = |name: &str| {
        std::env::var_os(name).is_some()
            || command.env.iter().any(|(set, _)| set == name)
            || command.unset.iter().any(|unset| unset == name)
    };
    if !named("GIT_TERMINAL_PROMPT") {
        builder.env("GIT_TERMINAL_PROMPT", "0");
    }
    edom_terminal::detach_from_terminal(&mut builder);
    builder
}

/// A command whose directory names a host never runs here, whoever hands it to this runner
/// (spec/platform/remote-files.md#R8, R87).
fn not_here(command: &ProcessCommand) -> Result<(), ProcessError> {
    if crate::remote::exec::is_remote(command) {
        return Err(ProcessError::new(
            ProcessErrorKind::Denied,
            format!("{} would run on another machine, not here", command.program),
        ));
    }
    Ok(())
}

impl ProcessRunner for RealProcesses {
    fn installed(&self, command: &ProcessCommand) -> Option<bool> {
        if not_here(command).is_err() {
            return None;
        }
        let executable = is_executable_file;
        let program = Path::new(&command.program);
        if program.components().count() > 1 {
            if program.is_absolute() {
                return Some(executable(program));
            }
            // A relative path (`./build.sh`) names a file where the program runs, as
            // `spawn` runs it: in its directory, which is relative to the editor's.
            let here = std::env::current_dir().ok()?;
            let dir = match &command.dir {
                Some(dir) => here.join(dir),
                None => here,
            };
            return Some(executable(&dir.join(program)));
        }
        // An unset `PATH` wins over a set one (R1): no program is found on it.
        if command.unset.iter().any(|name| name == "PATH") {
            return Some(false);
        }
        let path = match absolute_path_only(command) {
            Some(path) => path,
            None => match command.env.iter().rev().find(|(name, _)| name == "PATH") {
                Some((_, value)) => std::ffi::OsString::from(value),
                None => std::env::var_os("PATH")?,
            },
        };
        Some(std::env::split_paths(&path).any(|dir| executable(&dir.join(program))))
    }

    fn spawn(&self, command: &ProcessCommand) -> Result<Child, ProcessError> {
        use std::process::Stdio;
        not_here(command)?;
        let mut builder = detached(command);
        builder
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = builder
            .spawn()
            .map_err(|error| spawn_error(command, &error))?;
        let output = child.stdout.take().expect("standard output is piped");
        let errors = child.stderr.take().expect("standard error is piped");
        let stderr = Arc::new(Mutex::new(Vec::new()));
        let kept = stderr.clone();
        // A child that fills the pipe of its standard error would stop: read it all, keep
        // the start.
        let drain = std::thread::Builder::new()
            .name("edom-stderr".to_owned())
            .stack_size(64 * 1024)
            .spawn(move || {
                let mut errors = errors;
                let mut chunk = [0; 4096];
                while let Ok(n @ 1..) = errors.read(&mut chunk) {
                    let mut kept = lock(&kept);
                    let room = STDERR_LIMIT.saturating_sub(kept.len());
                    kept.extend_from_slice(&chunk[..n.min(room)]);
                }
            })
            .ok();
        Ok(Child {
            output: Box::new(output),
            handle: Arc::new(RealHandle {
                child: Arc::new(Mutex::new(child)),
                reaped: Arc::default(),
                stderr,
                drain: Mutex::new(drain),
            }),
        })
    }

    fn spawn_piped(&self, command: &ProcessCommand) -> Result<PipedChild, ProcessError> {
        use std::process::Stdio;
        not_here(command)?;
        let mut builder = detached(command);
        builder
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = builder
            .spawn()
            .map_err(|error| spawn_error(command, &error))?;
        let stdin = child.stdin.take().expect("standard input is piped");
        let stdout = child.stdout.take().expect("standard output is piped");
        let stderr = child.stderr.take().expect("standard error is piped");
        Ok(PipedChild {
            stdin: Box::new(stdin),
            stdout: Box::new(stdout),
            stderr: Box::new(stderr),
            handle: Arc::new(RealHandle {
                child: Arc::new(Mutex::new(child)),
                reaped: Arc::default(),
                stderr: Arc::default(),
                drain: Mutex::new(None),
            }),
        })
    }

    /// A pty from `edom-terminal`, which holds the one step that needs `unsafe` (making
    /// the program a session leader with the terminal as its controlling terminal).
    fn spawn_pty(&self, command: &ProcessCommand) -> Result<PtyChild, ProcessError> {
        not_here(command)?;
        let builder = std_command(command);
        let size = command.pty.unwrap_or(TerminalSize { cols: 80, rows: 24 });
        let pty = edom_terminal::Pty::spawn(
            builder,
            edom_terminal::PtySize::cells(size.cols.max(1), size.rows.max(1)),
        )
        .map_err(|error| spawn_error(command, &error))?;
        let (output, input, control) = pty
            .into_parts()
            .map_err(|error| spawn_error(command, &error))?;
        Ok(PtyChild {
            output: Box::new(output),
            input: Box::new(input),
            handle: Arc::new(RealPty(control)),
        })
    }
}

fn spawn_error(command: &ProcessCommand, error: &std::io::Error) -> ProcessError {
    let kind = match error.kind() {
        std::io::ErrorKind::NotFound => ProcessErrorKind::NotFound,
        std::io::ErrorKind::PermissionDenied => ProcessErrorKind::Denied,
        _ => ProcessErrorKind::Failed,
    };
    ProcessError::new(kind, format!("Cannot run {}: {error}", command.program))
}

/// A program on a real pty.
struct RealPty(edom_terminal::PtyControl);

impl ProcessHandle for RealPty {
    fn kill(&self) {
        self.0.kill();
    }

    fn wait(&self) -> Exit {
        Exit {
            code: self.0.wait(),
            stderr: String::new(),
        }
    }
}

impl PtyHandle for RealPty {
    fn resize(&self, cols: u16, rows: u16) -> Result<(), ProcessError> {
        self.0
            .resize(edom_terminal::PtySize::cells(cols.max(1), rows.max(1)))
            .map_err(|error| ProcessError::new(ProcessErrorKind::Failed, error.to_string()))
    }

    fn signal(&self, signal: ProcessSignal) -> Result<(), ProcessError> {
        let signal = match signal {
            ProcessSignal::Interrupt => edom_terminal::Signal::Interrupt,
            ProcessSignal::Terminate => edom_terminal::Signal::Terminate,
            ProcessSignal::Hangup => edom_terminal::Signal::Hangup,
            ProcessSignal::Kill => edom_terminal::Signal::Kill,
        };
        self.0
            .signal(signal)
            .map_err(|error| ProcessError::new(ProcessErrorKind::Failed, error.to_string()))
    }

    fn foreground(&self) -> Vec<String> {
        let Some(found) = self.0.foreground() else {
            return Vec::new();
        };
        let mut names = vec![found.name];
        names.extend(found.file.filter(|file| *file != names[0]));
        names
    }

    fn reads_secret(&self) -> Option<bool> {
        self.0.reads_secret()
    }
}

impl Drop for RealPty {
    fn drop(&mut self) {
        // Nobody can stop the program after this: do not leave it running.
        self.0.kill();
        let _ = self.0.try_wait();
    }
}

// ----- scripted programs for tests -------------------------------------------------------------

/// What a program of [`MemProcesses`] does when it is run.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FakeRun {
    /// What it prints, in pieces.
    pub chunks: Vec<Vec<u8>>,
    /// How long it takes to print each piece.
    pub delay: Duration,
    /// After the last piece it keeps running until it is killed or
    /// [`MemProcesses::release`] is called.
    pub hold: bool,
    /// Its exit status when it ends by itself.
    pub code: i32,
    pub stderr: String,
}

impl FakeRun {
    /// A program that prints `text` and exits with status 0.
    pub fn prints(text: impl Into<Vec<u8>>) -> FakeRun {
        FakeRun {
            chunks: vec![text.into()],
            ..FakeRun::default()
        }
    }

    /// A program that prints nothing, writes `stderr` and exits with `code`.
    pub fn fails(code: i32, stderr: impl Into<String>) -> FakeRun {
        FakeRun {
            code,
            stderr: stderr.into(),
            ..FakeRun::default()
        }
    }

    /// Print `text` in pieces of `lines` lines.
    pub fn in_chunks_of(mut self, lines: usize) -> FakeRun {
        let text: Vec<u8> = self.chunks.concat();
        let mut chunks = Vec::new();
        let mut chunk = Vec::new();
        let mut count = 0;
        for line in text.split_inclusive(|byte| *byte == b'\n') {
            chunk.extend_from_slice(line);
            count += 1;
            if count == lines.max(1) {
                chunks.push(std::mem::take(&mut chunk));
                count = 0;
            }
        }
        if !chunk.is_empty() {
            chunks.push(chunk);
        }
        self.chunks = chunks;
        self
    }

    /// Take `delay` to print each piece.
    pub fn slowly(mut self, delay: Duration) -> FakeRun {
        self.delay = delay;
        self
    }

    /// Keep running after the last piece.
    pub fn held(mut self) -> FakeRun {
        self.hold = true;
        self
    }
}

struct FakeState {
    chunks: VecDeque<Vec<u8>>,
    /// Bytes of the first chunk already read.
    read: usize,
    hold: bool,
    killed: bool,
    ended: bool,
}

struct FakeChild {
    state: Mutex<FakeState>,
    changed: Condvar,
    delay: Duration,
    code: i32,
    stderr: String,
    kills: Arc<AtomicUsize>,
    running: Arc<AtomicUsize>,
}

impl FakeChild {
    fn end(&self, state: &mut FakeState) {
        if !state.ended {
            state.ended = true;
            self.running.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

struct FakeOutput(Arc<FakeChild>);

impl Read for FakeOutput {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let child = &self.0;
        let mut state = lock(&child.state);
        // Printing a piece takes time, unless the piece is partly read already.
        if state.read == 0 && !child.delay.is_zero() && !state.chunks.is_empty() {
            let mut left = child.delay;
            let started = std::time::Instant::now();
            while !state.killed && !left.is_zero() {
                state = child
                    .changed
                    .wait_timeout(state, left)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
                left = child.delay.saturating_sub(started.elapsed());
            }
        }
        loop {
            if state.killed {
                return Ok(0);
            }
            if let Some(chunk) = state.chunks.front() {
                let from = state.read;
                let n = buf.len().min(chunk.len() - from);
                buf[..n].copy_from_slice(&chunk[from..from + n]);
                if from + n == chunk.len() {
                    state.chunks.pop_front();
                    state.read = 0;
                } else {
                    state.read = from + n;
                }
                if n > 0 {
                    return Ok(n);
                }
                continue;
            }
            if !state.hold {
                child.end(&mut state);
                return Ok(0);
            }
            state = child
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

impl ProcessHandle for FakeChild {
    fn kill(&self) {
        let mut state = lock(&self.state);
        if !state.ended && !state.killed {
            state.killed = true;
            self.kills.fetch_add(1, Ordering::SeqCst);
            self.end(&mut state);
        }
        self.changed.notify_all();
    }

    fn wait(&self) -> Exit {
        let mut state = lock(&self.state);
        while !state.ended {
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        Exit {
            code: (!state.killed).then_some(self.code),
            stderr: self.stderr.clone(),
        }
    }
}

type Program = Arc<dyn Fn(&ProcessCommand) -> FakeRun + Send + Sync>;

/// Programs in memory, for tests: each is a function from the command line to what the
/// program prints. A program that was not added is not found. Every start is recorded.
#[derive(Default)]
pub struct MemProcesses {
    programs: Mutex<HashMap<String, Program>>,
    spawned: Mutex<Vec<ProcessCommand>>,
    children: Mutex<Vec<Arc<FakeChild>>>,
    kills: Arc<AtomicUsize>,
    running: Arc<AtomicUsize>,
    refuse: AtomicBool,
    pty_programs: Mutex<HashMap<String, PtyProgram>>,
    ttys: Mutex<Vec<Arc<FakeTty>>>,
    piped_programs: Mutex<HashMap<String, PipedProgram>>,
    pipes: Mutex<Vec<Arc<FakePipe>>>,
}

impl MemProcesses {
    pub fn new() -> MemProcesses {
        MemProcesses::default()
    }

    /// Add the program `name`: `run` says what a run with the given command line does.
    pub fn program(
        &self,
        name: &str,
        run: impl Fn(&ProcessCommand) -> FakeRun + Send + Sync + 'static,
    ) {
        lock(&self.programs).insert(name.to_owned(), Arc::new(run));
    }

    /// Take the program `name` away again, as if it were not installed.
    pub fn remove_program(&self, name: &str) {
        lock(&self.programs).remove(name);
    }

    /// Refuse every start from now on, as a capability check would.
    pub fn deny(&self, on: bool) {
        self.refuse.store(on, Ordering::SeqCst);
    }

    /// Every command line started, in order.
    pub fn spawned(&self) -> Vec<ProcessCommand> {
        lock(&self.spawned).clone()
    }

    /// How many children were killed while they ran.
    pub fn kills(&self) -> usize {
        self.kills.load(Ordering::SeqCst)
    }

    /// How many children are running now.
    pub fn running(&self) -> usize {
        self.running.load(Ordering::SeqCst)
    }

    /// Let the children that are held ([`FakeRun::hold`]) end.
    pub fn release(&self) {
        for child in lock(&self.children).iter() {
            lock(&child.state).hold = false;
            child.changed.notify_all();
        }
    }

    /// Add the program `name` for terminals ([`ProcessRunner::spawn_pty`]): `run` says
    /// what a run with the given command line does.
    pub fn pty_program(
        &self,
        name: &str,
        run: impl Fn(&ProcessCommand) -> FakeTerminal + Send + Sync + 'static,
    ) {
        lock(&self.pty_programs).insert(name.to_owned(), Arc::new(run));
    }

    /// How many programs were started on terminals.
    pub fn tty_count(&self) -> usize {
        lock(&self.ttys).len()
    }

    /// Everything written to the input of the `index`th program started on a terminal.
    pub fn tty_input(&self, index: usize) -> Vec<u8> {
        lock(&self.ttys)
            .get(index)
            .map(|tty| lock(&tty.state).input.clone())
            .unwrap_or_default()
    }

    /// The sizes the `index`th terminal program was told of, in order (columns, rows).
    pub fn tty_sizes(&self, index: usize) -> Vec<(u16, u16)> {
        lock(&self.ttys)
            .get(index)
            .map(|tty| lock(&tty.state).sizes.clone())
            .unwrap_or_default()
    }

    /// The signals the `index`th terminal program was sent, in order.
    pub fn tty_signals(&self, index: usize) -> Vec<ProcessSignal> {
        lock(&self.ttys)
            .get(index)
            .map(|tty| lock(&tty.state).signals.clone())
            .unwrap_or_default()
    }

    /// Say that the `index`th terminal program now runs `name` in its foreground (none
    /// when `None`), as [`PtyHandle::foreground`] reports it.
    pub fn set_tty_foreground(&self, index: usize, name: Option<&str>) {
        if let Some(tty) = lock(&self.ttys).get(index) {
            lock(&tty.state).foreground = name.map(str::to_owned).into_iter().collect();
        }
    }

    /// Say that the `index`th terminal program reads a secret now (its echo off with
    /// canonical input on), as [`PtyHandle::reads_secret`] reports it.
    pub fn set_tty_reads_secret(&self, index: usize, on: bool) {
        if let Some(tty) = lock(&self.ttys).get(index) {
            lock(&tty.state).secret = on;
        }
    }

    /// Have the `index`th terminal program print `bytes`, as if by itself.
    pub fn tty_print(&self, index: usize, bytes: &[u8]) {
        if let Some(tty) = lock(&self.ttys).get(index) {
            lock(&tty.state).out.extend(bytes.iter().copied());
            tty.changed.notify_all();
        }
    }

    /// Add the program `name` for pipes ([`ProcessRunner::spawn_piped`]): `run` says what a
    /// run with the given command line does.
    pub fn piped_program(
        &self,
        name: &str,
        run: impl Fn(&ProcessCommand) -> FakePiped + Send + Sync + 'static,
    ) {
        lock(&self.piped_programs).insert(name.to_owned(), Arc::new(run));
    }

    /// How many programs were started with pipes.
    pub fn pipe_count(&self) -> usize {
        lock(&self.pipes).len()
    }

    /// Everything written to the standard input of the `index`th piped program.
    pub fn pipe_input(&self, index: usize) -> Vec<u8> {
        lock(&self.pipes)
            .get(index)
            .map(|pipe| lock(&pipe.state).input.clone())
            .unwrap_or_default()
    }

    /// Whether the `index`th piped program's standard input has been closed.
    pub fn pipe_input_closed(&self, index: usize) -> bool {
        lock(&self.pipes)
            .get(index)
            .is_some_and(|pipe| lock(&pipe.state).input_closed)
    }

    /// Have the `index`th piped program print `stdout` and `stderr`, as if by itself.
    pub fn pipe_print(&self, index: usize, stdout: &[u8], stderr: &[u8]) {
        if let Some(pipe) = lock(&self.pipes).get(index) {
            let mut state = lock(&pipe.state);
            state.out.extend(stdout.iter().copied());
            state.err.extend(stderr.iter().copied());
            pipe.changed.notify_all();
        }
    }

    /// Have the `index`th piped program exit with `code`.
    pub fn pipe_exit(&self, index: usize, code: i32) {
        if let Some(pipe) = lock(&self.pipes).get(index) {
            let mut state = lock(&pipe.state);
            pipe.end(&mut state, Some(code));
        }
    }
}

/// What a piped program of [`MemProcesses`] prints in answer to a piece of input, and
/// whether it then exits, with which status.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FakePipeReply {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit: Option<i32>,
}

type PipeRespond = Box<dyn FnMut(&[u8]) -> FakePipeReply + Send>;

/// What a program of [`MemProcesses`] does with pipes.
pub struct FakePiped {
    /// What it prints to standard output when it starts.
    pub start: Vec<u8>,
    /// What it does with each piece of input.
    pub respond: PipeRespond,
    /// The status it exits with when its input is closed, or `None` to keep running.
    pub exit_on_eof: Option<i32>,
}

impl FakePiped {
    /// A program that answers each piece of input with `respond` and exits with status 0
    /// when its input is closed.
    pub fn new(respond: impl FnMut(&[u8]) -> FakePipeReply + Send + 'static) -> FakePiped {
        FakePiped {
            start: Vec::new(),
            respond: Box::new(respond),
            exit_on_eof: Some(0),
        }
    }

    /// `cat`: what it reads it prints.
    pub fn cat() -> FakePiped {
        FakePiped::new(|input| FakePipeReply {
            stdout: input.to_vec(),
            ..FakePipeReply::default()
        })
    }
}

type PipedProgram = Arc<dyn Fn(&ProcessCommand) -> FakePiped + Send + Sync>;

struct FakePipeState {
    out: VecDeque<u8>,
    err: VecDeque<u8>,
    ended: bool,
    code: Option<i32>,
    input: Vec<u8>,
    input_closed: bool,
    respond: PipeRespond,
    exit_on_eof: Option<i32>,
}

struct FakePipe {
    state: Mutex<FakePipeState>,
    changed: Condvar,
    kills: Arc<AtomicUsize>,
    running: Arc<AtomicUsize>,
}

impl FakePipe {
    fn end(&self, state: &mut FakePipeState, code: Option<i32>) {
        if !state.ended {
            state.ended = true;
            state.code = code;
            self.running.fetch_sub(1, Ordering::SeqCst);
        }
        self.changed.notify_all();
    }
}

struct FakePipeOutput {
    pipe: Arc<FakePipe>,
    stderr: bool,
}

impl Read for FakePipeOutput {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let pipe = &self.pipe;
        let mut state = lock(&pipe.state);
        loop {
            let killed = state.ended && state.code.is_none();
            let out = if self.stderr {
                &mut state.err
            } else {
                &mut state.out
            };
            if !out.is_empty() && !killed {
                let n = buf.len().min(out.len());
                for (slot, byte) in buf.iter_mut().zip(out.drain(..n)) {
                    *slot = byte;
                }
                return Ok(n);
            }
            if state.ended {
                return Ok(0);
            }
            state = pipe
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

struct FakePipeInput(Arc<FakePipe>);

impl Write for FakePipeInput {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let pipe = &self.0;
        let mut state = lock(&pipe.state);
        if state.ended {
            return Err(std::io::ErrorKind::BrokenPipe.into());
        }
        state.input.extend_from_slice(buf);
        let reply = (state.respond)(buf);
        state.out.extend(reply.stdout);
        state.err.extend(reply.stderr);
        if let Some(code) = reply.exit {
            pipe.end(&mut state, Some(code));
        }
        pipe.changed.notify_all();
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Drop for FakePipeInput {
    fn drop(&mut self) {
        let pipe = &self.0;
        let mut state = lock(&pipe.state);
        state.input_closed = true;
        if let Some(code) = state.exit_on_eof {
            pipe.end(&mut state, Some(code));
        }
        pipe.changed.notify_all();
    }
}

impl ProcessHandle for FakePipe {
    fn kill(&self) {
        let mut state = lock(&self.state);
        if !state.ended {
            self.kills.fetch_add(1, Ordering::SeqCst);
            self.end(&mut state, None);
        }
    }

    fn wait(&self) -> Exit {
        let mut state = lock(&self.state);
        while !state.ended {
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        Exit {
            code: state.code,
            stderr: String::new(),
        }
    }
}

/// What a program of [`MemProcesses`] on a terminal prints in answer to a piece of input,
/// and whether it then exits, with which status.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FakeReply {
    pub output: Vec<u8>,
    pub exit: Option<i32>,
}

type Respond = Box<dyn FnMut(&[u8]) -> FakeReply + Send>;

/// What a program of [`MemProcesses`] does on a terminal.
pub struct FakeTerminal {
    /// What it prints when it starts.
    pub start: Vec<u8>,
    /// What it does with each piece of input.
    pub respond: Respond,
}

impl FakeTerminal {
    /// A program that prints `start` and answers each piece of input with `respond`.
    pub fn new(
        start: impl Into<Vec<u8>>,
        respond: impl FnMut(&[u8]) -> FakeReply + Send + 'static,
    ) -> FakeTerminal {
        FakeTerminal {
            start: start.into(),
            respond: Box::new(respond),
        }
    }

    /// A small shell: it prints `prompt`, echoes what is typed (DEL rubs out), and on
    /// return runs the line: `echo WORDS` prints the words, `exit N` exits, `seq N` prints
    /// 1 to N, anything else is not found.
    pub fn shell(prompt: &str) -> FakeTerminal {
        let prompt = prompt.to_owned();
        let mut line = String::new();
        FakeTerminal::new(prompt.clone(), move |input| {
            let mut out = Vec::new();
            for &byte in input {
                match byte {
                    b'\r' | b'\n' => {
                        out.extend_from_slice(b"\r\n");
                        let command = std::mem::take(&mut line);
                        let mut words = command.split_whitespace();
                        match words.next() {
                            None => {}
                            Some("echo") => {
                                let words: Vec<&str> = words.collect();
                                out.extend_from_slice(words.join(" ").as_bytes());
                                out.extend_from_slice(b"\r\n");
                            }
                            Some("exit") => {
                                let code = words.next().and_then(|w| w.parse().ok());
                                return FakeReply {
                                    output: out,
                                    exit: Some(code.unwrap_or(0)),
                                };
                            }
                            Some("seq") => {
                                let n: u32 = words.next().and_then(|w| w.parse().ok()).unwrap_or(0);
                                for i in 1..=n {
                                    out.extend_from_slice(format!("{i}\r\n").as_bytes());
                                }
                            }
                            Some(other) => {
                                out.extend_from_slice(format!("{other}: not found\r\n").as_bytes());
                            }
                        }
                        out.extend_from_slice(prompt.as_bytes());
                    }
                    0x7f => {
                        if line.pop().is_some() {
                            out.extend_from_slice(b"\x08 \x08");
                        }
                    }
                    byte if (0x20..0x7f).contains(&byte) => {
                        line.push(char::from(byte));
                        out.push(byte);
                    }
                    _ => {}
                }
            }
            FakeReply {
                output: out,
                exit: None,
            }
        })
    }
}

type PtyProgram = Arc<dyn Fn(&ProcessCommand) -> FakeTerminal + Send + Sync>;

struct FakeTtyState {
    out: VecDeque<u8>,
    ended: bool,
    code: Option<i32>,
    input: Vec<u8>,
    sizes: Vec<(u16, u16)>,
    signals: Vec<ProcessSignal>,
    /// What [`PtyHandle::foreground`] says: set by [`MemProcesses::set_tty_foreground`].
    foreground: Vec<String>,
    /// What [`PtyHandle::reads_secret`] says: set by [`MemProcesses::set_tty_reads_secret`].
    secret: bool,
    respond: Respond,
}

struct FakeTty {
    state: Mutex<FakeTtyState>,
    changed: Condvar,
    kills: Arc<AtomicUsize>,
    running: Arc<AtomicUsize>,
}

impl FakeTty {
    fn end(&self, state: &mut FakeTtyState, code: Option<i32>) {
        if !state.ended {
            state.ended = true;
            state.code = code;
            self.running.fetch_sub(1, Ordering::SeqCst);
        }
        self.changed.notify_all();
    }
}

struct FakeTtyOutput(Arc<FakeTty>);

impl Read for FakeTtyOutput {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let tty = &self.0;
        let mut state = lock(&tty.state);
        loop {
            if !state.out.is_empty() {
                let n = buf.len().min(state.out.len());
                for (slot, byte) in buf.iter_mut().zip(state.out.drain(..n)) {
                    *slot = byte;
                }
                return Ok(n);
            }
            if state.ended {
                return Ok(0);
            }
            state = tty
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

struct FakeTtyInput(Arc<FakeTty>);

impl Write for FakeTtyInput {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let tty = &self.0;
        let mut state = lock(&tty.state);
        if state.ended {
            return Err(std::io::ErrorKind::BrokenPipe.into());
        }
        state.input.extend_from_slice(buf);
        let reply = (state.respond)(buf);
        state.out.extend(reply.output);
        if let Some(code) = reply.exit {
            tty.end(&mut state, Some(code));
        }
        tty.changed.notify_all();
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl ProcessHandle for FakeTty {
    fn kill(&self) {
        let mut state = lock(&self.state);
        if !state.ended {
            self.kills.fetch_add(1, Ordering::SeqCst);
            self.end(&mut state, None);
        }
    }

    fn wait(&self) -> Exit {
        let mut state = lock(&self.state);
        while !state.ended {
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        Exit {
            code: state.code,
            stderr: String::new(),
        }
    }
}

impl PtyHandle for FakeTty {
    fn resize(&self, cols: u16, rows: u16) -> Result<(), ProcessError> {
        lock(&self.state).sizes.push((cols, rows));
        Ok(())
    }

    fn signal(&self, signal: ProcessSignal) -> Result<(), ProcessError> {
        lock(&self.state).signals.push(signal);
        Ok(())
    }

    fn foreground(&self) -> Vec<String> {
        lock(&self.state).foreground.clone()
    }

    fn reads_secret(&self) -> Option<bool> {
        Some(lock(&self.state).secret)
    }
}

impl ProcessRunner for MemProcesses {
    fn installed(&self, command: &ProcessCommand) -> Option<bool> {
        let name = &command.program;
        Some(
            lock(&self.programs).contains_key(name)
                || lock(&self.pty_programs).contains_key(name)
                || lock(&self.piped_programs).contains_key(name),
        )
    }

    fn spawn(&self, command: &ProcessCommand) -> Result<Child, ProcessError> {
        if self.refuse.load(Ordering::SeqCst) {
            return Err(ProcessError::new(
                ProcessErrorKind::Denied,
                format!("Running {} is not allowed", command.program),
            ));
        }
        let program = lock(&self.programs).get(&command.program).cloned();
        let Some(program) = program else {
            return Err(ProcessError::new(
                ProcessErrorKind::NotFound,
                format!("Cannot run {}: no such program", command.program),
            ));
        };
        lock(&self.spawned).push(command.clone());
        let run = program(command);
        self.running.fetch_add(1, Ordering::SeqCst);
        let child = Arc::new(FakeChild {
            state: Mutex::new(FakeState {
                chunks: run.chunks.into_iter().filter(|c| !c.is_empty()).collect(),
                read: 0,
                hold: run.hold,
                killed: false,
                ended: false,
            }),
            changed: Condvar::new(),
            delay: run.delay,
            code: run.code,
            stderr: run.stderr,
            kills: self.kills.clone(),
            running: self.running.clone(),
        });
        lock(&self.children).push(child.clone());
        Ok(Child {
            output: Box::new(FakeOutput(child.clone())),
            handle: child,
        })
    }

    fn spawn_pty(&self, command: &ProcessCommand) -> Result<PtyChild, ProcessError> {
        if self.refuse.load(Ordering::SeqCst) {
            return Err(ProcessError::new(
                ProcessErrorKind::Denied,
                format!("Running {} is not allowed", command.program),
            ));
        }
        let program = lock(&self.pty_programs).get(&command.program).cloned();
        let Some(program) = program else {
            return Err(ProcessError::new(
                ProcessErrorKind::NotFound,
                format!("Cannot run {}: no such program", command.program),
            ));
        };
        lock(&self.spawned).push(command.clone());
        let FakeTerminal { start, respond } = program(command);
        self.running.fetch_add(1, Ordering::SeqCst);
        let tty = Arc::new(FakeTty {
            state: Mutex::new(FakeTtyState {
                out: start.into_iter().collect(),
                ended: false,
                code: None,
                input: Vec::new(),
                sizes: Vec::new(),
                signals: Vec::new(),
                foreground: Vec::new(),
                secret: false,
                respond,
            }),
            changed: Condvar::new(),
            kills: self.kills.clone(),
            running: self.running.clone(),
        });
        lock(&self.ttys).push(tty.clone());
        Ok(PtyChild {
            output: Box::new(FakeTtyOutput(tty.clone())),
            input: Box::new(FakeTtyInput(tty.clone())),
            handle: tty,
        })
    }

    fn spawn_piped(&self, command: &ProcessCommand) -> Result<PipedChild, ProcessError> {
        if self.refuse.load(Ordering::SeqCst) {
            return Err(ProcessError::new(
                ProcessErrorKind::Denied,
                format!("Running {} is not allowed", command.program),
            ));
        }
        let program = lock(&self.piped_programs).get(&command.program).cloned();
        let Some(program) = program else {
            return Err(ProcessError::new(
                ProcessErrorKind::NotFound,
                format!("Cannot run {}: no such program", command.program),
            ));
        };
        lock(&self.spawned).push(command.clone());
        let FakePiped {
            start,
            respond,
            exit_on_eof,
        } = program(command);
        self.running.fetch_add(1, Ordering::SeqCst);
        let pipe = Arc::new(FakePipe {
            state: Mutex::new(FakePipeState {
                out: start.into_iter().collect(),
                err: VecDeque::new(),
                ended: false,
                code: None,
                input: Vec::new(),
                input_closed: false,
                respond,
                exit_on_eof,
            }),
            changed: Condvar::new(),
            kills: self.kills.clone(),
            running: self.running.clone(),
        });
        lock(&self.pipes).push(pipe.clone());
        Ok(PipedChild {
            stdin: Box::new(FakePipeInput(pipe.clone())),
            stdout: Box::new(FakePipeOutput {
                pipe: pipe.clone(),
                stderr: false,
            }),
            stderr: Box::new(FakePipeOutput {
                pipe: pipe.clone(),
                stderr: true,
            }),
            handle: pipe,
        })
    }
}

#[cfg(test)]
mod tests {

    /// A dropped handle's program is asked to end (`SIGTERM`) and may clean up; one that
    /// does not end is killed with its group within the grace (spec/platform/processes.md#R84).
    // spec: platform/processes#R84
    #[test]
    fn a_dropped_program_is_asked_to_end_then_killed() {
        let dir = std::env::temp_dir().join(format!("edom-term-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cleaned = dir.join("cleaned");
        let script = format!(
            "trap 'echo done > {}; exit 0' TERM; echo ready; while :; do sleep 0.05; done",
            cleaned.display()
        );
        let mut child = RealProcesses
            .spawn(&ProcessCommand::new("/bin/sh").args(["-c", script.as_str()]))
            .unwrap();
        let mut first = [0; 6];
        child.output.read_exact(&mut first).unwrap();
        drop(child);
        wait_for_ending_programs(Duration::from_secs(3));
        assert!(
            (0..100).any(|_| {
                std::thread::sleep(Duration::from_millis(20));
                cleaned.exists()
            }),
            "it was killed before it could clean up"
        );
        // One that ignores the request is killed within the grace.
        let pid_file = dir.join("pid");
        let script = format!(
            "trap '' TERM; echo $$ > {}; echo ready; while :; do sleep 0.05; done",
            pid_file.display()
        );
        let mut child = RealProcesses
            .spawn(&ProcessCommand::new("/bin/sh").args(["-c", script.as_str()]))
            .unwrap();
        child.output.read_exact(&mut first).unwrap();
        let pid: i32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let started = std::time::Instant::now();
        drop(child);
        wait_for_ending_programs(Duration::from_secs(3));
        let gone = (0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(20));
            !std::process::Command::new("/bin/kill")
                .args(["-0", &pid.to_string()])
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|status| status.success())
        });
        assert!(gone, "still running");
        assert!(started.elapsed() < Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A member of the group that ignores `SIGTERM` is killed at the grace's end even when
    /// the leader ended at the `SIGTERM` (spec/platform/processes.md#R85).
    // spec: platform/processes#R85
    #[test]
    fn the_group_ends_with_its_leader() {
        let dir = std::env::temp_dir().join(format!("edom-group-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pid_file = dir.join("member");
        // The leader ends at SIGTERM; its child ignores it.
        let script = format!(
            "/bin/sh -c 'trap \"\" TERM; echo $$ > {}; while :; do sleep 0.05; done' & \
             while [ ! -s {} ]; do sleep 0.01; done; echo ready; wait",
            pid_file.display(),
            pid_file.display()
        );
        let mut child = RealProcesses
            .spawn(&ProcessCommand::new("/bin/sh").args(["-c", script.as_str()]))
            .unwrap();
        let mut first = [0; 6];
        child.output.read_exact(&mut first).unwrap();
        let member: i32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        drop(child);
        wait_for_ending_programs(Duration::from_secs(3));
        let alive = || {
            std::process::Command::new("/bin/kill")
                .args(["-0", &member.to_string()])
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|status| status.success())
        };
        let gone = (0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(20));
            !alive()
        });
        if !gone {
            let _ = std::process::Command::new("/bin/kill")
                .args(["-9", &member.to_string()])
                .status();
        }
        assert!(gone, "a member of the group ran on");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A program started with no locale in the editor's environment gets a UTF-8 one; one
    /// the owner set, or the command's own, is kept (spec/platform/processes.md#R82).
    // spec: platform/processes#R82
    #[test]
    fn a_program_gets_a_utf8_locale_when_the_editor_has_none() {
        let lang_of = |cmd: &std::process::Command| {
            cmd.get_envs()
                .find(|(name, _)| *name == "LANG")
                .and_then(|(_, value)| value.map(|v| v.to_string_lossy().into_owned()))
        };
        let none = |_: &str| None;
        let command = ProcessCommand::new("git");
        assert_eq!(
            lang_of(&std_command_in(&command, &none)).as_deref(),
            Some("en_US.UTF-8")
        );
        let owner = |name: &str| (name == "LC_CTYPE").then(|| "fr_FR.UTF-8".into());
        assert_eq!(lang_of(&std_command_in(&command, &owner)), None);
        let mut own = ProcessCommand::new("git");
        own.env.push(("LANG".into(), "C".into()));
        assert_eq!(lang_of(&std_command_in(&own, &none)).as_deref(), Some("C"));
    }
    // spec: platform/processes#R1
    #[test]
    fn an_unset_path_wins_over_a_set_one_with_relative_entries() {
        let command = super::ProcessCommand::new("ls")
            .env("PATH", "bin:/usr/bin")
            .env_remove("PATH");
        assert_eq!(super::absolute_path_only(&command), None);
        let set = super::ProcessCommand::new("ls").env("PATH", "bin:/usr/bin");
        assert_eq!(
            super::absolute_path_only(&set),
            Some(std::ffi::OsString::from("/usr/bin"))
        );
    }

    // spec: security/broker#R14
    // spec: platform/processes#R71
    #[test]
    fn relative_path_entries_are_left_out() {
        let command = ProcessCommand::new("rg").env("PATH", "/usr/bin:.:bin::/opt/x/bin");
        assert_eq!(
            absolute_path_only(&command),
            Some(std::ffi::OsString::from("/usr/bin:/opt/x/bin"))
        );
        let plain = ProcessCommand::new("rg").env("PATH", "/usr/bin:/bin");
        assert_eq!(absolute_path_only(&plain), None);
        let unset = ProcessCommand::new("rg").env_remove("PATH");
        assert_eq!(absolute_path_only(&unset), None);
    }

    use super::*;

    fn read_all(child: &mut Child) -> String {
        let mut text = String::new();
        child.output.read_to_string(&mut text).unwrap();
        text
    }

    #[test]
    fn a_scripted_program_prints_its_pieces_and_exits() {
        let processes = MemProcesses::new();
        processes.program("list", |command| {
            FakeRun::prints(format!("{}\nb\nc\n", command.args.join(" "))).in_chunks_of(2)
        });
        let access = ProcessAccess::new(Arc::new(processes));
        access.grants().allow_core(crate::grants::PICKERS, "list");
        access
            .grants()
            .allow_core(crate::grants::PICKERS, "nothing");
        let mut child = access
            .spawn(&ProcessCommand::new("list").arg("a").dir("/work"))
            .unwrap();
        assert_eq!(read_all(&mut child), "a\nb\nc\n");
        assert_eq!(
            child.handle.wait(),
            Exit {
                code: Some(0),
                stderr: String::new()
            }
        );
        let missing = access.spawn(&ProcessCommand::new("nothing")).err().unwrap();
        assert_eq!(missing.kind, ProcessErrorKind::NotFound);
    }

    // spec: platform/processes#R14
    #[test]
    fn killing_a_held_program_ends_its_output() {
        let processes = Arc::new(MemProcesses::new());
        processes.program("tail", |_| FakeRun::prints("one\n").held());
        let mut child = processes.spawn(&ProcessCommand::new("tail")).unwrap();
        let handle = child.handle.clone();
        let mut first = [0; 4];
        child.output.read_exact(&mut first).unwrap();
        assert_eq!(&first, b"one\n");
        // It prints nothing more and does not end: a reader waits.
        let reader = std::thread::spawn(move || read_all(&mut child));
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(processes.running(), 1);
        handle.kill();
        assert_eq!(reader.join().unwrap(), "");
        assert_eq!(handle.wait().code, None);
        assert_eq!((processes.kills(), processes.running()), (1, 0));
        // Killing it again changes nothing.
        handle.kill();
        assert_eq!(processes.kills(), 1);
    }

    // spec: platform/processes#R1, platform/processes#R6, security/broker#R15
    #[test]
    fn real_children_lead_their_own_session_and_git_does_not_prompt() {
        // `setsid` makes the child the leader of a new session and of a new process group:
        // its group id is its own id, and it has no controlling terminal to open.
        let script = "echo $$; /bin/ps -o pgid= -p $$; \
                      if (exec 3</dev/tty) 2>/dev/null; then echo tty; else echo none; fi; \
                      echo \"$GIT_TERMINAL_PROMPT\"";
        let check = |text: &str| {
            let lines: Vec<&str> = text.lines().map(str::trim).collect();
            assert_eq!(lines.len(), 4, "{text}");
            assert_eq!(lines[0], lines[1], "not a group of its own: {text}");
            assert_eq!(lines[2], "none", "a controlling terminal: {text}");
            if std::env::var_os("GIT_TERMINAL_PROMPT").is_none() {
                assert_eq!(lines[3], "0");
            }
        };
        let command = ProcessCommand::new("/bin/sh").args(["-c", script]);
        let mut child = RealProcesses.spawn(&command).unwrap();
        let text = read_all(&mut child);
        assert_eq!(child.handle.wait().code, Some(0));
        check(&text);
        let mut piped = RealProcesses.spawn_piped(&command).unwrap();
        let mut text = String::new();
        piped.stdout.read_to_string(&mut text).unwrap();
        check(&text);
        // A caller's own value is kept, and so is an unset.
        let mut child = RealProcesses
            .spawn(
                &ProcessCommand::new("/bin/sh")
                    .args(["-c", "echo \"${GIT_TERMINAL_PROMPT-unset} $HOME\""])
                    .env("GIT_TERMINAL_PROMPT", "1"),
            )
            .unwrap();
        assert!(read_all(&mut child).starts_with("1 "));
        let mut child = RealProcesses
            .spawn(
                &ProcessCommand::new("/bin/sh")
                    .args(["-c", "echo \"${HOME-unset}\""])
                    .env_remove("HOME"),
            )
            .unwrap();
        assert_eq!(read_all(&mut child), "unset\n");
    }

    // spec: platform/processes#R10
    #[test]
    fn installed_looks_where_the_program_would_run() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("edom-installed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("build.sh");
        std::fs::write(&script, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let plain = dir.join("notes.txt");
        std::fs::write(&plain, "").unwrap();
        let installed = |command: ProcessCommand| RealProcesses.installed(&command);
        // A relative path is looked up in the command's directory, as it would run.
        assert_eq!(
            installed(ProcessCommand::new("./build.sh").dir(&dir)),
            Some(true)
        );
        assert_eq!(
            installed(ProcessCommand::new("./missing.sh").dir(&dir)),
            Some(false)
        );
        assert_eq!(
            installed(ProcessCommand::new("./notes.txt").dir(&dir)),
            Some(false)
        );
        assert_eq!(
            installed(ProcessCommand::new(script.display().to_string())),
            Some(true)
        );
        assert_eq!(
            installed(ProcessCommand::new(plain.display().to_string())),
            Some(false)
        );
        // A name is looked up on the command's absolute `PATH` entries.
        let path = format!(".:{}", dir.display());
        assert_eq!(
            installed(ProcessCommand::new("build.sh").env("PATH", path)),
            Some(true)
        );
        assert_eq!(
            installed(ProcessCommand::new("build.sh").env("PATH", "/usr/bin")),
            Some(false)
        );
        assert_eq!(
            installed(ProcessCommand::new("sh").env_remove("PATH")),
            Some(false)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // spec: platform/processes#R87
    #[test]
    fn exec_path_is_the_project_path_then_the_install_dirs_and_finding_runs_nothing() {
        use std::os::unix::fs::PermissionsExt;
        // The places after PATH, in order, each once, relative entries dropped.
        let dirs = super::exec_path_from(
            Some(std::ffi::OsStr::new("bin:/opt/x/bin:/usr/local/bin")),
            Some(Path::new("/Users/me")),
            Some("me"),
        );
        let shown: Vec<String> = dirs.iter().map(|d| d.display().to_string()).collect();
        assert_eq!(
            shown,
            [
                "/opt/x/bin",
                "/usr/local/bin",
                "/run/current-system/sw/bin",
                "/etc/profiles/per-user/me/bin",
                "/Users/me/.nix-profile/bin",
                "/nix/var/nix/profiles/default/bin",
                "/opt/homebrew/bin",
                "/Users/me/.cargo/bin",
            ]
        );
        // No home and no user: those entries are left out, never made relative.
        let bare = super::exec_path_from(None, None, Some("a/b"));
        assert!(bare.iter().all(|d| d.is_absolute()));
        assert!(!bare
            .iter()
            .any(|d| d.to_string_lossy().contains("per-user")));

        // A project whose environment puts its own directory first on PATH.
        struct Env(String);
        impl ProjectEnv for Env {
            fn env_for(
                &self,
                _: &Path,
                wait: Option<Duration>,
                _: &ProcessAccess,
            ) -> Option<Arc<EnvChanges>> {
                assert!(wait.is_none(), "finding a program never waits");
                Some(Arc::new(vec![("PATH".to_owned(), Some(self.0.clone()))]))
            }
            fn status(&self, _: &Path) -> Option<ProjectEnvStatus> {
                None
            }
            fn loading(&self, _: &Path) -> bool {
                false
            }
        }
        let tools = std::env::temp_dir().join(format!("edom-exec-path-{}", std::process::id()));
        std::fs::create_dir_all(&tools).unwrap();
        let tool = tools.join("edom-test-tool");
        std::fs::write(&tool, "#!/bin/sh\nexit 3\n").unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(tools.join("edom-test-text"), "").unwrap();
        let processes = Arc::new(MemProcesses::new());
        let mut access = ProcessAccess::new(processes.clone());
        access.set_project_envs(Some(Arc::new(Env(format!("relative:{}", tools.display())))));
        let project = Path::new("/somewhere/project");
        assert_eq!(access.exec_path(Some(project)).first(), Some(&tools));
        assert_eq!(
            access.executable_find("edom-test-tool", Some(project)),
            Some(tool.clone())
        );
        // Not executable, a path, or not a name: nothing.
        assert_eq!(
            access.executable_find("edom-test-text", Some(project)),
            None
        );
        for name in [
            "",
            ".",
            "..",
            "x/edom-test-tool",
            &tool.display().to_string(),
        ] {
            assert_eq!(access.executable_find(name, Some(project)), None, "{name}");
        }
        // Without a directory, the editor's PATH: the project's is not consulted.
        assert_ne!(access.exec_path(None).first(), Some(&tools));
        // A directory on a host has nothing here.
        assert!(access
            .exec_path(Some(Path::new("/ssh:me@devbox:/home/me")))
            .is_empty());
        // Nothing was run.
        assert!(processes.spawned().is_empty());
        let _ = std::fs::remove_dir_all(&tools);
    }

    // spec: platform/processes#R3, security/broker#R12
    #[test]
    fn a_command_may_say_not_to_wait_for_the_project_environment() {
        struct Env(Mutex<Vec<Option<Duration>>>);
        impl ProjectEnv for Env {
            fn env_for(
                &self,
                _: &Path,
                wait: Option<Duration>,
                _: &ProcessAccess,
            ) -> Option<Arc<EnvChanges>> {
                self.0.lock().unwrap().push(wait);
                None
            }
            fn status(&self, _: &Path) -> Option<ProjectEnvStatus> {
                None
            }
            fn loading(&self, _: &Path) -> bool {
                true
            }
        }
        let env = Arc::new(Env(Mutex::new(Vec::new())));
        let mut access = ProcessAccess::new(Arc::new(MemProcesses::new()));
        access.set_project_envs(Some(env.clone()));
        let command = ProcessCommand::new("git").dir("/somewhere/project");
        let _ = access.spawn(&command);
        let _ = access.spawn(&command.without_env_wait());
        assert_eq!(*env.0.lock().unwrap(), [Some(PROJECT_ENV_WAIT), None]);
    }

    // spec: platform/processes#R4, platform/processes#R9, platform/processes#R14
    #[test]
    fn real_programs_run_print_fail_and_die() {
        let run = |command: ProcessCommand| {
            let mut child = RealProcesses.spawn(&command).unwrap();
            let text = read_all(&mut child);
            (text, child.handle.wait())
        };
        let (text, exit) =
            run(ProcessCommand::new("/bin/sh").args(["-c", "echo out; echo err >&2"]));
        assert_eq!(text, "out\n");
        assert_eq!(
            exit,
            Exit {
                code: Some(0),
                stderr: "err\n".to_owned()
            }
        );
        let (text, exit) = run(ProcessCommand::new("/bin/sh")
            .args(["-c", "pwd; exit 3"])
            .dir("/"));
        assert_eq!((text.as_str(), exit.code), ("/\n", Some(3)));

        let missing = RealProcesses
            .spawn(&ProcessCommand::new("edom-no-such-program"))
            .err()
            .unwrap();
        assert_eq!(missing.kind, ProcessErrorKind::NotFound);

        // A program that would run for a minute is stopped at once.
        let mut child = RealProcesses
            .spawn(&ProcessCommand::new("/bin/sh").args(["-c", "echo started; exec sleep 60"]))
            .unwrap();
        let mut first = [0; 8];
        child.output.read_exact(&mut first).unwrap();
        let started = std::time::Instant::now();
        child.handle.kill();
        assert_eq!(read_all(&mut child), "");
        assert_eq!(child.handle.wait().code, None);
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    /// The runners here and this machine's terminal daemon refuse a command whose
    /// directory names a host, whoever hands it to them (remote-files R174, D64).
    // spec: platform/remote-files#R174
    #[test]
    fn a_command_on_a_host_never_runs_here() {
        let remote = ProcessCommand::new("git").dir("/ssh:me@devbox:/home/me/repo");
        let real = RealProcesses;
        let said = |error: ProcessError| {
            assert_eq!(error.kind, ProcessErrorKind::Denied);
            error.message
        };
        assert!(said(real.spawn(&remote).err().unwrap()).contains("another machine"));
        assert!(said(real.spawn_piped(&remote).err().unwrap()).contains("another machine"));
        assert!(said(
            real.spawn_pty(&remote.clone().on_pty(80, 24))
                .err()
                .unwrap()
        )
        .contains("another machine"));
        assert_eq!(real.installed(&remote), None);
        // Nor is it handed to the terminal daemon here.
        let access = ProcessAccess::new(Arc::new(MemProcesses::new()));
        access.grants().allow_core(crate::grants::TERMINAL, "git");
        access.grants().allow_core(crate::grants::PICKERS, "git");
        let refused = access.prepare_pty(&remote).err().unwrap();
        assert!(
            refused
                .message
                .contains("not in this machine's terminal daemon"),
            "{}",
            refused.message
        );
        // Without a runner for hosts, the choke point refuses it too.
        let refused = access.spawn(&remote).err().unwrap();
        assert!(
            refused.message.contains("another machine"),
            "{}",
            refused.message
        );
    }
}
