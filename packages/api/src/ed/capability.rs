//! Capabilities: one facade per capability of the broker (files, the network, programs,
//! secrets, trust; never the grants, which are the owner's), and the front end's services.

use super::*;

/// # Capabilities
///
/// One facade per capability of the broker (files, the network, programs, secrets, the
/// trusted directories), never the broker whole nor the grants (spec/packages/api.md#R49),
/// and the front end's services.
impl Ed<'_> {
    /// The file system, through the broker's choke point (spec/packages/api.md#R49): every
    /// file a package reads, writes, lists or watches, held to the file powers of the
    /// package whose code runs (decision 0187, spec/packages/model.md#R21). A copy keeps
    /// to them on any thread.
    pub fn files(&self) -> crate::fs::FileAccess {
        let core = self.core();
        let held = core.native_package_now().and_then(|p| core.package_held(p));
        core.broker().files().held_by(held)
    }

    /// The network, through the broker's choke point: fetches and connections made as a
    /// principal and held to its hosts (R49), and to the network powers of the package
    /// whose code runs (decision 0187). A copy keeps to them on any thread.
    pub fn net(&self) -> crate::net::NetAccess {
        let core = self.core();
        let held = core.native_package_now().and_then(|p| core.package_held(p));
        core.broker().net().held_by(held)
    }

    /// Open a JSON-RPC connection to `endpoint` speaking `framing`, woken through
    /// [`Ed::waker`] when something arrives (spec/packages/model.md#R66). A socket goes
    /// through the network's check; a child is one [`Ed::processes`] started with pipes.
    pub fn rpc_connect(
        &self,
        endpoint: crate::jsonrpc::Endpoint,
        framing: crate::jsonrpc::Framing,
    ) -> crate::jsonrpc::Rpc {
        self.net().rpc_connect(endpoint, framing, self.waker())
    }

    /// The process choke point (R49): programs started as the package's own principal,
    /// `Principal::Core(NAME)`, each held to the programs its manifest lists and the
    /// owner's trust. A copy starts programs under the same checks on any thread.
    pub fn processes(&self) -> &crate::ProcessAccess {
        self.core().broker().processes()
    }

    /// Whether the package's principal `principal` may run `program` now, without
    /// starting anything.
    pub fn may_run(&self, principal: &crate::process::Principal, program: &str) -> bool {
        self.core().broker().may_run(&(*principal).into(), program)
    }

    /// The owner's secrets (the Keychain in the app).
    pub fn secrets(&self) -> Arc<dyn crate::secrets::Secrets> {
        self.core().broker().secrets()
    }

    /// The directories the owner trusts, to read (R49): whether one is, was declined,
    /// and how a path resolves. Trusting is the owner's ([`Ed::trusted_or_ask`]).
    pub fn trust(&self) -> &crate::Trust {
        self.core().broker().trust()
    }

    /// The way to wake the editor from another thread, once the front end gave one.
    pub fn waker(&self) -> Option<crate::BackgroundWaker> {
        self.core().broker().waker()
    }

    /// The principal of the request the code running now serves (API 30,
    /// spec/security/principals.md#R76): the owner with the proof of it (a front-end
    /// event's, his runtime's, or read again), a guarded package, remote control, nobody
    /// (`Principal::Unknown`), or edom by itself (`Principal::Core`) where the core calls a
    /// package with no request behind it (`BackgroundPoll`, `Waker`, a process's or a
    /// job's callback, a timer's `TrustChanged`). A package that keeps work to do later
    /// for whoever asked (a command that waits for trust) keeps this with the work and
    /// runs the work with [`Ed::run_command_as`] (spec/packages/api.md#R48).
    pub fn principal(&self) -> crate::principal::Principal {
        self.core().principal().clone()
    }
}
