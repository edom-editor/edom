//! Advice at the export registry (decisions 0060, 0077, 0185; docs/design/package-model.md
//! §2.5, spec/packages/model.md R10, R11, R13, R18): Emacs's `advice-add` on the names of
//! commands and functions, kept in one table in the core whoever added it.
//!
//! Each piece of advice records the name it advises, how it combines (every combinator of
//! nadvice), its depth and its `name` property, who added it (a native package, edom, or a
//! Lisp package's file) and where its code lives:
//!
//! - **Native** advice ([`Editor::advise`], `Ed::advise`) is a closure the core runs on the
//!   editor's thread. It goes on a native command, or a native function cell, and runs
//!   wherever the command or function is run through the registry, at any depth: a key, a
//!   prompt, Lisp's `run-command`, a native command's `run_command`, `Ed::call` and
//!   `Ed::call_sync`.
//! - **Lisp** advice (protocol 13's `advise`) is a function of the runtime that added it,
//!   which the core names by its handler id. When a key, `M-x`, a prompt or Lisp's
//!   `run-command` runs a command with Lisp advice, the core hands an invocation of it to
//!   the Lisp host naming that advice outermost first (`invoke`'s `advice`); the runtime
//!   combines the pieces and runs the command's own definition innermost: a Lisp
//!   command's body, or for a native command a `run-command` with `original`, which runs
//!   it with its native advice and without its Lisp advice. A call of a Lisp function cell
//!   names the Lisp advice on it the same way. Advice on a function of the runtime's own
//!   (not a cell of the registry) is run by the runtime from its mirror; the core keeps it
//!   for describe and tells the runtime which is off (`advice-state`).
//!
//! Nothing on the editor's thread waits for a runtime (invariant 5, design §2.4): Lisp
//! advice on a function answered at once (a native function cell, `sync`) is refused
//! (R13), and native advice on what a runtime defines (a Lisp command or function cell) is
//! refused likewise, since its `next` would have to wait. So on a native command the Lisp
//! advice is always outside the native advice, each ordered by depth.
//!
//! An advised run is of the advised command, held to that command's effect class whatever
//! the advice does; the command's edits and the advice's are one undo step. Advice runs as
//! the package that added it, in the chain of the run it wraps. Adding advice to what
//! another principal owns is a request [`Editor::decide`] judges
//! ([`RequestKind::Advise`]): the owner's code advises anything but `keyboard-quit` and
//! `reload-init`; a guarded package its own commands and functions, and another's only with
//! an `advise` grant naming it, never what only the owner's code may run.

use std::sync::Arc;

use edom_protocol::{AdviceKind, SourceLoc, Value, WireError};

use crate::command::Invocation;
use crate::editor::Editor;
use crate::minibuffer::BAD_INPUT;
use crate::principal::RequestKind;

/// How advice combines with what it advises: Emacs's combinators.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AdviceHow {
    /// Called with the original and the arguments, in place of the original.
    Around,
    /// Called with the arguments, before the original.
    Before,
    /// Called with the arguments, after the original.
    After,
    /// Called with the arguments, in place of the original, which does not run.
    Override,
    /// Called with the arguments; the original runs only if it returns true.
    BeforeWhile,
    /// Called with the arguments; the original runs only if it returns false.
    BeforeUntil,
    /// Called with the arguments only if the original returned true.
    AfterWhile,
    /// Called with the arguments only if the original returned false.
    AfterUntil,
    /// Called with the arguments; the original gets the list it returns.
    FilterArgs,
    /// Called with the original's value; what it returns is returned.
    FilterReturn,
}

/// Every combinator, as [`AdviceHow::parse`] knows them.
const HOWS: [AdviceHow; 10] = [
    AdviceHow::Around,
    AdviceHow::Before,
    AdviceHow::After,
    AdviceHow::Override,
    AdviceHow::BeforeWhile,
    AdviceHow::BeforeUntil,
    AdviceHow::AfterWhile,
    AdviceHow::AfterUntil,
    AdviceHow::FilterArgs,
    AdviceHow::FilterReturn,
];

