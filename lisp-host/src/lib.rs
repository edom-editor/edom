//! The Lisp host: spawns and supervises the Racket runtime, frames the protocol
//! (docs/reference/protocol.md), applies invoke deadlines and maps Lisp requests onto core transactions.
//! Every request reaches the core through the binding generated from the catalogue,
//! `edom_api::host::dispatch` (decision 0189); `tests/dispatch.rs` holds the host to it.
//!
//! The types and signatures exported here are the contract the shell, the bench and
//! tests/integration build on.
//!
//! Threads: the thread that owns the [`Editor`](edom_core::Editor) calls [`LispHost::invoke`]
//! and [`LispHost::pump`] and is the only one that touches the editor. A reader thread decodes
//! incoming frames into a bounded queue and calls the [`Waker`]; a writer thread sends queued
//! replies. See `docs/design/decisions/lisp-host.md`.

#[cfg(test)]
mod boundary_tests;
mod child;
mod conn;
#[cfg(test)]
mod connection_matrix_tests;
mod host;
pub mod route;
pub mod sandbox;
mod sandboxed;
mod session;
pub mod testing;

use std::fmt;
use std::path::PathBuf;
use std::process::ExitStatus;
use std::sync::Arc;
use std::time::Duration;

use edom_core::{InvokeId, WireError};

pub use host::{LispHost, StartingHost};
pub use route::{Role, SANDBOX_ID_BASE};
pub use session::{Reconfigure, SandboxState, Session, SessionOutcome, StartingSession};

/// Error kind of invokes that fail because the runtime's connection is gone. Host-side only;
/// it never goes on the wire.
pub const LISP_DEAD: &str = "lisp-dead";
/// Error kind of invokes in a session that has no Lisp runtime. Host-side only.
pub const NO_LISP: &str = "no-lisp";

/// How deep Lisp commands may nest through `run-command` (docs/reference/protocol.md §7): a Lisp
/// command a key ran may run a Lisp command that runs another, and so on, this many times.
/// A `run-command` that would go deeper is refused with the error kind `too-deep`. Native
/// commands do not count: they return before the request is answered.
pub const MAX_COMMAND_DEPTH: u32 = 8;

/// The runtime's default init file, below the root: edom's own commands.
pub const DEFAULT_INIT: &str = "lisp/init/main.rkt";

/// Example commands, below the root, that the tests and the bench load after
/// [`DEFAULT_INIT`] and the app never does: `upcase-word-at-point` on `C-c u` in the control Lisp,
/// commands in elisp-lite over s.el and dash.el (which must be fetched first), and the
/// page commands' `C-c` keys (decision 0129).
pub const EXAMPLE_INIT: &str = "lisp/examples/main.rkt";

/// How to start the Lisp runtime.
#[derive(Debug, Clone)]
pub struct HostConfig {
    /// Repository root; `<root>/lisp` holds the Racket collections.
    pub root: PathBuf,
    /// The `racket` executable (looked up on `PATH` when relative).
    pub racket: PathBuf,
    /// Init files passed as `--init`, loaded with the owner's rights: edom's own and the
    /// owner's. Empty means the runtime's default ([`DEFAULT_INIT`]).
    pub init_files: Vec<PathBuf>,
    /// Packages passed as `--package`, loaded after the init files under the runtime's
    /// guard: no network, files only in their own directory, no unsafe operations, unless
    /// the owner grants more (SEC-0070).
    pub packages: Vec<PathBuf>,
    /// The owner's configuration directory (`~/.edom`, links resolved) and every file of
    /// it the host checked, with its SHA-256 (decision 0035): the runtime loads from that
    /// directory only these files, and only while their bytes still hash so.
    pub owner_dir: Option<PathBuf>,
    pub owner_files: Vec<(PathBuf, String)>,
    /// Where the runtime keeps the compiled forms of the owner's files, keyed by their
    /// digests (`--owner-cache`, decision 0052); a directory the host checked
    /// ([`edom_core::prepare_init_cache`]). `None` compiles them at every start.
    pub owner_cache: Option<PathBuf>,
    /// How long to wait for `ready`.
    pub startup_timeout: Duration,
    /// Budget for each `invoke` before it is moved to the background.
    pub invoke_budget: Duration,
    /// The sandbox of guarded packages (SEC-0150): with it, a session ([`Session`]) runs
    /// the `--package` files and the packages `use-package` fetched in a second runtime
    /// confined by Seatbelt, through `sandbox-exec` and connected by its stdin, and never
    /// outside it (spec/security/broker.md#R49, R62). `None`: one runtime, as before, whose
    /// guarded code is held to R103's languages. [`LispHost::start`] alone starts its one
    /// runtime confined when this is set (the spike's use).
    pub sandbox: Option<sandbox::Sandbox>,
    /// The program a package in another language runs as (decision 0193): with it, this
    /// runtime is that program, started under its own profile in the sandbox, not Racket.
    /// Set by a session for such a package's runtime alone.
    pub program: Option<sandbox::ProgramLaunch>,
}

