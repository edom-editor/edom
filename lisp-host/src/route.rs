//! What the editor queues for the Lisp runtimes, split between them (SEC-0150, SEC-0170).
//!
//! A session runs the owner's runtime and, when the sandbox is on, sandboxed runtimes for
//! the guarded packages the host loads: one the packages without powers share
//! (spec/security/broker.md#R62), one for each package with powers
//! (spec/security/principals.md#R73), and remote control's eval runtime (R71). Each is a
//! [`LispHost`](crate::LispHost) of its own; the editor knows one "Lisp runtime" and queues
//! for it hooks' runs, prompts' answers, process output, grants, settings, advice state and
//! transactions. Whichever host drains such a queue first drains it here, into a queue per
//! runtime, and takes its own share:
//!
//! - ids (hook handlers and timers, advice, the requests of prompts) are each runtime's
//!   from its base ([`Role::id_base`]), the runtime numbering its own from there
//!   (`--id-base`);
//! - a process's output and end go to the runtime that started it;
//! - a grant goes to the runtime that holds the package;
//! - settings go to the owner's runtime, and to the runtime of the package that defined
//!   each; transactions to each runtime that asked for them.
//!
//! A host made alone ([`Mail::alone`]: one runtime, fake peers) takes straight from the editor.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use edom_core::{
    BufferId, Editor, Grant, InvokeId, LispHookCall, ProcessEvent, RemoteInvocation, TxnSummary,
    Value, WireError,
};
use edom_protocol::{ProcessId, RequestId};

/// The first id the shared sandboxed runtime gives its hook handlers, advice and requests,
/// and the first invoke id its host gives: every such id from it up to [`EVAL_ID_BASE`] is
/// the sandbox's, below it the owner's (spec/security/broker.md#R64).
pub const SANDBOX_ID_BASE: u64 = 1 << 40;

/// The first id of remote control's eval runtime (spec/security/principals.md#R71): ids
/// from it up to [`POWERED_ID_BASE`] are that runtime's.
pub const EVAL_ID_BASE: u64 = 1 << 41;

/// The first id of the first sandboxed runtime of a package with powers
/// (spec/security/principals.md#R73): each such runtime has [`POWERED_ID_SPAN`] ids of its
/// own from `POWERED_ID_BASE + slot * POWERED_ID_SPAN`, its slot never given to another in
/// the session, so that an id a runtime that ended handed out never names another's.
pub const POWERED_ID_BASE: u64 = 1 << 42;

/// How many ids each runtime of a package with powers has.
pub const POWERED_ID_SPAN: u64 = 1 << 36;

/// How many runtimes of packages with powers a session may start, one after another, in
/// all: their ids stay below 2^53.
pub const MAX_POWERED_SLOTS: u32 = 1 << 16;

/// Which runtime a connection is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Role {
    /// The owner's runtime: init files, edom's own Lisp, the Elisp libraries the owner
    /// approved by their content (spec/security/principals.md#R70). Not sandboxed, and
    /// holding no guarded code: every request on its connection is the owner's (R69).
    Owner,
    /// The sandboxed runtime the guarded packages without powers share
    /// (spec/security/broker.md#R62, principals R73).
    Sandbox,
    /// Remote control's `eval` (spec/security/principals.md#R71): sandboxed as the guarded
    /// packages' runtime is, its own connection, every request on it remote control's.
    Eval,
    /// The sandboxed runtime of one package with powers, by its slot
    /// (spec/security/principals.md#R73): every request on its connection is that
    /// package's.
    Powered(u32),
}

impl Role {
    /// The first id this runtime numbers its requests, handlers and invokes from.
    pub fn id_base(self) -> u64 {
        match self {
            Role::Owner => 0,
            Role::Sandbox => SANDBOX_ID_BASE,
            Role::Eval => EVAL_ID_BASE,
            Role::Powered(slot) => POWERED_ID_BASE + u64::from(slot) * POWERED_ID_SPAN,
        }
    }

    /// Whether this runtime is confined by the OS (every one but the owner's).
    pub fn sandboxed(self) -> bool {
        self != Role::Owner
    }

    /// Whether this runtime holds guarded packages: the shared sandbox, or a package with
    /// powers alone.
    pub fn holds_packages(self) -> bool {
        matches!(self, Role::Sandbox | Role::Powered(_))
    }

