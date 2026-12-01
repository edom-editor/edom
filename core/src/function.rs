//! Functions of the export registry (docs/design/package-model.md §2.1 to §2.4 and §2.6,
//! decision 0184): a name's function cell, its owner, its home, how it answers, and the
//! calls that reach it from Rust and from the Lisp runtimes.
//!
//! A cell's home is the core (a native function, answered at once: `sync`) or a runtime's
//! connection (a Lisp function, answered later: `async`). A call is decided by
//! [`Editor::decide`] as [`RequestKind::CallFunction`] for every principal of the request's
//! chain; the callee then runs in that chain with the cell's owner added (spec/packages/
//! model.md R16, R17). Code on the editor's thread never waits for a runtime (invariant 5):
//! [`Editor::call_function_sync`] refuses an `async` cell with `not-sync`, and
//! [`Editor::call_function`] hands a runtime's answer to its continuation later, on the
//! editor's thread.

use std::collections::HashMap;
use std::sync::Arc;

use edom_protocol::{error_kind, Effect, SourceLoc, Value, WireError};

use crate::editor::Editor;
use crate::principal::{Principal, RequestKind};
use crate::txn::Group;

/// What a native function runs: the editor and its arguments, to its value.
pub type FunctionFn = Arc<dyn Fn(&mut Editor, &[Value]) -> Result<Value, WireError> + Send + Sync>;

/// What runs with a call's answer, on the editor's thread.
pub type CallThen = Box<dyn FnOnce(&mut Editor, Result<Value, WireError>) + Send>;

use crate::package::PACKAGE_ERROR;

/// The most functions the Lisp runtimes may define, as for commands (commands R95).
pub const LISP_FUNCTIONS_MAX: usize = 10_000;

/// How a cell answers (design §2.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// Before the call returns, on the editor's thread: the core and native packages.
    Sync,
    /// Later: a runtime's function. A caller on the editor's thread passes a continuation.
    Async,
}

impl Answer {
    pub fn as_str(self) -> &'static str {
        match self {
            Answer::Sync => "sync",
            Answer::Async => "async",
        }
    }
}

/// Who may call a cell (design §2.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Callers {
    /// Any principal; one other than the cell's owner needs a `function` grant.
    Any,
    /// Only in a chain whose every link is the owner.
    Owner,
}

/// Who defined a cell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FunctionOwner {
    /// edom itself.
    Core,
    /// A native package, by name.
    Native(String),
    /// A Lisp or Elisp package, as the runtime's loader names it (its file): the owner's
    /// init files or a guarded package.
    Lisp(String),
}

impl FunctionOwner {
    /// How describe-function names it.
    pub fn label(&self) -> String {
        match self {
            FunctionOwner::Core => "edom".to_owned(),
            FunctionOwner::Native(name) => format!("native package {name}"),
            FunctionOwner::Lisp(package) => format!("Lisp package {package}"),
        }
    }
}

/// A cell's metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionSpec {
    pub name: String,
    pub doc: String,
    pub source: SourceLoc,
    /// The class of what the function does: a caller held to a weaker class may not call
    /// it, and a Lisp function's own work is held to it.
    pub effect: Effect,
    pub answer: Answer,
    pub callers: Callers,
    /// It evaluates code given to it with the owner's rights: no other principal calls it
    /// (model R17).
    pub evaluates: bool,
}

/// Where a cell's code runs.
#[derive(Clone)]
pub(crate) enum Home {
    Native(FunctionFn),
    /// The runtime that holds the owning Lisp package.
    Runtime,
}

/// A function cell as the editor keeps it.
#[derive(Clone)]
pub(crate) struct FunctionCell {
    pub(crate) spec: FunctionSpec,
    pub(crate) home: Home,
    pub(crate) owner: FunctionOwner,
    /// The owner of the cell this one replaced, when the owner's init files redefined
    /// another's (model R7).
    pub(crate) replaced: Option<FunctionOwner>,
}

/// What describe-function and the Lisp see of a cell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionInfo {
    pub spec: FunctionSpec,
    pub owner: FunctionOwner,
    pub replaced: Option<FunctionOwner>,
    /// Whether its code runs in the core (`false`: in a Lisp runtime).
    pub native: bool,
}

/// A native function, to define with [`Editor::define_function`]:
/// `Function::new("edom-tally-count", "How many.", here!()).run(|ed, args| ...)`.
pub struct Function {
    spec: FunctionSpec,
    run: Option<FunctionFn>,
}

