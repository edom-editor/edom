//! Commands: the named things keys resolve to, with their metadata and handlers.

use std::sync::Arc;

use edom_protocol::{BufferId, Effect, KeyChord, SourceLoc, Value, WireError};

use crate::editor::Editor;

/// Metadata every command carries (docs/reference/protocol.md §7 `define-command`, §8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    pub name: String,
    pub effect: Effect,
    pub doc: String,
    pub source: SourceLoc,
}

/// What a native command is called with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    pub command: String,
    pub buffer: BufferId,
    /// The numeric prefix argument (`C-u`, digits), if one was given.
    pub prefix_arg: Option<i64>,
    /// The last chord of the key sequence that ran the command, if it came from a key.
    pub last_key: Option<KeyChord>,
    /// Arguments given by the caller: the accepted string, for a command that a prompt runs
    /// ([`crate::PromptAction::Command`]). Empty for a command run from a key.
    pub args: Vec<Value>,
}

/// A native command's handler: its value is what `run-command` answers (model R9).
pub type NativeFn = Arc<dyn Fn(&mut Editor, &Invocation) -> Result<Value, WireError> + Send + Sync>;

/// How a command is implemented.
#[derive(Clone)]
pub enum Handler {
    /// Runs synchronously inside the core.
    Native(NativeFn),
    /// Implemented by the Lisp side; the core hands back a [`RemoteInvocation`] to dispatch.
    Remote,
}

/// Which side implements a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandlerKind {
    Native,
    Remote,
}

impl Handler {
    pub fn kind(&self) -> HandlerKind {
        match self {
            Handler::Native(_) => HandlerKind::Native,
            Handler::Remote => HandlerKind::Remote,
        }
    }
}

/// A command the caller must forward to the Lisp host as an `invoke`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteInvocation {
    pub command: String,
    pub args: Vec<Value>,
    pub buffer: BufferId,
    pub point: u64,
    /// The length of the buffer's text.
    pub point_max: u64,
    /// The buffer's revision.
    pub rev: u64,
    /// The focused node ([`Editor::focus`]).
    pub focus: u64,
    pub prefix_arg: Option<i64>,
    /// The advice to run around it, outermost first (decision 0060): the runtime's
    /// handler ids. Empty when the command runs as it is defined.
    pub advice: Vec<i64>,
    /// The principal of the request that runs it: its invoke runs for it
    /// (spec/security/principals.md#R76).
    pub principal: crate::principal::Principal,
    /// The other principals of the chain the request runs in (guarded ones' names, R62):
    /// its invoke is held to each of them too, as the core's own work in that chain is
    /// (spec/security/principals.md#R88).
    pub chain: Vec<String>,
}

/// A command as the editor keeps it: its metadata, its handler and who defined it.
#[derive(Clone)]
pub(crate) struct DefinedCommand {
    pub(crate) spec: CommandSpec,
    pub(crate) handler: Handler,
    /// The Lisp package that defined it, as the host saw it ([`crate::grants`]): the
    /// principal its requests are made as. `None` for a native command.
    pub(crate) package: Option<String>,
}

/// A native command, to define with [`Editor::define_command`] (decision 0059): its name,
/// effect class, docstring and source, the keys it is bound to by default, and what it
/// runs.
///
/// ```ignore
/// ed.define_command(
///     Command::new("helia-notes-find", Effect::External, "Find a note.", here!())
///         .keys(&[(GLOBAL_LAYER, "C-c n f")])
///         .run(|ed, inv| ed.helia_notes_find(inv.buffer)),
/// );
/// ```
pub struct Command {
    spec: CommandSpec,
    keys: Vec<(String, String)>,
    run: Option<NativeFn>,
    evaluates: bool,
}

impl Command {
    pub fn new(
        name: impl Into<String>,
        effect: Effect,
        doc: impl Into<String>,
        source: SourceLoc,
    ) -> Command {
        Command {
            spec: CommandSpec {
                name: name.into(),
                effect,
                doc: doc.into(),
                source,
            },
            keys: Vec::new(),
            run: None,
            evaluates: false,
        }
    }

    /// It evaluates code it is given (text of a buffer, an argument) with its caller's
    /// rights, the owner's: [`Editor::command_evaluates`]. Remote control never runs such a
    /// command, whatever its class (SEC-0088).
    pub fn evaluates(mut self) -> Command {
        self.evaluates = true;
        self
    }

    /// Whether [`Command::evaluates`] was said.
    pub(crate) fn takes_code(&self) -> bool {
        self.evaluates
    }

    /// Bind it by default to each `(layer, key)` given (keys as `"C-c u"`), besides those
    /// given already.
    pub fn keys(mut self, keys: &[(&str, &str)]) -> Command {
        self.keys.extend(
            keys.iter()
                .map(|(layer, key)| ((*layer).to_owned(), (*key).to_owned())),
        );
        self
    }

    /// What it runs: the handler, called with the editor and how it was invoked. Its value
    /// is nil; [`Command::returns`] gives one.
    pub fn run(
        mut self,
        run: impl Fn(&mut Editor, &Invocation) -> Result<(), WireError> + Send + Sync + 'static,
    ) -> Command {
        self.run = Some(Arc::new(move |ed: &mut Editor, inv: &Invocation| {
            run(ed, inv).map(|()| Value::nil())
        }));
        self
    }

    /// What it runs, as [`Command::run`], and the value it returns: what `run-command`
    /// answers, in every language (model R9, decision 0184).
    pub fn returns(
        mut self,
        run: impl Fn(&mut Editor, &Invocation) -> Result<Value, WireError> + Send + Sync + 'static,
    ) -> Command {
        self.run = Some(Arc::new(run));
        self
    }

    /// Its name.
    pub fn name(&self) -> &str {
        &self.spec.name
    }

    /// Its parts, for [`Editor::define_command`]. Panics without [`Command::run`]: a native
    /// command runs something.
    pub(crate) fn into_parts(self) -> (CommandSpec, Vec<(String, String)>, NativeFn) {
        let run = self
            .run
            .unwrap_or_else(|| panic!("command {} has no .run(..)", self.spec.name));
        (self.spec, self.keys, run)
    }
}

/// Where a command is defined, as `describe-key` and `describe-function` say it: "defined
/// at FILE:LINE" for a native command, with "by Lisp package P" for a Lisp one, and
/// "defined by Lisp package P (claims file FILE:LINE)" when the file it claims is not the
/// package's (SEC-0071).
pub fn defined_where(spec: &CommandSpec, package: Option<&str>) -> String {
    match package {
        None => format!("defined at {}", spec.source),
        Some(package) if source_within_package(package, &spec.source.file) => {
            format!("defined at {} by Lisp package {package}", spec.source)
        }
        Some(package) => format!(
            "defined by Lisp package {package} (claims file {})",
            spec.source
        ),
    }
}

/// Whether the source file `claimed` lies with the package `package`: in the directory of
/// the package's file. A command whose claim does not is shown as "claims file" by
/// `describe-key`.
pub fn source_within_package(package: &str, claimed: &str) -> bool {
    let dir = std::path::Path::new(package)
        .parent()
        .unwrap_or_else(|| std::path::Path::new(""));
    claimed == package || std::path::Path::new(claimed).starts_with(dir)
}