    /// The runtime an id (a handler's, an advice's, a request's) belongs to.
    pub fn of_id(id: u64) -> Role {
        if id >= POWERED_ID_BASE {
            let slot = (id - POWERED_ID_BASE) / POWERED_ID_SPAN;
            Role::Powered(u32::try_from(slot).unwrap_or(u32::MAX))
        } else if id >= EVAL_ID_BASE {
            Role::Eval
        } else if id >= SANDBOX_ID_BASE {
            Role::Sandbox
        } else {
            Role::Owner
        }
    }

    /// Whether `id` is one this runtime may name.
    pub fn owns_id(self, id: u64) -> bool {
        Role::of_id(id) == self
    }
}

/// An editor-side id (`i64`, as the editor keeps handlers) as the wire's.
fn wire_id(id: i64) -> u64 {
    u64::try_from(id).unwrap_or(0)
}

/// How a forwarded command or function ended: the request it answers, the result (its
/// value), the buffer reported, and whether it was a function (a `call`, answered with the
/// value alone).
type ForwardDone = (RequestId, Result<Value, WireError>, BufferId, bool);

/// What waits for one runtime to take it.
#[derive(Default)]
struct Queues {
    hooks: Vec<LispHookCall>,
    answers: Vec<(u64, Result<String, WireError>)>,
    advice: Option<Vec<i64>>,
    changes: Vec<TxnSummary>,
    process_events: Vec<ProcessEvent>,
    grants: Vec<(Grant, bool)>,
    settings: Vec<(String, Value)>,
    /// It asked for every transaction (after-change).
    tracking: bool,
    /// Its host's writer is full: process output stays with the editor, whose readers
    /// are then held, while any runtime's is (lisp/runtime.md R54, R21 of processes).
    congested: bool,
    /// How the commands it forwarded ended, for the requests each answers.
    forward_done: Vec<ForwardDone>,
}

#[derive(Default)]
struct Shared {
    /// The runtimes there to take their queues: one that never started or has ended is
    /// not here, is sent nothing more, and nothing is kept for it.
    queues: HashMap<Role, Queues>,
    /// The processes a sandboxed runtime started and has not been told ended, and which.
    sandbox_processes: HashMap<ProcessId, Role>,
    /// The packages each sandboxed runtime holds.
    sandbox_packages: HashMap<String, Role>,
    /// The Lisp commands a sandboxed runtime defined: their invokes go to it.
    sandbox_commands: HashMap<String, Role>,
    /// The functions a sandboxed runtime defined (decision 0184): their calls go to it.
    sandbox_functions: HashMap<String, Role>,
    /// The packages a sandboxed runtime has loaded since the session last asked: the
    /// owner's runtime runs the init files' `#:config` for each.
    sandbox_loaded: Vec<String>,
    /// `run-command`s of one runtime of a command of another's, not yet sent there.
    forwards: Vec<Forward>,
}

impl Shared {
    /// The queues of `role`, if it is there.
    fn of(&mut self, role: Role) -> Option<&mut Queues> {
        self.queues.get_mut(&role)
    }

    /// The runtimes there, in a fixed order.
    fn roles(&self) -> Vec<Role> {
        let mut roles: Vec<Role> = self.queues.keys().copied().collect();
        roles.sort();
        roles
    }

    fn take<T>(&mut self, role: Role, field: impl FnOnce(&mut Queues) -> &mut Vec<T>) -> Vec<T> {
        self.of(role)
            .map(|q| std::mem::take(field(q)))
            .unwrap_or_default()
    }
}

/// A `run-command` that one runtime's command made of a Lisp command another runtime
/// defined (SEC-0150): it runs there, as the invoke it serves would, and the request is
/// answered in the runtime that made it once it is done.
pub(crate) struct Forward {
    /// It is a function's `call` (protocol 26), not a `run-command`: the invoke runs the
    /// function, and the request is answered with its value.
    pub(crate) function: bool,
    /// The class a function's work is held to (for a command, its declared one).
    pub(crate) effect: Option<edom_core::Effect>,
    /// The runtime that runs it, and the one whose request it answers.
    pub(crate) to: Role,
    pub(crate) from: Role,
    pub(crate) request: RequestId,
    pub(crate) invocation: RemoteInvocation,
    /// The invoke a key started, whose undo step it joins, and how deep it is.
    pub(crate) root: InvokeId,
    pub(crate) depth: u32,
    pub(crate) deadline_ms: u64,
    /// The buffer whose revision the answer reports.
    pub(crate) buffer: BufferId,
    /// The principal it runs for: the one that began the chain, or `None` (the owner).
    pub(crate) principal: Option<String>,
    /// The other principals of that chain (spec/security/principals.md#R62).
    pub(crate) chain: Vec<String>,
}