impl Function {
    /// A function answered at once, callable by anyone (another principal with a
    /// `function` grant), declared `reversible` until [`Function::effect`] says otherwise.
    pub fn new(name: impl Into<String>, doc: impl Into<String>, source: SourceLoc) -> Function {
        Function {
            spec: FunctionSpec {
                name: name.into(),
                doc: doc.into(),
                source,
                effect: Effect::Reversible,
                answer: Answer::Sync,
                callers: Callers::Any,
                evaluates: false,
            },
            run: None,
        }
    }

    /// The class of what it does.
    pub fn effect(mut self, effect: Effect) -> Function {
        self.spec.effect = effect;
        self
    }

    /// Only the owner's chains call it.
    pub fn owner_only(mut self) -> Function {
        self.spec.callers = Callers::Owner;
        self
    }

    /// It evaluates code it is given with the owner's rights.
    pub fn evaluates(mut self) -> Function {
        self.spec.evaluates = true;
        self
    }

    /// What it runs: the editor and the arguments, to its value.
    pub fn run(
        mut self,
        run: impl Fn(&mut Editor, &[Value]) -> Result<Value, WireError> + Send + Sync + 'static,
    ) -> Function {
        self.run = Some(Arc::new(run));
        self
    }

    pub fn name(&self) -> &str {
        &self.spec.name
    }
}

/// A call of a Lisp function the Lisp host is to send to the runtime that holds the
/// function's package: an `invoke` with `function` (protocol 26). Its answer comes back
/// with [`Editor::function_answered`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionCall {
    /// The core's id of the call, which the answer names.
    pub id: u64,
    pub name: String,
    pub args: Vec<Value>,
    /// The package that defined the function, as the runtime's loader names it.
    pub package: String,
    /// The principal the call runs for: the function's owner when that is a guarded
    /// package, else the caller's (model R16).
    pub principal: Option<String>,
    /// The other principals of the chain the call runs in: the caller's.
    pub chain: Vec<String>,
    /// The class the function's work is held to.
    pub effect: Effect,
    /// The buffer current when it was called.
    pub buffer: edom_protocol::BufferId,
    /// The Lisp advice to run around it, outermost first (`invoke`'s `advice`, decision
    /// 0185).
    pub advice: Vec<i64>,
}

/// The registry's functions and the calls out to the runtimes.
#[derive(Default)]
pub(crate) struct Functions {
    cells: HashMap<String, FunctionCell>,
    /// Cells of a disabled Lisp package, by its name, until it is enabled again.
    kept: HashMap<String, Vec<FunctionCell>>,
    /// Calls for the Lisp host to send.
    out: Vec<FunctionCall>,
    /// Calls sent and not answered: what runs with the answer, and the native package
    /// whose code called (its `then` runs as that package, and not once it is disabled).
    /// (In a mutex only so that the editor is `Sync`; nothing shares it.)
    waiting: HashMap<u64, (std::sync::Mutex<CallThen>, Option<&'static str>)>,
    next: u64,
}

fn unknown_function(name: &str) -> WireError {
    WireError::new(
        error_kind::UNKNOWN_FUNCTION,
        format!("no function {}", crate::unicode::shown_name(name, 200)),
    )
}

impl Editor {
    /// Define a native function (decision 0184), owned by the native package whose code
    /// runs now, or by edom. A name another owner's cell holds is refused with
    /// `NAME is already OWNER's` (model R7); the same owner's is replaced.
    pub fn define_function(&mut self, function: Function) -> Result<(), WireError> {
        let run = function
            .run
            .unwrap_or_else(|| panic!("function {} has no .run(..)", function.spec.name));
        let owner = match self.packages.recording() {
            Some(package) => FunctionOwner::Native(package.to_owned()),
            None => FunctionOwner::Core,
        };
        let name = function.spec.name.clone();
        if let Some(cell) = self.functions.cells.get(&name) {
            if cell.owner != owner {
                return Err(taken(&name, &cell.owner));
            }
        }
        self.packages.note_function(&name);
        self.functions.cells.insert(
            name,
            FunctionCell {
                spec: function.spec,
                home: Home::Native(run),
                owner,
                replaced: None,
            },
        );
        Ok(())
    }