impl AdviceHow {
    /// The keyword Emacs writes it as, without the colon.
    pub fn as_str(self) -> &'static str {
        match self {
            AdviceHow::Around => "around",
            AdviceHow::Before => "before",
            AdviceHow::After => "after",
            AdviceHow::Override => "override",
            AdviceHow::BeforeWhile => "before-while",
            AdviceHow::BeforeUntil => "before-until",
            AdviceHow::AfterWhile => "after-while",
            AdviceHow::AfterUntil => "after-until",
            AdviceHow::FilterArgs => "filter-args",
            AdviceHow::FilterReturn => "filter-return",
        }
    }

    pub fn parse(name: &str) -> Option<AdviceHow> {
        let name = name.strip_prefix(':').unwrap_or(name);
        HOWS.into_iter().find(|how| how.as_str() == name)
    }
}

/// One piece of advice the Lisp runtime added.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LispAdvice {
    /// The runtime's id for it.
    pub handler: i64,
    /// What it advises: a command's or a function cell's name (`Command`), or a function of
    /// the runtime's own (`Function`).
    pub name: String,
    pub kind: AdviceKind,
    pub how: AdviceHow,
    /// The advice function's name as Lisp prints it.
    pub function: String,
    /// The runtime loader's name for the file that added it (its principal).
    pub package: Option<String>,
    /// Emacs's `depth` (decision 0077): -100 is outermost, 100 innermost, 0 the default.
    pub depth: i64,
    /// Emacs's `name` property (protocol 27): adding advice of the same name to the same
    /// name again, from the same package, replaces it.
    pub label: Option<String>,
    /// Where it was added, `FILE:LINE`, when the runtime knows (protocol 27).
    pub source: Option<String>,
}

/// What native advice runs: the editor, the invocation of what it advises (a function's
/// arguments are its `args`), and `next`, the rest of the advice and the original, which
/// `:around` advice calls (or not) with the invocation it chooses. Its value means what
/// the combinator says: the advised value for `:around` and `:override`, a truth for
/// `:before-while` and the like, the new argument list for `:filter-args`, the new value
/// for `:filter-return` (which is called with the original's value as its only argument).
/// Other combinators are given a `next` that refuses to run.
pub type AdviceFn = Arc<
    dyn Fn(
            &mut Editor,
            &Invocation,
            &dyn Fn(&mut Editor, &Invocation) -> Result<Value, WireError>,
        ) -> Result<Value, WireError>
        + Send
        + Sync,
>;

/// Emacs's advice properties: `depth` from -100 (outermost) to 100 (innermost), 0 by
/// default, and `name`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AdviceProps {
    pub depth: i64,
    pub name: Option<String>,
}

impl AdviceProps {
    pub fn depth(mut self, depth: i64) -> AdviceProps {
        self.depth = depth;
        self
    }

    pub fn name(mut self, name: impl Into<String>) -> AdviceProps {
        self.name = Some(name.into());
        self
    }
}

/// A piece of native advice, to add with [`Editor::advise`].
#[derive(Clone)]
pub struct NativeAdvice {
    pub name: String,
    pub how: AdviceHow,
    pub props: AdviceProps,
    pub source: SourceLoc,
    pub run: AdviceFn,
}

/// The core's id of a piece of native advice, which [`Editor::unadvise`] takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AdviceId(pub u64);

/// Who added a piece of advice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdviceAdder {
    /// edom itself.
    Core,
    /// A native package, by name.
    Native(String),
    /// A Lisp or Elisp package, as the runtime's loader names its file (or its principal).
    Lisp(String),
}

impl AdviceAdder {
    /// How describe-function names it.
    pub fn label(&self) -> String {
        match self {
            AdviceAdder::Core => "edom".to_owned(),
            AdviceAdder::Native(name) => format!("native package {name}"),
            AdviceAdder::Lisp(package) => package.clone(),
        }
    }
}