/// One side of a session's queues, for tests that make several hosts over fake peers
/// ([`LispHost::from_stream_as`](crate::LispHost::from_stream_as)).
#[doc(hidden)]
pub struct MailSide(pub(crate) Mail);

impl MailSide {
    /// Another side of the same queues, for runtime `role`, there from now on.
    #[doc(hidden)]
    pub fn side(&self, role: Role) -> MailSide {
        let side = self.0.side(role);
        side.join();
        MailSide(side)
    }
}

/// The owner's and the sandbox's sides of one set of queues.
#[doc(hidden)]
pub fn mail_pair() -> (MailSide, MailSide) {
    let (owner, sandbox) = Mail::pair();
    (MailSide(owner), MailSide(sandbox))
}

/// A host's side of the queues: its role and the shared state, or nothing to share.
#[derive(Clone)]
pub(crate) struct Mail {
    role: Role,
    shared: Option<Arc<Mutex<Shared>>>,
}

impl Mail {
    /// A host that is the only runtime: it takes straight from the editor.
    pub(crate) fn alone() -> Mail {
        Mail {
            role: Role::Owner,
            shared: None,
        }
    }

    /// The owner's and the sandbox's sides of one set of queues.
    pub(crate) fn pair() -> (Mail, Mail) {
        let mut shared = Shared::default();
        shared.queues.insert(Role::Owner, Queues::default());
        shared.queues.insert(Role::Sandbox, Queues::default());
        let shared = Arc::new(Mutex::new(shared));
        (
            Mail {
                role: Role::Owner,
                shared: Some(Arc::clone(&shared)),
            },
            Mail {
                role: Role::Sandbox,
                shared: Some(shared),
            },
        )
    }

    /// Another side of the same queues, for runtime `role` (remote control's eval, a
    /// package with powers). It takes its queues once it [`Mail::join`]s.
    pub(crate) fn side(&self, role: Role) -> Mail {
        Mail {
            role,
            shared: self.shared.clone(),
        }
    }

    /// This runtime has started: its queues are kept from now on.
    pub(crate) fn join(&self) {
        if let Some(mut shared) = self.lock() {
            shared.queues.entry(self.role).or_default();
        }
    }

    /// This runtime is gone (it did not start, or it ended): nothing more is kept for it.
    pub(crate) fn leave(&self) {
        self.leave_role(self.role);
    }

    /// Runtime `role` is gone.
    pub(crate) fn leave_role(&self, role: Role) {
        if let Some(mut shared) = self.lock() {
            shared.queues.remove(&role);
        }
    }

    pub(crate) fn role(&self) -> Role {
        self.role
    }

    /// Whether another runtime shares the editor.
    pub(crate) fn shared(&self) -> bool {
        self.shared.is_some()
    }

    fn lock(&self) -> Option<MutexGuard<'_, Shared>> {
        self.shared
            .as_ref()
            .map(|s| s.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
    }

    /// The events fired for this runtime's handlers.
    pub(crate) fn take_lisp_hooks(&self, editor: &mut Editor) -> Vec<LispHookCall> {
        let Some(mut shared) = self.lock() else {
            return editor.take_lisp_hooks();
        };
        for call in editor.take_lisp_hooks() {
            let mut by_role: HashMap<Role, Vec<i64>> = HashMap::new();
            for handler in &call.handlers {
                by_role
                    .entry(Role::of_id(wire_id(*handler)))
                    .or_default()
                    .push(*handler);
            }
            for (role, handlers) in by_role {
                if let Some(queues) = shared.of(role) {
                    queues.hooks.push(LispHookCall {
                        handlers,
                        ..call.clone()
                    });
                }
            }
        }
        shared.take(self.role, |q| &mut q.hooks)
    }

    /// The answers to this runtime's prompts.
    pub(crate) fn take_lisp_answers(
        &self,
        editor: &mut Editor,
    ) -> Vec<(u64, Result<String, WireError>)> {
        let Some(mut shared) = self.lock() else {
            return editor.take_lisp_answers();
        };
        for (request, answer) in editor.take_lisp_answers() {
            if let Some(queues) = shared.of(Role::of_id(request)) {
                queues.answers.push((request, answer));
            }
        }
        shared.take(self.role, |q| &mut q.answers)
    }