    /// Define a function the Lisp package `package` implements in its runtime (protocol
    /// 26's `define-function`): answered later. Another owner's name is refused (model R7),
    /// unless `package` is one of the owner's init files, whose definition replaces any
    /// and is recorded as his. A function of a disabled Lisp package is kept with the
    /// package until it is enabled.
    pub fn define_lisp_function(
        &mut self,
        name: &str,
        doc: &str,
        source: SourceLoc,
        effect: Effect,
        package: &str,
    ) -> Result<(), WireError> {
        crate::editor::check_lisp_name(name)?;
        let owner = FunctionOwner::Lisp(package.to_owned());
        let replaced = match self.functions.cells.get(name) {
            Some(cell) if cell.owner == owner => cell.replaced.clone(),
            Some(cell) if self.is_owner_package(package) => Some(cell.owner.clone()),
            Some(cell) => return Err(taken(name, &cell.owner)),
            None => {
                if self.functions.cells.len() >= LISP_FUNCTIONS_MAX {
                    return Err(WireError::new(
                        crate::minibuffer::BAD_INPUT,
                        format!("{LISP_FUNCTIONS_MAX} functions are defined already"),
                    ));
                }
                None
            }
        };
        let mut doc = doc.to_owned();
        crate::editor::cut_lisp_doc(&mut doc);
        let cell = FunctionCell {
            spec: FunctionSpec {
                name: name.to_owned(),
                doc,
                source,
                effect,
                answer: Answer::Async,
                callers: Callers::Any,
                evaluates: false,
            },
            home: Home::Runtime,
            owner,
            replaced,
        };
        let disabled = self
            .packages
            .lisp
            .iter()
            .find(|(_, entry)| entry.manifest.source == package && !entry.enabled)
            .map(|(name, _)| name.clone());
        match disabled {
            Some(entry) => {
                let kept = self.functions.kept.entry(entry).or_default();
                kept.retain(|c| c.spec.name != name);
                kept.push(cell);
            }
            None => {
                self.functions.cells.insert(name.to_owned(), cell);
            }
        }
        Ok(())
    }

    /// Take away function `name`. Returns whether there was one.
    pub fn remove_function(&mut self, name: &str) -> bool {
        self.functions.cells.remove(name).is_some()
    }

    /// The function cell `name`, if one is defined.
    pub fn function_info(&self, name: &str) -> Option<FunctionInfo> {
        self.functions.cells.get(name).map(|cell| FunctionInfo {
            spec: cell.spec.clone(),
            owner: cell.owner.clone(),
            replaced: cell.replaced.clone(),
            native: matches!(cell.home, Home::Native(_)),
        })
    }

    /// Every function's name, sorted.
    pub fn function_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.functions.cells.keys().cloned().collect();
        names.sort();
        names
    }

    /// The cell `name` if the request served now may call it (model R16, R17).
    fn callable(&mut self, name: &str) -> Result<FunctionCell, WireError> {
        let Some(cell) = self.functions.cells.get(name).cloned() else {
            return Err(unknown_function(name));
        };
        let owner_principal = self.owner_principal(&cell.owner);
        // With the native package whose code calls in the chain (decision 0187).
        self.decide_native(RequestKind::CallFunction {
            name,
            owner: owner_principal.as_deref(),
            callers: cell.spec.callers,
            evaluates: cell.spec.evaluates,
        })?;
        Ok(cell)
    }

    /// The guarded principal that owns a cell, when one does: a guarded Lisp package. The
    /// core, native packages and the owner's init files are the owner's code.
    pub(crate) fn owner_principal(&self, owner: &FunctionOwner) -> Option<String> {
        match owner {
            FunctionOwner::Lisp(package) => self.principal_of_package(package),
            FunctionOwner::Core | FunctionOwner::Native(_) => None,
        }
    }

    /// Call function `name` with `args` and have `then` run with its value, on the
    /// editor's thread (design §2.3, model R14): before this returns when the function is
    /// the core's or a native package's, or when the call is refused; later, once its
    /// runtime answered, for a Lisp function. Decided for the request served now.
    pub fn call_function(
        &mut self,
        name: &str,
        args: Vec<Value>,
        then: impl FnOnce(&mut Editor, Result<Value, WireError>) + Send + 'static,
    ) {
        let cell = match self.callable(name) {
            Ok(cell) => cell,
            Err(error) => return then(self, Err(error)),
        };
        match cell.home {
            Home::Native(run) => {
                let value = self.run_native_function(name, &run, &args);
                then(self, value)
            }
            Home::Runtime => {
                let FunctionOwner::Lisp(package) = cell.owner.clone() else {
                    return then(self, Err(unknown_function(name)));
                };
                let (principal, chain) = self.call_chain(&cell.owner);
                let id = self.functions.next;
                self.functions.next += 1;
                let by = self.packages.recording();
                let then: CallThen = Box::new(then);
                self.functions
                    .waiting
                    .insert(id, (std::sync::Mutex::new(then), by));
                self.functions.out.push(FunctionCall {
                    id,
                    name: name.to_owned(),
                    args,
                    package,
                    principal,
                    chain,
                    effect: cell.spec.effect,
                    buffer: self.current_buffer(),
                    advice: self.command_advice(name),
                });
            }
        }
    }