/// What describe and the tests see of a piece of advice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdviceInfo {
    pub name: String,
    /// `Function` only for a function of a runtime's own.
    pub kind: AdviceKind,
    pub how: AdviceHow,
    pub depth: i64,
    pub label: Option<String>,
    /// The advice function's name, as its language prints it.
    pub function: String,
    pub adder: AdviceAdder,
    pub source: Option<String>,
    /// The runtime's handler id, for Lisp advice.
    pub handler: Option<i64>,
}

#[derive(Clone)]
enum Home {
    Lisp {
        handler: i64,
        kind: AdviceKind,
    },
    /// `package`: the native package that added it, which it runs as.
    Native {
        id: u64,
        run: AdviceFn,
        package: Option<&'static str>,
    },
}

#[derive(Clone)]
struct Piece {
    name: String,
    how: AdviceHow,
    depth: i64,
    label: Option<String>,
    function: String,
    adder: AdviceAdder,
    source: Option<String>,
    home: Home,
}

impl Piece {
    fn info(&self) -> AdviceInfo {
        AdviceInfo {
            name: self.name.clone(),
            kind: match self.home {
                Home::Lisp { kind, .. } => kind,
                Home::Native { .. } => AdviceKind::Command,
            },
            how: self.how,
            depth: self.depth,
            label: self.label.clone(),
            function: self.function.clone(),
            adder: self.adder.clone(),
            source: self.source.clone(),
            handler: match self.home {
                Home::Lisp { handler, .. } => Some(handler),
                Home::Native { .. } => None,
            },
        }
    }

    fn handler(&self) -> Option<i64> {
        match self.home {
            Home::Lisp { handler, .. } => Some(handler),
            Home::Native { .. } => None,
        }
    }

    fn is_lisp(&self) -> bool {
        matches!(self.home, Home::Lisp { .. })
    }
}

/// The most pieces of advice one command or function may have (R65).
pub const ADVICE_MAX: usize = 64;

/// Commands that cannot be advised: they must work when the Lisp does not.
const UNADVISABLE: [&str; 2] = ["keyboard-quit", "reload-init"];

/// The advice, newest last, and what the host was told of it.
#[derive(Default)]
pub(crate) struct AdviceTable {
    entries: Vec<Piece>,
    /// The command whose next run is its own definition, without its Lisp advice
    /// (`run-command`'s `original`).
    bypass: Option<String>,
    /// The inactive handlers the runtime was last told of, if it was told.
    told: Option<Vec<i64>>,
    next: u64,
}

/// Whose a name is, for [`RequestKind::Advise`] and the homes' rules.
struct Target {
    /// The guarded principal that owns it, if one does.
    owner: Option<String>,
    /// Only the owner's code may run it.
    owner_only: bool,
    /// It runs in a Lisp runtime.
    lisp: bool,
    /// It is a function answered at once.
    sync_function: bool,
}

fn truthy(value: &Value) -> bool {
    !value.is_nil() && *value != Value::Bool(false)
}

impl Editor {
    /// Whose `name` is: its function cell's owner, or its command's.
    fn advice_target(&self, name: &str) -> Target {
        if let Some(info) = self.function_info(name) {
            return Target {
                owner: self.owner_principal(&info.owner),
                owner_only: info.spec.callers == crate::function::Callers::Owner
                    || info.spec.evaluates,
                lisp: !info.native,
                sync_function: info.native,
            };
        }
        let lisp = self.command_kind(name) == Some(crate::command::HandlerKind::Remote);
        Target {
            owner: self
                .command_package(name)
                .and_then(|package| self.principal_of_package(package)),
            owner_only: self.command_evaluates(name)
                || name == crate::evil::expression::CONTROL_EVAL_REGISTER,
            lisp,
            sync_function: false,
        }
    }

    fn refuse_unadvisable(name: &str) -> Result<(), WireError> {
        match UNADVISABLE.contains(&name) {
            true => Err(WireError::new(
                BAD_INPUT,
                format!("{name} cannot be advised: it must work when the Lisp does not"),
            )),
            false => Ok(()),
        }
    }