    /// Which of this runtime's advice is off, when that changed.
    pub(crate) fn take_advice_state(&self, editor: &mut Editor) -> Option<Vec<i64>> {
        let Some(mut shared) = self.lock() else {
            return editor.take_advice_state();
        };
        if let Some(inactive) = editor.take_advice_state() {
            for role in shared.roles() {
                if let Some(queues) = shared.of(role) {
                    queues.advice = Some(
                        inactive
                            .iter()
                            .copied()
                            .filter(|h| role.owns_id(wire_id(*h)))
                            .collect(),
                    );
                }
            }
        }
        shared.of(self.role).and_then(|q| q.advice.take())
    }

    /// Say whether this runtime wants every transaction; the editor keeps them while any
    /// does.
    pub(crate) fn set_change_tracking(&self, editor: &mut Editor, on: bool) {
        let Some(mut shared) = self.lock() else {
            editor.set_change_tracking(on);
            return;
        };
        if let Some(queues) = shared.of(self.role) {
            queues.tracking = on;
            if !on {
                queues.changes.clear();
            }
        }
        editor.set_change_tracking(shared.queues.values().any(|q| q.tracking));
    }

    /// The transactions logged since this runtime last asked, if it tracks them.
    pub(crate) fn drain_changes(&self, editor: &mut Editor) -> Vec<TxnSummary> {
        let Some(mut shared) = self.lock() else {
            return editor.drain_changes();
        };
        let changes = editor.drain_changes();
        for queues in shared.queues.values_mut() {
            if queues.tracking {
                queues.changes.extend(changes.iter().cloned());
            }
        }
        shared.take(self.role, |q| &mut q.changes)
    }

    /// Whether there is process output or an end for this runtime to send.
    pub(crate) fn process_events_waiting(&self, editor: &Editor) -> bool {
        match self.lock() {
            None => editor.process_events_waiting(),
            Some(shared) => {
                editor.process_events_waiting()
                    || shared
                        .queues
                        .get(&self.role)
                        .is_some_and(|q| !q.process_events.is_empty())
            }
        }
    }

    /// Say whether this host's writer is full, and so whether process output may be taken
    /// from the editor for anyone.
    pub(crate) fn set_congested(&self, congested: bool) {
        if let Some(mut shared) = self.lock() {
            if let Some(queues) = shared.of(self.role) {
                queues.congested = congested;
            }
        }
    }

    /// What this runtime's processes printed and which ended.
    pub(crate) fn take_process_events(&self, editor: &mut Editor) -> Vec<ProcessEvent> {
        let Some(mut shared) = self.lock() else {
            return editor.take_process_events();
        };
        if !shared.queues.values().any(|q| q.congested) {
            for event in editor.take_process_events() {
                let process = match &event {
                    ProcessEvent::Output { process, .. } | ProcessEvent::Exit { process, .. } => {
                        *process
                    }
                };
                let role = shared
                    .sandbox_processes
                    .get(&process)
                    .copied()
                    .unwrap_or(Role::Owner);
                if let ProcessEvent::Exit { .. } = &event {
                    shared.sandbox_processes.remove(&process);
                }
                if let Some(queues) = shared.of(role) {
                    queues.process_events.push(event);
                }
            }
        }
        shared.take(self.role, |q| &mut q.process_events)
    }

    /// A process this runtime started, whose output and end are its.
    pub(crate) fn note_process(&self, process: ProcessId) {
        if self.role.sandboxed() {
            if let Some(mut shared) = self.lock() {
                shared.sandbox_processes.insert(process, self.role);
            }
        }
    }

    /// A package this runtime holds, whose grants are its.
    pub(crate) fn note_package(&self, name: &str) {
        if self.role.sandboxed() {
            if let Some(mut shared) = self.lock() {
                shared.sandbox_packages.insert(name.to_owned(), self.role);
            }
        }
    }

    /// The runtime that holds package `name`, if a sandboxed one does.
    #[cfg(test)]
    pub(crate) fn runtime_of_package(&self, name: &str) -> Option<Role> {
        self.lock()
            .and_then(|shared| shared.sandbox_packages.get(name).copied())
    }