    /// Call function `name` with `args` and return its value (design §2.4): only a function
    /// answered at once. One a runtime answers fails with `not-sync` (model R14): nothing on
    /// the editor's thread waits for a runtime.
    pub fn call_function_sync(&mut self, name: &str, args: Vec<Value>) -> Result<Value, WireError> {
        let cell = self.callable(name)?;
        match &cell.home {
            Home::Native(run) => self.run_native_function(name, run, &args),
            Home::Runtime => Err(WireError::new(
                error_kind::NOT_SYNC,
                format!(
                    "{} answers later; call it with a continuation",
                    crate::unicode::shown_name(name, 200)
                ),
            )),
        }
    }

    /// The principal a call of a cell owned by `owner` runs for, and the rest of its chain:
    /// the caller's chain with the owner added (model R16).
    fn call_chain(&self, owner: &FunctionOwner) -> (Option<String>, Vec<String>) {
        let request = self.request();
        let mut links: Vec<String> = request.guarded().iter().map(Principal::label).collect();
        let principal = match self.owner_principal(owner) {
            Some(theirs) => {
                links.retain(|link| *link != theirs);
                Some(theirs)
            }
            None => (!links.is_empty()).then(|| links.remove(0)),
        };
        (principal, links)
    }

    /// Run a native function: its edits join the undo step of the command or invoke that
    /// calls it, or one of their own.
    fn run_native_function(
        &mut self,
        name: &str,
        run: &FunctionFn,
        args: &[Value],
    ) -> Result<Value, WireError> {
        let own_group = self.active_group.is_none();
        if own_group {
            let group = match self.invoke_now() {
                Some(invoke) => Group::Invoke(invoke),
                None => self.fresh_group(),
            };
            self.active_group = Some(group);
        }
        self.depth += 1;
        // Its native advice around it (decision 0185, model R10).
        let invocation = crate::command::Invocation {
            command: name.to_owned(),
            buffer: self.current_buffer(),
            prefix_arg: None,
            last_key: None,
            args: args.to_vec(),
        };
        // As the native package whose function it is: what it does is held to that
        // package's powers (decision 0187).
        let package = match self.functions.cells.get(name).map(|c| &c.owner) {
            Some(FunctionOwner::Native(p)) => self.package_manifest(p).map(|m| m.name),
            _ => None,
        };
        let value = self.run_native_advised(name, &invocation, &|ed, inv| match package {
            Some(package) => ed.as_package(package, |ed| run(ed, &inv.args)),
            None => run(ed, &inv.args),
        });
        self.depth -= 1;
        if own_group {
            self.active_group = None;
        }
        value
    }

    /// Run native function `name` for the Lisp `call` request of invoke `invoke` (protocol
    /// 26), whose code is declared `class`: `Ok(Ok(value))` when it ran; `Ok(Err(call))`
    /// when it is a Lisp function, which the host sends to its runtime as `call`; `Err`
    /// when it is refused or failed. Decided for the request served now (the host sets the
    /// request's principal and chain).
    pub fn call_function_for_invoke(
        &mut self,
        invoke: Option<edom_protocol::InvokeId>,
        class: Option<Effect>,
        name: &str,
        args: Vec<Value>,
    ) -> Result<Result<Value, FunctionCall>, WireError> {
        let cell = self.callable(name)?;
        if let Some(class) = class {
            if !class.permits(cell.spec.effect) {
                return Err(WireError::new(
                    error_kind::EFFECT_DENIED,
                    format!(
                        "code declared {class} may not call {}, which is {}",
                        crate::unicode::shown_name(name, 200),
                        cell.spec.effect
                    ),
                ));
            }
        }
        match &cell.home {
            Home::Native(run) => {
                let forced = self.forced_group;
                if let Some(invoke) = invoke {
                    self.forced_group = Some(Group::Invoke(invoke));
                }
                let value = self.run_native_function(name, run, &args);
                self.forced_group = forced;
                value.map(Ok)
            }
            Home::Runtime => {
                let FunctionOwner::Lisp(package) = cell.owner.clone() else {
                    return Err(unknown_function(name));
                };
                let (principal, chain) = self.call_chain(&cell.owner);
                let effect = match class {
                    Some(class) if !cell.spec.effect.permits(class) => cell.spec.effect,
                    Some(class) => class,
                    None => cell.spec.effect,
                };
                Ok(Err(FunctionCall {
                    id: 0,
                    name: name.to_owned(),
                    args,
                    package,
                    principal,
                    chain,
                    effect,
                    buffer: self.current_buffer(),
                    advice: self.command_advice(name),
                }))
            }
        }
    }