    /// Place `piece`: replace the adder's piece of the same `name` property on the same
    /// name, keep at most [`ADVICE_MAX`] pieces on a name (R65).
    fn place_advice(
        &mut self,
        piece: Piece,
        replaces: impl Fn(&Piece) -> bool,
    ) -> Result<(), WireError> {
        let same_label = |a: &Piece| {
            piece.label.is_some()
                && a.name == piece.name
                && a.label == piece.label
                && a.adder == piece.adder
        };
        let pieces = self
            .advice
            .entries
            .iter()
            .filter(|a| a.name == piece.name)
            .filter(|a| !replaces(a) && !same_label(a))
            .count();
        if pieces >= ADVICE_MAX {
            return Err(WireError::new(
                BAD_INPUT,
                format!("{} has {ADVICE_MAX} pieces of advice already", piece.name),
            ));
        }
        self.advice
            .entries
            .retain(|a| !replaces(a) && !same_label(a));
        self.advice.entries.push(piece);
        Ok(())
    }

    /// Add advice from a Lisp runtime (protocol 13's `advise`). Adding a handler again
    /// replaces it, as does advice whose `name` property (`label`) the same package's
    /// advice on the same name has. A command need not exist yet (it may be a package's
    /// not loaded yet); `keyboard-quit` and `reload-init` cannot be advised; a function
    /// answered at once cannot be advised from Lisp (model R13). A guarded package advises
    /// another's command or function only with an `advise` grant naming it (R18,
    /// [`RequestKind::Advise`]), decided for the package that adds it in the chain of the
    /// request served now.
    pub fn lisp_advise(&mut self, advice: LispAdvice) -> Result<(), WireError> {
        if advice.kind == AdviceKind::Command {
            Self::refuse_unadvisable(&advice.name)?;
            let target = self.advice_target(&advice.name);
            if target.sync_function {
                return Err(WireError::new(
                    edom_protocol::error_kind::NOT_SYNC,
                    format!(
                        "{} answers at once on the editor's thread, which never waits for \
                         Lisp: advise the command that calls it instead",
                        crate::unicode::shown_name(&advice.name, 200)
                    ),
                ));
            }
            let adder = advice
                .package
                .as_deref()
                .and_then(|package| self.principal_of_package(package));
            let request = RequestKind::Advise {
                name: &advice.name,
                owner: target.owner.as_deref(),
                owner_only: target.owner_only,
            };
            match adder {
                Some(adder) => {
                    let principal = crate::principal::Principal::named(&adder);
                    self.with_principal(principal, |ed| ed.decide_now(request))?;
                }
                None => self.decide_now(request)?,
            }
        }
        let piece = Piece {
            name: advice.name,
            how: advice.how,
            depth: advice.depth.clamp(-100, 100),
            label: advice.label,
            function: advice.function,
            adder: AdviceAdder::Lisp(advice.package.unwrap_or_else(|| "(unknown)".to_owned())),
            source: advice.source,
            home: Home::Lisp {
                handler: advice.handler,
                kind: advice.kind,
            },
        };
        let handler = advice.handler;
        self.place_advice(piece, |a| a.handler() == Some(handler))
    }

    /// Take Lisp advice back (`advice-remove`). Returns whether it was there.
    pub fn lisp_unadvise(&mut self, handler: i64) -> bool {
        let before = self.advice.entries.len();
        self.advice.entries.retain(|a| a.handler() != Some(handler));
        before != self.advice.entries.len()
    }