impl HostConfig {
    /// Load the owner's init file after edom's own, with the files of its directory the
    /// host checked ([`edom_core::find_owner_init`], decision 0035).
    pub fn with_owner_init(mut self, owner: &edom_core::OwnerInit) -> HostConfig {
        self.init_files = vec![self.root.join(DEFAULT_INIT), owner.init.clone()];
        self.owner_dir = Some(owner.dir.clone());
        self.owner_files = owner.files.clone();
        self
    }

    /// Keep the compiled forms of the owner's files in `dir` (decision 0052).
    pub fn with_owner_cache(mut self, dir: Option<PathBuf>) -> HostConfig {
        self.owner_cache = dir;
        self
    }

    pub fn new(root: impl Into<PathBuf>) -> HostConfig {
        HostConfig {
            root: root.into(),
            racket: PathBuf::from("racket"),
            init_files: Vec::new(),
            packages: Vec::new(),
            owner_dir: None,
            owner_files: Vec::new(),
            owner_cache: None,
            startup_timeout: Duration::from_secs(60),
            invoke_budget: Duration::from_millis(4),
            sandbox: None,
            program: None,
        }
    }
}

#[derive(Debug)]
pub enum HostError {
    /// The runtime process, its socket or the host's threads could not be set up.
    Spawn(std::io::Error),
    /// The runtime process exited before it connected.
    Exited(ExitStatus),
    /// The peer did not complete the handshake (wrong version, timeout, early close).
    Handshake(String),
    /// The connection is closed.
    Closed,
    Protocol(String),
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HostError::Spawn(e) => write!(f, "could not start the Lisp runtime: {e}"),
            HostError::Exited(status) => {
                write!(f, "the Lisp runtime exited during startup ({status})")
            }
            HostError::Handshake(why) => write!(f, "Lisp handshake failed: {why}"),
            HostError::Closed => f.write_str("the Lisp connection is closed"),
            HostError::Protocol(why) => write!(f, "protocol error: {why}"),
        }
    }
}

impl std::error::Error for HostError {}

/// How an `invoke` ended from the input loop's point of view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvokeOutcome {
    /// `done (ok)` arrived within the budget.
    Done,
    /// `done (error ...)` arrived within the budget, or the invoke could not be sent.
    Failed(WireError),
    /// The deadline passed; the command keeps running and is served by [`LispHost::pump`].
    Background(InvokeId),
    /// The command waits for the owner to answer a prompt it opened (decision 0075). Its
    /// budget stands still meanwhile; once the prompt is answered [`LispHost::resume`]
    /// waits for it again for what is left of the budget.
    Prompting(InvokeId),
}

/// One garbage collection reported by the Lisp runtime (`gc-pause`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GcPause {
    pub micros: u64,
    pub major: bool,
}

/// Called from the host's threads whenever a frame arrives or the connection closes, so an
/// event loop can wake and pump. It must be cheap and must not block.
pub type Waker = Arc<dyn Fn() + Send + Sync>;
