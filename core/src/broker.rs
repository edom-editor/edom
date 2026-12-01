//! The capability broker (invariant 4, decision 0147): the one place every access the
//! editor makes outside itself goes through, whoever asks (the core, a native package, the
//! Lisp's requests, a remote-control client).
//!
//! - **Files** ([`crate::fs::FileAccess`]): every file read, written, listed or watched.
//! - **The network** ([`crate::net::NetAccess`]): every fetch and connection, made as a
//!   principal and held to its hosts.
//! - **Programs** ([`crate::process::ProcessAccess`]): every program started, after the
//!   trust check (a directory's code runs only once the owner trusts it,
//!   [`crate::trust`]), the grants check ([`crate::grants`]) and the host's policy.
//! - **Secrets** ([`crate::secrets::Secrets`]): the front end's store (the Keychain in the
//!   app), an in-memory one until it gives one.
//! - **The waker** ([`BackgroundWaker`]): the front end's way to wake the editor from
//!   another thread, which work handed off the editor's thread calls when it has a result.
//!
//! What the owner has said is here too: the directories trusted and the trust file, the
//! grants and the grants file, and the questions about either waiting to be asked.
//!
//! The editor owns one ([`crate::Editor::broker`]); a package reads it through `Ed::broker`. The
//! accesses are cheap to clone (each is a handle on shared state), so work on another
//! thread takes a copy and is held to the same checks. Only the editor changes what the
//! broker reaches through (a test's file system, the app's fetcher): front ends call the
//! `Editor::set_*` functions, which come here.

use std::sync::Arc;

use crate::browse::BackgroundWaker;
use crate::fs::{FileAccess, FileSystem, RealFs};
use crate::grants::{GrantAsks, Grants};
use crate::net::{Fetcher, NetAccess, RealNet};
use crate::process::{Principal, ProcessAccess, ProcessCommand, ProcessPolicy, ProcessRunner};
use crate::process::{ProjectEnv, RealProcesses};
use crate::secrets::{MemSecrets, Secrets};
use crate::trust::{Trust, TrustAsks};

/// The capability broker: see the module's description.
pub struct Broker {
    files: FileAccess,
    net: NetAccess,
    processes: ProcessAccess,
    secrets: Arc<dyn Secrets>,
    waker: Option<BackgroundWaker>,
    /// Where the trusted directories are kept and the questions about trust waiting.
    pub(crate) trust_asks: TrustAsks,
    /// Where the grants are kept and the questions about them.
    pub(crate) grant_asks: GrantAsks,
    /// The libraries approved to run as the owner, and the questions about them
    /// (spec/security/principals.md#R72).
    pub(crate) libraries: crate::library_approval::LibraryApprovals,
}

impl Default for Broker {
    fn default() -> Broker {
        let files = FileAccess::new(Arc::new(RealFs));
        let broker = Broker {
            net: NetAccess::new(Arc::new(RealNet), files.clone()),
            processes: ProcessAccess::new(Arc::new(RealProcesses)),
            files,
            secrets: Arc::new(MemSecrets::new()),
            waker: None,
            trust_asks: TrustAsks::default(),
            grant_asks: GrantAsks::default(),
            libraries: Default::default(),
        };
        // Trusted directories are compared as the editor's file system resolves them.
        broker.trust().set_files(broker.files.clone());
        broker
    }
}

impl Broker {
    /// The file system choke point.
    pub fn files(&self) -> &FileAccess {
        &self.files
    }

    /// The network choke point.
    pub fn net(&self) -> &NetAccess {
        &self.net
    }

    /// The process choke point: a copy starts programs under the same checks, on any
    /// thread.
    pub fn processes(&self) -> &ProcessAccess {
        &self.processes
    }

    /// The directories the owner trusts.
    pub fn trust(&self) -> &Trust {
        self.processes.trust()
    }

    /// What every principal may run, fetch and open.
    pub fn grants(&self) -> &Grants {
        self.processes.grants()
    }

    /// Where the owner's secrets are kept.
    pub fn secrets(&self) -> Arc<dyn Secrets> {
        self.secrets.clone()
    }

    /// The way to wake the editor from another thread, once the front end gave one.
    pub fn waker(&self) -> Option<BackgroundWaker> {
        self.waker.clone()
    }

    /// Whether `principal` may run `program` now: the grants check and the host's policy,
    /// without starting anything.
    pub fn may_run(&self, principal: &Principal, program: &str) -> bool {
        self.processes
            .check(&ProcessCommand::new(program), principal)
            .is_ok()
    }

    // ----- what the editor changes ---------------------------------------------------------

    /// Reach files through `fs` from now on: `file:` URLs and trust's resolution of paths
    /// too.
    pub(crate) fn set_file_system(&mut self, fs: Arc<dyn FileSystem>) {
        self.files = FileAccess::new(fs);
        self.net.set_files(self.files.clone());
        self.trust().set_files(self.files.clone());
    }

    /// Fetch `http:` and `https:` URLs through `fetcher` from now on.
    pub(crate) fn set_fetcher(&mut self, fetcher: Arc<dyn Fetcher>) {
        self.net.set_fetcher(fetcher);
    }

    /// Run programs through `runner` from now on, under the same checks.
    pub(crate) fn set_process_runner(&mut self, runner: Arc<dyn ProcessRunner>) {
        self.processes = self.processes.with_runner(runner);
    }

    /// Run commands whose directory is on a host through `runner` (remote files' exec).
    pub(crate) fn set_remote_runner(&mut self, runner: Option<Arc<dyn ProcessRunner>>) {
        self.processes.set_remote_runner(runner);
    }

    /// Put every program to `policy` before it runs (`None`: allow all).
    pub(crate) fn set_process_policy(&mut self, policy: Option<ProcessPolicy>) {
        self.processes.set_policy(policy);
    }

    /// Give every program the environment `provider` computes for its directory.
    pub(crate) fn set_project_envs(&mut self, provider: Option<Arc<dyn ProjectEnv>>) {
        self.processes.set_project_envs(provider);
    }

    pub(crate) fn set_secrets(&mut self, secrets: Arc<dyn Secrets>) {
        self.secrets = secrets;
    }

    pub(crate) fn set_waker(&mut self, waker: BackgroundWaker) {
        self.waker = Some(waker);
    }

    /// Start programs for `principal` from now on (a guarded package, remote control;
    /// `None`: the owner) and return whom they were started for before: each then needs
    /// that principal's process grant too (SEC-0091,
    /// [`ProcessAccess::set_on_behalf`]). Copies taken meanwhile keep it.
    pub(crate) fn set_on_behalf(&mut self, principal: Option<String>) -> Option<String> {
        self.processes.set_on_behalf(principal)
    }

    /// The other principals of the chain programs are started in from now on, each of
    /// which must be allowed them too ([`ProcessAccess::set_chain`]); returns the ones
    /// before.
    pub(crate) fn set_chain(&mut self, chain: Vec<String>) -> Vec<String> {
        self.processes.set_chain(chain)
    }
}