    /// The calls of Lisp functions the Lisp host is to send to its runtime, taken: those of
    /// the packages `holds` says it holds.
    pub fn take_function_calls(
        &mut self,
        holds: impl Fn(&FunctionCall) -> bool,
    ) -> Vec<FunctionCall> {
        let (mine, rest) = std::mem::take(&mut self.functions.out)
            .into_iter()
            .partition(|call| holds(call));
        self.functions.out = rest;
        mine
    }

    /// The answer to the call `id` [`Editor::take_function_calls`] gave: its `then` runs
    /// now, as the package whose code called, unless that package was disabled since.
    pub fn function_answered(&mut self, id: u64, result: Result<Value, WireError>) {
        let Some((then, by)) = self.functions.waiting.remove(&id) else {
            return;
        };
        let then = then
            .into_inner()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match by {
            None => then(self, result),
            Some(package) if self.package_enabled(package) => {
                self.as_package(package, |ed| then(ed, result));
            }
            Some(_) => {}
        }
    }

    /// Whether calls of Lisp functions wait to be sent or answered.
    pub fn function_calls_pending(&self) -> bool {
        !self.functions.out.is_empty() || !self.functions.waiting.is_empty()
    }

    /// The Lisp runtime that held the functions `holds` names stopped: they go, and every
    /// call of them not yet sent is answered with `error`.
    pub fn lisp_functions_gone(&mut self, holds: impl Fn(&str) -> bool, error: WireError) {
        self.functions
            .cells
            .retain(|name, cell| !matches!(cell.home, Home::Runtime) || !holds(name));
        let (gone, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.functions.out)
            .into_iter()
            .partition(|call| holds(&call.name));
        self.functions.out = rest;
        for call in gone {
            self.function_answered(call.id, Err(error.clone()));
        }
    }

    /// Every Lisp function goes (`reload-init`, the runtime gone): calls of them that wait
    /// are answered with `cancelled`.
    pub(crate) fn forget_lisp_functions(&mut self) {
        self.functions
            .cells
            .retain(|_, cell| !matches!(cell.home, Home::Runtime));
        self.functions.kept.clear();
        let error = WireError::new(error_kind::CANCELLED, "the Lisp runtime stopped");
        let ids: Vec<u64> = self.functions.waiting.keys().copied().collect();
        self.functions.out.clear();
        for id in ids {
            self.function_answered(id, Err(error.clone()));
        }
    }

    /// Lisp package `name` (whose file is `source`) is disabled: its functions are kept
    /// aside with it.
    pub(crate) fn lisp_functions_keep_aside(&mut self, name: &str, source: &str) {
        let owner = FunctionOwner::Lisp(source.to_owned());
        let names: Vec<String> = self
            .functions
            .cells
            .iter()
            .filter(|(_, cell)| cell.owner == owner)
            .map(|(n, _)| n.clone())
            .collect();
        for function in names {
            if let Some(cell) = self.functions.cells.remove(&function) {
                self.functions
                    .kept
                    .entry(name.to_owned())
                    .or_default()
                    .push(cell);
            }
        }
    }

    /// Lisp package `name` is enabled again: its kept functions come back where no other
    /// owner took the name meanwhile.
    pub(crate) fn lisp_functions_bring_back(&mut self, name: &str) {
        for cell in self.functions.kept.remove(name).unwrap_or_default() {
            self.functions
                .cells
                .entry(cell.spec.name.clone())
                .or_insert(cell);
        }
    }
}

fn taken(name: &str, owner: &FunctionOwner) -> WireError {
    WireError::new(
        PACKAGE_ERROR,
        format!(
            "{} is already {}'s",
            crate::unicode::shown_name(name, 200),
            match owner {
                FunctionOwner::Core => "edom".to_owned(),
                FunctionOwner::Native(package) | FunctionOwner::Lisp(package) =>
                    crate::unicode::shown_name(package, 200).to_string(),
            }
        ),
    )
}