    /// A package this runtime loaded (protocol 12's `package-loaded` without an error).
    pub(crate) fn note_loaded(&self, name: &str) {
        if self.role.holds_packages() {
            if let Some(mut shared) = self.lock() {
                shared.sandbox_loaded.push(name.to_owned());
            }
        }
    }

    /// The packages the sandboxed runtimes loaded since the last call.
    pub(crate) fn take_sandbox_loaded(&self) -> Vec<String> {
        self.lock()
            .map(|mut shared| std::mem::take(&mut shared.sandbox_loaded))
            .unwrap_or_default()
    }

    /// A Lisp command this runtime defined, whose invokes are its.
    pub(crate) fn note_command(&self, name: &str) {
        if let Some(mut shared) = self.lock() {
            match self.role {
                Role::Owner => shared.sandbox_commands.remove(name),
                role => shared.sandbox_commands.insert(name.to_owned(), role),
            };
        }
    }

    /// A function this runtime defined, whose calls are its (decision 0184).
    pub(crate) fn note_function(&self, name: &str) {
        if let Some(mut shared) = self.lock() {
            match self.role {
                Role::Owner => shared.sandbox_functions.remove(name),
                role => shared.sandbox_functions.insert(name.to_owned(), role),
            };
        }
    }

    /// The runtime that defined function `name`: its calls run there.
    pub(crate) fn runtime_of_function(&self, name: &str) -> Role {
        match self.lock() {
            None => self.role,
            Some(shared) => shared
                .sandbox_functions
                .get(name)
                .copied()
                .unwrap_or(Role::Owner),
        }
    }

    /// The runtime that runs Lisp command `command` (with `args`): the one that defined it;
    /// a mode's body, the one holding the mode's package.
    pub(crate) fn runtime_of(&self, editor: &Editor, command: &str, args: &[Value]) -> Role {
        let Some(shared) = self.lock() else {
            return self.role;
        };
        let sandbox = if command == edom_core::major_mode::RUN_MODE_BODY {
            match args.first() {
                Some(Value::Str(mode)) => editor
                    .lisp_mode_package(mode)
                    .and_then(|package| shared.sandbox_packages.get(package).copied()),
                _ => None,
            }
        } else {
            shared.sandbox_commands.get(command).copied()
        };
        sandbox.unwrap_or(Role::Owner)
    }

    /// Another runtime, when it is the one that runs `command`.
    pub(crate) fn other_runtime_of(
        &self,
        editor: &Editor,
        command: &str,
        args: &[Value],
    ) -> Option<Role> {
        let role = self.runtime_of(editor, command, args);
        (self.shared() && role != self.role).then_some(role)
    }

    pub(crate) fn forward(&self, forward: Forward) {
        if let Some(mut shared) = self.lock() {
            shared.forwards.push(forward);
        }
    }

    pub(crate) fn take_forwards(&self) -> Vec<Forward> {
        self.lock()
            .map(|mut shared| std::mem::take(&mut shared.forwards))
            .unwrap_or_default()
    }

    /// A forwarded command or function ended: answer `request` in runtime `to`.
    pub(crate) fn forward_done(
        &self,
        to: Role,
        request: RequestId,
        result: Result<Value, WireError>,
        buffer: BufferId,
        function: bool,
    ) {
        if let Some(mut shared) = self.lock() {
            if let Some(queues) = shared.of(to) {
                queues
                    .forward_done
                    .push((request, result, buffer, function));
            }
        }
    }

    pub(crate) fn take_forward_done(&self) -> Vec<ForwardDone> {
        self.lock()
            .map(|mut shared| shared.take(self.role, |q| &mut q.forward_done))
            .unwrap_or_default()
    }

    /// This runtime has ended: the commands it forwarded are not waited for, and its
    /// commands are no longer where their invokes go.
    pub(crate) fn forget_forwards(&self, role: Role) {
        if let Some(mut shared) = self.lock() {
            shared.forwards.retain(|f| f.from != role);
            if let Some(queues) = shared.of(role) {
                queues.forward_done.clear();
            }
        }
    }