    /// Add native advice (`Ed::advise`), as the native package whose code runs now, or
    /// edom. Advice with the `name` property of the same adder's on the same name replaces
    /// it. What it advises need not exist yet; when it does, it must be native: what a
    /// Lisp runtime defines is refused with `not-sync` (design §2.4). Decided for the
    /// request served now with the adding package in its chain ([`RequestKind::Advise`],
    /// decision 0187): a native package advises its own commands and functions, and
    /// another's only when its manifest declares `(advise "NAME")`.
    pub fn advise(&mut self, advice: NativeAdvice) -> Result<AdviceId, WireError> {
        Self::refuse_unadvisable(&advice.name)?;
        let target = self.advice_target(&advice.name);
        if target.lisp {
            return Err(WireError::new(
                edom_protocol::error_kind::NOT_SYNC,
                format!(
                    "{} runs in a Lisp runtime, which native advice would wait for on the \
                     editor's thread: advise it from Lisp",
                    crate::unicode::shown_name(&advice.name, 200)
                ),
            ));
        }
        // As the native package that adds it, held to its manifest (decision 0187).
        self.decide_native(RequestKind::Advise {
            name: &advice.name,
            owner: target.owner.as_deref(),
            owner_only: target.owner_only,
        })?;
        let package = self.packages.recording();
        let adder = match package {
            Some(package) => AdviceAdder::Native(package.to_owned()),
            None => AdviceAdder::Core,
        };
        self.advice.next += 1;
        let id = self.advice.next;
        let props = advice.props;
        let piece = Piece {
            name: advice.name,
            how: advice.how,
            depth: props.depth.clamp(-100, 100),
            label: props.name,
            function: props_function_name(&advice.source),
            adder,
            source: Some(format!("{}:{}", advice.source.file, advice.source.line)),
            home: Home::Native {
                id,
                run: advice.run,
                package,
            },
        };
        self.place_advice(piece, |_| false)?;
        Ok(AdviceId(id))
    }

    /// Take native advice back. Returns whether it was there.
    pub fn unadvise(&mut self, id: AdviceId) -> bool {
        let before = self.advice.entries.len();
        self.advice
            .entries
            .retain(|a| !matches!(a.home, Home::Native { id: mine, .. } if mine == id.0));
        before != self.advice.entries.len()
    }

    /// Take back the native advice named `label` that the native package whose code runs
    /// now (or edom) put on `name`. Returns whether there was one.
    pub fn unadvise_named(&mut self, name: &str, label: &str) -> bool {
        let adder = match self.packages.recording() {
            Some(package) => AdviceAdder::Native(package.to_owned()),
            None => AdviceAdder::Core,
        };
        let before = self.advice.entries.len();
        self.advice
            .entries
            .retain(|a| !(a.name == name && a.label.as_deref() == Some(label) && a.adder == adder));
        before != self.advice.entries.len()
    }

    /// A native package is disabled: its advice goes with it.
    pub(crate) fn native_advice_take_back(&mut self, package: &str) {
        self.advice
            .entries
            .retain(|a| a.adder != AdviceAdder::Native(package.to_owned()));
    }

    fn advice_runs(&self, advice: &Piece) -> bool {
        match &advice.adder {
            AdviceAdder::Lisp(source) => self.disabled_lisp_package_of(source).is_none(),
            AdviceAdder::Native(package) => self.package_enabled(package),
            AdviceAdder::Core => true,
        }
    }

    /// The pieces on `name`, outermost first: the lowest depth, and of one depth the newest.
    fn pieces_of(&self, name: &str) -> Vec<&Piece> {
        let mut all: Vec<&Piece> = self
            .advice
            .entries
            .iter()
            .rev()
            .filter(|a| a.name == name)
            .collect();
        // Stable: of one depth, the newest stays first.
        all.sort_by_key(|a| a.depth);
        all
    }

    /// The Lisp advice that runs now around command or function cell `name`, outermost
    /// first: none from a file whose package is disabled.
    pub fn command_advice(&self, name: &str) -> Vec<i64> {
        if self.advice.entries.is_empty() {
            return Vec::new();
        }
        self.pieces_of(name)
            .into_iter()
            .filter(|a| {
                matches!(
                    a.home,
                    Home::Lisp {
                        kind: AdviceKind::Command,
                        ..
                    }
                )
            })
            .filter(|a| self.advice_runs(a))
            .filter_map(Piece::handler)
            .collect()
    }

    /// The advice on `name`, of every language, outermost first, whether it runs or not.
    pub fn advice_of(&self, name: &str) -> Vec<AdviceInfo> {
        self.pieces_of(name).into_iter().map(Piece::info).collect()
    }