    /// What the owner granted this runtime's packages since the last call.
    pub(crate) fn take_new_grants(&self, editor: &mut Editor) -> Vec<(Grant, bool)> {
        let Some(mut shared) = self.lock() else {
            return editor.take_new_grants();
        };
        for (grant, always) in editor.take_new_grants() {
            let role = shared
                .sandbox_packages
                .get(&grant.package)
                .copied()
                .unwrap_or(Role::Owner);
            if let Some(queues) = shared.of(role) {
                queues.grants.push((grant, always));
            }
        }
        shared.take(self.role, |q| &mut q.grants)
    }

    /// The settings whose values changed, for every runtime.
    pub(crate) fn take_setting_changes(&self, editor: &mut Editor) -> Vec<(String, Value)> {
        let Some(mut shared) = self.lock() else {
            return editor.take_setting_changes();
        };
        let changes = editor.take_setting_changes();
        if !changes.is_empty() {
            if let Some(queues) = shared.of(Role::Owner) {
                queues.settings.extend(changes.iter().cloned());
            }
            // A sandboxed runtime is sent only the settings its own packages defined: what
            // the owner's init files and his runtime's packages keep never reaches it
            // (spec/security/principals.md#R59).
            for role in shared.roles() {
                if role == Role::Owner {
                    continue;
                }
                let theirs: Vec<_> = changes
                    .iter()
                    .filter(|(name, _)| {
                        editor
                            .setting_definer(name)
                            .is_some_and(|d| shared.sandbox_packages.get(&d.source) == Some(&role))
                    })
                    .cloned()
                    .collect();
                if let Some(queues) = shared.of(role) {
                    queues.settings.extend(theirs);
                }
            }
        }
        shared.take(self.role, |q| &mut q.settings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: security/broker#R64, security/principals#R73
    #[test]
    fn ids_at_the_base_and_above_are_the_sandboxs() {
        assert_eq!(Role::of_id(0), Role::Owner);
        assert_eq!(Role::of_id(SANDBOX_ID_BASE - 1), Role::Owner);
        assert_eq!(Role::of_id(SANDBOX_ID_BASE), Role::Sandbox);
        assert!(Role::Sandbox.owns_id(SANDBOX_ID_BASE + 7));
        assert!(!Role::Sandbox.owns_id(7));
        assert!(!Role::Owner.owns_id(SANDBOX_ID_BASE));
        // Remote control's eval runtime has the ids from its own base.
        assert_eq!(Role::of_id(EVAL_ID_BASE - 1), Role::Sandbox);
        assert_eq!(Role::of_id(EVAL_ID_BASE), Role::Eval);
        assert!(!Role::Sandbox.owns_id(EVAL_ID_BASE));
        // Each runtime of a package with powers has its own span.
        assert_eq!(Role::of_id(POWERED_ID_BASE - 1), Role::Eval);
        assert_eq!(Role::of_id(POWERED_ID_BASE), Role::Powered(0));
        let second = Role::Powered(1).id_base();
        assert_eq!(second, POWERED_ID_BASE + POWERED_ID_SPAN);
        assert_eq!(Role::of_id(second - 1), Role::Powered(0));
        assert_eq!(Role::of_id(second + 5), Role::Powered(1));
        assert!(!Role::Powered(0).owns_id(second));
        assert!(!Role::Powered(1).owns_id(SANDBOX_ID_BASE + 1));
        // The last slot's ids stay below 2^53.
        assert!(Role::Powered(MAX_POWERED_SLOTS).id_base() <= 1 << 53);
    }

    // spec: security/broker#R64
    #[test]
    fn a_hooks_handlers_are_split_between_the_runtimes() {
        let mut editor = Editor::new();
        let (owner, sandbox) = Mail::pair();
        // Nothing queued: each takes nothing.
        assert!(owner.take_lisp_hooks(&mut editor).is_empty());
        assert!(sandbox.take_lisp_hooks(&mut editor).is_empty());
        // Settings reach both.
        assert!(owner.take_setting_changes(&mut editor).is_empty());
        // Tracking is kept while either asks.
        sandbox.set_change_tracking(&mut editor, true);
        owner.set_change_tracking(&mut editor, false);
        assert!(owner.drain_changes(&mut editor).is_empty());
        // A runtime that joins later has queues of its own; one that leaves, none.
        let powered = owner.side(Role::Powered(3));
        assert!(powered.take_lisp_answers(&mut editor).is_empty());
        powered.join();
        powered.note_package("p");
        assert_eq!(owner.runtime_of_package("p"), Some(Role::Powered(3)));
        powered.leave();
        assert!(powered.take_forward_done().is_empty());
    }
}