    /// The native advice that runs now on `name`, outermost first.
    fn native_advice_of(&self, name: &str) -> Vec<(AdviceHow, AdviceFn, Option<&'static str>)> {
        if self.advice.entries.is_empty() {
            return Vec::new();
        }
        self.pieces_of(name)
            .into_iter()
            .filter(|a| self.advice_runs(a))
            .filter_map(|a| match &a.home {
                Home::Native { run, package, .. } => Some((a.how, run.clone(), *package)),
                Home::Lisp { .. } => None,
            })
            .collect()
    }

    /// Run `original` for `invocation` with the native advice on `name` around it
    /// (model R10): each piece as the package that added it, in the chain of the run.
    pub(crate) fn run_native_advised(
        &mut self,
        name: &str,
        invocation: &Invocation,
        original: &dyn Fn(&mut Editor, &Invocation) -> Result<Value, WireError>,
    ) -> Result<Value, WireError> {
        let pieces = self.native_advice_of(name);
        if pieces.is_empty() {
            return original(self, invocation);
        }
        self.run_pieces(&pieces, invocation, original)
    }

    fn run_pieces(
        &mut self,
        pieces: &[(AdviceHow, AdviceFn, Option<&'static str>)],
        inv: &Invocation,
        original: &dyn Fn(&mut Editor, &Invocation) -> Result<Value, WireError>,
    ) -> Result<Value, WireError> {
        let Some(((how, run, adder), inner)) = pieces.split_first() else {
            return original(self, inv);
        };
        let next = |ed: &mut Editor, inv: &Invocation| ed.run_pieces(inner, inv, original);
        let refuse = |_: &mut Editor, _: &Invocation| -> Result<Value, WireError> {
            Err(WireError::new(
                BAD_INPUT,
                format!(
                    ":{} advice does not run the original; only :around advice does",
                    how.as_str()
                ),
            ))
        };
        // The advice itself runs as the package that added it.
        let advice =
            |ed: &mut Editor,
             inv: &Invocation,
             next: &dyn Fn(&mut Editor, &Invocation) -> Result<Value, WireError>| {
                match adder {
                    Some(package) => ed.as_package(package, |ed| run(ed, inv, next)),
                    None => run(ed, inv, next),
                }
            };
        match how {
            AdviceHow::Around => advice(self, inv, &next),
            AdviceHow::Override => advice(self, inv, &refuse),
            AdviceHow::Before => {
                advice(self, inv, &refuse)?;
                next(self, inv)
            }
            AdviceHow::After => {
                let value = next(self, inv)?;
                advice(self, inv, &refuse)?;
                Ok(value)
            }
            AdviceHow::BeforeWhile => match truthy(&advice(self, inv, &refuse)?) {
                true => next(self, inv),
                false => Ok(Value::nil()),
            },
            AdviceHow::BeforeUntil => {
                let value = advice(self, inv, &refuse)?;
                match truthy(&value) {
                    true => Ok(value),
                    false => next(self, inv),
                }
            }
            AdviceHow::AfterWhile => {
                let value = next(self, inv)?;
                match truthy(&value) {
                    true => advice(self, inv, &refuse),
                    false => Ok(value),
                }
            }
            AdviceHow::AfterUntil => {
                let value = next(self, inv)?;
                match truthy(&value) {
                    true => Ok(value),
                    false => advice(self, inv, &refuse),
                }
            }
            AdviceHow::FilterArgs => {
                let args = match advice(self, inv, &refuse)? {
                    Value::List(args) => args,
                    value if value.is_nil() => Vec::new(),
                    value => {
                        return Err(WireError::new(
                            BAD_INPUT,
                            format!(":filter-args advice returns the argument list, not {value:?}"),
                        ))
                    }
                };
                let filtered = Invocation {
                    args,
                    ..inv.clone()
                };
                next(self, &filtered)
            }
            AdviceHow::FilterReturn => {
                let value = next(self, inv)?;
                let with_value = Invocation {
                    args: vec![value],
                    ..inv.clone()
                };
                advice(self, &with_value, &refuse)
            }
        }
    }

    /// The handlers that do not run now because their file's package is disabled.
    pub fn inactive_advice(&self) -> Vec<i64> {
        self.advice
            .entries
            .iter()
            .filter(|a| a.is_lisp() && !self.advice_runs(a))
            .filter_map(Piece::handler)
            .collect()
    }

    /// The inactive handlers, when they changed since the last call (or were never told):
    /// what the host sends as `advice-state`. `None` when nothing changed, or when there is
    /// no Lisp advice and never was.
    pub fn take_advice_state(&mut self) -> Option<Vec<i64>> {
        if !self.advice.entries.iter().any(Piece::is_lisp) && self.advice.told.is_none() {
            return None;
        }
        let now = self.inactive_advice();
        if self.advice.told.as_ref() == Some(&now) {
            return None;
        }
        self.advice.told = Some(now.clone());
        Some(now)
    }

    /// Have the next run of `name` be its own definition, without its Lisp advice.
    pub(crate) fn bypass_advice_once(&mut self, name: &str) {
        self.advice.bypass = Some(name.to_owned());
    }

    /// Run command `name` without its Lisp advice: for a front end that has no Lisp to run
    /// the advice in (the runtime died), so that an advised native command still works.
    pub fn run_command_unadvised(
        &mut self,
        name: &str,
        prefix_arg: Option<i64>,
        args: Vec<edom_protocol::Value>,
    ) -> crate::KeyOutcome {
        self.bypass_advice_once(name);
        self.run_command_with_args(name, prefix_arg, args)
    }

    /// Whether this run of `name` is to be its own definition; the bypass is taken.
    pub(crate) fn take_advice_bypass(&mut self, name: &str) -> bool {
        if self.advice.bypass.as_deref() == Some(name) {
            self.advice.bypass = None;
            return true;
        }
        self.advice.bypass = None;
        false
    }

    /// `reload-init`: the old runtime's advice goes with it; native advice stays.
    pub(crate) fn forget_lisp_advice(&mut self) {
        self.advice.entries.retain(|a| !a.is_lisp());
        self.advice.bypass = None;
        self.advice.told = None;
    }

    /// The lines describe-function shows for the advice on `name`, outermost first: each
    /// piece's combinator, function, depth, `name` property, adder and source.
    pub(crate) fn advice_lines(&self, name: &str) -> Vec<String> {
        let target = self.advice_target(name);
        self.pieces_of(name)
            .into_iter()
            .map(|a| {
                let mut line = format!(":{} {}", a.how.as_str(), a.function);
                if let Some(label) = &a.label {
                    line.push_str(&format!(" named {label}"));
                }
                if a.depth != 0 {
                    line.push_str(&format!(" (depth {})", a.depth));
                }
                line.push_str(&format!(" ({})", a.adder.label()));
                if let Some(source) = &a.source {
                    line.push_str(&format!(", added at {source}"));
                }
                if !self.advice_runs(a) {
                    line.push_str(", its package disabled");
                } else if a.is_lisp() && target.sync_function {
                    line.push_str(", not run: Lisp advice on a function answered at once");
                } else if !a.is_lisp() && target.lisp {
                    line.push_str(", not run: native advice on what a Lisp runtime defines");
                }
                line
            })
            .collect()
    }
}

/// The name describe shows for a native advice function: where it is defined.
fn props_function_name(source: &SourceLoc) -> String {
    let file = std::path::Path::new(&source.file)
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_else(|| source.file.clone());
    format!("(native advice at {file}:{})", source.line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combinators_are_named_as_emacs_writes_them() {
        assert_eq!(AdviceHow::parse(":around"), Some(AdviceHow::Around));
        assert_eq!(AdviceHow::parse("override"), Some(AdviceHow::Override));
        assert_eq!(
            AdviceHow::parse(":filter-args"),
            Some(AdviceHow::FilterArgs)
        );
        assert_eq!(AdviceHow::parse(":sideways"), None);
    }
}
